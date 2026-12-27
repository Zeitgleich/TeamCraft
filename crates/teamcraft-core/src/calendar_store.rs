//! The calendars on this device (docs/calendar.md §11): what the store keeps of each calendar and
//! its objects, the writes waiting for the server, and the reads the screens and shells make from
//! them (ranges with their layout, the editor's view, the next reminders). Everything here is a
//! local read or write; the sync and the outbox are `client::calendars`.
//!
//! - [`Table::Calendars`]: one [`StoredCalendar`] per calendar.
//! - [`Table::CalendarObjects`]: one [`StoredObject`] per object, keyed `calendar/event/occurrence`
//!   with the server's occurrence key (`-` for a series), holding the opened iCalendar text.
//! - [`Table::CalendarOutbox`]: one [`PendingWrite`] per object this device changed and the server
//!   didn't take yet, keyed like the object. The screens show the pending content.
//!
//! The store keeps entries from 13 months back to all future ([`KEPT_PAST_MS`]); an entry that
//! ended before that is kept as its revision floor only ([`StoredObject::is_pruned`]) and read
//! again from the server when the user goes there.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use teamcraft_client_api::calendar::entry::{CalendarEntry, EntryDetails, Reminder};
use teamcraft_client_api::calendar::expand::{ExpansionLimits, occurrences_between};
use teamcraft_client_api::calendar::ical::ParseLimits;
use teamcraft_client_api::calendar::layout::{DaySpan, MonthItem, layout_day, layout_month};
use teamcraft_client_api::calendar::mapping::CalendarObject;
use teamcraft_client_api::calendar::reminder_draft::{ReminderDraft, reminders_from_drafts};
use teamcraft_client_api::calendar::reminders::{ReminderQuery, ReminderSource, plan_reminders};
use teamcraft_client_api::calendar::settings::CalendarSettings;
use teamcraft_client_api::calendar::time::{CalendarTime, named};
use teamcraft_client_api::calendar::view::{
  AuthorMark, CalendarChangeNotice, CalendarRange, CalendarScope, CalendarSyncState, CalendarView,
  ConflictNotice, DayColumn, EntryDetailsView, EntryKindView, EntryRef, MonthChipView, OccurrenceView,
  ProtectionNoticeView, ProtectionView, RangeLayout, RangeQuery, ReadableByView, ReminderView,
  TimedPlacement, WeekRowView, WriteFailure, WriteState, draft_of, recurrence_key, show_as_view,
};
use teamcraft_proto::{
  Base64Bytes, CalendarDetails, CalendarEditRule, CalendarEntryKind, CalendarEventId, CalendarId,
  CalendarKind, CalendarOccurrenceKey, CalendarPayload, CalendarProtection, CalendarResponse, CalendarShare,
  CalendarSyncToken, ConversationId, DeviceId, EmailReminderContent, EmailReminderRegistration,
  MAX_EMAIL_REMINDER_OCCURRENCES, MailLanguage, ReminderChannel, UnixMillis, UserId,
};

use crate::account_data::{AccountData, CalendarReminderNote};
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// How far back the store keeps entries: 13 months (docs/calendar.md §11).
pub const KEPT_PAST_MS: i64 = 396 * DAY_MS;
/// The synced setting that holds [`CalendarSettings`] (e2ee.md §6.4).
pub const SETTINGS_KEY: &str = "calendar";
/// Most conflict notices kept for the screens; older ones are dropped.
const MAX_CONFLICT_NOTICES: usize = 50;
/// Where the conflict notices wait, in [`Table::SyncState`].
const NOTICES_KEY: &str = "calendar_notices";
/// Where [`CalendarChangeNotice`]s wait, in [`Table::SyncState`].
const CHANGE_NOTICES_KEY: &str = "calendar_change_notices";
/// Where the zone the apps last showed the calendar in is kept (free/busy, §6.3).
const VIEWER_ZONE_KEY: &str = "calendar_viewer_zone";
/// Where the app's language for e-mail reminders is kept.
const VIEWER_LANGUAGE_KEY: &str = "calendar_viewer_language";
/// Most change notices kept: the oldest go first.
const MAX_CHANGE_NOTICES: usize = 100;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const MINUTES_PER_DAY: u32 = 24 * 60;

/// A calendar as this device knows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCalendar {
  /// The server's record as last listed.
  pub server: CalendarResponse,
  /// Where this device's copy of the objects stands; `None` until it listed them once.
  #[serde(rename = "token", default, skip_serializing_if = "Option::is_none")]
  pub maybe_token: Option<CalendarSyncToken>,
  /// Every series this device wrote has its secret (`Client::is_series_secret_missing`).
  #[serde(default)]
  pub has_series_secrets: bool,
  /// The gateway (or a listing) said the objects changed since [`Self::maybe_token`].
  #[serde(default)]
  pub is_stale: bool,
  /// The last read of its objects failed.
  #[serde(default)]
  pub has_failed: bool,
  /// A personal calendar's highest verified protection switch this device saw (docs/calendar.md
  /// §5.1): never lowered, whatever the server lists later.
  #[serde(rename = "seen_switch", default, skip_serializing_if = "Option::is_none")]
  pub maybe_seen_switch: Option<SeenSwitch>,
  /// A team calendar's protection in its members group's context when the list was last read
  /// (the server's field only mirrors it): what the screens show. Uploads read the context itself.
  #[serde(rename = "group_protection", default, skip_serializing_if = "Option::is_none")]
  pub maybe_group_protection: Option<SeenSwitch>,
  /// The protection counter at which the user confirmed on this device that the calendar is
  /// readable by the server: plaintext goes up only after that.
  #[serde(
    rename = "confirmed_readable",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_confirmed_readable: Option<u64>,
  /// Per key (its order: the epoch of a team calendar, the position in a personal ring), the
  /// lowest `based_on_revision` of an object sealed under it: what [`Self::superseded_at`] reads.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub key_marks: BTreeMap<u64, u64>,
  /// Entries that ended before this are kept as floors only; `None`: [`KEPT_PAST_MS`] back.
  #[serde(rename = "kept_from_ms", default, skip_serializing_if = "Option::is_none")]
  pub maybe_kept_from_ms: Option<i64>,
  /// A personal calendar's sealed name and colour as this device opened them.
  #[serde(rename = "opened_details", default, skip_serializing_if = "Option::is_none")]
  pub maybe_opened_details: Option<OpenedDetails>,
  /// A team calendar's highest verified anchor version this device saw: a lower one is refused.
  #[serde(rename = "anchor_version", default, skip_serializing_if = "Option::is_none")]
  pub maybe_anchor_version: Option<u64>,
  /// Who edits an event, as the verified anchor says (team and whole-team calendars, D6).
  #[serde(default)]
  pub edit_rule: CalendarEditRule,
  /// Under [`CalendarEditRule::CreatorAndAdmins`]: who this device's user is and whether the
  /// verified roster makes them a workspace owner or admin, noted when the list is read, so the
  /// screens offer editing only where the members would take it (docs/calendar.md §4.2b).
  #[serde(rename = "editor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_editor: Option<CalendarEditor>,
  /// A team calendar whose members group this device isn't in yet ("waiting for access").
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_waiting_for_access: bool,
  /// While one sync reads changes after a token this device had (not a first or full listing):
  /// others' changes then make change notices (§8). Never stored.
  #[serde(skip)]
  pub is_reading_news: bool,
  /// The last protection change this device applied by itself, for the calendar's quiet line.
  #[serde(
    rename = "protection_notice",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_protection_notice: Option<ProtectionNoticeView>,
  /// While a team or whole-team calendar is readable: who made it so and when, from the group's
  /// context (docs/calendar.md §5.1).
  #[serde(rename = "readable_by", default, skip_serializing_if = "Option::is_none")]
  pub maybe_readable_by: Option<ReadableByView>,
  /// A personal calendar its owner shares (docs/calendar.md §5.4), the user's own or somebody
  /// else's. Once set it stays: such a calendar is always sealed in its group.
  #[serde(rename = "sharing", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sharing: Option<CalendarSharing>,
  /// This device keeps every entry, however old, and the deletions: it seals the calendar again
  /// (docs/calendar.md §5.4).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_complete_copy: bool,
}

/// A shared personal calendar's encryption group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarSharing {
  pub group: ConversationId,
  /// What the owner signed; absent until this device is in the group.
  #[serde(rename = "state", default, skip_serializing_if = "Option::is_none")]
  pub maybe_state: Option<SharingState>,
}

/// Who may do what with a shared personal calendar, from its group's verified context and never
/// from the server's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharingState {
  pub owner: UserId,
  /// What this device's user may do.
  pub right: SharingRight,
  /// Every entry from before the first share is sealed in the group.
  pub is_history_sealed: bool,
  #[serde(default)]
  pub shares: Vec<CalendarShare>,
  #[serde(default)]
  pub former_editors: Vec<FormerCalendarEditor>,
  /// People with access without a device in the group.
  #[serde(default)]
  pub absent: Vec<UserId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharingRight {
  Owner,
  Edit,
  Read,
  /// The owner's list doesn't name this user (any more).
  Nothing,
}

/// Somebody who lost the right to edit and whose last entries aren't all sealed again yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormerCalendarEditor {
  pub user: UserId,
  /// The first epoch without the right.
  pub until_epoch: u64,
}

/// This device's user as an editor of a calendar with an edit rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEditor {
  pub user: UserId,
  pub is_admin: bool,
}

