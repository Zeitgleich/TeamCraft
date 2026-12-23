//! Mobile bindings over `teamcraft-core` (ARCHITECTURE.md §8, M8): a small, stable API for the
//! Android app now and the iOS app later, generated with UniFFI.
//!
//! The core's futures aren't `Send` (one engine per device, single-threaded like the browser), and
//! UniFFI's async calls need `Send` futures. So one engine thread owns the client and the sync loop;
//! a call that needs them posts a job to it and awaits the answer. What the app reads from the local
//! store, and the local half of its actions, run on a read thread beside it ([`reads`]), so they
//! don't wait for the network. The app supplies access tokens ([`TokenProvider`]) and is told when
//! to re-read ([`EventListener`]).

mod app_changes;
mod app_link;
mod attention;
mod beside_engine;
mod blocking;
mod bridge;
mod calendar;
mod calendar_connect;
mod call_captions;
mod calls;
mod canvas;
mod canvas_edit;
mod channel_anchor;
mod channel_order;
mod channel_roles;
mod coalesced;
mod color_theme;
mod command_failures;
mod composer_format;
mod crash_reports;
mod creating;
mod custom_emoji;
mod device_proofs;
mod directory;
mod engine;
mod error;
mod http_fetch;
mod join_requests;
mod logging;
mod markup;
mod media_viewer;
mod meeting_admission;
mod meeting_guests;
mod meeting_hosts;
mod meeting_lobby;
mod meetings;
mod motion;
mod notetaker;
#[cfg(any(target_os = "ios", test))]
mod os_log;
mod own_invitation;
mod perf_jobs;
mod picture_retries;
mod pictures;
mod polls;
mod push_lane;
mod reads;
mod recent_activity;
mod recovery_kit;
mod row_badge;
mod screen_audio;
mod server_entry;
mod server_pool;
mod settings_sync;
mod space_deletion;
mod stall_watch;
mod status_presets;
mod stickers;
mod store_kind;
mod store_threads;
mod strict_channel;
mod text_preview;
mod types;
mod video;
mod voice;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

pub use calls::{
  CallEndReason, CallListener, CallMoveInfo, CallPhase, CallSession, CallStateInfo, EncodedVideoListener,
  IncomingCallInfo, NotetakerCallInfo, RemoteVideoFrame, RemoteVideoTrack, RunningCallItem, VideoListener,
  VideoTrackInfo,
};
pub use channel_roles::{
  ChannelMemberItem, ChannelMemberRole, ChannelMembersInfo, ChannelRolesReviewItem, ReviewedRolesOutcome,
  RoleKeyMarkItem, RoleReviewRefusalItem, RoleReviewRowItem, channel_roles_review_has_changed,
  channel_roles_review_has_new,
};
pub use composer_format::{
  ComposerEdit, ComposerFormat, ComposerSpan, ComposerSpanKind, composer_active_formats,
  composer_apply_format, composer_backspace, composer_enter, composer_style_spans,
};
pub use crash_reports::{CrashReportsConfig, crash_reports_config};
pub use device_proofs::{
  DeviceProofError, DeviceProofKey, ProviderProver, TokenEndpointAnswer, TokenEndpointTransport,
  TokenProofFallback, token_bound_key,
};
pub use directory::{
  DirectoryChannelItem, DirectoryChannelsPage, DirectoryFilterChoices, DirectoryInvitationItem,
  DirectoryInvitationsPage, DirectoryPeopleKind, DirectoryPeoplePage, DirectoryPeopleRequest,
  DirectoryPersonItem, InvitationOutcome, InviteOutcome, InvitePeopleInput,
};
pub use error::TeamCraftError;
pub use http_fetch::{
  HttpFetchError, HttpFetchHeader, HttpFetchMethod, HttpFetchRedirects, HttpFetchRequest, HttpFetchResponse,
  http_fetch,
};
pub use join_requests::{
  JoinHistory, JoinRequestAlertChanges, JoinRequestItem, JoinRequestOutcome, JoinRequestStanding,
};
pub use markup::{
  MarkupBlock, MarkupLine, MarkupListKind, MarkupRun, MarkupRunKind, is_long_message, message_markup,
};
pub use media_viewer::{
  AlbumLayout, MediaScope, MediaViewer, MediaViewerItem, MediaViewerLimits, MediaViewerState,
  OriginalDownload, album_layout, fetches_original_automatically, media_viewer_limits,
};
pub use meeting_admission::LinkArrival;
pub use meeting_guests::{MeetingGuestLink, MeetingsWithLobbies};
pub use meeting_hosts::{MeetingHostAction, MeetingHosts, MeetingPart};
pub use meeting_lobby::{
  LobbyDecision, LobbyDecisionOutcome, LobbyLeftWaiting, LobbyPerson, LobbyPersonStatus, MeetingLobby,
};
pub use meetings::{
  MeetingCancelScope, MeetingEditForm, MeetingExternalInvitee, MeetingForm, MeetingFormProblem,
  MeetingRepeat, MeetingRepeatForm, MeetingRowActions, MeetingSave, MeetingSeriesEnd, SavedMeeting,
  meeting_form_problems, meeting_form_with_repeat, meeting_row_actions, new_meeting_form,
};
pub use notetaker::{MovedCallHint, NotetakerAddition};
pub use own_invitation::{OwnInvitationTexts, OwnMeetingInvitation};
pub use perf_jobs::{
  PerfJobKind, PerfJobSpan, PerfListener, perf_job_spans, set_perf_listener, set_slow_job_threshold_ms,
};
pub use server_entry::{
  CheckedServer, ServerAddress, ServerEntryError, SignInOption, SignInPageInfo, StoredServer,
  check_server_info, normalize_server_address, sign_in_page, sso_only_sign_in_page, stored_server,
};
pub use settings_sync::{
  AppAnimatedImages, AppFavoritesSort, AppListGrouping, AppListLayout, SettingsSyncOutcome, SyncedAppSettings,
};
pub use space_deletion::{
  ChannelRenamer, ChannelRenamerRole, SpaceDeletionChannel, SpaceDeletionHistoryNote, SpaceDeletionPreview,
};
pub use store_kind::{
  StoreMoveListener, StoreMoveState, set_free_storage_bytes, set_store_move_listener, set_store_moves_paused,
};
use teamcraft_client_api::remote::ChatAction;
use teamcraft_client_api::thumbnails::ThumbnailKey;
use teamcraft_core::api::proxy::SystemProxy;
use teamcraft_core::call_group_wait::{CallGroupWait, CallGroupWaitSettings};
use teamcraft_core::clock::{Clock as _, SystemClock};
use teamcraft_core::connection::{ConnectionStatus, NetworkChanges};
use teamcraft_core::device_activity::ActivityReports;
use teamcraft_media::openh264_library::{self, OpenH264Binary};
pub use text_preview::{
  CellFind, CellHit, ColumnInfo, DelimiterChoice, LineFind, LineMatch, PreviewEncoding, TableInfo,
  TextPreview, TextPreviewError, TextPreviewInfo, open_text_preview,
};
use tokio::sync::mpsc;
pub use types::{
  AccountState, AppActivity, AppConfig, BrandAccent, BrandLinks, ConnectionState, ConversationItem,
  ConversationKind, ConversationOutboxItem, ConversationRevision, EmojiSuggestion, FeedEdge, FeedWindowSpan,
  FirstSyncItem, FirstSyncStageItem, GroupMentionReachItem, KeyCatchUpItem, LeaveChoice, LinkPlatform,
  LinkRequestItem, LoginBrand, MentionSettings, MentionableGroupItem, MentionableGroupKindItem,
  NetworkInterception, NetworkProxy, NotificationAttachmentKind, NotificationContent,
  NotificationContentSettings, NotificationGap, NotificationSuppression, NotifiedConversation,
  NotifiedMessage, OrgRecoveryStart, PendingWorkItem, Presence, PushDiagnosticsInfo, PushNotification,
  PushNotificationKind, PushService, SegmentPrefetchMode, SegmentPrefetchResult, SpaceMenuItem, StoreProblem,
  TestPushOutcome, TestPushResult, ViewMovesItem,
};

/// A decline the network lost is sent again after 1, 2, 4 and 8 s: within the ring's 30 s (#2500).
const DECLINE_RETRIES: u32 = 4;
const DECLINE_FIRST_RETRY: Duration = Duration::from_secs(1);

/// The JNI method that sets up the audio context calls need on Android (cpal through ndk-context):
/// re-exported so the library keeps the symbol for the app to find.
#[cfg(target_os = "android")]
pub use teamcraft_desktop_native::Java_de_zeitgleich_teamcraft_calls_AudioContext_initialize;
pub use video::{CameraFrame, VideoFrameRgba};
pub use voice::{
  VoiceError, VoiceFollower, VoiceRecording, VoiceStop, VoiceTakeInfo, voice_clear_takes,
  voice_decode_to_wav, voice_file_name, voice_next_to_play, voice_waveform_heights,
};

use crate::engine::{DrainGoal, Engine, EngineThreads, Job, PushOpening, PushReader, posted_job};
use crate::http_fetch::run_request;
use crate::logging::{LifecycleStep, outcome};
use crate::motion::MotionLimitsItem;
use crate::polls::PollLimitsItem;
use crate::reads::{ReadQueue, Reads};
use crate::store_threads::{
  MAX_STORE_CLOSE_WAIT, MAX_STORE_REOPEN_WAIT, StoreClose, StoreClosing, StoreThreads,
};

uniffi::setup_scaffolding!();

/// The app's handle on the client core of one signed-in account.
#[derive(uniffi::Object)]
pub struct TeamCraft {
  /// The engine's queues: unset while the local store is unreadable from the start, replaced by
  /// [`Self::reset_store`] (issue #414), closed by [`Self::suspend`] (#2179).
  threads: RwLock<EngineSlot>,
  /// The threads that hold the local store, waited for when the handle goes (#1980) or the store
  /// is suspended (#2179).
  store_threads: StoreThreads,
  /// What opens the engine again after [`Self::suspend`]; the key zeroizes on drop.
  reopening: Mutex<engine::EngineStart>,
  /// While the local store is unreadable: why, and what opens the engine after a reset. The engine
  /// thread sets it when only the client finds that out, once the app can read.
  recovery: Arc<Mutex<Option<StoreRecovery>>>,
  /// Network changes the app reports; the sync loop (and later calls) listen.
  network: NetworkChanges,
  connection: ConnectionStatus,
  /// The ID token the app handed over last.
  id_tokens: engine::IdTokens,
  /// What the app last reported about its use; input repeats at most every 30 s (issue #472).
  activity: Mutex<ActivityReports>,
  /// The calls running in the user's conversations, read without the engine (issue #1352).
  running_calls: calls::RunningCalls,
  /// Queued commands that failed, until the app takes them (#2242).
  command_failures: command_failures::CommandFailures,
  /// What the app measured of its link before a call, per network (#1969).
  link: Arc<calls::LinkMeasures>,
  /// Whether the app is in the foreground: only then does it measure its link.
  is_foreground: std::sync::atomic::AtomicBool,
  /// "Connect directly in calls" (#127): read when a call starts, followed while it runs.
  direct_connections: tokio::sync::watch::Sender<bool>,
  /// Meeting list reads beside the engine that overlapping callers share (#2401).
  meeting_lists: beside_engine::MeetingLists,
}

/// Supplies the current OIDC access token. The app owns login and refresh (AppAuth on Android).
#[uniffi::export(with_foreign)]
pub trait TokenProvider: Send + Sync {
  fn access_token(&self) -> AccessToken;
}

/// What the app's [`TokenProvider`] answers: a token, none for now, or none for good (issue #1671).
/// Only the last one signs the user out; a refresh that failed is retried like the network.
#[derive(uniffi::Enum)]
pub enum AccessToken {
  /// A current access token.
  Token { value: String },
  /// None right now while the session lives: a due refresh failed or timed out (offline, Doze, the
  /// identity provider down or slow). Requests count as a network problem and are retried later.
  Unavailable,
  /// The session has ended: signed out, a local session expired, or the identity provider refused
  /// the refresh token.
  SignedOut,
}

/// Told how a join gets on before it connects (#1994). Called from the engine's runtime;
/// implementations hand over to their UI thread.
#[uniffi::export(with_foreign)]
pub trait JoinProgress: Send + Sync {
  /// `true` while the join waits for this device's way into the call's encryption group (just
  /// added to a meeting chat, the welcome still on its way): the call screen says it gets the call
  /// ready instead of "Connecting". `false` once the wait is over, however it ended.
  fn on_awaiting_encryption(&self, is_awaiting: bool);
}

/// The app hears `true` when a join starts waiting for the encryption group, and `false` when this
/// is dropped: prepared, failed, or the join cancelled.
struct AwaitingEncryption {
  maybe_progress: Option<Arc<dyn JoinProgress>>,
}

impl AwaitingEncryption {
  fn begin(maybe_progress: Option<Arc<dyn JoinProgress>>) -> Self {
    if let Some(progress) = &maybe_progress {
      progress.on_awaiting_encryption(true);
    }
    Self { maybe_progress }
  }
}

impl Drop for AwaitingEncryption {
  fn drop(&mut self) {
    if let Some(progress) = &self.maybe_progress {
      progress.on_awaiting_encryption(false);
    }
  }
}

/// Told when the local store changed, so the UI re-reads what it shows. Called on a thread of the
/// core's that does nothing else, never while the core holds the store (issue #2225); a burst of
/// changes may be one call. Implementations hand over to their UI thread.
#[uniffi::export(with_foreign)]
pub trait EventListener: Send + Sync {
  fn on_change(&self);
}

/// Where the handle's engine is.
enum EngineSlot {
  /// Running on the local store.
  Open(EngineThreads),
  /// The local store can't be read (issue #414): [`TeamCraft::reset_store`] opens a new one.
  Unreadable,
  /// Closed while the app is suspended (#2179): calls are refused until [`TeamCraft::resume`] opens
  /// it again, once the threads before have let go of the store.
  Suspended(StoreClosing),
}

/// How [`TeamCraft::suspend`] left the local store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum StoreSuspension {
  /// Every connection is closed: the app holds no lock on the database.
  Closed,
  /// A job still ran on the store when the wait ran out; it closes once that job ends.
  StillClosing,
  /// No store was open (unreadable, or never opened).
  NothingOpen,
}

/// What the handle keeps while the local store is unreadable (issue #414).
struct StoreRecovery {
  problem: StoreProblem,
  start: engine::EngineStart,
}

#[uniffi::export]
impl TeamCraft {
  /// Opens the encrypted store of `config.account` and the client if this device is enrolled. A
  /// store this version can't read is no error here: [`Self::account_state`] says so, and
  /// [`Self::reset_store`] sets it aside. Async because opening waits on the disk (WAL recovery,
  /// upkeep, the catalog): it runs on a thread of its own, never the app's UI thread (#2184).
  ///
  /// A named constructor (`TeamCraft.open(…)`): Kotlin has no async primary constructor.
  #[uniffi::constructor]
  pub async fn open(
    config: AppConfig,
    tokens: Arc<dyn TokenProvider>,
    listener: Arc<dyn EventListener>,
  ) -> Result<Arc<Self>, TeamCraftError> {
    blocking::off_thread("store-open", move || {
      Self::open_blocking(config, tokens, listener)
    })
    .await
  }

  /// [`Self::open`] for an app with a device key for DPoP proofs (e2ee.md §3.1.2): a token bound to that
  /// key goes with a proof, on every request and in the first frames.
  #[uniffi::constructor]
  pub async fn with_device_key(
    config: AppConfig,
    tokens: Arc<dyn TokenProvider>,
    device_key: Arc<dyn DeviceProofKey>,
    listener: Arc<dyn EventListener>,
  ) -> Result<Arc<Self>, TeamCraftError> {
    blocking::off_thread("store-open", move || {
      logging::install();
      outcome(
        LifecycleStep::Open,
        Self::open_store(config, tokens, Some(device_key), listener),
      )
    })
    .await
  }

  /// The session's newest ID token, for the role evidence of workspace owners and admins (e2ee.md
  /// §3.1.3). Call it after sign-in and whenever a refresh brought a new one; `None` when there is
  /// none. Cheap and never waits. An app that never calls it signs no roles from this device.
  pub fn note_id_token(&self, id_token: Option<String>) {
    self.id_tokens.note(id_token);
  }

  /// Whether the core asked for a newer ID token since the last call: an attribute it should name
  /// was just written at the identity provider. The app then refreshes its tokens when it next can
  /// and hands the new one to [`Self::note_id_token`].
  pub fn take_id_token_request(&self) -> bool {
    self.id_tokens.take_request()
  }

  /// The queued actions (delete a channel or a space, …) the server or the network refused since
  /// the last call, oldest first, each with the server's error code: the app shows them (issue
  /// #2242, #322). Call it whenever [`EventListener::on_change`] fires. A cheap getter over memory.
  pub fn take_command_failures(&self) -> Vec<command_failures::CommandFailure> {
    self.command_failures.take()
  }

  /// The network changed (Android `NetworkCallback`, iOS `NWPathMonitor`) or the app came back
  /// from the background: the gateway checks its connection at once instead of after the backoff.
  /// Cheap; call it on every change.
  pub fn network_changed(&self) {
    self.network.notify();
    // What was measured of the link belongs to the network before (#1969).
    self.link.reset();
  }

  /// Measures the link to the SFU before a call (#1969): when the pre-join dialog opens, a
  /// meeting's join is tapped, or the conversation of a running call opens. `meeting_id`: the
  /// meeting about to be joined, if any. Once per network: it does nothing while a measurement
  /// runs or a fresh one exists for this network, nor in the background. The join never waits
  /// for it, and nothing of it shows: a failure leaves the join to measure, as before.
  #[uniffi::method(default(meeting_id = None))]
  pub async fn measure_link(&self, meeting_id: Option<String>) {
    let generation = self.network.generation();
    if !self.is_foreground.load(std::sync::atomic::Ordering::Relaxed) || !self.link.is_due(generation) {
      return;
    }
    let maybe_meeting = meeting_id.and_then(|id| id.parse().ok());
    let ticket = self
      .call(move |engine| Box::pin(async move { engine.call_probe_ticket(maybe_meeting).await }))
      .await;
    let ticket = match ticket {
      Ok(ticket) => ticket,
      Err(error) => {
        tracing::debug!(%error, "no ticket to measure the link before the call");
        return;
      },
    };
    // The network may have changed while the ticket came.
    if generation != self.network.generation() || !self.link.is_due(generation) {
      return;
    }
    let target = teamcraft_media::link_probe::LinkProbeTarget {
      certificate_hashes: teamcraft_media::call_resilience::certificate_hashes_from_hex(
        &ticket.sfu_certificate_sha256,
      ),
      sfu_url: ticket.sfu_url,
      ticket: ticket.ticket,
    };
    self.link.start(target, generation, self.network.clone());
  }

  /// Where the gateway connection stands, for the banner. Changes are announced through
  /// [`EventListener::on_change`].
  pub fn connection_state(&self) -> ConnectionState {
    self.connection.get().into()
  }

  /// Where what `conversation_id`'s screen reads stands (issue #2533): its messages, their
  /// reactions, files and receipts, pins, unseen reactions, older history, names. After a change
  /// ([`EventListener::on_change`]) a screen of the conversation reads again only when this differs
  /// from what it read at: a busy channel elsewhere no longer makes it read everything again. A
  /// cheap getter over memory; it never waits. An error (the engine stopped or is opening): read.
  pub fn conversation_revision(
    &self,
    conversation_id: String,
  ) -> Result<ConversationRevision, TeamCraftError> {
    let conversation = engine::parse_id(&conversation_id)?;
    Ok(self.view_revisions()?.of(conversation).into())
  }

  /// What moved since `since` (0, or the `at` of the last answer): the conversations whose numbers
  /// moved, and whether the shared one did. An app asks it once per change and tells its screens
  /// itself (issue #2533); a first call (0) says everything moved. Numbers are unique for the
  /// process, so an answer from an engine opened again moves everything too. Never waits; an error
  /// (the engine stopped or is opening): read as if everything moved.
  pub fn view_moves_since(&self, since: u64) -> Result<ViewMovesItem, TeamCraftError> {
    Ok(self.view_revisions()?.moved_since(since).into())
  }

  /// [`ConversationRevision::shared`] alone: what every screen may read (people, spaces, the
  /// workspace, custom emoji), for a screen that shows no one conversation. Never waits.
  pub fn shared_revision(&self) -> Result<u64, TeamCraftError> {
    Ok(self.view_revisions()?.shared())
  }

