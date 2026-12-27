use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use figment::Figment;
use figment::providers::{Env, Format, Toml};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use teamcraft_crypto::dpop::PublicOrigin;
use teamcraft_proto::{
  BrandThemePolicy, ConversationId, GuestDmStart, NotificationLevel, SignInMethod, SpaceId,
};

/// Prefix of environment overrides. Nested keys are separated by a double underscore:
/// `TEAMCRAFT_OIDC__ISSUER`, `TEAMCRAFT_OIDC__ROLES__GUEST`, `TEAMCRAFT_DATABASE__URL`.
const ENV_PREFIX: &str = "TEAMCRAFT_";
const ENV_NESTING: &str = "__";
/// Environment variable naming the config file itself; not a config key.
pub const CONFIG_PATH_ENV: &str = "TEAMCRAFT_CONFIG";

/// Complete server configuration. `teamcraft.example.toml` documents every option.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
  #[serde(default)]
  pub server: ServerConfig,
  pub database: DatabaseConfig,
  pub oidc: OidcConfig,
  #[serde(default)]
  pub logging: LoggingConfig,
  #[serde(default)]
  pub policy: PolicyConfig,
  #[serde(default)]
  pub limits: LimitsConfig,
  #[serde(default)]
  pub gateway: GatewayConfig,
  #[serde(default)]
  pub rendezvous: RendezvousConfig,
  #[serde(default)]
  pub retention: RetentionJobConfig,
  #[serde(default)]
  pub push: PushConfig,
  #[serde(default)]
  pub notifications: NotificationsConfig,
  #[serde(default)]
  pub presence: PresenceConfig,
  #[serde(default)]
  pub shares: SharesConfig,
  #[serde(default)]
  pub integration: IntegrationConfig,
  #[serde(default)]
  pub webhooks: WebhooksConfig,
  #[serde(default)]
  pub scim: ScimConfig,
  #[serde(default)]
  pub web: WebConfig,
  #[serde(default)]
  pub security: SecurityConfig,
  #[serde(default)]
  pub guests: GuestsConfig,
  /// Mails of the inactive-channel policy; the policy itself is signed and off by default.
  #[serde(default)]
  pub inactivity: InactivityConfig,
  #[serde(default)]
  pub mail: MailConfig,
  #[serde(default)]
  pub local_accounts: LocalAccountsConfig,
  /// What the sign-in page offers; the admin console changes it at runtime.
  #[serde(default)]
  pub sign_in_page: SignInPageConfig,
  /// How the server picks a brand for a request (docs/branding.md).
  #[serde(default)]
  pub branding: BrandingConfig,
  /// The brands: presentation per host name. Empty means one built-in default brand.
  #[serde(default)]
  pub brands: Vec<BrandConfig>,
  /// Blob storage for attachments; without it the attachment endpoints answer 503.
  #[serde(default)]
  pub storage: Option<StorageConfig>,
  /// Calls through the SFU; without it the join-token endpoint answers 503.
  #[serde(default)]
  pub calls: Option<CallsConfig>,
  /// Meetings (PLAN.md §9); without it the meeting endpoints answer 503.
  #[serde(default)]
  pub meetings: Option<MeetingsConfig>,
  /// The key that encrypts passwords entered in the admin console (admin.md §6.2).
  #[serde(default)]
  pub secrets: SecretsConfig,
  /// Circuit breakers and retries of the backends (issue #743).
  #[serde(default)]
  pub dependencies: crate::dependencies::DependenciesConfig,
  /// The optional `GET /metrics` listener (issue #213).
  #[serde(default)]
  pub metrics: crate::metrics::MetricsConfig,
  /// Where the deployment's reports are and how often the health checks run (issue #213).
  #[serde(default)]
  pub health: crate::health::HealthConfig,
}

/// Where the settings key comes from: inline (base64, 32 bytes) or a file the server creates on
/// first start. Without either, passwords can only be given in this file, not in the console.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SecretsConfig {
  /// Prefer `TEAMCRAFT_SECRETS__KEY`.
  #[serde(rename = "key")]
  pub maybe_key: Option<SecretString>,
  #[serde(rename = "key_path")]
  pub maybe_key_path: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
  /// Address of the HTTP listener. TLS is terminated by the reverse proxy. The default `[::]` is a
  /// dual-stack socket (IPv4 and IPv6); set e.g. `127.0.0.1:8080` to bind a single address.
  pub listen_addr: SocketAddr,
  /// Unique number (0-1022) of this server instance in generated Snowflake IDs; 1023 is reserved for
  /// imported messages.
  pub worker_id: u16,
  /// How many months of message partitions are created ahead of time.
  pub partitions_ahead_months: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
  /// `postgres://user:password@host:5432/database`
  pub url: SecretString,
  #[serde(default = "default_max_connections")]
  pub max_connections: u32,
  #[serde(default = "default_acquire_timeout_secs")]
  pub acquire_timeout_secs: u64,
  /// How long the server waits at startup for an unreachable database before it gives up.
  #[serde(default = "default_startup_wait_secs")]
  pub startup_wait_secs: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcConfig {
  /// Issuer URL; must equal the `iss` claim of the tokens and the issuer in the discovery document.
  pub issuer: String,
  /// Public client the apps log in with. Tokens must be issued to it (`azp` or `aud`), and its
  /// client roles are read from `resource_access.<client_id>.roles`.
  #[serde(default = "default_client_id")]
  pub client_id: String,
  /// Scopes the apps ask for at sign-in, announced in `GET /api/v1/server-info`; `openid` is always
  /// added.
  #[serde(default = "default_app_scopes")]
  pub app_scopes: Vec<String>,
  /// Redirect URIs the provider allows for `client_id`, announced so an app whose redirect URI is
  /// missing says so instead of failing at the provider. Unset: the apps do not check.
  #[serde(rename = "app_redirect_uris", default)]
  pub maybe_app_redirect_uris: Option<Vec<String>>,
  /// Confidential client with a service account, reserved for the admin API and back-channel logout.
  #[serde(default = "default_server_client")]
  pub server_client: String,
  /// Overrides the `jwks_uri` of the discovery document (e.g. an internal URL, or no discovery).
  #[serde(rename = "jwks_uri", default)]
  pub maybe_jwks_uri: Option<String>,
  /// Accepted JWS algorithms, e.g. `RS256`, `ES256`, `EdDSA`.
  #[serde(default = "default_algorithms")]
  pub algorithms: Vec<String>,
  /// Tolerated clock difference when checking `exp` and `nbf`.
  #[serde(default = "default_leeway_secs")]
  pub leeway_secs: u64,
  /// How long fetched signing keys are used before they are refreshed.
  #[serde(default = "default_jwks_cache_ttl_secs")]
  pub jwks_cache_ttl_secs: u64,
  /// Minimum time between two key fetches, also when a token names an unknown key ID.
  #[serde(default = "default_jwks_min_refresh_interval_secs")]
  pub jwks_min_refresh_interval_secs: u64,
  /// Timeout of requests to the identity provider.
  #[serde(default = "default_http_timeout_secs")]
  pub http_timeout_secs: u64,
  #[serde(default)]
  pub roles: RoleNames,
  /// Name of a top-level access-token claim with role names (a list, or one string), read besides
  /// `resource_access.<client_id>.roles`: for providers without client roles, e.g. Dex's `groups`.
  /// Every name in it that equals an `[oidc.roles]` name grants that role, so the claim must be
  /// fully controlled by the provider, and the role names should be distinctive
  /// (`teamcraft-owner`): an upstream group called `admin` would otherwise make admins. Unset:
  /// client roles only.
  #[serde(rename = "roles_claim", default)]
  pub maybe_roles_claim: Option<String>,
  /// Name of the access-token claim that holds the user's organization (a string, or a list whose
  /// first entry counts), shown as a badge next to their name. Without it users have no
  /// organization. In Keycloak add a token mapper (user attribute or group name) to the client.
  #[serde(rename = "organization_claim", default)]
  pub maybe_organization_claim: Option<String>,
  /// Periodic comparison with the provider's admin API (disabled users, role changes).
  #[serde(default)]
  pub sync: OidcSyncConfig,
}

/// Deprovisioning by polling the identity provider's admin API with the service account of
/// `server_client` (ARCHITECTURE.md §5.1.1). Back-channel logout covers sessions; this covers
/// disabled users and role changes.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct OidcSyncConfig {
  /// Unset (the default): on once `client_secret` is set. `false` switches it off, which is not
  /// meant for production (admin.md §3.2.3): leavers would only lose access when their tokens end.
  #[serde(rename = "is_enabled")]
  pub maybe_is_enabled: Option<bool>,
  pub interval_secs: u64,
  pub initial_delay_secs: u64,
  /// Secret of `server_client`.
  #[serde(rename = "client_secret")]
  pub maybe_client_secret: Option<SecretString>,
  /// Keycloak admin API of the realm, e.g. `https://auth.example.com/admin/realms/company`.
  /// Derived from the issuer if the issuer looks like `<base>/realms/<realm>`.
  #[serde(rename = "admin_url")]
  pub maybe_admin_url: Option<String>,
  /// Users fetched per request.
  pub page_size: u32,
  /// Mirror the provider's top-level groups as user groups (`@handle`), members included. The
  /// handle is made from the group name; groups whose name cannot become a handle are skipped.
  pub sync_groups: bool,
  /// `apply`, or `dry_run` to only report what it would change.
  pub mode: OidcSyncRunMode,
  /// The safety brake: a run may deactivate at most this share of the active users.
  pub brake_max_percent: u32,
  /// A run may always deactivate this many users, whatever the share (at least 1).
  pub brake_min_allowed: u32,
  /// Overdue (a warning in the console, then an alert) after this many intervals without a run.
  pub stale_after_intervals: u32,
  /// Runs that identity provider events start are at least this far apart (docs/provisioning.md §4).
  pub event_min_gap_secs: u64,
  /// Make the accounts of the provider's members before their first sign-in, so they are listed
  /// and can be added to channels (docs/provisioning.md §6). Guests are not made in advance.
  pub precreate_accounts: bool,
  /// One run looks up the roles of at most this many people without an account, and so makes at
  /// most this many accounts; the others follow in the next runs (at least 1).
  pub max_created_per_run: u32,
}

/// `[oidc.sync] mode`.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OidcSyncRunMode {
  #[default]
  Apply,
  DryRun,
}

/// Claims that name the person, never a role: taking one as `roles_claim` would let a user name
/// themselves `owner`.
const IDENTITY_CLAIMS: [&str; 5] = ["sub", "name", "preferred_username", "email", "nickname"];

impl OidcConfig {
  /// Rejects a `roles_claim` that people choose themselves.
  pub fn validate(&self) -> Result<(), String> {
    if let Some(claim) = &self.maybe_roles_claim
      && (claim.trim().is_empty() || IDENTITY_CLAIMS.contains(&claim.trim()))
    {
      return Err(format!(
        "oidc.roles_claim must name a claim only the provider controls, not {claim:?}"
      ));
    }
    Ok(())
  }
}

impl OidcSyncConfig {
  /// Whether the sync should run: as `is_enabled` says, else once the service account is configured.
  pub fn is_requested(&self) -> bool {
    self
      .maybe_is_enabled
      .unwrap_or(self.maybe_client_secret.is_some())
  }
}

/// Names of the identity provider's client roles per TeamCraft role (ARCHITECTURE.md §5.1.1).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RoleNames {
  pub owner: String,
  pub admin: String,
  pub member: String,
  pub guest: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LoggingConfig {
  /// `tracing` filter directive, e.g. `info` or `teamcraft_server=debug,info`. `RUST_LOG` wins.
  pub filter: String,
  pub format: LogFormat,
}

/// Instance policies with defaults (PLAN.md §12, §13). Later they move into signed, runtime-editable policy.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PolicyConfig {
  /// Whom a guest may start a direct message with when the signed policy doesn't say:
  /// `nobody` (default), `shared` (people they share a conversation with) or `anyone`. Members,
  /// admins and owners can always message guests.
  pub guests_dm_start: GuestDmStart,
  /// Deprecated, the 1.0.9 form of `guests_dm_start`: `true` is `shared`, `false` is `anyone`. Wins
  /// over `guests_dm_start` where set, so a file that still has it keeps its meaning.
  #[serde(rename = "guests_dm_only_with_shared_conversations")]
  pub maybe_guests_dm_only_with_shared_conversations: Option<bool>,
  /// Pending invites only apply to accounts whose identity provider verified the email address.
  pub invites_require_verified_email: bool,
  /// Spaces (by ID) every new member joins on their first sign-in. Missing or archived ones are skipped.
  pub default_spaces: Vec<SpaceId>,
  /// Public channels (by ID) of the default spaces that new members join as well.
  pub default_channels: Vec<ConversationId>,
  /// Deactivated users are removed from all chats (devices removed, keys rotated) this many days
  /// after the deactivation. None (the default): only when an admin removes them (admin.md §3.4).
  #[serde(rename = "remove_deactivated_after_days", default)]
  pub maybe_remove_deactivated_after_days: Option<u32>,
  /// Days an admin's request to join a private channel waits for the channel's owners before it
  /// expires (admin.md §2.4, `admin_self_join = owner_approval`).
  pub admin_join_request_days: u32,
  /// A 1:1 direct message call ends for both as soon as one side leaves: hangs up, closes the app,
  /// or is dropped after the reconnect grace period (issue #997). Off, it keeps running until the
  /// last person leaves.
  pub one_to_one_call_ends_for_both: bool,
  /// A meeting guest who is neither in the meeting's call nor connected for this long is treated
  /// as having left: their session ends like after "Leave" (docs/meetings.md, "Guests in the
  /// browser").
  pub guest_reconnect_secs: u32,
  /// Days a direct message deleted with a deleted account is remembered for the remaining
  /// participants, so their devices that were offline that long still drop it with its local
  /// history on the next sync (admin.md §3.2.1). After that it only leaves the list.
  pub deleted_conversations_kept_days: u32,
  /// Strict channels' server part (e2ee.md §4.6.2): the rewind of a group to an earlier epoch
  /// (`POST /conversations/{id}/mls/rewind`). The server can't tell a strict group from another,
  /// so it stays off until the apps turn strict channels on; off, the rewind is refused before
  /// anything is read.
  pub strict_channels: bool,
}

