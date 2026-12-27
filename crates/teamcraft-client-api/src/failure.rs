//! A user action that failed, as the core hands it to the UI (issue #322: no silent failure).
//!
//! The desktop shell and the browser core answer UI commands with a `String` error; the failure is
//! carried in it with its kind first (`"<kind>: <detail>"`), so the UI can word it without parsing
//! English text. Errors from older cores, or from paths that don't classify, read as
//! [`FailureKind::Other`].

use teamcraft_proto::ErrorCode;

use crate::bug_report::BugReportBlocker;
use crate::reminders::ReminderRefusal;

/// Prefix of a failure that never reached the server.
const NETWORK_PREFIX: &str = "network";
/// Prefix of a call failure on this device ([`CallFailure`]): `call_<failure>`.
const CALL_PREFIX: &str = "call_";
/// Prefixes of a failure where something on the network answered instead of the server.
const CAPTIVE_PORTAL_PREFIX: &str = "captive_portal";
const UNTRUSTED_CERTIFICATE_PREFIX: &str = "untrusted_certificate";
/// What marks a role change the server took and this device couldn't confirm.
const ROLE_CHANGE_NOT_CONFIRMED_PREFIX: &str = "role_change_not_confirmed";
/// Wire prefix of [`FailureKind::HandoverNotConfirmed`].
const HANDOVER_NOT_CONFIRMED_PREFIX: &str = "handover_not_confirmed";
/// What marks an approval refused while the channel's role logs are proven to differ.
const CHANNEL_ROLES_DISPUTED_PREFIX: &str = "channel_roles_disputed";
/// Wire prefix of [`FailureKind::MustUpdate`].
const MUST_UPDATE_PREFIX: &str = "must_update";
/// Wire prefix of [`FailureKind::NotSetUp`].
const NOT_SET_UP_PREFIX: &str = "not_set_up";
/// Wire prefix of [`FailureKind::RecoveryKeyNotCurrent`].
const RECOVERY_KEY_NOT_CURRENT_PREFIX: &str = "recovery_key_not_current";
/// Wire prefix of [`FailureKind::NotTheShownKey`].
const NOT_THE_SHOWN_KEY_PREFIX: &str = "not_the_shown_key";
/// Prefix of a system notification that could not be shown on this device: `notification_<failure>`.
const NOTIFICATION_PREFIX: &str = "notification_";
/// Prefix of an organization recovery an admin's device refused ([`OrgRecoveryFailure`]):
/// `org_recovery_<failure>`.
const ORG_RECOVERY_PREFIX: &str = "org_recovery_";
/// Prefix of a step of an encryption reset an admin's device refused ([`IdentityResetFailure`]):
/// `identity_reset_<failure>`.
const IDENTITY_RESET_PREFIX: &str = "identity_reset_";
/// Prefix of a device link that failed ([`LinkFailure`]): `link_<failure>`.
const LINK_PREFIX: &str = "link_";
/// Prefix of a reminder that can't be set ([`ReminderRefusal`]): `reminder_<refusal>`.
const REMINDER_PREFIX: &str = "reminder_";
/// Prefix of a problem report that can't be queued ([`BugReportBlocker`]): `bug_report_<blocker>`.
const BUG_REPORT_PREFIX: &str = "bug_report_";

/// What went wrong and the technical detail behind it, for the "Details" of an error message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionFailure {
  pub kind: FailureKind,
  /// English text for developers and support. Never contains message content or secrets.
  pub detail: String,
}

