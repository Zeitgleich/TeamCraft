//! Calendar objects (e2ee.md §4.15, docs/calendar.md §5.2): events, tasks and occurrence overrides
//! sealed for the server, and their signed deletions.
//!
//! An object is padded to a size bucket ([`crate::padding`]) and sealed with XChaCha20-Poly1305
//! under a random 192-bit nonce. The key is a personal calendar's own key ([`CalendarKeyRing`], kept
//! in the key bag) or the current content key of the space's `space_members` group (team
//! calendars). The associated data binds everything the server stores next to the ciphertext and
//! could otherwise relabel: the calendar, the event, an override's occurrence, the entry kind,
//! whether it is a deletion, the revision the write was based on, the protection, the key and its
//! epoch, and the writing user and device. The writing device signs the associated data, nonce and
//! ciphertext, so another member holding the same key can't write in its name.
//!
//! What the AD can't stop is the server serving an *older* signed revision, or hiding one. Devices
//! keep the highest `based_on_revision` they saw per object ([`check_revision`]), deletions are
//! signed tombstones, and a team writer is judged against its membership and the key's age
//! ([`judge_team_writer`]). A fresh device can't detect a hidden object or a first-served old
//! revision (docs/calendar.md §5.2, "Known limit").
//!
//! **Occurrence keys.** An override is stored under its event with an opaque key the server can't
//! map to a time (§5.3): an HMAC of the calendar, the event and its `RECURRENCE-ID` under the
//! series' own [`SeriesSecret`]. The secret is random per series and travels sealed inside the
//! series object, so it doesn't change when a calendar key rotates; every reader of the series has
//! it. The `RECURRENCE-ID` travels sealed inside the override, and opening checks it derives to the
//! key the server stored it under: an override can't be moved to another event or occurrence.

mod anchor;
mod keys;
mod protection;
mod share;

use rand_core::CryptoRngCore;
use tls_codec::{
  DeserializeBytes as _, Serialize as _, TlsDeserializeBytes, TlsSerialize, TlsSize, VLByteSlice,
};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

#[cfg(test)]
pub(crate) use self::anchor::ANCHOR_FORMAT;
pub use self::anchor::{
  OpenedCalendarDetails, SignedTeamCalendarAnchor, TeamCalendarProperties, VerifiedTeamCalendarAnchor,
  calendar_details_writer, check_details_version, open_calendar_details, seal_calendar_details,
  team_calendar_name_hash,
};
pub use self::keys::{CalendarKeyRing, OccurrenceKey, SeriesSecret, split_event_id};
pub use self::protection::{
  CALENDAR_PROTECTION_AAD_MAGIC, CALENDAR_PROTECTIONS_EXTENSION_TYPE, CaldavPolicy, HeldCaldavPolicy,
  ProtectionAdvance, ProtectionSwitch, SignedProtectionSwitch, SignedTeamProtectionChange,
  TeamCalendarProtection, TeamCalendarProtections, TeamProtectionChange, accept_protection_switch,
};
pub use self::share::{
  CALENDAR_SHARE_AAD_MAGIC, CALENDAR_SHARE_EXTENSION_TYPE, EndedGrant, FormerEditor, HistorySeal,
  MAX_SHARE_GRANTS, ShareAccess, ShareAccessList, ShareGrant, ShareLevel, ShareOwner, ShareProgress,
  ShareTarget, ShareWriterStanding, SignedShareAccessList,
};
use crate::aead::{self, NONCE_LEN};
use crate::content_key::{ContentKey, ContentKeyId, ContentKeyRing};
use crate::domain;
use crate::identity::{DeviceKeyPair, DeviceSigningPublicKey, Ed25519Signature};
use crate::ids::{CalendarEventId, CalendarId, DeviceId, SpaceId, UserId};
use crate::padding::{self, PaddingError};
use crate::secret::SecretBytes;

/// The sealed object encoding this code writes and reads.
pub(crate) const CALENDAR_OBJECT_VERSION: u8 = 1;
/// Longest `RECURRENCE-ID` value sealed into an override (an iCalendar date-time with a time zone
/// reference is far shorter).
pub const MAX_RECURRENCE_ID_BYTES: usize = 256;

/// A sealed object or tombstone as it goes into the API's `SealedCalendarPayload`: the key that
/// opens it (`content_key_id`, `mls_epoch`) and the envelope (`ciphertext`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedObject {
  pub content_key_id: ContentKeyId,
  /// The group epoch the sealing device was in (team calendars); `None` for a personal calendar.
  pub maybe_epoch: Option<u64>,
  /// [`SealedEnvelope`] bytes.
  pub envelope: Vec<u8>,
}

