//! The engine thread: owns the client and the sync loop, and runs the jobs the [`crate::TeamCraft`]
//! handle posts, one at a time, on a current-thread runtime. What the app reads from the local store
//! doesn't wait for it ([`crate::reads`]).

use std::any::Any;
use std::cell::RefCell;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::model::{
  Conversation as ConversationView, ConversationKind as ConversationKindView, UserId,
};
use teamcraft_core::api::dpop::DpopProver;
use teamcraft_core::api::{AccessTokenSource, ApiError, HttpRendezvous, HttpServerApi, ServerApi};
use teamcraft_core::client::NewDeviceLink;
use teamcraft_core::client::files::sweep_staged_copies;
use teamcraft_core::client::{
  CatchUpFocus, HistoryBackfill, LinkAnnouncement, LinkApproval, LinkRequestList, PushRegistrar,
  ReceiptCancel, SIGN_OUT_REVOKE_PATIENCE, SegmentPlan,
};
use teamcraft_core::clock::{Clock as _, SystemClock};
use teamcraft_core::composer_preview::ComposerFetches;
use teamcraft_core::connection::{ConnectionStatus, NetworkChanges};
use teamcraft_core::pending_work::PendingWork;
use teamcraft_core::prefetch::load_segment_prefetch;
use teamcraft_core::push_guard;
use teamcraft_core::push_preview::{PreviewGap, PushPreview, push_preview};
use teamcraft_core::push_probe::{PROBE_OVERLAY_BYTES, probe_push};
use teamcraft_core::records;
use teamcraft_core::runner::{ClientJob, RunnerCommand, RunnerHandle, RunnerSettings, SyncRunner};
use teamcraft_core::search_index_thread::SearchIndexThread;
use teamcraft_core::store::{
  DEFAULT_MESSAGE_CACHE_BYTES, LaneStore, LocalStore as _, OverlayStore, TrackedStore,
};
use teamcraft_core::ui_backend::{CoreChatBackend, CoreCommand, EntryNeed, FeedAnchor};
use teamcraft_core::{
  Client, ClientSettings, CoreError, EnrollmentOptions, EnrollmentSecret, LinkCodeKind, LinkOffer,
  PendingEnrollment,
};
use teamcraft_crypto::backup::Argon2Settings;
use teamcraft_crypto::recovery_key::RecoveryKey;
use teamcraft_crypto::secret::{SecretBytes, SymmetricKey};
use teamcraft_proto::{
  CallJoinTokenResponse, ConversationId, CreateCallJoinTokenRequest, DeviceActivity, DeviceId, Id, PushKind,
};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, LocalSet};
use tracing::Instrument as _;

use crate::calls::{CallHub, CallPreparation, RunningCalls};
use crate::device_proofs::{DeviceKeyProofs, DeviceProofKey};
use crate::error::TeamCraftError;
use crate::logging::LIFECYCLE;
use crate::logging::{self, JobClock};
use crate::perf_jobs::{self, EngineWorkRun, PerfJobKind, SYNC_LOOP_WORK};
use crate::push_lane::{
  PushEngineAnswer, PushEnginePart, PushEngineWait, PushLane, SyncRunning, is_ring_answered, log_push_opened,
  notification_of, record_push, store_or_server_preview,
};
use crate::reads::{ReadLanes, ReadQueue};
use crate::server_pool::ServerPool;
use crate::store_kind::{self, Backend, Commits, Limits, READ_LANE_LIMITS, SEGMENT_PLAN_LIMITS};
use crate::store_threads::StoreHold;
use crate::types::{
  AccountState, AppConfig, DirectPeer, LinkPlatform, LinkRequestItem, Presence, PushNotification,
  PushService, SegmentPrefetchResult, StoreProblem, TestPushResult,
};
use crate::{AccessToken, EventListener, TokenProvider};

/// Decrypted downloads, one folder per account below it. The Android app hands these to other
/// apps through its FileProvider and names the folder too (`SharedFiles.DOWNLOADS_DIR`, #1761):
/// change both together.
/// Wrong short codes allowed before a link approval is dropped.
const MAX_APPROVAL_MISSES: u8 = 3;
const DOWNLOADS_DIR: &str = "downloads";

/// Stack of the engine and read threads. They run the deepest calls (creating keys, MLS commits,
/// the sync loop); Rust's 2 MiB default overflowed on a phone in a debug build (#1504). Only
/// address space is reserved; pages are used as the stack grows.
pub(crate) const THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;
/// Names of the engine thread's work outside its jobs, as a lane-blocked report names them.
const OPEN_CLIENT_WORK: &str = "open_client";
/// How long the sync loop works on the engine thread before it hands the thread to the jobs
/// waiting there (#2530): its catch-up after a start or a resume ran 2 s and more in one go
/// ("Engine lane blocked: sync_loop"), and `start`, a meeting watch or a send's hand-over waited
/// for all of it. A job now waits about one turn; the catch-up ends a group of writes at each break.
pub(crate) const ENGINE_THREAD_TURN: Duration = Duration::from_millis(50);
/// How long stopping the engine waits for the purge of the local database's log (#1684): a few
/// syncs of a phone's flash when no read holds the log.
const PURGE_BEFORE_SUSPEND: Duration = Duration::from_secs(1);
/// The longest a wake-up is worked on before its notification is shown with what is known by then.
/// FCM gives a high-priority message about 10 s; the app hands over to expedited work at 8 s.
pub(crate) const PUSH_PREVIEW_BUDGET: Duration = Duration::from_secs(7);
/// The part of [`PUSH_PREVIEW_BUDGET`] for fetching and decrypting the message alone; the rest is
/// for catching the conversation up if that fails.
pub(crate) const PUSH_FETCH_BUDGET: Duration = Duration::from_secs(4);
/// What must be left of [`PUSH_PREVIEW_BUDGET`] to start following the groups, which can't be cut
/// short once begun.
const PUSH_FOLLOW_MIN_LEFT: Duration = Duration::from_secs(2);
/// The longest the iOS notification extension works on a wake-up it probes (issue #839): the
/// fetch, then the probe. The system gives it about 30 s, of which the wait for the app's lock may
/// take 8; past that it shows the generic text itself.
const PUSH_PROBE_BUDGET: Duration = Duration::from_secs(14);
/// The decrypted downloads an account keeps: the disk cache the apps reopen pictures and files from
/// without downloading them again. Above it the least recently used go at start and before every
/// download, as apps fetch by themselves while they run (a deleted file is fetched again when opened:
/// its transfer shows as remote). Partial downloads live elsewhere, so none of them goes.
const MAX_DOWNLOADS_BYTES: u64 = 1024 * 1024 * 1024;
/// Downloads used this recently aren't trimmed while the app runs: they may be on screen.
const RECENT_DOWNLOAD_USE: Duration = Duration::from_secs(10 * 60);
/// Plaintext copies of files waiting to be uploaded, one folder per account below it.
const UPLOAD_STAGING_DIR: &str = "outgoing";
/// Decoded messages of the conversations read last, kept so the open conversation isn't decrypted
/// again on every change (issue #155; as many as the desktop keeps). A memory-constrained process
/// (the iOS notification extension) keeps none. Bounded by bytes, not by messages (issue #1125).
const MESSAGE_CACHE_BYTES: usize = DEFAULT_MESSAGE_CACHE_BYTES;
/// A sync loop that keeps dying waits this long at most before the next one starts; the first
/// restart is immediate.
const MAX_LOOP_RESTART_DELAY: Duration = Duration::from_secs(300);
/// A sync loop that ran this long counts as healthy: the next death restarts at once again.
const LOOP_STABLE_AFTER: Duration = Duration::from_secs(300);

/// A boxed future that stays on the engine thread.
pub(crate) type LocalFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
/// Work for the engine thread.
pub(crate) type Job = Box<dyn for<'a> FnOnce(&'a mut Engine) -> LocalFuture<'a, ()> + Send>;

/// `job` as work for the engine thread that is timed and named like every job of the app (a
/// lane-blocked report names it), and where its answer comes.
pub(crate) fn timed_job<R, F>(job: F) -> (Job, oneshot::Receiver<Result<R, TeamCraftError>>)
where
  R: Send + 'static,
  F: for<'a> FnOnce(&'a mut Engine) -> LocalFuture<'a, Result<R, TeamCraftError>> + Send + 'static,
{
  let (reply, answer) = oneshot::channel();
  let queued = std::time::Instant::now();
  let timing = perf_jobs::queued(PerfJobKind::EngineQueue, std::any::type_name::<F>());
  let boxed: Job = Box::new(move |engine| {
    Box::pin(async move {
      let span = timing.span();
      let running = timing.start();
      let clock = JobClock::start();
      let result = job(engine).instrument(span).await;
      logging::slow_job(std::any::type_name::<F>(), clock.started() - queued, clock.ran());
      running.done();
      // The caller may have given up waiting (cancelled coroutine); nothing to tell it then.
      let _ = reply.send(result);
    })
  });
  (boxed, answer)
}

/// `job` as work for the engine thread that nobody waits for, timed and named `name` like the
/// others: it holds the queue as long as they do, and unnamed it was the `unknown` blocker of what
/// waited behind it (issue #2530).
pub(crate) fn posted_job<F>(name: &'static str, job: F) -> Job
where
  F: for<'a> FnOnce(&'a mut Engine) -> LocalFuture<'a, ()> + Send + 'static,
{
  let timing = perf_jobs::queued(PerfJobKind::EngineQueue, name);
  Box::new(move |engine| {
    Box::pin(async move {
      let span = timing.span();
      let running = timing.start();
      job(engine).instrument(span).await;
      running.done();
    })
  })
}

pub(crate) type Api = HttpServerApi<ForeignTokens>;
pub(crate) type Store = TrackedStore<LaneStore<Backend>>;
pub(crate) type CoreClient = Client<Api, Store>;

pub(crate) struct Engine {
  /// A process short of memory (the iOS notification extension): the client leaves upkeep to the app.
  is_memory_constrained: bool,
  /// Where downloaded files are decrypted to (inside the app's private storage).
  download_dir: PathBuf,
  maybe_push_gateway_url: Option<String>,
  /// Where the app copies files to upload; the core deletes each copy once it went up.
  upload_staging_dir: PathBuf,
  /// The folder of downloads older versions shared between accounts.
  shared_downloads: PathBuf,
  tokens: ForeignTokens,
  /// The engine thread's connections to the server, shared by every request made here.
  http: ServerPool,
  /// The connections of the requests on the HTTP runtime (pictures, directory), off this thread.
  side_http: Arc<ServerPool>,
  listener: Arc<dyn EventListener>,
  pub(crate) store: Store,
  pub(crate) client: ClientSlot,
  /// Who the user is, once enrolled. Everything else the backend knows the app reads on the read
  /// thread, which has its own ([`ReadQueue`]).
  maybe_backend: Option<CoreChatBackend<Store>>,
  /// The composer's link previews, fetched beside the sync loop (#2073).
  maybe_composer_fetches: Option<ComposerFetches<Store>>,
  reads: ReadQueue,
  /// Opens read connections of their own beside the writer's (the segment prefetch).
  lanes: LaneOpener,
  /// This device, once enrolled; readable while the sync loop owns the client.
  maybe_device_id: Option<DeviceId>,
  /// One push registration at a time, beside the sync loop and the jobs ([`PushRegistrar`]).
  push_turn: Rc<tokio::sync::Mutex<()>>,
  /// Where the app's pushes are opened, beside this thread (issue #2441).
  push_lane: Arc<PushLane>,
  /// Whether a sync loop runs, for the push lane, which can't look at [`Self::client`].
  sync_running: SyncRunning,
  /// Held by the threads of this engine that open the store (the search index's, issue #2534).
  store_hold: StoreHold,
  /// Sync loops that died since one last ran for [`LOOP_STABLE_AFTER`].
  loop_deaths: u32,
  maybe_loop_started: Option<tokio::time::Instant>,
  /// The enrolled identity's fingerprint (empty before enrollment).
  pub(crate) identity_fingerprint: String,
  pub(crate) maybe_recovery: Option<teamcraft_core::client::OrgRecoveryAttempt>,
  maybe_link_offer: Option<Rc<LinkOffer>>,
  /// What the new device tells the user's other devices about itself while it waits.
  maybe_link_announcement: Option<LinkAnnouncement>,
  /// The new device's wait in the relay, which runs beside the jobs (issue #999).
  new_link: NewLinkWait,
  maybe_approval: Option<PendingApproval>,
  /// Stops the wait for the receipt of the keys this device sent, which runs beside the jobs
  /// (issue #415).
  maybe_receipt: Option<ReceiptCancel>,
  calls: CallHub,
  /// Applied to decrypted push texts (keywords, first name).
  pub(crate) signals: SyncSignals,
  /// Whether the app asked for syncing (foreground) and hasn't stopped it since.
  is_syncing_for_app: bool,
  /// Background drains under way (issue #158). The sync loop runs while the app syncs or any drain
  /// waits; the app stopping hands it over to them, the last one ends it.
  active_drains: usize,
  /// The engine thread's own queue, for a drain to end itself without the caller (who may be
  /// cancelled by the OS meanwhile). Weak, so the thread still ends once the app drops its handle.
  maybe_jobs: Option<mpsc::WeakUnboundedSender<Job>>,
  /// When the meeting upkeep last had the core compare each meeting's signed admitters (#1841).
  pub(crate) meeting_admitters_synced: crate::meetings::AdmittersSyncedAt,
  /// What the meeting watch keeps between runs (#2258): the list it read last, and who it is
  /// letting in.
  pub(crate) meeting_watch: crate::meeting_admission::MeetingWatchState,
}

/// What the app's handle shares with every sync loop the engine starts.
#[derive(Clone)]
pub(crate) struct SyncSignals {
  pub(crate) network: NetworkChanges,
  pub(crate) connection: ConnectionStatus,
  /// The conversation the user looks at: a catch-up reads it ahead of the others (issue #247). Set
  /// by every read of a conversation's messages, as on the desktop; until it was, a conversation
  /// opened from a notification after a long absence waited for every other one (issue #972).
  pub(crate) catch_up_focus: CatchUpFocus,
  /// The newest ID token the app handed over.
  pub(crate) id_tokens: IdTokens,
  /// The calls running in the user's conversations (issue #1352).
  pub(crate) running_calls: RunningCalls,
  /// Where queued commands that failed wait for the app (#2242).
  pub(crate) command_failures: crate::command_failures::CommandFailures,
}

/// Where a push's preview spent its time, for the `push opened` line: durations only.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PushTimes {
  /// Waiting for the app's access token (a refresh may ask the identity provider).
  pub(crate) auth_wait: Duration,
  /// Fetching and decrypting the message (a connection to the server first, after a pause).
  pub(crate) fetch: Duration,
  /// The app's own client catching the conversation up.
  pub(crate) catch_up: Duration,
  /// The notification extension's probe.
  pub(crate) probe: Duration,
}

/// The new device's wait in the relay ([`Engine::wait_for_link_peer`]): a task on the engine thread
/// beside the jobs, and the link it leaves once the other device answered. Dropping it ends the wait.
#[derive(Default)]
struct NewLinkWait {
  maybe_task: Option<JoinHandle<()>>,
  link: Rc<RefCell<Option<NewDeviceLink<HttpRendezvous>>>>,
}

/// Tells the engine when the sync loop's task unwinds: a panic ends only that task, and nothing else
/// would notice while the slot says `Running` (issue #1142).
struct LoopDeathNotice(Option<mpsc::WeakUnboundedSender<Job>>);

/// What opening the engine needs, checked once. The handle keeps it while the local store is
/// unreadable, to open the engine again after a reset (issue #414); the key zeroizes on drop.
pub(crate) struct EngineStart {
  server_url: String,
  maybe_push_gateway_url: Option<String>,
  /// The app's private files directory.
  data_dir: PathBuf,
  account: String,
  key: SymmetricKey,
  tokens: Arc<dyn TokenProvider>,
  /// The app's key for DPoP proofs, where it keeps one (iOS).
  maybe_device_key: Option<Arc<dyn DeviceProofKey>>,
  listener: Arc<dyn EventListener>,
  signals: SyncSignals,
  /// The process has little memory (the iOS notification extension): small store caches.
  is_memory_constrained: bool,
}

/// The queues of an opened engine.
#[derive(Clone)]
pub(crate) struct EngineThreads {
  pub(crate) jobs: mpsc::UnboundedSender<Job>,
  /// The pushes' part on the engine, taken before the jobs ([`PushLane`], issue #2441).
  pub(crate) push_jobs: mpsc::UnboundedSender<Job>,
  /// Where the app's pushes are opened, beside the engine. Weak: the engine owns it, so its store
  /// connection closes with the engine's (a reset renames the files once every connection let go).
  pub(crate) push_lane: std::sync::Weak<PushLane>,
  pub(crate) reads: ReadQueue,
  /// The server for requests that run on the HTTP runtime and need nothing of the engine.
  pub(crate) http: Arc<ServerPool>,
}

/// Told when the client finds the store unreadable after the engine started: why, and what opens the
/// engine again after a reset (issue #414).
pub(crate) type LateProblem = Box<dyn FnOnce(StoreProblem, EngineStart, Box<dyn FnOnce()>) + Send>;

/// Why the engine didn't open.
#[derive(Debug)]
pub(crate) enum OpenError {
  /// The local store can't be read by this version, now or after a restart (issue #414): the user
  /// decides what happens to it.
  Unreadable(StoreProblem),
  Failed(TeamCraftError),
}

/// Where the client is: not enrolled yet, held by the engine, or running in the sync loop.
/// `Missing` on an enrolled device repairs itself ([`Engine::repair_client`]), and `Running` may name
/// a loop that died ([`Engine::collect_dead_loop`]): neither takes a restart of the app (issue #1142).
pub(crate) enum ClientSlot {
  Missing,
  Idle(Box<CoreClient>),
  Running {
    handle: RunnerHandle,
    task: JoinHandle<CoreClient>,
  },
}

