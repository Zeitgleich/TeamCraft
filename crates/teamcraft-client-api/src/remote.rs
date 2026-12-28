//! Wire types between a client core running outside the UI (the desktop shell's Rust side) and the
//! UI in the webview. The core owns the encrypted store and the network; the UI keeps a mirror of
//! what it shows and asks for more through these messages.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use teamcraft_proto::ScheduledMessageId;
use teamcraft_proto::synced_settings::{SettingWrite, SyncedSettings};
use teamcraft_proto::{
  AttachmentId, BackgroundId, Base64Bytes, CallRosterEntry, CategoryId, HistoryPolicy, OrgBackgroundId,
  RecoveryRequestId, SignInReason,
};

use crate::actions::{
  BrowsableChannel, CategoryInfo, ChannelChanges, FileInfo, LinkedMessage, MediaAnchor, MediaPage,
  MessageExtras, NewChannel, NewSpace, OutgoingFile, OutgoingMessage, PermalinkTarget, SavedItem, ShareLink,
  ShareLinkOptions, SpaceChanges, SpaceInvite,
};
use crate::activity::ActivityFeed;
use crate::admin::DeviceInfo;
use crate::backend::{ChatBackend, SearchBackend};
use crate::calls::{
  ActiveCall, BackgroundEffect, BackgroundImageInfo, CallEndReason, CallHistoryItem, CallMoveOffer,
  CallPreview, CallRequest, CallStatusSounds, CameraFallback, IncomingCall, JoinMedia, MediaDevices,
  OrgBackgroundRule, OrgBackgrounds, PreviewCamera, PushToTalk, RemoteVideoTrack, RingbackTone, RunningCall,
  ScreenContentMode, ScreenShareResolution, VideoQuality,
};
use crate::drafts::{DraftFileItem, DraftFileTravel, DraftItem, DraftReply, SentItem};
use crate::file_search::{CharRange, FileSearch};
use crate::files_query::{FileKind, FileScope, FileSort, FilesQuery, PageThumbnails, StarredFile};
use crate::list_load::{ListLoad, LoadingList};
use crate::live::LiveSnapshot;
use crate::model::{
  Conversation, ConversationId, CustomStatus, DeviceId, MembershipIssue, MentionableGroup, Message,
  MessageId, PresenceStatus, Space, SpaceId, ThreadId, ThreadSummary, TimestampMs, User, UserId,
};
use crate::privacy::{LastSeenVisibility, PrivacySettings};
use crate::scheduled::ScheduledOverview;
use crate::search::{SavedSearch, SearchHit, SearchResults};
use crate::thumbnails::{ThumbnailBytes, ThumbnailKey};

/// Event name the host emits whenever the local store changed (new messages, membership, presence).
pub const CORE_CHANGED_EVENT: &str = "core-changed";

/// Event name the host emits with a failure no UI request waited for (a background command of a
/// read); the payload is `failure::ActionFailure` wire text.
pub const CORE_FAILED_EVENT: &str = "core-failed";

/// Event name the host emits whenever call state changed (ringing, roster, media).
pub const CALL_CHANGED_EVENT: &str = "call-changed";

/// Event name the desktop shell emits when the window goes to the background or closes: the
/// composers store a draft still waiting for the typing pause now (#1220).
pub const PERSIST_DRAFTS_SHELL_EVENT: &str = "persist-drafts";

/// The operating system handed the desktop app a `teamcraft:` link. No payload: every window gets
/// events, so the UI takes the link with `deep_link_take` (docs/app-links.md).
pub const DEEP_LINK_EVENT: &str = "teamcraft://deep-link";

/// Everything the call UI shows, in one piece.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CallSnapshot {
  #[serde(default)]
  pub maybe_active: Option<ActiveCall>,
  pub incoming: Vec<IncomingCall>,
  /// Calls running in the user's conversations.
  pub running: Vec<RunningCall>,
  pub devices: MediaDevices,
  /// Video of others in the active call.
  #[serde(default)]
  pub video_tracks: Vec<RemoteVideoTrack>,
  #[serde(default)]
  pub push_to_talk: PushToTalk,
  /// Set when the meeting host removed the user or ended the call; cleared on the next join.
  #[serde(default)]
  pub maybe_end_reason: Option<CallEndReason>,
  /// The pre-join check's camera (#442).
  #[serde(default)]
  pub preview_camera: PreviewCamera,
  /// The camera that stood in when the chosen one didn't open, at the last camera start (#819).
  #[serde(default)]
  pub maybe_camera_fallback: Option<CameraFallback>,
  /// This device's roster entry, once it joined a call (issue #976): which of a running call's
  /// devices are the user's others.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_this_device: Option<CallRosterEntry>,
  /// The media layer's last problem reports (docs/crash-reports.md, "Call problems"), oldest
  /// first; the page takes each once (`CallReportGate`) and sends it with the crash reports.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub call_reports: Vec<crate::crash_reporting::CallReport>,
  /// This app records calls (the desktop shell, and the browser's call module where the browser
  /// has WebCodecs, #2114; e2ee.md §8.3). Older shells and modules don't say: no record button
  /// there.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub can_record: bool,
  /// A finished recording waiting for the user to post or delete it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_recording_take: Option<crate::calls::CallRecordingTake>,
  /// The speech model of live captions (#215): present where this app captions calls (the
  /// desktop shell), which is what shows the captions button. Absent from the browser and older
  /// shells.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_captions_model: Option<crate::calls::CaptionModelState>,
}

/// Something the user did in or about a call.
///
/// The desktop shell (`call_action`) and the browser's call module (`act`) carry it out. A failed
/// action answers with `ActionFailure` wire text. One that went through answers with nothing, or
/// with the wire text of a part of it that failed without undoing it ([`CallActionAnswer`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CallAction {
  /// Joins with the pre-join screen's choice ([`JoinMedia`]).
  Join {
    request: CallRequest,
    /// Join with the microphone muted from the first frame.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_muted: bool,
    /// Start the camera with the call (#453). Older UIs send no flag and turn the camera on with
    /// [`CallAction::SetCamera`] after the join.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_camera_on: bool,
    /// The video codecs the page decodes (#565), for the desktop shell, whose page shows the
    /// call's video: it announces them to the call. Empty (older UIs, the browser's own call
    /// module, which asks its browser itself): H.264 only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    video_decoders: Vec<teamcraft_proto::VideoCodec>,
  },
  Leave,
  Decline {
    conversation: ConversationId,
  },
  SetMuted {
    is_muted: bool,
  },
  SetDeafened {
    is_deafened: bool,
  },
  /// Takes the call over from the account's other devices, which leave it (#505).
  MoveHere,
  /// Shows a reaction to everybody else in the call (#2324), end-to-end encrypted.
  SendReaction {
    reaction: teamcraft_proto::CallReaction,
  },
  /// Raises or lowers this device's hand for everybody else in the call (#2324).
  SetHandRaised {
    is_raised: bool,
  },
  /// `None` follows the system default.
  SelectMicrophone {
    #[serde(default)]
    maybe_device: Option<String>,
  },
  SelectSpeakers {
    #[serde(default)]
    maybe_device: Option<String>,
  },
  SetCamera {
    is_on: bool,
  },
  /// `None` follows the system default (or the portal's choice).
  SelectCamera {
    #[serde(default)]
    maybe_device: Option<String>,
  },
  SetBackgroundEffect {
    effect: BackgroundEffect,
  },
  /// Push-to-talk on or off; `maybe_shortcut` changes the shortcut (desktop).
  SetPushToTalk {
    is_enabled: bool,
    #[serde(default)]
    maybe_shortcut: Option<String>,
  },
  /// The push-to-talk key went down or up inside the window (browser, or desktops without global
  /// shortcuts).
  SetTalking {
    is_talking: bool,
  },
  /// Asks the system for a screen or window and shares it as its own stream, with the computer's
  /// sound when `has_sound` (older UIs send no flag: picture only).
  StartScreenShare {
    #[serde(default)]
    has_sound: bool,
    /// What the share keeps under pressure (older UIs send none: detail).
    #[serde(default)]
    content_mode: ScreenContentMode,
    /// How large the share may be (#565; older UIs send none: standard). The UI asks for 4K only
    /// where the workspace allows it.
    #[serde(default)]
    resolution: ScreenShareResolution,
  },
  StopScreenShare,
  /// Starts recording the call on this device (e2ee.md §8.3): everybody in it is told by a signed
  /// notice. The UI offers it only where the verified policy allows the user; `max_secs` is the
  /// policy's longest recording. Refused where the module doesn't record (`can_record`).
  StartRecording {
    max_secs: u32,
    /// The verified policy says `all_consent` (#2115): ask everybody first and record only who
    /// allowed it. The desktop shell reads the policy itself and ignores this; in the browser the
    /// page's check is the check.
    #[serde(default)]
    requires_consent: bool,
  },
  /// What the call screen shows, for a recording with a picture of the call (#2250): its layout
  /// and the label of a tile left out of it, drawn by the page. The desktop shell keeps it for its
  /// recordings; the browser's call module records no video and ignores it.
  SetRecordingView {
    layout: crate::calls::CallLayout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    maybe_label: Option<crate::calls::RecordingLabel>,
  },
  /// Stops this device's recording; the take waits for the user ([`CallSnapshot::maybe_recording_take`]).
  StopRecording,
  /// A recording that asks for consent and waits for answers starts without those who haven't
  /// answered (#2115): they stay out of it until they allow it.
  StartRecordingNow,
  /// This device's answer to `recorder`'s recordings of the call that ask for consent (#2115):
  /// its voice in them, or left out. A new answer replaces the last (withdrawing consent).
  AnswerRecording {
    recorder: UserId,
    is_allowed: bool,
  },
  /// Deletes the finished take.
  DiscardRecording,
  /// Turns live captions on this device on or off (#215, e2ee.md §8.6), or changes their
  /// language while on. Turning them on downloads the speech model first where it is missing
  /// ([`CallSnapshot::maybe_captions_model`]); the UI asks before. Refused where the app doesn't
  /// caption.
  SetCaptions {
    is_on: bool,
    #[serde(default)]
    language: crate::calls::CaptionLanguage,
  },
  /// Deletes the downloaded speech model (settings); captions that run go off.
  DeleteCaptionModel,
  /// Opens the system's video effects panel (macOS: Portrait, background, Studio Light).
  OpenSystemVideoEffects,
  /// Which call status sounds play (a device setting; also before any call).
  SetStatusSounds {
    sounds: CallStatusSounds,
  },
  /// Which presence sounds play and how loud (a device setting; also before any call, #2493).
  SetPresenceSounds {
    sounds: crate::calls::CallPresenceSounds,
  },
  /// Somebody new waits in the lobby of a meeting this user hosts: the running call plays the
  /// lobby sound (#2493).
  LobbyWaiting,
  /// The caller's ringback tone (#2492; a setting, also before any call).
  SetRingback {
    tone: RingbackTone,
  },
  /// The user's "Connect directly in calls" (#127; a synced setting, also before any call): off
  /// keeps every call on the SFU and ends a running direct path.
  SetDirectConnections {
    is_allowed: bool,
  },
  /// The highest quality the own camera is sent at (#967; a device setting, also before any
  /// call). A running camera restarts with it.
  SetCameraQuality {
    quality: VideoQuality,
  },
  /// How sharp another device's track comes to this device (#967): Auto by the size its tile
  /// shows it at, else at most the lines picked. Kept while the track is published.
  SetVideoQuality {
    stream_id: teamcraft_proto::MediaStreamId,
    quality: VideoQuality,
  },
  /// Lists the cameras, microphones and speakers again (the pre-join screen opened).
  RefreshDevices,
  /// Starts, changes or ends the pre-join check of the camera and microphone (#442). Refused
  /// while a call runs on this device: the call has them.
  SetPreview {
    preview: CallPreview,
  },
  /// Measures the link to the SFU before the call (#1959): the pre-join screen opened, or the
  /// meeting's lobby (`maybe_meeting`, which a guest's ticket needs). Answers at once; the call
  /// joined later starts from what it showed. Nothing waits for it, and a module without it (the
  /// desktop shell's, older ones) ignores it: the join measures then.
  MeasureLink {
    #[serde(rename = "meeting", default, skip_serializing_if = "Option::is_none")]
    maybe_meeting: Option<teamcraft_proto::MeetingId>,
  },
  /// Plays a short test sound on the speakers (`None`: the system default); finishes when it
  /// has played, fails when it can't play. The desktop shell's: the browser page plays it itself,
  /// since it has to start inside the click.
  TestSpeakers {
    #[serde(default)]
    maybe_device: Option<String>,
  },
  #[serde(other)]
  Unknown,
}

/// What a [`CallAction`] that went through answers: `None`, or a part of it that failed without
/// undoing it, as `ActionFailure` wire text. A join whose camera didn't start (#453) is still a
/// join: the call runs, and the UI says why the camera stayed off.
pub type CallActionAnswer = Option<String>;

impl CallAction {
  /// Joins `request` with the pre-join choice.
  pub fn join(request: CallRequest, media: JoinMedia) -> Self {
    Self::Join {
      request,
      is_muted: media.is_muted,
      is_camera_on: media.is_camera_on,
      video_decoders: Vec::new(),
    }
  }
}

/// HTTP verbs the UI may use for authenticated server calls (the shell attaches the bearer token).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiMethod {
  Get,
  Post,
  Put,
  Patch,
  Delete,
}

impl ApiMethod {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Get => "GET",
      Self::Post => "POST",
      Self::Put => "PUT",
      Self::Patch => "PATCH",
      Self::Delete => "DELETE",
    }
  }
}

/// Everything the sidebar and headers need, in one piece.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatSnapshot {
  pub me: User,
  pub users: Vec<User>,
  pub spaces: Vec<Space>,
  /// Channels of all spaces plus direct and group messages.
  pub conversations: Vec<Conversation>,
  /// Top-level messages per conversation, so the feed knows its length before loading any row.
  pub message_counts: Vec<(ConversationId, usize)>,
  /// When the newest top-level message of each conversation was sent (conversations without one
  /// are left out), so lists can be ordered by recency.
  #[serde(default)]
  pub last_activity: Vec<(ConversationId, TimestampMs)>,
  /// Identity keys this device knows, for key verification and key-change warnings.
  #[serde(default)]
  pub security: SecuritySnapshot,
  /// Server-reported counters the core keeps from gateway events; absent from older shells.
  #[serde(rename = "live", default, skip_serializing_if = "Option::is_none")]
  pub maybe_live: Option<LiveSnapshot>,
  /// Where each conversation sits in the lists above (derived, never sent).
  #[serde(skip)]
  pub index: crate::snapshot_changes::ConversationIndex,
}

/// The [`ChatSnapshot`] as the apps read it. Its `users` are the people to offer in lists, pickers
/// and mentions; `former_users` are the deactivated and deleted accounts, offered nowhere but still
/// naming their old messages. The apps show a deleted one as their own "Deleted user", as desktop
/// and web do (issue #751).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppSnapshot {
  #[serde(flatten)]
  pub snapshot: ChatSnapshot,
  pub former_users: Vec<User>,
}

/// Fingerprints (hex) of the identity keys on this device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecuritySnapshot {
  pub my_fingerprint: String,
  pub contacts: Vec<ContactKeys>,
  /// What notifications may show, from the policy this device verified. `None` (not known yet, or
  /// an older shell) is treated as the strictest mode.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_push_content: Option<teamcraft_proto::PushContentMode>,
  /// The owners of the verified roster, for the admin console's warnings; `None` before a roster
  /// was verified (or from an older shell).
  #[serde(rename = "owners", default, skip_serializing_if = "Option::is_none")]
  pub maybe_owners: Option<crate::admin::OwnerRosterStatus>,
  /// Which statuses the verified policy allows (custom ones, presets); `None` (not known yet, or an
  /// older shell) allows them, as the server's default does. The server enforces it either way.
  #[serde(rename = "presence_policy", default, skip_serializing_if = "Option::is_none")]
  pub maybe_presence_policy: Option<teamcraft_proto::PresencePolicy>,
  /// How large screen shares may be under the verified policy (#565); `None` (not known yet, or
  /// an older shell): the default, 4K offered.
  #[serde(
    rename = "screen_share_policy",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_screen_share_policy: Option<teamcraft_proto::ScreenSharePolicy>,
  /// Voice messages of the verified policy (#204); `None` before one was verified, or from an
  /// older shell: the defaults.
  #[serde(
    rename = "voice_message_policy",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_voice_message_policy: Option<teamcraft_proto::VoiceMessagePolicy>,
  /// Who may record calls under the verified policy (e2ee.md §8.3); `None` before one was
  /// verified, or from an older shell: nobody (the default).
  #[serde(
    rename = "call_recording_policy",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_call_recording_policy: Option<teamcraft_proto::CallRecordingPolicy>,
  /// The legal holds of the verified policy (data-export.md §4.2): held conversations show a
  /// banner. Empty before one was verified, or from an older shell.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub legal_holds: Vec<teamcraft_proto::LegalHold>,
  /// The code this user reads to an admin after their encryption was reset (e2ee.md §6.7), for the
  /// phones' notice; desktop and web read it with the resets.
  #[serde(rename = "reset_code", default, skip_serializing_if = "Option::is_none")]
  pub maybe_reset_code: Option<String>,
  /// The notetaker group of the verified policy (e2ee.md §8.2); `None` before a policy was
  /// verified (or from an older shell), which shows no notetaker controls.
  #[serde(rename = "notetaker", default, skip_serializing_if = "Option::is_none")]
  pub maybe_notetaker: Option<teamcraft_proto::NotetakerPolicy>,
  /// Who this user's problem reports go to under the verified policy (docs/bug-reports.md), for
  /// the report dialog; empty before a policy was verified, or from an older shell.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub bug_report_recipients: Vec<teamcraft_proto::UserId>,
  /// The key backup as this device knows it (issue #410); `None` from an older shell.
  #[serde(rename = "backup", default, skip_serializing_if = "Option::is_none")]
  pub maybe_backup: Option<crate::security::KeyBackupState>,
}

