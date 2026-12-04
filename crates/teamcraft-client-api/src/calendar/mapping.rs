//! iCalendar text ↔ calendar entries. One calendar object (a payload, a CalDAV resource) is a
//! `VCALENDAR` with the entries of one `UID`: the series and its occurrence overrides. What the
//! model doesn't know is kept, so `parse → write → parse` gives the same entries.
//!
//! Not done here: `VTIMEZONE` blocks for the IANA zones TeamCraft writes (most tools resolve IANA
//! `TZID`s themselves; the CalDAV step adds them for those that don't), `RANGE=THISANDFUTURE` on a
//! `RECURRENCE-ID` (read as a single occurrence).

use jiff::Timestamp;
use jiff::tz::TimeZone;
use teamcraft_proto::{CalendarOccurrenceKey, MeetingId, ReminderChannel, UserId};

use super::entry::{
  CalendarEntry, EntryDetails, EntryUid, EventDetails, EventStatus, EventTiming, Recurrence, Reminder,
  ReminderTrigger, ShowAs, TaskDetails, TaskPriority, TaskProgress,
};
use super::ical::{Component, IcalError, ParseLimits, Property, escape_text, parse};
use super::rrule::RecurrenceRule;
use super::time::{
  CalendarTime, TimeZoneRef, WallTime, ZoneName, add_days, format_date, format_date_time, format_duration,
  parse_date, parse_date_time, parse_duration,
};

const PRODUCT_ID: &str = "-//TeamCraft//Calendar//EN";
/// The meeting record an entry belongs to (docs/calendar.md §6.1).
const MEETING_PROPERTY: &str = "X-TEAMCRAFT-MEETING";
/// A member a task is assigned to (docs/calendar.md §4.3), one property per member.
const ASSIGNEE_PROPERTY: &str = "X-TEAMCRAFT-ASSIGNEE";
/// Outlook's busy status, read by most tools; carries "tentative" and "out of office".
const BUSY_STATUS_PROPERTY: &str = "X-MICROSOFT-CDO-BUSYSTATUS";
/// Calendar-level properties written by this module itself.
const OWN_CALENDAR_PROPERTIES: [&str; 3] = ["VERSION", "PRODID", "CALSCALE"];

/// The entries of one `UID` and what their calendar carries besides.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalendarObject {
  /// The series (if any) first, then the overrides.
  pub entries: Vec<CalendarEntry>,
  /// `VTIMEZONE` blocks as they came, for zones that aren't IANA names.
  pub time_zones: Vec<Component>,
  /// Other calendar-level properties (`METHOD`, `X-WR-…`).
  pub extra_properties: Vec<Property>,
  /// Other top-level components (`VJOURNAL`, `VFREEBUSY`, `X-…`).
  pub extra_components: Vec<Component>,
}

impl CalendarObject {
  /// One entry in a calendar of its own.
  pub fn single(entry: CalendarEntry) -> Self {
    Self {
      entries: vec![entry],
      ..Self::default()
    }
  }

  /// Parses a calendar object. All entries must share one `UID`, at most one is the series.
  pub fn parse(text: &str, limits: &ParseLimits) -> Result<Self, IcalError> {
    let root = parse(text, limits)?;
    if root.name != "VCALENDAR" {
      return Err(IcalError::Invalid("not a VCALENDAR"));
    }
    let mut object = Self::default();
    for property in root.properties {
      if !OWN_CALENDAR_PROPERTIES.contains(&property.name.as_str()) {
        object.extra_properties.push(property);
      }
    }
    for component in root.components {
      match component.name.as_str() {
        "VEVENT" | "VTODO" => object.entries.push(entry_from_component(&component)?),
        "VTIMEZONE" => object.time_zones.push(component),
        _ => object.extra_components.push(component),
      }
    }
    if object.entries.is_empty() {
      return Err(IcalError::Invalid("no VEVENT or VTODO"));
    }
    if object
      .entries
      .iter()
      .any(|entry| entry.uid != object.entries[0].uid)
    {
      return Err(IcalError::Invalid("entries with different UIDs"));
    }
    if object
      .entries
      .iter()
      .filter(|entry| entry.maybe_recurrence_id.is_none())
      .count()
      > 1
    {
      return Err(IcalError::Invalid("more than one series"));
    }
    object
      .entries
      .sort_by_key(|entry| entry.maybe_recurrence_id.is_some());
    Ok(object)
  }

  /// The `VCALENDAR` text, CRLF line endings, folded lines.
  pub fn to_ical(&self) -> String {
    let mut root = Component::new("VCALENDAR");
    root.properties.push(Property::new("VERSION", "2.0"));
    root.properties.push(Property::new("PRODID", PRODUCT_ID));
    root.properties.push(Property::new("CALSCALE", "GREGORIAN"));
    root.properties.extend(self.extra_properties.iter().cloned());
    root.components.extend(self.time_zones.iter().cloned());
    root
      .components
      .extend(self.entries.iter().map(entry_to_component));
    root.components.extend(self.extra_components.iter().cloned());
    root.to_ical()
  }

