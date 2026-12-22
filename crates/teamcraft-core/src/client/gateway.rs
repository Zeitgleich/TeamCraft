//! The realtime gateway (docs/gateway.md): handshake with resume, applying events, and keeping the
//! connection alive while long work runs (issue #325).

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{Either, select};
use teamcraft_proto::{
  ConversationId, DeviceActivity, ErrorBody, ErrorCode, GATEWAY_PATH, GatewayClientMessage, GatewayEvent,
  GatewayServerMessage, MessageResponse, MlsMessageKind, UserPresence,
};
use tracing::Instrument as _;

use super::Client;
use super::groups::MlsProgress;
use super::heads::{LiveEntry, LiveHeads};
use super::live_catch_up::LiveDuringCatchUp;
use crate::api::{ApiError, GatewayConnection, ServerApi};
use crate::error::CoreError;
use crate::platform;
use crate::read_state;
use crate::records::{self, GatewaySession};
use crate::store::{LocalStore, Table};

/// Hears of a gateway event applied: its kind, start and end in Unix milliseconds.
pub type EventTimer = Box<dyn FnMut(&'static str, i64, i64)>;

/// How a gateway connection started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayOutcome {
  /// The previous session continued; missed events follow on the connection.
  Resumed,
  /// A new session: events in between were lost, so state was refetched over REST.
  Fresh,
}

/// A connection heard from this recently is resumed with its first reads beside the answer; after
/// longer (an app started again, a laptop that slept) the session is likely gone and the reads wait
/// for the answer, so a refused resume costs no reads. Well under the server's default window.
const LIKELY_RESUMABLE_MS: i64 = 60_000;
/// Added to the server's resume window before a session counts as forgotten: the server notices a
/// silently dead connection only after its heartbeat timeout, and starts the window then.
const RESUME_SLACK_MS: i64 = 45_000;
/// The guest list is read at most this often for gateway events.
const EXPIRING_GUESTS_MIN_REFRESH_MS: i64 = 5_000;
/// The longest a group of received messages stays open ([`Client::handle_frames`], issue #2610):
/// the read lanes wait for the store's write lock no longer than one of the engine's turns (#2594).
/// A read waiting at the store, or the client's turn at the UI's thread, ends it sooner.
const MAX_RECEIVED_GROUP_MS: i64 = 50;
/// [`GatewayEvent::kind`] of a received message.
const RECEIVED_KIND: &str = "message_create";

/// Most frames a caller hands [`Client::handle_frames`] at once: received messages waiting on the
/// connection right behind the frame at hand ([`is_received_message`]). Bounds what one call holds
/// in memory and how long the caller's other work waits.
pub const MAX_BATCHED_FRAMES: usize = 64;

/// How long each step of the handshake (socket and `hello`, the answer to `resume` or `identify`)
/// may take when the caller doesn't say: a server that accepts the socket and then stays silent must
/// not hold the reconnect loop forever. Generous: on a saturated link one round trip can take
/// seconds, and an answer that comes late is still an answer (issue #1064).
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest one frame may take to go out. A gateway frame is small: a send that waits longer has
/// a socket whose buffer doesn't drain, which is a half-open connection after a network change (the
/// kernel reports it only when its retransmissions give up, minutes later). The caller then replaces
/// the connection, as after any failed send. Long against a slow link's round trip, short against the
/// heartbeat, so a dead connection is noticed within one heartbeat interval.
pub const GATEWAY_SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// A gateway connection that finished its handshake.
pub struct GatewayStart<G> {
  pub connection: G,
  pub outcome: GatewayOutcome,
  /// The heartbeat interval the server asked for in `hello`.
  pub heartbeat_interval: Duration,
  /// What arrived on the connection while the full sync ran; to be applied before anything newer.
  pub held: HeldFrames,
}

/// How [`Client::start_gateway`] runs the handshake and keeps the connection alive during the
/// sync that follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GatewayTiming {
  /// How long each handshake step may take (socket and `hello`, the answer to `identify`/`resume`).
  pub handshake_timeout: Duration,
  /// Longest heartbeat interval, also when the server's `hello` allows more.
  pub max_heartbeat: Duration,
  /// How much is held while long work runs ([`HeldFrames`]).
  pub held_limits: HeldLimits,
}

/// Bounds of [`HeldFrames`]: beyond either the connection isn't read until the work is done (the
/// server then drops it as too slow, and the client resumes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldLimits {
  pub max_frames: usize,
  /// The frames' size as JSON, as they came over the wire.
  pub max_bytes: usize,
}

/// Frames that arrived while [`keep_alive`] ran other work, in their order, to be applied once it is
/// done. A closed connection or a failed read or heartbeat is held too, as the last entry.
#[derive(Debug, Default)]
pub struct HeldFrames {
  frames: VecDeque<Option<Result<GatewayServerMessage, ApiError>>>,
  bytes: usize,
  is_closed: bool,
  heartbeats_sent: u32,
  /// Whether the server answered meanwhile (a heartbeat answer or any other frame).
  was_heard: bool,
}

