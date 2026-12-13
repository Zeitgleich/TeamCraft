//! The local search index's queue (issue #2611): what waits to be indexed, kept per conversation
//! instead of per message.
//!
//! Every write of a message search covers once put a record of its own into [`Table::SearchQueue`],
//! and the indexer deleted it again: on the sealed store each put and each delete rewrote the queue
//! directory's catalog nodes, about 17 KiB per message, while a busy channel receives tens of
//! thousands a day. Now a conversation has at most two small records:
//!
//! - **Noted** (`d/{conversation}`), written by the message writes ([`note_message`],
//!   [`note_conversation`]) in their own groups: a watermark for the conversation's new messages
//!   (`from`: everything from here on in display order waits), the few messages before it that
//!   changed (edits, deletions, older history; by client message ID), or the whole conversation.
//!   A new message after the watermark changes nothing, so the record is written only when what it
//!   says changes: once after each step for a channel that only receives.
//! - **Taken** (`w/{conversation}`), written by the indexer only: what it took from the noted
//!   record ([`take`], in one group that deletes the noted one) and hasn't finished yet, and how
//!   far the index got (`through`: the newest message indexed, which tells a write whether it lands
//!   past the watermark or behind it).
//!
//! **Nothing is skipped.** The index holds every stored message as it is now except: the whole
//! conversation when a record says so, the messages from a record's `from` on, and the messages
//! it names. A write keeps that true by noting its message (unless a noted record covers it
//! already), and the indexer clears only what it took, after it read the store: a write after the
//! take finds no noted record and writes a new one, which the next step takes. A removed message
//! is always named (a range read can't see it any more). A step that dies before its save leaves
//! the taken record as it was, so the next step does the work again; indexing a message twice
//! replaces its document, so that costs time, not results.
//!
//! **Bounded.** A record names at most [`MAX_NAMED`] messages; past that a write moves the
//! watermark back to the message instead (it and everything after it is read again), and a removal
//! marks the conversation whole.
//!
//! **The old layout** (one record per message, `{conversation}/{client message ID}`, and
//! `{conversation}` for a whole conversation) is read as what it says until the indexer moved it
//! into taken records ([`migrate_legacy`]), once, forward only.

use std::collections::{BTreeMap, BTreeSet};

use teamcraft_proto::{ClientMessageId, ConversationId};

use crate::error::CoreError;
use crate::store::{LocalStore, MessageOrder, StoreError, Table, write_group};

/// [`Table::SearchQueue`]: what message writes noted since the indexer last took it.
const NOTED_PREFIX: &str = "d/";
/// [`Table::SearchQueue`]: what the indexer took and hasn't finished, and its watermark.
const TAKEN_PREFIX: &str = "w/";
/// Messages a noted record names one by one at most: about 2 KiB of IDs.
pub(crate) const MAX_NAMED: usize = 128;
/// Messages a taken record names at most, after several noted records were merged into it by steps
/// that didn't finish; past it the conversation is indexed whole.
const MAX_TAKEN_NAMED: usize = 4 * MAX_NAMED;
/// The layout of a record's value ([`ConversationQueue::encode`]).
const RECORD_VERSION: u8 = 1;
const IS_WHOLE: u8 = 1;
const HAS_THROUGH: u8 = 2;
const HAS_FROM: u8 = 4;
/// A [`MessageOrder`] encoded: group, value, client message ID.
const ORDER_BYTES: usize = 1 + 8 + 16;
/// Old-layout records deleted per group by [`migrate_legacy`] (issue #2534: big groups hold the
/// store).
const LEGACY_DELETES_PER_GROUP: usize = 128;

/// What of one conversation waits to be indexed, and how far its index got.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConversationQueue {
  /// All of the conversation is indexed again: its messages went, or the index starts over.
  pub(crate) is_whole: bool,
  /// The watermark: every message from here on, in display order, waits.
  pub(crate) maybe_from: Option<MessageOrder>,
  /// Messages behind the watermark that wait, by client message ID: edits and deletions of indexed
  /// messages, older history, and messages that went.
  pub(crate) named: BTreeSet<[u8; 16]>,
  /// The newest message the index read: a written message after it is new (it moves `from`), one
  /// at or before it is named. A hint only: what waits is said by the fields above.
  pub(crate) maybe_through: Option<MessageOrder>,
}

