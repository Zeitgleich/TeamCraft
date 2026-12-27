//! Calendars (docs/calendar.md §4, §5): personal calendars of one user and team calendars of a
//! space, holding events and tasks as objects with a revision. An object's payload is ciphertext a
//! device sealed (`Encrypted` calendars) or iCalendar text the server can read (`ServerReadable`,
//! for CalDAV). Devices sync a calendar by an opaque token; every change is announced with
//! [`crate::GatewayEvent::CalendarUpdate`].

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{
  Base64Bytes, CalendarId, ConversationId, DeviceId, IdempotencyKey, SpaceId, UnixMillis, UserId, UserSummary,
};

/// Default of `[limits] max_personal_calendars` (docs/calendar.md §4.1).
pub const DEFAULT_MAX_PERSONAL_CALENDARS: u32 = 10;
/// Default of `[limits] max_team_calendars_per_space` (docs/calendar.md §4.2).
pub const DEFAULT_MAX_TEAM_CALENDARS_PER_SPACE: u32 = 20;
/// Default of `[limits] max_workspace_calendars`: whole-team calendars (docs/calendar.md §4.2a).
pub const DEFAULT_MAX_WORKSPACE_CALENDARS: u32 = 20;
/// Default of `[limits] max_events_per_calendar`: live objects (events, tasks, overrides) of one
/// calendar (docs/calendar.md §11).
pub const DEFAULT_MAX_EVENTS_PER_CALENDAR: u32 = 50_000;
/// Default of `[limits] max_calendar_payload_bytes`: one object's ciphertext (padded by the device to
/// a size bucket, so this bounds the padded size) or iCalendar text.
pub const DEFAULT_MAX_CALENDAR_PAYLOAD_BYTES: u64 = 64 * 1024;
/// Default of `[limits] calendar_tombstone_retention_days`: how long a deleted object is still
/// reported to devices syncing by token. A device whose token is older resyncs the calendar fully.
pub const DEFAULT_CALENDAR_TOMBSTONE_RETENTION_DAYS: u32 = 90;
/// Default of `[limits] max_calendar_shares`: people one personal calendar is shared with
/// (docs/calendar.md §5.4).
pub const DEFAULT_MAX_CALENDAR_SHARES: u32 = 50;
/// Objects per page of a listing or a change feed when the request names no limit.
pub const DEFAULT_CALENDAR_PAGE_SIZE: u32 = 200;
/// Most objects per page; a larger `limit` is cut to this.
pub const MAX_CALENDAR_PAGE_SIZE: u32 = 500;
/// Longest signed anchor of a team calendar the server keeps (the format is the crypto step's).
pub const MAX_CALENDAR_ANCHOR_BYTES: usize = 8 * 1024;
/// Longest signed protection record of a personal calendar (docs/calendar.md §5.1).
pub const MAX_CALENDAR_PROTECTION_RECORD_BYTES: usize = 4 * 1024;
/// Longest sealed name and colour of a personal calendar.
pub const MAX_SEALED_CALENDAR_DETAILS_BYTES: usize = 4 * 1024;

wire_enum! {
  /// Whose calendar it is.
  pub enum CalendarKind {
    /// One user's, seen only by their devices.
    Personal => "personal",
    /// A space's, read and written by the space's members who are not guests.
    Team => "team",
    /// The whole workspace's, read and written by every member who is not a guest (§4.2a).
    Workspace => "workspace",
  }
}

wire_enum! {
  /// Who edits an event of a team or whole-team calendar (docs/calendar.md §4.2b, D6). The
  /// calendar's signed anchor decides; this mirrors it for the server and the lists.
  #[derive(Default)]
  pub enum CalendarEditRule {
    /// Every member of the calendar.
    #[default]
    Everyone => "everyone",
    /// The event's creator and the workspace's owners and admins.
    CreatorAndAdmins => "creator_and_admins",
  }
}

impl CalendarKind {
  /// Sealed in a members group (a space's or the workspace's), not with a personal key.
  pub fn is_group(&self) -> bool {
    matches!(self, Self::Team | Self::Workspace)
  }
}

