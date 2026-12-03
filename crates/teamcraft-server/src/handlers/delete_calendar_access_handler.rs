use axum::extract::{Path, State};
use axum::http::StatusCode;
use teamcraft_proto::{CalendarAccessId, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_access;
use crate::state::AppState;

/// Revokes one of the caller's app passwords or subscribe links at once.
#[utoipa::path(delete, path = "/api/v1/me/calendar-access/{access_id}", tag = "calendars", summary = "Revokes one of the caller's app passwords or subscribe links.", params(("access_id" = CalendarAccessId, Path)), responses((status = 204), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn delete_calendar_access_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarAccessId>,
) -> Result<StatusCode, ApiError> {
  calendar_access::delete(&state, &caller, id).await?;
  Ok(StatusCode::NO_CONTENT)
}
