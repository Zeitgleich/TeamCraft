//! A user's app passwords and subscribe links for CalDAV access (docs/calendar.md §7.2): an app
//! password reaches every calendar the user shares with other apps (also ones shared later) or
//! chosen ones, a subscribe link one calendar; shown once, kept as a hash, revoked one by one. They
//! carry no other right (no chat API). They die with the account's deactivation; one for chosen
//! calendars also with the last of them switched back to `Encrypted` or lost (migration 0119's
//! triggers). The DAV side checks every calendar again on every request.

use serde_json::json;
use teamcraft_db::{CalendarScope, CreateCalendarAccessOutcome, NewCalendarAccess, StoredCalendarAccess};
use teamcraft_proto::{
  CALDAV_PATH, CALENDAR_SUBSCRIBE_PATH, CalendarAccessId, CalendarAccessKind, CalendarAccessMode,
  CalendarAccessReach, CalendarAccessResponse, CalendarCaldavPolicy, CalendarId, CalendarProtection,
  CalendarSubscribeLinkPolicy, CreateCalendarAppPasswordRequest, CreateCalendarSubscribeLinkRequest,
  CreatedCalendarAccessResponse, ListCalendarAccessResponse, MAX_CALENDAR_ACCESS_NAME_CHARS,
  WebhookSecretText,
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

/// An app password for every calendar the caller shares with other apps, or for chosen ones.
pub async fn create_app_password(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: CreateCalendarAppPasswordRequest,
) -> Result<CreatedCalendarAccessResponse, ApiError> {
  if matches!(request.mode, CalendarAccessMode::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown access mode".into()));
  }
  match &request.reach {
    CalendarAccessReach::AllShared => {
      // Nothing to check per calendar: the DAV side serves what is shared at each request.
      let caldav = state.policy.get().calendar_caldav.clone();
      if !matches!(
        caldav,
        CalendarCaldavPolicy::Allowed | CalendarCaldavPolicy::TeamCalendarsOnly
      ) {
        return Err(ApiError::CaldavNotAllowed(
          "the workspace policy doesn't allow calendar apps".into(),
        ));
      }
    },
    CalendarAccessReach::Selected { calendars } => {
      let max_calendars = state.settings.get().limits.max_calendars_per_access;
      if calendars.is_empty() || calendars.len() > usize::try_from(max_calendars).unwrap_or(usize::MAX) {
        return Err(ApiError::InvalidRequest(format!(
          "an app password reaches 1 to {max_calendars} calendars"
        )));
      }
    },
    CalendarAccessReach::Unknown => {
      return Err(ApiError::InvalidRequest("unknown calendar reach".into()));
    },
  }
  create(
    state,
    caller,
    &CalendarAccessKind::AppPassword,
    &request.name,
    &request.mode,
    &request.reach,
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
    &CalendarAccessReach::Selected {
      calendars: vec![request.calendar_id],
    },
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
  reach: &CalendarAccessReach,
) -> Result<CreatedCalendarAccessResponse, ApiError> {
  let name = validate_name(name, "name", MAX_CALENDAR_ACCESS_NAME_CHARS)?;
  check_calendars(state, caller, reach.selected()).await?;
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
      reach,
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
      "reach": match reach {
        CalendarAccessReach::AllShared => json!("all_shared"),
        _ => json!(reach.selected().iter().map(ToString::to_string).collect::<Vec<_>>()),
      },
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

/// Checks the chosen calendars: each a calendar the caller uses that is readable by the server and
/// allowed by the instance's `calendar_caldav` rule. One the caller doesn't know of is not found;
/// one that isn't readable is refused.
async fn check_calendars(
  state: &AppState,
  caller: &AuthenticatedUser,
  calendars: &[CalendarId],
) -> Result<(), ApiError> {
  for (index, id) in calendars.iter().enumerate() {
    if calendars[..index].contains(id) {
      return Err(ApiError::InvalidRequest("a calendar is named twice".into()));
    }
    let calendar = state
      .database
      .get_calendar(*id)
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
  }
  Ok(())
}

pub(crate) fn response(stored: &StoredCalendarAccess) -> CalendarAccessResponse {
  CalendarAccessResponse {
    id: stored.id,
    kind: stored.kind.clone(),
    name: stored.name.clone(),
    mode: stored.mode.clone(),
    reach: stored.reach.clone(),
    created_at: unix_millis(stored.created_at),
    maybe_last_used_at: stored.maybe_last_used_at.map(unix_millis),
  }
}
