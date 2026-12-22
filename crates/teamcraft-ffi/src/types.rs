//! Records and enums crossing the FFI. IDs are decimal snowflake strings: Kotlin and Swift have no
//! 64-bit unsigned type that matches, and the app only passes them back.

use teamcraft_client_api::model::{self as view, ConversationKind as ConversationKindView, PresenceStatus};
use teamcraft_core::UnreadableStore;
use teamcraft_core::client::LinkRequestInfo;
use teamcraft_core::device_activity::AppUse;
use teamcraft_core::notified::{
  NotifiedContent, NotifiedConversation as NotifiedConversationCore, NotifiedMessage as NotifiedMessageCore,
};
use teamcraft_core::notify_rules::MentionPreferences;
use teamcraft_core::pending_work::{ConversationOutbox, PendingWork};
use teamcraft_core::prefetch::SegmentPrefetch;
use teamcraft_core::push_guard::{PushDiagnostics, Suppression};
use teamcraft_core::push_preview::{AttachmentKind, PreviewContent, PreviewGap, PushPreview};
use teamcraft_proto::{
  DeviceLinkPlatform, Id, PushContentMode, PushKind, PushProvider, SignInReason,
  TestPushOutcome as TestPushOutcomeProto, TestPushResponse,
};

/// Where what one conversation's screen reads stands (issue #2533,
/// [`crate::TeamCraft::conversation_revision`]): the screen reads again only once it differs from
/// the one its last pass read at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ConversationRevision {
  /// Moves with the conversation's own messages and records.
  pub conversation: u64,
  /// Moves with what every conversation's screen may read (names, spaces, the workspace).
  pub shared: u64,
  /// Moves with people's presence and custom status, shown next to names.
  pub presence: u64,
}

impl From<teamcraft_core::store::ViewRevision> for ConversationRevision {
  fn from(revision: teamcraft_core::store::ViewRevision) -> Self {
    Self {
      conversation: revision.conversation,
      shared: revision.shared,
      presence: revision.presence,
    }
  }
}

/// What moved of the screens' numbers since a reader's last look ([`crate::TeamCraft::view_moves_since`],
/// issue #2533): one call per change for all of an app's screens, instead of one per screen.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ViewMovesItem {
  /// Where the reader stands now: pass it to the next call.
  pub at: u64,
  /// What every screen may read moved (people, spaces, the workspace, records not placed); it
  /// covers presence and every conversation too.
  pub is_shared: bool,
  /// People's presence or custom status moved: a screen that shows them reads its names again.
  pub is_presence: bool,
  /// The conversations whose own records or messages moved.
  pub conversation_ids: Vec<String>,
}

impl From<teamcraft_core::store::ViewMovesSince> for ViewMovesItem {
  fn from(moves: teamcraft_core::store::ViewMovesSince) -> Self {
    Self {
      at: moves.at,
      is_shared: moves.is_shared,
      is_presence: moves.is_presence,
      conversation_ids: moves.conversations.iter().map(ToString::to_string).collect(),
    }
  }
}

/// The rows a windowed feed asks for ([`crate::TeamCraft::message_span`], issue #2618).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FeedWindowSpan {
  /// The oldest message the feed shows; without it the window starts `older` before its end.
  pub maybe_oldest: Option<FeedEdge>,
  /// Messages to add before the oldest one: a page back.
  pub older: u32,
  /// The newest message the feed shows while it doesn't reach the newest messages; without it
  /// the window runs through the newest message.
  pub maybe_newest: Option<FeedEdge>,
  /// Messages to add after the newest one: a page forward.
  pub newer: u32,
  /// The most messages the window holds: paging forward alone drops the oldest, anything else the
  /// newest.
  pub max_rows: u32,
}

/// A message at one end of a windowed feed: its ID, and when it was sent, which finds the place
/// again when the message went away.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FeedEdge {
  pub id: String,
  pub sent_at_ms: i64,
}

impl FeedWindowSpan {
  pub(crate) fn to_core(&self) -> Result<teamcraft_core::ui_backend::FeedSpan, crate::error::TeamCraftError> {
    let anchor = |maybe_edge: &Option<FeedEdge>| {
      crate::engine::feed_anchor(
        maybe_edge.as_ref().map(|edge| edge.id.as_str()),
        maybe_edge.as_ref().map_or(0, |edge| edge.sent_at_ms),
      )
    };
    Ok(teamcraft_core::ui_backend::FeedSpan {
      maybe_oldest: anchor(&self.maybe_oldest)?,
      older: crate::engine::older_len(self.older),
      maybe_newest: anchor(&self.maybe_newest)?,
      newer: crate::engine::older_len(self.newer),
      max_rows: crate::engine::older_len(self.max_rows),
    })
  }
}

/// Where the app keeps an account's data.
#[derive(uniffi::Record)]
pub struct AppConfig {
  /// The TeamCraft server, e.g. `https://chat.example.com`.
  pub server_url: String,
  /// The app's private files directory.
  pub data_dir: String,
  /// Separates accounts on one device (the OIDC subject is a good choice).
  pub account: String,
  /// 32 random bytes the app keeps wrapped in the Android Keystore (e2ee.md §9.2).
  pub database_key: Vec<u8>,
  /// The push gateway this app was built for (a publisher's store app): device tokens for APNs and
  /// FCM are sealed for it. `None` for self-built apps, which use the gateway their server names.
  #[uniffi(default = None)]
  pub push_gateway_url: Option<String>,
  /// The process runs under a tight memory limit (the iOS notification extension, about 24 MB):
  /// the local store keeps only small caches (issue #155).
  #[uniffi(default = false)]
  pub is_memory_constrained: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum AccountState {
  /// Enroll (a new identity, or recovery when `has_existing_identity`) or link this device.
  NeedsEnrollment { has_existing_identity: bool },
  Ready {
    user_id: String,
    display_name: String,
    /// Shown for out-of-band comparison (safety number).
    identity_fingerprint: String,
  },
  /// The local data can't be read by this version, and a retry won't change that (issue #414):
  /// the app offers to set the device up again (`TeamCraft::reset_store`), which sets the file
  /// aside instead of deleting it.
  StoreUnreadable { problem: StoreProblem },
}

/// Why the local data can't be read ([`AccountState::StoreUnreadable`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum StoreProblem {
  /// The file is damaged, or the key that opens it is gone (the keystore lost or replaced it).
  Damaged,
  /// A newer version of the app changed it: update the app.
  NewerVersion,
}

/// What the user does with the app, for presence (`TeamCraft::report_activity`, issue #472).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum AppActivity {
  /// The app came to the foreground (opened, resumed, unlocked).
  Foreground,
  /// The user touched the screen or pressed a key.
  Interaction,
  /// The app went to the background.
  Background,
}

/// Where the gateway connection stands. The banner follows this, not the OS connectivity: the
/// device can be online while the server is unreachable or the session expired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ConnectionState {
  Connecting,
  Connected,
  /// Connected, but the server answers late (a saturated or very slow link): requests still
  /// complete. The banner says "slow", not "unreachable".
  Slow,
  /// Not connected; the next attempt starts at `retry_at_ms` (Unix milliseconds).
  /// `maybe_interception` names what answered instead of the server, if known.
  Offline {
    retry_at_ms: i64,
    maybe_interception: Option<NetworkInterception>,
  },
  /// The server refused the access token: the user has to sign in again.
  SignInRequired,
  /// The identity provider lists no TeamCraft role for the account any more. Nothing works until
  /// an admin gives one back; then signing in again does.
  NoRoleLeft,
}