/// A personal calendar's name and colour, opened from its sealed details.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenedDetails {
  pub name: String,
  #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
  pub maybe_color: Option<String>,
  /// The sealed details' version: a lower one is refused (a rolled-back rename).
  #[serde(default)]
  pub version: u64,
}

/// A verified protection switch of a personal calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenSwitch {
  pub counter: u64,
  pub is_readable: bool,
}

/// An object as this device opened it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredObject {
  pub calendar_id: CalendarId,
  pub event_id: CalendarEventId,
  #[serde(rename = "occurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_occurrence: Option<CalendarOccurrenceKey>,
  pub entry_kind: CalendarEntryKind,
  /// The server's revision.
  pub revision: u64,
  /// The highest `based_on_revision` this device accepted for the object (signed objects): an
  /// older one is a rollback (e2ee.md §4.15).
  #[serde(rename = "floor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_floor: Option<u64>,
  #[serde(default)]
  pub is_deleted: bool,
  /// Ended before the kept window: only the floor is kept.
  #[serde(default)]
  pub is_pruned: bool,
  /// The iCalendar text; absent for a tombstone or a pruned object.
  #[serde(rename = "ical", default, skip_serializing_if = "Option::is_none")]
  pub maybe_ical: Option<String>,
  /// A series' secret (encrypted calendars), to seal its edits and open its overrides.
  #[serde(rename = "series_secret", default, skip_serializing_if = "Option::is_none")]
  pub maybe_series_secret: Option<Base64Bytes>,
  /// The override's `RECURRENCE-ID` as [`recurrence_key`] writes it.
  #[serde(rename = "recurrence_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_recurrence_key: Option<String>,
  pub author: AuthorMark,
  pub writer_user_id: UserId,
  pub writer_device_id: DeviceId,
  /// This revision was first seen here only after its writer's device was removed or revoked
  /// (crypto review 2): judged again with the same answer.
  #[serde(default)]
  pub is_first_seen_after_removal: bool,
  /// A server object this device couldn't judge yet (its keys or its writer's key haven't
  /// arrived): tried again with every sync of the calendar.
  #[serde(rename = "parked", default, skip_serializing_if = "Option::is_none")]
  pub maybe_parked: Option<Box<teamcraft_proto::CalendarObjectResponse>>,
  /// The group's epoch it was sealed in; `None` for the owner's personal key and plaintext. Read
  /// for shared personal calendars only.
  #[serde(rename = "sealed_epoch", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sealed_epoch: Option<u64>,
  /// A later revision this device refused: a new write has to replace that one.
  #[serde(rename = "refused_revision", default, skip_serializing_if = "Option::is_none")]
  pub maybe_refused_revision: Option<u64>,
  /// The server holds nothing of it any more, not even the deletion.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_gone: bool,
}

/// A write this device made that the server didn't take yet (docs/calendar.md §11, "Offline
/// actions").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingWrite {
  pub calendar_id: CalendarId,
  pub event_id: CalendarEventId,
  #[serde(rename = "occurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_occurrence: Option<CalendarOccurrenceKey>,
  /// An override's `RECURRENCE-ID` key (to seal it and to show it).
  #[serde(rename = "recurrence_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_recurrence_key: Option<String>,
  /// The series' secret for a series this device creates (encrypted calendars): kept until the
  /// server took it, then with the object.
  #[serde(rename = "series_secret", default, skip_serializing_if = "Option::is_none")]
  pub maybe_series_secret: Option<Base64Bytes>,
  pub entry_kind: CalendarEntryKind,
  pub op: PendingOp,
  /// The revision this write is based on (0: a new object).
  pub base_revision: u64,
  /// What the user's change started from, to merge against when somebody else wrote meanwhile.
  #[serde(rename = "base_ical", default, skip_serializing_if = "Option::is_none")]
  pub maybe_base_ical: Option<String>,
  /// The request body as first sent for this base: sent again unchanged on a retry, so a retry
  /// after a lost answer is taken as the same write (the server answers it unchanged).
  #[serde(rename = "sent", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sent: Option<SentWrite>,
  pub state: PendingState,
  #[serde(default)]
  pub attempts: u32,
  /// Not tried again before this (device clock).
  #[serde(default)]
  pub next_attempt_ms: i64,
}

/// What a pending write does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PendingOp {
  Put { ical: String },
  Delete,
}

/// The body of a pending write as sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentWrite {
  pub base_revision: u64,
  /// The payload of a put, or the tombstone of a delete.
  #[serde(rename = "payload", default, skip_serializing_if = "Option::is_none")]
  pub maybe_payload: Option<CalendarPayload>,
}

/// Where a pending write stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PendingState {
  Waiting,
  /// Plaintext would go up, and this device's user hasn't confirmed the calendar is readable.
  NeedsConfirmation,
  Failed {
    reason: WriteFailure,
  },
}

/// Change notices waiting for the screens.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ChangeNotices {
  next_id: u64,
  notices: Vec<CalendarChangeNotice>,
}

/// A group of conflict notices waiting for the screens.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Notices {
  next_id: u64,
  notices: Vec<ConflictNotice>,
}

/// One event's objects as the reads assemble them.
struct EventObjects {
  calendar: CalendarId,
  event: CalendarEventId,
  maybe_series: Option<Shown>,
  overrides: Vec<Shown>,
}

/// An entry as shown: the stored or pending content with its state.
struct Shown {
  entry: CalendarEntry,
  write_state: WriteState,
  author: AuthorMark,
  maybe_writer: Option<UserId>,
}

impl StoredCalendar {
  pub fn new(server: CalendarResponse) -> Self {
    Self {
      server,
      maybe_token: None,
      has_series_secrets: false,
      is_stale: true,
      has_failed: false,
      maybe_seen_switch: None,
      maybe_group_protection: None,
      maybe_confirmed_readable: None,
      key_marks: BTreeMap::new(),
      maybe_kept_from_ms: None,
      maybe_opened_details: None,
      maybe_anchor_version: None,
      edit_rule: CalendarEditRule::Everyone,
      maybe_editor: None,
      is_waiting_for_access: false,
      is_reading_news: false,
      maybe_protection_notice: None,
      maybe_readable_by: None,
      maybe_sharing: None,
      is_complete_copy: false,
    }
  }

  /// Somebody else's personal calendar.
  pub fn is_shared_with_me(&self) -> bool {
    self.server.kind == CalendarKind::Personal && self.server.maybe_owner_user_id.is_some()
  }

  /// The user's own personal calendar.
  pub fn is_own_personal(&self) -> bool {
    self.server.kind == CalendarKind::Personal && self.server.maybe_owner_user_id.is_none()
  }

  /// The user's own default calendar (a calendar shared with them may be its owner's).
  pub fn is_own_default(&self) -> bool {
    self.is_own_personal() && self.server.is_default
  }

  /// A personal calendar that is shared, the user's own or somebody else's.
  pub fn is_shared_personal(&self) -> bool {
    self.maybe_sharing.is_some() || self.is_shared_with_me()
  }

  pub fn sharing_state(&self) -> Option<&SharingState> {
    self
      .maybe_sharing
      .as_ref()
      .and_then(|sharing| sharing.maybe_state.as_ref())
  }

  /// The group whose key seals the entries; `None` for a personal calendar that isn't shared.
  pub fn sealing_group(&self) -> Option<ConversationId> {
    if self.server.kind.is_group() {
      self.server.maybe_conversation_id
    } else {
      self.maybe_sharing.as_ref().map(|sharing| sharing.group)
    }
  }

  /// Whether the user keeps reminders of their own instead of those in the entry, which belong to
  /// somebody else (docs/calendar.md §8).
  pub fn has_own_reminders(&self) -> bool {
    self.server.kind.is_group() || self.is_shared_with_me()
  }

  /// Whether the user may write entries at all. On their own calendar also while this device waits
  /// for its group: the edit is queued.
  pub fn can_write(&self) -> bool {
    if self.server.is_archived {
      return false;
    }
    match self.sharing_state() {
      Some(state) => matches!(state.right, SharingRight::Owner | SharingRight::Edit),
      None => !self.is_shared_with_me(),
    }
  }

  /// Whether this device still takes objects that aren't sealed in the group of a shared calendar:
  /// only the owner's devices, until everything is sealed again.
  pub fn takes_unshared_objects(&self) -> bool {
    self
      .sharing_state()
      .is_some_and(|state| state.right == SharingRight::Owner && !state.is_history_sealed)
  }

  /// Whether this device's user may write a revision of an entry `maybe_creator` created: always
  /// unless the calendar's edit rule says "creator and admins" (docs/calendar.md §4.2b).
  pub fn may_edit(&self, maybe_creator: Option<UserId>) -> bool {
    match (&self.edit_rule, self.maybe_editor) {
      (CalendarEditRule::CreatorAndAdmins, Some(editor)) => {
        editor.is_admin || maybe_creator.is_none_or(|creator| creator == editor.user)
      },
      // Not judged yet: the members judge on read anyway.
      _ => true,
    }
  }

  /// The protection this device acts on: a personal calendar's verified switch, else the
  /// server's (team calendars: the caller reads the group context, which decides).
  pub fn is_readable(&self) -> bool {
    // A shared calendar is always encrypted, whatever the owner's protection record says.
    if self.is_shared_personal() {
      return false;
    }
    let maybe_held = match self.server.kind {
      CalendarKind::Personal => self.maybe_seen_switch,
      _ => self.maybe_group_protection,
    };
    match maybe_held {
      Some(held) => held.is_readable,
      None if self.server.kind == CalendarKind::Personal => false,
      None => self.server.protection == CalendarProtection::ServerReadable,
    }
  }

