use std::collections::HashMap;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use teamcraft_proto::{
  Base64Bytes, CANVAS_PRESENCE_SERVER_GAP_MS, ConversationId, DeviceActivity, DeviceId, GATEWAY_PATH,
  GatewayClientMessage, GatewayEvent, GatewayServerMessage, MAX_CANVAS_PRESENCE_BYTES, MessageId, Permission,
  ThreadId, UserId,
};
use tokio::time::{Instant, sleep_until, timeout};
use tracing::{debug, warn};

use super::hub::Attached;
use crate::auth::{AuthenticatedUser, PresentedProof, PresentedToken, TokenScheme};
use crate::drain::CLOSE_SERVICE_RESTART;
use crate::error::ApiError;
use crate::outage_gate::OutageGate;
use crate::push;
use crate::services::access::{load_conversation, require};
use crate::services::{accounts, delivery, presence};
use crate::state::AppState;

/// Minimum time between two typing events of one connection for the same conversation (or thread).
const TYPING_THROTTLE: Duration = Duration::from_secs(3);
/// Conversations a connection tracks typing for; more is ignored until entries age out.
const MAX_TRACKED_TYPING: usize = 256;
/// Minimum time between two relayed words of one connection about a conversation's notes (who has a
/// page open, issue #1456); a quicker one is dropped.
const CANVAS_PRESENCE_THROTTLE: Duration = Duration::from_millis(CANVAS_PRESENCE_SERVER_GAP_MS);
/// Conversations a connection tracks those words for; more is ignored until entries age out.
const MAX_TRACKED_CANVAS_PRESENCE: usize = 64;
/// Conversations a connection remembers its last `delivered` report for; beyond that the memory is
/// cleared (a repeated report then costs one lookup, nothing more).
const MAX_TRACKED_DELIVERED: usize = 256;
/// Presence refreshes a connection's activity changes may cause: one per this long (each one costs
/// queries and may broadcast to everybody who shares a conversation). A change within it still takes
/// effect for the push routing at once; its presence refresh follows when the interval has passed.
const ACTIVITY_CHANGE_INTERVAL: Duration = Duration::from_secs(1);
/// Longest a frame may wait for the peer to take it. A client that stops reading (a frozen tab, a
/// stalled proxy) would otherwise block its connection task in the write for as long as TCP keeps
/// the connection, with its queue and socket held and no heartbeat check running meanwhile.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// WebSocket close code "policy violation" (RFC 6455).
const CLOSE_POLICY: u16 = 1008;
const CLOSE_NORMAL: u16 = 1000;

/// Runs one gateway connection from `hello` to close.
pub async fn run(state: AppState, mut socket: WebSocket, ip: String) {
  // Counted until the task ends, so a shutdown waits for the close frame (bounded).
  let _socket = state.drain.track();
  let config = state.settings.get().gateway.clone();
  let hello = GatewayServerMessage::Hello {
    heartbeat_interval_ms: config.heartbeat_interval_secs * 1000,
  };
  if send(&mut socket, &hello).await.is_err() {
    return;
  }

  let first = timeout(
    Duration::from_secs(config.identify_timeout_secs),
    next_client_message(&mut socket),
  )
  .await;
  let handshake = match first {
    Ok(Some(message)) => handshake(&state, &mut socket, message, &ip).await,
    _ => None,
  };
  let Some((caller, mut attached)) = handshake else {
    close(&mut socket, CLOSE_POLICY, "handshake failed").await;
    return;
  };

  let user = caller.user.id;
  debug!(user_id = %user, "gateway connected");
  if let Err(error) = presence::refresh_presence(&state, user).await {
    warn!(%error, "presence refresh failed");
  }

  serve(&state, &caller, &mut attached, &mut socket).await;

  state.hub.detach(&attached.session_id, attached.connection_id);
  debug!(user_id = %user, "gateway disconnected");
  // Reconnects are common (network changes); only report offline if the user stays gone.
  let grace = Duration::from_secs(config.presence_offline_grace_secs);
  tokio::spawn(async move {
    tokio::time::sleep(grace).await;
    if let Err(error) = presence::refresh_presence(&state, user).await {
      warn!(%error, "presence refresh failed");
    }
  });
}