/// Size limits of requests and results.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LimitsConfig {
  pub max_ciphertext_bytes: usize,
  pub max_mentions_per_message: usize,
  /// IDs a message may name for a sender without `use_group_mentions` in the conversation: all the
  /// server can enforce of that permission without reading the message (docs/e2ee.md §4.4).
  pub max_mentions_without_group_mentions: usize,
  pub max_group_dm_participants: usize,
  pub max_name_length: usize,
  pub max_text_length: usize,
  pub default_page_size: u32,
  pub max_page_size: u32,
  pub max_directory_results: u32,
  /// Values each directory filter (organization, department, title) offers at most; the most common
  /// ones when there are more.
  pub max_directory_filter_values: u32,
  /// How long after an invitation mail the same invitation can be sent again.
  pub invite_resend_interval_secs: u64,
  /// How long the values of the directory filters are reused; computing them reads all users. 0
  /// reads them every time.
  pub directory_filters_cache_secs: u64,
  /// Largest avatar image, as uploaded or as the identity provider serves it.
  pub max_avatar_bytes: u64,
  /// Longest side of a stored avatar: every picture is re-encoded as a PNG of at most this many
  /// pixels per side (issue #2071).
  pub avatar_side_px: u32,
  /// Largest space or channel picture (the one limit for both), after the server re-encoded the
  /// upload as PNG.
  pub max_space_image_bytes: u64,
  /// Space pictures decoded at the same time; more uploads are answered 503 with `Retry-After`.
  /// Read at start.
  pub max_concurrent_image_decodes: usize,
  /// How long decoding and re-encoding one picture may take before the upload is answered 503.
  pub image_decode_timeout_secs: u64,
  /// Profile pictures imported from the identity provider at the same time (issue #2125): each holds
  /// up to `max_avatar_bytes` while it is fetched and decoded; more imports wait. Read at start.
  pub max_concurrent_avatar_imports: usize,
  /// Largest call background picture a user uploads (encrypted; apps send Full HD JPEGs).
  pub max_background_bytes: u64,
  /// How many call background pictures one user may keep.
  pub max_backgrounds_per_user: u32,
  /// Custom emoji the workspace may have (issue #207).
  pub max_custom_emoji: u32,
  /// Largest custom emoji picture (a still PNG or WebP, stored as uploaded).
  pub max_custom_emoji_bytes: u64,
  /// Longest side of a custom emoji picture, in pixels.
  pub max_custom_emoji_side_px: u32,
  /// Sticker packs the workspace may have (issue #2132).
  pub max_sticker_packs: u32,
  /// Stickers one pack may have.
  pub max_stickers_per_pack: u32,
  /// Largest sticker picture (a still PNG or WebP, stored as uploaded).
  pub max_sticker_bytes: u64,
  /// Longest side of a sticker picture, in pixels.
  pub max_sticker_side_px: u32,
  /// Most options of a poll (issue #2120); the apps hold senders to it.
  pub max_poll_options: u32,
  /// Longest poll question, in characters.
  pub max_poll_question_chars: u32,
  /// Longest poll option, in characters.
  pub max_poll_option_chars: u32,
  /// How many days ahead a poll's closing time may be.
  pub max_poll_open_days: u32,
  /// Whether Live Photos and Motion Photos go out with their motion (issue #2181); the apps hold
  /// senders to it, the server can't see a motion part.
  pub allows_motion_parts: bool,
  /// Largest motion part of a Live Photo or Motion Photo (plain size).
  pub max_motion_part_bytes: u64,
  /// Personal calendars one user may have, the default one included (docs/calendar.md §4.1).
  pub max_personal_calendars: u32,
  /// Team calendars one space may have (docs/calendar.md §4.2).
  pub max_team_calendars_per_space: u32,
  /// Whole-team calendars of the workspace (docs/calendar.md §4.2a).
  pub max_workspace_calendars: u32,
  /// Live objects (events, tasks, overrides) one calendar may hold.
  pub max_events_per_calendar: u32,
  /// Largest calendar object: its ciphertext or iCalendar text.
  pub max_calendar_payload_bytes: u64,
  /// Days deleted calendar objects are still reported to syncing devices.
  pub calendar_tombstone_retention_days: u32,
  /// Free/busy sources (calendars) one user publishes (docs/calendar.md §6.3).
  pub max_busy_sources_per_user: u32,
  /// Busy records one user holds over all sources.
  pub max_busy_records_per_user: u32,
  /// Left-out plus extra occurrences of one busy record.
  pub max_busy_record_dates: u32,
  /// People one `GET /free-busy` asks about.
  pub max_free_busy_users: u32,
  /// Days one `GET /free-busy` covers at most.
  pub max_free_busy_range_days: u32,
  /// People one personal calendar is shared with (docs/calendar.md §5.4).
  pub max_calendar_shares: u32,
  /// CalDAV app passwords and subscribe links one user may hold together (docs/calendar.md §7.2).
  pub max_calendar_access_per_user: u32,
  /// Calendars one CalDAV app password reaches.
  pub max_calendars_per_access: u32,
  /// E-mail reminders one user may wait for over all calendar entries (docs/calendar.md §8.2).
  pub max_email_reminders_per_user: u32,
  /// How long a request for organization recovery waits for approvals.
  pub org_recovery_request_ttl_secs: u64,
  /// Largest sealed share or sealed backup key.
  pub max_recovery_blob_bytes: usize,
  /// Longest title, department and similar profile text, in characters.
  pub max_profile_text_chars: usize,
  /// Longest display name a member may set instead of the one from the identity provider, in
  /// characters (issue #408).
  pub max_display_name_chars: usize,
  /// Members of a user group.
  pub max_user_group_members: usize,
  /// Unread counts look at this many of the newest unread messages per conversation; a count equal
  /// to it means "that many or more" (clients show "1000+").
  pub max_unread_counted: u32,
  /// Reactions to a member's own messages remembered one by one as seen, per conversation; beyond
  /// it the oldest count as seen together with everything before them (notifications.md,
  /// "Reactions to my messages").
  pub max_seen_reactions: usize,
  /// Unused key packages a device may have on the server.
  pub max_key_packages_per_device: usize,
  pub max_key_package_bytes: usize,
  /// Key packages in one upload.
  pub max_key_packages_per_upload: usize,
  /// A key package is handed out only while it stays valid at least this long, so members who
  /// process the commit that adds it later (a device offline for weeks) still accept it. Packages
  /// below it are deleted (e2ee.md §4.3).
  pub key_package_min_validity_secs: u64,
  /// Key packages expiring within this window count as "expiring soon", not as available, so
  /// devices upload replacements (and a new last-resort package) well before.
  pub key_package_renewal_window_secs: u64,
  /// Size of one MLS commit, welcome, proposal or application message.
  pub max_mls_payload_bytes: usize,
  pub max_welcomes_per_commit: usize,
  /// Encrypted key bag plus wrapped backup keys of one user.
  pub max_key_bag_bytes: usize,
  /// How often held messages are checked: a scheduled message goes out at most this late.
  pub scheduled_release_interval_secs: u64,
  /// The largest held message. Every list of the sender carries it, so far less than a message's
  /// limit: with `max_per_user` this bounds one list (docs/scheduled-messages.md).
  pub max_scheduled_ciphertext_bytes: usize,
  /// How long a held message nothing can solve stays (its sender left, or their account is off).
  pub scheduled_hold_retention_days: u32,
  /// One signed device list.
  pub max_device_list_bytes: usize,
  /// Active devices one user may have; registering more fails until one is revoked.
  pub max_devices_per_user: usize,
  /// Attachments one user may have announced but not finished uploading.
  pub max_pending_attachments_per_user: usize,
  /// Bytes of attachments one user may have stored or announced in total.
  pub max_attachment_bytes_per_user: u64,
  /// How long files of an unsent draft are held (#1220): a draft's file the user hasn't sent by
  /// then is removed. Published to clients in `GET /me`.
  pub draft_file_retention_days: u32,
  /// Files of unsent drafts one user may hold at a time.
  pub max_draft_files_per_user: usize,
  /// E-mails one person's meetings (invitations, updates, cancellations; the rest of the invitees
  /// are told in the app only) and space invitations may send per hour. At 0, invitations go without
  /// mail and can't be resent.
  pub max_meeting_mails_per_user_per_hour: u32,
  /// Messages per hour one sender may send that name more people than
  /// `max_mentions_without_group_mentions` (large group mentions); 0 = no limit. Over it a send is
  /// refused with `429` and the device's outbox tries again later (notifications.md, "Group mentions").
  pub max_large_mentions_per_user_per_hour: u32,
}

/// WebSocket gateway behaviour.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GatewayConfig {
  /// Interval the client must heartbeat at.
  pub heartbeat_interval_secs: u64,
  /// A connection without any frame for this long is closed.
  pub heartbeat_timeout_secs: u64,
  /// How long a disconnected session can be resumed.
  pub resume_window_secs: u64,
  /// Events kept per session for resuming.
  pub resume_buffer_events: usize,
  /// Bytes of events one session keeps for resuming. Events are serialized once and shared by
  /// every session, so this bounds what one stalled or disconnected session keeps alive; a
  /// connection that falls further behind is dropped (it syncs afresh).
  pub resume_buffer_bytes: usize,
  /// Bytes all sessions' resume buffers may hold together (counted per session). Beyond it the
  /// slowest sessions are dropped first: those waiting to resume, then those furthest behind.
  pub max_buffered_bytes: usize,
  /// Time a new connection has to identify.
  pub identify_timeout_secs: u64,
  /// Connections are closed after this long so that a fresh token is checked; clients resume.
  pub connection_max_age_secs: u64,
  /// A device that disconnected only counts as offline after this grace period (reconnects are common).
  pub presence_offline_grace_secs: u64,
  /// Largest accepted client frame.
  pub max_frame_bytes: usize,
  /// Frames one connection may send per minute on average (heartbeats and typing included);
  /// a connection above it is closed.
  pub max_client_frames_per_minute: u32,
  /// Frames a connection may send in a burst before the average applies.
  pub client_frame_burst: u32,
  /// Sessions (live or waiting to be resumed) one device may have; the oldest are dropped.
  pub max_sessions_per_device: usize,
  /// Sessions one user may have in total.
  pub max_sessions_per_user: usize,
  /// On SIGTERM, how long the server waits for its WebSockets to take their close frame (1012)
  /// before it exits.
  pub drain_timeout_secs: u64,
}

/// S3-compatible blob storage (Garage in development). Everything stored there is encrypted by the
/// clients; the provider is untrusted.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageConfig {
  /// Endpoint URL clients can reach (they upload and download through presigned URLs).
  pub endpoint: String,
  #[serde(default = "default_region")]
  pub region: String,
  pub bucket: String,
  pub access_key: String,
  pub secret_key: SecretString,
  /// Path-style addressing (`endpoint/bucket/key`), needed by Garage and MinIO.
  #[serde(default = "default_true")]
  pub path_style: bool,
  /// Validity of presigned URLs.
  #[serde(default = "default_presign_expiry_secs")]
  pub presign_expiry_secs: u64,
  /// Largest attachment (ciphertext) a client may announce.
  #[serde(default = "default_max_attachment_bytes")]
  pub max_attachment_bytes: u64,
  /// How long an unfinished upload in parts waits for its next part before the server aborts it
  /// (a device that went offline continues within this time).
  #[serde(default = "default_multipart_expiry_secs")]
  pub multipart_expiry_secs: u64,
}

/// Push sending (e2ee.md §7). Each provider is on when its credentials are set: a VAPID key pair for
/// Web Push, a `.p8` key for APNs, a service account for FCM. UnifiedPush needs none.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PushConfig {
  /// The VAPID private key: 32 bytes, base64url. Without it Web Push devices get nothing.
  #[serde(rename = "vapid_private_key")]
  pub maybe_vapid_private_key: Option<SecretString>,
  /// Contact for push services, `mailto:` or `https:` (RFC 8292).
  pub vapid_subject: String,
  /// How long push services may hold a message or mention wake-up for an offline device.
  pub ttl_secs: u64,
  /// How long a ring may wait at the push service; `0` uses the ring timeout of `[calls]`.
  pub call_ttl_secs: u64,
  /// How long a withdrawal ("read elsewhere") may wait at the push service.
  pub dismiss_ttl_secs: u64,
  /// How long a test push from the notification diagnostics may wait at the push service.
  pub test_ttl_secs: u64,
  /// How long a meeting's reminder or start notice may wait at the push service.
  pub meeting_ttl_secs: u64,
  /// How often a push that failed for a temporary reason (5xx, 429, timeout) is tried again, at most;
  /// the wake-up's TTL usually ends the retries first. `0`: never. Retries wait in the database, so
  /// they survive a restart.
  pub max_retries: u32,
  /// Wait before the first retry; it doubles for each further one (with jitter).
  pub retry_initial_delay_ms: u64,
  /// The longest wait between two retries, unless the push service asks for longer (`Retry-After`).
  pub retry_max_delay_secs: u64,
  /// Retry workers per pool (APNs/FCM, and Web Push/UnifiedPush); each holds a database connection
  /// while it sends.
  pub retry_workers: usize,
  /// Wake-ups one device may have waiting for a retry; further ones are dropped.
  pub retry_max_queued_per_device: u32,
  /// How often idle retry workers look for due wake-ups.
  pub retry_poll_interval_ms: u64,
  /// The shortest time between two test pushes to one device.
  pub test_interval_secs: u64,
  /// Calls one user may ring other people's phones with per minute; further rings reach only
  /// devices with a live connection.
  pub max_rings_per_minute: u32,
  /// Withdrawals for one conversation that come within this time go out as one (reading in bursts).
  pub dismiss_coalesce_ms: u64,
  /// A burst of commits within this time makes one wake to seal scheduled messages.
  pub scheduled_wake_coalesce_ms: u64,
  /// At most one such wake per user and conversation within this time.
  pub scheduled_wake_min_interval_secs: u64,
  /// New messages within this time make one silent wake-up for the phones to catch up in the
  /// background (notifications.md, "Sync wake-ups").
  pub sync_wake_coalesce_ms: u64,
  /// At most one sync wake-up per user within this time; `0` sends none.
  pub sync_wake_min_interval_secs: u64,
  /// A push skipped because a phone had the app open goes out after all when that phone reports going
  /// to the background within this time (notifications.md, "Hand-off to push"); `0` turns it off.
  pub background_hand_off_ms: u64,
  pub request_timeout_secs: u64,
  /// Pushes sent in parallel, per pool: APNs and FCM share one, Web Push and UnifiedPush (endpoints
  /// users chose) another.
  pub max_concurrent_sends: usize,
  /// Pushes one user may have in flight to Web Push and UnifiedPush endpoints, so endpoints that
  /// never answer only hold up their owner.
  pub max_concurrent_sends_per_user: usize,
  /// Accept Web Push and UnifiedPush endpoints on private addresses and plain http, and plain http
  /// APNs/FCM URLs (local fakes). For development only.
  pub allow_private_endpoints: bool,
  pub apns: ApnsConfig,
  pub fcm: FcmConfig,
  pub gateway: PushGatewayConfig,
  pub unified_push: UnifiedPushConfig,
}

