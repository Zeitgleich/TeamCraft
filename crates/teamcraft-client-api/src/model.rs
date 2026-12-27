//! View models the UI renders. The client core (`teamcraft-core`) maps decrypted data into these
//! shapes.

use serde::{Deserialize, Serialize};
use teamcraft_proto::ClientMessageId;
use teamcraft_proto::Permission;
/// Who has a page of a channel's notes open, and what the editor says about its own (e2ee.md §4.11).
pub use teamcraft_proto::{CanvasPeer, CanvasPresenceNote};
pub use teamcraft_proto::{ChannelRole, InviteId, JoinPolicy, LogLevel, SpaceRole};
pub use teamcraft_proto::{ConversationId, DeviceId, Id, MessageId, Snowflake, SpaceId, ThreadId, UserId};

/// Builds a typed ID from a small integer. Mock data and tests use it; real IDs come from the server.
pub fn id_from_raw<T: Id>(raw: u64) -> T {
  let value = i64::try_from(raw).unwrap_or(i64::MAX);
  match Snowflake::new(value) {
    Ok(snowflake) => T::from_snowflake(snowflake),
    // Invariant: `value` is clamped to 0..=i64::MAX above, which `Snowflake::new` always accepts.
    Err(_) => unreachable!("clamped value is never negative"),
  }
}

/// The numeric value of an ID, for deriving other mock IDs and sorting.
pub fn raw_id(id: impl Id) -> u64 {
  u64::try_from(id.snowflake().get()).unwrap_or(0)
}

/// Bit set on the IDs of messages that are still in the client's outbox (not confirmed by the
/// server yet). Real snowflakes stay below it for decades (41 bits of milliseconds shifted by 22).
pub const PENDING_ID_BIT: i64 = 1 << 62;

/// Whether a message is still waiting in the outbox; the UI shows it as "sending".
pub fn is_pending(id: MessageId) -> bool {
  id.snowflake().get() & PENDING_ID_BIT != 0
}

/// The ID a message in the outbox shows under: derived from its client ID, so a UI that picked the
/// client ID can show the row before the core has answered, and the core's row replaces it in place.
pub fn pending_message_id(client_message_id: ClientMessageId) -> MessageId {
  let mut bytes = [0u8; 8];
  bytes.copy_from_slice(&client_message_id.as_bytes()[..8]);
  let raw = (i64::from_be_bytes(bytes) & (PENDING_ID_BIT - 1)) | PENDING_ID_BIT;
  // Invariant: `raw` is positive (bit 63 is cleared above), so `Snowflake::new` accepts it.
  Snowflake::new(raw)
    .map(MessageId::from_snowflake)
    .unwrap_or_else(|_| unreachable!("positive by construction"))
}

/// A thread is identified by its root message (proto: "ThreadId is the ID of its root message").
pub fn thread_id_of(root: MessageId) -> ThreadId {
  ThreadId::from_snowflake(root.snowflake())
}

pub fn root_message_of(thread: ThreadId) -> MessageId {
  MessageId::from_snowflake(thread.snowflake())
}

/// Milliseconds since the Unix epoch.
pub type TimestampMs = i64;

/// Presence state a user chose or the system derived (issue #1578: the Teams-style list).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PresenceStatus {
  /// "Available": the automatic state while a device is in use.
  Online,
  /// Set by hand, and automatically during a call or a meeting. Notifications still come.
  Busy,
  /// Holds notifications back (urgent ones excepted, notifications.md).
  DoNotDisturb,
  /// A short absence, set by hand.
  BeRightBack,
  Away,
  /// Offline, or "appear offline" for the user themself.
  Offline,
}

impl PresenceStatus {
  /// Every status, in the order the status pickers list them on every platform.
  pub const ALL: [PresenceStatus; 6] = [
    Self::Online,
    Self::Busy,
    Self::DoNotDisturb,
    Self::BeRightBack,
    Self::Away,
    Self::Offline,
  ];

  /// CSS modifier and stable identifier.
  pub fn slug(self) -> &'static str {
    match self {
      Self::Online => "online",
      Self::Busy => "busy",
      Self::DoNotDisturb => "dnd",
      Self::BeRightBack => "brb",
      Self::Away => "away",
      Self::Offline => "offline",
    }
  }
}

impl From<&teamcraft_proto::PresenceState> for PresenceStatus {
  /// What the server reported, as shown. A state from a newer server is still somebody who is
  /// there (its wire form names a legacy state alongside, so this is rare).
  fn from(state: &teamcraft_proto::PresenceState) -> Self {
    use teamcraft_proto::PresenceState;
    match state {
      PresenceState::Online | PresenceState::Unknown(_) => Self::Online,
      PresenceState::Busy => Self::Busy,
      PresenceState::DoNotDisturb => Self::DoNotDisturb,
      PresenceState::BeRightBack => Self::BeRightBack,
      PresenceState::Away => Self::Away,
      PresenceState::Offline => Self::Offline,
    }
  }
}

/// Emoji, text and optional expiry shown next to a user's name (PLAN.md §4: server-visible).
/// Conversions to and from the wire form live in [`crate::custom_status`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CustomStatus {
  pub emoji: String,
  pub text: String,
  /// The user's choice when setting it.
  pub expiry: StatusExpiry,
  /// When it ends, by the server's clock: set on statuses the server reported, and by clients that
  /// know the user's time zone when they resolve `expiry` ("today" ends at local midnight).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_expires_at: Option<TimestampMs>,
}

/// When a custom status clears itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatusExpiry {
  Never,
  ThirtyMinutes,
  OneHour,
  Today,
  ThisWeek,
}

impl StatusExpiry {
  pub const ALL: [StatusExpiry; 5] = [
    Self::Today,
    Self::ThirtyMinutes,
    Self::OneHour,
    Self::ThisWeek,
    Self::Never,
  ];

  pub fn slug(self) -> &'static str {
    match self {
      Self::Never => "never",
      Self::ThirtyMinutes => "30m",
      Self::OneHour => "1h",
      Self::Today => "today",
      Self::ThisWeek => "week",
    }
  }

  pub fn from_slug(slug: &str) -> Self {
    Self::ALL
      .into_iter()
      .find(|expiry| expiry.slug() == slug)
      .unwrap_or(Self::Today)
  }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct User {
  pub id: UserId,
  pub username: String,
  pub display_name: String,
  pub presence: PresenceStatus,
  pub maybe_custom_status: Option<CustomStatus>,
  /// Hue (0–359) used for the generated avatar colour.
  pub avatar_hue: u16,
  pub is_guest: bool,
  pub is_bot: bool,
  /// The organization from the identity provider, shown as a badge (no permission depends on it).
  #[serde(default)]
  pub maybe_organization: Option<String>,
  /// Whether the person has set up the app (has a device), as far as the backend knows.
  #[serde(default)]
  pub device_setup: DeviceSetup,
  /// The account is deactivated: shown as the author of old messages, never offered in people
  /// lists, pickers or mentions (issue #654).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_deactivated: bool,
  /// The account was deleted (issue #630): only a tombstone naming old messages is left. The UI
  /// shows its own "Deleted user" instead of the name; always deactivated too.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_deleted: bool,
  /// The e-mail address, only where the workspace's directory policy shows it to this viewer (the
  /// server leaves it out otherwise).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_email: Option<String>,
}