/// What a write did to a message ([`note_message`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MessageWrite {
  /// The store holds it now, at this place.
  Written(MessageOrder),
  /// It went from the store.
  Removed(ClientMessageId),
}

/// The queue as a search reads it: what waits, per conversation, noted and taken together.
#[derive(Debug, Default)]
pub(crate) struct Pending {
  pub(crate) conversations: BTreeMap<ConversationId, ConversationQueue>,
}

/// A taken record as [`take`] left it: what the step works on, and the bytes it wrote, so the save
/// writes the record's next state only if no other indexer took more meanwhile.
#[derive(Clone, Debug)]
pub(crate) struct Taken {
  pub(crate) queue: ConversationQueue,
  pub(crate) record: Vec<u8>,
}

/// A record of [`Table::SearchQueue`] by its key.
enum QueueKey {
  Noted(ConversationId),
  Taken(ConversationId),
  /// The old layout: the whole conversation.
  LegacyWhole(ConversationId),
  /// The old layout: one message.
  LegacyMessage(ConversationId, ClientMessageId),
}

impl ConversationQueue {
  /// All of a conversation waits.
  pub(crate) fn whole() -> Self {
    Self {
      is_whole: true,
      ..Self::default()
    }
  }

  /// Whether anything waits.
  pub(crate) fn is_waiting(&self) -> bool {
    self.is_whole || self.maybe_from.is_some() || !self.named.is_empty()
  }

  /// Takes in what `write` did; whether the record changed (and is to be written).
  pub(crate) fn note(&mut self, write: MessageWrite) -> bool {
    if self.is_whole {
      return false;
    }
    match write {
      MessageWrite::Removed(client_message_id) => self.name_removed(*client_message_id.as_bytes()),
      MessageWrite::Written(order) => {
        if self.maybe_from.is_some_and(|from| order >= from) {
          return false;
        }
        if self.maybe_through.is_none_or(|through| order > through) {
          // New: past the watermark. `from` was after it, if set.
          self.maybe_from = Some(order);
          return true;
        }
        self.name_written(order)
      },
    }
  }

  /// Takes in what waits in `other` as well.
  pub(crate) fn merge(&mut self, other: Self) {
    self.is_whole |= other.is_whole;
    self.maybe_from = match (self.maybe_from, other.maybe_from) {
      (Some(mine), Some(theirs)) => Some(mine.min(theirs)),
      (mine, theirs) => mine.or(theirs),
    };
    self.named.extend(other.named);
    self.maybe_through = self.maybe_through.max(other.maybe_through);
    if self.named.len() > MAX_TAKEN_NAMED {
      self.is_whole = true;
    }
    if self.is_whole {
      self.maybe_from = None;
      self.named.clear();
    }
  }

  /// The record's value: a version, flags, `through`, `from`, then the named IDs. A few dozen
  /// bytes for a channel that only receives.
  pub(crate) fn encode(&self) -> Vec<u8> {
    let mut flags = 0;
    if self.is_whole {
      flags |= IS_WHOLE;
    }
    if self.maybe_through.is_some() {
      flags |= HAS_THROUGH;
    }
    if self.maybe_from.is_some() {
      flags |= HAS_FROM;
    }
    let mut bytes = Vec::with_capacity(2 + 2 * ORDER_BYTES + 2 + 16 * self.named.len());
    bytes.extend_from_slice(&[RECORD_VERSION, flags]);
    for order in [self.maybe_through, self.maybe_from].into_iter().flatten() {
      bytes.push(order.group);
      bytes.extend_from_slice(&order.value.to_be_bytes());
      bytes.extend_from_slice(&order.client_message_id);
    }
    // Invariant-free: at most MAX_TAKEN_NAMED (512) are kept, far below u16::MAX.
    let count = u16::try_from(self.named.len()).unwrap_or(u16::MAX);
    bytes.extend_from_slice(&count.to_be_bytes());
    for id in self.named.iter().take(usize::from(count)) {
      bytes.extend_from_slice(id);
    }
    bytes
  }

