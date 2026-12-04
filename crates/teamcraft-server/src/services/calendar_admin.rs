//! Calendars in administration (docs/calendar.md §9, admin.md §3.17): the team calendars of a space
//! for its space admins and the server admins, without contents; a user's CalDAV app passwords and
//! subscribe links for the server admins to see and revoke; the meetings of people who left, for
//! somebody to cancel; and whether a legal hold keeps a calendar.

use serde_json::json;
use teamcraft_db::{CalendarScope, LeftBehindScope, StoredCalendar};
use teamcraft_proto::{
  CalendarAccessId, LeaverMeeting, LeaverMeetingsResponse, ListCalendarAccessResponse, MeetingId,
  MeetingResponse, Permission, PersonHoldScope, SpaceId, TeamCalendarSummary, TeamCalendarsResponse, UserId,
};
use time::OffsetDateTime;

use super::access::{allows, is_guest, is_instance_admin, load_space};
use super::audit::{self, Target as AuditTarget};
use super::calendar_access;
use super::convert::unix_millis;
use super::legal_hold::held_conversations;
use super::meetings;
use super::workspace::current_policy;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

/// The team calendars of a space with their counts: for those who manage the space's properties
/// (space admins, server admins), never for guests. Nobody reads contents here (admin.md §2).
pub async fn team_calendars(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
) -> Result<TeamCalendarsResponse, ApiError> {
  let access = load_space(state, caller, space).await?;
  if is_guest(caller)
    || !allows(
      state,
      caller,
      &Permission::ManageSpaceProperties,
      &access.target(),
    )
  {
    return Err(ApiError::Forbidden(
      "only space admins see the team calendars of a space".into(),
    ));
  }
  let rows = state.database.team_calendar_rows(space).await?;
  Ok(TeamCalendarsResponse {
    calendars: rows
      .into_iter()
      .map(|row| TeamCalendarSummary {
        id: row.id,
        space_id: row.space_id,
        name: row.name,
        maybe_color: row.maybe_color,
        protection: row.protection,
        is_archived: row.is_archived,
        member_count: row.member_count,
        object_count: row.object_count,
        version: row.version,
        created_at: unix_millis(row.created_at),
        last_change_at: unix_millis(row.last_change_at),
      })
      .collect(),
  })
}

/// A user's app passwords and subscribe links, without secrets, for a server admin.
pub async fn user_calendar_access(
  state: &AppState,
  user: UserId,
) -> Result<ListCalendarAccessResponse, ApiError> {
  if state.database.get_user(user).await?.is_none() {
    return Err(ApiError::user_not_found());
  }
  let tokens = state.database.list_calendar_access(user).await?;
  Ok(ListCalendarAccessResponse {
    tokens: tokens.iter().map(calendar_access::response).collect(),
  })
}

/// Revokes one of a user's app passwords or subscribe links, by a server admin: it stops working
/// at once (the DAV side looks the token up on every request).
pub async fn revoke_user_calendar_access(
  state: &AppState,
  caller: &AuthenticatedUser,
  user: UserId,
  id: CalendarAccessId,
) -> Result<(), ApiError> {
  let deleted = state
    .database
    .delete_calendar_access(user, id)
    .await?
    .ok_or_else(ApiError::calendar_access_not_found)?;
  audit::record(
    state,
    Some(caller.user.id),
    "calendar_access_revoked",
    Some(AuditTarget::new("calendar_access", id)),
    &json!({ "kind": deleted.kind.as_str(), "user_id": user.to_string(), "by_admin": true }),
  )
  .await
}

/// The meetings whose organizer left and that are still ahead (docs/calendar.md §9.3): every one
/// for a server admin; those of the spaces they are a space admin of, and those they co-host,
/// for everybody else. Guests see none.
pub async fn left_behind_meetings(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<LeaverMeetingsResponse, ApiError> {
  if is_guest(caller) {
    return Ok(LeaverMeetingsResponse { meetings: Vec::new() });
  }
  let scope = if is_instance_admin(caller) {
    LeftBehindScope::All
  } else {
    LeftBehindScope::ManagedBy(caller.user.id)
  };
  let rows = state
    .database
    .left_behind_meetings(scope, OffsetDateTime::now_utc())
    .await?;
  Ok(LeaverMeetingsResponse {
    meetings: rows
      .into_iter()
      .map(|row| LeaverMeeting {
        meeting_id: row.id,
        title: row.title,
        organizer: row.organizer,
        maybe_space_id: row.maybe_space,
        starts_at: unix_millis(row.starts_at),
        is_recurring: row.is_recurring,
      })
      .collect(),
  })
}

/// Cancels a meeting whose organizer left, for somebody [`left_behind_meetings`] lists it to:
/// the invitees are told like at the organizer's own cancellation, and the audit log names who did
/// it. Nothing else is possible without the organizer: a handover needs their key (#1720).
pub async fn cancel_left_behind_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
) -> Result<MeetingResponse, ApiError> {
  let listed = left_behind_meetings(state, caller).await?;
  let Some(meeting) = listed.meetings.iter().find(|meeting| meeting.meeting_id == id) else {
    return Err(ApiError::Forbidden(
      "only meetings of people who left, of a space you manage or that you co-host".into(),
    ));
  };
  let organizer = meeting.organizer;
  let response = meetings::cancel_for_leaver(state, id).await?;
  audit::record(
    state,
    Some(caller.user.id),
    "left_behind_meeting_cancelled",
    Some(AuditTarget::new("meeting", id)),
    &json!({ "organizer": organizer.to_string() }),
  )
  .await?;
  Ok(response)
}

/// Whether a legal hold keeps the calendar (docs/calendar.md §9.2): a team calendar while its space's
/// members group is held (by name, or through a held member), a personal calendar while its owner
/// is held with every conversation (scope `all`). Read before a deletion, without locks: unlike a
/// conversation's deletion this check and a hold placed at the same moment can both pass (a gap
/// recorded in calendar.md §9.2).
pub async fn is_held(state: &AppState, calendar: &StoredCalendar) -> Result<bool, ApiError> {
  match calendar.scope {
    CalendarScope::Team(_) | CalendarScope::Workspace => match calendar.maybe_conversation_id {
      Some(group) => Ok(held_conversations(state).await?.contains(&group)),
      None => Ok(false),
    },
    CalendarScope::Personal(owner) => {
      let (_, policy, _) = current_policy(state).await?;
      Ok(
        policy
          .compliance_archive
          .person_holds
          .iter()
          .any(|hold| hold.user_id == owner && hold.scope != PersonHoldScope::Direct),
      )
    },
  }
}
