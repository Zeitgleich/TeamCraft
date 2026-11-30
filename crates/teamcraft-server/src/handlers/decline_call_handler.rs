use axum::extract::State;
use axum::http::StatusCode;
use teamcraft_proto::{ConversationId, DeclineCallRequest, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath};
use crate::services::calls;
use crate::state::AppState;

/// Declines the conversation's ringing call (#2500): in a DM the ring ends for everybody, in a group
/// DM for the caller until everybody who was rung declined. Idempotent.
#[utoipa::path(post, path = "/api/v1/conversations/{conversation_id}/call/decline", tag = "calls", summary = "Declines the conversation's ringing call.", params(("conversation_id" = ConversationId, Path)), request_body = DeclineCallRequest, responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 503, body = ErrorBody)), security(("bearer" = [])))]
pub async fn decline_call_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath(conversation_id): ApiPath<ConversationId>,
  ApiJson(request): ApiJson<DeclineCallRequest>,
) -> Result<StatusCode, ApiError> {
  calls::decline_call(&state, &caller, conversation_id, request).await?;
  Ok(StatusCode::NO_CONTENT)
}
