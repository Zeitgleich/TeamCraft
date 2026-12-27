//! What the calendar screens read and write (docs/calendar.md §10): calendars, occurrences in a
//! range with their layout, and the editor's fields. Plain data with serde, so the same types cross
//! the desktop shell's IPC, the phones' JSON bridge and the web core's channel; the core fills them
//! from its store and the shells only draw.
//!
//! The editor works on [`EntryDraft`]: [`draft_of`] reads an entry into it and [`apply_draft`]
//! writes it back onto the entry, keeping everything the editor doesn't show (attendees, other
//! tools' properties, alarms of other kinds) unchanged.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use teamcraft_proto::{CalendarEventId, CalendarId, CalendarShareLevel, SpaceId, UserId};

use super::entry::{
  CalendarEntry, EntryDetails, EntryUid, EventDetails, EventStatus, EventTiming, ShowAs, TaskDetails,
  TaskPriority, TaskProgress,
};
use super::reminder_draft::{
  ReminderDraft, ReminderProblem, ReminderRules, check_reminders, reminder_drafts, reminders_from_drafts,
};
use super::rrule::RecurrenceRule;
use super::time::{CalendarTime, TimeZoneRef, WallTime, ZoneName, format_date, format_date_time};

/// Longest title the editor takes (characters).
pub const MAX_TITLE_CHARS: usize = 500;

/// A calendar in the list of the calendar area (docs/calendar.md §10.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarView {
  pub id: CalendarId,
  pub scope: CalendarScope,
  pub name: String,
  /// The user's own colour for it, else the calendar's (`#rrggbb` or a CSS name); `None`: the
  /// app's default.
  #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
  pub maybe_color: Option<String>,
  pub protection: ProtectionView,
  /// The user's first personal calendar: it can't be deleted.
  pub is_default: bool,
  pub is_archived: bool,
  /// Hidden by the user (synced setting): its entries aren't in ranges or reminders.
  pub is_hidden: bool,
  /// Rename, recolour, archive, delete, protection: space admins for team calendars, the owner for
  /// personal ones. A hint; the server checks again.
  pub can_manage: bool,
  /// Who edits an event of a team or whole-team calendar, as its verified anchor says (D6).
  #[serde(default)]
  pub edit_rule: teamcraft_proto::CalendarEditRule,
  /// Entries can be written (not archived).
  pub can_write: bool,
  pub sync: CalendarSyncState,
  /// Writes of this calendar waiting for the server, and those that failed.
  pub pending_writes: u32,
  pub failed_writes: u32,
  /// A team calendar whose members group hasn't let this device in yet: its entries can't be read
  /// or written until a member's device does ("waiting for access"). Also what a member sees whom
  /// the signed roster doesn't vouch for yet (docs/calendar.md §4.2).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_waiting_for_access: bool,
  /// The last protection change applied here by itself, for a quiet line in the calendar.
  #[serde(
    rename = "protection_notice",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_protection_notice: Option<ProtectionNoticeView>,
  /// While a team or whole-team calendar is readable: who made it so, and when.
  #[serde(rename = "readable_by", default, skip_serializing_if = "Option::is_none")]
  pub maybe_readable_by: Option<ReadableByView>,
  /// A personal calendar its owner shares with people (docs/calendar.md §5.4): the user's own or
  /// somebody else's.
  #[serde(rename = "sharing", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sharing: Option<CalendarSharingView>,
}

impl CalendarView {
  /// Somebody else's calendar, shared with the user.
  pub fn is_shared_with_me(&self) -> bool {
    self.maybe_sharer().is_some()
  }

  /// Whether the user's reminders are their own (`SetEntryReminders`) and not those in the entry,
  /// which belong to somebody else (docs/calendar.md §8).
  pub fn has_own_reminders(&self) -> bool {
    !matches!(self.scope, CalendarScope::Personal) || self.is_shared_with_me()
  }

  /// Whether anybody else may write to it, so there can be changes to tell about.
  pub fn has_others(&self) -> bool {
    match &self.maybe_sharing {
      Some(CalendarSharingView::Mine {
        people, maybe_team, ..
      }) => !people.is_empty() || maybe_team.is_some(),
      Some(_) => true,
      None => !matches!(self.scope, CalendarScope::Personal),
    }
  }

  /// Who shares the calendar with the user.
  pub fn maybe_sharer(&self) -> Option<UserId> {
    match self.maybe_sharing {
      Some(CalendarSharingView::WithMe { owner }) => Some(owner),
      _ => None,
    }
  }
}

/// Who shares a personal calendar with whom, as the owner signed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CalendarSharingView {
  /// The user's own. It stays a shared one after everybody's access was taken away: `people` is
  /// empty then.
  Mine {
    people: Vec<SharedPersonView>,
    entries: SharedEntries,
    /// Everyone in the team may add the calendar.
    #[serde(rename = "team", default, skip_serializing_if = "Option::is_none")]
    maybe_team: Option<TeamShareView>,
  },
  /// Somebody shares theirs with the user.
  WithMe { owner: UserId },
  #[serde(other)]
  Unknown,
}

/// Somebody the user shares a calendar with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedPersonView {
  pub user_id: UserId,
  pub level: CalendarShareLevel,
  pub state: SharedPersonState,
  /// They added a calendar offered to everyone in the team: their level is the offer's.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_through_team: bool,
}

/// A calendar the user offers to everyone in the team.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamShareView {
  pub level: CalendarShareLevel,
  /// Decided, and nobody can add the calendar yet.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_pending: bool,
}

/// Where somebody's access to a shared calendar stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedPersonState {
  Active,
  /// Given, but none of their devices is in the calendar's group yet.
  NoDevice,
  /// Decided on this device, and not through yet.
  Granting,
  /// Taken away on this device, and not through yet: kept until the server can be reached.
  Withdrawing,
  #[serde(other)]
  Unknown,
}

/// Whether the people a calendar is shared with can read the entries from before the first share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedEntries {
  All,
  /// They are being sealed for them.
  Sealing,
  /// Some can't be sealed for now (an entry this device can't read yet, or the server refuses);
  /// tried again with growing pauses.
  Waiting,
  #[serde(other)]
  Unknown,
}

/// "Tell me about new and changed events" (docs/calendar.md §8): somebody else made, changed or
/// deleted an entry of a team calendar the user turned it on for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarChangeNotice {
  pub id: u64,
  pub entry: EntryRef,
  /// The entry's title (empty for a deletion of an entry this device never read).
  pub title: String,
  pub calendar_name: String,
  pub change: EntryChange,
  pub changed_by: UserId,
  /// When this device learned of it.
  pub at_ms: i64,
}

