use axum::extract::State;
use axum::http::StatusCode;
use teamcraft_proto::{ConversationId, ErrorBody, RemoveMemberQuery, UserId};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::{ApiPath, ApiQuery};
use crate::services::members;
use crate::state::AppState;

/// Removes a member from a channel (or leaves).
#[utoipa::path(delete, path = "/api/v1/conversations/{conversation_id}/members/{user_id}", tag = "conversations", summary = "Removes a member from a channel (or leaves).", description = "Idempotent: `204` also when the user is no longer a member. Clients commit the MLS removal first (e2ee.md §4.6). Removing others takes `manage_members`, from a members group (kinds `space_members`, `workspace_members`) `manage_users`; both work from outside the conversation. DMs and group DMs are refused with `not_a_channel`, and so is leaving a members group.", params(("conversation_id" = ConversationId, Path), ("user_id" = UserId, Path), ("delete_if_last" = Option<bool>, Query, description = "The last member of a private channel: `true` deletes it, `false` is refused with `last_member`, absent leaves it without members.")), responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)), security(("bearer" = [])))]
pub async fn remove_conversation_member_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath((conversation_id, user_id)): ApiPath<(ConversationId, UserId)>,
  ApiQuery(query): ApiQuery<RemoveMemberQuery>,
) -> Result<StatusCode, ApiError> {
  members::remove_member(&state, &caller, conversation_id, user_id, &query).await?;
  Ok(StatusCode::NO_CONTENT)
}