async fn handshake(
  state: &AppState,
  socket: &mut WebSocket,
  message: GatewayClientMessage,
  ip: &str,
) -> Option<(AuthenticatedUser, Attached)> {
  match message {
    GatewayClientMessage::Identify {
      token,
      device_id,
      activity,
      maybe_dpop_proof,
    } => {
      let caller = authenticate(state, socket, &token, maybe_dpop_proof.as_deref(), device_id, ip).await?;
      let attached = state.hub.open_session(caller.user.id, device_id, activity);
      if !is_still_active(state, socket, caller.user.id, &attached).await {
        return None;
      }
      if let Some(oidc_session) = &caller.maybe_oidc_session {
        state.hub.set_oidc_session(&attached.session_id, oidc_session);
      }
      let ready = GatewayServerMessage::Ready {
        session_id: attached.session_id.clone(),
        user: crate::services::convert::user_summary(state, &caller.user),
        maybe_resume_window_ms: u64::try_from(state.hub.resume_window().as_millis()).ok(),
      };
      send(socket, &ready).await.ok()?;
      Some((caller, attached))
    },
    GatewayClientMessage::Resume {
      token,
      session_id,
      last_seq,
      device_id,
      maybe_dpop_proof,
    } => {
      let caller = authenticate(state, socket, &token, maybe_dpop_proof.as_deref(), device_id, ip).await?;
      match state
        .hub
        .resume_session(&session_id, caller.user.id, device_id, last_seq)
      {
        Ok(mut attached) => {
          if !is_still_active(state, socket, caller.user.id, &attached).await {
            return None;
          }
          let replay = std::mem::take(&mut attached.replay);
          send(
            socket,
            &GatewayServerMessage::Resumed {
              replayed: replay.len() as u64,
            },
          )
          .await
          .ok()?;
          for event in &replay {
            send_text(socket, event.to_frame()).await.ok()?;
            attached.delivered(event.seq);
          }
          Some((caller, attached))
        },
        Err(error) => {
          debug!(%error, "resume rejected");
          let _ = send(socket, &GatewayServerMessage::SessionInvalid).await;
          None
        },
      }
    },
    _ => None,
  }
}

/// Validates the token and the device; sends an error frame on failure.
async fn authenticate(
  state: &AppState,
  socket: &mut WebSocket,
  token: &str,
  maybe_proof: Option<&str>,
  device: DeviceId,
  ip: &str,
) -> Option<AuthenticatedUser> {
  let gate = OutageGate::from_state(state);
  let result = async {
    gate.admit().await?;
    let presented = PresentedToken {
      token,
      scheme: TokenScheme::Frame,
      proof: PresentedProof::from_frame(maybe_proof),
      method: "GET",
      path: GATEWAY_PATH,
    };
    let identity = accounts::validate_presented_token(state, &presented).await?;
    let caller = accounts::authenticate(state, identity).await?;
    if !state.database.is_active_device_of(caller.user.id, device).await? {
      return Err(ApiError::device_not_found());
    }
    Ok::<_, ApiError>(caller)
  }
  .await;
  gate.note_outcome(&result);
  match result {
    Ok(caller) => Some(caller),
    Err(error) => {
      // Guessing tokens over the gateway counts like guessing them over HTTP. Expired tokens don't:
      // clients waking up from sleep reconnect with them, and an office behind one address would
      // otherwise lock itself out, and neither do refused DPoP proofs (`is_dpop_refusal`).
      if matches!(&error, ApiError::Auth(auth) if auth.is_guess()) {
        state
          .rate_limits
          .record_auth_failure(ip, std::time::Instant::now());
      }
      if error.is_dpop_nonce_challenge() {
        let settings = state.settings.get();
        let nonce = state.dpop.current_nonce(&settings.token_binding);
        let _ = send(socket, &GatewayServerMessage::DpopNonce { nonce }).await;
      }
      let _ = send(socket, &GatewayServerMessage::Error { error: error.body() }).await;
      None
    },
  }
}

