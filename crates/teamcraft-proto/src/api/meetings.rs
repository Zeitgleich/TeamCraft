use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{
  Base64Bytes, ConversationId, IdempotencyKey, MailLanguage, MeetingId, SpaceId, UnixMillis, UserId,
  UserSummary, Weekday,
};

wire_enum! {
  pub enum MeetingStatus {
    Scheduled => "scheduled",
    /// Cancelled by the organizer; the chat stays readable.
    Cancelled => "cancelled",
    Ended => "ended",
  }
}

wire_enum! {
  pub enum MeetingKind {
    /// Planned in advance; announced by e-mail and stored in CalDAV.
    Scheduled => "scheduled",
    /// "Meet now": starts immediately and is shared by link.
    Instant => "instant",
  }
}

wire_enum! {
  /// An invitee's answer (iCalendar `PARTSTAT`).
  pub enum RsvpStatus {
    NeedsAction => "needs_action",
    Accepted => "accepted",
    Declined => "declined",
    Tentative => "tentative",
  }
}

wire_enum! {
  pub enum RecurrenceFrequency {
    Daily => "daily",
    Weekly => "weekly",
    Monthly => "monthly",
  }
}

wire_enum! {
  /// What `DELETE /api/v1/meetings/{id}` cancels of a repeating meeting.
  pub enum CancelScope {
    /// The whole meeting (the default, and the only scope of a meeting that doesn't repeat).
    Series => "series",
    /// One occurrence; the others stay.
    Occurrence => "occurrence",
    /// The occurrence and every one after it: the series ends before it.
    Following => "following",
  }
}

wire_enum! {
  /// A guest's place in the lobby of a meeting.
  pub enum LobbyState {
    Waiting => "waiting",
    Admitted => "admitted",
    Denied => "denied",
  }
}

/// A recurrence (iCalendar `RRULE` with `FREQ`, `INTERVAL`, `BYDAY` and `COUNT` or `UNTIL`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MeetingRecurrence {
  pub frequency: RecurrenceFrequency,
  /// Every n-th day, week or month; at least 1.
  pub interval: u32,
  /// Only on these days of the week (daily and weekly series; "Monday to Friday"). Empty: every
  /// day of a daily series, the first occurrence's day of a weekly one.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub weekdays: Vec<Weekday>,
  /// Number of occurrences, the first included. At most one of `count` and `until`; without both
  /// the series is open ended.
  #[serde(rename = "count", default, skip_serializing_if = "Option::is_none")]
  pub maybe_count: Option<u32>,
  /// No occurrence starts after this time.
  #[serde(rename = "until", default, skip_serializing_if = "Option::is_none")]
  pub maybe_until: Option<UnixMillis>,
  /// Occurrences on a public holiday of the instance's region are left out (#1053), like cancelled
  /// ones: listed as `is_occurrence_holiday`, `EXDATE` in the calendar, and the organizer can keep
  /// one by restoring it. Absent from older clients and servers: nothing is skipped.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub skips_holidays: bool,
}

/// Somebody invited to a meeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MeetingInvitee {
  /// A TeamCraft user (member or guest).
  User { user_id: UserId },
  /// Somebody without an account: invited by e-mail with the meeting's shared guest link.
  External {
    email: String,
    #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
    maybe_name: Option<String>,
    /// The organizer sends this invitee's invitation, its updates and its cancellation from their
    /// own mail program (docs/meetings.md, "Invitations from your own mail"): the server never
    /// mails them. Once set it stays set; leaving it out keeps it.
    #[serde(
      rename = "sent_by_organizer",
      default,
      skip_serializing_if = "std::ops::Not::not"
    )]
    is_sent_by_organizer: bool,
  },
  /// "Everyone in Space A": the space's members who aren't guests, as they are at each meeting
  /// (docs/calendar.md §6.2). At most one per meeting, set when it is scheduled; the organizer must
  /// be a member of the space who isn't a guest. The meeting's chat is the space's members group.
  SpaceMembers { space_id: SpaceId },
  /// An invitee kind of a newer version; refused by the server.
  #[serde(other)]
  Unknown,
}