  /// The series, if the object has one.
  pub fn series(&self) -> Option<&CalendarEntry> {
    self
      .entries
      .iter()
      .find(|entry| entry.maybe_recurrence_id.is_none())
  }

  /// The occurrence overrides.
  pub fn overrides(&self) -> impl Iterator<Item = &CalendarEntry> {
    self
      .entries
      .iter()
      .filter(|entry| entry.maybe_recurrence_id.is_some())
  }
}

impl CalendarEntry {
  /// Sets `DTSTAMP` (when this version of the entry was made); the caller passes its clock.
  pub fn set_stamp(&mut self, now: Timestamp) {
    self
      .extra_properties
      .retain(|property| property.name != "DTSTAMP");
    self.extra_properties.insert(
      0,
      Property::new("DTSTAMP", format_date_time(TimeZone::UTC.to_datetime(now), true)),
    );
  }
}

/// A `VEVENT` or `VTODO` as an entry.
pub fn entry_from_component(component: &Component) -> Result<CalendarEntry, IcalError> {
  let is_task = match component.name.as_str() {
    "VEVENT" => false,
    "VTODO" => true,
    _ => return Err(IcalError::Invalid("not a VEVENT or VTODO")),
  };
  let mut reader = Reader::default();
  let uid = reader
    .take(component, "UID")
    .and_then(|property| EntryUid::new(property.text()))
    .ok_or(IcalError::Invalid("missing UID"))?;
  let maybe_start = reader.time(component, "DTSTART")?;
  let details = if is_task {
    EntryDetails::Task(task_details(component, &mut reader, maybe_start)?)
  } else {
    let start = maybe_start.ok_or(IcalError::Invalid("VEVENT without DTSTART"))?;
    EntryDetails::Event(event_details(component, &mut reader, start)?)
  };
  let mut entry = CalendarEntry {
    uid,
    maybe_recurrence_id: reader.time(component, "RECURRENCE-ID")?,
    sequence: reader
      .parsed(component, "SEQUENCE", |text| text.trim().parse().ok())
      .unwrap_or(0),
    title: reader.text(component, "SUMMARY").unwrap_or_default(),
    maybe_location: reader.text(component, "LOCATION"),
    maybe_description: reader.text(component, "DESCRIPTION"),
    maybe_color: reader.text(component, "COLOR"),
    reminders: Vec::new(),
    recurrence: recurrence(component, &mut reader),
    maybe_meeting: reader.parsed(component, MEETING_PROPERTY, |text| {
      text.trim().parse::<MeetingId>().ok()
    }),
    details,
    extra_properties: Vec::new(),
    extra_components: Vec::new(),
  };
  for child in &component.components {
    match reminder_from_alarm(child) {
      Some(reminder) => entry.reminders.push(reminder),
      None => entry.extra_components.push(child.clone()),
    }
  }
  entry.extra_properties = component
    .properties
    .iter()
    .enumerate()
    .filter(|(index, _)| !reader.used.contains(index))
    .map(|(_, property)| property.clone())
    .collect();
  Ok(entry)
}

/// An entry as a `VEVENT` or `VTODO`.
pub fn entry_to_component(entry: &CalendarEntry) -> Component {
  let mut component = Component::new(if entry.is_task() { "VTODO" } else { "VEVENT" });
  let properties = &mut component.properties;
  properties.push(Property::new("UID", escape_text(entry.uid.as_str())));
  if let Some(recurrence_id) = &entry.maybe_recurrence_id {
    properties.push(time_property("RECURRENCE-ID", recurrence_id));
  }
  if entry.sequence > 0 {
    properties.push(Property::new("SEQUENCE", entry.sequence.to_string()));
  }
  properties.push(Property::new("SUMMARY", escape_text(&entry.title)));
  match &entry.details {
    EntryDetails::Event(event) => push_event(properties, event),
    EntryDetails::Task(task) => push_task(properties, task),
  }
  for (name, maybe_value) in [
    ("LOCATION", &entry.maybe_location),
    ("DESCRIPTION", &entry.maybe_description),
    ("COLOR", &entry.maybe_color),
  ] {
    if let Some(value) = maybe_value {
      properties.push(Property::new(name, escape_text(value)));
    }
  }
  if let Some(rule) = &entry.recurrence.maybe_rule {
    properties.push(Property::new("RRULE", rule.to_ical()));
  }
  for date in &entry.recurrence.extra_dates {
    properties.push(time_property("RDATE", date));
  }
  for date in &entry.recurrence.excluded_dates {
    properties.push(time_property("EXDATE", date));
  }
  if let Some(meeting) = entry.maybe_meeting {
    properties.push(Property::new(MEETING_PROPERTY, meeting.to_string()));
  }
  properties.extend(entry.extra_properties.iter().cloned());
  for reminder in &entry.reminders {
    component
      .components
      .push(alarm_from_reminder(reminder, &entry.title));
  }
  component
    .components
    .extend(entry.extra_components.iter().cloned());
  component
}

