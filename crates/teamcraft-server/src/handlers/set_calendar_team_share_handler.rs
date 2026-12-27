use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{CalendarId, CalendarResponse, ErrorBody, SetCalendarTeamShareRequest};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_shares;
use crate::state::AppState;

/// Offers the caller's personal calendar to everyone in the team, or changes the level.
#[utoipa::path(put, path = "/api/v1/calendars/{calendar_id}/team-share", tag = "calendars", summary = "Offers the caller's personal calendar to everyone in the team, or changes the level.", params(("calendar_id" = CalendarId, Path)), request_body = SetCalendarTeamShareRequest, responses((status = 200, body = CalendarResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn set_calendar_team_share_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
  Json(request): Json<SetCalendarTeamShareRequest>,
) -> Result<Json<CalendarResponse>, ApiError> {
  let response = calendar_shares::set_team_share(&state, &caller, id, &request).await?;
  Ok(Json(response))
}