/// An HTTP proxy the platform reports (see `set_network_proxy`).
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct NetworkProxy {
  pub host: String,
  pub port: u16,
  /// Hosts that bypass it (`example.com`, `*.example.com`, `10.0.0.0/8`).
  pub exclusions: Vec<String>,
}

/// Something on the network that answered instead of the server (issue #157).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NetworkInterception {
  /// The network's login page (hotel, train, guest Wi-Fi): the user signs in to it first.
  CaptivePortal,
  /// A certificate the device doesn't trust, usually a proxy that inspects encrypted traffic.
  UntrustedCertificate,
}

/// What a device that asks to be linked runs on (e2ee.md §5); shown in the prompt on the user's
/// other devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum LinkPlatform {
  Android,
  Ios,
  Macos,
  Windows,
  Linux,
  Web,
  Other,
}

/// A new device of the user that asks to be linked and waits for a decision.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct LinkRequestItem {
  /// Names the request in `review_link_request` and `reject_link_request`.
  pub id: String,
  pub device_name: String,
  pub platform: LinkPlatform,
  /// Seconds the request stays open, when it was read.
  pub seconds_left: u64,
}

// Serialized for the chat list a start shows first (`reads::KeptChatList`, issue #1758).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Enum)]
pub enum ConversationKind {
  Public,
  Private,
  Direct,
  Group,
  Integration,
}

/// Whether the menu of a channel or space offers "Leave" (#1105); the core's rule, so the apps
/// don't re-implement it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum LeaveChoice {
  /// Not offered (DMs, group DMs).
  Hidden,
  Allowed,
  /// The user is the last admin: the entry is disabled and says to hand the role on first.
  LastAdmin,
  /// Nobody else is in the channel: leaving deletes it, and the confirmation says so.
  LastMember,
}

impl From<teamcraft_client_api::entry_rules::LeaveChoice> for LeaveChoice {
  fn from(choice: teamcraft_client_api::entry_rules::LeaveChoice) -> Self {
    use teamcraft_client_api::entry_rules::LeaveChoice as Rule;
    match choice {
      Rule::Hidden => Self::Hidden,
      Rule::Allowed => Self::Allowed,
      Rule::LastAdmin => Self::LastAdmin,
      Rule::LastMember => Self::LastMember,
    }
  }
}

/// What the menu of a space offers beyond what the conversation list already knows.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SpaceMenuItem {
  pub name: String,
  pub has_unread: bool,
  pub leave: LeaveChoice,
  /// "Delete space" is offered (`delete_space`).
  #[uniffi(default = false)]
  pub can_delete: bool,
  /// How many channels go with the space.
  #[uniffi(default = 0)]
  pub channel_count: u32,
}

/// What the lists show of the other person in a one-to-one DM besides their presence (issue
/// #132): the BOT marker and the avatar colour, the same hue as on desktop and web.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct PeerInfo {
  pub user_id: String,
  /// A bot or integration account.
  pub is_bot: bool,
  /// Hue (0-359) of the generated avatar colour, derived from the user's ID.
  pub avatar_hue: u16,
}

/// Serialized for the chat list a start shows first (`reads::KeptChatList`, issue #1758): one kept
/// by an older version that doesn't decode is not shown.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct ConversationItem {
  pub id: String,
  pub maybe_space_id: Option<String>,
  pub maybe_space_name: Option<String>,
  pub kind: ConversationKind,
  pub name: String,
  pub topic: String,
  pub unread_count: u32,
  pub mention_count: u32,
  pub is_favorite: bool,
  pub is_muted: bool,
  pub can_post: bool,
  /// The other person's presence in a one-to-one DM (the direct messages list shows it).
  #[uniffi(default = None)]
  pub maybe_peer_presence: Option<Presence>,
  // What the user may do here besides posting, as the core decided it from the server's
  // `my_permissions` (issue #758): the apps offer an action only when it is allowed. Defaulted
  // (to offered) for items the apps build themselves; the server checks every request again.
  /// React to messages (`add_reaction`).
  #[uniffi(default = true)]
  pub can_react: bool,
  /// Pin and unpin messages (`manage_bookmarks`).
  #[uniffi(default = true)]
  pub can_manage_bookmarks: bool,
  /// Send a poll (`create_poll`, issue #2120).
  #[uniffi(default = true)]
  pub can_create_poll: bool,
  /// Change the channel itself, such as archiving it (`manage_channel_properties`); never in DMs.
  #[uniffi(default = true)]
  pub can_manage_channel: bool,
  /// Delete the channel for everybody (`delete_channel`); never in DMs.
  #[uniffi(default = false)]
  pub can_delete_channel: bool,
  /// Read-only, and out of the lists by default (issue #212); Browse finds it.
  #[uniffi(default = false)]
  pub is_archived: bool,
  /// The other person in a one-to-one DM, so the list can show their profile picture.
  #[uniffi(default = None)]
  pub maybe_peer_id: Option<String>,
  /// The other person's bot flag and avatar hue in a one-to-one DM, once they are known (#132).
  #[uniffi(default = None)]
  pub maybe_peer: Option<PeerInfo>,
  /// The user's notes to themself ("Notes" in the lists, issue #829), decided by the core from
  /// the DM's participants; its `name` is empty, the apps name it in the user's language.
  #[uniffi(default = false)]
  pub is_notes_to_self: bool,
  /// The start of the unsent text in this conversation's composer (#1220): the lists show it in
  /// place of the newest message. A thread's draft doesn't count here.
  #[uniffi(default = None)]
  pub maybe_draft_preview: Option<String>,
  /// When the newest top-level message was sent; filled only where the order needs it
  /// ([`share_targets`]), `None` elsewhere and for conversations without messages.
  #[uniffi(default = None)]
  pub maybe_last_activity_ms: Option<i64>,
  /// Version of the picture of the conversation's space (`space_picture`); the apps cache the
  /// picture by it. `None`: the space has no picture (or this is a DM), the letter tile shows.
  #[uniffi(default = None)]
  pub maybe_space_image_version: Option<String>,
  /// Version of the channel's own picture (`channel_picture`); the apps cache the picture by it
  /// and show it in place of the space's. `None`: the channel has none (or this is a DM).
  #[uniffi(default = None)]
  pub maybe_image_version: Option<String>,
  /// The core is still catching up this conversation after the device was away (issue #247): the
  /// newest messages may be missing yet, so the apps show that it is loading.
  #[uniffi(default = false)]
  pub is_catching_up: bool,
  /// What the owners of a quiet channel are told (issue #212), as of when the item was made; the
  /// rule is `teamcraft_client_api::inactivity_notice`. Only for who may manage the channel.
  #[uniffi(default = None)]
  #[serde(default)]
  pub maybe_inactivity_notice: Option<InactivityNoticeItem>,
}

/// The inactivity notice of a channel (issue #212): the apps draw its text and, when
/// `offers_keep_open`, a button that sends the `snooze_channel_inactivity` action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct InactivityNoticeItem {
  pub kind: InactivityNoticeKindItem,
  /// Quiet: when it is archived (none: the policy only notices). Archived by the policy: when it is
  /// deleted (none: it is not deleted). Kept open: until when.
  pub maybe_at_ms: Option<i64>,
  /// "Keep open" (for an archived channel: "postpone deletion") is offered.
  pub offers_keep_open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Enum)]
pub enum InactivityNoticeKindItem {
  Quiet,
  ArchivedByPolicy,
  KeptOpen,
}