/// Checks the account again once its session is registered: a deactivation that committed after
/// [`authenticate`] already ended the user's sessions (`Hub::revoke_user`) before this one existed.
/// Seen now, it ends this one as well; a later deactivation finds it in the hub. When the account
/// can't be read, only this connection is refused (fail closed); the client tries again.
async fn is_still_active(
  state: &AppState,
  socket: &mut WebSocket,
  user: UserId,
  attached: &Attached,
) -> bool {
  let error = match state.database.get_user(user).await {
    Ok(Some(stored)) if !stored.is_deactivated => return true,
    Ok(_) => {
      state.hub.revoke_user(user);
      ApiError::from(crate::auth::AuthError::AccountDeactivated)
    },
    Err(error) => {
      state.hub.detach(&attached.session_id, attached.connection_id);
      ApiError::from(error)
    },
  };
  let _ = send(socket, &GatewayServerMessage::Error { error: error.body() }).await;
  false
}

async fn serve(
  state: &AppState,
  caller: &AuthenticatedUser,
  attached: &mut Attached,
  socket: &mut WebSocket,
) {
  let config = &state.settings.get().gateway;
  let heartbeat_timeout = Duration::from_secs(config.heartbeat_timeout_secs);
  let mut deadline = Instant::now() + heartbeat_timeout;
  let max_age = Instant::now() + Duration::from_secs(config.connection_max_age_secs);
  let mut connection = ConnectionState::default();
  let mut bucket = FrameBucket::new(
    config.client_frame_burst,
    config.max_client_frames_per_minute,
    Instant::now(),
  );

  loop {
    tokio::select! {
      incoming = next_client_frame(socket) => {
        let Some(frame) = incoming else { break };
        deadline = Instant::now() + heartbeat_timeout;
        // Every frame counts, parseable or not: the HTTP rate limits only saw the upgrade.
        if !bucket.take(Instant::now()) {
          close(socket, CLOSE_POLICY, "too many messages").await;
          break;
        }
        let Frame::Message(message) = frame else { continue };
        if !handle_client_message(state, caller, attached, socket, &mut connection, message).await {
          break;
        }
      }
      outgoing = attached.next_outgoing() => {
        // `None`: the hub dropped this connection (too slow, replaced by a resume, revoked).
        let Some(outgoing) = outgoing else { break };
        if send_text(socket, outgoing.to_frame()).await.is_err() {
          break;
        }
        attached.delivered(outgoing.seq);
      }
      () = state.drain.started() => {
        // The server shuts down: the client reconnects at once (to the next instance or after the
        // restart) instead of waiting for a dead connection to time out.
        close(socket, CLOSE_SERVICE_RESTART, "server restarting").await;
        break;
      }
      () = presence_refresh_due(connection.maybe_presence_refresh_at) => {
        refresh_activity_presence(state, caller.user.id, &mut connection, Instant::now()).await;
      }
      () = sleep_until(deadline) => {
        close(socket, CLOSE_POLICY, "heartbeat timeout").await;
        break;
      }
      () = sleep_until(max_age) => {
        close(socket, CLOSE_NORMAL, "reconnect to renew the session").await;
        break;
      }
    }
  }
}

