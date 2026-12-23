//! The read thread: what the app reads from the local store, and the local half of what it does
//! there (an outbox write, a read marker), doesn't wait for the engine thread, whatever that is busy
//! with: a job on the network, a catch-up, the client opening. The store takes a thread's group of
//! writes as a whole ([`teamcraft_core::store::SealedSqliteStore`]), so a read sees committed records
//! and a write here stays out of the sync loop's group. There is no client and no MLS state on this
//! thread: one core owns the store as before (e2ee.md §9.4), and the notification extension's path
//! (§7.2) stays on the engine thread.
//!
//! There are two read threads, each on a read connection of its own (issue #1476): the open chat's
//! queries ([`ReadQueue::query`]) don't wait behind the chat list, a snapshot or the share sheet's
//! targets on the main one (issue #1583), and neither waits for the engine's groups of writes.
//!
//! An action's local half runs on a third thread (issue #1756): it writes, so it waits for the
//! store's write lock while the engine holds a group of writes, and the reads queued behind it on
//! the main read thread waited with it, for seconds during a catch-up.
//!
//! The chat list a start asks for first is the one the last pass kept (issue #1758): one record,
//! where a pass reads a dozen per conversation (2.6 s for 83 on Android 1.0.30, before the list
//! showed). The main thread runs a pass once nothing else waits, and tells the app if the list
//! changed.
//!
//! A pass and the chat previews run in slices ([`Slice`], issue #1819): each slice is a job of its
//! own and queues the next behind what waits by then, so a read the app queued meanwhile waits one
//! slice, not the whole pass (1.7–2.7 s on phones in 1.0.32).
//!
//! The two read threads never write (issue #1962). What a read computes for later (the unread
//! tallies, the chat list kept for the next start) is a cache; they hand it to the actions' thread
//! ([`CacheWrites`]), which writes it in a group of its own. A write there, even one that only tries
//! for the lock, holds the store's group while it writes, and the engine and every read waited for
//! it (937 ms inside a chat list read on 1.0.33).
//!
//! Those cache writes run on a thread of their own (issue #2530): on the actions' thread a write
//! that waited for the engine's group of writes held up the read markers and sends behind it, which
//! never needed the lock ("Read lane blocked: unknown", 2.4 s for a read marker after a resume on
//! 1.0.49). Every job of a read thread is timed, the ones posted without an answer too, so a report
//! names what held the thread instead of `unknown`.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::sync::mpsc;
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use teamcraft_client_api::backend::{ChatBackend as _, SearchBackend as _};
use teamcraft_client_api::entry_rules::{channel_leave, space_leave};
use teamcraft_client_api::model::{
  FirstSyncStage, Message as MessageView, MessageKind, SpaceRole, SpaceRoster, TimestampMs,
};
use teamcraft_client_api::remote::{ChatPreviews, NamedSearchResults};
use teamcraft_client_api::search::parse_query;
use teamcraft_core::chat_list_pass::{ListPass, SliceLimit};
use teamcraft_core::client::{CatchUpFocus, LinkRequestList};
use teamcraft_core::clock::{Clock as _, SystemClock};
use teamcraft_core::notified;
use teamcraft_core::notify_rules::{load_mention_preferences, save_mention_preferences};
use teamcraft_core::pending_work::{ConversationOutbox, PendingWork};
use teamcraft_core::prefetch::{load_segment_prefetch, save_segment_prefetch};
use teamcraft_core::push_guard;
use teamcraft_core::push_preview::{device_push_content, push_content_mode, save_device_push_content};
use teamcraft_core::records;
use teamcraft_core::store::ViewRevisions;
use teamcraft_core::store::{Table, read_together, write_group};
use teamcraft_core::transfers::Transfers;
use teamcraft_core::ui_backend::{CoreChatBackend, CountedTallies, EntryNeed};
use teamcraft_core::ui_snapshot::{SnapshotCache, SnapshotRead};
use teamcraft_core::{CanvasPresenceState, TypingState};
use teamcraft_proto::{ConversationId, SpaceId, ThreadId, UserId};
use tokio::sync::{mpsc as tokio_mpsc, oneshot};

use crate::EventListener;
use crate::engine::{Job, Store, direct_peer, parse_id, posted_job};
use crate::error::TeamCraftError;
use crate::logging::{self, JobClock};
use crate::motion::MotionLimitsItem;
use crate::perf_jobs::{self, PerfJobKind};
use crate::polls::PollLimitsItem;
use crate::store_threads::StoreHold;
use crate::types::LinkRequestItem;
use crate::types::{
  AccountState, ConversationItem, FirstSyncItem, FirstSyncStageItem, GroupMentionReachItem, KeyCatchUpItem,
  LeaveChoice, MentionSettings, MentionableGroupItem, NotificationContent, NotificationContentSettings,
  NotifiedConversation, Presence, PushDiagnosticsInfo, SegmentPrefetchMode, SpaceMenuItem, share_targets,
};

/// How many of a conversation's newest rows a chat list preview looks through for a message people
/// wrote, before it settles for the newest system line; a second look goes this many times further.
const PREVIEW_ROWS: usize = 8;
const PREVIEW_FURTHER: usize = 8;
/// Where a pass keeps the chat list for the next start: the account's table, sealed like every
/// record (issue #1758).
const KEPT_CHAT_LIST_KEY: &str = "chat_list";
/// How often at most a pass keeps a list that changed: it is only what the next start shows before
/// its own pass, and a catch-up changes the list several times a second.
const KEEP_CHAT_LIST_EVERY: Duration = Duration::from_secs(10);

/// The name the chat list pass after a start runs under between jobs ([`Reads::when_idle`]).
const IDLE_CHAT_LIST_JOB: &str = "chat_list_after_start";
/// The cache thread's write of what the read threads computed, as reports name it.
const KEEP_CACHES_JOB: &str = "keep_caches";

/// Work for the read thread.
type ReadJob = Box<dyn FnOnce(&mut Reads) + Send>;

/// The rest of a sliced read ([`Slice::More`]).
pub(crate) type SliceJob<R> = Box<dyn FnOnce(&mut Reads) -> Slice<R> + Send>;

/// What one slice of a read that hands the thread back between slices did (issue #1819).
pub(crate) enum Slice<R> {
  Done(Result<R, TeamCraftError>),
  /// More to do: queued again behind the reads that wait by then.
  More(SliceJob<R>),
}

/// Where a read's result goes.
type Reply<R> = oneshot::Sender<Result<R, TeamCraftError>>;

/// The read threads' queues. The threads end once every handle on the queues is gone.
#[derive(Clone)]
pub(crate) struct ReadQueue {
  jobs: mpsc::Sender<ReadJob>,
  /// The open chat's queries: a thread of their own (issue #1583).
  query_jobs: mpsc::Sender<ReadJob>,
  /// Actions' local halves, which wait for the write lock: a thread of their own (issue #1756).
  act_jobs: mpsc::Sender<ReadJob>,
  /// The read threads' cache writes ([`CacheWrites`]): a thread of their own (issue #2530).
  cache_jobs: mpsc::Sender<ReadJob>,
  /// The chat list's read, shared by everyone who asks while one waits to start (issue #1466).
  conversations: Arc<SharedRead<Vec<ConversationItem>>>,
  /// What each conversation's screen reads, moved by the store's writes (issue #2533).
  views: ViewRevisions,
}

/// The store as each read thread sees it ([`teamcraft_core::store::LaneStore`]).
pub(crate) struct ReadLanes {
  /// Everything but the open chat's queries.
  pub(crate) main: Store,
  /// The open chat's queries.
  pub(crate) query: Store,
  /// Actions' local halves: they read and write through the writing connection, in a group.
  pub(crate) act: Store,
  /// The read threads' cache writes: through the writing connection, in a group of their own.
  pub(crate) cache: Store,
}

/// Caches the read threads computed, waiting for the cache thread to write them (issues #1962,
/// #2530). One write is queued at a time: what comes meanwhile joins it.
struct CacheWrites {
  pending: Mutex<PendingCache>,
  cache_jobs: mpsc::Sender<ReadJob>,
}

/// What [`CacheWrites`] holds until its write runs.
#[derive(Default)]
struct PendingCache {
  tallies: CountedTallies,
  maybe_chat_list: Option<KeptChatList>,
  /// Conversations whose notification record the store caught up with ([`notified::forget_caught_up`],
  /// issue #2225).
  caught_up_notifications: BTreeSet<ConversationId>,
  /// A write is queued on the cache thread and hasn't taken these yet.
  is_queued: bool,
}

/// Which read thread runs a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
  Main,
  Query,
  Act,
  Cache,
}

/// What a read does when its caller is gone before it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WhenCallerGone {
  /// A read: nobody wants the answer, so it isn't worth the thread's time (a cancelled coroutine,
  /// a screen that moved on; issue #1466).
  Skip,
  /// An action's local half: what the user did happens, whether or not anyone waits for it.
  Run,
}

/// A read that callers share while it waits on the queue: asking again before it started adds a
/// caller to it instead of a second pass. Once it starts, the next ask queues a new pass, so nobody
/// gets an answer older than their question.
struct SharedRead<R> {
  /// The callers of the pass that is queued and not started yet; `None` while none is.
  maybe_waiting: Mutex<Option<Vec<Reply<R>>>>,
}

/// Who waits for a sliced read.
enum SliceCallers<R> {
  /// The callers of a shared read, taken when its first slice starts.
  Shared(Arc<SharedRead<R>>),
  /// Callers known already: a read's own, or a shared read's after its first slice.
  Given(Vec<Reply<R>>),
}

/// Where a [`SharedRead`] put a new caller.
enum Joined {
  /// No pass was waiting: the caller queues one.
  First,
  /// A pass waits already and answers this caller too.
  Waiting,
}

/// The read thread's state.
pub(crate) struct Reads {
  pub(crate) store: Store,
  listener: Arc<dyn EventListener>,
  catch_up_focus: CatchUpFocus,
  /// The engine thread's queue, for what an action leaves for the client. Weak: the engine ends
  /// when the app drops its handle, whatever this thread holds.
  engine: tokio_mpsc::WeakUnboundedSender<Job>,
  maybe_account: Option<ReadAccount>,
  /// The client's open link requests, shared with it: reading them needs no engine job.
  link_requests: LinkRequestList,
  /// Set by [`ReadQueue::close`]: the thread ends after this job and answers here.
  maybe_closing: Option<mpsc::Sender<()>>,
  /// Where a read thread's caches go to be written; `None` on the actions' thread, which writes
  /// them itself (issue #1962).
  maybe_cache_writes: Option<Arc<CacheWrites>>,
  /// When the page of notes the app shows says it is open (`crate::canvas`): asked on the main
  /// read thread only.
  pub(crate) canvas_pacers: crate::canvas::PagePacers,
  /// The phone's page editors (issue #2361); used on the actions' thread only.
  pub(crate) canvas_editors: crate::canvas_edit::CanvasEditors,
}

/// The enrolled account as the read thread has it.
pub(crate) struct ReadAccount {
  backend: CoreChatBackend<Store>,
  /// What a snapshot built last: a change costs what it touched, not the workspace (issue #246).
  pub(crate) snapshots: SnapshotCache,
  pub(crate) identity_fingerprint: String,
  /// The chat list since the account was known on this thread.
  chat_list: ChatListAtStart,
  /// The chat list the store keeps, as far as this thread knows.
  maybe_kept: Option<Vec<ConversationItem>>,
  /// When this thread kept the chat list last.
  maybe_kept_at: Option<Instant>,
  /// The pass after a start that showed the kept list, while it runs a slice at a time between
  /// other reads ([`Reads::when_idle`]).
  maybe_idle_pass: Option<ChatListRun>,
  /// The slices of a chat list pass ([`SliceLimit::default`]; tests make them smaller).
  slice_limit: SliceLimit,
}

/// A chat list pass under way: the core's pass and the app's items of the entries built so far.
pub(crate) struct ChatListRun {
  pass: ListPass,
  /// Each space's name and picture version, for its conversations' items.
  spaces: BTreeMap<SpaceId, (String, Option<String>)>,
  /// The items so far with the space each belongs to, in the store's order.
  items: Vec<(Option<SpaceId>, ConversationItem)>,
}

/// The chat list since the start (issue #1758).
#[derive(Clone, Debug, PartialEq)]
enum ChatListAtStart {
  /// Nobody asked yet: the first ask gets the list the last pass kept, if there is one.
  NotAsked,
  /// The kept list was handed out: a pass runs once the thread has nothing else to do.
  Kept(Vec<ConversationItem>),
  /// A pass ran.
  Passed,
}

/// The chat list as a pass kept it.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct KeptChatList {
  items: Vec<ConversationItem>,
}

