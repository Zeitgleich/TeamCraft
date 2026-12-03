//! Recurrence rules (RFC 5545 §3.3.10): the typed rule, its text form both ways, and a bounded
//! expansion on naive wall-clock seconds (see [`super::time`]). The expansion follows CalCraft's
//! (`calcraft-ical`), with one difference: DTSTART always counts towards `COUNT`, as RFC 5545
//! §3.3.10 says and as TeamCraft's meetings always did, also when it is off the rule's days.
//!
//! Every loop iteration and every candidate is charged to a [`Budget`]; running out ends the
//! expansion and is reported, never hidden.

use jiff::civil::{DateTime, Weekday};
use teamcraft_proto::{MeetingRecurrence, RecurrenceFrequency, Weekday as WeekdayProto};
use thiserror::Error;

use super::time::{
  CalendarTime, DAY_SECONDS, TimeZoneRef, WallTime, civil_from_days, days_from_civil, days_in_month,
  format_date, format_date_time, is_leap, parse_date, parse_date_time, weekday_from_index, weekday_index,
  weekday_of_day,
};

/// More parts than any meaningful rule has (RFC 5545 defines 14).
const MAX_PARTS: usize = 32;
/// Entries per BYxxx list; the longest meaningful list (BYYEARDAY) has 732.
const MAX_LIST: usize = 1_000;
/// The last year a candidate may fall in.
const MAX_YEAR: i64 = 9999;

/// A repeat rule.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RecurrenceRule {
  pub frequency: Frequency,
  /// Every n-th period; at least 1.
  pub interval: u32,
  pub end: RuleEnd,
  pub by_second: Vec<u8>,
  pub by_minute: Vec<u8>,
  pub by_hour: Vec<u8>,
  pub by_day: Vec<WeekdayNum>,
  /// 1…31 or −31…−1 (from the end of the month).
  pub by_month_day: Vec<i8>,
  /// 1…366 or −366…−1.
  pub by_year_day: Vec<i16>,
  /// 1…53 or −53…−1.
  pub by_week_no: Vec<i8>,
  /// 1…12.
  pub by_month: Vec<u8>,
  /// 1…366 or −366…−1.
  pub by_set_pos: Vec<i16>,
  pub week_start: Weekday,
  /// Parts this version doesn't evaluate (`RSCALE`, `SKIP`, `X-…`), kept for the round trip. A rule
  /// with any of them only yields DTSTART (and RDATEs).
  pub extra_parts: Vec<(String, String)>,
}

/// How often a rule repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Frequency {
  Secondly,
  Minutely,
  Hourly,
  Daily,
  Weekly,
  Monthly,
  Yearly,
}

/// A `BYDAY` entry: every such weekday (`ordinal` 0), or the n-th (`2TU`) or n-th last (`-1FR`) of
/// the month or year.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WeekdayNum {
  pub ordinal: i8,
  pub weekday: Weekday,
}

/// When a rule stops.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RuleEnd {
  Never,
  /// Number of occurrences, DTSTART included.
  Count(u32),
  /// No occurrence starts after this time (inclusive).
  Until(CalendarTime),
}

/// Work budget of one expansion, in abstract steps (a period, a candidate, a time zone conversion).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
  steps_left: u64,
}

/// The budget ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetExhausted;

/// Why rule text was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RuleError {
  #[error("recurrence rule without FREQ")]
  MissingFrequency,
  #[error("invalid recurrence rule part {0}")]
  InvalidPart(String),
  #[error("recurrence rule with both COUNT and UNTIL")]
  CountAndUntil,
  #[error("recurrence rule too long")]
  TooLong,
}

impl RecurrenceRule {
  /// A rule of `frequency` every period, without end or BYxxx parts.
  pub fn new(frequency: Frequency) -> Self {
    Self {
      frequency,
      interval: 1,
      end: RuleEnd::Never,
      by_second: Vec::new(),
      by_minute: Vec::new(),
      by_hour: Vec::new(),
      by_day: Vec::new(),
      by_month_day: Vec::new(),
      by_year_day: Vec::new(),
      by_week_no: Vec::new(),
      by_month: Vec::new(),
      by_set_pos: Vec::new(),
      week_start: Weekday::Monday,
      extra_parts: Vec::new(),
    }
  }

  /// The editor's "every working day" (docs/calendar.md §10.4): the user's work days written out,
  /// so invitees and CalDAV tools see the same days whatever their own setting is. `None` without
  /// work days.
  pub fn every_working_day(work_days: &[Weekday]) -> Option<Self> {
    let mut days: Vec<Weekday> = work_days.to_vec();
    days.sort_by_key(|day| weekday_index(*day));
    days.dedup();
    if days.is_empty() {
      return None;
    }
    let mut rule = Self::new(Frequency::Weekly);
    rule.by_day = days
      .into_iter()
      .map(|weekday| WeekdayNum { ordinal: 0, weekday })
      .collect();
    Some(rule)
  }

  /// A meeting's repeat rule (docs/meetings.md) as an RFC 5545 rule, for a series whose first
  /// occurrence starts at `first` (its wall clock). A monthly meeting on a day some months don't
  /// have takes their last day (the 31st: 30 April, 28 February), written as
  /// `BYMONTHDAY=28,29,30,31;BYSETPOS=-1`. `None` for a frequency this version doesn't know.
  pub fn from_meeting(recurrence: &MeetingRecurrence, first: DateTime) -> Option<Self> {
    let frequency = match recurrence.frequency {
      RecurrenceFrequency::Daily => Frequency::Daily,
      RecurrenceFrequency::Weekly => Frequency::Weekly,
      RecurrenceFrequency::Monthly => Frequency::Monthly,
      RecurrenceFrequency::Unknown(_) => return None,
    };
    let mut rule = Self::new(frequency);
    rule.interval = recurrence.interval.max(1);
    let mut days: Vec<Weekday> = recurrence
      .weekdays
      .iter()
      .filter_map(weekday_from_proto)
      .collect();
    days.sort_by_key(|day| weekday_index(*day));
    days.dedup();
    if matches!(frequency, Frequency::Daily | Frequency::Weekly) {
      rule.by_day = days
        .into_iter()
        .map(|weekday| WeekdayNum { ordinal: 0, weekday })
        .collect();
    }
    if frequency == Frequency::Monthly {
      let day = first.day();
      if day > 28 {
        rule.by_month_day = (28..=day).collect();
        rule.by_set_pos = vec![-1];
      } else {
        rule.by_month_day = vec![day];
      }
    }
    rule.end = match (recurrence.maybe_count, recurrence.maybe_until) {
      (Some(count), _) => RuleEnd::Count(count),
      (None, Some(until)) => {
        let instant = jiff::Timestamp::from_millisecond(until.0).ok()?;
        RuleEnd::Until(CalendarTime::Time(WallTime::utc(instant)))
      },
      (None, None) => RuleEnd::Never,
    };
    Some(rule)
  }

