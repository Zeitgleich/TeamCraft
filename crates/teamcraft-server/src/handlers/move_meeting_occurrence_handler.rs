use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, MeetingId, MeetingResponse, MoveOccurrenceRequest, UnixMillis};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath};
use crate::services::meetings;
use crate::state::AppState;

/// Moves one occurrence of a series, named by its start in the series, to another time (organizer
/// only).
#[utoipa::path(put, path = "/api/v1/meetings/{meeting_id}/occurrences/{occurrence}", tag = "meetings", summary = "Moves one occurrence of a series, named by its start in the series, to another time (organizer only).", params(("meeting_id" = MeetingId, Path), ("occurrence" = i64, Path, description = "The occurrence's start in the series, Unix milliseconds")), request_body = MoveOccurrenceRequest, responses((status = 200, body = MeetingResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn move_meeting_occurrence_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath((meeting_id, occurrence)): ApiPath<(MeetingId, i64)>,
  ApiJson(request): ApiJson<MoveOccurrenceRequest>,
) -> Result<Json<MeetingResponse>, ApiError> {
  let response =
    meetings::move_occurrence(&state, &caller, meeting_id, UnixMillis(occurrence), request).await?;
  Ok(Json(response))
}