/// Remembers which properties the model took, so the rest is kept.
#[derive(Default)]
struct Reader {
  used: Vec<usize>,
}

impl Reader {
  /// The first property `name`, marked as taken.
  fn take<'c>(&mut self, component: &'c Component, name: &str) -> Option<&'c Property> {
    let (index, property) = component
      .properties
      .iter()
      .enumerate()
      .find(|(_, property)| property.name == name)?;
    self.used.push(index);
    Some(property)
  }

  fn text(&mut self, component: &Component, name: &str) -> Option<String> {
    self.take(component, name).map(Property::text)
  }

  /// A property read by `parse`; one that doesn't parse stays unread (kept as it came).
  fn parsed<T>(&mut self, component: &Component, name: &str, parse: impl Fn(&str) -> Option<T>) -> Option<T> {
    let (index, value) = component
      .properties
      .iter()
      .enumerate()
      .filter(|(_, property)| property.name == name)
      .find_map(|(index, property)| parse(&property.value).map(|value| (index, value)))?;
    self.used.push(index);
    Some(value)
  }

  /// A date or date-time property; a malformed one is an error (the entry can't be placed).
  fn time(&mut self, component: &Component, name: &str) -> Result<Option<CalendarTime>, IcalError> {
    match self.take(component, name) {
      None => Ok(None),
      Some(property) => time_value(property, &property.value)
        .map(Some)
        .ok_or(IcalError::Invalid("malformed date or time")),
    }
  }

  /// Every value of every property `name` (`RDATE`, `EXDATE`); properties with a value this model
  /// can't hold (periods) stay unread.
  fn times(&mut self, component: &Component, name: &str) -> Vec<CalendarTime> {
    let mut out = Vec::new();
    for (index, property) in component.properties.iter().enumerate() {
      if property.name != name || property.parameter("VALUE") == Some("PERIOD") {
        continue;
      }
      let values: Option<Vec<CalendarTime>> = property
        .value
        .split(',')
        .map(|value| time_value(property, value.trim()))
        .collect();
      if let Some(values) = values {
        self.used.push(index);
        out.extend(values);
      }
    }
    out
  }
}

fn event_details(
  component: &Component,
  reader: &mut Reader,
  start: CalendarTime,
) -> Result<EventDetails, IcalError> {
  let maybe_end = reader.time(component, "DTEND")?;
  let maybe_duration = if maybe_end.is_none() {
    reader.parsed(component, "DURATION", |text| parse_duration(text.trim()))
  } else {
    None
  };
  let timing = match start {
    CalendarTime::Date(start) => {
      let end = match (maybe_end, maybe_duration) {
        (Some(CalendarTime::Date(end)), _) => end,
        (None, Some(duration)) => add_days(start, duration.as_secs() / 86_400).unwrap_or(start),
        _ => start,
      };
      let end = if end > start {
        end
      } else {
        add_days(start, 1).unwrap_or(start)
      };
      EventTiming::AllDay { start, end }
    },
    CalendarTime::Time(start) => {
      let end = match (maybe_end, maybe_duration) {
        (Some(CalendarTime::Time(end)), _) => end,
        (None, Some(duration)) => end_after(&start, duration),
        _ => start.clone(),
      };
      // An end before the start (bad data from another tool) is read as a zero-length event.
      let end = match (
        start.to_timestamp(&TimeZone::UTC),
        end.to_timestamp(&TimeZone::UTC),
      ) {
        (Some(from), Some(to)) if to < from => start.clone(),
        _ => end,
      };
      EventTiming::Timed { start, end }
    },
  };
  let busy_status = reader.text(component, BUSY_STATUS_PROPERTY);
  let is_transparent = reader
    .text(component, "TRANSP")
    .is_some_and(|value| value.eq_ignore_ascii_case("TRANSPARENT"));
  let show_as = match busy_status.as_deref().map(str::to_ascii_uppercase).as_deref() {
    Some("TENTATIVE") => ShowAs::Tentative,
    Some("OOF") => ShowAs::OutOfOffice,
    Some("FREE") => ShowAs::Free,
    _ if is_transparent => ShowAs::Free,
    _ => ShowAs::Busy,
  };
  let status = match reader
    .text(component, "STATUS")
    .map(|text| text.to_ascii_uppercase())
    .as_deref()
  {
    Some("CANCELLED") => EventStatus::Cancelled,
    Some("TENTATIVE") => EventStatus::Tentative,
    _ => EventStatus::Confirmed,
  };
  Ok(EventDetails {
    timing,
    show_as,
    status,
  })
}