/// The key to seal with: the current one of the ring.
#[derive(Clone, Copy, Debug)]
pub enum SealingKey<'a> {
  Personal(&'a CalendarKeyRing),
  /// The `space_members` group's ring and the epoch this device is in.
  Team {
    ring: &'a ContentKeyRing,
    epoch: u64,
  },
}

/// The keys to open with; the object names which one.
#[derive(Clone, Copy, Debug)]
pub enum OpeningKeys<'a> {
  Personal(&'a CalendarKeyRing),
  Team(&'a ContentKeyRing),
}

/// Where an object sits, as the server lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectAddress {
  pub calendar_id: CalendarId,
  pub event_id: CalendarEventId,
  /// An override of one occurrence; `None` for the series (or single event) itself.
  pub maybe_occurrence: Option<OccurrenceKey>,
}

/// The user and device that wrote an object: the sealing device, or the server's
/// `writer_user_id` / `writer_device_id` when opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Writer {
  pub user_id: UserId,
  pub device_id: DeviceId,
}

/// What a write is based on, signed with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteBasis {
  /// The revision the server stored when this write was made (the request's `base_revision`, 0
  /// for a new object). The server assigns the new revision after sealing, so this one is bound:
  /// along an object's history it only grows.
  pub based_on_revision: u64,
  /// How far the writer had synced the calendar: the `sync_token`'s change number of its last
  /// sync, never below `based_on_revision`. For a new object the only sign of when it was
  /// written (crypto review 2, point 1); see [`judge_team_writer`].
  pub synced_revision: u64,
  /// The calendar's protection counter the writer saw (docs/calendar.md §5.1).
  pub protection_counter: u64,
}

/// What an object holds.
#[derive(Clone, Copy, Debug)]
pub enum ObjectContent<'a> {
  /// A series or single event or task: the iCalendar body and the series' secret, kept the same
  /// across edits ([`SeriesSecret::generate`] for a new object).
  Series {
    series_secret: &'a SeriesSecret,
    body: &'a [u8],
  },
  /// One occurrence's override: the parent series' secret, its `RECURRENCE-ID` exactly as in the
  /// iCalendar data, and the body. The address must name [`OccurrenceKey::derive`] of them.
  Override {
    series_secret: &'a SeriesSecret,
    recurrence_id: &'a str,
    body: &'a [u8],
  },
}

/// What the writer signed besides the content, read from an opened object or tombstone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SealInfo {
  pub based_on_revision: u64,
  pub synced_revision: u64,
  pub protection_counter: u64,
  pub content_key_id: ContentKeyId,
  pub maybe_epoch: Option<u64>,
}

/// An opened object.
#[derive(Debug)]
pub struct OpenedObject {
  /// The iCalendar body.
  pub body: SecretBytes,
  /// A series' secret, to seal its edits and to open and write its overrides; `None` for an
  /// override.
  pub maybe_series_secret: Option<SeriesSecret>,
  /// An override's `RECURRENCE-ID`, checked against its occurrence key.
  pub maybe_recurrence_id: Option<String>,
  pub info: SealInfo,
}

/// How a writer's object is to be shown ([`judge_team_writer`], [`judge_personal_writer`]). Only
/// an `Err` of those drops an object; every variant here is shown, all but `Verified` marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Authorship {
  /// Signed by a member's device under a key it held as a member.
  Verified,
  /// Signed by the device the object names, but this device can't tell whether it was a member
  /// when it wrote (it left before this device joined, or the key's epochs aren't known here):
  /// shown as "author no longer verifiable" (crypto review 2, point 5).
  UnverifiableAuthor,
  /// Signed by a member, but sealed under a key that had been replaced by the time of the write,
  /// or first seen here only after its device was removed (docs/calendar.md §5.2): shown, marked
  /// as suspicious.
  StaleKey,
}

/// A team writer's device in the `space_members` group, from the device's own record of commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignerStanding {
  /// The first epoch the writer's device was a member in.
  pub joined_epoch: u64,
  /// The epoch whose commit removed it; `None` while it is a member.
  pub maybe_removed_epoch: Option<u64>,
}

/// What the reading device knows of the key an object was sealed under.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyStanding {
  /// The lowest write position ([`SealInfo::position`]) of any object of this calendar the device
  /// saw sealed under a later key (a later epoch for team calendars, a later key of the ring for
  /// personal ones): a write at that position or later was made after the key was replaced.
  pub maybe_superseded_at_revision: Option<u64>,
  /// Team calendars: the epochs the key was the group's current key in, as this device recorded
  /// them; `None` when it doesn't know (the object is then at most
  /// [`Authorship::UnverifiableAuthor`]).
  pub maybe_epochs: Option<KeyEpochs>,
}

