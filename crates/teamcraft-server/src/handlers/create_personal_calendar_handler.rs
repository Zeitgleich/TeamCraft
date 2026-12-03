use axum::Json;
use axum::extract::State;
use teamcraft_proto::{CalendarResponse, CreatePersonalCalendarRequest, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// Creates a personal calendar of the caller.
#[utoipa::path(post, path = "/api/v1/me/calendars", tag = "calendars", summary = "Creates a personal calendar of the caller.", request_body = CreatePersonalCalendarRequest, responses((status = 200, body = CalendarResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn create_personal_calendar_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Json(request): Json<CreatePersonalCalendarRequest>,
) -> Result<Json<CalendarResponse>, ApiError> {
  let response = calendars::create_personal_calendar(&state, &caller, request).await?;
  Ok(Json(response))
}
