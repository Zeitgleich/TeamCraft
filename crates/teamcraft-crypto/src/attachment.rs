//! Chunked, streaming attachment encryption (e2ee.md §4.5).
//!
//! Every file gets a fresh random key, so a share link (§4.5.1) exposes exactly one file. The file
//! is split into fixed-size chunks and encrypted with the STREAM construction (Hoang, Reyhanitabar,
//! Rogaway, Vizár 2015) over XChaCha20-Poly1305 as implemented in `aead::stream` (`StreamBE32`):
//! each chunk has its own tag, chunks can't be reordered or dropped, and truncation is detected
//! because the final chunk is marked. Uploads and downloads never need the whole file in memory.
//!
//! Format: `header || chunk_0 || … || chunk_n`, where the header is
//! `version (1) || chunk_size (u32 BE) || nonce_prefix (19)` and every chunk except the last is
//! exactly `chunk_size + 16` bytes. The header is the associated data of every chunk.

use std::fmt;

use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::stream::{DecryptorBE32, EncryptorBE32, NewStream, StreamBE32, StreamPrimitive};
use chacha20poly1305::aead::{KeyInit, Payload};
use rand_core::CryptoRngCore;
use sha2::digest::common::hazmat::SerializableState;
use sha2::{Digest, Sha256};

use crate::aead::TAG_LEN;
use crate::domain;
use crate::secret::{SecretBytes, SymmetricKey};

pub(crate) const ATTACHMENT_VERSION: u8 = 1;
/// XChaCha20 nonce (24 bytes) minus STREAM's 4-byte counter and 1-byte last-chunk flag.
const NONCE_PREFIX_LEN: usize = 19;
pub const HEADER_LEN: usize = 1 + 4 + NONCE_PREFIX_LEN;
/// Default plaintext chunk size: 64 KiB.
pub const DEFAULT_CHUNK_SIZE: u32 = 64 * 1024;
pub const MIN_CHUNK_SIZE: u32 = 1024;
/// Upper bound, also enforced when decrypting, so a hostile header can't force huge buffers.
pub const MAX_CHUNK_SIZE: u32 = 16 * 1024 * 1024;

/// The per-file key. Goes into the encrypted message (or a share link fragment), never to the server.
#[derive(Debug)]
pub struct AttachmentKey(SymmetricKey);

/// Encrypts one file chunk by chunk.
pub struct AttachmentEncryptor {
  encryptor: EncryptorBE32<XChaCha20Poly1305>,
  header: [u8; HEADER_LEN],
  chunk_size: usize,
}

/// Encrypts a file in segments of whole chunks, in any order and from the key and header alone: an
/// upload in parts (e2ee.md §4.5) can stop after any part and continue after a restart. The blob is
/// byte for byte what [`AttachmentEncryptor`] makes; only the chunk positions are given explicitly.
pub struct AttachmentSegmentEncryptor {
  stream: StreamBE32<XChaCha20Poly1305>,
  header: [u8; HEADER_LEN],
  chunk_size: usize,
}

/// SHA-256 over a blob that is encrypted and uploaded in parts. Its state can be saved after a part
/// and restored after a restart, so the parts already uploaded aren't read and encrypted again.
#[derive(Clone)]
pub struct CiphertextHasher(Sha256);

/// Decrypts one file chunk by chunk.
pub struct AttachmentDecryptor {
  decryptor: DecryptorBE32<XChaCha20Poly1305>,
  header: [u8; HEADER_LEN],
  chunk_size: usize,
}

/// Decrypts any chunks of a file, in any order, for playing a video while it streams (#200): a
/// media player reads the file in ranges and jumps around when the user seeks. Every chunk still
/// carries its position and whether it is the last one in its nonce, so a chunk from elsewhere in
/// the file, a cut-short file or one that goes on past its end fails to decrypt like it does for
/// [`AttachmentDecryptor`]; the file's key is its own, so no chunk of another file decrypts either.
pub struct AttachmentRangeDecryptor {
  stream: StreamBE32<XChaCha20Poly1305>,
  header: [u8; HEADER_LEN],
  layout: AttachmentLayout,
}

/// Where a file's chunks lie in its blob: worked out from the header's chunk size and the blob's
/// length. The length comes from the server and is not trusted: a wrong one makes the chunk taken
/// for the last fail to decrypt (it was encrypted as the last, or not).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachmentLayout {
  chunk_size: u32,
  ciphertext_len: u64,
  chunk_count: u64,
  plaintext_len: u64,
}

/// The whole chunks that hold a range of a file's plaintext ([`AttachmentLayout::span`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkSpan {
  pub first_chunk: u64,
  /// The span's last chunk, included.
  pub last_chunk: u64,
  /// Where the span's ciphertext starts in the blob, and where it ends (excluded).
  pub ciphertext_start: u64,
  pub ciphertext_end: u64,
  /// The plaintext offset of the span's first byte.
  pub plaintext_start: u64,
}

/// Result of [`encrypt_attachment`]: the key for the message and the blob for S3.
#[derive(Debug)]
pub struct EncryptedAttachment {
  pub key: AttachmentKey,
  pub ciphertext: Vec<u8>,
  /// SHA-256 of `ciphertext`, sent inside the encrypted message so the recipient can check the
  /// blob before decrypting and the client can deduplicate uploads.
  pub ciphertext_sha256: [u8; 32],
}

#[derive(Debug, thiserror::Error)]
pub enum AttachmentError {
  #[error("chunk size {0} is outside {MIN_CHUNK_SIZE}..={MAX_CHUNK_SIZE}")]
  InvalidChunkSize(u32),
  #[error("chunk has {actual} bytes, expected {expected}")]
  WrongChunkLength { expected: usize, actual: usize },
  #[error("attachment header is malformed")]
  MalformedHeader,
  #[error("unsupported attachment version {0}")]
  UnsupportedVersion(u8),
  #[error("too many chunks for one attachment")]
  TooManyChunks,
  #[error("attachment could not be decrypted (wrong key, tampered, reordered or truncated)")]
  DecryptionFailed,
  #[error("the saved hash state is malformed")]
  MalformedHashState,
}

impl AttachmentError {
  /// Whether the data is in a newer format than this version reads: the app has to update,
  /// it is neither damaged nor tampered with (#2707).
  pub fn is_from_newer_version(&self) -> bool {
    matches!(self, Self::UnsupportedVersion(version) if *version > ATTACHMENT_VERSION)
  }
}

