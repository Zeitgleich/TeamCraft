//! iCalendar for CalDAV (docs/calendar.md §7.1): checking what a tool `PUT`s and splitting it into
//! the stored objects (the series and each override), putting the stored objects of one UID back
//! together with `VTIMEZONE`s for the IANA zones they name, matching them against a query's time
//! range, and busy times for a free-busy query. Parsing, the entry model and recurrence expansion
//! are the calendar's own (`teamcraft_client_api::calendar`): one implementation for apps and server.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use jiff::tz::{Dst, TimeZone};
use teamcraft_client_api::calendar::entry::{CalendarEntry, EntryDetails, EventStatus, ShowAs};
use teamcraft_client_api::calendar::expand::{ExpansionLimits, occurrences_between};
use teamcraft_client_api::calendar::ical::{self, Component, IcalError, ParseLimits, Property};
use teamcraft_client_api::calendar::mapping::{entry_from_component, plain_occurrence_key};
use teamcraft_client_api::calendar::rrule::RecurrenceRule;
use teamcraft_client_api::calendar::time::{format_date_time, named};
use teamcraft_proto::{CalendarEntryKind, CalendarOccurrenceKey};
use thiserror::Error;

use super::request::{ComponentKind, TimeRange};

/// `PRODID` of what the server writes.
const PRODUCT_ID: &str = "-//TeamCraft//CalDAV//EN";
/// Longest `UID` kept.
pub const MAX_UID_BYTES: usize = 255;
/// Most overrides of one series a tool may put at once.
const MAX_OVERRIDES: usize = 200;
/// Zone transitions written into one generated `VTIMEZONE`.
const MAX_TRANSITIONS: usize = 64;
/// Years of transitions a generated `VTIMEZONE` covers past the later of the object's last start
/// and now.
const ZONE_YEARS_AHEAD: i16 = 3;
/// Calendar properties the server writes itself, or refuses (`METHOD`: a scheduling message is not
/// a calendar object, RFC 4791 §4.1).
const OWN_CALENDAR_PROPERTIES: [&str; 3] = ["VERSION", "PRODID", "CALSCALE"];
/// Properties whose `TZID` names a zone the object needs.
const TIMED_PROPERTIES: [&str; 6] = ["DTSTART", "DTEND", "DUE", "RECURRENCE-ID", "EXDATE", "RDATE"];

/// What a tool put, checked and split into the objects the server stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitResource {
  pub uid: String,
  pub kind: CalendarEntryKind,
  /// The series (if any) first, then the overrides; each a calendar of its own with the zones it
  /// names.
  pub parts: Vec<ResourcePart>,
}

/// One stored object of a resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourcePart {
  pub maybe_occurrence: Option<CalendarOccurrenceKey>,
  pub ical: String,
}

/// Why a `PUT` body was refused; each maps to a CalDAV precondition (RFC 4791 §5.3.2.1).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ResourceError {
  /// Not iCalendar the parser takes (`valid-calendar-data`).
  #[error(transparent)]
  Unparseable(#[from] IcalError),
  /// A component other than `VEVENT`, `VTODO` and `VTIMEZONE` (`supported-calendar-component`).
  #[error("unsupported component {0}")]
  UnsupportedComponent(String),
  /// Not one calendar object (`valid-calendar-object-resource`).
  #[error("not a calendar object resource: {0}")]
  InvalidObject(&'static str),
}

/// Busy time for a free-busy answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusyPeriod {
  pub start: Timestamp,
  pub end: Timestamp,
  pub kind: BusyKind,
}

/// `FBTYPE` of a busy period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyKind {
  Busy,
  Tentative,
  Unavailable,
}

/// The parse limits for a `PUT` body of at most `max_bytes`.
pub fn put_limits(max_bytes: usize) -> ParseLimits {
  ParseLimits {
    max_bytes,
    max_components: 4 * (MAX_OVERRIDES + 1) + 64,
    max_properties: 10_000,
    max_depth: 4,
  }
}

