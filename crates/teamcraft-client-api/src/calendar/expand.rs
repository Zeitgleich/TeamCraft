//! The occurrences of an entry in a time range (docs/calendar.md §10.3): a series is stored once
//! and expanded only for the range a view shows. Occurrences repeat on the entry's wall clock, so
//! "every Monday 09:00 Berlin" stays at 09:00 across daylight-saving changes and its UTC instant
//! moves. DTSTART is always the first occurrence and counts towards `COUNT`.
//!
//! The same expansion serves the server's meeting series ([`RuleStarts`]), so a meeting and its
//! calendar event can never disagree about when they happen.

use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

use super::entry::{CalendarEntry, EntryDetails, EventTiming};
use super::rrule::{Budget, Expansion, RecurrenceRule, RuleEnd};
use super::time::{
  CalendarTime, DAY_SECONDS, TimeZoneRef, WallTime, add_days, naive_date, naive_seconds, naive_to_datetime,
};

/// Instances one expansion may visit by default (also the ones before the range a `COUNT` rule
/// has to walk through).
pub const DEFAULT_MAX_INSTANCES: usize = 10_000;
/// Work steps of one expansion by default (see [`Budget`]).
pub const DEFAULT_MAX_STEPS: u64 = 200_000;

/// Caps of one expansion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpansionLimits {
  pub max_instances: usize,
  pub max_steps: u64,
}

/// One occurrence of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
  /// Where the occurrence sits in the series: its original start, the key an override names
  /// (`RECURRENCE-ID`). `None` for an entry that doesn't repeat.
  pub maybe_recurrence_id: Option<CalendarTime>,
  pub start: CalendarTime,
  /// The end; for a task its due time (or its start when it has none).
  pub end: CalendarTime,
  pub starts_at: Timestamp,
  pub ends_at: Timestamp,
  /// The override (index into the overrides passed in) that replaces this occurrence.
  pub maybe_override: Option<usize>,
}

/// The result of an expansion.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Expanded {
  /// Soonest first.
  pub occurrences: Vec<Occurrence>,
  /// The expansion hit its limits; later occurrences may be missing.
  pub is_truncated: bool,
}

/// One start of a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleInstance {
  pub time: CalendarTime,
  pub at: Timestamp,
}

/// The starts of a rule from its first occurrence on, in order, with its `COUNT` and `UNTIL` and
/// the caps applied.
pub struct RuleStarts<'r> {
  maybe_expansion: Option<Expansion<'r>>,
  first: CalendarTime,
  zone: TimeZone,
  maybe_until: Option<&'r CalendarTime>,
  budget: Budget,
  instances_left: usize,
  is_first_pending: bool,
  is_truncated: bool,
  is_done: bool,
}

impl Default for ExpansionLimits {
  fn default() -> Self {
    Self {
      max_instances: DEFAULT_MAX_INSTANCES,
      max_steps: DEFAULT_MAX_STEPS,
    }
  }
}

impl<'r> RuleStarts<'r> {
  /// The starts of `maybe_rule` from `first`. Without a rule, or with one this version doesn't
  /// expand, only `first`. Dates and floating times are read in `viewer`.
  pub fn new(
    maybe_rule: Option<&'r RecurrenceRule>,
    first: &CalendarTime,
    viewer: &TimeZone,
    limits: &ExpansionLimits,
  ) -> Self {
    let (start, is_date) = match first {
      CalendarTime::Date(date) => (naive_date(*date), true),
      CalendarTime::Time(wall) => (naive_seconds(wall.local), false),
    };
    let maybe_until = maybe_rule.and_then(|rule| match &rule.end {
      RuleEnd::Until(until) => Some(until),
      _ => None,
    });
    // The rule stops a day after UNTIL's wall clock at the latest; the exact check is per instant.
    let maybe_naive_until = maybe_until.map(|until| match until {
      CalendarTime::Date(date) => naive_date(*date) + DAY_SECONDS,
      CalendarTime::Time(wall) => naive_seconds(wall.local) + 2 * DAY_SECONDS,
    });
    Self {
      maybe_expansion: maybe_rule.and_then(|rule| Expansion::new(rule, start, is_date, maybe_naive_until)),
      first: first.clone(),
      zone: first.time_zone(viewer),
      maybe_until,
      budget: Budget::new(limits.max_steps),
      instances_left: limits.max_instances,
      is_first_pending: true,
      is_truncated: false,
      is_done: false,
    }
  }

