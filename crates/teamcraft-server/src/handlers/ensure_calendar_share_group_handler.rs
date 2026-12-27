use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{CalendarId, CalendarShareGroupResponse, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_shares;
use crate::state::AppState;

/// The encryption group of the caller's personal calendar for sharing it, made if missing.
#[utoipa::path(put, path = "/api/v1/calendars/{calendar_id}/share-group", tag = "calendars", summary = "The encryption group of the caller's personal calendar for sharing it, made if missing.", params(("calendar_id" = CalendarId, Path)), responses((status = 200, body = CalendarShareGroupResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn ensure_calendar_share_group_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(id): Path<CalendarId>,
) -> Result<Json<CalendarShareGroupResponse>, ApiError> {
  let response = calendar_shares::ensure_group(&state, &caller, id).await?;
  Ok(Json(response))
}
