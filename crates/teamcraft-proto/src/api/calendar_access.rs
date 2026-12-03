//! CalDAV access to server-readable calendars (docs/calendar.md §7): app passwords for CalDAV
//! tools (HTTP Basic on `/dav/`) and read-only subscribe links (`webcal`, a secret in the path).
//! An app password reaches every calendar the user shares with other apps (`ServerReadable`), also
//! ones shared later, or only chosen ones; a subscribe link one calendar. Each is shown once and
//! kept by the server as a hash only.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{CalendarAccessId, CalendarId, UnixMillis, WebhookSecretText};

/// Where CalDAV is served: the URL a tool is given is the server's origin plus this path.
pub const CALDAV_PATH: &str = "/dav/";
/// Where subscribe links are served: this path plus the link's secret.
pub const CALENDAR_SUBSCRIBE_PATH: &str = "/dav/subscribe/";
/// Default of `[limits] max_calendar_access_per_user`: app passwords and subscribe links one user
/// may hold together (admin console: Settings > Limits).
pub const DEFAULT_MAX_CALENDAR_ACCESS_PER_USER: u32 = 20;
/// Default of `[limits] max_calendars_per_access`: calendars one app password reaches.
pub const DEFAULT_MAX_CALENDARS_PER_ACCESS: u32 = 50;
/// Longest name of an app password or link, and of the name calendar apps show for a personal
/// calendar, in characters.
pub const MAX_CALENDAR_ACCESS_NAME_CHARS: usize = 100;

wire_enum! {
  /// What a token is.
  pub enum CalendarAccessKind {
    /// An app password: HTTP Basic with the username on `/dav/`.
    AppPassword => "app_password",
    /// A read-only subscribe link: the secret is in the URL.
    SubscribeLink => "subscribe_link",
  }
}

wire_enum! {
  /// What a token may do with its calendars.
  pub enum CalendarAccessMode {
    /// Read only: writes are refused.
    Read => "read",
    /// Read, create, change and delete events and tasks.
    ReadWrite => "read_write",
  }
}

wire_enum! {
  /// The instance rule for read-only subscribe links (docs/calendar.md §7.2, D5): a secret in a URL,
  /// so off unless an owner allows it in the signed policy. An app that doesn't know the value treats
  /// it as `forbidden`.
  #[derive(Default)]
  pub enum CalendarSubscribeLinkPolicy {
    /// No subscribe links; existing ones aren't served.
    #[default]
    Forbidden => "forbidden",
    /// Users may make subscribe links for their readable calendars.
    Allowed => "allowed",
  }
}

/// Which calendars a token reaches. Only calendars shared with other apps (`ServerReadable`) the
/// user may use right now, as far as the instance's `calendar_caldav` rule allows: one switched
/// back to encrypted, or one the user lost, just isn't there any more.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CalendarAccessReach {
  /// Every calendar the user shares with other apps, also those shared later: sharing another one
  /// needs no new password. An app password's default; it lives on while nothing is shared.
  #[default]
  AllShared,
  /// Only these calendars (a subscribe link's one). The token is gone once none of them is left.
  Selected { calendars: Vec<CalendarId> },
  /// A reach of a newer version.
  #[serde(other)]
  Unknown,
}

/// An app password or subscribe link, without its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarAccessResponse {
  pub id: CalendarAccessId,
  pub kind: CalendarAccessKind,
  pub name: String,
  pub mode: CalendarAccessMode,
  pub reach: CalendarAccessReach,
  pub created_at: UnixMillis,
  #[serde(rename = "last_used_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_used_at: Option<UnixMillis>,
}

/// `GET /api/v1/me/calendar-access`: the caller's app passwords and subscribe links, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListCalendarAccessResponse {
  pub tokens: Vec<CalendarAccessResponse>,
}

/// `POST /api/v1/me/calendar-access/app-passwords`: an app password for the calendars the caller
/// shares with other apps. With [`CalendarAccessReach::Selected`], every calendar named must be
/// `ServerReadable`, the caller's to use, and allowed by the instance's `calendar_caldav` rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateCalendarAppPasswordRequest {
  /// What the user calls it ("Thunderbird at home").
  pub name: String,
  pub mode: CalendarAccessMode,
  /// Every shared calendar unless the user chose some.
  #[serde(default)]
  pub reach: CalendarAccessReach,
}

/// `POST /api/v1/me/calendar-access/subscribe-links`: a read-only link to one readable calendar.
/// Refused unless the instance's `calendar_subscribe_links` rule allows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateCalendarSubscribeLinkRequest {
  pub name: String,
  pub calendar_id: CalendarId,
}

/// A new app password or subscribe link with its secret, shown once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreatedCalendarAccessResponse {
  pub access: CalendarAccessResponse,
  /// The app password, or the subscribe link's secret. Never shown again.
  pub secret: WebhookSecretText,
  /// The username for HTTP Basic (app passwords).
  pub username: String,
  /// The path to add to the server's origin: [`CALDAV_PATH`] for an app password, the link's path
  /// (with the secret) for a subscribe link. Apps show `webcal://` + host + path for a link.
  pub path: String,
}

impl CalendarAccessReach {
  /// The calendars chosen for it; empty for every shared calendar.
  pub fn selected(&self) -> &[CalendarId] {
    match self {
      Self::Selected { calendars } => calendars,
      Self::AllShared | Self::Unknown => &[],
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reach_on_the_wire() {
    assert_eq!(
      serde_json::to_string(&CalendarAccessReach::AllShared).unwrap(),
      r#"{"kind":"all_shared"}"#
    );
    let selected = CalendarAccessReach::Selected {
      calendars: vec!["7".parse().unwrap()],
    };
    assert_eq!(
      serde_json::to_string(&selected).unwrap(),
      r#"{"kind":"selected","calendars":["7"]}"#
    );
    assert_eq!(
      serde_json::from_str::<CalendarAccessReach>(r#"{"kind":"later"}"#).unwrap(),
      CalendarAccessReach::Unknown
    );
    // An app password asks for every shared calendar unless it says otherwise.
    let request: CreateCalendarAppPasswordRequest =
      serde_json::from_str(r#"{"name":"Laptop","mode":"read"}"#).unwrap();
    assert_eq!(request.reach, CalendarAccessReach::AllShared);
  }
}
