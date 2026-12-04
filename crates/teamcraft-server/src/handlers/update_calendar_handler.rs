use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{CalendarId, CalendarResponse, ErrorBody, UpdateCalendarRequest};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// Renames, recolours, archives or restores a calendar.
#[utoipa::path(patch, path = "/api/v1/calendars/{calendar_id}", tag = "calendars", summary = "Renames, recolours, archives or restores a calendar.", params(("calendar_id" = CalendarId, Path)), request_body = UpdateCalendarRequest, responses((status = 200, body = CalendarResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn update_calendar_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
  Json(request): Json<UpdateCalendarRequest>,
) -> Result<Json<CalendarResponse>, ApiError> {
  let response = calendars::update_calendar(&state, &caller, id, request).await?;
  Ok(Json(response))
}
