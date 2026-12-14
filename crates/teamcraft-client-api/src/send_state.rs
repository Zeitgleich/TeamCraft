//! Where an own message stands on its way to the other members, one answer for every platform
//! (#2536): the clock while it waits in the outbox, one tick once the server has it, two grey ticks
//! once a device of every other member has it (#598), two blue ticks once they read it (#568) and
//! "not sent" with "Try again" when the server refused it. The core derives it once
//! ([`SendState::of`]) and hands it to the apps in [`MessageExtras`]; each app only maps it to its
//! icon, so the order of the checks can't drift between them again.
//!
//! While messages wait, [`SendWait`] says why (#2535): the server limits the requests, is
//! unavailable or can't be reached.

use serde::{Deserialize, Serialize};

use crate::actions::MessageExtras;
use crate::model::{Message, MessageId, TimestampMs, UserId, is_pending};

/// Messages one person writes less than this apart form one block of bubbles (one header, as in
/// most chat apps); every platform groups them alike.
pub const MESSAGE_BLOCK_WINDOW_MS: i64 = 5 * 60_000;

/// An own message's state, as the ticks show it. Others' messages have none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendState {
  /// In the outbox: the core sends it, and retries on its own.
  Queued,
  /// The server has it: one tick.
  Sent,
  /// A device of every other member has it: two grey ticks (DMs and group DMs, delivery on).
  Delivered,
  /// Every other member read it: two blue ticks (DMs with receipts on, [`ReadIndicator::Ticks`]).
  ///
  /// [`ReadIndicator::Ticks`]: crate::receipts::ReadIndicator::Ticks
  Read,
  /// The server refused it for good: "not sent", with "Try again" and "Delete".
  Failed,
  /// A state of a newer core; an app shows it like [`Self::Sent`].
  #[serde(other)]
  Unknown,
}

/// What [`SendState::of`] decides on. Each part comes from one place: the pending bit of the
/// message's ID, the outbox's refusal, and the `receipts` functions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SendFacts {
  /// The message is still in the outbox ([`is_pending`]).
  pub is_pending: bool,
  /// The server refused it for good.
  pub is_send_failed: bool,
  /// [`crate::receipts::is_delivered`] for the message.
  pub is_delivered: bool,
  /// [`crate::receipts::is_read_by_all`], where receipts show as ticks.
  pub is_read: bool,
}

/// Why own messages wait in the outbox longer than a moment (#2535), shown at the message instead
/// of a clock that says nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendWait {
  pub reason: SendWaitReason,
  /// When the core tries again (Unix milliseconds, the device's clock), the server's `Retry-After`
  /// where it sent one. Unknown while the device is offline: it tries as the network comes back.
  #[serde(rename = "retry_at_ms", default, skip_serializing_if = "Option::is_none")]
  pub maybe_retry_at_ms: Option<TimestampMs>,
}

/// What stands in the way of the outbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendWaitReason {
  /// The server answered "too many requests" (429): it limits this device or its address.
  RateLimited,
  /// The server answered, but can't take messages right now (503 and other server errors).
  ServerUnavailable,
  /// The server can't be reached: no network, or something on the way doesn't answer.
  Unreachable,
  /// The server refused the sign-in: the messages go once the user signed in again.
  SignInRequired,
  #[serde(other)]
  Unknown,
}

impl SendState {
  /// The one order of the checks: refused before queued, read before delivered before sent.
  pub fn of(facts: SendFacts) -> Self {
    if facts.is_send_failed {
      Self::Failed
    } else if facts.is_pending {
      Self::Queued
    } else if facts.is_read {
      Self::Read
    } else if facts.is_delivered {
      Self::Delivered
    } else {
      Self::Sent
    }
  }

  /// The state of `message` as the UI shows it: the core's answer in its extras, or, while the
  /// extras are still on their way (a row shown before the core answered), what the message's ID
  /// says. `None` for others' messages. Own messages from the user's other devices count as own.
  pub fn shown(message: &Message, maybe_extras: Option<&MessageExtras>, me: UserId) -> Option<Self> {
    Self::shown_for(message.id, message.author == me, maybe_extras)
  }

  /// [`Self::shown`] for a row that knows its message's ID and whether it is the user's own.
  pub fn shown_for(id: MessageId, is_mine: bool, maybe_extras: Option<&MessageExtras>) -> Option<Self> {
    if !is_mine {
      return None;
    }
    let maybe_state = maybe_extras
      .filter(|extras| extras.message == id)
      .and_then(|extras| extras.maybe_send_state);
    Some(maybe_state.unwrap_or_else(|| {
      Self::of(SendFacts {
        is_pending: is_pending(id),
        ..SendFacts::default()
      })
    }))
  }

