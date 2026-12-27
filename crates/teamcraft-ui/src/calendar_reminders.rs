//! Calendar reminders on the desktop and in the browser (docs/calendar.md §8, §8.1): the core plans
//! them (`next_calendar_reminders`), this shows them as system notifications with their actions,
//! one timer sleeping until the next. The desktop shows those it missed while asleep once on
//! resume; the browser only while a tab of the account is open (its server-held wake-ups are not
//! built yet).
//!
//! Handled once, gone everywhere: Done, Snooze and Dismiss go to the core
//! (`HandleReminder`), which records them in account data; when the planned list no longer has a
//! shown reminder (handled here or on another device), its notification is withdrawn. Texts follow
//! the workspace policy ([`crate::limited_notification`]): without names the notification says only
//! that a reminder is due.
//!
//! Only [`start`] and [`handle_action`] are in the signed-in app: they watch the core's marks and
//! hand each turn to the planner, which is in a module of its own (`calendar_reminders`,
//! `areas.rs`) with the notifications' wording. It loads with the first turn after sign-in, so
//! neither first visit downloads it (docs/performance.md, "Web bundle size"); a turn whose module
//! didn't load (offline before it was cached) is left to the next mark's move.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use leptos::leptos_dom::helpers::{TimeoutHandle, set_timeout_with_handle};
use leptos::prelude::*;
use teamcraft_client_api::calendar::view::{
  CalendarChangeNotice, CalendarCommand, EntryChange, EntryKindView, EntryRef, ReminderAction, ReminderView,
};
use teamcraft_client_api::os_notify::{
  NotificationAction, NotificationButton, NotificationTag, OsNotificationKind,
};
use teamcraft_proto::PushContentMode;

use crate::auth::tauri;
use crate::clock::{format_time, local_time_zone, now_ms, tomorrow_at};
use crate::i18n::{I18n, TextPart};
use crate::limited_notification::{LimitedNotification, Words};
use crate::meetings::MeetingsHub;
use crate::settings::{load_string, store_string};
use crate::state::AppState;

/// Reminders planned ahead at a time; the next ones come with the next plan.
const PLANNED: u32 = 20;
/// The timer wakes up at the latest this long after planning, a safety net for timers browsers or
/// the system dropped; changes come through the core's mark, not by polling.
const MAX_SLEEP_MS: i64 = 6 * 3_600_000;
/// A reminder may show this much early (timer jitter).
const DUE_SLACK_MS: i64 = 2_000;
/// Snoozing an event or meeting shows it again after this long.
const SNOOZE_MS: i64 = 5 * 60_000;
/// Snoozing a task shows it again tomorrow at this minute of the day (09:00).
const TASK_SNOOZE_MINUTE: u16 = 9 * 60;
/// Missed reminders are shown at most this far back.
const MAX_MISSED_MS: i64 = 24 * 3_600_000;
/// Storage key prefix of when this device last looked at the reminders; the user ID follows.
const CHECKED_KEY: &str = "teamcraft.calendar_reminders.checked.";
/// The notification ID prefix of a change notice (the reminders' IDs are the core's).
const CHANGE_PREFIX: &str = "change-";
/// Storage key prefix of the reminders this device showed; the user ID follows.
const SHOWN_KEY: &str = "teamcraft.calendar_reminders.shown.";

/// The planner: its timer, and the reminders shown now (to act on and to withdraw).
struct Planner {
  state: AppState,
  i18n: I18n,
  timer: RefCell<Option<TimeoutHandle>>,
  shown: RefCell<BTreeMap<String, ReminderView>>,
  /// The entries of the change notices shown, by their notification's ID.
  changes: RefCell<BTreeMap<String, EntryRef>>,
}

thread_local! {
  /// The planner of this page, for the notification actions.
  static PLANNER: RefCell<Option<Rc<Planner>>> = const { RefCell::new(None) };
}

/// What the planner is asked to do (in its module, [`run_turn`]).
pub enum Turn {
  /// Show what is due, withdraw what was handled, sleep until the next reminder.
  Plan,
  /// Show the change notices of team calendars.
  ShowChanges,
  /// The user chose `action` on the notification `id`.
  Action { id: String, action: NotificationAction },
}

