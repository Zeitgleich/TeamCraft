//! The calendar for the phone apps (docs/calendar.md §8, §10): the core's reads and commands, so
//! Android and iOS draw what web and desktop draw. Everything waits off the UI thread (async).
//!
//! The screens' data (calendars, ranges with their layout, tasks, the editor's view, settings,
//! merge notices) comes as the client API's JSON (`teamcraft_client_api::calendar::view`, the
//! same messages as [`TeamCraft::query`] with `ChatQuery::Calendar*`); commands go as a
//! `CalendarCommand` JSON. What the shells schedule with the OS, the reminders, comes typed.

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::busy::FreeBusyLookup;
use teamcraft_client_api::calendar::colleagues::{self, ColleagueChange, ColleaguesQuery};
use teamcraft_client_api::calendar::reminder_draft::ReminderDraft;
use teamcraft_client_api::calendar::repeat::{
  RepeatCustom, RepeatPreset, RepeatProblem, custom_rule, preset_rule, repeat_view,
};
use teamcraft_client_api::calendar::settings::CalendarSettings;
use teamcraft_client_api::calendar::view::{
  CalendarCommand, EntryDraft, EntryKindView, EntryRef, RangeQuery, ReminderView, check_draft_with,
};

use teamcraft_core::ui_backend::CoreCommand;
use teamcraft_proto::UserId;

use crate::TeamCraft;
use crate::bridge::{from_json, to_json};
use crate::command_failures::CommandFailure;
use crate::engine::CoreClient;
use crate::error::TeamCraftError;

/// The marks that move when the calendar changed (`calendars`: read the screens again) and when the
/// reminders may have (`reminders`: call [`TeamCraft::next_calendar_reminders`] and reschedule;
/// `own_reminders` for those the user set).
/// Read them after [`crate::EventListener::on_change`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CalendarMarks {
  pub calendars: u64,
  pub reminders: u64,
  /// The user's own reminders (docs/reminders.md): read `ChatQuery::Reminders` and reschedule.
  pub own_reminders: u64,
}

/// A reminder to hand to the OS (`AlarmManager`, `UNUserNotificationCenter`), with what its text
/// and actions need (docs/calendar.md §8.1): Join and Open chat for a meeting, Done for a task,
/// Snooze and Open for all.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CalendarReminder {
  /// Stable per reminder of one occurrence: replace the scheduled ones by these IDs.
  pub id: String,
  pub calendar_id: String,
  pub event_id: String,
  /// The occurrence of a series; hand it back with the entry.
  pub maybe_recurrence_key: Option<String>,
  pub is_task: bool,
  pub fire_at_ms: i64,
  pub occurrence_starts_at_ms: i64,
  pub occurrence_ends_at_ms: i64,
  /// Due while the app wasn't running: show once now.
  pub is_missed: bool,
  pub title: String,
  pub maybe_location: Option<String>,
  /// Empty for the default calendar: the app's own word for it.
  pub calendar_name: String,
  pub is_all_day: bool,
  pub maybe_meeting_id: Option<String>,
  pub maybe_organizer: Option<String>,
  pub assignee_ids: Vec<String>,
}

#[uniffi::export]
impl TeamCraft {
  pub async fn calendar_marks(&self) -> Result<CalendarMarks, TeamCraftError> {
    self
      .read(|reads| {
        let backend = reads.backend()?;
        Ok(CalendarMarks {
          calendars: backend.calendar_mark(),
          reminders: backend.calendar_reminders_mark(),
          own_reminders: backend.reminders_mark(),
        })
      })
      .await
  }

  /// The calendars (`Vec<CalendarView>` JSON), the default one first. The first read without a
  /// default calendar makes it (once across the user's devices).
  pub async fn calendars_json(&self) -> Result<String, TeamCraftError> {
    self.read(|reads| to_json(&reads.backend()?.calendars())).await
  }

  /// A range (`RangeQuery` JSON) expanded and laid out (`CalendarRange` JSON): occurrences, day
  /// columns with their placements or month rows with chips and "+n more". From the store only.
  pub async fn calendar_range_json(&self, query_json: String) -> Result<String, TeamCraftError> {
    self
      .read(move |reads| {
        let query: RangeQuery = from_json(&query_json)?;
        to_json(&reads.backend()?.calendar_range(&query))
      })
      .await
  }

