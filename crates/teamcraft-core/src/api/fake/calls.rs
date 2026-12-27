//! The fake server's calls and meetings.

use teamcraft_proto::{
  Base64Bytes, CallId, CallJoinTokenResponse, CallProbeTicketResponse, CallRosterEntry, CallStateResponse,
  ChannelRole, ConversationId, ConversationKind, CreateCallJoinTokenRequest, CreateCallProbeTicketRequest,
  CreateInstantMeetingRequest, DeclineCallRequest, DeviceId, ErrorCode, GatewayEvent, HistoryPolicy, Id,
  MeetingAdmittersResponse, MeetingHostsResponse, MeetingKind, MeetingResponse, MeetingStatus,
  MoveCallRequest, PutMeetingAdmittersRequest, PutMeetingHostsRequest, UnixMillis, UserId,
};

use super::{FakeServer, FakeServerApi, PAGE_SIZE, State};
use crate::api::ApiError;

impl FakeServer {
  /// Grants a user the server-side admin permissions (adding people to channels they're not in,
  /// posting admin proposals).
  /// Adds a call to the history that `list_call_history` serves to everybody (newest added first).
  pub fn add_call_history(&self, entry: teamcraft_proto::CallHistoryEntry) {
    let mut state = self.lock();
    state.call_history.insert(0, entry);
  }

  /// A meeting's chat as the server creates it with the meeting (docs/meetings.md): the organizer
  /// is admin, the invitees are members, and no client has founded its encryption group.
  pub fn create_meeting_chat(&self, organizer: UserId, invitees: &[UserId]) -> ConversationId {
    let mut state = self.lock();
    let mut members = invitees.to_vec();
    members.push(organizer);
    let id = state.create_conversation(
      ConversationKind::Meeting,
      None,
      Some("Meeting".to_owned()),
      HistoryPolicy::Full,
      &members,
    );
    if let Some(conversation) = state.conversations.get_mut(&id)
      && let Some(entry) = conversation.members.get_mut(&organizer)
    {
      entry.0 = ChannelRole::Admin;
    }
    let meeting: teamcraft_proto::MeetingId = state.next_id();
    if let Some(conversation) = state.conversations.get_mut(&id) {
      conversation.response.maybe_organizer_user_id = Some(organizer);
      conversation.response.maybe_meeting_id = Some(meeting);
    }
    state.publish(members, &GatewayEvent::ConversationUpdate { conversation_id: id });
    id
  }

  /// What `GET /meetings` lists from now on, for every user, with a `meeting_update` to all users.
  pub fn set_listed_meetings(&self, meetings: Vec<MeetingResponse>) {
    let mut state = self.lock();
    let ids: Vec<teamcraft_proto::MeetingId> = meetings.iter().map(|meeting| meeting.id).collect();
    state.listed_meetings = meetings;
    let users: Vec<UserId> = state.users.keys().copied().collect();
    for meeting_id in ids {
      state.publish(users.clone(), &GatewayEvent::MeetingUpdate { meeting_id });
    }
  }

  /// The answers given through `PUT /meetings/{id}/rsvp`, in order.
  pub fn meeting_answers(&self) -> Vec<(teamcraft_proto::MeetingId, teamcraft_proto::RsvpStatus)> {
    self.lock().meeting_answers.clone()
  }

  /// The meeting a meeting chat belongs to, as the server names it.
  pub fn meeting_of_chat(&self, chat: ConversationId) -> Option<teamcraft_proto::MeetingId> {
    self
      .lock()
      .conversations
      .get(&chat)
      .and_then(|conversation| conversation.response.maybe_meeting_id)
  }

  /// The server names another organizer for a meeting chat, without any handover (a hostile
  /// server); that user may then publish the chat's admitters.
  pub fn set_organizer_of_chat(&self, chat: ConversationId, organizer: UserId) {
    if let Some(conversation) = self.lock().conversations.get_mut(&chat) {
      conversation.response.maybe_organizer_user_id = Some(organizer);
    }
  }