  /// Why the local store can't be read, while it can't (issue #414): the app leaves for the
  /// recovery screen. A getter over memory, cheap on every change.
  pub fn store_problem(&self) -> Option<StoreProblem> {
    self.unreadable_problem()
  }

  /// What the user does with the app, for presence (issue #472): `Foreground` when the app comes
  /// to the foreground, `Background` when it leaves it, `Interaction` on every touch or key press.
  /// The server derives the user's presence from it and ends an away timeout at once when the app
  /// comes back. Cheap and never waits: input reports at most every 30 s.
  pub fn report_activity(&self, activity: AppActivity) {
    // The link is measured only in the foreground (#1969): battery.
    match activity {
      AppActivity::Foreground => {
        perf_jobs::app_foregrounded();
        self
          .is_foreground
          .store(true, std::sync::atomic::Ordering::Relaxed);
      },
      AppActivity::Background => {
        perf_jobs::app_backgrounded();
        self
          .is_foreground
          .store(false, std::sync::atomic::Ordering::Relaxed);
        self.link.cancel();
        // The foreground paces the search index's steps (issue #2608); what waits is indexed now,
        // in the background time the app has left.
        self.index_search_now();
      },
      AppActivity::Interaction => {},
    }
    // Plain data: a panic elsewhere while it was locked leaves nothing half-changed.
    let maybe_due = self
      .activity
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .next(activity.into(), Instant::now());
    let Some(device_activity) = maybe_due else {
      return;
    };
    // No engine while the store is unreadable, and a closing handle refuses: nothing to report to.
    if let Ok(jobs) = self.engine_jobs() {
      let _ = jobs.send(posted_job("report_activity", move |engine| {
        Box::pin(async move { engine.report_activity(device_activity) })
      }));
    }
  }

  pub async fn account_state(&self) -> Result<AccountState, TeamCraftError> {
    if let Some(problem) = self.unreadable_problem() {
      return Ok(AccountState::StoreUnreadable { problem });
    }
    match self.read(|reads| Ok(reads.ready_account())).await {
      Ok(Some(ready)) => return Ok(ready),
      Ok(None) => {},
      // The client found the store unreadable while this was on its way.
      Err(TeamCraftError::EngineStopped) => {
        if let Some(problem) = self.unreadable_problem() {
          return Ok(AccountState::StoreUnreadable { problem });
        }
        return Err(TeamCraftError::EngineStopped);
      },
      Err(error) => return Err(error),
    }
    self.call(|engine| Box::pin(engine.account_state())).await
  }

  /// "Set up this device again" while the local data can't be read
  /// ([`AccountState::StoreUnreadable`], issue #414): sets the database and its log aside beside
  /// themselves (renamed, never deleted) and opens a new, empty store; the account state is then
  /// `NeedsEnrollment`. Refused while the store is readable. Async: it waits while the new store
  /// opens, like the constructor, on a thread of its own (#2184).
  pub async fn reset_store(self: Arc<Self>) -> Result<(), TeamCraftError> {
    blocking::off_thread("store-reset", move || self.reset_store_now()).await
  }

  /// First run on this device: creates the identity, or recovers it with the passphrase if the
  /// account already has one.
  pub async fn enroll(
    &self,
    device_name: String,
    passphrase: String,
  ) -> Result<AccountState, TeamCraftError> {
    outcome(
      LifecycleStep::Enroll,
      self
        .call(move |engine| Box::pin(engine.enroll(device_name, passphrase)))
        .await,
    )
  }

  /// First device of an account: creates the identity with the recovery kit the user saved and
  /// checked (e2ee.md §6.5.4); its key wraps the backup key. No passphrase to invent.
  pub async fn enroll_with_recovery_kit(
    &self,
    device_name: String,
    kit: Arc<recovery_kit::RecoveryKitDraft>,
  ) -> Result<AccountState, TeamCraftError> {
    let recovery_key = kit.key();
    outcome(
      LifecycleStep::Enroll,
      self
        .call(move |engine| Box::pin(engine.enroll_with_recovery_key(device_name, recovery_key)))
        .await,
    )
  }

  /// New device: the text for the QR code another device of the user scans (e2ee.md §5). The
  /// `device_name` and `platform` are what [`Self::announce_device_link`] tells the other
  /// devices.
  pub async fn start_device_link(
    &self,
    device_name: String,
    platform: LinkPlatform,
  ) -> Result<String, TeamCraftError> {
    outcome(
      LifecycleStep::StartLink,
      self
        .call(move |engine| Box::pin(engine.start_device_link(device_name, platform)))
        .await,
    )
  }

  /// New device: asks the user's other devices to approve this one with a prompt. This hands the
  /// code's key to the server, which scanning does not: call it only when the user chose "confirm
  /// from another device".
  pub async fn announce_device_link(&self) -> Result<(), TeamCraftError> {
    self.call(|engine| Box::pin(engine.announce_device_link())).await
  }