  /// "Find a time" (docs/calendar.md §6.3): a `FreeBusyLookup` JSON (`users`, `from_ms`, `to_ms`)
  /// answered with a `FreeBusyView` JSON from what the device has. `loading` means the server was
  /// asked; [`CalendarMarks::calendars`] moves when the answer is in, then read again. An answer is
  /// asked again after a minute.
  pub async fn free_busy_json(&self, lookup_json: String) -> Result<String, TeamCraftError> {
    self
      .read(move |reads| {
        let lookup: FreeBusyLookup = from_json(&lookup_json)?;
        to_json(&reads.backend()?.free_busy(&lookup))
      })
      .await
  }

  /// Colleagues' calendars (docs/calendar.md §6.3): a `ColleaguesQuery` JSON (`from_ms`, `to_ms`,
  /// `zone`) answered with a `ColleagueCalendars` JSON, the opened people with their busy blocks
  /// laid out per day (day view columns) and together (`overlay`, week and month). From what the
  /// device has; `is_loading` means the server was asked and [`CalendarMarks::calendars`] moves
  /// when the answer is in.
  pub async fn colleague_calendars_json(&self, query_json: String) -> Result<String, TeamCraftError> {
    self
      .read(move |reads| {
        let query: ColleaguesQuery = from_json(&query_json)?;
        to_json(&colleagues::of_backend(reads.backend()?, &query))
      })
      .await
  }

  /// Every task of the calendars shown (`Vec<OccurrenceView>` JSON), for the Tasks list.
  pub async fn calendar_tasks_json(&self) -> Result<String, TeamCraftError> {
    self
      .read(|reads| to_json(&reads.backend()?.calendar_tasks()))
      .await
  }

  /// The editor's view of an entry (`EntryRef` JSON in, `EntryDetailsView` JSON or `null` out).
  pub async fn calendar_entry_json(&self, entry_json: String) -> Result<String, TeamCraftError> {
    self
      .read(move |reads| {
        let entry: EntryRef = from_json(&entry_json)?;
        to_json(&reads.backend()?.calendar_entry(&entry))
      })
      .await
  }

  /// The user's calendar settings (`CalendarSettings` JSON, synced across devices).
  pub async fn calendar_settings_json(&self) -> Result<String, TeamCraftError> {
    self
      .read(|reads| to_json(&reads.backend()?.personal_calendar_settings()))
      .await
  }

  /// The merge notices not dismissed yet (`Vec<ConflictNotice>` JSON).
  pub async fn calendar_conflicts_json(&self) -> Result<String, TeamCraftError> {
    self
      .read(|reads| to_json(&reads.backend()?.calendar_conflicts()))
      .await
  }

  /// Others' changes to team calendars the user follows ("Tell me about new and changed events",
  /// §8; `Vec<CalendarChangeNotice>` JSON, oldest first). Post each, then dismiss it
  /// (`DismissChangeNotice`), so another read doesn't post it again.
  pub async fn calendar_change_notices_json(&self) -> Result<String, TeamCraftError> {
    self
      .read(|reads| to_json(&reads.backend()?.calendar_change_notices()))
      .await
  }

  /// Checks the editor's fields (`EntryDraft` JSON) as the core will, with the reminder rules of
  /// the policy and the server: the problems at their fields (`Vec<DraftProblem>` JSON, empty when
  /// it saves; a reminder row's as `invalid_reminder` with its `index`). `saved_reminders_json`:
  /// the rows as the entry was opened (`Vec<ReminderDraft>` JSON), so an e-mail reminder it already
  /// had stays allowed while e-mail is off.
  pub async fn check_calendar_draft(
    &self,
    draft_json: String,
    now_ms: i64,
    saved_reminders_json: Option<String>,
  ) -> Result<String, TeamCraftError> {
    let draft: EntryDraft = from_json(&draft_json)?;
    let maybe_saved: Option<Vec<ReminderDraft>> =
      saved_reminders_json.as_deref().map(from_json).transpose()?;
    self
      .read(move |reads| {
        let rules = reads.backend()?.calendar_access_rules().reminders;
        to_json(&check_draft_with(&draft, now_ms, &rules, maybe_saved.as_deref()))
      })
      .await
  }