/// Returns `false` to close the connection.
async fn handle_client_message(
  state: &AppState,
  caller: &AuthenticatedUser,
  attached: &Attached,
  socket: &mut WebSocket,
  connection: &mut ConnectionState,
  message: GatewayClientMessage,
) -> bool {
  match message {
    GatewayClientMessage::Heartbeat => {
      let maybe_woken = state.hub.renew_attention(&attached.session_id);
      refresh_if_woken(state, maybe_woken).await;
      send(socket, &GatewayServerMessage::HeartbeatAck).await.is_ok()
    },
    GatewayClientMessage::SetActivity { activity } => {
      set_activity(state, caller, attached, connection, activity).await;
      true
    },
    GatewayClientMessage::Attention { is_attentive } => {
      // Kept in memory only, never stored or logged (e2ee.md §7). Cheap and idempotent: no throttle
      // needed. Ignored where the instance turned attention off; the user's own choice is applied
      // in the routing, and clients that know it send nothing.
      if state.settings.get().notifications.is_desktop_attention_enabled {
        let maybe_woken = state.hub.set_attention(&attached.session_id, is_attentive);
        refresh_if_woken(state, maybe_woken).await;
      }
      true
    },
    GatewayClientMessage::Typing {
      conversation_id,
      maybe_thread_id,
    } => {
      let maybe_woken = state.hub.touch_activity(&attached.session_id);
      refresh_if_woken(state, maybe_woken).await;
      let now = Instant::now();
      // Throttled per place: a reply in a thread right after the conversation still goes out.
      let place = (conversation_id, maybe_thread_id);
      let last_typing = &mut connection.last_typing;
      if last_typing
        .get(&place)
        .is_some_and(|at| now.duration_since(*at) < TYPING_THROTTLE)
      {
        return true;
      }
      if last_typing.len() >= MAX_TRACKED_TYPING {
        last_typing.retain(|_, at| now.duration_since(*at) < TYPING_THROTTLE);
        if last_typing.len() >= MAX_TRACKED_TYPING {
          return true;
        }
      }
      // Only conversations the caller may type in are remembered: made-up IDs cost a lookup each
      // (bounded by the frame limit) but never grow the map.
      if let Err(error) = publish_typing(state, caller, conversation_id, maybe_thread_id).await {
        return send(socket, &GatewayServerMessage::Error { error: error.body() })
          .await
          .is_ok();
      }
      last_typing.insert(place, now);
      true
    },
    GatewayClientMessage::CanvasPresence {
      conversation_id,
      sealed,
    } => {
      relay_canvas_presence(state, caller, attached, connection, conversation_id, sealed).await;
      true
    },
    GatewayClientMessage::Delivered {
      conversation_id,
      message_id,
    } => {
      let last_delivered = &mut connection.last_delivered;
      if last_delivered
        .get(&conversation_id)
        .is_some_and(|known| *known >= message_id)
      {
        return true;
      }
      if last_delivered.len() >= MAX_TRACKED_DELIVERED {
        last_delivered.clear();
      }
      last_delivered.insert(conversation_id, message_id);
      // Content-free bookkeeping: a failure only costs the ticks, the client isn't told.
      if let Err(error) = delivery::note_delivered(state, caller, conversation_id, message_id).await {
        debug!(conversation_id = %conversation_id, %error, "delivered report refused");
      }
      true
    },
    // A second identify/resume or a frame this version doesn't know: ignore, stay compatible.
    GatewayClientMessage::Identify { .. }
    | GatewayClientMessage::Resume { .. }
    | GatewayClientMessage::Unknown => true,
  }
}

/// Records the device's activity report. The hub takes every report at once, so the push routing
/// always knows the latest word: a phone that goes to the background right after it came to the
/// foreground (or after the touch report pressing Home sends) gets its pushes again (#2642). Only
/// the presence refresh is throttled; one that comes too soon is deferred, never dropped.
async fn set_activity(
  state: &AppState,
  caller: &AuthenticatedUser,
  attached: &Attached,
  connection: &mut ConnectionState,
  activity: DeviceActivity,
) {
  let now = Instant::now();
  // Becoming active again always refreshes at once: activity after an away shows at once.
  let is_waking = state.hub.is_waking(&attached.session_id, &activity);
  let is_going_idle = activity != DeviceActivity::Active;
  // A repeated report only counts for the away timeout: no presence refresh, no queries.
  if !state.hub.set_activity(&attached.session_id, activity) {
    return;
  }
  if is_going_idle {
    push::routing::hand_off_to_push(state, caller.user.id);
  }
  let maybe_allowed_at = connection
    .maybe_last_activity_change
    .map(|at| at + ACTIVITY_CHANGE_INTERVAL)
    .filter(|allowed_at| *allowed_at > now);
  match maybe_allowed_at {
    Some(allowed_at) if !is_waking => {
      connection.maybe_presence_refresh_at.get_or_insert(allowed_at);
    },
    _ => refresh_activity_presence(state, caller.user.id, connection, now).await,
  }
}

/// Refreshes the user's presence after an activity change, and notes when, for the throttle.
async fn refresh_activity_presence(
  state: &AppState,
  user: UserId,
  connection: &mut ConnectionState,
  now: Instant,
) {
  connection.maybe_last_activity_change = Some(now);
  connection.maybe_presence_refresh_at = None;
  if let Err(error) = presence::refresh_presence(state, user).await {
    warn!(%error, "presence refresh failed");
  }
}