  /// The server names neither the meeting nor the organizer of a meeting chat (an older or a
  /// hostile server), or only drops the meeting with `keeps_organizer`.
  pub fn hide_meeting_of_chat(&self, chat: ConversationId, keeps_organizer: bool) {
    if let Some(conversation) = self.lock().conversations.get_mut(&chat) {
      conversation.response.maybe_meeting_id = None;
      if !keeps_organizer {
        conversation.response.maybe_organizer_user_id = None;
      }
    }
  }

  /// The server names another meeting for a meeting chat (a hostile server).
  /// The start and end the server answers the next instant meetings' creates with.
  pub fn set_instant_meeting_times(&self, starts_at_ms: i64, ends_at_ms: i64) {
    self.lock().maybe_instant_times = Some((starts_at_ms, ends_at_ms));
  }

  pub fn set_meeting_of_chat(&self, chat: ConversationId, meeting: teamcraft_proto::MeetingId) {
    if let Some(conversation) = self.lock().conversations.get_mut(&chat) {
      conversation.response.maybe_meeting_id = Some(meeting);
    }
  }

  /// The conversation's call ends: the next join token opens a new call with a new ID.
  pub fn end_call(&self, conversation: ConversationId) {
    let mut state = self.lock();
    state.calls.remove(&conversation);
    state.call_rosters.remove(&conversation);
  }

  /// The SFU reports that `device` of `user` joined the conversation's call: the first one starts it.
  /// Members hear `call_start` or `call_update`, as from the server.
  pub fn join_call(&self, conversation: ConversationId, user: UserId, device: DeviceId) {
    let mut state = self.lock();
    let call_id = match state.calls.get(&conversation) {
      Some(call_id) => *call_id,
      None => {
        let call_id = state.next_id();
        state.calls.insert(conversation, call_id);
        call_id
      },
    };
    let entry = CallRosterEntry {
      user_id: user,
      device_id: device,
    };
    let is_start = !state.call_rosters.contains_key(&conversation);
    let roster = state
      .call_rosters
      .entry(conversation)
      .or_insert_with(|| CallStateResponse {
        call_id,
        conversation_id: conversation,
        started_by: user,
        started_at: UnixMillis(0),
        is_ringing: false,
        participants: Vec::new(),
      });
    if roster.participants.contains(&entry) {
      return;
    }
    roster.participants.push(entry);
    let roster = roster.clone();
    let event = if is_start {
      GatewayEvent::CallStart {
        conversation_id: conversation,
        call_id,
        started_by: roster.started_by,
        started_at: roster.started_at,
        is_ringing: roster.is_ringing,
        participants: roster.participants,
      }
    } else {
      GatewayEvent::CallUpdate {
        conversation_id: conversation,
        call_id,
        is_ringing: roster.is_ringing,
        participants: roster.participants,
        maybe_ring_end: None,
      }
    };
    let members = state.member_ids(conversation);
    state.publish(members, &event);
  }

  /// The SFU reports that `device` of `user` left the conversation's call: exactly that device
  /// leaves the roster, the last one ends the call. Members hear `call_update` or `call_end`.
  pub fn leave_call(&self, conversation: ConversationId, user: UserId, device: DeviceId) {
    let mut state = self.lock();
    if let Some(event) = state.leave_call(conversation, user, device) {
      let members = state.member_ids(conversation);
      state.publish(members, &event);
    }
  }

  /// Like [`Self::leave_call`], but nobody hears of it: the event the server should have sent got
  /// lost (a server that restarted while it ended, a report it couldn't place).
  pub fn leave_call_unannounced(&self, conversation: ConversationId, user: UserId, device: DeviceId) {
    self.lock().leave_call(conversation, user, device);
  }

  /// The calls moved into a meeting so far, in order.
  pub fn call_moves(&self) -> Vec<(ConversationId, MoveCallRequest)> {
    self.lock().call_moves.clone()
  }

  /// A meeting chat's admitters as the server holds them (the encoded signed statement).
  pub fn meeting_admitters(&self, conversation: ConversationId) -> Option<Vec<u8>> {
    self.lock().meeting_admitters.get(&conversation).cloned()
  }

