//! The occurrences of a repeating meeting inside a time range (docs/meetings.md): a series is stored
//! once, with the first occurrence's start; the list expands it so every occurrence can remind,
//! appear in the calendar view and be joined.
//!
//! The expansion is the calendar's (`teamcraft_client_api::calendar`, docs/calendar.md §10.3), so a
//! meeting and its calendar event agree on every occurrence: the meeting's rule becomes an RFC 5545
//! rule ([`RecurrenceRule::from_meeting`]) and repeats on the organizer's wall clock: "every Monday
//! at 09:00" stays at 09:00 local time across a daylight-saving change, so the UTC instant moves by
//! an hour. The first occurrence is always the stored start (RFC 5545: DTSTART is the first
//! instance), also when it falls on a day the rule doesn't name; `count` includes it.
//!
//! A series that skips public holidays (#1053) leaves out the occurrences whose start falls on a
//! holiday, on the same wall clock. Like `EXDATE` they still count towards `count`.

use std::collections::HashSet;

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use teamcraft_client_api::calendar::expand::{ExpansionLimits, RuleStarts};
use teamcraft_client_api::calendar::rrule::RecurrenceRule;
use teamcraft_client_api::calendar::time::{CalendarTime, TimeZoneRef, WallTime};
use teamcraft_proto::{MeetingRecurrence, Weekday};

use crate::holidays::HolidaySource;

/// Occurrences looked at per series at most, whatever the range: an open-ended daily series asked
/// for ten years stops here instead of looping on.
const MAX_STEPS: u32 = 20_000;
/// Work budget of one series' expansion: enough for [`MAX_STEPS`] occurrences of any meeting rule
/// (a weekly rule looks at seven days per week), and an end for rules that never match again.
const MAX_WORK: u64 = 400_000;

/// One occurrence: start and end in Unix milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Occurrence {
  pub starts_at_ms: i64,
  pub ends_at_ms: i64,
}

/// The series' occurrences that end after `from_ms` and start before `to_ms`, soonest first. The
/// first occurrence is `first_start_ms` itself; the length of each is `duration_ms`.
pub fn occurrences_in(
  first_start_ms: i64,
  duration_ms: i64,
  recurrence: &MeetingRecurrence,
  zone: &TimeZone,
  from_ms: i64,
  to_ms: i64,
) -> Vec<Occurrence> {
  with_series_starts(first_start_ms, recurrence, zone, |starts| {
    starts
      .take_while(|starts_at_ms| *starts_at_ms < to_ms)
      .map(|starts_at_ms| Occurrence {
        starts_at_ms,
        ends_at_ms: starts_at_ms.saturating_add(duration_ms),
      })
      .filter(|occurrence| occurrence.ends_at_ms > from_ms)
      .collect()
  })
}

/// Whether the series has an occurrence that starts exactly at `at_ms`.
pub fn is_occurrence_start(
  first_start_ms: i64,
  recurrence: &MeetingRecurrence,
  zone: &TimeZone,
  at_ms: i64,
) -> bool {
  with_series_starts(first_start_ms, recurrence, zone, |starts| {
    starts
      .take_while(|starts_at_ms| *starts_at_ms <= at_ms)
      .any(|starts_at_ms| starts_at_ms == at_ms)
  })
}

/// The starts among `occurrences` that fall on one of `holidays` on the wall clock of `zone`. One
/// question to the source for the whole span.
pub fn holiday_starts(
  occurrences: &[Occurrence],
  zone: &TimeZone,
  holidays: &dyn HolidaySource,
) -> HashSet<i64> {
  let dated: Vec<(i64, Date)> = occurrences
    .iter()
    .filter_map(|occurrence| {
      let start = local_time(occurrence.starts_at_ms, zone)?;
      Some((occurrence.starts_at_ms, start.date()))
    })
    .collect();
  let (Some(first), Some(last)) = (
    dated.iter().map(|(_, date)| *date).min(),
    dated.iter().map(|(_, date)| *date).max(),
  ) else {
    return HashSet::new();
  };
  let on_holidays = holidays.holidays_between(first, last);
  dated
    .into_iter()
    .filter(|(_, date)| on_holidays.contains(date))
    .map(|(starts_at_ms, _)| starts_at_ms)
    .collect()
}

/// The day of the week as the wire names it, Monday first; `None` for one this version doesn't know.
pub fn weekday_index(weekday: &Weekday) -> Option<u32> {
  match weekday {
    Weekday::Monday => Some(0),
    Weekday::Tuesday => Some(1),
    Weekday::Wednesday => Some(2),
    Weekday::Thursday => Some(3),
    Weekday::Friday => Some(4),
    Weekday::Saturday => Some(5),
    Weekday::Sunday => Some(6),
    Weekday::Unknown(_) => None,
  }
}