/// Starts watching the core's marks once after sign-in; each move is a turn of the planner.
pub fn start(state: AppState, i18n: I18n) {
  // The core's marks move when entries, settings or handled reminders change; the memos keep the
  // planner from running on every other change of the backend.
  let reminders_mark = Memo::new(move |_| state.read(|backend| backend.calendar_reminders_mark()));
  let calendar_mark = Memo::new(move |_| state.read(|backend| backend.calendar_mark()));
  // Only the marks wake the planner: what it reads and writes itself must not, or each of its own
  // writes would run it again.
  Effect::new(move |_| {
    let _ = reminders_mark.get();
    untrack(|| turn(state, i18n, Turn::Plan));
  });
  Effect::new(move |_| {
    let _ = calendar_mark.get();
    untrack(|| turn(state, i18n, Turn::ShowChanges));
  });
}

/// What the user chose on a calendar reminder's notification.
pub fn handle_action(state: AppState, i18n: I18n, id: &str, action: NotificationAction) {
  turn(
    state,
    i18n,
    Turn::Action {
      id: id.to_owned(),
      action,
    },
  );
}

/// Hands `turn` to the planner's module, loading it the first time.
fn turn(state: AppState, i18n: I18n, turn: Turn) {
  leptos::task::spawn_local_scoped(async move {
    if let Err(error) = crate::areas::calendar_reminders(state, i18n, turn).await {
      tracing::debug!(%error, "the calendar reminders' module did not load: the turn waits for the next mark");
    }
  });
}

/// A turn of the planner, in its module: the planner is made with the first one after sign-in
/// (again after a sign-out, when the one before belongs to a gone app state).
pub(crate) fn run_turn(state: AppState, i18n: I18n, turn: Turn) {
  let planner = PLANNER.with(|slot| {
    let mut slot = slot.borrow_mut();
    match slot.as_ref() {
      Some(planner) if planner.state.is_alive() => planner.clone(),
      _ => {
        let planner = Rc::new(Planner {
          state,
          i18n,
          timer: RefCell::new(None),
          shown: RefCell::new(BTreeMap::new()),
          changes: RefCell::new(BTreeMap::new()),
        });
        *slot = Some(planner.clone());
        planner
      },
    }
  });
  match turn {
    Turn::Plan => planner.plan(),
    Turn::ShowChanges => planner.show_changes(),
    Turn::Action { id, action } => act(state, i18n, &id, action),
  }
}

/// What the user chose on a calendar reminder's notification, in the planner's module.
fn act(state: AppState, i18n: I18n, id: &str, action: NotificationAction) {
  if id.starts_with(CHANGE_PREFIX) {
    let maybe_entry = PLANNER.with(|slot| {
      slot
        .borrow()
        .as_ref()
        .and_then(|planner| planner.changes.borrow().get(id).cloned())
    });
    state.open_calendar();
    if action.brings_window_up() {
      state.calendar_focus.set(maybe_entry);
    }
    return;
  }
  let maybe_reminder = PLANNER.with(|slot| {
    slot
      .borrow()
      .as_ref()
      .and_then(|planner| planner.shown.borrow().get(id).cloned())
  });
  let Some(reminder) = maybe_reminder else {
    // Not shown by this page (a restart in between): the calendar opens.
    state.open_calendar();
    return;
  };
  let handle = |action: ReminderAction| {
    let command = CalendarCommand::HandleReminder {
      entry: reminder.entry.clone(),
      occurrence_starts_at_ms: reminder.occurrence_starts_at_ms,
      action,
    };
    state.write(|backend| backend.calendar_command(command));
  };
  match action {
    NotificationAction::JoinMeeting | NotificationAction::OpenChat => {
      let maybe_conversation = reminder.maybe_meeting.and_then(|meeting| {
        use_context::<MeetingsHub>().and_then(|hub| {
          hub.meetings.with_untracked(|meetings| {
            meetings
              .iter()
              .find(|candidate| candidate.id == meeting)
              .map(|candidate| candidate.conversation_id)
          })
        })
      });
      handle(ReminderAction::Dismiss);
      match (maybe_conversation, action) {
        (Some(conversation), NotificationAction::JoinMeeting) => {
          crate::components::meetings_view::join_meeting(state, i18n, conversation);
        },
        (Some(conversation), _) => state.open_conversation(conversation),
        (None, _) => state.open_meetings(),
      }
    },
    NotificationAction::Complete => handle(ReminderAction::Complete),
    NotificationAction::Snooze => {
      let now = now_ms();
      let until_ms = match reminder.kind {
        EntryKindView::Task => tomorrow_at(now, TASK_SNOOZE_MINUTE),
        EntryKindView::Event => now + SNOOZE_MS,
      };
      handle(ReminderAction::Snooze { until_ms });
    },
    NotificationAction::Dismiss => handle(ReminderAction::Dismiss),
    // A click: the entry in the calendar.
    _ => {
      handle(ReminderAction::Dismiss);
      state.open_calendar();
      state.calendar_focus.set(Some(reminder.entry.clone()));
    },
  }
}

