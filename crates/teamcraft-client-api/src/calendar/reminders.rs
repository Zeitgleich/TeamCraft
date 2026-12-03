//! Reminder planning (docs/calendar.md §8): the next reminders across all calendars, for the shells
//! to hand to the OS (Android `AlarmManager`, iOS `UNUserNotificationCenter` with its 64 pending,
//! the desktop's one timer). The device builds the text from the decrypted entry; the server never
//! learns when a reminder fires.
//!
//! Only reminders of one channel are planned ([`ReminderQuery::channel`]): app reminders for the
//! OS, e-mail reminders for the core to register with the server (docs/calendar.md §8.2).
//!
//! Left out: meetings whose server push already reminds (the device stays quiet for them), entries
//! of calendars with reminders turned off, cancelled entries and occurrences, done tasks and tasks
//! already overdue (an overdue task is shown, not pushed again).

use jiff::civil::Time;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use teamcraft_proto::{CalendarId, ReminderChannel};

use super::entry::{CalendarEntry, EntryDetails, EntryUid, ReminderTrigger};
use super::expand::{ExpansionLimits, Occurrence, occurrences_between};
use super::time::{CalendarTime, add_days, resolve};

/// How far ahead reminders are planned by default.
pub const DEFAULT_REMINDER_HORIZON: SignedDuration = SignedDuration::from_hours(14 * 24);
/// Reminders handed to the OS at once by default (iOS allows 64 pending; the app keeps room).
pub const DEFAULT_MAX_REMINDERS: usize = 50;

/// An entry whose reminders to plan.
#[derive(Debug, Clone, Copy)]
pub struct ReminderSource<'a> {
  pub calendar_id: CalendarId,
  pub series: &'a CalendarEntry,
  pub overrides: &'a [CalendarEntry],
  /// The entry is a meeting whose reminder the server pushes (docs/meetings.md): no own reminder.
  pub has_server_push: bool,
  /// The user's per-calendar switch (team calendars can be muted, docs/calendar.md §4.2).
  pub are_reminders_on: bool,
}

/// What to plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderQuery {
  /// The device clock, passed in.
  pub now: Timestamp,
  /// Also return reminders that fired since then (the desktop after sleep shows missed ones once).
  pub maybe_missed_since: Option<Timestamp>,
  pub horizon: SignedDuration,
  pub max_reminders: usize,
  pub limits: ExpansionLimits,
  /// Which reminders: app reminders by default.
  pub channel: ReminderChannel,
}

/// One reminder to schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedReminder {
  pub fire_at: Timestamp,
  /// Before `now`: missed while the app wasn't running.
  pub is_missed: bool,
  pub calendar_id: CalendarId,
  pub uid: EntryUid,
  /// The occurrence it is for; `None` for an entry that doesn't repeat.
  pub maybe_recurrence_id: Option<CalendarTime>,
  pub occurrence_starts_at: Timestamp,
  /// Index into the reminders of the entry (the override's, when one replaces the occurrence).
  pub reminder_index: usize,
}

impl ReminderQuery {
  /// The defaults from `now`.
  pub fn new(now: Timestamp) -> Self {
    Self {
      now,
      maybe_missed_since: None,
      horizon: DEFAULT_REMINDER_HORIZON,
      max_reminders: DEFAULT_MAX_REMINDERS,
      limits: ExpansionLimits::default(),
      channel: ReminderChannel::App,
    }
  }
}