  /// Jumps close to `at` (a little before), so a range far in the future doesn't walk the whole
  /// series. Has no effect on rules with `COUNT`, which must count every instance.
  pub fn skip_to(&mut self, at: Timestamp) {
    if let Some(expansion) = &mut self.maybe_expansion {
      let local = naive_seconds(self.zone.to_datetime(at));
      expansion.skip_to(local - 2 * DAY_SECONDS);
    }
  }

  /// Whether the caps ended the iteration early.
  pub fn is_truncated(&self) -> bool {
    self.is_truncated
  }

  fn instance(&self, naive: i64) -> Option<CalendarTime> {
    Some(match &self.first {
      CalendarTime::Date(_) => CalendarTime::Date(naive_to_datetime(naive)?.date()),
      CalendarTime::Time(wall) => {
        CalendarTime::Time(WallTime::new(naive_to_datetime(naive)?, wall.zone.clone()))
      },
    })
  }

  fn is_after_until(&self, time: &CalendarTime, at: Timestamp) -> bool {
    let Some(until) = self.maybe_until else {
      return false;
    };
    match (until, time) {
      (CalendarTime::Date(until), _) => time.date() > *until,
      (CalendarTime::Time(until), CalendarTime::Time(wall)) if until.zone == TimeZoneRef::Floating => {
        wall.local > until.local
      },
      (CalendarTime::Time(until), _) => until.to_timestamp(&self.zone).is_some_and(|until| at > until),
    }
  }
}

impl Iterator for RuleStarts<'_> {
  type Item = RuleInstance;

  fn next(&mut self) -> Option<RuleInstance> {
    loop {
      if self.is_done {
        return None;
      }
      if self.instances_left == 0 {
        self.is_truncated = true;
        self.is_done = true;
        return None;
      }
      let time = if self.is_first_pending {
        self.is_first_pending = false;
        // The expansion yields DTSTART first as well; it is taken from there when there is one.
        match &mut self.maybe_expansion {
          Some(expansion) => {
            if expansion.next(&mut self.budget).is_err() {
              self.is_truncated = true;
              self.is_done = true;
              return None;
            }
          },
          None => self.is_done = true,
        }
        self.first.clone()
      } else {
        let Some(expansion) = &mut self.maybe_expansion else {
          return None;
        };
        match expansion.next(&mut self.budget) {
          Ok(Some(naive)) => match self.instance(naive) {
            Some(time) => time,
            None => continue,
          },
          Ok(None) => {
            self.is_done = true;
            return None;
          },
          Err(_) => {
            self.is_truncated = true;
            self.is_done = true;
            return None;
          },
        }
      };
      if self.budget.charge(1).is_err() {
        self.is_truncated = true;
        self.is_done = true;
        return None;
      }
      let Some(at) = time.to_timestamp(&self.zone) else {
        continue;
      };
      if self.is_after_until(&time, at) {
        self.is_done = true;
        return None;
      }
      self.instances_left -= 1;
      return Some(RuleInstance { time, at });
    }
  }
}