/// Encrypts a whole file in memory with a fresh key. For large files use [`AttachmentEncryptor`].
pub fn encrypt_attachment(
  plaintext: &[u8],
  chunk_size: u32,
  rng: &mut impl CryptoRngCore,
) -> Result<EncryptedAttachment, AttachmentError> {
  let key = AttachmentKey::generate(rng);
  let mut encryptor = AttachmentEncryptor::new(&key, chunk_size, rng)?;
  let mut ciphertext = encryptor.header().to_vec();
  let chunk_len = encryptor.chunk_size;
  // The last chunk may be full-sized or empty; it always exists so truncation is detectable.
  let full_chunks = if plaintext.is_empty() {
    0
  } else {
    (plaintext.len() - 1) / chunk_len
  };
  let (body, last) = plaintext.split_at(full_chunks * chunk_len);
  for chunk in body.chunks(chunk_len) {
    ciphertext.extend_from_slice(&encryptor.encrypt_chunk(chunk)?);
  }
  ciphertext.extend_from_slice(&encryptor.finish(last)?);
  let ciphertext_sha256 = Sha256::digest(&ciphertext).into();
  Ok(EncryptedAttachment {
    key,
    ciphertext,
    ciphertext_sha256,
  })
}

/// Length of the blob [`encrypt_attachment`] makes from `plaintext_len` bytes: the header, every full
/// chunk with its tag, and the final chunk (0 to `chunk_size` bytes) with its tag.
pub fn encrypted_len(plaintext_len: u64, chunk_size: u32) -> u64 {
  let chunk = u64::from(chunk_size.max(1));
  let full_chunks = plaintext_len.saturating_sub(1) / chunk;
  let last = plaintext_len - full_chunks * chunk;
  HEADER_LEN as u64 + full_chunks * (chunk + TAG_LEN as u64) + last + TAG_LEN as u64
}

/// The largest plaintext whose [`encrypted_len`] is at most `limit`; `None` if not even an empty
/// file fits. What a user is told when a server limits the encrypted size.
pub fn max_plaintext_len(limit: u64, chunk_size: u32) -> Option<u64> {
  if encrypted_len(0, chunk_size) > limit {
    return None;
  }
  // `encrypted_len` grows with the plaintext, and by at least one byte per byte.
  let (mut fits, mut over) = (0_u64, limit.saturating_add(1));
  while over - fits > 1 {
    let middle = fits + (over - fits) / 2;
    if encrypted_len(middle, chunk_size) <= limit {
      fits = middle;
    } else {
      over = middle;
    }
  }
  Some(fits)
}

/// How many chunks a file of `plaintext_len` bytes has, the final (possibly short or empty) one
/// included.
pub fn chunk_count(plaintext_len: u64, chunk_size: u32) -> u64 {
  plaintext_len.saturating_sub(1) / u64::from(chunk_size.max(1)) + 1
}

/// SHA-256 of a public object whose hash a signed document vouches for (e.g. an organization
/// background in the workspace policy).
pub fn content_sha256(content: &[u8]) -> [u8; 32] {
  Sha256::digest(content).into()
}

/// Whether a downloaded blob is the one the message announced (SHA-256 from
/// [`EncryptedAttachment::ciphertext_sha256`]). Checked before decrypting, so a swapped blob fails
/// early with a clear error.
pub fn ciphertext_matches(ciphertext: &[u8], expected_sha256: &[u8]) -> bool {
  Sha256::digest(ciphertext).as_slice() == expected_sha256
}

/// Decrypts a whole file in memory. For large files use [`AttachmentDecryptor`].
pub fn decrypt_attachment(key: &AttachmentKey, ciphertext: &[u8]) -> Result<SecretBytes, AttachmentError> {
  let mut plaintext = Vec::with_capacity(ciphertext.len());
  decrypt_attachment_chunks(key, ciphertext, |chunk| plaintext.extend_from_slice(chunk))?;
  Ok(SecretBytes::new(plaintext))
}

/// Decrypts a blob in memory chunk by chunk, handing every plaintext chunk to `sink` in order, so
/// the caller never needs the whole plaintext as one buffer (the share download page builds a
/// browser `Blob` from the chunks). Nothing is trustworthy until this returns `Ok`: a tampered or
/// truncated blob fails at its end.
pub fn decrypt_attachment_chunks(
  key: &AttachmentKey,
  ciphertext: &[u8],
  mut sink: impl FnMut(&[u8]),
) -> Result<(), AttachmentError> {
  let header = ciphertext
    .get(..HEADER_LEN)
    .ok_or(AttachmentError::MalformedHeader)?;
  let mut decryptor = AttachmentDecryptor::new(key, header)?;
  let encrypted_chunk_len = decryptor.encrypted_chunk_len();
  let body = &ciphertext[HEADER_LEN..];
  // Mirror of the encryption split: the last (possibly empty) chunk is at most one full chunk.
  let full_chunks = if body.is_empty() {
    0
  } else {
    (body.len() - 1) / encrypted_chunk_len
  };
  let (chunks, last) = body.split_at(full_chunks * encrypted_chunk_len);
  for chunk in chunks.chunks(encrypted_chunk_len) {
    sink(decryptor.decrypt_chunk(chunk)?.expose_secret());
  }
  sink(decryptor.finish(last)?.expose_secret());
  Ok(())
}

impl AttachmentKey {
  pub fn generate(rng: &mut impl CryptoRngCore) -> Self {
    Self(SymmetricKey::generate(rng))
  }

  pub fn from_key(key: SymmetricKey) -> Self {
    Self(key)
  }

  pub fn as_key(&self) -> &SymmetricKey {
    &self.0
  }
}

impl AttachmentEncryptor {
  /// Starts a new encryption. Write [`Self::header`] first, then every chunk.
  pub fn new(
    key: &AttachmentKey,
    chunk_size: u32,
    rng: &mut impl CryptoRngCore,
  ) -> Result<Self, AttachmentError> {
    validate_chunk_size(chunk_size)?;
    let mut nonce_prefix = [0u8; NONCE_PREFIX_LEN];
    rng.fill_bytes(&mut nonce_prefix);
    let header = encode_header(chunk_size, &nonce_prefix);
    let cipher = XChaCha20Poly1305::new(key.0.expose_secret().into());
    let encryptor = EncryptorBE32::from_aead(cipher, nonce_prefix.as_slice().into());
    Ok(Self {
      encryptor,
      header,
      chunk_size: chunk_size as usize,
    })
  }