/// Whether a person has a device to receive messages on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceSetup {
  HasDevices,
  /// Hasn't set up the app yet: a DM is made, they get it once their first device appears.
  NoDevices,
  /// Never signed in: the account was made from the identity provider ahead of time
  /// (docs/provisioning.md §6). Addable like somebody without a device; the encryption group takes
  /// them in once their first device appears.
  NotSignedIn,
  /// The backend doesn't know (older server, or only seen in member lists).
  #[default]
  #[serde(other)]
  Unknown,
}

impl DeviceSetup {
  /// What a directory answer says: whether the person has a device (`None`: not said) and whether
  /// they never signed in.
  pub fn from_directory(maybe_has_devices: Option<bool>, is_awaiting_first_sign_in: bool) -> Self {
    match (maybe_has_devices, is_awaiting_first_sign_in) {
      (Some(true), _) => Self::HasDevices,
      (_, true) => Self::NotSignedIn,
      (Some(false), false) => Self::NoDevices,
      (None, false) => Self::Unknown,
    }
  }
}

impl User {
  /// First letters of the display name, used inside generated avatars.
  pub fn initials(&self) -> String {
    initials(&self.display_name)
  }
}

pub fn initials(name: &str) -> String {
  let mut letters: Vec<char> = name
    .split_whitespace()
    .filter_map(|word| word.chars().next())
    .flat_map(char::to_uppercase)
    .collect();
  letters.truncate(2);
  letters.into_iter().collect()
}

/// What deleting a space takes, as the deleter's device prepared it (e2ee.md §4.6.5, D7): the
/// channels its confirmation names, each with who last set its name, and whether the deletion will
/// be signed (only a workspace owner's or admin's is). The device signs exactly these channels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceDeletionPreview {
  pub space: SpaceId,
  pub channels: Vec<SpaceDeletionPreviewChannel>,
  pub is_signed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceDeletionPreviewChannel {
  pub conversation: ConversationId,
  /// The name the server shows; what the signature binds.
  pub name: String,
  /// Who set the current name, as the channel's anchor on this device says; `None` where the
  /// device holds no verified anchor (a channel it isn't in, or one from before anchors).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_renamed_by: Option<ChannelRenamer>,
}

/// Who set a channel's current name, and in which role (the anchor's `name_set_by`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRenamer {
  pub user: UserId,
  pub role: RenamerRole,
}

/// A member's name is shown, but its channel's history stays on the members' devices for the
/// retention when the space is deleted (D5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenamerRole {
  Founder,
  ChannelAdmin,
  WorkspaceAdmin,
  Member,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Space {
  pub id: SpaceId,
  pub name: String,
  /// Hue of the letter tile: from [`Self::maybe_color`] when it has one, else derived.
  pub hue: u16,
  /// The `#rrggbb` color the space's admins picked.
  #[serde(default)]
  pub maybe_color: Option<String>,
  /// Version of the space's picture (`GET /api/v1/spaces/{id}/image`); without one the space
  /// shows its letter tile.
  #[serde(default)]
  pub maybe_image_version: Option<String>,
  pub unread_count: u32,
  pub mention_count: u32,
  #[serde(default)]
  pub maybe_description: Option<String>,
  /// How many people belong to the space (0 when the server doesn't say).
  #[serde(default)]
  pub member_count: u32,
  /// Who may join: an open space can be shared as a link, anyone in the company can join it.
  #[serde(default = "invite_only")]
  pub join_policy: JoinPolicy,
  /// Whether the user may add people to the space (the server checks again).
  #[serde(default)]
  pub can_add_members: bool,
  /// Whether the user may invite guests to the space (the server checks again).
  #[serde(default)]
  pub can_invite_guests: bool,
  /// Whether the user may change the space's name, picture, join policy and archive it (the
  /// server checks again).
  #[serde(default)]
  pub can_manage_space: bool,
  /// May delete the space with its channels (`delete_space`); the server's word.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub can_delete_space: bool,
  /// How many channels go with the space, for the confirmation.
  #[serde(default)]
  pub deleted_channel_count: u32,
  /// Whether the user may create channels in the space (guests may not; the server checks
  /// again).
  #[serde(default)]
  pub can_create_channels: bool,
  /// The user's role in the space; `None` where the user only belongs to channels moved into it.
  #[serde(default)]
  pub maybe_my_role: Option<SpaceRole>,
  /// The user's DMs and group DMs whose other people all belong to the space (#701), as far as
  /// the device knows the space's members. Each is still the one conversation Chats lists; the
  /// space only shows it too.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub direct_conversations: Vec<ConversationId>,
}

impl Space {
  /// Whether "Invite people" leads anywhere: adding members or guests, or sharing the link of an
  /// open space, which guests don't do (issue #691).
  pub fn can_invite(&self, is_guest: bool) -> bool {
    self.can_add_members || self.can_invite_guests || (!is_guest && self.join_policy == JoinPolicy::Open)
  }
}

/// A member of a channel with the role the member list holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelMember {
  pub user: UserId,
  pub role: ChannelRole,
  /// Who appointed `role`, as the signed role log this device verified says (issue #877). `None`
  /// where nothing verified says it: a member, a role only the server lists, a founder's own claim
  /// or a log accepted before this was recorded. Never the server's word.
  #[serde(default, rename = "appointer", skip_serializing_if = "Option::is_none")]
  pub maybe_appointer: Option<RoleAppointer>,
}

/// What a workspace admin looks at before signing a channel's roles where this device can't vouch
/// for them (e2ee.md §4.6.1, "Reading the log late").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRolesReview {
  /// Where the role log stood: signing is refused once it moved on.
  pub log_cursor: u64,
  /// This device can't vouch for what it has, or something contradicts it: the panel says so.
  #[serde(default)]
  pub needs_a_look: bool,
  /// Members whose devices said in a message that they are stuck on this channel's roles and asked
  /// for a review (issue #1264), until a reviewed list answers them. Their own claim.
  #[serde(default)]
  pub review_asked_by: Vec<UserId>,
  /// The roles this device's own snapshot gives. The list to sign comes from the member list, the
  /// server's word, so a row it doesn't have here is marked.
  pub snapshot: Vec<(UserId, ChannelRole)>,
  /// What this device can check of each listed person's key. Somebody not named here isn't checked
  /// yet, and can't be confirmed.
  #[serde(default)]
  pub key_marks: Vec<(UserId, RoleKeyMark)>,
}

