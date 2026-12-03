//! The reminder rows of the editor and the settings (docs/calendar.md §8, §10.4): "[App
//! notification] [10] [minutes] before" for timed entries, "[E-mail] [1 day before] at [17:00]" for
//! all-day events and tasks with a due date. One shape for every app; here the rows become the
//! entry's `VALARM`s and back, and are checked at their fields (forms.md).

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use teamcraft_proto::{
  CalendarEmailReminderPolicy, EmailReminderAvailability, ReminderChannel, WorkspacePolicy,
};

use super::entry::{CalendarEntry, EntryDetails, Reminder, ReminderTrigger};
use super::time::CalendarTime;

/// Minutes in a day.
const DAY_MINUTES: i64 = 24 * 60;
/// The furthest a reminder may lie before its entry: four weeks, as the big calendar suites allow.
pub const MAX_REMINDER_DAYS: u32 = 28;

/// One reminder row.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReminderDraft {
  #[serde(default)]
  pub channel: ReminderChannel,
  pub when: ReminderWhen,
}

/// When a reminder row fires.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReminderWhen {
  /// `amount` `unit`s before the start of a timed entry (a task: its due time); 0 is "at the start".
  Before { amount: u32, unit: ReminderUnit },
  /// An all-day entry or a task due on a day: `days_before` days before that day (0: on the day),
  /// at `minute_of_day` (minutes after midnight).
  DayAt { days_before: u32, minute_of_day: u32 },
  /// Written by a newer version.
  #[serde(other)]
  Unknown,
}

/// The unit menu of a timed row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReminderUnit {
  Minutes,
  Hours,
  Days,
  Weeks,
}

/// What the apps may offer: from the verified policy and the server's answer whether e-mail
/// reminders can be sent to this user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReminderRules {
  /// Rows one entry may have (`calendar_max_reminders`, 5 by default).
  pub max_per_entry: u32,
  /// "E-mail" is offered: the policy allows it, the server sends mail and the account has an
  /// address.
  pub allows_email: bool,
  /// Why "E-mail" isn't offered, when it isn't.
  #[serde(
    rename = "email_unavailable",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_email_unavailable: Option<EmailReminderAvailability>,
}

/// What is wrong with a reminder row, at its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum ReminderProblem {
  /// The number is out of its range for the unit ("1 to 40320 minutes").
  #[error("the number must be between {min} and {max}")]
  AmountOutOfRange { min: u32, max: u32 },
  /// The time of day isn't one.
  #[error("the time of day is invalid")]
  InvalidTime,
  /// The same reminder twice.
  #[error("the same reminder is there twice")]
  Duplicate,
  /// E-mail reminders aren't available.
  #[error("e-mail reminders are not available")]
  EmailNotAllowed,
  /// A row this version can't read.
  #[error("the reminder is unknown")]
  Unknown,
}

impl ReminderDraft {
  /// An app reminder `minutes` before the start, in the largest unit that fits.
  pub fn app_before_minutes(minutes: u32) -> Self {
    Self {
      channel: ReminderChannel::App,
      when: ReminderWhen::before_minutes(minutes),
    }
  }

  /// The row's trigger, relative to the start (all-day: to the day's midnight).
  pub fn trigger(&self) -> Option<ReminderTrigger> {
    let minutes = match self.when {
      ReminderWhen::Before { amount, unit } => -i64::from(amount).checked_mul(unit.minutes())?,
      ReminderWhen::DayAt {
        days_before,
        minute_of_day,
      } => i64::from(minute_of_day) - i64::from(days_before) * DAY_MINUTES,
      ReminderWhen::Unknown => return None,
    };
    Some(ReminderTrigger::RelativeToStart(SignedDuration::from_mins(
      minutes,
    )))
  }

  /// The row of a reminder the editor shows; `None` for the others (after the start of a timed
  /// entry, relative to the end, at a fixed time, another action), which the entry keeps.
  pub fn of(reminder: &Reminder, is_day_based: bool) -> Option<Self> {
    if !matches!(reminder.channel, ReminderChannel::App | ReminderChannel::Email) {
      return None;
    }
    let ReminderTrigger::RelativeToStart(offset) = reminder.trigger else {
      return None;
    };
    if offset.subsec_nanos() != 0 || offset.as_secs() % 60 != 0 {
      return None;
    }
    let minutes = offset.as_mins();
    let when = if is_day_based {
      let minute_of_day = minutes.rem_euclid(DAY_MINUTES);
      let days_before = (minute_of_day - minutes) / DAY_MINUTES;
      ReminderWhen::DayAt {
        days_before: u32::try_from(days_before).ok()?,
        minute_of_day: u32::try_from(minute_of_day).ok()?,
      }
    } else if minutes <= 0 {
      ReminderWhen::before_minutes(u32::try_from(-minutes).ok()?)
    } else {
      return None;
    };
    Some(Self {
      channel: reminder.channel.clone(),
      when,
    })
  }
}

