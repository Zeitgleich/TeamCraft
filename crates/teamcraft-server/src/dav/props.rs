//! The live properties of each kind of resource (RFC 4918 §15, RFC 4791 §5.2, §6.2, RFC 5397,
//! RFC 6578 §4, and the `getctag` / `calendar-color` extensions tools read). None can be changed.

use jiff::Timestamp;
use teamcraft_proto::{CalendarAccessMode, CalendarDetails, CalendarEntryKind, CalendarId};

use super::DAV_ROOT;
use super::ical;
use super::multistatus::PropResponse;
use super::request::{PropName, Propfind};
use super::xml::{self, NS_APPLE_ICAL, NS_CALDAV, NS_CALENDARSERVER, NS_DAV};
use crate::services::caldav::{self, DavCalendar, DavResource, MAX_PUT_BYTES};

/// Name of the context path's collection.
const ROOT_NAME: &str = "TeamCraft";
/// Name of the calendar home.
const HOME_NAME: &str = "Calendars";

/// A resource a `PROPFIND` or `REPORT` describes.
#[derive(Debug, Clone)]
pub enum Resource {
  Root,
  Principal,
  Home,
  Calendar(Box<DavCalendar>),
  Object(Box<DavCalendar>, Box<DavResource>),
}

/// The properties `props` asks for (`calendar-data` only when named: `allprop` never includes it).
pub fn prop_response(resource: &Resource, user: &str, props: &Propfind, now: Timestamp) -> PropResponse {
  let mut response = PropResponse {
    href: href(resource, user),
    ..PropResponse::default()
  };
  let names: Vec<PropName> = match props {
    Propfind::Prop(names) => names.clone(),
    Propfind::AllProp | Propfind::PropName => all_names(resource),
  };
  for name in names {
    if matches!(props, Propfind::PropName) {
      response.found.push((name, String::new()));
      continue;
    }
    match value(resource, user, &name, now) {
      Some(value) => response.found.push((name, value)),
      None => response.missing.push(name),
    }
  }
  response
}

pub fn principal_href(user: &str) -> String {
  format!("{DAV_ROOT}principals/{user}/")
}

pub fn home_href(user: &str) -> String {
  format!("{DAV_ROOT}calendars/{user}/")
}

pub fn calendar_href(user: &str, id: CalendarId) -> String {
  format!("{}{id}/", home_href(user))
}

/// A path segment with everything but unreserved characters (RFC 3986 §2.3) percent-encoded.
pub fn encode_segment(segment: &str) -> String {
  let mut encoded = String::with_capacity(segment.len());
  for byte in segment.bytes() {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
      encoded.push(char::from(byte));
    } else {
      encoded.push_str(&format!("%{byte:02X}"));
    }
  }
  encoded
}

fn href(resource: &Resource, user: &str) -> String {
  match resource {
    Resource::Root => DAV_ROOT.to_owned(),
    Resource::Principal => principal_href(user),
    Resource::Home => home_href(user),
    Resource::Calendar(calendar) => calendar_href(user, calendar.calendar.id),
    Resource::Object(calendar, object) => format!(
      "{}{}",
      calendar_href(user, calendar.calendar.id),
      encode_segment(&object.name)
    ),
  }
}

/// What `allprop` and `propname` list for the resource.
fn all_names(resource: &Resource) -> Vec<PropName> {
  let names: &[(&str, &str)] = match resource {
    Resource::Root => &[
      (NS_DAV, "resourcetype"),
      (NS_DAV, "displayname"),
      (NS_DAV, "current-user-principal"),
    ],
    Resource::Principal => &[
      (NS_DAV, "resourcetype"),
      (NS_DAV, "displayname"),
      (NS_DAV, "current-user-principal"),
      (NS_DAV, "principal-URL"),
      (NS_CALDAV, "calendar-home-set"),
    ],
    Resource::Home => &[
      (NS_DAV, "resourcetype"),
      (NS_DAV, "displayname"),
      (NS_DAV, "current-user-principal"),
      (NS_DAV, "owner"),
    ],
    Resource::Calendar(_) => &[
      (NS_DAV, "resourcetype"),
      (NS_DAV, "displayname"),
      (NS_DAV, "current-user-principal"),
      (NS_DAV, "owner"),
      (NS_DAV, "current-user-privilege-set"),
      (NS_DAV, "supported-report-set"),
      (NS_DAV, "sync-token"),
      (NS_CALENDARSERVER, "getctag"),
      (NS_CALDAV, "supported-calendar-component-set"),
      (NS_CALDAV, "supported-calendar-data"),
      (NS_CALDAV, "max-resource-size"),
    ],
    Resource::Object(..) => &[
      (NS_DAV, "resourcetype"),
      (NS_DAV, "getetag"),
      (NS_DAV, "getcontenttype"),
      (NS_DAV, "current-user-privilege-set"),
    ],
  };
  names
    .iter()
    .map(|(namespace, name)| PropName::new(namespace, name))
    .collect()
}