/// What this device pinned for one contact, and a different key the server has shown since.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactKeys {
  pub user: UserId,
  pub fingerprint: String,
  /// Set when the server now presents another identity key (e2ee.md §3: shown, never trusted silently).
  #[serde(default)]
  pub maybe_new_fingerprint: Option<String>,
  /// The identity provider attested the pinned key (otherwise it was trusted on first use).
  #[serde(default)]
  pub is_attested: bool,
}

impl ChatSnapshot {
  /// Reads the snapshot from a backend; `security` comes from the host (it knows the pins).
  pub fn read(backend: &impl ChatBackend, security: SecuritySnapshot) -> Self {
    let spaces = backend.spaces();
    let mut conversations = Vec::new();
    for space in &spaces {
      conversations.extend(backend.space_conversations(space.id));
    }
    conversations.extend(backend.direct_conversations());
    conversations.extend(backend.meeting_conversations());
    let message_counts = conversations
      .iter()
      .map(|conversation| (conversation.id, backend.message_count(conversation.id)))
      .collect();
    let last_activity = last_activity_of(backend, &conversations);
    Self {
      me: backend.me(),
      users: backend.users(),
      spaces,
      conversations,
      message_counts,
      last_activity,
      security,
      maybe_live: backend.live_snapshot(),
      index: crate::snapshot_changes::ConversationIndex::default(),
    }
  }
}

/// The newest message time of every conversation that has one.
pub fn last_activity_of(
  backend: &(impl ChatBackend + ?Sized),
  conversations: &[Conversation],
) -> Vec<(ConversationId, TimestampMs)> {
  conversations
    .iter()
    .filter_map(|conversation| {
      backend
        .last_activity(conversation.id)
        .map(|at| (conversation.id, at))
    })
    .collect()
}

impl MessageWindow {
  /// `len` messages of a conversation's feed from `start` on.
  pub fn read(backend: &impl ChatBackend, conversation: ConversationId, start: usize, len: usize) -> Self {
    let (total, messages) = backend.message_page(conversation, start, len);
    Self {
      conversation,
      start,
      total,
      messages,
      undecrypted: backend.undecrypted_count(conversation),
    }
  }
}

/// Linking this (new) device to another one of the user (e2ee.md §5), as the shell reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LinkStatus {
  #[default]
  Idle,
  /// Showing the code (QR) and waiting for the other device to answer.
  WaitingForScan {
    code: String,
    /// When the relay closes and the code stops working, on this machine's clock (issue #998).
    /// `None` until joined, or from a server that doesn't say.
    #[serde(default)]
    maybe_expires_at_ms: Option<i64>,
  },
  /// Both devices show the short code; the user confirms on the existing device.
  Confirm {
    code: String,
    short_code: String,
  },
  Failed {
    message: String,
  },
}

/// This (new) device's request for organization recovery (e2ee.md §6.3.1), as the shell reports
/// it. The person lost every device and the kit; the IT department decides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OrgRecoveryStatus {
  /// No request on this device: none made yet, or a restart lost its one-time key.
  #[default]
  NotStarted,
  /// The organization can't recover this account (not set up, switched off for this person, or
  /// nothing to recover): only a reset is left.
  Unavailable,
  /// A request is open: the person reads `code` to an admin.
  Requested {
    request_id: RecoveryRequestId,
    code: String,
    stage: OrgRecoveryStage,
  },
  #[serde(other)]
  Unknown,
}

/// How far an open organization recovery got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum OrgRecoveryStage {
  /// The request is new: nothing asked from the server yet.
  Sent,
  /// Waiting for admins to approve.
  Waiting {
    approvals: u32,
    required_approvals: u32,
  },
  /// Enough admins approved; the last approver's device unlocks the key for this one.
  Approved,
  /// The key arrived: this device can finish.
  Ready,
  Denied,
  Expired,
  /// Withdrawn, e.g. on another device.
  Cancelled,
  #[serde(other)]
  Unknown,
}

/// A signed-in device showing a code for a new phone to scan (*Link a phone*, e2ee.md §5, issue
/// #998). Once the phone scanned it, the user types the code the phone shows, as for a code this
/// device scanned.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PhoneLinkStatus {
  #[default]
  Idle,
  WaitingForScan {
    code: String,
    /// When the code stops working, on this machine's clock; `None` from a server that doesn't say.
    maybe_expires_at_ms: Option<i64>,
  },
  /// The phone scanned the code and ran the handshake: type the code it shows.
  Scanned,
  Failed {
    message: String,
  },
}

/// A new device of the user asks to be linked; every signed-in device of the account shows it as a
/// prompt (e2ee.md §5). The handshake key stays in the core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRequestView {
  pub id: String,
  pub device_name: String,
  pub platform: teamcraft_proto::DeviceLinkPlatform,
  /// Seconds the request stays open, when it was read.
  pub seconds_left: u64,
}

/// A slice of one conversation's feed, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageWindow {
  pub conversation: ConversationId,
  pub start: usize,
  /// Length of the whole feed at the time of reading.
  pub total: usize,
  pub messages: Vec<Message>,
  /// Messages of the conversation this device received but can't read yet (keys not arrived, or
  /// not available here): in the feed as placeholders ([`Message::maybe_placeholder`], issue #888).
  #[serde(default)]
  pub undecrypted: usize,
}

/// The newest messages of one conversation's feed down to the oldest one a paging list holds,
/// and the page before it, oldest first (issue #1058).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageTail {
  pub conversation: ConversationId,
  pub messages: Vec<Message>,
  /// Older messages exist: the list can page further back.
  pub has_older: bool,
  /// Newer messages exist (issue #2618): the list holds a window away from the newest messages,
  /// can page forward, and offers a jump to the newest; new messages don't show in it meanwhile.
  #[serde(default)]
  pub has_newer: bool,
  /// How many messages the whole feed has: a windowed list counts those that arrive meanwhile.
  #[serde(default)]
  pub total: usize,
  /// As [`MessageWindow::undecrypted`].
  #[serde(default)]
  pub undecrypted: usize,
  /// History this device never read between these messages (#1156, #1423), oldest first: each
  /// `index` counts the messages before it here (0: above the first). A list shows it there and,
  /// once the reader comes near, asks for it ([`ChatAction::FillHistoryGap`]).
  #[serde(default)]
  pub gaps: Vec<crate::model::HistoryGap>,
  /// The reader, so a list knows which messages are their own before it read a snapshot.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_me: Option<crate::model::User>,
  /// The other authors of [`Self::messages`] this device knows: a list opened before it read a
  /// snapshot (from a notification, on a cold start) names them at once.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub authors: Vec<crate::model::User>,
}

/// The line under each conversation of the mobile chat lists (#1876): per conversation that has
/// one, the newest message people wrote (a system line only when nothing was written nearby), with
/// their authors. Read on every change, so it names only these authors, never the whole snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatPreviews {
  /// At most one per conversation, in the order the conversations were asked for.
  pub messages: Vec<Message>,
  /// The authors of [`Self::messages`] this device knows, the reader and former accounts included.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub authors: Vec<crate::model::User>,
}

/// [`SearchResults`] with the authors of the hits this device knows (#1876): the mobile search
/// names them without decoding the whole snapshot on every keystroke.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamedSearchResults {
  #[serde(flatten)]
  pub results: SearchResults,
  /// As [`ChatPreviews::authors`].
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub authors: Vec<crate::model::User>,
}

/// Where the local client stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CoreStatus {
  /// No signed-in account yet.
  NotStarted,
  /// First run on this device: keys have to be created or recovered.
  NeedsEnrollment {
    /// The account already has keys on the server, so the recovery kit (or a legacy passphrase)
    /// unlocks them.
    has_existing_identity: bool,
    /// This device was set up before, but its local data is gone (the browser deleted it): the user
    /// is told why setup is asked for again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    was_data_lost: bool,
    /// The desktop app kept this account's backup key in the OS keychain (e2ee.md §6.5.6), so the
    /// account can be restored on this computer without the recovery kit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    can_restore_on_device: bool,
  },
  Ready {
    /// Fingerprint of the account's identity key.
    identity_fingerprint: String,
  },
  /// The encrypted data could not be opened (keystore, database); `message` is for details.
  Failed { message: String },
  /// The local database can't be read by this version, and a retry won't change that (issue
  /// #160): the user can set the device up again, which sets the file aside instead of deleting it.
  StoreUnreadable { problem: StoreProblem },
  /// Another tab or window of the app still held the local database's files after the whole wait
  /// (a browser that crashed or closed lets go of them late, #2666): trying again opens it.
  StoreInUse,
  /// The client core ended unexpectedly (an internal error such as a panic), not because of the
  /// keystore or the database: the user is asked to restart the app and report it.
  Stopped,
}

/// Why the local database can't be read ([`CoreStatus::StoreUnreadable`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreProblem {
  /// The file is damaged, or the key that opens it is gone.
  Damaged,
  /// A newer version of the app changed it: update the app.
  NewerVersion,
  #[serde(other)]
  Unknown,
}

/// Where the core's gateway connection stands, for the connection banner (the core's
/// `ConnectionState` on its way to the webview).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CoreConnection {
  Connecting,
  Connected,
  /// Connected, but the server answers late (a saturated or very slow link).
  Slow,
  /// Not connected; the next attempt starts at `retry_at_ms` (Unix milliseconds).
  Offline {
    retry_at_ms: i64,
    /// What answered instead of the server, if the core found out.
    #[serde(rename = "interception", default, skip_serializing_if = "Option::is_none")]
    maybe_interception: Option<NetworkInterception>,
  },
  /// The server refused the access token: the user has to sign in again, for `reason`.
  SignInRequired {
    #[serde(default, skip_serializing_if = "SignInReason::is_unknown")]
    reason: SignInReason,
  },
  /// The data is in a format a newer version of the app wrote: update (#2707). The next attempt
  /// starts at `retry_at_ms`.
  UpdateRequired {
    retry_at_ms: i64,
  },
}

/// Something on the network that answered instead of the server (issue #157).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkInterception {
  /// The network's login page (hotel, train, guest Wi-Fi).
  CaptivePortal,
  /// A certificate the device doesn't trust, usually a proxy that inspects encrypted traffic.
  UntrustedCertificate,
  /// The server keeps refusing this device's DPoP proofs, usually because a proxy changes requests.
  ProofRefused,
}

/// Whether the local data keeps up with the core. The browser can refuse writes (quota) or hand
/// the database to a newer version of the app (e2ee.md §9.4); the user is told, since a reload would
/// lose what was not saved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreHealth {
  #[default]
  Saved,
  /// The browser has no storage space left for the app.
  QuotaExceeded,
  /// A newer version of the app took the database over: reload.
  Closed,
  /// Writes fail for another reason.
  Failed,
  #[serde(other)]
  Unknown,
}

/// First-run setup of this device (e2ee.md §3, §6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollRequest {
  /// Wraps the key backup of a new account; recovers an existing identity when the account has one.
  pub secret: EnrollSecret,
  /// Shown in the user's device list.
  pub device_name: String,
}

/// What sets this device up (e2ee.md §6.5). `Debug` never shows a key or passphrase.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EnrollSecret {
  /// The recovery key of a recovery kit: the new kit's at first sign-in, the saved one when
  /// recovering.
  RecoveryKey { recovery_key: String },
  /// A legacy recovery passphrase (recovering an account that still has one).
  Passphrase { passphrase: String },
  /// Desktop: the backup key this computer kept in its OS keychain (e2ee.md §6.5.6).
  KeptOnDevice,
  /// Recovery through the organization (e2ee.md §6.3.1), once the admins approved this device's
  /// open request: the new kit's key protects the account from then on.
  OrgRecovery { recovery_key: String },
  /// Browser: a passkey's PRF output for one of the account's passkey wraps (e2ee.md §6.2.1),
  /// all base64url as [`PasskeyWire`] names them.
  Passkey {
    #[serde(flatten)]
    passkey: PasskeyWire,
    prf_output: SecretText,
  },
  /// The device of a meeting guest (browser only): an ephemeral identity with no backup.
  Guest,
}

impl std::fmt::Debug for EnrollSecret {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      Self::RecoveryKey { .. } => "RecoveryKey([redacted])",
      Self::Passphrase { .. } => "Passphrase([redacted])",
      Self::KeptOnDevice => "KeptOnDevice",
      Self::OrgRecovery { .. } => "OrgRecovery([redacted])",
      Self::Passkey { .. } => "Passkey([redacted])",
      Self::Guest => "Guest",
    })
  }
}

/// A passkey that protects the key backup (e2ee.md §6.2.1): its WebAuthn credential ID and the PRF
/// input its wrap was made with, both base64url without padding. Neither is secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyWire {
  pub credential_id: String,
  pub prf_salt: String,
}

/// Text that is a secret (a recovery key or passphrase, a passkey's PRF output): serialized as the
/// plain string, never shown by `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretText(pub String);

impl std::fmt::Debug for SecretText {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("[redacted]")
  }
}

impl Drop for SecretText {
  fn drop(&mut self) {
    zeroize::Zeroize::zeroize(&mut self.0);
  }
}

/// Takes the variant's name from an enum's derived `Debug` text and refuses the rest, so none of the
/// content is formatted or copied.
#[derive(Default)]
struct VariantName(String);

impl std::fmt::Write for VariantName {
  fn write_str(&mut self, text: &str) -> std::fmt::Result {
    let end = text.find(|c: char| !c.is_ascii_alphanumeric());
    self.0.push_str(&text[..end.unwrap_or(text.len())]);
    end.map_or(Ok(()), |_| Err(std::fmt::Error))
  }
}

