//! The client core inside the browser page: the web build is a full client like the desktop app.
//!
//! The desktop shell runs `teamcraft-core` on a thread and the UI reaches it through Tauri commands
//! (`core_*`). The browser has no shell, so the same commands are answered here, in the page: a local
//! task owns the [`Client`] (encrypted IndexedDB store, fetch transport, WebSocket gateway) and
//! serves the requests of [`call`]. Everything above this module (the remote backend, the sign-in and
//! enrollment screens) is shared with the desktop build.
//!
//! The access token is the page's own (the browser flow keeps tokens in memory, see `auth::browser`);
//! a small loop keeps the copy the core reads fresh.
//!
//! Only one tab per account runs the core (`web_tabs`, e2ee.md §9.4) and shows the app; the others
//! show a notice and take over only when the user asks (#744, `tab_handover`).
//!
//! A member's core may run in a dedicated worker of that tab instead, on the OPFS store
//! (`core_worker`, issue #2363): this module runs there too, as an owner without a lock, and the
//! page reaches it like a follower tab reaches the owner.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::ops::ControlFlow;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use fluent_bundle::FluentArgs;
use futures_channel::{mpsc, oneshot};
use futures_util::future::{Either, pending, poll_immediate, select};
use futures_util::{FutureExt, StreamExt};
use leptos::prelude::{ArcRwSignal, Get, Set};
#[cfg(feature = "member")]
use leptos::wasm_split::SplitLoaderError;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::calls::{BackgroundEffect, OrgBackgrounds};
use teamcraft_client_api::data_export::{DataExportRequest, DataExportStatus};
use teamcraft_client_api::model::{CanvasPresenceNote, Message, ThreadId};
use teamcraft_client_api::remote::{
  AttachmentPriority, ChatAction, ChatAnswer, ChatQuery, ChatSnapshot, ContactKeys, CoreConnection,
  CoreStatus, EnrollRequest, EnrollSecret, LinkRequestView, LinkStatus, MessageWindow, OrgRecoveryStatus,
  PasskeyWire, PhoneLinkStatus, SecuritySnapshot, StoreHealth, StoreProblem,
};
use teamcraft_client_api::snapshot_changes::{SnapshotChanges, SnapshotCursor, ViewMoves};
use teamcraft_core::api::dpop::DpopProver;
use teamcraft_core::api::{AccessTokenSource, ApiError, HttpServerApi, ServerApi};
use teamcraft_core::canvas_presence::CanvasPresenceAnnouncer;
use teamcraft_core::client::files::BlobUpload;
use teamcraft_core::client::{
  CatchUpFocus, LinkAnnouncement, LinkApproval, LinkReceipt, LinkWait, LinkWaitCancel, LinkedSecrets,
  OrgRecoveryFlow, ReceiptCancel, SIGN_OUT_REVOKE_PATIENCE,
};
use teamcraft_core::clock::{Clock, SystemClock, rewound, sleep_ms_until};
use teamcraft_core::connection::{ConnectionSettings, ConnectionStatus, ConnectionSupervisor};
use teamcraft_core::downloads::{Downloads, Finished};
use teamcraft_core::export::ExportJob;
#[cfg(feature = "member")]
use teamcraft_core::export::{ExportError, ExportStep};
use teamcraft_core::media_stream::{MediaStreamToken, OpenedStream, StreamPart};
use teamcraft_core::push_preview::{PushSession, save_push_session};
use teamcraft_core::push_text::{MINUTES_PLACEHOLDER, NAME_PLACEHOLDER, NotificationLabels};
use teamcraft_core::records;
use teamcraft_core::store::{
  DEFAULT_MESSAGE_CACHE_BYTES, LocalStore as _, OpfsStore, SqlPlace, StoreError, StoreHome, TrackedStore,
  WebStore, browser_database_key, delete_sql_store_in_page, has_sql_store_files,
};
use teamcraft_core::transfers::Transfers;
use teamcraft_core::typing::TypingAnnouncer;
use teamcraft_core::ui_backend::{CommandPart, CoreChatBackend, CoreCommand};
use teamcraft_core::ui_snapshot::SnapshotCache;
use teamcraft_core::upkeep::{self, Upkeep, UploadMode};
use teamcraft_core::{
  CallPreparation, Client, ClientSettings, CoreError, EnrollmentOptions, EnrollmentSecret, LinkOffer,
  PendingEnrollment, UnreadableStore, passkey_wire, platform,
};
use teamcraft_crypto::backup::Argon2Settings;
use teamcraft_crypto::identity::{IdentityPublicKey, VerifiedDevice};
use teamcraft_crypto::secret::SecretBytes;
use teamcraft_proto::DeviceLinkPlatform;
use teamcraft_proto::{
  ConversationId, DeviceActivity, GatewayClientMessage, GatewayServerMessage, MessageId, RecoveryRequestId,
  UserId,
};
use wasm_bindgen::JsCast;

use crate::auth::{AuthError, Authenticator};
use crate::core_worker::{self, StartFailure, WorkerEvent, WorkerLink, WorkerStart};
use crate::core_worker_messages;
use crate::remote_backend::{CoreRead, CoreReadAnswer};
use crate::settings::{load_string, store_string};
use crate::start_timing::{self, Part};
use crate::store_opening::{OpenRetry, StoreOpening};
use crate::sync_reads::{StoredWorkspace, SyncRead, SyncReadAnswer, answer_during_sync};
use crate::tab_handover::{
  Blocker, OnTaken, PERSIST_DRAFTS_EVENT, TabEvent, TabState, TakeoverAnswer, answer_takeover, keeps_lock,
  on_taken,
};
#[cfg(feature = "member")]
use crate::web_export::ExportTurn;
use crate::web_export::{BlobSink, WebExportRun, WebExportSlot};
use crate::web_tabs::{self, Follower, OwnerChannel, OwnerLock, Ownership};

/// A catalog build or a wait for the store's files shorter than this shows nothing: it would only
/// flash a screen.
const STORE_OPENING_SHOWS_AFTER_MS: i64 = 300;
/// Wrong short codes allowed before a link approval is dropped.
const MAX_APPROVAL_MISSES: u8 = 3;
/// Decoded messages of the conversations read last: the store decrypts a record only when it is
/// asked for (issue #155), so the open conversation is kept instead of decrypted on every change.
/// Bounded by bytes, not by messages (issue #1125).
const MESSAGE_CACHE_BYTES: usize = DEFAULT_MESSAGE_CACHE_BYTES;
/// How often the loop wakes up on its own: outbox retries, heartbeats, staggered commits.
const TICK: Duration = Duration::from_secs(3);
/// How often the UI is told to read again while a long sync fills the store (issue #247).
const SYNC_PROGRESS: Duration = Duration::from_secs(1);
/// How long a read of every conversation's entry runs before it hands the page's thread back
/// (`SnapshotCache::changes_since_sliced`, issue #2397): half a frame.
const SNAPSHOT_SLICE: Duration = Duration::from_millis(8);
/// Pause between two pages read in the background (a catch-up's backlog), and at least the page's
/// own time (issues #1572, #1910): the browser reads
/// history on demand, so the slow reading is there only for what the backlog's messages change
/// (deletions, edits, pins) to arrive without the reader scrolling there. A page every few seconds
/// keeps the page's thread free; the reader fills the hole at once by scrolling to it.
const BACKLOG_PAGE_GAP: Duration = Duration::from_secs(5);
/// How often the UI is told to read again while a file goes up or down, for its progress.
const TRANSFER_PROGRESS: Duration = Duration::from_millis(500);
/// How long a failed account data sync waits before it is retried; also how often the roster's age
/// is checked locally. Account data itself is read after each connection and on `key_bag_update`
/// (issue #252), not on a timer.
const UPKEEP_INTERVAL: Duration = Duration::from_secs(60);
/// How often the core's copy of the access token is renewed from the page's session.
const TOKEN_REFRESH: Duration = Duration::from_secs(20);
/// How long to wait before asking for the first access token again, while the app started from the
/// cached account and the session has none (offline, most of the time). Doubles up to the maximum;
/// the network coming back ends the wait ([`WebTokens::wake`]).
const FIRST_TOKEN_RETRY: Duration = Duration::from_secs(1);
const FIRST_TOKEN_RETRY_MAX: Duration = Duration::from_secs(30);
/// How long the access token stored for the service worker is used. Tokens are renewed every
/// [`TOKEN_REFRESH`]; the stored one only has to outlive a push that arrives while no page is open.
const PUSH_SESSION_LIFETIME_MS: i64 = 4 * 60 * 1000;
/// Local storage key (per user) remembering that this browser had the account set up, so a store
/// the browser deleted is told apart from a first visit (e2ee.md §9.4).
/// Local storage key (this browser) naming the user of the last guest device's database, so a later
/// guest page deletes what a page closed without "Leave" left behind (e2ee.md §4.6).
const GUEST_STORE_KEY: &str = "teamcraft.guest_store_user";
const STORE_READY_PREFIX: &str = "teamcraft.store_ready.";
/// How long to wait before checking the push subscription again after the check failed (offline).
const PUSH_CHECK_RETRY: Duration = Duration::from_secs(60);
/// What the service worker posts when the browser changed the push subscription.
const SUBSCRIPTION_CHANGED: &str = "push_subscription_changed";
/// The service worker reads a stream for the page's player (`sw.js`, `streamFromPage`).
const MEDIA_READ: &str = "media_read";
/// The worker answers it with 204 when it streams (`sw.js`, `MEDIA_STREAM_READY`).
const MEDIA_STREAM_READY_PATH: &str = "/media-stream/ready";
/// Session storage key (this tab, survives a reload) naming the user this tab was active for, so a
/// reload of the active tab doesn't ask "use here?" (#744).
const ACTIVE_TAB_KEY: &str = "teamcraft.active_tab_user";
/// How long a reloaded active tab waits for the old page's lock before it shows the notice.
const RELOAD_GRACE: Duration = Duration::from_secs(3);
/// How long "Use here" waits for the active tab to let go: it persists the outbox first.
const TAKEOVER_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the active tab waits for IndexedDB before it hands over anyway.
const HANDOVER_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

type Api = HttpServerApi<WebTokens>;
/// Notes what each write changes, so the UI's snapshot is rebuilt per conversation (issue #246).
pub(crate) type Store = TrackedStore<Rc<WebStore>>;
/// The page's client, for the split modules that run parts of it (`areas.rs`, #1413).
pub(crate) type WebClient = Client<Api, Store>;
type Listener = Rc<RefCell<dyn FnMut()>>;
/// A wait for the store to have written everything ([`WebStore::flush`]).
type Flush = Pin<Box<dyn Future<Output = Result<(), StoreError>>>>;

thread_local! {
  static SETUP: RefCell<Option<Setup>> = const { RefCell::new(None) };
  static RUNNING: RefCell<Option<Running>> = const { RefCell::new(None) };
  static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
  static IS_WATCHING_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
  static IS_WATCHING_LIFECYCLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
  static TAB: Cell<TabState> = Cell::new(TabState::default());
  static TAB_LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
  /// Takeovers waiting for this tab to become the active one.
  static ACTIVATIONS: RefCell<Vec<oneshot::Sender<()>>> = const { RefCell::new(Vec::new()) };
  static IS_WATCHING_FOCUS: Cell<bool> = const { Cell::new(false) };
  /// How far the store's first catalog build is, or that it waits for its files, while that shows.
  static STORE_OPENING: Cell<Option<StoreOpening>> = const { Cell::new(None) };
  static STORE_OPENING_LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
  /// In the core's worker: resolves when its core's loop ended and let go of the store.
  static WORKER_CORE_ENDED: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
  /// What the page lifecycle listener saves: the store opened last, or the core's worker.
  static LIFECYCLE: RefCell<Lifecycle> = const { RefCell::new(Lifecycle::Store(std::rc::Weak::new())) };
}

/// What the page lifecycle listener saves when the page is hidden, frozen or closed.
enum Lifecycle {
  /// The store of the core in this page (or, in the worker, of the worker's core).
  Store(std::rc::Weak<WebStore>),
  /// The worker running this tab's core: it is told to save.
  Worker(std::rc::Weak<WorkerLink>),
}

/// What the page tells the core once: who signs the requests and where the server is.
struct Setup {
  auth: Rc<dyn Authenticator>,
  server_url: String,
  // The guest build (#2571) runs only a guest's page and doesn't ask.
  #[cfg_attr(not(feature = "member"), allow(dead_code))]
  page: PageKind,
}

/// Whose page runs the core: a member's, or a meeting guest's with its ephemeral device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageKind {
  Member,
  Guest,
}

/// The core of the signed-in account: in this tab, or in the tab that owns the store.
enum Running {
  Owner {
    user: UserId,
    requests: mpsc::UnboundedSender<Request>,
    /// `None` without Web Locks: then no other tab can find this one.
    maybe_channel: Option<OwnerChannel>,
    /// Read without asking the loop, which may be busy connecting.
    connection: ConnectionStatus,
  },
  Follower {
    user: UserId,
    follower: Rc<Follower>,
  },
  /// This tab owns the store and runs the core in its worker (`core_worker`).
  Worker {
    user: UserId,
    link: Rc<WorkerLink>,
    maybe_channel: Option<OwnerChannel>,
    /// Held while the worker runs; other tabs of the account follow this one (e2ee.md §9.4).
    _lock: OwnerLock,
  },
}

impl Running {
  fn user(&self) -> UserId {
    match self {
      Self::Owner { user, .. } | Self::Follower { user, .. } | Self::Worker { user, .. } => *user,
    }
  }
}

/// Where a command goes when the core doesn't run in this page: the owner tab or this tab's worker.
#[derive(Clone)]
pub(crate) enum CoreLink {
  Tab(Rc<Follower>),
  Worker(Rc<WorkerLink>),
}

impl CoreLink {
  /// Runs a `core_*` command there, in JSON.
  pub(crate) async fn call(&self, command: &str, args: Value) -> Result<Value, String> {
    match self {
      Self::Tab(follower) => follower.call(command, args).await,
      Self::Worker(link) => link.call(command, args).await,
    }
  }
}

/// The access token the core reads synchronously; renewed by [`keep_token_fresh`].
#[derive(Clone)]
pub(crate) struct WebTokens {
  slot: Rc<RefCell<TokenSlot>>,
  /// Signs the proofs of a bound token; set before the token it goes with.
  maybe_prover: Rc<RefCell<Option<Arc<DpopProver>>>>,
  /// The session's newest ID token, for role signing (e2ee.md §3.1.3).
  maybe_id_token: Rc<RefCell<Option<String>>>,
  /// The core wrote what the next ID token should name.
  wants_new_id_token: Rc<std::cell::Cell<bool>>,
  /// Cuts the wait of [`keep_token_fresh`] for a first token short: the network may be back.
  maybe_wake: Rc<RefCell<Option<oneshot::Sender<()>>>>,
}

/// What the core gets when it asks for the token.
enum TokenSlot {
  /// Started from the cached account (issue #778) and the session has no token to give yet. A network
  /// problem for the core, like a refresh after a suspend on the desktop: the app is offline for now,
  /// and nothing says the session is over.
  Waiting,
  Ready(String),
}

impl WebTokens {
  fn new(slot: TokenSlot) -> Self {
    Self {
      slot: Rc::new(RefCell::new(slot)),
      maybe_prover: Rc::default(),
      maybe_id_token: Rc::default(),
      wants_new_id_token: Rc::default(),
      maybe_wake: Rc::default(),
    }
  }

  fn is_waiting(&self) -> bool {
    matches!(*self.slot.borrow(), TokenSlot::Waiting)
  }

  /// The token, unless none came yet.
  fn current(&self) -> Option<String> {
    match &*self.slot.borrow() {
      TokenSlot::Waiting => None,
      TokenSlot::Ready(token) => Some(token.clone()),
    }
  }

  pub(crate) fn set_prover(&self, maybe_prover: Option<Arc<DpopProver>>) {
    *self.maybe_prover.borrow_mut() = maybe_prover;
  }

  /// Takes a new token; answers whether it is the first.
  fn set(&self, token: String) -> bool {
    let was_waiting = self.is_waiting();
    *self.slot.borrow_mut() = TokenSlot::Ready(token);
    was_waiting
  }

  /// Sleeps for `duration`, or until [`Self::wake`].
  async fn sleep_until_woken(&self, duration: Duration) {
    let (wake, woken) = oneshot::channel();
    *self.maybe_wake.borrow_mut() = Some(wake);
    select(woken, Box::pin(platform::sleep(duration))).await;
  }

  fn wake(&self) {
    if let Some(wake) = self.maybe_wake.borrow_mut().take() {
      // The sleep may have ended already.
      let _ = wake.send(());
    }
  }
}

impl AccessTokenSource for WebTokens {
  fn access_token(&self) -> Result<String, ApiError> {
    match &*self.slot.borrow() {
      TokenSlot::Waiting => Err(ApiError::Network("waiting for a fresh access token".to_owned())),
      TokenSlot::Ready(token) => Ok(token.clone()),
    }
  }

  fn dpop_prover(&self) -> Option<Arc<DpopProver>> {
    self.maybe_prover.borrow().clone()
  }

  fn id_token(&self) -> Option<String> {
    self.maybe_id_token.borrow().clone()
  }

  fn ask_for_new_id_token(&self) {
    self.wants_new_id_token.set(true);
    if core_worker::is_worker() {
      core_worker::ask_for_id_token();
    }
  }
}

/// Called once at startup by the sign-in code (or the guest page). `server_url` empty means the
/// page's own origin.
pub fn configure(auth: Rc<dyn Authenticator>, server_url: &str, page: PageKind) {
  let server_url = if server_url.is_empty() {
    web_sys::window()
      .and_then(|window| window.location().origin().ok())
      .unwrap_or_default()
  } else {
    server_url.to_owned()
  };
  SETUP.with(|setup| {
    *setup.borrow_mut() = Some(Setup {
      auth,
      server_url,
      page,
    })
  });
}

/// Whether this page can run the core (the page was configured for it).
pub fn is_available() -> bool {
  SETUP.with(|setup| setup.borrow().is_some())
}

/// Whether this tab shows the account's notifications: the store's owner, or a tab running its own
/// core (no Web Locks). Followers stay quiet, so several tabs notify once (e2ee.md §9.4).
pub fn is_notifying_tab() -> bool {
  RUNNING.with(|running| !matches!(running.borrow().as_ref(), Some(Running::Follower { .. })))
}

/// Calls `callback` whenever the core's data changed.
pub fn listen(callback: impl FnMut() + 'static) {
  LISTENERS.with(|listeners| listeners.borrow_mut().push(Rc::new(RefCell::new(callback))));
}

/// Whether this tab shows the app or the notice that another tab runs it (#744).
pub fn tab_state() -> TabState {
  TAB.with(Cell::get)
}

/// Calls `callback` whenever [`tab_state`] changed.
pub fn listen_tab(callback: impl FnMut() + 'static) {
  TAB_LISTENERS.with(|listeners| listeners.borrow_mut().push(Rc::new(RefCell::new(callback))));
}

/// How far the local store's catalog build is while one runs (issue #1127), or that the store
/// waits for files another tab's worker still holds (#2666): what the start screen shows.
pub fn store_opening() -> Option<StoreOpening> {
  STORE_OPENING.with(Cell::get)
}

/// Calls `callback` whenever [`store_opening`] changed.
pub fn listen_store_opening(callback: impl FnMut() + 'static) {
  STORE_OPENING_LISTENERS.with(|listeners| listeners.borrow_mut().push(Rc::new(RefCell::new(callback))));
}

fn set_store_opening(maybe_opening: Option<StoreOpening>) {
  if core_worker::is_worker() {
    if STORE_OPENING.with(|current| current.replace(maybe_opening)) != maybe_opening {
      core_worker::report_store_opening(maybe_opening);
    }
    return;
  }
  if STORE_OPENING.with(|current| current.replace(maybe_opening)) == maybe_opening {
    return;
  }
  let listeners: Vec<_> = STORE_OPENING_LISTENERS.with(|listeners| listeners.borrow().clone());
  for listener in listeners {
    if let Ok(mut callback) = listener.try_borrow_mut() {
      (*callback)();
    }
  }
}

/// "Use here": asks the active tab to hand the app over and runs the core here once it let go.
/// After a refusal because of a call, the next press ends that call (the user saw the warning).
pub async fn use_here() {
  let Some(follower) = current_follower() else {
    return;
  };
  let ends_call = tab_state().takeover.ends_call();
  update_tab(TabEvent::UseHere);
  // A tab that asked goes first when the lock comes free (`take_over_when_free`).
  follower.set_claiming(true);
  let activated = Box::pin(activation());
  let refused = Box::pin(follower.request_takeover(ends_call));
  let timeout = Box::pin(platform::sleep(TAKEOVER_TIMEOUT));
  let outcome = select(activated, select(refused, timeout)).await;
  follower.set_claiming(false);
  match outcome {
    Either::Left(_) => {},
    Either::Right((Either::Left((Some(blocker), _)), _)) => update_tab(TabEvent::Refused(blocker)),
    // The refusal channel closed or the time ran out: the active tab doesn't answer.
    Either::Right(_) => update_tab(TabEvent::TimedOut),
  }
}

/// Resolves when this tab becomes the active one.
fn activation() -> impl Future<Output = ()> {
  let (activated, receiver) = oneshot::channel();
  ACTIVATIONS.with(|waiting| waiting.borrow_mut().push(activated));
  async move {
    // A dropped sender (never, the list lives as long as the page) also ends the wait.
    let _ = receiver.await;
  }
}

/// The user closed the warning about the call in the active tab.
pub fn cancel_takeover() {
  update_tab(TabEvent::Cancel);
}

fn update_tab(event: TabEvent) {
  let (before, after) = TAB.with(|tab| {
    let before = tab.get();
    let after = before.apply(event);
    tab.set(after);
    (before, after)
  });
  if before == after {
    return;
  }
  let listeners: Vec<_> = TAB_LISTENERS.with(|listeners| listeners.borrow().clone());
  for listener in listeners {
    if let Ok(mut callback) = listener.try_borrow_mut() {
      (*callback)();
    }
  }
}

fn became_active(user: UserId) {
  session_storage_set(ACTIVE_TAB_KEY, Some(&user.to_string()));
  update_tab(TabEvent::BecameActive);
  let waiting: Vec<_> = ACTIVATIONS.with(|waiting| waiting.borrow_mut().drain(..).collect());
  for activated in waiting {
    // The waiting takeover may have timed out already.
    let _ = activated.send(());
  }
}

fn session_storage_set(key: &str, maybe_value: Option<&str>) {
  let Some(storage) = web_sys::window().and_then(|window| window.session_storage().ok().flatten()) else {
    return;
  };
  let result = match maybe_value {
    Some(value) => storage.set_item(key, value),
    None => storage.remove_item(key),
  };
  if result.is_err() {
    tracing::debug!(key, "could not write the session storage");
  }
}

fn session_storage_get(key: &str) -> Option<String> {
  web_sys::window()
    .and_then(|window| window.session_storage().ok().flatten())
    .and_then(|storage| storage.get_item(key).ok().flatten())
}

// Reference-counted signals, not arena ones: an arena signal belongs to the reactive owner that
// first touched it (the banner) and is disposed with it. The app unmounts when the tab hands the
// app to another tab, and reading the disposed signal when it takes the app back panicked (#2415).
thread_local! {
  /// This member's browser lacks what the core's worker needs (module workers, Web Locks, OPFS
  /// sync access handles), so the core runs in the page: `BrowserSupportBanner` says so (#2397).
  static IS_BROWSER_UNSUPPORTED: ArcRwSignal<bool> = ArcRwSignal::new(false);
  /// The user put the banner away for this session.
  static IS_BANNER_DISMISSED: ArcRwSignal<bool> =
    ArcRwSignal::new(session_storage_get(BROWSER_BANNER_KEY).is_some());
}

/// Where the banner's dismissal is kept for the session.
const BROWSER_BANNER_KEY: &str = "teamcraft.browserBannerDismissed";

/// Whether to show that this browser can't run the core in its worker (tracked).
pub fn shows_browser_unsupported() -> bool {
  IS_BROWSER_UNSUPPORTED.with(|signal| signal.get()) && !IS_BANNER_DISMISSED.with(|signal| signal.get())
}

/// The user put the banner away; it comes back in the next session.
pub fn dismiss_browser_unsupported() {
  session_storage_set(BROWSER_BANNER_KEY, Some("1"));
  IS_BANNER_DISMISSED.with(|signal| signal.try_set(true));
}

fn note_browser_unsupported() {
  if is_member_page() {
    IS_BROWSER_UNSUPPORTED.with(|signal| signal.try_set(true));
  }
}

/// Whether the core runs in this tab or in this tab's worker (not in another tab this one
/// follows). Calls need it: the device key that signs a call's keys stays with the core.
pub fn runs_here() -> bool {
  RUNNING.with(|running| {
    matches!(
      running.borrow().as_ref(),
      Some(Running::Owner { .. } | Running::Worker { .. })
    )
  })
}

/// What joining a conversation's call needs on the page (e2ee.md §8): the join token, the call's
/// verified devices and, with the core in this tab, its signer. With the core in the worker the
/// device key stays there and the worker signs ([`sign_call_key`], #2397).
pub struct PreparedCall {
  pub join: teamcraft_proto::CallJoinTokenResponse,
  pub user_id: UserId,
  pub device_id: teamcraft_proto::DeviceId,
  pub maybe_signer: Option<teamcraft_core::CallKeySigner>,
  pub devices: Vec<VerifiedDevice>,
  /// The recorder and notetaker bots: they come and go silently (#2493).
  pub bot_users: Vec<UserId>,
}