  /// Serves `statement` as the meeting chat's admitters from now on, whatever it holds: a hostile
  /// server swapping lists, or bringing back an older one.
  pub fn set_meeting_admitters(&self, conversation: ConversationId, statement: Vec<u8>) {
    self.lock().meeting_admitters.insert(conversation, statement);
  }

  /// The server withholds the meeting chat's admitters statement (answers 404).
  pub fn clear_meeting_admitters(&self, conversation: ConversationId) {
    self.lock().meeting_admitters.remove(&conversation);
  }

  /// A meeting chat's host lists as the server holds them (every handover and the newest).
  pub fn meeting_hosts(&self, conversation: ConversationId) -> Vec<Vec<u8>> {
    self
      .lock()
      .meeting_hosts
      .get(&conversation)
      .cloned()
      .unwrap_or_default()
  }

  /// Serves `statements` as the meeting chat's host lists from now on, whatever it holds: a hostile
  /// server adding, withholding or bringing back lists.
  pub fn set_meeting_hosts(&self, conversation: ConversationId, statements: Vec<Vec<u8>>) {
    self.lock().meeting_hosts.insert(conversation, statements);
  }
}

impl FakeServerApi {
  pub(super) async fn answer_list_call_history(
    &self,
    query: &teamcraft_proto::ListCallHistoryQuery,
  ) -> Result<teamcraft_proto::ListCallHistoryResponse, ApiError> {
    // The fake has no call membership: everybody sees every call of the history.
    self.with(|state, _| {
      let limit = query.maybe_limit.map_or(PAGE_SIZE, |limit| limit as usize);
      let mut calls: Vec<_> = state
        .call_history
        .iter()
        .filter(|call| query.maybe_before.is_none_or(|before| call.call_id < before))
        .cloned()
        .collect();
      let has_more = calls.len() > limit;
      calls.truncate(limit);
      Ok(teamcraft_proto::ListCallHistoryResponse { calls, has_more })
    })
  }

  /// The fake has no SFU to measure against.
  pub(super) async fn answer_create_call_probe_ticket(
    &self,
    _request: &CreateCallProbeTicketRequest,
  ) -> Result<CallProbeTicketResponse, ApiError> {
    Err(ApiError::status(503, ErrorCode::Unavailable, "no SFU"))
  }