impl ReadAccount {
  pub(crate) fn parts(&mut self) -> (&CoreChatBackend<Store>, &mut SnapshotCache) {
    (&self.backend, &mut self.snapshots)
  }
}

impl ReadQueue {
  pub(crate) fn start(
    lanes: ReadLanes,
    listener: Arc<dyn EventListener>,
    catch_up_focus: CatchUpFocus,
    engine: tokio_mpsc::WeakUnboundedSender<Job>,
    hold: &StoreHold,
  ) -> Result<Self, TeamCraftError> {
    let views = lanes.main.view_revisions();
    let act_jobs = spawn_lane(
      "teamcraft-actions",
      lanes.act,
      listener.clone(),
      catch_up_focus.clone(),
      engine.clone(),
      None,
      hold.clone(),
    )?;
    let cache_jobs = spawn_lane(
      "teamcraft-caches",
      lanes.cache,
      listener.clone(),
      catch_up_focus.clone(),
      engine.clone(),
      None,
      hold.clone(),
    )?;
    let cache_writes = Arc::new(CacheWrites::new(cache_jobs.clone()));
    let jobs = spawn_lane(
      "teamcraft-reads",
      lanes.main,
      listener.clone(),
      catch_up_focus.clone(),
      engine.clone(),
      Some(cache_writes.clone()),
      hold.clone(),
    )?;
    let query_jobs = spawn_lane(
      "teamcraft-queries",
      lanes.query,
      listener,
      catch_up_focus,
      engine,
      Some(cache_writes),
      hold.clone(),
    )?;
    Ok(Self {
      jobs,
      query_jobs,
      act_jobs,
      cache_jobs,
      conversations: Arc::new(SharedRead::new()),
      views,
    })
  }

  /// The numbers of what each conversation's screen reads; asking never waits for a thread.
  pub(crate) fn views(&self) -> &ViewRevisions {
    &self.views
  }

  /// Runs `job` on the read thread and waits for its result. Skipped when the caller gave up
  /// before it started.
  pub(crate) async fn read<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    let answer = self.queue(Lane::Main, WhenCallerGone::Skip, job)?;
    answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// [`Self::read`] on the open chat's thread: what opening a chat or scrolling it reads, which
  /// doesn't wait behind the other reads (issue #1583).
  pub(crate) async fn query<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    let answer = self.queue(Lane::Query, WhenCallerGone::Skip, job)?;
    answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// The chat list ([`Reads::conversations`]): one pass for everyone who asks while one waits.
  /// Each change notification makes several screens ask at once, and a pass reads every
  /// conversation, so separate passes kept the thread busy and opening a chat waited (#1466).
  pub(crate) async fn conversations(&self) -> Result<Vec<ConversationItem>, TeamCraftError> {
    let answer = self.share(&self.conversations, |reads: &mut Reads| reads.chat_list())?;
    answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// [`Self::read`] for a read that runs in slices: between two, the reads queued meanwhile run
  /// (issue #1819). Skipped from the next slice on once the caller is gone.
  pub(crate) async fn read_sliced<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Clone + Send + 'static,
    F: FnOnce(&mut Reads) -> Slice<R> + Send + 'static,
  {
    let (reply, answer) = oneshot::channel();
    self.queue_slice(
      std::any::type_name::<F>(),
      SliceCallers::Given(vec![reply]),
      Box::new(job),
    )?;
    answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// Runs an action's local half on the actions' thread and hands what it queued to the engine, in
  /// the order of the actions; answers once the local half committed. It waits there for the
  /// store's write lock, and the reads don't wait with it (issue #1756). It doesn't wait for the
  /// engine (issue #2530): a sent message is in the outbox once committed, and the composer waited
  /// behind the sync loop and the client's opening for seconds, offline for the outbox's flush.
  /// What the engine makes of the queued commands fails like a queued command of the sync loop:
  /// in [`crate::command_failures`], and on the message itself for a send.
  pub(crate) async fn act<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    let answer = self.queue_then(
      Lane::Act,
      WhenCallerGone::Run,
      move |reads| {
        // One group of writes: what the action reads comes from the writing connection and nothing
        // else commits in between, so a change it makes to a record can't undo the engine's.
        let store = reads.store.clone();
        write_group(&store, || job(reads))
      },
      // Once the store is let go (issue #2225): handing on what the action queued tells the app,
      // and the action held the writer for as long as that took.
      |reads, value| reads.dispatch().map(|()| value),
    )?;
    answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// Hands a command that touches nothing in the store (a read marker) to the engine, in the order
  /// of the actions, and answers once it is queued there: the caller never waits for the engine,
  /// which may be busy with the network for as long as a dead connection takes to notice, nor for
  /// the store's write lock. The engine sends it when it can, and handles a failure there as it
  /// does every queued command's; it is not this call's error.
  pub(crate) async fn command<F>(&self, job: F) -> Result<(), TeamCraftError>
  where
    F: FnOnce(&mut Reads) -> Result<(), TeamCraftError> + Send + 'static,
  {
    let answer = self.queue_job(
      Lane::Act,
      WhenCallerGone::Run,
      std::any::type_name::<F>(),
      move |reads| {
        job(reads)?;
        // Queued with the engine; what it makes of it is not waited for (see above).
        reads.dispatch()
      },
    )?;
    answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// Runs a local write that leaves nothing for the client (a setting the store keeps) on the
  /// actions' thread, in one group, and answers once it committed. Unlike [`Self::act`] it doesn't
  /// wait for the engine, which may be busy for seconds with the client's opening or a catch-up
  /// (issue #2225: "Engine lane blocked" for a setting the engine only wrote to the store).
  pub(crate) async fn keep<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    let answer = self.queue(Lane::Act, WhenCallerGone::Run, move |reads| {
      let store = reads.store.clone();
      write_group(&store, || job(reads))
    })?;
    answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// Ends the thread and returns once it let go of the store. Reads from then on get
  /// [`TeamCraftError::EngineStopped`].
  pub(crate) fn close(&self) {
    let (closed, is_closed) = mpsc::channel();
    let query_closed = closed.clone();
    let act_closed = closed.clone();
    let cache_closed = closed.clone();
    self.post(move |reads| reads.maybe_closing = Some(closed));
    self.post_to(Lane::Query, move |reads| reads.maybe_closing = Some(query_closed));
    self.post_to(Lane::Act, move |reads| reads.maybe_closing = Some(act_closed));
    self.post_to(Lane::Cache, move |reads| reads.maybe_closing = Some(cache_closed));
    // Ends once every thread answered or ended: an error means every sender is gone, which is
    // what this waits for.
    while is_closed.recv().is_ok() {}
  }

  /// The account the store holds: from now on the app can read. A new account starts over.
  pub(crate) fn know_account(&self, user: UserId, identity_fingerprint: String) {
    self.post_all(move |reads| {
      let is_known = reads
        .maybe_account
        .as_ref()
        .is_some_and(|account| account.backend.me().id == user);
      if let (true, Some(account)) = (is_known, reads.maybe_account.as_mut()) {
        account.identity_fingerprint = identity_fingerprint.clone();
        return;
      }
      // The apps show no message count or last activity of the snapshot: their counts never read
      // history older than the read position (issue #1466).
      let mut backend = CoreChatBackend::new(reads.store.clone(), user, Box::new(SystemClock))
        .with_entry_need(EntryNeed::Unread);
      if let Some(cache_writes) = reads.maybe_cache_writes.clone() {
        backend = backend.with_tally_keeper(Box::new(move |tallies| cache_writes.keep_tallies(tallies)));
      }
      reads.maybe_account = Some(ReadAccount {
        backend,
        snapshots: SnapshotCache::new(u64::try_from(SystemClock.now_ms()).unwrap_or_default()),
        identity_fingerprint: identity_fingerprint.clone(),
        chat_list: ChatListAtStart::NotAsked,
        maybe_kept: None,
        maybe_kept_at: None,
        maybe_idle_pass: None,
        slice_limit: SliceLimit::default(),
      });
    });
  }

  /// Typing, who has a page of notes open, and transfers come from the client once it is open,
  /// and from its successor when it is reopened; what the backend keeps stays.
  pub(crate) fn follow_client(
    &self,
    typing: TypingState,
    canvas_presence: CanvasPresenceState,
    transfers: Transfers,
  ) {
    self.post_all(move |reads| {
      if let Some(account) = reads.maybe_account.take() {
        reads.maybe_account = Some(ReadAccount {
          backend: account
            .backend
            .with_typing(typing.clone())
            .with_canvas_presence(canvas_presence.clone())
            .with_transfers(transfers.clone()),
          ..account
        });
      }
    });
  }

  /// The open link requests come from the client's shared list (issue #1900).
  pub(crate) fn follow_link_requests(&self, list: LinkRequestList) {
    self.post_all(move |reads| reads.link_requests = list.clone());
  }

  /// Queues `job` and answers where its result will arrive; queued at once, before anyone awaits.
  fn queue<R, F>(
    &self,
    lane: Lane,
    when_gone: WhenCallerGone,
    job: F,
  ) -> Result<oneshot::Receiver<Result<R, TeamCraftError>>, TeamCraftError>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    self.queue_then(lane, when_gone, job, |_, value| Ok(value))
  }

  /// [`Self::queue`], then `after` with the job's result once the job let go of the store, still on
  /// the job's thread and as part of the job.
  fn queue_then<T, R, F, A>(
    &self,
    lane: Lane,
    when_gone: WhenCallerGone,
    job: F,
    after: A,
  ) -> Result<oneshot::Receiver<Result<R, TeamCraftError>>, TeamCraftError>
  where
    T: Send + 'static,
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<T, TeamCraftError> + Send + 'static,
    A: FnOnce(&mut Reads, T) -> Result<R, TeamCraftError> + Send + 'static,
  {
    self.queue_job(lane, when_gone, std::any::type_name::<F>(), move |reads| {
      reads.together(job).and_then(|value| after(reads, value))
    })
  }

  /// Queues `run` on `lane` as the job `name`, timed and logged like every job, and answers where
  /// its result will arrive.
  fn queue_job<R>(
    &self,
    lane: Lane,
    when_gone: WhenCallerGone,
    name: &'static str,
    run: impl FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  ) -> Result<oneshot::Receiver<Result<R, TeamCraftError>>, TeamCraftError>
  where
    R: Send + 'static,
  {
    let (reply, answer) = oneshot::channel();
    let queued = Instant::now();
    let timing = lane.timing(name);
    let boxed: ReadJob = Box::new(move |reads| {
      if when_gone == WhenCallerGone::Skip && reply.is_closed() {
        timing.skip();
        return;
      }
      let span = timing.span();
      let running = timing.start();
      let clock = JobClock::start();
      let result = span.in_scope(|| run(reads));
      logging::slow_read(name, clock.started() - queued, clock.ran());
      running.done();
      // The caller may have given up waiting meanwhile (cancelled coroutine); nothing to tell it.
      let _ = reply.send(result);
    });
    self.send_to(lane, boxed)?;
    Ok(answer)
  }

  /// Joins `shared`'s waiting pass, or queues one running `job`, and answers where the result will
  /// arrive. The pass runs once for all its callers that still wait when it starts, and not at all
  /// when none do.
  fn share<R, F>(
    &self,
    shared: &Arc<SharedRead<R>>,
    job: F,
  ) -> Result<oneshot::Receiver<Result<R, TeamCraftError>>, TeamCraftError>
  where
    R: Clone + Send + 'static,
    F: FnOnce(&mut Reads) -> Slice<R> + Send + 'static,
  {
    let (reply, answer) = oneshot::channel();
    if let Joined::Waiting = shared.join(reply) {
      return Ok(answer);
    }
    let callers = SliceCallers::Shared(shared.clone());
    if let Err(error) = self.queue_slice(std::any::type_name::<F>(), callers, Box::new(job)) {
      // The pass will never run: its callers (this one, and any that joined meanwhile) hear so.
      for caller in shared.start() {
        let _ = caller.send(Err(TeamCraftError::EngineStopped));
      }
      return Err(error);
    }
    Ok(answer)
  }

  /// Queues a slice of a read for `callers`. A slice that isn't the last queues the next behind
  /// the reads that wait by then (issue #1819); once no caller waits, the rest is skipped.
  fn queue_slice<R>(
    &self,
    name: &'static str,
    callers: SliceCallers<R>,
    job: SliceJob<R>,
  ) -> Result<(), TeamCraftError>
  where
    R: Clone + Send + 'static,
  {
    let queued = Instant::now();
    let timing = perf_jobs::queued(PerfJobKind::ReadQueue, name);
    let queue = self.clone();
    let boxed: ReadJob = Box::new(move |reads| {
      let callers = callers.waiting();
      if callers.is_empty() {
        timing.skip();
        return;
      }
      let span = timing.span();
      let running = timing.start();
      let clock = JobClock::start();
      let slice = span.in_scope(|| reads.slice(job));
      logging::slow_read(name, clock.started() - queued, clock.ran());
      running.done();
      match slice {
        Slice::Done(result) => {
          for caller in callers {
            // A caller may have given up waiting meanwhile; nothing to tell it then.
            let _ = caller.send(result.clone());
          }
        },
        // A queue that is closing drops the callers with the job: they hear the engine stopped.
        Slice::More(next) => {
          let _ = queue.queue_slice(name, SliceCallers::Given(callers), next);
        },
      }
    });
    self.send_to(Lane::Main, boxed)
  }

  fn post(&self, job: impl FnOnce(&mut Reads) + Send + 'static) {
    self.post_to(Lane::Main, job);
  }

  /// Queues `job` on `lane` without an answer, timed like every job (issue #2530): one that held
  /// the thread is named by what waited behind it, not `unknown`.
  fn post_to<F: FnOnce(&mut Reads) + Send + 'static>(&self, lane: Lane, job: F) {
    // Refused only by a thread that ended, which has nobody left to tell.
    let _ = self
      .lane(lane)
      .send(timed(lane.timing(std::any::type_name::<F>()), job));
  }

  /// Runs `job` on every thread: what each keeps of the account.
  fn post_all(&self, job: impl Fn(&mut Reads) + Clone + Send + 'static) {
    self.post_to(Lane::Query, job.clone());
    self.post_to(Lane::Act, job.clone());
    self.post_to(Lane::Main, job);
  }

  fn send_to(&self, lane: Lane, job: ReadJob) -> Result<(), TeamCraftError> {
    self
      .lane(lane)
      .send(job)
      .map_err(|_| TeamCraftError::EngineStopped)
  }

  fn lane(&self, lane: Lane) -> &mpsc::Sender<ReadJob> {
    match lane {
      Lane::Main => &self.jobs,
      Lane::Query => &self.query_jobs,
      Lane::Act => &self.act_jobs,
      Lane::Cache => &self.cache_jobs,
    }
  }
}

impl Lane {
  /// A job named `name` joins this thread's queue.
  fn timing(self, name: &'static str) -> perf_jobs::Queued {
    match self {
      Self::Query => perf_jobs::queued_for_query(name),
      Self::Act => perf_jobs::queued_for_action(name),
      Self::Cache => perf_jobs::queued_for_cache(name),
      Self::Main => perf_jobs::queued(PerfJobKind::ReadQueue, name),
    }
  }
}

/// `job` as a job of its thread, timed from `timing` on.
fn timed(timing: perf_jobs::Queued, job: impl FnOnce(&mut Reads) + Send + 'static) -> ReadJob {
  Box::new(move |reads| {
    let span = timing.span();
    let running = timing.start();
    span.in_scope(|| job(reads));
    running.done();
  })
}

/// Whether a slice that started at `started` ran its time ([`SliceLimit::max_ms`]).
fn is_slice_over(started: Instant, limit: SliceLimit) -> bool {
  let max = Duration::from_millis(u64::try_from(limit.max_ms).unwrap_or(0));
  started.elapsed() >= max
}

/// The chat list the last pass kept; `None` without one, or one this version doesn't read.
fn kept_chat_list(store: &Store) -> Option<Vec<ConversationItem>> {
  match records::get_json::<KeptChatList>(store, Table::Account, KEPT_CHAT_LIST_KEY) {
    Ok(maybe_kept) => maybe_kept.map(|kept| kept.items),
    Err(error) => {
      tracing::debug!(%error, "the kept chat list does not read; a pass builds it");
      None
    },
  }
}

/// Starts a read thread on `store` and answers its queue. The thread keeps `hold` until it let go
/// of the store.
fn spawn_lane(
  name: &str,
  store: Store,
  listener: Arc<dyn EventListener>,
  catch_up_focus: CatchUpFocus,
  engine: tokio_mpsc::WeakUnboundedSender<Job>,
  maybe_cache_writes: Option<Arc<CacheWrites>>,
  hold: StoreHold,
) -> Result<mpsc::Sender<ReadJob>, TeamCraftError> {
  let (queue, jobs) = mpsc::channel::<ReadJob>();
  std::thread::Builder::new()
    .name(name.into())
    .stack_size(crate::engine::THREAD_STACK_BYTES)
    .spawn(move || {
      // Declared first, so it is dropped last, after the store.
      let _store_hold = hold.enter();
      let mut reads = Reads {
        store,
        listener,
        catch_up_focus,
        engine,
        maybe_account: None,
        link_requests: LinkRequestList::default(),
        maybe_closing: None,
        maybe_cache_writes,
        canvas_pacers: crate::canvas::PagePacers::default(),
        canvas_editors: crate::canvas_edit::CanvasEditors::default(),
      };
      loop {
        let job = match jobs.try_recv() {
          Ok(job) => job,
          Err(TryRecvError::Empty) if reads.is_idle_work_due() => {
            // Timed like a job (issue #2225): a read that arrives meanwhile waits for it, and the
            // report names it instead of an `unknown` blocker.
            let timing = perf_jobs::queued(PerfJobKind::ReadQueue, IDLE_CHAT_LIST_JOB);
            let span = timing.span();
            let running = timing.start();
            // Like a job's, a panic here leaves the thread working.
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| span.in_scope(|| reads.when_idle())));
            running.done();
            continue;
          },
          Err(TryRecvError::Empty) => match jobs.recv() {
            Ok(job) => job,
            Err(_) => break,
          },
          Err(TryRecvError::Disconnected) => break,
        };
        // The panic log names it (logging.rs), and the caller's answer is gone: the next read
        // still works instead of every read of a dead thread failing.
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| job(&mut reads)));
        reads.hand_on_queued();
        if reads.maybe_closing.is_some() {
          break;
        }
      }
      let maybe_closing = reads.maybe_closing.take();
      drop(reads);
      if let Some(closed) = maybe_closing {
        // Whoever waits may be gone; the store is closed either way.
        let _ = closed.send(());
      }
    })
    .map_err(|error| TeamCraftError::Core(error.to_string()))?;
  Ok(queue)
}

