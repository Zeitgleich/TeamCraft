use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListCalendarAccessResponse, UserId};

use crate::auth::AdminUser;
use crate::error::ApiError;
use crate::extract::ApiPath;
use crate::services::calendar_admin;
use crate::state::AppState;

/// Lists a user's CalDAV app passwords and subscribe links, without their secrets.
#[utoipa::path(get, path = "/api/v1/admin/users/{user_id}/calendar-access", tag = "admin", summary = "Lists a user's CalDAV app passwords and subscribe links.", params(("user_id" = UserId, Path)), responses((status = 200, body = ListCalendarAccessResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn admin_list_user_calendar_access_handler(
  State(state): State<AppState>,
  AdminUser(_caller): AdminUser,
  ApiPath(user_id): ApiPath<UserId>,
) -> Result<Json<ListCalendarAccessResponse>, ApiError> {
  Ok(Json(calendar_admin::user_calendar_access(&state, user_id).await?))
}
