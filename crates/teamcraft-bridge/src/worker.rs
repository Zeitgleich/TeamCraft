//! The task that owns the encrypted client: it keeps the gateway connection (so the bot receives
//! welcomes, commits and content keys), batches log lines, sends the messages, uploads the files of
//! webhooks ([`crate::file_jobs`]), publishes search index segments and keeps the sources announced
//! in the app current (docs/bridge.md, "Sources").

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use teamcraft_core::api::{ApiError, ServerApi};
use teamcraft_core::client::direct_uploads::estimated_message_bytes;
use teamcraft_core::clock::{Clock, SystemClock};
use teamcraft_core::connection::{
  ConnectionSettings, ConnectionState, ConnectionStatus, ConnectionSupervisor,
};
use teamcraft_core::store::{AttachmentRef, LocalStore};
use teamcraft_core::{Client, CoreError, HistoryScan};
use teamcraft_proto::{
  Base64Bytes, ConversationId, GatewayServerMessage, SourceIdentity, SourcePictureHash, UserId,
};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::batch::{BatchLimits, Batcher, LogLine, Mentions};
use crate::file_jobs::{FileJobs, FilesFailure, UploadedMessage};
use crate::http::Submission;
use crate::sources::{Source, SourceKey, SourceRegistry};

/// How often the worker looks at timers, the gateway and the outbox.
const TICK: Duration = Duration::from_millis(200);
/// Messages for channels the bot has no group for yet wait here; the oldest are dropped beyond this.
const MAX_WAITING_MESSAGES: usize = 1000;
/// After the server refused a message with the picture, the next one that carries it waits this
/// long: refused messages stay in the bridge's store, and a server that keeps refusing would cost a
/// picture per message.
const PICTURE_RETRY_AFTER_REFUSAL: Duration = Duration::from_secs(60 * 60);
/// How often a source's messages carry its picture itself, for devices that never read its
/// announcement (a device linked later, a log channel whose retention removed it).
const PICTURE_RESEND_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// Room a source's ID, name and picture hash take in a message, at most (80 characters of 4 bytes).
const IDENTITY_ROOM_BYTES: usize = 640;

#[derive(Debug, Clone, Copy)]
pub struct WorkerSettings {
  pub batch: BatchLimits,
  /// `None` turns index publishing off.
  pub index_interval: Option<Duration>,
  /// Whether sources announced in the app are served; `None` turns them off.
  pub maybe_app_sources: Option<AppSourceSettings>,
  /// Messages with files that may wait for their upload (`files.max_concurrent_requests`: the
  /// endpoint lets no more run at once).
  pub max_file_messages: usize,
  /// The server's message limit (`files.max_message_bytes`): a message's own text and files come
  /// first; what says who posted it goes along only where it fits.
  pub max_message_bytes: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct AppSourceSettings {
  /// How many pages of older history the bridge reads once per channel, for announcements older
  /// than its database (it was lost or is new).
  pub history_pages: u32,
}

/// A message on its way to the client, or waiting for its channel.
#[derive(Debug)]
struct Outgoing {
  source: Arc<Source>,
  text: String,
  mentions: Vec<UserId>,
  /// Files that are up already.
  attachments: Vec<AttachmentRef>,
}

/// Batches log lines per source; a rename during a batch shows from the next one.
#[derive(Debug, Clone)]
struct SourceBatch(Arc<Source>);

/// Which picture last went out in a message of a source, and when it goes out again.
#[derive(Debug, Clone, Copy)]
struct SentPicture {
  sha256: SourcePictureHash,
  next_due: Instant,
}

pub struct Worker<A: ServerApi, S: LocalStore> {
  client: Client<A, S>,
  sources: SourceRegistry,
  /// Per channel: older history pages read so far, until the look back is done.
  history_scans: BTreeMap<ConversationId, u32>,
  scanned: HashSet<ConversationId>,
  receiver: mpsc::Receiver<Submission>,
  batcher: Batcher<SourceBatch>,
  sent_pictures: HashMap<SourceKey, SentPicture>,
  files: FileJobs,
  settings: WorkerSettings,
  /// The gateway connection: backoff with jitter, heartbeats, dead-connection detection and the
  /// "sign in again" state, the same as in the apps.
  connection: ConnectionSupervisor<A::Gateway>,
  /// The state last logged, to log only changes.
  logged_state: ConnectionState,
  waiting: VecDeque<Outgoing>,
  last_index: Instant,
  last_flush: Instant,
}

impl<A: ServerApi, S: LocalStore> Worker<A, S> {
  pub fn new(
    client: Client<A, S>,
    sources: SourceRegistry,
    receiver: mpsc::Receiver<Submission>,
    settings: WorkerSettings,
  ) -> Self {
    let now = Instant::now();
    Self {
      client,
      sources,
      history_scans: BTreeMap::new(),
      scanned: HashSet::new(),
      receiver,
      batcher: Batcher::new(settings.batch),
      sent_pictures: HashMap::new(),
      files: FileJobs::new(settings.max_file_messages),
      settings,
      connection: ConnectionSupervisor::new(ConnectionSettings::default(), ConnectionStatus::new()),
      logged_state: ConnectionState::Connecting,
      waiting: VecDeque::new(),
      last_index: now,
      last_flush: now,
    }
  }

