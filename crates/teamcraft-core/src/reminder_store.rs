//! The user's own reminders in the account data (docs/reminders.md): "Remind me" on a message and
//! `/remind`. They hold a time and IDs, or the user's own words; never a copy of a message.
//!
//! Every device changes them on its own, so each entry merges by the time of its last change. The
//! times are the server's as far as a device knows it, and a change is always later than the one it
//! replaces: a device whose clock is wrong can't lose what the user did last.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use teamcraft_proto::{ClientMessageId, ConversationId, MessageId, ThreadId};

use crate::account_data::{AccountData, Stamped, StoredJson, saved_key};

const NOTE_PREFIX: &str = "note/";
const MESSAGE_PREFIX: &str = "message/";
/// Notes taken over from a browser's local storage, under a name made from their content.
const LOCAL_NOTE_PREFIX: &str = "note/local/";
const DUE_FIELD: &str = "due_at_ms";
const TARGET_FIELD: &str = "target";
const SHOWN_FIELD: &str = "shown_due_ms";

/// A reminder read from the JSON the account data keeps ([`StoredJson`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredReminder {
  /// Server time.
  pub due_at_ms: i64,
  pub target: StoredReminderTarget,
  /// The `due_at_ms` a device showed this reminder for. A new time makes it stale by itself.
  pub maybe_shown_due_ms: Option<i64>,
}

/// A [`ReminderTarget`] as the account data keeps it: its JSON, so a kind of a newer version merges
/// unchanged and never fails the decoding of the rest. Null once the reminder is gone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredReminderTarget(Value);

/// What a reminder is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReminderTarget {
  Note {
    text: String,
  },
  Message {
    conversation_id: ConversationId,
    client_message_id: ClientMessageId,
    /// Opens the message on a device that doesn't hold it yet.
    message_id: MessageId,
    #[serde(rename = "thread_id", default, skip_serializing_if = "Option::is_none")]
    maybe_thread_id: Option<ThreadId>,
  },
  /// A kind of a newer version.
  #[serde(other)]
  Unknown,
}

/// The reminder of a message: one per message, so two devices that set one at once end up with one.
pub fn message_reminder_key(conversation: ConversationId, message: ClientMessageId) -> String {
  format!("{MESSAGE_PREFIX}{}", saved_key(conversation, message))
}

pub fn new_note_key() -> String {
  format!("{NOTE_PREFIX}{}", ClientMessageId::random())
}

pub fn is_note_key(key: &str) -> bool {
  key.starts_with(NOTE_PREFIX)
}

/// Named by its content, so taking the same local reminders over twice adds nothing.
pub fn local_note_key(due_at_ms: i64, text: &str) -> String {
  // FNV-1a: only tells notes of the same time apart, nothing depends on it being hard to forge.
  let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
    (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
  });
  format!("{LOCAL_NOTE_PREFIX}{due_at_ms}/{hash:016x}")
}

/// Takes the newer side of every reminder. Whether one was shown is kept from both sides: a device
/// that showed it while another one changed the stamp must not make it ring again.
pub(crate) fn merge_reminders(
  local: &mut BTreeMap<String, Stamped<StoredJson>>,
  remote: &BTreeMap<String, Stamped<StoredJson>>,
) {
  for (key, theirs) in remote {
    let Some(ours) = local.get_mut(key) else {
      local.insert(key.clone(), theirs.clone());
      continue;
    };
    let maybe_shown_due_ms = shown_due_ms(&ours.value).max(shown_due_ms(&theirs.value));
    if newer_side(theirs, ours) == Ordering::Greater {
      *ours = theirs.clone();
    }
    if let Some(shown_due_ms) = maybe_shown_due_ms {
      set_shown(&mut ours.value, shown_due_ms);
    }
  }
}