  /// A record's value; `None` if it isn't one of this layout.
  pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
    let (&[version, flags], mut rest) = bytes.split_first_chunk::<2>()?;
    if version != RECORD_VERSION {
      return None;
    }
    let mut read_order = |is_there: bool| -> Option<Option<MessageOrder>> {
      if !is_there {
        return Some(None);
      }
      let (order, after) = rest.split_first_chunk::<ORDER_BYTES>()?;
      rest = after;
      let (group, order) = order.split_first()?;
      let (value, client_message_id) = order.split_first_chunk::<8>()?;
      Some(Some(MessageOrder {
        group: *group,
        value: i64::from_be_bytes(*value),
        client_message_id: client_message_id.try_into().ok()?,
      }))
    };
    let maybe_through = read_order(flags & HAS_THROUGH != 0)?;
    let maybe_from = read_order(flags & HAS_FROM != 0)?;
    let (count, mut ids) = rest.split_first_chunk::<2>()?;
    let mut named = BTreeSet::new();
    for _ in 0..u16::from_be_bytes(*count) {
      let (id, after) = ids.split_first_chunk::<16>()?;
      named.insert(*id);
      ids = after;
    }
    if !ids.is_empty() {
      return None;
    }
    Some(Self {
      is_whole: flags & IS_WHOLE != 0,
      maybe_from,
      named,
      maybe_through,
    })
  }

  /// A record's value, or all of the conversation if it isn't readable: what waits is never lost
  /// to a damaged record.
  fn decode_or_whole(bytes: &[u8]) -> Self {
    Self::decode(bytes).unwrap_or_else(Self::whole)
  }

  /// A written message behind the watermark: named, or past [`MAX_NAMED`] the watermark moves
  /// back to it.
  fn name_written(&mut self, order: MessageOrder) -> bool {
    if self.named.contains(&order.client_message_id) {
      return false;
    }
    if self.named.len() < MAX_NAMED {
      self.named.insert(order.client_message_id);
    } else {
      // `from` was after `order`, or not set (checked by the caller).
      self.maybe_from = Some(order);
    }
    true
  }

  /// A removed message: named, as no range read finds it; past [`MAX_NAMED`] the conversation is
  /// indexed whole.
  fn name_removed(&mut self, id: [u8; 16]) -> bool {
    if self.named.contains(&id) {
      return false;
    }
    if self.named.len() < MAX_NAMED {
      self.named.insert(id);
    } else {
      *self = Self {
        maybe_through: self.maybe_through,
        ..Self::whole()
      };
    }
    true
  }
}

impl Pending {
  pub(crate) fn is_empty(&self) -> bool {
    !self.conversations.values().any(ConversationQueue::is_waiting)
  }

  /// The conversations with something waiting.
  pub(crate) fn waiting(&self) -> impl Iterator<Item = (&ConversationId, &ConversationQueue)> {
    self.conversations.iter().filter(|(_, queue)| queue.is_waiting())
  }
}

impl QueueKey {
  fn parse(key: &str) -> Option<Self> {
    if let Some(conversation) = key.strip_prefix(NOTED_PREFIX) {
      return conversation.parse().ok().map(Self::Noted);
    }
    if let Some(conversation) = key.strip_prefix(TAKEN_PREFIX) {
      return conversation.parse().ok().map(Self::Taken);
    }
    match key.split_once('/') {
      None => key.parse().ok().map(Self::LegacyWhole),
      Some((conversation, client)) => Some(Self::LegacyMessage(
        conversation.parse().ok()?,
        ClientMessageId::from_hex(client).ok()?,
      )),
    }
  }
}