  /// The gateway connection's state, readable while the worker runs.
  pub fn connection_status(&self) -> ConnectionStatus {
    self.connection.status()
  }

  /// Runs until every sender of submissions is gone, then sends what is left.
  pub async fn run(self) -> Client<A, S> {
    self.run_until(std::future::pending()).await
  }

  /// Like [`Self::run`], but also stops once `stop` resolves (the drain timeout at shutdown ran
  /// out): what is queued is sent, uploads under way are given up and their producers get `503`.
  pub async fn run_until(self, stop: impl Future<Output = ()>) -> Client<A, S> {
    // On the heap: the loop's state is large, and callers (tests on small stacks) hold this future.
    Box::pin(self.run_loop(stop)).await
  }

  async fn run_loop(mut self, stop: impl Future<Output = ()>) -> Client<A, S> {
    // The store already holds what the bridge learned before a restart.
    self.refresh_sources().await;
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(stop);
    loop {
      let mut is_ticked = false;
      tokio::select! {
        submission = self.receiver.recv() => match submission {
          Some(submission) => self.accept(submission).await,
          None => break,
        },
        frame = self.connection.receive() => Box::pin(self.on_frame(frame)).await,
        _ = tick.tick() => {
          Box::pin(self.on_tick()).await;
          is_ticked = true;
        },
        sent = self.files.sent() => {
          if let Some(uploaded) = self.files.finish_step(&mut self.client, sent).await {
            self.send_uploaded(uploaded).await;
          }
        },
        () = &mut stop => {
          info!("stopping before every request was answered");
          break;
        },
      }
      if is_ticked && Box::pin(self.connect_gateway(&mut stop)).await {
        info!("stopping before every request was answered");
        break;
      }
      self.files.advance(&mut self.client).await;
    }
    self.files.abandon_all(&self.client).await;
    for batch in self.batcher.take_all() {
      self.send(batch.key.0, batch.text, batch.mentions).await;
    }
    self.retry_waiting().await;
    if let Err(error) = self.client.flush_outbox().await {
      warn!(%error, "flushing the outbox at shutdown failed");
    }
    self.client
  }

