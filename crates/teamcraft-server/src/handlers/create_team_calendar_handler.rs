use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{CalendarResponse, CreateTeamCalendarRequest, ErrorBody, SpaceId};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// Creates a team calendar in a space (space admins and server admins).
#[utoipa::path(post, path = "/api/v1/spaces/{space_id}/calendars", tag = "calendars", summary = "Creates a team calendar in a space (space admins and server admins).", params(("space_id" = SpaceId, Path)), request_body = CreateTeamCalendarRequest, responses((status = 200, body = CalendarResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn create_team_calendar_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(space): Path<SpaceId>,
  Json(request): Json<CreateTeamCalendarRequest>,
) -> Result<Json<CalendarResponse>, ApiError> {
  let response = calendars::create_team_calendar(&state, &caller, space, request).await?;
  Ok(Json(response))
}
