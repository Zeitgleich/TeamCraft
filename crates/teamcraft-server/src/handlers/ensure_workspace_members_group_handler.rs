use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, SpaceMembersGroupResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// The workspace's members group (the encryption group of its whole-team calendars), made if missing.
#[utoipa::path(put, path = "/api/v1/workspace/members-group", tag = "calendars", summary = "The workspace's members group (the encryption group of its whole-team calendars), made if missing.", responses((status = 200, body = SpaceMembersGroupResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)), security(("bearer" = [])))]
pub async fn ensure_workspace_members_group_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
) -> Result<Json<SpaceMembersGroupResponse>, ApiError> {
  let response = calendars::ensure_workspace_members_group(&state, &caller).await?;
  Ok(Json(response))
}
