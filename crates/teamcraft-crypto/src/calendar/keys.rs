//! A personal calendar's keys, a series' secret and the occurrence keys derived from it.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use rand_core::CryptoRngCore;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{CalendarCryptoError, MAX_RECURRENCE_ID_BYTES};
use crate::content_key::{ContentKey, ContentKeyError, ContentKeyId, KeyChain};
use crate::domain;
use crate::ids::{CalendarEventId, CalendarId};
use crate::secret::{SYMMETRIC_KEY_LEN, SymmetricKey};

/// Longest occurrence key the server accepts (`CalendarOccurrenceKey::MAX_LEN` in the wire types).
const MAX_OCCURRENCE_KEY_LEN: usize = 128;

/// The keys of one personal calendar, oldest first, with the one that seals new objects
/// (docs/calendar.md §5.2). Kept in the key bag, so every device of the user and a restored
/// account have them. A rotation (a device removed) adds a key and re-seals nothing: new objects
/// and edits use the new one, older objects stay readable.
#[derive(Debug)]
pub struct CalendarKeyRing {
  calendar_id: CalendarId,
  chain: KeyChain,
}

/// A series' own secret, random per series and sealed inside it: the key its overrides' occurrence
/// keys are derived under. It stays the same across edits and key rotations. Zeroized on drop.
pub struct SeriesSecret(SymmetricKey);

/// The opaque key an override is stored under (docs/calendar.md §5.3): base64url of an HMAC of the
/// calendar, the event and the `RECURRENCE-ID` under the series' secret, or the server's value
/// when reading.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OccurrenceKey(String);

impl CalendarKeyRing {
  /// A new calendar's ring with its first key current.
  pub fn generate(calendar_id: CalendarId, rng: &mut impl CryptoRngCore) -> Self {
    let mut ring = Self::empty(calendar_id);
    ring.chain.rotate(rng);
    ring
  }

  /// An empty ring, filled from the key bag with [`Self::insert`] and [`Self::set_current`].
  pub fn empty(calendar_id: CalendarId) -> Self {
    Self {
      calendar_id,
      chain: KeyChain::default(),
    }
  }

  pub fn calendar_id(&self) -> CalendarId {
    self.calendar_id
  }

  /// Adds a key and makes it current; the old ones stay for reading. The caller uploads the key
  /// bag before sealing anything with it, so the user's other devices can open it.
  pub fn rotate(&mut self, rng: &mut impl CryptoRngCore) -> &ContentKey {
    self.chain.rotate(rng)
  }

  /// Adds a key; the same key again is a no-op, other material under a known ID is refused.
  pub fn insert(&mut self, key: ContentKey) -> Result<(), ContentKeyError> {
    self.chain.insert(key)
  }

  pub fn set_current(&mut self, id: ContentKeyId) -> Result<(), ContentKeyError> {
    self.chain.set_current(id)
  }

  pub fn current(&self) -> Option<&ContentKey> {
    self.chain.current()
  }

  pub fn get(&self, id: ContentKeyId) -> Option<&ContentKey> {
    self.chain.get(id)
  }

  /// All keys, oldest first.
  pub fn keys(&self) -> &[ContentKey] {
    self.chain.keys()
  }
}

impl SeriesSecret {
  /// The secret of a new series.
  pub fn generate(rng: &mut impl CryptoRngCore) -> Self {
    Self(SymmetricKey::generate(rng))
  }

  /// Restores a secret this device stored with the opened series.
  pub fn from_bytes(bytes: [u8; SYMMETRIC_KEY_LEN]) -> Self {
    Self(SymmetricKey::from_bytes(bytes))
  }

  /// The secret's bytes, to store with the opened series in the local (encrypted) store.
  pub fn to_bytes(&self) -> Zeroizing<[u8; SYMMETRIC_KEY_LEN]> {
    Zeroizing::new(*self.0.expose_secret())
  }

  pub fn duplicate(&self) -> Self {
    Self(self.0.duplicate())
  }
}

impl fmt::Debug for SeriesSecret {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("SeriesSecret([redacted])")
  }
}

impl OccurrenceKey {
  /// The key of the override of `recurrence_id` (the `RECURRENCE-ID` value exactly as in the
  /// iCalendar data) of a series.
  pub fn derive(
    series_secret: &SeriesSecret,
    calendar_id: CalendarId,
    event_id: CalendarEventId,
    recurrence_id: &str,
  ) -> Result<Self, CalendarCryptoError> {
    if recurrence_id.len() > MAX_RECURRENCE_ID_BYTES {
      return Err(CalendarCryptoError::RecurrenceIdTooLong(recurrence_id.len()));
    }
    let mut body = Vec::with_capacity(8 + 16 + recurrence_id.len());
    body.extend_from_slice(&calendar_id.get().to_be_bytes());
    body.extend_from_slice(event_id.as_bytes());
    body.extend_from_slice(recurrence_id.as_bytes());
    // Invariant: HMAC takes a key of any length.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(series_secret.0.expose_secret()) else {
      unreachable!("HMAC accepts every key length");
    };
    mac.update(&domain::labeled(domain::CALENDAR_OCCURRENCE_KEY, &body));
    Ok(Self(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())))
  }

  /// The key as the server lists it: 1 to 128 characters of `A-Z a-z 0-9 - _ . : + = /`.
  pub fn parse(value: &str) -> Result<Self, CalendarCryptoError> {
    let is_valid = !value.is_empty()
      && value.len() <= MAX_OCCURRENCE_KEY_LEN
      && value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:+=/".contains(&byte));
    if is_valid {
      Ok(Self(value.to_owned()))
    } else {
      Err(CalendarCryptoError::InvalidOccurrenceKey)
    }
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }
}

/// The event ID of the series that a split of `event` at its occurrence `occurrence` (the
/// override key or `RECURRENCE-ID` text the app names it by) starts (docs/calendar.md §10.2):
/// derived, so a retry or another device making the same split writes the same series, never a
/// second one. A UUID of version 8 (RFC 9562) from SHA-256 over a label, the event and the key.
pub fn split_event_id(event: CalendarEventId, occurrence: &str) -> CalendarEventId {
  let mut body = event.as_bytes().to_vec();
  body.extend_from_slice(occurrence.as_bytes());
  let digest = Sha256::digest(domain::labeled(domain::CALENDAR_SPLIT_EVENT, &body));
  let mut bytes = [0u8; 16];
  bytes.copy_from_slice(&digest[..16]);
  bytes[6] = (bytes[6] & 0x0f) | 0x80;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  CalendarEventId::from_bytes(bytes)
}
