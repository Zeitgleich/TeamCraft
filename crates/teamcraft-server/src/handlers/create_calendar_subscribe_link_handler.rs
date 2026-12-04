use axum::Json;
use axum::extract::State;
use teamcraft_proto::{CreateCalendarSubscribeLinkRequest, CreatedCalendarAccessResponse, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_access;
use crate::state::AppState;

/// Creates a read-only subscribe link (`webcal`) to one of the caller's server-readable calendars,
/// if the workspace policy allows them; the link is in this answer only.
#[utoipa::path(post, path = "/api/v1/me/calendar-access/subscribe-links", tag = "calendars", summary = "Creates a read-only subscribe link to one of the caller's readable calendars.", request_body = CreateCalendarSubscribeLinkRequest, responses((status = 200, body = CreatedCalendarAccessResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn create_calendar_subscribe_link_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Json(request): Json<CreateCalendarSubscribeLinkRequest>,
) -> Result<Json<CreatedCalendarAccessResponse>, ApiError> {
  Ok(Json(
    calendar_access::create_subscribe_link(&state, &caller, request).await?,
  ))
}