impl InactivityNoticeItem {
  fn from_notice(notice: teamcraft_client_api::inactivity_notice::InactivityNotice) -> Self {
    use teamcraft_client_api::inactivity_notice::InactivityNotice;
    let (kind, maybe_at) = match notice {
      InactivityNotice::Quiet { archive_at } => (InactivityNoticeKindItem::Quiet, archive_at),
      InactivityNotice::ArchivedByPolicy { delete_at } => {
        (InactivityNoticeKindItem::ArchivedByPolicy, delete_at)
      },
      InactivityNotice::KeptOpen { until } => (InactivityNoticeKindItem::KeptOpen, Some(until)),
    };
    Self {
      kind,
      maybe_at_ms: maybe_at.map(|at| at.0),
      offers_keep_open: notice.offers_keep_open(),
    }
  }
}

/// A user group the composer offers after `@` in a conversation (issue #206): only where the user
/// may mention groups, and a mention of it notifies `notified_count` people there.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MentionableGroupItem {
  /// What follows the `@`.
  pub handle: String,
  /// The group's name; for [`MentionableGroupKindItem::Admins`] the app shows its own translation.
  pub name: String,
  pub kind: MentionableGroupKindItem,
  /// The group's members in the conversation, without the user.
  pub notified_count: u32,
  /// The group's members outside the conversation, who a mention doesn't reach (the hint).
  pub outside_count: u32,
}

/// What kind of group a [`MentionableGroupItem`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MentionableGroupKindItem {
  /// Maintained by admins.
  Custom,
  /// The built-in `@admins`: the instance's admins and owners.
  Admins,
}

/// Who the group mentions in a text reach (issue #206), for the hint and the confirmation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct GroupMentionReachItem {
  /// People the groups mentioned in the text notify, each once.
  pub notified_count: u32,
  /// Members of those groups outside the conversation, who aren't notified.
  pub outside_count: u32,
}

impl From<&teamcraft_client_api::model::MentionableGroup> for MentionableGroupItem {
  fn from(group: &teamcraft_client_api::model::MentionableGroup) -> Self {
    use teamcraft_client_api::model::MentionableGroupKind;
    Self {
      handle: group.handle.clone(),
      name: group.name.clone(),
      kind: match group.kind {
        MentionableGroupKind::Custom => MentionableGroupKindItem::Custom,
        MentionableGroupKind::Admins => MentionableGroupKindItem::Admins,
      },
      notified_count: u32::try_from(group.notified.len()).unwrap_or(u32::MAX),
      outside_count: group.outside_count,
    }
  }
}

/// How far conversations with messages waiting for keys have caught up (issue #888).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct KeyCatchUpItem {
  pub caught_up: u32,
  pub total: u32,
}

/// How far the first sync of a newly set up device is, for the bar under the top bar.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct FirstSyncItem {
  pub stage: FirstSyncStageItem,
  /// Conversations done in this stage.
  pub done: u32,
  /// Conversations in this stage; 0 until the list is here.
  pub total: u32,
  /// How far overall, from 0 to 1; `None` for an indeterminate bar (nothing finished yet).
  pub maybe_fraction: Option<f32>,
}

/// What the first sync is reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum FirstSyncStageItem {
  /// The newest messages of every conversation.
  Newest,
  /// Older messages, in the background.
  Older,
}

/// What still waits for the server (issue #158): the app keeps background time while it isn't
/// empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PendingWorkItem {
  /// Messages in the outbox that will be sent again (not those the server refused for good).
  pub sends: u32,
  /// Messages whose files are still going up.
  pub uploads: u32,
  /// Read positions, pins, presence, changed reminders and the like.
  pub actions: u32,
  pub is_empty: bool,
}

impl From<PendingWork> for PendingWorkItem {
  fn from(work: PendingWork) -> Self {
    let count = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
    Self {
      sends: count(work.sends),
      uploads: count(work.uploads),
      actions: count(work.actions + usize::from(work.has_reminders)),
      is_empty: work.is_empty(),
    }
  }
}

/// One conversation's own messages in the outbox (#1972): a reply from a notification or the car
/// shows "sending" while `sending` is above 0, and "failed" once `failed` rose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ConversationOutboxItem {
  /// Messages that will be sent (again).
  pub sending: u32,
  /// Messages the server refused for good; they wait for "Try again" or "Delete" in the app.
  pub failed: u32,
}

impl From<ConversationOutbox> for ConversationOutboxItem {
  fn from(outbox: ConversationOutbox) -> Self {
    let count = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
    Self {
      sending: count(outbox.sending),
      failed: count(outbox.failed),
    }
  }
}

/// An emoji the composer offers for a typed `:name`.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct EmojiSuggestion {
  pub emoji: String,
  /// Its name without colons (`thumbsup`).
  pub shortcode: String,
}

/// What the sign-in screen shows of the server's brand.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct LoginBrand {
  pub display_name: String,
  /// The server serves its built-in brand (no brand configured): the screens show TeamCraft's own
  /// look, not a second tile beside it.
  pub is_product: bool,
  /// The brand's square icon, for its tile beside TeamCraft's (issue #463).
  pub maybe_icon_url: Option<String>,
  /// The dark theme's icon (the light one when the brand has no dark variant).
  pub maybe_icon_dark_url: Option<String>,
  pub maybe_logo_url: Option<String>,
  /// The dark theme's logo (the light one when the brand has no dark variant).
  pub maybe_logo_dark_url: Option<String>,
  /// Heading and text in the asked language (else English).
  pub maybe_title: Option<String>,
  pub maybe_text: Option<String>,
  pub links: BrandLinks,
  /// The brand's accent colors (checked `#rgb`/`#rrggbb`) for the light theme.
  pub light: BrandAccent,
  /// The same for the dark theme.
  pub dark: BrandAccent,
  /// The brand's default colour theme and what people may pick (docs/branding.md §5.1).
  pub theme_policy: crate::color_theme::AppThemePolicy,
}

/// The brandable accent tokens (branding.md §4); absent keys keep the app's own colors.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct BrandAccent {
  pub maybe_accent: Option<String>,
  pub maybe_accent_strong: Option<String>,
  pub maybe_on_accent: Option<String>,
  pub maybe_accent_soft: Option<String>,
}

/// The brand's legal, support and documentation links; https only.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct BrandLinks {
  pub maybe_support: Option<String>,
  /// The instance's user documentation (Help & about, issue #410).
  pub maybe_documentation: Option<String>,
  pub maybe_privacy: Option<String>,
  pub maybe_terms: Option<String>,
  pub maybe_imprint: Option<String>,
}

/// What a wake-up asks the app to do (notifications.md, "Mobile push delivery").
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PushNotificationKind {
  /// Show a message notification (Android: the conversation's MessagingStyle notification).
  Message,
  /// Report an incoming call (Android: full-screen notification, iOS: CallKit).
  Call,
  /// A planned meeting starts soon: a normal notification with Join, on the meetings channel.
  MeetingReminder,
  /// A planned meeting has started: a normal notification with Join, on the meetings channel.
  MeetingStart,
  /// The organizer named the user a co-host of the meeting whose chat is the conversation (#1720):
  /// a normal notification on the meetings channel, no Join.
  MeetingCoHost,
  /// The meeting whose chat is the conversation was handed over to the user (#1720).
  MeetingHandover,
  /// Remove what was shown: the conversation (or thread) up to `maybe_message_id` was read on
  /// another device, or, with `maybe_call_id`, the ring ended. Never shows anything.
  Dismiss,
  /// The group of a message the user scheduled changed: seal it again
  /// ([`crate::TeamCraft::seal_scheduled_messages`]). Never shows anything.
  ScheduledSeal,
  /// Messages came that the device got no visible push for: catch up in the background
  /// ([`crate::TeamCraft::catch_up_in_background`]). Never shows anything.
  Sync,
  /// The diagnostics' test push: show a short confirmation on the "other" channel.
  Test,
  /// A kind this version doesn't know: show nothing.
  Unknown,
}