  /// What the reminder rows may hold (`ReminderRules` JSON, docs/calendar.md §8): how many rows an
  /// entry may have, whether "E-mail" is offered, and why not when it isn't (`policy_off`,
  /// `no_mail_server`, `no_address`, or not asked yet). Read again when the calendar mark moves.
  pub async fn calendar_reminder_rules_json(&self) -> Result<String, TeamCraftError> {
    self
      .read(|reads| to_json(&reads.backend()?.calendar_access_rules().reminders))
      .await
  }

  /// A calendar command (`CalendarCommand` JSON): save, delete, check off, retry, calendars,
  /// protection, settings, reminders handled. Queued and run by the engine; a failure comes as a
  /// command failure like the chat's.
  pub async fn calendar_command(&self, command_json: String) -> Result<(), TeamCraftError> {
    let command: CalendarCommand = from_json(&command_json)?;
    self
      .act_locally(move |reads| {
        reads.backend()?.calendar_command(command);
        Ok(())
      })
      .await
  }

  /// Runs calendar commands (a JSON array of `CalendarCommand`) one after the other and waits for
  /// them, for a dialog that shows the result where the change was made (sharing, docs/calendar.md
  /// §5.4). A failed one doesn't stop the others; the first failure is returned, and not reported
  /// as a command failure as well.
  pub async fn run_calendar_commands(
    &self,
    commands_json: String,
  ) -> Result<Option<CommandFailure>, TeamCraftError> {
    let commands: Vec<CalendarCommand> = from_json(&commands_json)?;
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .with_client(move |client| Box::pin(async move { Ok(run_all(client, commands).await) }))
            .await
        })
      })
      .await
  }

  /// The next reminders to schedule, soonest first, at most `max` (iOS: 50 of its 64). Reminders
  /// due since `missed_since_ms` come too, marked missed. `zone`: the device's IANA zone.
  pub async fn next_calendar_reminders(
    &self,
    now_ms: i64,
    missed_since_ms: Option<i64>,
    zone: Option<String>,
    max: u32,
  ) -> Result<Vec<CalendarReminder>, TeamCraftError> {
    self
      .read(move |reads| {
        Ok(
          reads
            .backend()?
            .next_calendar_reminders(now_ms, missed_since_ms, zone.as_deref(), max)
            .into_iter()
            .map(CalendarReminder::from)
            .collect(),
        )
      })
      .await
  }
}

/// The editor's repeat menu for a rule (`None`: doesn't repeat) and the user's settings
/// (`CalendarSettings` JSON): a `RepeatView` JSON (preset, and the custom form when it fits).
#[uniffi::export]
pub fn calendar_repeat_json(
  maybe_rule: Option<String>,
  settings_json: String,
) -> Result<String, TeamCraftError> {
  let settings: CalendarSettings = from_json(&settings_json)?;
  to_json(&repeat_view(maybe_rule.as_deref(), &settings.work_days()))
}

/// The rule of a menu choice (`RepeatPreset` JSON, e.g. `"every_working_day"`) as a
/// `RepeatRuleAnswer` JSON: `{"rule": …}` (absent: doesn't repeat) or `{"problem": …}`.
#[uniffi::export]
pub fn calendar_preset_rule(preset_json: String, settings_json: String) -> Result<String, TeamCraftError> {
  let preset: RepeatPreset = from_json(&preset_json)?;
  let settings: CalendarSettings = from_json(&settings_json)?;
  to_json(&RepeatRuleAnswer::of(preset_rule(preset, &settings.work_days())))
}

/// The rule of the custom form (`RepeatCustom` JSON) for an entry that is all-day or timed in
/// `maybe_zone` (IANA; `None`: floating), as a `RepeatRuleAnswer` JSON.
#[uniffi::export]
pub fn calendar_custom_rule(
  custom_json: String,
  is_all_day: bool,
  maybe_zone: Option<String>,
) -> Result<String, TeamCraftError> {
  let custom: RepeatCustom = from_json(&custom_json)?;
  to_json(&RepeatRuleAnswer::of(
    custom_rule(&custom, is_all_day, maybe_zone.as_deref()).map(Some),
  ))
}

