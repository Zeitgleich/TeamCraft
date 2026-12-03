//! "This and following" (docs/calendar.md §10.2): a series split at one of its occurrences into the
//! part before it, which ends just before, and a new series from it on, which the edit then
//! changes. Deleting "this and following" keeps only the part before.
//!
//! - **The end of the part before.** A rule with `COUNT` keeps as many instances as fell before the
//!   occurrence; the new series gets the rest. Any other rule ends with `UNTIL` one second before
//!   the occurrence (UTC for timed series, so a daylight-saving change in between can't move it; the
//!   day before for all-day series).
//! - **Exceptions and extra dates** (`EXDATE`, `RDATE`) go with the part they fall in.
//! - **Overrides** of occurrences from the split on belong to the new series: [`moved_override`]
//!   re-keys one, shifted by the move the edit made to the series' start.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

use super::entry::{CalendarEntry, EntryDetails, EntryUid, EventTiming};
use super::expand::{ExpansionLimits, RuleStarts, occurrences_between};
use super::rrule::RuleEnd;
use super::time::{CalendarTime, WallTime};

/// A series split at one occurrence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesSplit {
  /// The series up to the occurrence, which it no longer has.
  pub before: CalendarEntry,
  /// The new series from the occurrence on, with the original's fields: what the edit is applied
  /// to. Its first occurrence is the one split at.
  pub after: CalendarEntry,
}

/// Splits `series` at its occurrence whose `RECURRENCE-ID` is `at`; the new series gets `new_uid`.
/// `None` when `at` is the series' first occurrence (the whole series is meant), isn't one of its
/// occurrences, or the series doesn't repeat by a rule.
pub fn split_series(
  series: &CalendarEntry,
  at: &CalendarTime,
  new_uid: EntryUid,
  viewer: &TimeZone,
) -> Option<SeriesSplit> {
  let rule = series.recurrence.maybe_rule.as_ref()?;
  let first = series.anchor()?;
  let at_instant = at.to_timestamp(viewer)?;
  if at_instant <= first.to_timestamp(viewer)? {
    return None;
  }
  let occurrence = occurrence_at(series, at, at_instant, viewer)?;
  let instances_before = RuleStarts::new(Some(rule), &first, viewer, &ExpansionLimits::default())
    .take_while(|instance| instance.at < at_instant)
    .count();
  let instances_before = u32::try_from(instances_before).ok()?;
  let is_before = |time: &CalendarTime| {
    time
      .to_timestamp(viewer)
      .is_some_and(|instant| instant < at_instant)
  };

  let mut before = series.clone();
  let mut before_rule = rule.clone();
  before_rule.end = match &rule.end {
    RuleEnd::Count(_) => RuleEnd::Count(instances_before.max(1)),
    _ => RuleEnd::Until(until_before(at, at_instant)?),
  };
  before.recurrence.maybe_rule = Some(before_rule);
  before.recurrence.excluded_dates.retain(|time| is_before(time));
  before.recurrence.extra_dates.retain(|time| is_before(time));
  before.sequence = before.sequence.saturating_add(1);

  let mut after = series.clone();
  after.uid = new_uid;
  after.sequence = 0;
  after.maybe_recurrence_id = None;
  let mut after_rule = rule.clone();
  if let RuleEnd::Count(count) = &rule.end {
    after_rule.end = RuleEnd::Count((*count).saturating_sub(instances_before).max(1));
  }
  after.recurrence.maybe_rule = Some(after_rule);
  after.recurrence.excluded_dates.retain(|time| !is_before(time));
  after.recurrence.extra_dates.retain(|time| !is_before(time));
  move_to(&mut after, &occurrence.start, &occurrence.end);
  Some(SeriesSplit { before, after })
}

/// The series up to its occurrence `at`, for deleting "this and following"; `None` as for
/// [`split_series`] (then the whole series goes).
pub fn truncate_series(
  series: &CalendarEntry,
  at: &CalendarTime,
  viewer: &TimeZone,
) -> Option<CalendarEntry> {
  let placeholder = series.uid.clone();
  split_series(series, at, placeholder, viewer).map(|split| split.before)
}

/// Whether an override (by its `RECURRENCE-ID`) falls from the split on: it belongs to the new
/// series.
pub fn is_from(override_entry: &CalendarEntry, at: &CalendarTime, viewer: &TimeZone) -> bool {
  let (Some(recurrence_id), Some(at_instant)) =
    (&override_entry.maybe_recurrence_id, at.to_timestamp(viewer))
  else {
    return false;
  };
  recurrence_id
    .to_timestamp(viewer)
    .is_some_and(|instant| instant >= at_instant)
}