/// Checks a tool's object and splits it into the series and its overrides (RFC 4791 §4.1: one UID,
/// one kind, at most one series, no `METHOD`).
pub fn split_resource(text: &str, limits: &ParseLimits) -> Result<SplitResource, ResourceError> {
  let root = ical::parse(text, limits)?;
  if root.name != "VCALENDAR" {
    return Err(ResourceError::InvalidObject("not a VCALENDAR"));
  }
  if root.property("METHOD").is_some() {
    return Err(ResourceError::InvalidObject("METHOD is for scheduling messages"));
  }
  let mut zones: BTreeMap<String, Component> = BTreeMap::new();
  let mut items = Vec::new();
  for component in &root.components {
    match component.name.as_str() {
      "VTIMEZONE" => {
        let tzid = component
          .property("TZID")
          .map(|property| property.value.clone())
          .ok_or(ResourceError::InvalidObject("VTIMEZONE without TZID"))?;
        zones.entry(tzid).or_insert_with(|| component.clone());
      },
      "VEVENT" | "VTODO" => items.push(component),
      other => return Err(ResourceError::UnsupportedComponent(other.to_owned())),
    }
  }
  let Some(first) = items.first() else {
    return Err(ResourceError::InvalidObject("no VEVENT or VTODO"));
  };
  if items.len() > MAX_OVERRIDES + 1 {
    return Err(ResourceError::InvalidObject("too many overrides"));
  }
  let first_name = first.name.clone();
  let kind = if first_name == "VTODO" {
    CalendarEntryKind::Task
  } else {
    CalendarEntryKind::Event
  };
  let extra_properties: Vec<Property> = root
    .properties
    .iter()
    .filter(|property| !OWN_CALENDAR_PROPERTIES.contains(&property.name.as_str()))
    .cloned()
    .collect();
  let mut maybe_uid: Option<String> = None;
  let mut seen: BTreeSet<Option<CalendarOccurrenceKey>> = BTreeSet::new();
  let mut parts = Vec::with_capacity(items.len());
  for component in items {
    if component.name != first_name {
      return Err(ResourceError::InvalidObject("VEVENT and VTODO mixed"));
    }
    let entry = entry_from_component(component)?;
    check_rules(component)?;
    let uid = entry.uid.as_str();
    if uid.len() > MAX_UID_BYTES {
      return Err(ResourceError::InvalidObject("UID too long"));
    }
    match &maybe_uid {
      Some(known) if known != uid => return Err(ResourceError::InvalidObject("entries with different UIDs")),
      Some(_) => {},
      None => maybe_uid = Some(uid.to_owned()),
    }
    let maybe_occurrence = match &entry.maybe_recurrence_id {
      None => None,
      Some(recurrence_id) => Some(
        plain_occurrence_key(recurrence_id)
          .ok_or(ResourceError::InvalidObject("RECURRENCE-ID out of range"))?,
      ),
    };
    if !seen.insert(maybe_occurrence.clone()) {
      return Err(ResourceError::InvalidObject("the same occurrence twice"));
    }
    parts.push(ResourcePart {
      maybe_occurrence,
      ical: part_text(component, &zones, &extra_properties),
    });
  }
  parts.sort_by(|left, right| left.maybe_occurrence.cmp(&right.maybe_occurrence));
  Ok(SplitResource {
    uid: maybe_uid.unwrap_or_default(),
    kind,
    parts,
  })
}

/// The stored objects of one UID as one calendar object for a tool, with a `VTIMEZONE` for each
/// IANA zone they name and don't carry (A2b writes none; tools expect them). Unparseable stored
/// text is left out.
pub fn assemble(parts: &[&str], now: Timestamp) -> String {
  let mut root = calendar_root();
  let mut zones: BTreeMap<String, Component> = BTreeMap::new();
  let mut items = Vec::new();
  let mut extra_properties: Vec<Property> = Vec::new();
  for text in parts {
    let Ok(calendar) = ical::parse(text, &ParseLimits::default()) else {
      continue;
    };
    for property in calendar.properties {
      if !OWN_CALENDAR_PROPERTIES.contains(&property.name.as_str())
        && property.name != "METHOD"
        && !extra_properties.contains(&property)
      {
        extra_properties.push(property);
      }
    }
    for component in calendar.components {
      match component.name.as_str() {
        "VTIMEZONE" => {
          if let Some(tzid) = component.property("TZID").map(|property| property.value.clone()) {
            zones.entry(tzid).or_insert(component);
          }
        },
        _ => items.push(component),
      }
    }
  }
  for (tzid, maybe_first_year) in named_zones(&items) {
    if zones.contains_key(&tzid) {
      continue;
    }
    if let Some(zone) = vtimezone(&tzid, maybe_first_year, now) {
      zones.insert(tzid, zone);
    }
  }
  root.properties.extend(extra_properties);
  root.components.extend(zones.into_values());
  root.components.extend(items);
  root.to_ical()
}