/// The first day of the week for the settings (`CalendarSettings` JSON) and a locale (`de-DE`):
/// 1 Monday … 7 Sunday (ISO), for the week and month views and the date pickers.
#[uniffi::export]
pub fn calendar_week_start(settings_json: String, locale: String) -> Result<u8, TeamCraftError> {
  let settings: CalendarSettings = from_json(&settings_json)?;
  let day = settings.first_day_of_week(&locale);
  Ok(u8::try_from(day.to_monday_one_offset()).unwrap_or(1))
}

/// The synced settings (`CalendarSettings` JSON) with a colleague's calendar opened, removed,
/// shown or hidden (`change_json`: `"open"`, `"remove"`, `"show"`, `"hide"`), for a
/// `set_settings` command.
#[uniffi::export]
pub fn calendar_settings_with_colleague(
  settings_json: String,
  user_id: String,
  change_json: String,
) -> Result<String, TeamCraftError> {
  let settings: CalendarSettings = from_json(&settings_json)?;
  let user: UserId = user_id
    .parse()
    .map_err(|_| TeamCraftError::InvalidInput(format!("not a user id: {user_id}")))?;
  let change: ColleagueChange = from_json(&change_json)?;
  to_json(&settings.with_colleague(user, change))
}

/// A rule or why it can't be written (at the repeat field).
#[derive(serde::Serialize)]
struct RepeatRuleAnswer {
  #[serde(skip_serializing_if = "Option::is_none")]
  rule: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  problem: Option<RepeatProblem>,
}

impl RepeatRuleAnswer {
  fn of(result: Result<Option<String>, RepeatProblem>) -> Self {
    match result {
      Ok(rule) => Self { rule, problem: None },
      Err(problem) => Self {
        rule: None,
        problem: Some(problem),
      },
    }
  }
}

impl From<ReminderView> for CalendarReminder {
  fn from(view: ReminderView) -> Self {
    Self {
      id: view.id,
      calendar_id: view.entry.calendar_id.to_string(),
      event_id: view.entry.event_id.to_string(),
      maybe_recurrence_key: view.entry.maybe_recurrence_key,
      is_task: view.kind == EntryKindView::Task,
      fire_at_ms: view.fire_at_ms,
      occurrence_starts_at_ms: view.occurrence_starts_at_ms,
      occurrence_ends_at_ms: view.occurrence_ends_at_ms,
      is_missed: view.is_missed,
      title: view.title,
      maybe_location: view.maybe_location,
      calendar_name: view.calendar_name,
      is_all_day: view.is_all_day,
      maybe_meeting_id: view.maybe_meeting.map(|meeting| meeting.to_string()),
      maybe_organizer: view.maybe_organizer,
      assignee_ids: view.assignees.iter().map(ToString::to_string).collect(),
    }
  }
}

/// Runs `commands` in order; the first failure of them.
async fn run_all(client: &mut CoreClient, commands: Vec<CalendarCommand>) -> Option<CommandFailure> {
  let mut maybe_failure = None;
  for command in commands {
    let command = CoreCommand::Calendar(Box::new(command));
    if let Err(error) = client.run_calendar_part_command(command).await {
      tracing::warn!(%error, "calendar command failed");
      maybe_failure.get_or_insert_with(|| error.to_failure().into());
    }
  }
  maybe_failure
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_colleague_is_opened_and_removed_through_json() {
    let opened = calendar_settings_with_colleague("{}".to_owned(), "7".to_owned(), r#""open""#.to_owned())
      .expect("opened");
    assert!(opened.contains(r#""user_id":"7""#), "{opened}");
    let removed =
      calendar_settings_with_colleague(opened, "7".to_owned(), r#""remove""#.to_owned()).expect("removed");
    assert!(!removed.contains("colleagues"), "{removed}");
    assert!(
      calendar_settings_with_colleague("{}".to_owned(), "x".to_owned(), r#""open""#.to_owned()).is_err()
    );
  }
}
