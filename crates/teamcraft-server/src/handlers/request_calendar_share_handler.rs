use axum::extract::{Path, State};
use axum::http::StatusCode;
use teamcraft_proto::{CalendarId, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_shares;
use crate::state::AppState;

/// Asks for a calendar offered to everyone in the team; one of its owner's devices lets the caller in.
#[utoipa::path(put, path = "/api/v1/calendars/{calendar_id}/share-request", tag = "calendars", summary = "Asks for a calendar offered to everyone in the team; one of its owner's devices lets the caller in.", params(("calendar_id" = CalendarId, Path)), responses((status = 204), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn request_calendar_share_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
) -> Result<StatusCode, ApiError> {
  calendar_shares::request_share(&state, &caller, id).await?;
  Ok(StatusCode::NO_CONTENT)
}