/// What happened to an entry, for a [`CalendarChangeNotice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryChange {
  Created,
  Changed,
  Deleted,
  /// Written by a newer version.
  #[serde(other)]
  Unknown,
}

/// Whose calendar it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CalendarScope {
  Personal,
  Team {
    space_id: SpaceId,
  },
  /// A whole-team calendar of the workspace (docs/calendar.md §4.2a).
  Workspace,
}

/// What the server can read (docs/calendar.md §5.1): the lock badge and the confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionView {
  /// End-to-end encrypted: the lock badge.
  Encrypted,
  /// Readable by the server (CalDAV); this device uploads plaintext.
  ServerReadable,
  /// Readable by the server, but this device can't tell whether that is still the latest choice:
  /// it was restored from a backup without another device, and the switch is the server's to show.
  /// Asked once ("This calendar is readable by the server. Keep it so?"); nothing goes up in
  /// plaintext before (docs/calendar.md §5.1, case 4).
  ServerReadableUnconfirmed,
}

/// A quiet line in the calendar about the last protection change this device applied by itself:
/// "Space admin A made this calendar readable for CalDAV", "Made readable for CalDAV on another of
/// your devices" (docs/calendar.md §5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectionNoticeView {
  pub is_readable: bool,
  /// Who changed it (team calendars); `None`: the user on another of their devices.
  #[serde(rename = "changed_by", default, skip_serializing_if = "Option::is_none")]
  pub maybe_changed_by: Option<UserId>,
  /// When it happened: for a team calendar made readable, the switching member's clock (signed);
  /// otherwise when this device applied it.
  pub at_ms: i64,
}

/// Who made a team or whole-team calendar readable by the server, and when (docs/calendar.md §5.1):
/// from the group's signed context, so every member sees it, the switching device too. They may
/// also switch it back to encrypted, besides the admins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadableByView {
  pub user: UserId,
  /// The member's clock when they switched it (shown, not trusted for anything).
  pub at_ms: i64,
}

/// Where a calendar's copy on this device stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarSyncState {
  /// Up to date with the last change the server announced.
  Synced,
  /// Not read since the gateway said it changed, or never read yet.
  Stale,
  /// The last read failed; tried again with the next connection or change.
  Failed,
}

/// Names an entry: a series (or single entry), or with a key one occurrence of a series.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntryRef {
  pub calendar_id: CalendarId,
  pub event_id: CalendarEventId,
  /// The occurrence's `RECURRENCE-ID` as [`recurrence_key`] writes it.
  #[serde(rename = "recurrence_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_recurrence_key: Option<String>,
}

/// One occurrence in a range: what a day column, a month cell or the agenda draws.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OccurrenceView {
  /// The occurrence: with a recurrence key for an occurrence of a series.
  pub entry: EntryRef,
  pub kind: EntryKindView,
  pub title: String,
  #[serde(rename = "location", default, skip_serializing_if = "Option::is_none")]
  pub maybe_location: Option<String>,
  /// The entry's colour, else its calendar's.
  #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
  pub maybe_color: Option<String>,
  pub starts_at_ms: i64,
  pub ends_at_ms: i64,
  /// Whole days (`first_day`..=`last_day`, `YYYY-MM-DD`); timed entries leave them empty.
  pub is_all_day: bool,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub first_day: String,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub last_day: String,
  pub is_recurring: bool,
  /// Changed on its own (an override of the series).
  pub is_changed_occurrence: bool,
  pub is_cancelled: bool,
  /// A task that is done.
  pub is_done: bool,
  pub show_as: ShowAsView,
  /// Linked to a meeting record (not end-to-end encrypted, docs/calendar.md §5.3).
  pub has_meeting: bool,
  /// The meeting record it is linked to: Join joins it directly (docs/calendar.md §6.1).
  #[serde(rename = "meeting_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_meeting_id: Option<teamcraft_proto::MeetingId>,
  /// A meeting the user is invited to that has no entry of theirs yet (it comes from the meeting
  /// list, not from a calendar): shown in the default calendar, answered with
  /// [`CalendarCommand::AnswerMeeting`], not edited.
  #[serde(rename = "invitation", default, skip_serializing_if = "Option::is_none")]
  pub maybe_invitation: Option<InvitationView>,
  pub write_state: WriteState,
  pub author: AuthorMark,
}

/// A meeting invitation in the calendar (docs/calendar.md §6.1, §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvitationView {
  pub meeting_id: teamcraft_proto::MeetingId,
  pub organizer: UserId,
  /// The user's answer so far.
  pub answer: MeetingAnswer,
  /// Invited as one of everyone in this space ("Everyone in Space A").
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space: Option<SpaceId>,
  /// The user organizes it (an old meeting from before the calendar, or one whose entry is gone).
  #[serde(default)]
  pub is_organizer: bool,
}

/// An answer to a meeting (iCalendar `PARTSTAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingAnswer {
  NeedsAction,
  Accepted,
  Tentative,
  Declined,
}

/// Event or task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKindView {
  Event,
  Task,
}

/// "Show as" in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShowAsView {
  Busy,
  Tentative,
  Free,
  OutOfOffice,
}

/// Whether the server took this device's last change of the entry (docs/calendar.md §11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WriteState {
  Synced,
  /// Waiting in the outbox (offline, or not sent yet).
  Pending,
  /// Waits for the user's confirmation that the calendar is readable by the server.
  NeedsConfirmation,
  /// The server refused it; the user retries or discards.
  Failed {
    reason: WriteFailure,
  },
}

/// Why a write failed for good (until the user retries).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteFailure {
  /// This user may not write the calendar (any more).
  NotAllowed,
  /// The calendar is gone.
  CalendarGone,
  /// The calendar is archived.
  Archived,
  /// Too large for the server.
  TooLarge,
  /// The calendar holds as many entries as it may.
  Full,
  /// The keys to seal it aren't on this device yet.
  NoKeys,
  /// Anything else the server refused.
  Refused,
  #[serde(other)]
  Unknown,
}

/// Who wrote an entry's current revision, as this device could check it (docs/calendar.md §5.1,
/// §5.2). The UI marks everything but `Verified`; nothing is hidden for its mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorMark {
  /// Signed by a member's (or the owner's) device under a key it held.
  Verified,
  /// Not signed: written through CalDAV or by the server, in a calendar readable by the server.
  Unsigned,
  /// Signed, but this device can't tell whether the writer was a member then (they left before
  /// this device came in).
  UnverifiableAuthor,
  /// Signed by a member under a key that had been replaced at the time: shown as suspicious.
  Suspicious,
  #[serde(other)]
  Unknown,
}