  /// A placeholder token: the fake has no SFU, so nothing can join with it.
  pub(super) async fn answer_create_call_join_token(
    &self,
    conversation: ConversationId,
    request: &CreateCallJoinTokenRequest,
  ) -> Result<CallJoinTokenResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, request.device_id)?;
      if !state.conversations.contains_key(&conversation) {
        return Err(ApiError::status(
          404,
          ErrorCode::ChannelNotFound,
          "no such conversation",
        ));
      }
      let call_id = match state.calls.get(&conversation) {
        Some(call_id) => *call_id,
        None => {
          let call_id = state.next_id();
          state.calls.insert(conversation, call_id);
          call_id
        },
      };
      Ok(CallJoinTokenResponse {
        call_id,
        token: format!("fake:{conversation}"),
        sfu_url: "https://sfu.invalid/call".to_owned(),
        maybe_sfu_fallback_url: None,
        expires_at: UnixMillis(0),
        sfu_certificate_sha256: Vec::new(),
        ends_when_one_side_leaves: false,
      })
    })
  }

  /// A call some member's join token started; the fake keeps no participants.
  pub(super) async fn answer_running_call(
    &self,
    conversation: ConversationId,
  ) -> Result<Option<CallStateResponse>, ApiError> {
    self.with(|state, me| {
      Ok(state.calls.get(&conversation).map(|call_id| CallStateResponse {
        call_id: *call_id,
        conversation_id: conversation,
        started_by: me,
        started_at: UnixMillis(0),
        is_ringing: false,
        participants: Vec::new(),
      }))
    })
  }

  /// The rosters of the calls in the caller's conversations ([`FakeServer::join_call`]).
  pub(super) async fn answer_running_calls(&self) -> Result<Option<Vec<CallStateResponse>>, ApiError> {
    self.with(|state, me| {
      Ok(Some(
        state
          .call_rosters
          .values()
          .filter(|roster| {
            state
              .conversations
              .get(&roster.conversation_id)
              .is_some_and(|entry| entry.members.contains_key(&me))
          })
          .cloned()
          .collect(),
      ))
    })
  }

  /// A meeting chat like the server's (the caller is admin, the invitees members), without a
  /// calendar; a retry with the same key returns the same meeting.
  pub(super) async fn answer_create_instant_meeting(
    &self,
    request: &CreateInstantMeetingRequest,
  ) -> Result<MeetingResponse, ApiError> {
    self.with(|state, me| {
      if let Some(existing) = request
        .maybe_idempotency_key
        .as_ref()
        .and_then(|key| state.instant_meetings.get(key))
      {
        return Ok(existing.clone());
      }
      let mut members: Vec<UserId> = request
        .invitees
        .iter()
        .copied()
        .filter(|user| *user != me)
        .collect();
      members.push(me);
      let title = request
        .maybe_title
        .clone()
        .unwrap_or_else(|| "Instant meeting".to_owned());
      let conversation_id = state.create_conversation(
        ConversationKind::Meeting,
        None,
        Some(title.clone()),
        HistoryPolicy::Full,
        &members,
      );
      if let Some(conversation) = state.conversations.get_mut(&conversation_id)
        && let Some(entry) = conversation.members.get_mut(&me)
      {
        entry.0 = ChannelRole::Admin;
      }
      state.publish(members, &GatewayEvent::ConversationUpdate { conversation_id });
      let meeting = MeetingResponse {
        id: state.next_id(),
        title,
        maybe_description: None,
        starts_at: UnixMillis(state.maybe_instant_times.map_or(0, |(starts_at, _)| starts_at)),
        ends_at: UnixMillis(state.maybe_instant_times.map_or(0, |(_, ends_at)| ends_at)),
        kind: MeetingKind::Instant,
        status: MeetingStatus::Scheduled,
        has_lobby: true,
        organizer_user_id: me,
        conversation_id,
        maybe_space: None,
        join_url: format!("https://chat.example.com/meeting/{conversation_id}"),
        maybe_recurrence: None,
        is_occurrence_cancelled: false,
        is_occurrence_holiday: false,
        can_host_lobby: false,
        co_host_user_ids: Vec::new(),
        maybe_invited_space: None,
        maybe_space_answers: None,
        maybe_occurrence_of: None,
        attendees: Vec::new(),
        undelivered_invitations: Vec::new(),
      };
      if let Some(conversation) = state.conversations.get_mut(&conversation_id) {
        conversation.response.maybe_meeting_id = Some(meeting.id);
      }
      if let Some(key) = &request.maybe_idempotency_key {
        state.instant_meetings.insert(*key, meeting.clone());
      }
      Ok(meeting)
    })
  }

  /// Notes the cancellation; the fake keeps no calendar.
  pub(super) async fn answer_cancel_meeting(
    &self,
    meeting: teamcraft_proto::MeetingId,
  ) -> Result<(), ApiError> {
    self.with(|state, _| {
      state.cancelled_meetings.push(meeting);
      Ok(())
    })
  }

  pub(super) async fn answer_list_meetings(
    &self,
    _query: &teamcraft_proto::ListMeetingsQuery,
  ) -> Result<teamcraft_proto::ListMeetingsResponse, ApiError> {
    self.with(|state, _| {
      Ok(teamcraft_proto::ListMeetingsResponse {
        meetings: state.listed_meetings.clone(),
        maybe_server_now: None,
      })
    })
  }

  pub(super) async fn answer_set_meeting_rsvp(
    &self,
    meeting: teamcraft_proto::MeetingId,
    status: teamcraft_proto::RsvpStatus,
  ) -> Result<(), ApiError> {
    self.with(|state, _| {
      state.meeting_answers.push((meeting, status));
      Ok(())
    })
  }

  /// Like the server: the meeting chat's organizer publishes a statement for this chat, one with
  /// the same or an older sequence than the stored one is refused, and nothing is verified beyond
  /// the shape (the fake has no meetings table to check the meeting against).
  pub(super) async fn answer_put_meeting_admitters(
    &self,
    conversation: ConversationId,
    request: &PutMeetingAdmittersRequest,
  ) -> Result<(), ApiError> {
    use teamcraft_crypto::meeting_admitters::SignedMeetingAdmitters;
    let bytes = request.statement.as_slice().to_vec();
    let malformed = || ApiError::status(400, ErrorCode::InvalidRequest, "malformed admitters");
    let statement = SignedMeetingAdmitters::from_bytes(&bytes).map_err(|_| malformed())?;
    statement.check_shape().map_err(|_| malformed())?;
    if crate::convert::conversation_from_crypto(statement.unverified_conversation_id()).ok()
      != Some(conversation)
    {
      return Err(malformed());
    }
    self.with(|state, me| {
      let entry = state.member_conversation(conversation, me)?;
      if entry.response.maybe_organizer_user_id != Some(me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "only the organizer"));
      }
      if let Some(stored) = state.meeting_admitters.get(&conversation)
        && SignedMeetingAdmitters::from_bytes(stored)
          .is_ok_and(|stored| stored.unverified_sequence() >= statement.unverified_sequence())
      {
        return Err(ApiError::status(
          409,
          ErrorCode::Conflict,
          "a newer list is stored",
        ));
      }
      state.meeting_admitters.insert(conversation, bytes);
      Ok(())
    })
  }

  /// The stored statement, for members of the chat.
  pub(super) async fn answer_meeting_admitters(
    &self,
    conversation: ConversationId,
  ) -> Result<MeetingAdmittersResponse, ApiError> {
    self.with(|state, me| {
      state.member_conversation(conversation, me)?;
      let stored = state
        .meeting_admitters
        .get(&conversation)
        .ok_or_else(|| ApiError::status(404, ErrorCode::MeetingAdmittersNotFound, "no admitters"))?
        .clone();
      Ok(MeetingAdmittersResponse {
        statement: Base64Bytes::new(stored),
      })
    })
  }

  /// Like the server: the meeting chat's organizer publishes a host list for this chat signed as
  /// themselves, one not newer than the stored lists is refused, the people named must be members
  /// of the chat, and a list naming another organizer hands the meeting over (the chat names the
  /// new organizer from then on). Every handover is kept, of the rest the newest.
  pub(super) async fn answer_put_meeting_hosts(
    &self,
    conversation: ConversationId,
    request: &PutMeetingHostsRequest,
  ) -> Result<(), ApiError> {
    use teamcraft_crypto::meeting_hosts::SignedMeetingHosts;
    let bytes = request.statement.as_slice().to_vec();
    let malformed = || ApiError::status(400, ErrorCode::InvalidRequest, "malformed host list");
    let list = SignedMeetingHosts::from_bytes(&bytes).map_err(|_| malformed())?;
    list.check_shape().map_err(|_| malformed())?;
    if crate::convert::conversation_from_crypto(list.unverified_conversation_id()).ok() != Some(conversation)
    {
      return Err(malformed());
    }
    let signer = crate::convert::user_from_crypto(list.unverified_signer()).map_err(|_| malformed())?;
    let organizer = crate::convert::user_from_crypto(list.unverified_organizer()).map_err(|_| malformed())?;
    let co_hosts = list
      .unverified_co_hosts()
      .into_iter()
      .map(crate::convert::user_from_crypto)
      .collect::<Result<Vec<UserId>, _>>()
      .map_err(|_| malformed())?;
    self.with(|state, me| {
      let entry = state.member_conversation(conversation, me)?;
      if entry.response.maybe_organizer_user_id != Some(me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "only the organizer"));
      }
      if signer != me {
        return Err(malformed());
      }
      let named_outside = std::iter::once(organizer)
        .chain(co_hosts.iter().copied())
        .any(|user| !entry.members.contains_key(&user));
      if named_outside {
        return Err(ApiError::status(
          400,
          ErrorCode::InvalidRequest,
          "not in the chat",
        ));
      }
      let stored = state.meeting_hosts.entry(conversation).or_default();
      let newest = stored
        .iter()
        .filter_map(|bytes| SignedMeetingHosts::from_bytes(bytes).ok())
        .map(|stored| stored.unverified_sequence())
        .max();
      if newest.is_some_and(|newest| newest >= list.unverified_sequence()) {
        return Err(ApiError::status(
          409,
          ErrorCode::Conflict,
          "a newer list is stored",
        ));
      }
      stored.retain(|bytes| SignedMeetingHosts::from_bytes(bytes).is_ok_and(|stored| stored.is_handover()));
      stored.push(bytes);
      if organizer != me
        && let Some(entry) = state.conversations.get_mut(&conversation)
      {
        entry.response.maybe_organizer_user_id = Some(organizer);
        if let Some(role) = entry.members.get_mut(&organizer) {
          role.0 = ChannelRole::Admin;
        }
        if let Some(role) = entry.members.get_mut(&me) {
          role.0 = ChannelRole::Member;
        }
        let members: Vec<UserId> = entry.members.keys().copied().collect();
        state.publish(
          members,
          &GatewayEvent::ConversationUpdate {
            conversation_id: conversation,
          },
        );
      }
      Ok(())
    })
  }

  /// The stored host lists, for members of the chat.
  pub(super) async fn answer_meeting_hosts(
    &self,
    conversation: ConversationId,
  ) -> Result<MeetingHostsResponse, ApiError> {
    self.with(|state, me| {
      state.member_conversation(conversation, me)?;
      Ok(MeetingHostsResponse {
        statements: state
          .meeting_hosts
          .get(&conversation)
          .map(|stored| stored.iter().cloned().map(Base64Bytes::new).collect())
          .unwrap_or_default(),
      })
    })
  }

  /// The fake has no ringing: a member's decline is taken and changes nothing.
  pub(super) async fn answer_decline_call(
    &self,
    conversation: ConversationId,
    _request: &DeclineCallRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      if !state.conversation(conversation)?.members.contains_key(&me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "not a member"));
      }
      Ok(())
    })
  }

  /// Tells the conversation's members that its call moved, like the server; the fake has no call
  /// roster, so being a member is enough.
  pub(super) async fn answer_move_call(
    &self,
    conversation: ConversationId,
    request: &MoveCallRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let members: Vec<UserId> = state
        .conversation(conversation)?
        .members
        .keys()
        .copied()
        .collect();
      if !members.contains(&me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "not a member"));
      }
      state.call_moves.push((conversation, request.clone()));
      state.publish(
        members,
        &GatewayEvent::CallMove {
          conversation_id: conversation,
          call_id: state
            .calls
            .get(&conversation)
            .copied()
            .unwrap_or_else(|| CallId::from_snowflake(conversation.snowflake())),
          to_conversation_id: request.to_conversation_id,
          moved_by: me,
        },
      );
      Ok(())
    })
  }
}

impl State {
  /// Takes `device` out of the conversation's call roster; the event members should hear, if the
  /// roster changed.
  pub(super) fn leave_call(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    device: DeviceId,
  ) -> Option<GatewayEvent> {
    let entry = CallRosterEntry {
      user_id: user,
      device_id: device,
    };
    let roster = self.call_rosters.get_mut(&conversation)?;
    let position = roster.participants.iter().position(|known| *known == entry)?;
    roster.participants.remove(position);
    let call_id = roster.call_id;
    if roster.participants.is_empty() {
      self.call_rosters.remove(&conversation);
      self.calls.remove(&conversation);
      return Some(GatewayEvent::CallEnd {
        conversation_id: conversation,
        call_id,
        cause: teamcraft_proto::CallEndCause::LastLeft,
        maybe_ring_end: None,
      });
    }
    Some(GatewayEvent::CallUpdate {
      conversation_id: conversation,
      call_id,
      is_ringing: roster.is_ringing,
      participants: roster.participants.clone(),
      maybe_ring_end: None,
    })
  }
}
