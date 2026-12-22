use axum::extract::State;
use axum::http::StatusCode;
use teamcraft_proto::{ErrorBody, IdentityResetId, UserId};

use crate::auth::AdminUser;
use crate::error::ApiError;
use crate::extract::ApiPath;
use crate::services::identity_resets;
use crate::state::AppState;

/// Deletes the person's keys once their devices are being removed from the groups.
#[utoipa::path(post, path = "/api/v1/admin/users/{user_id}/encryption-reset/{reset_id}/finish", tag = "admin", summary = "Deletes the keys of a person whose encryption is being reset.", params(("user_id" = UserId, Path), ("reset_id" = IdentityResetId, Path)), responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn admin_finish_encryption_reset_handler(
  State(state): State<AppState>,
  AdminUser(caller): AdminUser,
  ApiPath((user_id, reset_id)): ApiPath<(UserId, IdentityResetId)>,
) -> Result<StatusCode, ApiError> {
  identity_resets::finish(&state, &caller, user_id, reset_id).await?;
  Ok(StatusCode::NO_CONTENT)
}