  pub fn header(&self) -> &[u8; HEADER_LEN] {
    &self.header
  }

  /// Encrypts one full chunk of exactly `chunk_size` bytes.
  pub fn encrypt_chunk(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, AttachmentError> {
    if plaintext.len() != self.chunk_size {
      return Err(AttachmentError::WrongChunkLength {
        expected: self.chunk_size,
        actual: plaintext.len(),
      });
    }
    let aad = chunk_aad(&self.header);
    self
      .encryptor
      .encrypt_next(Payload {
        msg: plaintext,
        aad: &aad,
      })
      .map_err(|_| AttachmentError::TooManyChunks)
  }

  /// Encrypts the final chunk (0 to `chunk_size` bytes) and ends the stream.
  pub fn finish(self, plaintext: &[u8]) -> Result<Vec<u8>, AttachmentError> {
    if plaintext.len() > self.chunk_size {
      return Err(AttachmentError::WrongChunkLength {
        expected: self.chunk_size,
        actual: plaintext.len(),
      });
    }
    let aad = chunk_aad(&self.header);
    self
      .encryptor
      .encrypt_last(Payload {
        msg: plaintext,
        aad: &aad,
      })
      .map_err(|_| AttachmentError::TooManyChunks)
  }
}

impl fmt::Debug for AttachmentEncryptor {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("AttachmentEncryptor")
      .field("chunk_size", &self.chunk_size)
      .finish_non_exhaustive()
  }
}

impl AttachmentSegmentEncryptor {
  /// Starts a new encryption with a fresh nonce prefix. The blob begins with [`Self::header`].
  pub fn new(
    key: &AttachmentKey,
    chunk_size: u32,
    rng: &mut impl CryptoRngCore,
  ) -> Result<Self, AttachmentError> {
    validate_chunk_size(chunk_size)?;
    let mut nonce_prefix = [0u8; NONCE_PREFIX_LEN];
    rng.fill_bytes(&mut nonce_prefix);
    Self::resume(key, &encode_header(chunk_size, &nonce_prefix))
  }

  /// Continues an encryption from its key and the header it started with.
  pub fn resume(key: &AttachmentKey, header: &[u8]) -> Result<Self, AttachmentError> {
    let (header, chunk_size, nonce_prefix) = decode_header(header)?;
    let cipher = XChaCha20Poly1305::new(key.0.expose_secret().into());
    Ok(Self {
      stream: StreamBE32::from_aead(cipher, nonce_prefix.as_slice().into()),
      header,
      chunk_size: chunk_size as usize,
    })
  }

  pub fn header(&self) -> &[u8; HEADER_LEN] {
    &self.header
  }

  pub fn chunk_size(&self) -> u32 {
    // Invariant: validated against MAX_CHUNK_SIZE, which fits a u32.
    self.chunk_size as u32
  }

  /// Encrypts `plaintext`, which starts at chunk `first_chunk` of the file. A segment in the middle
  /// spans whole chunks; the `is_final` one ends the file (its last chunk, 0 to `chunk_size`
  /// bytes, is marked final, so truncation stays detectable).
  pub fn encrypt_segment(
    &self,
    first_chunk: u32,
    plaintext: &[u8],
    is_final: bool,
  ) -> Result<Vec<u8>, AttachmentError> {
    let mut ciphertext = Vec::new();
    self.encrypt_segment_into(first_chunk, plaintext, is_final, &mut ciphertext)?;
    Ok(ciphertext)
  }

  /// [`Self::encrypt_segment`], appending to `ciphertext` (after the header, say) instead of
  /// allocating another buffer of the segment's size.
  pub fn encrypt_segment_into(
    &self,
    first_chunk: u32,
    plaintext: &[u8],
    is_final: bool,
    ciphertext: &mut Vec<u8>,
  ) -> Result<(), AttachmentError> {
    let chunk_len = self.chunk_size;
    let (body, maybe_last) = if is_final {
      let full_chunks = plaintext.len().saturating_sub(1) / chunk_len;
      let (body, last) = plaintext.split_at(full_chunks * chunk_len);
      (body, Some(last))
    } else {
      if plaintext.is_empty() || !plaintext.len().is_multiple_of(chunk_len) {
        return Err(AttachmentError::WrongChunkLength {
          expected: chunk_len,
          actual: plaintext.len() % chunk_len,
        });
      }
      (plaintext, None)
    };
    let tags = body.len() / chunk_len + usize::from(maybe_last.is_some());
    ciphertext.reserve(plaintext.len() + tags * TAG_LEN);
    let mut position = first_chunk;
    for chunk in body.chunks(chunk_len) {
      ciphertext.extend_from_slice(&self.encrypt_at(position, false, chunk)?);
      position = position.checked_add(1).ok_or(AttachmentError::TooManyChunks)?;
    }
    if let Some(last) = maybe_last {
      ciphertext.extend_from_slice(&self.encrypt_at(position, true, last)?);
    }
    Ok(())
  }

  fn encrypt_at(&self, position: u32, is_last: bool, chunk: &[u8]) -> Result<Vec<u8>, AttachmentError> {
    let aad = chunk_aad(&self.header);
    self
      .stream
      .encrypt(
        position,
        is_last,
        Payload {
          msg: chunk,
          aad: &aad,
        },
      )
      .map_err(|_| AttachmentError::TooManyChunks)
  }
}

impl fmt::Debug for AttachmentSegmentEncryptor {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("AttachmentSegmentEncryptor")
      .field("chunk_size", &self.chunk_size)
      .finish_non_exhaustive()
  }
}

impl CiphertextHasher {
  pub fn new() -> Self {
    Self(Sha256::new())
  }

  /// Continues from a state saved with [`Self::state`].
  pub fn from_state(state: &[u8]) -> Result<Self, AttachmentError> {
    let serialized = state
      .try_into()
      .map_err(|_| AttachmentError::MalformedHashState)?;
    Sha256::deserialize(serialized)
      .map(Self)
      .map_err(|_| AttachmentError::MalformedHashState)
  }

  pub fn update(&mut self, ciphertext: &[u8]) {
    self.0.update(ciphertext);
  }

  /// The state to save; it reveals no more than the ciphertext hashed so far.
  pub fn state(&self) -> Vec<u8> {
    self.0.serialize().to_vec()
  }

  pub fn finish(self) -> [u8; 32] {
    self.0.finalize().into()
  }
}

impl Default for CiphertextHasher {
  fn default() -> Self {
    Self::new()
  }
}