/// An override of the original series re-keyed for the new one: its `RECURRENCE-ID` shifted by
/// `shift` (how far the edit moved the new series' first occurrence), its UID the new series'.
pub fn moved_override(
  override_entry: &CalendarEntry,
  new_uid: &EntryUid,
  shift: SignedDuration,
) -> Option<CalendarEntry> {
  let mut moved = override_entry.clone();
  moved.uid = new_uid.clone();
  moved.maybe_recurrence_id = Some(shifted(override_entry.maybe_recurrence_id.as_ref()?, shift)?);
  Some(moved)
}

/// How far the edit moved a series' first occurrence: from `before` (the occurrence split at) to
/// `after`'s start, in local time (so it is a whole number of days for all-day series).
pub fn start_shift(at: &CalendarTime, after: &CalendarEntry) -> Option<SignedDuration> {
  let start = after.anchor()?;
  Some(match (at, &start) {
    (CalendarTime::Date(from), CalendarTime::Date(to)) => {
      SignedDuration::from_hours(24 * i64::from((*to - *from).get_days()))
    },
    (CalendarTime::Time(from), CalendarTime::Time(to)) => from.local.duration_until(to.local),
    _ => return None,
  })
}

/// The series as it stands at its occurrence named `key` (an override's key, [`recurrence_key`]):
/// its fields with that occurrence's start and end, its repetition kept. What the editor shows for
/// an occurrence that has no override yet.
///
/// [`recurrence_key`]: super::view::recurrence_key
pub fn entry_at_occurrence(series: &CalendarEntry, key: &str, viewer: &TimeZone) -> Option<CalendarEntry> {
  let instant = super::view::recurrence_key_instant(key, viewer)?;
  let margin = SignedDuration::from_hours(48);
  let occurrence = occurrences_between(
    series,
    &[],
    instant.checked_sub(margin).ok()?,
    instant.checked_add(margin).ok()?,
    viewer,
    &ExpansionLimits::default(),
  )
  .occurrences
  .into_iter()
  .find(|occurrence| {
    occurrence
      .maybe_recurrence_id
      .as_ref()
      .and_then(super::view::recurrence_key)
      .as_deref()
      == Some(key)
  })?;
  let mut entry = series.clone();
  move_to(&mut entry, &occurrence.start, &occurrence.end);
  Some(entry)
}

fn occurrence_at(
  series: &CalendarEntry,
  at: &CalendarTime,
  at_instant: Timestamp,
  viewer: &TimeZone,
) -> Option<super::expand::Occurrence> {
  let margin = SignedDuration::from_hours(48);
  occurrences_between(
    series,
    &[],
    at_instant.checked_sub(margin).ok()?,
    at_instant.checked_add(margin).ok()?,
    viewer,
    &ExpansionLimits::default(),
  )
  .occurrences
  .into_iter()
  .find(|occurrence| occurrence.maybe_recurrence_id.as_ref() == Some(at))
}

/// `UNTIL` for the part before `at`: one second before it in UTC, or the day before for dates.
fn until_before(at: &CalendarTime, at_instant: Timestamp) -> Option<CalendarTime> {
  Some(match at {
    CalendarTime::Date(date) => CalendarTime::Date(date.yesterday().ok()?),
    CalendarTime::Time(_) => CalendarTime::Time(WallTime::utc(
      at_instant.checked_sub(SignedDuration::from_secs(1)).ok()?,
    )),
  })
}

/// Sets an entry's timing to start at `start` and end at `end` (tasks: their due time).
fn move_to(entry: &mut CalendarEntry, start: &CalendarTime, end: &CalendarTime) {
  match &mut entry.details {
    EntryDetails::Event(event) => {
      event.timing = match (start, end) {
        (CalendarTime::Date(start), CalendarTime::Date(end)) => EventTiming::AllDay {
          start: *start,
          end: *end,
        },
        (CalendarTime::Time(start), CalendarTime::Time(end)) => EventTiming::Timed {
          start: start.clone(),
          end: end.clone(),
        },
        _ => return,
      };
    },
    EntryDetails::Task(task) => {
      if task.maybe_start.is_some() {
        task.maybe_start = Some(start.clone());
      }
      if task.maybe_due.is_some() {
        task.maybe_due = Some(end.clone());
      }
    },
  }
}

fn shifted(time: &CalendarTime, shift: SignedDuration) -> Option<CalendarTime> {
  Some(match time {
    CalendarTime::Date(date) => CalendarTime::Date(date.checked_add(shift).ok()?),
    CalendarTime::Time(wall) => CalendarTime::Time(WallTime::new(
      wall.local.checked_add(shift).ok()?,
      wall.zone.clone(),
    )),
  })
}

#[cfg(test)]
mod tests;