wire_enum! {
  /// What the server can read of the calendar's objects (docs/calendar.md §5).
  pub enum CalendarProtection {
    /// Objects are ciphertext only member devices open.
    Encrypted => "encrypted",
    /// Objects are iCalendar text, for CalDAV access (§7). Chosen by a visible, signed decision.
    ServerReadable => "server_readable",
  }
}

wire_enum! {
  /// What somebody may do with a personal calendar shared with them (docs/calendar.md §5.4). The
  /// owner's signed list in the calendar's group decides; the server's copy says what it hands out.
  pub enum CalendarShareLevel {
    /// Read every entry with all details.
    Read => "read",
    /// Also create, change and delete entries.
    Edit => "edit",
  }
}

wire_enum! {
  /// What an object is (docs/calendar.md §4.3). Visible to the server, like the object's size.
  pub enum CalendarEntryKind {
    /// A `VEVENT`: an appointment or a meeting.
    Event => "event",
    /// A `VTODO`.
    Task => "task",
  }
}

/// An event or task, made by the client that creates it (a UUID, also the iCalendar `UID`), so a
/// retried create can't make a second one. On the wire the hyphenated UUID form in lowercase;
/// upper case is read as the same ID.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CalendarEventId([u8; 16]);

/// Names one changed or cancelled occurrence of a series: an override is its own object under the
/// event (docs/calendar.md §4). For a server-readable calendar the client uses the `RECURRENCE-ID`;
/// for an encrypted one a value derived from it under the calendar's key, so the server doesn't
/// learn the occurrence's time (§5.3). 1 to 128 characters of `A-Z a-z 0-9 - _ . : + = /`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct CalendarOccurrenceKey(String);

/// Where a device's copy of a calendar stands: changes after it come from
/// `GET /calendars/{id}/changes`. Opaque to clients; only the server that made it reads it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(transparent)]
pub struct CalendarSyncToken(String);

/// iCalendar text of a server-readable object. Never in logs: `Debug` shows its length only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(transparent)]
pub struct ICalendarText(String);

/// A calendar as one of its readers (or a manager) sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarResponse {
  pub id: CalendarId,
  pub kind: CalendarKind,
  pub protection: CalendarProtection,
  /// Grows with every protection switch; devices refuse a lower one than they saw.
  pub protection_counter: u64,
  /// A personal calendar's last protection switch, signed by one of the owner's devices
  /// (docs/calendar.md §5.1). Team calendars keep theirs in the group context: `protection` only
  /// mirrors it there.
  #[serde(
    rename = "protection_record",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_protection_record: Option<Base64Bytes>,
  /// The space of a team calendar.
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space_id: Option<SpaceId>,
  /// Who edits an event of a team or whole-team calendar: a mirror of the anchor's (D6).
  #[serde(default)]
  pub edit_rule: CalendarEditRule,
  /// The encryption group of a team calendar: the space's one `space_members` group, shared by
  /// all its team calendars (docs/calendar.md §5.2). Absent until a device founds it.
  #[serde(rename = "conversation_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_conversation_id: Option<ConversationId>,
  pub details: CalendarDetails,
  /// The signed anchor of a team calendar (creator, space, name), verified by member devices.
  #[serde(rename = "anchor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_anchor: Option<Base64Bytes>,
  /// The user's first personal calendar: it can't be deleted.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_default: bool,
  /// Read-only: objects can't be written until it is restored.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_archived: bool,
  /// Grows with every change of the calendar itself (details, archive, anchor), not its objects.
  pub version: u64,
  /// Where the calendar's objects stand now.
  pub sync_token: CalendarSyncToken,
  /// Live objects (events, tasks, overrides).
  pub object_count: u32,
  pub created_at: UnixMillis,
  /// Whether the caller may rename, recolour, archive and delete it. A UI hint; the server checks
  /// again on every request.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub can_manage: bool,
  /// The owner of a personal calendar shared with the caller; absent for the caller's own.
  #[serde(rename = "owner_user_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_owner_user_id: Option<UserId>,
  /// What the caller may do with a personal calendar shared with them.
  #[serde(rename = "share_level", default, skip_serializing_if = "Option::is_none")]
  pub maybe_share_level: Option<CalendarShareLevel>,
  /// Who the caller's own personal calendar is shared with, as the server has it.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub shares: Vec<CalendarShare>,
  /// How the caller's own personal calendar is offered to everyone in the team, as the server has it.
  #[serde(rename = "team_share", default, skip_serializing_if = "Option::is_none")]
  pub maybe_team_share: Option<CalendarTeamShare>,
}