  /// Whether this device may upload plaintext: readable, and confirmed here (personal calendars).
  pub fn may_upload_plaintext(&self) -> bool {
    if !self.is_readable() {
      return false;
    }
    if self.server.kind != CalendarKind::Personal {
      return true;
    }
    let counter = self
      .maybe_seen_switch
      .map_or(self.server.protection_counter, |switch| switch.counter);
    self
      .maybe_confirmed_readable
      .is_some_and(|confirmed| confirmed >= counter)
  }

  /// The lowest `based_on_revision` sealed under a key after `order` (`KeyStanding`).
  pub fn superseded_at(&self, order: u64) -> Option<u64> {
    self
      .key_marks
      .range(order.saturating_add(1)..)
      .map(|(_, revision)| *revision)
      .min()
  }

  /// Notes an object sealed under the key `order` and based on `based_on`.
  pub fn note_key_mark(&mut self, order: u64, based_on: u64) {
    let mark = self.key_marks.entry(order).or_insert(based_on);
    *mark = (*mark).min(based_on);
  }

  /// Where the kept window starts at `now_ms`.
  pub fn kept_from_ms(&self, now_ms: i64) -> i64 {
    let default = now_ms.saturating_sub(KEPT_PAST_MS);
    self.maybe_kept_from_ms.map_or(default, |from| from.min(default))
  }

  /// The calendar's stored name: a team calendar's plain one; a personal calendar's, if opened
  /// (the default calendar's is empty: [`Self::shown_name`] fills in the account's).
  pub fn name(&self) -> String {
    match (&self.server.details, &self.maybe_opened_details) {
      // Nobody signed it: the owner's app never sends a shared calendar's name readable.
      (CalendarDetails::Plain { .. }, _) if self.is_shared_with_me() => String::new(),
      (CalendarDetails::Plain { name, .. }, _) => name.clone(),
      (CalendarDetails::Sealed(_), Some(opened)) => opened.name.clone(),
      _ => String::new(),
    }
  }

  /// The name the UIs show: the calendar's own, else (the default calendar's is empty on the
  /// server) the account's display name, empty while none is known (the UI shows its word then).
  pub fn shown_name(&self, account_name: &str) -> String {
    let name = self.name();
    if name.trim().is_empty() && self.is_own_default() {
      account_name.trim().to_owned()
    } else {
      name
    }
  }

  /// The calendar's colour: a team calendar's plain one, a personal calendar's opened one.
  pub fn color(&self) -> Option<String> {
    match (&self.server.details, &self.maybe_opened_details) {
      (CalendarDetails::Plain { maybe_color, .. }, _) => maybe_color.clone(),
      (CalendarDetails::Sealed(_), Some(opened)) => opened.maybe_color.clone(),
      _ => None,
    }
  }
}

impl StoredObject {
  /// The object's entries, as stored.
  pub fn entries(&self) -> Vec<CalendarEntry> {
    self.maybe_ical.as_deref().map(parse_entries).unwrap_or_default()
  }

  /// The revision a write of this device replaces: the server's latest, one this device refused
  /// included.
  pub fn write_base(&self) -> u64 {
    self
      .maybe_refused_revision
      .map_or(self.revision, |refused| refused.max(self.revision))
  }
}

impl PendingWrite {
  pub fn is_failed(&self) -> bool {
    matches!(self.state, PendingState::Failed { .. })
  }

  /// The write that seals the object again as it is (docs/calendar.md §5.4). Never in the outbox:
  /// what is left to seal shows in the stored objects.
  pub fn reseal_of(object: &StoredObject) -> Option<Self> {
    let op = match &object.maybe_ical {
      _ if object.is_deleted => PendingOp::Delete,
      Some(ical) => PendingOp::Put { ical: ical.clone() },
      None => return None,
    };
    Some(Self {
      calendar_id: object.calendar_id,
      event_id: object.event_id,
      maybe_occurrence: object.maybe_occurrence.clone(),
      maybe_recurrence_key: object.maybe_recurrence_key.clone(),
      maybe_series_secret: None,
      entry_kind: object.entry_kind.clone(),
      op,
      base_revision: object.write_base(),
      maybe_base_ical: object.maybe_ical.clone(),
      maybe_sent: None,
      state: PendingState::Waiting,
      attempts: 0,
      next_attempt_ms: 0,
    })
  }

  fn write_state(&self) -> WriteState {
    match self.state {
      PendingState::Waiting => WriteState::Pending,
      PendingState::NeedsConfirmation => WriteState::NeedsConfirmation,
      PendingState::Failed { reason } => WriteState::Failed { reason },
    }
  }
}

/// The key of an object or pending write.
pub fn object_key(
  calendar: CalendarId,
  event: CalendarEventId,
  maybe_occurrence: Option<&CalendarOccurrenceKey>,
) -> String {
  let occurrence = maybe_occurrence.map_or("-", CalendarOccurrenceKey::as_str);
  format!("{calendar}/{event}/{occurrence}")
}

fn calendar_prefix(calendar: CalendarId) -> String {
  format!("{calendar}/")
}

/// The account data key of this user's own reminders of an entry (docs/calendar.md §8).
pub fn reminder_choice_key(calendar: CalendarId, event: CalendarEventId) -> String {
  format!("choice/{calendar}/{event}")
}

/// The account data key of one occurrence's reminder handled on a device (§8.1).
pub fn reminder_handled_key(
  calendar: CalendarId,
  event: CalendarEventId,
  occurrence_starts_at_ms: i64,
) -> String {
  format!("handled/{calendar}/{event}/{occurrence_starts_at_ms}")
}

pub fn calendar(store: &impl LocalStore, id: CalendarId) -> Result<Option<StoredCalendar>, CoreError> {
  records::get_json(store, Table::Calendars, &id.to_string())
}

pub fn put_calendar(store: &impl LocalStore, calendar: &StoredCalendar) -> Result<(), CoreError> {
  records::put_json(store, Table::Calendars, &calendar.server.id.to_string(), calendar)
}

pub fn calendars(store: &impl LocalStore) -> Result<Vec<StoredCalendar>, CoreError> {
  Ok(
    records::list_json::<serde_json::Value>(store, Table::Calendars)?
      .into_iter()
      .filter_map(|value| serde_json::from_value(value).ok())
      .collect(),
  )
}

/// Forgets a calendar with its objects and pending writes (deleted, or the user left its space).
pub fn forget_calendar(store: &impl LocalStore, id: CalendarId) -> Result<(), CoreError> {
  for (key, _) in store.list_prefix(Table::CalendarObjects, &calendar_prefix(id))? {
    store.delete(Table::CalendarObjects, &key)?;
  }
  for (key, _) in store.list_prefix(Table::CalendarOutbox, &calendar_prefix(id))? {
    store.delete(Table::CalendarOutbox, &key)?;
  }
  store.delete(Table::Calendars, &id.to_string())?;
  Ok(())
}

pub fn object(store: &impl LocalStore, key: &str) -> Result<Option<StoredObject>, CoreError> {
  records::get_json(store, Table::CalendarObjects, key)
}

pub fn put_object(store: &impl LocalStore, object: &StoredObject) -> Result<(), CoreError> {
  let key = object_key(
    object.calendar_id,
    object.event_id,
    object.maybe_occurrence.as_ref(),
  );
  records::put_json(store, Table::CalendarObjects, &key, object)
}

pub fn objects(store: &impl LocalStore, calendar: CalendarId) -> Result<Vec<StoredObject>, CoreError> {
  Ok(
    records::list_json_with_prefix(store, Table::CalendarObjects, &calendar_prefix(calendar))?
      .into_iter()
      .map(|(_, object)| object)
      .collect(),
  )
}

pub fn pending(store: &impl LocalStore, key: &str) -> Result<Option<PendingWrite>, CoreError> {
  records::get_json(store, Table::CalendarOutbox, key)
}

pub fn put_pending(store: &impl LocalStore, write: &PendingWrite) -> Result<(), CoreError> {
  let key = object_key(write.calendar_id, write.event_id, write.maybe_occurrence.as_ref());
  records::put_json(store, Table::CalendarOutbox, &key, write)
}

pub fn drop_pending(store: &impl LocalStore, key: &str) -> Result<(), CoreError> {
  Ok(store.delete(Table::CalendarOutbox, key)?)
}

/// Every pending write, oldest key first.
pub fn pending_writes(store: &impl LocalStore) -> Result<Vec<(String, PendingWrite)>, CoreError> {
  records::list_json_with_prefix(store, Table::CalendarOutbox, "")
}

/// The meeting records the stored entries of every calendar are linked to (docs/calendar.md §6.1):
/// the calendar shows a listed meeting from the meeting list only while none of them is.
pub fn linked_meetings(store: &impl LocalStore) -> Result<BTreeSet<teamcraft_proto::MeetingId>, CoreError> {
  let mut linked = BTreeSet::new();
  for calendar in calendars(store)? {
    for event in event_objects(store, calendar.server.id)? {
      let entries = event.maybe_series.iter().chain(&event.overrides);
      linked.extend(entries.filter_map(|shown| shown.entry.maybe_meeting));
    }
  }
  Ok(linked)
}