/// The cause of a failure, as far as the UI words it differently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailureKind {
  /// The server refused with this stable error code.
  Server(ErrorCode),
  /// The server could not be reached.
  Network,
  /// A role changed on the server, but this device can't confirm it for the channel's members.
  RoleChangeNotConfirmed,
  /// An account was deleted, but the new channel admins of some of its channels stand on the
  /// server only: this device couldn't confirm them for the members (issue #2784). The detail's
  /// first line names the channels.
  HandoverNotConfirmed,
  /// An approval refused: signed entries prove the server shows members different role logs of
  /// the channel, until a workspace admin's reviewed list (e2ee.md §4.6.3, D3).
  ChannelRolesDisputed,
  /// A call could not use this device's microphone, camera or screen, or the browser lacks what
  /// calls need.
  Call(CallFailure),
  /// A captive portal answered instead of the server: sign in to the network first.
  CaptivePortal,
  /// The connection was refused over the certificate: usually a proxy that inspects encrypted
  /// traffic with a CA this device doesn't trust.
  UntrustedCertificate,
  /// A system notification could not be shown on this device ([`NotificationFailure`]).
  Notification(NotificationFailure),
  /// Linking a device failed ([`LinkFailure`], issue #645).
  Link(LinkFailure),
  /// A problem report can't be queued (docs/bug-reports.md).
  BugReport(BugReportBlocker),
  /// The person being added runs an app from before the channel anchor, which can't be in this
  /// channel (e2ee.md §4.6.5): they have to update first. The detail's first line names them.
  MustUpdate,
  /// The person never signed in to the app, so nothing can be shared with them yet. The detail's
  /// first line names them.
  NotSetUp,
  /// A recovery key was typed that opens no recovery kit of the account (e2ee.md §6.5.5).
  RecoveryKeyNotCurrent,
  /// The changed identity key the user accepted isn't the one the server shows by now: they compare
  /// the current one (e2ee.md §3).
  NotTheShownKey,
  /// An admin's device can't take part in an organization recovery ([`OrgRecoveryFailure`]).
  OrgRecovery(OrgRecoveryFailure),
  /// An admin's device refuses a step of an encryption reset ([`IdentityResetFailure`]).
  IdentityReset(IdentityResetFailure),
  /// A reminder can't be set like this (docs/reminders.md).
  Reminder(ReminderRefusal),
  /// Anything else (local store, encryption, a stopped core).
  Other,
}

impl FailureKind {
  /// Whether a call failure of this kind is worth a crash report: the call's own (encryption, a
  /// browser API that failed, the call server out of reach) and the browser lacking what calls
  /// need. Refused devices and the like are the user's to fix and say nothing new.
  pub fn is_reported_call_failure(&self) -> bool {
    matches!(
      self,
      Self::Other
        | Self::Call(
          CallFailure::EncryptionFailed | CallFailure::Unsupported | CallFailure::ServerUnreachable
        )
    )
  }
}

/// Why a system notification could not be shown, so the UI can say what to do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationFailure {
  /// The browser or system doesn't allow notifications for this site or app.
  NotAllowed,
  /// This browser has no notifications at all.
  Unsupported,
  /// The browser or system refused to show it.
  Refused,
}

/// Why linking a device failed, so the UI can say what to do next (issue #645).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkFailure {
  /// The scanned or typed text is no device link code.
  CodeInvalid,
  /// The other device speaks another linking version: one of the apps needs an update.
  OtherVersion,
  /// The new device no longer waits for this code: show a new one and scan again.
  PeerGone,
  /// The other device stopped answering.
  TimedOut,
  /// Nobody took the code up in time: show a new one.
  CodeExpired,
  /// A device of the account denied the request.
  Denied,
  /// The keys went out but the new device did not confirm them, or could not open them.
  NotConfirmed,
  /// The request was taken up by another device, withdrawn or expired.
  RequestGone,
  /// A signed-in device read a code that the new device has to scan (issue #998).
  ForNewDevice,
  /// The new device read a code that a signed-in device has to scan.
  ForSignedInDevice,
}

/// Why an admin's device doesn't take a step of an encryption reset (e2ee.md §6.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityResetFailure {
  /// The signed roster doesn't make this admin one who may.
  NotAllowed,
  /// The person has no identity key.
  NothingToReset,
  /// This device doesn't trust the key the server names for the person.
  KeyNotTrusted,
  /// The reset moved on or was called off meanwhile.
  NotOpen,
  /// The typed code isn't the one of the person's new key.
  CodeMismatch,
}

