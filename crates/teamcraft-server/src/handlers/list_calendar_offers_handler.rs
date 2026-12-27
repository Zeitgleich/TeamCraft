use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListCalendarOffersQuery, ListCalendarOffersResponse};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::services::calendar_shares;
use crate::state::AppState;

/// Calendars colleagues offer to everyone in the team, without those the caller has.
#[utoipa::path(get, path = "/api/v1/calendar-offers", tag = "calendars", summary = "Calendars colleagues offer to everyone in the team, without those the caller has.", params(ListCalendarOffersQuery), responses((status = 200, body = ListCalendarOffersResponse), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)), security(("bearer" = [])))]
pub async fn list_calendar_offers_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
  ApiQuery(query): ApiQuery<ListCalendarOffersQuery>,
) -> Result<Json<ListCalendarOffersResponse>, ApiError> {
  let response = calendar_shares::list_offers(&state, &caller, &query).await?;
  Ok(Json(response))
}