/// The occurrences of `series` and its `overrides` that overlap `from..to` (an occurrence of zero
/// length counts when it starts inside). Dates and floating times are read in `viewer`. Cancelled
/// overrides and `EXDATE`s leave their occurrence out.
pub fn occurrences_between(
  series: &CalendarEntry,
  overrides: &[CalendarEntry],
  from: Timestamp,
  to: Timestamp,
  viewer: &TimeZone,
  limits: &ExpansionLimits,
) -> Expanded {
  let mut expanded = Expanded::default();
  let Some(span) = EntrySpan::of(series, viewer) else {
    return expanded;
  };
  let is_recurring = series.is_recurring();
  let excluded: HashSet<InstanceKey> = series
    .recurrence
    .excluded_dates
    .iter()
    .filter_map(|time| InstanceKey::of(time, viewer))
    .collect();
  let excluded_days: HashSet<Date> = series
    .recurrence
    .excluded_dates
    .iter()
    .filter_map(|time| match time {
      CalendarTime::Date(date) => Some(*date),
      CalendarTime::Time(_) => None,
    })
    .collect();
  let overridden: HashMap<InstanceKey, usize> = overrides
    .iter()
    .enumerate()
    .filter_map(|(index, entry)| {
      Some((
        InstanceKey::of(entry.maybe_recurrence_id.as_ref()?, viewer)?,
        index,
      ))
    })
    .collect();
  let mut instances = series_instances(
    series,
    &span,
    from,
    to,
    viewer,
    limits,
    &mut expanded.is_truncated,
  );
  instances.retain(|instance| {
    let Some(key) = InstanceKey::of(&instance.time, viewer) else {
      return false;
    };
    let is_excluded =
      excluded.contains(&key) || (!instance.time.is_date() && excluded_days.contains(&instance.time.date()));
    !is_excluded && !overridden.contains_key(&key)
  });
  for instance in instances {
    if let Some(occurrence) = span.occurrence_at(instance, is_recurring, viewer)
      && overlaps(&occurrence, from, to)
    {
      expanded.occurrences.push(occurrence);
    }
  }
  for (index, entry) in overrides.iter().enumerate() {
    let Some(recurrence_id) = &entry.maybe_recurrence_id else {
      continue;
    };
    let is_excluded = InstanceKey::of(recurrence_id, viewer).is_some_and(|key| excluded.contains(&key));
    if entry.is_cancelled() || is_excluded {
      continue;
    }
    let Some(own_span) = EntrySpan::of(entry, viewer) else {
      continue;
    };
    if let Some(mut occurrence) = own_span.single(viewer)
      && overlaps(&occurrence, from, to)
    {
      occurrence.maybe_recurrence_id = Some(recurrence_id.clone());
      occurrence.maybe_override = Some(index);
      expanded.occurrences.push(occurrence);
    }
  }
  expanded
    .occurrences
    .sort_by_key(|occurrence| (occurrence.starts_at, occurrence.ends_at));
  expanded
}

/// The series' starts (rule and `RDATE`s) that may overlap the range, sorted and without doubles.
fn series_instances(
  series: &CalendarEntry,
  span: &EntrySpan,
  from: Timestamp,
  to: Timestamp,
  viewer: &TimeZone,
  limits: &ExpansionLimits,
  is_truncated: &mut bool,
) -> Vec<RuleInstance> {
  let mut starts = RuleStarts::new(series.recurrence.maybe_rule.as_ref(), &span.start, viewer, limits);
  if let Ok(earliest) = from.checked_sub(span.length) {
    starts.skip_to(earliest);
  }
  let mut instances: Vec<RuleInstance> = starts.by_ref().take_while(|instance| instance.at < to).collect();
  *is_truncated |= starts.is_truncated();
  for extra in &series.recurrence.extra_dates {
    if let Some(at) = extra.to_timestamp(viewer)
      && at < to
    {
      let time = match (&span.start, extra) {
        // An RDATE date of a timed series keeps the series' time of day.
        (CalendarTime::Time(wall), CalendarTime::Date(date)) => CalendarTime::Time(WallTime::new(
          date.to_datetime(wall.local.time()),
          wall.zone.clone(),
        )),
        _ => extra.clone(),
      };
      if let Some(at) = time.to_timestamp(viewer) {
        instances.push(RuleInstance { time, at });
      }
    }
  }
  instances.sort_by_key(|instance| instance.at);
  instances.dedup_by_key(|instance| instance.at);
  instances
}

fn overlaps(occurrence: &Occurrence, from: Timestamp, to: Timestamp) -> bool {
  if occurrence.starts_at == occurrence.ends_at {
    return occurrence.starts_at >= from && occurrence.starts_at < to;
  }
  occurrence.ends_at > from && occurrence.starts_at < to
}

