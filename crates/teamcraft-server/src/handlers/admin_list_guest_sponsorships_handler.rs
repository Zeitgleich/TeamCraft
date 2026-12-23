use axum::Json;
use axum::extract::State;
use teamcraft_proto::{ErrorBody, ListGuestSponsorshipsQuery, ListGuestSponsorshipsResponse};

use crate::auth::AdminUser;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::services::guest_sponsor;
use crate::state::AppState;

/// The guests and open guest invitations of one sponsor, by space, or those nobody is responsible
/// for any more (admin.md §3.2.2). The console asks before it deactivates or deletes somebody.
#[utoipa::path(get, path = "/api/v1/admin/guest-sponsorships", tag = "admin", summary = "Guests and open guest invitations by sponsor and space.", params(ListGuestSponsorshipsQuery), responses((status = 200, body = ListGuestSponsorshipsResponse), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)), security(("bearer" = [])))]
pub async fn admin_list_guest_sponsorships_handler(
  State(state): State<AppState>,
  AdminUser(caller): AdminUser,
  ApiQuery(query): ApiQuery<ListGuestSponsorshipsQuery>,
) -> Result<Json<ListGuestSponsorshipsResponse>, ApiError> {
  Ok(Json(guest_sponsor::list(&state, &caller, query).await?))
}