impl CacheWrites {
  fn new(cache_jobs: mpsc::Sender<ReadJob>) -> Self {
    Self {
      pending: Mutex::new(PendingCache::default()),
      cache_jobs,
    }
  }

  /// Tallies a read counted: written with what else waits, newer ones over older.
  fn keep_tallies(self: &Arc<Self>, tallies: CountedTallies) {
    let mut pending = self.lock();
    pending.tallies.add_newer(tallies);
    self.queue_write(&mut pending);
  }

  /// The chat list for the next start: the newest one wins.
  fn keep_chat_list(self: &Arc<Self>, kept: KeptChatList) {
    let mut pending = self.lock();
    pending.maybe_chat_list = Some(kept);
    self.queue_write(&mut pending);
  }

  /// A notification's record the store caught up with: dropped with what else waits.
  fn forget_notification(self: &Arc<Self>, conversation: ConversationId) {
    let mut pending = self.lock();
    pending.caught_up_notifications.insert(conversation);
    self.queue_write(&mut pending);
  }

  /// Queues the write on the cache thread unless one is queued already.
  fn queue_write(self: &Arc<Self>, pending: &mut PendingCache) {
    if pending.is_queued {
      return;
    }
    let cache_writes = Arc::clone(self);
    let job = timed(Lane::Cache.timing(KEEP_CACHES_JOB), move |reads: &mut Reads| {
      cache_writes.write(&reads.store);
    });
    // Refused only once the cache thread ended: nothing writes any more, and a cache may be lost.
    pending.is_queued = self.cache_jobs.send(job).is_ok();
  }