/// A join token, the signer (where the core runs in this tab) and the verified devices for the
/// conversation's call. Only in the tab that runs the core or its worker.
pub async fn prepare_call(conversation: ConversationId) -> Result<PreparedCall, String> {
  if let Some(link) = worker_link() {
    let answer = link
      .call(
        "core_prepare_call",
        serde_json::json!({ "conversation": conversation }),
      )
      .await?;
    let prepared: core_worker_messages::PreparedCallJson =
      serde_json::from_value(answer).map_err(|error| format!("unreadable call preparation: {error}"))?;
    return Ok(PreparedCall {
      join: prepared.join,
      user_id: prepared.user_id,
      device_id: prepared.device_id,
      maybe_signer: None,
      devices: checked_devices(&prepared.devices)?,
      bot_users: prepared.bot_users,
    });
  }
  let prepared = ask(|reply| Request::PrepareCall(conversation, reply)).await??;
  Ok(PreparedCall {
    join: prepared.join,
    user_id: prepared.user_id,
    device_id: prepared.device_id,
    maybe_signer: Some(prepared.signer),
    devices: prepared.devices,
    bot_users: prepared.bot_users,
  })
}

/// Signs this device's DAVE key binding for `call_id` in the core's worker, with the signer its
/// `core_prepare_call` for `conversation` kept (e2ee.md §8, #2397); the binding's bytes.
pub async fn sign_call_key(
  conversation: ConversationId,
  call_id: teamcraft_proto::CallId,
  dave_public_key: &[u8],
) -> Result<Vec<u8>, String> {
  let link = worker_link().ok_or("the core doesn't run in this tab's worker")?;
  let answer = link
    .call(
      "core_sign_call_key",
      serde_json::json!({
        "conversation": conversation,
        "call_id": call_id,
        "key": teamcraft_proto::Base64Bytes::new(dave_public_key.to_vec()),
      }),
    )
    .await?;
  let binding: teamcraft_proto::Base64Bytes =
    serde_json::from_value(answer).map_err(|error| format!("unreadable call key binding: {error}"))?;
  Ok(binding.into_vec())
}

/// The page's call ended or its calls stopped: the core's worker signs no binding for it any more
/// (`core_forget_call_signer`, e2ee.md §8). Nothing to do with the core in this page.
pub fn forget_call_signer() {
  if let Some(link) = worker_link() {
    wasm_bindgen_futures::spawn_local(async move {
      // A worker that is gone signs nothing anyway.
      let _ = link.call("core_forget_call_signer", Value::Null).await;
    });
  }
}

/// Whether the core runs in this tab's worker: the page's calls have the worker sign.
pub fn core_in_worker() -> bool {
  worker_link().is_some()
}

/// A ticket for measuring the link to the SFU before joining (#1959): on the pre-join screen, or
/// in `maybe_meeting`'s lobby. Only in the tab that runs the core or its worker.
pub async fn probe_ticket(
  maybe_meeting: Option<teamcraft_proto::MeetingId>,
) -> Result<teamcraft_proto::CallProbeTicketResponse, String> {
  if let Some(link) = worker_link() {
    let answer = link
      .call(
        "core_probe_ticket",
        serde_json::json!({ "meeting": maybe_meeting }),
      )
      .await?;
    return serde_json::from_value(answer).map_err(|error| format!("unreadable probe ticket: {error}"));
  }
  ask(|reply| Request::ProbeTicket(maybe_meeting, reply)).await?
}

/// The running call's verified devices afresh, after catching up the conversation's group: a
/// device added during the call joins it (e2ee.md §8.2). Only in the tab that runs the core or its
/// worker.
pub async fn call_devices(conversation: ConversationId) -> Result<Vec<VerifiedDevice>, String> {
  if let Some(link) = worker_link() {
    let answer = link
      .call(
        "core_call_devices",
        serde_json::json!({ "conversation": conversation }),
      )
      .await?;
    let devices: Vec<teamcraft_proto::Base64Bytes> =
      serde_json::from_value(answer).map_err(|error| format!("unreadable call devices: {error}"))?;
    return checked_devices(&devices);
  }
  ask(|reply| Request::CallDevices(conversation, reply)).await?
}

/// The devices the core in this page's worker verified: the only caller of
/// [`VerifiedDevice::from_bytes_verified_elsewhere_unchecked`]. The bytes come from the worker's
/// channel, which only this page's own core writes to; never pass it anything else.
fn checked_devices(devices: &[teamcraft_proto::Base64Bytes]) -> Result<Vec<VerifiedDevice>, String> {
  devices
    .iter()
    .map(|device| {
      VerifiedDevice::from_bytes_verified_elsewhere_unchecked(device.as_slice())
        .map_err(|error| error.to_string())
    })
    .collect()
}

/// [`VerifiedDevice::to_bytes_verified`] of each, for the page ([`checked_devices`]).
fn devices_for_page(devices: &[VerifiedDevice]) -> Result<Vec<teamcraft_proto::Base64Bytes>, String> {
  devices
    .iter()
    .map(|device| {
      device
        .to_bytes_verified()
        .map(teamcraft_proto::Base64Bytes::new)
        .map_err(|error| error.to_string())
    })
    .collect()
}

/// Whether the workspace requires an organization background behind the camera image for this
/// user (admin.md §3.5). Unknown restricts nothing, as on desktop.
pub async fn requires_org_background() -> bool {
  org_backgrounds().await.is_required()
}

/// The organization's call backgrounds and their rule for this user; unknown restricts nothing,
/// as on desktop.
pub async fn org_backgrounds() -> OrgBackgrounds {
  match query(ChatQuery::OrgBackgrounds).await {
    Ok(ChatAnswer::OrgBackgrounds { backgrounds }) => backgrounds,
    _ => OrgBackgrounds::default(),
  }
}

/// The picture file behind the camera for `effect` (#439): the user's own, decrypted, or the
/// organization's, hash-checked. Only in the tab that runs the core.
pub async fn background_picture(effect: BackgroundEffect) -> Result<Vec<u8>, String> {
  if let Some(link) = worker_link() {
    let answer = link
      .call("core_background_picture", serde_json::json!({ "effect": effect }))
      .await?;
    let picture: teamcraft_proto::Base64Bytes =
      serde_json::from_value(answer).map_err(|error| format!("unreadable background picture: {error}"))?;
    return Ok(picture.into_vec());
  }
  ask(|reply| Request::BackgroundPicture(effect, reply)).await?
}

/// Deletes the database of a guest device an earlier page left behind (closed without "Leave").
/// Best effort: a database another tab holds open stays until that tab closes.
pub async fn delete_stale_guest_store() {
  let Some(user) = load_string(GUEST_STORE_KEY) else {
    return;
  };
  match delete_store(&format!("teamcraft-{user}")).await {
    Ok(()) => store_string(GUEST_STORE_KEY, ""),
    Err(error) => tracing::debug!(%error, "could not delete an earlier guest device's database"),
  }
}

/// Answers one `core_*` command the way the desktop shell does.
pub async fn call(command: &str, args: Value) -> Result<Value, String> {
  match command {
    "core_start" => {
      let user: UserId = field(&args, "user")?;
      to_value(start(user).await?)
    },
    "core_stop" => {
      // Signing out of a tab that isn't set up yet leaves no keys of the attempt behind (#168).
      match current_link() {
        Some(CoreLink::Worker(link)) => {
          // An error means the worker's core isn't running: nothing to forget.
          let _ = link.call("core_forget_setup", Value::Null).await;
        },
        Some(CoreLink::Tab(_)) => {},
        None => {
          // An error means the core isn't running here: nothing to forget.
          let _ = ask(Request::ForgetUnfinishedSetup).await;
        },
      }
      stop();
      Ok(Value::Null)
    },
    // The page's calls hear it here; the core in the worker hears it there (#2397).
    "core_network_changed" if worker_link().is_some() => {
      crate::web_calls::network_changed();
      match current_link() {
        Some(link) => link.call(command, args).await,
        None => serve(command, args).await,
      }
    },
    _ => match current_link() {
      Some(link) => link.call(command, args).await,
      None => serve(command, args).await,
    },
  }
}

/// A call from a follower tab. Starting and stopping stay with the tab that asks: a follower's
/// start only asks where the core stands, its stop only ends its own link. A core in this tab's
/// worker answers the rest.
async fn serve_follower(command: String, args: Value) -> Result<Value, String> {
  match (command.as_str(), worker_link()) {
    ("core_stop", _) => Ok(Value::Null),
    (_, Some(link)) => link.call(&command, args).await,
    ("core_start", None) => to_value(ask(Request::Status).await?),
    (_, None) => serve(&command, args).await,
  }
}

/// A call from the page, in the core's worker (`core_worker`): what a follower tab may ask, and
/// what only the page that started the worker asks of it.
pub(crate) async fn serve_page_of_worker(command: &str, args: Value) -> Result<Value, String> {
  match command {
    "core_start" => to_value(ask(Request::Status).await?),
    "core_stop" => Ok(Value::Null),
    "core_forget_setup" => {
      ask(Request::ForgetUnfinishedSetup).await?;
      Ok(Value::Null)
    },
    "core_flush" => {
      ask(Request::Flush).await??;
      Ok(Value::Null)
    },
    "core_check_push" => {
      send(Request::CheckPush)?;
      Ok(Value::Null)
    },
    "core_close" => {
      close_in_worker().await;
      Ok(Value::Null)
    },
    // Only a page whose core runs here asks these: in the `tabs` module, like the JSON of the
    // chat, so a guest's download doesn't carry them (#2397).
    "core_prepare_call"
    | "core_sign_call_key"
    | "core_call_devices"
    | "core_probe_ticket"
    | "core_open_stream"
    | "core_read_stream"
    | "core_close_stream"
    | "core_forget_call_signer"
    | "core_background_picture" => {
      crate::areas::serve_worker_page_command(command.to_owned(), args)
        .await
        .map_err(|error| error.to_string())?
        .await
    },
    _ => serve(command, args).await,
  }
}

/// The commands of the page of this worker for its calls and streams (`serve_page_of_worker`),
/// in the `tabs` module (`areas::serve_worker_page_command`).
pub(crate) async fn serve_worker_page_command(command: String, args: Value) -> Result<Value, String> {
  let command = command.as_str();
  match command {
    "core_prepare_call" => {
      let conversation: ConversationId = field(&args, "conversation")?;
      let prepared = ask(|reply| Request::PrepareCall(conversation, reply)).await??;
      let answer = core_worker_messages::PreparedCallJson {
        join: prepared.join,
        user_id: prepared.user_id,
        device_id: prepared.device_id,
        devices: devices_for_page(&prepared.devices)?,
        bot_users: prepared.bot_users,
      };
      // The device key stays here; the page asks for each binding of this call only
      // (`core_sign_call_key`).
      // async-ok: a thread-local of the worker, not a signal.
      WORKER_CALL_SIGNER.with(|signer| {
        signer.borrow_mut().prepare(
          conversation,
          answer.join.call_id,
          Arc::new(crate::web_calls::CoreSigner(prepared.signer)),
        );
      });
      to_value(answer)
    },
    "core_sign_call_key" => {
      let conversation: ConversationId = field(&args, "conversation")?;
      let call_id: teamcraft_proto::CallId = field(&args, "call_id")?;
      let key: teamcraft_proto::Base64Bytes = field(&args, "key")?;
      let signer = WORKER_CALL_SIGNER
        // async-ok: a thread-local of the worker, not a signal.
        .with(|signer| signer.borrow().signer_for(conversation, call_id).cloned())
        .map_err(|refused| refused.to_string())?;
      let binding = crate::web_calls::sign_binding(signer, call_id, key.as_slice())?;
      to_value(teamcraft_proto::Base64Bytes::new(binding))
    },
    "core_call_devices" => {
      let conversation: ConversationId = field(&args, "conversation")?;
      let devices = ask(|reply| Request::CallDevices(conversation, reply)).await??;
      to_value(devices_for_page(&devices)?)
    },
    "core_forget_call_signer" => {
      // async-ok: a thread-local of the worker, not a signal.
      WORKER_CALL_SIGNER.with(|signer| signer.borrow_mut().forget());
      Ok(Value::Null)
    },
    "core_probe_ticket" => {
      let maybe_meeting: Option<teamcraft_proto::MeetingId> = field(&args, "meeting")?;
      to_value(ask(|reply| Request::ProbeTicket(maybe_meeting, reply)).await??)
    },
    "core_open_stream" => {
      let (conversation, message, file_id) = (
        field(&args, "conversation")?,
        field(&args, "message")?,
        field(&args, "file_id")?,
      );
      let opened = ask(|reply| Request::OpenStream {
        conversation,
        message,
        file_id,
        reply,
      })
      .await??;
      Ok(Value::String(opened.token.as_str().to_owned()))
    },
    "core_read_stream" => {
      let token: String = field(&args, "token")?;
      let token = MediaStreamToken::parse(&token).ok_or("not a stream's token")?;
      let start: u64 = field(&args, "start")?;
      let part = ask(|reply| Request::ReadStream { token, start, reply }).await??;
      to_value(StreamPartJson {
        bytes: teamcraft_proto::Base64Bytes::new(part.bytes.expose_secret().to_vec()),
        start: part.start,
        total: part.total_bytes,
        media_type: part.media_type.to_owned(),
      })
    },
    "core_close_stream" => {
      let token: String = field(&args, "token")?;
      if let Some(token) = MediaStreamToken::parse(&token) {
        drop(send(Request::CloseStream(token)));
      }
      Ok(Value::Null)
    },
    "core_background_picture" => {
      let effect: BackgroundEffect = field(&args, "effect")?;
      let picture = ask(|reply| Request::BackgroundPicture(effect, reply)).await??;
      to_value(teamcraft_proto::Base64Bytes::new(picture))
    },
    _ => Err(format!("unknown command {command}")),
  }
}

thread_local! {
  /// The call this worker's page prepared last, which alone it signs bindings for: the device key
  /// stays in the worker (`core_sign_call_key`, e2ee.md §8, #2397).
  static WORKER_CALL_SIGNER: RefCell<
    crate::worker_call_signer::WorkerCallSigner<Arc<dyn teamcraft_media::call_auth::CallBindingSigner>>,
  > = const { RefCell::new(crate::worker_call_signer::WorkerCallSigner::new()) };
}

/// Runs a command on this tab's core.
async fn serve(command: &str, args: Value) -> Result<Value, String> {
  match command {
    "core_status" => to_value(ask(Request::Status).await?),
    "core_connection" => to_value(connection_state()?),
    "core_caught_up" => to_value(ask(Request::CatchUp).await?),
    "core_network_changed" => {
      // Calls run in this tab too and hear the same signal (as on desktop); never in the worker.
      if !core_worker::is_worker() {
        crate::web_calls::network_changed();
      }
      send(Request::NetworkChanged)?;
      Ok(Value::Null)
    },
    "core_focus" => {
      send(Request::Focus(field(&args, "conversation")?))?;
      Ok(Value::Null)
    },
    "core_store_health" => to_value(ask(Request::StoreHealth).await?),
    "core_enroll" => {
      let request: EnrollRequest = field(&args, "request")?;
      ask(|reply| Request::Enroll(request, reply))
        .await?
        .map(|()| Value::Null)
    },
    "core_wipe_guest" => {
      ask(Request::WipeGuestStore).await??;
      Ok(Value::Null)
    },
    "core_own_key" => {
      let (fingerprint, code) = ask(Request::OwnKey).await??;
      Ok(serde_json::json!({ "fingerprint": fingerprint, "code": code }))
    },
    "core_guest_anchor" => {
      let (conversation, meeting) = (field(&args, "conversation")?, field(&args, "meeting")?);
      let fingerprint = field(&args, "fingerprint")?;
      ask(|reply| Request::GuestAnchor {
        conversation,
        meeting,
        fingerprint,
        reply,
      })
      .await??;
      Ok(Value::Null)
    },
    // The page itself asks typed ([`act`], [`query`], [`read`]); as JSON they only come from
    // another tab of the account, and are read in the `tabs` chunk (#1413, #1699).
    "core_action"
    | "core_query"
    | "core_snapshot"
    | "core_snapshot_changes"
    | "core_messages"
    | "core_thread" => {
      crate::areas::chat_request_from_json(command.to_owned(), args)
        .await
        .map_err(|error| error.to_string())?
        .await
    },
    // Only a follower tab asks for a file by command; it gets the bytes as base64 over the tab channel.
    "core_attachment" => {
      let (conversation, message, file_id) = (
        field(&args, "conversation")?,
        field(&args, "message")?,
        field(&args, "file_id")?,
      );
      // An older leader tab's follower sends none: a preview.
      let priority = field::<Option<AttachmentPriority>>(&args, "priority")?.unwrap_or_default();
      let plaintext = ask_attachment(conversation, message, file_id, priority).await?;
      Ok(Value::String(BASE64.encode(plaintext.expose_secret())))
    },
    "core_link_start" => {
      let device_name: String = field(&args, "device_name")?;
      ask(|reply| Request::LinkStart { device_name, reply }).await??;
      Ok(Value::Null)
    },
    "core_link_status" => to_value(ask(Request::LinkStatus).await?),
    "core_enable_push" => {
      let vapid_key: String = field(&args, "vapid_key")?;
      ask(|reply| Request::EnablePush { vapid_key, reply }).await??;
      Ok(Value::Null)
    },
    "core_link_cancel" => {
      send(Request::LinkCancel)?;
      Ok(Value::Null)
    },
    "core_reset_store" => {
      ask(Request::ResetStore).await??;
      Ok(Value::Null)
    },
    "core_approval_start" => {
      let code: String = field(&args, "code")?;
      ask(|reply| Request::ApprovalStart { code, reply }).await??;
      Ok(Value::Null)
    },
    "core_approval_confirm" => {
      let short_code: String = field(&args, "short_code")?;
      ask(|reply| Request::ApprovalConfirm { short_code, reply }).await??;
      Ok(Value::Null)
    },
    "core_approval_cancel" => {
      send(Request::ApprovalCancel)?;
      Ok(Value::Null)
    },
    "core_phone_link_start" => {
      ask(Request::PhoneLinkStart).await??;
      Ok(Value::Null)
    },
    "core_phone_link_status" => to_value(ask(Request::PhoneLinkStatus).await?),
    "core_link_announce" => {
      ask(Request::LinkAnnounce).await??;
      Ok(Value::Null)
    },
    "core_org_recovery_start" => {
      let maybe_previous: Option<RecoveryRequestId> = field(&args, "maybe_previous")?;
      to_value(
        ask(|reply| Request::OrgRecoveryStart {
          maybe_previous,
          reply,
        })
        .await??,
      )
    },
    "core_org_recovery_status" => to_value(ask(Request::OrgRecoveryStatus).await??),
    "core_passkey_credentials" => to_value(ask(Request::PasskeyCredentials).await??),
    "core_org_recovery_cancel" => {
      send(Request::OrgRecoveryCancel)?;
      Ok(Value::Null)
    },
    "core_link_requests" => to_value(ask(Request::LinkRequests).await?),
    "core_link_request_review" => {
      let id: String = field(&args, "id")?;
      ask(|reply| Request::LinkRequestReview { id, reply }).await??;
      Ok(Value::Null)
    },
    "core_link_request_reject" => {
      let id: String = field(&args, "id")?;
      ask(|reply| Request::LinkRequestReject { id, reply }).await??;
      Ok(Value::Null)
    },
    // Its readers are in the settings' module, with the card that asks (#1699). Not in the guest
    // build (#2571).
    #[cfg(feature = "member")]
    "core_data_export" => {
      crate::areas::data_export_command(args)
        .await
        .map_err(|error| error.to_string())?
        .await
    },
    other => Err(format!("{other} is not available in the browser")),
  }
}

/// Hands a chat action to the core (`core_action`), typed: the page's own UI never puts it into JSON
/// (#1413). The JSON reader of [`ChatAction`] was the largest single piece of the app every page
/// loads (0.29 MB before wasm-opt); it is in the `tabs` chunk now, which only a second tab of the
/// account loads ([`serve_chat_json`]).
pub async fn act(action: ChatAction) -> Result<(), String> {
  match current_link() {
    Some(link) => {
      crate::areas::act_in_owner_tab(link, action)
        .await
        .map_err(|error| error.to_string())?
        .await
    },
    None => ask(|reply| Request::Action(Box::new(action), reply)).await?,
  }
}

/// Asks the core a chat query (`core_query`), typed like [`act`].
pub async fn query(query: ChatQuery) -> Result<ChatAnswer, String> {
  match current_link() {
    Some(link) => {
      crate::areas::query_owner_tab(link, query)
        .await
        .map_err(|error| error.to_string())?
        .await
    },
    None => ask(|reply| Request::Query(query, reply)).await?,
  }
}

/// Reads the core's snapshot or a feed (`core_snapshot`, … as [`CoreRead`]), typed like [`act`].
pub(crate) async fn read(read: CoreRead) -> Result<CoreReadAnswer, String> {
  match current_link() {
    Some(link) => {
      crate::areas::read_in_owner_tab(link, read)
        .await
        .map_err(|error| error.to_string())?
        .await
    },
    None => read_here(read).await,
  }
}

/// A read from this tab's core.
async fn read_here(read: CoreRead) -> Result<CoreReadAnswer, String> {
  Ok(match read {
    CoreRead::Snapshot => CoreReadAnswer::Snapshot(Box::new(ask(Request::Snapshot).await??)),
    CoreRead::Changes(maybe_since) => CoreReadAnswer::Changes(Box::new(
      ask(|reply| Request::SnapshotChanges(maybe_since, reply)).await??,
    )),
    CoreRead::Messages {
      conversation,
      start,
      len,
    } => CoreReadAnswer::Messages(
      ask(|reply| Request::Messages {
        conversation,
        start,
        len,
        reply,
      })
      .await??,
    ),
    CoreRead::Thread { conversation, thread } => CoreReadAnswer::Thread(
      ask(|reply| Request::Thread {
        conversation,
        thread,
        reply,
      })
      .await??,
    ),
  })
}

/// Chat requests and reads as JSON, from another tab of the account (in the `tabs` chunk).
pub(crate) async fn serve_chat_json(command: String, args: Value) -> Result<Value, String> {
  match command.as_str() {
    "core_action" => {
      let action: ChatAction = field(&args, "action")?;
      ask(|reply| Request::Action(Box::new(action), reply)).await??;
      Ok(Value::Null)
    },
    "core_query" => {
      let query: ChatQuery = field(&args, "query")?;
      to_value(ask(|reply| Request::Query(query, reply)).await??)
    },
    "core_snapshot" => read_here(CoreRead::Snapshot).await?.to_json(),
    "core_snapshot_changes" => read_here(CoreRead::Changes(field(&args, "since")?))
      .await?
      .to_json(),
    "core_messages" => read_here(CoreRead::Messages {
      conversation: field(&args, "conversation")?,
      start: field(&args, "start")?,
      len: field(&args, "len")?,
    })
    .await?
    .to_json(),
    "core_thread" => read_here(CoreRead::Thread {
      conversation: field(&args, "conversation")?,
      thread: field(&args, "thread")?,
    })
    .await?
    .to_json(),
    other => Err(format!("{other} is not a chat request")),
  }
}

/// A follower tab's read, for the tab that runs the core (in the `tabs` chunk).
pub(crate) async fn read_in_owner_tab(link: CoreLink, read: CoreRead) -> Result<CoreReadAnswer, String> {
  let (command, args) = read.to_json();
  let answer = link.call(command, args).await?;
  read.answer_from_json(answer)
}

/// A follower tab's chat action, for the tab that runs the core (in the `tabs` chunk).
pub(crate) async fn act_in_owner_tab(link: CoreLink, action: ChatAction) -> Result<(), String> {
  let answer = link
    .call("core_action", serde_json::json!({ "action": action }))
    .await?;
  serde_json::from_value(answer).map_err(|error| format!("unreadable answer of core_action: {error}"))
}

/// A follower tab's chat query, for the tab that runs the core (in the `tabs` chunk).
pub(crate) async fn query_owner_tab(link: CoreLink, query: ChatQuery) -> Result<ChatAnswer, String> {
  let answer = link
    .call("core_query", serde_json::json!({ "query": query }))
    .await?;
  serde_json::from_value(answer).map_err(|error| format!("unreadable answer of core_query: {error}"))
}

/// One file of a message, downloaded and decrypted in memory, for the image viewer. A follower tab
/// gets it from the tab that runs the core.
pub async fn attachment(
  conversation: ConversationId,
  message: MessageId,
  file_id: String,
  priority: AttachmentPriority,
) -> Result<SecretBytes, String> {
  let Some(link) = current_link() else {
    return ask_attachment(conversation, message, file_id, priority).await;
  };
  let args = serde_json::json!({
    "conversation": conversation,
    "message": message,
    "file_id": file_id,
    "priority": priority,
  });
  let answer = link.call("core_attachment", args).await?;
  let encoded = answer.as_str().ok_or("unreadable answer of core_attachment")?;
  BASE64
    .decode(encoded)
    .map(SecretBytes::new)
    .map_err(|_| "unreadable answer of core_attachment".to_owned())
}

async fn ask_attachment(
  conversation: ConversationId,
  message: MessageId,
  file_id: String,
  priority: AttachmentPriority,
) -> Result<SecretBytes, String> {
  ask(|reply| Request::Attachment {
    conversation,
    message,
    file_id,
    priority,
    reply,
  })
  .await?
}

/// Opens a video of a message to play while it streams (#200); its token. Only the tab that runs
/// the core (or its worker, #2397) streams, and only while the service worker controls the page
/// (it answers the player's requests with what this page reads, `sw.js`); anywhere else the caller
/// opens the file whole.
pub async fn open_media_stream(
  conversation: ConversationId,
  message: MessageId,
  file_id: String,
) -> Result<MediaStreamToken, String> {
  let maybe_worker = worker_link();
  if maybe_worker.is_none() && current_link().is_some() {
    return Err("only the tab that runs the core streams".to_owned());
  }
  if !does_worker_stream().await {
    return Err("no service worker that streams controls the page".to_owned());
  }
  if let Some(link) = maybe_worker {
    let answer = link
      .call(
        "core_open_stream",
        serde_json::json!({ "conversation": conversation, "message": message, "file_id": file_id }),
      )
      .await?;
    return answer
      .as_str()
      .and_then(MediaStreamToken::parse)
      .ok_or_else(|| "unreadable answer of core_open_stream".to_owned());
  }
  ask(|reply| Request::OpenStream {
    conversation,
    message,
    file_id,
    reply,
  })
  .await?
  .map(|opened| opened.token)
}