/// What a device can say about the key a confirmed role would name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RoleKeyMark {
  /// As the signed roles have it, or checked against the encryption group or the roster.
  Checked,
  /// This device saw another key for the person than the signed roles name.
  Changed,
  /// This device can't check it: confirming is refused.
  Uncheckable,
}

/// The verified signer of the entry that gave a channel member their role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleAppointer {
  pub user: UserId,
  pub authority: AppointerAuthority,
}

/// On what authority the appointer signed: a workspace admin appointing a channel admin is not the
/// same trust as a channel admin doing so.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppointerAuthority {
  WorkspaceOwner,
  WorkspaceAdmin,
  ChannelAdmin,
}

/// A source of the integration bridge that posts into a channel, announced in the app
/// (docs/bridge.md, "Sources"). Only sources in force are listed; the token is never known again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationSource {
  pub id: teamcraft_proto::SourceId,
  pub name: String,
  pub kind: teamcraft_proto::SourceKind,
  pub created_by: UserId,
  pub created_at_ms: i64,
  /// Names the source's picture ([`crate::backend::ChatBackend::integration_source_picture`]).
  #[serde(rename = "picture_sha256", default, skip_serializing_if = "Option::is_none")]
  pub maybe_picture_sha256: Option<teamcraft_proto::SourcePictureHash>,
}

/// A source to announce: the app generated the token and keeps only its hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewIntegrationSource {
  pub id: teamcraft_proto::SourceId,
  pub name: String,
  pub kind: teamcraft_proto::SourceKind,
  pub token_sha256: teamcraft_proto::SourceTokenHash,
  pub options: teamcraft_proto::SourceOptions,
}

/// A member of a space as the space settings list them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceMember {
  pub user: UserId,
  pub display_name: String,
  pub is_guest: bool,
  /// An integration's bot account: listed as "Integration", without a role to change (issue
  /// #764); it is added and removed in the channels' integration settings.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_bot: bool,
  pub role: SpaceRole,
}

/// The member list of a space as far as the user may see it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "members", rename_all = "snake_case")]
pub enum SpaceRoster {
  /// Not loaded yet ([`crate::backend::ChatBackend::refresh_space_roster`]).
  #[default]
  Loading,
  /// The user may not see who is in the space (guests, people outside it).
  Hidden,
  Loaded(Vec<SpaceMember>),
}

/// An invitation by e-mail that nobody has signed in with yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingInvite {
  pub id: InviteId,
  pub email: String,
  pub role: SpaceRole,
  /// Whether the invitation e-mail went out, as far as this device knows (from creating it).
  #[serde(default)]
  pub mail: InviteMailState,
}

/// What this device knows of an invitation's e-mail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InviteMailState {
  /// Taken by the mail server, or not known (the invitation was created elsewhere).
  #[default]
  Sent,
  /// The mail server refused the e-mail or could not be reached: it can be sent again.
  NotSent,
  /// The server sends no invitation e-mail; the person applies it at sign-in.
  NoMailServer,
}

impl InviteMailState {
  /// The inviter should be told the e-mail did not go out.
  pub fn is_missing(self) -> bool {
    self != Self::Sent
  }

  /// Sending it again can help.
  pub fn can_resend(self) -> bool {
    self == Self::NotSent
  }
}

/// What a space from an older peer is taken for: nothing to share as a link.
fn invite_only() -> JoinPolicy {
  JoinPolicy::InviteOnly
}

/// Hue of a `#rrggbb` color, or `None` for anything else (and for greys, which have no hue).
pub fn hue_from_hex(color: &str) -> Option<u16> {
  let hex = color.strip_prefix('#')?;
  if hex.len() != 6 || !hex.is_ascii() {
    return None;
  }
  let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&hex[range], 16).ok().map(f32::from);
  let (r, g, b) = (channel(0..2)?, channel(2..4)?, channel(4..6)?);
  let (max, min) = (r.max(g).max(b), r.min(g).min(b));
  if (max - min).abs() < f32::EPSILON {
    return None;
  }
  let delta = max - min;
  let hue = if (max - r).abs() < f32::EPSILON {
    ((g - b) / delta).rem_euclid(6.0)
  } else if (max - g).abs() < f32::EPSILON {
    (b - r) / delta + 2.0
  } else {
    (r - g) / delta + 4.0
  };
  Some((hue * 60.0).round() as u16 % 360)
}

/// An open space the user is not in yet and may join.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinableSpace {
  pub id: SpaceId,
  pub name: String,
  #[serde(default)]
  pub maybe_description: Option<String>,
  /// Hue of the letter tile, as in [`Space::hue`].
  #[serde(default)]
  pub hue: u16,
  #[serde(default)]
  pub maybe_image_version: Option<String>,
  #[serde(default)]
  pub member_count: u32,
}

impl JoinableSpace {
  /// The space as its tile shows it (picture or letters); not one the user is in.
  pub fn tile(&self) -> Space {
    Space {
      id: self.id,
      name: self.name.clone(),
      hue: self.hue,
      maybe_color: None,
      maybe_image_version: self.maybe_image_version.clone(),
      unread_count: 0,
      mention_count: 0,
      maybe_description: self.maybe_description.clone(),
      member_count: self.member_count,
      join_policy: JoinPolicy::Open,
      can_add_members: false,
      can_invite_guests: false,
      can_manage_space: false,
      can_delete_space: false,
      deleted_channel_count: 0,
      can_create_channels: false,
      maybe_my_role: None,
      direct_conversations: Vec::new(),
    }
  }
}