/// Whether the stored objects of one UID match a `calendar-query`'s component and time range
/// (RFC 4791 §9.9), recurrences expanded with the calendar's own engine. Dates and floating times
/// are read in UTC. A task with neither start nor due date matches every range.
pub fn matches(parts: &[&str], maybe_kind: Option<ComponentKind>, maybe_range: Option<&TimeRange>) -> bool {
  let entries = parse_entries(parts);
  let Some(first) = entries.first() else {
    return false;
  };
  let is_task = matches!(first.details, EntryDetails::Task(_));
  match maybe_kind {
    Some(ComponentKind::Event) if is_task => return false,
    Some(ComponentKind::Task) if !is_task => return false,
    _ => {},
  }
  let Some(range) = maybe_range else {
    return true;
  };
  if is_task && entries.iter().all(|entry| entry.anchor().is_none()) {
    return true;
  }
  !occurrences(&entries, range).is_empty()
}

/// The busy times of the stored objects of one UID inside the range: events not shown as free and
/// not cancelled, clipped to the range.
pub fn busy_periods(parts: &[&str], range: &TimeRange) -> Vec<BusyPeriod> {
  let entries = parse_entries(parts);
  let mut periods = Vec::new();
  for (entry, start, end) in occurrences(&entries, range) {
    let EntryDetails::Event(event) = &entry.details else {
      continue;
    };
    let kind = match (event.show_as, event.status) {
      (_, EventStatus::Cancelled) | (ShowAs::Free, _) => continue,
      (ShowAs::OutOfOffice, _) => BusyKind::Unavailable,
      (ShowAs::Tentative, _) | (_, EventStatus::Tentative) => BusyKind::Tentative,
      (ShowAs::Busy, EventStatus::Confirmed) => BusyKind::Busy,
    };
    let start = range.maybe_start.map_or(start, |from| start.max(from));
    let end = range.maybe_end.map_or(end, |to| end.min(to));
    if start < end {
      periods.push(BusyPeriod { start, end, kind });
    }
  }
  periods.sort_by_key(|period| (period.start, period.end));
  periods
}

/// A `VFREEBUSY` answer for the range.
pub fn free_busy_calendar(periods: &[BusyPeriod], range: &TimeRange, now: Timestamp) -> String {
  let mut free_busy = Component::new("VFREEBUSY");
  free_busy.properties.push(Property::new("DTSTAMP", utc_text(now)));
  free_busy
    .properties
    .push(Property::new("DTSTART", utc_text(range.start_or_min())));
  free_busy
    .properties
    .push(Property::new("DTEND", utc_text(range.end_or_max())));
  for period in periods {
    let kind = match period.kind {
      BusyKind::Busy => "BUSY",
      BusyKind::Tentative => "BUSY-TENTATIVE",
      BusyKind::Unavailable => "BUSY-UNAVAILABLE",
    };
    free_busy.properties.push(
      Property::new(
        "FREEBUSY",
        format!("{}/{}", utc_text(period.start), utc_text(period.end)),
      )
      .with_parameter("FBTYPE", kind),
    );
  }
  let mut root = calendar_root();
  root.components.push(free_busy);
  root.to_ical()
}

/// A `VTIMEZONE` for an IANA zone: its transitions from the year before `first_year` (or now) until
/// a few years past the later of that and now, at most [`MAX_TRANSITIONS`]; a zone without
/// transitions there gets one observance. `None` for a name that isn't an IANA zone.
pub fn vtimezone(tzid: &str, maybe_first_year: Option<i16>, now: Timestamp) -> Option<Component> {
  let zone = named(tzid)?;
  let this_year = TimeZone::UTC.to_datetime(now).year();
  let first_year = maybe_first_year.unwrap_or(this_year).clamp(1900, 2400);
  let from = year_start(first_year.saturating_sub(1))?;
  let until = year_start(first_year.max(this_year).saturating_add(ZONE_YEARS_AHEAD))?;
  let mut component = Component::new("VTIMEZONE");
  component.properties.push(Property::new("TZID", tzid));
  let initial = zone.to_offset_info(from);
  let mut offset_before = initial.offset();
  component.components.push(observance(
    initial.dst(),
    TimeZone::fixed(offset_before).to_datetime(from),
    offset_before.seconds(),
    offset_before.seconds(),
    initial.abbreviation(),
  ));
  for transition in zone
    .following(from)
    .take_while(|transition| transition.timestamp() < until)
    .take(MAX_TRANSITIONS)
  {
    let local = TimeZone::fixed(offset_before).to_datetime(transition.timestamp());
    component.components.push(observance(
      transition.dst(),
      local,
      offset_before.seconds(),
      transition.offset().seconds(),
      transition.abbreviation(),
    ));
    offset_before = transition.offset();
  }
  Some(component)
}