  /// On the cache thread: writes what waits, in one group. A failure is logged and dropped: it is
  /// a cache, and the reads count again what isn't there.
  fn write(&self, store: &Store) {
    let taken = std::mem::take(&mut *self.lock());
    let written = write_group(store, || -> Result<(), TeamCraftError> {
      taken.tallies.write(store)?;
      if let Some(kept) = &taken.maybe_chat_list {
        records::put_json(store, Table::Account, KEPT_CHAT_LIST_KEY, kept)?;
      }
      for conversation in &taken.caught_up_notifications {
        notified::forget_caught_up(store, *conversation)?;
      }
      Ok(())
    });
    if let Err(error) = written {
      tracing::debug!(%error, tallies = taken.tallies.len(), "could not keep the read threads' caches");
    }
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, PendingCache> {
    // Invariant-free data: at worst a cache is lost and counted again.
    self.pending.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

impl ChatListRun {
  /// The items: spaces in ID order, then the direct messages, the store's order within each.
  fn into_items(self) -> Vec<ConversationItem> {
    let mut items = self.items;
    items.sort_by_key(|(maybe_space, _)| (maybe_space.is_none(), *maybe_space));
    items.into_iter().map(|(_, item)| item).collect()
  }
}

impl<R> SliceCallers<R> {
  /// The callers that still wait.
  fn waiting(self) -> Vec<Reply<R>> {
    match self {
      Self::Shared(shared) => shared.start(),
      Self::Given(mut callers) => {
        callers.retain(|caller| !caller.is_closed());
        callers
      },
    }
  }
}

impl<R> SharedRead<R> {
  fn new() -> Self {
    Self {
      maybe_waiting: Mutex::new(None),
    }
  }

  /// Adds a caller to the waiting pass, or starts the list of a new one.
  fn join(&self, reply: Reply<R>) -> Joined {
    let mut maybe_waiting = self.maybe_waiting.lock().unwrap_or_else(PoisonError::into_inner);
    match maybe_waiting.as_mut() {
      Some(callers) => {
        callers.push(reply);
        Joined::Waiting
      },
      None => {
        *maybe_waiting = Some(vec![reply]);
        Joined::First
      },
    }
  }

  /// The pass starts: its callers that still wait. Who asks from now on queues the next pass.
  fn start(&self) -> Vec<Reply<R>> {
    let mut callers = self
      .maybe_waiting
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .take()
      .unwrap_or_default();
    callers.retain(|caller| !caller.is_closed());
    callers
  }
}

impl Reads {
  /// Runs `job` as one look at the store ([`read_together`]): the engine's writes can't slip in
  /// between its reads, each a wait of its own, and the disk is checked once (issue #1466).
  fn together<R>(
    &mut self,
    job: impl FnOnce(&mut Self) -> Result<R, TeamCraftError>,
  ) -> Result<R, TeamCraftError> {
    let store = self.store.clone();
    read_together(&store, || job(self))
  }

  /// Runs one slice of a sliced read as one look at the store, like [`Self::together`].
  fn slice<R>(&mut self, job: SliceJob<R>) -> Slice<R> {
    let store = self.store.clone();
    read_together(&store, || Ok::<_, TeamCraftError>(job(self)))
      .unwrap_or_else(|error| Slice::Done(Err(error)))
  }

  /// The app's first question on every start: answered from what the store says, without waiting
  /// for the client. `None`: this device isn't set up, which takes the engine and maybe the server.
  pub(crate) fn ready_account(&self) -> Option<AccountState> {
    let account = self.maybe_account.as_ref()?;
    let me = account.backend.me();
    Some(AccountState::Ready {
      user_id: me.id.to_string(),
      display_name: me.display_name,
      identity_fingerprint: account.identity_fingerprint.clone(),
    })
  }

  /// The link requests still open, read from the list the client shares.
  pub(crate) fn link_requests(&self) -> Vec<LinkRequestItem> {
    crate::engine::open_link_requests(&self.link_requests)
  }

  pub(crate) fn backend(&self) -> Result<&CoreChatBackend<Store>, TeamCraftError> {
    self
      .maybe_account
      .as_ref()
      .map(|account| &account.backend)
      .ok_or(TeamCraftError::NotEnrolled)
  }

  pub(crate) fn identity_fingerprint(&self) -> Result<String, TeamCraftError> {
    self
      .maybe_account
      .as_ref()
      .map(|account| account.identity_fingerprint.clone())
      .ok_or(TeamCraftError::NotEnrolled)
  }

  pub(crate) fn account_mut(&mut self) -> Result<&mut ReadAccount, TeamCraftError> {
    self.maybe_account.as_mut().ok_or(TeamCraftError::NotEnrolled)
  }

  pub(crate) fn focus(&self, conversation: ConversationId) {
    self.catch_up_focus.set(conversation);
  }

  /// Tells the app what an action wrote locally, before the server hears of it, and queues the
  /// rest for the client on the engine thread. Nobody waits for the engine to run it
  /// ([`crate::engine::Engine::run_dispatched`]).
  fn dispatch(&self) -> Result<(), TeamCraftError> {
    let commands = self.backend()?.drain_commands();
    self.listener.on_change();
    let engine = self.engine.upgrade().ok_or(TeamCraftError::EngineStopped)?;
    let job = posted_job("run_dispatched", move |engine| {
      Box::pin(engine.run_dispatched(commands))
    });
    engine.send(job).map_err(|_| TeamCraftError::EngineStopped)
  }

  /// Hands the commands a read queued to the engine (issue #2643): a calendar read keeps the zone
  /// it was asked in, or asks the server for free/busy, and the read threads never write. An
  /// action hands on its own at once ([`Self::dispatch`]); this is for every other job, and tells
  /// the app nothing, since nothing was written yet.
  fn hand_on_queued(&self) {
    let Some(account) = &self.maybe_account else {
      return;
    };
    let commands = account.backend.drain_commands();
    if commands.is_empty() {
      return;
    }
    let maybe_sent = self.engine.upgrade().map(|engine| {
      let job = posted_job("run_dispatched", move |engine| {
        Box::pin(engine.run_dispatched(commands))
      });
      engine.send(job)
    });
    if !matches!(maybe_sent, Some(Ok(()))) {
      // The engine stopped: the next read in a new one queues them again.
      tracing::debug!("the engine is gone; commands a read queued are dropped");
    }
  }

  /// The chat list the app shows ([`ReadQueue::conversations`]). The first ask after the start
  /// gets the list the last pass kept, one record (issue #1758); the pass follows once nothing else
  /// waits ([`Self::when_idle`]). Every other ask is a pass, a slice at a time (issue #1819), which
  /// keeps its list now and then.
  pub(crate) fn chat_list(&mut self) -> Slice<Vec<ConversationItem>> {
    let Some(account) = self.maybe_account.as_mut() else {
      return Slice::Done(Err(TeamCraftError::NotEnrolled));
    };
    if account.chat_list == ChatListAtStart::NotAsked
      && let Some(kept) = kept_chat_list(&self.store)
    {
      account.chat_list = ChatListAtStart::Kept(kept.clone());
      account.maybe_kept = Some(kept.clone());
      return Slice::Done(Ok(kept));
    }
    // This pass answers the app, which asked for it: the one after the start has nothing to add.
    account.maybe_idle_pass = None;
    let limit = account.slice_limit;
    // Beginning reads every conversation's record: a job of its own, not one with a slice on top.
    match self.begin_chat_list(limit) {
      Ok(run) => Slice::More(Box::new(move |reads: &mut Reads| reads.chat_list_slice(run))),
      Err(error) => Slice::Done(Err(error)),
    }
  }

  /// The next slice of an asked pass; the last one hands out the list.
  fn chat_list_slice(&mut self, mut run: ChatListRun) -> Slice<Vec<ConversationItem>> {
    if let Err(error) = self.continue_chat_list(&mut run) {
      return Slice::Done(Err(error));
    }
    if !run.pass.is_done() {
      return Slice::More(Box::new(move |reads: &mut Reads| reads.chat_list_slice(run)));
    }
    Slice::Done(self.finish_chat_list(run))
  }

  /// Whether [`Self::when_idle`] has something to do.
  fn is_idle_work_due(&self) -> bool {
    self
      .maybe_account
      .as_ref()
      .is_some_and(|account| matches!(account.chat_list, ChatListAtStart::Kept(_)))
  }

  /// Work for when no job waits: the pass after a start that showed the kept chat list, a slice per
  /// call (issue #1819), which tells the app if the list is another now.
  fn when_idle(&mut self) {
    let Some(account) = self.maybe_account.as_mut() else {
      return;
    };
    let limit = account.slice_limit;
    let maybe_run = account.maybe_idle_pass.take();
    // Beginning is a call of its own, like a slice: it reads every conversation's record.
    let step = self.together(|reads| match maybe_run {
      Some(mut run) => {
        reads.continue_chat_list(&mut run)?;
        Ok(run)
      },
      None => reads.begin_chat_list(limit),
    });
    let run = match step {
      Ok(run) => run,
      Err(error) => {
        // The app asks again on the next change, and that ask is a pass.
        tracing::warn!(%error, "the chat list after the start could not be read");
        if let Some(account) = self.maybe_account.as_mut() {
          account.chat_list = ChatListAtStart::Passed;
        }
        return;
      },
    };
    let Some(account) = self.maybe_account.as_mut() else {
      return;
    };
    if !run.pass.is_done() {
      account.maybe_idle_pass = Some(run);
      return;
    }
    let ChatListAtStart::Kept(shown) = std::mem::replace(&mut account.chat_list, ChatListAtStart::Passed)
    else {
      return;
    };
    match self.finish_chat_list(run) {
      Ok(items) if items != shown => self.listener.on_change(),
      Ok(_) => {},
      Err(error) => tracing::warn!(%error, "the chat list after the start could not be kept"),
    }
  }

  /// Starts a chat list pass: the spaces and what every entry shares, no entry yet.
  fn begin_chat_list(&self, limit: SliceLimit) -> Result<ChatListRun, TeamCraftError> {
    let pass = self.backend()?.begin_list_pass(limit);
    let spaces = pass
      .spaces()
      .iter()
      .map(|space| (space.id, (space.name.clone(), space.maybe_image_version.clone())))
      .collect();
    Ok(ChatListRun {
      pass,
      spaces,
      items: Vec::new(),
    })
  }

  /// Builds the next slice of `run`'s entries and turns them into the app's items.
  fn continue_chat_list(&self, run: &mut ChatListRun) -> Result<(), TeamCraftError> {
    let backend = self.backend()?;
    backend.continue_list_pass(&mut run.pass);
    let me = backend.me();
    for conversation in run.pass.take_listed() {
      let maybe_peer = direct_peer(backend, &conversation, me.id);
      let maybe_space = conversation.maybe_space;
      let (maybe_space_name, maybe_space_image_version) = maybe_space
        .and_then(|space| run.spaces.get(&space).cloned())
        .map_or((None, None), |(name, version)| (Some(name), version));
      let item = ConversationItem {
        maybe_space_image_version,
        ..ConversationItem::from_view(conversation, maybe_space_name, maybe_peer, me.is_guest)
      };
      run.items.push((maybe_space, item));
    }
    Ok(())
  }

  /// The list of a finished pass ([`ChatListRun::into_items`]). Keeps it for the next start when
  /// it changed, now and then.
  fn finish_chat_list(&mut self, run: ChatListRun) -> Result<Vec<ConversationItem>, TeamCraftError> {
    let items = run.into_items();
    let store = self.store.clone();
    let maybe_cache_writes = self.maybe_cache_writes.clone();
    let account = self.maybe_account.as_mut().ok_or(TeamCraftError::NotEnrolled)?;
    account.chat_list = ChatListAtStart::Passed;
    let is_due = account.maybe_kept.as_ref() != Some(&items)
      && account
        .maybe_kept_at
        .is_none_or(|kept_at| kept_at.elapsed() >= KEEP_CHAT_LIST_EVERY);
    if !is_due {
      return Ok(items);
    }
    account.maybe_kept = Some(items.clone());
    account.maybe_kept_at = Some(Instant::now());
    let kept = KeptChatList { items };
    match &maybe_cache_writes {
      // A read thread doesn't take the write lock (issue #1962).
      Some(cache_writes) => cache_writes.keep_chat_list(kept.clone()),
      None => {
        if let Err(error) = write_group(&store, || {
          records::put_json(&store, Table::Account, KEPT_CHAT_LIST_KEY, &kept)
        }) {
          tracing::debug!(%error, "could not keep the chat list");
        }
      },
    }
    Ok(kept.items)
  }

  /// The entries of the conversations named in `ids`, as the chat list shows them, in that order:
  /// what a screen or the widget needs of a few conversations, without a pass over all of them.
  /// IDs that aren't a conversation this device lists are left out.
  pub(crate) fn conversation_items(&self, ids: &[String]) -> Result<Vec<ConversationItem>, TeamCraftError> {
    let backend = self.backend()?;
    let me = backend.me();
    let items = ids
      .iter()
      .filter_map(|id| parse_id::<ConversationId>(id).ok())
      .filter_map(|id| backend.conversation(id))
      .map(|conversation| {
        let maybe_peer = direct_peer(backend, &conversation, me.id);
        let maybe_space = conversation
          .maybe_space
          .and_then(|space| backend.space_record(space));
        let maybe_space_image_version = maybe_space
          .as_ref()
          .and_then(|space| space.maybe_image.as_ref())
          .map(|image| image.version.clone());
        ConversationItem {
          maybe_space_image_version,
          ..ConversationItem::from_view(
            conversation,
            maybe_space.map(|space| space.name),
            maybe_peer,
            me.is_guest,
          )
        }
      })
      .collect();
    Ok(items)
  }

  /// Where a share from another app can go ([`share_targets`]), each with its last activity, a
  /// slice at a time: the chat list's entries, by a pass of its own (neither kept nor the app's
  /// list: the start's state stays as it is), then each target's newest rows. In one job that
  /// held the main read lane for 1.5 s on a phone (1.0.54), with 23 reads of the chat list and
  /// the badges waiting behind it.
  pub(crate) fn share_targets(&mut self) -> Slice<Vec<ConversationItem>> {
    let limit = match self.maybe_account.as_ref() {
      Some(account) => account.slice_limit,
      None => return Slice::Done(Err(TeamCraftError::NotEnrolled)),
    };
    // Beginning reads every conversation's record: a slice of its own, as for the chat list.
    match self.begin_chat_list(limit) {
      Ok(run) => Slice::More(Box::new(move |reads: &mut Reads| reads.share_targets_list(run))),
      Err(error) => Slice::Done(Err(error)),
    }
  }

  /// The next slice of the share targets' chat list pass; the last one goes on with their activity.
  fn share_targets_list(&mut self, mut run: ChatListRun) -> Slice<Vec<ConversationItem>> {
    if let Err(error) = self.continue_chat_list(&mut run) {
      return Slice::Done(Err(error));
    }
    if !run.pass.is_done() {
      return Slice::More(Box::new(move |reads: &mut Reads| reads.share_targets_list(run)));
    }
    let remaining = run
      .into_items()
      .into_iter()
      .filter(|item| item.can_post)
      .collect();
    Slice::More(Box::new(move |reads: &mut Reads| {
      reads.share_targets_activity(remaining, Vec::new())
    }))
  }

  /// The last activity of the next slice of `remaining` targets, onto `done`; the last slice
  /// orders them.
  fn share_targets_activity(
    &mut self,
    mut remaining: std::collections::VecDeque<ConversationItem>,
    mut done: Vec<ConversationItem>,
  ) -> Slice<Vec<ConversationItem>> {
    let limit = match self.maybe_account.as_ref() {
      Some(account) => account.slice_limit,
      None => return Slice::Done(Err(TeamCraftError::NotEnrolled)),
    };
    let backend = match self.backend() {
      Ok(backend) => backend,
      Err(error) => return Slice::Done(Err(error)),
    };
    let started = Instant::now();
    let mut read = 0;
    while let Some(item) = remaining.pop_front() {
      let maybe_last_activity_ms = parse_id::<ConversationId>(&item.id)
        .ok()
        .and_then(|id| last_readable_at(backend, id));
      done.push(ConversationItem {
        maybe_last_activity_ms,
        ..item
      });
      read += 1;
      if read >= limit.max_entries || is_slice_over(started, limit) {
        break;
      }
    }
    if remaining.is_empty() {
      return Slice::Done(Ok(share_targets(done)));
    }
    Slice::More(Box::new(move |reads: &mut Reads| {
      reads.share_targets_activity(remaining, done)
    }))
  }

  pub(crate) fn first_sync(&self) -> Result<Option<FirstSyncItem>, TeamCraftError> {
    Ok(self.backend()?.first_sync().map(|progress| FirstSyncItem {
      stage: match progress.stage {
        FirstSyncStage::Newest => FirstSyncStageItem::Newest,
        FirstSyncStage::Older => FirstSyncStageItem::Older,
      },
      done: u32::try_from(progress.done).unwrap_or(u32::MAX),
      total: u32::try_from(progress.total).unwrap_or(u32::MAX),
      maybe_fraction: progress.maybe_fraction,
    }))
  }

  pub(crate) fn key_catch_up(&self) -> Result<Option<KeyCatchUpItem>, TeamCraftError> {
    Ok(self.backend()?.key_catch_up().map(|progress| KeyCatchUpItem {
      caught_up: u32::try_from(progress.caught_up).unwrap_or(u32::MAX),
      total: u32::try_from(progress.total).unwrap_or(u32::MAX),
    }))
  }

  /// [`crate::TeamCraft::chat_previews`], a slice at a time (issue #1819), as JSON
  /// ([`ChatPreviews`], #1876): each preview reads a conversation's newest rows, 2.8 s for 77
  /// conversations on a phone while a catch-up wrote. IDs that aren't conversation IDs are skipped,
  /// so one bad entry doesn't cost the list all its previews.
  pub(crate) fn chat_previews(
    &mut self,
    mut remaining: std::collections::VecDeque<String>,
    mut messages: Vec<MessageView>,
  ) -> Slice<String> {
    let limit = match self.maybe_account.as_ref() {
      Some(account) => account.slice_limit,
      None => return Slice::Done(Err(TeamCraftError::NotEnrolled)),
    };
    let backend = match self.backend() {
      Ok(backend) => backend,
      Err(error) => return Slice::Done(Err(error)),
    };
    let started = Instant::now();
    let mut done = 0;
    while let Some(id) = remaining.pop_front() {
      if let Some(message) = parse_id::<ConversationId>(&id)
        .ok()
        .and_then(|conversation| preview_message(backend, conversation))
      {
        messages.push(message);
      }
      done += 1;
      if done >= limit.max_entries || is_slice_over(started, limit) {
        break;
      }
    }
    if remaining.is_empty() {
      let authors = known_authors(backend, &messages);
      return Slice::Done(crate::bridge::to_json(&ChatPreviews { messages, authors }));
    }
    Slice::More(Box::new(move |reads: &mut Reads| {
      reads.chat_previews(remaining, messages)
    }))
  }

  /// One slice of a read that answers from the snapshot (`answer`: the snapshot, the totals, the
  /// rows, the push badge): while the snapshot reads every entry (the first read of a process, or
  /// after everything changed) a slice of that read, which hands the thread back to the reads that
  /// queued meanwhile; once it is done, the answer. The conversation the app opened last (the
  /// catch-up's focus: a deep link, a notification) is read ahead of the rest. Takes the store's
  /// changes: `answer` passes none.
  pub(crate) fn snapshot_slice<R, F>(&mut self, answer: F) -> Slice<R>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    let changes = self.store.take_changes();
    let maybe_first = self.catch_up_focus.get();
    let account = match self.account_mut() {
      Ok(account) => account,
      Err(error) => return Slice::Done(Err(error)),
    };
    let limit = account.slice_limit;
    let (backend, snapshots) = account.parts();
    match snapshots.advance(backend, changes, maybe_first, limit) {
      SnapshotRead::More => Slice::More(Box::new(move |reads: &mut Reads| reads.snapshot_slice(answer))),
      SnapshotRead::Ready => Slice::Done(answer(self)),
    }
  }

  pub(crate) fn send_message(
    &self,
    conversation_id: String,
    maybe_thread_id: Option<String>,
    body: String,
  ) -> Result<(), TeamCraftError> {
    let conversation: ConversationId = parse_id(&conversation_id)?;
    let maybe_thread: Option<ThreadId> = maybe_thread_id.as_deref().map(parse_id).transpose()?;
    if body.trim().is_empty() {
      return Err(TeamCraftError::InvalidInput("empty message".into()));
    }
    self.backend()?.post_message(conversation, maybe_thread, &body);
    Ok(())
  }

  pub(crate) fn custom_emoji(
    &self,
    query: &str,
    limit: usize,
  ) -> Result<Vec<crate::custom_emoji::CustomEmojiItem>, TeamCraftError> {
    Ok(crate::custom_emoji::matching(
      &self.backend()?.custom_emoji(),
      query,
      limit,
    ))
  }

  pub(crate) fn want_custom_emoji(&self) -> Result<(), TeamCraftError> {
    self.backend()?.want_custom_emoji();
    Ok(())
  }

  pub(crate) fn custom_emoji_picture(&self, sha256: &str) -> Result<Option<Vec<u8>>, TeamCraftError> {
    let Some(hash) = crate::custom_emoji::parse_hash(sha256) else {
      return Ok(None);
    };
    Ok(self.backend()?.custom_emoji_picture(hash))
  }

  pub(crate) fn sticker_packs(&self) -> Result<Vec<crate::stickers::StickerPackItem>, TeamCraftError> {
    Ok(crate::stickers::items(&self.backend()?.sticker_packs()))
  }

  pub(crate) fn want_sticker_packs(&self) -> Result<(), TeamCraftError> {
    self.backend()?.want_sticker_packs();
    Ok(())
  }

  pub(crate) fn sticker_picture(&self, sha256: &str) -> Result<Option<Vec<u8>>, TeamCraftError> {
    let Some(hash) = crate::custom_emoji::parse_hash(sha256) else {
      return Ok(None);
    };
    Ok(self.backend()?.sticker_picture(hash))
  }

  pub(crate) fn send_sticker(
    &self,
    conversation_id: String,
    maybe_thread_id: Option<String>,
    pack: &str,
    name: &str,
    fallback: String,
  ) -> Result<(), TeamCraftError> {
    let conversation: ConversationId = parse_id(&conversation_id)?;
    let maybe_thread: Option<ThreadId> = maybe_thread_id.as_deref().map(parse_id).transpose()?;
    let backend = self.backend()?;
    let sticker = crate::stickers::reference(&backend.sticker_packs(), pack, name)
      .ok_or_else(|| TeamCraftError::InvalidInput("no such sticker".into()))?;
    if fallback.trim().is_empty() {
      return Err(TeamCraftError::InvalidInput("empty fallback".into()));
    }
    backend.post_sticker(conversation, maybe_thread, sticker, fallback);
    Ok(())
  }

  pub(crate) fn mark_read(&self, conversation_id: String) -> Result<(), TeamCraftError> {
    self.backend()?.mark_read(parse_id(&conversation_id)?);
    Ok(())
  }

  pub(crate) fn mark_read_notified(
    &self,
    conversation_id: String,
    message_id: String,
  ) -> Result<(), TeamCraftError> {
    self
      .backend()?
      .mark_read_notified(parse_id(&conversation_id)?, parse_id(&message_id)?);
    Ok(())
  }

  /// Whether the conversation's menu offers "Leave" (#1105). Channel roles are read afresh while
  /// they are not known, so a later ask has the last-admin answer.
  /// The poll limits in force (issue #2120).
  pub(crate) fn poll_limits(&self) -> Result<PollLimitsItem, TeamCraftError> {
    Ok(self.backend()?.poll_limits().into())
  }

  /// The motion limits in force (issue #2181).
  pub(crate) fn motion_limits(&self) -> Result<MotionLimitsItem, TeamCraftError> {
    let limits = self.backend()?.motion_limits();
    Ok(MotionLimitsItem {
      is_allowed: limits.is_allowed,
      max_bytes: limits.max_bytes,
    })
  }

  /// The groups the composer offers after `@` here: none without `use_group_mentions` (issue #206).
  pub(crate) fn mentionable_groups(
    &self,
    conversation_id: &str,
  ) -> Result<Vec<MentionableGroupItem>, TeamCraftError> {
    let backend = self.backend()?;
    let id = parse_id(conversation_id)?;
    Ok(backend.mentionable_groups(id).iter().map(Into::into).collect())
  }

  /// Who the group mentions in `body` would notify here, as sending would expand them.
  pub(crate) fn group_mention_reach(
    &self,
    conversation_id: &str,
    body: &str,
  ) -> Result<GroupMentionReachItem, TeamCraftError> {
    if !body.contains('@') {
      return Ok(GroupMentionReachItem::default());
    }
    let backend = self.backend()?;
    let id = parse_id(conversation_id)?;
    let reach = teamcraft_client_api::notify::group_mention_reach(body, &backend.mentionable_groups(id));
    Ok(GroupMentionReachItem {
      notified_count: u32::try_from(reach.notified.len()).unwrap_or(u32::MAX),
      outside_count: reach.outside_count,
    })
  }

  pub(crate) fn conversation_leave_choice(
    &self,
    conversation_id: &str,
  ) -> Result<LeaveChoice, TeamCraftError> {
    let backend = self.backend()?;
    let id = parse_id(conversation_id)?;
    let Some(conversation) = backend.conversation(id) else {
      return Ok(LeaveChoice::Hidden);
    };
    let roles = backend.channel_roles(id);
    if roles.is_empty() {
      backend.refresh_channel_roles(id);
    }
    Ok(channel_leave(&conversation, backend.me().id, &roles).into())
  }

  /// How many conversations the server claimed deleted at once, if suspect; not taken.
  pub(crate) fn suspect_deletions(&self) -> Result<u32, TeamCraftError> {
    Ok(self.backend()?.suspect_deletions())
  }

  /// How many conversations the server claimed deleted at once, if suspect; told once.
  pub(crate) fn take_suspect_deletions(&self) -> Result<u32, TeamCraftError> {
    let backend = self.backend()?;
    let count = backend.suspect_deletions();
    if count > 0 {
      backend.dismiss_suspect_deletions();
    }
    Ok(count)
  }

  pub(crate) fn space_menu(&self, space_id: &str) -> Result<Option<SpaceMenuItem>, TeamCraftError> {
    let backend = self.backend()?;
    let id = parse_id(space_id)?;
    let Some(space) = backend.spaces().into_iter().find(|space| space.id == id) else {
      return Ok(None);
    };
    let is_admin = space.maybe_my_role == Some(SpaceRole::SpaceAdmin);
    let roster = if is_admin {
      let roster = backend.space_members(id);
      if matches!(roster, SpaceRoster::Loading) {
        backend.refresh_space_roster(id);
      }
      roster
    } else {
      SpaceRoster::Loading
    };
    let has_unread = backend
      .space_conversations(id)
      .iter()
      .any(|conversation| conversation.unread_count > 0 || conversation.mention_count > 0);
    Ok(Some(SpaceMenuItem {
      name: space.name,
      has_unread,
      leave: space_leave(space.maybe_my_role.as_ref(), backend.me().id, &roster).into(),
      can_delete: space.can_delete_space,
      channel_count: space.deleted_channel_count,
    }))
  }

  pub(crate) fn space_deletion_preview(
    &self,
    space_id: &str,
  ) -> Result<Option<crate::space_deletion::SpaceDeletionPreview>, TeamCraftError> {
    let backend = self.backend()?;
    Ok(
      backend
        .space_deletion_preview(parse_id(space_id)?)
        .map(|preview| {
          crate::space_deletion::space_deletion_preview(preview, |user| {
            backend.user(user).map(|known| known.display_name)
          })
        }),
    )
  }

  pub(crate) fn mark_space_read(&self, space_id: String) -> Result<(), TeamCraftError> {
    let backend = self.backend()?;
    for conversation in backend.space_conversations(parse_id(&space_id)?) {
      if conversation.unread_count > 0 || conversation.mention_count > 0 {
        backend.mark_read(conversation.id);
      }
    }
    Ok(())
  }

  /// Leaves the space and its channels, only where [`Self::space_menu`] offers it: the server's
  /// last-admin refusal is told before the call, not after.
  pub(crate) fn leave_space(&self, space_id: String) -> Result<(), TeamCraftError> {
    let Some(menu) = self.space_menu(&space_id)? else {
      return Err(TeamCraftError::InvalidInput(format!(
        "not a space of this account: {space_id}"
      )));
    };
    if menu.leave != LeaveChoice::Allowed {
      return Err(TeamCraftError::InvalidInput(
        "leaving this space is not allowed".to_owned(),
      ));
    }
    let backend = self.backend()?;
    backend.remove_space_member(parse_id(&space_id)?, backend.me().id);
    Ok(())
  }

  pub(crate) fn set_favorite(
    &self,
    conversation_id: String,
    is_favorite: bool,
  ) -> Result<(), TeamCraftError> {
    self
      .backend()?
      .set_favorite(parse_id(&conversation_id)?, is_favorite);
    Ok(())
  }

  pub(crate) fn set_presence(
    &self,
    presence: Presence,
    maybe_until_ms: Option<i64>,
  ) -> Result<(), TeamCraftError> {
    self
      .backend()?
      .set_presence_until(presence.into(), maybe_until_ms);
    Ok(())
  }

  /// [`crate::TeamCraft::search`], as JSON ([`NamedSearchResults`]).
  pub(crate) fn search_json(&self, query: &str) -> Result<String, TeamCraftError> {
    let backend = self.backend()?;
    let results = backend.search(&parse_query(query));
    let authors = known_authors(backend, results.hits.iter().map(|hit| &hit.message));
    crate::bridge::to_json(&NamedSearchResults { results, authors })
  }

  /// What the newest notification showed of the conversation, while the store hasn't caught up
  /// to it (see [`notified::notified_conversation`]).
  ///
  /// Reads only (issue #2225): dropping a record the store caught up with is a write, which waited
  /// here for the actions' thread and the log purge (7 s on 1.0.41) with every read queued behind
  /// it. The actions' thread drops it with the other caches.
  pub(crate) fn notified_conversation(
    &self,
    conversation_id: &str,
  ) -> Result<Option<NotifiedConversation>, TeamCraftError> {
    let conversation: ConversationId = parse_id(conversation_id)?;
    let maybe_notified = notified::notified_conversation(&self.store, conversation)?;
    if maybe_notified.is_none() && notified::is_caught_up(&self.store, conversation)? {
      self.forget_notification(conversation);
    }
    Ok(maybe_notified.map(Into::into))
  }

  /// Has the actions' thread drop a notification record the store caught up with; that thread does
  /// it at once.
  fn forget_notification(&self, conversation: ConversationId) {
    match &self.maybe_cache_writes {
      Some(cache_writes) => cache_writes.forget_notification(conversation),
      None => {
        let store = self.store.clone();
        if let Err(error) = write_group(&store, || notified::forget_caught_up(&store, conversation)) {
          tracing::debug!(%error, "could not drop a notification the store caught up with");
        }
      },
    }
  }

  pub(crate) fn push_diagnostics(&self) -> Result<PushDiagnosticsInfo, TeamCraftError> {
    Ok(push_guard::push_diagnostics(&self.store)?.into())
  }

  /// Keeps the mention preferences in the store, so a process that opens the store later (the iOS
  /// notification extension) applies them too, and the engine reads them for a push from there.
  pub(crate) fn set_mention_settings(&self, settings: MentionSettings) -> Result<(), TeamCraftError> {
    Ok(save_mention_preferences(&self.store, &settings.into())?)
  }

  pub(crate) fn set_notification_content(&self, content: NotificationContent) -> Result<(), TeamCraftError> {
    Ok(save_device_push_content(&self.store, &content.into())?)
  }

  pub(crate) fn set_segment_prefetch(&self, mode: SegmentPrefetchMode) -> Result<(), TeamCraftError> {
    Ok(save_segment_prefetch(&self.store, mode.into())?)
  }

  pub(crate) fn mention_settings(&self) -> MentionSettings {
    // A broken record only costs the preferences, not the store.
    load_mention_preferences(&self.store).unwrap_or_default().into()
  }

  /// This device's notification privacy setting and the workspace policy's limit; both stored, so
  /// a notification extension reads them too.
  pub(crate) fn notification_content(&self) -> NotificationContentSettings {
    let store = &self.store;
    NotificationContentSettings {
      device: (&device_push_content(store)).into(),
      workspace: (&push_content_mode(store)).into(),
    }
  }

  pub(crate) fn segment_prefetch(&self) -> Result<SegmentPrefetchMode, TeamCraftError> {
    Ok(load_segment_prefetch(&self.store)?.into())
  }

  /// What still waits for the server: the outbox, uploads and queued actions.
  pub(crate) fn pending_work(&self) -> Result<PendingWork, TeamCraftError> {
    PendingWork::read(&self.store).map_err(TeamCraftError::from)
  }

  /// One conversation's own messages in the outbox: still sending, or refused for good (#1972).
  pub(crate) fn conversation_outbox(
    &self,
    conversation_id: &str,
  ) -> Result<ConversationOutbox, TeamCraftError> {
    ConversationOutbox::read(&self.store, parse_id(conversation_id)?).map_err(TeamCraftError::from)
  }
}

/// The authors of `messages` this device knows, the user and former accounts included: one record
/// per author, never every user (the chat list reads this on every change, #1758).
fn known_authors<'a>(
  backend: &CoreChatBackend<Store>,
  messages: impl IntoIterator<Item = &'a MessageView>,
) -> Vec<teamcraft_client_api::model::User> {
  let ids: std::collections::BTreeSet<UserId> = messages.into_iter().map(|message| message.author).collect();
  let (me, mut authors) = backend.me_and_known_users(&ids);
  if ids.contains(&me.id) {
    authors.push(me);
  }
  authors
}

/// The newest message people wrote among a conversation's newest rows, else the newest row (a
/// system line); `None` for an empty conversation. Joins and renames in bulk (an import, a big
/// channel) must not hide the last thing somebody said.
fn preview_message(backend: &CoreChatBackend<Store>, conversation: ConversationId) -> Option<MessageView> {
  let mut rows = PREVIEW_ROWS;
  loop {
    let tail = backend.feed_tail(conversation, None, rows);
    if let Some(written) = newest_written(&tail.messages) {
      return Some(written.clone());
    }
    if !tail.has_older || rows > PREVIEW_ROWS {
      return tail.messages.last().cloned();
    }
    rows *= PREVIEW_FURTHER;
  }
}

/// When the newest message of `conversation` the user can read was sent, from the newest rows of
/// its feed, as [`preview_message`] reads them. The share picker orders by it for every
/// conversation at once: reading each one whole for it took the picker minutes on a phone with a
/// long history, a spinner without end.
fn last_readable_at(backend: &CoreChatBackend<Store>, conversation: ConversationId) -> Option<TimestampMs> {
  let mut rows = PREVIEW_ROWS;
  loop {
    let tail = backend.feed_tail(conversation, None, rows);
    let maybe_newest = newest_readable_at(&tail.messages);
    if maybe_newest.is_some() || !tail.has_older || rows > PREVIEW_ROWS {
      return maybe_newest;
    }
    rows *= PREVIEW_FURTHER;
  }
}

/// When the newest of `rows` that isn't a placeholder (its key missing) was sent.
fn newest_readable_at(rows: &[MessageView]) -> Option<TimestampMs> {
  rows
    .iter()
    .filter(|message| message.maybe_placeholder.is_none())
    .map(|message| message.sent_at)
    .max()
}

/// The newest row that isn't a system line (a join, a rename) or a call's tile, of rows oldest first.
fn newest_written(rows: &[MessageView]) -> Option<&MessageView> {
  rows
    .iter()
    .rev()
    .find(|message| !matches!(message.kind, MessageKind::System(_) | MessageKind::Call(_)))
}

#[cfg(test)]
mod tests {
  use std::sync::atomic::{AtomicUsize, Ordering};

