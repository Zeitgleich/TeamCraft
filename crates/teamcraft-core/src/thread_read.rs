//! Followed threads and how far each was read, as this device keeps them (docs/unread-model.md
//! §4.2, "Thread unread"; §4.3, `ThreadReadState`).
//!
//! Thread counts come from the server: the device doesn't download every reply of every followed
//! thread to count it (§4.1, principle 6). `GET /threads` brings them once per connection, and each
//! `thread_update` brings one thread's new counts, so nothing is read again per update. What the
//! device adds is the thread's read position: the server's and this device's own, merged like a
//! conversation's [`crate::read_position::ReadState`] (never back). A thread read here clears its
//! count at once, also offline, before the server confirms it.
//!
//! One record per followed thread in [`Table::Threads`], keyed `conversation/thread`. Records from
//! before the read state (the server's `ThreadSummary` as it came) read as one with no position.

use serde::{Deserialize, Serialize};
use teamcraft_proto::{
  ConversationId, MessageId, ThreadCounts, ThreadFollowReason, ThreadFollowState, ThreadId, ThreadSummary,
};

use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// The read position of one followed thread (docs/unread-model.md §4.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadReadState {
  /// What the server last said of this account's position in the thread: moved by this device's
  /// reads once sent, and by the other devices'.
  #[serde(rename = "server", default, skip_serializing_if = "Option::is_none")]
  pub maybe_server: Option<MessageId>,
  /// How far this device read, moved at once (also offline) before the server has it.
  #[serde(rename = "local", default, skip_serializing_if = "Option::is_none")]
  pub maybe_local: Option<MessageId>,
}

impl ThreadReadState {
  /// The read position: the newest of the server's and this device's.
  pub fn effective(&self) -> Option<MessageId> {
    self.maybe_server.max(self.maybe_local)
  }
}

/// One followed thread: the server's counts and the read position they are relative to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowedThread {
  pub conversation_id: ConversationId,
  pub thread_id: ThreadId,
  pub follow_reason: ThreadFollowReason,
  pub reply_count: u32,
  /// The server's count of replies by others after its position ([`ThreadReadState::maybe_server`]).
  pub unread_count: u32,
  pub mention_count: u32,
  /// The newest reply the counts know of, by anyone.
  #[serde(rename = "last_reply_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_reply_id: Option<MessageId>,
  #[serde(default)]
  pub read: ThreadReadState,
}

impl FollowedThread {
  /// The unread and mention counts to show. Read through the newest reply (here or on another
  /// device): none. Otherwise the server's. A read here that stops before the newest reply (rare:
  /// a read takes the newest reply the device holds) keeps the server's counts until it answers
  /// with the new ones; nothing is downloaded to count the rest.
  pub fn shown_counts(&self) -> (u32, u32) {
    let is_read_through = self
      .maybe_last_reply_id
      .is_some_and(|last| self.read.effective().is_some_and(|read| read >= last));
    if is_read_through {
      (0, 0)
    } else {
      (self.unread_count, self.mention_count)
    }
  }

  /// The thread as the UI lists it, with [`Self::shown_counts`]. The preview of the last reply is
  /// the UI's own (it reads the thread's messages).
  pub fn summary(&self) -> ThreadSummary {
    let (unread_count, mention_count) = self.shown_counts();
    ThreadSummary {
      conversation_id: self.conversation_id,
      thread_id: self.thread_id,
      follow_reason: self.follow_reason.clone(),
      reply_count: self.reply_count,
      unread_count,
      mention_count,
      maybe_last_reply: None,
      maybe_last_read: self.read.effective(),
    }
  }

  fn from_server(conversation: ConversationId, thread: ThreadId, counts: &ServerCounts) -> Self {
    Self {
      conversation_id: conversation,
      thread_id: thread,
      follow_reason: counts.follow_reason.clone(),
      reply_count: counts.reply_count,
      unread_count: counts.unread_count,
      mention_count: counts.mention_count,
      maybe_last_reply_id: counts.maybe_last_reply_id,
      read: ThreadReadState {
        maybe_server: counts.maybe_last_read,
        maybe_local: None,
      },
    }
  }

  /// Takes the server's counts unless they are older than the kept ones (an answer of `GET
  /// /threads` that was on its way while a `thread_update` arrived): counts that know an older
  /// newest reply or an older read position. The positions merge by `max` either way.
  fn merge_server(&mut self, counts: &ServerCounts) {
    let is_stale = counts.maybe_last_reply_id < self.maybe_last_reply_id
      || counts.maybe_last_read < self.read.maybe_server;
    if !is_stale {
      self.follow_reason = counts.follow_reason.clone();
      self.reply_count = counts.reply_count;
      self.unread_count = counts.unread_count;
      self.mention_count = counts.mention_count;
      self.maybe_last_reply_id = counts.maybe_last_reply_id;
    }
    if let Some(position) = counts.maybe_last_read {
      raise(&mut self.read.maybe_server, position);
    }
  }
}

/// The server's word on one followed thread, from either `GET /threads` or `thread_update`.
#[derive(Clone, Debug)]
struct ServerCounts {
  follow_reason: ThreadFollowReason,
  reply_count: u32,
  unread_count: u32,
  mention_count: u32,
  maybe_last_reply_id: Option<MessageId>,
  maybe_last_read: Option<MessageId>,
}

