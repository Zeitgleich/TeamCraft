//! Reminders ("Remind me" on a message, `/remind`; docs/reminders.md): the user's own, kept in the
//! encrypted account data and fired by each device from there, so the server learns neither that a
//! reminder exists nor when it is due. This module has what the clients share: the view, the
//! commands, the rules a new time is checked by, and which reminders a device shows now.

use serde::{Deserialize, Serialize};

use crate::model::{ConversationId, MessageId, ThreadId, TimestampMs};

/// Open reminders a person may have. They travel in the key bag, which has a size limit.
pub const MAX_OPEN_REMINDERS: usize = 100;
/// Characters of a reminder's own text.
pub const MAX_REMINDER_TEXT_CHARS: usize = 500;
/// How far ahead a reminder may be.
pub const MAX_REMINDER_DAYS: i64 = 366;
/// "Snooze" on a notification.
pub const REMINDER_SNOOZE_MS: i64 = 15 * 60_000;

const MS_PER_DAY: i64 = 24 * 3_600_000;

/// Names a reminder on all of the user's devices. Opaque to the clients.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReminderId(String);

impl ReminderId {
  pub fn from_raw(raw: impl Into<String>) -> Self {
    Self(raw.into())
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }
}

/// An open reminder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
  pub id: ReminderId,
  /// Server time: what the screens show and a new time is compared with.
  pub due_at: TimestampMs,
  /// The same moment on this device's clock, which may be wrong: what alarms are set for.
  pub fires_at: TimestampMs,
  /// A device showed this reminder for this time to the user. No other device alerts again.
  #[serde(default)]
  pub was_shown: bool,
  pub subject: ReminderSubject,
}

/// What a reminder is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReminderSubject {
  /// The user's own words (`/remind`).
  Note {
    text: String,
  },
  Message(RemindedMessage),
}

/// The message of a reminder as this device knows it now. The reminder itself holds only its IDs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemindedMessage {
  pub conversation: ConversationId,
  pub message: MessageId,
  #[serde(default)]
  pub maybe_thread: Option<ThreadId>,
  pub standing: RemindedMessageStanding,
  /// Empty without access, and for the user's notes to themself.
  #[serde(default)]
  pub conversation_name: String,
  #[serde(default)]
  pub is_notes_to_self: bool,
  /// Empty unless the message is there.
  #[serde(default)]
  pub author_name: String,
  /// The message's text (markdown); empty unless it is there, and for files without text.
  #[serde(default)]
  pub body: String,
}

/// Whether the message of a reminder can still be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemindedMessageStanding {
  Available,
  /// Not on this device: not loaded yet, or past the retention.
  NotLoaded,
  Deleted,
  /// The user is no longer in the conversation.
  NoAccess,
  #[serde(other)]
  Unknown,
}

/// The open reminders, soonest first, and the clock new ones are computed from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReminderOverview {
  pub reminders: Vec<Reminder>,
  /// How far the server's clock is ahead of this device's: "in 1 hour" is an hour from now also on a
  /// device whose clock is wrong. Not the time itself, which would make every answer a new one.
  pub server_offset_ms: i64,
}

/// A change to the reminders.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum ReminderCommand {
  /// Reminds of a message. A message has one reminder: a second one moves it.
  RemindOfMessage {
    conversation: ConversationId,
    message: MessageId,
    due_at: TimestampMs,
  },
  RemindOfNote {
    text: String,
    due_at: TimestampMs,
  },
  /// A new time ("Snooze" too), and for a note maybe a new text.
  Change {
    id: ReminderId,
    due_at: TimestampMs,
    #[serde(rename = "text", default, skip_serializing_if = "Option::is_none")]
    maybe_text: Option<String>,
  },
  /// Done with or deleted: gone on every device.
  Dismiss {
    id: ReminderId,
  },
  /// The user saw it on this device, for this time.
  NoteShown {
    id: ReminderId,
    due_at: TimestampMs,
  },
  /// Takes over the reminders an earlier version kept in this browser or desktop app only.
  TakeOverLocal {
    notes: Vec<LocalReminder>,
  },
}

/// A `/remind` reminder as earlier versions kept it, in the local storage of one device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalReminder {
  pub due_at: TimestampMs,
  pub text: String,
}

/// Why a reminder can't be set like this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReminderRefusal {
  EmptyText,
  TextTooLong,
  NotInFuture,
  TooFar,
  TooMany,
  /// The message is not on this device, or not sent yet.
  MessageMissing,
}