/// A push gateway that sends the wake-ups for the store apps' APNs and FCM registrations
/// (docs/push-gateway.md). On when `url` is set; a provider with credentials of its own under
/// `[push.apns]` / `[push.fcm]` is sent to directly instead. Web Push and UnifiedPush never use it.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PushGatewayConfig {
  /// Base URL of the gateway, `https://...`.
  #[serde(rename = "url")]
  pub maybe_url: Option<String>,
  /// The server's Ed25519 key for the gateway: 32 bytes, base64url.
  #[serde(rename = "key")]
  pub maybe_key: Option<SecretString>,
  /// File with that key; created with a fresh key (mode 0600) when it does not exist. Used when
  /// `key` is not set.
  #[serde(rename = "key_path")]
  pub maybe_key_path: Option<PathBuf>,
  /// Also accept device tokens that the apps did not seal for the gateway (old apps), and send them
  /// raw. A transition setting, off by default: a raw token can be used by any server that knows it
  /// (docs/push-gateway.md). The gateway has to accept them as well.
  pub accept_unbound_tokens: bool,
}

/// APNs with token authentication. On when the key, key ID, team ID and bundle ID are all set.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ApnsConfig {
  /// Contents of the `.p8` key file.
  #[serde(rename = "key")]
  pub maybe_key: Option<SecretString>,
  /// Path of the `.p8` key file; used when `key` is not set.
  #[serde(rename = "key_path")]
  pub maybe_key_path: Option<PathBuf>,
  #[serde(rename = "key_id")]
  pub maybe_key_id: Option<String>,
  #[serde(rename = "team_id")]
  pub maybe_team_id: Option<String>,
  /// The iOS app's bundle ID, used as the APNs topic (`<bundle_id>.voip` for calls).
  #[serde(rename = "bundle_id")]
  pub maybe_bundle_id: Option<String>,
  /// Use Apple's sandbox for development builds of the app instead of production.
  pub use_sandbox: bool,
  /// Visible text of the generic alert; the app's notification extension replaces it.
  pub alert_text: String,
  /// Overrides the APNs endpoint (tests, proxies).
  #[serde(rename = "base_url")]
  pub maybe_base_url: Option<String>,
}

/// FCM HTTP v1 with a Google service account. On when the key file or its contents are set.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FcmConfig {
  /// Contents of the service account JSON key.
  #[serde(rename = "service_account")]
  pub maybe_service_account: Option<SecretString>,
  /// Path of the service account JSON key; used when `service_account` is not set.
  #[serde(rename = "service_account_path")]
  pub maybe_service_account_path: Option<PathBuf>,
  /// Overrides the FCM endpoint (tests, proxies).
  #[serde(rename = "base_url")]
  pub maybe_base_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UnifiedPushConfig {
  /// Send to the endpoints of UnifiedPush distributors.
  pub is_enabled: bool,
}

/// The background job that enforces retention (deletes old ciphertext, attachments and index segments).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RetentionJobConfig {
  pub is_enabled: bool,
  /// Time between runs.
  pub interval_secs: u64,
  /// Delay before the first run after startup.
  pub initial_delay_secs: u64,
  /// Months of message partitions kept ready ahead of time (the job tops them up).
  pub partitions_ahead_months: u32,
}

/// Guests: external people with a sponsor and an expiry (PLAN.md §12).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GuestsConfig {
  /// Guests added or invited without an explicit expiry expire this many days later; `0` means
  /// they never do.
  pub default_expiry_days: u32,
  /// If not empty, guests can only be invited with e-mail addresses of these domains (and their
  /// subdomains); lower case, without `@`.
  pub allowed_email_domains: Vec<String>,
  /// How often expired guests are removed and notices before the expiry go out.
  pub expiry_check_interval_secs: u64,
  /// Mail to a guest whose membership ends soon; `{days}` and `{url}` are filled in.
  pub notice_subject_guest: String,
  /// With one day left.
  pub notice_body_guest_one: String,
  pub notice_body_guest: String,
  /// Mail to a sponsor whose guests end soon; `{count}` and `{url}` are filled in.
  pub notice_subject_sponsor: String,
  /// About one guest.
  pub notice_body_sponsor_one: String,
  pub notice_body_sponsor: String,
  /// Mail to somebody who became the sponsor of guests; `{url}` is filled in. It names no guest and
  /// no space.
  pub handover_subject: String,
  pub handover_body: String,
  /// Most idle local guest accounts one run deactivates, when the signed policy has a period for it.
  pub max_deactivations_per_run: u32,
}

impl Default for GuestsConfig {
  fn default() -> Self {
    Self {
      default_expiry_days: 90,
      allowed_email_domains: Vec::new(),
      expiry_check_interval_secs: 3600,
      notice_subject_guest: "Your guest access ends soon".to_owned(),
      notice_body_guest_one: "Your guest access ends within a day. Ask the person who invited you to extend it.\n\n{url}\n"
        .to_owned(),
      notice_body_sponsor_one: "The access of a guest you are responsible for ends soon. Open the app to extend it or let it end.\n\n{url}\n"
        .to_owned(),
      notice_body_guest: "Your guest access ends in {days} days. Ask the person who invited you to extend it.\n\n{url}\n"
        .to_owned(),
      notice_subject_sponsor: "Guest access you are responsible for ends soon".to_owned(),
      notice_body_sponsor: "The access of {count} guests you are responsible for ends soon. Open the app to extend it or let it end.\n\n{url}\n"
        .to_owned(),
      handover_subject: "You are now responsible for guests".to_owned(),
      handover_body: "An admin made you responsible for guests of a space. Open the app to see where.\n\n{url}\n"
        .to_owned(),
      max_deactivations_per_run: 50,
    }
  }
}

/// Inactive channels (PLAN.md §12, issue #212). What is noticed, archived and deleted, and when, is
/// the signed workspace policy (`inactivity`), off by default; this holds how often the job runs and
/// what the mails to the channels' owners say.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InactivityConfig {
  /// How often the job looks for quiet channels. Nothing happens while the policy is off.
  pub check_interval_secs: u64,
  /// Mail to the owners of a channel that has been quiet; `{days}` (until it is archived) and `{url}`
  /// are filled in. It names no channel.
  pub notice_subject: String,
  pub notice_body: String,
  /// The same for a policy that only notices and never archives.
  pub notice_body_no_archive: String,
  /// Mail to the owners of an archived channel that will be deleted; `{days}` and `{url}`.
  pub delete_notice_subject: String,
  pub delete_notice_body: String,
}

impl Default for InactivityConfig {
  fn default() -> Self {
    Self {
      check_interval_secs: 3600,
      notice_subject: "A channel you manage has gone quiet".to_owned(),
      notice_body: "A channel you manage has had no new messages for a long time. It will be archived in {days} days unless somebody writes in it or an admin keeps it open. Archived channels stay readable and an admin can restore them.\n\n{url}\n"
        .to_owned(),
      notice_body_no_archive: "A channel you manage has had no new messages for a long time. Nothing happens to it automatically; you may want to archive it.\n\n{url}\n"
        .to_owned(),
      delete_notice_subject: "An archived channel you manage will be deleted".to_owned(),
      delete_notice_body: "An archived channel you manage will be deleted with all its messages in {days} days. An admin can still keep it by restoring it or snoozing the deletion.\n\n{url}\n"
        .to_owned(),
    }
  }
}

/// Outgoing e-mail of the server itself: invitations to spaces and channels. (Meeting invitations
/// have their own settings under `[meetings]`.)
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MailConfig {
  /// The mail server; without it no e-mail is sent and invitations are only applied at sign-in.
  pub smtp: Option<SmtpConfig>,
  /// Public base URL of the web client, without trailing slash; the link in invitation e-mail.
  pub public_base_url: String,
  /// Placeholders of both texts: `{inviter}`, `{space}`, `{role}` and `{url}`. The body may also
  /// place `{message}`, the inviter's personal note; without it the note is quoted below the text.
  pub invite_subject: String,
  pub invite_body: String,
  /// Activation e-mail of local guest accounts. Placeholders: `{inviter}`, `{space}` and `{url}`
  /// (the link with the one-time token).
  pub activation_subject: String,
  pub activation_body: String,
}

impl Default for MailConfig {
  fn default() -> Self {
    Self {
      smtp: None,
      public_base_url: String::new(),
      invite_subject: "{inviter} invited you to {space}".into(),
      invite_body:
        "{inviter} invited you to \"{space}\" as {role}.\n\nSign in with this e-mail address to join: {url}\n"
          .into(),
      activation_subject: "{inviter} invited you to {space}".into(),
      activation_body:
        "{inviter} invited you to \"{space}\".\n\nSet your password and your authenticator app here: {url}\n"
          .into(),
    }
  }
}

/// Guests with a password and TOTP of their own, for people who are not in the identity provider
/// (PLAN.md §12).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LocalAccountsConfig {
  /// Off by default: without it the endpoints answer 503 and local tokens are not accepted.
  pub is_enabled: bool,
  /// Signs session tokens and seals stored TOTP secrets (at least 32 bytes of randomness).
  /// Prefer `TEAMCRAFT_LOCAL_ACCOUNTS__SESSION_SECRET`.
  #[serde(rename = "session_secret")]
  pub maybe_session_secret: Option<SecretString>,
  /// The activation link is valid this long.
  pub activation_ttl_hours: u32,
  /// A session ends after this long, whatever the workspace session policy says (it can only
  /// shorten it).
  pub session_ttl_hours: u32,
  pub min_password_chars: usize,
  /// Every account needs a TOTP code, not only those that confirmed one.
  pub require_totp: bool,
  /// Failed sign-ins in a row that lock the account.
  pub max_failed_attempts: u32,
  pub lockout_secs: u64,
  /// Shown by authenticator apps.
  pub totp_issuer: String,
  /// Argon2id cost of password hashes.
  pub password_memory_kib: u32,
  pub password_iterations: u32,
  pub password_parallelism: u32,
}

/// What the sign-in page offers (`GET /api/v1/server-info`), the seed of the admin console's
/// "Sign-in page" settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SignInPageConfig {
  /// `sso` and `local` in display order, each at most once. `local` only shows while local
  /// accounts are enabled.
  pub methods: Vec<SignInMethod>,
  /// Language code -> help text below the form.
  pub help_text: BTreeMap<String, String>,
  /// A help page (https).
  #[serde(rename = "help_link")]
  pub maybe_help_link: Option<String>,
  /// Every sign-in shows the identity provider's login page (OIDC `prompt=login`), so users see
  /// and can switch the account; `false` keeps silent single sign-on.
  pub is_login_page_always_shown: bool,
}

impl Default for SignInPageConfig {
  fn default() -> Self {
    Self {
      methods: vec![SignInMethod::Sso, SignInMethod::Local],
      help_text: BTreeMap::new(),
      maybe_help_link: None,
      is_login_page_always_shown: true,
    }
  }
}

impl Default for LocalAccountsConfig {
  fn default() -> Self {
    Self {
      is_enabled: false,
      maybe_session_secret: None,
      activation_ttl_hours: 72,
      session_ttl_hours: 12,
      min_password_chars: 12,
      require_totp: true,
      max_failed_attempts: 5,
      lockout_secs: 900,
      totp_issuer: "TeamCraft".into(),
      password_memory_kib: 19 * 1024,
      password_iterations: 2,
      password_parallelism: 1,
    }
  }
}

/// Request limits and response hardening of the HTTP API.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SecurityConfig {
  /// Largest request body; bigger ones get 413. Ciphertext, key packages and MLS payloads have
  /// their own, smaller limits (`[limits]`); this is the ceiling in front of them.
  pub max_request_body_bytes: usize,
  /// Send `Strict-Transport-Security`. Enable it when a TLS-terminating proxy serves the API.
  pub hsts: bool,
  /// The server runs behind a reverse proxy that sets `X-Forwarded-For`: use the last address in
  /// it as the client address (the one the proxy saw). Leave off when clients connect directly,
  /// since anybody could forge the header.
  pub trust_forwarded_for: bool,
  /// Origins clients reach this server on (`https://chat.example.com`), for what isn't already
  /// known from `[[brands]]`, `[branding].served_hostnames` and the `public_base_url` settings, such
  /// as a port. DPoP proofs must name one of these: the check never reads a request's headers.
  pub public_origins: Vec<String>,
  pub rate_limits: RateLimitConfig,
}