/// Why an admin's device doesn't approve a recovery or set recovery up (e2ee.md §6.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrgRecoveryFailure {
  /// The typed code isn't the one of the request.
  CodeMismatch,
  /// The request was answered, withdrawn or expired meanwhile.
  RequestClosed,
  /// This device holds no share of the org key.
  NoShare,
  /// The signed policy has recovery off for the person.
  NotCovered,
  /// Too few admins have a verified device.
  TooFewAdmins,
}

impl OrgRecoveryFailure {
  const ALL: [Self; 5] = [
    Self::CodeMismatch,
    Self::RequestClosed,
    Self::NoShare,
    Self::NotCovered,
    Self::TooFewAdmins,
  ];

  /// Stable name on the wire, after [`ORG_RECOVERY_PREFIX`].
  pub fn as_str(self) -> &'static str {
    match self {
      Self::CodeMismatch => "code_mismatch",
      Self::RequestClosed => "request_closed",
      Self::NoShare => "no_share",
      Self::NotCovered => "not_covered",
      Self::TooFewAdmins => "too_few_admins",
    }
  }

  fn from_wire(name: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|failure| failure.as_str() == name)
  }
}

impl IdentityResetFailure {
  const ALL: [Self; 5] = [
    Self::NotAllowed,
    Self::NothingToReset,
    Self::KeyNotTrusted,
    Self::NotOpen,
    Self::CodeMismatch,
  ];

  /// Stable name on the wire, after [`IDENTITY_RESET_PREFIX`].
  pub fn as_str(self) -> &'static str {
    match self {
      Self::NotAllowed => "not_allowed",
      Self::NothingToReset => "nothing_to_reset",
      Self::KeyNotTrusted => "key_not_trusted",
      Self::NotOpen => "not_open",
      Self::CodeMismatch => "code_mismatch",
    }
  }

  fn from_wire(name: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|failure| failure.as_str() == name)
  }
}

impl LinkFailure {
  const ALL: [Self; 10] = [
    Self::CodeInvalid,
    Self::OtherVersion,
    Self::PeerGone,
    Self::TimedOut,
    Self::CodeExpired,
    Self::Denied,
    Self::NotConfirmed,
    Self::RequestGone,
    Self::ForNewDevice,
    Self::ForSignedInDevice,
  ];

  /// Stable name on the wire, after [`LINK_PREFIX`].
  pub fn as_str(self) -> &'static str {
    match self {
      Self::CodeInvalid => "code_invalid",
      Self::OtherVersion => "other_version",
      Self::PeerGone => "peer_gone",
      Self::TimedOut => "timed_out",
      Self::CodeExpired => "code_expired",
      Self::Denied => "denied",
      Self::NotConfirmed => "not_confirmed",
      Self::RequestGone => "request_gone",
      Self::ForNewDevice => "for_new_device",
      Self::ForSignedInDevice => "for_signed_in_device",
    }
  }

  fn from_wire(name: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|failure| failure.as_str() == name)
  }
}

impl NotificationFailure {
  const ALL: [Self; 3] = [Self::NotAllowed, Self::Unsupported, Self::Refused];

  /// Stable name on the wire, after [`NOTIFICATION_PREFIX`].
  pub fn as_str(self) -> &'static str {
    match self {
      Self::NotAllowed => "not_allowed",
      Self::Unsupported => "unsupported",
      Self::Refused => "refused",
    }
  }

  fn from_wire(name: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|failure| failure.as_str() == name)
  }
}