/// What [`HeldFrames`] says about the time the work ran, taken once by the supervisor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeptAlive {
  pub heartbeats_sent: u32,
  pub was_heard: bool,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Connects the gateway, resuming the stored session if possible; a fresh session triggers a
  /// full sync. Process the returned connection with [`Self::pump`] or [`Self::run_gateway`].
  /// Frames that arrive during the sync are lost; apps use [`Self::start_gateway`] through the
  /// connection supervisor.
  pub async fn connect_gateway(&mut self) -> Result<(A::Gateway, GatewayOutcome), CoreError> {
    let start = self.start_gateway(GatewayTiming::default()).await?;
    Ok((start.connection, start.outcome))
  }

  /// Remembers what the device says about its activity, so the next gateway session identifies
  /// with it instead of claiming to be active (the shells send the report on the live connection).
  pub fn set_device_activity(&mut self, activity: DeviceActivity) {
    self.device_activity = activity;
  }

  /// What the device last said about its activity ([`Self::set_device_activity`]); a resumed
  /// session hears it again, since the server keeps what it last knew (docs/gateway.md).
  pub fn device_activity(&self) -> &DeviceActivity {
    &self.device_activity
  }

  /// Like [`Self::connect_gateway`], with a deadline for every handshake step and the heartbeat
  /// interval from `hello`. The connection keeps sending heartbeats while the sync after the
  /// handshake runs, which can take minutes on a workspace that grew (issue #325); what arrives
  /// meanwhile comes back in [`GatewayStart::held`]. A rejected token comes back as an API error
  /// with status 401 ([`CoreError::is_sign_in_required`]).
  /// Runs `answered` once the server answers the next [`Self::start_gateway`]'s `identify` or
  /// `resume`: from then on events flow, while the catch-up may still take long (the status
  /// shows connected meanwhile, not connecting).
  pub fn on_gateway_answered(&mut self, answered: Box<dyn FnOnce() + Send>) {
    self.maybe_on_answered = Some(answered);
  }

  pub async fn start_gateway(
    &mut self,
    timing: GatewayTiming,
  ) -> Result<GatewayStart<A::Gateway>, CoreError> {
    // Events may have been missed while disconnected: every group is caught up again before the
    // outbox sends into it, and the welcomes are read again before a spent key package goes
    // (issue #395).
    self.mls_current.clear();
    self.are_welcomes_synced = false;
    // A replay cut short by the drop is not waited for; this connection brings its own.
    self.maybe_replay_left = None;
    // An earlier connection's catch-up that was dropped half way leaves nothing behind.
    self.maybe_live_catch_up = None;
    self.drop_read_ahead();
    self.trace_start();
    let outcome = match self.start_gateway_traced(timing).await {
      Err(CoreError::Api(error)) if error.is_proof_refusal() => self.after_proof_refusal(timing, error).await,
      outcome => outcome,
    };
    // Answers no step took this time must not stand in for a later read.
    self.drop_read_ahead();
    // A connection that failed before the answer leaves no hook for the next one.
    self.maybe_on_answered = None;
    if outcome.is_ok() {
      self.maybe_last_heard_ms = Some(self.now_ms());
      self.note_older_history_connection()?;
      self.note_backlog_connection();
    }
    outcome
  }

  /// The sync stops (the app went to the background) with its connection up: the session's window
  /// starts now, which the next connect compares with, also after a restart of the app.
  pub fn note_gateway_closing(&mut self) {
    let now = self.now_ms();
    self.maybe_last_heard_ms = Some(now);
    if let Some(session) = &mut self.sync.maybe_gateway_session {
      session.maybe_heard_at_ms = Some(now);
      if let Err(error) = self.persist_sync() {
        tracing::debug!(%error, "when the gateway was last heard not kept");
      }
    }
  }

  /// Whether the server has surely forgotten the session: this device last heard from it longer ago
  /// than the window the server named, plus a heartbeat's slack (a connection that died silently is
  /// noticed by the server only after its heartbeat timeout). Unknown window or time: try to resume.
  fn is_resume_hopeless(&self, session: &GatewaySession) -> bool {
    let Some(window_ms) = session
      .maybe_resume_window_ms
      .and_then(|window| i64::try_from(window).ok())
    else {
      return false;
    };
    let Some(heard_ms) = self.maybe_last_heard_ms.max(session.maybe_heard_at_ms) else {
      return false;
    };
    self.now_ms().saturating_sub(heard_ms) > window_ms.saturating_add(RESUME_SLACK_MS)
  }

  fn report_answered(&mut self) {
    if let Some(answered) = self.maybe_on_answered.take() {
      answered();
    }
    // The connection banner goes away now, not after the catch-up.
    self.note_sync_progress();
  }

  /// The server refused the first frame's proof, which ends the connection: it had an old nonce (a
  /// `dpop_nonce` frame brought the new one), or a date the server doesn't take. One more connection
  /// with what was learned, never more (e2ee.md §3.1.2). A frame has no `Date` to correct the clock
  /// with, so a request answers that first; if it fails too, trying again would change nothing.
  async fn after_proof_refusal(
    &mut self,
    timing: GatewayTiming,
    error: ApiError,
  ) -> Result<GatewayStart<A::Gateway>, CoreError> {
    if error.error_code() == Some(&ErrorCode::InvalidDpopProof) && self.api.me().await.is_err() {
      return Err(error.into());
    }
    tracing::debug!(%error, "the gateway refused the proof, connecting once more");
    self.start_gateway_traced(timing).await
  }

  async fn start_gateway_traced(
    &mut self,
    timing: GatewayTiming,
  ) -> Result<GatewayStart<A::Gateway>, CoreError> {
    let _step = crate::timing::step("gateway_connect");
    let handshake_timeout = timing.handshake_timeout;
    if let Some(session) = &self.sync.maybe_gateway_session
      && self.is_resume_hopeless(session)
    {
      // Away for longer than the server keeps sessions: a resume would cost a whole connection
      // only to be refused (a phone back from the pocket after minutes).
      self.sync.maybe_gateway_session = None;
      self.persist_sync()?;
      self.trace_lap("resume window passed");
    }
    if let Some(session) = self.sync.maybe_gateway_session.clone() {
      let token = self.api.gateway_token().await?;
      let resume = GatewayClientMessage::Resume {
        maybe_dpop_proof: self.api.first_frame_proof(GATEWAY_PATH, &token).await?,
        token,
        session_id: session.session_id,
        last_seq: session.last_seq,
        device_id: self.account.device_id,
      };
      let (mut connection, heartbeat_interval) = self.open_gateway(handshake_timeout, &resume).await?;
      self.trace_lap("socket and hello");
      // The reads once per connection go out while the server answers: the session kept every
      // event since the device was last connected, so nothing read now can miss a change (#714).
      let is_likely_resumable = self
        .maybe_last_heard_ms
        .is_some_and(|heard| self.now_ms().saturating_sub(heard) < LIKELY_RESUMABLE_MS);
      let known = self.known_people_ahead()?;
      let (answer, maybe_read_ahead) =
        futures_util::join!(self.handshake_answer(&mut connection, handshake_timeout), async {
          if is_likely_resumable {
            Some(self.read_resumed(known.clone()).await)
          } else {
            None
          }
        },);
      match answer? {
        GatewayServerMessage::Resumed { replayed } => {
          self.report_answered();
          self.read_ahead = match maybe_read_ahead {
            Some(read_ahead) => read_ahead,
            None => self.read_resumed(known).await,
          };
          if replayed > 0 {
            // `GET /unread` already counts the replayed messages (see `resync_live_state`).
            self.read_ahead.read_state = None;
          }
          self.trace_lap("resume answer and first reads");
          // A resumed session skips the full sync; the own name may still be missing from older
          // stores.
          self.refresh_own_summary().await;
          let mut held = HeldFrames::default();
          if replayed == 0 {
            let heartbeat = heartbeat_interval.min(timing.max_heartbeat);
            keep_alive(
              &mut connection,
              heartbeat,
              heartbeat,
              timing.held_limits,
              &mut held,
              self.resync_live_state(),
            )
            .await?;
          } else {
            self.maybe_replay_left = Some(replayed);
          }
          self.refresh_link_requests().await;
          self.trace_lap("link requests");
          self.refresh_admin_join_requests_after_connect().await;
          self.refresh_expiring_guests_after_connect().await;
          self.trace_finish("resumed");
          return Ok(GatewayStart {
            connection,
            outcome: GatewayOutcome::Resumed,
            heartbeat_interval,
            held,
          });
        },
        GatewayServerMessage::SessionInvalid => {
          // The server forgot the session (a restart, or the resume window passed) and closes this
          // connection. Forget it here too, or every reconnect would try it again forever.
          self.sync.maybe_gateway_session = None;
          self.persist_sync()?;
          self.trace_lap("resume refused");
        },
        GatewayServerMessage::Error { error } => return Err(rejected(error)),
        other => {
          return Err(CoreError::Gateway(format!(
            "unexpected answer to resume: {other:?}"
          )));
        },
      }
    }
    // The first reads wait for `ready`: a change between a read and the new session would reach
    // neither (#714).
    // Events of a new session follow a gap: they move no head until its full sync caught up.
    self.live_heads = LiveHeads::Paused;
    let token = self.api.gateway_token().await?;
    let identify = GatewayClientMessage::Identify {
      maybe_dpop_proof: self.api.first_frame_proof(GATEWAY_PATH, &token).await?,
      token,
      device_id: self.account.device_id,
      activity: self.device_activity.clone(),
    };
    let (mut connection, heartbeat_interval) = self.open_gateway(handshake_timeout, &identify).await?;
    self.trace_lap("socket and hello");
    let (session_id, maybe_resume_window_ms) =
      match self.handshake_answer(&mut connection, handshake_timeout).await? {
        GatewayServerMessage::Ready {
          session_id,
          maybe_resume_window_ms,
          ..
        } => {
          self.trace_lap("identify answer");
          self.report_answered();
          (session_id, maybe_resume_window_ms)
        },
        GatewayServerMessage::Error { error } => return Err(rejected(error)),
        other => {
          return Err(CoreError::Gateway(format!(
            "unexpected answer to identify: {other:?}"
          )));
        },
      };
    let heartbeat = heartbeat_interval.min(timing.max_heartbeat);
    // What arrives meanwhile is held, and the catch-up applies what it may between its steps
    // (issue #1021): a message to a conversation already caught up shows now, not at the end.
    let shared = Arc::new(Mutex::new(HeldFrames::default()));
    self.maybe_live_catch_up = Some(LiveDuringCatchUp::new(shared.clone()));
    let synced = keep_alive(
      &mut connection,
      heartbeat,
      heartbeat,
      timing.held_limits,
      &*shared,
      self.sync_fresh_session(session_id, maybe_resume_window_ms),
    )
    .await;
    if let Some(live) = self.maybe_live_catch_up.take()
      && live.applied > 0
    {
      tracing::info!(applied = live.applied, "live events applied during the catch-up");
    }
    synced?;
    let held = std::mem::take(&mut *shared.lock().unwrap_or_else(PoisonError::into_inner));
    self.refresh_link_requests().await;
    self.trace_lap("link requests");
    self.refresh_admin_join_requests_after_connect().await;
    self.refresh_expiring_guests_after_connect().await;
    self.trace_finish("fresh");
    Ok(GatewayStart {
      connection,
      outcome: GatewayOutcome::Fresh,
      heartbeat_interval,
      held,
    })
  }

  /// After `identify`: the full sync, then the session is kept. Only once the sync succeeded: a
  /// stored session makes the next connect resume instead of syncing, so a failed sync would
  /// otherwise leave its gap unfilled forever.
  async fn sync_fresh_session(
    &mut self,
    session_id: String,
    maybe_resume_window_ms: Option<u64>,
  ) -> Result<(), CoreError> {
    let _step = crate::timing::step("gateway_fresh_sync");
    // Boxed: this future is large, and it would sit in everything that connects, up to the app's tasks.
    Box::pin(self.full_sync()).await?;
    // Events the catch-up applied early were part of this session: a resume starts after them.
    let last_seq = self.maybe_live_catch_up.as_ref().map_or(0, |live| live.max_seq);
    self.sync.maybe_gateway_session = Some(GatewaySession {
      session_id,
      last_seq,
      maybe_resume_window_ms,
      maybe_heard_at_ms: Some(self.now_ms()),
    });
    self.persist_sync()?;
    // The full sync already read the counters; the UI still reads what only it keeps.
    self.finish_connection().await
  }

  /// After a resumed connection, once the missed events were replayed: counters are read once, so a
  /// count that drifted (an event lost before this device stored it) is repaired on every connect
  /// instead of by a timer (issue #183). Not before the replay has drained: `GET /unread` already
  /// counts the replayed messages, and its `counted_through` must lie after them. One request each
  /// for threads and counts. A failed read doesn't fail the connection: the events
  /// keep the counts current, the next connect retries.
  async fn resync_live_state(&mut self) -> Result<(), CoreError> {
    if let Err(error) = self.refresh_read_state().await {
      tracing::warn!(%error, "could not read the unread counts after resuming");
    }
    self.trace_lap("read state");
    self.finish_connection().await
  }

  /// Every connection, once caught up: presence and the running calls are read again (events in
  /// between were lost), then
  /// the connection is counted, which tells the UI and the upkeep to do their once-per-connection
  /// reads. A failed presence read doesn't fail the connection; the next one retries.
  async fn finish_connection(&mut self) -> Result<(), CoreError> {
    let _step = crate::timing::step("gateway_finish_connection");
    if let Err(error) = self.refresh_known_presence().await {
      tracing::warn!(%error, "could not read presence after connecting");
    }
    self.trace_lap("presence");
    // Call events in between may have been lost (issue #976).
    if let Err(error) = self.reconcile_calls().await {
      tracing::warn!(%error, "could not read the running calls after connecting");
    }
    self.trace_lap("calls");
    // Events about recoveries in between may have been lost.
    self.is_org_recovery_stale = true;
    self.identity_resets.is_stale = true;
    self.maybe_org_recovery_failed_ms = None;
    read_state::update_marks(&self.store, |marks| {
      marks.connections += 1;
      // Meeting updates in between may have been lost.
      marks.meetings += 1;
    })
  }

  /// How many gateway connections this device made (fresh or resumed), counted once each was
  /// caught up. Work that only has to happen once per connection compares it with the value it
  /// saw last ([`crate::upkeep::Upkeep`]). `None` if the store can't be read.
  pub fn gateway_connections(&self) -> Option<u64> {
    read_state::marks(&self.store)
      .inspect_err(|error| tracing::warn!(%error, "could not read the connection count"))
      .ok()
      .map(|marks| marks.connections)
  }

  /// The roster or the policy may have changed, and with them the org recovery key or whom it covers:
  /// the backup key's wrap follows (security review B4), now rather than at the next connection.
  async fn sync_workspace_and_recovery(&mut self) -> Result<(), CoreError> {
    self.sync_workspace().await?;
    if let Err(error) = Box::pin(self.reconcile_org_recovery()).await {
      tracing::warn!(%error, "could not bring the org recovery wrap up to date");
    }
    Ok(())
  }

  /// The token the handshake sends (`identify`/`resume`).
  pub(crate) async fn gateway_token(&self) -> Result<String, ApiError> {
    self.api.gateway_token().await
  }

  /// The server's answer to the first frame. A `dpop_nonce` frame comes before the answer that needs
  /// it, and is kept for the next proof.
  async fn handshake_answer(
    &self,
    connection: &mut A::Gateway,
    timeout: Duration,
  ) -> Result<GatewayServerMessage, CoreError> {
    loop {
      match receive(connection, timeout).await? {
        GatewayServerMessage::DpopNonce { nonce } => self.api.note_dpop_nonce(&nonce),
        answer => return Ok(answer),
      }
    }
  }

  /// A new gateway connection after the server's `hello`, with `first` (`identify` or `resume`)
  /// sent, and the heartbeat interval the server asked for.
  async fn open_gateway(
    &self,
    handshake_timeout: Duration,
    first: &GatewayClientMessage,
  ) -> Result<(A::Gateway, Duration), CoreError> {
    let opened = within(handshake_timeout, async {
      let mut connection = self.api.connect_gateway().await?;
      let hello = receive(&mut connection, handshake_timeout).await?;
      Ok::<_, CoreError>((connection, hello))
    })
    .await??;
    match opened {
      (
        mut connection,
        GatewayServerMessage::Hello {
          heartbeat_interval_ms,
        },
      ) => {
        send_within(&mut connection, first, GATEWAY_SEND_TIMEOUT).await?;
        Ok((connection, Duration::from_millis(heartbeat_interval_ms)))
      },
      (_, other) => Err(CoreError::Gateway(format!("expected hello, got {other:?}"))),
    }
  }

  /// Applies every frame that is already waiting on the connection, without blocking, received
  /// messages in groups ([`Self::handle_frames`]). Returns how many frames were handled;
  /// `Err(Gateway)` if the connection closed.
  pub async fn pump(&mut self, connection: &mut A::Gateway) -> Result<usize, CoreError> {
    let mut handled = 0;
    let mut maybe_next = None;
    loop {
      let next = match maybe_next.take() {
        Some(next) => next,
        None => match connection.receive().now_or_never() {
          Some(next) => next,
          None => return Ok(handled),
        },
      };
      let frame = match next {
        Some(frame) => frame?,
        None => return Err(CoreError::Gateway("connection closed".into())),
      };
      let frames = batch_ready(frame, || {
        let ready = connection.receive().now_or_never()?;
        match ready {
          Some(Ok(frame)) if is_received_message(&frame) => Some(frame),
          other => {
            maybe_next = Some(other);
            None
          },
        }
      });
      handled += frames.len();
      self.handle_frames(frames).await?;
    }
  }

  /// `timer` hears of every gateway event applied from now on: its kind and when it started and
  /// ended (client clock, Unix milliseconds). The app uses it to name what held the sync thread.
  pub fn set_event_timer(&mut self, timer: EventTimer) {
    self.maybe_event_timer = Some(timer);
  }

  /// Applies one frame from the server.
  pub async fn handle_frame(&mut self, frame: GatewayServerMessage) -> Result<(), CoreError> {
    self.handle_frames(vec![frame]).await
  }

  /// Applies `frames` from the server, in their order (issue #2610). Each received message is one
  /// group of writes with everything it changes, its unread note, its row and the conversation's
  /// summary, the content head and the session's cursor: after a crash the store holds all of it or
  /// none, and the event comes again on the resumed session. Consecutive received messages share a
  /// group, up to [`MAX_RECEIVED_GROUP_MS`]. Callers hand over the messages waiting behind the
  /// frame at hand ([`batch_ready`]).
  pub async fn handle_frames(&mut self, frames: Vec<GatewayServerMessage>) -> Result<(), CoreError> {
    self.maybe_last_heard_ms = Some(self.now_ms());
    let mut received = Vec::new();
    for frame in frames {
      match frame {
        GatewayServerMessage::Event {
          seq,
          event: GatewayEvent::MessageCreate { message },
        } => received.push((seq, message)),
        other => {
          self.receive_live_messages(std::mem::take(&mut received)).await?;
          self.handle_other_frame(other).await?;
        },
      }
    }
    self.receive_live_messages(received).await?;
    self.refresh_stale_expiring_guests().await;
    self.refresh_stale_user_groups().await;
    Ok(())
  }

  /// `messages`, received on the gateway in this order, in groups of writes
  /// ([`Self::handle_frames`]). A group ends at the replay's last event, so the resync after it
  /// ([`Self::note_replayed_event`]) comes before what was sent live.
  async fn receive_live_messages(&mut self, messages: Vec<(u64, MessageResponse)>) -> Result<(), CoreError> {
    let mut messages = messages.into_iter().peekable();
    while messages.peek().is_some() {
      let applied = self.receive_live_group(&mut messages)?;
      self.apply_pending_changes().await?;
      for _ in 0..applied {
        self.note_replayed_event().await?;
      }
      if messages.peek().is_some() {
        self.hand_back_thread().await;
      }
    }
    Ok(())
  }

  /// One group of [`Self::receive_live_messages`]: the messages it took. The cursor is kept with
  /// the messages applied, also when one fails (the error ends the connection; the failed event
  /// comes again on the next).
  fn receive_live_group(
    &mut self,
    messages: &mut std::iter::Peekable<std::vec::IntoIter<(u64, MessageResponse)>>,
  ) -> Result<usize, CoreError> {
    let max_messages = self
      .maybe_replay_left
      .map_or(usize::MAX, |left| usize::try_from(left).unwrap_or(usize::MAX))
      .max(1);
    self.atomically(|client| {
      let began_ms = client.now_ms();
      let mut applied = 0;
      let mut outcome = Ok(());
      while applied < max_messages
        && let Some((seq, message)) = messages.next()
      {
        outcome = client.receive_live_event(seq, message);
        if outcome.is_err() {
          break;
        }
        applied += 1;
        if client.is_received_group_over(began_ms) {
          break;
        }
      }
      client.persist_sync()?;
      outcome.map(|()| applied)
    })
  }

  /// One received message of a group: applied, timed and traced as an event, the session's cursor
  /// moved past it (kept by the group).
  fn receive_live_event(&mut self, seq: u64, message: MessageResponse) -> Result<(), CoreError> {
    // Tracing (docs/tracing.md): each event received and applied, named by its kind.
    let span = tracing::trace_span!(
      "gateway.event",
      kind = RECEIVED_KIND,
      error = tracing::field::Empty
    );
    let _entered = span.enter();
    let started_ms = self.now_ms();
    let conversation = message.conversation_id;
    let entry = LiveEntry::Message(message.id);
    let applied = self
      .receive_live_message(message)
      .and_then(|()| self.note_live_entry(conversation, entry));
    let ended_ms = self.now_ms();
    if let Some(timer) = &mut self.maybe_event_timer {
      timer(RECEIVED_KIND, started_ms, ended_ms);
    }
    if applied.is_err() {
      span.record("error", "apply");
    }
    applied?;
    self.note_event_seq(seq);
    Ok(())
  }

  /// A message received live: the message itself, whose row moves the conversation's counts
  /// (docs/unread-model.md §4.6: the server's counts are a hint, never counted up here), and the
  /// delivery tick it earns. Synchronous, so it runs inside a group of writes.
  pub(super) fn receive_live_message(&mut self, message: MessageResponse) -> Result<(), CoreError> {
    self.clear_typing(message.conversation_id, message.sender_user_id);
    let conversation = message.conversation_id;
    self.receive_message(message)?;
    self.note_delivered(conversation)
  }

  /// Whether a group of received messages begun at `began_ms` ends after the message at hand.
  fn is_received_group_over(&self, began_ms: i64) -> bool {
    self.is_group_turn_over(began_ms) || self.now_ms().saturating_sub(began_ms) >= MAX_RECEIVED_GROUP_MS
  }

  /// The session's cursor past event `seq`, heard now; kept by the next [`Self::persist_sync`].
  fn note_event_seq(&mut self, seq: u64) {
    let now = self.now_ms();
    if let Some(session) = &mut self.sync.maybe_gateway_session {
      session.last_seq = session.last_seq.max(seq);
      session.maybe_heard_at_ms = Some(now);
    }
  }

  /// A frame other than a received message.
  async fn handle_other_frame(&mut self, frame: GatewayServerMessage) -> Result<(), CoreError> {
    match frame {
      GatewayServerMessage::Event { seq, event } => {
        // Tracing (docs/tracing.md): each event received and applied, named by its kind.
        let span = tracing::trace_span!(
          "gateway.event",
          kind = event.kind(),
          error = tracing::field::Empty
        );
        let kind = event.kind();
        let started_ms = self.now_ms();
        let applied = self.apply_event(seq, event).instrument(span.clone()).await;
        let ended_ms = self.now_ms();
        if let Some(timer) = &mut self.maybe_event_timer {
          timer(kind, started_ms, ended_ms);
        }
        if applied.is_err() {
          span.record("error", "apply");
        }
        applied?;
      },
      GatewayServerMessage::SessionInvalid => {
        self.sync.maybe_gateway_session = None;
        self.persist_sync()?;
      },
      GatewayServerMessage::Error { error } => return Err(CoreError::Gateway(error.message)),
      _ => {},
    }
    Ok(())
  }

  /// One event: applied, the session's sequence number moved on and kept.
  async fn apply_event(&mut self, seq: u64, event: GatewayEvent) -> Result<(), CoreError> {
    let maybe_entry = live_entry(&event);
    self.handle_event(event).await?;
    if let Some((conversation, entry)) = maybe_entry {
      self.note_live_entry(conversation, entry)?;
    }
    self.apply_pending_changes().await?;
    self.note_event_seq(seq);
    self.persist_sync()?;
    self.note_replayed_event().await
  }

  /// Reads the guest list after a change, but not after each of a sweep's or a bulk action's many
  /// events: those would hold up the messages behind them. The first reads at once; what follows
  /// waits for a frame after [`EXPIRING_GUESTS_MIN_REFRESH_MS`], at the latest the next heartbeat's
  /// answer.
  async fn refresh_stale_expiring_guests(&mut self) {
    let now = self.now_ms();
    let is_due = self
      .maybe_expiring_guests_read_ms
      .is_none_or(|read| now.saturating_sub(read) >= EXPIRING_GUESTS_MIN_REFRESH_MS);
    if !self.are_expiring_guests_stale || !is_due {
      return;
    }
    self.are_expiring_guests_stale = false;
    self.maybe_expiring_guests_read_ms = Some(now);
    if let Err(error) = self.refresh_expiring_guests().await {
      // Not fatal: the next connect reads the list again.
      tracing::debug!(%error, "could not read the guests ending soon");
    }
  }

  /// Whether the events a resumed session replays are still coming: what the device missed while
  /// it was away (a channel it was added to, its welcome) is only there once they are handled. A
  /// host that waits for the catch-up waits for this too.
  pub fn is_replaying(&self) -> bool {
    self.maybe_replay_left.is_some()
  }

  /// Counts down the resume replay (the server sends it right after `resumed`, before any live
  /// event); the last replayed event triggers the resync.
  async fn note_replayed_event(&mut self) -> Result<(), CoreError> {
    let Some(left) = self.maybe_replay_left else {
      return Ok(());
    };
    if left > 1 {
      self.maybe_replay_left = Some(left - 1);
      return Ok(());
    }
    self.maybe_replay_left = None;
    self.resync_live_state().await
  }

  /// Runs a connection until it closes, sending a heartbeat every `heartbeat`.
  pub async fn run_gateway(
    &mut self,
    connection: &mut A::Gateway,
    heartbeat: Duration,
  ) -> Result<(), CoreError> {
    let mut tick = Box::pin(platform::sleep(heartbeat));
    loop {
      let next = match select(Box::pin(connection.receive()), &mut tick).await {
        Either::Left((maybe_frame, _)) => Some(maybe_frame),
        Either::Right(((), _)) => None,
      };
      match next {
        Some(Some(frame)) => self.handle_frame(frame?).await?,
        Some(None) => return Ok(()),
        None => {
          send_within(connection, &GatewayClientMessage::Heartbeat, GATEWAY_SEND_TIMEOUT).await?;
          tick = Box::pin(platform::sleep(heartbeat));
        },
      }
    }
  }

  pub(super) async fn handle_event(&mut self, event: GatewayEvent) -> Result<(), CoreError> {
    match event {
      // Live messages take `receive_live_messages`; this is the catch-up's way (`live_catch_up`).
      GatewayEvent::MessageCreate { message } => {
        self.atomically(|client| client.receive_live_message(message))
      },
      GatewayEvent::MlsMessage { message } => {
        if message.kind == MlsMessageKind::Welcome {
          if message.maybe_recipient_device_id == Some(self.account.device_id) {
            self.join_from_welcome(&message).await?;
          }
          return Ok(());
        }
        if self.process_mls(&message).await? == MlsProgress::NeedsBacklog {
          self.sync_mls(message.conversation_id).await?;
        }
        Ok(())
      },
      GatewayEvent::MembershipAdd { conversation_id, .. } => self.refresh_conversation(conversation_id).await,
      GatewayEvent::ConversationUpdate { conversation_id } => {
        self.refresh_conversation(conversation_id).await?;
        // A finished import sends no messages, only this update (e2ee.md §4.10).
        self.load_finished_import(conversation_id).await
      },
      GatewayEvent::ConversationDelete {
        conversation_id,
        maybe_signed_deletion,
        maybe_signed_space_deletion,
      } => {
        self
          .note_deletion_event(
            conversation_id,
            maybe_signed_deletion,
            maybe_signed_space_deletion,
          )
          .await
      },
      GatewayEvent::MembershipRemove {
        conversation_id,
        user_id,
      } => {
        if user_id == self.account.user_id {
          self.forget_conversation(conversation_id)
        } else {
          self.canvas_presence.forget_user(conversation_id, user_id);
          // Only a hint: the server's word doesn't make this device sign a removal (security
          // review A8). The remover's client, or an admin's signed change, removes them from the
          // group; if neither comes, the admin console lists who is left in the group (#661).
          self.refresh_conversation(conversation_id).await?;
          self.note_group_leftovers(conversation_id)?;
          if let Err(error) = self.check_group_leftovers(conversation_id).await {
            tracing::debug!(conversation_id = %conversation_id, %error, "could not check users left in the group yet");
          }
          // A meeting guest whose session ended: their leaves go with a signed removal (queued
          // above, only for guests the signed roster doesn't vouch for). A failure is retried on
          // the next sync.
          if let Err(error) = self.apply_meeting_removals(conversation_id).await {
            tracing::warn!(conversation_id = %conversation_id, %error, "removing a guest from the meeting chat's group did not go through yet");
          }
          Ok(())
        }
      },
      GatewayEvent::PresenceUpdate {
        user_id,
        state,
        maybe_status,
      } => {
        records::put_json(&self.store, Table::Presence, &user_id.to_string(), &state)?;
        read_state::note_announced_presence(
          &self.store,
          self.with_queued_own_status(UserPresence {
            user_id,
            state: state.clone(),
            maybe_status,
            maybe_last_seen: None,
          })?,
          self.settings.max_announced_presence,
        )?;
        if state == teamcraft_proto::PresenceState::Offline {
          // The server records "last seen" when the person stops being active; the event doesn't
          // carry it. Forgotten here and read when the UI shows the person (`ui_last_seen`), so
          // people going offline cost no request while nobody looks (issue #252).
          self
            .store
            .delete(Table::Presence, &super::people::last_seen_key(user_id))?;
        } else {
          let record = super::people::LastSeenRecord {
            maybe_at_ms: None,
            fetched_at_ms: self.now_ms(),
          };
          records::put_json(
            &self.store,
            Table::Presence,
            &super::people::last_seen_key(user_id),
            &record,
          )?;
        }
        Ok(())
      },
      GatewayEvent::SpaceUpdate { .. } => self.refresh_spaces().await,
      GatewayEvent::SpaceMemberAdd { .. } | GatewayEvent::SpaceMemberRemove { .. } => {
        // Team calendars come and go with the space (docs/calendar.md §4.2), and a joiner goes into
        // the groups of the space-wide meetings this device hosts with the next read of the
        // meetings (§6.5).
        #[cfg(feature = "ui")]
        self.note_calendar_list_stale()?;
        read_state::update_marks(&self.store, |marks| marks.meetings += 1)?;
        self.refresh_spaces().await
      },
      GatewayEvent::WorkspaceUpdate { kind, .. } => {
        // After a handover the new owner has the policy to sign under the new roster, and the previous
        // owner could otherwise still sign one naming an older roster (A7).
        let is_roster = kind == teamcraft_proto::WorkspaceLogKind::Roster;
        if is_roster {
          self.note_role_evidence_update();
        }
        let synced = self.sync_workspace_and_recovery().await;
        if is_roster {
          // Who may sign custom emoji and sticker packs follows the roster: verified again with
          // the next read.
          read_state::update_marks(&self.store, |marks| {
            marks.custom_emoji += 1;
            marks.sticker_packs += 1;
          })?;
        }
        synced
      },
      GatewayEvent::RoleEvidenceUpdate => {
        self.note_role_evidence_update();
        Ok(())
      },
      GatewayEvent::LeaverUpdate => {
        self.note_leaver_update();
        Ok(())
      },
      GatewayEvent::ChannelRolesUpdate { conversation_id, .. } => {
        self.sync_channel_roles(conversation_id).await
      },
      // The user's own device that revoked it signs the removal (`Client::revoke_device`); the
      // user's other devices finish it if the signed device list says so (#232).
      GatewayEvent::DeviceRemove { user_id, device_id } => {
        if device_id == self.account.device_id {
          tracing::warn!("this device was revoked; it will no longer receive messages");
        }
        tracing::debug!(user_id = %user_id, "device revoked on the server");
        if user_id == self.account.user_id {
          self.queue_revocation_check(device_id)?;
        }
        Ok(())
      },
      GatewayEvent::TypingStart {
        conversation_id,
        user_id,
        maybe_thread_id,
      } => {
        self.note_typing(conversation_id, maybe_thread_id, user_id);
        Ok(())
      },
      GatewayEvent::CanvasPresence {
        conversation_id,
        user_id,
        device_id,
        sealed,
      } => {
        self.note_canvas_presence(conversation_id, user_id, device_id, sealed.as_slice());
        Ok(())
      },
      GatewayEvent::DeviceAdd { user_id, device_id } => self.queue_device_addition(user_id, device_id),
      GatewayEvent::ThreadUpdate {
        conversation_id,
        thread_id,
        state,
      } => crate::thread_read::apply_update(&self.store, conversation_id, thread_id, &state),
      GatewayEvent::NotificationSettingsUpdate => self.refresh_notification_settings().await,
      GatewayEvent::UnreadUpdate {
        conversation_id,
        unread_count,
        mention_count,
      } => crate::count_hint::note_server_counts(&self.store, conversation_id, unread_count, mention_count),
      GatewayEvent::AttachmentLimitUpdate { max_attachment_bytes } => {
        self.store_attachment_limit(Some(max_attachment_bytes))
      },
      // The UI reads the announcement itself; the mark tells it to do so now.
      GatewayEvent::AnnouncementUpdate => {
        read_state::update_marks(&self.store, |marks| marks.announcements += 1)
      },
      GatewayEvent::ReadReceipt {
        conversation_id,
        user_id,
        message_id,
      } => read_state::note_read_receipt(&self.store, conversation_id, user_id, message_id),
      GatewayEvent::DeliveryUpdate {
        conversation_id,
        message_id,
      } => read_state::note_delivered_to_others(&self.store, conversation_id, message_id),
      GatewayEvent::MessageAck {
        conversation_id,
        message_id,
        user_id,
      } => read_state::note_acknowledgement(&self.store, conversation_id, message_id, user_id),
      // Another of the user's devices changed the key bag (account data: saved items, drafts,
      // backgrounds, pins): the only way it arrives between connections (issue #252).
      GatewayEvent::KeyBagUpdate { version } if version > self.sync.key_bag_version => {
        self.sync_account_data().await
      },
      GatewayEvent::KeyBagUpdate { .. } => Ok(()),
      // Another device of the user, or the server's release of one (docs/scheduled-messages.md).
      GatewayEvent::BallotBoxChanged {
        conversation_id,
        message_id,
        ballot_count,
        is_closed,
      } => {
        self
          .note_ballot_box_changed(conversation_id, message_id, ballot_count, is_closed)
          .await
      },
      #[cfg(feature = "ui")]
      GatewayEvent::ScheduledMessagesUpdate => {
        // Read by the upkeep, so that a burst of events costs one read.
        self.is_scheduled_list_stale = true;
        Ok(())
      },
      #[cfg(not(feature = "ui"))]
      GatewayEvent::ScheduledMessagesUpdate => Ok(()),
      // Read by the upkeep (docs/calendar.md §11), so a burst of events costs one read.
      #[cfg(feature = "ui")]
      GatewayEvent::CalendarUpdate {
        calendar_id,
        sync_token,
        version,
      } => self.queue_calendar_update(calendar_id, &sync_token, version),
      #[cfg(not(feature = "ui"))]
      GatewayEvent::CalendarUpdate { .. } => Ok(()),
      // The UI (the admin console's) reads the health itself; the mark tells it to now.
      GatewayEvent::HealthAlertUpdate => {
        read_state::update_marks(&self.store, |marks| marks.health_alerts += 1)
      },
      // The UI reads the meetings itself (reminders, the meetings view); the mark tells it to now.
      // A knock too: the UI reads the lobbies with the list, and the organizer's device lets in
      // guests of the meeting link by itself in meetings without a lobby (e2ee.md §4.6).
      GatewayEvent::MeetingUpdate { .. } | GatewayEvent::LobbyJoin { .. } => {
        read_state::update_marks(&self.store, |marks| marks.meetings += 1)
      },
      // Joined or swiped away on another device (#1473): the UI takes this device's notice down.
      GatewayEvent::MeetingNoticeDismiss {
        meeting_id,
        starts_at,
        dismissed_at,
      } => read_state::note_meeting_notice_dismissal(
        &self.store,
        teamcraft_proto::live::LiveMeetingNoticeDismissal {
          meeting_id,
          starts_at,
          dismissed_at,
        },
      ),
      // The list is read again; the change itself is only a hint (issue #212).
      GatewayEvent::GuestExpired { .. } | GatewayEvent::GuestTermsUpdate => {
        self.are_expiring_guests_stale = true;
        Ok(())
      },
      // Read with the event's frame, or batched when a sync changes many groups at once.
      GatewayEvent::UserGroupUpdate { .. } => {
        self.are_user_groups_stale = true;
        Ok(())
      },
      // The UI has the set read again when it next needs it (`want_custom_emoji`).
      GatewayEvent::CustomEmojiUpdate => {
        read_state::update_marks(&self.store, |marks| marks.custom_emoji += 1)
      },
      // Likewise the sticker packs (`want_sticker_packs`).
      GatewayEvent::StickerPacksUpdate => {
        read_state::update_marks(&self.store, |marks| marks.sticker_packs += 1)
      },
      // The next member round reads the requests again, within seconds.
      GatewayEvent::OrgRecoveryUpdate { .. } => {
        self.is_org_recovery_stale = true;
        Ok(())
      },
      // Before the commits that remove the person's old devices, which follow it.
      GatewayEvent::IdentityResetUpdate => {
        self.identity_resets.is_stale = true;
        Box::pin(self.sync_identity_resets()).await.map(|_| ())
      },
      GatewayEvent::SystemEvent { .. } | GatewayEvent::LobbyDecision { .. } => Ok(()),
      // A new name, username or avatar, or the account was deactivated: the cached summary goes.
      GatewayEvent::ProfileUpdate { user_id } => {
        if let Err(error) = self.refresh_user(user_id).await {
          // Not fatal: the next full sync rechecks the people no list names.
          tracing::warn!(%error, "could not refresh a changed profile");
        }
        Ok(())
      },
      GatewayEvent::DeviceLinkRequested { request } => {
        self.note_link_request(request);
        Ok(())
      },
      GatewayEvent::DeviceLinkClosed { request_id, .. } => {
        self.forget_link_request(&request_id);
        Ok(())
      },
      // The list is read again; the change itself is only a hint (admin.md §2.4).
      GatewayEvent::AdminJoinRequestUpdate { .. } => {
        if let Err(error) = self.refresh_admin_join_requests().await {
          // Not fatal: the next connect reads the list again.
          tracing::debug!(%error, "could not read the admin join requests");
        }
        Ok(())
      },
      // Call roster and ringing go to the app's call handling (media runs outside the core).
      GatewayEvent::CallEnd {
        conversation_id,
        call_id,
        ..
      } => {
        self.forget_call(conversation_id, call_id)?;
        // The timeline's line of the call ends with it (docs/notifications.md, "Calls in the timeline").
        self.note_call_end(conversation_id, call_id)?;
        self.emit_call_event(&event);
        Ok(())
      },
      GatewayEvent::CallStart {
        conversation_id,
        call_id,
        started_by,
        started_at,
        ..
      } => {
        self.note_call_start(conversation_id, call_id, started_by, started_at)?;
        self.emit_call_event(&event);
        Ok(())
      },
      GatewayEvent::CallUpdate { .. }
      | GatewayEvent::CallRing { .. }
      | GatewayEvent::CallRingEnd { .. }
      | GatewayEvent::CallMove { .. } => {
        self.emit_call_event(&event);
        Ok(())
      },
      GatewayEvent::Unknown => Ok(()),
    }
  }
}

