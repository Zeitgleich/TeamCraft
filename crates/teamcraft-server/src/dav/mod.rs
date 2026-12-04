//! CalDAV (RFC 4791) for server-readable calendars (docs/calendar.md §7), under `/dav/` with
//! `/.well-known/caldav` discovery (RFC 6764). Tools sign in with an app password (HTTP Basic); a
//! read-only subscribe link is a secret in the path (`/dav/subscribe/<secret>`).
//!
//! | Path                                   | What                                          |
//! |----------------------------------------|-----------------------------------------------|
//! | `/dav/`                                | Context path: names the principal             |
//! | `/dav/principals/<user>/`              | The principal, with its calendar home         |
//! | `/dav/calendars/<user>/`               | The calendar home: the token's calendars      |
//! | `/dav/calendars/<user>/<calendar>/`    | A calendar collection                         |
//! | `/dav/calendars/<user>/<calendar>/<n>` | A calendar object resource (one `UID`)        |
//! | `/dav/subscribe/<secret>`              | A subscribe link: the whole calendar, `GET`   |
//!
//! Served: `OPTIONS`, `PROPFIND` (depth 0 and 1), `REPORT` (`calendar-query`, `calendar-multiget`,
//! `sync-collection`, `free-busy-query`), `GET`/`HEAD`, `PUT`, `DELETE`. `PROPPATCH` is refused
//! property by property; `MKCALENDAR`, ACLs and scheduling (RFC 6638) are not offered.

pub mod ical;
mod multistatus;
mod props;
pub mod request;
pub mod xml;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::header::{
  ALLOW, AUTHORIZATION, CONTENT_TYPE, ETAG, IF_MATCH, IF_NONE_MATCH, LOCATION, WWW_AUTHENTICATE,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use jiff::Timestamp;
use teamcraft_proto::CalendarId;
use tracing::{debug, warn};

use self::multistatus::Multistatus;
use self::props::{Resource, prop_response};
use self::request::{Propfind, Report, RequestError};
use crate::error::ApiError;
use crate::services::caldav::{self, DavCalendar, DavCaller, DavCondition, DavError, Preconditions};
use crate::state::AppState;

/// The context path (RFC 6764 §5).
pub const DAV_ROOT: &str = "/dav/";
const WELL_KNOWN: &str = "/.well-known/caldav";
const SUBSCRIBE_SEGMENT: &str = "subscribe";
const REALM: &str = "Basic realm=\"TeamCraft CalDAV\", charset=\"UTF-8\"";
const ALLOWED_METHODS: &str = "OPTIONS, GET, HEAD, PUT, DELETE, PROPFIND, PROPPATCH, REPORT";
/// Longest resource name (path segment) a tool may give an object.
const MAX_NAME_BYTES: usize = 255;
const CALENDAR_CONTENT_TYPE: &str = "text/calendar; charset=utf-8";
const XML_CONTENT_TYPE: &str = "application/xml; charset=utf-8";

/// A 401 that only asks for credentials (the request carried none): not a failed sign-in, so the
/// limiter of failed authentications (`security.rs`) doesn't count it. Tools ask without first.
#[derive(Debug, Clone, Copy)]
pub struct DavChallenge;

/// What a path names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
  Root,
  Principal(String),
  Home(String),
  Calendar(String, CalendarId),
  Object(String, CalendarId, String),
  Subscribe(String),
}

/// The routes: discovery and everything under the context path, outside the OpenAPI document.
pub fn routes() -> Router<AppState> {
  Router::new()
    .route(WELL_KNOWN, any(well_known))
    .route("/dav", any(serve))
    .route(DAV_ROOT, any(serve))
    .route("/dav/{*rest}", any(serve))
}

/// RFC 6764 §5: the well-known URI redirects to the context path.
async fn well_known() -> Response {
  (
    StatusCode::MOVED_PERMANENTLY,
    [(LOCATION, HeaderValue::from_static(DAV_ROOT))],
  )
    .into_response()
}

async fn serve(State(state): State<AppState>, request: Request) -> Response {
  let method = request.method().clone();
  let Some(target) = parse_target(request.uri().path()) else {
    return status(StatusCode::NOT_FOUND);
  };
  if method == Method::OPTIONS {
    return options();
  }
  let headers = request.headers().clone();
  let outcome = match target {
    Target::Subscribe(secret) => subscribe(&state, &method, &secret).await,
    target => authenticated(&state, &method, &headers, target, request.into_body()).await,
  };
  outcome.unwrap_or_else(|error| error_response(&error))
}

