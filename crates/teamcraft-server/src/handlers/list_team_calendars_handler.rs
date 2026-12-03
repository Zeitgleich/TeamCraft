use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, SpaceId, TeamCalendarsResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiPath;
use crate::services::calendar_admin;
use crate::state::AppState;

/// Lists a space's team calendars with their counts, without contents (space admins, server admins).
#[utoipa::path(get, path = "/api/v1/spaces/{space_id}/team-calendars", tag = "calendars", summary = "Lists a space's team calendars with member and object counts, without contents.", params(("space_id" = SpaceId, Path)), responses((status = 200, body = TeamCalendarsResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_team_calendars_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiPath(space_id): ApiPath<SpaceId>,
) -> Result<Json<TeamCalendarsResponse>, ApiError> {
  Ok(Json(
    calendar_admin::team_calendars(&state, &caller, space_id).await?,
  ))
}