  /// New device: the web client's link page with this device's code in the fragment, for the
  /// browser on this device (issue #2783). Open it in the browser only, never through another app:
  /// the fragment holds the code's key. Call it after [`Self::start_device_link`], while
  /// [`Self::wait_for_link_peer`] waits; the browser asks before it joins.
  pub async fn device_link_page_url(&self, origin: String) -> Result<String, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.device_link_page_url(&origin) }))
      .await
  }

  /// New device: waits until the other device joined; returns the short code both show. The other
  /// calls go on meanwhile, [`Self::announce_device_link`] above all (issue #999).
  pub async fn wait_for_link_peer(&self) -> Result<String, TeamCraftError> {
    let peer = self
      .call(|engine| Box::pin(async move { engine.wait_for_link_peer() }))
      .await?;
    // A new link or a sign-out ended the wait.
    peer.await.map_err(|_| TeamCraftError::NoLinkInProgress)?
  }

  /// New phone: scanned the code a signed-in computer shows for it (*Link a phone*, issue #998).
  /// Joins that device instead of waiting for one; returns the short code to show, which the user
  /// types on the computer. A wait of [`Self::wait_for_link_peer`] still running ends (it fails with
  /// `NoLinkInProgress`). A code of another new device is `LinkCodeForSignedInDevice`, before
  /// anything joins. Then [`Self::finish_device_link`] as for any link.
  pub async fn join_scanned_device_link(&self, code: String) -> Result<String, TeamCraftError> {
    let joined = async {
      let peer = self
        .call(move |engine| Box::pin(async move { engine.join_scanned_device_link(&code) }))
        .await?;
      peer.await.map_err(|_| TeamCraftError::NoLinkInProgress)?
    };
    outcome(LifecycleStep::JoinScannedLink, joined.await)
  }

  /// New device: receives the keys after the user confirmed the code, and enrolls.
  pub async fn finish_device_link(&self, device_name: String) -> Result<AccountState, TeamCraftError> {
    outcome(
      LifecycleStep::FinishLink,
      self
        .call(move |engine| Box::pin(engine.finish_device_link(device_name)))
        .await,
    )
  }

  /// Existing device: scanned (or typed) `code`; joins the new device. The short code appears only
  /// on the new device: the user types it into [`Self::confirm_device_link`].
  pub async fn approve_device_link(&self, code: String) -> Result<(), TeamCraftError> {
    outcome(
      LifecycleStep::ApproveLink,
      self
        .call(move |engine| Box::pin(engine.approve_device_link(code)))
        .await,
    )
  }

  /// Existing device: the user typed the short code the new device shows; sends the keys if it is
  /// right. A wrong code is `LinkCodeRejected` (try again); after the last try it is
  /// `LinkAttemptEnded`. Returns once the new device confirmed the keys (up to a minute if it went
  /// away); syncing and the other calls go on meanwhile (issue #415).
  pub async fn confirm_device_link(&self, typed_code: String) -> Result<(), TeamCraftError> {
    let confirmed = async {
      let receipt = self
        .call(move |engine| Box::pin(engine.confirm_device_link(typed_code)))
        .await?;
      receipt.await.map_err(|_| TeamCraftError::EngineStopped)?
    };
    outcome(LifecycleStep::ConfirmLink, confirmed.await)
  }

  /// New devices of this account that ask to be linked (e2ee.md §5). Read it when the app is told
  /// about a change; the list is empty while nothing waits.
  pub async fn link_requests(&self) -> Result<Vec<LinkRequestItem>, TeamCraftError> {
    // The read lane: the list is shared with the client, so a burst of changes never queues
    // these behind gateway events on the engine (issue #1900).
    self.read(|reads| Ok(reads.link_requests())).await
  }

  /// Existing device: takes up a request from the prompt and joins its relay. The other devices
  /// drop their prompt. The user then types the code the new device shows into
  /// [`Self::confirm_device_link`].
  pub async fn review_link_request(&self, id: String) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| Box::pin(engine.review_link_request(id)))
      .await
  }

  /// Existing device: denies a request; the new device is told.
  pub async fn reject_link_request(&self, id: String) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| Box::pin(engine.reject_link_request(id)))
      .await
  }

  /// Existing device: the user left the comparison without confirming; nothing is sent and
  /// syncing resumes. A confirmation still waiting for the new device ends as cancelled.
  pub async fn cancel_device_link_approval(&self) -> Result<(), TeamCraftError> {
    self
      .call(|engine| Box::pin(engine.cancel_device_link_approval()))
      .await
  }

  /// Sign-out before this device is set up (issue #415): drops the keys an unfinished setup kept
  /// and asks the server to revoke the device it registered, waiting a few seconds at most. Call it
  /// before the session ends; it changes nothing on a device that is set up.
  pub async fn forget_unfinished_setup(&self) -> Result<(), TeamCraftError> {
    self
      .call(|engine| Box::pin(engine.forget_unfinished_setup()))
      .await
  }

  /// Where the app copies a picked file before sending it; the core deletes the copy once the
  /// upload finished (or failed for good).
  pub async fn upload_staging_dir(&self) -> Result<String, TeamCraftError> {
    self
      .call(|engine| Box::pin(async move { engine.upload_staging_dir() }))
      .await
  }

  /// Conversations purged or no longer listed whose files the app keeps (media drafts) are to go
  /// (#1161; e2ee.md §9.6). Each is handed out once: the app deletes its files, then reports it
  /// with [`Self::conversation_files_dropped`] or [`Self::conversation_files_kept`]. Cheap when none
  /// waits; read after change notifications.
  pub async fn dropped_conversations(&self) -> Result<Vec<String>, TeamCraftError> {
    self
      .read(|reads| {
        Ok(
          reads
            .store
            .take_media_purges()
            .into_iter()
            .map(|conversation| conversation.to_string())
            .collect(),
        )
      })
      .await
  }

  /// The app deleted its files of `conversation_id`, handed out by [`Self::dropped_conversations`].
  pub async fn conversation_files_dropped(&self, conversation_id: String) -> Result<(), TeamCraftError> {
    let conversation = engine::parse_id(&conversation_id)?;
    self
      .read(move |reads| {
        reads
          .store
          .media_purged(conversation)
          .map_err(|error| TeamCraftError::Storage(error.to_string()))
      })
      .await
  }

  /// The app couldn't delete its files of `conversation_id` now: handed out again later.
  pub async fn conversation_files_kept(&self, conversation_id: String) -> Result<(), TeamCraftError> {
    let conversation = engine::parse_id(&conversation_id)?;
    self
      .read(move |reads| {
        reads.store.media_purge_failed(conversation);
        Ok(())
      })
      .await
  }

  /// Deletes this account's plaintext files on the device (decrypted downloads, staged uploads);
  /// for sign-out. The sealed store stays.
  pub async fn delete_plaintext_files(&self) -> Result<(), TeamCraftError> {
    // An unreadable store has no engine, but its account's plaintext files are still there.
    let maybe_unreadable_dirs = self
      .recovery
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .map(|recovery| recovery.start.plaintext_dirs());
    if let Some(directories) = maybe_unreadable_dirs {
      return engine::delete_plaintext_dirs(directories.iter().map(PathBuf::as_path));
    }
    self
      .call(|engine| Box::pin(async move { engine.delete_plaintext_files() }))
      .await
  }

  /// Starts syncing (gateway, outbox, membership changes). Call when the app is in the foreground.
  pub async fn start(&self) -> Result<(), TeamCraftError> {
    outcome(
      LifecycleStep::StartSync,
      self.call(|engine| Box::pin(engine.start_syncing())).await,
    )
  }

  /// What still waits for the server: messages in the outbox, files going up and queued actions
  /// (issue #158). The app reads it when it leaves the foreground: while anything is pending it
  /// keeps background time ([`Self::flush_pending_work`]) or schedules work for when the network
  /// is back.
  pub async fn pending_work(&self) -> Result<PendingWorkItem, TeamCraftError> {
    self
      .read(|reads| reads.pending_work())
      .await
      .map(PendingWorkItem::from)
  }

  /// One conversation's own messages in the outbox (#1972): a reply from a notification or the car
  /// shows "sending" until none is left there, and "failed" once one more was refused for good.
  pub async fn conversation_outbox(
    &self,
    conversation_id: String,
  ) -> Result<ConversationOutboxItem, TeamCraftError> {
    self
      .read(move |reads| reads.conversation_outbox(&conversation_id))
      .await
      .map(ConversationOutboxItem::from)
  }

  /// Syncs until nothing waits for the server or `max_wait_ms` has passed, and answers with what is
  /// still pending (issue #158): for the background time the OS grants after the app left the
  /// foreground (an iOS background task, Android expedited work). The sync loop keeps running at the
  /// end while the app syncs; otherwise it stops then, also when the caller was cancelled. Other
  /// calls are answered meanwhile.
  pub async fn flush_pending_work(&self, max_wait_ms: u64) -> Result<PendingWorkItem, TeamCraftError> {
    self.drain(max_wait_ms, DrainGoal::PendingWork).await
  }

  /// Syncs until the connection is up and caught up or `max_wait_ms` has passed, and answers with
  /// what is still pending: for a `sync` wake-up ([`PushNotificationKind::Sync`]), so the messages the
  /// device got no visible push for are there when the app opens (notifications.md, "Sync
  /// wake-ups"). Like [`Self::flush_pending_work`] the loop stops at the end unless the app syncs.
  pub async fn catch_up_in_background(&self, max_wait_ms: u64) -> Result<PendingWorkItem, TeamCraftError> {
    self.drain(max_wait_ms, DrainGoal::CaughtUp).await
  }

  /// Stops syncing; the store stays open. A [`Self::flush_pending_work`] under way keeps the sync
  /// loop until it ends.
  pub async fn stop(&self) -> Result<(), TeamCraftError> {
    outcome(
      LifecycleStep::StopSync,
      self.call(|engine| Box::pin(engine.stop_syncing())).await,
    )
  }

  /// Closes the local store, every connection to it, before the app is suspended (#2179): iOS kills
  /// a suspended app that holds a lock on a file in the shared App Group container (0xdead10cc),
  /// and in WAL mode SQLite keeps one on the database's `-shm` file for as long as a connection is
  /// open. Stops syncing; jobs already queued finish first. Until [`Self::resume`], calls are
  /// refused ([`TeamCraftError::EngineStopped`]) rather than opening the store behind the app's back
  /// (a screen reading in the background). What the store holds (outbox, drafts, the MLS state) is
  /// on disk and stays. Waits a moment for the threads to let go (at most `MAX_STORE_CLOSE_WAIT`):
  /// call it off the UI thread. Stays sync (#2184): iOS's background-time expiry handler must
  /// return with the store closed and can't await, so it is the one caller that waits for it.
  pub fn suspend(&self) -> StoreSuspension {
    let closing = {
      let mut slot = self.threads.write().unwrap_or_else(PoisonError::into_inner);
      match std::mem::replace(&mut *slot, EngineSlot::Unreadable) {
        EngineSlot::Open(threads) => {
          let closing = self.store_threads.close();
          *slot = EngineSlot::Suspended(closing.clone());
          // The handle's queues go; the threads end once the jobs queued before are done.
          drop(threads);
          closing
        },
        EngineSlot::Suspended(closing) => {
          *slot = EngineSlot::Suspended(closing.clone());
          closing
        },
        EngineSlot::Unreadable => return StoreSuspension::NothingOpen,
      }
    };
    let suspension = match closing.wait(MAX_STORE_CLOSE_WAIT) {
      StoreClose::Closed => StoreSuspension::Closed,
      StoreClose::TimedOut | StoreClose::OnStoreThread => StoreSuspension::StillClosing,
    };
    tracing::info!(target: logging::LIFECYCLE, step = ?LifecycleStep::Suspend, ?suspension, "done");
    suspension
  }

  /// Opens the local store again after [`Self::suspend`]: the app returned to the foreground or was
  /// woken in the background. Nothing to do while it is open. Async: it waits for the threads
  /// before to let go of the store and while it opens, on a thread of its own (#2184).
  pub async fn resume(self: Arc<Self>) -> Result<(), TeamCraftError> {
    blocking::off_thread("store-resume", move || self.reopen().map(drop)).await
  }

  /// Channels of every space and the user's DMs, as the sidebar lists them.
  pub async fn conversations(&self) -> Result<Vec<ConversationItem>, TeamCraftError> {
    self.read_queue()?.conversations().await
  }

  /// The entries of the conversations named in `ids`, in that order, as [`Self::conversations`]
  /// shows them: for a screen that needs one conversation's rights, or the widget's few rows,
  /// without a pass over every conversation (docs/unread-model.md §4.8). Unknown IDs are left out.
  pub async fn conversation_items(&self, ids: Vec<String>) -> Result<Vec<ConversationItem>, TeamCraftError> {
    self.read(move |reads| reads.conversation_items(&ids)).await
  }

  /// Where a share from another app can go: the conversations the user may post in, their notes
  /// first, then by last activity (issue #829).
  pub async fn share_targets(&self) -> Result<Vec<ConversationItem>, TeamCraftError> {
    // In slices: the reads queued meanwhile (the chat list, the badges) run in between.
    self
      .read_queue()?
      .read_sliced(|reads| reads.share_targets())
      .await
  }

  /// How far the first sync of a newly set up device is; `None` when none runs. Read again after
  /// each change notification.
  pub async fn first_sync(&self) -> Result<Option<FirstSyncItem>, TeamCraftError> {
    self.read(|reads| reads.first_sync()).await
  }

  /// How far conversations with messages waiting for keys have caught up (a newly linked device,
  /// issue #888); `None` while nothing waits. Read again after each change notification.
  pub async fn key_catch_up(&self) -> Result<Option<KeyCatchUpItem>, TeamCraftError> {
    self.read(|reads| reads.key_catch_up()).await
  }

  /// The line under each conversation of a chat list, in one read for the whole list: the newest
  /// message people wrote, skipping system lines (joins, renames) where a written one is close by.
  /// Conversations without messages are left out. As JSON (`ChatPreviews`): the core's messages
  /// with the authors this device knows, as a feed reads them (#1876). Unlike [`Self::message_tail`]
  /// it doesn't move the catch-up focus: listing a conversation isn't opening it.
  pub async fn chat_previews(&self, conversation_ids: Vec<String>) -> Result<String, TeamCraftError> {
    let ids = conversation_ids.into_iter().collect();
    self
      .read_queue()?
      .read_sliced(move |reads: &mut Reads| reads.chat_previews(ids, Vec::new()))
      .await
  }

  /// The calls running in the user's conversations, with who is in them, as the gateway reported
  /// them: the chat list marks those conversations and the conversation offers to join. Read
  /// again after each change notification; never waits for the engine.
  pub fn running_calls(&self) -> Vec<RunningCallItem> {
    self.running_calls.list()
  }

  /// Queues a message (sent right away if online, retried otherwise).
  pub async fn send_message(
    &self,
    conversation_id: String,
    maybe_thread_id: Option<String>,
    body: String,
  ) -> Result<(), TeamCraftError> {
    self
      .act_locally(move |reads| reads.send_message(conversation_id, maybe_thread_id, body))
      .await
  }

  /// The workspace's custom emoji (issue #207) whose names match `query` (what was typed after `:`;
  /// empty lists them by name), at most `limit`, from what the core holds: never waits for the server.
  pub async fn custom_emoji(
    &self,
    query: String,
    limit: u32,
  ) -> Result<Vec<custom_emoji::CustomEmojiItem>, TeamCraftError> {
    self
      .read(move |reads| reads.custom_emoji(&query, usize::try_from(limit).unwrap_or(usize::MAX)))
      .await
  }

  /// The app needs the set (the picker, the `:` suggestions, a picture it lacks): the core reads it
  /// from the server unless it did lately and nothing changed, then reports a change. Returns once
  /// that read is done, so call it without waiting; failures are the core's to retry.
  pub async fn want_custom_emoji(&self) -> Result<(), TeamCraftError> {
    self.act_locally(|reads| reads.want_custom_emoji()).await
  }

  /// A custom emoji's picture (PNG or WebP bytes) when this device holds it, checked against its
  /// hash (`sha256`, as the message JSON and [`Self::custom_emoji`] give it); `None` before the core
  /// downloaded it. Also for emoji deleted since, which earlier messages still show.
  pub async fn custom_emoji_picture(&self, sha256: String) -> Result<Option<Vec<u8>>, TeamCraftError> {
    self.read(move |reads| reads.custom_emoji_picture(&sha256)).await
  }

  /// The workspace's sticker packs (issue #2132) whose signatures the core verified, from what it
  /// holds: never waits for the server.
  pub async fn sticker_packs(&self) -> Result<Vec<stickers::StickerPackItem>, TeamCraftError> {
    self.read(|reads| reads.sticker_packs()).await
  }

  /// The app needs the packs (the sticker sheet, a picture it lacks): the core reads them from the
  /// server unless it did lately and nothing changed, then reports a change. Call it without
  /// waiting; failures are the core's to retry.
  pub async fn want_sticker_packs(&self) -> Result<(), TeamCraftError> {
    self.act_locally(|reads| reads.want_sticker_packs()).await
  }

  /// A sticker's picture (PNG or WebP bytes) when this device holds it, checked against its hash
  /// (`sha256`, as the message JSON and [`Self::sticker_packs`] give it); `None` before the core
  /// downloaded it. Also for stickers removed since, which earlier messages still show.
  pub async fn sticker_picture(&self, sha256: String) -> Result<Option<Vec<u8>>, TeamCraftError> {
    self.read(move |reads| reads.sticker_picture(&sha256)).await
  }

  /// A thumbnail's bytes (JPEG, PNG or WebP) by the key an answer named it with (`thumbnail.key`
  /// of files and draft files, a quote's `attachment.thumbnail.key`, a link preview's
  /// `maybe_image.key`; #2674). `None` when the core no longer holds it: the next answer that names
  /// it holds it again. A getter over memory: it doesn't wait on the store or the engine.
  pub fn thumbnail(&self, key: String) -> Option<Vec<u8>> {
    teamcraft_core::thumbnail_shelf::find(&[ThumbnailKey::from(key)])
      .pop()
      .and_then(|thumbnail| thumbnail.maybe_bytes)
  }

  /// Sends the sticker `name` of `pack` (issue #2132): an encrypted message whose text `fallback`
  /// (the app's translation of "[Sticker: alt text]") older apps and push previews show. Refused
  /// for a sticker the verified packs don't hold.
  pub async fn send_sticker(
    &self,
    conversation_id: String,
    maybe_thread_id: Option<String>,
    pack: String,
    name: String,
    fallback: String,
  ) -> Result<(), TeamCraftError> {
    self
      .act_locally(move |reads| reads.send_sticker(conversation_id, maybe_thread_id, &pack, &name, fallback))
      .await
  }

  /// Marks the conversation read. Answers once the marker is queued with the engine, never after
  /// the network: a read marker waiting for a dead connection held every action behind it
  /// (Android, opened from a notification).
  pub async fn mark_read(&self, conversation_id: String) -> Result<(), TeamCraftError> {
    self
      .read_queue()?
      .command(move |reads| reads.mark_read(conversation_id))
      .await
  }

  /// "Mark as read" on a notification (#2079): like [`Self::mark_read`], but the read position is at
  /// least `message_id`, the newest message the notification showed. It may not be in the store yet
  /// (the notification comes from the push, the sync later), and a position at an older message
  /// would bring the unread count back. The conversation's other devices follow the same position.
  pub async fn mark_read_notified(
    &self,
    conversation_id: String,
    message_id: String,
  ) -> Result<(), TeamCraftError> {
    self
      .read_queue()?
      .command(move |reads| reads.mark_read_notified(conversation_id, message_id))
      .await
  }

  /// How many conversations the server just claimed deleted at once, if that looks suspect (e2ee.md
  /// §4.6); 0 otherwise. The app tells the user once.
  pub async fn take_suspect_deletions(&self) -> Result<u32, TeamCraftError> {
    // Almost always none: looked at on the read thread first, as taking them waits for the store's
    // write lock (600 ms at a start on 1.0.49, issue #2530) and holds up the actions behind it.
    if self.read(|reads| reads.suspect_deletions()).await? == 0 {
      return Ok(0);
    }
    self.act_locally(|reads| reads.take_suspect_deletions()).await
  }

  /// How large a poll the user may send: what the server published, else the built-in limits
  /// (issue #2120). The poll dialog's fields and checks use it.
  pub async fn poll_limits(&self) -> Result<PollLimitsItem, TeamCraftError> {
    self.read(|reads| reads.poll_limits()).await
  }

  /// Whether and how large a motion part of a Live Photo or Motion Photo the user may send (issue
  /// #2181): the app checks it before it takes the clip out of the picture or converts it, and
  /// sends the still picture alone when the clip doesn't fit.
  pub async fn motion_limits(&self) -> Result<MotionLimitsItem, TeamCraftError> {
    self.read(|reads| reads.motion_limits()).await
  }

  /// The user groups the composer offers after `@` in a conversation, `@admins` included while
  /// the instance allows it; empty without `use_group_mentions` there (issue #206).
  pub async fn mentionable_groups(
    &self,
    conversation_id: String,
  ) -> Result<Vec<MentionableGroupItem>, TeamCraftError> {
    self
      .read(move |reads| reads.mentionable_groups(&conversation_id))
      .await
  }

  /// Who the group mentions in `body` would notify in a conversation: the composer's hint about
  /// members outside it, and the confirmation through [`needs_group_confirmation`].
  pub async fn group_mention_reach(
    &self,
    conversation_id: String,
    body: String,
  ) -> Result<GroupMentionReachItem, TeamCraftError> {
    self
      .read(move |reads| reads.group_mention_reach(&conversation_id, &body))
      .await
  }

  /// Whether the conversation's long-press menu offers "Leave" (#1105).
  pub async fn conversation_leave_choice(
    &self,
    conversation_id: String,
  ) -> Result<LeaveChoice, TeamCraftError> {
    self
      .read(move |reads| reads.conversation_leave_choice(&conversation_id))
      .await
  }

  /// What a space's menu needs; `None` for a space the account isn't in.
  pub async fn space_menu(&self, space_id: String) -> Result<Option<SpaceMenuItem>, TeamCraftError> {
    self.read(move |reads| reads.space_menu(&space_id)).await
  }

  /// Lists what deleting the space takes, for its confirmation (e2ee.md §4.6.5, #1875): the
  /// channels with who last set each name. Call it when the confirmation opens; the deletion
  /// (`delete_space` action) then signs exactly these channels, and without it it is unsigned.
  pub async fn prepare_space_deletion(
    &self,
    space_id: String,
  ) -> Result<SpaceDeletionPreview, TeamCraftError> {
    let space: teamcraft_proto::SpaceId = engine::parse_id(&space_id)?;
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .with_client(|client| Box::pin(async move { client.prepare_space_deletion(space).await }))
            .await
        })
      })
      .await?;
    self
      .space_deletion_preview(space_id)
      .await?
      .ok_or_else(|| TeamCraftError::InvalidInput("the space's deletion was not prepared".into()))
  }

  /// What [`Self::prepare_space_deletion`] listed for the space, while it stands.
  pub async fn space_deletion_preview(
    &self,
    space_id: String,
  ) -> Result<Option<SpaceDeletionPreview>, TeamCraftError> {
    self
      .read(move |reads| reads.space_deletion_preview(&space_id))
      .await
  }

  /// Marks every unread channel of the space as read (queued offline like `mark_read`).
  pub async fn mark_space_read(&self, space_id: String) -> Result<(), TeamCraftError> {
    self
      .act_locally(move |reads| reads.mark_space_read(space_id))
      .await
  }

  /// Leaves the space and its channels; refused where its menu doesn't offer it.
  pub async fn leave_space(&self, space_id: String) -> Result<(), TeamCraftError> {
    self.act_locally(move |reads| reads.leave_space(space_id)).await
  }

  pub async fn set_favorite(&self, conversation_id: String, is_favorite: bool) -> Result<(), TeamCraftError> {
    self
      .act_locally(move |reads| reads.set_favorite(conversation_id, is_favorite))
      .await
  }

  pub async fn set_presence(&self, presence: Presence) -> Result<(), TeamCraftError> {
    self
      .act_locally(move |reads| reads.set_presence(presence, None))
      .await
  }

  /// Sets a status that ends by itself at `until_ms` (milliseconds since the epoch; "Reset after",
  /// #1578). Available ignores the end: it is automatic.
  pub async fn set_presence_until(&self, presence: Presence, until_ms: i64) -> Result<(), TeamCraftError> {
    self
      .act_locally(move |reads| reads.set_presence(presence, Some(until_ms)))
      .await
  }

  /// Full-text search over decrypted messages (`from:`, `in:` and the other filters work), as JSON
  /// (`NamedSearchResults`): the hits as desktop and web read them, with their authors (#1876).
  pub async fn search(&self, query: String) -> Result<String, TeamCraftError> {
    let found = self.read(move |reads| reads.search_json(&query)).await;
    // The search read what waits for the index itself; the next one needn't (issue #2608).
    self.index_search_now();
    found
  }

  /// Wakes the local search index's step now rather than at its next paced turn (issue #2608).
  /// Never waits: a job for the engine, which only wakes the index's thread.
  fn index_search_now(&self) {
    // No engine while the store is unreadable, and a closing handle refuses: nothing to index.
    if let Ok(jobs) = self.engine_jobs() {
      let _ = jobs.send(posted_job("index_search_now", |engine| {
        Box::pin(async move { engine.index_search_now() })
      }));
    }
  }

  /// Registers the device's push channel (e2ee.md §7): with a fresh push key the first time, under
  /// the key the device already holds when the same service delivers its token again (every app
  /// start, a UnifiedPush endpoint re-sent by the distributor). Safe to call repeatedly.
  pub async fn register_push(&self, service: PushService, token: String) -> Result<(), TeamCraftError> {
    let answered = self
      .call(move |engine| Box::pin(async move { engine.register_push(service, token) }))
      .await?;
    answered.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// Seals the registered APNs/FCM device token for the push gateway again when that is due (it
  /// is sealed for one server and expires); call it when the app starts or returns to the
  /// foreground. Returns whether the registration was renewed; a no-op without a registration.
  pub async fn refresh_push(&self) -> Result<bool, TeamCraftError> {
    let answered = self
      .call(|engine| Box::pin(async move { engine.refresh_push() }))
      .await?;
    answered.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// Removes this device's push registration and its push key, and ends a sealed device token at
  /// its gateway (sign-out).
  pub async fn unregister_push(&self) -> Result<(), TeamCraftError> {
    let answered = self
      .call(|engine| Box::pin(async move { engine.unregister_push() }))
      .await?;
    answered.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// What to do for a push payload (an FCM data message, a UnifiedPush message, an APNs payload's
  /// `w`): opened with the push key, names from the store, the text fetched and decrypted if
  /// possible, checked against what was shown before and against mutes and DND.
  /// `utc_offset_minutes` is the device's current offset from UTC (for the DND schedule).
  pub async fn notification_for_push(
    &self,
    payload: Vec<u8>,
    utc_offset_minutes: i16,
  ) -> Result<PushNotification, TeamCraftError> {
    self
      .app_push(payload, utc_offset_minutes, PushOpening::Received)
      .await
  }

  /// [`Self::notification_for_push`] for a notification extension running next to the app (iOS):
  /// shows what the store and the one fetched message give, and never catches the conversation up,
  /// so the extension never advances the account's state (MLS, cursors, keys) behind the app's back
  /// (e2ee.md §7.2).
  pub async fn notification_preview_for_push(
    &self,
    payload: Vec<u8>,
    utc_offset_minutes: i16,
  ) -> Result<PushNotification, TeamCraftError> {
    let notification = self
      .call(move |engine| {
        Box::pin(engine.notification_for_push(
          payload,
          utc_offset_minutes,
          PushOpening::Received,
          PushReader::Extension,
        ))
      })
      .await?;
    Ok(self.with_device_badge(notification).await)
  }

  /// [`Self::notification_preview_for_push`] that also shows the message after key changes and in a
  /// conversation the store doesn't know yet (issue #839): when the store and the one fetched
  /// message can't, it catches the conversation up on a probe, an in-memory overlay over the store
  /// that is thrown away, through an API that refuses every call that would change something on the
  /// server. Nothing is saved, nothing is sent, and the app processes the same messages later
  /// (e2ee.md §7.2). Takes up to about 14 s and some MB more than the preview: for an extension
  /// with the memory to spare.
  pub async fn notification_probe_for_push(
    &self,
    payload: Vec<u8>,
    utc_offset_minutes: i16,
  ) -> Result<PushNotification, TeamCraftError> {
    let notification = self
      .call(move |engine| {
        Box::pin(engine.notification_for_push(
          payload,
          utc_offset_minutes,
          PushOpening::Received,
          PushReader::ProbingExtension,
        ))
      })
      .await?;
    Ok(self.with_device_badge(notification).await)
  }

  /// [`Self::notification_for_push`] again for a wake-up whose first try could not read the
  /// message in time (`maybe_gap` timed out, not decrypted, no session): the app retries later to
  /// update the notification it already shows. Not counted as a received push in the diagnostics.
  pub async fn notification_for_push_retry(
    &self,
    payload: Vec<u8>,
    utc_offset_minutes: i16,
  ) -> Result<PushNotification, TeamCraftError> {
    self
      .app_push(payload, utc_offset_minutes, PushOpening::Retry)
      .await
  }

  /// [`Self::notification_for_push_retry`] for a later look with time to spare: also asks the server
  /// how far the user has read, which can take seconds on a slow link.
  pub async fn notification_for_late_push(
    &self,
    payload: Vec<u8>,
    utc_offset_minutes: i16,
  ) -> Result<PushNotification, TeamCraftError> {
    self
      .app_push(payload, utc_offset_minutes, PushOpening::LateLook)
      .await
  }

  /// [`Self::notification_for_push`] from what the store holds, without the network: whether the
  /// sync brought the message of a notification that still shows a placeholder (issue #1249). The
  /// gap names [`NotificationGap::NoSession`] while the store doesn't have it.
  pub async fn notification_from_store(
    &self,
    payload: Vec<u8>,
    utc_offset_minutes: i16,
  ) -> Result<PushNotification, TeamCraftError> {
    self
      .app_push(payload, utc_offset_minutes, PushOpening::StoreOnly)
      .await
  }

  /// What the newest notification showed of a conversation (its name, the notified message),
  /// while this device hasn't caught it up yet: the conversation screen shows it at once instead of
  /// an empty screen without a name (issue #1065). `None` once the store has it all.
  pub async fn notified_conversation(
    &self,
    conversation_id: String,
  ) -> Result<Option<NotifiedConversation>, TeamCraftError> {
    self
      .read(move |reads| reads.notified_conversation(&conversation_id))
      .await
  }

  /// What this device saw of pushes (notification diagnostics).
  pub async fn push_diagnostics(&self) -> Result<PushDiagnosticsInfo, TeamCraftError> {
    self.read(|reads| reads.push_diagnostics()).await
  }

  /// Asks the server for a sealed test wake-up to this device; it arrives like any push.
  pub async fn send_test_push(&self) -> Result<TestPushResult, TeamCraftError> {
    self.call(|engine| Box::pin(engine.send_test_push())).await
  }

  /// Keywords, first name and `@channel` preferences for marking pushed messages as mentions.
  pub async fn set_mention_settings(&self, settings: MentionSettings) -> Result<(), TeamCraftError> {
    self
      .keep_locally(move |reads| reads.set_mention_settings(settings))
      .await
  }

  /// The saved mention preferences (kept in the store, so the push extension applies them too).
  pub async fn mention_settings(&self) -> Result<MentionSettings, TeamCraftError> {
    self.read(|reads| Ok(reads.mention_settings())).await
  }

  /// How much message notifications show: this device's setting and the workspace policy's limit.
  pub async fn notification_content(&self) -> Result<NotificationContentSettings, TeamCraftError> {
    self.read(|reads| Ok(reads.notification_content())).await
  }

  /// Sets this device's notification privacy setting; the workspace policy can only lower it.
  pub async fn set_notification_content(&self, content: NotificationContent) -> Result<(), TeamCraftError> {
    self
      .keep_locally(move |reads| reads.set_notification_content(content))
      .await
  }

  /// When search index segments are prefetched; the platform schedules the work (see
  /// `prefetch_segments`).
  pub async fn segment_prefetch(&self) -> Result<SegmentPrefetchMode, TeamCraftError> {
    self.read(|reads| reads.segment_prefetch()).await
  }

  pub async fn set_segment_prefetch(&self, mode: SegmentPrefetchMode) -> Result<(), TeamCraftError> {
    self
      .keep_locally(move |reads| reads.set_segment_prefetch(mode))
      .await
  }

  /// Prefetches the search segments like `prefetch_search_segments` if the saved mode allows it
  /// on the current network (`is_network_metered`); fetches nothing otherwise. For background tasks.
  pub async fn prefetch_segments(
    &self,
    is_network_metered: bool,
    max_total_bytes: u64,
  ) -> Result<SegmentPrefetchResult, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move { engine.begin_prefetch_segments(is_network_metered, max_total_bytes) })
      })
      .await?
      .finished()
      .await
  }

  /// Downloads the conversations' published search segments (e2ee.md §10.1), newest first, while
  /// the segments kept on the device stay within `max_total_bytes`. The app calls it on unmetered
  /// networks while charging. It runs beside the sync and the other calls, which don't wait for it
  /// (issue #1634); cancelling the call stops it.
  pub async fn prefetch_search_segments(
    &self,
    max_total_bytes: u64,
  ) -> Result<SegmentPrefetchResult, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.begin_prefetch_search_segments(max_total_bytes) }))
      .await?
      .finished()
      .await
  }

  /// Everything the conversation list and headers show, as JSON (`ChatSnapshot` of
  /// teamcraft-client-api: users, spaces, conversations with unread counts, message counts, keys).
  pub async fn snapshot(&self) -> Result<String, TeamCraftError> {
    self
      .read_queue()?
      .read_sliced(|reads| reads.snapshot_json())
      .await
  }

  /// The app badge, Chats and each space's rail entry by the one rule of desktop and web
  /// (docs/unread-model.md §4.5), in messages. Kept per changed conversation: no pass over every
  /// conversation besides the first read.
  pub async fn attention_totals(&self) -> Result<attention::AttentionTotals, TeamCraftError> {
    self
      .read_queue()?
      .read_sliced(|reads| reads.attention_totals())
      .await
  }

  /// What the rows of the conversations whose attention changed after `revision` show (0: every
  /// row), and the revision to ask from next.
  pub async fn summaries_since(&self, revision: u64) -> Result<attention::AttentionRows, TeamCraftError> {
    self
      .read_queue()?
      .read_sliced(move |reads| reads.attention_since(revision))
      .await
  }

  /// `len` messages of a conversation's feed from `start` on, oldest first, as JSON
  /// (`MessageWindow`).
  pub async fn message_window(
    &self,
    conversation_id: String,
    start: u32,
    len: u32,
  ) -> Result<String, TeamCraftError> {
    self
      .read_queue()?
      .query(move |reads| reads.window_json(&conversation_id, start, len))
      .await
  }

  /// What a conversation feed that pages back shows (issue #1058), as JSON (`MessageTail`): every
  /// message from the oldest one it holds (`maybe_oldest_id`, sent at `oldest_sent_at_ms`) to the
  /// newest, and `older` messages before it, with the authors this device knows. Rereading with the
  /// same anchor after a change keeps the rows paged to; growing `older` pages further back.
  /// Without an anchor it is the newest `older` messages. Moves the catch-up focus there.
  pub async fn message_tail(
    &self,
    conversation_id: String,
    maybe_oldest_id: Option<String>,
    oldest_sent_at_ms: i64,
    older: u32,
  ) -> Result<String, TeamCraftError> {
    self
      .read_queue()?
      .query(move |reads| {
        reads.tail_json(
          &conversation_id,
          maybe_oldest_id.as_deref(),
          oldest_sent_at_ms,
          older,
        )
      })
      .await
  }

  /// What a windowed conversation feed shows (issue #2618), as JSON (`MessageTail`): the messages
  /// from its oldest one to its newest one, with a page before or after them, at most
  /// `span.max_rows`; without a newest one through the newest message, as [`Self::message_tail`].
  /// `has_newer` says the window doesn't reach the newest messages: new ones don't show in it, and
  /// the app offers a jump to the newest. Moves the catch-up focus there.
  pub async fn message_span(
    &self,
    conversation_id: String,
    span: FeedWindowSpan,
  ) -> Result<String, TeamCraftError> {
    self
      .read_queue()?
      .query(move |reads| reads.span_json(&conversation_id, &span))
      .await
  }

  /// A conversation's feed opened at `message_id` (a search hit, a permalink, a notification, the
  /// activity list), as JSON (`MessageTail`): `older` messages before it and `newer` after it,
  /// found by the feed index however far back it is, so a jump reads two pages whatever the
  /// distance (issue #2618) and the app can scroll to its row. `None` when the message is no row
  /// of the feed (a thread reply, deleted, not on this device). Moves the catch-up focus there;
  /// later rereads go through [`Self::message_span`].
  pub async fn message_window_at(
    &self,
    conversation_id: String,
    message_id: String,
    older: u32,
    newer: u32,
  ) -> Result<Option<String>, TeamCraftError> {
    self
      .read_queue()?
      .query(move |reads| reads.window_at_json(&conversation_id, &message_id, older, newer))
      .await
  }

  /// The newest `len` messages of a conversation as JSON (`MessageTail`), read ahead so that it
  /// opens without waiting; it doesn't move the catch-up focus, as [`Self::message_tail`] does.
  pub async fn message_tail_ahead(
    &self,
    conversation_id: String,
    len: u32,
  ) -> Result<String, TeamCraftError> {
    self
      .read_queue()?
      .query(move |reads| reads.tail_ahead_json(&conversation_id, len))
      .await
  }

  /// Runs a `ChatAction` (JSON, tagged by `action`): send with reply/priority/files, react, edit,
  /// delete, forward, pin, save, mark (un)read, drafts, threads, presence and status, channels,
  /// downloads and share links. Admin actions stay on desktop and web.
  pub async fn act(&self, action_json: String) -> Result<(), TeamCraftError> {
    let action: ChatAction = bridge::from_json(&action_json)?;
    if matches!(action, ChatAction::DownloadAttachment { .. }) {
      self
        .call(|engine| {
          Box::pin(async move {
            engine.trim_downloads_before_fetch();
            Ok(())
          })
        })
        .await?;
    }
    if bridge::needs_client(&action) {
      return self.call(move |engine| Box::pin(engine.act(action))).await;
    }
    self.act_locally(move |reads| reads.apply_action(action)).await
  }

  /// A push said a message the user scheduled needs sealing again (docs/scheduled-messages.md): reads
  /// the list and does it. Another device being first isn't a failure.
  pub async fn seal_scheduled_messages(&self) -> Result<(), TeamCraftError> {
    self
      .call(|engine| {
        Box::pin(async move {
          engine
            .with_client(|client| Box::pin(async move { client.seal_after_wake().await }))
            .await
        })
      })
      .await
  }

  /// Answers a `ChatQuery` (JSON, tagged by `kind`) with a `ChatAnswer` (JSON, tagged by `answer`):
  /// message extras, threads, pins, saved items, drafts, files, channel browser, search, mentions.
  pub async fn query(&self, query_json: String) -> Result<String, TeamCraftError> {
    self
      .read_queue()?
      .query(move |reads| reads.query_json(&query_json))
      .await
  }

  /// An authenticated call to a plain server endpoint under `/api/v1` (notification settings,
  /// meetings): `method` is the HTTP verb, `body` JSON; answers the response JSON. Sent beside the
  /// engine, so a slow answer holds up nothing else (#2401).
  pub async fn api_request(
    &self,
    method: String,
    path: String,
    maybe_body: Option<String>,
  ) -> Result<String, TeamCraftError> {
    self.request_beside_engine(method, path, maybe_body).await
  }

  /// The profile picture of a person (image bytes, at most `max_bytes`), or `None` without one.
  /// Fetched on demand, beside the engine's queue; the app keeps its own cache.
  pub async fn avatar_picture(
    &self,
    user_id: String,
    max_bytes: u32,
  ) -> Result<Option<Vec<u8>>, TeamCraftError> {
    let api = self.server_api()?;
    run_request(async move { bridge::avatar_picture(&api, &user_id, u64::from(max_bytes)).await })
      .await
      .map_err(TeamCraftError::Network)?
  }

  /// Makes `png` (a square the app cropped) the signed-in person's own picture and answers the
  /// profile JSON (`/me/profile` shape). Refused with `avatar_from_identity_provider` while the
  /// workspace shows the provider's picture without overrides (`can_change_avatar` false).
  /// Removing goes through `api_request("DELETE", "/me/avatar")`.
  pub async fn set_own_avatar(&self, png: Vec<u8>) -> Result<String, TeamCraftError> {
    let api = self.server_api()?;
    run_request(async move { bridge::set_own_avatar(&api, png).await })
      .await
      .map_err(TeamCraftError::Network)?
  }

  /// The picture of a space (PNG bytes, at most `max_bytes`), or `None` without one. Fetched on
  /// demand for spaces on screen; the app keeps its own cache, keyed by the version in
  /// `ConversationItem.maybe_space_image_version`.
  pub async fn space_picture(
    &self,
    space_id: String,
    max_bytes: u32,
  ) -> Result<Option<Vec<u8>>, TeamCraftError> {
    let api = self.server_api()?;
    run_request(async move { bridge::space_picture(&api, &space_id, u64::from(max_bytes)).await })
      .await
      .map_err(TeamCraftError::Network)?
  }

  /// The picture of a channel (image bytes, at most `max_bytes`), or `None` without one. Fetched
  /// on demand for channels on screen and in notifications; the app keeps its own cache, keyed by
  /// the version in `ConversationItem.maybe_image_version` or
  /// `PushNotification.maybe_channel_image_version`.
  pub async fn channel_picture(
    &self,
    conversation_id: String,
    max_bytes: u32,
  ) -> Result<Option<Vec<u8>>, TeamCraftError> {
    let api = self.server_api()?;
    run_request(async move { bridge::channel_picture(&api, &conversation_id, u64::from(max_bytes)).await })
      .await
      .map_err(TeamCraftError::Network)?
  }

  /// An integration source's picture (a small PNG) as this device holds it, or `None`: the app
  /// shows the bot's picture then. `sha256` is what the message names; nothing goes to the server.
  pub async fn integration_source_picture(
    &self,
    conversation_id: String,
    sha256: String,
  ) -> Result<Option<Vec<u8>>, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move { engine.integration_source_picture(&conversation_id, &sha256) })
      })
      .await
  }

  /// New device without the passphrase: asks the organization's admins to recover the account
  /// (e2ee.md §6.3.1). Show the code; the user reads it to an admin.
  pub async fn start_org_recovery(&self) -> Result<OrgRecoveryStart, TeamCraftError> {
    outcome(
      LifecycleStep::StartOrgRecovery,
      self.call(|engine| Box::pin(engine.start_org_recovery())).await,
    )
  }

  /// After the admins approved: enrolls with the recovered key and protects the account with the
  /// new recovery kit the user saved and checked (the admins saw the old backup key). Fails with
  /// `RecoveryPending` while they haven't.
  pub async fn finish_org_recovery(
    &self,
    device_name: String,
    kit: Arc<recovery_kit::RecoveryKitDraft>,
  ) -> Result<AccountState, TeamCraftError> {
    let recovery_key = kit.key();
    outcome(
      LifecycleStep::FinishOrgRecovery,
      self
        .call(move |engine| Box::pin(engine.finish_org_recovery(device_name, recovery_key)))
        .await,
    )
  }

  /// Rings and the state of this device's call go to `listener` from now on.
  pub async fn set_call_listener(&self, listener: Arc<dyn CallListener>) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine.calls().set_listener(listener);
          Ok(())
        })
      })
      .await
  }

  /// "Add people" in the DM or group DM call of `conversation_id` (docs/meetings.md, "A call becomes
  /// a meeting"), or "Add notetaker" where [`Self::bring_in_notetaker`] answers `MoveToRoom`: starts a meeting
  /// room with the people in the call (`in_call`, as the call shows them) and `added`, founds its
  /// encryption with exactly them and moves the call there. The conversation itself doesn't
  /// change. The notetaker among `added` isn't rung but asked in there, if the policy lets the user
  /// (e2ee.md §8.2, "In every call"). `request_key` from [`new_request_key`], kept for retries of
  /// this one action, gets the same room again. Returns the room's conversation; join its call
  /// next.
  pub async fn add_people_to_call(
    &self,
    conversation_id: String,
    in_call: Vec<String>,
    added: Vec<String>,
    maybe_title: Option<String>,
    request_key: String,
  ) -> Result<String, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .add_people_to_call(&conversation_id, &in_call, &added, maybe_title, &request_key)
            .await
        })
      })
      .await
  }

  /// The notetaker in the call of `conversation_id` with `participant_user_ids` (the others in
  /// the call, as the call engine verified them), for the call screen's "Add notetaker", notice and
  /// "Remove notetaker" (e2ee.md §8.2). `None` without a notetaker in the verified policy. "Add
  /// notetaker" is offered in every call to whoever the policy lets ask it in and runs
  /// [`Self::bring_in_notetaker`]: asked in where it is a member or can be added, anywhere else the
  /// call moves into a room with it (`add_people_to_call` with the notetaker as the added one; "In
  /// every call").
  pub async fn notetaker_in_call(
    &self,
    conversation_id: String,
    participant_user_ids: Vec<String>,
  ) -> Result<Option<NotetakerCallInfo>, TeamCraftError> {
    self
      .read(move |reads| reads.notetaker_in_call(&conversation_id, &participant_user_ids))
      .await
  }

  /// The others in the call running in `conversation_id` before joining it, as the server's
  /// roster lists them (user IDs, each once); empty when none runs. Never starts a call. The
  /// pre-join screen passes them to [`Self::notetaker_in_call`]: its notice says the notetaker is
  /// in the call (`is_present`), as desktop and web say it.
  pub async fn call_participants(&self, conversation_id: String) -> Result<Vec<String>, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.call_participants(&conversation_id).await }))
      .await
  }

  /// Where the call of `conversation_id` went, for somebody who comes to it late (issue #1321): the
  /// newest move announced in the conversation, if the user is a member of the room and the room's
  /// call runs with others in it now, and the announcement is not hours old. The apps show "The
  /// call moved into a room with the notetaker" with a way into the room before joining or starting
  /// the conversation's call. `None` when there is nothing to point at. Never starts a call.
  pub async fn moved_call_hint(
    &self,
    conversation_id: String,
  ) -> Result<Option<MovedCallHint>, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.moved_call_hint(&conversation_id).await }))
      .await
  }

  /// Who hosts the meeting whose chat is `conversation_id` (#1720): the organizer, the co-hosts
  /// and the user's own part, for the "Host" / "Co-host" badges and the participant menu. `None`
  /// for a conversation of no meeting.
  pub async fn meeting_hosts(&self, conversation_id: String) -> Result<Option<MeetingHosts>, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.meeting_hosts(&conversation_id).await }))
      .await
  }

  /// The organizer's participant menu in the meeting whose chat is `conversation_id`: "Make
  /// co-host", "Remove as co-host" or "Hand over host role" (the organizer stays co-host). The
  /// core signs the new host list with the user's identity key and publishes it (e2ee.md §4.6,
  /// "Meeting hosts"); [`Self::meeting_hosts_change`] tells how it went, and the meeting list
  /// shows the result after the server's `meeting_update`.
  pub async fn change_meeting_host(
    &self,
    conversation_id: String,
    user_id: String,
    action: MeetingHostAction,
  ) -> Result<(), TeamCraftError> {
    let change = self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .meeting_host_change(&conversation_id, &user_id, action)
            .await
        })
      })
      .await?;
    self
      .act_locally(move |reads| reads.apply_action(ChatAction::ChangeMeetingHosts { change }))
      .await
  }

  /// How the last change of the hosts of the meeting whose chat is `conversation_id` went on this
  /// device: `None` before one, else "saving", "saved" or the failure in words (#1720).
  pub async fn meeting_hosts_change(
    &self,
    conversation_id: String,
  ) -> Result<Option<String>, TeamCraftError> {
    use teamcraft_client_api::backend::ChatBackend as _;
    use teamcraft_client_api::meeting_hosts::HostsChangeState;
    let conversation = engine::parse_id(&conversation_id)?;
    self
      .read_queue()?
      .query(move |reads| {
        Ok(
          reads
            .backend()?
            .meeting_hosts_change(conversation)
            .map(|state| match state {
              HostsChangeState::Saving => "saving".to_owned(),
              HostsChangeState::Saved => "saved".to_owned(),
              HostsChangeState::Failed { reason } => reason,
            }),
        )
      })
      .await
  }

  /// Whether leaving the call of `conversation_id` should first offer to hand the meeting over
  /// (#1720): the user organizes it, `waiting` people wait in its lobby, nobody else hosts it, and
  /// one of `candidate_ids` (the others in the call who aren't guests) could take it.
  pub async fn offers_meeting_handover(
    &self,
    conversation_id: String,
    waiting: u32,
    candidate_ids: Vec<String>,
  ) -> Result<bool, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .offers_handover(&conversation_id, waiting, &candidate_ids)
            .await
        })
      })
      .await
  }

  /// Schedules a meeting from the apps' form (#1841), listed in `maybe_space_id`: the server saves
  /// it, then the core sets up its chat's encryption group with the members invited here (from
  /// this request, never the server's member list), anchored with the meeting (#1747), notes the
  /// lobby as chosen here and signs who may let guests in (#1103), then asks the notetaker in and
  /// signs the co-hosts where the form has them (#1720). `Refused` sends nothing. A retry of the
  /// same form (same request key) after a lost answer schedules it once.
  pub async fn schedule_meeting(
    &self,
    form: MeetingForm,
    maybe_space_id: Option<String>,
  ) -> Result<MeetingSave, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move { engine.schedule_meeting(&form, maybe_space_id.as_deref()).await })
      })
      .await
  }

  /// "Meet now" (#1841): a meeting that starts at once with nobody invited yet, its chat set up
  /// with the organizer alone. `request_key` ([`new_request_key`], made once per tap and kept for
  /// its retries) makes a retry return the same meeting. The app then joins its call.
  pub async fn start_meeting_now(
    &self,
    maybe_title: Option<String>,
    maybe_space_id: Option<String>,
    request_key: String,
  ) -> Result<SavedMeeting, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .start_meeting_now(maybe_title, maybe_space_id.as_deref(), &request_key)
            .await
        })
      })
      .await
  }

  /// The notetaker "Notetaker joins the calls" in the schedule form asks in (e2ee.md §8.2): its
  /// user ID while the verified policy has it on and lets this user ask it in, `None` to hide the
  /// box. Ticked, it goes into the form's `maybe_notetaker_user_id` and out of the people picker.
  pub async fn meeting_notetaker(&self) -> Result<Option<String>, TeamCraftError> {
    self.read(|reads| reads.meeting_notetaker()).await
  }

  /// The edit form of a meeting the user organizes, as the server has it now (#1841): its repeat
  /// rule, e-mail invitees, co-hosts and the notetaker too. Its `utc_offset_minutes` is 0: the app
  /// sets its own for the start.
  pub async fn meeting_edit_form(&self, meeting_id: String) -> Result<MeetingEditForm, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.meeting_edit_form(&meeting_id).await }))
      .await
  }

  /// Saves the organizer's edit of `meeting_id` (#1841): the invitees go as the whole list (members
  /// and e-mail addresses), the repeat rule when it changed, and once the server took it the core
  /// adds the members added here, removes those taken off with a key-rotating commit, signs the
  /// admitters and the co-hosts as ticked anew. Unticking the notetaker stops it before the save;
  /// ticking it asks it in after. If the answer is lost or the app dies in between, the removal is
  /// finished by [`Self::meeting_upkeep`].
  pub async fn save_meeting_edit(
    &self,
    meeting_id: String,
    form: MeetingForm,
  ) -> Result<MeetingSave, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.save_meeting_edit(&meeting_id, &form).await }))
      .await
  }

  /// The meeting's link to hand out (#1905): the server's address with the organizer's key
  /// fingerprint as this device has it pinned (`v=`, e2ee.md §4.6), never the server's. An error
  /// when this device can't pin the organizer's key: then the app hands out no link.
  pub async fn meeting_link(&self, meeting_id: String) -> Result<String, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.meeting_link(&meeting_id).await }))
      .await
  }

  /// Takes the cancellation of a meeting the user organizes back (#1905): the whole meeting, or
  /// with `maybe_occurrence_starts_at_ms` that occurrence of a series (a skipped holiday's too).
  pub async fn restore_meeting(
    &self,
    meeting_id: String,
    maybe_occurrence_starts_at_ms: Option<i64>,
  ) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .restore_meeting(&meeting_id, maybe_occurrence_starts_at_ms)
            .await
        })
      })
      .await
  }

  /// "Remove" (#1905): takes a cancelled meeting the user organizes off their lists.
  pub async fn hide_meeting(&self, meeting_id: String) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.hide_meeting(&meeting_id).await }))
      .await
  }

  /// The Past view (#1905): the user's meetings of the last 30 days that ended, latest first, as
  /// `GET /meetings` JSON, as desktop lists them.
  pub async fn past_meetings(&self) -> Result<String, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.past_meetings().await }))
      .await
  }

  /// Cancels a meeting the user organizes (#1841): the whole meeting, or of a repeating one the
  /// occurrence starting at `occurrence_starts_at_ms` (with `Following`, it and every later one).
  pub async fn cancel_meeting(
    &self,
    meeting_id: String,
    scope: MeetingCancelScope,
    occurrence_starts_at_ms: i64,
  ) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .cancel_meeting(&meeting_id, scope, occurrence_starts_at_ms)
            .await
        })
      })
      .await
  }

  /// "End for everyone" (#1930): ends the meeting `meeting_id` for everybody and stops its call,
  /// also when the user isn't in it (#1931). Offered to hosts only: [`Self::meeting_hosts`] says
  /// whether the user's own part is organizer or co-host. The app leaves the call afterwards.
  pub async fn end_meeting_for_everyone(&self, meeting_id: String) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.end_meeting_for_everyone(&meeting_id).await }))
      .await
  }

  /// Before joining the call of `meeting_id` from the meeting list (#1841): on the organizer's
  /// device the core founds the chat's group where a meeting from before 1.0.3 has none, adding
  /// only the attendees the organizer's signed list names (#1726). Nothing for anybody else's
  /// meeting or where the group is there. The app joins the call afterwards whatever this says.
  pub async fn prepare_meeting_join(&self, meeting_id: String) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.prepare_meeting_join(&meeting_id).await }))
      .await
  }

  /// The user's meetings (`GET /meetings` from an hour ago, JSON as the server sends it), with the
  /// organizer's upkeep desktop runs on every list (#1841): the signed admitters of meetings that
  /// run or start within a day are kept current, and edits whose chat change is still owed are
  /// finished. The apps read their meeting list through this, and call it when they come to the
  /// foreground. The list is read beside the engine and shared with reads that overlap (#2401).
  pub async fn meeting_upkeep(&self) -> Result<String, TeamCraftError> {
    let json = self.meeting_list_json().await?;
    self
      .call(move |engine| {
        Box::pin(async move {
          engine.apply_meeting_list(&json).await?;
          Ok(json)
        })
      })
      .await
  }

  /// One run of the meeting watch (#2258), as desktop keeps it while it runs: the meeting list with
  /// the organizer's upkeep ([`Self::meeting_upkeep`], also signing the hosts and admitters of a
  /// meeting just handed to the user), then whoever knocked with the meeting link is let in by
  /// this device where it may (the organizer's "no lobby" here, or the organizer's signed
  /// admitters naming the user while it is in the meeting's call; docs/meetings.md, "Lobby").
  /// The apps run it once per foreground and whenever [`Self::meetings_revision`] changes, and
  /// after joining a meeting's call; each admission it returns is said with "Remove"
  /// ([`Self::remove_link_arrival`]).
  pub async fn meeting_watch(&self) -> Result<Vec<LinkArrival>, TeamCraftError> {
    self.watch_meetings().await
  }

  /// "Remove" on the notice of an admission by the meeting watch: takes `user_id` out of the
  /// meeting chat `conversation_id` and its encryption group.
  pub async fn remove_link_arrival(
    &self,
    conversation_id: String,
    user_id: String,
  ) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move { engine.remove_link_arrival(&conversation_id, &user_id).await })
      })
      .await
  }

  /// Tells the server this app lets guests of the meeting link in by itself (#987, #2258), so
  /// guests of the user's meetings aren't told the organizer's app needs an update. Once per
  /// signed-in start is enough; a failure is tried again on the next. Sent beside the engine.
  pub async fn mark_admitter(&self) -> Result<(), TeamCraftError> {
    self
      .request_beside_engine("PUT".into(), "/meetings/admitter".into(), Some("{}".to_owned()))
      .await
      .map(drop)
  }

  /// Counts the changes of the user's meetings this device heard of (a meeting changed, somebody
  /// knocked at a lobby, a newly verified admitters list lets this device admit): the meeting
  /// screens and the meeting watch read again when it moves, not on every change of the store.
  pub async fn meetings_revision(&self) -> Result<u64, TeamCraftError> {
    use teamcraft_client_api::backend::ChatBackend as _;
    self
      .read_queue()?
      .query(|reads| Ok(reads.backend()?.meetings_revision()))
      .await
  }

  /// The lobby of the meeting whose chat is `conversation_id` (#1859), for its hosts only: the
  /// organizer, the co-hosts and a chat admin the server lets host it. `None` for anybody else and
  /// for a conversation of no meeting. A guest's row carries the code of their key once this
  /// device made it; until then read the lobby again shortly (the core pins the key on its queue).
  pub async fn meeting_lobby(&self, conversation_id: String) -> Result<Option<MeetingLobby>, TeamCraftError> {
    let Some(read) = self
      .call(move |engine| Box::pin(async move { engine.lobby_read(&conversation_id).await }))
      .await?
    else {
      return Ok(None);
    };
    Ok(Some(self.lobby_of_read(read).await?))
  }

  /// The meeting list for the meetings screen (#1905): [`Self::meeting_upkeep`]'s JSON, and the
  /// lobbies of the meetings on it the user hosts that can be joined now, where somebody waits,
  /// as desktop shows them on the meeting's row. Read again on a knock (`lobby_join` changes the
  /// meetings) and after a decision ([`Self::decide_lobby_entry`] with the meeting's chat).
  pub async fn meetings_with_lobbies(&self) -> Result<MeetingsWithLobbies, TeamCraftError> {
    let meetings_json = self.meeting_list_json().await?;
    let hosted = {
      let json = meetings_json.clone();
      self
        .call(move |engine| Box::pin(async move { engine.hosted_lobbies_of(&json).await }))
        .await?
    };
    let mut lobbies = Vec::new();
    for meeting in hosted {
      // Read beside the engine (#2401); one that can't be read is left out until the next read.
      match self.lobby_beside_engine(meeting.id).await {
        Ok(lobby) if lobby.is_host && !lobby.entries.is_empty() => {
          let read = meeting_lobby::LobbyRead {
            meeting,
            entries: lobby.entries,
          };
          lobbies.push(self.lobby_of_read(read).await?);
        },
        Ok(_) => {},
        Err(error) => {
          tracing::debug!(meeting_id = %meeting.id, %error, "a meeting's lobby could not be read");
        },
      }
    }
    Ok(MeetingsWithLobbies {
      meetings_json,
      lobbies,
    })
  }

  /// "Invite guests" (#1905): a personal one-time link for somebody without an account to the
  /// meeting `meeting_id`, which the user organizes or co-hosts, with the organizer's key
  /// fingerprint as this device pinned it (e2ee.md §4.6). An error, and no link, without it.
  pub async fn meeting_guest_link(&self, meeting_id: String) -> Result<MeetingGuestLink, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.meeting_guest_link(&meeting_id).await }))
      .await
  }

  /// "New meeting link" (#1905, its organizer only): the old link stops working and the server
  /// sends the invitees the new one. The meeting list has the new link once read again.
  pub async fn renew_meeting_link(&self, meeting_id: String) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.renew_meeting_link(&meeting_id).await }))
      .await
  }

  /// "Send by e-mail" (docs/meetings.md, "Invitations from your own mail"): the invitation of the
  /// meeting `meeting_id`, which the user organizes, to `recipients` (its e-mail invitees; all of
  /// them when empty), for the app to hand to the mail program: the calendar object and the bodies
  /// the server's mail has too, with the shared guest link as this device verified it. A cancelled
  /// meeting gives its cancellation. Call [`Self::mark_meeting_invitations_sent`] before the
  /// hand-off.
  pub async fn own_meeting_invitation(
    &self,
    meeting_id: String,
    recipients: Vec<String>,
    texts: OwnInvitationTexts,
  ) -> Result<OwnMeetingInvitation, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .own_meeting_invitation(&meeting_id, &recipients, texts)
            .await
        })
      })
      .await
  }

  /// The organizer mails these e-mail invitees of the meeting `meeting_id` from their own mail
  /// program from now on: the server sends them no invitation, update or cancellation.
  pub async fn mark_meeting_invitations_sent(
    &self,
    meeting_id: String,
    emails: Vec<String>,
  ) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move { engine.mark_meeting_invitations_sent(&meeting_id, emails).await })
      })
      .await
  }

  /// The organizer's code of the meeting `meeting_id` (#1905): the code of the organizer's key as
  /// this device pinned it, which a guest's page shows, for the two to compare.
  pub async fn meeting_organizer_code(&self, meeting_id: String) -> Result<String, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.meeting_organizer_code(&meeting_id).await }))
      .await
  }

  /// A host admits or denies `user_id` waiting in the lobby of the meeting whose chat is
  /// `conversation_id` (#1859), as desktop and web do. Admitting lets the person's devices into the
  /// meeting chat's encryption from this device (e2ee.md §4.6, "Meeting guests"): a guest only
  /// with the key their page reported (compare the key code first), and only from a device of a
  /// host the organizer's signed lists name; anything else fails here. `NoLongerWaiting` when
  /// another host decided first or they left.
  pub async fn decide_lobby_entry(
    &self,
    conversation_id: String,
    user_id: String,
    decision: LobbyDecision,
  ) -> Result<LobbyDecisionOutcome, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .decide_lobby_entry(&conversation_id, &user_id, decision)
            .await
        })
      })
      .await
  }

  /// After the user left the call of `conversation_id` from the system's call UI (CallKit, the
  /// call notification), where no question can be asked (#1859): people wait in the meeting's
  /// lobby, the user organizes it, nobody else hosts it and a member still in the call could take
  /// it over. The app then posts a reminder whose "Hand over" offers these people
  /// ([`Self::change_meeting_host`] with `HandOver`). `None`: nothing to remind of.
  pub async fn lobby_left_waiting(
    &self,
    conversation_id: String,
  ) -> Result<Option<LobbyLeftWaiting>, TeamCraftError> {
    self
      .call(move |engine| Box::pin(async move { engine.lobby_left_waiting(&conversation_id).await }))
      .await
  }

  /// "Add notetaker" in the call of `conversation_id`, the way desktop and web bring it in (e2ee.md
  /// §8.2, "In every call"): where it is a member it is asked in; in a channel whose members the
  /// user manages it is added from the channel's integrations (seeing nothing written before,
  /// into the space as a guest first where the user may put it there), in a meeting the user
  /// organizes as one of its invitees, and asked in once that went through, so the call stays
  /// where it is. Anywhere else nothing happens and the answer is `MoveToRoom`: the app moves the
  /// call into a room with it (`add_people_to_call`). Only for a user the policy lets ask it in.
  pub async fn bring_in_notetaker(
    &self,
    conversation_id: String,
  ) -> Result<NotetakerAddition, TeamCraftError> {
    let id = conversation_id.clone();
    let is_member = self
      .call(move |engine| Box::pin(async move { engine.add_notetaker(&id).await }))
      .await?;
    if !is_member {
      return Ok(NotetakerAddition::MoveToRoom);
    }
    self.ask_notetaker_in(conversation_id).await?;
    Ok(NotetakerAddition::AskedIn)
  }

  /// Asks the notetaker into the call of `conversation_id`, where it is a member (a `join`
  /// `this_call`, e2ee.md §8.2). The notetaker takes it only from a user the policy allows.
  pub async fn ask_notetaker_in(&self, conversation_id: String) -> Result<(), TeamCraftError> {
    let conversation = engine::parse_id(&conversation_id)?;
    let action = ChatAction::RequestNotetaker {
      conversation,
      request: teamcraft_proto::NotetakerRequest::Join {
        scope: teamcraft_proto::NotetakerScope::ThisCall,
      },
    };
    self.act_locally(move |reads| reads.apply_action(action)).await
  }

  /// "Remove notetaker": sends it away from the call of `conversation_id` (a `stop`).
  pub async fn send_notetaker_away(&self, conversation_id: String) -> Result<(), TeamCraftError> {
    let conversation = engine::parse_id(&conversation_id)?;
    let action = ChatAction::RequestNotetaker {
      conversation,
      request: teamcraft_proto::NotetakerRequest::Stop,
    };
    self.act_locally(move |reads| reads.apply_action(action)).await
  }

  /// The announced move of the call of `from_conversation_id` into `to_conversation_id` (after
  /// `CallListener::on_call_moved`): who moved it and whom they added, as a member of the DM's
  /// encryption group announced it. `None` until that announcement is in; the server's word alone
  /// shows nothing.
  pub async fn call_move_offer(
    &self,
    from_conversation_id: String,
    to_conversation_id: String,
  ) -> Result<Option<CallMoveInfo>, TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          let from = engine::parse_id(&from_conversation_id)?;
          let to = engine::parse_id(&to_conversation_id)?;
          let maybe_record = teamcraft_core::client::call_move_announcement(&engine.store, from, to)?;
          Ok(maybe_record.map(|record| CallMoveInfo {
            by_user_id: record.by.to_string(),
            added_user_ids: record.added.iter().map(ToString::to_string).collect(),
            is_requested_here: record.is_requested_here,
          }))
        })
      })
      .await
  }

  /// Checks the move before following it: announced in the DM's group, and the room holds nobody
  /// but the DM's members and the people it named. `CallMoveRefused` otherwise; then stay.
  pub async fn accept_call_move(
    &self,
    from_conversation_id: String,
    to_conversation_id: String,
  ) -> Result<(), TeamCraftError> {
    self
      .call(move |engine| {
        Box::pin(async move {
          engine
            .accept_call_move(&from_conversation_id, &to_conversation_id)
            .await
        })
      })
      .await
  }

  /// Answers a ring: joins the conversation's call only while the call that rang still runs.
  /// `maybe_call_id` is the call the ring named (a push names it; a ring from the gateway names
  /// only the conversation). A ring whose call is over fails with `CallEnded` and starts nothing:
  /// joining alone would start a new call that rings the caller back instead of reaching them
  /// (`teamcraft_core::call_answer`). Otherwise as [`Self::join_call`].
  #[uniffi::method(default(maybe_call_id = None, is_muted = false, maybe_progress = None))]
  pub async fn answer_call(
    &self,
    conversation_id: String,
    maybe_call_id: Option<String>,
    is_muted: bool,
    maybe_progress: Option<Arc<dyn JoinProgress>>,
  ) -> Result<Arc<CallSession>, TeamCraftError> {
    let checked = conversation_id.clone();
    self
      .call(move |engine| {
        Box::pin(async move { engine.check_ring_answer(&checked, maybe_call_id.as_deref()).await })
      })
      .await?;
    self.join_call(conversation_id, is_muted, maybe_progress).await
  }

  /// Declines the ringing call `call_id` of `conversation_id` (#2500): the server ends the ring
  /// for the caller and the user's other devices (in a group DM only for the user). Stop the ring
  /// on this device first; this tells the others. A decline lost on the way is sent again after 1,
  /// 2, 4 and 8 s, while the ring could still go on; a call that is over meanwhile counts as
  /// declined. Idempotent: the call ID makes a retry harmless.
  pub async fn decline_call(&self, conversation_id: String, call_id: String) -> Result<(), TeamCraftError> {
    let mut pause = DECLINE_FIRST_RETRY;
    for attempt in 0..=DECLINE_RETRIES {
      let (conversation_id, call_id) = (conversation_id.clone(), call_id.clone());
      let attempted = self
        .call(move |engine| Box::pin(async move { engine.decline_call(&conversation_id, &call_id).await }))
        .await?;
      match attempted {
        notetaker::DeclineAttempt::Done => return Ok(()),
        notetaker::DeclineAttempt::Again(error) if attempt == DECLINE_RETRIES => return Err(error),
        notetaker::DeclineAttempt::Again(_) => {
          teamcraft_core::platform::sleep(pause).await;
          pause = pause.saturating_mul(2);
        },
      }
    }
    Ok(())
  }

  /// The user's "Connect directly in calls" (#127, ARCHITECTURE.md §6.7): on, a 1:1 call may carry
  /// its media straight between the two devices where the workspace allows it; off keeps every
  /// call on the call server and ends a direct path at once. Set it at start and whenever it
  /// changes (also from settings sync); a running call follows. On until set. Cheap.
  pub fn set_call_direct_connections(&self, is_allowed: bool) {
    self.direct_connections.send_replace(is_allowed);
  }

  /// Joins (or starts) the conversation's call; returns once connected. `is_muted`: the
  /// microphone stays muted from the first frame (a muted call moving into a meeting room), so
  /// nothing is sent before an unmute. `maybe_progress` hears when the join waits for this
  /// device's way into the call's encryption (#1994), so the call screen can say it gets the call
  /// ready.
  #[uniffi::method(default(is_muted = false, maybe_progress = None))]
  pub async fn join_call(
    &self,
    conversation_id: String,
    is_muted: bool,
    maybe_progress: Option<Arc<dyn JoinProgress>>,
  ) -> Result<Arc<CallSession>, TeamCraftError> {
    let (preparation, hub) = self
      .prepare_call_awaiting_group(conversation_id, maybe_progress)
      .await?;
    let maybe_prior_link = self.link.take_fresh(self.network.generation());
    calls::join(
      preparation,
      calls::JoinChoices {
        is_muted,
        maybe_prior_link,
        direct_connections: self.direct_connections.subscribe(),
      },
      hub,
      self.engine_jobs()?.clone(),
      &self.network,
      self.connection.clone(),
    )
    .await
  }
}