/// Something about who is in a conversation's encryption group that the user should see or act
/// on (e2ee.md §4.6, removal order).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MembershipIssue {
  /// This device's removal of `user` (the user's own leave when it is them) is on its way.
  RemovalPending { user: UserId },
  /// That removal or leave was refused too often; "retry" ([`crate::backend::ChatBackend::retry_removal`]).
  RemovalFailed { user: UserId },
  /// An admin's removal from outside the group that can't be confirmed: the server lists `user`
  /// again, or somebody may have added them back since. "Remove" signs it afresh
  /// ([`crate::backend::ChatBackend::retry_removal`]), "keep" drops it
  /// ([`crate::backend::ChatBackend::discard_removal`]).
  RemovalUnconfirmed { user: UserId },
  /// The server lists the user but refuses this device the encryption group: new messages may be
  /// missing.
  GroupRefused,
  /// The group the server offered this device isn't the one the user's devices pinned for this
  /// channel (another founding, no anchor, or older than they saw): the device stays out, and the
  /// channel is unreachable here (e2ee.md §4.6.5, "Stripping and replacing").
  AnchorRefused,
  /// `user` hasn't set up the app yet; they are added to the encryption group (and get the
  /// messages) once their first device appears.
  WaitingForFirstDevice { user: UserId },
  /// `user` still had no device after the waiting time (`pending_addition_expiry`): they never set
  /// up the app. Their first device, should it appear, still gets them in.
  NeverSetUp { user: UserId },
  /// `user`'s devices have no key package left on the server; they are added once one of their
  /// devices comes online and uploads new ones.
  NoKeyPackage { user: UserId },
  /// None of `user`'s devices passed the checks (signed device list, credential), so they can't
  /// be added; a new device of theirs is tried again.
  DevicesUnverified { user: UserId },
  /// A DM this device opened waits for the welcome into the group the other side founded:
  /// "setting up encryption", with a retry ([`crate::backend::ChatBackend::retry_dm_setup`]).
  /// `remaining_ms` after it was read it becomes [`Self::EncryptionSetupFailed`]; the view reads
  /// the issues again then.
  EncryptionSetup {
    #[serde(default)]
    remaining_ms: u64,
  },
  /// That welcome didn't come in time; "retry" asks the members again.
  EncryptionSetupFailed,
  /// This device asked to be let into a channel's encryption group (a join, an admin's self-join)
  /// and no member has let it in yet; it asks again on its own (issue #907). Only messages from
  /// the join on become readable. `attempts` counts the requests posted; more than one means no
  /// member let it in within the retry interval (issue #908).
  WaitingForAdmission {
    #[serde(default = "one_attempt")]
    attempts: u32,
  },
  /// The import account is in this DM or notes while it imports their history (e2ee.md §4.10):
  /// it can read what is written here until the import is finished.
  ImportInProgress { importer: UserId },
  /// Somebody who is no participant of this DM is a member of it and can read it.
  ReadByOutsider { user: UserId },
  #[serde(other)]
  Unknown,
}

/// What this device holds of a channel's anchor (e2ee.md §4.6.5): the marks members and
/// workspace admins see.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelAnchorMarks {
  /// The listed name isn't the one the anchor holds: renamed on the server only, or by an app that
  /// couldn't sign it. A deletion then takes the retention on members' devices.
  #[serde(default)]
  pub is_name_stale: bool,
  /// Who signed the anchor's current name; `None` while the anchor doesn't verify here.
  #[serde(default)]
  pub maybe_name_set_by: Option<AnchorNameSetter>,
  /// The user's devices saw two sides of the anchor: it grants nothing (shown to workspace admins).
  #[serde(default)]
  pub maybe_fork: Option<AnchorFork>,
}

/// Who signed a channel's anchored name, and in which role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorNameSetter {
  pub user: UserId,
  pub role: AnchorNameRole,
}

/// The role a channel's anchored name was signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorNameRole {
  /// Named at the founding.
  Founder,
  ChannelAdmin,
  /// A workspace owner or admin.
  Workspace,
  /// A member: a deletion takes the retention on members' devices (D5).
  Member,
  #[serde(other)]
  Unknown,
}

/// What the user's devices saw two of in a channel's anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorFork {
  /// Two foundings: only a re-founding settles it.
  Founding,
  /// Two names or spaces for one version: a later rename or move settles it.
  Properties,
  #[serde(other)]
  Unknown,
}

/// What a `WaitingForAdmission` from a version before issue #908 meant: one request so far.
fn one_attempt() -> u32 {
  1
}

/// What kind of conversation a sidebar entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConversationKind {
  Public,
  Private,
  Direct,
  Group,
  /// Logs, bots and webhooks, shown in the compact log view.
  Integration,
}

impl ConversationKind {
  pub fn is_direct_like(self) -> bool {
    matches!(self, Self::Direct | Self::Group)
  }
}

/// Sidebar bucket a conversation is listed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SidebarCategory {
  Favorites,
  Channels,
  Integrations,
  DirectMessages,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
  pub id: ConversationId,
  /// `None` for DMs and group DMs, which live outside spaces.
  pub maybe_space: Option<SpaceId>,
  pub kind: ConversationKind,
  pub category: SidebarCategory,
  pub name: String,
  pub topic: String,
  pub member_ids: Vec<UserId>,
  pub unread_count: u32,
  pub mention_count: u32,
  pub is_favorite: bool,
  pub is_muted: bool,
  /// Whether the signed-in user may post (announcement and integration channels may forbid it).
  pub can_post: bool,
  /// An archived channel: read-only, and its last admin may leave (#1130).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_archived: bool,
  /// Holds imported history (e2ee.md §4.10): the last member's leave doesn't delete it.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_imported: bool,
  pub bookmarks: Vec<Bookmark>,
  /// The client is still catching up this conversation's history after being away (issue #247):
  /// what it shows may be incomplete.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_catching_up: bool,
  /// The version of the channel's picture (`GET /api/v1/conversations/{id}/image`), if it has one.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_image_version: Option<String>,
  /// The user's notes to themself (e2ee.md, "Notes to self"), from the DM's participants
  /// ([`teamcraft_proto::ConversationResponse::is_notes_to_self`]), not its current members.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_notes_to_self: bool,
  /// The channel permissions the server says the user holds here
  /// ([`teamcraft_proto::ConversationResponse::maybe_my_permissions`]); `None` when it didn't
  /// say (an older server), and the client evaluates the built-in scheme instead
  /// ([`crate::role_rules::RoleActor::maybe_granted`]). The UI offers an action only when it is
  /// in here (issue #691); the server checks every request again.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_permissions: Option<Vec<teamcraft_proto::Permission>>,
  /// A DM or group DM whose other people are all deactivated (issue #698): listed apart, after
  /// the active conversations; its history stays readable.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub has_only_deactivated_others: bool,
  /// The start of the unsent text in this conversation's own composer (#1220): the lists mark the
  /// conversation with it. A thread's draft doesn't count here, the thread lists mark those.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_draft_preview: Option<String>,
  /// Where the channel stands in the inactivity policy (issue #212); only the server's word for who
  /// may manage the channel. Read it through [`Conversation::inactivity_notice`].
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_inactivity: Option<teamcraft_proto::ChannelInactivityStatus>,
}

impl Conversation {
  /// Whether it is a channel of a space, the only kind with settings (topic, purpose, name): DMs,
  /// group DMs and meeting chats live outside spaces and the server refuses settings for them.
  pub fn has_channel_settings(&self) -> bool {
    !self.kind.is_direct_like() && self.maybe_space.is_some()
  }

  /// Whether anything in it waits to be read: the read marker has something to move past.
  pub fn has_unread(&self) -> bool {
    self.unread_count > 0 || self.mention_count > 0
  }