  /// The meeting form of a rule ([`RecurrenceRule::from_meeting`] back): daily, weekly or monthly,
  /// the interval, plain weekdays and the end. `None` for a rule a meeting can't hold (another
  /// frequency, ordinal weekdays, other BYxxx parts than a monthly day, an end on a date without a
  /// time). The monthly day is the first occurrence's, so `BYMONTHDAY` is not carried over.
  /// `skips_holidays` is not part of a rule: it comes back `false`.
  pub fn to_meeting(&self) -> Option<MeetingRecurrence> {
    let frequency = match self.frequency {
      Frequency::Daily => RecurrenceFrequency::Daily,
      Frequency::Weekly => RecurrenceFrequency::Weekly,
      Frequency::Monthly => RecurrenceFrequency::Monthly,
      _ => return None,
    };
    let has_other_parts = !self.by_second.is_empty()
      || !self.by_minute.is_empty()
      || !self.by_hour.is_empty()
      || !self.by_year_day.is_empty()
      || !self.by_week_no.is_empty()
      || !self.by_month.is_empty()
      || !self.extra_parts.is_empty()
      || (self.frequency != Frequency::Monthly
        && (!self.by_month_day.is_empty() || !self.by_set_pos.is_empty()))
      || (self.frequency == Frequency::Monthly && !self.by_day.is_empty())
      || self.by_day.iter().any(|day| day.ordinal != 0);
    if has_other_parts {
      return None;
    }
    let (maybe_count, maybe_until) = match &self.end {
      RuleEnd::Never => (None, None),
      RuleEnd::Count(count) => (Some(*count), None),
      RuleEnd::Until(until) => {
        let instant = until.to_timestamp(&jiff::tz::TimeZone::UTC)?;
        (None, Some(teamcraft_proto::UnixMillis(instant.as_millisecond())))
      },
    };
    Some(MeetingRecurrence {
      frequency,
      interval: self.interval.max(1),
      weekdays: self
        .by_day
        .iter()
        .map(|day| weekday_to_proto(day.weekday))
        .collect(),
      maybe_count,
      maybe_until,
      skips_holidays: false,
    })
  }

  /// Moves the plain `BYDAY` weekdays by `days` (a series written next to a UTC `DTSTART` whose
  /// day in UTC differs from the organizer's: a meeting at 00:30 in Berlin is the evening before
  /// in UTC). Ordinal weekdays stay: they belong to monthly and yearly rules.
  pub fn shift_weekdays(&mut self, days: i64) {
    for day in &mut self.by_day {
      if day.ordinal == 0 {
        day.weekday = weekday_from_index(weekday_index(day.weekday) + days);
      }
    }
    self
      .by_day
      .sort_by_key(|day| (day.ordinal, weekday_index(day.weekday)));
    self.by_day.dedup();
  }

  /// Parses an `RRULE` value. Errors for a rule that can't mean anything (no or unknown FREQ, bad
  /// COUNT/UNTIL/INTERVAL, values out of range); parts this version doesn't evaluate are kept in
  /// [`RecurrenceRule::extra_parts`].
  pub fn parse(value: &str) -> Result<Self, RuleError> {
    let mut rule = Self::new(Frequency::Daily);
    let mut maybe_frequency = None;
    let mut maybe_count = None;
    let mut maybe_until = None;
    for (index, part) in value.split(';').filter(|part| !part.is_empty()).enumerate() {
      if index >= MAX_PARTS {
        return Err(RuleError::TooLong);
      }
      let (key, part_value) = part
        .split_once('=')
        .ok_or_else(|| RuleError::InvalidPart(part.to_owned()))?;
      let key = key.to_ascii_uppercase();
      let upper = part_value.to_ascii_uppercase();
      let invalid = || RuleError::InvalidPart(key.clone());
      match key.as_str() {
        "FREQ" => maybe_frequency = Some(frequency_from_text(&upper).ok_or_else(invalid)?),
        "INTERVAL" => rule.interval = positive(part_value).ok_or_else(invalid)?,
        "COUNT" => maybe_count = Some(positive(part_value).ok_or_else(invalid)?),
        "UNTIL" => maybe_until = Some(until_from_text(part_value).ok_or_else(invalid)?),
        "BYSECOND" => rule.by_second = numbers(part_value, 0, 60, false).ok_or_else(invalid)?,
        "BYMINUTE" => rule.by_minute = numbers(part_value, 0, 59, false).ok_or_else(invalid)?,
        "BYHOUR" => rule.by_hour = numbers(part_value, 0, 23, false).ok_or_else(invalid)?,
        "BYDAY" => rule.by_day = weekday_list(&upper).ok_or_else(invalid)?,
        "BYMONTHDAY" => rule.by_month_day = numbers(part_value, 1, 31, true).ok_or_else(invalid)?,
        "BYYEARDAY" => rule.by_year_day = numbers(part_value, 1, 366, true).ok_or_else(invalid)?,
        "BYWEEKNO" => rule.by_week_no = numbers(part_value, 1, 53, true).ok_or_else(invalid)?,
        "BYMONTH" => rule.by_month = numbers(part_value, 1, 12, false).ok_or_else(invalid)?,
        "BYSETPOS" => rule.by_set_pos = numbers(part_value, 1, 366, true).ok_or_else(invalid)?,
        "WKST" => rule.week_start = weekday_from_code(&upper).ok_or_else(invalid)?,
        _ => rule.extra_parts.push((key, part_value.to_owned())),
      }
    }
    rule.frequency = maybe_frequency.ok_or(RuleError::MissingFrequency)?;
    rule.end = match (maybe_count, maybe_until) {
      (Some(_), Some(_)) => return Err(RuleError::CountAndUntil),
      (Some(count), None) => RuleEnd::Count(count),
      (None, Some(until)) => RuleEnd::Until(until),
      (None, None) => RuleEnd::Never,
    };
    Ok(rule)
  }

