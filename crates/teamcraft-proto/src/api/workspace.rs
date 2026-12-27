//! The signed workspace policy and admin roster (admin.md §2.3, e2ee.md §11).
//!
//! Both are append-only logs. Owners' clients sign each entry; the server checks ordering and the
//! parts of the policy it has to enforce (retention), stores the bytes verbatim and serves them.
//! Clients verify the signatures and refuse to follow entries that are not signed by an owner.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{
  AvatarSource, Base64Bytes, DeviceId, HistoryPolicy, NotetakerPolicy, OrgBackgroundId,
  ScreenShareResolution, UnixMillis,
};

wire_enum! {
  /// Which log an entry belongs to.
  pub enum WorkspaceLogKind {
    Roster => "roster",
    Policy => "policy",
  }
}

wire_enum! {
  /// May admins add themselves to private channels (admin.md §2.4)? Enforced by member clients.
  pub enum AdminSelfJoin {
    /// Allowed; members see an admin-badged system message.
    Visible => "visible",
    OwnerApproval => "owner_approval",
    Disabled => "disabled",
  }
}

wire_enum! {
  /// How the link preview domain list is applied by sending and receiving clients.
  pub enum LinkPreviewMode {
    Off => "off",
    AllowList => "allow_list",
    BlockList => "block_list",
  }
}

wire_enum! {
  /// Compliance archive (e2ee.md §11, data-export.md §4.1). The server refuses `on` until member
  /// apps add the archive to covered conversations (issue #2134); legal holds work without it.
  pub enum ComplianceArchiveMode {
    Off => "off",
    /// The vault node named in `archive` receives every covered conversation.
    On => "on",
  }
}

/// Organization recovery settings (e2ee.md §6.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OrgRecoveryPolicy {
  pub is_enabled_for_members: bool,
  pub is_enabled_for_guests: bool,
  /// Admins that must approve a recovery (2 by default). Read it with [`Self::approvals`].
  pub admins_required: u8,
}

impl OrgRecoveryPolicy {
  /// How many admins must approve: never fewer than two, whatever an older policy says.
  pub fn approvals(&self) -> u8 {
    self.admins_required.max(2)
  }
}

/// How long messages are kept. `None` means unlimited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RetentionSetting {
  #[serde(rename = "max_age_days", default, skip_serializing_if = "Option::is_none")]
  pub maybe_max_age_days: Option<u32>,
  #[serde(rename = "max_messages", default, skip_serializing_if = "Option::is_none")]
  pub maybe_max_messages: Option<u64>,
}

/// Instance-wide retention: defaults for channels without their own setting and the limits channel
/// owners must stay within.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RetentionPolicy {
  #[serde(default)]
  pub default: RetentionSetting,
  /// Owners may keep messages at most this long / this many; unlimited values are then not allowed.
  #[serde(default)]
  pub limit: RetentionSetting,
  /// Pinned messages survive retention.
  pub keep_pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LinkPreviewPolicy {
  pub mode: LinkPreviewMode,
  #[serde(default)]
  pub domains: Vec<String>,
}

/// The `compliance_archive` group (e2ee.md §11, data-export.md §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ComplianceArchivePolicy {
  pub mode: ComplianceArchiveMode,
  /// Conversations under legal hold (data-export.md §4.2): kept on the server whatever retention,
  /// the inactivity policy, a deletion or a member's deletion of their own message would do, and
  /// shown as held to their members.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub legal_holds: Vec<crate::LegalHold>,
  /// People under legal hold (issue #2135): every conversation they are in is held as if it were
  /// listed in `legal_holds`. Owner apps before this re-sign the policy without it.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub person_holds: Vec<crate::PersonLegalHold>,
  /// The archive account the owners pinned (issue #2134); may be named before archiving is on.
  #[serde(rename = "archive", default, skip_serializing_if = "Option::is_none")]
  pub maybe_archive: Option<crate::ArchiveAccount>,
  /// Which conversations the archive covers while `mode` is `on`.
  #[serde(default, skip_serializing_if = "is_default_coverage")]
  pub covers: crate::ArchiveCoverage,
  /// How exports from the archive are approved.
  #[serde(default, skip_serializing_if = "crate::ExportPolicy::is_default")]
  pub exports: crate::ExportPolicy,
  /// How long the vault keeps its copy, in days, on top of the workspace retention; unlimited when
  /// absent. A legal hold suspends it on the vault too.
  #[serde(
    rename = "archive_retention_days",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_archive_retention_days: Option<u32>,
}

fn is_default_coverage(covers: &crate::ArchiveCoverage) -> bool {
  *covers == crate::ArchiveCoverage::default()
}

impl ComplianceArchivePolicy {
  /// The hold on `conversation` itself, if the policy places one. Whether a person's hold covers it
  /// is [`Self::hold_covering`].
  pub fn legal_hold(&self, conversation: crate::ConversationId) -> Option<&crate::LegalHold> {
    crate::legal_hold_of(&self.legal_holds, conversation)
  }

  /// The hold that keeps `conversation`, its own or a held person's ([`crate::hold_covering`]).
  pub fn hold_covering(
    &self,
    conversation: crate::ConversationId,
    kind: &crate::ConversationKind,
    participants: &[crate::UserId],
  ) -> Option<crate::LegalHold> {
    crate::hold_covering(
      &self.legal_holds,
      &self.person_holds,
      conversation,
      kind,
      participants,
    )
  }

  /// Checks both lists of holds ([`crate::check_legal_holds`]).
  pub fn check_holds(&self) -> Result<(), crate::LegalHoldError> {
    crate::check_legal_holds(&self.legal_holds, &self.person_holds)
  }

  /// Checks the archive settings ([`crate::check_archive_settings`]).
  pub fn check_archive(&self) -> Result<(), crate::ComplianceArchiveError> {
    crate::check_archive_settings(
      &self.mode,
      self.maybe_archive.as_ref(),
      &self.covers,
      &self.exports,
      self.maybe_archive_retention_days,
    )
  }

  /// The archive that receives a conversation of `kind` in `maybe_space`, if archiving is on and
  /// covers it. An unknown mode counts as on when an archive is named: a newer owner app's mode is
  /// read as archiving, so no member is left without the banner.
  pub fn archive_covering(
    &self,
    kind: &crate::ConversationKind,
    maybe_space: Option<crate::SpaceId>,
  ) -> Option<&crate::ArchiveAccount> {
    let archive = self.maybe_archive.as_ref()?;
    let is_on = match self.mode {
      ComplianceArchiveMode::On | ComplianceArchiveMode::Unknown(_) => true,
      ComplianceArchiveMode::Off => false,
    };
    (is_on && self.covers.covers(kind, maybe_space)).then_some(archive)
  }
}

wire_enum! {
  /// How display names are shown to others. The server applies it in user responses.
  pub enum DisplayNameFormat {
    /// As the identity provider delivers it.
    AsProvided => "as_provided",
    /// "Ada Lovelace" from "Lovelace, Ada" or "Ada Lovelace".
    FirstLast => "first_last",
    /// "Lovelace, Ada".
    LastFirst => "last_first",
    /// The username only.
    Username => "username",
  }
}

/// Session limits the server enforces (PLAN.md §11). Absent limits mean none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SessionPolicy {
  /// A session ends this long after sign-in, whatever the user does.
  #[serde(rename = "max_age_hours", default, skip_serializing_if = "Option::is_none")]
  pub maybe_max_age_hours: Option<u32>,
  /// A session ends after this long without a request.
  #[serde(
    rename = "idle_timeout_minutes",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_idle_timeout_minutes: Option<u32>,
  /// Sign-ins without a second factor are refused: local accounts need a TOTP code, identity
  /// provider tokens need an `amr` claim of a second factor (or an `acr` of at least two factors).
  #[serde(default)]
  pub requires_mfa: bool,
}

