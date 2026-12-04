use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListCalendarsResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::calendars;
use crate::state::AppState;

/// The caller's personal calendars and the team calendars of their spaces.
#[utoipa::path(get, path = "/api/v1/me/calendars", tag = "calendars", summary = "The caller's personal calendars and the team calendars of their spaces.", responses((status = 200, body = ListCalendarsResponse), (status = 401, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_calendars_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
) -> Result<Json<ListCalendarsResponse>, ApiError> {
  let response = calendars::list_calendars(&state, &caller).await?;
  Ok(Json(response))
}
