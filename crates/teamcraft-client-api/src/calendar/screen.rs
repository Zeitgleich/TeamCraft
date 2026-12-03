//! What the calendar screens of the desktop and web app compute besides the core's reads
//! (docs/calendar.md §10.1, §10.2): which days a view shows and how it pages, the editor's defaults
//! and time fields, the repeat menu's presets and the custom rule, the Tasks panel's groups and the
//! grid's drag arithmetic. Pure functions on dates and texts, so they are tested here and the UI
//! only draws; the layout of events in a day or a month stays in the core ([`super::layout`]).

use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use super::rrule::{Frequency, RecurrenceRule, RuleEnd, WeekdayNum};
use super::settings::CalendarSettings;
use super::time::{CalendarTime, WallTime, named, resolve};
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
/// The reminders the editor offers for timed entries, in minutes before the start.
pub const TIMED_REMINDERS: [u32; 8] = [0, 5, 10, 15, 30, 60, 120, 1440];
/// The reminders the editor offers for all-day entries and tasks with a due date: minutes before
/// the day's midnight ("the day before at 17:00" is 420).
pub const ALL_DAY_REMINDERS: [u32; 3] = [420, 900, 2340];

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

/// The editor's repeat menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatChoice {
  Never,
  EveryWorkingDay,
  Daily,
  Weekly,
  Monthly,
  Yearly,
  /// Any other rule: the custom rule editor, or a rule from another tool kept as it is.
  Custom,
}