/// The epochs a team key was current in: from the epoch it was distributed in up to the one whose
/// key replaced it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEpochs {
  pub introduced_epoch: u64,
  /// `None` while it is the current key.
  pub maybe_replaced_epoch: Option<u64>,
}

/// What the reading device knows of a team object's writer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamWriterFacts {
  /// The writer device's membership as this device saw it; `None` for a device it never saw in
  /// the group (one that left before this device joined).
  pub maybe_signer: Option<SignerStanding>,
  pub key: KeyStanding,
  /// This device saw the object (this revision of it) for the first time only after it had seen
  /// the writer's device removed from the group.
  pub is_first_seen_after_removal: bool,
}

/// Where a personal calendar's writing device stands on the owner's signed device list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceListing {
  Listed,
  /// Revoked; `is_first_seen_after_revocation`: this device saw the object only after it saw
  /// the revocation.
  Revoked {
    is_first_seen_after_revocation: bool,
  },
  /// The signed list doesn't name it (or isn't known yet): its objects aren't the owner's.
  Unlisted,
}

/// The encoding of [`SealedObject::envelope`].
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
struct SealedEnvelope {
  version: u8,
  state: ObjectState,
  based_on_revision: u64,
  synced_revision: u64,
  protection_counter: u64,
  nonce: [u8; NONCE_LEN],
  ciphertext: Vec<u8>,
  signature: Ed25519Signature,
}

/// Whether an envelope is a live object or its deletion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
enum ObjectState {
  Live = 1,
  Deleted = 2,
}

/// What an object's entry is (docs/calendar.md §4.3); visible to the server, so bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum CalendarEntryKind {
  Event = 1,
  Task = 2,
}

/// Whose calendar a group-sealed calendar is (docs/calendar.md §4.2, §4.2a): a space's team
/// calendar or one of the whole workspace. Named by the calendar's anchor and its protection
/// changes, and by the members group's anchor kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum CalendarScope {
  /// A space's team calendar, in the space's `space_members` group.
  Space { space_id: SpaceId } = 1,
  /// A whole-team calendar, in the instance's one `workspace_members` group.
  Workspace = 2,
}

/// Who edits an event of a team or whole-team calendar (docs/calendar.md §4.2b, D6), carried by
/// the calendar's signed anchor so the server can't change it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum CalendarEditRule {
  /// Every member of the calendar.
  #[default]
  Everyone = 1,
  /// The event's creator and the workspace's owners and admins.
  CreatorAndAdmins = 2,
}

/// A calendar's protection (docs/calendar.md §5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum CalendarProtection {
  Encrypted = 1,
  ServerReadable = 2,
}

/// The associated data of an object or tombstone.
#[derive(TlsSerialize, TlsSize)]
struct ObjectAad<'a> {
  version: u8,
  calendar_id: CalendarId,
  event_id: CalendarEventId,
  maybe_occurrence: Option<VLByteSlice<'a>>,
  /// `None` for a tombstone: a deletion names no kind.
  maybe_entry_kind: Option<CalendarEntryKind>,
  state: ObjectState,
  based_on_revision: u64,
  synced_revision: u64,
  /// Always `Encrypted`: only encrypted calendars hold sealed objects.
  protection: CalendarProtection,
  protection_counter: u64,
  content_key_id: ContentKeyId,
  maybe_epoch: Option<u64>,
  writer_user_id: UserId,
  writer_device_id: DeviceId,
}

/// The sealed plaintext, padded before sealing. Zeroized on drop.
#[derive(Zeroize, ZeroizeOnDrop, TlsSerialize, TlsDeserializeBytes, TlsSize)]
struct ObjectInner {
  maybe_series_secret: Option<[u8; 32]>,
  maybe_recurrence_id: Option<Vec<u8>>,
  body: Vec<u8>,
}

