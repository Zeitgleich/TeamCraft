//! The fake server's messages and MLS queue: sending, scheduling, reading, ballot boxes.

use std::collections::{BTreeMap, HashSet};

use teamcraft_proto::{
  Base64Bytes, ChannelRole, ClientMessageId, ConversationHead, ConversationId, ConversationKind, DeviceId,
  ErrorCode, GatewayEvent, Id, ListMessagesQuery, ListMessagesResponse, ListMlsMessagesQuery,
  ListMlsMessagesResponse, ListScheduledMessagesResponse, ListThreadsQuery, ListThreadsResponse,
  MAX_STRICT_CHANGES_PAGE, MessageId, MessageResponse, MlsMessageId, MlsMessageKind, MlsMessageResponse,
  MlsStrictHintQuery, PostMlsCommitRequest, PostMlsCommitResponse, PostMlsMessageRequest,
  ScheduleMessageRequest, ScheduledHoldReason, ScheduledMessageId, ScheduledMessageResponse,
  SendMessageRequest, SendScheduledMessageResponse, SetReadPositionRequest, Snowflake, SpaceHead,
  StrictChainChange, StrictChannelHint, SyncHeadsResponse, ThreadCounts, ThreadFollowState, ThreadId,
  ThreadSummary, UnixMillis, UnreadResponse, UpdateScheduledMessageRequest, UserId,
};

use super::{
  FAKE_MAX_SEEN_REACTIONS, FakeBallotBox, FakeServer, FakeServerApi, NetworkCut, PAGE_SIZE, State,
  StrictChainPaging, fake_digest, is_root, page,
};
use crate::api::{ApiError, ServerApi};

impl FakeServer {
  /// How many pages of messages `user` asked for so far.
  pub fn message_list_count(&self, user: UserId) -> u64 {
    self.lock().message_lists.get(&user).copied().unwrap_or(0)
  }

  /// Answers `lists` more pages of messages of `user`, then fails the next ones as a lost network
  /// would; `None`: answers them again.
  pub fn cut_message_lists_after(&self, user: UserId, maybe_lists: Option<u64>) {
    let mut state = self.lock();
    let answered = state.message_lists.get(&user).copied().unwrap_or(0);
    match maybe_lists {
      Some(lists) => state
        .message_list_cuts
        .insert(user, answered.saturating_add(lists)),
      None => state.message_list_cuts.remove(&user),
    };
  }

  /// Makes the conversation's history answer 403 (or work again).
  pub fn forbid_history(&self, conversation: ConversationId, is_forbidden: bool) {
    let mut state = self.lock();
    if is_forbidden {
      state.forbidden_histories.insert(conversation);
    } else {
      state.forbidden_histories.remove(&conversation);
    }
  }

  /// Makes writes of the conversation's read position answer 503 (or work again).
  pub fn fail_read_positions(&self, conversation: ConversationId, is_failing: bool) {
    let mut state = self.lock();
    if is_failing {
      state.failing_read_positions.insert(conversation);
    } else {
      state.failing_read_positions.remove(&conversation);
    }
  }

  /// How many read positions were written so far (requests, not changes).
  pub fn read_position_writes(&self) -> u64 {
    self.lock().read_position_writes
  }

  /// How many times `GET /threads` was answered: a `thread_update` carries the counts, so it is
  /// read once per connection, not once per update.
  pub fn thread_list_reads(&self) -> u64 {
    self.lock().thread_list_reads
  }

  /// How far the user has read the thread, as the server stores it.
  pub fn thread_read_position(
    &self,
    conversation: ConversationId,
    thread: ThreadId,
    user: UserId,
  ) -> Option<MessageId> {
    self
      .lock()
      .conversations
      .get(&conversation)
      .and_then(|entry| entry.thread_read_positions.get(&(user, thread)).copied())
  }

  /// How far the user has read the conversation, as the server stores it.
  pub fn read_position(&self, conversation: ConversationId, user: UserId) -> Option<MessageId> {
    self
      .lock()
      .conversations
      .get(&conversation)
      .and_then(|entry| entry.read_positions.get(&user).copied())
  }

  /// How far a device of the user stored the conversation, as the server stores it.
  pub fn delivered_position(&self, conversation: ConversationId, user: UserId) -> Option<MessageId> {
    self
      .lock()
      .conversations
      .get(&conversation)
      .and_then(|entry| entry.delivered_positions.get(&user).copied())
  }

  /// Answers `GET /sync/heads` with a bare 404 from now on, like an older server (issue #714).
  pub fn stop_serving_sync_heads(&self) {
    self.lock().lacks_sync_heads = true;
  }

  /// Gives the next message the ID `id` (one the server gave something else), as a malicious
  /// server might.
  pub fn force_next_message_id(&self, id: MessageId) {
    self.lock().maybe_forced_message_id = Some(id);
  }

  /// Sets what `GET /unread` answers the user (the fake keeps no read positions of its own).
  pub fn set_unread(&self, user: UserId, unread: UnreadResponse) {
    self.lock().unread.insert(user, unread);
  }

  /// Every update of a held message answers with this from now on.
  pub fn fail_scheduled_updates(&self, maybe_failure: Option<(u16, ErrorCode)>) {
    self.lock().scheduled_update_failure = maybe_failure;
  }

  /// Holds every scheduled message as one nothing can solve (the sender left), removed at
  /// `removes_at_ms`.
  pub fn hold_scheduled_as_dead(&self, removes_at_ms: i64) {
    let mut state = self.lock();
    for (_, entry) in &mut state.scheduled {
      entry.maybe_hold = Some(teamcraft_proto::ScheduledHoldReason::NotAMember);
      entry.maybe_removes_at = Some(UnixMillis(removes_at_ms));
      entry.version += 1;
    }
  }

  /// Deletes every scheduled message, as the purge or a cancel elsewhere does.
  pub fn purge_scheduled(&self) {
    self.lock().scheduled.clear();
  }

  /// How many updates of held messages reached the server, also those it refused.
  pub fn scheduled_update_attempts(&self) -> u64 {
    self.lock().scheduled_update_attempts
  }

  /// The next update of a held message answers with this.
  pub fn fail_next_scheduled_update(&self, failure: (u16, ErrorCode)) {
    self.lock().next_scheduled_update_failure = Some(failure);
  }

  /// From now on posting here is refused for good, as in a channel somebody just archived.
  pub fn refuse_posts_in(&self, conversation: ConversationId) {
    self.lock().refuses_posts_in.insert(conversation);
  }

  /// The next `count` messages sent are stored, but the answer never reaches the client.
  pub fn lose_send_answers(&self, count: u32) {
    self.lock().send_answers_to_lose = count;
  }

  /// Group information the server holds for the conversation's current epoch although no member
  /// published it: a member or the server planting information nobody can join.
  pub fn plant_group_info(&self, conversation: ConversationId, group_info: &[u8]) {
    if let Some(entry) = self.lock().conversations.get_mut(&conversation) {
      entry.maybe_group_info = Some((entry.epoch, Base64Bytes::new(group_info.to_vec())));
    }
  }

  /// The user's next commit is stored and fanned out, but the answer to the client is lost (a
  /// timeout or a killed app right after sending).
  pub fn lose_next_commit_answer(&self, user: UserId) {
    self.lock().losing_commit_answers.insert(user);
  }

  /// The user's next MLS proposal (a signed change, a rejoin request) fails as `cut` says.
  pub fn cut_next_proposal(&self, user: UserId, cut: NetworkCut) {
    self.lock().proposal_cuts.insert(user, cut);
  }