/// Why a call action failed on this device, so the UI can say what to do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallFailure {
  /// The user or a site setting blocked the microphone.
  MicrophoneDenied,
  MicrophoneMissing,
  /// Another app holds the microphone.
  MicrophoneInUse,
  /// The desktop app found the chosen microphone but couldn't start it (#1072). The detail's
  /// first line is the device's name, the rest why.
  MicrophoneUnavailable,
  CameraDenied,
  CameraMissing,
  /// Another app holds the camera.
  CameraInUse,
  /// The camera offers no picture format this app can use.
  CameraUnsupported,
  /// An iPhone or iPad camera (Continuity Camera) didn't come up: declined on the phone, the
  /// phone locked or out of reach (#819).
  CameraNotConnected,
  /// The camera couldn't be opened for a reason the system doesn't tell.
  CameraUnavailable,
  /// The screen could not be shared (not offered by the browser, or refused by a policy).
  ScreenUnavailable,
  /// macOS refused the screen capture to the desktop app (Screen & System Audio Recording), also
  /// while its switch shows on: a grant from an earlier build no longer matches (#940).
  ScreenDenied,
  /// The browser opens the screen picker only straight from a click, and the click no longer
  /// counted (Safari, issue #930). Choosing to share again usually works.
  ScreenNeedsClick,
  /// Linux on X11: screens are shared only on Wayland (through the desktop portal).
  ScreenNeedsWayland,
  /// The camera started, but no picture of it could be sent (it delivered nothing, or nothing
  /// could be encoded).
  CameraNoPicture,
  /// The camera stopped by itself mid-call (unplugged, taken by the system or another app, or its
  /// pictures could no longer be encoded); the video is off (#920).
  CameraStopped,
  /// The screen share started, but no picture of it could be sent.
  ScreenNoPicture,
  /// The browser can't encode the video in a codec the call uses (Firefox without its H.264
  /// plugin, say): the camera or share was fine, the video is off, audio goes on.
  VideoEncodingFailed,
  /// The video goes out, but in a codec some others in the call can't decode: this browser can't
  /// encode H.264 (Firefox on Linux, #1793), and a phone decodes nothing else. They get no video
  /// from this device; told once per call.
  VideoNotDecodableByAll,
  /// The camera sends, but only black (covered, a privacy shutter, a camera that doesn't wake
  /// up). The video stays on.
  CameraBlack,
  /// The screen share sends, but only black: on macOS before the Screen Recording permission
  /// applies, which needs an app restart (issue #683), or protected content. The share stays on.
  ScreenBlack,
  /// The browser lacks what calls need (WebCodecs, AudioWorklet), or has no WebTransport on an
  /// instance without the WebSocket fallback.
  Unsupported,
  /// The call server (SFU) can't be reached, while the chat server can: often a network that
  /// blocks UDP (QUIC).
  ServerUnreachable,
  /// The organization requires a background behind the camera image, which this device can't
  /// apply.
  BackgroundRequired,
  /// The background effect couldn't start on this device (no GPU for it, or its model didn't
  /// load); the camera sends without it.
  EffectsUnavailable,
  /// This device isn't in the conversation's encryption group yet (the welcome hasn't come, or
  /// another device has to let it in), so it can't check who is in the call.
  EncryptionPending,
  /// A move of the call into a meeting room didn't check out: nobody in the conversation's group
  /// announced it, or the room holds people the move didn't name (docs/meetings.md).
  MoveRefused,
  /// The chosen speakers can't be used; the sound played on the default output instead.
  SpeakersUnavailable,
  /// No speakers or other audio output to play on.
  SpeakersMissing,
  /// The browser didn't let the page play sound (no interaction with the page yet, or a site
  /// setting).
  SoundBlocked,
  /// The window's web process crashed again and again, so this app shows no call video until it
  /// restarts; the call itself goes on (#824).
  VideoOffAfterCrashes,
  /// The call broke off and couldn't be resumed within the reconnect grace period while the chat
  /// server stayed reachable: the call server went away (restarted, crashed) and didn't come back
  /// in time (issue #427).
  ServerLost,
  /// The call broke off and couldn't be resumed within the reconnect grace period, along with the
  /// connection to the chat server: this device's own network.
  ConnectionLost,
  /// The call's end-to-end encryption couldn't be set up with everyone in it (a key that didn't
  /// verify, a DAVE change this device couldn't apply), so this device left the call.
  EncryptionFailed,
  /// Live captions (#215) fell behind the speech: this computer is too busy to recognize it in
  /// time, so captions turned themselves off. The call goes on.
  CaptionsOverloaded,
  /// The speech model of live captions couldn't be downloaded, wasn't the published file, or
  /// didn't load: captions stay off.
  CaptionModelUnavailable,
  /// This computer can't run live captions (an x86-64 processor without AVX2).
  CaptionsUnsupported,
}