  use teamcraft_client_api::model::{Placeholder, SystemEvent, id_from_raw};
  use teamcraft_core::store::{LaneStore, StaticKeySource, TrackedStore};

  use crate::store_kind::{self, Backend as AppStore};
  use crate::store_threads::WaitForStore;
  use teamcraft_crypto::secret::SymmetricKey;

  use super::*;

  /// Issue #1466: the read thread does no work nobody waits for, and one pass for many callers.
  mod queue {
    use super::*;

    /// Issue #1521 against #1466: a chat open that waited behind forty chat list reads shows,
    /// in its measure's steps, that it waited in a queue forty deep behind `chat_list_pass`.
    #[tokio::test]
    async fn a_chat_open_behind_a_flood_names_what_it_waited_for() {
      let (queue, release) = held_queue();
      let since_ms = perf_jobs::now_ms();
      let floods: Vec<_> = (0..40)
        .map(|_| {
          queue
            .queue(Lane::Main, WhenCallerGone::Run, chat_list_pass())
            .unwrap()
        })
        .collect();
      let open = queue.queue(Lane::Main, WhenCallerGone::Run, open_chat()).unwrap();

      release.send(()).unwrap();
      open.await.unwrap().unwrap();
      for flood in floods {
        flood.await.unwrap().unwrap();
      }
      // Not `perf_job_spans`: its longest few may be other tests' jobs, running meanwhile.
      let spans = perf_jobs::recorded_between(since_ms, perf_jobs::now_ms());
      let opened = spans
        .iter()
        .find(|span| span.name == "open_chat")
        .expect("the chat open is a step of the measure");
      assert_eq!(opened.kind, PerfJobKind::ReadQueue);
      // Other tests share the counter, so at least: forty before it and itself.
      assert!(opened.queue_depth >= 41, "{}", opened.queue_depth);
      assert!(opened.started_at_ms >= opened.enqueued_at_ms);
      assert!(
        spans
          .iter()
          .any(|span| span.name == "chat_list_pass" && span.done_at_ms <= opened.started_at_ms),
        "what it waited behind is named: {spans:?}"
      );
    }