/// Whether the worker that controls the page answers streams: an older one lets the request
/// through to the server. Asked once per page; a page without a worker asks again later (the
/// worker of a first visit takes over after the page loaded).
async fn does_worker_stream() -> bool {
  thread_local! {
    static DOES_STREAM: Cell<bool> = const { Cell::new(false) };
  }
  if DOES_STREAM.with(Cell::get) {
    return true;
  }
  let Some(window) = web_sys::window() else {
    return false;
  };
  if crate::service_worker::container().is_none_or(|container| container.controller().is_none()) {
    return false;
  }
  let answer = wasm_bindgen_futures::JsFuture::from(window.fetch_with_str(MEDIA_STREAM_READY_PATH)).await;
  let does_stream = answer
    .ok()
    .and_then(|response| response.dyn_into::<web_sys::Response>().ok())
    .is_some_and(|response| response.status() == 204);
  // async-ok: a thread-local Cell, not a signal.
  DOES_STREAM.with(|known| known.set(does_stream));
  does_stream
}

/// Closes a stream the page no longer plays.
pub fn close_media_stream(token: MediaStreamToken) {
  if let Some(link) = worker_link() {
    wasm_bindgen_futures::spawn_local(async move {
      // A core that stopped has no streams left to close.
      let _ = link
        .call(
          "core_close_stream",
          serde_json::json!({ "token": token.as_str() }),
        )
        .await;
    });
    return;
  }
  // A core that stopped has no streams left to close.
  drop(send(Request::CloseStream(token)));
}

/// A streamed read as the worker answers `core_read_stream` (#2397).
#[derive(Serialize, Deserialize)]
struct StreamPartJson {
  bytes: teamcraft_proto::Base64Bytes,
  start: u64,
  total: u64,
  media_type: String,
}

/// One read of a stream as the page answers the service worker with it.
struct ReadPart {
  bytes: SecretBytes,
  start: u64,
  total: u64,
  media_type: String,
}

/// One read of a stream, from this page's core or its worker's.
async fn read_media_stream(token: MediaStreamToken, start: u64) -> Result<ReadPart, String> {
  if let Some(link) = worker_link() {
    let answer = link
      .call(
        "core_read_stream",
        serde_json::json!({ "token": token.as_str(), "start": start }),
      )
      .await?;
    let part: StreamPartJson =
      serde_json::from_value(answer).map_err(|error| format!("unreadable streamed read: {error}"))?;
    return Ok(ReadPart {
      bytes: SecretBytes::new(part.bytes.into_vec()),
      start: part.start,
      total: part.total,
      media_type: part.media_type,
    });
  }
  let part = ask(|reply| Request::ReadStream { token, start, reply }).await??;
  Ok(ReadPart {
    bytes: part.bytes,
    start: part.start,
    total: part.total_bytes,
    media_type: part.media_type.to_owned(),
  })
}

/// Answers the service worker's read of a stream (`media_read`, from the player's range request)
/// through the port it sent: `{ bytes, start, total, type }` or `{ error }`.
fn answer_media_read(event: &web_sys::MessageEvent) {
  let data = event.data();
  let field = |name: &str| js_sys::Reflect::get(&data, &name.into()).ok();
  let maybe_token = field("token")
    .and_then(|token| token.as_string())
    .and_then(|token| MediaStreamToken::parse(&token));
  let maybe_start = field("start")
    .and_then(|start| start.as_f64())
    .filter(|start| *start >= 0.0);
  let Some(port) = event.ports().get(0).dyn_into::<web_sys::MessagePort>().ok() else {
    return;
  };
  let (Some(token), Some(start)) = (maybe_token, maybe_start) else {
    post_media_error(&port, "malformed read");
    return;
  };
  wasm_bindgen_futures::spawn_local(async move {
    // Invariant: a JavaScript number the worker parsed from a header is a whole offset.
    let start = start as u64;
    match read_media_stream(token, start).await {
      Ok(part) => {
        let reply = js_sys::Object::new();
        let bytes = js_sys::Uint8Array::from(part.bytes.expose_secret());
        let buffer = bytes.buffer();
        let set = |name: &str, value: &wasm_bindgen::JsValue| {
          // Deliberately ignored: setting a field of a fresh plain object can't fail.
          let _ = js_sys::Reflect::set(&reply, &name.into(), value);
        };
        set("bytes", &buffer);
        set("start", &(part.start as f64).into());
        set("total", &(part.total as f64).into());
        set("type", &part.media_type.into());
        // The buffer moves to the worker: no second copy of the plaintext stays in the page.
        let transfer = js_sys::Array::of1(&buffer);
        if let Err(error) = port.post_message_with_transferable(&reply, &transfer) {
          tracing::debug!(?error, "could not answer a streamed read");
        }
      },
      Err(error) => {
        tracing::debug!(%error, "could not read a streamed video");
        post_media_error(&port, &error);
      },
    }
  });
}

fn post_media_error(port: &web_sys::MessagePort, error: &str) {
  let reply = js_sys::Object::new();
  // Deliberately ignored: setting a field of a fresh plain object can't fail.
  let _ = js_sys::Reflect::set(&reply, &"error".into(), &error.into());
  if let Err(failure) = port.post_message(&reply) {
    tracing::debug!(?failure, "could not answer a streamed read");
  }
}

/// Runs a command the UI adapter queued: the shared ones here, the others in the split module of
/// the place of the app they come from (`CommandPart`, `areas.rs`, #1413). Their engine code then
/// loads with that place, not with every page; it is there already when the place asks.
#[cfg(feature = "member")]
async fn run_command(client: &mut WebClient, command: CoreCommand) -> Result<(), CoreError> {
  let running = match command.part() {
    CommandPart::Shared => return client.run_shared_command(command).await,
    CommandPart::Workspace => crate::areas::workspace_command(client, command).await,
    CommandPart::Admin => crate::areas::admin_command(client, command).await,
    CommandPart::Settings => crate::areas::settings_command(client, command).await,
    CommandPart::Dialogs => crate::areas::dialogs_command(client, command).await,
    CommandPart::Member => crate::areas::member_command(client, command).await,
    CommandPart::Calendar => crate::areas::calendar_command(client, command).await,
  };
  match running {
    Ok(running) => running.await,
    Err(error) => Err(part_not_loaded(&error)),
  }
}

/// The guest build (#2571) runs the shared commands only: the others come from a member's places
/// of the app, which a meeting guest's page doesn't have, and their code isn't in the build.
#[cfg(not(feature = "member"))]
async fn run_command(client: &mut WebClient, command: CoreCommand) -> Result<(), CoreError> {
  match command.part() {
    CommandPart::Shared => client.run_shared_command(command).await,
    part => {
      tracing::warn!(?part, "a member's command on a meeting guest's page");
      Err(CoreError::MemberOnly)
    },
  }
}

/// Runs an engine operation of a member's place of the app in that place's split module (#1413).
#[cfg(feature = "member")]
async fn run_engine_part(
  client: &mut WebClient,
  part: EnginePart,
  action: ChatAction,
) -> Result<(), CoreError> {
  let running = match part {
    EnginePart::Workspace => crate::areas::workspace_action(client, action).await,
    EnginePart::Settings => crate::areas::settings_action(client, action).await,
    EnginePart::Admin => crate::areas::admin_action(client, action).await,
  };
  match running {
    Ok(running) => running.await,
    Err(error) => Err(part_not_loaded(&error)),
  }
}

/// The guest build (#2571) has none of a member's places of the app, nor their engine operations.
#[cfg(not(feature = "member"))]
async fn run_engine_part(
  _client: &mut WebClient,
  part: EnginePart,
  _action: ChatAction,
) -> Result<(), CoreError> {
  tracing::warn!(?part, "a member's operation on a meeting guest's page");
  Err(CoreError::MemberOnly)
}

/// The chunk with the code of a request did not load: offline before it was ever cached, or a
/// deploy in between. Said as a network failure, which the request was: trying again later helps.
#[cfg(feature = "member")]
fn part_not_loaded(error: &SplitLoaderError) -> CoreError {
  tracing::warn!(%error, "the part of the app that runs a request did not load");
  CoreError::Api(ApiError::Network(format!(
    "a part of the app did not load: {error}"
  )))
}

/// `core_data_export`: a step of "Export my data" asked for in JSON (`areas::data_export_command`).
#[cfg(feature = "member")]
pub(crate) async fn data_export_json(args: Value) -> Result<Value, String> {
  let request: DataExportRequest = field(&args, "request")?;
  to_value(ask(|reply| Request::DataExport(request, reply)).await?)
}

fn field<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
  let value = args.get(name).cloned().unwrap_or(Value::Null);
  serde_json::from_value(value).map_err(|error| format!("bad argument {name}: {error}"))
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, String> {
  serde_json::to_value(value).map_err(|error| error.to_string())
}

/// Starts (or reuses) the core for `user` and reports where it stands. The core runs in this tab
/// when it gets the store's lock; otherwise this tab is inactive and follows the one that has it,
/// unless it is the active tab coming back from a reload.
async fn start(user: UserId) -> Result<CoreStatus, String> {
  let reuse = RUNNING.with(|running| {
    running
      .borrow()
      .as_ref()
      .is_some_and(|running| running.user() == user)
  });
  if !reuse {
    match web_tabs::try_own(user).await {
      Ownership::Owned(lock) => {
        start_owning(user, lock).await?;
        became_active(user);
      },
      // The store is SQLite in the page's mirror or the worker's pool: two tabs writing the mirror
      // would tear the database, and the worker needs the lock's holder; only the Web Lock keeps
      // tabs apart (e2ee.md §9.1, §9.4). Every supported browser has it.
      Ownership::Unsupported => {
        return Err("this browser has no Web Locks, which the local store needs".to_owned());
      },
      Ownership::Taken => start_where_taken(user).await?,
    }
  }
  let status = match current_link() {
    Some(link) => {
      let status = link.call("core_start", Value::Null).await?;
      serde_json::from_value(status).map_err(|error| error.to_string())?
    },
    None => ask(Request::Status).await?,
  };
  // The core opened the store, moving it to SQLite the first time.
  if runs_here() || current_link().is_some() {
    prefetch_sql_push(store_name(user));
  }
  Ok(status)
}

/// Runs the core of the tab that holds the store's lock: in a worker on OPFS (`core_worker`) for a
/// member who turned it on (#2397) or whose store lives there, unless the worker can't start; else in
/// this page on the IndexedDB mirror. A store on OPFS is never opened in the page (it can't): if its
/// worker can't start, the start fails and the user tries again. A worker that finds the store in
/// the page's mirror moves it into OPFS (e2ee.md §9.1, "One home").
async fn start_owning(user: UserId, lock: OwnerLock) -> Result<(), String> {
  let has_moved = has_moved(user).await;
  if !has_moved && !(is_member_page() && core_worker::is_wanted()) {
    return start_owner(user, Some(lock)).await;
  }
  match start_worker(user, lock).await {
    Ok(()) => Ok(()),
    Err((lock, failure)) if !has_moved => {
      tracing::warn!(%failure, "running the core in this page instead");
      if matches!(failure, StartFailure::Unsupported(_)) {
        note_browser_unsupported();
      }
      start_owner(user, Some(lock)).await
    },
    Err((_, failure)) => Err(failure.to_string()),
  }
}

/// Whether a member's store lives on OPFS (`core_worker`, `store_home`): then only a worker opens it.
async fn has_moved(user: UserId) -> bool {
  if !is_member_page() {
    return false;
  }
  // The files alone, not their content: the worker of the page before may still hold them (#2397).
  let home = match crate::areas::store_home(store_name(user)).await {
    Ok(probe) => probe.await,
    Err(error) => Err(StoreError::Database(format!(
      "the signed-in app's module didn't load: {error}"
    ))),
  };
  match home {
    Ok(home) => home == StoreHome::Worker,
    Err(error) => {
      // Nothing says it isn't there: only the worker may open it.
      tracing::warn!(%error, "could not tell where the local store is; opening it in a worker");
      true
    },
  }
}

/// Starts the core in a worker of this tab (`core_worker`), which holds the store's lock for it.
/// Gives the lock back when the worker didn't start.
async fn start_worker(user: UserId, lock: OwnerLock) -> Result<(), (OwnerLock, StartFailure)> {
  let (auth, server_url) = match setup() {
    Ok(setup) => setup,
    Err(error) => return Err((lock, StartFailure::Failed(error))),
  };
  let tokens = match first_tokens(&auth).await {
    Ok(tokens) => tokens,
    Err(error) => return Err((lock, StartFailure::Failed(error))),
  };
  let name = store_name(user);
  // What the core in the page does when it opens the store; the worker has no window for it.
  announce_database(&name);
  request_persistent_storage();
  let start = WorkerStart {
    user,
    server_url,
    maybe_token: tokens.current(),
    maybe_id_token: tokens.maybe_id_token.borrow().clone(),
    is_bound: tokens.maybe_prover.borrow().is_some(),
    is_visible: is_page_visible(),
    was_store_ready: load_string(&store_ready_key(user)).is_some(),
  };
  let events_tokens = tokens.clone();
  let on_event = move |event| on_worker_event(user, &events_tokens, event);
  // The link's code is in `tabs`: it loads first.
  let starting = match crate::areas::start_core_worker(start, Box::new(on_event)).await {
    Ok(starting) => starting,
    Err(error) => return Err((lock, StartFailure::Failed(error.to_string()))),
  };
  let link = match starting.await {
    Ok(link) => link,
    Err(failure) => return Err((lock, failure)),
  };
  let maybe_channel = match OwnerChannel::open(user, serve_follower, on_takeover_request) {
    Ok(channel) => Some(channel),
    Err(error) => return Err((lock, StartFailure::Failed(error))),
  };
  tracing::info!("TeamCraft runs its local data in a worker");
  watch_worker();
  watch_page_lifecycle(Lifecycle::Worker(Rc::downgrade(&link)));
  keep_token_fresh(auth, tokens, link.alive(), Some(Rc::downgrade(&link)));
  // Replacing a running core (another account signed in) drops it, which ends it.
  // async-ok: a thread-local, not a signal.
  RUNNING.with(|running| {
    *running.borrow_mut() = Some(Running::Worker {
      user,
      link,
      maybe_channel,
      _lock: lock,
    })
  });
  Ok(())
}

/// A notice of the core's worker, in its page.
fn on_worker_event(user: UserId, tokens: &WebTokens, event: WorkerEvent) {
  match event {
    WorkerEvent::Changed { is_local: true } => notify_local(),
    WorkerEvent::Changed { is_local: false } => notify_changed(),
    WorkerEvent::StoreOpening(maybe_opening) => set_store_opening(maybe_opening),
    WorkerEvent::Failure(failure) => crate::feedback::report_background_failure(failure),
    WorkerEvent::StoreReady => store_string(&store_ready_key(user), "1"),
    WorkerEvent::WantsIdToken => {
      tokens.wants_new_id_token.set(true);
      tokens.wake();
    },
  }
}

/// The server's address and who signs the requests, as the page configured them.
fn setup() -> Result<(Rc<dyn Authenticator>, String), String> {
  SETUP
    .with(|setup| {
      setup
        .borrow()
        .as_ref()
        .map(|setup| (setup.auth.clone(), setup.server_url.clone()))
    })
    .ok_or_else(|| "the web client is not configured".to_owned())
}

/// The first token must be there before the core makes its first request, unless the app started
/// from the cached account: then the core opens the local data at once and connects when the
/// server confirmed the account (issue #778, auth/account_gate.rs).
async fn first_tokens(auth: &Rc<dyn Authenticator>) -> Result<WebTokens, String> {
  if auth.is_account_unconfirmed() {
    return Ok(WebTokens::new(TokenSlot::Waiting));
  }
  let first = auth
    .access_token()
    .await
    .map_err(|error: AuthError| error.to_string())?;
  let tokens = WebTokens::new(TokenSlot::Ready(first));
  tokens.set_prover(auth.dpop_prover().await);
  *tokens.maybe_id_token.borrow_mut() = auth.id_token();
  Ok(tokens)
}

/// The name of the account's store (IndexedDB database and OPFS directory).
fn store_name(user: UserId) -> String {
  format!("teamcraft-{user}")
}

/// Where the page notes that the account's store was set up on this device.
fn store_ready_key(user: UserId) -> String {
  format!("{STORE_READY_PREFIX}{user}")
}

/// Runs the core in the worker (`core_worker`): an owner without a lock, its page holds it. Returns
/// the core's token copy, which the page keeps fresh through the worker.
pub(crate) fn start_in_worker(
  user: UserId,
  server_url: String,
  maybe_token: Option<String>,
  maybe_id_token: Option<String>,
  maybe_prover: Option<Arc<DpopProver>>,
) -> WebTokens {
  let tokens = match maybe_token {
    Some(token) => WebTokens::new(TokenSlot::Ready(token)),
    None => WebTokens::new(TokenSlot::Waiting),
  };
  tokens.set_prover(maybe_prover);
  *tokens.maybe_id_token.borrow_mut() = maybe_id_token;
  let (sender, receiver) = mpsc::unbounded();
  let connection = ConnectionStatus::new();
  let start = CoreStart {
    server_url,
    user,
    tokens: tokens.clone(),
    connection: connection.clone(),
    maybe_lock: None,
    requests: receiver,
  };
  let (ended, is_ended) = oneshot::channel();
  WORKER_CORE_ENDED.with(|current| *current.borrow_mut() = Some(is_ended));
  wasm_bindgen_futures::spawn_local(async move {
    match crate::areas::run_core(start).await {
      Ok(running) => running.await,
      // The requests' receiver went with the start: the page's requests fail as for a core that
      // stopped, and the page sees the core end below.
      Err(error) => tracing::error!(%error, "the core's module did not load"),
    }
    // The page may have stopped waiting.
    let _ = ended.send(());
  });
  RUNNING.with(|running| {
    *running.borrow_mut() = Some(Running::Owner {
      user,
      requests: sender,
      connection,
      maybe_channel: None,
    })
  });
  tokens
}

/// What a core in this page or its worker starts with (`areas::run_core`).
pub(crate) struct CoreStart {
  server_url: String,
  user: UserId,
  tokens: WebTokens,
  connection: ConnectionStatus,
  maybe_lock: Option<OwnerLock>,
  requests: mpsc::UnboundedReceiver<Request>,
}

/// Runs the core until it is closed or its requests' sender is dropped. Called through
/// `areas::run_core`: the engine is in a module of its own, which the desktop app's page never
/// loads (its core runs in the shell, #2384).
pub(crate) async fn run_core(start: CoreStart) {
  let CoreStart {
    server_url,
    user,
    tokens,
    connection,
    maybe_lock,
    requests,
  } = start;
  Core::new(server_url, user, tokens, connection, maybe_lock)
    .run(requests)
    .await;
}

/// In the worker: a token from the page for the core's copy.
pub(crate) fn take_worker_token(tokens: &WebTokens, token: String, maybe_id_token: Option<String>) {
  *tokens.maybe_id_token.borrow_mut() = maybe_id_token;
  if tokens.set(token)
    && let Err(error) = send(Request::NetworkChanged)
  {
    tracing::debug!(%error, "the core is gone before its first token");
  }
}

/// In the worker: saves what the core wrote, stops it and waits until it let go of the store, whose
/// files the next owner opens (a handover, e2ee.md §9.4).
async fn close_in_worker() {
  match ask(Request::Flush).await {
    Ok(Ok(())) => {},
    Ok(Err(error)) => tracing::warn!(%error, "local data not saved before closing"),
    Err(error) => tracing::debug!(%error, "no core to save before closing"),
  }
  stop();
  // async-ok: a thread-local, not a signal.
  if let Some(ended) = WORKER_CORE_ENDED.with(|current| current.borrow_mut().take()) {
    // A dropped sender also means the core is gone.
    let _ = ended.await;
  }
}

/// In the worker: the page is hidden, frozen or closing; the store saves its index and flushes.
pub(crate) fn write_store_now() {
  let maybe_store = LIFECYCLE.with(|lifecycle| match &*lifecycle.borrow() {
    Lifecycle::Store(store) => store.upgrade(),
    Lifecycle::Worker(_) => None,
  });
  if let Some(store) = maybe_store {
    store.write_now();
  }
}

/// Runs the core in this tab. With a lock, other tabs of the account can reach it.
async fn start_owner(user: UserId, maybe_lock: Option<OwnerLock>) -> Result<(), String> {
  {
    let (auth, server_url) = setup()?;
    let tokens = first_tokens(&auth).await?;
    let (sender, receiver) = mpsc::unbounded();
    let maybe_channel = match maybe_lock.is_some() {
      true => Some(OwnerChannel::open(user, serve_follower, on_takeover_request)?),
      false => None,
    };
    let connection = ConnectionStatus::new();
    let start = CoreStart {
      server_url,
      user,
      tokens: tokens.clone(),
      connection: connection.clone(),
      maybe_lock,
      requests: receiver,
    };
    // A module that can't load (offline before it was cached, a deploy in between) fails the
    // start, which the sign-in shows with its retry; the lock went with the start and is free again.
    let running = crate::areas::run_core(start)
      .await
      .map_err(|error| format!("the core's module did not load: {error}"))?;
    watch_worker();
    let generation = std::rc::Rc::new(());
    keep_token_fresh(auth, tokens, Rc::downgrade(&generation), None);
    wasm_bindgen_futures::spawn_local(async move {
      running.await;
      drop(generation);
    });
    // Replacing a running core (another account signed in) drops its sender, which stops it.
    // async-ok: a thread-local, not a signal.
    RUNNING.with(|running| {
      *running.borrow_mut() = Some(Running::Owner {
        user,
        requests: sender,
        connection,
        maybe_channel,
      })
    });
  }
  Ok(())
}

/// Another tab holds the store at this tab's start: this tab follows it, and takes over by itself
/// when the lock comes free. A reloaded active tab claims it, so it wins that moment over the other
/// inactive tabs, and waits briefly for it; any other tab shows the notice.
async fn start_where_taken(user: UserId) -> Result<(), String> {
  let follower = start_follower(user)?;
  let maybe_was_active_for = session_storage_get(ACTIVE_TAB_KEY);
  if on_taken(maybe_was_active_for.as_deref(), &user.to_string()) == OnTaken::WaitForOwnLock {
    follower.set_claiming(true);
    let waited = select(Box::pin(activation()), Box::pin(platform::sleep(RELOAD_GRACE))).await;
    follower.set_claiming(false);
    if matches!(waited, Either::Left(_)) {
      return Ok(());
    }
  }
  session_storage_set(ACTIVE_TAB_KEY, None);
  update_tab(TabEvent::FoundActiveElsewhere);
  Ok(())
}

/// Follows the tab that owns the store; takes over when the user asks ([`use_here`]) or the owner
/// goes away ([`take_over_when_free`]).
fn start_follower(user: UserId) -> Result<Rc<Follower>, String> {
  tracing::info!("TeamCraft is open in another tab");
  let follower = Rc::new(Follower::join(user, notify_local)?);
  RUNNING.with(|running| {
    *running.borrow_mut() = Some(Running::Follower {
      user,
      follower: follower.clone(),
    })
  });
  watch_focus();
  wasm_bindgen_futures::spawn_local(take_over_when_free(user));
  Ok(follower)
}

/// Waits for the store's lock; once the owner let go (closed, crashed, discarded, or handed over),
/// the tab that gets it asks the other inactive tabs and keeps it only if it is the one that
/// should run the app: the one where "Use here" was pressed, else the one focused last. Otherwise
/// it passes the lock on and waits again behind them.
async fn take_over_when_free(user: UserId) {
  let mut yields_in_row = 0;
  loop {
    let Some(lock) = web_tabs::wait_to_own(user).await else {
      return;
    };
    // Signed out, another account, or active already: dropping the lock hands it on.
    let Some(follower) = follower_of(user) else {
      return;
    };
    let others = follower.roll_call().await;
    if follower_of(user).is_none() {
      return;
    }
    if !keeps_lock(&follower.candidate(), &others, yields_in_row) {
      yields_in_row += 1;
      drop(lock);
      // A moment for the tab it should go to, which waits in the queue already.
      let jitter_ms = 50.0 + js_sys::Math::random() * 100.0;
      platform::sleep(Duration::from_millis(jitter_ms as u64)).await;
      continue;
    }
    match start_owning(user, lock).await {
      Ok(()) => {
        tracing::info!("TeamCraft runs in this tab now");
        became_active(user);
        notify_local();
      },
      Err(error) => tracing::error!(%error, "could not take over the local data"),
    }
    return;
  }
}

/// The follower of `user`'s owner, while this tab is one.
fn follower_of(user: UserId) -> Option<Rc<Follower>> {
  RUNNING.with(|running| match &*running.borrow() {
    Some(Running::Follower {
      user: following,
      follower,
    }) if *following == user => Some(follower.clone()),
    _ => None,
  })
}

/// Notes when this tab was last focused or shown, for the choice of the next active tab. Once per
/// page.
fn watch_focus() {
  if IS_WATCHING_FOCUS.with(|is_watching| is_watching.replace(true)) {
    return;
  }
  let Some(window) = web_sys::window() else {
    return;
  };
  let on_focus = wasm_bindgen::closure::Closure::<dyn Fn()>::new(|| {
    let is_visible = web_sys::window()
      .and_then(|window| window.document())
      .is_some_and(|document| !document.hidden());
    if is_visible && let Some(follower) = current_follower() {
      follower.mark_focused();
    }
  });
  let mut is_listening = window
    .add_event_listener_with_callback("focus", on_focus.as_ref().unchecked_ref())
    .is_ok();
  if let Some(document) = window.document() {
    is_listening &= document
      .add_event_listener_with_callback("visibilitychange", on_focus.as_ref().unchecked_ref())
      .is_ok();
  }
  if !is_listening {
    tracing::debug!("could not watch the tab's focus");
  }
  // The listeners live as long as the page.
  on_focus.forget();
}