impl CallFailure {
  const ALL: [Self; 37] = [
    Self::MicrophoneDenied,
    Self::MicrophoneMissing,
    Self::MicrophoneInUse,
    Self::MicrophoneUnavailable,
    Self::CameraDenied,
    Self::CameraMissing,
    Self::CameraInUse,
    Self::CameraUnsupported,
    Self::CameraNotConnected,
    Self::CameraUnavailable,
    Self::ScreenUnavailable,
    Self::ScreenDenied,
    Self::ScreenNeedsClick,
    Self::ScreenNeedsWayland,
    Self::CameraNoPicture,
    Self::CameraStopped,
    Self::ScreenNoPicture,
    Self::VideoEncodingFailed,
    Self::VideoNotDecodableByAll,
    Self::CameraBlack,
    Self::ScreenBlack,
    Self::Unsupported,
    Self::ServerUnreachable,
    Self::BackgroundRequired,
    Self::EffectsUnavailable,
    Self::EncryptionPending,
    Self::MoveRefused,
    Self::SpeakersUnavailable,
    Self::SpeakersMissing,
    Self::SoundBlocked,
    Self::VideoOffAfterCrashes,
    Self::ServerLost,
    Self::ConnectionLost,
    Self::EncryptionFailed,
    Self::CaptionsOverloaded,
    Self::CaptionModelUnavailable,
    Self::CaptionsUnsupported,
  ];

  /// Stable name on the wire, after [`CALL_PREFIX`].
  pub fn as_str(self) -> &'static str {
    match self {
      Self::MicrophoneDenied => "microphone_denied",
      Self::MicrophoneMissing => "microphone_missing",
      Self::MicrophoneInUse => "microphone_in_use",
      Self::MicrophoneUnavailable => "microphone_unavailable",
      Self::CameraDenied => "camera_denied",
      Self::CameraMissing => "camera_missing",
      Self::CameraInUse => "camera_in_use",
      Self::CameraUnsupported => "camera_unsupported",
      Self::CameraNotConnected => "camera_not_connected",
      Self::CameraUnavailable => "camera_unavailable",
      Self::ScreenUnavailable => "screen_unavailable",
      Self::ScreenDenied => "screen_denied",
      Self::ScreenNeedsClick => "screen_needs_click",
      Self::ScreenNeedsWayland => "screen_needs_wayland",
      Self::CameraNoPicture => "camera_no_picture",
      Self::CameraStopped => "camera_stopped",
      Self::ScreenNoPicture => "screen_no_picture",
      Self::VideoEncodingFailed => "video_encoding_failed",
      Self::VideoNotDecodableByAll => "video_not_decodable_by_all",
      Self::CameraBlack => "camera_black",
      Self::ScreenBlack => "screen_black",
      Self::Unsupported => "unsupported",
      Self::ServerUnreachable => "server_unreachable",
      Self::BackgroundRequired => "background_required",
      Self::EffectsUnavailable => "effects_unavailable",
      Self::EncryptionPending => "encryption_pending",
      Self::MoveRefused => "move_refused",
      Self::SpeakersUnavailable => "speakers_unavailable",
      Self::SpeakersMissing => "speakers_missing",
      Self::SoundBlocked => "sound_blocked",
      Self::VideoOffAfterCrashes => "video_off_after_crashes",
      Self::ServerLost => "server_lost",
      Self::ConnectionLost => "connection_lost",
      Self::EncryptionFailed => "encryption_failed",
      Self::CaptionsOverloaded => "captions_overloaded",
      Self::CaptionModelUnavailable => "caption_model_unavailable",
      Self::CaptionsUnsupported => "captions_unsupported",
    }
  }

  fn from_wire(name: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|failure| failure.as_str() == name)
  }

  /// A camera that didn't open or deliver: choosing another camera may help (#819).
  pub fn is_camera_failure(self) -> bool {
    matches!(
      self,
      Self::CameraInUse
        | Self::CameraUnsupported
        | Self::CameraNotConnected
        | Self::CameraUnavailable
        | Self::CameraNoPicture
        | Self::CameraStopped
        | Self::CameraBlack
        | Self::CameraMissing
    )
  }
}