  /// Whether the double tick shows (delivered or read).
  pub fn has_double_tick(self) -> bool {
    matches!(self, Self::Delivered | Self::Read)
  }

  /// Whether the list's footer has something to say beyond the plain "sent" tick.
  pub fn is_worth_a_line(self) -> bool {
    !matches!(self, Self::Sent | Self::Unknown)
  }
}

/// Whether a waiting own message sent at `sent_at` carries the line that says why the outbox waits
/// (#2535): only the newest of a block of waiting messages does, so a burst of messages shows it
/// once, under the last one. `waiting` are the send times of the conversation's (or thread's) own
/// messages that wait, this one included.
pub fn shows_wait_line(sent_at: TimestampMs, waiting: &[TimestampMs]) -> bool {
  !waiting
    .iter()
    .any(|later| *later > sent_at && *later - sent_at < MESSAGE_BLOCK_WINDOW_MS)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::model::{ConversationId, MessageKind, PENDING_ID_BIT, id_from_raw};

  const SERVER_ID: u64 = 9;

  mod transitions {
    use super::*;

    #[test]
    fn a_new_message_is_queued() {
      assert_eq!(SendState::of(facts(true, false, false, false)), SendState::Queued);
    }

    #[test]
    fn the_server_taking_it_is_one_tick() {
      assert_eq!(SendState::of(facts(false, false, false, false)), SendState::Sent);
    }

    #[test]
    fn a_device_of_every_other_member_having_it_is_delivered() {
      assert_eq!(
        SendState::of(facts(false, false, true, false)),
        SendState::Delivered
      );
    }

    #[test]
    fn read_wins_over_delivered() {
      assert_eq!(SendState::of(facts(false, false, true, true)), SendState::Read);
      // Read without a delivery report (delivery off on the other side) is still read.
      assert_eq!(SendState::of(facts(false, false, false, true)), SendState::Read);
    }

    #[test]
    fn a_refusal_is_failed_while_it_is_still_in_the_outbox() {
      assert_eq!(SendState::of(facts(true, true, false, false)), SendState::Failed);
    }

    #[test]
    fn receipts_of_a_queued_message_do_not_skip_the_clock() {
      // A pending ID can't have receipts; should a stale answer say so, the clock stays.
      assert_eq!(SendState::of(facts(true, false, true, true)), SendState::Queued);
    }

    #[test]
    fn the_full_sequence_only_moves_forward() {
      let order = [
        SendState::of(facts(true, false, false, false)),
        SendState::of(facts(false, false, false, false)),
        SendState::of(facts(false, false, true, false)),
        SendState::of(facts(false, false, true, true)),
      ];
      assert_eq!(
        order,
        [
          SendState::Queued,
          SendState::Sent,
          SendState::Delivered,
          SendState::Read
        ]
      );
    }
  }

  mod shown {
    use super::*;

    #[test]
    fn others_messages_have_no_state() {
      let message = message(id_from_raw(SERVER_ID), other());
      assert_eq!(SendState::shown(&message, None, me()), None);
    }

    #[test]
    fn the_cores_answer_is_used() {
      let message = message(id_from_raw(SERVER_ID), me());
      let mut extras = MessageExtras::new(message.id);
      extras.maybe_send_state = Some(SendState::Delivered);
      assert_eq!(
        SendState::shown(&message, Some(&extras), me()),
        Some(SendState::Delivered)
      );
    }

    #[test]
    fn without_extras_the_pending_bit_decides() {
      let queued = message(pending(), me());
      assert_eq!(SendState::shown(&queued, None, me()), Some(SendState::Queued));
      let sent = message(id_from_raw(SERVER_ID), me());
      assert_eq!(SendState::shown(&sent, None, me()), Some(SendState::Sent));
    }

    #[test]
    fn extras_of_another_message_are_ignored() {
      // The pending row's extras while the sent row already shows under its server ID.
      let sent = message(id_from_raw(SERVER_ID), me());
      let mut stale = MessageExtras::new(pending());
      stale.maybe_send_state = Some(SendState::Queued);
      assert_eq!(SendState::shown(&sent, Some(&stale), me()), Some(SendState::Sent));
    }
  }

  mod wait_line {
    use super::*;

    #[test]
    fn a_burst_shows_it_under_the_newest_only() {
      let waiting = [1_000, 2_000, 3_000];
      assert!(!shows_wait_line(1_000, &waiting));
      assert!(!shows_wait_line(2_000, &waiting));
      assert!(shows_wait_line(3_000, &waiting));
    }

    #[test]
    fn a_new_block_after_a_pause_shows_it_again() {
      let later = 1_000 + MESSAGE_BLOCK_WINDOW_MS;
      let waiting = [1_000, later];
      assert!(shows_wait_line(1_000, &waiting));
      assert!(shows_wait_line(later, &waiting));
    }

    #[test]
    fn a_single_waiting_message_shows_it() {
      assert!(shows_wait_line(1_000, &[1_000]));
      assert!(shows_wait_line(1_000, &[]));
    }
  }

  mod wire {
    use super::*;

    #[test]
    fn states_serialize_in_snake_case() {
      for (state, json) in [
        (SendState::Queued, "\"queued\""),
        (SendState::Sent, "\"sent\""),
        (SendState::Delivered, "\"delivered\""),
        (SendState::Read, "\"read\""),
        (SendState::Failed, "\"failed\""),
      ] {
        assert_eq!(serde_json::to_string(&state).ok().as_deref(), Some(json));
        assert_eq!(serde_json::from_str::<SendState>(json).ok(), Some(state));
      }
    }

    #[test]
    fn unknown_states_and_reasons_are_tolerated() {
      assert_eq!(
        serde_json::from_str::<SendState>("\"bounced\"").ok(),
        Some(SendState::Unknown)
      );
      assert_eq!(
        serde_json::from_str::<SendWaitReason>("\"maintenance\"").ok(),
        Some(SendWaitReason::Unknown)
      );
    }

    #[test]
    fn a_wait_serializes_its_reason_and_retry_time() {
      let wait = SendWait {
        reason: SendWaitReason::RateLimited,
        maybe_retry_at_ms: Some(1_000),
      };
      assert_eq!(
        serde_json::to_string(&wait).ok().as_deref(),
        Some(r#"{"reason":"rate_limited","retry_at_ms":1000}"#)
      );
      let offline = SendWait {
        reason: SendWaitReason::Unreachable,
        maybe_retry_at_ms: None,
      };
      assert_eq!(
        serde_json::to_string(&offline).ok().as_deref(),
        Some(r#"{"reason":"unreachable"}"#)
      );
    }

    #[test]
    fn extras_carry_the_state_and_omit_it_for_others() {
      let mut extras = MessageExtras::new(id_from_raw(SERVER_ID));
      let others = serde_json::to_value(&extras).unwrap_or_default();
      assert!(others.get("send_state").is_none());
      extras.maybe_send_state = Some(SendState::Read);
      let own = serde_json::to_value(&extras).unwrap_or_default();
      assert_eq!(own.get("send_state").and_then(|v| v.as_str()), Some("read"));
      let back: MessageExtras =
        serde_json::from_value(own).unwrap_or_else(|_| MessageExtras::new(id_from_raw(1)));
      assert_eq!(back.maybe_send_state, Some(SendState::Read));
    }
  }

  fn facts(is_pending: bool, is_send_failed: bool, is_delivered: bool, is_read: bool) -> SendFacts {
    SendFacts {
      is_pending,
      is_send_failed,
      is_delivered,
      is_read,
    }
  }

  fn pending() -> MessageId {
    id_from_raw(u64::try_from(PENDING_ID_BIT | 9).unwrap_or(0))
  }

  fn me() -> UserId {
    id_from_raw(1)
  }

  fn other() -> UserId {
    id_from_raw(2)
  }

  fn conversation() -> ConversationId {
    id_from_raw(3)
  }

  fn message(id: MessageId, author: UserId) -> Message {
    Message {
      id,
      conversation: conversation(),
      author,
      kind: MessageKind::User,
      sent_at: 0,
      body: String::new(),
      is_edited: false,
      reactions: Vec::new(),
      reply_count: 0,
      maybe_thread: None,
      maybe_imported: None,
      maybe_source: None,
      maybe_placeholder: None,
      group_mentions: Vec::new(),
      custom_emoji: Vec::new(),
      mentions_me: false,
      maybe_poll: None,
      maybe_sticker: None,
      maybe_pending_id: None,
    }
  }
}
