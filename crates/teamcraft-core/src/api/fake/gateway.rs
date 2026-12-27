//! The fake server's realtime gateway and rendezvous.

use std::collections::HashSet;
use std::sync::Arc;

use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::StreamExt;

use teamcraft_proto::{
  ConversationId, DeviceActivity, DeviceLinkClosedReason, ErrorBody, ErrorCode, GatewayClientMessage,
  GatewayEvent, GatewayServerMessage, RendezvousClientMessage, RendezvousServerMessage, UserId,
};

use super::{
  FakeGateway, FakeRendezvous, FakeServer, FakeServerApi, HEARTBEAT_INTERVAL_MS, PENDING_PREFIX,
  RELAY_TTL_SECS, Session, State,
};
use crate::api::{ApiError, GatewayConnection, RendezvousConnection, RendezvousFrame};
use crate::clock::Clock;

impl FakeServer {
  /// While set, this user's gateway connections go silent: new ones never get `hello`, frames sent
  /// on open ones are swallowed, and no events or answers arrive (they are still buffered for a
  /// resume).
  pub fn set_gateway_silent(&self, user: UserId, is_silent: bool) {
    let mut state = self.lock();
    if is_silent {
      state.silent_gateway_users.insert(user);
    } else {
      state.silent_gateway_users.remove(&user);
    }
  }

  /// Every gateway frame to this user arrives `latency` after the previous one was taken (a
  /// saturated link: everything still arrives, only late); `None` makes the link fast again.
  pub fn slow_down_gateways(&self, user: UserId, maybe_latency: Option<std::time::Duration>) {
    let mut state = self.lock();
    match maybe_latency {
      Some(latency) => state.gateway_latencies.insert(user, latency),
      None => state.gateway_latencies.remove(&user),
    };
  }

  /// The open gateway connections of a user die silently (half-open TCP after a network change):
  /// the client's sends still succeed but nothing reaches either side. New connections work.
  pub fn freeze_gateways(&self, user: UserId) {
    let mut state = self.lock();
    let open: Vec<u64> = state
      .sessions
      .values()
      .filter(|session| session.user == user)
      .filter_map(|session| session.maybe_live.as_ref().map(|(connection, _)| *connection))
      .collect();
    state.frozen_connections.extend(open);
  }

  /// How many gateway handshakes were refused for a bad token so far.
  /// The next `count` first frames (gateway and relay) are refused like a proof with an old nonce:
  /// a `dpop_nonce` frame, `use_dpop_nonce`, and the connection ends. With `usize::MAX`, all of them.
  pub fn challenge_first_frames(&self, count: usize) {
    self.lock().first_frame_challenges = count;
  }

  /// The nonces of `dpop_nonce` frames a client noted.
  pub fn noted_dpop_nonces(&self) -> usize {
    self.lock().noted_dpop_nonces
  }

  /// The next `count` first frames are refused as `invalid_dpop_proof` (a wrong clock, or an address
  /// the server doesn't know).
  pub fn refuse_first_frame_proofs(&self, count: usize) {
    self.lock().first_frame_proof_refusals = count;
  }

  /// How many gateway connections were opened so far.
  pub fn gateway_connect_count(&self) -> u64 {
    self.lock().gateway_connects
  }