/// The next reminders, soonest first, at most `query.max_reminders`. Times of floating and all-day
/// entries are read in `viewer`.
pub fn plan_reminders(
  sources: &[ReminderSource<'_>],
  query: &ReminderQuery,
  viewer: &TimeZone,
) -> Vec<PlannedReminder> {
  let window_start = query
    .maybe_missed_since
    .map_or(query.now, |since| since.min(query.now));
  let Ok(window_end) = query.now.checked_add(query.horizon) else {
    return Vec::new();
  };
  let mut planned: Vec<PlannedReminder> = sources
    .iter()
    .filter(|source| source.are_reminders_on && !source.has_server_push && !source.series.is_cancelled())
    .flat_map(|source| source_reminders(source, query, viewer, window_start, window_end))
    .collect();
  planned.sort_by(|left, right| {
    (
      left.fire_at,
      left.calendar_id,
      &left.uid,
      left.occurrence_starts_at,
      left.reminder_index,
    )
      .cmp(&(
        right.fire_at,
        right.calendar_id,
        &right.uid,
        right.occurrence_starts_at,
        right.reminder_index,
      ))
  });
  planned.dedup_by(|later, earlier| {
    later.fire_at == earlier.fire_at
      && later.uid == earlier.uid
      && later.calendar_id == earlier.calendar_id
      && later.occurrence_starts_at == earlier.occurrence_starts_at
  });
  planned.truncate(query.max_reminders);
  planned
}

/// The reminders of one entry that fire inside `window_start..=window_end`.
fn source_reminders(
  source: &ReminderSource<'_>,
  query: &ReminderQuery,
  viewer: &TimeZone,
  window_start: Timestamp,
  window_end: Timestamp,
) -> Vec<PlannedReminder> {
  // Occurrences whose reminders can fire in the window: a reminder after its start or end reaches
  // back, one before reaches ahead.
  let entries = std::iter::once(source.series).chain(source.overrides.iter());
  let (mut latest_after, mut earliest_before) = (SignedDuration::ZERO, SignedDuration::ZERO);
  for reminder in entries
    .flat_map(|entry| entry.reminders.iter())
    .filter(|reminder| reminder.channel == query.channel)
  {
    if let ReminderTrigger::RelativeToStart(offset) | ReminderTrigger::RelativeToEnd(offset) =
      reminder.trigger
    {
      latest_after = latest_after.max(offset);
      earliest_before = earliest_before.min(offset);
    }
  }
  let (Ok(from), Ok(to)) = (
    window_start.checked_sub(latest_after),
    window_end.checked_sub(earliest_before),
  ) else {
    return Vec::new();
  };
  let expanded = occurrences_between(source.series, source.overrides, from, to, viewer, &query.limits);
  let mut planned = Vec::new();
  for occurrence in &expanded.occurrences {
    let entry = occurrence
      .maybe_override
      .and_then(|index| source.overrides.get(index))
      .unwrap_or(source.series);
    if is_quiet(entry, occurrence, query.now) {
      continue;
    }
    for (reminder_index, reminder) in entry.reminders.iter().enumerate() {
      if reminder.channel != query.channel {
        continue;
      }
      let maybe_fire_at = match reminder.trigger {
        ReminderTrigger::RelativeToStart(offset) => match &occurrence.start {
          // A whole day's reminder is a time of day ("the day before at 17:00"), also across a
          // daylight-saving change.
          CalendarTime::Date(day) => day_reminder_at(*day, offset, viewer),
          CalendarTime::Time(_) => occurrence.starts_at.checked_add(offset).ok(),
        },
        ReminderTrigger::RelativeToEnd(offset) => occurrence.ends_at.checked_add(offset).ok(),
        // An absolute trigger fires once, for the occurrence it falls before.
        ReminderTrigger::At(at) => {
          Some(at).filter(|at| is_first_after(&expanded.occurrences, occurrence, *at))
        },
      };
      let Some(fire_at) = maybe_fire_at else {
        continue;
      };
      if fire_at < window_start || fire_at > window_end {
        continue;
      }
      planned.push(PlannedReminder {
        fire_at,
        is_missed: fire_at < query.now,
        calendar_id: source.calendar_id,
        uid: entry.uid.clone(),
        maybe_recurrence_id: occurrence.maybe_recurrence_id.clone(),
        occurrence_starts_at: occurrence.starts_at,
        reminder_index,
      });
    }
  }
  planned
}

/// The instant of a reminder `offset` from the start of `day` (midnight), read as days and a
/// wall-clock time in `viewer`.
fn day_reminder_at(day: jiff::civil::Date, offset: SignedDuration, viewer: &TimeZone) -> Option<Timestamp> {
  let minutes = offset.as_mins();
  let reminder_day = add_days(day, minutes.div_euclid(24 * 60))?;
  let minute_of_day = minutes.rem_euclid(24 * 60);
  let time = Time::new(
    i8::try_from(minute_of_day / 60).ok()?,
    i8::try_from(minute_of_day % 60).ok()?,
    0,
    0,
  )
  .ok()?;
  resolve(reminder_day.to_datetime(time), viewer)
}

/// Done and overdue tasks get no reminder.
fn is_quiet(entry: &CalendarEntry, occurrence: &Occurrence, now: Timestamp) -> bool {
  match &entry.details {
    EntryDetails::Event(_) => entry.is_cancelled(),
    EntryDetails::Task(task) => task.progress.is_done() || occurrence.ends_at < now,
  }
}

/// Whether `occurrence` is the first one starting at or after `at` (or the last, when none does).
fn is_first_after(occurrences: &[Occurrence], occurrence: &Occurrence, at: Timestamp) -> bool {
  let maybe_first = occurrences
    .iter()
    .find(|candidate| candidate.starts_at >= at)
    .or_else(|| occurrences.last());
  maybe_first.is_some_and(|first| first.starts_at == occurrence.starts_at)
}

#[cfg(test)]
mod tests {
  use jiff::civil::{DateTime, date};

  use super::*;
  use crate::calendar::entry::{EventTiming, Reminder, TaskProgress};
  use crate::calendar::rrule::RecurrenceRule;
  use crate::calendar::time::{TimeZoneRef, WallTime};

  #[test]
  fn reminders_come_soonest_first_across_calendars() {
    let later = event("later", date(2026, 12, 3).at(15, 0, 0, 0), 10);
    let sooner = event("sooner", date(2026, 12, 3).at(11, 0, 0, 0), 30);
    let sources = [source(1, &later, &[]), source(2, &sooner, &[])];
    let planned = plan_reminders(
      &sources,
      &ReminderQuery::new(at(date(2026, 12, 3).at(9, 0, 0, 0))),
      &TimeZone::UTC,
    );
    let uids: Vec<&str> = planned.iter().map(|reminder| reminder.uid.as_str()).collect();
    assert_eq!(uids, vec!["sooner", "later"]);
    assert_eq!(planned[0].fire_at, at(date(2026, 12, 3).at(10, 30, 0, 0)));
  }

  #[test]
  fn a_series_reminds_for_each_occurrence_up_to_the_limit() {
    let mut daily = event("daily", date(2026, 12, 3).at(9, 0, 0, 0), 10);
    daily.recurrence.maybe_rule = RecurrenceRule::parse("FREQ=DAILY").ok();
    let mut query = ReminderQuery::new(at(date(2026, 12, 3).at(0, 0, 0, 0)));
    query.max_reminders = 5;
    let planned = plan_reminders(&[source(1, &daily, &[])], &query, &TimeZone::UTC);
    assert_eq!(planned.len(), 5);
    assert_eq!(planned[4].fire_at, at(date(2026, 12, 7).at(8, 50, 0, 0)));
    assert!(
      planned
        .iter()
        .all(|reminder| reminder.maybe_recurrence_id.is_some())
    );
  }

  #[test]
  fn past_reminders_are_left_out_unless_missed_ones_are_asked_for() {
    let soon = event("soon", date(2026, 12, 3).at(9, 5, 0, 0), 10);
    let now = at(date(2026, 12, 3).at(9, 0, 0, 0));
    assert!(plan_reminders(&[source(1, &soon, &[])], &ReminderQuery::new(now), &TimeZone::UTC).is_empty());
    let mut query = ReminderQuery::new(now);
    query.maybe_missed_since = Some(at(date(2026, 12, 3).at(8, 0, 0, 0)));
    let planned = plan_reminders(&[source(1, &soon, &[])], &query, &TimeZone::UTC);
    assert_eq!(planned.len(), 1);
    assert!(planned[0].is_missed);
  }

  #[test]
  fn meetings_with_a_server_push_and_muted_calendars_stay_quiet() {
    let meeting = event("meeting", date(2026, 12, 3).at(11, 0, 0, 0), 10);
    let mut pushed = source(1, &meeting, &[]);
    pushed.has_server_push = true;
    let mut muted = source(2, &meeting, &[]);
    muted.are_reminders_on = false;
    let query = ReminderQuery::new(at(date(2026, 12, 3).at(9, 0, 0, 0)));
    assert!(plan_reminders(&[pushed, muted], &query, &TimeZone::UTC).is_empty());
  }

  #[test]
  fn done_and_overdue_tasks_are_not_reminded() {
    let now = at(date(2026, 12, 3).at(9, 0, 0, 0));
    let due_later = task(
      "open",
      date(2026, 12, 3).at(12, 0, 0, 0),
      TaskProgress::NeedsAction,
    );
    let done = task(
      "done",
      date(2026, 12, 3).at(12, 0, 0, 0),
      TaskProgress::Completed { maybe_at: None },
    );
    let mut overdue = task(
      "overdue",
      date(2026, 12, 2).at(12, 0, 0, 0),
      TaskProgress::NeedsAction,
    );
    // A reminder after the due time would still be in the window; an overdue task isn't pushed.
    overdue.reminders = vec![Reminder::new(
      ReminderChannel::App,
      ReminderTrigger::RelativeToStart(SignedDuration::from_hours(22)),
    )];
    let sources = [
      source(1, &due_later, &[]),
      source(1, &done, &[]),
      source(1, &overdue, &[]),
    ];
    let planned = plan_reminders(&sources, &ReminderQuery::new(now), &TimeZone::UTC);
    let uids: Vec<&str> = planned.iter().map(|reminder| reminder.uid.as_str()).collect();
    assert_eq!(uids, vec!["open"]);
  }

  #[test]
  fn an_override_reminds_with_its_own_reminders() {
    let mut series = event("s", date(2026, 12, 3).at(9, 0, 0, 0), 10);
    series.recurrence.maybe_rule = RecurrenceRule::parse("FREQ=DAILY;COUNT=2").ok();
    let mut moved = event("s", date(2026, 12, 4).at(14, 0, 0, 0), 60);
    moved.maybe_recurrence_id = Some(CalendarTime::Time(WallTime::new(
      date(2026, 12, 4).at(9, 0, 0, 0),
      TimeZoneRef::Utc,
    )));
    let overrides = [moved];
    let planned = plan_reminders(
      &[source(1, &series, &overrides)],
      &ReminderQuery::new(at(date(2026, 12, 3).at(0, 0, 0, 0))),
      &TimeZone::UTC,
    );
    let fires: Vec<Timestamp> = planned.iter().map(|reminder| reminder.fire_at).collect();
    assert_eq!(
      fires,
      vec![
        at(date(2026, 12, 3).at(8, 50, 0, 0)),
        at(date(2026, 12, 4).at(13, 0, 0, 0))
      ]
    );
  }

  #[test]
  fn e_mail_reminders_are_planned_only_when_asked_for() {
    let mut entry = event("mail", date(2026, 12, 3).at(11, 0, 0, 0), 10);
    entry.reminders.push(Reminder::new(
      ReminderChannel::Email,
      ReminderTrigger::RelativeToStart(SignedDuration::from_mins(-60)),
    ));
    let now = at(date(2026, 12, 3).at(9, 0, 0, 0));
    let sources = [source(1, &entry, &[])];
    let app = plan_reminders(&sources, &ReminderQuery::new(now), &TimeZone::UTC);
    assert_eq!(app.len(), 1);
    assert_eq!(app[0].fire_at, at(date(2026, 12, 3).at(10, 50, 0, 0)));
    let mut query = ReminderQuery::new(now);
    query.channel = ReminderChannel::Email;
    let mail = plan_reminders(&sources, &query, &TimeZone::UTC);
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].fire_at, at(date(2026, 12, 3).at(10, 0, 0, 0)));
    assert_eq!(mail[0].reminder_index, 1);
  }

  #[test]
  fn a_whole_day_reminder_keeps_its_time_of_day_across_a_clock_change() {
    // Europe/Berlin leaves summer time on 2026-10-25.
    let berlin = TimeZone::get("Europe/Berlin").unwrap();
    let mut entry = CalendarEntry::event(
      EntryUid::new("day").unwrap(),
      "day",
      EventTiming::all_day(date(2026, 10, 26), 1),
    );
    entry.reminders = vec![Reminder::new(
      ReminderChannel::App,
      // The day before at 17:00.
      ReminderTrigger::RelativeToStart(SignedDuration::from_hours(-7)),
    )];
    let now = berlin.to_timestamp(date(2026, 10, 20).at(0, 0, 0, 0)).unwrap();
    let planned = plan_reminders(&[source(1, &entry, &[])], &ReminderQuery::new(now), &berlin);
    assert_eq!(
      planned[0].fire_at,
      berlin.to_timestamp(date(2026, 10, 25).at(17, 0, 0, 0)).unwrap()
    );
  }

  fn event(uid: &str, start: DateTime, minutes_before: i64) -> CalendarEntry {
    let mut entry = CalendarEntry::event(
      EntryUid::new(uid).unwrap(),
      uid,
      EventTiming::Timed {
        start: WallTime::new(start, TimeZoneRef::Utc),
        end: WallTime::new(
          start.checked_add(SignedDuration::from_hours(1)).unwrap(),
          TimeZoneRef::Utc,
        ),
      },
    );
    entry.reminders = vec![Reminder::before_start(SignedDuration::from_mins(minutes_before))];
    entry
  }

  fn task(uid: &str, due: DateTime, progress: TaskProgress) -> CalendarEntry {
    let mut entry = CalendarEntry::task(EntryUid::new(uid).unwrap(), uid);
    if let EntryDetails::Task(details) = &mut entry.details {
      details.maybe_due = Some(CalendarTime::Time(WallTime::new(due, TimeZoneRef::Utc)));
      details.progress = progress;
    }
    entry.reminders = vec![Reminder::before_start(SignedDuration::from_mins(30))];
    entry
  }

  fn source<'a>(
    calendar: i64,
    series: &'a CalendarEntry,
    overrides: &'a [CalendarEntry],
  ) -> ReminderSource<'a> {
    ReminderSource {
      calendar_id: calendar.to_string().parse().unwrap(),
      series,
      overrides,
      has_server_push: false,
      are_reminders_on: true,
    }
  }

  fn at(local: DateTime) -> Timestamp {
    TimeZone::UTC.to_timestamp(local).unwrap()
  }
}