/// What identifies an occurrence: its date, or its instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum InstanceKey {
  Date(Date),
  Instant(Timestamp),
}

impl InstanceKey {
  fn of(time: &CalendarTime, viewer: &TimeZone) -> Option<Self> {
    match time {
      CalendarTime::Date(date) => Some(InstanceKey::Date(*date)),
      CalendarTime::Time(_) => time.to_timestamp(viewer).map(InstanceKey::Instant),
    }
  }
}

/// Where an entry starts and how long each occurrence lasts.
struct EntrySpan {
  start: CalendarTime,
  length: SignedDuration,
  /// Whole days for all-day events (their end is a date too).
  maybe_days: Option<i64>,
  /// The end's zone, so a flight's occurrences end in the zone it lands in.
  end_zone: Option<TimeZoneRef>,
}

impl EntrySpan {
  fn of(entry: &CalendarEntry, viewer: &TimeZone) -> Option<Self> {
    let start = entry.anchor()?;
    let end = match &entry.details {
      EntryDetails::Event(event) => event.timing.end(),
      EntryDetails::Task(task) => task.maybe_due.clone().unwrap_or_else(|| start.clone()),
    };
    if let (EntryDetails::Event(event), CalendarTime::Date(_), CalendarTime::Date(_)) =
      (&entry.details, &start, &end)
      && let EventTiming::AllDay {
        start: first,
        end: last,
      } = event.timing
    {
      let days = (naive_date(last) - naive_date(first)) / DAY_SECONDS;
      return Some(Self {
        length: SignedDuration::from_secs(days.max(0) * DAY_SECONDS),
        start,
        maybe_days: Some(days.max(1)),
        end_zone: None,
      });
    }
    let from = start.to_timestamp(viewer)?;
    let to = end.to_timestamp(viewer).unwrap_or(from);
    let end_zone = match &end {
      CalendarTime::Time(wall) => Some(wall.zone.clone()),
      CalendarTime::Date(_) => None,
    };
    Some(Self {
      start,
      length: to.duration_since(from).max(SignedDuration::ZERO),
      maybe_days: None,
      end_zone,
    })
  }

  /// The entry itself as its only occurrence.
  fn single(&self, viewer: &TimeZone) -> Option<Occurrence> {
    let at = self.start.to_timestamp(viewer)?;
    self.occurrence_at(
      RuleInstance {
        time: self.start.clone(),
        at,
      },
      false,
      viewer,
    )
  }

  fn occurrence_at(
    &self,
    instance: RuleInstance,
    is_recurring: bool,
    viewer: &TimeZone,
  ) -> Option<Occurrence> {
    let (end, ends_at) = match (self.maybe_days, &instance.time) {
      (Some(days), CalendarTime::Date(date)) => {
        let end = CalendarTime::Date(add_days(*date, days)?);
        let ends_at = end.to_timestamp(viewer)?;
        (end, ends_at)
      },
      _ => {
        let ends_at = instance.at.checked_add(self.length).ok()?;
        let end = match (&self.end_zone, &instance.time) {
          (Some(zone), CalendarTime::Time(_)) => CalendarTime::Time(WallTime::new(
            zone.time_zone(viewer).to_datetime(ends_at),
            zone.clone(),
          )),
          _ => instance.time.clone(),
        };
        (end, ends_at)
      },
    };
    Some(Occurrence {
      maybe_recurrence_id: is_recurring.then(|| instance.time.clone()),
      start: instance.time,
      end,
      starts_at: instance.at,
      ends_at,
      maybe_override: None,
    })
  }
}

#[cfg(test)]
mod tests {
  use jiff::civil::{DateTime, date};

  use super::*;
  use crate::calendar::entry::{EntryUid, EventStatus};
  use crate::calendar::time::{ZoneName, named};

  const HOUR: i64 = 3_600;

  mod daylight_saving {
    use super::*;

