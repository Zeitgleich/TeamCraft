//! A team calendar's anchor and a personal calendar's sealed name (e2ee.md §4.15).
//!
//! - **Anchor.** The device of the member who creates or renames a team or whole-team calendar
//!   signs which calendar it is, its scope (a space or the workspace), its members group, the hash
//!   of its name and its edit rule (D6), with a version that grows with every change. Readers check
//!   it against what the server lists, so the server can't invent a calendar, move one to another
//!   space or group, rename one or change who edits its events. Who may manage team calendars
//!   (space admins) stays the server's word: space roles aren't signed facts; the reader checks that
//!   the signer is a member the signed roster vouches for. A whole-team calendar's signer must be a
//!   workspace owner or admin, which the roster does carry.
//! - **Details.** A personal calendar's name and colour are sealed under its own key ring, bound to
//!   the calendar; only the owner's devices read them. Once it is shared they are sealed under its
//!   group's key instead, still signed by a device of the owner.

use rand_core::CryptoRngCore;
use sha2::{Digest, Sha256};
use tls_codec::{DeserializeBytes as _, Serialize as _, TlsDeserializeBytes, TlsSerialize, TlsSize};

use super::{
  CalendarCryptoError, CalendarEditRule, CalendarScope, OpeningKeys, SealedObject, SealingKey, Writer,
  opening_key, sealing_key,
};
use crate::aead::{self, NONCE_LEN};
use crate::content_key::ContentKeyId;
use crate::domain;
use crate::identity::{DeviceKeyPair, DeviceSigningPublicKey, Ed25519Signature, SignedDeviceCertificate};
use crate::ids::{CalendarId, ConversationId, DeviceId, UserId};
use crate::membership::{IdentityDirectory, MembershipError};
use crate::padding;
use crate::secret::SecretBytes;

/// The anchor encoding this code writes and reads (2: scope and edit rule).
pub(crate) const ANCHOR_FORMAT: u8 = 2;
/// The sealed details encoding.
const DETAILS_FORMAT: u8 = 1;
/// Longest anchor the server keeps (`MAX_CALENDAR_ANCHOR_BYTES` in the wire types).
const MAX_ANCHOR_BYTES: usize = 8 * 1024;

/// What a team or whole-team calendar's anchor says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct TeamCalendarProperties {
  pub calendar_id: CalendarId,
  /// The space of a team calendar, or the workspace.
  pub scope: CalendarScope,
  /// The members group the calendar is sealed in (the space's or the workspace's).
  pub conversation_id: ConversationId,
  /// [`team_calendar_name_hash`] of the name, kept byte for byte by the server.
  pub name_hash: [u8; 32],
  /// Who edits an event (D6).
  pub edit_rule: CalendarEditRule,
  /// 1 at the creation, one up per rename or edit-rule change.
  pub version: u64,
}

/// A team calendar's anchor: the properties with the signing member's certificate and signature.
/// The `anchor` field of the calendar's create and update requests.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct SignedTeamCalendarAnchor {
  format: u8,
  pub(super) properties: TeamCalendarProperties,
  /// The signer's clock: shown, never decided on.
  signed_at_ms: u64,
  signer: SignedDeviceCertificate,
  signature: Ed25519Signature,
}

/// An anchor whose signature verified: what it says and who signed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifiedTeamCalendarAnchor {
  pub properties: TeamCalendarProperties,
  /// Whose device signed it; the reader checks the roster vouches for them.
  pub signer_user: UserId,
}

/// The encoding of a personal calendar's sealed details (the `ciphertext` of its
/// `SealedCalendarPayload`): a version that grows with every change (devices refuse a lower one),
/// the writing device, and its signature over the associated data, nonce and ciphertext.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub(super) struct SealedDetails {
  pub(super) format: u8,
  pub(super) version: u64,
  pub(super) writer_user_id: UserId,
  pub(super) writer_device_id: DeviceId,
  pub(super) nonce: [u8; NONCE_LEN],
  pub(super) ciphertext: Vec<u8>,
  pub(super) signature: Ed25519Signature,
}

#[derive(TlsSerialize, TlsSize)]
struct DetailsAad {
  format: u8,
  calendar_id: CalendarId,
  content_key_id: ContentKeyId,
  version: u64,
  writer_user_id: UserId,
  writer_device_id: DeviceId,
}

/// A personal calendar's opened details: the app's encoding of name and colour, their version,
/// and the device that wrote them (verified).
#[derive(Debug)]
pub struct OpenedCalendarDetails {
  pub body: SecretBytes,
  pub version: u64,
  pub writer: Writer,
}

/// The hash a team calendar's anchor carries for `name` (exactly as sent in the request).
pub fn team_calendar_name_hash(name: &str) -> [u8; 32] {
  Sha256::digest(domain::labeled(domain::TEAM_CALENDAR_NAME, name.as_bytes())).into()
}