  /// Whether the user may react here (`add_reaction`, which an archived or a moderated channel
  /// takes away; issues #691, #758): the server's word, otherwise wherever the user may post.
  pub fn can_react(&self) -> bool {
    self
      .maybe_holds(&Permission::AddReaction)
      .unwrap_or(self.can_post)
  }

  /// Whether the user may send a poll here (`create_poll`, issue #2120; a poll is a post, so
  /// posting too): the server's word, otherwise everybody, as in the built-in scheme.
  pub fn can_create_poll(&self) -> bool {
    self.can_post && self.maybe_holds(&Permission::CreatePoll).unwrap_or(true)
  }

  /// Whether the user may pin messages and keep links and files as bookmarks (`manage_bookmarks`;
  /// a pin is sent as a message, so posting too): the server's word, otherwise everybody but
  /// guests, as in the built-in scheme.
  pub fn can_manage_bookmarks(&self, is_guest: bool) -> bool {
    self.can_post
      && self
        .maybe_holds(&Permission::ManageBookmarks)
        .unwrap_or(!is_guest)
  }

  /// Whether the user may change the channel itself, such as its name or archiving it
  /// (`manage_channel_properties`); never in DMs and group DMs. Without the server's word it is
  /// offered and the server decides.
  pub fn can_manage_channel(&self) -> bool {
    !self.kind.is_direct_like()
      && self
        .maybe_holds(&Permission::ManageChannelProperties)
        .unwrap_or(true)
  }

  /// Whether the user may delete the channel for everybody (`delete_channel`). Not undoable, so
  /// unlike [`Self::can_manage_channel`] it is offered only on the server's word.
  pub fn can_delete_channel(&self) -> bool {
    !self.kind.is_direct_like() && self.maybe_holds(&Permission::DeleteChannel).unwrap_or(false)
  }

  /// Whether the server says the user may add people to the channel (`manage_members`); never in
  /// DMs, and not without the server's answer (an older server), where the caller takes the way
  /// that needs no such right.
  pub fn can_add_members(&self) -> bool {
    !self.kind.is_direct_like() && self.maybe_holds(&Permission::ManageMembers).unwrap_or(false)
  }

  /// Whether the server says the user holds `permission` here; `None` when it didn't say.
  fn maybe_holds(&self, permission: &Permission) -> Option<bool> {
    self
      .maybe_permissions
      .as_ref()
      .map(|granted| granted.contains(permission))
  }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
  pub emoji: String,
  pub title: String,
  pub kind: BookmarkKind,
  /// The link of a [`BookmarkKind::Link`]; empty for files.
  #[serde(default)]
  pub url: String,
  /// The message whose file a [`BookmarkKind::File`] opens.
  #[serde(default)]
  pub maybe_message: Option<MessageId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BookmarkKind {
  Link,
  File,
}

/// Shows a message of an integration channel as one log line: the bridge writes `[LEVEL] text`
/// (or a bare `ERROR text`), which becomes a level and the text without the prefix. Lines without a
/// level are `info`.
///
/// A batch (several lines, usually in a code fence, see `docs/bridge.md`) keeps its lines as they
/// are with the fence removed; its level is the worst of its lines and [`crate::log::log_entries`]
/// splits it again for display.
pub fn as_log_line(mut message: Message) -> Message {
  if message.kind != MessageKind::User {
    return message;
  }
  if let Some(lines) = crate::log::batch_lines(&message.body).filter(|lines| lines.len() > 1) {
    message.kind = MessageKind::Log(crate::log::worst_level(&lines));
    message.body = lines.join("\n");
    return message;
  }
  let single_line =
    crate::log::batch_lines(&message.body).and_then(|mut lines| (lines.len() == 1).then(|| lines.remove(0)));
  let body = single_line.as_deref().unwrap_or(&message.body).trim_start();
  let (level, text) = match split_level(body) {
    Some((level, text)) => (level, text.to_owned()),
    None => (LogLevel::Info, body.to_owned()),
  };
  message.kind = MessageKind::Log(level);
  message.body = text;
  message
}

/// Turns a log line back into the chat message the bridge sent (the "chat" view of an integration
/// channel): a batch is a code block again, a single line gets its `[LEVEL]` prefix back.
pub fn as_chat_message(message: &mut Message) {
  let MessageKind::Log(level) = message.kind else {
    return;
  };
  message.body = if message.body.contains('\n') {
    format!("```\n{}\n```", message.body)
  } else {
    format!("[{}] {}", level.slug().to_uppercase(), message.body)
  };
  message.kind = MessageKind::User;
}

/// The level of a log line and the line without its level prefix. The shared detection
/// ([`teamcraft_proto::find_level`]) finds the level after a timestamp or host prefix too; only a
/// level that opens the line (`[ERROR] text`, `ERROR: text`) is cut off, since the row shows the
/// level as a colour. A level in the middle stays in the text, which keeps its time and context.
pub(crate) fn split_level(body: &str) -> Option<(LogLevel, &str)> {
  let found = teamcraft_proto::find_level(body)?;
  let is_leading = body[..found.range.start]
    .chars()
    .all(|c| matches!(c, '[' | '<' | '('));
  if !is_leading {
    return Some((found.level, body));
  }
  let rest = body[found.range.end..].trim_start_matches([']', '>', ')', ':']);
  Some((found.level, rest.trim_start()))
}

/// Which system event a system message reports; the text is built from i18n.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SystemEvent {
  Joined,
  Left,
  TopicChanged { topic: String },
  Renamed { name: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MessageKind {
  User,
  System(SystemEvent),
  /// A change to the conversation that is no join or leave (archived, made private or public,
  /// moved, a workspace admin who joined): a line reading the workspace event of the message's
  /// extras, whatever the join/leave setting says. Known from the message alone, so the row is a
  /// line before its extras arrive.
  Change,
  /// One line of an integration channel, rendered in the compact log view.
  Log(LogLevel),
  /// A call in the conversation, shown as a tile at its start (docs/notifications.md, "Calls in the
  /// timeline"). `author` is who started it.
  Call(CallTile),
}

/// What a call's tile in the timeline shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallTile {
  pub call: teamcraft_proto::CallId,
  pub state: CallTileState,
  /// The call rang the user and they never joined.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_missed: bool,
}

/// Whether a call goes on, as its tile shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CallTileState {
  /// Running: the tile offers to join.
  Ongoing,
  /// Over. `duration_ms` is absent when the server didn't record the end (a call it lost in a
  /// restart).
  Ended {
    #[serde(rename = "duration_ms", default, skip_serializing_if = "Option::is_none")]
    maybe_duration_ms: Option<u64>,
  },
}