  /// The `RRULE` value, parts in a fixed order.
  pub fn to_ical(&self) -> String {
    let mut parts = vec![format!("FREQ={}", frequency_text(self.frequency))];
    if self.interval > 1 {
      parts.push(format!("INTERVAL={}", self.interval));
    }
    match &self.end {
      RuleEnd::Never => {},
      RuleEnd::Count(count) => parts.push(format!("COUNT={count}")),
      RuleEnd::Until(until) => parts.push(format!("UNTIL={}", until_text(until))),
    }
    push_list(&mut parts, "BYMONTH", &self.by_month);
    push_list(&mut parts, "BYWEEKNO", &self.by_week_no);
    push_list(&mut parts, "BYYEARDAY", &self.by_year_day);
    push_list(&mut parts, "BYMONTHDAY", &self.by_month_day);
    if !self.by_day.is_empty() {
      let days: Vec<String> = self.by_day.iter().map(weekday_num_text).collect();
      parts.push(format!("BYDAY={}", days.join(",")));
    }
    push_list(&mut parts, "BYHOUR", &self.by_hour);
    push_list(&mut parts, "BYMINUTE", &self.by_minute);
    push_list(&mut parts, "BYSECOND", &self.by_second);
    push_list(&mut parts, "BYSETPOS", &self.by_set_pos);
    if self.week_start != Weekday::Monday {
      parts.push(format!("WKST={}", weekday_code(self.week_start)));
    }
    parts.extend(
      self
        .extra_parts
        .iter()
        .map(|(key, value)| format!("{key}={value}")),
    );
    parts.join(";")
  }

  /// Whether this version expands the rule. Parts it doesn't know and combinations RFC 5545 forbids
  /// ("MUST NOT") are kept but not expanded.
  pub fn is_expandable(&self) -> bool {
    let has_ordinals = self.by_day.iter().any(|day| day.ordinal != 0);
    let frequency = self.frequency;
    self.extra_parts.is_empty()
      && !(!self.by_week_no.is_empty() && frequency != Frequency::Yearly)
      && !(!self.by_year_day.is_empty()
        && matches!(
          frequency,
          Frequency::Daily | Frequency::Weekly | Frequency::Monthly
        ))
      && !(!self.by_month_day.is_empty() && frequency == Frequency::Weekly)
      && !(has_ordinals && !matches!(frequency, Frequency::Monthly | Frequency::Yearly))
      && !(has_ordinals && !self.by_week_no.is_empty())
  }

  pub fn maybe_count(&self) -> Option<u32> {
    match self.end {
      RuleEnd::Count(count) => Some(count),
      _ => None,
    }
  }
}

impl Budget {
  pub fn new(steps: u64) -> Self {
    Self { steps_left: steps }
  }

  pub fn charge(&mut self, steps: u64) -> Result<(), BudgetExhausted> {
    self.steps_left = self.steps_left.checked_sub(steps).ok_or(BudgetExhausted)?;
    Ok(())
  }
}

/// Lazily generates a rule's starts in increasing naive time, DTSTART first.
pub(crate) struct Expansion<'r> {
  rule: &'r RecurrenceRule,
  start: i64,
  is_date: bool,
  months: Vec<i64>,
  month_days: Vec<i64>,
  days: Vec<(i64, i64)>,
  hours: Vec<i64>,
  minutes: Vec<i64>,
  seconds: Vec<i64>,
  year_days: Vec<i64>,
  week_numbers: Vec<i64>,
  set_positions: Vec<i64>,
  week_start: i64,
  /// Period of index 0, in the unit of the frequency.
  base: i64,
  /// Next period to generate.
  period_index: i64,
  /// Inclusive naive upper bound, if any.
  maybe_until: Option<i64>,
  maybe_remaining: Option<u32>,
  buffer: Vec<i64>,
  position: usize,
  is_start_pending: bool,
  is_done: bool,
}

impl<'r> Expansion<'r> {
  /// `start` is DTSTART as naive seconds, `maybe_until` an inclusive naive upper bound. `None` if
  /// the rule can't be expanded exactly.
  pub(crate) fn new(
    rule: &'r RecurrenceRule,
    start: i64,
    is_date: bool,
    maybe_until: Option<i64>,
  ) -> Option<Self> {
    if !rule.is_expandable() {
      return None;
    }
    if is_date
      && (rule.frequency < Frequency::Daily
        || !rule.by_hour.is_empty()
        || !rule.by_minute.is_empty()
        || !rule.by_second.is_empty())
    {
      return None;
    }
    let day = start.div_euclid(DAY_SECONDS);
    let (year, month, month_day) = civil_from_days(day);
    let time = start.rem_euclid(DAY_SECONDS);
    let (hour, minute, second) = (time / 3600, time % 3600 / 60, time % 60);
    let mut months = widen(&rule.by_month);
    let mut month_days = widen(&rule.by_month_day);
    let mut days: Vec<(i64, i64)> = rule
      .by_day
      .iter()
      .map(|day| (i64::from(day.ordinal), weekday_index(day.weekday)))
      .collect();
    if rule.by_week_no.is_empty() && rule.by_year_day.is_empty() && month_days.is_empty() && days.is_empty() {
      match rule.frequency {
        Frequency::Yearly => {
          if months.is_empty() {
            months = vec![month];
          }
          month_days = vec![month_day];
        },
        Frequency::Monthly => month_days = vec![month_day],
        Frequency::Weekly => days = vec![(0, weekday_of_day(day))],
        _ => {},
      }
    }
    let or_default = |list: &[u8], value: i64, applies: bool| {
      if list.is_empty() && applies {
        vec![value]
      } else {
        widen(list)
      }
    };
    let week_start = weekday_index(rule.week_start);
    let base = match rule.frequency {
      Frequency::Yearly => year,
      Frequency::Monthly => year * 12 + month - 1,
      Frequency::Weekly => day - (weekday_of_day(day) - week_start).rem_euclid(7),
      Frequency::Daily => day,
      Frequency::Hourly => start - start.rem_euclid(3600),
      Frequency::Minutely => start - start.rem_euclid(60),
      Frequency::Secondly => start,
    };
    Some(Self {
      rule,
      start,
      is_date,
      months,
      month_days,
      days,
      hours: or_default(&rule.by_hour, hour, rule.frequency >= Frequency::Daily),
      minutes: or_default(&rule.by_minute, minute, rule.frequency >= Frequency::Hourly),
      seconds: or_default(&rule.by_second, second, rule.frequency >= Frequency::Minutely),
      year_days: widen(&rule.by_year_day),
      week_numbers: widen(&rule.by_week_no),
      set_positions: widen(&rule.by_set_pos),
      week_start,
      base,
      period_index: 0,
      maybe_until,
      maybe_remaining: rule.maybe_count(),
      buffer: Vec::new(),
      position: 0,
      is_start_pending: true,
      is_done: false,
    })
  }