/// A status admins offer: people pick it with one click.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StatusPreset {
  #[serde(rename = "emoji", default, skip_serializing_if = "Option::is_none")]
  pub maybe_emoji: Option<String>,
  pub text: String,
  /// The status ends by itself after this long, if the person sets no end.
  #[serde(rename = "duration_minutes", default, skip_serializing_if = "Option::is_none")]
  pub maybe_duration_minutes: Option<u32>,
}

wire_enum! {
  /// What people may put behind themselves in calls (admin.md §3.5). Enforced by member clients.
  pub enum CallBackgroundMode {
    /// Organization backgrounds are offered next to the presets and people's own pictures.
    Free => "free",
    /// Only organization backgrounds, blur or nothing.
    OrgOnly => "org_only",
    /// The camera always shows an organization background; people pick which.
    Required => "required",
  }
}

/// A background picture an admin uploaded for the organization. The owner-signed policy carries
/// its hash, so clients detect a server that swaps the picture (e2ee.md §8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OrgBackground {
  pub id: OrgBackgroundId,
  pub name: String,
  /// SHA-256 of the stored picture (a JPEG).
  pub sha256: Base64Bytes,
  pub size_bytes: u64,
}

/// Organization call backgrounds and how they are enforced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CallBackgroundPolicy {
  pub mode: CallBackgroundMode,
  /// In the order pickers show them.
  #[serde(default)]
  pub images: Vec<OrgBackground>,
  /// Preselected (and used when a required background isn't chosen yet); one of `images`.
  #[serde(rename = "default_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_default: Option<OrgBackgroundId>,
  /// Guests choose freely whatever the mode.
  pub guests_exempt: bool,
}

impl Default for CallBackgroundPolicy {
  fn default() -> Self {
    Self {
      mode: CallBackgroundMode::Free,
      images: Vec::new(),
      maybe_default: None,
      guests_exempt: true,
    }
  }
}

/// The shortest away timeout a workspace may set: a real buffer before somebody shows as away.
/// Stored policies with less are applied as this.
pub const MIN_AWAY_TIMEOUT_MINUTES: u32 = 5;
/// The away timeout of a new workspace.
pub const DEFAULT_AWAY_TIMEOUT_MINUTES: u32 = 15;

/// Which presence features exist (PLAN.md §4, §11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PresencePolicy {
  /// Statuses of any kind: custom ones and the derived "in a meeting" / "in a call". Off shows
  /// presence only.
  pub statuses_enabled: bool,
  /// People may write their own status. Off leaves them the presets.
  pub custom_status_enabled: bool,
  /// A device that reported itself active but has been silent this long counts as idle (clients
  /// repeat the active report while the user works). At least [`MIN_AWAY_TIMEOUT_MINUTES`];
  /// [`DEFAULT_AWAY_TIMEOUT_MINUTES`] for a new workspace. Absent: devices decide.
  #[serde(
    rename = "away_timeout_minutes",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_away_timeout_minutes: Option<u32>,
  #[serde(default)]
  pub presets: Vec<StatusPreset>,
  /// People's "last seen" time is shown to others (each person can still hide theirs). Off shows
  /// it to nobody.
  #[serde(default = "is_last_seen_enabled_by_default")]
  pub is_last_seen_enabled: bool,
}

fn is_last_seen_enabled_by_default() -> bool {
  true
}

impl PresencePolicy {
  /// The away timeout to apply: the stored one, never below the minimum (older policies may hold
  /// less).
  pub fn effective_away_timeout_minutes(&self) -> Option<u32> {
    self
      .maybe_away_timeout_minutes
      .map(|minutes| minutes.max(MIN_AWAY_TIMEOUT_MINUTES))
  }
}

impl Default for PresencePolicy {
  fn default() -> Self {
    Self {
      statuses_enabled: true,
      custom_status_enabled: true,
      maybe_away_timeout_minutes: Some(DEFAULT_AWAY_TIMEOUT_MINUTES),
      presets: Vec::new(),
      is_last_seen_enabled: true,
    }
  }
}

/// What the directory shows about people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DirectoryPolicy {
  pub display_name_format: DisplayNameFormat,
  /// Show the full name; off shows only the username (when there is one).
  pub shows_full_name: bool,
  /// Show e-mail addresses to members in directory lookups (guests never see them).
  pub shows_email: bool,
  /// Members may replace the name from the identity provider with their own (issue #408). Existing
  /// overrides stay until their owner clears them. Allowed when the policy predates the setting.
  #[serde(default = "default_true")]
  pub allow_display_name_override: bool,
  /// Where people's pictures come from (issue #2071). Absent from older policies: people upload
  /// their own.
  #[serde(default)]
  pub avatar_source: AvatarSource,
  /// With pictures from the identity provider: people may still set their own, which then shows
  /// instead. Without a provider picture people always may. Absent from older policies: no.
  #[serde(default)]
  pub allow_avatar_override: bool,
}

fn default_true() -> bool {
  true
}

impl Default for DirectoryPolicy {
  fn default() -> Self {
    Self {
      display_name_format: DisplayNameFormat::AsProvided,
      shows_full_name: true,
      shows_email: false,
      allow_display_name_override: true,
      avatar_source: AvatarSource::User,
      allow_avatar_override: false,
    }
  }
}

wire_enum! {
  /// What a push notification shows on the lock screen. Applied by the receiving device when it opens
  /// the sealed wake-up payload, so the push service never sees more than "something arrived".
  pub enum PushContentMode {
    /// "New message" only.
    Generic => "generic",
    /// The sender and the conversation, not the text.
    Sender => "sender",
    /// Sender, conversation and the beginning of the text.
    Full => "full",
  }
}

/// The one reading of the policy: every notification asks these two, on every platform. A mode this
/// version doesn't know counts as the strictest.
impl PushContentMode {
  /// People, conversations and titles may show.
  pub fn shows_names(&self) -> bool {
    match self {
      Self::Full | Self::Sender => true,
      Self::Generic | Self::Unknown(_) => false,
    }
  }

  /// What was written, and everything else beyond the names, may show.
  pub fn shows_text(&self) -> bool {
    match self {
      Self::Full => true,
      Self::Sender | Self::Generic | Self::Unknown(_) => false,
    }
  }

  /// Whether something `other` allowed may not show under this mode.
  pub fn is_stricter_than(&self, other: &Self) -> bool {
    (self.shows_names(), self.shows_text()) < (other.shows_names(), other.shows_text())
  }
}

/// Days before a guest's expiry that notices go out unless the policy says otherwise (issue #212).
pub const DEFAULT_GUEST_NOTICE_DAYS: [u32; 2] = [14, 3];
/// How far a sponsor may extend their guest unless the policy says otherwise (issue #212): room for
/// "90 days more" from the longest default notice.
pub const DEFAULT_SPONSOR_EXTENSION_DAYS: u32 = 120;

/// Guest rules the server enforces (PLAN.md §12).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GuestPolicy {
  /// If not empty, guests need an e-mail address of one of these domains (or a subdomain): they
  /// can't be invited, added to meetings or sign in otherwise. Lower case, without `@`. The
  /// server's own `[guests] allowed_email_domains` applies in addition.
  #[serde(default)]
  pub allowed_email_domains: Vec<String>,
  /// Guests without an explicit expiry expire after this many days; `0` never. Absent: the server
  /// file decides.
  #[serde(
    rename = "default_expiry_days",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_default_expiry_days: Option<u32>,
  /// Days before a guest's expiry that the guest, their sponsor and the space's admins get a
  /// notice; empty: none. Absent: [`DEFAULT_GUEST_NOTICE_DAYS`].
  #[serde(
    rename = "expiry_notice_days",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_expiry_notice_days: Option<Vec<u32>>,
  /// How many days from now a sponsor who isn't an admin may extend their guest to; `0`: not at
  /// all. Absent: [`DEFAULT_SPONSOR_EXTENSION_DAYS`]. Admins aren't limited.
  #[serde(
    rename = "sponsor_extension_days",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_sponsor_extension_days: Option<u32>,
  /// Whom a guest may start a direct message with. Absent: the older
  /// `dm_only_with_shared_conversations` decides, and without it the server file.
  #[serde(rename = "dm_start", default, skip_serializing_if = "Option::is_none")]
  pub maybe_dm_start: Option<GuestDmStart>,
  /// The 1.0.9 form of `dm_start` (`true`: [`GuestDmStart::Shared`], `false`: [`GuestDmStart::Anyone`]).
  /// Still read from policies signed before `dm_start` existed, and written next to it as the
  /// closest value (`nobody` as `true`) so older servers and clients stay on the safe side.
  #[serde(
    rename = "dm_only_with_shared_conversations",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_dm_only_with_shared_conversations: Option<bool>,
  /// Deactivate a local guest account this many days after it belongs to no space any more (its
  /// memberships expired or were removed); reversible, the account is not deleted. Absent: never,
  /// the account stays until an admin acts (admin.md §3.2.2).
  #[serde(
    rename = "deactivate_accounts_after_days",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_deactivate_accounts_after_days: Option<u32>,
}

