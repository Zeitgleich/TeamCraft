//! What the calendar screens of the desktop and web app compute besides the core's reads
//! (docs/calendar.md §10.1, §10.2): which days a view shows and how it pages, the editor's defaults
//! and time fields, the Tasks panel's groups and the grid's drag arithmetic (the repeat menu is
//! [`super::repeat`]). Pure functions on dates and texts, so they are tested here and the UI
//! only draws; the layout of events in a day or a month stays in the core ([`super::layout`]).

use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use super::settings::CalendarSettings;
use super::time::{named, resolve};
use super::view::{DraftTiming, EntryDraft, EntryKindView, OccurrenceView, ShowAsView};

/// Days the agenda shows per page.
pub const AGENDA_DAYS: i32 = 30;
/// The grid's drag and quick-create step.
pub const SNAP_MINUTES: u32 = 15;
/// The shortest event a drag makes.
pub const MIN_DRAG_MINUTES: u32 = 15;
/// A meeting's join button shows from this long before its start.
pub const JOIN_EARLY_MS: i64 = 10 * 60_000;
/// Minutes in a day.
pub const DAY_MINUTES: u32 = 24 * 60;
/// A new reminder row of a timed entry: 10 minutes before.
pub const NEW_TIMED_REMINDER_MINUTES: u32 = 10;
/// A new reminder row of an all-day entry or a task due on a day: the day before at 17:00.
pub const NEW_DAY_REMINDER: (u32, u32) = (1, 17 * 60);

/// The views of the calendar area, in the order of the view menu and the keys `1` to `5`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarViewKind {
  Day,
  WorkWeek,
  Week,
  Month,
  Agenda,
}

/// The days a view shows, and the range the core is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownDays {
  /// The days drawn, in order: one column each in the day and week views, the month grid's cells,
  /// the agenda's days.
  pub days: Vec<Date>,
  /// First day of the range (inclusive).
  pub first: Date,
  /// Day after the range (exclusive).
  pub end: Date,
}

/// The Tasks panel's groups (docs/calendar.md §4.3), in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskGroup {
  Overdue,
  Today,
  Upcoming,
  NoDate,
  Done,
}

/// The editor's time row as the inputs show it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TimeFields {
  /// `YYYY-MM-DD`.
  pub start_date: String,
  /// `HH:MM`; empty for all-day.
  pub start_time: String,
  pub end_date: String,
  pub end_time: String,
  pub is_all_day: bool,
}

impl CalendarViewKind {
  pub const ALL: [Self; 5] = [Self::Day, Self::WorkWeek, Self::Week, Self::Month, Self::Agenda];

  /// The view of a number key (`1` to `5`).
  pub fn from_key(key: &str) -> Option<Self> {
    let index: usize = key.parse().ok()?;
    Self::ALL.get(index.checked_sub(1)?).copied()
  }

  pub fn slug(self) -> &'static str {
    match self {
      Self::Day => "day",
      Self::WorkWeek => "work-week",
      Self::Week => "week",
      Self::Month => "month",
      Self::Agenda => "agenda",
    }
  }

  pub fn from_slug(slug: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|kind| kind.slug() == slug)
  }

  /// Whether the view is the time grid (day and week views).
  pub fn is_grid(self) -> bool {
    matches!(self, Self::Day | Self::WorkWeek | Self::Week)
  }

  /// The days the view shows around `anchor`.
  pub fn shown_days(self, anchor: Date, first_day: Weekday, work_days: &[Weekday]) -> ShownDays {
    match self {
      Self::Day => span_of(anchor, 1),
      Self::Week => span_of(week_start(anchor, first_day), 7),
      Self::WorkWeek => {
        let week = span_of(week_start(anchor, first_day), 7);
        let days: Vec<Date> = week
          .days
          .iter()
          .copied()
          .filter(|day| work_days.contains(&day.weekday()))
          .collect();
        match (days.first(), days.last()) {
          (Some(first), Some(last)) => ShownDays {
            first: *first,
            end: next_day(*last),
            days,
          },
          // Without work days the work week is the whole week.
          _ => week,
        }
      },
      Self::Month => {
        let first = week_start(anchor.first_of_month(), first_day);
        let last = anchor.last_of_month();
        let weeks = (days_between(first, last) / 7) + 1;
        span_of(first, weeks * 7)
      },
      Self::Agenda => span_of(anchor, AGENDA_DAYS),
    }
  }

  /// The anchor one page back or on.
  pub fn step(self, anchor: Date, is_forward: bool) -> Date {
    let sign: i32 = if is_forward { 1 } else { -1 };
    let span = match self {
      Self::Day => (sign).days(),
      Self::WorkWeek | Self::Week => (7 * sign).days(),
      Self::Month => (sign).months(),
      Self::Agenda => (AGENDA_DAYS * sign).days(),
    };
    anchor.checked_add(span).unwrap_or(anchor)
  }
}