/// Hands every start of the series in order, as Unix milliseconds, with the rule's count and end
/// applied, to `consume` (lazily: a near range stops early). A rule of a frequency this version
/// doesn't know has only the first occurrence.
fn with_series_starts<T>(
  first_start_ms: i64,
  recurrence: &MeetingRecurrence,
  zone: &TimeZone,
  consume: impl FnOnce(&mut dyn Iterator<Item = i64>) -> T,
) -> T {
  let Some(first) = local_time(first_start_ms, zone) else {
    return consume(&mut std::iter::empty());
  };
  let maybe_rule = RecurrenceRule::from_meeting(recurrence, first);
  // `count` and `until` both apply, as they always did (validation allows only one of them).
  let until_ms = recurrence.maybe_until.map_or(i64::MAX, |until| until.0);
  let limits = ExpansionLimits {
    max_instances: MAX_STEPS as usize,
    max_steps: MAX_WORK,
  };
  let first = CalendarTime::Time(WallTime::new(first, TimeZoneRef::Floating));
  let mut starts = RuleStarts::new(maybe_rule.as_ref(), &first, zone, &limits)
    .map(|instance| instance.at.as_millisecond())
    .take_while(|starts_at_ms| *starts_at_ms <= until_ms);
  consume(&mut starts)
}

