use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;

wire_enum! {
  /// Stable machine-readable error identifiers. Values are part of the API and never change.
  pub enum ErrorCode {
    InvalidRequest => "invalid_request",
    Unauthorized => "unauthorized",
    InvalidToken => "invalid_token",
    /// The session was ended before its token ran out (signed out at the identity provider or on
    /// another device). Like `invalid_token`, but the client can say why.
    SessionEnded => "session_ended",
    /// The session policy's idle timeout or longest session ran out.
    SessionTimedOut => "session_timed_out",
    /// The DPoP proof needs the server's current nonce: try again with the `DPoP-Nonce` it sent
    /// (RFC 9449 §8). Not a failure; the session is fine.
    UseDpopNonce => "use_dpop_nonce",
    /// The DPoP proof was refused (wrong method, URL, token, key or time, or used already).
    InvalidDpopProof => "invalid_dpop_proof",
    /// The server takes this token only together with a DPoP proof, or only bound to a key.
    DpopRequired => "dpop_required",
    NoTeamcraftRole => "no_teamcraft_role",
    /// The account is deactivated (suspended by an admin or the identity provider); signing in is
    /// refused until it is reactivated.
    AccountDeactivated => "account_deactivated",
    /// The token comes from a sign-in before the account was deleted (admin.md §3.2.1); signing
    /// in again creates a new account.
    AccountDeleted => "account_deleted",
    Forbidden => "forbidden",
    UserNotFound => "user_not_found",
    SpaceNotFound => "space_not_found",
    ChannelNotFound => "channel_not_found",
    DeviceNotFound => "device_not_found",
    DeviceLinkNotFound => "device_link_not_found",
    CategoryNotFound => "category_not_found",
    InviteNotFound => "invite_not_found",
    IdentityKeyNotFound => "identity_key_not_found",
    KeyBagNotFound => "key_bag_not_found",
    DeviceListNotFound => "device_list_not_found",
    /// No member published the MLS group information for the group's current epoch yet.
    MlsGroupInfoNotFound => "mls_group_info_not_found",
    AttachmentNotFound => "attachment_not_found",
    BackgroundNotFound => "background_not_found",
    CallNotFound => "call_not_found",
    MeetingNotFound => "meeting_not_found",
    /// The organizer published no signed list of who may let guests in yet (e2ee.md §4.6).
    MeetingAdmittersNotFound => "meeting_admitters_not_found",
    BotNotFound => "bot_not_found",
    AvatarNotFound => "avatar_not_found",
    SpaceImageNotFound => "space_image_not_found",
    ChannelImageNotFound => "channel_image_not_found",
    AnnouncementNotFound => "announcement_not_found",
    RecoveryRequestNotFound => "recovery_request_not_found",
    WebhookNotFound => "webhook_not_found",
    /// No such SCIM client (docs/provisioning.md §7).
    ScimClientNotFound => "scim_client_not_found",
    /// The admin's request to join a private channel is no longer open: decided (on another
    /// device or by another owner), withdrawn or expired (admin.md §2.4).
    AdminJoinRequestNotFound => "admin_join_request_not_found",
    /// The admin's last request to join the channel was declined or withdrawn; they can ask again
    /// once it would have expired (admin.md §2.4.1).
    AdminJoinRequestTooSoon => "admin_join_request_too_soon",
    ShareUnavailable => "share_unavailable",
    LocalAccountsDisabled => "local_accounts_disabled",
    /// The signed workspace policy lets members protect their key backup only with a recovery kit:
    /// a new or changed recovery passphrase is refused (e2ee.md §6.5.8).
    RecoveryPassphraseNotAllowed => "recovery_passphrase_not_allowed",
    /// The signed workspace policy does not let members replace the name from the identity provider
    /// (`directory.allow_display_name_override`).
    DisplayNameOverrideNotAllowed => "display_name_override_not_allowed",
    /// The workspace takes pictures from the identity provider and doesn't let people replace the
    /// provider's picture (`directory.avatar_source`, issue #2071).
    AvatarFromIdentityProvider => "avatar_from_identity_provider",
    /// An invitation for the address is open in the space already; revoke it to invite anew.
    InviteAlreadyOpen => "invite_already_open",
    /// No OpenRouter API key is stored for the notetaker (admin.md §3.7).
    NotetakerKeyNotFound => "notetaker_key_not_found",
    UserGroupNotFound => "user_group_not_found",
    CustomEmojiNotFound => "custom_emoji_not_found",
    /// Another custom emoji of the workspace has this shortcode.
    CustomEmojiNameTaken => "custom_emoji_name_taken",
    /// No sticker pack with this key, or no such picture (issue #2132).
    StickerPackNotFound => "sticker_pack_not_found",
    /// The server holds a newer version of the pack: read it again and sign on top of it.
    StickerPackStale => "sticker_pack_stale",
    MfaRequired => "mfa_required",
    /// The message isn't held any more, or isn't the caller's (docs/scheduled-messages.md).
    ScheduledMessageNotFound => "scheduled_message_not_found",
    /// The workspace doesn't allow scheduling messages.
    ScheduledMessagesDisabled => "scheduled_messages_disabled",
    /// The caller holds as many scheduled messages as the workspace allows.
    ScheduledMessageLimit => "scheduled_message_limit",
    /// The time has passed or lies beyond the workspace's horizon.
    ScheduledTimeInvalid => "scheduled_time_invalid",
    /// An anonymous poll has no ballot box yet: its sender's device opens it once the poll is
    /// sent (e2ee.md §4.12.1).
    BallotBoxNotFound => "ballot_box_not_found",
    /// The poll is closed: it takes no ballot any more.
    PollClosed => "poll_closed",
    /// No such calendar, or the caller may not read it (docs/calendar.md §4).
    CalendarNotFound => "calendar_not_found",
    /// The sync token is older than the deletions the server still keeps, or unknown: list the
    /// calendar fully (`GET /calendars/{id}/objects`) and sync on from that listing's token.
    CalendarSyncTokenExpired => "calendar_sync_token_expired",
    /// As many calendars, or objects in one calendar, as the workspace allows.
    CalendarLimit => "calendar_limit",
    /// The calendar is archived: its objects can't be written until it is restored.
    CalendarArchived => "calendar_archived",
    /// The calendar is shared with people (docs/calendar.md §5.4): it takes entries sealed in its
    /// group only, and can't be opened for calendar apps.
    CalendarShared => "calendar_shared",
    /// The calendar is open for calendar apps (CalDAV), so it can't be shared with people.
    CalendarServerReadable => "calendar_server_readable",
    /// The user's default personal calendar can't be deleted.
    CalendarIsDefault => "calendar_is_default",
    /// No such app password or subscribe link of the caller (docs/calendar.md §7.2).
    CalendarAccessNotFound => "calendar_access_not_found",
    /// The signed workspace policy doesn't allow this calendar to be readable by the server
    /// (`calendar_caldav`), or doesn't allow subscribe links (`calendar_subscribe_links`).
    CaldavNotAllowed => "caldav_not_allowed",
    /// The signed workspace policy turned e-mail reminders off (`calendar_email_reminders`);
    /// cancelling (an empty set) still works (docs/calendar.md §8.2).
    EmailRemindersOff => "email_reminders_off",
    /// The server can't send this user mail (no mail server for their brand); try again later.
    EmailRemindersUnavailable => "email_reminders_unavailable",
    /// The account has no e-mail address to remind by.
    EmailRemindersNoAddress => "email_reminders_no_address",
    /// The user waits for as many e-mail reminders as the server allows
    /// (`[limits] max_email_reminders_per_user`).
    EmailReminderLimit => "email_reminder_limit",
    Conflict => "conflict",
    EpochConflict => "epoch_conflict",
    VersionConflict => "version_conflict",
    /// A roster change would leave the workspace without an owner (admin.md §2.3).
    LastOwner => "last_owner",
    /// An admin can't delete their own account.
    CannotDeleteSelf => "cannot_delete_self",
    /// Another device is removing this leaver from the encryption groups (docs/provisioning.md §3.2).
    LeaverClaimed => "leaver_claimed",
    /// An admin is resetting the person's encryption and hasn't finished (e2ee.md §6.7).
    EncryptionResetRunning => "encryption_reset_running",
    /// The person has another reset, or this one is past the point where it could be changed.
    EncryptionResetChanged => "encryption_reset_changed",
    /// The person's encryption was reset after this sign-in: only a newer one may set it up again.
    EncryptionResetSignIn => "encryption_reset_sign_in",
    EncryptionResetNotFound => "encryption_reset_not_found",
    /// Deleting the account would leave the workspace without an active admin.
    LastAdmin => "last_admin",
    /// The last channel admin of an active channel with others in it hands the role on first, or
    /// deletes the channel.
    LastChannelAdmin => "last_channel_admin",
    /// The person can't be the sponsor of guests in this space (admin.md §3.2.2).
    CannotSponsorGuests => "cannot_sponsor_guests",
    /// Somebody else gave the guests another sponsor meanwhile, or a guest is gone.
    GuestSponsorChanged => "guest_sponsor_changed",
    /// Nobody else is in this private channel: leaving deletes it, which takes `delete_if_last`.
    LastMember => "last_member",
    /// An import account holds the channel (docs/import-synology.md): it can't be deleted now.
    ImportInProgress => "import_in_progress",
    /// The conversation is under legal hold (data-export.md §4.2): it can't be deleted until the
    /// hold is released.
    LegalHold => "legal_hold",
    /// The space holds private channels the space admin isn't in; a workspace admin deletes it.
    SpaceHasHiddenChannels => "space_has_hidden_channels",
    /// A channel with members and no channel admin is restored once a workspace admin assigned one.
    ChannelNeedsAdmin => "channel_needs_admin",
    /// Only channels can be left or deleted this way, not DMs and group DMs.
    NotAChannel => "not_a_channel",
    /// A channel name breaks the rules every client keeps (`channel_name`, e2ee.md §4.6.5): not
    /// trimmed, not in NFC, or with a bidi, control or invisible character. Shown at the name field.
    InvalidChannelName => "invalid_channel_name",
    /// A guest tried to start a direct message the instance policy doesn't allow them to start
    /// (`guest_dm_start`, PLAN.md §12). Only given to guests about people they can already see.
    GuestDmNotAllowed => "guest_dm_not_allowed",
    /// A channel member must belong to the channel's space first (invite them to the space).
    NotSpaceMember => "not_space_member",
    KeyPackageExhausted => "key_package_exhausted",
    PayloadTooLarge => "payload_too_large",
    RateLimited => "rate_limited",
    InvalidJoinToken => "invalid_join_token",
    AlreadyJoined => "already_joined",
    /// The meeting host locked the call: no new participants.
    CallLocked => "call_locked",
    /// The meeting host removed this user from the call.
    RemovedFromCall => "removed_from_call",
    /// The account already has the most devices one call allows (`max_devices_per_user_per_call`).
    CallDeviceLimit => "call_device_limit",
    ProtocolViolation => "protocol_violation",
    InvalidKeyPackage => "invalid_key_package",
    /// The request arrived on a host name that is not configured (docs/branding.md §3).
    UnknownHost => "unknown_host",
    BrandAssetNotFound => "brand_asset_not_found",
    /// The instance has crash reports off (docs/crash-reports.md): the app drops its queued reports.
    CrashReportsOff => "crash_reports_off",
    BrandNotFound => "brand_not_found",
    /// The signed workspace policy doesn't name the caller as the import account, or its import
    /// period is over (admin.md §3.8).
    ImportNotAllowed => "import_not_allowed",
    /// Imported messages must go before the conversation's first live message; no ID is left there.
    ImportWindowFull => "import_window_full",
    Internal => "internal",
    Unavailable => "unavailable",
  }
}

