use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, MarkInvitationsSentRequest, MeetingId, MeetingResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath};
use crate::services::meetings;
use crate::state::AppState;

/// The organizer sends these e-mail invitees' invitations from their own mail program; the server
/// mails them nothing more (organizer only).
#[utoipa::path(post, path = "/api/v1/meetings/{meeting_id}/invitations/sent", tag = "meetings", summary = "Marks e-mail invitees the organizer mails from their own mail program; the server mails them nothing more (organizer only).", params(("meeting_id" = MeetingId, Path)), request_body = MarkInvitationsSentRequest, responses((status = 200, body = MeetingResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn mark_meeting_invitations_sent_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath(meeting_id): ApiPath<MeetingId>,
  ApiJson(request): ApiJson<MarkInvitationsSentRequest>,
) -> Result<Json<MeetingResponse>, ApiError> {
  let response = meetings::mark_invitations_sent(&state, &caller, meeting_id, request).await?;
  Ok(Json(response))
}
