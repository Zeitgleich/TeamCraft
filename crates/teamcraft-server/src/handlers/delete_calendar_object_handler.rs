use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{
  CalendarEventId, CalendarId, CalendarObjectWriteResponse, DeleteCalendarObjectRequest, ErrorBody,
};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// Deletes an event, task or occurrence override (a tombstone) if its revision is still the base.
#[utoipa::path(delete, path = "/api/v1/calendars/{calendar_id}/objects/{event_id}", tag = "calendars", summary = "Deletes an event, task or occurrence override if its revision is still the base.", params(("calendar_id" = CalendarId, Path), ("event_id" = CalendarEventId, Path)), request_body = DeleteCalendarObjectRequest, responses((status = 200, body = CalendarObjectWriteResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn delete_calendar_object_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path((id, event_id)): Path<(CalendarId, CalendarEventId)>,
  Json(request): Json<DeleteCalendarObjectRequest>,
) -> Result<Json<CalendarObjectWriteResponse>, ApiError> {
  let response = calendars::delete_calendar_object(&state, &caller, id, event_id, request).await?;
  Ok(Json(response))
}
