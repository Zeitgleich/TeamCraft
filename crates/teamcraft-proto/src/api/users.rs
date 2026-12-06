use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{Base64Bytes, DeviceId, UnixMillis, UserId};

wire_enum! {
  /// Employee or external person (ARCHITECTURE.md §4.1).
  pub enum UserKind {
    Member => "member",
    Guest => "guest",
    /// An automated account (integration bridge); authenticates with a bot token.
    Bot => "bot",
  }
}

/// What other users see of a user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UserSummary {
  pub id: UserId,
  #[serde(rename = "username", default, skip_serializing_if = "Option::is_none")]
  pub maybe_username: Option<String>,
  pub display_name: String,
  pub kind: UserKind,
  /// Only when the directory policy shows e-mail addresses to the viewer.
  #[serde(rename = "email", default, skip_serializing_if = "Option::is_none")]
  pub maybe_email: Option<String>,
  /// The user's organization (from the identity provider), shown as a badge. No permission
  /// depends on it.
  #[serde(rename = "organization", default, skip_serializing_if = "Option::is_none")]
  pub maybe_organization: Option<String>,
  /// Whether the user has a device (set up the app). Only directory answers carry it; absent from
  /// older servers and from member lists.
  #[serde(rename = "has_devices", default, skip_serializing_if = "Option::is_none")]
  pub maybe_has_devices: Option<bool>,
  /// Made from the identity provider before the person's first sign-in (docs/provisioning.md §6):
  /// listed as "not yet signed in" and addable to channels; the encryption group takes them in once
  /// their first device registers. Only directory answers carry it; absent (false) from older
  /// servers. The server's word, for display only: nothing anyone signs depends on it.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_awaiting_first_sign_in: bool,
  /// The account is deactivated: still named on its old messages, never offered to pick (issue
  /// #654). Absent (false) from older servers.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_deactivated: bool,
  /// The account was deleted (issue #630): a tombstone without username that only names old
  /// messages; clients show their own "Deleted user". Always deactivated too. Absent (false) from
  /// older servers.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_deleted: bool,
}

/// `GET /api/v1/users?query=` – the directory. Guests only find people they share a conversation with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SearchUsersResponse {
  pub users: Vec<UserSummary>,
}

/// `POST /api/v1/devices`. Keys are opaque to the server until the crypto milestone verifies them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RegisterDeviceRequest {
  pub name: String,
  pub public_key: Base64Bytes,
  pub cross_signature: Base64Bytes,
}

/// `PATCH /api/v1/devices/{id}`: renames one of the caller's devices. The name is for the user
/// (and admins): other users' clients get the device's keys, never its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateDeviceRequest {
  pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeviceResponse {
  pub id: DeviceId,
  /// What the user calls the device. Empty in another user's device list: device names can be
  /// personal ("Anna's phone"), and other clients only need the keys.
  pub name: String,
  pub public_key: Base64Bytes,
  /// The identity key's signature over the device key; clients verify it, the server doesn't.
  pub cross_signature: Base64Bytes,
  /// How the device receives pushes, if registered (the token and key are never returned).
  #[serde(rename = "push_provider", default, skip_serializing_if = "Option::is_none")]
  pub maybe_push_provider: Option<PushProvider>,
  pub created_at: UnixMillis,
}

wire_enum! {
  /// Push service of a device (e2ee.md §7).
  pub enum PushProvider {
    Apns => "apns",
    Fcm => "fcm",
    UnifiedPush => "unifiedpush",
    /// Browser Web Push (VAPID); the token is the JSON subscription.
    WebPush => "webpush",
  }
}

/// `PUT /api/v1/devices/{id}/push`: registers (or replaces) the device's push channel. The push key
/// is a random 256-bit key shared with the server so push payloads are opaque to Apple/Google.
/// Sending pushes is not part of this endpoint.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RegisterPushRequest {
  pub provider: PushProvider,
  pub token: String,
  pub push_key: Base64Bytes,
}

/// `POST /api/v1/push/web/subscription-change`: the service worker replaces a device's Web Push
/// subscription after the browser rotated it while no page was open (e2ee.md §7). It sends no access
/// token: `mac` proves knowledge of the device's push key over the device and both subscriptions, and
/// the server only swaps `previous_token` for `token` if `previous_token` is what it holds.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ChangeWebPushSubscriptionRequest {
  pub device_id: DeviceId,
  /// The subscription JSON the device registered last.
  pub previous_token: String,
  /// The browser's new subscription JSON.
  pub token: String,
  /// HMAC-SHA-256, see `teamcraft_crypto::push::subscription_change_mac`.
  pub mac: Base64Bytes,
}

