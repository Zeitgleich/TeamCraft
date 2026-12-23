//! WebSocket gateway messages (`/api/v1/gateway`), JSON text frames.
//!
//! Flow: the server sends `hello`; the client answers with `identify` (new session) or `resume`
//! (continue after a dropped connection). Every `event` carries a sequence number that increases by
//! one per session, so a client that reconnects with its last seen number gets exactly the events
//! it missed, or `session_invalid` and must refetch state over REST. The token travels in the first
//! frame, never in the URL (security.md).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
  AdminJoinRequestChange, Base64Bytes, CalendarId, CalendarSyncToken, CallEndCause, CallId, CallRosterEntry,
  ConversationId, CustomStatus, DeviceActivity, DeviceId, DeviceLinkClosedReason, DeviceLinkRequest,
  ErrorBody, LobbyState, MeetingId, MessageId, MessageResponse, MlsMessageResponse, PresenceState,
  RecoveryRequestId, RingEndCause, SignedChannelDeletion, SignedSpaceDeletion, SpaceId, SystemEventResponse,
  ThreadFollowState, ThreadId, UnixMillis, UserGroupId, UserId, UserSummary, WorkspaceLogKind,
};

/// How long a client waits before it reports that the user stopped being attentive, so the server
/// learns coarse transitions, not a timeline of every glance away.
pub const ATTENTION_AWAY_DELAY_SECS: u64 = 60;

/// The path of the gateway: what a DPoP proof in `Identify` or `Resume` names.
pub const GATEWAY_PATH: &str = "/api/v1/gateway";

/// Frames sent by the client.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GatewayClientMessage {
  /// Starts a new session. `token` is the OIDC access token. `dpop_proof` is the DPoP proof for
  /// `GET` on [`GATEWAY_PATH`]: it travels here with the token because a browser can't set headers
  /// on a WebSocket upgrade (e2ee.md §3.1.2).
  Identify {
    token: String,
    device_id: DeviceId,
    #[serde(default = "default_activity")]
    activity: DeviceActivity,
    #[serde(rename = "dpop_proof", default, skip_serializing_if = "Option::is_none")]
    maybe_dpop_proof: Option<String>,
  },
  /// Continues session `session_id`; the server replays events after `last_seq`. `dpop_proof` as
  /// for [`Self::Identify`].
  Resume {
    token: String,
    session_id: String,
    last_seq: u64,
    device_id: DeviceId,
    #[serde(rename = "dpop_proof", default, skip_serializing_if = "Option::is_none")]
    maybe_dpop_proof: Option<String>,
  },
  Heartbeat,
  /// The user is typing in a conversation, or with `thread_id` a reply in one of its threads (#882;
  /// older clients leave it out and older servers ignore it).
  Typing {
    conversation_id: ConversationId,
    #[serde(rename = "thread_id", default, skip_serializing_if = "Option::is_none")]
    maybe_thread_id: Option<ThreadId>,
  },
  /// This device has a page of the conversation's notes open, closed it, or moved its caret there
  /// (issue #1456): a [`crate::CanvasPresence`] encrypted with the conversation's content key and
  /// signed by the device (e2ee.md §4.11). The server relays it to the other members connected now,
  /// unnumbered and unbuffered, at most one per [`crate::CANVAS_PRESENCE_SERVER_GAP_MS`] and
  /// conversation; older servers ignore it.
  CanvasPresence {
    conversation_id: ConversationId,
    sealed: Base64Bytes,
  },
  /// The device became active or idle.
  SetActivity {
    activity: DeviceActivity,
  },
  /// Whether the user is looking at this desktop or web session right now: window focused and
  /// visible, recent input, screen not locked (notifications.md, "Attention"). Sent on changes only
  /// ("away" after [`ATTENTION_AWAY_DELAY_SECS`]) and only where the user's notification settings say
  /// `uses_desktop_attention`; the session's heartbeats keep an attentive report alive.
  Attention {
    is_attentive: bool,
  },
  /// A device of the user stored the messages of a DM or group DM up to `message_id` (delivered
  /// ticks, issue #598). Sent once per conversation when the stored newest message moves forward;
  /// older servers ignore it.
  Delivered {
    conversation_id: ConversationId,
    message_id: MessageId,
  },
  #[serde(other)]
  Unknown,
}

/// Frames sent by the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GatewayServerMessage {
  Hello {
    heartbeat_interval_ms: u64,
  },
  Ready {
    session_id: String,
    user: UserSummary,
    /// How long the server keeps the session after its connection ends: a client away for longer
    /// identifies at once instead of trying to resume. Absent from servers before 1.0.24.
    #[serde(rename = "resume_window_ms", default, skip_serializing_if = "Option::is_none")]
    maybe_resume_window_ms: Option<u64>,
  },
  Resumed {
    replayed: u64,
  },
  /// The session can't be resumed (expired or unknown); identify again and refetch state.
  SessionInvalid,
  HeartbeatAck,
  Event {
    seq: u64,
    event: GatewayEvent,
  },
  Error {
    error: ErrorBody,
  },
  /// Comes right before an [`Self::Error`] with `use_dpop_nonce`: what to put into the next proof.
  /// The connection ends with the error; the client connects again.
  DpopNonce {
    nonce: String,
  },
  #[serde(other)]
  Unknown,
}