  /// The user's next MLS application message (content keys) fails as `cut` says.
  pub fn cut_next_application(&self, user: UserId, cut: NetworkCut) {
    self.lock().application_cuts.insert(user, cut);
  }

  /// The user's next MLS application message is accepted but reaches the group's queue only on
  /// [`Self::release_held_messages`]: two members sending at once, each before seeing the other's.
  pub fn hold_next_application(&self, user: UserId) {
    self.lock().holding_application_of.insert(user);
  }

  /// The user's next MLS proposal (a rejoin request, a signed change) is accepted but reaches the
  /// group's queue only on [`Self::release_held_messages`]: a server that holds a request back and
  /// delivers it later.
  pub fn hold_next_proposal(&self, user: UserId) {
    self.lock().holding_proposal_of.insert(user);
  }

  /// Publishes the held application messages and proposals, after everything posted meanwhile.
  pub fn release_held_messages(&self) {
    let held = std::mem::take(&mut self.lock().held_applications);
    for (user, conversation, request) in held {
      let mut state = self.lock();
      let message = MlsMessageResponse {
        id: state.next_id(),
        conversation_id: conversation,
        epoch: request.epoch,
        kind: request.kind.clone(),
        sender_device_id: request.device_id,
        maybe_recipient_device_id: None,
        payload: request.payload.clone(),
      };
      let Ok(entry) = state.actor_conversation_mut(conversation, user) else {
        continue;
      };
      entry.mls.push(message.clone());
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      state.publish(members, &GatewayEvent::MlsMessage { message });
    }
  }

  /// The client message IDs of the messages the server keeps in `conversation`, oldest first.
  pub fn stored_client_ids(&self, conversation: ConversationId) -> Vec<ClientMessageId> {
    self
      .lock()
      .conversations
      .get(&conversation)
      .map(|found| {
        found
          .messages
          .iter()
          .map(|message| message.client_message_id)
          .collect()
      })
      .unwrap_or_default()
  }

  /// While `is_dropping`, the server answers `user`'s messages as stored but neither keeps nor
  /// delivers them: a server that keeps a message from the members (or a sender that crashed
  /// before sending it, as the members see it).
  pub fn drop_messages_of(&self, user: UserId, is_dropping: bool) {
    let mut state = self.lock();
    if is_dropping {
      state.dropping_messages_of.insert(user);
    } else {
      state.dropping_messages_of.remove(&user);
    }
  }

  /// From now on the server refuses `user` the queues of their groups (`403`) while still listing
  /// them as a member: a server that wants a member to stop following a group.
  pub fn refuse_queue_to(&self, user: UserId) {
    self.lock().queue_refused_to.insert(user);
  }

  /// Moves the group's epoch forward as if members had committed `by` times (that this fake
  /// doesn't see): for a device outside the group, which only learns the epoch.
  pub fn bump_epoch(&self, conversation: ConversationId, by: u64) {
    if let Some(entry) = self.lock().conversations.get_mut(&conversation) {
      entry.epoch = entry.epoch.saturating_add(by);
    }
  }

  /// Hands `device` a welcome to `conversation` that no commit made, as a malicious server might.
  pub fn inject_welcome(&self, conversation: ConversationId, device: DeviceId, epoch: u64, payload: Vec<u8>) {
    let mut state = self.lock();
    let id = state.next_id();
    state.welcomes.push(MlsMessageResponse {
      id,
      conversation_id: conversation,
      epoch,
      kind: MlsMessageKind::Welcome,
      sender_device_id: device,
      maybe_recipient_device_id: Some(device),
      payload: Base64Bytes::new(payload),
    });
  }

  /// Puts a proposal into `conversation`'s queue at its current epoch in the name of `sender`, a
  /// device the server may have made up, as a malicious server might, and tells the members.
  pub fn inject_proposal(&self, conversation: ConversationId, sender: DeviceId, payload: Vec<u8>) {
    let mut state = self.lock();
    let id = state.next_id();
    let Some(entry) = state.conversations.get_mut(&conversation) else {
      return;
    };
    let message = MlsMessageResponse {
      id,
      conversation_id: conversation,
      epoch: entry.epoch,
      kind: MlsMessageKind::Proposal,
      sender_device_id: sender,
      maybe_recipient_device_id: None,
      payload: Base64Bytes::new(payload),
    };
    entry.mls.push(message.clone());
    let members: Vec<UserId> = entry.members.keys().copied().collect();
    state.publish(members, &GatewayEvent::MlsMessage { message });
  }

  /// The welcomes stored for `device`, oldest first.
  pub fn welcomes_for(&self, device: DeviceId) -> Vec<MlsMessageResponse> {
    self
      .lock()
      .welcomes
      .iter()
      .filter(|welcome| welcome.maybe_recipient_device_id == Some(device))
      .cloned()
      .collect()
  }

  /// The user's next commit is lost on the way: never stored, the client sees a network error.
  pub fn drop_next_commit(&self, user: UserId) {
    self.lock().dropping_commits.insert(user);
  }

  /// The next commit anyone makes reaches `user` garbled, so that client refuses it while the
  /// others merge it: the device falls out of the group (a bug, a rolled-back store).
  pub fn garble_next_commit_for(&self, user: UserId) {
    self.lock().garbling_next_commit_for.insert(user);
  }

  /// From now on serves `response` as the conversation's group information, whatever the group's
  /// epoch: a server handing out an old one.
  pub fn serve_group_info(
    &self,
    conversation: ConversationId,
    response: teamcraft_proto::MlsGroupInfoResponse,
  ) {
    self.lock().forced_group_infos.insert(conversation, response);
  }

  /// The next `count` reads of the conversation's group information answer "not found" although the
  /// server holds it: two devices checking at the same moment, before either has published.
  pub fn hide_group_info_reads(&self, conversation: ConversationId, count: u32) {
    self.lock().hidden_group_info_reads.insert(conversation, count);
  }

  /// Forgets every stored MLS group information, as for groups whose last commit came from a
  /// client that sent none.
  pub fn forget_group_infos(&self) {
    for conversation in self.lock().conversations.values_mut() {
      conversation.maybe_group_info = None;
    }
  }

  /// The rewinds of strict channels taken so far, with the epoch each went back to (e2ee.md
  /// §4.6.2, D4).
  pub fn rewinds(&self) -> Vec<(ConversationId, u64)> {
    self.lock().rewinds.clone()
  }

  /// The strict channel's signed roles changes as its members committed them, ascending (e2ee.md
  /// §4.6.2, "Falling out in a strict channel").
  pub fn strict_chain(&self, conversation: ConversationId) -> Vec<StrictChainChange> {
    self
      .lock()
      .conversations
      .get(&conversation)
      .map(|entry| entry.strict_changes.clone())
      .unwrap_or_default()
  }

  /// How the chain's pages are served from now on.
  pub fn page_strict_chain(&self, paging: StrictChainPaging) {
    self.lock().strict_chain_paging = paging;
  }

  /// The next `reads` reads of a chain fail as on a lost connection.
  pub fn fail_strict_chain_reads(&self, reads: u32) {
    self.lock().failing_strict_chain_reads = reads;
  }

  /// Sets the channel's strict hint, as any member's commit can.
  pub fn set_strict_hint(&self, conversation: ConversationId, maybe_hint: Option<StrictChannelHint>) {
    if let Some(entry) = self.lock().conversations.get_mut(&conversation) {
      entry.response.maybe_strict = maybe_hint;
    }
  }

