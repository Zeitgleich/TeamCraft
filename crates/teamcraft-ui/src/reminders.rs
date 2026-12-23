//! The user's own reminders on the desktop and in the browser (docs/reminders.md): "Remind me" on a
//! message and `/remind`. They live in the encrypted account data; this shows them when they are
//! due, as a toast and a system notification with Snooze and Dismiss, one timer sleeping until the
//! next.
//!
//! Handled once, gone everywhere: a snoozed or dismissed reminder changes in the account data, and a
//! notification whose reminder is gone or moved is withdrawn. A reminder the user saw here is
//! marked shown, so a device that wakes up later stays quiet; one that came due while nobody was at
//! this window isn't, so the phone still rings.
//!
//! Like the calendar's planner, only [`start`] and [`handle_action`] are in the signed-in app; the
//! rest loads with the first turn (`areas.rs`).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use leptos::leptos_dom::helpers::{TimeoutHandle, set_timeout_with_handle};
use leptos::prelude::*;
use teamcraft_client_api::os_notify::{
  NotificationAction, NotificationButton, NotificationSound, NotificationTag, OsNotification,
  OsNotificationKind,
};
use teamcraft_client_api::reminders::{
  LocalReminder, REMINDER_SNOOZE_MS, RemindedMessageStanding, Reminder, ReminderCommand, ReminderId,
  ReminderSubject,
};
use teamcraft_proto::PushContentMode;

use crate::auth::tauri;
use crate::call_alerts::may_name_names;
use crate::clock::now_ms;
use crate::components::app::{on_document, on_window};
use crate::components::message_actions::excerpt;
use crate::feedback::PendingAction;
use crate::i18n::I18n;
use crate::model::TimestampMs;
use crate::os_alerts::is_window_in_front;
use crate::settings::{load_json, load_string, remove, store_json};
use crate::slash::ReminderTime;
use crate::state::{AppState, ToastAction};

const MS_PER_MINUTE: i64 = 60_000;
const MS_PER_DAY: i64 = 24 * 60 * MS_PER_MINUTE;
/// The timer wakes up at the latest this long after planning, a safety net for timers the browser
/// or the system dropped; changes come through the core's mark, not by polling.
const MAX_SLEEP_MS: i64 = 6 * 3_600_000;
/// A reminder may show this much early (timer jitter).
const DUE_SLACK_MS: i64 = 1_000;
/// A reminder this late was slept through: another device may have shown it.
const LATE_MS: i64 = 60_000;
/// How long a late one waits for the account data of the other devices before it shows.
const CATCH_UP_MS: i64 = 20_000;
/// Storage key prefix of the alerts this device gave; the user ID follows.
const ALERTED_KEY: &str = "teamcraft.reminders.alerted.";
/// Where versions before the account data kept `/remind`, on this device only.
const LOCAL_KEY: &str = "teamcraft.reminders";

/// What the planner is asked to do (in its module, [`run_turn`]).
pub enum Turn {
  /// Read the reminders again: show what is due, withdraw what was handled, sleep until the next.
  Plan,
  /// The user came back to the window.
  Return,
  /// The user chose `action` on the notification of the reminder `id`.
  Action { id: String, action: NotificationAction },
}

struct Planner {
  state: AppState,
  i18n: I18n,
  timer: RefCell<Option<TimeoutHandle>>,
  open: RefCell<Vec<Reminder>>,
  /// The time each notification shown now was for.
  shown: RefCell<BTreeMap<ReminderId, TimestampMs>>,
  /// Late reminders waiting for the other devices' word, since when.
  late_since: RefCell<BTreeMap<String, TimestampMs>>,
  /// The newest read; an older one that answers later is dropped.
  read: Cell<u32>,
}

thread_local! {
  /// The planner of this page, for the notification actions.
  static PLANNER: RefCell<Option<Rc<Planner>>> = const { RefCell::new(None) };
}

