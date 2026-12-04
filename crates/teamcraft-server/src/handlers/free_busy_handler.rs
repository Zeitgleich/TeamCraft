use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, FreeBusyQuery, FreeBusyResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::services::free_busy;
use crate::state::AppState;

/// When the named users are busy in a range ("Find a time"); members only, not guests.
#[utoipa::path(get, path = "/api/v1/free-busy", tag = "calendars", summary = "When the named users are busy in a range.", params(FreeBusyQuery), responses((status = 200, body = FreeBusyResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)), security(("bearer" = [])))]
pub async fn free_busy_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiQuery(query): ApiQuery<FreeBusyQuery>,
) -> Result<Json<FreeBusyResponse>, ApiError> {
  Ok(Json(free_busy::free_busy(&state, &caller, &query).await?))
}
