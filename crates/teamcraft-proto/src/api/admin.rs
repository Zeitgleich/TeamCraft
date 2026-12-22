//! Administration (admin.md §3): metadata of all spaces, channels, users and devices, and the audit
//! log. Admins see no message content: DMs are never listed, and channel contents stay encrypted.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{
  AuditEntryId, ConversationId, ConversationVisibility, DeviceId, JoinPolicy, PushProvider, RetentionSetting,
  SpaceId, UnixMillis, UserId, UserKind,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AdminSpaceSummary {
  pub id: SpaceId,
  pub name: String,
  pub join_policy: JoinPolicy,
  pub is_archived: bool,
  pub member_count: u32,
  pub guest_count: u32,
  pub channel_count: u32,
  pub created_at: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListAdminSpacesResponse {
  pub spaces: Vec<AdminSpaceSummary>,
}

/// How many IDs the `ids` filter of the admin lists takes at once.
pub const MAX_ADMIN_IDS: usize = 100;

/// Query of `GET /api/v1/admin/conversations`. Only channels are listed, public and private.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListAdminConversationsQuery {
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space_id: Option<SpaceId>,
  #[serde(rename = "visibility", default, skip_serializing_if = "Option::is_none")]
  pub maybe_visibility: Option<ConversationVisibility>,
  /// `true`: only channels with guests; `false`: only channels without.
  #[serde(rename = "has_guests", default, skip_serializing_if = "Option::is_none")]
  pub maybe_has_guests: Option<bool>,
  /// Only channels without a message for this many days.
  #[serde(rename = "inactive_days", default, skip_serializing_if = "Option::is_none")]
  pub maybe_inactive_days: Option<u32>,
  #[serde(rename = "min_members", default, skip_serializing_if = "Option::is_none")]
  pub maybe_min_members: Option<u32>,
  #[serde(rename = "max_members", default, skip_serializing_if = "Option::is_none")]
  pub maybe_max_members: Option<u32>,
  /// `true`: only channels without an active channel admin (they need a new owner).
  #[serde(rename = "orphaned", default, skip_serializing_if = "Option::is_none")]
  pub maybe_is_orphaned: Option<bool>,
  /// Only channels this user is a member of; the admin client needs them to sign the removals when
  /// it deactivates the user (security-review A8).
  #[serde(rename = "user_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_user_id: Option<UserId>,
  /// Only channels whose name or space name contains this text (case-insensitive).
  #[serde(rename = "query", default, skip_serializing_if = "Option::is_none")]
  pub maybe_query: Option<String>,
  /// Only these channels: IDs separated by commas, at most [`MAX_ADMIN_IDS`]. The console names the
  /// channels its notices refer to without reading every page.
  #[serde(rename = "ids", default, skip_serializing_if = "Option::is_none")]
  pub maybe_ids: Option<String>,
  /// Continue after this channel (ascending IDs).
  #[serde(rename = "after", default, skip_serializing_if = "Option::is_none")]
  pub maybe_after: Option<ConversationId>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AdminConversationSummary {
  pub id: ConversationId,
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space_id: Option<SpaceId>,
  #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_name: Option<String>,
  pub visibility: ConversationVisibility,
  pub is_archived: bool,
  pub member_count: u32,
  pub guest_count: u32,
  pub message_count: u64,
  /// What the channel's attachments and search index take up in storage (ciphertext bytes).
  /// Absent (0) from older servers.
  #[serde(default)]
  pub storage_bytes: u64,
  pub created_at: UnixMillis,
  /// Time of the newest message, if there is one.
  #[serde(rename = "last_activity_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_activity_at: Option<UnixMillis>,
  /// The channel's owner: its first channel admin by display name. Absent when nobody is admin
  /// (an orphaned channel), and from servers older than the bulk read; there `retention` is
  /// absent too, which tells a client to read owner and retention per channel.
  #[serde(rename = "owner_user_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_owner_user_id: Option<UserId>,
  /// What retention applies to the channel (its own, its space's or the default, cut down to the
  /// workspace limit): the `effective` value of `GET /conversations/{id}/retention`. Absent from
  /// older servers.
  #[serde(rename = "retention", default, skip_serializing_if = "Option::is_none")]
  pub maybe_retention: Option<RetentionSetting>,
  /// The channel's own retention setting (unset fields follow its space and the workspace
  /// default): the `own` value of `GET /conversations/{id}/retention`. The console marks channels
  /// with their own setting and resets them. Absent (empty) from older servers.
  #[serde(default, skip_serializing_if = "is_unset")]
  pub own_retention: RetentionSetting,
  /// The retention setting of the channel's space (unset fields follow the workspace default).
  /// Absent (empty) from older servers.
  #[serde(default, skip_serializing_if = "is_unset")]
  pub space_retention: RetentionSetting,
  /// Where the channel stands in the inactivity policy (issue #212); absent while there is nothing
  /// to say, and from older servers.
  #[serde(rename = "inactivity", default, skip_serializing_if = "Option::is_none")]
  pub maybe_inactivity: Option<crate::ChannelInactivityStatus>,
}

fn is_unset(setting: &RetentionSetting) -> bool {
  *setting == RetentionSetting::default()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListAdminConversationsResponse {
  pub conversations: Vec<AdminConversationSummary>,
  pub has_more: bool,
}

/// `GET /api/v1/admin/users/{id}/last-admin-channels` (admin.md §3.2.1, issue #2784): the channels
/// where this user is the only channel admin while other people are in them. Their removal is
/// refused (`last_channel_admin`) until the admin deciding the deletion chose, for each, a member
/// who becomes channel admin or that the channel is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListLastAdminChannelsResponse {
  pub channels: Vec<LastAdminChannel>,
}

/// One channel of [`ListLastAdminChannelsResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LastAdminChannel {
  pub id: ConversationId,
  #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_name: Option<String>,
  pub is_archived: bool,
  /// How many other people are in it, guests and deactivated accounts included.
  pub other_member_count: u32,
  /// Who can become channel admin: the other active members who aren't guests (of the instance or
  /// of the channel's space), by name. Empty when only guests or deactivated accounts remain; then
  /// the channel can only be deleted.
  pub candidates: Vec<LastAdminCandidate>,
}