/// `GET /api/v1/push/web-key`: the key a browser subscribes to Web Push with (`applicationServerKey`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebPushKeyResponse {
  /// The VAPID public key, base64url; absent when the server does not send Web Push.
  #[serde(rename = "public_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_public_key: Option<String>,
}

// The token and the key must not end up in logs, not even through a `{:?}` of a request.
impl std::fmt::Debug for RegisterPushRequest {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RegisterPushRequest")
      .field("provider", &self.provider)
      .field("token", &"[redacted]")
      .field("push_key", &"[redacted]")
      .finish()
  }
}

// Subscriptions carry the browser's push secrets (`auth`, `p256dh`).
impl std::fmt::Debug for ChangeWebPushSubscriptionRequest {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ChangeWebPushSubscriptionRequest")
      .field("device_id", &self.device_id)
      .field("previous_token", &"[redacted]")
      .field("token", &"[redacted]")
      .field("mac", &"[redacted]")
      .finish()
  }
}

#[cfg(test)]
mod push_request_tests {
  use super::*;

  #[test]
  fn debug_output_hides_the_token_and_the_key() {
    let request: RegisterPushRequest = serde_json::from_str(
      r#"{"provider":"fcm","token":"secret-device-token","push_key":"c2VjcmV0LXB1c2gta2V5LWJ5dGVzLTMyLWxvbmctMDA="}"#,
    )
    .unwrap();
    let text = format!("{request:?}");
    assert!(
      !text.contains("secret-device-token") && !text.contains("c2VjcmV0"),
      "{text}"
    );
    assert!(text.contains("Fcm") || text.contains("fcm"));
  }

  #[test]
  fn a_subscription_change_has_a_stable_wire_form_and_hides_the_subscriptions() {
    let json = r#"{"device_id":"42","previous_token":"{\"endpoint\":\"https://push.example.com/old\"}","token":"{\"endpoint\":\"https://push.example.com/new\"}","mac":"AAEC"}"#;
    let request: ChangeWebPushSubscriptionRequest = serde_json::from_str(json).unwrap();
    assert_eq!(request.device_id.to_string(), "42");
    assert_eq!(request.mac.as_slice(), &[0, 1, 2]);
    assert_eq!(serde_json::to_string(&request).unwrap(), json);
    let text = format!("{request:?}");
    assert!(
      !text.contains("push.example.com") && !text.contains("AAEC"),
      "{text}"
    );
  }
}

/// `PUT /api/v1/devices/{id}/certificate`: replaces the device's cross-signature once the final device
/// certificate is known. The certificate signs the device ID, which the server assigns, so a client
/// registers with a provisional certificate and uploads the final one right after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SetDeviceCertificateRequest {
  pub cross_signature: Base64Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListDevicesResponse {
  pub devices: Vec<DeviceResponse>,
}

/// A user's device list, signed by their identity key (e2ee.md §3). Opaque to the server, which
/// only keeps the newest one: `GET /api/v1/users/{user_id}/device-list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeviceListResponse {
  /// The list's own sequence number (the server compares it on update).
  pub sequence: u64,
  pub signed_list: Base64Bytes,
}

/// `PUT /api/v1/me/device-list`: replaces the list if `expected_sequence` is the stored one (0 for
/// none), so two devices updating at once don't overwrite each other (`version_conflict`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutDeviceListRequest {
  pub expected_sequence: u64,
  pub sequence: u64,
  pub signed_list: Base64Bytes,
}

/// Query of `GET /api/v1/users`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchUsersQuery {
  /// Matched against display name and username; empty lists the first people alphabetically.
  #[serde(default)]
  pub query: String,
  /// Only people of this organization (exact match).
  #[serde(rename = "organization", default, skip_serializing_if = "Option::is_none")]
  pub maybe_organization: Option<String>,
}

/// `GET /api/v1/organizations`: the organizations people belong to, for the directory filter.
/// Empty for guests, who have no directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListOrganizationsResponse {
  pub organizations: Vec<String>,
}