impl GuestPolicy {
  /// The notice lead times in force, in days.
  pub fn effective_notice_days(&self) -> Vec<u32> {
    self
      .maybe_expiry_notice_days
      .clone()
      .unwrap_or_else(|| DEFAULT_GUEST_NOTICE_DAYS.to_vec())
  }

  /// How far a sponsor may extend their guest, in days from now.
  pub fn effective_sponsor_extension_days(&self) -> u32 {
    self
      .maybe_sponsor_extension_days
      .unwrap_or(DEFAULT_SPONSOR_EXTENSION_DAYS)
  }

  /// What guests may start: the explicit setting, else the 1.0.9 flag, else the server file's
  /// default. An unknown (newer) value counts as [`GuestDmStart::Nobody`], the strictest.
  pub fn effective_dm_start(&self, server_default: GuestDmStart) -> GuestDmStart {
    match (&self.maybe_dm_start, self.maybe_dm_only_with_shared_conversations) {
      (Some(GuestDmStart::Unknown(_)), _) => GuestDmStart::Nobody,
      (Some(explicit), _) => explicit.clone(),
      (None, Some(is_shared_only)) => GuestDmStart::from_shared_only_flag(is_shared_only),
      (None, None) => server_default,
    }
  }

  /// Sets `dm_start` and the 1.0.9 flag next to it; `None` clears both (the server file decides).
  pub fn set_dm_start(&mut self, maybe_start: Option<GuestDmStart>) {
    self.maybe_dm_only_with_shared_conversations =
      maybe_start.as_ref().map(|start| *start != GuestDmStart::Anyone);
    self.maybe_dm_start = maybe_start;
  }
}

wire_enum! {
  /// Whom a guest may start a direct or group conversation with. Members, admins and owners may
  /// always start one with a guest; and a guest can always read and answer in a conversation
  /// somebody else started with them (PLAN.md §12).
  pub enum GuestDmStart {
    /// Nobody: a guest only answers.
    Nobody => "nobody",
    /// People the guest already shares a conversation with.
    Shared => "shared",
    /// Any person the guest can find.
    Anyone => "anyone",
  }
}

impl GuestDmStart {
  /// What the server file and its default give when neither the policy nor the old flag says.
  pub const DEFAULT: Self = Self::Nobody;

  /// The 1.0.9 setting `dm_only_with_shared_conversations`.
  pub fn from_shared_only_flag(is_shared_only: bool) -> Self {
    if is_shared_only {
      Self::Shared
    } else {
      Self::Anyone
    }
  }

  /// Whether a guest may start a conversation with a person, given whether they already share a
  /// conversation with that person.
  pub fn allows(&self, shares_conversation: bool) -> bool {
    match self {
      Self::Anyone => true,
      Self::Shared => shares_conversation,
      Self::Nobody | Self::Unknown(_) => false,
    }
  }
}

impl Default for GuestDmStart {
  fn default() -> Self {
    Self::DEFAULT
  }
}

/// Rules for accounts that live in TeamCraft instead of the identity provider.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PasswordPolicy {
  /// Shortest password; absent: the server file decides.
  #[serde(rename = "min_chars", default, skip_serializing_if = "Option::is_none")]
  pub maybe_min_chars: Option<u32>,
}

/// What a notification may show (the receiving device applies it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NotificationDefaults {
  pub push_content: PushContentMode,
}

impl Default for NotificationDefaults {
  fn default() -> Self {
    Self {
      // Today's behaviour; admins who want less on lock screens lower it.
      push_content: PushContentMode::Full,
    }
  }
}

/// Threads (PLAN.md §3): admin options for the threaded view and the auto-follow default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ThreadPolicy {
  /// Off: the workspace is flat, the server refuses messages that reply in a thread. Existing
  /// threads stay readable.
  pub is_threaded_view_enabled: bool,
  /// Whether people who never chose follow the threads where they are mentioned.
  pub auto_follows_mentioned_threads: bool,
}

impl Default for ThreadPolicy {
  fn default() -> Self {
    Self {
      is_threaded_view_enabled: true,
      auto_follows_mentioned_threads: true,
    }
  }
}

wire_enum! {
  /// Whether desktop apps of the workspace update themselves (docs/updates.md §4.4).
  pub enum ClientUpdateMode {
    /// Devices follow their own preference (automatic, notify only, off).
    Allowed => "allowed",
    /// No self-updates: IT deploys new versions. deb/rpm/Flatpak installs are unaffected.
    Disabled => "disabled",
  }
}

wire_enum! {
  /// Which releases desktop apps update to.
  pub enum UpdateChannel {
    Stable => "stable",
    /// Release candidates and betas, and stable releases when they are newer.
    Prerelease => "prerelease",
  }
}

/// How desktop apps update (docs/updates.md §4.4). Clients enforce it; it is owner-signed like the
/// rest of the policy, so a server can't switch updates off or redirect them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ClientUpdatePolicy {
  pub mode: ClientUpdateMode,
  pub channel: UpdateChannel,
  /// Only this version is installed (`1.2.3` or `1.2.3-rc.1`), and only when it is newer.
  #[serde(rename = "pinned_version", default, skip_serializing_if = "Option::is_none")]
  pub maybe_pinned_version: Option<String>,
  /// Clients older than this ask their user to update.
  #[serde(rename = "minimum_version", default, skip_serializing_if = "Option::is_none")]
  pub maybe_minimum_version: Option<String>,
  /// An https mirror of the update manifest (`latest.json`) that replaces the channel URLs.
  #[serde(rename = "feed_url", default, skip_serializing_if = "Option::is_none")]
  pub maybe_feed_url: Option<String>,
}

impl Default for ClientUpdatePolicy {
  fn default() -> Self {
    Self {
      mode: ClientUpdateMode::Allowed,
      channel: UpdateChannel::Stable,
      maybe_pinned_version: None,
      maybe_minimum_version: None,
      maybe_feed_url: None,
    }
  }
}

/// How members may protect their key backup (e2ee.md §6.5.8). Clients apply what the owners signed;
/// the server refuses new passphrases for members as a sanity check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecoveryPolicy {
  /// Whether members may still set or change a recovery passphrase instead of a recovery kit.
  /// Existing passphrases keep opening the backup either way.
  pub is_passphrase_allowed: bool,
}

impl Default for RecoveryPolicy {
  fn default() -> Self {
    // Today's behaviour for workspaces whose policy predates the setting.
    Self {
      is_passphrase_allowed: true,
    }
  }
}

/// How sharp screen shares may be (#565). Clients apply it: a share asked for at a higher
/// resolution than the policy allows is sent at the allowed one. Not a security boundary (the
/// SFU doesn't check it); it keeps the bandwidth of shares within what the workspace wants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScreenSharePolicy {
  /// The largest picture people may share their screen at: `uhd` lets them pick 4K for a share,
  /// `standard` keeps every share at up to 1440p.
  pub max_resolution: ScreenShareResolution,
}