async fn authenticated(
  state: &AppState,
  method: &Method,
  headers: &HeaderMap,
  target: Target,
  body: Body,
) -> Result<Response, DavError> {
  let Some((username, password)) = basic_credentials(headers) else {
    return Ok(challenge(false));
  };
  let Some(caller) = caldav::authenticate(state, &username, &password).await? else {
    return Ok(challenge(true));
  };
  caldav::ensure_served(state)?;
  if let Target::Principal(user) | Target::Home(user) | Target::Calendar(user, _) | Target::Object(user, ..) =
    &target
    && *user != caller.user.id.to_string()
  {
    return Err(DavError::NotFound);
  }
  let max_body = match method.as_str() {
    "PUT" => caldav::MAX_PUT_BYTES,
    "REPORT" => request::MAX_REPORT_BODY_BYTES,
    _ => request::MAX_PROPFIND_BODY_BYTES,
  };
  let body = to_bytes(body, max_body).await.map_err(|_| DavError::TooLarge)?;
  match (method.as_str(), &target) {
    ("PROPFIND", _) => propfind(state, &caller, &target, headers, &body).await,
    ("PROPPATCH", _) => proppatch(&target, &body),
    ("REPORT", Target::Calendar(_, id)) => report(state, &caller, &target, *id, &body).await,
    ("REPORT", _) => Err(DavError::Precondition(DavCondition::SupportedReport)),
    ("GET" | "HEAD", Target::Object(_, id, name)) => {
      get(state, &caller, *id, name, method == Method::HEAD).await
    },
    ("PUT", Target::Object(_, id, name)) => put(state, &caller, *id, name, headers, &body).await,
    ("DELETE", Target::Object(_, id, name)) => {
      let calendar = caldav::calendar(state, &caller, *id).await?;
      caldav::delete_resource(state, &caller, &calendar, name, &preconditions(headers)).await?;
      Ok(status(StatusCode::NO_CONTENT))
    },
    _ => Ok(method_not_allowed()),
  }
}

async fn propfind(
  state: &AppState,
  caller: &DavCaller,
  target: &Target,
  headers: &HeaderMap,
  body: &[u8],
) -> Result<Response, DavError> {
  let props = Propfind::parse(body).map_err(request_error)?;
  let is_deep = match headers.get("depth").and_then(|value| value.to_str().ok()) {
    Some("0") => false,
    // RFC 4918 §9.1: no Depth means infinity; this server answers infinity as depth 1.
    Some("1") | Some("infinity") | None => true,
    Some(_) => return Err(DavError::BadRequest("invalid Depth".into())),
  };
  let user = caller.user.id.to_string();
  let mut resources = Vec::new();
  match target {
    Target::Root => resources.push(Resource::Root),
    Target::Principal(_) => resources.push(Resource::Principal),
    Target::Home(_) => {
      resources.push(Resource::Home);
      if is_deep {
        for calendar in caldav::calendars(state, caller).await? {
          resources.push(Resource::Calendar(Box::new(calendar)));
        }
      }
    },
    Target::Calendar(_, id) => {
      let calendar = caldav::calendar(state, caller, *id).await?;
      let objects = if is_deep {
        caldav::all_resources(state, &calendar.calendar).await?
      } else {
        Vec::new()
      };
      let collection = Box::new(calendar);
      for object in objects {
        resources.push(Resource::Object(collection.clone(), Box::new(object)));
      }
      resources.insert(0, Resource::Calendar(collection));
    },
    Target::Object(_, id, name) => {
      let calendar = caldav::calendar(state, caller, *id).await?;
      let object = caldav::resource_named(state, &calendar.calendar, name)
        .await?
        .ok_or(DavError::NotFound)?;
      resources.push(Resource::Object(Box::new(calendar), Box::new(object)));
    },
    Target::Subscribe(_) => return Err(DavError::NotFound),
  }
  let now = Timestamp::now();
  let mut answer = Multistatus::new();
  for resource in &resources {
    answer.push(&prop_response(resource, &user, &props, now));
  }
  Ok(answer.into_response())
}

/// Properties are the app's to change (names, colours): every one is refused (RFC 4918 §9.2).
fn proppatch(target: &Target, body: &[u8]) -> Result<Response, DavError> {
  let names = request::proppatch_names(body).map_err(request_error)?;
  let mut answer = Multistatus::new();
  answer.push_forbidden_props(&href_of(target), &names);
  Ok(answer.into_response())
}