    #[tokio::test]
    async fn a_read_whose_caller_is_gone_is_skipped() {
      let (queue, release) = held_queue();
      let runs = Arc::new(AtomicUsize::new(0));
      drop(
        queue
          .queue(Lane::Main, WhenCallerGone::Skip, counting(&runs, ()))
          .unwrap(),
      );

      release.send(()).unwrap();
      queue.read(|_| Ok(())).await.unwrap();
      assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_action_runs_when_its_caller_is_gone() {
      let (queue, release) = held_queue();
      let runs = Arc::new(AtomicUsize::new(0));
      drop(
        queue
          .queue(Lane::Main, WhenCallerGone::Run, counting(&runs, ()))
          .unwrap(),
      );

      release.send(()).unwrap();
      queue.read(|_| Ok(())).await.unwrap();
      assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn callers_asking_while_a_pass_waits_share_it() {
      let (queue, release) = held_queue();
      let shared = Arc::new(SharedRead::new());
      let runs = Arc::new(AtomicUsize::new(0));
      let first = queue.share(&shared, whole(counting(&runs, vec![1, 2]))).unwrap();
      let second = queue.share(&shared, whole(counting(&runs, vec![3]))).unwrap();

      release.send(()).unwrap();
      assert_eq!(first.await.unwrap().unwrap(), vec![1, 2]);
      assert_eq!(second.await.unwrap().unwrap(), vec![1, 2]);
      assert_eq!(runs.load(Ordering::SeqCst), 1);

      // Asked after the pass started: a pass of its own, never an older answer.
      let later = queue.share(&shared, whole(counting(&runs, vec![4]))).unwrap();
      assert_eq!(later.await.unwrap().unwrap(), vec![4]);
      assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_shared_pass_nobody_waits_for_is_skipped() {
      let (queue, release) = held_queue();
      let shared = Arc::new(SharedRead::new());
      let runs = Arc::new(AtomicUsize::new(0));
      drop(queue.share(&shared, whole(counting(&runs, vec![1]))).unwrap());
      drop(queue.share(&shared, whole(counting(&runs, vec![2]))).unwrap());

      release.send(()).unwrap();
      queue.read(|_| Ok(())).await.unwrap();
      assert_eq!(runs.load(Ordering::SeqCst), 0);
    }
  }

  /// Issue #1819: a long read hands the thread back between its slices.
  mod slices {
    use super::*;

    /// A read queued while a sliced read runs waits for the slice under way, not the rest.
    #[tokio::test]
    async fn a_read_queued_during_a_sliced_read_waits_one_slice() {
      let (queue, release) = held_queue();
      let ran = Arc::new(AtomicUsize::new(0));
      let (reply, answer) = oneshot::channel();
      queue
        .queue_slice(
          "sliced",
          SliceCallers::Given(vec![reply]),
          slices_of(&ran, SLICES),
        )
        .unwrap();
      let seen = ran.clone();
      let behind = queue
        .queue(Lane::Main, WhenCallerGone::Run, move |_| {
          Ok(seen.load(Ordering::SeqCst))
        })
        .unwrap();

      release.send(()).unwrap();
      assert_eq!(behind.await.unwrap().unwrap(), 1, "it ran after the first slice");
      assert_eq!(answer.await.unwrap().unwrap(), SLICES);
      assert_eq!(ran.load(Ordering::SeqCst), SLICES);
    }

    /// Callers of a shared read hear its answer once its last slice ran.
    #[tokio::test]
    async fn a_shared_sliced_read_answers_every_caller() {
      let (queue, release) = held_queue();
      let shared = Arc::new(SharedRead::new());
      let ran = Arc::new(AtomicUsize::new(0));
      let first = queue.share(&shared, slices_of(&ran, SLICES)).unwrap();
      let second = queue.share(&shared, slices_of(&ran, SLICES)).unwrap();

      release.send(()).unwrap();
      assert_eq!(first.await.unwrap().unwrap(), SLICES);
      assert_eq!(second.await.unwrap().unwrap(), SLICES);
      assert_eq!(ran.load(Ordering::SeqCst), SLICES, "one read for both");
    }

    /// Once nobody waits for it, the rest of a sliced read is skipped.
    #[tokio::test]
    async fn a_sliced_read_nobody_waits_for_stops() {
      let (queue, release) = held_queue();
      let ran = Arc::new(AtomicUsize::new(0));
      let (reply, answer) = oneshot::channel();
      queue
        .queue_slice(
          "sliced",
          SliceCallers::Given(vec![reply]),
          slices_of(&ran, SLICES),
        )
        .unwrap();
      let seen = ran.clone();
      let (told, tell) = mpsc::channel();
      let (go, gone) = mpsc::channel::<()>();
      queue.post(move |_| {
        let _ = told.send(seen.load(Ordering::SeqCst));
        // Holds the thread until the caller gave up; ignored, the test ends the wait either way.
        let _ = gone.recv();
      });
      release.send(()).unwrap();
      assert_eq!(tell.recv().unwrap(), 1);
      drop(answer);
      go.send(()).unwrap();

      queue.read(|_| Ok(())).await.unwrap();
      assert_eq!(
        ran.load(Ordering::SeqCst),
        1,
        "the second slice found nobody waiting"
      );
    }

    const SLICES: usize = 4;

    /// A read of `total` slices that counts them in `ran` and answers how many ran.
    fn slices_of(ran: &Arc<AtomicUsize>, total: usize) -> SliceJob<usize> {
      let ran = ran.clone();
      Box::new(move |_reads: &mut Reads| {
        let done = ran.fetch_add(1, Ordering::SeqCst) + 1;
        if done >= total {
          Slice::Done(Ok(done))
        } else {
          Slice::More(slices_of(&ran, total))
        }
      })
    }
  }

  /// Issue #1583: each read thread on a read connection of its own.
  mod lanes {
    use teamcraft_core::store::{LocalStore as _, Table};

    use super::*;

    /// A slow read on the main thread, which holds its snapshot, holds up neither the open chat's
    /// query nor the engine's writes; the query sees the engine's commit.
    #[tokio::test]
    async fn a_slow_read_holds_up_neither_a_query_nor_a_write() {
      let files = FileLanes::open();
      let (started, has_started) = mpsc::channel();
      let (release, released) = mpsc::channel::<()>();
      let slow = files
        .queue
        .queue(Lane::Main, WhenCallerGone::Run, move |reads: &mut Reads| {
          reads.store.get(Table::Users, "a")?;
          started.send(()).map_err(|_| TeamCraftError::EngineStopped)?;
          // Deliberately ignored: the test ends the wait either way.
          let _ = released.recv();
          Ok(())
        })
        .unwrap();
      has_started.recv().unwrap();

      // On one connection the engine would wait for the read's group to end.
      files.engine.put(Table::Users, "a", b"new").unwrap();
      let seen = files
        .queue
        .query(|reads| Ok(reads.store.get(Table::Users, "a")?))
        .await
        .unwrap();
      assert_eq!(seen, Some(b"new".to_vec()));

      release.send(()).unwrap();
      slow.await.unwrap().unwrap();
      files.finish();
    }

    /// Issue #1756: an action waits for the store's write lock while the engine holds a group of
    /// writes, and a read asked after it doesn't wait with it; the action's write lands once the
    /// engine's group ended.
    #[tokio::test]
    async fn an_action_waiting_for_the_write_lock_holds_up_no_read() {
      let files = FileLanes::open();
      files.engine.put(Table::Users, "a", b"before").unwrap();
      let engine = files.engine.clone();
      let (held, is_held) = mpsc::channel();
      let (release, released) = mpsc::channel::<()>();
      let catch_up = std::thread::spawn(move || {
        write_group(&engine, || {
          engine.put(Table::Users, "engine", b"1")?;
          held.send(()).map_err(|_| TeamCraftError::EngineStopped)?;
          // Deliberately ignored: the test ends the wait either way.
          let _ = released.recv();
          Ok::<_, TeamCraftError>(())
        })
        .unwrap();
      });
      is_held.recv().unwrap();

      // Queued before the read: on one thread the read would wait for the engine's group too.
      let mut act = Box::pin(files.queue.act(|reads| {
        reads.store.put(Table::Users, "a", b"acted")?;
        Ok(())
      }));
      tokio::select! {
        biased;
        _ = &mut act => panic!("the action can't finish while the engine holds the store"),
        () = std::future::ready(()) => {},
      }
      let seen = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        files.queue.read(|reads| Ok(reads.store.get(Table::Users, "a")?)),
      )
      .await
      .expect("the read doesn't wait for the action")
      .unwrap();
      assert_eq!(seen, Some(b"before".to_vec()));

      release.send(()).unwrap();
      catch_up.join().unwrap();
      // No account and no engine here to take what the action hands on: it fails after its local
      // half, which ran all the same.
      assert!(act.await.is_err());
      assert_eq!(
        files.engine.get(Table::Users, "a").unwrap(),
        Some(b"acted".to_vec())
      );
      files.finish();
    }

    /// Issue #1962: a read that keeps a cache (the chat list for the next start, the unread
    /// tallies) doesn't take the store's write lock while the engine holds a group of writes, and
    /// the reads behind it don't wait either. The cache thread writes the cache once the group
    /// ended.
    #[tokio::test]
    async fn a_read_keeping_a_cache_waits_for_no_write_lock() {
      let files = FileLanes::open();
      let engine = files.engine.clone();
      let (held, is_held) = mpsc::channel();
      let (release, released) = mpsc::channel::<()>();
      let catch_up = std::thread::spawn(move || {
        write_group(&engine, || {
          engine.put(Table::Users, "engine", b"1")?;
          held.send(()).map_err(|_| TeamCraftError::EngineStopped)?;
          // Deliberately ignored: the test ends the wait either way.
          let _ = released.recv();
          Ok::<_, TeamCraftError>(())
        })
        .unwrap();
      });
      is_held.recv().unwrap();

      let kept = KeptChatList { items: Vec::new() };
      let keeping = files.queue.read(move |reads| {
        let cache_writes = reads
          .maybe_cache_writes
          .clone()
          .ok_or(TeamCraftError::NotEnrolled)?;
        cache_writes.keep_chat_list(kept);
        Ok(())
      });
      let behind = files.queue.read(|_| Ok(()));
      tokio::time::timeout(std::time::Duration::from_secs(30), async {
        keeping.await.unwrap();
        behind.await.unwrap();
      })
      .await
      .expect("neither read waits for the engine's group");

      release.send(()).unwrap();
      catch_up.join().unwrap();
      files.caches_written();
      assert_eq!(kept_chat_list(&files.engine), Some(Vec::new()));
      files.finish();
    }

    /// Issue #2530: a cache write waiting for the store's write lock while the engine holds a group
    /// holds up no action behind it. A read marker never takes the lock, and waited 2.4 s behind
    /// such a write on the actions' thread after a resume.
    #[tokio::test]
    async fn a_cache_write_waiting_for_the_write_lock_holds_up_no_action() {
      let files = FileLanes::open();
      let engine = files.engine.clone();
      let (held, is_held) = mpsc::channel();
      let (release, released) = mpsc::channel::<()>();
      let catch_up = std::thread::spawn(move || {
        write_group(&engine, || {
          engine.put(Table::Users, "engine", b"1")?;
          held.send(()).map_err(|_| TeamCraftError::EngineStopped)?;
          // Deliberately ignored: the test ends the wait either way.
          let _ = released.recv();
          Ok::<_, TeamCraftError>(())
        })
        .unwrap();
      });
      is_held.recv().unwrap();

      // The cache write is queued, and waits for the engine's group, before the action is asked.
      files
        .queue
        .read(move |reads| {
          let cache_writes = reads
            .maybe_cache_writes
            .clone()
            .ok_or(TeamCraftError::NotEnrolled)?;
          cache_writes.keep_chat_list(KeptChatList { items: Vec::new() });
          Ok(())
        })
        .await
        .unwrap();
      let marked = files
        .queue
        .queue_job(Lane::Act, WhenCallerGone::Run, "mark_read", |_| Ok(()))
        .unwrap();
      tokio::time::timeout(std::time::Duration::from_secs(30), marked)
        .await
        .expect("the action doesn't wait for the cache write")
        .unwrap()
        .unwrap();
      let seen = files
        .queue
        .read(|reads| Ok(kept_chat_list(&reads.store)))
        .await
        .unwrap();
      assert_eq!(seen, None, "the cache write still waits");

      release.send(()).unwrap();
      catch_up.join().unwrap();
      files.caches_written();
      assert_eq!(kept_chat_list(&files.engine), Some(Vec::new()));
      files.finish();
    }

    /// Issue #2225: opening a conversation from its notification asks what the notification
    /// showed. Once the store caught up, the record goes, and that write waited on the main read
    /// thread for the engine's group of writes and the log purge (7 s on 1.0.41), with every read
    /// behind it. Now the read only reads; the cache thread drops the record afterwards (#2595).
    #[tokio::test]
    async fn a_caught_up_notification_is_dropped_by_the_actions_thread_not_the_read() {
      let files = FileLanes::open();
      let conversation: ConversationId = parse_id("42").unwrap();
      let key = format!("notified/{conversation}");
      let notified = teamcraft_core::notified::NotifiedConversation {
        conversation_id: conversation,
        maybe_name: None,
        is_direct: false,
        maybe_message: None,
        pending: Vec::new(),
      };
      records::put_json(&files.engine, Table::Account, &key, &notified).unwrap();
      files
        .engine
        .put(Table::Conversations, &conversation.to_string(), b"{}")
        .unwrap();
      let engine = files.engine.clone();
      let (held, is_held) = mpsc::channel();
      let (release, released) = mpsc::channel::<()>();
      let catch_up = std::thread::spawn(move || {
        write_group(&engine, || {
          engine.put(Table::Users, "engine", b"1")?;
          held.send(()).map_err(|_| TeamCraftError::EngineStopped)?;
          // Deliberately ignored: the test ends the wait either way.
          let _ = released.recv();
          Ok::<_, TeamCraftError>(())
        })
        .unwrap();
      });
      is_held.recv().unwrap();

      let shown = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        files
          .queue
          .read(move |reads| reads.notified_conversation(&conversation.to_string())),
      )
      .await
      .expect("the read waits for no group of writes")
      .unwrap();
      assert!(shown.is_none(), "the store caught up: nothing left to show");

      release.send(()).unwrap();
      catch_up.join().unwrap();
      // The drop is a cache write (#2595): it ran once the cache thread answers.
      files.caches_written();
      assert_eq!(files.engine.get(Table::Account, &key).unwrap(), None);
      files.finish();
    }

    /// Issue #2225: a setting the store keeps is written on the actions' thread and answers once
    /// written; it never waits for the engine ("Engine lane blocked: set_mention_settings", 1.9 s
    /// behind the client's opening). These lanes have no engine at all.
    #[tokio::test]
    async fn a_setting_is_kept_without_the_engine() {
      let files = FileLanes::open();
      files
        .queue
        .keep(|reads| reads.set_segment_prefetch(SegmentPrefetchMode::Always))
        .await
        .expect("no engine needed");
      let mode = files.queue.read(|reads| reads.segment_prefetch()).await.unwrap();
      assert_eq!(mode, SegmentPrefetchMode::Always);
      files.finish();
    }

    /// The read threads never write (issues #1962, #2225): a write there is caught in debug builds
    /// and fails the read, instead of waiting for the write lock with the reads behind it.
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_read_thread_that_writes_is_caught() {
      let files = FileLanes::open();
      let wrote = files
        .queue
        .read(|reads| Ok(reads.store.put(Table::Users, "a", b"read")?))
        .await;
      assert!(wrote.is_err());
      assert_eq!(files.engine.get(Table::Users, "a").unwrap(), None);
      files.finish();
    }

    /// Issue #2391: what the apps read when they start runs on the read threads without writing;
    /// before, the debug apps failed this assertion within seconds of every start. A read that
    /// writes fails here as the thread's job panics, which its caller hears as a stopped engine.
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn the_reads_of_a_start_never_write() {
      let files = FileLanes::open();
      files
        .queue
        .know_account(parse_id("7").unwrap(), "fingerprint".into());
      let queue = &files.queue;
      wrote_nothing(
        "ready_account",
        queue.read(|reads| Ok(reads.ready_account())).await,
      );
      wrote_nothing(
        "link_requests",
        queue.read(|reads| Ok(reads.link_requests())).await,
      );
      wrote_nothing("first_sync", queue.read(|reads| reads.first_sync()).await);
      wrote_nothing("key_catch_up", queue.read(|reads| reads.key_catch_up()).await);
      wrote_nothing("pending_work", queue.read(|reads| reads.pending_work()).await);
      wrote_nothing(
        "push_diagnostics",
        queue.read(|reads| reads.push_diagnostics()).await,
      );
      wrote_nothing(
        "mention_settings",
        queue.read(|reads| Ok(reads.mention_settings())).await,
      );
      wrote_nothing(
        "notification_content",
        queue.read(|reads| Ok(reads.notification_content())).await,
      );
      wrote_nothing(
        "segment_prefetch",
        queue.read(|reads| reads.segment_prefetch()).await,
      );
      wrote_nothing("sticker_packs", queue.read(|reads| reads.sticker_packs()).await);
      wrote_nothing("join_requests", queue.read(|reads| reads.join_requests()).await);
      wrote_nothing("join_request_alerts", queue.join_request_alerts().await);
      wrote_nothing("conversations", queue.conversations().await);
      wrote_nothing(
        "snapshot_json",
        queue.read_sliced(|reads| reads.snapshot_json()).await,
      );
      // A device that never had a request keeps no record of one.
      assert_eq!(
        files
          .engine
          .get(Table::SyncState, crate::join_requests::ALERTS_KEY)
          .unwrap(),
        None
      );
      files.finish();
    }

    /// docs/unread-model.md §5 step 11: the snapshot's first read of every entry hands the main
    /// read thread back between its slices, so a read queued behind it (the chat list, a
    /// conversation a notification opened) runs before the snapshot is done.
    ///
    /// Issue #2746: the read thread is held until both are queued. Otherwise it could run the
    /// first slice and queue the next before the test queued its read, which then ran last.
    #[tokio::test]
    async fn a_read_runs_between_the_snapshot_s_slices() {
      let files = FileLanes::open();
      files
        .queue
        .know_account(parse_id("7").unwrap(), "fingerprint".into());
      let (release, released) = mpsc::channel::<()>();
      files.queue.post(move |_| {
        // Ignored: a closed channel ends the hold just as well.
        let _ = released.recv();
      });
      let snapshot = files.queue.read_sliced(|reads| reads.snapshot_json());
      let between = files.queue.read(|reads| {
        let account = reads.account_mut()?;
        Ok(account.snapshots.is_reading())
      });
      // Polled in this order: the snapshot's first slice is queued, then the read, then the thread
      // is let go.
      let release = async move { release.send(()).unwrap() };

      let (snapshot, was_reading, ()) = tokio::join!(biased; snapshot, between, release);

      assert!(snapshot.is_ok());
      assert!(
        was_reading.unwrap(),
        "the read ran while the snapshot was under way"
      );
      files.finish();
    }

    /// Issue #2391: the join request notifications this device remembers change on the actions'
    /// thread, not the read thread the app asks on; the next call finds nothing new.
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_request_alert_that_went_is_withdrawn_off_the_read_threads() {
      let files = FileLanes::open();
      files
        .queue
        .know_account(parse_id("7").unwrap(), "fingerprint".into());
      // Notified about earlier; the request is gone now (no request is listed in this store).
      let notified = teamcraft_client_api::activity::JoinRequest {
        conversation: id_from_raw(50),
        user: id_from_raw(2),
        user_name: "Admin 2".into(),
        maybe_username: None,
        requested_at: 100,
        expires_at: 1_100,
        standing: teamcraft_client_api::activity::JoinRequestStanding::Approvable,
      };
      let mut alerts = teamcraft_client_api::join_request_alerts::JoinRequestAlerts::default();
      alerts.update(std::slice::from_ref(&notified));
      let key = crate::join_requests::ALERTS_KEY;
      files
        .engine
        .put(Table::SyncState, key, alerts.to_json().as_bytes())
        .unwrap();

      let changes = files.queue.join_request_alerts().await.unwrap();
      assert_eq!(
        changes.gone_tags,
        [teamcraft_client_api::join_request_alerts::tag(&notified)
          .as_str()
          .to_owned()]
      );
      let empty = teamcraft_client_api::join_request_alerts::JoinRequestAlerts::default().to_json();
      assert_eq!(
        files.engine.get(Table::SyncState, key).unwrap().as_deref(),
        Some(empty.as_bytes())
      );
      let again = files.queue.join_request_alerts().await.unwrap();
      assert!(again.new.is_empty() && again.gone_tags.is_empty());
      files.finish();
    }

    /// Issue #2225: an action told the app of its change (`EventListener::on_change`, JNI on
    /// Android) while it still held the store's writer. One such call hung for 7.2 s on 1.0.41, and
    /// a read that wrote, every read behind it and the engine's next group of writes waited with
    /// it. The app is told once the action let go: another thread can begin a group meanwhile.
    #[tokio::test]
    async fn an_action_tells_the_app_after_it_let_go_of_the_store() {
      let probe = Arc::new(WriterProbe::default());
      let files = FileLanes::open_with(probe.clone());
      *probe.store.lock().unwrap() = Some(files.engine.clone());
      files
        .queue
        .know_account(parse_id("7").unwrap(), "fingerprint".into());

      // No engine here to take what the action hands on: it fails after telling the app.
      let acted = files
        .queue
        .act(|reads| {
          reads.store.put(Table::Users, "a", b"acted")?;
          Ok(())
        })
        .await;
      assert!(acted.is_err());
      assert_eq!(
        *probe.was_writer_free.lock().unwrap(),
        Some(true),
        "the app is told once the store is free"
      );
      files.finish();
    }

    /// An app that, when told of a change, looks whether another thread could write now.
    #[derive(Default)]
    struct WriterProbe {
      store: Mutex<Option<Store>>,
      was_writer_free: Mutex<Option<bool>>,
    }

    impl EventListener for WriterProbe {
      fn on_change(&self) {
        let Some(store) = self.store.lock().unwrap().clone() else {
          return;
        };
        let is_free = std::thread::scope(|scope| {
          scope
            .spawn(|| {
              teamcraft_core::store::try_write_group(&store, || Ok::<_, TeamCraftError>(()))
                .unwrap()
                .is_some()
            })
            .join()
            .unwrap()
        });
        *self.was_writer_free.lock().unwrap() = Some(is_free);
      }
    }

    /// The engine's store and read threads on a database file, as `Engine::open` makes them.
    struct FileLanes {
      engine: Store,
      queue: ReadQueue,
      directory: std::path::PathBuf,
      // Below the store and the queue: dropped after them, it waits for their threads (#1980).
      _store: WaitForStore,
    }

    impl FileLanes {
      fn open() -> Self {
        Self::open_with(Arc::new(Quiet))
      }

      fn open_with(listener: Arc<dyn EventListener>) -> Self {
        let directory = std::env::temp_dir().join(format!("teamcraft-read-lanes-{}", rand_suffix()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("store.db");
        let key_source = StaticKeySource::new(SymmetricKey::from_bytes([7; 32]));
        let writer = Arc::new(AppStore::open(&path, &key_source).unwrap());
        let commits = store_kind::publish_commits(&writer, true);
        let engine = TrackedStore::new(LaneStore::writer(Arc::clone(&writer)));
        let lane = || {
          let reader =
            store_kind::open_reader(&path, &key_source, store_kind::main_read_limits(), &commits).unwrap();
          engine.sharing(LaneStore::read_only(Arc::clone(&writer), Arc::new(reader)))
        };
        let (jobs, _) = tokio_mpsc::unbounded_channel::<Job>();
        let store = WaitForStore::new();
        let queue = ReadQueue::start(
          ReadLanes {
            main: lane(),
            query: lane(),
            act: engine.sharing(LaneStore::writer(Arc::clone(&writer))),
            cache: engine.sharing(LaneStore::writer(Arc::clone(&writer))),
          },
          listener,
          CatchUpFocus::default(),
          jobs.downgrade(),
          &store.hold(),
        )
        .unwrap();
        Self {
          engine,
          queue,
          directory,
          _store: store,
        }
      }

      /// Returns once the cache writes queued so far ran: the cache thread runs its jobs in order.
      fn caches_written(&self) {
        let (written, is_written) = mpsc::channel();
        self.queue.post_to(Lane::Cache, move |_| {
          // The test waits for it; gone only if the test failed already.
          let _ = written.send(());
        });
        is_written.recv().unwrap();
      }

      fn finish(self) {
        self.queue.close();
        drop(self.engine);
        std::fs::remove_dir_all(&self.directory).unwrap();
      }
    }

    /// A read whose thread panicked (a write on a read-only lane in debug builds) answers that the
    /// engine stopped; other errors of an empty store are fine here.
    fn wrote_nothing<T>(what: &str, result: Result<T, TeamCraftError>) {
      assert!(
        !matches!(result, Err(TeamCraftError::EngineStopped)),
        "{what} wrote on a read thread"
      );
    }

    fn rand_suffix() -> u64 {
      std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_nanos()).unwrap_or_default())
        .unwrap_or_default()
    }
  }