  /// Like the server, closes a gateway connection whose client sent nothing for longer than
  /// `timeout` on `clock`. Checked when the next frame arrives: that frame is lost and the
  /// connection closes.
  pub fn enforce_heartbeat_timeout(&self, clock: Arc<dyn Clock + Send + Sync>, timeout: std::time::Duration) {
    let timeout_ms = i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX);
    self.lock().maybe_heartbeat_timeout = Some((clock, timeout_ms));
  }

  /// How many connections [`Self::enforce_heartbeat_timeout`] closed.
  pub fn heartbeat_timeout_count(&self) -> u64 {
    self.lock().heartbeat_timeouts
  }

  /// How many gateway heartbeats arrived so far.
  pub fn heartbeat_count(&self) -> u64 {
    self.lock().heartbeats
  }

  /// The `set_activity` frames `user`'s devices sent so far, in order.
  pub fn activity_reports(&self, user: UserId) -> Vec<DeviceActivity> {
    self
      .lock()
      .activity_reports
      .get(&user)
      .cloned()
      .unwrap_or_default()
  }

  /// The conversations of the `typing` frames `user`'s devices sent so far, in order.
  pub fn typing_reports(&self, user: UserId) -> Vec<ConversationId> {
    self.lock().typing_reports.get(&user).cloned().unwrap_or_default()
  }

  /// The `canvas_presence` frames sent so far: sender, conversation, sealed word.
  pub fn canvas_presence_reports(&self) -> Vec<(UserId, ConversationId, Vec<u8>)> {
    self.lock().canvas_presence_reports.clone()
  }

  /// The next `count` binary frames sent over any relay are lost.
  pub fn lose_relay_frames(&self, count: u32) {
    self.lock().relay_frames_to_lose = count;
  }

  /// Every relay's lifetime ends, as the server's timer would end it.
  pub fn expire_relays(&self) {
    let mut state = self.lock();
    for (_, relay) in std::mem::take(&mut state.relays) {
      for (_, _, endpoint) in relay.endpoints {
        let _ = endpoint.unbounded_send(RendezvousFrame::Control(RendezvousServerMessage::Expired));
      }
    }
  }

  /// Closes all gateway connections of a user, as a network drop would. Sessions stay resumable.
  pub fn drop_gateways(&self, user: UserId) {
    for session in self
      .lock()
      .sessions
      .values_mut()
      .filter(|session| session.user == user)
    {
      session.maybe_live = None;
    }
  }

  pub fn publish_event(&self, users: &[UserId], event: &GatewayEvent) {
    self.lock().publish(users.iter().copied(), event);
  }

  /// From now on `ready` names this resume window, as a current server does.
  pub fn announce_resume_window(&self, window: std::time::Duration) {
    self.lock().maybe_resume_window = Some(window);
  }
}

impl FakeServerApi {
  pub(super) async fn answer_connect_gateway(&self) -> Result<FakeGateway, ApiError> {
    let (sender, receiver) = unbounded();
    let connection = {
      let mut state = self.server.lock();
      if state.offline_users.contains(&self.user) {
        return Err(ApiError::Network("fake server: client is offline".into()));
      }
      if let Some(error) = state.unavailable_answer(self.user) {
        state.unavailable_connects += 1;
        return Err(error);
      }
      state.next_connection += 1;
      state.gateway_connects += 1;
      state.next_connection
    };
    let is_silent = self.server.lock().silent_gateway_users.contains(&self.user);
    let gateway = FakeGateway {
      server: self.server.clone(),
      user: self.user,
      connection,
      receiver,
      #[cfg(not(target_arch = "wasm32"))]
      maybe_late: None,
    };
    // Before identify the connection has no session; keep the sender until it picks one.
    self.server.lock().sessions.insert(
      pending_session(connection),
      Session {
        user: self.user,
        seq: 0,
        buffer: Vec::new(),
        maybe_live: Some((connection, sender.clone())),
      },
    );
    if !is_silent {
      let _ = sender.unbounded_send(GatewayServerMessage::Hello {
        heartbeat_interval_ms: HEARTBEAT_INTERVAL_MS,
      });
    }
    Ok(gateway)
  }

  pub(super) async fn answer_connect_rendezvous(&self) -> Result<FakeRendezvous, ApiError> {
    let connection = self.with(|state, _| {
      state.next_connection += 1;
      Ok(state.next_connection)
    })?;
    let (sender, receiver) = unbounded();
    Ok(FakeRendezvous {
      server: self.server.clone(),
      user: self.user,
      connection,
      maybe_rendezvous_id: None,
      sender,
      receiver,
    })
  }
}