/// `POST /api/v1/meetings`: schedules a meeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateMeetingRequest {
  pub title: String,
  #[serde(rename = "description", default, skip_serializing_if = "Option::is_none")]
  pub maybe_description: Option<String>,
  pub starts_at: UnixMillis,
  pub ends_at: UnixMillis,
  #[serde(default)]
  pub invitees: Vec<MeetingInvitee>,
  #[serde(rename = "recurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_recurrence: Option<MeetingRecurrence>,
  /// Guests wait for the host to admit them (default: yes).
  #[serde(default = "default_true")]
  pub has_lobby: bool,
  /// The space it is scheduled in: it is listed there (#954). Ignored unless the caller is a member
  /// of that space.
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space: Option<SpaceId>,
  /// Client-generated key that makes a retry of this request return the original result instead
  /// of creating a second one. Optional so older clients keep working.
  #[serde(rename = "idempotency_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_idempotency_key: Option<IdempotencyKey>,
  /// The organizer's app language: the language of the mails the server sends for this meeting
  /// (invitation, update, cancellation). Optional so older clients keep working: English.
  #[serde(default)]
  pub language: MailLanguage,
}

/// `PATCH /api/v1/meetings/{id}`: changes what is set; invitees are replaced as a whole.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateMeetingRequest {
  #[serde(rename = "title", default, skip_serializing_if = "Option::is_none")]
  pub maybe_title: Option<String>,
  /// An empty string clears the description.
  #[serde(rename = "description", default, skip_serializing_if = "Option::is_none")]
  pub maybe_description: Option<String>,
  #[serde(rename = "starts_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_starts_at: Option<UnixMillis>,
  #[serde(rename = "ends_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_ends_at: Option<UnixMillis>,
  #[serde(rename = "invitees", default, skip_serializing_if = "Option::is_none")]
  pub maybe_invitees: Option<Vec<MeetingInvitee>>,
  #[serde(rename = "has_lobby", default, skip_serializing_if = "Option::is_none")]
  pub maybe_has_lobby: Option<bool>,
  /// A new repeat rule. A meeting that repeats keeps repeating; to end it, cancel the following
  /// occurrences (`CancelScope::Following`).
  #[serde(rename = "recurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_recurrence: Option<MeetingRecurrence>,
  /// The organizer's app language now; later mails of the meeting use it. Unset keeps the stored one.
  #[serde(rename = "language", default, skip_serializing_if = "Option::is_none")]
  pub maybe_language: Option<MailLanguage>,
}

/// Query of `DELETE /api/v1/meetings/{id}`: what to cancel. Without it the whole meeting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CancelMeetingQuery {
  #[serde(rename = "scope", default, skip_serializing_if = "Option::is_none")]
  pub maybe_scope: Option<CancelScope>,
  /// The start of the occurrence, as the list gives it; required for `occurrence` and `following`.
  #[serde(rename = "occurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_occurrence: Option<UnixMillis>,
}

/// `POST /api/v1/meetings/{id}/restore` (organizer only): takes a cancellation back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RestoreMeetingRequest {
  /// The cancelled occurrence to bring back; without it the cancelled meeting itself.
  #[serde(rename = "occurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_occurrence: Option<UnixMillis>,
}

/// `POST /api/v1/meetings/instant`: "Meet now".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateInstantMeetingRequest {
  #[serde(rename = "title", default, skip_serializing_if = "Option::is_none")]
  pub maybe_title: Option<String>,
  /// TeamCraft users who become members of the meeting chat right away, e.g. the people of a call
  /// that moves into the meeting (docs/meetings.md). No calendar entry and no e-mail.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub invitees: Vec<UserId>,
  /// The space it is started in: it is listed there (#954). Ignored unless the caller is a member
  /// of that space.
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space: Option<SpaceId>,
  /// Client-generated key that makes a retry of this request return the original result instead
  /// of creating a second one. Optional so older clients keep working.
  #[serde(rename = "idempotency_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_idempotency_key: Option<IdempotencyKey>,
}

/// `PUT /api/v1/meetings/{id}/rsvp`: the caller's answer to an invitation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SetRsvpRequest {
  pub status: RsvpStatus,
}

/// `POST /api/v1/meetings/{id}/notices/dismiss`: the caller dealt with the reminder or start notice
/// of one occurrence on a device (joined from it, or swiped it away where the platform tells), so
/// their other phones take it down (docs/notifications.md, "Meeting notices"). It can name only an
/// occurrence the caller was notified of; reporting it twice does nothing more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DismissMeetingNoticeRequest {
  /// The start of the occurrence, as in the push (`PushMeeting::starts_at`).
  pub starts_at: UnixMillis,
}

