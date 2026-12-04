//! Busy records (docs/calendar.md §6.3): the title-less form of an entry that the user's apps
//! publish for free/busy, and its expansion. Both sides use this one module: the apps turn entries
//! into records ([`records_of`]), the server checks records ([`check`]) and expands them
//! ([`periods_between`]) with the same engine the calendar views use, so a published series lands on
//! the same instants as in the user's own calendar, across daylight-saving changes too.

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use teamcraft_proto::{
  BusyKind, BusyRecord, BusyRecordKey, DEFAULT_MAX_BUSY_RECORD_DATES, MAX_BUSY_DURATION_SECS,
  MAX_BUSY_RULE_CHARS, UserFreeBusy, UserId,
};

use super::entry::{CalendarEntry, EntryDetails, EntryUid, EventTiming, Recurrence, ShowAs};
use super::expand::{ExpansionLimits, occurrences_between};
use super::rrule::{RecurrenceRule, RuleEnd};
use super::time::{CalendarTime, TimeZoneRef, WallTime, ZoneName, resolve};

/// The zone name records use for UTC.
pub const UTC_ZONE: &str = "UTC";
/// The UID the expansion gives every record: records have no identity of their own there.
const RECORD_UID: &str = "busy";

/// "Find a time" in the editor (docs/calendar.md §6.3): whose busy times, in which range (Unix
/// milliseconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeBusyLookup {
  pub users: Vec<UserId>,
  pub from_ms: i64,
  pub to_ms: i64,
}

/// The answer to a [`FreeBusyLookup`]: per user (in the order asked) the busy periods, soonest
/// first, from their published busy records and their meetings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeBusyView {
  pub state: FreeBusyState,
  /// While `Loading` the previous answer to the same lookup, if any.
  pub users: Vec<UserFreeBusy>,
}

/// Where a [`FreeBusyView`] stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FreeBusyState {
  /// Asked of the server; the calendar mark moves when the answer is in.
  Loading,
  Ready,
  /// The server couldn't answer (offline, refused): show the grid without busy times and say so.
  Failed,
  #[serde(other)]
  Unknown,
}

impl FreeBusyView {
  /// No answer to be had (a backend without a server).
  pub fn unavailable() -> Self {
    Self {
      state: FreeBusyState::Failed,
      users: Vec::new(),
    }
  }
}

/// The instants a record's occurrences can fall into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusyWindow {
  /// The earliest start of any occurrence.
  pub starts_at: Timestamp,
  /// The latest end of any occurrence; `None`: a series without end (or more occurrences than one
  /// expansion looks at).
  pub maybe_ends_at: Option<Timestamp>,
}

/// One busy period of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyPeriodOf {
  pub starts_at: Timestamp,
  pub ends_at: Timestamp,
  pub kind: BusyKind,
}

/// The periods of a record in a range.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BusyPeriods {
  pub periods: Vec<BusyPeriodOf>,
  /// The expansion stopped at its limits: later periods may be missing.
  pub is_truncated: bool,
}

/// Why a record is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BusyRecordError {
  #[error("unknown time zone")]
  UnknownZone,
  #[error("start is not a wall-clock time like 2026-12-07T09:00:00")]
  InvalidStart,
  #[error("duration is longer than {max_secs} seconds")]
  TooLong { max_secs: u32 },
  #[error("invalid recurrence rule")]
  InvalidRule,
  #[error("more than {max} left-out and extra occurrences")]
  TooManyDates { max: u32 },
  #[error("an excluded or extra occurrence is not a wall-clock time")]
  InvalidDate,
  #[error("the kind is unknown")]
  UnknownKind,
}

