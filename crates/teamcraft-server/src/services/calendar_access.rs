//! A user's app passwords and subscribe links for CalDAV access (docs/calendar.md §7.2): made for
//! the user's own readable calendars, shown once, kept as a hash, revoked one by one. They carry no
//! other right (no chat API). They die with the account's deactivation, and with a calendar
//! switched back to `Encrypted` or one the user can no longer use (migration 0119's triggers; the
//! DAV side checks again on every request).

use serde_json::json;
use teamcraft_db::{CalendarScope, CreateCalendarAccessOutcome, NewCalendarAccess, StoredCalendarAccess};
use teamcraft_proto::{
  CALDAV_PATH, CALENDAR_SUBSCRIBE_PATH, CalendarAccessId, CalendarAccessKind, CalendarAccessMode,
  CalendarAccessResponse, CalendarAccessScope, CalendarProtection, CalendarSubscribeLinkPolicy,
  CreateCalendarAppPasswordRequest, CreateCalendarSubscribeLinkRequest, CreatedCalendarAccessResponse,
  ListCalendarAccessResponse, MAX_CALENDAR_ACCESS_NAME_CHARS, WebhookSecretText,
};

use super::access::is_guest;
use super::audit::{self, Target as AuditTarget};
use super::caldav::policy_allows;
use super::calendars::user_may_use;
use super::convert::unix_millis;
use super::secret_tokens::new_secret_token;
use super::validate_name;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

/// Prefix of app passwords.
pub const APP_PASSWORD_PREFIX: &str = "tcd_";
/// Prefix of subscribe link secrets.
pub const SUBSCRIBE_LINK_PREFIX: &str = "tcs_";