impl TeamCalendarProperties {
  /// Whether the anchor names this calendar as the server lists it.
  pub fn check(
    &self,
    calendar_id: CalendarId,
    scope: CalendarScope,
    maybe_conversation_id: Option<ConversationId>,
    name: &str,
  ) -> Result<(), CalendarCryptoError> {
    let is_same = self.calendar_id == calendar_id
      && self.scope == scope
      && maybe_conversation_id == Some(self.conversation_id)
      && self.name_hash == team_calendar_name_hash(name);
    if is_same {
      Ok(())
    } else {
      Err(CalendarCryptoError::AnchorMismatch)
    }
  }
}

impl SignedTeamCalendarAnchor {
  /// Signs `properties` with the member's device; `certificate` must be that device's.
  pub fn sign(
    properties: TeamCalendarProperties,
    signed_at_ms: u64,
    device: &DeviceKeyPair,
    certificate: SignedDeviceCertificate,
  ) -> Result<Self, CalendarCryptoError> {
    let claimed = certificate.unverified();
    let own = device.public_keys();
    if claimed.user_id != device.user_id()
      || claimed.device_id != own.device_id
      || claimed.signing_key != own.signing_key
    {
      return Err(CalendarCryptoError::SignerMismatch);
    }
    let signature = device.sign_labeled(
      domain::TEAM_CALENDAR_ANCHOR,
      &anchor_body(ANCHOR_FORMAT, &properties, signed_at_ms)?,
    );
    Ok(Self {
      format: ANCHOR_FORMAT,
      properties,
      signed_at_ms,
      signer: certificate,
      signature,
    })
  }

  pub fn to_bytes(&self) -> Result<Vec<u8>, CalendarCryptoError> {
    Ok(self.tls_serialize_detached()?)
  }

  /// Parses an anchor within the server's size limit, in a known format.
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, CalendarCryptoError> {
    if bytes.len() > MAX_ANCHOR_BYTES {
      return Err(CalendarCryptoError::RecordTooLarge {
        size: bytes.len(),
        max: MAX_ANCHOR_BYTES,
      });
    }
    let anchor = Self::tls_deserialize_exact_bytes(bytes)?;
    if anchor.format != ANCHOR_FORMAT {
      return Err(CalendarCryptoError::UnsupportedVersion(anchor.format));
    }
    Ok(anchor)
  }

  /// The claimed signer: whose identity key to pin before [`Self::verify`].
  pub fn signer_user(&self) -> UserId {
    self.signer.unverified().user_id
  }

  /// The claimed properties; don't act on them before [`Self::verify`].
  pub fn unverified(&self) -> &TeamCalendarProperties {
    &self.properties
  }

  /// Checks the signer's certificate against its pinned identity key and the signature.
  pub fn verify(
    &self,
    directory: &impl IdentityDirectory,
  ) -> Result<VerifiedTeamCalendarAnchor, MembershipError> {
    let signer_user = self.signer.unverified().user_id;
    let pinned = directory
      .pinned_identity(signer_user)
      .ok_or(MembershipError::UnknownSigner(signer_user))?;
    let device = self
      .signer
      .verify(&pinned)
      .map_err(MembershipError::InvalidSignerCertificate)?;
    let body = anchor_body(self.format, &self.properties, self.signed_at_ms)
      .map_err(|_| MembershipError::InvalidSignature)?;
    device
      .signing_key()
      .verify_labeled(domain::TEAM_CALENDAR_ANCHOR, &body, &self.signature)
      .map_err(|_| MembershipError::InvalidSignature)?;
    Ok(VerifiedTeamCalendarAnchor {
      properties: self.properties,
      signer_user: device.user_id(),
    })
  }
}

/// Seals a personal calendar's details (the app's encoding of its name and colour) under the
/// current key of its own ring or, once it is shared (docs/calendar.md §5.4), of its group, bound to
/// the calendar and `version` (one above the version this device saw), padded like objects and
/// signed by `signer`. The epoch only tells the two forms apart: nobody but the owner writes
/// details, so no reader judges it.
pub fn seal_calendar_details(
  key: SealingKey<'_>,
  calendar_id: CalendarId,
  details: &[u8],
  version: u64,
  signer: &DeviceKeyPair,
  rng: &mut impl CryptoRngCore,
) -> Result<SealedObject, CalendarCryptoError> {
  let (key, maybe_epoch) = sealing_key(key, calendar_id)?;
  let writer = Writer {
    user_id: signer.user_id(),
    device_id: signer.device_id(),
  };
  let aad = details_aad(calendar_id, key.id(), version, writer)?;
  let padded = padding::pad(details).map_err(|_| CalendarCryptoError::EncryptionFailed)?;
  let (nonce, ciphertext) =
    aead::seal(key.key(), &aad, &padded, rng).map_err(|_| CalendarCryptoError::EncryptionFailed)?;
  let signature = signer.sign_labeled(
    domain::CALENDAR_DETAILS_SIGNATURE,
    &details_signing_input(&aad, &nonce, &ciphertext),
  );
  let envelope = SealedDetails {
    format: DETAILS_FORMAT,
    version,
    writer_user_id: writer.user_id,
    writer_device_id: writer.device_id,
    nonce,
    ciphertext,
    signature,
  }
  .tls_serialize_detached()?;
  Ok(SealedObject {
    content_key_id: key.id(),
    maybe_epoch,
    envelope,
  })
}

