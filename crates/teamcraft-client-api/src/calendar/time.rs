//! Times of calendar entries (docs/calendar.md §10.3): dates for all-day entries, wall-clock times
//! in an IANA zone for timed ones, UTC only for instants. The zone database is compiled in (`jiff`,
//! the same as the server's), so the answer doesn't depend on the device.
//!
//! Recurrence works on "naive" seconds: a wall-clock time read as if it were UTC, so the rule's
//! arithmetic never sees a daylight-saving change. Only a finished candidate becomes an instant.

use std::fmt;
use std::sync::LazyLock;

use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::{AmbiguousOffset, AmbiguousTimestamp, TimeZone, TimeZoneDatabase};
use jiff::{SignedDuration, Span, Timestamp};

/// Seconds of a day.
pub(crate) const DAY_SECONDS: i64 = 86_400;
/// Longest duration (`DURATION`, a reminder's offset) accepted from iCalendar text: ten years.
const MAX_DURATION_SECONDS: i64 = 10 * 366 * DAY_SECONDS;
/// The database's placeholder for "no zone set yet" (offset 0, abbreviation `-00`): not a place.
const PLACEHOLDER_ZONE: &str = "Factory";

/// The bundled database, opened once.
static DATABASE: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);

/// When an entry starts, ends or is due: a whole day, or a wall-clock time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CalendarTime {
  /// A date without a time (`VALUE=DATE`): all-day entries, in whatever zone the viewer is.
  Date(Date),
  /// A time of day on a date in a zone.
  Time(WallTime),
}

/// A wall-clock time and the zone it is read in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WallTime {
  pub local: DateTime,
  pub zone: TimeZoneRef,
}

/// Which zone a wall-clock time is in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TimeZoneRef {
  /// UTC (`…Z` in iCalendar).
  Utc,
  /// No zone: the same wall-clock time wherever the viewer is (iCalendar "floating" time).
  Floating,
  /// A `TZID`: an IANA name, or a name from another tool kept as it came (see [`ZoneName`]).
  Named(ZoneName),
}

/// A zone name as an entry carries it (`TZID`). IANA names (`Europe/Berlin`) are looked up in the
/// bundled database; a name another tool made up (a `VTIMEZONE` of its own) is kept for the round
/// trip and read as the viewer's zone, like a floating time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ZoneName(String);

impl CalendarTime {
  /// The first instant of this time: a date starts at midnight in `viewer`.
  pub fn to_timestamp(&self, viewer: &TimeZone) -> Option<Timestamp> {
    match self {
      CalendarTime::Date(date) => resolve(date.to_datetime(jiff::civil::Time::midnight()), viewer),
      CalendarTime::Time(wall) => wall.to_timestamp(viewer),
    }
  }

  /// The calendar date of this time in its own zone.
  pub fn date(&self) -> Date {
    match self {
      CalendarTime::Date(date) => *date,
      CalendarTime::Time(wall) => wall.local.date(),
    }
  }

  pub fn is_date(&self) -> bool {
    matches!(self, CalendarTime::Date(_))
  }

  /// The zone this time is read in, `viewer` for dates and floating times.
  pub fn time_zone(&self, viewer: &TimeZone) -> TimeZone {
    match self {
      CalendarTime::Date(_) => viewer.clone(),
      CalendarTime::Time(wall) => wall.zone.time_zone(viewer),
    }
  }
}

impl WallTime {
  pub fn new(local: DateTime, zone: TimeZoneRef) -> Self {
    Self { local, zone }
  }

  /// A UTC instant as a wall-clock time in UTC.
  pub fn utc(instant: Timestamp) -> Self {
    Self {
      local: TimeZone::UTC.to_datetime(instant),
      zone: TimeZoneRef::Utc,
    }
  }

  /// The instant of this wall-clock time; floating times and unknown zones are read in `viewer`.
  pub fn to_timestamp(&self, viewer: &TimeZone) -> Option<Timestamp> {
    resolve(self.local, &self.zone.time_zone(viewer))
  }
}

impl TimeZoneRef {
  /// The zone to read a wall-clock time in.
  pub fn time_zone(&self, viewer: &TimeZone) -> TimeZone {
    match self {
      TimeZoneRef::Utc => TimeZone::UTC,
      TimeZoneRef::Floating => viewer.clone(),
      TimeZoneRef::Named(name) => name.time_zone().unwrap_or_else(|| viewer.clone()),
    }
  }
}