/// One invitee with the answer so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MeetingAttendeeResponse {
  #[serde(rename = "user_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_user_id: Option<UserId>,
  #[serde(rename = "email", default, skip_serializing_if = "Option::is_none")]
  pub maybe_email: Option<String>,
  #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_name: Option<String>,
  pub rsvp: RsvpStatus,
  /// The organizer mails this invitee from their own mail program; the server doesn't.
  #[serde(
    rename = "sent_by_organizer",
    default,
    skip_serializing_if = "std::ops::Not::not"
  )]
  pub is_sent_by_organizer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MeetingResponse {
  pub id: MeetingId,
  pub title: String,
  #[serde(rename = "description", default, skip_serializing_if = "Option::is_none")]
  pub maybe_description: Option<String>,
  pub starts_at: UnixMillis,
  pub ends_at: UnixMillis,
  pub kind: MeetingKind,
  pub status: MeetingStatus,
  pub has_lobby: bool,
  pub organizer_user_id: UserId,
  /// The meeting chat.
  pub conversation_id: ConversationId,
  /// The space the meeting was scheduled in. Clients list it there; its chat stays outside spaces.
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space: Option<SpaceId>,
  /// Link for members; guests get personal links with a token (see `GuestLinkResponse`).
  pub join_url: String,
  #[serde(rename = "recurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_recurrence: Option<MeetingRecurrence>,
  /// Only this occurrence of the repeating meeting is cancelled (`status` is `cancelled`); the
  /// series goes on.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_occurrence_cancelled: bool,
  /// The occurrence is left out because it falls on a public holiday (the series skips holidays);
  /// `is_occurrence_cancelled` is set too, so older clients show it as cancelled. Restoring it keeps
  /// the meeting on that day.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_occurrence_holiday: bool,
  /// The caller hosts the meeting's lobby, as `ListLobbyResponse::is_host` would say: organizer or
  /// chat admin, in the meeting chat, meeting scheduled. Set in the meeting list only, so devices
  /// ask for the lobby of the meetings a chat admin hosts too (#1305); absent from older servers.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub can_host_lobby: bool,
  /// The space whose members are invited ("Everyone in Space A", `MeetingInvitee::SpaceMembers`).
  #[serde(rename = "invited_space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_invited_space: Option<SpaceId>,
  /// The answers of the space's members to a space-wide meeting, for the organizer's counts; the
  /// people who answered are in `attendees` as well.
  #[serde(rename = "space_answers", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space_answers: Option<SpaceAnswerCounts>,
  /// This occurrence of the series was moved: its start in the series, which names it for
  /// cancelling, restoring and moving it again (`starts_at` is where it is now). Listed occurrences
  /// only.
  #[serde(rename = "occurrence_of", default, skip_serializing_if = "Option::is_none")]
  pub maybe_occurrence_of: Option<UnixMillis>,
  /// The co-hosts as the server holds them (#1720): users who host the meeting with the
  /// organizer, from the organizer's last signed host list. For the badge and the menus; whose
  /// devices may let guests in is the signed list's word (`PUT .../meeting-hosts`), not this.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub co_host_user_ids: Vec<UserId>,
  pub attendees: Vec<MeetingAttendeeResponse>,
  /// Invitees whose invitation e-mail could not be sent (only set in replies to create and update).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub undelivered_invitations: Vec<String>,
}

/// `GET /api/v1/meetings/{id}/invitation` (organizer only): what the organizer's app needs besides
/// the meeting to write the invitation they send from their own mail program, the same one the
/// server's mail carries (`teamcraft_client_api::calendar::invitation`). The join link is the app's
/// own (`join_url` with the fingerprint the device pinned); the invitees are the meeting's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MeetingInvitationResponse {
  /// The iCalendar `UID`, the same in every mail about the meeting.
  pub uid: String,
  /// The iCalendar `SEQUENCE`; it grows with every change.
  pub sequence: i64,
  /// The organizer's address as the invitation names it (`ORGANIZER`).
  pub organizer_email: String,
  #[serde(rename = "organizer_name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_organizer_name: Option<String>,
  /// The organizer's IANA zone the times are written in (`UTC` without one).
  pub time_zone: String,
  /// The series' RRULE value in that zone's wall clock.
  #[serde(rename = "recurrence_rule", default, skip_serializing_if = "Option::is_none")]
  pub maybe_recurrence_rule: Option<String>,
  /// Starts the series leaves out (cancelled occurrences, skipped holidays).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub excluded_starts: Vec<UnixMillis>,
  /// The brand the meeting's mail goes out as: its name heads the meeting block.
  pub brand_name: String,
  /// The brand's help page, linked as "Need help?".
  #[serde(rename = "help_url", default, skip_serializing_if = "Option::is_none")]
  pub maybe_help_url: Option<String>,
  /// The brand's accent colour (`#rrggbb`) for the links of the HTML body.
  #[serde(rename = "link_color", default, skip_serializing_if = "Option::is_none")]
  pub maybe_link_color: Option<String>,
}

