use axum::Json;
use axum::extract::State;
use teamcraft_proto::{CalendarResponse, CreateTeamCalendarRequest, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// Creates a whole-team calendar (workspace owners and admins).
#[utoipa::path(post, path = "/api/v1/workspace/calendars", tag = "calendars", summary = "Creates a whole-team calendar (workspace owners and admins).", request_body = CreateTeamCalendarRequest, responses((status = 200, body = CalendarResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn create_workspace_calendar_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Json(request): Json<CreateTeamCalendarRequest>,
) -> Result<Json<CalendarResponse>, ApiError> {
  let response = calendars::create_workspace_calendar(&state, &caller, request).await?;
  Ok(Json(response))
}