impl ZoneName {
  /// A `TZID` as it came. Mozilla-style prefixes (`/mozilla.org/20050126_1/Europe/Berlin`) and
  /// IANA names in another case are mapped to the database's spelling; anything else is kept.
  pub fn from_tzid(tzid: &str) -> Self {
    if named(tzid).is_some() {
      return Self(tzid.to_owned());
    }
    let parts: Vec<&str> = tzid.split('/').collect();
    let maybe_iana = (0..parts.len())
      .map(|first| parts[first..].join("/"))
      .filter(|suffix| !suffix.is_empty())
      .find_map(|suffix| {
        let zone = DATABASE.get(&suffix).ok()?;
        zone
          .iana_name()
          .filter(|name| *name != PLACEHOLDER_ZONE)
          .map(str::to_owned)
      });
    Self(maybe_iana.unwrap_or_else(|| tzid.to_owned()))
  }

  /// An IANA name; `None` for one the database doesn't know.
  pub fn iana(name: &str) -> Option<Self> {
    named(name).map(|_| Self(name.to_owned()))
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }

  /// The zone, when the name is one of the database's.
  pub fn time_zone(&self) -> Option<TimeZone> {
    named(&self.0)
  }
}

impl fmt::Display for ZoneName {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.write_str(&self.0)
  }
}

/// The zone named exactly `name` (`Europe/Berlin`, `UTC`, links such as `US/Eastern`), from the
/// bundled database. The lookup ignores case; this check doesn't, so a stored name is the
/// database's own spelling.
pub fn named(name: &str) -> Option<TimeZone> {
  if name == PLACEHOLDER_ZONE {
    return None;
  }
  DATABASE
    .get(name)
    .ok()
    .filter(|zone| zone.iana_name() == Some(name))
}

/// A wall-clock time as an instant in `zone`. A time the zone skips (the spring change) moves an
/// hour on; one it has twice (the autumn change) takes the earlier. "Every day at 02:30" thus
/// happens once a day, at 03:30 on the day the clocks go forward (as meetings always did).
pub fn resolve(local: DateTime, zone: &TimeZone) -> Option<Timestamp> {
  match earliest(zone.to_ambiguous_timestamp(local)) {
    Some(time) => Some(time),
    None => earliest(zone.to_ambiguous_timestamp(local.checked_add(Span::new().hours(1)).ok()?)),
  }
}

/// The earlier instant of a wall-clock time the zone has twice; `None` for one it skips.
fn earliest(ambiguous: AmbiguousTimestamp) -> Option<Timestamp> {
  match ambiguous.offset() {
    AmbiguousOffset::Unambiguous { .. } | AmbiguousOffset::Fold { .. } => ambiguous.earlier().ok(),
    AmbiguousOffset::Gap { .. } => None,
  }
}

// ---- Naive seconds and civil arithmetic ----

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
  let year = if month <= 2 { year - 1 } else { year };
  let era = year.div_euclid(400);
  let year_of_era = year - era * 400;
  let month_index = (month + 9) % 12;
  let day_of_year = (153 * month_index + 2) / 5 + day - 1;
  let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
  era * 146_097 + day_of_era - 719_468
}

/// The date of a day number of [`days_from_civil`].
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
  let shifted = days + 719_468;
  let era = shifted.div_euclid(146_097);
  let day_of_era = shifted - era * 146_097;
  let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
  let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
  let month_index = (5 * day_of_year + 2) / 153;
  let day = day_of_year - (153 * month_index + 2) / 5 + 1;
  let month = if month_index < 10 {
    month_index + 3
  } else {
    month_index - 9
  };
  let year = year_of_era + era * 400 + i64::from(month <= 2);
  (year, month, day)
}