/// Why a client has to sign in again, as far as the server said (issue #667), so the app can tell
/// the user instead of showing a bare sign-in screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInReason {
  /// Signed out at the identity provider or on another device.
  SessionEnded,
  /// The session policy's idle timeout or longest session ran out.
  SessionTimedOut,
  /// The identity provider refused the app's refresh token (`invalid_grant`): it expired (idle or
  /// session limit of the provider), was revoked, or the user was disabled there (issue #883). The
  /// app says so itself; no server sends it.
  SignInExpired,
  /// The server only takes tokens bound to a key on the device (`dpop_required`), and this one isn't.
  DeviceBindingRequired,
  /// The token is bound to a key this device doesn't have any more (its local data was cleared or
  /// damaged). The app says so itself; no server sends it.
  DeviceKeyLost,
  /// The identity provider no longer lists a TeamCraft role for the account (`no_teamcraft_role`):
  /// somebody took the last one away while the app was open. Signing in again helps once a role is
  /// given back.
  NoTeamcraftRole,
  /// The token was refused without a reason (expired, invalid), or by an older server.
  #[default]
  #[serde(other)]
  Unknown,
}

impl SignInReason {
  pub fn from_error_code(code: &ErrorCode) -> Self {
    match code {
      ErrorCode::SessionEnded => Self::SessionEnded,
      ErrorCode::SessionTimedOut => Self::SessionTimedOut,
      ErrorCode::DpopRequired => Self::DeviceBindingRequired,
      ErrorCode::NoTeamcraftRole => Self::NoTeamcraftRole,
      _ => Self::Unknown,
    }
  }

