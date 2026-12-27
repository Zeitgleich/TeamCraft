//! The user's personal data that follows them across devices (e2ee.md §6.4): saved items, drafts
//! and saved searches, and the trust decisions (pinned identity keys and the workspace root of
//! trust, security review A2), so a new or linked device doesn't trust the server on first use
//! again. It travels inside the encrypted key bag, so the server sees neither content nor count.
//!
//! Devices change it independently and upload whole key bags, so every entry carries the time of
//! its last change and removals stay as tombstones; merging keeps the newer side per entry. Clocks
//! of one user's devices are close enough for "last edit wins" on personal data.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use teamcraft_crypto::channel_anchor::AnchorFloor;
use teamcraft_proto::synced_settings::StoredSettings;
use teamcraft_proto::{
  BackgroundId, Base64Bytes, CalendarId, CalendarShareLevel, ClientMessageId, ConversationId, MessageId,
  ThreadId, UserId,
};

use crate::reminder_store::merge_reminders;
use crate::store::AttachmentRef;
use crate::voice_played::PlayedVoices;

/// Tombstones older than this are dropped when merging (every device has synced by then).
pub const TOMBSTONE_LIFETIME_MS: i64 = 90 * 24 * 60 * 60 * 1000;
/// How far the activity read mark may lie ahead of this device's clock.
const MAX_ACTIVITY_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;
/// Characters of a draft the conversation lists carry (#1220).
const DRAFT_PREVIEW_CHARS: usize = 80;
/// Files of unsent drafts the account data carries (#1220). Each is a few hundred bytes and its
/// thumbnail; more stay on the device they were picked on until they are sent.
pub const MAX_DRAFT_FILES: usize = 30;
/// Largest thumbnail of a draft's file in the account data. A larger one stays on the device that
/// made it; the others show the file without a picture.
pub const MAX_DRAFT_THUMBNAIL_BYTES: usize = 6 * 1024;
/// Share of the server's key bag limit (`limits.max_key_bag_bytes`) the drafts' files may take, so
/// a key bag with them is never refused while keys, drafts' text and trust decisions fit.
const DRAFT_FILES_SHARE_DIVISOR: u64 = 4;
/// The key bag limit assumed of a server that publishes none (the server's default).
const DEFAULT_KEY_BAG_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountData {
  /// Saved messages, keyed by [`saved_key`].
  #[serde(default)]
  pub saved: BTreeMap<String, Stamped<SavedItem>>,
  /// Unsent text per conversation or thread, keyed by [`draft_key`]; an empty body is "no draft".
  #[serde(default)]
  pub drafts: BTreeMap<String, Stamped<Draft>>,
  /// Uploaded files of unsent drafts (#1220), keyed by their ID (`DraftFile::id`): the per-file key
  /// lives only here and in the message once sent. An older app drops the field on upload, and the
  /// next newer device puts it back.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub draft_files: BTreeMap<String, Stamped<DraftFile>>,
  /// Saved searches, keyed by their ID (random, so devices don't collide).
  #[serde(default)]
  pub saved_searches: BTreeMap<u64, Stamped<SavedSearchEntry>>,
  /// Conversations the user marked unread, keyed by conversation ID (the server's read position
  /// only moves forward, so the mark is the user's own).
  #[serde(default)]
  pub marked_unread: BTreeMap<String, Stamped<UnreadMark>>,
  /// Identity keys the user's devices pinned, keyed by user ID; an accepted key change is a newer
  /// entry.
  #[serde(default)]
  pub pins: BTreeMap<String, Stamped<PinnedKey>>,
  /// Identity keys the user's devices stopped trusting for a newer one of the same person (e2ee.md
  /// §6.7), keyed by user ID and sorted: never pinned again. Only grows. An older app drops the
  /// field on upload, and the next newer device puts it back.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub retired_keys: BTreeMap<String, Vec<Base64Bytes>>,
  /// The user's own call background pictures, keyed by their ID: the key that opens each
  /// encrypted picture lives only here.
  #[serde(default)]
  pub backgrounds: BTreeMap<String, Stamped<BackgroundEntry>>,
  /// Superseded (issue #534): the feed's unread state follows the read positions of its targets.
  /// Still merged and written back so that older devices keep their value.
  #[serde(rename = "activity_read", default, skip_serializing_if = "Option::is_none")]
  pub maybe_activity_read: Option<Stamped<i64>>,
  /// Per conversation ID, the newest MLS epoch in which one of the user's devices switched the
  /// content key (a removal, a "from join" addition, a rejoin). A new device of the user refuses
  /// group information older than that: a server could hand out an old one to fork the device into
  /// a group that still holds a removed member (e2ee.md §4.6). Only grows.
  #[serde(default)]
  pub group_epochs: BTreeMap<String, u64>,
  /// Per conversation ID, the pin and floor of its channel anchor (e2ee.md §4.6.5, "The pin and
  /// the floor"): the founding the user's devices accepted first, the highest properties version
  /// with its hash and the highest epoch they saw it in. A new device, a reinstall and a recovery
  /// start from it, not from trust on first use. Merged by maximum; two foundings or two hashes for
  /// one version mark a fork, which grants nothing. An older app drops the field on upload, and the
  /// next newer device puts it back.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub anchor_floors: BTreeMap<String, AnchorFloor>,
  /// Per conversation ID, the newest strict roles one of the user's devices verified in its group
  /// (e2ee.md §4.6.2, "Falling out in a strict channel"): a welcome back into a strict channel is
  /// opened only from an admin of these, carried forward along the server's chain of signed changes
  /// for that welcome alone, so a device that fell out isn't brought into a fork. An entry without
  /// roles: strict was turned off by a commit the device merged. Merged by the higher epoch: what a
  /// device saw in its group, never what a chain said. An older app drops the field on upload, and
  /// the next newer device puts it back.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub strict_roles: BTreeMap<String, KnownStrictRoles>,
  /// When devices left conversations and came back, keyed `conversation/user/device`, in the server
  /// times of the commits, as the user's devices processed them: a new device of the user refuses
  /// messages a device signs while it is out (e2ee.md §4.4). Merging keeps the later time of each,
  /// so no device's clock decides.
  #[serde(default)]
  pub removed_senders: BTreeMap<String, SenderAbsence>,
  /// Removal records dropped because they can't matter any more (issue #186), keyed like
  /// `removed_senders`: an absence that left at or before the tombstone's time is not taken back
  /// from another device or an older key bag. Kept for [`TOMBSTONE_LIFETIME_MS`].
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub pruned_senders: BTreeMap<String, PrunedSender>,
  /// The workspace's first owner, as the first of the user's devices verified it.
  #[serde(rename = "workspace_root", default, skip_serializing_if = "Option::is_none")]
  pub maybe_workspace_root: Option<PinnedKey>,
  /// When one of the user's devices last set the recovery passphrase (its clock), for the security
  /// settings (issue #410). Merging keeps the later time; an older app drops the field on upload,
  /// and the next newer device puts it back.
  #[serde(
    rename = "recovery_passphrase_set_at",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_recovery_passphrase_set_at: Option<i64>,
  /// When one of the user's devices last made a recovery kit (e2ee.md §6.5), merged like
  /// `maybe_recovery_passphrase_set_at`.
  #[serde(
    rename = "recovery_key_set_at",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_recovery_key_set_at: Option<i64>,
  /// The recovery-key wraps a kit setup added to the wrap list before the user confirmed the kit
  /// (e2ee.md §6.5.4), by `kit_wrap_id` (client/recovery_kit.rs), oldest first. A new setup adds
  /// its wrap (dropping the oldest past `MAX_UNCONFIRMED_KITS`), a finished one empties the list;
  /// the newer change wins when merging. An older app drops the field on upload: the wraps it named
  /// then stay until the next finished kit.
  #[serde(
    rename = "unconfirmed_kit_wraps",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_unconfirmed_kit_wraps: Option<Stamped<Vec<String>>>,
  /// User settings that follow the account (issue #945), with their own merge rule: logical
  /// versions, no clock, and keys of newer clients are kept. An older app drops the field on
  /// upload, and the next newer device puts it back. An unreadable entry never fails the decoding
  /// of the rest (e2ee.md §6.4).
  #[serde(default, skip_serializing_if = "StoredSettings::is_empty")]
  pub settings: StoredSettings,
  /// Calendar reminders (docs/calendar.md §8, §8.1), keyed by
  /// `calendar_store::reminder_choice_key` (this user's own reminders of a team entry,
  /// which aren't a change of the shared entry) and `calendar_store::reminder_handled_key`
  /// (a reminder dismissed, snoozed or its task completed on one device, so the others withdraw or
  /// move theirs). Last change wins; an older app drops the field on upload, and the next newer
  /// device puts it back.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub calendar_reminders: BTreeMap<String, Stamped<StoredJson>>,
  /// The user's own reminders (docs/reminders.md), keyed by `reminder_store::message_reminder_key`
  /// or a random ID, with their own merge rule (`reminder_store::StoredReminder`). An older app drops the field on upload, and the
  /// next newer device puts it back.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub reminders: BTreeMap<String, Stamped<StoredJson>>,
  /// The newest protection switch of each personal calendar the user's devices verified
  /// (docs/calendar.md §5.1), by calendar ID, merged by counter. It travels with the key bag, also
  /// device to device in a link, so a linked device knows the true latest state without asking.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub calendar_protections: BTreeMap<String, CalendarProtectionFloor>,
  /// The encryption group of each personal calendar the user shares (docs/calendar.md §5.4), by
  /// calendar ID. Never taken back: a device that knows it writes nothing under the calendar's
  /// personal key any more, whatever the server lists.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub calendar_share_groups: BTreeMap<String, ConversationId>,
  /// The personal calendars the user offers to everyone in the team (docs/calendar.md §5.4), by
  /// calendar ID: the user's own word, which the server's copy never stands in for. A removed entry
  /// is kept for good, so a device that was away for long can't bring an ended offer back.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub calendar_team_offers: BTreeMap<String, Stamped<CalendarShareLevel>>,
  /// Who has access to one of these calendars because they added it, keyed by [`team_joiner_key`]:
  /// their level is the offer's, and their access ends with it.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub calendar_team_joiners: BTreeMap<String, Stamped<TeamJoiner>>,
  /// The voice messages the user played (issue #204), with their own merge rule and bound. `None`
  /// until a device merged the account once: nothing counts as unplayed then. An older app drops
  /// the field on upload, and the next newer device puts it back.
  #[serde(rename = "voice_played", default, skip_serializing_if = "Option::is_none")]
  pub maybe_voice_played: Option<PlayedVoices>,
}

/// Somebody who added a personal calendar that is offered to everyone in the team.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamJoiner {
  pub calendar_id: CalendarId,
  pub user_id: UserId,
}

