use axum::extract::State;
use axum::http::StatusCode;
use teamcraft_proto::{ConfirmIdentityResetRequest, ErrorBody, IdentityResetId, UserId};

use crate::auth::AdminUser;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath};
use crate::services::identity_resets;
use crate::state::AppState;

/// Stores an admin's signed confirmation of the key a reset person enrolled with.
#[utoipa::path(put, path = "/api/v1/admin/users/{user_id}/encryption-reset/{reset_id}/confirmation", tag = "admin", summary = "Confirms the new key of a person whose encryption was reset.", params(("user_id" = UserId, Path), ("reset_id" = IdentityResetId, Path)), request_body = ConfirmIdentityResetRequest, responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn admin_confirm_encryption_reset_handler(
  State(state): State<AppState>,
  AdminUser(caller): AdminUser,
  ApiPath((user_id, reset_id)): ApiPath<(UserId, IdentityResetId)>,
  ApiJson(request): ApiJson<ConfirmIdentityResetRequest>,
) -> Result<StatusCode, ApiError> {
  identity_resets::confirm(&state, &caller, user_id, reset_id, request).await?;
  Ok(StatusCode::NO_CONTENT)
}
