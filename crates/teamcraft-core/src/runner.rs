//! Drives a [`Client`] for an app: keeps the gateway connected (through the
//! [`ConnectionSupervisor`]), flushes the outbox, commits waiting membership changes and runs the
//! UI's commands. File uploads and downloads run beside the loop, so a large file holds up neither
//! sends nor the gateway. It reports the device's activity on every new connection, so a resumed
//! session the server timed out comes back online (docs/gateway.md, "Presence").
//!
//! The runner is a plain future without `Send` bounds: native apps poll it on a tokio task, the
//! browser with `wasm_bindgen_futures::spawn_local` (ARCHITECTURE.md §7, one engine for all shells).

use std::any::Any;
use std::fmt;
use std::time::Duration;

use futures_channel::mpsc;
use futures_util::StreamExt;
use futures_util::future::{Either, LocalBoxFuture, select};
#[cfg(feature = "ui")]
use teamcraft_client_api::failure::ActionFailure;
use teamcraft_proto::{DeviceActivity, GatewayClientMessage, GatewayServerMessage};

use crate::api::{ApiError, ServerApi};
#[cfg(feature = "ui")]
use crate::canvas_presence::CanvasPresenceAnnouncer;
use crate::client::files::BlobUpload;
use crate::client::notify_sync_progress_during;
use crate::client::{Client, SyncStopRequest};
use crate::clock::{rewound, sleep_ms_until};
use crate::connection::{ConnectionSettings, ConnectionStatus, ConnectionSupervisor, NetworkChanges};
use crate::downloads::{Downloads, Finished};
use crate::pending_work::PendingWork;
use crate::platform;
use crate::store::LocalStore;
#[cfg(feature = "ui")]
use crate::typing::TypingAnnouncer;
#[cfg(feature = "ui")]
use crate::ui_backend::CoreCommand;
use crate::upkeep::{self, Upkeep, UploadMode};

/// Runs a client until it is stopped; see the module docs.
pub struct SyncRunner<A: ServerApi, S> {
  client: Client<A, S>,
  settings: RunnerSettings,
  commands: mpsc::UnboundedReceiver<RunnerCommand>,
  on_change: std::rc::Rc<dyn Fn()>,
  connection: ConnectionSupervisor<A::Gateway>,
  /// Network changes and wake-ups the app reported; each one reconnects at once.
  maybe_network: Option<mpsc::UnboundedReceiver<()>>,
  /// When the next tick is due. A deadline rather than a fresh sleep per wake-up, so a busy
  /// connection (a frame every few seconds) can't postpone heartbeats until the server drops it.
  next_tick_ms: i64,
  /// When the next page of a backlog may be read ([`RunnerSettings::background_page_gap`]).
  next_background_page_ms: i64,
  upkeep: Upkeep,
  /// The user's own typing, sent at most once per [`crate::typing::TYPING_INTERVAL_MS`].
  #[cfg(feature = "ui")]
  typing: TypingAnnouncer,
  /// Numbers this device's words about the notes page it shows (e2ee.md §4.11).
  #[cfg(feature = "ui")]
  canvas_presence: CanvasPresenceAnnouncer,
  /// The file going up beside the loop.
  maybe_upload: Option<BlobUpload>,
  /// A file may be waiting for its upload: one was queued, a retry came due, or one finished.
  is_upload_due: bool,
  /// Files on their way down beside the loop.
  downloads: Downloads,
  /// The bytes the transfers in flight had moved when the app was last told.
  maybe_reported_bytes: Option<u64>,
  /// Told once nothing waits for the server any longer ([`RunnerCommand::Drain`]).
  drained: Vec<futures_channel::oneshot::Sender<()>>,
  /// Told once a connection is up and caught up ([`RunnerCommand::CatchUp`]).
  caught_up: Vec<futures_channel::oneshot::Sender<()>>,
  /// Told of every queued UI command the server or the network refused, so the app shows it
  /// (issue #322: a failed action never passes silently).
  #[cfg(feature = "ui")]
  maybe_on_command_failed: Option<Box<dyn Fn(ActionFailure)>>,
}