/// Somebody a personal calendar is shared with (docs/calendar.md §5.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarShare {
  pub user_id: UserId,
  pub level: CalendarShareLevel,
}

/// A personal calendar everyone in the team may add (docs/calendar.md §5.4), as its owner sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarTeamShare {
  pub level: CalendarShareLevel,
  /// Who asked for it and waits for one of the owner's devices to let them in.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub requests: Vec<UserId>,
}

/// Name and colour of a calendar. A team calendar's are readable by the server, like a channel's
/// name (docs/calendar.md §5.3); a personal calendar may seal them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "form", rename_all = "snake_case")]
pub enum CalendarDetails {
  Plain {
    name: String,
    #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
    maybe_color: Option<String>,
  },
  /// Sealed by the owner's device; only their devices read it.
  Sealed(SealedCalendarPayload),
  /// A form of a newer version.
  #[serde(other)]
  Unknown,
}

/// What a device sealed: the ciphertext and which key opens it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SealedCalendarPayload {
  /// The content key: a personal calendar's key in the key bag, or a team calendar group's key.
  pub content_key_id: Base64Bytes,
  /// The group's epoch the key belongs to (team calendars and shared personal ones).
  #[serde(rename = "mls_epoch", default, skip_serializing_if = "Option::is_none")]
  pub maybe_mls_epoch: Option<u64>,
  pub ciphertext: Base64Bytes,
}

/// An object's content: sealed for an `Encrypted` calendar, iCalendar text for a `ServerReadable`
/// one. The server refuses the form that doesn't match the calendar's protection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "form", rename_all = "snake_case")]
pub enum CalendarPayload {
  Sealed(SealedCalendarPayload),
  Plain {
    ical: ICalendarText,
  },
  /// A form of a newer version.
  #[serde(other)]
  Unknown,
}

/// One object of a calendar: an event or task series, or one occurrence's override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarObjectResponse {
  pub calendar_id: CalendarId,
  pub event_id: CalendarEventId,
  /// Present for an override of one occurrence.
  #[serde(rename = "occurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_occurrence: Option<CalendarOccurrenceKey>,
  pub entry_kind: CalendarEntryKind,
  /// Grows with every write; a deletion is a write too.
  pub revision: u64,
  /// The object was deleted: a tombstone, reported to devices that sync by token.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_deleted: bool,
  /// The content; for a tombstone the signed deletion, if the deleting device sent one (always for
  /// an encrypted calendar).
  #[serde(rename = "payload", default, skip_serializing_if = "Option::is_none")]
  pub maybe_payload: Option<CalendarPayload>,
  /// The device that wrote this revision, and its user.
  pub writer_device_id: DeviceId,
  pub writer_user_id: UserId,
  pub updated_at: UnixMillis,
}

/// `GET /api/v1/me/calendars`: the caller's personal calendars, those shared with them, and the team
/// calendars of the spaces they are a member (not a guest) of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListCalendarsResponse {
  pub calendars: Vec<CalendarResponse>,
}

/// `POST /api/v1/me/calendars`: a personal calendar. Asking for the default one when it exists
/// answers with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreatePersonalCalendarRequest {
  pub protection: CalendarProtection,
  pub details: CalendarDetails,
  /// The one personal calendar every user has, created by their first device (§4.1).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_default: bool,
  #[serde(rename = "idempotency_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_idempotency_key: Option<IdempotencyKey>,
}

/// `POST /api/v1/spaces/{id}/calendars`: a team calendar (space admins and server admins).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateTeamCalendarRequest {
  pub protection: CalendarProtection,
  /// Who edits an event (D6); the anchor signs it.
  #[serde(default)]
  pub edit_rule: CalendarEditRule,
  /// Kept byte for byte, like a channel's name: the anchor signs it (e2ee.md §4.6.5).
  pub name: String,
  #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
  pub maybe_color: Option<String>,
  #[serde(rename = "anchor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_anchor: Option<Base64Bytes>,
  #[serde(rename = "idempotency_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_idempotency_key: Option<IdempotencyKey>,
}

