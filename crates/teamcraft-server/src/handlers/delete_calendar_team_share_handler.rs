use axum::extract::{Path, State};
use axum::http::StatusCode;
use teamcraft_proto::{CalendarId, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_shares;
use crate::state::AppState;

/// Ends the offer to everyone in the team, with the access of everybody who added the calendar.
#[utoipa::path(delete, path = "/api/v1/calendars/{calendar_id}/team-share", tag = "calendars", summary = "Ends the offer to everyone in the team, with the access of everybody who added the calendar.", params(("calendar_id" = CalendarId, Path)), responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn delete_calendar_team_share_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
) -> Result<StatusCode, ApiError> {
  calendar_shares::end_team_share(&state, &caller, id).await?;
  Ok(StatusCode::NO_CONTENT)
}
