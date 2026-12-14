//! Thumbnails by reference (issue #2674). The core's answers name a thumbnail ([`ThumbnailRef`])
//! instead of carrying its bytes: an album's thumbnails were megabytes in every read of its message
//! and of a draft, read again on every change and every upload tick. The app reads the bytes once
//! with [`crate::remote::ChatQuery::Thumbnails`] and keeps them under [`ThumbnailKey`].
//!
//! A key is the SHA-256 of the bytes: equal pictures share one, a changed picture gets a new one,
//! and no message, sender or server can make another picture's key show its own.

use serde::{Deserialize, Serialize};

use crate::actions::{ComposerLinkPreview, FileInfo, LinkPreview, MessageExtras, PixelSize};
use crate::remote::ChatAnswer;

/// A thumbnail named by its content ([`Self::of`]). In an answer the bytes are with the core,
/// which hands them out by [`Self::key`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThumbnailRef {
  pub key: ThumbnailKey,
  /// Width and height of the thumbnail, from its header: the app lays the picture out before the
  /// bytes are there. `None` for a format whose header isn't read here.
  #[serde(rename = "size", default, skip_serializing_if = "Option::is_none")]
  pub maybe_size: Option<PixelSize>,
}

/// SHA-256 of a thumbnail's bytes, in lowercase hex.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThumbnailKey(String);

/// A thumbnail as [`crate::remote::ChatQuery::Thumbnails`] answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThumbnailBytes {
  pub key: ThumbnailKey,
  /// JPEG, PNG or WebP. `None` when the core doesn't hold it (any more): the next answer that
  /// names it holds it again. Base64 in JSON ([`teamcraft_proto::picture_bytes`]).
  #[serde(rename = "bytes", default, with = "teamcraft_proto::picture_bytes")]
  pub maybe_bytes: Option<Vec<u8>>,
}

impl ThumbnailRef {
  /// The reference to `bytes`: their hash, and their size from the header.
  pub fn of(bytes: &[u8]) -> Self {
    Self {
      key: ThumbnailKey::of(bytes),
      maybe_size: thumbnail_size(bytes).map(|(width, height)| PixelSize { width, height }),
    }
  }

  /// Width and height, as [`thumbnail_size`] reads them from the bytes.
  pub fn size(&self) -> Option<(u32, u32)> {
    self.maybe_size.map(|size| (size.width, size.height))
  }
}

impl ThumbnailKey {
  pub fn of(bytes: &[u8]) -> Self {
    Self(crate::media::to_hex(
      &teamcraft_crypto::attachment::content_sha256(bytes),
    ))
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl From<String> for ThumbnailKey {
  fn from(key: String) -> Self {
    Self(key)
  }
}

impl std::fmt::Display for ThumbnailKey {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.0)
  }
}

/// The thumbnails `answer` names: what an app fetches before it shows the answer, so the pictures
/// are there on the first paint.
pub fn named_in(answer: &ChatAnswer) -> Vec<&ThumbnailKey> {
  let mut keys = Vec::new();
  match answer {
    ChatAnswer::MessageExtras { extras } => extras.iter().for_each(|extras| of_extras(extras, &mut keys)),
    ChatAnswer::ConversationFile { maybe_file } => {
      maybe_file.iter().for_each(|file| of_file(file, &mut keys))
    },
    ChatAnswer::Files { files } | ChatAnswer::FilesPage { files, .. } => {
      files.iter().for_each(|file| of_file(file, &mut keys));
    },
    ChatAnswer::MediaPage { page } => page.files.iter().for_each(|file| of_file(file, &mut keys)),
    ChatAnswer::DraftFiles { files } => keys.extend(
      files
        .iter()
        .filter_map(|item| item.maybe_thumbnail.as_ref())
        .map(|reference| &reference.key),
    ),
    ChatAnswer::ComposerLinkPreview {
      preview: ComposerLinkPreview::Ready { preview },
    } => of_link_preview(preview, &mut keys),
    ChatAnswer::LinkPage { page } => page
      .links
      .iter()
      .filter_map(|link| link.maybe_preview.as_ref())
      .for_each(|preview| of_link_preview(preview, &mut keys)),
    _ => {},
  }
  keys
}