/// The most people a [`Reaction`] names; the popover lists them all, a tooltip the first few.
pub const REACTORS_LIMIT: usize = 50;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reaction {
  /// The emoji, or a custom emoji's `:shortcode:`.
  pub emoji: String,
  pub count: u32,
  pub reacted_by_me: bool,
  /// Who reacted, the viewer first, then the oldest reaction first: at most [`REACTORS_LIMIT`]
  /// people, so a row stays cheap. `count` is the total; names beyond the list are "N others".
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub reactors: Vec<UserId>,
  /// A custom emoji (issue #207): its picture, shown when this device holds it.
  #[serde(rename = "custom", default, skip_serializing_if = "Option::is_none")]
  pub maybe_custom: Option<teamcraft_proto::CustomEmojiRef>,
}

/// Where a message is among a conversation's feed rows ([`crate::backend::ChatBackend::messages`]
/// counts them): what a jump to the message (search, link, activity) scrolls to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedPosition {
  /// The backend is still asking (a backend that answers asynchronously); asked again on change.
  Pending,
  /// The row's index in the feed.
  At(usize),
  /// The message is no feed row: a thread reply, deleted, hidden or not on this device.
  Absent,
}

/// Reactions of others to the user's own messages in a conversation that the user hasn't seen yet:
/// the conversation view's "jump to reaction" button (notifications.md, "Reactions to my
/// messages").
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnseenReactions {
  /// One per person, emoji and message.
  pub count: usize,
  /// The messages they react to, oldest first.
  pub messages: Vec<MessageId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
  pub id: MessageId,
  pub conversation: ConversationId,
  pub author: UserId,
  pub kind: MessageKind,
  pub sent_at: TimestampMs,
  pub body: String,
  pub is_edited: bool,
  pub reactions: Vec<Reaction>,
  pub reply_count: u32,
  /// Set on replies: the thread they belong to.
  pub maybe_thread: Option<ThreadId>,
  /// Imported from another chat (e2ee.md §4.10), as the import account states it: `author` is the
  /// original author when they have an account, `sent_at` the original time.
  #[serde(rename = "imported", default, skip_serializing_if = "Option::is_none")]
  pub maybe_imported: Option<ImportedMark>,
  /// Posted by an integration source: shown with this name and picture instead of the bot's, always
  /// with the bot badge (docs/bridge.md, "Source identity"). Only ever set on a bot's message.
  #[serde(rename = "source", default, skip_serializing_if = "Option::is_none")]
  pub maybe_source: Option<Box<MessageSource>>,
  /// Set while this device can't read the message (issue #888): a placeholder with the
  /// envelope's sender, time and thread, and an empty `body`. It fills in place once readable.
  #[serde(rename = "placeholder", default, skip_serializing_if = "Option::is_none")]
  pub maybe_placeholder: Option<Placeholder>,
  /// Handles of the user groups the sender's device expanded in this message (`@accounting`), from
  /// inside the ciphertext. The UI shows those words as group mentions.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub group_mentions: Vec<String>,
  /// The custom emoji the text names by `:shortcode:` (issue #207), from inside the ciphertext.
  /// The UI shows those words as the pictures this device holds.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub custom_emoji: Vec<teamcraft_proto::CustomEmojiRef>,
  /// The sender named this user among the people to notify: by `@username` or through a group
  /// they were in when it was sent.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub mentions_me: bool,
  /// A poll (issue #205): shown instead of `body`, which is the text versions before polls show.
  #[serde(rename = "poll", default, skip_serializing_if = "Option::is_none")]
  pub maybe_poll: Option<Box<crate::polls::PollView>>,
  /// A sticker (issue #2132): shown large instead of `body`, which is its fallback text, when this
  /// device holds the picture.
  #[serde(rename = "sticker", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sticker: Option<Box<teamcraft_proto::StickerRef>>,
  /// Set on this user's own confirmed messages: the ID the message was listed under while it waited
  /// in the outbox ([`pending_message_id`]). A list keys the row by `maybe_pending_id ?: id`, so
  /// the swap from the pending ID to the server's ID updates the row in place (issue #2744).
  #[serde(rename = "pending_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_pending_id: Option<MessageId>,
}

/// A user group this user may mention in a conversation (`use_group_mentions`) and who a mention
/// of it would reach, as the composer offers it. People who aren't in the conversation are never
/// mentioned, only counted for the hint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionableGroup {
  pub handle: String,
  /// The group's name; for a built-in group the UI shows its own translated name instead.
  pub name: String,
  #[serde(default)]
  pub kind: MentionableGroupKind,
  /// The group's members who are in the conversation, without the user.
  pub notified: Vec<UserId>,
  /// The group's members who aren't in the conversation.
  pub outside_count: u32,
}

/// What kind of group a [`MentionableGroup`] is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MentionableGroupKind {
  /// A user group admins (or the identity provider) maintain.
  #[default]
  Custom,
  /// The built-in `@admins`: the instance's active admins and owners.
  Admins,
}

/// The integration source a message shows, see [`Message::maybe_source`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSource {
  pub name: String,
  #[serde(rename = "picture_sha256", default, skip_serializing_if = "Option::is_none")]
  pub maybe_picture_sha256: Option<teamcraft_proto::SourcePictureHash>,
}

/// How far the conversations with messages waiting for keys have caught up (issue #888): each is
/// caught up once every message is readable or known to stay unavailable on this device. Shown as
/// "3 of 5 conversations caught up" while `caught_up < total`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyCatchUp {
  pub caught_up: usize,
  pub total: usize,
  /// The conversations with messages still waiting (not those only given up on).
  #[serde(default)]
  pub waiting: Vec<ConversationId>,
}

/// How far a conversation's history reaches beyond what this device holds, for the top of its list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OlderHistory {
  /// More may be on the server: a reader near the oldest row asks for it.
  Available,
  /// A page is on its way.
  Loading,
  /// The last request failed; the user can ask again, and the next connection does.
  Failed,
  /// Everything this device may see is here.
  #[default]
  Complete,
}

/// History this device never read between two rows it holds (#1156): a jump to a date read a page
/// of rows older than those held, and the feed shows them next to each other. A reader near it gets
/// its rows from the server ([`crate::backend::ChatBackend::fill_history_gap`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryGap {
  /// The newest message before it: what a request names it by.
  pub after: MessageId,
  /// Where it is in the feed: how many rows come before it.
  pub index: usize,
  /// How the conversation's last request for a hole stands: `Available`, `Loading` or `Failed`.
  pub status: OlderHistory,
}

/// Which side of a [`HistoryGap`] a page is read from: the reader's, so its rows arrive next to
/// what the reader looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapEdge {
  /// Its oldest messages, after the row before it: the reader reads down towards it.
  Older,
  /// Its newest messages, before the row after it: the reader reads up towards it.
  Newer,
}

/// How far the first sync of a newly set up device is, for the bar under the top bar. The core's
/// numbers: conversations, the only total known up front.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FirstSync {
  pub stage: FirstSyncStage,
  /// Conversations done in this stage.
  pub done: usize,
  /// Conversations in this stage; 0 until the list is here.
  pub total: usize,
  /// How far overall, from 0 to 1; `None` for an indeterminate bar (nothing finished yet).
  pub maybe_fraction: Option<f32>,
}