  /// Like a hostile server, `GET …/mls/strict?after=` answers from `maybe_chain` instead of the
  /// chain the members committed (forged, gapped or forked links); `None` is honest again.
  pub fn show_strict_chain(&self, conversation: ConversationId, maybe_chain: Option<Vec<StrictChainChange>>) {
    let mut state = self.lock();
    match maybe_chain {
      Some(chain) => state.shown_strict_chains.insert(conversation, chain),
      None => state.shown_strict_chains.remove(&conversation),
    };
  }

  /// All stored message ciphertexts, to check that nothing readable reaches the server.
  pub fn stored_ciphertexts(&self) -> Vec<Vec<u8>> {
    let state = self.lock();
    state
      .conversations
      .values()
      .flat_map(|conversation| {
        conversation
          .messages
          .iter()
          .map(|message| message.ciphertext.as_slice().to_vec())
      })
      .collect()
  }
}

impl FakeServerApi {
  pub(super) fn post_mls_message_now(
    &self,
    conversation: ConversationId,
    request: &PostMlsMessageRequest,
  ) -> Result<MlsMessageResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, request.device_id)?;
      // Non-members may only post proposals, and only with admin rights (admin.md §2.2).
      let is_member = state.member_conversation(conversation, me).is_ok();
      if !is_member && !(request.kind == MlsMessageKind::Proposal && state.admins.contains(&me)) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "only members can post",
        ));
      }
      let current_epoch = state.conversation(conversation)?.epoch;
      if request.epoch != current_epoch {
        return Err(ApiError::status(
          409,
          ErrorCode::EpochConflict,
          format!("the group is in epoch {current_epoch}"),
        ));
      }
      let message = MlsMessageResponse {
        id: state.next_id(),
        conversation_id: conversation,
        epoch: request.epoch,
        kind: request.kind.clone(),
        sender_device_id: request.device_id,
        maybe_recipient_device_id: None,
        payload: request.payload.clone(),
      };
      let entry = state.actor_conversation_mut(conversation, me)?;
      entry.mls.push(message.clone());
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      state.publish(
        members,
        &GatewayEvent::MlsMessage {
          message: message.clone(),
        },
      );
      Ok(message)
    })
  }

  /// Accepts `request` without publishing it until [`FakeServer::release_held_messages`].
  pub(super) fn hold(
    &self,
    state: &mut State,
    conversation: ConversationId,
    request: &PostMlsMessageRequest,
  ) -> MlsMessageResponse {
    let id = state.next_id();
    state
      .held_applications
      .push((self.user, conversation, request.clone()));
    MlsMessageResponse {
      id,
      conversation_id: conversation,
      epoch: request.epoch,
      kind: request.kind.clone(),
      sender_device_id: request.device_id,
      maybe_recipient_device_id: None,
      payload: request.payload.clone(),
    }
  }

  /// What the server's scheduler does at `now` for this user's held messages: same epoch, released;
  /// otherwise held. Returns how many went out.
  pub async fn release_due_scheduled(&self) -> usize {
    let due: Vec<ScheduledMessageResponse> = self
      .server
      .lock()
      .scheduled
      .iter()
      .filter(|(owner, _)| *owner == self.user)
      .map(|(_, entry)| entry.clone())
      .collect();
    let now = self.server.server_now_ms();
    let mut released = 0;
    for entry in due
      .into_iter()
      .filter(|entry| entry.due_at.0 <= now && entry.maybe_hold.is_none())
    {
      let is_current = self
        .server
        .lock()
        .conversations
        .get(&entry.conversation_id)
        .is_some_and(|conversation| conversation.epoch == entry.mls_epoch);
      if is_current {
        self
          .server
          .lock()
          .scheduled
          .retain(|(_, held)| held.id != entry.id);
        if self
          .send_message(entry.conversation_id, &sent_request(&entry))
          .await
          .is_ok()
        {
          released += 1;
        }
      } else if let Some((_, held)) = self
        .server
        .lock()
        .scheduled
        .iter_mut()
        .find(|(_, held)| held.id == entry.id)
      {
        held.maybe_hold = Some(ScheduledHoldReason::StaleEpoch);
        held.version += 1;
      }
    }
    released
  }
}

/// The request a release amounts to.
pub(super) fn sent_request(entry: &ScheduledMessageResponse) -> SendMessageRequest {
  SendMessageRequest {
    client_message_id: entry.client_message_id,
    device_id: entry.sender_device_id,
    content_key_id: entry.content_key_id.clone(),
    ciphertext: entry.ciphertext.clone(),
    maybe_thread_id: entry.maybe_thread_id,
    mentioned_user_ids: entry.mentioned_user_ids.clone(),
    is_urgent: entry.is_urgent,
    is_channel_mention: entry.is_channel_mention,
    maybe_deletes: None,
  }
}

