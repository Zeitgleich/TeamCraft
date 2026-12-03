use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{CalendarId, ErrorBody, ListCalendarObjectsQuery, ListCalendarObjectsResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::services::calendars;
use crate::state::AppState;

/// One page of a calendar's live objects, for a full resync.
#[utoipa::path(get, path = "/api/v1/calendars/{calendar_id}/objects", tag = "calendars", summary = "One page of a calendar's live objects, for a full resync.", params(("calendar_id" = CalendarId, Path), ListCalendarObjectsQuery), responses((status = 200, body = ListCalendarObjectsResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_calendar_objects_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
  ApiQuery(query): ApiQuery<ListCalendarObjectsQuery>,
) -> Result<Json<ListCalendarObjectsResponse>, ApiError> {
  let response = calendars::list_calendar_objects(&state, &caller, id, &query).await?;
  Ok(Json(response))
}