fn task_details(
  component: &Component,
  reader: &mut Reader,
  maybe_start: Option<CalendarTime>,
) -> Result<TaskDetails, IcalError> {
  let mut maybe_due = reader.time(component, "DUE")?;
  if maybe_due.is_none()
    && let Some(CalendarTime::Time(start)) = &maybe_start
    && let Some(duration) = reader.parsed(component, "DURATION", |text| parse_duration(text.trim()))
  {
    maybe_due = Some(CalendarTime::Time(end_after(start, duration)));
  }
  let maybe_completed_at = reader.parsed(component, "COMPLETED", |text| {
    match parse_date_time(text.trim()) {
      Some((local, true)) => TimeZone::UTC.to_timestamp(local).ok(),
      _ => None,
    }
  });
  let progress = match reader
    .text(component, "STATUS")
    .map(|text| text.to_ascii_uppercase())
    .as_deref()
  {
    Some("COMPLETED") => TaskProgress::Completed {
      maybe_at: maybe_completed_at,
    },
    Some("CANCELLED") => TaskProgress::Cancelled,
    Some("IN-PROCESS") => TaskProgress::InProcess,
    _ if maybe_completed_at.is_some() => TaskProgress::Completed {
      maybe_at: maybe_completed_at,
    },
    _ => TaskProgress::NeedsAction,
  };
  let priority = reader
    .parsed(component, "PRIORITY", |text| {
      text.trim().parse::<u8>().ok().filter(|value| *value <= 9)
    })
    .map(TaskPriority::new)
    .unwrap_or_default();
  let mut assignees = Vec::new();
  for (index, property) in component.properties.iter().enumerate() {
    if property.name == ASSIGNEE_PROPERTY
      && let Ok(user) = property.value.trim().parse::<UserId>()
    {
      reader.used.push(index);
      if !assignees.contains(&user) {
        assignees.push(user);
      }
    }
  }
  Ok(TaskDetails {
    maybe_start,
    maybe_due,
    priority,
    progress,
    assignees,
  })
}

fn recurrence(component: &Component, reader: &mut Reader) -> Recurrence {
  Recurrence {
    // A rule that doesn't parse is kept as it came and the entry doesn't repeat.
    maybe_rule: reader.parsed(component, "RRULE", |text| RecurrenceRule::parse(text.trim()).ok()),
    extra_dates: reader.times(component, "RDATE"),
    excluded_dates: reader.times(component, "EXDATE"),
  }
}

/// A `VALARM` this model holds as a reminder: one with a readable trigger. `DISPLAY`, `AUDIO` (or
/// no action) is an app reminder, `EMAIL` an e-mail reminder; other actions are kept by name.
fn reminder_from_alarm(alarm: &Component) -> Option<Reminder> {
  if alarm.name != "VALARM" {
    return None;
  }
  let action = alarm
    .property("ACTION")
    .map(|property| property.value.trim().to_ascii_uppercase());
  let channel = match action.as_deref() {
    None | Some("DISPLAY" | "AUDIO") => ReminderChannel::App,
    Some("EMAIL") => ReminderChannel::Email,
    Some(other) => ReminderChannel::Unknown(other.to_owned()),
  };
  let trigger_property = alarm.property("TRIGGER")?;
  let trigger = if trigger_property.parameter("VALUE") == Some("DATE-TIME") {
    let (local, is_utc) = parse_date_time(trigger_property.value.trim())?;
    if !is_utc {
      return None;
    }
    ReminderTrigger::At(TimeZone::UTC.to_timestamp(local).ok()?)
  } else {
    let offset = parse_duration(trigger_property.value.trim())?;
    match trigger_property.parameter("RELATED") {
      Some(related) if related.eq_ignore_ascii_case("END") => ReminderTrigger::RelativeToEnd(offset),
      _ => ReminderTrigger::RelativeToStart(offset),
    }
  };
  // The action is the channel; only an `AUDIO` action stays as it came (the app plays its sound).
  let is_audio = action.as_deref() == Some("AUDIO");
  let extra_properties = alarm
    .properties
    .iter()
    .filter(|property| property.name != "TRIGGER" && (is_audio || property.name != "ACTION"))
    .cloned()
    .collect();
  Some(Reminder {
    channel,
    trigger,
    extra_properties,
  })
}

