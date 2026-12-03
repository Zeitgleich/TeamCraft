use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{CalendarId, CalendarResponse, ErrorBody, SetCalendarProtectionRequest};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// Switches a calendar between encrypted and server-readable (a signed record with a growing counter).
#[utoipa::path(put, path = "/api/v1/calendars/{calendar_id}/protection", tag = "calendars", summary = "Switches a calendar between encrypted and server-readable.", params(("calendar_id" = CalendarId, Path)), request_body = SetCalendarProtectionRequest, responses((status = 200, body = CalendarResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn set_calendar_protection_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
  Json(request): Json<SetCalendarProtectionRequest>,
) -> Result<Json<CalendarResponse>, ApiError> {
  let response = calendars::set_calendar_protection(&state, &caller, id, request).await?;
  Ok(Json(response))
}