/// Why the device keeps a push silent although the server sent it (its own second check).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NotificationSuppression {
  Muted,
  DoNotDisturb,
}

/// How much a message notification shows: the app's privacy setting, and (as a limit) the
/// workspace policy. The stricter of the two applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NotificationContent {
  /// Sender, conversation and the beginning of the text.
  Content,
  /// Sender and conversation; "New message" instead of the text.
  SenderOnly,
  /// "New message" only.
  Nothing,
}

/// The device's own setting and the limit the workspace policy sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct NotificationContentSettings {
  pub device: NotificationContent,
  pub workspace: NotificationContent,
}

/// What kind of file a pushed message carries, for a label instead of the file name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NotificationAttachmentKind {
  Image,
  Video,
  Audio,
  File,
}

/// The sender's small preview of a pushed photo or video (`teamcraft_core::push_preview::PreviewPicture`).
/// It comes from the sender: the apps decode it themselves before the system shows it.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotificationPicture {
  pub kind: NotificationAttachmentKind,
  /// `image/png` or `image/jpeg`, from the bytes themselves.
  pub media_type: String,
  pub bytes: Vec<u8>,
}

impl std::fmt::Debug for NotificationPicture {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("NotificationPicture")
      .field("kind", &self.kind)
      .field("media_type", &self.media_type)
      .field("bytes", &self.bytes.len())
      .finish()
  }
}

/// Why a message notification shows less than the message (for the diagnostics; never content).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NotificationGap {
  /// Signed out or no access token: the message could not be fetched.
  NoSession,
  /// Fetching, decrypting or verifying failed (offline, keys not arrived yet).
  NotDecrypted,
  /// Fetching took longer than the notification's time budget.
  TimedOut,
  /// Of a kind this version doesn't know (from a newer client): it may be a message.
  NotShowable,
  /// A reaction, edit, delete or another change to the conversation: no message to announce. Added
  /// with #1249; a client that ignores it shows "New message" as it did before.
  Hidden,
  /// This user was added to the conversation: the app says so ("added you") instead of "New
  /// message". Added with #1249; a client that ignores it shows "New message" as before.
  AddedYou,
  /// An edit of the channel's notes mentions this user (issue #2361): the app says "mentioned you
  /// in the notes" and opens the page (`opens_notes`, `maybe_notes_page_id`).
  MentionedInNotes,
  /// The workspace policy shows less.
  WorkspacePolicy,
  /// This device's setting shows less.
  DeviceSetting,
}

/// What the device saw of pushes, for the notification diagnostics screen.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PushDiagnosticsInfo {
  pub received_count: u64,
  pub maybe_last_received_at_ms: Option<i64>,
  pub maybe_last_kind: Option<PushNotificationKind>,
  /// From the server sending to the device opening the last push.
  pub maybe_last_delay_ms: Option<i64>,
  pub maybe_last_test_at_ms: Option<i64>,
}

/// How the push service took a test push.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TestPushOutcome {
  Sent,
  NotRegistered,
  NotConfigured,
  Unavailable,
  Rejected,
  /// The registration was dead; register again.
  Gone,
  Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TestPushResult {
  pub outcome: TestPushOutcome,
  /// `apns`, `fcm`, `unifiedpush` or `webpush` as the server knows the registration.
  pub maybe_provider: Option<String>,
  pub sent_at_ms: i64,
}

/// What a notification shows; the app formats it (MessagingStyle on Android) and translates the
/// fallback texts.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PushNotification {
  pub kind: PushNotificationKind,
  pub conversation_id: String,
  pub maybe_message_id: Option<String>,
  pub maybe_conversation_name: Option<String>,
  pub maybe_sender_id: Option<String>,
  pub maybe_sender_name: Option<String>,
  /// The name is an integration source's: the app marks it as a bot. Defaulted, so items the apps
  /// build need no change.
  #[uniffi(default = false)]
  pub is_sender_source: bool,
  /// The source's picture (`integration_source_picture` with this conversation), shown in place of
  /// the bot's avatar; `None` without one. Defaulted, as above.
  #[uniffi(default = None)]
  pub maybe_sender_source_picture_sha256: Option<String>,
  /// Version of the channel's own picture (`channel_picture`), the app's cache key; `None` for DMs,
  /// a channel without one, and where the conversation's name doesn't show. Defaulted, as above.
  #[uniffi(default = None)]
  pub maybe_channel_image_version: Option<String>,
  /// The decrypted text, if the message could be read.
  pub maybe_text: Option<String>,
  /// A file's name, if the message is a file.
  pub maybe_file_name: Option<String>,
  /// What kind of file, if the message is a file.
  pub maybe_attachment_kind: Option<NotificationAttachmentKind>,
  /// The sender's small preview of the message's photo or video, shown with the text (a
  /// caption, or "Photo"). Content: it comes only where the text does. Defaulted, so items the
  /// apps build need no change.
  #[uniffi(default = None)]
  pub maybe_picture: Option<NotificationPicture>,
  /// Why less than the message is shown, if it is.
  pub maybe_gap: Option<NotificationGap>,
  pub is_direct: bool,
  pub is_mention: bool,
  pub is_urgent: bool,
  /// A ring, not a message: the app reports an incoming call instead of showing text.
  pub is_call: bool,
  /// Show without sound or vibration (the sender sent it silently).
  pub is_silent: bool,
  /// The message is known to belong to `conversation_id` (found locally, or decrypted and
  /// signature-checked there). Offer reply and mark-read only then: the conversation of a
  /// wake-up alone is the server's word.
  pub is_conversation_verified: bool,
  /// The thread the message replies in, or (dismiss) the thread that was read.
  pub maybe_thread_id: Option<String>,
  /// The ringing call, or (dismiss) the call whose ring ended.
  pub maybe_call_id: Option<String>,
  /// What the app icon badge should show now.
  pub maybe_badge: Option<u32>,
  /// When the server sent the push (order notifications by message time, not by arrival).
  pub maybe_sent_at_ms: Option<i64>,
  /// The message was shown before: don't post or alert again (urgent repeats are never duplicates).
  pub is_duplicate: bool,
  /// The read position this device knows has passed the message: read elsewhere before it got
  /// looked at. Android takes the line away; a client that ignores it shows it as before.
  pub is_read: bool,
  /// The device's own check of mutes and DND says: show nothing (iOS without the filtering
  /// entitlement: show it silently).
  pub maybe_suppression: Option<NotificationSuppression>,
  /// A ring looked at late ([`crate::TeamCraft::notification_for_late_push`]): the server's call
  /// history says this user didn't miss the call, they answered it on another device (issue #1257).
  /// The app shows no missed call then. Defaulted, so items the apps build need no change.
  #[uniffi(default = false)]
  pub is_ring_answered: bool,
  /// The meeting a reminder or start notice tells about (the notification's tag, so the start
  /// replaces the reminder). Defaulted, so items the apps build need no change.
  #[uniffi(default = None)]
  pub maybe_meeting_id: Option<String>,
  /// When the meeting starts (milliseconds since 1970). Defaulted, as above.
  #[uniffi(default = None)]
  pub maybe_meeting_starts_at_ms: Option<i64>,
  /// Whole minutes left when the server sent the reminder. Defaulted, as above.
  #[uniffi(default = None)]
  pub maybe_meeting_minutes: Option<u32>,
  /// A mention in the channel's notes (issue #2361): opening the notification opens the notes on
  /// the page `maybe_notes_page_id` names (`None`: the channel's first page). Defaulted, as above.
  #[uniffi(default = false)]
  pub opens_notes: bool,
  #[uniffi(default = None)]
  pub maybe_notes_page_id: Option<String>,
}

