//! The UI's copy of the totals of docs/unread-model.md §4.5: the core's
//! [`AttentionLedger`] fed with the conversations the backend says changed, so a new message or a
//! read costs the conversations it touched, never a walk over every conversation.

use std::collections::{BTreeMap, BTreeSet};

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_core::attention::{AttentionLedger, AttentionTotals};

use crate::model::{Conversation, SpaceId};
use crate::prefs::{ConversationNotify, NotificationPrefs};
use crate::sections::attention_input;

/// The ledger, how far it has read the backend's changes, and the notification choices its rows
/// were decided with.
#[derive(Debug, Default)]
pub struct AttentionCache {
  ledger: AttentionLedger,
  /// The mark of the backend's last answer; 0 before the first.
  mark: u64,
  maybe_choices: Option<Choices>,
}

/// The per-conversation and per-space choices every row was decided with.
#[derive(Debug, PartialEq)]
struct Choices {
  conversations: BTreeMap<String, ConversationNotify>,
  spaces: BTreeMap<String, ConversationNotify>,
}

impl AttentionCache {
  /// Takes what changed in `backend` and in `notifications` and answers the totals.
  pub fn refresh(&mut self, backend: &dyn ChatBackend, notifications: &NotificationPrefs) -> AttentionTotals {
    self.ledger.set_policy(notifications.attention_policy());
    let choices = Choices {
      conversations: notifications.conversations.clone(),
      spaces: notifications.spaces.clone(),
    };
    // A changed choice may change any row: every row is decided again.
    if self.maybe_choices.as_ref() != Some(&choices) {
      self.maybe_choices = Some(choices);
      self.mark = 0;
    }
    let changes = backend.conversation_changes(self.mark);
    self.mark = changes.mark;
    match changes.maybe_changed {
      None => self.ledger.replace_all(
        backend
          .listed_conversations()
          .iter()
          .map(|conversation| attention_input(conversation, notifications)),
      ),
      Some(changed) if !changed.is_empty() => {
        let spaces: BTreeSet<SpaceId> = backend.spaces().into_iter().map(|space| space.id).collect();
        for id in changed {
          match backend
            .conversation(id)
            .filter(|conversation| is_counted(conversation, &spaces))
          {
            Some(conversation) => self.ledger.update(attention_input(&conversation, notifications)),
            None => self.ledger.remove(id),
          }
        }
      },
      Some(_) => {},
    }
    self.ledger.totals()
  }

  /// How many rows the ledger decided, for the tests that a change costs what it touched.
  #[cfg(test)]
  pub fn evaluations(&self) -> u64 {
    self.ledger.evaluations()
  }
}

/// Whether the totals count `conversation`: as [`ChatBackend::listed_conversations`] lists them,
/// the DMs and group DMs and the channels of the user's spaces.
fn is_counted(conversation: &Conversation, spaces: &BTreeSet<SpaceId>) -> bool {
  conversation.kind.is_direct_like()
    || conversation
      .maybe_space
      .is_some_and(|space| spaces.contains(&space))
}
