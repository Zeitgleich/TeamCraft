use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListSponsorCandidatesResponse, SpaceId};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiPath;
use crate::services::guest_sponsor;
use crate::state::AppState;

/// Who can be the sponsor of guests in a space, for those who may name one (admin.md §3.2.2).
#[utoipa::path(get, path = "/api/v1/spaces/{space_id}/guests/sponsors", tag = "spaces", summary = "Who can be the sponsor of guests in a space.", params(("space_id" = SpaceId, Path)), responses((status = 200, body = ListSponsorCandidatesResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_sponsor_candidates_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath(space_id): ApiPath<SpaceId>,
) -> Result<Json<ListSponsorCandidatesResponse>, ApiError> {
  Ok(Json(guest_sponsor::candidates(&state, &caller, space_id).await?))
}