/// Per-minute limits; each is a token bucket with a burst of the same size. Counted in memory per
/// server instance.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RateLimitConfig {
  pub is_enabled: bool,
  /// All requests of one client address.
  pub ip_requests_per_minute: u32,
  /// Writes (POST, PUT, PATCH, DELETE) of one authenticated user.
  pub user_writes_per_minute: u32,
  /// Requests without credentials: guest join, back-channel logout, internal endpoints.
  pub public_requests_per_minute: u32,
  /// Failed authentications (401) of one client address; once used up, that address gets 429 until
  /// the bucket refills, which slows token guessing.
  pub auth_failures_per_minute: u32,
}

impl SecurityConfig {
  /// Rejects a `public_origins` entry that is no origin, which would refuse every proof for it.
  pub fn validate(&self) -> Result<(), String> {
    for origin in &self.public_origins {
      PublicOrigin::parse(origin)
        .map_err(|_| format!("security.public_origins: {origin:?} is not http(s)://host[:port]"))?;
    }
    Ok(())
  }
}

impl Default for SecurityConfig {
  fn default() -> Self {
    Self {
      max_request_body_bytes: 4 * 1024 * 1024,
      hsts: false,
      trust_forwarded_for: false,
      public_origins: Vec::new(),
      rate_limits: RateLimitConfig::default(),
    }
  }
}

impl Default for RateLimitConfig {
  fn default() -> Self {
    Self {
      is_enabled: true,
      ip_requests_per_minute: 1200,
      user_writes_per_minute: 600,
      public_requests_per_minute: 30,
      auth_failures_per_minute: 30,
    }
  }
}

/// Serving the web client (the `trunk build` output of `teamcraft-ui`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WebConfig {
  /// Directory with `index.html` and the hashed assets; without it the server only serves the API.
  #[serde(rename = "static_dir")]
  pub maybe_static_dir: Option<PathBuf>,
  /// `Content-Security-Policy` of every page and asset. The default allows the app's own origin,
  /// WebAssembly and `blob:`/`data:` images and media. `{connect_src}` stands for the origins the
  /// app may talk to: its own, the identity provider's, the SFU's, the storage's and
  /// `connect_origins`; a policy without it is used as written.
  pub content_security_policy: String,
  /// Further origins (`https://...`, `wss://...`) the web client may connect to.
  pub connect_origins: Vec<String>,
}

impl Default for WebConfig {
  fn default() -> Self {
    Self {
      maybe_static_dir: None,
      connect_origins: Vec::new(),
      content_security_policy: "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
        img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self'; connect-src {connect_src}; \
        worker-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"
        .into(),
    }
  }
}

impl StorageConfig {
  /// The URL presigned requests go to: the endpoint itself with path-style addressing, else the
  /// bucket as a subdomain of the endpoint's host (virtual-hosted style). The web client's
  /// `connect-src` must allow exactly this origin.
  pub fn client_url(&self) -> String {
    if self.path_style {
      return self.endpoint.clone();
    }
    match url::Url::parse(&self.endpoint) {
      Ok(mut url) => match url.host_str().map(str::to_owned) {
        Some(host) if url.set_host(Some(&format!("{}.{host}", self.bucket))).is_ok() => url.to_string(),
        _ => self.endpoint.clone(),
      },
      Err(_) => self.endpoint.clone(),
    }
  }
}

impl WebConfig {
  /// Adds the origins of the identity provider, the SFU and the storage to the ones the web client
  /// may connect to. Unparseable URLs are skipped here and reported by their own sections.
  pub fn allow_connections_to(&mut self, urls: &[&str]) {
    for url in urls {
      if let Ok(parsed) = url::Url::parse(url) {
        let origin = parsed.origin().ascii_serialization();
        if origin != "null" && !self.connect_origins.contains(&origin) {
          self.connect_origins.push(origin);
        }
      }
    }
  }

  /// The policy as it is sent: `{connect_src}` replaced by `'self'` and the allowed origins.
  pub fn resolved_content_security_policy(&self) -> String {
    let mut sources = vec!["'self'".to_owned()];
    sources.extend(self.connect_origins.iter().cloned());
    self
      .content_security_policy
      .replace("{connect_src}", &sources.join(" "))
  }

  /// Rejects a configuration that would send no policy or a broken one.
  pub fn validate(&self) -> Result<(), String> {
    let policy = self.resolved_content_security_policy();
    if policy.trim().is_empty() || axum::http::HeaderValue::from_str(&policy).is_err() {
      return Err("web.content_security_policy is empty or not a valid header value".to_owned());
    }
    for origin in &self.connect_origins {
      let is_plain = origin
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b';' | b','));
      let has_scheme = ["https://", "wss://", "http://", "ws://"]
        .iter()
        .any(|s| origin.starts_with(s));
      if !is_plain || !has_scheme {
        return Err(format!("web.connect_origins: {origin:?} is not an origin"));
      }
    }
    Ok(())
  }
}

/// How brands are chosen and where their files live (docs/branding.md §2, §3).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BrandingConfig {
  /// Directory the brands' image files are read from at startup. Asset names in `[[brands]]` are
  /// relative to it and cannot leave it.
  #[serde(rename = "assets_dir")]
  pub maybe_assets_dir: Option<PathBuf>,
  /// What a request on a host name no brand lists gets. Without any brand host name there is
  /// nothing to match, and every host is served.
  pub unknown_host: UnknownHostPolicy,
  /// Addresses of reverse proxies whose `X-Forwarded-Host` (its last entry) replaces `Host`. Requests
  /// from any other address are matched by their own `Host`; the header is never trusted from
  /// elsewhere because anybody could forge it. Empty: `Host` only.
  pub trusted_proxies: Vec<IpAddr>,
  /// Largest brand image file.
  pub max_asset_bytes: u64,
  /// Host names the reverse proxy and TLS layer serve for this server, besides those of
  /// `[[brands]]`. Brands made in the admin console can only use these (docs/branding.md §2.1).
  pub served_hostnames: Vec<String>,
}

impl Default for BrandingConfig {
  fn default() -> Self {
    Self {
      served_hostnames: Vec::new(),
      maybe_assets_dir: None,
      unknown_host: UnknownHostPolicy::default(),
      trusted_proxies: Vec::new(),
      max_asset_bytes: 512 * 1024,
    }
  }
}

/// What to do with a request whose host name belongs to no brand.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownHostPolicy {
  /// Serve the default brand (links still use the default brand's own host name).
  Default,
  /// Answer `421 Misdirected Request`, except for health probes and server-to-server endpoints.
  /// The default: a host name nobody configured is not one this server should present itself on.
  /// Reach the server by IP or an internal name only for `/healthz`, `/readyz` and the internal
  /// endpoints, or switch to `default`.
  #[default]
  Reject,
}

/// One brand: the presentation of one or more host names. Brands made in the admin console are
/// stored in this shape too (without image file names).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BrandConfig {
  /// `[a-z0-9-]`, 1 to 32 characters, stable.
  pub id: String,
  /// Exactly one brand is the default when brands are configured.
  pub is_default: bool,
  /// Lower-case host names without port, exact match only.
  pub hostnames: Vec<String>,
  pub display_name: String,
  /// The organization behind the brand, shown in the footer of the sign-in page.
  #[serde(rename = "organization_name", skip_serializing_if = "Option::is_none")]
  pub maybe_organization_name: Option<String>,
  /// Users with an e-mail address in one of these domains have this brand as home brand.
  pub email_domains: Vec<String>,
  /// Image files below `[branding].assets_dir`.
  #[serde(rename = "logo", skip_serializing_if = "Option::is_none")]
  pub maybe_logo: Option<String>,
  #[serde(rename = "logo_dark", skip_serializing_if = "Option::is_none")]
  pub maybe_logo_dark: Option<String>,
  #[serde(rename = "icon", skip_serializing_if = "Option::is_none")]
  pub maybe_icon: Option<String>,
  #[serde(rename = "icon_dark", skip_serializing_if = "Option::is_none")]
  pub maybe_icon_dark: Option<String>,
  #[serde(rename = "favicon", skip_serializing_if = "Option::is_none")]
  pub maybe_favicon: Option<String>,
  #[serde(rename = "favicon_dark", skip_serializing_if = "Option::is_none")]
  pub maybe_favicon_dark: Option<String>,
  /// Icon of the identity provider on the sign-in button.
  #[serde(rename = "sso_icon", skip_serializing_if = "Option::is_none")]
  pub maybe_sso_icon: Option<String>,
  /// The provider part of the sign-in button "Sign in with …" (e.g. "Microsoft"); else the
  /// display name.
  #[serde(rename = "sso_label", skip_serializing_if = "Option::is_none")]
  pub maybe_sso_label: Option<String>,
  #[serde(rename = "support_url", skip_serializing_if = "Option::is_none")]
  pub maybe_support_url: Option<String>,
  /// The user documentation, linked under Settings > Help & about. Default: none.
  #[serde(rename = "documentation_url", skip_serializing_if = "Option::is_none")]
  pub maybe_documentation_url: Option<String>,
  #[serde(rename = "privacy_url", skip_serializing_if = "Option::is_none")]
  pub maybe_privacy_url: Option<String>,
  #[serde(rename = "terms_url", skip_serializing_if = "Option::is_none")]
  pub maybe_terms_url: Option<String>,
  #[serde(rename = "imprint_url", skip_serializing_if = "Option::is_none")]
  pub maybe_imprint_url: Option<String>,
  #[serde(rename = "download_url", skip_serializing_if = "Option::is_none")]
  pub maybe_download_url: Option<String>,
  /// Language code -> text; `en` is the fallback.
  pub login_title: BTreeMap<String, String>,
  pub login_text: BTreeMap<String, String>,
  pub colors: BrandColorsConfig,
  /// The default colour theme and which themes people may pick (docs/branding.md §5.1).
  #[serde(rename = "theme_policy", skip_serializing_if = "Option::is_none")]
  pub maybe_theme_policy: Option<BrandThemePolicyConfig>,
  /// Origins added to `connect-src` for this brand only.
  pub connect_origins: Vec<String>,
  /// Replaces `[web].content_security_policy` for this brand.
  #[serde(rename = "content_security_policy", skip_serializing_if = "Option::is_none")]
  pub maybe_content_security_policy: Option<String>,
  pub mail: BrandMailConfig,
}

/// Color overrides by token key (`accent`, ...), as `#rgb` / `#rrggbb`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BrandColorsConfig {
  pub light: BTreeMap<String, String>,
  pub dark: BTreeMap<String, String>,
}

/// The default colour theme of a brand and what its people may pick; unset parts restrict nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BrandThemePolicyConfig {
  /// `brand`, `preset:<id>` or `custom:<four colours>`.
  pub default_theme: String,
  /// Preset ids; absent means every preset.
  #[serde(rename = "allowed_presets", skip_serializing_if = "Option::is_none")]
  pub maybe_allowed_presets: Option<Vec<String>>,
  pub is_custom_allowed: bool,
}

impl Default for BrandThemePolicyConfig {
  fn default() -> Self {
    BrandThemePolicy::default().into()
  }
}

impl From<BrandThemePolicyConfig> for BrandThemePolicy {
  fn from(config: BrandThemePolicyConfig) -> Self {
    Self {
      default_theme: config.default_theme,
      maybe_allowed_presets: config.maybe_allowed_presets,
      is_custom_allowed: config.is_custom_allowed,
    }
  }
}

impl From<BrandThemePolicy> for BrandThemePolicyConfig {
  fn from(policy: BrandThemePolicy) -> Self {
    Self {
      default_theme: policy.default_theme,
      maybe_allowed_presets: policy.maybe_allowed_presets,
      is_custom_allowed: policy.is_custom_allowed,
    }
  }
}

/// Mail identity of a brand. Unset values fall back to `[mail]` and `[meetings]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BrandMailConfig {
  /// Display name of the `From` header.
  #[serde(rename = "sender_name", skip_serializing_if = "Option::is_none")]
  pub maybe_sender_name: Option<String>,
  /// Address of the `From` header; must be one the mail server accepts.
  #[serde(rename = "from_address", skip_serializing_if = "Option::is_none")]
  pub maybe_from_address: Option<String>,
  /// `CN` of the `ORGANIZER` of meeting invitations.
  #[serde(rename = "imip_organizer_name", skip_serializing_if = "Option::is_none")]
  pub maybe_imip_organizer_name: Option<String>,
  #[serde(rename = "invite_subject", skip_serializing_if = "Option::is_none")]
  pub maybe_invite_subject: Option<String>,
  #[serde(rename = "invite_body", skip_serializing_if = "Option::is_none")]
  pub maybe_invite_body: Option<String>,
  #[serde(rename = "activation_subject", skip_serializing_if = "Option::is_none")]
  pub maybe_activation_subject: Option<String>,
  #[serde(rename = "activation_body", skip_serializing_if = "Option::is_none")]
  pub maybe_activation_body: Option<String>,
}

/// Defaults of integration channels (ARCHITECTURE.md §4.5).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct IntegrationConfig {
  /// Retention of a channel that becomes an integration channel, in days; `0` sets none. A
  /// channel's own setting wins.
  pub default_retention_days: u32,
  /// Where producers reach a bridge that runs on its own host: the base of its `/hooks/` and
  /// `/ingest/` URLs, shown in a channel's "Connect a source" section. `https`, or `http` for a
  /// loopback host; no credentials, query or fragment. Unset: the apps offer the instance's host
  /// name and the loopback default. The admin console changes it at runtime.
  #[serde(rename = "bridge_public_url")]
  pub maybe_bridge_public_url: Option<String>,
}