/// What the newest notification showed of a conversation (issue #1065): opening it from the
/// notification shows this while the device hasn't caught the conversation up yet, never an empty
/// screen without a name.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct NotifiedConversation {
  pub conversation_id: String,
  /// Channel name, or the other participants of a DM.
  pub maybe_name: Option<String>,
  pub is_direct: bool,
  /// The notified message, while the store doesn't have it yet.
  pub maybe_message: Option<NotifiedMessage>,
}

/// The message a notification showed, as far as it could be read.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct NotifiedMessage {
  pub message_id: String,
  pub maybe_sender_id: Option<String>,
  pub maybe_sender_name: Option<String>,
  /// The name is an integration source's: the app marks it as a bot. Defaulted, so items the apps
  /// build need no change.
  #[uniffi(default = false)]
  pub is_sender_source: bool,
  /// The decrypted text, if the message could be read.
  pub maybe_text: Option<String>,
  /// A file's name, if the message is a file.
  pub maybe_file_name: Option<String>,
  /// The thread it replies in: then it is not part of the conversation's own feed.
  pub maybe_thread_id: Option<String>,
  /// When it was sent (the server's clock, from the message ID).
  pub sent_at_ms: i64,
}

/// Device-local mention preferences (as on desktop): the server routes push by explicit mentions,
/// these are applied to the decrypted text on the device.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MentionSettings {
  pub is_first_name_mention: bool,
  pub do_channel_mentions_notify: bool,
  /// Words that count as a mention (case-insensitive, matched anywhere in the text).
  pub keywords: Vec<String>,
}

/// What a search segment prefetch did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SegmentPrefetchResult {
  pub fetched: u32,
  /// Left out because they would exceed the size cap.
  pub skipped: u32,
  /// Bytes of the segments kept on this device.
  pub stored_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PushService {
  Fcm,
  UnifiedPush,
  /// Apple Push Notification service (the iOS app; the token is the hex device token).
  Apns,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Enum)]
pub enum Presence {
  /// "Available": automatic.
  Online,
  /// Set by hand, and by the server during a call or meeting (#1578).
  Busy,
  BeRightBack,
  Away,
  DoNotDisturb,
  Offline,
}

impl ConversationItem {
  /// The list entry of a conversation; the caller looks up the space's name and the DM peer.
  /// `is_guest` is the user's, for what a conversation offers when an older server didn't say
  /// (issue #758).
  pub(crate) fn from_view(
    conversation: view::Conversation,
    maybe_space_name: Option<String>,
    maybe_peer: Option<DirectPeer>,
    is_guest: bool,
  ) -> Self {
    let maybe_inactivity_notice = conversation
      .inactivity_notice(now_ms())
      .map(InactivityNoticeItem::from_notice);
    Self {
      maybe_inactivity_notice,
      can_react: conversation.can_react(),
      can_manage_bookmarks: conversation.can_manage_bookmarks(is_guest),
      can_create_poll: conversation.can_create_poll(),
      can_manage_channel: conversation.can_manage_channel(),
      can_delete_channel: conversation.can_delete_channel(),
      id: conversation.id.to_string(),
      maybe_space_id: conversation.maybe_space.map(|space| space.to_string()),
      maybe_space_name,
      kind: ConversationKind::from_view(conversation.kind),
      name: conversation.name,
      topic: conversation.topic,
      unread_count: conversation.unread_count,
      mention_count: conversation.mention_count,
      is_favorite: conversation.is_favorite,
      is_muted: conversation.is_muted,
      can_post: conversation.can_post,
      is_archived: conversation.is_archived,
      maybe_peer_presence: maybe_peer.as_ref().and_then(|peer| peer.maybe_presence),
      maybe_peer: maybe_peer.as_ref().and_then(|peer| {
        peer.maybe_profile.map(|(is_bot, avatar_hue)| PeerInfo {
          user_id: peer.id.to_string(),
          is_bot,
          avatar_hue,
        })
      }),
      maybe_peer_id: maybe_peer.map(|peer| peer.id.to_string()),
      is_notes_to_self: conversation.is_notes_to_self,
      maybe_draft_preview: conversation.maybe_draft_preview,
      maybe_last_activity_ms: None,
      maybe_space_image_version: None,
      maybe_image_version: conversation.maybe_image_version,
      is_catching_up: conversation.is_catching_up,
    }
  }
}

/// Milliseconds since the Unix epoch, for what a notice says at the time an item is made.
fn now_ms() -> i64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0, |elapsed| {
      i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
    })
}

/// Where a share from another app can go (issue #829): the conversations the user may post in,
/// their notes first, then the most recently active, then by name.
pub(crate) fn share_targets(items: Vec<ConversationItem>) -> Vec<ConversationItem> {
  let mut targets: Vec<ConversationItem> = items.into_iter().filter(|item| item.can_post).collect();
  targets.sort_by(|a, b| {
    b.is_notes_to_self
      .cmp(&a.is_notes_to_self)
      .then_with(|| b.maybe_last_activity_ms.cmp(&a.maybe_last_activity_ms))
      .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
  });
  targets
}

/// The other person in a one-to-one DM; `maybe_presence` is `None` while they are not known yet.
pub(crate) struct DirectPeer {
  pub(crate) id: view::UserId,
  pub(crate) maybe_presence: Option<Presence>,
  /// Bot flag and avatar hue, known together with the user.
  pub(crate) maybe_profile: Option<(bool, u16)>,
}

impl ConversationKind {
  pub(crate) fn from_view(kind: ConversationKindView) -> Self {
    match kind {
      ConversationKindView::Public => Self::Public,
      ConversationKindView::Private => Self::Private,
      ConversationKindView::Direct => Self::Direct,
      ConversationKindView::Group => Self::Group,
      ConversationKindView::Integration => Self::Integration,
    }
  }
}