/// The text file the diagnostics export shares: versions, then `recent_log_lines()`.
#[uniffi::export]
pub fn diagnostics_text(app_version: String, os_version: String) -> String {
  logging::diagnostics_text(&app_version, &os_version, &logging::recent_lines())
}

/// The text of a "Report a problem" report (docs/bug-reports.md): versions, the connection in a
/// word, and the core's recent log, redacted. The app shows it before sending and sends exactly it
/// (the `send_bug_report` action). `platform` is `android` or `ios`; `user_id` may be empty.
#[uniffi::export]
pub fn bug_report_text(
  platform: String,
  app_version: String,
  os_version: String,
  user_id: String,
  connection: String,
  created_at_ms: i64,
) -> String {
  teamcraft_client_api::bug_report::ReportContext {
    created_at_ms,
    app_version,
    platform,
    system: os_version,
    user: user_id.parse().ok(),
    connection,
    maybe_call: None,
    log_lines: logging::recent_lines(),
  }
  .render()
}

/// The report file's name for a report made at `created_at_ms`.
#[uniffi::export]
pub fn bug_report_file_name(created_at_ms: i64) -> String {
  teamcraft_client_api::bug_report::report_file_name(created_at_ms)
}

/// The recent system-log lines (logcat, os_log), oldest first, for the diagnostics export
/// (issue #1094). Bounded; carries what the system log carries, never secrets.
#[uniffi::export]
pub fn recent_log_lines() -> Vec<String> {
  logging::recent_lines()
}