impl ReminderWhen {
  /// `minutes` before the start, in the largest unit that divides it.
  pub fn before_minutes(minutes: u32) -> Self {
    let unit = [ReminderUnit::Weeks, ReminderUnit::Days, ReminderUnit::Hours]
      .into_iter()
      .find(|unit| minutes > 0 && i64::from(minutes) % unit.minutes() == 0)
      .unwrap_or(ReminderUnit::Minutes);
    let amount = u32::try_from(i64::from(minutes) / unit.minutes()).unwrap_or(u32::MAX);
    Self::Before { amount, unit }
  }
}

impl ReminderUnit {
  pub fn minutes(self) -> i64 {
    match self {
      Self::Minutes => 1,
      Self::Hours => 60,
      Self::Days => DAY_MINUTES,
      Self::Weeks => 7 * DAY_MINUTES,
    }
  }

  /// The largest number this unit allows: four weeks in it.
  pub fn max_amount(self) -> u32 {
    u32::try_from(i64::from(MAX_REMINDER_DAYS) * DAY_MINUTES / self.minutes()).unwrap_or(u32::MAX)
  }
}

impl Default for ReminderRules {
  fn default() -> Self {
    Self::of(&WorkspacePolicy::default(), None)
  }
}

impl ReminderRules {
  /// What a save takes, whatever the policy says now: the most rows any policy allows, e-mail
  /// included (the editor checks the real rules first; the server refuses e-mail it may not send).
  pub fn permissive() -> Self {
    Self {
      max_per_entry: teamcraft_proto::MAX_REMINDERS_PER_ENTRY_LIMIT,
      allows_email: true,
      maybe_email_unavailable: None,
    }
  }

  /// The rules of the verified policy and the server's last answer about e-mail reminders (`None`:
  /// not asked yet, so not offered).
  pub fn of(policy: &WorkspacePolicy, maybe_availability: Option<&EmailReminderAvailability>) -> Self {
    let maybe_email_unavailable = if policy.calendar_email_reminders != CalendarEmailReminderPolicy::Allowed {
      Some(EmailReminderAvailability::PolicyOff)
    } else {
      match maybe_availability {
        Some(EmailReminderAvailability::Available) => None,
        Some(other) => Some(other.clone()),
        None => Some(EmailReminderAvailability::Unknown("not_asked".into())),
      }
    };
    Self {
      max_per_entry: policy.calendar_max_reminders(),
      allows_email: maybe_email_unavailable.is_none(),
      maybe_email_unavailable,
    }
  }
}

/// Whether an entry's reminders are days and times ("the day before at 17:00"): an all-day event,
/// or a task due (or starting) on a day.
pub fn is_day_based(entry: &CalendarEntry) -> bool {
  match &entry.details {
    EntryDetails::Event(event) => event.timing.is_all_day(),
    EntryDetails::Task(_) => matches!(entry.anchor(), Some(CalendarTime::Date(_))),
  }
}

/// The rows the editor shows for an entry's reminders.
pub fn reminder_drafts(entry: &CalendarEntry) -> Vec<ReminderDraft> {
  let is_day_based = is_day_based(entry);
  entry
    .reminders
    .iter()
    .filter_map(|reminder| ReminderDraft::of(reminder, is_day_based))
    .collect()
}

/// The entry's reminders after the editor's `rows`: the reminders the editor doesn't show are kept,
/// a row equal to an existing reminder keeps that reminder (with its other properties), the rest
/// are new. Rows that can't be written (unknown, out of range) are left out; [`check_reminders`]
/// reports them first.
pub fn reminders_from_drafts(entry: &CalendarEntry, rows: &[ReminderDraft]) -> Vec<Reminder> {
  let is_day_based = is_day_based(entry);
  let mut reminders: Vec<Reminder> = entry
    .reminders
    .iter()
    .filter(|reminder| ReminderDraft::of(reminder, is_day_based).is_none())
    .cloned()
    .collect();
  for row in rows {
    let Some(trigger) = row.trigger() else {
      continue;
    };
    let maybe_kept = entry
      .reminders
      .iter()
      .find(|reminder| reminder.channel == row.channel && reminder.trigger == trigger);
    let reminder = maybe_kept
      .cloned()
      .unwrap_or_else(|| Reminder::new(row.channel.clone(), trigger));
    if !reminders.contains(&reminder) {
      reminders.push(reminder);
    }
  }
  reminders
}