  #[test]
  fn a_preview_skips_the_system_lines_after_the_last_written_message() {
    let rows = [
      row(1, MessageKind::User),
      row(2, MessageKind::System(SystemEvent::Joined)),
      row(3, MessageKind::System(SystemEvent::Left)),
    ];
    assert_eq!(
      newest_written(&rows).map(|message| message.id),
      Some(id_from_raw(1))
    );
  }

  #[test]
  fn a_preview_takes_the_newest_written_message() {
    let rows = [
      row(1, MessageKind::System(SystemEvent::Joined)),
      row(2, MessageKind::User),
      row(3, MessageKind::Change),
    ];
    assert_eq!(
      newest_written(&rows).map(|message| message.id),
      Some(id_from_raw(3))
    );
  }

  #[test]
  fn the_last_activity_skips_placeholders() {
    let waiting = MessageView {
      maybe_placeholder: Some(Placeholder::Waiting),
      ..row(3, MessageKind::User)
    };
    let rows = [row(1, MessageKind::User), row(2, MessageKind::User), waiting];
    assert_eq!(newest_readable_at(&rows), Some(2));
  }

  #[test]
  fn placeholders_only_have_no_last_activity() {
    let waiting = MessageView {
      maybe_placeholder: Some(Placeholder::NotAvailable),
      ..row(1, MessageKind::User)
    };
    assert_eq!(newest_readable_at(&[waiting]), None);
  }