fn alarm_from_reminder(reminder: &Reminder, title: &str) -> Component {
  let mut alarm = Component::new("VALARM");
  let trigger = match reminder.trigger {
    ReminderTrigger::RelativeToStart(offset) => Property::new("TRIGGER", format_duration(offset)),
    ReminderTrigger::RelativeToEnd(offset) => {
      Property::new("TRIGGER", format_duration(offset)).with_parameter("RELATED", "END")
    },
    ReminderTrigger::At(instant) => Property::new(
      "TRIGGER",
      format_date_time(TimeZone::UTC.to_datetime(instant), true),
    )
    .with_parameter("VALUE", "DATE-TIME"),
  };
  alarm.properties.push(trigger);
  let has = |name: &str| {
    reminder
      .extra_properties
      .iter()
      .any(|property| property.name == name)
  };
  // A kept `AUDIO` action of an app reminder wins; otherwise the channel names the action.
  let keeps_action = reminder.is_app() && has("ACTION");
  if !keeps_action {
    let action = match &reminder.channel {
      ReminderChannel::App => "DISPLAY",
      ReminderChannel::Email => "EMAIL",
      ReminderChannel::Unknown(action) => action.as_str(),
    };
    alarm.properties.push(Property::new("ACTION", action));
  }
  if !has("DESCRIPTION") {
    alarm
      .properties
      .push(Property::new("DESCRIPTION", escape_text(title)));
  }
  // RFC 5545 §3.6.6: an e-mail alarm has a subject. The recipient is always the account's own
  // address (the server decides), so no `ATTENDEE` is written.
  if reminder.channel == ReminderChannel::Email && !has("SUMMARY") {
    alarm
      .properties
      .push(Property::new("SUMMARY", escape_text(title)));
  }
  alarm.properties.extend(
    reminder
      .extra_properties
      .iter()
      .filter(|property| keeps_action || property.name != "ACTION")
      .cloned(),
  );
  alarm
}

fn push_event(properties: &mut Vec<Property>, event: &EventDetails) {
  properties.push(time_property("DTSTART", &event.timing.start()));
  properties.push(time_property("DTEND", &event.timing.end()));
  let (transparency, maybe_busy_status) = match event.show_as {
    ShowAs::Busy => ("OPAQUE", None),
    ShowAs::Tentative => ("OPAQUE", Some("TENTATIVE")),
    ShowAs::Free => ("TRANSPARENT", None),
    ShowAs::OutOfOffice => ("OPAQUE", Some("OOF")),
  };
  properties.push(Property::new("TRANSP", transparency));
  if let Some(busy_status) = maybe_busy_status {
    properties.push(Property::new(BUSY_STATUS_PROPERTY, busy_status));
  }
  let status = match event.status {
    EventStatus::Confirmed => "CONFIRMED",
    EventStatus::Tentative => "TENTATIVE",
    EventStatus::Cancelled => "CANCELLED",
  };
  properties.push(Property::new("STATUS", status));
}

fn push_task(properties: &mut Vec<Property>, task: &TaskDetails) {
  if let Some(start) = &task.maybe_start {
    properties.push(time_property("DTSTART", start));
  }
  if let Some(due) = &task.maybe_due {
    properties.push(time_property("DUE", due));
  }
  if task.priority != TaskPriority::UNDEFINED {
    properties.push(Property::new("PRIORITY", task.priority.value().to_string()));
  }
  let status = match task.progress {
    TaskProgress::NeedsAction => "NEEDS-ACTION",
    TaskProgress::InProcess => "IN-PROCESS",
    TaskProgress::Completed { .. } => "COMPLETED",
    TaskProgress::Cancelled => "CANCELLED",
  };
  properties.push(Property::new("STATUS", status));
  if let TaskProgress::Completed { maybe_at: Some(at) } = task.progress {
    properties.push(Property::new(
      "COMPLETED",
      format_date_time(TimeZone::UTC.to_datetime(at), true),
    ));
  }
  for assignee in &task.assignees {
    properties.push(Property::new(ASSIGNEE_PROPERTY, assignee.to_string()));
  }
}

/// A date or time with the property's `VALUE` and `TZID`.
fn time_value(property: &Property, value: &str) -> Option<CalendarTime> {
  if property.parameter("VALUE") == Some("DATE") || value.len() == 8 {
    return parse_date(value).map(CalendarTime::Date);
  }
  let (local, is_utc) = parse_date_time(value)?;
  let zone = if is_utc {
    TimeZoneRef::Utc
  } else {
    match property.parameter("TZID") {
      Some(tzid) if !tzid.is_empty() => TimeZoneRef::Named(ZoneName::from_tzid(tzid)),
      _ => TimeZoneRef::Floating,
    }
  };
  Some(CalendarTime::Time(WallTime::new(local, zone)))
}

fn time_property(name: &str, time: &CalendarTime) -> Property {
  match time {
    CalendarTime::Date(date) => Property::new(name, format_date(*date)).with_parameter("VALUE", "DATE"),
    CalendarTime::Time(wall) => match &wall.zone {
      TimeZoneRef::Utc => Property::new(name, format_date_time(wall.local, true)),
      TimeZoneRef::Floating => Property::new(name, format_date_time(wall.local, false)),
      TimeZoneRef::Named(zone) => {
        Property::new(name, format_date_time(wall.local, false)).with_parameter("TZID", zone.as_str())
      },
    },
  }
}