/// The address of a conversation to share (`{origin}/c/{id}`); `None` for an origin without a web
/// address (#1105).
#[uniffi::export]
pub fn conversation_link(origin: String, conversation_id: String) -> Option<String> {
  teamcraft_client_api::entry_rules::conversation_link(&origin, engine::parse_id(&conversation_id).ok()?)
}

/// A fresh key for one user action that may be retried (`add_people_to_call`).
#[uniffi::export]
pub fn new_request_key() -> String {
  teamcraft_proto::IdempotencyKey::random().to_hex()
}

/// Emoji whose names match what the user typed after `:` in the composer (the shared catalog, as
/// on desktop), at most `limit`.
#[uniffi::export]
pub fn emoji_suggestions(query: String, limit: u32) -> Vec<EmojiSuggestion> {
  teamcraft_client_api::emoji_catalog::search(&query)
    .into_iter()
    .take(usize::try_from(limit).unwrap_or(usize::MAX))
    .map(|entry| EmojiSuggestion {
      emoji: entry.emoji.to_string(),
      shortcode: teamcraft_client_api::emoji_catalog::shortcode(entry.emoji)
        .unwrap_or_default()
        .to_string(),
    })
    .collect()
}

/// Replaces emoticons (`:)`) and `:shortcodes:` in a message before sending, as desktop does;
/// code stays as typed.
#[uniffi::export]
pub fn emoji_convert(text: String) -> String {
  teamcraft_client_api::emoji::convert(&text)
}

/// How much larger than body text a message of only 1-3 emoji is drawn (`2.5` for one), or `1.0`
/// for any other text (jumbomoji, #1603). The same check as on web and desktop.
#[uniffi::export]
pub fn jumbo_emoji_scale(text: String) -> f32 {
  teamcraft_client_api::emoji::jumbo_emoji_count(&text)
    .map_or(1.0, teamcraft_client_api::emoji::jumbo_emoji_scale)
}

/// The sign-in screen's brand (docs/branding.md §5) from the server's `GET /api/v1/brand` answer,
/// checked like on every platform: image URLs only of the brand endpoint on `server_url`, https
/// links only. `None` for an unusable answer (the app shows its own name).
#[uniffi::export]
pub fn login_brand(response_json: String, server_url: String, language: String) -> Option<LoginBrand> {
  let response = serde_json::from_str(&response_json).ok()?;
  let brand = teamcraft_client_api::brand::BrandView::from_response(response, &server_url)?;
  Some(LoginBrand {
    display_name: brand.display_name.clone(),
    is_product: brand.is_product(),
    maybe_icon_url: brand.asset("icon", false).map(str::to_owned),
    maybe_icon_dark_url: brand.asset("icon", true).map(str::to_owned),
    maybe_logo_url: brand.asset("logo", false).map(str::to_owned),
    maybe_logo_dark_url: brand.asset("logo", true).map(str::to_owned),
    maybe_title: brand.login_title(&language).map(str::to_owned),
    maybe_text: brand.login_text(&language).map(str::to_owned),
    links: BrandLinks {
      maybe_support: brand.links.maybe_support.clone(),
      maybe_documentation: brand.links.maybe_documentation.clone(),
      maybe_privacy: brand.links.maybe_privacy.clone(),
      maybe_terms: brand.links.maybe_terms.clone(),
      maybe_imprint: brand.links.maybe_imprint.clone(),
    },
    light: brand_accent(brand.properties(false)),
    dark: brand_accent(brand.properties(true)),
    theme_policy: color_theme::AppThemePolicy::from_policy(&brand.theme_policy),
  })
}

/// The accent tokens out of the checked CSS properties of one theme.
fn brand_accent(properties: &[(String, String)]) -> BrandAccent {
  let pick = |name: &str| {
    properties
      .iter()
      .find(|(property, _)| property == name)
      .map(|(_, value)| value.clone())
  };
  BrandAccent {
    maybe_accent: pick("--accent"),
    maybe_accent_strong: pick("--accent-strong"),
    maybe_on_accent: pick("--on-accent"),
    maybe_accent_soft: pick("--accent-soft"),
  }
}

/// Whether a link from content other members control (a bookmark) may be opened: web links only.
#[uniffi::export]
pub fn is_openable_link(url: String) -> bool {
  teamcraft_client_api::links::is_openable_link(&url)
}

/// Whether sending `body` to a conversation with `member_count` members should be confirmed first
/// (`@channel`/`@here`/`@all` and more members than `confirm_over`; `0` never asks).
#[uniffi::export]
pub fn needs_channel_confirmation(body: String, member_count: u32, confirm_over: u32) -> bool {
  teamcraft_client_api::notify::needs_channel_confirmation(
    &body,
    usize::try_from(member_count).unwrap_or(usize::MAX),
    confirm_over,
  )
}

/// Whether group mentions notifying `notified_count` people should be confirmed first, with the
/// same setting as `@channel` (`confirm_over`; `0` never asks).
#[uniffi::export]
pub fn needs_group_confirmation(notified_count: u32, confirm_over: u32) -> bool {
  confirm_over != 0 && notified_count > confirm_over
}