/// `POST /api/v1/meetings/{id}/invitations/sent` (organizer only): the organizer sends the
/// invitations of these e-mail invitees from their own mail program from now on, so the server
/// mails them nothing (no second invitation, no update, no cancellation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MarkInvitationsSentRequest {
  /// Addresses of the meeting's e-mail invitees (1 to 100).
  pub emails: Vec<String>,
}

/// How the members of the invited space answered a space-wide meeting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SpaceAnswerCounts {
  /// The space's members who aren't guests now (the organizer included).
  pub members: u32,
  pub accepted: u32,
  pub tentative: u32,
  pub declined: u32,
}

/// `PUT /api/v1/meetings/{id}/occurrences/{occurrence}` (organizer only): moves one occurrence of a
/// series, named by its start in the series, to another time (an occurrence override). The
/// invitees get an update for that occurrence; `POST .../restore` with the occurrence puts it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MoveOccurrenceRequest {
  pub starts_at: UnixMillis,
  pub ends_at: UnixMillis,
}

/// Query of `GET /api/v1/meetings`: the caller's meetings in a time range, soonest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListMeetingsQuery {
  /// Meetings ending after this time; default: now.
  #[serde(rename = "from", default, skip_serializing_if = "Option::is_none")]
  pub maybe_from: Option<UnixMillis>,
  /// Meetings starting before this time.
  #[serde(rename = "to", default, skip_serializing_if = "Option::is_none")]
  pub maybe_to: Option<UnixMillis>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListMeetingsResponse {
  pub meetings: Vec<MeetingResponse>,
  /// The server's clock when it answered: clients schedule meeting reminders on it, not on their
  /// own clock, which may be off (robustness.md, "Time"). Absent from older servers.
  #[serde(rename = "server_now", default, skip_serializing_if = "Option::is_none")]
  pub maybe_server_now: Option<UnixMillis>,
}

/// `POST /api/v1/meetings/{id}/guest-links`: a personal join link for somebody without an account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateGuestLinkRequest {
  /// Whom the link is for, for the host's overview; not verified.
  #[serde(rename = "label", default, skip_serializing_if = "Option::is_none")]
  pub maybe_label: Option<String>,
}

/// A one-time join link. The token is in the URL fragment, which browsers never send to servers.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GuestLinkResponse {
  pub join_url: String,
  pub expires_at: UnixMillis,
}

// The link is a credential and doesn't belong in logs.
impl std::fmt::Debug for GuestLinkResponse {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("GuestLinkResponse")
      .field("join_url", &"[redacted]")
      .field("expires_at", &self.expires_at)
      .finish()
  }
}

/// `POST /api/v1/meetings/join` (no authentication): trades a meeting link for a guest session.
/// Exactly one of the two tokens is given: the meeting link's token from its path, or the one-time
/// token of a personal link's `#invite=` fragment (which wins when a link has both).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct JoinMeetingRequest {
  /// The token from a personal link's `#invite=` fragment; usable once.
  #[serde(rename = "invite_token", default, skip_serializing_if = "Option::is_none")]
  pub maybe_invite_token: Option<String>,
  /// The token from the meeting link's path (`/meeting/<token>`).
  #[serde(rename = "link_token", default, skip_serializing_if = "Option::is_none")]
  pub maybe_link_token: Option<String>,
  /// How the guest is shown to the others ("Guest (unverified)" in clients).
  pub display_name: String,
}

impl std::fmt::Debug for JoinMeetingRequest {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("JoinMeetingRequest")
      .field(
        "invite_token",
        &self.maybe_invite_token.as_ref().map(|_| "[redacted]"),
      )
      .field(
        "link_token",
        &self.maybe_link_token.as_ref().map(|_| "[redacted]"),
      )
      .field("display_name", &self.display_name)
      .finish()
  }
}