/// Things that happened that the user may see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GatewayEvent {
  MessageCreate {
    message: MessageResponse,
  },
  /// A commit, proposal, welcome or application message of the conversation's MLS group.
  MlsMessage {
    message: MlsMessageResponse,
  },
  /// A conversation the user is in (or just joined) changed; refetch it.
  ConversationUpdate {
    conversation_id: ConversationId,
  },
  MembershipAdd {
    conversation_id: ConversationId,
    user: UserSummary,
  },
  MembershipRemove {
    conversation_id: ConversationId,
    user_id: UserId,
  },
  /// A conversation is gone on the server: a channel was deleted (e2ee.md §4.6), or a direct message
  /// with a deleted account (admin.md §3.2.1). Alone this is the server's word: devices hide it and
  /// keep its history for a while. With a signature they verify, they drop the history at once.
  /// Clients before signed deletions ignore the field.
  ConversationDelete {
    conversation_id: ConversationId,
    #[serde(rename = "signed_deletion", default, skip_serializing_if = "Option::is_none")]
    maybe_signed_deletion: Option<SignedChannelDeletion>,
    /// The channel went with its space, whose deletion a workspace admin signed (e2ee.md §4.6.5,
    /// D7): the device purges at once only if the document names the channel and its anchor places
    /// it in that space. Clients before signed space deletions ignore the field.
    #[serde(
      rename = "signed_space_deletion",
      default,
      skip_serializing_if = "Option::is_none"
    )]
    maybe_signed_space_deletion: Option<SignedSpaceDeletion>,
  },
  /// The signed roster or policy log has a new entry; fetch entries after the known version.
  WorkspaceUpdate {
    kind: WorkspaceLogKind,
    version: u64,
  },
  /// Somebody published newer role evidence (e2ee.md §3.1.3); sent to owners, whose apps read and
  /// verify it.
  RoleEvidenceUpdate,
  /// The identity provider deactivated somebody who is still in encryption groups
  /// (docs/provisioning.md §3); sent to owners and admins, whose apps read `GET /admin/leavers`.
  LeaverUpdate,
  /// A channel's signed role log has a new entry (issue #380); fetch entries after the known
  /// version. Sent to the channel's members.
  ChannelRolesUpdate {
    conversation_id: ConversationId,
    version: u64,
  },
  /// A meeting was created, changed, cancelled or answered; refetch `GET /meetings/{id}`. Sent to
  /// the organizer and the invited users.
  MeetingUpdate {
    meeting_id: MeetingId,
  },
  /// The user dealt with the notice of one occurrence of a meeting on another device (joined it,
  /// swiped it away; docs/notifications.md, "Meeting notices on several devices"). Sent to the
  /// user's own sessions, so open web tabs and the desktop app take theirs down too: Web Push can't
  /// withdraw a notification silently. Carries no title, only which occurrence.
  MeetingNoticeDismiss {
    meeting_id: MeetingId,
    /// The start of the occurrence the notice was for.
    starts_at: UnixMillis,
    /// When the server took the report (its clock). Before `starts_at` only the reminder was
    /// dealt with: the notice at the start still comes.
    dismissed_at: UnixMillis,
  },
  /// A guest waits in the lobby of a meeting. Sent to the meeting's hosts.
  LobbyJoin {
    meeting_id: MeetingId,
    user: UserSummary,
  },
  /// The host admitted or denied the guest. Sent to the guest.
  LobbyDecision {
    meeting_id: MeetingId,
    state: LobbyState,
  },
  /// Someone changed their profile or avatar. Sent to people who share a conversation with them.
  ProfileUpdate {
    user_id: UserId,
  },
  /// An admin asked to join a private channel, or the request was decided, withdrawn or ran out
  /// (admin.md §2.4). Sent to the channel's owners and the admin; they fetch
  /// `GET /admin-join-requests` again.
  AdminJoinRequestUpdate {
    conversation_id: ConversationId,
    user_id: UserId,
    change: AdminJoinRequestChange,
  },
  /// A request for organization recovery was made or moved on. Sent to the admins, the person
  /// and the approvers; they fetch the request.
  OrgRecoveryUpdate {
    request_id: RecoveryRequestId,
  },
  /// A person's encryption reset was started, moved on, confirmed or withdrawn (e2ee.md §6.7). Sent
  /// to everyone online; clients read `GET /identity-resets` on from the newest revision they have.
  IdentityResetUpdate,
  /// The user's key bag changed (new version). Sent to the user's own devices, which fetch it so
  /// pins and the workspace root stay in sync (security-review A2).
  KeyBagUpdate {
    version: u64,
  },
  /// The user's scheduled messages changed: one was added, changed, cancelled, released or held. Sent
  /// to the user's own devices, which read the list again (docs/scheduled-messages.md).
  ScheduledMessagesUpdate,
  /// A calendar or its objects changed (docs/calendar.md §11): created, renamed, archived, deleted,
  /// or an object written. Sent to the owner of a personal calendar and to the non-guest members of
  /// a team calendar's space. A device whose token differs asks for the changes since its own; one
  /// whose `version` differs reads the list of calendars again (a deleted one is gone from it).
  CalendarUpdate {
    calendar_id: CalendarId,
    sync_token: CalendarSyncToken,
    version: u64,
  },
  /// The announcement banner changed or ended. Clients fetch it again.
  AnnouncementUpdate,
  /// An admin changed the largest attachment the server takes (`max_attachment_bytes`, bytes of
  /// the encrypted file). Sent to everyone online; clients check files against it before they
  /// queue an upload. Older clients skip the event.
  AttachmentLimitUpdate {
    max_attachment_bytes: u64,
  },
  /// A health check raised an alert or one was resolved (docs/operations.md "Health and alerts").
  /// Sent to the admins and owners only; no payload, they fetch `GET /api/v1/admin/health`.
  HealthAlertUpdate,
  /// Something happened to a conversation (a member joined, the channel was archived, ...). Sent
  /// to its members; shown as a system message.
  SystemEvent {
    event: SystemEventResponse,
  },
  /// A user group was created, changed, deleted or got other members. Sent to everyone online.
  UserGroupUpdate {
    group_id: UserGroupId,
  },
  /// A custom emoji was added, renamed or deleted (issue #207). Sent to everyone online; clients
  /// read `GET /api/v1/custom-emoji` again. Older clients skip the event.
  CustomEmojiUpdate,
  /// A sticker pack was saved or deleted (issue #2132). Sent to everyone online; clients read
  /// `GET /api/v1/sticker-packs` again. Older clients skip the event.
  StickerPacksUpdate,
  /// A guest's membership of a space ran out and they were removed. Sent to the guest, the sponsor
  /// if still in the space, and the space's admins.
  GuestExpired {
    space_id: SpaceId,
    user: UserSummary,
  },
  /// Guest memberships are about to end, got a new end ended or got a new sponsor:
  /// read `GET /guests/expiring` again.
  /// Sent to the guests, their sponsors and the spaces' admins; one per run of the notices, however
  /// many guests it is about.
  GuestTermsUpdate,
  /// A member acknowledged an urgent message. Sent to the message's sender and to the member's
  /// other devices.
  MessageAck {
    conversation_id: ConversationId,
    message_id: MessageId,
    user_id: UserId,
  },
  /// A member of a DM or group DM read up to `message_id`. Sent only to members who send receipts
  /// themselves, and only if the reader does.
  ReadReceipt {
    conversation_id: ConversationId,
    user_id: UserId,
    message_id: MessageId,
  },
  /// Every other member of a DM or group DM has the conversation's messages up to `message_id` on
  /// at least one device (delivered ticks, issue #598). An aggregate, not per member; sent only to
  /// members who share delivery themselves, and only while all others do.
  DeliveryUpdate {
    conversation_id: ConversationId,
    message_id: MessageId,
  },
  /// The user's unread and mention counts of a conversation changed because their read position
  /// moved (on any of their devices). Sent only to that user. New messages raise the counts without
  /// this event: clients count them from `message_create` (notifications.md, "Unread counts").
  UnreadUpdate {
    conversation_id: ConversationId,
    unread_count: u32,
    mention_count: u32,
  },
  /// The user's notification settings (DND schedule and overrides, push mode) changed on another
  /// device; refetch `GET /me/notification-settings`. Sent only to that user.
  NotificationSettingsUpdate,
  /// The user's standing in a thread changed: a reply was written in a thread they follow, they
  /// followed or unfollowed it (here, on another device or by an automatic follow), or their
  /// thread read position moved. Carries the thread's counts for that user, so the client doesn't
  /// read `GET /threads` and `GET /unread` again. Sent only to that user.
  ThreadUpdate {
    conversation_id: ConversationId,
    thread_id: ThreadId,
    #[serde(default)]
    state: ThreadFollowState,
  },
  /// The first participant joined: a call is running in the conversation.
  CallStart {
    conversation_id: ConversationId,
    call_id: CallId,
    started_by: UserId,
    started_at: UnixMillis,
    is_ringing: bool,
    participants: Vec<CallRosterEntry>,
  },
  /// Someone joined or left, or the ringing stopped.
  CallUpdate {
    conversation_id: ConversationId,
    call_id: CallId,
    is_ringing: bool,
    participants: Vec<CallRosterEntry>,
    /// Why the call stopped ringing, once it did (#2500); absent while it rings and for a call
    /// that never rang.
    #[serde(rename = "ring_end", default, skip_serializing_if = "Option::is_none")]
    maybe_ring_end: Option<RingEndCause>,
  },
  /// The call is over: the last participant left, or one side of a 1:1 call did (`cause`).
  CallEnd {
    conversation_id: ConversationId,
    call_id: CallId,
    /// Absent from older servers, and when the last participant left.
    #[serde(default, skip_serializing_if = "CallEndCause::is_last_left")]
    cause: CallEndCause,
    /// `cancelled` when the call ended while it still rang (the caller hung up, #2500).
    #[serde(rename = "ring_end", default, skip_serializing_if = "Option::is_none")]
    maybe_ring_end: Option<RingEndCause>,
  },
  /// Somebody added people to the DM or group DM call `call_id`: the call moves into the meeting
  /// chat `to_conversation_id`. Devices in the call leave it and join the meeting's call; the DM
  /// itself stays as it was. Sent to the members of `conversation_id`.
  CallMove {
    conversation_id: ConversationId,
    call_id: CallId,
    to_conversation_id: ConversationId,
    moved_by: UserId,
  },
  /// Sent to all devices of the other members of a DM or group DM when a call starts there. Stop
  /// ringing when a `call_update` with `is_ringing: false` or `call_end` arrives.
  CallRing {
    conversation_id: ConversationId,
    call_id: CallId,
    from_user_id: UserId,
  },
  /// The user declined the ringing call `call_id` on one of their devices while it goes on ringing
  /// for others (a group DM, #2500): their devices stop ringing. Sent only to that user. In a DM
  /// the decline ends the ring for everybody (`call_update` with `ring_end`).
  CallRingEnd {
    conversation_id: ConversationId,
    call_id: CallId,
    cause: RingEndCause,
  },
  /// A user registered a new device. Members of shared conversations add it to their MLS groups
  /// (fetch `GET /users/{id}/devices`); the user's other devices also learn about it.
  DeviceAdd {
    user_id: UserId,
    device_id: DeviceId,
  },
  /// A new device of the user asks to be linked (e2ee.md §5). Sent to the user's devices; the first
  /// one that takes it up joins the relay, and the others get `device_link_closed`.
  DeviceLinkRequested {
    request: DeviceLinkRequest,
  },
  /// A pending link request is gone: drop its prompt.
  DeviceLinkClosed {
    request_id: String,
    reason: DeviceLinkClosedReason,
  },
  /// A device of a user was removed (lost phone, deactivation); members commit its removal from their groups.
  DeviceRemove {
    user_id: UserId,
    device_id: DeviceId,
  },
  SpaceUpdate {
    space_id: SpaceId,
  },
  SpaceMemberAdd {
    space_id: SpaceId,
    user: UserSummary,
  },
  SpaceMemberRemove {
    space_id: SpaceId,
    user_id: UserId,
  },
  TypingStart {
    conversation_id: ConversationId,
    user_id: UserId,
    /// The thread the reply is typed in; absent for the conversation itself (and from older
    /// clients, whose typing then shows in the conversation).
    #[serde(rename = "thread_id", default, skip_serializing_if = "Option::is_none")]
    maybe_thread_id: Option<ThreadId>,
  },
  /// The ballot box of an anonymous poll changed: a ballot came, was replaced or withdrawn, or the
  /// box closed (e2ee.md §4.12.1). Sent to the conversation's members, who fetch the box.
  BallotBoxChanged {
    conversation_id: ConversationId,
    message_id: MessageId,
    ballot_count: u32,
    is_closed: bool,
  },
  /// A device of another member says it has a page of the conversation's notes open, closed it or
  /// moved its caret ([`GatewayClientMessage::CanvasPresence`]); only the device can read what.
  CanvasPresence {
    conversation_id: ConversationId,
    user_id: UserId,
    device_id: DeviceId,
    sealed: Base64Bytes,
  },
  PresenceUpdate {
    user_id: UserId,
    /// Busy and be-right-back go as online/away plus `detailed_state` for older clients.
    #[serde(flatten, with = "crate::state_with_detail")]
    state: PresenceState,
    /// The user's custom status; absent if none (or just cleared).
    #[serde(rename = "status", default, skip_serializing_if = "Option::is_none")]
    maybe_status: Option<CustomStatus>,
  },
  #[serde(other)]
  Unknown,
}