/// The custom rule editor's fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomRepeat {
  pub frequency: CustomFrequency,
  /// Every n-th period; at least 1.
  pub interval: u32,
  /// Weekly: the days; empty means the start's day.
  pub weekdays: Vec<Weekday>,
  /// Monthly: on the start's day of the month, or on its weekday ("the second Tuesday").
  pub monthly: MonthlyBy,
  pub end: CustomEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomFrequency {
  Daily,
  Weekly,
  Monthly,
  Yearly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonthlyBy {
  DayOfMonth,
  NthWeekday,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomEnd {
  Never,
  After(u32),
  /// The last day an occurrence may start on.
  On(Date),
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

impl CustomRepeat {
  /// The editor's fields for a new custom rule starting on `start`.
  pub fn new(start: Date) -> Self {
    Self {
      frequency: CustomFrequency::Weekly,
      interval: 1,
      weekdays: vec![start.weekday()],
      monthly: MonthlyBy::DayOfMonth,
      end: CustomEnd::Never,
    }
  }

  /// The fields of a rule, when the editor can show it; `None` for rules only "Custom" (kept as
  /// they are) can stand for.
  pub fn from_rule(text: &str) -> Option<Self> {
    let rule = RecurrenceRule::parse(text).ok()?;
    let is_plain = rule.by_second.is_empty()
      && rule.by_minute.is_empty()
      && rule.by_hour.is_empty()
      && rule.by_year_day.is_empty()
      && rule.by_week_no.is_empty()
      && rule.by_month.is_empty()
      && rule.by_set_pos.is_empty()
      && rule.extra_parts.is_empty();
    if !is_plain {
      return None;
    }
    let frequency = match rule.frequency {
      Frequency::Daily if rule.by_day.is_empty() && rule.by_month_day.is_empty() => CustomFrequency::Daily,
      Frequency::Weekly if rule.by_month_day.is_empty() && rule.by_day.iter().all(|day| day.ordinal == 0) => {
        CustomFrequency::Weekly
      },
      Frequency::Monthly => CustomFrequency::Monthly,
      Frequency::Yearly if rule.by_day.is_empty() && rule.by_month_day.is_empty() => CustomFrequency::Yearly,
      _ => return None,
    };
    let monthly = match (frequency, rule.by_day.as_slice(), rule.by_month_day.as_slice()) {
      (CustomFrequency::Monthly, [], []) => MonthlyBy::DayOfMonth,
      (CustomFrequency::Monthly, [], [day]) if *day > 0 => MonthlyBy::DayOfMonth,
      (CustomFrequency::Monthly, [day], []) if day.ordinal != 0 => MonthlyBy::NthWeekday,
      (CustomFrequency::Monthly, _, _) => return None,
      _ => MonthlyBy::DayOfMonth,
    };
    let end = match &rule.end {
      RuleEnd::Never => CustomEnd::Never,
      RuleEnd::Count(count) => CustomEnd::After(*count),
      RuleEnd::Until(until) => CustomEnd::On(until.date()),
    };
    Some(Self {
      frequency,
      interval: rule.interval.max(1),
      weekdays: match frequency {
        CustomFrequency::Weekly => rule.by_day.iter().map(|day| day.weekday).collect(),
        _ => Vec::new(),
      },
      monthly,
      end,
    })
  }

  /// The rule text for a series whose first occurrence is `start`; `zone` turns an end date of a
  /// timed series into the instant RFC 5545 wants (the end of that day there).
  pub fn to_rule(&self, start: Date, is_all_day: bool, zone: &TimeZone) -> String {
    let mut rule = RecurrenceRule::new(match self.frequency {
      CustomFrequency::Daily => Frequency::Daily,
      CustomFrequency::Weekly => Frequency::Weekly,
      CustomFrequency::Monthly => Frequency::Monthly,
      CustomFrequency::Yearly => Frequency::Yearly,
    });
    rule.interval = self.interval.max(1);
    match self.frequency {
      CustomFrequency::Weekly => {
        let mut days = self.weekdays.clone();
        if days.is_empty() {
          days.push(start.weekday());
        }
        days.sort_by_key(|day| day.to_monday_zero_offset());
        days.dedup();
        rule.by_day = days
          .into_iter()
          .map(|weekday| WeekdayNum { ordinal: 0, weekday })
          .collect();
      },
      CustomFrequency::Monthly if self.monthly == MonthlyBy::NthWeekday => {
        rule.by_day = vec![WeekdayNum {
          ordinal: nth_of_month(start),
          weekday: start.weekday(),
        }];
      },
      CustomFrequency::Daily | CustomFrequency::Monthly | CustomFrequency::Yearly => {},
    }
    rule.end = match self.end {
      CustomEnd::Never => RuleEnd::Never,
      CustomEnd::After(count) => RuleEnd::Count(count.max(1)),
      CustomEnd::On(day) if is_all_day => RuleEnd::Until(CalendarTime::Date(day)),
      CustomEnd::On(day) => {
        let last_moment = day.to_datetime(Time::constant(23, 59, 59, 0));
        match resolve(last_moment, zone) {
          Some(instant) => RuleEnd::Until(CalendarTime::Time(WallTime::utc(instant))),
          None => RuleEnd::Until(CalendarTime::Date(day)),
        }
      },
    };
    rule.to_ical()
  }
}

impl RepeatChoice {
  pub const MENU: [Self; 7] = [
    Self::Never,
    Self::EveryWorkingDay,
    Self::Daily,
    Self::Weekly,
    Self::Monthly,
    Self::Yearly,
    Self::Custom,
  ];

  /// The menu entry a rule reads as, for a series starting on `start`.
  pub fn of_rule(maybe_rule: Option<&str>, start: Date, settings: &CalendarSettings) -> Self {
    let Some(text) = maybe_rule.map(str::trim).filter(|text| !text.is_empty()) else {
      return Self::Never;
    };
    let Ok(rule) = RecurrenceRule::parse(text) else {
      return Self::Custom;
    };
    let canonical = rule.to_ical();
    Self::MENU
      .into_iter()
      .filter(|choice| !matches!(choice, Self::Never | Self::Custom))
      .find(|choice| choice.rule(start, settings).as_deref() == Some(canonical.as_str()))
      .unwrap_or(Self::Custom)
  }

  /// The rule of a preset; `None` for "does not repeat" and "Custom" (the custom editor's rule).
  pub fn rule(self, start: Date, settings: &CalendarSettings) -> Option<String> {
    let rule = match self {
      Self::Never | Self::Custom => return None,
      Self::EveryWorkingDay => settings.every_working_day()?,
      Self::Daily => RecurrenceRule::new(Frequency::Daily),
      Self::Weekly => {
        let mut rule = RecurrenceRule::new(Frequency::Weekly);
        rule.by_day = vec![WeekdayNum {
          ordinal: 0,
          weekday: start.weekday(),
        }];
        rule
      },
      Self::Monthly => RecurrenceRule::new(Frequency::Monthly),
      Self::Yearly => RecurrenceRule::new(Frequency::Yearly),
    };
    Some(rule.to_ical())
  }

  pub fn slug(self) -> &'static str {
    match self {
      Self::Never => "never",
      Self::EveryWorkingDay => "working-days",
      Self::Daily => "daily",
      Self::Weekly => "weekly",
      Self::Monthly => "monthly",
      Self::Yearly => "yearly",
      Self::Custom => "custom",
    }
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
  let reminder_minutes = settings.maybe_default_reminder_minutes.into_iter().collect();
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
    reminder_minutes,
    maybe_rule: None,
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
  draft.reminder_minutes = Vec::new();
  draft.show_as = ShowAsView::Free;
  draft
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

/// Which `weekday` of its month `day` is: 1 to 4, or −1 for the last one (so "the last Friday"
/// stays the last in months with five).
fn nth_of_month(day: Date) -> i8 {
  let nth = (day.day() - 1) / 7 + 1;
  if nth >= 4
    && day
      .checked_add(7.days())
      .is_ok_and(|later| later.month() != day.month())
  {
    -1
  } else {
    nth
  }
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
      assert_eq!(draft.reminder_minutes, vec![10]);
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

  mod repeat {
    use super::*;

    #[test]
    fn presets_read_back_as_themselves() {
      let settings = CalendarSettings::default();
      let start = date(2026, 12, 3);
      for choice in RepeatChoice::MENU {
        let maybe_rule = choice.rule(start, &settings);
        let read = RepeatChoice::of_rule(maybe_rule.as_deref(), start, &settings);
        match choice {
          RepeatChoice::Custom => assert_eq!(read, RepeatChoice::Never),
          other => assert_eq!(read, other, "{other:?}"),
        }
      }
      assert_eq!(
        RepeatChoice::EveryWorkingDay.rule(start, &settings).as_deref(),
        Some("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR")
      );
    }

    #[test]
    fn other_rules_are_custom() {
      let settings = CalendarSettings::default();
      let start = date(2026, 12, 3);
      for rule in ["FREQ=WEEKLY;INTERVAL=2;BYDAY=TH", "FREQ=DAILY;COUNT=5", "garbage"] {
        assert_eq!(
          RepeatChoice::of_rule(Some(rule), start, &settings),
          RepeatChoice::Custom
        );
      }
    }

    #[test]
    fn the_custom_editor_round_trips() {
      let zone = zone_or_utc(Some(BERLIN));
      let start = date(2026, 12, 8);
      let custom = CustomRepeat {
        frequency: CustomFrequency::Monthly,
        interval: 2,
        weekdays: Vec::new(),
        monthly: MonthlyBy::NthWeekday,
        end: CustomEnd::After(6),
      };
      let rule = custom.to_rule(start, false, &zone);
      assert_eq!(rule, "FREQ=MONTHLY;INTERVAL=2;COUNT=6;BYDAY=2TU");
      assert_eq!(CustomRepeat::from_rule(&rule), Some(custom));
      let weekly = CustomRepeat {
        end: CustomEnd::On(date(2027, 3, 1)),
        weekdays: vec![Weekday::Friday, Weekday::Monday],
        ..CustomRepeat::new(start)
      };
      let rule = weekly.to_rule(start, false, &zone);
      assert_eq!(rule, "FREQ=WEEKLY;UNTIL=20270301T225959Z;BYDAY=MO,FR");
      let read = CustomRepeat::from_rule(&rule).map(|read| read.end);
      assert_eq!(read, Some(CustomEnd::On(date(2027, 3, 1))));
      assert_eq!(CustomRepeat::from_rule("FREQ=MONTHLY;BYSETPOS=-1;BYDAY=FR"), None);
    }

    #[test]
    fn the_last_weekday_of_a_month_stays_the_last() {
      assert_eq!(nth_of_month(date(2026, 12, 29)), -1);
      assert_eq!(nth_of_month(date(2026, 12, 22)), 4);
      assert_eq!(nth_of_month(date(2026, 12, 1)), 1);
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
}
