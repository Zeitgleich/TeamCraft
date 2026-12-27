//! Calendars (docs/calendar.md): the caller's calendars, team calendars of a space, whole-team
//! calendars, objects and sync.

use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::handlers;
use crate::state::AppState;

pub(super) fn routes() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(
      handlers::list_calendars_handler,
      handlers::create_personal_calendar_handler
    ))
    .routes(routes!(handlers::create_team_calendar_handler))
    .routes(routes!(handlers::ensure_space_members_group_handler))
    .routes(routes!(handlers::create_workspace_calendar_handler))
    .routes(routes!(handlers::ensure_workspace_members_group_handler))
    .routes(routes!(
      handlers::update_calendar_handler,
      handlers::delete_calendar_handler
    ))
    .routes(routes!(
      handlers::put_calendar_object_handler,
      handlers::delete_calendar_object_handler
    ))
    .routes(routes!(handlers::set_calendar_protection_handler))
    .routes(routes!(handlers::ensure_calendar_share_group_handler))
    .routes(routes!(
      handlers::set_calendar_share_handler,
      handlers::delete_calendar_share_handler
    ))
    .routes(routes!(
      handlers::set_calendar_team_share_handler,
      handlers::delete_calendar_team_share_handler
    ))
    .routes(routes!(handlers::list_calendar_offers_handler))
    .routes(routes!(
      handlers::request_calendar_share_handler,
      handlers::cancel_calendar_share_request_handler
    ))
    .routes(routes!(handlers::list_calendar_objects_handler))
    .routes(routes!(handlers::calendar_changes_handler))
    .routes(routes!(handlers::list_calendar_access_handler))
    .routes(routes!(handlers::create_calendar_app_password_handler))
    .routes(routes!(handlers::create_calendar_subscribe_link_handler))
    .routes(routes!(handlers::delete_calendar_access_handler))
    // Administration (docs/calendar.md §9).
    .routes(routes!(handlers::list_team_calendars_handler))
    .routes(routes!(handlers::admin_list_user_calendar_access_handler))
    .routes(routes!(handlers::admin_delete_user_calendar_access_handler))
    .routes(routes!(handlers::list_left_behind_meetings_handler))
    .routes(routes!(handlers::cancel_left_behind_meeting_handler))
}
