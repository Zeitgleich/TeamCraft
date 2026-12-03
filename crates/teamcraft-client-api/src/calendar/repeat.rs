//! The editor's repeat menu (docs/calendar.md §10.2): the presets (does not repeat, every working
//! day, daily, weekly, monthly, yearly) and "Custom…" with every n days/weeks/months/years, the
//! days of the week and the end. Rules come and go as `RRULE` text ([`super::view::EntryDraft`]);
//! a rule the form can't show (imported, written through CalDAV) reads as "Custom" without a form
//! and is kept unless the user picks something else.

use jiff::civil::{Date, Time, Weekday};
use serde::{Deserialize, Serialize};
use teamcraft_proto::Weekday as WeekdayProto;
use thiserror::Error;

use super::rrule::{Frequency, RecurrenceRule, RuleEnd, WeekdayNum, weekday_from_proto, weekday_to_proto};
use super::time::{CalendarTime, TimeZoneRef, WallTime, ZoneName};

/// Largest "every n" the form takes.
pub const MAX_REPEAT_INTERVAL: u32 = 999;
/// Largest "after n times" the form takes.
pub const MAX_REPEAT_COUNT: u32 = 1_000;

/// A choice of the repeat menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatPreset {
  Never,
  /// The user's work days (§10.4), written out as `BYDAY`.
  EveryWorkingDay,
  Daily,
  Weekly,
  Monthly,
  Yearly,
  Custom,
}

/// The period of a custom rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatFrequency {
  Daily,
  Weekly,
  Monthly,
  Yearly,
}

/// When a custom rule ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepeatEnd {
  Never,
  AfterCount {
    count: u32,
  },
  /// The last day an occurrence may start on (`YYYY-MM-DD`, inclusive).
  OnDay {
    day: String,
  },
}

/// "Custom…": every `interval` periods, on `weekdays` (weekly only; empty: the start's day).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatCustom {
  pub frequency: RepeatFrequency,
  pub interval: u32,
  #[serde(default)]
  pub weekdays: Vec<WeekdayProto>,
  pub end: RepeatEnd,
}

/// What the menu shows for a rule: the preset, and the custom form when the rule fits it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatView {
  pub preset: RepeatPreset,
  /// `None` for a rule the form can't show: it is kept as it is.
  #[serde(rename = "custom", default, skip_serializing_if = "Option::is_none")]
  pub maybe_custom: Option<RepeatCustom>,
}

/// Why a custom rule can't be written, at the repeat field (forms.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum RepeatProblem {
  #[error("the interval is out of range")]
  InvalidInterval,
  #[error("the count is out of range")]
  InvalidCount,
  #[error("the end day doesn't parse")]
  InvalidEndDay,
  #[error("no work day is set")]
  NoWorkDays,
}

/// The menu's view of `maybe_rule` for a user with `work_days`.
pub fn repeat_view(maybe_rule: Option<&str>, work_days: &[Weekday]) -> RepeatView {
  let Some(text) = maybe_rule.filter(|text| !text.trim().is_empty()) else {
    return RepeatView {
      preset: RepeatPreset::Never,
      maybe_custom: None,
    };
  };
  let Ok(rule) = RecurrenceRule::parse(text) else {
    return RepeatView {
      preset: RepeatPreset::Custom,
      maybe_custom: None,
    };
  };
  let maybe_custom = custom_of(&rule);
  RepeatView {
    preset: preset_of(&rule, work_days),
    maybe_custom,
  }
}

/// The rule of a preset; `Ok(None)` for "does not repeat". `Custom` has no rule of its own: the
/// caller writes [`custom_rule`] or keeps the rule it has.
pub fn preset_rule(preset: RepeatPreset, work_days: &[Weekday]) -> Result<Option<String>, RepeatProblem> {
  let rule = match preset {
    RepeatPreset::Never | RepeatPreset::Custom => return Ok(None),
    RepeatPreset::EveryWorkingDay => {
      RecurrenceRule::every_working_day(work_days).ok_or(RepeatProblem::NoWorkDays)?
    },
    RepeatPreset::Daily => RecurrenceRule::new(Frequency::Daily),
    RepeatPreset::Weekly => RecurrenceRule::new(Frequency::Weekly),
    RepeatPreset::Monthly => RecurrenceRule::new(Frequency::Monthly),
    RepeatPreset::Yearly => RecurrenceRule::new(Frequency::Yearly),
  };
  Ok(Some(rule.to_ical()))
}

