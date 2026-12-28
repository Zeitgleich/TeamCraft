//! Errors of the client core.

use teamcraft_crypto::backup::BackupError;
use teamcraft_crypto::content_key::ContentKeyError;
use teamcraft_crypto::identity::IdentityError;
use teamcraft_crypto::key_bag::KeyBagError;
use teamcraft_crypto::membership::MembershipError;
use teamcraft_crypto::message::MessageError;
use teamcraft_crypto::mls::MlsError;
use teamcraft_proto::{ConversationId, DeviceId, UserId};

#[cfg(feature = "ui")]
use teamcraft_client_api::failure::{
  ActionFailure, CallFailure, FailureKind, IdentityResetFailure, LinkFailure, OrgRecoveryFailure,
};

use crate::api::ApiError;
#[cfg(feature = "ui")]
use crate::api::Interception;
use crate::store::StoreError;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
  #[error("synced settings would grow past their limit: {keys:?}")]
  SettingsTooLarge { keys: Vec<String> },
  #[error("local store: {0}")]
  Store(#[from] StoreError),
  /// The store holds the MLS record of a version before 1.0.9, and this process leaves moving it to
  /// the app ([`crate::client::ClientSettings::leaves_mls_upkeep_to_app`]).
  #[error("the app hasn't moved the MLS state of an older version yet")]
  MlsStateNotMoved,
  #[error("server: {0}")]
  Api(#[from] ApiError),
  #[error("push gateway: {0}")]
  PushGateway(String),
  #[error("MLS: {0}")]
  Mls(#[from] MlsError),
  #[error("message encryption: {0}")]
  Message(#[from] MessageError),
  #[error("identity: {0}")]
  Identity(#[from] IdentityError),
  #[error("backup key: {0}")]
  Backup(#[from] BackupError),
  #[error("key bag: {0}")]
  KeyBag(#[from] KeyBagError),
  #[error("content keys: {0}")]
  ContentKey(#[from] ContentKeyError),
  /// A calendar object, tombstone or protection record (docs/calendar.md §5).
  #[error("calendar: {0}")]
  CalendarCrypto(#[from] teamcraft_crypto::calendar::CalendarCryptoError),
  #[error("attachment: {0}")]
  Attachment(#[from] teamcraft_crypto::attachment::AttachmentError),
  #[error("workspace log: {0}")]
  WorkspaceLog(#[from] teamcraft_crypto::workspace::WorkspaceLogError),
  #[error("membership change: {0}")]
  Membership(#[from] MembershipError),
  #[error("device list: {0}")]
  DeviceList(#[from] teamcraft_crypto::device_list::DeviceListError),
  #[error("meeting admitters: {0}")]
  MeetingAdmitters(#[from] teamcraft_crypto::meeting_admitters::MeetingAdmittersError),
  #[error("meeting hosts: {0}")]
  MeetingHosts(#[from] teamcraft_crypto::meeting_hosts::MeetingHostsError),
  /// Only the meeting's organizer names its hosts or hands it over (#1720).
  #[error("only the organizer of the meeting of conversation {0} names its hosts")]
  NotMeetingOrganizer(ConversationId),
  /// A meeting's hosts are members the owners' signed roster vouches for, never a guest or
  /// somebody only the server calls a member (#1926).
  #[error("the signed roster doesn't vouch for user {0} as a member, so they can't host a meeting")]
  HostNotVouched(UserId),
  #[error("channel roles: {0}")]
  ChannelRoles(#[from] crate::channel_roles::ChannelRoleError),
  #[error("problem report: {0}")]
  BugReport(#[from] crate::client::BugReportError),
  #[error("this device is not enrolled yet")]
  NotEnrolled,
  /// A member's request on a meeting guest's page, whose build (teamcraft-ui, without `member`,
  /// #2571) doesn't carry the code for it.
  #[error("only a member's app does this, not a meeting guest's page")]
  MemberOnly,
  /// A recovery key that opens no recovery-kit wrap of the account: the account has none, or only
  /// those of other keys (an old or never saved kit; e2ee.md §6.5.5).
  #[error("this recovery key doesn't match the account's current recovery kit")]
  RecoveryKeyNotCurrent,
  /// The changed identity key the user accepted isn't the one the server shows by now (e2ee.md §3):
  /// they have to compare again.
  #[error("the changed identity key of {0} isn't the one that was compared")]
  NotTheShownKey(UserId),
  /// A reminder that can't be set like this (docs/reminders.md).
  #[cfg(feature = "ui")]
  #[error("the reminder can't be set: {}", .0.as_str())]
  ReminderRefused(teamcraft_client_api::reminders::ReminderRefusal),
  #[error("the account already has an identity key; recover it instead of enrolling anew")]
  AlreadyEnrolled,
  #[error("the server's identity key for this account doesn't match the recovered key bag")]
  IdentityMismatch,
  /// A linked or recovering device was told the account has no identity: it never creates one
  /// (security review B1).
  #[error("the server reports no identity key for this account, but this device expects one")]
  IdentityMissing,
  /// The server has no key bag for an enrolled account: uploading one now would bind it to no
  /// recovery factor, so the user sets a recovery passphrase again instead.
  #[error("the server has no key bag for this account; set a recovery passphrase again")]
  KeyBagMissing,
  /// The verified workspace policy lets members protect their backup only with a recovery kit
  /// (e2ee.md §6.5.8). The message starts with the server's stable code, which the UI localizes.
  #[error("recovery_passphrase_not_allowed: the workspace policy allows only a recovery kit")]
  PassphraseNotAllowed,
  /// Another device of the user replaced the backup key while this one changed a recovery factor;
  /// this device switched to the new key, and the change has to be made again (e2ee.md §6.6).
  #[error("another device replaced the backup key meanwhile; try again")]
  BackupKeyRotated,
  /// The backup is already wrapped with the most passkeys an account may have.
  #[error("at most {max} passkeys can protect the backup")]
  TooManyPasskeys { max: usize },
  /// The text is not a recovery key (a typo, another format); never echoes the text.
  #[error("recovery key: {0}")]
  RecoveryKeyInvalid(#[from] teamcraft_crypto::recovery_key::RecoveryKeyError),
  /// The two devices speak different versions of the device-linking protocol (e2ee.md §5).
  #[error("the other device uses device linking version {theirs}, this one {ours}; update both apps")]
  LinkVersionMismatch { ours: u32, theirs: u32 },
  /// The scanned or typed text is no device link code (another app's QR code, a cut-off paste).
  #[error("this is not a TeamCraft device link code; scan the code the new device shows")]
  LinkCodeInvalid,
  /// A signed-in device read a code a signed-in device shows for a new phone ("Link a phone"):
  /// the new device has to scan it (issue #998).
  #[error("this code adds a new device; scan it with the new device")]
  LinkCodeForNewDevice,
  /// The new device read a code another new device shows: a signed-in device has to scan it.
  #[error("this code comes from a new device; scan it with a device that is already signed in")]
  LinkCodeForSignedInDevice,
  /// The new device no longer waits for this code (it gave up, went to sleep or the code expired):
  /// joining its relay would only wait for nobody (issue #645).
  #[error("the new device is no longer waiting for this code; show a new code there and scan again")]
  LinkPeerGone,
  /// The other device stopped answering during the handshake.
  #[error("the other device did not answer in time; start linking again")]
  LinkTimedOut,
  /// The code expired before another device took it up; the new device shows a new one.
  #[error("nobody took up this code in time; show a new code")]
  LinkCodeExpired,
  /// The new device never confirmed the transfer (a lost frame, a closed relay or a timeout), even
  /// after the keys were sent again. On the new device: the keys never came (issue #2445).
  #[error("the new device did not confirm that it received the keys; link it again")]
  LinkNotConfirmed,
  /// The link request is gone: another device took it up, the new device gave up, or it expired.
  #[error("this device link request is no longer open")]
  LinkRequestGone,
  /// A device of the user denied this device's link request.
  #[error("a device of this account denied the request to link this device")]
  LinkDenied,
  /// The new device received the transfer but could not open the key bag in it.
  #[error("the new device could not open the keys it received; link it again")]
  LinkRejected,
  /// This device stopped waiting for the new device's receipt (the user closed the dialog, the app
  /// stopped). The keys were sent; whether they arrived is unknown.
  #[error("stopped waiting for the new device to confirm the keys")]
  LinkCancelled,
  /// The host's sync loop was told to stop (the app went to the background), so a catch-up ended
  /// between two conversations instead of finishing all of them (issue #1656). Nothing committed is
  /// lost: the connection's session is kept only after a complete sync, so the next connection
  /// syncs again, as after a dropped one.
  #[error("the sync stopped before its catch-up finished")]
  SyncStopping,
  /// The server gave this device the ID of another (or a revoked) device of the user.
  #[error("the server assigned device ID {0}, which the signed device list gives another device")]
  DeviceIdTaken(DeviceId),
  /// The server offered a key bag older than one this device already saw.
  #[error("the server offered key bag {offered}, older than {seen} seen before")]
  KeyBagRollback { seen: u64, offered: u64 },
  #[error("no verified key yet for device {device} of user {user}")]
  UnknownSender { user: UserId, device: DeviceId },
  /// The policy an admin edited is not the one this device verified: the server showed something
  /// else, or a newer policy arrived. Nothing is signed.
  #[error("the policy shown differs from the policy this device verified; reload the console and review it")]
  PolicyBaseMismatch,
  /// The roster change would leave nobody who can sign the next one; nothing is signed
  /// (admin.md §2.3). The message starts with the server's stable `last_owner` error code, which
  /// the UI localizes.
  #[error(
    "last_owner: the roster must keep at least one owner; add the new owner before removing the last one"
  )]
  LastOwner,
  /// The roster changed since the editor loaded it (another owner signed); nothing is signed. The
  /// message starts with a stable code the UI localizes.
  #[error("roster_changed: another owner changed the roster meanwhile; review the new one and edit it again")]
  RosterBaseMismatch,
  /// Only an owner of the verified roster signs the next roster or policy; nothing is signed. The
  /// message starts with a stable code the UI localizes.
  #[error("not_an_owner: only owners of the signed roster can sign it; this user is not one")]
  NotAnOwner,
  #[error("user {0} isn't an admin in the signed roster")]
  NotAnAdmin(UserId),
  /// An admin's request to join can't be approved on this device (admin.md §2.4.1): this device's
  /// own state disagrees with the server's request. The message starts with a stable code.
  #[error("join_request_not_approvable: {0}")]
  JoinRequestNotApprovable(JoinRequestRefusal),
  #[error("user {0} has no identity key yet (never enrolled)")]
  UnknownIdentity(UserId),
  /// The signed roster holds this user with an identity key this device can't use, and the new
  /// roster keeps them: their entry can't be signed again as it is, and it is never changed or
  /// dropped silently (issue #765). The message starts with a stable code the UI localizes.
  #[error(
    "roster_key_unusable: the signed roster's identity key of user {0} can't be used on this device; remove them explicitly, or let another owner sign"
  )]
  RosterKeyUnusable(UserId),
  #[error("conversation {0} has no MLS group on this device")]
  NoGroup(ConversationId),
  /// A call needs this device in the conversation's MLS group (e2ee.md §8), and it isn't yet:
  /// the welcome hasn't come, or another device of the user or a member has to let it in. Its
  /// failure kind is `CallFailure::EncryptionPending` ([`CoreError::to_failure`]).
  #[error("this device is not in the encryption group of conversation {0} yet")]
  CallEncryptionPending(ConversationId),
  #[error("conversation {0} is not a meeting chat")]
  NotAMeetingChat(ConversationId),
  /// A channel name breaks the rules every client checks (e2ee.md §4.6.5): the field shows it
  /// first, this is the backstop. The message starts with a stable code the UI localizes.
  #[error("channel_name_invalid: {0}")]
  ChannelName(#[from] teamcraft_proto::channel_name::ChannelNameError),
  /// New channels are founded anchored (e2ee.md §4.6.5, D2), and this device isn't on its own
  /// signed device list as far as it can read it: an anchor it signed would verify nowhere, so
  /// nothing was created. The message starts with a stable code.
  #[error(
    "own_device_list_missing: this device isn't on its own signed device list yet, so it can't create channels; try again later or link it again"
  )]
  OwnDeviceListMissing,
  /// Every device of the user runs an app from before the channel anchor, which can't be in an
  /// anchored channel (e2ee.md §4.6.5): they have to update first. Nothing was sent. The message
  /// starts with a stable code the UI localizes.
  #[error("must_update: the app of user {user} has to be updated before they can be added here")]
  MustUpdate { user: UserId, name: String },
  /// Somebody has no identity key yet, so nothing can be sealed for them: they never signed in to
  /// the app (docs/calendar.md §5.4).
  #[error("user {user} hasn't set up the app yet")]
  NotSetUp { user: UserId, name: String },
  /// Asked for a DM or group DM, the server answered with another kind of conversation (a
  /// channel, a meeting chat): a hostile or broken server. Nothing is set up or sent there.
  #[error("conversation {0} is no DM or group DM")]
  NotADirectConversation(ConversationId),
  /// Letting a guest into a meeting chat's group failed a check of the guest link (e2ee.md §4.6,
  /// "Meeting guests"): nothing was added.
  #[error("the guest cannot be let in: {0}")]
  GuestRefused(GuestRefusal),
  /// The call of `from` should move into `to`, but that doesn't check out: no member of `from`'s
  /// group announced it, or `to`'s group holds people the announcement didn't name.
  #[error("moving the call of {from} into {to} refused: {reason}")]
  CallMoveRefused {
    from: ConversationId,
    to: ConversationId,
    reason: &'static str,
  },
  #[error("conversation {0} has no content key on this device yet")]
  NoContentKey(ConversationId),
  #[error("gave up after {attempts} attempts: {reason}")]
  GaveUp { attempts: u32, reason: String },
  /// The server's answer to this device's last commit is still unknown (lost on the way); no new
  /// commit until it is resolved (e2ee.md §4.6).
  #[error("the outcome of this device's last commit in conversation {0} is not known yet")]
  CommitPending(ConversationId),
  /// A leave waits until its goodbye reached the server: once the removal is committed, the
  /// leaver can't write in the conversation any more (e2ee.md §4.6).
  #[error("the goodbye in conversation {0} hasn't reached the server yet")]
  GoodbyePending(ConversationId),
  /// This device stopped at a commit its strict channel's rule refused (e2ee.md §4.6.2, D4): no
  /// commit of its own until a channel admin or workspace admin continues the group.
  #[error("conversation {0} stopped at a refused membership change; an admin has to decide")]
  StrictStopped(ConversationId),
  /// Strict membership rules are for private channels only: never a DM, a meeting chat, the notes
  /// or a public channel, and a strict channel turns strict off before it is made public (e2ee.md
  /// §4.6.2).
  #[error("conversation {0} can't be a strict channel")]
  NotStrictCapable(ConversationId),
  /// Continuing a strict channel's group, or taking a member's welcome back into one, isn't open to
  /// this device yet.
  #[error("not possible in strict channel {0} now: {1}")]
  StrictNotNow(ConversationId, &'static str),
  #[error("gateway: {0}")]
  Gateway(String),
  /// A browser API failed or is missing (no service worker, permission denied, ...).
  #[error("browser: {0}")]
  Browser(String),
  /// A workspace admin's role change stands on the server, but this device can't stand behind it, so
  /// members' apps don't count it (e2ee.md §4.6.1).
  #[error("the role changed on the server, but this device could not confirm it for the channel's members")]
  RoleChangeNotConfirmed,
  /// An account was deleted, but in these channels its successor as channel admin stands on the
  /// server only: this device couldn't sign the role in a way members accept (issue #2784). Names
  /// the channels, for the admin to have a workspace admin in them sign it.
  #[error("the account was deleted; the new channel admin is not confirmed in: {}", channels.join(", "))]
  HandoverNotConfirmed { channels: Vec<String> },
  /// Finishing an organization recovery this device no longer holds: its core restarted and the
  /// one-time request key went with it (e2ee.md §6.3.1). Ask again.
  #[error("org_recovery_lost: this device no longer holds the recovery request; ask again")]
  OrgRecoveryLost,
  /// A step of an encryption reset that this device refuses (e2ee.md §6.7).
  #[error("identity_reset: {0}")]
  IdentityReset(#[from] IdentityResetRefusal),
  /// An admin's side of an organization recovery that this device refuses (e2ee.md §6.3.1).
  #[error("org_recovery: {0}")]
  OrgRecovery(#[from] OrgRecoveryRefusal),
  /// The app asked for something that can't be done as asked (a caller bug or stale UI state).
  #[error("invalid request: {0}")]
  InvalidRequest(String),
  /// Writing a file on this device failed (a download into the folder or file the user picked):
  /// the operating system's reason, without the path, which names the file.
  #[error("writing the file on this device failed: {0}")]
  LocalFile(#[source] std::io::Error),
  #[error("local data is unreadable: {0}")]
  Corrupt(String),
}

/// Why the local data can't be opened with this version, now or after a restart (issue #160).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnreadableStore {
  /// The file is damaged, or its key doesn't open it (the keystore lost or replaced it).
  Damaged,
  /// A newer version of the app changed its layout.
  NewerVersion,
}

/// Why this device doesn't approve an admin's request to join (admin.md §2.4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JoinRequestRefusal {
  /// The verified policy doesn't ask for an owner's approval (any more).
  #[error("the verified policy doesn't ask for an owner's approval")]
  PolicyWithoutApproval,
  /// Not a private, unarchived channel this device knows: a DM, a meeting chat, or unknown.
  #[error("only requests to join a private channel are approved")]
  NotAPrivateChannel,
  /// This device's verified channel roles don't make the approving owner an admin of the channel:
  /// members refuse an admin's addition by anybody else (issue #380, e2ee.md §4.6.1). A signed
  /// admin or a workspace admin signs the role first.
  #[error("this user's owner role in the channel isn't signed")]
  OwnerRoleNotSigned,
  /// Signed entries prove the server shows members different role logs of the channel: the owner
  /// may have been demoted without being told. Refused until a workspace admin's reviewed list
  /// (e2ee.md §4.6.3, D3).
  #[error("signed entries show the server gives members different role logs of this channel")]
  RolesDisputed,
}

/// Why this device refuses a step of an encryption reset (e2ee.md §6.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdentityResetRefusal {
  /// Only an admin of a fresh signed roster resets, and only an owner somebody on the roster.
  #[error("this user may not reset that person's encryption")]
  NotAllowed,
  /// The person never set the app up, or was reset and didn't sign in since.
  #[error("the person has no encryption to reset")]
  NothingToReset,
  /// The server names another key than the one this device trusts: compare it first.
  #[error("the person's key changed and this device doesn't trust the new one")]
  KeyNotTrusted,
  /// The reset is no longer at the point the step needs.
  #[error("the reset is no longer open for that")]
  NotOpen,
  /// The code the person read out isn't the new key's.
  #[error("the code doesn't match the person's new key")]
  CodeMismatch,
}

/// Why this device refuses to take part in, or to set up, an organization recovery (e2ee.md §6.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OrgRecoveryRefusal {
  /// The code the person read out isn't the one of the key the server names.
  #[error("the code doesn't match the request")]
  CodeMismatch,
  /// The request is closed: answered, withdrawn or expired.
  #[error("the request is no longer open")]
  RequestClosed,
  /// Nobody approves their own recovery.
  #[error("nobody approves their own recovery")]
  OwnRequest,
  /// The verified policy has recovery switched off for the person.
  #[error("the signed policy doesn't cover this person")]
  NotCovered,
  /// The person's backup key is wrapped to an org key no verified roster ever named.
  #[error("the org key of the request was never in a signed roster")]
  UnknownOrgKey,
  /// This device holds no share of the org key (it was set up after the shares were made).
  #[error("this device holds no recovery share")]
  NoShare,
  /// The shares don't make the org key, or it doesn't open the person's backup key.
  #[error("the shares don't open the backup key")]
  SharesUnusable,
  /// Fewer admins with a verified device than a recovery needs.
  #[error("{available} of {required} admins needed have a verified device")]
  TooFewAdmins { required: u8, available: u8 },
}

impl CoreError {
  /// Whether opening the local data failed in a way a retry won't fix: the app asks the user to
  /// set the device up again (or to update), never just "failed" (issue #160). Only meaningful
  /// for errors of opening the store and the client on it.
  pub fn unreadable_store(&self) -> Option<UnreadableStore> {
    match self {
      Self::Store(StoreError::NewerSchema { .. }) => Some(UnreadableStore::NewerVersion),
      // A key bag or device certificate a newer version wrote is not damage (#2707).
      error if error.needs_newer_app() => Some(UnreadableStore::NewerVersion),
      Self::Store(error) if error.is_unreadable() => Some(UnreadableStore::Damaged),
      // Records that don't decode, or an account whose key bag doesn't open with its own key.
      Self::Corrupt(_) | Self::KeyBag(_) | Self::Identity(_) => Some(UnreadableStore::Damaged),
      _ => None,
    }
  }

  /// Whether the data is in a format a newer version of the app wrote, which this one can't read
  /// (#2707): the app has to update, the data is neither damaged nor tampered with.
  pub fn needs_newer_app(&self) -> bool {
    match self {
      Self::Store(StoreError::NewerSchema { .. }) => true,
      Self::KeyBag(error) => error.is_from_newer_version(),
      Self::Message(error) => error.is_from_newer_version(),
      Self::Identity(error) => error.is_from_newer_version(),
      Self::Backup(error) => error.is_from_newer_version(),
      Self::Membership(error) => error.is_from_newer_version(),
      Self::DeviceList(error) => error.is_from_newer_version(),
      Self::MeetingAdmitters(error) => error.is_from_newer_version(),
      Self::CalendarCrypto(error) => error.is_from_newer_version(),
      Self::Attachment(error) => error.is_from_newer_version(),
      _ => false,
    }
  }

  /// Worth retrying later without changes (offline, server overloaded).
  pub fn is_transient(&self) -> bool {
    match self {
      Self::Api(error) => error.is_transient(),
      Self::CommitPending(_) | Self::GoodbyePending(_) => true,
      _ => false,
    }
  }

  /// See [`ApiError::is_retry_later`].
  pub fn is_retry_later(&self) -> bool {
    matches!(self, Self::Api(error) if error.is_retry_later())
  }

  /// See [`ApiError::is_sign_in_required`].
  pub fn is_sign_in_required(&self) -> bool {
    matches!(self, Self::Api(error) if error.is_sign_in_required())
  }

  /// See [`ApiError::is_refused_token`].
  pub fn is_refused_token(&self) -> bool {
    matches!(self, Self::Api(error) if error.is_refused_token())
  }

  /// The server won't take the key bag at its size (`limits.max_key_bag_bytes`).
  pub fn is_key_bag_refused(&self) -> bool {
    matches!(self, Self::Api(error) if error.error_code() == Some(&teamcraft_proto::ErrorCode::PayloadTooLarge))
  }

  /// The failure as the UI words it (issue #322): the server's error code, an unreachable server,
  /// or anything else with this error's text as the detail.
  #[cfg(feature = "ui")]
  pub fn to_failure(&self) -> ActionFailure {
    let kind = match self {
      Self::Api(error @ (ApiError::Network(_) | ApiError::Status { .. })) if error.is_unreachable() => {
        FailureKind::Network
      },
      Self::Api(ApiError::Intercepted { kind, .. }) => match kind {
        Interception::CaptivePortal => FailureKind::CaptivePortal,
        Interception::UntrustedCertificate => FailureKind::UntrustedCertificate,
        Interception::ProofRefused => FailureKind::Server(teamcraft_proto::ErrorCode::InvalidDpopProof),
      },
      Self::Api(error) => error
        .error_code()
        .map_or(FailureKind::Other, |code| FailureKind::Server(code.clone())),
      Self::CallEncryptionPending(_) => FailureKind::Call(CallFailure::EncryptionPending),
      Self::LinkCodeInvalid => FailureKind::Link(LinkFailure::CodeInvalid),
      Self::LinkCodeForNewDevice => FailureKind::Link(LinkFailure::ForNewDevice),
      Self::LinkCodeForSignedInDevice => FailureKind::Link(LinkFailure::ForSignedInDevice),
      Self::LinkVersionMismatch { .. } => FailureKind::Link(LinkFailure::OtherVersion),
      Self::LinkPeerGone => FailureKind::Link(LinkFailure::PeerGone),
      Self::LinkTimedOut => FailureKind::Link(LinkFailure::TimedOut),
      Self::LinkCodeExpired => FailureKind::Link(LinkFailure::CodeExpired),
      Self::LinkDenied => FailureKind::Link(LinkFailure::Denied),
      Self::LinkNotConfirmed | Self::LinkRejected => FailureKind::Link(LinkFailure::NotConfirmed),
      Self::LinkRequestGone => FailureKind::Link(LinkFailure::RequestGone),
      Self::CallMoveRefused { .. } => FailureKind::Call(CallFailure::MoveRefused),
      Self::PassphraseNotAllowed => {
        FailureKind::Server(teamcraft_proto::ErrorCode::RecoveryPassphraseNotAllowed)
      },
      Self::RoleChangeNotConfirmed => FailureKind::RoleChangeNotConfirmed,
      Self::IdentityReset(refusal) => FailureKind::IdentityReset(match refusal {
        IdentityResetRefusal::NotAllowed => IdentityResetFailure::NotAllowed,
        IdentityResetRefusal::NothingToReset => IdentityResetFailure::NothingToReset,
        IdentityResetRefusal::KeyNotTrusted => IdentityResetFailure::KeyNotTrusted,
        IdentityResetRefusal::NotOpen => IdentityResetFailure::NotOpen,
        IdentityResetRefusal::CodeMismatch => IdentityResetFailure::CodeMismatch,
      }),
      Self::OrgRecovery(refusal) => match refusal {
        OrgRecoveryRefusal::CodeMismatch => FailureKind::OrgRecovery(OrgRecoveryFailure::CodeMismatch),
        OrgRecoveryRefusal::RequestClosed => FailureKind::OrgRecovery(OrgRecoveryFailure::RequestClosed),
        OrgRecoveryRefusal::NoShare => FailureKind::OrgRecovery(OrgRecoveryFailure::NoShare),
        OrgRecoveryRefusal::NotCovered => FailureKind::OrgRecovery(OrgRecoveryFailure::NotCovered),
        OrgRecoveryRefusal::TooFewAdmins { .. } => FailureKind::OrgRecovery(OrgRecoveryFailure::TooFewAdmins),
        OrgRecoveryRefusal::OwnRequest
        | OrgRecoveryRefusal::UnknownOrgKey
        | OrgRecoveryRefusal::SharesUnusable => FailureKind::Other,
      },
      Self::RecoveryKeyNotCurrent => FailureKind::RecoveryKeyNotCurrent,
      Self::NotTheShownKey(_) => FailureKind::NotTheShownKey,
      Self::ReminderRefused(refusal) => FailureKind::Reminder(*refusal),
      Self::BugReport(error) => match error.blocker() {
        Some(blocker) => FailureKind::BugReport(blocker),
        None => FailureKind::Other,
      },
      Self::JoinRequestNotApprovable(JoinRequestRefusal::RolesDisputed) => FailureKind::ChannelRolesDisputed,
      // The message names the channels: the detail is their names.
      Self::HandoverNotConfirmed { channels } => {
        return ActionFailure::new(FailureKind::HandoverNotConfirmed, channels.join(", "));
      },
      // The message names the person: the detail is their name.
      Self::MustUpdate { name, .. } => return ActionFailure::new(FailureKind::MustUpdate, name.clone()),
      Self::NotSetUp { name, .. } => return ActionFailure::new(FailureKind::NotSetUp, name.clone()),
      _ => FailureKind::Other,
    };
    ActionFailure::new(kind, self.to_string())
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::ErrorCode;

  use super::*;

  #[test]
  fn data_from_a_newer_version_asks_for_an_update_and_is_not_damage() {
    let newer = CoreError::KeyBag(KeyBagError::UnsupportedVersion(4));
    assert!(newer.needs_newer_app());
    assert_eq!(newer.unreadable_store(), Some(UnreadableStore::NewerVersion));
    let damaged = CoreError::KeyBag(KeyBagError::DecryptionFailed);
    assert!(!damaged.needs_newer_app());
    assert_eq!(damaged.unreadable_store(), Some(UnreadableStore::Damaged));
    // A version older than any this reads is refused, not a reason to update.
    assert!(!CoreError::Message(MessageError::UnsupportedVersion(1)).needs_newer_app());
  }

  #[test]
  fn the_non_owner_refusal_carries_its_stable_code() {
    assert!(CoreError::NotAnOwner.to_string().starts_with("not_an_owner:"));
    let user = <UserId as teamcraft_proto::Id>::from_snowflake(teamcraft_proto::Snowflake::new(2).unwrap());
    assert!(
      CoreError::RosterKeyUnusable(user)
        .to_string()
        .starts_with("roster_key_unusable:")
    );
    assert!(
      CoreError::RosterBaseMismatch
        .to_string()
        .starts_with("roster_changed:")
    );
  }

  #[cfg(feature = "ui")]
  #[test]
  fn failures_keep_the_server_code_and_tell_network_errors_apart() {
    use teamcraft_client_api::failure::FailureKind;

    let refused = CoreError::Api(ApiError::status(
      400,
      ErrorCode::NotSpaceMember,
      "not in the space",
    ));
    assert_eq!(
      refused.to_failure().kind,
      FailureKind::Server(ErrorCode::NotSpaceMember)
    );
    let offline = CoreError::Api(ApiError::Network("offline".into()));
    assert_eq!(offline.to_failure().kind, FailureKind::Network);
    // A proxy answering for a server that restarts: the connection state, not a failed action.
    let restarting = CoreError::Api(ApiError::Status {
      status: 502,
      maybe_body: None,
      maybe_retry_after: None,
    });
    assert_eq!(restarting.to_failure().kind, FailureKind::Network);
    let storage_down = CoreError::Api(ApiError::status(503, ErrorCode::Unavailable, "storage"));
    assert_eq!(
      storage_down.to_failure().kind,
      FailureKind::Server(ErrorCode::Unavailable)
    );
    let portal = CoreError::Api(ApiError::Intercepted {
      kind: crate::api::Interception::CaptivePortal,
      detail: "HTML".into(),
    });
    assert_eq!(portal.to_failure().kind, FailureKind::CaptivePortal);
    assert_eq!(CoreError::NotEnrolled.to_failure().kind, FailureKind::Other);
  }

  #[test]
  fn the_last_owner_refusal_carries_the_stable_code() {
    let text = CoreError::LastOwner.to_string();
    assert!(
      text.starts_with(&format!("{}:", ErrorCode::LastOwner.as_str())),
      "{text}"
    );
  }
}

/// Why a guest was not let into a meeting chat's group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GuestRefusal {
  /// The server offers another identity key for the guest than the one pinned before.
  #[error("the guest's identity key changed while they were let in")]
  KeyChanged,
  /// Only the meeting organizer's devices, those of the co-hosts and of the admitters the organizer
  /// signed let guests into the encryption: a guest accepts a welcome from nobody else (the
  /// fingerprint in the link, the host lists and the admitters that key's chain signed).
  #[error(
    "only the organizer's devices, the co-hosts and the admitters the organizer named can let guests in"
  )]
  NotAnAdmitter,
  /// The key the server presents for the guest is not the one their page reported with its device.
  #[error("the guest's identity key is not the one their device reported")]
  NotTheKnockingKey,
  /// The server calls somebody in the lobby a member, but the signed roster doesn't vouch for them
  /// and they reported no key to be let in as a guest with (#1873).
  #[error("the signed roster doesn't confirm this member yet")]
  NotASignedMember,
  /// The guest has not enrolled a device yet.
  #[error("the guest has no identity key yet")]
  NotEnrolled,
}