/// An approval on this device waiting for the user's confirmation; the sync loop pauses meanwhile.
struct PendingApproval {
  approval: LinkApproval<HttpRendezvous>,
  was_running: bool,
  /// Wrong codes typed so far; the attempt ends after [`MAX_APPROVAL_MISSES`].
  misses: u8,
}

/// Where a UI command's failure goes ([`Engine::run_commands`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandErrors {
  /// To the caller, who waits for the commands.
  Return,
  /// To the app's command failures: nobody waits (an action's local half, issue #2530).
  Report,
}

/// What a background run of the sync loop waits for ([`Engine::begin_drain`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DrainGoal {
  /// Nothing waits for the server any more (issue #158).
  PendingWork,
  /// A connection is up and caught up (notifications.md, "Sync wake-ups").
  CaughtUp,
}

/// Whether a push payload is opened as it arrives or again later to update its notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PushOpening {
  /// The push service delivered it now.
  Received,
  /// The app opens it again because the first try could not read the message in time.
  Retry,
  /// A later look, minutes on, with time to spare: it asks the server how far the user has read.
  /// Not for a try with a tight bound ([`Self::Retry`]): the answer costs up to
  /// [`PUSH_FETCH_BUDGET`], and a text already read must not be lost to that wait.
  LateLook,
  /// The app looks whether the sync stored the message meanwhile: no network, nothing that waits.
  StoreOnly,
}

impl PushOpening {
  /// Whether this opening asks the server for the read position: only a late look of the app's own
  /// client, while it isn't syncing (the gateway keeps it fresh then).
  pub(crate) fn refreshes_read_position(self, reader: PushReader, is_client_idle: bool) -> bool {
    self == Self::LateLook && reader == PushReader::App && is_client_idle
  }

  /// Whether this opening asks the server how a ring ended (issue #1257): only a late look of the
  /// app at a ring. Unlike the read position, also while the sync runs: the gateway doesn't replay
  /// a ring that ended.
  pub(crate) fn asks_how_a_ring_ended(self, reader: PushReader, kind: &PushKind) -> bool {
    self == Self::LateLook && reader == PushReader::App && *kind == PushKind::Call
  }
}

/// Who opens a push: the app, whose client may catch the conversation up, or a notification
/// extension next to the app (iOS), which must not advance the account's state: two processes
/// would each advance their own copy of the MLS state (e2ee.md §7.2, issue #424 review H2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PushReader {
  App,
  Extension,
  /// A notification extension with memory to spare: when the preview couldn't read the message it
  /// catches the conversation up on a throwaway copy of the store through a read-only API, which
  /// advances nothing either (issue #839, [`teamcraft_core::push_probe`]).
  ProbingExtension,
}

impl PushReader {
  /// Whether the client catches the push's conversation up (welcomes, MLS backlog, messages)
  /// when the preview couldn't read the message: only the app's own, and only while it isn't
  /// syncing (the sync loop brings the message itself).
  pub(crate) fn catches_up(self, needs_catch_up: bool, is_client_idle: bool) -> bool {
    self == Self::App && needs_catch_up && is_client_idle
  }

  /// Whether the conversation is caught up on a probe instead (an extension that may).
  fn probes(self, needs_catch_up: bool) -> bool {
    self == Self::ProbingExtension && needs_catch_up
  }
}

/// Whether a push asks the server for its message, after the store's preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PushFetch {
  /// The store's preview is what a fetch would show too.
  NotNeeded,
  /// The sync loop runs and brings the message itself; the app fills the notification in from the
  /// store then (issue #1249), and the push keeps the engine for milliseconds, not seconds.
  LeftToSync,
  Fetch,
}

impl PushFetch {
  pub(crate) fn of(needs_server: bool, is_sync_running: bool) -> Self {
    match (needs_server, is_sync_running) {
      (false, _) => Self::NotNeeded,
      (true, true) => Self::LeftToSync,
      (true, false) => Self::Fetch,
    }
  }
}

/// What came of asking the app for an access token for a push.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PushAccess {
  /// Nothing to fetch: not asked.
  NotAsked,
  Supplied,
  /// The app had none: signed out, or a refresh that failed for now (offline, Doze). Either way
  /// more requests would fail; only the first is a sign-out, which the app handles itself.
  Missing,
  /// The app's refresh took longer than the fetch's time.
  TimedOut,
}

impl PushAccess {
  /// Whether more requests would only fail or wait for the same refresh again.
  pub(crate) fn is_missing(self) -> bool {
    matches!(self, Self::Missing | Self::TimedOut)
  }
}

/// A preview whose message couldn't be read in time: a missing message is the timeout's fault; a
/// policy or setting cut stays as it is.
pub(crate) fn timed_out(mut preview: PushPreview) -> PushPreview {
  if matches!(
    preview.maybe_gap,
    Some(PreviewGap::NoSession | PreviewGap::NotDecrypted)
  ) {
    preview.maybe_gap = Some(PreviewGap::TimedOut);
  }
  preview
}

/// The newest ID token of the session, as the app hands it over ([`crate::TeamCraft::note_id_token`]),
/// and whether the core would like a newer one. Apart from [`TokenProvider`], which the apps implement,
/// so an app that doesn't hand one over yet keeps building and simply signs no roles (e2ee.md §3.1.3).
#[derive(Clone, Default)]
pub(crate) struct IdTokens {
  maybe_token: Arc<Mutex<Option<String>>>,
  is_new_one_wanted: Arc<AtomicBool>,
}

impl IdTokens {
  pub(crate) fn note(&self, maybe_token: Option<String>) {
    // Plain data: a panic elsewhere while it was locked leaves nothing half-changed.
    *self.maybe_token.lock().unwrap_or_else(PoisonError::into_inner) = maybe_token;
  }

  fn current(&self) -> Option<String> {
    self
      .maybe_token
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone()
  }

  fn ask_for_new_one(&self) {
    self.is_new_one_wanted.store(true, Ordering::Relaxed);
  }

  /// Whether the core asked for a newer token since the last time this was called.
  pub(crate) fn take_request(&self) -> bool {
    self.is_new_one_wanted.swap(false, Ordering::Relaxed)
  }
}

/// The app's [`TokenProvider`] as the core's token source.
#[derive(Clone)]
pub(crate) struct ForeignTokens {
  provider: Arc<dyn TokenProvider>,
  id_tokens: IdTokens,
  /// The thread that asks the app for a token where a request shouldn't wait on its own thread.
  asks: std::sync::mpsc::Sender<oneshot::Sender<Result<String, ApiError>>>,
  /// What signs for bound tokens; `None` on a platform that keeps no key.
  maybe_key_proofs: Option<DeviceKeyProofs>,
}

/// [`CoreClient::catch_up_for_push`] within `deadline`, cutting only the cancel-safe steps short.
/// Following the groups (welcomes, MLS) is never dropped halfway: it starts only with
/// [`PUSH_FOLLOW_MIN_LEFT`] to spare and then runs to completion, bounded by its requests' own
/// timeouts; a wake-up that outlasts the receiver's budget continues as expedited work.
async fn catch_up_for_push(
  client: &mut CoreClient,
  conversation: ConversationId,
  deadline: tokio::time::Instant,
) -> Result<(), TeamCraftError> {
  let _step = teamcraft_core::timing::step("push_catch_up");
  let timed_out = || TeamCraftError::Core("push catch-up timed out".into());
  tokio::time::timeout_at(deadline, client.push_refresh_conversation(conversation))
    .await
    .map_err(|_| timed_out())??;
  if deadline.saturating_duration_since(tokio::time::Instant::now()) < PUSH_FOLLOW_MIN_LEFT {
    return Err(timed_out());
  }
  client.push_follow_groups(conversation).await?;
  tokio::time::timeout_at(deadline, client.push_catch_up_messages(conversation))
    .await
    .map_err(|_| timed_out())??;
  Ok(())
}

/// `preview` with the names `later` learned where it had none.
fn with_names_of(mut preview: PushPreview, later: PushPreview) -> PushPreview {
  if preview.maybe_sender_name.is_none() {
    preview.is_sender_source = later.is_sender_source;
    preview.maybe_sender_source_picture = later.maybe_sender_source_picture;
  }
  if preview.maybe_conversation_name.is_none() {
    preview.maybe_channel_image_version = later.maybe_channel_image_version;
  }
  preview.maybe_sender_name = preview.maybe_sender_name.or(later.maybe_sender_name);
  preview.maybe_conversation_name = preview.maybe_conversation_name.or(later.maybe_conversation_name);
  preview
}

/// Whether the preview read the message, or knows why it shows none (a setting, a reaction).
fn is_readable(preview: &PushPreview) -> bool {
  !matches!(
    preview.maybe_gap,
    Some(PreviewGap::NoSession | PreviewGap::NotDecrypted | PreviewGap::TimedOut)
  )
}

/// What kind of error it was, for a log line that is exported: never its text.
pub(crate) fn error_class(error: &TeamCraftError) -> &'static str {
  match error {
    TeamCraftError::Network(_) => "network",
    TeamCraftError::SignedOut => "signed_out",
    TeamCraftError::NotEnrolled => "not_enrolled",
    TeamCraftError::Storage(_) => "storage",
    TeamCraftError::Core(_) => "core",
    _ => "other",
  }
}

/// Starts the engine thread for `start` and waits until the store is open and readable: the client
/// (the MLS state, which grows with the groups) opens after that, ahead of the first job, so what
/// the store holds can be read at once. A process short of memory (the iOS notification extension)
/// has no reads to hurry and waits for the client too. Should the client then find the store
/// unreadable, `late_problem` is told and the engine ends. The engine thread and its read threads
/// keep a clone of `hold` until they let go of the store.
pub(crate) fn spawn(
  start: &EngineStart,
  late_problem: LateProblem,
  hold: StoreHold,
) -> Result<EngineThreads, OpenError> {
  let start = start.duplicate();
  let waits_for_client = start.is_memory_constrained;
  let recovery_start = start.duplicate();
  let (ready, opened) = std::sync::mpsc::channel();
  let (jobs, mut queue) = mpsc::unbounded_channel::<Job>();
  let (push_jobs, mut push_queue) = mpsc::unbounded_channel::<Job>();
  let own_jobs = jobs.downgrade();
  std::thread::Builder::new()
    .name("teamcraft-engine".into())
    .stack_size(THREAD_STACK_BYTES)
    .spawn(move || {
      // Declared first, so it is dropped last: after the engine, its store and the runtime.
      let store_hold = hold.enter();
      let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
          // The constructor waits for this; if it has gone, nobody needs the answer.
          let _ = ready.send(Err(OpenError::Failed(TeamCraftError::Core(error.to_string()))));
          return;
        },
      };
      // Borrowed, not moved: the tasks the local set still holds drop after the block, with it.
      let hold = &store_hold;
      LocalSet::new().block_on(&runtime, async move {
        // A panic while opening would otherwise only show as `EngineStopped`; Rust's panic output
        // goes nowhere on Android, so the error carries the message and location instead.
        let mut engine = match reporting_panics(|| Engine::open(start, own_jobs.clone(), hold)) {
          Ok(engine) => engine,
          Err(error) => {
            let _ = ready.send(Err(error));
            return;
          },
        };
        engine.maybe_jobs = Some(own_jobs);
        if waits_for_client {
          if let Err(error) = reporting_panics(|| engine.open_client()) {
            let _ = ready.send(Err(error));
            return;
          }
          drop(recovery_start);
          let _ = ready.send(Ok(engine.handles()));
        } else {
          let _ = ready.send(Ok(engine.handles()));
          // The jobs queued meanwhile wait for it (issue #2225: "Engine lane blocked: unknown").
          let opening = EngineWorkRun::start(OPEN_CLIENT_WORK);
          let opened = engine.finish_opening();
          opening.done();
          if let Err(problem) = opened {
            // The store closes first: a reset sets its files aside, and a connection closing after
            // that would delete the log of the new database, which has the old one's name.
            let listener = engine.listener.clone();
            let close_store = Box::new(move || {
              engine.reads.close();
              drop(engine);
            });
            late_problem(problem, recovery_start, close_store);
            listener.on_change();
            return;
          }
          drop(recovery_start);
        }
        // A push waits for the job that runs, never for the ones queued before it (issue #2441).
        loop {
          let job = tokio::select! {
            biased;
            Some(job) = push_queue.recv() => job,
            Some(job) = queue.recv() => job,
            else => break,
          };
          job(&mut engine).await;
        }
        engine.stop_runner().await;
      });
    })
    .map_err(|error| OpenError::Failed(TeamCraftError::Core(error.to_string())))?;
  let (reads, http, push_lane) = opened
    .recv()
    .map_err(|_| OpenError::Failed(TeamCraftError::EngineStopped))??;
  Ok(EngineThreads {
    jobs,
    push_jobs,
    push_lane,
    reads,
    http,
  })
}

/// A step of opening the engine, with a panic turned into an error that says where it happened.
fn reporting_panics<T>(open: impl FnOnce() -> Result<T, OpenError>) -> Result<T, OpenError> {
  let report = Arc::new(Mutex::new(String::new()));
  let previous_hook = Arc::new(std::panic::take_hook());
  let own_hook_previous = previous_hook.clone();
  let hook_report = report.clone();
  let opening_thread = std::thread::current().id();
  // The hook is global and the client opens while the read thread already answers: a panic of any
  // other thread goes where it always went.
  std::panic::set_hook(Box::new(move |info| {
    if std::thread::current().id() != opening_thread {
      own_hook_previous(info);
    } else if let Ok(mut report) = hook_report.lock() {
      *report = info.to_string();
    }
  }));
  let opened = std::panic::catch_unwind(AssertUnwindSafe(open));
  std::panic::set_hook(Box::new(move |info| previous_hook(info)));
  opened.unwrap_or_else(|_| {
    let message = report.lock().map(|report| report.clone()).unwrap_or_default();
    Err(OpenError::Failed(TeamCraftError::Core(format!(
      "opening the engine panicked: {message}"
    ))))
  })
}

/// Sets the unreadable database at `path` aside: it and its log are renamed beside themselves
/// (`….db.unreadable-<now_ms>`), never deleted, so a new one opens there (issue #414). The log goes
/// first: a new database must never find the old one's log, and a failure leaves the database
/// where it was.
pub(crate) fn set_store_aside(path: &Path, now_ms: i64) -> Result<(), TeamCraftError> {
  teamcraft_core::store::set_database_aside(path, now_ms)
    .map_err(|error| TeamCraftError::Storage(format!("could not set the local database aside: {error}")))
}

/// Deletes plaintext folders (decrypted downloads, staged uploads); a missing one is fine.
pub(crate) fn delete_plaintext_dirs<'a>(
  directories: impl IntoIterator<Item = &'a Path>,
) -> Result<(), TeamCraftError> {
  for directory in directories {
    match std::fs::remove_dir_all(directory) {
      Ok(()) => {},
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
      Err(error) => return Err(TeamCraftError::Storage(error.to_string())),
    }
  }
  Ok(())
}

impl EngineStart {
  pub(crate) fn new(
    config: AppConfig,
    tokens: Arc<dyn TokenProvider>,
    maybe_device_key: Option<Arc<dyn DeviceProofKey>>,
    listener: Arc<dyn EventListener>,
    signals: SyncSignals,
  ) -> Result<Self, TeamCraftError> {
    let key = SymmetricKey::from_slice(&config.database_key)
      .ok_or_else(|| TeamCraftError::InvalidInput("the database key must be 32 bytes".into()))?;
    if config.account.is_empty() || config.account.contains(['/', '\\']) || config.account.contains("..") {
      return Err(TeamCraftError::InvalidInput("account name".into()));
    }
    Ok(Self {
      server_url: config.server_url,
      maybe_push_gateway_url: config.push_gateway_url.filter(|url| !url.is_empty()),
      data_dir: PathBuf::from(config.data_dir),
      account: config.account,
      key,
      tokens,
      maybe_device_key,
      listener,
      signals,
      is_memory_constrained: config.is_memory_constrained,
    })
  }

  /// The account's database (`store_kind`).
  pub(crate) fn store_path(&self) -> PathBuf {
    store_kind::store_path(&self.data_dir, &self.account)
  }

  /// Every file of the account's database that is set aside when it can't be read.
  pub(crate) fn store_paths_to_set_aside(&self) -> Vec<PathBuf> {
    store_kind::store_paths_to_set_aside(&self.data_dir, &self.account)
  }

  /// Where the account's plaintext files lie: decrypted downloads and staged uploads, each per
  /// account, so another account signed in on this device never sees them.
  pub(crate) fn plaintext_dirs(&self) -> [PathBuf; 2] {
    [self.download_dir(), self.upload_staging_dir()]
  }

  fn download_dir(&self) -> PathBuf {
    self.data_dir.join(DOWNLOADS_DIR).join(&self.account)
  }

  fn upload_staging_dir(&self) -> PathBuf {
    self.data_dir.join(UPLOAD_STAGING_DIR).join(&self.account)
  }

  pub(crate) fn duplicate(&self) -> Self {
    Self {
      server_url: self.server_url.clone(),
      maybe_push_gateway_url: self.maybe_push_gateway_url.clone(),
      data_dir: self.data_dir.clone(),
      account: self.account.clone(),
      key: self.key.duplicate(),
      tokens: self.tokens.clone(),
      maybe_device_key: self.maybe_device_key.clone(),
      listener: self.listener.clone(),
      is_memory_constrained: self.is_memory_constrained,
      signals: self.signals.clone(),
    }
  }
}