/// A member who can take over a channel of [`LastAdminChannel`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LastAdminCandidate {
  pub user_id: UserId,
  pub display_name: String,
}

/// What the admin who deletes an account chose for a channel where that account is the only
/// channel admin (issue #2784). Travels from the console to the admin's own client, never to the
/// server as such: the client turns it into the owner assignment it signs, or the channel deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastAdminDecision {
  pub conversation_id: ConversationId,
  /// The channel's name as the console listed it, to name it if the new admin can't be confirmed.
  /// Display only, from the server's list.
  #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_name: Option<String>,
  pub choice: LastAdminChoice,
}

/// See [`LastAdminDecision`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum LastAdminChoice {
  /// This member becomes channel admin before the account leaves the channel.
  PassTo { user_id: UserId },
  /// The channel is deleted for everybody in it.
  DeleteChannel,
}

wire_enum! {
  /// Which accounts a user search returns.
  pub enum AdminUserStatus {
    Active => "active",
    Deactivated => "deactivated",
    All => "all",
  }
}

wire_enum! {
  /// Why an account was deactivated.
  pub enum DeactivationReason {
    /// By a server admin.
    Admin => "admin",
    /// The identity provider disabled the user or removed their TeamCraft roles.
    Oidc => "oidc",
    /// A meeting guest left the meeting.
    Left => "left",
    /// A bot, paused because the person who created it was deactivated.
    CreatorDeactivated => "creator_deactivated",
  }
}

wire_enum! {
  /// Which kinds of account a user search returns.
  pub enum AdminUserKindFilter {
    /// People: members and guests with an account. Not the one-time guests who joined a meeting by
    /// link; a lookup by `ids` still returns them.
    People => "people",
    /// Automated accounts (integration bridge, notetaker).
    Bots => "bots",
    /// People and bots, still without meeting link guests: what the console's search looks through.
    Accounts => "accounts",
  }
}