fn calendar_root() -> Component {
  let mut root = Component::new("VCALENDAR");
  root.properties.push(Property::new("VERSION", "2.0"));
  root.properties.push(Property::new("PRODID", PRODUCT_ID));
  root.properties.push(Property::new("CALSCALE", "GREGORIAN"));
  root
}

/// One stored object: the component with the zones it names and the calendar's other properties.
fn part_text(
  component: &Component,
  zones: &BTreeMap<String, Component>,
  extra_properties: &[Property],
) -> String {
  let mut root = calendar_root();
  root.properties.extend(extra_properties.iter().cloned());
  for (tzid, _) in named_zones(std::slice::from_ref(component)) {
    if let Some(zone) = zones.get(&tzid) {
      root.components.push(zone.clone());
    }
  }
  root.components.push(component.clone());
  root.to_ical()
}

/// Rules a tool may write: at most one `RRULE`, and one the recurrence engine reads.
fn check_rules(component: &Component) -> Result<(), ResourceError> {
  let mut rules = component.properties_named("RRULE");
  if let Some(rule) = rules.next()
    && RecurrenceRule::parse(&rule.value).is_err()
  {
    return Err(ResourceError::Unparseable(IcalError::Invalid("RRULE")));
  }
  if rules.next().is_some() {
    return Err(ResourceError::InvalidObject("more than one RRULE"));
  }
  Ok(())
}

/// The zones the components name in a `TZID`, with the earliest year a start in them names.
fn named_zones(components: &[Component]) -> BTreeMap<String, Option<i16>> {
  let mut zones: BTreeMap<String, Option<i16>> = BTreeMap::new();
  let mut stack: Vec<&Component> = components.iter().collect();
  while let Some(component) = stack.pop() {
    stack.extend(component.components.iter());
    for property in &component.properties {
      if !TIMED_PROPERTIES.contains(&property.name.as_str()) {
        continue;
      }
      let Some(tzid) = property.parameter("TZID") else {
        continue;
      };
      let maybe_year = property.value.get(0..4).and_then(|year| year.parse::<i16>().ok());
      let entry = zones.entry(tzid.to_owned()).or_insert(maybe_year);
      if let (Some(known), Some(year)) = (*entry, maybe_year) {
        *entry = Some(known.min(year));
      } else if entry.is_none() {
        *entry = maybe_year;
      }
    }
  }
  zones
}

fn observance(
  dst: Dst,
  local: jiff::civil::DateTime,
  from_seconds: i32,
  to_seconds: i32,
  name: &str,
) -> Component {
  let mut block = Component::new(if dst.is_dst() { "DAYLIGHT" } else { "STANDARD" });
  block
    .properties
    .push(Property::new("DTSTART", format_date_time(local, false)));
  block
    .properties
    .push(Property::new("TZOFFSETFROM", utc_offset(from_seconds)));
  block
    .properties
    .push(Property::new("TZOFFSETTO", utc_offset(to_seconds)));
  if !name.is_empty() {
    block
      .properties
      .push(Property::new("TZNAME", ical::escape_text(name)));
  }
  block
}

/// `+0100`, `-0430`, `+053028` (RFC 5545 `utc-offset`).
fn utc_offset(seconds: i32) -> String {
  let sign = if seconds < 0 { '-' } else { '+' };
  let magnitude = seconds.unsigned_abs();
  let (hours, minutes, rest) = (magnitude / 3600, magnitude / 60 % 60, magnitude % 60);
  if rest == 0 {
    format!("{sign}{hours:02}{minutes:02}")
  } else {
    format!("{sign}{hours:02}{minutes:02}{rest:02}")
  }
}

