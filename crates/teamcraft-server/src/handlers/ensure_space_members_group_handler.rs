use axum::Json;
use axum::extract::{Path, State};
use teamcraft_proto::{ErrorBody, SpaceId, SpaceMembersGroupResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// The space's members group (the encryption group of its team calendars), made if missing.
#[utoipa::path(put, path = "/api/v1/spaces/{space_id}/members-group", tag = "calendars", summary = "The space's members group (the encryption group of its team calendars), made if missing.", params(("space_id" = SpaceId, Path)), responses((status = 200, body = SpaceMembersGroupResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn ensure_space_members_group_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(space): Path<SpaceId>,
) -> Result<Json<SpaceMembersGroupResponse>, ApiError> {
  let response = calendars::ensure_space_members_group(&state, &caller, space).await?;
  Ok(Json(response))
}