/// The rule of a custom form. An end day is the last day's end in `maybe_zone` for timed entries
/// (`None`: floating), the date itself for all-day ones.
pub fn custom_rule(
  custom: &RepeatCustom,
  is_all_day: bool,
  maybe_zone: Option<&str>,
) -> Result<String, RepeatProblem> {
  if !(1..=MAX_REPEAT_INTERVAL).contains(&custom.interval) {
    return Err(RepeatProblem::InvalidInterval);
  }
  let mut rule = RecurrenceRule::new(match custom.frequency {
    RepeatFrequency::Daily => Frequency::Daily,
    RepeatFrequency::Weekly => Frequency::Weekly,
    RepeatFrequency::Monthly => Frequency::Monthly,
    RepeatFrequency::Yearly => Frequency::Yearly,
  });
  rule.interval = custom.interval;
  if custom.frequency == RepeatFrequency::Weekly {
    let mut days: Vec<Weekday> = custom.weekdays.iter().filter_map(weekday_from_proto).collect();
    days.sort_by_key(|day| day.to_monday_zero_offset());
    days.dedup();
    rule.by_day = days
      .into_iter()
      .map(|weekday| WeekdayNum { ordinal: 0, weekday })
      .collect();
  }
  rule.end = match &custom.end {
    RepeatEnd::Never => RuleEnd::Never,
    RepeatEnd::AfterCount { count } if (1..=MAX_REPEAT_COUNT).contains(count) => RuleEnd::Count(*count),
    RepeatEnd::AfterCount { .. } => return Err(RepeatProblem::InvalidCount),
    RepeatEnd::OnDay { day } => {
      let date: Date = day.parse().map_err(|_| RepeatProblem::InvalidEndDay)?;
      RuleEnd::Until(until_of(date, is_all_day, maybe_zone))
    },
  };
  Ok(rule.to_ical())
}

fn until_of(date: Date, is_all_day: bool, maybe_zone: Option<&str>) -> CalendarTime {
  if is_all_day {
    return CalendarTime::Date(date);
  }
  let zone = match maybe_zone {
    Some("UTC") => TimeZoneRef::Utc,
    Some(name) => ZoneName::iana(name).map_or(TimeZoneRef::Floating, TimeZoneRef::Named),
    None => TimeZoneRef::Floating,
  };
  CalendarTime::Time(WallTime::new(
    date.to_datetime(Time::constant(23, 59, 59, 0)),
    zone,
  ))
}

fn preset_of(rule: &RecurrenceRule, work_days: &[Weekday]) -> RepeatPreset {
  let is_plain = rule.interval == 1 && rule.end == RuleEnd::Never && has_only_by_day(rule);
  if !is_plain {
    return RepeatPreset::Custom;
  }
  match (rule.frequency, rule.by_day.is_empty()) {
    (Frequency::Daily, true) => RepeatPreset::Daily,
    (Frequency::Weekly, true) => RepeatPreset::Weekly,
    (Frequency::Monthly, true) => RepeatPreset::Monthly,
    (Frequency::Yearly, true) => RepeatPreset::Yearly,
    (Frequency::Weekly, false)
      if RecurrenceRule::every_working_day(work_days)
        .is_some_and(|working| working.by_day == rule.by_day) =>
    {
      RepeatPreset::EveryWorkingDay
    },
    _ => RepeatPreset::Custom,
  }
}

/// The custom form of a rule, when it says no more than the form can.
fn custom_of(rule: &RecurrenceRule) -> Option<RepeatCustom> {
  let frequency = match rule.frequency {
    Frequency::Daily => RepeatFrequency::Daily,
    Frequency::Weekly => RepeatFrequency::Weekly,
    Frequency::Monthly => RepeatFrequency::Monthly,
    Frequency::Yearly => RepeatFrequency::Yearly,
    _ => return None,
  };
  let is_weekly_days = rule.by_day.iter().all(|day| day.ordinal == 0) && frequency == RepeatFrequency::Weekly;
  if !has_only_by_day(rule) || (!rule.by_day.is_empty() && !is_weekly_days) {
    return None;
  }
  let end = match &rule.end {
    RuleEnd::Never => RepeatEnd::Never,
    RuleEnd::Count(count) => RepeatEnd::AfterCount { count: *count },
    RuleEnd::Until(CalendarTime::Date(date)) => RepeatEnd::OnDay {
      day: date.to_string(),
    },
    RuleEnd::Until(CalendarTime::Time(wall)) => RepeatEnd::OnDay {
      day: wall.local.date().to_string(),
    },
  };
  Some(RepeatCustom {
    frequency,
    interval: rule.interval,
    weekdays: rule
      .by_day
      .iter()
      .map(|day| weekday_to_proto(day.weekday))
      .collect(),
    end,
  })
}

/// No BYxxx part besides `BYDAY`, no parts this version keeps without reading.
fn has_only_by_day(rule: &RecurrenceRule) -> bool {
  rule.by_second.is_empty()
    && rule.by_minute.is_empty()
    && rule.by_hour.is_empty()
    && rule.by_month_day.is_empty()
    && rule.by_year_day.is_empty()
    && rule.by_week_no.is_empty()
    && rule.by_month.is_empty()
    && rule.by_set_pos.is_empty()
    && rule.extra_parts.is_empty()
}

#[cfg(test)]
mod tests {
  use super::*;