/// The most people one message names; a group mention reaching more notifies only the first ones
/// (the confirmation says so).
#[uniffi::export]
pub fn max_mentions_per_message() -> u32 {
  u32::try_from(teamcraft_proto::DEFAULT_MAX_MENTIONS_PER_MESSAGE).unwrap_or(u32::MAX)
}

/// Where Cisco's OpenH264 for this phone is downloaded from (receiving video needs it; it can't be
/// shipped with the app, see teamcraft-media `openh264_library`). `None`: no binary for this CPU.
#[uniffi::export]
pub fn video_codec_download_url() -> Option<String> {
  OpenH264Binary::for_this_platform()
    .ok()
    .map(|binary| binary.download_url())
}

/// Uses an earlier download from `directory`; `false` if there is none (or it doesn't check out).
/// Async: it reads and hashes the library and loads it (#2184).
#[uniffi::export]
pub async fn use_installed_video_codec(directory: String) -> bool {
  blocking::off_thread("codec-load", move || {
    openh264_library::is_available()
      || OpenH264Binary::for_this_platform().is_ok_and(|binary| binary.use_installed(Path::new(&directory)))
  })
  .await
}

/// Unpacks the download from [`video_codec_download_url`] into `directory`, checks it against
/// Cisco's published hashes and uses it for calls joined from now on. Async: it unpacks, writes
/// and loads the library (#2184).
#[uniffi::export]
pub async fn install_video_codec(directory: String, compressed: Vec<u8>) -> Result<(), TeamCraftError> {
  blocking::off_thread("codec-install", move || {
    OpenH264Binary::for_this_platform()
      .and_then(|binary| binary.install(Path::new(&directory), &compressed))
      .map(drop)
      .map_err(|error| TeamCraftError::Call(error.to_string()))
  })
  .await
}

/// The platform's HTTP proxy for every connection of the core (issue #157): Android
/// `LinkProperties.httpProxy`, iOS `CFNetworkCopySystemProxySettings`. Call it at start and whenever
/// the network changes; `None` when there is none. PAC scripts aren't evaluated: pass the proxy
/// they would pick, or none.
#[uniffi::export]
pub fn set_network_proxy(maybe_proxy: Option<NetworkProxy>) {
  teamcraft_core::api::proxy::set_system_proxy(maybe_proxy.map(|proxy| SystemProxy {
    host: proxy.host,
    port: proxy.port,
    exclusions: proxy.exclusions,
  }));
}

/// The certificate authorities this device trusts (DER), for every TLS connection of the core
/// (issue #157). Android only: call at start; connections opened afterwards use them, earlier ones
/// the Mozilla roots. The app decides which CAs count (docs/operations.md, "Company proxies, TLS
/// inspection and captive portals").
#[uniffi::export]
pub fn set_trusted_certificates(der_certificates: Vec<Vec<u8>>) {
  teamcraft_core::api::set_platform_roots(der_certificates);
}

/// The app's own "Deleted user" in the user's language (`user_deleted_name`): every name the core
/// puts together shows it for a deleted account, DM titles, members and notifications included
/// (issue #1066). Call at start, in the notification extension too, and when the language changes.
#[uniffi::export]
pub fn set_deleted_user_name(name: String) {
  teamcraft_core::people_names::set_deleted_user_name(name);
}

/// Rust-only entries (tests, benchmarks): the work of the async exports on the caller's thread.
impl TeamCraft {
  /// [`Self::open`] on the caller's thread, for Rust callers that may wait.
  pub fn open_blocking(
    config: AppConfig,
    tokens: Arc<dyn TokenProvider>,
    listener: Arc<dyn EventListener>,
  ) -> Result<Arc<Self>, TeamCraftError> {
    logging::install();
    outcome(
      LifecycleStep::Open,
      Self::open_store(config, tokens, None, listener),
    )
  }
}

impl TeamCraft {
  /// [`Self::reset_store`]'s work, on the caller's thread.
  fn reset_store_now(&self) -> Result<(), TeamCraftError> {
    // Held throughout, so two resets can't run at once; `account_state` waits the moment it takes.
    let mut recovery = self.recovery.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(unreadable) = recovery.as_ref() else {
      return Err(TeamCraftError::InvalidInput(
        "the local data is readable; nothing to reset".into(),
      ));
    };
    let now_ms = SystemClock.now_ms();
    for path in unreadable.start.store_paths_to_set_aside() {
      engine::set_store_aside(&path, now_ms)?;
    }
    let spawned = engine::spawn(&unreadable.start, self.late_problem(), self.store_threads.hold());
    let threads = spawned.map_err(|error| match error {
      // A new, empty store that doesn't open: no room or no permission, not the old data.
      engine::OpenError::Unreadable(_) => {
        TeamCraftError::Storage("the new local database can't be read".into())
      },
      engine::OpenError::Failed(error) => error,
    })?;
    tracing::info!(target: logging::LIFECYCLE, step = ?LifecycleStep::ResetStore, "done");
    *self.threads.write().unwrap_or_else(PoisonError::into_inner) = EngineSlot::Open(threads);
    *recovery = None;
    Ok(())
  }

  /// The constructor's work, whose outcome [`Self::open_blocking`] logs.
  fn open_store(
    config: AppConfig,
    tokens: Arc<dyn TokenProvider>,
    maybe_device_key: Option<Arc<dyn DeviceProofKey>>,
    listener: Arc<dyn EventListener>,
  ) -> Result<Arc<Self>, TeamCraftError> {
    let network = NetworkChanges::new();
    let connection = ConnectionStatus::new();
    let id_tokens = engine::IdTokens::default();
    let running_calls = calls::RunningCalls::default();
    let command_failures = command_failures::CommandFailures::default();
    let signals = engine::SyncSignals {
      network: network.clone(),
      connection: connection.clone(),
      catch_up_focus: Default::default(),
      id_tokens: id_tokens.clone(),
      running_calls: running_calls.clone(),
      command_failures: command_failures.clone(),
    };
    // The core's threads never call the app themselves (issue #2225).
    let listener = app_changes::AppChanges::start(listener)?;
    let start = engine::EngineStart::new(config, tokens, maybe_device_key, listener, signals)?;
    let reopening = Mutex::new(start.duplicate());
    let recovery = Arc::new(Mutex::new(None));
    let store_threads = StoreThreads::new();
    let threads = match engine::spawn(&start, late_problem(recovery.clone()), store_threads.hold()) {
      Ok(threads) => EngineSlot::Open(threads),
      Err(engine::OpenError::Unreadable(problem)) => {
        *recovery.lock().unwrap_or_else(PoisonError::into_inner) = Some(StoreRecovery { problem, start });
        EngineSlot::Unreadable
      },
      Err(engine::OpenError::Failed(error)) => return Err(error),
    };
    Ok(Arc::new(Self {
      threads: RwLock::new(threads),
      store_threads,
      reopening,
      recovery,
      network,
      connection,
      id_tokens,
      activity: Mutex::default(),
      running_calls,
      command_failures,
      link: Arc::default(),
      is_foreground: std::sync::atomic::AtomicBool::new(true),
      direct_connections: tokio::sync::watch::Sender::new(true),
      meeting_lists: coalesced::Coalesced::new(),
    }))
  }

  /// Runs the sync loop in the background until `goal` or `max_wait_ms`; what is still pending.
  async fn drain(&self, max_wait_ms: u64, goal: DrainGoal) -> Result<PendingWorkItem, TeamCraftError> {
    let max_wait = Duration::from_millis(max_wait_ms);
    let answered = self
      .call(move |engine| Box::pin(engine.begin_drain(max_wait, goal)))
      .await?;
    answered
      .await
      .map_err(|_| TeamCraftError::EngineStopped)?
      .map(PendingWorkItem::from)
  }

  /// Prepares the conversation's call; one that finds no encryption group for this device yet
  /// (just added to a meeting chat, the welcome still on its way) tries again after a pause that
  /// doubles, within a bound (#1990, `teamcraft_core::call_group_wait`). Between attempts the
  /// engine syncs, so a welcome on the gateway lets the device in; each attempt also fetches
  /// waiting welcomes. Never founds a group. Cancelling the join (the app's coroutine or task)
  /// ends the wait.
  async fn prepare_call_awaiting_group(
    &self,
    conversation_id: String,
    maybe_progress: Option<Arc<dyn JoinProgress>>,
  ) -> Result<(calls::CallPreparation, calls::CallHub), TeamCraftError> {
    let clock = SystemClock;
    let mut maybe_wait: Option<CallGroupWait<'_>> = None;
    // Tells the app the wait is over however it ends: prepared, failed, or the join cancelled.
    let mut maybe_waiting: Option<AwaitingEncryption> = None;
    loop {
      let conversation_id = conversation_id.clone();
      let result = self
        .call(move |engine| {
          Box::pin(async move {
            let preparation = engine.prepare_call(&conversation_id).await?;
            Ok((preparation, engine.calls().clone()))
          })
        })
        .await;
      let Err(TeamCraftError::CallEncryptionPending(detail)) = result else {
        return result;
      };
      let wait =
        maybe_wait.get_or_insert_with(|| CallGroupWait::start(&clock, CallGroupWaitSettings::default()));
      if maybe_waiting.is_none() {
        maybe_waiting = Some(AwaitingEncryption::begin(maybe_progress.clone()));
      }
      let Some(pause) = wait.next_pause() else {
        return Err(TeamCraftError::CallEncryptionPending(detail));
      };
      teamcraft_core::platform::sleep(pause).await;
    }
  }

  /// Runs `job` on the engine thread and waits for its result.
  async fn call<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Send + 'static,
    F: for<'a> FnOnce(&'a mut Engine) -> engine::LocalFuture<'a, Result<R, TeamCraftError>> + Send + 'static,
  {
    let (job, answer) = engine::timed_job(job);
    self
      .engine_jobs()?
      .send(job)
      .map_err(|_| TeamCraftError::EngineStopped)?;
    answer.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// The app's notification for a push, opened beside the engine (issue #2441).
  async fn app_push(
    &self,
    payload: Vec<u8>,
    utc_offset_minutes: i16,
    opening: PushOpening,
  ) -> Result<PushNotification, TeamCraftError> {
    let threads = self.threads()?;
    let lane = threads.push_lane.upgrade().ok_or(TeamCraftError::EngineStopped)?;
    let notification = lane
      .notification(threads.push_jobs, payload, utc_offset_minutes, opening)
      .await?;
    Ok(self.with_device_badge(notification).await)
  }

  /// `notification` with the app icon badge the device counts (docs/unread-model.md §4.6), once
  /// the push's records are stored: the server's count ignores mutes kept only in the encrypted
  /// account data. When the device can't count (store not open, not enrolled), the badge stays as
  /// it was (`None`).
  async fn with_device_badge(&self, mut notification: PushNotification) -> PushNotification {
    let badge = match self.read_queue() {
      Ok(queue) => queue.read_sliced(|reads| reads.push_badge()).await,
      Err(error) => Err(error),
    };
    notification.maybe_badge = match badge {
      Ok(maybe_badge) => maybe_badge,
      Err(error) => {
        tracing::debug!(%error, "push badge not counted");
        None
      },
    };
    notification
  }

  /// Runs `job` on the read thread: what the local store holds, without waiting for the engine.
  async fn read<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    self.read_queue()?.read(job).await
  }

  /// Runs an action's local half on the read thread and hands the rest to the engine.
  /// A setting the store keeps, written on the actions' thread without waiting for the engine
  /// ([`ReadQueue::keep`], issue #2225).
  async fn keep_locally<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    self.read_queue()?.keep(job).await
  }

  async fn act_locally<R, F>(&self, job: F) -> Result<R, TeamCraftError>
  where
    R: Send + 'static,
    F: FnOnce(&mut Reads) -> Result<R, TeamCraftError> + Send + 'static,
  {
    self.read_queue()?.act(job).await
  }

  /// The engine's queues; none while the local store is unreadable (issue #414) or suspended
  /// (#2179).
  fn threads(&self) -> Result<EngineThreads, TeamCraftError> {
    match &*self.threads.read().unwrap_or_else(PoisonError::into_inner) {
      EngineSlot::Open(threads) => Ok(threads.clone()),
      EngineSlot::Unreadable => Err(unreadable_store()),
      EngineSlot::Suspended(_) => Err(TeamCraftError::EngineStopped),
    }
  }

  /// Opens the engine again after [`Self::suspend`], once the threads before have let go of the
  /// store: two engines on one store would each keep their own MLS state and outbox. Held under the
  /// write lock, so callers meanwhile wait for this one opening.
  fn reopen(&self) -> Result<EngineThreads, TeamCraftError> {
    let mut slot = self.threads.write().unwrap_or_else(PoisonError::into_inner);
    let closing = match &*slot {
      // Open already: never suspended, or another caller opened it meanwhile.
      EngineSlot::Open(threads) => return Ok(threads.clone()),
      EngineSlot::Unreadable => return Err(unreadable_store()),
      EngineSlot::Suspended(closing) => closing.clone(),
    };
    if closing.wait(MAX_STORE_REOPEN_WAIT) != StoreClose::Closed {
      // A job of the engine before still runs; the app tries again.
      return Err(TeamCraftError::EngineStopped);
    }
    let start = self
      .reopening
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .duplicate();
    let spawned = engine::spawn(&start, self.late_problem(), self.store_threads.hold());
    let threads = match spawned {
      Ok(threads) => threads,
      Err(engine::OpenError::Unreadable(problem)) => {
        *slot = EngineSlot::Unreadable;
        // Not under the slot's lock: `reset_store` takes the recovery's lock first.
        drop(slot);
        *self.recovery.lock().unwrap_or_else(PoisonError::into_inner) =
          Some(StoreRecovery { problem, start });
        return Err(unreadable_store());
      },
      // Stays suspended: the app tries again.
      Err(engine::OpenError::Failed(error)) => return outcome(LifecycleStep::Resume, Err(error)),
    };
    tracing::info!(target: logging::LIFECYCLE, step = ?LifecycleStep::Resume, "done");
    *slot = EngineSlot::Open(threads.clone());
    Ok(threads)
  }

  fn engine_jobs(&self) -> Result<mpsc::UnboundedSender<Job>, TeamCraftError> {
    Ok(self.threads()?.jobs)
  }

  fn read_queue(&self) -> Result<ReadQueue, TeamCraftError> {
    Ok(self.threads()?.reads)
  }

  /// A handle on the server for a request on the HTTP runtime ([`run_request`]): no engine job, so
  /// it neither waits behind the engine's queue nor holds it up.
  fn server_api(&self) -> Result<engine::Api, TeamCraftError> {
    Ok(self.threads()?.http.api())
  }

  fn late_problem(&self) -> engine::LateProblem {
    late_problem(self.recovery.clone())
  }

  /// Why the local store can't be read, while it can't.
  /// The screens' numbers of the open engine ([`Self::conversation_revision`]), without waiting:
  /// while the engine is opened again (its slot held) or stopped, an error, and the app reads.
  fn view_revisions(&self) -> Result<teamcraft_core::store::ViewRevisions, TeamCraftError> {
    let slot = self
      .threads
      .try_read()
      .map_err(|_| TeamCraftError::EngineStopped)?;
    match &*slot {
      EngineSlot::Open(threads) => Ok(threads.reads.views().clone()),
      EngineSlot::Unreadable => Err(unreadable_store()),
      EngineSlot::Suspended(_) => Err(TeamCraftError::EngineStopped),
    }
  }

  fn unreadable_problem(&self) -> Option<StoreProblem> {
    self
      .recovery
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .map(|recovery| recovery.problem)
  }
}

impl Drop for TeamCraft {
  /// Closes the engine's queues and waits until its threads let go of the local store: SQLCipher
  /// tears down its global state when the process exits, under a thread still closing its
  /// connection (#1980, store_threads.rs).
  fn drop(&mut self) {
    // Decrypted pictures leave memory with the account they belong to.
    teamcraft_core::thumbnail_shelf::clear();
    drop(std::mem::replace(
      self.threads.get_mut().unwrap_or_else(PoisonError::into_inner),
      EngineSlot::Unreadable,
    ));
    self.store_threads.wait_until_closed(MAX_STORE_CLOSE_WAIT);
  }
}

/// Why a call can't reach the engine while the local store is unreadable.
fn unreadable_store() -> TeamCraftError {
  TeamCraftError::Storage("the local data can't be read; set this device up again".into())
}

/// Tells the handle that the client found the store unreadable after the app could already read.
fn late_problem(recovery: Arc<Mutex<Option<StoreRecovery>>>) -> engine::LateProblem {
  Box::new(move |problem, start, close_store| {
    // Held while the store closes: whoever asks meanwhile waits and hears of the problem, not of a
    // stopped thread, and no reset can start on a store that is still open.
    let mut recovery = recovery.lock().unwrap_or_else(PoisonError::into_inner);
    close_store();
    *recovery = Some(StoreRecovery { problem, start });
  })
}

#[cfg(test)]
mod tests {
  use teamcraft_core::store::{LocalStore as _, StaticKeySource, Table};

  use crate::store_kind::Backend as AppStore;
  use teamcraft_crypto::secret::SymmetricKey;

  use super::*;

  const ACCOUNT: &str = "alice";
  const KEY: [u8; 32] = [7; 32];

  /// #1994: the app hears that a join waits for the call's encryption, and that the wait is over
  /// however it ended (prepared, failed, cancelled: the guard is dropped).
  #[test]
  fn the_app_hears_when_the_wait_for_the_encryption_begins_and_ends() {
    #[derive(Default)]
    struct Heard(std::sync::Mutex<Vec<bool>>);
    impl JoinProgress for Heard {
      fn on_awaiting_encryption(&self, is_awaiting: bool) {
        self.0.lock().unwrap().push(is_awaiting);
      }
    }
    let heard = Arc::new(Heard::default());
    let waiting = AwaitingEncryption::begin(Some(heard.clone()));
    assert_eq!(*heard.0.lock().unwrap(), vec![true]);
    drop(waiting);
    assert_eq!(*heard.0.lock().unwrap(), vec![true, false]);
    // No listener: nothing to tell.
    drop(AwaitingEncryption::begin(None));
  }

  /// #1105: the apps get the core's leave rules and link, not their own copies.
  mod entry_menu {
    use super::*;

    #[test]
    fn the_leave_rule_reaches_the_apps_unchanged() {
      use teamcraft_client_api::entry_rules::LeaveChoice as Rule;

      assert_eq!(LeaveChoice::from(Rule::Hidden), LeaveChoice::Hidden);
      assert_eq!(LeaveChoice::from(Rule::Allowed), LeaveChoice::Allowed);
      assert_eq!(LeaveChoice::from(Rule::LastAdmin), LeaveChoice::LastAdmin);
      assert_eq!(LeaveChoice::from(Rule::LastMember), LeaveChoice::LastMember);
    }

    #[test]
    fn a_link_needs_a_web_origin_and_a_valid_id() {
      assert_eq!(
        conversation_link("https://chat.example.com/".into(), "42".into()).as_deref(),
        Some("https://chat.example.com/c/42")
      );
      assert_eq!(conversation_link("tauri://localhost".into(), "42".into()), None);
      assert_eq!(
        conversation_link("https://chat.example.com".into(), "x".into()),
        None
      );
    }

    #[tokio::test]
    async fn an_account_that_is_not_enrolled_has_no_menu() {
      let directory = TestDir::new("menu-not-enrolled");
      let core = open(&directory, KEY).unwrap();
      assert!(core.conversation_leave_choice("1".into()).await.is_err());
      assert!(core.space_menu("1".into()).await.is_err());
      assert!(core.leave_space("1".into()).await.is_err());
    }
  }

  /// Issue #414: data this version can't read is an account state with a way out, not an error.
  mod store_recovery {
    use super::*;

    #[tokio::test]
    async fn a_damaged_store_is_reported_then_set_aside_for_a_new_one() {
      let directory = TestDir::new("damaged");
      std::fs::write(directory.store(), b"not a database").unwrap();

      let core = open(&directory, KEY).unwrap();
      assert_eq!(
        core.account_state().await.unwrap(),
        AccountState::StoreUnreadable {
          problem: StoreProblem::Damaged
        }
      );
      assert!(matches!(
        core.mention_settings().await,
        Err(TeamCraftError::Storage(_))
      ));

      core.clone().reset_store().await.unwrap();
      // The engine runs on a new, readable store.
      assert!(core.mention_settings().await.is_ok());
      // Kept as it was, beside the new database (its log, if any, goes along: engine tests).
      let kept = directory.files_containing(".unreadable-");
      assert_eq!(kept.len(), 1, "{kept:?}");
      let store_name = directory
        .store()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
      assert!(
        kept[0]
          .to_string_lossy()
          .contains(&format!("{store_name}.unreadable-")),
        "{kept:?}"
      );
      assert_eq!(std::fs::read(&kept[0]).unwrap(), b"not a database");
      assert!(directory.store().exists());
      // A readable store is never reset.
      assert!(matches!(
        core.clone().reset_store().await,
        Err(TeamCraftError::InvalidInput(_))
      ));
      assert_eq!(directory.files_containing(".unreadable-").len(), 1);
    }