/// A personal calendar's newest verified protection switch, as the user's devices hold it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarProtectionFloor {
  pub counter: u64,
  pub is_readable: bool,
}

/// A [`CalendarReminderNote`] or one of the user's own reminders as the account data keeps it: its
/// JSON, decoded only by the calendar (`StoredJson::note`) and by `reminder_store`. Every device
/// reads and merges the account data, a meeting guest's page too; the decoding stays with the code
/// that needs it, and both share one map type (docs/performance.md, "Web bundle size"). What a
/// newer version wrote survives a merge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StoredJson(pub(crate) serde_json::Value);

impl StoredJson {
  /// The note; one this version can't read is [`CalendarReminderNote::Unknown`].
  pub fn note(&self) -> CalendarReminderNote {
    serde_json::from_value(self.0.clone()).unwrap_or(CalendarReminderNote::Unknown)
  }

  /// Whether it is the user's own reminders of an entry (kept), not a handled reminder (which
  /// goes once its tombstone time passed).
  pub fn is_choice(&self) -> bool {
    self.0.get("kind").and_then(serde_json::Value::as_str) == Some("choice")
  }
}

impl From<CalendarReminderNote> for StoredJson {
  fn from(note: CalendarReminderNote) -> Self {
    // Invariant: the note is a plain enum of numbers and lists; it always becomes JSON.
    Self(serde_json::to_value(note).unwrap_or(serde_json::Value::Null))
  }
}

/// What the user decided about calendar reminders on one of their devices.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CalendarReminderNote {
  /// The user's own reminders of an entry (empty: none): the reminder rows of the editor; older
  /// versions wrote only `minutes` before the start, read as app reminders when `rows` is absent.
  Choice {
    #[serde(default)]
    minutes: Vec<u32>,
    /// `ReminderDraft`s of the calendar, as JSON (decoded by the calendar's code only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rows: Option<serde_json::Value>,
  },
  /// The reminder of one occurrence was dismissed (or its task completed): withdrawn everywhere.
  Dismissed,
  /// The reminder of one occurrence fires again then (Unix milliseconds).
  Snoozed { until_ms: i64 },
  /// A note of a newer version.
  #[serde(other)]
  Unknown,
}

/// When a device last left a conversation, and when it was last added back, in server times.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderAbsence {
  pub left_at_ms: i64,
  #[serde(rename = "back_at_ms", default, skip_serializing_if = "Option::is_none")]
  pub maybe_back_at_ms: Option<i64>,
}

impl SenderAbsence {
  /// Whether a message the device signed at `sent_at_ms` falls into its absence: after it left
  /// (with `grace_ms` for messages on the way) and before it came back, if it did.
  pub fn covers(&self, sent_at_ms: i64, grace_ms: i64) -> bool {
    let is_after_leaving = sent_at_ms > self.left_at_ms.saturating_add(grace_ms);
    let is_before_return = match self.maybe_back_at_ms {
      Some(back) if back >= self.left_at_ms => sent_at_ms < back,
      _ => true,
    };
    is_after_leaving && is_before_return
  }

  /// Takes the later time of each from `other`; returns whether that changed anything.
  pub fn merge(&mut self, other: &Self) -> bool {
    let before = *self;
    self.left_at_ms = self.left_at_ms.max(other.left_at_ms);
    self.maybe_back_at_ms = self.maybe_back_at_ms.max(other.maybe_back_at_ms);
    *self != before
  }
}

/// A dropped removal record: when the device had left (server time) and when it was dropped
/// (the pruning device's clock, for forgetting the tombstone like the others).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrunedSender {
  pub left_at_ms: i64,
  pub pruned_at_ms: i64,
}

impl PrunedSender {
  /// Whether an absence that started at `left_at_ms` was dropped with this tombstone.
  pub fn covers(&self, left_at_ms: i64) -> bool {
    left_at_ms <= self.left_at_ms
  }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedKey {
  pub user_id: UserId,
  pub public_key: Base64Bytes,
}

/// A value with the time of its last change; `is_removed` marks a deletion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamped<T> {
  pub value: T,
  pub updated_at_ms: i64,
  #[serde(default)]
  pub is_removed: bool,
}

impl<T> Stamped<T> {
  /// Stamps a change made now. Later than the one it replaces, also on a device whose clock is
  /// behind: the user changed what they saw.
  fn restamp(&mut self, is_removed: bool, now_ms: i64) {
    self.updated_at_ms = now_ms.max(self.updated_at_ms.saturating_add(1));
    self.is_removed = is_removed;
  }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedItem {
  pub conversation_id: ConversationId,
  pub client_message_id: ClientMessageId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
  pub conversation_id: ConversationId,
  #[serde(rename = "thread_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_thread_id: Option<ThreadId>,
  pub body: String,
}

/// A file of an unsent draft, uploaded and held by the server for the draft (#1220): another device
/// of the user shows it in the composer and sends it without uploading it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftFile {
  pub conversation_id: ConversationId,
  #[serde(rename = "thread_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_thread_id: Option<ThreadId>,
  /// When it was attached (the attaching device's clock): the composer lists the files in order.
  pub added_at_ms: i64,
  /// The uploaded file with its key; its thumbnail only up to [`MAX_DRAFT_THUMBNAIL_BYTES`].
  pub attachment: AttachmentRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadMark {
  pub conversation_id: ConversationId,
  /// Unread from this message on.
  pub from_message: MessageId,
}

/// One of the user's own call backgrounds: the encrypted picture on the server and its key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundEntry {
  pub name: String,
  /// The picture's key (an attachment key, e2ee.md §4.5).
  pub key: Base64Bytes,
  pub ciphertext_sha256: Base64Bytes,
  /// Size of the picture (a JPEG) before encryption.
  pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSearchEntry {
  pub name: String,
  pub query: String,
}

/// Strict roles a device verified in a conversation's group (e2ee.md §4.6.2), as the account data
/// carries them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownStrictRoles {
  /// The group's epoch they were current in: what entries merge by.
  pub epoch: u64,
  /// The version of the roles change they come from: of the change that turned strict off, for an
  /// entry without roles. Never what entries merge by (turning strict on takes any version); the
  /// version this user's next turning on signs follows it. Absent where the device didn't see it
  /// (an older app's entry, an "off" whose change it didn't read); then [`Self::version`] reads it
  /// from the roles.
  #[serde(rename = "version", default, skip_serializing_if = "Option::is_none")]
  pub maybe_version: Option<u64>,
  /// The strict roles extension's content; absent once strict was turned off.
  #[serde(rename = "roles", default, skip_serializing_if = "Option::is_none")]
  pub maybe_roles: Option<Base64Bytes>,
}

impl KnownStrictRoles {
  /// The roles change's version: as noted, or from the roles themselves.
  pub fn version(&self) -> Option<u64> {
    self.maybe_version.or_else(|| {
      let bytes = self.maybe_roles.as_ref()?;
      teamcraft_crypto::strict_roles::StrictRoles::from_bytes(bytes.as_slice())
        .ok()
        .map(|roles| roles.version())
    })
  }

  /// Whether these are newer than `other`: seen in a later epoch. Not the higher version: turning
  /// strict on starts at any version, so an "off" of a high version must not hide roles a later
  /// turning on set at a low one.
  pub fn is_newer_than(&self, other: &Self) -> bool {
    self.epoch > other.epoch
  }
}

impl AccountData {
  /// Decodes the key bag's account data; an empty field (new or version 1 key bag) is empty data.
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, serde_json::Error> {
    if bytes.is_empty() {
      Ok(Self::default())
    } else {
      serde_json::from_slice(bytes)
    }
  }