/// `POST /api/v1/meetings/link/{token}/knock`: a member opened a meeting link. The meeting it
/// names, and where the member stands: in the chat already (`admitted`) or waiting in the lobby.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct KnockByLinkResponse {
  pub meeting_id: MeetingId,
  pub state: LobbyState,
}

/// A guest session: authenticate API and gateway with `guest_token` like with an access token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct JoinMeetingResponse {
  pub guest_token: String,
  /// The session ends after the meeting (plus the configured grace time).
  pub expires_at: UnixMillis,
  pub meeting_id: MeetingId,
  /// The meeting chat; the guest is a member once admitted.
  pub conversation_id: ConversationId,
  pub user_id: UserId,
  pub lobby_state: LobbyState,
  /// The fingerprint of the organizer's identity key as the server holds it, the `v` of the
  /// meeting's link. A guest's page takes it only for a link without `v` (one mailed before
  /// #987): it is the server's word (e2ee.md §4.6, "Meeting guests").
  #[serde(
    rename = "organizer_fingerprint",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_organizer_fingerprint: Option<String>,
}

impl std::fmt::Debug for JoinMeetingResponse {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("JoinMeetingResponse")
      .field("guest_token", &"[redacted]")
      .field("meeting_id", &self.meeting_id)
      .field("lobby_state", &self.lobby_state)
      .finish()
  }
}

/// A guest waiting in the lobby.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LobbyEntry {
  pub user: UserSummary,
  pub requested_at: UnixMillis,
  /// The guest or member knocked with the meeting link's token (not an old link): in a meeting
  /// without a lobby the organizer's device lets them in by itself.
  #[serde(default)]
  pub is_by_link: bool,
  /// The user has a device the organizer's device can add to the chat's encryption group (a
  /// guest's page sets one up while it waits).
  #[serde(default)]
  pub has_device: bool,
  /// The identity key fingerprint the guest's page reported with its device (hex). The organizer's
  /// device adds the guest only if the key it pins has this fingerprint, and shows its key code.
  #[serde(
    rename = "knock_fingerprint",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_knock_fingerprint: Option<String>,
}

/// `PUT /api/v1/meetings/{id}/lobby/me/device`: a waiting guest's device is set up, with the
/// fingerprint of its identity key (hex), which binds the key to this knock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GuestDeviceReadyRequest {
  pub fingerprint: String,
}

/// `GET /api/v1/meetings/{id}/lobby`: who waits for the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListLobbyResponse {
  pub entries: Vec<LobbyEntry>,
  /// The caller hosts the meeting and decides on every entry. Without it the caller is a member of
  /// a meeting without a lobby, shown only those who came with the meeting link, to let them in by
  /// itself (absent from older servers, which answer hosts only).
  #[serde(default = "default_true")]
  pub is_host: bool,
}

/// `PUT /api/v1/conversations/{id}/meeting-admitters` (the meeting's organizer): who may let
/// guests into the meeting chat's encryption group, as the organizer's identity key signs it
/// (`teamcraft_crypto::meeting_admitters`, e2ee.md §4.6, "Meeting guests"). Addressed by the chat,
/// which every device in it knows. The server keeps the newest per meeting and checks its shape
/// only: clients verify it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutMeetingAdmittersRequest {
  pub statement: Base64Bytes,
}

/// `GET /api/v1/conversations/{id}/meeting-admitters` (members of the meeting chat, admitted
/// guests too): the newest statement the organizer published; `404` before the first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MeetingAdmittersResponse {
  pub statement: Base64Bytes,
}

/// `PUT /api/v1/conversations/{id}/meeting-hosts` (the meeting's organizer): who hosts the meeting,
/// as the organizer's identity key signs it (`teamcraft_crypto::meeting_hosts`, e2ee.md §4.6,
/// "Meeting hosts", #1720). A list naming another organizer hands the meeting over. The server
/// checks the shape and that the people named are in the meeting chat; clients verify it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutMeetingHostsRequest {
  pub statement: Base64Bytes,
}

/// `GET /api/v1/conversations/{id}/meeting-hosts` (members of the meeting chat, admitted guests
/// too): every handover and the newest list, oldest first; empty before the first list. A checker
/// follows them from the organizer key it trusts (`meeting_hosts::verify_chain`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MeetingHostsResponse {
  pub statements: Vec<Base64Bytes>,
}