/// The conversation entry an event brings, which moves the conversation's remembered head once
/// applied (issue #778).
/// `first` and the received messages waiting right behind it (`next_ready`, which answers `None`
/// at the first frame that is none, or once nothing waits), up to [`MAX_BATCHED_FRAMES`]: what a
/// caller hands [`Client::handle_frames`].
pub fn batch_ready(
  first: GatewayServerMessage,
  mut next_ready: impl FnMut() -> Option<GatewayServerMessage>,
) -> Vec<GatewayServerMessage> {
  let mut frames = vec![first];
  if !is_received_message(&frames[0]) {
    return frames;
  }
  while frames.len() < MAX_BATCHED_FRAMES
    && let Some(frame) = next_ready()
  {
    frames.push(frame);
  }
  frames
}

/// Whether `frame` is a message received live, which [`Client::handle_frames`] applies in groups.
pub fn is_received_message(frame: &GatewayServerMessage) -> bool {
  matches!(
    frame,
    GatewayServerMessage::Event {
      event: GatewayEvent::MessageCreate { .. },
      ..
    }
  )
}

fn live_entry(event: &GatewayEvent) -> Option<(ConversationId, LiveEntry)> {
  match event {
    GatewayEvent::MessageCreate { message } => {
      Some((message.conversation_id, LiveEntry::Message(message.id)))
    },
    // Also a welcome to another device: the server's head counts welcomes to all the user's devices.
    GatewayEvent::MlsMessage { message } => Some((message.conversation_id, LiveEntry::Mls(message.id))),
    _ => None,
  }
}