/// The calendar's texts (a file of their own on the web, `TextPart::Calendar`), before a
/// notification is worded: without them it would show keys. Whether they are there; a failed
/// fetch (offline before it was ever cached) leaves this notification out.
async fn load_texts(i18n: I18n) -> bool {
  match i18n.load_texts(TextPart::Calendar).await {
    Ok(()) => true,
    Err(error) => {
      tracing::warn!(%error, "the calendar's texts did not load: a calendar notification is left out");
      false
    },
  }
}

impl Planner {
  /// "Tell me about new and changed events" (docs/calendar.md §8): each notice once as a
  /// notification, then dismissed in the core (which keeps none on the user's other devices).
  fn show_changes(&self) {
    if !crate::os_alerts::is_notifying_tab() {
      return;
    }
    let notices = self.state.read(|backend| backend.calendar_change_notices());
    if notices.is_empty() {
      return;
    }
    let state = self.state;
    for notice in notices {
      let key = format!("{CHANGE_PREFIX}{}", notice.id);
      self
        .changes
        .borrow_mut()
        .insert(key.clone(), notice.entry.clone());
      let author = self
        .state
        .read(|backend| backend.user(notice.changed_by))
        .map(|user| user.display_name)
        .unwrap_or_default();
      let id = notice.id;
      let i18n = self.i18n;
      leptos::task::spawn_local(async move {
        if load_texts(i18n).await
          && let Some(mode) = state.try_read(|backend| backend.push_content_mode())
        {
          let notification = change_notification(i18n, &key, &notice, &author, &mode);
          tauri::show_notification(&notification).await;
        }
      });
      self
        .state
        .write(|backend| backend.calendar_command(CalendarCommand::DismissChangeNotice { id }));
    }
  }

  /// Shows what is due, withdraws what was handled, and sleeps until the next reminder.
  fn plan(self: &Rc<Self>) {
    if let Some(handle) = self.timer.borrow_mut().take() {
      handle.clear();
    }
    if !crate::os_alerts::is_notifying_tab() {
      return;
    }
    let me = self.state.me().id;
    let now = now_ms();
    let checked_key = format!("{CHECKED_KEY}{me}");
    let maybe_missed_since = load_string(&checked_key)
      .and_then(|text| text.parse::<i64>().ok())
      .map(|since| since.max(now - MAX_MISSED_MS));
    let zone = local_time_zone();
    let planned = self
      .state
      .read(|backend| backend.next_calendar_reminders(now, maybe_missed_since, zone.as_deref(), PLANNED));
    store_string(&checked_key, &now.to_string());
    self.withdraw_handled(&planned);
    let shown_key = format!("{SHOWN_KEY}{me}");
    let mut already: Vec<String> = load_string(&shown_key)
      .and_then(|text| serde_json::from_str(&text).ok())
      .unwrap_or_default();
    let state = self.state;
    for reminder in planned
      .iter()
      .filter(|reminder| reminder.fire_at_ms <= now + DUE_SLACK_MS)
    {
      self
        .shown
        .borrow_mut()
        .insert(reminder.id.clone(), reminder.clone());
      if already.contains(&reminder.id) {
        continue;
      }
      already.push(reminder.id.clone());
      let i18n = self.i18n;
      let reminder = reminder.clone();
      leptos::task::spawn_local(async move {
        if load_texts(i18n).await
          && let Some(mode) = state.try_read(|backend| backend.push_content_mode())
        {
          let notification = notification(i18n, &reminder, now, &mode);
          tauri::show_notification(&notification).await;
        }
      });
    }
    // Only the IDs still planned are kept: the list stays as long as the plan.
    already.retain(|id| planned.iter().any(|reminder| &reminder.id == id));
    if let Ok(text) = serde_json::to_string(&already) {
      store_string(&shown_key, &text);
    }
    let maybe_next = planned
      .iter()
      .map(|reminder| reminder.fire_at_ms)
      .filter(|at| *at > now + DUE_SLACK_MS)
      .min();
    let sleep_ms = maybe_next.map_or(MAX_SLEEP_MS, |at| (at - now).clamp(0, MAX_SLEEP_MS));
    let planner = Rc::clone(self);
    let maybe_handle = set_timeout_with_handle(
      move || {
        if planner.state.is_alive() {
          planner.plan();
        }
      },
      Duration::from_millis(u64::try_from(sleep_ms).unwrap_or(0)),
    );
    match maybe_handle {
      Ok(handle) => *self.timer.borrow_mut() = Some(handle),
      Err(_) => tracing::debug!("could not plan the next calendar reminder"),
    }
  }