  pub fn to_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(self)
  }

  /// Takes the newer side of every entry from `other`, then forgets old tombstones.
  pub fn merge(&mut self, other: &Self, now_ms: i64) {
    merge_map(&mut self.saved, &other.saved);
    merge_map(&mut self.drafts, &other.drafts);
    merge_map(&mut self.draft_files, &other.draft_files);
    merge_map(&mut self.saved_searches, &other.saved_searches);
    merge_map(&mut self.marked_unread, &other.marked_unread);
    for (user, theirs) in &other.retired_keys {
      for key in theirs {
        self.note_retired_key(user, key.clone());
      }
    }
    // After the retired keys of both sides are known: they decide first.
    for (user, theirs) in &other.pins {
      if self
        .pins
        .get(user)
        .is_none_or(|ours| self.is_pin_ahead(user, theirs, ours))
      {
        self.pins.insert(user.clone(), theirs.clone());
      }
    }
    merge_map(&mut self.backgrounds, &other.backgrounds);
    merge_map(&mut self.calendar_reminders, &other.calendar_reminders);
    merge_reminders(&mut self.reminders, &other.reminders);
    for (calendar, theirs) in &other.calendar_protections {
      self.note_calendar_protection(calendar, theirs.clone());
    }
    for (calendar, theirs) in &other.calendar_share_groups {
      self.note_calendar_share_group(calendar, *theirs);
    }
    merge_map(&mut self.calendar_team_offers, &other.calendar_team_offers);
    merge_map(&mut self.calendar_team_joiners, &other.calendar_team_joiners);
    for (key, theirs) in &other.pruned_senders {
      let entry = self.pruned_senders.entry(key.clone()).or_insert(*theirs);
      entry.left_at_ms = entry.left_at_ms.max(theirs.left_at_ms);
      entry.pruned_at_ms = entry.pruned_at_ms.max(theirs.pruned_at_ms);
    }
    for (key, theirs) in &other.removed_senders {
      self
        .removed_senders
        .entry(key.clone())
        .or_insert(*theirs)
        .merge(theirs);
    }
    // Pruned on either side stays pruned, unless the device left again since.
    let pruned = &self.pruned_senders;
    self.removed_senders.retain(|key, absence| {
      !pruned
        .get(key)
        .is_some_and(|tombstone| tombstone.covers(absence.left_at_ms))
    });
    for (conversation, epoch) in &other.group_epochs {
      let entry = self.group_epochs.entry(conversation.clone()).or_insert(*epoch);
      *entry = (*entry).max(*epoch);
    }
    for (conversation, known) in &other.strict_roles {
      let entry = self
        .strict_roles
        .entry(conversation.clone())
        .or_insert_with(|| known.clone());
      if known.is_newer_than(entry) {
        *entry = known.clone();
      }
    }
    for (conversation, floor) in &other.anchor_floors {
      self
        .anchor_floors
        .entry(conversation.clone())
        .or_insert(*floor)
        .merge(floor);
    }
    // Reading only moves forward: the later read time wins whatever device recorded it.
    let newer_read = [self.maybe_activity_read.take(), other.maybe_activity_read.clone()]
      .into_iter()
      .flatten()
      .max_by_key(|entry| (entry.value, entry.updated_at_ms));
    // A mark from the future (another device, or older versions) is capped like a new one.
    self.maybe_activity_read = newer_read.map(|mut entry| {
      entry.value = entry.value.min(now_ms.saturating_add(MAX_ACTIVITY_CLOCK_SKEW_MS));
      entry
    });
    // The root never changes; the first one a device of the user verified stays.
    if self.maybe_workspace_root.is_none() {
      self.maybe_workspace_root = other.maybe_workspace_root.clone();
    }
    self.maybe_recovery_passphrase_set_at = self
      .maybe_recovery_passphrase_set_at
      .max(other.maybe_recovery_passphrase_set_at);
    self.maybe_recovery_key_set_at = self
      .maybe_recovery_key_set_at
      .max(other.maybe_recovery_key_set_at);
    if let Some(theirs) = &other.maybe_unconfirmed_kit_wraps
      && self
        .maybe_unconfirmed_kit_wraps
        .as_ref()
        .is_none_or(|mine| theirs.updated_at_ms > mine.updated_at_ms)
    {
      self.maybe_unconfirmed_kit_wraps = Some(theirs.clone());
    }
    self.settings.merge(&other.settings);
    match (&mut self.maybe_voice_played, &other.maybe_voice_played) {
      (Some(mine), Some(theirs)) => mine.merge(theirs),
      (mine @ None, theirs) => mine.clone_from(theirs),
      (Some(_), None) => {},
    }
    self.forget_tombstones(now_ms);
  }

  pub fn forget_tombstones(&mut self, now_ms: i64) {
    let is_fresh = |entry_removed: bool, updated_at_ms: i64| {
      !entry_removed || now_ms.saturating_sub(updated_at_ms) < TOMBSTONE_LIFETIME_MS
    };
    self
      .saved
      .retain(|_, entry| is_fresh(entry.is_removed, entry.updated_at_ms));
    self
      .drafts
      .retain(|_, entry| is_fresh(entry.is_removed, entry.updated_at_ms));
    self
      .draft_files
      .retain(|_, entry| is_fresh(entry.is_removed, entry.updated_at_ms));
    self
      .saved_searches
      .retain(|_, entry| is_fresh(entry.is_removed, entry.updated_at_ms));
    self
      .marked_unread
      .retain(|_, entry| is_fresh(entry.is_removed, entry.updated_at_ms));
    self
      .backgrounds
      .retain(|_, entry| is_fresh(entry.is_removed, entry.updated_at_ms));
    self
      .reminders
      .retain(|_, entry| is_fresh(entry.is_removed, entry.updated_at_ms));
    // A handled reminder matters until its occurrence is long past; tombstones like the others.
    self.calendar_reminders.retain(|_, entry| {
      let is_spent_note =
        !entry.value.is_choice() && now_ms.saturating_sub(entry.updated_at_ms) >= TOMBSTONE_LIFETIME_MS;
      is_fresh(entry.is_removed, entry.updated_at_ms) && !is_spent_note
    });
    self
      .calendar_team_joiners
      .retain(|_, entry| is_fresh(entry.is_removed, entry.updated_at_ms));
    self
      .pruned_senders
      .retain(|_, tombstone| is_fresh(true, tombstone.pruned_at_ms));
  }

  /// Drops the removal records `is_spent` picks (issue #186) and leaves tombstones, so the same
  /// absence isn't taken back from another device's records or an older key bag. Returns whether
  /// anything was dropped.
  pub fn prune_removed_senders(
    &mut self,
    is_spent: impl Fn(&str, &SenderAbsence) -> bool,
    now_ms: i64,
  ) -> bool {
    let spent: Vec<(String, i64)> = self
      .removed_senders
      .iter()
      .filter(|(key, absence)| is_spent(key, absence))
      .map(|(key, absence)| (key.clone(), absence.left_at_ms))
      .collect();
    for (key, left_at_ms) in &spent {
      self.removed_senders.remove(key);
      let tombstone = self.pruned_senders.entry(key.clone()).or_insert(PrunedSender {
        left_at_ms: *left_at_ms,
        pruned_at_ms: now_ms,
      });
      tombstone.left_at_ms = tombstone.left_at_ms.max(*left_at_ms);
      tombstone.pruned_at_ms = tombstone.pruned_at_ms.max(now_ms);
    }
    !spent.is_empty()
  }

  /// Whether the absence of `key` that started at `left_at_ms` was dropped as spent.
  pub fn is_pruned_sender(&self, key: &str, left_at_ms: i64) -> bool {
    self
      .pruned_senders
      .get(key)
      .is_some_and(|tombstone| tombstone.covers(left_at_ms))
  }

  /// When the device `key` (`conversation/user/device`) left its conversation, if it is out (not
  /// added back since).
  pub fn removed_sender(&self, key: &str) -> Option<i64> {
    self
      .removed_senders
      .get(key)
      .filter(|entry| entry.maybe_back_at_ms.is_none_or(|back| back < entry.left_at_ms))
      .map(|entry| entry.left_at_ms)
  }

  /// Records that a device left a conversation at `left_at_ms` (server time); returns whether that
  /// changed anything. A removal before the one recorded, or one already pruned, changes nothing.
  pub fn note_removed_sender(&mut self, key: &str, left_at_ms: i64) -> bool {
    if self.is_pruned_sender(key, left_at_ms) {
      return false;
    }
    match self.removed_senders.get_mut(key) {
      Some(entry) if entry.left_at_ms >= left_at_ms => false,
      Some(entry) => {
        entry.left_at_ms = left_at_ms;
        true
      },
      None => {
        self.removed_senders.insert(
          key.to_string(),
          SenderAbsence {
            left_at_ms,
            maybe_back_at_ms: None,
          },
        );
        true
      },
    }
  }

  /// Records that a device that had left was added back at `back_at_ms` (server time); returns
  /// whether that changed anything.
  pub fn note_sender_back(&mut self, key: &str, back_at_ms: i64) -> bool {
    let Some(entry) = self.removed_senders.get_mut(key) else {
      return false;
    };
    if entry.maybe_back_at_ms.is_some_and(|back| back >= back_at_ms) {
      return false;
    }
    entry.maybe_back_at_ms = Some(back_at_ms);
    true
  }

  /// The newest verified protection switch of a personal calendar the user's devices hold.
  pub fn calendar_protection(&self, calendar: &str) -> Option<&CalendarProtectionFloor> {
    self.calendar_protections.get(calendar)
  }

  /// Keeps a verified switch if it is newer than the one held; returns whether it was.
  pub fn note_calendar_protection(&mut self, calendar: &str, floor: CalendarProtectionFloor) -> bool {
    if self
      .calendar_protections
      .get(calendar)
      .is_some_and(|held| held.counter >= floor.counter)
    {
      return false;
    }
    self.calendar_protections.insert(calendar.to_owned(), floor);
    true
  }

  /// The encryption group of a personal calendar the user shares.
  pub fn calendar_share_group(&self, calendar: &str) -> Option<ConversationId> {
    self.calendar_share_groups.get(calendar).copied()
  }

  /// Keeps the group of a shared calendar; returns whether that changed anything. A calendar has one
  /// group: two devices can only differ if the server named two, and then all keep the older one.
  pub fn note_calendar_share_group(&mut self, calendar: &str, group: ConversationId) -> bool {
    if self
      .calendar_share_groups
      .get(calendar)
      .is_some_and(|held| *held <= group)
    {
      return false;
    }
    self.calendar_share_groups.insert(calendar.to_owned(), group);
    true
  }

  /// At which level the user offers a personal calendar to everyone in the team, if they do.
  pub fn calendar_team_offer(&self, calendar: CalendarId) -> Option<&CalendarShareLevel> {
    self
      .calendar_team_offers
      .get(&calendar.to_string())
      .filter(|entry| !entry.is_removed)
      .map(|entry| &entry.value)
  }

  /// Notes the user's offer, or that it ended (`None`); returns whether that changed anything.
  pub fn note_calendar_team_offer(
    &mut self,
    calendar: CalendarId,
    maybe_level: Option<CalendarShareLevel>,
    now_ms: i64,
  ) -> bool {
    if self.calendar_team_offer(calendar) == maybe_level.as_ref() {
      return false;
    }
    let entry = self
      .calendar_team_offers
      .entry(calendar.to_string())
      .or_insert_with(|| Stamped {
        value: CalendarShareLevel::Read,
        updated_at_ms: i64::MIN,
        is_removed: true,
      });
    entry.restamp(maybe_level.is_none(), now_ms);
    if let Some(level) = maybe_level {
      entry.value = level;
    }
    true
  }

  /// Who has access to the calendar because they added it.
  pub fn calendar_team_joiners(&self, calendar: CalendarId) -> BTreeSet<UserId> {
    self
      .calendar_team_joiners
      .values()
      .filter(|entry| !entry.is_removed && entry.value.calendar_id == calendar)
      .map(|entry| entry.value.user_id)
      .collect()
  }

  /// Notes that `user` has access through the offer, or not (any more); returns whether that changed
  /// anything.
  pub fn note_calendar_team_joiner(
    &mut self,
    calendar: CalendarId,
    user: UserId,
    is_joined: bool,
    now_ms: i64,
  ) -> bool {
    let key = team_joiner_key(calendar, user);
    let was_joined = self
      .calendar_team_joiners
      .get(&key)
      .is_some_and(|entry| !entry.is_removed);
    if was_joined == is_joined {
      return false;
    }
    self
      .calendar_team_joiners
      .entry(key)
      .or_insert_with(|| Stamped {
        value: TeamJoiner {
          calendar_id: calendar,
          user_id: user,
        },
        updated_at_ms: i64::MIN,
        is_removed: true,
      })
      .restamp(!is_joined, now_ms);
    true
  }

  /// The newest epoch in which the user's devices switched the conversation's content key; 0 if
  /// none did.
  pub fn group_epoch(&self, conversation: ConversationId) -> u64 {
    self
      .group_epochs
      .get(&conversation.to_string())
      .copied()
      .unwrap_or(0)
  }

  /// Records that the conversation's content key changed in `epoch`; returns whether that moved
  /// the floor.
  pub fn note_group_epoch(&mut self, conversation: ConversationId, epoch: u64) -> bool {
    if epoch <= self.group_epoch(conversation) {
      return false;
    }
    self.group_epochs.insert(conversation.to_string(), epoch);
    true
  }

  /// The pin and floor of the conversation's channel anchor, `None` while none of the user's
  /// devices accepted one.
  pub fn anchor_floor(&self, conversation: ConversationId) -> Option<AnchorFloor> {
    self.anchor_floors.get(&conversation.to_string()).copied()
  }

  /// Takes this device's pin and floor of the conversation's anchor, merged by maximum into what
  /// the user's devices recorded; returns whether that changed anything.
  pub fn note_anchor_floor(&mut self, conversation: ConversationId, floor: &AnchorFloor) -> bool {
    match self.anchor_floors.get_mut(&conversation.to_string()) {
      Some(existing) => existing.merge(floor),
      None => {
        self.anchor_floors.insert(conversation.to_string(), *floor);
        true
      },
    }
  }

  /// The newest strict roles the user's devices verified for the conversation, `None` if it was
  /// never strict on any of them.
  pub fn known_strict_roles(&self, conversation: ConversationId) -> Option<&KnownStrictRoles> {
    self.strict_roles.get(&conversation.to_string())
  }

  /// Takes strict roles this device verified, unless the user's devices know newer ones
  /// ([`KnownStrictRoles::is_newer_than`]); returns whether that changed anything.
  pub fn note_strict_roles(&mut self, conversation: ConversationId, known: KnownStrictRoles) -> bool {
    match self.strict_roles.get_mut(&conversation.to_string()) {
      Some(existing) if existing.is_newer_than(&known) || *existing == known => false,
      Some(existing) => {
        *existing = known;
        true
      },
      None => {
        self.strict_roles.insert(conversation.to_string(), known);
        true
      },
    }
  }

  /// Activity entries sent up to this time (Unix milliseconds) were read; 0 if never.
  pub fn activity_read_at_ms(&self) -> i64 {
    self.maybe_activity_read.as_ref().map_or(0, |entry| entry.value)
  }

  /// Records that the feed was read up to `read_at_ms`; returns whether that moved the mark. The
  /// times come from server-assigned message IDs, so the mark never goes past now (plus some clock
  /// skew): one message with a far-future ID must not mark everything after it read.
  pub fn mark_activity_read(&mut self, read_at_ms: i64, now_ms: i64) -> bool {
    let read_at_ms = read_at_ms.min(now_ms.saturating_add(MAX_ACTIVITY_CLOCK_SKEW_MS));
    if read_at_ms <= self.activity_read_at_ms() {
      return false;
    }
    self.maybe_activity_read = Some(Stamped {
      value: read_at_ms,
      updated_at_ms: now_ms,
      is_removed: false,
    });
    true
  }

  /// The identity key the user's devices pinned for `user`.
  pub fn pinned_key(&self, user: UserId) -> Option<[u8; 32]> {
    self
      .pins
      .get(&user.to_string())
      .filter(|entry| !entry.is_removed)
      .and_then(|entry| <[u8; 32]>::try_from(entry.value.public_key.as_slice()).ok())
  }

  /// Records a pin; returns whether it changed anything. It is stamped later than the pin it replaces
  /// even where this device's clock is behind the one that set that.
  pub fn pin(&mut self, user: UserId, public_key: [u8; 32], now_ms: i64) -> bool {
    if self.pinned_key(user) == Some(public_key) {
      return false;
    }
    let key = user.to_string();
    let updated_at_ms = self.pins.get(&key).map_or(now_ms, |replaced| {
      now_ms.max(replaced.updated_at_ms.saturating_add(1))
    });
    self.pins.insert(
      key,
      Stamped {
        value: PinnedKey {
          user_id: user,
          public_key: Base64Bytes::new(public_key.to_vec()),
        },
        updated_at_ms,
        is_removed: false,
      },
    );
    true
  }

  /// Whether `theirs` is the pin of `user` to keep, not `ours`. A key somebody decided to replace
  /// (retired) never wins against one nobody did, whatever the devices' clocks say (e2ee.md §6.4);
  /// otherwise the later pin wins, and on a tie a fixed one, so every device keeps the same.
  fn is_pin_ahead(&self, user: &str, theirs: &Stamped<PinnedKey>, ours: &Stamped<PinnedKey>) -> bool {
    let is_retired = |pin: &Stamped<PinnedKey>| {
      self
        .retired_keys
        .get(user)
        .is_some_and(|keys| keys.contains(&pin.value.public_key))
    };
    let rank = |pin: &Stamped<PinnedKey>| (!is_retired(pin), pin.updated_at_ms, pin.is_removed);
    rank(theirs)
      .cmp(&rank(ours))
      .then_with(|| {
        let (theirs, ours) = (&theirs.value.public_key, &ours.value.public_key);
        theirs.as_slice().cmp(ours.as_slice())
      })
      .is_gt()
  }

  /// The keys of `user` that were replaced by a newer one.
  pub fn retired_keys_of(&self, user: UserId) -> Vec<[u8; 32]> {
    self
      .retired_keys
      .get(&user.to_string())
      .into_iter()
      .flatten()
      .filter_map(|key| <[u8; 32]>::try_from(key.as_slice()).ok())
      .collect()
  }

  /// Notes that `public_key` of `user` was replaced; returns whether that was new.
  pub fn retire_key(&mut self, user: UserId, public_key: [u8; 32]) -> bool {
    self.note_retired_key(&user.to_string(), Base64Bytes::new(public_key.to_vec()))
  }

  fn note_retired_key(&mut self, user: &str, key: Base64Bytes) -> bool {
    let keys = self.retired_keys.entry(user.to_owned()).or_default();
    match keys.binary_search_by(|known| known.as_slice().cmp(key.as_slice())) {
      Ok(_) => false,
      Err(position) => {
        keys.insert(position, key);
        true
      },
    }
  }

  /// Where the user marked the conversation unread, if they did and haven't read it since.
  pub fn unread_mark(&self, conversation: ConversationId) -> Option<MessageId> {
    self
      .marked_unread
      .get(&conversation.to_string())
      .filter(|entry| !entry.is_removed)
      .map(|entry| entry.value.from_message)
  }

  pub fn mark_unread(&mut self, conversation: ConversationId, from: MessageId, now_ms: i64) {
    self.marked_unread.insert(
      conversation.to_string(),
      Stamped {
        value: UnreadMark {
          conversation_id: conversation,
          from_message: from,
        },
        updated_at_ms: now_ms,
        is_removed: false,
      },
    );
  }

  /// Removes the mark (the user read the conversation); returns whether there was one.
  pub fn clear_unread_mark(&mut self, conversation: ConversationId, now_ms: i64) -> bool {
    match self.marked_unread.get_mut(&conversation.to_string()) {
      Some(entry) if !entry.is_removed => {
        entry.is_removed = true;
        entry.updated_at_ms = now_ms;
        true
      },
      _ => false,
    }
  }

  /// Saved items, newest first.
  pub fn saved_items(&self) -> Vec<(&SavedItem, i64)> {
    let mut items: Vec<(&SavedItem, i64)> = self
      .saved
      .values()
      .filter(|entry| !entry.is_removed)
      .map(|entry| (&entry.value, entry.updated_at_ms))
      .collect();
    items.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
    items
  }

  pub fn is_saved(&self, conversation: ConversationId, message: ClientMessageId) -> bool {
    self
      .saved
      .get(&saved_key(conversation, message))
      .is_some_and(|entry| !entry.is_removed)
  }

  /// Whether the user hasn't played the voice message `message` yet, on any device.
  pub fn is_voice_unplayed(&self, message: MessageId) -> bool {
    self
      .maybe_voice_played
      .as_ref()
      .is_some_and(|played| !played.is_played(message))
  }

  /// Records that the user played the voice message `message`. Returns whether anything changed.
  pub fn note_voice_played(&mut self, message: MessageId) -> bool {
    self
      .maybe_voice_played
      .as_mut()
      .is_some_and(|played| played.note(message))
  }

  /// Drops what the user kept about a conversation that is gone for good: its drafts, saved
  /// messages and unread mark, on all devices. Whether anything changed.
  pub fn forget_conversation(&mut self, conversation: ConversationId, now_ms: i64) -> bool {
    let id = conversation.to_string();
    let prefix = format!("{conversation}/");
    let is_about_it = |key: &str| key == id || key.starts_with(&prefix);
    let mut has_changed = false;
    for (_, entry) in self
      .saved
      .iter_mut()
      .filter(|(key, entry)| is_about_it(key) && !entry.is_removed)
    {
      entry.is_removed = true;
      entry.updated_at_ms = now_ms;
      has_changed = true;
    }
    for (_, entry) in self
      .drafts
      .iter_mut()
      .filter(|(key, entry)| is_about_it(key) && !entry.is_removed)
    {
      entry.is_removed = true;
      entry.value.body = String::new();
      entry.updated_at_ms = now_ms;
      has_changed = true;
    }
    if let Some(entry) = self.marked_unread.get_mut(&id).filter(|entry| !entry.is_removed) {
      entry.is_removed = true;
      entry.updated_at_ms = now_ms;
      has_changed = true;
    }
    has_changed
  }

  pub fn set_saved(
    &mut self,
    conversation: ConversationId,
    message: ClientMessageId,
    is_saved: bool,
    now_ms: i64,
  ) {
    self.saved.insert(
      saved_key(conversation, message),
      Stamped {
        value: SavedItem {
          conversation_id: conversation,
          client_message_id: message,
        },
        updated_at_ms: now_ms,
        is_removed: !is_saved,
      },
    );
  }

  pub fn draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) -> Option<&str> {
    self
      .drafts
      .get(&draft_key(conversation, maybe_thread))
      .filter(|entry| !entry.is_removed && !entry.value.body.is_empty())
      .map(|entry| entry.value.body.as_str())
  }

  /// The drafts with something written or attached in them, each with when it was last edited,
  /// newest first (#1220). The edit time is the entry's stamp: it changes with the text only, and
  /// older clients keep it when they rewrite the record, which they wouldn't do for a new field of
  /// [`Draft`]. A draft of files only counts from its newest file.
  pub fn drafts_by_edit(&self) -> Vec<(Draft, i64)> {
    let mut drafts: BTreeMap<String, (Draft, i64)> = self
      .drafts
      .iter()
      .filter(|(_, entry)| !entry.is_removed && !entry.value.body.trim().is_empty())
      .map(|(key, entry)| (key.clone(), (entry.value.clone(), entry.updated_at_ms)))
      .collect();
    let mut file_only: BTreeMap<String, (Draft, i64)> = BTreeMap::new();
    for (_, file) in self.live_draft_files() {
      let key = draft_key(file.conversation_id, file.maybe_thread_id);
      if drafts.contains_key(&key) {
        continue;
      }
      let entry = file_only.entry(key).or_insert_with(|| {
        let draft = Draft {
          conversation_id: file.conversation_id,
          maybe_thread_id: file.maybe_thread_id,
          body: String::new(),
        };
        (draft, file.added_at_ms)
      });
      entry.1 = entry.1.max(file.added_at_ms);
    }
    drafts.extend(file_only);
    let mut drafts: Vec<(Draft, i64)> = drafts.into_values().collect();
    drafts.sort_by_key(|(_, edited_at)| std::cmp::Reverse(*edited_at));
    drafts
  }

  /// The start of the draft of the conversation's own composer, on one line, for its list entry.
  pub fn draft_preview(&self, conversation: ConversationId) -> Option<String> {
    let body = self.draft(conversation, None)?;
    let line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
      return None;
    }
    if line.chars().count() <= DRAFT_PREVIEW_CHARS {
      return Some(line);
    }
    let mut preview: String = line.chars().take(DRAFT_PREVIEW_CHARS).collect();
    preview.push('…');
    Some(preview)
  }

  /// Stores (or, with an empty body, clears) the draft; returns whether anything changed.
  pub fn set_draft(
    &mut self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    body: &str,
    now_ms: i64,
  ) -> bool {
    if self.draft(conversation, maybe_thread).unwrap_or_default() == body {
      return false;
    }
    self.drafts.insert(
      draft_key(conversation, maybe_thread),
      Stamped {
        value: Draft {
          conversation_id: conversation,
          maybe_thread_id: maybe_thread,
          body: body.to_string(),
        },
        updated_at_ms: now_ms,
        is_removed: body.is_empty(),
      },
    );
    true
  }

  /// The uploaded files of the draft, in the order they were attached, with their IDs.
  pub fn draft_files(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
  ) -> Vec<(&str, &DraftFile)> {
    let mut files: Vec<(&str, &DraftFile)> = self
      .live_draft_files()
      .filter(|(_, file)| file.conversation_id == conversation && file.maybe_thread_id == maybe_thread)
      .collect();
    files.sort_by_key(|(id, file)| (file.added_at_ms, *id));
    files
  }

  /// Files of all drafts, for the limit ([`MAX_DRAFT_FILES`]) and the drafts list.
  pub fn live_draft_files(&self) -> impl Iterator<Item = (&str, &DraftFile)> {
    self
      .draft_files
      .iter()
      .filter(|(_, entry)| !entry.is_removed)
      .map(|(id, entry)| (id.as_str(), &entry.value))
  }

  /// Adds an uploaded file to its draft; its thumbnail travels only when small enough. Returns
  /// whether it was added: not when the drafts already carry [`MAX_DRAFT_FILES`] or fill their share
  /// of the key bag ([`draft_files_budget`], the file then stays on this device), nor when it was
  /// removed meanwhile (a tombstone that is newer).
  pub fn add_draft_file(&mut self, id: &str, mut file: DraftFile, now_ms: i64, budget_bytes: u64) -> bool {
    if self.has_left_draft(id) {
      return false;
    }
    if !self.draft_files.contains_key(id) && self.live_draft_files().count() >= MAX_DRAFT_FILES {
      return false;
    }
    if file
      .attachment
      .maybe_thumbnail
      .as_ref()
      .is_some_and(|thumbnail| thumbnail.as_slice().len() > MAX_DRAFT_THUMBNAIL_BYTES)
    {
      file.attachment.maybe_thumbnail = None;
    }
    let entry = Stamped {
      value: file,
      updated_at_ms: now_ms,
      is_removed: false,
    };
    let used = self.draft_files_bytes(Some(id));
    if used.saturating_add(encoded_len(&entry)) > budget_bytes {
      // Without its picture, then not at all.
      let mut smaller = entry;
      smaller.value.attachment.maybe_thumbnail = None;
      if used.saturating_add(encoded_len(&smaller)) > budget_bytes {
        return false;
      }
      self.draft_files.insert(id.to_owned(), smaller);
      return true;
    }
    self.draft_files.insert(id.to_owned(), entry);
    true
  }

  /// Drops the thumbnails of the drafts' files, as the server refuses the key bag as too large (its
  /// limit was lowered). Returns whether there were any.
  pub fn shed_draft_thumbnails(&mut self, now_ms: i64) -> bool {
    let mut is_changed = false;
    for entry in self.draft_files.values_mut() {
      if entry.value.attachment.maybe_thumbnail.take().is_some() {
        entry.updated_at_ms = entry.updated_at_ms.max(now_ms);
        is_changed = true;
      }
    }
    is_changed
  }

  /// Bytes the drafts' files take in the encoded account data, tombstones included, without `except`.
  fn draft_files_bytes(&self, maybe_except: Option<&str>) -> u64 {
    self
      .draft_files
      .iter()
      .filter(|(id, _)| maybe_except != Some(id.as_str()))
      .map(|(id, entry)| encoded_len(entry).saturating_add(id.len() as u64))
      .sum()
  }

  /// Whether the file left its draft, removed or sent: it is not attached or sent again.
  pub fn has_left_draft(&self, id: &str) -> bool {
    self.draft_files.get(id).is_some_and(|entry| entry.is_removed)
  }

  /// Takes a file out of its draft (removed, or sent): returns it if it was there. The tombstone
  /// keeps another device's older copy from bringing it back.
  pub fn take_draft_file(&mut self, id: &str, now_ms: i64) -> Option<DraftFile> {
    let entry = self.draft_files.get_mut(id).filter(|entry| !entry.is_removed)?;
    entry.is_removed = true;
    entry.updated_at_ms = now_ms;
    Some(entry.value.clone())
  }

  pub fn saved_searches(&self) -> Vec<(u64, &SavedSearchEntry)> {
    self
      .saved_searches
      .iter()
      .filter(|(_, entry)| !entry.is_removed)
      .map(|(id, entry)| (*id, &entry.value))
      .collect()
  }

  pub fn save_search(&mut self, id: u64, name: &str, query: &str, now_ms: i64) {
    self.saved_searches.insert(
      id,
      Stamped {
        value: SavedSearchEntry {
          name: name.to_string(),
          query: query.to_string(),
        },
        updated_at_ms: now_ms,
        is_removed: false,
      },
    );
  }

  /// The user's backgrounds, oldest first (IDs grow with time).
  pub fn backgrounds(&self) -> Vec<(BackgroundId, &BackgroundEntry)> {
    let mut backgrounds: Vec<_> = self
      .backgrounds
      .iter()
      .filter(|(_, entry)| !entry.is_removed)
      .filter_map(|(id, entry)| Some((id.parse::<BackgroundId>().ok()?, &entry.value)))
      .collect();
    backgrounds.sort_by_key(|(id, _)| *id);
    backgrounds
  }

  pub fn background(&self, id: BackgroundId) -> Option<&BackgroundEntry> {
    self
      .backgrounds
      .get(&id.to_string())
      .filter(|entry| !entry.is_removed)
      .map(|entry| &entry.value)
  }

  pub fn add_background(&mut self, id: BackgroundId, entry: BackgroundEntry, now_ms: i64) {
    self.backgrounds.insert(
      id.to_string(),
      Stamped {
        value: entry,
        updated_at_ms: now_ms,
        is_removed: false,
      },
    );
  }

  /// Marks the background removed; returns whether it existed.
  pub fn remove_background(&mut self, id: BackgroundId, now_ms: i64) -> bool {
    match self.backgrounds.get_mut(&id.to_string()) {
      Some(entry) if !entry.is_removed => {
        entry.is_removed = true;
        entry.updated_at_ms = now_ms;
        true
      },
      _ => false,
    }
  }

  pub fn delete_saved_search(&mut self, id: u64, now_ms: i64) {
    if let Some(entry) = self.saved_searches.get_mut(&id) {
      entry.is_removed = true;
      entry.updated_at_ms = now_ms;
    }
  }
}