impl fmt::Debug for CiphertextHasher {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("CiphertextHasher").finish_non_exhaustive()
  }
}

impl AttachmentDecryptor {
  /// Starts decryption from the first [`HEADER_LEN`] bytes of the blob.
  pub fn new(key: &AttachmentKey, header: &[u8]) -> Result<Self, AttachmentError> {
    let (header, chunk_size, nonce_prefix) = decode_header(header)?;
    let cipher = XChaCha20Poly1305::new(key.0.expose_secret().into());
    let decryptor = DecryptorBE32::from_aead(cipher, nonce_prefix.as_slice().into());
    Ok(Self {
      decryptor,
      header,
      chunk_size: chunk_size as usize,
    })
  }

  /// Size of every encrypted chunk except the last.
  pub fn encrypted_chunk_len(&self) -> usize {
    self.chunk_size + TAG_LEN
  }

  /// Decrypts one full chunk of exactly [`Self::encrypted_chunk_len`] bytes.
  pub fn decrypt_chunk(&mut self, ciphertext: &[u8]) -> Result<SecretBytes, AttachmentError> {
    if ciphertext.len() != self.encrypted_chunk_len() {
      return Err(AttachmentError::WrongChunkLength {
        expected: self.encrypted_chunk_len(),
        actual: ciphertext.len(),
      });
    }
    let aad = chunk_aad(&self.header);
    self
      .decryptor
      .decrypt_next(Payload {
        msg: ciphertext,
        aad: &aad,
      })
      .map(SecretBytes::new)
      .map_err(|_| AttachmentError::DecryptionFailed)
  }

  /// Decrypts the final chunk. Fails if the stream was truncated or extended.
  pub fn finish(self, ciphertext: &[u8]) -> Result<SecretBytes, AttachmentError> {
    if ciphertext.len() < TAG_LEN || ciphertext.len() > self.encrypted_chunk_len() {
      return Err(AttachmentError::DecryptionFailed);
    }
    let aad = chunk_aad(&self.header);
    self
      .decryptor
      .decrypt_last(Payload {
        msg: ciphertext,
        aad: &aad,
      })
      .map(SecretBytes::new)
      .map_err(|_| AttachmentError::DecryptionFailed)
  }
}

/// Decrypts a blob that arrives in pieces of any size (a network stream), handing every plaintext
/// chunk to a sink as soon as its ciphertext is complete, so neither the whole ciphertext nor the
/// whole plaintext is ever one buffer. The final chunk is only known at the end of the stream, so
/// one full chunk of ciphertext is always held back until [`Self::finish`]. Nothing is
/// trustworthy until `finish` returns `Ok`: a truncated or extended stream fails there.
pub struct AttachmentStreamDecryptor<'a> {
  key: &'a AttachmentKey,
  maybe_decryptor: Option<AttachmentDecryptor>,
  pending: Vec<u8>,
}

impl<'a> AttachmentStreamDecryptor<'a> {
  pub fn new(key: &'a AttachmentKey) -> Self {
    Self {
      key,
      maybe_decryptor: None,
      pending: Vec::new(),
    }
  }

  /// Adds the next piece of the ciphertext; plaintext chunks that are complete go to `sink`.
  pub fn push(&mut self, ciphertext: &[u8], mut sink: impl FnMut(&[u8])) -> Result<(), AttachmentError> {
    self.pending.extend_from_slice(ciphertext);
    if self.maybe_decryptor.is_none() {
      if self.pending.len() < HEADER_LEN {
        return Ok(());
      }
      let header: Vec<u8> = self.pending.drain(..HEADER_LEN).collect();
      self.maybe_decryptor = Some(AttachmentDecryptor::new(self.key, &header)?);
    }
    let Some(decryptor) = self.maybe_decryptor.as_mut() else {
      return Ok(());
    };
    let chunk_len = decryptor.encrypted_chunk_len();
    // More than one chunk is pending: the first one is not the last.
    let mut done = 0;
    while self.pending.len() - done > chunk_len {
      sink(
        decryptor
          .decrypt_chunk(&self.pending[done..done + chunk_len])?
          .expose_secret(),
      );
      done += chunk_len;
    }
    self.pending.drain(..done);
    Ok(())
  }

  /// The stream ended: decrypts the final chunk.
  pub fn finish(self, mut sink: impl FnMut(&[u8])) -> Result<(), AttachmentError> {
    let decryptor = self.maybe_decryptor.ok_or(AttachmentError::MalformedHeader)?;
    sink(decryptor.finish(&self.pending)?.expose_secret());
    Ok(())
  }
}

impl fmt::Debug for AttachmentDecryptor {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("AttachmentDecryptor")
      .field("chunk_size", &self.chunk_size)
      .finish_non_exhaustive()
  }
}

impl AttachmentRangeDecryptor {
  /// Starts from the blob's first [`HEADER_LEN`] bytes and its length.
  pub fn new(key: &AttachmentKey, header: &[u8], ciphertext_len: u64) -> Result<Self, AttachmentError> {
    let (header, chunk_size, nonce_prefix) = decode_header(header)?;
    let layout = AttachmentLayout::new(chunk_size, ciphertext_len)?;
    let cipher = XChaCha20Poly1305::new(key.0.expose_secret().into());
    Ok(Self {
      stream: StreamBE32::from_aead(cipher, nonce_prefix.as_slice().into()),
      header,
      layout,
    })
  }

  pub fn layout(&self) -> &AttachmentLayout {
    &self.layout
  }

  /// Decrypts the chunks of `span` from exactly the blob's bytes it names, and hands back their
  /// plaintext in order. Any chunk that doesn't decrypt at its position fails the whole span.
  pub fn decrypt_span(&self, span: &ChunkSpan, ciphertext: &[u8]) -> Result<SecretBytes, AttachmentError> {
    let expected = span.ciphertext_end - span.ciphertext_start;
    if ciphertext.len() as u64 != expected {
      return Err(AttachmentError::WrongChunkLength {
        expected: usize::try_from(expected).unwrap_or(usize::MAX),
        actual: ciphertext.len(),
      });
    }
    let encrypted_chunk_len = self.layout.chunk_size as usize + TAG_LEN;
    let aad = chunk_aad(&self.header);
    let mut plaintext = Vec::with_capacity(ciphertext.len());
    for (position, chunk) in (span.first_chunk..=span.last_chunk).zip(ciphertext.chunks(encrypted_chunk_len))
    {
      let is_last = position + 1 == self.layout.chunk_count;
      // Invariant: the layout refuses files with more chunks than STREAM's u32 counter.
      let position = u32::try_from(position).map_err(|_| AttachmentError::TooManyChunks)?;
      let decrypted = self
        .stream
        .decrypt(
          position,
          is_last,
          Payload {
            msg: chunk,
            aad: &aad,
          },
        )
        .map_err(|_| AttachmentError::DecryptionFailed)?;
      plaintext.extend_from_slice(&decrypted);
      // Dropping it wipes the chunk's copy.
      drop(SecretBytes::new(decrypted));
    }
    Ok(SecretBytes::new(plaintext))
  }
}