/// Another tab asks for the app. A running call refuses it unless the user there agreed to end it.
fn on_takeover_request(ends_call: bool) -> Option<Blocker> {
  match answer_takeover(crate::web_calls::is_in_call(), ends_call) {
    TakeoverAnswer::Refuse(blocker) => {
      tracing::info!(?blocker, "another tab asked for the app; refused");
      Some(blocker)
    },
    TakeoverAnswer::HandOver { .. } => {
      wasm_bindgen_futures::spawn_local(hand_over());
      None
    },
  }
}

/// Lets another tab run the app: stops the calls (ending a call the user agreed to end), stores the
/// drafts and waits for IndexedDB to have the outbox, then stops the core, whose lock goes to the
/// waiting tab. This tab then follows it and says so.
async fn hand_over() {
  let Some((user, maybe_link)) = RUNNING.with(|running| match &*running.borrow() {
    Some(Running::Owner { user, .. }) => Some((*user, None)),
    Some(Running::Worker { user, link, .. }) => Some((*user, Some(link.clone()))),
    _ => None,
  }) else {
    return;
  };
  // The calls stop with the core here: a running call ends (the user agreed, else there is none
  // and the takeover would have been refused), a ringtone stops, and the call module starts again
  // only when this tab is the active one again (#440).
  crate::web_calls::stop_calls().await;
  persist_drafts().await;
  match maybe_link {
    // The worker saves and lets go of the store's files before the lock goes (`WorkerLink::close`).
    Some(link) => {
      flush_before("handing over").await;
      link.close().await;
    },
    None => flush_before("handing over").await,
  }
  if !is_owner_of(user) {
    return;
  }
  tracing::info!("TeamCraft moved to another tab");
  session_storage_set(ACTIVE_TAB_KEY, None);
  // Replacing the owner drops the core's requests, which stops it and releases the lock.
  if let Err(error) = start_follower(user).map(drop) {
    tracing::warn!(%error, "could not follow the other tab");
    stop();
  }
  update_tab(TabEvent::HandedAway);
  notify_local();
}

/// Whether this tab still runs the core of `user`.
fn is_owner_of(user: UserId) -> bool {
  RUNNING.with(|running| {
    matches!(
      &*running.borrow(),
      Some(Running::Owner { user: owner, .. } | Running::Worker { user: owner, .. }) if *owner == user
    )
  })
}

/// The page is about to go to the identity provider: what the user just typed is saved first, like at
/// a handover. Nothing to do without a core.
pub async fn save_before_leaving() {
  if RUNNING.with(|running| running.borrow().is_none()) {
    return;
  }
  persist_drafts().await;
  if runs_here() || worker_link().is_some() {
    flush_before("leaving").await;
  }
}

/// Waits until the store has what the core wrote, in this page or its worker, but no longer than
/// [`HANDOVER_FLUSH_TIMEOUT`]: `moment` names what comes next, for the log.
async fn flush_before(moment: &str) {
  let flushed: Pin<Box<dyn Future<Output = Result<(), String>>>> = match worker_link() {
    Some(link) => Box::pin(async move { link.call("core_flush", Value::Null).await.map(drop) }),
    None => Box::pin(async { ask(Request::Flush).await? }),
  };
  match select(flushed, Box::pin(platform::sleep(HANDOVER_FLUSH_TIMEOUT))).await {
    Either::Left((Ok(()), _)) => {},
    Either::Left((Err(error), _)) => tracing::warn!(%error, moment, "local data not saved"),
    Either::Right(_) => tracing::warn!(moment, "local data still being saved; going on anyway"),
  }
}

/// Asks the composers to store their drafts now, then gives their writes a moment to reach the
/// core's queue ahead of the flush.
async fn persist_drafts() {
  if let Some(window) = web_sys::window()
    && let Ok(event) = web_sys::Event::new(PERSIST_DRAFTS_EVENT)
    && window.dispatch_event(&event).is_err()
  {
    tracing::debug!("could not ask the composers for their drafts");
  }
  platform::sleep(Duration::from_millis(100)).await;
}

/// Where this tab's commands go when the core doesn't run in the page: the owner tab, or the core's
/// worker.
fn current_link() -> Option<CoreLink> {
  RUNNING.with(|running| match &*running.borrow() {
    Some(Running::Follower { follower, .. }) => Some(CoreLink::Tab(follower.clone())),
    Some(Running::Worker { link, .. }) => Some(CoreLink::Worker(link.clone())),
    _ => None,
  })
}

/// The worker running this tab's core, while it does.
fn worker_link() -> Option<Rc<WorkerLink>> {
  RUNNING.with(|running| match &*running.borrow() {
    Some(Running::Worker { link, .. }) => Some(link.clone()),
    _ => None,
  })
}

fn current_follower() -> Option<Rc<Follower>> {
  RUNNING.with(|running| match &*running.borrow() {
    Some(Running::Follower { follower, .. }) => Some(follower.clone()),
    _ => None,
  })
}

/// The owner's connection; a follower's calls are answered by the owner.
fn connection_state() -> Result<CoreConnection, String> {
  RUNNING.with(|running| match &*running.borrow() {
    Some(Running::Owner { connection, .. }) => Ok(connection.get().into()),
    Some(Running::Follower { .. }) => Err("the core runs in another tab".to_owned()),
    Some(Running::Worker { .. }) => Err("the core runs in this tab's worker".to_owned()),
    None => Err("the core has not been started".to_owned()),
  })
}

fn stop() {
  RUNNING.with(|running| *running.borrow_mut() = None);
}

fn send(request: Request) -> Result<(), String> {
  RUNNING.with(|running| match &*running.borrow() {
    Some(Running::Owner { requests, .. }) => requests.unbounded_send(request).map_err(|_| stopped()),
    Some(Running::Follower { .. }) => Err("the core runs in another tab".to_owned()),
    Some(Running::Worker { .. }) => Err("the core runs in this tab's worker".to_owned()),
    None => Err("the core has not been started".to_owned()),
  })
}

/// Asks this tab's core and waits for its answer, each side in a browser task of its own.
///
/// The request and the answer travel through futures channels, which wake their receiver in the
/// same task (wasm-bindgen's queue runs on microtasks). Without the hand-overs, what the UI does
/// before it asks, the core's answer and what the UI does with it ran as one task: on a return
/// after an absence the first render of the shell, the core's reads for it (`ui_activity`, the
/// open channel's rows) and their rendering held the page for 1.3 s at the perf test's CPU
/// slowdown (issue #2655), though each part alone is well below that. The hand-overs go ahead of
/// the core's own (`yield_ahead`): behind them, every read the user waits for queued after a slice
/// of the catch-up, twice, and channel switches during a catch-up took up to 1.4 s at the 95th
/// percentile. In the core's worker the requests come by `postMessage` and the answers leave by
/// it, which are such boundaries already.
async fn ask<T>(build: impl FnOnce(oneshot::Sender<T>) -> Request) -> Result<T, String> {
  let is_beside_ui = !core_worker::is_worker();
  let (reply, answer) = oneshot::channel();
  if is_beside_ui {
    platform::yield_ahead().await;
  }
  send(build(reply))?;
  let answer = answer.await.map_err(|_| stopped());
  if is_beside_ui {
    platform::yield_ahead().await;
  }
  answer
}

fn stopped() -> String {
  "the core is not running".to_owned()
}

/// Renews the core's token copy from the page's session until the core stops. With `maybe_link`,
/// `tokens` is the page's mirror of the copy in the core's worker, which gets each token too.
fn keep_token_fresh(
  auth: Rc<dyn Authenticator>,
  tokens: WebTokens,
  alive: std::rc::Weak<()>,
  maybe_link: Option<std::rc::Weak<WorkerLink>>,
) {
  wasm_bindgen_futures::spawn_local(async move {
    let mut first_token_wait = FIRST_TOKEN_RETRY;
    loop {
      if !tokens.is_waiting() {
        platform::sleep(TOKEN_REFRESH).await;
        if alive.upgrade().is_none() {
          return;
        }
      }
      match auth.access_token().await {
        Ok(token) => {
          // The key goes first: the token needs it.
          tokens.set_prover(auth.dpop_prover().await);
          if tokens.wants_new_id_token.take() {
            auth.refresh_id_token().await;
          }
          *tokens.maybe_id_token.borrow_mut() = auth.id_token();
          match maybe_link.as_ref().map(std::rc::Weak::upgrade) {
            // The worker's core hears of its first token itself.
            Some(Some(link)) => {
              let is_bound = tokens.maybe_prover.borrow().is_some();
              link.send_token(token.clone(), tokens.maybe_id_token.borrow().clone(), is_bound);
              // async-ok: the page's mirror of the core's token copy, not a signal.
              tokens.set(token);
            },
            Some(None) => return,
            None => {
              // async-ok: the core's copy of the token, not a signal.
              if tokens.set(token)
                && let Err(error) = send(Request::NetworkChanged)
              {
                tracing::debug!(%error, "the core is gone before its first token");
              }
            },
          }
        },
        Err(error) if tokens.is_waiting() => tracing::debug!(%error, "no access token yet"),
        Err(error) => tracing::warn!(%error, "could not renew the access token"),
      }
      if tokens.is_waiting() {
        tokens.sleep_until_woken(first_token_wait).await;
        first_token_wait = (first_token_wait * 2).min(FIRST_TOKEN_RETRY_MAX);
      }
      if alive.upgrade().is_none() {
        return;
      }
    }
  });
}

/// Tells this tab's UI, and the follower tabs, that the core's data changed.
fn notify_changed() {
  if core_worker::is_worker() {
    core_worker::notify_page(false);
    return;
  }
  RUNNING.with(|running| {
    if let Some(
      Running::Owner {
        maybe_channel: Some(channel),
        ..
      }
      | Running::Worker {
        maybe_channel: Some(channel),
        ..
      },
    ) = &*running.borrow()
    {
      channel.announce_change();
    }
  });
  notify_local();
}

fn notify_local() {
  if core_worker::is_worker() {
    core_worker::notify_page(true);
    return;
  }
  let listeners: Vec<_> = LISTENERS.with(|listeners| listeners.borrow().clone());
  for listener in listeners {
    if let Ok(mut callback) = listener.try_borrow_mut() {
      (*callback)();
    }
  }
}