  /// Jumps ahead to the period containing naive time `at`. Only rules without COUNT skip: counting
  /// needs every earlier instance.
  pub(crate) fn skip_to(&mut self, at: i64) {
    if self.maybe_remaining.is_some() {
      return;
    }
    let index = self.index_at(at);
    if index > self.period_index {
      self.period_index = index;
      self.buffer.clear();
      self.position = 0;
    }
  }

  /// The next start, or `None` when the rule is exhausted.
  pub(crate) fn next(&mut self, budget: &mut Budget) -> Result<Option<i64>, BudgetExhausted> {
    if self.is_start_pending {
      self.is_start_pending = false;
      // RFC 5545 §3.3.10: DTSTART always counts as the first occurrence.
      if let Some(remaining) = &mut self.maybe_remaining {
        if *remaining == 0 {
          self.is_done = true;
          return Ok(None);
        }
        *remaining -= 1;
      }
      return Ok(Some(self.start));
    }
    loop {
      if let Some(&candidate) = self.buffer.get(self.position) {
        self.position += 1;
        if candidate <= self.start {
          continue;
        }
        if self.maybe_until.is_some_and(|until| candidate > until) {
          self.is_done = true;
          self.buffer.clear();
          return Ok(None);
        }
        if let Some(remaining) = &mut self.maybe_remaining {
          if *remaining == 0 {
            self.is_done = true;
            return Ok(None);
          }
          *remaining -= 1;
        }
        return Ok(Some(candidate));
      }
      if self.is_done || self.maybe_remaining == Some(0) {
        self.is_done = true;
        return Ok(None);
      }
      budget.charge(1)?;
      let Some(period) = self.period_start(self.period_index) else {
        self.is_done = true;
        return Ok(None);
      };
      if self.maybe_until.is_some_and(|until| period > until) {
        self.is_done = true;
        return Ok(None);
      }
      self.buffer.clear();
      self.position = 0;
      let next = self.fill(period, budget)?;
      self.period_index = next.max(self.period_index + 1);
    }
  }

  /// Length of `interval` periods in the base unit (days for weekly and daily, seconds below).
  fn step(&self) -> i64 {
    let unit = match self.rule.frequency {
      Frequency::Weekly => 7,
      Frequency::Hourly => 3600,
      Frequency::Minutely => 60,
      _ => 1,
    };
    unit * i64::from(self.rule.interval.max(1))
  }

  /// First naive second of period `index`; `None` beyond year 9999.
  fn period_start(&self, index: i64) -> Option<i64> {
    let unit = self.base.checked_add(index.checked_mul(self.step())?)?;
    let start = match self.rule.frequency {
      Frequency::Yearly => {
        if unit > MAX_YEAR {
          return None;
        }
        days_from_civil(unit, 1, 1) * DAY_SECONDS
      },
      Frequency::Monthly => {
        let year = unit.div_euclid(12);
        if year > MAX_YEAR {
          return None;
        }
        days_from_civil(year, unit.rem_euclid(12) + 1, 1) * DAY_SECONDS
      },
      Frequency::Weekly | Frequency::Daily => unit.checked_mul(DAY_SECONDS)?,
      _ => unit,
    };
    (start < days_from_civil(MAX_YEAR + 1, 1, 1) * DAY_SECONDS).then_some(start)
  }

  /// Index of the period that contains naive time `at`.
  fn index_at(&self, at: i64) -> i64 {
    let unit = match self.rule.frequency {
      Frequency::Yearly => civil_from_days(at.div_euclid(DAY_SECONDS)).0,
      Frequency::Monthly => {
        let (year, month, _) = civil_from_days(at.div_euclid(DAY_SECONDS));
        year * 12 + month - 1
      },
      Frequency::Weekly | Frequency::Daily => at.div_euclid(DAY_SECONDS),
      _ => at,
    };
    (unit - self.base).div_euclid(self.step())
  }

  /// Index of the first period that starts at or after `at`.
  fn index_from(&self, at: i64) -> i64 {
    let index = self.index_at(at);
    match self.period_start(index) {
      Some(start) if start < at => index + 1,
      _ => index,
    }
  }

  /// Generates the candidates of the period starting at `period` into the buffer. Returns the
  /// index of the next period to look at.
  fn fill(&mut self, period: i64, budget: &mut Budget) -> Result<i64, BudgetExhausted> {
    let next = self.period_index + 1;
    let mut days: Vec<i64> = Vec::new();
    let first_day = period.div_euclid(DAY_SECONDS);
    match self.rule.frequency {
      Frequency::Yearly => {
        let (year, _, _) = civil_from_days(first_day);
        let months: Vec<i64> = if self.months.is_empty() {
          (1..=12).collect()
        } else {
          self.months.clone()
        };
        for month in months {
          self.month_candidates(year, month, &mut days, budget)?;
        }
      },
      Frequency::Monthly => {
        let (year, month, _) = civil_from_days(first_day);
        if self.months.is_empty() || self.months.contains(&month) {
          self.month_candidates(year, month, &mut days, budget)?;
        }
      },
      Frequency::Weekly => {
        for day in first_day..first_day + 7 {
          budget.charge(1)?;
          if self.day_matches(day) {
            days.push(day);
          }
        }
      },
      Frequency::Daily => {
        if self.day_matches(first_day) {
          days.push(first_day);
        }
      },
      Frequency::Hourly | Frequency::Minutely | Frequency::Secondly => {
        return self.fill_sub_daily(period, budget);
      },
    }
    for day in days {
      if self.is_date {
        budget.charge(1)?;
        self.buffer.push(day * DAY_SECONDS);
        continue;
      }
      for &hour in &self.hours {
        for &minute in &self.minutes {
          for &second in &self.seconds {
            budget.charge(1)?;
            self
              .buffer
              .push(day * DAY_SECONDS + hour * 3600 + minute * 60 + second);
          }
        }
      }
    }
    self.finish_period();
    Ok(next)
  }