  async fn accept(&mut self, submission: Submission) {
    let now = Instant::now();
    match submission {
      Submission::Message {
        source,
        text,
        is_alert,
      } => {
        let (text, mentions) = alert_text(text, is_alert, &source.mentions);
        self.send(source, text, mentions).await;
      },
      Submission::Lines { source, lines } => {
        for line in lines {
          if let Some(batch) = self
            .batcher
            .push(SourceBatch(source.clone()), line, &source.mentions, now)
          {
            self.send(batch.key.0, batch.text, batch.mentions).await;
          }
        }
      },
      Submission::Files(message) => self.files.push(message),
      Submission::Dropped { source, count } => {
        warn!(source = %source.name, count, "dropped lines over the rate limit");
        let notice = LogLine {
          text: format!("[bridge] dropped {count} lines from {} (rate limit)", source.name),
          is_alert: false,
        };
        if let Some(batch) = self
          .batcher
          .push(SourceBatch(source.clone()), notice, &source.mentions, now)
        {
          self.send(batch.key.0, batch.text, batch.mentions).await;
        }
      },
    }
  }

  async fn on_tick(&mut self) {
    let now = Instant::now();
    self.files.drop_abandoned();
    for batch in self.batcher.take_due(now) {
      self.send(batch.key.0, batch.text, batch.mentions).await;
    }
    self.connection.on_tick(now_ms()).await;
    self.log_connection_state();
    if now.saturating_duration_since(self.last_flush) >= Duration::from_secs(1) {
      self.last_flush = now;
      self.refresh_sources().await;
      self.retry_waiting().await;
      // The heartbeats go on while the outbox is sent.
      let flushed = self
        .connection
        .keep_alive(now_ms(), Box::pin(self.client.flush_outbox()))
        .await;
      if let Err(error) = flushed {
        debug!(%error, "flushing the outbox failed");
      }
    }
    if let Some(interval) = self.settings.index_interval
      && now.saturating_duration_since(self.last_index) >= interval
    {
      self.last_index = now;
      let published = self
        .connection
        .keep_alive(now_ms(), Box::pin(self.client.publish_index_segments()))
        .await;
      match published {
        Ok(0) => {},
        Ok(count) => info!(count, "published search index segments"),
        Err(error) => warn!(%error, "publishing search index segments failed"),
      }
    }
  }

  /// Brings the sources announced in the app up to date with the bot's store, which the gateway
  /// keeps current (messages and the signed roster): looks back once through each channel's older
  /// history, and swaps the endpoints' managed set when it changed. Runs once a second; it reads
  /// the local store only, apart from the one-off history pages.
  async fn refresh_sources(&mut self) {
    let Some(app_sources) = self.settings.maybe_app_sources else {
      return;
    };
    let conversations = match self.client.group_conversations() {
      Ok(conversations) => conversations,
      Err(error) => {
        warn!(%error, "listing the bridge's channels failed");
        return;
      },
    };
    let mut active = Vec::new();
    for conversation in conversations {
      if self.connection.is_connected() {
        self.scan_history(conversation, app_sources.history_pages).await;
      }
      match self.channel_sources(conversation) {
        Ok(sources) => active.extend(sources),
        Err(error) => warn!(%error, %conversation, "reading the channel's sources failed"),
      }
    }
    if self.sources.has_managed(&active) {
      return;
    }
    let change = self.sources.replace_managed(active);
    for name in change.added {
      info!(source = %name, "source added in the app");
    }
    for name in change.removed {
      info!(source = %name, "source revoked or no longer allowed");
    }
  }

  fn channel_sources(
    &mut self,
    conversation: ConversationId,
  ) -> Result<Vec<Source>, teamcraft_core::CoreError> {
    let active = self.client.integration_sources(conversation)?;
    Ok(active.iter().filter_map(Source::from_managed).collect())
  }

  /// Reads one more page of the channel's older history until the look back is done.
  async fn scan_history(&mut self, conversation: ConversationId, max_pages: u32) {
    if self.scanned.contains(&conversation) {
      return;
    }
    let pages = self.history_scans.get(&conversation).copied().unwrap_or(0);
    match self
      .client
      .scan_history_for_sources(conversation, pages, max_pages)
      .await
    {
      Ok(HistoryScan::Done) => {
        self.scanned.insert(conversation);
        self.history_scans.remove(&conversation);
      },
      Ok(HistoryScan::More) => {
        self.history_scans.insert(conversation, pages + 1);
      },
      Err(error) => debug!(%error, %conversation, "reading older history failed; trying again"),
    }
  }