enum Request {
  Status(oneshot::Sender<CoreStatus>),
  /// Answers once the gateway connection is up and the catch-up its connect ran is done (at once
  /// while connected): the shell follows a link to a conversation the stored lists lack only then
  /// (`history.rs`). A dropped receiver costs nothing.
  CatchUp(oneshot::Sender<()>),
  StoreHealth(oneshot::Sender<StoreHealth>),
  /// Waits until IndexedDB has everything written so far (before another tab takes over).
  Flush(oneshot::Sender<Result<(), String>>),
  /// The service worker saw the browser change the push subscription.
  CheckPush,
  Enroll(EnrollRequest, oneshot::Sender<Result<(), String>>),
  /// A guest leaves: this device's database is deleted (guest devices only).
  WipeGuestStore(oneshot::Sender<Result<(), String>>),
  /// This device's identity key fingerprint and key code (a guest's page shows the code and reports
  /// the fingerprint with its device).
  OwnKey(oneshot::Sender<Result<(String, String), String>>),
  /// A guest's page keeps the organizer's key from the link for a conversation, and the meeting
  /// whose admitters it checks (e2ee.md §4.6).
  GuestAnchor {
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    fingerprint: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  Snapshot(oneshot::Sender<Result<ChatSnapshot, String>>),
  /// What changed in the snapshot since the reader's cursor (issue #246).
  SnapshotChanges(
    Option<SnapshotCursor>,
    oneshot::Sender<Result<SnapshotChanges, String>>,
  ),
  Messages {
    conversation: ConversationId,
    start: usize,
    len: usize,
    reply: oneshot::Sender<Result<MessageWindow, String>>,
  },
  Thread {
    conversation: ConversationId,
    thread: ThreadId,
    reply: oneshot::Sender<Result<Vec<Message>, String>>,
  },
  Action(Box<ChatAction>, oneshot::Sender<Result<(), String>>),
  Query(ChatQuery, oneshot::Sender<Result<ChatAnswer, String>>),
  Attachment {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
    priority: AttachmentPriority,
    reply: oneshot::Sender<Result<SecretBytes, String>>,
  },
  /// A video to play while it streams (#200, `teamcraft_core::media_stream`).
  OpenStream {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
    reply: oneshot::Sender<Result<OpenedStream, String>>,
  },
  ReadStream {
    token: MediaStreamToken,
    start: u64,
    reply: oneshot::Sender<Result<StreamPart, String>>,
  },
  CloseStream(MediaStreamToken),
  LinkStart {
    device_name: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  LinkStatus(oneshot::Sender<LinkStatus>),
  EnablePush {
    vapid_key: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  LinkCancel,
  /// The local database is unreadable: delete it and start this device afresh (issue #160).
  ResetStore(oneshot::Sender<Result<(), String>>),
  /// The user signs out: drop what an unfinished enrollment kept (issue #168).
  ForgetUnfinishedSetup(oneshot::Sender<()>),
  ApprovalStart {
    code: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  ApprovalConfirm {
    short_code: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  ApprovalCancel,
  /// Signed-in device: show a code for a new phone to scan (issue #998).
  PhoneLinkStart(oneshot::Sender<Result<(), String>>),
  PhoneLinkStatus(oneshot::Sender<PhoneLinkStatus>),
  LinkAnnounce(oneshot::Sender<Result<(), String>>),
  /// New device without kit or other device: asks the organization to recover the account
  /// (e2ee.md §6.3.1), withdrawing `maybe_previous`, a request made before the page reloaded.
  OrgRecoveryStart {
    maybe_previous: Option<RecoveryRequestId>,
    reply: oneshot::Sender<Result<OrgRecoveryStatus, String>>,
  },
  OrgRecoveryStatus(oneshot::Sender<Result<OrgRecoveryStatus, String>>),
  OrgRecoveryCancel,
  /// New device: the passkeys that open the account's backup (e2ee.md §6.2.1), to ask the
  /// authenticator for.
  PasskeyCredentials(oneshot::Sender<Result<Vec<PasskeyWire>, String>>),
  LinkRequests(oneshot::Sender<Vec<LinkRequestView>>),
  LinkRequestReview {
    id: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  LinkRequestReject {
    id: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  /// "Export my data" (issue #211, `crate::web_export`); never asked of the guest build (#2571).
  #[cfg_attr(not(feature = "member"), allow(dead_code))]
  DataExport(DataExportRequest, oneshot::Sender<DataExportStatus>),
  /// The browser went online, the tab became visible or was resumed: check the connection now.
  NetworkChanged,
  /// What joining a conversation's call needs (`web_calls`).
  PrepareCall(ConversationId, oneshot::Sender<Result<CallPreparation, String>>),
  ProbeTicket(
    Option<teamcraft_proto::MeetingId>,
    oneshot::Sender<Result<teamcraft_proto::CallProbeTicketResponse, String>>,
  ),
  CallDevices(
    ConversationId,
    oneshot::Sender<Result<Vec<VerifiedDevice>, String>>,
  ),
  /// The picture behind a camera: the user's own or the organization's (#439).
  BackgroundPicture(BackgroundEffect, oneshot::Sender<Result<Vec<u8>, String>>),
  /// The user opened a conversation; a running catch-up takes it next (issue #247).
  Focus(ConversationId),
}

/// What woke the loop.
enum Wake {
  Request(Option<Request>),
  Frame(Option<Result<GatewayServerMessage, ApiError>>),
  Linked(Result<LinkedSecrets, String>),
  /// Storage answered the running blob upload.
  Uploaded(Result<(), ApiError>),
  /// A download beside the loop finished.
  Downloaded(Finished),
  Tick,
}

struct Core {
  /// Held while the core runs; other tabs of the account follow this one (e2ee.md §9.4). Let go
  /// only after the store closed ([`Core::close`]).
  maybe_lock: Option<OwnerLock>,
  server_url: String,
  user: UserId,
  tokens: WebTokens,
  store: Option<Store>,
  client: Option<Client<Api, Store>>,
  backend: Option<CoreChatBackend<Store>>,
  connection: ConnectionSupervisor<<Api as ServerApi>::Gateway>,
  status: CoreStatus,
  /// When the next tick is due. A deadline rather than a fresh sleep per wake-up, so a busy
  /// connection or a chatty UI can't postpone heartbeats until the server drops the connection.
  next_tick_ms: i64,
  upkeep: Upkeep,
  link: Option<LinkRun>,
  /// The access token last written to the push session, so it is only stored when it changes.
  last_session_token: Option<String>,
  /// Why the last link failed, until the user tries again.
  link_failure: LinkStatus,
  approval: Option<LinkApproval<<Api as ServerApi>::Rendezvous>>,
  approval_misses: u8,
  /// A code this signed-in device shows for a new phone (issue #998).
  maybe_phone_link: Option<PhoneLinkRun>,
  /// This new device's request for organization recovery (e2ee.md §6.3.1).
  org_recovery: OrgRecoveryFlow,
  /// Stops the wait for the receipt of the keys this device sent, which runs on a task of its own
  /// (issue #415).
  maybe_receipt: Option<ReceiptCancel>,
  /// The last attention report, repeated after a reconnect (the server forgets it with the
  /// connection).
  maybe_attention: Option<bool>,
  /// Whether this device last said it is idle, repeated after a reconnect: a resumed session keeps
  /// what the server last knew, which may be an away timeout that ended meanwhile.
  is_idle: bool,
  /// The user's own typing, sent on the gateway at most every few seconds (#733).
  typing: TypingAnnouncer,
  /// The words of the page of notes open here, numbered (e2ee.md §4.11, "Who has the page open").
  canvas_presence: CanvasPresenceAnnouncer,
  /// Whether IndexedDB keeps up with the cache, as of the last flush.
  store_health: StoreHealth,
  /// The flush [`Self::check_store`] waits for, while IndexedDB is still writing.
  maybe_flush: Option<Flush>,
  /// The sync waits while IndexedDB fails and too much waits for it (issue #1201): no gateway
  /// frames are read, no connect or catch-up runs, no upkeep. Set and cleared by
  /// [`Self::check_store`].
  is_sync_paused: bool,
  /// When to compare the browser's push subscription with the registration next; `None` when
  /// nothing is due (e2ee.md §7).
  maybe_push_check_at_ms: Option<i64>,
  /// The security part of the last snapshot, for snapshots taken while a sync holds the client.
  maybe_last_security: Option<SecuritySnapshot>,
  /// The UI's snapshot, rebuilt per conversation from what the store's writes touched (#246).
  snapshots: RefCell<SnapshotCache>,
  /// The conversation the UI reads, which a catch-up takes first (issue #247); set also while a
  /// sync holds the client.
  catch_up_focus: CatchUpFocus,
  /// Requests that arrived during a connect and need the client; handled once it is done.
  deferred: VecDeque<Request>,
  /// The UI side hung up during a connect: the loop ends after it.
  is_closed: bool,
  /// Messages were written to the outbox and answered at once; sending them is still to do.
  has_queued_sends: Cell<bool>,
  /// The file going up beside the loop, so reads and sends are answered meanwhile.
  maybe_upload: Option<BlobUpload>,
  /// A file may be waiting for its upload: one was queued, a retry came due, or one finished.
  is_upload_due: bool,
  /// The bytes the transfers in flight had moved when the UI was last told.
  maybe_reported_bytes: Option<u64>,
  /// Attachment downloads, running beside the loop (issue #491).
  downloads: Downloads,
  /// "Export my data" (issue #211): the export running beside the loop, or how the last one ended.
  export: WebExportSlot,
  /// Pacing of the pages read in the background ([`Self::load_background_history`]).
  background: BackgroundPacing,
  /// Told once the connection is up and its connect's catch-up done ([`Request::CatchUp`]).
  caught_up: Vec<oneshot::Sender<()>>,
}

/// When the next page read in the background is due, and what the UI was told of them: after a
/// long absence there are thousands, and the page's thread is the UI's too (issue #1572).
#[derive(Debug, Default)]
struct BackgroundPacing {
  next_page_ms: i64,
  /// A page changed what the UI shows, and the UI has not been told yet.
  is_change_untold: bool,
  last_told_ms: i64,
}

/// A link this signed-in device approves, waiting for the code the new device shows.
type Approval = LinkApproval<<Api as ServerApi>::Rendezvous>;

/// A code shown for a new phone, waiting beside the loop until the phone scanned it. Dropping it
/// closes the relay.
struct PhoneLinkRun {
  code: String,
  maybe_expires_at_ms: Option<i64>,
  scanned: Rc<RefCell<Option<Result<Approval, String>>>>,
  /// The outcome once taken: `Scanned` moved the approval to [`Core::approval`].
  maybe_outcome: Option<PhoneLinkStatus>,
  _cancel: LinkWaitCancel,
}

/// A link in progress on this (new) device.
struct LinkRun {
  device_name: String,
  view: Rc<RefCell<LinkStatus>>,
  future: Pin<Box<dyn Future<Output = Result<LinkedSecrets, String>>>>,
}

impl Core {
  fn new(
    server_url: String,
    user: UserId,
    tokens: WebTokens,
    status: ConnectionStatus,
    maybe_lock: Option<OwnerLock>,
  ) -> Self {
    let mut connection = ConnectionSupervisor::new(ConnectionSettings::default(), status);
    connection.set_observer(Box::new(|_| notify_changed()));
    Self {
      maybe_lock,
      server_url,
      user,
      tokens,
      store: None,
      client: None,
      backend: None,
      connection,
      status: CoreStatus::NotStarted,
      next_tick_ms: i64::MIN,
      upkeep: Upkeep::new(UPKEEP_INTERVAL).with_uploads(UploadMode::Host),
      link: None,
      last_session_token: None,
      link_failure: LinkStatus::Idle,
      approval: None,
      approval_misses: 0,
      maybe_phone_link: None,
      org_recovery: OrgRecoveryFlow::default(),
      maybe_receipt: None,
      maybe_attention: None,
      is_idle: false,
      typing: TypingAnnouncer::default(),
      canvas_presence: CanvasPresenceAnnouncer::default(),
      store_health: StoreHealth::Saved,
      maybe_flush: None,
      is_sync_paused: false,
      maybe_push_check_at_ms: None,
      maybe_last_security: None,
      snapshots: RefCell::new(SnapshotCache::new(now_ms().unsigned_abs())),
      catch_up_focus: CatchUpFocus::default(),
      deferred: VecDeque::new(),
      is_closed: false,
      has_queued_sends: Cell::new(false),
      maybe_upload: None,
      is_upload_due: true,
      maybe_reported_bytes: None,
      downloads: Downloads::default(),
      export: WebExportSlot::default(),
      background: BackgroundPacing::default(),
      caught_up: Vec::new(),
    }
  }

  async fn run(mut self, mut requests: mpsc::UnboundedReceiver<Request>) {
    self.serve(&mut requests).await;
    self.close().await;
  }

  /// The core stops (signed out, replaced, handed over): its store's last writes go to disk, the
  /// store closes, and only then the lock goes, to the tab that opens the store next. A page store's
  /// mirror forgets its copy in memory as the store closes (`WebStore::sql_in_page`): with the lock
  /// gone, another tab may write the store, and this page reads IndexedDB again if it owns it later.
  async fn close(mut self) {
    let maybe_lock = self.maybe_lock.take();
    if let Some(store) = self.store.as_ref() {
      let flushed = select(
        Box::pin(store.inner().flush()),
        Box::pin(platform::sleep(HANDOVER_FLUSH_TIMEOUT)),
      )
      .await;
      match flushed {
        Either::Left((Ok(()), _)) => {},
        Either::Left((Err(error), _)) => tracing::warn!(%error, "local data not saved as the core stopped"),
        Either::Right(_) => tracing::warn!("local data not saved in time as the core stopped"),
      }
    }
    // The core's handles to the store; a task still holding one keeps it open.
    drop(self);
    drop(maybe_lock);
  }

  async fn serve(&mut self, requests: &mut mpsc::UnboundedReceiver<Request>) {
    self.open().await;
    loop {
      self.connect(requests).await;
      while let Some(request) = self.deferred.pop_front() {
        self.handle(request).await;
      }
      self.answer_caught_up();
      if self.is_closed {
        return;
      }
      // Messages answered meanwhile (also during a connect) go out now; then the next file.
      if self.has_queued_sends.take() {
        self.send_queued(requests).await;
      }
      self.start_upload(requests).await;
      self.start_downloads().await;
      self.export_step(requests).await;
      match self.next_wake(requests).await {
        Wake::Request(None) => return,
        // A large file must not hold up the loop while it downloads.
        Wake::Request(Some(Request::Attachment {
          conversation,
          message,
          file_id,
          priority,
          reply,
        })) => self.queue_attachment(conversation, message, &file_id, priority, reply),
        Wake::Request(Some(request)) => self.handle(request).await,
        Wake::Frame(frame) => {
          self.on_frame(frame).await;
          // The last event of a resumed session's replay may have come.
          self.answer_caught_up();
        },
        Wake::Linked(result) => self.on_linked(result).await,
        Wake::Uploaded(sent) => self.on_uploaded(sent, requests).await,
        Wake::Downloaded(finished) => {
          if let Some(client) = self.client.as_mut()
            && Downloads::finish(client, finished)
          {
            notify_changed();
          }
        },
        Wake::Tick => {
          self.on_tick().await;
          self.load_background_history(requests).await;
        },
      }
      self.report_progress();
      self.report_delivered().await;
      self.check_store();
      self.check_push().await;
      self.report_background_failures();
    }
  }

  /// Refusals the core found while it sent queued actions in the background (a custom status the
  /// workspace no longer allows): shown, since no button waits for them (issue #322).
  fn report_background_failures(&mut self) {
    let Some(client) = self.client.as_mut() else {
      return;
    };
    for error in client.take_background_failures() {
      report_failure(error.to_failure());
    }
  }

  /// Registers the browser's push subscription again when the browser rotated or dropped it.
  async fn check_push(&mut self) {
    let (Some(client), Some(due_at)) = (self.client.as_mut(), self.maybe_push_check_at_ms) else {
      return;
    };
    if now_ms() < due_at {
      return;
    }
    self.maybe_push_check_at_ms = match client.check_web_push().await {
      Ok(is_renewed) => {
        if is_renewed {
          tracing::info!("the browser changed the push subscription; registered the new one");
          self.last_session_token = None;
          self.save_push_session();
        }
        None
      },
      Err(error) => {
        tracing::warn!(%error, "could not check the push subscription");
        Some(now_ms().saturating_add(millis(PUSH_CHECK_RETRY)))
      },
    };
  }

  /// Tells the UI when IndexedDB stops (or starts again) keeping up with what was written: what
  /// is not saved is lost on reload (e2ee.md §9.4). Never waits: after a large catch-up IndexedDB
  /// can take minutes to write everything, and a loop waiting for that sends no heartbeats, so the
  /// server drops the connection. The flush runs on and is looked at again on the next turn.
  ///
  /// Writes that fail are kept in memory until they go through, never dropped (the disk must stay a
  /// prefix of the writes) or refused. With the quota full they pile up, one per record the sync
  /// writes: once too many wait ([`WebStore::is_backlogged`]) the sync pauses, and goes on
  /// when a batch went through (issue #1201). Meanwhile the user still reads what is stored and can
  /// write; the storage banner stays up. The server keeps what the sync didn't fetch: the connection,
  /// which nothing reads while paused, runs out of heartbeat answers and is dropped; the next one
  /// catches up.
  fn check_store(&mut self) {
    let Some(store) = self.store.as_ref() else {
      return;
    };
    let is_backlogged = store.inner().is_backlogged();
    if is_backlogged != self.is_sync_paused {
      if is_backlogged {
        tracing::warn!("too many local writes wait for storage space; pausing the sync");
      } else {
        tracing::info!("local writes go through again; resuming the sync");
      }
      self.is_sync_paused = is_backlogged;
    }
    let flush = self.maybe_flush.get_or_insert_with(|| {
      let store = store.clone();
      Box::pin(async move { store.inner().flush().await })
    });
    let Some(outcome) = flush.as_mut().now_or_never() else {
      return;
    };
    self.maybe_flush = None;
    let health = match outcome {
      Ok(()) => StoreHealth::Saved,
      Err(StoreError::QuotaExceeded) => StoreHealth::QuotaExceeded,
      Err(StoreError::Closed) => StoreHealth::Closed,
      Err(error) => {
        tracing::warn!(%error, "local data not saved");
        StoreHealth::Failed
      },
    };
    if health != self.store_health {
      tracing::info!(?health, "local storage state changed");
      self.store_health = health;
      notify_changed();
    }
  }

  async fn next_wake(&mut self, requests: &mut mpsc::UnboundedReceiver<Request>) -> Wake {
    // A clock set back leaves the tick an hour away, and a busy connection wakes the loop more
    // often than the clamp below lets a tick through: rewind on every wake, not in the tick only,
    // so the tick comes now (issue #1673).
    let now = now_ms();
    self.next_tick_ms = rewound(self.next_tick_ms, now, TICK);
    self.background.next_page_ms = rewound(self.background.next_page_ms, now, TICK);
    // The connection's deadlines count only once there is a client to connect.
    // A connect waits while the sync is paused: its due attempt must not wake the loop for nothing.
    let is_waiting_to_connect = self.is_sync_paused && !self.connection.is_connected();
    let deadline = match (&self.client, self.connection.next_deadline_ms()) {
      (Some(_), Some(connection)) if !is_waiting_to_connect => connection.min(self.next_tick_ms),
      _ => self.next_tick_ms,
    };
    // While a file goes up, the UI reads its progress again every so often.
    let deadline = match self.maybe_reported_bytes {
      Some(_) => deadline.min(now.saturating_add(millis(TRANSFER_PROGRESS))),
      None => deadline,
    };
    // Someone stopped typing: no event says so, the indicator runs out ([`Self::on_tick`]).
    let deadline = match self.client.as_ref().and_then(Client::typing_change_at_ms) {
      Some(typing_change) => deadline.min(typing_change),
      None => deadline,
    };
    // A catch-up's backlog: at once, but only after everything the select below looks at first.
    let deadline = if self.is_background_history_due() {
      deadline.min(self.background.next_page_ms)
    } else {
      deadline
    };
    // A data export's next step, the same way: at once, or when its wait for the network ends.
    let deadline = match self.export_due_at_ms() {
      Some(due) => deadline.min(due),
      None => deadline,
    };
    // Never longer than a tick: after the wall clock went back, deadlines lie in the "future" by
    // the jump, and the tick notices the jump and moves them (robustness.md, "Time").
    let until_tick_ms = sleep_ms_until(deadline, now, TICK);
    let is_reading = !self.is_sync_paused;
    let Self {
      connection,
      link,
      maybe_upload,
      downloads,
      ..
    } = self;
    // While the sync is paused, what the server sends waits in the connection.
    let frame = Box::pin(async move {
      if is_reading {
        connection.receive().await
      } else {
        std::future::pending().await
      }
    });
    let linked = Box::pin(async {
      match link {
        Some(run) => run.future.as_mut().await,
        None => std::future::pending().await,
      }
    });
    let uploaded = Box::pin(async {
      match maybe_upload {
        Some(upload) => upload.sent().await,
        None => std::future::pending().await,
      }
    });
    let tick = Box::pin(platform::sleep(Duration::from_millis(
      until_tick_ms.unsigned_abs(),
    )));
    let downloaded = Box::pin(downloads.next_finished());
    let transfers = select(uploaded, downloaded);
    let other = select(select(frame, linked), select(transfers, tick));
    match select(requests.next(), other).await {
      Either::Left((request, _)) => Wake::Request(request),
      Either::Right((Either::Left((Either::Left((frame, _)), _)), _)) => Wake::Frame(frame),
      Either::Right((Either::Left((Either::Right((linked, _)), _)), _)) => Wake::Linked(linked),
      Either::Right((Either::Right((Either::Left((Either::Left((sent, _)), _)), _)), _)) => {
        Wake::Uploaded(sent)
      },
      Either::Right((Either::Right((Either::Left((Either::Right((finished, _)), _)), _)), _)) => {
        Wake::Downloaded(finished)
      },
      Either::Right((Either::Right((Either::Right(((), _)), _)), _)) => Wake::Tick,
    }
  }

  /// Opens the database and the client of an already enrolled device.
  async fn open(&mut self) {
    match self.try_open().await {
      Ok(status) => self.status = status,
      Err(message) => {
        tracing::error!(%message, "could not open the local client");
        self.status = CoreStatus::Failed { message };
      },
    }
  }

  async fn try_open(&mut self) -> Result<CoreStatus, String> {
    let name = store_name(self.user);
    // The page of a worker did both before it started it; the worker has no window for them.
    if !core_worker::is_worker() {
      announce_database(&name);
      // A guest's device lives as long as the meeting: no browser prompt for it (Firefox asks).
      if is_member_page() {
        request_persistent_storage();
      }
    }
    let store = match &self.store {
      // Opened before, when the token wasn't there yet.
      Some(store) => store.clone(),
      None => {
        let key = start_timing::timed(Part::StoreUnlock, browser_database_key(&name))
          .await
          .map_err(|error| error.to_string())?;
        let user = self.user;
        let started_ms = now_ms();
        start_timing::start(Part::StoreRead);
        let opened = open_store(&name, &key, move |opening| {
          // Handed over or signed out meanwhile: whoever opens the store next goes on from here, and the
          // lock this core holds is what that tab waits for.
          if !is_owner_of(user) {
            return ControlFlow::Break(());
          }
          if now_ms().saturating_sub(started_ms) >= STORE_OPENING_SHOWS_AFTER_MS {
            set_store_opening(Some(opening));
          }
          ControlFlow::Continue(())
        })
        .await;
        start_timing::end(Part::StoreRead);
        set_store_opening(None);
        let opened = match opened {
          Ok(opened) => opened,
          // Another tab's worker still held the files after the whole wait (#2666): "Try again".
          Err(StoreError::InUse) => return Ok(CoreStatus::StoreInUse),
          Err(error) => return unreadable_status(error.into()),
        };
        let store = TrackedStore::with_message_cache(Rc::new(opened), MESSAGE_CACHE_BYTES).with_media_cache();
        self.store = Some(store.clone());
        watch_page_lifecycle(Lifecycle::Store(Rc::downgrade(store.inner())));
        store
      },
    };
    let opened = start_timing::timed_now(Part::ClientOpen, || {
      Client::open(
        self.api(),
        store.clone(),
        Box::new(SystemClock),
        ClientSettings::default()
          .with_notes_to_self()
          .with_capped_catch_up()
          .with_thread_turns()
          .with_history_on_demand(),
      )
    });
    let maybe_client = match opened {
      Ok(maybe_client) => maybe_client,
      Err(error) => return unreadable_status(error),
    };
    match maybe_client {
      Some(client) => Ok(self.adopt(client)),
      // Not set up on this device, whatever the cached account says, and what comes next asks the
      // server. Without a token that would fail for good: asking for the status opens it again.
      None if self.tokens.is_waiting() => Ok(CoreStatus::NotStarted),
      None => {
        if let Some(client) = self.resume_link(store).await? {
          return Ok(self.adopt(client));
        }
        self.drop_abandoned_setup().await;
        // The browser has no OS keychain (e2ee.md §6.5.6): the recovery kit is the way back.
        Ok(CoreStatus::NeedsEnrollment {
          has_existing_identity: self.has_existing_identity().await?,
          was_data_lost: was_store_ready(self.user),
          can_restore_on_device: false,
        })
      },
    }
  }

  /// A device link whose keys arrived before the page went away finishes enrolling now (#168).
  async fn resume_link(&self, store: Store) -> Result<Option<Client<Api, Store>>, String> {
    let resumed = PendingEnrollment::resume_link(
      self.api(),
      store,
      Box::new(SystemClock),
      ClientSettings::default()
        .with_notes_to_self()
        .with_capped_catch_up()
        .with_thread_turns()
        .with_history_on_demand(),
      Argon2Settings::default(),
    )
    .await;
    match resumed {
      Ok(maybe_client) => Ok(maybe_client),
      // Kept for the next start; "Try again" opens the core again.
      Err(error) if error.is_transient() || error.is_sign_in_required() => Err(describe(error)),
      // Dropped if they can't work; the user links again.
      Err(error) => {
        tracing::warn!(%error, "could not finish the enrollment of an interrupted device link");
        Ok(None)
      },
    }
  }

  /// Deletes the unreadable database and opens a new one (issue #160). A browser can't keep the
  /// old one aside: its key is wrapped in the same database, and the space would stay used.
  async fn reset_store(&mut self) -> Result<(), String> {
    match self.status {
      CoreStatus::StoreUnreadable {
        problem: StoreProblem::NewerVersion,
      } => {
        // A newer bundle (after a reload, or in another tab) reads it: never wiped from here.
        return Err("the local data is from a newer version; reload the page instead".to_owned());
      },
      CoreStatus::StoreUnreadable { .. } => {},
      _ => return Err("the local data is readable; nothing to reset".to_owned()),
    }
    self.client = None;
    self.backend = None;
    // Dropping the last handle closes the database, so it can be deleted.
    self.store = None;
    let name = store_name(self.user);
    delete_store(&name).await.map_err(|error| error.to_string())?;
    tracing::warn!("deleted the unreadable local database");
    self.open().await;
    notify_changed();
    Ok(())
  }

  async fn has_existing_identity(&self) -> Result<bool, String> {
    match self.api().identity_key(self.user).await {
      Ok(maybe_key) => Ok(maybe_key.is_some()),
      Err(error) => Err(error.to_string()),
    }
  }

  /// Another device may have enrolled the account since the database was opened; the enrollment
  /// screen must then offer recovery and linking instead of a new identity. A page left on that
  /// screen also drops a setup given up on meanwhile.
  async fn refresh_enrollment_hint(&mut self) {
    if self.client.is_none()
      && self.link.is_none()
      && let CoreStatus::NeedsEnrollment { was_data_lost, .. } = self.status
    {
      self.drop_abandoned_setup().await;
      if let Ok(has_existing_identity) = self.has_existing_identity().await {
        self.status = CoreStatus::NeedsEnrollment {
          has_existing_identity,
          was_data_lost,
          can_restore_on_device: false,
        };
      }
    }
  }

  /// Drops the device key pair of a setup the user gave up on and revokes its registration (issue
  /// #415). Called only while this device is not set up and no link runs: enrolling runs to its end
  /// inside one request, so nothing else is in progress then. A failure (offline) is retried on the
  /// next start or status request.
  async fn drop_abandoned_setup(&self) {
    let Some(store) = &self.store else { return };
    if self.link.is_some() {
      return;
    }
    let settings = ClientSettings::default();
    if let Err(error) = PendingEnrollment::drop_abandoned(&self.api(), store, &SystemClock, &settings).await {
      tracing::info!(%error, "could not revoke the device of a setup that was given up yet");
    }
  }

  fn adopt(&mut self, client: Client<Api, Store>) -> CoreStatus {
    let status = CoreStatus::Ready {
      identity_fingerprint: client.identity_fingerprint(),
    };
    self.backend = Some(
      CoreChatBackend::new(client.store().clone(), client.user_id(), Box::new(SystemClock))
        .with_typing(client.typing_state())
        .with_canvas_presence(client.canvas_presence_state())
        .with_transfers(client.transfers()),
    );
    self.catch_up_focus = client.catch_up_focus();
    let mut client = client;
    // Calls ring and show their roster in the tab that runs the core; from its worker, the page
    // that started the worker runs them (#2397).
    if core_worker::is_worker() {
      client.set_call_event_sink(Box::new(core_worker::forward_call_event));
    } else {
      client.set_call_event_sink(Box::new(crate::web_calls::on_gateway_event));
    }
    // The loop reads what a catch-up leaves, slowly, a page now and then while the page is in view
    // ([`BACKLOG_PAGE_GAP`]); the reader fills a hole at once by scrolling there (issues #1448,
    // #1910).
    if let Err(error) = client.read_backlogs_in_background() {
      tracing::warn!(%error, "backlogs left by an earlier run not found; the next catch-up reads them");
    }
    self.client = Some(client);
    self.maybe_push_check_at_ms = Some(i64::MIN);
    mark_store_ready(self.user);
    status
  }

  /// The server API; with the store open, every request that changes server state waits until
  /// the store has persisted what was written before it.
  fn api(&self) -> Api {
    let api = HttpServerApi::new(self.server_url.clone(), self.tokens.clone());
    match &self.store {
      Some(store) => {
        let store = Rc::downgrade(store.inner());
        api.with_write_barrier(Rc::new(move || {
          let maybe_store = store.upgrade();
          Box::pin(async move {
            let Some(store) = maybe_store else { return };
            // Not saved (quota, a newer version): the store health tells the user; the request
            // goes out anyway rather than blocking the app.
            if let Err(error) = store.flush().await {
              tracing::warn!(%error, "sending before the local store saved everything");
            }
          })
        }))
      },
      None => api,
    }
  }

  async fn handle(&mut self, request: Request) {
    match request {
      Request::CatchUp(reply) => {
        self.caught_up.push(reply);
        self.answer_caught_up();
      },
      Request::Status(reply) => {
        // Asking again after another tab's worker held the store's files ("Try again") tries again.
        let should_open = match self.status {
          CoreStatus::NotStarted => !self.tokens.is_waiting(),
          CoreStatus::StoreInUse => true,
          _ => false,
        };
        if should_open {
          self.open().await;
        }
        self.refresh_enrollment_hint().await;
        drop(reply.send(self.status.clone()));
      },
      Request::StoreHealth(reply) => drop(reply.send(self.store_health.clone())),
      Request::Flush(reply) => {
        let outcome = match self.store.as_ref() {
          Some(store) => store.inner().flush().await.map_err(|error| error.to_string()),
          None => Ok(()),
        };
        drop(reply.send(outcome));
      },
      Request::CheckPush => self.maybe_push_check_at_ms = Some(i64::MIN),
      Request::Enroll(request, reply) => {
        let result = self.enroll(request).await;
        if result.is_ok() {
          notify_changed();
        }
        drop(reply.send(result));
      },
      Request::WipeGuestStore(reply) => drop(reply.send(self.wipe_guest_store().await)),
      Request::OwnKey(reply) => {
        let result = match self.client.as_ref() {
          Some(client) => Ok((client.own_fingerprint(), client.own_key_code())),
          None => Err(not_set_up()),
        };
        drop(reply.send(result));
      },
      Request::GuestAnchor {
        conversation,
        meeting,
        fingerprint,
        reply,
      } => {
        let result = match self.client.as_ref() {
          Some(client) => client
            .set_guest_organizer_anchor(conversation, meeting, &fingerprint)
            .map_err(describe),
          None => Err(not_set_up()),
        };
        drop(reply.send(result));
      },
      Request::LinkStart { device_name, reply } => drop(reply.send(self.link_start(device_name))),
      Request::LinkStatus(reply) => {
        let view = self
          .link
          .as_ref()
          .map_or(self.link_failure.clone(), |run| run.view.borrow().clone());
        drop(reply.send(view));
      },
      Request::EnablePush { vapid_key, reply } => {
        let result = self.enable_push(&vapid_key).await;
        drop(reply.send(result));
      },
      Request::LinkCancel => {
        self.link = None;
        self.link_failure = LinkStatus::Idle;
        // The user gave up on linking: keys from an earlier attempt aren't used any more.
        if self.client.is_none()
          && let Some(store) = &self.store
          && let Err(error) = records::delete_pending_link(store)
        {
          tracing::warn!(%error, "could not drop the keys of an abandoned device link");
        }
      },
      Request::ResetStore(reply) => drop(reply.send(self.reset_store().await)),
      Request::ForgetUnfinishedSetup(reply) => {
        if self.client.is_none()
          && let Some(store) = &self.store
        {
          self.link = None;
          // An open recovery request would only wait for admins to approve a key that is gone.
          if let Err(error) = self.org_recovery.cancel(&self.api()).await {
            tracing::info!(%error, "could not withdraw the recovery request");
          }
          // The keys go at once; the server gets a few seconds to revoke the device they registered
          // (issue #415), the next start of this account does it otherwise. Flushed: the core stops
          // right after, and queued writes would be lost with it.
          let forgotten =
            PendingEnrollment::forget_unfinished(&self.api(), store, &SystemClock, SIGN_OUT_REVOKE_PATIENCE)
              .await;
          let flushed = store.inner().flush().await.map_err(CoreError::from);
          if let Err(error) = forgotten.and(flushed) {
            tracing::warn!(%error, "could not drop the keys of an unfinished setup");
          }
        }
        // Deliberately ignored: the caller may have stopped waiting; nothing is left to tell.
        let _ = reply.send(());
      },
      Request::ApprovalStart { code, reply } => drop(reply.send(self.approval_start(&code).await)),
      Request::ApprovalConfirm { short_code, reply } => match self.approval_confirm(&short_code).await {
        Ok(receipt) => self.wait_for_receipt(receipt, reply),
        Err(message) => drop(reply.send(Err(message))),
      },
      Request::ApprovalCancel => {
        self.approval = None;
        self.maybe_phone_link = None;
        // A receipt still awaited: its wait ends, and the waiting call hears that it was cancelled.
        self.maybe_receipt = None;
      },
      Request::PhoneLinkStart(reply) => drop(reply.send(self.phone_link_start().await)),
      Request::PhoneLinkStatus(reply) => drop(reply.send(self.phone_link_status())),
      Request::LinkAnnounce(reply) => drop(reply.send(self.link_announce().await)),
      Request::OrgRecoveryStart {
        maybe_previous,
        reply,
      } => {
        let started = self.org_recovery.start(&self.api(), maybe_previous).await;
        drop(reply.send(started.map_err(describe_failure)));
      },
      Request::PasskeyCredentials(reply) => {
        let listed = teamcraft_core::passkey_credentials(&self.api())
          .await
          .map(|credentials| credentials.iter().map(passkey_wire::to_wire).collect());
        drop(reply.send(listed.map_err(describe_failure)));
      },
      Request::OrgRecoveryStatus(reply) => {
        drop(
          reply.send(
            self
              .org_recovery
              .status(&self.api())
              .await
              .map_err(describe_failure),
          ),
        );
      },
      Request::OrgRecoveryCancel => {
        if let Err(error) = self.org_recovery.cancel(&self.api()).await {
          tracing::info!(%error, "could not withdraw the recovery request");
        }
      },
      Request::LinkRequests(reply) => drop(reply.send(self.link_requests())),
      Request::LinkRequestReview { id, reply } => drop(reply.send(self.link_request_review(&id).await)),
      Request::LinkRequestReject { id, reply } => drop(reply.send(self.link_request_reject(&id).await)),
      Request::DataExport(request, reply) => drop(reply.send(self.data_export(request))),
      Request::NetworkChanged => {
        if let WebExportSlot::Running(run) = &mut self.export {
          run.job.network_back();
        }
        self.tokens.wake();
        // Without a token an attempt can only fail, and it would use up the one skipped backoff
        // the token's arrival needs.
        if !self.tokens.is_waiting() {
          self.connection.network_changed(now_ms()).await;
        }
      },
      Request::PrepareCall(conversation, reply) => {
        let result = match self.client.as_mut() {
          Some(client) => client.prepare_call(conversation).await.map_err(describe_failure),
          None => Err(not_set_up()),
        };
        drop(reply.send(result));
      },
      Request::ProbeTicket(maybe_meeting, reply) => {
        let result = match self.client.as_ref() {
          Some(client) => client
            .call_probe_ticket(maybe_meeting)
            .await
            .map_err(describe_failure),
          None => Err(not_set_up()),
        };
        drop(reply.send(result));
      },
      Request::CallDevices(conversation, reply) => {
        let result = match self.client.as_mut() {
          Some(client) => client
            .refresh_call_devices(conversation)
            .await
            .map_err(describe_failure),
          None => Err(not_set_up()),
        };
        drop(reply.send(result));
      },
      Request::BackgroundPicture(effect, reply) => {
        let result = match (self.client.as_ref(), effect) {
          (Some(client), BackgroundEffect::Custom(id)) => client
            .background_picture(id)
            .await
            .map(|picture| picture.expose_secret().to_vec())
            .map_err(describe_failure),
          (Some(client), BackgroundEffect::Org(id)) => {
            client.org_background_picture(id).await.map_err(describe_failure)
          },
          (Some(_), _) => Err("this background has no picture".into()),
          (None, _) => Err(not_set_up()),
        };
        drop(reply.send(result));
      },
      // async-ok: the core's catch-up focus (a shared cell), not a signal.
      Request::Focus(conversation) => self.catch_up_focus.set(conversation),
      Request::Snapshot(reply) => drop(reply.send(self.snapshot())),
      Request::SnapshotChanges(maybe_since, reply) => {
        let changes = start_timing::timed(Part::SnapshotBuild, self.snapshot_changes(maybe_since)).await;
        drop(reply.send(changes));
      },
      Request::Messages {
        conversation,
        start,
        len,
        reply,
      } => {
        // async-ok: the core's catch-up focus (a shared cell), not a signal.
        self.catch_up_focus.set(conversation);
        drop(reply.send(self.window(conversation, start, len)));
      },
      Request::Attachment {
        conversation,
        message,
        file_id,
        priority,
        reply,
      } => self.queue_attachment(conversation, message, &file_id, priority, reply),
      Request::OpenStream {
        conversation,
        message,
        file_id,
        reply,
      } => self.queue_stream_open(conversation, message, &file_id, reply),
      Request::ReadStream { token, start, reply } => {
        self
          .downloads
          .read_stream(token, start, Box::new(move |part| drop(reply.send(part))))
      },
      Request::CloseStream(token) => self.downloads.close_stream(&token),
      Request::Thread {
        conversation,
        thread,
        reply,
      } => {
        let result = self
          .backend
          .as_ref()
          .map(|backend| backend.thread(conversation, thread))
          .ok_or_else(not_set_up);
        drop(reply.send(result));
      },
      // A message shows at once: it is answered when it is in the outbox, and sent afterwards
      // while the UI reads it (`send_queued`).
      Request::Action(action, reply) if action.is_outbox_write() => {
        let result = match self.backend.as_ref() {
          Some(backend) => {
            queue_send(backend, *action);
            // async-ok: the core's own flag (a cell), not a signal.
            self.has_queued_sends.set(true);
            Ok(())
          },
          None => Err(not_set_up()),
        };
        notify_changed();
        drop(reply.send(result));
      },
      Request::Action(action, reply) => {
        // Typing changes nothing shown: it goes out at once, and the UI is not told of a change.
        if let Some((conversation, maybe_thread)) = action.typing_place() {
          self.announce_typing(conversation, maybe_thread).await;
          drop(reply.send(Ok(())));
          return;
        }
        if let Some((conversation, note)) = action.canvas_announcement() {
          self.announce_canvas(conversation, note.clone()).await;
          drop(reply.send(Ok(())));
          return;
        }
        let result = self.action(*action).await;
        notify_changed();
        drop(reply.send(result));
      },
      Request::Query(query, reply) => {
        let result = match self.backend.as_ref() {
          Some(backend) => match query.answer_general(backend) {
            Ok(answer) => Ok(answer),
            Err(calendar) => answer_calendar(backend, calendar).await,
          },
          None => Err(not_set_up()),
        };
        drop(reply.send(result));
        // A read can ask for data it doesn't have yet (messages found only in shared index
        // segments, last seen, the call history): tell the UI to read again when it arrived.
        // A failed read command still changed what there is to read (it was answered as failed),
        // and its failure goes to the UI too, which nobody there waits for (issue #322).
        match self.run_queued_commands().await {
          Ok(0) => {},
          Ok(_) => notify_changed(),
          Err(error) => {
            notify_changed();
            report_failure(error.to_failure());
          },
        }
      },
    }
  }

  async fn enroll(&mut self, request: EnrollRequest) -> Result<(), String> {
    if self.client.is_some() {
      return Ok(());
    }
    let secret = match request.secret {
      EnrollSecret::Guest => return self.enroll_guest(request.device_name).await,
      EnrollSecret::RecoveryKey { recovery_key } => {
        EnrollmentSecret::recovery_key(&recovery_key).map_err(describe_failure)?
      },
      EnrollSecret::Passphrase { passphrase } => EnrollmentSecret::passphrase(passphrase),
      EnrollSecret::KeptOnDevice => return Err("the browser keeps no key for the account".to_owned()),
      EnrollSecret::OrgRecovery { recovery_key } => self
        .org_recovery
        .enrollment_secret(&self.api(), &recovery_key)
        .await
        .map_err(describe_failure)?,
      EnrollSecret::Passkey { passkey, prf_output } => EnrollmentSecret::Passkey {
        credential: passkey_wire::from_wire(&passkey).map_err(describe_failure)?,
        prf_output: passkey_wire::prf_output(&prf_output.0).map_err(describe_failure)?,
      },
    };
    let options = EnrollmentOptions {
      device_name: request.device_name,
      secret,
      argon2: Argon2Settings::default(),
      maybe_attestation: None,
    };
    self.complete_enrollment(options).await
  }

  /// A meeting guest's ephemeral device: no passphrase, no backup (e2ee.md §4.6, "Meeting guests").
  async fn enroll_guest(&mut self, device_name: String) -> Result<(), String> {
    let store = self.store.clone().ok_or("the local database is not open")?;
    tracing::info!("enrolling a guest device");
    let client = PendingEnrollment::complete_as_guest(
      self.api(),
      store,
      Box::new(SystemClock),
      ClientSettings::default()
        .with_capped_catch_up()
        .with_thread_turns()
        .with_history_on_demand(),
      device_name,
      // The key bag is wrapped with a random secret nobody keeps: the cheapest setting is plenty.
      Argon2Settings {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
      },
    )
    .await
    .map_err(describe)?;
    self.status = self.adopt(client);
    store_string(GUEST_STORE_KEY, &self.user.to_string());
    Ok(())
  }

  /// Deletes the database of this guest device: its keys, messages and state. Refuses on any other
  /// device. The core stays closed afterwards.
  async fn wipe_guest_store(&mut self) -> Result<(), String> {
    let is_guest = self
      .client
      .as_ref()
      .is_some_and(|client| client.is_guest_device().unwrap_or(false));
    if !is_guest {
      return Err("this is not a guest device".to_owned());
    }
    self.client = None;
    self.backend = None;
    // Dropping the last handle closes the database, so it can be deleted.
    self.store = None;
    delete_store(&format!("teamcraft-{}", self.user))
      .await
      .map_err(|error| error.to_string())?;
    // The key named by `GUEST_STORE_KEY` stays: the store's pages and the key that encrypted them
    // went, but the page's IndexedDB mirror keeps its (now empty) database open while this page
    // lives, so the next guest page deletes that database.
    notify_changed();
    Ok(())
  }

  async fn complete_enrollment(&mut self, options: EnrollmentOptions) -> Result<(), String> {
    let store = self.store.clone().ok_or("the local database is not open")?;
    let was_org_recovery = matches!(options.secret, EnrollmentSecret::OrgRecovery { .. });
    tracing::info!("enrolling this device");
    let client = PendingEnrollment::new()
      .complete(
        self.api(),
        store,
        Box::new(SystemClock),
        ClientSettings::default()
          .with_notes_to_self()
          .with_capped_catch_up()
          .with_thread_turns()
          .with_history_on_demand(),
        options,
      )
      .await
      .map_err(describe_failure)?;
    tracing::info!("device enrolled");
    self.org_recovery.settle(&self.api(), was_org_recovery).await;
    self.status = self.adopt(client);
    Ok(())
  }

  /// Subscribes this browser to Web Push and registers the subscription with a fresh push key. The
  /// service worker opens wake-ups with that key, also when no page is open.
  async fn enable_push(&mut self, vapid_key: &str) -> Result<(), String> {
    let client = self.client.as_mut().ok_or_else(not_set_up)?;
    client.register_web_push(vapid_key).await.map_err(describe)?;
    self.save_push_session();
    Ok(())
  }

  /// Lets the service worker fetch the message a wake-up names while no page is open: the server and
  /// the current access token, in the encrypted store (push_preview.rs). Written when the token changed.
  fn save_push_session(&mut self) {
    let (Some(client), Ok(token)) = (self.client.as_ref(), self.tokens.access_token()) else {
      return;
    };
    if self.last_session_token.as_deref() == Some(token.as_str()) {
      return;
    }
    let session = PushSession {
      server_url: self.server_url.clone(),
      access_token: token.clone(),
      expires_at_ms: now_ms().saturating_add(PUSH_SESSION_LIFETIME_MS),
    };
    match save_push_session(client.store(), &session) {
      Ok(()) => self.last_session_token = Some(token),
      Err(error) => tracing::debug!(%error, "could not store the push session"),
    }
  }

  /// New device: shows a code and waits for an existing device to scan it.
  fn link_start(&mut self, device_name: String) -> Result<(), String> {
    if self.client.is_some() {
      return Err("this device is already set up".to_owned());
    }
    let offer = LinkOffer::generate();
    let view = Rc::new(RefCell::new(LinkStatus::WaitingForScan {
      code: offer.to_code(),
      maybe_expires_at_ms: None,
    }));
    let store = self
      .store
      .clone()
      .ok_or_else(|| "the local database is not open".to_owned())?;
    let future = Box::pin(link_task(
      self.api(),
      store,
      device_name.clone(),
      offer,
      view.clone(),
    ));
    self.link_failure = LinkStatus::Idle;
    self.link = Some(LinkRun {
      device_name,
      view,
      future,
    });
    Ok(())
  }

  /// The existing device handed over the keys: enroll with them.
  async fn on_linked(&mut self, result: Result<LinkedSecrets, String>) {
    let Some(run) = self.link.take() else { return };
    let outcome = match result {
      Ok(secrets) => {
        let options = EnrollmentOptions {
          device_name: run.device_name,
          // Linked devices get the backup key from the existing device; no passphrase is involved.
          secret: EnrollmentSecret::Linked(secrets),
          argon2: Argon2Settings::default(),
          maybe_attestation: None,
        };
        self.complete_enrollment(options).await
      },
      Err(message) => Err(message),
    };
    self.link_failure = match outcome {
      Ok(()) => LinkStatus::Idle,
      Err(message) => LinkStatus::Failed { message },
    };
    notify_changed();
  }

  /// Existing device: joins the new device's link; the user compares the short code.
  async fn approval_start(&mut self, code: &str) -> Result<(), String> {
    let client = self.client.as_ref().ok_or_else(not_set_up)?;
    let approval = client.start_link_approval(code).await.map_err(describe_failure)?;
    self.approval = Some(approval);
    self.approval_misses = 0;
    Ok(())
  }

  /// Signed-in device: shows a code a new phone scans (*Link a phone*, issue #998). The wait runs
  /// beside the loop; once the phone answered, the user types the code it shows
  /// ([`Self::approval_confirm`]). A new start or a cancel closes the earlier code.
  async fn phone_link_start(&mut self) -> Result<(), String> {
    if self.client.is_none() {
      return Err(not_set_up());
    }
    self.maybe_phone_link = None;
    let offer = LinkOffer::generate_for_new_phone();
    let wait = LinkWait::join(&self.api(), &offer)
      .await
      .map_err(describe_failure)?;
    let maybe_expires_at_ms = expiry_at_ms(wait.maybe_expires_in());
    let (waiting, cancel) = wait.detach_approval();
    let scanned = Rc::new(RefCell::new(None));
    let slot = scanned.clone();
    wasm_bindgen_futures::spawn_local(async move {
      *slot.borrow_mut() = Some(waiting.await.map_err(describe_failure));
      notify_changed();
    });
    self.maybe_phone_link = Some(PhoneLinkRun {
      code: offer.to_code(),
      maybe_expires_at_ms,
      scanned,
      maybe_outcome: None,
      _cancel: cancel,
    });
    Ok(())
  }

  /// Where the code for a new phone stands; once scanned, the approval waits for the typed code.
  fn phone_link_status(&mut self) -> PhoneLinkStatus {
    let Some(run) = self.maybe_phone_link.as_mut() else {
      return PhoneLinkStatus::Idle;
    };
    if let Some(outcome) = &run.maybe_outcome {
      return outcome.clone();
    }
    let status = match run.scanned.borrow_mut().take() {
      None => {
        return PhoneLinkStatus::WaitingForScan {
          code: run.code.clone(),
          maybe_expires_at_ms: run.maybe_expires_at_ms,
        };
      },
      Some(Ok(approval)) => {
        self.approval = Some(approval);
        self.approval_misses = 0;
        PhoneLinkStatus::Scanned
      },
      Some(Err(message)) => PhoneLinkStatus::Failed { message },
    };
    run.maybe_outcome = Some(status.clone());
    status
  }

  /// New device: asks the other devices to approve this one. Hands the code's key to the server, so
  /// only when the user chooses it (e2ee.md §5).
  async fn link_announce(&mut self) -> Result<(), String> {
    let run = self.link.as_ref().ok_or("no device link in progress")?;
    let code = match &*run.view.borrow() {
      LinkStatus::WaitingForScan { code, .. } | LinkStatus::Confirm { code, .. } => code.clone(),
      _ => return Err("no device link in progress".to_owned()),
    };
    let announcement = LinkAnnouncement {
      device_name: run.device_name.clone(),
      platform: DeviceLinkPlatform::Web,
    };
    let offer = LinkOffer::parse(&code).map_err(describe_failure)?;
    offer.announce(&self.api(), &announcement).await.map_err(describe)
  }

  fn link_requests(&mut self) -> Vec<LinkRequestView> {
    let Some(client) = self.client.as_mut() else {
      return Vec::new();
    };
    client
      .link_requests()
      .into_iter()
      .map(|request| LinkRequestView {
        id: request.id,
        device_name: request.device_name,
        platform: request.platform,
        seconds_left: request.seconds_left,
      })
      .collect()
  }

  /// Existing device: takes up a request from a prompt; the typed-code check is the same as for a
  /// scanned code ([`Self::approval_confirm`]).
  async fn link_request_review(&mut self, id: &str) -> Result<(), String> {
    let client = self.client.as_mut().ok_or_else(not_set_up)?;
    let approval = client.review_link_request(id).await.map_err(describe_failure)?;
    self.approval = Some(approval);
    self.approval_misses = 0;
    notify_changed();
    Ok(())
  }

  async fn link_request_reject(&mut self, id: &str) -> Result<(), String> {
    let client = self.client.as_mut().ok_or_else(not_set_up)?;
    client.reject_link_request(id).await.map_err(describe_failure)?;
    notify_changed();
    Ok(())
  }

  /// Compares what the user typed with the short code of the handshake; only a match hands over the
  /// keys. A few wrong guesses end the attempt, so the code cannot be guessed by trial. The new
  /// device's receipt is still to come.
  async fn approval_confirm(
    &mut self,
    typed: &str,
  ) -> Result<LinkReceipt<<Api as ServerApi>::Rendezvous>, String> {
    let approval = self
      .approval
      .as_ref()
      .ok_or("there is no device waiting for approval")?;
    let digits = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>();
    if digits(typed) != digits(&approval.short_code()) {
      self.approval_misses += 1;
      if self.approval_misses >= MAX_APPROVAL_MISSES {
        self.approval = None;
        return Err("the code did not match; start again on the new device".to_owned());
      }
      return Err("the code did not match the one on the new device".to_owned());
    }
    let approval = self
      .approval
      .take()
      .ok_or("there is no device waiting for approval")?;
    let client = self.client.as_mut().ok_or_else(not_set_up)?;
    client
      .send_link_transfer(approval)
      .await
      .map_err(describe_failure)
  }

  /// Waits for the new device's receipt on a task of its own (issue #415): it can take up to a minute
  /// when the new device went away, and the loop answers everything else meanwhile. `reply` gets
  /// the outcome, so the dialog shows its progress until then. One receipt is awaited at a time; a
  /// wait still running for an earlier link ends as cancelled.
  fn wait_for_receipt(
    &mut self,
    receipt: LinkReceipt<<Api as ServerApi>::Rendezvous>,
    reply: oneshot::Sender<Result<(), String>>,
  ) {
    let (waiting, cancel) = receipt.detach();
    self.maybe_receipt = Some(cancel);
    wasm_bindgen_futures::spawn_local(async move {
      let outcome = waiting.await.map_err(describe_failure);
      if let Err(message) = &outcome {
        tracing::info!(%message, "the device link was not confirmed");
      }
      // The dialog may have closed meanwhile; nobody is left to tell then.
      drop(reply.send(outcome));
    });
  }

  fn snapshot(&mut self) -> Result<ChatSnapshot, String> {
    let security = self.security_snapshot()?;
    self.maybe_last_security = Some(security.clone());
    let (Some(backend), Some(store)) = (self.backend.as_ref(), self.store.as_ref()) else {
      return Err(not_set_up());
    };
    drop_removed_media(store);
    Ok(
      self
        .snapshots
        .borrow_mut()
        .snapshot(backend, store.take_changes(), || Some(security)),
    )
  }

  // Requests are handled one at a time: no other borrow of the cache comes in during the read's
  // yields.
  #[allow(clippy::await_holding_refcell_ref)]
  async fn snapshot_changes(
    &mut self,
    maybe_since: Option<SnapshotCursor>,
  ) -> Result<SnapshotChanges, String> {
    let (Some(backend), Some(store)) = (self.backend.as_ref(), self.store.as_ref()) else {
      return Err(not_set_up());
    };
    let changes = store.take_changes();
    drop_removed_media(store);
    let mut maybe_security = None;
    let answer = self
      .snapshots
      .borrow_mut()
      .changes_since_sliced(
        backend,
        changes,
        || {
          maybe_security = self.security_snapshot().ok();
          maybe_security.clone()
        },
        maybe_since,
        SNAPSHOT_SLICE,
      )
      .await;
    if maybe_security.is_some() {
      self.maybe_last_security = maybe_security;
    }
    Ok(with_view_moves(answer, maybe_since, store))
  }

  /// Fingerprints of the keys this device pinned, and of keys the server showed since.
  fn security_snapshot(&self) -> Result<SecuritySnapshot, String> {
    let client = self.client.as_ref().ok_or_else(not_set_up)?;
    let fingerprint = |key: [u8; 32]| IdentityPublicKey::from_bytes(key).fingerprint().to_string();
    let contacts = records::pinned_identities(client.store())
      .map_err(describe)?
      .into_iter()
      .map(|(user, pinned)| ContactKeys {
        user,
        fingerprint: fingerprint(pinned.public_key),
        maybe_new_fingerprint: pinned.maybe_changed_to.map(fingerprint),
        is_attested: pinned.is_attested,
      })
      .collect();
    Ok(SecuritySnapshot {
      my_fingerprint: client.identity_fingerprint(),
      contacts,
      maybe_push_content: Some(teamcraft_core::push_preview::push_content_mode(client.store())),
      maybe_owners: client.owner_roster_status(),
      maybe_presence_policy: teamcraft_core::workspace::presence_policy(client.store()),
      maybe_screen_share_policy: teamcraft_core::workspace::screen_share_policy(client.store()),
      maybe_voice_message_policy: teamcraft_core::workspace::voice_message_policy(client.store()),
      maybe_call_recording_policy: teamcraft_core::workspace::call_recording_policy(client.store()),
      maybe_reset_code: None,
      legal_holds: teamcraft_core::workspace::legal_holds(client.store()),
      maybe_notetaker: teamcraft_core::notetaker::notetaker_policy(client.store()),
      bug_report_recipients: teamcraft_core::client::bug_reports::recipients(
        client.store(),
        client.user_id(),
      )
      .unwrap_or_default(),
      maybe_backup: teamcraft_core::ui_snapshot::key_backup_state(client.store()).unwrap_or_else(|error| {
        // The settings then show the backup as unknown; the rest of the snapshot still counts.
        tracing::warn!(%error, "the key backup state is unreadable");
        None
      }),
    })
  }

  fn window(&self, conversation: ConversationId, start: usize, len: usize) -> Result<MessageWindow, String> {
    let backend = self.backend.as_ref().ok_or_else(not_set_up)?;
    Ok(MessageWindow::read(backend, conversation, start, len))
  }

  async fn action(&mut self, action: ChatAction) -> Result<(), String> {
    let client = self.client.as_mut().ok_or_else(not_set_up)?;
    // Engine operations of a member's places of the app run in those places' split modules (#1413).
    if let Some(part) = EnginePart::of(&action) {
      return run_engine_part(client, part, action)
        .await
        .map_err(describe_failure);
    }
    // Structure changes are engine operations (they found or change encryption groups).
    match &action {
      ChatAction::OpenDm { user } => {
        return client.open_dm(*user).await.map(|_| ()).map_err(describe_failure);
      },
      ChatAction::OpenGroupDm { users } => {
        return client
          .open_group_dm(users)
          .await
          .map(|_| ())
          .map_err(describe_failure);
      },
      ChatAction::SetActivity { is_idle } => {
        self.send_activity(*is_idle).await;
        return Ok(());
      },
      ChatAction::SetAttention { is_attentive } => {
        let is_back = *is_attentive && self.maybe_attention != Some(true);
        self.send_attention(*is_attentive).await;
        if is_back {
          self.reconcile_calls().await;
        }
        return Ok(());
      },
      ChatAction::AcceptKeyChange { user } => {
        let mut pinned = records::pinned_identities(client.store()).map_err(describe_failure)?;
        if let Some(entry) = pinned.get_mut(user)
          && let Some(new_key) = entry.maybe_changed_to.take()
        {
          entry.public_key = new_key;
          records::pin_identity(client.store(), *user, entry).map_err(describe_failure)?;
        }
        return Ok(());
      },
      _ => {},
    }
    let backend = self.backend.as_ref().ok_or_else(not_set_up)?;
    match action {
      ChatAction::PostMessage {
        conversation,
        maybe_thread,
        body,
      } => backend.post_message(conversation, maybe_thread, &body),
      ChatAction::ToggleReaction {
        conversation,
        message,
        emoji,
      } => backend.toggle_reaction(conversation, message, &emoji),
      ChatAction::MarkRead { conversation } => backend.mark_read(conversation),
      ChatAction::SetFavorite {
        conversation,
        is_favorite,
      } => backend.set_favorite(conversation, is_favorite),
      ChatAction::SetPresence {
        presence,
        maybe_until,
      } => backend.set_presence_until(presence, maybe_until),
      ChatAction::SetCustomStatus { maybe_status } => backend.set_custom_status(maybe_status),
      ChatAction::CreateChannel { .. }
      | ChatAction::OpenDm { .. }
      | ChatAction::OpenGroupDm { .. }
      | ChatAction::AddMember { .. }
      | ChatAction::ChangePassphrase { .. }
      | ChatAction::StageRecoveryKey { .. }
      | ChatAction::SetRecoveryKey { .. }
      | ChatAction::RotateBackupKey { .. }
      | ChatAction::AddPasskey { .. }
      | ChatAction::RemovePasskey { .. }
      | ChatAction::SetActivity { .. }
      | ChatAction::SetAttention { .. }
      | ChatAction::AcceptKeyChange { .. }
      | ChatAction::PublishPolicy { .. }
      | ChatAction::PublishRoster { .. }
      | ChatAction::ForgetProviderAccount { .. }
      | ChatAction::AdminJoinChannel { .. }
      | ChatAction::AdminRemoveFromAllChats { .. }
      | ChatAction::AdminDeleteUser { .. }
      | ChatAction::AdminRemoveGroupLeftover { .. }
      | ChatAction::OrgRecovery { .. }
      | ChatAction::IdentityReset { .. } => {},
      // Message actions, files and workspace management go to the backend, which queues what
      // needs the engine as commands.
      other => {
        if let Some(unhandled) = other.apply_to(backend) {
          tracing::warn!(?unhandled, "chat action not handled");
        }
      },
    }
    let ran = self.run_queued_commands().await;
    // New messages go out right away; failures stay in the outbox for the periodic retry.
    self.flush().await;
    ran.map(|_| ()).map_err(describe_failure)
  }

  /// Runs what the UI adapter queued; returns how many commands there were, or the first failure.
  /// Every command runs even when one fails: they are independent user actions. The failure goes
  /// back to the UI, which shows it (issue #322: a failed action never passes silently).
  async fn run_queued_commands(&mut self) -> Result<usize, CoreError> {
    let commands = self.drain_commands();
    let Some(client) = self.client.as_mut() else {
      return Ok(0);
    };
    let count = commands.len();
    let mut maybe_failure = None;
    for command in commands {
      // A command can take long (a big history page); heartbeats go on meanwhile.
      let result = self
        .connection
        .keep_alive(now_ms(), run_command(client, command))
        .await;
      if let Err(error) = result {
        tracing::warn!(%error, "UI command failed");
        maybe_failure.get_or_insert(error);
      }
    }
    maybe_failure.map_or(Ok(count), Err)
  }

  /// What the UI adapter queued, without the uploads: those run beside the loop
  /// ([`Self::start_upload`]).
  fn drain_commands(&mut self) -> Vec<CoreCommand> {
    let commands = self
      .backend
      .as_ref()
      .map(CoreChatBackend::drain_commands)
      .unwrap_or_default();
    let (uploads, commands): (Vec<_>, Vec<_>) = commands
      .into_iter()
      .partition(|command| matches!(command, CoreCommand::UploadFiles));
    self.is_upload_due |= !uploads.is_empty();
    commands
      .into_iter()
      .filter(|command| match command {
        // Saved beside the loop, like uploads.
        CoreCommand::DownloadFile {
          conversation,
          attachment,
        } => {
          self.downloads.save(*conversation, *attachment);
          false
        },
        CoreCommand::ControlDownload { attachment, control } => {
          self.downloads.control(*attachment, *control);
          false
        },
        _ => true,
      })
      .collect()
  }

  async fn flush(&mut self) {
    let Some(client) = self.client.as_mut() else {
      return;
    };
    if self
      .connection
      .keep_alive(now_ms(), upkeep::flush_sends(client))
      .await
    {
      notify_changed();
    }
  }

  /// Sends what [`Request::Action`] put into the outbox (link previews first), while reads are
  /// answered. A failure was not the action's (that was answered already): it is shown by itself.
  async fn send_queued(&mut self, requests: &mut mpsc::UnboundedReceiver<Request>) {
    let commands = self.drain_commands();
    let outcome = self
      .serve_during(requests, async |client: &mut Client<Api, Store>| {
        let mut maybe_failure = None;
        for command in commands {
          if let Err(error) = run_command(client, command).await {
            maybe_failure.get_or_insert(error);
          }
        }
        upkeep::flush_sends(client).await;
        maybe_failure
      })
      .await;
    if let Some(Some(error)) = outcome {
      tracing::warn!(%error, "sending a queued message failed");
      report_failure(error.to_failure());
    }
    notify_changed();
  }

  /// Starts the next due upload, if none runs: the file is encrypted and announced, then goes up
  /// beside the loop.
  async fn start_upload(&mut self, requests: &mut mpsc::UnboundedReceiver<Request>) {
    if !self.is_upload_due {
      return;
    }
    // A cancelled file (or a message deleted meanwhile) stops its upload: dropping it aborts it.
    if let (Some(upload), Some(client)) = (&self.maybe_upload, &self.client)
      && !client.is_upload_current(upload)
    {
      self.maybe_upload = None;
      notify_changed();
    }
    if self.maybe_upload.is_some() || self.client.is_none() {
      return;
    }
    self.is_upload_due = false;
    let started = self
      .serve_during(requests, async |client: &mut Client<Api, Store>| {
        client.start_upload().await
      })
      .await;
    match started {
      Some(Ok(Some(upload))) => {
        self.maybe_upload = Some(upload);
        // The pending message shows the file's thumbnail from now on.
        notify_changed();
      },
      Some(Ok(None)) | None => {},
      Some(Err(error)) => tracing::debug!(%error, "upload not started"),
    }
  }

  /// The running upload's blob is stored (or failed): the file goes into its message, which is sent
  /// once all its files are up.
  async fn on_uploaded(
    &mut self,
    sent: Result<(), ApiError>,
    requests: &mut mpsc::UnboundedReceiver<Request>,
  ) {
    let Some(upload) = self.maybe_upload.take() else {
      return;
    };
    let finished = self
      .serve_during(requests, async |client: &mut Client<Api, Store>| {
        let step = client.finish_upload(upload, sent).await;
        upkeep::flush_sends(client).await;
        step
      })
      .await;
    if let Some(Err(error)) = finished {
      tracing::debug!(%error, "upload not finished");
    }
    self.is_upload_due = true;
    notify_changed();
  }

  /// Queues one file, decrypted, for the image viewer or an inline picture; it downloads beside
  /// the loop and is answered when it arrived.
  fn queue_attachment(
    &mut self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
    priority: AttachmentPriority,
    reply: oneshot::Sender<Result<SecretBytes, String>>,
  ) {
    let maybe_viewed = self
      .backend
      .as_ref()
      .and_then(|backend| backend.viewed_file(conversation, message, file_id));
    let Some((reference, max_bytes)) = maybe_viewed else {
      drop(reply.send(Err("no such file in this conversation".to_owned())));
      return;
    };
    // A closed reply channel (the caller gave up) needs nothing.
    // The caller dropping its end (row scrolled away, viewer closed) cancels a file still waiting.
    let reply = Rc::new(RefCell::new(Some(reply)));
    let asker = reply.clone();
    let deliver = move |opened: Result<SecretBytes, String>| {
      if let Some(reply) = reply.borrow_mut().take() {
        drop(reply.send(opened));
      }
    };
    let is_wanted = move || asker.borrow().as_ref().is_some_and(|reply| !reply.is_canceled());
    self.downloads.view_capped_while(
      reference,
      max_bytes,
      priority.into(),
      Box::new(deliver),
      Box::new(is_wanted),
    );
  }

  /// Queues opening a video to stream; it is answered once the blob's header arrived.
  fn queue_stream_open(
    &mut self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
    reply: oneshot::Sender<Result<OpenedStream, String>>,
  ) {
    let maybe_reference = self
      .backend
      .as_ref()
      .and_then(|backend| backend.attachment_ref(conversation, message, file_id));
    let Some(reference) = maybe_reference else {
      drop(reply.send(Err("no such file in this conversation".to_owned())));
      return;
    };
    self
      .downloads
      .open_stream(reference, Box::new(move |opened| drop(reply.send(opened))));
  }

  /// Starts the downloads that may run now.
  async fn start_downloads(&mut self) {
    let Some(client) = self.client.as_mut() else {
      return;
    };
    if self
      .connection
      .keep_alive(now_ms(), self.downloads.start_due(client))
      .await
    {
      notify_changed();
    }
  }

  /// Tells the UI to read again when the transfers in flight moved on, at most every
  /// [`TRANSFER_PROGRESS`] (the loop wakes up for it while there are any).
  fn report_progress(&mut self) {
    let Some(client) = self.client.as_ref() else {
      return;
    };
    let moved = client.transfers().moved_bytes();
    if moved != self.maybe_reported_bytes {
      self.maybe_reported_bytes = moved;
      // Shown with the files, outside the store: the screens' numbers move (issue #2533).
      client.store().note_shown_change();
      notify_local();
    }
  }

  /// Whether a page of a catch-up's backlog is due (issue #1448): not while the sync is paused for
  /// storage space, nor offline, nor while the page is out of view (issue #1910; the loop's tick
  /// notices when it comes back).
  fn is_background_history_due(&self) -> bool {
    !self.is_sync_paused
      && self.connection.is_connected()
      && is_page_visible()
      && self
        .client
        .as_ref()
        .is_some_and(Client::is_background_history_due)
  }

  /// When the data export's next step is due: now, or when its wait for the network ends.
  fn export_due_at_ms(&self) -> Option<i64> {
    match &self.export {
      WebExportSlot::Running(run) if self.client.is_some() => Some(run.job.retry_at_ms().unwrap_or(i64::MIN)),
      _ => None,
    }
  }

  /// The guest build (#2571) has no data export: a guest's page never starts one.
  #[cfg(not(feature = "member"))]
  async fn export_step(&mut self, _requests: &mut mpsc::UnboundedReceiver<Request>) {}

  /// One step of the data export, when it is due; the UI's reads are answered meanwhile.
  #[cfg(feature = "member")]
  async fn export_step(&mut self, requests: &mut mpsc::UnboundedReceiver<Request>) {
    if self.export_due_at_ms().is_none_or(|due| now_ms() < due) {
      return;
    }
    let WebExportSlot::Running(mut run) = std::mem::take(&mut self.export) else {
      return;
    };
    let maybe_outcome = self
      .serve_during(requests, async |client: &mut Client<Api, Store>| {
        let WebExportRun { job, sink, .. } = run.as_mut();
        // The export's card is in the security settings, so their module is there already.
        match crate::areas::export_step(ExportTurn { job, sink, client }).await {
          Ok(stepping) => stepping.await,
          Err(error) => Err(ExportError::Core(part_not_loaded(&error))),
        }
      })
      .await;
    let outcome = match maybe_outcome {
      Some(outcome) => outcome,
      // No client any more (signed out meanwhile): the export ends with it.
      None => Err(ExportError::Invalid("the client closed")),
    };
    self.export = match outcome {
      Ok(ExportStep::Continue | ExportStep::RetryAt(_)) => WebExportSlot::Running(run),
      Ok(ExportStep::Done) => {
        let WebExportRun { job, sink, file_name } = *run;
        let progress = job.progress();
        match sink.finish(&file_name) {
          Ok(()) => {
            tracing::info!("the data export was handed to the browser");
            WebExportSlot::Ended(DataExportStatus::Done { progress, file_name })
          },
          Err(error) => {
            tracing::warn!(%error, "the data export could not be saved");
            WebExportSlot::Ended(DataExportStatus::Failed {
              reason: error.failure(),
              progress,
            })
          },
        }
      },
      Err(error) => {
        let progress = run.job.progress();
        drop(run);
        self.forget_export();
        WebExportSlot::Ended(DataExportStatus::Failed {
          reason: error.failure(),
          progress,
        })
      },
    };
  }

  fn forget_export(&self) {
    if let Some(store) = &self.store
      && let Err(error) = ExportJob::forget(store)
    {
      tracing::warn!(%error, "could not delete the data export's checkpoint");
    }
  }

  /// Answers a request of the export card. The browser can't continue an export a reload ended:
  /// its pieces went with the page, so `Resume` does nothing and the checkpoint is deleted.
  fn data_export(&mut self, request: DataExportRequest) -> DataExportStatus {
    if !matches!(self.export, WebExportSlot::Running(_))
      && let Some(store) = &self.store
      && matches!(ExportJob::stored(store), Ok(Some(_)))
    {
      tracing::info!("a data export a reload ended was dropped");
      self.forget_export();
    }
    match request {
      DataExportRequest::Status | DataExportRequest::Resume | DataExportRequest::Discard => {},
      DataExportRequest::Start { options, labels } => {
        if let (false, Some(client)) = (
          matches!(self.export, WebExportSlot::Running(_)),
          self.client.as_ref(),
        ) {
          let file_name = teamcraft_core::export::suggested_file_name(now_ms());
          self.export = match ExportJob::start(client, options, *labels, file_name.clone()) {
            Ok(job) => WebExportSlot::Running(Box::new(WebExportRun {
              job,
              sink: BlobSink::new(),
              file_name,
            })),
            Err(error) => {
              tracing::warn!(%error, "the data export could not start");
              WebExportSlot::Ended(DataExportStatus::Failed {
                reason: error.failure(),
                progress: Default::default(),
              })
            },
          };
        }
      },
      DataExportRequest::Cancel => {
        if matches!(self.export, WebExportSlot::Running(_)) {
          self.export = WebExportSlot::Ended(DataExportStatus::Cancelled);
          self.forget_export();
          tracing::info!("the data export was cancelled");
        }
      },
      DataExportRequest::Dismiss => {
        if matches!(self.export, WebExportSlot::Ended(_)) {
          self.export = WebExportSlot::Idle;
        }
      },
    }
    match &self.export {
      WebExportSlot::Running(run) => run.job.status(),
      WebExportSlot::Ended(status) => status.clone(),
      WebExportSlot::Idle => DataExportStatus::Idle,
    }
  }

  /// One page of a backlog; the UI's reads are answered meanwhile.
  /// Paced ([`BACKLOG_PAGE_GAP`]), and the UI reads again at most once per [`SYNC_PROGRESS`]
  /// for what the pages changed, and once more when they are done.
  async fn load_background_history(&mut self, requests: &mut mpsc::UnboundedReceiver<Request>) {
    let started = now_ms();
    // The wall clock went back: the pause counts from now, not from the time before the jump.
    self.background.next_page_ms = rewound(self.background.next_page_ms, started, TICK);
    if self.is_background_history_due() && started >= self.background.next_page_ms {
      let read = self
        .serve_during(requests, async |client: &mut Client<Api, Store>| {
          client.load_background_history_page().await
        })
        .await;
      let ended = now_ms();
      let took = ended.saturating_sub(started);
      self.background.next_page_ms = ended.saturating_add(took.max(millis(BACKLOG_PAGE_GAP)));
      self.background.is_change_untold |= read == Some(true);
    }
    self.tell_background_change();
  }

  fn tell_background_change(&mut self) {
    if !self.background.is_change_untold {
      return;
    }
    let now = now_ms();
    let is_done = !self.is_background_history_due();
    if is_done || now.saturating_sub(self.background.last_told_ms) >= millis(SYNC_PROGRESS) {
      self.background.is_change_untold = false;
      self.background.last_told_ms = now;
      notify_changed();
    }
  }

  /// Runs `work` with the client while the UI's reads (and new messages) are answered from the
  /// store, as during a connect. `None` without a client.
  async fn serve_during<T>(
    &mut self,
    requests: &mut mpsc::UnboundedReceiver<Request>,
    work: impl AsyncFnOnce(&mut Client<Api, Store>) -> T,
  ) -> Option<T> {
    let Self {
      client: Some(client),
      store: Some(store),
      backend: Some(backend),
      connection,
      status,
      store_health,
      maybe_last_security,
      snapshots,
      catch_up_focus,
      deferred,
      is_closed,
      has_queued_sends,
      ..
    } = self
    else {
      return None;
    };
    let reads = SyncReads {
      backend,
      store,
      stored: Cell::new(StoredWorkspace::of(backend)),
      status,
      store_health,
      maybe_security: maybe_last_security.as_ref(),
      snapshots,
      focus: catch_up_focus,
      has_queued_sends,
      transfers: client.transfers(),
    };
    let working = pin!(connection.keep_alive(now_ms(), work(client)));
    Some(reads.serve(working, requests, deferred, is_closed).await)
  }

  /// Connects when due. A fresh session's full sync can take minutes on a workspace that grew
  /// meanwhile (issue #247): until it is done, the UI's reads are answered from the local store,
  /// which the sync fills as it goes (`sync_reads`), and requests that need the client wait for
  /// the end of the connect.
  async fn connect(&mut self, requests: &mut mpsc::UnboundedReceiver<Request>) {
    // A connect's sync would only add to what waits for storage space ([`Self::check_store`]).
    if self.is_sync_paused {
      return;
    }
    if self.maybe_last_security.is_none() && self.client.is_some() {
      self.maybe_last_security = self.security_snapshot().ok();
    }
    let Self {
      client: Some(client),
      store: Some(store),
      backend: Some(backend),
      connection,
      status,
      store_health,
      maybe_last_security,
      snapshots,
      catch_up_focus,
      deferred,
      is_closed,
      has_queued_sends,
      ..
    } = self
    else {
      return;
    };
    let outcome = {
      let transfers = client.transfers();
      let mut connecting = pin!(connection.connect_if_due(client));
      // No attempt due (the usual case): done without a timer or a look at the store.
      match poll_immediate(connecting.as_mut()).await {
        Some(outcome) => outcome,
        None => {
          let reads = SyncReads {
            backend,
            store,
            stored: Cell::new(StoredWorkspace::of(backend)),
            status,
            store_health,
            maybe_security: maybe_last_security.as_ref(),
            snapshots,
            focus: catch_up_focus,
            has_queued_sends,
            transfers,
          };
          reads
            .serve(connecting.as_mut(), requests, deferred, is_closed)
            .await
        },
      }
    };
    if outcome.is_some() {
      self.repeat_reports().await;
      // Back online: what waited goes out now, not on the next tick.
      // async-ok: the core's own flag (a cell), not a signal.
      self.has_queued_sends.set(true);
      self.is_upload_due = true;
      notify_changed();
    }
  }

  /// Answers the [`Request::CatchUp`] requests while connected, once the connect's catch-up and a
  /// resumed session's replay are done: requests that came during a connect wait for its end, and
  /// the replayed events come after it (the core's runner does the same).
  fn answer_caught_up(&mut self) {
    if self.caught_up.is_empty()
      || !self.connection.is_connected()
      || self.client.as_ref().is_none_or(Client::is_replaying)
    {
      return;
    }
    for caught_up in self.caught_up.drain(..) {
      // The asker may have given up meanwhile; nothing to tell it then.
      let _ = caught_up.send(());
    }
  }

  async fn on_frame(&mut self, frame: Option<Result<GatewayServerMessage, ApiError>>) {
    let Some(client) = self.client.as_mut() else {
      return;
    };
    if self.connection.on_frame(client, frame).await {
      notify_changed();
    }
  }

  async fn on_tick(&mut self) {
    let now = now_ms();
    if self.client.is_some() {
      self.connection.on_tick(now).await;
    }
    // The UI reads who types again once an indicator ran out.
    if self.client.as_ref().is_some_and(Client::drop_expired_typing) {
      notify_changed();
    }
    // The clock went back: the upkeep runs now, not after the jump.
    self.next_tick_ms = rewound(self.next_tick_ms, now, TICK);
    if now < self.next_tick_ms {
      // Woken for the connection only.
      return;
    }
    self.next_tick_ms = now.saturating_add(millis(TICK));
    // Retries of failed uploads come due with time.
    self.is_upload_due = true;
    self.save_push_session();
    let Some(client) = self.client.as_mut() else {
      return;
    };
    if self.is_sync_paused {
      return;
    }
    // The upkeep may resync many conversations; heartbeats go on meanwhile.
    let upkeep = &mut self.upkeep;
    let is_member = is_member_page();
    let work = async move {
      let is_changed = upkeep.tick_shared(client).await;
      if !is_member {
        return is_changed;
      }
      member_rounds(upkeep, client, is_changed).await
    };
    if self.connection.keep_alive(now, work).await {
      notify_changed();
    }
  }

  /// Tells the server how far the DMs this device stored reach (delivered ticks, issue #598).
  async fn report_delivered(&mut self) {
    if let Some(client) = self.client.as_mut() {
      client.report_delivered(&mut self.connection, now_ms()).await;
    }
  }

  /// Tells the other members connected now about the page of notes open here (dropped offline).
  async fn announce_canvas(&mut self, conversation: ConversationId, note: CanvasPresenceNote) {
    if let Some(client) = self.client.as_ref() {
      self
        .canvas_presence
        .announce(client, &mut self.connection, conversation, note, now_ms())
        .await;
    }
  }

  /// Tells the other members that the user types (throttled; dropped while offline).
  async fn announce_typing(&mut self, conversation: ConversationId, maybe_thread: Option<ThreadId>) {
    if self.client.is_some() {
      self
        .typing
        .announce(&mut self.connection, conversation, maybe_thread, now_ms())
        .await;
    }
  }

  /// Tells the server whether this device is idle (docs/gateway.md); a failure ends the connection
  /// like a failed heartbeat. Remembered so a new connection repeats it.
  async fn send_activity(&mut self, is_idle: bool) {
    self.is_idle = is_idle;
    let activity = if is_idle {
      DeviceActivity::Idle
    } else {
      DeviceActivity::Active
    };
    if let Some(client) = self.client.as_mut() {
      client.set_device_activity(activity.clone());
    }
    let message = GatewayClientMessage::SetActivity { activity };
    if self.connection.is_connected() && !self.connection.send(now_ms(), &message).await {
      tracing::warn!("could not report the device activity");
    }
  }

  /// Tells the server whether the user is looking at this session (notifications.md, "Attention").
  /// Remembered so a new connection repeats it.
  async fn send_attention(&mut self, is_attentive: bool) {
    self.maybe_attention = Some(is_attentive);
    let message = GatewayClientMessage::Attention { is_attentive };
    if self.connection.is_connected() && !self.connection.send(now_ms(), &message).await {
      tracing::warn!("could not report the attention");
    }
  }

  /// The user came back to the app: its call bars are checked against the server's running calls
  /// (issue #976), in case a call event got lost while they were away. Only while connected: a new
  /// connection checks anyway.
  async fn reconcile_calls(&mut self) {
    if !self.connection.is_connected() {
      return;
    }
    if let Some(client) = self.client.as_mut()
      && let Err(error) = client.reconcile_calls().await
    {
      tracing::warn!(%error, "could not read the running calls");
    }
  }

  /// What a new connection has to hear again: the device's activity and attention.
  async fn repeat_reports(&mut self) {
    self.send_activity(self.is_idle).await;
    if let Some(is_attentive) = self.maybe_attention {
      self.send_attention(is_attentive).await;
    }
  }
}

fn now_ms() -> i64 {
  SystemClock.now_ms()
}

fn millis(duration: Duration) -> i64 {
  i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// What the core can answer while a connect holds the client: reads of the local store.
struct SyncReads<'a> {
  backend: &'a CoreChatBackend<Store>,
  store: &'a Store,
  /// Becomes [`StoredWorkspace::Known`] as soon as the sync has stored the conversation list.
  stored: Cell<StoredWorkspace>,
  status: &'a CoreStatus,
  store_health: &'a StoreHealth,
  maybe_security: Option<&'a SecuritySnapshot>,
  snapshots: &'a RefCell<SnapshotCache>,
  focus: &'a CatchUpFocus,
  /// Set when a new message went into the outbox; the loop sends it once the client is free.
  has_queued_sends: &'a Cell<bool>,
  transfers: Transfers,
}

impl SyncReads<'_> {
  /// Answers reads until the connect is done; the rest is queued in `deferred`. Every
  /// [`SYNC_PROGRESS`], this tab's UI is told to read again if the sync wrote anything and the page
  /// is visible (follower tabs hear about it when the connect is done).
  async fn serve<F: Future + Unpin>(
    &self,
    mut connecting: F,
    requests: &mut mpsc::UnboundedReceiver<Request>,
    deferred: &mut VecDeque<Request>,
    is_closed: &mut bool,
  ) -> F::Output {
    let mut seen_revision = self.store.inner().write_revision();
    let mut seen_caught_up = self.focus.caught_up_count();
    let mut seen_moved = self.transfers.moved_bytes();
    // Deadlines, not a fresh sleep per wake-up: a burst of reads must not postpone the progress.
    let mut progress = Box::pin(platform::sleep(SYNC_PROGRESS));
    loop {
      let request = if *is_closed {
        Either::Left(pending())
      } else {
        Either::Right(requests.next())
      };
      // The conversation the user opened is shown as soon as the sync woke this for it.
      let focus_caught_up = pin!(self.focus.caught_up_since(seen_caught_up));
      let wakes = select(progress.as_mut(), focus_caught_up);
      match select(&mut connecting, select(request, wakes)).await {
        Either::Left((outcome, _)) => return outcome,
        Either::Right((Either::Left((Some(request), _)), _)) => {
          if let Some(request) = self.answer(request).await {
            deferred.push_back(request);
          }
        },
        Either::Right((Either::Left((None, _)), _)) => *is_closed = true,
        Either::Right((Either::Right((Either::Left(((), _)), _)), _)) => {
          progress = Box::pin(platform::sleep(SYNC_PROGRESS));
          let revision = self.store.inner().write_revision();
          if revision != seen_revision && self.has_become_known(deferred).await {
            notify_local();
          }
          // A download or upload in flight: its progress.
          let moved = self.transfers.moved_bytes();
          if moved.is_some() && moved != seen_moved && is_page_visible() {
            seen_moved = moved;
            self.store.note_shown_change();
            notify_local();
          }
          if revision != seen_revision && is_page_visible() {
            seen_revision = revision;
            notify_local();
          }
        },
        Either::Right((Either::Right((Either::Right((caught_up, _)), _)), _)) => {
          seen_caught_up = caught_up;
          if is_page_visible() {
            seen_revision = self.store.inner().write_revision();
            notify_local();
          }
        },
      }
    }
  }

  /// A first sync stores the conversation list before it catches each one up (issue #247): from
  /// then on the workspace is shown, each conversation marked while it is caught up, and the
  /// requests that waited for it are answered. Returns whether that happened now.
  async fn has_become_known(&self, deferred: &mut VecDeque<Request>) -> bool {
    if self.stored.get() == StoredWorkspace::Known
      || StoredWorkspace::of(self.backend) == StoredWorkspace::Empty
    {
      return false;
    }
    self.stored.set(StoredWorkspace::Known);
    for request in std::mem::take(deferred) {
      if let Some(request) = self.answer(request).await {
        deferred.push_back(request);
      }
    }
    true
  }

  /// Answers a read; hands back a request that has to wait.
  async fn answer(&self, request: Request) -> Option<Request> {
    // The badge goes at once; the read position needs the client and waits (issue #778).
    if let Request::Action(action, _) = &request
      && let ChatAction::MarkRead { conversation } = **action
    {
      self.backend.show_read_now(conversation);
      notify_changed();
    }
    let request = match request {
      Request::Snapshot(_) | Request::SnapshotChanges(..) => return self.answer_snapshot(request).await,
      // Never held back by a sync or an upload: the message shows at once and goes out after.
      Request::Action(action, reply) if action.is_outbox_write() => {
        queue_send(self.backend, *action);
        // async-ok: a cell of the core's sync, not a signal.
        self.has_queued_sends.set(true);
        drop(reply.send(Ok(())));
        notify_changed();
        return None;
      },
      // Typing arriving during a sync would go out late: dropped.
      Request::Action(action, reply) if action.typing_place().is_some() => {
        drop(reply.send(Ok(())));
        return None;
      },
      // So would a word about the notes; the editor's next refresh says it again.
      Request::Action(action, reply) if action.canvas_announcement().is_some() => {
        drop(reply.send(Ok(())));
        return None;
      },
      Request::Focus(conversation) => {
        // The sync holding the client takes it between two steps.
        // async-ok: a cell of the core's sync, not a signal.
        self.focus.set(conversation);
        return None;
      },
      other => other,
    };
    let read = match &request {
      // async-ok: a cell of the core's sync, not a signal.
      Request::Status(_) if self.stored.get() == StoredWorkspace::Empty => {
        // Ready with an empty store would show an empty workspace: the first sync is awaited.
        return Some(request);
      },
      Request::Status(_) | Request::StoreHealth(_) => None,
      Request::Messages {
        conversation,
        start,
        len,
        ..
      } => {
        // The conversation the user opened is caught up next.
        // async-ok: a cell of the core's sync, not a signal.
        self.focus.set(*conversation);
        Some(SyncRead::Messages {
          conversation: *conversation,
          start: *start,
          len: *len,
        })
      },
      Request::Thread {
        conversation, thread, ..
      } => Some(SyncRead::Thread {
        conversation: *conversation,
        thread: *thread,
      }),
      // Commands a query queues run with the next query after the connect.
      Request::Query(query, _) => Some(SyncRead::Query(query.clone())),
      _ => return Some(request),
    };
    let maybe_answer = match read {
      // async-ok: a cell of the core's sync, not a signal.
      Some(read) => match answer_during_sync(read, self.backend, self.stored.get(), self.maybe_security) {
        Some(answer) => Some(answer),
        None => return Some(request),
      },
      None => None,
    };
    // A closed reply channel (the caller gave up) needs nothing.
    match (request, maybe_answer) {
      (Request::Status(reply), None) => drop(reply.send(self.status.clone())),
      (Request::StoreHealth(reply), None) => drop(reply.send(self.store_health.clone())),
      (Request::Messages { reply, .. }, Some(SyncReadAnswer::Messages(window))) => {
        drop(reply.send(Ok(window)))
      },
      (Request::Thread { reply, .. }, Some(SyncReadAnswer::Thread(messages))) => {
        drop(reply.send(Ok(messages)))
      },
      (Request::Query(_, reply), Some(SyncReadAnswer::Query(answer))) => drop(reply.send(Ok(answer))),
      // Invariant: `answer_during_sync` answers with the variant of the read. Should it not, the
      // request waits for the sync like any other.
      (request, _) => return Some(request),
    }
    None
  }
}

impl SyncReads<'_> {
  /// The snapshot from the cache, as far as the sync has filled the store. Waits while the
  /// workspace was empty or no security part was taken yet (it needs the client).
  // `serve` answers one request at a time: no other borrow of the cache comes in during the read's
  // yields.
  #[allow(clippy::await_holding_refcell_ref)]
  async fn answer_snapshot(&self, request: Request) -> Option<Request> {
    let (StoredWorkspace::Known, Some(security)) = (self.stored.get(), self.maybe_security) else {
      return Some(request);
    };
    let changes = self.store.take_changes();
    let security = || Some(security.clone());
    match request {
      Request::Snapshot(reply) => {
        let snapshot = self
          .snapshots
          .borrow_mut()
          .snapshot(self.backend, changes, security);
        drop(reply.send(Ok(snapshot)));
      },
      Request::SnapshotChanges(maybe_since, reply) => {
        let answer = start_timing::timed(
          Part::SnapshotBuild,
          self.snapshots.borrow_mut().changes_since_sliced(
            self.backend,
            changes,
            security,
            maybe_since,
            SNAPSHOT_SLICE,
          ),
        )
        .await;
        drop(reply.send(Ok(answer)));
      },
      other => return Some(other),
    }
    None
  }
}

/// Writes a change ([`ChatAction::is_outbox_write`]) into the outbox; the loop sends it.
fn queue_send(backend: &CoreChatBackend<Store>, action: ChatAction) {
  if let Some(unhandled) = action.apply_to(backend) {
    tracing::warn!(?unhandled, "chat action not handled");
  }
}

fn is_page_visible() -> bool {
  if core_worker::is_worker() {
    return core_worker::is_page_visible();
  }
  web_sys::window()
    .and_then(|window| window.document())
    .is_none_or(|document| document.visibility_state() == web_sys::VisibilityState::Visible)
}

/// Opens the account's store, the encrypted SQLite store (moved from the sealed records the first
/// time, `areas::open_sql_store`): in the core's worker on OPFS (a member who turned it on, or whose
/// store lives there), else in the page on its IndexedDB mirror (a member's core by default, a
/// meeting guest's always; store plan S7; its flush is the write barrier's, `Core::api`). The worker
/// of a tab that handed over may still be letting go of the files, and one of a tab that crashed lets
/// go late (#2666): a refused open is tried again with backoff ([`OpenRetry`]) while `on_progress`
/// shows the wait, and fails with [`StoreError::InUse`] after it.
async fn open_store(
  name: &str,
  key: &teamcraft_crypto::secret::SymmetricKey,
  on_progress: impl FnMut(StoreOpening) -> ControlFlow<()> + 'static,
) -> Result<WebStore, StoreError> {
  let place = match core_worker::is_worker() {
    true => SqlPlace::Worker,
    false => SqlPlace::Page,
  };
  let progress: Rc<RefCell<dyn FnMut(StoreOpening) -> ControlFlow<()>>> = Rc::new(RefCell::new(on_progress));
  let mut retry = OpenRetry::new(now_ms());
  loop {
    let reporting = Rc::clone(&progress);
    let opened = match crate::areas::open_sql_store(
      place,
      name.to_owned(),
      key.duplicate(),
      Box::new(move |percent| (reporting.borrow_mut())(StoreOpening::Building { percent })),
    )
    .await
    {
      Ok(open) => open.await,
      Err(error) => Err(StoreError::Database(format!(
        "the store's module didn't load: {error}"
      ))),
    };
    match opened {
      Ok(store) => {
        tracing::info!(?place, "opened the local store");
        return Ok(store);
      },
      // Only a worker's files are held by another worker; the page's mirror has no lock.
      Err(StoreError::InUse) if place == SqlPlace::Worker => {
        let Some(pause) = retry.next_pause(now_ms()) else {
          tracing::warn!("another worker still holds the store's files: gave up waiting");
          return Err(StoreError::InUse);
        };
        if (progress.borrow_mut())(StoreOpening::WaitingForFiles).is_break() {
          return Err(StoreError::InUse);
        }
        tracing::debug!(
          pause_ms = pause.as_millis(),
          "the store's files are held: trying again"
        );
        platform::sleep(pause).await;
      },
      Err(error) => return Err(error),
    }
  }
}

/// A background command's failure, for the user: shown here, or by the page of the core's worker.
fn report_failure(failure: teamcraft_client_api::failure::ActionFailure) {
  if core_worker::is_worker() {
    core_worker::report_failure(&failure);
  } else {
    crate::feedback::report_background_failure(failure);
  }
}

/// Whether the account's store was set up on this device before (`localStorage`, the page's).
fn was_store_ready(user: UserId) -> bool {
  if core_worker::is_worker() {
    return core_worker::was_store_ready();
  }
  load_string(&store_ready_key(user)).is_some()
}

/// Notes that the account's store is set up on this device.
fn mark_store_ready(user: UserId) {
  if core_worker::is_worker() {
    core_worker::mark_store_ready();
  } else {
    store_string(&store_ready_key(user), "1");
  }
}

/// The renditions whose message went away (#749) and every picture of a purged or no longer listed
/// conversation (#1161): out of the media cache. A conversation's record in the store goes once its
/// pictures did; until then later snapshots and the next start try again.
fn drop_removed_media(store: &Store) {
  crate::persisted_media::drop_renditions(store.take_removed_renditions());
  let purges = store.take_media_purges();
  if purges.is_empty() {
    return;
  }
  let store = store.clone();
  crate::persisted_media::drop_conversations(purges, move |conversation, outcome| {
    let confirmed = outcome.and_then(|()| {
      store
        .media_purged(conversation)
        .map_err(|error| error.to_string())
    });
    if let Err(error) = confirmed {
      tracing::debug!(conversation_id = %conversation, %error, "could not drop a conversation's cached pictures");
      store.media_purge_failed(conversation);
    }
  });
}

/// Adds to `answer` whose screens' numbers moved since the reader's cursor (issue #2533): the UI
/// then asks again only the answers of those conversations. A reader of another epoch (a core that
/// started since) or without a number learns that everything moved.
fn with_view_moves(
  mut answer: SnapshotChanges,
  maybe_since: Option<SnapshotCursor>,
  store: &Store,
) -> SnapshotChanges {
  let maybe_seen = maybe_since
    .filter(|since| since.epoch == answer.cursor.epoch && since.views > 0)
    .map(|since| since.views);
  let moved = store.view_revisions().moved_since(maybe_seen.unwrap_or(0));
  answer.cursor.views = moved.at;
  answer.maybe_view_moves = Some(match maybe_seen {
    Some(_) if !moved.is_shared => ViewMoves {
      is_everything: false,
      conversations: moved.conversations,
    },
    _ => ViewMoves {
      is_everything: true,
      conversations: Vec::new(),
    },
  });
  answer
}

fn not_set_up() -> String {
  "this device is not set up yet".to_owned()
}

/// The status for an error of opening the store or the client: unreadable data asks the user what
/// to do (issue #160); anything else is a failure.
fn unreadable_status(error: CoreError) -> Result<CoreStatus, String> {
  match error.unreadable_store() {
    Some(problem) => {
      tracing::error!(%error, ?problem, "the local database is unreadable");
      Ok(CoreStatus::StoreUnreadable {
        problem: match problem {
          UnreadableStore::Damaged => StoreProblem::Damaged,
          UnreadableStore::NewerVersion => StoreProblem::NewerVersion,
        },
      })
    },
    None => Err(error.to_string()),
  }
}

/// Error text for the UI: the cause, without internal type names.
/// The split module an engine operation of a chat action runs in (#1413): the places of a member's
/// app that ask for it. A guest's page never does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnginePart {
  /// A new channel (the workspace dialogs) and a member added to one.
  Workspace,
  /// The recovery passphrase and the recovery key (the security settings).
  Settings,
  /// The administration console: the workspace's policy and roster, its operations on users.
  Admin,
}

impl EnginePart {
  fn of(action: &ChatAction) -> Option<Self> {
    match action {
      ChatAction::CreateChannel { .. } | ChatAction::AddMember { .. } => Some(Self::Workspace),
      ChatAction::ChangePassphrase { .. }
      | ChatAction::StageRecoveryKey { .. }
      | ChatAction::SetRecoveryKey { .. }
      | ChatAction::RotateBackupKey { .. }
      | ChatAction::AddPasskey { .. }
      | ChatAction::RemovePasskey { .. } => Some(Self::Settings),
      ChatAction::PublishPolicy { .. }
      | ChatAction::PublishRoster { .. }
      | ChatAction::ForgetProviderAccount { .. }
      | ChatAction::AdminJoinChannel { .. }
      | ChatAction::AdminRemoveFromAllChats { .. }
      | ChatAction::AdminDeleteUser { .. }
      | ChatAction::AdminRemoveGroupLeftover { .. }
      | ChatAction::OrgRecovery { .. }
      | ChatAction::IdentityReset { .. } => Some(Self::Admin),
      _ => None,
    }
  }
}

/// Whether a member's page runs the core, not a meeting guest's. A worker runs only a member's;
/// the guest build (#2571) only a guest's, so there the member's branches aren't in the build.
#[cfg(not(feature = "member"))]
fn is_member_page() -> bool {
  false
}

/// Whether a member's page runs the core, not a meeting guest's. A worker runs only a member's.
#[cfg(feature = "member")]
fn is_member_page() -> bool {
  if core_worker::is_worker() {
    return true;
  }
  SETUP.with(|setup| {
    setup
      .borrow()
      .as_ref()
      .is_some_and(|setup| setup.page == PageKind::Member)
  })
}

/// A member's page's rounds of the upkeep after the shared ones: the member rounds, then the
/// calendars'. Whether the store may have changed.
#[cfg(feature = "member")]
async fn member_rounds(upkeep: &mut Upkeep, client: &mut WebClient, is_changed: bool) -> bool {
  let is_changed = is_changed | run_member_rounds(upkeep, client).await;
  is_changed | run_calendar_round(upkeep, client).await
}

/// The guest build (#2571) runs no member's page, nor the code of its rounds.
#[cfg(not(feature = "member"))]
async fn member_rounds(_upkeep: &mut Upkeep, _client: &mut WebClient, is_changed: bool) -> bool {
  is_changed
}

/// What the member-only rounds of the upkeep run on (`areas::member_rounds`).
#[cfg(feature = "member")]
pub(crate) struct MemberRoundsTurn<'a> {
  pub(crate) upkeep: &'a mut Upkeep,
  pub(crate) client: &'a mut WebClient,
}

/// The upkeep's member-only rounds, after every tick of a member's page: their code is in the
/// signed-in app's module (`session`), which that page loads anyway; a guest's page never calls
/// this. While the module can't load (offline before it was cached, a deploy in between) they wait:
/// the workspace's signing stays due and runs once it does, roles and leavers keep their own state.
#[cfg(feature = "member")]
async fn run_member_rounds(upkeep: &mut Upkeep, client: &mut WebClient) -> bool {
  match crate::areas::member_rounds(MemberRoundsTurn { upkeep, client }).await {
    Ok(running) => running.await,
    Err(error) => {
      // The signed-in app is in the same module, so the user sees it didn't load.
      tracing::debug!(%error, "the signed-in app's module did not load: member rounds wait");
      false
    },
  }
}

/// The upkeep's calendar round (docs/calendar.md §11), after the member rounds of a member's page:
/// its code is in the calendars' module (`calendar_engine`), which loads here, after the page's
/// start, and not with either first visit. While it can't load (offline before it was cached, a
/// deploy in between) the calendars wait and the round runs on a later tick.
#[cfg(feature = "member")]
async fn run_calendar_round(upkeep: &mut Upkeep, client: &mut WebClient) -> bool {
  match crate::areas::calendar_round(MemberRoundsTurn { upkeep, client }).await {
    Ok(running) => running.await,
    Err(error) => {
      tracing::debug!(%error, "the calendars' module did not load: the calendar round waits");
      false
    },
  }
}

/// A query of the calendars ([`ChatQuery::answer_calendar`]), answered in the calendars' module
/// (`calendar_engine`): only a member's calendar screens and reminders ask.
#[cfg(feature = "member")]
async fn answer_calendar(backend: &CoreChatBackend<Store>, query: ChatQuery) -> Result<ChatAnswer, String> {
  crate::areas::calendar_query(backend, query)
    .await
    .map_err(|error| describe_failure(part_not_loaded(&error)))
}

/// The guest build (#2571): a meeting guest has no calendars, nor their code.
#[cfg(not(feature = "member"))]
async fn answer_calendar(_backend: &CoreChatBackend<Store>, _query: ChatQuery) -> Result<ChatAnswer, String> {
  Err(describe_failure(CoreError::MemberOnly))
}

/// The engine operations of [`EnginePart::Workspace`] (in the `workspace` chunk).
#[cfg(feature = "member")]
pub(crate) async fn workspace_action(client: &mut WebClient, action: ChatAction) -> Result<(), CoreError> {
  match action {
    ChatAction::CreateChannel { space, name } => client.create_channel(space, &name).await.map(|_| ()),
    ChatAction::AddMember { conversation, user } => client.add_member(conversation, user).await,
    _ => Err(not_this_part()),
  }
}

/// The engine operations of [`EnginePart::Settings`] (in the `settings` chunk).
#[cfg(feature = "member")]
pub(crate) async fn settings_action(client: &mut WebClient, action: ChatAction) -> Result<(), CoreError> {
  match action {
    ChatAction::ChangePassphrase { passphrase } => {
      let passphrase = SecretBytes::new(passphrase.into_bytes());
      client
        .upload_key_bag_with(&passphrase, Argon2Settings::default())
        .await
    },
    ChatAction::StageRecoveryKey { recovery_key } => {
      let recovery_key = teamcraft_core::parse_recovery_key(&recovery_key.0)?;
      client.stage_recovery_key(&recovery_key).await
    },
    ChatAction::SetRecoveryKey { recovery_key } => {
      let recovery_key = teamcraft_core::parse_recovery_key(&recovery_key)?;
      client.set_recovery_key(&recovery_key).await
    },
    ChatAction::RotateBackupKey { recovery_key } => {
      let recovery_key = teamcraft_core::parse_recovery_key(&recovery_key.0)?;
      client.rotate_backup_key_with_kit(&recovery_key).await
    },
    ChatAction::AddPasskey { passkey, prf_output } => {
      let credential = passkey_wire::from_wire(&passkey)?;
      client
        .add_passkey(credential, &passkey_wire::prf_output(&prf_output.0)?)
        .await
    },
    ChatAction::RemovePasskey { credential_id } => {
      client
        .remove_passkey(&passkey_wire::credential_id(&credential_id)?)
        .await
    },
    _ => Err(not_this_part()),
  }
}

/// The engine operations of [`EnginePart::Admin`] (in the console's chunk, `admin`).
#[cfg(feature = "member")]
pub(crate) async fn admin_action(client: &mut WebClient, action: ChatAction) -> Result<(), CoreError> {
  match action {
    ChatAction::PublishPolicy {
      base,
      policy,
      owners,
      admins,
    } => {
      client
        .publish_policy_with_genesis(&base, policy, &owners, &admins)
        .await
    },
    ChatAction::PublishRoster {
      base_version,
      members,
    } => {
      let roles = teamcraft_core::workspace::roster_roles(&members);
      client.publish_roster_based_on(base_version, &roles).await
    },
    ChatAction::ForgetProviderAccount { user } => client.forget_provider_account(user).await,
    ChatAction::AdminJoinChannel { conversation } => {
      let me = client.user_id();
      client.admin_add_member(conversation, me).await
    },
    ChatAction::AdminRemoveFromAllChats { user } => client.admin_remove_from_all_chats(user).await,
    ChatAction::AdminDeleteUser { user, decisions } => client.admin_delete_user(user, &decisions).await,
    ChatAction::AdminRemoveGroupLeftover { conversation, user } => {
      client.admin_remove_group_leftover(conversation, user).await
    },
    ChatAction::OrgRecovery { step } => client.org_recovery_step(step).await,
    ChatAction::IdentityReset { step } => client.identity_reset_step(step).await,
    _ => Err(not_this_part()),
  }
}

/// A chat action given to the engine part it isn't of: a mistake here, refused before anything ran.
#[cfg(feature = "member")]
fn not_this_part() -> CoreError {
  CoreError::InvalidRequest("a chat action given to the wrong part of the app".to_owned())
}

fn describe(error: CoreError) -> String {
  error.to_string()
}

/// Error text of a failed user action: its kind first, so the UI words it (`ActionFailure`).
fn describe_failure(error: CoreError) -> String {
  error.to_failure().to_wire()
}

/// Waits for the existing device to answer, shows the short code, then waits for the keys.
async fn link_task(
  api: Api,
  store: Store,
  device_name: String,
  offer: LinkOffer,
  view: Rc<RefCell<LinkStatus>>,
) -> Result<LinkedSecrets, String> {
  let wait = LinkWait::join(&api, &offer).await.map_err(describe_failure)?;
  *view.borrow_mut() = LinkStatus::WaitingForScan {
    code: offer.to_code(),
    maybe_expires_at_ms: expiry_at_ms(wait.maybe_expires_in()),
  };
  notify_changed();
  let link = wait.new_device(&api).await.map_err(describe_failure)?;
  *view.borrow_mut() = LinkStatus::Confirm {
    code: offer.to_code(),
    short_code: link.short_code(),
  };
  notify_changed();
  link
    .receive_secrets(&store, &device_name)
    .await
    .map_err(describe_failure)
}

/// When a code that stays valid for `maybe_left` stops working, on this machine's clock.
fn expiry_at_ms(maybe_left: Option<std::time::Duration>) -> Option<i64> {
  maybe_left.map(|left| now_ms().saturating_add(i64::try_from(left.as_millis()).unwrap_or(i64::MAX)))
}

/// Issues the store's queued writes at once when the page is hidden, frozen or unloaded: a tab in
/// the background may be frozen or discarded without another chance to run (robustness.md,
/// Lifecycle). One listener per page, for the store opened last or the core's worker, which also
/// hears when the page is shown. In the worker only notes the store, for the page's word.
fn watch_page_lifecycle(target: Lifecycle) {
  LIFECYCLE.with(|current| *current.borrow_mut() = target);
  if core_worker::is_worker() || IS_WATCHING_LIFECYCLE.with(|is_watching| is_watching.replace(true)) {
    return;
  }
  let Some(document) = web_sys::window().and_then(|window| window.document()) else {
    return;
  };
  let listener = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
    let is_shown = event.type_() == "visibilitychange" && is_page_visible();
    // async-ok: thread-local weak references, not signals.
    LIFECYCLE.with(|current| match &*current.borrow() {
      Lifecycle::Store(store) => {
        if let Some(store) = store.upgrade().filter(|_| !is_shown) {
          store.write_now();
        }
      },
      Lifecycle::Worker(link) => {
        if let Some(link) = link.upgrade() {
          link.set_visible(is_page_visible());
          if !is_shown {
            link.write_now();
          }
        }
      },
    });
  });
  let mut is_listening = false;
  for kind in ["visibilitychange", "freeze", "pagehide"] {
    // `pagehide` fires on the window; the others on the document.
    let added = if kind == "pagehide" {
      web_sys::window()
        .map(|window| window.add_event_listener_with_callback(kind, listener.as_ref().unchecked_ref()))
    } else {
      Some(document.add_event_listener_with_callback(kind, listener.as_ref().unchecked_ref()))
    };
    is_listening |= matches!(added, Some(Ok(())));
  }
  if is_listening {
    // Lives as long as the page.
    listener.forget();
  }
}

/// Passes the service worker's "subscription changed" on to the core, and answers its reads of
/// streamed videos (once per page).
fn watch_worker() {
  if IS_WATCHING_WORKER.with(|is_watching| is_watching.replace(true)) {
    return;
  }
  let Some(container) = crate::service_worker::container() else {
    return;
  };
  let listener = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::MessageEvent)>::new(
    |event: web_sys::MessageEvent| {
      let kind = js_sys::Reflect::get(&event.data(), &"type".into())
        .ok()
        .and_then(|kind| kind.as_string());
      // Follower tabs get the message too; only the owner has a core to tell.
      if kind.as_deref() == Some(SUBSCRIPTION_CHANGED) {
        match worker_link() {
          Some(link) => wasm_bindgen_futures::spawn_local(async move {
            if let Err(error) = link.call("core_check_push", Value::Null).await {
              tracing::debug!(%error, "the core's worker did not check the push subscription");
            }
          }),
          None if current_follower().is_none() => drop(send(Request::CheckPush)),
          None => {},
        }
      }
      // The worker asks only the page whose player made the request.
      if kind.as_deref() == Some(MEDIA_READ) {
        answer_media_read(&event);
      }
    },
  );
  if container
    .add_event_listener_with_callback("message", listener.as_ref().unchecked_ref())
    .is_ok()
  {
    // Lives as long as the page.
    listener.forget();
  }
}