/// The same answer on every device, also for two changes with the same stamp: a removal wins, then
/// the later time.
fn newer_side(a: &Stamped<StoredJson>, b: &Stamped<StoredJson>) -> Ordering {
  (a.updated_at_ms, a.is_removed, due_at_ms(&a.value))
    .cmp(&(b.updated_at_ms, b.is_removed, due_at_ms(&b.value)))
    .then_with(|| target_json(&a.value).cmp(&target_json(&b.value)))
}

fn due_at_ms(stored: &StoredJson) -> Option<i64> {
  stored.0.get(DUE_FIELD).and_then(Value::as_i64)
}

fn shown_due_ms(stored: &StoredJson) -> Option<i64> {
  stored.0.get(SHOWN_FIELD).and_then(Value::as_i64)
}

fn target_json(stored: &StoredJson) -> String {
  stored
    .0
    .get(TARGET_FIELD)
    .map(Value::to_string)
    .unwrap_or_default()
}

fn set_shown(stored: &mut StoredJson, shown_due_ms: i64) {
  set_field(stored, SHOWN_FIELD, shown_due_ms.into());
}

/// Does nothing to an entry that is no object: it holds no reminder.
fn set_field(stored: &mut StoredJson, field: &str, value: Value) {
  if let Some(fields) = stored.0.as_object_mut() {
    fields.insert(field.to_owned(), value);
  }
}

impl StoredReminderTarget {
  pub fn target(&self) -> ReminderTarget {
    serde_json::from_value(self.0.clone()).unwrap_or(ReminderTarget::Unknown)
  }
}

impl From<&ReminderTarget> for StoredReminderTarget {
  fn from(target: &ReminderTarget) -> Self {
    // Plain strings and numbers always encode; null reads as an unknown kind.
    Self(serde_json::to_value(target).unwrap_or_default())
  }
}

impl StoredReminder {
  /// `None` without a time: it can't ring.
  fn read(stored: &StoredJson) -> Option<Self> {
    Some(Self {
      due_at_ms: due_at_ms(stored)?,
      target: StoredReminderTarget(stored.0.get(TARGET_FIELD).cloned().unwrap_or_default()),
      maybe_shown_due_ms: shown_due_ms(stored),
    })
  }

  /// Whether a device showed it for the time it is set to now.
  pub fn was_shown(&self) -> bool {
    self.maybe_shown_due_ms == Some(self.due_at_ms)
  }
}

impl AccountData {
  /// The reminders that aren't dismissed, soonest first.
  pub fn open_reminders(&self) -> Vec<(&str, StoredReminder)> {
    let mut open: Vec<(&str, StoredReminder)> = self
      .reminders
      .iter()
      .filter(|(_, entry)| !entry.is_removed)
      .filter_map(|(key, entry)| Some((key.as_str(), StoredReminder::read(&entry.value)?)))
      .collect();
    open.sort_by_key(|(_, reminder)| reminder.due_at_ms);
    open
  }

  pub fn open_reminder_count(&self) -> usize {
    self.reminders.values().filter(|entry| !entry.is_removed).count()
  }

  pub fn open_reminder(&self, key: &str) -> Option<StoredReminder> {
    self
      .reminders
      .get(key)
      .filter(|entry| !entry.is_removed)
      .and_then(|entry| StoredReminder::read(&entry.value))
  }

  /// Sets the reminder `key`, new or in place of an earlier one.
  pub fn set_reminder(
    &mut self,
    key: &str,
    target: StoredReminderTarget,
    due_at_ms: i64,
    server_now_ms: i64,
  ) {
    let stamp = self.next_reminder_stamp(key, server_now_ms);
    let mut value = StoredJson(Value::Object(serde_json::Map::new()));
    set_field(&mut value, DUE_FIELD, due_at_ms.into());
    set_field(&mut value, TARGET_FIELD, target.0);
    self.reminders.insert(
      key.to_owned(),
      Stamped {
        value,
        updated_at_ms: stamp,
        is_removed: false,
      },
    );
  }