    #[test]
    fn every_monday_at_nine_stays_at_nine_in_spring() {
      let series = weekly_monday(date(2026, 3, 23).at(9, 0, 0, 0), "FREQ=WEEKLY;COUNT=3");
      let found = occurrences(&series, &[], date(2026, 3, 1), date(2026, 5, 1));
      assert_eq!(local_hours(&found), vec![9, 9, 9]);
      assert_eq!(
        found[1].starts_at.duration_since(found[0].starts_at),
        SignedDuration::from_secs(7 * 24 * HOUR - HOUR)
      );
    }

    #[test]
    fn every_monday_at_nine_stays_at_nine_in_autumn() {
      let series = weekly_monday(date(2026, 10, 19).at(9, 0, 0, 0), "FREQ=WEEKLY;COUNT=2");
      let found = occurrences(&series, &[], date(2026, 10, 1), date(2026, 11, 30));
      assert_eq!(local_hours(&found), vec![9, 9]);
      assert_eq!(
        found[1].starts_at.duration_since(found[0].starts_at),
        SignedDuration::from_secs(7 * 24 * HOUR + HOUR)
      );
    }

    #[test]
    fn a_time_the_clocks_skip_moves_an_hour_on() {
      let series = timed("FREQ=DAILY;COUNT=3", date(2026, 3, 28).at(2, 30, 0, 0), 30);
      let found = occurrences(&series, &[], date(2026, 3, 1), date(2026, 4, 1));
      let berlin = berlin();
      let local: Vec<(i8, i8, i8)> = found
        .iter()
        .map(|occurrence| {
          let time = berlin.to_datetime(occurrence.starts_at);
          (time.day(), time.hour(), time.minute())
        })
        .collect();
      assert_eq!(local, vec![(28, 2, 30), (29, 3, 30), (30, 2, 30)]);
    }

    #[test]
    fn a_far_range_skips_ahead_without_walking_the_series() {
      let series = timed("FREQ=DAILY", date(2026, 1, 1).at(9, 0, 0, 0), 60);
      let limits = ExpansionLimits {
        max_instances: 100,
        max_steps: 10_000,
      };
      let expanded = occurrences_between(
        &series,
        &[],
        day_start(date(2090, 6, 1)),
        day_start(date(2090, 6, 8)),
        &berlin(),
        &limits,
      );
      assert_eq!(expanded.occurrences.len(), 7);
      assert!(!expanded.is_truncated);
    }
  }

  mod all_day {
    use super::*;

    #[test]
    fn an_all_day_event_covers_its_date_wherever_the_viewer_is() {
      let series = CalendarEntry::event(uid(), "Holiday", EventTiming::all_day(date(2026, 12, 24), 1));
      for zone in ["Europe/Berlin", "America/New_York", "Pacific/Auckland"] {
        let viewer = named(zone).unwrap();
        let expanded = occurrences_between(
          &series,
          &[],
          viewer.to_timestamp(date(2026, 12, 1).at(0, 0, 0, 0)).unwrap(),
          viewer.to_timestamp(date(2027, 1, 1).at(0, 0, 0, 0)).unwrap(),
          &viewer,
          &ExpansionLimits::default(),
        );
        let occurrence = &expanded.occurrences[0];
        assert_eq!(
          viewer.to_datetime(occurrence.starts_at),
          date(2026, 12, 24).at(0, 0, 0, 0),
          "{zone}"
        );
        assert_eq!(
          viewer.to_datetime(occurrence.ends_at),
          date(2026, 12, 25).at(0, 0, 0, 0),
          "{zone}"
        );
        assert_eq!(occurrence.end, CalendarTime::Date(date(2026, 12, 25)));
      }
    }

    #[test]
    fn a_yearly_birthday_repeats_on_its_date() {
      let mut series = CalendarEntry::event(uid(), "Birthday", EventTiming::all_day(date(2024, 2, 29), 1));
      series.recurrence.maybe_rule = RecurrenceRule::parse("FREQ=YEARLY").ok();
      let found = occurrences(&series, &[], date(2024, 1, 1), date(2033, 1, 1));
      let dates: Vec<Date> = found.iter().map(|occurrence| occurrence.start.date()).collect();
      assert_eq!(
        dates,
        vec![date(2024, 2, 29), date(2028, 2, 29), date(2032, 2, 29)]
      );
    }
  }