/// Whether the browser turns a request for persistent storage into a question to the user
/// (Firefox): there the app asks first, from a banner (`components::persistence_prompt`).
pub fn persistence_asks_the_user() -> bool {
  let Some(window) = web_sys::window() else {
    return false;
  };
  !js_sys::Reflect::has(
    &window.navigator(),
    &wasm_bindgen::JsValue::from_str("userAgentData"),
  )
  .unwrap_or(false)
}

/// Whether the browser already keeps this site's data under storage pressure.
pub async fn is_storage_persisted() -> bool {
  let Some(window) = web_sys::window() else {
    return false;
  };
  let Ok(promise) = window.navigator().storage().persisted() else {
    return false;
  };
  wasm_bindgen_futures::JsFuture::from(promise)
    .await
    .is_ok_and(|granted| granted.is_truthy())
}

/// Asks the browser to keep this site's data. Start it inside a click: Firefox shows its question
/// only for a request a person started. `None` where the browser has no such request.
pub fn request_storage_persistence() -> Option<js_sys::Promise> {
  web_sys::window()?.navigator().storage().persist().ok()
}

/// Asks the browser not to delete the store under storage pressure (e2ee.md §9.4), where the browser
/// decides by itself: Chromium grants it to installed or often used sites without asking. Firefox
/// asks the user instead, a question people can't answer and that unsettles them, so it isn't
/// asked there; without it the store can be evicted under storage pressure, and the enrollment
/// screen says so.
fn request_persistent_storage() {
  let Some(window) = web_sys::window() else { return };
  // Only Chromium has `navigator.userAgentData`: a feature check, not a user agent sniff.
  let is_silent = js_sys::Reflect::has(
    &window.navigator(),
    &wasm_bindgen::JsValue::from_str("userAgentData"),
  )
  .unwrap_or(false);
  if !is_silent {
    return;
  }
  let Ok(promise) = window.navigator().storage().persist() else {
    return;
  };
  wasm_bindgen_futures::spawn_local(async move {
    match wasm_bindgen_futures::JsFuture::from(promise).await {
      Ok(granted) => tracing::info!(is_persistent = granted.is_truthy(), "persistent storage"),
      Err(error) => tracing::debug!(?error, "persistent storage not available"),
    }
  });
}