/// Checks a record and returns the window its occurrences can fall into.
pub fn check(record: &BusyRecord, max_dates: u32) -> Result<BusyWindow, BusyRecordError> {
  let (series, zone) = series_of(record, max_dates)?;
  let start = start_instant(record, &zone)?;
  let duration = SignedDuration::from_secs(i64::from(record.duration_secs));
  let extra_starts: Vec<Timestamp> = series
    .recurrence
    .extra_dates
    .iter()
    .filter_map(|time| time.to_timestamp(&zone))
    .collect();
  let starts_at = extra_starts.iter().copied().fold(start, Timestamp::min);
  let maybe_ends_at = match &series.recurrence.maybe_rule {
    Some(rule) if rule.end == RuleEnd::Never => None,
    Some(_) => {
      let expanded = occurrences_between(
        &series,
        &[],
        starts_at,
        Timestamp::MAX,
        &zone,
        &ExpansionLimits::default(),
      );
      if expanded.is_truncated {
        None
      } else {
        let last = expanded
          .occurrences
          .iter()
          .map(|occurrence| occurrence.ends_at)
          .max();
        Some(last.unwrap_or(starts_at))
      }
    },
    None => {
      let last_start = extra_starts.iter().copied().fold(start, Timestamp::max);
      Some(last_start.checked_add(duration).unwrap_or(Timestamp::MAX))
    },
  };
  Ok(BusyWindow {
    starts_at,
    maybe_ends_at,
  })
}

/// The periods of a checked record that overlap `from..to`.
pub fn periods_between(
  record: &BusyRecord,
  from: Timestamp,
  to: Timestamp,
  max_dates: u32,
  limits: &ExpansionLimits,
) -> Result<BusyPeriods, BusyRecordError> {
  let (series, zone) = series_of(record, max_dates)?;
  let expanded = occurrences_between(&series, &[], from, to, &zone, limits);
  Ok(BusyPeriods {
    periods: expanded
      .occurrences
      .into_iter()
      .map(|occurrence| BusyPeriodOf {
        starts_at: occurrence.starts_at,
        ends_at: occurrence.ends_at,
        kind: record.kind.clone(),
      })
      .collect(),
    is_truncated: expanded.is_truncated,
  })
}

/// The busy records of one entry (a series or a single entry) and its overrides, as the user's apps
/// publish them, without IDs (see [`number_records`]). Tasks, cancelled entries and entries shown
/// as free give none. Floating times, whole days and zones the database doesn't know are read in
/// `user_zone` (an IANA name, or `UTC`). Entries that ended before `now` are left out.
pub fn records_of(
  series: &CalendarEntry,
  overrides: &[CalendarEntry],
  user_zone: &str,
  now: Timestamp,
) -> Vec<BusyRecord> {
  let Some(viewer) = zone_named(user_zone) else {
    return Vec::new();
  };
  let mut records = Vec::new();
  let mut excluded: Vec<CalendarTime> = series.recurrence.excluded_dates.clone();
  for entry in overrides {
    if let Some(recurrence_id) = &entry.maybe_recurrence_id {
      excluded.push(recurrence_id.clone());
    }
    if let Some(record) = single_record(entry, user_zone, &viewer) {
      records.push(record);
    }
  }
  if let Some(mut record) = single_record(series, user_zone, &viewer) {
    let first_time = series.anchor();
    let maybe_rule = series
      .recurrence
      .maybe_rule
      .as_ref()
      .filter(|rule| rule.is_expandable())
      .map(RecurrenceRule::to_ical);
    if maybe_rule.is_some() || !series.recurrence.extra_dates.is_empty() {
      record.maybe_rule = maybe_rule;
      let zone = zone_named(&record.zone).unwrap_or_else(|| viewer.clone());
      let local_of = |time: &CalendarTime| local_in(time, first_time.as_ref(), &zone, &viewer);
      record.excluded = limited(excluded.iter().filter_map(local_of).collect());
      record.extra = limited(
        series
          .recurrence
          .extra_dates
          .iter()
          .filter_map(local_of)
          .collect(),
      );
    }
    records.push(record);
  }
  records.retain(|record| {
    check(record, DEFAULT_MAX_BUSY_RECORD_DATES)
      .is_ok_and(|window| window.maybe_ends_at.is_none_or(|end| end > now))
  });
  records
}

/// Gives records their IDs in a fixed order (`r0`, `r1`, …), so every device of the user publishes
/// the same set for the same entries and a republish replaces nothing that didn't change.
pub fn number_records(mut records: Vec<BusyRecord>) -> Vec<BusyRecord> {
  records.sort_by(record_order);
  records.dedup_by(|a, b| record_order(a, b).is_eq());
  for (index, record) in records.iter_mut().enumerate() {
    if let Ok(id) = BusyRecordKey::parse(&format!("r{index}")) {
      record.id = id;
    }
  }
  records
}