/// Starts watching the reminders once after sign-in.
pub fn start(state: AppState, i18n: I18n) {
  let mark = Memo::new(move |_| state.read(|backend| backend.reminders_mark()));
  Effect::new(move |_| {
    let _ = mark.get();
    untrack(|| turn(state, i18n, Turn::Plan));
  });
  // A computer that slept comes back with its timers behind.
  let on_return = move || {
    if state.is_alive() && is_window_in_front() {
      turn(state, i18n, Turn::Return);
    }
  };
  on_window("focus", on_return);
  on_document("visibilitychange", on_return);
}

/// What the user chose on a reminder's notification.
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

/// When a `/remind` fires, on this device's clock. `start_of_today` is local midnight, so `At` means
/// the next such time.
pub fn due_time(when: ReminderTime, now: TimestampMs, start_of_today: TimestampMs) -> TimestampMs {
  match when {
    ReminderTime::In { minutes } => now.saturating_add(i64::from(minutes) * MS_PER_MINUTE),
    ReminderTime::At { minute_of_day } => {
      let today = start_of_today + i64::from(minute_of_day) * MS_PER_MINUTE;
      if today > now { today } else { today + MS_PER_DAY }
    },
  }
}

/// Moves the `/remind` reminders of an earlier version into the account data, once: the core adds
/// one it knows already only once, and they leave this device when the core has them.
fn take_over_local(state: AppState) {
  let Some(notes) = load_string(LOCAL_KEY).map(|text| local_reminders(&text)) else {
    return;
  };
  if notes.is_empty() {
    remove(LOCAL_KEY);
    return;
  }
  PendingAction::new().run_and_then(
    || state.write(|backend| backend.reminder_command(ReminderCommand::TakeOverLocal { notes })),
    || remove(LOCAL_KEY),
  );
}

fn local_reminders(text: &str) -> Vec<LocalReminder> {
  serde_json::from_str(text).unwrap_or_default()
}

/// Hands `turn` to the planner's module, loading it the first time.
fn turn(state: AppState, i18n: I18n, turn: Turn) {
  leptos::task::spawn_local(async move {
    if let Err(error) = crate::areas::own_reminders(state, i18n, turn).await {
      tracing::debug!(%error, "the reminders' module did not load: the turn waits for the next one");
    }
  });
}

/// A turn of the planner, in its module: the planner is made with the first one after sign-in
/// (again after a sign-out, when the one before belongs to a gone app state).
pub(crate) fn run_turn(state: AppState, i18n: I18n, turn: Turn) {
  if !state.is_alive() {
    return;
  }
  let planner = PLANNER.with(|slot| {
    let mut slot = slot.borrow_mut();
    match slot.as_ref() {
      Some(planner) if planner.state.is_alive() => planner.clone(),
      _ => {
        let planner = Rc::new(Planner {
          state,
          i18n,
          timer: RefCell::new(None),
          open: RefCell::new(Vec::new()),
          shown: RefCell::new(BTreeMap::new()),
          late_since: RefCell::new(BTreeMap::new()),
          read: Cell::new(0),
        });
        *slot = Some(planner.clone());
        take_over_local(state);
        planner
      },
    }
  });
  match turn {
    Turn::Plan => planner.read_and_plan(),
    Turn::Return => {
      if !planner.open.borrow().is_empty() {
        planner.plan();
      }
    },
    Turn::Action { id, action } => planner.act(&ReminderId::from_raw(id), action),
  }
}

impl Planner {
  fn read_and_plan(self: &Rc<Self>) {
    let read = self.read.get().wrapping_add(1);
    self.read.set(read);
    let planner = Rc::clone(self);
    leptos::task::spawn_local(async move {
      match crate::remote_backend::reminders().await {
        // async-ok: `read` is a plain cell of the planner.
        Ok(overview) if planner.state.is_alive() && planner.read.get() == read => {
          planner
            .state
            .server_offset_ms
            .try_set_value(overview.server_offset_ms);
          *planner.open.borrow_mut() = overview.reminders;
          planner.plan();
        },
        Ok(_) => {},
        Err(error) => tracing::debug!(%error, "the reminders could not be read"),
      }
    });
  }