impl FakeServerApi {
  pub(super) async fn answer_set_read_position(
    &self,
    conversation: ConversationId,
    request: &SetReadPositionRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      state.read_position_writes += 1;
      if state.failing_read_positions.contains(&conversation) {
        return Err(ApiError::status(503, ErrorCode::Unavailable, "try again later"));
      }
      // Like the server's `GREATEST`: a late or repeated write never moves the position back.
      let position = state
        .member_conversation_mut(conversation, me)?
        .read_positions
        .entry(me)
        .or_insert(request.message_id);
      *position = (*position).max(request.message_id);
      Ok(())
    })
  }

  pub(super) async fn answer_mark_reactions_seen(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::MarkReactionsSeenRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      // Like the server: only grows, and the user's other devices read the conversation again.
      state
        .member_conversation_mut(conversation, me)?
        .reactions_seen
        .entry(me)
        .or_default()
        .add(request.message_ids.iter().copied(), FAKE_MAX_SEEN_REACTIONS);
      state.publish(
        [me],
        &GatewayEvent::ConversationUpdate {
          conversation_id: conversation,
        },
      );
      Ok(())
    })
  }

  pub(super) async fn answer_set_thread_read(
    &self,
    conversation: ConversationId,
    thread: ThreadId,
    request: &teamcraft_proto::SetThreadReadRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      // Like the server's `GREATEST`: a late or repeated write never moves the position back.
      let positions = &mut state
        .member_conversation_mut(conversation, me)?
        .thread_read_positions;
      let position = positions.entry((me, thread)).or_insert(request.message_id);
      *position = (*position).max(request.message_id);
      state.announce_thread(conversation, thread, [me]);
      Ok(())
    })
  }

  pub(super) async fn answer_send_message(
    &self,
    conversation: ConversationId,
    request: &SendMessageRequest,
  ) -> Result<MessageResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, request.device_id)?;
      if state.refuses_posts_in.contains(&conversation) {
        return Err(ApiError::Status {
          status: 403,
          maybe_body: None,
          maybe_retry_after: None,
        });
      }
      let existing = state
        .member_conversation(conversation, me)?
        .messages
        .iter()
        .find(|message| {
          message.client_message_id == request.client_message_id && message.sender_user_id == me
        })
        .cloned();
      // Idempotent retries: the same client message ID returns the stored message.
      if let Some(message) = existing {
        return Ok(message);
      }
      let id = match state.maybe_forced_message_id.take() {
        Some(id) => id,
        None => state.next_id(),
      };
      let message = MessageResponse {
        id,
        client_message_id: request.client_message_id,
        conversation_id: conversation,
        sender_user_id: me,
        sender_device_id: request.device_id,
        maybe_thread_id: request.maybe_thread_id,
        mentioned_user_ids: request.mentioned_user_ids.clone(),
        is_urgent: request.is_urgent,
        content_key_id: request.content_key_id.clone(),
        ciphertext: request.ciphertext.clone(),
      };
      if state.dropping_messages_of.contains(&me) {
        return Ok(message);
      }
      let entry = state.member_conversation_mut(conversation, me)?;
      // A withdrawal of an own message removes it, as the real server does without a legal hold
      // (data-export.md §4.2; holds are tested against the real server).
      if let Some(target) = request.maybe_deletes {
        entry
          .messages
          .retain(|stored| !(stored.client_message_id == target && stored.sender_user_id == me));
      }
      entry.messages.push(message.clone());
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      state.publish(
        members,
        &GatewayEvent::MessageCreate {
          message: message.clone(),
        },
      );
      if let Some(thread) = message.maybe_thread_id {
        let followers: HashSet<UserId> = state
          .thread_participants(conversation, thread)
          .into_iter()
          .collect();
        state.announce_thread(conversation, thread, followers);
      }
      if state.send_answers_to_lose > 0 {
        state.send_answers_to_lose -= 1;
        return Err(ApiError::Network("fake answer lost".into()));
      }
      Ok(message)
    })
  }

  pub(super) async fn answer_list_messages(
    &self,
    conversation: ConversationId,
    query: &ListMessagesQuery,
  ) -> Result<ListMessagesResponse, ApiError> {
    self.with(|state, me| {
      let lists = state.message_lists.entry(me).or_default();
      *lists += 1;
      let lists = *lists;
      if state.message_list_cuts.get(&me).is_some_and(|cut| lists > *cut) {
        return Err(ApiError::Network("fake server: message lists cut".into()));
      }
      let limit = query
        .maybe_limit
        .map_or(PAGE_SIZE, |limit| limit as usize)
        .clamp(1, PAGE_SIZE);
      if state.forbidden_histories.contains(&conversation) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "history not allowed"));
      }
      let messages = &state.member_conversation(conversation, me)?.messages;
      let selected: Vec<MessageResponse> = match (query.maybe_before, query.maybe_after) {
        (_, Some(after)) => messages
          .iter()
          .filter(|message| message.id > after)
          .take(limit + 1)
          .cloned()
          .collect(),
        (maybe_before, None) => {
          let older: Vec<&MessageResponse> = messages
            .iter()
            .filter(|message| maybe_before.is_none_or(|before| message.id < before))
            .collect();
          let start = older.len().saturating_sub(limit + 1);
          older[start..]
            .iter()
            .rev()
            .map(|message| (*message).clone())
            .collect()
        },
      };
      let has_more = selected.len() > limit;
      let mut page: Vec<MessageResponse> = selected.into_iter().take(limit).collect();
      page.sort_by_key(|message| message.id);
      Ok(ListMessagesResponse {
        messages: page,
        has_more,
      })
    })
  }

  pub(super) async fn answer_post_mls_commit(
    &self,
    conversation: ConversationId,
    request: &PostMlsCommitRequest,
  ) -> Result<PostMlsCommitResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, request.device_id)?;
      if state.dropping_commits.remove(&me) {
        return Err(ApiError::Network("fake server: commit lost on the way".into()));
      }
      let current_epoch = state.member_conversation(conversation, me)?.epoch;
      if request.epoch != current_epoch {
        return Err(ApiError::status(
          409,
          ErrorCode::EpochConflict,
          format!("the group is in epoch {current_epoch}"),
        ));
      }
      let commit_id = state.next_id();
      let commit = MlsMessageResponse {
        id: commit_id,
        conversation_id: conversation,
        epoch: request.epoch,
        kind: MlsMessageKind::Commit,
        sender_device_id: request.device_id,
        maybe_recipient_device_id: None,
        payload: request.commit.clone(),
      };
      let mut welcomes = Vec::new();
      for welcome in &request.welcomes {
        let owner = state.devices.get(&welcome.device_id).map(|device| device.user);
        let id = state.next_id();
        welcomes.push((
          owner,
          MlsMessageResponse {
            id,
            conversation_id: conversation,
            epoch: request.epoch + 1,
            kind: MlsMessageKind::Welcome,
            sender_device_id: request.device_id,
            maybe_recipient_device_id: Some(welcome.device_id),
            payload: welcome.welcome.clone(),
          },
        ));
      }
      let entry = state.member_conversation_mut(conversation, me)?;
      // Like the server: a roles commit's signed change goes into a channel's chain under the
      // hint's version, beside any other commit's of that version (e2ee.md §4.6.2).
      let is_channel = entry.response.kind == ConversationKind::Channel;
      if let Some(hint) = &request.maybe_strict
        && let Some(change) = &hint.maybe_change
        && is_channel
      {
        entry.strict_changes.push(StrictChainChange {
          version: hint.version,
          commit: commit_id,
          change: change.clone(),
        });
        entry
          .strict_changes
          .sort_by_key(|link| (link.version, link.commit));
      }
      entry.epoch += 1;
      entry.mls.push(commit.clone());
      let new_epoch = entry.epoch;
      if let Some(group_info) = &request.maybe_group_info {
        entry.maybe_group_info = Some((new_epoch, group_info.clone()));
      }
      // Like the server: a roles commit's strict hint, stored with it (e2ee.md §4.6.2).
      let is_hinted = request.maybe_strict.is_some();
      if let Some(hint) = &request.maybe_strict {
        entry.response.maybe_strict = Some(StrictChannelHint {
          maybe_change: None,
          ..hint.clone()
        });
      }
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      if is_hinted {
        state.publish(
          members.iter().copied(),
          &GatewayEvent::ConversationUpdate {
            conversation_id: conversation,
          },
        );
      }
      let garbled_for: Vec<UserId> = state.garbling_next_commit_for.drain().collect();
      for user in &garbled_for {
        state.garbled_entries.entry(*user).or_default().insert(commit_id);
      }
      let (garbled, plain): (Vec<UserId>, Vec<UserId>) =
        members.into_iter().partition(|user| garbled_for.contains(user));
      state.publish(
        plain,
        &GatewayEvent::MlsMessage {
          message: commit.clone(),
        },
      );
      state.publish(
        garbled,
        &GatewayEvent::MlsMessage {
          message: garble(commit.clone()),
        },
      );
      for (maybe_owner, welcome) in welcomes {
        state.welcomes.push(welcome.clone());
        if let Some(owner) = maybe_owner {
          state.publish([owner], &GatewayEvent::MlsMessage { message: welcome });
        }
      }
      if state.losing_commit_answers.remove(&me) {
        return Err(ApiError::Network("fake server: the answer was lost".into()));
      }
      Ok(PostMlsCommitResponse { new_epoch, commit })
    })
  }

  /// Like the server's rewind (e2ee.md §4.6.2, D4): a channel admin or workspace admin who is a
  /// member; the commits from `request.epoch` on and every later entry go, then the commit is
  /// taken for that epoch.
  pub(super) async fn answer_rewind_mls(
    &self,
    conversation: ConversationId,
    request: &PostMlsCommitRequest,
  ) -> Result<PostMlsCommitResponse, ApiError> {
    self.with(|state, me| {
      let is_instance_admin = state.admins.contains(&me);
      let entry = state.member_conversation_mut(conversation, me)?;
      let is_channel_admin = entry
        .members
        .get(&me)
        .is_some_and(|(own, _)| *own == ChannelRole::Admin);
      if !is_channel_admin && !is_instance_admin {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "missing permission manage_channel_roles",
        ));
      }
      // Like the server: only while the refused commit it names still holds the epoch.
      let is_replaced_gone = request.maybe_replaces.is_some_and(|replaced| {
        request.epoch < entry.epoch
          && !entry.mls.iter().any(|message| {
            message.id == replaced && message.epoch == request.epoch && message.kind == MlsMessageKind::Commit
          })
      });
      if request.epoch > entry.epoch || is_replaced_gone {
        let current_epoch = entry.epoch;
        return Err(ApiError::status(
          409,
          ErrorCode::EpochConflict,
          format!("the group is in epoch {current_epoch}"),
        ));
      }
      let epoch = request.epoch;
      entry.mls.retain(|message| {
        message.epoch < epoch || (message.epoch == epoch && message.kind != MlsMessageKind::Commit)
      });
      // The chain loses what the dropped commits carried, as the server's cascade does.
      let kept: HashSet<MlsMessageId> = entry.mls.iter().map(|message| message.id).collect();
      entry.strict_changes.retain(|link| kept.contains(&link.commit));
      entry.epoch = epoch;
      if entry
        .maybe_group_info
        .as_ref()
        .is_some_and(|(info_epoch, _)| *info_epoch > epoch)
      {
        entry.maybe_group_info = None;
      }
      state.rewinds.push((conversation, epoch));
      Ok(())
    })?;
    self.post_mls_commit(conversation, request).await
  }

  pub(super) async fn answer_post_mls_message(
    &self,
    conversation: ConversationId,
    request: &PostMlsMessageRequest,
  ) -> Result<MlsMessageResponse, ApiError> {
    let maybe_cut = match request.kind {
      MlsMessageKind::Proposal => {
        let mut state = self.server.lock();
        if state.holding_proposal_of.remove(&self.user) {
          return Ok(self.hold(&mut state, conversation, request));
        }
        state.proposal_cuts.remove(&self.user)
      },
      MlsMessageKind::Application => {
        let mut state = self.server.lock();
        if state.holding_application_of.remove(&self.user) {
          return Ok(self.hold(&mut state, conversation, request));
        }
        state.application_cuts.remove(&self.user)
      },
      _ => None,
    };
    match maybe_cut {
      None => self.post_mls_message_now(conversation, request),
      Some(NetworkCut::BeforeRequest) => Err(ApiError::Network("fake server: never sent".into())),
      Some(NetworkCut::ResponseLost) => {
        // Deliberately ignored: the client never learns the outcome.
        let _ = self.post_mls_message_now(conversation, request);
        Err(ApiError::Network("fake server: answer lost".into()))
      },
    }
  }

  pub(super) async fn answer_list_mls_messages(
    &self,
    conversation: ConversationId,
    query: &ListMlsMessagesQuery,
  ) -> Result<ListMlsMessagesResponse, ApiError> {
    self.with(|state, me| {
      if state.queue_refused_to.contains(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "only members can read the group's messages",
        ));
      }
      let entry = state.member_conversation(conversation, me)?;
      let floor = entry.members.get(&me).map_or(0, |(_, floor)| *floor);
      let maybe_garbled = state.garbled_entries.get(&me);
      let visible = entry
        .mls
        .iter()
        .filter(|message| {
          message.id.snowflake().get() > floor && query.maybe_after.is_none_or(|after| message.id > after)
        })
        .map(|message| match maybe_garbled {
          Some(garbled) if garbled.contains(&message.id) => garble(message.clone()),
          _ => message.clone(),
        });
      Ok(page(visible.collect(), query.maybe_limit, entry.epoch))
    })
  }

  /// Like the server: members, and instance admins outside the group; with `after`, a page of the
  /// chain (or what a hostile server shows instead, `show_strict_chain`).
  pub(super) async fn answer_mls_strict_hint(
    &self,
    conversation: ConversationId,
    query: &MlsStrictHintQuery,
  ) -> Result<teamcraft_proto::MlsStrictHintResponse, ApiError> {
    self.with(|state, me| {
      let is_admin = state.admins.contains(&me);
      if query.maybe_after.is_some() && state.failing_strict_chain_reads > 0 {
        state.failing_strict_chain_reads -= 1;
        return Err(ApiError::Network("fake server: the chain's read was lost".into()));
      }
      let maybe_shown = state.shown_strict_chains.get(&conversation).cloned();
      let paging = state.strict_chain_paging;
      let entry = state.conversation(conversation)?;
      if !entry.members.contains_key(&me) && !is_admin {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "missing permission manage_members",
        ));
      }
      let (changes, has_more) = match query.maybe_after {
        Some(after) => {
          let chain = maybe_shown.unwrap_or_else(|| entry.strict_changes.clone());
          let cursor = (after, query.maybe_after_commit);
          let mut later: Vec<StrictChainChange> = chain
            .into_iter()
            .filter(|link| {
              paging == StrictChainPaging::Stuck
                || match cursor {
                  (version, Some(commit)) => (link.version, link.commit) > (version, commit),
                  (version, None) => link.version > version,
                }
            })
            .collect();
          let has_more = match paging {
            StrictChainPaging::Honest => later.len() > MAX_STRICT_CHANGES_PAGE,
            StrictChainPaging::Stuck => true,
            StrictChainPaging::EndsEarly => false,
          };
          later.truncate(MAX_STRICT_CHANGES_PAGE);
          (later, has_more)
        },
        None => (Vec::new(), false),
      };
      // The hint never shows the change, as the server's.
      let maybe_strict = entry.response.maybe_strict.clone().map(|hint| StrictChannelHint {
        maybe_change: None,
        ..hint
      });
      Ok(teamcraft_proto::MlsStrictHintResponse {
        epoch: entry.epoch,
        maybe_strict,
        changes,
        has_more,
      })
    })
  }

  pub(super) async fn answer_mls_group_info(
    &self,
    conversation: ConversationId,
  ) -> Result<teamcraft_proto::MlsGroupInfoResponse, ApiError> {
    self.with(|state, me| {
      if let Some(forced) = state.forced_group_infos.get(&conversation) {
        return Ok(forced.clone());
      }
      if let Some(hidden) = state.hidden_group_info_reads.get_mut(&conversation)
        && *hidden > 0
      {
        *hidden -= 1;
        return Err(ApiError::status(
          404,
          ErrorCode::MlsGroupInfoNotFound,
          "no group information for the current epoch",
        ));
      }
      let entry = state.member_conversation(conversation, me)?;
      match &entry.maybe_group_info {
        Some((epoch, group_info)) if *epoch == entry.epoch => Ok(teamcraft_proto::MlsGroupInfoResponse {
          epoch: *epoch,
          group_info: group_info.clone(),
        }),
        _ => Err(ApiError::status(
          404,
          ErrorCode::MlsGroupInfoNotFound,
          "no group information for the current epoch",
        )),
      }
    })
  }

  pub(super) async fn answer_put_mls_group_info(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::PutMlsGroupInfoRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, request.device_id)?;
      let entry = state.member_conversation_mut(conversation, me)?;
      if request.epoch != entry.epoch {
        return Err(ApiError::status(
          409,
          ErrorCode::EpochConflict,
          format!("the group is in epoch {}", entry.epoch),
        ));
      }
      // Like the server: a meeting chat's first information comes from the organizer's devices only.
      if request.epoch == 0
        && entry.response.kind == ConversationKind::Meeting
        && entry.response.maybe_organizer_user_id != Some(me)
      {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "only the organizer publishes a meeting chat's first group information",
        ));
      }
      // At epoch 0 the first information wins (two founders' groups differ), unless the
      // organizer replaces it.
      if request.epoch == 0
        && !request.is_replacement
        && entry
          .maybe_group_info
          .as_ref()
          .is_some_and(|(_, stored)| *stored != request.group_info)
      {
        return Err(ApiError::status(
          409,
          ErrorCode::EpochConflict,
          "another group information holds epoch 0",
        ));
      }
      entry.maybe_group_info = Some((request.epoch, request.group_info.clone()));
      Ok(())
    })
  }

  pub(super) async fn answer_list_welcomes(
    &self,
    device: DeviceId,
    query: &ListMlsMessagesQuery,
  ) -> Result<ListMlsMessagesResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, device)?;
      let visible = state.welcomes.iter().filter(|welcome| {
        welcome.maybe_recipient_device_id == Some(device)
          && query.maybe_after.is_none_or(|after| welcome.id > after)
      });
      Ok(page(visible.cloned().collect(), query.maybe_limit, 0))
    })
  }

  pub(super) async fn answer_set_message_pinned(
    &self,
    conversation: ConversationId,
    message: MessageId,
    is_pinned: bool,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let entry = state.member_conversation_mut(conversation, me)?;
      if !entry.messages.iter().any(|stored| stored.id == message) {
        return Err(ApiError::status(
          400,
          ErrorCode::InvalidRequest,
          "unknown message",
        ));
      }
      if is_pinned {
        entry.pinned.insert(message);
      } else {
        entry.pinned.remove(&message);
      }
      Ok(())
    })
  }

  pub(super) async fn answer_open_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
    request: &teamcraft_proto::OpenBallotBoxRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let entry = state.member_conversation_mut(conversation, me)?;
      let sender = entry
        .messages
        .iter()
        .find(|stored| stored.id == message)
        .map(|stored| stored.sender_user_id)
        .ok_or_else(|| ApiError::status(400, ErrorCode::InvalidRequest, "unknown message"))?;
      if sender != me {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "not the poll's sender",
        ));
      }
      if entry.ballot_boxes.contains_key(&message) {
        return Ok(());
      }
      entry.ballot_boxes.insert(
        message,
        FakeBallotBox {
          creator: me,
          maybe_closes_at_ms: request.maybe_closes_at_ms,
          is_closed: false,
          by_voter: BTreeMap::new(),
          anonymous: Vec::new(),
        },
      );
      state.announce_ballot_box(conversation, message);
      Ok(())
    })
  }

  pub(super) async fn answer_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    self.with(|state, me| state.ballot_box_response(conversation, message, me))
  }

  pub(super) async fn answer_set_ballot(
    &self,
    conversation: ConversationId,
    message: MessageId,
    maybe_request: Option<&teamcraft_proto::CastBallotRequest>,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    self.with(|state, me| {
      let now_ms = state.now_ms();
      let ballot_box = state.ballot_box_mut(conversation, message, me, now_ms)?;
      if ballot_box.is_closed {
        return Err(ApiError::status(409, ErrorCode::PollClosed, "the poll is closed"));
      }
      match maybe_request {
        Some(request) => ballot_box.by_voter.insert(me, request.ballot.clone()),
        None => ballot_box.by_voter.remove(&me),
      };
      state.announce_ballot_box(conversation, message);
      state.ballot_box_response(conversation, message, me)
    })
  }

  pub(super) async fn answer_close_ballot_box(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    self.with(|state, me| {
      let now_ms = state.now_ms();
      let ballot_box = state.ballot_box_mut(conversation, message, me, now_ms)?;
      if ballot_box.creator != me {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "not the poll's sender",
        ));
      }
      ballot_box.close();
      state.announce_ballot_box(conversation, message);
      state.ballot_box_response(conversation, message, me)
    })
  }

  /// Like the server: the sender and the acknowledging user's devices hear about it.
  pub(super) async fn answer_acknowledge_message(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let sender = state
        .member_conversation(conversation, me)?
        .messages
        .iter()
        .find(|stored| stored.id == message)
        .map(|stored| stored.sender_user_id)
        .ok_or_else(|| ApiError::status(400, ErrorCode::InvalidRequest, "unknown message"))?;
      state.publish(
        [sender, me],
        &GatewayEvent::MessageAck {
          conversation_id: conversation,
          message_id: message,
          user_id: me,
        },
      );
      Ok(())
    })
  }

  pub(super) async fn answer_list_threads(
    &self,
    query: &ListThreadsQuery,
  ) -> Result<ListThreadsResponse, ApiError> {
    self.with(|state, me| {
      state.thread_list_reads += 1;
      let mut threads: Vec<ThreadSummary> = state
        .conversations
        .values()
        .filter(|conversation| conversation.members.contains_key(&me))
        .flat_map(|conversation| conversation.threads(me))
        .collect();
      threads
        .sort_by_key(|summary| std::cmp::Reverse(summary.maybe_last_reply.as_ref().map(|reply| reply.id)));
      let limit = query.maybe_limit.map_or(PAGE_SIZE, |limit| limit as usize);
      let has_more = threads.len() > limit;
      threads.truncate(limit);
      Ok(ListThreadsResponse { threads, has_more })
    })
  }

  /// Like the server: the newest message and MLS entry of each of the user's conversations (from
  /// the join on), and digests of the member lists as `list_members` and `list_space_members`
  /// would answer them.
  pub(super) async fn answer_sync_heads(&self) -> Result<SyncHeadsResponse, ApiError> {
    let spaces = self.with(|state, me| {
      if state.lacks_sync_heads {
        return Err(ApiError::Status {
          status: 404,
          maybe_body: None,
          maybe_retry_after: None,
        });
      }
      let _ = me;
      state.default_space_entry();
      Ok(
        state
          .spaces
          .values()
          .filter(|space| space.maybe_my_role.is_some())
          .map(|space| space.id)
          .collect::<Vec<_>>(),
      )
    })?;
    let mut space_heads = Vec::new();
    for space in spaces {
      let answer = self.server.lock().space_members_answer(space);
      if let Ok(members) = answer {
        space_heads.push(SpaceHead {
          space_id: space,
          members_digest: fake_digest(&members),
        });
      }
    }
    let conversations: Vec<(ConversationId, Option<MessageId>, Option<MlsMessageId>)> =
      self.with(|state, me| {
        Ok(
          state
            .conversations
            .values()
            .filter_map(|entry| {
              let (_, floor) = entry.members.get(&me)?;
              let maybe_last_mls = entry
                .mls
                .iter()
                .filter(|message| message.id.snowflake().get() > *floor)
                .map(|message| message.id)
                .max();
              let maybe_last_message = entry.messages.iter().map(|message| message.id).max();
              Some((entry.response.id, maybe_last_message, maybe_last_mls))
            })
            .collect(),
        )
      })?;
    let mut heads = Vec::new();
    for (conversation, maybe_last_message_id, maybe_last_mls_message_id) in conversations {
      let mut state = self.server.lock();
      // An unreadable list never matches, so the client reads it (and fails) every time.
      let members_digest = match state.members_answer(conversation, self.user) {
        Ok(members) => fake_digest(&members),
        Err(_) => format!("unreadable-{}", state.next_id::<MessageId>()),
      };
      drop(state);
      heads.push(ConversationHead {
        conversation_id: conversation,
        maybe_last_message_id,
        maybe_last_mls_message_id,
        members_digest,
      });
    }
    Ok(SyncHeadsResponse {
      conversations: heads,
      spaces: space_heads,
    })
  }

  /// The fake doesn't track read positions: nothing is unread unless a test set it.
  pub(super) async fn answer_unread(&self) -> Result<UnreadResponse, ApiError> {
    self.with(|state, me| {
      Ok(state.unread.get(&me).cloned().unwrap_or(UnreadResponse {
        conversations: Vec::new(),
        unread_thread_count: 0,
        thread_mention_count: 0,
        maybe_max_counted: None,
        maybe_counted_through: None,
      }))
    })
  }

  /// Like the server: only in DMs and group DMs, the others' positions, and nothing for (or about)
  /// members who turned receipts off.
  pub(super) async fn answer_read_receipts(
    &self,
    conversation: ConversationId,
  ) -> Result<teamcraft_proto::ReadReceiptsResponse, ApiError> {
    self.with(|state, me| {
      let found = state.member_conversation(conversation, me)?;
      let sends_receipts = |user: &UserId| {
        state
          .notification_settings
          .get(user)
          .is_none_or(|settings| settings.send_read_receipts)
      };
      let has_receipts = matches!(
        found.response.kind,
        ConversationKind::Dm | ConversationKind::Group
      );
      let receipts = if has_receipts && sends_receipts(&me) {
        found
          .read_positions
          .iter()
          .filter(|(user, _)| **user != me && sends_receipts(user))
          .map(|(user, message)| teamcraft_proto::ReadReceipt {
            user_id: *user,
            message_id: *message,
          })
          .collect()
      } else {
        Vec::new()
      };
      let maybe_delivered_up_to = if has_receipts {
        state.delivered_to_others(conversation, me)
      } else {
        None
      };
      Ok(teamcraft_proto::ReadReceiptsResponse {
        conversation_id: conversation,
        receipts,
        maybe_delivered_up_to,
      })
    })
  }

  pub(super) async fn answer_schedule_message(
    &self,
    conversation: ConversationId,
    request: &ScheduleMessageRequest,
  ) -> Result<ScheduledMessageResponse, ApiError> {
    self.with(|state, me| {
      let current_epoch = state.member_conversation(conversation, me)?.epoch;
      if request.sealed.mls_epoch != current_epoch {
        return Err(ApiError::status(
          409,
          ErrorCode::EpochConflict,
          format!("the group is in epoch {current_epoch}"),
        ));
      }
      if request.due_at.0 <= state.now_ms() {
        return Err(ApiError::status(
          400,
          ErrorCode::ScheduledTimeInvalid,
          "the time has passed",
        ));
      }
      if let Some((_, found)) = state.scheduled.iter().find(|(owner, entry)| {
        *owner == me
          && entry.conversation_id == conversation
          && entry.client_message_id == request.client_message_id
      }) {
        return Ok(found.clone());
      }
      let entry = ScheduledMessageResponse {
        id: {
          state.next_scheduled += 1;
          ScheduledMessageId::from_snowflake(
            Snowflake::new(state.next_scheduled)
              .map_err(|_| ApiError::status(500, ErrorCode::Internal, "no more scheduled IDs"))?,
          )
        },
        conversation_id: conversation,
        client_message_id: request.client_message_id,
        sender_device_id: request.sealed.device_id,
        maybe_thread_id: request.maybe_thread_id,
        content_key_id: request.sealed.content_key_id.clone(),
        ciphertext: request.sealed.ciphertext.clone(),
        mentioned_user_ids: request.sealed.mentioned_user_ids.clone(),
        is_urgent: request.sealed.is_urgent,
        is_channel_mention: request.sealed.is_channel_mention,
        mls_epoch: request.sealed.mls_epoch,
        due_at: request.due_at,
        version: 1,
        maybe_hold: None,
        maybe_removes_at: None,
        is_epoch_current: true,
      };
      state.scheduled.push((me, entry.clone()));
      state.publish([me], &GatewayEvent::ScheduledMessagesUpdate);
      Ok(entry)
    })
  }

  pub(super) async fn answer_list_scheduled_messages(
    &self,
  ) -> Result<ListScheduledMessagesResponse, ApiError> {
    self.with(|state, me| {
      let server_now = state.now_ms();
      let mut messages = Vec::new();
      for (owner, entry) in &state.scheduled {
        if *owner == me {
          let mut entry = entry.clone();
          entry.is_epoch_current = state
            .conversations
            .get(&entry.conversation_id)
            .is_some_and(|conversation| conversation.epoch == entry.mls_epoch);
          messages.push(entry);
        }
      }
      messages.sort_by_key(|entry| entry.due_at.0);
      Ok(ListScheduledMessagesResponse {
        messages,
        server_now: UnixMillis(server_now),
      })
    })
  }

  pub(super) async fn answer_update_scheduled_message(
    &self,
    id: ScheduledMessageId,
    request: &UpdateScheduledMessageRequest,
  ) -> Result<ScheduledMessageResponse, ApiError> {
    self.with(|state, me| {
      state.scheduled_update_attempts += 1;
      if let Some((status, code)) = state
        .next_scheduled_update_failure
        .take()
        .or_else(|| state.scheduled_update_failure.clone())
      {
        return Err(ApiError::status(status, code, "scripted"));
      }
      let conversation = state
        .scheduled
        .iter()
        .find(|(owner, entry)| *owner == me && entry.id == id)
        .map(|(_, entry)| entry.conversation_id)
        .ok_or_else(|| ApiError::status(404, ErrorCode::ScheduledMessageNotFound, "not held"))?;
      let current_epoch = state.member_conversation(conversation, me)?.epoch;
      if request
        .maybe_sealed
        .as_ref()
        .is_some_and(|sealed| sealed.mls_epoch != current_epoch)
      {
        return Err(ApiError::status(
          409,
          ErrorCode::EpochConflict,
          format!("the group is in epoch {current_epoch}"),
        ));
      }
      let Some((_, entry)) = state
        .scheduled
        .iter_mut()
        .find(|(owner, entry)| *owner == me && entry.id == id)
      else {
        return Err(ApiError::status(
          404,
          ErrorCode::ScheduledMessageNotFound,
          "not held",
        ));
      };
      if entry.version != request.expected_version {
        return Err(ApiError::status(
          409,
          ErrorCode::VersionConflict,
          "changed meanwhile",
        ));
      }
      entry.due_at = request.due_at;
      if let Some(sealed) = &request.maybe_sealed {
        entry.sender_device_id = sealed.device_id;
        entry.content_key_id = sealed.content_key_id.clone();
        entry.ciphertext = sealed.ciphertext.clone();
        entry.mentioned_user_ids = sealed.mentioned_user_ids.clone();
        entry.is_urgent = sealed.is_urgent;
        entry.mls_epoch = sealed.mls_epoch;
      }
      entry.version += 1;
      entry.maybe_hold = None;
      let updated = entry.clone();
      state.publish([me], &GatewayEvent::ScheduledMessagesUpdate);
      Ok(updated)
    })
  }

  pub(super) async fn answer_cancel_scheduled_message(&self, id: ScheduledMessageId) -> Result<(), ApiError> {
    self.with(|state, me| {
      let before = state.scheduled.len();
      state
        .scheduled
        .retain(|(owner, entry)| !(*owner == me && entry.id == id));
      if state.scheduled.len() == before {
        return Err(ApiError::status(
          404,
          ErrorCode::ScheduledMessageNotFound,
          "not held",
        ));
      }
      state.publish([me], &GatewayEvent::ScheduledMessagesUpdate);
      Ok(())
    })
  }

  pub(super) async fn answer_send_scheduled_message(
    &self,
    id: ScheduledMessageId,
  ) -> Result<SendScheduledMessageResponse, ApiError> {
    let entry = self.with(|state, me| {
      let entry = state
        .scheduled
        .iter()
        .find(|(owner, entry)| *owner == me && entry.id == id)
        .map(|(_, entry)| entry.clone())
        .ok_or_else(|| ApiError::status(404, ErrorCode::ScheduledMessageNotFound, "not held"))?;
      let current_epoch = state.member_conversation(entry.conversation_id, me)?.epoch;
      if entry.mls_epoch != current_epoch {
        return Err(ApiError::status(
          409,
          ErrorCode::EpochConflict,
          format!("the group is in epoch {current_epoch}"),
        ));
      }
      state.scheduled.retain(|(_, held)| held.id != id);
      Ok(entry)
    })?;
    let message = self
      .send_message(entry.conversation_id, &sent_request(&entry))
      .await?;
    self.with(|state, me| {
      state.publish([me], &GatewayEvent::ScheduledMessagesUpdate);
      Ok(())
    })?;
    Ok(SendScheduledMessageResponse { message })
  }
}