  pub fn is_unknown(&self) -> bool {
    *self == Self::Unknown
  }
}

/// Body of every error response: `{ "error_code": "channel_not_found", "message": "..." }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ErrorBody {
  pub error_code: ErrorCode,
  /// Human-readable English text for logs and developers; clients localize by `error_code`.
  pub message: String,
  /// With `epoch_conflict`: the epoch the MLS group is in now, so the client can rebase without
  /// parsing the message.
  #[serde(rename = "current_epoch", default, skip_serializing_if = "Option::is_none")]
  pub maybe_current_epoch: Option<u64>,
  /// With `version_conflict`: the stored version of the versioned object (key bag, roster, policy).
  #[serde(rename = "current_version", default, skip_serializing_if = "Option::is_none")]
  pub maybe_current_version: Option<u64>,
  /// With a 503 or 429: the `Retry-After` header's seconds, also in the body so every client
  /// (including the browser, where a proxy may strip headers) can honour it.
  #[serde(rename = "retry_after_secs", default, skip_serializing_if = "Option::is_none")]
  pub maybe_retry_after_secs: Option<u64>,
}

impl ErrorBody {
  pub fn new(error_code: ErrorCode, message: impl Into<String>) -> Self {
    Self {
      error_code,
      message: message.into(),
      maybe_current_epoch: None,
      maybe_current_version: None,
      maybe_retry_after_secs: None,
    }
  }