/// `PUT /api/v1/me/identity-key`: publishes the user's public identity key (e2ee.md §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UploadIdentityKeyRequest {
  pub public_key: Base64Bytes,
  /// Self-signature or proof of possession; opaque to the server.
  pub signature: Base64Bytes,
  /// The signed OIDC ID token carrying the key fingerprint as claim `tc_identity_key` (e2ee.md §3.1).
  /// Clients verify it against the identity provider; the server only stores it.
  #[serde(rename = "attestation", default, skip_serializing_if = "Option::is_none")]
  pub maybe_attestation: Option<String>,
  /// Replaces an existing key. Only a full reset does this; other clients see the change.
  #[serde(default)]
  pub replace: bool,
  /// The first key bag of the new identity, stored in the same transaction, so the server never
  /// holds an identity whose keys can't be recovered (e2ee.md §3.2). Required: an upload without
  /// it fails with `invalid_request`.
  #[serde(rename = "key_bag", default, skip_serializing_if = "Option::is_none")]
  pub maybe_key_bag: Option<InitialKeyBag>,
}

/// The key bag uploaded together with a new identity key; becomes version 1 of the user's key bag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct InitialKeyBag {
  pub encrypted_key_bag: Base64Bytes,
  pub wrapped_backup_keys: Base64Bytes,
}

/// `PUT /api/v1/me/identity-key/attestation`: the identity provider's ID token naming the caller's
/// current identity key (claim `tc_identity_key`, e2ee.md §3.1), for a key published without one.
/// The server only checks it names the caller and their key; clients verify it themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutIdentityKeyAttestationRequest {
  pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct IdentityKeyResponse {
  pub user_id: UserId,
  pub public_key: Base64Bytes,
  pub signature: Base64Bytes,
  #[serde(rename = "attestation", default, skip_serializing_if = "Option::is_none")]
  pub maybe_attestation: Option<String>,
  pub created_at: UnixMillis,
  /// Version of the key bag stored with the key; only in the answer to the upload.
  #[serde(rename = "key_bag_version", default, skip_serializing_if = "Option::is_none")]
  pub maybe_key_bag_version: Option<u64>,
}

/// `GET /api/v1/users/{user_id}/enrollment`: what the user has published so far. Before their first
/// device is enrolled they have neither, which is an answer, not an error: the single endpoints
/// (`identity-key`, `device-list`) answer 404 then, which browsers log as failed requests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UserEnrollmentResponse {
  #[serde(rename = "identity_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_identity_key: Option<IdentityKeyResponse>,
  #[serde(rename = "device_list", default, skip_serializing_if = "Option::is_none")]
  pub maybe_device_list: Option<DeviceListResponse>,
}

wire_enum! {
  /// Why a device is woken up (e2ee.md §7).
  pub enum PushKind {
    /// A message in a conversation the user follows.
    Message => "message",
    /// A message that mentions the user, or arrives in a DM.
    Mention => "mention",
    /// Someone calls the user (a ring). On iOS a mutable alert on the app's topic, Android shows a
    /// full-screen incoming call (e2ee.md §7).
    Call => "call",
    /// A planned meeting starts soon (docs/meetings.md, "Starting"): a normal notification with Join.
    MeetingReminder => "meeting_reminder",
    /// A planned meeting has started: a normal notification with Join, no ring.
    MeetingStart => "meeting_start",
    /// The organizer named the user a co-host of a meeting (docs/meetings.md, "Hosts"): a normal
    /// notification, so they learn it with the app closed. Names the meeting chat and the meeting.
    MeetingCoHost => "meeting_co_host",
    /// The organizer handed a meeting over to the user, who now organizes it: a normal notification.
    MeetingHandover => "meeting_handover",
    /// The conversation was read on another device, or a ring ended: remove what was shown. Sent
    /// silently (APNs background push, FCM normal priority); never shows anything by itself.
    Dismiss => "dismiss",
    /// The group of a message the user scheduled changed: the device seals it again under the current
    /// key (docs/scheduled-messages.md). Shows nothing and says nothing but the conversation, sealed.
    ScheduledSeal => "scheduled_seal",
    /// New messages wait for the device that it got no visible push for (the user was at a desktop,
    /// a channel notifies on mentions only): catch up in the background so they are there when the
    /// app opens (notifications.md, "Sync wake-ups"). Silent; names no conversation.
    Sync => "sync",
    /// A test push the user asked for in the notification diagnostics.
    Test => "test",
  }
}

impl PushKind {
  /// Whether the wake-up is meant to show something to the user (and may wake a dozing phone).
  pub fn is_visible(&self) -> bool {
    !matches!(self, Self::Dismiss | Self::ScheduledSeal | Self::Sync)
  }
}