impl ServerCounts {
  fn of_summary(summary: &ThreadSummary) -> Self {
    Self {
      follow_reason: summary.follow_reason.clone(),
      reply_count: summary.reply_count,
      unread_count: summary.unread_count,
      mention_count: summary.mention_count,
      maybe_last_reply_id: summary.maybe_last_reply.as_ref().map(|reply| reply.id),
      maybe_last_read: summary.maybe_last_read,
    }
  }

  fn of_update(counts: &ThreadCounts) -> Self {
    Self {
      follow_reason: counts.follow_reason.clone(),
      reply_count: counts.reply_count,
      unread_count: counts.unread_count,
      mention_count: counts.mention_count,
      maybe_last_reply_id: counts.maybe_last_reply_id,
      maybe_last_read: counts.maybe_last_read,
    }
  }
}

/// Every followed thread, most recently active first. A record that doesn't decode is left out.
pub fn followed(store: &impl LocalStore) -> Result<Vec<FollowedThread>, CoreError> {
  let mut threads: Vec<FollowedThread> = store
    .list(Table::Threads)?
    .into_iter()
    .filter_map(|(_, bytes)| records::decode(&bytes).ok())
    .collect();
  threads.sort_by_key(|thread| std::cmp::Reverse(thread.maybe_last_reply_id));
  Ok(threads)
}

/// The followed threads as the UI lists them, with the counts to show ([`FollowedThread::summary`]).
pub fn summaries(store: &impl LocalStore) -> Result<Vec<ThreadSummary>, CoreError> {
  Ok(followed(store)?.iter().map(FollowedThread::summary).collect())
}

/// The server listed the followed threads (`GET /threads`, once per connection): they replace the
/// kept ones, each merged with what is kept of it ([`FollowedThread::merge_server`]), so this
/// device's own read position stays. A thread the list doesn't name is no longer followed.
pub(crate) fn replace_all(store: &impl LocalStore, threads: &[ThreadSummary]) -> Result<(), CoreError> {
  let mut kept: std::collections::HashMap<String, FollowedThread> = store
    .list(Table::Threads)?
    .into_iter()
    .filter_map(|(key, bytes)| Some((key, records::decode(&bytes).ok()?)))
    .collect();
  crate::store::write_group(store, || -> Result<(), CoreError> {
    for summary in threads {
      let key = thread_key(summary.conversation_id, summary.thread_id);
      let counts = ServerCounts::of_summary(summary);
      let record = match kept.remove(&key) {
        Some(mut record) => {
          record.merge_server(&counts);
          record
        },
        None => FollowedThread::from_server(summary.conversation_id, summary.thread_id, &counts),
      };
      records::put_json(store, Table::Threads, &key, &record)?;
    }
    for key in kept.into_keys() {
      store.delete(Table::Threads, &key)?;
    }
    Ok(())
  })
}

/// A `thread_update` came in: the thread's record takes the counts it carries, or goes when the
/// user no longer follows it. A state this version doesn't know changes nothing; the next
/// connection's `GET /threads` brings it.
pub(crate) fn apply_update(
  store: &impl LocalStore,
  conversation: ConversationId,
  thread: ThreadId,
  state: &ThreadFollowState,
) -> Result<(), CoreError> {
  let key = thread_key(conversation, thread);
  match state {
    ThreadFollowState::Following(counts) => {
      let counts = ServerCounts::of_update(counts);
      let record = match get(store, conversation, thread)? {
        Some(mut record) => {
          record.merge_server(&counts);
          record
        },
        None => FollowedThread::from_server(conversation, thread, &counts),
      };
      records::put_json(store, Table::Threads, &key, &record)
    },
    ThreadFollowState::Unfollowed => {
      store.delete(Table::Threads, &key)?;
      Ok(())
    },
    ThreadFollowState::Unknown => {
      tracing::debug!(conversation_id = %conversation, thread_id = %thread, "thread update in a form this version doesn't know");
      Ok(())
    },
  }
}

/// The user read `thread` through `message` on this device: the position moves there now, never
/// back, so its count goes before the server confirms it. A thread the device keeps no record of
/// (not followed) has no count to clear.
#[cfg(feature = "ui")]
pub(crate) fn note_local(
  store: &impl LocalStore,
  conversation: ConversationId,
  thread: ThreadId,
  message: MessageId,
) -> Result<(), CoreError> {
  let Some(mut record) = get(store, conversation, thread)? else {
    return Ok(());
  };
  if !raise(&mut record.read.maybe_local, message) {
    return Ok(());
  }
  records::put_json(store, Table::Threads, &thread_key(conversation, thread), &record)
}

/// The kept record of one thread, if it is followed.
pub fn get(
  store: &impl LocalStore,
  conversation: ConversationId,
  thread: ThreadId,
) -> Result<Option<FollowedThread>, CoreError> {
  records::get_json(store, Table::Threads, &thread_key(conversation, thread))
}

fn thread_key(conversation: ConversationId, thread: ThreadId) -> String {
  format!("{conversation}/{thread}")
}

/// Moves `slot` up to `position`; whether it moved.
fn raise(slot: &mut Option<MessageId>, position: MessageId) -> bool {
  if slot.is_some_and(|kept| kept >= position) {
    return false;
  }
  *slot = Some(position);
  true
}