  mod rules {
    use super::*;

    #[test]
    fn monthly_on_the_31st_skips_short_months() {
      let series = timed("FREQ=MONTHLY;COUNT=4", date(2026, 1, 31).at(10, 0, 0, 0), 60);
      let found = occurrences(&series, &[], date(2026, 1, 1), date(2027, 1, 1));
      let months: Vec<i8> = found
        .iter()
        .map(|occurrence| occurrence.start.date().month())
        .collect();
      assert_eq!(months, vec![1, 3, 5, 7]);
    }

    #[test]
    fn bysetpos_picks_the_last_work_day() {
      let series = timed(
        "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=3",
        date(2026, 1, 30).at(16, 0, 0, 0),
        60,
      );
      let found = occurrences(&series, &[], date(2026, 1, 1), date(2027, 1, 1));
      let dates: Vec<Date> = found.iter().map(|occurrence| occurrence.start.date()).collect();
      assert_eq!(
        dates,
        vec![date(2026, 1, 30), date(2026, 2, 27), date(2026, 3, 31)]
      );
    }

    #[test]
    fn exdate_and_rdate_change_the_set() {
      let mut series = timed("FREQ=DAILY;COUNT=4", date(2026, 11, 2).at(9, 0, 0, 0), 60);
      series.recurrence.excluded_dates = vec![berlin_time(date(2026, 11, 3).at(9, 0, 0, 0))];
      series.recurrence.extra_dates = vec![berlin_time(date(2026, 11, 10).at(14, 0, 0, 0))];
      let found = occurrences(&series, &[], date(2026, 11, 1), date(2026, 12, 1));
      let days: Vec<i8> = found
        .iter()
        .map(|occurrence| occurrence.start.date().day())
        .collect();
      assert_eq!(days, vec![2, 4, 5, 10]);
    }

    #[test]
    fn until_is_inclusive() {
      let series = timed(
        "FREQ=DAILY;UNTIL=20261104T080000Z",
        date(2026, 11, 2).at(9, 0, 0, 0),
        60,
      );
      let found = occurrences(&series, &[], date(2026, 11, 1), date(2026, 12, 1));
      assert_eq!(found.len(), 3);
    }

    #[test]
    fn the_cap_ends_a_huge_expansion_and_says_so() {
      let series = timed("FREQ=MINUTELY;COUNT=1000000", date(2026, 1, 1).at(0, 0, 0, 0), 1);
      let expanded = occurrences_between(
        &series,
        &[],
        day_start(date(2026, 1, 1)),
        day_start(date(2028, 1, 1)),
        &berlin(),
        &ExpansionLimits::default(),
      );
      assert!(expanded.is_truncated);
      assert!(expanded.occurrences.len() <= DEFAULT_MAX_INSTANCES);
    }
  }

  mod overrides {
    use super::*;

    #[test]
    fn a_moved_occurrence_replaces_its_original() {
      let series = timed("FREQ=DAILY;COUNT=3", date(2026, 11, 2).at(9, 0, 0, 0), 60);
      let mut moved = timed("", date(2026, 11, 3).at(15, 0, 0, 0), 30);
      moved.recurrence = Default::default();
      moved.maybe_recurrence_id = Some(berlin_time(date(2026, 11, 3).at(9, 0, 0, 0)));
      let found = occurrences(&series, &[moved], date(2026, 11, 1), date(2026, 12, 1));
      let hours: Vec<(i8, i8)> = found
        .iter()
        .map(|occurrence| {
          (
            occurrence.start.date().day(),
            berlin().to_datetime(occurrence.starts_at).hour(),
          )
        })
        .collect();
      assert_eq!(hours, vec![(2, 9), (3, 15), (4, 9)]);
      assert_eq!(found[1].maybe_override, Some(0));
      assert_eq!(
        found[1].maybe_recurrence_id,
        Some(berlin_time(date(2026, 11, 3).at(9, 0, 0, 0)))
      );
    }