impl State {
  /// Authors of a thread's root and replies: the users following it.
  /// Like the server: each user's devices get their standing in the thread.
  pub(super) fn announce_thread(
    &mut self,
    conversation: ConversationId,
    thread: ThreadId,
    users: impl IntoIterator<Item = UserId>,
  ) {
    for user in users {
      let maybe_summary = self.conversations.get(&conversation).and_then(|entry| {
        entry
          .threads(user)
          .into_iter()
          .find(|summary| summary.thread_id == thread)
      });
      let state = maybe_summary.map_or(ThreadFollowState::Unfollowed, |summary| {
        ThreadFollowState::Following(ThreadCounts {
          follow_reason: summary.follow_reason,
          reply_count: summary.reply_count,
          unread_count: summary.unread_count,
          mention_count: summary.mention_count,
          maybe_last_reply_id: summary.maybe_last_reply.map(|reply| reply.id),
          maybe_last_read: summary.maybe_last_read,
        })
      });
      self.publish(
        [user],
        &GatewayEvent::ThreadUpdate {
          conversation_id: conversation,
          thread_id: thread,
          state,
        },
      );
    }
  }

  pub(super) fn thread_participants(&self, conversation: ConversationId, thread: ThreadId) -> Vec<UserId> {
    self
      .conversations
      .get(&conversation)
      .map(|entry| {
        entry
          .messages
          .iter()
          .filter(|message| message.maybe_thread_id == Some(thread) || is_root(message, thread))
          .map(|message| message.sender_user_id)
          .collect()
      })
      .unwrap_or_default()
  }