/// The inner XML of one property; `None` when the resource doesn't have it.
fn value(resource: &Resource, user: &str, name: &PropName, now: Timestamp) -> Option<String> {
  let href_of = |path: String| format!("<d:href>{}</d:href>", xml::escape(&path));
  match (name.namespace.as_str(), name.name.as_str(), resource) {
    (NS_DAV, "resourcetype", Resource::Root | Resource::Home) => Some("<d:collection/>".into()),
    (NS_DAV, "resourcetype", Resource::Principal) => Some("<d:principal/>".into()),
    (NS_DAV, "resourcetype", Resource::Calendar(_)) => Some("<d:collection/><c:calendar/>".into()),
    (NS_DAV, "resourcetype", Resource::Object(..)) => Some(String::new()),
    (NS_DAV, "displayname", Resource::Root) => Some(ROOT_NAME.into()),
    (NS_DAV, "displayname", Resource::Home) => Some(HOME_NAME.into()),
    (NS_DAV, "displayname", Resource::Principal) => Some(xml::escape(user).into_owned()),
    (NS_DAV, "displayname", Resource::Calendar(calendar)) => {
      Some(xml::escape(&calendar.display_name).into_owned())
    },
    (NS_DAV, "current-user-principal", _) => Some(href_of(principal_href(user))),
    (NS_DAV, "principal-URL", Resource::Principal) => Some(href_of(principal_href(user))),
    (NS_DAV, "owner", Resource::Home | Resource::Calendar(_)) => Some(href_of(principal_href(user))),
    (NS_CALDAV, "calendar-home-set", Resource::Principal | Resource::Root) => Some(href_of(home_href(user))),
    (NS_DAV, "current-user-privilege-set", Resource::Home) => Some(privileges(&CalendarAccessMode::Read)),
    (NS_DAV, "current-user-privilege-set", Resource::Calendar(calendar) | Resource::Object(calendar, _)) => {
      Some(privileges(&calendar.mode))
    },
    (NS_DAV, "supported-report-set", Resource::Calendar(_)) => Some(
      [
        "<c:calendar-query/>",
        "<c:calendar-multiget/>",
        "<c:free-busy-query/>",
        "<d:sync-collection/>",
      ]
      .iter()
      .map(|report| format!("<d:supported-report><d:report>{report}</d:report></d:supported-report>"))
      .collect(),
    ),
    (NS_DAV, "sync-token", Resource::Calendar(calendar)) => {
      Some(xml::escape(&caldav::sync_token_uri(calendar.calendar.change_seq)).into_owned())
    },
    (NS_CALENDARSERVER, "getctag", Resource::Calendar(calendar)) => {
      Some(xml::escape(&caldav::sync_token_uri(calendar.calendar.change_seq)).into_owned())
    },
    (NS_CALDAV, "supported-calendar-component-set", Resource::Calendar(_)) => {
      Some("<c:comp name=\"VEVENT\"/><c:comp name=\"VTODO\"/>".into())
    },
    (NS_CALDAV, "supported-calendar-data", Resource::Calendar(_)) => {
      Some("<c:calendar-data content-type=\"text/calendar\" version=\"2.0\"/>".into())
    },
    (NS_CALDAV, "max-resource-size", Resource::Calendar(_)) => Some(MAX_PUT_BYTES.to_string()),
    (NS_APPLE_ICAL, "calendar-color", Resource::Calendar(calendar)) => match &calendar.calendar.details {
      CalendarDetails::Plain {
        maybe_color: Some(color),
        ..
      } => Some(xml::escape(color).into_owned()),
      _ => None,
    },
    (NS_DAV, "getetag", Resource::Object(_, object)) => Some(xml::escape(&object.etag).into_owned()),
    (NS_DAV, "getcontenttype", Resource::Object(_, object)) => Some(match object.kind {
      CalendarEntryKind::Task => "text/calendar; charset=utf-8; component=vtodo".into(),
      _ => "text/calendar; charset=utf-8; component=vevent".into(),
    }),
    (NS_CALDAV, "calendar-data", Resource::Object(_, object)) => {
      let parts: Vec<&str> = object.parts.iter().map(String::as_str).collect();
      Some(xml::escape(&ical::assemble(&parts, now)).into_owned())
    },
    _ => None,
  }
}

fn privileges(mode: &CalendarAccessMode) -> String {
  let names: &[&str] = match mode {
    CalendarAccessMode::ReadWrite => &["read", "write", "write-content", "bind", "unbind"],
    _ => &["read"],
  };
  names
    .iter()
    .map(|name| format!("<d:privilege><d:{name}/></d:privilege>"))
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn segments_are_encoded_for_hrefs() {
    assert_eq!(encode_segment("abc-1.ics"), "abc-1.ics");
    assert_eq!(encode_segment("a b@c/ä.ics"), "a%20b%40c%2F%C3%A4.ics");
  }

  #[test]
  fn unknown_properties_are_missing_and_known_ones_answered() {
    let props = Propfind::Prop(vec![
      PropName::new(NS_DAV, "current-user-principal"),
      PropName::new("urn:example", "secret"),
    ]);
    let response = prop_response(&Resource::Root, "42", &props, Timestamp::UNIX_EPOCH);
    assert_eq!(response.href, "/dav/");
    assert_eq!(response.found.len(), 1);
    assert_eq!(response.found[0].1, "<d:href>/dav/principals/42/</d:href>");
    assert_eq!(response.missing, vec![PropName::new("urn:example", "secret")]);
  }
}
