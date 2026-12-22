//! Changes to the user's own reminders and the clock they are set by (docs/reminders.md).

use teamcraft_client_api::reminders::{
  LocalReminder, MAX_OPEN_REMINDERS, MAX_REMINDER_TEXT_CHARS, ReminderCommand, ReminderRefusal, text_refusal,
  time_refusal,
};
use teamcraft_proto::{ConversationId, MessageId};

use super::Client;
use crate::api::ServerApi;
use crate::error::CoreError;
use crate::read_state;
use crate::reminder_store::{
  ReminderTarget, StoredReminderTarget, is_note_key, message_reminder_key, new_note_key,
};
use crate::store::LocalStore;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  pub(crate) fn run_reminder_command(&mut self, command: ReminderCommand) -> Result<(), CoreError> {
    match command {
      ReminderCommand::RemindOfMessage {
        conversation,
        message,
        due_at,
      } => self.remind_of_message(conversation, message, due_at),
      ReminderCommand::RemindOfNote { text, due_at } => {
        let text = checked_text(&text)?;
        self.set_reminder(&new_note_key(), (&ReminderTarget::Note { text }).into(), due_at)
      },
      ReminderCommand::Change {
        id,
        due_at,
        maybe_text,
      } => {
        let data = self.account_data();
        // Dismissed on another device meanwhile: it is gone from the list already.
        let Some(reminder) = data.open_reminder(id.as_str()) else {
          return Ok(());
        };
        let target = match maybe_text {
          Some(text) if is_note_key(id.as_str()) => (&ReminderTarget::Note {
            text: checked_text(&text)?,
          })
            .into(),
          _ => reminder.target.clone(),
        };
        self.set_reminder(id.as_str(), target, due_at)
      },
      ReminderCommand::Dismiss { id } => self.change_reminders(DeviceWake::Needed, |data, now| {
        data.dismiss_reminder(id.as_str(), now)
      }),
      // The other devices drop their alarms when they next hear of it; waking them for each one
      // shown would cost the phones more than the rare second alert.
      ReminderCommand::NoteShown { id, due_at } => self.change_reminders(DeviceWake::NotNeeded, |data, _| {
        data.note_reminder_shown(id.as_str(), due_at)
      }),
      ReminderCommand::TakeOverLocal { notes } => self.take_over_local_reminders(&notes),
    }
  }

  fn remind_of_message(
    &mut self,
    conversation: ConversationId,
    message: MessageId,
    due_at: i64,
  ) -> Result<(), CoreError> {
    let stored = self
      .store
      .message_by_server_id(conversation, message)?
      .ok_or(CoreError::ReminderRefused(ReminderRefusal::MessageMissing))?;
    let target = ReminderTarget::Message {
      conversation_id: conversation,
      client_message_id: stored.client_message_id,
      message_id: message,
      maybe_thread_id: stored.maybe_thread_id,
    };
    let key = message_reminder_key(conversation, stored.client_message_id);
    self.set_reminder(&key, (&target).into(), due_at)
  }

  fn set_reminder(&mut self, key: &str, target: StoredReminderTarget, due_at: i64) -> Result<(), CoreError> {
    let now = self.reminder_now_ms();
    // The screen refused a time that has passed; one that passed on the way here rings at once.
    if let Some(refusal) = time_refusal(due_at.max(now.saturating_add(1)), now) {
      return Err(CoreError::ReminderRefused(refusal));
    }
    let data = self.account_data();
    if data.open_reminder(key).is_none() && data.open_reminder_count() >= MAX_OPEN_REMINDERS {
      return Err(CoreError::ReminderRefused(ReminderRefusal::TooMany));
    }
    self.change_reminders(DeviceWake::Needed, |data, now| {
      data.set_reminder(key, target, due_at, now);
      true
    })
  }

  /// All of them, past the limit too and whatever their time: they are the user's already.
  fn take_over_local_reminders(&mut self, notes: &[LocalReminder]) -> Result<(), CoreError> {
    self.change_reminders(DeviceWake::Needed, |data, now| {
      let mut has_changed = false;
      for note in notes {
        let text: String = note.text.trim().chars().take(MAX_REMINDER_TEXT_CHARS).collect();
        has_changed |= !text.is_empty() && data.take_over_local_reminder(note.due_at, &text, now);
      }
      has_changed
    })
  }

  fn change_reminders(
    &mut self,
    wake: DeviceWake,
    change: impl FnOnce(&mut crate::account_data::AccountData, i64) -> bool,
  ) -> Result<(), CoreError> {
    let now = self.reminder_now_ms();
    let mut has_changed = false;
    self.update_account_data(|data, _| {
      has_changed = change(data, now);
      has_changed
    })?;
    if !has_changed {
      return Ok(());
    }
    self.sync.should_wake_devices |= wake == DeviceWake::Needed;
    self.sync.is_reminder_waiting = true;
    self.persist_sync()?;
    read_state::update_marks(&self.store, |marks| marks.reminders += 1)
  }

  /// The server's time, also before its first answer of this run.
  fn reminder_now_ms(&self) -> i64 {
    self
      .now_ms()
      .saturating_add(super::server_clock_offset_ms(&self.store))
  }
}

/// Whether the user's sleeping phones have to hear of a change now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeviceWake {
  Needed,
  NotNeeded,
}

fn checked_text(text: &str) -> Result<String, CoreError> {
  match text_refusal(text) {
    Some(refusal) => Err(CoreError::ReminderRefused(refusal)),
    None => Ok(text.trim().to_owned()),
  }
}