/// Something the user did that changes data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
// An action lives for one user gesture; boxing the policy would only add noise at every call site.
#[allow(clippy::large_enum_variant)]
pub enum ChatAction {
  /// A calendar command ([`ChatBackend::calendar_command`]).
  Calendar {
    command: crate::calendar::view::CalendarCommand,
  },
  PostMessage {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
    body: String,
  },
  ToggleReaction {
    conversation: ConversationId,
    message: MessageId,
    emoji: String,
  },
  MarkRead {
    conversation: ConversationId,
  },
  MarkReadThrough {
    conversation: ConversationId,
    message: MessageId,
  },
  MarkReactionsSeen {
    conversation: ConversationId,
    messages: Vec<MessageId>,
  },
  LoadOlderHistory {
    conversation: ConversationId,
  },
  /// [`ChatBackend::request_history_at`].
  RequestHistoryAt {
    conversation: ConversationId,
    at: i64,
  },
  /// [`ChatBackend::fill_history_gap`]: the hole after `after`.
  FillHistoryGap {
    conversation: ConversationId,
    after: MessageId,
    edge: crate::model::GapEdge,
  },
  SetFavorite {
    conversation: ConversationId,
    is_favorite: bool,
  },
  SetPresence {
    presence: PresenceStatus,
    /// When a timed presence (quick do-not-disturb) ends; without it the presence stays.
    #[serde(default)]
    maybe_until: Option<TimestampMs>,
  },
  SetCustomStatus {
    #[serde(default)]
    maybe_status: Option<CustomStatus>,
  },
  /// Everything in the activity feed counts as read.
  MarkActivityRead,
  SetLastSeenVisibility {
    visibility: LastSeenVisibility,
  },
  RefreshCallHistory,
  /// Ask once more for a list that could not be read ([`ChatBackend::retry_list`]).
  RetryList {
    list: LoadingList,
  },
  /// Fetch this user's device list again (the devices settings were opened).
  RefreshOwnDevices,
  /// Read again how far the other members read (a DM was opened, or the connection came back
  /// while it is open): receipts that arrived while offline were missed.
  RefreshReadReceipts {
    conversation: ConversationId,
  },
  /// Sign out one of this user's other devices.
  RevokeOwnDevice {
    device: DeviceId,
  },
  /// Rename one of this user's devices (issue #409).
  RenameOwnDevice {
    device: DeviceId,
    name: String,
  },
  /// Ask the server to send a test push to one of this user's devices; the outcome shows in the
  /// device list.
  TestPushOwnDevice {
    device: DeviceId,
  },
  /// Founds a new channel (and its encryption group) in a space.
  CreateChannel {
    space: SpaceId,
    name: String,
  },
  /// Opens, or finds, the direct message with one person.
  OpenDm {
    user: UserId,
  },
  /// Opens, or finds, the group DM with exactly these people (and the user).
  OpenGroupDm {
    users: Vec<UserId>,
  },
  /// Adds a person to a conversation and gives them the history the policy allows.
  AddMember {
    conversation: ConversationId,
    user: UserId,
  },
  /// Signs and publishes a workspace policy version. Owners and admins form the first signed roster
  /// when the workspace has none yet (the signer becomes the root of trust).
  PublishPolicy {
    /// The policy the editor started from; the core refuses to sign unless it is the one it verified.
    base: teamcraft_proto::WorkspacePolicy,
    policy: teamcraft_proto::WorkspacePolicy,
    #[serde(default)]
    owners: Vec<UserId>,
    #[serde(default)]
    admins: Vec<UserId>,
  },
  /// Signs and publishes the admin roster as the next version (owners only, admin.md §2.3). The
  /// core refuses a roster without an owner and a signer who isn't an owner.
  PublishRoster {
    /// The roster version the editor started from; the core signs nothing if a newer one arrived.
    base_version: u64,
    members: Vec<crate::admin::RosterEntry>,
  },
  /// Wraps the key backup with a new recovery passphrase (the old one stops working for recovery).
  ChangePassphrase {
    passphrase: SecretText,
  },
  /// Adds a wrap of the key backup under the recovery key of a kit being made, before the kit is
  /// shown or saved: from then on the kit opens the backup, even if the setup never finishes. The
  /// other factors stay; an earlier unfinished setup's kit is replaced (e2ee.md §6.5.4).
  StageRecoveryKey {
    recovery_key: SecretText,
  },
  /// Wraps the key backup with the recovery key of a new recovery kit the user saved; the previous
  /// kit and a legacy passphrase stop working for recovery (e2ee.md §6.5.7).
  SetRecoveryKey {
    recovery_key: SecretText,
  },
  /// Replaces the backup key with a fresh one protected by a new recovery kit the user saved
  /// (e2ee.md §6.6): the old kit, a passphrase and passkeys stop working; the user's other devices
  /// receive the new key.
  RotateBackupKey {
    recovery_key: SecretText,
  },
  /// Browser: wraps the backup key with a passkey's PRF output (e2ee.md §6.2.1).
  AddPasskey {
    #[serde(flatten)]
    passkey: PasskeyWire,
    prf_output: SecretText,
  },
  /// Stops a passkey (by its base64url credential ID) from opening the backup.
  RemovePasskey {
    credential_id: String,
  },
  /// This device became idle (no input for a while) or active again; the server shows idle devices
  /// as away (docs/gateway.md).
  SetActivity {
    is_idle: bool,
  },
  /// Whether the user is looking at this session (window focused and visible, recent input, screen
  /// not locked); repeated while attentive (notifications.md, "Attention").
  SetAttention {
    is_attentive: bool,
  },
  /// The user compared the keys and accepts the contact's new identity key: the one with the
  /// fingerprint they were shown, and no other the server may have shown since (e2ee.md §3).
  AcceptKeyChange {
    user: UserId,
    fingerprint: String,
  },
  /// An admin adds themselves to a conversation (subject to the policy's `admin_self_join`).
  AdminJoinChannel {
    conversation: ConversationId,
  },
  /// Extends a guest's membership of a space (issue #212).
  ExtendGuest {
    space: SpaceId,
    user: UserId,
    expires_at_ms: i64,
  },
  /// Closes the notice that the user became the sponsor of guests (issue #212).
  AcknowledgeSponsorships {
    through_ms: i64,
  },
  /// An admin asks the owners of a private channel to let them in (admin.md §2.4).
  RequestAdminJoin {
    conversation: ConversationId,
  },
  WithdrawAdminJoin {
    conversation: ConversationId,
  },
  /// A channel owner lets an admin in who asked, sharing `history` (older UIs send none: from the
  /// join on, what a self-join gets).
  ApproveAdminJoin {
    conversation: ConversationId,
    user: UserId,
    #[serde(default = "history_from_join")]
    history: HistoryPolicy,
  },
  DeclineAdminJoin {
    conversation: ConversationId,
    user: UserId,
  },
  /// An admin removes a deactivated user from all chats: signed removals per channel, then the
  /// server's step (admin.md §3.2.1).
  AdminRemoveFromAllChats {
    user: UserId,
  },
  /// An admin deletes an account: signed removals per channel, then `DELETE /admin/users/{id}`
  /// (admin.md §3.2.1).
  AdminDeleteUser {
    user: UserId,
    /// What the admin chose for the channels where the user is the only channel admin (#2784).
    #[serde(default)]
    decisions: Vec<teamcraft_proto::LastAdminDecision>,
  },
  /// An admin removes a user left over in the encryption group of a conversation this device is in
  /// (issue #734).
  AdminRemoveGroupLeftover {
    conversation: ConversationId,
    user: UserId,
  },
  /// An admin's step in organization recovery (e2ee.md §6.3.1), verified and carried out by the core.
  OrgRecovery {
    step: teamcraft_proto::org_recovery_overview::OrgRecoveryStep,
  },
  /// An admin's step in resetting a person's encryption (e2ee.md §6.7), signed by the core.
  IdentityReset {
    step: teamcraft_proto::identity_reset_overview::IdentityResetStep,
  },
  /// An owner forgets the identity provider account noted for a member whose own app signs in with
  /// another one (`RoleSigningIssue::Contradictory`, e2ee.md §3.1.4, issue #1880): only a token
  /// issued afterwards notes an account for them again.
  ForgetProviderAccount {
    user: UserId,
  },
  // The actions of crate::actions; `apply_to` runs them on a backend.
  SendMessage {
    message: OutgoingMessage,
  },
  EditMessage {
    conversation: ConversationId,
    message: MessageId,
    body: String,
  },
  DeleteMessage {
    conversation: ConversationId,
    message: MessageId,
  },
  ForwardMessage {
    from: ConversationId,
    message: MessageId,
    to: ConversationId,
    #[serde(default)]
    comment: String,
    /// Only this file of the message (issue #241).
    #[serde(rename = "attachment", default, skip_serializing_if = "Option::is_none")]
    maybe_attachment: Option<AttachmentId>,
  },
  SetPinned {
    conversation: ConversationId,
    message: MessageId,
    is_pinned: bool,
  },
  SetSaved {
    conversation: ConversationId,
    message: MessageId,
    is_saved: bool,
  },
  MarkVoicePlayed {
    conversation: ConversationId,
    message: MessageId,
  },
  /// Sends a poll (issue #205).
  PostPoll {
    conversation: ConversationId,
    poll: crate::polls::NewPoll,
  },
  /// Votes in a poll; no choices withdraw the vote.
  VoteInPoll {
    conversation: ConversationId,
    message: MessageId,
    choices: Vec<u32>,
  },
  ClosePoll {
    conversation: ConversationId,
    message: MessageId,
  },
  /// A picture file for the user's backgrounds (JPEG or PNG; the host normalizes it).
  AddBackgroundImage {
    name: String,
    picture: Base64Bytes,
  },
  DeleteBackgroundImage {
    id: BackgroundId,
  },
  /// Owners: an organization background (JPEG or PNG; the host normalizes it).
  AddOrgBackground {
    name: String,
    picture: Base64Bytes,
  },
  DeleteOrgBackground {
    id: OrgBackgroundId,
  },
  SetOrgBackgroundRule {
    rule: OrgBackgroundRule,
  },
  /// The UI needs the custom emoji (issue #207).
  WantCustomEmoji,
  /// Admins: custom emoji (issue #207), signed by the host's core.
  AddCustomEmoji {
    shortcode: String,
    picture: Base64Bytes,
  },
  RenameCustomEmoji {
    id: teamcraft_proto::CustomEmojiId,
    shortcode: String,
  },
  DeleteCustomEmoji {
    id: teamcraft_proto::CustomEmojiId,
  },
  /// The UI needs the sticker packs (issue #2132).
  WantStickerPacks,
  /// Sends a sticker (issue #2132).
  PostSticker {
    conversation: ConversationId,
    #[serde(rename = "thread", default, skip_serializing_if = "Option::is_none")]
    maybe_thread: Option<ThreadId>,
    sticker: teamcraft_proto::StickerRef,
    fallback: String,
  },
  /// Admins: sticker packs (issue #2132), signed by the host's core.
  CreateStickerPack {
    name: String,
  },
  AddSticker {
    pack: teamcraft_proto::StickerPackKey,
    name: String,
    alt: String,
    picture: Base64Bytes,
  },
  ChangeStickerPack {
    pack: teamcraft_proto::StickerPackKey,
    change: teamcraft_proto::StickerPackChange,
  },
  DeleteStickerPack {
    pack: teamcraft_proto::StickerPackKey,
  },
  MarkUnread {
    conversation: ConversationId,
    from: MessageId,
  },
  SetDraft {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
    body: String,
  },
  AttachDraftFiles {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
    files: Vec<OutgoingFile>,
    #[serde(default)]
    travel: DraftFileTravel,
  },
  RemoveDraftFile {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
    id: String,
  },
  DiscardDraft {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
  },
  /// What the composer's draft says now, for its link preview (#2073).
  UpdateComposerLink {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
    body: String,
  },
  /// The remove button of the composer's link preview.
  RemoveComposerLinkPreview {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
  },
  /// What the conversation's composer replies to (#1115), kept on this device; `None` forgets it.
  SetDraftReply {
    conversation: ConversationId,
    #[serde(default)]
    maybe_reply: Option<DraftReply>,
  },
  /// The user's own reminders (docs/reminders.md).
  Reminder {
    command: crate::reminders::ReminderCommand,
  },
  /// Keeps the message for `due_at` (server time, docs/scheduled-messages.md); it can't have files.
  ScheduleMessage {
    message: OutgoingMessage,
    due_at: TimestampMs,
  },
  UpdateScheduled {
    id: ScheduledMessageId,
    body: String,
    due_at: TimestampMs,
  },
  CancelScheduled {
    id: ScheduledMessageId,
  },
  SendScheduledNow {
    id: ScheduledMessageId,
  },
  /// "Report a problem" (docs/bug-reports.md).
  SendBugReport {
    report: crate::bug_report::BugReport,
  },
  Acknowledge {
    conversation: ConversationId,
    message: MessageId,
  },
  RetrySend {
    conversation: ConversationId,
    message: MessageId,
  },
  /// The user is typing (send while the text changes; the core throttles to one per few seconds),
  /// with `maybe_thread` a reply in that thread.
  Typing {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
  },
  DiscardUnsent {
    conversation: ConversationId,
    message: MessageId,
  },
  CancelUpload {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
  },
  CancelMessageUpload {
    conversation: ConversationId,
    message: MessageId,
  },
  DownloadFile {
    conversation: ConversationId,
    message: MessageId,
  },
  DownloadAttachment {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
  },
  ControlDownload {
    file_id: String,
    control: crate::actions::DownloadControl,
  },
  CreateShareLink {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
    options: ShareLinkOptions,
  },
  RevokeShareLink {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
    share_id: String,
  },
  RefreshShareLinks {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
  },
  CreateSpace {
    space: NewSpace,
  },
  UpdateSpace {
    space: SpaceId,
    changes: SpaceChanges,
  },
  CreateChannelWith {
    channel: NewChannel,
  },
  UpdateChannel {
    conversation: ConversationId,
    changes: ChannelChanges,
  },
  JoinChannel {
    conversation: ConversationId,
  },
  SnoozeChannelInactivity {
    conversation: ConversationId,
  },
  JoinSpace {
    space: SpaceId,
  },
  LeaveChannel {
    conversation: ConversationId,
    #[serde(default)]
    deletes_if_last: bool,
  },
  DismissSuspectDeletions,
  DeleteChannel {
    conversation: ConversationId,
  },
  DeleteSpace {
    space: SpaceId,
  },
  PrepareSpaceDeletion {
    space: SpaceId,
  },
  CreateCategory {
    space: SpaceId,
    name: String,
  },
  RenameCategory {
    space: SpaceId,
    category: CategoryId,
    name: String,
  },
  DeleteCategory {
    space: SpaceId,
    category: CategoryId,
  },
  RemoveMember {
    conversation: ConversationId,
    user: UserId,
  },
  RetryRemoval {
    conversation: ConversationId,
    user: UserId,
  },
  DiscardRemoval {
    conversation: ConversationId,
    user: UserId,
  },
  RetryDmSetup {
    conversation: ConversationId,
  },
  SetUpMeetingChat {
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    invitees: crate::meeting_invitees::ChatInvitees,
  },
  UpdateMeetingChatMembers {
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    invitees: crate::meeting_invitees::ChatInvitees,
    removed: Vec<UserId>,
  },
  AddPeopleToCall {
    from: ConversationId,
    in_call: Vec<UserId>,
    added: Vec<UserId>,
    #[serde(rename = "title", default, skip_serializing_if = "Option::is_none")]
    maybe_title: Option<String>,
    key: teamcraft_proto::IdempotencyKey,
  },
  AcceptCallMove {
    from: ConversationId,
    to: ConversationId,
  },
  LetIntoMeetingChat {
    conversation: ConversationId,
    user: UserId,
  },
  PrepareGuestLink {
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
  },
  LetGuestIntoMeetingChat {
    conversation: ConversationId,
    guest: UserId,
    knock_fingerprint: String,
    access_ends_at_ms: i64,
  },
  PrepareGuestKeyCode {
    guest: UserId,
  },
  NoteMeetingLobby {
    meeting: teamcraft_proto::MeetingId,
    has_lobby: bool,
  },
  NoteMeetingSchedule {
    meeting: teamcraft_proto::MeetingId,
    note: crate::meeting_schedule::ScheduleNote,
  },
  ForgetMeetingRecords {
    meeting: teamcraft_proto::MeetingId,
  },
  ReopenMeetingRecords {
    meeting: teamcraft_proto::MeetingId,
    organizer: UserId,
  },
  SyncMeetingAdmitters {
    meeting: teamcraft_proto::MeetingId,
    conversation: ConversationId,
    server_times: crate::meeting_schedule::MeetingTimes,
  },
  CheckMeetingAdmission {
    conversation: ConversationId,
  },
  /// [`ChatBackend::change_meeting_hosts`].
  ChangeMeetingHosts {
    change: crate::meeting_hosts::MeetingHostsChange,
  },
  SetBookmarks {
    conversation: ConversationId,
    bookmarks: Vec<crate::model::Bookmark>,
  },
  /// [`ChatBackend::edit_canvas`].
  EditCanvas {
    conversation: ConversationId,
    #[serde(rename = "page", default, skip_serializing_if = "Option::is_none")]
    maybe_page: Option<teamcraft_proto::CanvasPageId>,
    update: teamcraft_proto::Base64Bytes,
    #[serde(default)]
    is_snapshot: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mentions: Vec<UserId>,
  },
  /// [`ChatBackend::note_canvas_pages`].
  NoteCanvasPages {
    conversation: ConversationId,
    #[serde(default)]
    listed: Vec<teamcraft_proto::CanvasPageId>,
    #[serde(default)]
    deleted: Vec<teamcraft_proto::CanvasPageId>,
  },
  /// [`ChatBackend::announce_canvas`]: passing like typing ([`Self::canvas_announcement`]).
  AnnounceCanvas {
    conversation: ConversationId,
    note: crate::model::CanvasPresenceNote,
  },
  /// [`ChatBackend::compact_canvas`].
  CompactCanvas {
    conversation: ConversationId,
    #[serde(rename = "page", default, skip_serializing_if = "Option::is_none")]
    maybe_page: Option<teamcraft_proto::CanvasPageId>,
    revision: u64,
    merged: teamcraft_proto::Base64Bytes,
    #[serde(default)]
    history: Vec<crate::canvas::CanvasMark>,
  },
  AddIntegrationSource {
    conversation: ConversationId,
    source: crate::model::NewIntegrationSource,
  },
  RevokeIntegrationSource {
    conversation: ConversationId,
    source: teamcraft_proto::SourceId,
  },
  RenameIntegrationSource {
    conversation: ConversationId,
    source: teamcraft_proto::SourceId,
    name: String,
  },
  SetIntegrationSourcePicture {
    conversation: ConversationId,
    source: teamcraft_proto::SourceId,
    #[serde(rename = "picture", default, skip_serializing_if = "Option::is_none")]
    maybe_picture: Option<teamcraft_proto::Base64Bytes>,
  },
  RequestNotetaker {
    conversation: ConversationId,
    request: teamcraft_proto::NotetakerRequest,
  },
  AddMemberWithHistory {
    conversation: ConversationId,
    user: UserId,
    history: HistoryPolicy,
  },
  InviteToSpace {
    invite: SpaceInvite,
  },
  AddSpaceMembers {
    space: SpaceId,
    users: Vec<UserId>,
    is_guest: bool,
  },
  RefreshSpaceRoster {
    space: SpaceId,
  },
  AddPeopleToChannel {
    conversation: ConversationId,
    people: Vec<(UserId, bool)>,
    history: HistoryPolicy,
    joins_space: bool,
  },
  SetSpaceRole {
    space: SpaceId,
    user: UserId,
    role: crate::model::SpaceRole,
  },
  SetChannelRole {
    conversation: ConversationId,
    user: UserId,
    role: crate::model::ChannelRole,
  },
  SignReviewedChannelRoles {
    conversation: ConversationId,
    roles: Vec<(UserId, crate::model::ChannelRole)>,
    at_cursor: u64,
  },
  RefreshChannelRoles {
    conversation: ConversationId,
  },
  RefreshChannelAnchor {
    conversation: ConversationId,
  },
  RemoveSpaceMember {
    space: SpaceId,
    user: UserId,
  },
  RevokeSpaceInvite {
    space: SpaceId,
    invite: crate::model::InviteId,
  },
  ResendSpaceInvite {
    space: SpaceId,
    invite: crate::model::InviteId,
  },
  SetThreadFollowed {
    conversation: ConversationId,
    thread: ThreadId,
    is_followed: bool,
  },
  MarkThreadRead {
    conversation: ConversationId,
    thread: ThreadId,
  },
  SaveSearch {
    name: String,
    query: String,
  },
  DeleteSavedSearch {
    id: u64,
  },
  WriteSettings {
    writes: Vec<SettingWrite>,
  },
}

/// How soon the UI wants a file's bytes (`core_attachment`): the image viewer before the previews.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentPriority {
  /// A preview in the conversation: in turn.
  #[default]
  Background,
  /// The user opened it.
  Now,
}

/// An admin let in without an explicit choice gets what a self-join gets (e2ee.md §4.7).
fn history_from_join() -> HistoryPolicy {
  HistoryPolicy::FromJoin
}

impl ChatAction {
  /// A change that is written to the outbox and sent from there: a new message, an edit, a delete,
  /// a reaction, a pin, a forward. The host answers it once it is in the outbox and sends it
  /// afterwards, so it shows at once, also while a sync or an upload holds the client (issue
  /// #778). Nothing of it needs the network or the client's keys to be shown: the outbox entry
  /// is the user's intent, kept across restarts and sent in order.
  pub fn is_outbox_write(&self) -> bool {
    matches!(
      self,
      Self::SendMessage { .. }
        | Self::PostMessage { .. }
        | Self::EditMessage { .. }
        | Self::DeleteMessage { .. }
        | Self::ToggleReaction { .. }
        | Self::ForwardMessage { .. }
        | Self::SetPinned { .. }
        | Self::PostPoll { .. }
        | Self::PostSticker { .. }
        | Self::VoteInPoll { .. }
        | Self::ClosePoll { .. }
    )
  }

  /// A word about the notes a page's editor shows ([`ChatBackend::announce_canvas`]). Passing like
  /// typing: the host seals and sends it on the open gateway connection right away, tells the UI of
  /// no change, and drops it while offline or busy connecting (a late word would be wrong).
  pub fn canvas_announcement(&self) -> Option<(ConversationId, &crate::model::CanvasPresenceNote)> {
    match self {
      Self::AnnounceCanvas { conversation, note } => Some((*conversation, note)),
      _ => None,
    }
  }