async fn report(
  state: &AppState,
  caller: &DavCaller,
  target: &Target,
  id: CalendarId,
  body: &[u8],
) -> Result<Response, DavError> {
  let calendar = caldav::calendar(state, caller, id).await?;
  let report = Report::parse(body).map_err(request_error)?;
  let user = caller.user.id.to_string();
  let now = Timestamp::now();
  let collection = Box::new(calendar);
  let mut answer = Multistatus::new();
  match report {
    Report::CalendarQuery { props, filter } => {
      for object in caldav::all_resources(state, &collection.calendar).await? {
        let parts: Vec<&str> = object.parts.iter().map(String::as_str).collect();
        if ical::matches(&parts, filter.maybe_component, filter.maybe_range.as_ref()) {
          let resource = Resource::Object(collection.clone(), Box::new(object));
          answer.push(&prop_response(&resource, &user, &props, now));
        }
      }
    },
    Report::CalendarMultiget { props, hrefs } => {
      for href in hrefs {
        let maybe_name = match parse_target(&href_path(&href)) {
          Some(Target::Object(owner, calendar_id, name)) if owner == user && calendar_id == id => Some(name),
          _ => None,
        };
        let maybe_object = match &maybe_name {
          Some(name) => caldav::resource_named(state, &collection.calendar, name).await?,
          None => None,
        };
        match maybe_object {
          Some(object) => {
            let resource = Resource::Object(collection.clone(), Box::new(object));
            answer.push(&prop_response(&resource, &user, &props, now));
          },
          None => answer.push_status(&href, StatusCode::NOT_FOUND),
        }
      }
    },
    Report::SyncCollection {
      token,
      props,
      maybe_limit,
    } => {
      let maybe_since = if token.is_empty() {
        None
      } else {
        Some(
          caldav::parse_sync_token_uri(&token).ok_or(DavError::Precondition(DavCondition::ValidSyncToken))?,
        )
      };
      let sync = caldav::sync(state, &collection.calendar, maybe_since, maybe_limit).await?;
      for object in sync.changed {
        let resource = Resource::Object(collection.clone(), Box::new(object));
        answer.push(&prop_response(&resource, &user, &props, now));
      }
      let base = href_of(target);
      for name in sync.removed {
        answer.push_status(
          &format!("{base}{}", props::encode_segment(&name)),
          StatusCode::NOT_FOUND,
        );
      }
      if sync.is_truncated {
        answer.push_status(&base, StatusCode::INSUFFICIENT_STORAGE);
      }
      answer.set_sync_token(&caldav::sync_token_uri(sync.position));
    },
    Report::FreeBusyQuery { range } => {
      let periods = caldav::busy_periods(state, &collection.calendar, &range).await?;
      let text = ical::free_busy_calendar(&periods, &range, now);
      return Ok(calendar_response(StatusCode::OK, text, None, false));
    },
  }
  Ok(answer.into_response())
}

async fn get(
  state: &AppState,
  caller: &DavCaller,
  id: CalendarId,
  name: &str,
  is_head: bool,
) -> Result<Response, DavError> {
  let calendar = caldav::calendar(state, caller, id).await?;
  let object = caldav::resource_named(state, &calendar.calendar, name)
    .await?
    .ok_or(DavError::NotFound)?;
  let parts: Vec<&str> = object.parts.iter().map(String::as_str).collect();
  let text = ical::assemble(&parts, Timestamp::now());
  Ok(calendar_response(
    StatusCode::OK,
    text,
    Some(&object.etag),
    is_head,
  ))
}

async fn put(
  state: &AppState,
  caller: &DavCaller,
  id: CalendarId,
  name: &str,
  headers: &HeaderMap,
  body: &[u8],
) -> Result<Response, DavError> {
  let calendar: DavCalendar = caldav::calendar(state, caller, id).await?;
  let text =
    std::str::from_utf8(body).map_err(|_| DavError::Precondition(DavCondition::ValidCalendarData))?;
  let outcome = caldav::put_resource(state, caller, &calendar, name, text, &preconditions(headers)).await?;
  let code = if outcome.is_created {
    StatusCode::CREATED
  } else {
    StatusCode::NO_CONTENT
  };
  let mut response = status(code);
  if let Ok(value) = HeaderValue::from_str(&outcome.etag) {
    response.headers_mut().insert(ETAG, value);
  }
  Ok(response)
}