impl IntegrationConfig {
  /// Rejects a bridge public URL the apps could not build working URLs from.
  pub fn validate(&self) -> Result<(), String> {
    if let Some(url) = &self.maybe_bridge_public_url {
      teamcraft_proto::check_bridge_public_url(url)
        .map_err(|error| format!("integration.bridge_public_url: {error}"))?;
    }
    Ok(())
  }
}

impl Default for IntegrationConfig {
  fn default() -> Self {
    Self {
      default_retention_days: 30,
      maybe_bridge_public_url: None,
    }
  }
}

/// Meetings (PLAN.md §9, ARCHITECTURE.md §6.4).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeetingsConfig {
  /// Public base URL of this server, without trailing slash. Join links are `<base>/meeting/<id>`
  /// and the host part names the iCalendar UIDs.
  pub public_base_url: String,
  /// Address used as organizer of iCalendar events when the organizer has no e-mail address.
  pub organizer_fallback_address: String,
  /// No longer used: meetings are not written to a CalDAV server any more, they are events in the
  /// apps' calendars (docs/calendar.md §6.4). Accepted so existing configuration files still load.
  #[serde(rename = "caldav", default)]
  pub maybe_legacy_caldav: Option<serde::de::IgnoredAny>,
  /// Most invitees of one meeting.
  #[serde(default = "default_max_meeting_invitees")]
  pub max_invitees: usize,
  /// Key that signs the personal join links and guest sessions (at least 32 bytes of randomness).
  /// Prefer `TEAMCRAFT_MEETINGS__GUEST_TOKEN_SECRET`.
  pub guest_token_secret: SecretString,
  /// Guests may use their link and session until this long after the meeting's end at the latest.
  /// Guests let into a call leave with it (`policy.guest_reconnect_secs`, docs/meetings.md), so
  /// this matters for guests nobody let into a call yet.
  #[serde(default = "default_guest_grace_secs")]
  pub guest_grace_secs: u64,
  /// Most guests one shared guest link of a meeting lets into the lobby (docs/meetings.md).
  #[serde(default = "default_max_shared_link_guests")]
  pub max_shared_link_guests: u32,
  /// No longer used (#1421): a meeting's start is a notification at the scheduled time, see
  /// docs/meetings.md "Starting". Accepted so existing configuration files still load.
  #[serde(default = "default_start_ring_lead_secs")]
  pub start_ring_lead_secs: u64,
  /// Shared secret of the inbox handler that forwards received RSVP e-mail (iMIP REPLY) to
  /// `POST /api/internal/v1/meetings/replies` as `Authorization: Bearer <token>`. Without it that
  /// endpoint answers 503. Prefer `TEAMCRAFT_MEETINGS__INBOX_TOKEN`.
  #[serde(rename = "inbox_token", default)]
  pub maybe_inbox_token: Option<SecretString>,
  /// Outgoing mail server for invitations (iMIP); without it no e-mail is sent.
  #[serde(default)]
  pub smtp: Option<SmtpConfig>,
  /// Subjects and texts of the invitation e-mails.
  #[serde(default)]
  pub mail_texts: MailTexts,
}

/// How the connection to the mail server is secured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmtpSecurity {
  /// Plain connection upgraded with STARTTLS (port 587); the upgrade is required.
  #[default]
  StartTls,
  /// TLS from the first byte (port 465).
  Tls,
  /// No encryption; only for a local mail catcher in development.
  None,
}

/// SMTP server for invitation e-mails.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmtpConfig {
  pub host: String,
  #[serde(default = "default_smtp_port")]
  pub port: u16,
  #[serde(default)]
  pub security: SmtpSecurity,
  #[serde(default)]
  pub username: Option<String>,
  /// Prefer `TEAMCRAFT_MEETINGS__SMTP__PASSWORD`.
  #[serde(default)]
  pub password: Option<SecretString>,
  /// Sender address of invitations.
  pub from_address: String,
  #[serde(default)]
  pub from_name: Option<String>,
  #[serde(default = "default_smtp_timeout_secs")]
  pub timeout_secs: u64,
}

/// Subjects and opening texts of the invitation e-mails. While a field holds its default, the mails
/// use the built-in text in the organizer's language (English or German); a text an admin wrote is
/// used as it is, for every language. Placeholders: `{title}`, `{organizer}`, `{start}`, `{end}`
/// (in the organizer's zone and language), `{description}` and `{join_url}`. An empty body leaves
/// the opening text out. The invitation builder adds the title, time, organizer, description and
/// the meeting block after it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MailTexts {
  pub invitation_subject: String,
  pub invitation_body: String,
  pub update_subject: String,
  pub update_body: String,
  pub cancellation_subject: String,
  pub cancellation_body: String,
}

/// Notification defaults and the persistent-notification scheduler for urgent direct messages
/// (PLAN.md §5).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NotificationsConfig {
  /// Whether users who never chose send read receipts in DMs and group DMs.
  pub read_receipts_default: bool,
  /// Which messages push for people who never chose a level for the conversation, its space or in
  /// general (`all` or `mentions`; issue #1011). Integration channels push only mentions anyway.
  pub default_level: NotificationLevel,
  /// Time between repeated pushes for an urgent DM nobody acknowledged.
  pub urgent_repeat_interval_secs: u64,
  /// How often an urgent DM is pushed in total, the first push included. `1` disables repeats.
  pub urgent_max_pushes: u32,
  /// How often the scheduler looks for due repeats.
  pub urgent_scheduler_interval_secs: u64,
  /// While a desktop or web session of the user is attentive (notifications.md, "Attention"),
  /// pushes to their phones wait this long and are sent only if the message is still unread. `0`
  /// never sends them while the desktop is attentive.
  pub mobile_push_delay_secs: u64,
  /// Off: desktop and web sessions are told not to report attention and the server ignores such
  /// reports; a connected, active desktop holds phone pushes back as presence would (works councils
  /// may want this; notifications.md, "Attention").
  pub is_desktop_attention_enabled: bool,
  /// `@admins` mentions the active admins and owners (a built-in group in the rosters devices
  /// expand from; notifications.md, "Group mentions"). Off: devices neither offer nor expand it.
  pub is_admins_mention_enabled: bool,
  /// How long an "attentive" report of a desktop or web session counts. The session's gateway
  /// heartbeats renew it, so keep it above twice `[gateway] heartbeat_interval_secs`; a session that
  /// stops (sleep, crash, lost network) no longer holds pushes back.
  pub attention_lease_secs: u64,
  /// The user's own activity on a desktop or web session (input it reported, a message sent from
  /// it) holds phone pushes back like an attentive report for this long, also when its window is
  /// not in front: the user is at the computer (notifications.md, "Attention"). Keep it above the
  /// 30 s the clients repeat "active" during input. `0`: only attention counts.
  pub desktop_activity_secs: u64,
  /// Pushes held for an attentive desktop per user at most; beyond that the oldest goes out at once.
  pub max_held_pushes_per_user: usize,
  /// E-mail digest of missed mentions.
  pub email_digest: EmailDigestConfig,
}

/// E-mail digest of missed mentions: content-free mail ("3 new mentions") to people who turned it
/// on, batched by an interval. Needs `[mail.smtp]` and `[mail] public_base_url`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EmailDigestConfig {
  /// Off: the setting can't be turned on and no mail is sent.
  pub is_enabled: bool,
  /// Interval of people who didn't choose one.
  pub default_interval_secs: u64,
  /// The shortest interval a person may choose.
  pub min_interval_secs: u64,
  /// A mention counts as missed only when it is this old and still unread, so a message the person
  /// is about to read doesn't cause a mail. It also covers messages still being stored when a look
  /// happens (the look never returns to mentions older than its cut-off), so keep it above a few seconds.
  pub grace_secs: u64,
  /// How often the scheduler looks for digests that are due.
  pub scheduler_interval_secs: u64,
  /// Placeholders: `{count}` and `{url}`. The texts never contain anything about the messages.
  pub subject_one: String,
  pub subject_many: String,
  pub body_one: String,
  pub body_many: String,
}

/// Limits of outgoing webhooks (docs/webhooks.md). The webhooks themselves (URL, events, secret)
/// are set in the admin console; these bound what one target can cost the server.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WebhooksConfig {
  /// Lets webhook URLs point into private networks (loopback, RFC 1918, link-local, unique local)
  /// and use plain `http`. Off by default: a console admin must not reach the server's own network
  /// through a webhook (SSRF). Only the operator of the machine can turn it on.
  pub allow_private_targets: bool,
  /// Delivery workers; each holds a database connection (in an open transaction) while it sends,
  /// so at most half of `[database].max_connections` are started. A database
  /// `idle_in_transaction_session_timeout` must be longer than `request_timeout_secs`.
  pub workers: usize,
  /// Time to connect to a target.
  pub connect_timeout_secs: u64,
  /// Time for a whole request, answer included.
  pub request_timeout_secs: u64,
  /// Events one webhook may have waiting; further ones are dropped (and counted) until it drains.
  pub max_queued_per_webhook: u32,
  /// Attempts per event, the first included; then it is dropped.
  pub max_attempts: u32,
  /// Wait after the first failure; it doubles for each further one in a row (with jitter).
  pub initial_retry_delay_secs: u64,
  /// The longest wait between two attempts, unless the target asks for longer (`Retry-After`, up to
  /// twice this).
  pub max_retry_delay_secs: u64,
  /// Events older than this are dropped from the queue.
  pub max_age_hours: u64,
  /// Attempts kept per webhook in the console's delivery log.
  pub log_entries_per_webhook: u32,
  /// How often idle workers look for due deliveries (new events wake them at once).
  pub poll_interval_secs: u64,
}

impl Default for WebhooksConfig {
  fn default() -> Self {
    Self {
      allow_private_targets: false,
      workers: 2,
      connect_timeout_secs: 5,
      request_timeout_secs: 10,
      max_queued_per_webhook: 1000,
      max_attempts: 12,
      initial_retry_delay_secs: 10,
      max_retry_delay_secs: 3600,
      max_age_hours: 24,
      log_entries_per_webhook: 50,
      poll_interval_secs: 15,
    }
  }
}

/// Limits of the SCIM 2.0 endpoint (docs/provisioning.md §7). The SCIM clients and their tokens are
/// made in the admin console; these bound what one client can do.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ScimConfig {
  /// Requests of one SCIM client per minute (and its burst); more get 429 with `Retry-After`.
  pub requests_per_minute: u32,
  /// Safety brake: deactivations and removals by SCIM within `brake_window_secs` may reach this
  /// share of the active people who have signed in (accounts made in advance don't count, so a
  /// client can't raise the allowance by making some), and always `brake_min_allowed`; beyond that they are held for an
  /// admin to confirm, like the sync's (admin.md §3.2.3).
  pub brake_max_percent: u32,
  pub brake_min_allowed: u32,
  pub brake_window_secs: u64,
  /// The most members one SCIM group may have.
  pub max_group_members: usize,
  /// The largest request body, in bytes.
  pub max_body_bytes: usize,
  /// The most resources a filter that no index narrows may look at; beyond that it is refused
  /// (`tooMany`) and the client has to filter by `userName`, `externalId` or `displayName`.
  pub max_filter_scan: u32,
  /// The most group members a filter that names `members` may read in all; beyond that it is
  /// refused (`tooMany`).
  pub max_filter_members: u32,
}

impl Default for ScimConfig {
  fn default() -> Self {
    Self {
      requests_per_minute: 600,
      brake_max_percent: 10,
      brake_min_allowed: 2,
      brake_window_secs: 3600,
      max_group_members: 20_000,
      max_body_bytes: 1024 * 1024,
      max_filter_scan: 10_000,
      max_filter_members: 100_000,
    }
  }
}

/// Share links for external download (e2ee.md §4.5.1).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SharesConfig {
  /// Off: no links can be created and the public endpoints answer "not available". Who may create
  /// links is the `create_share_link` permission (members yes, guests no by default).
  pub is_enabled: bool,
  /// Links made without an expiry last this long.
  pub default_expiry_days: u32,
  /// No link lasts longer than this.
  pub max_expiry_days: u32,
  /// Most downloads a link may allow; `0` means no cap. Links made without a limit get the cap.
  pub max_downloads_cap: u32,
  /// Public URL of this server without trailing slash; links are `<base>/f/<id>`.
  pub public_base_url: String,
  /// Most live (not revoked, not expired) links per person.
  pub max_links_per_user: usize,
  /// A download that failed after it was counted can be retried this long without counting again
  /// (the download page keeps the grant it was given). `0` counts every request.
  pub download_retry_minutes: u32,
}

impl Default for SharesConfig {
  fn default() -> Self {
    Self {
      is_enabled: true,
      default_expiry_days: 7,
      max_expiry_days: 30,
      max_downloads_cap: 0,
      public_base_url: String::new(),
      max_links_per_user: 500,
      download_retry_minutes: 10,
    }
  }
}

/// Derived presence: "in a meeting", "in a call" and the away timeout (PLAN.md §4).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PresenceConfig {
  /// How often derived statuses and the away timeout are re-evaluated for online users.
  pub auto_status_interval_secs: u64,
  /// No longer used (the CalDAV free/busy poll is gone, docs/calendar.md §6.3); accepted so
  /// existing configuration files still load.
  #[serde(rename = "calendar_poll_interval_secs")]
  pub maybe_legacy_calendar_poll_interval_secs: Option<serde::de::IgnoredAny>,
  /// No longer used, like `calendar_poll_interval_secs`.
  #[serde(rename = "calendar_lookahead_secs")]
  pub maybe_legacy_calendar_lookahead_secs: Option<serde::de::IgnoredAny>,
}

impl Default for PresenceConfig {
  fn default() -> Self {
    Self {
      auto_status_interval_secs: 30,
      maybe_legacy_calendar_poll_interval_secs: None,
      maybe_legacy_calendar_lookahead_secs: None,
    }
  }
}