impl fmt::Debug for AttachmentRangeDecryptor {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("AttachmentRangeDecryptor")
      .field("layout", &self.layout)
      .finish_non_exhaustive()
  }
}

impl AttachmentLayout {
  /// The layout of a blob of `ciphertext_len` bytes (the header included) in chunks of
  /// `chunk_size`. Fails for a length no blob of this chunk size can have.
  pub fn new(chunk_size: u32, ciphertext_len: u64) -> Result<Self, AttachmentError> {
    validate_chunk_size(chunk_size)?;
    let encrypted_chunk_len = u64::from(chunk_size) + TAG_LEN as u64;
    // The final chunk always exists and has at least its tag.
    let body = ciphertext_len
      .checked_sub(HEADER_LEN as u64)
      .filter(|body| *body >= TAG_LEN as u64)
      .ok_or(AttachmentError::DecryptionFailed)?;
    let full_chunks = (body - 1) / encrypted_chunk_len;
    let last_len = body - full_chunks * encrypted_chunk_len;
    if last_len < TAG_LEN as u64 {
      return Err(AttachmentError::DecryptionFailed);
    }
    let chunk_count = full_chunks + 1;
    if chunk_count > u64::from(u32::MAX) {
      return Err(AttachmentError::TooManyChunks);
    }
    Ok(Self {
      chunk_size,
      ciphertext_len,
      chunk_count,
      plaintext_len: full_chunks * u64::from(chunk_size) + (last_len - TAG_LEN as u64),
    })
  }

  pub fn chunk_size(&self) -> u32 {
    self.chunk_size
  }

  /// Chunks in the file, the final (possibly short or empty) one included.
  pub fn chunk_count(&self) -> u64 {
    self.chunk_count
  }

  pub fn plaintext_len(&self) -> u64 {
    self.plaintext_len
  }

  /// The blob's length this layout was made for, the header included.
  pub fn ciphertext_len(&self) -> u64 {
    self.ciphertext_len
  }

  /// The whole chunks that hold plaintext bytes `start..end`; `None` when the range is empty or
  /// starts at or past the end of the file. An `end` past the end is cut to it.
  pub fn span(&self, start: u64, end: u64) -> Option<ChunkSpan> {
    let end = end.min(self.plaintext_len);
    if start >= end {
      return None;
    }
    let chunk = u64::from(self.chunk_size);
    let encrypted_chunk_len = chunk + TAG_LEN as u64;
    let first_chunk = start / chunk;
    let last_chunk = (end - 1) / chunk;
    let ciphertext_start = HEADER_LEN as u64 + first_chunk * encrypted_chunk_len;
    let ciphertext_end =
      (HEADER_LEN as u64 + (last_chunk + 1) * encrypted_chunk_len).min(self.ciphertext_len);
    Some(ChunkSpan {
      first_chunk,
      last_chunk,
      ciphertext_start,
      ciphertext_end,
      plaintext_start: first_chunk * chunk,
    })
  }
}

fn validate_chunk_size(chunk_size: u32) -> Result<(), AttachmentError> {
  if (MIN_CHUNK_SIZE..=MAX_CHUNK_SIZE).contains(&chunk_size) {
    Ok(())
  } else {
    Err(AttachmentError::InvalidChunkSize(chunk_size))
  }
}

fn encode_header(chunk_size: u32, nonce_prefix: &[u8; NONCE_PREFIX_LEN]) -> [u8; HEADER_LEN] {
  let mut header = [0u8; HEADER_LEN];
  header[0] = ATTACHMENT_VERSION;
  header[1..5].copy_from_slice(&chunk_size.to_be_bytes());
  header[5..].copy_from_slice(nonce_prefix);
  header
}

fn decode_header(bytes: &[u8]) -> Result<([u8; HEADER_LEN], u32, [u8; NONCE_PREFIX_LEN]), AttachmentError> {
  let header = <[u8; HEADER_LEN]>::try_from(bytes).map_err(|_| AttachmentError::MalformedHeader)?;
  if header[0] != ATTACHMENT_VERSION {
    return Err(AttachmentError::UnsupportedVersion(header[0]));
  }
  let chunk_size = u32::from_be_bytes([header[1], header[2], header[3], header[4]]);
  validate_chunk_size(chunk_size)?;
  let mut nonce_prefix = [0u8; NONCE_PREFIX_LEN];
  nonce_prefix.copy_from_slice(&header[5..]);
  Ok((header, chunk_size, nonce_prefix))
}

fn chunk_aad(header: &[u8; HEADER_LEN]) -> Vec<u8> {
  domain::labeled(domain::ATTACHMENT_AAD, header)
}

#[cfg(test)]
mod tests {
  use rand_core::OsRng;

  use super::*;

  const CHUNK: u32 = MIN_CHUNK_SIZE;

  #[test]
  fn the_largest_plaintext_for_a_ciphertext_limit_is_exact() {
    for chunk_size in [1_u32, 16, 64 * 1024] {
      for plaintext in [0_u64, 1, 15, 16, 17, 65_536, 65_537, 200_000] {
        let limit = encrypted_len(plaintext, chunk_size);
        assert_eq!(
          max_plaintext_len(limit, chunk_size),
          Some(plaintext),
          "{chunk_size}/{plaintext}"
        );
        let largest = max_plaintext_len(limit + 1, chunk_size).unwrap();
        assert!(largest >= plaintext);
        assert!(encrypted_len(largest, chunk_size) <= limit + 1);
        assert!(encrypted_len(largest + 1, chunk_size) > limit + 1);
      }
    }
    assert_eq!(max_plaintext_len(encrypted_len(0, 16) - 1, 16), None);
  }