impl Default for GatewayTiming {
  fn default() -> Self {
    Self {
      handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
      max_heartbeat: Duration::from_secs(25),
      held_limits: HeldLimits::default(),
    }
  }
}

impl Default for HeldLimits {
  fn default() -> Self {
    Self {
      max_frames: 10_000,
      max_bytes: 16 * 1024 * 1024,
    }
  }
}

impl HeldFrames {
  /// The oldest held frame, if any.
  pub fn pop(&mut self) -> Option<Option<Result<GatewayServerMessage, ApiError>>> {
    let maybe_frame = self.frames.pop_front();
    if self.frames.is_empty() {
      self.bytes = 0;
    }
    maybe_frame
  }

  pub fn is_empty(&self) -> bool {
    self.frames.is_empty()
  }

  /// The next received message held ([`is_received_message`]), taken; `None` when the oldest held
  /// frame is another one, or none is held.
  pub fn pop_received(&mut self) -> Option<GatewayServerMessage> {
    if !matches!(self.frames.front(), Some(Some(Ok(frame))) if is_received_message(frame)) {
      return None;
    }
    match self.pop() {
      Some(Some(Ok(frame))) => Some(frame),
      _ => None,
    }
  }

  /// `maybe_frame`, taken off the connection and not applied yet, held before every other frame.
  pub fn hold_first(&mut self, maybe_frame: Option<Result<GatewayServerMessage, ApiError>>) {
    if !matches!(maybe_frame, Some(Ok(_))) {
      // The connection ended: nothing more is read into the held frames.
      self.is_closed = true;
    }
    self.frames.push_front(maybe_frame);
  }