/// Waits until a deferred presence refresh is due; forever without one.
async fn presence_refresh_due(maybe_at: Option<Instant>) {
  match maybe_at {
    Some(at) => sleep_until(at).await,
    None => std::future::pending().await,
  }
}

/// A sign of life ended an away timeout: everybody learns the user is online again.
async fn refresh_if_woken(state: &AppState, maybe_woken: Option<UserId>) {
  let Some(user) = maybe_woken else { return };
  if let Err(error) = presence::refresh_presence(state, user).await {
    warn!(%error, "presence refresh failed");
  }
}

/// The thread goes out as given, to the conversation's members only: it is no secret from them, and
/// clients show it only in that conversation's thread of that ID (#882).
async fn publish_typing(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
) -> Result<(), ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  require(state, caller, Permission::CreatePost, &access.target())?;
  let members = state.database.conversation_member_ids(conversation).await?;
  state.hub.publish(
    members.into_iter().filter(|member| *member != caller.user.id),
    &GatewayEvent::TypingStart {
      conversation_id: conversation,
      user_id: caller.user.id,
      maybe_thread_id: maybe_thread,
    },
  );
  Ok(())
}

/// Relays a device's sealed word about a conversation's notes to the other members connected now
/// (e2ee.md §4.11, "Who has the page open"). The server can't read it; it checks only that the
/// caller is a member, the size and the pace. Nothing is kept and nothing is told back: a dropped
/// word is replaced by the device's next one.
async fn relay_canvas_presence(
  state: &AppState,
  caller: &AuthenticatedUser,
  attached: &Attached,
  connection: &mut ConnectionState,
  conversation: ConversationId,
  sealed: Base64Bytes,
) {
  if sealed.as_slice().is_empty() || sealed.as_slice().len() > MAX_CANVAS_PRESENCE_BYTES {
    return;
  }
  let now = Instant::now();
  let last = &mut connection.last_canvas_presence;
  if last
    .get(&conversation)
    .is_some_and(|at| now.duration_since(*at) < CANVAS_PRESENCE_THROTTLE)
  {
    return;
  }
  if last.len() >= MAX_TRACKED_CANVAS_PRESENCE {
    last.retain(|_, at| now.duration_since(*at) < CANVAS_PRESENCE_THROTTLE);
    if last.len() >= MAX_TRACKED_CANVAS_PRESENCE {
      return;
    }
  }
  match canvas_presence_audience(state, caller, conversation).await {
    Ok(members) => {
      last.insert(conversation, now);
      state.hub.publish(
        members,
        &GatewayEvent::CanvasPresence {
          conversation_id: conversation,
          user_id: caller.user.id,
          device_id: attached.device,
          sealed,
        },
      );
    },
    // Not a member (or the lookup failed): nothing goes out, and the client isn't told, as it
    // would be for a typing frame; its next word tries again.
    Err(error) => debug!(conversation_id = %conversation, %error, "canvas presence not relayed"),
  }
}

/// The members a word about the notes goes to: everybody in the conversation but the caller, and
/// only when the caller is a member (a visitor of a public channel holds no key to say anything).
async fn canvas_presence_audience(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
) -> Result<Vec<UserId>, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  if !access.is_member() {
    return Err(ApiError::conversation_not_found());
  }
  let members = state.database.conversation_member_ids(conversation).await?;
  Ok(
    members
      .into_iter()
      .filter(|member| *member != caller.user.id)
      .collect(),
  )
}

/// What arrived on the socket.
enum Frame {
  Message(GatewayClientMessage),
  /// A frame that carries nothing for us: malformed JSON, binary, ping/pong. It still counts
  /// against the frame limit.
  Ignored,
}

