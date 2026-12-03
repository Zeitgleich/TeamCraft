use axum::extract::State;
use axum::http::StatusCode;
use teamcraft_proto::{CalendarAccessId, ErrorBody, UserId};

use crate::auth::AdminUser;
use crate::error::ApiError;
use crate::extract::ApiPath;
use crate::services::calendar_admin;
use crate::state::AppState;

/// Revokes one of a user's CalDAV app passwords or subscribe links at once.
#[utoipa::path(delete, path = "/api/v1/admin/users/{user_id}/calendar-access/{access_id}", tag = "admin", summary = "Revokes a user's CalDAV app password or subscribe link.", params(("user_id" = UserId, Path), ("access_id" = CalendarAccessId, Path)), responses((status = 204), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn admin_delete_user_calendar_access_handler(
  State(state): State<AppState>,
  AdminUser(caller): AdminUser,
  ApiPath((user_id, access_id)): ApiPath<(UserId, CalendarAccessId)>,
) -> Result<StatusCode, ApiError> {
  calendar_admin::revoke_user_calendar_access(&state, &caller, user_id, access_id).await?;
  Ok(StatusCode::NO_CONTENT)
}