  /// Where a typing announcement is: its conversation, and the thread for a reply. It is passing
  /// and changes nothing stored or shown: the host sends it on the open gateway connection right
  /// away, tells the UI of no change, and drops it while offline or busy connecting (a late
  /// indicator would be wrong).
  pub fn typing_place(&self) -> Option<(ConversationId, Option<ThreadId>)> {
    match self {
      Self::Typing {
        conversation,
        maybe_thread,
      } => Some((*conversation, *maybe_thread)),
      _ => None,
    }
  }

  /// What kind of action this is (`SendMessage`), for logs and errors: never what is in it, which can
  /// be a message's text or a key.
  pub fn kind_name(&self) -> String {
    let mut name = VariantName::default();
    // The error is how the writer ends at the first character after the name.
    let _ = write!(name, "{self:?}");
    name.0
  }

  /// Runs the action on a backend. The original actions are left to the host, which handles
  /// some of them itself (enrollment state, admin flows); returns them back.
  pub fn apply_to(self, backend: &(impl ChatBackend + SearchBackend)) -> Option<Self> {
    match self {
      Self::Calendar { command } => backend.calendar_command(command),
      Self::PostMessage {
        conversation,
        maybe_thread,
        body,
      } => backend.post_message(conversation, maybe_thread, &body),
      Self::ToggleReaction {
        conversation,
        message,
        emoji,
      } => backend.toggle_reaction(conversation, message, &emoji),
      Self::MarkRead { conversation } => backend.mark_read(conversation),
      Self::MarkReadThrough {
        conversation,
        message,
      } => backend.mark_read_through(conversation, message),
      Self::MarkReactionsSeen {
        conversation,
        messages,
      } => backend.mark_reactions_seen(conversation, messages),
      Self::LoadOlderHistory { conversation } => backend.load_older_history(conversation),
      Self::RequestHistoryAt { conversation, at } => backend.request_history_at(conversation, at),
      Self::FillHistoryGap {
        conversation,
        after,
        edge,
      } => {
        let maybe_gap = backend
          .history_gaps(conversation)
          .into_iter()
          .find(|gap| gap.after == after);
        if let Some(gap) = maybe_gap {
          backend.fill_history_gap(conversation, gap, edge);
        }
      },
      Self::SetFavorite {
        conversation,
        is_favorite,
      } => backend.set_favorite(conversation, is_favorite),
      Self::SetPresence {
        presence,
        maybe_until,
      } => backend.set_presence_until(presence, maybe_until),
      Self::SetCustomStatus { maybe_status } => backend.set_custom_status(maybe_status),
      Self::MarkActivityRead => backend.mark_activity_read(),
      Self::ExtendGuest {
        space,
        user,
        expires_at_ms,
      } => backend.extend_guest(space, user, expires_at_ms),
      Self::AcknowledgeSponsorships { through_ms } => backend.acknowledge_sponsorships(through_ms),
      Self::RequestAdminJoin { conversation } => backend.request_admin_join(conversation),
      Self::WithdrawAdminJoin { conversation } => backend.withdraw_admin_join(conversation),
      Self::ApproveAdminJoin {
        conversation,
        user,
        history,
      } => backend.approve_admin_join(conversation, user, history),
      Self::DeclineAdminJoin { conversation, user } => backend.decline_admin_join(conversation, user),
      Self::SetLastSeenVisibility { visibility } => backend.set_last_seen_visibility(visibility),
      Self::RefreshCallHistory => backend.refresh_call_history(),
      Self::RetryList { list } => backend.retry_list(&list),
      Self::RefreshOwnDevices => backend.refresh_own_devices(),
      Self::RefreshReadReceipts { conversation } => backend.refresh_read_receipts(conversation),
      Self::RevokeOwnDevice { device } => backend.revoke_own_device(device),
      Self::RenameOwnDevice { device, name } => backend.rename_own_device(device, name),
      Self::TestPushOwnDevice { device } => backend.test_push_own_device(device),
      Self::SetThreadFollowed {
        conversation,
        thread,
        is_followed,
      } => backend.set_thread_followed(conversation, thread, is_followed),
      Self::MarkThreadRead { conversation, thread } => backend.mark_thread_read(conversation, thread),
      Self::SendMessage { message } => backend.send_message(message),
      Self::EditMessage {
        conversation,
        message,
        body,
      } => backend.edit_message(conversation, message, &body),
      Self::DeleteMessage {
        conversation,
        message,
      } => backend.delete_message(conversation, message),
      Self::ForwardMessage {
        from,
        message,
        to,
        comment,
        maybe_attachment,
      } => match maybe_attachment {
        Some(attachment) => backend.forward_attachment(from, message, attachment, to, &comment),
        None => backend.forward_message(from, message, to, &comment),
      },
      Self::SetPinned {
        conversation,
        message,
        is_pinned,
      } => backend.set_pinned(conversation, message, is_pinned),
      Self::SetSaved {
        conversation,
        message,
        is_saved,
      } => backend.set_saved(conversation, message, is_saved),
      Self::MarkVoicePlayed {
        conversation,
        message,
      } => backend.mark_voice_played(conversation, message),
      Self::PostPoll { conversation, poll } => backend.post_poll(conversation, poll),
      Self::VoteInPoll {
        conversation,
        message,
        choices,
      } => backend.vote_in_poll(conversation, message, choices),
      Self::ClosePoll {
        conversation,
        message,
      } => backend.close_poll(conversation, message),
      Self::AddBackgroundImage { name, picture } => backend.add_background_image(&name, picture.into_vec()),
      Self::DeleteBackgroundImage { id } => backend.delete_background_image(id),
      Self::AddOrgBackground { name, picture } => backend.add_org_background(&name, picture.into_vec()),
      Self::DeleteOrgBackground { id } => backend.delete_org_background(id),
      Self::SetOrgBackgroundRule { rule } => backend.set_org_background_rule(rule),
      Self::WantCustomEmoji => backend.want_custom_emoji(),
      Self::AddCustomEmoji { shortcode, picture } => backend.add_custom_emoji(&shortcode, picture.into_vec()),
      Self::RenameCustomEmoji { id, shortcode } => backend.rename_custom_emoji(id, &shortcode),
      Self::DeleteCustomEmoji { id } => backend.delete_custom_emoji(id),
      Self::WantStickerPacks => backend.want_sticker_packs(),
      Self::PostSticker {
        conversation,
        maybe_thread,
        sticker,
        fallback,
      } => backend.post_sticker(conversation, maybe_thread, sticker, fallback),
      Self::CreateStickerPack { name } => backend.create_sticker_pack(&name),
      Self::AddSticker {
        pack,
        name,
        alt,
        picture,
      } => backend.add_sticker(pack, &name, &alt, picture.into_vec()),
      Self::ChangeStickerPack { pack, change } => backend.change_sticker_pack(pack, change),
      Self::DeleteStickerPack { pack } => backend.delete_sticker_pack(pack),
      Self::MarkUnread { conversation, from } => backend.mark_unread(conversation, from),
      Self::SetDraft {
        conversation,
        maybe_thread,
        body,
      } => backend.set_draft(conversation, maybe_thread, &body),
      Self::AttachDraftFiles {
        conversation,
        maybe_thread,
        files,
        travel,
      } => backend.attach_draft_files(conversation, maybe_thread, files, travel),
      Self::RemoveDraftFile {
        conversation,
        maybe_thread,
        id,
      } => backend.remove_draft_file(conversation, maybe_thread, &id),
      Self::DiscardDraft {
        conversation,
        maybe_thread,
      } => backend.discard_draft(conversation, maybe_thread),
      Self::UpdateComposerLink {
        conversation,
        maybe_thread,
        body,
      } => backend.update_composer_link(conversation, maybe_thread, &body),
      Self::RemoveComposerLinkPreview {
        conversation,
        maybe_thread,
      } => backend.remove_composer_link_preview(conversation, maybe_thread),
      Self::SetDraftReply {
        conversation,
        maybe_reply,
      } => backend.set_draft_reply(conversation, maybe_reply),
      Self::Reminder { command } => backend.reminder_command(command),
      Self::ScheduleMessage { message, due_at } => backend.schedule_message(message, due_at),
      Self::UpdateScheduled { id, body, due_at } => backend.update_scheduled(id, &body, due_at),
      Self::CancelScheduled { id } => backend.cancel_scheduled(id),
      Self::SendScheduledNow { id } => backend.send_scheduled_now(id),
      Self::SendBugReport { report } => backend.send_bug_report(report),
      Self::Acknowledge {
        conversation,
        message,
      } => backend.acknowledge(conversation, message),
      Self::RetrySend {
        conversation,
        message,
      } => backend.retry_send(conversation, message),
      Self::Typing {
        conversation,
        maybe_thread,
      } => backend.notify_typing(conversation, maybe_thread),
      Self::DiscardUnsent {
        conversation,
        message,
      } => backend.discard_unsent(conversation, message),
      Self::CancelUpload {
        conversation,
        message,
        file_id,
      } => backend.cancel_upload(conversation, message, &file_id),
      Self::CancelMessageUpload {
        conversation,
        message,
      } => backend.cancel_message_upload(conversation, message),
      Self::DownloadFile {
        conversation,
        message,
      } => backend.download_file(conversation, message),
      Self::DownloadAttachment {
        conversation,
        message,
        file_id,
      } => backend.download_attachment(conversation, message, &file_id),
      Self::ControlDownload { file_id, control } => backend.control_download(&file_id, control),
      Self::CreateShareLink {
        conversation,
        message,
        file_id,
        options,
      } => backend.create_share_link(conversation, message, &file_id, options),
      Self::RevokeShareLink {
        conversation,
        message,
        file_id,
        share_id,
      } => backend.revoke_share_link(conversation, message, &file_id, &share_id),
      Self::RefreshShareLinks {
        conversation,
        message,
        file_id,
      } => backend.refresh_share_links(conversation, message, &file_id),
      Self::CreateSpace { space } => backend.create_space(space),
      Self::UpdateSpace { space, changes } => backend.update_space(space, changes),
      Self::CreateChannelWith { channel } => backend.create_channel_with(channel),
      Self::UpdateChannel {
        conversation,
        changes,
      } => backend.update_channel(conversation, changes),
      Self::JoinChannel { conversation } => backend.join_channel(conversation),
      Self::SnoozeChannelInactivity { conversation } => backend.snooze_channel_inactivity(conversation),
      Self::JoinSpace { space } => backend.join_space(space),
      Self::LeaveChannel {
        conversation,
        deletes_if_last,
      } => backend.leave_channel(conversation, deletes_if_last),
      Self::DismissSuspectDeletions => backend.dismiss_suspect_deletions(),
      Self::DeleteChannel { conversation } => backend.delete_channel(conversation),
      Self::DeleteSpace { space } => backend.delete_space(space),
      Self::PrepareSpaceDeletion { space } => backend.prepare_space_deletion(space),
      Self::CreateCategory { space, name } => backend.create_category(space, &name),
      Self::RenameCategory {
        space,
        category,
        name,
      } => backend.rename_category(space, category, &name),
      Self::DeleteCategory { space, category } => backend.delete_category(space, category),
      Self::AddMemberWithHistory {
        conversation,
        user,
        history,
      } => backend.add_member_with_history(conversation, user, history),
      Self::RemoveMember { conversation, user } => backend.remove_member(conversation, user),
      Self::RetryRemoval { conversation, user } => backend.retry_removal(conversation, user),
      Self::DiscardRemoval { conversation, user } => backend.discard_removal(conversation, user),
      Self::RetryDmSetup { conversation } => backend.retry_dm_setup(conversation),
      Self::SetUpMeetingChat {
        conversation,
        meeting,
        invitees,
      } => backend.set_up_meeting_chat(conversation, meeting, invitees),
      Self::UpdateMeetingChatMembers {
        conversation,
        meeting,
        invitees,
        removed,
      } => backend.update_meeting_chat_members(conversation, meeting, invitees, removed),
      Self::AddPeopleToCall {
        from,
        in_call,
        added,
        maybe_title,
        key,
      } => backend.add_people_to_call(from, in_call, added, maybe_title, key),
      Self::AcceptCallMove { from, to } => backend.accept_call_move(from, to),
      Self::LetIntoMeetingChat { conversation, user } => backend.let_into_meeting_chat(conversation, user),
      Self::PrepareGuestLink {
        conversation,
        meeting,
      } => backend.prepare_guest_link(conversation, meeting),
      Self::LetGuestIntoMeetingChat {
        conversation,
        guest,
        knock_fingerprint,
        access_ends_at_ms,
      } => backend.let_guest_into_meeting_chat(conversation, guest, knock_fingerprint, access_ends_at_ms),
      Self::PrepareGuestKeyCode { guest } => backend.prepare_guest_key_code(guest),
      Self::NoteMeetingLobby { meeting, has_lobby } => backend.note_meeting_lobby(meeting, has_lobby),
      Self::NoteMeetingSchedule { meeting, note } => backend.note_meeting_schedule(meeting, note),
      Self::ForgetMeetingRecords { meeting } => backend.forget_meeting_records(meeting),
      Self::ReopenMeetingRecords { meeting, organizer } => backend.reopen_meeting_records(meeting, organizer),
      Self::SyncMeetingAdmitters {
        meeting,
        conversation,
        server_times,
      } => backend.sync_meeting_admitters(meeting, conversation, server_times),
      Self::CheckMeetingAdmission { conversation } => backend.check_meeting_admission(conversation),
      Self::ChangeMeetingHosts { change } => backend.change_meeting_hosts(change),
      Self::SetBookmarks {
        conversation,
        bookmarks,
      } => backend.set_bookmarks(conversation, bookmarks),
      Self::EditCanvas {
        conversation,
        maybe_page,
        update,
        is_snapshot,
        mentions,
      } => backend.edit_canvas(
        conversation,
        maybe_page.as_ref(),
        update.into_vec(),
        is_snapshot,
        mentions,
      ),
      Self::NoteCanvasPages {
        conversation,
        listed,
        deleted,
      } => backend.note_canvas_pages(conversation, &listed, &deleted),
      Self::AnnounceCanvas { conversation, note } => backend.announce_canvas(conversation, note),
      Self::CompactCanvas {
        conversation,
        maybe_page,
        revision,
        merged,
        history,
      } => backend.compact_canvas(
        conversation,
        maybe_page.as_ref(),
        revision,
        merged.into_vec(),
        history,
      ),
      Self::AddIntegrationSource { conversation, source } => {
        backend.add_integration_source(conversation, source)
      },
      Self::RevokeIntegrationSource { conversation, source } => {
        backend.revoke_integration_source(conversation, source)
      },
      Self::RenameIntegrationSource {
        conversation,
        source,
        name,
      } => backend.rename_integration_source(conversation, source, name),
      Self::SetIntegrationSourcePicture {
        conversation,
        source,
        maybe_picture,
      } => backend.set_integration_source_picture(
        conversation,
        source,
        maybe_picture.map(teamcraft_proto::Base64Bytes::into_vec),
      ),
      Self::RequestNotetaker {
        conversation,
        request,
      } => backend.request_notetaker(conversation, request),
      Self::InviteToSpace { invite } => backend.invite_to_space(invite),
      Self::AddSpaceMembers {
        space,
        users,
        is_guest,
      } => backend.add_space_members(space, users, is_guest),
      Self::RefreshSpaceRoster { space } => backend.refresh_space_roster(space),
      Self::AddPeopleToChannel {
        conversation,
        people,
        history,
        joins_space,
      } => backend.add_people_to_channel(conversation, people, history, joins_space),
      Self::SetSpaceRole { space, user, role } => backend.set_space_role(space, user, role),
      Self::SetChannelRole {
        conversation,
        user,
        role,
      } => backend.set_channel_role(conversation, user, role),
      Self::SignReviewedChannelRoles {
        conversation,
        roles,
        at_cursor,
      } => backend.sign_reviewed_channel_roles(conversation, roles, at_cursor),
      Self::RefreshChannelRoles { conversation } => backend.refresh_channel_roles(conversation),
      Self::RefreshChannelAnchor { conversation } => backend.refresh_channel_anchor(conversation),
      Self::RemoveSpaceMember { space, user } => backend.remove_space_member(space, user),
      Self::RevokeSpaceInvite { space, invite } => backend.revoke_space_invite(space, invite),
      Self::ResendSpaceInvite { space, invite } => backend.resend_space_invite(space, invite),
      Self::SaveSearch { name, query } => backend.save_search(&name, &query),
      Self::DeleteSavedSearch { id } => backend.delete_saved_search(id),
      Self::WriteSettings { writes } => backend.write_settings(writes),
      original => return Some(original),
    }
    None
  }
}