/// A subscribe link: the whole calendar, read-only, no other method.
async fn subscribe(state: &AppState, method: &Method, secret: &str) -> Result<Response, DavError> {
  if *method != Method::GET && *method != Method::HEAD {
    return Ok(method_not_allowed());
  }
  let Some(caller) = caldav::subscriber(state, secret).await? else {
    return Err(DavError::NotFound);
  };
  caldav::ensure_served(state)?;
  let Some(calendar_id) = caller.access.reach.selected().first().copied() else {
    return Err(DavError::NotFound);
  };
  let calendar = caldav::calendar(state, &caller, calendar_id).await?;
  let text = caldav::whole_calendar(state, &calendar.calendar, Timestamp::now()).await?;
  Ok(calendar_response(
    StatusCode::OK,
    text,
    None,
    *method == Method::HEAD,
  ))
}

fn parse_target(path: &str) -> Option<Target> {
  if path == "/dav" || path == DAV_ROOT {
    return Some(Target::Root);
  }
  let rest = path.strip_prefix(DAV_ROOT)?;
  let is_collection = rest.ends_with('/');
  let segments: Vec<String> = rest
    .split('/')
    .filter(|segment| !segment.is_empty())
    .map(decode_segment)
    .collect::<Option<_>>()?;
  let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
  match segments.as_slice() {
    ["principals", user] => Some(Target::Principal(user_segment(user)?)),
    ["calendars", user] => Some(Target::Home(user_segment(user)?)),
    ["calendars", user, calendar] => Some(Target::Calendar(user_segment(user)?, calendar.parse().ok()?)),
    ["calendars", user, calendar, name] if !is_collection && is_object_name(name) => Some(Target::Object(
      user_segment(user)?,
      calendar.parse().ok()?,
      (*name).to_owned(),
    )),
    [segment, secret] if *segment == SUBSCRIBE_SEGMENT => Some(Target::Subscribe((*secret).to_owned())),
    _ => None,
  }
}

/// A user segment: the account's ID (digits only).
fn user_segment(segment: &str) -> Option<String> {
  (!segment.is_empty() && segment.len() <= 20 && segment.bytes().all(|byte| byte.is_ascii_digit()))
    .then(|| segment.to_owned())
}

/// A name a tool may give an object: printable, no path syntax, at most [`MAX_NAME_BYTES`].
fn is_object_name(name: &str) -> bool {
  !name.is_empty()
    && name.len() <= MAX_NAME_BYTES
    && name != "."
    && name != ".."
    && !name
      .chars()
      .any(|character| character.is_control() || character == '/' || character == '\\')
}

/// A percent-decoded path segment; `None` for invalid escapes or UTF-8.
fn decode_segment(segment: &str) -> Option<String> {
  let bytes = segment.as_bytes();
  let mut decoded = Vec::with_capacity(bytes.len());
  let mut index = 0;
  while index < bytes.len() {
    if bytes[index] == b'%' {
      let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
      decoded.push(u8::from_str_radix(hex, 16).ok()?);
      index += 3;
    } else {
      decoded.push(bytes[index]);
      index += 1;
    }
  }
  String::from_utf8(decoded).ok()
}

/// The path of an href: absolute URLs lose scheme and host.
fn href_path(href: &str) -> String {
  match href.split_once("://") {
    Some((_, rest)) => rest
      .find('/')
      .map_or_else(|| "/".to_owned(), |slash| rest[slash..].to_owned()),
    None => href.to_owned(),
  }
}

fn href_of(target: &Target) -> String {
  match target {
    Target::Root => DAV_ROOT.to_owned(),
    Target::Principal(user) => props::principal_href(user),
    Target::Home(user) => props::home_href(user),
    Target::Calendar(user, id) => props::calendar_href(user, *id),
    Target::Object(user, id, name) => format!(
      "{}{}",
      props::calendar_href(user, *id),
      props::encode_segment(name)
    ),
    Target::Subscribe(_) => format!("{DAV_ROOT}{SUBSCRIBE_SEGMENT}/"),
  }
}

fn basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
  let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
  let (scheme, encoded) = value.split_once(' ')?;
  if !scheme.eq_ignore_ascii_case("basic") {
    return None;
  }
  let decoded = STANDARD.decode(encoded.trim()).ok()?;
  let text = String::from_utf8(decoded).ok()?;
  let (username, password) = text.split_once(':')?;
  Some((username.to_owned(), password.to_owned()))
}