impl ActionFailure {
  pub fn new(kind: FailureKind, detail: impl Into<String>) -> Self {
    Self {
      kind,
      detail: detail.into(),
    }
  }

  /// The code entered for an organization recovery isn't the request's.
  pub fn is_wrong_recovery_code(&self) -> bool {
    self.kind == FailureKind::OrgRecovery(OrgRecoveryFailure::CodeMismatch)
  }

  /// The code entered to confirm a person's new key isn't that key's.
  pub fn is_wrong_reset_code(&self) -> bool {
    self.kind == FailureKind::IdentityReset(IdentityResetFailure::CodeMismatch)
  }

  /// Never reached the server: offline, or intercepted on the way. The connection banner already
  /// says so, so background work stays quiet about it.
  pub fn is_unreachable(&self) -> bool {
    matches!(
      self.kind,
      FailureKind::Network | FailureKind::CaptivePortal | FailureKind::UntrustedCertificate
    )
  }

  /// A failure whose cause is not known; worded as a generic error with the detail.
  pub fn other(detail: impl Into<String>) -> Self {
    Self::new(FailureKind::Other, detail)
  }

  /// Reads a failure from a core's error text; text without a known kind is [`FailureKind::Other`].
  pub fn from_wire(text: &str) -> Self {
    let Some((prefix, detail)) = text.split_once(": ") else {
      return Self::other(text);
    };
    let maybe_kind = match prefix {
      NETWORK_PREFIX => Some(FailureKind::Network),
      CAPTIVE_PORTAL_PREFIX => Some(FailureKind::CaptivePortal),
      UNTRUSTED_CERTIFICATE_PREFIX => Some(FailureKind::UntrustedCertificate),
      ROLE_CHANGE_NOT_CONFIRMED_PREFIX => Some(FailureKind::RoleChangeNotConfirmed),
      HANDOVER_NOT_CONFIRMED_PREFIX => Some(FailureKind::HandoverNotConfirmed),
      CHANNEL_ROLES_DISPUTED_PREFIX => Some(FailureKind::ChannelRolesDisputed),
      MUST_UPDATE_PREFIX => Some(FailureKind::MustUpdate),
      NOT_SET_UP_PREFIX => Some(FailureKind::NotSetUp),
      RECOVERY_KEY_NOT_CURRENT_PREFIX => Some(FailureKind::RecoveryKeyNotCurrent),
      NOT_THE_SHOWN_KEY_PREFIX => Some(FailureKind::NotTheShownKey),
      _ => None,
    };
    if let Some(kind) = maybe_kind {
      return Self::new(kind, detail);
    }
    if let Some(failure) = prefix.strip_prefix(CALL_PREFIX).and_then(CallFailure::from_wire) {
      return Self::new(FailureKind::Call(failure), detail);
    }
    if let Some(failure) = prefix
      .strip_prefix(NOTIFICATION_PREFIX)
      .and_then(NotificationFailure::from_wire)
    {
      return Self::new(FailureKind::Notification(failure), detail);
    }
    if let Some(failure) = prefix
      .strip_prefix(ORG_RECOVERY_PREFIX)
      .and_then(OrgRecoveryFailure::from_wire)
    {
      return Self::new(FailureKind::OrgRecovery(failure), detail);
    }
    if let Some(failure) = prefix
      .strip_prefix(IDENTITY_RESET_PREFIX)
      .and_then(IdentityResetFailure::from_wire)
    {
      return Self::new(FailureKind::IdentityReset(failure), detail);
    }
    if let Some(failure) = prefix.strip_prefix(LINK_PREFIX).and_then(LinkFailure::from_wire) {
      return Self::new(FailureKind::Link(failure), detail);
    }
    if let Some(refusal) = prefix
      .strip_prefix(REMINDER_PREFIX)
      .and_then(ReminderRefusal::from_wire)
    {
      return Self::new(FailureKind::Reminder(refusal), detail);
    }
    if let Some(blocker) = prefix
      .strip_prefix(BUG_REPORT_PREFIX)
      .and_then(BugReportBlocker::from_wire)
    {
      return Self::new(FailureKind::BugReport(blocker), detail);
    }
    match ErrorCode::from(prefix.to_owned()) {
      ErrorCode::Unknown(_) => Self::other(text),
      code => Self::new(FailureKind::Server(code), detail),
    }
  }

