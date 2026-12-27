//! Sharing a personal calendar with people (docs/calendar.md §5.4). The owner's app signs who has
//! access in the calendar's group; this keeps the server's copy, which decides what the server hands
//! out and takes: a withdrawal counts here at once, before the group follows.
//!
//! A calendar offered to everyone in the team gives nobody access by itself: whoever adds it leaves a
//! request here, and one of the owner's devices answers it with a share like any other.

use std::collections::HashMap;

use teamcraft_db::{CalendarScope, RequestShareOutcome, SetShareOutcome, ShareGroupOutcome, StoredCalendar};
use teamcraft_proto::{
  CalendarId, CalendarOffer, CalendarResponse, CalendarShareGroupResponse, CalendarShareLevel, GatewayEvent,
  ListCalendarOffersQuery, ListCalendarOffersResponse, SetCalendarShareRequest, SetCalendarTeamShareRequest,
  UserId, UserKind,
};

use super::access::is_guest;
use super::calendars::{
  announce, is_workspace_member, managed_calendar, response_for, rights, sync_token, usable_calendar,
};
use super::convert::{unix_millis, user_summary};
use super::members::announce_added_user;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

const DEFAULT_OFFERS_PAGE: u32 = 100;
const MAX_OFFERS_PAGE: u32 = 200;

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
  check_level(&request.level)?;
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
    .set_calendar_share(id, user_id, &request.level, request.is_through_team, max)
    .await?
  {
    SetShareOutcome::Stored { is_new } => {
      if is_new && let Some(group) = calendar.maybe_conversation_id {
        announce_added_user(state, group, &user).await?;
      }
      announce_change_to(state, id, &[caller.user.id, user_id]).await?;
    },
    SetShareOutcome::Unchanged => {},
    SetShareOutcome::LimitReached => return Err(too_many_people(max)),
    SetShareOutcome::NotShared => return Err(no_group()),
    SetShareOutcome::NotOffered => {
      return Err(ApiError::Conflict(
        "the calendar isn't offered to the team any more".into(),
      ));
    },
  }
  own_response(state, caller, id).await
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
  announce_ended(state, &calendar, &[user_id]).await?;
  announce_change_to(state, id, &[owner]).await
}

/// Offers the caller's personal calendar to everyone in the team, or changes the level of the offer
/// and of everybody who added the calendar.
pub async fn set_team_share(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  request: &SetCalendarTeamShareRequest,
) -> Result<CalendarResponse, ApiError> {
  own_calendar(state, caller, id).await?;
  check_level(&request.level)?;
  match state.database.set_calendar_team_share(id, &request.level).await? {
    SetShareOutcome::Stored { .. } => announce_change(state, id).await?,
    SetShareOutcome::Unchanged => {},
    SetShareOutcome::NotShared | SetShareOutcome::NotOffered | SetShareOutcome::LimitReached => {
      return Err(no_group());
    },
  }
  own_response(state, caller, id).await
}

