use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use teamcraft_proto::{BusySourceKey, ErrorBody, PutBusyRecordsRequest};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::free_busy;
use crate::state::AppState;

/// Replaces the busy records of one of the caller's free/busy sources; an empty set removes it.
#[utoipa::path(put, path = "/api/v1/me/busy-records/{source}", tag = "calendars", summary = "Replaces the busy records of one of the caller's free/busy sources.", params(("source" = BusySourceKey, Path)), request_body = PutBusyRecordsRequest, responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 413, body = ErrorBody)), security(("bearer" = [])))]
pub async fn put_busy_records_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  Path(source): Path<BusySourceKey>,
  Json(request): Json<PutBusyRecordsRequest>,
) -> Result<StatusCode, ApiError> {
  free_busy::put_busy_records(&state, &caller, &source, &request).await?;
  Ok(StatusCode::NO_CONTENT)
}