/// How often the app is told to read again while a file goes up or down, for its progress.
const TRANSFER_PROGRESS: Duration = Duration::from_millis(500);

/// Timing of the runner. Configurable; the defaults suit desktop and browser alike.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunnerSettings {
  /// How often the runner wakes up without other events (outbox retry, staggered commits).
  pub tick: Duration,
  /// Heartbeats, backoff and timeouts of the gateway connection.
  pub connection: ConnectionSettings,
  /// How long a failed account data sync waits before it is retried, and how often the roster's
  /// age is checked locally ([`Upkeep`]). Account data is read after each gateway connection and on
  /// `key_bag_update`, local changes are pushed on the next tick.
  pub upkeep_interval: Duration,
  /// The least pause between two pages of a backlog read in the background (issue #1575); the
  /// pause is at least as long as the page took, too, so the backlog takes at most about half of
  /// the engine's time and of the store's, and the app's reads have their turns in between.
  pub background_page_gap: Duration,
}

/// Sends commands to a running [`SyncRunner`].
#[derive(Clone, Debug)]
pub struct RunnerHandle {
  sender: mpsc::UnboundedSender<RunnerCommand>,
  /// Raised with [`RunnerCommand::Stop`], so a catch-up running now ends at its next conversation
  /// instead of after all of them (issue #1656).
  stop: SyncStopRequest,
}

/// What an app asks the runner to do.
#[derive(Debug)]
pub enum RunnerCommand {
  /// New messages are in the outbox.
  Flush,
  /// A request the UI adapter queued.
  #[cfg(feature = "ui")]
  Ui(CoreCommand),
  /// The device became active or idle (the app came to the foreground or went to the background,
  /// or the user touched it): told to the server now if connected, and on every new connection.
  SetActivity(DeviceActivity),
  /// The local search index takes a step now rather than at its pace (issue #2608): the app went to
  /// the background or a search started ([`Upkeep::index_search_now`]).
  IndexSearch,
  /// Answers once the outbox, the uploads and the queued actions are empty ([`PendingWork`]): a
  /// mobile app keeps its background time until then (issue #158). Whoever asks bounds the wait;
  /// a dropped receiver costs nothing.
  Drain(futures_channel::oneshot::Sender<()>),
  /// Answers once a gateway connection is up and its catch-up done, the backlogs it left for this
  /// loop included (issue #1448; at once while connected and none is due): a mobile app woken in
  /// the background to fetch what came meanwhile keeps its time until then (notifications.md,
  /// "Sync wake-ups"). Whoever asks bounds the wait.
  CatchUp(futures_channel::oneshot::Sender<()>),
  /// Work on the client between two of the loop's steps, with the loop going on (a call's
  /// preparation): stopping the loop for it, as before, closed the gateway connection, and the
  /// loop started again reconnected, caught up and ran its whole upkeep, which held up the next
  /// such step for seconds (a call taking 13 s to start).
  WithClient(ClientJob),
  /// Ends [`SyncRunner::run`], which hands the client back.
  Stop,
}

/// What [`RunnerCommand::WithClient`] runs: it gets the client as `&mut dyn Any` (the runner's
/// `Client<A, S>`, for the host to downcast to its own), and answers through a channel of its own.
pub struct ClientJob(Box<ClientJobFn>);

/// The work of a [`ClientJob`].
type ClientJobFn = dyn for<'a> FnOnce(&'a mut dyn Any) -> LocalBoxFuture<'a, ()> + Send;

impl ClientJob {
  pub fn new(job: impl for<'a> FnOnce(&'a mut dyn Any) -> LocalBoxFuture<'a, ()> + Send + 'static) -> Self {
    Self(Box::new(job))
  }
}

