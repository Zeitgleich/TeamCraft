use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, MeetingId, MeetingResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiPath;
use crate::services::calendar_admin;
use crate::state::AppState;

/// Cancels a meeting whose organizer left; the invitees are told.
#[utoipa::path(post, path = "/api/v1/meetings/{meeting_id}/cancel-left-behind", tag = "meetings", summary = "Cancels a meeting whose organizer left.", params(("meeting_id" = MeetingId, Path)), responses((status = 200, body = MeetingResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn cancel_left_behind_meeting_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath(meeting_id): ApiPath<MeetingId>,
) -> Result<Json<MeetingResponse>, ApiError> {
  Ok(Json(
    calendar_admin::cancel_left_behind_meeting(&state, &caller, meeting_id).await?,
  ))
}