impl ShownDays {
  /// The range in Unix milliseconds in `zone`, for [`super::view::RangeQuery`].
  pub fn range_ms(&self, zone: &TimeZone) -> (i64, i64) {
    (day_start_ms(self.first, zone), day_start_ms(self.end, zone))
  }

  /// The last day shown.
  pub fn last(&self) -> Date {
    self.end.yesterday().unwrap_or(self.end)
  }
}

impl TimeFields {
  /// The fields of a draft's timing.
  pub fn of(maybe_timing: Option<&DraftTiming>) -> Self {
    match maybe_timing {
      Some(DraftTiming::AllDay { first_day, last_day }) => Self {
        start_date: first_day.clone(),
        start_time: String::new(),
        end_date: last_day.clone(),
        end_time: String::new(),
        is_all_day: true,
      },
      Some(DraftTiming::Timed { start, end, .. }) => {
        let (start_date, start_time) = split_local(start);
        let (end_date, end_time) = split_local(end);
        Self {
          start_date,
          start_time,
          end_date,
          end_time,
          is_all_day: false,
        }
      },
      None => Self::default(),
    }
  }

  /// The timing these fields stand for, in `maybe_zone`. Unparsable fields go through as they
  /// are, so [`super::view::check_draft`] names them at their field.
  pub fn timing(&self, maybe_zone: Option<String>) -> DraftTiming {
    if self.is_all_day {
      DraftTiming::AllDay {
        first_day: self.start_date.clone(),
        last_day: self.end_date.clone(),
      }
    } else {
      DraftTiming::Timed {
        start: format!("{}T{}", self.start_date, self.start_time),
        end: format!("{}T{}", self.end_date, self.end_time),
        maybe_zone,
      }
    }
  }

  /// The fields after the start moved to `start_date` / `start_time`: the end moves with it and
  /// the length stays (docs/calendar.md §10.2).
  pub fn with_start(&self, start_date: &str, start_time: &str) -> Self {
    let mut next = self.clone();
    next.start_date = start_date.to_owned();
    next.start_time = start_time.to_owned();
    if self.is_all_day {
      if let (Some(old_start), Some(old_end), Some(new_start)) = (
        parse_day(&self.start_date),
        parse_day(&self.end_date),
        parse_day(start_date),
      ) {
        let length = days_between(old_start, old_end);
        next.end_date = new_start
          .checked_add(length.days())
          .map(format_day)
          .unwrap_or_default();
      }
      return next;
    }
    let old_start = parse_local(&self.start_date, &self.start_time);
    let old_end = parse_local(&self.end_date, &self.end_time);
    let new_start = parse_local(start_date, start_time);
    if let (Some(old_start), Some(old_end), Some(new_start)) = (old_start, old_end, new_start)
      && let Ok(length) = old_start.until(old_end)
      && let Ok(new_end) = new_start.checked_add(length)
    {
      let (date, time) = split_local(&format_local(new_end));
      next.end_date = date;
      next.end_time = time;
    }
    next
  }

  /// The fields with the all-day switch turned to `is_all_day`: an all-day entry keeps its days, a
  /// timed one gets `default_minutes` from 09:00 on its first day.
  pub fn with_all_day(&self, is_all_day: bool, default_minutes: u32) -> Self {
    let mut next = self.clone();
    next.is_all_day = is_all_day;
    if is_all_day {
      next.start_time.clear();
      next.end_time.clear();
      if next.end_date.is_empty() {
        next.end_date = next.start_date.clone();
      }
    } else if let Some(day) = parse_day(&self.start_date) {
      let start = day.to_datetime(Time::constant(9, 0, 0, 0));
      let end = start
        .checked_add(i64::from(default_minutes).minutes())
        .unwrap_or(start);
      let (start_date, start_time) = split_local(&format_local(start));
      let (end_date, end_time) = split_local(&format_local(end));
      next = Self {
        start_date,
        start_time,
        end_date,
        end_time,
        is_all_day: false,
      };
    }
    next
  }