/// Which part of a series a change applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditScope {
  /// Only the occurrence the [`EntryRef`] names (an override).
  ThisOccurrence,
  /// The whole series (or the single entry).
  Series,
  /// The occurrence the [`EntryRef`] names and all after it: the series is split there
  /// (docs/calendar.md §10.2, [`crate::calendar::split`]). On the first occurrence, the whole series.
  ThisAndFollowing,
}

/// The editor's fields (docs/calendar.md §10.2). Times are local wall-clock times as typed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryDraft {
  pub kind: EntryKindView,
  pub title: String,
  #[serde(rename = "location", default, skip_serializing_if = "Option::is_none")]
  pub maybe_location: Option<String>,
  #[serde(rename = "description", default, skip_serializing_if = "Option::is_none")]
  pub maybe_description: Option<String>,
  #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
  pub maybe_color: Option<String>,
  /// When an event takes place; a task's start (optional).
  #[serde(rename = "timing", default, skip_serializing_if = "Option::is_none")]
  pub maybe_timing: Option<DraftTiming>,
  /// A task's due date or time.
  #[serde(rename = "due", default, skip_serializing_if = "Option::is_none")]
  pub maybe_due: Option<DraftTime>,
  /// A task's priority: 0 none, 1 highest … 9 lowest.
  #[serde(default)]
  pub priority: u8,
  /// A task is done.
  #[serde(default)]
  pub is_done: bool,
  /// Members a team task is assigned to.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assignees: Vec<UserId>,
  pub show_as: ShowAsView,
  /// The reminder rows (docs/calendar.md §8): before the start of a timed entry (a task: its due
  /// time), or a day and time for all-day entries and tasks due on a day.
  #[serde(default)]
  pub reminders: Vec<ReminderDraft>,
  /// The repeat rule as an iCalendar `RRULE` value; `None`: doesn't repeat.
  #[serde(rename = "rule", default, skip_serializing_if = "Option::is_none")]
  pub maybe_rule: Option<String>,
  /// The meeting record the entry is linked to (docs/calendar.md §6.1): set when the editor saved
  /// a meeting, kept by later edits.
  #[serde(rename = "meeting", default, skip_serializing_if = "Option::is_none")]
  pub maybe_meeting: Option<teamcraft_proto::MeetingId>,
}

/// An event's time span in the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DraftTiming {
  /// Whole days, both inclusive (`YYYY-MM-DD`).
  AllDay { first_day: String, last_day: String },
  /// From `start` to `end` (`YYYY-MM-DDTHH:MM[:SS]`), read in `zone` (IANA name); no zone: floating.
  Timed {
    start: String,
    end: String,
    #[serde(rename = "zone", default, skip_serializing_if = "Option::is_none")]
    maybe_zone: Option<String>,
  },
}

/// A date or a wall-clock time in the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DraftTime {
  Date {
    date: String,
  },
  Time {
    local: String,
    #[serde(rename = "zone", default, skip_serializing_if = "Option::is_none")]
    maybe_zone: Option<String>,
  },
}

/// A field of the editor, for errors at their field (forms.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftField {
  Title,
  Start,
  End,
  Due,
  Zone,
  Rule,
}

/// What is wrong with a draft, at its field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum DraftProblem {
  #[error("the title is empty")]
  EmptyTitle,
  #[error("the title is longer than {max} characters")]
  TitleTooLong { max: u32 },
  #[error("a date or time doesn't parse")]
  InvalidTime { field: DraftField },
  #[error("the end is before the start")]
  EndBeforeStart,
  #[error("the time zone is unknown")]
  UnknownZone,
  #[error("the repeat rule doesn't parse")]
  InvalidRule,
  #[error("an event needs a time")]
  MissingTime,
  /// A reminder row is wrong, at that row (index into [`EntryDraft::reminders`]).
  #[error("reminder {index}: {issue}")]
  InvalidReminder { index: u32, issue: ReminderProblem },
  /// More reminder rows than the policy allows.
  #[error("more than {max} reminders")]
  TooManyReminders { max: u32 },
}

/// A one-time notice after a merge (docs/calendar.md §11): somebody else changed these fields
/// while this device's change waited, and this device's values won. `losing` holds the other
/// side's entry in the editor's terms, so the notice can show what was replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictNotice {
  pub id: u64,
  pub entry: EntryRef,
  pub title: String,
  pub fields: Vec<String>,
  #[serde(rename = "losing", default, skip_serializing_if = "Option::is_none")]
  pub maybe_losing: Option<EntryDraft>,
}

/// A range of the calendar to draw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeQuery {
  pub from_ms: i64,
  pub to_ms: i64,
  /// The viewer's zone (IANA); unknown or absent: UTC.
  #[serde(rename = "zone", default, skip_serializing_if = "Option::is_none")]
  pub maybe_zone: Option<String>,
  /// The app's language (`en`, `de-DE`): what e-mail reminders are written in (§8.2).
  #[serde(rename = "language", default, skip_serializing_if = "Option::is_none")]
  pub maybe_language: Option<String>,
  pub layout: RangeLayout,
  /// Only these calendars; empty: every calendar not hidden.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub calendars: Vec<CalendarId>,
}

/// Which layout to compute besides the occurrences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RangeLayout {
  /// A list soonest first.
  Agenda,
  /// Day columns (day, work week, week): timed occurrences placed side by side per day.
  Days,
  /// Month rows of 7 days from the range's first day: chips with lanes and "+n more".
  Month { max_lanes: u16 },
}

/// A range, ready to draw.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarRange {
  /// Soonest first.
  pub occurrences: Vec<OccurrenceView>,
  /// For [`RangeLayout::Days`]: one column per day of the range.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub days: Vec<DayColumn>,
  /// For [`RangeLayout::Month`]: one row per week.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub weeks: Vec<WeekRowView>,
  /// Some series had more occurrences than one expansion takes; later ones may be missing.
  pub is_truncated: bool,
  /// The range reaches before what this device keeps (13 months back): older entries are being
  /// read from the server and arrive with a change notification.
  pub is_loading_older: bool,
}

/// One day of a [`RangeLayout::Days`] range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayColumn {
  /// `YYYY-MM-DD`.
  pub day: String,
  /// Indexes into [`CalendarRange::occurrences`] of the all-day ones on this day.
  pub all_day: Vec<u32>,
  pub timed: Vec<TimedPlacement>,
}

/// Where a timed occurrence sits in its day column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedPlacement {
  pub occurrence: u32,
  /// Minutes after the day's midnight, clipped to the day.
  pub start_minute: u32,
  pub end_minute: u32,
  pub column: u16,
  pub span: u16,
  pub columns: u16,
}

/// One week of a [`RangeLayout::Month`] range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeekRowView {
  pub chips: Vec<MonthChipView>,
  /// Per day of the row: how many occurrences the "+n more" stands for.
  pub more: Vec<u32>,
}