impl From<PushPreview> for PushNotification {
  fn from(preview: PushPreview) -> Self {
    let (maybe_text, maybe_file_name, maybe_attachment_kind) = match preview.content {
      PreviewContent::Text(text) => (Some(text), None, None),
      PreviewContent::File { file_name, kind } => (None, Some(file_name), Some(kind.into())),
      PreviewContent::Unavailable => (None, None, None),
    };
    let wake_up = &preview.wake_up;
    Self {
      kind: notification_kind(&wake_up.kind),
      maybe_thread_id: wake_up.maybe_thread_id.map(|id| id.to_string()),
      maybe_call_id: wake_up.maybe_call_id.map(|id| id.to_string()),
      // Counted on the device once the push's records are stored (`TeamCraft::with_device_badge`);
      // the server sends no badge (docs/unread-model.md §4.6).
      maybe_badge: None,
      maybe_sent_at_ms: wake_up.maybe_sent_at.map(|at| at.0),
      is_duplicate: false,
      is_read: false,
      maybe_suppression: None,
      is_ring_answered: false,
      maybe_meeting_id: wake_up
        .maybe_meeting
        .map(|meeting| meeting.meeting_id.to_string()),
      maybe_meeting_starts_at_ms: wake_up.maybe_meeting.map(|meeting| meeting.starts_at.0),
      maybe_meeting_minutes: teamcraft_core::push_text::meeting_minutes_left(wake_up),
      opens_notes: preview.maybe_notes.is_some(),
      maybe_notes_page_id: preview
        .maybe_notes
        .as_ref()
        .and_then(|notes| notes.maybe_page.as_ref())
        .map(|page| page.as_str().to_owned()),
      conversation_id: preview.wake_up.conversation_id.to_string(),
      maybe_message_id: preview.wake_up.maybe_message_id.map(|id| id.to_string()),
      maybe_conversation_name: preview.maybe_conversation_name,
      maybe_sender_id: preview.wake_up.maybe_sender_id.map(|id| id.to_string()),
      maybe_sender_name: preview.maybe_sender_name,
      is_sender_source: preview.is_sender_source,
      maybe_sender_source_picture_sha256: preview.maybe_sender_source_picture.map(|sha256| sha256.to_hex()),
      maybe_channel_image_version: preview.maybe_channel_image_version,
      maybe_text,
      maybe_file_name,
      maybe_attachment_kind,
      maybe_picture: preview.maybe_picture.map(|picture| NotificationPicture {
        kind: picture.kind.into(),
        media_type: picture.media_type.to_owned(),
        bytes: picture.bytes,
      }),
      maybe_gap: preview.maybe_gap.map(Into::into),
      is_direct: preview.is_direct,
      is_mention: preview.wake_up.kind == PushKind::Mention,
      is_urgent: preview.wake_up.is_urgent,
      is_call: preview.wake_up.kind == PushKind::Call,
      is_silent: preview.is_silent,
      is_conversation_verified: preview.is_conversation_verified,
    }
  }
}

impl From<NotifiedConversationCore> for NotifiedConversation {
  fn from(notified: NotifiedConversationCore) -> Self {
    Self {
      conversation_id: notified.conversation_id.to_string(),
      maybe_name: notified.maybe_name,
      is_direct: notified.is_direct,
      maybe_message: notified.maybe_message.map(Into::into),
    }
  }
}

impl From<NotifiedMessageCore> for NotifiedMessage {
  fn from(message: NotifiedMessageCore) -> Self {
    let (maybe_text, maybe_file_name) = match message.content {
      NotifiedContent::Text { text } => (Some(text), None),
      NotifiedContent::File { file_name } => (None, Some(file_name)),
      NotifiedContent::Unavailable => (None, None),
    };
    Self {
      message_id: message.message_id.to_string(),
      maybe_sender_id: message.maybe_sender_id.map(|id| id.to_string()),
      maybe_sender_name: message.maybe_sender_name,
      is_sender_source: message.is_sender_source,
      maybe_text,
      maybe_file_name,
      maybe_thread_id: message.maybe_thread_id.map(|id| id.to_string()),
      sent_at_ms: message.message_id.snowflake().unix_millis(),
    }
  }
}

impl From<AttachmentKind> for NotificationAttachmentKind {
  fn from(kind: AttachmentKind) -> Self {
    match kind {
      AttachmentKind::Image => Self::Image,
      AttachmentKind::Video => Self::Video,
      AttachmentKind::Audio => Self::Audio,
      AttachmentKind::Other => Self::File,
    }
  }
}

impl From<PreviewGap> for NotificationGap {
  fn from(gap: PreviewGap) -> Self {
    match gap {
      PreviewGap::NoSession => Self::NoSession,
      PreviewGap::NotDecrypted => Self::NotDecrypted,
      PreviewGap::TimedOut => Self::TimedOut,
      PreviewGap::NotShowable => Self::NotShowable,
      PreviewGap::Hidden => Self::Hidden,
      PreviewGap::AddedYou => Self::AddedYou,
      PreviewGap::MentionedInNotes => Self::MentionedInNotes,
      PreviewGap::WorkspacePolicy => Self::WorkspacePolicy,
      PreviewGap::DeviceSetting => Self::DeviceSetting,
    }
  }
}

impl From<NotificationContent> for PushContentMode {
  fn from(content: NotificationContent) -> Self {
    match content {
      NotificationContent::Content => Self::Full,
      NotificationContent::SenderOnly => Self::Sender,
      NotificationContent::Nothing => Self::Generic,
    }
  }
}

impl From<&PushContentMode> for NotificationContent {
  /// A mode from a newer server counts as the strictest one.
  fn from(mode: &PushContentMode) -> Self {
    match mode {
      PushContentMode::Full => Self::Content,
      PushContentMode::Sender => Self::SenderOnly,
      PushContentMode::Generic | PushContentMode::Unknown(_) => Self::Nothing,
    }
  }
}

pub(crate) fn notification_kind(kind: &PushKind) -> PushNotificationKind {
  match kind {
    PushKind::Message | PushKind::Mention => PushNotificationKind::Message,
    PushKind::Call => PushNotificationKind::Call,
    PushKind::MeetingReminder => PushNotificationKind::MeetingReminder,
    PushKind::MeetingStart => PushNotificationKind::MeetingStart,
    PushKind::MeetingCoHost => PushNotificationKind::MeetingCoHost,
    PushKind::MeetingHandover => PushNotificationKind::MeetingHandover,
    PushKind::Dismiss => PushNotificationKind::Dismiss,
    PushKind::ScheduledSeal => PushNotificationKind::ScheduledSeal,
    PushKind::Sync => PushNotificationKind::Sync,
    PushKind::Test => PushNotificationKind::Test,
    PushKind::Unknown(_) => PushNotificationKind::Unknown,
  }
}

impl From<Suppression> for NotificationSuppression {
  fn from(suppression: Suppression) -> Self {
    match suppression {
      Suppression::Muted => Self::Muted,
      Suppression::DoNotDisturb => Self::DoNotDisturb,
    }
  }
}

impl From<PushDiagnostics> for PushDiagnosticsInfo {
  fn from(diagnostics: PushDiagnostics) -> Self {
    Self {
      received_count: diagnostics.received_count,
      maybe_last_received_at_ms: diagnostics.maybe_last_received_at_ms,
      maybe_last_kind: diagnostics.maybe_last_kind.as_ref().map(notification_kind),
      maybe_last_delay_ms: diagnostics.maybe_last_delay_ms,
      maybe_last_test_at_ms: diagnostics.maybe_last_test_at_ms,
    }
  }
}

impl From<TestPushResponse> for TestPushResult {
  fn from(response: TestPushResponse) -> Self {
    Self {
      outcome: match response.outcome {
        TestPushOutcomeProto::Sent => TestPushOutcome::Sent,
        TestPushOutcomeProto::NotRegistered => TestPushOutcome::NotRegistered,
        TestPushOutcomeProto::NotConfigured => TestPushOutcome::NotConfigured,
        TestPushOutcomeProto::Unavailable => TestPushOutcome::Unavailable,
        TestPushOutcomeProto::Rejected => TestPushOutcome::Rejected,
        TestPushOutcomeProto::Gone => TestPushOutcome::Gone,
        TestPushOutcomeProto::Unknown(_) => TestPushOutcome::Unknown,
      },
      maybe_provider: response
        .maybe_provider
        .map(|provider| provider.as_str().to_owned()),
      sent_at_ms: response.sent_at.0,
    }
  }
}

impl From<PushService> for PushProvider {
  fn from(service: PushService) -> Self {
    match service {
      PushService::Fcm => Self::Fcm,
      PushService::UnifiedPush => Self::UnifiedPush,
      PushService::Apns => Self::Apns,
    }
  }
}