impl Default for ScreenSharePolicy {
  fn default() -> Self {
    // 4K is offered: each share still starts at the standard size unless its sharer picks 4K.
    Self {
      max_resolution: ScreenShareResolution::Uhd,
    }
  }
}

/// Who receives "Report a problem" reports (docs/bug-reports.md). Signed, so a hostile server
/// can't redirect reports to an account of its choosing. Clients apply it when they deliver a
/// report: it goes as an encrypted group DM to these people.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct BugReportPolicy {
  /// The people reports go to. Empty (the default) means the owners and admins of the verified
  /// roster, so a new workspace needs no setup.
  #[serde(default)]
  pub recipients: Vec<crate::UserId>,
}

wire_enum! {
  /// Whether owners' and admins' apps take leavers out of the encryption groups on their own.
  pub enum LeaverRemovalMode {
    /// After the grace, with nobody asked (docs/provisioning.md §3).
    Automatic => "automatic",
    /// The console lists leavers; an admin removes them by hand.
    Manual => "manual",
  }
}

/// The grace of a new workspace before a leaver is removed, in minutes.
pub const DEFAULT_LEAVER_GRACE_MINUTES: u32 = 60;
/// The longest grace a workspace may set: 30 days.
pub const MAX_LEAVER_GRACE_MINUTES: u32 = 43_200;
/// How many leavers one device removes on its own per 24 hours in a new workspace.
pub const DEFAULT_LEAVER_MAX_PER_DAY: u32 = 10;
wire_enum! {
  /// The instance rule for CalDAV access to calendars (docs/calendar.md §5.1, D3). An app that
  /// doesn't know the value treats it as `forbidden`. `allowed` when absent.
  #[derive(Default)]
  pub enum CalendarCaldavPolicy {
    /// No calendar may be made server-readable.
    Forbidden => "forbidden",
    /// Personal and team calendars may be, each by its own signed decision.
    #[default]
    Allowed => "allowed",
    /// Only team calendars may be.
    TeamCalendarsOnly => "team_calendars_only",
  }
}

wire_enum! {
  /// Whether members' busy times (start, end, no title) are published to colleagues for
  /// scheduling (docs/calendar.md §6.3, D7). An app that doesn't know the value publishes nothing.
  /// `published` when absent.
  #[derive(Default)]
  pub enum CalendarFreeBusyPolicy {
    #[default]
    Published => "published",
    Off => "off",
  }
}

wire_enum! {
  /// Whether the server may send e-mail reminders of calendar entries (docs/calendar.md §8.2). With
  /// it off the apps don't offer e-mail reminders and the server refuses and drops registrations.
  /// An app that doesn't know the value offers none. `allowed` when absent.
  #[derive(Default)]
  pub enum CalendarEmailReminderPolicy {
    #[default]
    Allowed => "allowed",
    Off => "off",
  }
}

/// How long calendar entries are kept after they ended (docs/calendar.md §9.2): the devices of a
/// calendar's owner or managers delete older ones with signed tombstones. Kept for good when
/// absent; the message retention never touches calendars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarRetentionPolicy {
  /// Entries that ended more than this many months ago go; `None` keeps everything. 1 to
  /// [`crate::MAX_CALENDAR_RETENTION_MONTHS`].
  #[serde(rename = "months", default, skip_serializing_if = "Option::is_none")]
  pub maybe_months: Option<u32>,
}

impl CalendarRetentionPolicy {
  /// Whether the months are in their allowed range.
  pub fn is_valid(&self) -> bool {
    self
      .maybe_months
      .is_none_or(|months| (1..=crate::MAX_CALENDAR_RETENTION_MONTHS).contains(&months))
  }
}

/// The most a workspace may let one device remove on its own per 24 hours.
pub const MAX_LEAVER_MAX_PER_DAY: u32 = 1_000;

/// How leavers, people the identity provider deactivated, leave the encryption groups
/// (docs/provisioning.md §3). Signed, so the server can't switch the automation on, shorten the
/// grace or raise the limit; it only says who is a leaver, and the apps limit what that word can do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LeaverPolicy {
  pub mode: LeaverRemovalMode,
  /// How long after the deactivation, by the server's clock: a disable undone within it costs
  /// nothing. 0 to [`MAX_LEAVER_GRACE_MINUTES`]; clients clamp a value outside.
  pub grace_minutes: u32,
  /// Automatic removals per device in 24 hours of its own clock; more wait for an admin. 1 to
  /// [`MAX_LEAVER_MAX_PER_DAY`]; clients clamp a value outside.
  pub max_per_day: u32,
}

impl Default for LeaverPolicy {
  fn default() -> Self {
    Self {
      mode: LeaverRemovalMode::Automatic,
      grace_minutes: DEFAULT_LEAVER_GRACE_MINUTES,
      max_per_day: DEFAULT_LEAVER_MAX_PER_DAY,
    }
  }
}

impl LeaverPolicy {
  /// The grace in force: a stored value above the maximum counts as the maximum.
  pub fn grace_minutes(&self) -> u32 {
    self.grace_minutes.min(MAX_LEAVER_GRACE_MINUTES)
  }

  /// The daily limit in force, between 1 and the maximum.
  pub fn max_per_day(&self) -> u32 {
    self.max_per_day.clamp(1, MAX_LEAVER_MAX_PER_DAY)
  }
}

/// The most recipients a workspace may name for problem reports: a group DM stays small.
pub const MAX_BUG_REPORT_RECIPIENTS: usize = 20;

/// The longest voice message of a new workspace, in minutes.
pub const DEFAULT_VOICE_MESSAGE_MINUTES: u16 = 10;
/// The longest a workspace may allow a voice message to be, in minutes. Longer recordings are
/// files: a voice message is downloaded whole before it plays.
pub const MAX_VOICE_MESSAGE_MINUTES: u16 = 60;

/// Voice messages (#204). Clients apply it: the record button is there only when they are on, and
/// a recording stops at the maximum length. Not a security boundary (a voice message is an audio
/// file, and audio files stay allowed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct VoiceMessagePolicy {
  pub enabled: bool,
  /// 1 to [`MAX_VOICE_MESSAGE_MINUTES`]; clients clamp a stored value outside.
  pub max_minutes: u16,
}

impl Default for VoiceMessagePolicy {
  fn default() -> Self {
    Self {
      enabled: true,
      max_minutes: DEFAULT_VOICE_MESSAGE_MINUTES,
    }
  }
}

impl VoiceMessagePolicy {
  /// The longest recording, in seconds, with the stored value clamped to the allowed range.
  pub fn max_seconds(&self) -> u32 {
    u32::from(self.max_minutes.clamp(1, MAX_VOICE_MESSAGE_MINUTES)) * 60
  }
}

/// Default for [`OwnerPolicy::recommended_minimum`].
pub const DEFAULT_RECOMMENDED_OWNERS: u8 = 2;

/// How many owners the admin console asks for (admin.md §2.3). Only a warning: a roster with at
/// least one owner is always valid, a roster without one never is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OwnerPolicy {
  /// Fewer owners than this shows a warning in the admin console; 1 switches it off.
  pub recommended_minimum: u8,
}

impl Default for OwnerPolicy {
  fn default() -> Self {
    Self {
      recommended_minimum: DEFAULT_RECOMMENDED_OWNERS,
    }
  }
}

/// How far ahead a message may be scheduled in a new workspace.
pub const DEFAULT_SCHEDULE_HORIZON_DAYS: u32 = 365;
/// The farthest horizon a workspace may set: the server keeps the ciphertext until then.
pub const MAX_SCHEDULE_HORIZON_DAYS: u32 = 3650;
/// How many messages one user can have waiting in a new workspace.
pub const DEFAULT_SCHEDULE_MAX_PER_USER: u32 = 50;
/// The most a workspace may allow: each is a ciphertext the server keeps.
pub const MAX_SCHEDULE_MAX_PER_USER: u32 = 1000;

