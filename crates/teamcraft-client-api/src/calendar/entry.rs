//! The entries of a calendar (docs/calendar.md §4.3): events (`VEVENT`) and tasks (`VTODO`), one
//! model for both. An entry is a series (or single entry) or an occurrence override of one, keyed by
//! its `RECURRENCE-ID`. Everything the model doesn't know (attendees, `X-…` properties of other
//! tools, alarm properties it doesn't read) is kept and written back unchanged.

use jiff::{SignedDuration, Timestamp};
use teamcraft_proto::{CalendarEventId, MeetingId, ReminderChannel, UserId};

use super::ical::{Component, Property};
use super::rrule::RecurrenceRule;
use super::time::CalendarTime;

/// The property naming an entry's creator in a team or whole-team calendar (docs/calendar.md
/// §4.2b), kept with the other properties this version reads as they came.
pub const CREATED_BY_PROPERTY: &str = "X-TEAMCRAFT-CREATED-BY";

/// One `VEVENT` or `VTODO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEntry {
  pub uid: EntryUid,
  /// The occurrence of the series this entry overrides (`RECURRENCE-ID`); `None` for the series
  /// itself or a single entry.
  pub maybe_recurrence_id: Option<CalendarTime>,
  /// `SEQUENCE`: raised on every change other clients should notice.
  pub sequence: u32,
  pub title: String,
  pub maybe_location: Option<String>,
  /// Markdown, like messages.
  pub maybe_description: Option<String>,
  /// RFC 7986 `COLOR`: a CSS colour name or `#rrggbb`.
  pub maybe_color: Option<String>,
  pub reminders: Vec<Reminder>,
  pub recurrence: Recurrence,
  /// The meeting record (docs/meetings.md) this entry is for.
  pub maybe_meeting: Option<MeetingId>,
  pub details: EntryDetails,
  /// Properties this version doesn't model, in their original order. `ATTENDEE` and `ORGANIZER`
  /// are among them until meetings become events (#2552).
  pub extra_properties: Vec<Property>,
  /// Sub-components this version doesn't model (alarms without a readable trigger among them).
  pub extra_components: Vec<Component>,
}

/// An entry's `UID`. Entries made by TeamCraft use their [`CalendarEventId`]; entries from other
/// tools (CalDAV, imports) keep theirs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryUid(String);

/// What differs between an event and a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryDetails {
  Event(EventDetails),
  Task(TaskDetails),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDetails {
  pub timing: EventTiming,
  pub show_as: ShowAs,
  pub status: EventStatus,
}

/// When an event takes place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventTiming {
  /// Whole days, `end` exclusive (`DTEND;VALUE=DATE`): a one-day event ends the next day.
  AllDay {
    start: jiff::civil::Date,
    end: jiff::civil::Date,
  },
  /// From a wall-clock time to another; each may have its own zone (a flight).
  Timed {
    start: super::time::WallTime,
    end: super::time::WallTime,
  },
}

/// "Show as" (docs/calendar.md §10.2): how the event counts for free/busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShowAs {
  Busy,
  Tentative,
  Free,
  OutOfOffice,
}

/// `STATUS` of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventStatus {
  Confirmed,
  Tentative,
  /// A cancelled event, or a cancelled occurrence of a series (an override).
  Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskDetails {
  pub maybe_start: Option<CalendarTime>,
  pub maybe_due: Option<CalendarTime>,
  pub priority: TaskPriority,
  pub progress: TaskProgress,
  /// Members of the space the task is assigned to (team calendars, docs/calendar.md §4.3).
  pub assignees: Vec<UserId>,
}

/// `PRIORITY`: 0 undefined, 1 highest … 9 lowest (RFC 5545 §3.8.1.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct TaskPriority(u8);

/// Where a task stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskProgress {
  NeedsAction,
  InProcess,
  /// Done, at this instant if known (`COMPLETED`).
  Completed {
    maybe_at: Option<Timestamp>,
  },
  Cancelled,
}

/// A reminder (`VALARM`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
  /// `ACTION`: `DISPLAY` and `AUDIO` are [`ReminderChannel::App`], `EMAIL` is
  /// [`ReminderChannel::Email`]; any other action is kept as [`ReminderChannel::Unknown`] with its
  /// name and never fires.
  pub channel: ReminderChannel,
  pub trigger: ReminderTrigger,
  /// The alarm's other properties (`DESCRIPTION`, `REPEAT`, an `AUDIO` action, …), kept for the
  /// round trip.
  pub extra_properties: Vec<Property>,
}

/// When a reminder fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReminderTrigger {
  /// Relative to the start (negative: before), or for a task its start or due time.
  RelativeToStart(SignedDuration),
  /// Relative to the end, or for a task its due time (`RELATED=END`).
  RelativeToEnd(SignedDuration),
  At(Timestamp),
}

/// How an entry repeats. Occurrence overrides are separate entries.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recurrence {
  pub maybe_rule: Option<RecurrenceRule>,
  /// Extra occurrences (`RDATE`).
  pub extra_dates: Vec<CalendarTime>,
  /// Left-out occurrences (`EXDATE`).
  pub excluded_dates: Vec<CalendarTime>,
}

impl CalendarEntry {
  /// Who created the entry, as its payload names (docs/calendar.md §4.2b): what a calendar with
  /// the edit rule "creator and admins" holds later writers to.
  pub fn maybe_created_by(&self) -> Option<UserId> {
    self
      .extra_properties
      .iter()
      .find(|property| property.name == CREATED_BY_PROPERTY)
      .and_then(|property| property.value.parse().ok())
  }