    #[tokio::test]
    async fn a_store_its_key_does_not_open_is_damaged() {
      let directory = TestDir::new("wrong-key");
      let store = AppStore::open(
        &directory.store(),
        &crate::store_kind::key_source(SymmetricKey::from_bytes([1; 32])),
      )
      .unwrap();
      store.put(Table::Users, "1", b"someone").unwrap();
      drop(store);

      let core = open(&directory, [2; 32]).unwrap();
      assert_eq!(
        core.account_state().await.unwrap(),
        AccountState::StoreUnreadable {
          problem: StoreProblem::Damaged
        }
      );
    }

    #[tokio::test]
    async fn the_apps_open_reset_and_resume_without_waiting_on_their_thread() {
      // #2184: the exports the apps call are async and do the waiting on a thread of their own.
      let directory = TestDir::new("async-open");
      std::fs::write(directory.store(), b"not a database").unwrap();
      let core = TeamCraft::open(
        config(&directory, KEY.to_vec()),
        Arc::new(NoTokens),
        Arc::new(Quiet),
      )
      .await
      .unwrap();
      assert!(matches!(
        core.account_state().await.unwrap(),
        AccountState::StoreUnreadable { .. }
      ));
      core.clone().reset_store().await.unwrap();
      assert!(core.mention_settings().await.is_ok());
      assert_eq!(core.suspend(), StoreSuspension::Closed);
      core.clone().resume().await.unwrap();
      assert!(core.mention_settings().await.is_ok());
    }

    #[tokio::test]
    async fn a_readable_store_opens_and_is_never_reset() {
      let directory = TestDir::new("readable");
      let core = open(&directory, KEY).unwrap();
      assert!(core.mention_settings().await.is_ok());
      assert!(matches!(
        core.clone().reset_store().await,
        Err(TeamCraftError::InvalidInput(_))
      ));
      assert!(directory.store().exists());
      assert!(directory.files_containing(".unreadable-").is_empty());
    }

    #[tokio::test]
    async fn sign_out_still_deletes_the_plaintext_files_of_an_unreadable_store() {
      let directory = TestDir::new("plaintext");
      std::fs::write(directory.store(), b"not a database").unwrap();
      let downloads = directory.path().join("downloads").join(ACCOUNT);
      let staged = directory.path().join("outgoing").join(ACCOUNT);
      for folder in [&downloads, &staged] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("picture.jpg"), b"plaintext").unwrap();
      }
      let core = open(&directory, KEY).unwrap();

      core.delete_plaintext_files().await.unwrap();