impl Engine {
  /// Opens the store and the read thread on it. Records that don't decode, or a key bag its own key
  /// doesn't open, make the store unreadable here already.
  fn open(
    start: EngineStart,
    own_jobs: mpsc::WeakUnboundedSender<Job>,
    hold: &StoreHold,
  ) -> Result<Self, OpenError> {
    let _step = teamcraft_core::timing::step("engine_open_store");
    std::fs::create_dir_all(&start.data_dir)
      .map_err(|error| OpenError::Failed(TeamCraftError::Storage(error.to_string())))?;
    let [download_dir, upload_staging_dir] = start.plaintext_dirs();
    let shared_downloads = start.data_dir.join(DOWNLOADS_DIR);
    let path = start.store_path();
    let EngineStart {
      server_url,
      maybe_push_gateway_url,
      data_dir,
      account,
      key,
      tokens,
      maybe_device_key,
      listener,
      signals,
      is_memory_constrained,
    } = start;
    let key_source_key = key.duplicate();
    let key_source = store_kind::key_source(key);
    // The store from before SQLCipher moves first (store_kind), before anything reads.
    let prepared = store_kind::prepare_store(&data_dir, &account, &key_source, is_memory_constrained)
      .map_err(|error| open_error(error.into()))?;
    let cached_bytes = if is_memory_constrained {
      0
    } else {
      MESSAGE_CACHE_BYTES
    };
    let store = store_kind::open_writer(&path, &key_source, is_memory_constrained)
      .map_err(|error| open_error(error.into()))?;
    store_kind::after_open(prepared, &data_dir, &account);
    let store = Arc::new(store);
    let commits = store_kind::publish_commits(&store, !is_memory_constrained);
    // The apps keep drafts of conversations, which go with them (#1161).
    let engine_store = TrackedStore::with_message_cache(LaneStore::writer(Arc::clone(&store)), cached_bytes)
      .with_conversation_purges();
    // A store from before the read-position register (docs/unread-model.md §5 step 2) gets it
    // before any read lane reads a count, the snapshot or a preview: an empty register reads as
    // "never read". Not in a process short of memory, which writes nothing when it opens (#1198).
    if !is_memory_constrained && let Err(error) = teamcraft_core::read_position::fill_once(&engine_store) {
      // Nothing is lost: the client's open tries again, and the records stay.
      tracing::warn!(%error, "could not move the read positions to their own records");
    }
    let lanes = LaneOpener {
      engine: engine_store.clone(),
      writer: Arc::clone(&store),
      path,
      key: key_source_key,
      commits,
      is_memory_constrained,
    };
    let read_lanes = lanes.read_lanes();
    let push_store = lanes.open(READ_LANE_LIMITS, LaneWrites::Allowed);
    let store = engine_store;
    let maybe_account = records::load_account(&store).map_err(open_error)?;
    let reads = ReadQueue::start(
      read_lanes,
      listener.clone(),
      signals.catch_up_focus.clone(),
      own_jobs,
      hold,
    )
    .map_err(OpenError::Failed)?;
    let tokens =
      ForeignTokens::new(tokens, signals.id_tokens.clone(), maybe_device_key).map_err(OpenError::Failed)?;
    let http = ServerPool::new(
      HttpServerApi::new(server_url.clone(), tokens.clone()),
      &signals.network,
    );
    let side_http = Arc::new(ServerPool::new(
      HttpServerApi::new(server_url, tokens.clone()),
      &signals.network,
    ));
    let sync_running = SyncRunning::default();
    let push_lane = Arc::new(PushLane::new(
      push_store,
      tokens.clone(),
      side_http.clone(),
      sync_running.clone(),
      hold.clone(),
    ));
    let mut engine = Self {
      is_memory_constrained,
      maybe_push_gateway_url,
      download_dir,
      upload_staging_dir,
      tokens,
      http,
      side_http,
      listener,
      store,
      client: ClientSlot::Missing,
      maybe_backend: None,
      maybe_composer_fetches: None,
      reads,
      lanes,
      shared_downloads,
      maybe_device_id: None,
      push_turn: Rc::default(),
      push_lane,
      store_hold: hold.clone(),
      sync_running,
      loop_deaths: 0,
      maybe_loop_started: None,
      identity_fingerprint: String::new(),
      maybe_recovery: None,
      maybe_link_offer: None,
      maybe_link_announcement: None,
      new_link: NewLinkWait::default(),
      maybe_approval: None,
      maybe_receipt: None,
      calls: CallHub::with_running(signals.running_calls.clone()),
      signals,
      is_syncing_for_app: false,
      active_drains: 0,
      maybe_jobs: None,
      meeting_admitters_synced: Default::default(),
      meeting_watch: Default::default(),
    };
    if let Some(account) = maybe_account {
      engine.know_account(&account);
    }
    Ok(engine)
  }

  /// What opening leaves for after the app can read: the upkeep of the plaintext folders and the
  /// client. Only a store the client can't read stops the engine; any other failure leaves the slot
  /// empty on an enrolled device, which repairs itself on the next use (issue #1142).
  fn finish_opening(&mut self) -> Result<(), StoreProblem> {
    match reporting_panics(|| self.open_client()) {
      Ok(()) => Ok(()),
      Err(OpenError::Unreadable(problem)) => Err(problem),
      Err(OpenError::Failed(error)) => {
        tracing::warn!(%error, "the client did not open; trying again on its next use");
        Ok(())
      },
    }
  }

  /// Makes room before a download: the folder stays at its limit while the app runs. Files used
  /// lately (on screen, in a viewer: the apps bump their time) stay; the downloads whose files went
  /// show as remote at once.
  pub(crate) fn trim_downloads_before_fetch(&self) {
    let deleted = trim_downloads(&self.download_dir, MAX_DOWNLOADS_BYTES, RECENT_DOWNLOAD_USE);
    if deleted.is_empty() {
      return;
    }
    match teamcraft_core::client::files::forget_deleted_downloads(&self.store, &deleted) {
      Ok(_) => self.listener.on_change(),
      // The next start trims and the apps treat a missing file as remote; only slower.
      Err(error) => tracing::debug!(%error, "trimmed downloads could not be forgotten"),
    }
  }

  fn open_client(&mut self) -> Result<(), OpenError> {
    let _step = teamcraft_core::timing::step("open_client");
    remove_shared_downloads(&self.shared_downloads);
    // Plaintext copies of files that were never sent (taken out of the composer, app stopped).
    if let Err(error) = sweep_staged_copies(&self.store, &self.upload_staging_dir) {
      tracing::debug!(%error, "stray staged upload copies could not be listed");
    }
    trim_downloads(&self.download_dir, MAX_DOWNLOADS_BYTES, Duration::ZERO);
    let maybe_client = Client::open_on_demand(
      self.api(),
      self.store.clone(),
      Box::new(SystemClock),
      self.client_settings(),
    )
    .map_err(open_error)?;
    if let Some(client) = maybe_client {
      self.adopt(client);
    }
    Ok(())
  }

  pub(crate) async fn account_state(&mut self) -> Result<AccountState, TeamCraftError> {
    if let Some(backend) = &self.maybe_backend {
      let me = backend.me();
      return Ok(AccountState::Ready {
        user_id: me.id.to_string(),
        display_name: me.display_name,
        identity_fingerprint: self.identity_fingerprint.clone(),
      });
    }
    // A device link whose keys arrived before the app was stopped finishes enrolling now (#168).
    match PendingEnrollment::resume_link(
      self.api(),
      self.store.clone(),
      Box::new(SystemClock),
      self.client_settings(),
      Argon2Settings::default(),
    )
    .await
    {
      Ok(Some(client)) => {
        self.adopt(client);
        self.listener.on_change();
        return Box::pin(self.account_state()).await;
      },
      Ok(None) => {},
      Err(error) if error.is_transient() || error.is_sign_in_required() => return Err(error.into()),
      // Dropped if they can't work; the user links again.
      Err(error) => tracing::warn!(%error, "could not finish the enrollment of an interrupted device link"),
    }
    self.drop_abandoned_setup().await;
    let api = self.api();
    let me = api.me().await.map_err(teamcraft_core::CoreError::from)?;
    let has_existing_identity = api
      .identity_key(me.id)
      .await
      .map_err(teamcraft_core::CoreError::from)?
      .is_some();
    Ok(AccountState::NeedsEnrollment {
      has_existing_identity,
    })
  }

  /// Drops the device key pair of a setup the user gave up on and revokes its registration (issue
  /// #415). Not while a link is in progress here; enrolling is one job, so it never overlaps. A
  /// failure (offline) is retried when the app asks for the account state again.
  async fn drop_abandoned_setup(&self) {
    if self.maybe_link_offer.is_some() || self.new_link.is_linked() {
      return;
    }
    let settings = self.client_settings();
    if let Err(error) =
      PendingEnrollment::drop_abandoned(&self.api(), &self.store, &SystemClock, &settings).await
    {
      tracing::info!(%error, "could not revoke the device of a setup that was given up yet");
    }
  }

  /// The user signs out before this device is set up (issues #168, #415): the keys of a link and the
  /// device key pair go at once, and the server gets a few seconds to revoke the device that key
  /// pair registered (otherwise the next start of this account does). Nothing changes on a device
  /// that is set up.
  pub(crate) async fn forget_unfinished_setup(&mut self) -> Result<(), TeamCraftError> {
    // An empty slot alone doesn't say so: it may be a client that is to be reopened (issue #1142).
    if !matches!(self.client, ClientSlot::Missing) || self.maybe_backend.is_some() {
      return Ok(());
    }
    self.maybe_link_offer = None;
    self.maybe_link_announcement = None;
    self.new_link = NewLinkWait::default();
    PendingEnrollment::forget_unfinished(&self.api(), &self.store, &SystemClock, SIGN_OUT_REVOKE_PATIENCE)
      .await?;
    Ok(())
  }

  pub(crate) async fn enroll(
    &mut self,
    device_name: String,
    passphrase: String,
  ) -> Result<AccountState, TeamCraftError> {
    let options = enrollment_options(
      device_name,
      EnrollmentSecret::Passphrase(SecretBytes::new(passphrase.into_bytes())),
    );
    self.complete_enrollment(options).await
  }

  pub(crate) async fn enroll_with_recovery_key(
    &mut self,
    device_name: String,
    recovery_key: RecoveryKey,
  ) -> Result<AccountState, TeamCraftError> {
    let options = enrollment_options(device_name, EnrollmentSecret::RecoveryKey(recovery_key));
    self.complete_enrollment(options).await
  }

  pub(crate) async fn start_device_link(
    &mut self,
    device_name: String,
    platform: LinkPlatform,
  ) -> Result<String, TeamCraftError> {
    let offer = LinkOffer::generate();
    let code = offer.to_code();
    self.maybe_link_offer = Some(Rc::new(offer));
    self.maybe_link_announcement = Some(LinkAnnouncement {
      device_name,
      platform: platform.into(),
    });
    self.new_link = NewLinkWait::default();
    Ok(code)
  }

  /// New device: asks the user's other devices to approve this one. Hands the code's key to the
  /// server, so the app calls it only when the user chose the prompt over scanning (e2ee.md §5).
  pub(crate) async fn announce_device_link(&mut self) -> Result<(), TeamCraftError> {
    let offer = self
      .maybe_link_offer
      .as_ref()
      .ok_or(TeamCraftError::NoLinkInProgress)?;
    let announcement = self
      .maybe_link_announcement
      .as_ref()
      .ok_or(TeamCraftError::NoLinkInProgress)?;
    offer.announce(&self.api(), announcement).await?;
    Ok(())
  }

  /// New device: the web client's link page on `origin` with this device's code in the fragment,
  /// for the browser on the same device (issue #2783). The code is the one of
  /// [`Self::start_device_link`]; the browser joins its relay like a device that scanned it.
  pub(crate) fn device_link_page_url(&self, origin: &str) -> Result<String, TeamCraftError> {
    let offer = self
      .maybe_link_offer
      .as_ref()
      .ok_or(TeamCraftError::NoLinkInProgress)?;
    offer.page_url(origin).ok_or(TeamCraftError::NoLinkInProgress)
  }

  /// New device: waits in the relay for the other device; the receiver gets the short code both
  /// show. The wait runs beside the jobs, as long as no device answers: run as a job it held the
  /// engine, so the announcement that makes the other devices answer ([`Self::announce_device_link`])
  /// never went out (issue #999). A new link or a reset ends it, and with it the receiver.
  pub(crate) fn wait_for_link_peer(
    &mut self,
  ) -> Result<oneshot::Receiver<Result<String, TeamCraftError>>, TeamCraftError> {
    let offer = self
      .maybe_link_offer
      .clone()
      .ok_or(TeamCraftError::NoLinkInProgress)?;
    Ok(self.new_link.start(self.api(), offer))
  }

  /// New phone: joins the relay of the code a signed-in device shows for it (issue #998) instead of
  /// waiting in its own; the receiver gets the short code. A code of the wrong kind is refused at
  /// once and leaves the running wait alone; otherwise that wait ends.
  pub(crate) fn join_scanned_device_link(
    &mut self,
    code: &str,
  ) -> Result<oneshot::Receiver<Result<String, TeamCraftError>>, TeamCraftError> {
    if self.maybe_link_offer.is_none() {
      return Err(TeamCraftError::NoLinkInProgress);
    }
    if LinkOffer::parse(code)?.kind() != LinkCodeKind::ShownBySignedInDevice {
      return Err(CoreError::LinkCodeForSignedInDevice.into());
    }
    Ok(self.new_link.start_scanned(self.api(), code.to_owned()))
  }

  pub(crate) async fn finish_device_link(
    &mut self,
    device_name: String,
  ) -> Result<AccountState, TeamCraftError> {
    let link = self.new_link.take().ok_or(TeamCraftError::NoLinkInProgress)?;
    self.maybe_link_offer = None;
    self.maybe_link_announcement = None;
    let secrets = link.receive_secrets(&self.store, &device_name).await?;
    let options = enrollment_options(device_name, EnrollmentSecret::Linked(secrets));
    self.complete_enrollment(options).await
  }

  /// Existing device: joins the new device's relay with its scanned or typed `code`. The user then
  /// types the code the new device shows into [`Self::confirm_device_link`].
  pub(crate) async fn approve_device_link(&mut self, code: String) -> Result<(), TeamCraftError> {
    self
      .begin_approval(|client| Box::pin(async move { client.start_link_approval(&code).await }))
      .await
  }

  /// Existing device: takes up a request from a prompt; same next step as a scanned code.
  pub(crate) async fn review_link_request(&mut self, id: String) -> Result<(), TeamCraftError> {
    self
      .begin_approval(|client| Box::pin(async move { client.review_link_request(&id).await }))
      .await
  }

  pub(crate) async fn reject_link_request(&mut self, id: String) -> Result<(), TeamCraftError> {
    self
      .with_client(|client| Box::pin(async move { client.reject_link_request(&id).await }))
      .await
  }