fn of_extras<'a>(extras: &'a MessageExtras, keys: &mut Vec<&'a ThumbnailKey>) {
  extras.files.iter().for_each(|file| of_file(file, keys));
  if let Some(reference) = extras
    .maybe_reply
    .as_ref()
    .and_then(|reply| reply.maybe_attachment.as_ref())
    .and_then(|attachment| attachment.maybe_thumbnail.as_ref())
  {
    keys.push(&reference.key);
  }
  if let Some(preview) = &extras.maybe_link_preview {
    of_link_preview(preview, keys);
  }
}

fn of_file<'a>(file: &'a FileInfo, keys: &mut Vec<&'a ThumbnailKey>) {
  if let Some(reference) = &file.maybe_thumbnail {
    keys.push(&reference.key);
  }
}

fn of_link_preview<'a>(preview: &'a LinkPreview, keys: &mut Vec<&'a ThumbnailKey>) {
  if let Some(reference) = &preview.maybe_image {
    keys.push(&reference.key);
  }
}

/// The media type of thumbnail bytes from their magic bytes: senders made PNGs, newer ones may make
/// JPEGs, and the message doesn't say which.
pub fn thumbnail_type(bytes: &[u8]) -> &'static str {
  if bytes.starts_with(&JPEG_START) {
    "image/jpeg"
  } else if is_webp(bytes) {
    "image/webp"
  } else {
    "image/png"
  }
}

/// Width and height of a PNG, JPEG or WebP thumbnail from its header; `None` for anything else.
pub fn thumbnail_size(bytes: &[u8]) -> Option<(u32, u32)> {
  let (width, height) = if bytes.starts_with(&JPEG_START) {
    jpeg_size(bytes)?
  } else if is_webp(bytes) {
    webp_size(bytes)?
  } else {
    png_size(bytes)?
  };
  (width > 0 && height > 0).then_some((width, height))
}

const JPEG_START: [u8; 3] = [0xff, 0xd8, 0xff];

fn is_webp(bytes: &[u8]) -> bool {
  bytes.get(..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")
}

/// The size from the first chunk of a WebP file: lossy (`VP8 `), lossless (`VP8L`) or extended
/// (`VP8X`, canvas size).
fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
  let little = |range: std::ops::Range<usize>| -> Option<u32> {
    let slice = bytes.get(range)?;
    Some(
      slice
        .iter()
        .rev()
        .fold(0, |value, byte| (value << 8) | u32::from(*byte)),
    )
  };
  match bytes.get(12..16)? {
    b"VP8 " => {
      // Frame tag (3 bytes), start code 9d 01 2a, then 14-bit width and height.
      if bytes.get(23..26)? != [0x9d, 0x01, 0x2a] {
        return None;
      }
      Some((little(26..28)? & 0x3fff, little(28..30)? & 0x3fff))
    },
    b"VP8L" => {
      if *bytes.get(20)? != 0x2f {
        return None;
      }
      let packed = little(21..25)?;
      Some(((packed & 0x3fff) + 1, ((packed >> 14) & 0x3fff) + 1))
    },
    b"VP8X" => Some((little(24..27)? + 1, little(27..30)? + 1)),
    _ => None,
  }
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
  const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
  if bytes.get(..8)? != SIGNATURE || bytes.get(12..16)? != b"IHDR" {
    return None;
  }
  let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
  let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
  Some((width, height))
}

/// Walks the JPEG segments to the first start-of-frame marker, which holds the size.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
  let mut at = 2;
  loop {
    if *bytes.get(at)? != 0xff {
      return None;
    }
    let marker = *bytes.get(at + 1)?;
    // Padding between segments.
    if marker == 0xff {
      at += 1;
      continue;
    }
    let length = usize::from(u16::from_be_bytes([*bytes.get(at + 2)?, *bytes.get(at + 3)?]));
    // SOF0 to SOF15, without DHT (C4), JPG (C8) and DAC (CC).
    if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
      let height = u16::from_be_bytes([*bytes.get(at + 5)?, *bytes.get(at + 6)?]);
      let width = u16::from_be_bytes([*bytes.get(at + 7)?, *bytes.get(at + 8)?]);
      return Some((u32::from(width), u32::from(height)));
    }
    if length < 2 {
      return None;
    }
    at += 2 + length;
  }
}