impl fmt::Debug for ClientJob {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.write_str("ClientJob")
  }
}

/// What woke the runner.
enum Wake {
  Command(Option<RunnerCommand>),
  Frame(Option<Result<GatewayServerMessage, ApiError>>),
  NetworkChanged,
  /// Storage answered the running blob upload.
  Uploaded(Result<(), ApiError>),
  Downloaded(Finished),
  Tick,
}

impl Default for RunnerSettings {
  fn default() -> Self {
    Self {
      tick: Duration::from_secs(5),
      connection: ConnectionSettings::default(),
      upkeep_interval: Duration::from_secs(60),
      background_page_gap: Duration::from_millis(100),
    }
  }
}

impl<A: ServerApi + 'static, S: LocalStore + 'static> SyncRunner<A, S> {
  /// `on_change` runs after anything that may have changed the store (the UI re-reads it).
  pub fn new(
    mut client: Client<A, S>,
    settings: RunnerSettings,
    on_change: Box<dyn Fn()>,
  ) -> (Self, RunnerHandle) {
    // This loop reads what a catch-up leaves, between its other work (issue #1448).
    if let Err(error) = client.read_backlogs_in_background() {
      tracing::warn!(%error, "backlogs left by an earlier run not found; the next catch-up reads them");
    }
    let stop = SyncStopRequest::default();
    client.share_stop_request(stop.clone());
    let (sender, commands) = mpsc::unbounded();
    let on_change: std::rc::Rc<dyn Fn()> = on_change.into();
    let mut connection = ConnectionSupervisor::new(settings.connection.clone(), ConnectionStatus::new());
    let notify = on_change.clone();
    connection.set_observer(Box::new(move |_| notify()));
    let upkeep = Upkeep::new(settings.upkeep_interval).with_uploads(UploadMode::Host);
    let runner = Self {
      client,
      settings,
      commands,
      on_change,
      connection,
      maybe_network: None,
      next_tick_ms: i64::MIN,
      next_background_page_ms: i64::MIN,
      upkeep,
      #[cfg(feature = "ui")]
      typing: TypingAnnouncer::default(),
      #[cfg(feature = "ui")]
      canvas_presence: CanvasPresenceAnnouncer::default(),
      maybe_upload: None,
      is_upload_due: true,
      downloads: Downloads::default(),
      maybe_reported_bytes: None,
      drained: Vec::new(),
      caught_up: Vec::new(),
      #[cfg(feature = "ui")]
      maybe_on_command_failed: None,
    };
    (runner, RunnerHandle { sender, stop })
  }

  /// Reconnects at once whenever `changes` reports a network change or a wake-up.
  pub fn watch_network(&mut self, changes: &NetworkChanges) {
    self.maybe_network = Some(changes.subscribe());
  }

  /// Calls `on_failed` with the failure of every queued UI command that fails.
  #[cfg(feature = "ui")]
  pub fn report_command_failures(&mut self, on_failed: Box<dyn Fn(ActionFailure)>) {
    self.maybe_on_command_failed = Some(on_failed);
  }

  /// Reports the connection's state to `status` (kept by the app across runner restarts).
  pub fn share_connection_status(&mut self, status: ConnectionStatus) {
    self.connection.share_status(status);
  }

  /// The gateway connection's state, readable while the runner runs.
  pub fn connection_status(&self) -> ConnectionStatus {
    self.connection.status()
  }