impl ReminderRefusal {
  /// Stable name on the wire (`crate::failure`).
  pub fn as_str(self) -> &'static str {
    match self {
      Self::EmptyText => "empty_text",
      Self::TextTooLong => "text_too_long",
      Self::NotInFuture => "not_in_future",
      Self::TooFar => "too_far",
      Self::TooMany => "too_many",
      Self::MessageMissing => "message_missing",
    }
  }

  pub(crate) fn from_wire(name: &str) -> Option<Self> {
    [
      Self::EmptyText,
      Self::TextTooLong,
      Self::NotInFuture,
      Self::TooFar,
      Self::TooMany,
      Self::MessageMissing,
    ]
    .into_iter()
    .find(|refusal| refusal.as_str() == name)
  }
}

/// Checks a reminder's time.
pub fn time_refusal(due_at: TimestampMs, server_now: TimestampMs) -> Option<ReminderRefusal> {
  if due_at <= server_now {
    Some(ReminderRefusal::NotInFuture)
  } else if due_at > server_now.saturating_add(MAX_REMINDER_DAYS * MS_PER_DAY) {
    Some(ReminderRefusal::TooFar)
  } else {
    None
  }
}

/// Checks a note's text.
pub fn text_refusal(text: &str) -> Option<ReminderRefusal> {
  if text.trim().is_empty() {
    Some(ReminderRefusal::EmptyText)
  } else if text.chars().count() > MAX_REMINDER_TEXT_CHARS {
    Some(ReminderRefusal::TextTooLong)
  } else {
    None
  }
}

impl Reminder {
  /// Whether its time has come on this device's clock.
  pub fn is_due(&self, now_ms: TimestampMs) -> bool {
    self.fires_at <= now_ms
  }

  /// Names the alert of this reminder for this time: a snoozed one alerts again under a new name.
  pub fn alert_key(&self) -> String {
    format!("{}@{}", self.id.as_str(), self.due_at)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const NOW: TimestampMs = 1_800_000_000_000;

  #[test]
  fn the_time_lies_ahead_and_within_a_year() {
    assert_eq!(time_refusal(NOW, NOW), Some(ReminderRefusal::NotInFuture));
    assert_eq!(time_refusal(NOW + 1, NOW), None);
    let latest = NOW + MAX_REMINDER_DAYS * MS_PER_DAY;
    assert_eq!(time_refusal(latest, NOW), None);
    assert_eq!(time_refusal(latest + 1, NOW), Some(ReminderRefusal::TooFar));
  }

  #[test]
  fn a_text_is_there_and_bounded() {
    assert_eq!(text_refusal(" \n"), Some(ReminderRefusal::EmptyText));
    assert_eq!(text_refusal(&"ü".repeat(MAX_REMINDER_TEXT_CHARS)), None);
    assert_eq!(
      text_refusal(&"ü".repeat(MAX_REMINDER_TEXT_CHARS + 1)),
      Some(ReminderRefusal::TextTooLong)
    );
  }

  #[test]
  fn the_wire_form_the_mobile_apps_write_stays() {
    let command: ReminderCommand =
      serde_json::from_str(r#"{"command":"change","id":"note/a","due_at":5}"#).unwrap();
    assert_eq!(
      command,
      ReminderCommand::Change {
        id: ReminderId::from_raw("note/a"),
        due_at: 5,
        maybe_text: None
      }
    );
    let note = Reminder {
      id: ReminderId::from_raw("note/a"),
      due_at: 5,
      fires_at: 7,
      was_shown: false,
      subject: ReminderSubject::Note { text: "Call".into() },
    };
    assert_eq!(
      serde_json::to_string(&note).unwrap(),
      r#"{"id":"note/a","due_at":5,"fires_at":7,"was_shown":false,"subject":{"kind":"note","text":"Call"}}"#
    );
    let standing: RemindedMessageStanding = serde_json::from_str("\"later_kind\"").unwrap();
    assert_eq!(standing, RemindedMessageStanding::Unknown);
  }

  #[test]
  fn a_snoozed_reminder_alerts_under_a_new_name() {
    let mut reminder = Reminder {
      id: ReminderId::from_raw("note/a"),
      due_at: 5,
      fires_at: 5,
      was_shown: true,
      subject: ReminderSubject::Note { text: "Call".into() },
    };
    let first = reminder.alert_key();
    reminder.due_at = 9;
    assert_ne!(reminder.alert_key(), first);
  }
}