impl From<PresenceStatus> for Presence {
  fn from(presence: PresenceStatus) -> Self {
    match presence {
      PresenceStatus::Online => Self::Online,
      PresenceStatus::Busy => Self::Busy,
      PresenceStatus::BeRightBack => Self::BeRightBack,
      PresenceStatus::Away => Self::Away,
      PresenceStatus::DoNotDisturb => Self::DoNotDisturb,
      PresenceStatus::Offline => Self::Offline,
    }
  }
}

impl From<Presence> for PresenceStatus {
  fn from(presence: Presence) -> Self {
    match presence {
      Presence::Online => Self::Online,
      Presence::Busy => Self::Busy,
      Presence::BeRightBack => Self::BeRightBack,
      Presence::Away => Self::Away,
      Presence::DoNotDisturb => Self::DoNotDisturb,
      Presence::Offline => Self::Offline,
    }
  }
}

/// A recovery request this device made: the server's ID and the code the user reads to an admin.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrgRecoveryStart {
  pub request_id: String,
  pub verification_code: String,
}

/// Desktop's defaults: the first name and `@channel` notify, no keywords.
impl Default for MentionSettings {
  fn default() -> Self {
    Self {
      is_first_name_mention: true,
      do_channel_mentions_notify: true,
      keywords: Vec::new(),
    }
  }
}

impl From<teamcraft_core::client::SegmentPrefetch> for SegmentPrefetchResult {
  fn from(prefetch: teamcraft_core::client::SegmentPrefetch) -> Self {
    Self {
      fetched: u32::try_from(prefetch.fetched).unwrap_or(u32::MAX),
      skipped: u32::try_from(prefetch.skipped).unwrap_or(u32::MAX),
      stored_bytes: prefetch.stored_bytes,
    }
  }
}

/// When the app downloads shared search index segments ahead of time (the core keeps the choice).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum SegmentPrefetchMode {
  Off,
  /// Only on networks that aren't metered.
  UnmeteredOnly,
  Always,
}

impl From<SegmentPrefetch> for SegmentPrefetchMode {
  fn from(mode: SegmentPrefetch) -> Self {
    match mode {
      SegmentPrefetch::Off => Self::Off,
      SegmentPrefetch::UnmeteredOnly => Self::UnmeteredOnly,
      SegmentPrefetch::Always => Self::Always,
    }
  }
}

impl From<SegmentPrefetchMode> for SegmentPrefetch {
  fn from(mode: SegmentPrefetchMode) -> Self {
    match mode {
      SegmentPrefetchMode::Off => Self::Off,
      SegmentPrefetchMode::UnmeteredOnly => Self::UnmeteredOnly,
      SegmentPrefetchMode::Always => Self::Always,
    }
  }
}

impl From<MentionPreferences> for MentionSettings {
  fn from(preferences: MentionPreferences) -> Self {
    Self {
      is_first_name_mention: preferences.first_name_is_mention,
      do_channel_mentions_notify: preferences.channel_mentions_notify,
      keywords: preferences.keywords,
    }
  }
}

impl From<MentionSettings> for MentionPreferences {
  fn from(settings: MentionSettings) -> Self {
    Self {
      first_name_is_mention: settings.is_first_name_mention,
      channel_mentions_notify: settings.do_channel_mentions_notify,
      keywords: settings.keywords,
    }
  }
}

impl From<teamcraft_core::connection::ConnectionState> for ConnectionState {
  fn from(state: teamcraft_core::connection::ConnectionState) -> Self {
    use teamcraft_core::api::Interception;
    use teamcraft_core::connection::ConnectionState as Core;
    match state {
      Core::Connecting => Self::Connecting,
      Core::Connected => Self::Connected,
      Core::Slow => Self::Slow,
      Core::Offline {
        retry_at_ms,
        maybe_interception,
      } => Self::Offline {
        retry_at_ms,
        // The mobile apps send no proofs yet, so a refused one doesn't reach them.
        maybe_interception: maybe_interception.and_then(|kind| match kind {
          Interception::CaptivePortal => Some(NetworkInterception::CaptivePortal),
          Interception::UntrustedCertificate => Some(NetworkInterception::UntrustedCertificate),
          Interception::ProofRefused => None,
        }),
      },
      Core::SignInRequired {
        reason: SignInReason::NoTeamcraftRole,
      } => Self::NoRoleLeft,
      Core::SignInRequired { .. } => Self::SignInRequired,
      // The mobile apps learn that they are too old from the server's `minimum_client_version`,
      // which follows the data formats (#2707); here it reads as the failed attempt it is.
      Core::UpdateRequired { retry_at_ms } => Self::Offline {
        retry_at_ms,
        maybe_interception: None,
      },
    }
  }
}

impl From<UnreadableStore> for StoreProblem {
  fn from(problem: UnreadableStore) -> Self {
    match problem {
      UnreadableStore::Damaged => Self::Damaged,
      UnreadableStore::NewerVersion => Self::NewerVersion,
    }
  }
}

impl From<AppActivity> for AppUse {
  fn from(activity: AppActivity) -> Self {
    match activity {
      AppActivity::Foreground => Self::Foreground,
      AppActivity::Interaction => Self::Interaction,
      AppActivity::Background => Self::Background,
    }
  }
}

impl From<LinkPlatform> for DeviceLinkPlatform {
  fn from(platform: LinkPlatform) -> Self {
    match platform {
      LinkPlatform::Android => Self::Android,
      LinkPlatform::Ios => Self::Ios,
      LinkPlatform::Macos => Self::Macos,
      LinkPlatform::Windows => Self::Windows,
      LinkPlatform::Linux => Self::Linux,
      LinkPlatform::Web => Self::Web,
      LinkPlatform::Other => Self::Other,
    }
  }
}

impl From<DeviceLinkPlatform> for LinkPlatform {
  fn from(platform: DeviceLinkPlatform) -> Self {
    match platform {
      DeviceLinkPlatform::Android => Self::Android,
      DeviceLinkPlatform::Ios => Self::Ios,
      DeviceLinkPlatform::Macos => Self::Macos,
      DeviceLinkPlatform::Windows => Self::Windows,
      DeviceLinkPlatform::Linux => Self::Linux,
      DeviceLinkPlatform::Web => Self::Web,
      DeviceLinkPlatform::Other => Self::Other,
    }
  }
}