  /// Connects when an attempt is due (the supervisor keeps the backoff, the handshake deadlines and
  /// the catch-up after a reconnect). Returns `true` if `stop` resolved meanwhile: a handshake or a
  /// long catch-up must not delay the shutdown.
  async fn connect_gateway(&mut self, stop: impl Future<Output = ()> + Unpin) -> bool {
    let connect = Box::pin(self.connection.connect_if_due(&mut self.client));
    let has_stopped = tokio::select! {
      biased;
      () = stop => true,
      _ = connect => false,
    };
    self.log_connection_state();
    has_stopped
  }

  /// Applies what the gateway sent; a lost connection is replaced after the backoff.
  async fn on_frame(&mut self, frame: Option<Result<GatewayServerMessage, ApiError>>) {
    self.connection.on_frame(&mut self.client, frame).await;
    self.log_connection_state();
  }

  /// Says what the connection is doing when that changed. A refused token is the one state that
  /// needs the operator (the supervisor does not retry with the same token, and the bridge's token
  /// is fixed until a restart), so it is logged as such.
  fn log_connection_state(&mut self) {
    let state = self.connection.state();
    if state == self.logged_state {
      return;
    }
    self.logged_state = state;
    match state {
      ConnectionState::SignInRequired { reason } => warn!(
        ?reason,
        "the server refused the bridge's access token; the gateway stays disconnected until the token \
         is fixed and the bridge restarted"
      ),
      ConnectionState::Connected => info!("gateway connected"),
      ConnectionState::Slow => info!("gateway connected, but the link is slow"),
      ConnectionState::Offline { retry_at_ms, .. } => {
        debug!(
          retry_at_ms,
          "gateway offline; the next attempt follows the backoff"
        );
      },
      ConnectionState::UpdateRequired { retry_at_ms } => warn!(
        retry_at_ms,
        "the gateway's data is from a newer version; update the bridge"
      ),
      ConnectionState::Connecting => {},
    }
  }

  /// A message whose files are all up goes out like any webhook, and its producer gets its answer.
  async fn send_uploaded(&mut self, uploaded: UploadedMessage) {
    let UploadedMessage {
      source,
      text,
      is_alert,
      attachments,
      reply,
    } = uploaded;
    let (text, mentions) = alert_text(text, is_alert, &source.mentions);
    let delivered = self
      .deliver(Outgoing {
        source: source.clone(),
        text,
        mentions,
        attachments,
      })
      .await;
    let answer = delivered.map_err(|error| {
      warn!(%error, source = %source.name, "a message with files could not be stored");
      FilesFailure::NotQueued
    });
    // A producer that hung up meanwhile gets no answer; the message is sent all the same.
    let _ = reply.send(answer);
  }

  async fn send(&mut self, source: Arc<Source>, text: String, mentions: Vec<UserId>) {
    let conversation = source.conversation;
    let message = Outgoing {
      source,
      text,
      mentions,
      attachments: Vec::new(),
    };
    if let Err(error) = self.deliver(message).await {
      warn!(%error, %conversation, "a message could not be stored");
    }
  }