  /// Like the server: a member's position moves forward, and the others whose aggregate moved hear
  /// of it. Only DMs and group DMs, only for members who share delivery.
  pub(super) fn note_delivered(&mut self, conversation: ConversationId, user: UserId, message: MessageId) {
    let Some(entry) = self.conversations.get(&conversation) else {
      return;
    };
    if !entry.members.contains_key(&user)
      || !matches!(
        entry.response.kind,
        ConversationKind::Dm | ConversationKind::Group
      )
      || !self.shares_delivery(user)
      || entry
        .delivered_positions
        .get(&user)
        .is_some_and(|known| *known >= message)
    {
      return;
    }
    let viewers: Vec<UserId> = entry
      .members
      .keys()
      .copied()
      .filter(|member| *member != user)
      .collect();
    let before: Vec<Option<MessageId>> = viewers
      .iter()
      .map(|viewer| self.delivered_to_others(conversation, *viewer))
      .collect();
    if let Some(entry) = self.conversations.get_mut(&conversation) {
      entry.delivered_positions.insert(user, message);
    }
    for (viewer, maybe_before) in viewers.into_iter().zip(before) {
      let maybe_now = self.delivered_to_others(conversation, viewer);
      if let Some(message_id) = maybe_now
        && maybe_now != maybe_before
      {
        self.publish(
          [viewer],
          &GatewayEvent::DeliveryUpdate {
            conversation_id: conversation,
            message_id,
          },
        );
      }
    }
  }