impl GatewayConnection for FakeGateway {
  async fn send(&mut self, message: &GatewayClientMessage) -> Result<(), ApiError> {
    let mut state = self.server.lock();
    let Some(sender) = state
      .sessions
      .get(&pending_session(self.connection))
      .and_then(|session| session.maybe_live.clone())
      .map(|(_, sender)| sender)
      .or_else(|| state.live_sender(self.connection))
    else {
      return Err(ApiError::Network("fake gateway closed".into()));
    };
    if state.silent_gateway_users.contains(&self.user) || state.frozen_connections.contains(&self.connection)
    {
      return Ok(());
    }
    if state.is_heartbeat_late(self.connection) {
      state.heartbeat_timeouts += 1;
      for session in state.sessions.values_mut() {
        if session
          .maybe_live
          .as_ref()
          .is_some_and(|(live, _)| *live == self.connection)
        {
          session.maybe_live = None;
        }
      }
      return Ok(());
    }
    let is_handshake = matches!(
      message,
      GatewayClientMessage::Identify { .. } | GatewayClientMessage::Resume { .. }
    );
    if is_handshake && state.first_frame_proof_refusals > 0 {
      state.first_frame_proof_refusals -= 1;
      state.sessions.remove(&pending_session(self.connection));
      let _ = sender.unbounded_send(GatewayServerMessage::Error {
        error: ErrorBody::new(
          ErrorCode::InvalidDpopProof,
          "the proof is too old or from the future",
        ),
      });
      return Ok(());
    }
    if is_handshake && state.first_frame_challenges > 0 {
      state.first_frame_challenges = state.first_frame_challenges.saturating_sub(1);
      state.sessions.remove(&pending_session(self.connection));
      let _ = sender.unbounded_send(GatewayServerMessage::DpopNonce {
        nonce: "fake-nonce".to_owned(),
      });
      let _ = sender.unbounded_send(GatewayServerMessage::Error {
        error: ErrorBody::new(ErrorCode::UseDpopNonce, "the DPoP proof needs the current nonce"),
      });
      return Ok(());
    }
    if is_handshake && state.signed_out_users.contains(&self.user) {
      // Like the server: an error frame, then the connection closes.
      state.gateway_refusals += 1;
      state.sessions.remove(&pending_session(self.connection));
      let _ = sender.unbounded_send(GatewayServerMessage::Error {
        error: ErrorBody::new(ErrorCode::InvalidToken, "invalid token: token expired"),
      });
      return Ok(());
    }
    if is_handshake && state.roleless_users.contains(&self.user) {
      state.gateway_refusals += 1;
      state.sessions.remove(&pending_session(self.connection));
      let _ = sender.unbounded_send(GatewayServerMessage::Error {
        error: ErrorBody::new(ErrorCode::NoTeamcraftRole, "the account has no TeamCraft role"),
      });
      return Ok(());
    }
    match message {
      GatewayClientMessage::Identify { .. } => {
        state.sessions.remove(&pending_session(self.connection));
        let session_id = format!("session-{}-{}", self.user, self.connection);
        state.sessions.insert(
          session_id.clone(),
          Session {
            user: self.user,
            seq: 0,
            buffer: Vec::new(),
            maybe_live: Some((self.connection, sender.clone())),
          },
        );
        let user = state.user(self.user)?.clone();
        let maybe_resume_window_ms = state
          .maybe_resume_window
          .and_then(|window| u64::try_from(window.as_millis()).ok());
        let _ = sender.unbounded_send(GatewayServerMessage::Ready {
          session_id,
          user,
          maybe_resume_window_ms,
        });
      },
      GatewayClientMessage::Resume {
        session_id, last_seq, ..
      } => {
        match state.sessions.get_mut(session_id) {
          Some(session) if session.user == self.user => {
            session.maybe_live = Some((self.connection, sender.clone()));
            let missed: Vec<(u64, GatewayEvent)> = session
              .buffer
              .iter()
              .filter(|(seq, _)| seq > last_seq)
              .cloned()
              .collect();
            let _ = sender.unbounded_send(GatewayServerMessage::Resumed {
              replayed: missed.len() as u64,
            });
            for (seq, event) in missed {
              let _ = sender.unbounded_send(GatewayServerMessage::Event { seq, event });
            }
            state.sessions.remove(&pending_session(self.connection));
          },
          _ => {
            // Like the server: `session_invalid`, then the connection closes; the client starts over
            // with `identify` on a new one.
            let _ = sender.unbounded_send(GatewayServerMessage::SessionInvalid);
            state.sessions.remove(&pending_session(self.connection));
          },
        }
      },
      GatewayClientMessage::Heartbeat => {
        state.heartbeats += 1;
        let _ = sender.unbounded_send(GatewayServerMessage::HeartbeatAck);
      },
      GatewayClientMessage::Typing {
        conversation_id,
        maybe_thread_id,
      } => {
        state
          .typing_reports
          .entry(self.user)
          .or_default()
          .push(*conversation_id);
        // Members only, like the server; the typist doesn't get their own event.
        let others: Vec<UserId> = state
          .conversations
          .get(conversation_id)
          .filter(|conversation| conversation.members.contains_key(&self.user))
          .map(|conversation| {
            conversation
              .members
              .keys()
              .copied()
              .filter(|member| *member != self.user)
              .collect()
          })
          .unwrap_or_default();
        state.publish(
          others,
          &GatewayEvent::TypingStart {
            conversation_id: *conversation_id,
            user_id: self.user,
            maybe_thread_id: *maybe_thread_id,
          },
        );
      },
      GatewayClientMessage::SetActivity { activity } => {
        state
          .activity_reports
          .entry(self.user)
          .or_default()
          .push(activity.clone());
      },
      GatewayClientMessage::Delivered {
        conversation_id,
        message_id,
      } => state.note_delivered(*conversation_id, self.user, *message_id),
      // Kept for tests to hand to another client; the fake knows no session's device to relay
      // them under (`Client::note_canvas_presence` takes them directly).
      GatewayClientMessage::CanvasPresence {
        conversation_id,
        sealed,
      } => state
        .canvas_presence_reports
        .push((self.user, *conversation_id, sealed.as_slice().to_vec())),
      GatewayClientMessage::Attention { .. } | GatewayClientMessage::Unknown => {},
    }
    Ok(())
  }