/// Calls (ARCHITECTURE.md §6): the server issues join tokens the SFU verifies with its public key.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallsConfig {
  /// WebTransport URL of the SFU that clients connect to.
  pub sfu_url: String,
  /// Offers clients the SFU's WebSocket fallback, which they use only when QUIC doesn't connect
  /// (networks that block UDP, ARCHITECTURE.md §6.6). It needs a reverse proxy passing the URL below
  /// to the SFU; a client on such a network without one just fails as it would without a fallback.
  #[serde(default = "default_sfu_fallback_enabled")]
  pub sfu_fallback_enabled: bool,
  /// WebSocket URL of that fallback. Without one: `sfu_url`'s host on port 443, path
  /// `/call/ws`. A self-signed SFU certificate (`sfu_certificate_sha256`) offers no default:
  /// a WebSocket can't accept it by its hash.
  #[serde(rename = "sfu_fallback_url", default)]
  pub maybe_sfu_fallback_url: Option<String>,
  /// `iss` of join tokens, usually the server's public base URL; the SFU expects the same value.
  pub issuer: String,
  /// PEM file with the Ed25519 private key that signs join tokens (`openssl genpkey -algorithm
  /// ed25519`). The SFU is configured with the matching public key.
  pub signing_key_path: PathBuf,
  /// Lifetime of a join token; it is only checked when joining, so keep it short.
  #[serde(default = "default_join_token_ttl_secs")]
  pub join_token_ttl_secs: u64,
  /// A conversation's call gets a new id once no join token was issued for this long.
  #[serde(default = "default_call_idle_secs")]
  pub call_idle_secs: u64,
  /// Shared secret of the SFU: it reports who joins and leaves calls with `Authorization: Bearer
  /// <token>` to `/api/internal/v1/calls/participants/*`. Without it those endpoints answer 503 and
  /// the call roster stays empty. Prefer `TEAMCRAFT_CALLS__SFU_REGISTRATION_TOKEN`.
  #[serde(rename = "sfu_registration_token", default)]
  pub maybe_sfu_registration_token: Option<SecretString>,
  /// DMs and group DMs ring for this long unless somebody else joins.
  #[serde(default = "default_ring_timeout_secs")]
  pub ring_timeout_secs: u64,
  /// Where the SFU takes host controls (mute all, remove, lock, end) on its internal listener, e.g.
  /// `http://sfu.internal:8081`. The registration token above authenticates the server. Without
  /// it the meeting controls answer 503.
  #[serde(rename = "sfu_control_url", default)]
  pub maybe_sfu_control_url: Option<String>,
  /// SHA-256 of the SFU's certificate (hex, colons allowed) when it is a short-lived self-signed
  /// one: join tokens carry it so browsers can connect (`serverCertificateHashes`: ECDSA, valid
  /// for at most 14 days). Several, comma-separated, while a new certificate replaces the old one.
  /// Leave unset with a certificate browsers trust.
  #[serde(rename = "sfu_certificate_sha256", default)]
  pub maybe_sfu_certificate_sha256: Option<String>,
  /// The SFU reports its whole roster now and then (`/api/internal/v1/calls/roster`); a device it
  /// no longer has leaves the call. While the SFU is fresh from a restart, its devices get this
  /// long to rejoin first.
  #[serde(default = "default_roster_grace_secs")]
  pub roster_grace_secs: u64,
  /// Once the SFU has sent a roster, no roster for this long ends every call: the SFU is gone or
  /// cut off, and nothing confirms anybody is still in a call. Keep it a few SFU roster intervals
  /// (`TEAMCRAFT_SFU_ROSTER_INTERVAL_SECS`, default 30).
  #[serde(default = "default_roster_timeout_secs")]
  pub roster_timeout_secs: u64,
  /// Devices of one account that may be in the same call at once; a further device gets no join
  /// token (`call_device_limit`). Every device is a member of the call's media encryption group.
  /// Configure the SFU with the same value (`TEAMCRAFT_SFU_MAX_DEVICES_PER_USER_PER_CALL`).
  #[serde(default = "default_max_devices_per_user_per_call")]
  pub max_devices_per_user_per_call: usize,
  /// Lifetime of a link probe ticket (#1959): a device measures its link to the SFU on the
  /// pre-join screen or in a meeting's lobby with it. At most 60.
  #[serde(default = "default_probe_ticket_ttl_secs")]
  pub probe_ticket_ttl_secs: u64,
  /// Link probe tickets one device may get per minute; `0` turns measuring before the join off
  /// (clients then measure at the join, as before).
  #[serde(default = "default_probe_tickets_per_device_per_minute")]
  pub probe_tickets_per_device_per_minute: u32,
}

impl CallsConfig {
  /// The URL to offer clients for the WebSocket fallback, if any.
  pub fn sfu_fallback_url(&self) -> Option<String> {
    if !self.sfu_fallback_enabled {
      return None;
    }
    if let Some(url) = &self.maybe_sfu_fallback_url {
      return Some(url.clone());
    }
    if self.maybe_sfu_certificate_sha256.is_some() {
      return None;
    }
    let sfu_url = url::Url::parse(&self.sfu_url).ok()?;
    // With its brackets, if it is an IPv6 address.
    let host = sfu_url.host_str()?;
    Some(format!("wss://{host}{}", teamcraft_proto::CALL_FALLBACK_PATH))
  }
}

/// Device-linking relay at /api/v1/rendezvous.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RendezvousConfig {
  /// Lifetime of a relay from the first join.
  pub ttl_secs: u64,
  /// Largest relayed binary frame.
  pub max_frame_bytes: usize,
  /// Total bytes relayed per rendezvous, both directions.
  pub max_total_bytes: usize,
  /// Frames held for a device whose peer has not joined yet.
  pub max_pending_frames: usize,
  /// Open relays per user.
  pub max_per_user: usize,
  /// Time a new connection has to join.
  pub join_timeout_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
  Pretty,
  Json,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
  #[error("invalid configuration: {0}")]
  Invalid(#[from] Box<figment::Error>),
  #[error("config file {0} does not exist")]
  MissingFile(String),
}

impl Config {
  /// Loads the optional TOML file and applies `TEAMCRAFT_` environment overrides on top.
  pub fn load(maybe_path: Option<&Path>) -> Result<Self, ConfigError> {
    if let Some(path) = maybe_path
      && !path.is_file()
    {
      return Err(ConfigError::MissingFile(path.display().to_string()));
    }
    let mut figment = Figment::new();
    if let Some(path) = maybe_path {
      figment = figment.merge(Toml::file(path));
    }
    Self::from_figment(figment.merge(env_provider()))
  }

  /// Parses a configuration from TOML text only (no environment); used by tests and tooling.
  pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
    Self::from_figment(Figment::new().merge(Toml::string(text)))
  }

  fn from_figment(figment: Figment) -> Result<Self, ConfigError> {
    figment.extract().map_err(|e| ConfigError::Invalid(Box::new(e)))
  }
}

impl DatabaseConfig {
  pub fn acquire_timeout(&self) -> Duration {
    Duration::from_secs(self.acquire_timeout_secs)
  }

  pub fn startup_wait(&self) -> Duration {
    Duration::from_secs(self.startup_wait_secs)
  }
}

impl Default for ServerConfig {
  fn default() -> Self {
    Self {
      listen_addr: SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 8080),
      worker_id: 0,
      partitions_ahead_months: 3,
    }
  }
}

impl Default for OidcSyncConfig {
  fn default() -> Self {
    Self {
      maybe_is_enabled: None,
      interval_secs: 300,
      initial_delay_secs: 30,
      maybe_client_secret: None,
      maybe_admin_url: None,
      page_size: 100,
      sync_groups: false,
      mode: OidcSyncRunMode::Apply,
      brake_max_percent: DEFAULT_BRAKE_MAX_PERCENT,
      brake_min_allowed: DEFAULT_BRAKE_MIN_ALLOWED,
      stale_after_intervals: DEFAULT_STALE_AFTER_INTERVALS,
      event_min_gap_secs: 10,
      precreate_accounts: true,
      max_created_per_run: DEFAULT_MAX_CREATED_PER_RUN,
    }
  }
}

impl Default for RoleNames {
  fn default() -> Self {
    Self {
      owner: "owner".into(),
      admin: "admin".into(),
      member: "member".into(),
      guest: "guest".into(),
    }
  }
}

impl PolicyConfig {
  /// What the server file says guests may start; the deprecated 1.0.9 flag wins where it is set.
  pub fn effective_guests_dm_start(&self) -> GuestDmStart {
    self.maybe_guests_dm_only_with_shared_conversations.map_or_else(
      || self.guests_dm_start.clone(),
      GuestDmStart::from_shared_only_flag,
    )
  }
}

impl Default for PolicyConfig {
  fn default() -> Self {
    Self {
      guests_dm_start: GuestDmStart::DEFAULT,
      maybe_guests_dm_only_with_shared_conversations: None,
      invites_require_verified_email: true,
      default_spaces: Vec::new(),
      default_channels: Vec::new(),
      maybe_remove_deactivated_after_days: None,
      admin_join_request_days: teamcraft_proto::DEFAULT_ADMIN_JOIN_REQUEST_DAYS,
      one_to_one_call_ends_for_both: true,
      guest_reconnect_secs: teamcraft_proto::DEFAULT_GUEST_RECONNECT_SECS,
      deleted_conversations_kept_days: 180,
      strict_channels: false,
    }
  }
}

/// Longest `limits.draft_file_retention_days` taken: ten years, far beyond any useful draft.
const MAX_DRAFT_FILE_RETENTION_DAYS: u32 = 3650;
const DEFAULT_BRAKE_MAX_PERCENT: u32 = 10;
/// `[oidc.sync] max_created_per_run` (docs/provisioning.md §6).
const DEFAULT_MAX_CREATED_PER_RUN: u32 = 100;
const DEFAULT_BRAKE_MIN_ALLOWED: u32 = 2;
const DEFAULT_STALE_AFTER_INTERVALS: u32 = 3;

impl LimitsConfig {
  /// Rejects limits that would delete drafts' files while they go up, or overflow a date.
  pub fn validate(&self) -> Result<(), String> {
    if !(1..=MAX_DRAFT_FILE_RETENTION_DAYS).contains(&self.draft_file_retention_days) {
      return Err(format!(
        "limits.draft_file_retention_days must be 1 to {MAX_DRAFT_FILE_RETENTION_DAYS}, is {}",
        self.draft_file_retention_days
      ));
    }
    self.check_poll_limits()?;
    self.check_motion_limits()
  }

  /// What the apps hold the senders of a Live Photo or Motion Photo to (issue #2181).
  pub fn motion_limits(&self) -> teamcraft_proto::MotionLimits {
    teamcraft_proto::MotionLimits {
      is_allowed: self.allows_motion_parts,
      max_bytes: self.max_motion_part_bytes,
    }
  }

  fn check_motion_limits(&self) -> Result<(), String> {
    let range = teamcraft_proto::MIN_MOTION_BYTES_LIMIT..=teamcraft_proto::MAX_MOTION_BYTES_LIMIT;
    if !range.contains(&self.max_motion_part_bytes) {
      return Err(format!(
        "limits.max_motion_part_bytes must be {} to {}, is {}",
        range.start(),
        range.end(),
        self.max_motion_part_bytes
      ));
    }
    Ok(())
  }

  /// What the apps hold the senders of a poll to (issue #2120).
  pub fn poll_limits(&self) -> teamcraft_proto::PollLimits {
    teamcraft_proto::PollLimits {
      max_options: self.max_poll_options as usize,
      max_question_chars: self.max_poll_question_chars as usize,
      max_option_chars: self.max_poll_option_chars as usize,
      max_open_days: self.max_poll_open_days,
    }
  }

  /// Poll limits beyond what every receiver counts would make polls nobody counts.
  fn check_poll_limits(&self) -> Result<(), String> {
    let options =
      teamcraft_proto::MIN_POLL_OPTIONS as u32..=teamcraft_proto::MAX_RECEIVED_POLL_OPTIONS as u32;
    let text = 1..=teamcraft_proto::MAX_RECEIVED_POLL_TEXT_CHARS as u32;
    let days = 1..=teamcraft_proto::MAX_POLL_OPEN_DAYS_LIMIT;
    for (name, value, range) in [
      ("max_poll_options", self.max_poll_options, options),
      (
        "max_poll_question_chars",
        self.max_poll_question_chars,
        text.clone(),
      ),
      ("max_poll_option_chars", self.max_poll_option_chars, text),
      ("max_poll_open_days", self.max_poll_open_days, days),
    ] {
      if !range.contains(&value) {
        return Err(format!(
          "limits.{name} must be {} to {}, is {value}",
          range.start(),
          range.end()
        ));
      }
    }
    Ok(())
  }
}