impl From<LinkRequestInfo> for LinkRequestItem {
  fn from(request: LinkRequestInfo) -> Self {
    Self {
      id: request.id,
      device_name: request.device_name,
      platform: request.platform.into(),
      seconds_left: request.seconds_left,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn conversation_items_carry_what_the_user_may_do() {
    let item = |kind, maybe_permissions, is_guest| {
      let conversation = view::Conversation {
        maybe_draft_preview: None,
        maybe_inactivity: None,
        id: view::id_from_raw(5),
        maybe_space: Some(view::id_from_raw(2)),
        kind,
        category: view::SidebarCategory::Channels,
        name: "news".into(),
        topic: "Daily".into(),
        member_ids: Vec::new(),
        unread_count: 3,
        mention_count: 1,
        is_favorite: false,
        is_muted: false,
        can_post: true,
        bookmarks: Vec::new(),
        is_catching_up: false,
        maybe_image_version: None,
        is_notes_to_self: false,
        is_archived: false,
        is_imported: false,
        maybe_permissions,
        has_only_deactivated_others: false,
      };
      ConversationItem::from_view(conversation, Some("Project A".into()), None, is_guest)
    };
    let rights = |item: &ConversationItem| {
      (
        item.can_post,
        item.can_react,
        item.can_manage_bookmarks,
        item.can_manage_channel,
      )
    };
    // The server's answer: a moderated channel where members may post but not react or pin.
    let moderated = item(
      ConversationKindView::Public,
      Some(vec![teamcraft_proto::Permission::CreatePost]),
      false,
    );
    assert_eq!(rights(&moderated), (true, false, false, false));
    assert_eq!(
      (moderated.id.as_str(), moderated.maybe_space_name.as_deref()),
      ("5", Some("Project A"))
    );
    // An older server: the built-in scheme, where guests keep no pins; DMs have no channel.
    assert_eq!(
      rights(&item(ConversationKindView::Private, None, false)),
      (true, true, true, true)
    );
    assert_eq!(
      rights(&item(ConversationKindView::Private, None, true)),
      (true, true, false, true)
    );
    assert_eq!(
      rights(&item(ConversationKindView::Direct, None, false)),
      (true, true, true, false)
    );
  }

  /// Issue #846: the list shows the DM peer's picture, so the item names the peer.
  #[test]
  fn a_direct_conversation_item_names_its_peer() {
    let conversation = view::Conversation {
      maybe_draft_preview: None,
      maybe_inactivity: None,
      id: view::id_from_raw(5),
      maybe_space: None,
      kind: ConversationKindView::Direct,
      category: view::SidebarCategory::DirectMessages,
      name: "Alex Example".into(),
      topic: String::new(),
      member_ids: vec![view::id_from_raw(1), view::id_from_raw(42)],
      unread_count: 0,
      mention_count: 0,
      is_favorite: false,
      is_muted: false,
      can_post: true,
      bookmarks: Vec::new(),
      is_catching_up: false,
      maybe_image_version: None,
      is_notes_to_self: false,
      is_archived: false,
      is_imported: false,
      maybe_permissions: None,
      has_only_deactivated_others: false,
    };
    let peer = DirectPeer {
      id: view::id_from_raw(42),
      maybe_presence: Some(Presence::Away),
      maybe_profile: Some((true, 42)),
    };
    let item = ConversationItem::from_view(conversation.clone(), None, Some(peer), false);
    assert_eq!(item.maybe_peer_id.as_deref(), Some("42"));
    assert_eq!(item.maybe_peer_presence, Some(Presence::Away));
    assert_eq!(
      item.maybe_peer,
      Some(PeerInfo {
        user_id: "42".into(),
        is_bot: true,
        avatar_hue: 42
      })
    );
    let unknown = ConversationItem::from_view(conversation, None, None, false);
    assert_eq!((unknown.maybe_peer_id, unknown.maybe_peer_presence), (None, None));
    assert_eq!(unknown.maybe_peer, None);
  }

  /// Issue #212: the owners of a quiet channel get the notice with the item, nobody else.
  #[test]
  fn a_quiet_channel_item_carries_the_notice_for_its_managers() {
    let quiet = |permission: teamcraft_proto::Permission| {
      let mut conversation = view::Conversation {
        maybe_draft_preview: None,
        maybe_inactivity: Some(teamcraft_proto::ChannelInactivityStatus {
          maybe_notified_at: Some(teamcraft_proto::UnixMillis(10)),
          maybe_archive_at: Some(teamcraft_proto::UnixMillis(i64::MAX)),
          ..teamcraft_proto::ChannelInactivityStatus::default()
        }),
        id: view::id_from_raw(5),
        maybe_space: Some(view::id_from_raw(2)),
        kind: ConversationKindView::Public,
        category: view::SidebarCategory::Channels,
        name: "general".into(),
        topic: String::new(),
        member_ids: Vec::new(),
        unread_count: 0,
        mention_count: 0,
        is_favorite: false,
        is_muted: false,
        can_post: true,
        bookmarks: Vec::new(),
        is_catching_up: false,
        maybe_image_version: None,
        is_notes_to_self: false,
        is_archived: false,
        is_imported: false,
        maybe_permissions: None,
        has_only_deactivated_others: false,
      };
      conversation.maybe_permissions = Some(vec![permission]);
      ConversationItem::from_view(conversation, None, None, false)
    };
    assert_eq!(
      quiet(teamcraft_proto::Permission::ManageChannelProperties).maybe_inactivity_notice,
      Some(InactivityNoticeItem {
        kind: InactivityNoticeKindItem::Quiet,
        maybe_at_ms: Some(i64::MAX),
        offers_keep_open: true,
      })
    );
    assert_eq!(
      quiet(teamcraft_proto::Permission::CreatePost).maybe_inactivity_notice,
      None
    );
  }

  #[test]
  fn notification_content_maps_both_ways_and_unknown_modes_are_strictest() {
    for content in [
      NotificationContent::Content,
      NotificationContent::SenderOnly,
      NotificationContent::Nothing,
    ] {
      let mode: PushContentMode = content.into();
      assert_eq!(NotificationContent::from(&mode), content);
    }
    assert_eq!(
      NotificationContent::from(&PushContentMode::Unknown("later".into())),
      NotificationContent::Nothing
    );
  }

  /// Issue #829: the notes reach the apps marked as such (their name is empty).
  #[test]
  fn the_notes_item_is_marked() {
    let notes = ConversationItem::from_view(notes_view(), None, None, false);
    assert!(notes.is_notes_to_self);
    assert_eq!(notes.name, "");
    let dm = ConversationItem::from_view(conversation_view(6, "Alex Example"), None, None, false);
    assert!(!dm.is_notes_to_self);
  }

  mod share_targets {
    use super::*;

    #[test]
    fn notes_come_first_then_the_most_recent_then_by_name() {
      let item = |view, maybe_last_activity_ms| ConversationItem {
        maybe_last_activity_ms,
        ..ConversationItem::from_view(view, None, None, false)
      };
      let targets = share_targets(vec![
        item(conversation_view(1, "zeta"), None),
        item(conversation_view(2, "Alpha"), None),
        item(conversation_view(3, "old"), Some(100)),
        item(notes_view(), None),
        item(conversation_view(4, "new"), Some(200)),
      ]);
      let ids: Vec<&str> = targets.iter().map(|target| target.id.as_str()).collect();
      assert_eq!(ids, vec!["9", "4", "3", "2", "1"]);
    }

    #[test]
    fn conversations_the_user_may_not_post_in_are_left_out() {
      let read_only = view::Conversation {
        can_post: false,
        ..conversation_view(1, "announcements")
      };
      let targets = share_targets(vec![
        ConversationItem::from_view(read_only, None, None, false),
        ConversationItem::from_view(notes_view(), None, None, false),
      ]);
      assert_eq!(targets.len(), 1);
      assert!(targets[0].is_notes_to_self);
    }
  }

  fn notes_view() -> view::Conversation {
    view::Conversation {
      kind: ConversationKindView::Direct,
      category: view::SidebarCategory::DirectMessages,
      member_ids: vec![view::id_from_raw(1)],
      is_notes_to_self: true,
      ..conversation_view(9, "")
    }
  }

  fn conversation_view(id: u64, name: &str) -> view::Conversation {
    view::Conversation {
      maybe_draft_preview: None,
      maybe_inactivity: None,
      id: view::id_from_raw(id),
      maybe_space: None,
      kind: ConversationKindView::Public,
      category: view::SidebarCategory::Channels,
      name: name.into(),
      topic: String::new(),
      member_ids: Vec::new(),
      unread_count: 0,
      mention_count: 0,
      is_favorite: false,
      is_muted: false,
      can_post: true,
      bookmarks: Vec::new(),
      is_catching_up: false,
      maybe_image_version: None,
      is_notes_to_self: false,
      is_archived: false,
      is_imported: false,
      maybe_permissions: None,
      has_only_deactivated_others: false,
    }
  }
}
