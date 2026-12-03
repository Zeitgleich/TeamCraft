use jiff::civil::date;

use super::*;
use crate::calendar::entry::EntryUid;
use crate::calendar::rrule::RecurrenceRule;
use crate::calendar::time::{TimeZoneRef, ZoneName};

#[test]
fn a_count_rule_is_shared_out_between_the_two_parts() {
  // Weekly on Mondays 09:00 in Berlin, six times from 1 March 2027.
  let series = weekly("FREQ=WEEKLY;COUNT=6");
  let at = berlin(date(2027, 3, 22).at(9, 0, 0, 0));
  let split = split_series(&series, &at, uid("b"), &TimeZone::UTC).unwrap();
  assert_eq!(rule_text(&split.before), "FREQ=WEEKLY;COUNT=3");
  assert_eq!(rule_text(&split.after), "FREQ=WEEKLY;COUNT=3");
  assert_eq!(starts(&split.before).len(), 3);
  assert_eq!(
    starts(&split.after),
    vec![
      "2027-03-22T09:00:00",
      "2027-03-29T09:00:00",
      "2027-04-05T09:00:00",
    ]
  );
}

/// The clocks go forward on 28 March 2027: the part before ends in UTC just before the occurrence,
/// and the new part keeps 09:00 local time.
#[test]
fn a_split_across_daylight_saving_keeps_local_times() {
  let series = weekly("FREQ=WEEKLY");
  let at = berlin(date(2027, 3, 29).at(9, 0, 0, 0));
  let split = split_series(&series, &at, uid("b"), &TimeZone::UTC).unwrap();
  // 09:00 CEST is 07:00 UTC.
  assert_eq!(rule_text(&split.before), "FREQ=WEEKLY;UNTIL=20270329T065959Z");
  let before = starts(&split.before);
  assert_eq!(before.last().unwrap(), "2027-03-22T09:00:00");
  assert_eq!(
    &starts(&split.after)[..2],
    ["2027-03-29T09:00:00".to_owned(), "2027-04-05T09:00:00".to_owned()]
  );
}

#[test]
fn exceptions_go_with_their_part_and_the_first_occurrence_means_the_whole_series() {
  let mut series = weekly("FREQ=WEEKLY;COUNT=6");
  series.recurrence.excluded_dates = vec![
    berlin(date(2027, 3, 8).at(9, 0, 0, 0)),
    berlin(date(2027, 3, 29).at(9, 0, 0, 0)),
  ];
  let at = berlin(date(2027, 3, 22).at(9, 0, 0, 0));
  let split = split_series(&series, &at, uid("b"), &TimeZone::UTC).unwrap();
  assert_eq!(split.before.recurrence.excluded_dates.len(), 1);
  assert_eq!(split.after.recurrence.excluded_dates.len(), 1);
  // COUNT counts excluded instances too (RFC 5545): two weeks before stay counted.
  assert_eq!(rule_text(&split.before), "FREQ=WEEKLY;COUNT=3");
  assert!(
    split_series(
      &series,
      &berlin(date(2027, 3, 1).at(9, 0, 0, 0)),
      uid("b"),
      &TimeZone::UTC
    )
    .is_none()
  );
  assert!(
    split_series(
      &series,
      &berlin(date(2027, 3, 23).at(9, 0, 0, 0)),
      uid("b"),
      &TimeZone::UTC
    )
    .is_none(),
    "not an occurrence"
  );
  let truncated = truncate_series(&series, &at, &TimeZone::UTC).unwrap();
  assert_eq!(truncated.uid, series.uid);
  assert_eq!(starts(&truncated).len(), 2, "three instances, one excluded");
}

#[test]
fn overrides_from_the_split_on_move_with_the_new_series() {
  let series = weekly("FREQ=WEEKLY");
  let at = berlin(date(2027, 3, 22).at(9, 0, 0, 0));
  let mut later = series.clone();
  later.recurrence = Default::default();
  later.maybe_recurrence_id = Some(berlin(date(2027, 4, 5).at(9, 0, 0, 0)));
  let mut earlier = later.clone();
  earlier.maybe_recurrence_id = Some(berlin(date(2027, 3, 8).at(9, 0, 0, 0)));
  assert!(is_from(&later, &at, &TimeZone::UTC));
  assert!(!is_from(&earlier, &at, &TimeZone::UTC));
  // The edit moved the new series an hour later.
  let mut after = split_series(&series, &at, uid("b"), &TimeZone::UTC)
    .unwrap()
    .after;
  if let EntryDetails::Event(event) = &mut after.details {
    event.timing = EventTiming::Timed {
      start: WallTime::new(date(2027, 3, 22).at(10, 0, 0, 0), berlin_zone()),
      end: WallTime::new(date(2027, 3, 22).at(11, 0, 0, 0), berlin_zone()),
    };
  }
  let shift = start_shift(&at, &after).unwrap();
  assert_eq!(shift, SignedDuration::from_hours(1));
  let moved = moved_override(&later, &uid("b"), shift).unwrap();
  assert_eq!(moved.uid, uid("b"));
  assert_eq!(
    moved.maybe_recurrence_id,
    Some(berlin(date(2027, 4, 5).at(10, 0, 0, 0)))
  );
}

fn weekly(rule: &str) -> CalendarEntry {
  let mut entry = CalendarEntry::event(
    uid("a"),
    "Standup",
    EventTiming::Timed {
      start: WallTime::new(date(2027, 3, 1).at(9, 0, 0, 0), berlin_zone()),
      end: WallTime::new(date(2027, 3, 1).at(9, 30, 0, 0), berlin_zone()),
    },
  );
  entry.recurrence.maybe_rule = Some(RecurrenceRule::parse(rule).unwrap());
  entry
}

fn berlin_zone() -> TimeZoneRef {
  TimeZoneRef::Named(ZoneName::from_tzid("Europe/Berlin"))
}

fn berlin(local: jiff::civil::DateTime) -> CalendarTime {
  CalendarTime::Time(WallTime::new(local, berlin_zone()))
}

fn uid(text: &str) -> EntryUid {
  EntryUid::new(text).unwrap()
}

fn rule_text(entry: &CalendarEntry) -> String {
  entry.recurrence.maybe_rule.as_ref().unwrap().to_ical()
}

/// The local starts of an entry's occurrences in 2027.
fn starts(entry: &CalendarEntry) -> Vec<String> {
  occurrences_between(
    entry,
    &[],
    "2027-01-01T00:00:00Z".parse().unwrap(),
    "2028-01-01T00:00:00Z".parse().unwrap(),
    &TimeZone::UTC,
    &ExpansionLimits::default(),
  )
  .occurrences
  .into_iter()
  .take(60)
  .filter_map(|occurrence| match occurrence.start {
    CalendarTime::Time(wall) => Some(wall.local.to_string()),
    CalendarTime::Date(day) => Some(day.to_string()),
  })
  .collect()
}