  /// Takes down the notifications of reminders the plan no longer has: handled here or on another
  /// device, or the entry changed.
  fn withdraw_handled(&self, planned: &[ReminderView]) {
    let gone: Vec<String> = self
      .shown
      .borrow()
      .keys()
      .filter(|id| !planned.iter().any(|reminder| &reminder.id == *id))
      .cloned()
      .collect();
    if gone.is_empty() {
      return;
    }
    let tags: Vec<NotificationTag> = gone.iter().map(|id| NotificationTag::calendar(id)).collect();
    {
      let mut shown = self.shown.borrow_mut();
      for id in &gone {
        shown.remove(id);
      }
    }
    leptos::task::spawn_local(async move { tauri::withdraw_tags(&tags).await });
  }
}

/// A reminder as a notification (docs/calendar.md §8.1): meetings with Join and Open chat, tasks
/// with Done, events with Dismiss; Snooze on all. The entry's title is its name; calendar,
/// organizer and place are content, as on the phones. Without names only "Calendar reminder".
fn notification(
  i18n: I18n,
  reminder: &ReminderView,
  now: i64,
  mode: &PushContentMode,
) -> LimitedNotification {
  let button = |action: NotificationAction, key: &str| NotificationButton {
    action,
    label: i18n.t(key),
  };
  let actions = match (reminder.kind, reminder.maybe_meeting.is_some()) {
    (EntryKindView::Task, _) => vec![
      button(NotificationAction::Complete, "calendar-reminder-done"),
      button(NotificationAction::Snooze, "calendar-reminder-snooze"),
    ],
    (EntryKindView::Event, true) => vec![
      button(NotificationAction::JoinMeeting, "meetings-join"),
      button(NotificationAction::OpenChat, "calendar-reminder-open-chat"),
      button(NotificationAction::Snooze, "calendar-reminder-snooze"),
    ],
    (EntryKindView::Event, false) => vec![
      button(NotificationAction::Snooze, "calendar-reminder-snooze"),
      button(NotificationAction::Dismiss, "calendar-reminder-dismiss"),
    ],
  };
  let time = reminder_time(i18n, reminder, now);
  LimitedNotification::new(
    mode,
    NotificationTag::calendar(&reminder.id),
    OsNotificationKind::CalendarReminder,
    i18n.t("calendar-reminder-private"),
  )
  .with_names(|| Words {
    title: reminder.title.clone(),
    maybe_body: Some(time.clone()),
    maybe_picture: None,
  })
  .with_text(|| Some(reminder_details(i18n, reminder, time.clone())))
  .with_actions(actions)
}

/// A change somebody made to a team calendar the user follows: the entry's title is its name, who
/// changed it in which calendar is content.
fn change_notification(
  i18n: I18n,
  key: &str,
  notice: &CalendarChangeNotice,
  author: &str,
  mode: &PushContentMode,
) -> LimitedNotification {
  let change_key = match notice.change {
    EntryChange::Created => "calendar-change-created",
    EntryChange::Deleted => "calendar-change-deleted",
    EntryChange::Changed | EntryChange::Unknown => "calendar-change-changed",
  };
  LimitedNotification::new(
    mode,
    NotificationTag::calendar(key),
    OsNotificationKind::CalendarReminder,
    i18n.t("calendar-change-private"),
  )
  .with_names(|| Words {
    title: if notice.title.is_empty() {
      i18n.t("calendar-no-title")
    } else {
      notice.title.clone()
    },
    // What happened, as the title only names the entry.
    maybe_body: Some(i18n.t("calendar-change-private")),
    maybe_picture: None,
  })
  .with_text(|| {
    let calendar = if notice.calendar_name.is_empty() {
      i18n.t("calendar-default-name")
    } else {
      notice.calendar_name.clone()
    };
    Some(i18n.t_with(change_key, &[("name", author), ("calendar", &calendar)]))
  })
}

