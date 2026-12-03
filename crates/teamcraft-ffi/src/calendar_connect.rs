//! "Use in another app…", "Connect a calendar app" and "Find a time" for the phone apps
//! (docs/calendar.md §6.3, §7.2):
//! the same plan, checks, addresses and day grid as desktop and web (`teamcraft_client_api::
//! calendar::{access, find_time}`). The app passwords themselves go to the server through
//! [`TeamCraft::api_request`] (`/me/calendar-access`); nothing here touches the network.

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::access::{
  ConnectCalendar, ConnectPlan, ConnectProblem, app_password_request, connect_addresses, connect_plan,
  has_app_connection, shared_name, subscribe_link_request, subscribe_url, with_notices_seen,
};
use teamcraft_client_api::calendar::find_time::{day_lookup, grid};
use teamcraft_client_api::calendar::screen::{parse_day, zone_or_utc};
use teamcraft_client_api::calendar::settings::CalendarSettings;
use teamcraft_proto::{CalendarAccessMode, CalendarId, ListCalendarAccessResponse, UserFreeBusy, UserId};

use crate::TeamCraft;
use crate::bridge::{from_json, to_json};
use crate::engine::{parse_id, parse_ids};
use crate::error::TeamCraftError;

#[uniffi::export]
impl TeamCraft {
  /// Where the user's calendars stand for other apps (`ConnectPlan` JSON): every calendar that
  /// isn't archived, or only `maybe_calendar_id` ("Use in another app…"), with where each stands
  /// under the verified policy (shared, encrypted and shareable by the user, not allowed), which
  /// still need the one-time notice, and whether subscribe links are offered. "Use in another
  /// app…" shows the notice, sends [`calendar_settings_with_notices_seen`] and a `set_protection`
  /// command with [`calendar_shared_name`], and waits until the plan reads the calendar as shared
  /// (the calendar mark moves); then it confirms when [`calendar_has_app_connection`], otherwise it
  /// goes on to "Connect a calendar app".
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

/// The body of `POST /me/calendar-access/app-passwords` named `name`, read-only or not: for every
/// shared calendar (`only_calendar_ids` absent, the default), or only the chosen ones, each shared
/// in `plan_json` (a `ConnectPlan`). Answers `{"request": …}` or `{"problems": ["name_missing", …]}`
/// (each at its field, in the form's order).
#[uniffi::export]
pub fn calendar_app_password_request_json(
  name: String,
  is_read_only: bool,
  only_calendar_ids: Option<Vec<String>>,
  plan_json: String,
) -> Result<String, TeamCraftError> {
  let plan: ConnectPlan = from_json(&plan_json)?;
  let mode = if is_read_only {
    CalendarAccessMode::Read
  } else {
    CalendarAccessMode::ReadWrite
  };
  let maybe_only = only_calendar_ids
    .as_deref()
    .map(parse_ids::<CalendarId>)
    .transpose()?;
  to_json(&RequestAnswer::of(app_password_request(
    &name,
    mode,
    maybe_only.as_deref(),
    &plan,
  )))
}

/// The body of `POST /me/calendar-access/subscribe-links` for one shared calendar
/// (`ConnectCalendar` JSON), as `{"request": …}` or `{"problems": […]}`.
#[uniffi::export]
pub fn calendar_subscribe_link_request_json(
  name: String,
  calendar_json: String,
) -> Result<String, TeamCraftError> {
  let calendar: ConnectCalendar = from_json(&calendar_json)?;
  to_json(&RequestAnswer::of(subscribe_link_request(&name, &calendar)))
}

/// The `shared_name` of a `set_protection` command sharing a calendar (`ConnectCalendar` JSON):
/// the plain name calendar apps show for a personal calendar, `default_name` for the default one;
/// `None` for team calendars (their names are plain).
#[uniffi::export]
pub fn calendar_shared_name(
  calendar_json: String,
  default_name: String,
) -> Result<Option<String>, TeamCraftError> {
  let calendar: ConnectCalendar = from_json(&calendar_json)?;
  Ok(shared_name(&calendar, &default_name))
}

/// Whether the user has an app connection for every shared calendar (`ListCalendarAccessResponse`
/// JSON of `GET /me/calendar-access`): then "Use in another app…" only confirms that the calendar
/// appears in the connected apps; otherwise it goes on to "Connect a calendar app".
#[uniffi::export]
pub fn calendar_has_app_connection(list_json: String) -> Result<bool, TeamCraftError> {
  let list: ListCalendarAccessResponse = from_json(&list_json)?;
  Ok(has_app_connection(&list.tokens))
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
  fn a_plan_without_shared_calendars_names_the_problems() {
    let plan = r#"{"calendars":[],"is_caldav_forbidden":false,"allows_subscribe_links":false}"#;
    let answer = calendar_app_password_request_json(String::new(), false, Some(Vec::new()), plan.to_owned())
      .expect("json");
    assert_eq!(answer, r#"{"problems":["name_missing","no_calendars"]}"#);
    // Every shared calendar: also with none shared yet.
    let answer =
      calendar_app_password_request_json("Laptop".to_owned(), true, None, plan.to_owned()).expect("json");
    assert_eq!(
      answer,
      r#"{"request":{"name":"Laptop","mode":"read","reach":{"kind":"all_shared"}}}"#
    );
  }

  #[test]
  fn a_connection_is_one_for_every_shared_calendar() {
    let list = r#"{"tokens":[{"id":"1","kind":"app_password","name":"Phone","mode":"read",
      "reach":{"kind":"selected","calendars":["5"]},"created_at":0}]}"#;
    assert_eq!(calendar_has_app_connection(list.to_owned()).ok(), Some(false));
    let list = list.replace(
      r#"{"kind":"selected","calendars":["5"]}"#,
      r#"{"kind":"all_shared"}"#,
    );
    assert_eq!(calendar_has_app_connection(list).ok(), Some(true));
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