  /// The error text a core answers with; [`Self::from_wire`] reads it back.
  pub fn to_wire(&self) -> String {
    match &self.kind {
      FailureKind::Server(code) => format!("{}: {}", code.as_str(), self.detail),
      FailureKind::Network => format!("{NETWORK_PREFIX}: {}", self.detail),
      FailureKind::Call(failure) => format!("{CALL_PREFIX}{}: {}", failure.as_str(), self.detail),
      FailureKind::Notification(failure) => {
        format!("{NOTIFICATION_PREFIX}{}: {}", failure.as_str(), self.detail)
      },
      FailureKind::OrgRecovery(failure) => {
        format!("{ORG_RECOVERY_PREFIX}{}: {}", failure.as_str(), self.detail)
      },
      FailureKind::IdentityReset(failure) => {
        format!("{IDENTITY_RESET_PREFIX}{}: {}", failure.as_str(), self.detail)
      },
      FailureKind::Link(failure) => format!("{LINK_PREFIX}{}: {}", failure.as_str(), self.detail),
      FailureKind::Reminder(refusal) => format!("{REMINDER_PREFIX}{}: {}", refusal.as_str(), self.detail),
      FailureKind::BugReport(blocker) => format!("{BUG_REPORT_PREFIX}{}: {}", blocker.as_str(), self.detail),
      FailureKind::CaptivePortal => format!("{CAPTIVE_PORTAL_PREFIX}: {}", self.detail),
      FailureKind::UntrustedCertificate => format!("{UNTRUSTED_CERTIFICATE_PREFIX}: {}", self.detail),
      FailureKind::RoleChangeNotConfirmed => format!("{ROLE_CHANGE_NOT_CONFIRMED_PREFIX}: {}", self.detail),
      FailureKind::HandoverNotConfirmed => format!("{HANDOVER_NOT_CONFIRMED_PREFIX}: {}", self.detail),
      FailureKind::ChannelRolesDisputed => format!("{CHANNEL_ROLES_DISPUTED_PREFIX}: {}", self.detail),
      FailureKind::MustUpdate => format!("{MUST_UPDATE_PREFIX}: {}", self.detail),
      FailureKind::NotSetUp => format!("{NOT_SET_UP_PREFIX}: {}", self.detail),
      FailureKind::RecoveryKeyNotCurrent => format!("{RECOVERY_KEY_NOT_CURRENT_PREFIX}: {}", self.detail),
      FailureKind::NotTheShownKey => format!("{NOT_THE_SHOWN_KEY_PREFIX}: {}", self.detail),
      FailureKind::Other => self.detail.clone(),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn must_update_round_trips_with_the_persons_name() {
    let failure = ActionFailure::new(FailureKind::MustUpdate, "Anna Example");
    assert_eq!(failure.to_wire(), "must_update: Anna Example");
    assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
  }

  #[test]
  fn not_set_up_round_trips_with_the_persons_name() {
    let failure = ActionFailure::new(FailureKind::NotSetUp, "Anna Example");
    assert_eq!(failure.to_wire(), "not_set_up: Anna Example");
    assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
  }

  #[test]
  fn reminder_refusals_round_trip() {
    let failure = ActionFailure::new(FailureKind::Reminder(ReminderRefusal::TooMany), "limit");
    assert_eq!(failure.to_wire(), "reminder_too_many: limit");
    assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
  }

  #[test]
  fn server_failures_round_trip() {
    let failure = ActionFailure::new(
      FailureKind::Server(ErrorCode::NotSpaceMember),
      "server: server answered 400: the user is not a member of the space",
    );
    assert_eq!(
      failure.to_wire(),
      "not_space_member: server: server answered 400: the user is not a member of the space"
    );
    assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
  }

  #[test]
  fn link_failures_round_trip() {
    for failure in LinkFailure::ALL {
      let failure = ActionFailure::new(FailureKind::Link(failure), "device link: relay closed");
      assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
    }
  }

  #[test]
  fn org_recovery_failures_round_trip() {
    for failure in OrgRecoveryFailure::ALL {
      let failure = ActionFailure::new(FailureKind::OrgRecovery(failure), "org_recovery: refused");
      assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
    }
  }

  #[test]
  fn identity_reset_failures_round_trip() {
    for failure in IdentityResetFailure::ALL {
      let failure = ActionFailure::new(FailureKind::IdentityReset(failure), "identity_reset: refused");
      assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
    }
  }

  #[test]
  fn bug_report_failures_round_trip() {
    for blocker in [
      BugReportBlocker::NoRecipients,
      BugReportBlocker::QueueFull,
      BugReportBlocker::WrongConversation,
    ] {
      let failure = ActionFailure::new(FailureKind::BugReport(blocker), "problem report: nobody");
      assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
    }
  }

  #[test]
  fn a_recovery_key_that_is_not_current_round_trips() {
    let failure = ActionFailure::new(FailureKind::RecoveryKeyNotCurrent, "recovery key");
    assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
  }

  #[test]
  fn an_accepted_key_that_was_not_shown_round_trips() {
    let failure = ActionFailure::new(FailureKind::NotTheShownKey, "another key");
    assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
  }

  #[test]
  fn a_disputed_approval_round_trips() {
    let failure = ActionFailure::new(FailureKind::ChannelRolesDisputed, "proven alarm");
    assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
  }

  #[test]
  fn network_failures_round_trip() {
    let failure = ActionFailure::new(FailureKind::Network, "server: network error: offline");
    assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
  }

  #[test]
  fn call_failures_round_trip() {
    for failure in CallFailure::ALL {
      let failure = ActionFailure::new(FailureKind::Call(failure), "getUserMedia: Permission denied");
      assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
    }
    assert_eq!(
      ActionFailure::new(FailureKind::Call(CallFailure::CameraDenied), "x").to_wire(),
      "call_camera_denied: x"
    );
  }

  #[test]
  fn camera_failures_offer_another_camera_but_a_refusal_does_not() {
    assert!(CallFailure::CameraNotConnected.is_camera_failure());
    assert!(CallFailure::CameraInUse.is_camera_failure());
    assert!(CallFailure::CameraUnavailable.is_camera_failure());
    // Another camera won't help against a refused permission or a missing microphone.
    assert!(!CallFailure::CameraDenied.is_camera_failure());
    assert!(!CallFailure::MicrophoneInUse.is_camera_failure());
  }

  #[test]
  fn notification_failures_round_trip() {
    for failure in NotificationFailure::ALL {
      let failure = ActionFailure::new(FailureKind::Notification(failure), "browser: denied");
      assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
    }
  }

  #[test]
  fn interceptions_round_trip_and_count_as_unreachable() {
    for kind in [FailureKind::CaptivePortal, FailureKind::UntrustedCertificate] {
      let failure = ActionFailure::new(kind.clone(), "server: the network intercepted the connection");
      assert_eq!(ActionFailure::from_wire(&failure.to_wire()), failure);
      assert!(failure.is_unreachable());
    }
    assert!(!ActionFailure::other("x").is_unreachable());
  }

  #[test]
  fn text_without_a_known_kind_is_other_and_kept_whole() {
    for text in [
      "this device is not set up yet",
      "server: server answered 400: invalid request: nope",
      "some_future_code: detail",
      "call_some_future_failure: detail",
      "",
    ] {
      assert_eq!(
        ActionFailure::from_wire(text),
        ActionFailure::other(text),
        "{text}"
      );
    }
  }

  #[test]
  fn other_failures_are_sent_as_their_detail() {
    assert_eq!(
      ActionFailure::other("the core stopped").to_wire(),
      "the core stopped"
    );
  }
}