  /// The length as minutes (all-day: whole days times 1440), when both ends parse and the end is
  /// not before the start.
  pub fn length_minutes(&self) -> Option<i64> {
    if self.is_all_day {
      let days = days_between(parse_day(&self.start_date)?, parse_day(&self.end_date)?) + 1;
      return (days > 0).then(|| i64::from(days) * i64::from(DAY_MINUTES));
    }
    let start = parse_local(&self.start_date, &self.start_time)?;
    let end = parse_local(&self.end_date, &self.end_time)?;
    let minutes = start.until(end).ok()?.total(jiff::Unit::Minute).ok()?;
    // Whole minutes: the inputs hold no seconds.
    #[allow(clippy::cast_possible_truncation)]
    let minutes = minutes.round() as i64;
    (minutes >= 0).then_some(minutes)
  }
}

/// A new entry's draft starting at `start` (local wall clock in the editor's zone), with the
/// user's default length and reminder. Tasks get `start` as their due time.
pub fn new_draft(
  kind: EntryKindView,
  start: DateTime,
  maybe_zone: Option<String>,
  settings: &CalendarSettings,
) -> EntryDraft {
  let length = i64::from(settings.default_length_minutes.clamp(1, DAY_MINUTES * 14));
  let end = start.checked_add(length.minutes()).unwrap_or(start);
  let reminders = match kind {
    EntryKindView::Event => settings.default_timed_reminders(),
    // A new task is due on a day.
    EntryKindView::Task => settings.default_all_day_reminders(),
  };
  let (maybe_timing, maybe_due) = match kind {
    EntryKindView::Event => (
      Some(DraftTiming::Timed {
        start: format_local(start),
        end: format_local(end),
        maybe_zone,
      }),
      None,
    ),
    EntryKindView::Task => (
      None,
      Some(super::view::DraftTime::Date {
        date: format_day(start.date()),
      }),
    ),
  };
  EntryDraft {
    kind,
    title: String::new(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing,
    maybe_due,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as: match kind {
      EntryKindView::Event => ShowAsView::Busy,
      EntryKindView::Task => ShowAsView::Free,
    },
    reminders,
    maybe_rule: None,
    maybe_meeting: None,
  }
}

/// An event over `day`'s minutes `start_minute`..`end_minute` (a drag or a click on the grid).
pub fn slot_draft(
  day: Date,
  start_minute: u32,
  end_minute: u32,
  maybe_zone: Option<String>,
  settings: &CalendarSettings,
) -> EntryDraft {
  let start = minute_on(day, start_minute);
  let end = minute_on(day, end_minute.max(start_minute + MIN_DRAG_MINUTES));
  let mut draft = new_draft(EntryKindView::Event, start, maybe_zone.clone(), settings);
  draft.maybe_timing = Some(DraftTiming::Timed {
    start: format_local(start),
    end: format_local(end),
    maybe_zone,
  });
  draft
}

/// An all-day event on `day` (a click in the all-day row or a month cell).
pub fn all_day_draft(day: Date, settings: &CalendarSettings) -> EntryDraft {
  let mut draft = new_draft(
    EntryKindView::Event,
    day.to_datetime(Time::midnight()),
    None,
    settings,
  );
  draft.maybe_timing = Some(DraftTiming::AllDay {
    first_day: format_day(day),
    last_day: format_day(day),
  });
  draft.reminders = settings.default_all_day_reminders();
  draft.show_as = ShowAsView::Free;
  draft
}

/// The same draft as a task due when the event would start (the quick form's kind switch): a
/// timed start becomes the due time, an all-day one its first day.
pub fn as_task(draft: &EntryDraft) -> EntryDraft {
  let maybe_due = match &draft.maybe_timing {
    Some(DraftTiming::Timed {
      start, maybe_zone, ..
    }) => Some(super::view::DraftTime::Time {
      local: start.clone(),
      maybe_zone: maybe_zone.clone(),
    }),
    Some(DraftTiming::AllDay { first_day, .. }) => Some(super::view::DraftTime::Date {
      date: first_day.clone(),
    }),
    None => draft.maybe_due.clone(),
  };
  EntryDraft {
    kind: EntryKindView::Task,
    maybe_timing: None,
    maybe_due,
    show_as: ShowAsView::Free,
    ..draft.clone()
  }
}

/// The draft of an occurrence moved by a drag to start at `start_minute` on `day` (keeping its
/// length) or resized to end at `end_minute`. Only the timing changes.
pub fn moved_timing(draft: &EntryDraft, day: Date, start_minute: u32, end_minute: u32) -> EntryDraft {
  let mut moved = draft.clone();
  let maybe_zone = match &draft.maybe_timing {
    Some(DraftTiming::Timed { maybe_zone, .. }) => maybe_zone.clone(),
    _ => None,
  };
  let start = minute_on(day, start_minute);
  let end = minute_on(day, end_minute.max(start_minute + MIN_DRAG_MINUTES));
  moved.maybe_timing = Some(DraftTiming::Timed {
    start: format_local(start),
    end: format_local(end),
    maybe_zone,
  });
  moved
}

/// The next half hour after `now` on the wall clock of `zone` (the editor's default start).
pub fn suggested_start(now_ms: i64, zone: &TimeZone) -> DateTime {
  let local = local_at(now_ms, zone);
  let minute = i64::from(local.hour()) * 60 + i64::from(local.minute());
  let next = (minute / 30 + 1) * 30;
  local
    .date()
    .to_datetime(Time::midnight())
    .checked_add(next.minutes())
    .unwrap_or(local)
}

/// The Tasks panel's group of a task (from [`super::view::OccurrenceView`] of `calendar_tasks`).
pub fn task_group(task: &OccurrenceView, now_ms: i64, today: Date, zone: &TimeZone) -> TaskGroup {
  if task.is_done {
    return TaskGroup::Done;
  }
  if task.starts_at_ms == 0 && task.first_day.is_empty() {
    return TaskGroup::NoDate;
  }
  let due_day = if task.is_all_day {
    parse_day(&task.first_day).unwrap_or_else(|| day_at(task.starts_at_ms, zone))
  } else {
    day_at(task.starts_at_ms, zone)
  };
  let is_overdue = if task.is_all_day {
    due_day < today
  } else {
    task.starts_at_ms < now_ms
  };
  if is_overdue {
    TaskGroup::Overdue
  } else if due_day == today {
    TaskGroup::Today
  } else {
    TaskGroup::Upcoming
  }
}

/// The instants of a timed draft (start, end, in Unix milliseconds), read in its zone (floating:
/// `viewer`'s); `None` for all-day or unreadable times. What a meeting record linked to the entry
/// is moved to (docs/calendar.md §6.1).
pub fn timing_ms(timing: &DraftTiming, viewer: &TimeZone) -> Option<(i64, i64)> {
  let DraftTiming::Timed {
    start,
    end,
    maybe_zone,
  } = timing
  else {
    return None;
  };
  let zone = match maybe_zone.as_deref() {
    Some("UTC") => TimeZone::UTC,
    Some(name) => named(name)?,
    None => viewer.clone(),
  };
  let instant = |text: &str| {
    let local = text.parse::<DateTime>().ok()?;
    resolve(local, &zone).map(Timestamp::as_millisecond)
  };
  Some((instant(start)?, instant(end)?))
}

/// Whether a meeting shows its join button: from [`JOIN_EARLY_MS`] before its start until its end.
pub fn can_join(starts_at_ms: i64, ends_at_ms: i64, now_ms: i64) -> bool {
  now_ms >= starts_at_ms - JOIN_EARLY_MS && now_ms < ends_at_ms.max(starts_at_ms + 1)
}

/// A minute of the day snapped to the grid's step, within the day.
pub fn snap_minute(minute: f64) -> u32 {
  let step = f64::from(SNAP_MINUTES);
  let snapped = (minute / step).round() * step;
  // Clamped to the day first: no truncation beyond it.
  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  let snapped = snapped.clamp(0.0, f64::from(DAY_MINUTES)) as u32;
  snapped
}

/// The span a drag over empty time covers, from where it started to where it is, at least
/// [`MIN_DRAG_MINUTES`] and within the day.
pub fn drag_span(from_minute: u32, to_minute: u32) -> (u32, u32) {
  let (start, end) = if to_minute >= from_minute {
    (from_minute, to_minute)
  } else {
    (to_minute, from_minute)
  };
  let end = end.max(start + MIN_DRAG_MINUTES).min(DAY_MINUTES);
  (end.saturating_sub(MIN_DRAG_MINUTES).min(start), end)
}

/// An event dragged by `delta` minutes, keeping its length and staying within the day.
pub fn shifted(start_minute: u32, end_minute: u32, delta: i64) -> (u32, u32) {
  let length = i64::from(end_minute.saturating_sub(start_minute));
  let max_start = i64::from(DAY_MINUTES) - length;
  let start = (i64::from(start_minute) + delta).clamp(0, max_start.max(0));
  // Within 0..=1440 by the clamp.
  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  let (start, end) = (start as u32, (start + length) as u32);
  (start, end)
}

/// The zone of an IANA name, UTC for none or an unknown one.
pub fn zone_or_utc(maybe_name: Option<&str>) -> TimeZone {
  maybe_name.and_then(named).unwrap_or(TimeZone::UTC)
}

/// The calendar day of an instant in `zone`.
pub fn day_at(ms: i64, zone: &TimeZone) -> Date {
  local_at(ms, zone).date()
}

/// The minute of the day of an instant in `zone`.
pub fn minute_of_day_at(ms: i64, zone: &TimeZone) -> u32 {
  let local = local_at(ms, zone);
  u32::from(local.hour().unsigned_abs()) * 60 + u32::from(local.minute().unsigned_abs())
}

/// Midnight of `day` in `zone` (the first instant of the day where midnight is skipped).
pub fn day_start_ms(day: Date, zone: &TimeZone) -> i64 {
  resolve(day.to_datetime(Time::midnight()), zone)
    .or_else(|| zone.to_timestamp(day.to_datetime(Time::midnight())).ok())
    .map_or(0, Timestamp::as_millisecond)
}

/// `YYYY-MM-DD` of a day.
pub fn format_day(day: Date) -> String {
  day.strftime("%Y-%m-%d").to_string()
}

/// A day from `YYYY-MM-DD`.
pub fn parse_day(text: &str) -> Option<Date> {
  Date::strptime("%Y-%m-%d", text.trim()).ok()
}

/// The first day of the week `day` is in.
pub fn week_start(day: Date, first_day: Weekday) -> Date {
  let back = (day.weekday().to_monday_zero_offset() - first_day.to_monday_zero_offset()).rem_euclid(7);
  day.checked_sub(i32::from(back).days()).unwrap_or(day)
}

/// The days of a week in order from `first_day`.
pub fn week_days(first_day: Weekday) -> [Weekday; 7] {
  let mut days = [first_day; 7];
  for (offset, slot) in days.iter_mut().enumerate() {
    // Seven days, in range.
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    let offset = offset as i8;
    *slot = first_day.wrapping_add(offset);
  }
  days
}

fn span_of(first: Date, days: i32) -> ShownDays {
  let list: Vec<Date> = (0..days)
    .filter_map(|offset| first.checked_add(offset.days()).ok())
    .collect();
  let end = first.checked_add(days.days()).unwrap_or(first);
  ShownDays {
    days: list,
    first,
    end,
  }
}

fn next_day(day: Date) -> Date {
  day.tomorrow().unwrap_or(day)
}

fn days_between(from: Date, to: Date) -> i32 {
  from
    .until((jiff::Unit::Day, to))
    .map_or(0, |span: Span| span.get_days())
}

fn minute_on(day: Date, minute: u32) -> DateTime {
  day
    .to_datetime(Time::midnight())
    .checked_add(i64::from(minute.min(DAY_MINUTES)).minutes())
    .unwrap_or_else(|_| day.to_datetime(Time::midnight()))
}

fn local_at(ms: i64, zone: &TimeZone) -> DateTime {
  let instant = Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH);
  zone.to_datetime(instant)
}