/// The next frame; `None` when the connection is closed or broken.
async fn next_client_frame(socket: &mut WebSocket) -> Option<Frame> {
  match socket.recv().await? {
    Ok(Message::Text(text)) => match serde_json::from_str(text.as_str()) {
      Ok(message) => Some(Frame::Message(message)),
      // Unparseable frames are skipped like unknown ones; the heartbeat timeout ends dead peers.
      Err(error) => {
        debug!(%error, "ignoring malformed gateway frame");
        Some(Frame::Ignored)
      },
    },
    Ok(Message::Close(_)) | Err(_) => None,
    Ok(_) => Some(Frame::Ignored),
  }
}

/// The next text frame parsed as client message; `None` when the connection is closed or broken.
/// Used for the handshake, which is bounded by its own timeout.
async fn next_client_message(socket: &mut WebSocket) -> Option<GatewayClientMessage> {
  loop {
    match next_client_frame(socket).await? {
      Frame::Message(message) => return Some(message),
      Frame::Ignored => {},
    }
  }
}

/// What one connection remembers between frames.
#[derive(Default)]
struct ConnectionState {
  /// Per conversation, and per thread for replies.
  last_typing: HashMap<(ConversationId, Option<ThreadId>), Instant>,
  /// When the connection's last word about a conversation's notes went out.
  last_canvas_presence: HashMap<ConversationId, Instant>,
  /// When the last activity change refreshed the presence.
  maybe_last_activity_change: Option<Instant>,
  /// A presence refresh deferred by the throttle: when it is due.
  maybe_presence_refresh_at: Option<Instant>,
  /// The last `delivered` report per conversation, so repeats cost nothing.
  last_delivered: HashMap<ConversationId, MessageId>,
}

/// A token bucket over the frames of one connection.
struct FrameBucket {
  tokens: f64,
  capacity: f64,
  per_second: f64,
  updated_at: Instant,
}

impl FrameBucket {
  fn new(burst: u32, per_minute: u32, now: Instant) -> Self {
    let capacity = f64::from(burst.max(1));
    Self {
      tokens: capacity,
      capacity,
      per_second: f64::from(per_minute) / 60.0,
      updated_at: now,
    }
  }

  /// Takes one frame's worth; `false` if the connection is over its limit.
  fn take(&mut self, now: Instant) -> bool {
    let elapsed = now.saturating_duration_since(self.updated_at).as_secs_f64();
    self.tokens = (self.tokens + elapsed * self.per_second).min(self.capacity);
    self.updated_at = now;
    if self.tokens >= 1.0 {
      self.tokens -= 1.0;
      true
    } else {
      false
    }
  }
}

/// Sends one frame; fails if the peer hasn't taken it within [`SEND_TIMEOUT`].
async fn send(socket: &mut WebSocket, message: &GatewayServerMessage) -> Result<(), ()> {
  let Ok(text) = serde_json::to_string(message) else {
    return Err(());
  };
  send_text(socket, text).await
}

/// Sends one serialized frame; fails if the peer hasn't taken it within [`SEND_TIMEOUT`].
async fn send_text(socket: &mut WebSocket, text: String) -> Result<(), ()> {
  match timeout(SEND_TIMEOUT, socket.send(Message::Text(text.into()))).await {
    Ok(Ok(())) => Ok(()),
    Ok(Err(_)) => Err(()),
    Err(_) => {
      debug!("gateway peer stopped reading, dropping the connection");
      Err(())
    },
  }
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
  let frame = Message::Close(Some(CloseFrame {
    code,
    reason: reason.into(),
  }));
  // Best effort: a peer that stopped reading never takes the close frame either.
  let _ = timeout(SEND_TIMEOUT, socket.send(frame)).await;
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_bucket_allows_a_burst_then_the_average_rate() {
    let start = Instant::now();
    let mut bucket = FrameBucket::new(5, 60, start);
    assert!((0..5).all(|_| bucket.take(start)), "the burst");
    assert!(!bucket.take(start), "then it is empty");
    assert!(!bucket.take(start + Duration::from_millis(900)));
    assert!(
      bucket.take(start + Duration::from_millis(1100)),
      "one per second refills"
    );
    assert!(!bucket.take(start + Duration::from_millis(1200)));
    // Idling never banks more than the burst.
    let later = start + Duration::from_secs(3600);
    assert!((0..5).all(|_| bucket.take(later)));
    assert!(!bucket.take(later));
  }
}