/// Notes in `conversation`'s queue what a write did to one of its messages, in the caller's group:
/// one read, and a write only if what the record says changes (issue #2611).
pub(crate) fn note_message(
  store: &(impl LocalStore + ?Sized),
  conversation: ConversationId,
  write: MessageWrite,
) -> Result<(), StoreError> {
  let key = noted_key(conversation);
  let (mut noted, is_new) = match store.get(Table::SearchQueue, &key)? {
    Some(bytes) => (ConversationQueue::decode_or_whole(&bytes), false),
    None => (
      ConversationQueue {
        maybe_through: read_taken(store, conversation)?.and_then(|taken| taken.maybe_through),
        ..ConversationQueue::default()
      },
      true,
    ),
  };
  if noted.note(write) || is_new {
    store.put(Table::SearchQueue, &key, &noted.encode())?;
  }
  Ok(())
}

/// Notes that all of `conversation`'s messages went, in the caller's group: it is indexed again
/// whole.
pub(crate) fn note_conversation(
  store: &(impl LocalStore + ?Sized),
  conversation: ConversationId,
) -> Result<(), StoreError> {
  let key = noted_key(conversation);
  let maybe_noted = store
    .get(Table::SearchQueue, &key)?
    .map(|bytes| ConversationQueue::decode_or_whole(&bytes));
  if maybe_noted.as_ref().is_some_and(|noted| noted.is_whole) {
    return Ok(());
  }
  store.put(Table::SearchQueue, &key, &ConversationQueue::whole().encode())
}

/// Marks `conversation` to be indexed whole in its taken record, in the caller's group (the index
/// starts over).
pub(crate) fn take_whole(store: &impl LocalStore, conversation: ConversationId) -> Result<(), StoreError> {
  let mut taken = read_taken(store, conversation)?.unwrap_or_default();
  taken.merge(ConversationQueue::whole());
  store.put(Table::SearchQueue, &taken_key(conversation), &taken.encode())
}

/// What waits, noted and taken together, with records of the old layout: what a search reads from
/// the store instead of the saved index.
pub(crate) fn read_pending(store: &impl LocalStore) -> Result<Pending, CoreError> {
  let mut pending = Pending::default();
  for (key, value) in store.list(Table::SearchQueue)? {
    let (conversation, queue) = match QueueKey::parse(&key) {
      Some(QueueKey::Noted(conversation) | QueueKey::Taken(conversation)) => {
        (conversation, ConversationQueue::decode_or_whole(&value))
      },
      Some(QueueKey::LegacyWhole(conversation)) => (conversation, ConversationQueue::whole()),
      Some(QueueKey::LegacyMessage(conversation, client_message_id)) => (
        conversation,
        ConversationQueue {
          named: BTreeSet::from([*client_message_id.as_bytes()]),
          ..ConversationQueue::default()
        },
      ),
      None => continue,
    };
    pending
      .conversations
      .entry(conversation)
      .or_default()
      .merge(queue);
  }
  Ok(pending)
}

/// Moves what message writes noted into the taken records, in one group that deletes the noted
/// ones: a write after it notes in a new record, which this step doesn't clear. Returns every taken
/// record, with or without work. No group when nothing was noted.
pub(crate) fn take(store: &impl LocalStore) -> Result<BTreeMap<ConversationId, Taken>, CoreError> {
  let listed = list_records(store)?;
  if listed.noted.is_empty() {
    return Ok(listed.taken);
  }
  write_group(store, || -> Result<_, CoreError> {
    let QueueRecords { noted, mut taken } = list_records(store)?;
    for (conversation, note) in noted {
      let mut queue = taken
        .remove(&conversation)
        .map(|taken| taken.queue)
        .unwrap_or_default();
      queue.merge(note);
      let record = queue.encode();
      store.put(Table::SearchQueue, &taken_key(conversation), &record)?;
      store.delete(Table::SearchQueue, &noted_key(conversation))?;
      taken.insert(conversation, Taken { queue, record });
    }
    Ok(taken)
  })
}

