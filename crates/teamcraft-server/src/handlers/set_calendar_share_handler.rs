use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{CalendarId, CalendarResponse, ErrorBody, SetCalendarShareRequest, UserId};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_shares;
use crate::state::AppState;

/// Shares the caller's personal calendar with somebody, or changes what they may do with it.
#[utoipa::path(put, path = "/api/v1/calendars/{calendar_id}/shares/{user_id}", tag = "calendars", summary = "Shares the caller's personal calendar with somebody, or changes what they may do with it.", params(("calendar_id" = CalendarId, Path), ("user_id" = UserId, Path)), request_body = SetCalendarShareRequest, responses((status = 200, body = CalendarResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn set_calendar_share_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path((id, user_id)): Path<(CalendarId, UserId)>,
  Json(request): Json<SetCalendarShareRequest>,
) -> Result<Json<CalendarResponse>, ApiError> {
  let response = calendar_shares::set_share(&state, &caller, id, user_id, &request).await?;
  Ok(Json(response))
}
