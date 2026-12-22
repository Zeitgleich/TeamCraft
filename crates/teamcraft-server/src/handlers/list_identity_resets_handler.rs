use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListIdentityResetsQuery, ListIdentityResetsResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::services::identity_resets;
use crate::state::AppState;

/// Encryption resets of people the caller may see, with everything a client judges a new key by.
#[utoipa::path(get, path = "/api/v1/identity-resets", tag = "e2ee", summary = "Lists encryption resets changed since a revision.", params(ListIdentityResetsQuery), responses((status = 200, body = ListIdentityResetsResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_identity_resets_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiQuery(query): ApiQuery<ListIdentityResetsQuery>,
) -> Result<Json<ListIdentityResetsResponse>, ApiError> {
  Ok(Json(identity_resets::list(&state, &caller, query).await?))
}