  fn plan(self: &Rc<Self>) {
    if let Some(handle) = self.timer.borrow_mut().take() {
      handle.clear();
    }
    let now = now_ms();
    let open = self.open.borrow().clone();
    let due: Vec<&Reminder> = open
      .iter()
      .filter(|reminder| reminder.is_due(now + DUE_SLACK_MS))
      .collect();
    self
      .state
      .due_reminders
      .set(u32::try_from(due.len()).unwrap_or(u32::MAX));
    if !crate::os_alerts::is_notifying_tab() {
      return;
    }
    self.withdraw_handled(&open);
    let alerted_key = format!("{ALERTED_KEY}{}", self.state.me().id);
    let mut alerted: BTreeSet<String> = load_json(&alerted_key).unwrap_or_default();
    let mut maybe_next_check = None;
    for reminder in due.iter().filter(|reminder| !reminder.was_shown) {
      let key = reminder.alert_key();
      if !alerted.contains(&key) {
        let waits_ms = self.waits_for_others_ms(reminder, &key, now);
        if waits_ms > 0 {
          maybe_next_check = Some(maybe_next_check.map_or(waits_ms, |next: i64| next.min(waits_ms)));
          continue;
        }
        self.alert(reminder);
        alerted.insert(key);
      }
      if is_window_in_front() {
        self.command(ReminderCommand::NoteShown {
          id: reminder.id.clone(),
          due_at: reminder.due_at,
        });
      }
    }
    // Only the alerts of reminders still due are kept.
    alerted.retain(|key| due.iter().any(|reminder| reminder.alert_key() == *key));
    self
      .late_since
      .borrow_mut()
      .retain(|key, _| due.iter().any(|reminder| reminder.alert_key() == *key));
    store_json(&alerted_key, &alerted);
    let sleep_ms = open
      .iter()
      .map(|reminder| reminder.fires_at - now)
      .filter(|ahead_ms| *ahead_ms > DUE_SLACK_MS)
      .chain(maybe_next_check)
      .min()
      .map_or(MAX_SLEEP_MS, |ahead_ms| ahead_ms.min(MAX_SLEEP_MS));
    if !open.is_empty() {
      self.sleep(sleep_ms);
    }
  }

  /// A computer that slept through a reminder gives the other devices' word a moment to arrive.
  fn waits_for_others_ms(&self, reminder: &Reminder, key: &str, now: TimestampMs) -> i64 {
    if now - reminder.fires_at < LATE_MS {
      return 0;
    }
    let since = *self.late_since.borrow_mut().entry(key.to_owned()).or_insert(now);
    CATCH_UP_MS - (now - since)
  }

  fn sleep(self: &Rc<Self>, sleep_ms: i64) {
    let planner = Rc::clone(self);
    let maybe_handle = set_timeout_with_handle(
      move || {
        // Read again: the message may have changed or gone since it was planned.
        if planner.state.is_alive() {
          planner.read_and_plan();
        }
      },
      Duration::from_millis(u64::try_from(sleep_ms).unwrap_or(0)),
    );
    match maybe_handle {
      Ok(handle) => *self.timer.borrow_mut() = Some(handle),
      Err(_) => tracing::debug!("could not plan the next reminder"),
    }
  }

  fn alert(&self, reminder: &Reminder) {
    self
      .shown
      .borrow_mut()
      .insert(reminder.id.clone(), reminder.due_at);
    let mode = self.state.read(|backend| backend.push_content_mode());
    let notification = notification(self.i18n, reminder, &mode);
    // In the app the names show whatever the notifications may say.
    let text = self.i18n.t_with(
      "reminder-due",
      &[("text", &excerpt(&subject_text(self.i18n, &reminder.subject)))],
    );
    self
      .state
      .show_toast_with_action(text, ToastAction::OpenReminders);
    leptos::task::spawn_local(async move { tauri::show_notification(&notification).await });
  }