  const WORK_DAYS: [Weekday; 5] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
  ];

  mod presets {
    use super::*;

    #[test]
    fn every_preset_reads_back_as_itself() {
      for preset in [
        RepeatPreset::EveryWorkingDay,
        RepeatPreset::Daily,
        RepeatPreset::Weekly,
        RepeatPreset::Monthly,
        RepeatPreset::Yearly,
      ] {
        let rule = preset_rule(preset, &WORK_DAYS).unwrap().unwrap();
        assert_eq!(repeat_view(Some(&rule), &WORK_DAYS).preset, preset, "{rule}");
      }
    }

    #[test]
    fn working_days_are_written_out() {
      let rule = preset_rule(RepeatPreset::EveryWorkingDay, &WORK_DAYS).unwrap();
      assert_eq!(rule.as_deref(), Some("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"));
    }

    #[test]
    fn working_days_of_another_setting_read_as_custom() {
      let view = repeat_view(Some("FREQ=WEEKLY;BYDAY=MO,TU"), &WORK_DAYS);
      assert_eq!(view.preset, RepeatPreset::Custom);
      assert_eq!(
        view.maybe_custom.unwrap().weekdays,
        vec![WeekdayProto::Monday, WeekdayProto::Tuesday]
      );
    }

    #[test]
    fn no_work_days_is_refused() {
      assert_eq!(
        preset_rule(RepeatPreset::EveryWorkingDay, &[]),
        Err(RepeatProblem::NoWorkDays)
      );
    }

    #[test]
    fn never_and_empty_mean_no_rule() {
      assert_eq!(preset_rule(RepeatPreset::Never, &WORK_DAYS), Ok(None));
      assert_eq!(repeat_view(None, &WORK_DAYS).preset, RepeatPreset::Never);
      assert_eq!(repeat_view(Some(" "), &WORK_DAYS).preset, RepeatPreset::Never);
    }
  }

  mod custom {
    use super::*;

    #[test]
    fn a_custom_rule_round_trips() {
      let custom = RepeatCustom {
        frequency: RepeatFrequency::Weekly,
        interval: 2,
        weekdays: vec![WeekdayProto::Friday, WeekdayProto::Monday],
        end: RepeatEnd::AfterCount { count: 10 },
      };
      let rule = custom_rule(&custom, false, Some("Europe/Berlin")).unwrap();
      assert_eq!(rule, "FREQ=WEEKLY;INTERVAL=2;COUNT=10;BYDAY=MO,FR");
      let back = repeat_view(Some(&rule), &WORK_DAYS).maybe_custom.unwrap();
      assert_eq!(back.weekdays, vec![WeekdayProto::Monday, WeekdayProto::Friday]);
      assert_eq!(back.end, RepeatEnd::AfterCount { count: 10 });
    }

    #[test]
    fn an_end_day_is_the_days_end_in_the_zone() {
      let custom = RepeatCustom {
        frequency: RepeatFrequency::Daily,
        interval: 1,
        weekdays: vec![],
        end: RepeatEnd::OnDay {
          day: "2026-12-31".into(),
        },
      };
      assert_eq!(
        custom_rule(&custom, false, Some("Europe/Berlin")).unwrap(),
        "FREQ=DAILY;UNTIL=20261231T225959Z"
      );
      assert_eq!(
        custom_rule(&custom, true, None).unwrap(),
        "FREQ=DAILY;UNTIL=20261231"
      );
      let view = repeat_view(Some("FREQ=DAILY;UNTIL=20261231"), &WORK_DAYS);
      assert_eq!(
        view.maybe_custom.unwrap().end,
        RepeatEnd::OnDay {
          day: "2026-12-31".into()
        }
      );
    }

    #[test]
    fn out_of_range_values_are_refused() {
      let mut custom = RepeatCustom {
        frequency: RepeatFrequency::Daily,
        interval: 0,
        weekdays: vec![],
        end: RepeatEnd::Never,
      };
      assert_eq!(
        custom_rule(&custom, false, None),
        Err(RepeatProblem::InvalidInterval)
      );
      custom.interval = 1;
      custom.end = RepeatEnd::AfterCount { count: 0 };
      assert_eq!(
        custom_rule(&custom, false, None),
        Err(RepeatProblem::InvalidCount)
      );
      custom.end = RepeatEnd::OnDay {
        day: "31.12.2026".into(),
      };
      assert_eq!(
        custom_rule(&custom, false, None),
        Err(RepeatProblem::InvalidEndDay)
      );
    }

    #[test]
    fn a_rule_the_form_cant_show_is_custom_without_a_form() {
      for rule in [
        "FREQ=MONTHLY;BYDAY=2TU",
        "FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1",
        "FREQ=HOURLY",
        "nonsense",
      ] {
        let view = repeat_view(Some(rule), &WORK_DAYS);
        assert_eq!(view.preset, RepeatPreset::Custom, "{rule}");
        assert!(view.maybe_custom.is_none(), "{rule}");
      }
    }
  }

  #[test]
  fn wire_form_is_stable() {
    let view = repeat_view(Some("FREQ=WEEKLY;INTERVAL=2"), &WORK_DAYS);
    assert_eq!(
      serde_json::to_string(&view).unwrap(),
      r#"{"preset":"custom","custom":{"frequency":"weekly","interval":2,"weekdays":[],"end":{"kind":"never"}}}"#
    );
  }
}
