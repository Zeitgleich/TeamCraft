use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListLastAdminChannelsResponse, UserId};

use crate::auth::AdminUser;
use crate::error::ApiError;
use crate::extract::ApiPath;
use crate::services::admin;
use crate::state::AppState;

/// The channels where the user is the only channel admin while others are in them, with who could
/// take over (admin.md §3.2.1, issue #2784). The console's "Delete account" lists them so the admin
/// chooses, per channel, a new channel admin or the channel's deletion before the account goes.
#[utoipa::path(get, path = "/api/v1/admin/users/{user_id}/last-admin-channels", tag = "admin", summary = "Channels where the user is the only channel admin, with who could take over.", params(("user_id" = UserId, Path)), responses((status = 200, body = ListLastAdminChannelsResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn admin_list_last_admin_channels_handler(
  State(state): State<AppState>,
  AdminUser(caller): AdminUser,
  ApiPath(user_id): ApiPath<UserId>,
) -> Result<Json<ListLastAdminChannelsResponse>, ApiError> {
  Ok(Json(admin::last_admin_channels(&state, &caller, user_id).await?))
}
