use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{
  CalendarEventId, CalendarId, CalendarObjectWriteResponse, ErrorBody, PutCalendarObjectRequest,
};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// Writes an event, task or occurrence override if its stored revision is still the base.
#[utoipa::path(put, path = "/api/v1/calendars/{calendar_id}/objects/{event_id}", tag = "calendars", summary = "Writes an event, task or occurrence override if its stored revision is still the base.", params(("calendar_id" = CalendarId, Path), ("event_id" = CalendarEventId, Path)), request_body = PutCalendarObjectRequest, responses((status = 200, body = CalendarObjectWriteResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 413, body = ErrorBody)), security(("bearer" = [])))]
pub async fn put_calendar_object_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path((id, event_id)): Path<(CalendarId, CalendarEventId)>,
  Json(request): Json<PutCalendarObjectRequest>,
) -> Result<Json<CalendarObjectWriteResponse>, ApiError> {
  let response = calendars::put_calendar_object(&state, &caller, id, event_id, request).await?;
  Ok(Json(response))
}