/// The wall clock of `zone` at a UTC instant in Unix milliseconds.
fn local_time(unix_ms: i64, zone: &TimeZone) -> Option<DateTime> {
  Some(zone.to_datetime(Timestamp::from_millisecond(unix_ms).ok()?))
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;
  use teamcraft_proto::{RecurrenceFrequency, UnixMillis};

  use super::*;

  const HOUR: i64 = 3_600_000;
  const DAY: i64 = 24 * HOUR;
  const WORK_WEEK: [Weekday; 5] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
  ];

  mod ranges {
    use super::*;

    #[test]
    fn a_daily_series_expands_inside_the_range() {
      let found = occurrences_in(
        0,
        HOUR,
        &series(RecurrenceFrequency::Daily, 1, None),
        &TimeZone::UTC,
        2 * DAY,
        5 * DAY,
      );
      assert_eq!(starts(&found), vec![2 * DAY, 3 * DAY, 4 * DAY]);
    }

    #[test]
    fn an_occurrence_still_running_at_the_start_of_the_range_counts() {
      let found = occurrences_in(
        0,
        2 * HOUR,
        &series(RecurrenceFrequency::Daily, 1, None),
        &TimeZone::UTC,
        DAY + HOUR,
        DAY + 2 * HOUR,
      );
      assert_eq!(found.len(), 1);
      assert_eq!(found[0].starts_at_ms, DAY);
    }

    #[test]
    fn the_count_limits_the_series_and_includes_the_first() {
      let found = occurrences_in(
        0,
        HOUR,
        &series(RecurrenceFrequency::Weekly, 2, Some(3)),
        &TimeZone::UTC,
        0,
        365 * DAY,
      );
      assert_eq!(starts(&found), vec![0, 14 * DAY, 28 * DAY]);
    }

    #[test]
    fn until_ends_the_series_and_includes_an_occurrence_starting_then() {
      let mut daily = series(RecurrenceFrequency::Daily, 1, None);
      daily.maybe_until = Some(UnixMillis(3 * DAY));
      let found = occurrences_in(0, HOUR, &daily, &TimeZone::UTC, 0, 365 * DAY);
      assert_eq!(starts(&found), vec![0, DAY, 2 * DAY, 3 * DAY]);
    }

    #[test]
    fn an_open_ended_series_in_a_huge_range_stops() {
      let found = occurrences_in(
        0,
        HOUR,
        &series(RecurrenceFrequency::Daily, 1, None),
        &TimeZone::UTC,
        0,
        i64::MAX,
      );
      assert_eq!(found.len(), MAX_STEPS as usize);
    }

    #[test]
    fn only_real_starts_are_occurrences() {
      let daily = series(RecurrenceFrequency::Daily, 2, None);
      assert!(is_occurrence_start(0, &daily, &TimeZone::UTC, 4 * DAY));
      assert!(!is_occurrence_start(0, &daily, &TimeZone::UTC, 3 * DAY));
      assert!(!is_occurrence_start(0, &daily, &TimeZone::UTC, 4 * DAY + 1));
      assert!(!is_occurrence_start(0, &daily, &TimeZone::UTC, -2 * DAY));
    }
  }

  mod weekdays {
    use super::*;

    #[test]
    fn a_daily_series_on_work_days_skips_the_weekend() {
      // Thursday 2026-10-29 09:00 UTC.
      let first = utc(2026, 10, 29, 9);
      let mut daily = series(RecurrenceFrequency::Daily, 1, Some(4));
      daily.weekdays = WORK_WEEK.to_vec();
      let found = occurrences_in(first, HOUR, &daily, &TimeZone::UTC, 0, i64::MAX);
      assert_eq!(days(&found), vec![29, 30, 2, 3]);
    }

    #[test]
    fn a_weekly_series_meets_on_each_chosen_day() {
      // Monday 2026-11-02, every second week on Monday and Thursday.
      let first = utc(2026, 11, 2, 9);
      let mut weekly = series(RecurrenceFrequency::Weekly, 2, Some(5));
      weekly.weekdays = vec![Weekday::Thursday, Weekday::Monday];
      let found = occurrences_in(first, HOUR, &weekly, &TimeZone::UTC, 0, i64::MAX);
      assert_eq!(days(&found), vec![2, 5, 16, 19, 30]);
    }

    #[test]
    fn days_of_the_first_week_before_the_start_are_left_out() {
      // Wednesday 2026-11-04; Monday of that week is before the start.
      let first = utc(2026, 11, 4, 9);
      let mut weekly = series(RecurrenceFrequency::Weekly, 1, Some(3));
      weekly.weekdays = vec![Weekday::Monday, Weekday::Wednesday];
      let found = occurrences_in(first, HOUR, &weekly, &TimeZone::UTC, 0, i64::MAX);
      assert_eq!(days(&found), vec![4, 9, 11]);
    }

    #[test]
    fn a_first_occurrence_off_the_chosen_days_still_counts() {
      // Saturday 2026-10-31, then work days only.
      let first = utc(2026, 10, 31, 9);
      let mut daily = series(RecurrenceFrequency::Daily, 1, Some(3));
      daily.weekdays = WORK_WEEK.to_vec();
      let found = occurrences_in(first, HOUR, &daily, &TimeZone::UTC, 0, i64::MAX);
      assert_eq!(days(&found), vec![31, 2, 3]);
    }

    #[test]
    fn days_that_an_interval_never_reaches_end_the_series_without_looping() {
      // Every seventh day from a Monday, but only on Tuesdays: never after the first.
      let first = utc(2026, 11, 2, 9);
      let mut daily = series(RecurrenceFrequency::Daily, 7, None);
      daily.weekdays = vec![Weekday::Tuesday];
      let found = occurrences_in(first, HOUR, &daily, &TimeZone::UTC, 0, i64::MAX);
      assert_eq!(found.len(), 1);
    }

    #[test]
    fn work_days_are_the_organizers_not_utc() {
      // Monday 2026-11-02 00:30 in Berlin is Sunday 23:30 UTC; Friday's meeting is the last of the week.
      let zone = berlin();
      let first = local_ms(&zone, 2026, 11, 2, 0, 30);
      let mut daily = series(RecurrenceFrequency::Daily, 1, Some(6));
      daily.weekdays = WORK_WEEK.to_vec();
      let found = occurrences_in(first, HOUR, &daily, &zone, 0, i64::MAX);
      let local_days: Vec<i8> = found
        .iter()
        .map(|occurrence| local_at(&zone, occurrence.starts_at_ms).day())
        .collect();
      assert_eq!(local_days, vec![2, 3, 4, 5, 6, 9]);
    }
  }

  mod wall_clock {
    use super::*;

    #[test]
    fn a_weekly_meeting_keeps_its_local_time_across_the_spring_change() {
      let zone = berlin();
      // Monday 2026-03-23 09:00 local (UTC+1); the clocks changed on 2026-03-29.
      let first = local_ms(&zone, 2026, 3, 23, 9, 0);
      let found = occurrences_in(
        first,
        HOUR,
        &series(RecurrenceFrequency::Weekly, 1, Some(2)),
        &zone,
        0,
        i64::MAX,
      );
      assert_eq!(found.len(), 2);
      assert_eq!(found[1].starts_at_ms - found[0].starts_at_ms, 7 * DAY - HOUR);
      let local = local_at(&zone, found[1].starts_at_ms);
      assert_eq!((local.hour(), local.minute()), (9, 0));
    }

    #[test]
    fn a_work_day_meeting_keeps_its_local_time_across_the_autumn_change() {
      let zone = berlin();
      // Friday 2026-10-23 09:00 local (UTC+2); the clocks went back on Sunday 2026-10-25.
      let first = local_ms(&zone, 2026, 10, 23, 9, 0);
      let mut daily = series(RecurrenceFrequency::Daily, 1, Some(2));
      daily.weekdays = WORK_WEEK.to_vec();
      let found = occurrences_in(first, HOUR, &daily, &zone, 0, i64::MAX);
      assert_eq!(found[1].starts_at_ms - found[0].starts_at_ms, 3 * DAY + HOUR);
      let local = local_at(&zone, found[1].starts_at_ms);
      assert_eq!((local.day(), local.hour()), (26, 9));
    }

    #[test]
    fn a_wall_clock_time_the_zone_skips_moves_an_hour_on() {
      let zone = berlin();
      // Saturday 2026-03-28 02:30 local exists; Sunday 2026-03-29 02:30 does not.
      let first = local_ms(&zone, 2026, 3, 28, 2, 30);
      let found = occurrences_in(
        first,
        HOUR,
        &series(RecurrenceFrequency::Daily, 1, Some(2)),
        &zone,
        0,
        i64::MAX,
      );
      let local = local_at(&zone, found[1].starts_at_ms);
      assert_eq!((local.hour(), local.minute()), (3, 30));
    }

    #[test]
    fn a_wall_clock_time_the_zone_has_twice_takes_the_earlier() {
      let zone = berlin();
      // Saturday 2026-10-24 02:30 local (UTC+2); on Sunday 02:30 comes twice, first at UTC+2.
      let first = local_ms(&zone, 2026, 10, 24, 2, 30);
      let found = occurrences_in(
        first,
        HOUR,
        &series(RecurrenceFrequency::Daily, 1, Some(3)),
        &zone,
        0,
        i64::MAX,
      );
      // 2026-10-24T00:30Z, 2026-10-25T00:30Z (the first 02:30), 2026-10-26T01:30Z.
      assert_eq!(
        starts(&found),
        vec![1_792_801_800_000, 1_792_888_200_000, 1_792_978_200_000]
      );
    }

    #[test]
    fn a_skipped_half_hour_moves_a_whole_hour_on() {
      // Lord Howe Island skips 02:00 to 02:30 on Sunday 2026-10-04 (UTC+10:30 to UTC+11).
      let zone = crate::time_zone::named("Australia/Lord_Howe").unwrap();
      let first = local_ms(&zone, 2026, 10, 3, 2, 15);
      let found = occurrences_in(
        first,
        HOUR,
        &series(RecurrenceFrequency::Daily, 1, Some(3)),
        &zone,
        0,
        i64::MAX,
      );
      let local: Vec<(i8, i8, i8)> = found
        .iter()
        .map(|occurrence| {
          let local = local_at(&zone, occurrence.starts_at_ms);
          (local.day(), local.hour(), local.minute())
        })
        .collect();
      assert_eq!(local, vec![(3, 2, 15), (4, 3, 15), (5, 2, 15)]);
      // 2026-10-02T15:45Z, 2026-10-03T16:15Z, 2026-10-04T15:15Z.
      assert_eq!(
        starts(&found),
        vec![1_790_955_900_000, 1_791_044_100_000, 1_791_126_900_000]
      );
    }

    #[test]
    fn a_weekly_series_keeps_its_utc_instants_across_both_changes() {
      let zone = berlin();
      // Monday 2026-03-23 09:00 local; every four weeks, through spring and autumn.
      let first = local_ms(&zone, 2026, 3, 23, 9, 0);
      let found = occurrences_in(
        first,
        HOUR,
        &series(RecurrenceFrequency::Weekly, 31, Some(3)),
        &zone,
        0,
        i64::MAX,
      );
      // 2026-03-23T08:00Z, 2026-10-26T08:00Z (UTC+1 again), 2027-05-31T07:00Z (UTC+2).
      assert_eq!(
        starts(&found),
        vec![1_774_252_800_000, 1_793_001_600_000, 1_811_746_800_000]
      );
    }

    #[test]
    fn a_monthly_meeting_on_the_31st_takes_the_last_day_of_shorter_months() {
      let first = utc(2026, 1, 31, 10);
      let found = occurrences_in(
        first,
        HOUR,
        &series(RecurrenceFrequency::Monthly, 1, Some(3)),
        &TimeZone::UTC,
        0,
        i64::MAX,
      );
      let dates: Vec<(i8, i8)> = found
        .iter()
        .map(|occurrence| {
          let local = local_at(&TimeZone::UTC, occurrence.starts_at_ms);
          (local.month(), local.day())
        })
        .collect();
      assert_eq!(dates, vec![(1, 31), (2, 28), (3, 31)]);
    }
  }

  mod holidays {
    use std::collections::BTreeSet;

    use super::*;
    use crate::holidays::{BundledHolidays, HolidayRegion};

    /// A fixed list of holidays.
    struct Listed(Vec<Date>);

    impl HolidaySource for Listed {
      fn holidays_between(&self, from: Date, to: Date) -> BTreeSet<Date> {
        self
          .0
          .iter()
          .copied()
          .filter(|date| (from..=to).contains(date))
          .collect()
      }
    }

    #[test]
    fn a_work_day_series_leaves_out_the_holidays_of_its_region() {
      // Thursday 2026-12-24, work days, in Bavaria: Christmas, New Year's Day and Epiphany fall out
      // (Boxing Day is a Saturday anyway).
      let zone = berlin();
      let first = local_ms(&zone, 2026, 12, 24, 9, 0);
      let mut daily = series(RecurrenceFrequency::Daily, 1, Some(10));
      daily.weekdays = WORK_WEEK.to_vec();
      let found = occurrences_in(first, HOUR, &daily, &zone, 0, i64::MAX);
      let skipped = holiday_starts(&found, &zone, &BundledHolidays::new(HolidayRegion::Bavaria));
      let kept: Vec<(i8, i8)> = found
        .iter()
        .filter(|occurrence| !skipped.contains(&occurrence.starts_at_ms))
        .map(|occurrence| {
          let local = local_at(&zone, occurrence.starts_at_ms);
          (local.month(), local.day())
        })
        .collect();
      // The count includes the skipped ones, as with EXDATE.
      assert_eq!(found.len(), 10);
      assert_eq!(skipped.len(), 3);
      assert_eq!(
        kept,
        vec![(12, 24), (12, 28), (12, 29), (12, 30), (12, 31), (1, 4), (1, 5)]
      );
    }

    #[test]
    fn the_holiday_is_the_organizers_day_not_utc() {
      // 00:30 on New Year's Day in Berlin is still 31 December in UTC.
      let zone = berlin();
      let first = local_ms(&zone, 2026, 12, 31, 0, 30);
      let found = occurrences_in(
        first,
        HOUR,
        &series(RecurrenceFrequency::Daily, 1, Some(2)),
        &zone,
        0,
        i64::MAX,
      );
      let new_year = Listed(vec![date(2027, 1, 1)]);
      assert_eq!(
        holiday_starts(&found, &zone, &new_year),
        HashSet::from([found[1].starts_at_ms])
      );
      assert!(holiday_starts(&found, &TimeZone::UTC, &new_year).is_empty());
    }

    #[test]
    fn no_occurrences_ask_nothing() {
      assert!(holiday_starts(&[], &TimeZone::UTC, &Listed(Vec::new())).is_empty());
    }
  }

  fn series(frequency: RecurrenceFrequency, interval: u32, maybe_count: Option<u32>) -> MeetingRecurrence {
    MeetingRecurrence {
      frequency,
      interval,
      weekdays: Vec::new(),
      maybe_count,
      maybe_until: None,
      skips_holidays: false,
    }
  }

  fn utc(year: i16, month: i8, day: i8, hour: i8) -> i64 {
    local_ms(&TimeZone::UTC, year, month, day, hour, 0)
  }

  fn local_ms(zone: &TimeZone, year: i16, month: i8, day: i8, hour: i8, minute: i8) -> i64 {
    date(year, month, day)
      .at(hour, minute, 0, 0)
      .to_zoned_datetime(zone.clone())
      .unwrap()
      .timestamp()
      .as_millisecond()
  }

  fn local_at(zone: &TimeZone, unix_ms: i64) -> DateTime {
    local_time(unix_ms, zone).unwrap()
  }

  fn berlin() -> TimeZone {
    crate::time_zone::named("Europe/Berlin").unwrap()
  }

  fn starts(found: &[Occurrence]) -> Vec<i64> {
    found.iter().map(|occurrence| occurrence.starts_at_ms).collect()
  }

  fn days(found: &[Occurrence]) -> Vec<i8> {
    found
      .iter()
      .map(|occurrence| local_at(&TimeZone::UTC, occurrence.starts_at_ms).day())
      .collect()
  }
}