/// A chip of a week row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthChipView {
  pub occurrence: u32,
  pub first_column: u16,
  pub span: u16,
  pub lane: u16,
  pub continues_from_before: bool,
  pub continues_after: bool,
}

/// A reminder for the shells to schedule with the OS (docs/calendar.md §8, §8.1): everything the
/// notification's text and actions need (Join, Open chat, Done, Snooze, Open), built on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReminderView {
  /// Stable for one reminder of one occurrence: reschedule by replacing all with the same IDs.
  pub id: String,
  pub entry: EntryRef,
  pub kind: EntryKindView,
  /// When to show it; a snoozed reminder's new time.
  pub fire_at_ms: i64,
  /// The occurrence's start (a task: its due time) and end.
  pub occurrence_starts_at_ms: i64,
  pub occurrence_ends_at_ms: i64,
  /// Due before now: missed while the app wasn't running (shown once).
  pub is_missed: bool,
  pub title: String,
  #[serde(rename = "location", default, skip_serializing_if = "Option::is_none")]
  pub maybe_location: Option<String>,
  /// The calendar's name; empty for the default calendar (the UI's own word).
  pub calendar_name: String,
  pub is_all_day: bool,
  /// A meeting: Join and Open chat.
  #[serde(rename = "meeting", default, skip_serializing_if = "Option::is_none")]
  pub maybe_meeting: Option<teamcraft_proto::MeetingId>,
  /// The organizer's name or address as the entry names them.
  #[serde(rename = "organizer", default, skip_serializing_if = "Option::is_none")]
  pub maybe_organizer: Option<String>,
  /// A task's assignees.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assignees: Vec<UserId>,
}

/// What the user did with a reminder notification (docs/calendar.md §8.1); recorded in the
/// account data so the user's other devices withdraw or move theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ReminderAction {
  Dismiss,
  /// Show it again then (Unix milliseconds).
  Snooze {
    until_ms: i64,
  },
  /// Done on a task: completes the occurrence through the outbox and withdraws the reminder.
  Complete,
}

/// A change of a calendar's name, colour or archive state; `None` / [`ColorChange::Keep`] leave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarChanges {
  #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_name: Option<String>,
  #[serde(default)]
  pub color: ColorChange,
  #[serde(rename = "is_archived", default, skip_serializing_if = "Option::is_none")]
  pub maybe_is_archived: Option<bool>,
  /// Who edits an event of a team or whole-team calendar (docs/calendar.md §4.2b, D6): signed in
  /// a new anchor version.
  #[serde(rename = "edit_rule", default, skip_serializing_if = "Option::is_none")]
  pub maybe_edit_rule: Option<teamcraft_proto::CalendarEditRule>,
}

/// What happens to a calendar's colour.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum ColorChange {
  #[default]
  Keep,
  Set {
    color: String,
  },
  Clear,
}

/// What the calendar screens and shells ask the core to do (queued like the other UI commands;
/// a failure comes back as a toast, docs/robustness.md "User-visible status").
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum CalendarCommand {
  /// Saves an entry: a new one under a fresh [`CalendarEventId::random`] the UI made (so a retried
  /// save can't make two), the series, or with `ThisOccurrence` the occurrence the reference names.
  SaveEntry {
    entry: EntryRef,
    scope: EditScope,
    /// Boxed: far larger than the other commands.
    draft: Box<EntryDraft>,
  },
  DeleteEntry {
    entry: EntryRef,
    scope: EditScope,
  },
  SetTaskDone {
    entry: EntryRef,
    is_done: bool,
  },
  /// Retry failed writes (of one calendar, or all).
  RetryWrites {
    #[serde(rename = "calendar", default, skip_serializing_if = "Option::is_none")]
    maybe_calendar: Option<CalendarId>,
  },
  /// Drop this device's waiting change of an entry.
  DiscardWrite {
    entry: EntryRef,
  },
  CreatePersonalCalendar {
    name: String,
    #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
    maybe_color: Option<String>,
  },
  /// Space admins and server admins.
  CreateTeamCalendar {
    space: SpaceId,
    name: String,
    #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
    maybe_color: Option<String>,
    /// Who edits an event (docs/calendar.md §4.2b); every member by default.
    #[serde(default)]
    edit_rule: teamcraft_proto::CalendarEditRule,
  },
  /// A whole-team calendar (docs/calendar.md §4.2a): workspace owners and admins.
  CreateWorkspaceCalendar {
    name: String,
    #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
    maybe_color: Option<String>,
    #[serde(default)]
    edit_rule: teamcraft_proto::CalendarEditRule,
  },
  ChangeCalendar {
    calendar: CalendarId,
    changes: CalendarChanges,
  },
  DeleteCalendar {
    calendar: CalendarId,
  },
  /// Readable by the server (CalDAV) or end-to-end encrypted (docs/calendar.md §5.1). Switching to
  /// readable is the user's confirmation: the UI asked first, saying the whole history goes up.
  SetProtection {
    calendar: CalendarId,
    is_readable: bool,
    /// Switching a personal calendar to readable: the name calendar apps show for it (its own is
    /// sealed; docs/calendar.md §7.2), the name the UI shows. Without one the core takes the
    /// calendar's own name.
    #[serde(rename = "shared_name", default, skip_serializing_if = "Option::is_none")]
    maybe_shared_name: Option<String>,
  },
  /// The user confirmed on this device a switch to readable made on another device.
  ConfirmReadable {
    calendar: CalendarId,
  },
  /// Shares an own personal calendar with somebody, or changes their level (docs/calendar.md
  /// §5.4). Fails while offline.
  ShareCalendar {
    calendar: CalendarId,
    user: UserId,
    level: CalendarShareLevel,
  },
  /// Takes somebody's access to an own calendar away; finished later when offline.
  WithdrawShare {
    calendar: CalendarId,
    user: UserId,
  },
  /// Lets everyone in the team add an own personal calendar, or changes the level of the offer and
  /// of everybody who added it (docs/calendar.md §5.4). Fails while offline.
  OfferToTeam {
    calendar: CalendarId,
    level: CalendarShareLevel,
  },
  /// Ends the offer and the access of everybody who added the calendar; finished later when offline.
  EndTeamOffer {
    calendar: CalendarId,
  },
  /// Gives up a calendar somebody shares with the user.
  LeaveCalendar {
    calendar: CalendarId,
  },
  SetSettings {
    settings: super::settings::CalendarSettings,
  },
  /// The user's reminders of an entry (on a team calendar: their own, not the shared entry's).
  SetEntryReminders {
    entry: EntryRef,
    reminders: Vec<ReminderDraft>,
  },
  /// Dismiss, snooze or complete from a reminder notification.
  HandleReminder {
    entry: EntryRef,
    occurrence_starts_at_ms: i64,
    action: ReminderAction,
  },
  DismissConflict {
    id: u64,
  },
  /// The user saw a [`CalendarChangeNotice`].
  DismissChangeNotice {
    id: u64,
  },
  /// The user went to a range before what the device keeps (13 months back).
  LoadOlder {
    from_ms: i64,
  },
  /// Pull to refresh: read the calendars again.
  Refresh,
  /// The calendar screens found no default calendar: make it (once across devices, §4.1).
  EnsureDefault,
  /// Answer a meeting invitation (docs/calendar.md §6.1): the answer goes to the server; accepting
  /// (or "maybe") also keeps the meeting as an entry of the default calendar, so it stays there
  /// after the meeting record is gone; declining takes that entry away again.
  AnswerMeeting {
    meeting: teamcraft_proto::MeetingId,
    answer: MeetingAnswer,
  },
  /// Ask the server when people are busy ("Find a time", §6.3); the answer is read with
  /// `ChatBackend::free_busy`, which queues this by itself.
  LookUpFreeBusy {
    lookup: super::busy::FreeBusyLookup,
  },
  /// Keep the zone (IANA) and the language tag the calendar was last shown in (§6.3, §8), for
  /// free/busy and reminder mail. Queued by the reads themselves when one changed: the read
  /// threads never write (issue #2643).
  NoteViewer {
    #[serde(rename = "zone", default, skip_serializing_if = "Option::is_none")]
    maybe_zone: Option<String>,
    #[serde(rename = "language", default, skip_serializing_if = "Option::is_none")]
    maybe_language: Option<String>,
  },
  #[serde(other)]
  Unknown,
}