  /// Names `user` as the entry's creator, replacing any earlier name.
  pub fn set_created_by(&mut self, user: UserId) {
    self
      .extra_properties
      .retain(|property| property.name != CREATED_BY_PROPERTY);
    self
      .extra_properties
      .push(Property::new(CREATED_BY_PROPERTY, user.to_string()));
  }

  /// A new single event.
  pub fn event(uid: EntryUid, title: impl Into<String>, timing: EventTiming) -> Self {
    Self::with_details(
      uid,
      title.into(),
      EntryDetails::Event(EventDetails {
        timing,
        show_as: ShowAs::Busy,
        status: EventStatus::Confirmed,
      }),
    )
  }

  /// A new task without dates.
  pub fn task(uid: EntryUid, title: impl Into<String>) -> Self {
    Self::with_details(
      uid,
      title.into(),
      EntryDetails::Task(TaskDetails {
        maybe_start: None,
        maybe_due: None,
        priority: TaskPriority::default(),
        progress: TaskProgress::NeedsAction,
        assignees: Vec::new(),
      }),
    )
  }

  pub fn is_task(&self) -> bool {
    matches!(self.details, EntryDetails::Task(_))
  }

  pub fn is_recurring(&self) -> bool {
    self.recurrence.maybe_rule.is_some() || !self.recurrence.extra_dates.is_empty()
  }

  /// Whether this entry (or occurrence) is called off: a cancelled event, a cancelled task.
  pub fn is_cancelled(&self) -> bool {
    match &self.details {
      EntryDetails::Event(event) => event.status == EventStatus::Cancelled,
      EntryDetails::Task(task) => task.progress == TaskProgress::Cancelled,
    }
  }

  /// The time recurrence counts from: an event's start; a task's start, else its due time.
  pub fn anchor(&self) -> Option<CalendarTime> {
    match &self.details {
      EntryDetails::Event(event) => Some(event.timing.start()),
      EntryDetails::Task(task) => task.maybe_start.clone().or_else(|| task.maybe_due.clone()),
    }
  }

  fn with_details(uid: EntryUid, title: String, details: EntryDetails) -> Self {
    Self {
      uid,
      maybe_recurrence_id: None,
      sequence: 0,
      title,
      maybe_location: None,
      maybe_description: None,
      maybe_color: None,
      reminders: Vec::new(),
      recurrence: Recurrence::default(),
      maybe_meeting: None,
      details,
      extra_properties: Vec::new(),
      extra_components: Vec::new(),
    }
  }
}

impl EntryUid {
  /// A UID as it came from iCalendar text; empty ones are refused.
  pub fn new(uid: impl Into<String>) -> Option<Self> {
    let uid = uid.into();
    (!uid.is_empty()).then_some(Self(uid))
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }

  /// The TeamCraft event ID, when the UID is one.
  pub fn event_id(&self) -> Option<CalendarEventId> {
    CalendarEventId::parse(&self.0).ok()
  }
}

impl From<CalendarEventId> for EntryUid {
  fn from(id: CalendarEventId) -> Self {
    Self(id.to_string())
  }
}

impl EventTiming {
  /// Whole days from `start`, at least one.
  pub fn all_day(start: jiff::civil::Date, days: i64) -> Self {
    EventTiming::AllDay {
      start,
      end: super::time::add_days(start, days.max(1)).unwrap_or(start),
    }
  }

  pub fn start(&self) -> CalendarTime {
    match self {
      EventTiming::AllDay { start, .. } => CalendarTime::Date(*start),
      EventTiming::Timed { start, .. } => CalendarTime::Time(start.clone()),
    }
  }

  pub fn end(&self) -> CalendarTime {
    match self {
      EventTiming::AllDay { end, .. } => CalendarTime::Date(*end),
      EventTiming::Timed { end, .. } => CalendarTime::Time(end.clone()),
    }
  }

  pub fn is_all_day(&self) -> bool {
    matches!(self, EventTiming::AllDay { .. })
  }
}

impl TaskPriority {
  pub const UNDEFINED: Self = Self(0);
  pub const HIGH: Self = Self(1);
  pub const MEDIUM: Self = Self(5);
  pub const LOW: Self = Self(9);

  /// A `PRIORITY` value; out of range is undefined.
  pub fn new(value: u8) -> Self {
    if value <= 9 { Self(value) } else { Self(0) }
  }

  pub fn value(self) -> u8 {
    self.0
  }
}

impl TaskProgress {
  pub fn is_done(&self) -> bool {
    matches!(self, TaskProgress::Completed { .. } | TaskProgress::Cancelled)
  }
}

impl Reminder {
  /// A reminder on `channel` at `trigger`.
  pub fn new(channel: ReminderChannel, trigger: ReminderTrigger) -> Self {
    Self {
      channel,
      trigger,
      extra_properties: Vec::new(),
    }
  }

  /// A display reminder `before` the start.
  pub fn before_start(before: SignedDuration) -> Self {
    Self::new(
      ReminderChannel::App,
      ReminderTrigger::RelativeToStart(-before.abs()),
    )
  }

  /// Whether the user's devices show it (the reminder planner only plans these).
  pub fn is_app(&self) -> bool {
    self.channel == ReminderChannel::App
  }
}