    #[test]
    fn a_cancelled_occurrence_is_left_out() {
      let series = timed("FREQ=DAILY;COUNT=3", date(2026, 11, 2).at(9, 0, 0, 0), 60);
      let mut cancelled = timed("", date(2026, 11, 3).at(9, 0, 0, 0), 60);
      cancelled.maybe_recurrence_id = Some(berlin_time(date(2026, 11, 3).at(9, 0, 0, 0)));
      if let EntryDetails::Event(event) = &mut cancelled.details {
        event.status = EventStatus::Cancelled;
      }
      let found = occurrences(&series, &[cancelled], date(2026, 11, 1), date(2026, 12, 1));
      assert_eq!(found.len(), 2);
    }

    #[test]
    fn an_occurrence_moved_into_the_range_is_found() {
      let series = timed("FREQ=WEEKLY;COUNT=3", date(2026, 11, 2).at(9, 0, 0, 0), 60);
      let mut moved = timed("", date(2026, 12, 20).at(9, 0, 0, 0), 60);
      moved.maybe_recurrence_id = Some(berlin_time(date(2026, 11, 9).at(9, 0, 0, 0)));
      let found = occurrences(&series, &[moved], date(2026, 12, 1), date(2027, 1, 1));
      assert_eq!(found.len(), 1);
      assert_eq!(found[0].start.date(), date(2026, 12, 20));
    }
  }

  mod tasks {
    use super::*;

    #[test]
    fn a_repeating_task_occurs_at_its_due_time() {
      let mut task = CalendarEntry::task(uid(), "Report");
      if let EntryDetails::Task(details) = &mut task.details {
        details.maybe_due = Some(berlin_time(date(2026, 11, 2).at(12, 0, 0, 0)));
      }
      task.recurrence.maybe_rule = RecurrenceRule::parse("FREQ=WEEKLY;COUNT=2").ok();
      let found = occurrences(&task, &[], date(2026, 11, 1), date(2026, 12, 1));
      assert_eq!(found.len(), 2);
      assert_eq!(found[0].starts_at, found[0].ends_at);
    }

    #[test]
    fn a_task_without_dates_has_no_occurrence() {
      let task = CalendarEntry::task(uid(), "Someday");
      assert!(occurrences(&task, &[], date(2026, 11, 1), date(2026, 12, 1)).is_empty());
    }
  }

  fn occurrences(
    series: &CalendarEntry,
    overrides: &[CalendarEntry],
    from: Date,
    to: Date,
  ) -> Vec<Occurrence> {
    occurrences_between(
      series,
      overrides,
      day_start(from),
      day_start(to),
      &berlin(),
      &ExpansionLimits::default(),
    )
    .occurrences
  }

  fn timed(rule: &str, start: DateTime, minutes: i64) -> CalendarEntry {
    let end = start.checked_add(SignedDuration::from_mins(minutes)).unwrap();
    let mut entry = CalendarEntry::event(
      uid(),
      "Event",
      EventTiming::Timed {
        start: berlin_wall(start),
        end: berlin_wall(end),
      },
    );
    entry.recurrence.maybe_rule = RecurrenceRule::parse(rule).ok();
    entry
  }

  fn weekly_monday(start: DateTime, rule: &str) -> CalendarEntry {
    timed(rule, start, 60)
  }

  fn local_hours(found: &[Occurrence]) -> Vec<i8> {
    found
      .iter()
      .map(|occurrence| berlin().to_datetime(occurrence.starts_at).hour())
      .collect()
  }

  fn berlin() -> TimeZone {
    named("Europe/Berlin").unwrap()
  }

  fn berlin_wall(local: DateTime) -> WallTime {
    WallTime::new(
      local,
      TimeZoneRef::Named(ZoneName::iana("Europe/Berlin").unwrap()),
    )
  }

  fn berlin_time(local: DateTime) -> CalendarTime {
    CalendarTime::Time(berlin_wall(local))
  }

  fn day_start(day: Date) -> Timestamp {
    berlin().to_timestamp(day.at(0, 0, 0, 0)).unwrap()
  }

  fn uid() -> EntryUid {
    EntryUid::new("u").unwrap()
  }
}