/// Only the command's name: the logs that print a queued command never carry an entry's title,
/// notes or people (security.md), and a page that never runs the calendar doesn't link the
/// formatting of its drafts.
impl std::fmt::Debug for CalendarCommand {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    formatter.write_str(match self {
      Self::SaveEntry { .. } => "SaveEntry",
      Self::DeleteEntry { .. } => "DeleteEntry",
      Self::SetTaskDone { .. } => "SetTaskDone",
      Self::RetryWrites { .. } => "RetryWrites",
      Self::DiscardWrite { .. } => "DiscardWrite",
      Self::CreatePersonalCalendar { .. } => "CreatePersonalCalendar",
      Self::CreateTeamCalendar { .. } => "CreateTeamCalendar",
      Self::CreateWorkspaceCalendar { .. } => "CreateWorkspaceCalendar",
      Self::ChangeCalendar { .. } => "ChangeCalendar",
      Self::DeleteCalendar { .. } => "DeleteCalendar",
      Self::SetProtection { .. } => "SetProtection",
      Self::ConfirmReadable { .. } => "ConfirmReadable",
      Self::ShareCalendar { .. } => "ShareCalendar",
      Self::WithdrawShare { .. } => "WithdrawShare",
      Self::OfferToTeam { .. } => "OfferToTeam",
      Self::EndTeamOffer { .. } => "EndTeamOffer",
      Self::LeaveCalendar { .. } => "LeaveCalendar",
      Self::SetSettings { .. } => "SetSettings",
      Self::SetEntryReminders { .. } => "SetEntryReminders",
      Self::HandleReminder { .. } => "HandleReminder",
      Self::DismissConflict { .. } => "DismissConflict",
      Self::DismissChangeNotice { .. } => "DismissChangeNotice",
      Self::LoadOlder { .. } => "LoadOlder",
      Self::Refresh => "Refresh",
      Self::EnsureDefault => "EnsureDefault",
      Self::AnswerMeeting { .. } => "AnswerMeeting",
      Self::LookUpFreeBusy { .. } => "LookUpFreeBusy",
      Self::NoteViewer { .. } => "NoteViewer",
      Self::Unknown => "Unknown",
    })
  }
}

/// The editor's view of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryDetailsView {
  pub entry: EntryRef,
  pub draft: EntryDraft,
  pub is_recurring: bool,
  pub write_state: WriteState,
  pub author: AuthorMark,
  /// The user who wrote the current revision (the server's word for unsigned ones).
  #[serde(rename = "writer", default, skip_serializing_if = "Option::is_none")]
  pub maybe_writer: Option<UserId>,
  pub can_edit: bool,
}

/// The key of an occurrence ([`EntryRef::maybe_recurrence_key`]): its `RECURRENCE-ID` as iCalendar
/// text, a timed one as its UTC instant (`20261102T080000Z`), a floating one without `Z`, a date as
/// `20261224`. `None` outside the representable range.
pub fn recurrence_key(recurrence_id: &CalendarTime) -> Option<String> {
  Some(match recurrence_id {
    CalendarTime::Date(date) => format_date(*date),
    CalendarTime::Time(wall) if wall.zone == TimeZoneRef::Floating => format_date_time(wall.local, false),
    CalendarTime::Time(wall) => {
      let instant = wall.to_timestamp(&TimeZone::UTC)?;
      format_date_time(TimeZone::UTC.to_datetime(instant), true)
    },
  })
}

/// The instant a [`recurrence_key`] stands for, its dates and floating times read in `viewer`.
pub fn recurrence_key_instant(key: &str, viewer: &TimeZone) -> Option<Timestamp> {
  if let Some(utc) = key.strip_suffix('Z') {
    let local = DateTime::strptime("%Y%m%dT%H%M%S", utc).ok()?;
    return TimeZone::UTC.to_timestamp(local).ok();
  }
  if key.contains('T') {
    let local = DateTime::strptime("%Y%m%dT%H%M%S", key).ok()?;
    return CalendarTime::Time(WallTime::new(local, TimeZoneRef::Floating)).to_timestamp(viewer);
  }
  let date = Date::strptime("%Y%m%d", key).ok()?;
  CalendarTime::Date(date).to_timestamp(viewer)
}