/// `PUT /api/v1/spaces/{id}/members-group` (and `PUT /api/v1/workspace/members-group`): the space's
/// one `space_members` group (the workspace's one `workspace_members` group), made now if it doesn't
/// exist yet (with every member who isn't a guest), and linked to its team (whole-team) calendars
/// (docs/calendar.md §5.2, §4.2a). A device that finds no encryption group in it founds one,
/// anchored as that members group (e2ee.md §4.15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SpaceMembersGroupResponse {
  pub conversation_id: ConversationId,
  /// Made by this request: nobody founded its encryption group yet.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_new: bool,
}

/// `PUT /api/v1/calendars/{id}/share-group`: the encryption group of the caller's personal calendar,
/// made now if it doesn't exist yet with the owner as its only member (docs/calendar.md §5.4). From
/// then on the server takes only entries sealed in it. The owner's device founds the group if nobody
/// did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarShareGroupResponse {
  pub conversation_id: ConversationId,
  /// Made by this request: nobody founded its encryption group yet.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_new: bool,
}

/// `PUT /api/v1/calendars/{id}/shares/{user_id}`: shares the caller's personal calendar with a member
/// account, or changes what they may do. The calendar needs its share group first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SetCalendarShareRequest {
  pub level: CalendarShareLevel,
  /// They added a calendar that is offered to everyone in the team: their access goes when the
  /// offer does.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_through_team: bool,
}

/// `PUT /api/v1/calendars/{id}/team-share`: offers the caller's personal calendar to everyone in the
/// team, or changes the level of everybody who added it (docs/calendar.md §5.4). The calendar needs
/// its share group first. `DELETE` ends the offer and the access of everybody who added it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SetCalendarTeamShareRequest {
  pub level: CalendarShareLevel,
}

/// Query of `GET /api/v1/calendar-offers`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListCalendarOffersQuery {
  /// `next_after` of the previous page.
  #[serde(rename = "after", default, skip_serializing_if = "Option::is_none")]
  pub maybe_after: Option<CalendarId>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

/// One page of the calendars colleagues offer to everyone in the team and the caller hasn't added,
/// by their owners' names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListCalendarOffersResponse {
  pub offers: Vec<CalendarOffer>,
  /// Absent on the last page.
  #[serde(rename = "next_after", default, skip_serializing_if = "Option::is_none")]
  pub maybe_next_after: Option<CalendarId>,
}

/// A calendar offered to everyone in the team. Its name is sealed for the people who added it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarOffer {
  pub calendar_id: CalendarId,
  pub owner: UserSummary,
  pub level: CalendarShareLevel,
  /// Offered since.
  pub offered_at: UnixMillis,
  /// The caller asked for it (`PUT /api/v1/calendars/{id}/share-request`) and waits for one of the
  /// owner's devices.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_requested: bool,
}

/// `PATCH /api/v1/calendars/{id}`: only the fields that are present change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateCalendarRequest {
  /// The version this change is based on; two changes can't overwrite each other unseen.
  pub expected_version: u64,
  #[serde(rename = "details", default, skip_serializing_if = "Option::is_none")]
  pub maybe_details: Option<CalendarDetails>,
  /// A team or whole-team calendar's new signed anchor, with a new name or edit rule.
  #[serde(rename = "anchor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_anchor: Option<Base64Bytes>,
  /// The edit rule the new anchor signs (a mirror, D6).
  #[serde(rename = "edit_rule", default, skip_serializing_if = "Option::is_none")]
  pub maybe_edit_rule: Option<CalendarEditRule>,
  #[serde(rename = "is_archived", default, skip_serializing_if = "Option::is_none")]
  pub maybe_is_archived: Option<bool>,
  /// A personal calendar shared with other apps: its new name as calendar apps show it (its own
  /// name is sealed). Ignored for other calendars.
  #[serde(rename = "dav_name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_dav_name: Option<String>,
}