/// The series a record describes, with the zone it is read in.
fn series_of(record: &BusyRecord, max_dates: u32) -> Result<(CalendarEntry, TimeZone), BusyRecordError> {
  if matches!(record.kind, BusyKind::Unknown(_)) {
    return Err(BusyRecordError::UnknownKind);
  }
  let (zone_ref, zone) = zone_of(&record.zone).ok_or(BusyRecordError::UnknownZone)?;
  if record.duration_secs > MAX_BUSY_DURATION_SECS {
    return Err(BusyRecordError::TooLong {
      max_secs: MAX_BUSY_DURATION_SECS,
    });
  }
  let dates = record.excluded.len().saturating_add(record.extra.len());
  if dates > usize::try_from(max_dates).unwrap_or(usize::MAX) {
    return Err(BusyRecordError::TooManyDates { max: max_dates });
  }
  let local = parse_local(&record.start).ok_or(BusyRecordError::InvalidStart)?;
  let start_at = resolve(local, &zone).ok_or(BusyRecordError::InvalidStart)?;
  let end_at = start_at
    .checked_add(SignedDuration::from_secs(i64::from(record.duration_secs)))
    .map_err(|_| BusyRecordError::InvalidStart)?;
  let start = WallTime::new(local, zone_ref.clone());
  let end = WallTime::new(zone.to_datetime(end_at), zone_ref.clone());
  let maybe_rule = match &record.maybe_rule {
    Some(text) if text.len() > MAX_BUSY_RULE_CHARS => return Err(BusyRecordError::InvalidRule),
    Some(text) => {
      let rule = RecurrenceRule::parse(text).map_err(|_| BusyRecordError::InvalidRule)?;
      if !rule.is_expandable() {
        return Err(BusyRecordError::InvalidRule);
      }
      Some(rule)
    },
    None => None,
  };
  let times = |values: &[String]| -> Result<Vec<CalendarTime>, BusyRecordError> {
    values
      .iter()
      .map(|value| {
        parse_local(value)
          .map(|local| CalendarTime::Time(WallTime::new(local, zone_ref.clone())))
          .ok_or(BusyRecordError::InvalidDate)
      })
      .collect()
  };
  let uid = EntryUid::new(RECORD_UID).ok_or(BusyRecordError::InvalidStart)?;
  let mut series = CalendarEntry::event(uid, "", EventTiming::Timed { start, end });
  series.recurrence = Recurrence {
    maybe_rule,
    extra_dates: times(&record.extra)?,
    excluded_dates: times(&record.excluded)?,
  };
  Ok((series, zone))
}

fn start_instant(record: &BusyRecord, zone: &TimeZone) -> Result<Timestamp, BusyRecordError> {
  parse_local(&record.start)
    .and_then(|local| resolve(local, zone))
    .ok_or(BusyRecordError::InvalidStart)
}

/// One entry's own record without a rule: its kind and times, or nothing for tasks, cancelled
/// entries and entries shown as free.
fn single_record(entry: &CalendarEntry, user_zone: &str, viewer: &TimeZone) -> Option<BusyRecord> {
  let EntryDetails::Event(event) = &entry.details else {
    return None;
  };
  if entry.is_cancelled() {
    return None;
  }
  let kind = match event.show_as {
    ShowAs::Free => return None,
    ShowAs::Busy => BusyKind::Busy,
    ShowAs::Tentative => BusyKind::Tentative,
    ShowAs::OutOfOffice => BusyKind::OutOfOffice,
  };
  let (local, zone_name, starts_at, ends_at) = match &event.timing {
    EventTiming::AllDay { start, end } => {
      let local = start.to_datetime(jiff::civil::Time::midnight());
      let starts_at = resolve(local, viewer)?;
      let ends_at = resolve(end.to_datetime(jiff::civil::Time::midnight()), viewer)?;
      (local, user_zone.to_owned(), starts_at, ends_at)
    },
    EventTiming::Timed { start, end } => {
      let starts_at = start.to_timestamp(viewer)?;
      let ends_at = end.to_timestamp(viewer)?;
      let zone_name = match &start.zone {
        TimeZoneRef::Utc => UTC_ZONE.to_owned(),
        TimeZoneRef::Named(name) if name.time_zone().is_some() => name.as_str().to_owned(),
        TimeZoneRef::Named(_) | TimeZoneRef::Floating => user_zone.to_owned(),
      };
      let zone = zone_named(&zone_name)?;
      (zone.to_datetime(starts_at), zone_name, starts_at, ends_at)
    },
  };
  let duration_secs = u32::try_from(ends_at.duration_since(starts_at).as_secs().max(0)).ok()?;
  Some(BusyRecord {
    id: BusyRecordKey::parse("r").ok()?,
    kind,
    start: format_local(local),
    zone: zone_name,
    duration_secs: duration_secs.min(MAX_BUSY_DURATION_SECS),
    maybe_rule: None,
    excluded: Vec::new(),
    extra: Vec::new(),
  })
}

