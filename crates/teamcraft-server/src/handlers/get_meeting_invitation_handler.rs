use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, MeetingId, MeetingInvitationResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiPath;
use crate::services::meetings;
use crate::state::AppState;

/// What the organizer's app needs to write the invitation they send from their own mail program
/// (organizer only).
#[utoipa::path(get, path = "/api/v1/meetings/{meeting_id}/invitation", tag = "meetings", summary = "What the organizer's app needs to write an invitation sent from their own mail program (organizer only).", params(("meeting_id" = MeetingId, Path)), responses((status = 200, body = MeetingInvitationResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn get_meeting_invitation_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath(meeting_id): ApiPath<MeetingId>,
) -> Result<Json<MeetingInvitationResponse>, ApiError> {
  let response = meetings::invitation(&state, &caller, meeting_id).await?;
  Ok(Json(response))
}