fn format_local(local: DateTime) -> String {
  local.strftime("%Y-%m-%dT%H:%M").to_string()
}

fn split_local(text: &str) -> (String, String) {
  match text.split_once('T') {
    Some((date, time)) => (date.to_owned(), time.get(..5).unwrap_or(time).to_owned()),
    None => (text.to_owned(), String::new()),
  }
}

fn parse_local(date: &str, time: &str) -> Option<DateTime> {
  let day = parse_day(date)?;
  let time = Time::strptime("%H:%M", time.trim()).ok()?;
  Some(day.to_datetime(time))
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;

  use super::*;

  const BERLIN: &str = "Europe/Berlin";

  mod views {
    use super::*;

    #[test]
    fn a_timed_draft_is_read_in_its_zone() {
      let timing = DraftTiming::Timed {
        start: "2027-01-20T10:00".into(),
        end: "2027-01-20T11:30".into(),
        maybe_zone: Some("Europe/Berlin".into()),
      };
      let (start, end) = timing_ms(&timing, &TimeZone::UTC).unwrap();
      assert_eq!(
        start,
        "2027-01-20T09:00:00Z"
          .parse::<Timestamp>()
          .unwrap()
          .as_millisecond()
      );
      assert_eq!(end - start, 90 * 60_000);
      let all_day = DraftTiming::AllDay {
        first_day: "2027-01-20".into(),
        last_day: "2027-01-20".into(),
      };
      assert_eq!(timing_ms(&all_day, &TimeZone::UTC), None);
    }

    #[test]
    fn the_week_starts_on_the_first_day_of_the_week() {
      let shown = CalendarViewKind::Week.shown_days(date(2026, 12, 3), Weekday::Monday, &[]);
      assert_eq!(shown.first, date(2026, 11, 30));
      assert_eq!(shown.end, date(2026, 12, 7));
      assert_eq!(shown.days.len(), 7);
      let sunday_first = CalendarViewKind::Week.shown_days(date(2026, 12, 3), Weekday::Sunday, &[]);
      assert_eq!(sunday_first.first, date(2026, 11, 29));
    }

    #[test]
    fn the_work_week_shows_the_work_days_only() {
      let work_days = [Weekday::Monday, Weekday::Tuesday, Weekday::Thursday];
      let shown = CalendarViewKind::WorkWeek.shown_days(date(2026, 12, 3), Weekday::Monday, &work_days);
      assert_eq!(
        shown.days,
        vec![date(2026, 11, 30), date(2026, 12, 1), date(2026, 12, 3)]
      );
      assert_eq!(shown.end, date(2026, 12, 4));
      let none = CalendarViewKind::WorkWeek.shown_days(date(2026, 12, 3), Weekday::Monday, &[]);
      assert_eq!(none.days.len(), 7);
    }

    #[test]
    fn the_month_is_whole_weeks_around_the_month() {
      let shown = CalendarViewKind::Month.shown_days(date(2026, 12, 15), Weekday::Monday, &[]);
      assert_eq!(shown.first, date(2026, 11, 30));
      assert_eq!(shown.last(), date(2027, 1, 3));
      assert_eq!(shown.days.len() % 7, 0);
      // February 2027 starts on a Monday and has exactly four weeks.
      let february = CalendarViewKind::Month.shown_days(date(2027, 2, 10), Weekday::Monday, &[]);
      assert_eq!(february.days.len(), 28);
    }

    #[test]
    fn paging_moves_by_the_view() {
      let anchor = date(2026, 1, 31);
      assert_eq!(CalendarViewKind::Day.step(anchor, true), date(2026, 2, 1));
      assert_eq!(CalendarViewKind::Week.step(anchor, false), date(2026, 1, 24));
      assert_eq!(CalendarViewKind::Month.step(anchor, true), date(2026, 2, 28));
      assert_eq!(CalendarViewKind::Agenda.step(anchor, true), date(2026, 3, 2));
    }

    #[test]
    fn keys_and_slugs_name_the_views() {
      assert_eq!(CalendarViewKind::from_key("1"), Some(CalendarViewKind::Day));
      assert_eq!(CalendarViewKind::from_key("5"), Some(CalendarViewKind::Agenda));
      assert_eq!(CalendarViewKind::from_key("0"), None);
      assert_eq!(CalendarViewKind::from_key("6"), None);
      for kind in CalendarViewKind::ALL {
        assert_eq!(CalendarViewKind::from_slug(kind.slug()), Some(kind));
      }
    }

    #[test]
    fn the_range_is_local_midnight_to_midnight() {
      let zone = zone_or_utc(Some(BERLIN));
      let shown = CalendarViewKind::Day.shown_days(date(2026, 12, 3), Weekday::Monday, &[]);
      let (from, to) = shown.range_ms(&zone);
      assert_eq!(to - from, 86_400_000);
      assert_eq!(day_at(from, &zone), date(2026, 12, 3));
      assert_eq!(minute_of_day_at(from, &zone), 0);
    }
  }

  mod editor {
    use super::*;

    #[test]
    fn new_events_start_at_the_next_half_hour_with_the_default_length() {
      let zone = zone_or_utc(Some("UTC"));
      let now = date(2026, 12, 3).to_datetime(Time::constant(10, 7, 0, 0));
      let now_ms = zone.to_timestamp(now).map(Timestamp::as_millisecond).unwrap_or(0);
      let start = suggested_start(now_ms, &zone);
      assert_eq!(format_local(start), "2026-12-03T10:30");
      let draft = new_draft(EntryKindView::Event, start, None, &CalendarSettings::default());
      let fields = TimeFields::of(draft.maybe_timing.as_ref());
      assert_eq!(fields.end_time, "11:00");
      assert_eq!(fields.length_minutes(), Some(30));
      assert_eq!(
        draft.reminders,
        vec![crate::calendar::reminder_draft::ReminderDraft::app_before_minutes(10)]
      );
    }

    #[test]
    fn moving_the_start_keeps_the_length() {
      let fields = TimeFields {
        start_date: "2026-12-03".into(),
        start_time: "10:00".into(),
        end_date: "2026-12-03".into(),
        end_time: "11:30".into(),
        is_all_day: false,
      };
      let moved = fields.with_start("2026-12-04", "23:00");
      assert_eq!(moved.end_date, "2026-12-05");
      assert_eq!(moved.end_time, "00:30");
      let all_day = TimeFields {
        start_date: "2026-12-03".into(),
        end_date: "2026-12-05".into(),
        is_all_day: true,
        ..TimeFields::default()
      };
      assert_eq!(all_day.with_start("2026-12-10", "").end_date, "2026-12-12");
      assert_eq!(all_day.length_minutes(), Some(3 * 1440));
    }

    #[test]
    fn the_all_day_switch_keeps_the_day() {
      let fields = TimeFields {
        start_date: "2026-12-03".into(),
        start_time: "10:00".into(),
        end_date: "2026-12-03".into(),
        end_time: "11:00".into(),
        is_all_day: false,
      };
      let all_day = fields.with_all_day(true, 30);
      assert_eq!(
        all_day.timing(None),
        DraftTiming::AllDay {
          first_day: "2026-12-03".into(),
          last_day: "2026-12-03".into(),
        }
      );
      let timed = all_day.with_all_day(false, 45);
      assert_eq!(
        (timed.start_time.as_str(), timed.end_time.as_str()),
        ("09:00", "09:45")
      );
    }

    #[test]
    fn broken_fields_reach_the_check_at_their_field() {
      let fields = TimeFields {
        start_date: "2026-12-03".into(),
        start_time: "".into(),
        end_date: "2026-12-03".into(),
        end_time: "11:00".into(),
        is_all_day: false,
      };
      let mut draft = new_draft(
        EntryKindView::Event,
        date(2026, 12, 3).to_datetime(Time::midnight()),
        None,
        &CalendarSettings::default(),
      );
      draft.title = "Meeting A".into();
      draft.maybe_timing = Some(fields.timing(None));
      assert!(!crate::calendar::view::check_draft(&draft, 0).is_empty());
      assert_eq!(fields.length_minutes(), None);
    }

    #[test]
    fn a_slot_draft_covers_the_drag() {
      let draft = slot_draft(
        date(2026, 12, 3),
        600,
        690,
        Some(BERLIN.into()),
        &CalendarSettings::default(),
      );
      assert_eq!(
        draft.maybe_timing,
        Some(DraftTiming::Timed {
          start: "2026-12-03T10:00".into(),
          end: "2026-12-03T11:30".into(),
          maybe_zone: Some(BERLIN.into()),
        })
      );
      let moved = moved_timing(&draft, date(2026, 12, 4), 540, 630);
      assert_eq!(
        TimeFields::of(moved.maybe_timing.as_ref()).start_date,
        "2026-12-04"
      );
    }
  }

  mod grid {
    use super::*;

    #[test]
    fn drags_snap_and_keep_a_minimum() {
      assert_eq!(snap_minute(607.0), 600);
      assert_eq!(snap_minute(-20.0), 0);
      assert_eq!(snap_minute(2000.0), DAY_MINUTES);
      assert_eq!(drag_span(600, 600), (600, 615));
      assert_eq!(drag_span(660, 600), (600, 660));
      assert_eq!(drag_span(1440, 1440), (1425, 1440));
      assert_eq!(shifted(600, 660, -700), (0, 60));
      assert_eq!(shifted(600, 660, 900), (1380, 1440));
    }

    #[test]
    fn the_join_button_shows_ten_minutes_early() {
      let start = 1_000_000_000;
      assert!(!can_join(start, start + 1_800_000, start - JOIN_EARLY_MS - 1));
      assert!(can_join(start, start + 1_800_000, start - JOIN_EARLY_MS));
      assert!(!can_join(start, start + 1_800_000, start + 1_800_000));
    }
  }

  mod tasks {
    use super::*;
    use crate::calendar::view::{AuthorMark, EntryRef, WriteState};

    #[test]
    fn tasks_fall_into_their_groups() {
      let zone = zone_or_utc(Some("UTC"));
      let today = date(2026, 12, 3);
      let now = day_start_ms(today, &zone) + 12 * 3_600_000;
      let due = |ms: i64, first_day: &str, is_all_day: bool, is_done: bool| OccurrenceView {
        entry: EntryRef {
          calendar_id: "1".parse().unwrap(),
          event_id: teamcraft_proto::CalendarEventId::from_bytes([1; 16]),
          maybe_recurrence_key: None,
        },
        kind: EntryKindView::Task,
        title: "Task A".into(),
        maybe_location: None,
        maybe_color: None,
        starts_at_ms: ms,
        ends_at_ms: ms,
        is_all_day,
        first_day: first_day.into(),
        last_day: first_day.into(),
        is_recurring: false,
        is_changed_occurrence: false,
        is_cancelled: false,
        is_done,
        show_as: ShowAsView::Free,
        has_meeting: false,
        maybe_meeting_id: None,
        maybe_invitation: None,
        write_state: WriteState::Synced,
        author: AuthorMark::Verified,
      };
      let day_ms = day_start_ms(today, &zone);
      assert_eq!(
        task_group(&due(0, "", false, false), now, today, &zone),
        TaskGroup::NoDate
      );
      assert_eq!(
        task_group(&due(day_ms, "2026-12-03", true, false), now, today, &zone),
        TaskGroup::Today
      );
      assert_eq!(
        task_group(&due(now - 1, "", false, false), now, today, &zone),
        TaskGroup::Overdue
      );
      assert_eq!(
        task_group(&due(now + 1, "", false, false), now, today, &zone),
        TaskGroup::Today
      );
      assert_eq!(
        task_group(
          &due(day_ms - 86_400_000, "2026-12-02", true, false),
          now,
          today,
          &zone
        ),
        TaskGroup::Overdue
      );
      assert_eq!(
        task_group(
          &due(day_ms + 86_400_000, "2026-12-04", true, false),
          now,
          today,
          &zone
        ),
        TaskGroup::Upcoming
      );
      assert_eq!(
        task_group(&due(now - 1, "", false, true), now, today, &zone),
        TaskGroup::Done
      );
    }
  }

  #[test]
  fn as_task_keeps_the_start_as_due() {
    let settings = CalendarSettings::default();
    let day = jiff::civil::date(2026, 12, 4);
    let timed = slot_draft(day, 600, 660, Some("Europe/Berlin".to_owned()), &settings);
    let task = as_task(&timed);
    assert_eq!(task.kind, EntryKindView::Task);
    assert_eq!(task.maybe_timing, None);
    assert!(
      matches!(task.maybe_due, Some(super::super::view::DraftTime::Time { ref local, .. }) if local.starts_with("2026-12-04T10:00"))
    );
    let all_day = as_task(&all_day_draft(day, &settings));
    assert_eq!(
      all_day.maybe_due,
      Some(super::super::view::DraftTime::Date {
        date: "2026-12-04".to_owned()
      })
    );
  }
}