  /// The newest message all members but `viewer` stored, while all of them share delivery.
  pub(super) fn delivered_to_others(
    &self,
    conversation: ConversationId,
    viewer: UserId,
  ) -> Option<MessageId> {
    let entry = self.conversations.get(&conversation)?;
    if !self.shares_delivery(viewer) {
      return None;
    }
    let mut lowest = None;
    for member in entry.members.keys().filter(|member| **member != viewer) {
      if !self.shares_delivery(*member) {
        return None;
      }
      let delivered = *entry.delivered_positions.get(member)?;
      lowest = Some(lowest.map_or(delivered, |lowest: MessageId| lowest.min(delivered)));
    }
    lowest
  }

  pub(super) fn shares_delivery(&self, user: UserId) -> bool {
    self
      .notification_settings
      .get(&user)
      .and_then(|settings| settings.maybe_send_delivery_receipts)
      .unwrap_or(true)
  }

  /// The open or closed box of the poll `message`, closed first when its time passed at `now_ms`.
  pub(super) fn ballot_box_mut(
    &mut self,
    conversation: ConversationId,
    message: MessageId,
    me: UserId,
    now_ms: i64,
  ) -> Result<&mut FakeBallotBox, ApiError> {
    let ballot_box = self
      .member_conversation_mut(conversation, me)?
      .ballot_boxes
      .get_mut(&message)
      .ok_or_else(|| ApiError::status(404, ErrorCode::BallotBoxNotFound, "no ballot box"))?;
    if ballot_box
      .maybe_closes_at_ms
      .is_some_and(|closes_at| closes_at <= now_ms)
    {
      ballot_box.close();
    }
    Ok(ballot_box)
  }

