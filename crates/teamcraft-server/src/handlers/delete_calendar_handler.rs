use axum::extract::{Path, State};
use axum::http::StatusCode;
use teamcraft_proto::{CalendarId, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// Deletes a calendar with all its events and tasks.
#[utoipa::path(delete, path = "/api/v1/calendars/{calendar_id}", tag = "calendars", summary = "Deletes a calendar with all its events and tasks.", params(("calendar_id" = CalendarId, Path)), responses((status = 204), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn delete_calendar_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
) -> Result<StatusCode, ApiError> {
  calendars::delete_calendar(&state, &caller, id).await?;
  Ok(StatusCode::NO_CONTENT)
}