impl Default for LimitsConfig {
  fn default() -> Self {
    Self {
      max_ciphertext_bytes: 1024 * 1024,
      max_mentions_per_message: teamcraft_proto::DEFAULT_MAX_MENTIONS_PER_MESSAGE,
      max_mentions_without_group_mentions: teamcraft_proto::DEFAULT_MAX_MENTIONS_WITHOUT_GROUP_MENTIONS,
      max_group_dm_participants: 8,
      max_name_length: 100,
      max_text_length: 1000,
      default_page_size: 50,
      max_page_size: 200,
      max_directory_results: 50,
      max_directory_filter_values: 200,
      invite_resend_interval_secs: 300,
      directory_filters_cache_secs: 60,
      max_avatar_bytes: 1024 * 1024,
      avatar_side_px: teamcraft_proto::DEFAULT_AVATAR_SIDE_PX,
      max_space_image_bytes: teamcraft_proto::DEFAULT_MAX_SPACE_IMAGE_BYTES,
      max_concurrent_image_decodes: 2,
      image_decode_timeout_secs: 5,
      max_concurrent_avatar_imports: 4,
      max_background_bytes: 8 * 1024 * 1024,
      max_backgrounds_per_user: 24,
      max_custom_emoji: teamcraft_proto::DEFAULT_MAX_CUSTOM_EMOJI,
      max_custom_emoji_bytes: teamcraft_proto::DEFAULT_MAX_CUSTOM_EMOJI_BYTES,
      max_custom_emoji_side_px: teamcraft_proto::DEFAULT_MAX_CUSTOM_EMOJI_SIDE_PX,
      max_sticker_packs: teamcraft_proto::DEFAULT_MAX_STICKER_PACKS,
      max_stickers_per_pack: teamcraft_proto::DEFAULT_MAX_STICKERS_PER_PACK,
      max_sticker_bytes: teamcraft_proto::DEFAULT_MAX_STICKER_BYTES,
      max_sticker_side_px: teamcraft_proto::DEFAULT_MAX_STICKER_SIDE_PX,
      max_poll_options: teamcraft_proto::DEFAULT_MAX_POLL_OPTIONS as u32,
      max_poll_question_chars: teamcraft_proto::DEFAULT_MAX_POLL_QUESTION_CHARS as u32,
      max_poll_option_chars: teamcraft_proto::DEFAULT_MAX_POLL_OPTION_CHARS as u32,
      max_poll_open_days: teamcraft_proto::DEFAULT_MAX_POLL_OPEN_DAYS,
      allows_motion_parts: true,
      max_motion_part_bytes: teamcraft_proto::DEFAULT_MAX_MOTION_BYTES,
      max_personal_calendars: teamcraft_proto::DEFAULT_MAX_PERSONAL_CALENDARS,
      max_team_calendars_per_space: teamcraft_proto::DEFAULT_MAX_TEAM_CALENDARS_PER_SPACE,
      max_workspace_calendars: teamcraft_proto::DEFAULT_MAX_WORKSPACE_CALENDARS,
      max_events_per_calendar: teamcraft_proto::DEFAULT_MAX_EVENTS_PER_CALENDAR,
      max_calendar_payload_bytes: teamcraft_proto::DEFAULT_MAX_CALENDAR_PAYLOAD_BYTES,
      calendar_tombstone_retention_days: teamcraft_proto::DEFAULT_CALENDAR_TOMBSTONE_RETENTION_DAYS,
      max_busy_sources_per_user: teamcraft_proto::DEFAULT_MAX_BUSY_SOURCES_PER_USER,
      max_busy_records_per_user: teamcraft_proto::DEFAULT_MAX_BUSY_RECORDS_PER_USER,
      max_busy_record_dates: teamcraft_proto::DEFAULT_MAX_BUSY_RECORD_DATES,
      max_free_busy_users: teamcraft_proto::DEFAULT_MAX_FREE_BUSY_USERS,
      max_free_busy_range_days: teamcraft_proto::DEFAULT_MAX_FREE_BUSY_RANGE_DAYS,
      max_calendar_access_per_user: teamcraft_proto::DEFAULT_MAX_CALENDAR_ACCESS_PER_USER,
      max_calendars_per_access: teamcraft_proto::DEFAULT_MAX_CALENDARS_PER_ACCESS,
      max_calendar_shares: teamcraft_proto::DEFAULT_MAX_CALENDAR_SHARES,
      max_email_reminders_per_user: teamcraft_proto::DEFAULT_MAX_EMAIL_REMINDERS_PER_USER,
      org_recovery_request_ttl_secs: 86_400,
      max_recovery_blob_bytes: 8192,
      max_profile_text_chars: 100,
      max_display_name_chars: 80,
      max_user_group_members: 5000,
      max_unread_counted: 1000,
      max_seen_reactions: 200,
      max_key_packages_per_device: 200,
      max_key_package_bytes: 16 * 1024,
      max_key_packages_per_upload: 100,
      key_package_min_validity_secs: 42 * 24 * 60 * 60,
      key_package_renewal_window_secs: 56 * 24 * 60 * 60,
      max_mls_payload_bytes: 1024 * 1024,
      max_welcomes_per_commit: 500,
      max_key_bag_bytes: 1024 * 1024,
      scheduled_release_interval_secs: 5,
      max_scheduled_ciphertext_bytes: 64 * 1024,
      scheduled_hold_retention_days: 30,
      max_device_list_bytes: 64 * 1024,
      max_devices_per_user: 20,
      max_pending_attachments_per_user: 20,
      max_attachment_bytes_per_user: 20 * 1024 * 1024 * 1024,
      draft_file_retention_days: 30,
      max_draft_files_per_user: 200,
      max_meeting_mails_per_user_per_hour: 200,
      max_large_mentions_per_user_per_hour: teamcraft_proto::DEFAULT_MAX_LARGE_MENTIONS_PER_USER_PER_HOUR,
    }
  }
}

impl Default for GatewayConfig {
  fn default() -> Self {
    Self {
      heartbeat_interval_secs: 30,
      heartbeat_timeout_secs: 90,
      resume_window_secs: 120,
      resume_buffer_events: 1000,
      resume_buffer_bytes: 16 * 1024 * 1024,
      max_buffered_bytes: 512 * 1024 * 1024,
      identify_timeout_secs: 10,
      connection_max_age_secs: 3600,
      presence_offline_grace_secs: 5,
      max_frame_bytes: 64 * 1024,
      max_client_frames_per_minute: 300,
      client_frame_burst: 60,
      max_sessions_per_device: 4,
      max_sessions_per_user: 32,
      drain_timeout_secs: 10,
    }
  }
}

impl Default for PushConfig {
  fn default() -> Self {
    Self {
      maybe_vapid_private_key: None,
      vapid_subject: "mailto:admin@example.com".into(),
      ttl_secs: 86_400,
      call_ttl_secs: 0,
      dismiss_ttl_secs: 86_400,
      test_ttl_secs: 300,
      meeting_ttl_secs: 600,
      max_retries: 200,
      retry_initial_delay_ms: 2000,
      retry_max_delay_secs: 600,
      retry_workers: 2,
      retry_max_queued_per_device: 200,
      retry_poll_interval_ms: 1000,
      test_interval_secs: 10,
      max_rings_per_minute: 10,
      dismiss_coalesce_ms: 3000,
      scheduled_wake_coalesce_ms: 10_000,
      scheduled_wake_min_interval_secs: 300,
      sync_wake_coalesce_ms: 30_000,
      sync_wake_min_interval_secs: 300,
      background_hand_off_ms: 5000,
      request_timeout_secs: 10,
      max_concurrent_sends: 32,
      max_concurrent_sends_per_user: 4,
      allow_private_endpoints: false,
      apns: ApnsConfig::default(),
      fcm: FcmConfig::default(),
      gateway: PushGatewayConfig::default(),
      unified_push: UnifiedPushConfig::default(),
    }
  }
}

impl Default for ApnsConfig {
  fn default() -> Self {
    Self {
      maybe_key: None,
      maybe_key_path: None,
      maybe_key_id: None,
      maybe_team_id: None,
      maybe_bundle_id: None,
      use_sandbox: false,
      alert_text: "New message".into(),
      maybe_base_url: None,
    }
  }
}

impl Default for UnifiedPushConfig {
  fn default() -> Self {
    Self { is_enabled: true }
  }
}

impl Default for MailTexts {
  /// The English built-in texts. While a field holds its default, the mails use the built-in text
  /// in the organizer's language instead ([`MailTexts::own`]).
  fn default() -> Self {
    Self {
      invitation_subject: "Invitation: {title}".into(),
      invitation_body: String::new(),
      update_subject: "Updated invitation: {title}".into(),
      update_body: "This meeting has been changed.".into(),
      cancellation_subject: "Cancelled: {title}".into(),
      cancellation_body: "This meeting has been cancelled.".into(),
    }
  }
}

impl MailTexts {
  /// The fields an admin wrote themselves: `None` for a field that still holds its default or the
  /// default of an earlier version (those come in the organizer's language instead).
  pub fn own(&self) -> OwnMailTexts<'_> {
    let defaults = Self::default();
    OwnMailTexts {
      invitation_subject: own_text(&self.invitation_subject, &defaults.invitation_subject, &[]),
      invitation_body: own_text(
        &self.invitation_body,
        &defaults.invitation_body,
        &[LEGACY_INVITATION_BODY],
      ),
      update_subject: own_text(
        &self.update_subject,
        &defaults.update_subject,
        &[LEGACY_UPDATE_SUBJECT],
      ),
      update_body: own_text(&self.update_body, &defaults.update_body, &[LEGACY_UPDATE_BODY]),
      cancellation_subject: own_text(&self.cancellation_subject, &defaults.cancellation_subject, &[]),
      cancellation_body: own_text(
        &self.cancellation_body,
        &defaults.cancellation_body,
        &[LEGACY_CANCELLATION_BODY],
      ),
    }
  }
}

/// The default texts of versions before the mails came in the organizer's language: an instance
/// whose settings hold them never changed them.
const LEGACY_INVITATION_BODY: &str =
  "{organizer} invites you to \"{title}\".\n\nStart: {start}\nEnd: {end}\n";
const LEGACY_UPDATE_SUBJECT: &str = "Updated: {title}";
const LEGACY_UPDATE_BODY: &str = "{organizer} changed \"{title}\".\n\nStart: {start}\nEnd: {end}\n";
const LEGACY_CANCELLATION_BODY: &str = "{organizer} cancelled \"{title}\" ({start}).\n";

/// [`MailTexts`] as an admin wrote them; `None` uses the built-in text in the organizer's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnMailTexts<'a> {
  pub invitation_subject: Option<&'a str>,
  pub invitation_body: Option<&'a str>,
  pub update_subject: Option<&'a str>,
  pub update_body: Option<&'a str>,
  pub cancellation_subject: Option<&'a str>,
  pub cancellation_body: Option<&'a str>,
}

fn own_text<'a>(value: &'a str, default: &str, legacy: &[&str]) -> Option<&'a str> {
  let is_default = value.trim() == default.trim() || legacy.contains(&value);
  (!is_default).then_some(value)
}

impl Default for NotificationsConfig {
  fn default() -> Self {
    Self {
      read_receipts_default: true,
      default_level: NotificationLevel::All,
      urgent_repeat_interval_secs: 120,
      urgent_max_pushes: 5,
      urgent_scheduler_interval_secs: 15,
      mobile_push_delay_secs: 120,
      is_desktop_attention_enabled: true,
      is_admins_mention_enabled: true,
      attention_lease_secs: 75,
      desktop_activity_secs: 120,
      max_held_pushes_per_user: 100,
      email_digest: EmailDigestConfig::default(),
    }
  }
}

impl Default for EmailDigestConfig {
  fn default() -> Self {
    Self {
      is_enabled: false,
      default_interval_secs: 3600,
      min_interval_secs: 900,
      grace_secs: 300,
      scheduler_interval_secs: 60,
      subject_one: "1 new mention in TeamCraft".into(),
      subject_many: "{count} new mentions in TeamCraft".into(),
      body_one: "You were mentioned while you were away.\n\nOpen TeamCraft to read it: {url}\n".into(),
      body_many:
        "You were mentioned {count} times while you were away.\n\nOpen TeamCraft to read them: {url}\n".into(),
    }
  }
}

impl Default for RetentionJobConfig {
  fn default() -> Self {
    Self {
      is_enabled: true,
      interval_secs: 3600,
      initial_delay_secs: 60,
      partitions_ahead_months: 3,
    }
  }
}

impl Default for RendezvousConfig {
  fn default() -> Self {
    Self {
      ttl_secs: 300,
      // The linking transfer is one frame holding the whole key bag (up to
      // `limits.max_key_bag_bytes`, base64 in JSON); 16 KiB failed for ordinary accounts.
      max_frame_bytes: 2 * 1024 * 1024,
      max_total_bytes: 3 * 1024 * 1024,
      max_pending_frames: 8,
      max_per_user: 5,
      join_timeout_secs: 10,
    }
  }
}

impl Default for LoggingConfig {
  fn default() -> Self {
    Self {
      filter: "info".into(),
      format: LogFormat::Pretty,
    }
  }
}

fn env_provider() -> Env {
  Env::prefixed(ENV_PREFIX).ignore(&["config"]).split(ENV_NESTING)
}

fn default_join_token_ttl_secs() -> u64 {
  60
}

fn default_probe_ticket_ttl_secs() -> u64 {
  30
}

fn default_probe_tickets_per_device_per_minute() -> u32 {
  6
}

fn default_guest_grace_secs() -> u64 {
  2 * 3600
}

fn default_max_shared_link_guests() -> u32 {
  50
}

fn default_start_ring_lead_secs() -> u64 {
  3600
}

fn default_smtp_port() -> u16 {
  587
}

fn default_smtp_timeout_secs() -> u64 {
  20
}

fn default_max_meeting_invitees() -> usize {
  200
}

fn default_ring_timeout_secs() -> u64 {
  30
}

fn default_roster_grace_secs() -> u64 {
  60
}

fn default_roster_timeout_secs() -> u64 {
  120
}

fn default_sfu_fallback_enabled() -> bool {
  true
}

fn default_max_devices_per_user_per_call() -> usize {
  3
}

fn default_call_idle_secs() -> u64 {
  12 * 3600
}

fn default_region() -> String {
  "us-east-1".into()
}

fn default_true() -> bool {
  true
}

fn default_presign_expiry_secs() -> u64 {
  900
}

fn default_max_attachment_bytes() -> u64 {
  100 * 1024 * 1024
}

fn default_multipart_expiry_secs() -> u64 {
  24 * 60 * 60
}

fn default_max_connections() -> u32 {
  10
}

fn default_acquire_timeout_secs() -> u64 {
  5
}

fn default_startup_wait_secs() -> u64 {
  300
}

fn default_client_id() -> String {
  "teamcraft".into()
}

fn default_server_client() -> String {
  "teamcraft-server".into()
}

fn default_app_scopes() -> Vec<String> {
  vec![
    "openid".into(),
    "profile".into(),
    "email".into(),
    "offline_access".into(),
  ]
}