/// The notification texts the service worker shows in `locale` (issue #644): it has no translations
/// of its own, and no page may be open when a push arrives.
fn notification_labels(locale: crate::i18n::Locale) -> NotificationLabels {
  let translate = |key: &str| Some(crate::i18n::translate(locale, key, None));
  let mut name = FluentArgs::new();
  name.set("name", NAME_PLACEHOLDER);
  let with_name = |key: &str| Some(crate::i18n::translate(locale, key, Some(&name)));
  let mut soon = FluentArgs::new();
  soon.set("name", NAME_PLACEHOLDER);
  soon.set("minutes", MINUTES_PLACEHOLDER);
  NotificationLabels {
    maybe_new_message: translate("notify-new-message"),
    maybe_new_message_from: with_name("notify-new-message-from"),
    maybe_source_sender: with_name("source-sender"),
    maybe_photo: translate("notify-photo"),
    maybe_video: translate("notify-video"),
    maybe_audio: translate("notify-audio"),
    maybe_call_title: translate("incoming-title"),
    maybe_call_from: with_name("notify-call-from"),
    maybe_call_unknown: translate("notify-call-unknown"),
    maybe_test_body: translate("notify-test-body"),
    maybe_mark_read: translate("notify-action-mark-read"),
    maybe_meeting_started: with_name("notify-meeting-started"),
    maybe_meeting_started_unnamed: translate("notify-meeting-started-unnamed"),
    maybe_meeting_soon: Some(crate::i18n::translate(
      locale,
      "notify-meeting-named-soon",
      Some(&soon),
    )),
    maybe_meeting_soon_unnamed: Some(crate::i18n::translate(
      locale,
      "notify-meeting-named-soon-unnamed",
      Some(&soon),
    )),
    maybe_join_meeting: translate("meetings-join"),
    maybe_meeting_co_host: with_name("notify-meeting-co-host"),
    maybe_meeting_co_host_unnamed: translate("notify-meeting-co-host-unnamed"),
    maybe_meeting_handover: with_name("notify-meeting-handover"),
    maybe_meeting_handover_unnamed: translate("notify-meeting-handover-unnamed"),
    maybe_mentioned_in_notes: with_name("notify-mentioned-in-notes"),
    maybe_mentioned_in_notes_unnamed: translate("notify-mentioned-in-notes-unnamed"),
  }
}