  /// Hourly, minutely and secondly periods: one instant whose day and coarser fields are limits.
  /// Days, hours or minutes that don't match are skipped as a whole.
  fn fill_sub_daily(&mut self, period: i64, budget: &mut Budget) -> Result<i64, BudgetExhausted> {
    let next = self.period_index + 1;
    let day = period.div_euclid(DAY_SECONDS);
    if !self.day_matches(day) {
      return Ok(self.index_from((day + 1) * DAY_SECONDS).max(next));
    }
    let time = period.rem_euclid(DAY_SECONDS);
    let (hour, minute, second) = (time / 3600, time % 3600 / 60, time % 60);
    let hour_start = period - time % 3600;
    if !self.rule.by_hour.is_empty() && !self.hours.contains(&hour) {
      return Ok(self.index_from(hour_start + 3600).max(next));
    }
    let frequency = self.rule.frequency;
    let minutes: Vec<i64> = if frequency == Frequency::Hourly {
      self.minutes.clone()
    } else if self.rule.by_minute.is_empty() || self.minutes.contains(&minute) {
      vec![minute]
    } else {
      return Ok(self.index_from(hour_start + (minute + 1) * 60).max(next));
    };
    let seconds: Vec<i64> = if frequency == Frequency::Secondly {
      if !self.rule.by_second.is_empty() && !self.seconds.contains(&second) {
        return Ok(next);
      }
      vec![second]
    } else {
      self.seconds.clone()
    };
    for &minute in &minutes {
      for &second in &seconds {
        budget.charge(1)?;
        self.buffer.push(hour_start + minute * 60 + second);
      }
    }
    self.finish_period();
    Ok(next)
  }

  /// Sorts the candidates of a period and applies BYSETPOS.
  fn finish_period(&mut self) {
    self.buffer.sort_unstable();
    self.buffer.dedup();
    if self.set_positions.is_empty() {
      return;
    }
    let length = i64::try_from(self.buffer.len()).unwrap_or(i64::MAX);
    let mut selected: Vec<i64> = self
      .set_positions
      .iter()
      .filter_map(|&position| {
        let index = if position > 0 {
          position - 1
        } else {
          length + position
        };
        usize::try_from(index)
          .ok()
          .and_then(|index| self.buffer.get(index).copied())
      })
      .collect();
    selected.sort_unstable();
    selected.dedup();
    self.buffer = selected;
  }

  /// Matching days of one month (yearly and monthly rules).
  fn month_candidates(
    &self,
    year: i64,
    month: i64,
    out: &mut Vec<i64>,
    budget: &mut Budget,
  ) -> Result<(), BudgetExhausted> {
    let first = days_from_civil(year, month, 1);
    let length = days_in_month(year, month);
    let is_only_month_days = self.days.is_empty()
      && self.year_days.is_empty()
      && self.week_numbers.is_empty()
      && !self.month_days.is_empty();
    if is_only_month_days {
      // Direct: no need to look at every day.
      for &month_day in &self.month_days {
        budget.charge(1)?;
        let day = if month_day > 0 {
          month_day
        } else {
          length + month_day + 1
        };
        // Days the month doesn't have (30 February, the 31st of short months) are skipped.
        if (1..=length).contains(&day) {
          out.push(first + day - 1);
        }
      }
      out.sort_unstable();
      return Ok(());
    }
    for day in first..first + length {
      budget.charge(1)?;
      if self.day_matches(day) {
        out.push(day);
      }
    }
    Ok(())
  }

  /// Whether a day passes all date-level BYxxx parts.
  fn day_matches(&self, day: i64) -> bool {
    let (year, month, month_day) = civil_from_days(day);
    if !self.months.is_empty() && !self.months.contains(&month) {
      return false;
    }
    if !self.month_days.is_empty() {
      let length = days_in_month(year, month);
      if !self.month_days.contains(&month_day) && !self.month_days.contains(&(month_day - length - 1)) {
        return false;
      }
    }
    if !self.year_days.is_empty() {
      let year_day = day - days_from_civil(year, 1, 1) + 1;
      let length = if is_leap(year) { 366 } else { 365 };
      if !self.year_days.contains(&year_day) && !self.year_days.contains(&(year_day - length - 1)) {
        return false;
      }
    }
    if !self.week_numbers.is_empty() {
      let (number, weeks) = week_number(day, year, self.week_start);
      if !self.week_numbers.contains(&number) && !self.week_numbers.contains(&(number - weeks - 1)) {
        return false;
      }
    }
    if !self.days.is_empty() {
      let weekday = weekday_of_day(day);
      // Ordinals count within the month for monthly rules and yearly rules with BYMONTH, otherwise
      // within the year.
      let (first, last) = if self.rule.frequency == Frequency::Monthly
        || (self.rule.frequency == Frequency::Yearly && !self.rule.by_month.is_empty())
      {
        let first = days_from_civil(year, month, 1);
        (first, first + days_in_month(year, month) - 1)
      } else {
        (days_from_civil(year, 1, 1), days_from_civil(year, 12, 31))
      };
      let is_match = self.days.iter().any(|&(ordinal, wanted)| {
        wanted == weekday
          && match ordinal {
            0 => true,
            n if n > 0 => (day - first) / 7 + 1 == n,
            n => (last - day) / 7 + 1 == -n,
          }
      });
      if !is_match {
        return false;
      }
    }
    true
  }
}

/// A wire weekday as a civil one; `None` for one this version doesn't know.
pub fn weekday_from_proto(weekday: &WeekdayProto) -> Option<Weekday> {
  Some(match weekday {
    WeekdayProto::Monday => Weekday::Monday,
    WeekdayProto::Tuesday => Weekday::Tuesday,
    WeekdayProto::Wednesday => Weekday::Wednesday,
    WeekdayProto::Thursday => Weekday::Thursday,
    WeekdayProto::Friday => Weekday::Friday,
    WeekdayProto::Saturday => Weekday::Saturday,
    WeekdayProto::Sunday => Weekday::Sunday,
    WeekdayProto::Unknown(_) => return None,
  })
}

/// A civil weekday on the wire.
pub fn weekday_to_proto(weekday: Weekday) -> WeekdayProto {
  match weekday {
    Weekday::Monday => WeekdayProto::Monday,
    Weekday::Tuesday => WeekdayProto::Tuesday,
    Weekday::Wednesday => WeekdayProto::Wednesday,
    Weekday::Thursday => WeekdayProto::Thursday,
    Weekday::Friday => WeekdayProto::Friday,
    Weekday::Saturday => WeekdayProto::Saturday,
    Weekday::Sunday => WeekdayProto::Sunday,
  }
}

fn widen<T: Copy + Into<i64>>(values: &[T]) -> Vec<i64> {
  values.iter().map(|value| (*value).into()).collect()
}

/// First day of week 1 of `year`: the first week (starting on `week_start`) with at least four
/// days in that year.
fn week_one(year: i64, week_start: i64) -> i64 {
  let january_first = days_from_civil(year, 1, 1);
  let first_week_start = january_first - (weekday_of_day(january_first) - week_start).rem_euclid(7);
  if january_first - first_week_start <= 3 {
    first_week_start
  } else {
    first_week_start + 7
  }
}

