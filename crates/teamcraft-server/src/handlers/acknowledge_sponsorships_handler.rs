use axum::extract::State;
use axum::http::StatusCode;
use teamcraft_proto::{AcknowledgeSponsorshipsRequest, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiJson;
use crate::services::guest_sponsor;
use crate::state::AppState;

/// Closes the notice that the caller became the sponsor of guests, on all of their devices.
#[utoipa::path(post, path = "/api/v1/guests/new-sponsorships/acknowledge", tag = "spaces", summary = "Closes the notice that the caller became the sponsor of guests.", request_body = AcknowledgeSponsorshipsRequest, responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody)), security(("bearer" = [])))]
pub async fn acknowledge_sponsorships_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiJson(request): ApiJson<AcknowledgeSponsorshipsRequest>,
) -> Result<StatusCode, ApiError> {
  guest_sponsor::acknowledge(&state, &caller, request).await?;
  Ok(StatusCode::NO_CONTENT)
}
