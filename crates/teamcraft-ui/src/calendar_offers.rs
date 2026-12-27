//! Calendars colleagues offer to everyone in the team (docs/calendar.md §5.4): the REST calls of
//! "Add shared calendar". Adding one only asks for it; the owner's devices give the access, and the
//! calendar then comes with the others through the core.

use leptos::prelude::*;
use teamcraft_proto::{CalendarId, ListCalendarOffersResponse};

use crate::auth::ApiMethod;
use crate::rest::{RestClient, RestError};

/// The calls, provided as context after sign-in.
#[derive(Clone, Copy)]
pub struct CalendarOffersHub {
  client: StoredValue<RestClient, LocalStorage>,
}

impl CalendarOffersHub {
  pub fn new(client: RestClient) -> Self {
    Self {
      client: StoredValue::new_local(client),
    }
  }

  /// One page of the offers, by their owners' names.
  pub async fn list(&self, maybe_after: Option<CalendarId>) -> Result<ListCalendarOffersResponse, RestError> {
    self.client.get_value().get(&offers_path(maybe_after)).await
  }

  pub async fn request(&self, calendar: CalendarId) -> Result<(), RestError> {
    self.send(ApiMethod::Put, calendar).await
  }

  /// Takes the request back; without one it is no error.
  pub async fn cancel(&self, calendar: CalendarId) -> Result<(), RestError> {
    self.send(ApiMethod::Delete, calendar).await
  }

  async fn send(&self, method: ApiMethod, calendar: CalendarId) -> Result<(), RestError> {
    let path = format!("/api/v1/calendars/{calendar}/share-request");
    self.client.get_value().send(method, &path, None).await
  }
}

/// The hub of the signed-in app, if there is one (not for meeting guests).
pub fn use_calendar_offers() -> Option<CalendarOffersHub> {
  use_context::<CalendarOffersHub>()
}

fn offers_path(maybe_after: Option<CalendarId>) -> String {
  match maybe_after {
    Some(after) => format!("/api/v1/calendar-offers?after={after}"),
    None => "/api/v1/calendar-offers".to_owned(),
  }
}