  /// Dismisses the reminder on all devices; its text goes at once. Returns whether it was open.
  pub fn dismiss_reminder(&mut self, key: &str, server_now_ms: i64) -> bool {
    if self.open_reminder(key).is_none() {
      return false;
    }
    let stamp = self.next_reminder_stamp(key, server_now_ms);
    if let Some(entry) = self.reminders.get_mut(key) {
      set_field(&mut entry.value, TARGET_FIELD, Value::Null);
      entry.updated_at_ms = stamp;
      entry.is_removed = true;
    }
    true
  }

  /// A device showed the reminder for `due_at_ms`. Doesn't count as a change of the reminder: it
  /// must not win over a snooze made elsewhere at the same time. Returns whether it is news.
  pub fn note_reminder_shown(&mut self, key: &str, due_at_ms: i64) -> bool {
    let is_news = self
      .open_reminder(key)
      .is_some_and(|reminder| reminder.due_at_ms == due_at_ms && !reminder.was_shown());
    if is_news && let Some(entry) = self.reminders.get_mut(key) {
      set_shown(&mut entry.value, due_at_ms);
    }
    is_news
  }

  /// Adds a note from a browser's local storage unless it was taken over before, also when it was
  /// dismissed since. Returns whether it was added.
  pub fn take_over_local_reminder(&mut self, due_at_ms: i64, text: &str, server_now_ms: i64) -> bool {
    let key = local_note_key(due_at_ms, text);
    if self.reminders.contains_key(&key) {
      return false;
    }
    let target = ReminderTarget::Note {
      text: text.to_owned(),
    };
    self.set_reminder(&key, (&target).into(), due_at_ms, server_now_ms);
    true
  }

  /// Later than the entry's last change, whatever the clocks said then and say now.
  fn next_reminder_stamp(&self, key: &str, server_now_ms: i64) -> i64 {
    self.reminders.get(key).map_or(server_now_ms, |entry| {
      server_now_ms.max(entry.updated_at_ms.saturating_add(1))
    })
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, Snowflake};

  use super::*;
  use crate::account_data::TOMBSTONE_LIFETIME_MS;

  const NOW: i64 = 1_800_000_000_000;
  const DUE: i64 = NOW + 3_600_000;

  #[test]
  fn a_later_change_wins_on_a_device_whose_clock_is_behind() {
    let mut phone = with_note(NOW);
    let mut laptop = phone.clone();
    // The laptop's clock is a day behind; it snoozes after the phone set the reminder.
    let target = laptop.open_reminder("note/a").unwrap().target.clone();
    laptop.set_reminder("note/a", target, DUE + 5, NOW - 86_400_000);

    phone.merge(&laptop, NOW);
    assert_eq!(phone.open_reminder("note/a").unwrap().due_at_ms, DUE + 5);
  }

  #[test]
  fn changes_with_the_same_stamp_merge_to_the_same_on_both_devices() {
    let base = with_note(NOW);
    let (mut phone, mut laptop) = (base.clone(), base);
    phone.set_reminder("note/a", note("Call"), DUE + 1, NOW + 9);
    laptop.set_reminder("note/a", note("Call"), DUE + 2, NOW + 9);
    let phone_before = phone.clone();
    phone.merge(&laptop, NOW);
    laptop.merge(&phone_before, NOW);
    assert_eq!(phone, laptop);
    assert_eq!(phone.open_reminder("note/a").unwrap().due_at_ms, DUE + 2);

    // A dismissal at the same moment wins over the new time.
    let mut dismissed = phone_before.clone();
    dismissed.reminders.get_mut("note/a").unwrap().is_removed = true;
    let mut merged = phone_before;
    merged.merge(&dismissed, NOW);
    assert!(merged.open_reminders().is_empty());
  }

