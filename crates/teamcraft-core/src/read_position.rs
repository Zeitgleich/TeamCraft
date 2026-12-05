//! The read position of each conversation, as this device keeps it (docs/unread-model.md §4.3,
//! `ReadState`): its own record per conversation, apart from the server's record of the
//! conversation, which a sync replaces wholesale.
//!
//! The register keeps the server's position (this account's, so other devices' reads arrive here)
//! and this device's own, and the effective one is the newest of them. Neither moves back: a sync
//! that brings an older server record while this device's position still waits in the queue of
//! pending actions leaves the read where it is (§2.3). Every reader of the read position reads it
//! from here, nowhere else.

use serde::{Deserialize, Serialize};
use teamcraft_proto::{ConversationId, ConversationResponse, MessageId};

use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// The [`Table::SyncState`] record that says the register was filled from the stored
/// conversation records (the upgrade of a store from before the register, [`fill_once`]).
const FILLED_KEY: &str = "read_states_filled";
/// Where a store before the register kept how far the derived lines were read.
const LEGACY_LINES_READ_PREFIX: &str = "lines_read/";

/// The read position of one conversation (docs/unread-model.md §4.2, "Read position").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadState {
  /// What the server last said of this account's position: moved by this device's reads once
  /// sent, and by the other devices'. At a join the server sets it to the conversation's newest
  /// message, so a conversation never read starts there.
  #[serde(rename = "server", default, skip_serializing_if = "Option::is_none")]
  pub maybe_server: Option<MessageId>,
  /// How far this device read, moved at once (also offline) before the server has it.
  #[serde(rename = "local", default, skip_serializing_if = "Option::is_none")]
  pub maybe_local: Option<MessageId>,
  /// The place of the newest line this device derived that the user read here
  /// ([`crate::store::StoredMessage::line_position`], issues #811, #818). The server's position
  /// names messages only, so a line newer than all of them is read when the user marks the
  /// conversation read on this device. Not synced: the lines are this device's own.
  #[serde(rename = "lines_read", default, skip_serializing_if = "Option::is_none")]
  pub maybe_lines_read: Option<MessageId>,
}

impl ReadState {
  /// The read position: the newest of the server's and this device's. `None` while neither is
  /// known (a conversation this device holds no position of).
  pub fn effective(&self) -> Option<MessageId> {
    self.maybe_server.max(self.maybe_local)
  }
}

/// The read state of `conversation`; empty when none was kept.
pub fn read_state(store: &impl LocalStore, conversation: ConversationId) -> Result<ReadState, CoreError> {
  Ok(records::get_json(store, Table::ReadStates, &conversation.to_string())?.unwrap_or_default())
}

/// Every kept read state, by conversation: one read for a chat list's slice instead of one per
/// entry. A record that doesn't decode is left out, as a lookup of it would fail.
#[cfg(feature = "ui")]
pub(crate) fn all(
  store: &impl LocalStore,
) -> Result<std::collections::BTreeMap<ConversationId, ReadState>, CoreError> {
  Ok(
    store
      .list(Table::ReadStates)?
      .into_iter()
      .filter_map(|(key, bytes)| Some((key.parse().ok()?, records::decode(&bytes).ok()?)))
      .collect(),
  )
}

/// The server's record of a conversation came in: its read position joins the register, by `max`.
/// The record itself keeps no position this device reads.
pub fn merge_server(store: &impl LocalStore, response: &ConversationResponse) -> Result<(), CoreError> {
  let Some(position) = response
    .maybe_my_membership
    .as_ref()
    .and_then(|membership| membership.maybe_last_read_message_id)
  else {
    return Ok(());
  };
  update(store, response.id, |state| {
    raise(&mut state.maybe_server, position)
  })
}

/// The user read `conversation` through `message` on this device: the position moves there now,
/// never back, so the badge goes before the server confirms it, also offline (issue #778).
#[cfg(feature = "ui")]
pub(crate) fn note_local(
  store: &impl LocalStore,
  conversation: ConversationId,
  message: MessageId,
) -> Result<(), CoreError> {
  update(store, conversation, |state| {
    raise(&mut state.maybe_local, message)
  })
}

/// The user marked `conversation` read on this device: the position moves to the newest row it
/// holds ([`LocalStore::read_through`], no message is read), or to `maybe_notified` when that is
/// newer (a notification shows messages the sync has not brought yet, #2079), and its derived
/// lines count as read. The position to send to the server, if there is one.
#[cfg(feature = "ui")]
pub(crate) fn mark_read_here(
  store: &impl LocalStore,
  conversation: ConversationId,
  maybe_notified: Option<MessageId>,
) -> Result<Option<MessageId>, CoreError> {
  let through = store.read_through(conversation)?;
  let maybe_position = through.maybe_server_id.max(maybe_notified);
  update(store, conversation, |state| {
    let moved_position = maybe_position.is_some_and(|position| raise(&mut state.maybe_local, position));
    let moved_lines = through
      .maybe_line
      .is_some_and(|line| raise(&mut state.maybe_lines_read, line));
    moved_position || moved_lines
  })?;
  Ok(maybe_position)
}