/// `PUT /api/v1/calendars/{id}/objects/{event_id}`: writes an object if the stored revision is
/// still `base_revision` (0: there is none yet). Sending the same write again answers with what is
/// stored, so a retry after a lost response changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutCalendarObjectRequest {
  /// The caller's device that sealed or wrote it.
  pub device_id: DeviceId,
  /// An override of one occurrence instead of the series.
  #[serde(rename = "occurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_occurrence: Option<CalendarOccurrenceKey>,
  pub entry_kind: CalendarEntryKind,
  pub base_revision: u64,
  pub payload: CalendarPayload,
}

/// `DELETE /api/v1/calendars/{id}/objects/{event_id}`: leaves a tombstone if the stored revision
/// is still `base_revision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeleteCalendarObjectRequest {
  pub device_id: DeviceId,
  #[serde(rename = "occurrence", default, skip_serializing_if = "Option::is_none")]
  pub maybe_occurrence: Option<CalendarOccurrenceKey>,
  pub base_revision: u64,
  /// The signed deletion (docs/calendar.md §5.2), so a dropped deletion can't bring the event back
  /// on a device that saw it. Required for an encrypted calendar; a server-readable one may go
  /// without (a CalDAV tool can't sign).
  #[serde(rename = "tombstone", default, skip_serializing_if = "Option::is_none")]
  pub maybe_tombstone: Option<SealedCalendarPayload>,
}

/// `PUT /api/v1/calendars/{id}/protection`: switches the protection (docs/calendar.md §5.1). The
/// counter must be higher than the stored one; sending the stored switch again changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SetCalendarProtectionRequest {
  pub protection: CalendarProtection,
  pub counter: u64,
  /// The record signed by one of the owner's devices: required for a personal calendar. A team
  /// calendar's switch is a commit of its group; this request only mirrors it.
  #[serde(rename = "signed_record", default, skip_serializing_if = "Option::is_none")]
  pub maybe_signed_record: Option<Base64Bytes>,
  /// A personal calendar switched to `ServerReadable`: the plain name calendar apps show for it
  /// (its own name is sealed; docs/calendar.md §7.2). A switch to encrypted drops the stored one.
  #[serde(rename = "dav_name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_dav_name: Option<String>,
}

/// The stored object after a write, and where the calendar stands with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarObjectWriteResponse {
  pub object: CalendarObjectResponse,
  pub sync_token: CalendarSyncToken,
}

/// Query of `GET /api/v1/calendars/{id}/changes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CalendarChangesQuery {
  /// The token of the last sync.
  pub since: CalendarSyncToken,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

/// Objects changed after the token, oldest change first, deletions included. With `has_more` the
/// device asks again with the returned token. A token the server can't serve any more is refused
/// with `calendar_sync_token_expired`: the device lists the calendar fully.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarChangesResponse {
  pub changes: Vec<CalendarObjectResponse>,
  pub sync_token: CalendarSyncToken,
  pub has_more: bool,
}

/// Query of `GET /api/v1/calendars/{id}/objects`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListCalendarObjectsQuery {
  /// `next_after` of the previous page.
  #[serde(rename = "after", default, skip_serializing_if = "Option::is_none")]
  pub maybe_after: Option<u64>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
  /// Deletions the server still keeps too: the owner of a shared calendar signs them again
  /// (docs/calendar.md §5.4).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub with_deleted: bool,
}

/// One page of a full listing (live objects, with `with_deleted` deletions too). A full resync keeps
/// the **first** page's `sync_token` and, after the last page, asks for the changes since it: they
/// cover what changed while it paged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListCalendarObjectsResponse {
  pub objects: Vec<CalendarObjectResponse>,
  pub sync_token: CalendarSyncToken,
  /// Absent on the last page.
  #[serde(rename = "next_after", default, skip_serializing_if = "Option::is_none")]
  pub maybe_next_after: Option<u64>,
}

/// Why a calendar ID or occurrence key was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CalendarIdError {
  #[error("an event ID must be a UUID")]
  InvalidEventId,
  #[error("an occurrence key must be 1 to 128 characters of A-Z a-z 0-9 - _ . : + = /")]
  InvalidOccurrenceKey,
}

impl CalendarEventId {
  /// A fresh random (version 4) UUID from the operating system's random source.
  pub fn random() -> Self {
    let mut bytes = [0u8; 16];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Self(bytes)
  }