  /// The oldest held frame, left held.
  pub(super) fn front(&self) -> Option<&Option<Result<GatewayServerMessage, ApiError>>> {
    self.frames.front()
  }

  /// Heartbeats sent and whether the server was heard since the last call.
  pub fn take_kept_alive(&mut self) -> KeptAlive {
    let kept = KeptAlive {
      heartbeats_sent: self.heartbeats_sent,
      was_heard: self.was_heard,
    };
    self.heartbeats_sent = 0;
    self.was_heard = false;
    kept
  }

  fn hold(&mut self, maybe_frame: Option<Result<GatewayServerMessage, ApiError>>) {
    match &maybe_frame {
      // Only proves the connection is alive; nothing to apply.
      Some(Ok(GatewayServerMessage::HeartbeatAck)) => {
        self.was_heard = true;
        return;
      },
      Some(Ok(frame)) => {
        self.was_heard = true;
        // Only while long work runs; a frame is a few hundred bytes, an MLS message more.
        let size = serde_json::to_vec(frame).map_or(0, |json| json.len());
        self.bytes = self.bytes.saturating_add(size);
      },
      Some(Err(_)) | None => self.is_closed = true,
    }
    self.frames.push_back(maybe_frame);
  }

  fn is_reading(&self, limits: HeldLimits) -> bool {
    !self.is_closed && self.frames.len() < limits.max_frames && self.bytes < limits.max_bytes
  }
}

