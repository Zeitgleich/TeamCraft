use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, OrgRecoveryStatusResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::org_recovery;
use crate::state::AppState;

/// Returns the org keys, who holds their shares and whether one was used.
#[utoipa::path(get, path = "/api/v1/org-recovery/status", tag = "org recovery", summary = "Returns the org keys, who holds their shares and whether one was used.", responses((status = 200, body = OrgRecoveryStatusResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)), security(("bearer" = [])))]
pub async fn get_org_recovery_status_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
) -> Result<Json<OrgRecoveryStatusResponse>, ApiError> {
  let response = org_recovery::status(&state, &caller).await?;
  Ok(Json(response))
}