/// An occurrence time (`EXDATE`, `RDATE`, `RECURRENCE-ID`) as a wall-clock time in the record's
/// zone. A date stands for the occurrence on that day at the series' time of day.
fn local_in(
  time: &CalendarTime,
  maybe_first: Option<&CalendarTime>,
  zone: &TimeZone,
  viewer: &TimeZone,
) -> Option<String> {
  match (time, maybe_first) {
    (CalendarTime::Date(date), Some(CalendarTime::Time(first))) => {
      let first_local = first
        .zone
        .time_zone(viewer)
        .to_datetime(first.to_timestamp(viewer)?);
      let at = resolve(
        date.to_datetime(first_local.time()),
        &first.zone.time_zone(viewer),
      )?;
      Some(format_local(zone.to_datetime(at)))
    },
    (CalendarTime::Date(date), _) => Some(format_local(date.to_datetime(jiff::civil::Time::midnight()))),
    (CalendarTime::Time(wall), _) => Some(format_local(zone.to_datetime(wall.to_timestamp(viewer)?))),
  }
}

/// Keeps the newest dates when there are more than a record may carry: old ones no longer matter.
fn limited(mut dates: Vec<String>) -> Vec<String> {
  dates.sort();
  dates.dedup();
  let max = usize::try_from(DEFAULT_MAX_BUSY_RECORD_DATES).unwrap_or(usize::MAX);
  if dates.len() > max {
    dates.drain(..dates.len() - max);
  }
  dates
}

/// The order records are numbered in: by their content, never by their ID.
fn record_order(a: &BusyRecord, b: &BusyRecord) -> std::cmp::Ordering {
  (
    &a.start,
    &a.zone,
    a.duration_secs,
    &a.maybe_rule,
    &a.excluded,
    &a.extra,
    a.kind.as_str(),
  )
    .cmp(&(
      &b.start,
      &b.zone,
      b.duration_secs,
      &b.maybe_rule,
      &b.excluded,
      &b.extra,
      b.kind.as_str(),
    ))
}

fn zone_of(name: &str) -> Option<(TimeZoneRef, TimeZone)> {
  if name == UTC_ZONE {
    return Some((TimeZoneRef::Utc, TimeZone::UTC));
  }
  let zone = ZoneName::iana(name)?;
  let time_zone = zone.time_zone()?;
  Some((TimeZoneRef::Named(zone), time_zone))
}

fn zone_named(name: &str) -> Option<TimeZone> {
  zone_of(name).map(|(_, zone)| zone)
}

fn parse_local(value: &str) -> Option<DateTime> {
  value.parse::<DateTime>().ok()
}