  async fn receive(&mut self) -> Option<Result<GatewayServerMessage, ApiError>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
      let maybe_latency = self.server.lock().gateway_latencies.get(&self.user).copied();
      if let Some(latency) = maybe_latency.filter(|_| self.maybe_late.is_none()) {
        let frame = self.receiver.next().await?;
        self.maybe_late = Some((frame, tokio::time::Instant::now() + latency));
      }
      if let Some((_, arrives)) = &self.maybe_late {
        tokio::time::sleep_until(*arrives).await;
        return self.maybe_late.take().map(|(frame, _)| Ok(frame));
      }
    }
    self.receiver.next().await.map(Ok)
  }
}

impl RendezvousConnection for FakeRendezvous {
  async fn send_control(&mut self, message: &RendezvousClientMessage) -> Result<(), ApiError> {
    let RendezvousClientMessage::Join { rendezvous_id, .. } = message else {
      return Ok(());
    };
    let mut state = self.server.lock();
    if state.first_frame_challenges > 0 {
      state.first_frame_challenges = state.first_frame_challenges.saturating_sub(1);
      let _ = self
        .sender
        .unbounded_send(RendezvousFrame::Control(RendezvousServerMessage::DpopNonce {
          nonce: "fake-nonce".to_owned(),
        }));
      let error = ErrorBody::new(ErrorCode::UseDpopNonce, "the DPoP proof needs the current nonce");
      let _ = self
        .sender
        .unbounded_send(RendezvousFrame::Control(RendezvousServerMessage::Error { error }));
      return Ok(());
    }
    let relay = state.relays.entry(rendezvous_id.clone()).or_default();
    // One user's two devices only, like the server.
    if relay.endpoints.len() >= 2 || relay.endpoints.iter().any(|(_, user, _)| *user != self.user) {
      let error = ErrorBody::new(ErrorCode::Forbidden, "relay is taken");
      let _ = self
        .sender
        .unbounded_send(RendezvousFrame::Control(RendezvousServerMessage::Error { error }));
      return Ok(());
    }
    let is_peer_present = !relay.endpoints.is_empty();
    let is_claim = is_peer_present;
    for (_, _, peer) in &relay.endpoints {
      let _ = peer.unbounded_send(RendezvousFrame::Control(RendezvousServerMessage::PeerJoined));
    }
    relay
      .endpoints
      .push((self.connection, self.user, self.sender.clone()));
    let _ = self
      .sender
      .unbounded_send(RendezvousFrame::Control(RendezvousServerMessage::Joined {
        peer_present: is_peer_present,
        maybe_expires_in_secs: Some(RELAY_TTL_SECS),
      }));
    let held = std::mem::take(&mut relay.held);
    for (from, frame) in held {
      if from == self.connection {
        relay.held.push((from, frame));
      } else {
        let _ = self.sender.unbounded_send(RendezvousFrame::Binary(frame));
      }
    }
    self.maybe_rendezvous_id = Some(rendezvous_id.clone());
    // Like the server: the second device takes the request up, the prompts go.
    if is_claim && state.link_requests.remove(rendezvous_id).is_some() {
      state.publish(
        [self.user],
        &GatewayEvent::DeviceLinkClosed {
          request_id: rendezvous_id.clone(),
          reason: DeviceLinkClosedReason::Claimed,
        },
      );
    }
    Ok(())
  }