fn year_start(year: i16) -> Option<Timestamp> {
  TimeZone::UTC
    .to_timestamp(jiff::civil::date(year, 1, 1).to_datetime(jiff::civil::Time::midnight()))
    .ok()
}

fn utc_text(instant: Timestamp) -> String {
  format_date_time(TimeZone::UTC.to_datetime(instant), true)
}

/// The entries of the stored objects, series first; unparseable ones are left out.
fn parse_entries(parts: &[&str]) -> Vec<CalendarEntry> {
  let mut entries = Vec::new();
  for text in parts {
    let Ok(calendar) = ical::parse(text, &ParseLimits::default()) else {
      continue;
    };
    entries.extend(
      calendar
        .components
        .iter()
        .filter(|component| matches!(component.name.as_str(), "VEVENT" | "VTODO"))
        .filter_map(|component| entry_from_component(component).ok()),
    );
  }
  entries.sort_by_key(|entry| entry.maybe_recurrence_id.is_some());
  entries
}

/// The occurrences inside the range, each with the entry it comes from: the series expanded, and
/// overrides on their own (also those of a series that isn't stored).
fn occurrences<'e>(
  entries: &'e [CalendarEntry],
  range: &TimeRange,
) -> Vec<(&'e CalendarEntry, Timestamp, Timestamp)> {
  let viewer = TimeZone::UTC;
  let limits = ExpansionLimits::default();
  let (series, overrides): (Vec<&CalendarEntry>, Vec<&CalendarEntry>) = entries
    .iter()
    .partition(|entry| entry.maybe_recurrence_id.is_none());
  let owned_overrides: Vec<CalendarEntry> = overrides.iter().map(|entry| (*entry).clone()).collect();
  let mut found = Vec::new();
  if let Some(series) = series.first() {
    let expanded = occurrences_between(
      series,
      &owned_overrides,
      range.start_or_min(),
      range.end_or_max(),
      &viewer,
      &limits,
    );
    for occurrence in expanded.occurrences {
      let entry = occurrence
        .maybe_override
        .and_then(|index| overrides.get(index).copied())
        .unwrap_or(series);
      if range.overlaps(occurrence.starts_at, occurrence.ends_at) {
        found.push((entry, occurrence.starts_at, occurrence.ends_at));
      }
    }
  }
  // An override moved into the range from outside it, or one without its series.
  for entry in overrides {
    let single = occurrences_between(
      &without_recurrence(entry),
      &[],
      range.start_or_min(),
      range.end_or_max(),
      &viewer,
      &limits,
    );
    for occurrence in single.occurrences {
      let is_known = found
        .iter()
        .any(|(_, start, end)| *start == occurrence.starts_at && *end == occurrence.ends_at);
      if !is_known && range.overlaps(occurrence.starts_at, occurrence.ends_at) && !is_cancelled(entry) {
        found.push((entry, occurrence.starts_at, occurrence.ends_at));
      }
    }
  }
  found
}

/// An override read as an entry of its own (no recurrence), for its own time span.
fn without_recurrence(entry: &CalendarEntry) -> CalendarEntry {
  let mut single = entry.clone();
  single.maybe_recurrence_id = None;
  single.recurrence = Default::default();
  single
}

fn is_cancelled(entry: &CalendarEntry) -> bool {
  matches!(&entry.details, EntryDetails::Event(event) if event.status == EventStatus::Cancelled)
}

#[cfg(test)]
mod tests {
  use super::*;

  const WEEKLY: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//Example//Client//EN\r
BEGIN:VTIMEZONE\r
TZID:Europe/Berlin\r
BEGIN:STANDARD\r
DTSTART:19701025T030000\r
TZOFFSETFROM:+0200\r
TZOFFSETTO:+0100\r
END:STANDARD\r
END:VTIMEZONE\r
BEGIN:VEVENT\r
UID:weekly-1@example.com\r
DTSTAMP:20261101T000000Z\r
DTSTART;TZID=Europe/Berlin:20261102T090000\r
DTEND;TZID=Europe/Berlin:20261102T100000\r
RRULE:FREQ=WEEKLY;COUNT=10\r
SUMMARY:Standup\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:weekly-1@example.com\r
DTSTAMP:20261101T000000Z\r
RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000\r
DTSTART;TZID=Europe/Berlin:20261109T140000\r
DTEND;TZID=Europe/Berlin:20261109T150000\r
SUMMARY:Standup (moved)\r
END:VEVENT\r
END:VCALENDAR\r
";

  fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
  }

  fn range(from: &str, to: &str) -> TimeRange {
    TimeRange {
      maybe_start: Some(at(from)),
      maybe_end: Some(at(to)),
    }
  }

  fn split(text: &str) -> Result<SplitResource, ResourceError> {
    split_resource(text, &put_limits(64 * 1024))
  }

  #[test]
  fn a_series_with_an_override_splits_into_two_objects_with_their_zone() {
    let resource = split(WEEKLY).unwrap();
    assert_eq!(resource.uid, "weekly-1@example.com");
    assert_eq!(resource.kind, CalendarEntryKind::Event);
    assert_eq!(resource.parts.len(), 2);
    assert_eq!(resource.parts[0].maybe_occurrence, None);
    assert_eq!(
      resource.parts[1].maybe_occurrence.as_ref().unwrap().as_str(),
      "20261109T080000Z"
    );
    for part in &resource.parts {
      assert!(part.ical.contains("BEGIN:VTIMEZONE"), "{}", part.ical);
      assert_eq!(part.ical.matches("BEGIN:VEVENT").count(), 1);
    }
  }

  #[test]
  fn what_isn_t_one_calendar_object_is_refused() {
    let replace = |from: &str, to: &str| WEEKLY.replacen(from, to, 1);
    assert!(matches!(
      split(&replace("BEGIN:VTIMEZONE", "METHOD:REQUEST\r\nBEGIN:VTIMEZONE")),
      Err(ResourceError::InvalidObject(_))
    ));
    assert!(matches!(
      split(&WEEKLY.replace(
        "UID:weekly-1@example.com\r\nDTSTAMP:20261101T000000Z\r\nRECURRENCE",
        "UID:other\r\nDTSTAMP:20261101T000000Z\r\nRECURRENCE"
      )),
      Err(ResourceError::InvalidObject(_))
    ));
    let journal =
      "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VJOURNAL\r\nUID:j\r\nEND:VJOURNAL\r\nEND:VCALENDAR\r\n";
    assert!(matches!(
      split(journal),
      Err(ResourceError::UnsupportedComponent(_))
    ));
    assert!(matches!(
      split(&replace("FREQ=WEEKLY;COUNT=10", "FREQ=SOMETIMES")),
      Err(ResourceError::Unparseable(_))
    ));
    assert!(matches!(
      split("BEGIN:VCALENDAR\r\n"),
      Err(ResourceError::Unparseable(_))
    ));
    assert!(matches!(split("not ical"), Err(ResourceError::Unparseable(_))));
    let empty = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n";
    assert!(matches!(split(empty), Err(ResourceError::InvalidObject(_))));
    let twice = WEEKLY.replace("RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000\r\n", "");
    assert!(matches!(split(&twice), Err(ResourceError::InvalidObject(_))));
    assert!(matches!(
      split_resource(WEEKLY, &put_limits(100)),
      Err(ResourceError::Unparseable(IcalError::TooLarge { .. }))
    ));
  }

  #[test]
  fn a_range_query_expands_the_series_and_sees_moved_occurrences() {
    let resource = split(WEEKLY).unwrap();
    let parts: Vec<&str> = resource.parts.iter().map(|part| part.ical.as_str()).collect();
    let event = Some(ComponentKind::Event);
    // The fourth week (2026-11-23).
    assert!(matches(
      &parts,
      event,
      Some(&range("2026-11-23T00:00:00Z", "2026-11-24T00:00:00Z"))
    ));
    // After the tenth and last occurrence.
    assert!(!matches(
      &parts,
      event,
      Some(&range("2027-02-01T00:00:00Z", "2027-02-02T00:00:00Z"))
    ));
    // The moved occurrence's new time (14:00 Berlin = 13:00 UTC) matches, its old slot doesn't.
    assert!(matches(
      &parts,
      event,
      Some(&range("2026-11-09T13:30:00Z", "2026-11-09T13:45:00Z"))
    ));
    assert!(!matches(
      &parts,
      event,
      Some(&range("2026-11-09T08:15:00Z", "2026-11-09T08:45:00Z"))
    ));
    assert!(!matches(&parts, Some(ComponentKind::Task), None));
    assert!(matches(&parts, None, None));
  }

  #[test]
  fn busy_periods_follow_occurrences_and_show_as() {
    let resource = split(WEEKLY).unwrap();
    let parts: Vec<&str> = resource.parts.iter().map(|part| part.ical.as_str()).collect();
    let periods = busy_periods(&parts, &range("2026-11-02T00:00:00Z", "2026-11-10T00:00:00Z"));
    let starts: Vec<String> = periods.iter().map(|period| period.start.to_string()).collect();
    assert_eq!(starts, vec!["2026-11-02T08:00:00Z", "2026-11-09T13:00:00Z"]);
    let free = WEEKLY.replace("SUMMARY:Standup\r\n", "SUMMARY:Standup\r\nTRANSP:TRANSPARENT\r\n");
    let resource = split(&free).unwrap();
    let parts: Vec<&str> = resource.parts.iter().map(|part| part.ical.as_str()).collect();
    let periods = busy_periods(&parts, &range("2026-11-02T00:00:00Z", "2026-11-03T00:00:00Z"));
    assert!(periods.is_empty(), "{periods:?}");
    let text = free_busy_calendar(
      &[],
      &range("2026-11-02T00:00:00Z", "2026-11-03T00:00:00Z"),
      at("2026-11-01T00:00:00Z"),
    );
    assert!(text.contains("BEGIN:VFREEBUSY") && text.contains("DTSTART:20261102T000000Z"));
  }

  #[test]
  fn assembling_adds_zones_for_iana_names_only() {
    let app_written = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//TeamCraft//Calendar//EN\r\nBEGIN:VEVENT\r\nUID:0f8fad5b-d9cb-469f-a165-70867728950e\r\nDTSTART;TZID=America/New_York:20261102T090000\r\nDTEND;TZID=America/New_York:20261102T100000\r\nSUMMARY:Call\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let text = assemble(&[app_written], at("2026-11-01T00:00:00Z"));
    assert!(text.contains("TZID:America/New_York"), "{text}");
    assert!(text.contains("BEGIN:DAYLIGHT") && text.contains("TZOFFSETTO:-0500"));
    assert!(split(&text).is_ok());
    let unknown = app_written.replace("America/New_York", "Custom Zone");
    assert!(!assemble(&[&unknown], at("2026-11-01T00:00:00Z")).contains("BEGIN:VTIMEZONE"));
    // The tool's own zone stays as it came.
    let resource = split(WEEKLY).unwrap();
    let parts: Vec<&str> = resource.parts.iter().map(|part| part.ical.as_str()).collect();
    let text = assemble(&parts, at("2026-11-01T00:00:00Z"));
    assert_eq!(text.matches("BEGIN:VTIMEZONE").count(), 1);
    assert!(text.contains("DTSTART:19701025T030000"));
  }

  #[test]
  fn generated_zones_list_their_transitions() {
    let zone = vtimezone("Europe/Berlin", Some(2026), at("2026-11-01T00:00:00Z")).unwrap();
    let blocks = &zone.components;
    assert!(blocks.len() > 4 && blocks.len() <= MAX_TRANSITIONS + 1);
    let first_daylight = blocks.iter().find(|block| block.name == "DAYLIGHT").unwrap();
    assert_eq!(
      first_daylight.property("DTSTART").unwrap().value,
      "20250330T020000"
    );
    assert_eq!(first_daylight.property("TZOFFSETFROM").unwrap().value, "+0100");
    assert_eq!(first_daylight.property("TZOFFSETTO").unwrap().value, "+0200");
    let tokyo = vtimezone("Asia/Tokyo", None, at("2026-11-01T00:00:00Z")).unwrap();
    assert_eq!(tokyo.components.len(), 1);
    assert!(vtimezone("Not/AZone", None, at("2026-11-01T00:00:00Z")).is_none());
    assert_eq!(utc_offset(-16_200), "-0430");
    assert_eq!(utc_offset(19_800 + 28), "+053028");
  }

  #[test]
  fn tasks_without_dates_match_every_range() {
    let task = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:t-1\r\nSUMMARY:Call back\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    let resource = split(task).unwrap();
    assert_eq!(resource.kind, CalendarEntryKind::Task);
    let parts = [resource.parts[0].ical.as_str()];
    assert!(matches(
      &parts,
      Some(ComponentKind::Task),
      Some(&range("2026-11-01T00:00:00Z", "2026-11-02T00:00:00Z"))
    ));
  }
}
