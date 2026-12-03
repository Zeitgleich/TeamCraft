//! The user's app passwords and subscribe links for calendar apps (docs/calendar.md §7.2): the REST
//! calls of "Connect a calendar app" and of Settings > Devices > App passwords. What a password
//! reaches and the checks before it is made are the client API's (`calendar::access`), shared with
//! the phones.

use leptos::prelude::*;
use teamcraft_proto::{
  CalendarAccessId, CreateCalendarAppPasswordRequest, CreateCalendarSubscribeLinkRequest,
  CreatedCalendarAccessResponse, ErrorCode, ListCalendarAccessResponse,
};

use crate::auth::ApiMethod;
use crate::rest::{RestClient, RestError};

const ACCESS_PATH: &str = "/api/v1/me/calendar-access";

/// The calls, provided as context after sign-in. `version` moves whenever a password was made or
/// revoked here, so open lists read again.
#[derive(Clone, Copy)]
pub struct CalendarAccessHub {
  client: StoredValue<RestClient, LocalStorage>,
  pub version: RwSignal<u64>,
}

impl CalendarAccessHub {
  pub fn new(client: RestClient) -> Self {
    Self {
      client: StoredValue::new_local(client),
      version: RwSignal::new(0),
    }
  }

  /// The user's app passwords and subscribe links, newest first.
  pub async fn list(&self) -> Result<ListCalendarAccessResponse, RestError> {
    self.client.get_value().get(ACCESS_PATH).await
  }

  /// A new app password; its secret is in the answer only.
  pub async fn create_app_password(
    &self,
    request: &CreateCalendarAppPasswordRequest,
  ) -> Result<CreatedCalendarAccessResponse, RestError> {
    let created = self
      .client
      .get_value()
      .post(&format!("{ACCESS_PATH}/app-passwords"), request)
      .await?;
    let _ = self.version.try_update(|version| *version += 1);
    Ok(created)
  }

  /// A new read-only subscribe link; its secret is in the answer only.
  pub async fn create_subscribe_link(
    &self,
    request: &CreateCalendarSubscribeLinkRequest,
  ) -> Result<CreatedCalendarAccessResponse, RestError> {
    let created = self
      .client
      .get_value()
      .post(&format!("{ACCESS_PATH}/subscribe-links"), request)
      .await?;
    let _ = self.version.try_update(|version| *version += 1);
    Ok(created)
  }

  /// Revokes one; one that is gone already counts as revoked.
  pub async fn revoke(&self, access: CalendarAccessId) -> Result<(), RestError> {
    let result = self
      .client
      .get_value()
      .send(ApiMethod::Delete, &format!("{ACCESS_PATH}/{access}"), None)
      .await;
    match result {
      Err(error) if is_gone(&error) => {},
      other => other?,
    }
    let _ = self.version.try_update(|version| *version += 1);
    Ok(())
  }
}

/// The hub of the signed-in app, if there is one (not for meeting guests).
pub fn use_calendar_access() -> Option<CalendarAccessHub> {
  use_context::<CalendarAccessHub>()
}

/// Revoking something already gone (another device did, or the calendar was encrypted again).
fn is_gone(error: &RestError) -> bool {
  matches!(error, RestError::Refused { code, .. } if ErrorCode::from(code.clone()) == ErrorCode::CalendarAccessNotFound)
}

/// Whether the server refused because the policy doesn't allow calendar apps (or subscribe links).
pub fn is_not_allowed(error: &RestError) -> bool {
  matches!(error, RestError::Refused { code, .. } if ErrorCode::from(code.clone()) == ErrorCode::CaldavNotAllowed)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn refusals_are_told_apart_by_their_code() {
    let refused = |code: &str| RestError::Refused {
      status: 404,
      code: code.to_owned(),
    };
    assert!(is_gone(&refused("calendar_access_not_found")));
    assert!(!is_gone(&refused("calendar_not_found")));
    assert!(is_not_allowed(&refused("caldav_not_allowed")));
    assert!(!is_not_allowed(&refused("conflict")));
  }
}
