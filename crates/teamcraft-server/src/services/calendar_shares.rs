//! Sharing a personal calendar with single people (docs/calendar.md §5.4). The owner's app signs who
//! has access in the calendar's group; this keeps the server's copy, which decides what the server
//! hands out and takes: a withdrawal counts here at once, before the group follows.

use teamcraft_db::{CalendarScope, SetShareOutcome, ShareGroupOutcome, StoredCalendar};
use teamcraft_proto::{
  CalendarId, CalendarResponse, CalendarShareGroupResponse, CalendarShareLevel, GatewayEvent,
  SetCalendarShareRequest, UserId, UserKind,
};

use super::access::is_guest;
use super::calendars::{announce, managed_calendar, response_for, rights, sync_token, usable_calendar};
use super::members::announce_added_user;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

/// The share group of the caller's personal calendar, made now if missing with the owner as its only
/// member. From then on the server takes nothing sealed with the personal key.
pub async fn ensure_group(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<CalendarShareGroupResponse, ApiError> {
  own_calendar(state, caller, id).await?;
  let outcome = state
    .database
    .ensure_calendar_share_group(id, caller.user.id, state.next_id()?)
    .await?;
  let created = match outcome {
    ShareGroupOutcome::Ready(created) => created,
    ShareGroupOutcome::ServerReadable => return Err(ApiError::CalendarServerReadable),
    ShareGroupOutcome::NotFound => return Err(ApiError::calendar_not_found()),
  };
  if created.is_new {
    state.hub.publish(
      [caller.user.id],
      &GatewayEvent::ConversationUpdate {
        conversation_id: created.id,
      },
    );
    announce_change(state, id).await?;
  }
  Ok(CalendarShareGroupResponse {
    conversation_id: created.id,
    is_new: created.is_new,
  })
}

/// Shares the caller's personal calendar with an active member account, or changes their level.
pub async fn set_share(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  user_id: UserId,
  request: &SetCalendarShareRequest,
) -> Result<CalendarResponse, ApiError> {
  let calendar = own_calendar(state, caller, id).await?;
  if let CalendarShareLevel::Unknown(other) = &request.level {
    return Err(ApiError::InvalidRequest(format!("unknown share level {other}")));
  }
  if user_id == caller.user.id {
    return Err(ApiError::InvalidRequest("the calendar is yours".into()));
  }
  let user = state
    .database
    .get_user(user_id)
    .await?
    .filter(|user| !user.is_deactivated && !user.is_deleted)
    .ok_or_else(ApiError::user_not_found)?;
  if user.kind != UserKind::Member {
    return Err(ApiError::InvalidRequest(
      "calendars are shared with member accounts only".into(),
    ));
  }
  let max = state.settings.get().limits.max_calendar_shares;
  match state
    .database
    .set_calendar_share(id, user_id, &request.level, max)
    .await?
  {
    SetShareOutcome::Stored { is_new } => {
      if is_new && let Some(group) = calendar.maybe_conversation_id {
        announce_added_user(state, group, &user).await?;
      }
      announce_change(state, id).await?;
    },
    SetShareOutcome::Unchanged => {},
    SetShareOutcome::LimitReached => {
      return Err(ApiError::CalendarLimit {
        what: "people a calendar is shared with",
        max,
      });
    },
    SetShareOutcome::NotShared => {
      return Err(ApiError::Conflict("the calendar has no share group yet".into()));
    },
  }
  let updated = own_calendar(state, caller, id).await?;
  let rights = rights(state, caller, &updated).await?;
  response_for(state, caller, &updated, rights).await
}

/// Takes somebody's access away: the owner anybody's, everybody their own. Somebody without access is
/// no error, so a retry after a lost answer succeeds.
pub async fn remove_share(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  user_id: UserId,
) -> Result<(), ApiError> {
  let is_self = user_id == caller.user.id;
  let calendar = if is_self {
    match usable_calendar(state, caller, id).await {
      Err(ApiError::NotFound { .. }) => return Ok(()),
      other => other?,
    }
  } else {
    own_calendar(state, caller, id).await?
  };
  let CalendarScope::Personal(owner) = calendar.scope else {
    return Err(not_personal());
  };
  if user_id == owner {
    return Err(ApiError::InvalidRequest("the calendar is yours".into()));
  }
  if !state.database.remove_calendar_share(id, user_id).await? {
    return Ok(());
  }
  if let Some(group) = calendar.maybe_conversation_id {
    let mut audience = state.database.conversation_member_ids(group).await?;
    audience.push(user_id);
    state.hub.publish(
      audience,
      &GatewayEvent::MembershipRemove {
        conversation_id: group,
        user_id,
      },
    );
  }
  // The person's devices read their list again and find the calendar gone.
  state.hub.publish(
    [user_id],
    &GatewayEvent::CalendarUpdate {
      calendar_id: id,
      sync_token: sync_token(calendar.change_seq),
      version: calendar.version + 1,
    },
  );
  announce_change(state, id).await
}

/// A personal calendar of the caller's; a guest shares nothing.
async fn own_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<StoredCalendar, ApiError> {
  let calendar = managed_calendar(state, caller, id).await?;
  if !matches!(calendar.scope, CalendarScope::Personal(_)) {
    return Err(not_personal());
  }
  if is_guest(caller) {
    return Err(ApiError::Forbidden("guests share no calendars".into()));
  }
  Ok(calendar)
}

/// Tells everybody the calendar is shared with, and the owner, that it changed.
async fn announce_change(state: &AppState, id: CalendarId) -> Result<(), ApiError> {
  match state.database.get_calendar(id).await? {
    Some(calendar) => announce(state, &calendar).await,
    None => Ok(()),
  }
}

fn not_personal() -> ApiError {
  ApiError::InvalidRequest("only a personal calendar is shared with single people".into())
}