/// Reads the UI asks a core outside it for, beyond [`ChatSnapshot`] and [`MessageWindow`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatQuery {
  /// The saved messages of one space, by the shared rule ([`crate::space_scope`]).
  SpaceSavedItems {
    space: SpaceId,
  },
  /// The newest files of one space's conversations, by the shared rule.
  SpaceFiles {
    space: SpaceId,
  },
  /// A page of the Files view ([`crate::files_query`]): the core reads only what the page shows
  /// (issue #1509).
  FilesPage {
    scope: FileScope,
    /// The [`FilesQuery::kind`]; `kind` names the query.
    filter: FileKind,
    sort: FileSort,
    #[serde(default)]
    starred: Vec<StarredFile>,
    max_files: usize,
    /// Whether the page carries the thumbnails (issue #2509); inline unless asked otherwise.
    #[serde(default, skip_serializing_if = "PageThumbnails::is_inline")]
    thumbnails: PageThumbnails,
    /// What the user searches for (issue #2513); the best matches come first then.
    #[serde(rename = "search", default, skip_serializing_if = "Option::is_none")]
    maybe_search: Option<Box<FileSearch>>,
  },
  /// The calls in one space's conversations, by the shared rule.
  SpaceCallHistory {
    space: SpaceId,
  },
  MessageExtras {
    conversation: ConversationId,
    messages: Vec<MessageId>,
  },
  PinnedMessages {
    conversation: ConversationId,
  },
  /// [`ChatBackend::canvas`].
  Canvas {
    conversation: ConversationId,
    #[serde(rename = "page", default, skip_serializing_if = "Option::is_none")]
    maybe_page: Option<teamcraft_proto::CanvasPageId>,
  },
  /// [`ChatBackend::page_mentions`].
  PageMentions,
  /// [`ChatBackend::canvas_peers`].
  CanvasPeers {
    conversation: ConversationId,
    #[serde(rename = "page", default, skip_serializing_if = "Option::is_none")]
    maybe_page: Option<teamcraft_proto::CanvasPageId>,
  },
  /// [`ChatBackend::conversation_file`].
  ConversationFile {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
  },
  /// The bytes of thumbnails the answers named ([`crate::thumbnails`], #2674).
  Thumbnails {
    keys: Vec<ThumbnailKey>,
  },
  SavedItems,
  /// [`ChatBackend::reminder_overview`].
  Reminders,
  /// [`ChatBackend::scheduled_overview`].
  ScheduledMessages,
  BackgroundImages,
  OrgBackgrounds,
  /// [`ChatBackend::org_recovery_overview`].
  OrgRecovery,
  /// [`ChatBackend::identity_reset_overview`].
  IdentityResets,
  CustomEmoji,
  CustomEmojiPicture {
    sha256: teamcraft_proto::CustomEmojiHash,
  },
  StickerPacks,
  StickerPicture {
    sha256: teamcraft_proto::CustomEmojiHash,
  },
  Permalink {
    conversation: ConversationId,
    message: MessageId,
  },
  ResolvePermalink {
    link: String,
  },
  LinkedMessage {
    link: String,
  },
  FirstUnread {
    conversation: ConversationId,
  },
  FeedPosition {
    conversation: ConversationId,
    message: MessageId,
  },
  UnseenReactions {
    conversation: ConversationId,
  },
  ExpiringGuests,
  NewSponsorships,
  NewestMessage {
    conversation: ConversationId,
  },
  IsWaitingForDevice {
    conversation: ConversationId,
  },
  /// [`ChatBackend::key_catch_up`].
  KeyCatchUp,
  /// [`ChatBackend::older_history`].
  OlderHistory {
    conversation: ConversationId,
  },
  /// [`ChatBackend::is_history_loaded`].
  IsHistoryLoaded {
    conversation: ConversationId,
    at: i64,
  },
  /// [`ChatBackend::history_gaps`].
  HistoryGaps {
    conversation: ConversationId,
  },
  /// [`ChatBackend::first_sync`].
  FirstSync,
  /// [`ChatBackend::space_deletion_preview`].
  SpaceDeletionPreview {
    space: SpaceId,
  },
  /// The `#fragment` values of a guest link to the meeting, once the core made them.
  GuestLinkFragment {
    meeting: teamcraft_proto::MeetingId,
  },
  GuestKeyCode {
    guest: UserId,
  },
  IsSignedMember {
    user: UserId,
  },
  IsMeetingGuest {
    conversation: ConversationId,
    user: UserId,
  },
  IsOpenByOwnRecord {
    meeting: teamcraft_proto::MeetingId,
  },
  AdmitsLinkArrivals {
    conversation: ConversationId,
    now_ms: i64,
  },
  /// [`ChatBackend::meeting_hosts_change`].
  MeetingHostsChange {
    conversation: ConversationId,
  },
  MembershipIssues {
    conversation: ConversationId,
  },
  MentionableGroups {
    conversation: ConversationId,
  },
  UnconfirmedRemovals,
  GroupLeftovers,
  /// [`ChatBackend::leavers_held_by_limit`].
  LeaversHeldByLimit,
  SuspectDeletions,
  Draft {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
  },
  /// The files attached to one draft.
  DraftFiles {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
  },
  /// The link preview under the composer's draft (#2073).
  ComposerLinkPreview {
    conversation: ConversationId,
    #[serde(default)]
    maybe_thread: Option<ThreadId>,
  },
  /// What the conversation's composer replies to, as a quote (#1115).
  DraftReply {
    conversation: ConversationId,
  },
  /// Every draft of one space or (`None`) of all conversations.
  Drafts {
    #[serde(default)]
    maybe_space: Option<SpaceId>,
  },
  /// The newest sent messages of one space or (`None`) of all conversations.
  SentMessages {
    #[serde(default)]
    maybe_space: Option<SpaceId>,
  },
  ConversationFiles {
    conversation: ConversationId,
  },
  ConversationMedia {
    conversation: ConversationId,
    anchor: MediaAnchor,
    max_messages: usize,
  },
  /// The newest links of a conversation ([`ChatBackend::conversation_links`]): the core reads them
  /// through its index (issue #609).
  ConversationLinks {
    conversation: ConversationId,
    limit: usize,
  },
  /// The newest files of a conversation ([`ChatBackend::conversation_files_page`]): the core reads
  /// them through its index (issue #1814).
  ConversationFilesPage {
    conversation: ConversationId,
    limit: usize,
    /// Whether the page carries the thumbnails (issue #2509); inline unless asked otherwise.
    #[serde(default, skip_serializing_if = "PageThumbnails::is_inline")]
    thumbnails: PageThumbnails,
  },
  ShareLinks {
    conversation: ConversationId,
    message: MessageId,
    file_id: String,
  },
  MaxUploadBytes,
  PollLimits,
  Downloads,
  BrowseChannels {
    space: SpaceId,
  },
  JoinableSpaces,
  SpaceMembers {
    space: SpaceId,
  },
  ChannelRoles {
    conversation: ConversationId,
  },
  IntegrationSources {
    conversation: ConversationId,
  },
  CanManageIntegrationSources,
  IntegrationSourcePicture {
    conversation: ConversationId,
    sha256: teamcraft_proto::SourcePictureHash,
  },
  ChannelRolesReview {
    conversation: ConversationId,
  },
  ChannelRoleAlarms,
  ChannelAnchorMarks {
    conversation: ConversationId,
  },
  SpaceInvites {
    space: SpaceId,
  },
  Categories {
    space: SpaceId,
  },
  /// A raw query in the search box syntax (`from:`, `in:`, ...).
  Search {
    query: String,
  },
  RecentMentions,
  SavedSearches,
  AccountSettings,
  Thread {
    conversation: ConversationId,
    thread: ThreadId,
  },
  FollowedThreads,
  IsThreadFollowed {
    conversation: ConversationId,
    thread: ThreadId,
  },
  SeenBy {
    conversation: ConversationId,
    message: MessageId,
  },
  TypingUsers {
    conversation: ConversationId,
  },
  /// Everyone typing anywhere (#882), one answer for the whole chat list.
  TypingNow,
  HasExternalPeople {
    conversation: ConversationId,
  },
  CallMoveOffer {
    from: ConversationId,
    to: ConversationId,
  },
  /// The newest announced move of the conversation's call (the latecomers' hint, #1321).
  MovedCall {
    conversation: ConversationId,
  },
  Activity,
  LastSeen {
    user: UserId,
  },
  Privacy,
  CallHistory,
  /// How far a list is ([`ChatBackend::list_load`]).
  ListLoad {
    list: LoadingList,
  },
  OwnDevices,
  /// People by name, the server's directory included ([`ChatBackend::search_people`]).
  SearchPeople {
    query: String,
  },
  /// [`ChatBackend::calendars`] and the marks.
  Calendars,
  /// [`ChatBackend::calendar_range`].
  CalendarRange {
    query: crate::calendar::view::RangeQuery,
  },
  /// [`ChatBackend::calendar_tasks`].
  CalendarTasks,
  /// [`ChatBackend::calendar_entry`].
  CalendarEntry {
    entry: crate::calendar::view::EntryRef,
  },
  /// [`ChatBackend::personal_calendar_settings`] and [`ChatBackend::calendar_conflicts`].
  CalendarSettings,
  /// [`ChatBackend::calendar_change_notices`].
  CalendarChangeNotices,
  /// [`ChatBackend::free_busy`].
  FreeBusy {
    lookup: crate::calendar::busy::FreeBusyLookup,
  },
  /// [`ChatBackend::space_pending_removals`].
  SpacePendingRemovals {
    space: SpaceId,
  },
  /// [`ChatBackend::calendar_access_rules`].
  CalendarAccessRules,
  /// [`ChatBackend::next_calendar_reminders`].
  CalendarReminders {
    now_ms: TimestampMs,
    #[serde(rename = "missed_since_ms", default, skip_serializing_if = "Option::is_none")]
    maybe_missed_since_ms: Option<TimestampMs>,
    #[serde(rename = "zone", default, skip_serializing_if = "Option::is_none")]
    maybe_zone: Option<String>,
    max: u32,
  },
  #[serde(other)]
  Unknown,
}

/// The answer to a [`ChatQuery`], same variant names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum ChatAnswer {
  FeedPosition {
    /// `None`: the message is no feed row.
    #[serde(rename = "index", default, skip_serializing_if = "Option::is_none")]
    maybe_index: Option<usize>,
  },
  UnseenReactions {
    unseen: crate::model::UnseenReactions,
  },
  ExpiringGuests {
    guests: Vec<teamcraft_proto::ExpiringGuestResponse>,
  },
  NewSponsorships {
    sponsorships: Vec<teamcraft_proto::NewSponsorshipResponse>,
  },
  Typing {
    typing: Vec<crate::model::TypingNow>,
  },
  KeyCatchUp {
    maybe_progress: Option<crate::model::KeyCatchUp>,
  },
  OlderHistory {
    older_history: crate::model::OlderHistory,
    /// The feed's rows when this was read: a mirror that holds fewer hasn't got the page yet.
    total: usize,
  },
  HistoryGaps {
    gaps: Vec<crate::model::HistoryGap>,
    /// The feed's rows when this was read, as for [`Self::OlderHistory`].
    total: usize,
  },
  FirstSync {
    maybe_progress: Option<crate::model::FirstSync>,
  },
  CallMoveOffer {
    maybe_offer: Option<CallMoveOffer>,
  },
  MovedCall {
    maybe_moved: Option<crate::notetaker::MovedCall>,
  },
  MessageExtras {
    extras: Vec<MessageExtras>,
  },
  Messages {
    messages: Vec<Message>,
  },
  Canvas {
    #[serde(default)]
    state: crate::canvas::CanvasState,
  },
  CanvasPeers {
    #[serde(default)]
    peers: Vec<crate::model::CanvasPeer>,
  },
  PageMentions {
    #[serde(default)]
    mentions: Vec<crate::model::PageMention>,
  },
  ConversationFile {
    #[serde(rename = "file", default, skip_serializing_if = "Option::is_none")]
    // Boxed: a file is far larger than the other answers.
    maybe_file: Option<Box<FileInfo>>,
  },
  Thumbnails {
    thumbnails: Vec<ThumbnailBytes>,
  },
  SavedItems {
    items: Vec<SavedItem>,
  },
  Reminders {
    reminders: crate::reminders::ReminderOverview,
  },
  ScheduledMessages {
    overview: ScheduledOverview,
  },
  BackgroundImages {
    images: Vec<BackgroundImageInfo>,
  },
  OrgBackgrounds {
    backgrounds: OrgBackgrounds,
  },
  OrgRecovery {
    #[serde(rename = "overview", default)]
    maybe_overview: Option<Box<teamcraft_proto::org_recovery_overview::OrgRecoveryOverview>>,
  },
  IdentityResets {
    overview: teamcraft_proto::identity_reset_overview::IdentityResetOverview,
  },
  CustomEmoji {
    set: crate::custom_emoji::CustomEmojiSet,
  },
  CustomEmojiPicture {
    #[serde(rename = "picture", default)]
    maybe_picture: Option<teamcraft_proto::Base64Bytes>,
  },
  StickerPacks {
    set: teamcraft_proto::StickerSet,
  },
  StickerPicture {
    #[serde(rename = "picture", default)]
    maybe_picture: Option<teamcraft_proto::Base64Bytes>,
  },
  Link {
    maybe_link: Option<String>,
  },
  SpaceDeletionPreview {
    #[serde(rename = "preview", default, skip_serializing_if = "Option::is_none")]
    maybe_preview: Option<crate::model::SpaceDeletionPreview>,
  },
  PermalinkTarget {
    maybe_target: Option<PermalinkTarget>,
  },
  LinkedMessage {
    maybe_linked: Option<LinkedMessage>,
  },
  Message {
    maybe_message: Option<MessageId>,
  },
  Draft {
    maybe_body: Option<String>,
  },
  DraftFiles {
    files: Vec<DraftFileItem>,
  },
  ComposerLinkPreview {
    preview: crate::actions::ComposerLinkPreview,
  },
  DraftReply {
    maybe_reply: Option<crate::actions::ReplyPreview>,
  },
  Drafts {
    drafts: Vec<DraftItem>,
  },
  SentMessages {
    sent: Vec<SentItem>,
  },
  Files {
    files: Vec<FileInfo>,
  },
  FilesPage {
    files: Vec<FileInfo>,
    has_more: bool,
    /// While searching, the matched parts of each file's name, one entry per file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    name_matches: Vec<Vec<CharRange>>,
  },
  MediaPage {
    page: MediaPage,
  },
  LinkPage {
    page: crate::links::LinkPage,
  },
  ShareLinks {
    links: Vec<ShareLink>,
  },
  Bytes {
    maybe_bytes: Option<u64>,
  },
  PollLimits {
    limits: crate::polls::PollLimits,
  },
  Downloads {
    entries: Vec<crate::actions::DownloadEntry>,
  },
  Channels {
    channels: Vec<BrowsableChannel>,
  },
  JoinableSpaces {
    spaces: Vec<crate::model::JoinableSpace>,
  },
  SpaceMembers {
    #[serde(default)]
    roster: crate::model::SpaceRoster,
  },
  ChannelRoles {
    #[serde(default)]
    members: Vec<crate::model::ChannelMember>,
  },
  IntegrationSources {
    #[serde(default)]
    sources: Vec<crate::model::IntegrationSource>,
  },
  CanManageIntegrationSources {
    #[serde(default)]
    can_manage: bool,
  },
  IntegrationSourcePicture {
    #[serde(rename = "picture", default)]
    maybe_picture: Option<teamcraft_proto::Base64Bytes>,
  },
  ChannelRolesReview {
    #[serde(default)]
    maybe_review: Option<crate::model::ChannelRolesReview>,
  },
  ChannelRoleAlarms {
    #[serde(default)]
    conversations: Vec<ConversationId>,
  },
  ChannelAnchorMarks {
    #[serde(default)]
    maybe_marks: Option<crate::model::ChannelAnchorMarks>,
  },
  SpaceInvites {
    invites: Vec<crate::model::PendingInvite>,
  },
  Categories {
    categories: Vec<CategoryInfo>,
  },
  SearchResults {
    results: SearchResults,
  },
  SearchHits {
    hits: Vec<SearchHit>,
  },
  SavedSearches {
    searches: Vec<SavedSearch>,
  },
  AccountSettings {
    settings: SyncedSettings,
  },
  Flag {
    value: bool,
  },
  HostsChange {
    maybe_state: Option<crate::meeting_hosts::HostsChangeState>,
  },
  Threads {
    threads: Vec<ThreadSummary>,
  },
  Users {
    users: Vec<UserId>,
  },
  People {
    people: Vec<User>,
  },
  Activity {
    feed: ActivityFeed,
  },
  LastSeen {
    maybe_at: Option<TimestampMs>,
  },
  Privacy {
    settings: PrivacySettings,
  },
  CallHistory {
    calls: Vec<CallHistoryItem>,
  },
  ListLoad {
    load: ListLoad,
  },
  Devices {
    devices: Vec<DeviceInfo>,
  },
  MentionableGroups {
    groups: Vec<MentionableGroup>,
  },
  MembershipIssues {
    issues: Vec<MembershipIssue>,
  },
  UnconfirmedRemovals {
    removals: Vec<(ConversationId, UserId)>,
  },
  SuspectDeletions {
    count: u32,
  },
  GroupLeftovers {
    leftovers: Vec<(ConversationId, UserId)>,
  },
  LeaversHeldByLimit {
    count: u32,
  },
  Calendars {
    calendars: Vec<crate::calendar::view::CalendarView>,
    mark: u64,
    reminders_mark: u64,
  },
  CalendarRange {
    range: crate::calendar::view::CalendarRange,
  },
  CalendarTasks {
    tasks: Vec<crate::calendar::view::OccurrenceView>,
  },
  CalendarEntry {
    #[serde(rename = "details", default, skip_serializing_if = "Option::is_none")]
    maybe_details: Option<Box<crate::calendar::view::EntryDetailsView>>,
  },
  CalendarSettings {
    settings: crate::calendar::settings::CalendarSettings,
    conflicts: Vec<crate::calendar::view::ConflictNotice>,
  },
  CalendarReminders {
    reminders: Vec<crate::calendar::view::ReminderView>,
  },
  CalendarChangeNotices {
    notices: Vec<crate::calendar::view::CalendarChangeNotice>,
  },
  FreeBusy {
    view: crate::calendar::busy::FreeBusyView,
  },
  SpacePendingRemovals {
    users: Vec<UserId>,
  },
  CalendarAccessRules {
    rules: crate::calendar::access::CalendarAccessRules,
  },
  Unsupported,
}

impl ChatQuery {
  /// Answers the query from a backend (the host side of the IPC).
  pub fn answer(self, backend: &(impl ChatBackend + SearchBackend)) -> ChatAnswer {
    match self.answer_general(backend) {
      Ok(answer) => answer,
      Err(calendar) => calendar.answer_calendar(backend),
    }
  }

  /// Whether this is a query of the calendars ([`Self::answer_calendar`]).
  pub fn is_calendar(&self) -> bool {
    matches!(
      self,
      Self::Calendars
        | Self::CalendarRange { .. }
        | Self::CalendarTasks
        | Self::CalendarEntry { .. }
        | Self::CalendarSettings
        | Self::CalendarChangeNotices
        | Self::CalendarReminders { .. }
        | Self::FreeBusy { .. }
        | Self::CalendarAccessRules
    )
  }