/// Week number of `day` (in calendar `year`) and the number of weeks of its week-numbering year.
fn week_number(day: i64, year: i64, week_start: i64) -> (i64, i64) {
  let week_year = if day < week_one(year, week_start) {
    year - 1
  } else if day >= week_one(year + 1, week_start) {
    year + 1
  } else {
    year
  };
  let first = week_one(week_year, week_start);
  let weeks = (week_one(week_year + 1, week_start) - first) / 7;
  ((day - first) / 7 + 1, weeks)
}

fn frequency_from_text(text: &str) -> Option<Frequency> {
  Some(match text {
    "SECONDLY" => Frequency::Secondly,
    "MINUTELY" => Frequency::Minutely,
    "HOURLY" => Frequency::Hourly,
    "DAILY" => Frequency::Daily,
    "WEEKLY" => Frequency::Weekly,
    "MONTHLY" => Frequency::Monthly,
    "YEARLY" => Frequency::Yearly,
    _ => return None,
  })
}

fn frequency_text(frequency: Frequency) -> &'static str {
  match frequency {
    Frequency::Secondly => "SECONDLY",
    Frequency::Minutely => "MINUTELY",
    Frequency::Hourly => "HOURLY",
    Frequency::Daily => "DAILY",
    Frequency::Weekly => "WEEKLY",
    Frequency::Monthly => "MONTHLY",
    Frequency::Yearly => "YEARLY",
  }
}

fn weekday_from_code(code: &str) -> Option<Weekday> {
  Some(weekday_from_index(match code {
    "MO" => 0,
    "TU" => 1,
    "WE" => 2,
    "TH" => 3,
    "FR" => 4,
    "SA" => 5,
    "SU" => 6,
    _ => return None,
  }))
}

pub(crate) fn weekday_code(weekday: Weekday) -> &'static str {
  match weekday {
    Weekday::Monday => "MO",
    Weekday::Tuesday => "TU",
    Weekday::Wednesday => "WE",
    Weekday::Thursday => "TH",
    Weekday::Friday => "FR",
    Weekday::Saturday => "SA",
    Weekday::Sunday => "SU",
  }
}

fn weekday_num_text(day: &WeekdayNum) -> String {
  if day.ordinal == 0 {
    weekday_code(day.weekday).to_owned()
  } else {
    format!("{}{}", day.ordinal, weekday_code(day.weekday))
  }
}

fn positive(value: &str) -> Option<u32> {
  value.parse::<u32>().ok().filter(|number| *number > 0)
}

/// A comma-separated number list in `min..=max`, negated values allowed when `is_signed`; sorted
/// and without duplicates.
fn numbers<T: TryFrom<i64> + Ord>(value: &str, min: i64, max: i64, is_signed: bool) -> Option<Vec<T>> {
  let mut out = Vec::new();
  for item in value.split(',') {
    if out.len() >= MAX_LIST {
      return None;
    }
    let (sign, digits) = split_sign(item, is_signed)?;
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
      return None;
    }
    let number: i64 = digits.parse().ok()?;
    if number < min || number > max {
      return None;
    }
    out.push(T::try_from(sign * number).ok()?);
  }
  out.sort_unstable();
  out.dedup();
  Some(out)
}

fn split_sign(item: &str, is_signed: bool) -> Option<(i64, &str)> {
  match item.as_bytes().first() {
    Some(b'-') if is_signed => Some((-1, &item[1..])),
    Some(b'+') if is_signed => Some((1, &item[1..])),
    Some(b'-' | b'+') => None,
    _ => Some((1, item)),
  }
}

fn weekday_list(value: &str) -> Option<Vec<WeekdayNum>> {
  let mut out: Vec<WeekdayNum> = Vec::new();
  for item in value.split(',') {
    if out.len() >= MAX_LIST || item.len() < 2 || !item.is_ascii() {
      return None;
    }
    let (prefix, code) = item.split_at(item.len() - 2);
    let weekday = weekday_from_code(code)?;
    let ordinal = if prefix.is_empty() {
      0
    } else {
      let (sign, digits) = split_sign(prefix, true)?;
      if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
      }
      let number: i8 = digits.parse().ok()?;
      if !(1..=53).contains(&number) {
        return None;
      }
      i8::try_from(sign).ok()? * number
    };
    let entry = WeekdayNum { ordinal, weekday };
    if !out.contains(&entry) {
      out.push(entry);
    }
  }
  Some(out)
}

fn until_from_text(value: &str) -> Option<CalendarTime> {
  if let Some(date) = parse_date(value) {
    return Some(CalendarTime::Date(date));
  }
  let (local, is_utc) = parse_date_time(value)?;
  let zone = if is_utc {
    TimeZoneRef::Utc
  } else {
    TimeZoneRef::Floating
  };
  Some(CalendarTime::Time(WallTime::new(local, zone)))
}

/// UNTIL as text: a date, or a time; a zoned time can't be written in a rule and goes as UTC of
/// its wall clock in that zone.
fn until_text(until: &CalendarTime) -> String {
  match until {
    CalendarTime::Date(date) => format_date(*date),
    CalendarTime::Time(wall) => match &wall.zone {
      TimeZoneRef::Utc => format_date_time(wall.local, true),
      TimeZoneRef::Floating => format_date_time(wall.local, false),
      TimeZoneRef::Named(_) => match wall.to_timestamp(&jiff::tz::TimeZone::UTC) {
        Some(instant) => format_date_time(jiff::tz::TimeZone::UTC.to_datetime(instant), true),
        None => format_date_time(wall.local, false),
      },
    },
  }
}

