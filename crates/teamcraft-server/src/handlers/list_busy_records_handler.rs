use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListBusyRecordsResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::free_busy;
use crate::state::AppState;

/// The busy records the caller's devices published, by source.
#[utoipa::path(get, path = "/api/v1/me/busy-records", tag = "calendars", summary = "The busy records the caller's devices published, by source.", responses((status = 200, body = ListBusyRecordsResponse), (status = 401, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_busy_records_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
) -> Result<Json<ListBusyRecordsResponse>, ApiError> {
  Ok(Json(free_busy::list_busy_records(&state, &caller).await?))
}