  #[test]
  fn rows_of_system_lines_only_have_no_written_message() {
    let rows = [row(1, MessageKind::System(SystemEvent::Joined))];
    assert!(newest_written(&rows).is_none());
    assert!(newest_written(&[]).is_none());
  }

  /// A read queue whose thread waits until the sender is used: what is queued meanwhile waits.
  fn held_queue() -> (HeldQueue, mpsc::Sender<()>) {
    let key_source = StaticKeySource::new(SymmetricKey::from_bytes([7; 32]));
    let store_wait = WaitForStore::new();
    let store = TrackedStore::new(LaneStore::writer(Arc::new(
      AppStore::open_in_memory(&key_source).unwrap(),
    )));
    let (engine, _) = tokio_mpsc::unbounded_channel::<Job>();
    let queue = ReadQueue::start(
      ReadLanes {
        main: store.clone(),
        query: store.clone(),
        act: store.clone(),
        cache: store,
      },
      Arc::new(Quiet),
      CatchUpFocus::default(),
      engine.downgrade(),
      &store_wait.hold(),
    )
    .unwrap();
    let (release, released) = mpsc::channel();
    queue.post(move |_| {
      let _ = released.recv();
    });
    (
      HeldQueue {
        queue,
        _store: store_wait,
      },
      release,
    )
  }

  /// A read queue whose threads have let go of the store once it is dropped (#1980).
  struct HeldQueue {
    queue: ReadQueue,
    // Below the queue: dropped after it.
    _store: WaitForStore,
  }

  impl std::ops::Deref for HeldQueue {
    type Target = ReadQueue;

    fn deref(&self) -> &ReadQueue {
      &self.queue
    }
  }

  /// The chat list's read in #1466's flood (each a separate pass, as before sharing).
  fn chat_list_pass() -> impl FnOnce(&mut Reads) -> Result<(), TeamCraftError> + Send + 'static {
    |_| Ok(())
  }

  /// The read a chat open waits for.
  fn open_chat() -> impl FnOnce(&mut Reads) -> Result<(), TeamCraftError> + Send + 'static {
    |_| Ok(())
  }

  /// `job` as a read of one slice.
  fn whole<R: Send + 'static>(
    job: impl FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  ) -> impl FnOnce(&mut Reads) -> Slice<R> + Send + 'static {
    move |reads| Slice::Done(job(reads))
  }

  /// A job that counts its runs and answers `value`.
  fn counting<R: Send + 'static>(
    runs: &Arc<AtomicUsize>,
    value: R,
  ) -> impl FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static {
    let runs = runs.clone();
    move |_| {
      runs.fetch_add(1, Ordering::SeqCst);
      Ok(value)
    }
  }

  struct Quiet;

  impl EventListener for Quiet {
    fn on_change(&self) {}
  }

  fn row(id: u64, kind: MessageKind) -> MessageView {
    MessageView {
      maybe_sticker: None,
      maybe_pending_id: None,
      id: id_from_raw(id),
      conversation: id_from_raw(5),
      author: id_from_raw(3),
      kind,
      sent_at: i64::try_from(id).unwrap_or_default(),
      body: "Hello".into(),
      is_edited: false,
      reactions: Vec::new(),
      reply_count: 0,
      maybe_thread: None,
      maybe_imported: None,
      maybe_source: None,
      maybe_placeholder: None,
      group_mentions: Vec::new(),
      custom_emoji: Vec::new(),
      mentions_me: false,
      maybe_poll: None,
    }
  }
}
