//! A team calendar's anchor and a personal calendar's sealed name (e2ee.md §4.15).
//!
//! - **Anchor.** The device of the member who creates or renames a team calendar signs which
//!   calendar it is, its space, its members group and the hash of its name, with a version that
//!   grows with every rename. Readers check it against what the server lists, so the server can't
//!   invent a team calendar, move one to another space or group, or rename one. Who may manage
//!   team calendars (space admins) stays the server's word: space roles aren't signed facts; the
//!   reader checks that the signer is a member the signed roster vouches for.
//! - **Details.** A personal calendar's name and colour are sealed under its own key ring, bound to
//!   the calendar; only the owner's devices read them.

use rand_core::CryptoRngCore;
use sha2::{Digest, Sha256};
use tls_codec::{DeserializeBytes as _, Serialize as _, TlsDeserializeBytes, TlsSerialize, TlsSize};

use super::{CalendarCryptoError, CalendarKeyRing, SealedObject};
use crate::aead::{self, NONCE_LEN};
use crate::content_key::ContentKeyId;
use crate::domain;
use crate::identity::{DeviceKeyPair, Ed25519Signature, SignedDeviceCertificate};
use crate::ids::{CalendarId, ConversationId, SpaceId, UserId};
use crate::membership::{IdentityDirectory, MembershipError};
use crate::padding;
use crate::secret::SecretBytes;

/// The anchor encoding this code writes and reads.
const ANCHOR_FORMAT: u8 = 1;
/// The sealed details encoding.
const DETAILS_FORMAT: u8 = 1;
/// Longest anchor the server keeps (`MAX_CALENDAR_ANCHOR_BYTES` in the wire types).
const MAX_ANCHOR_BYTES: usize = 8 * 1024;

/// What a team calendar's anchor says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct TeamCalendarProperties {
  pub calendar_id: CalendarId,
  pub space_id: SpaceId,
  /// The space's members group the calendar is sealed in.
  pub conversation_id: ConversationId,
  /// [`team_calendar_name_hash`] of the name, kept byte for byte by the server.
  pub name_hash: [u8; 32],
  /// 1 at the creation, one up per rename.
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
/// `SealedCalendarPayload`).
#[derive(TlsSerialize, TlsDeserializeBytes, TlsSize)]
struct SealedDetails {
  format: u8,
  nonce: [u8; NONCE_LEN],
  ciphertext: Vec<u8>,
}

#[derive(TlsSerialize, TlsSize)]
struct DetailsAad {
  format: u8,
  calendar_id: CalendarId,
  content_key_id: ContentKeyId,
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
    space_id: SpaceId,
    maybe_conversation_id: Option<ConversationId>,
    name: &str,
  ) -> Result<(), CalendarCryptoError> {
    let is_same = self.calendar_id == calendar_id
      && self.space_id == space_id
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
/// ring's current key, bound to the calendar, padded like objects.
pub fn seal_calendar_details(
  ring: &CalendarKeyRing,
  details: &[u8],
  rng: &mut impl CryptoRngCore,
) -> Result<SealedObject, CalendarCryptoError> {
  let key = ring.current().ok_or(CalendarCryptoError::NoCurrentKey)?;
  let aad = details_aad(ring.calendar_id(), key.id())?;
  let padded = padding::pad(details).map_err(|_| CalendarCryptoError::EncryptionFailed)?;
  let (nonce, ciphertext) =
    aead::seal(key.key(), &aad, &padded, rng).map_err(|_| CalendarCryptoError::EncryptionFailed)?;
  let envelope = SealedDetails {
    format: DETAILS_FORMAT,
    nonce,
    ciphertext,
  }
  .tls_serialize_detached()?;
  Ok(SealedObject {
    content_key_id: key.id(),
    maybe_epoch: None,
    envelope,
  })
}

/// Opens a personal calendar's sealed details with its ring.
pub fn open_calendar_details(
  ring: &CalendarKeyRing,
  sealed: &SealedObject,
) -> Result<SecretBytes, CalendarCryptoError> {
  if sealed.maybe_epoch.is_some() {
    return Err(CalendarCryptoError::EpochMismatch);
  }
  let details = SealedDetails::tls_deserialize_exact_bytes(&sealed.envelope)?;
  if details.format != DETAILS_FORMAT {
    return Err(CalendarCryptoError::UnsupportedVersion(details.format));
  }
  let key = ring
    .get(sealed.content_key_id)
    .ok_or(CalendarCryptoError::UnknownKey(sealed.content_key_id))?;
  let aad = details_aad(ring.calendar_id(), sealed.content_key_id)?;
  let padded = aead::open(key.key(), &details.nonce, &aad, &details.ciphertext)
    .map_err(|_| CalendarCryptoError::DecryptionFailed)?;
  let plaintext = padding::unpad(padded.expose_secret())
    .map_err(|_| CalendarCryptoError::Malformed)?
    .to_vec();
  Ok(SecretBytes::new(plaintext))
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
) -> Result<Vec<u8>, CalendarCryptoError> {
  let aad = DetailsAad {
    format: DETAILS_FORMAT,
    calendar_id,
    content_key_id,
  };
  Ok(domain::labeled(
    domain::CALENDAR_DETAILS_AAD,
    &aad.tls_serialize_detached()?,
  ))
}