impl GatewayEvent {
  /// The event's type as the wire names it (`message_create`): a name from the code, for tracing
  /// (docs/tracing.md), never anything the event carries.
  pub fn kind(&self) -> &'static str {
    match self {
      Self::MessageCreate { .. } => "message_create",
      Self::MlsMessage { .. } => "mls_message",
      Self::ConversationUpdate { .. } => "conversation_update",
      Self::MembershipAdd { .. } => "membership_add",
      Self::MembershipRemove { .. } => "membership_remove",
      Self::ConversationDelete { .. } => "conversation_delete",
      Self::WorkspaceUpdate { .. } => "workspace_update",
      Self::RoleEvidenceUpdate => "role_evidence_update",
      Self::LeaverUpdate => "leaver_update",
      Self::ChannelRolesUpdate { .. } => "channel_roles_update",
      Self::MeetingUpdate { .. } => "meeting_update",
      Self::MeetingNoticeDismiss { .. } => "meeting_notice_dismiss",
      Self::LobbyJoin { .. } => "lobby_join",
      Self::LobbyDecision { .. } => "lobby_decision",
      Self::ProfileUpdate { .. } => "profile_update",
      Self::AdminJoinRequestUpdate { .. } => "admin_join_request_update",
      Self::OrgRecoveryUpdate { .. } => "org_recovery_update",
      Self::IdentityResetUpdate => "identity_reset_update",
      Self::KeyBagUpdate { .. } => "key_bag_update",
      Self::ScheduledMessagesUpdate => "scheduled_messages_update",
      Self::CalendarUpdate { .. } => "calendar_update",
      Self::AnnouncementUpdate => "announcement_update",
      Self::AttachmentLimitUpdate { .. } => "attachment_limit_update",
      Self::HealthAlertUpdate => "health_alert_update",
      Self::SystemEvent { .. } => "system_event",
      Self::UserGroupUpdate { .. } => "user_group_update",
      Self::CustomEmojiUpdate => "custom_emoji_update",
      Self::StickerPacksUpdate => "sticker_packs_update",
      Self::GuestExpired { .. } => "guest_expired",
      Self::GuestTermsUpdate => "guest_terms_update",
      Self::MessageAck { .. } => "message_ack",
      Self::ReadReceipt { .. } => "read_receipt",
      Self::DeliveryUpdate { .. } => "delivery_update",
      Self::UnreadUpdate { .. } => "unread_update",
      Self::NotificationSettingsUpdate => "notification_settings_update",
      Self::ThreadUpdate { .. } => "thread_update",
      Self::CallStart { .. } => "call_start",
      Self::CallUpdate { .. } => "call_update",
      Self::CallEnd { .. } => "call_end",
      Self::CallMove { .. } => "call_move",
      Self::CallRing { .. } => "call_ring",
      Self::CallRingEnd { .. } => "call_ring_end",
      Self::DeviceAdd { .. } => "device_add",
      Self::DeviceLinkRequested { .. } => "device_link_requested",
      Self::DeviceLinkClosed { .. } => "device_link_closed",
      Self::DeviceRemove { .. } => "device_remove",
      Self::SpaceUpdate { .. } => "space_update",
      Self::SpaceMemberAdd { .. } => "space_member_add",
      Self::SpaceMemberRemove { .. } => "space_member_remove",
      Self::TypingStart { .. } => "typing_start",
      Self::BallotBoxChanged { .. } => "ballot_box_changed",
      Self::CanvasPresence { .. } => "canvas_presence",
      Self::PresenceUpdate { .. } => "presence_update",
      Self::Unknown => "unknown",
    }
  }
}

