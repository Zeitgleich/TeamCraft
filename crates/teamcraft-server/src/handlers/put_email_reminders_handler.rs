use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{
  CalendarEventId, CalendarId, ErrorBody, PutEmailRemindersRequest, PutEmailRemindersResponse,
};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::email_reminders;
use crate::state::AppState;

/// Replaces the caller's e-mail reminders of one calendar entry; an empty set cancels them.
#[utoipa::path(put, path = "/api/v1/calendars/{calendar_id}/events/{event_id}/email-reminders", tag = "calendars", summary = "Replaces the caller's e-mail reminders of one calendar entry.", params(("calendar_id" = CalendarId, Path), ("event_id" = CalendarEventId, Path)), request_body = PutEmailRemindersRequest, responses((status = 200, body = PutEmailRemindersResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 503, body = ErrorBody)), security(("bearer" = [])))]
pub async fn put_email_reminders_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path((calendar_id, event_id)): Path<(CalendarId, CalendarEventId)>,
  Json(request): Json<PutEmailRemindersRequest>,
) -> Result<Json<PutEmailRemindersResponse>, ApiError> {
  let response = email_reminders::put_reminders(&state, &caller, calendar_id, event_id, &request).await?;
  Ok(Json(response))
}