/// The wall-clock end `duration` after `start`, in the start's zone.
fn end_after(start: &WallTime, duration: jiff::SignedDuration) -> WallTime {
  let zone = start.zone.time_zone(&TimeZone::UTC);
  match start
    .to_timestamp(&TimeZone::UTC)
    .and_then(|from| from.checked_add(duration).ok())
  {
    Some(end) => WallTime::new(zone.to_datetime(end), start.zone.clone()),
    None => start.clone(),
  }
}

/// The occurrence key of an override in a server-readable calendar (docs/calendar.md §4): its
/// `RECURRENCE-ID` as iCalendar text, a timed one as its UTC instant so the key doesn't depend on
/// how the zone was written. `None` for a time outside the representable range.
pub fn plain_occurrence_key(recurrence_id: &CalendarTime) -> Option<CalendarOccurrenceKey> {
  let text = match recurrence_id {
    CalendarTime::Date(date) => format_date(*date),
    CalendarTime::Time(wall) if wall.zone == TimeZoneRef::Floating => format_date_time(wall.local, false),
    CalendarTime::Time(wall) => {
      let instant = wall.to_timestamp(&TimeZone::UTC)?;
      format_date_time(TimeZone::UTC.to_datetime(instant), true)
    },
  };
  CalendarOccurrenceKey::parse(&text).ok()
}

#[cfg(test)]
mod tests {
  use jiff::SignedDuration;
  use jiff::civil::date;

  use super::*;

  const OUTLOOK_STYLE: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//Example Corp//Example Client//EN\r
X-WR-CALNAME:Work\r
BEGIN:VTIMEZONE\r
TZID:Custom Standard Time\r
BEGIN:STANDARD\r
DTSTART:16010101T000000\r
TZOFFSETFROM:+0100\r
TZOFFSETTO:+0100\r
END:STANDARD\r
END:VTIMEZONE\r
BEGIN:VEVENT\r
UID:abc-123@example.com\r
DTSTAMP:20261101T120000Z\r
DTSTART;TZID=Europe/Berlin:20261102T090000\r
DTEND;TZID=Europe/Berlin:20261102T100000\r
SUMMARY:Planning\\, weekly\r
LOCATION:Room A\r
DESCRIPTION:Line one\\nLine two\r
RRULE:FREQ=WEEKLY;BYDAY=MO\r
EXDATE;TZID=Europe/Berlin:20261109T090000,20261116T090000\r
ATTENDEE;CN=\"Doe, Jane\":mailto:jane@example.com\r
X-OTHER-TOOL;X-P=1:keep me\r
BEGIN:VALARM\r
ACTION:DISPLAY\r
DESCRIPTION:Reminder\r
TRIGGER:-PT10M\r
END:VALARM\r
BEGIN:VALARM\r
ACTION:EMAIL\r
DESCRIPTION:Agenda attached\r
SUMMARY:Planning\r
TRIGGER:-P1D\r
END:VALARM\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:abc-123@example.com\r
RECURRENCE-ID;TZID=Europe/Berlin:20261123T090000\r
DTSTART;TZID=Europe/Berlin:20261123T110000\r
DURATION:PT30M\r
SUMMARY:Planning (moved)\r
END:VEVENT\r
END:VCALENDAR\r
";

  mod reading {
    use super::*;

    #[test]
    fn a_series_with_an_override_is_read() {
      let object = CalendarObject::parse(OUTLOOK_STYLE, &ParseLimits::default()).unwrap();
      assert_eq!(object.entries.len(), 2);
      let series = object.series().unwrap();
      assert_eq!(series.title, "Planning, weekly");
      assert_eq!(series.maybe_description.as_deref(), Some("Line one\nLine two"));
      assert_eq!(
        series.recurrence.maybe_rule.as_ref().unwrap().to_ical(),
        "FREQ=WEEKLY;BYDAY=MO"
      );
      assert_eq!(series.recurrence.excluded_dates.len(), 2);
      assert_eq!(series.reminders.len(), 2);
      assert_eq!(
        series.reminders[0].trigger,
        ReminderTrigger::RelativeToStart(SignedDuration::from_mins(-10))
      );
      assert_eq!(series.reminders[0].channel, ReminderChannel::App);
      assert_eq!(series.reminders[1].channel, ReminderChannel::Email);
      assert_eq!(
        series.reminders[1].trigger,
        ReminderTrigger::RelativeToStart(SignedDuration::from_hours(-24))
      );
      assert!(series.extra_components.is_empty());
      let kept: Vec<&str> = series
        .extra_properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
      assert_eq!(kept, vec!["DTSTAMP", "ATTENDEE", "X-OTHER-TOOL"]);
      let moved = object.overrides().next().unwrap();
      let EntryDetails::Event(event) = &moved.details else {
        panic!("an event")
      };
      assert_eq!(
        event.timing.end(),
        CalendarTime::Time(WallTime::new(
          date(2026, 11, 23).at(11, 30, 0, 0),
          TimeZoneRef::Named(ZoneName::from_tzid("Europe/Berlin"))
        ))
      );
      assert_eq!(object.time_zones.len(), 1);
      assert_eq!(object.extra_properties[0].name, "X-WR-CALNAME");
    }