/// The calendar screens and the reminders read again (`LiveMarks`).
pub fn note_changed(store: &impl LocalStore) -> Result<(), CoreError> {
  crate::read_state::update_marks(store, |marks| {
    marks.calendars += 1;
    marks.calendar_reminders += 1;
  })
}

/// Keeps a notice for the screens: somebody else changed `fields` while this device's change
/// waited.
pub fn note_conflict(store: &impl LocalStore, mut notice: ConflictNotice) -> Result<(), CoreError> {
  let mut notices: Notices = records::get_json(store, Table::SyncState, NOTICES_KEY)?.unwrap_or_default();
  notices.next_id += 1;
  notice.id = notices.next_id;
  notices.notices.push(notice);
  let excess = notices.notices.len().saturating_sub(MAX_CONFLICT_NOTICES);
  notices.notices.drain(..excess);
  records::put_json(store, Table::SyncState, NOTICES_KEY, &notices)
}

/// The notices not dismissed yet.
pub fn conflict_notices(store: &impl LocalStore) -> Result<Vec<ConflictNotice>, CoreError> {
  let notices: Notices = records::get_json(store, Table::SyncState, NOTICES_KEY)?.unwrap_or_default();
  Ok(notices.notices)
}

/// The user saw the notice: it goes.
pub fn dismiss_conflict(store: &impl LocalStore, id: u64) -> Result<(), CoreError> {
  let mut notices: Notices = records::get_json(store, Table::SyncState, NOTICES_KEY)?.unwrap_or_default();
  notices.notices.retain(|notice| notice.id != id);
  records::put_json(store, Table::SyncState, NOTICES_KEY, &notices)
}

/// Keeps a notice of somebody else's change to a team calendar the user asked to hear about.
pub fn note_change(store: &impl LocalStore, mut notice: CalendarChangeNotice) -> Result<(), CoreError> {
  let mut notices: ChangeNotices =
    records::get_json(store, Table::SyncState, CHANGE_NOTICES_KEY)?.unwrap_or_default();
  notices.next_id += 1;
  notice.id = notices.next_id;
  // One notice per entry: the newest change replaces an older one not seen yet.
  notices.notices.retain(|known| known.entry != notice.entry);
  notices.notices.push(notice);
  let excess = notices.notices.len().saturating_sub(MAX_CHANGE_NOTICES);
  notices.notices.drain(..excess);
  records::put_json(store, Table::SyncState, CHANGE_NOTICES_KEY, &notices)
}

/// The change notices not dismissed yet, oldest first.
pub fn change_notices(store: &impl LocalStore) -> Result<Vec<CalendarChangeNotice>, CoreError> {
  let notices: ChangeNotices =
    records::get_json(store, Table::SyncState, CHANGE_NOTICES_KEY)?.unwrap_or_default();
  Ok(notices.notices)
}

pub fn dismiss_change_notice(store: &impl LocalStore, id: u64) -> Result<(), CoreError> {
  let mut notices: ChangeNotices =
    records::get_json(store, Table::SyncState, CHANGE_NOTICES_KEY)?.unwrap_or_default();
  notices.notices.retain(|notice| notice.id != id);
  records::put_json(store, Table::SyncState, CHANGE_NOTICES_KEY, &notices)
}

/// The user's calendar settings (§10.4) from the account's synced settings; defaults when unset
/// or unreadable.
pub fn settings(data: &AccountData) -> CalendarSettings {
  data
    .settings
    .entries
    .get(SETTINGS_KEY)
    .and_then(|entry| serde_json::from_value(entry.value.clone()).ok())
    .unwrap_or_default()
}

/// The iCalendar text's entries; unreadable text has none.
pub fn parse_entries(text: &str) -> Vec<CalendarEntry> {
  match CalendarObject::parse(text, &ParseLimits::default()) {
    Ok(object) => object.entries,
    Err(error) => {
      tracing::debug!(%error, "a stored calendar object doesn't parse");
      Vec::new()
    },
  }
}

/// Whether an entry ended before `before_ms`: kept as a floor only. Series that repeat and tasks
/// that aren't done stay.
pub fn ended_before(entry: &CalendarEntry, before_ms: i64) -> bool {
  if entry.is_recurring() {
    return false;
  }
  let end = match &entry.details {
    EntryDetails::Event(event) => event.timing.end(),
    EntryDetails::Task(task) => match (&task.maybe_due, task.progress.is_done()) {
      (Some(due), true) => due.clone(),
      _ => return false,
    },
  };
  end
    .to_timestamp(&TimeZone::UTC)
    .is_some_and(|end| end.as_millisecond() < before_ms)
}

/// The viewer's zone from an IANA name; UTC when unknown.
pub fn viewer_zone(maybe_name: Option<&str>) -> TimeZone {
  maybe_name.and_then(named).unwrap_or(TimeZone::UTC)
}

/// The account's display name, empty while the user's own record isn't known yet.
pub fn account_name(store: &impl LocalStore, me: UserId) -> String {
  records::get_json::<teamcraft_proto::UserSummary>(store, Table::Users, &me.to_string())
    .ok()
    .flatten()
    .map(|summary| summary.display_name)
    .unwrap_or_default()
}

/// The calendars for the list of the calendar area.
pub fn calendar_views(store: &impl LocalStore, me: UserId) -> Result<Vec<CalendarView>, CoreError> {
  let account_name = account_name(store, me);
  let data = crate::client::stored_account_data(store)?;
  let settings = settings(&data);
  let writes = pending_writes(store)?;
  let mut views: Vec<CalendarView> = calendars(store)?
    .into_iter()
    .map(|calendar| {
      let id = calendar.server.id;
      let look = settings.calendars.get(&id);
      let (pending, failed) = writes.iter().filter(|(_, write)| write.calendar_id == id).fold(
        (0, 0),
        |(pending, failed), (_, write)| {
          if write.is_failed() {
            (pending, failed + 1)
          } else {
            (pending + 1, failed)
          }
        },
      );
      Ok(CalendarView {
        id,
        scope: match (&calendar.server.kind, calendar.server.maybe_space_id) {
          (CalendarKind::Workspace, _) => CalendarScope::Workspace,
          (_, Some(space_id)) => CalendarScope::Team { space_id },
          (_, None) => CalendarScope::Personal,
        },
        name: shown_name(store, &calendar, &account_name),
        maybe_color: look
          .and_then(|look| look.maybe_color.clone())
          .or_else(|| calendar.color()),
        protection: protection_view(&calendar),
        is_default: calendar.is_own_default(),
        is_archived: calendar.server.is_archived,
        is_hidden: look.is_some_and(|look| look.is_hidden),
        can_manage: calendar.is_own_personal()
          || (calendar.server.can_manage && !calendar.is_shared_with_me()),
        edit_rule: calendar.edit_rule.clone(),
        can_write: calendar.can_write(),
        sync: if calendar.has_failed {
          CalendarSyncState::Failed
        } else if calendar.is_stale || calendar.maybe_token.is_none() {
          CalendarSyncState::Stale
        } else {
          CalendarSyncState::Synced
        },
        pending_writes: pending,
        failed_writes: failed,
        is_waiting_for_access: calendar.is_waiting_for_access,
        maybe_protection_notice: calendar.maybe_protection_notice.clone(),
        maybe_readable_by: calendar.maybe_readable_by,
        maybe_sharing: crate::client::calendar_sharing_view(store, &calendar, &data)?,
      })
    })
    .collect::<Result<_, CoreError>>()?;
  // The default calendar first, then own personal ones, those shared with the user, then team and
  // whole-team calendars, each by name.
  views.sort_by_key(|view| {
    (
      !view.is_default,
      view.scope != CalendarScope::Personal,
      view.is_shared_with_me(),
      view.name.to_lowercase(),
      view.id,
    )
  });
  Ok(views)
}

/// The name shown for a calendar; for somebody else's default calendar, which has none of its own,
/// its owner's.
fn shown_name(store: &impl LocalStore, calendar: &StoredCalendar, account_name: &str) -> String {
  let name = calendar.shown_name(account_name);
  match calendar.server.maybe_owner_user_id {
    Some(owner) if name.trim().is_empty() => self::account_name(store, owner),
    _ => name,
  }
}

fn protection_view(calendar: &StoredCalendar) -> ProtectionView {
  if !calendar.is_readable() {
    ProtectionView::Encrypted
  } else if calendar.may_upload_plaintext() {
    ProtectionView::ServerReadable
  } else {
    ProtectionView::ServerReadableUnconfirmed
  }
}