  #[test]
  fn round_trip_for_boundary_sizes() {
    let chunk = CHUNK as usize;
    for len in [0, 1, chunk - 1, chunk, chunk + 1, 3 * chunk, 3 * chunk + 7] {
      let plaintext = sample(len);
      let encrypted = encrypt_attachment(&plaintext, CHUNK, &mut OsRng).unwrap();
      let decrypted = decrypt_attachment(&encrypted.key, &encrypted.ciphertext).unwrap();
      assert_eq!(decrypted.expose_secret(), plaintext.as_slice(), "length {len}");
    }
  }

  #[test]
  fn chunks_arrive_in_order_and_a_truncated_blob_fails() {
    let plaintext = sample(2 * CHUNK as usize + 10);
    let encrypted = encrypt_attachment(&plaintext, CHUNK, &mut OsRng).unwrap();
    let mut joined = Vec::new();
    let mut count = 0;
    decrypt_attachment_chunks(&encrypted.key, &encrypted.ciphertext, |chunk| {
      joined.extend_from_slice(chunk);
      count += 1;
    })
    .unwrap();
    assert_eq!((joined, count), (plaintext, 3));
    let truncated = &encrypted.ciphertext[..encrypted.ciphertext.len() - 30];
    assert!(decrypt_attachment_chunks(&encrypted.key, truncated, |_| {}).is_err());
  }

  #[test]
  fn a_stream_in_odd_pieces_decrypts_like_the_whole_blob() {
    let chunk = CHUNK as usize;
    for len in [0, 1, chunk, chunk + 1, 3 * chunk, 3 * chunk + 7] {
      let plaintext = sample(len);
      let encrypted = encrypt_attachment(&plaintext, CHUNK, &mut OsRng).unwrap();
      for piece in [1, 7, chunk, 2 * chunk + 3, usize::MAX] {
        let mut decryptor = AttachmentStreamDecryptor::new(&encrypted.key);
        let mut joined = Vec::new();
        for part in encrypted
          .ciphertext
          .chunks(piece.min(encrypted.ciphertext.len()).max(1))
        {
          decryptor
            .push(part, |chunk| joined.extend_from_slice(chunk))
            .unwrap();
        }
        decryptor.finish(|chunk| joined.extend_from_slice(chunk)).unwrap();
        assert_eq!(joined, plaintext, "length {len}, pieces of {piece}");
      }
    }
  }

  #[test]
  fn a_truncated_or_extended_stream_fails_at_the_end() {
    let encrypted = encrypt_attachment(&sample(2 * CHUNK as usize + 5), CHUNK, &mut OsRng).unwrap();
    let run = |bytes: &[u8]| {
      let mut decryptor = AttachmentStreamDecryptor::new(&encrypted.key);
      decryptor.push(bytes, |_| {})?;
      decryptor.finish(|_| {})
    };
    assert!(run(&encrypted.ciphertext).is_ok());
    assert!(run(&encrypted.ciphertext[..encrypted.ciphertext.len() - 20]).is_err());
    let mut longer = encrypted.ciphertext.clone();
    longer.extend_from_slice(&[0; 40]);
    assert!(run(&longer).is_err());
    assert!(run(&encrypted.ciphertext[..10]).is_err(), "no header yet");
  }

  #[test]
  fn streaming_api_matches_one_shot() {
    let plaintext = sample(2 * CHUNK as usize + 10);
    let key = AttachmentKey::generate(&mut OsRng);
    let mut encryptor = AttachmentEncryptor::new(&key, CHUNK, &mut OsRng).unwrap();
    let mut blob = encryptor.header().to_vec();
    let (full, last) = plaintext.split_at(2 * CHUNK as usize);
    for chunk in full.chunks(CHUNK as usize) {
      blob.extend(encryptor.encrypt_chunk(chunk).unwrap());
    }
    blob.extend(encryptor.finish(last).unwrap());

    assert_eq!(
      decrypt_attachment(&key, &blob).unwrap().expose_secret(),
      plaintext.as_slice()
    );
  }

  #[test]
  fn ciphertext_matches_its_announced_hash_only() {
    let encrypted = encrypt_attachment(b"report", CHUNK, &mut OsRng).unwrap();
    assert!(ciphertext_matches(
      &encrypted.ciphertext,
      &encrypted.ciphertext_sha256
    ));
    let mut swapped = encrypted.ciphertext.clone();
    swapped[HEADER_LEN] ^= 1;
    assert!(!ciphertext_matches(&swapped, &encrypted.ciphertext_sha256));
  }

  #[test]
  fn hash_covers_ciphertext() {
    let encrypted = encrypt_attachment(b"report", CHUNK, &mut OsRng).unwrap();
    assert_eq!(
      encrypted.ciphertext_sha256,
      <[u8; 32]>::from(Sha256::digest(&encrypted.ciphertext))
    );
  }

  mod segments {
    use super::*;

    #[test]
    fn segments_in_any_order_make_the_one_shot_blob() {
      let chunk = CHUNK as usize;
      for len in [0, 1, chunk, chunk + 1, 4 * chunk, 4 * chunk + 3] {
        let plaintext = sample(len);
        let key = AttachmentKey::generate(&mut OsRng);
        let mut one_shot = AttachmentEncryptor::new(&key, CHUNK, &mut OsRng).unwrap();
        let header = *one_shot.header();
        let mut expected = header.to_vec();
        let full = len.saturating_sub(1) / chunk;
        for piece in plaintext[..full * chunk].chunks(chunk) {
          expected.extend(one_shot.encrypt_chunk(piece).unwrap());
        }
        expected.extend(one_shot.finish(&plaintext[full * chunk..]).unwrap());

        let segments = AttachmentSegmentEncryptor::resume(&key, &header).unwrap();
        // Two chunks per segment; the second half first, then a resumed encryptor for the start.
        let split = (full / 2) * 2 * chunk;
        let tail = segments
          .encrypt_segment((split / chunk) as u32, &plaintext[split..], true)
          .unwrap();
        let resumed = AttachmentSegmentEncryptor::resume(&key, segments.header()).unwrap();
        let mut blob = resumed.header().to_vec();
        for (index, piece) in plaintext[..split].chunks(2 * chunk).enumerate() {
          blob.extend(resumed.encrypt_segment((index * 2) as u32, piece, false).unwrap());
        }
        blob.extend(tail);
        assert_eq!(blob, expected, "length {len}");
        assert_eq!(
          blob.len() as u64,
          encrypted_len(len as u64, CHUNK),
          "length {len}"
        );
        assert_eq!(
          decrypt_attachment(&key, &blob).unwrap().expose_secret(),
          plaintext.as_slice()
        );
      }
    }