/// "Send later" (docs/scheduled-messages.md). The server holds these messages and enforces this; an
/// owner signs it like the rest of the policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScheduledMessagePolicy {
  /// People may schedule messages. Off, nothing new is taken and nothing goes out by itself: those
  /// already waiting stay with their owner, who can send or cancel them.
  #[serde(default = "default_true")]
  pub is_enabled: bool,
  /// A message may be scheduled at most this many days ahead.
  #[serde(default = "default_schedule_horizon_days")]
  pub max_horizon_days: u32,
  /// How many messages one user can have waiting.
  #[serde(default = "default_schedule_max_per_user")]
  pub max_per_user: u32,
}

fn default_schedule_horizon_days() -> u32 {
  DEFAULT_SCHEDULE_HORIZON_DAYS
}

fn default_schedule_max_per_user() -> u32 {
  DEFAULT_SCHEDULE_MAX_PER_USER
}

impl Default for ScheduledMessagePolicy {
  fn default() -> Self {
    Self {
      is_enabled: true,
      max_horizon_days: DEFAULT_SCHEDULE_HORIZON_DAYS,
      max_per_user: DEFAULT_SCHEDULE_MAX_PER_USER,
    }
  }
}

impl ScheduledMessagePolicy {
  /// Whether the limits are in their allowed ranges.
  pub fn is_valid(&self) -> bool {
    (1..=MAX_SCHEDULE_HORIZON_DAYS).contains(&self.max_horizon_days)
      && (1..=MAX_SCHEDULE_MAX_PER_USER).contains(&self.max_per_user)
  }
}

/// The security and retention policy of the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspacePolicy {
  pub admin_self_join: AdminSelfJoin,
  pub org_recovery: OrgRecoveryPolicy,
  /// Default for "share history" when adding members (guests always `from_join`).
  pub history_default: HistoryPolicy,
  pub retention: RetentionPolicy,
  pub link_previews: LinkPreviewPolicy,
  pub compliance_archive: ComplianceArchivePolicy,
  #[serde(default)]
  pub session: SessionPolicy,
  #[serde(default)]
  pub directory: DirectoryPolicy,
  #[serde(default)]
  pub presence: PresencePolicy,
  #[serde(default)]
  pub threads: ThreadPolicy,
  #[serde(default)]
  pub guests: GuestPolicy,
  /// What happens to channels nobody writes in (issue #212); off when absent.
  #[serde(default)]
  pub inactivity: crate::InactivityPolicy,
  #[serde(default)]
  pub passwords: PasswordPolicy,
  #[serde(default)]
  pub notifications: NotificationDefaults,
  #[serde(default)]
  pub call_backgrounds: CallBackgroundPolicy,
  #[serde(default)]
  pub client_updates: ClientUpdatePolicy,
  #[serde(default)]
  pub owners: OwnerPolicy,
  #[serde(default)]
  pub recovery: RecoveryPolicy,
  #[serde(default)]
  pub screen_share: ScreenSharePolicy,
  /// Voice messages (#204); on, up to 10 minutes, when absent.
  #[serde(default)]
  pub voice_messages: VoiceMessagePolicy,
  /// The AI notetaker of calls (e2ee.md §8.2); off when absent.
  #[serde(default)]
  pub notetaker: NotetakerPolicy,
  /// Who may record calls (e2ee.md §8.3, #216); off when absent.
  #[serde(default)]
  pub call_recording: crate::CallRecordingPolicy,
  /// Importing history from another chat (e2ee.md §4.10); off when absent.
  #[serde(default)]
  pub import: crate::ImportPolicy,
  /// "Send later" (docs/scheduled-messages.md); allowed with the defaults when absent.
  #[serde(default)]
  pub scheduled_messages: ScheduledMessagePolicy,
  /// Who receives problem reports (docs/bug-reports.md); owners and admins when absent.
  #[serde(default)]
  pub bug_reports: BugReportPolicy,
  /// How leavers leave the encryption groups (docs/provisioning.md §3); automatic when absent.
  #[serde(default)]
  pub leavers: LeaverPolicy,
  /// Direct media in 1:1 calls (ARCHITECTURE.md §6.7, #127); between members when absent.
  #[serde(default)]
  pub direct_media: crate::DirectMediaPolicy,
  /// Which calendars may be made readable by the server for CalDAV (docs/calendar.md §5.1, D3);
  /// allowed when absent. Member apps check it before they accept a team calendar's switch.
  #[serde(default)]
  pub calendar_caldav: CalendarCaldavPolicy,
  /// Read-only subscribe links with a secret in the URL (docs/calendar.md §7.2, D5); forbidden
  /// when absent.
  #[serde(default)]
  pub calendar_subscribe_links: crate::CalendarSubscribeLinkPolicy,
  /// Busy times for scheduling (docs/calendar.md §6.3, D7); published when absent.
  #[serde(default)]
  pub calendar_free_busy: CalendarFreeBusyPolicy,
  /// E-mail reminders sent by the server (docs/calendar.md §8.2); allowed when absent.
  #[serde(default)]
  pub calendar_email_reminders: CalendarEmailReminderPolicy,
  /// Reminders one calendar entry may have (1 to [`crate::MAX_REMINDERS_PER_ENTRY_LIMIT`]);
  /// [`crate::DEFAULT_MAX_REMINDERS_PER_ENTRY`] when absent.
  #[serde(
    rename = "calendar_max_reminders",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_calendar_max_reminders: Option<u32>,
  /// How long calendar entries are kept after they ended (docs/calendar.md §9.2); for good when
  /// absent.
  #[serde(default)]
  pub calendar_retention: CalendarRetentionPolicy,
  /// How the admin roster follows the identity provider (e2ee.md §3.1.3). Absent means automatic.
  /// A policy that doesn't name it doesn't change it: an older owner's app re-signs without it, so
  /// clients keep the last one they verified. Boxed: every client future that holds a policy holds this.
  #[serde(rename = "role_signing", default, skip_serializing_if = "Option::is_none")]
  pub maybe_role_signing: Option<Box<RoleSigningPolicy>>,
  /// Resetting a person's encryption (e2ee.md §6.7.10); one admin confirms when absent. Like
  /// `role_signing`, a policy that doesn't name it doesn't change it.
  #[serde(rename = "encryption_reset", default, skip_serializing_if = "Option::is_none")]
  pub maybe_encryption_reset: Option<crate::EncryptionResetPolicy>,
}

wire_enum! {
  /// Who signs changes of the admin roster.
  pub enum RoleSigningMode {
    /// Owners' apps sign what the identity provider's signed tokens say, with nobody asked.
    Automatic => "automatic",
    /// An owner signs every change in the console: the identity provider alone appoints nobody.
    Manual => "manual",
  }
}

/// How the admin roster follows the identity provider (e2ee.md §3.1.3), part of the signed policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RoleSigningPolicy {
  pub mode: RoleSigningMode,
  /// The client role that makes somebody an owner.
  #[serde(default = "default_owner_role")]
  pub owner_role: String,
  /// The client role that makes somebody an admin.
  #[serde(default = "default_admin_role")]
  pub admin_role: String,
  /// Whose tokens count. Set by the first owner's app that signs automatically and from then on the
  /// owners' word, not the server's: the server can't point the apps at another issuer.
  #[serde(rename = "provider", default, skip_serializing_if = "Option::is_none")]
  pub maybe_provider: Option<RoleProvider>,
  /// An owner moved to another provider on purpose: the next owner's app pins the one it signs in with,
  /// also if it differs from the one that device used before.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub accepts_new_provider: bool,
  /// Whether apps pin a colleague's identity key only with the provider's attestation (e2ee.md §3.1).
  /// Absent means optional: keys without one are pinned on first use and shown as not confirmed.
  #[serde(rename = "key_attestation", default, skip_serializing_if = "Option::is_none")]
  pub maybe_key_attestation: Option<KeyAttestationMode>,
  /// How many times owners moved to another provider. The accounts (`sub`) the roster noted belong to
  /// the provider of one move; when this is higher, an owner's app forgets them and notes the new
  /// provider's. Only the signed policy raises it, so the server can't make anybody's account unknown.
  #[serde(default, skip_serializing_if = "is_zero")]
  pub provider_moves: u64,
  /// Where the provider's tokens name the roles: a path of claim names, e.g. `["groups"]` (Dex) or
  /// `["realm_access", "roles"]`. Empty, as in every policy signed before issue #1742, means the client
  /// roles, `resource_access.<client_id>.roles` (Keycloak). The owners' word like the role names, never
  /// the server's `[oidc] roles_claim`: a server that could point the apps at another claim could
  /// point them at one a member writes. A claim that names the person (`sub`, `email`, …) names no role
  /// (`teamcraft_crypto::attestation::roles_claim_is_usable`).
  #[serde(rename = "roles_claim", default, skip_serializing_if = "Vec::is_empty")]
  pub roles_claim: Vec<String>,
}