  /// Runs until [`RunnerCommand::Stop`] or until every handle is dropped; returns the client.
  pub async fn run(mut self) -> Client<A, S> {
    self.flush().await;
    loop {
      // The sync after connecting happens in here: the UI is told as the server answers, the list
      // grows and each conversation is caught up, the open one first.
      let signal = self.client.sync_progress_signal();
      let notify = self.on_change.clone();
      let connected = notify_sync_progress_during(
        &signal,
        move || notify(),
        self.connection.connect_if_due(&mut self.client),
      )
      .await;
      if connected.is_some() {
        // A resumed session keeps what the server last knew, which may be an away timeout.
        self.report_activity().await;
        // Back online: what waited goes out now, not on the next tick.
        self.is_upload_due = true;
        self.client.retry_sends_now();
        // And saves that failed on the outage continue.
        self.downloads.network_back();
        self.flush().await;
        self.changed();
        self.answer_caught_up();
      }
      self.start_upload().await;
      self.start_downloads().await;
      match self.next_wake().await {
        Wake::Command(None | Some(RunnerCommand::Stop)) => {
          if self.connection.is_connected() {
            self.client.note_gateway_closing();
          }
          // Work on the returned client outside a loop is never cut short by this loop's stop.
          self.client.share_stop_request(SyncStopRequest::default());
          return self.client;
        },
        Wake::Command(Some(command)) => self.on_command(command).await,
        Wake::Frame(maybe_frame) => self.on_frame(maybe_frame).await,
        Wake::NetworkChanged => {
          let now = self.client.now_ms();
          self.downloads.network_back();
          self.client.retry_sends_now();
          self.connection.network_changed(now).await;
        },
        Wake::Uploaded(sent) => self.on_uploaded(sent).await,
        Wake::Downloaded(finished) => {
          if Downloads::finish(&mut self.client, finished) {
            self.changed();
          }
        },
        Wake::Tick => {
          self.on_tick().await;
          self.load_background_history().await;
          self.decide_row_flags();
        },
      }
      self.report_progress();
      self.report_delivered().await;
      self.answer_drained();
      self.answer_caught_up();
    }
  }

  async fn next_wake(&mut self) -> Wake {
    let now = self.client.now_ms();
    // A clock set back leaves the tick an hour away, and a busy connection wakes the loop more
    // often than the clamp below lets a tick through: rewind on every wake, not in the tick only,
    // so the tick comes now (issue #1673).
    self.next_tick_ms = rewound(self.next_tick_ms, now, self.settings.tick);
    self.next_background_page_ms = rewound(self.next_background_page_ms, now, self.settings.tick);
    let deadline = self
      .connection
      .next_deadline_ms()
      .map_or(self.next_tick_ms, |deadline| deadline.min(self.next_tick_ms));
    // While a file goes up or down, the app reads its progress again every so often.
    let deadline = match self.maybe_reported_bytes {
      Some(_) => deadline.min(now.saturating_add(millis(TRANSFER_PROGRESS))),
      None => deadline,
    };
    // Never longer than a tick: after the wall clock went back, the connection's deadlines lie in
    // the "future" by the jump until it notices the jump and moves them (robustness.md, "Time").
    let until_ms = sleep_ms_until(deadline, now, self.settings.tick);
    // A catch-up's backlogs and a first sync's older history: at once, but only after everything
    // the select below looks at first (commands, frames, network changes, transfers).
    let until_ms = if self.is_background_history_due() {
      until_ms.min(self.next_background_page_ms.saturating_sub(now).max(0))
    } else {
      until_ms
    };
    // Rows waiting for their unread flags or the import's decision: the next slice at once, after
    // everything the select looks at first, as the desktop's loop runs them.
    let until_ms = if self.is_row_flags_backlog() { 0 } else { until_ms };
    let Self {
      commands,
      connection,
      maybe_network,
      maybe_upload,
      downloads,
      ..
    } = self;
    let frame = Box::pin(connection.receive());
    let network = Box::pin(async {
      match maybe_network {
        Some(changes) => changes.next().await,
        None => std::future::pending().await,
      }
    });
    let uploaded = Box::pin(async {
      match maybe_upload {
        Some(upload) => upload.sent().await,
        None => std::future::pending().await,
      }
    });
    let downloaded = Box::pin(downloads.next_finished());
    let tick = Box::pin(platform::sleep(Duration::from_millis(until_ms.unsigned_abs())));
    let transfers = select(uploaded, downloaded);
    match select(
      commands.next(),
      select(select(frame, network), select(transfers, tick)),
    )
    .await
    {
      Either::Left((maybe_command, _)) => Wake::Command(maybe_command),
      Either::Right((Either::Left((Either::Left((maybe_frame, _)), _)), _)) => Wake::Frame(maybe_frame),
      Either::Right((Either::Left((Either::Right((Some(()), _)), _)), _)) => Wake::NetworkChanged,
      // Whoever reported network changes is gone; carry on without them.
      Either::Right((Either::Left((Either::Right((None, _)), _)), _)) => {
        *maybe_network = None;
        Wake::Tick
      },
      Either::Right((Either::Right((Either::Left((Either::Left((sent, _)), _)), _)), _)) => {
        Wake::Uploaded(sent)
      },
      Either::Right((Either::Right((Either::Left((Either::Right((finished, _)), _)), _)), _)) => {
        Wake::Downloaded(finished)
      },
      Either::Right((Either::Right((Either::Right(((), _)), _)), _)) => Wake::Tick,
    }
  }