/// The caller's app passwords and subscribe links.
pub async fn list(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<ListCalendarAccessResponse, ApiError> {
  let tokens = state.database.list_calendar_access(caller.user.id).await?;
  Ok(ListCalendarAccessResponse {
    tokens: tokens.iter().map(response).collect(),
  })
}

/// An app password for some of the caller's readable calendars.
pub async fn create_app_password(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: CreateCalendarAppPasswordRequest,
) -> Result<CreatedCalendarAccessResponse, ApiError> {
  if matches!(request.mode, CalendarAccessMode::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown access mode".into()));
  }
  let max_calendars = state.settings.get().limits.max_calendars_per_access;
  if request.calendars.is_empty()
    || request.calendars.len() > usize::try_from(max_calendars).unwrap_or(usize::MAX)
  {
    return Err(ApiError::InvalidRequest(format!(
      "an app password reaches 1 to {max_calendars} calendars"
    )));
  }
  create(
    state,
    caller,
    &CalendarAccessKind::AppPassword,
    &request.name,
    &request.mode,
    &request.calendars,
  )
  .await
}

/// A read-only subscribe link to one of the caller's readable calendars, if the instance allows them.
pub async fn create_subscribe_link(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: CreateCalendarSubscribeLinkRequest,
) -> Result<CreatedCalendarAccessResponse, ApiError> {
  if state.policy.get().calendar_subscribe_links != CalendarSubscribeLinkPolicy::Allowed {
    return Err(ApiError::CaldavNotAllowed(
      "the workspace policy doesn't allow subscribe links".into(),
    ));
  }
  create(
    state,
    caller,
    &CalendarAccessKind::SubscribeLink,
    &request.name,
    &CalendarAccessMode::Read,
    std::slice::from_ref(&request.calendar),
  )
  .await
}

/// Revokes one of the caller's tokens at once.
pub async fn delete(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarAccessId,
) -> Result<(), ApiError> {
  let deleted = state
    .database
    .delete_calendar_access(caller.user.id, id)
    .await?
    .ok_or_else(ApiError::calendar_access_not_found)?;
  audit::record(
    state,
    Some(caller.user.id),
    "calendar_access_revoked",
    Some(AuditTarget::new("calendar_access", id)),
    &json!({ "kind": deleted.kind.as_str() }),
  )
  .await
}

async fn create(
  state: &AppState,
  caller: &AuthenticatedUser,
  kind: &CalendarAccessKind,
  name: &str,
  mode: &CalendarAccessMode,
  scopes: &[CalendarAccessScope],
) -> Result<CreatedCalendarAccessResponse, ApiError> {
  let name = validate_name(name, "name", MAX_CALENDAR_ACCESS_NAME_CHARS)?;
  let scopes = checked_scopes(state, caller, scopes).await?;
  let prefix = match kind {
    CalendarAccessKind::SubscribeLink => SUBSCRIBE_LINK_PREFIX,
    _ => APP_PASSWORD_PREFIX,
  };
  let (secret, hash) = new_secret_token(prefix)?;
  let id: CalendarAccessId = state.next_id()?;
  let max_per_user = state.settings.get().limits.max_calendar_access_per_user;
  let stored = match state
    .database
    .create_calendar_access(&NewCalendarAccess {
      id,
      user_id: caller.user.id,
      kind,
      name: &name,
      mode,
      token_hash: &hash,
      scopes: &scopes,
      max_per_user: usize::try_from(max_per_user).unwrap_or(usize::MAX),
    })
    .await?
  {
    CreateCalendarAccessOutcome::Created(stored) => stored,
    CreateCalendarAccessOutcome::LimitReached => {
      return Err(ApiError::Conflict(format!(
        "at most {max_per_user} app passwords and subscribe links"
      )));
    },
  };
  audit::record(
    state,
    Some(caller.user.id),
    "calendar_access_created",
    Some(AuditTarget::new("calendar_access", id)),
    &json!({
      "kind": kind.as_str(),
      "mode": mode.as_str(),
      "calendars": scopes.iter().map(|scope| scope.calendar_id.to_string()).collect::<Vec<_>>(),
    }),
  )
  .await?;
  let path = match kind {
    CalendarAccessKind::SubscribeLink => format!("{CALENDAR_SUBSCRIBE_PATH}{secret}"),
    _ => CALDAV_PATH.to_owned(),
  };
  Ok(CreatedCalendarAccessResponse {
    access: response(&stored),
    secret: WebhookSecretText::new(secret),
    username: caller
      .user
      .maybe_username
      .clone()
      .unwrap_or_else(|| caller.user.id.to_string()),
    path,
  })
}

/// The scopes with their names checked, each a calendar the caller uses that is readable by the
/// server and allowed by the instance's `calendar_caldav` rule. One the caller doesn't know of is
/// not found; one that isn't readable is refused.
async fn checked_scopes(
  state: &AppState,
  caller: &AuthenticatedUser,
  scopes: &[CalendarAccessScope],
) -> Result<Vec<CalendarAccessScope>, ApiError> {
  let mut checked: Vec<CalendarAccessScope> = Vec::with_capacity(scopes.len());
  for scope in scopes {
    if checked.iter().any(|known| known.calendar_id == scope.calendar_id) {
      return Err(ApiError::InvalidRequest("a calendar is named twice".into()));
    }
    let calendar = state
      .database
      .get_calendar(scope.calendar_id)
      .await?
      .ok_or_else(ApiError::calendar_not_found)?;
    let is_team = matches!(calendar.scope, CalendarScope::Team(_));
    if !user_may_use(state, &caller.user, &calendar).await? || (is_guest(caller) && is_team) {
      return Err(ApiError::calendar_not_found());
    }
    if calendar.protection != CalendarProtection::ServerReadable {
      return Err(ApiError::Conflict(
        "only calendars readable by the server can be reached over CalDAV".into(),
      ));
    }
    if !policy_allows(&state.policy.get().calendar_caldav, &calendar.scope) {
      return Err(ApiError::CaldavNotAllowed(
        "the workspace policy doesn't allow CalDAV for this calendar".into(),
      ));
    }
    let maybe_display_name = scope
      .maybe_display_name
      .as_deref()
      .map(|name| validate_name(name, "display_name", MAX_CALENDAR_ACCESS_NAME_CHARS))
      .transpose()?;
    checked.push(CalendarAccessScope {
      calendar_id: scope.calendar_id,
      maybe_display_name,
    });
  }
  Ok(checked)
}

pub(crate) fn response(stored: &StoredCalendarAccess) -> CalendarAccessResponse {
  CalendarAccessResponse {
    id: stored.id,
    kind: stored.kind.clone(),
    name: stored.name.clone(),
    mode: stored.mode.clone(),
    calendars: stored.scopes.clone(),
    created_at: unix_millis(stored.created_at),
    maybe_last_used_at: stored.maybe_last_used_at.map(unix_millis),
  }
}