fn default_algorithms() -> Vec<String> {
  vec!["RS256".into(), "ES256".into(), "EdDSA".into()]
}

fn default_leeway_secs() -> u64 {
  30
}

fn default_jwks_cache_ttl_secs() -> u64 {
  3600
}

fn default_jwks_min_refresh_interval_secs() -> u64 {
  30
}

fn default_http_timeout_secs() -> u64 {
  10
}

#[cfg(test)]
mod call_fallback_url {
  use super::*;

  fn calls(sfu_url: &str) -> CallsConfig {
    CallsConfig {
      sfu_url: sfu_url.into(),
      sfu_fallback_enabled: true,
      maybe_sfu_fallback_url: None,
      issuer: "https://chat.example.com".into(),
      signing_key_path: PathBuf::from("unused.pem"),
      join_token_ttl_secs: 60,
      call_idle_secs: 3600,
      maybe_sfu_registration_token: None,
      ring_timeout_secs: 30,
      maybe_sfu_control_url: None,
      maybe_sfu_certificate_sha256: None,
      roster_grace_secs: 60,
      roster_timeout_secs: 120,
      max_devices_per_user_per_call: 3,
      probe_ticket_ttl_secs: 30,
      probe_tickets_per_device_per_minute: 6,
    }
  }

  #[test]
  fn the_default_is_the_sfus_host_on_443() {
    let url = calls("https://sfu.example.com:3478/call").sfu_fallback_url();
    assert_eq!(url.as_deref(), Some("wss://sfu.example.com/call/ws"));
    let url = calls("https://[2001:db8::1]:3478/call").sfu_fallback_url();
    assert_eq!(url.as_deref(), Some("wss://[2001:db8::1]/call/ws"));
  }

  #[test]
  fn an_explicit_url_wins() {
    let mut config = calls("https://sfu.example.com:3478/call");
    config.maybe_sfu_fallback_url = Some("wss://other.example.com:8443/x".into());
    assert_eq!(
      config.sfu_fallback_url().as_deref(),
      Some("wss://other.example.com:8443/x")
    );
  }

  #[test]
  fn it_can_be_turned_off() {
    let mut config = calls("https://sfu.example.com:3478/call");
    config.sfu_fallback_enabled = false;
    config.maybe_sfu_fallback_url = Some("wss://other.example.com/x".into());
    assert_eq!(config.sfu_fallback_url(), None);
  }

  #[test]
  fn a_self_signed_sfu_offers_no_default() {
    let mut config = calls("https://sfu.example.com:3478/call");
    config.maybe_sfu_certificate_sha256 = Some("ab".repeat(32));
    assert_eq!(config.sfu_fallback_url(), None);
    config.maybe_sfu_fallback_url = Some("ws://127.0.0.1:8082/call/ws".into());
    assert!(config.sfu_fallback_url().is_some());
  }

  #[test]
  fn what_is_no_url_offers_nothing() {
    assert_eq!(calls("not a url").sfu_fallback_url(), None);
  }

  #[test]
  fn the_web_clients_policy_allows_the_fallback() {
    let mut web = WebConfig::default();
    let url = calls("https://sfu.example.com:3478/call")
      .sfu_fallback_url()
      .unwrap();
    web.allow_connections_to(&[&url]);
    assert!(web.connect_origins.contains(&"wss://sfu.example.com".to_owned()));
  }
}

#[cfg(test)]
mod tests {
  use std::net::SocketAddr;

  use secrecy::ExposeSecret;

  use super::*;

  #[test]
  fn a_public_origin_must_be_an_origin() {
    let with = |origin: &str| SecurityConfig {
      public_origins: vec![origin.to_owned()],
      ..SecurityConfig::default()
    };
    assert!(SecurityConfig::default().validate().is_ok());
    assert!(LimitsConfig::default().validate().is_ok());
    for days in [0, MAX_DRAFT_FILE_RETENTION_DAYS + 1] {
      let limits = LimitsConfig {
        draft_file_retention_days: days,
        ..LimitsConfig::default()
      };
      assert!(limits.validate().is_err(), "{days} days");
    }
    assert!(with("https://chat.example.com:8443").validate().is_ok());
    assert!(with("chat.example.com").validate().is_err());
    assert!(with("https://chat.example.com/app").validate().is_err());
  }

  #[test]
  fn poll_limits_stay_within_what_receivers_count() {
    assert_eq!(
      LimitsConfig::default().poll_limits(),
      teamcraft_proto::PollLimits::default()
    );
    let cases = [
      LimitsConfig {
        max_poll_options: 1,
        ..LimitsConfig::default()
      },
      LimitsConfig {
        max_poll_options: 33,
        ..LimitsConfig::default()
      },
      LimitsConfig {
        max_poll_question_chars: 1_001,
        ..LimitsConfig::default()
      },
      LimitsConfig {
        max_poll_option_chars: 0,
        ..LimitsConfig::default()
      },
      LimitsConfig {
        max_poll_open_days: 0,
        ..LimitsConfig::default()
      },
    ];
    for limits in cases {
      assert!(limits.validate().is_err(), "{limits:?}");
    }
  }

  #[test]
  fn storage_client_url_follows_the_addressing_style() {
    let toml = |path_style: bool| {
      format!(
        "endpoint = \"https://objects.example.com\"\nbucket = \"chat-assets\"\n\
         access_key = \"k\"\nsecret_key = \"s\"\npath_style = {path_style}\n"
      )
    };
    let path: StorageConfig = Figment::new()
      .merge(Toml::string(&toml(true)))
      .extract()
      .expect("storage config");
    assert_eq!(path.client_url(), "https://objects.example.com");
    let hosted: StorageConfig = Figment::new()
      .merge(Toml::string(&toml(false)))
      .extract()
      .expect("storage config");
    assert_eq!(hosted.client_url(), "https://chat-assets.objects.example.com/");
  }

  #[test]
  fn the_web_policy_allows_only_the_origins_the_app_needs() {
    let mut web = WebConfig::default();
    let policy = web.resolved_content_security_policy();
    assert!(policy.contains("connect-src 'self';"), "{policy}");
    assert!(!policy.contains("https:") && !policy.contains("wss:"), "{policy}");

    web.allow_connections_to(&[
      "https://auth.example.com/realms/company",
      "https://sfu.example.com:4433/call",
      "http://storage.example.com:3900",
      "https://auth.example.com/other-path",
      "not a url",
    ]);
    let policy = web.resolved_content_security_policy();
    assert!(
      policy.contains(
        "connect-src 'self' https://auth.example.com https://sfu.example.com:4433 http://storage.example.com:3900;"
      ),
      "{policy}"
    );
    assert!(web.validate().is_ok());
  }

  #[test]
  fn a_broken_web_policy_is_refused_at_startup() {
    let with_policy = |policy: &str| WebConfig {
      content_security_policy: policy.into(),
      ..WebConfig::default()
    };
    assert!(
      with_policy("default-src 'self'\nscript-src *")
        .validate()
        .is_err(),
      "a newline"
    );
    assert!(with_policy("  ").validate().is_err());
    let with_origins = |origins: &[&str]| WebConfig {
      connect_origins: origins.iter().map(|o| (*o).to_owned()).collect(),
      ..WebConfig::default()
    };
    assert!(with_origins(&["https://ok.example.com", "*"]).validate().is_err());
    assert!(
      with_origins(&["https://a.example.com; script-src *"])
        .validate()
        .is_err()
    );
    assert!(
      with_origins(&["https://ok.example.com", "wss://ok.example.com"])
        .validate()
        .is_ok()
    );
    // A policy written out without the placeholder is used as written.
    assert_eq!(
      with_policy("default-src 'none'").resolved_content_security_policy(),
      "default-src 'none'"
    );
  }

  const MINIMAL: &str = r#"
    [database]
    url = "postgres://u:p@localhost/db"
    [oidc]
    issuer = "https://auth.example.com/realms/company"
  "#;

  #[test]
  fn minimal_config_gets_documented_defaults() {
    let config = Config::from_toml(MINIMAL).unwrap();
    assert_eq!(
      config.server.listen_addr,
      "[::]:8080".parse::<SocketAddr>().unwrap()
    );
    assert_eq!(config.oidc.client_id, "teamcraft");
    assert_eq!(config.oidc.roles.guest, "guest");
    assert_eq!(config.database.max_connections, 10);
    assert_eq!(config.logging.format, LogFormat::Pretty);
    assert!(config.oidc.maybe_jwks_uri.is_none());
  }

  #[test]
  fn a_linking_frame_holds_the_largest_key_bag() {
    let max_key_bag = LimitsConfig::default().max_key_bag_bytes;
    // Base64 in a JSON payload, plus the wrapped backup keys and the channel's sealing.
    let transfer = max_key_bag * 4 / 3 + 64 * 1024;
    let rendezvous = RendezvousConfig::default();
    assert!(rendezvous.max_frame_bytes >= transfer);
    assert!(rendezvous.max_total_bytes >= transfer + 64 * 1024);
  }

  #[test]
  fn a_roles_claim_people_choose_is_refused() {
    let with = |claim: &str| {
      let mut config = Config::from_toml(MINIMAL).unwrap();
      config.oidc.maybe_roles_claim = Some(claim.into());
      config.oidc.validate()
    };
    for claim in ["name", "preferred_username", "email", "sub", "nickname", " ", ""] {
      assert!(with(claim).is_err(), "{claim:?}");
    }
    assert!(with("groups").is_ok());
    assert!(Config::from_toml(MINIMAL).unwrap().oidc.validate().is_ok());
  }

  #[test]
  fn demo_instance_file_parses_without_keycloak() {
    let text = include_str!("../../../dev/demo/teamcraft.demo.toml");
    let config = Config::from_toml(text).unwrap();
    assert_eq!(config.oidc.maybe_roles_claim.as_deref(), Some("groups"));
    assert!(config.oidc.validate().is_ok());
    assert_eq!(config.oidc.roles.owner, "teamcraft-owner");
    assert!(config.oidc.app_scopes.iter().any(|scope| scope == "groups"));
    assert!(!config.oidc.sync.is_requested());
    assert!(config.oidc.sync.maybe_client_secret.is_none());
  }

  #[test]
  fn example_file_parses_and_matches_the_defaults() {
    let text = include_str!("../../../teamcraft.example.toml");
    let config = Config::from_toml(text).unwrap();
    assert_eq!(
      config.dependencies,
      crate::dependencies::DependenciesConfig::default()
    );
    assert_eq!(config.limits.max_page_size, LimitsConfig::default().max_page_size);
    assert_eq!(
      config.gateway.resume_buffer_events,
      GatewayConfig::default().resume_buffer_events
    );
    assert_eq!(
      config.gateway.max_frame_bytes,
      GatewayConfig::default().max_frame_bytes
    );
    assert_eq!(
      config.policy.effective_guests_dm_start(),
      PolicyConfig::default().effective_guests_dm_start()
    );
    assert_eq!(
      config.rendezvous.max_total_bytes,
      RendezvousConfig::default().max_total_bytes
    );
    assert_eq!(
      config.rendezvous.max_frame_bytes,
      RendezvousConfig::default().max_frame_bytes
    );
    assert_eq!(config.server.listen_addr, ServerConfig::default().listen_addr);
  }

  #[test]
  fn listen_addr_accepts_both_families() {
    let v6 = format!("{MINIMAL}\n[server]\nlisten_addr = \"[::1]:9000\"\n");
    assert!(Config::from_toml(&v6).unwrap().server.listen_addr.is_ipv6());
    let v4 = format!("{MINIMAL}\n[server]\nlisten_addr = \"127.0.0.1:9000\"\n");
    assert!(Config::from_toml(&v4).unwrap().server.listen_addr.is_ipv4());
  }

  #[test]
  fn role_names_and_client_are_configurable() {
    let text = format!("{MINIMAL}\n[oidc.roles]\nguest = \"external\"\n");
    let config = Config::from_toml(&text).unwrap();
    assert_eq!(config.oidc.roles.guest, "external");
    assert_eq!(config.oidc.roles.owner, "owner");
  }

  #[test]
  fn missing_required_values_are_rejected() {
    assert!(Config::from_toml("[oidc]\nissuer = \"https://auth.example.com\"").is_err());
    assert!(Config::from_toml("[database]\nurl = \"postgres://x\"").is_err());
  }

  #[test]
  fn unknown_keys_are_rejected() {
    let text = format!("{MINIMAL}\n[server]\nlisten_adress = \"0.0.0.0:1\"\n");
    assert!(Config::from_toml(&text).is_err());
  }

  #[test]
  #[allow(clippy::result_large_err)] // figment::Jail closure signature is fixed by the library
  fn environment_overrides_file_values() {
    figment::Jail::expect_with(|jail| {
      jail.create_file("teamcraft.toml", MINIMAL)?;
      jail.set_env("TEAMCRAFT_OIDC__ISSUER", "https://other.example.com/realms/x");
      jail.set_env("TEAMCRAFT_OIDC__ROLES__GUEST", "external");
      jail.set_env("TEAMCRAFT_SERVER__WORKER_ID", "7");
      jail.set_env("TEAMCRAFT_CONFIG", "ignored.toml");

      let config = Config::load(Some(Path::new("teamcraft.toml"))).map_err(|e| e.to_string())?;
      assert_eq!(config.oidc.issuer, "https://other.example.com/realms/x");
      assert_eq!(config.oidc.roles.guest, "external");
      assert_eq!(config.server.worker_id, 7);
      assert_eq!(config.database.url.expose_secret(), "postgres://u:p@localhost/db");
      Ok(())
    });
  }

  #[test]
  fn missing_config_file_is_an_error() {
    assert!(matches!(
      Config::load(Some(Path::new("/nonexistent/teamcraft.toml"))),
      Err(ConfigError::MissingFile(_))
    ));
  }
}