  pub fn from_bytes(bytes: [u8; 16]) -> Self {
    Self(bytes)
  }

  pub fn as_bytes(&self) -> &[u8; 16] {
    &self.0
  }

  /// The hyphenated form, `8-4-4-4-12` hex digits; either case.
  pub fn parse(text: &str) -> Result<Self, CalendarIdError> {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = text.split('-').collect();
    let is_shaped = parts.len() == GROUPS.len()
      && parts
        .iter()
        .zip(GROUPS)
        .all(|(part, len)| part.len() == len && part.bytes().all(|byte| byte.is_ascii_hexdigit()));
    if !is_shaped {
      return Err(CalendarIdError::InvalidEventId);
    }
    let digits: String = parts.concat();
    let mut bytes = [0u8; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
      *byte = u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16)
        .map_err(|_| CalendarIdError::InvalidEventId)?;
    }
    Ok(Self(bytes))
  }
}

impl fmt::Display for CalendarEventId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    for (index, byte) in self.0.iter().enumerate() {
      if matches!(index, 4 | 6 | 8 | 10) {
        f.write_str("-")?;
      }
      write!(f, "{byte:02x}")?;
    }
    Ok(())
  }
}

impl fmt::Debug for CalendarEventId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "CalendarEventId({self})")
  }
}

impl std::str::FromStr for CalendarEventId {
  type Err = CalendarIdError;

  fn from_str(text: &str) -> Result<Self, Self::Err> {
    Self::parse(text)
  }
}

impl Serialize for CalendarEventId {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(self)
  }
}

impl<'de> Deserialize<'de> for CalendarEventId {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    let text = String::deserialize(deserializer)?;
    Self::parse(&text).map_err(de::Error::custom)
  }
}

impl utoipa::PartialSchema for CalendarEventId {
  fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
    utoipa::openapi::schema::ObjectBuilder::new()
      .schema_type(utoipa::openapi::schema::SchemaType::Type(
        utoipa::openapi::schema::Type::String,
      ))
      .pattern(Some(
        "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$",
      ))
      .into()
  }
}

impl utoipa::ToSchema for CalendarEventId {}

impl CalendarOccurrenceKey {
  pub const MAX_LEN: usize = 128;

  pub fn parse(value: &str) -> Result<Self, CalendarIdError> {
    let is_valid = !value.is_empty()
      && value.len() <= Self::MAX_LEN
      && value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:+=/".contains(&byte));
    if is_valid {
      Ok(Self(value.to_owned()))
    } else {
      Err(CalendarIdError::InvalidOccurrenceKey)
    }
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl fmt::Display for CalendarOccurrenceKey {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.0)
  }
}

impl<'de> Deserialize<'de> for CalendarOccurrenceKey {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    let text = String::deserialize(deserializer)?;
    Self::parse(&text).map_err(de::Error::custom)
  }
}

impl utoipa::PartialSchema for CalendarOccurrenceKey {
  fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
    utoipa::openapi::schema::ObjectBuilder::new()
      .schema_type(utoipa::openapi::schema::SchemaType::Type(
        utoipa::openapi::schema::Type::String,
      ))
      .pattern(Some("^[A-Za-z0-9_.:+=/-]{1,128}$"))
      .into()
  }
}

impl utoipa::ToSchema for CalendarOccurrenceKey {}