  async fn begin_approval<F>(&mut self, start: F) -> Result<(), TeamCraftError>
  where
    F: for<'a> FnOnce(
      &'a mut CoreClient,
    )
      -> LocalFuture<'a, Result<LinkApproval<HttpRendezvous>, teamcraft_core::CoreError>>,
  {
    let was_running = matches!(self.client, ClientSlot::Running { .. });
    let mut client = self.take_client().await?;
    let result = start(&mut client).await;
    self.client = ClientSlot::Idle(client);
    let approval = match result {
      Ok(approval) => approval,
      Err(error) => {
        if was_running {
          self.start().await?;
        }
        return Err(error.into());
      },
    };
    self.maybe_approval = Some(PendingApproval {
      approval,
      was_running,
      misses: 0,
    });
    Ok(())
  }

  /// Existing device: the user typed the code the new device shows. Only a match sends the keys
  /// (docs/security-review.md C3: a script or a stray tap can't approve a device the user did not
  /// see); a few wrong codes end the attempt. Syncing resumes once the keys are sent; the new
  /// device's receipt is awaited beside the engine's jobs (issue #415), and the returned receiver
  /// gets its outcome. One receipt is awaited at a time: a wait still running for an earlier link
  /// ends as cancelled.
  pub(crate) async fn confirm_device_link(
    &mut self,
    typed_code: String,
  ) -> Result<oneshot::Receiver<Result<(), TeamCraftError>>, TeamCraftError> {
    let digits = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>();
    let pending = self
      .maybe_approval
      .as_mut()
      .ok_or(TeamCraftError::NoLinkInProgress)?;
    if digits(&typed_code) != digits(&pending.approval.short_code()) {
      pending.misses += 1;
      let was_running = pending.was_running;
      if pending.misses >= MAX_APPROVAL_MISSES {
        self.maybe_approval = None;
        if was_running {
          self.start().await?;
        }
        return Err(TeamCraftError::LinkAttemptEnded);
      }
      return Err(TeamCraftError::LinkCodeRejected);
    }
    let pending = self
      .maybe_approval
      .take()
      .ok_or(TeamCraftError::NoLinkInProgress)?;
    let mut client = self.take_client().await?;
    let sent = client.send_link_transfer(pending.approval).await;
    self.client = ClientSlot::Idle(client);
    if pending.was_running {
      self.start().await?;
    }
    let (waiting, cancel) = sent?.detach();
    self.maybe_receipt = Some(cancel);
    let (outcome, receiver) = oneshot::channel();
    spawn_named(
      "link_receipt",
      Box::pin(async move {
        // The app may have stopped waiting (a cancelled coroutine); nobody is left to tell then.
        let _ = outcome.send(waiting.await.map_err(TeamCraftError::from));
      }),
    );
    Ok(receiver)
  }

  /// Drops an approval the user abandoned (the codes were never confirmed) and resumes syncing; a
  /// receipt still awaited ends as cancelled.
  pub(crate) async fn cancel_device_link_approval(&mut self) -> Result<(), TeamCraftError> {
    self.maybe_receipt = None;
    let Some(pending) = self.maybe_approval.take() else {
      return Ok(());
    };
    if pending.was_running {
      self.start().await?;
    }
    Ok(())
  }

  pub(crate) async fn start(&mut self) -> Result<(), TeamCraftError> {
    self.collect_dead_loop().await;
    self.repair_client()?;
    let client = match std::mem::replace(&mut self.client, ClientSlot::Missing) {
      ClientSlot::Idle(client) => client,
      // Already running: keep it (the app starts on sign-in and again on every foreground).
      running @ ClientSlot::Running { .. } => {
        self.client = running;
        return Ok(());
      },
      ClientSlot::Missing => return Err(TeamCraftError::NotEnrolled),
    };
    let mut client = client;
    client.share_catch_up_focus(self.signals.catch_up_focus.clone());
    client.set_event_timer(Box::new(|_kind, started_ms, done_ms| {
      perf_jobs::gateway_event_applied(started_ms as f64, done_ms as f64);
    }));
    let listener = self.listener.clone();
    let (mut runner, handle) = SyncRunner::new(
      *client,
      RunnerSettings::default(),
      Box::new(move || listener.on_change()),
    );
    runner.watch_network(&self.signals.network);
    let command_failures = self.signals.command_failures.clone();
    let failed_listener = self.listener.clone();
    runner.report_command_failures(Box::new(move |failure| {
      if command_failures.report(failure) {
        failed_listener.on_change();
      }
    }));
    runner.share_connection_status(self.signals.connection.clone());
    let notice = LoopDeathNotice(self.maybe_jobs.clone());
    let running = self.sync_running.mark();
    // Boxed: the future that owns it is moved by value into its timing below, and a client is too
    // big to pass around on a debug build's stack.
    let runner = Box::new(runner);
    // Its steps run on this thread between the jobs: a job that waits for one names it.
    let task = spawn_named(
      SYNC_LOOP_WORK,
      Box::pin(async move {
        let _notice = notice;
        let _running = running;
        runner.run().await
      }),
    );
    self.client = ClientSlot::Running { handle, task };
    self.maybe_loop_started = Some(tokio::time::Instant::now());
    Ok(())
  }

  /// The device became active or idle (issue #472): the sync loop tells the server now and on every
  /// new connection; a client that isn't syncing keeps it for its next connection.
  pub(crate) fn report_activity(&mut self, activity: DeviceActivity) {
    match &mut self.client {
      ClientSlot::Running { handle, .. } => {
        // Refused only by a loop that ended abnormally; the app reports again on its next
        // foreground or touch.
        handle.send(RunnerCommand::SetActivity(activity));
      },
      ClientSlot::Idle(client) => client.set_device_activity(activity),
      // Not enrolled yet: the first connection identifies as active.
      ClientSlot::Missing => {},
    }
  }

  /// Brings the local search index up to date now (issue #2608): the app went to the background or
  /// a search started. The upkeep otherwise runs a step at most every
  /// [`SearchIndexSettings::pace`](teamcraft_core::search_index::SearchIndexSettings::pace). Only
  /// wakes the index's thread; never waits for its step.
  pub(crate) fn index_search_now(&mut self) {
    match &mut self.client {
      // Refused only by a loop that ended abnormally; the next paced step catches up.
      ClientSlot::Running { handle, .. } => {
        handle.send(RunnerCommand::IndexSearch);
      },
      ClientSlot::Idle(client) => {
        let budget = client.search_index_settings().step_messages;
        if let Err(error) = client.index_search_step(budget) {
          tracing::warn!(%error, "the local search index was not brought up to date");
        }
      },
      ClientSlot::Missing => {},
    }
  }

  /// The app starts syncing (foreground); a loop a background drain started goes on as the app's.
  pub(crate) async fn start_syncing(&mut self) -> Result<(), TeamCraftError> {
    self.is_syncing_for_app = true;
    self.start().await
  }

  /// The app stops syncing (background). While a drain waits the loop goes on for it, and the last
  /// drain to end stops it.
  pub(crate) async fn stop_syncing(&mut self) -> Result<(), TeamCraftError> {
    self.is_syncing_for_app = false;
    if self.active_drains > 0 {
      return Ok(());
    }
    self.stop().await
  }

  /// Runs the sync loop until `goal` is reached or `max_wait` has passed, then answers with what is
  /// still pending. A loop the app syncs with keeps running; otherwise the loop stops at the end. The
  /// end runs on the engine thread whatever the caller does, so an OS that cancels the caller's
  /// background work leaves no loop running.
  pub(crate) async fn begin_drain(
    &mut self,
    max_wait: Duration,
    goal: DrainGoal,
  ) -> Result<oneshot::Receiver<Result<PendingWork, TeamCraftError>>, TeamCraftError> {
    self.start().await?;
    self.active_drains += 1;
    let (drained, is_drained) = futures_channel::oneshot::channel();
    if let ClientSlot::Running { handle, .. } = &self.client {
      let command = match goal {
        DrainGoal::PendingWork => RunnerCommand::Drain(drained),
        DrainGoal::CaughtUp => RunnerCommand::CatchUp(drained),
      };
      // Refused only by a loop that ended abnormally: the wait ends at once then.
      handle.send(command);
    }
    let maybe_jobs = self.maybe_jobs.clone();
    let (answer, answered) = oneshot::channel();
    spawn_named(
      "drain_wait",
      Box::pin(async move {
        // Drained, out of time, or the loop stopped (the app went on or off meanwhile).
        let _ = tokio::time::timeout(max_wait, is_drained).await;
        let end = posted_job("end_drain", move |engine| {
          Box::pin(async move {
            // The caller may have been cancelled; the loop is stopped all the same.
            let _ = answer.send(engine.end_drain().await);
          })
        });
        // No queue: the app dropped its handle and the engine thread is ending; it stops the loop.
        if let Some(jobs) = maybe_jobs.and_then(|jobs| jobs.upgrade()) {
          let _ = jobs.send(end);
        }
      }),
    );
    Ok(answered)
  }

  fn pending_work(&self) -> Result<PendingWork, TeamCraftError> {
    PendingWork::read(&self.store).map_err(TeamCraftError::from)
  }

  async fn end_drain(&mut self) -> Result<PendingWork, TeamCraftError> {
    self.active_drains = self.active_drains.saturating_sub(1);
    if self.active_drains == 0 && !self.is_syncing_for_app {
      self.stop().await?;
    }
    self.pending_work()
  }

  pub(crate) async fn stop(&mut self) -> Result<(), TeamCraftError> {
    self.stop_runner().await;
    // The app goes to the background: clear what the debounce kept in the write-ahead log (#417),
    // if anything secret was freed since the last purge. A wake that only received messages freed
    // nothing, and every push ends here: it skips the truncation's syncs and write-back (#2609).
    match self.store.purge_freed_if_pending() {
      Ok(true) => {},
      Ok(false) => return Ok(()),
      Err(error) => tracing::warn!(%error, "could not clear the local database log"),
    }
    // The purge runs on a thread of its own (#1684): give it the moment before the OS may suspend
    // the app. One that a read holds up finishes after the resume, or when the store opens again.
    if !self.store.wait_for_purge(PURGE_BEFORE_SUSPEND) {
      tracing::debug!("the local database log is purged after the app resumes");
    }
    Ok(())
  }

  /// Registers the token beside the sync loop; the receiver gets the outcome.
  pub(crate) fn register_push(
    &self,
    service: PushService,
    token: String,
  ) -> Result<oneshot::Receiver<Result<(), TeamCraftError>>, TeamCraftError> {
    self.beside_the_loop(move |registrar| {
      Box::pin(async move { registrar.register_keeping_key(service.into(), &token).await })
    })
  }

  /// Seals the registered device token again when that is due, beside the sync loop; the receiver
  /// gets whether it was renewed.
  pub(crate) fn refresh_push(
    &self,
  ) -> Result<oneshot::Receiver<Result<bool, TeamCraftError>>, TeamCraftError> {
    self.beside_the_loop(|registrar| Box::pin(async move { registrar.refresh().await }))
  }

  pub(crate) fn unregister_push(
    &self,
  ) -> Result<oneshot::Receiver<Result<(), TeamCraftError>>, TeamCraftError> {
    self.beside_the_loop(|registrar| Box::pin(async move { registrar.unregister().await }))
  }

  /// Runs push registration work on the engine thread beside the sync loop and the jobs: it needs
  /// nothing of the sync state, and stopping the loop for it cut the gateway connection on every
  /// start and return to the foreground (issue #1142). A slow push gateway holds up nothing else.
  fn beside_the_loop<T, F>(
    &self,
    work: F,
  ) -> Result<oneshot::Receiver<Result<T, TeamCraftError>>, TeamCraftError>
  where
    T: 'static,
    F: for<'a> FnOnce(PushRegistrar<'a, Api, Store>) -> LocalFuture<'a, Result<T, CoreError>> + 'static,
  {
    let device_id = self.maybe_device_id.ok_or(TeamCraftError::NotEnrolled)?;
    let (api, store, settings) = (self.api(), self.store.clone(), self.client_settings());
    let turn = self.push_turn.clone();
    let (answer, answered) = oneshot::channel();
    spawn_named(
      "push_registration",
      Box::pin(async move {
        let _turn = turn.lock().await;
        let registrar = PushRegistrar::new(&api, &store, &SystemClock, &settings, device_id);
        // The app may have stopped waiting (a cancelled coroutine); nobody is left to tell then.
        let _ = answer.send(work(registrar).await.map_err(TeamCraftError::from));
      }),
    );
    Ok(answered)
  }

  /// What joining the conversation's call needs from the client; pauses syncing meanwhile.
  pub(crate) async fn prepare_call(
    &mut self,
    conversation_id: &str,
  ) -> Result<CallPreparation, TeamCraftError> {
    let conversation: ConversationId = parse_id(conversation_id)?;
    self
      .on_client(move |client| Box::pin(prepare_call(client, conversation)))
      .await?
  }

  /// Runs `job` on the client without stopping the sync loop: inside the running loop, between two
  /// of its steps ([`RunnerCommand::WithClient`]), or on the idle client. Stopping the loop for a
  /// call's steps closed the gateway connection, and the loop started again reconnected, caught up
  /// and ran its whole upkeep, which held up the call's next step: a call took 13 s to start.
  async fn on_client<R: Send + 'static>(
    &mut self,
    job: impl for<'a> FnOnce(&'a mut CoreClient) -> LocalFuture<'a, R> + Send + 'static,
  ) -> Result<R, TeamCraftError> {
    // Shared with the loop's job, so a loop that ends before it ran it leaves it for here.
    let job = Arc::new(Mutex::new(Some(job)));
    if let ClientSlot::Running { handle, .. } = &self.client {
      let (reply, answer) = oneshot::channel();
      let in_loop = Arc::clone(&job);
      let is_sent = handle.send(RunnerCommand::WithClient(ClientJob::new(
        move |client: &mut dyn Any| {
          Box::pin(async move {
            let maybe_job = in_loop.lock().unwrap_or_else(PoisonError::into_inner).take();
            match (maybe_job, client.downcast_mut::<CoreClient>()) {
              (Some(job), Some(client)) => {
                // The caller may have given up waiting; nothing to tell it then.
                let _ = reply.send(job(client).await);
              },
              // Invariant: the engine's loop runs a `CoreClient`; a job taken already ran.
              _ => tracing::error!("a client job found no client of the engine's type"),
            }
          })
        },
      )));
      if is_sent && let Ok(result) = answer.await {
        return Ok(result);
      }
    }
    let Some(job) = job.lock().unwrap_or_else(PoisonError::into_inner).take() else {
      return Err(TeamCraftError::EngineStopped);
    };
    let was_running = matches!(self.client, ClientSlot::Running { .. });
    let mut client = self.take_client().await?;
    let result = job(&mut client).await;
    self.client = ClientSlot::Idle(client);
    if was_running {
      self.start().await?;
    }
    Ok(result)
  }

  /// "Add people" in the DM call of `conversation_id`: a meeting room with everybody in the call
  /// and `added`, into which the call moves (docs/meetings.md). The same `request_key` again gets
  /// the same room. Returns the room's chat.
  pub(crate) async fn add_people_to_call(
    &mut self,
    conversation_id: &str,
    in_call: &[String],
    added: &[String],
    maybe_title: Option<String>,
    request_key: &str,
  ) -> Result<String, TeamCraftError> {
    let from: ConversationId = parse_id(conversation_id)?;
    let in_call = parse_ids(in_call)?;
    let added = parse_ids(added)?;
    let key = teamcraft_proto::IdempotencyKey::from_hex(request_key)
      .map_err(|_| TeamCraftError::InvalidInput("not a request key".to_owned()))?;
    let was_running = matches!(self.client, ClientSlot::Running { .. });
    let mut client = self.take_client().await?;
    let result = client
      .add_people_to_call(from, &in_call, &added, maybe_title, key)
      .await;
    self.client = ClientSlot::Idle(client);
    if was_running {
      self.start().await?;
    }
    self.listener.on_change();
    Ok(result?.to_string())
  }

  /// Checks an announced move of the call before this device follows it.
  pub(crate) async fn accept_call_move(&mut self, from: &str, to: &str) -> Result<(), TeamCraftError> {
    let from: ConversationId = parse_id(from)?;
    let to: ConversationId = parse_id(to)?;
    self
      .with_client(move |client| Box::pin(async move { client.accept_call_move(from, to).await }))
      .await
  }

  /// The running call's verified devices afresh, after catching up the conversation's group (a
  /// device added during the call joins it, e2ee.md §8.2).
  pub(crate) async fn call_devices(
    &mut self,
    conversation: ConversationId,
  ) -> Result<teamcraft_core::RefreshedCallDevices, TeamCraftError> {
    Ok(
      self
        .on_client(move |client| Box::pin(async move { client.refresh_call_trust(conversation).await }))
        .await??,
    )
  }

  /// A fresh join token for the conversation's call, to rejoin after a lost connection.
  pub(crate) async fn call_join_token(
    &mut self,
    conversation: ConversationId,
  ) -> Result<CallJoinTokenResponse, TeamCraftError> {
    // A plain request: no reason to stop the sync loop, least of all during a call.
    let device_id = self.maybe_device_id.ok_or(TeamCraftError::NotEnrolled)?;
    let request = CreateCallJoinTokenRequest { device_id };
    let token = self.api().create_call_join_token(conversation, &request).await;
    Ok(token.map_err(CoreError::from)?)
  }

  /// A ticket for measuring this device's link to the SFU before a call (#1969). A plain
  /// request, like a join token's.
  pub(crate) async fn call_probe_ticket(
    &mut self,
    maybe_meeting: Option<teamcraft_proto::MeetingId>,
  ) -> Result<teamcraft_proto::CallProbeTicketResponse, TeamCraftError> {
    let device_id = self.maybe_device_id.ok_or(TeamCraftError::NotEnrolled)?;
    let request = teamcraft_proto::CreateCallProbeTicketRequest {
      device_id,
      maybe_meeting_id: maybe_meeting,
    };
    let ticket = self.api().create_call_probe_ticket(&request).await;
    Ok(ticket.map_err(CoreError::from)?)
  }

  pub(crate) fn calls(&self) -> &CallHub {
    &self.calls
  }

  /// What to do for a push, all of it on this thread: the notification extension's way (iOS), which
  /// runs in a process of its own where nothing else holds the engine. The app's pushes are opened
  /// beside the engine instead ([`PushLane::notification`], issue #2441).
  pub(crate) async fn notification_for_push(
    &mut self,
    payload: Vec<u8>,
    utc_offset_minutes: i16,
    opening: PushOpening,
    reader: PushReader,
  ) -> Result<PushNotification, TeamCraftError> {
    let _step = teamcraft_core::timing::step("push_notification");
    let opened_at = std::time::Instant::now();
    let mut times = PushTimes::default();
    let preview = if opening == PushOpening::StoreOnly {
      push_preview::<Api>(&self.store, None, &payload).await?
    } else {
      self
        .push_preview_within_budget(&payload, reader, &mut times)
        .await?
    };
    let is_client_idle = matches!(self.client, ClientSlot::Idle(_));
    if opening != PushOpening::StoreOnly {
      log_push_opened(
        opening,
        &preview,
        opened_at,
        &times,
        PushEngineWait::OnEngine,
        is_client_idle,
      );
    }
    if opening.refreshes_read_position(reader, is_client_idle) {
      self.refresh_read_position(preview.wake_up.conversation_id).await;
    }
    let is_ring_answered = is_ring_answered(&self.api(), &preview.wake_up, opening, reader).await;
    let now_ms = SystemClock.now_ms();
    let is_duplicate = record_push(&self.store, &preview, opening, now_ms)?;
    notification_of(
      &self.store,
      preview,
      is_duplicate,
      is_ring_answered,
      utc_offset_minutes,
      now_ms,
    )
  }

  /// The part of an app's push that only this thread can do (issue #2441): catching the
  /// conversation up with the app's own client, and a late look's read position. Each needs the
  /// client idle (no sync loop) and is bounded: the catch-up by `deadline`, the read position by
  /// [`PUSH_FETCH_BUDGET`].
  pub(crate) async fn push_on_engine(
    &mut self,
    payload: &[u8],
    preview: PushPreview,
    part: PushEnginePart,
    deadline: tokio::time::Instant,
  ) -> Result<PushEngineAnswer, TeamCraftError> {
    let _step = teamcraft_core::timing::step("push_on_engine");
    let mut times = PushTimes::default();
    let preview = if part.catches_up {
      self
        .catch_up_preview(payload, preview, PushReader::App, deadline, &mut times)
        .await?
    } else {
      preview
    };
    if part.refreshes_read_position && matches!(self.client, ClientSlot::Idle(_)) {
      self.refresh_read_position(preview.wake_up.conversation_id).await;
    }
    Ok(PushEngineAnswer {
      preview,
      catch_up: times.catch_up,
    })
  }

  /// A later look asks the server how far this user has read: the sync doesn't run in the
  /// background, and a `dismiss` may come after this. Best effort; the store's position else.
  async fn refresh_read_position(&mut self, conversation: ConversationId) {
    let ClientSlot::Idle(client) = &mut self.client else {
      return;
    };
    let refreshed =
      tokio::time::timeout(PUSH_FETCH_BUDGET, client.push_refresh_conversation(conversation)).await;
    if !matches!(refreshed, Ok(Ok(()))) {
      tracing::debug!("read position not refreshed for a push");
    }
  }

  /// The preview of a wake-up within [`PUSH_PREVIEW_BUDGET`], so the push service's time for the
  /// app (FCM: about 10 s) is never spent on a slow network: a fetch that takes longer, or a catch-up
  /// that doesn't finish, leaves a notification that names the sender instead of none.
  async fn push_preview_within_budget(
    &mut self,
    payload: &[u8],
    reader: PushReader,
    times: &mut PushTimes,
  ) -> Result<PushPreview, TeamCraftError> {
    let started = tokio::time::Instant::now();
    let deadline = started + PUSH_PREVIEW_BUDGET;
    let is_sync_running = matches!(self.client, ClientSlot::Running { .. });
    let (mut preview, access) = store_or_server_preview(
      &self.store,
      &self.http,
      &self.tokens,
      payload,
      started,
      is_sync_running,
      times,
    )
    .await?;
    // Not without a token: every request would ask the app for one again and fail, which is no
    // sign-out.
    if !access.is_missing() {
      preview = self
        .catch_up_preview(payload, preview, reader, deadline, times)
        .await?;
    }
    if reader.probes(preview.needs_catch_up()) && !access.is_missing() {
      let probe_started = tokio::time::Instant::now();
      preview = self
        .probe_for_push(payload, started + PUSH_PROBE_BUDGET, preview)
        .await;
      times.probe = probe_started.elapsed();
    }
    Ok(preview)
  }

  /// `preview` after the app's own client caught the conversation up, where that may help: a
  /// conversation this device was just added to, or keys that changed while the app was closed.
  /// Not while the sync loop runs: it brings the message itself, and taking the client would cut
  /// its connection. Never in a notification extension ([`PushReader::Extension`]).
  async fn catch_up_preview(
    &mut self,
    payload: &[u8],
    preview: PushPreview,
    reader: PushReader,
    deadline: tokio::time::Instant,
    times: &mut PushTimes,
  ) -> Result<PushPreview, TeamCraftError> {
    let is_client_idle = matches!(self.client, ClientSlot::Idle(_));
    if !reader.catches_up(preview.needs_catch_up(), is_client_idle) {
      return Ok(preview);
    }
    let ClientSlot::Idle(client) = &mut self.client else {
      return Ok(preview);
    };
    let conversation = preview.wake_up.conversation_id;
    let catch_up_started = tokio::time::Instant::now();
    let caught = catch_up_for_push(client, conversation, deadline).await;
    times.catch_up = catch_up_started.elapsed();
    if let Err(error) = caught {
      // The class only: an error's text can carry what a server said.
      let cause = error_class(&error);
      tracing::info!(target: LIFECYCLE, cause, conversation_id = %conversation, "push catch-up stopped");
    }
    let caught_up = push_preview::<Api>(&self.store, None, payload).await?;
    // The store-only preview names `NoSession` while the message is still missing: then the
    // first try's reason stays (a failed decryption, a timeout), with any names the catch-up
    // learned.
    if caught_up.maybe_gap != Some(PreviewGap::NoSession) {
      Ok(caught_up)
    } else {
      Ok(with_names_of(preview, caught_up))
    }
  }
  /// The preview of a wake-up the extension couldn't read, after catching its conversation up on a
  /// probe (issue #839): an overlay over the store that is dropped afterwards, and the server
  /// through a read-only API. Nothing is saved and nothing is sent; the app processes the same
  /// welcomes and commits later. Within `deadline`, cut short anywhere (all of it is thrown away),
  /// after which the overlay still shows what was learned. `preview` stays, with any names learned,
  /// when the probe didn't make the message readable.
  async fn probe_for_push(
    &mut self,
    payload: &[u8],
    deadline: tokio::time::Instant,
    preview: PushPreview,
  ) -> PushPreview {
    let _step = teamcraft_core::timing::step("push_probe");
    // One copy of the MLS state in memory at a time: the extension's own client goes before the
    // probe's opens (it has nothing to do in the extension; the next use opens it again).
    if matches!(self.client, ClientSlot::Idle(_)) {
      self.client = ClientSlot::Missing;
    }
    let started = tokio::time::Instant::now();
    let overlay = OverlayStore::new(&self.store, PROBE_OVERLAY_BYTES);
    let probe = probe_push(
      self.api(),
      &overlay,
      Box::new(SystemClock),
      self.client_settings(),
      payload,
    );
    let probed = match tokio::time::timeout_at(deadline, probe).await {
      Ok(Ok(Some((probed, report)))) => {
        tracing::info!(
          target: LIFECYCLE,
          refused_calls = report.refused_calls,
          overlay_kib = report.overlay_bytes / 1024,
          read_messages = report.read_messages,
          ran_ms = started.elapsed().as_millis(),
          "push probed"
        );
        probed
      },
      Ok(Ok(None)) => return preview,
      Ok(Err(error)) => {
        // The class only: an error's text can carry what a server said.
        let cause = error_class(&TeamCraftError::from(error));
        tracing::info!(target: LIFECYCLE, cause, "push probe failed");
        return preview;
      },
      Err(_elapsed) => {
        tracing::info!(target: LIFECYCLE, overlay_kib = overlay.overlay_bytes() / 1024, "push probe timed out");
        match push_preview::<Api>(&overlay, None, payload).await {
          Ok(probed) => probed,
          Err(_) => return preview,
        }
      },
    };
    if is_readable(&probed) {
      probed
    } else {
      with_names_of(preview, probed)
    }
  }

  pub(crate) async fn send_test_push(&self) -> Result<TestPushResult, TeamCraftError> {
    let api = self.api();
    Ok(push_guard::send_test_push(&self.store, &api).await?.into())
  }

  /// Starts the search segment prefetch if the saved mode allows it on this network; nothing is
  /// fetched otherwise.
  pub(crate) fn begin_prefetch_segments(
    &mut self,
    is_network_metered: bool,
    max_total_bytes: u64,
  ) -> Result<SegmentPrefetchRun, TeamCraftError> {
    if !load_segment_prefetch(&self.store)?.allows(is_network_metered) {
      return Ok(SegmentPrefetchRun::done(SegmentPrefetchResult {
        fetched: 0,
        skipped: 0,
        stored_bytes: 0,
      }));
    }
    self.begin_prefetch_search_segments(max_total_bytes)
  }

  /// Starts downloading the missing search segments, newest first, within `max_total_bytes`, as a
  /// task beside the jobs (issue #1634): the sync loop keeps running and the jobs don't wait. Its
  /// look through the store reads on a connection of its own, off this thread; a download holds no
  /// lock, and each segment is one short write. Dropping the run stops it.
  pub(crate) fn begin_prefetch_search_segments(
    &mut self,
    max_total_bytes: u64,
  ) -> Result<SegmentPrefetchRun, TeamCraftError> {
    if self.maybe_backend.is_none() {
      return Err(TeamCraftError::NotEnrolled);
    }
    // It stores each segment it fetched.
    let store = self.lanes.open(SEGMENT_PLAN_LIMITS, LaneWrites::Allowed);
    let api = self.api();
    let (reply, answer) = oneshot::channel();
    let task = spawn_named(
      "segment_prefetch",
      Box::pin(async move {
        let result = prefetch_segments_beside(api, store, max_total_bytes).await;
        // The caller may have stopped waiting; the task ends anyway.
        let _ = reply.send(result);
      }),
    );
    Ok(SegmentPrefetchRun {
      answer,
      _stop: AbortOnDrop(Some(task.abort_handle())),
    })
  }

  pub(crate) async fn complete_enrollment(
    &mut self,
    options: EnrollmentOptions,
  ) -> Result<AccountState, TeamCraftError> {
    let client = PendingEnrollment::new()
      .complete(
        self.api(),
        self.store.clone(),
        Box::new(SystemClock),
        self.client_settings(),
        options,
      )
      .await?;
    self.adopt(client);
    self.listener.on_change();
    self.account_state().await
  }

  fn adopt(&mut self, mut client: CoreClient) {
    self.attach_call_sink(&mut client);
    self.index_search_beside(&mut client);
    self.reads.follow_link_requests(client.link_request_list());
    self.set_account(
      client.user_id(),
      client.device_id(),
      client.identity_fingerprint(),
    );
    self.reads.follow_client(
      client.typing_state(),
      client.canvas_presence_state(),
      client.transfers(),
    );
    self.client = ClientSlot::Idle(Box::new(client));
  }

  /// The local search index's steps run on a thread of their own, over a read connection that
  /// writes through the writer (issue #2534): a step took a second on a phone, and the sync loop and
  /// every job of this thread waited for it. The client keeps the thread, which ends with it. Not
  /// in a memory-limited process, which has no connection to spare and indexes nothing there.
  fn index_search_beside(&self, client: &mut CoreClient) {
    if self.is_memory_constrained {
      return;
    }
    let store = self.lanes.open(READ_LANE_LIMITS, LaneWrites::Allowed);
    let settings = client.search_index_settings().clone();
    match SearchIndexThread::start(store, settings, self.store_hold.clone()) {
      Ok(thread) => client.run_search_index_on(thread),
      // Indexed on this thread then, as before.
      Err(error) => tracing::warn!(%error, "could not start the search index thread"),
    }
  }

  /// The account the store holds, before its client is open: the app can read already.
  fn know_account(&mut self, account: &records::Account) {
    let fingerprint = account.identity_public_key().fingerprint().to_string();
    self.set_account(account.user_id, account.device_id, fingerprint);
  }

  fn set_account(&mut self, user: UserId, device: DeviceId, fingerprint: String) {
    self.identity_fingerprint = fingerprint.clone();
    self.maybe_device_id = Some(device);
    self.maybe_backend = Some(
      CoreChatBackend::new(self.store.clone(), user, Box::new(SystemClock))
        .with_entry_need(EntryNeed::Unread),
    );
    self.maybe_composer_fetches = Some(ComposerFetches::new(
      self.store.clone(),
      self.client_settings().link_previews,
    ));
    self.reads.know_account(user, fingerprint);
  }

  /// Gateway call events (rings) of `client` go to the app's call listener.
  fn attach_call_sink(&self, client: &mut CoreClient) {
    let calls = self.calls.clone();
    let listener = self.listener.clone();
    client.set_call_event_sink(Box::new(move |event| {
      // A call started or ended where nothing was stored: the lists read the running calls again.
      if calls.on_gateway_event(event) {
        listener.on_change();
      }
    }));
  }

  /// Stops the sync loop if it runs and hands out the client; put it back into `self.client`.
  async fn take_client(&mut self) -> Result<Box<CoreClient>, TeamCraftError> {
    self.stop_runner().await;
    self.repair_client()?;
    match std::mem::replace(&mut self.client, ClientSlot::Missing) {
      ClientSlot::Idle(client) => Ok(client),
      _ => Err(TeamCraftError::NotEnrolled),
    }
  }

  /// Stops the sync loop if it runs; an idle client stays where it is.
  async fn stop_runner(&mut self) {
    match std::mem::replace(&mut self.client, ClientSlot::Missing) {
      ClientSlot::Running { handle, task } => {
        handle.send(RunnerCommand::Stop);
        match task.await {
          Ok(client) => self.client = ClientSlot::Idle(Box::new(client)),
          // Only a panic in the sync loop gets here (the panic log names it, logging.rs); reopen
          // the client from the store.
          Err(error) => {
            tracing::error!(%error, "sync loop ended abnormally");
            // Said by `reopen_client`; the next start tries again.
            let _ = self.reopen_client();
          },
        }
      },
      other => self.client = other,
    }
  }

  /// An enrolled device whose slot is empty gets its client back from the store.
  fn repair_client(&mut self) -> Result<(), TeamCraftError> {
    if !matches!(self.client, ClientSlot::Missing) || self.maybe_backend.is_none() {
      return Ok(());
    }
    tracing::warn!("no client on an enrolled device; reopening it from the store");
    self.reopen_client()
  }

  fn reopen_client(&mut self) -> Result<(), TeamCraftError> {
    let opened = Client::open_on_demand(
      self.api(),
      self.store.clone(),
      Box::new(SystemClock),
      self.client_settings(),
    );
    match opened {
      Ok(Some(client)) => {
        // Everything hanging off the old client (typing, transfers, the call sink) moves over.
        self.adopt(client);
        Ok(())
      },
      Ok(None) => {
        tracing::error!("could not reopen the client: the store holds no account");
        Err(TeamCraftError::NotEnrolled)
      },
      Err(error) => {
        tracing::error!(%error, "could not reopen the client from the store");
        Err(error.into())
      },
    }
  }

  /// A loop that died leaves the slot saying `Running`: collects it, so the client comes back.
  async fn collect_dead_loop(&mut self) {
    if matches!(&self.client, ClientSlot::Running { task, .. } if task.is_finished()) {
      self.stop_runner().await;
    }
  }

  /// The sync loop panicked ([`LoopDeathNotice`]): brings the client back and starts a new loop,
  /// at once the first time, then after a growing pause, so a panic that repeats doesn't spin. The
  /// app's next start doesn't wait for the pause.
  async fn recover_sync_loop(&mut self) {
    if !matches!(&self.client, ClientSlot::Running { task, .. } if task.is_finished()) {
      return;
    }
    let was_stable = self
      .maybe_loop_started
      .is_some_and(|started| started.elapsed() >= LOOP_STABLE_AFTER);
    self.loop_deaths = if was_stable {
      1
    } else {
      self.loop_deaths.saturating_add(1)
    };
    self.stop_runner().await;
    self.signals.connection.report_restarting();
    self.listener.on_change();
    let delay = loop_restart_delay(self.loop_deaths);
    if delay.is_zero() {
      self.restart_sync_loop().await;
      return;
    }
    tracing::warn!(
      delay_secs = delay.as_secs(),
      "the sync loop keeps dying; waiting before the next one"
    );
    let maybe_jobs = self.maybe_jobs.clone();
    spawn_named(
      "loop_restart",
      Box::pin(async move {
        tokio::time::sleep(delay).await;
        if let Some(jobs) = maybe_jobs.and_then(|jobs| jobs.upgrade()) {
          let restart = posted_job("restart_sync_loop", |engine| Box::pin(engine.restart_sync_loop()));
          // The engine thread is ending otherwise; nothing to restart then.
          let _ = jobs.send(restart);
        }
      }),
    );
  }

  /// A new sync loop after one died, if the app or a drain still wants one.
  async fn restart_sync_loop(&mut self) {
    if !self.is_syncing_for_app && self.active_drains == 0 {
      return;
    }
    if let Err(error) = self.start().await {
      tracing::error!(?error, "could not start a new sync loop");
    }
  }

  /// Runs `operation` on the client with syncing paused, then resumes it and tells the app.
  pub(crate) async fn with_client<R, F>(&mut self, operation: F) -> Result<R, TeamCraftError>
  where
    F: for<'a> FnOnce(&'a mut CoreClient) -> LocalFuture<'a, Result<R, teamcraft_core::CoreError>>,
  {
    let was_running = matches!(self.client, ClientSlot::Running { .. });
    let mut client = self.take_client().await?;
    let result = operation(&mut client).await;
    self.client = ClientSlot::Idle(client);
    if was_running {
      self.start().await?;
    }
    self.listener.on_change();
    Ok(result?)
  }

  /// Hands the UI adapter's queued commands to the sync loop, or runs them right away.
  /// Hands what an action queued to the client. The app is already told what it wrote locally
  /// ([`ReadQueue`]).
  pub(crate) async fn run_commands(&mut self, commands: Vec<CoreCommand>) -> Result<(), TeamCraftError> {
    self.run_commands_with(commands, CommandErrors::Return).await
  }

  /// [`Self::run_commands`] for the commands of an action's local half, which nobody waits for
  /// (issue #2530): a command the client refuses while the sync loop isn't running reaches the app
  /// like one the loop refuses ([`crate::command_failures`], issue #2242).
  pub(crate) async fn run_dispatched(&mut self, commands: Vec<CoreCommand>) {
    if let Err(error) = self.run_commands_with(commands, CommandErrors::Report).await {
      // Only without an account; the action that queued them failed with the same reason.
      tracing::warn!(%error, "queued commands not handed on");
    }
  }

  async fn run_commands_with(
    &mut self,
    commands: Vec<CoreCommand>,
    errors: CommandErrors,
  ) -> Result<(), TeamCraftError> {
    // The composer's link previews are fetched beside the loop: a slow site never holds up sending
    // (#2073).
    let (fetches, commands): (Vec<_>, Vec<_>) =
      commands.into_iter().partition(ComposerFetches::<Store>::handles);
    for command in &fetches {
      self.fetch_composer_preview(command);
    }
    if commands.is_empty() && !fetches.is_empty() {
      // Nothing for the client: no flush for each pause in typing.
      return Ok(());
    }
    match &mut self.client {
      ClientSlot::Running { handle, .. } => {
        for command in commands {
          handle.send(RunnerCommand::Ui(command));
        }
        handle.send(RunnerCommand::Flush);
      },
      ClientSlot::Idle(client) => {
        for command in commands {
          match (run_offline_tolerant(client, command).await, errors) {
            (Ok(()), _) => {},
            (Err(error), CommandErrors::Return) => return Err(error.into()),
            (Err(error), CommandErrors::Report) => {
              tracing::warn!(%error, "UI command failed");
              if self.signals.command_failures.report(error.to_failure()) {
                self.listener.on_change();
              }
            },
          }
        }
      },
      ClientSlot::Missing => return Err(TeamCraftError::NotEnrolled),
    }
    self.listener.on_change();
    Ok(())
  }

  /// Starts or cancels the composer's link preview fetch; the app reads the preview again once it
  /// is in.
  fn fetch_composer_preview(&self, command: &CoreCommand) {
    let Some(fetch) = self
      .maybe_composer_fetches
      .as_ref()
      .and_then(|fetches| fetches.on_command(command))
    else {
      return;
    };
    let listener = self.listener.clone();
    spawn_named(
      "composer_preview",
      Box::pin(async move {
        if fetch.await {
          listener.on_change();
        }
      }),
    );
  }

  /// Where the app puts copies of files to upload (created if missing).
  pub(crate) fn upload_staging_dir(&self) -> Result<String, TeamCraftError> {
    std::fs::create_dir_all(&self.upload_staging_dir)
      .map_err(|error| TeamCraftError::Storage(error.to_string()))?;
    Ok(self.upload_staging_dir.display().to_string())
  }

  /// Deletes this account's plaintext files: decrypted downloads and staged upload copies (at
  /// sign-out; the sealed store stays).
  pub(crate) fn delete_plaintext_files(&self) -> Result<(), TeamCraftError> {
    delete_plaintext_dirs([self.download_dir.as_path(), self.upload_staging_dir.as_path()])
  }

  /// What the app's handle keeps of an opened engine besides its job queues.
  fn handles(&self) -> (ReadQueue, Arc<ServerPool>, std::sync::Weak<PushLane>) {
    (
      self.reads.clone(),
      self.side_http.clone(),
      Arc::downgrade(&self.push_lane),
    )
  }

  pub(crate) fn backend(&self) -> Result<&CoreChatBackend<Store>, TeamCraftError> {
    self.maybe_backend.as_ref().ok_or(TeamCraftError::NotEnrolled)
  }

  fn client_settings(&self) -> ClientSettings {
    ClientSettings {
      maybe_download_dir: Some(self.download_dir.clone()),
      maybe_push_gateway_url: self.maybe_push_gateway_url.clone(),
      maybe_upload_staging_dir: Some(self.upload_staging_dir.clone()),
      creates_notes_to_self: true,
      history_backfill: HistoryBackfill::KEEP_RECENT,
      leaves_mls_upkeep_to_app: self.is_memory_constrained,
      // The sync loop shares the engine thread with the jobs: it takes turns (#2530).
      maybe_thread_turn: Some(ENGINE_THREAD_TURN),
      // The feeds show holes (issue #1438): a busy conversation's newest messages come ahead of
      // the rest.
      ..ClientSettings::default().with_capped_catch_up()
    }
  }

  /// A handle on the server whose requests share the engine thread's open connections.
  pub(crate) fn api(&self) -> Api {
    self.http.api()
  }
}