/// A range of the calendars, expanded and laid out (docs/calendar.md §10.1). Reads the store only.
pub fn range(store: &impl LocalStore, query: &RangeQuery, now_ms: i64) -> Result<CalendarRange, CoreError> {
  let viewer = viewer_zone(query.maybe_zone.as_deref());
  let (Ok(from), Ok(to)) = (
    Timestamp::from_millisecond(query.from_ms),
    Timestamp::from_millisecond(query.to_ms),
  ) else {
    return Ok(CalendarRange::default());
  };
  let data = crate::client::stored_account_data(store)?;
  let settings = settings(&data);
  let mut result = CalendarRange::default();
  let limits = ExpansionLimits::default();
  for calendar in shown_calendars(store, &settings, &query.calendars)? {
    if query.from_ms < calendar.kept_from_ms(now_ms) {
      result.is_loading_older = true;
    }
    let color = settings
      .calendars
      .get(&calendar.server.id)
      .and_then(|look| look.maybe_color.clone())
      .or_else(|| calendar.color());
    for event in event_objects(store, calendar.server.id)? {
      let Some(series) = &event.maybe_series else {
        continue;
      };
      let overrides: Vec<CalendarEntry> = event.overrides.iter().map(|shown| shown.entry.clone()).collect();
      let expanded = occurrences_between(&series.entry, &overrides, from, to, &viewer, &limits);
      result.is_truncated |= expanded.is_truncated;
      for occurrence in expanded.occurrences {
        let shown = occurrence
          .maybe_override
          .and_then(|index| event.overrides.get(index))
          .unwrap_or(series);
        result.occurrences.push(occurrence_view(
          &event,
          shown,
          occurrence.maybe_recurrence_id.as_ref(),
          occurrence.maybe_override.is_some(),
          (occurrence.starts_at, occurrence.ends_at),
          (&occurrence.start, &occurrence.end),
          series.entry.is_recurring(),
          color.as_ref(),
        ));
      }
    }
  }
  lay_out(&mut result, query);
  Ok(result)
}

/// Sorts the range's occurrences and lays them out for the query's view (again, after entries from
/// elsewhere were added: the meetings without an entry, docs/calendar.md §6.1).
pub fn lay_out(result: &mut CalendarRange, query: &RangeQuery) {
  let viewer = viewer_zone(query.maybe_zone.as_deref());
  let (Ok(from), Ok(to)) = (
    Timestamp::from_millisecond(query.from_ms),
    Timestamp::from_millisecond(query.to_ms),
  ) else {
    return;
  };
  result.occurrences.sort_by_key(|occurrence| {
    (
      occurrence.starts_at_ms,
      occurrence.ends_at_ms,
      occurrence.title.clone(),
    )
  });
  match query.layout {
    RangeLayout::Agenda => {},
    RangeLayout::Days => result.days = day_columns(&result.occurrences, from, to, &viewer),
    RangeLayout::Month { max_lanes } => {
      result.weeks = month_rows(&result.occurrences, from, to, &viewer, max_lanes);
    },
  }
}

/// The tasks of the shown calendars (the Tasks panel, docs/calendar.md §4.3): every task series
/// with its due time; the panel groups them.
pub fn tasks(store: &impl LocalStore) -> Result<Vec<OccurrenceView>, CoreError> {
  let data = crate::client::stored_account_data(store)?;
  let settings = settings(&data);
  let mut tasks = Vec::new();
  for calendar in shown_calendars(store, &settings, &[])? {
    let color = calendar.color();
    for event in event_objects(store, calendar.server.id)? {
      let Some(series) = &event.maybe_series else {
        continue;
      };
      let EntryDetails::Task(task) = &series.entry.details else {
        continue;
      };
      let due = task.maybe_due.clone();
      let instant = due
        .as_ref()
        .and_then(|due| due.to_timestamp(&TimeZone::UTC))
        .unwrap_or(Timestamp::UNIX_EPOCH);
      let maybe_due_text = due.as_ref().map(CalendarTime::date);
      let mut view = occurrence_view(
        &event,
        series,
        None,
        false,
        (instant, instant),
        (
          &due
            .clone()
            .unwrap_or(CalendarTime::Date(Date::constant(1970, 1, 1))),
          &due.unwrap_or(CalendarTime::Date(Date::constant(1970, 1, 1))),
        ),
        series.entry.is_recurring(),
        color.as_ref(),
      );
      if maybe_due_text.is_none() {
        view.first_day.clear();
        view.last_day.clear();
        view.starts_at_ms = 0;
        view.ends_at_ms = 0;
      }
      tasks.push(view);
    }
  }
  tasks.sort_by_key(|task| {
    (
      task.is_done,
      task.starts_at_ms == 0,
      task.starts_at_ms,
      task.title.clone(),
    )
  });
  Ok(tasks)
}

/// The editor's view of an entry: the series, or the occurrence the reference names (its override,
/// or the series' values at that occurrence).
pub fn entry_details(
  store: &impl LocalStore,
  entry: &EntryRef,
) -> Result<Option<EntryDetailsView>, CoreError> {
  let Some(calendar) = calendar(store, entry.calendar_id)? else {
    return Ok(None);
  };
  let Some(event) = event_objects(store, entry.calendar_id)?
    .into_iter()
    .find(|event| event.event == entry.event_id)
  else {
    return Ok(None);
  };
  let maybe_override = entry.maybe_recurrence_key.as_ref().and_then(|key| {
    event.overrides.iter().find(|shown| {
      shown
        .entry
        .maybe_recurrence_id
        .as_ref()
        .and_then(recurrence_key)
        .as_ref()
        == Some(key)
    })
  });
  let Some(shown) = maybe_override.or(event.maybe_series.as_ref()) else {
    return Ok(None);
  };
  // An occurrence without an override shows its own start and end, with the series' fields.
  let draft = match (&entry.maybe_recurrence_key, maybe_override) {
    (Some(key), None) => {
      teamcraft_client_api::calendar::split::entry_at_occurrence(&shown.entry, key, &TimeZone::UTC)
        .map_or_else(|| draft_of(&shown.entry), |at| draft_of(&at))
    },
    _ => draft_of(&shown.entry),
  };
  // On a team calendar the editor shows the user's own reminders (§8), when they chose any.
  let mut draft = draft;
  if calendar.has_own_reminders() {
    let data = crate::client::stored_account_data(store)?;
    match own_choice(&data, entry.calendar_id, entry.event_id) {
      Some(rows) => draft.reminders = rows,
      // The entry's are its owner's.
      None if calendar.is_shared_with_me() => draft.reminders.clear(),
      None => {},
    }
  }
  Ok(Some(EntryDetailsView {
    entry: entry.clone(),
    draft,
    is_recurring: event
      .maybe_series
      .as_ref()
      .is_some_and(|series| series.entry.is_recurring()),
    write_state: shown.write_state.clone(),
    author: shown.author,
    maybe_writer: shown.maybe_writer,
    can_edit: calendar.can_write()
      && calendar.may_edit(
        event
          .maybe_series
          .as_ref()
          .map_or(&shown.entry, |series| &series.entry)
          .maybe_created_by(),
      ),
  }))
}

/// The series entry and its overrides of one event as shown (pending content included).
pub fn event_entries(
  store: &impl LocalStore,
  calendar: CalendarId,
  event: CalendarEventId,
) -> Result<(Option<CalendarEntry>, Vec<CalendarEntry>), CoreError> {
  let Some(objects) = event_objects(store, calendar)?
    .into_iter()
    .find(|candidate| candidate.event == event)
  else {
    return Ok((None, Vec::new()));
  };
  Ok((
    objects.maybe_series.map(|shown| shown.entry),
    objects.overrides.into_iter().map(|shown| shown.entry).collect(),
  ))
}

/// Every event of a calendar as shown (pending content included), as series with their overrides,
/// for free/busy (docs/calendar.md §6.3). Overrides whose series this device doesn't hold are left
/// out.
pub fn shown_events(
  store: &impl LocalStore,
  calendar: CalendarId,
) -> Result<Vec<(CalendarEntry, Vec<CalendarEntry>)>, CoreError> {
  Ok(
    event_objects(store, calendar)?
      .into_iter()
      .filter_map(|objects| {
        let series = objects.maybe_series?.entry;
        Some((
          series,
          objects.overrides.into_iter().map(|shown| shown.entry).collect(),
        ))
      })
      .collect(),
  )
}

/// The zone the apps last showed the calendar in (an IANA name), for reading whole days and
/// floating times when publishing free/busy (§6.3); `UTC` before any.
pub fn viewer_zone_name(store: &impl LocalStore) -> Result<String, CoreError> {
  let maybe_zone: Option<String> = records::get_json(store, Table::SyncState, VIEWER_ZONE_KEY)?;
  Ok(maybe_zone.unwrap_or_else(|| "UTC".to_owned()))
}

/// Keeps the zone the apps show the calendar in; written only when it changed.
pub fn note_viewer_zone(store: &impl LocalStore, zone: &str) -> Result<(), CoreError> {
  if !is_new_viewer_zone(store, zone)? {
    return Ok(());
  }
  records::put_json(store, Table::SyncState, VIEWER_ZONE_KEY, &zone.to_owned())
}

/// Whether [`note_viewer_zone`] would write `zone`: a known zone other than the one kept. Reads
/// only, for the read threads, which queue the write (issue #2643).
pub fn is_new_viewer_zone(store: &impl LocalStore, zone: &str) -> Result<bool, CoreError> {
  let is_known = zone == "UTC" || teamcraft_client_api::calendar::time::named(zone).is_some();
  Ok(is_known && viewer_zone_name(store)? != zone)
}