impl CalendarSyncToken {
  pub fn new(token: String) -> Self {
    Self(token)
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl ICalendarText {
  pub fn new(text: String) -> Self {
    Self(text)
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }

  pub fn into_string(self) -> String {
    self.0
  }
}

impl fmt::Debug for ICalendarText {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "ICalendarText({} bytes)", self.0.len())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{Id, Snowflake};

  const EVENT: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

  mod wire {
    use super::*;

    #[test]
    fn enums_keep_their_names_and_take_unknown_ones() {
      assert_eq!(serde_json::to_string(&CalendarKind::Team).unwrap(), r#""team""#);
      assert_eq!(
        serde_json::to_string(&CalendarKind::Workspace).unwrap(),
        r#""workspace""#
      );
      assert_eq!(
        serde_json::to_string(&CalendarEditRule::CreatorAndAdmins).unwrap(),
        r#""creator_and_admins""#
      );
      assert_eq!(CalendarEditRule::default(), CalendarEditRule::Everyone);
      assert_eq!(
        serde_json::from_str::<CalendarEditRule>(r#""owners""#).unwrap(),
        CalendarEditRule::Unknown("owners".into())
      );
      assert_eq!(
        serde_json::to_string(&CalendarProtection::ServerReadable).unwrap(),
        r#""server_readable""#
      );
      assert_eq!(
        serde_json::to_string(&CalendarEntryKind::Task).unwrap(),
        r#""task""#
      );
      assert_eq!(
        serde_json::from_str::<CalendarKind>(r#""room""#).unwrap(),
        CalendarKind::Unknown("room".into())
      );
      assert_eq!(
        serde_json::from_str::<CalendarProtection>(r#""split""#).unwrap(),
        CalendarProtection::Unknown("split".into())
      );
      assert_eq!(
        serde_json::from_str::<CalendarEntryKind>(r#""journal""#).unwrap(),
        CalendarEntryKind::Unknown("journal".into())
      );
    }

    #[test]
    fn payloads_have_a_stable_form() {
      let sealed = CalendarPayload::Sealed(SealedCalendarPayload {
        content_key_id: Base64Bytes::new(vec![1, 2]),
        maybe_mls_epoch: Some(4),
        ciphertext: Base64Bytes::new(vec![9]),
      });
      let json = r#"{"form":"sealed","content_key_id":"AQI=","mls_epoch":4,"ciphertext":"CQ=="}"#;
      assert_eq!(serde_json::to_string(&sealed).unwrap(), json);
      assert_eq!(serde_json::from_str::<CalendarPayload>(json).unwrap(), sealed);

      let plain = CalendarPayload::Plain {
        ical: ICalendarText::new("BEGIN:VEVENT\r\nEND:VEVENT\r\n".into()),
      };
      let json = r#"{"form":"plain","ical":"BEGIN:VEVENT\r\nEND:VEVENT\r\n"}"#;
      assert_eq!(serde_json::to_string(&plain).unwrap(), json);
      assert_eq!(serde_json::from_str::<CalendarPayload>(json).unwrap(), plain);

      let future: CalendarPayload = serde_json::from_str(r#"{"form":"split","parts":[]}"#).unwrap();
      assert_eq!(future, CalendarPayload::Unknown);
    }

    #[test]
    fn details_have_a_stable_form() {
      let plain = CalendarDetails::Plain {
        name: "Team A".into(),
        maybe_color: Some("#336699".into()),
      };
      let json = r##"{"form":"plain","name":"Team A","color":"#336699"}"##;
      assert_eq!(serde_json::to_string(&plain).unwrap(), json);
      assert_eq!(serde_json::from_str::<CalendarDetails>(json).unwrap(), plain);
      assert_eq!(
        serde_json::from_str::<CalendarDetails>(r#"{"form":"later"}"#).unwrap(),
        CalendarDetails::Unknown
      );
    }

    #[test]
    fn an_object_has_a_stable_form() {
      let object = CalendarObjectResponse {
        calendar_id: CalendarId::from_snowflake(Snowflake::new(5).unwrap()),
        event_id: CalendarEventId::parse(EVENT).unwrap(),
        maybe_occurrence: Some(CalendarOccurrenceKey::parse("20261203T090000Z").unwrap()),
        entry_kind: CalendarEntryKind::Event,
        revision: 3,
        is_deleted: true,
        maybe_payload: None,
        writer_device_id: DeviceId::from_snowflake(Snowflake::new(6).unwrap()),
        writer_user_id: UserId::from_snowflake(Snowflake::new(7).unwrap()),
        updated_at: UnixMillis(1000),
      };
      let json = format!(
        r#"{{"calendar_id":"5","event_id":"{EVENT}","occurrence":"20261203T090000Z","entry_kind":"event","revision":3,"is_deleted":true,"writer_device_id":"6","writer_user_id":"7","updated_at":1000}}"#
      );
      assert_eq!(serde_json::to_string(&object).unwrap(), json);
      assert_eq!(
        serde_json::from_str::<CalendarObjectResponse>(&json).unwrap(),
        object
      );
    }

    #[test]
    fn a_put_request_has_a_stable_form() {
      let request: PutCalendarObjectRequest = serde_json::from_str(
        r#"{"device_id":"6","entry_kind":"task","base_revision":0,"payload":{"form":"plain","ical":"x"}}"#,
      )
      .unwrap();
      assert_eq!(request.maybe_occurrence, None);
      assert_eq!(request.entry_kind, CalendarEntryKind::Task);
      assert_eq!(request.base_revision, 0);
    }
  }

  mod ids {
    use super::*;

    #[test]
    fn an_event_id_is_a_lowercase_uuid_on_the_wire() {
      let id = CalendarEventId::parse(&EVENT.to_uppercase()).unwrap();
      assert_eq!(serde_json::to_string(&id).unwrap(), format!(r#""{EVENT}""#));
      assert_eq!(
        serde_json::from_str::<CalendarEventId>(&format!(r#""{EVENT}""#)).unwrap(),
        id
      );
    }

    #[test]
    fn malformed_event_ids_are_refused() {
      for refused in [
        "",
        "0f8fad5bd9cb469fa16570867728950e",
        "0f8fad5b-d9cb-469f-a165-70867728950",
        "0f8fad5b-d9cb-469f-a165-70867728950e-",
        "0f8fad5b-d9cb-469f-a165-70867728950g",
        "+f8fad5b-d9cb-469f-a165-70867728950e",
        "0f8fad5b-d9cb-469f-a165-7086772895ü",
      ] {
        assert!(CalendarEventId::parse(refused).is_err(), "{refused:?}");
      }
    }

    #[test]
    fn a_random_event_id_is_a_version_4_uuid() {
      let id = CalendarEventId::random();
      assert_eq!(id.as_bytes()[6] >> 4, 4);
      assert_eq!(id.as_bytes()[8] >> 6, 2);
      assert_eq!(CalendarEventId::parse(&id.to_string()).unwrap(), id);
    }

    #[test]
    fn occurrence_keys_keep_to_a_safe_alphabet() {
      for kept in ["20261203T090000Z", "Europe/Berlin:20261203T090000", "a-b_c.d+e="] {
        assert!(CalendarOccurrenceKey::parse(kept).is_ok(), "{kept:?}");
      }
      for refused in [
        "",
        "a b",
        "a?b",
        "ä",
        &"a".repeat(CalendarOccurrenceKey::MAX_LEN + 1),
      ] {
        assert!(CalendarOccurrenceKey::parse(refused).is_err(), "{refused:?}");
      }
      assert!(serde_json::from_str::<CalendarOccurrenceKey>(r#""a b""#).is_err());
    }

    #[test]
    fn offers_to_the_team_keep_their_shape() {
      let id = |raw| Snowflake::new(raw).unwrap();
      let offer = CalendarTeamShare {
        level: CalendarShareLevel::Read,
        requests: vec![Id::from_snowflake(id(9))],
      };
      assert_eq!(
        serde_json::to_string(&offer).unwrap(),
        r#"{"level":"read","requests":["9"]}"#
      );
      let quiet: CalendarTeamShare = serde_json::from_str(r#"{"level":"all"}"#).unwrap();
      assert_eq!(quiet.level, CalendarShareLevel::Unknown("all".into()));
      assert!(quiet.requests.is_empty());

      let named: SetCalendarShareRequest = serde_json::from_str(r#"{"level":"edit"}"#).unwrap();
      assert!(!named.is_through_team);
      assert_eq!(serde_json::to_string(&named).unwrap(), r#"{"level":"edit"}"#);
      let query = ListCalendarOffersQuery {
        maybe_after: Some(Id::from_snowflake(id(7))),
        maybe_limit: None,
      };
      assert_eq!(serde_json::to_string(&query).unwrap(), r#"{"after":"7"}"#);
    }

    #[test]
    fn plain_text_stays_out_of_debug_output() {
      let text = ICalendarText::new("SUMMARY:Doctor".into());
      assert_eq!(format!("{text:?}"), "ICalendarText(14 bytes)");
    }
  }
}