/// Deletes the account's store wherever it is: its SQL store on OPFS (in the `sql_store` split, which
/// only an account with a SQL pool loads), its SQL store in the page (its IndexedDB mirror; no
/// SQLite needed), the record log and the IndexedDB database (records and the key's wrapping).
/// Every store of it must be closed.
async fn delete_store(name: &str) -> Result<(), StoreError> {
  if has_sql_store_files(name).await? {
    match crate::areas::delete_sql_store(name.to_owned()).await {
      Ok(deleting) => deleting.await?,
      Err(error) => {
        return Err(StoreError::Database(format!(
          "the store's module didn't load: {error}"
        )));
      },
    }
  }
  delete_sql_store_in_page(name).await?;
  OpfsStore::delete(name).await
}

/// Asks the service worker to fetch the push code with SQLite now, once a member's store moved
/// there (the worker's pool or the page's mirror, store plans S6 and S7), so the first push finds it
/// ready instead of fetching it then. Nothing to do while the store is the sealed one, nor for a
/// meeting guest (no pushes).
fn prefetch_sql_push(name: String) {
  if !is_member_page() {
    return;
  }
  wasm_bindgen_futures::spawn_local(async move {
    let is_sql = match has_sql_store_files(&name).await {
      Ok(true) => Ok(true),
      Ok(false) => match crate::areas::has_page_sql_store(name.clone()).await {
        Ok(probe) => probe.await,
        Err(error) => Err(StoreError::Database(format!(
          "the signed-in app's module didn't load: {error}"
        ))),
      },
      Err(error) => Err(error),
    };
    match is_sql {
      Ok(true) => {},
      Ok(false) => return,
      Err(error) => {
        tracing::debug!(%error, "could not tell whether the local store moved to SQLite");
        return;
      },
    }
    let Some(worker) = active_service_worker().await else {
      return;
    };
    let message = js_sys::Object::new();
    if js_sys::Reflect::set(&message, &"type".into(), &"push_store_moved".into()).is_ok() {
      drop(worker.post_message(&message));
    }
  });
}

/// The active service worker of this page's registration, once it is ready.
async fn active_service_worker() -> Option<web_sys::ServiceWorker> {
  let container = crate::service_worker::container()?;
  let ready = container.ready().ok()?;
  let registration = wasm_bindgen_futures::JsFuture::from(ready).await.ok()?;
  let registration: web_sys::ServiceWorkerRegistration = registration.unchecked_into();
  registration.active()
}

/// Tells the service worker which database holds this account's keys, so it can open pushes, and
/// the notification texts in the user's language. It cannot ask the page later (no page may be
/// open), so it keeps both in its own cache.
fn announce_database(name: &str) {
  let name = name.to_owned();
  wasm_bindgen_futures::spawn_local(async move {
    let Some(worker) = active_service_worker().await else {
      return;
    };
    let message = js_sys::Object::new();
    let set = |key: &str, value: &str| js_sys::Reflect::set(&message, &key.into(), &value.into());
    let labels = match serde_json::to_string(&notification_labels(crate::settings::stored_locale())) {
      Ok(labels) => labels,
      Err(error) => {
        // The worker then shows English texts; nothing the user must act on.
        tracing::warn!(%error, "notification texts not serialized");
        String::new()
      },
    };
    if set("type", "push_database")
      .and_then(|_| set("name", &name))
      .and_then(|_| set("labels", &labels))
      .is_ok()
    {
      drop(worker.post_message(&message));
    }
  });
}