/// The plaintext of a push payload. The server seals it with the device's push key
/// (XChaCha20-Poly1305), so Apple, Google and push relays see only ciphertext. The app (or the iOS
/// notification service extension) opens it and decrypts the message locally: from the
/// end-to-end encrypted ciphertext the wake-up carries when it fits (`message`), else fetched. It
/// never carries plaintext content.
///
/// A `dismiss` names the conversation (and thread) whose notifications to remove, with
/// `message_id` the newest message read; or, with `call_id`, the call whose ring ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PushWakeUp {
  pub kind: PushKind,
  /// `0` for `test`, which names no conversation.
  pub conversation_id: crate::ConversationId,
  #[serde(rename = "message_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_message_id: Option<crate::MessageId>,
  #[serde(rename = "sender_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sender_id: Option<UserId>,
  /// The sender marked the message urgent.
  #[serde(default)]
  pub is_urgent: bool,
  /// The thread the message replies in (`message`, `mention`), or the thread that was read
  /// (`dismiss`).
  #[serde(rename = "thread_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_thread_id: Option<crate::ThreadId>,
  /// The ringing call (`call`), or the call whose ring ended (`dismiss`).
  #[serde(rename = "call_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_call_id: Option<crate::CallId>,
  /// When the server sent the wake-up; the diagnostics show the delay, the apps order by it.
  #[serde(rename = "sent_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sent_at: Option<UnixMillis>,
  /// The meeting and occurrence of a `meeting_reminder` or `meeting_start`.
  #[serde(rename = "meeting", default, skip_serializing_if = "Option::is_none")]
  pub maybe_meeting: Option<PushMeeting>,
  /// The message itself, still end-to-end encrypted, when the sealed wake-up has room for it
  /// (`message`, `mention`; e2ee.md §7, "Message in the wake-up"). The device decrypts it like a
  /// fetched message and fetches only without it. Older devices ignore it; older servers never send
  /// it.
  #[serde(rename = "message", default, skip_serializing_if = "Option::is_none")]
  pub maybe_message: Option<PushedMessage>,
}

/// What a wake-up carries of its message besides the IDs it names anyway: the rest of a
/// [`crate::MessageResponse`]. The mention list stays out: a notification doesn't need it, and its
/// length would only cost room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PushedMessage {
  pub client_message_id: crate::ClientMessageId,
  pub sender_device_id: crate::DeviceId,
  pub content_key_id: Base64Bytes,
  pub ciphertext: Base64Bytes,
}

/// Which meeting a wake-up tells about. Its title stays out of the wake-up: the device names it from
/// the meeting chat it has (or fetches), as for every other notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PushMeeting {
  pub meeting_id: crate::MeetingId,
  /// The start of the occurrence: the apps say how many minutes are left.
  pub starts_at: UnixMillis,
}

impl PushWakeUp {
  /// A wake-up for a message or mention, without the optional extras.
  pub fn for_message(
    kind: PushKind,
    conversation_id: crate::ConversationId,
    message_id: crate::MessageId,
    sender_id: UserId,
    is_urgent: bool,
  ) -> Self {
    Self {
      kind,
      conversation_id,
      maybe_message_id: Some(message_id),
      maybe_sender_id: Some(sender_id),
      is_urgent,
      maybe_thread_id: None,
      maybe_call_id: None,
      maybe_sent_at: None,
      maybe_meeting: None,
      maybe_message: None,
    }
  }