  async fn on_command(&mut self, command: RunnerCommand) {
    match command {
      RunnerCommand::Flush => {},
      RunnerCommand::Drain(drained) => {
        self.drained.push(drained);
        // Something may still wait for its retry time: try now rather than on the next tick.
        self.is_upload_due = true;
      },
      RunnerCommand::CatchUp(caught_up) => {
        self.caught_up.push(caught_up);
        // Connected already: the connection's catch-up is done and its events arrive live.
        self.answer_caught_up();
        return;
      },
      RunnerCommand::SetActivity(activity) => {
        self.client.set_device_activity(activity);
        self.report_activity().await;
        // Nothing to flush: the activity changes no stored state.
        return;
      },
      RunnerCommand::IndexSearch => {
        self.upkeep.index_search_now(&mut self.client);
        // Nothing to flush: the index changes nothing shown.
        return;
      },
      #[cfg(feature = "ui")]
      RunnerCommand::Ui(CoreCommand::Typing {
        conversation,
        maybe_thread,
      }) => {
        self.announce_typing(conversation, maybe_thread).await;
        // Nothing to flush: typing changes no stored state.
        return;
      },
      #[cfg(feature = "ui")]
      RunnerCommand::Ui(CoreCommand::AnnounceCanvas { conversation, note }) => {
        let now = self.client.now_ms();
        self
          .canvas_presence
          .announce(&self.client, &mut self.connection, conversation, note, now)
          .await;
        // Nothing to flush: a word about the notes changes no stored state.
        return;
      },
      // Uploads and saves run beside the loop.
      #[cfg(feature = "ui")]
      RunnerCommand::Ui(CoreCommand::UploadFiles) => self.is_upload_due = true,
      #[cfg(feature = "ui")]
      RunnerCommand::Ui(CoreCommand::DownloadFile {
        conversation,
        attachment,
      }) => self.downloads.save(conversation, attachment),
      #[cfg(feature = "ui")]
      RunnerCommand::Ui(CoreCommand::ControlDownload { attachment, control }) => {
        self.downloads.control(attachment, control);
      },
      #[cfg(feature = "ui")]
      RunnerCommand::Ui(command) => {
        let now = self.client.now_ms();
        // A command can take long (an upload, a big history page); heartbeats go on meanwhile.
        let result = self
          .connection
          .keep_alive(now, self.client.run_ui_command(command))
          .await;
        if let Err(error) = result {
          tracing::warn!(%error, "UI command failed");
          if let Some(on_failed) = &self.maybe_on_command_failed {
            on_failed(error.to_failure());
          }
        }
        // It may have answered a read, also as failed (a list's status): read again.
        self.changed();
      },
      RunnerCommand::WithClient(job) => {
        let now = self.client.now_ms();
        // A call's preparation asks the server; heartbeats go on meanwhile.
        self.connection.keep_alive(now, (job.0)(&mut self.client)).await;
        self.changed();
      },
      // Handled by `run`.
      RunnerCommand::Stop => return,
    }
    self.flush().await;
  }

