//! E-mail reminders of calendar entries (docs/calendar.md §8.2).

use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::handlers;
use crate::state::AppState;

pub(super) fn routes() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(handlers::email_reminder_availability_handler))
    .routes(routes!(handlers::put_email_reminders_handler))
}