/// What the first sync is reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstSyncStage {
  /// The newest messages of every conversation.
  Newest,
  /// Older messages, in the background.
  Older,
}

/// Why a message shows as a placeholder (issue #888, e2ee.md §5, "History on a new device").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placeholder {
  /// Its key hasn't arrived on this device yet and may still come: "Waiting for this message".
  Waiting,
  /// No key is expected on this device: "Not available on this device".
  NotAvailable,
  /// It didn't decrypt with the key it names (damaged or tampered): "This message couldn't be
  /// decrypted".
  Failed,
  /// It is readable but has no content: a message whose files failed, sent by a version that
  /// didn't keep it back (#2820). "Message without content".
  Empty,
  /// A state of a newer version: shown like [`Self::NotAvailable`].
  #[serde(other)]
  Unknown,
}

/// Where an imported message came from, and who wrote it when that is nobody with an account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedMark {
  pub source: ImportedFrom,
  pub author: ImportedAuthorView,
  /// The import account, whose statement the origin is ("Imported from … by …").
  pub importer: UserId,
}

/// The chat system an imported message came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportedFrom {
  SynologyChat,
  #[serde(other)]
  Other,
}

/// Who wrote an imported message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImportedAuthorView {
  /// The message's `author`, an account.
  Person,
  /// Somebody without an account here: shown like a deleted account.
  Deleted,
  /// A bot or webhook of the old system, by its name there.
  Named { name: String },
}

/// Other people typing in one place right now (#882): a conversation itself, or with
/// `maybe_thread` a reply in one of its threads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypingNow {
  pub conversation: ConversationId,
  #[serde(default)]
  pub maybe_thread: Option<ThreadId>,
  pub users: Vec<UserId>,
}

/// A followed thread as listed in the threads inbox.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadSummary {
  pub conversation: ConversationId,
  pub root: Message,
  pub reply_count: u32,
  pub unread_replies: u32,
  pub last_reply_at: TimestampMs,
  pub participant_ids: Vec<UserId>,
  pub has_mention: bool,
}

impl ThreadSummary {
  /// An inbox row from the counts to show and the decrypted thread (root first): the one place
  /// that builds it, for the desktop and web list and for the phones' core (#2647). `None` while
  /// the root is not on this device.
  pub fn from_thread(
    conversation: ConversationId,
    counts: ThreadRowCounts,
    messages: &[Message],
  ) -> Option<Self> {
    let (root, replies) = messages.split_first()?;
    let mut participant_ids = vec![root.author];
    for reply in replies {
      if !participant_ids.contains(&reply.author) {
        participant_ids.push(reply.author);
      }
    }
    Some(Self {
      conversation,
      root: root.clone(),
      reply_count: counts.reply_count,
      unread_replies: counts.unread_count,
      last_reply_at: replies.last().map_or(root.sent_at, |reply| reply.sent_at),
      participant_ids,
      has_mention: counts.mention_count > 0,
    })
  }
}

/// The counts a thread row shows ([`ThreadSummary::from_thread`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadRowCounts {
  pub reply_count: u32,
  pub unread_count: u32,
  pub mention_count: u32,
}

