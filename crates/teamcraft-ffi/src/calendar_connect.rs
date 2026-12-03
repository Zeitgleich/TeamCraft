//! "Connect a calendar app" and "Find a time" for the phone apps (docs/calendar.md §6.3, §7.2):
//! the same plan, checks, addresses and day grid as desktop and web (`teamcraft_client_api::
//! calendar::{access, find_time}`). The app passwords themselves go to the server through
//! [`TeamCraft::api_request`] (`/me/calendar-access`); nothing here touches the network.

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::access::{
  ConnectCalendar, ConnectPlan, ConnectProblem, app_password_request, connect_addresses, connect_plan,
  subscribe_link_request, subscribe_url, with_notices_seen,
};
use teamcraft_client_api::calendar::find_time::{day_lookup, grid};
use teamcraft_client_api::calendar::screen::{parse_day, zone_or_utc};
use teamcraft_client_api::calendar::settings::CalendarSettings;
use teamcraft_proto::{CalendarAccessMode, CalendarId, UserFreeBusy, UserId};

use crate::TeamCraft;
use crate::bridge::{from_json, to_json};
use crate::engine::{parse_id, parse_ids};
use crate::error::TeamCraftError;

#[uniffi::export]
impl TeamCraft {
  /// The "Connect a calendar app" dialog (`ConnectPlan` JSON): every calendar of the user that
  /// isn't archived, or only `maybe_calendar_id` ("Use in another app…"), with where each stands
  /// under the verified policy (readable, encrypted and switched for the password when the user may,
  /// not allowed), which still need the one-time notice, and whether subscribe links are offered.
  /// The app shows the notices, sends [`calendar_settings_with_notices_seen`] and a
  /// `set_protection` command per calendar to switch, then makes the password once the plan reads
  /// every calendar as readable (the calendar mark moves).
  pub async fn calendar_connect_plan_json(
    &self,
    maybe_calendar_id: Option<String>,
  ) -> Result<String, TeamCraftError> {
    self
      .read(move |reads| {
        let maybe_only = maybe_calendar_id
          .as_deref()
          .map(parse_id::<CalendarId>)
          .transpose()?;
        let backend = reads.backend()?;
        to_json(&connect_plan(
          &backend.calendars(),
          &backend.calendar_access_rules(),
          &backend.personal_calendar_settings(),
          maybe_only,
        ))
      })
      .await
  }
}

/// The synced settings (`CalendarSettings` JSON) after the user confirmed the one-time notices of
/// `plan_json`, for a `set_settings` command: each calendar's notice is shown once.
#[uniffi::export]
pub fn calendar_settings_with_notices_seen(
  settings_json: String,
  plan_json: String,
) -> Result<String, TeamCraftError> {
  let settings: CalendarSettings = from_json(&settings_json)?;
  let plan: ConnectPlan = from_json(&plan_json)?;
  to_json(&with_notices_seen(&settings, &plan))
}

/// The body of `POST /me/calendar-access/app-passwords` for the calendars of `plan_json`
/// (a `ConnectPlan`), named `name`, read-only or not; `default_name` is the app's word for the
/// default calendar. Answers `{"request": …}` or `{"problems": ["name_missing", …]}` (each at its
/// field, in the form's order).
#[uniffi::export]
pub fn calendar_app_password_request_json(
  name: String,
  is_read_only: bool,
  plan_json: String,
  default_name: String,
) -> Result<String, TeamCraftError> {
  let plan: ConnectPlan = from_json(&plan_json)?;
  let mode = if is_read_only {
    CalendarAccessMode::Read
  } else {
    CalendarAccessMode::ReadWrite
  };
  to_json(&RequestAnswer::of(app_password_request(
    &name,
    mode,
    &plan,
    &default_name,
  )))
}

/// The body of `POST /me/calendar-access/subscribe-links` for one calendar (`ConnectCalendar`
/// JSON), as `{"request": …}` or `{"problems": […]}`.
#[uniffi::export]
pub fn calendar_subscribe_link_request_json(
  name: String,
  calendar_json: String,
  default_name: String,
) -> Result<String, TeamCraftError> {
  let calendar: ConnectCalendar = from_json(&calendar_json)?;
  to_json(&RequestAnswer::of(subscribe_link_request(
    &name,
    &calendar,
    &default_name,
  )))
}

