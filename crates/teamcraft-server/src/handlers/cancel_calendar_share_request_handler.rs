use axum::extract::{Path, State};
use axum::http::StatusCode;
use teamcraft_proto::{CalendarId, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_shares;
use crate::state::AppState;

/// Takes the caller's request for an offered calendar back.
#[utoipa::path(delete, path = "/api/v1/calendars/{calendar_id}/share-request", tag = "calendars", summary = "Takes the caller's request for an offered calendar back.", params(("calendar_id" = CalendarId, Path)), responses((status = 204), (status = 401, body = ErrorBody)), security(("bearer" = [])))]
pub async fn cancel_calendar_share_request_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
) -> Result<StatusCode, ApiError> {
  calendar_shares::cancel_request(&state, &caller, id).await?;
  Ok(StatusCode::NO_CONTENT)
}