      assert!(!downloads.exists());
      assert!(!staged.exists());
    }

    #[test]
    fn a_bad_key_or_account_name_is_still_refused() {
      let directory = TestDir::new("refused");
      assert!(matches!(
        open(&directory, [0; 31]),
        Err(TeamCraftError::InvalidInput(_))
      ));
      let config = AppConfig {
        account: "../bob".into(),
        ..config(&directory, KEY.to_vec())
      };
      assert!(matches!(
        TeamCraft::open_blocking(config, Arc::new(NoTokens), Arc::new(Quiet)),
        Err(TeamCraftError::InvalidInput(_))
      ));
    }
  }

  /// #2179: the store closes, every connection to it, while the iOS app is suspended, and opens
  /// again with what it held.
  mod suspension {
    use super::*;

    #[tokio::test]
    async fn closes_every_connection_and_opens_again_with_what_was_saved() {
      let directory = TestDir::new("suspend");
      let core = open(&directory, KEY).unwrap();
      let settings = MentionSettings {
        is_first_name_mention: true,
        do_channel_mentions_notify: false,
        keywords: vec!["release".into()],
      };
      core.set_mention_settings(settings.clone()).await.unwrap();
      assert!(!directory.files_containing("-shm").is_empty());

      assert_eq!(core.suspend(), StoreSuspension::Closed);
      // The last connection checkpoints the log and removes it and its shared memory, on which
      // an open connection keeps a lock: nothing of the store is held any more.
      assert!(directory.files_containing("-shm").is_empty());
      assert!(directory.files_containing("-wal").is_empty());
      assert_eq!(core.suspend(), StoreSuspension::Closed);

      core.clone().resume().await.unwrap();
      assert_eq!(core.mention_settings().await.unwrap(), settings);
      assert!(!directory.files_containing("-shm").is_empty());
    }

    /// Issue #2542: a job still running on the store when the wait runs out keeps its connection;
    /// suspend says so, and the store is closed once the job ends, with nothing of it left.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_still_running_closes_the_store_once_it_ends() {
      let directory = TestDir::new("suspend-held");
      let core = open(&directory, KEY).unwrap();
      let (started, has_started) = std::sync::mpsc::channel();
      let (release, released) = std::sync::mpsc::channel::<()>();
      let job = tokio::spawn({
        let core = core.clone();
        async move {
          core
            .read(move |_reads: &mut Reads| {
              started.send(()).unwrap();
              // Holds the read thread, and its connection, until the test lets it go.
              let _ = released.recv();
              Ok(())
            })
            .await
        }
      });
      has_started.recv().unwrap();

      assert_eq!(core.suspend(), StoreSuspension::StillClosing);
      assert!(
        !directory.files_containing("-shm").is_empty(),
        "the job holds the store"
      );
      assert!(matches!(
        core.mention_settings().await,
        Err(TeamCraftError::EngineStopped)
      ));
      drop(release);
      job.await.unwrap().unwrap();
      assert_eq!(core.suspend(), StoreSuspension::Closed);
      assert!(directory.files_containing("-shm").is_empty());
      assert!(directory.files_containing("-wal").is_empty());

      core.clone().resume().await.unwrap();
      assert!(core.pending_work().await.unwrap().is_empty);
    }

    #[tokio::test]
    async fn calls_are_refused_until_resumed_and_never_open_the_store() {
      let directory = TestDir::new("suspend-refused");
      let core = open(&directory, KEY).unwrap();
      assert_eq!(core.suspend(), StoreSuspension::Closed);
      assert!(matches!(
        core.mention_settings().await,
        Err(TeamCraftError::EngineStopped)
      ));
      assert!(directory.files_containing("-shm").is_empty());

      core.clone().resume().await.unwrap();
      core.clone().resume().await.unwrap();
      assert!(core.pending_work().await.unwrap().is_empty);
      // And closes again.
      assert_eq!(core.suspend(), StoreSuspension::Closed);
      assert!(directory.files_containing("-shm").is_empty());
    }

    #[tokio::test]
    async fn an_unreadable_store_has_nothing_to_close() {
      let directory = TestDir::new("suspend-unreadable");
      std::fs::write(directory.store(), b"not a database").unwrap();
      let core = open(&directory, KEY).unwrap();
      assert_eq!(core.suspend(), StoreSuspension::NothingOpen);
      assert_eq!(
        core.account_state().await.unwrap(),
        AccountState::StoreUnreadable {
          problem: StoreProblem::Damaged
        }
      );
    }
  }

  /// Issue #415: reading the account state drops the key pair of a setup given up on, but not
  /// while a link runs on this device.
  /// Store plans S3, S4 (docs/unread-model.md §9): the store an earlier version left moves to
  /// SQLCipher when the app opens it, once.
  mod store_move {
    use std::sync::Mutex as StdMutex;

    use tokio::sync::Mutex as AsyncMutex;

    use teamcraft_core::api::fake::FakeServer;
    use teamcraft_core::store::SealedSqliteStore;
    use teamcraft_core::{ClientSettings, EnrollmentOptions, EnrollmentSecret, PendingEnrollment};
    use teamcraft_crypto::backup::Argon2Settings;
    use teamcraft_crypto::secret::SecretBytes;

    use super::*;

    /// The move's listener is the process's: tests that move run one at a time.
    pub(super) static MOVES: AsyncMutex<()> = AsyncMutex::const_new(());

    /// Notes, at each step of a move, whether the lock file is at `lock` and whether one is
    /// beside the store.
    struct LockSeen {
      lock: PathBuf,
      beside: PathBuf,
      held: StdMutex<Vec<(bool, bool)>>,
    }

    impl StoreMoveListener for LockSeen {
      fn on_store_move(&self, state: StoreMoveState) {
        if matches!(state, StoreMoveState::Moving { .. }) {
          self
            .held
            .lock()
            .unwrap()
            .push((self.lock.exists(), self.beside.exists()));
        }
      }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_old_store_moves_once_and_its_file_goes() {
      let _moves = MOVES.lock().await;
      let directory = TestDir::new("move-once");
      enroll_sealed(&directory).await;
      let told = Arc::new(Told::default());
      set_store_move_listener(Some(told.clone()));

      let core = open(&directory, KEY).unwrap();

      assert!(matches!(
        core.account_state().await.unwrap(),
        AccountState::Ready { .. }
      ));
      assert!(directory.store().exists());
      assert!(
        !directory.old_store().exists(),
        "removed once the new store opened"
      );
      let seen = told.take();
      assert_eq!(
        seen.first(),
        Some(&StoreMoveState::Moving { percent: 0 }),
        "{seen:?}"
      );
      assert_eq!(
        &seen[seen.len() - 2..],
        &[StoreMoveState::Moving { percent: 95 }, StoreMoveState::Done],
        "{seen:?}"
      );
      drop(core);
      let reopened = open(&directory, KEY).unwrap();
      assert!(matches!(
        reopened.account_state().await.unwrap(),
        AccountState::Ready { .. }
      ));
      assert!(told.take().is_empty(), "nothing moves the second time");
      set_store_move_listener(None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_old_store_its_key_does_not_open_stays_until_set_aside() {
      let _moves = MOVES.lock().await;
      let directory = TestDir::new("move-wrong-key");
      enroll_sealed(&directory).await;
      let before = std::fs::read(directory.old_store()).unwrap();

      let core = open(&directory, [2; 32]).unwrap();

      assert_eq!(
        core.account_state().await.unwrap(),
        AccountState::StoreUnreadable {
          problem: StoreProblem::Damaged
        }
      );
      assert_eq!(std::fs::read(directory.old_store()).unwrap(), before);
      assert!(!directory.store().exists());
      core.clone().reset_store().await.unwrap();
      assert!(core.mention_settings().await.is_ok());
      let kept = directory.files_containing(".unreadable-");
      assert_eq!(kept.len(), 1, "{kept:?}");
      assert_eq!(std::fs::read(&kept[0]).unwrap(), before);
      assert!(!directory.old_store().exists());
    }

    /// e2ee.md §9.2: on iOS the moved store keeps SQLite's header in plaintext (#2528); Android
    /// keeps SQLCipher's own, which looks like random bytes.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_moved_store_shows_sqlites_header_only_where_ios_needs_it() {
      let _moves = MOVES.lock().await;
      let directory = TestDir::new("move-header");
      enroll_sealed(&directory).await;

      drop(open(&directory, KEY).unwrap());

      let raw = std::fs::read(directory.store()).unwrap();
      assert_eq!(
        raw.starts_with(b"SQLite format 3\0"),
        cfg!(any(target_os = "ios", feature = "ios-store"))
      );
    }

    /// #2528: on iOS the move lock is no file in the shared container beside the store (it is no
    /// database, and a suspended app holding it there is killed), but in the app's own; the move
    /// holds it there and the open removes it. Android keeps it beside the store.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_move_lock_lives_in_the_apps_own_container_on_ios() {
      let _moves = MOVES.lock().await;
      let directory = TestDir::new("move-lock");
      let lock = crate::store_kind::move_lock_path(directory.path(), ACCOUNT).unwrap();
      let is_ios = cfg!(any(target_os = "ios", feature = "ios-store"));
      assert_eq!(!lock.starts_with(directory.path()), is_ios, "{lock:?}");
      enroll_sealed(&directory).await;
      let seen = Arc::new(LockSeen {
        lock: lock.clone(),
        beside: teamcraft_core::store::sealed_move::move_lock_beside(&directory.store()),
        held: StdMutex::new(Vec::new()),
      });
      set_store_move_listener(Some(seen.clone()));

      drop(open(&directory, KEY).unwrap());
      set_store_move_listener(None);

      let held = std::mem::take(&mut *seen.held.lock().unwrap());
      assert!(!held.is_empty());
      assert!(
        held.iter().all(|&(at_lock, beside)| at_lock && beside != is_ios),
        "{held:?}"
      );
      assert!(!lock.exists(), "removed once the store opened");
    }

    /// The iOS app pauses moves in the background (#2528): a store that still has to move doesn't
    /// open, and opens once the pause is lifted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_paused_move_waits_and_the_store_opens_once_it_may_move() {
      let _moves = MOVES.lock().await;
      let directory = TestDir::new("move-paused");
      enroll_sealed(&directory).await;
      let before = std::fs::read(directory.old_store()).unwrap();
      set_store_moves_paused(true);

      let refused = open(&directory, KEY);

      set_store_moves_paused(false);
      assert!(
        matches!(refused, Err(TeamCraftError::Storage(_))),
        "never unreadable"
      );
      assert_eq!(std::fs::read(directory.old_store()).unwrap(), before);
      assert!(!directory.store().exists());
      let core = open(&directory, KEY).unwrap();
      assert!(matches!(
        core.account_state().await.unwrap(),
        AccountState::Ready { .. }
      ));
      assert!(!directory.old_store().exists());
    }

    /// A paused move leaves a store that needs none alone: it opens as ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pause_keeps_no_moved_store_from_opening() {
      let _moves = MOVES.lock().await;
      let directory = TestDir::new("move-paused-after");
      enroll_sealed(&directory).await;
      drop(open(&directory, KEY).unwrap());
      set_store_moves_paused(true);

      let opened = open(&directory, KEY);

      set_store_moves_paused(false);
      assert!(matches!(
        opened.unwrap().account_state().await.unwrap(),
        AccountState::Ready { .. }
      ));
    }

    /// The move's progress as the app heard it.
    #[derive(Default)]
    struct Told(StdMutex<Vec<StoreMoveState>>);

    impl Told {
      fn take(&self) -> Vec<StoreMoveState> {
        std::mem::take(&mut *self.0.lock().unwrap())
      }
    }

    impl StoreMoveListener for Told {
      fn on_store_move(&self, state: StoreMoveState) {
        self.0.lock().unwrap().push(state);
      }
    }

    /// An account enrolled on the sealed store, as the Android app left it before SQLCipher.
    async fn enroll_sealed(directory: &TestDir) {
      let store = SealedSqliteStore::open(
        &directory.old_store(),
        &StaticKeySource::new(SymmetricKey::from_bytes(KEY)),
      )
      .unwrap();
      let client = PendingEnrollment::new()
        .complete(
          FakeServer::new().add_user("Alice"),
          Arc::new(store),
          Box::new(SystemClock),
          ClientSettings::default(),
          EnrollmentOptions {
            device_name: "phone".into(),
            secret: EnrollmentSecret::Passphrase(SecretBytes::new(b"passphrase".to_vec())),
            argon2: Argon2Settings {
              memory_kib: 1024,
              iterations: 1,
              parallelism: 1,
            },
            maybe_attestation: None,
          },
        )
        .await
        .unwrap();
      drop(client);
    }
  }

  mod abandoned_setup {
    use teamcraft_core::records::{self, PendingDevice};
    use teamcraft_crypto::identity::DeviceKeyPair;
    use teamcraft_proto::{Id as _, Snowflake};

    use super::*;

    #[tokio::test]
    async fn is_dropped_when_the_state_is_read_unless_a_link_runs() {
      let directory = TestDir::new("abandoned");
      let store = AppStore::open(
        &directory.store(),
        &crate::store_kind::key_source(SymmetricKey::from_bytes(KEY)),
      )
      .unwrap();
      let user = teamcraft_proto::UserId::from_snowflake(Snowflake::new(5).unwrap());
      let pending = PendingDevice {
        user_id: user,
        identity_public_key: [1; 32],
        device: DeviceKeyPair::generate(
          teamcraft_crypto::ids::UserId::new(5),
          teamcraft_crypto::ids::DeviceId::new(0),
          &mut rand_core::OsRng,
        ),
      };
      // Stored long before the expiry ran out.
      records::save_pending_device(&store, &pending, 0).unwrap();
      drop(store);

      let core = open(&directory, KEY).unwrap();
      core
        .start_device_link("Phone".into(), LinkPlatform::Android)
        .await
        .unwrap();
      // Signed out here: the state can't be read from the server, but the check ran before.
      assert!(core.account_state().await.is_err());
      assert!(has_pending_device(&directory), "kept while the link runs");
      drop(core);

      let core = open(&directory, KEY).unwrap();
      assert!(core.account_state().await.is_err());
      assert!(
        !has_pending_device(&directory),
        "dropped; its device is revoked once signed in"
      );
    }

    fn has_pending_device(directory: &TestDir) -> bool {
      let store = AppStore::open(
        &directory.store(),
        &crate::store_kind::key_source(SymmetricKey::from_bytes(KEY)),
      )
      .unwrap();
      store.get(Table::Account, "pending_device").unwrap().is_some()
    }
  }

  /// What the app reads and does locally doesn't wait for the engine thread, and a token refresh
  /// holds neither. Nothing here sleeps: each step waits for the signal of the one before.
  mod read_thread {
    use std::sync::mpsc;

    use teamcraft_core::api::fake::FakeServer;
    use teamcraft_core::{ClientSettings, EnrollmentOptions, EnrollmentSecret, PendingEnrollment};
    use teamcraft_crypto::backup::Argon2Settings;
    use teamcraft_crypto::secret::SecretBytes;

    use super::*;

    const UNREACHABLE_SERVER: &str = "http://127.0.0.1:9";
    const CONVERSATION: &str = "42";

    /// The bodies of the conversation's newest messages, as the apps read the feed.
    async fn tail_bodies(core: &TeamCraft) -> Vec<String> {
      let json = core.message_tail(CONVERSATION.into(), None, 0, 10).await.unwrap();
      let tail: teamcraft_client_api::remote::MessageTail = serde_json::from_str(&json).unwrap();
      tail.messages.into_iter().map(|message| message.body).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reads_answer_while_the_engine_thread_is_held() {
      let directory = TestDir::new("held-reads");
      enroll(&directory).await;
      let core = open_with(&directory, Arc::new(NoTokens), Arc::new(Quiet));
      let held = hold_engine(&core);

      assert!(matches!(
        core.account_state().await.unwrap(),
        AccountState::Ready { .. }
      ));
      assert!(core.conversations().await.unwrap().is_empty());
      assert!(!core.snapshot().await.unwrap().is_empty());
      assert!(tail_bodies(&core).await.is_empty());
      assert!(core.join_requests().await.unwrap().is_empty());

      held.release().await;
    }

    /// Issue #2354: the engine held by a sync loop that waits on a dead connection; a read marker
    /// answers anyway.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_read_marker_answers_while_the_engine_thread_is_held() {
      let directory = TestDir::new("held-mark-read");
      enroll(&directory).await;
      let core = open_with(&directory, Arc::new(NoTokens), Arc::new(Quiet));
      let held = hold_engine(&core);

      let answered = tokio::time::timeout(Duration::from_secs(10), async {
        core.mark_read(CONVERSATION.into()).await.unwrap();
        core
          .mark_read_notified(CONVERSATION.into(), "42".into())
          .await
          .unwrap();
      })
      .await;
      assert!(answered.is_ok(), "the actions waited for the engine");

      held.release().await;
    }

    /// Issue #2401: the server holds every request of the meeting watch, the meetings screen and
    /// the plain requests unanswered (a slow network); the engine answers meanwhile, as `start`,
    /// `stop` and every action need it to.
    #[tokio::test(flavor = "multi_thread")]
    async fn meeting_requests_leave_the_engine_free_while_the_server_is_slow() {
      let directory = TestDir::new("slow-meetings");
      enroll(&directory).await;
      let (server_url, mut requests) = silent_server().await;
      let config = AppConfig {
        server_url,
        ..config(&directory, KEY.to_vec())
      };
      let core = TeamCraft::open_blocking(config, Arc::new(SomeToken), Arc::new(Quiet)).unwrap();

      let pending = [
        tokio::spawn({
          let core = core.clone();
          async move { core.meeting_watch().await.map(drop) }
        }),
        tokio::spawn({
          let core = core.clone();
          async move { core.mark_admitter().await }
        }),
        tokio::spawn({
          let core = core.clone();
          async move { core.api_request("GET".into(), "/me".into(), None).await.map(drop) }
        }),
      ];
      let mut seen = Vec::new();
      let all_sent = tokio::time::timeout(Duration::from_secs(20), async {
        while seen.len() < pending.len() {
          seen.push(requests.recv().await.unwrap());
        }
      })
      .await;
      assert!(all_sent.is_ok(), "the requests went out: {seen:?}");
      assert!(seen.iter().any(|line| line.starts_with("GET /api/v1/meetings?")));
      assert!(
        seen
          .iter()
          .any(|line| line.starts_with("PUT /api/v1/meetings/admitter "))
      );

      let answered = tokio::time::timeout(
        Duration::from_secs(10),
        core.call(|_| Box::pin(async { Ok::<_, TeamCraftError>(()) })),
      )
      .await;
      assert!(matches!(answered, Ok(Ok(()))), "the engine waited for the server");
      assert!(
        pending.iter().all(|task| !task.is_finished()),
        "still waiting for the server"
      );
      for task in pending {
        task.abort();
      }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_answers_before_the_engine_thread_is_free() {
      let directory = TestDir::new("held-send");
      enroll(&directory).await;
      let (changed, changes) = mpsc::channel();
      let core = open_with(&directory, Arc::new(NoTokens), Arc::new(Changes(changed)));
      let held = hold_engine(&core);

      // Issue #2530: the composer waited for the engine, behind the sync loop or the client's
      // opening; the send answers once the message is in the outbox.
      core
        .send_message(CONVERSATION.into(), None, "hello".into())
        .await
        .unwrap();
      changes.recv().unwrap();
      assert_eq!(tail_bodies(&core).await, ["hello"], "written locally already");

      held.release().await;
    }

    /// Issue #1876: the chat list's lines are the feed's messages with their authors, in one read;
    /// a bad ID costs only its own line.
    #[tokio::test(flavor = "multi_thread")]
    async fn chat_previews_name_their_authors() {
      let directory = TestDir::new("chat-previews");
      enroll(&directory).await;
      let core = open_with(&directory, Arc::new(NoTokens), Arc::new(Quiet));
      core
        .send_message(CONVERSATION.into(), None, "hello".into())
        .await
        .unwrap();

      let json = core
        .chat_previews(vec!["not an id".into(), CONVERSATION.into(), "43".into()])
        .await
        .unwrap();
      let previews: teamcraft_client_api::remote::ChatPreviews = serde_json::from_str(&json).unwrap();
      let [message] = previews.messages.as_slice() else {
        panic!("one line: {json}");
      };
      assert_eq!(message.body, "hello");
      assert_eq!(message.conversation.to_string(), CONVERSATION);
      assert_eq!(
        previews
          .authors
          .iter()
          .map(|author| author.id)
          .collect::<Vec<_>>(),
        [message.author],
        "the user, who wrote it"
      );

      let json = core.search(String::new()).await.unwrap();
      let results: teamcraft_client_api::remote::NamedSearchResults = serde_json::from_str(&json).unwrap();
      assert!(results.results.hits.is_empty() && results.authors.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_token_refresh_holds_neither_reads_nor_the_engine() {
      let directory = TestDir::new("token-refresh");
      enroll(&directory).await;
      let (entered, in_refresh) = mpsc::channel();
      let (finish, finished) = mpsc::channel::<()>();
      let tokens = Arc::new(BlockedTokens {
        entered,
        finished: Mutex::new(finished),
      });
      let core = open_with(&directory, tokens, Arc::new(Quiet));
      // A task on the engine thread, standing in for the sync loop. A job couldn't show this: jobs
      // run one after another, so the next one waits for the request's.
      let (wake, woken) = tokio::sync::oneshot::channel::<()>();
      let (ran, engine_ran) = tokio::sync::oneshot::channel::<()>();
      core
        .call(move |_| {
          Box::pin(async move {
            tokio::task::spawn_local(async move {
              let _ = woken.await;
              let _ = ran.send(());
            });
            Ok(())
          })
        })
        .await
        .unwrap();

      let request = {
        let core = core.clone();
        tokio::spawn(async move { core.api_request("GET".into(), "/me".into(), None).await })
      };
      in_refresh.recv().unwrap();
      assert!(core.conversations().await.is_ok(), "the read thread answers");
      wake.send(()).unwrap();
      engine_ran
        .await
        .expect("the engine thread runs during the refresh");

      // Ends every refresh: the sync loop may have asked for a token as well.
      drop(finish);
      assert!(matches!(request.await.unwrap(), Err(TeamCraftError::Network(_))));
    }

    /// A segment prefetch waiting for its download (issue #1634) holds neither the engine's jobs,
    /// nor its client (the sync loop keeps it), nor the store: before, it took the client and held
    /// the engine thread for the whole run.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_segment_prefetch_holds_neither_the_jobs_nor_the_client_nor_the_store() {
      let directory = TestDir::new("prefetch-beside");
      enroll(&directory).await;
      announce_segment(&directory);
      let (entered, in_download) = mpsc::channel();
      let (finish, finished) = mpsc::channel::<()>();
      let tokens = Arc::new(BlockedTokens {
        entered,
        finished: Mutex::new(finished),
      });
      let core = open_with(&directory, tokens, Arc::new(Quiet));

      let prefetch = {
        let core = core.clone();
        tokio::spawn(async move { core.prefetch_search_segments(u64::MAX).await })
      };
      in_download.recv().unwrap();
      let has_client = core
        .call(|engine| Box::pin(async move { Ok(!matches!(engine.client, engine::ClientSlot::Missing)) }))
        .await
        .unwrap();
      assert!(has_client, "the client stays where the sync loop needs it");
      core
        .set_segment_prefetch(SegmentPrefetchMode::Always)
        .await
        .expect("a job writes to the store meanwhile");
      assert!(core.conversations().await.is_ok(), "the read thread answers");
      assert_eq!(
        core.segment_prefetch().await.unwrap(),
        SegmentPrefetchMode::Always
      );
      assert!(!prefetch.is_finished(), "still downloading");

      drop(finish);
      // The server is unreachable: the download fails, and nothing was stored.
      assert!(matches!(prefetch.await.unwrap(), Err(TeamCraftError::Network(_))));
    }

    /// Issue #1758: the first chat list after a start is the one the last pass kept, one record,
    /// and the pass that follows once the read thread is idle tells the app the list changed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_shows_the_kept_chat_list_first_and_tells_when_it_changed() {
      let directory = TestDir::new("kept-chat-list");
      enroll(&directory).await;
      put_direct_message(&directory, 1, "Sam Doe");
      let core = open_with(&directory, Arc::new(NoTokens), Arc::new(Quiet));
      assert_eq!(names(&core.conversations().await.unwrap()), ["Sam Doe"]);
      // A pass keeps its list only while the write lock is free; the client opens meanwhile.
      while kept_chat_list(&directory).is_none() {
        assert_eq!(names(&core.conversations().await.unwrap()), ["Sam Doe"]);
      }
      drop(core);
      // Written after the last pass, as a sync does before the app is closed.
      put_direct_message(&directory, 2, "Kim Roe");

      let (changed, changes) = mpsc::channel();
      let core = open_with(&directory, Arc::new(NoTokens), Arc::new(Changes(changed)));
      assert_eq!(
        names(&core.conversations().await.unwrap()),
        ["Sam Doe"],
        "the kept list, before any pass"
      );
      changes
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the pass after the start tells the app");
      assert_eq!(
        names(&core.conversations().await.unwrap()),
        ["Sam Doe", "Kim Roe"]
      );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_only_the_client_finds_unreadable_leads_to_the_recovery() {
      let directory = TestDir::new("late-problem");
      enroll(&directory).await;
      damage_sync_state(&directory);
      let (changed, changes) = mpsc::channel();
      let core = open_with(&directory, Arc::new(NoTokens), Arc::new(Changes(changed)));

      // The app may have read meanwhile; the change says the client gave up.
      changes.recv().unwrap();
      assert!(matches!(
        core.account_state().await.unwrap(),
        AccountState::StoreUnreadable { .. }
      ));

      core.clone().reset_store().await.unwrap();
      assert!(core.mention_settings().await.is_ok());
      assert_eq!(directory.files_containing(".unreadable-").len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_notification_extension_hears_of_an_unreadable_store_when_it_opens() {
      let directory = TestDir::new("extension");
      enroll(&directory).await;
      damage_sync_state(&directory);
      let config = AppConfig {
        is_memory_constrained: true,
        ..config(&directory, KEY.to_vec())
      };
      let core = TeamCraft::open_blocking(config, Arc::new(NoTokens), Arc::new(Quiet)).unwrap();
      assert!(matches!(
        core.account_state().await.unwrap(),
        AccountState::StoreUnreadable { .. }
      ));
    }

    /// Issue #1198: a store of an old layout is not the extension's to migrate. It fails to open,
    /// so the push shows the generic text, it stays as it was, and the app opens it as ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_notification_extension_leaves_an_old_store_to_the_app() {
      const FIXTURE_KEY: [u8; 32] = [0x5a; 32];
      let _moves = super::store_move::MOVES.lock().await;
      let directory = TestDir::new("old-layout");
      std::fs::copy(
        concat!(
          env!("CARGO_MANIFEST_DIR"),
          "/../teamcraft-core/tests/fixtures/store/v1.0.2-sealed.db"
        ),
        directory.old_store(),
      )
      .unwrap();
      let before = std::fs::read(directory.old_store()).unwrap();
      let extension = AppConfig {
        is_memory_constrained: true,
        ..config(&directory, FIXTURE_KEY.to_vec())
      };

      let refused = TeamCraft::open_blocking(extension, Arc::new(NoTokens), Arc::new(Quiet));

      assert!(matches!(refused, Err(TeamCraftError::Storage(_))));
      assert_eq!(std::fs::read(directory.old_store()).unwrap(), before);
      let app = TeamCraft::open_blocking(
        config(&directory, FIXTURE_KEY.to_vec()),
        Arc::new(NoTokens),
        Arc::new(Quiet),
      )
      .unwrap();
      assert!(matches!(
        app.account_state().await.unwrap(),
        AccountState::Ready { .. }
      ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn repeated_snapshots_agree() {
      let directory = TestDir::new("snapshots");
      enroll(&directory).await;
      let core = open_with(&directory, Arc::new(NoTokens), Arc::new(Quiet));
      let first = core.snapshot().await.unwrap();
      assert_eq!(core.snapshot().await.unwrap(), first);
    }

    /// The engine thread busy with a job until [`Held::release`].
    struct Held {
      release: mpsc::Sender<()>,
      job: tokio::task::JoinHandle<Result<(), TeamCraftError>>,
    }

    impl Held {
      async fn release(self) {
        self.release.send(()).unwrap();
        self.job.await.unwrap().unwrap();
      }
    }

    fn hold_engine(core: &Arc<TeamCraft>) -> Held {
      let (entered, inside) = mpsc::channel();
      let (release, released) = mpsc::channel::<()>();
      let job = {
        let core = core.clone();
        tokio::spawn(async move {
          core
            .call(move |_| {
              Box::pin(async move {
                entered.send(()).unwrap();
                released.recv().unwrap();
                Ok(())
              })
            })
            .await
        })
      };
      inside.recv().unwrap();
      Held { release, job }
    }

    async fn enroll(directory: &TestDir) {
      let store = AppStore::open(
        &directory.store(),
        &crate::store_kind::key_source(SymmetricKey::from_bytes(KEY)),
      )
      .unwrap();
      let client = PendingEnrollment::new()
        .complete(
          FakeServer::new().add_user("Alice"),
          Arc::new(store),
          Box::new(SystemClock),
          ClientSettings::default(),
          EnrollmentOptions {
            device_name: "phone".into(),
            secret: EnrollmentSecret::Passphrase(SecretBytes::new(b"passphrase".to_vec())),
            argon2: Argon2Settings {
              memory_kib: 1024,
              iterations: 1,
              parallelism: 1,
            },
            maybe_attestation: None,
          },
        )
        .await
        .unwrap();
      drop(client);
    }

    /// A conversation whose history announces one published search segment this device lacks.
    fn announce_segment(directory: &TestDir) {
      let store = AppStore::open(
        &directory.store(),
        &crate::store_kind::key_source(SymmetricKey::from_bytes(KEY)),
      )
      .unwrap();
      let conversation: teamcraft_proto::ConversationId = CONVERSATION.parse().unwrap();
      let record = serde_json::json!({
        "id": conversation,
        "kind": "channel",
        "name": "general",
        "visibility": "public",
        "history_policy": "full",
        "is_archived": false,
        "moderation": teamcraft_proto::ChannelModeration::default(),
        "contains_guests": false,
      });
      serde_json::from_value::<teamcraft_proto::ConversationResponse>(record.clone()).unwrap();
      teamcraft_core::records::put_json(&store, Table::Conversations, CONVERSATION, &record).unwrap();
      let segment: teamcraft_core::store::AttachmentRef = serde_json::from_value(serde_json::json!({
        "attachment_id": "5",
        "key": "AAAA",
        "ciphertext_sha256": "AAAA",
        "file_name": "index-2026-01",
        "media_type": "application/x-teamcraft-index-segment",
        "size_bytes": 1024,
      }))
      .unwrap();
      let message: teamcraft_core::store::StoredMessage = serde_json::from_value(serde_json::json!({
        "conversation_id": conversation,
        "client_message_id": teamcraft_proto::ClientMessageId::from_bytes([7; 16]),
        "server_id": "9000",
        "sender_user_id": "77",
        "sent_at_ms": 1_770_000_000_000_i64,
        "content": { "type": "index_segment", "month": "2026-01", "segment": segment, "message_count": 3 },
      }))
      .unwrap();
      store.upsert_message(&message).unwrap();
    }

    /// A direct message of the enrolled user with `name`, as the sync stores it.
    fn put_direct_message(directory: &TestDir, index: i64, name: &str) {
      use teamcraft_proto::{Id as _, Snowflake};

      let store = AppStore::open(
        &directory.store(),
        &crate::store_kind::key_source(SymmetricKey::from_bytes(KEY)),
      )
      .unwrap();
      let me = teamcraft_core::records::load_account(&store)
        .unwrap()
        .unwrap()
        .user_id;
      let peer = teamcraft_proto::UserId::from_snowflake(Snowflake::new(500 + index).unwrap());
      let conversation =
        teamcraft_proto::ConversationId::from_snowflake(Snowflake::new(1_000 + index).unwrap());
      let person = |user: teamcraft_proto::UserId, name: &str| serde_json::json!({ "id": user, "display_name": name, "kind": "member", "is_deactivated": false });
      let record = serde_json::json!({
        "id": conversation,
        "kind": "dm",
        "visibility": "private",
        "history_policy": "from_join",
        "is_archived": false,
        "moderation": teamcraft_proto::ChannelModeration::default(),
        "contains_guests": false,
        "participants": [person(me, "Alice"), person(peer, name)],
      });
      serde_json::from_value::<teamcraft_proto::ConversationResponse>(record.clone()).unwrap();
      teamcraft_core::records::put_json(&store, Table::Conversations, &conversation.to_string(), &record)
        .unwrap();
    }

    /// The chat list a pass kept, as the store holds it now.
    fn kept_chat_list(directory: &TestDir) -> Option<Vec<u8>> {
      let store = AppStore::open(
        &directory.store(),
        &crate::store_kind::key_source(SymmetricKey::from_bytes(KEY)),
      )
      .unwrap();
      store.get(Table::Account, "chat_list").unwrap()
    }

    fn names(items: &[ConversationItem]) -> Vec<&str> {
      items.iter().map(|item| item.name.as_str()).collect()
    }

    /// A sync state that doesn't decode: only the client reads it.
    fn damage_sync_state(directory: &TestDir) {
      let store = AppStore::open(
        &directory.store(),
        &crate::store_kind::key_source(SymmetricKey::from_bytes(KEY)),
      )
      .unwrap();
      store
        .put(Table::SyncState, teamcraft_core::records::SYNC_KEY, b"not json")
        .unwrap();
    }

    fn open_with(
      directory: &TestDir,
      tokens: Arc<dyn TokenProvider>,
      listener: Arc<dyn EventListener>,
    ) -> Arc<TeamCraft> {
      let config = AppConfig {
        server_url: UNREACHABLE_SERVER.into(),
        ..config(directory, KEY.to_vec())
      };
      TeamCraft::open_blocking(config, tokens, listener).unwrap()
    }

    struct Changes(mpsc::Sender<()>);

    impl EventListener for Changes {
      fn on_change(&self) {
        // The test may be over.
        let _ = self.0.send(());
      }
    }

    /// A server that reads each request and never answers; the request lines arrive in order.
    async fn silent_server() -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
      use tokio::io::AsyncReadExt as _;

      let listener = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
      let url = format!("http://{}", listener.local_addr().unwrap());
      let (lines, requests) = tokio::sync::mpsc::unbounded_channel();
      tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
          let (mut stream, _) = listener.accept().await.unwrap();
          let mut head = Vec::new();
          let mut byte = [0u8; 1];
          while !head.ends_with(b"\r\n\r\n") {
            if stream.read_exact(&mut byte).await.is_err() {
              break;
            }
            head.push(byte[0]);
          }
          let line = String::from_utf8_lossy(&head)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned();
          // The test may be over.
          let _ = lines.send(line);
          held.push(stream);
        }
      });
      (url, requests)
    }

    /// Signed in with a token the silent server never checks.
    struct SomeToken;

    impl TokenProvider for SomeToken {
      fn access_token(&self) -> AccessToken {
        AccessToken::Token {
          value: "token".into(),
        }
      }
    }

    /// A token refresh that takes until the test lets it finish.
    struct BlockedTokens {
      entered: mpsc::Sender<()>,
      finished: Mutex<mpsc::Receiver<()>>,
    }

    impl TokenProvider for BlockedTokens {
      fn access_token(&self) -> AccessToken {
        let _ = self.entered.send(());
        let _ = self.finished.lock().unwrap().recv();
        AccessToken::Token {
          value: "token".into(),
        }
      }
    }
  }

  fn open(directory: &TestDir, key: impl Into<Vec<u8>>) -> Result<Arc<TeamCraft>, TeamCraftError> {
    TeamCraft::open_blocking(config(directory, key.into()), Arc::new(NoTokens), Arc::new(Quiet))
  }

  fn config(directory: &TestDir, database_key: Vec<u8>) -> AppConfig {
    AppConfig {
      server_url: "https://chat.example.com".into(),
      data_dir: directory.path().display().to_string(),
      account: ACCOUNT.into(),
      database_key,
      push_gateway_url: None,
      is_memory_constrained: false,
    }
  }

  /// Signed out: nothing here talks to a server.
  struct NoTokens;

  impl TokenProvider for NoTokens {
    fn access_token(&self) -> AccessToken {
      AccessToken::SignedOut
    }
  }

  struct Quiet;

  impl EventListener for Quiet {
    fn on_change(&self) {}
  }

  /// A fresh folder in the system's temporary directory, removed when dropped.
  struct TestDir(PathBuf);

  impl TestDir {
    fn new(name: &str) -> Self {
      let path = std::env::temp_dir().join(format!("teamcraft-store-{}-{name}", std::process::id()));
      let _ = std::fs::remove_dir_all(&path);
      std::fs::create_dir_all(&path).unwrap();
      Self(path)
    }

    fn path(&self) -> &Path {
      &self.0
    }

    /// The account's store, as the app runs on it.
    fn store(&self) -> PathBuf {
      crate::store_kind::store_path(&self.0, ACCOUNT)
    }

    /// The store a released version left: on Android the sealed store, moved to SQLCipher when
    /// the app opens it; on iOS the store itself.
    fn old_store(&self) -> PathBuf {
      self.0.join(format!("{ACCOUNT}.teamcraft.db"))
    }

    fn files_containing(&self, text: &str) -> Vec<PathBuf> {
      std::fs::read_dir(&self.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains(text))
        .collect()
    }
  }

  impl Drop for TestDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
      // The iOS store's stand-in for the app's own container (`store_kind::move_lock_path`).
      let mut private = self.0.as_os_str().to_owned();
      private.push(".private");
      let _ = std::fs::remove_dir_all(PathBuf::from(private));
    }
  }
}