/// The addresses to show once for a new app password (`ConnectAddresses` JSON): the server's
/// `origin` (`https://host`), the `path` and `username` the server answered, the user's ID and the
/// calendars (`["id", …]`) the password reaches.
#[uniffi::export]
pub fn calendar_connect_addresses_json(
  origin: String,
  path: String,
  username: String,
  user_id: String,
  calendar_ids: Vec<String>,
) -> Result<String, TeamCraftError> {
  let user = parse_id::<UserId>(&user_id)?;
  let calendars = parse_ids::<CalendarId>(&calendar_ids)?;
  to_json(&connect_addresses(&origin, &path, &username, user, &calendars))
}

/// A new subscribe link as calendar apps take it: `webcal://host/path`.
#[uniffi::export]
pub fn calendar_subscribe_url(origin: String, path: String) -> String {
  subscribe_url(&origin, &path)
}

/// "Find a time": the `FreeBusyLookup` JSON for `day` (`YYYY-MM-DD`) in `zone` (IANA; UTC when
/// unknown) and the people (`["id", …]`), for [`TeamCraft::free_busy_json`].
#[uniffi::export]
pub fn find_time_lookup_json(
  day: String,
  zone: String,
  user_ids: Vec<String>,
) -> Result<String, TeamCraftError> {
  let day = parse_day(&day).ok_or_else(|| TeamCraftError::InvalidInput(format!("not a day: {day}")))?;
  let users = parse_ids::<UserId>(&user_ids)?;
  to_json(&day_lookup(day, &zone_or_utc(Some(&zone)), users))
}

/// "Find a time": the day's grid (`FindTimeGrid` JSON) for the `users` of a `FreeBusyView` JSON
/// answer (`[UserFreeBusy]`), the user's settings (`CalendarSettings` JSON) and the entry's length.
#[uniffi::export]
pub fn find_time_grid_json(
  day: String,
  zone: String,
  users_json: String,
  settings_json: String,
  length_minutes: u32,
) -> Result<String, TeamCraftError> {
  let day = parse_day(&day).ok_or_else(|| TeamCraftError::InvalidInput(format!("not a day: {day}")))?;
  let users: Vec<UserFreeBusy> = from_json(&users_json)?;
  let settings: CalendarSettings = from_json(&settings_json)?;
  to_json(&grid(
    day,
    &zone_or_utc(Some(&zone)),
    &users,
    &settings,
    length_minutes,
  ))
}

/// A request body or why it can't be made.
#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum RequestAnswer<T> {
  Request(T),
  Problems(Vec<ConnectProblem>),
}

impl<T> RequestAnswer<T> {
  fn of(result: Result<T, Vec<ConnectProblem>>) -> Self {
    match result {
      Ok(request) => Self::Request(request),
      Err(problems) => Self::Problems(problems),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_plan_without_readable_calendars_names_the_problems() {
    let plan = r#"{"calendars":[],"is_caldav_forbidden":false,"allows_subscribe_links":false}"#;
    let answer =
      calendar_app_password_request_json(String::new(), false, plan.to_owned(), "Calendar".to_owned())
        .expect("json");
    assert_eq!(answer, r#"{"problems":["name_missing","no_calendars"]}"#);
  }

  #[test]
  fn a_day_lookup_and_its_grid() {
    let lookup =
      find_time_lookup_json("2026-12-07".to_owned(), "UTC".to_owned(), vec!["7".to_owned()]).expect("lookup");
    assert!(lookup.contains(r#""from_ms":1796601600000"#), "{lookup}");
    let grid = find_time_grid_json(
      "2026-12-07".to_owned(),
      "UTC".to_owned(),
      "[]".to_owned(),
      "{}".to_owned(),
      30,
    );
    assert!(grid.is_ok_and(|grid| grid.contains("free_starts")));
    assert!(find_time_lookup_json("soon".to_owned(), "UTC".to_owned(), Vec::new()).is_err());
  }
}
