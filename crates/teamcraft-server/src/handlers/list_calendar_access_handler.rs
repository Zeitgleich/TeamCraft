use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListCalendarAccessResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_access;
use crate::state::AppState;

/// Lists the caller's CalDAV app passwords and subscribe links, without their secrets.
#[utoipa::path(get, path = "/api/v1/me/calendar-access", tag = "calendars", summary = "Lists the caller's CalDAV app passwords and subscribe links.", responses((status = 200, body = ListCalendarAccessResponse), (status = 401, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_calendar_access_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
) -> Result<Json<ListCalendarAccessResponse>, ApiError> {
  Ok(Json(calendar_access::list(&state, &caller).await?))
}
