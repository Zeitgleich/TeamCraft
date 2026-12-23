use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, HandOverGuestsRequest, HandOverGuestsResponse, SpaceId};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath};
use crate::services::guest_sponsor;
use crate::state::AppState;

/// Gives guests of a space, and for a whole sponsor their open guest invitations, a new sponsor
/// (admin.md §3.2.2). All of it or nothing; a retry changes nothing.
#[utoipa::path(post, path = "/api/v1/spaces/{space_id}/guests/sponsor", tag = "spaces", summary = "Gives guests of a space a new sponsor.", request_body = HandOverGuestsRequest, params(("space_id" = SpaceId, Path)), responses((status = 200, body = HandOverGuestsResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn hand_over_guests_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath(space_id): ApiPath<SpaceId>,
  ApiJson(request): ApiJson<HandOverGuestsRequest>,
) -> Result<Json<HandOverGuestsResponse>, ApiError> {
  Ok(Json(
    guest_sponsor::hand_over(&state, &caller, space_id, request).await?,
  ))
}