/// The next reminders to hand to the OS (docs/calendar.md §8, §8.1), soonest first: entries of the
/// calendars not hidden, with this user's own choices for team entries, without what was
/// dismissed on any of the user's devices and with snoozed ones moved.
pub fn next_reminders(
  store: &impl LocalStore,
  me: UserId,
  now_ms: i64,
  maybe_missed_since_ms: Option<i64>,
  maybe_zone: Option<&str>,
  max: usize,
) -> Result<Vec<ReminderView>, CoreError> {
  let viewer = viewer_zone(maybe_zone);
  let Ok(now) = Timestamp::from_millisecond(now_ms) else {
    return Ok(Vec::new());
  };
  let data = crate::client::stored_account_data(store)?;
  let held = held_reminder_entries(store, &data, &account_name(store, me))?;
  let sources: Vec<ReminderSource<'_>> = held
    .iter()
    .map(
      |(calendar_id, _, series, overrides, has_server_push)| ReminderSource {
        calendar_id: *calendar_id,
        series,
        overrides,
        has_server_push: *has_server_push,
        are_reminders_on: true,
      },
    )
    .collect();
  let mut query = ReminderQuery::new(now);
  query.max_reminders = max.saturating_mul(2).max(max);
  query.maybe_missed_since = maybe_missed_since_ms.and_then(|since| Timestamp::from_millisecond(since).ok());
  let planned = plan_reminders(&sources, &query, &viewer);
  let mut views = Vec::new();
  for reminder in planned {
    let Some(event) = reminder.uid.event_id() else {
      continue;
    };
    let starts_ms = reminder.occurrence_starts_at.as_millisecond();
    let mut fire_at_ms = reminder.fire_at.as_millisecond();
    match handled(&data, reminder.calendar_id, event, starts_ms) {
      Some(CalendarReminderNote::Dismissed) => continue,
      Some(CalendarReminderNote::Snoozed { until_ms }) => fire_at_ms = until_ms,
      _ => {},
    }
    let Some((_, calendar_name, series, overrides, _)) = held
      .iter()
      .find(|(calendar, _, series, _, _)| *calendar == reminder.calendar_id && series.uid == reminder.uid)
    else {
      continue;
    };
    let entry = reminder
      .maybe_recurrence_id
      .as_ref()
      .and_then(|recurrence| {
        overrides
          .iter()
          .find(|candidate| candidate.maybe_recurrence_id.as_ref() == Some(recurrence))
      })
      .unwrap_or(series);
    let maybe_recurrence_key = reminder.maybe_recurrence_id.as_ref().and_then(recurrence_key);
    let duration = entry_length(entry);
    views.push(ReminderView {
      id: format!(
        "{}/{event}/{starts_ms}/{}",
        reminder.calendar_id, reminder.reminder_index
      ),
      entry: EntryRef {
        calendar_id: reminder.calendar_id,
        event_id: event,
        maybe_recurrence_key,
      },
      kind: if entry.is_task() {
        EntryKindView::Task
      } else {
        EntryKindView::Event
      },
      fire_at_ms,
      occurrence_starts_at_ms: starts_ms,
      occurrence_ends_at_ms: starts_ms.saturating_add(duration.as_millis().try_into().unwrap_or(0)),
      is_missed: fire_at_ms < now_ms,
      title: entry.title.clone(),
      maybe_location: entry.maybe_location.clone(),
      calendar_name: calendar_name.clone(),
      is_all_day: matches!(&entry.details, EntryDetails::Event(event) if event.timing.is_all_day()),
      maybe_meeting: entry.maybe_meeting,
      maybe_organizer: organizer(entry),
      assignees: match &entry.details {
        EntryDetails::Task(task) => task.assignees.clone(),
        EntryDetails::Event(_) => Vec::new(),
      },
    });
  }
  views.sort_by_key(|view| (view.fire_at_ms, view.id.clone()));
  views.truncate(max);
  Ok(views)
}

/// An entry whose reminders are planned: calendar, calendar name, series, overrides, and whether
/// a meeting's server push reminds of it.
type HeldEntry = (CalendarId, String, CalendarEntry, Vec<CalendarEntry>, bool);

/// The entries of the calendars not hidden, with this user's own reminders on team entries.
fn held_reminder_entries(
  store: &impl LocalStore,
  data: &AccountData,
  account_name: &str,
) -> Result<Vec<HeldEntry>, CoreError> {
  let settings = settings(data);
  let mut held = Vec::new();
  for calendar in shown_calendars(store, &settings, &[])? {
    for event in event_objects(store, calendar.server.id)? {
      let Some(series) = event.maybe_series else {
        continue;
      };
      let mut series_entry = series.entry;
      let mut overrides: Vec<CalendarEntry> = event.overrides.into_iter().map(|shown| shown.entry).collect();
      let maybe_own_rows = match own_choice(data, calendar.server.id, event.event) {
        _ if !calendar.has_own_reminders() => None,
        None if calendar.is_shared_with_me() => Some(Vec::new()),
        maybe_rows => maybe_rows,
      };
      if let Some(rows) = maybe_own_rows {
        series_entry.reminders = choice_reminders(&series_entry, &rows);
        for entry in &mut overrides {
          entry.reminders = choice_reminders(entry, &rows);
        }
      }
      let has_server_push = series_entry.maybe_meeting.is_some();
      held.push((
        calendar.server.id,
        shown_name(store, &calendar, account_name),
        series_entry,
        overrides,
        has_server_push,
      ));
    }
  }
  Ok(held)
}

/// The e-mail reminders to register with the server (docs/calendar.md §8.2), per entry: the next
/// [`MAX_EMAIL_REMINDER_OCCURRENCES`] occurrences within `horizon` from `now_ms`, with what the
/// mail says. Times are shown in the viewer's zone, the texts in `language`.
pub fn email_registrations(
  store: &impl LocalStore,
  now_ms: i64,
  horizon: SignedDuration,
) -> Result<BTreeMap<(CalendarId, CalendarEventId), Vec<EmailReminderRegistration>>, CoreError> {
  let Ok(now) = Timestamp::from_millisecond(now_ms) else {
    return Ok(BTreeMap::new());
  };
  let zone_name = viewer_zone_name(store)?;
  let viewer = viewer_zone(Some(&zone_name));
  let language = viewer_language(store)?;
  let data = crate::client::stored_account_data(store)?;
  // The registrations carry no calendar name.
  let held = held_reminder_entries(store, &data, "")?;
  let join_urls = crate::client::meeting_join_urls(store)?;
  // A meeting's server push is an app notification; its e-mail reminders still go.
  let sources: Vec<ReminderSource<'_>> = held
    .iter()
    .map(|(calendar_id, _, series, overrides, _)| ReminderSource {
      calendar_id: *calendar_id,
      series,
      overrides,
      has_server_push: false,
      are_reminders_on: true,
    })
    .collect();
  let mut query = ReminderQuery::new(now);
  query.channel = ReminderChannel::Email;
  query.horizon = horizon;
  query.max_reminders = usize::MAX;
  let mut wanted: BTreeMap<(CalendarId, CalendarEventId), Vec<EmailReminderRegistration>> = BTreeMap::new();
  let mut occurrences: BTreeMap<(CalendarId, CalendarEventId), BTreeSet<i64>> = BTreeMap::new();
  for reminder in plan_reminders(&sources, &query, &viewer) {
    let Some(event) = reminder.uid.event_id() else {
      continue;
    };
    let starts_ms = reminder.occurrence_starts_at.as_millisecond();
    let seen = occurrences.entry((reminder.calendar_id, event)).or_default();
    if !seen.contains(&starts_ms) {
      if seen.len() >= MAX_EMAIL_REMINDER_OCCURRENCES as usize {
        continue;
      }
      seen.insert(starts_ms);
    }
    let Some((_, calendar_name, series, overrides, _)) = held
      .iter()
      .find(|(calendar, _, series, _, _)| *calendar == reminder.calendar_id && series.uid == reminder.uid)
    else {
      continue;
    };
    let entry = reminder
      .maybe_recurrence_id
      .as_ref()
      .and_then(|recurrence| {
        overrides
          .iter()
          .find(|candidate| candidate.maybe_recurrence_id.as_ref() == Some(recurrence))
      })
      .unwrap_or(series);
    let ends_ms = starts_ms.saturating_add(entry_length(entry).as_millis().try_into().unwrap_or(0));
    wanted
      .entry((reminder.calendar_id, event))
      .or_default()
      .push(EmailReminderRegistration {
        key: format!("{starts_ms}:{}", reminder.reminder_index),
        fire_at: UnixMillis(reminder.fire_at.as_millisecond()),
        content: EmailReminderContent {
          title: entry.title.clone(),
          starts_at: UnixMillis(starts_ms),
          ends_at: UnixMillis(ends_ms.max(starts_ms)),
          is_all_day: matches!(&entry.details, EntryDetails::Event(event) if event.timing.is_all_day()),
          time_zone: zone_name.clone(),
          maybe_location: entry.maybe_location.clone(),
          calendar_name: calendar_name.clone(),
          maybe_join_url: entry
            .maybe_meeting
            .and_then(|meeting| join_urls.get(&meeting).cloned()),
          language: language.clone(),
        },
      });
  }
  Ok(wanted)
}

/// The app language the user last used the calendar in (`en`, `de`), for e-mail reminders.
pub fn viewer_language(store: &impl LocalStore) -> Result<MailLanguage, CoreError> {
  let maybe_language: Option<String> = records::get_json(store, Table::SyncState, VIEWER_LANGUAGE_KEY)?;
  Ok(maybe_language.map_or_else(MailLanguage::default, MailLanguage::from))
}

/// Keeps the app's language (the first part of a tag like `de-DE`); written only when it changed.
pub fn note_viewer_language(store: &impl LocalStore, language: &str) -> Result<(), CoreError> {
  if !is_new_viewer_language(store, language)? {
    return Ok(());
  }
  records::put_json(
    store,
    Table::SyncState,
    VIEWER_LANGUAGE_KEY,
    &MailLanguage::from_tag(language).as_str().to_owned(),
  )
}