impl Drop for LoopDeathNotice {
  fn drop(&mut self) {
    if !std::thread::panicking() {
      return;
    }
    if let Some(jobs) = self.0.as_ref().and_then(mpsc::WeakUnboundedSender::upgrade) {
      let recover = posted_job("recover_sync_loop", |engine| Box::pin(engine.recover_sync_loop()));
      // No queue left: the engine thread is ending and has no use for a new loop.
      let _ = jobs.send(recover);
    }
  }
}

impl NewLinkWait {
  /// Joins the relay and waits there; a wait still running for an earlier link ends.
  fn start(&mut self, api: Api, offer: Rc<LinkOffer>) -> oneshot::Receiver<Result<String, TeamCraftError>> {
    self.run(async move { NewDeviceLink::connect(&api, &offer).await })
  }

  /// Joins the relay of a scanned code (*Link a phone*); a wait still running ends.
  fn start_scanned(&mut self, api: Api, code: String) -> oneshot::Receiver<Result<String, TeamCraftError>> {
    self.run(async move { NewDeviceLink::join_scanned(&api, &code).await })
  }

  fn run(
    &mut self,
    connecting: impl Future<Output = Result<NewDeviceLink<HttpRendezvous>, CoreError>> + 'static,
  ) -> oneshot::Receiver<Result<String, TeamCraftError>> {
    *self = Self::default();
    let slot = self.link.clone();
    let (answer, receiver) = oneshot::channel();
    self.maybe_task = Some(spawn_named(
      "link_wait",
      Box::pin(async move {
        let result = match connecting.await {
          Ok(link) => {
            let short_code = link.short_code();
            *slot.borrow_mut() = Some(link);
            Ok(short_code)
          },
          Err(error) => Err(error.into()),
        };
        // The app may have stopped waiting (a cancelled coroutine); the link stays for a later finish.
        let _ = answer.send(result);
      }),
    ));
    receiver
  }