  /// Answers a query of the calendars ([`Self::is_calendar`]); any other is
  /// [`ChatAnswer::Unsupported`]. Apart from [`Self::answer_general`], so the web client can keep
  /// the calendar code in a module of its own (teamcraft-ui `areas.rs`, `calendar_engine`): a
  /// meeting guest's page and a member's first visit don't download it.
  pub fn answer_calendar(self, backend: &(impl ChatBackend + SearchBackend)) -> ChatAnswer {
    match self {
      Self::Calendars => ChatAnswer::Calendars {
        calendars: backend.calendars(),
        mark: backend.calendar_mark(),
        reminders_mark: backend.calendar_reminders_mark(),
      },
      Self::CalendarRange { query } => ChatAnswer::CalendarRange {
        range: backend.calendar_range(&query),
      },
      Self::CalendarTasks => ChatAnswer::CalendarTasks {
        tasks: backend.calendar_tasks(),
      },
      Self::CalendarEntry { entry } => ChatAnswer::CalendarEntry {
        maybe_details: backend.calendar_entry(&entry).map(Box::new),
      },
      Self::CalendarSettings => ChatAnswer::CalendarSettings {
        settings: backend.personal_calendar_settings(),
        conflicts: backend.calendar_conflicts(),
      },
      Self::CalendarChangeNotices => ChatAnswer::CalendarChangeNotices {
        notices: backend.calendar_change_notices(),
      },
      Self::FreeBusy { lookup } => ChatAnswer::FreeBusy {
        view: backend.free_busy(&lookup),
      },
      Self::CalendarAccessRules => ChatAnswer::CalendarAccessRules {
        rules: backend.calendar_access_rules(),
      },
      Self::CalendarReminders {
        now_ms,
        maybe_missed_since_ms,
        maybe_zone,
        max,
      } => ChatAnswer::CalendarReminders {
        reminders: backend.next_calendar_reminders(now_ms, maybe_missed_since_ms, maybe_zone.as_deref(), max),
      },
      _ => ChatAnswer::Unsupported,
    }
  }