/// Writes `next` as `conversation`'s taken record, in the caller's group, if it is still what the
/// step took (`taken`): another indexer that took more meanwhile keeps its work.
pub(crate) fn finish(
  store: &impl LocalStore,
  conversation: ConversationId,
  taken: &[u8],
  next: &ConversationQueue,
) -> Result<(), StoreError> {
  let key = taken_key(conversation);
  if store.get(Table::SearchQueue, &key)?.as_deref() == Some(taken) {
    store.put(Table::SearchQueue, &key, &next.encode())?;
  }
  Ok(())
}

/// Moves records of the old layout (one per message) into taken records, once (forward only): the
/// taken records are written in one group, the old records deleted after it in small groups. A
/// crash in between leaves old records that the next step moves again, which only repeats work.
/// A conversation with more than [`MAX_NAMED`] waiting messages gets a watermark at the oldest of
/// them that the store holds instead (it and everything after it is read again).
pub(crate) fn migrate_legacy(store: &impl LocalStore) -> Result<(), CoreError> {
  let mut wholes = BTreeSet::new();
  let mut messages: BTreeMap<ConversationId, Vec<ClientMessageId>> = BTreeMap::new();
  let mut keys = Vec::new();
  for (key, _) in store.list(Table::SearchQueue)? {
    match QueueKey::parse(&key) {
      Some(QueueKey::LegacyWhole(conversation)) => {
        wholes.insert(conversation);
      },
      Some(QueueKey::LegacyMessage(conversation, client_message_id)) => {
        messages.entry(conversation).or_default().push(client_message_id);
      },
      Some(QueueKey::Noted(_) | QueueKey::Taken(_)) => continue,
      // Not the queue's: left alone.
      None => continue,
    }
    keys.push(key);
  }
  if keys.is_empty() {
    return Ok(());
  }
  let mut moved: BTreeMap<ConversationId, ConversationQueue> = wholes
    .into_iter()
    .map(|conversation| (conversation, ConversationQueue::whole()))
    .collect();
  for (conversation, ids) in messages {
    if moved.contains_key(&conversation) {
      continue;
    }
    moved.insert(conversation, legacy_messages(store, conversation, &ids)?);
  }
  write_group(store, || -> Result<(), CoreError> {
    for (conversation, queue) in &moved {
      let mut taken = read_taken(store, *conversation)?.unwrap_or_default();
      taken.merge(queue.clone());
      store.put(Table::SearchQueue, &taken_key(*conversation), &taken.encode())?;
    }
    Ok(())
  })?;
  for group in keys.chunks(LEGACY_DELETES_PER_GROUP) {
    write_group(store, || -> Result<(), CoreError> {
      for key in group {
        store.delete(Table::SearchQueue, key)?;
      }
      Ok(())
    })?;
  }
  tracing::info!(
    conversations = moved.len(),
    records = keys.len(),
    "moved the search queue to one record per conversation"
  );
  Ok(())
}

/// The noted and the taken records, by conversation.
#[derive(Default)]
struct QueueRecords {
  noted: BTreeMap<ConversationId, ConversationQueue>,
  taken: BTreeMap<ConversationId, Taken>,
}

fn list_records(store: &impl LocalStore) -> Result<QueueRecords, StoreError> {
  let mut records = QueueRecords::default();
  for (key, value) in store.list(Table::SearchQueue)? {
    match QueueKey::parse(&key) {
      Some(QueueKey::Noted(conversation)) => {
        records
          .noted
          .insert(conversation, ConversationQueue::decode_or_whole(&value));
      },
      Some(QueueKey::Taken(conversation)) => {
        let queue = ConversationQueue::decode_or_whole(&value);
        records.taken.insert(conversation, Taken { queue, record: value });
      },
      // The old layout waits for `migrate_legacy`.
      Some(QueueKey::LegacyWhole(_) | QueueKey::LegacyMessage(..)) | None => {},
    }
  }
  Ok(records)
}