fn format_local(local: DateTime) -> String {
  local.strftime("%Y-%m-%dT%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;

  use super::*;
  use crate::calendar::entry::EventStatus;

  const BERLIN: &str = "Europe/Berlin";

  mod expansion {
    use super::*;

    #[test]
    fn a_weekly_series_keeps_its_wall_clock_across_the_autumn_change() {
      let series = record("2026-10-19T09:00:00", BERLIN, 3600, Some("FREQ=WEEKLY;COUNT=3"));
      let found = periods_between(
        &series,
        at("2026-10-01T00:00:00Z"),
        at("2026-12-01T00:00:00Z"),
        10,
        &limits(),
      )
      .unwrap();
      let starts: Vec<String> = found
        .periods
        .iter()
        .map(|period| period.starts_at.to_string())
        .collect();
      // 09:00 summer time is 07:00Z, after the change (25 October) 08:00Z.
      assert_eq!(
        starts,
        [
          "2026-10-19T07:00:00Z",
          "2026-10-26T08:00:00Z",
          "2026-11-02T08:00:00Z"
        ]
      );
      assert!(
        found
          .periods
          .iter()
          .all(|period| period.ends_at.duration_since(period.starts_at).as_secs() == 3600)
      );
    }

    #[test]
    fn excluded_and_extra_occurrences_count() {
      let mut series = record("2026-12-07T09:00:00", BERLIN, 1800, Some("FREQ=DAILY;COUNT=3"));
      series.excluded = vec!["2026-12-08T09:00:00".into()];
      series.extra = vec!["2026-12-20T15:00:00".into()];
      let found = periods_between(
        &series,
        at("2026-12-01T00:00:00Z"),
        at("2027-01-01T00:00:00Z"),
        10,
        &limits(),
      )
      .unwrap();
      let starts: Vec<String> = found
        .periods
        .iter()
        .map(|period| period.starts_at.to_string())
        .collect();
      assert_eq!(
        starts,
        [
          "2026-12-07T08:00:00Z",
          "2026-12-09T08:00:00Z",
          "2026-12-20T14:00:00Z"
        ]
      );
    }

    #[test]
    fn the_window_of_an_endless_series_is_open() {
      let window = check(
        &record("2026-12-07T09:00:00", BERLIN, 1800, Some("FREQ=DAILY")),
        10,
      )
      .unwrap();
      assert_eq!(window.starts_at, at("2026-12-07T08:00:00Z"));
      assert_eq!(window.maybe_ends_at, None);
    }

    #[test]
    fn the_window_of_a_counted_series_ends_with_its_last_occurrence() {
      let window = check(
        &record("2026-12-07T09:00:00", "UTC", 1800, Some("FREQ=DAILY;COUNT=3")),
        10,
      )
      .unwrap();
      assert_eq!(window.maybe_ends_at, Some(at("2026-12-09T09:30:00Z")));
    }

    #[test]
    fn bad_records_are_refused() {
      let mut bad = record("2026-12-07T09:00:00", "Mars/Olympus", 60, None);
      assert_eq!(check(&bad, 10), Err(BusyRecordError::UnknownZone));
      bad.zone = BERLIN.into();
      bad.start = "tomorrow".into();
      assert_eq!(check(&bad, 10), Err(BusyRecordError::InvalidStart));
      bad.start = "2026-12-07T09:00:00".into();
      bad.maybe_rule = Some("FREQ=SOMETIMES".into());
      assert_eq!(check(&bad, 10), Err(BusyRecordError::InvalidRule));
      bad.maybe_rule = None;
      bad.duration_secs = MAX_BUSY_DURATION_SECS + 1;
      assert!(matches!(check(&bad, 10), Err(BusyRecordError::TooLong { .. })));
      bad.duration_secs = 60;
      bad.excluded = vec!["2026-12-07T09:00:00".into(); 3];
      assert_eq!(check(&bad, 2), Err(BusyRecordError::TooManyDates { max: 2 }));
      bad.excluded = vec!["soon".into()];
      assert_eq!(check(&bad, 2), Err(BusyRecordError::InvalidDate));
    }
  }

  mod publishing {
    use super::*;

    #[test]
    fn a_timed_event_keeps_its_zone_and_no_title() {
      let entry = timed("2026-12-07T09:00:00", "2026-12-07T10:30:00", BERLIN);
      let records = records_of(&entry, &[], "UTC", at("2026-12-01T00:00:00Z"));
      assert_eq!(records.len(), 1);
      assert_eq!(records[0].start, "2026-12-07T09:00:00");
      assert_eq!(records[0].zone, BERLIN);
      assert_eq!(records[0].duration_secs, 5400);
      assert_eq!(records[0].kind, BusyKind::Busy);
    }

    #[test]
    fn free_cancelled_and_past_entries_and_tasks_give_nothing() {
      let now = at("2026-12-01T00:00:00Z");
      let mut free = timed("2026-12-07T09:00:00", "2026-12-07T10:00:00", BERLIN);
      set_show_as(&mut free, ShowAs::Free);
      assert!(records_of(&free, &[], BERLIN, now).is_empty());
      let mut cancelled = timed("2026-12-07T09:00:00", "2026-12-07T10:00:00", BERLIN);
      if let EntryDetails::Event(event) = &mut cancelled.details {
        event.status = EventStatus::Cancelled;
      }
      assert!(records_of(&cancelled, &[], BERLIN, now).is_empty());
      let past = timed("2026-11-07T09:00:00", "2026-11-07T10:00:00", BERLIN);
      assert!(records_of(&past, &[], BERLIN, now).is_empty());
      let task = CalendarEntry::task(EntryUid::new("t").unwrap(), "Report");
      assert!(records_of(&task, &[], BERLIN, now).is_empty());
    }

    #[test]
    fn a_series_with_a_moved_occurrence_leaves_it_out_and_adds_it_on_its_own() {
      let mut series = timed("2026-12-07T09:00:00", "2026-12-07T10:00:00", BERLIN);
      series.recurrence.maybe_rule = Some(RecurrenceRule::parse("FREQ=DAILY;COUNT=5").unwrap());
      let mut moved = timed("2026-12-08T14:00:00", "2026-12-08T15:00:00", BERLIN);
      moved.maybe_recurrence_id = Some(CalendarTime::Time(wall("2026-12-08T09:00:00", BERLIN)));
      let mut free = timed("2026-12-09T09:00:00", "2026-12-09T10:00:00", BERLIN);
      free.maybe_recurrence_id = Some(CalendarTime::Time(wall("2026-12-09T09:00:00", BERLIN)));
      set_show_as(&mut free, ShowAs::Free);
      let records = number_records(records_of(
        &series,
        &[moved, free],
        BERLIN,
        at("2026-12-01T00:00:00Z"),
      ));
      assert_eq!(records.len(), 2);
      let series_record = records.iter().find(|record| record.maybe_rule.is_some()).unwrap();
      assert_eq!(
        series_record.excluded,
        ["2026-12-08T09:00:00", "2026-12-09T09:00:00"]
      );
      assert!(records.iter().any(|record| record.start == "2026-12-08T14:00:00"));
      assert_eq!(records[0].id.as_str(), "r0");
      assert_eq!(records[1].id.as_str(), "r1");
    }

    #[test]
    fn a_whole_day_is_published_in_the_users_zone() {
      let uid = EntryUid::new("d").unwrap();
      let mut entry = CalendarEntry::event(uid, "Holiday", EventTiming::all_day(date(2026, 12, 24), 2));
      set_show_as(&mut entry, ShowAs::OutOfOffice);
      let records = records_of(&entry, &[], BERLIN, at("2026-12-01T00:00:00Z"));
      assert_eq!(records[0].start, "2026-12-24T00:00:00");
      assert_eq!(records[0].zone, BERLIN);
      assert_eq!(records[0].duration_secs, 2 * 86_400);
      assert_eq!(records[0].kind, BusyKind::OutOfOffice);
    }
  }

  fn record(start: &str, zone: &str, duration_secs: u32, maybe_rule: Option<&str>) -> BusyRecord {
    BusyRecord {
      id: BusyRecordKey::parse("r0").unwrap(),
      kind: BusyKind::Busy,
      start: start.into(),
      zone: zone.into(),
      duration_secs,
      maybe_rule: maybe_rule.map(str::to_owned),
      excluded: Vec::new(),
      extra: Vec::new(),
    }
  }

  fn timed(start: &str, end: &str, zone: &str) -> CalendarEntry {
    CalendarEntry::event(
      EntryUid::new("e").unwrap(),
      "Secret title",
      EventTiming::Timed {
        start: wall(start, zone),
        end: wall(end, zone),
      },
    )
  }

  fn wall(local: &str, zone: &str) -> WallTime {
    WallTime::new(
      local.parse().unwrap(),
      TimeZoneRef::Named(ZoneName::iana(zone).unwrap()),
    )
  }

  fn set_show_as(entry: &mut CalendarEntry, show_as: ShowAs) {
    if let EntryDetails::Event(event) = &mut entry.details {
      event.show_as = show_as;
    }
  }

  fn at(value: &str) -> Timestamp {
    value.parse().unwrap()
  }

  fn limits() -> ExpansionLimits {
    ExpansionLimits::default()
  }
}