/// Whether [`note_viewer_language`] would write `language`: a known language other than the one
/// kept. Reads only, for the read threads, which queue the write (issue #2643).
pub fn is_new_viewer_language(store: &impl LocalStore, language: &str) -> Result<bool, CoreError> {
  let known = MailLanguage::from_tag(language);
  Ok(!matches!(known, MailLanguage::Unknown(_)) && viewer_language(store)? != known)
}

/// The user's own reminder rows of a team entry, if they chose any.
pub(crate) fn own_choice(
  data: &AccountData,
  calendar: CalendarId,
  event: CalendarEventId,
) -> Option<Vec<ReminderDraft>> {
  match data.calendar_reminders.get(&reminder_choice_key(calendar, event)) {
    Some(stamped) if !stamped.is_removed => match stamped.value.note() {
      CalendarReminderNote::Choice { rows: Some(rows), .. } => serde_json::from_value(rows).ok(),
      CalendarReminderNote::Choice { minutes, rows: None } => Some(
        minutes
          .into_iter()
          .map(ReminderDraft::app_before_minutes)
          .collect(),
      ),
      _ => None,
    },
    _ => None,
  }
}

fn handled(
  data: &AccountData,
  calendar: CalendarId,
  event: CalendarEventId,
  starts_ms: i64,
) -> Option<CalendarReminderNote> {
  data
    .calendar_reminders
    .get(&reminder_handled_key(calendar, event, starts_ms))
    .filter(|stamped| !stamped.is_removed)
    .map(|stamped| stamped.value.note())
}

/// The entry's reminders with the user's own `rows` in place of the shared ones.
pub(crate) fn choice_reminders(entry: &CalendarEntry, rows: &[ReminderDraft]) -> Vec<Reminder> {
  let mut bare = entry.clone();
  bare.reminders.clear();
  reminders_from_drafts(&bare, rows)
}

/// The `CN` (or address) of the entry's organizer, kept as an extra property.
fn organizer(entry: &CalendarEntry) -> Option<String> {
  let property = entry
    .extra_properties
    .iter()
    .find(|property| property.name == "ORGANIZER")?;
  property
    .parameter("CN")
    .map(str::to_owned)
    .or_else(|| Some(property.value.trim_start_matches("mailto:").to_owned()))
}

fn entry_length(entry: &CalendarEntry) -> SignedDuration {
  match &entry.details {
    EntryDetails::Event(event) => {
      let start = event.timing.start().to_timestamp(&TimeZone::UTC);
      let end = event.timing.end().to_timestamp(&TimeZone::UTC);
      match (start, end) {
        (Some(start), Some(end)) => end.duration_since(start),
        _ => SignedDuration::ZERO,
      }
    },
    EntryDetails::Task(_) => SignedDuration::ZERO,
  }
}

/// The calendars a read shows: `only` if named, else every one not hidden.
fn shown_calendars(
  store: &impl LocalStore,
  settings: &CalendarSettings,
  only: &[CalendarId],
) -> Result<Vec<StoredCalendar>, CoreError> {
  let only: BTreeSet<CalendarId> = only.iter().copied().collect();
  Ok(
    calendars(store)?
      .into_iter()
      .filter(|calendar| {
        if only.is_empty() {
          !settings.is_calendar_hidden(calendar.server.id)
        } else {
          only.contains(&calendar.server.id)
        }
      })
      .collect(),
  )
}

/// A calendar's objects grouped by event, with the pending writes laid over them.
fn event_objects(store: &impl LocalStore, calendar: CalendarId) -> Result<Vec<EventObjects>, CoreError> {
  let mut events: BTreeMap<CalendarEventId, EventObjects> = BTreeMap::new();
  let pending: BTreeMap<String, PendingWrite> =
    records::list_json_with_prefix(store, Table::CalendarOutbox, &calendar_prefix(calendar))?
      .into_iter()
      .collect();
  let mut seen = BTreeSet::new();
  for object in objects(store, calendar)? {
    let key = object_key(
      object.calendar_id,
      object.event_id,
      object.maybe_occurrence.as_ref(),
    );
    seen.insert(key.clone());
    let maybe_pending = pending.get(&key);
    let (text, write_state) = match maybe_pending {
      Some(write) => match (&write.op, write.is_failed()) {
        (PendingOp::Put { ical }, _) => (Some(ical.clone()), write.write_state()),
        // A failed deletion shows the entry with its failure; a waiting one hides it.
        (PendingOp::Delete, true) => (object.maybe_ical.clone(), write.write_state()),
        (PendingOp::Delete, false) => (None, write.write_state()),
      },
      None if object.is_deleted || object.is_pruned => (None, WriteState::Synced),
      None => (object.maybe_ical.clone(), WriteState::Synced),
    };
    let Some(text) = text else {
      continue;
    };
    let author = if maybe_pending.is_some() {
      AuthorMark::Verified
    } else {
      object.author
    };
    add_shown(
      &mut events,
      calendar,
      object.event_id,
      object.maybe_occurrence.is_some(),
      &text,
      write_state,
      author,
      Some(object.writer_user_id),
    );
  }
  for (key, write) in pending {
    if seen.contains(&key) {
      continue;
    }
    if let PendingOp::Put { ical } = &write.op {
      add_shown(
        &mut events,
        calendar,
        write.event_id,
        write.maybe_occurrence.is_some(),
        ical,
        write.write_state(),
        AuthorMark::Verified,
        None,
      );
    }
  }
  Ok(events.into_values().collect())
}

#[allow(clippy::too_many_arguments)]
fn add_shown(
  events: &mut BTreeMap<CalendarEventId, EventObjects>,
  calendar: CalendarId,
  event: CalendarEventId,
  is_override: bool,
  text: &str,
  write_state: WriteState,
  author: AuthorMark,
  maybe_writer: Option<UserId>,
) {
  let slot = events.entry(event).or_insert_with(|| EventObjects {
    calendar,
    event,
    maybe_series: None,
    overrides: Vec::new(),
  });
  for entry in parse_entries(text) {
    let shown = Shown {
      entry,
      write_state: write_state.clone(),
      author,
      maybe_writer,
    };
    if is_override || shown.entry.maybe_recurrence_id.is_some() {
      slot.overrides.push(shown);
    } else {
      slot.maybe_series = Some(shown);
    }
  }
}

#[allow(clippy::too_many_arguments)]
fn occurrence_view(
  event: &EventObjects,
  shown: &Shown,
  maybe_recurrence_id: Option<&CalendarTime>,
  is_changed_occurrence: bool,
  (starts_at, ends_at): (Timestamp, Timestamp),
  (start, end): (&CalendarTime, &CalendarTime),
  is_recurring: bool,
  maybe_calendar_color: Option<&String>,
) -> OccurrenceView {
  let entry = &shown.entry;
  let is_all_day = start.is_date();
  let (first_day, last_day) = if is_all_day {
    let first = start.date();
    let last = end.date().yesterday().unwrap_or(first).max(first);
    (first.to_string(), last.to_string())
  } else {
    (String::new(), String::new())
  };
  let (kind, is_done, show_as) = match &entry.details {
    EntryDetails::Event(details) => (EntryKindView::Event, false, show_as_view(details.show_as)),
    EntryDetails::Task(task) => (
      EntryKindView::Task,
      task.progress.is_done(),
      teamcraft_client_api::calendar::view::ShowAsView::Free,
    ),
  };
  OccurrenceView {
    entry: EntryRef {
      calendar_id: event.calendar,
      event_id: event.event,
      maybe_recurrence_key: maybe_recurrence_id.and_then(recurrence_key),
    },
    kind,
    title: entry.title.clone(),
    maybe_location: entry.maybe_location.clone(),
    maybe_color: entry
      .maybe_color
      .clone()
      .or_else(|| maybe_calendar_color.cloned()),
    starts_at_ms: starts_at.as_millisecond(),
    ends_at_ms: ends_at.as_millisecond(),
    is_all_day,
    first_day,
    last_day,
    is_recurring,
    is_changed_occurrence,
    is_cancelled: entry.is_cancelled(),
    is_done,
    show_as,
    has_meeting: entry.maybe_meeting.is_some(),
    maybe_meeting_id: entry.maybe_meeting,
    maybe_invitation: None,
    write_state: shown.write_state.clone(),
    author: shown.author,
  }
}