  fn is_linked(&self) -> bool {
    self.link.borrow().is_some()
  }

  fn take(&mut self) -> Option<NewDeviceLink<HttpRendezvous>> {
    self.link.borrow_mut().take()
  }
}

impl Drop for NewLinkWait {
  fn drop(&mut self) {
    if let Some(task) = &self.maybe_task {
      task.abort();
    }
  }
}

/// How long to wait before the next sync loop after `deaths` died in a row: none after the first.
fn loop_restart_delay(deaths: u32) -> Duration {
  let doublings = deaths.saturating_sub(2).min(16);
  match deaths {
    0 | 1 => Duration::ZERO,
    _ => Duration::from_secs(1u64 << doublings).min(MAX_LOOP_RESTART_DELAY),
  }
}

/// A server handle for tests, with a provider that has a fixed token.
#[cfg(test)]
pub(crate) fn test_api(server_url: &str) -> Api {
  struct FixedToken;
  impl TokenProvider for FixedToken {
    fn access_token(&self) -> AccessToken {
      AccessToken::Token {
        value: "token".into(),
      }
    }
  }
  let tokens = ForeignTokens::new(Arc::new(FixedToken), IdTokens::default(), None)
    .unwrap_or_else(|error| panic!("token thread: {error}"));
  HttpServerApi::new(server_url, tokens)
}

impl ForeignTokens {
  /// The asking thread lives as long as a clone of this: a token refresh in the app (AppAuth blocks
  /// for up to 10 s) holds it, never the engine thread with the sync loop (e2ee.md §7.2 is untouched:
  /// no keys go through here, only the access token). The device key is read here too, and only then:
  /// a bound token needs it, and the store may take a moment.
  fn new(
    provider: Arc<dyn TokenProvider>,
    id_tokens: IdTokens,
    maybe_device_key: Option<Arc<dyn DeviceProofKey>>,
  ) -> Result<Self, TeamCraftError> {
    let (asks, asked) = std::sync::mpsc::channel::<oneshot::Sender<Result<String, ApiError>>>();
    let asking = provider.clone();
    let maybe_key_proofs = maybe_device_key.map(DeviceKeyProofs::new);
    let proving = maybe_key_proofs.clone();
    std::thread::Builder::new()
      .name("teamcraft-tokens".into())
      .spawn(move || {
        for answer in asked {
          let token = std::panic::catch_unwind(AssertUnwindSafe(|| -> Result<String, ApiError> {
            let token = signed_in_token(asking.as_ref())?;
            if let Some(proofs) = &proving {
              proofs.prepare_for(&token)?;
            }
            Ok(token)
          }));
          // The request may have been dropped meanwhile; nobody needs the token then.
          let _ = answer.send(token.unwrap_or_else(|_| {
            Err(ApiError::Network(
              "the app could not supply an access token".into(),
            ))
          }));
        }
      })
      .map_err(|error| TeamCraftError::Core(error.to_string()))?;
    Ok(Self {
      provider,
      id_tokens,
      asks,
      maybe_key_proofs,
    })
  }
}

impl AccessTokenSource for ForeignTokens {
  fn access_token(&self) -> Result<String, ApiError> {
    signed_in_token(self.provider.as_ref())
  }

  async fn fresh_token(&self) -> Result<String, ApiError> {
    let (answer, answered) = oneshot::channel();
    if self.asks.send(answer).is_err() {
      return self.access_token();
    }
    match answered.await {
      Ok(token) => token,
      Err(_) => self.access_token(),
    }
  }

  fn dpop_prover(&self) -> Option<Arc<DpopProver>> {
    self.maybe_key_proofs.as_ref()?.prover()
  }

  fn id_token(&self) -> Option<String> {
    self.id_tokens.current()
  }

  fn ask_for_new_id_token(&self) {
    self.id_tokens.ask_for_new_one();
  }
}

/// The app's answer as the core's: only an ended session is a sign-out; a refresh that failed is a
/// network problem, so callers retry with backoff and keep their state (issue #1671).
fn signed_in_token(provider: &dyn TokenProvider) -> Result<String, ApiError> {
  match provider.access_token() {
    AccessToken::Token { value } => Ok(value),
    AccessToken::Unavailable => Err(ApiError::Network(
      "the app could not refresh its access token".into(),
    )),
    AccessToken::SignedOut => Err(ApiError::Token("signed out".into())),
  }
}

/// Runs a UI command on an idle client; offline is fine (the outbox keeps messages).
async fn prepare_call(
  client: &mut CoreClient,
  conversation: ConversationId,
) -> Result<CallPreparation, TeamCraftError> {
  client.ensure_call_group(conversation).await?;
  let join = client.call_join_token(conversation).await?;
  let devices = client.verified_call_devices(conversation).await?;
  let maybe_direct_media = client.direct_media_inputs(&devices);
  Ok(CallPreparation {
    conversation,
    join,
    user_id: client.user_id(),
    device_id: client.device_id(),
    signer: client.call_key_signer(),
    devices,
    // Before a workspace was verified: the default policy, as the desktop takes it.
    screen_policy: teamcraft_core::workspace::screen_share_policy(client.store()).unwrap_or_default(),
    maybe_direct_media,
    bot_users: teamcraft_core::call_bot_users(client.store()),
  })
}

async fn run_offline_tolerant(client: &mut CoreClient, command: CoreCommand) -> Result<(), CoreError> {
  match client.run_ui_command(command).await {
    Err(error) if error.is_transient() => Ok(()),
    result => result,
  }
}

/// An error of opening the store or the client on it: data this version can't read, now or after a
/// restart, gets its own answer (issue #414); anything else stays a plain failure.
/// Opens read connections beside the engine's writer (issue #1476). A process that must stay small
/// (the notification extension) opens none, and a reader that doesn't open leaves its user on the
/// writer as before.
pub(crate) struct LaneOpener {
  engine: Store,
  writer: Arc<Backend>,
  path: PathBuf,
  key: SymmetricKey,
  /// How the writer's commits reach the readers.
  commits: Commits,
  is_memory_constrained: bool,
}

impl LaneOpener {
  /// The read threads' views of the store: each reads through a connection of its own, beside the
  /// engine's groups of writes.
  fn read_lanes(&self) -> ReadLanes {
    ReadLanes {
      main: self.open(store_kind::main_read_limits(), LaneWrites::Refused),
      query: self.open(READ_LANE_LIMITS, LaneWrites::Refused),
      // No read connection: an action reads inside its group, which goes to the writer anyway.
      // A view of its own, so its groups never send the main read thread's reads to the writer.
      act: self.engine.sharing(LaneStore::writer(Arc::clone(&self.writer))),
      // Like the actions': its groups go to the writer, and its reads too.
      cache: self.engine.sharing(LaneStore::writer(Arc::clone(&self.writer))),
    }
  }

  /// A view that reads through a new connection and, unless `writes` refuses it, writes through the
  /// writer's.
  fn open(&self, limits: Limits, writes: LaneWrites) -> Store {
    if self.is_memory_constrained {
      return self.engine.clone();
    }
    let key_source = store_kind::key_source(self.key.duplicate());
    match store_kind::open_reader(&self.path, &key_source, limits, &self.commits) {
      Ok(reader) => {
        let (writer, reader) = (Arc::clone(&self.writer), Arc::new(reader));
        self.engine.sharing(match writes {
          LaneWrites::Refused => LaneStore::read_only(writer, reader),
          LaneWrites::Allowed => LaneStore::reader(writer, reader),
        })
      },
      Err(error) => {
        tracing::warn!(%error, "could not open a read connection; reading through the writer's");
        self.engine.clone()
      },
    }
  }
}

/// A future on the engine thread whose polls are timed as engine work named `name`
/// ([`EngineWorkRun`]): the sync loop runs beside the jobs, and a job that waited
/// for one of its steps was reported as blocked by `unknown` (issue #2225).
struct EngineWork<F> {
  name: &'static str,
  future: Pin<Box<F>>,
}

impl<F: Future> EngineWork<F> {
  fn new(name: &'static str, future: Pin<Box<F>>) -> Self {
    Self { name, future }
  }
}

impl<F: Future> Future for EngineWork<F> {
  type Output = F::Output;

  fn poll(mut self: Pin<&mut Self>, context: &mut std::task::Context<'_>) -> std::task::Poll<F::Output> {
    let run = EngineWorkRun::start(self.name);
    let poll = self.future.as_mut().poll(context);
    run.done();
    poll
  }
}

/// Starts `future` as a task of the engine's thread, beside the jobs, timed as work named `name`: no
/// task runs there unnamed (issue #2530).
/// Boxed by the caller: moved by value through here, a big future overflows a debug build's stack.
fn spawn_named<F>(name: &'static str, future: Pin<Box<F>>) -> tokio::task::JoinHandle<F::Output>
where
  F: Future + 'static,
  F::Output: 'static,
{
  tokio::task::spawn_local(EngineWork::new(name, future))
}

/// Whether a view of the store with a read connection of its own may write (issue #2225).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaneWrites {
  /// The app's read threads: they never write.
  Refused,
  /// A task beside the jobs that also stores what it fetched.
  Allowed,
}

/// A segment prefetch running beside the engine's jobs ([`Engine::begin_prefetch_search_segments`]).
/// Dropping it, as a cancelled caller does, stops the prefetch.
pub(crate) struct SegmentPrefetchRun {
  answer: oneshot::Receiver<Result<SegmentPrefetchResult, TeamCraftError>>,
  _stop: AbortOnDrop,
}

/// Stops a task beside the jobs when its caller goes.
struct AbortOnDrop(Option<tokio::task::AbortHandle>);

impl SegmentPrefetchRun {
  fn done(result: SegmentPrefetchResult) -> Self {
    let (reply, answer) = oneshot::channel();
    // Invariant: `answer` is alive right here, so the send can't fail.
    let _ = reply.send(Ok(result));
    Self {
      answer,
      _stop: AbortOnDrop(None),
    }
  }

  /// Waits for the prefetch to end.
  pub(crate) async fn finished(self) -> Result<SegmentPrefetchResult, TeamCraftError> {
    self.answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }
}

impl Drop for AbortOnDrop {
  fn drop(&mut self) {
    if let Some(abort) = self.0.take() {
      abort.abort();
    }
  }
}

/// The prefetch itself: the look through the store on a blocking thread (it reads the announced
/// segments, and the first time backfills them from the messages), then the downloads.
async fn prefetch_segments_beside(
  api: Api,
  store: Store,
  max_total_bytes: u64,
) -> Result<SegmentPrefetchResult, TeamCraftError> {
  let reading = store.clone();
  let plan = tokio::task::spawn_blocking(move || SegmentPlan::read(&reading))
    .await
    .map_err(|error| TeamCraftError::Storage(format!("the segment look-up ended abnormally: {error}")))??;
  if plan.missing_count() > 0 {
    tracing::info!(missing = plan.missing_count(), "prefetching search segments");
  }
  Ok(plan.fetch(&api, &store, max_total_bytes).await?.into())
}

fn open_error(error: CoreError) -> OpenError {
  match error.unreadable_store() {
    Some(problem) => {
      tracing::error!(%error, ?problem, "the local database is unreadable");
      OpenError::Unreadable(problem.into())
    },
    None => OpenError::Failed(error.into()),
  }
}

fn enrollment_options(device_name: String, secret: EnrollmentSecret) -> EnrollmentOptions {
  EnrollmentOptions {
    device_name,
    secret,
    argon2: Argon2Settings::default(),
    maybe_attestation: None,
  }
}

pub(crate) fn parse_ids<T: Id + std::str::FromStr>(texts: &[String]) -> Result<Vec<T>, TeamCraftError> {
  texts.iter().map(|text| parse_id(text)).collect()
}

pub(crate) fn parse_id<T: Id + std::str::FromStr>(text: &str) -> Result<T, TeamCraftError> {
  text
    .parse()
    .map_err(|_| TeamCraftError::InvalidInput(format!("not an ID: {text}")))
}

/// The oldest row a paging list holds, as the apps name it ([`crate::TeamCraft::message_tail`]).
pub(crate) fn feed_anchor(
  maybe_id: Option<&str>,
  sent_at_ms: i64,
) -> Result<Option<FeedAnchor>, TeamCraftError> {
  maybe_id
    .map(|id| {
      parse_id(id).map(|id| FeedAnchor {
        id,
        sent_at: sent_at_ms,
      })
    })
    .transpose()
}

pub(crate) fn older_len(older: u32) -> usize {
  usize::try_from(older).unwrap_or(usize::MAX)
}

/// Downloads of older versions lay directly in the shared folder, visible to every account of
/// the device; they are plaintext caches and are dropped (the files can be downloaded again).
fn remove_shared_downloads(directory: &std::path::Path) {
  let Ok(entries) = std::fs::read_dir(directory) else {
    return;
  };
  for entry in entries.flatten() {
    if entry.file_type().is_ok_and(|kind| kind.is_file())
      && let Err(error) = std::fs::remove_file(entry.path())
    {
      tracing::debug!(%error, "an old shared download could not be deleted");
    }
  }
}

/// Deletes the least recently used files of `directory` (by modification time, which the apps bump
/// when they open a file) until the rest fit into `max_bytes`, sparing those used within
/// `recent_use`. Returns the deleted paths.
fn trim_downloads(directory: &std::path::Path, max_bytes: u64, recent_use: Duration) -> Vec<PathBuf> {
  let Ok(entries) = std::fs::read_dir(directory) else {
    return Vec::new();
  };
  let spared_from = std::time::SystemTime::now()
    .checked_sub(recent_use)
    .unwrap_or(std::time::UNIX_EPOCH);
  let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
    .flatten()
    .filter_map(|entry| {
      let metadata = entry.metadata().ok()?;
      let modified = metadata.modified().unwrap_or(std::time::UNIX_EPOCH);
      metadata
        .is_file()
        .then(|| (modified, metadata.len(), entry.path()))
    })
    .collect();
  let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
  files.sort_by_key(|(modified, _, _)| *modified);
  let mut deleted = Vec::new();
  for (modified, size, path) in files {
    if total <= max_bytes || (!recent_use.is_zero() && modified >= spared_from) {
      break;
    }
    match std::fs::remove_file(&path) {
      Ok(()) => {
        total -= size;
        deleted.push(path);
      },
      Err(error) => tracing::debug!(%error, "an old download could not be deleted"),
    }
  }
  deleted
}