fn preconditions(headers: &HeaderMap) -> Preconditions {
  let maybe_if_match = headers
    .get(IF_MATCH)
    .and_then(|value| value.to_str().ok())
    .map(|value| {
      value
        .split(',')
        .map(|tag| tag.trim().trim_start_matches("W/").to_owned())
        .filter(|tag| !tag.is_empty())
        .collect()
    });
  let is_create_only = headers
    .get(IF_NONE_MATCH)
    .and_then(|value| value.to_str().ok())
    .is_some_and(|value| value.trim() == "*");
  Preconditions {
    maybe_if_match,
    is_create_only,
  }
}

/// 401 asking for an app password. `has_failed`: credentials came and were wrong, which the limiter
/// of failed authentications counts per client address.
fn challenge(has_failed: bool) -> Response {
  let mut response = (
    StatusCode::UNAUTHORIZED,
    [(WWW_AUTHENTICATE, HeaderValue::from_static(REALM))],
  )
    .into_response();
  if !has_failed {
    response.extensions_mut().insert(DavChallenge);
  }
  response
}

fn options() -> Response {
  let mut response = status(StatusCode::OK);
  let headers = response.headers_mut();
  headers.insert("dav", HeaderValue::from_static("1, 3, calendar-access"));
  headers.insert(ALLOW, HeaderValue::from_static(ALLOWED_METHODS));
  response
}

fn method_not_allowed() -> Response {
  let mut response = status(StatusCode::METHOD_NOT_ALLOWED);
  response
    .headers_mut()
    .insert(ALLOW, HeaderValue::from_static(ALLOWED_METHODS));
  response
}

fn status(code: StatusCode) -> Response {
  code.into_response()
}

fn calendar_response(code: StatusCode, text: String, maybe_etag: Option<&str>, is_head: bool) -> Response {
  let length = text.len();
  let mut response = if is_head {
    (code, Body::empty()).into_response()
  } else {
    (code, text).into_response()
  };
  let headers = response.headers_mut();
  headers.insert(CONTENT_TYPE, HeaderValue::from_static(CALENDAR_CONTENT_TYPE));
  if is_head && let Ok(value) = HeaderValue::from_str(&length.to_string()) {
    headers.insert(axum::http::header::CONTENT_LENGTH, value);
  }
  if let Some(etag) = maybe_etag
    && let Ok(value) = HeaderValue::from_str(etag)
  {
    headers.insert(ETAG, value);
  }
  response
}

fn request_error(error: RequestError) -> DavError {
  match error {
    RequestError::Xml(xml::XmlError::TooLarge { .. }) => DavError::TooLarge,
    RequestError::Xml(error) => DavError::BadRequest(error.to_string()),
    RequestError::Bad(reason) => DavError::BadRequest(reason.to_owned()),
    RequestError::Unsupported("report") => DavError::Precondition(DavCondition::SupportedReport),
    RequestError::Unsupported(_) => DavError::Precondition(DavCondition::SupportedFilter),
  }
}

fn error_response(error: &DavError) -> Response {
  match error {
    DavError::NotFound => status(StatusCode::NOT_FOUND),
    DavError::Forbidden(reason) => {
      debug!(reason, "CalDAV request refused");
      status(StatusCode::FORBIDDEN)
    },
    DavError::Precondition(condition) => condition_response(condition),
    DavError::PreconditionFailed => status(StatusCode::PRECONDITION_FAILED),
    DavError::Conflict(_) => status(StatusCode::CONFLICT),
    DavError::BadRequest(reason) => {
      debug!(reason = %reason, "malformed CalDAV request");
      status(StatusCode::BAD_REQUEST)
    },
    DavError::TooLarge => status(StatusCode::PAYLOAD_TOO_LARGE),
    DavError::InsufficientStorage => status(StatusCode::INSUFFICIENT_STORAGE),
    DavError::Api(ApiError::RateLimited { .. }) => {
      ApiError::RateLimited { retry_after_secs: 1 }.into_response()
    },
    DavError::Api(error) => {
      warn!(%error, "CalDAV request failed");
      status(StatusCode::INTERNAL_SERVER_ERROR)
    },
  }
}

