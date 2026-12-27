//! Messages: the outbox (client message IDs, retries), encryption with the conversation's content
//! key, decryption of incoming messages and paged history (e2ee.md §4.1, §4.4).

use std::collections::HashMap;

use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use teamcraft_crypto::key_bag::KeyBag;
use teamcraft_crypto::message::{
  EncryptedMessage, MessageContext, MessageError, decrypt_message, decrypt_unsigned_message, encrypt_message,
};
use teamcraft_proto::{
  Base64Bytes, CanvasPageId, ClientMessageId, ConversationId, Id, ListConversationMembersResponse,
  ListMessagesQuery, ListMessagesResponse, MessageId, MessageResponse, SendMessageRequest, Snowflake,
  ThreadId, UserId, addresses_everyone,
};
use zeroize::Zeroizing;

#[cfg(not(target_arch = "wasm32"))]
use super::segments::{announces_segment, note_segment_announcement};
use super::{Client, stored_poll_limits};
use crate::api::{ApiError, ServerApi};
use crate::convert;
use crate::error::CoreError;
use crate::records::{self, OutboxEntry};
use crate::store::{
  EditRecord, LocalStore, MessageContent, MessageEdge, MessageMeta, Priority, StoredMessage, Table,
  Unreadable,
};

/// Result of [`Client::flush_outbox`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlushReport {
  pub sent: usize,
  /// Still waiting: offline, or no content key yet.
  pub pending: usize,
  /// Rejected by the server; kept with the error for the UI to offer "retry" or "delete".
  pub failed: usize,
  /// Why the outbox waits changed (#2535): the UI reads it again.
  pub is_wait_changed: bool,
}

/// Which outbox entries a flush sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutboxScope {
  All,
  /// Only those whose conversation was caught up on this connection (during a catch-up).
  CaughtUp,
}

