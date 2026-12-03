use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{CalendarChangesQuery, CalendarChangesResponse, CalendarId, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::services::calendars;
use crate::state::AppState;

/// The objects changed after a sync token, deletions included; 410 when the token is too old.
#[utoipa::path(get, path = "/api/v1/calendars/{calendar_id}/changes", tag = "calendars", summary = "The objects changed after a sync token, deletions included.", params(("calendar_id" = CalendarId, Path), CalendarChangesQuery), responses((status = 200, body = CalendarChangesResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 410, body = ErrorBody)), security(("bearer" = [])))]
pub async fn calendar_changes_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
  ApiQuery(query): ApiQuery<CalendarChangesQuery>,
) -> Result<Json<CalendarChangesResponse>, ApiError> {
  let response = calendars::calendar_changes(&state, &caller, id, &query).await?;
  Ok(Json(response))
}