    #[test]
    fn a_task_is_read() {
      let text = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:t1\r\nSUMMARY:Send the report\r\nDUE;VALUE=DATE:20261204\r\nPRIORITY:1\r\nSTATUS:COMPLETED\r\nCOMPLETED:20261203T101500Z\r\nX-TEAMCRAFT-ASSIGNEE:12345\r\nX-TEAMCRAFT-ASSIGNEE:not-a-user\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
      let object = CalendarObject::parse(text, &ParseLimits::default()).unwrap();
      let EntryDetails::Task(task) = &object.entries[0].details else {
        panic!("a task")
      };
      assert_eq!(task.maybe_due, Some(CalendarTime::Date(date(2026, 12, 4))));
      assert_eq!(task.priority, TaskPriority::HIGH);
      assert!(matches!(
        task.progress,
        TaskProgress::Completed { maybe_at: Some(_) }
      ));
      assert_eq!(task.assignees.len(), 1);
      assert_eq!(
        object.entries[0].extra_properties.len(),
        1,
        "the unreadable assignee is kept"
      );
    }

    #[test]
    fn an_all_day_event_without_end_lasts_one_day() {
      let text = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:d\r\nDTSTART;VALUE=DATE:20261224\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
      let object = CalendarObject::parse(text, &ParseLimits::default()).unwrap();
      let EntryDetails::Event(event) = &object.entries[0].details else {
        panic!("an event")
      };
      assert_eq!(
        event.timing,
        EventTiming::AllDay {
          start: date(2026, 12, 24),
          end: date(2026, 12, 25)
        }
      );
    }

    #[test]
    fn an_unreadable_rule_is_kept_and_the_entry_does_not_repeat() {
      let text = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:r\r\nDTSTART:20261102T090000Z\r\nRRULE:FREQ=SOMETIMES\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
      let object = CalendarObject::parse(text, &ParseLimits::default()).unwrap();
      assert!(object.entries[0].recurrence.maybe_rule.is_none());
      assert_eq!(object.entries[0].extra_properties[0].name, "RRULE");
      assert!(object.to_ical().contains("RRULE:FREQ=SOMETIMES"));
    }
  }

  mod refusing {
    use super::*;

    #[test]
    fn objects_without_entries_or_with_mixed_uids_are_refused() {
      for text in [
        "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n",
        "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261102T090000Z\r\nEND:VEVENT\r\n",
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART:20261102T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:2026-11-02\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261102T090000Z\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nDTSTART:20261102T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261102T090000Z\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261103T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
      ] {
        assert!(
          CalendarObject::parse(text, &ParseLimits::default()).is_err(),
          "{text:?}"
        );
      }
    }

    #[test]
    fn every_truncation_of_a_valid_object_is_handled() {
      for end in 0..OUTLOOK_STYLE.len() {
        if OUTLOOK_STYLE.is_char_boundary(end) {
          // Must not panic; most prefixes are refused.
          let _ = CalendarObject::parse(&OUTLOOK_STYLE[..end], &ParseLimits::default());
        }
      }
    }
  }

  mod round_trip {
    use super::*;

    #[test]
    fn occurrence_keys_name_the_utc_instant_or_the_date() {
      let berlin = TimeZoneRef::Named(ZoneName::iana("Europe/Berlin").unwrap());
      let timed = CalendarTime::Time(WallTime::new(date(2026, 11, 2).at(9, 0, 0, 0), berlin));
      assert_eq!(plain_occurrence_key(&timed).unwrap().as_str(), "20261102T080000Z");
      let day = CalendarTime::Date(date(2026, 12, 24));
      assert_eq!(plain_occurrence_key(&day).unwrap().as_str(), "20261224");
    }

    #[test]
    fn parse_write_parse_gives_the_same_object() {
      let object = CalendarObject::parse(OUTLOOK_STYLE, &ParseLimits::default()).unwrap();
      let again = CalendarObject::parse(&object.to_ical(), &ParseLimits::default()).unwrap();
      assert_eq!(again, object);
    }