/// Messages a removed device sent shortly before its removal reached this device can carry a
/// slightly later server time; they still count.
pub(crate) const REMOVED_SENDER_GRACE_MS: i64 = 5 * 60 * 1000;
/// How long a group of received messages runs at least before it ends early for a waiting read
/// ([`Client::receive_in_groups`]): a read waits about this long at worst, and a catch-up the UI
/// reads all the time still writes in groups, not message by message.
const GROUP_TURN_MS: i64 = 16;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Writes a text message to the store and the outbox, then tries to send it. Works offline: the
  /// message stays in the outbox until [`Self::flush_outbox`] gets it through.
  pub async fn send_text(
    &mut self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    body: &str,
  ) -> Result<ClientMessageId, CoreError> {
    self
      .send_text_mentioning(conversation, maybe_thread, body, Vec::new())
      .await
  }

  /// Like [`Self::send_text`], notifying `mentions` (their IDs are visible to the server).
  pub async fn send_text_mentioning(
    &mut self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    body: &str,
    mentions: Vec<UserId>,
  ) -> Result<ClientMessageId, CoreError> {
    let content = MessageContent::Text {
      body: body.to_string(),
      mentions,
      meta: Default::default(),
    };
    let id = self.enqueue(conversation, maybe_thread, content)?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Sends an edit of a channel's shared notes page (e2ee.md §4.11): a Yjs update of the first page
  /// (`None`) or a further one, kept in this device's page at once, notifying `mentions` (issue
  /// #2361). For headless clients (the end-to-end harness); the apps go through the UI backend's
  /// `edit_canvas`, which also checks the right to post and whom a mention may name.
  pub async fn send_canvas_update(
    &mut self,
    conversation: ConversationId,
    maybe_page: Option<CanvasPageId>,
    update: Vec<u8>,
    is_snapshot: bool,
    mentions: Vec<UserId>,
  ) -> Result<ClientMessageId, CoreError> {
    let content = MessageContent::Canvas {
      update: Base64Bytes::new(update),
      is_snapshot,
      maybe_page,
      mentions,
    };
    let id = self.enqueue(conversation, None, content.clone())?;
    apply_control(
      &self.store,
      conversation,
      self.account.user_id,
      &content,
      self.now_ms(),
    )?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Replaces the text of one of the user's own messages.
  pub async fn edit_message(
    &mut self,
    conversation: ConversationId,
    target: ClientMessageId,
    body: &str,
  ) -> Result<ClientMessageId, CoreError> {
    let id = self.enqueue(
      conversation,
      None,
      MessageContent::Edit {
        target,
        body: body.to_string(),
        custom_emoji: Vec::new(),
      },
    )?;
    apply_control(
      &self.store,
      conversation,
      self.account.user_id,
      &MessageContent::Edit {
        target,
        body: body.to_string(),
        custom_emoji: Vec::new(),
      },
      self.now_ms(),
    )?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Withdraws one of the user's own messages.
  pub async fn delete_message(
    &mut self,
    conversation: ConversationId,
    target: ClientMessageId,
  ) -> Result<ClientMessageId, CoreError> {
    let id = self.enqueue(conversation, None, MessageContent::Delete { target })?;
    apply_control(
      &self.store,
      conversation,
      self.account.user_id,
      &MessageContent::Delete { target },
      self.now_ms(),
    )?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Adds or removes the user's reaction to a message (reactions are encrypted messages too).
  pub async fn react(
    &mut self,
    conversation: ConversationId,
    target: ClientMessageId,
    emoji: &str,
    is_added: bool,
  ) -> Result<ClientMessageId, CoreError> {
    let content = MessageContent::Reaction {
      target,
      emoji: emoji.to_string(),
      is_added,
      maybe_custom: None,
    };
    let id = self.enqueue(conversation, None, content)?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Sends a poll (issue #205, e2ee.md §4.12): a text message carrying `spec`, whose text
  /// `fallback` is what versions before polls show. Refused when `spec` breaks the limits the server published (the defaults without any)
  /// or its closing time has passed.
  pub async fn post_poll(
    &mut self,
    conversation: ConversationId,
    spec: teamcraft_proto::PollSpec,
    fallback: &str,
  ) -> Result<ClientMessageId, CoreError> {
    spec
      .check_at(&stored_poll_limits(&self.store), self.now_ms())
      .map_err(|error| CoreError::InvalidRequest(error.to_string()))?;
    let content = MessageContent::Text {
      body: fallback.to_owned(),
      mentions: Vec::new(),
      meta: MessageMeta {
        maybe_poll: Some(Box::new(spec)),
        ..MessageMeta::default()
      },
    };
    let id = self.enqueue(conversation, None, content)?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Votes in the poll `poll` for the options at `choices`, replacing the user's earlier vote; none
  /// withdraws it. Like a reaction, an encrypted message the conversation's devices count; in an
  /// anonymous poll a sealed ballot queued for its box instead (the poll's ID is returned then).
  pub async fn vote_in_poll(
    &mut self,
    conversation: ConversationId,
    poll: ClientMessageId,
    choices: Vec<u32>,
  ) -> Result<ClientMessageId, CoreError> {
    // e2ee.md §4.12.1: never a signed vote in an anonymous poll; its ballot goes to the box.
    if let Some(stored) = self.store.message(conversation, poll)?
      && crate::anonymous_poll::anonymous_poll_of(&stored).is_some()
    {
      self
        .queue_action(super::PendingAction::Ballot {
          conversation,
          poll,
          choices,
        })
        .await?;
      return Ok(poll);
    }
    let content = MessageContent::PollVote {
      target: poll,
      choices,
    };
    let id = self.enqueue(conversation, None, content)?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Closes the poll `poll`; only a close by the poll's sender counts.
  pub async fn close_poll(
    &mut self,
    conversation: ConversationId,
    poll: ClientMessageId,
  ) -> Result<ClientMessageId, CoreError> {
    if let Some(stored) = self.store.message(conversation, poll)?
      && crate::anonymous_poll::anonymous_poll_of(&stored).is_some()
    {
      self
        .queue_action(super::PendingAction::CloseBallotBox { conversation, poll })
        .await?;
      return Ok(poll);
    }
    let id = self.enqueue(conversation, None, MessageContent::PollClose { target: poll })?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Sends what's in the outbox, oldest first. Stops at the first network error.
  pub async fn flush_outbox(&mut self) -> Result<FlushReport, CoreError> {
    self.flush_outbox_where(OutboxScope::All).await
  }

  /// Sends what waits for conversations already caught up on this connection, during a catch-up of
  /// the others: a reply typed right after opening the app goes out once its conversation is current,
  /// not after every other one. The rest waits for the end, as their groups may still move.
  pub(crate) async fn flush_outbox_of_current(&mut self) -> Result<FlushReport, CoreError> {
    self.flush_outbox_where(OutboxScope::CaughtUp).await
  }

  async fn flush_outbox_where(&mut self, scope: OutboxScope) -> Result<FlushReport, CoreError> {
    let mut report = FlushReport::default();
    let mut entries = records::outbox(&self.store)?;
    if scope == OutboxScope::CaughtUp {
      entries.retain(|entry| self.mls_current.contains(&entry.conversation_id));
    }
    entries.sort_by_key(|entry| {
      self
        .store
        .message(entry.conversation_id, entry.client_message_id)
        .ok()
        .flatten()
        .map_or(0, |m| m.sent_at_ms)
    });
    let now = self.now_ms();
    // The server asked to wait, or failed just now: nothing is tried before the pause ends (#2535).
    let mut is_offline = !self.send_backoff.is_due(now);
    // Per conversation whose entries were tried: whether one was held back for a missing key.
    let mut held_for_key: HashMap<ConversationId, bool> = HashMap::new();
    for mut entry in entries {
      if entry.maybe_last_error.is_some() {
        report.failed += 1;
        continue;
      }
      if is_offline
        || super::files::pending_upload(&self.store, entry.conversation_id, entry.client_message_id)?
          .is_some()
        || super::previews::has_pending_preview(&self.store, entry.conversation_id, entry.client_message_id)?
      {
        // Offline, its files are still uploading, or its link preview is being made.
        report.pending += 1;
        continue;
      }
      // Nobody could tell an empty message from a deleted one (#2820). Its files failed before
      // they were kept for a retry, or were never stored.
      if self
        .store
        .message(entry.conversation_id, entry.client_message_id)?
        .is_some_and(|stored| stored.content.is_blank())
      {
        tracing::warn!(conversation_id = %entry.conversation_id, "a message without content is not sent");
        entry.maybe_last_error = Some("the message has no content".to_owned());
        let key = records::outbox_key(entry.conversation_id, entry.client_message_id);
        records::put_json(&self.store, Table::Outbox, &key, &entry)?;
        report.failed += 1;
        continue;
      }
      // Never send under a key a member removed meanwhile still holds: catch up the group first
      // (e2ee.md §4.6).
      match self.ensure_mls_current(entry.conversation_id).await {
        Ok(()) => {},
        Err(error) if error.is_transient() => {
          is_offline = true;
          report.pending += 1;
          report.is_wait_changed |=
            self
              .send_backoff
              .failed(&self.store, &self.settings.send_retry, now, &error)?;
          continue;
        },
        // Not something a retry fixes; holding the message back for good would be worse.
        Err(error) => {
          tracing::warn!(conversation_id = %entry.conversation_id, %error, "sending without MLS catch-up")
        },
      }
      match self.send_entry(&entry).await {
        Ok(true) => {
          held_for_key.entry(entry.conversation_id).or_insert(false);
          report.sent += 1;
          report.is_wait_changed |= self.send_backoff.succeeded(&self.store)?;
        },
        Ok(false) => {
          held_for_key.insert(entry.conversation_id, true);
          report.pending += 1;
        },
        Err(error) if error.is_retry_later() => {
          is_offline = true;
          report.pending += 1;
          report.is_wait_changed |=
            self
              .send_backoff
              .failed(&self.store, &self.settings.send_retry, now, &error)?;
        },
        Err(error) => {
          tracing::warn!(conversation_id = %entry.conversation_id, %error, "message rejected");
          entry.attempts += 1;
          entry.maybe_last_error = Some(error.to_string());
          let key = records::outbox_key(entry.conversation_id, entry.client_message_id);
          records::put_json(&self.store, Table::Outbox, &key, &entry)?;
          // Refused: it no longer stands in the way of what others changed.
          if let Some(MessageContent::IntegrationSource { change }) = self
            .store
            .message(entry.conversation_id, entry.client_message_id)?
            .map(|stored| stored.content)
          {
            crate::integration_sources::settle_source_change(
              &self.store,
              entry.conversation_id,
              self.account.user_id,
              &change,
              0,
              None,
            )?;
          }
          report.failed += 1;
        },
      }
    }
    // Shown as "this device isn't set up for this conversation yet" until its messages go out
    // (issue #1878).
    for (conversation, is_held) in held_for_key {
      super::member_device::note_sends_held_for_key(&self.store, conversation, is_held)?;
    }
    Ok(report)
  }

  /// Puts a failed outbox message back in line, e.g. after the user tapped "retry".
  pub fn retry_failed(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<(), CoreError> {
    records::retry_failed(&self.store, conversation, client_message_id)
  }

  /// Loads one page of older history before the oldest message this device has. Returns how many
  /// messages arrived; `0` means the beginning (or the history this device may see) is reached.
  pub async fn load_older_messages(&mut self, conversation: ConversationId) -> Result<usize, CoreError> {
    let maybe_oldest = self.store.edge_server_id(conversation, MessageEdge::Oldest)?;
    let query = ListMessagesQuery {
      maybe_before: maybe_oldest,
      maybe_after: None,
      maybe_limit: Some(self.settings.history_page_size),
    };
    let page = self.api.list_messages(conversation, &query).await?;
    let count = page.messages.len();
    self.receive_earlier_page(conversation, page.messages).await?;
    Ok(count)
  }

  /// Loads the first page of history sent at or after `from_ms` (Unix milliseconds), for "jump to
  /// date" in channels too big to hold locally. Message IDs are snowflakes, so the time is a cursor
  /// and no scan is needed. The page is merged into the store next to what is already there; what
  /// lies between it and the messages held after it is noted as a hole (`history_gaps.rs`), read
  /// when the user scrolls there. Returns how many messages arrived.
  pub async fn load_messages_from(
    &mut self,
    conversation: ConversationId,
    from_ms: i64,
  ) -> Result<usize, CoreError> {
    let cursor = MessageId::from_snowflake(Snowflake::cursor_before(from_ms));
    let query = ListMessagesQuery {
      maybe_before: None,
      maybe_after: Some(cursor),
      maybe_limit: Some(self.settings.history_page_size),
    };
    let page = self.api.list_messages(conversation, &query).await?;
    let count = page.messages.len();
    let maybe_oldest = self.oldest_held(conversation)?;
    let (has_more, maybe_bounds) = (page.has_more, super::history_gaps::bounds(&page.messages));
    self.receive_earlier_page(conversation, page.messages).await?;
    self.note_jump_page(conversation, cursor, maybe_bounds, has_more, maybe_oldest)?;
    Ok(count)
  }

  /// Fetches messages newer than the newest one this device has (after being offline), and the
  /// first time the newest page of history.
  pub async fn catch_up_messages(&mut self, conversation: ConversationId) -> Result<usize, CoreError> {
    self.catch_up_messages_from(conversation, None, None).await
  }

  /// [`Self::catch_up_messages`] with its first request already answered (a catch-up reads
  /// several conversations' first pages at once, issue #247): `maybe_first` answers
  /// [`Self::first_messages_query`]. After `maybe_pages` pages of new messages with more to come,
  /// the newest page is read and the rest noted as the conversation's backlog, which the caller
  /// reads ([`Self::read_backlog`], issue #1423).
  pub(crate) async fn catch_up_messages_from(
    &mut self,
    conversation: ConversationId,
    mut maybe_first: Option<Result<ListMessagesResponse, ApiError>>,
    maybe_pages: Option<u32>,
  ) -> Result<usize, CoreError> {
    let _step = crate::timing::step("catch_up_messages");
    let mut total = 0;
    if !self.is_history_loaded(conversation)? {
      let query = self.first_messages_query(conversation)?;
      let page = match maybe_first.take() {
        Some(first) => first?,
        None => self.api.list_messages(conversation, &query).await?,
      };
      total += page.messages.len();
      let maybe_newest = page.messages.iter().map(|message| message.id).max();
      self.receive_page(page.messages).await?;
      records::put_json(&self.store, Table::SyncState, &history_key(conversation), &true)?;
      if query.maybe_before.is_none() {
        // That was the newest page: what came since arrives as gateway events.
        self.note_read_through(conversation, maybe_newest)?;
        return Ok(total);
      }
    }
    // Without a stored server message (an empty conversation, or only own messages not sent yet)
    // there is no cursor: the newest page is read, and what came since arrives as events.
    let mut maybe_cursor = self.catch_up_cursor(conversation)?;
    let mut pages = 0_u32;
    loop {
      let is_newest_page = maybe_cursor.is_none();
      let page = match maybe_first.take() {
        Some(first) => first?,
        None => {
          let query = ListMessagesQuery {
            maybe_before: None,
            maybe_after: maybe_cursor,
            maybe_limit: Some(self.settings.history_page_size),
          };
          self.api.list_messages(conversation, &query).await?
        },
      };
      total += page.messages.len();
      maybe_cursor = maybe_cursor.max(page.messages.iter().map(|message| message.id).max());
      self.receive_page(page.messages).await?;
      // After the page is stored: a crash in between reads it again rather than skip it.
      self.note_read_through(conversation, maybe_cursor)?;
      // The newest page's `has_more` speaks of older messages, not newer ones.
      if is_newest_page || !page.has_more {
        return Ok(total + self.load_imported_history(conversation).await?);
      }
      pages = pages.saturating_add(1);
      if let Some(cursor) = maybe_cursor
        && maybe_pages.is_some_and(|max| pages >= max)
      {
        // Boxed: rare, and it would otherwise sit in every conversation's catch-up.
        total += Box::pin(self.read_newest_ahead(conversation, cursor)).await?;
        return Ok(total + self.load_imported_history(conversation).await?);
      }
    }
  }

  /// A catch-up's jump to the newest messages (issue #1423): the newest page, and what lies between
  /// it and `cursor`, the newest message read in order, noted as the backlog. Returns how many
  /// messages arrived.
  async fn read_newest_ahead(
    &mut self,
    conversation: ConversationId,
    cursor: MessageId,
  ) -> Result<usize, CoreError> {
    let query = ListMessagesQuery {
      maybe_before: None,
      maybe_after: None,
      maybe_limit: Some(self.settings.history_page_size),
    };
    let page = self.api.list_messages(conversation, &query).await?;
    // A page that reaches back to the cursor leaves no hole: it was the rest.
    if let Some(oldest) = page.messages.iter().map(|message| message.id).min()
      && oldest > cursor
    {
      self.note_backlog(conversation, cursor, oldest)?;
    }
    let count = page.messages.len();
    let maybe_newest = page.messages.iter().map(|message| message.id).max();
    self.receive_page(page.messages).await?;
    // What lies before the page is the backlog, noted above.
    self.note_read_through(conversation, maybe_newest)?;
    Ok(count)
  }

  /// Where a catch-up of `conversation` goes on: after the newest message stored or the newest one
  /// an in-order read reached, whichever is newer. The stored edge leaves out placeholders (their
  /// IDs are the server's unverified word, issue #888), so in a conversation whose newest messages
  /// wait for keys it stood before all of them, and every catch-up fetched and tried them again,
  /// page after page, and noted them as a backlog once more.
  pub(crate) fn catch_up_cursor(&self, conversation: ConversationId) -> Result<Option<MessageId>, CoreError> {
    let maybe_edge = self.store.edge_server_id(conversation, MessageEdge::Newest)?;
    let maybe_read: Option<MessageId> =
      records::get_json(&self.store, Table::SyncState, &read_through_key(conversation))?;
    Ok(maybe_edge.max(maybe_read))
  }

  /// A page asked for everything after the catch-up cursor (or the newest page) was stored, up to
  /// `maybe_newest`: no message up to it was left out but by the server, which could withhold it
  /// anyway. Only moves forward.
  fn note_read_through(
    &self,
    conversation: ConversationId,
    maybe_newest: Option<MessageId>,
  ) -> Result<(), CoreError> {
    let Some(newest) = maybe_newest else {
      return Ok(());
    };
    let key = read_through_key(conversation);
    let maybe_read: Option<MessageId> = records::get_json(&self.store, Table::SyncState, &key)?;
    if maybe_read.is_some_and(|read| read >= newest) {
      return Ok(());
    }
    records::put_json(&self.store, Table::SyncState, &key, &newest)
  }

  /// A conversation that is gone takes its cursor with it: the history it shows if it comes back
  /// may differ.
  pub(super) fn forget_read_through(&self, conversation: ConversationId) -> Result<(), CoreError> {
    self
      .store
      .delete(Table::SyncState, &read_through_key(conversation))?;
    Ok(())
  }

  /// Takes the controls of `conversation` from `from` on again, in their order, whose outcome
  /// depends on it: pins, bookmarks and channel role entries (issue #1423). A backlog read after
  /// the newest page applied its older ones after the newer ones, as does a page read before or
  /// between what is held ([`Self::settle_ordered_controls`]); the rest goes by its own order
  /// (an edit by its ID, a deletion stays, a source change or a notetaker request by its time,
  /// canvas updates merge). A pin of a message not held stays waiting for it as before, where it
  /// is applied in its order (`apply_early_controls`).
  pub(super) fn replay_controls_from(
    &self,
    conversation: ConversationId,
    from: MessageId,
  ) -> Result<(), CoreError> {
    // Only the controls from `from` on: a read of the whole conversation here took minutes on a
    // phone for a long history, on the engine's thread and with the store's writer waiting (#2440).
    let mut controls: Vec<(MessageId, UserId, MessageContent)> = self
      .store
      .controls_from(conversation, from)?
      .into_iter()
      .filter(|message| {
        matches!(
          message.content,
          MessageContent::Pin { .. }
            | MessageContent::Bookmarks { .. }
            | MessageContent::ChannelRolesEntry { .. }
        )
      })
      .filter_map(|message| Some((message.maybe_server_id?, message.sender_user_id, message.content)))
      .collect();
    controls.sort_by_key(|(id, _, _)| *id);
    for (id, sender, content) in controls {
      let at_ms = id.snowflake().unix_millis();
      match &content {
        MessageContent::ChannelRolesEntry {
          version,
          payload,
          signature,
        } => {
          let entry = teamcraft_proto::ChannelRoleLogEntryResponse {
            version: *version,
            payload: payload.clone(),
            signature: signature.clone(),
            maybe_signer_device_id: None,
            created_at: teamcraft_proto::UnixMillis(at_ms),
          };
          self.take_channel_roles_entry(conversation, &entry)?;
        },
        MessageContent::Pin { target, .. } => {
          let is_held = self
            .store
            .message(conversation, *target)?
            .is_some_and(|stored| stored.maybe_unreadable.is_none());
          if is_held {
            apply_control_with(&self.store, conversation, sender, &content, at_ms, Some(id))?;
          }
        },
        _ => apply_control_with(&self.store, conversation, sender, &content, at_ms, Some(id))?,
      }
    }
    Ok(())
  }

  /// Loads the history of an import that just finished, which came without message events: the
  /// conversation's first page if this device hasn't read it yet, else a page of the import.
  pub(super) async fn load_finished_import(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
    if self.unloaded_import(conversation)?.is_some() {
      self.catch_up_messages(conversation).await?;
    }
    Ok(())
  }

  /// History imported into a conversation this device already held (e2ee.md §4.10) lies before
  /// everything it has. Once per finished import a page of it is loaded at once, so it shows
  /// right away; the rest follows in the background ([`Self::page_imported_history`]).
  async fn load_imported_history(&mut self, conversation: ConversationId) -> Result<usize, CoreError> {
    let Some(through) = self.unloaded_import(conversation)? else {
      return Ok(0);
    };
    self.is_imported_history_paged = false;
    let is_held = self
      .store
      .edge_server_id(conversation, MessageEdge::Oldest)?
      .is_some_and(|oldest| oldest <= through);
    let loaded = if is_held {
      0
    } else {
      self.load_older_messages(conversation).await?
    };
    records::put_json(
      &self.store,
      Table::SyncState,
      &imported_key(conversation),
      &through,
    )?;
    self.reopen_older_history(conversation)?;
    Ok(loaded)
  }

  /// Where a finished import of `conversation` ends, if this device hasn't loaded it yet. The
  /// import doesn't move the conversation's newest message, so a sync that compares heads reads
  /// the conversation again for this alone.
  pub(super) fn unloaded_import(&self, conversation: ConversationId) -> Result<Option<MessageId>, CoreError> {
    let Some(through) = records::get_json::<teamcraft_proto::ConversationResponse>(
      &self.store,
      Table::Conversations,
      &conversation.to_string(),
    )?
    .and_then(|response| response.maybe_imported_through) else {
      return Ok(None);
    };
    let loaded = records::get_json::<MessageId>(&self.store, Table::SyncState, &imported_key(conversation))?;
    Ok((loaded != Some(through)).then_some(through))
  }

  /// Whether the first page of history was loaded (the first catch-up of a conversation).
  pub(crate) fn is_history_loaded(&self, conversation: ConversationId) -> Result<bool, CoreError> {
    Ok(records::get_json::<bool>(&self.store, Table::SyncState, &history_key(conversation))?.is_some())
  }

  /// [`Self::receive_message`] for a page of messages, as one group of writes: a message is
  /// several writes (the message, its effects, the parked copy's removal), and on SQLCipher each
  /// write on its own is a commit with its syncs; a catch-up after a long absence read pages of
  /// them one commit at a time (issue #972). Receiving is idempotent, so a crash that drops the
  /// group only means the page is read again.
  pub(super) async fn receive_page(&mut self, messages: Vec<MessageResponse>) -> Result<(), CoreError> {
    self.receive_in_groups(messages, |_| Ok(())).await
  }

  /// Receives `messages` in groups of writes, then runs `finish` in the last one. A group ends
  /// early, after the message at hand, when another thread waits for the store (the UI's reads
  /// while a catch-up decrypts a page, issue #1466) or the client's turn at a thread it shares with
  /// the UI is over, which it then hands back (issue #1575). Receiving is idempotent, so a crash
  /// between two groups only means the page is read again, and `finish` (a cursor, the order of
  /// controls) runs with the last of them.
  pub(super) async fn receive_in_groups(
    &mut self,
    messages: Vec<MessageResponse>,
    finish: impl FnOnce(&mut Self) -> Result<(), CoreError>,
  ) -> Result<(), CoreError> {
    let _step = crate::timing::step("mls_decrypt_batch");
    let mut messages = messages.into_iter().peekable();
    let mut maybe_finish = Some(finish);
    while !self.receive_group(&mut messages, &mut maybe_finish)? {
      self.hand_back_thread().await;
    }
    Ok(())
  }

  /// [`Self::receive_page`] where no thread can be handed back: groups still end for a waiting read.
  fn receive_page_now(&mut self, messages: Vec<MessageResponse>) -> Result<(), CoreError> {
    let _step = crate::timing::step("mls_decrypt_batch");
    let mut messages = messages.into_iter().peekable();
    let mut maybe_finish = Some(|_: &mut Self| Ok(()));
    while !self.receive_group(&mut messages, &mut maybe_finish)? {}
    Ok(())
  }

  /// One group of [`Self::receive_in_groups`]; `true` once every message and `finish` are through.
  fn receive_group<F: FnOnce(&mut Self) -> Result<(), CoreError>>(
    &mut self,
    messages: &mut std::iter::Peekable<std::vec::IntoIter<MessageResponse>>,
    maybe_finish: &mut Option<F>,
  ) -> Result<bool, CoreError> {
    self.atomically(|client| {
      let began_ms = client.now_ms();
      while let Some(message) = messages.next() {
        client.receive_message(message)?;
        if messages.peek().is_some() && client.is_group_turn_over(began_ms) {
          return Ok(false);
        }
      }
      if let Some(finish) = maybe_finish.take() {
        finish(client)?;
      }
      Ok(true)
    })
  }

  /// Whether a group of received messages begun at `began_ms` ends after the message at hand: for a
  /// read waiting at the store, once the group had a turn long enough for the page to make progress
  /// and short enough for the read not to notice; or when the client's turn at the UI's thread is up.
  pub(super) fn is_group_turn_over(&self, began_ms: i64) -> bool {
    let has_had_its_turn = self.now_ms().saturating_sub(began_ms) >= GROUP_TURN_MS;
    (has_had_its_turn && self.store.is_awaited()) || self.is_thread_turn_over()
  }

  /// [`Self::receive_page`] for a page of `conversation` read out of order: before the messages
  /// this device holds or between them (older history, a jump to a date and its holes). Its pins
  /// and bookmarks were applied after newer ones, so those are taken again in their order
  /// ([`Self::settle_ordered_controls`], issue #1438).
  pub(super) async fn receive_earlier_page(
    &mut self,
    conversation: ConversationId,
    messages: Vec<MessageResponse>,
  ) -> Result<(), CoreError> {
    let received = received_ids(conversation, &messages);
    self
      .receive_in_groups(messages, |client| {
        client.settle_ordered_controls(conversation, &received)
      })
      .await
  }

  /// After `received` (a page read out of order) was stored: when a pin or bookmarks message is
  /// among them, takes the controls from the oldest of those on again in their order
  /// ([`Self::replay_controls_from`]), so an older one doesn't overwrite a newer one that was read
  /// first. `apply_control_with` keeps the newest of each by its ID now (`NewestControl`, issue
  /// #1448); this still puts right what was taken before that record existed. Edits go by their ID
  /// already, and a page without either costs no more than a lookup per message.
  pub(super) fn settle_ordered_controls(
    &self,
    conversation: ConversationId,
    received: &[(ClientMessageId, MessageId)],
  ) -> Result<(), CoreError> {
    let mut maybe_from: Option<MessageId> = None;
    for (client_message_id, id) in received {
      let is_ordered = self
        .store
        .message(conversation, *client_message_id)?
        .is_some_and(|stored| {
          stored.maybe_unreadable.is_none()
            && matches!(
              stored.content,
              MessageContent::Pin { .. } | MessageContent::Bookmarks { .. }
            )
        });
      if is_ordered {
        maybe_from = Some(maybe_from.map_or(*id, |from| from.min(*id)));
      }
    }
    match maybe_from {
      Some(from) => self.replay_controls_from(conversation, from),
      None => Ok(()),
    }
  }

  /// Decrypts and stores a message from the server. Messages whose content key hasn't arrived yet
  /// are parked and retried when keys arrive.
  pub(crate) fn receive_message(&mut self, message: MessageResponse) -> Result<(), CoreError> {
    let conversation = message.conversation_id;
    let maybe_existing = self.store.message(conversation, message.client_message_id)?;
    if let Some(existing) = &maybe_existing
      && existing.maybe_unreadable.is_none()
      && (existing.maybe_server_id.is_some() || existing.is_local_line())
    {
      // Already known (own message echoed back, or a duplicate delivery), or the ID of a line this
      // device derived, which no message replaces (issues #811, #818).
      return Ok(());
    }
    if self.sent_after_leaving(&message)? {
      // Signed by a device that had left the conversation when this was sent (security review A10).
      tracing::warn!(conversation_id = %conversation, message_id = %message.id, "dropped a message from a removed device");
      return Ok(());
    }
    match self.decrypt(&message) {
      Ok(mut content) => {
        if let MessageContent::Text { meta, .. } = &mut content {
          if let Some(head) = meta.maybe_workspace_head.take() {
            self.note_workspace_head(&head)?;
          }
          if let Some(head) = meta.maybe_channel_roles_head.take() {
            self.note_channel_roles_head(
              conversation,
              &head,
              message.sender_user_id,
              message.id.snowflake().unix_millis(),
            )?;
          }
          crate::integration_sources::take_message_source(
            &self.store,
            conversation,
            message.sender_user_id,
            meta,
          )?;
        }
        if let MessageContent::ChannelRolesEntry {
          version,
          payload,
          signature,
        } = &content
        {
          // The message's server time stands in for the append's (e2ee.md §4.6.3, part 1).
          let entry = teamcraft_proto::ChannelRoleLogEntryResponse {
            version: *version,
            payload: payload.clone(),
            signature: signature.clone(),
            maybe_signer_device_id: None,
            created_at: teamcraft_proto::UnixMillis(message.id.snowflake().unix_millis()),
          };
          self.take_channel_roles_entry(conversation, &entry)?;
        }
        let stored = StoredMessage {
          conversation_id: conversation,
          client_message_id: message.client_message_id,
          maybe_server_id: Some(message.id),
          sender_user_id: message.sender_user_id,
          maybe_thread_id: message.maybe_thread_id,
          sent_at_ms: message.id.snowflake().unix_millis(),
          content: content.clone(),
          is_edited: false,
          edits: Vec::new(),
          maybe_edit_id: None,
          is_pinned: false,
          maybe_verified_commit: None,
          maybe_server_change: None,
          maybe_unreadable: None,
        };
        if super::server_changes::is_announcement(&stored) {
          // An announcement of a change the server reports and the name it puts on a line reach
          // the disk together: after a crash in between, the message would be known and the line
          // would never get the name (issue #818).
          crate::store::write_group(&self.store, || -> Result<(), CoreError> {
            self.store.upsert_message(&stored)?;
            super::server_changes::note_announcement(
              &self.store,
              &stored,
              self.settings.change_announcement_window,
            )
          })?;
        } else if announces_segment(&stored) {
          // The segment's record goes with its announcement, so a prefetch never has to look
          // through the messages for it (issue #1636).
          crate::store::write_group(&self.store, || -> Result<(), CoreError> {
            self.store.upsert_message(&stored)?;
            note_segment_announcement(&self.store, &stored)
          })?;
        } else {
          self.store.upsert_message(&stored)?;
        }
        apply_control_with(
          &self.store,
          conversation,
          message.sender_user_id,
          &content,
          message.id.snowflake().unix_millis(),
          Some(message.id),
        )?;
        apply_early_controls(&self.store, conversation, message.client_message_id)?;
        crate::unseen_reactions::note_received(&self.store, self.account.user_id, &stored)?;
        self
          .store
          .delete(Table::Undecrypted, &undecrypted_key(&message))?;
        Ok(())
      },
      Err(CoreError::Message(MessageError::UnknownKey(_)))
      | Err(CoreError::NoContentKey(_))
      | Err(CoreError::UnknownSender { .. }) => {
        let now = self.now_ms();
        self.park(
          &message,
          maybe_existing.as_ref(),
          Unreadable::Waiting { since_ms: now },
        )
      },
      // From a newer version: kept and tried again (after an update it opens), never a failure.
      Err(CoreError::Message(MessageError::UnsupportedVersion(version))) => {
        tracing::info!(conversation_id = %conversation, message_id = %message.id, version, "message of a newer version kept");
        self.park(&message, maybe_existing.as_ref(), Unreadable::NotAvailable)
      },
      Err(error @ CoreError::Store(_)) => Err(error),
      Err(
        error @ CoreError::Message(
          MessageError::DecryptionFailed | MessageError::SignerMismatch | MessageError::InvalidSignature,
        ),
      ) if is_signed(&message) => {
        // Tampered or wrongly attributed ciphertext under a key this device has: its content is
        // never shown (e2ee.md §4.4), only a placeholder saying it failed, and it isn't tried again.
        tracing::warn!(conversation_id = %conversation, message_id = %message.id, %error, "message failed to decrypt");
        self.note_failed(&message, maybe_existing.as_ref())
      },
      Err(error) => {
        // Malformed, unsigned (refused by the settings) or of another conversation: dropped as
        // before, with no row that would claim more than the server's word.
        tracing::warn!(conversation_id = %conversation, message_id = %message.id, %error, "dropped undecryptable message");
        Ok(())
      },
    }
  }

  /// Keeps a message whose content key (or sender key) hasn't arrived for a retry, with a
  /// placeholder at its place in the conversation (issue #888).
  fn park(
    &mut self,
    message: &MessageResponse,
    maybe_existing: Option<&StoredMessage>,
    state: Unreadable,
  ) -> Result<(), CoreError> {
    let key = undecrypted_key(message);
    let is_parked = self.store.get(Table::Undecrypted, &key)?.is_some();
    // A retry of a message parked already (new keys arrived, but not its own) writes nothing:
    // every epoch change retries all parked messages of the conversation (issue #1000). One
    // parked by a version without placeholders gets its placeholder now.
    if is_parked && maybe_existing.is_some() {
      return Ok(());
    }
    crate::store::write_group(&self.store, || -> Result<(), CoreError> {
      if !is_parked {
        records::put_json(&self.store, Table::Undecrypted, &key, message)?;
      }
      if maybe_existing.is_none() {
        self.store.upsert_message(&placeholder(message, state))?;
        if let Unreadable::Waiting { since_ms } = state {
          super::missing_keys::note_waiting(&self.store, message.conversation_id, since_ms)?;
        }
      }
      Ok(())
    })
  }

  /// Marks a message that can't be decrypted with the key it names: a placeholder that says so
  /// takes its place (or that of a placeholder waiting for its key), and it is no longer retried.
  fn note_failed(
    &mut self,
    message: &MessageResponse,
    maybe_existing: Option<&StoredMessage>,
  ) -> Result<(), CoreError> {
    // Only the message the row and the parked copy stand for: a server re-delivering garbage under
    // a waiting message's client ID must not discard the real ciphertext or mark it failed.
    let key = undecrypted_key(message);
    let maybe_parked: Option<MessageResponse> = records::get_json(&self.store, Table::Undecrypted, &key)?;
    let is_same_parked = maybe_parked.as_ref().is_none_or(|parked| parked.id == message.id);
    let is_same_row = match maybe_existing {
      None => true,
      Some(existing) => existing.maybe_unreadable.is_some() && existing.maybe_server_id == Some(message.id),
    };
    if !is_same_parked || !is_same_row {
      tracing::warn!(conversation_id = %message.conversation_id, message_id = %message.id, "dropped a failing message that reuses another's client ID");
      return Ok(());
    }
    // A bound on rows the server can make by sending garbage (configurable).
    if maybe_existing.is_none()
      && !super::missing_keys::take_failed_slot(
        &self.store,
        message.conversation_id,
        self.settings.max_failed_placeholders,
      )?
    {
      tracing::warn!(conversation_id = %message.conversation_id, message_id = %message.id, "too many failed messages; dropped without a placeholder");
      return Ok(());
    }
    crate::store::write_group(&self.store, || -> Result<(), CoreError> {
      self
        .store
        .upsert_message(&placeholder(message, Unreadable::Failed))?;
      if maybe_parked.is_some() {
        self.store.delete(Table::Undecrypted, &key)?;
      }
      Ok(())
    })
  }

  /// Applies an edit or delete to its target. Only the target's author may change it; others' edits
  /// and deletes are ignored (moderator deletion is a server-side feature, PLAN.md).
  /// Tries the parked messages of a conversation again (after new content keys arrived).
  pub(crate) fn retry_undecrypted(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
    let parked: Vec<(String, MessageResponse)> =
      records::list_json_with_prefix(&self.store, Table::Undecrypted, &format!("{conversation}/"))?;
    if parked.is_empty() {
      return Ok(());
    }
    self.receive_page_now(
      parked
        .into_iter()
        .map(|(_, message)| message)
        .filter(|message| message.conversation_id == conversation)
        .collect(),
    )?;
    self.refresh_key_wait(conversation)
  }

  /// Messages this device received but can't read yet.
  pub fn undecrypted_count(&self) -> Result<usize, CoreError> {
    Ok(self.store.list(Table::Undecrypted)?.len())
  }

  pub(crate) fn enqueue(
    &mut self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    content: MessageContent,
  ) -> Result<ClientMessageId, CoreError> {
    let draft = records::Draft {
      conversation_id: conversation,
      maybe_thread_id: maybe_thread,
      content,
    };
    records::enqueue_message(&self.store, self.account.user_id, self.now_ms(), draft)
  }

  /// `mentions` without people who left since the message was written (a group mention names
  /// many, and a queued message waits): the server refuses a message naming a non-member. Only the
  /// list for the server changes, not what the message says. Unknown members leave it as it is.
  fn mentions_still_here(&self, conversation: ConversationId, mentions: &[UserId]) -> Vec<UserId> {
    let members: Option<ListConversationMembersResponse> =
      records::get_json(&self.store, Table::Members, &conversation.to_string()).unwrap_or_default();
    match members {
      Some(list) => mentions
        .iter()
        .copied()
        .filter(|user| list.members.iter().any(|member| member.user.id == *user))
        .collect(),
      None => mentions.to_vec(),
    }
  }

  /// `Ok(false)`: not sendable yet (no content key).
  async fn send_entry(&mut self, entry: &OutboxEntry) -> Result<bool, CoreError> {
    let _step = crate::timing::step("send_entry");
    let key = records::outbox_key(entry.conversation_id, entry.client_message_id);
    let Some(mut stored) = self
      .store
      .message(entry.conversation_id, entry.client_message_id)?
    else {
      self.store.delete(Table::Outbox, &key)?;
      return Ok(true);
    };
    let ring_missing_current = self
      .account
      .key_bag
      .ring(convert::conversation(entry.conversation_id))
      .is_none_or(|ring| ring.current().is_none());
    if ring_missing_current {
      return Ok(false);
    }
    let encrypted = self.seal_message(entry.conversation_id, entry.client_message_id, &stored.content)?;
    let request = SendMessageRequest {
      client_message_id: entry.client_message_id,
      device_id: self.account.device_id,
      content_key_id: Base64Bytes::new(encrypted.content_key_id().as_bytes().to_vec()),
      ciphertext: Base64Bytes::new(encrypted.to_bytes()?),
      maybe_thread_id: entry.maybe_thread_id,
      mentioned_user_ids: match &stored.content {
        MessageContent::Text { mentions, .. } => self.mentions_still_here(entry.conversation_id, mentions),
        // A page edit notifies whom it mentioned (issue #2361); a snapshot repeats the whole page
        // and notifies nobody.
        MessageContent::Canvas {
          mentions,
          is_snapshot: false,
          ..
        } => self.mentions_still_here(entry.conversation_id, mentions),
        _ => Vec::new(),
      },
      // The one piece of metadata the server sees: it routes urgent pushes past do-not-disturb.
      is_urgent: matches!(&stored.content, MessageContent::Text { meta, .. } if meta.priority == Priority::Urgent),
      // Members who let `@channel` notify them in this conversation get a push (notifications.md,
      // "Per-conversation filters").
      is_channel_mention: matches!(&stored.content, MessageContent::Text { body, .. } if addresses_everyone(body)),
      // A withdrawal of an own message names it, so the server removes its ciphertext, or keeps it
      // marked deleted while a legal hold lasts (data-export.md §4.2). Queued offline like any entry.
      maybe_deletes: match &stored.content {
        MessageContent::Delete { target } => Some(*target),
        _ => None,
      },
    };
    let response = self.api.send_message(entry.conversation_id, &request).await?;
    stored.maybe_server_id = Some(response.id);
    stored.sent_at_ms = response.id.snowflake().unix_millis();
    crate::store::write_group(&self.store, || -> Result<(), CoreError> {
      self.store.upsert_message(&stored)?;
      self.store.delete(Table::Outbox, &key)?;
      // An own edit showed at once; with its server ID it now competes with other devices' edits
      // like theirs do (issue #160).
      // Source changes too, or other admins' later changes would never win over them here.
      if matches!(stored.content, MessageContent::Edit { .. }) {
        apply_control_with(
          &self.store,
          entry.conversation_id,
          self.account.user_id,
          &stored.content,
          stored.sent_at_ms,
          Some(response.id),
        )?;
      }
      // An own page edit counts from the server's time from now on, as on every other device.
      if let MessageContent::Canvas {
        update, maybe_page, ..
      } = &stored.content
      {
        let page = crate::canvas::PageKey::new(entry.conversation_id, maybe_page.as_ref());
        crate::canvas::settle_time(&self.store, &page, update, stored.sent_at_ms)?;
      }
      // Pins and bookmarks the same way, unless a later own one waits (issue #1448).
      settle_sent_control(
        &self.store,
        entry.conversation_id,
        entry.client_message_id,
        self.account.user_id,
        &stored.content,
        response.id,
      )?;
      if let MessageContent::IntegrationSource { change } = &stored.content {
        crate::integration_sources::settle_source_change(
          &self.store,
          entry.conversation_id,
          self.account.user_id,
          change,
          stored.sent_at_ms,
          Some(response.id),
        )?;
      }
      Ok(())
    })?;
    Ok(true)
  }

  /// Encrypts and signs a message under the conversation's current key, carrying this device's heads
  /// of the workspace log and the channel's roles.
  pub(super) fn seal_message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
    content: &MessageContent,
  ) -> Result<EncryptedMessage, CoreError> {
    let _step = crate::timing::step("seal_message");
    let ring = self
      .account
      .key_bag
      .ring(convert::conversation(conversation))
      .ok_or(CoreError::NoContentKey(conversation))?;
    let mut content = content.clone();
    if let MessageContent::Text { meta, .. } = &mut content {
      meta.maybe_workspace_head = Some(Box::new(self.workspace()?.head()));
      meta.maybe_channel_roles_head = self.channel_roles_head(conversation)?.map(Box::new);
    }
    let plaintext =
      Zeroizing::new(serde_json::to_vec(&content).map_err(|error| CoreError::Corrupt(error.to_string()))?);
    let context = self.message_context(conversation, client_message_id);
    Ok(encrypt_message(
      ring,
      &context,
      &plaintext,
      &self.account.device,
      &mut OsRng,
    )?)
  }

  pub(super) fn decrypt(&self, message: &MessageResponse) -> Result<MessageContent, CoreError> {
    let maybe_sender_key = if message.sender_device_id == self.account.device_id {
      Some(self.account.device.public_keys().signing_key)
    } else {
      records::device_signing_key(&self.store, message.sender_user_id, message.sender_device_id)?
    };
    decrypt_content(
      &self.account.key_bag,
      message,
      maybe_sender_key.as_ref(),
      self.settings.accept_unsigned_messages,
    )
  }

  /// Whether the message's device was out of the conversation at the message's time (it had
  /// left and, if it came back, not yet).
  fn sent_after_leaving(&self, message: &MessageResponse) -> Result<bool, CoreError> {
    let key = format!(
      "{}/{}/{}",
      message.conversation_id, message.sender_user_id, message.sender_device_id
    );
    Ok(
      records::removed_sender(&self.store, &key)?
        .is_some_and(|absence| absence.covers(message.id.snowflake().unix_millis(), REMOVED_SENDER_GRACE_MS)),
    )
  }

  pub(super) fn message_context(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> MessageContext {
    MessageContext {
      conversation_id: convert::conversation(conversation),
      sender_user_id: convert::user(self.account.user_id),
      sender_device_id: convert::device(self.account.device_id),
      client_message_id: convert::client_message(client_message_id),
    }
  }
}

/// Whether the message's ciphertext carries a sender signature. An unsigned one refused by the
/// settings is no tampering.
fn is_signed(message: &MessageResponse) -> bool {
  EncryptedMessage::from_bytes(message.ciphertext.as_slice()).is_ok_and(|encrypted| encrypted.is_signed())
}

/// The row that stands for a message this device can't read: only what the server's envelope
/// says (sender, time and thread), never content (issue #888).
fn placeholder(message: &MessageResponse, unreadable: Unreadable) -> StoredMessage {
  StoredMessage {
    conversation_id: message.conversation_id,
    client_message_id: message.client_message_id,
    maybe_server_id: Some(message.id),
    sender_user_id: message.sender_user_id,
    maybe_thread_id: message.maybe_thread_id,
    sent_at_ms: message.id.snowflake().unix_millis(),
    content: MessageContent::Unknown,
    is_edited: false,
    edits: Vec::new(),
    maybe_edit_id: None,
    is_pinned: false,
    maybe_verified_commit: None,
    maybe_server_change: None,
    maybe_unreadable: Some(unreadable),
  }
}

pub(super) fn undecrypted_key(message: &MessageResponse) -> String {
  format!(
    "{}/{}",
    message.conversation_id,
    message.client_message_id.to_hex()
  )
}

/// The IDs of the messages of `conversation` in a page, for
/// [`Client::settle_ordered_controls`] once it is stored.
pub(super) fn received_ids(
  conversation: ConversationId,
  messages: &[MessageResponse],
) -> Vec<(ClientMessageId, MessageId)> {
  messages
    .iter()
    .filter(|message| message.conversation_id == conversation)
    .map(|message| (message.client_message_id, message.id))
    .collect()
}

/// Decrypts a message with the content keys in `key_bag`, checking the sender device's signature
/// with `maybe_sender_key` (its verified signing key; without one a signed message waits). Unsigned
/// messages from before signatures are opened only with `accept_unsigned`. Unknown content kinds
/// (from newer clients) become [`MessageContent::Unknown`].
pub(crate) fn decrypt_content(
  key_bag: &KeyBag,
  message: &MessageResponse,
  maybe_sender_key: Option<&teamcraft_crypto::identity::DeviceSigningPublicKey>,
  accept_unsigned: bool,
) -> Result<MessageContent, CoreError> {
  let plaintext = decrypt_plaintext(key_bag, message, maybe_sender_key, accept_unsigned)?;
  Ok(serde_json::from_slice(plaintext.expose_secret()).unwrap_or(MessageContent::Unknown))
}

/// [`decrypt_content`] before the content is read: the plaintext, decrypted and its signature
/// checked the same way, for a reader of only part of it (a notification, [`crate::push_preview`]).
pub(crate) fn decrypt_plaintext(
  key_bag: &KeyBag,
  message: &MessageResponse,
  maybe_sender_key: Option<&teamcraft_crypto::identity::DeviceSigningPublicKey>,
  accept_unsigned: bool,
) -> Result<teamcraft_crypto::secret::SecretBytes, CoreError> {
  let ring = key_bag
    .ring(convert::conversation(message.conversation_id))
    .ok_or(CoreError::NoContentKey(message.conversation_id))?;
  let encrypted = EncryptedMessage::from_bytes(message.ciphertext.as_slice())?;
  let context = MessageContext {
    conversation_id: convert::conversation(message.conversation_id),
    sender_user_id: convert::user(message.sender_user_id),
    sender_device_id: convert::device(message.sender_device_id),
    client_message_id: convert::client_message(message.client_message_id),
  };
  if encrypted.is_signed() {
    let sender_key = maybe_sender_key.ok_or(CoreError::UnknownSender {
      user: message.sender_user_id,
      device: message.sender_device_id,
    })?;
    Ok(decrypt_message(ring, &context, &encrypted, sender_key)?)
  } else if accept_unsigned {
    Ok(decrypt_unsigned_message(ring, &context, &encrypted)?)
  } else {
    Err(CoreError::Message(MessageError::InvalidSignature))
  }
}

/// Applies a message that acts on another one: an edit (keeping the earlier text as history), a
/// delete or a pin. Edits and deletes count only from the original sender; pins from any member
/// (the server checks who may pin). For an own change not sent yet; received ones go through
/// [`apply_control_with`] with their server ID.
pub(crate) fn apply_control(
  store: &impl LocalStore,
  conversation: ConversationId,
  sender: UserId,
  content: &MessageContent,
  at_ms: i64,
) -> Result<(), CoreError> {
  apply_control_with(store, conversation, sender, content, at_ms, None)
}

/// [`apply_control`] for a control the server numbered (`maybe_server_id`). Edits converge on
/// every device (issue #160): the one with the highest server ID wins, whatever order they arrive
/// in; an own edit without an ID yet shows at once and is settled once it was sent. Pins and
/// bookmarks the same way (issue #1448), by the newest one taken ([`NewestControl`]): one read out
/// of order or decrypted late (parked for its key, #888) doesn't undo a newer one.
fn apply_control_with(
  store: &impl LocalStore,
  conversation: ConversationId,
  sender: UserId,
  content: &MessageContent,
  at_ms: i64,
  maybe_server_id: Option<MessageId>,
) -> Result<(), CoreError> {
  if let MessageContent::Bookmarks { items } = content {
    let newest = NewestControl::Bookmarks;
    if !newest.is_newer(store, conversation, maybe_server_id)? {
      return Ok(());
    }
    records::put_json(store, Table::Account, &bookmarks_key(conversation), items)?;
    return newest.note(store, conversation, maybe_server_id);
  }
  if let MessageContent::Canvas {
    update,
    is_snapshot,
    maybe_page,
    mentions,
  } = content
  {
    // Decrypted in the conversation's group, so `sender` is a member of it; the server let it post.
    // A page ID another client made up beyond the rules is dropped, never used as a store key.
    if maybe_page.as_ref().is_some_and(|page| !page.is_valid()) {
      tracing::warn!(%conversation, "a page edit naming an invalid page was dropped");
      return Ok(());
    }
    let page = crate::canvas::PageKey::new(conversation, maybe_page.as_ref());
    crate::canvas::take_update(store, &page, update, *is_snapshot, sender, at_ms)?;
    // A mention notifies once the server numbered the edit, never from a snapshot (issue #2361).
    if let (Some(message), false, false) = (maybe_server_id, *is_snapshot, mentions.is_empty()) {
      crate::canvas::note_mention(store, &page, sender, mentions, message, at_ms)?;
    }
    return Ok(());
  }
  if let MessageContent::IntegrationSource { change } = content {
    // Decrypted in the conversation's group, so `sender` is a member of it; who may do what is
    // decided when the sources are used (integration_sources.rs).
    return crate::integration_sources::apply_source_change(
      store,
      conversation,
      sender,
      change,
      at_ms,
      maybe_server_id,
    );
  }
  if let MessageContent::Notetaker { request } = content {
    // Decrypted in the conversation's group, so `sender` is a member of it; whether the request
    // counts is decided from the verified policy and roster (notetaker.rs).
    let record = crate::notetaker::NotetakerRequestRecord {
      by: sender,
      request: request.clone(),
      at_ms,
      maybe_server_id,
    };
    return crate::notetaker::apply_request(store, conversation, record);
  }
  if let MessageContent::Event {
    event: crate::store::ConversationEvent::CallMoved {
      meeting,
      added,
      maybe_call,
    },
  } = content
  {
    // Decrypted in the conversation's group, so `sender` is a member of it. Somebody else's move
    // (or the user's on another device) waits for the user's tap.
    let record = super::calls::CallMoveRecord {
      by: sender,
      added: added.clone(),
      maybe_call: *maybe_call,
      is_requested_here: false,
    };
    return super::calls::note_call_move(store, conversation, *meeting, &record);
  }
  let target = match content {
    MessageContent::Edit { target, .. }
    | MessageContent::Delete { target }
    | MessageContent::Pin { target, .. } => *target,
    _ => return Ok(()),
  };
  // A placeholder (issue #888) is no target yet: the control waits like one for a target not here,
  // and applies when the target is decrypted (`apply_early_controls`). Applied to the placeholder,
  // decrypting would overwrite it, bringing deleted text back and losing the edit or pin.
  let Some(mut stored) = store
    .message(conversation, target)?
    .filter(|stored| stored.maybe_unreadable.is_none())
  else {
    // History loads newest first, so edits, deletions and pins arrive before their target there.
    return keep_early_control(
      store,
      conversation,
      target,
      sender,
      content,
      at_ms,
      maybe_server_id,
    );
  };
  // A deleted message stays deleted; a line this device derived (from a commit, issue #811, or
  // from the server's record, issue #818) is no message anybody sent, so nobody's edit, delete or
  // pin changes it.
  if matches!(stored.content, MessageContent::Deleted) || stored.is_local_line() {
    return Ok(());
  }
  let is_own = stored.sender_user_id == sender;
  match content {
    MessageContent::Edit {
      body, custom_emoji, ..
    } if is_own => {
      if let Some(edit_id) = maybe_server_id {
        if stored.maybe_edit_id.is_some_and(|applied| applied >= edit_id) {
          // A later edit is already applied: this one lost.
          return Ok(());
        }
        stored.maybe_edit_id = Some(edit_id);
      }
      let MessageContent::Text { body: old, meta, .. } = &mut stored.content else {
        return Ok(());
      };
      if !custom_emoji.is_empty() {
        let mut named = meta.custom_emoji.to_vec();
        for reference in custom_emoji {
          if named.len() < teamcraft_proto::MAX_CUSTOM_EMOJI_PER_MESSAGE && !named.contains(reference) {
            named.push(reference.clone());
          }
        }
        meta.custom_emoji = named.into_boxed_slice();
      }
      if old != body {
        let previous = std::mem::replace(old, body.clone());
        stored.edits.push(EditRecord {
          body: previous,
          replaced_at_ms: at_ms,
        });
        stored.is_edited = true;
      } else if maybe_server_id.is_none() {
        return Ok(());
      }
    },
    MessageContent::Delete { .. } if is_own => {
      stored.content = MessageContent::Deleted;
      stored.edits.clear();
    },
    MessageContent::Pin { is_pinned, .. } => {
      let newest = NewestControl::Pin(target);
      if !newest.is_newer(store, conversation, maybe_server_id)? {
        return Ok(());
      }
      stored.is_pinned = *is_pinned;
      store.upsert_message(&stored)?;
      return newest.note(store, conversation, maybe_server_id);
    },
    _ => return Ok(()),
  }
  store.upsert_message(&stored)?;
  Ok(())
}

/// What a pin or bookmarks control competes with: the newest control of the same kind this device
/// took, by server ID, kept in [`Table::SyncState`] (issue #1448). An older one, read out of order
/// or decrypted late, loses; the edits' rule (`maybe_edit_id`), without a field on the message.
///
/// One not numbered yet (an own change waiting to be sent) always shows and leaves the record as it
/// is; once sent it counts like any other ([`settle_sent_control`]). Controls taken before this
/// record existed left none: the first one taken after counts as the newest, as before, and pages
/// read out of order still take their controls again in order (`replay_controls_from`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NewestControl {
  /// The bookmarks bar of the conversation.
  Bookmarks,
  /// Whether this message is pinned.
  Pin(ClientMessageId),
}

impl NewestControl {
  /// The record this control competes with, if it is one.
  fn of(content: &MessageContent) -> Option<Self> {
    match content {
      MessageContent::Bookmarks { .. } => Some(Self::Bookmarks),
      MessageContent::Pin { target, .. } => Some(Self::Pin(*target)),
      _ => None,
    }
  }

  /// Whether a control numbered `maybe_server_id` comes after the newest one taken.
  fn is_newer(
    self,
    store: &impl LocalStore,
    conversation: ConversationId,
    maybe_server_id: Option<MessageId>,
  ) -> Result<bool, CoreError> {
    let Some(id) = maybe_server_id else {
      return Ok(true);
    };
    Ok(self.newest(store, conversation)?.is_none_or(|newest| newest < id))
  }

  /// Notes a control taken (after its effect is written: a crash in between leaves the record
  /// behind, never ahead of what shows). Never moves back.
  fn note(
    self,
    store: &impl LocalStore,
    conversation: ConversationId,
    maybe_server_id: Option<MessageId>,
  ) -> Result<(), CoreError> {
    let Some(id) = maybe_server_id else {
      return Ok(());
    };
    if self
      .newest(store, conversation)?
      .is_some_and(|newest| newest >= id)
    {
      return Ok(());
    }
    records::put_json(store, Table::SyncState, &self.key(conversation), &id)
  }

  fn newest(
    self,
    store: &impl LocalStore,
    conversation: ConversationId,
  ) -> Result<Option<MessageId>, CoreError> {
    records::get_json(store, Table::SyncState, &self.key(conversation))
  }

  fn key(self, conversation: ConversationId) -> String {
    match self {
      Self::Bookmarks => format!("{NEWEST_CONTROL_PREFIX}{conversation}/bookmarks"),
      Self::Pin(target) => format!("{NEWEST_CONTROL_PREFIX}{conversation}/pin/{}", target.to_hex()),
    }
  }
}

/// Key prefix of the [`NewestControl`] records in [`Table::SyncState`].
const NEWEST_CONTROL_PREFIX: &str = "newest-control/";

/// An own pin or bookmarks message got its server ID `id` (issue #1448): from now on it counts like
/// anybody's. It is taken again with it, so somebody else's control that was read before it went
/// out (a catch-up reads before the outbox sends) and came first on the server no longer stands
/// against it; after a lost answer the other one may have come after it, and stays. Unless a later
/// own control of the same kind (the same message's pin, or the bookmarks) still waits to be sent:
/// that one shows and is settled when it goes, this one only moves the record on.
fn settle_sent_control(
  store: &impl LocalStore,
  conversation: ConversationId,
  sent: ClientMessageId,
  sender: UserId,
  content: &MessageContent,
  id: MessageId,
) -> Result<(), CoreError> {
  let Some(newest) = NewestControl::of(content) else {
    return Ok(());
  };
  let waiting: Vec<(String, OutboxEntry)> =
    records::list_json_with_prefix(store, Table::Outbox, &format!("{conversation}/"))?;
  for (_, entry) in waiting {
    if entry.client_message_id == sent || entry.maybe_last_error.is_some() {
      continue;
    }
    let is_same = store
      .message(conversation, entry.client_message_id)?
      .is_some_and(|waiting| NewestControl::of(&waiting.content) == Some(newest));
    if is_same {
      return newest.note(store, conversation, Some(id));
    }
  }
  apply_control_with(
    store,
    conversation,
    sender,
    content,
    id.snowflake().unix_millis(),
    Some(id),
  )
}

/// A conversation whose history goes takes its records along.
pub(super) fn forget_newest_controls(
  store: &impl LocalStore,
  conversation: ConversationId,
) -> Result<(), CoreError> {
  for (key, _) in store.list_prefix(
    Table::SyncState,
    &format!("{NEWEST_CONTROL_PREFIX}{conversation}/"),
  )? {
    store.delete(Table::SyncState, &key)?;
  }
  Ok(())
}

/// An edit, deletion or pin that arrived before the message it changes, kept in
/// [`Table::SyncState`] until that message arrives.
#[derive(Serialize, Deserialize)]
struct EarlyControl {
  sender: UserId,
  content: MessageContent,
  at_ms: i64,
  /// Missing in records of older versions.
  #[serde(rename = "server_id", default, skip_serializing_if = "Option::is_none")]
  maybe_server_id: Option<MessageId>,
}

fn keep_early_control(
  store: &impl LocalStore,
  conversation: ConversationId,
  target: ClientMessageId,
  sender: UserId,
  content: &MessageContent,
  at_ms: i64,
  maybe_server_id: Option<MessageId>,
) -> Result<(), CoreError> {
  let key = early_controls_key(conversation, target);
  let mut early: Vec<EarlyControl> = records::get_json(store, Table::SyncState, &key)?.unwrap_or_default();
  early.push(EarlyControl {
    sender,
    content: content.clone(),
    at_ms,
    maybe_server_id,
  });
  records::put_json(store, Table::SyncState, &key, &early)
}

/// Applies the controls that arrived before `target`, in the order they were sent.
fn apply_early_controls(
  store: &impl LocalStore,
  conversation: ConversationId,
  target: ClientMessageId,
) -> Result<(), CoreError> {
  let key = early_controls_key(conversation, target);
  let Some(mut early) = records::get_json::<Vec<EarlyControl>>(store, Table::SyncState, &key)? else {
    return Ok(());
  };
  store.delete(Table::SyncState, &key)?;
  early.sort_by_key(|control| (control.at_ms, control.maybe_server_id));
  for control in early {
    apply_control_with(
      store,
      conversation,
      control.sender,
      &control.content,
      control.at_ms,
      control.maybe_server_id,
    )?;
  }
  Ok(())
}

fn early_controls_key(conversation: ConversationId, target: ClientMessageId) -> String {
  format!("early-controls/{conversation}/{target}")
}

/// Where a conversation's bookmarks bar is kept: the newest `Bookmarks` message that was applied.
/// Marks in [`Table::SyncState`] up to which imported message a conversation's imported history
/// was looked at.
fn imported_key(conversation: ConversationId) -> String {
  format!("imported_loaded/{conversation}")
}

/// Marks in [`Table::SyncState`] that a conversation's first page of history was loaded.
fn history_key(conversation: ConversationId) -> String {
  format!("history_loaded/{conversation}")
}

/// The newest message an in-order read of `conversation` reached ([`Client::catch_up_cursor`]).
fn read_through_key(conversation: ConversationId) -> String {
  format!("read_through/{conversation}")
}

pub(crate) fn bookmarks_key(conversation: ConversationId) -> String {
  format!("bookmarks/{conversation}")
}

// The browser fetches no index segments (e2ee.md §10.1: it scans its store), so it records none.
#[cfg(target_arch = "wasm32")]
fn announces_segment(_message: &StoredMessage) -> bool {
  false
}

#[cfg(target_arch = "wasm32")]
fn note_segment_announcement(_store: &impl LocalStore, _message: &StoredMessage) -> Result<(), CoreError> {
  Ok(())
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, Snowflake};

  use super::*;
  use crate::store::MemoryStore;

  #[test]
  fn edits_converge_on_the_highest_server_id_in_any_order() {
    let conversation: ConversationId = id(10);
    let target = ClientMessageId::from_bytes([1; 16]);
    let author: UserId = id(3);
    // Arriving in order, out of order (history loads newest first), and with an own pending edit.
    for order in [[(200, "v1"), (300, "v2")], [(300, "v2"), (200, "v1")]] {
      let store = MemoryStore::new();
      store
        .upsert_message(&original(conversation, target, author))
        .unwrap();
      apply_control(&store, conversation, author, &edit(target, "pending"), 50).unwrap();
      for (server_id, body) in order {
        apply_control_with(
          &store,
          conversation,
          author,
          &edit(target, body),
          server_id,
          Some(id(server_id)),
        )
        .unwrap();
      }
      let stored = store.message(conversation, target).unwrap().unwrap();
      assert!(
        matches!(&stored.content, MessageContent::Text { body, .. } if body == "v2"),
        "{order:?}: {:?}",
        stored.content
      );
      assert_eq!(stored.maybe_edit_id, Some(id(300)));
    }
  }

  /// Issue #1448: a pin or bookmarks message taken after a newer one (decrypted late, read out of
  /// order) doesn't undo it; an own one shows at once and counts by its server ID once it went.
  mod newest_pins_and_bookmarks {
    use super::*;
    use crate::store::BookmarkItem;

    #[test]
    fn an_older_pin_taken_later_loses_in_any_order() {
      for order in [[(200, false), (150, true)], [(150, true), (200, false)]] {
        let (store, conversation, target, author) = held_target();
        for (server_id, is_pinned) in order {
          apply_control_with(
            &store,
            conversation,
            author,
            &pin(target, is_pinned),
            server_id,
            Some(id(server_id)),
          )
          .unwrap();
        }
        assert!(!is_pinned(&store, conversation, target), "{order:?}");
      }
    }

    #[test]
    fn older_bookmarks_taken_later_lose_in_any_order() {
      for order in [[(200, "newer"), (150, "older")], [(150, "older"), (200, "newer")]] {
        let (store, conversation, _, author) = held_target();
        for (server_id, title) in order {
          apply_control_with(
            &store,
            conversation,
            author,
            &bookmarks(title),
            server_id,
            Some(id(server_id)),
          )
          .unwrap();
        }
        assert_eq!(bookmark_titles(&store, conversation), ["newer"], "{order:?}");
      }
    }

    #[test]
    fn a_control_of_another_message_or_kind_doesnt_compete() {
      let (store, conversation, target, author) = held_target();
      let other = ClientMessageId::from_bytes([2; 16]);
      store
        .upsert_message(&original(conversation, other, author))
        .unwrap();
      apply_control_with(
        &store,
        conversation,
        author,
        &pin(target, true),
        200,
        Some(id(200)),
      )
      .unwrap();
      apply_control_with(
        &store,
        conversation,
        author,
        &pin(other, true),
        150,
        Some(id(150)),
      )
      .unwrap();
      apply_control_with(
        &store,
        conversation,
        author,
        &bookmarks("bar"),
        100,
        Some(id(100)),
      )
      .unwrap();
      assert!(is_pinned(&store, conversation, target));
      assert!(is_pinned(&store, conversation, other));
      assert_eq!(bookmark_titles(&store, conversation), ["bar"]);
    }

    /// The user pins while offline; the catch-up reads somebody's unpin from before, then the own
    /// pin goes out and comes after it on the server, as on every other device.
    #[test]
    fn an_own_pin_sent_after_an_older_unpin_was_read_shows() {
      let (store, conversation, target, author) = held_target();
      let me: UserId = id(4);
      let own = pin_here(&store, conversation, me, target, true);
      apply_control_with(
        &store,
        conversation,
        author,
        &pin(target, false),
        150,
        Some(id(150)),
      )
      .unwrap();
      assert!(
        !is_pinned(&store, conversation, target),
        "read before it went out"
      );

      sent(&store, conversation, own, me, 300);
      assert!(is_pinned(&store, conversation, target));
      apply_control_with(
        &store,
        conversation,
        author,
        &pin(target, false),
        250,
        Some(id(250)),
      )
      .unwrap();
      assert!(
        is_pinned(&store, conversation, target),
        "an older one decrypted late"
      );
    }

    #[test]
    fn a_sent_pin_leaves_a_later_own_change_waiting_in_place() {
      let (store, conversation, target, author) = held_target();
      let me: UserId = id(4);
      let pinned = pin_here(&store, conversation, me, target, true);
      let unpinned = pin_here(&store, conversation, me, target, false);

      sent(&store, conversation, pinned, me, 300);
      assert!(!is_pinned(&store, conversation, target), "the unpin still waits");
      apply_control_with(
        &store,
        conversation,
        author,
        &pin(target, true),
        250,
        Some(id(250)),
      )
      .unwrap();
      assert!(
        !is_pinned(&store, conversation, target),
        "older than the pin sent"
      );

      sent(&store, conversation, unpinned, me, 301);
      assert!(!is_pinned(&store, conversation, target));
    }

    /// After a lost answer the server numbers the own pin before a control that was read here
    /// meanwhile: that one stays.
    #[test]
    fn an_own_pin_numbered_before_one_read_meanwhile_loses() {
      let (store, conversation, target, author) = held_target();
      let me: UserId = id(4);
      let own = pin_here(&store, conversation, me, target, true);
      apply_control_with(
        &store,
        conversation,
        author,
        &pin(target, false),
        250,
        Some(id(250)),
      )
      .unwrap();
      sent(&store, conversation, own, me, 200);
      assert!(!is_pinned(&store, conversation, target));
    }

    #[test]
    fn a_purge_takes_the_records_along() {
      let (store, conversation, target, author) = held_target();
      apply_control_with(
        &store,
        conversation,
        author,
        &pin(target, true),
        200,
        Some(id(200)),
      )
      .unwrap();
      apply_control_with(
        &store,
        conversation,
        author,
        &bookmarks("bar"),
        100,
        Some(id(100)),
      )
      .unwrap();
      let other: ConversationId = id(11);
      apply_control_with(&store, other, author, &bookmarks("bar"), 100, Some(id(100))).unwrap();
      forget_newest_controls(&store, conversation).unwrap();
      let left = store
        .list_prefix(Table::SyncState, NEWEST_CONTROL_PREFIX)
        .unwrap();
      assert_eq!(left.len(), 1, "only the other conversation's");
    }

    fn held_target() -> (MemoryStore, ConversationId, ClientMessageId, UserId) {
      let (conversation, target, author) = (id(10), ClientMessageId::from_bytes([1; 16]), id(3));
      let store = MemoryStore::new();
      store
        .upsert_message(&original(conversation, target, author))
        .unwrap();
      (store, conversation, target, author)
    }

    fn pin(target: ClientMessageId, is_pinned: bool) -> MessageContent {
      MessageContent::Pin { target, is_pinned }
    }

    fn bookmarks(title: &str) -> MessageContent {
      MessageContent::Bookmarks {
        items: vec![BookmarkItem {
          emoji: String::new(),
          title: title.into(),
          url: "https://example.com".into(),
          maybe_message: None,
        }],
      }
    }

    /// What `set_pinned` does before it sends: into the outbox, and shown at once.
    fn pin_here(
      store: &MemoryStore,
      conversation: ConversationId,
      me: UserId,
      target: ClientMessageId,
      is_pinned: bool,
    ) -> ClientMessageId {
      let draft = records::Draft {
        conversation_id: conversation,
        maybe_thread_id: None,
        content: pin(target, is_pinned),
      };
      let own = records::enqueue_message(store, me, 50, draft).unwrap();
      apply_control(store, conversation, me, &pin(target, is_pinned), 50).unwrap();
      own
    }

    /// What `send_entry` does once the server numbered `own`.
    fn sent(
      store: &MemoryStore,
      conversation: ConversationId,
      own: ClientMessageId,
      me: UserId,
      server_id: i64,
    ) {
      let mut stored = store.message(conversation, own).unwrap().unwrap();
      stored.maybe_server_id = Some(id(server_id));
      store.upsert_message(&stored).unwrap();
      store
        .delete(Table::Outbox, &records::outbox_key(conversation, own))
        .unwrap();
      settle_sent_control(store, conversation, own, me, &stored.content, id(server_id)).unwrap();
    }

    fn is_pinned(store: &MemoryStore, conversation: ConversationId, target: ClientMessageId) -> bool {
      store.message(conversation, target).unwrap().unwrap().is_pinned
    }

    fn bookmark_titles(store: &MemoryStore, conversation: ConversationId) -> Vec<String> {
      records::get_json::<Vec<BookmarkItem>>(store, Table::Account, &bookmarks_key(conversation))
        .unwrap()
        .unwrap_or_default()
        .into_iter()
        .map(|item| item.title)
        .collect()
    }
  }

  /// Review of #888 (H1): a delete, edit or pin of a message still a placeholder waits like one for
  /// a target not here, and applies once the target is decrypted; applied to the placeholder,
  /// decrypting would have overwritten it.
  mod controls_before_their_target_decrypts {
    use super::*;

    #[test]
    fn a_delete_stays_deleted() {
      let (store, conversation, target, author) = placeholder_target();
      apply_control_with(
        &store,
        conversation,
        author,
        &MessageContent::Delete { target },
        200,
        Some(id(200)),
      )
      .unwrap();
      assert!(
        store
          .message(conversation, target)
          .unwrap()
          .unwrap()
          .maybe_unreadable
          .is_some()
      );
      let stored = decrypt(&store, conversation, target, author);
      assert!(
        matches!(stored.content, MessageContent::Deleted),
        "{:?}",
        stored.content
      );
    }

    #[test]
    fn an_edit_is_kept() {
      let (store, conversation, target, author) = placeholder_target();
      apply_control_with(
        &store,
        conversation,
        author,
        &edit(target, "v1"),
        200,
        Some(id(200)),
      )
      .unwrap();
      let stored = decrypt(&store, conversation, target, author);
      assert!(matches!(&stored.content, MessageContent::Text { body, .. } if body == "v1"));
      assert_eq!(stored.maybe_edit_id, Some(id(200)));
    }

    #[test]
    fn a_pin_is_kept() {
      let (store, conversation, target, author) = placeholder_target();
      let pin = MessageContent::Pin {
        target,
        is_pinned: true,
      };
      apply_control_with(&store, conversation, author, &pin, 200, Some(id(200))).unwrap();
      assert!(decrypt(&store, conversation, target, author).is_pinned);
    }

    fn placeholder_target() -> (MemoryStore, ConversationId, ClientMessageId, UserId) {
      let (conversation, target, author) = (id(10), ClientMessageId::from_bytes([1; 16]), id(3));
      let store = MemoryStore::new();
      let mut row = original(conversation, target, author);
      row.content = MessageContent::Unknown;
      row.maybe_unreadable = Some(Unreadable::Waiting { since_ms: 0 });
      store.upsert_message(&row).unwrap();
      (store, conversation, target, author)
    }

    /// What `receive_message` does once the target decrypts.
    fn decrypt(
      store: &MemoryStore,
      conversation: ConversationId,
      target: ClientMessageId,
      author: UserId,
    ) -> StoredMessage {
      store
        .upsert_message(&original(conversation, target, author))
        .unwrap();
      apply_early_controls(store, conversation, target).unwrap();
      store.message(conversation, target).unwrap().unwrap()
    }
  }

  /// A device's own client over the fake server, receiving envelopes built from a real message of
  /// its own: with another client message ID it fails its signature, with the key ID changed its
  /// key is unknown, with another version byte it is of a newer version.
  #[cfg(not(target_arch = "wasm32"))]
  mod placeholders {
    use std::sync::Arc;

    use super::*;
    use crate::ClientSettings;
    use crate::api::fake::{FakeServer, FakeServerApi};
    use crate::clock::ManualClock;
    use crate::store::MessageFilter;

    type TestClient = Client<FakeServerApi, Arc<MemoryStore>>;

    #[tokio::test]
    async fn a_message_that_fails_its_signature_is_a_failed_placeholder() {
      let (mut client, conversation, valid, _) = client_with_message(ClientSettings::default()).await;
      let tampered = envelope(&valid, 2, 1_000, |_| {});
      client.receive_message(tampered.clone()).unwrap();
      assert_eq!(state(&client, &tampered), Some(Unreadable::Failed));
      assert_eq!(client.undecrypted_count().unwrap(), 0, "not kept for a retry");
      assert_eq!(
        client
          .store
          .edge_server_id(conversation, MessageEdge::Newest)
          .unwrap(),
        Some(valid.id),
        "no cursor moves on a placeholder"
      );
    }

    #[tokio::test]
    async fn garbage_under_a_waiting_message_s_client_id_changes_nothing() {
      let (mut client, _, valid, _) = client_with_message(ClientSettings::default()).await;
      let waiting = envelope(&valid, 2, 1_000, unknown_key);
      client.receive_message(waiting.clone()).unwrap();
      assert!(matches!(
        state(&client, &waiting),
        Some(Unreadable::Waiting { .. })
      ));

      // The server re-delivers garbage (a failing signature) under the same client message ID.
      let forged = MessageResponse {
        id: id(valid.id.snowflake().get() + 2_000),
        ciphertext: envelope(&valid, 3, 0, |_| {}).ciphertext,
        ..waiting.clone()
      };
      client.receive_message(forged).unwrap();
      assert!(matches!(
        state(&client, &waiting),
        Some(Unreadable::Waiting { .. })
      ));
      let parked: Option<MessageResponse> =
        records::get_json(&client.store, Table::Undecrypted, &undecrypted_key(&waiting)).unwrap();
      assert_eq!(
        parked.map(|parked| parked.id),
        Some(waiting.id),
        "the real ciphertext is kept"
      );
    }

    #[tokio::test]
    async fn a_message_of_a_newer_version_is_kept_and_not_called_failed() {
      let (mut client, _, valid, _) = client_with_message(ClientSettings::default()).await;
      let newer = envelope(&valid, 2, 1_000, |bytes| bytes[0] = 0x7f);
      client.receive_message(newer.clone()).unwrap();
      assert_eq!(state(&client, &newer), Some(Unreadable::NotAvailable));
      assert_eq!(
        client.undecrypted_count().unwrap(),
        1,
        "kept: an update may read it"
      );
    }

    #[tokio::test]
    async fn a_device_in_the_group_waits_until_the_long_wait_ran_out() {
      let (mut client, conversation, valid, clock) = client_with_message(ClientSettings::default()).await;
      assert!(client.has_group(conversation).unwrap());
      let waiting = envelope(&valid, 2, 1_000, unknown_key);
      client.receive_message(waiting.clone()).unwrap();

      // An hour: the user's phone may just be off. Still waiting.
      clock.advance(60 * 60 * 1000);
      assert!(!client.settle_missing_keys().unwrap());
      assert!(matches!(
        state(&client, &waiting),
        Some(Unreadable::Waiting { .. })
      ));

      clock.advance(3 * 24 * 60 * 60 * 1000);
      assert!(client.settle_missing_keys().unwrap());
      assert_eq!(state(&client, &waiting), Some(Unreadable::NotAvailable));
      assert_eq!(crate::client::key_catch_up(&client.store).unwrap(), None);
    }

    #[tokio::test]
    async fn failed_placeholders_and_parked_messages_are_bounded() {
      let settings = ClientSettings {
        max_failed_placeholders: 2,
        max_parked_per_conversation: 1,
        ..ClientSettings::default()
      };
      let (mut client, conversation, valid, clock) = client_with_message(settings).await;
      for client_id in 2..6 {
        client
          .receive_message(envelope(&valid, client_id, i64::from(client_id) * 1_000, |_| {}))
          .unwrap();
      }
      let failed = client
        .store
        .messages(conversation, MessageFilter::All)
        .unwrap()
        .into_iter()
        .filter(|message| message.maybe_unreadable == Some(Unreadable::Failed))
        .count();
      assert_eq!(failed, 2);

      for client_id in 10..13 {
        client
          .receive_message(envelope(
            &valid,
            client_id,
            i64::from(client_id) * 1_000,
            unknown_key,
          ))
          .unwrap();
      }
      clock.advance(4 * 24 * 60 * 60 * 1000);
      client.settle_missing_keys().unwrap();
      client.retry_undecrypted(conversation).unwrap();
      assert_eq!(
        client.undecrypted_count().unwrap(),
        1,
        "the oldest given up on go first"
      );
    }

    #[tokio::test]
    async fn a_month_with_a_placeholder_is_not_published_as_an_index_segment() {
      let (mut readable, _, _, clock) = client_with_message(ClientSettings::default()).await;
      clock.advance(40 * 24 * 60 * 60 * 1000);
      assert_eq!(
        readable.publish_index_segments().await.unwrap(),
        1,
        "a complete month is published"
      );

      let (mut holey, _, valid, clock) = client_with_message(ClientSettings::default()).await;
      holey
        .receive_message(envelope(&valid, 2, 1_000, unknown_key))
        .unwrap();
      clock.advance(40 * 24 * 60 * 60 * 1000);
      assert_eq!(holey.publish_index_segments().await.unwrap(), 0);
    }

    async fn client_with_message(
      settings: ClientSettings,
    ) -> (TestClient, ConversationId, MessageResponse, Arc<ManualClock>) {
      let server = FakeServer::new();
      let api = server.add_user("Alice");
      let clock = Arc::new(ManualClock::new(1_800_000_000_000));
      let options = crate::EnrollmentOptions {
        device_name: "test".into(),
        secret: crate::EnrollmentSecret::Passphrase(teamcraft_crypto::secret::SecretBytes::new(
          b"passphrase".to_vec(),
        )),
        argon2: teamcraft_crypto::backup::Argon2Settings {
          memory_kib: 64,
          iterations: 1,
          parallelism: 1,
        },
        maybe_attestation: None,
      };
      let mut client = crate::PendingEnrollment::new()
        .complete(
          api.clone(),
          Arc::new(MemoryStore::new()),
          Box::new(clock.clone()),
          settings,
          options,
        )
        .await
        .unwrap();
      let space = api.list_spaces().await.unwrap().spaces[0].id;
      let conversation = client.create_channel(space, "general").await.unwrap();
      client.send_text(conversation, None, "hello").await.unwrap();
      let valid = api
        .list_messages(conversation, &teamcraft_proto::ListMessagesQuery::default())
        .await
        .unwrap()
        .messages
        .into_iter()
        .max_by_key(|message| message.id)
        .unwrap();
      (client, conversation, valid, clock)
    }

    /// `valid` under another client message ID and a later server ID, its ciphertext changed by
    /// `change`.
    fn envelope(
      valid: &MessageResponse,
      client_id: u8,
      later_by: i64,
      change: impl FnOnce(&mut [u8]),
    ) -> MessageResponse {
      let mut bytes = valid.ciphertext.as_slice().to_vec();
      change(bytes.as_mut_slice());
      MessageResponse {
        id: id(valid.id.snowflake().get() + later_by),
        client_message_id: ClientMessageId::from_bytes([client_id; 16]),
        ciphertext: Base64Bytes::new(bytes),
        ..valid.clone()
      }
    }

    /// The content key ID follows the version byte.
    fn unknown_key(bytes: &mut [u8]) {
      bytes[1] ^= 0xff;
    }

    fn state(client: &TestClient, message: &MessageResponse) -> Option<Unreadable> {
      client
        .store
        .message(message.conversation_id, message.client_message_id)
        .unwrap()
        .and_then(|stored| stored.maybe_unreadable)
    }
  }

  fn edit(target: ClientMessageId, body: &str) -> MessageContent {
    MessageContent::Edit {
      target,
      body: body.into(),
      custom_emoji: Vec::new(),
    }
  }

  fn original(conversation: ConversationId, target: ClientMessageId, author: UserId) -> StoredMessage {
    StoredMessage {
      conversation_id: conversation,
      client_message_id: target,
      maybe_server_id: Some(id(100)),
      sender_user_id: author,
      maybe_thread_id: None,
      sent_at_ms: 1,
      content: MessageContent::text("v0", Vec::new()),
      is_edited: false,
      edits: Vec::new(),
      maybe_edit_id: None,
      is_pinned: false,
      maybe_verified_commit: None,
      maybe_server_change: None,
      maybe_unreadable: None,
    }
  }

  fn id<T: Id>(raw: i64) -> T {
    T::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