/// An edit of a channel's notes that mentioned the user (issue #2361): what the desktop and web
/// apps notify of, opening the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMention {
  pub conversation: ConversationId,
  /// A further page; `None` for the channel's first one.
  #[serde(rename = "page", default, skip_serializing_if = "Option::is_none")]
  pub maybe_page: Option<teamcraft_proto::CanvasPageId>,
  pub by: UserId,
  /// The edit's message, as the server numbered it: newer ones have greater IDs.
  pub message: MessageId,
  pub at: TimestampMs,
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_outbox_message_shows_under_an_id_derived_from_its_client_id() {
    let id = ClientMessageId::from_bytes([9; 16]);
    let shown = pending_message_id(id);
    assert!(is_pending(shown));
    assert_eq!(shown, pending_message_id(id), "stable");
    assert_ne!(shown, pending_message_id(ClientMessageId::from_bytes([8; 16])));
    // Whatever the bytes: a positive snowflake with the pending bit.
    assert!(is_pending(pending_message_id(ClientMessageId::from_bytes(
      [255; 16]
    ))));
    assert!(is_pending(pending_message_id(ClientMessageId::from_bytes(
      [0; 16]
    ))));
  }

  #[test]
  fn hex_colors_have_a_hue_and_everything_else_none() {
    assert_eq!(hue_from_hex("#ff0000"), Some(0));
    assert_eq!(hue_from_hex("#00ff00"), Some(120));
    assert_eq!(hue_from_hex("#0000ff"), Some(240));
    assert_eq!(hue_from_hex("#808080"), None);
    assert_eq!(hue_from_hex("red"), None);
    assert_eq!(hue_from_hex("#ff00"), None);
    assert_eq!(hue_from_hex("#ffé0"), None);
  }

  #[test]
  fn spaces_from_older_snapshots_have_no_color_or_image() {
    let space: Space = serde_json::from_value(serde_json::json!({
      "id": "7", "name": "Project A", "hue": 10, "unread_count": 0, "mention_count": 0,
    }))
    .unwrap();
    assert_eq!(space.maybe_color, None);
    assert_eq!(space.maybe_image_version, None);
  }

  /// Issue #758: what a conversation offers the native apps, from the server's answer and without
  /// it (an older server).
  mod offered_actions {
    use super::*;

    #[test]
    fn the_servers_answer_decides() {
      let announcements = conversation(
        ConversationKind::Public,
        false,
        Some(vec![Permission::AddReaction]),
      );
      assert!(announcements.can_react());
      assert!(!announcements.can_manage_bookmarks(false));
      assert!(!announcements.can_manage_channel());
      let managed = conversation(
        ConversationKind::Private,
        true,
        Some(vec![
          Permission::CreatePost,
          Permission::ManageBookmarks,
          Permission::ManageChannelProperties,
        ]),
      );
      assert!(!managed.can_react(), "moderated: posting without reactions");
      assert!(
        managed.can_manage_bookmarks(true),
        "the answer counts, not the guess"
      );
      assert!(managed.can_manage_channel());
      let nothing = conversation(ConversationKind::Public, true, Some(Vec::new()));
      assert!(!nothing.can_react());
      assert!(!nothing.can_manage_bookmarks(false));
      assert!(!nothing.can_manage_channel());
    }

    #[test]
    fn without_an_answer_the_built_in_scheme_and_posting_decide() {
      let open = conversation(ConversationKind::Public, true, None);
      assert!(open.can_react());
      assert!(open.can_manage_bookmarks(false));
      assert!(!open.can_manage_bookmarks(true), "guests keep no bookmarks");
      assert!(open.can_manage_channel(), "offered; the server decides");
      let archived = conversation(ConversationKind::Public, false, None);
      assert!(!archived.can_react());
      assert!(!archived.can_manage_bookmarks(false));
    }

    #[test]
    fn direct_messages_have_no_channel_to_manage() {
      for kind in [ConversationKind::Direct, ConversationKind::Group] {
        let everything = conversation(kind, true, Some(vec![Permission::ManageChannelProperties]));
        assert!(!everything.can_manage_channel(), "{kind:?}");
        assert!(!conversation(kind, true, None).can_manage_channel(), "{kind:?}");
      }
    }

    fn conversation(
      kind: ConversationKind,
      can_post: bool,
      maybe_permissions: Option<Vec<Permission>>,
    ) -> Conversation {
      Conversation {
        maybe_draft_preview: None,
        maybe_inactivity: None,
        id: id_from_raw(1),
        maybe_space: None,
        kind,
        category: SidebarCategory::Channels,
        name: "news".into(),
        topic: String::new(),
        member_ids: Vec::new(),
        unread_count: 0,
        mention_count: 0,
        is_favorite: false,
        is_muted: false,
        can_post,
        bookmarks: Vec::new(),
        is_catching_up: false,
        maybe_image_version: None,
        is_notes_to_self: false,
        is_archived: false,
        is_imported: false,
        maybe_permissions,
        has_only_deactivated_others: false,
      }
    }
  }

  #[test]
  fn membership_issues_keep_their_wire_form_and_tolerate_new_kinds() {
    let issue = MembershipIssue::RemovalFailed { user: id_from_raw(7) };
    let json = serde_json::to_value(&issue).unwrap_or_default();
    assert_eq!(json["type"], "removal_failed");
    // Dropped in #661: an older core's leftover issue is ignored.
    assert_eq!(
      serde_json::from_value::<MembershipIssue>(serde_json::json!({ "type": "left_in_group", "user": "7" }))
        .ok(),
      Some(MembershipIssue::Unknown)
    );
    assert_eq!(
      serde_json::from_value::<MembershipIssue>(serde_json::json!({ "type": "group_refused" })).ok(),
      Some(MembershipIssue::GroupRefused)
    );
    assert_eq!(
      serde_json::from_value::<MembershipIssue>(serde_json::json!({ "type": "from_a_newer_core" })).ok(),
      Some(MembershipIssue::Unknown)
    );
    assert_eq!(
      serde_json::to_value(MembershipIssue::AnchorRefused).unwrap_or_default()["type"],
      "anchor_refused"
    );
  }

  #[test]
  fn anchor_marks_tolerate_what_a_newer_core_adds() {
    let marks: ChannelAnchorMarks = serde_json::from_value(serde_json::json!({
      "maybe_name_set_by": { "user": "7", "role": "a_newer_role" },
      "maybe_fork": "a_newer_fork",
    }))
    .unwrap_or_default();
    assert!(!marks.is_name_stale);
    assert_eq!(
      marks.maybe_name_set_by.map(|setter| setter.role),
      Some(AnchorNameRole::Unknown)
    );
    assert_eq!(marks.maybe_fork, Some(AnchorFork::Unknown));
  }

  #[test]
  fn pending_ids_are_recognized() {
    assert!(!is_pending(id_from_raw(42)));
    assert!(is_pending(id_from_raw(
      u64::try_from(PENDING_ID_BIT | 7).unwrap_or(0)
    )));
  }

  #[test]
  fn bridge_lines_become_log_lines() {
    let line = |body: &str| {
      as_log_line(Message {
        maybe_sticker: None,
        maybe_pending_id: None,
        id: id_from_raw(1),
        conversation: id_from_raw(2),
        author: id_from_raw(3),
        kind: MessageKind::User,
        sent_at: 0,
        body: body.to_owned(),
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
      })
    };
    assert_eq!(line("[ERROR] disk full").kind, MessageKind::Log(LogLevel::Error));
    assert_eq!(line("[ERROR] disk full").body, "disk full");
    assert_eq!(line("warning: slow query").kind, MessageKind::Log(LogLevel::Warn));
    assert_eq!(line("warning: slow query").body, "slow query");
    assert_eq!(line("started").kind, MessageKind::Log(LogLevel::Info));
    assert_eq!(line("started").body, "started");
    assert_eq!(line("[DEBUG]").body, "");
  }

  #[test]
  fn chat_view_restores_the_message_text() {
    let mut message = Message {
      maybe_sticker: None,
      maybe_pending_id: None,
      id: id_from_raw(1),
      conversation: id_from_raw(2),
      author: id_from_raw(3),
      kind: MessageKind::Log(LogLevel::Warn),
      sent_at: 0,
      body: "slow query".into(),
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
    };
    as_chat_message(&mut message);
    assert_eq!(
      (message.kind, message.body.as_str()),
      (MessageKind::User, "[WARN] slow query")
    );
    message.kind = MessageKind::Log(LogLevel::Error);
    message.body = "[INFO] a\n[ERROR] b".into();
    as_chat_message(&mut message);
    assert_eq!(message.body, "```\n[INFO] a\n[ERROR] b\n```");
  }

  #[test]
  fn initials_take_two_letters() {
    assert_eq!(initials("Ada Lovelace"), "AL");
    assert_eq!(initials("grace brewster murray hopper"), "GB");
    assert_eq!(initials("single"), "S");
    assert_eq!(initials(""), "");
  }

  #[test]
  fn expiry_slug_round_trips() {
    for expiry in StatusExpiry::ALL {
      assert_eq!(StatusExpiry::from_slug(expiry.slug()), expiry);
    }
  }

  /// The apps read call tiles from this JSON (docs/notifications.md, "Calls in the timeline").
  #[test]
  fn call_tiles_keep_their_wire_format() {
    let call: teamcraft_proto::CallId = serde_json::from_value(serde_json::json!("7")).unwrap();
    let ongoing = MessageKind::Call(CallTile {
      call,
      state: CallTileState::Ongoing,
      is_missed: false,
    });
    assert_eq!(
      serde_json::to_value(&ongoing).unwrap(),
      serde_json::json!({ "Call": { "call": "7", "state": { "state": "ongoing" } } })
    );
    let ended = MessageKind::Call(CallTile {
      call,
      state: CallTileState::Ended {
        maybe_duration_ms: Some(185_000),
      },
      is_missed: true,
    });
    let json = serde_json::json!({
      "Call": { "call": "7", "state": { "state": "ended", "duration_ms": 185_000 }, "is_missed": true }
    });
    assert_eq!(serde_json::to_value(&ended).unwrap(), json);
    assert_eq!(serde_json::from_value::<MessageKind>(json).unwrap(), ended);
  }
}