// The token must not end up in logs.
impl fmt::Debug for GatewayClientMessage {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Identify {
        device_id, activity, ..
      } => f
        .debug_struct("Identify")
        .field("token", &"[redacted]")
        .field("dpop_proof", &"[redacted]")
        .field("device_id", device_id)
        .field("activity", activity)
        .finish(),
      Self::Resume {
        session_id,
        last_seq,
        device_id,
        ..
      } => f
        .debug_struct("Resume")
        .field("token", &"[redacted]")
        .field("dpop_proof", &"[redacted]")
        .field("session_id", session_id)
        .field("last_seq", last_seq)
        .field("device_id", device_id)
        .finish(),
      Self::Heartbeat => f.write_str("Heartbeat"),
      Self::Typing {
        conversation_id,
        maybe_thread_id,
      } => f
        .debug_struct("Typing")
        .field("conversation_id", conversation_id)
        .field("maybe_thread_id", maybe_thread_id)
        .finish(),
      Self::CanvasPresence {
        conversation_id,
        sealed,
      } => f
        .debug_struct("CanvasPresence")
        .field("conversation_id", conversation_id)
        .field("sealed_bytes", &sealed.as_slice().len())
        .finish(),
      Self::SetActivity { activity } => f.debug_struct("SetActivity").field("activity", activity).finish(),
      Self::Attention { is_attentive } => f
        .debug_struct("Attention")
        .field("is_attentive", is_attentive)
        .finish(),
      Self::Delivered {
        conversation_id,
        message_id,
      } => f
        .debug_struct("Delivered")
        .field("conversation_id", conversation_id)
        .field("message_id", message_id)
        .finish(),
      Self::Unknown => f.write_str("Unknown"),
    }
  }
}