/// The editor's fields of an entry.
pub fn draft_of(entry: &CalendarEntry) -> EntryDraft {
  let (kind, maybe_timing, maybe_due, priority, is_done, assignees, show_as) = match &entry.details {
    EntryDetails::Event(event) => (
      EntryKindView::Event,
      Some(timing_draft(&event.timing)),
      None,
      0,
      false,
      Vec::new(),
      show_as_view(event.show_as),
    ),
    EntryDetails::Task(task) => (
      EntryKindView::Task,
      task.maybe_start.as_ref().map(|start| DraftTiming::Timed {
        start: local_text(start),
        end: local_text(start),
        maybe_zone: zone_text(start),
      }),
      task.maybe_due.as_ref().map(time_draft),
      task.priority.value(),
      task.progress.is_done(),
      task.assignees.clone(),
      ShowAsView::Free,
    ),
  };
  EntryDraft {
    kind,
    title: entry.title.clone(),
    maybe_location: entry.maybe_location.clone(),
    maybe_description: entry.maybe_description.clone(),
    maybe_color: entry.maybe_color.clone(),
    maybe_timing,
    maybe_due,
    priority,
    is_done,
    assignees,
    show_as,
    reminders: reminder_drafts(entry),
    maybe_rule: entry.recurrence.maybe_rule.as_ref().map(RecurrenceRule::to_ical),
    maybe_meeting: entry.maybe_meeting,
  }
}

/// Writes `draft` onto `existing` (or a new entry with `uid`), keeping what the editor doesn't
/// show. Every problem is reported, in the order of the fields. `now` stamps a task done now.
pub fn apply_draft(
  maybe_existing: Option<&CalendarEntry>,
  uid: EntryUid,
  draft: &EntryDraft,
  now: Timestamp,
) -> Result<CalendarEntry, Vec<DraftProblem>> {
  let mut problems = Vec::new();
  let title = draft.title.trim();
  if title.is_empty() {
    problems.push(DraftProblem::EmptyTitle);
  } else if title.chars().count() > MAX_TITLE_CHARS {
    problems.push(DraftProblem::TitleTooLong {
      max: u32::try_from(MAX_TITLE_CHARS).unwrap_or(u32::MAX),
    });
  }
  let details = match draft.kind {
    EntryKindView::Event => event_details(maybe_existing, draft, &mut problems),
    EntryKindView::Task => task_details(maybe_existing, draft, now, &mut problems),
  };
  check_reminder_rows(draft, &ReminderRules::permissive(), None, &mut problems);
  let maybe_rule = match draft.maybe_rule.as_deref().map(str::trim) {
    None | Some("") => None,
    Some(text) => match RecurrenceRule::parse(text) {
      Ok(rule) => Some(rule),
      Err(_) => {
        problems.push(DraftProblem::InvalidRule);
        None
      },
    },
  };
  let Some(details) = details.filter(|_| problems.is_empty()) else {
    return Err(problems);
  };
  let mut entry = match maybe_existing {
    Some(existing) => existing.clone(),
    None => CalendarEntry::task(uid, ""),
  };
  let is_changed_for_others = maybe_existing.is_some_and(|existing| {
    existing.details != details || existing.recurrence.maybe_rule != maybe_rule || existing.title != title
  });
  entry.title = title.to_owned();
  entry.maybe_location = non_empty(draft.maybe_location.as_deref());
  entry.maybe_description = non_empty(draft.maybe_description.as_deref());
  entry.maybe_color = non_empty(draft.maybe_color.as_deref());
  entry.details = details;
  if entry.maybe_recurrence_id.is_none() {
    entry.recurrence.maybe_rule = maybe_rule;
  }
  entry.reminders = reminders_from_drafts(&entry, &draft.reminders);
  entry.maybe_meeting = draft.maybe_meeting;
  if is_changed_for_others {
    entry.sequence = entry.sequence.saturating_add(1);
  }
  Ok(entry)
}

/// The problems of a draft at their fields, as a save would find them (the editor checks before it
/// saves; empty: it saves). `now_ms` stamps a task done.
pub fn check_draft(draft: &EntryDraft, now_ms: i64) -> Vec<DraftProblem> {
  let now = Timestamp::from_millisecond(now_ms).unwrap_or(Timestamp::UNIX_EPOCH);
  let uid = EntryUid::from(CalendarEventId::from_bytes([0; 16]));
  apply_draft(None, uid, draft, now).err().unwrap_or_default()
}

/// [`check_draft`] with the reminder rules of the policy and the server (the editor's check): too
/// many rows, and e-mail rows while e-mail reminders aren't available, unless the entry already had
/// them (`maybe_saved`: its rows as saved).
pub fn check_draft_with(
  draft: &EntryDraft,
  now_ms: i64,
  rules: &ReminderRules,
  maybe_saved: Option<&[ReminderDraft]>,
) -> Vec<DraftProblem> {
  let mut problems: Vec<DraftProblem> = check_draft(draft, now_ms)
    .into_iter()
    .filter(|problem| {
      !matches!(
        problem,
        DraftProblem::InvalidReminder { .. } | DraftProblem::TooManyReminders { .. }
      )
    })
    .collect();
  check_reminder_rows(draft, rules, maybe_saved, &mut problems);
  problems
}

/// The reminder rows' problems, added to `problems`.
fn check_reminder_rows(
  draft: &EntryDraft,
  rules: &ReminderRules,
  maybe_saved: Option<&[ReminderDraft]>,
  problems: &mut Vec<DraftProblem>,
) {
  let (row_problems, is_too_many) = check_reminders(&draft.reminders, rules, maybe_saved);
  if is_too_many {
    problems.push(DraftProblem::TooManyReminders {
      max: rules.max_per_entry,
    });
  }
  problems.extend(
    row_problems
      .into_iter()
      .map(|(index, issue)| DraftProblem::InvalidReminder {
        index: u32::try_from(index).unwrap_or(u32::MAX),
        issue,
      }),
  );
}

pub fn show_as_view(show_as: ShowAs) -> ShowAsView {
  match show_as {
    ShowAs::Busy => ShowAsView::Busy,
    ShowAs::Tentative => ShowAsView::Tentative,
    ShowAs::Free => ShowAsView::Free,
    ShowAs::OutOfOffice => ShowAsView::OutOfOffice,
  }
}

fn event_details(
  maybe_existing: Option<&CalendarEntry>,
  draft: &EntryDraft,
  problems: &mut Vec<DraftProblem>,
) -> Option<EntryDetails> {
  let Some(timing) = &draft.maybe_timing else {
    problems.push(DraftProblem::MissingTime);
    return None;
  };
  let timing = parse_timing(timing, problems)?;
  let status = match maybe_existing.map(|existing| &existing.details) {
    Some(EntryDetails::Event(event)) => event.status,
    _ => EventStatus::Confirmed,
  };
  Some(EntryDetails::Event(EventDetails {
    timing,
    show_as: match draft.show_as {
      ShowAsView::Busy => ShowAs::Busy,
      ShowAsView::Tentative => ShowAs::Tentative,
      ShowAsView::Free => ShowAs::Free,
      ShowAsView::OutOfOffice => ShowAs::OutOfOffice,
    },
    status,
  }))
}