  /// Takes down the notifications of reminders dismissed or moved, here or on another device.
  fn withdraw_handled(&self, open: &[Reminder]) {
    let mut shown = self.shown.borrow_mut();
    let mut tags = Vec::new();
    shown.retain(|id, due_at| {
      let is_current = open
        .iter()
        .any(|reminder| reminder.id == *id && reminder.due_at == *due_at);
      if !is_current {
        tags.push(NotificationTag::reminder(id.as_str()));
      }
      is_current
    });
    if !tags.is_empty() {
      leptos::task::spawn_local(async move { tauri::withdraw_tags(&tags).await });
    }
  }

  fn act(&self, id: &ReminderId, action: NotificationAction) {
    let maybe_reminder = self
      .open
      .borrow()
      .iter()
      .find(|reminder| reminder.id == *id)
      .cloned();
    match action {
      NotificationAction::Snooze => {
        // Counted from the server's clock, like every new time.
        let offset_ms = self.state.server_offset_ms.get_value();
        self.command(ReminderCommand::Change {
          id: id.clone(),
          due_at: now_ms() + offset_ms + REMINDER_SNOOZE_MS,
          maybe_text: None,
        });
      },
      NotificationAction::Dismiss => self.command(ReminderCommand::Dismiss { id: id.clone() }),
      _ => match maybe_reminder.map(|reminder| reminder.subject) {
        Some(ReminderSubject::Message(message)) if message.standing != RemindedMessageStanding::NoAccess => {
          self.command(ReminderCommand::Dismiss { id: id.clone() });
          self
            .state
            .open_message(message.conversation, message.message, message.maybe_thread);
        },
        // The words, or that nothing is left to open, stand in the list.
        _ => self.state.open_reminders(),
      },
    }
  }

  fn command(&self, command: ReminderCommand) {
    self.state.write(|backend| backend.reminder_command(command));
  }
}

/// What a reminder is about, in one text: the user's words, the message, or why it isn't there.
pub fn subject_text(i18n: I18n, subject: &ReminderSubject) -> String {
  match subject {
    ReminderSubject::Note { text } => text.clone(),
    ReminderSubject::Message(message) => match message.standing {
      RemindedMessageStanding::Available if message.body.trim().is_empty() => i18n.t("reminder-attachment"),
      RemindedMessageStanding::Available => message.body.clone(),
      RemindedMessageStanding::Deleted => i18n.t("reminder-message-deleted"),
      RemindedMessageStanding::NoAccess => i18n.t("reminder-message-no-access"),
      RemindedMessageStanding::NotLoaded | RemindedMessageStanding::Unknown => {
        i18n.t("reminder-message-not-loaded")
      },
    },
  }
}

/// The conversation of a reminded message as the lists call it; `None` for a note and without access.
pub fn conversation_label(i18n: I18n, subject: &ReminderSubject) -> Option<String> {
  match subject {
    ReminderSubject::Message(message) if message.is_notes_to_self => Some(i18n.t("notes-title")),
    ReminderSubject::Message(message) if !message.conversation_name.is_empty() => {
      Some(message.conversation_name.clone())
    },
    _ => None,
  }
}