pub fn saved_key(conversation: ConversationId, message: ClientMessageId) -> String {
  let hex: String = message
    .as_bytes()
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect();
  format!("{conversation}/{hex}")
}

/// What the drafts' files may take of the key bag, from the limit the server published.
pub fn draft_files_budget(maybe_key_bag_limit: Option<u64>) -> u64 {
  maybe_key_bag_limit.unwrap_or(DEFAULT_KEY_BAG_BYTES) / DRAFT_FILES_SHARE_DIVISOR
}

/// The size of `value` as the account data encodes it.
fn encoded_len<T: Serialize>(value: &T) -> u64 {
  serde_json::to_vec(value).map_or(u64::MAX, |bytes| bytes.len() as u64)
}

pub fn draft_key(conversation: ConversationId, maybe_thread: Option<ThreadId>) -> String {
  match maybe_thread {
    Some(thread) => format!("{conversation}/{thread}"),
    None => conversation.to_string(),
  }
}

/// The key of a [`TeamJoiner`].
fn team_joiner_key(calendar: CalendarId, user: UserId) -> String {
  format!("{calendar}/{user}")
}

/// Per key, the entry with the later change wins; on a tie the removal wins (it is the safer
/// outcome for personal data and keeps merging symmetric).
fn merge_map<K: Ord + Clone, T: Clone>(
  local: &mut BTreeMap<K, Stamped<T>>,
  remote: &BTreeMap<K, Stamped<T>>,
) {
  for (key, theirs) in remote {
    let is_newer = match local.get(key) {
      None => true,
      Some(ours) => {
        theirs.updated_at_ms > ours.updated_at_ms
          || (theirs.updated_at_ms == ours.updated_at_ms && theirs.is_removed && !ours.is_removed)
      },
    };
    if is_newer {
      local.insert(key.clone(), theirs.clone());
    }
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, Snowflake};

  use super::*;

  /// An offer that ended stays ended: against the copy of a device whose clock is ahead, and of one
  /// that was away for longer than other removals are remembered.
  #[test]
  fn an_ended_team_offer_doesnt_come_back() {
    let calendar = CalendarId::from_snowflake(Snowflake::new(7).unwrap());
    let mut offered = AccountData::default();
    assert!(offered.note_calendar_team_offer(calendar, Some(CalendarShareLevel::Edit), 5_000));
    let mut ended = offered.clone();
    assert!(ended.note_calendar_team_offer(calendar, None, 1_000));
    assert!(!ended.note_calendar_team_offer(calendar, None, 2_000));
    let much_later = 5_000 + 10 * TOMBSTONE_LIFETIME_MS;
    ended.forget_tombstones(much_later);
    ended.merge(&offered, much_later);
    assert_eq!(ended.calendar_team_offer(calendar), None);
    offered.merge(&ended, much_later);
    assert_eq!(offered.calendar_team_offer(calendar), None);
  }

  #[test]
  fn team_joiners_are_kept_per_calendar() {
    let calendar = |raw: i64| CalendarId::from_snowflake(Snowflake::new(raw).unwrap());
    let user = UserId::from_snowflake(Snowflake::new(70).unwrap());
    let mut data = AccountData::default();
    assert!(data.note_calendar_team_joiner(calendar(1), user, true, 10));
    assert!(!data.note_calendar_team_joiner(calendar(1), user, true, 20));
    assert_eq!(data.calendar_team_joiners(calendar(1)), BTreeSet::from([user]));
    assert!(data.calendar_team_joiners(calendar(11)).is_empty());
    let read = AccountData::from_bytes(&data.to_bytes().unwrap()).unwrap();
    assert_eq!(read, data);
    assert!(data.note_calendar_team_joiner(calendar(1), user, false, 30));
    assert!(data.calendar_team_joiners(calendar(1)).is_empty());
  }

  /// The account data keeps a reminder note as its JSON (every device merges it, a guest's too);
  /// the calendar decodes it, and a note of a newer version reads as unknown, not as an error.
  #[test]
  fn reminder_notes_keep_their_wire_form() {
    let choice = StoredJson::from(CalendarReminderNote::Choice {
      minutes: vec![10],
      rows: None,
    });
    assert!(choice.is_choice());
    assert_eq!(
      serde_json::to_value(&choice).unwrap(),
      serde_json::json!({"kind": "choice", "minutes": [10]})
    );
    let snoozed: StoredJson = serde_json::from_str(r#"{"kind":"snoozed","until_ms":5}"#).unwrap();
    assert!(!snoozed.is_choice());
    assert_eq!(snoozed.note(), CalendarReminderNote::Snoozed { until_ms: 5 });
    let newer: StoredJson = serde_json::from_str(r#"{"kind":"later_kind","x":1}"#).unwrap();
    assert_eq!(newer.note(), CalendarReminderNote::Unknown);
  }

  #[test]
  fn newer_changes_win_per_entry_in_both_directions() {
    let (conversation, message) = (id(1), ClientMessageId::from_bytes([7; 16]));
    let mut phone = AccountData::default();
    let mut laptop = AccountData::default();
    phone.set_saved(conversation, message, true, 100);
    laptop.set_draft(conversation, None, "half a thought", 150);
    laptop.set_saved(conversation, message, false, 200);
    phone.set_draft(conversation, None, "a later thought", 300);

    let mut merged_on_phone = phone.clone();
    merged_on_phone.merge(&laptop, 400);
    let mut merged_on_laptop = laptop.clone();
    merged_on_laptop.merge(&phone, 400);

    assert_eq!(merged_on_phone, merged_on_laptop, "merging is symmetric");
    assert!(
      !merged_on_phone.is_saved(conversation, message),
      "the later unsave wins"
    );
    assert_eq!(merged_on_phone.draft(conversation, None), Some("a later thought"));
  }

  #[test]
  fn removals_and_returns_merge_by_server_time_not_by_device_clock() {
    let key = "9/1/2";
    let mut phone = AccountData::default();
    let mut laptop = AccountData::default();
    // The laptop saw the device leave at 100 and come back at 200; the phone (whatever its clock)
    // saw it leave again at 300.
    assert!(laptop.note_removed_sender(key, 100));
    assert!(laptop.note_sender_back(key, 200));
    assert!(phone.note_removed_sender(key, 300));
    let mut merged = laptop.clone();
    merged.merge(&phone, 0);
    let mut merged_other_way = phone.clone();
    merged_other_way.merge(&laptop, 0);
    assert_eq!(merged, merged_other_way);
    assert_eq!(merged.removed_sender(key), Some(300));
    // Back after the last removal: a member again.
    assert!(merged.note_sender_back(key, 400));
    assert_eq!(merged.removed_sender(key), None);
  }

  mod pruned_senders {
    use super::*;

    const KEY: &str = "9/1/2";

    #[test]
    fn a_pruned_absence_is_not_taken_back_from_an_older_bag() {
      let mut older = AccountData::default();
      assert!(older.note_removed_sender(KEY, 100));
      assert!(older.note_sender_back(KEY, 200));
      // A device that missed the return still has only the removal.
      let mut stale = AccountData::default();
      assert!(stale.note_removed_sender(KEY, 100));

      let mut pruned = older.clone();
      assert!(pruned.prune_removed_senders(|key, _| key == KEY, 1_000));
      assert!(!pruned.removed_senders.contains_key(KEY));
      for other in [&older, &stale] {
        let mut merged = pruned.clone();
        merged.merge(other, 1_000);
        assert!(!merged.removed_senders.contains_key(KEY), "stays pruned");
        let mut merged_other_way = other.clone();
        merged_other_way.merge(&pruned, 1_000);
        assert_eq!(merged, merged_other_way, "merging is symmetric");
      }
      assert!(!pruned.note_removed_sender(KEY, 100), "the same absence");
    }

    #[test]
    fn a_later_removal_after_pruning_counts() {
      let mut data = AccountData::default();
      assert!(data.note_removed_sender(KEY, 100));
      assert!(data.prune_removed_senders(|_, _| true, 1_000));
      assert!(data.note_removed_sender(KEY, 300));
      assert_eq!(data.removed_sender(KEY), Some(300));
      let mut other = AccountData::default();
      other.merge(&data, 1_000);
      assert_eq!(other.removed_sender(KEY), Some(300));
    }

    #[test]
    fn only_picked_records_are_pruned() {
      let mut data = AccountData::default();
      assert!(data.note_removed_sender(KEY, 100));
      assert!(data.note_removed_sender("9/1/3", 100));
      assert!(!data.prune_removed_senders(|_, _| false, 1_000));
      assert!(data.prune_removed_senders(|key, _| key == KEY, 1_000));
      assert_eq!(data.removed_sender("9/1/3"), Some(100));
      assert!(data.pruned_senders.contains_key(KEY));
      assert!(!data.pruned_senders.contains_key("9/1/3"));
    }

    #[test]
    fn tombstones_are_forgotten_like_the_others() {
      let mut data = AccountData::default();
      assert!(data.note_removed_sender(KEY, 100));
      assert!(data.prune_removed_senders(|_, _| true, 1_000));
      data.forget_tombstones(1_000 + TOMBSTONE_LIFETIME_MS - 1);
      assert!(data.is_pruned_sender(KEY, 100));
      data.forget_tombstones(1_000 + TOMBSTONE_LIFETIME_MS);
      assert!(data.pruned_senders.is_empty());
    }
  }

  mod settings {
    use serde_json::json;
    use teamcraft_proto::synced_settings::{SettingEntry, SyncedSettings};

    use super::*;

    #[test]
    fn they_merge_with_the_rest_of_the_account_data() {
      let mut mine = AccountData {
        settings: entry("theme", "dark", 2, 1).into(),
        ..AccountData::default()
      };
      let theirs = AccountData {
        settings: entry("theme", "light", 3, 2)
          .into_iter()
          .chain(entry("from.a.newer.client", "x", 1, 2))
          .collect::<SyncedSettings>()
          .into(),
        ..AccountData::default()
      };
      mine.merge(&theirs, NOW);
      assert_eq!(mine.settings["theme"].value, json!("light"));
      assert_eq!(mine.settings["from.a.newer.client"].value, json!("x"));
    }

    #[test]
    fn the_clock_of_the_merging_device_plays_no_part() {
      let theirs = AccountData {
        settings: entry("theme", "light", 3, 2).into(),
        ..AccountData::default()
      };
      for now_ms in [0, NOW, i64::MAX] {
        let mut mine = AccountData {
          settings: entry("theme", "dark", 2, 1).into(),
          ..AccountData::default()
        };
        mine.merge(&theirs, now_ms);
        assert_eq!(mine.settings["theme"].value, json!("light"));
      }
    }

    /// Nothing else in the key bag moves when settings are added, and bags without them read.
    #[test]
    fn storage_is_stable_and_absent_settings_are_left_out() {
      let data = AccountData {
        settings: entry("display.density", "compact", 3, 42).into(),
        ..AccountData::default()
      };
      let bytes = data.to_bytes().unwrap();
      let text = String::from_utf8(bytes.clone()).unwrap();
      assert!(
        text.contains(r#""settings":{"display.density":{"value":"compact","version":3,"writer":"42"}}"#),
        "{text}"
      );
      assert_eq!(AccountData::from_bytes(&bytes).unwrap(), data);
      let empty = AccountData::default().to_bytes().unwrap();
      assert!(!String::from_utf8(empty.clone()).unwrap().contains("settings"));
      assert!(AccountData::from_bytes(&empty).unwrap().settings.is_empty());
    }

    /// An app from before this field decodes without it and uploads without it. Newer devices keep
    /// theirs and upload them again, so the settings aren't lost.
    #[test]
    fn a_bag_from_an_older_app_does_not_take_the_settings_away() {
      let mut mine = AccountData {
        settings: entry("theme", "dark", 2, 1).into(),
        ..AccountData::default()
      };
      let from_old_app = AccountData::from_bytes(br#"{"saved":{}}"#).unwrap();
      mine.merge(&from_old_app, NOW);
      assert_eq!(mine.settings["theme"].value, json!("dark"));
      assert_ne!(mine, from_old_app, "so the merging device uploads again");
    }

    /// Settings travel with keys and pins: a broken one must not take those down with it.
    #[test]
    fn a_broken_setting_leaves_the_rest_of_the_account_data_readable() {
      let deep = format!("{}{}", "[".repeat(5000), "]".repeat(5000));
      let text = format!(
        r#"{{"group_epochs":{{"7":3}},"settings":{{"bad":{{"version":"x"}},"deep":{{"value":{deep},"version":1,"writer":"1"}},"theme":{{"value":"dark","version":1,"writer":"1"}}}}}}"#
      );
      let data = AccountData::from_bytes(text.as_bytes()).unwrap();
      assert_eq!(data.group_epochs["7"], 3);
      assert_eq!(data.settings["theme"].value, json!("dark"));
      assert_eq!(data.settings.opaque_count(), 2);
      assert_eq!(AccountData::from_bytes(&data.to_bytes().unwrap()).unwrap(), data);
    }

    const NOW: i64 = 1_800_000_000_000;

    fn entry(key: &str, value: &str, version: u64, writer: i64) -> SyncedSettings {
      [(
        key.to_owned(),
        SettingEntry {
          value: json!(value),
          version,
          writer: id(writer),
        },
      )]
      .into()
    }
  }

  #[test]
  fn a_retired_key_reaches_every_device_and_never_comes_back() {
    let user = UserId::from_snowflake(Snowflake::new(9).unwrap());
    let mut phone = AccountData::default();
    let mut laptop = AccountData::default();
    assert!(phone.retire_key(user, [1; 32]));
    assert!(!phone.retire_key(user, [1; 32]), "known");
    assert!(laptop.retire_key(user, [2; 32]));
    laptop.merge(&phone, 0);
    phone.merge(&laptop, 0);
    assert_eq!(phone, laptop);
    assert_eq!(phone.retired_keys_of(user), vec![[1; 32], [2; 32]]);
  }

  mod pins {
    use super::*;

    const HOUR_MS: i64 = 3_600_000;

    /// The phone replaced the key by a clock an hour behind the laptop's, which pinned the old one.
    #[test]
    fn a_retired_key_never_wins_against_one_that_is_not() {
      let mut laptop = AccountData::default();
      laptop.pin(user(), [1; 32], HOUR_MS);
      let mut phone = AccountData::default();
      phone.pin(user(), [2; 32], 0);
      phone.retire_key(user(), [1; 32]);
      assert_eq!(merged_both_ways(&phone, &laptop), Some([2; 32]));
    }

    /// The phone saw the laptop's pin and replaced it: retired or not, its word is the later one.
    #[test]
    fn a_decision_is_later_than_the_pin_it_replaces() {
      let mut laptop = AccountData::default();
      laptop.pin(user(), [1; 32], HOUR_MS);
      let mut phone = laptop.clone();
      assert!(phone.pin(user(), [2; 32], 0));
      assert_eq!(merged_both_ways(&phone, &laptop), Some([2; 32]));
    }

    /// Back to a key the user had left: both are retired then, and the last decision counts.
    #[test]
    fn a_key_the_user_went_back_to_counts() {
      let mut laptop = AccountData::default();
      laptop.pin(user(), [1; 32], HOUR_MS);
      laptop.pin(user(), [2; 32], HOUR_MS);
      laptop.retire_key(user(), [1; 32]);
      let mut phone = laptop.clone();
      phone.pin(user(), [1; 32], 0);
      phone.retire_key(user(), [2; 32]);
      assert_eq!(merged_both_ways(&phone, &laptop), Some([1; 32]));
    }

    #[test]
    fn devices_that_pinned_at_the_same_time_agree() {
      let mut phone = AccountData::default();
      phone.pin(user(), [1; 32], 5);
      let mut laptop = AccountData::default();
      laptop.pin(user(), [2; 32], 5);
      assert_eq!(merged_both_ways(&phone, &laptop), Some([2; 32]));
    }

    /// Three devices share one copy, in every order: all end with the same data, and with the key the
    /// user decided for.
    #[test]
    fn devices_agree_whatever_the_order_they_sync_in() {
      let mut laptop = AccountData::default();
      laptop.pin(user(), [1; 32], 2 * HOUR_MS);
      let mut tablet = AccountData::default();
      tablet.pin(user(), [1; 32], HOUR_MS);
      let mut phone = tablet.clone();
      phone.pin(user(), [2; 32], 0);
      phone.retire_key(user(), [1; 32]);
      let devices = [laptop, tablet, phone];
      for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let mut on_devices = devices.clone();
        let mut shared = AccountData::default();
        for index in order.into_iter().chain(order) {
          on_devices[index].merge(&shared, 0);
          shared = on_devices[index].clone();
        }
        assert_eq!(shared.pinned_key(user()), Some([2; 32]), "{order:?}");
        assert!(on_devices.iter().all(|device| *device == shared), "{order:?}");
      }
    }

    /// An older app writes no retired keys and restores the pin it holds by its later stamp.
    #[test]
    fn an_older_apps_data_brings_no_retired_key_back() {
      let mut phone = AccountData::default();
      phone.pin(user(), [2; 32], 0);
      phone.retire_key(user(), [1; 32]);
      let mut older = AccountData::default();
      older.pin(user(), [1; 32], HOUR_MS);
      let mut written = serde_json::to_value(&older).unwrap();
      written.as_object_mut().unwrap().remove("retired_keys");
      let older: AccountData = serde_json::from_value(written).unwrap();
      assert_eq!(merged_both_ways(&phone, &older), Some([2; 32]));
    }

    /// What both devices keep, whoever hears of the other first.
    fn merged_both_ways(phone: &AccountData, laptop: &AccountData) -> Option<[u8; 32]> {
      let (mut on_phone, mut on_laptop) = (phone.clone(), laptop.clone());
      on_phone.merge(laptop, 0);
      on_laptop.merge(phone, 0);
      assert_eq!(on_phone, on_laptop);
      on_phone.pinned_key(user())
    }

    fn user() -> UserId {
      UserId::from_snowflake(Snowflake::new(9).unwrap())
    }
  }

  #[test]
  fn group_epoch_floors_only_grow_and_merge_to_the_higher_one() {
    let conversation = ConversationId::from_snowflake(Snowflake::new(9).unwrap());
    let mut phone = AccountData::default();
    let mut laptop = AccountData::default();
    assert!(phone.note_group_epoch(conversation, 7));
    assert!(!phone.note_group_epoch(conversation, 5), "never back");
    assert!(laptop.note_group_epoch(conversation, 4));
    laptop.merge(&phone, 0);
    phone.merge(&laptop, 0);
    assert_eq!(
      (laptop.group_epoch(conversation), phone.group_epoch(conversation)),
      (7, 7)
    );
  }

  /// e2ee.md §4.6.5: the pin and floor merge across two devices by maximum, survive the key bag's
  /// JSON, and two foundings mark a fork that grants nothing.
  #[test]
  fn anchor_floors_merge_across_devices_by_maximum() {
    use teamcraft_crypto::channel_anchor::{AnchorHash, FloorState};
    let conversation = ConversationId::from_snowflake(Snowflake::new(9).unwrap());
    let floor = |version, hash, epoch| AnchorFloor {
      founding_hash: AnchorHash::from_bytes([1; 32]),
      properties_version: version,
      properties_hash: AnchorHash::from_bytes([hash; 32]),
      epoch,
      state: FloorState::Agreed,
    };
    let mut phone = AccountData::default();
    let mut laptop = AccountData::default();
    assert!(phone.note_anchor_floor(conversation, &floor(2, 2, 10)));
    assert!(laptop.note_anchor_floor(conversation, &floor(1, 1, 30)));
    assert!(
      !laptop.note_anchor_floor(conversation, &floor(1, 1, 20)),
      "never back"
    );
    laptop.merge(&phone, 0);
    phone.merge(&laptop, 0);
    let merged = floor(2, 2, 30);
    assert_eq!(phone.anchor_floor(conversation), Some(merged));
    assert_eq!(laptop.anchor_floor(conversation), Some(merged));
    let json = serde_json::to_string(&phone).unwrap();
    assert_eq!(serde_json::from_str::<AccountData>(&json).unwrap(), phone);
    assert!(
      !serde_json::to_string(&AccountData::default())
        .unwrap()
        .contains("anchor_floors"),
      "no field without floors"
    );

    let mut other = floor(2, 2, 30);
    other.founding_hash = AnchorHash::from_bytes([9; 32]);
    let mut forked = AccountData::default();
    forked.note_anchor_floor(conversation, &other);
    phone.merge(&forked, 0);
    let after = phone.anchor_floor(conversation).unwrap();
    assert_eq!(after.state, FloorState::ForkedFounding);
    assert!(!after.grants());
  }

  /// e2ee.md §4.6.2: the roles a device knew merge by the epoch they were seen in, never by their
  /// version: an "off" of version 6 doesn't hide roles a later turning on set at version 1. The
  /// version travels along for the next turning on, and an older app's entry has none.
  #[test]
  fn known_strict_roles_merge_by_epoch_not_version() {
    let conversation = ConversationId::from_snowflake(Snowflake::new(9).unwrap());
    let known = |epoch, maybe_version, has_roles: bool| KnownStrictRoles {
      epoch,
      maybe_version,
      maybe_roles: has_roles.then(|| Base64Bytes::new(vec![1])),
    };
    let mut phone = AccountData::default();
    let mut laptop = AccountData::default();
    assert!(phone.note_strict_roles(conversation, known(10, Some(6), false)));
    assert!(laptop.note_strict_roles(conversation, known(30, Some(1), true)));
    assert!(
      !laptop.note_strict_roles(conversation, known(20, Some(7), true)),
      "a higher version, but seen earlier"
    );
    laptop.merge(&phone, 0);
    phone.merge(&laptop, 0);
    assert_eq!(
      phone.known_strict_roles(conversation),
      Some(&known(30, Some(1), true))
    );
    assert_eq!(
      laptop.known_strict_roles(conversation),
      Some(&known(30, Some(1), true))
    );

    let json = serde_json::to_value(&laptop).unwrap();
    assert_eq!(json["strict_roles"]["9"]["version"], 1);
    assert_eq!(serde_json::from_value::<AccountData>(json).unwrap(), laptop);
    let before = serde_json::json!({"epoch": 7, "roles": "AQ=="});
    assert_eq!(
      serde_json::from_value::<KnownStrictRoles>(before).unwrap(),
      known(7, None, true),
      "an older app's entry"
    );
  }

  #[test]
  fn the_activity_read_mark_only_moves_forward_and_merges_to_the_later_one() {
    let mut phone = AccountData::default();
    let mut laptop = AccountData::default();
    assert!(phone.mark_activity_read(500, 10));
    assert!(!phone.mark_activity_read(400, 11), "never back");
    assert!(!phone.mark_activity_read(500, 12), "unchanged");
    assert!(laptop.mark_activity_read(900, 20));

    let mut merged_on_phone = phone.clone();
    merged_on_phone.merge(&laptop, 30);
    let mut merged_on_laptop = laptop.clone();
    merged_on_laptop.merge(&phone, 30);
    assert_eq!(merged_on_phone, merged_on_laptop);
    assert_eq!(merged_on_phone.activity_read_at_ms(), 900);
    assert_eq!(AccountData::default().activity_read_at_ms(), 0);
  }

  #[test]
  fn the_later_passphrase_change_wins_and_survives_an_older_app() {
    let phone = AccountData {
      maybe_recovery_passphrase_set_at: Some(5_000),
      ..AccountData::default()
    };
    let laptop = AccountData {
      maybe_recovery_passphrase_set_at: Some(9_000),
      ..AccountData::default()
    };
    let mut merged = phone.clone();
    merged.merge(&laptop, 10_000);
    assert_eq!(merged.maybe_recovery_passphrase_set_at, Some(9_000));
    // An older app uploads the account data without the field.
    let mut older_upload: serde_json::Value = serde_json::from_slice(&merged.to_bytes().unwrap()).unwrap();
    older_upload
      .as_object_mut()
      .unwrap()
      .remove("recovery_passphrase_set_at");
    let older = AccountData::from_bytes(&serde_json::to_vec(&older_upload).unwrap()).unwrap();
    assert_eq!(older.maybe_recovery_passphrase_set_at, None);
    let mut kept = laptop.clone();
    kept.merge(&older, 10_000);
    assert_eq!(kept.maybe_recovery_passphrase_set_at, Some(9_000));
  }

  #[test]
  fn the_later_recovery_kit_wins() {
    let phone = AccountData {
      maybe_recovery_key_set_at: Some(5_000),
      ..AccountData::default()
    };
    let laptop = AccountData {
      maybe_recovery_key_set_at: Some(9_000),
      ..AccountData::default()
    };
    let mut merged = laptop.clone();
    merged.merge(&phone, 10_000);
    assert_eq!(merged.maybe_recovery_key_set_at, Some(9_000));
    let json: serde_json::Value = serde_json::from_slice(&merged.to_bytes().unwrap()).unwrap();
    assert_eq!(json["recovery_key_set_at"], 9_000);
    let without: serde_json::Value =
      serde_json::from_slice(&AccountData::default().to_bytes().unwrap()).unwrap();
    assert!(without.get("recovery_key_set_at").is_none());
  }

  #[test]
  fn the_newer_list_of_unconfirmed_kits_wins() {
    let staged = AccountData {
      maybe_unconfirmed_kit_wraps: Some(Stamped {
        value: vec!["c2FsdA==".to_owned()],
        updated_at_ms: 5_000,
        is_removed: false,
      }),
      ..AccountData::default()
    };
    let finished = AccountData {
      maybe_unconfirmed_kit_wraps: Some(Stamped {
        value: Vec::new(),
        updated_at_ms: 9_000,
        is_removed: false,
      }),
      ..AccountData::default()
    };
    // An older bag that still lists the kit doesn't bring it back after it was confirmed.
    let mut merged = finished.clone();
    merged.merge(&staged, 10_000);
    assert_eq!(
      merged.maybe_unconfirmed_kit_wraps,
      finished.maybe_unconfirmed_kit_wraps
    );
    let mut adopted = AccountData::default();
    adopted.merge(&staged, 10_000);
    assert_eq!(
      adopted.maybe_unconfirmed_kit_wraps,
      staged.maybe_unconfirmed_kit_wraps
    );
    let json: serde_json::Value = serde_json::from_slice(&staged.to_bytes().unwrap()).unwrap();
    assert_eq!(json["unconfirmed_kit_wraps"]["value"][0], "c2FsdA==");
    let without: serde_json::Value =
      serde_json::from_slice(&AccountData::default().to_bytes().unwrap()).unwrap();
    assert!(without.get("unconfirmed_kit_wraps").is_none());
  }

  #[test]
  fn the_activity_read_mark_never_runs_ahead_of_the_clock() {
    let now = 1_000_000;
    let mut data = AccountData::default();
    // A message with a far-future (server-assigned) time must not mark everything read.
    assert!(data.mark_activity_read(i64::MAX, now));
    assert_eq!(data.activity_read_at_ms(), now + MAX_ACTIVITY_CLOCK_SKEW_MS);
    let from_elsewhere = AccountData {
      maybe_activity_read: Some(Stamped {
        value: i64::MAX,
        updated_at_ms: now,
        is_removed: false,
      }),
      ..AccountData::default()
    };
    let mut merged = AccountData::default();
    merged.merge(&from_elsewhere, now);
    assert_eq!(merged.activity_read_at_ms(), now + MAX_ACTIVITY_CLOCK_SKEW_MS);
  }

  #[test]
  fn drafts_are_listed_by_their_last_edit_without_empty_or_cleared_ones() {
    let mut data = AccountData::default();
    let (first, second, third) = (id(1), id(2), id(3));
    let thread: ThreadId = id(5);
    data.set_draft(first, None, "older", 10);
    data.set_draft(second, Some(thread), "newer", 20);
    data.set_draft(third, None, "   \n ", 30);
    data.set_draft(first, None, "older", 40);
    let listed: Vec<(String, i64)> = data
      .drafts_by_edit()
      .into_iter()
      .map(|(draft, edited_at)| (draft.body, edited_at))
      .collect();
    assert_eq!(
      listed,
      [("newer".to_owned(), 20), ("older".to_owned(), 10)],
      "saving the same text is no edit"
    );
    data.set_draft(second, Some(thread), "", 50);
    assert_eq!(data.drafts_by_edit().len(), 1);
  }

  #[test]
  fn the_list_entry_shows_the_start_of_the_conversations_own_draft() {
    let mut data = AccountData::default();
    let conversation = id(1);
    assert_eq!(data.draft_preview(conversation), None);
    data.set_draft(conversation, Some(id(5)), "in a thread", 10);
    assert_eq!(
      data.draft_preview(conversation),
      None,
      "the thread lists mark that one"
    );
    data.set_draft(conversation, None, "  first\n\n second  ", 20);
    assert_eq!(data.draft_preview(conversation).as_deref(), Some("first second"));
    data.set_draft(conversation, None, &"x".repeat(200), 30);
    let preview = data.draft_preview(conversation).unwrap();
    assert_eq!(preview.chars().count(), DRAFT_PREVIEW_CHARS + 1);
    assert!(preview.ends_with('…'));
    data.set_draft(conversation, None, "   ", 40);
    assert_eq!(data.draft_preview(conversation), None);
  }

  #[test]
  fn a_draft_record_of_an_older_client_lists_with_its_stamp_as_the_edit_time() {
    let older =
      r#"{"drafts":{"1":{"value":{"conversation_id":"1","body":"written earlier"},"updated_at_ms":77}}}"#;
    let data = AccountData::from_bytes(older.as_bytes()).unwrap();
    assert_eq!(data.drafts_by_edit()[0].1, 77);
    let rewritten = AccountData::from_bytes(&data.to_bytes().unwrap()).unwrap();
    assert_eq!(rewritten, data, "the format did not change");
  }

  mod draft_files {
    use super::*;

    const BUDGET: u64 = 256 * 1024;

    #[test]
    fn the_drafts_files_stay_within_their_share_of_the_key_bag() {
      assert_eq!(draft_files_budget(None), 256 * 1024);
      assert_eq!(draft_files_budget(Some(64 * 1024)), 16 * 1024);
      let mut data = AccountData::default();
      let budget = draft_files_budget(Some(36 * 1024));
      for (index, name) in ["first", "second"].into_iter().enumerate() {
        let file = draft_file(id(1), index as i64, MAX_DRAFT_THUMBNAIL_BYTES);
        assert!(data.add_draft_file(name, file, 10, budget));
      }
      let thumbnails = data
        .live_draft_files()
        .filter(|(_, file)| file.attachment.maybe_thumbnail.is_some())
        .count();
      assert_eq!(thumbnails, 1, "the second one travels without its picture");
      assert!(data.draft_files_bytes(None) <= budget);
      assert!(
        !data.add_draft_file("none", draft_file(id(1), 3, 10), 10, 300),
        "no room at all"
      );
      assert!(data.shed_draft_thumbnails(20));
      assert!(
        data
          .live_draft_files()
          .all(|(_, file)| file.attachment.maybe_thumbnail.is_none())
      );
      assert!(!data.shed_draft_thumbnails(30), "nothing left to drop");
    }

    #[test]
    fn a_drafts_files_list_in_order_and_a_draft_of_files_only_is_a_draft() {
      let mut data = AccountData::default();
      let conversation = id(1);
      assert!(data.add_draft_file("b", draft_file(conversation, 20, 10), 100, BUDGET));
      assert!(data.add_draft_file("a", draft_file(conversation, 30, 10), 100, BUDGET));
      let order: Vec<&str> = data
        .draft_files(conversation, None)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
      assert_eq!(order, ["b", "a"], "by when they were attached");
      assert!(
        data.draft_files(conversation, Some(id(5))).is_empty(),
        "the thread's draft is another"
      );
      let listed = data.drafts_by_edit();
      assert_eq!(listed.len(), 1);
      assert_eq!(
        (listed[0].0.body.as_str(), listed[0].1),
        ("", 30),
        "edited with its newest file"
      );
    }

    #[test]
    fn the_drafts_carry_a_bounded_number_of_files_and_only_small_thumbnails() {
      let mut data = AccountData::default();
      for index in 0..MAX_DRAFT_FILES {
        assert!(data.add_draft_file(&index.to_string(), draft_file(id(1), 1, 10), 100, BUDGET));
      }
      assert!(!data.add_draft_file("one more", draft_file(id(1), 1, 10), 100, BUDGET));
      data.take_draft_file("0", 200);
      assert!(data.add_draft_file(
        "one more",
        draft_file(id(1), 1, MAX_DRAFT_THUMBNAIL_BYTES + 1),
        300,
        BUDGET
      ));
      let (_, added) = data
        .draft_files(id(1), None)
        .into_iter()
        .find(|(id, _)| *id == "one more")
        .unwrap();
      assert_eq!(added.attachment.maybe_thumbnail, None, "too large to travel");
    }

    #[test]
    fn a_file_taken_out_on_one_device_stays_out_after_merging() {
      let mut phone = AccountData::default();
      phone.add_draft_file("f", draft_file(id(1), 1, 10), 100, BUDGET);
      let mut laptop = phone.clone();
      assert!(phone.take_draft_file("f", 200).is_some());
      assert!(phone.take_draft_file("f", 210).is_none(), "taken once");
      laptop.merge(&phone, 300);
      assert!(laptop.draft_files(id(1), None).is_empty());
      assert!(
        !laptop.add_draft_file("f", draft_file(id(1), 1, 10), 400, BUDGET),
        "a late upload doesn't bring it back"
      );
    }

    #[test]
    fn account_data_without_drafts_files_keeps_its_format() {
      let data = AccountData::default();
      assert!(
        !String::from_utf8(data.to_bytes().unwrap())
          .unwrap()
          .contains("draft_files")
      );
    }

    fn draft_file(conversation: ConversationId, added_at_ms: i64, thumbnail_bytes: usize) -> DraftFile {
      DraftFile {
        conversation_id: conversation,
        maybe_thread_id: None,
        added_at_ms,
        attachment: AttachmentRef {
          attachment_id: id(77),
          key: Base64Bytes::new(vec![1; 32]),
          ciphertext_sha256: Base64Bytes::new(vec![2; 32]),
          file_name: "notes.txt".into(),
          media_type: "text/plain".into(),
          size_bytes: 4,
          maybe_thumbnail: Some(Base64Bytes::new(vec![3; thumbnail_bytes])),
          maybe_dimensions: None,
          maybe_duration_ms: None,
          maybe_waveform: None,
          maybe_motion: None,
        },
      }
    }
  }

  #[test]
  fn clearing_a_draft_and_old_tombstones() {
    let conversation = id(1);
    let thread: ThreadId = id(9);
    let mut data = AccountData::default();
    assert!(data.set_draft(conversation, Some(thread), "reply", 10));
    assert!(
      !data.set_draft(conversation, Some(thread), "reply", 11),
      "unchanged"
    );
    assert!(data.set_draft(conversation, Some(thread), "", 12));
    assert_eq!(data.draft(conversation, Some(thread)), None);
    assert_eq!(data.drafts.len(), 1, "kept as a tombstone");
    data.forget_tombstones(12 + TOMBSTONE_LIFETIME_MS);
    assert!(data.drafts.is_empty());
  }

  #[test]
  fn saved_searches_and_encoding() {
    let mut data = AccountData::default();
    data.save_search(5, "Mine", "from:@me", 1);
    data.save_search(6, "Files", "has:file", 2);
    data.delete_saved_search(5, 3);
    assert_eq!(
      data
        .saved_searches()
        .iter()
        .map(|(id, _)| *id)
        .collect::<Vec<_>>(),
      vec![6]
    );
    let decoded = AccountData::from_bytes(&data.to_bytes().unwrap()).unwrap();
    assert_eq!(decoded, data);
    assert_eq!(AccountData::from_bytes(&[]).unwrap(), AccountData::default());
  }

  fn id<T: Id>(raw: i64) -> T {
    T::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
