use axum::Json;
use axum::extract::State;
use teamcraft_proto::{EmailReminderAvailabilityResponse, ErrorBody};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::services::email_reminders;
use crate::state::AppState;

/// Whether the caller can use e-mail reminders of calendar entries (docs/calendar.md §8.2).
#[utoipa::path(get, path = "/api/v1/calendars/email-reminders/availability", tag = "calendars", summary = "Whether the caller can use e-mail reminders of calendar entries.", responses((status = 200, body = EmailReminderAvailabilityResponse), (status = 401, body = ErrorBody)), security(("bearer" = [])))]
pub async fn email_reminder_availability_handler(
  State(state): State<AppState>,
  caller: AuthenticatedUser,
) -> Result<Json<EmailReminderAvailabilityResponse>, ApiError> {
  let availability = email_reminders::availability(&state, caller.user.id).await?;
  Ok(Json(EmailReminderAvailabilityResponse { availability }))
}