fn default_activity() -> DeviceActivity {
  DeviceActivity::Active
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{Id, Snowflake};

  fn conversation() -> ConversationId {
    ConversationId::from_snowflake(Snowflake::new(7).unwrap())
  }

  #[test]
  fn client_messages_have_stable_wire_format() {
    let json = serde_json::to_string(&GatewayClientMessage::Typing {
      conversation_id: conversation(),
      maybe_thread_id: None,
    })
    .unwrap();
    assert_eq!(json, r#"{"type":"typing","conversation_id":"7"}"#);
    assert_eq!(
      serde_json::to_string(&GatewayClientMessage::Heartbeat).unwrap(),
      r#"{"type":"heartbeat"}"#
    );
    let identify: GatewayClientMessage =
      serde_json::from_str(r#"{"type":"identify","token":"t","device_id":"3"}"#).unwrap();
    assert!(matches!(
      identify,
      GatewayClientMessage::Identify {
        activity: DeviceActivity::Active,
        ..
      }
    ));
  }

  /// The resume window is one more field: a ready from an older server has none.
  #[test]
  fn ready_names_the_resume_window_and_reads_without() {
    let old = r#"{"type":"ready","session_id":"s","user":{"id":"2","display_name":"Ann","kind":"member"}}"#;
    let GatewayServerMessage::Ready {
      maybe_resume_window_ms,
      ref user,
      ..
    } = serde_json::from_str(old).unwrap()
    else {
      panic!("not a ready");
    };
    assert_eq!(maybe_resume_window_ms, None);
    let ready = GatewayServerMessage::Ready {
      session_id: "s".into(),
      user: user.clone(),
      maybe_resume_window_ms: Some(120_000),
    };
    assert_eq!(
      serde_json::to_string(&ready).unwrap(),
      r#"{"type":"ready","session_id":"s","user":{"id":"2","display_name":"Ann","kind":"member"},"resume_window_ms":120000}"#
    );
  }

  #[test]
  fn typing_in_a_thread_names_it_and_stays_readable_without() {
    let thread = ThreadId::from_snowflake(Snowflake::new(9).unwrap());
    let json = serde_json::to_string(&GatewayClientMessage::Typing {
      conversation_id: conversation(),
      maybe_thread_id: Some(thread),
    })
    .unwrap();
    assert_eq!(json, r#"{"type":"typing","conversation_id":"7","thread_id":"9"}"#);
    let event = GatewayEvent::TypingStart {
      conversation_id: conversation(),
      user_id: UserId::from_snowflake(Snowflake::new(2).unwrap()),
      maybe_thread_id: Some(thread),
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(
      json,
      r#"{"type":"typing_start","conversation_id":"7","user_id":"2","thread_id":"9"}"#
    );
    assert_eq!(serde_json::from_str::<GatewayEvent>(&json).unwrap(), event);
    // From an older server or client: no thread, typing in the conversation.
    let old: GatewayEvent =
      serde_json::from_str(r#"{"type":"typing_start","conversation_id":"7","user_id":"2"}"#).unwrap();
    assert!(matches!(
      old,
      GatewayEvent::TypingStart {
        maybe_thread_id: None,
        ..
      }
    ));
  }

  #[test]
  fn attention_reports_have_a_stable_wire_format() {
    assert_eq!(
      serde_json::to_string(&GatewayClientMessage::Attention { is_attentive: true }).unwrap(),
      r#"{"type":"attention","is_attentive":true}"#
    );
    assert_eq!(
      serde_json::to_string(&GatewayEvent::NotificationSettingsUpdate).unwrap(),
      r#"{"type":"notification_settings_update"}"#
    );
  }

  #[test]
  fn conversation_delete_has_a_stable_wire_format() {
    let event = GatewayEvent::ConversationDelete {
      conversation_id: conversation(),
      maybe_signed_deletion: None,
      maybe_signed_space_deletion: None,
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(json, r#"{"type":"conversation_delete","conversation_id":"7"}"#);
    assert_eq!(serde_json::from_str::<GatewayEvent>(&json).unwrap(), event);
  }

  /// The signature is one more field: older clients, whose event has only the conversation, read
  /// the event as an unsigned deletion, and an older server's event reads as one here.
  #[test]
  fn a_signed_conversation_delete_stays_readable_for_older_clients() {
    use crate::Base64Bytes;

    #[derive(serde::Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum OlderEvent {
      ConversationDelete { conversation_id: ConversationId },
    }
    let event = GatewayEvent::ConversationDelete {
      conversation_id: conversation(),
      maybe_signed_deletion: Some(SignedChannelDeletion {
        payload: Base64Bytes::new(vec![1]),
        signature: Base64Bytes::new(vec![2]),
      }),
      maybe_signed_space_deletion: None,
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(
      json,
      r#"{"type":"conversation_delete","conversation_id":"7","signed_deletion":{"payload":"AQ==","signature":"Ag=="}}"#
    );
    assert_eq!(serde_json::from_str::<GatewayEvent>(&json).unwrap(), event);
    let OlderEvent::ConversationDelete { conversation_id } = serde_json::from_str(&json).unwrap();
    assert_eq!(conversation_id, conversation());
  }

  /// A space's signature is one more field (#1727): older clients read the event as before.
  #[test]
  fn a_conversation_delete_with_a_space_signature_has_a_stable_wire_format() {
    use crate::Base64Bytes;

    let event = GatewayEvent::ConversationDelete {
      conversation_id: conversation(),
      maybe_signed_deletion: None,
      maybe_signed_space_deletion: Some(SignedSpaceDeletion {
        payload: Base64Bytes::new(vec![1]),
        signature: Base64Bytes::new(vec![2]),
      }),
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(
      json,
      r#"{"type":"conversation_delete","conversation_id":"7","signed_space_deletion":{"payload":"AQ==","signature":"Ag=="}}"#
    );
    assert_eq!(serde_json::from_str::<GatewayEvent>(&json).unwrap(), event);
  }

  #[test]
  fn channel_roles_update_has_a_stable_wire_format() {
    let event = GatewayEvent::ChannelRolesUpdate {
      conversation_id: conversation(),
      version: 3,
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(
      json,
      r#"{"type":"channel_roles_update","conversation_id":"7","version":3}"#
    );
    assert_eq!(serde_json::from_str::<GatewayEvent>(&json).unwrap(), event);
  }

  #[test]
  fn unknown_client_message_is_tolerated() {
    let message: GatewayClientMessage = serde_json::from_str(r#"{"type":"teleport","x":1}"#).unwrap();
    assert!(matches!(message, GatewayClientMessage::Unknown));
  }

  #[test]
  fn tokens_are_redacted_in_debug_output() {
    let message = GatewayClientMessage::Identify {
      token: "secret-token".into(),
      device_id: DeviceId::from_snowflake(Snowflake::new(1).unwrap()),
      activity: DeviceActivity::Idle,
      maybe_dpop_proof: Some("secret-proof".into()),
    };
    assert!(!format!("{message:?}").contains("secret-token"));
    assert!(!format!("{message:?}").contains("secret-proof"));
  }

  #[test]
  fn server_events_round_trip_and_tolerate_unknown_types() {
    let event = GatewayServerMessage::Event {
      seq: 5,
      event: GatewayEvent::TypingStart {
        conversation_id: conversation(),
        user_id: UserId::from_snowflake(Snowflake::new(9).unwrap()),
        maybe_thread_id: None,
      },
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(
      json,
      r#"{"type":"event","seq":5,"event":{"type":"typing_start","conversation_id":"7","user_id":"9"}}"#
    );
    assert_eq!(
      serde_json::from_str::<GatewayServerMessage>(&json).unwrap(),
      event
    );

    let future: GatewayServerMessage =
      serde_json::from_str(r#"{"type":"event","seq":6,"event":{"type":"poll_vote","poll":1}}"#).unwrap();
    assert_eq!(
      future,
      GatewayServerMessage::Event {
        seq: 6,
        event: GatewayEvent::Unknown
      }
    );
    let future_frame: GatewayServerMessage = serde_json::from_str(r#"{"type":"maintenance"}"#).unwrap();
    assert_eq!(future_frame, GatewayServerMessage::Unknown);
  }

  #[test]
  fn call_move_has_a_stable_wire_format() {
    let event = GatewayEvent::CallMove {
      conversation_id: conversation(),
      call_id: CallId::from_snowflake(Snowflake::new(8).unwrap()),
      to_conversation_id: ConversationId::from_snowflake(Snowflake::new(10).unwrap()),
      moved_by: UserId::from_snowflake(Snowflake::new(9).unwrap()),
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(
      json,
      r#"{"type":"call_move","conversation_id":"7","call_id":"8","to_conversation_id":"10","moved_by":"9"}"#
    );
    assert_eq!(serde_json::from_str::<GatewayEvent>(&json).unwrap(), event);
  }

  /// #2500: why the ring ended rides on `call_update` and `call_end`; while it rings it is absent.
  #[test]
  fn ring_ends_have_a_stable_wire_format() {
    let call_id = CallId::from_snowflake(Snowflake::new(8).unwrap());
    let declined = GatewayEvent::CallUpdate {
      conversation_id: conversation(),
      call_id,
      is_ringing: false,
      participants: Vec::new(),
      maybe_ring_end: Some(RingEndCause::Declined),
    };
    let json = r#"{"type":"call_update","conversation_id":"7","call_id":"8","is_ringing":false,"participants":[],"ring_end":"declined"}"#;
    assert_eq!(serde_json::to_string(&declined).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), declined);
    let ringing =
      r#"{"type":"call_update","conversation_id":"7","call_id":"8","is_ringing":true,"participants":[]}"#;
    let GatewayEvent::CallUpdate { maybe_ring_end, .. } = serde_json::from_str(ringing).unwrap() else {
      panic!("a call update");
    };
    assert_eq!(maybe_ring_end, None);
    let newer = json.replace(r#""declined""#, r#""forwarded""#);
    let GatewayEvent::CallUpdate { maybe_ring_end, .. } = serde_json::from_str(&newer).unwrap() else {
      panic!("a call update");
    };
    assert_eq!(
      maybe_ring_end,
      Some(RingEndCause::Unknown),
      "a newer cause still parses"
    );

    let cancelled = GatewayEvent::CallEnd {
      conversation_id: conversation(),
      call_id,
      cause: CallEndCause::LastLeft,
      maybe_ring_end: Some(RingEndCause::Cancelled),
    };
    let json = r#"{"type":"call_end","conversation_id":"7","call_id":"8","ring_end":"cancelled"}"#;
    assert_eq!(serde_json::to_string(&cancelled).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), cancelled);

    let own = GatewayEvent::CallRingEnd {
      conversation_id: conversation(),
      call_id,
      cause: RingEndCause::Busy,
    };
    let json = r#"{"type":"call_ring_end","conversation_id":"7","call_id":"8","cause":"busy"}"#;
    assert_eq!(serde_json::to_string(&own).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), own);
  }

  #[test]
  fn admin_join_request_update_has_a_stable_wire_format() {
    let event = GatewayEvent::AdminJoinRequestUpdate {
      conversation_id: conversation(),
      user_id: UserId::from_snowflake(Snowflake::new(9).unwrap()),
      change: AdminJoinRequestChange::Requested,
    };
    let json =
      r#"{"type":"admin_join_request_update","conversation_id":"7","user_id":"9","change":"requested"}"#;
    assert_eq!(serde_json::to_string(&event).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), event);
  }

  #[test]
  fn health_alert_update_carries_nothing_and_has_a_stable_wire_format() {
    let json = r#"{"type":"health_alert_update"}"#;
    assert_eq!(
      serde_json::to_string(&GatewayEvent::HealthAlertUpdate).unwrap(),
      json
    );
    assert_eq!(
      serde_json::from_str::<GatewayEvent>(json).unwrap(),
      GatewayEvent::HealthAlertUpdate
    );
  }

  #[test]
  fn meeting_notice_dismiss_has_a_stable_wire_format() {
    let event = GatewayEvent::MeetingNoticeDismiss {
      meeting_id: MeetingId::from_snowflake(Snowflake::new(5).unwrap()),
      starts_at: UnixMillis(1_800_000_000_000),
      dismissed_at: UnixMillis(1_799_999_700_000),
    };
    let json = r#"{"type":"meeting_notice_dismiss","meeting_id":"5","starts_at":1800000000000,"dismissed_at":1799999700000}"#;
    assert_eq!(serde_json::to_string(&event).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), event);
    assert_eq!(event.kind(), "meeting_notice_dismiss");
  }

  #[test]
  fn attachment_limit_update_has_a_stable_wire_format() {
    let event = GatewayEvent::AttachmentLimitUpdate {
      max_attachment_bytes: 1024,
    };
    let json = r#"{"type":"attachment_limit_update","max_attachment_bytes":1024}"#;
    assert_eq!(serde_json::to_string(&event).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), event);
  }

  #[test]
  fn calendar_update_has_a_stable_wire_format() {
    let event = GatewayEvent::CalendarUpdate {
      calendar_id: CalendarId::from_snowflake(Snowflake::new(5).unwrap()),
      sync_token: CalendarSyncToken::new("1.9".into()),
      version: 2,
    };
    let json = r#"{"type":"calendar_update","calendar_id":"5","sync_token":"1.9","version":2}"#;
    assert_eq!(serde_json::to_string(&event).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), event);
    assert_eq!(event.kind(), "calendar_update");
  }

  #[test]
  fn delivery_frames_have_a_stable_wire_format() {
    let message_id = MessageId::from_snowflake(Snowflake::new(9).unwrap());
    let frame = GatewayClientMessage::Delivered {
      conversation_id: conversation(),
      message_id,
    };
    let json = r#"{"type":"delivered","conversation_id":"7","message_id":"9"}"#;
    assert_eq!(serde_json::to_string(&frame).unwrap(), json);
    assert!(matches!(
      serde_json::from_str::<GatewayClientMessage>(json).unwrap(),
      GatewayClientMessage::Delivered { message_id: parsed, .. } if parsed == message_id
    ));
    let event = GatewayEvent::DeliveryUpdate {
      conversation_id: conversation(),
      message_id,
    };
    let json = r#"{"type":"delivery_update","conversation_id":"7","message_id":"9"}"#;
    assert_eq!(serde_json::to_string(&event).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), event);
  }

  #[test]
  fn unread_update_has_a_stable_wire_format() {
    let event = GatewayEvent::UnreadUpdate {
      conversation_id: conversation(),
      unread_count: 3,
      mention_count: 1,
    };
    let json = r#"{"type":"unread_update","conversation_id":"7","unread_count":3,"mention_count":1}"#;
    assert_eq!(serde_json::to_string(&event).unwrap(), json);
    assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), event);
    // Older clients that don't know the event yet skip it.
    let unknown: GatewayEvent =
      serde_json::from_str(r#"{"type":"unread_update_v2","conversation_id":"7"}"#).unwrap();
    assert_eq!(unknown, GatewayEvent::Unknown);
  }

  mod thread_update {
    use super::*;
    use crate::{ThreadCounts, ThreadFollowReason};

    #[test]
    fn carries_the_counts_in_a_stable_wire_format() {
      let event = GatewayEvent::ThreadUpdate {
        conversation_id: conversation(),
        thread_id: ThreadId::from_snowflake(Snowflake::new(8).unwrap()),
        state: ThreadFollowState::Following(ThreadCounts {
          follow_reason: ThreadFollowReason::Replied,
          reply_count: 4,
          unread_count: 2,
          mention_count: 1,
          maybe_last_reply_id: Some(MessageId::from_snowflake(Snowflake::new(12).unwrap())),
          maybe_last_read: Some(MessageId::from_snowflake(Snowflake::new(10).unwrap())),
        }),
      };
      let json = r#"{"type":"thread_update","conversation_id":"7","thread_id":"8","state":{"follow":"following","follow_reason":"replied","reply_count":4,"unread_count":2,"mention_count":1,"last_reply_id":"12","last_read_message_id":"10"}}"#;
      assert_eq!(serde_json::to_string(&event).unwrap(), json);
      assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), event);
    }

    #[test]
    fn an_unfollow_carries_no_counts() {
      let event = GatewayEvent::ThreadUpdate {
        conversation_id: conversation(),
        thread_id: ThreadId::from_snowflake(Snowflake::new(8).unwrap()),
        state: ThreadFollowState::Unfollowed,
      };
      let json =
        r#"{"type":"thread_update","conversation_id":"7","thread_id":"8","state":{"follow":"unfollowed"}}"#;
      assert_eq!(serde_json::to_string(&event).unwrap(), json);
      assert_eq!(serde_json::from_str::<GatewayEvent>(json).unwrap(), event);
    }

    #[test]
    fn a_state_this_version_does_not_know_and_none_read_as_unknown() {
      for json in [
        r#"{"type":"thread_update","conversation_id":"7","thread_id":"8","state":{"follow":"muted","level":3}}"#,
        r#"{"type":"thread_update","conversation_id":"7","thread_id":"8"}"#,
        r#"{"type":"thread_update","conversation_id":"7","thread_id":"8","state":{"follow":"following"}}"#,
      ] {
        let parsed: GatewayEvent = serde_json::from_str(json).unwrap();
        assert!(
          matches!(
            parsed,
            GatewayEvent::ThreadUpdate {
              state: ThreadFollowState::Unknown,
              ..
            }
          ),
          "{json}"
        );
      }
    }
  }

  #[test]
  fn presence_update_carries_the_custom_status_when_there_is_one() {
    let event = GatewayEvent::PresenceUpdate {
      user_id: UserId::from_snowflake(Snowflake::new(2).unwrap()),
      state: PresenceState::Online,
      maybe_status: Some(CustomStatus {
        maybe_emoji: Some("🌴".into()),
        maybe_text: Some("Vacation".into()),
        maybe_expires_at: Some(crate::UnixMillis(1000)),
        maybe_activity: None,
      }),
    };
    assert_eq!(
      serde_json::to_string(&event).unwrap(),
      r#"{"type":"presence_update","user_id":"2","state":"online","status":{"emoji":"🌴","text":"Vacation","expires_at":1000}}"#
    );
    assert_eq!(
      serde_json::from_str::<GatewayEvent>(&serde_json::to_string(&event).unwrap()).unwrap(),
      event
    );
    let old: GatewayEvent =
      serde_json::from_str(r#"{"type":"presence_update","user_id":"2","state":"away"}"#).unwrap();
    assert!(matches!(
      old,
      GatewayEvent::PresenceUpdate {
        maybe_status: None,
        ..
      }
    ));
  }

  #[test]
  fn presence_update_wire_format() {
    let event = GatewayEvent::PresenceUpdate {
      user_id: UserId::from_snowflake(Snowflake::new(2).unwrap()),
      state: PresenceState::DoNotDisturb,
      maybe_status: None,
    };
    assert_eq!(
      serde_json::to_string(&event).unwrap(),
      r#"{"type":"presence_update","user_id":"2","state":"dnd"}"#
    );
  }

  #[test]
  fn a_busy_presence_update_names_its_legacy_state_for_older_clients() {
    let event = GatewayEvent::PresenceUpdate {
      user_id: UserId::from_snowflake(Snowflake::new(2).unwrap()),
      state: PresenceState::Busy,
      maybe_status: None,
    };
    let json = r#"{"type":"presence_update","user_id":"2","state":"online","detailed_state":"busy"}"#;
    assert_eq!(serde_json::to_string(&event).unwrap(), json);
    assert!(matches!(
      serde_json::from_str::<GatewayEvent>(json).unwrap(),
      GatewayEvent::PresenceUpdate {
        state: PresenceState::Busy,
        ..
      }
    ));
  }
}