/// `GET /api/v1/meetings/{id}/lobby/me`: the caller's own place in the lobby.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LobbyStateResponse {
  pub state: LobbyState,
  /// No app of the organizer was seen letting guests in without a link secret (#987): an organizer
  /// on an older app can't let this guest in until it is updated.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_organizer_app_outdated: bool,
}

/// Result of `POST /api/internal/v1/meetings/replies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MeetingReplyResponse {
  /// Answers that matched an invitee of a known meeting; the rest was ignored.
  pub applied: u32,
}

/// `GET /api/v1/me/holiday-region` and the answer of `PUT`: whose public holidays the caller's
/// series skip (#1441). The instance's holiday feed counts on top of either region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HolidayRegionResponse {
  /// The caller's own region, one of `HOLIDAY_REGIONS`; absent: the instance's.
  #[serde(rename = "region", default, skip_serializing_if = "Option::is_none")]
  pub maybe_region: Option<String>,
  /// The instance's region, which applies without one of the caller's own; empty: none.
  #[serde(default)]
  pub instance_region: String,
  /// The instance has a holiday feed, whose holidays the series skip as well.
  #[serde(default)]
  pub has_instance_feed: bool,
}

/// `PUT /api/v1/me/holiday-region`: absent (or empty) goes back to the instance's region.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SetHolidayRegionRequest {
  #[serde(rename = "region", default, skip_serializing_if = "Option::is_none")]
  pub maybe_region: Option<String>,
}