    #[test]
    fn middle_segments_must_span_whole_chunks() {
      let key = AttachmentKey::generate(&mut OsRng);
      let segments = AttachmentSegmentEncryptor::new(&key, CHUNK, &mut OsRng).unwrap();
      for len in [0, 1, CHUNK as usize + 1] {
        assert!(matches!(
          segments.encrypt_segment(0, &sample(len), false),
          Err(AttachmentError::WrongChunkLength { .. })
        ));
      }
      assert!(AttachmentSegmentEncryptor::resume(&key, &[0; 3]).is_err());
    }

    #[test]
    fn the_hash_continues_from_a_saved_state() {
      let blob = sample(5000);
      let mut first = CiphertextHasher::new();
      first.update(&blob[..1234]);
      let mut resumed = CiphertextHasher::from_state(&first.state()).unwrap();
      resumed.update(&blob[1234..]);
      assert_eq!(resumed.finish(), <[u8; 32]>::from(Sha256::digest(&blob)));
      assert!(matches!(
        CiphertextHasher::from_state(&[1, 2, 3]),
        Err(AttachmentError::MalformedHashState)
      ));
    }

    #[test]
    fn chunk_counts_include_the_final_chunk() {
      assert_eq!(chunk_count(0, CHUNK), 1);
      assert_eq!(chunk_count(1, CHUNK), 1);
      assert_eq!(chunk_count(u64::from(CHUNK), CHUNK), 1);
      assert_eq!(chunk_count(u64::from(CHUNK) + 1, CHUNK), 2);
    }
  }

  mod rejection {
    use super::*;

    #[test]
    fn rejects_wrong_key() {
      let encrypted = encrypt_attachment(&sample(100), CHUNK, &mut OsRng).unwrap();
      let wrong = AttachmentKey::generate(&mut OsRng);
      assert!(matches!(
        decrypt_attachment(&wrong, &encrypted.ciphertext),
        Err(AttachmentError::DecryptionFailed)
      ));
    }

    #[test]
    fn rejects_tampered_bytes_anywhere() {
      let encrypted = encrypt_attachment(&sample(2 * CHUNK as usize + 5), CHUNK, &mut OsRng).unwrap();
      // Nonce prefix, first chunk body, first chunk tag, last chunk.
      let positions = [
        10,
        HEADER_LEN + 3,
        HEADER_LEN + CHUNK as usize + 2,
        encrypted.ciphertext.len() - 1,
      ];
      for position in positions {
        let mut tampered = encrypted.ciphertext.clone();
        tampered[position] ^= 1;
        assert!(
          decrypt_attachment(&encrypted.key, &tampered).is_err(),
          "position {position}"
        );
      }
    }

    #[test]
    fn rejects_truncation_reordering_and_extension() {
      let chunk_len = CHUNK as usize + TAG_LEN;
      let encrypted = encrypt_attachment(&sample(3 * CHUNK as usize), CHUNK, &mut OsRng).unwrap();
      let blob = &encrypted.ciphertext;
      let header = &blob[..HEADER_LEN];
      let chunks: Vec<&[u8]> = blob[HEADER_LEN..].chunks(chunk_len).collect();
      assert_eq!(chunks.len(), 3);

      let dropped_last = [header, chunks[0], chunks[1]].concat();
      let swapped = [header, chunks[1], chunks[0], chunks[2]].concat();
      let duplicated = [header, chunks[0], chunks[0], chunks[1], chunks[2]].concat();
      let extended = [blob.as_slice(), &[0u8; TAG_LEN]].concat();
      for tampered in [dropped_last, swapped, duplicated, extended] {
        assert!(decrypt_attachment(&encrypted.key, &tampered).is_err());
      }
    }

    #[test]
    fn rejects_changed_chunk_size_in_header() {
      let encrypted = encrypt_attachment(&sample(5000), CHUNK, &mut OsRng).unwrap();
      let mut tampered = encrypted.ciphertext.clone();
      tampered[1..5].copy_from_slice(&(2 * CHUNK).to_be_bytes());
      assert!(decrypt_attachment(&encrypted.key, &tampered).is_err());
    }

    #[test]
    fn rejects_malformed_headers() {
      let key = AttachmentKey::generate(&mut OsRng);
      assert!(matches!(
        decrypt_attachment(&key, &[]),
        Err(AttachmentError::MalformedHeader)
      ));
      assert!(matches!(
        decrypt_attachment(&key, &[1; 10]),
        Err(AttachmentError::MalformedHeader)
      ));
      let mut bad_version = encode_header(CHUNK, &[0; NONCE_PREFIX_LEN]);
      bad_version[0] = 2;
      assert!(matches!(
        AttachmentDecryptor::new(&key, &bad_version),
        Err(AttachmentError::UnsupportedVersion(2))
      ));
      for size in [0, MIN_CHUNK_SIZE - 1, MAX_CHUNK_SIZE + 1, u32::MAX] {
        let header = encode_header(size, &[0; NONCE_PREFIX_LEN]);
        assert!(matches!(
          AttachmentDecryptor::new(&key, &header),
          Err(AttachmentError::InvalidChunkSize(_))
        ));
      }
      // Header only, without the mandatory final chunk.
      let encrypted = encrypt_attachment(b"x", CHUNK, &mut OsRng).unwrap();
      assert!(decrypt_attachment(&encrypted.key, &encrypted.ciphertext[..HEADER_LEN]).is_err());
    }

    #[test]
    fn rejects_wrong_chunk_lengths_in_streaming_api() {
      let key = AttachmentKey::generate(&mut OsRng);
      let mut encryptor = AttachmentEncryptor::new(&key, CHUNK, &mut OsRng).unwrap();
      assert!(matches!(
        encryptor.encrypt_chunk(&[0; 10]),
        Err(AttachmentError::WrongChunkLength { .. })
      ));
      assert!(matches!(
        encryptor.finish(&sample(CHUNK as usize + 1)),
        Err(AttachmentError::WrongChunkLength { .. })
      ));
      assert!(matches!(
        AttachmentEncryptor::new(&key, MAX_CHUNK_SIZE + 1, &mut OsRng),
        Err(AttachmentError::InvalidChunkSize(_))
      ));
    }
  }

  mod ranges {
    use super::*;