  async fn on_frame(&mut self, maybe_frame: Option<Result<GatewayServerMessage, ApiError>>) {
    if self.connection.on_frame(&mut self.client, maybe_frame).await {
      self.changed();
    }
  }

  async fn on_tick(&mut self) {
    let now = self.client.now_ms();
    self.connection.on_tick(now).await;
    self.next_tick_ms = rewound(self.next_tick_ms, now, self.settings.tick);
    if now < self.next_tick_ms {
      // Woken for the connection only.
      return;
    }
    self.next_tick_ms = now.saturating_add(millis(self.settings.tick));
    // Retries of failed uploads come due with time.
    self.is_upload_due = true;
    // The upkeep may resync many conversations; heartbeats go on meanwhile.
    let is_changed = self
      .connection
      .keep_alive(now, self.upkeep.tick(&mut self.client))
      .await;
    if is_changed {
      self.changed();
    }
  }

  /// One more slice of the unread counts' row flags and the import's decisions while a backlog
  /// waits (docs/unread-model.md §4.7, §5 step 4): the tick runs one per minute, too few for the
  /// backlog an update leaves (every conversation of an imported workspace).
  fn decide_row_flags(&mut self) {
    #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
    if self.upkeep.is_row_flags_backlog() {
      self.upkeep.classify_rows(&self.client);
    }
  }

  fn is_row_flags_backlog(&self) -> bool {
    #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
    {
      self.upkeep.is_row_flags_backlog()
    }
    #[cfg(not(all(feature = "ui", not(target_arch = "wasm32"))))]
    {
      false
    }
  }

  fn is_background_history_due(&self) -> bool {
    self.connection.is_connected() && self.client.is_background_history_due()
  }

  /// One page of a backlog or of a first sync's older history, so whatever arrives next is answered
  /// after it. Paced ([`RunnerSettings::background_page_gap`]): back to back, the pages held the
  /// engine and the store for the whole backlog, and the app's reads queued up behind them.
  async fn load_background_history(&mut self) {
    let now = self.client.now_ms();
    // The wall clock went back: the pause counts from now, not from the time before the jump.
    self.next_background_page_ms = rewound(self.next_background_page_ms, now, self.settings.tick);
    if !self.is_background_history_due() || now < self.next_background_page_ms {
      return;
    }
    let is_changed = self
      .connection
      .keep_alive(now, self.client.load_background_history_page())
      .await;
    let ended = self.client.now_ms();
    let took = ended.saturating_sub(now);
    self.next_background_page_ms = ended.saturating_add(took.max(millis(self.settings.background_page_gap)));
    if is_changed {
      self.changed();
    }
  }

  async fn flush(&mut self) {
    let now = self.client.now_ms();
    let is_changed = self
      .connection
      .keep_alive(now, upkeep::flush_sends(&mut self.client))
      .await;
    if is_changed {
      self.changed();
    }
  }

  /// Tells the other members that the user types (throttled; offline, it is dropped: a late
  /// indicator would be wrong).
  #[cfg(feature = "ui")]
  async fn announce_typing(
    &mut self,
    conversation: teamcraft_proto::ConversationId,
    maybe_thread: Option<teamcraft_proto::ThreadId>,
  ) {
    let now = self.client.now_ms();
    self
      .typing
      .announce(&mut self.connection, conversation, maybe_thread, now)
      .await;
  }

  /// Tells the server what the device last said about its activity; offline, the next connection
  /// does. A failed send replaces the connection, which then reports it again.
  async fn report_activity(&mut self) {
    if !self.connection.is_connected() {
      return;
    }
    let message = GatewayClientMessage::SetActivity {
      activity: self.client.device_activity().clone(),
    };
    let now = self.client.now_ms();
    if !self.connection.send(now, &message).await {
      tracing::debug!("device activity not reported");
    }
  }

