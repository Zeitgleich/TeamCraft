//! CalDAV access to server-readable calendars (docs/calendar.md §7): app passwords for CalDAV
//! tools (HTTP Basic on `/dav/`) and read-only subscribe links (`webcal`, a secret in the path).
//! A user makes them for their own calendars that are `ServerReadable`; each is shown once and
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
/// Longest name of an app password or link, and of a calendar's display name in it, in characters.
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

/// A calendar a token reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarAccessScope {
  pub calendar_id: CalendarId,
  /// The name CalDAV tools show for it. A personal calendar's name is sealed, so the app that makes
  /// the token passes the name it shows; without one the server names it by its kind.
  #[serde(rename = "display_name", default, skip_serializing_if = "Option::is_none")]
  pub maybe_display_name: Option<String>,
}

/// An app password or subscribe link, without its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalendarAccessResponse {
  pub id: CalendarAccessId,
  pub kind: CalendarAccessKind,
  pub name: String,
  pub mode: CalendarAccessMode,
  pub calendars: Vec<CalendarAccessScope>,
  pub created_at: UnixMillis,
  #[serde(rename = "last_used_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_used_at: Option<UnixMillis>,
}

/// `GET /api/v1/me/calendar-access`: the caller's app passwords and subscribe links, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListCalendarAccessResponse {
  pub tokens: Vec<CalendarAccessResponse>,
}

/// `POST /api/v1/me/calendar-access/app-passwords`: an app password for the caller's readable
/// calendars. Every calendar must be `ServerReadable`, the caller's to use, and allowed by the
/// instance's `calendar_caldav` rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateCalendarAppPasswordRequest {
  /// What the user calls it ("Thunderbird at home").
  pub name: String,
  pub mode: CalendarAccessMode,
  pub calendars: Vec<CalendarAccessScope>,
}

/// `POST /api/v1/me/calendar-access/subscribe-links`: a read-only link to one readable calendar.
/// Refused unless the instance's `calendar_subscribe_links` rule allows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateCalendarSubscribeLinkRequest {
  pub name: String,
  pub calendar: CalendarAccessScope,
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