/// The other person's presence in a one-to-one DM; `None` for every other conversation.
pub(crate) fn direct_peer(
  backend: &impl ChatBackend,
  conversation: &ConversationView,
  me: UserId,
) -> Option<DirectPeer> {
  if conversation.kind != ConversationKindView::Direct {
    return None;
  }
  let other = *conversation.member_ids.iter().find(|member| **member != me)?;
  let maybe_user = backend.user(other);
  Some(DirectPeer {
    id: other,
    maybe_presence: maybe_user.as_ref().map(|user| Presence::from(user.presence)),
    maybe_profile: maybe_user.map(|user| (user.is_bot, user.avatar_hue)),
  })
}

/// The requests of `list` still open now, for the apps' prompts.
pub(crate) fn open_link_requests(list: &LinkRequestList) -> Vec<LinkRequestItem> {
  list
    .open(SystemClock.now_ms())
    .into_iter()
    .map(LinkRequestItem::from)
    .collect()
}

#[cfg(test)]
mod tests {
  use std::time::{Duration, SystemTime};

  use super::*;

  /// Issue #1276: what the app hands over reaches the core's token source; an app that hands over
  /// nothing leaves it without one, and the core's wish for a new one is told once.
  #[test]
  fn the_app_s_id_token_reaches_the_core_and_its_wish_is_told_once() {
    let id_tokens = IdTokens::default();
    assert_eq!(id_tokens.current(), None);
    id_tokens.note(Some("a.b.c".into()));
    assert_eq!(id_tokens.clone().current().as_deref(), Some("a.b.c"));
    id_tokens.note(None);
    assert_eq!(id_tokens.current(), None);

    assert!(!id_tokens.take_request());
    id_tokens.ask_for_new_one();
    assert!(id_tokens.clone().take_request());
    assert!(!id_tokens.take_request());
  }

  /// Issue #424 review, H2: a notification extension never catches a conversation up (it would
  /// advance the MLS state next to the app's copy); the app's idle client does.
  #[test]
  fn only_a_late_look_of_the_apps_idle_client_asks_for_the_read_position() {
    assert!(PushOpening::LateLook.refreshes_read_position(PushReader::App, true));
    assert!(!PushOpening::LateLook.refreshes_read_position(PushReader::App, false));
    assert!(!PushOpening::LateLook.refreshes_read_position(PushReader::Extension, true));
    // The try right away has a tight bound: a text read must not wait for this (issue #1249).
    assert!(!PushOpening::Retry.refreshes_read_position(PushReader::App, true));
    assert!(!PushOpening::Received.refreshes_read_position(PushReader::App, true));
    assert!(!PushOpening::StoreOnly.refreshes_read_position(PushReader::App, true));
  }

  /// Only a late look of the app at a ring asks the server how the call ended (issue #1257): a ring
  /// opened as it arrives rings, and an extension never looks late.
  #[test]
  fn only_a_late_look_at_a_ring_asks_how_the_call_ended() {
    assert!(PushOpening::LateLook.asks_how_a_ring_ended(PushReader::App, &PushKind::Call));
    assert!(!PushOpening::LateLook.asks_how_a_ring_ended(PushReader::App, &PushKind::Message));
    assert!(!PushOpening::LateLook.asks_how_a_ring_ended(PushReader::App, &PushKind::Dismiss));
    assert!(!PushOpening::LateLook.asks_how_a_ring_ended(PushReader::Extension, &PushKind::Call));
    assert!(!PushOpening::Received.asks_how_a_ring_ended(PushReader::App, &PushKind::Call));
    assert!(!PushOpening::Retry.asks_how_a_ring_ended(PushReader::App, &PushKind::Call));
    assert!(!PushOpening::StoreOnly.asks_how_a_ring_ended(PushReader::App, &PushKind::Call));
  }

  #[test]
  fn only_the_apps_idle_client_catches_a_push_up() {
    assert!(PushReader::App.catches_up(true, true));
    assert!(
      !PushReader::App.catches_up(true, false),
      "the sync loop brings it"
    );
    assert!(!PushReader::App.catches_up(false, true), "nothing missing");
    assert!(!PushReader::Extension.catches_up(true, true));
    assert!(!PushReader::ProbingExtension.catches_up(true, true));
  }

  /// Issue #1662: a push goes to the server only for what the store lacks, and not while the sync
  /// loop runs: it brings the message itself, and the app fills the notification in from the store.
  #[test]
  fn a_push_fetches_only_what_the_store_lacks_and_the_sync_does_not_bring() {
    assert_eq!(PushFetch::of(false, false), PushFetch::NotNeeded);
    assert_eq!(PushFetch::of(false, true), PushFetch::NotNeeded);
    assert_eq!(PushFetch::of(true, true), PushFetch::LeftToSync);
    assert_eq!(PushFetch::of(true, false), PushFetch::Fetch);
  }

  /// Issue #1671: only an ended session is a sign-out. A refresh that failed for now is a network
  /// problem: the connection, the sync and queued work retry it with backoff and keep their state,
  /// and the apps don't show the sign-in.
  #[test]
  fn only_an_ended_session_is_a_sign_out() {
    struct Answers(fn() -> AccessToken);
    impl TokenProvider for Answers {
      fn access_token(&self) -> AccessToken {
        (self.0)()
      }
    }
    let answer = |token: fn() -> AccessToken| signed_in_token(&Answers(token));

    let supplied = answer(|| AccessToken::Token {
      value: "token".into(),
    });
    assert_eq!(supplied.ok().as_deref(), Some("token"));

    let Err(failed_refresh) = answer(|| AccessToken::Unavailable) else {
      panic!("a failed refresh supplies no token");
    };
    assert!(failed_refresh.is_transient());
    assert!(!failed_refresh.is_sign_in_required());
    assert!(matches!(
      TeamCraftError::from(CoreError::Api(failed_refresh)),
      TeamCraftError::Network(_)
    ));

    let Err(signed_out) = answer(|| AccessToken::SignedOut) else {
      panic!("a signed-out app supplies no token");
    };
    assert!(!signed_out.is_transient());
    assert!(signed_out.is_sign_in_required());
    assert!(matches!(
      TeamCraftError::from(CoreError::Api(signed_out)),
      TeamCraftError::SignedOut
    ));
  }

  #[test]
  fn only_a_token_the_app_could_not_give_stops_more_requests() {
    assert!(PushAccess::Missing.is_missing());
    assert!(PushAccess::TimedOut.is_missing());
    assert!(!PushAccess::Supplied.is_missing());
    assert!(!PushAccess::NotAsked.is_missing());
  }

  #[test]
  fn only_an_extension_that_may_probes_and_only_for_what_it_could_not_read() {
    assert!(PushReader::ProbingExtension.probes(true));
    assert!(!PushReader::ProbingExtension.probes(false));
    assert!(!PushReader::Extension.probes(true));
    assert!(!PushReader::App.probes(true));
  }

  #[test]
  fn downloads_above_the_limit_lose_their_least_recently_used_files() {
    let directory = TestDir::new("lru");
    let now = SystemTime::now();
    for (name, age_seconds) in [("old", 300), ("middle", 200), ("new", 100)] {
      let path = directory.path().join(name);
      std::fs::write(&path, [0u8; 10]).unwrap();
      let file = std::fs::File::options().write(true).open(&path).unwrap();
      file.set_modified(now - Duration::from_secs(age_seconds)).unwrap();
    }

    let deleted = trim_downloads(directory.path(), 20, Duration::ZERO);
    assert_eq!(deleted, [directory.path().join("old")]);

    let mut left: Vec<String> = std::fs::read_dir(directory.path())
      .unwrap()
      .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
      .collect();
    left.sort();
    assert_eq!(left, ["middle", "new"]);
  }

  #[test]
  fn downloads_used_lately_stay_while_the_app_runs() {
    let directory = TestDir::new("recent");
    let now = SystemTime::now();
    for (name, age_seconds) in [("old", 3_600), ("watched", 60)] {
      let path = directory.path().join(name);
      std::fs::write(&path, [0u8; 10]).unwrap();
      let file = std::fs::File::options().write(true).open(&path).unwrap();
      file.set_modified(now - Duration::from_secs(age_seconds)).unwrap();
    }

    let deleted = trim_downloads(directory.path(), 0, Duration::from_secs(600));

    assert_eq!(deleted, [directory.path().join("old")]);
    assert!(
      directory.path().join("watched").is_file(),
      "over the limit, but just used"
    );
  }

  #[test]
  fn downloads_within_the_limit_or_missing_stay_as_they_are() {
    let directory = TestDir::new("within");
    std::fs::write(directory.path().join("one"), [0u8; 10]).unwrap();
    assert!(trim_downloads(directory.path(), 10, Duration::ZERO).is_empty());
    assert!(directory.path().join("one").is_file());
    assert!(trim_downloads(&directory.path().join("missing"), 0, Duration::ZERO).is_empty());
  }

  mod unreadable_store {
    use teamcraft_core::store::StoreError;

    use super::*;

    #[test]
    fn open_errors_name_what_this_version_can_not_read() {
      let newer = CoreError::Store(StoreError::NewerSchema {
        found: 9,
        supported: 2,
      });
      assert!(matches!(
        open_error(newer),
        OpenError::Unreadable(StoreProblem::NewerVersion)
      ));
      for damaged in [
        CoreError::Store(StoreError::WrongKey),
        CoreError::Store(StoreError::Corrupt("file is not a database".into())),
        CoreError::Corrupt("a record does not decode".into()),
      ] {
        assert!(matches!(
          open_error(damaged),
          OpenError::Unreadable(StoreProblem::Damaged)
        ));
      }
      // Not migrated yet is the app's to do, not a store to reset (the extension's refusal, #1198).
      assert!(matches!(
        open_error(CoreError::Store(StoreError::LayoutBehind {
          found: 1,
          supported: 5,
        })),
        OpenError::Failed(TeamCraftError::Storage(_))
      ));
      // Busy or out of space: the data may be fine, so it stays a failure to try again.
      assert!(matches!(
        open_error(CoreError::Store(StoreError::Database(
          "database is locked".into()
        ))),
        OpenError::Failed(TeamCraftError::Storage(_))
      ));
    }

    #[test]
    fn the_database_and_its_log_are_renamed_aside_never_deleted() {
      let directory = TestDir::new("aside");
      let path = directory.path().join("alice.teamcraft.db");
      for (name, content) in [
        ("alice.teamcraft.db", "records"),
        ("alice.teamcraft.db-wal", "log"),
        ("alice.teamcraft.db-shm", "index"),
      ] {
        std::fs::write(directory.path().join(name), content).unwrap();
      }

      set_store_aside(&path, 1_700_000_000_000).unwrap();

      for (name, content) in [
        ("alice.teamcraft.db.unreadable-1700000000000", "records"),
        ("alice.teamcraft.db-wal.unreadable-1700000000000", "log"),
        ("alice.teamcraft.db-shm.unreadable-1700000000000", "index"),
      ] {
        assert_eq!(
          std::fs::read_to_string(directory.path().join(name)).unwrap(),
          content
        );
      }
      assert!(!path.exists());
      // Nothing left to move (the log already went, or never was): fine.
      set_store_aside(&path, 1_700_000_000_001).unwrap();
    }
  }

  /// A fresh folder in the system's temporary directory, removed when dropped.
  /// The client's slot and the sync loop (issue #1142). The server is unreachable, so the loop stays
  /// at its first connection attempts; what matters here is the slot.
  mod client_slot {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use teamcraft_core::push_preview::PUSH_KEY_RECORD;
    use teamcraft_core::store::Table;
    use teamcraft_crypto::push::seal_wakeup;
    use teamcraft_proto::{Base64Bytes, MessageId, PushWakeUp, Snowflake};

    use teamcraft_core::api::fake::FakeServer;
    use teamcraft_crypto::backup::Argon2Settings;

    use super::*;
    use crate::store_threads::WaitForStore;

    const UNREACHABLE_SERVER: &str = "http://127.0.0.1:9";
    const KEY: [u8; 32] = [7; 32];

