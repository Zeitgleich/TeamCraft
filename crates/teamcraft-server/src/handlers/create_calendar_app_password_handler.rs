use axum::Json;
use axum::extract::State;
use teamcraft_proto::{CreateCalendarAppPasswordRequest, CreatedCalendarAccessResponse, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_access;
use crate::state::AppState;

/// Creates a CalDAV app password for some of the caller's server-readable calendars; the password
/// is in this answer only.
#[utoipa::path(post, path = "/api/v1/me/calendar-access/app-passwords", tag = "calendars", summary = "Creates a CalDAV app password for the caller's readable calendars.", request_body = CreateCalendarAppPasswordRequest, responses((status = 200, body = CreatedCalendarAccessResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn create_calendar_app_password_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Json(request): Json<CreateCalendarAppPasswordRequest>,
) -> Result<Json<CreatedCalendarAccessResponse>, ApiError> {
  Ok(Json(
    calendar_access::create_app_password(&state, &caller, request).await?,
  ))
}