/// Why a calendar object, tombstone or protection record was refused or couldn't be made.
#[derive(Debug, thiserror::Error)]
pub enum CalendarCryptoError {
  #[error("the calendar has no current key")]
  NoCurrentKey,
  #[error("content key {0:?} is not available on this device")]
  UnknownKey(ContentKeyId),
  #[error("the key ring belongs to calendar {ring}, the object to calendar {object}")]
  WrongCalendar { ring: CalendarId, object: CalendarId },
  #[error("a personal calendar's object names an epoch, or a team calendar's names none")]
  EpochMismatch,
  #[error("unsupported sealed object version {0}")]
  UnsupportedVersion(u8),
  #[error("the signing device isn't the writer")]
  SignerMismatch,
  #[error("the object isn't signed by its writer's device")]
  InvalidSignature,
  #[error("encryption failed")]
  EncryptionFailed,
  #[error("the object could not be decrypted (wrong key, wrong metadata or tampered)")]
  DecryptionFailed,
  #[error("the sealed content is malformed")]
  Malformed,
  #[error("expected a live object, got a tombstone")]
  IsTombstone,
  #[error("expected a tombstone, got a live object")]
  NotTombstone,
  #[error("the content doesn't match the address (series against override, or another occurrence)")]
  OccurrenceMismatch,
  #[error("opening an override needs its series' secret")]
  MissingSeriesSecret,
  #[error("a recurrence ID of {0} bytes is too long")]
  RecurrenceIdTooLong(usize),
  #[error("an occurrence key must be 1 to 128 characters of A-Z a-z 0-9 - _ . : + = /")]
  InvalidOccurrenceKey,
  #[error("object based on revision {offered}, but revision {floor} was seen")]
  RolledBack { floor: u64, offered: u64 },
  #[error("the server's revision {server} isn't above the signed base revision {based_on}")]
  RevisionNotAfterBase { server: u64, based_on: u64 },
  #[error("the writer's device wasn't a member of the group in epoch {epoch}")]
  SignerNotMember { epoch: u64 },
  #[error("written with a key replaced before, by a device removed since")]
  SealedAfterRemoval,
  #[error("the key wasn't the group's key in epoch {epoch}")]
  KeyNotOfEpoch { epoch: u64 },
  #[error("the writing device isn't on the owner's signed device list")]
  DeviceNotListed,
  #[error("the anchor names another calendar, space, group or name than the server lists")]
  AnchorMismatch,
  #[error("the sync position is below the base revision")]
  SyncedBeforeBase,
  #[error("the record belongs to calendar {actual}, expected {expected}")]
  WrongRecordCalendar {
    expected: CalendarId,
    actual: CalendarId,
  },
  #[error("the record isn't the owner's")]
  WrongOwner,
  #[error("protection counter {offered} is below {seen}, which this device saw")]
  CounterRolledBack { seen: u64, offered: u64 },
  #[error("protection counter {0} was seen with another protection")]
  CounterConflict(u64),
  #[error("protection record of {size} bytes is larger than {max}")]
  RecordTooLarge { size: usize, max: usize },
  #[error("{0} may not edit this shared calendar, or couldn't in the epoch the entry names")]
  WriterMayNotEdit(UserId),
  #[error("encoding failed: {0}")]
  Encoding(#[from] tls_codec::Error),
}

impl CalendarCryptoError {
  /// Whether the data is in a newer format than this version reads (objects and details are at version 1; the anchor format 1 never shipped): the app has to update,
  /// it is neither damaged nor tampered with (#2707).
  pub fn is_from_newer_version(&self) -> bool {
    matches!(self, Self::UnsupportedVersion(version) if *version > CALENDAR_OBJECT_VERSION)
  }
}

/// Seals a live object (an event or task series, or an override) with the ring's current key and
/// signs it with `signer`, which must be `writer`. Every argument is a separate part of the
/// associated data the caller decides; a struct around them would only rename them.
#[allow(clippy::too_many_arguments)]
pub fn seal_object(
  key: SealingKey<'_>,
  address: &ObjectAddress,
  entry_kind: CalendarEntryKind,
  writer: Writer,
  basis: WriteBasis,
  content: ObjectContent<'_>,
  signer: &DeviceKeyPair,
  rng: &mut impl CryptoRngCore,
) -> Result<SealedObject, CalendarCryptoError> {
  let inner = inner_for(address, content)?;
  seal_state(
    key,
    address,
    Some(entry_kind),
    ObjectState::Live,
    writer,
    basis,
    &inner,
    signer,
    rng,
  )
}

/// Opens a live object: checks the writer's signature (`writer_key` from the writer device's
/// verified certificate), decrypts it under the address, kind and writer the server lists, and for
/// an override checks that its `RECURRENCE-ID` derives to the address' occurrence key under the
/// series' secret (from the opened series).
pub fn open_object(
  keys: OpeningKeys<'_>,
  address: &ObjectAddress,
  entry_kind: CalendarEntryKind,
  writer: Writer,
  sealed: &SealedObject,
  writer_key: &DeviceSigningPublicKey,
  maybe_series_secret: Option<&SeriesSecret>,
) -> Result<OpenedObject, CalendarCryptoError> {
  let (envelope, plaintext) = open_state(
    keys,
    address,
    Some(entry_kind),
    ObjectState::Live,
    writer,
    sealed,
    writer_key,
  )?;
  let mut inner = ObjectInner::tls_deserialize_exact_bytes(plaintext.expose_secret())
    .map_err(|_| CalendarCryptoError::Malformed)?;
  let info = seal_info(&envelope, sealed);
  let body = SecretBytes::new(std::mem::take(&mut inner.body));
  match (
    &address.maybe_occurrence,
    inner.maybe_series_secret.take(),
    inner.maybe_recurrence_id.take(),
  ) {
    (None, Some(secret), None) => Ok(OpenedObject {
      body,
      maybe_series_secret: Some(SeriesSecret::from_bytes(secret)),
      maybe_recurrence_id: None,
      info,
    }),
    (Some(occurrence), None, Some(recurrence_id)) => {
      let series_secret = maybe_series_secret.ok_or(CalendarCryptoError::MissingSeriesSecret)?;
      let recurrence_id = String::from_utf8(recurrence_id).map_err(|_| CalendarCryptoError::Malformed)?;
      let derived = OccurrenceKey::derive(
        series_secret,
        address.calendar_id,
        address.event_id,
        &recurrence_id,
      )?;
      if &derived != occurrence {
        return Err(CalendarCryptoError::OccurrenceMismatch);
      }
      Ok(OpenedObject {
        body,
        maybe_series_secret: None,
        maybe_recurrence_id: Some(recurrence_id),
        info,
      })
    },
    _ => Err(CalendarCryptoError::OccurrenceMismatch),
  }
}

/// Seals and signs the deletion of the object at `address`: the `tombstone` of a delete request.
pub fn seal_tombstone(
  key: SealingKey<'_>,
  address: &ObjectAddress,
  writer: Writer,
  basis: WriteBasis,
  signer: &DeviceKeyPair,
  rng: &mut impl CryptoRngCore,
) -> Result<SealedObject, CalendarCryptoError> {
  let inner = ObjectInner {
    maybe_series_secret: None,
    maybe_recurrence_id: None,
    body: Vec::new(),
  };
  seal_state(
    key,
    address,
    None,
    ObjectState::Deleted,
    writer,
    basis,
    &inner,
    signer,
    rng,
  )
}

/// Verifies a tombstone the server lists for `address`: signed by `writer`, sealed under a key of
/// the calendar. Returns what the deletion was based on.
pub fn open_tombstone(
  keys: OpeningKeys<'_>,
  address: &ObjectAddress,
  writer: Writer,
  sealed: &SealedObject,
  writer_key: &DeviceSigningPublicKey,
) -> Result<SealInfo, CalendarCryptoError> {
  let (envelope, _) = open_state(
    keys,
    address,
    None,
    ObjectState::Deleted,
    writer,
    sealed,
    writer_key,
  )?;
  Ok(seal_info(&envelope, sealed))
}

/// Refuses a rolled-back object (docs/calendar.md §5.2, "Rollback and hiding"): `maybe_floor` is
/// the highest `based_on_revision` this device accepted for the object (series or override, live or
/// deleted), `server_revision` the revision the server lists. A lower base is an older write the
/// server serves again; the same base is the same write delivered again.
pub fn check_revision(
  maybe_floor: Option<u64>,
  server_revision: u64,
  info: &SealInfo,
) -> Result<(), CalendarCryptoError> {
  // The server numbers the write after everything its writer had seen.
  if server_revision <= info.position() {
    return Err(CalendarCryptoError::RevisionNotAfterBase {
      server: server_revision,
      based_on: info.position(),
    });
  }
  match maybe_floor {
    Some(floor) if info.based_on_revision < floor => Err(CalendarCryptoError::RolledBack {
      floor,
      offered: info.based_on_revision,
    }),
    _ => Ok(()),
  }
}

/// Judges a team calendar object's writer (docs/calendar.md §5.2, crypto reviews 1 and 2):
///
/// - the key must have been the group's key in the epoch the object claims
///   ([`KeyStanding::maybe_epochs`]), and the writer's device a member in it: else refused;
/// - a write at or after the first position sealed under a later key is refused from a device
///   removed since, and [`Authorship::StaleKey`] from anybody else;
/// - an object first seen only after its device was removed is at most `StaleKey`, whatever
///   position it claims (a removed device can claim any);
/// - a writer this device never saw in the group, or a key whose epochs it doesn't know, makes it
///   [`Authorship::UnverifiableAuthor`]: shown, never dropped (a joiner reads former members'
///   events).
pub fn judge_team_writer(info: &SealInfo, facts: TeamWriterFacts) -> Result<Authorship, CalendarCryptoError> {
  let epoch = info.maybe_epoch.ok_or(CalendarCryptoError::EpochMismatch)?;
  let mut verdict = Authorship::Verified;
  match facts.key.maybe_epochs {
    Some(epochs) => {
      let is_key_of_epoch = epochs.introduced_epoch <= epoch
        && epochs
          .maybe_replaced_epoch
          .is_none_or(|replaced| epoch < replaced);
      if !is_key_of_epoch {
        return Err(CalendarCryptoError::KeyNotOfEpoch { epoch });
      }
    },
    None => verdict = verdict.max(Authorship::UnverifiableAuthor),
  }
  let is_removed = match facts.maybe_signer {
    Some(signer) => {
      let is_member_then =
        signer.joined_epoch <= epoch && signer.maybe_removed_epoch.is_none_or(|removed| epoch < removed);
      if !is_member_then {
        return Err(CalendarCryptoError::SignerNotMember { epoch });
      }
      signer.maybe_removed_epoch.is_some()
    },
    None => {
      verdict = verdict.max(Authorship::UnverifiableAuthor);
      false
    },
  };
  if is_removed && facts.is_first_seen_after_removal {
    verdict = verdict.max(Authorship::StaleKey);
  }
  Ok(verdict.max(stale_key_verdict(info, is_removed, facts.key)?))
}

/// Judges the writer of an entry of a shared personal calendar (docs/calendar.md §5.4): what
/// [`judge_team_writer`] says of the device and the key, and what the owner's signed access list
/// says of the person in the epoch the entry names. An entry of a former editor counts as
/// [`Authorship::StaleKey`] when this device sees it only now (`is_first_seen_after_loss`), until
/// the owner's device has sealed their entries again; then it is refused.
pub fn judge_share_writer(
  info: &SealInfo,
  owner: UserId,
  writer: UserId,
  access: &ShareAccess,
  facts: TeamWriterFacts,
  is_first_seen_after_loss: bool,
) -> Result<Authorship, CalendarCryptoError> {
  let epoch = info.maybe_epoch.ok_or(CalendarCryptoError::EpochMismatch)?;
  let floor = match access.writer_standing(owner, writer, epoch) {
    ShareWriterStanding::Editor => Authorship::Verified,
    ShareWriterStanding::Former if is_first_seen_after_loss => Authorship::StaleKey,
    ShareWriterStanding::Former => Authorship::Verified,
    ShareWriterStanding::Refused => return Err(CalendarCryptoError::WriterMayNotEdit(writer)),
  };
  Ok(floor.max(judge_team_writer(info, facts)?))
}

/// Judges a personal calendar object's writer: a device of the owner on the owner's signed device
/// list (an unlisted one is refused), and, as for team calendars, a write under a replaced key is
/// refused from a revoked device and marked otherwise; an object first seen only after its
/// device's revocation is at most [`Authorship::StaleKey`].
pub fn judge_personal_writer(
  info: &SealInfo,
  owner: UserId,
  writer: Writer,
  listing: DeviceListing,
  key: KeyStanding,
) -> Result<Authorship, CalendarCryptoError> {
  if writer.user_id != owner {
    return Err(CalendarCryptoError::WrongOwner);
  }
  if info.maybe_epoch.is_some() {
    return Err(CalendarCryptoError::EpochMismatch);
  }
  let (is_removed, floor) = match listing {
    DeviceListing::Listed => (false, Authorship::Verified),
    DeviceListing::Revoked {
      is_first_seen_after_revocation,
    } => (
      true,
      if is_first_seen_after_revocation {
        Authorship::StaleKey
      } else {
        Authorship::Verified
      },
    ),
    DeviceListing::Unlisted => return Err(CalendarCryptoError::DeviceNotListed),
  };
  Ok(floor.max(stale_key_verdict(info, is_removed, key)?))
}

fn stale_key_verdict(
  info: &SealInfo,
  is_removed: bool,
  key: KeyStanding,
) -> Result<Authorship, CalendarCryptoError> {
  let is_after_replacement = key
    .maybe_superseded_at_revision
    .is_some_and(|superseded| info.position() >= superseded);
  match (is_after_replacement, is_removed) {
    (false, _) => Ok(Authorship::Verified),
    (true, true) => Err(CalendarCryptoError::SealedAfterRemoval),
    (true, false) => Ok(Authorship::StaleKey),
  }
}

impl SealInfo {
  /// When the write was made, as far as its signed data says: the later of its base revision and
  /// the writer's sync position. A new object's base is 0, so its position is the sync position.
  pub fn position(&self) -> u64 {
    self.based_on_revision.max(self.synced_revision)
  }
}

/// The inner plaintext for a live object; the content must fit the address.
fn inner_for(
  address: &ObjectAddress,
  content: ObjectContent<'_>,
) -> Result<ObjectInner, CalendarCryptoError> {
  match (content, &address.maybe_occurrence) {
    (ObjectContent::Series { series_secret, body }, None) => Ok(ObjectInner {
      maybe_series_secret: Some(*series_secret.to_bytes()),
      maybe_recurrence_id: None,
      body: body.to_vec(),
    }),
    (
      ObjectContent::Override {
        series_secret,
        recurrence_id,
        body,
      },
      Some(occurrence),
    ) => {
      let derived = OccurrenceKey::derive(
        series_secret,
        address.calendar_id,
        address.event_id,
        recurrence_id,
      )?;
      if &derived != occurrence {
        return Err(CalendarCryptoError::OccurrenceMismatch);
      }
      Ok(ObjectInner {
        maybe_series_secret: None,
        maybe_recurrence_id: Some(recurrence_id.as_bytes().to_vec()),
        body: body.to_vec(),
      })
    },
    _ => Err(CalendarCryptoError::OccurrenceMismatch),
  }
}

#[allow(clippy::too_many_arguments)]
fn seal_state(
  key: SealingKey<'_>,
  address: &ObjectAddress,
  maybe_entry_kind: Option<CalendarEntryKind>,
  state: ObjectState,
  writer: Writer,
  basis: WriteBasis,
  inner: &ObjectInner,
  signer: &DeviceKeyPair,
  rng: &mut impl CryptoRngCore,
) -> Result<SealedObject, CalendarCryptoError> {
  if signer.user_id() != writer.user_id || signer.device_id() != writer.device_id {
    return Err(CalendarCryptoError::SignerMismatch);
  }
  if basis.synced_revision < basis.based_on_revision {
    return Err(CalendarCryptoError::SyncedBeforeBase);
  }
  let (content_key, maybe_epoch) = sealing_key(key, address.calendar_id)?;
  let aad = object_aad(&AadParts {
    address,
    maybe_entry_kind,
    state,
    basis,
    content_key_id: content_key.id(),
    maybe_epoch,
    writer,
  })?;
  let encoded = Zeroizing::new(inner.tls_serialize_detached()?);
  let padded = padding::pad(&encoded).map_err(|_| CalendarCryptoError::EncryptionFailed)?;
  let (nonce, ciphertext) =
    aead::seal(content_key.key(), &aad, &padded, rng).map_err(|_| CalendarCryptoError::EncryptionFailed)?;
  let signature = signer.sign_labeled(
    domain::CALENDAR_OBJECT_SIGNATURE,
    &signing_input(&aad, &nonce, &ciphertext),
  );
  let envelope = SealedEnvelope {
    version: CALENDAR_OBJECT_VERSION,
    state,
    based_on_revision: basis.based_on_revision,
    synced_revision: basis.synced_revision,
    protection_counter: basis.protection_counter,
    nonce,
    ciphertext,
    signature,
  };
  Ok(SealedObject {
    content_key_id: content_key.id(),
    maybe_epoch,
    envelope: envelope.tls_serialize_detached()?,
  })
}

/// Verifies and decrypts an envelope of the expected state.
fn open_state(
  keys: OpeningKeys<'_>,
  address: &ObjectAddress,
  maybe_entry_kind: Option<CalendarEntryKind>,
  expected_state: ObjectState,
  writer: Writer,
  sealed: &SealedObject,
  writer_key: &DeviceSigningPublicKey,
) -> Result<(SealedEnvelope, SecretBytes), CalendarCryptoError> {
  let envelope = SealedEnvelope::tls_deserialize_exact_bytes(&sealed.envelope)?;
  if envelope.version != CALENDAR_OBJECT_VERSION {
    return Err(CalendarCryptoError::UnsupportedVersion(envelope.version));
  }
  if envelope.synced_revision < envelope.based_on_revision {
    return Err(CalendarCryptoError::SyncedBeforeBase);
  }
  match (expected_state, envelope.state) {
    (ObjectState::Live, ObjectState::Deleted) => return Err(CalendarCryptoError::IsTombstone),
    (ObjectState::Deleted, ObjectState::Live) => return Err(CalendarCryptoError::NotTombstone),
    _ => {},
  }
  let content_key = opening_key(keys, address.calendar_id, sealed)?;
  let aad = object_aad(&AadParts {
    address,
    maybe_entry_kind,
    state: envelope.state,
    basis: WriteBasis {
      based_on_revision: envelope.based_on_revision,
      synced_revision: envelope.synced_revision,
      protection_counter: envelope.protection_counter,
    },
    content_key_id: sealed.content_key_id,
    maybe_epoch: sealed.maybe_epoch,
    writer,
  })?;
  writer_key
    .verify_labeled(
      domain::CALENDAR_OBJECT_SIGNATURE,
      &signing_input(&aad, &envelope.nonce, &envelope.ciphertext),
      &envelope.signature,
    )
    .map_err(|_| CalendarCryptoError::InvalidSignature)?;
  let padded = aead::open(content_key.key(), &envelope.nonce, &aad, &envelope.ciphertext)
    .map_err(|_| CalendarCryptoError::DecryptionFailed)?;
  let plaintext = padding::unpad(padded.expose_secret())
    .map_err(|_: PaddingError| CalendarCryptoError::Malformed)?
    .to_vec();
  Ok((envelope, SecretBytes::new(plaintext)))
}

fn sealing_key(
  key: SealingKey<'_>,
  calendar_id: CalendarId,
) -> Result<(&ContentKey, Option<u64>), CalendarCryptoError> {
  match key {
    SealingKey::Personal(ring) => {
      ensure_calendar(ring, calendar_id)?;
      Ok((ring.current().ok_or(CalendarCryptoError::NoCurrentKey)?, None))
    },
    SealingKey::Team { ring, epoch } => Ok((
      ring.current().ok_or(CalendarCryptoError::NoCurrentKey)?,
      Some(epoch),
    )),
  }
}

fn opening_key<'a>(
  keys: OpeningKeys<'a>,
  calendar_id: CalendarId,
  sealed: &SealedObject,
) -> Result<&'a ContentKey, CalendarCryptoError> {
  let maybe_key = match keys {
    OpeningKeys::Personal(ring) => {
      ensure_calendar(ring, calendar_id)?;
      if sealed.maybe_epoch.is_some() {
        return Err(CalendarCryptoError::EpochMismatch);
      }
      ring.get(sealed.content_key_id)
    },
    OpeningKeys::Team(ring) => {
      if sealed.maybe_epoch.is_none() {
        return Err(CalendarCryptoError::EpochMismatch);
      }
      ring.get(sealed.content_key_id)
    },
  };
  maybe_key.ok_or(CalendarCryptoError::UnknownKey(sealed.content_key_id))
}