    #[test]
    fn the_layout_matches_every_blob_size() {
      let chunk = CHUNK as usize;
      for len in [0, 1, chunk - 1, chunk, chunk + 1, 3 * chunk, 3 * chunk + 7] {
        let encrypted = encrypt_attachment(&sample(len), CHUNK, &mut OsRng).unwrap();
        let layout = AttachmentLayout::new(CHUNK, encrypted.ciphertext.len() as u64).unwrap();
        assert_eq!(layout.plaintext_len(), len as u64, "{len}");
        assert_eq!(layout.chunk_count(), chunk_count(len as u64, CHUNK), "{len}");
      }
    }

    #[test]
    fn any_range_decrypts_to_the_same_bytes_as_the_whole_file() {
      let chunk = CHUNK as usize;
      let plaintext = sample(5 * chunk + 300);
      let encrypted = encrypt_attachment(&plaintext, CHUNK, &mut OsRng).unwrap();
      let decryptor = range_decryptor(&encrypted);
      let len = plaintext.len() as u64;
      for (start, end) in [
        (0, 1),
        (0, len),
        (5, chunk as u64 + 9),
        (len - 1, len),
        (2 * chunk as u64, 3 * chunk as u64),
        (100, len + 50),
      ] {
        let span = decryptor.layout().span(start, end).unwrap();
        let ciphertext = &encrypted.ciphertext[span.ciphertext_start as usize..span.ciphertext_end as usize];
        let decrypted = decryptor.decrypt_span(&span, ciphertext).unwrap();
        let from = (start - span.plaintext_start) as usize;
        let end = end.min(len);
        assert_eq!(
          &decrypted.expose_secret()[from..from + (end - start) as usize],
          &plaintext[start as usize..end as usize],
          "{start}..{end}"
        );
      }
    }

    #[test]
    fn empty_and_past_the_end_ranges_have_no_span() {
      let encrypted = encrypt_attachment(&sample(3000), CHUNK, &mut OsRng).unwrap();
      let layout = *range_decryptor(&encrypted).layout();
      assert_eq!(layout.span(10, 10), None);
      assert_eq!(layout.span(3000, 4000), None);
      let empty = encrypt_attachment(&[], CHUNK, &mut OsRng).unwrap();
      assert_eq!(range_decryptor(&empty).layout().span(0, 1), None);
    }

    #[test]
    fn a_chunk_from_another_position_fails() {
      let chunk = CHUNK as usize;
      let encrypted = encrypt_attachment(&sample(4 * chunk), CHUNK, &mut OsRng).unwrap();
      let decryptor = range_decryptor(&encrypted);
      let first = decryptor.layout().span(0, 1).unwrap();
      let second = decryptor.layout().span(chunk as u64, chunk as u64 + 1).unwrap();
      let second_bytes =
        &encrypted.ciphertext[second.ciphertext_start as usize..second.ciphertext_end as usize];
      assert!(matches!(
        decryptor.decrypt_span(&first, second_bytes),
        Err(AttachmentError::DecryptionFailed)
      ));
    }

    #[test]
    fn a_wrong_length_from_the_server_fails_at_the_last_chunk() {
      let chunk = CHUNK as usize;
      let encrypted = encrypt_attachment(&sample(3 * chunk + 10), CHUNK, &mut OsRng).unwrap();
      let header = &encrypted.ciphertext[..HEADER_LEN];
      let real_len = encrypted.ciphertext.len() as u64;
      // Cut short by a chunk: the chunk now taken for the last was not encrypted as the last.
      let short =
        AttachmentRangeDecryptor::new(&encrypted.key, header, real_len - CHUNK as u64 - 16).unwrap();
      let span = short
        .layout()
        .span(short.layout().plaintext_len() - 1, short.layout().plaintext_len())
        .unwrap();
      let bytes = &encrypted.ciphertext[span.ciphertext_start as usize..span.ciphertext_end as usize];
      assert!(short.decrypt_span(&span, bytes).is_err());
      // Made longer: the real last chunk is decrypted as one in the middle.
      let long = AttachmentRangeDecryptor::new(&encrypted.key, header, real_len + CHUNK as u64 + 16).unwrap();
      let last = long
        .layout()
        .span(3 * chunk as u64, 3 * chunk as u64 + 1)
        .unwrap();
      let available = &encrypted.ciphertext[last.ciphertext_start as usize..];
      assert!(long.decrypt_span(&last, available).is_err());
    }

    #[test]
    fn the_wrong_key_or_changed_bytes_fail() {
      let encrypted = encrypt_attachment(&sample(5000), CHUNK, &mut OsRng).unwrap();
      let header = &encrypted.ciphertext[..HEADER_LEN];
      let len = encrypted.ciphertext.len() as u64;
      let other_key = AttachmentKey::generate(&mut OsRng);
      let wrong = AttachmentRangeDecryptor::new(&other_key, header, len).unwrap();
      let span = wrong.layout().span(0, 10).unwrap();
      let bytes = encrypted.ciphertext[span.ciphertext_start as usize..span.ciphertext_end as usize].to_vec();
      assert!(wrong.decrypt_span(&span, &bytes).is_err());
      let mut tampered = bytes.clone();
      tampered[3] ^= 1;
      assert!(
        range_decryptor(&encrypted)
          .decrypt_span(&span, &tampered)
          .is_err()
      );
      assert!(matches!(
        range_decryptor(&encrypted).decrypt_span(&span, &bytes[1..]),
        Err(AttachmentError::WrongChunkLength { .. })
      ));
    }

    #[test]
    fn impossible_blob_lengths_are_refused() {
      for len in [0, HEADER_LEN as u64, HEADER_LEN as u64 + 15] {
        assert!(AttachmentLayout::new(CHUNK, len).is_err(), "{len}");
      }
      // A body whose last chunk would be shorter than its tag.
      let one_full = HEADER_LEN as u64 + u64::from(CHUNK) + 16;
      assert!(AttachmentLayout::new(CHUNK, one_full + 5).is_err());
      assert!(AttachmentLayout::new(CHUNK, one_full + 16).is_ok());
      assert!(matches!(
        AttachmentLayout::new(MIN_CHUNK_SIZE, u64::MAX),
        Err(AttachmentError::TooManyChunks)
      ));
      assert!(
        AttachmentLayout::new(1, 1000).is_err(),
        "chunk size outside the bounds"
      );
    }

    fn range_decryptor(encrypted: &EncryptedAttachment) -> AttachmentRangeDecryptor {
      AttachmentRangeDecryptor::new(
        &encrypted.key,
        &encrypted.ciphertext[..HEADER_LEN],
        encrypted.ciphertext.len() as u64,
      )
      .unwrap()
    }
  }

  fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|index| (index % 251) as u8).collect()
  }
}