/// The user read `conversation` on this device, its derived lines up to `line` included. Never
/// moves back.
fn note_lines_read(
  store: &impl LocalStore,
  conversation: ConversationId,
  line: MessageId,
) -> Result<(), CoreError> {
  update(store, conversation, |state| {
    raise(&mut state.maybe_lines_read, line)
  })
}

/// Fills the register of a store from before it, once: the position of every stored conversation
/// record and how far its derived lines were read. Later starts read one record to learn it was
/// done. Merged by `max`, so a position this device noted meanwhile stays.
pub fn fill_once(store: &impl LocalStore) -> Result<(), CoreError> {
  if store.get(Table::SyncState, FILLED_KEY)?.is_some() {
    return Ok(());
  }
  let conversations: Vec<ConversationResponse> = records::list_json(store, Table::Conversations)?;
  let lines_read = store.list_prefix(Table::SyncState, LEGACY_LINES_READ_PREFIX)?;
  crate::store::write_group(store, || -> Result<(), CoreError> {
    for response in &conversations {
      merge_server(store, response)?;
    }
    for (key, bytes) in &lines_read {
      let Some(conversation) = key
        .strip_prefix(LEGACY_LINES_READ_PREFIX)
        .and_then(|id| id.parse::<ConversationId>().ok())
      else {
        continue;
      };
      if let Ok(line) = records::decode::<MessageId>(bytes) {
        note_lines_read(store, conversation, line)?;
      }
      store.delete(Table::SyncState, key)?;
    }
    note_filled(store)
  })?;
  tracing::info!(
    conversations = conversations.len(),
    "read positions moved to their own records"
  );
  Ok(())
}

/// A store that starts with the register (an enrollment) has nothing to fill: [`fill_once`] reads
/// the mark and writes nothing, also in a process that must not write when it opens (#1198).
pub(crate) fn note_filled(store: &impl LocalStore) -> Result<(), CoreError> {
  records::put_json(store, Table::SyncState, FILLED_KEY, &true)
}

/// Writes `conversation`'s read state after `change`, only when `change` moved something.
fn update(
  store: &impl LocalStore,
  conversation: ConversationId,
  change: impl FnOnce(&mut ReadState) -> bool,
) -> Result<(), CoreError> {
  let mut state = read_state(store, conversation)?;
  if !change(&mut state) {
    return Ok(());
  }
  records::put_json(store, Table::ReadStates, &conversation.to_string(), &state)
}

/// Moves `slot` up to `position`; whether it moved.
fn raise(slot: &mut Option<MessageId>, position: MessageId) -> bool {
  if slot.is_some_and(|kept| kept >= position) {
    return false;
  }
  *slot = Some(position);
  true
}