  /// Hands a message to the client; if the bot has no group for the channel yet it waits. An
  /// error means the message is lost: the outbox could not store it.
  async fn deliver(&mut self, message: Outgoing) -> Result<(), CoreError> {
    let conversation = message.source.conversation;
    // The server would refuse it for good, and each refusal stays in the outbox; a source pointing
    // at an archived channel must not fill it.
    if self.client.is_archived(conversation)? {
      warn!(%conversation, "dropped a message for an archived channel");
      return Ok(());
    }
    if !self.can_send(conversation) {
      self.hold(message);
      return Ok(());
    }
    let room = self.room_beside(&message);
    let maybe_identity = (room >= IDENTITY_ROOM_BYTES).then(|| self.identity_of(&message.source, room));
    let maybe_carried_picture = maybe_identity
      .as_ref()
      .filter(|identity| identity.maybe_picture.is_some())
      .and_then(|identity| identity.maybe_picture_sha256);
    let Outgoing {
      source,
      text,
      mentions,
      attachments,
    } = message;
    let queued =
      self
        .client
        .queue_text_with_files(conversation, &text, mentions, attachments, maybe_identity)?;
    if let Err(error) = self.client.flush_outbox().await {
      // The message is in the outbox already when sending fails; it goes out with the next flush.
      debug!(%error, %conversation, "sending is delayed");
    }
    if let Some(sha256) = maybe_carried_picture {
      let is_refused = self.client.is_refused(conversation, queued).unwrap_or(false);
      let wait = if is_refused {
        PICTURE_RETRY_AFTER_REFUSAL
      } else {
        PICTURE_RESEND_INTERVAL
      };
      let next_due = Instant::now() + wait;
      self
        .sent_pictures
        .insert(source.key.clone(), SentPicture { sha256, next_due });
    }
    Ok(())
  }

  /// Bytes of the server's limit a message leaves for what says who posted it.
  fn room_beside(&self, message: &Outgoing) -> usize {
    let files: Vec<(&str, &str)> = message
      .attachments
      .iter()
      .map(|file| (file.file_name.as_str(), file.media_type.as_str()))
      .collect();
    let used = estimated_message_bytes(&message.text, message.mentions.len(), &files);
    self.settings.max_message_bytes.saturating_sub(used)
  }

  /// The source's identity for its next message, with the picture itself when it is due and fits
  /// into `room`: the first message after a start or a change, then once per
  /// [`PICTURE_RESEND_INTERVAL`].
  fn identity_of(&mut self, source: &Source, room: usize) -> SourceIdentity {
    let mut identity = source.identity();
    let Some(sha256) = source.maybe_picture_sha256 else {
      return identity;
    };
    if !is_picture_due(self.sent_pictures.get(&source.key), sha256, Instant::now()) {
      return identity;
    }
    match self
      .client
      .integration_source_picture(source.conversation, sha256)
    {
      Ok(Some(picture)) if picture_fits(picture.len(), room) => {
        identity.maybe_picture = Some(Base64Bytes::new(picture));
      },
      // A later, smaller message of the source carries it.
      Ok(Some(_)) => debug!(source = %source.name, "no room for the source's picture in this message"),
      // Devices without it show the bot's picture; the message still names the source.
      Ok(None) => debug!(source = %source.name, "the source's picture is not on this device"),
      Err(error) => warn!(%error, source = %source.name, "reading the source's picture failed"),
    }
    identity
  }

  fn can_send(&mut self, conversation: ConversationId) -> bool {
    self.client.has_group(conversation).unwrap_or(false)
  }

  fn hold(&mut self, message: Outgoing) {
    if self.waiting.len() >= MAX_WAITING_MESSAGES {
      self.waiting.pop_front();
      warn!("dropped the oldest message: the bot is still no member of its channels");
    }
    self.waiting.push_back(message);
  }

  async fn retry_waiting(&mut self) {
    for _ in 0..self.waiting.len() {
      let Some(message) = self.waiting.pop_front() else {
        break;
      };
      let conversation = message.source.conversation;
      if self.can_send(conversation) {
        if let Err(error) = self.deliver(message).await {
          warn!(%error, %conversation, "a waiting message could not be stored");
        }
      } else {
        self.waiting.push_back(message);
      }
    }
  }
}

/// The supervisor's time: the clock the bridge's client runs on.
fn now_ms() -> i64 {
  SystemClock.now_ms()
}

/// An alert gets the mentioned people's names in front and their IDs as metadata.
pub(crate) fn alert_text(text: String, is_alert: bool, mentions: &Mentions) -> (String, Vec<UserId>) {
  if !is_alert || mentions.users.is_empty() {
    return (text, Vec::new());
  }
  let names: Vec<String> = mentions.names.iter().map(|name| format!("@{name}")).collect();
  (format!("{}\n{text}", names.join(" ")), mentions.users.clone())
}

#[cfg(test)]
mod picture_tests {
  use super::*;