/// Where [`keep_alive`] puts what arrives: [`HeldFrames`] owned by the caller, or behind a
/// [`Mutex`] when the work takes frames off it while it runs (the catch-up of a fresh session,
/// issue #1021). One `keep_alive` for both, so the work's future is stored once, not again in a
/// wrapper (the runner's future and the stacks of the threads that poll it).
pub trait HoldFrames {
  /// Runs `use_held` on the frames; `None` if they can't be reached (a poisoned lock).
  fn with_held<R>(&mut self, use_held: impl FnOnce(&mut HeldFrames) -> R) -> Option<R>;
}

impl HoldFrames for &mut HeldFrames {
  fn with_held<R>(&mut self, use_held: impl FnOnce(&mut HeldFrames) -> R) -> Option<R> {
    Some(use_held(self))
  }
}

impl HoldFrames for &Mutex<HeldFrames> {
  fn with_held<R>(&mut self, use_held: impl FnOnce(&mut HeldFrames) -> R) -> Option<R> {
    // Never held across an await: each use is one synchronous step.
    self.lock().ok().map(|mut held| use_held(&mut held))
  }
}

/// Runs `work` while keeping `connection` alive (issue #325): a heartbeat after `first_heartbeat_in`
/// and then every `heartbeat`, and
/// what arrives meanwhile is read into `held` (within `limits`), so neither the server's
/// heartbeat timeout nor its slow-reader limit drops the connection while a long sync or command
/// holds the loop. Frames are only held, never applied: they come after what `work` does, in their
/// order, once the caller takes them (or `work` takes the oldest itself, through a shared `held`).
pub async fn keep_alive<G: GatewayConnection, T>(
  connection: &mut G,
  first_heartbeat_in: Duration,
  heartbeat: Duration,
  limits: HeldLimits,
  mut held: impl HoldFrames,
  work: impl Future<Output = T>,
) -> T {
  let mut work = pin!(work);
  let mut timer = Box::pin(platform::sleep(first_heartbeat_in));
  loop {
    let step = {
      let is_reading = held.with_held(|held| held.is_reading(limits)).unwrap_or(false);
      let read = async {
        if is_reading {
          connection.receive().await
        } else {
          std::future::pending().await
        }
      };
      match select(work.as_mut(), select(pin!(read), timer.as_mut())).await {
        Either::Left((output, _)) => return output,
        Either::Right((Either::Left((maybe_frame, _)), _)) => KeepAliveStep::Read(maybe_frame),
        Either::Right((Either::Right(((), _)), _)) => KeepAliveStep::Heartbeat,
      }
    };
    match step {
      KeepAliveStep::Read(maybe_frame) => {
        held.with_held(|held| held.hold(maybe_frame));
      },
      KeepAliveStep::Heartbeat => {
        // A closed connection gets no more heartbeats; the caller replaces it afterwards.
        if !held.with_held(|held| held.is_closed).unwrap_or(true) {
          // Bounded: the work waits while the heartbeat goes out, so a socket that doesn't drain
          // (half-open after a network change) must not hold it for minutes.
          let sent = send_within(connection, &GatewayClientMessage::Heartbeat, GATEWAY_SEND_TIMEOUT).await;
          held.with_held(|held| match sent {
            Ok(()) => held.heartbeats_sent = held.heartbeats_sent.saturating_add(1),
            Err(error) => held.hold(Some(Err(error))),
          });
        }
        timer = Box::pin(platform::sleep(heartbeat));
      },
    }
  }
}