    #[test]
    fn a_new_entry_round_trips() {
      let mut entry = CalendarEntry::event(
        EntryUid::new("e1").unwrap(),
        "Dentist; then lunch",
        EventTiming::Timed {
          start: WallTime::new(
            date(2026, 12, 3).at(9, 0, 0, 0),
            TimeZoneRef::Named(ZoneName::iana("Europe/Berlin").unwrap()),
          ),
          end: WallTime::new(
            date(2026, 12, 3).at(18, 0, 0, 0),
            TimeZoneRef::Named(ZoneName::iana("America/New_York").unwrap()),
          ),
        },
      );
      entry.maybe_meeting = Some("42".parse().unwrap());
      entry.reminders = vec![
        Reminder::before_start(SignedDuration::from_mins(10)),
        Reminder::new(
          ReminderChannel::App,
          ReminderTrigger::At(Timestamp::from_second(1_796_000_000).unwrap()),
        ),
      ];
      if let EntryDetails::Event(event) = &mut entry.details {
        event.show_as = ShowAs::OutOfOffice;
      }
      entry.recurrence.maybe_rule = RecurrenceRule::parse("FREQ=DAILY;COUNT=3").ok();
      entry.set_stamp(Timestamp::from_second(1_796_000_000).unwrap());
      let object = CalendarObject::single(entry);
      let text = object.to_ical();
      assert!(text.contains("X-TEAMCRAFT-MEETING:42\r\n"));
      assert!(text.contains("DTEND;TZID=America/New_York:20261203T180000\r\n"));
      let again = CalendarObject::parse(&text, &ParseLimits::default()).unwrap();
      // Written alarms gain a DESCRIPTION.
      let mut expected = object.clone();
      for reminder in &mut expected.entries[0].reminders {
        reminder.extra_properties = vec![Property::new("DESCRIPTION", escape_text("Dentist; then lunch"))];
      }
      assert_eq!(again, expected);
    }

    #[test]
    fn e_mail_and_other_alarms_round_trip_with_their_action() {
      let mut entry = CalendarEntry::event(
        EntryUid::new("e").unwrap(),
        "Review",
        EventTiming::all_day(date(2026, 12, 3), 1),
      );
      entry.reminders = vec![
        Reminder::new(
          ReminderChannel::Email,
          ReminderTrigger::RelativeToStart(SignedDuration::from_hours(-15)),
        ),
        Reminder::new(
          ReminderChannel::App,
          ReminderTrigger::RelativeToStart(SignedDuration::from_hours(9)),
        ),
        Reminder::new(
          ReminderChannel::Unknown("PROCEDURE".into()),
          ReminderTrigger::RelativeToStart(SignedDuration::ZERO),
        ),
      ];
      let text = CalendarObject::single(entry).to_ical();
      assert!(text.contains("ACTION:EMAIL\r\n"));
      assert!(text.contains("TRIGGER:-PT15H\r\n"));
      assert!(text.contains("SUMMARY:Review\r\n"));
      assert!(text.contains("ACTION:PROCEDURE\r\n"));
      let again = CalendarObject::parse(&text, &ParseLimits::default()).unwrap();
      let channels: Vec<ReminderChannel> = again.entries[0]
        .reminders
        .iter()
        .map(|reminder| reminder.channel.clone())
        .collect();
      assert_eq!(
        channels,
        vec![
          ReminderChannel::Email,
          ReminderChannel::App,
          ReminderChannel::Unknown("PROCEDURE".into())
        ]
      );
      assert_eq!(
        again.entries[0].reminders[1].trigger,
        ReminderTrigger::RelativeToStart(SignedDuration::from_hours(9))
      );
      // Written again, the text is the same.
      assert_eq!(again.to_ical(), text);
    }

    #[test]
    fn an_audio_alarm_keeps_its_action() {
      let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261203T100000Z\r\nSUMMARY:A\r\nBEGIN:VALARM\r\nACTION:AUDIO\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
      let object = CalendarObject::parse(text, &ParseLimits::default()).unwrap();
      let reminder = &object.entries[0].reminders[0];
      assert_eq!(reminder.channel, ReminderChannel::App);
      let written = object.to_ical();
      assert!(written.contains("ACTION:AUDIO\r\n"));
      assert!(!written.contains("ACTION:DISPLAY"));
    }

    #[test]
    fn a_task_round_trips() {
      let mut entry = CalendarEntry::task(EntryUid::new("t").unwrap(), "Report");
      if let EntryDetails::Task(task) = &mut entry.details {
        task.maybe_due = Some(CalendarTime::Time(WallTime::utc(
          Timestamp::from_second(1_796_000_000).unwrap(),
        )));
        task.priority = TaskPriority::MEDIUM;
        task.progress = TaskProgress::Completed {
          maybe_at: Some(Timestamp::from_second(1_795_000_000).unwrap()),
        };
        task.assignees = vec!["7".parse().unwrap(), "8".parse().unwrap()];
      }
      let object = CalendarObject::single(entry);
      assert_eq!(
        CalendarObject::parse(&object.to_ical(), &ParseLimits::default()).unwrap(),
        object
      );
    }
  }
}