  /// Answers every query but the calendars', which come back (`Err`) for
  /// [`Self::answer_calendar`]. Its code references none of the calendar's.
  pub fn answer_general(self, backend: &(impl ChatBackend + SearchBackend)) -> Result<ChatAnswer, Self> {
    Ok(match self {
      calendar @ (Self::Calendars
      | Self::CalendarRange { .. }
      | Self::CalendarTasks
      | Self::CalendarEntry { .. }
      | Self::CalendarSettings
      | Self::CalendarChangeNotices
      | Self::CalendarReminders { .. }
      | Self::FreeBusy { .. }
      | Self::CalendarAccessRules) => return Err(calendar),
      Self::SpacePendingRemovals { space } => ChatAnswer::SpacePendingRemovals {
        users: backend.space_pending_removals(space),
      },
      Self::MessageExtras {
        conversation,
        messages,
      } => ChatAnswer::MessageExtras {
        extras: backend.message_extras(conversation, &messages),
      },
      Self::PinnedMessages { conversation } => ChatAnswer::Messages {
        messages: backend.pinned_messages(conversation),
      },
      Self::Canvas {
        conversation,
        maybe_page,
      } => ChatAnswer::Canvas {
        state: backend.canvas(conversation, maybe_page.as_ref()),
      },
      Self::PageMentions => ChatAnswer::PageMentions {
        mentions: backend.page_mentions(),
      },
      Self::CanvasPeers {
        conversation,
        maybe_page,
      } => ChatAnswer::CanvasPeers {
        peers: backend.canvas_peers(conversation, maybe_page.as_ref()),
      },
      Self::ConversationFile {
        conversation,
        message,
        file_id,
      } => ChatAnswer::ConversationFile {
        maybe_file: backend
          .conversation_file(conversation, message, &file_id)
          .map(Box::new),
      },
      Self::Thumbnails { keys } => ChatAnswer::Thumbnails {
        thumbnails: backend.thumbnails(&keys),
      },
      Self::SavedItems => ChatAnswer::SavedItems {
        items: backend.saved_items(),
      },
      Self::SpaceSavedItems { space } => ChatAnswer::SavedItems {
        items: crate::space_scope::saved_items_of_space(backend, space),
      },
      Self::Reminders => ChatAnswer::Reminders {
        reminders: backend.reminder_overview(),
      },
      Self::ScheduledMessages => ChatAnswer::ScheduledMessages {
        overview: backend.scheduled_overview(),
      },
      Self::BackgroundImages => ChatAnswer::BackgroundImages {
        images: backend.background_images(),
      },
      Self::OrgBackgrounds => ChatAnswer::OrgBackgrounds {
        backgrounds: backend.org_backgrounds(),
      },
      Self::OrgRecovery => ChatAnswer::OrgRecovery {
        maybe_overview: backend.org_recovery_overview().map(Box::new),
      },
      Self::IdentityResets => ChatAnswer::IdentityResets {
        overview: backend.identity_reset_overview(),
      },
      Self::CustomEmoji => ChatAnswer::CustomEmoji {
        set: backend.custom_emoji(),
      },
      Self::CustomEmojiPicture { sha256 } => ChatAnswer::CustomEmojiPicture {
        maybe_picture: backend
          .custom_emoji_picture(sha256)
          .map(teamcraft_proto::Base64Bytes::new),
      },
      Self::StickerPacks => ChatAnswer::StickerPacks {
        set: backend.sticker_packs(),
      },
      Self::StickerPicture { sha256 } => ChatAnswer::StickerPicture {
        maybe_picture: backend
          .sticker_picture(sha256)
          .map(teamcraft_proto::Base64Bytes::new),
      },
      Self::Permalink {
        conversation,
        message,
      } => ChatAnswer::Link {
        maybe_link: backend.permalink(conversation, message),
      },
      Self::ResolvePermalink { link } => ChatAnswer::PermalinkTarget {
        maybe_target: backend.resolve_permalink(&link),
      },
      Self::LinkedMessage { link } => ChatAnswer::LinkedMessage {
        maybe_linked: backend.linked_message(&link),
      },
      Self::SpaceDeletionPreview { space } => ChatAnswer::SpaceDeletionPreview {
        maybe_preview: backend.space_deletion_preview(space),
      },
      Self::GuestLinkFragment { meeting } => ChatAnswer::Link {
        maybe_link: backend.guest_link_fragment(meeting),
      },
      Self::GuestKeyCode { guest } => ChatAnswer::Link {
        maybe_link: backend.guest_key_code(guest),
      },
      Self::IsSignedMember { user } => ChatAnswer::Flag {
        value: backend.is_signed_member(user),
      },
      Self::IsMeetingGuest { conversation, user } => ChatAnswer::Flag {
        value: backend.is_meeting_guest(conversation, user),
      },
      Self::IsOpenByOwnRecord { meeting } => ChatAnswer::Flag {
        value: backend.is_open_by_own_record(meeting),
      },
      Self::AdmitsLinkArrivals { conversation, now_ms } => ChatAnswer::Flag {
        value: backend.admits_link_arrivals(conversation, now_ms),
      },
      Self::MeetingHostsChange { conversation } => ChatAnswer::HostsChange {
        maybe_state: backend.meeting_hosts_change(conversation),
      },
      Self::IsWaitingForDevice { conversation } => ChatAnswer::Flag {
        value: backend.is_waiting_for_device(conversation),
      },
      Self::KeyCatchUp => ChatAnswer::KeyCatchUp {
        maybe_progress: backend.key_catch_up(),
      },
      Self::OlderHistory { conversation } => ChatAnswer::OlderHistory {
        older_history: backend.older_history(conversation),
        total: backend.message_count(conversation),
      },
      Self::IsHistoryLoaded { conversation, at } => ChatAnswer::Flag {
        value: backend.is_history_loaded(conversation, at),
      },
      Self::HistoryGaps { conversation } => ChatAnswer::HistoryGaps {
        gaps: backend.history_gaps(conversation),
        total: backend.message_count(conversation),
      },
      Self::FirstSync => ChatAnswer::FirstSync {
        maybe_progress: backend.first_sync(),
      },
      Self::MentionableGroups { conversation } => ChatAnswer::MentionableGroups {
        groups: backend.mentionable_groups(conversation),
      },
      Self::MembershipIssues { conversation } => ChatAnswer::MembershipIssues {
        issues: backend.membership_issues(conversation),
      },
      Self::UnconfirmedRemovals => ChatAnswer::UnconfirmedRemovals {
        removals: backend.unconfirmed_removals(),
      },
      Self::SuspectDeletions => ChatAnswer::SuspectDeletions {
        count: backend.suspect_deletions(),
      },
      Self::GroupLeftovers => ChatAnswer::GroupLeftovers {
        leftovers: backend.group_leftovers(),
      },
      Self::LeaversHeldByLimit => ChatAnswer::LeaversHeldByLimit {
        count: u32::try_from(backend.leavers_held_by_limit()).unwrap_or(u32::MAX),
      },
      Self::FirstUnread { conversation } => ChatAnswer::Message {
        maybe_message: backend.first_unread(conversation),
      },
      Self::FeedPosition {
        conversation,
        message,
      } => ChatAnswer::FeedPosition {
        maybe_index: match backend.feed_position(conversation, message) {
          crate::model::FeedPosition::At(index) => Some(index),
          crate::model::FeedPosition::Pending | crate::model::FeedPosition::Absent => None,
        },
      },
      Self::UnseenReactions { conversation } => ChatAnswer::UnseenReactions {
        unseen: backend.unseen_reactions(conversation),
      },
      Self::ExpiringGuests => ChatAnswer::ExpiringGuests {
        guests: backend.expiring_guests(),
      },
      Self::NewSponsorships => ChatAnswer::NewSponsorships {
        sponsorships: backend.new_sponsorships(),
      },
      Self::NewestMessage { conversation } => ChatAnswer::Message {
        maybe_message: backend.newest_message(conversation),
      },
      Self::Draft {
        conversation,
        maybe_thread,
      } => ChatAnswer::Draft {
        maybe_body: backend.draft(conversation, maybe_thread),
      },
      Self::DraftFiles {
        conversation,
        maybe_thread,
      } => ChatAnswer::DraftFiles {
        files: backend.draft_files(conversation, maybe_thread),
      },
      Self::ComposerLinkPreview {
        conversation,
        maybe_thread,
      } => ChatAnswer::ComposerLinkPreview {
        preview: backend.composer_link_preview(conversation, maybe_thread),
      },
      Self::DraftReply { conversation } => ChatAnswer::DraftReply {
        maybe_reply: backend.draft_reply(conversation),
      },
      Self::Drafts { maybe_space } => ChatAnswer::Drafts {
        drafts: backend.drafts(maybe_space),
      },
      Self::SentMessages { maybe_space } => ChatAnswer::SentMessages {
        sent: backend.sent_messages(maybe_space),
      },
      Self::ConversationFiles { conversation } => ChatAnswer::Files {
        files: backend.conversation_files(conversation),
      },
      Self::SpaceFiles { space } => ChatAnswer::Files {
        files: crate::space_scope::files_of_space(backend, space),
      },
      Self::FilesPage {
        scope,
        filter,
        sort,
        starred,
        max_files,
        thumbnails,
        maybe_search,
      } => {
        // The core reads its own store and always answers.
        let page = backend
          .files_page(&FilesQuery {
            scope,
            kind: filter,
            sort,
            starred: &starred,
            max_files,
            maybe_search: maybe_search.as_deref(),
          })
          .unwrap_or_default()
          .with_thumbnails(thumbnails);
        ChatAnswer::FilesPage {
          files: page.files,
          has_more: page.has_more,
          name_matches: page.name_matches,
        }
      },
      Self::ConversationMedia {
        conversation,
        anchor,
        max_messages,
      } => ChatAnswer::MediaPage {
        // The core reads its own store and always answers.
        page: backend
          .conversation_media(conversation, anchor, max_messages)
          .unwrap_or_default(),
      },
      Self::ConversationLinks { conversation, limit } => ChatAnswer::LinkPage {
        // The core reads its own store and always answers.
        page: backend
          .conversation_links(conversation, limit)
          .unwrap_or_default(),
      },
      Self::ConversationFilesPage {
        conversation,
        limit,
        thumbnails,
      } => {
        // The core reads its own store and always answers.
        let page = backend
          .conversation_files_page(conversation, limit)
          .unwrap_or_default()
          .with_thumbnails(thumbnails);
        ChatAnswer::FilesPage {
          files: page.files,
          has_more: page.has_more,
          name_matches: page.name_matches,
        }
      },
      Self::ShareLinks {
        conversation,
        message,
        file_id,
      } => ChatAnswer::ShareLinks {
        links: backend.share_links(conversation, message, &file_id),
      },
      Self::MaxUploadBytes => ChatAnswer::Bytes {
        maybe_bytes: backend.max_upload_bytes(),
      },
      Self::PollLimits => ChatAnswer::PollLimits {
        limits: backend.poll_limits(),
      },
      Self::Downloads => match backend.downloads() {
        Some(entries) => ChatAnswer::Downloads { entries },
        None => ChatAnswer::Unsupported,
      },
      Self::BrowseChannels { space } => ChatAnswer::Channels {
        channels: backend.browse_channels(space),
      },
      Self::JoinableSpaces => ChatAnswer::JoinableSpaces {
        spaces: backend.joinable_spaces(),
      },
      Self::ChannelRoles { conversation } => ChatAnswer::ChannelRoles {
        members: backend.channel_roles(conversation),
      },
      Self::IntegrationSources { conversation } => ChatAnswer::IntegrationSources {
        sources: backend.integration_sources(conversation),
      },
      Self::CanManageIntegrationSources => ChatAnswer::CanManageIntegrationSources {
        can_manage: backend.can_manage_integration_sources(),
      },
      Self::IntegrationSourcePicture { conversation, sha256 } => ChatAnswer::IntegrationSourcePicture {
        maybe_picture: backend
          .integration_source_picture(conversation, sha256)
          .map(teamcraft_proto::Base64Bytes::new),
      },
      Self::ChannelRolesReview { conversation } => ChatAnswer::ChannelRolesReview {
        maybe_review: backend.channel_roles_review(conversation),
      },
      Self::ChannelRoleAlarms => ChatAnswer::ChannelRoleAlarms {
        conversations: backend.channel_role_alarms(),
      },
      Self::ChannelAnchorMarks { conversation } => ChatAnswer::ChannelAnchorMarks {
        maybe_marks: backend.channel_anchor_marks(conversation),
      },
      Self::SpaceMembers { space } => ChatAnswer::SpaceMembers {
        roster: backend.space_members(space),
      },
      Self::SpaceInvites { space } => ChatAnswer::SpaceInvites {
        invites: backend.space_invites(space),
      },
      Self::Categories { space } => ChatAnswer::Categories {
        categories: backend.categories(space),
      },
      Self::Search { query } => ChatAnswer::SearchResults {
        results: backend.search(&crate::search::parse_query(&query)),
      },
      Self::RecentMentions => ChatAnswer::SearchHits {
        hits: backend.recent_mentions(),
      },
      Self::SavedSearches => ChatAnswer::SavedSearches {
        searches: backend.saved_searches(),
      },
      Self::AccountSettings => ChatAnswer::AccountSettings {
        settings: backend.account_settings(),
      },
      Self::HasExternalPeople { conversation } => ChatAnswer::Flag {
        value: backend.has_external_people(conversation),
      },
      Self::CallMoveOffer { from, to } => ChatAnswer::CallMoveOffer {
        maybe_offer: backend.call_move_offer(from, to),
      },
      Self::MovedCall { conversation } => ChatAnswer::MovedCall {
        maybe_moved: backend.moved_call(conversation),
      },
      Self::Thread { conversation, thread } => ChatAnswer::Messages {
        messages: backend.thread(conversation, thread),
      },
      Self::FollowedThreads => ChatAnswer::Threads {
        threads: backend.followed_threads(),
      },
      Self::IsThreadFollowed { conversation, thread } => ChatAnswer::Flag {
        value: backend.is_thread_followed(conversation, thread),
      },
      Self::TypingUsers { conversation } => ChatAnswer::Users {
        users: backend.typing_users(conversation),
      },
      Self::TypingNow => ChatAnswer::Typing {
        typing: backend.typing_now(),
      },
      Self::SeenBy {
        conversation,
        message,
      } => ChatAnswer::Users {
        users: backend.seen_by(conversation, message),
      },
      Self::Activity => ChatAnswer::Activity {
        feed: backend.activity(),
      },
      Self::LastSeen { user } => ChatAnswer::LastSeen {
        maybe_at: backend.last_seen(user),
      },
      Self::Privacy => ChatAnswer::Privacy {
        settings: backend.privacy(),
      },
      Self::CallHistory => ChatAnswer::CallHistory {
        calls: backend.call_history(),
      },
      Self::SpaceCallHistory { space } => ChatAnswer::CallHistory {
        calls: crate::space_scope::calls_of_space(backend, space),
      },
      Self::ListLoad { list } => ChatAnswer::ListLoad {
        load: backend.list_load(&list),
      },
      Self::OwnDevices => ChatAnswer::Devices {
        devices: backend.own_devices(),
      },
      Self::SearchPeople { query } => ChatAnswer::People {
        people: backend.search_people(&query),
      },
      Self::Unknown => ChatAnswer::Unsupported,
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calls::PreviewCameraFailure;
  use crate::model::id_from_raw;

  /// A tail from a core before the authors were added reads as one without them; one without
  /// authors writes no keys for them, as before.
  #[test]
  fn a_message_tail_without_authors_keeps_its_wire_form() {
    let json = r#"{"conversation":"7","messages":[],"has_older":false}"#;
    let tail: MessageTail = serde_json::from_str(json).expect("parse");
    assert_eq!(tail.maybe_me, None);
    assert!(tail.authors.is_empty());
    let written = serde_json::to_value(&tail).expect("serialize");
    assert!(written.get("maybe_me").is_none() && written.get("authors").is_none());
  }

  /// The mobile apps write these by hand (#954); the names are part of the bridge.
  #[test]
  fn queries_of_a_space_read_as_the_apps_write_them() {
    let space = id_from_raw(7);
    for (json, expected) in [
      (
        r#"{"kind":"space_saved_items","space":"7"}"#,
        ChatQuery::SpaceSavedItems { space },
      ),
      (
        r#"{"kind":"drafts","maybe_space":"7"}"#,
        ChatQuery::Drafts {
          maybe_space: Some(space),
        },
      ),
      (r#"{"kind":"drafts"}"#, ChatQuery::Drafts { maybe_space: None }),
      (
        r#"{"kind":"sent_messages","maybe_space":"7"}"#,
        ChatQuery::SentMessages {
          maybe_space: Some(space),
        },
      ),
      (
        r#"{"kind":"sent_messages"}"#,
        ChatQuery::SentMessages { maybe_space: None },
      ),
      (
        r#"{"kind":"space_files","space":"7"}"#,
        ChatQuery::SpaceFiles { space },
      ),
      (
        r#"{"kind":"space_call_history","space":"7"}"#,
        ChatQuery::SpaceCallHistory { space },
      ),
      (
        r#"{"kind":"files_page","scope":{"space":"7"},"filter":"media","sort":"name","max_files":60}"#,
        ChatQuery::FilesPage {
          scope: FileScope::Space(space),
          filter: FileKind::Media,
          sort: FileSort::Name,
          starred: Vec::new(),
          max_files: 60,
          thumbnails: PageThumbnails::Inline,
          maybe_search: None,
        },
      ),
      (
        r#"{"kind":"conversation_links","conversation":"9","limit":30}"#,
        ChatQuery::ConversationLinks {
          conversation: id_from_raw(9),
          limit: 30,
        },
      ),
      (
        r#"{"kind":"conversation_files_page","conversation":"9","limit":60}"#,
        ChatQuery::ConversationFilesPage {
          conversation: id_from_raw(9),
          limit: 60,
          thumbnails: PageThumbnails::Inline,
        },
      ),
      (
        // As the Android app writes it (#2509).
        r#"{"kind":"files_page","scope":{"space":"7"},"filter":"all","sort":"newest","max_files":120,"thumbnails":"omitted"}"#,
        ChatQuery::FilesPage {
          scope: FileScope::Space(space),
          filter: FileKind::All,
          sort: FileSort::Newest,
          starred: Vec::new(),
          max_files: 120,
          thumbnails: PageThumbnails::Omitted,
          maybe_search: None,
        },
      ),
      (
        r#"{"kind":"conversation_file","conversation":"9","message":"4","file_id":"f1"}"#,
        ChatQuery::ConversationFile {
          conversation: id_from_raw(9),
          message: id_from_raw(4),
          file_id: "f1".to_owned(),
        },
      ),
      (
        r#"{"kind":"conversation_files_page","conversation":"9","limit":60,"thumbnails":"omitted"}"#,
        ChatQuery::ConversationFilesPage {
          conversation: id_from_raw(9),
          limit: 60,
          thumbnails: PageThumbnails::Omitted,
        },
      ),
    ] {
      let query: ChatQuery = serde_json::from_str(json).unwrap();
      assert_eq!(
        serde_json::to_string(&query).unwrap(),
        serde_json::to_string(&expected).unwrap()
      );
    }
  }

  /// The Android app writes the list status query and the retry by hand and reads the answer (#297).
  #[test]
  fn the_list_status_has_the_wire_form_the_android_app_uses() {
    use crate::list_load::{ListLoad, LoadFailure, LoadingList};

    let query: ChatQuery =
      serde_json::from_str(r#"{"kind":"list_load","list":{"name":"call_history"}}"#).unwrap();
    assert!(matches!(
      query,
      ChatQuery::ListLoad {
        list: LoadingList::CallHistory
      }
    ));
    let action: ChatAction =
      serde_json::from_str(r#"{"action":"retry_list","list":{"name":"activity"}}"#).unwrap();
    assert!(matches!(
      action,
      ChatAction::RetryList {
        list: LoadingList::Activity
      }
    ));
    for (load, json) in [
      (
        ListLoad::Loading,
        r#"{"answer":"list_load","load":{"state":"loading"}}"#,
      ),
      (
        ListLoad::Ready,
        r#"{"answer":"list_load","load":{"state":"ready"}}"#,
      ),
      (
        ListLoad::Failed {
          failure: LoadFailure::TimedOut,
        },
        r#"{"answer":"list_load","load":{"state":"failed","failure":"timed_out"}}"#,
      ),
    ] {
      assert_eq!(
        serde_json::to_string(&ChatAnswer::ListLoad { load }).unwrap(),
        json
      );
    }
  }

  #[test]
  fn changes_that_live_in_the_outbox_answer_before_the_network() {
    let (conversation, message) = (id_from_raw(7), id_from_raw(70));
    let in_the_outbox = [
      ChatAction::EditMessage {
        conversation,
        message,
        body: "x".into(),
      },
      ChatAction::DeleteMessage {
        conversation,
        message,
      },
      ChatAction::ToggleReaction {
        conversation,
        message,
        emoji: "+1".into(),
      },
      ChatAction::SetPinned {
        conversation,
        message,
        is_pinned: true,
      },
      ChatAction::VoteInPoll {
        conversation,
        message,
        choices: vec![1],
      },
      ChatAction::ClosePoll {
        conversation,
        message,
      },
      ChatAction::PostMessage {
        conversation,
        maybe_thread: None,
        body: "x".into(),
      },
    ];
    for action in in_the_outbox {
      assert!(action.is_outbox_write(), "{action:?}");
    }
    // Reads of the server, structure changes and read markers need the client.
    assert!(!ChatAction::MarkRead { conversation }.is_outbox_write());
    assert!(!ChatAction::LoadOlderHistory { conversation }.is_outbox_write());
    assert!(!ChatAction::OpenDm { user: id_from_raw(2) }.is_outbox_write());
  }

  #[test]
  fn poll_actions_keep_their_wire_names() {
    // The mobile apps will send these by name (issue #205).
    let (conversation, message) = (id_from_raw(7), id_from_raw(70));
    let vote = ChatAction::VoteInPoll {
      conversation,
      message,
      choices: vec![0, 2],
    };
    let json = r#"{"action":"vote_in_poll","conversation":"7","message":"70","choices":[0,2]}"#;
    assert_eq!(serde_json::to_string(&vote).unwrap(), json);
    assert_eq!(serde_json::from_str::<ChatAction>(json).unwrap(), vote);
    let close = ChatAction::ClosePoll {
      conversation,
      message,
    };
    assert_eq!(
      serde_json::to_string(&close).unwrap(),
      r#"{"action":"close_poll","conversation":"7","message":"70"}"#
    );
    let post = ChatAction::PostPoll {
      conversation,
      poll: crate::polls::NewPoll {
        spec: crate::polls::PollSpec {
          question: "Q".into(),
          options: vec!["A".into(), "B".into()],
          choice: crate::polls::PollChoice::Single,
          voters: crate::polls::PollVoters::Hidden,
          maybe_closes_at_ms: Some(1_800_000_000_000),
          results: crate::polls::PollResults::AfterVote,
        },
        fallback: "Poll: Q".into(),
      },
    };
    assert_eq!(
      serde_json::to_string(&post).unwrap(),
      r#"{"action":"post_poll","conversation":"7","poll":{"spec":{"question":"Q","options":["A","B"],"choice":"single","voters":"hidden","closes_at":1800000000000,"results":"after_vote"},"fallback":"Poll: Q"}}"#
    );
    assert!(post.is_outbox_write());
  }

  #[test]
  fn older_history_keeps_its_wire_names() {
    // The mobile apps match these by name (ChatActions.kt, ChatActions.swift, Wire.*).
    let action = ChatAction::LoadOlderHistory {
      conversation: id_from_raw(7),
    };
    assert_eq!(
      serde_json::to_string(&action).expect("serialize"),
      r#"{"action":"load_older_history","conversation":"7"}"#
    );
    let query = ChatQuery::OlderHistory {
      conversation: id_from_raw(7),
    };
    assert_eq!(
      serde_json::to_string(&query).expect("serialize"),
      r#"{"kind":"older_history","conversation":"7"}"#
    );
    for (older_history, name) in [
      (crate::model::OlderHistory::Available, "available"),
      (crate::model::OlderHistory::Loading, "loading"),
      (crate::model::OlderHistory::Failed, "failed"),
      (crate::model::OlderHistory::Complete, "complete"),
    ] {
      assert_eq!(
        serde_json::to_string(&ChatAnswer::OlderHistory {
          older_history,
          total: 3
        })
        .expect("serialize"),
        format!(r#"{{"answer":"older_history","older_history":"{name}","total":3}}"#)
      );
    }
  }

  #[test]
  fn history_jumps_and_holes_keep_their_wire_names() {
    fn wire(value: &impl Serialize) -> String {
      serde_json::to_string(value).expect("serialize")
    }
    assert_eq!(
      wire(&ChatAction::RequestHistoryAt {
        conversation: id_from_raw(7),
        at: 1_000,
      }),
      r#"{"action":"request_history_at","conversation":"7","at":1000}"#
    );
    assert_eq!(
      wire(&ChatAction::FillHistoryGap {
        conversation: id_from_raw(7),
        after: id_from_raw(5),
        edge: crate::model::GapEdge::Newer,
      }),
      r#"{"action":"fill_history_gap","conversation":"7","after":"5","edge":"newer"}"#
    );
    assert_eq!(
      wire(&ChatQuery::IsHistoryLoaded {
        conversation: id_from_raw(7),
        at: 1_000,
      }),
      r#"{"kind":"is_history_loaded","conversation":"7","at":1000}"#
    );
    assert_eq!(
      wire(&ChatAnswer::HistoryGaps {
        gaps: vec![crate::model::HistoryGap {
          after: id_from_raw(5),
          index: 2,
          status: crate::model::OlderHistory::Loading,
        }],
        total: 3,
      }),
      r#"{"answer":"history_gaps","gaps":[{"after":"5","index":2,"status":"loading"}],"total":3}"#
    );
  }

  #[test]
  fn attaching_draft_files_defaults_to_traveling_with_the_draft() {
    let action: ChatAction =
      serde_json::from_str(r#"{"action":"attach_draft_files","conversation":"7","files":[]}"#)
        .expect("parse");
    assert!(matches!(
      action,
      ChatAction::AttachDraftFiles {
        travel: DraftFileTravel::WithDraft,
        ..
      }
    ));
    let action: ChatAction = serde_json::from_str(
      r#"{"action":"attach_draft_files","conversation":"7","files":[],"travel":"on_send"}"#,
    )
    .expect("parse");
    assert!(matches!(
      action,
      ChatAction::AttachDraftFiles {
        travel: DraftFileTravel::OnSend,
        ..
      }
    ));
    let unknown: DraftFileTravel = serde_json::from_str(r#""with_the_team""#).expect("parse");
    assert_eq!(unknown, DraftFileTravel::Unknown);
  }

  #[test]
  fn actions_round_trip_as_tagged_json() {
    let action = ChatAction::PostMessage {
      conversation: id_from_raw(7),
      maybe_thread: None,
      body: "hi".into(),
    };
    let json = serde_json::to_string(&action).expect("serialize");
    assert_eq!(
      json,
      r#"{"action":"post_message","conversation":"7","maybe_thread":null,"body":"hi"}"#
    );
    assert_eq!(serde_json::from_str::<ChatAction>(&json).expect("parse"), action);
  }

  #[test]
  fn group_dm_action_lists_the_people() {
    let action: ChatAction =
      serde_json::from_str(r#"{"action":"open_group_dm","users":["2","3"]}"#).expect("parse");
    assert_eq!(
      action,
      ChatAction::OpenGroupDm {
        users: vec![id_from_raw(2), id_from_raw(3)]
      }
    );
  }

  #[test]
  fn typing_action_and_query_are_tagged() {
    let typing: ChatAction =
      serde_json::from_str(r#"{"action":"typing","conversation":"7"}"#).expect("parse");
    assert_eq!(
      typing,
      ChatAction::Typing {
        conversation: id_from_raw(7),
        maybe_thread: None,
      }
    );
    // Hosts send it at once instead of running it as a command.
    assert_eq!(typing.typing_place(), Some((id_from_raw(7), None)));
    let in_thread: ChatAction =
      serde_json::from_str(r#"{"action":"typing","conversation":"7","maybe_thread":"9"}"#).expect("parse");
    assert_eq!(
      in_thread.typing_place(),
      Some((id_from_raw(7), Some(id_from_raw(9))))
    );
    let mark_read = ChatAction::MarkRead {
      conversation: id_from_raw(7),
    };
    assert_eq!(mark_read.typing_place(), None);
    let everywhere: ChatQuery = serde_json::from_str(r#"{"kind":"typing_now"}"#).expect("parse");
    assert_eq!(everywhere, ChatQuery::TypingNow);
    let query: ChatQuery =
      serde_json::from_str(r#"{"kind":"typing_users","conversation":"7"}"#).expect("parse");
    assert_eq!(
      query,
      ChatQuery::TypingUsers {
        conversation: id_from_raw(7)
      }
    );
  }

  #[test]
  fn the_mobile_apps_ask_for_receipts_by_a_stable_name() {
    let refresh: ChatAction =
      serde_json::from_str(r#"{"action":"refresh_read_receipts","conversation":"7"}"#).expect("parse");
    assert_eq!(
      refresh,
      ChatAction::RefreshReadReceipts {
        conversation: id_from_raw(7)
      }
    );
  }

  #[test]
  fn a_forward_of_one_file_names_it_and_an_older_forward_still_reads() {
    let action: ChatAction =
      serde_json::from_str(r#"{"action":"forward_message","from":"1","message":"2","to":"3"}"#)
        .expect("parse");
    let ChatAction::ForwardMessage { maybe_attachment, .. } = &action else {
      panic!("a forward");
    };
    assert_eq!(*maybe_attachment, None);
    assert!(
      !serde_json::to_string(&action)
        .expect("json")
        .contains("attachment")
    );

    let action: ChatAction = serde_json::from_str(
      r#"{"action":"forward_message","from":"1","message":"2","to":"3","comment":"","attachment":"4"}"#,
    )
    .expect("parse");
    let ChatAction::ForwardMessage { maybe_attachment, .. } = action else {
      panic!("a forward");
    };
    assert_eq!(maybe_attachment, Some(id_from_raw(4)));
  }

  #[test]
  fn failed_send_actions_are_tagged() {
    let retry: ChatAction =
      serde_json::from_str(r#"{"action":"retry_send","conversation":"7","message":"9"}"#).expect("parse");
    assert_eq!(
      retry,
      ChatAction::RetrySend {
        conversation: id_from_raw(7),
        message: id_from_raw(9),
      }
    );
    let discard: ChatAction =
      serde_json::from_str(r#"{"action":"discard_unsent","conversation":"7","message":"9"}"#).expect("parse");
    assert_eq!(
      discard,
      ChatAction::DiscardUnsent {
        conversation: id_from_raw(7),
        message: id_from_raw(9),
      }
    );
    let cancel: ChatAction = serde_json::from_str(
      r#"{"action":"cancel_upload","conversation":"7","message":"9","file_id":"pending-1"}"#,
    )
    .expect("parse");
    assert_eq!(
      cancel,
      ChatAction::CancelUpload {
        conversation: id_from_raw(7),
        message: id_from_raw(9),
        file_id: "pending-1".into(),
      }
    );
    let cancel_all: ChatAction =
      serde_json::from_str(r#"{"action":"cancel_message_upload","conversation":"7","message":"9"}"#)
        .expect("parse");
    assert_eq!(
      cancel_all,
      ChatAction::CancelMessageUpload {
        conversation: id_from_raw(7),
        message: id_from_raw(9),
      }
    );
    // Extras from an older core have no send or read state: not failed, not read.
    let extras: crate::actions::MessageExtras = serde_json::from_str(r#"{"message":"9"}"#).expect("parse");
    assert!(!extras.is_send_failed);
    assert!(!extras.is_read);
  }

  #[test]
  fn thread_actions_and_queries_are_tagged() {
    let follow: ChatAction = serde_json::from_str(
      r#"{"action":"set_thread_followed","conversation":"7","thread":"9","is_followed":true}"#,
    )
    .expect("parse");
    assert_eq!(
      follow,
      ChatAction::SetThreadFollowed {
        conversation: id_from_raw(7),
        thread: id_from_raw(9),
        is_followed: true,
      }
    );
    let query: ChatQuery =
      serde_json::from_str(r#"{"kind":"thread","conversation":"7","thread":"9"}"#).expect("parse");
    assert_eq!(
      query,
      ChatQuery::Thread {
        conversation: id_from_raw(7),
        thread: id_from_raw(9),
      }
    );
    assert_eq!(
      serde_json::to_string(&ChatAnswer::Users { users: Vec::new() }).expect("serialize"),
      r#"{"answer":"users","users":[]}"#
    );
  }

  #[test]
  fn call_actions_are_tagged_and_unknown_ones_tolerated() {
    let action = CallAction::SetMuted { is_muted: true };
    let json = serde_json::to_string(&action).expect("serialize");
    assert_eq!(json, r#"{"action":"set_muted","is_muted":true}"#);
    assert_eq!(serde_json::from_str::<CallAction>(&json).expect("parse"), action);
    assert_eq!(
      serde_json::from_str::<CallAction>(r#"{"action":"raise_hand"}"#).expect("parse"),
      CallAction::Unknown
    );
  }

  /// #453: the pre-join choice travels with the join; a join without it (an older UI) starts
  /// unmuted with the camera off, as before.
  #[test]
  fn a_join_carries_the_pre_join_choice() {
    let request = CallRequest {
      conversation: id_from_raw(5),
      kind: crate::calls::CallKind::Direct,
    };
    let plain = CallAction::join(request, JoinMedia::default());
    assert_eq!(
      serde_json::to_string(&plain).expect("serialize"),
      r#"{"action":"join","request":{"conversation":"5","kind":"direct"}}"#
    );
    assert_eq!(
      serde_json::from_str::<CallAction>(
        r#"{"action":"join","request":{"conversation":"5","kind":"direct"}}"#
      )
      .expect("parse"),
      plain
    );
    let chosen = CallAction::join(
      request,
      JoinMedia {
        is_muted: true,
        is_camera_on: true,
      },
    );
    let json = r#"{"action":"join","request":{"conversation":"5","kind":"direct"},"is_muted":true,"is_camera_on":true}"#;
    assert_eq!(serde_json::to_string(&chosen).expect("serialize"), json);
    assert_eq!(serde_json::from_str::<CallAction>(json).expect("parse"), chosen);
    let camera_only: CallAction = serde_json::from_str(
      r#"{"action":"join","request":{"conversation":"5","kind":"direct"},"is_camera_on":true}"#,
    )
    .expect("parse");
    assert_eq!(
      camera_only,
      CallAction::Join {
        request,
        is_muted: false,
        is_camera_on: true,
        video_decoders: Vec::new(),
      }
    );
  }

  /// #442: the pre-join check and its camera's state have stable wire names; a snapshot without
  /// a preview (an older shell) has none running.
  #[test]
  fn the_pre_join_check_has_stable_wire_names() {
    let action = CallAction::SetPreview {
      preview: CallPreview {
        is_camera_on: true,
        is_mic_on: false,
      },
    };
    let json = r#"{"action":"set_preview","preview":{"is_camera_on":true,"is_mic_on":false}}"#;
    assert_eq!(serde_json::to_string(&action).expect("serialize"), json);
    assert_eq!(serde_json::from_str::<CallAction>(json).expect("parse"), action);
    assert_eq!(
      serde_json::from_str::<CallAction>(r#"{"action":"set_preview","preview":{}}"#).expect("parse"),
      CallAction::SetPreview {
        preview: CallPreview::default()
      }
    );
    for (camera, name) in [
      (PreviewCamera::Off, r#""off""#),
      (PreviewCamera::Starting, r#""starting""#),
      (PreviewCamera::Live, r#""live""#),
      (
        PreviewCamera::Failed(PreviewCameraFailure::Unavailable),
        r#"{"failed":"unavailable"}"#,
      ),
      (
        PreviewCamera::Failed(PreviewCameraFailure::InUse),
        r#"{"failed":"in_use"}"#,
      ),
    ] {
      assert_eq!(serde_json::to_string(&camera).expect("serialize"), name);
      assert_eq!(
        serde_json::from_str::<PreviewCamera>(name).expect("parse"),
        camera
      );
    }
    assert_eq!(
      serde_json::from_str::<PreviewCamera>(r#""paused""#).expect("parse"),
      PreviewCamera::Unknown
    );
    // A cause a newer shell names reads as one this UI doesn't know.
    assert_eq!(
      serde_json::from_str::<PreviewCamera>(r#"{"failed":"overheated"}"#).expect("parse"),
      PreviewCamera::Failed(PreviewCameraFailure::Unknown)
    );
    let without: CallSnapshot = serde_json::from_str(
      r#"{"incoming":[],"running":[],"devices":{"cameras":[],"microphones":[],"speakers":[]}}"#,
    )
    .expect("parse");
    assert_eq!(without.preview_camera, PreviewCamera::Off);
  }

  /// A call action answers `null`, or the failure of a part that didn't go through.
  #[test]
  fn a_call_action_answer_is_null_or_a_failure() {
    assert_eq!(
      serde_json::from_str::<CallActionAnswer>("null").expect("parse"),
      None
    );
    let failure = crate::failure::ActionFailure::new(
      crate::failure::FailureKind::Call(crate::failure::CallFailure::CameraInUse),
      "busy",
    )
    .to_wire();
    let answer: CallActionAnswer =
      serde_json::from_str(&serde_json::to_string(&failure).expect("serialize")).expect("parse");
    assert_eq!(answer, Some(failure));
  }

  #[test]
  fn video_actions_round_trip() {
    use crate::calls::BackgroundPreset;

    for action in [
      CallAction::SetCamera { is_on: true },
      CallAction::SetBackgroundEffect {
        effect: BackgroundEffect::Preset(BackgroundPreset::Office),
      },
      CallAction::StartScreenShare {
        has_sound: true,
        content_mode: ScreenContentMode::Motion,
        resolution: ScreenShareResolution::Uhd,
      },
      CallAction::OpenSystemVideoEffects,
    ] {
      let json = serde_json::to_string(&action).expect("serialize");
      assert_eq!(serde_json::from_str::<CallAction>(&json).expect("parse"), action);
    }
    assert_eq!(
      serde_json::to_string(&CallAction::SetBackgroundEffect {
        effect: BackgroundEffect::BlurLight
      })
      .expect("serialize"),
      r#"{"action":"set_background_effect","effect":"blur_light"}"#
    );
  }

  #[test]
  fn own_device_actions_have_stable_wire_names() {
    let device: DeviceId = crate::model::id_from_raw(7);
    let rename = ChatAction::RenameOwnDevice {
      device,
      name: "Work laptop".into(),
    };
    let json = serde_json::to_string(&rename).expect("serialize");
    assert_eq!(
      json,
      r#"{"action":"rename_own_device","device":"7","name":"Work laptop"}"#
    );
    assert_eq!(serde_json::from_str::<ChatAction>(&json).expect("parse"), rename);
    assert_eq!(
      serde_json::to_string(&ChatAction::TestPushOwnDevice { device }).expect("serialize"),
      r#"{"action":"test_push_own_device","device":"7"}"#
    );
  }

  #[test]
  fn the_count_of_held_leavers_has_stable_wire_names() {
    assert_eq!(
      serde_json::to_string(&ChatQuery::LeaversHeldByLimit).expect("serialize"),
      r#"{"kind":"leavers_held_by_limit"}"#
    );
    assert_eq!(
      serde_json::to_string(&ChatAnswer::LeaversHeldByLimit { count: 4 }).expect("serialize"),
      r#"{"answer":"leavers_held_by_limit","count":4}"#
    );
  }

  #[test]
  fn the_backup_state_is_optional_in_the_security_snapshot() {
    let older: SecuritySnapshot =
      serde_json::from_str(r#"{"my_fingerprint":"ab","contacts":[]}"#).expect("parse");
    assert_eq!(older.maybe_backup, None);
    let snapshot = SecuritySnapshot {
      maybe_backup: Some(crate::security::KeyBackupState {
        is_stored: true,
        has_pending_upload: false,
        recovery: vec![crate::security::RecoveryMethod::Passphrase],
        maybe_passphrase_set_at: Some(1_000),
        ..crate::security::KeyBackupState::default()
      }),
      ..SecuritySnapshot::default()
    };
    let json = serde_json::to_value(&snapshot).expect("serialize");
    assert_eq!(
      json["backup"],
      serde_json::json!({"is_stored": true, "has_pending_upload": false, "recovery": ["passphrase"], "passphrase_set_at": 1000, "is_passphrase_allowed": true})
    );
    let older: crate::security::KeyBackupState =
      serde_json::from_str(r#"{"is_stored":true,"recovery":["passphrase"]}"#).expect("parse");
    assert!(older.is_passphrase_allowed);
    assert_eq!(older.maybe_recovery_key_set_at, None);
    let kit: crate::security::KeyBackupState =
      serde_json::from_str(r#"{"is_stored":true,"recovery":["recovery_key"],"recovery_key_set_at":5}"#)
        .expect("parse");
    assert!(kit.has(crate::security::RecoveryMethod::RecoveryKey));
    assert_eq!(kit.maybe_recovery_key_set_at, Some(5));
    let newer: crate::security::KeyBackupState =
      serde_json::from_str(r#"{"is_stored":true,"recovery":["passphrase","hardware_key"]}"#).expect("parse");
    assert_eq!(
      newer.recovery,
      [
        crate::security::RecoveryMethod::Passphrase,
        crate::security::RecoveryMethod::Unknown
      ]
    );
  }

  #[test]
  fn actions_with_a_secret_never_debug_print_it() {
    let secret = || SecretText("TOP-SECRET".into());
    let passkey = PasskeyWire {
      credential_id: "Y3JlZA".into(),
      prf_salt: "c2FsdA".into(),
    };
    for action in [
      ChatAction::ChangePassphrase { passphrase: secret() },
      ChatAction::StageRecoveryKey {
        recovery_key: secret(),
      },
      ChatAction::SetRecoveryKey {
        recovery_key: secret(),
      },
      ChatAction::RotateBackupKey {
        recovery_key: secret(),
      },
      ChatAction::AddPasskey {
        passkey,
        prf_output: secret(),
      },
    ] {
      let shown = format!("{action:?} {action:#?}");
      assert!(!shown.contains("SECRET"), "{}", action.kind_name());
    }
    assert_eq!(
      serde_json::to_string(&ChatAction::ChangePassphrase { passphrase: secret() }).expect("serialize"),
      r#"{"action":"change_passphrase","passphrase":"TOP-SECRET"}"#
    );
  }

  #[test]
  fn an_actions_kind_name_has_nothing_of_its_content() {
    let conversation = id_from_raw(1);
    let post = ChatAction::PostMessage {
      conversation,
      maybe_thread: None,
      body: "private words".into(),
    };
    assert_eq!(post.kind_name(), "PostMessage");
    assert_eq!(ChatAction::RefreshOwnDevices.kind_name(), "RefreshOwnDevices");
    assert_eq!(
      ChatAction::SetActivity { is_idle: true }.kind_name(),
      "SetActivity"
    );
  }

  #[test]
  fn enroll_secrets_are_tagged_and_never_debug_printed() {
    let request = EnrollRequest {
      secret: EnrollSecret::RecoveryKey {
        recovery_key: "AAAA-BBBB".into(),
      },
      device_name: "Laptop".into(),
    };
    let json = serde_json::to_string(&request).expect("serialize");
    assert_eq!(
      json,
      r#"{"secret":{"kind":"recovery_key","recovery_key":"AAAA-BBBB"},"device_name":"Laptop"}"#
    );
    assert_eq!(
      serde_json::from_str::<EnrollRequest>(&json).expect("parse"),
      request
    );
    assert!(!format!("{request:?}").contains("AAAA"));
    let passphrase = EnrollSecret::Passphrase {
      passphrase: "hunter2 hunter2".into(),
    };
    assert!(!format!("{passphrase:?}").contains("hunter2"));
    assert_eq!(
      serde_json::to_string(&EnrollSecret::KeptOnDevice).expect("serialize"),
      r#"{"kind":"kept_on_device"}"#
    );
    let org = EnrollSecret::OrgRecovery {
      recovery_key: "CCCC-DDDD".into(),
    };
    assert_eq!(
      serde_json::to_string(&org).expect("serialize"),
      r#"{"kind":"org_recovery","recovery_key":"CCCC-DDDD"}"#
    );
    assert!(!format!("{org:?}").contains("CCCC"));
    assert_eq!(
      serde_json::to_string(&ChatAction::SetRecoveryKey {
        recovery_key: SecretText("K".into())
      })
      .expect("serialize"),
      r#"{"action":"set_recovery_key","recovery_key":"K"}"#
    );
    let stage = ChatAction::StageRecoveryKey {
      recovery_key: SecretText("SSSS-TTTT".into()),
    };
    assert_eq!(
      serde_json::to_string(&stage).expect("serialize"),
      r#"{"action":"stage_recovery_key","recovery_key":"SSSS-TTTT"}"#
    );
    assert!(!format!("{stage:?}").contains("SSSS"));
    let rotate = ChatAction::RotateBackupKey {
      recovery_key: SecretText("QQQQ-ZZZZ".into()),
    };
    assert_eq!(
      serde_json::to_string(&rotate).expect("serialize"),
      r#"{"action":"rotate_backup_key","recovery_key":"QQQQ-ZZZZ"}"#
    );
    assert!(!format!("{rotate:?}").contains("QQQQ"));
    let passkey = PasskeyWire {
      credential_id: "Y3JlZA".into(),
      prf_salt: "c2FsdA".into(),
    };
    let add = ChatAction::AddPasskey {
      passkey: passkey.clone(),
      prf_output: SecretText("T1VU".into()),
    };
    assert_eq!(
      serde_json::to_string(&add).expect("serialize"),
      r#"{"action":"add_passkey","credential_id":"Y3JlZA","prf_salt":"c2FsdA","prf_output":"T1VU"}"#
    );
    assert!(!format!("{add:?}").contains("T1VU"));
    let enroll = EnrollSecret::Passkey {
      passkey,
      prf_output: SecretText("T1VU".into()),
    };
    assert_eq!(
      serde_json::to_string(&enroll).expect("serialize"),
      r#"{"kind":"passkey","credential_id":"Y3JlZA","prf_salt":"c2FsdA","prf_output":"T1VU"}"#
    );
    assert!(!format!("{enroll:?}").contains("T1VU"));
  }

  #[test]
  fn org_recovery_status_has_stable_wire_names() {
    let status = OrgRecoveryStatus::Requested {
      request_id: "77".parse().expect("id"),
      code: "ab12-cd34".into(),
      stage: OrgRecoveryStage::Waiting {
        approvals: 1,
        required_approvals: 2,
      },
    };
    let json = serde_json::to_string(&status).expect("serialize");
    assert_eq!(
      json,
      r#"{"state":"requested","request_id":"77","code":"ab12-cd34","stage":{"stage":"waiting","approvals":1,"required_approvals":2}}"#
    );
    assert_eq!(
      serde_json::from_str::<OrgRecoveryStatus>(&json).expect("parse"),
      status
    );
    assert_eq!(
      serde_json::to_string(&OrgRecoveryStatus::Unavailable).expect("serialize"),
      r#"{"state":"unavailable"}"#
    );
    assert_eq!(
      serde_json::from_str::<OrgRecoveryStatus>(r#"{"state":"paused"}"#).expect("parse"),
      OrgRecoveryStatus::Unknown
    );
    assert_eq!(
      serde_json::from_str::<OrgRecoveryStage>(r#"{"stage":"escalated"}"#).expect("parse"),
      OrgRecoveryStage::Unknown
    );
  }

  #[test]
  fn device_actions_have_stable_wire_names() {
    assert_eq!(
      serde_json::to_string(&CallAction::RefreshDevices).expect("serialize"),
      r#"{"action":"refresh_devices"}"#
    );
    assert_eq!(
      serde_json::to_string(&CallAction::TestSpeakers {
        maybe_device: Some("spk-1".into())
      })
      .expect("serialize"),
      r#"{"action":"test_speakers","maybe_device":"spk-1"}"#
    );
    assert_eq!(
      serde_json::from_str::<CallAction>(r#"{"action":"test_speakers"}"#).expect("parse"),
      CallAction::TestSpeakers { maybe_device: None }
    );
  }

  #[test]
  fn screen_share_without_a_sound_flag_shares_the_picture_only() {
    let older: CallAction = serde_json::from_str(r#"{"action":"start_screen_share"}"#).expect("parse");
    assert_eq!(
      older,
      CallAction::StartScreenShare {
        has_sound: false,
        content_mode: ScreenContentMode::Detail,
        resolution: ScreenShareResolution::Standard,
      }
    );
  }

  /// The desktop page tells its shell what it decodes (#565); older UIs say nothing: H.264 only.
  #[test]
  fn join_carries_the_pages_decoders_only_when_there_are_any() {
    let request = CallRequest {
      conversation: "5".parse().expect("id"),
      kind: crate::calls::CallKind::Direct,
    };
    let mut join = CallAction::join(request, JoinMedia::default());
    let plain = serde_json::to_string(&join).expect("serialize");
    assert!(!plain.contains("video_decoders"), "{plain}");
    if let CallAction::Join { video_decoders, .. } = &mut join {
      video_decoders.push(teamcraft_proto::VideoCodec::Av1);
    }
    let json = serde_json::to_string(&join).expect("serialize");
    assert!(json.ends_with(r#""video_decoders":["av1"]}"#), "{json}");
    assert_eq!(serde_json::from_str::<CallAction>(&json).expect("parse"), join);
  }

  #[test]
  fn status_is_tagged_by_state() {
    let status = CoreStatus::NeedsEnrollment {
      has_existing_identity: true,
      was_data_lost: false,
      can_restore_on_device: false,
    };
    assert_eq!(
      serde_json::to_string(&status).expect("serialize"),
      r#"{"state":"needs_enrollment","has_existing_identity":true}"#
    );
    let lost: CoreStatus = serde_json::from_str(
      r#"{"state":"needs_enrollment","has_existing_identity":true,"was_data_lost":true,"can_restore_on_device":true}"#,
    )
    .expect("parse");
    assert_eq!(
      lost,
      CoreStatus::NeedsEnrollment {
        has_existing_identity: true,
        was_data_lost: true,
        can_restore_on_device: true,
      }
    );
    assert_eq!(
      serde_json::to_string(&CoreStatus::Stopped).expect("serialize"),
      r#"{"state":"stopped"}"#
    );
    assert_eq!(
      serde_json::to_string(&CoreStatus::StoreInUse).expect("serialize"),
      r#"{"state":"store_in_use"}"#
    );
    let unreadable = CoreStatus::StoreUnreadable {
      problem: StoreProblem::NewerVersion,
    };
    assert_eq!(
      serde_json::to_string(&unreadable).expect("serialize"),
      r#"{"state":"store_unreadable","problem":"newer_version"}"#
    );
    let newer: CoreStatus =
      serde_json::from_str(r#"{"state":"store_unreadable","problem":"locked"}"#).expect("parse");
    assert_eq!(
      newer,
      CoreStatus::StoreUnreadable {
        problem: StoreProblem::Unknown
      }
    );
  }

  #[test]
  fn store_health_is_forward_compatible() {
    assert_eq!(
      serde_json::to_string(&StoreHealth::QuotaExceeded).expect("serialize"),
      r#""quota_exceeded""#
    );
    let newer: StoreHealth = serde_json::from_str(r#""read_only""#).expect("parse");
    assert_eq!(newer, StoreHealth::Unknown);
  }
}