  /// The wake-up without the message it carries: the device fetches it instead.
  #[must_use]
  pub fn without_message(self) -> Self {
    Self {
      maybe_message: None,
      ..self
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{Id, Snowflake};

  mod wake_up_message {
    use super::*;
    use crate::{ConversationId, MessageId};

    #[test]
    fn a_wake_up_carries_its_message_under_a_stable_key() {
      let wake_up = PushWakeUp {
        maybe_message: Some(PushedMessage {
          client_message_id: crate::ClientMessageId::from_bytes([1; 16]),
          sender_device_id: DeviceId::from_snowflake(Snowflake::new(9).unwrap()),
          content_key_id: Base64Bytes::new(vec![4, 5]),
          ciphertext: Base64Bytes::new(vec![6, 7, 8]),
        }),
        ..message_wake_up()
      };
      let json = serde_json::to_value(&wake_up).unwrap();
      let message = &json["message"];
      assert_eq!(message["sender_device_id"], "9");
      assert_eq!(message["content_key_id"], "BAU=");
      assert_eq!(message["ciphertext"], "BgcI");
      assert_eq!(serde_json::from_value::<PushWakeUp>(json).unwrap(), wake_up);
    }

    #[test]
    fn a_wake_up_without_a_message_reads_as_before() {
      let wake_up = message_wake_up();
      let json = serde_json::to_string(&wake_up).unwrap();
      assert!(!json.contains("\"message\":"));
      // What servers before the field send, and what older devices read.
      assert_eq!(
        serde_json::from_str::<PushWakeUp>(
          r#"{"kind":"message","conversation_id":"3","message_id":"4","sender_id":"5","is_urgent":false}"#
        )
        .unwrap(),
        wake_up
      );
    }

    #[test]
    fn fields_a_reader_doesnt_know_and_padding_are_skipped() {
      // An older device knows no `message`; any reader skips the padding after the JSON.
      let padded = format!(
        "{}{}",
        r#"{"kind":"message","conversation_id":"3","message_id":"4","sender_id":"5","is_urgent":false,"later":{"x":1}}"#,
        " ".repeat(1500)
      );
      assert_eq!(
        serde_json::from_slice::<PushWakeUp>(padded.as_bytes()).unwrap(),
        message_wake_up()
      );
    }

    #[test]
    fn a_wake_up_carries_no_badge_and_one_with_a_badge_still_reads() {
      // The device counts the icon badge (unread-model.md §4.6, step 10): a wake-up names none,
      // and one from a server before that still opens on a newer device.
      let json = serde_json::to_string(&message_wake_up()).unwrap();
      assert!(!json.contains("badge"), "{json}");
      assert_eq!(
        serde_json::from_str::<PushWakeUp>(
          r#"{"kind":"message","conversation_id":"3","message_id":"4","sender_id":"5","is_urgent":false,"badge":3}"#
        )
        .unwrap(),
        message_wake_up()
      );
    }

    #[test]
    fn without_message_drops_only_the_message() {
      let wake_up = PushWakeUp {
        maybe_message: Some(PushedMessage {
          client_message_id: crate::ClientMessageId::from_bytes([1; 16]),
          sender_device_id: DeviceId::from_snowflake(Snowflake::new(9).unwrap()),
          content_key_id: Base64Bytes::new(Vec::new()),
          ciphertext: Base64Bytes::new(Vec::new()),
        }),
        ..message_wake_up()
      };
      let stripped = wake_up.without_message();
      assert_eq!(stripped.maybe_message, None);
    }

    fn message_wake_up() -> PushWakeUp {
      PushWakeUp::for_message(
        PushKind::Message,
        ConversationId::from_snowflake(Snowflake::new(3).unwrap()),
        MessageId::from_snowflake(Snowflake::new(4).unwrap()),
        UserId::from_snowflake(Snowflake::new(5).unwrap()),
        false,
      )
    }
  }

  #[test]
  fn enrollment_of_a_user_without_keys_is_an_empty_object() {
    let response = UserEnrollmentResponse::default();
    assert_eq!(serde_json::to_string(&response).unwrap(), "{}");
    assert_eq!(
      serde_json::from_str::<UserEnrollmentResponse>("{}").unwrap(),
      response
    );
  }

  #[test]
  fn enrollment_wire_format_is_stable() {
    let json = serde_json::json!({
      "identity_key": {
        "user_id": "42",
        "public_key": "AQID",
        "signature": "BAUG",
        "created_at": 1700000000000_i64
      },
      "device_list": { "sequence": 3, "signed_list": "BwgJ" }
    });
    let response: UserEnrollmentResponse = serde_json::from_value(json.clone()).unwrap();
    let identity_key = response.maybe_identity_key.as_ref().unwrap();
    assert_eq!(identity_key.public_key.as_slice(), [1, 2, 3]);
    assert_eq!(response.maybe_device_list.as_ref().unwrap().sequence, 3);
    assert_eq!(serde_json::to_value(&response).unwrap(), json);
  }

  #[test]
  fn a_tombstone_says_deleted_and_older_servers_mean_not_deleted() {
    let tombstone = UserSummary {
      id: UserId::from_snowflake(Snowflake::new(3).unwrap()),
      maybe_username: None,
      display_name: "Deleted user".into(),
      kind: UserKind::Member,
      maybe_email: None,
      maybe_organization: None,
      maybe_has_devices: None,
      is_awaiting_first_sign_in: false,
      is_deactivated: true,
      is_deleted: true,
    };
    assert_eq!(
      serde_json::to_string(&tombstone).unwrap(),
      r#"{"id":"3","display_name":"Deleted user","kind":"member","is_deactivated":true,"is_deleted":true}"#
    );
    let older: UserSummary =
      serde_json::from_str(r#"{"id":"3","display_name":"Carol","kind":"member"}"#).unwrap();
    assert!(!older.is_deleted && !older.is_deactivated);
  }
}
