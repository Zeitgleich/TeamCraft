use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, LeaverMeetingsResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendar_admin;
use crate::state::AppState;

/// Lists the meetings of people who left that the caller may cancel: all for server admins, those of
/// the caller's spaces for space admins, those the caller co-hosts.
#[utoipa::path(get, path = "/api/v1/meetings/left-behind", tag = "meetings", summary = "Lists meetings whose organizer left, for the caller to cancel.", responses((status = 200, body = LeaverMeetingsResponse), (status = 401, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_left_behind_meetings_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
) -> Result<Json<LeaverMeetingsResponse>, ApiError> {
  Ok(Json(calendar_admin::left_behind_meetings(&state, &caller).await?))
}