/// "In 10 min · 10:00–10:30", "Due today 17:00", "Overdue since 09:00".
fn reminder_time(i18n: I18n, reminder: &ReminderView, now: i64) -> String {
  let locale = i18n.locale().tag();
  let start = reminder.occurrence_starts_at_ms;
  match reminder.kind {
    EntryKindView::Task if start < now => i18n.t_with(
      "calendar-reminder-overdue",
      &[("time", &format_time(start, locale))],
    ),
    EntryKindView::Task => i18n.t_with("calendar-reminder-due", &[("time", &format_time(start, locale))]),
    EntryKindView::Event if reminder.is_all_day => i18n.t("calendar-all-day"),
    EntryKindView::Event => {
      let minutes = usize::try_from(((start - now).max(0) + 59_999) / 60_000).unwrap_or(0);
      let span = format!(
        "{}–{}",
        format_time(start, locale),
        format_time(reminder.occurrence_ends_at_ms, locale)
      );
      if minutes == 0 {
        i18n.t_with("calendar-reminder-now", &[("span", &span)])
      } else {
        i18n.t_count_with("calendar-reminder-in", minutes, &[("span", &span)])
      }
    },
  }
}

/// "In 10 min · 10:00–10:30 · Calendar · Room A".
fn reminder_details(i18n: I18n, reminder: &ReminderView, time: String) -> String {
  let mut parts = vec![time];
  if !reminder.calendar_name.is_empty() {
    parts.push(reminder.calendar_name.clone());
  } else {
    parts.push(i18n.t("calendar-default-name"));
  }
  if let Some(organizer) = &reminder.maybe_organizer {
    parts.push(i18n.t_with("meetings-organizer", &[("name", organizer)]));
  }
  if let Some(location) = &reminder.maybe_location {
    parts.push(location.clone());
  }
  parts.join(" · ")
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::Locale;
  use crate::model::id_from_raw;
  use teamcraft_proto::CalendarEventId;

  const START: i64 = 1_792_540_800_000;

  #[test]
  fn the_title_is_a_name_and_calendar_organizer_and_place_are_content() {
    each_mode(|i18n, mode| {
      let shown = notification(i18n, &reminder(), START, mode);
      let time = reminder_time(i18n, &reminder(), START);
      let details = format!("{time} · Team · Organized by Alice · Room A");
      let (title, maybe_body) = match mode {
        PushContentMode::Full => ("Budget", Some(details)),
        PushContentMode::Sender => ("Budget", Some(time)),
        PushContentMode::Generic | PushContentMode::Unknown(_) => ("Calendar reminder", None),
      };
      assert_eq!(shown.worded().title, title, "{mode:?}");
      assert_eq!(shown.worded().maybe_body, maybe_body, "{mode:?}");
    });
  }

  #[test]
  fn who_changed_an_entry_in_which_calendar_is_content() {
    each_mode(|i18n, mode| {
      let notice = CalendarChangeNotice {
        id: 1,
        entry: entry(),
        title: "Budget".into(),
        calendar_name: "Team".into(),
        change: EntryChange::Created,
        changed_by: id_from_raw(2),
        at_ms: START,
      };
      let shown = change_notification(i18n, "change-1", &notice, "Alice", mode);
      let (title, maybe_body) = match mode {
        PushContentMode::Full => ("Budget", Some("Alice created an event in Team")),
        PushContentMode::Sender => ("Budget", Some("Change in a team calendar")),
        PushContentMode::Generic | PushContentMode::Unknown(_) => ("Change in a team calendar", None),
      };
      assert_eq!(shown.worded().title, title, "{mode:?}");
      assert_eq!(shown.worded().maybe_body.as_deref(), maybe_body, "{mode:?}");
    });
  }

  fn each_mode(check: impl Fn(I18n, &PushContentMode)) {
    Owner::new().with(|| {
      let i18n = I18n::new(Locale::En);
      for mode in [
        PushContentMode::Full,
        PushContentMode::Sender,
        PushContentMode::Generic,
        PushContentMode::Unknown("later".into()),
      ] {
        check(i18n, &mode);
      }
    });
  }

  fn reminder() -> ReminderView {
    ReminderView {
      id: "a".into(),
      entry: entry(),
      kind: EntryKindView::Event,
      fire_at_ms: START,
      occurrence_starts_at_ms: START,
      occurrence_ends_at_ms: START + 1_800_000,
      is_missed: false,
      title: "Budget".into(),
      maybe_location: Some("Room A".into()),
      calendar_name: "Team".into(),
      is_all_day: false,
      maybe_meeting: None,
      maybe_organizer: Some("Alice".into()),
      assignees: Vec::new(),
    }
  }

  fn entry() -> EntryRef {
    EntryRef {
      calendar_id: id_from_raw(1),
      event_id: CalendarEventId::parse("6f1c1f8e-4c0b-4b8a-9d2e-1a2b3c4d5e6f").unwrap(),
      maybe_recurrence_key: None,
    }
  }
}