/// What the workspace policy allows on a lock screen, like a message's notification
/// (`notifier::limited_to`): the text only in full mode, the user's own words too, the conversation
/// with names; otherwise only that a reminder is due.
fn notification(i18n: I18n, reminder: &Reminder, mode: &PushContentMode) -> OsNotification {
  let maybe_body = (*mode == PushContentMode::Full).then(|| {
    let text = excerpt(&subject_text(i18n, &reminder.subject));
    match &reminder.subject {
      ReminderSubject::Message(message) if !message.author_name.is_empty() => {
        format!("{}: {text}", message.author_name)
      },
      _ => text,
    }
  });
  let title = match conversation_label(i18n, &reminder.subject).filter(|_| may_name_names(mode)) {
    Some(conversation) => i18n.t_with("reminder-title-in", &[("conversation", &conversation)]),
    None => i18n.t("reminder-title"),
  };
  OsNotification {
    tag: NotificationTag::reminder(reminder.id.as_str()),
    kind: OsNotificationKind::Reminder,
    title,
    maybe_body,
    actions: vec![
      NotificationButton {
        action: NotificationAction::Snooze,
        label: i18n.t("reminder-snooze"),
      },
      NotificationButton {
        action: NotificationAction::Dismiss,
        label: i18n.t("reminder-dismiss"),
      },
    ],
    maybe_reply: None,
    maybe_picture: None,
    sound: NotificationSound::System,
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_client_api::reminders::RemindedMessage;

  use super::*;
  use crate::i18n::Locale;
  use crate::model::id_from_raw;

  #[test]
  fn relative_and_clock_times_resolve_to_the_next_occurrence() {
    let midnight = 1_000 * MS_PER_DAY;
    let now = midnight + 15 * 60 * MS_PER_MINUTE;
    assert_eq!(
      due_time(ReminderTime::In { minutes: 10 }, now, midnight),
      now + 10 * MS_PER_MINUTE
    );
    let at = |hour: u16| {
      due_time(
        ReminderTime::At {
          minute_of_day: hour * 60,
        },
        now,
        midnight,
      )
    };
    assert_eq!(at(16), midnight + 16 * 60 * MS_PER_MINUTE);
    assert_eq!(at(9), midnight + MS_PER_DAY + 9 * 60 * MS_PER_MINUTE);
  }

  #[test]
  fn reminders_of_an_earlier_version_are_read_and_nonsense_is_none() {
    assert_eq!(
      local_reminders(r#"[{"due_at":10,"text":"a"}]"#),
      [LocalReminder {
        due_at: 10,
        text: "a".into()
      }]
    );
    assert!(local_reminders("nonsense").is_empty());
  }

  #[test]
  fn a_notification_shows_no_more_than_the_workspace_policy_allows() {
    let owner = Owner::new();
    owner.with(|| {
      let i18n = I18n::new(Locale::En);
      let message = reminder(ReminderSubject::Message(RemindedMessage {
        conversation: id_from_raw(1),
        message: id_from_raw(2),
        maybe_thread: None,
        standing: RemindedMessageStanding::Available,
        conversation_name: "planning".into(),
        is_notes_to_self: false,
        author_name: "Alice".into(),
        body: "lunch at noon?".into(),
      }));
      let note = reminder(ReminderSubject::Note {
        text: "water the plants".into(),
      });
      let hidden = i18n.t("reminder-title");
      let named = i18n.t_with("reminder-title-in", &[("conversation", "planning")]);
      let unknown = PushContentMode::Unknown("later".into());
      for (mode, title, maybe_message, maybe_note) in [
        (
          PushContentMode::Full,
          &named,
          Some("Alice: lunch at noon?"),
          Some("water the plants"),
        ),
        (PushContentMode::Sender, &named, None, None),
        (PushContentMode::Generic, &hidden, None, None),
        (unknown, &hidden, None, None),
      ] {
        let of_message = notification(i18n, &message, &mode);
        assert_eq!(&of_message.title, title, "{mode:?}");
        assert_eq!(of_message.maybe_body.as_deref(), maybe_message, "{mode:?}");
        let of_note = notification(i18n, &note, &mode);
        assert_eq!(of_note.title, hidden, "{mode:?}");
        assert_eq!(of_note.maybe_body.as_deref(), maybe_note, "{mode:?}");
      }
    });
  }

  fn reminder(subject: ReminderSubject) -> Reminder {
    Reminder {
      id: ReminderId::from_raw("note/a"),
      due_at: 10,
      fires_at: 10,
      was_shown: false,
      subject,
    }
  }
}
