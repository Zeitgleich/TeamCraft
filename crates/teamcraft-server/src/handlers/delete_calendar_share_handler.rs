use axum::extract::{Path, State};
use axum::http::StatusCode;
use teamcraft_proto::{CalendarId, ErrorBody, UserId};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_shares;
use crate::state::AppState;

/// Stops sharing a personal calendar with somebody (the owner), or leaves it (the person themself).
#[utoipa::path(delete, path = "/api/v1/calendars/{calendar_id}/shares/{user_id}", tag = "calendars", summary = "Stops sharing a personal calendar with somebody, or leaves it.", params(("calendar_id" = CalendarId, Path), ("user_id" = UserId, Path)), responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn delete_calendar_share_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path((id, user_id)): Path<(CalendarId, UserId)>,
) -> Result<StatusCode, ApiError> {
  calendar_shares::remove_share(&state, &caller, id, user_id).await?;
  Ok(StatusCode::NO_CONTENT)
}