/// The old layout's messages of one conversation as a queue: named, or past [`MAX_NAMED`] a
/// watermark at the oldest the store holds, with the ones it no longer holds named (past
/// [`MAX_NAMED`] of those, the whole conversation).
fn legacy_messages(
  store: &impl LocalStore,
  conversation: ConversationId,
  ids: &[ClientMessageId],
) -> Result<ConversationQueue, StoreError> {
  if ids.len() <= MAX_NAMED {
    return Ok(ConversationQueue {
      named: ids.iter().map(|id| *id.as_bytes()).collect(),
      ..ConversationQueue::default()
    });
  }
  let mut queue = ConversationQueue::default();
  for id in ids {
    match store.message(conversation, *id)? {
      Some(message) => {
        let order = message.order();
        queue.maybe_from = Some(queue.maybe_from.map_or(order, |from| from.min(order)));
      },
      None => {
        queue.named.insert(*id.as_bytes());
      },
    }
  }
  if queue.named.len() > MAX_NAMED {
    return Ok(ConversationQueue::whole());
  }
  Ok(queue)
}

fn read_taken(
  store: &(impl LocalStore + ?Sized),
  conversation: ConversationId,
) -> Result<Option<ConversationQueue>, StoreError> {
  Ok(
    store
      .get(Table::SearchQueue, &taken_key(conversation))?
      .map(|bytes| ConversationQueue::decode_or_whole(&bytes)),
  )
}

fn noted_key(conversation: ConversationId) -> String {
  format!("{NOTED_PREFIX}{conversation}")
}