/// 403 (or 409) with the condition named in a `DAV:error` body (RFC 4918 §16).
fn condition_response(condition: &DavCondition) -> Response {
  let (code, element) = match condition {
    DavCondition::ValidCalendarData => (
      StatusCode::FORBIDDEN,
      xml::element(xml::NS_CALDAV, "valid-calendar-data", None),
    ),
    DavCondition::ValidCalendarObjectResource => (
      StatusCode::FORBIDDEN,
      xml::element(xml::NS_CALDAV, "valid-calendar-object-resource", None),
    ),
    DavCondition::SupportedCalendarComponent => (
      StatusCode::FORBIDDEN,
      xml::element(xml::NS_CALDAV, "supported-calendar-component", None),
    ),
    DavCondition::MaxResourceSize => (
      StatusCode::FORBIDDEN,
      xml::element(xml::NS_CALDAV, "max-resource-size", None),
    ),
    DavCondition::NoUidConflict(name) => (
      StatusCode::CONFLICT,
      xml::element(
        xml::NS_CALDAV,
        "no-uid-conflict",
        Some(&format!(
          "<d:href>{}</d:href>",
          xml::escape(&props::encode_segment(name))
        )),
      ),
    ),
    DavCondition::ValidSyncToken => (
      StatusCode::FORBIDDEN,
      xml::element(xml::NS_DAV, "valid-sync-token", None),
    ),
    DavCondition::SupportedFilter => (
      StatusCode::FORBIDDEN,
      xml::element(xml::NS_CALDAV, "supported-filter", None),
    ),
    DavCondition::SupportedReport => (
      StatusCode::FORBIDDEN,
      xml::element(xml::NS_DAV, "supported-report", None),
    ),
    DavCondition::NeedPrivileges => (
      StatusCode::FORBIDDEN,
      xml::element(xml::NS_DAV, "need-privileges", None),
    ),
  };
  let body = format!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<d:error{}>{element}</d:error>",
    xml::root_namespaces()
  );
  (
    code,
    [(CONTENT_TYPE, HeaderValue::from_static(XML_CONTENT_TYPE))],
    body,
  )
    .into_response()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn paths_name_their_targets() {
    assert_eq!(parse_target("/dav/"), Some(Target::Root));
    assert_eq!(parse_target("/dav"), Some(Target::Root));
    assert_eq!(
      parse_target("/dav/principals/42/"),
      Some(Target::Principal("42".into()))
    );
    assert_eq!(parse_target("/dav/calendars/42"), Some(Target::Home("42".into())));
    assert_eq!(
      parse_target("/dav/calendars/42/7/"),
      Some(Target::Calendar("42".into(), "7".parse().unwrap()))
    );
    assert_eq!(
      parse_target("/dav/calendars/42/7/a%40b.ics"),
      Some(Target::Object(
        "42".into(),
        "7".parse().unwrap(),
        "a@b.ics".into()
      ))
    );
    assert_eq!(
      parse_target("/dav/subscribe/tcs_x"),
      Some(Target::Subscribe("tcs_x".into()))
    );
    for path in [
      "/dav/calendars/abc/",
      "/dav/calendars/42/x/",
      "/dav/calendars/42/7/a.ics/",
      "/dav/calendars/42/7/..",
      "/dav/calendars/42/7/a%2",
      "/dav/calendars/42/7/a%ff.ics",
      "/dav/calendars/42/7/a%2Fb",
      "/dav/other",
      "/davx/",
    ] {
      assert_eq!(parse_target(path), None, "{path}");
    }
  }

  #[test]
  fn basic_credentials_are_read_and_bearer_is_not() {
    let mut headers = HeaderMap::new();
    headers.insert(
      AUTHORIZATION,
      HeaderValue::from_str(&format!("Basic {}", STANDARD.encode("alice:tcd_secret:x"))).unwrap(),
    );
    assert_eq!(
      basic_credentials(&headers),
      Some(("alice".into(), "tcd_secret:x".into()))
    );
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer abc"));
    assert_eq!(basic_credentials(&headers), None);
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Basic !!!"));
    assert_eq!(basic_credentials(&headers), None);
  }

  #[test]
  fn preconditions_are_read_from_headers() {
    let mut headers = HeaderMap::new();
    headers.insert(IF_MATCH, HeaderValue::from_static("\"3\", W/\"4\""));
    headers.insert(IF_NONE_MATCH, HeaderValue::from_static("*"));
    let read = preconditions(&headers);
    assert_eq!(read.maybe_if_match, Some(vec!["\"3\"".into(), "\"4\"".into()]));
    assert!(read.is_create_only);
  }

  #[test]
  fn hrefs_lose_scheme_and_host() {
    assert_eq!(href_path("https://cal.example.com/dav/x"), "/dav/x");
    assert_eq!(href_path("/dav/x"), "/dav/x");
  }
}