/// What woke [`keep_alive`] other than the end of the work.
enum KeepAliveStep {
  Read(Option<Result<GatewayServerMessage, ApiError>>),
  Heartbeat,
}

async fn receive<G: GatewayConnection>(
  connection: &mut G,
  timeout: Duration,
) -> Result<GatewayServerMessage, CoreError> {
  match within(timeout, connection.receive()).await? {
    Some(frame) => Ok(frame?),
    None => Err(CoreError::Gateway("connection closed during handshake".into())),
  }
}

/// Sends `message`, or fails once `timeout` has passed ([`GATEWAY_SEND_TIMEOUT`]): a send that
/// doesn't finish is a dead connection, reported like any failed send so the caller replaces it.
pub(crate) async fn send_within<G: GatewayConnection>(
  connection: &mut G,
  message: &GatewayClientMessage,
  timeout: Duration,
) -> Result<(), ApiError> {
  match select(
    Box::pin(connection.send(message)),
    Box::pin(platform::sleep(timeout)),
  )
  .await
  {
    Either::Left((sent, _)) => sent,
    Either::Right(((), _)) => Err(ApiError::Network(format!(
      "a frame to the gateway didn't go out within {} s",
      timeout.as_secs()
    ))),
  }
}

/// `future`'s output, or an error once `timeout` has passed.
async fn within<T>(timeout: Duration, future: impl Future<Output = T>) -> Result<T, CoreError> {
  match select(Box::pin(future), Box::pin(platform::sleep(timeout))).await {
    Either::Left((output, _)) => Ok(output),
    Either::Right(((), _)) => Err(CoreError::Gateway(format!(
      "no answer from the gateway within {} s",
      timeout.as_secs()
    ))),
  }
}