/// The device that claims to have written sealed details: whose signing key to look up (on the
/// owner's signed device list) before [`open_calendar_details`].
pub fn calendar_details_writer(sealed: &SealedObject) -> Result<Writer, CalendarCryptoError> {
  let details = SealedDetails::tls_deserialize_exact_bytes(&sealed.envelope)?;
  Ok(Writer {
    user_id: details.writer_user_id,
    device_id: details.writer_device_id,
  })
}

/// Opens a personal calendar's sealed details with its ring, checking the writer's signature
/// (`writer_key` from the writing device's verified listing). The caller refuses a version below
/// the one it saw and a writer that isn't the owner's listed device.
pub fn open_calendar_details(
  keys: OpeningKeys<'_>,
  calendar_id: CalendarId,
  sealed: &SealedObject,
  writer_key: &DeviceSigningPublicKey,
) -> Result<OpenedCalendarDetails, CalendarCryptoError> {
  let key = opening_key(keys, calendar_id, sealed)?;
  let details = SealedDetails::tls_deserialize_exact_bytes(&sealed.envelope)?;
  if details.format != DETAILS_FORMAT {
    return Err(CalendarCryptoError::UnsupportedVersion(details.format));
  }
  let writer = Writer {
    user_id: details.writer_user_id,
    device_id: details.writer_device_id,
  };
  let aad = details_aad(calendar_id, sealed.content_key_id, details.version, writer)?;
  writer_key
    .verify_labeled(
      domain::CALENDAR_DETAILS_SIGNATURE,
      &details_signing_input(&aad, &details.nonce, &details.ciphertext),
      &details.signature,
    )
    .map_err(|_| CalendarCryptoError::InvalidSignature)?;
  let padded = aead::open(key.key(), &details.nonce, &aad, &details.ciphertext)
    .map_err(|_| CalendarCryptoError::DecryptionFailed)?;
  let plaintext = padding::unpad(padded.expose_secret())
    .map_err(|_| CalendarCryptoError::Malformed)?
    .to_vec();
  Ok(OpenedCalendarDetails {
    body: SecretBytes::new(plaintext),
    version: details.version,
    writer,
  })
}

/// Refuses details older than the version this device saw (the server serving a rename's
/// predecessor again); the same version is the same details delivered again.
pub fn check_details_version(
  maybe_seen: Option<u64>,
  opened: &OpenedCalendarDetails,
) -> Result<(), CalendarCryptoError> {
  match maybe_seen {
    Some(seen) if opened.version < seen => Err(CalendarCryptoError::RolledBack {
      floor: seen,
      offered: opened.version,
    }),
    _ => Ok(()),
  }
}

fn anchor_body(
  format: u8,
  properties: &TeamCalendarProperties,
  signed_at_ms: u64,
) -> Result<Vec<u8>, CalendarCryptoError> {
  let mut body = vec![format];
  body.extend_from_slice(&properties.tls_serialize_detached()?);
  body.extend_from_slice(&signed_at_ms.to_be_bytes());
  Ok(body)
}

fn details_aad(
  calendar_id: CalendarId,
  content_key_id: ContentKeyId,
  version: u64,
  writer: Writer,
) -> Result<Vec<u8>, CalendarCryptoError> {
  let aad = DetailsAad {
    format: DETAILS_FORMAT,
    calendar_id,
    content_key_id,
    version,
    writer_user_id: writer.user_id,
    writer_device_id: writer.device_id,
  };
  Ok(domain::labeled(
    domain::CALENDAR_DETAILS_AAD,
    &aad.tls_serialize_detached()?,
  ))
}

fn details_signing_input(aad: &[u8], nonce: &[u8; NONCE_LEN], ciphertext: &[u8]) -> Vec<u8> {
  let mut input = Vec::with_capacity(aad.len() + 8 + NONCE_LEN + ciphertext.len());
  input.extend_from_slice(&(aad.len() as u64).to_be_bytes());
  input.extend_from_slice(aad);
  input.extend_from_slice(nonce);
  input.extend_from_slice(ciphertext);
  input
}
