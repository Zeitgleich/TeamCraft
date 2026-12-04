//! Free/busy (docs/calendar.md §6.3): the caller's published busy records and "Find a time".

use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::handlers;
use crate::state::AppState;

pub(super) fn routes() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(handlers::list_busy_records_handler))
    .routes(routes!(handlers::put_busy_records_handler))
    .routes(routes!(handlers::free_busy_handler))
}