fn task_details(
  maybe_existing: Option<&CalendarEntry>,
  draft: &EntryDraft,
  now: Timestamp,
  problems: &mut Vec<DraftProblem>,
) -> Option<EntryDetails> {
  let maybe_previous = match maybe_existing.map(|existing| &existing.details) {
    Some(EntryDetails::Task(task)) => Some(task),
    _ => None,
  };
  let maybe_start = match &draft.maybe_timing {
    Some(DraftTiming::Timed {
      start, maybe_zone, ..
    }) => Some(parse_time(
      start,
      maybe_zone.as_deref(),
      DraftField::Start,
      problems,
    )?),
    Some(DraftTiming::AllDay { first_day, .. }) => Some(CalendarTime::Date(parse_date(
      first_day,
      DraftField::Start,
      problems,
    )?)),
    None => None,
  };
  let maybe_due = match &draft.maybe_due {
    Some(DraftTime::Date { date }) => Some(CalendarTime::Date(parse_date(date, DraftField::Due, problems)?)),
    Some(DraftTime::Time { local, maybe_zone }) => Some(parse_time(
      local,
      maybe_zone.as_deref(),
      DraftField::Due,
      problems,
    )?),
    None => None,
  };
  let progress = match (draft.is_done, maybe_previous.map(|task| task.progress)) {
    (true, Some(previous)) if previous.is_done() => previous,
    (true, _) => TaskProgress::Completed { maybe_at: Some(now) },
    (false, Some(previous)) if !previous.is_done() => previous,
    (false, _) => TaskProgress::NeedsAction,
  };
  Some(EntryDetails::Task(TaskDetails {
    maybe_start,
    maybe_due,
    priority: TaskPriority::new(draft.priority),
    progress,
    assignees: draft.assignees.clone(),
  }))
}

fn parse_timing(timing: &DraftTiming, problems: &mut Vec<DraftProblem>) -> Option<EventTiming> {
  match timing {
    DraftTiming::AllDay { first_day, last_day } => {
      let first = parse_date(first_day, DraftField::Start, problems);
      let last = parse_date(last_day, DraftField::End, problems);
      let (first, last) = (first?, last?);
      if last < first {
        problems.push(DraftProblem::EndBeforeStart);
        return None;
      }
      let days = first.until(last).ok()?.get_days();
      Some(EventTiming::all_day(first, i64::from(days) + 1))
    },
    DraftTiming::Timed {
      start,
      end,
      maybe_zone,
    } => {
      let start = parse_time(start, maybe_zone.as_deref(), DraftField::Start, problems);
      let end = parse_time(end, maybe_zone.as_deref(), DraftField::End, problems);
      let (CalendarTime::Time(start), CalendarTime::Time(end)) = (start?, end?) else {
        return None;
      };
      if end.local < start.local {
        problems.push(DraftProblem::EndBeforeStart);
        return None;
      }
      Some(EventTiming::Timed { start, end })
    },
  }
}

fn parse_date(text: &str, field: DraftField, problems: &mut Vec<DraftProblem>) -> Option<Date> {
  match text.trim().parse::<Date>() {
    Ok(date) => Some(date),
    Err(_) => {
      problems.push(DraftProblem::InvalidTime { field });
      None
    },
  }
}

fn parse_time(
  text: &str,
  maybe_zone: Option<&str>,
  field: DraftField,
  problems: &mut Vec<DraftProblem>,
) -> Option<CalendarTime> {
  let local = match text.trim().parse::<DateTime>() {
    Ok(local) => local,
    Err(_) => {
      problems.push(DraftProblem::InvalidTime { field });
      return None;
    },
  };
  let zone = match maybe_zone.map(str::trim).filter(|zone| !zone.is_empty()) {
    None => TimeZoneRef::Floating,
    Some("UTC") => TimeZoneRef::Utc,
    Some(name) => match ZoneName::iana(name) {
      Some(zone) => TimeZoneRef::Named(zone),
      None => {
        if !problems.contains(&DraftProblem::UnknownZone) {
          problems.push(DraftProblem::UnknownZone);
        }
        return None;
      },
    },
  };
  Some(CalendarTime::Time(WallTime::new(local, zone)))
}

fn timing_draft(timing: &EventTiming) -> DraftTiming {
  match timing {
    EventTiming::AllDay { start, end } => DraftTiming::AllDay {
      first_day: start.to_string(),
      last_day: end.yesterday().unwrap_or(*start).max(*start).to_string(),
    },
    EventTiming::Timed { start, end } => DraftTiming::Timed {
      start: start.local.to_string(),
      end: end.local.to_string(),
      maybe_zone: wall_zone_text(start),
    },
  }
}

fn time_draft(time: &CalendarTime) -> DraftTime {
  match time {
    CalendarTime::Date(date) => DraftTime::Date {
      date: date.to_string(),
    },
    CalendarTime::Time(wall) => DraftTime::Time {
      local: wall.local.to_string(),
      maybe_zone: wall_zone_text(wall),
    },
  }
}

fn local_text(time: &CalendarTime) -> String {
  match time {
    CalendarTime::Date(date) => date.to_string(),
    CalendarTime::Time(wall) => wall.local.to_string(),
  }
}

fn zone_text(time: &CalendarTime) -> Option<String> {
  match time {
    CalendarTime::Date(_) => None,
    CalendarTime::Time(wall) => wall_zone_text(wall),
  }
}

fn wall_zone_text(wall: &WallTime) -> Option<String> {
  match &wall.zone {
    TimeZoneRef::Utc => Some("UTC".to_owned()),
    TimeZoneRef::Floating => None,
    TimeZoneRef::Named(name) => Some(name.as_str().to_owned()),
  }
}

fn non_empty(maybe_text: Option<&str>) -> Option<String> {
  maybe_text
    .map(str::trim)
    .filter(|text| !text.is_empty())
    .map(str::to_owned)
}

#[cfg(test)]
mod tests {
  use jiff::SignedDuration;
  use jiff::civil::date;

  use super::*;
  use crate::calendar::ical::Property;

  #[test]
  fn others_and_own_reminders_follow_the_sharing() {
    let space = serde_json::json!({ "kind": "team", "space_id": "7" });
    let personal = serde_json::json!({ "kind": "personal" });
    let nobody = serde_json::json!({ "kind": "mine", "people": [], "entries": "all" });
    let offered =
      serde_json::json!({ "kind": "mine", "people": [], "entries": "all", "team": { "level": "read" } });
    let with_me = serde_json::json!({ "kind": "with_me", "owner": "9" });
    // (scope, sharing, has others, has own reminders)
    for (scope, maybe_sharing, has_others, has_own_reminders) in [
      (&space, None, true, true),
      (&personal, None, false, false),
      (&personal, Some(&nobody), false, false),
      (&personal, Some(&offered), true, false),
      (&personal, Some(&with_me), true, true),
    ] {
      let calendar = calendar_view(scope, maybe_sharing);
      assert_eq!(calendar.has_others(), has_others, "{maybe_sharing:?}");
      assert_eq!(
        calendar.has_own_reminders(),
        has_own_reminders,
        "{maybe_sharing:?}"
      );
    }
  }