pub(crate) fn is_leap(year: i64) -> bool {
  (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub(crate) fn days_in_month(year: i64, month: i64) -> i64 {
  match month {
    2 if is_leap(year) => 29,
    2 => 28,
    4 | 6 | 9 | 11 => 30,
    _ => 31,
  }
}

/// Day of the week of a day number, Monday = 0.
pub(crate) fn weekday_of_day(days: i64) -> i64 {
  // 1970-01-01 was a Thursday.
  (days + 3).rem_euclid(7)
}

/// Monday = 0 … Sunday = 6.
pub(crate) fn weekday_index(weekday: Weekday) -> i64 {
  i64::from(weekday.to_monday_zero_offset())
}

pub(crate) fn weekday_from_index(index: i64) -> Weekday {
  match index.rem_euclid(7) {
    0 => Weekday::Monday,
    1 => Weekday::Tuesday,
    2 => Weekday::Wednesday,
    3 => Weekday::Thursday,
    4 => Weekday::Friday,
    5 => Weekday::Saturday,
    _ => Weekday::Sunday,
  }
}

/// A wall-clock time as naive seconds.
pub(crate) fn naive_seconds(local: DateTime) -> i64 {
  let date = local.date();
  let days = days_from_civil(
    i64::from(date.year()),
    i64::from(date.month()),
    i64::from(date.day()),
  );
  days * DAY_SECONDS
    + i64::from(local.hour()) * 3600
    + i64::from(local.minute()) * 60
    + i64::from(local.second())
}

pub(crate) fn naive_date(date: Date) -> i64 {
  naive_seconds(date.to_datetime(jiff::civil::Time::midnight()))
}

/// Naive seconds as a wall-clock time; `None` outside the years jiff represents.
pub(crate) fn naive_to_datetime(seconds: i64) -> Option<DateTime> {
  let (year, month, day) = civil_from_days(seconds.div_euclid(DAY_SECONDS));
  let time = seconds.rem_euclid(DAY_SECONDS);
  DateTime::new(
    i16::try_from(year).ok()?,
    i8::try_from(month).ok()?,
    i8::try_from(day).ok()?,
    i8::try_from(time / 3600).ok()?,
    i8::try_from(time % 3600 / 60).ok()?,
    i8::try_from(time % 60).ok()?,
    0,
  )
  .ok()
}

/// The date `days` after `date`.
pub(crate) fn add_days(date: Date, days: i64) -> Option<Date> {
  date.checked_add(Span::new().try_days(days).ok()?).ok()
}

// ---- iCalendar value forms (RFC 5545 §3.3) ----

/// `YYYYMMDD`.
pub(crate) fn parse_date(value: &str) -> Option<Date> {
  if value.len() != 8 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
    return None;
  }
  Date::new(
    value[0..4].parse().ok()?,
    value[4..6].parse().ok()?,
    value[6..8].parse().ok()?,
  )
  .ok()
}

/// `YYYYMMDDTHHMMSS` with an optional `Z`; the flag says whether it was UTC. A leap second (60)
/// is read as 59.
pub(crate) fn parse_date_time(value: &str) -> Option<(DateTime, bool)> {
  let (body, is_utc) = match value.strip_suffix(['Z', 'z']) {
    Some(body) => (body, true),
    None => (value, false),
  };
  let (date, time) = body.split_once(['T', 't'])?;
  if time.len() != 6 || !time.bytes().all(|byte| byte.is_ascii_digit()) {
    return None;
  }
  let date = parse_date(date)?;
  let second: i8 = time[4..6].parse().ok()?;
  let local = date.to_datetime(
    jiff::civil::Time::new(
      time[0..2].parse().ok()?,
      time[2..4].parse().ok()?,
      second.min(59),
      0,
    )
    .ok()?,
  );
  Some((local, is_utc))
}

pub(crate) fn format_date(date: Date) -> String {
  format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

/// `YYYYMMDDTHHMMSS`, with `Z` when `is_utc`.
pub(crate) fn format_date_time(local: DateTime, is_utc: bool) -> String {
  format!(
    "{}T{:02}{:02}{:02}{}",
    format_date(local.date()),
    local.hour(),
    local.minute(),
    local.second(),
    if is_utc { "Z" } else { "" }
  )
}

/// An iCalendar duration (`-PT15M`, `P1D`, `P1W`, `P1DT2H`). Days are 24 hours here: reminders
/// and event lengths are exact durations.
pub(crate) fn parse_duration(value: &str) -> Option<SignedDuration> {
  let (sign, rest) = match value.as_bytes().first() {
    Some(b'-') => (-1, &value[1..]),
    Some(b'+') => (1, &value[1..]),
    _ => (1, value),
  };
  let rest = rest.strip_prefix(['P', 'p'])?;
  let mut total: i64 = 0;
  let mut is_time = false;
  let mut number = String::new();
  let mut has_unit = false;
  let mut has_time_unit = false;
  for character in rest.chars() {
    let unit = match character.to_ascii_uppercase() {
      digit @ '0'..='9' => {
        if number.len() >= 9 {
          return None;
        }
        number.push(digit);
        continue;
      },
      'T' if !is_time && number.is_empty() => {
        is_time = true;
        continue;
      },
      'W' if !is_time => 7 * DAY_SECONDS,
      'D' if !is_time => DAY_SECONDS,
      'H' if is_time => 3600,
      'M' if is_time => 60,
      'S' if is_time => 1,
      _ => return None,
    };
    let count: i64 = number.parse().ok()?;
    number.clear();
    total = total.checked_add(count.checked_mul(unit)?)?;
    has_unit = true;
    has_time_unit |= is_time;
    if total > MAX_DURATION_SECONDS {
      return None;
    }
  }
  if !number.is_empty() || !has_unit || (is_time && !has_time_unit) {
    return None;
  }
  Some(SignedDuration::from_secs(sign * total))
}

/// An exact duration in iCalendar form: whole days as `D`, the rest as `T…H…M…S`.
pub(crate) fn format_duration(duration: SignedDuration) -> String {
  let seconds = duration.as_secs();
  let sign = if seconds < 0 { "-" } else { "" };
  let mut rest = seconds.unsigned_abs();
  if rest == 0 {
    return "PT0S".to_owned();
  }
  let day = DAY_SECONDS.unsigned_abs();
  let mut text = format!("{sign}P");
  if rest >= day && rest.is_multiple_of(7 * day) {
    return format!("{text}{}W", rest / (7 * day));
  }
  if rest >= day {
    text.push_str(&format!("{}D", rest / day));
    rest %= day;
  }
  if rest > 0 {
    text.push('T');
    for (unit, letter) in [(3600, 'H'), (60, 'M'), (1, 'S')] {
      if rest >= unit {
        text.push_str(&format!("{}{letter}", rest / unit));
        rest %= unit;
      }
    }
  }
  text
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;

  use super::*;

  #[test]
  fn civil_day_numbers_round_trip() {
    for days in [-800_000, -1, 0, 1, 59, 365, 11_016, 20_000, 2_932_896] {
      let (year, month, day) = civil_from_days(days);
      assert_eq!(days_from_civil(year, month, day), days);
    }
    assert_eq!(days_from_civil(1970, 1, 1), 0);
    assert_eq!(weekday_of_day(days_from_civil(2026, 11, 2)), 0);
  }

  #[test]
  fn naive_seconds_round_trip() {
    let local = date(2026, 3, 29).at(2, 30, 0, 0);
    assert_eq!(naive_to_datetime(naive_seconds(local)), Some(local));
  }

  #[test]
  fn durations_parse_and_print() {
    assert_eq!(parse_duration("-PT15M"), Some(SignedDuration::from_mins(-15)));
    assert_eq!(parse_duration("P1W"), Some(SignedDuration::from_hours(7 * 24)));
    assert_eq!(
      parse_duration("P1DT2H3M4S"),
      Some(SignedDuration::from_secs(93_784))
    );
    for bad in [
      "",
      "P",
      "PT",
      "P1H",
      "PT1D",
      "P1",
      "-",
      "P99999999999D",
      "PXD",
      "P1DT",
    ] {
      assert_eq!(parse_duration(bad), None, "{bad}");
    }
    assert_eq!(format_duration(SignedDuration::from_mins(-15)), "-PT15M");
    assert_eq!(format_duration(SignedDuration::from_secs(93_784)), "P1DT2H3M4S");
    assert_eq!(format_duration(SignedDuration::from_hours(14 * 24)), "P2W");
    assert_eq!(format_duration(SignedDuration::ZERO), "PT0S");
  }

  #[test]
  fn date_times_parse_and_print() {
    assert_eq!(
      parse_date_time("20261102T090000Z"),
      Some((date(2026, 11, 2).at(9, 0, 0, 0), true))
    );
    assert_eq!(
      parse_date_time("20161231T235960"),
      Some((date(2016, 12, 31).at(23, 59, 59, 0), false))
    );
    for bad in [
      "",
      "2026",
      "20261302T090000",
      "20261102T250000",
      "20261102 090000",
      "20261102T0900",
    ] {
      assert_eq!(parse_date_time(bad), None, "{bad}");
    }
    assert_eq!(
      format_date_time(date(2026, 1, 5).at(7, 8, 9, 0), true),
      "20260105T070809Z"
    );
  }

  #[test]
  fn tzids_map_to_iana_names_where_they_can() {
    assert_eq!(ZoneName::from_tzid("Europe/Berlin").as_str(), "Europe/Berlin");
    assert_eq!(
      ZoneName::from_tzid("/mozilla.org/20050126_1/Europe/Berlin").as_str(),
      "Europe/Berlin"
    );
    let custom = ZoneName::from_tzid("Custom Standard Time");
    assert_eq!(custom.as_str(), "Custom Standard Time");
    assert!(custom.time_zone().is_none());
    assert!(ZoneName::iana("Factory").is_none());
  }

  #[test]
  fn skipped_times_move_an_hour_on_and_doubled_ones_take_the_earlier() {
    let berlin = named("Europe/Berlin").unwrap();
    let spring = resolve(date(2026, 3, 29).at(2, 30, 0, 0), &berlin).unwrap();
    assert_eq!(berlin.to_datetime(spring), date(2026, 3, 29).at(3, 30, 0, 0));
    let autumn = resolve(date(2026, 10, 25).at(2, 30, 0, 0), &berlin).unwrap();
    assert_eq!(autumn.as_second(), 1_792_888_200);
  }
}