fn taken_key(conversation: ConversationId) -> String {
  format!("{TAKEN_PREFIX}{conversation}")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_record_reads_back_as_written() {
    let queue = ConversationQueue {
      is_whole: false,
      maybe_from: Some(order(0, 77, 3)),
      named: BTreeSet::from([[1; 16], [2; 16]]),
      maybe_through: Some(order(0, 70, 9)),
    };
    assert_eq!(ConversationQueue::decode(&queue.encode()), Some(queue));
    let whole = ConversationQueue::whole();
    assert_eq!(ConversationQueue::decode(&whole.encode()), Some(whole));
    // A channel that only receives: a watermark and a hint, a few dozen bytes.
    assert_eq!(
      ConversationQueue {
        maybe_from: Some(order(0, 1, 1)),
        maybe_through: Some(order(0, 0, 1)),
        ..ConversationQueue::default()
      }
      .encode()
      .len(),
      2 + 2 * ORDER_BYTES + 2
    );
  }

  #[test]
  fn damaged_records_mean_the_whole_conversation() {
    for damaged in [
      &b""[..],
      b"\x01",
      b"\x02\x00\x00\x00",
      b"\x01\x04\x00",
      b"\x01\x00\x00\x01\x05",
    ] {
      assert_eq!(ConversationQueue::decode(damaged), None, "{damaged:?}");
      assert!(ConversationQueue::decode_or_whole(damaged).is_whole);
    }
    // Trailing bytes.
    let mut long = ConversationQueue::default().encode();
    long.push(0);
    assert_eq!(ConversationQueue::decode(&long), None);
  }

  mod noting {
    use super::*;

    /// New messages past the watermark write the record once.
    #[test]
    fn new_messages_change_the_record_once() {
      let mut queue = indexed_through(10);
      assert!(queue.note(written(11)));
      assert_eq!(queue.maybe_from, Some(order(0, 11, 11)));
      for value in 12..100 {
        assert!(!queue.note(written(value)));
      }
      // Written again past the watermark: an edit of a message that waits anyway.
      assert!(!queue.note(written(11)));
      assert!(queue.named.is_empty());
    }

    /// An edit or older history behind the watermark is named; a message after the indexed ones
    /// but before `from` moves `from` back.
    #[test]
    fn messages_behind_the_watermark_are_named() {
      let mut queue = indexed_through(10);
      assert!(queue.note(written(20)));
      assert!(queue.note(written(4)));
      assert!(!queue.note(written(4)));
      assert!(queue.note(written(15)));
      assert_eq!(queue.maybe_from, Some(order(0, 15, 15)));
      assert_eq!(queue.named, BTreeSet::from([id(4)]));
    }

    /// A removed message is named wherever it was: no range read finds it.
    #[test]
    fn a_removal_is_named() {
      let mut queue = indexed_through(10);
      assert!(queue.note(written(12)));
      assert!(queue.note(MessageWrite::Removed(ClientMessageId::from_bytes(id(13)))));
      assert_eq!(queue.named, BTreeSet::from([id(13)]));
    }

    /// Past [`MAX_NAMED`] a write moves the watermark back, a removal makes it whole: the record
    /// stays small.
    #[test]
    fn the_record_stays_bounded() {
      let mut queue = indexed_through(10_000);
      for value in 0..i64::try_from(MAX_NAMED).unwrap() {
        assert!(queue.note(written(1_000 + value)));
      }
      assert_eq!(queue.named.len(), MAX_NAMED);
      assert!(queue.note(written(500)));
      assert_eq!(queue.maybe_from, Some(order(0, 500, 500)));
      assert!(!queue.note(written(600)));
      assert!(queue.note(MessageWrite::Removed(ClientMessageId::from_bytes(id(7)))));
      assert!(queue.is_whole);
      assert!(queue.named.is_empty());
      assert_eq!(queue.maybe_through, Some(order(0, 10_000, 10_000)));
      assert!(!queue.note(written(1)));
    }

    /// Before anything was indexed there is no watermark: the first write sets one.
    #[test]
    fn without_a_watermark_the_first_write_sets_one() {
      let mut queue = ConversationQueue::default();
      assert!(queue.note(written(50)));
      assert_eq!(queue.maybe_from, Some(order(0, 50, 50)));
      assert!(queue.note(written(40)));
      assert_eq!(queue.maybe_from, Some(order(0, 40, 40)));
    }
  }

  #[test]
  fn merging_keeps_everything_that_waits() {
    let mut taken = ConversationQueue {
      maybe_from: Some(order(0, 30, 30)),
      named: BTreeSet::from([id(1)]),
      maybe_through: Some(order(0, 20, 20)),
      ..ConversationQueue::default()
    };
    taken.merge(ConversationQueue {
      maybe_from: Some(order(0, 25, 25)),
      named: BTreeSet::from([id(2)]),
      maybe_through: Some(order(0, 10, 10)),
      ..ConversationQueue::default()
    });
    assert_eq!(taken.maybe_from, Some(order(0, 25, 25)));
    assert_eq!(taken.named, BTreeSet::from([id(1), id(2)]));
    assert_eq!(taken.maybe_through, Some(order(0, 20, 20)));
    taken.merge(ConversationQueue::whole());
    assert!(taken.is_whole);
    assert_eq!(taken.maybe_from, None);
    assert!(taken.named.is_empty());
    assert_eq!(taken.maybe_through, Some(order(0, 20, 20)));

    let mut crowded = ConversationQueue::default();
    for n in 0..=MAX_TAKEN_NAMED {
      crowded.merge(ConversationQueue {
        named: BTreeSet::from([id(i64::try_from(n).unwrap())]),
        ..ConversationQueue::default()
      });
    }
    assert!(crowded.is_whole);
  }

  fn indexed_through(value: i64) -> ConversationQueue {
    ConversationQueue {
      maybe_through: Some(order(0, value, value)),
      ..ConversationQueue::default()
    }
  }

  fn written(value: i64) -> MessageWrite {
    MessageWrite::Written(order(0, value, value))
  }

  fn order(group: u8, value: i64, n: i64) -> MessageOrder {
    MessageOrder {
      group,
      value,
      client_message_id: id(n),
    }
  }

  fn id(n: i64) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[8..].copy_from_slice(&n.to_be_bytes());
    bytes
  }
}