  #[test]
  fn reminder_rows_are_checked_with_the_rules() {
    let mut draft = timed_draft("Dentist");
    draft.reminders = vec![
      ReminderDraft::app_before_minutes(10),
      ReminderDraft {
        channel: teamcraft_proto::ReminderChannel::Email,
        when: super::super::reminder_draft::ReminderWhen::before_minutes(60),
      },
    ];
    // A save takes e-mail rows; the editor's check with e-mail off refuses the new one at its row.
    assert!(check_draft(&draft, 0).is_empty());
    let rules = ReminderRules {
      max_per_entry: 1,
      allows_email: false,
      maybe_email_unavailable: Some(teamcraft_proto::EmailReminderAvailability::NoMailServer),
    };
    assert_eq!(
      check_draft_with(&draft, 0, &rules, None),
      vec![
        DraftProblem::TooManyReminders { max: 1 },
        DraftProblem::InvalidReminder {
          index: 1,
          issue: ReminderProblem::EmailNotAllowed
        },
      ]
    );
  }

  #[test]
  fn a_new_event_takes_the_drafts_fields() {
    let entry = apply_draft(None, uid(), &timed_draft("Dentist"), now()).unwrap();
    assert_eq!(entry.title, "Dentist");
    assert_eq!(
      reminder_drafts(&entry),
      vec![ReminderDraft::app_before_minutes(10)]
    );
    let EntryDetails::Event(event) = &entry.details else {
      panic!("an event")
    };
    assert_eq!(event.timing.start().date(), date(2026, 12, 3));
    assert_eq!(draft_of(&entry), timed_draft("Dentist"));
  }

  #[test]
  fn an_edit_keeps_what_the_editor_does_not_show() {
    let mut entry = apply_draft(None, uid(), &timed_draft("Visit"), now()).unwrap();
    entry
      .extra_properties
      .push(Property::new("ATTENDEE", "mailto:someone@example.com"));
    let mut draft = draft_of(&entry);
    draft.title = "Customer visit".into();
    let edited = apply_draft(Some(&entry), uid(), &draft, now()).unwrap();
    assert_eq!(edited.extra_properties, entry.extra_properties);
    assert_eq!(edited.sequence, entry.sequence + 1);
  }

  #[test]
  fn every_problem_is_reported_in_field_order() {
    let draft = EntryDraft {
      title: " ".into(),
      maybe_timing: Some(DraftTiming::Timed {
        start: "2026-12-03T10:00".into(),
        end: "2026-12-03T09:00".into(),
        maybe_zone: Some("Europe/Berlin".into()),
      }),
      maybe_rule: Some("FREQ=SOMETIMES".into()),
      ..timed_draft("x")
    };
    assert_eq!(
      apply_draft(None, uid(), &draft, now()).unwrap_err(),
      vec![
        DraftProblem::EmptyTitle,
        DraftProblem::EndBeforeStart,
        DraftProblem::InvalidRule
      ]
    );
  }

  #[test]
  fn an_all_day_draft_counts_both_days() {
    let draft = EntryDraft {
      maybe_timing: Some(DraftTiming::AllDay {
        first_day: "2026-12-24".into(),
        last_day: "2026-12-26".into(),
      }),
      ..timed_draft("Holidays")
    };
    let entry = apply_draft(None, uid(), &draft, now()).unwrap();
    let EntryDetails::Event(event) = &entry.details else {
      panic!("an event")
    };
    assert_eq!(event.timing, EventTiming::all_day(date(2026, 12, 24), 3));
    assert_eq!(draft_of(&entry).maybe_timing, draft.maybe_timing);
  }

  #[test]
  fn a_task_done_is_stamped_once() {
    let draft = EntryDraft {
      kind: EntryKindView::Task,
      maybe_timing: None,
      maybe_due: Some(DraftTime::Date {
        date: "2026-12-04".into(),
      }),
      is_done: true,
      ..timed_draft("Send the report")
    };
    let entry = apply_draft(None, uid(), &draft, now()).unwrap();
    let again = apply_draft(Some(&entry), uid(), &draft, now() + SignedDuration::from_hours(1)).unwrap();
    assert_eq!(entry.details, again.details);
  }

  #[test]
  fn recurrence_keys_round_trip_to_their_instant() {
    let instant: Timestamp = "2026-11-02T08:00:00Z".parse().unwrap();
    let key = recurrence_key(&CalendarTime::Time(WallTime::utc(instant))).unwrap();
    assert_eq!(key, "20261102T080000Z");
    assert_eq!(recurrence_key_instant(&key, &TimeZone::UTC), Some(instant));
    let day = recurrence_key(&CalendarTime::Date(date(2026, 12, 24))).unwrap();
    assert_eq!(day, "20261224");
    assert!(recurrence_key_instant(&day, &TimeZone::UTC).is_some());
    assert_eq!(recurrence_key_instant("garbage", &TimeZone::UTC), None);
  }

  fn timed_draft(title: &str) -> EntryDraft {
    EntryDraft {
      kind: EntryKindView::Event,
      title: title.into(),
      maybe_location: None,
      maybe_description: None,
      maybe_color: None,
      maybe_timing: Some(DraftTiming::Timed {
        start: "2026-12-03T09:00:00".into(),
        end: "2026-12-03T09:30:00".into(),
        maybe_zone: Some("Europe/Berlin".into()),
      }),
      maybe_due: None,
      priority: 0,
      is_done: false,
      assignees: Vec::new(),
      show_as: ShowAsView::Busy,
      reminders: vec![ReminderDraft::app_before_minutes(10)],
      maybe_rule: None,
      maybe_meeting: None,
    }
  }

  fn uid() -> EntryUid {
    EntryUid::from(CalendarEventId::from_bytes([7; 16]))
  }

  fn now() -> Timestamp {
    "2026-12-03T08:00:00Z".parse().unwrap()
  }

  fn calendar_view(scope: &serde_json::Value, maybe_sharing: Option<&serde_json::Value>) -> CalendarView {
    serde_json::from_value(serde_json::json!({
      "id": "1", "scope": scope, "name": "Calendar A", "protection": "encrypted", "is_default": false,
      "is_archived": false, "is_hidden": false, "can_manage": false, "can_write": true, "sync": "synced",
      "pending_writes": 0, "failed_writes": 0, "sharing": maybe_sharing,
    }))
    .unwrap()
  }
}