  #[test]
  fn a_shown_reminder_stays_shown_until_it_gets_a_new_time() {
    let base = with_note(NOW);
    let (mut phone, mut laptop) = (base.clone(), base);
    assert!(phone.note_reminder_shown("note/a", DUE));
    assert!(!phone.note_reminder_shown("note/a", DUE));
    laptop.merge(&phone, NOW);
    assert!(laptop.open_reminder("note/a").unwrap().was_shown());

    // Snoozed on the laptop while the phone still says "shown" for the old time.
    laptop.set_reminder("note/a", note("Call"), DUE + 900_000, NOW);
    phone.merge(&laptop, NOW);
    laptop.merge(&phone, NOW);
    assert_eq!(phone, laptop);
    assert!(!phone.open_reminder("note/a").unwrap().was_shown());
    // A late report of the old time says nothing about the new one.
    assert!(!phone.note_reminder_shown("note/a", DUE));
  }

  #[test]
  fn a_dismissed_reminder_keeps_no_text_and_is_forgotten_later() {
    let mut data = with_note(NOW);
    assert!(data.dismiss_reminder("note/a", NOW + 1));
    assert!(!data.dismiss_reminder("note/a", NOW + 2));
    let json = String::from_utf8(data.to_bytes().unwrap()).unwrap();
    assert!(!json.contains("Call"));
    data.forget_tombstones(NOW + 1 + TOMBSTONE_LIFETIME_MS);
    assert!(data.reminders.is_empty());
  }

  #[test]
  fn local_notes_are_taken_over_once() {
    let mut data = AccountData::default();
    assert!(data.take_over_local_reminder(DUE, "Call", NOW));
    assert!(data.take_over_local_reminder(DUE, "Write", NOW));
    assert!(!data.take_over_local_reminder(DUE, "Call", NOW));
    data.dismiss_reminder(&local_note_key(DUE, "Call"), NOW);
    assert!(!data.take_over_local_reminder(DUE, "Call", NOW));
    assert_eq!(data.open_reminders().len(), 1);
  }

  #[test]
  fn the_stored_form_stays_and_a_newer_kind_survives_a_merge() {
    let mut data = AccountData::default();
    let target = ReminderTarget::Message {
      conversation_id: Id::from_snowflake(Snowflake::new(3).unwrap()),
      client_message_id: ClientMessageId::from_bytes([7; 16]),
      message_id: Id::from_snowflake(Snowflake::new(4).unwrap()),
      maybe_thread_id: None,
    };
    data.set_reminder("message/x", (&target).into(), DUE, NOW);
    assert_eq!(
      serde_json::to_value(&data.reminders).unwrap(),
      serde_json::json!({"message/x": {
        "value": {"due_at_ms": DUE, "target": {
          "kind": "message", "conversation_id": "3",
          "client_message_id": "07070707070707070707070707070707", "message_id": "4"
        }},
        "updated_at_ms": NOW, "is_removed": false
      }})
    );

    let newer = br#"{"reminders":{"list/a":{"value":{"due_at_ms":5,"target":{"kind":"list","x":1}},"updated_at_ms":6}}}"#;
    data.merge(&AccountData::from_bytes(newer).unwrap(), NOW);
    let kept = data.open_reminder("list/a").unwrap();
    assert_eq!(kept.target.target(), ReminderTarget::Unknown);
    assert_eq!(kept.target.0, serde_json::json!({"kind": "list", "x": 1}));
  }

  #[test]
  fn an_unreadable_reminder_is_left_out_and_spoils_nothing() {
    let odd = br#"{"reminders":{"note/b":{"value":7,"updated_at_ms":6},"note/c":{"value":{"target":null},"updated_at_ms":6}}}"#;
    let mut data = with_note(NOW);
    data.merge(&AccountData::from_bytes(odd).unwrap(), NOW);
    data.merge(&AccountData::from_bytes(odd).unwrap(), NOW);
    assert_eq!(data.open_reminders().len(), 1);
    assert!(!data.note_reminder_shown("note/b", DUE));
    assert!(!data.dismiss_reminder("note/c", NOW));
  }

  fn with_note(now_ms: i64) -> AccountData {
    let mut data = AccountData::default();
    data.set_reminder("note/a", note("Call"), DUE, now_ms);
    data
  }

  fn note(text: &str) -> StoredReminderTarget {
    let target = ReminderTarget::Note {
      text: text.to_owned(),
    };
    (&target).into()
  }
}