/// Query of `GET /api/v1/admin/users`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListAdminUsersQuery {
  #[serde(default)]
  pub query: String,
  #[serde(rename = "status", default, skip_serializing_if = "Option::is_none")]
  pub maybe_status: Option<AdminUserStatus>,
  /// Only accounts with this role according to the last token the identity provider issued
  /// (`owner`, `admin`, ...): the roster proposals need the owners and admins without reading
  /// every account.
  #[serde(rename = "role", default, skip_serializing_if = "Option::is_none")]
  pub maybe_role: Option<String>,
  /// Only people or only bots; every kind when absent.
  #[serde(rename = "kind", default, skip_serializing_if = "Option::is_none")]
  pub maybe_kind: Option<AdminUserKindFilter>,
  /// Only these accounts: IDs separated by commas, at most [`MAX_ADMIN_IDS`].
  #[serde(rename = "ids", default, skip_serializing_if = "Option::is_none")]
  pub maybe_ids: Option<String>,
  #[serde(rename = "after", default, skip_serializing_if = "Option::is_none")]
  pub maybe_after: Option<UserId>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AdminUserSummary {
  pub id: UserId,
  #[serde(rename = "username", default, skip_serializing_if = "Option::is_none")]
  pub maybe_username: Option<String>,
  pub display_name: String,
  pub kind: UserKind,
  /// Role according to the last token the identity provider issued.
  #[serde(rename = "oidc_role", default, skip_serializing_if = "Option::is_none")]
  pub maybe_oidc_role: Option<String>,
  pub is_deactivated: bool,
  /// The account was deleted (`DELETE /admin/users/{id}`); only its tombstone is left.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_deleted: bool,
  #[serde(
    rename = "deactivation_reason",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_deactivation_reason: Option<DeactivationReason>,
  pub device_count: u32,
  pub space_count: u32,
  /// Conversations the user is a member of. A deactivated user who still has conversations,
  /// spaces or devices can be removed from all chats.
  #[serde(default)]
  pub conversation_count: u32,
  /// The person's backup key is wrapped to an org key the admins hold shares of (e2ee.md §6.3.1).
  #[serde(default)]
  pub has_org_recovery: bool,
  #[serde(rename = "last_seen_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_seen_at: Option<UnixMillis>,
  pub created_at: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListAdminUsersResponse {
  pub users: Vec<AdminUserSummary>,
  pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AdminDeviceResponse {
  pub id: DeviceId,
  pub name: String,
  pub is_revoked: bool,
  #[serde(rename = "push_provider", default, skip_serializing_if = "Option::is_none")]
  pub maybe_push_provider: Option<PushProvider>,
  #[serde(rename = "last_seen_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_seen_at: Option<UnixMillis>,
  pub created_at: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListAdminDevicesResponse {
  pub devices: Vec<AdminDeviceResponse>,
}

/// `POST /api/v1/admin/users/{id}/deactivate`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeactivateUserRequest {
  /// Free text for the audit log (no personal data please).
  #[serde(rename = "note", default, skip_serializing_if = "Option::is_none")]
  pub maybe_note: Option<String>,
}

/// Query of `GET /api/v1/admin/audit` and `GET /api/v1/me/security-log`; newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListAuditQuery {
  #[serde(rename = "actor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_actor: Option<UserId>,
  #[serde(rename = "action", default, skip_serializing_if = "Option::is_none")]
  pub maybe_action: Option<String>,
  #[serde(rename = "target_kind", default, skip_serializing_if = "Option::is_none")]
  pub maybe_target_kind: Option<String>,
  #[serde(rename = "target_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_target_id: Option<String>,
  #[serde(rename = "since", default, skip_serializing_if = "Option::is_none")]
  pub maybe_since: Option<UnixMillis>,
  #[serde(rename = "until", default, skip_serializing_if = "Option::is_none")]
  pub maybe_until: Option<UnixMillis>,
  /// Continue with entries older than this one.
  #[serde(rename = "before", default, skip_serializing_if = "Option::is_none")]
  pub maybe_before: Option<AuditEntryId>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AuditEntryResponse {
  pub id: AuditEntryId,
  #[serde(rename = "actor_user_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_actor_user_id: Option<UserId>,
  pub action: String,
  #[serde(rename = "target_kind", default, skip_serializing_if = "Option::is_none")]
  pub maybe_target_kind: Option<String>,
  #[serde(rename = "target_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_target_id: Option<String>,
  /// JSON object as text. Metadata only, never message content.
  pub detail: String,
  pub created_at: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListAuditResponse {
  pub entries: Vec<AuditEntryResponse>,
  pub has_more: bool,
}

/// Body of `POST /api/v1/admin/audit/export`: what an admin is about to export from the audit log.
/// The server writes it as an `audit_exported` entry; the rows themselves are read through
/// `GET /api/v1/admin/audit` in pages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AuditExportRequest {
  #[serde(rename = "actor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_actor: Option<UserId>,
  /// The console's action filter, as its stable name.
  #[serde(rename = "action", default, skip_serializing_if = "Option::is_none")]
  pub maybe_action: Option<String>,
  #[serde(rename = "since", default, skip_serializing_if = "Option::is_none")]
  pub maybe_since: Option<UnixMillis>,
  #[serde(rename = "until", default, skip_serializing_if = "Option::is_none")]
  pub maybe_until: Option<UnixMillis>,
  /// Whether a search text narrowed the export (the text itself is not recorded).
  #[serde(default)]
  pub has_search: bool,
}

wire_enum! {
  /// How far a push provider is usable.
  pub enum PushProviderState {
    /// The server sends pushes through it.
    Active => "active",
    /// The server has no credentials for it.
    NotConfigured => "not_configured",
    /// Configured, but the last attempt to reach the push service failed.
    Failing => "failing",
  }
}

/// One push provider and what the server can do with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PushProviderStatus {
  pub provider: PushProvider,
  pub state: PushProviderState,
  /// Live devices registered with this provider.
  pub device_count: u32,
  /// Pushes the push service accepted since the server started.
  #[serde(default)]
  pub success_count: u64,
  /// Pushes the push service refused or could not be reached for since the server started. Dead
  /// registrations (device gone) are not counted: the push service itself worked.
  #[serde(default)]
  pub failure_count: u64,
  /// Web Push and UnifiedPush: sends that failed at an endpoint a user registered. Counted apart
  /// from `failure_count`: users choose those endpoints, so they never make the provider failing.
  #[serde(default)]
  pub endpoint_failure_count: u64,
  #[serde(rename = "last_success_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_success_at: Option<UnixMillis>,
  #[serde(rename = "last_failure_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_failure_at: Option<UnixMillis>,
  /// Short description of the last failure (status code or transport error). No tokens, no content.
  #[serde(rename = "last_error", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_error: Option<String>,
}

/// The media server (SFU) as the server sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SfuStatus {
  /// `[calls]` is configured: clients can get join tokens.
  pub is_configured: bool,
  #[serde(rename = "url", default, skip_serializing_if = "Option::is_none")]
  pub maybe_url: Option<String>,
  /// A registration token is set, so the SFU can report participants.
  pub is_reporting_enabled: bool,
  /// The server can forward host controls (mute, remove, end) to the SFU.
  pub has_host_controls: bool,
  /// When the SFU last contacted the server.
  #[serde(rename = "last_contact_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_contact_at: Option<UnixMillis>,
  pub active_calls: u32,
}

/// Storage the server knows about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StorageStatus {
  /// `[storage]` is configured.
  pub is_configured: bool,
  pub attachment_count: u64,
  pub attachment_bytes: u64,
  pub index_segment_bytes: u64,
}

/// `GET /api/v1/admin/instance`: what the instance runs on. No secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AdminInstanceResponse {
  pub sfu: SfuStatus,
  pub push: Vec<PushProviderStatus>,
  pub storage: StorageStatus,
  /// Telephony (SIP, hotline) is not part of this server yet.
  pub is_telephony_available: bool,
}