    /// docs/unread-model.md §5 step 2: on the first start after the update the read lanes may read
    /// before the client opens. The store's read positions are in the register by then, so no
    /// conversation reads as never read.
    #[tokio::test]
    async fn a_store_from_before_the_register_has_it_before_the_client_opens() {
      in_engine_thread(async {
        let directory = TestDir::new("read-register");
        let start = enrolled_start(&directory, Listener::default(), Arc::new(Token)).await;
        let conversation = teamcraft_proto::ConversationId::from_snowflake(Snowflake::new(77).unwrap());
        let read = MessageId::from_snowflake(Snowflake::new(4_000).unwrap());
        {
          // The store as 1.0.50 left it: the position in the conversation's record only.
          let key_source = crate::store_kind::key_source(SymmetricKey::from_slice(&KEY).unwrap());
          let old = crate::store_kind::Backend::open(&start.store_path(), &key_source).unwrap();
          old.delete(Table::SyncState, "read_states_filled").unwrap();
          let record = serde_json::json!({
            "id": conversation,
            "kind": "channel",
            "name": "general",
            "visibility": "public",
            "history_policy": "full",
            "is_archived": false,
            "moderation": teamcraft_proto::ChannelModeration::default(),
            "contains_guests": false,
            "my_membership": {
              "role": "member",
              "notification_level": "all",
              "is_favorite": false,
              "last_read_message_id": read,
            },
          });
          old
            .put(
              Table::Conversations,
              &conversation.to_string(),
              &serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
        }
        let engine = opened_store(start);
        assert!(
          matches!(engine.client, ClientSlot::Missing),
          "the client hasn't opened"
        );
        let reader = engine.lanes.open(READ_LANE_LIMITS, LaneWrites::Refused);
        let state = teamcraft_core::read_position::read_state(&reader, conversation).unwrap();
        assert_eq!(state.effective(), Some(read));
      })
      .await;
    }

    #[tokio::test]
    async fn stopping_or_taking_an_idle_client_keeps_it() {
      in_engine_thread(async {
        let directory = TestDir::new("idle");
        let mut engine = enrolled_engine(&directory, Listener::default()).await;
        engine.stop().await.unwrap();
        engine.stop().await.unwrap();
        assert!(matches!(engine.client, ClientSlot::Idle(_)));
        let client = engine.take_client().await.unwrap();
        engine.client = ClientSlot::Idle(client);
        // The first job in the background used to lose the client here.
        let result = engine.with_client(|_| Box::pin(async { Ok(()) })).await;
        assert!(result.is_ok());
        assert!(matches!(engine.client, ClientSlot::Idle(_)));
      })
      .await;
    }

    #[tokio::test]
    async fn an_empty_slot_on_an_enrolled_device_repairs_itself_on_start() {
      in_engine_thread(async {
        let directory = TestDir::new("empty");
        let mut engine = enrolled_engine(&directory, Listener::default()).await;
        engine.client = ClientSlot::Missing;
        engine.start_syncing().await.unwrap();
        assert!(matches!(engine.client, ClientSlot::Running { .. }));
        engine.stop_runner().await;
      })
      .await;
    }

    #[tokio::test]
    async fn an_empty_slot_is_no_abandoned_setup_on_an_enrolled_device() {
      in_engine_thread(async {
        let directory = TestDir::new("not-abandoned");
        let mut engine = enrolled_engine(&directory, Listener::default()).await;
        engine.client = ClientSlot::Missing;
        engine.forget_unfinished_setup().await.unwrap();
        engine.start_syncing().await.unwrap();
        assert!(matches!(engine.client, ClientSlot::Running { .. }));
        engine.stop_runner().await;
      })
      .await;
    }

    #[tokio::test]
    async fn a_sync_loop_that_dies_is_replaced_at_once() {
      in_engine_thread(async {
        let directory = TestDir::new("dies");
        let listener = Listener::default();
        let mut engine = enrolled_engine(&directory, listener.clone()).await;
        let (jobs, mut queue) = mpsc::unbounded_channel::<Job>();
        engine.maybe_jobs = Some(jobs.downgrade());
        listener.panic_next_time();
        engine.start_syncing().await.unwrap();
        let dead = running_task(&engine);

        let notice = queue.recv().await.unwrap();
        notice(&mut engine).await;

        assert_ne!(running_task(&engine), dead, "a new loop runs");
        assert_eq!(engine.loop_deaths, 1);
        engine.stop_runner().await;
      })
      .await;
    }

    #[tokio::test]
    async fn start_notices_a_dead_loop_though_the_slot_says_running() {
      in_engine_thread(async {
        let directory = TestDir::new("noticed");
        let listener = Listener::default();
        let mut engine = enrolled_engine(&directory, listener.clone()).await;
        listener.panic_next_time();
        engine.start_syncing().await.unwrap();
        let dead = running_task(&engine);
        while !matches!(&engine.client, ClientSlot::Running { task, .. } if task.is_finished()) {
          tokio::task::yield_now().await;
        }

        engine.start_syncing().await.unwrap();

        assert_ne!(running_task(&engine), dead);
        engine.stop_runner().await;
      })
      .await;
    }

    #[tokio::test]
    async fn a_push_refresh_leaves_the_sync_loop_running() {
      in_engine_thread(async {
        let directory = TestDir::new("refresh");
        let mut engine = enrolled_engine(&directory, Listener::default()).await;
        engine.start_syncing().await.unwrap();
        let task = running_task(&engine);

        // Nothing registered yet: answered from the store alone.
        let renewed = engine.refresh_push().unwrap().await.unwrap();

        assert!(!renewed.unwrap());
        assert_eq!(running_task(&engine), task);
        engine.stop_runner().await;
      })
      .await;
    }

    /// The app retries a registration on a network error (`PushRegistrationRetry`).
    #[tokio::test]
    async fn a_failed_registration_says_network_and_leaves_the_loop_running() {
      in_engine_thread(async {
        let directory = TestDir::new("register");
        let mut engine = enrolled_engine(&directory, Listener::default()).await;
        engine.start_syncing().await.unwrap();
        let task = running_task(&engine);

        let registered = engine
          .register_push(PushService::Fcm, "token".into())
          .unwrap()
          .await
          .unwrap();

        assert!(matches!(registered, Err(TeamCraftError::Network(_))));
        assert_eq!(running_task(&engine), task);
        engine.stop_runner().await;
      })
      .await;
    }

    #[test]
    fn a_loop_that_keeps_dying_waits_longer_each_time() {
      assert_eq!(loop_restart_delay(1), Duration::ZERO);
      assert_eq!(loop_restart_delay(2), Duration::from_secs(1));
      assert_eq!(loop_restart_delay(3), Duration::from_secs(2));
      assert_eq!(loop_restart_delay(100), MAX_LOOP_RESTART_DELAY);
    }

    /// Issue #1662 and GlitchTip TEAMCRAFT-1O: an app without a token right now (a refresh that
    /// failed offline) gets the store's preview at once, without a catch-up that would only fail
    /// and be logged as a sign-out.
    ///
    /// Real time, not paused: the token is answered by the app's thread, outside the runtime, so a
    /// paused clock sees an idle runtime while it waits and jumps past [`PUSH_FETCH_BUDGET`] first.
    #[tokio::test]
    async fn a_push_without_a_token_shows_what_the_store_has_and_skips_the_catch_up() {
      in_engine_thread(async {
        let directory = TestDir::new("push-no-token");
        let tokens = Arc::new(CountedTokens::default());
        let mut engine = enrolled_engine_with(&directory, Listener::default(), tokens.clone()).await;
        let payload = sealed_message_push(&engine);
        let asked_before = tokens.asked();
        let mut times = PushTimes::default();

        let preview = engine
          .push_preview_within_budget(&payload, PushReader::App, &mut times)
          .await
          .unwrap();

        assert_eq!(
          preview.maybe_gap,
          Some(PreviewGap::NoSession),
          "tried again later"
        );
        assert_eq!(
          tokens.asked() - asked_before,
          1,
          "one ask, no catch-up asking again"
        );
        assert_eq!(times.fetch, Duration::ZERO);
        assert_eq!(times.catch_up, Duration::ZERO);
        assert!(matches!(engine.client, ClientSlot::Idle(_)));
      })
      .await;
    }

    /// A token refresh that hangs (AppAuth waits up to 10 s) uses up the fetch's time, not more:
    /// the token wait and the fetch share [`PUSH_FETCH_BUDGET`], and the engine is free again.
    #[tokio::test(start_paused = true)]
    async fn a_hanging_token_refresh_holds_a_push_no_longer_than_the_fetch_budget() {
      in_engine_thread(async {
        let directory = TestDir::new("push-hanging-token");
        let tokens = Arc::new(CountedTokens::default());
        let mut engine = enrolled_engine_with(&directory, Listener::default(), tokens.clone()).await;
        let payload = sealed_message_push(&engine);
        let hang = tokens.hang();
        let started = tokio::time::Instant::now();
        let mut times = PushTimes::default();

        let preview = engine
          .push_preview_within_budget(&payload, PushReader::App, &mut times)
          .await
          .unwrap();

        assert_eq!(started.elapsed(), PUSH_FETCH_BUDGET);
        assert_eq!(preview.maybe_gap, Some(PreviewGap::TimedOut));
        assert_eq!(
          times.catch_up,
          Duration::ZERO,
          "no second wait for the same refresh"
        );
        drop(hang);
      })
      .await;
    }

    /// What the store answers alone (a ring shows no message) needs no token and no connection.
    #[tokio::test]
    async fn a_push_the_store_answers_asks_for_no_token() {
      in_engine_thread(async {
        let directory = TestDir::new("push-stored");
        let tokens = Arc::new(CountedTokens::default());
        let mut engine = enrolled_engine_with(&directory, Listener::default(), tokens.clone()).await;
        let payload = sealed_push(&engine, PushKind::Call, None);
        let asked_before = tokens.asked();
        let mut times = PushTimes::default();

        engine
          .push_preview_within_budget(&payload, PushReader::App, &mut times)
          .await
          .unwrap();

        assert_eq!(tokens.asked(), asked_before);
        assert_eq!(times.auth_wait, Duration::ZERO);
      })
      .await;
    }

    /// Issue #2441 (GlitchTip TEAMCRAFT-4I, 1A, G): a push that arrives while a long job holds the
    /// engine opens beside it within the app's time instead of waiting for the job. Its part on the
    /// engine (the catch-up) is dropped, and the engine goes on with its queue after the job.
    ///
    /// Real time: the engine runs on a thread of its own, the push on the HTTP runtime.
    #[tokio::test]
    async fn a_push_during_a_long_engine_job_opens_within_its_time() {
      let directory = TestDir::new("push-busy-engine");
      let (threads, payload) = spawned_engine_with_push(&directory).await;
      let release = hold_engine(&threads).await;
      let started = std::time::Instant::now();

      let (notification, engine) = threads
        .push_lane
        .upgrade()
        .unwrap()
        .as_ref()
        .clone()
        .open(threads.push_jobs.clone(), payload, 0, PushOpening::Received)
        .await
        .unwrap();

      assert_eq!(engine, PushEngineWait::Busy);
      assert!(
        started.elapsed() < crate::push_lane::PUSH_ENGINE_START_WAIT + PUSH_FETCH_BUDGET,
        "took {:?}",
        started.elapsed()
      );
      assert!(
        notification.maybe_gap.is_some(),
        "shown with what is known, tried again later"
      );
      drop(release);
      let (job, answer) = timed_job(|engine| Box::pin(async move { Ok(engine.maybe_device_id.is_some()) }));
      threads.jobs.send(job).unwrap();
      assert!(answer.await.unwrap().unwrap(), "the engine goes on");
    }

    /// The engine's part of a push, when the engine is free for it: the app's client catches the
    /// conversation up (here it can't reach the server, which only shortens the try).
    #[tokio::test]
    async fn a_push_the_engine_is_free_for_is_caught_up_on_it() {
      let directory = TestDir::new("push-free-engine");
      let (threads, payload) = spawned_engine_with_push(&directory).await;

      let (_notification, engine) = threads
        .push_lane
        .upgrade()
        .unwrap()
        .as_ref()
        .clone()
        .open(threads.push_jobs.clone(), payload, 0, PushOpening::Received)
        .await
        .unwrap();

      assert_eq!(engine, PushEngineWait::Answered);
    }

    /// Tokens as an app hands them over: none (signed out, or a refresh that failed), and on
    /// request a refresh that doesn't end until the returned guard goes.
    #[derive(Default)]
    struct CountedTokens {
      asked: AtomicUsize,
      maybe_hang: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl CountedTokens {
      fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
      }

      fn hang(&self) -> std::sync::mpsc::Sender<()> {
        let (release, released) = std::sync::mpsc::channel();
        *self.maybe_hang.lock().unwrap() = Some(released);
        release
      }
    }

    impl TokenProvider for CountedTokens {
      fn access_token(&self) -> AccessToken {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if let Some(released) = self.maybe_hang.lock().unwrap().take() {
          // Ends when the test drops its sender.
          let _ = released.recv();
        }
        AccessToken::Unavailable
      }
    }

    fn sealed_message_push(engine: &Engine) -> Vec<u8> {
      let message = MessageId::from_snowflake(Snowflake::new(2).unwrap());
      sealed_push(engine, PushKind::Message, Some(message))
    }

    /// A wake-up as the server seals it, with a push key put into the store as registering does.
    fn sealed_push(engine: &Engine, kind: PushKind, maybe_message_id: Option<MessageId>) -> Vec<u8> {
      let key = [9u8; 32];
      records::put_json(
        &engine.store,
        Table::Account,
        PUSH_KEY_RECORD,
        &Base64Bytes::new(key.to_vec()),
      )
      .unwrap();
      // A workspace whose policy shows the text: without one a notification fails closed.
      let mut policy = teamcraft_proto::WorkspacePolicy::default();
      policy.notifications.push_content = teamcraft_proto::PushContentMode::Full;
      records::put_json(
        &engine.store,
        Table::Workspace,
        "state",
        &serde_json::json!({ "policy": policy }),
      )
      .unwrap();
      let wake_up = PushWakeUp {
        kind,
        conversation_id: ConversationId::from_snowflake(Snowflake::new(1).unwrap()),
        maybe_message_id,
        maybe_sender_id: None,
        is_urgent: false,
        maybe_thread_id: None,
        maybe_call_id: None,
        maybe_sent_at: None,
        maybe_meeting: None,
        maybe_message: None,
      };
      seal_wakeup(
        &SymmetricKey::from_slice(&key).unwrap(),
        &serde_json::to_vec(&wake_up).unwrap(),
        &mut rand_core::OsRng,
      )
      .unwrap()
    }

    /// Panics once when armed, like a bug anywhere in what the sync loop runs.
    #[derive(Clone, Default)]
    struct Listener(Arc<AtomicBool>);

    impl Listener {
      fn panic_next_time(&self) {
        self.0.store(true, Ordering::SeqCst);
      }
    }

    impl EventListener for Listener {
      fn on_change(&self) {
        assert!(!self.0.swap(false, Ordering::SeqCst), "a bug in the sync loop");
      }
    }

    struct Token;

    impl TokenProvider for Token {
      fn access_token(&self) -> AccessToken {
        AccessToken::Token {
          value: "token".into(),
        }
      }
    }

    async fn in_engine_thread(test: impl Future<Output = ()>) {
      LocalSet::new().run_until(test).await;
    }

    /// An engine as a restarted app has it: the device enrolled earlier, the account in the store.
    async fn enrolled_engine(directory: &TestDir, listener: Listener) -> TestEngine {
      enrolled_engine_with(directory, listener, Arc::new(Token)).await
    }

    /// [`enrolled_engine`] whose app hands over tokens as `tokens` does.
    async fn enrolled_engine_with(
      directory: &TestDir,
      listener: Listener,
      tokens: Arc<dyn TokenProvider>,
    ) -> TestEngine {
      let start = enrolled_start(directory, listener, tokens).await;
      let mut engine = opened_store(start);
      engine.open_client().map_err(|_| "client did not open").unwrap();
      engine
    }

    /// What opens the engine on a store where the device enrolled earlier.
    async fn enrolled_start(
      directory: &TestDir,
      listener: Listener,
      tokens: Arc<dyn TokenProvider>,
    ) -> EngineStart {
      let config = AppConfig {
        server_url: UNREACHABLE_SERVER.into(),
        data_dir: directory.path().to_string_lossy().into_owned(),
        account: "account".into(),
        database_key: KEY.to_vec(),
        push_gateway_url: None,
        is_memory_constrained: false,
      };
      let signals = SyncSignals {
        network: NetworkChanges::new(),
        connection: ConnectionStatus::new(),
        catch_up_focus: CatchUpFocus::default(),
        id_tokens: Default::default(),
        running_calls: Default::default(),
        command_failures: Default::default(),
      };
      let start = EngineStart::new(config, tokens, None, Arc::new(listener), signals).unwrap();
      let key_source = crate::store_kind::key_source(SymmetricKey::from_slice(&KEY).unwrap());
      let store = crate::store_kind::Backend::open(&start.store_path(), &key_source).unwrap();
      let client = PendingEnrollment::new()
        .complete(
          FakeServer::new().add_user("Alice"),
          Arc::new(store),
          Box::new(SystemClock),
          ClientSettings::default(),
          EnrollmentOptions {
            argon2: Argon2Settings {
              memory_kib: 1024,
              iterations: 1,
              parallelism: 1,
            },
            ..enrollment_options(
              "phone".into(),
              EnrollmentSecret::Passphrase(SecretBytes::new(b"passphrase".to_vec())),
            )
          },
        )
        .await
        .unwrap();
      drop(client);
      start
    }

    /// A running engine on an enrolled store, and a push of a message the store doesn't have.
    async fn spawned_engine_with_push(directory: &TestDir) -> (TestThreads, Vec<u8>) {
      let start = enrolled_start(directory, Listener::default(), Arc::new(Token)).await;
      let payload = sealed_message_push(&opened_store(start.duplicate()));
      let store = WaitForStore::new();
      let threads = spawn(&start, Box::new(|_, _, _| {}), store.hold())
        .map_err(|_| "engine did not open")
        .unwrap();
      (
        TestThreads {
          threads,
          _store: store,
        },
        payload,
      )
    }

    /// Holds the engine with a job that runs until the returned sender goes, like a long backlog
    /// read; returns once it runs.
    async fn hold_engine(threads: &EngineThreads) -> oneshot::Sender<()> {
      let (release, released) = oneshot::channel::<()>();
      let (running, runs) = oneshot::channel();
      let job: Job = Box::new(move |_engine| {
        Box::pin(async move {
          let _ = running.send(());
          // Ends when the test drops its sender.
          let _ = released.await;
        })
      });
      threads.jobs.send(job).unwrap();
      runs.await.unwrap();
      release
    }

    fn opened_store(start: EngineStart) -> TestEngine {
      let (jobs, _queue) = mpsc::unbounded_channel::<Job>();
      let store = WaitForStore::new();
      let engine = Engine::open(start, jobs.downgrade(), &store.hold())
        .map_err(|_| "engine did not open")
        .unwrap();
      TestEngine {
        engine,
        _store: store,
      }
    }

    /// An engine whose threads have let go of the store once it is dropped (#1980).
    struct TestEngine {
      engine: Engine,
      // Below the engine: dropped after it.
      _store: WaitForStore,
    }

    impl std::ops::Deref for TestEngine {
      type Target = Engine;

      fn deref(&self) -> &Engine {
        &self.engine
      }
    }

    impl std::ops::DerefMut for TestEngine {
      fn deref_mut(&mut self) -> &mut Engine {
        &mut self.engine
      }
    }

    /// Spawned engine threads that have let go of the store once dropped (#1980).
    struct TestThreads {
      threads: EngineThreads,
      // Below the threads' queues: dropped after them.
      _store: WaitForStore,
    }

    impl std::ops::Deref for TestThreads {
      type Target = EngineThreads;

      fn deref(&self) -> &EngineThreads {
        &self.threads
      }
    }

    fn running_task(engine: &Engine) -> tokio::task::Id {
      match &engine.client {
        ClientSlot::Running { task, .. } => task.id(),
        _ => panic!("no sync loop"),
      }
    }
  }

  struct TestDir(PathBuf);

  impl TestDir {
    fn new(name: &str) -> Self {
      let path = std::env::temp_dir().join(format!("teamcraft-downloads-{}-{name}", std::process::id()));
      let _ = std::fs::remove_dir_all(&path);
      std::fs::create_dir_all(&path).unwrap();
      Self(path)
    }

    fn path(&self) -> &std::path::Path {
      &self.0
    }
  }

  impl Drop for TestDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  /// The app's device key behind the engine's token source (e2ee.md §3.1.2).
  mod device_key {
    use teamcraft_core::api::ApiError;

    use super::*;
    use crate::device_proofs::DeviceProofError;
    use crate::device_proofs::test_support::{StandInKey, bound_token};

    struct OneToken(String);

    impl TokenProvider for OneToken {
      fn access_token(&self) -> AccessToken {
        AccessToken::Token {
          value: self.0.clone(),
        }
      }
    }

    fn tokens_with(token: String, maybe_key: Option<Arc<StandInKey>>) -> ForeignTokens {
      let maybe_key = maybe_key.map(|key| key as Arc<dyn crate::device_proofs::DeviceProofKey>);
      ForeignTokens::new(Arc::new(OneToken(token)), IdTokens::default(), maybe_key).unwrap()
    }

    #[tokio::test]
    async fn a_bound_token_finds_its_key_before_the_request() {
      let key = StandInKey::new();
      let token = bound_token(&key.thumbprint());
      let tokens = tokens_with(token.clone(), Some(key.clone()));

      assert_eq!(tokens.fresh_token().await.unwrap(), token);

      assert_eq!(tokens.dpop_prover().unwrap().thumbprint(), key.thumbprint());
    }

    #[tokio::test]
    async fn an_unbound_token_touches_no_key() {
      let key = StandInKey::new();
      let tokens = tokens_with("opaque".into(), Some(key.clone()));

      tokens.fresh_token().await.unwrap();

      assert!(tokens.dpop_prover().is_none());
    }

    #[tokio::test]
    async fn a_lost_key_asks_for_a_sign_in_and_a_locked_one_waits() {
      let key = StandInKey::new();
      let token = bound_token(&key.thumbprint());
      let tokens = tokens_with(token, Some(key.clone()));

      key.fail_with(DeviceProofError::KeyUnavailable);
      let waiting = tokens.fresh_token().await.err().unwrap();
      assert!(
        waiting.is_transient() && !waiting.is_sign_in_required(),
        "{waiting}"
      );

      key.fail_with(DeviceProofError::KeyLost);
      let lost = tokens.fresh_token().await.err().unwrap();
      assert!(matches!(lost, ApiError::BoundKeyLost));
    }

    /// Android: no key behind the core, tokens stay bearer as before.
    #[tokio::test]
    async fn a_platform_without_a_key_has_no_prover() {
      let tokens = tokens_with("opaque".into(), None);
      tokens.fresh_token().await.unwrap();
      assert!(tokens.dpop_prover().is_none());
    }
  }
}