  pub(super) fn ballot_box_response(
    &mut self,
    conversation: ConversationId,
    message: MessageId,
    me: UserId,
  ) -> Result<teamcraft_proto::BallotBoxResponse, ApiError> {
    let now_ms = self.now_ms();
    let ballot_box = self.ballot_box_mut(conversation, message, me, now_ms)?;
    let mut ballots: Vec<Base64Bytes> = Vec::new();
    if ballot_box.is_closed {
      ballots.clone_from(&ballot_box.anonymous);
      ballots.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
    }
    Ok(teamcraft_proto::BallotBoxResponse {
      ballot_count: u32::try_from(ballot_box.by_voter.len() + ballot_box.anonymous.len()).unwrap_or(u32::MAX),
      is_closed: ballot_box.is_closed,
      maybe_closes_at_ms: ballot_box.maybe_closes_at_ms,
      maybe_mine: ballot_box.by_voter.get(&me).cloned(),
      ballots,
    })
  }

  pub(super) fn announce_ballot_box(&mut self, conversation: ConversationId, message: MessageId) {
    let Ok(found) = self.conversation(conversation) else {
      return;
    };
    let Some(ballot_box) = found.ballot_boxes.get(&message) else {
      return;
    };
    let event = GatewayEvent::BallotBoxChanged {
      conversation_id: conversation,
      message_id: message,
      ballot_count: u32::try_from(ballot_box.by_voter.len() + ballot_box.anonymous.len()).unwrap_or(u32::MAX),
      is_closed: ballot_box.is_closed,
    };
    let members: Vec<UserId> = found.members.keys().copied().collect();
    self.publish(members, &event);
  }
}

/// An MLS entry with its payload broken, as one client gets it ([`FakeServer::garble_next_commit_for`]).
pub(super) fn garble(mut message: MlsMessageResponse) -> MlsMessageResponse {
  let mut payload = message.payload.into_vec();
  if let Some(last) = payload.last_mut() {
    *last ^= 0xff;
  }
  message.payload = Base64Bytes::new(payload);
  message
}
