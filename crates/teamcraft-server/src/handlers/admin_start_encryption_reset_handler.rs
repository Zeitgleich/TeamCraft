use axum::extract::State;
use axum::http::StatusCode;
use teamcraft_proto::{ErrorBody, StartIdentityResetRequest, UserId};

use crate::auth::AdminUser;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath};
use crate::services::identity_resets;
use crate::state::AppState;

/// Starts resetting a person's encryption: their devices and sessions end (e2ee.md §6.7).
#[utoipa::path(post, path = "/api/v1/admin/users/{user_id}/encryption-reset", tag = "admin", summary = "Starts resetting a person's encryption.", params(("user_id" = UserId, Path)), request_body = StartIdentityResetRequest, responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn admin_start_encryption_reset_handler(
  State(state): State<AppState>,
  AdminUser(caller): AdminUser,
  ApiPath(user_id): ApiPath<UserId>,
  ApiJson(request): ApiJson<StartIdentityResetRequest>,
) -> Result<StatusCode, ApiError> {
  identity_resets::start(&state, &caller, user_id, request).await?;
  Ok(StatusCode::NO_CONTENT)
}