/// One column per day of the range in the viewer's zone, with its all-day items and the timed
/// ones placed side by side.
fn day_columns(
  occurrences: &[OccurrenceView],
  from: Timestamp,
  to: Timestamp,
  viewer: &TimeZone,
) -> Vec<DayColumn> {
  let first = viewer.to_datetime(from).date();
  let last = viewer
    .to_datetime(to.checked_sub(SignedDuration::from_millis(1)).unwrap_or(to))
    .date();
  let mut columns = Vec::new();
  let mut day = first;
  while day <= last && columns.len() < 62 {
    let Some(day_start) = CalendarTime::Date(day).to_timestamp(viewer) else {
      break;
    };
    let Ok(next) = day.tomorrow() else {
      break;
    };
    let Some(day_end) = CalendarTime::Date(next).to_timestamp(viewer) else {
      break;
    };
    let (start_ms, end_ms) = (day_start.as_millisecond(), day_end.as_millisecond());
    let text = day.to_string();
    let mut all_day = Vec::new();
    let mut timed: Vec<(u32, u32, u32)> = Vec::new();
    for (index, occurrence) in occurrences.iter().enumerate() {
      let Ok(index) = u32::try_from(index) else {
        break;
      };
      if occurrence.is_all_day {
        if occurrence.first_day <= text && text <= occurrence.last_day {
          all_day.push(index);
        }
        continue;
      }
      let is_inside = occurrence.starts_at_ms < end_ms
        && (occurrence.ends_at_ms > start_ms || occurrence.starts_at_ms >= start_ms);
      if !is_inside {
        continue;
      }
      let minute = |at_ms: i64| {
        u32::try_from((at_ms.clamp(start_ms, end_ms) - start_ms) / 60_000)
          .unwrap_or(0)
          .min(MINUTES_PER_DAY)
      };
      timed.push((
        index,
        minute(occurrence.starts_at_ms),
        minute(occurrence.ends_at_ms),
      ));
    }
    let spans: Vec<DaySpan> = timed
      .iter()
      .map(|(_, start, end)| DaySpan {
        start: i64::from(*start),
        end: i64::from(*end),
      })
      .collect();
    let placements = layout_day(&spans, 15);
    columns.push(DayColumn {
      day: text,
      all_day,
      timed: timed
        .iter()
        .zip(placements)
        .map(
          |((occurrence, start_minute, end_minute), placement)| TimedPlacement {
            occurrence: *occurrence,
            start_minute: *start_minute,
            end_minute: *end_minute,
            column: placement.column,
            span: placement.span,
            columns: placement.columns,
          },
        )
        .collect(),
    });
    day = next;
  }
  columns
}

/// Week rows from the range's first day.
fn month_rows(
  occurrences: &[OccurrenceView],
  from: Timestamp,
  to: Timestamp,
  viewer: &TimeZone,
  max_lanes: u16,
) -> Vec<WeekRowView> {
  let first = viewer.to_datetime(from).date();
  let last = viewer
    .to_datetime(to.checked_sub(SignedDuration::from_millis(1)).unwrap_or(to))
    .date();
  let first_number = day_number(first);
  let days = day_number(last) - first_number + 1;
  let weeks = u16::try_from((days.max(1) + 6) / 7).unwrap_or(6).min(8);
  let items: Vec<MonthItem> = occurrences
    .iter()
    .map(|occurrence| {
      let (first_day, last_day) = if occurrence.is_all_day {
        (
          occurrence.first_day.parse().map_or(first_number, day_number),
          occurrence.last_day.parse().map_or(first_number, day_number),
        )
      } else {
        let start = Timestamp::from_millisecond(occurrence.starts_at_ms).unwrap_or(from);
        let end_ms = occurrence.ends_at_ms.max(occurrence.starts_at_ms + 1) - 1;
        let end = Timestamp::from_millisecond(end_ms).unwrap_or(start);
        (
          day_number(viewer.to_datetime(start).date()),
          day_number(viewer.to_datetime(end).date()),
        )
      };
      MonthItem { first_day, last_day }
    })
    .collect();
  layout_month(&items, first_number, weeks, max_lanes)
    .into_iter()
    .map(|row| WeekRowView {
      chips: row
        .chips
        .into_iter()
        .map(|chip| MonthChipView {
          occurrence: u32::try_from(chip.item).unwrap_or(u32::MAX),
          first_column: chip.first_column,
          span: chip.span,
          lane: chip.lane,
          continues_from_before: chip.continues_from_before,
          continues_after: chip.continues_after,
        })
        .collect(),
      more: row.more,
    })
    .collect()
}

fn day_number(date: Date) -> i64 {
  TimeZone::UTC
    .to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
    .map_or(0, |instant| instant.as_second().div_euclid(86_400))
}

#[cfg(test)]
mod tests {
  use teamcraft_client_api::calendar::entry::{EntryUid, EventTiming};
  use teamcraft_client_api::calendar::mapping::CalendarObject;
  use teamcraft_proto::{Id, Snowflake, UnixMillis};

  use super::*;
  use crate::store::MemoryStore;

  #[test]
  fn a_range_expands_and_lays_out_days() {
    let store = MemoryStore::new();
    let calendar = stored_calendar();
    put_calendar(&store, &calendar).unwrap();
    put_object(
      &store,
      &object(&calendar, 1, "2026-12-03T09:00:00Z", "2026-12-03T10:00:00Z"),
    )
    .unwrap();
    put_object(
      &store,
      &object(&calendar, 2, "2026-12-03T09:30:00Z", "2026-12-03T11:00:00Z"),
    )
    .unwrap();
    let query = RangeQuery {
      from_ms: ms("2026-12-03T00:00:00Z"),
      to_ms: ms("2026-12-04T00:00:00Z"),
      maybe_zone: Some("UTC".into()),
      maybe_language: None,
      layout: RangeLayout::Days,
      calendars: Vec::new(),
    };
    let range = range(&store, &query, ms("2026-12-03T08:00:00Z")).unwrap();
    assert_eq!(range.occurrences.len(), 2);
    assert_eq!(range.days.len(), 1);
    let placements = &range.days[0].timed;
    assert_eq!(placements[0].start_minute, 9 * 60);
    assert_eq!(placements[0].columns, 2);
    assert_ne!(placements[0].column, placements[1].column);
  }

  #[test]
  fn a_pending_deletion_hides_the_entry_and_a_pending_put_shows_its_state() {
    let store = MemoryStore::new();
    let calendar = stored_calendar();
    put_calendar(&store, &calendar).unwrap();
    let first = object(&calendar, 1, "2026-12-03T09:00:00Z", "2026-12-03T10:00:00Z");
    put_object(&store, &first).unwrap();
    let mut write = PendingWrite {
      calendar_id: calendar.server.id,
      event_id: first.event_id,
      maybe_occurrence: None,
      maybe_recurrence_key: None,
      maybe_series_secret: None,
      entry_kind: CalendarEntryKind::Event,
      op: PendingOp::Delete,
      base_revision: 1,
      maybe_base_ical: None,
      maybe_sent: None,
      state: PendingState::Waiting,
      attempts: 0,
      next_attempt_ms: 0,
    };
    put_pending(&store, &write).unwrap();
    let query = RangeQuery {
      from_ms: ms("2026-12-01T00:00:00Z"),
      to_ms: ms("2026-12-08T00:00:00Z"),
      maybe_zone: None,
      maybe_language: None,
      layout: RangeLayout::Agenda,
      calendars: Vec::new(),
    };
    assert!(range(&store, &query, 0).unwrap().occurrences.is_empty());
    write.op = PendingOp::Put {
      ical: first.maybe_ical.clone().unwrap(),
    };
    put_pending(&store, &write).unwrap();
    assert_eq!(
      range(&store, &query, 0).unwrap().occurrences[0].write_state,
      WriteState::Pending
    );
  }

  #[test]
  fn only_ended_single_entries_leave_the_window() {
    let calendar = stored_calendar();
    let old = object(&calendar, 1, "2024-01-03T09:00:00Z", "2024-01-03T10:00:00Z");
    let entry = &old.entries()[0];
    assert!(ended_before(entry, ms("2025-11-01T00:00:00Z")));
    assert!(!ended_before(entry, ms("2023-11-01T00:00:00Z")));
  }

  fn stored_calendar() -> StoredCalendar {
    StoredCalendar::new(CalendarResponse {
      id: Id::from_snowflake(Snowflake::new(77).unwrap()),
      kind: CalendarKind::Personal,
      protection: CalendarProtection::Encrypted,
      protection_counter: 0,
      maybe_protection_record: None,
      maybe_space_id: None,
      edit_rule: teamcraft_proto::CalendarEditRule::Everyone,
      maybe_conversation_id: None,
      details: CalendarDetails::Plain {
        name: String::new(),
        maybe_color: None,
      },
      maybe_anchor: None,
      is_default: true,
      is_archived: false,
      version: 1,
      sync_token: CalendarSyncToken::new("1.0".into()),
      object_count: 0,
      created_at: UnixMillis(0),
      can_manage: true,
      maybe_owner_user_id: None,
      maybe_share_level: None,
      shares: Vec::new(),
      maybe_team_share: None,
    })
  }

  fn object(calendar: &StoredCalendar, seed: u8, start: &str, end: &str) -> StoredObject {
    let event_id = CalendarEventId::from_bytes([seed; 16]);
    let timing = EventTiming::Timed {
      start: teamcraft_client_api::calendar::time::WallTime::utc(start.parse().unwrap()),
      end: teamcraft_client_api::calendar::time::WallTime::utc(end.parse().unwrap()),
    };
    let entry = CalendarEntry::event(EntryUid::from(event_id), format!("Entry {seed}"), timing);
    StoredObject {
      calendar_id: calendar.server.id,
      event_id,
      maybe_occurrence: None,
      entry_kind: CalendarEntryKind::Event,
      revision: 1,
      maybe_floor: Some(0),
      is_deleted: false,
      is_pruned: false,
      maybe_ical: Some(CalendarObject::single(entry).to_ical()),
      maybe_series_secret: None,
      maybe_recurrence_key: None,
      author: AuthorMark::Verified,
      writer_user_id: Id::from_snowflake(Snowflake::new(5).unwrap()),
      writer_device_id: Id::from_snowflake(Snowflake::new(6).unwrap()),
      is_first_seen_after_removal: false,
      maybe_parked: None,
      maybe_sealed_epoch: None,
      maybe_refused_revision: None,
      is_gone: false,
    }
  }

  fn ms(text: &str) -> i64 {
    text.parse::<Timestamp>().unwrap().as_millisecond()
  }
}