  /// Tells the server how far the DMs this device stored reach (delivered ticks, issue #598).
  async fn report_delivered(&mut self) {
    let now = self.client.now_ms();
    self.client.report_delivered(&mut self.connection, now).await;
  }

  /// Starts the next due upload, if none runs; drops a running one whose file was cancelled (or its
  /// message deleted), which stops it.
  async fn start_upload(&mut self) {
    if !self.is_upload_due {
      return;
    }
    if let Some(upload) = &self.maybe_upload
      && !self.client.is_upload_current(upload)
    {
      self.maybe_upload = None;
      self.changed();
    }
    if self.maybe_upload.is_some() {
      return;
    }
    self.is_upload_due = false;
    let now = self.client.now_ms();
    match self.connection.keep_alive(now, self.client.start_upload()).await {
      Ok(Some(upload)) => {
        self.maybe_upload = Some(upload);
        // The pending message shows the file's thumbnail from now on.
        self.changed();
      },
      Ok(None) => {},
      Err(error) => tracing::debug!(%error, "upload not started"),
    }
  }

  /// The running upload's blob is stored (or failed): the file goes into its message, which is sent
  /// once all its files are up.
  async fn on_uploaded(&mut self, sent: Result<(), ApiError>) {
    let Some(upload) = self.maybe_upload.take() else {
      return;
    };
    let now = self.client.now_ms();
    if let Err(error) = self
      .connection
      .keep_alive(now, self.client.finish_upload(upload, sent))
      .await
    {
      tracing::debug!(%error, "upload not finished");
    }
    self.is_upload_due = true;
    self.flush().await;
    self.changed();
  }

  async fn start_downloads(&mut self) {
    let now = self.client.now_ms();
    if self
      .connection
      .keep_alive(now, self.downloads.start_due(&mut self.client))
      .await
    {
      self.changed();
    }
  }

  /// Tells the app to read again when the transfers in flight moved on.
  fn report_progress(&mut self) {
    let moved = self.client.transfers().moved_bytes();
    if moved != self.maybe_reported_bytes {
      self.maybe_reported_bytes = moved;
      // Shown with the files, outside the store: the screens' numbers move (issue #2533).
      self.client.store().note_shown_change();
      self.changed();
    }
  }

  /// Answers the [`RunnerCommand::Drain`] requests once nothing waits for the server.
  fn answer_drained(&mut self) {
    self.drained.retain(|drained| !drained.is_canceled());
    if self.drained.is_empty() {
      return;
    }
    match PendingWork::read(self.client.store()) {
      Ok(pending) if pending.is_empty() => {
        for drained in self.drained.drain(..) {
          // The asker may have given up meanwhile; nothing to tell it then.
          let _ = drained.send(());
        }
      },
      Ok(_) => {},
      Err(error) => tracing::debug!(%error, "pending work not read"),
    }
  }

  /// Answers the [`RunnerCommand::CatchUp`] requests once a connection is up and caught up, with no
  /// backlog left to read now (one waiting for its retry doesn't hold the answer up).
  fn answer_caught_up(&mut self) {
    if self.caught_up.is_empty()
      || !self.connection.is_connected()
      || self.client.is_replaying()
      || self.client.is_backlog_due()
    {
      return;
    }
    for caught_up in self.caught_up.drain(..) {
      // The asker may have given up meanwhile; nothing to tell it then.
      let _ = caught_up.send(());
    }
  }

  fn changed(&self) {
    (self.on_change)();
  }
}

impl RunnerHandle {
  /// Queues a command; returns `false` if the runner has stopped.
  pub fn send(&self, command: RunnerCommand) -> bool {
    if matches!(command, RunnerCommand::Stop) {
      self.stop.request();
    }
    self.sender.unbounded_send(command).is_ok()
  }
}

fn millis(duration: Duration) -> i64 {
  i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}