#[cfg(test)]
#[cfg(feature = "ui")]
mod tests {
  #[cfg(all(
    any(feature = "sqlcipher", feature = "sealed-sqlite"),
    not(target_arch = "wasm32")
  ))]
  use std::cell::Cell;

  #[cfg(all(
    any(feature = "sqlcipher", feature = "sealed-sqlite"),
    not(target_arch = "wasm32")
  ))]
  use teamcraft_proto::ClientMessageId;
  use teamcraft_proto::{ConversationId, MessageId};

  use super::*;
  use crate::store::tests::{id, message};
  use crate::store::{MemoryStore, Unreadable};
  #[cfg(all(
    any(feature = "sqlcipher", feature = "sealed-sqlite"),
    not(target_arch = "wasm32")
  ))]
  use crate::store::{MessageFilter, ReadThrough, StoreError, StoredMessage};

  const CONVERSATION: i64 = 10;

  mod register {
    use super::*;

    #[test]
    fn an_older_server_record_never_moves_a_queued_read_back() {
      let store = MemoryStore::new();
      merge_server(&store, &record(Some(100))).unwrap();
      // Read here, the position waits in the queue; a sync brings the server's older record.
      note_local(&store, conversation(), id(300)).unwrap();
      merge_server(&store, &record(Some(200))).unwrap();
      merge_server(&store, &record(None)).unwrap();
      assert_eq!(effective(&store), Some(id(300)));
      // Once the server has it, a stale record still can't take it back.
      merge_server(&store, &record(Some(300))).unwrap();
      merge_server(&store, &record(Some(100))).unwrap();
      let read = read_state(&store, conversation()).unwrap();
      assert_eq!(
        (read.maybe_server, read.maybe_local),
        (Some(id(300)), Some(id(300)))
      );
    }

    #[test]
    fn the_newest_of_this_device_and_the_others_counts() {
      let store = MemoryStore::new();
      // Another device read further: its position arrives as the server's.
      note_local(&store, conversation(), id(200)).unwrap();
      merge_server(&store, &record(Some(500))).unwrap();
      assert_eq!(effective(&store), Some(id(500)));
      // This device read further than the server knows yet.
      note_local(&store, conversation(), id(700)).unwrap();
      assert_eq!(effective(&store), Some(id(700)));
      note_local(&store, conversation(), id(600)).unwrap();
      assert_eq!(effective(&store), Some(id(700)), "never back");
    }

    #[test]
    fn a_store_from_before_the_register_fills_it_once() {
      let store = MemoryStore::new();
      records::put_json(
        &store,
        Table::Conversations,
        &conversation().to_string(),
        &record(Some(100)),
      )
      .unwrap();
      let legacy_key = format!("{LEGACY_LINES_READ_PREFIX}{}", conversation());
      records::put_json(&store, Table::SyncState, &legacy_key, &id::<MessageId>(150)).unwrap();
      fill_once(&store).unwrap();
      let read = read_state(&store, conversation()).unwrap();
      assert_eq!(
        (read.maybe_server, read.maybe_lines_read),
        (Some(id(100)), Some(id(150)))
      );
      assert_eq!(store.get(Table::SyncState, &legacy_key).unwrap(), None);

      // Done once: a later start reads the mark and nothing else.
      note_local(&store, conversation(), id(400)).unwrap();
      records::put_json(
        &store,
        Table::Conversations,
        &conversation().to_string(),
        &record(Some(50)),
      )
      .unwrap();
      fill_once(&store).unwrap();
      assert_eq!(
        read_state(&store, conversation()).unwrap().maybe_server,
        Some(id(100))
      );
      assert_eq!(effective(&store), Some(id(400)));
    }
  }

  mod mark_read {
    use super::*;

    #[test]
    fn moves_to_the_newest_row_a_placeholder_included() {
      let store = MemoryStore::new();
      fill(&store);
      let position = mark_read_here(&store, conversation(), None).unwrap();
      assert_eq!(position, Some(id(300)));
      let read = read_state(&store, conversation()).unwrap();
      assert_eq!(
        (read.maybe_local, read.maybe_lines_read),
        (Some(id(300)), Some(id(350)))
      );
    }

    /// #2079: a notification shows a message the sync hasn't brought yet; reading it from there
    /// reads through it.
    #[test]
    fn from_a_notification_ahead_of_the_store_reads_through_the_notified_message() {
      let store = MemoryStore::new();
      fill(&store);
      assert_eq!(
        mark_read_here(&store, conversation(), Some(id(900))).unwrap(),
        Some(id(900))
      );
      assert_eq!(effective(&store), Some(id(900)));
      // An older notification read later moves nothing back.
      assert_eq!(
        mark_read_here(&store, conversation(), Some(id(50))).unwrap(),
        Some(id(300))
      );
      assert_eq!(effective(&store), Some(id(900)));
    }

    #[test]
    fn nothing_stored_and_nothing_notified_moves_nothing() {
      let store = MemoryStore::new();
      assert_eq!(mark_read_here(&store, conversation(), None).unwrap(), None);
      assert_eq!(read_state(&store, conversation()).unwrap(), ReadState::default());
    }

    #[cfg(all(feature = "sqlcipher", not(target_arch = "wasm32")))]
    #[test]
    fn reads_no_message_of_the_sqlcipher_store() {
      let key = crate::store::StaticKeySource::new(teamcraft_crypto::secret::SymmetricKey::generate(
        &mut rand_core::OsRng,
      ));
      reads_no_message(crate::store::SqlCipherStore::open_in_memory(&key).unwrap());
    }

    #[cfg(all(feature = "sealed-sqlite", not(target_arch = "wasm32")))]
    #[test]
    fn reads_no_message_of_the_sealed_store() {
      let key = crate::store::StaticKeySource::new(teamcraft_crypto::secret::SymmetricKey::generate(
        &mut rand_core::OsRng,
      ));
      reads_no_message(crate::store::SealedSqliteStore::open_in_memory(&key).unwrap());
    }

    /// docs/unread-model.md §5 step 2: mark read takes the newest row from the store's index;
    /// it reads no message, however long the conversation.
    #[cfg(all(
      any(feature = "sqlcipher", feature = "sealed-sqlite"),
      not(target_arch = "wasm32")
    ))]
    fn reads_no_message(store: impl LocalStore) {
      fill(&store);
      let counted = MessageReads::new(store);
      assert_eq!(
        mark_read_here(&counted, conversation(), None).unwrap(),
        Some(id(300))
      );
      assert_eq!(counted.reads.get(), 0);
      let read = read_state(&counted, conversation()).unwrap();
      assert_eq!(
        (read.maybe_local, read.maybe_lines_read),
        (Some(id(300)), Some(id(350)))
      );
    }
  }

  fn conversation() -> ConversationId {
    id(CONVERSATION)
  }

  fn effective(store: &impl LocalStore) -> Option<MessageId> {
    read_state(store, conversation()).unwrap().effective()
  }

  /// The server's record of the conversation with this account's read position.
  fn record(maybe_last_read: Option<i64>) -> ConversationResponse {
    let maybe_last_read: Option<MessageId> = maybe_last_read.map(id);
    serde_json::from_value(serde_json::json!({
      "id": conversation(),
      "kind": "channel",
      "name": "general",
      "visibility": "public",
      "history_policy": "full",
      "is_archived": false,
      "moderation": teamcraft_proto::ChannelModeration::default(),
      "contains_guests": false,
      "my_membership": {
        "role": "member",
        "notification_level": "all",
        "is_favorite": false,
        "last_read_message_id": maybe_last_read,
      },
    }))
    .unwrap()
  }

  /// Messages up to 200, a placeholder at 300 (the newest row the server holds), a line before it
  /// and one after it (350), and a pending message.
  fn fill(store: &impl LocalStore) {
    let conversation = conversation();
    let line_at = |client: u8, at: i64| {
      let mut line = message(conversation, client, None, None, 0);
      line.maybe_verified_commit = Some(id(at));
      line
    };
    let mut placeholder = message(conversation, 3, Some(300), None, 3_000);
    placeholder.content = crate::store::MessageContent::Unknown;
    placeholder.maybe_unreadable = Some(Unreadable::Waiting { since_ms: 0 });
    for stored in [
      message(conversation, 1, Some(100), None, 1_000),
      line_at(4, 150),
      message(conversation, 2, Some(200), None, 2_000),
      placeholder,
      line_at(5, 350),
      message(conversation, 9, None, None, 9_000),
    ] {
      store.upsert_message(&stored).unwrap();
    }
  }

  /// A store that counts the messages read from it; everything else goes to `inner`.
  #[cfg(all(
    any(feature = "sqlcipher", feature = "sealed-sqlite"),
    not(target_arch = "wasm32")
  ))]
  struct MessageReads<S> {
    inner: S,
    reads: Cell<usize>,
  }

  #[cfg(all(
    any(feature = "sqlcipher", feature = "sealed-sqlite"),
    not(target_arch = "wasm32")
  ))]
  impl<S: LocalStore> MessageReads<S> {
    fn new(inner: S) -> Self {
      Self {
        inner,
        reads: Cell::new(0),
      }
    }
  }

  #[cfg(all(
    any(feature = "sqlcipher", feature = "sealed-sqlite"),
    not(target_arch = "wasm32")
  ))]
  impl<S: LocalStore> LocalStore for MessageReads<S> {
    fn get(&self, table: Table, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
      self.inner.get(table, key)
    }

    fn put(&self, table: Table, key: &str, value: &[u8]) -> Result<(), StoreError> {
      self.inner.put(table, key, value)
    }

    fn delete(&self, table: Table, key: &str) -> Result<(), StoreError> {
      self.inner.delete(table, key)
    }

    fn list(&self, table: Table) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
      self.inner.list(table)
    }

    fn upsert_message(&self, message: &StoredMessage) -> Result<(), StoreError> {
      self.inner.upsert_message(message)
    }

    fn message(
      &self,
      conversation: ConversationId,
      client_message_id: ClientMessageId,
    ) -> Result<Option<StoredMessage>, StoreError> {
      self.reads.set(self.reads.get() + 1);
      self.inner.message(conversation, client_message_id)
    }

    fn messages(
      &self,
      conversation: ConversationId,
      filter: MessageFilter,
    ) -> Result<Vec<StoredMessage>, StoreError> {
      let messages = self.inner.messages(conversation, filter)?;
      self.reads.set(self.reads.get() + messages.len());
      Ok(messages)
    }

    fn read_through(&self, conversation: ConversationId) -> Result<ReadThrough, StoreError> {
      self.inner.read_through(conversation)
    }

    fn delete_messages(&self, conversation: ConversationId) -> Result<(), StoreError> {
      self.inner.delete_messages(conversation)
    }

    fn delete_message(
      &self,
      conversation: ConversationId,
      client_message_id: ClientMessageId,
    ) -> Result<(), StoreError> {
      self.inner.delete_message(conversation, client_message_id)
    }
  }
}