/// The server refused the handshake. A refused token reads like a refused HTTP request (401), so
/// the caller can tell "sign in again" apart from an outage.
fn rejected(error: ErrorBody) -> CoreError {
  let status = match error.error_code {
    ErrorCode::Unauthorized
    | ErrorCode::InvalidToken
    | ErrorCode::UseDpopNonce
    | ErrorCode::InvalidDpopProof
    | ErrorCode::DpopRequired => 401,
    ErrorCode::Unavailable | ErrorCode::Internal => 503,
    ErrorCode::RateLimited => 429,
    _ => 403,
  };
  CoreError::Api(ApiError::Status {
    status,
    maybe_body: Some(error),
    maybe_retry_after: None,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  // tokio's paused clock is native only; the browser build of these tests has no tokio.
  #[cfg(not(target_arch = "wasm32"))]
  mod a_socket_that_does_not_drain {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_heartbeat_that_does_not_go_out_closes_the_connection_and_frees_the_work() {
      let mut held = HeldFrames::default();
      let started = tokio::time::Instant::now();
      // The heartbeat is due at once and its send never finishes, as on a half-open TCP connection
      // whose send buffer is full: the kernel would report it minutes later.
      let output = keep_alive(
        &mut StuckGateway,
        Duration::ZERO,
        Duration::from_secs(25),
        HeldLimits::default(),
        &mut held,
        async {
          platform::sleep(Duration::from_secs(1)).await;
          "done"
        },
      )
      .await;
      assert_eq!(output, "done");
      assert!(held.is_closed, "the dead connection is reported");
      assert!(
        started.elapsed() <= GATEWAY_SEND_TIMEOUT + Duration::from_secs(1),
        "the work waited {:?}",
        started.elapsed()
      );
    }

    #[tokio::test(start_paused = true)]
    async fn a_frame_that_does_not_go_out_is_a_failed_send() {
      let started = tokio::time::Instant::now();
      let error = send_within(
        &mut StuckGateway,
        &GatewayClientMessage::Heartbeat,
        GATEWAY_SEND_TIMEOUT,
      )
      .await
      .unwrap_err();
      assert!(matches!(error, ApiError::Network(_)), "{error}");
      assert_eq!(started.elapsed(), GATEWAY_SEND_TIMEOUT);
    }

    /// A connection whose sends never finish and that never hears anything.
    struct StuckGateway;

    impl GatewayConnection for StuckGateway {
      async fn send(&mut self, _message: &GatewayClientMessage) -> Result<(), ApiError> {
        std::future::pending().await
      }

      async fn receive(&mut self) -> Option<Result<GatewayServerMessage, ApiError>> {
        std::future::pending().await
      }
    }
  }

  #[test]
  fn a_refused_proof_is_not_a_refused_token() {
    for code in [ErrorCode::UseDpopNonce, ErrorCode::InvalidDpopProof] {
      let error = rejected(ErrorBody::new(code.clone(), "refused"));
      assert!(!error.is_sign_in_required(), "{code}");
      let CoreError::Api(error) = error else {
        panic!("{code}");
      };
      assert!(error.is_proof_refusal() && error.is_transient(), "{code}");
    }
    let required = rejected(ErrorBody::new(ErrorCode::DpopRequired, "refused"));
    assert!(required.is_sign_in_required());
  }

  #[test]
  fn a_deactivated_account_needs_a_sign_in_not_a_retry_loop() {
    let error = rejected(ErrorBody::new(
      ErrorCode::AccountDeactivated,
      "the account is deactivated",
    ));
    assert!(error.is_sign_in_required());
    let error = rejected(ErrorBody::new(ErrorCode::Forbidden, "no"));
    assert!(!error.is_sign_in_required());
  }

  #[test]
  fn an_account_with_no_role_left_needs_a_sign_in_not_a_retry_loop() {
    let error = rejected(ErrorBody::new(ErrorCode::NoTeamcraftRole, "no role"));
    assert!(error.is_sign_in_required());
    assert!(!error.is_transient());
  }

  #[test]
  fn heartbeat_answers_are_heard_not_held() {
    let mut held = HeldFrames::default();
    held.hold(Some(Ok(GatewayServerMessage::HeartbeatAck)));
    assert!(held.is_empty());
    assert_eq!(
      held.take_kept_alive(),
      KeptAlive {
        heartbeats_sent: 0,
        was_heard: true
      }
    );
    assert_eq!(held.take_kept_alive(), KeptAlive::default());
  }

  #[test]
  fn frames_are_held_in_order_and_a_close_comes_last() {
    let mut held = HeldFrames::default();
    held.hold(Some(Ok(GatewayServerMessage::SessionInvalid)));
    held.hold(None);
    assert!(!held.is_reading(HeldLimits::default()));
    assert!(matches!(
      held.pop(),
      Some(Some(Ok(GatewayServerMessage::SessionInvalid)))
    ));
    assert!(matches!(held.pop(), Some(None)));
    assert!(held.pop().is_none());
  }

  #[test]
  fn reading_stops_at_the_bound_of_frames() {
    let limits = HeldLimits {
      max_frames: 2,
      max_bytes: usize::MAX,
    };
    let mut held = HeldFrames::default();
    held.hold(Some(Ok(GatewayServerMessage::SessionInvalid)));
    assert!(held.is_reading(limits));
    held.hold(Some(Ok(GatewayServerMessage::SessionInvalid)));
    assert!(!held.is_reading(limits));
  }

  #[test]
  fn reading_stops_at_the_bound_of_bytes_and_starts_over_when_drained() {
    let frame = GatewayServerMessage::SessionInvalid;
    let size = serde_json::to_vec(&frame).unwrap().len();
    let limits = HeldLimits {
      max_frames: usize::MAX,
      max_bytes: size * 2,
    };
    let mut held = HeldFrames::default();
    held.hold(Some(Ok(frame.clone())));
    assert!(held.is_reading(limits));
    held.hold(Some(Ok(frame)));
    assert!(!held.is_reading(limits));
    held.pop();
    held.pop();
    assert!(held.is_reading(limits));
  }

  mod received_in_groups {
    use teamcraft_proto::{Base64Bytes, ClientMessageId, DeviceId, Id, Snowflake};

    use super::*;

    #[test]
    fn the_messages_waiting_behind_one_come_with_it() {
      let mut waiting = vec![received(3), received(2)];
      let frames = batch_ready(received(1), || waiting.pop());
      assert_eq!(seqs(&frames), vec![1, 2, 3]);
    }

    #[test]
    fn another_frame_comes_alone() {
      let frames = batch_ready(GatewayServerMessage::SessionInvalid, || Some(received(2)));
      assert_eq!(frames.len(), 1);
    }

    #[test]
    fn a_batch_is_bounded() {
      let mut next = 1;
      let frames = batch_ready(received(0), || {
        next += 1;
        Some(received(next))
      });
      assert_eq!(frames.len(), MAX_BATCHED_FRAMES);
    }

    #[test]
    fn held_messages_are_taken_up_to_the_first_other_frame() {
      let mut held = HeldFrames::default();
      held.hold(Some(Ok(received(1))));
      held.hold(Some(Ok(GatewayServerMessage::SessionInvalid)));
      held.hold(Some(Ok(received(2))));
      assert!(held.pop_received().is_some());
      assert!(held.pop_received().is_none(), "another frame is next");
      assert!(matches!(
        held.pop(),
        Some(Some(Ok(GatewayServerMessage::SessionInvalid)))
      ));
    }

    #[test]
    fn a_frame_put_back_comes_first_and_a_close_stops_reading() {
      let mut held = HeldFrames::default();
      held.hold(Some(Ok(received(2))));
      held.hold_first(Some(Ok(received(1))));
      assert_eq!(seqs(&[held.pop_received().unwrap()]), vec![1]);
      held.hold_first(None);
      assert!(!held.is_reading(HeldLimits::default()));
      assert!(matches!(held.pop(), Some(None)));
    }

    fn seqs(frames: &[GatewayServerMessage]) -> Vec<u64> {
      frames
        .iter()
        .filter_map(|frame| match frame {
          GatewayServerMessage::Event { seq, .. } => Some(*seq),
          _ => None,
        })
        .collect()
    }

    fn received(seq: u64) -> GatewayServerMessage {
      GatewayServerMessage::Event {
        seq,
        event: GatewayEvent::MessageCreate {
          message: MessageResponse {
            id: id(10),
            client_message_id: ClientMessageId::from_bytes([1; 16]),
            conversation_id: id(20),
            sender_user_id: id(30),
            sender_device_id: id::<DeviceId>(40),
            maybe_thread_id: None,
            mentioned_user_ids: Vec::new(),
            is_urgent: false,
            content_key_id: Base64Bytes::new(Vec::new()),
            ciphertext: Base64Bytes::new(Vec::new()),
          },
        },
      }
    }

    fn id<T: Id>(value: i64) -> T {
      T::from_snowflake(Snowflake::new(value).unwrap())
    }
  }
}