fn default_true() -> bool {
  true
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn invitees_use_a_kind_tag() {
    let external: MeetingInvitee =
      serde_json::from_str(r#"{"kind":"external","email":"guest@example.com","name":"Guest"}"#).unwrap();
    assert_eq!(
      external,
      MeetingInvitee::External {
        email: "guest@example.com".into(),
        maybe_name: Some("Guest".into()),
        is_sent_by_organizer: false,
      }
    );
    let own_mail = MeetingInvitee::External {
      email: "guest@example.com".into(),
      maybe_name: None,
      is_sent_by_organizer: true,
    };
    assert_eq!(
      serde_json::to_string(&own_mail).unwrap(),
      r#"{"kind":"external","email":"guest@example.com","sent_by_organizer":true}"#
    );
    assert_eq!(
      serde_json::from_str::<MeetingInvitee>(r#"{"kind":"robot"}"#).unwrap(),
      MeetingInvitee::Unknown
    );
    let space: MeetingInvitee = serde_json::from_str(r#"{"kind":"space_members","space_id":"7"}"#).unwrap();
    assert_eq!(
      space,
      MeetingInvitee::SpaceMembers {
        space_id: <SpaceId as crate::Id>::from_snowflake(crate::Snowflake::new(7).unwrap())
      }
    );
    assert_eq!(
      serde_json::to_string(&space).unwrap(),
      r#"{"kind":"space_members","space_id":"7"}"#
    );
  }

  #[test]
  fn the_holiday_region_is_absent_for_the_instances() {
    let own: HolidayRegionResponse =
      serde_json::from_str(r#"{"region":"DE-BY","instance_region":"DE"}"#).unwrap();
    assert_eq!(own.maybe_region.as_deref(), Some("DE-BY"));
    assert!(!own.has_instance_feed);
    let instance = HolidayRegionResponse {
      maybe_region: None,
      instance_region: "AT".into(),
      has_instance_feed: true,
    };
    assert_eq!(
      serde_json::to_value(&instance).unwrap(),
      serde_json::json!({"instance_region": "AT", "has_instance_feed": true})
    );
    let back: SetHolidayRegionRequest = serde_json::from_str("{}").unwrap();
    assert!(back.maybe_region.is_none());
  }

  #[test]
  fn requests_default_to_a_lobby_and_no_invitees() {
    let request: CreateMeetingRequest =
      serde_json::from_str(r#"{"title":"Sync","starts_at":1000,"ends_at":2000}"#).unwrap();
    assert!(request.has_lobby && request.invitees.is_empty());
  }

  #[test]
  fn instant_meetings_invite_nobody_unless_asked() {
    let old: CreateInstantMeetingRequest = serde_json::from_str("{}").unwrap();
    assert!(old.invitees.is_empty());
    assert_eq!(serde_json::to_string(&old).unwrap(), "{}");
    let from_call: CreateInstantMeetingRequest = serde_json::from_str(r#"{"invitees":["5"]}"#).unwrap();
    assert_eq!(from_call.invitees.len(), 1);
  }

  const KEY_HEX: &str = "000102030405060708090a0b0c0d0e0f";

  #[test]
  fn create_requests_carry_an_optional_idempotency_key() {
    // Older clients send no key.
    let old: CreateMeetingRequest =
      serde_json::from_str(r#"{"title":"Sync","starts_at":1000,"ends_at":2000}"#).unwrap();
    assert_eq!(old.maybe_idempotency_key, None);
    assert!(
      serde_json::to_value(&old)
        .unwrap()
        .get("idempotency_key")
        .is_none()
    );

    let key = IdempotencyKey::from_hex(KEY_HEX).unwrap();
    let request: CreateMeetingRequest = serde_json::from_str(&format!(
      r#"{{"title":"Sync","starts_at":1000,"ends_at":2000,"idempotency_key":"{KEY_HEX}"}}"#
    ))
    .unwrap();
    assert_eq!(request.maybe_idempotency_key, Some(key));
    assert_eq!(
      serde_json::to_value(&request).unwrap()["idempotency_key"],
      KEY_HEX
    );

    // The mail language of older clients is English; a language this version doesn't know is kept.
    assert_eq!(request.language, MailLanguage::En);
    let german: CreateMeetingRequest =
      serde_json::from_str(r#"{"title":"Sync","starts_at":1000,"ends_at":2000,"language":"de"}"#).unwrap();
    assert_eq!(german.language, MailLanguage::De);
    let french: CreateMeetingRequest =
      serde_json::from_str(r#"{"title":"Sync","starts_at":1000,"ends_at":2000,"language":"fr"}"#).unwrap();
    assert_eq!(french.language, MailLanguage::Unknown("fr".into()));
    assert_eq!(
      serde_json::to_value(UpdateMeetingRequest::default()).unwrap(),
      serde_json::json!({})
    );

    let instant = CreateInstantMeetingRequest {
      maybe_title: None,
      invitees: Vec::new(),
      maybe_space: None,
      maybe_idempotency_key: Some(key),
    };
    assert_eq!(
      serde_json::to_string(&instant).unwrap(),
      format!(r#"{{"idempotency_key":"{KEY_HEX}"}}"#)
    );
    assert!(serde_json::from_str::<CreateInstantMeetingRequest>(r#"{"idempotency_key":"zz"}"#).is_err());

    let space: crate::CreateSpaceRequest = serde_json::from_str(&format!(
      r#"{{"name":"S","join_policy":"open","idempotency_key":"{KEY_HEX}"}}"#
    ))
    .unwrap();
    assert_eq!(space.maybe_idempotency_key, Some(key));
    let channel: crate::CreateChannelRequest = serde_json::from_str(&format!(
      r#"{{"name":"c","visibility":"private","idempotency_key":"{KEY_HEX}"}}"#
    ))
    .unwrap();
    assert_eq!(channel.maybe_idempotency_key, Some(key));
    let legacy: crate::CreateChannelRequest =
      serde_json::from_str(r#"{"name":"c","visibility":"private"}"#).unwrap();
    assert_eq!(legacy.maybe_idempotency_key, None);
  }

  #[test]
  fn lobbies_of_older_servers_are_a_hosts_and_admitters_travel_as_base64() {
    let old: ListLobbyResponse = serde_json::from_str(r#"{"entries":[]}"#).unwrap();
    assert!(old.is_host);
    let member: ListLobbyResponse = serde_json::from_str(r#"{"entries":[],"is_host":false}"#).unwrap();
    assert!(!member.is_host);

    let body = PutMeetingAdmittersRequest {
      statement: Base64Bytes::new(vec![1, 2, 3]),
    };
    let json = serde_json::to_string(&body).unwrap();
    assert_eq!(json, r#"{"statement":"AQID"}"#);
    let back: MeetingAdmittersResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(back.statement, body.statement);
  }

  #[test]
  fn statuses_tolerate_unknown_values() {
    let status: MeetingStatus = serde_json::from_str("\"postponed\"").unwrap();
    assert_eq!(status, MeetingStatus::Unknown("postponed".into()));
  }
}