  async fn send_binary(&mut self, frame: Vec<u8>) -> Result<(), ApiError> {
    let id = self
      .maybe_rendezvous_id
      .clone()
      .ok_or_else(|| ApiError::Gateway("join first".into()))?;
    let mut state = self.server.lock();
    if state.relay_frames_to_lose > 0 {
      state.relay_frames_to_lose -= 1;
      return Ok(());
    }
    let relay = state.relays.entry(id).or_default();
    match relay
      .endpoints
      .iter()
      .find(|(connection, _, _)| *connection != self.connection)
    {
      Some((_, _, peer)) => {
        let _ = peer.unbounded_send(RendezvousFrame::Binary(frame));
      },
      None => relay.held.push((self.connection, frame)),
    }
    Ok(())
  }

  async fn receive(&mut self) -> Option<Result<RendezvousFrame, ApiError>> {
    self.receiver.next().await.map(Ok)
  }
}

/// Like the server: the other device learns that this one left, and the relay closes.
impl Drop for FakeRendezvous {
  fn drop(&mut self) {
    let Some(id) = self.maybe_rendezvous_id.take() else {
      return;
    };
    let mut state = self.server.lock();
    if state.link_requests.remove(&id).is_some() {
      state.publish(
        [self.user],
        &GatewayEvent::DeviceLinkClosed {
          request_id: id.clone(),
          reason: DeviceLinkClosedReason::Withdrawn,
        },
      );
    }
    if let Some(relay) = state.relays.remove(&id) {
      for (connection, _, peer) in relay.endpoints {
        if connection != self.connection {
          let _ = peer.unbounded_send(RendezvousFrame::Control(RendezvousServerMessage::PeerLeft));
        }
      }
    }
  }
}

impl State {
  /// Notes a frame from `connection`; `true` if it came later than the enforced heartbeat timeout.
  pub(super) fn is_heartbeat_late(&mut self, connection: u64) -> bool {
    let Some((clock, timeout_ms)) = &self.maybe_heartbeat_timeout else {
      return false;
    };
    let now = clock.now_ms();
    let timeout_ms = *timeout_ms;
    self
      .last_client_frames
      .insert(connection, now)
      .is_some_and(|last| now.saturating_sub(last) > timeout_ms)
  }

  pub(super) fn publish(&mut self, users: impl IntoIterator<Item = UserId>, event: &GatewayEvent) {
    let users: HashSet<UserId> = users.into_iter().collect();
    let silent = &self.silent_gateway_users;
    let frozen = &self.frozen_connections;
    for (id, session) in self.sessions.iter_mut() {
      if !users.contains(&session.user) || id.starts_with(PENDING_PREFIX) {
        continue;
      }
      session.seq += 1;
      session.buffer.push((session.seq, event.clone()));
      let is_frozen = session
        .maybe_live
        .as_ref()
        .is_some_and(|(connection, _)| frozen.contains(connection));
      if silent.contains(&session.user) || is_frozen {
        continue;
      }
      if let Some((_, sender)) = &session.maybe_live
        && sender
          .unbounded_send(GatewayServerMessage::Event {
            seq: session.seq,
            event: event.clone(),
          })
          .is_err()
      {
        session.maybe_live = None;
      }
    }
  }

  pub(super) fn live_sender(&self, connection: u64) -> Option<UnboundedSender<GatewayServerMessage>> {
    self
      .sessions
      .values()
      .find_map(|session| match &session.maybe_live {
        Some((live, sender)) if *live == connection => Some(sender.clone()),
        _ => None,
      })
  }
}

pub(super) fn pending_session(connection: u64) -> String {
  format!("{PENDING_PREFIX}{connection}")
}