wire_enum! {
  /// Whether an identity key needs the identity provider's attestation to be pinned (e2ee.md §3.1).
  pub enum KeyAttestationMode {
    /// Keys with a valid attestation are pinned as confirmed, others on first use.
    Optional => "optional",
    /// Keys without a valid attestation are not pinned: nobody shares a group with them.
    Required => "required",
  }
}

/// The identity provider whose tokens can change the admin roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RoleProvider {
  pub issuer: String,
  /// The client the tokens are issued to; its client roles are read
  /// (`resource_access.<client_id>.roles`) unless the policy names another `roles_claim`.
  pub client_id: String,
}

/// The role names a workspace uses unless its signed policy names others. Deliberately not taken
/// from the server: a server that could name them could call every member's role "admin".
pub const DEFAULT_OWNER_ROLE: &str = "owner";
pub const DEFAULT_ADMIN_ROLE: &str = "admin";

fn default_owner_role() -> String {
  DEFAULT_OWNER_ROLE.to_owned()
}

fn default_admin_role() -> String {
  DEFAULT_ADMIN_ROLE.to_owned()
}

/// For `skip_serializing_if` on counts that start at zero.
pub fn is_zero(value: &u64) -> bool {
  *value == 0
}

impl Default for RoleSigningPolicy {
  fn default() -> Self {
    Self {
      mode: RoleSigningMode::Automatic,
      owner_role: default_owner_role(),
      admin_role: default_admin_role(),
      maybe_provider: None,
      accepts_new_provider: false,
      maybe_key_attestation: None,
      provider_moves: 0,
      roles_claim: Vec::new(),
    }
  }
}

impl RoleSigningPolicy {
  /// Whether owners' apps sign by themselves. A mode this version doesn't know doesn't.
  pub fn is_automatic(maybe_policy: Option<&Self>) -> bool {
    maybe_policy.is_none_or(|policy| policy.mode == RoleSigningMode::Automatic)
  }
}

impl KeyAttestationMode {
  /// Whether the signed policy requires attestations. A mode this version doesn't know doesn't: an
  /// app never locks people out over a word it can't read.
  pub fn is_required(maybe_policy: Option<&RoleSigningPolicy>) -> bool {
    maybe_policy.and_then(|policy| policy.maybe_key_attestation.as_ref()) == Some(&Self::Required)
  }
}

/// `PUT /api/v1/me/role-evidence`: the caller's newest ID token with their identity key and roles
/// (e2ee.md §3.1.3). The server only keeps it for the owners' apps, which verify it themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutRoleEvidenceRequest {
  pub token: String,
}

/// `GET /api/v1/role-evidence` (owners only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListRoleEvidenceResponse {
  pub entries: Vec<RoleEvidenceEntry>,
  /// People of the newest roster the server says lost their role or account. The server's word: it
  /// never puts anybody on, and takes an admin off only slowly (e2ee.md §3.1.3).
  #[serde(default)]
  pub withdrawn: Vec<WithdrawnRole>,
  /// Access tokens the server saw, with a lower role than the person had, once they have expired.
  #[serde(default)]
  pub role_losses: Vec<RoleLossEntry>,
}

/// An expired access token of a person, showing that they lost a role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RoleLossEntry {
  pub user_id: crate::UserId,
  pub token: String,
}

/// The newest token of one person and the identity key the server has for them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RoleEvidenceEntry {
  pub user_id: crate::UserId,
  pub token: String,
  pub public_key: Base64Bytes,
}

/// Somebody on the roster who, by the server's records, no longer holds the role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WithdrawnRole {
  pub user_id: crate::UserId,
  pub reason: WithdrawnReason,
}

wire_enum! {
  /// Why the server reports a person as [`WithdrawnRole`].
  pub enum WithdrawnReason {
    /// The account is deactivated or deleted.
    AccountGone => "account_gone",
    /// The provider gives the account neither owner nor admin any more.
    RoleGone => "role_gone",
  }
}

/// The JSON document a policy entry's `payload` must contain (and the owner signs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PolicyDocument {
  /// Equals the entry's version; stops an old signed document from being replayed later.
  pub version: u64,
  pub policy: WorkspacePolicy,
}

impl WorkspacePolicy {
  /// Reminders one calendar entry may have (docs/calendar.md §8): the signed number, clamped to
  /// its range, or the default.
  pub fn calendar_max_reminders(&self) -> u32 {
    self
      .maybe_calendar_max_reminders
      .unwrap_or(crate::DEFAULT_MAX_REMINDERS_PER_ENTRY)
      .clamp(1, crate::MAX_REMINDERS_PER_ENTRY_LIMIT)
  }

  /// Whether `calendar_max_reminders` is absent or in its range.
  pub fn is_calendar_max_reminders_valid(&self) -> bool {
    self
      .maybe_calendar_max_reminders
      .is_none_or(|max| (1..=crate::MAX_REMINDERS_PER_ENTRY_LIMIT).contains(&max))
  }
}

impl Default for WorkspacePolicy {
  fn default() -> Self {
    Self {
      admin_self_join: AdminSelfJoin::Visible,
      org_recovery: OrgRecoveryPolicy {
        is_enabled_for_members: true,
        is_enabled_for_guests: false,
        admins_required: 2,
      },
      history_default: HistoryPolicy::Full,
      retention: RetentionPolicy {
        default: RetentionSetting::default(),
        limit: RetentionSetting::default(),
        keep_pinned: true,
      },
      link_previews: LinkPreviewPolicy {
        mode: LinkPreviewMode::Off,
        domains: Vec::new(),
      },
      compliance_archive: ComplianceArchivePolicy {
        mode: ComplianceArchiveMode::Off,
        legal_holds: Vec::new(),
        person_holds: Vec::new(),
        maybe_archive: None,
        covers: crate::ArchiveCoverage::default(),
        exports: crate::ExportPolicy::default(),
        maybe_archive_retention_days: None,
      },
      maybe_role_signing: None,
      maybe_encryption_reset: None,
      session: SessionPolicy::default(),
      directory: DirectoryPolicy::default(),
      presence: PresencePolicy::default(),
      threads: ThreadPolicy::default(),
      guests: GuestPolicy::default(),
      inactivity: crate::InactivityPolicy::default(),
      passwords: PasswordPolicy::default(),
      notifications: NotificationDefaults::default(),
      call_backgrounds: CallBackgroundPolicy::default(),
      client_updates: ClientUpdatePolicy::default(),
      owners: OwnerPolicy::default(),
      recovery: RecoveryPolicy::default(),
      screen_share: ScreenSharePolicy::default(),
      voice_messages: VoiceMessagePolicy::default(),
      notetaker: NotetakerPolicy::default(),
      call_recording: crate::CallRecordingPolicy::default(),
      import: crate::ImportPolicy::default(),
      scheduled_messages: ScheduledMessagePolicy::default(),
      bug_reports: BugReportPolicy::default(),
      leavers: LeaverPolicy::default(),
      direct_media: crate::DirectMediaPolicy::default(),
      calendar_caldav: CalendarCaldavPolicy::default(),
      calendar_subscribe_links: crate::CalendarSubscribeLinkPolicy::default(),
      calendar_free_busy: CalendarFreeBusyPolicy::default(),
      calendar_email_reminders: CalendarEmailReminderPolicy::default(),
      maybe_calendar_max_reminders: None,
      calendar_retention: CalendarRetentionPolicy::default(),
    }
  }
}

