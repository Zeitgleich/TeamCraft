//! In-memory [`LocalStore`]: tests, and the browser until a persistent web store exists
//! (IndexedDB with an encryption layer; see the crate README).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use teamcraft_proto::{ClientMessageId, ConversationId, MessageId, ThreadId};
use zeroize::Zeroize as _;

use super::{
  Attached, AttachedRange, LocalStore, MessageEdge, MessageFilter, MessageOrder, ReadThrough, StoreError,
  StoredMessage, Table, pick_attached,
};

#[derive(Debug, Default)]
pub struct MemoryStore {
  inner: Mutex<Inner>,
  /// How much each group of writes wrote (tests: issue #1967).
  #[cfg(test)]
  groups: Mutex<GroupLog>,
}

#[derive(Debug, Default)]
struct Inner {
  tables: BTreeMap<(Table, String), Vec<u8>>,
  messages: BTreeMap<(ConversationId, [u8; 16]), StoredMessage>,
  /// Client message ID of each message the server confirmed, by its server ID.
  by_server_id: BTreeMap<(ConversationId, MessageId), [u8; 16]>,
}

/// What the groups of writes on a [`MemoryStore`] wrote: a test's stand-in for how long a store on
/// disk would be held (issue #1967). A write outside a group counts as a group of its own.
#[cfg(test)]
#[derive(Debug, Default)]
struct GroupLog {
  depth: u32,
  open_bytes: usize,
  largest_bytes: usize,
  /// The open group put or deleted something.
  has_open_changes: bool,
  /// Groups that put or deleted something: a store on disk commits each.
  changed_groups: usize,
}

impl MemoryStore {
  pub fn new() -> Self {
    Self::default()
  }

  /// The most bytes one group of writes put since the last [`Self::reset_group_log`].
  // Used by the search index's tests, which are native only.
  #[cfg(all(test, not(target_arch = "wasm32")))]
  pub(crate) fn largest_group_bytes(&self) -> usize {
    self.group_log().largest_bytes
  }

  /// Groups of writes that put or deleted something since the last [`Self::reset_group_log`].
  // Used by the search index's tests, which are native only.
  #[cfg(all(test, not(target_arch = "wasm32")))]
  pub(crate) fn changed_groups(&self) -> usize {
    self.group_log().changed_groups
  }

  // Used by the search index's tests, which are native only.
  #[cfg(all(test, not(target_arch = "wasm32")))]
  pub(crate) fn reset_group_log(&self) {
    let mut log = self.group_log();
    log.largest_bytes = 0;
    log.changed_groups = 0;
  }

  #[cfg(test)]
  fn group_log(&self) -> MutexGuard<'_, GroupLog> {
    self
      .groups
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  /// The messages of `conversation` that `keep` picks, in display order.
  fn picked(
    &self,
    conversation: ConversationId,
    keep: impl Fn(&StoredMessage) -> bool,
  ) -> Vec<StoredMessage> {
    let mut picked: Vec<StoredMessage> = self
      .lock()
      .messages
      .values()
      .filter(|message| message.conversation_id == conversation && keep(message))
      .cloned()
      .collect();
    picked.sort_by_key(StoredMessage::order);
    picked
  }

  fn lock(&self) -> MutexGuard<'_, Inner> {
    // A poisoned lock only means another thread panicked mid-update; the maps stay usable.
    self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
  }
}

#[cfg(test)]
impl GroupLog {
  fn wrote(&mut self, bytes: usize) {
    if self.depth > 0 {
      self.open_bytes += bytes;
      self.has_open_changes = true;
    } else {
      self.largest_bytes = self.largest_bytes.max(bytes);
      self.changed_groups += 1;
    }
  }

  fn ended(&mut self) {
    self.depth = self.depth.saturating_sub(1);
    if self.depth == 0 {
      self.largest_bytes = self.largest_bytes.max(self.open_bytes);
      self.open_bytes = 0;
      if std::mem::take(&mut self.has_open_changes) {
        self.changed_groups += 1;
      }
    }
  }
}