/// Ends the offer, and with it the access of everybody who added the calendar. One that isn't offered
/// is no error, so a retry after a lost answer succeeds.
pub async fn end_team_share(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<(), ApiError> {
  let calendar = own_calendar(state, caller, id).await?;
  let Some(ended) = state.database.end_calendar_team_share(id).await? else {
    return Ok(());
  };
  announce_ended(state, &calendar, &ended).await?;
  announce_change_to(state, id, &[caller.user.id]).await
}

/// The calendars colleagues offer to everyone in the team and the caller hasn't added.
pub async fn list_offers(
  state: &AppState,
  caller: &AuthenticatedUser,
  query: &ListCalendarOffersQuery,
) -> Result<ListCalendarOffersResponse, ApiError> {
  check_may_add(caller)?;
  let limit = query
    .maybe_limit
    .unwrap_or(DEFAULT_OFFERS_PAGE)
    .clamp(1, MAX_OFFERS_PAGE);
  let stored = state
    .database
    .list_calendar_offers(caller.user.id, query.maybe_after, limit)
    .await?;
  let is_full = u32::try_from(stored.len()).is_ok_and(|count| count == limit);
  let maybe_next_after = stored.last().filter(|_| is_full).map(|offer| offer.calendar_id);
  let owner_ids: Vec<UserId> = stored.iter().map(|offer| offer.owner).collect();
  let owners: HashMap<UserId, _> = state
    .database
    .get_users(&owner_ids)
    .await?
    .into_iter()
    .map(|user| (user.id, user_summary(state, &user)))
    .collect();
  let offers = stored
    .into_iter()
    .filter_map(|offer| {
      Some(CalendarOffer {
        calendar_id: offer.calendar_id,
        owner: owners.get(&offer.owner)?.clone(),
        level: offer.level,
        offered_at: unix_millis(offer.offered_at),
        is_requested: offer.is_requested,
      })
    })
    .collect();
  Ok(ListCalendarOffersResponse {
    offers,
    maybe_next_after,
  })
}

/// Asks for an offered calendar: the owner's devices are told and one of them lets the caller in.
pub async fn request_share(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<(), ApiError> {
  check_may_add(caller)?;
  let max = state.settings.get().limits.max_calendar_shares;
  match state
    .database
    .request_calendar_share(id, caller.user.id, max)
    .await?
  {
    RequestShareOutcome::Requested => announce_to_owner(state, id).await,
    RequestShareOutcome::Unchanged => Ok(()),
    RequestShareOutcome::LimitReached => Err(too_many_people(max)),
    RequestShareOutcome::NotOffered => Err(ApiError::calendar_not_found()),
  }
}

/// Takes the caller's request back; without one it is no error.
pub async fn cancel_request(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<(), ApiError> {
  if state
    .database
    .cancel_calendar_share_request(id, caller.user.id)
    .await?
  {
    announce_to_owner(state, id).await?;
  }
  Ok(())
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

/// The caller's own calendar as it is after a change.
async fn own_response(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<CalendarResponse, ApiError> {
  let updated = own_calendar(state, caller, id).await?;
  let rights = rights(state, caller, &updated).await?;
  response_for(state, caller, &updated, rights).await
}

/// Tells the group's members and the `ended` themselves that these lost their access to `calendar`,
/// as it was before.
async fn announce_ended(
  state: &AppState,
  calendar: &StoredCalendar,
  ended: &[UserId],
) -> Result<(), ApiError> {
  if let Some(group) = calendar.maybe_conversation_id {
    let left = state.database.conversation_member_ids(group).await?;
    for user_id in ended.iter().copied() {
      state.hub.publish(
        left.iter().copied().chain([user_id]),
        &GatewayEvent::MembershipRemove {
          conversation_id: group,
          user_id,
        },
      );
    }
  }
  // Their devices read their list again and find the calendar gone.
  state.hub.publish(
    ended.iter().copied(),
    &GatewayEvent::CalendarUpdate {
      calendar_id: calendar.id,
      sync_token: sync_token(calendar.change_seq),
      version: calendar.version + 1,
    },
  );
  Ok(())
}

/// Tells the owner who asked for the calendar, or doesn't any more: nothing changes for the people who
/// have it, and when a whole team adds a calendar, telling them would make everybody's devices read
/// their list again for everybody else.
async fn announce_to_owner(state: &AppState, id: CalendarId) -> Result<(), ApiError> {
  match state
    .database
    .get_calendar(id)
    .await?
    .map(|calendar| calendar.scope)
  {
    Some(CalendarScope::Personal(owner)) => announce_change_to(state, id, &[owner]).await,
    _ => Ok(()),
  }
}

/// Tells `users` that the calendar changed for them.
async fn announce_change_to(state: &AppState, id: CalendarId, users: &[UserId]) -> Result<(), ApiError> {
  if let Some(calendar) = state.database.get_calendar(id).await? {
    state.hub.publish(
      users.iter().copied(),
      &GatewayEvent::CalendarUpdate {
        calendar_id: id,
        sync_token: sync_token(calendar.change_seq),
        version: calendar.version,
      },
    );
  }
  Ok(())
}

/// Tells everybody the calendar is shared with, and the owner, that it changed.
async fn announce_change(state: &AppState, id: CalendarId) -> Result<(), ApiError> {
  match state.database.get_calendar(id).await? {
    Some(calendar) => announce(state, &calendar).await,
    None => Ok(()),
  }
}

fn check_level(level: &CalendarShareLevel) -> Result<(), ApiError> {
  match level {
    CalendarShareLevel::Unknown(other) => {
      Err(ApiError::InvalidRequest(format!("unknown share level {other}")))
    },
    CalendarShareLevel::Read | CalendarShareLevel::Edit => Ok(()),
  }
}

/// What is offered to everyone in the team is for its member accounts, never for guests.
fn check_may_add(caller: &AuthenticatedUser) -> Result<(), ApiError> {
  if is_workspace_member(caller) {
    Ok(())
  } else {
    Err(ApiError::Forbidden(
      "calendars are shared with member accounts only".into(),
    ))
  }
}

fn too_many_people(max: u32) -> ApiError {
  ApiError::CalendarLimit {
    what: "people a calendar is shared with",
    max,
  }
}

fn no_group() -> ApiError {
  ApiError::Conflict("the calendar has no share group yet".into())
}

fn not_personal() -> ApiError {
  ApiError::InvalidRequest("only a personal calendar is shared with people".into())
}