/// `POST /api/v1/workspace/roster` and `POST /api/v1/workspace/policy`: appends an entry signed by
/// an owner's device. `expected_version` is the latest version the client knows (0 for the first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AppendWorkspaceLogRequest {
  pub expected_version: u64,
  pub payload: Base64Bytes,
  pub signature: Base64Bytes,
  pub signer_device_id: DeviceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceLogEntryResponse {
  pub kind: WorkspaceLogKind,
  pub version: u64,
  pub payload: Base64Bytes,
  pub signature: Base64Bytes,
  #[serde(rename = "signer_device_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_signer_device_id: Option<DeviceId>,
  pub created_at: UnixMillis,
}

/// Query of the log endpoints: entries after a version, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListWorkspaceLogQuery {
  #[serde(rename = "after", default, skip_serializing_if = "Option::is_none")]
  pub maybe_after: Option<u64>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListWorkspaceLogResponse {
  pub entries: Vec<WorkspaceLogEntryResponse>,
  pub has_more: bool,
}

/// `GET /api/v1/workspace/policy`: the latest entry and what the server reads out of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspacePolicyResponse {
  /// 0 and the default policy if no entry exists yet.
  pub version: u64,
  pub policy: WorkspacePolicy,
  #[serde(rename = "entry", default, skip_serializing_if = "Option::is_none")]
  pub maybe_entry: Option<WorkspaceLogEntryResponse>,
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_policy_shows_names_and_text_by_mode_and_nothing_when_unknown() {
    let unknown = PushContentMode::Unknown("newer".to_owned());
    let shown = |mode: &PushContentMode| (mode.shows_names(), mode.shows_text());
    assert_eq!(shown(&PushContentMode::Full), (true, true));
    assert_eq!(shown(&PushContentMode::Sender), (true, false));
    assert_eq!(shown(&PushContentMode::Generic), (false, false));
    assert_eq!(shown(&unknown), (false, false));
    let from_most_to_least = [
      PushContentMode::Full,
      PushContentMode::Sender,
      PushContentMode::Generic,
    ];
    for (rank, mode) in from_most_to_least.iter().enumerate() {
      for (other_rank, other) in from_most_to_least.iter().enumerate() {
        assert_eq!(
          mode.is_stricter_than(other),
          rank > other_rank,
          "{mode:?} and {other:?}"
        );
      }
      assert!(!mode.is_stricter_than(&unknown));
    }
  }

  #[test]
  fn default_policy_round_trips_and_is_conservative() {
    let policy = WorkspacePolicy::default();
    let json = serde_json::to_string(&policy).unwrap();
    assert_eq!(serde_json::from_str::<WorkspacePolicy>(&json).unwrap(), policy);
    assert_eq!(policy.compliance_archive.mode, ComplianceArchiveMode::Off);
    assert!(json.contains(r#""admin_self_join":"visible""#));
    assert!(policy.org_recovery.is_enabled_for_members && !policy.org_recovery.is_enabled_for_guests);
    assert!(json.contains(r#""recovery":{"is_passphrase_allowed":true}"#));
  }

  #[test]
  fn policies_without_the_recovery_group_allow_passphrases() {
    let mut json = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    json.as_object_mut().unwrap().remove("recovery");
    let older: WorkspacePolicy = serde_json::from_value(json).unwrap();
    assert!(older.recovery.is_passphrase_allowed);
    let strict: RecoveryPolicy = serde_json::from_str(r#"{"is_passphrase_allowed":false}"#).unwrap();
    assert!(!strict.is_passphrase_allowed);
  }

  #[test]
  fn policies_without_the_notetaker_group_have_it_off() {
    let mut json = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    assert_eq!(json["notetaker"]["is_enabled"], serde_json::json!(false));
    json.as_object_mut().unwrap().remove("notetaker");
    let older: WorkspacePolicy = serde_json::from_value(json).unwrap();
    assert!(!older.notetaker.is_enabled);
    assert_eq!(older.notetaker.active_bot(), None);
  }

  #[test]
  fn role_signing_without_a_roles_claim_keeps_its_bytes_and_reads_client_roles() {
    let older = r#"{"mode":"automatic","owner_role":"owner","admin_role":"admin","provider":{"issuer":"https://id.example.com","client_id":"teamcraft"}}"#;
    let policy: RoleSigningPolicy = serde_json::from_str(older).unwrap();
    assert!(policy.roles_claim.is_empty());
    assert_eq!(serde_json::to_string(&policy).unwrap(), older);

    let dex = RoleSigningPolicy {
      roles_claim: vec!["groups".into()],
      ..RoleSigningPolicy::default()
    };
    let json = serde_json::to_string(&dex).unwrap();
    assert!(json.ends_with(r#""roles_claim":["groups"]}"#), "{json}");
    assert_eq!(serde_json::from_str::<RoleSigningPolicy>(&json).unwrap(), dex);
  }

  mod guest_dm_start {
    use super::*;

    #[test]
    fn stored_1_0_9_policies_keep_their_meaning() {
      for (json, expected) in [
        (r#"{}"#, GuestDmStart::Nobody),
        (
          r#"{"dm_only_with_shared_conversations":true}"#,
          GuestDmStart::Shared,
        ),
        (
          r#"{"dm_only_with_shared_conversations":false}"#,
          GuestDmStart::Anyone,
        ),
        (r#"{"dm_start":"anyone"}"#, GuestDmStart::Anyone),
        (
          r#"{"dm_start":"nobody","dm_only_with_shared_conversations":false}"#,
          GuestDmStart::Nobody,
        ),
        (r#"{"dm_start":"mentioned_only"}"#, GuestDmStart::Nobody),
      ] {
        let policy: GuestPolicy = serde_json::from_str(json).unwrap();
        assert_eq!(
          policy.effective_dm_start(GuestDmStart::Nobody),
          expected,
          "{json}"
        );
      }
    }

    #[test]
    fn absent_values_fall_back_to_the_server_default() {
      let policy = GuestPolicy::default();
      assert_eq!(
        policy.effective_dm_start(GuestDmStart::Anyone),
        GuestDmStart::Anyone
      );
    }

    #[test]
    fn unknown_values_are_kept_and_treated_as_nobody() {
      let policy: GuestPolicy = serde_json::from_str(r#"{"dm_start":"mentioned_only"}"#).unwrap();
      assert_eq!(
        policy.maybe_dm_start,
        Some(GuestDmStart::Unknown("mentioned_only".into()))
      );
      assert_eq!(
        serde_json::to_string(&policy).unwrap(),
        r#"{"allowed_email_domains":[],"dm_start":"mentioned_only"}"#
      );
      assert!(!GuestDmStart::Unknown("x".into()).allows(true));
    }

    #[test]
    fn setting_it_mirrors_the_old_flag_on_the_safe_side() {
      let mut policy = GuestPolicy::default();
      for (start, flag) in [
        (GuestDmStart::Nobody, true),
        (GuestDmStart::Shared, true),
        (GuestDmStart::Anyone, false),
      ] {
        policy.set_dm_start(Some(start));
        assert_eq!(policy.maybe_dm_only_with_shared_conversations, Some(flag));
      }
      assert_eq!(
        serde_json::to_string(&policy).unwrap(),
        r#"{"allowed_email_domains":[],"dm_start":"anyone","dm_only_with_shared_conversations":false}"#
      );
      policy.set_dm_start(None);
      assert_eq!(policy, GuestPolicy::default());
    }

    #[test]
    fn what_each_value_allows() {
      for (start, shared, other) in [
        (GuestDmStart::Nobody, false, false),
        (GuestDmStart::Shared, true, false),
        (GuestDmStart::Anyone, true, true),
      ] {
        assert_eq!(start.allows(true), shared, "{start} shared");
        assert_eq!(start.allows(false), other, "{start} other");
      }
    }
  }

  #[test]
  fn a_new_workspace_has_an_away_timeout_and_short_ones_are_raised_to_the_minimum() {
    let policy = PresencePolicy::default();
    assert_eq!(
      policy.maybe_away_timeout_minutes,
      Some(DEFAULT_AWAY_TIMEOUT_MINUTES)
    );
    assert_eq!(policy.effective_away_timeout_minutes(), Some(15));
    for (stored, effective) in [
      (Some(1), Some(5)),
      (Some(5), Some(5)),
      (Some(30), Some(30)),
      (None, None),
    ] {
      let policy = PresencePolicy {
        maybe_away_timeout_minutes: stored,
        ..PresencePolicy::default()
      };
      assert_eq!(policy.effective_away_timeout_minutes(), effective, "{stored:?}");
    }
    // A stored policy without the field keeps "devices decide".
    let older: PresencePolicy =
      serde_json::from_str(r#"{"statuses_enabled":true,"custom_status_enabled":true}"#).unwrap();
    assert_eq!(older.maybe_away_timeout_minutes, None);
  }

  #[test]
  fn voice_messages_are_on_by_default_and_older_policies_still_parse() {
    let mut value = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    assert_eq!(
      value["voice_messages"],
      serde_json::json!({ "enabled": true, "max_minutes": 10 })
    );
    value.as_object_mut().unwrap().remove("voice_messages");
    let older: WorkspacePolicy = serde_json::from_value(value).unwrap();
    assert_eq!(older.voice_messages, VoiceMessagePolicy::default());
    let out_of_range = VoiceMessagePolicy {
      enabled: true,
      max_minutes: 0,
    };
    assert_eq!(out_of_range.max_seconds(), 60);
    let too_long = VoiceMessagePolicy {
      enabled: true,
      max_minutes: 900,
    };
    assert_eq!(too_long.max_seconds(), 3_600);
  }

  #[test]
  fn screen_share_allows_4k_by_default_and_older_policies_still_parse() {
    let mut value = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    assert_eq!(
      value["screen_share"],
      serde_json::json!({"max_resolution": "uhd"})
    );
    value.as_object_mut().unwrap().remove("screen_share");
    let older: WorkspacePolicy = serde_json::from_value(value).unwrap();
    assert_eq!(older.screen_share, ScreenSharePolicy::default());
    let limited: ScreenSharePolicy = serde_json::from_str(r#"{"max_resolution":"standard"}"#).unwrap();
    assert_eq!(limited.max_resolution, ScreenShareResolution::Standard);
  }

  #[test]
  fn bug_reports_go_to_admins_by_default_and_older_policies_still_parse() {
    let mut value = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    assert_eq!(value["bug_reports"], serde_json::json!({"recipients": []}));
    value.as_object_mut().unwrap().remove("bug_reports");
    let older: WorkspacePolicy = serde_json::from_value(value).unwrap();
    assert!(older.bug_reports.recipients.is_empty());
    let named: BugReportPolicy = serde_json::from_str(r#"{"recipients":["7","9"]}"#).unwrap();
    let ids: Vec<String> = named.recipients.iter().map(ToString::to_string).collect();
    assert_eq!(ids, ["7", "9"]);
  }

  #[test]
  fn leavers_default_to_automatic_and_older_policies_still_parse() {
    let mut value = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    assert_eq!(
      value["leavers"],
      serde_json::json!({"mode": "automatic", "grace_minutes": 60, "max_per_day": 10})
    );
    value.as_object_mut().unwrap().remove("leavers");
    let older: WorkspacePolicy = serde_json::from_value(value).unwrap();
    assert_eq!(older.leavers, LeaverPolicy::default());
    let odd: LeaverPolicy =
      serde_json::from_str(r#"{"mode":"later","grace_minutes":99999999,"max_per_day":0}"#).unwrap();
    assert_eq!(odd.mode, LeaverRemovalMode::Unknown("later".into()));
    assert_eq!(odd.grace_minutes(), MAX_LEAVER_GRACE_MINUTES);
    assert_eq!(odd.max_per_day(), 1);
  }

  #[test]
  fn client_updates_default_to_allowed_stable_and_older_policies_still_parse() {
    let mut value = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    assert_eq!(
      value["client_updates"],
      serde_json::json!({"mode": "allowed", "channel": "stable"})
    );
    value.as_object_mut().unwrap().remove("client_updates");
    let older: WorkspacePolicy = serde_json::from_value(value).unwrap();
    assert_eq!(older.client_updates, ClientUpdatePolicy::default());

    let pinned: ClientUpdatePolicy = serde_json::from_value(serde_json::json!({
      "mode": "disabled",
      "channel": "nightly",
      "pinned_version": "1.2.3",
      "minimum_version": "1.1.0",
      "feed_url": "https://updates.example.com/latest.json",
    }))
    .unwrap();
    assert_eq!(pinned.mode, ClientUpdateMode::Disabled);
    assert_eq!(pinned.channel, UpdateChannel::Unknown("nightly".to_owned()));
    assert_eq!(pinned.maybe_pinned_version.as_deref(), Some("1.2.3"));
    assert_eq!(pinned.maybe_minimum_version.as_deref(), Some("1.1.0"));
    assert_eq!(
      pinned.maybe_feed_url.as_deref(),
      Some("https://updates.example.com/latest.json")
    );
  }

  #[test]
  fn call_backgrounds_default_to_free_and_older_policies_still_parse() {
    let mut value = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    assert_eq!(
      value["call_backgrounds"],
      serde_json::json!({"mode": "free", "images": [], "guests_exempt": true})
    );
    value.as_object_mut().unwrap().remove("call_backgrounds");
    let older: WorkspacePolicy = serde_json::from_value(value).unwrap();
    assert_eq!(older.call_backgrounds, CallBackgroundPolicy::default());

    let required: CallBackgroundPolicy = serde_json::from_value(serde_json::json!({
      "mode": "required",
      "images": [{"id": "5", "name": "Lobby", "sha256": "AAAA", "size_bytes": 3}],
      "default_id": "5",
      "guests_exempt": false,
    }))
    .unwrap();
    assert_eq!(required.mode, CallBackgroundMode::Required);
    assert_eq!(required.maybe_default, Some("5".parse().unwrap()));
  }

  #[test]
  fn unknown_policy_values_are_preserved_not_rejected() {
    let mut value: serde_json::Value = serde_json::to_value(WorkspacePolicy::default()).unwrap();
    value["admin_self_join"] = serde_json::json!("ask_twice");
    let policy: WorkspacePolicy = serde_json::from_value(value).unwrap();
    assert_eq!(policy.admin_self_join, AdminSelfJoin::Unknown("ask_twice".into()));
  }

  #[test]
  fn retention_setting_omits_unlimited_values() {
    let json = serde_json::to_string(&RetentionSetting {
      maybe_max_age_days: Some(30),
      maybe_max_messages: None,
    })
    .unwrap();
    assert_eq!(json, r#"{"max_age_days":30}"#);
    assert_eq!(
      serde_json::from_str::<RetentionSetting>("{}").unwrap(),
      RetentionSetting::default()
    );
  }
}

/// `PUT /api/v1/conversations/{id}/retention` and `PUT /api/v1/spaces/{id}/retention`: the channel's
/// or space's own setting; unset fields inherit. Must stay within the workspace limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SetRetentionRequest {
  pub retention: RetentionSetting,
}

/// Retention of a channel or space and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RetentionStatusResponse {
  /// The object's own setting (unset fields inherit).
  pub own: RetentionSetting,
  /// What applies: own, else the space's, else the workspace default.
  pub effective: RetentionSetting,
  /// The workspace limit the setting must stay within.
  pub limit: RetentionSetting,
  pub keep_pinned: bool,
}