impl LocalStore for MemoryStore {
  #[cfg(test)]
  fn begin_writes(&self) -> Result<(), StoreError> {
    self.group_log().depth += 1;
    Ok(())
  }

  #[cfg(test)]
  fn end_writes(&self) -> Result<(), StoreError> {
    self.group_log().ended();
    Ok(())
  }

  fn get(&self, table: Table, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
    Ok(self.lock().tables.get(&(table, key.to_string())).cloned())
  }

  /// The value replaced is overwritten: the cache of a sealed store holds the MLS storage, whose
  /// deleted key packages must not stay in freed memory (issue #391).
  fn put(&self, table: Table, key: &str, value: &[u8]) -> Result<(), StoreError> {
    #[cfg(test)]
    self.group_log().wrote(value.len());
    if let Some(mut old) = self
      .lock()
      .tables
      .insert((table, key.to_string()), value.to_vec())
    {
      old.zeroize();
    }
    Ok(())
  }

  fn delete(&self, table: Table, key: &str) -> Result<(), StoreError> {
    #[cfg(test)]
    self.group_log().wrote(0);
    if let Some(mut old) = self.lock().tables.remove(&(table, key.to_string())) {
      old.zeroize();
    }
    Ok(())
  }

  fn list(&self, table: Table) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    Ok(
      self
        .lock()
        .tables
        .iter()
        .filter(|((entry_table, _), _)| *entry_table == table)
        .map(|((_, key), value)| (key.clone(), value.clone()))
        .collect(),
    )
  }

  fn list_prefix(&self, table: Table, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    Ok(
      self
        .lock()
        .tables
        .range((table, prefix.to_string())..)
        .take_while(|((entry_table, key), _)| *entry_table == table && key.starts_with(prefix))
        .map(|((_, key), value)| (key.clone(), value.clone()))
        .collect(),
    )
  }

  fn upsert_message(&self, message: &StoredMessage) -> Result<(), StoreError> {
    let key = (message.conversation_id, *message.client_message_id.as_bytes());
    let mut inner = self.lock();
    if let Some(server_id) = message.maybe_server_id {
      inner
        .by_server_id
        .insert((message.conversation_id, server_id), key.1);
    }
    inner.messages.insert(key, message.clone());
    Ok(())
  }

  fn message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    Ok(
      self
        .lock()
        .messages
        .get(&(conversation, *client_message_id.as_bytes()))
        .cloned(),
    )
  }

  fn message_by_server_id(
    &self,
    conversation: ConversationId,
    server_id: MessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    let inner = self.lock();
    let Some(client_message_id) = inner.by_server_id.get(&(conversation, server_id)) else {
      return Ok(None);
    };
    Ok(inner.messages.get(&(conversation, *client_message_id)).cloned())
  }

  fn messages(
    &self,
    conversation: ConversationId,
    filter: MessageFilter,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let mut messages: Vec<StoredMessage> = self
      .lock()
      .messages
      .values()
      .filter(|message| message.conversation_id == conversation && message.matches(filter))
      .cloned()
      .collect();
    messages.sort_by_key(StoredMessage::sort_key);
    Ok(messages)
  }

  // Walks the conversation like the default, without copying its messages.
  fn edge_server_id(
    &self,
    conversation: ConversationId,
    edge: MessageEdge,
  ) -> Result<Option<MessageId>, StoreError> {
    let inner = self.lock();
    let server_ids = inner
      .messages
      .values()
      .filter(|message| message.conversation_id == conversation && message.maybe_unreadable.is_none())
      .filter_map(|message| message.maybe_server_id);
    Ok(match edge {
      MessageEdge::Oldest => server_ids.min(),
      MessageEdge::Newest => server_ids.max(),
    })
  }

  fn read_through(&self, conversation: ConversationId) -> Result<ReadThrough, StoreError> {
    let inner = self.lock();
    Ok(ReadThrough::of(
      inner
        .messages
        .values()
        .filter(|message| message.conversation_id == conversation),
    ))
  }

  fn attached_messages(
    &self,
    conversation: ConversationId,
    kind: Attached,
    range: AttachedRange,
    limit: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    // Only the messages with such attachments are copied out of the map.
    let mut attached: Vec<StoredMessage> = self
      .lock()
      .messages
      .values()
      .filter(|message| message.conversation_id == conversation && message.has_attached(kind))
      .cloned()
      .collect();
    attached.sort_by_key(StoredMessage::sort_key);
    Ok(pick_attached(attached, kind, range, limit))
  }

  // The feed reads copy only what they return. `indexes_feed` stays false: every read still walks
  // the conversation, which a reader that keeps what it derived (the UI's feed view) does once.
  fn feed_len(&self, conversation: ConversationId) -> Result<usize, StoreError> {
    Ok(
      self
        .lock()
        .messages
        .values()
        .filter(|message| message.conversation_id == conversation && message.is_feed_row())
        .count(),
    )
  }

  fn feed_rows(
    &self,
    conversation: ConversationId,
    start: usize,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let mut rows: Vec<&StoredMessage> = inner
      .messages
      .values()
      .filter(|message| message.conversation_id == conversation && message.is_feed_row())
      .collect();
    rows.sort_by_key(|message| message.order());
    Ok(rows.into_iter().skip(start).take(len).cloned().collect())
  }

  fn feed_ranks(
    &self,
    conversation: ConversationId,
    orders: &[MessageOrder],
  ) -> Result<Vec<usize>, StoreError> {
    let mut rows: Vec<MessageOrder> = self
      .lock()
      .messages
      .values()
      .filter(|message| message.conversation_id == conversation && message.is_feed_row())
      .map(StoredMessage::order)
      .collect();
    rows.sort_unstable();
    Ok(
      orders
        .iter()
        .map(|order| rows.partition_point(|row| row < order))
        .collect(),
    )
  }

  fn event_messages(&self, conversation: ConversationId) -> Result<Vec<StoredMessage>, StoreError> {
    Ok(self.picked(conversation, StoredMessage::is_event))
  }

  fn reactions_to(
    &self,
    conversation: ConversationId,
    targets: &[ClientMessageId],
  ) -> Result<Vec<StoredMessage>, StoreError> {
    Ok(self.picked(conversation, |message| {
      message
        .relation_target()
        .is_some_and(|target| targets.contains(&target))
    }))
  }

  fn reply_counts(
    &self,
    conversation: ConversationId,
    threads: &[ThreadId],
  ) -> Result<Vec<usize>, StoreError> {
    let inner = self.lock();
    let replies = inner
      .messages
      .values()
      .filter(|message| message.conversation_id == conversation && message.counts_as_reply());
    let mut counts = vec![0; threads.len()];
    for reply in replies {
      if let Some(at) = threads
        .iter()
        .position(|thread| Some(*thread) == reply.maybe_thread_id)
      {
        counts[at] += 1;
      }
    }
    Ok(counts)
  }

  fn delete_messages(&self, conversation: ConversationId) -> Result<(), StoreError> {
    let mut inner = self.lock();
    inner
      .messages
      .retain(|(entry_conversation, _), _| *entry_conversation != conversation);
    inner
      .by_server_id
      .retain(|(entry_conversation, _), _| *entry_conversation != conversation);
    Ok(())
  }

  fn delete_message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<(), StoreError> {
    let mut inner = self.lock();
    let key = *client_message_id.as_bytes();
    inner.messages.remove(&(conversation, key));
    inner
      .by_server_id
      .retain(|(entry_conversation, _), entry| *entry_conversation != conversation || *entry != key);
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::store::tests::exercise_store;

  #[test]
  fn memory_store_behaves_like_a_store() {
    exercise_store(&MemoryStore::new());
  }
}