  #[test]
  fn a_full_message_goes_without_the_picture() {
    assert!(picture_fits(3_000, 4_000 + IDENTITY_ROOM_BYTES));
    assert!(!picture_fits(3_000, 4_000 + IDENTITY_ROOM_BYTES - 1));
    assert!(!picture_fits(3_000, 0));
  }

  #[test]
  fn a_picture_goes_out_first_on_change_and_then_when_due() {
    let (old, new) = (
      SourcePictureHash::from_bytes([1; 32]),
      SourcePictureHash::from_bytes([2; 32]),
    );
    let at = Instant::now();
    let sent = SentPicture {
      sha256: old,
      next_due: at + PICTURE_RETRY_AFTER_REFUSAL,
    };
    assert!(is_picture_due(None, old, at), "first message after a start");
    assert!(
      !is_picture_due(Some(&sent), old, at),
      "a refusal doesn't bring it back at once"
    );
    assert!(is_picture_due(Some(&sent), new, at), "the picture changed");
    assert!(is_picture_due(Some(&sent), old, at + PICTURE_RETRY_AFTER_REFUSAL));
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, Snowflake};

  use super::*;

  #[test]
  fn alerts_name_and_mention_people_and_other_messages_do_not() {
    let mentions = Mentions {
      users: vec![UserId::from_snowflake(Snowflake::new(5).unwrap())],
      names: vec!["alice".into(), "bob".into()],
    };
    let (text, users) = alert_text("Disk full".into(), true, &mentions);
    assert_eq!((text.as_str(), users.len()), ("@alice @bob\nDisk full", 1));
    assert_eq!(
      alert_text("Disk full".into(), false, &mentions),
      ("Disk full".to_owned(), Vec::new())
    );
    assert_eq!(
      alert_text("x".into(), true, &Mentions::default()),
      ("x".to_owned(), Vec::new())
    );
  }
}

impl SourceBatch {
  fn sort_key(&self) -> (ConversationId, &SourceKey) {
    (self.0.conversation, &self.0.key)
  }
}

impl PartialEq for SourceBatch {
  fn eq(&self, other: &Self) -> bool {
    self.sort_key() == other.sort_key()
  }
}

impl Eq for SourceBatch {}

impl PartialOrd for SourceBatch {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for SourceBatch {
  fn cmp(&self, other: &Self) -> Ordering {
    self.sort_key().cmp(&other.sort_key())
  }
}

/// Whether a message with `room` left can take the identity with a picture of this size, which
/// base64 makes a third larger.
fn picture_fits(picture_bytes: usize, room: usize) -> bool {
  picture_bytes.div_ceil(3) * 4 + IDENTITY_ROOM_BYTES <= room
}

fn is_picture_due(maybe_sent: Option<&SentPicture>, sha256: SourcePictureHash, now: Instant) -> bool {
  maybe_sent.is_none_or(|sent| sent.sha256 != sha256 || now >= sent.next_due)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod gateway_tests {
  use std::time::Duration;

  use teamcraft_core::store::{MessageContent, MessageFilter};
  use tokio::sync::{mpsc, oneshot};

  use super::*;
  use crate::app::worker_settings;
  use crate::file_jobs::tests::{TestClient, bridge_config, channel_with_bot};

  struct Running {
    worker: Worker<teamcraft_core::api::fake::FakeServerApi, Arc<teamcraft_core::store::MemoryStore>>,
    status: ConnectionStatus,
    // Keeps the queue open: the worker ends when every sender is gone.
    _sender: mpsc::Sender<Submission>,
  }

  fn worker_for(bot: TestClient, channel: ConversationId) -> Running {
    let config = bridge_config(channel, "");
    let (sender, receiver) = mpsc::channel(16);
    let settings = WorkerSettings {
      index_interval: None,
      ..worker_settings(&config)
    };
    let worker = Worker::new(bot, SourceRegistry::new(&config), receiver, settings);
    Running {
      status: worker.connection_status(),
      worker,
      _sender: sender,
    }
  }

  async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
      if done() {
        return;
      }
      tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting until {what}");
  }

  fn texts(client: &TestClient, channel: ConversationId) -> Vec<String> {
    client
      .store()
      .messages(channel, MessageFilter::TopLevel)
      .unwrap()
      .into_iter()
      .filter_map(|message| match message.content {
        MessageContent::Text { body, .. } => Some(body),
        _ => None,
      })
      .collect()
  }

  #[tokio::test]
  async fn a_dropped_connection_is_replaced_and_catches_up() {
    let (server, mut alice, mut alice_gateway, bot, channel) = channel_with_bot().await;
    let bot_user = bot.user_id();
    let before = server.gateway_connect_count();
    let Running {
      worker,
      status,
      _sender,
    } = worker_for(bot, channel);
    let (stop, stopped) = oneshot::channel::<()>();
    let script = async {
      wait_until("the bridge is connected", || {
        server.gateway_connect_count() == before + 1 && status.get() == ConnectionState::Connected
      })
      .await;
      server.drop_gateways(bot_user);
      wait_until("the bridge reconnected", || {
        server.gateway_connect_count() > before + 1
      })
      .await;
      alice
        .send_text(channel, None, "after the reconnect")
        .await
        .unwrap();
      alice.pump(&mut alice_gateway).await.unwrap();
      tokio::time::sleep(Duration::from_millis(500)).await;
      let _ = stop.send(());
    };
    let (bot, ()) = tokio::join!(
      worker.run_until(async {
        let _ = stopped.await;
      }),
      script
    );
    assert!(
      texts(&bot, channel)
        .iter()
        .any(|text| text == "after the reconnect")
    );
  }

  #[tokio::test]
  async fn a_refused_token_is_a_state_and_is_not_offered_again() {
    let (server, _alice, _gateway, bot, channel) = channel_with_bot().await;
    server.set_signed_out(bot.user_id(), true);
    let Running {
      worker,
      status,
      _sender,
    } = worker_for(bot, channel);
    let (stop, stopped) = oneshot::channel::<()>();
    let script = async {
      wait_until("the token is refused", || {
        matches!(status.get(), ConnectionState::SignInRequired { .. })
      })
      .await;
      // Several ticks and well past the first backoff: no second attempt with the same token.
      tokio::time::sleep(Duration::from_millis(2_500)).await;
      assert_eq!(server.gateway_refusal_count(), 1);
      assert!(matches!(status.get(), ConnectionState::SignInRequired { .. }));
      let _ = stop.send(());
    };
    tokio::join!(
      worker.run_until(async {
        let _ = stopped.await;
      }),
      script
    );
  }

  #[tokio::test]
  async fn the_shutdown_does_not_wait_for_a_silent_server() {
    let (server, _alice, _gateway, bot, channel) = channel_with_bot().await;
    server.set_gateway_silent(bot.user_id(), true);
    let Running {
      worker,
      status,
      _sender,
    } = worker_for(bot, channel);
    let (stop, stopped) = oneshot::channel::<()>();
    let script = async {
      // The handshake is under way and would wait for `hello` for 30 seconds.
      tokio::time::sleep(Duration::from_millis(600)).await;
      assert_eq!(status.get(), ConnectionState::Connecting);
      let stopped_at = std::time::Instant::now();
      let _ = stop.send(());
      stopped_at
    };
    let (_, stopped_at) = tokio::join!(
      worker.run_until(async {
        let _ = stopped.await;
      }),
      script
    );
    assert!(
      stopped_at.elapsed() < Duration::from_secs(5),
      "{:?}",
      stopped_at.elapsed()
    );
  }
}