fn push_list<T: std::fmt::Display>(parts: &mut Vec<String>, name: &str, values: &[T]) {
  if values.is_empty() {
    return;
  }
  let values: Vec<String> = values.iter().map(ToString::to_string).collect();
  parts.push(format!("{name}={}", values.join(",")));
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;

  use super::*;
  use crate::calendar::time::{naive_seconds, naive_to_datetime};

  mod meeting_form {
    use teamcraft_proto::UnixMillis;

    use super::*;

    #[test]
    fn meeting_rules_round_trip_through_the_rule() {
      let first = date(2030, 1, 7).at(9, 0, 0, 0);
      for recurrence in [
        meeting(RecurrenceFrequency::Daily, 1, &[], None, None),
        meeting(
          RecurrenceFrequency::Weekly,
          2,
          &[WeekdayProto::Monday, WeekdayProto::Thursday],
          Some(6),
          None,
        ),
        meeting(
          RecurrenceFrequency::Daily,
          1,
          &[
            WeekdayProto::Monday,
            WeekdayProto::Tuesday,
            WeekdayProto::Wednesday,
            WeekdayProto::Thursday,
            WeekdayProto::Friday,
          ],
          None,
          Some(UnixMillis(1_924_991_999_000)),
        ),
        meeting(RecurrenceFrequency::Monthly, 3, &[], Some(4), None),
      ] {
        let rule = RecurrenceRule::from_meeting(&recurrence, first).unwrap();
        let again = RecurrenceRule::parse(&rule.to_ical()).unwrap();
        assert_eq!(again.to_meeting(), Some(recurrence.clone()), "{}", rule.to_ical());
      }
    }

    #[test]
    fn rules_a_meeting_cant_hold_are_refused() {
      for text in [
        "FREQ=YEARLY",
        "FREQ=MONTHLY;BYDAY=2TU",
        "FREQ=WEEKLY;BYHOUR=9",
        "FREQ=DAILY;X-NAME=1",
      ] {
        assert_eq!(RecurrenceRule::parse(text).unwrap().to_meeting(), None, "{text}");
      }
    }

    #[test]
    fn weekdays_move_with_the_day_and_wrap() {
      let mut rule = RecurrenceRule::parse("FREQ=WEEKLY;BYDAY=MO,WE,SU").unwrap();
      rule.shift_weekdays(-1);
      assert_eq!(rule.to_ical(), "FREQ=WEEKLY;BYDAY=TU,SA,SU");
      let mut ordinal = RecurrenceRule::parse("FREQ=MONTHLY;BYDAY=-1FR").unwrap();
      ordinal.shift_weekdays(1);
      assert_eq!(ordinal.to_ical(), "FREQ=MONTHLY;BYDAY=-1FR");
    }

    fn meeting(
      frequency: RecurrenceFrequency,
      interval: u32,
      weekdays: &[WeekdayProto],
      maybe_count: Option<u32>,
      maybe_until: Option<UnixMillis>,
    ) -> MeetingRecurrence {
      MeetingRecurrence {
        frequency,
        interval,
        weekdays: weekdays.to_vec(),
        maybe_count,
        maybe_until,
        skips_holidays: false,
      }
    }
  }

  mod text_form {
    use super::*;

    #[test]
    fn rules_round_trip() {
      for text in [
        "FREQ=DAILY",
        "FREQ=WEEKLY;INTERVAL=2;COUNT=10;BYDAY=MO,TH",
        "FREQ=MONTHLY;UNTIL=20271231T235959Z;BYDAY=-1FR",
        "FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1",
        "FREQ=YEARLY;BYMONTH=3;BYDAY=2SU;WKST=SU",
        "FREQ=MONTHLY;RSCALE=GREGORIAN;SKIP=FORWARD",
      ] {
        let rule = RecurrenceRule::parse(text).unwrap();
        assert_eq!(rule.to_ical(), text);
      }
    }

    #[test]
    fn invalid_rules_are_refused() {
      for text in [
        "",
        "INTERVAL=2",
        "FREQ=FORTNIGHTLY",
        "FREQ=DAILY;COUNT=0",
        "FREQ=DAILY;COUNT=2;UNTIL=20260101",
        "FREQ=DAILY;INTERVAL=-1",
        "FREQ=MONTHLY;BYMONTHDAY=32",
        "FREQ=MONTHLY;BYMONTHDAY=+-1",
        "FREQ=WEEKLY;BYDAY=XX",
        "FREQ=MONTHLY;BYDAY=99MO",
        "FREQ=DAILY;UNTIL=tomorrow",
        "FREQ=DAILY;BYHOUR=24",
        "FREQ",
      ] {
        assert!(RecurrenceRule::parse(text).is_err(), "{text}");
      }
      let long = format!("FREQ=DAILY{}", ";X-A=1".repeat(40));
      assert_eq!(RecurrenceRule::parse(&long), Err(RuleError::TooLong));
    }

    #[test]
    fn unknown_parts_are_kept_but_not_expanded() {
      let rule = RecurrenceRule::parse("FREQ=DAILY;X-NAME=a").unwrap();
      assert!(!rule.is_expandable());
      assert_eq!(rule.extra_parts, vec![("X-NAME".to_owned(), "a".to_owned())]);
    }

    #[test]
    fn every_working_day_writes_the_days_out() {
      let rule = RecurrenceRule::every_working_day(&[
        Weekday::Friday,
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
      ])
      .unwrap();
      assert_eq!(rule.to_ical(), "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR");
      let four_days = RecurrenceRule::every_working_day(&[
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
      ])
      .unwrap();
      assert_eq!(four_days.to_ical(), "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH");
      assert!(RecurrenceRule::every_working_day(&[]).is_none());
    }
  }

  /// Examples of RFC 5545 §3.8.5.3, in floating time.
  mod rfc_examples {
    use super::*;

    #[test]
    fn monthly_on_the_first_and_last_day() {
      assert_eq!(
        expand(
          "FREQ=MONTHLY;COUNT=6;BYMONTHDAY=1,-1",
          date(1997, 9, 30).at(9, 0, 0, 0),
          10
        ),
        dates(&[
          (1997, 9, 30),
          (1997, 10, 1),
          (1997, 10, 31),
          (1997, 11, 1),
          (1997, 11, 30),
          (1997, 12, 1)
        ])
      );
    }

    #[test]
    fn the_last_work_day_of_the_month_with_bysetpos() {
      assert_eq!(
        expand(
          "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
          date(1997, 9, 30).at(9, 0, 0, 0),
          4
        ),
        dates(&[(1997, 9, 30), (1997, 10, 31), (1997, 11, 28), (1997, 12, 31)])
      );
    }

    #[test]
    fn the_third_instance_of_tuesday_to_thursday() {
      assert_eq!(
        expand(
          "FREQ=MONTHLY;COUNT=3;BYDAY=TU,WE,TH;BYSETPOS=3",
          date(1997, 9, 4).at(9, 0, 0, 0),
          10
        ),
        dates(&[(1997, 9, 4), (1997, 10, 7), (1997, 11, 6)])
      );
    }

    #[test]
    fn the_second_to_last_monday() {
      assert_eq!(
        expand(
          "FREQ=MONTHLY;COUNT=6;BYDAY=-2MO",
          date(1997, 9, 22).at(9, 0, 0, 0),
          10
        ),
        dates(&[
          (1997, 9, 22),
          (1997, 10, 20),
          (1997, 11, 17),
          (1997, 12, 22),
          (1998, 1, 19),
          (1998, 2, 16)
        ])
      );
    }

    #[test]
    fn every_friday_the_13th() {
      let found = expand(
        "FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13",
        date(1997, 9, 2).at(9, 0, 0, 0),
        5,
      );
      // DTSTART is the first instance even though it's no Friday the 13th.
      assert_eq!(
        found,
        dates(&[
          (1997, 9, 2),
          (1998, 2, 13),
          (1998, 3, 13),
          (1998, 11, 13),
          (1999, 8, 13)
        ])
      );
    }

    #[test]
    fn monthly_on_the_31st_skips_short_months() {
      assert_eq!(
        expand("FREQ=MONTHLY;COUNT=4", date(2026, 1, 31).at(10, 0, 0, 0), 10),
        dates(&[(2026, 1, 31), (2026, 3, 31), (2026, 5, 31), (2026, 7, 31)])
      );
    }

    #[test]
    fn yearly_in_week_20() {
      assert_eq!(
        expand(
          "FREQ=YEARLY;BYWEEKNO=20;BYDAY=MO",
          date(1997, 5, 12).at(9, 0, 0, 0),
          3
        ),
        dates(&[(1997, 5, 12), (1998, 5, 11), (1999, 5, 17)])
      );
    }

    #[test]
    fn every_other_week_with_week_start_sunday() {
      assert_eq!(
        expand(
          "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
          date(1997, 8, 5).at(9, 0, 0, 0),
          10
        ),
        dates(&[(1997, 8, 5), (1997, 8, 17), (1997, 8, 19), (1997, 8, 31)])
      );
    }

    #[test]
    fn every_twenty_minutes_from_nine_to_ten() {
      let found = expand_times(
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0,20,40",
        date(1997, 9, 2).at(9, 0, 0, 0),
        4,
      );
      assert_eq!(
        found,
        vec![
          date(1997, 9, 2).at(9, 0, 0, 0),
          date(1997, 9, 2).at(9, 20, 0, 0),
          date(1997, 9, 2).at(9, 40, 0, 0),
          date(1997, 9, 3).at(9, 0, 0, 0),
        ]
      );
    }
  }

  mod limits {
    use super::*;

    #[test]
    fn a_rule_that_never_matches_stops_at_the_budget() {
      let rule = RecurrenceRule::parse("FREQ=DAILY;INTERVAL=7;BYDAY=TU").unwrap();
      let start = naive_seconds(date(2026, 11, 2).at(9, 0, 0, 0));
      let mut expansion = Expansion::new(&rule, start, false, None).unwrap();
      let mut budget = Budget::new(1_000);
      assert_eq!(expansion.next(&mut budget), Ok(Some(start)));
      assert_eq!(expansion.next(&mut budget), Err(BudgetExhausted));
    }

    #[test]
    fn expansion_ends_in_year_9999() {
      let rule = RecurrenceRule::parse("FREQ=YEARLY").unwrap();
      let start = naive_seconds(date(9998, 1, 1).at(0, 0, 0, 0));
      let mut expansion = Expansion::new(&rule, start, false, None).unwrap();
      let mut budget = Budget::new(1_000);
      assert!(expansion.next(&mut budget).unwrap().is_some());
      assert!(expansion.next(&mut budget).unwrap().is_some());
      assert_eq!(expansion.next(&mut budget), Ok(None));
    }

    #[test]
    fn forbidden_combinations_are_not_expanded() {
      for text in [
        "FREQ=WEEKLY;BYMONTHDAY=1",
        "FREQ=DAILY;BYDAY=1MO",
        "FREQ=MONTHLY;BYWEEKNO=1",
      ] {
        let rule = RecurrenceRule::parse(text).unwrap();
        assert!(!rule.is_expandable(), "{text}");
      }
    }
  }

  mod meetings {
    use teamcraft_proto::UnixMillis;

    use super::*;

    #[test]
    fn a_monthly_meeting_late_in_the_month_clamps_to_the_last_day() {
      let first = date(2026, 1, 31).at(10, 0, 0, 0);
      let rule =
        RecurrenceRule::from_meeting(&meeting(RecurrenceFrequency::Monthly, Some(4)), first).unwrap();
      assert_eq!(
        rule.to_ical(),
        "FREQ=MONTHLY;COUNT=4;BYMONTHDAY=28,29,30,31;BYSETPOS=-1"
      );
      assert_eq!(
        expand(&rule.to_ical(), first, 10),
        dates(&[(2026, 1, 31), (2026, 2, 28), (2026, 3, 31), (2026, 4, 30)])
      );
    }

    #[test]
    fn work_days_become_byday_and_until_utc() {
      let mut recurrence = meeting(RecurrenceFrequency::Daily, None);
      recurrence.weekdays = vec![
        WeekdayProto::Friday,
        WeekdayProto::Monday,
        WeekdayProto::Unknown("x".into()),
      ];
      recurrence.maybe_until = Some(UnixMillis(1_798_761_600_000));
      let rule = RecurrenceRule::from_meeting(&recurrence, date(2026, 11, 2).at(9, 0, 0, 0)).unwrap();
      assert_eq!(rule.to_ical(), "FREQ=DAILY;UNTIL=20270101T000000Z;BYDAY=MO,FR");
    }

    #[test]
    fn an_unknown_frequency_has_no_rule() {
      let recurrence = meeting(RecurrenceFrequency::Unknown("hourly".into()), None);
      assert!(RecurrenceRule::from_meeting(&recurrence, date(2026, 1, 1).at(0, 0, 0, 0)).is_none());
    }

    fn meeting(frequency: RecurrenceFrequency, maybe_count: Option<u32>) -> MeetingRecurrence {
      MeetingRecurrence {
        frequency,
        interval: 1,
        weekdays: Vec::new(),
        maybe_count,
        maybe_until: None,
        skips_holidays: false,
      }
    }
  }

  fn expand(text: &str, start: DateTime, limit: usize) -> Vec<jiff::civil::Date> {
    expand_times(text, start, limit)
      .into_iter()
      .map(|time| time.date())
      .collect()
  }

  fn expand_times(text: &str, start: DateTime, limit: usize) -> Vec<DateTime> {
    let rule = RecurrenceRule::parse(text).unwrap();
    let mut expansion = Expansion::new(&rule, naive_seconds(start), false, None).unwrap();
    let mut budget = Budget::new(1_000_000);
    let mut out = Vec::new();
    while out.len() < limit {
      match expansion.next(&mut budget).unwrap() {
        Some(naive) => out.push(naive_to_datetime(naive).unwrap()),
        None => break,
      }
    }
    out
  }

  fn dates(list: &[(i16, i8, i8)]) -> Vec<jiff::civil::Date> {
    list
      .iter()
      .map(|(year, month, day)| date(*year, *month, *day))
      .collect()
  }
}
