//! People in the admin console: deactivate, reactivate, delete, devices, push health.

use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use teamcraft_proto::{ListAdminGuestsQuery, ListAdminUsersQuery, ListGuestSponsorshipsQuery};

use crate::handlers;
use crate::state::AppState;

pub(super) fn routes() -> OpenApiRouter<AppState> {
  OpenApiRouter::with_openapi(Schemas::openapi())
    .routes(routes!(handlers::admin_list_users_handler))
    .routes(routes!(handlers::admin_list_guests_handler))
    .routes(routes!(handlers::admin_list_guest_sponsorships_handler))
    .routes(routes!(handlers::admin_delete_user_handler))
    .routes(routes!(handlers::admin_list_last_admin_channels_handler))
    .routes(routes!(handlers::admin_deactivate_user_handler))
    .routes(routes!(handlers::admin_list_user_devices_handler))
    .routes(routes!(handlers::admin_revoke_device_handler))
    .routes(routes!(handlers::admin_get_push_health_handler))
    .routes(routes!(handlers::admin_reactivate_user_handler))
    .routes(routes!(handlers::admin_remove_user_from_chats_handler))
    .routes(routes!(handlers::admin_start_encryption_reset_handler))
    .routes(routes!(handlers::admin_withdraw_encryption_reset_handler))
    .routes(routes!(handlers::admin_finish_encryption_reset_handler))
    .routes(routes!(handlers::admin_confirm_encryption_reset_handler))
}

/// Schemas in the document that no documented route names: query parameters.
#[derive(OpenApi)]
#[openapi(components(schemas(ListAdminUsersQuery, ListAdminGuestsQuery, ListGuestSponsorshipsQuery)))]
struct Schemas;