  pub fn with_current_epoch(mut self, epoch: u64) -> Self {
    self.maybe_current_epoch = Some(epoch);
    self
  }

  pub fn with_current_version(mut self, version: u64) -> Self {
    self.maybe_current_version = Some(version);
    self
  }

  pub fn with_retry_after_secs(mut self, seconds: u64) -> Self {
    self.maybe_retry_after_secs = Some(seconds);
    self
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn error_body_wire_format_is_stable() {
    let body = ErrorBody::new(ErrorCode::ChannelNotFound, "no such channel");
    assert_eq!(
      serde_json::to_string(&body).unwrap(),
      r#"{"error_code":"channel_not_found","message":"no such channel"}"#
    );
  }

  #[test]
  fn conflicts_carry_structured_fields_that_are_omitted_otherwise() {
    let body = ErrorBody::new(ErrorCode::EpochConflict, "rebase").with_current_epoch(7);
    assert_eq!(
      serde_json::to_string(&body).unwrap(),
      r#"{"error_code":"epoch_conflict","message":"rebase","current_epoch":7}"#
    );
    let version = ErrorBody::new(ErrorCode::VersionConflict, "stale").with_current_version(3);
    assert!(
      serde_json::to_string(&version)
        .unwrap()
        .ends_with(r#""current_version":3}"#)
    );
    let old: ErrorBody = serde_json::from_str(r#"{"error_code":"epoch_conflict","message":"x"}"#).unwrap();
    assert_eq!((old.maybe_current_epoch, old.maybe_current_version), (None, None));
  }

  #[test]
  fn retry_after_is_in_the_body_only_when_set() {
    let body = ErrorBody::new(ErrorCode::Unavailable, "later").with_retry_after_secs(30);
    assert_eq!(
      serde_json::to_string(&body).unwrap(),
      r#"{"error_code":"unavailable","message":"later","retry_after_secs":30}"#
    );
    let old: ErrorBody = serde_json::from_str(r#"{"error_code":"unavailable","message":"x"}"#).unwrap();
    assert_eq!(old.maybe_retry_after_secs, None);
  }

  #[test]
  fn sign_in_reasons_come_from_the_error_code_and_tolerate_new_ones() {
    assert_eq!(
      SignInReason::from_error_code(&ErrorCode::SessionEnded),
      SignInReason::SessionEnded
    );
    assert_eq!(
      SignInReason::from_error_code(&ErrorCode::SessionTimedOut),
      SignInReason::SessionTimedOut
    );
    assert_eq!(
      SignInReason::from_error_code(&ErrorCode::NoTeamcraftRole),
      SignInReason::NoTeamcraftRole
    );
    assert_eq!(
      SignInReason::from_error_code(&ErrorCode::InvalidToken),
      SignInReason::Unknown
    );
    assert_eq!(
      serde_json::to_string(&SignInReason::SignInExpired).unwrap(),
      r#""sign_in_expired""#
    );
    assert_eq!(
      serde_json::from_str::<SignInReason>(r#""from_a_newer_server""#).unwrap(),
      SignInReason::Unknown
    );
  }

  #[test]
  fn unknown_error_code_is_tolerated() {
    let body: ErrorBody = serde_json::from_str(r#"{"error_code":"quota_exceeded","message":"x"}"#).unwrap();
    assert_eq!(body.error_code, ErrorCode::Unknown("quota_exceeded".into()));
  }

  #[test]
  fn all_codes_round_trip() {
    for code in [
      ErrorCode::InvalidRequest,
      ErrorCode::Unauthorized,
      ErrorCode::InvalidToken,
      ErrorCode::SessionEnded,
      ErrorCode::SessionTimedOut,
      ErrorCode::NoTeamcraftRole,
      ErrorCode::AccountDeactivated,
      ErrorCode::AccountDeleted,
      ErrorCode::Forbidden,
      ErrorCode::UserNotFound,
      ErrorCode::SpaceNotFound,
      ErrorCode::ChannelNotFound,
      ErrorCode::DeviceNotFound,
      ErrorCode::CategoryNotFound,
      ErrorCode::InviteNotFound,
      ErrorCode::IdentityKeyNotFound,
      ErrorCode::KeyBagNotFound,
      ErrorCode::DeviceListNotFound,
      ErrorCode::MlsGroupInfoNotFound,
      ErrorCode::AttachmentNotFound,
      ErrorCode::BackgroundNotFound,
      ErrorCode::CallNotFound,
      ErrorCode::MeetingNotFound,
      ErrorCode::MeetingAdmittersNotFound,
      ErrorCode::BotNotFound,
      ErrorCode::AvatarNotFound,
      ErrorCode::SpaceImageNotFound,
      ErrorCode::ChannelImageNotFound,
      ErrorCode::AnnouncementNotFound,
      ErrorCode::RecoveryRequestNotFound,
      ErrorCode::WebhookNotFound,
      ErrorCode::ScimClientNotFound,
      ErrorCode::AdminJoinRequestNotFound,
      ErrorCode::AdminJoinRequestTooSoon,
      ErrorCode::ShareUnavailable,
      ErrorCode::RecoveryPassphraseNotAllowed,
      ErrorCode::DisplayNameOverrideNotAllowed,
      ErrorCode::AvatarFromIdentityProvider,
      ErrorCode::InviteAlreadyOpen,
      ErrorCode::CannotSponsorGuests,
      ErrorCode::GuestSponsorChanged,
      ErrorCode::NotetakerKeyNotFound,
      ErrorCode::UnknownHost,
      ErrorCode::BrandAssetNotFound,
      ErrorCode::CrashReportsOff,
      ErrorCode::UserGroupNotFound,
      ErrorCode::CustomEmojiNotFound,
      ErrorCode::CustomEmojiNameTaken,
      ErrorCode::StickerPackNotFound,
      ErrorCode::StickerPackStale,
      ErrorCode::ScheduledMessageNotFound,
      ErrorCode::ScheduledMessagesDisabled,
      ErrorCode::ScheduledMessageLimit,
      ErrorCode::ScheduledTimeInvalid,
      ErrorCode::BallotBoxNotFound,
      ErrorCode::PollClosed,
      ErrorCode::CalendarNotFound,
      ErrorCode::CalendarSyncTokenExpired,
      ErrorCode::CalendarLimit,
      ErrorCode::CalendarArchived,
      ErrorCode::CalendarShared,
      ErrorCode::CalendarServerReadable,
      ErrorCode::CalendarIsDefault,
      ErrorCode::CalendarAccessNotFound,
      ErrorCode::CaldavNotAllowed,
      ErrorCode::EmailRemindersOff,
      ErrorCode::EmailRemindersUnavailable,
      ErrorCode::EmailRemindersNoAddress,
      ErrorCode::EmailReminderLimit,
      ErrorCode::Conflict,
      ErrorCode::EpochConflict,
      ErrorCode::VersionConflict,
      ErrorCode::LastOwner,
      ErrorCode::CannotDeleteSelf,
      ErrorCode::LeaverClaimed,
      ErrorCode::EncryptionResetRunning,
      ErrorCode::EncryptionResetChanged,
      ErrorCode::EncryptionResetSignIn,
      ErrorCode::EncryptionResetNotFound,
      ErrorCode::LastAdmin,
      ErrorCode::CallDeviceLimit,
      ErrorCode::GuestDmNotAllowed,
      ErrorCode::KeyPackageExhausted,
      ErrorCode::PayloadTooLarge,
      ErrorCode::RateLimited,
      ErrorCode::Internal,
      ErrorCode::Unavailable,
    ] {
      let json = serde_json::to_string(&code).unwrap();
      assert_eq!(serde_json::from_str::<ErrorCode>(&json).unwrap(), code);
    }
  }
}