fn ensure_calendar(ring: &CalendarKeyRing, calendar_id: CalendarId) -> Result<(), CalendarCryptoError> {
  if ring.calendar_id() == calendar_id {
    Ok(())
  } else {
    Err(CalendarCryptoError::WrongCalendar {
      ring: ring.calendar_id(),
      object: calendar_id,
    })
  }
}

fn seal_info(envelope: &SealedEnvelope, sealed: &SealedObject) -> SealInfo {
  SealInfo {
    based_on_revision: envelope.based_on_revision,
    synced_revision: envelope.synced_revision,
    protection_counter: envelope.protection_counter,
    content_key_id: sealed.content_key_id,
    maybe_epoch: sealed.maybe_epoch,
  }
}

/// The parts of [`ObjectAad`] that vary.
struct AadParts<'a> {
  address: &'a ObjectAddress,
  maybe_entry_kind: Option<CalendarEntryKind>,
  state: ObjectState,
  basis: WriteBasis,
  content_key_id: ContentKeyId,
  maybe_epoch: Option<u64>,
  writer: Writer,
}

fn object_aad(parts: &AadParts<'_>) -> Result<Vec<u8>, CalendarCryptoError> {
  let aad = ObjectAad {
    version: CALENDAR_OBJECT_VERSION,
    calendar_id: parts.address.calendar_id,
    event_id: parts.address.event_id,
    maybe_occurrence: parts
      .address
      .maybe_occurrence
      .as_ref()
      .map(|occurrence| VLByteSlice(occurrence.as_str().as_bytes())),
    maybe_entry_kind: parts.maybe_entry_kind,
    state: parts.state,
    based_on_revision: parts.basis.based_on_revision,
    synced_revision: parts.basis.synced_revision,
    protection: CalendarProtection::Encrypted,
    protection_counter: parts.basis.protection_counter,
    content_key_id: parts.content_key_id,
    maybe_epoch: parts.maybe_epoch,
    writer_user_id: parts.writer.user_id,
    writer_device_id: parts.writer.device_id,
  };
  Ok(domain::labeled(
    domain::CALENDAR_OBJECT_AAD,
    &aad.tls_serialize_detached()?,
  ))
}

fn signing_input(aad: &[u8], nonce: &[u8; NONCE_LEN], ciphertext: &[u8]) -> Vec<u8> {
  let mut input = Vec::with_capacity(aad.len() + 8 + NONCE_LEN + ciphertext.len());
  input.extend_from_slice(&(aad.len() as u64).to_be_bytes());
  input.extend_from_slice(aad);
  input.extend_from_slice(nonce);
  input.extend_from_slice(ciphertext);
  input
}

#[cfg(test)]
mod tests;