/// The problems of reminder rows, each with its row's index, in row order; and whether there are
/// more rows than `rules` allow.
pub fn check_reminders(
  rows: &[ReminderDraft],
  rules: &ReminderRules,
  maybe_existing: Option<&[ReminderDraft]>,
) -> (Vec<(usize, ReminderProblem)>, bool) {
  let mut problems = Vec::new();
  for (index, row) in rows.iter().enumerate() {
    let maybe_problem = row_problem(row, rules, maybe_existing)
      .or_else(|| rows[..index].contains(row).then_some(ReminderProblem::Duplicate));
    if let Some(problem) = maybe_problem {
      problems.push((index, problem));
    }
  }
  let is_too_many = u32::try_from(rows.len()).map_or(true, |count| count > rules.max_per_entry);
  (problems, is_too_many)
}

/// What is wrong with one row. An e-mail row the entry already had stays allowed while e-mail is
/// off (it doesn't fire; removing it is the user's choice).
fn row_problem(
  row: &ReminderDraft,
  rules: &ReminderRules,
  maybe_existing: Option<&[ReminderDraft]>,
) -> Option<ReminderProblem> {
  let is_known_email = maybe_existing.is_some_and(|existing| existing.contains(row));
  match &row.channel {
    ReminderChannel::App => {},
    ReminderChannel::Email if rules.allows_email || is_known_email => {},
    ReminderChannel::Email => return Some(ReminderProblem::EmailNotAllowed),
    ReminderChannel::Unknown(_) => return Some(ReminderProblem::Unknown),
  }
  match row.when {
    ReminderWhen::Before { amount, unit } => {
      let max = unit.max_amount();
      (amount > max).then_some(ReminderProblem::AmountOutOfRange { min: 0, max })
    },
    ReminderWhen::DayAt {
      days_before,
      minute_of_day,
    } => {
      if minute_of_day >= 24 * 60 {
        Some(ReminderProblem::InvalidTime)
      } else if days_before > MAX_REMINDER_DAYS {
        Some(ReminderProblem::AmountOutOfRange {
          min: 0,
          max: MAX_REMINDER_DAYS,
        })
      } else {
        None
      }
    },
    ReminderWhen::Unknown => Some(ReminderProblem::Unknown),
  }
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;

  use super::*;
  use crate::calendar::entry::{EntryUid, EventTiming};
  use crate::calendar::time::{TimeZoneRef, WallTime};

  #[test]
  fn timed_rows_take_the_largest_unit_and_round_trip() {
    let entry = timed(vec![
      Reminder::before_start(SignedDuration::from_mins(90)),
      Reminder::before_start(SignedDuration::from_mins(120)),
      Reminder::before_start(SignedDuration::from_hours(48)),
      Reminder::before_start(SignedDuration::from_hours(14 * 24)),
      Reminder::before_start(SignedDuration::ZERO),
    ]);
    let rows = reminder_drafts(&entry);
    let shown: Vec<ReminderWhen> = rows.iter().map(|row| row.when.clone()).collect();
    assert_eq!(
      shown,
      vec![
        before(90, ReminderUnit::Minutes),
        before(2, ReminderUnit::Hours),
        before(2, ReminderUnit::Days),
        before(2, ReminderUnit::Weeks),
        before(0, ReminderUnit::Minutes),
      ]
    );
    assert_eq!(reminders_from_drafts(&entry, &rows), entry.reminders);
  }

  #[test]
  fn day_rows_are_days_and_times() {
    let entry = all_day(vec![
      // The day before at 17:00, on the day at 09:00, two days before at 08:30.
      Reminder::before_start(SignedDuration::from_hours(7)),
      Reminder::new(
        ReminderChannel::Email,
        ReminderTrigger::RelativeToStart(SignedDuration::from_hours(9)),
      ),
      Reminder::before_start(SignedDuration::from_mins(2 * 24 * 60 - 8 * 60 - 30)),
    ]);
    let rows = reminder_drafts(&entry);
    assert_eq!(
      rows,
      vec![
        day_at(ReminderChannel::App, 1, 17 * 60),
        day_at(ReminderChannel::Email, 0, 9 * 60),
        day_at(ReminderChannel::App, 2, 8 * 60 + 30),
      ]
    );
    assert_eq!(reminders_from_drafts(&entry, &rows), entry.reminders);
  }

  #[test]
  fn reminders_the_editor_does_not_show_are_kept() {
    let after_start = Reminder::new(
      ReminderChannel::App,
      ReminderTrigger::RelativeToStart(SignedDuration::from_mins(5)),
    );
    let at_end = Reminder::new(
      ReminderChannel::App,
      ReminderTrigger::RelativeToEnd(SignedDuration::ZERO),
    );
    let procedure = Reminder::new(
      ReminderChannel::Unknown("PROCEDURE".into()),
      ReminderTrigger::RelativeToStart(SignedDuration::ZERO),
    );
    let entry = timed(vec![
      after_start.clone(),
      at_end.clone(),
      procedure.clone(),
      Reminder::before_start(SignedDuration::from_mins(10)),
    ]);
    assert_eq!(reminder_drafts(&entry).len(), 1);
    let rows = vec![ReminderDraft {
      channel: ReminderChannel::Email,
      when: before(1, ReminderUnit::Hours),
    }];
    let reminders = reminders_from_drafts(&entry, &rows);
    assert_eq!(
      reminders,
      vec![
        after_start,
        at_end,
        procedure,
        Reminder::new(
          ReminderChannel::Email,
          ReminderTrigger::RelativeToStart(SignedDuration::from_mins(-60))
        ),
      ]
    );
  }

  #[test]
  fn rows_are_checked_at_their_row() {
    let rules = ReminderRules {
      max_per_entry: 2,
      allows_email: false,
      maybe_email_unavailable: Some(EmailReminderAvailability::PolicyOff),
    };
    let rows = vec![
      ReminderDraft::app_before_minutes(10),
      ReminderDraft {
        channel: ReminderChannel::App,
        when: before(41, ReminderUnit::Days),
      },
      ReminderDraft {
        channel: ReminderChannel::Email,
        when: before(1, ReminderUnit::Hours),
      },
      ReminderDraft::app_before_minutes(10),
      day_at(ReminderChannel::App, 0, 24 * 60),
    ];
    let (problems, is_too_many) = check_reminders(&rows, &rules, None);
    assert!(is_too_many);
    assert_eq!(
      problems,
      vec![
        (1, ReminderProblem::AmountOutOfRange { min: 0, max: 28 }),
        (2, ReminderProblem::EmailNotAllowed),
        (3, ReminderProblem::Duplicate),
        (4, ReminderProblem::InvalidTime),
      ]
    );
    // An e-mail reminder the entry already had may stay while e-mail is off.
    let (problems, _) = check_reminders(&rows[2..3], &rules, Some(&rows[2..3]));
    assert!(problems.is_empty());
  }

  #[test]
  fn the_policy_and_the_server_decide_about_e_mail() {
    let mut policy = WorkspacePolicy::default();
    let available = EmailReminderAvailability::Available;
    let rules = ReminderRules::of(&policy, Some(&available));
    assert!(rules.allows_email);
    assert_eq!(rules.max_per_entry, 5);
    let no_mail = EmailReminderAvailability::NoMailServer;
    assert_eq!(
      ReminderRules::of(&policy, Some(&no_mail)).maybe_email_unavailable,
      Some(no_mail)
    );
    assert!(!ReminderRules::of(&policy, None).allows_email);
    policy.calendar_email_reminders = CalendarEmailReminderPolicy::Off;
    policy.maybe_calendar_max_reminders = Some(8);
    let rules = ReminderRules::of(&policy, Some(&available));
    assert_eq!(
      rules.maybe_email_unavailable,
      Some(EmailReminderAvailability::PolicyOff)
    );
    assert_eq!(rules.max_per_entry, 8);
  }

  #[test]
  fn the_row_wire_form_is_stable() {
    let row = ReminderDraft {
      channel: ReminderChannel::Email,
      when: before(2, ReminderUnit::Hours),
    };
    assert_eq!(
      serde_json::to_value(&row).unwrap(),
      serde_json::json!({"channel": "email", "when": {"kind": "before", "amount": 2, "unit": "hours"}})
    );
    let newer: ReminderDraft =
      serde_json::from_value(serde_json::json!({"channel": "sms", "when": {"kind": "later"}})).unwrap();
    assert_eq!(newer.when, ReminderWhen::Unknown);
    assert_eq!(newer.channel, ReminderChannel::Unknown("sms".into()));
  }

  fn before(amount: u32, unit: ReminderUnit) -> ReminderWhen {
    ReminderWhen::Before { amount, unit }
  }

  fn day_at(channel: ReminderChannel, days_before: u32, minute_of_day: u32) -> ReminderDraft {
    ReminderDraft {
      channel,
      when: ReminderWhen::DayAt {
        days_before,
        minute_of_day,
      },
    }
  }

  fn timed(reminders: Vec<Reminder>) -> CalendarEntry {
    let start = date(2026, 12, 3).at(10, 0, 0, 0);
    let mut entry = CalendarEntry::event(
      EntryUid::new("t").unwrap(),
      "t",
      EventTiming::Timed {
        start: WallTime::new(start, TimeZoneRef::Utc),
        end: WallTime::new(date(2026, 12, 3).at(11, 0, 0, 0), TimeZoneRef::Utc),
      },
    );
    entry.reminders = reminders;
    entry
  }

  fn all_day(reminders: Vec<Reminder>) -> CalendarEntry {
    let mut entry = CalendarEntry::event(
      EntryUid::new("d").unwrap(),
      "d",
      EventTiming::all_day(date(2026, 12, 3), 1),
    );
    entry.reminders = reminders;
    entry
  }
}
