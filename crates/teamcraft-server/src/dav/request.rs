//! What a CalDAV request body asks for: `PROPFIND` (RFC 4918 §9.1), `PROPPATCH` (only to refuse
//! it property by property) and the `REPORT`s TeamCraft serves: `calendar-query`,
//! `calendar-multiget` and `free-busy-query` (RFC 4791 §7.8–7.10) and `sync-collection` (RFC 6578).
//! The shape follows CalCraft's `calcraft-dav`. Filters TeamCraft doesn't evaluate are refused
//! (`supported-filter`) rather than ignored, so a tool never gets more than it asked for silently.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use teamcraft_client_api::calendar::time::parse_date_time;
use thiserror::Error;

use super::xml::{self, NS_CALDAV, NS_DAV, Node, XmlError, XmlLimits};

/// Largest `PROPFIND` or `PROPPATCH` body; real clients send a few kilobytes.
pub const MAX_PROPFIND_BODY_BYTES: usize = 64 * 1024;
/// Largest `REPORT` body; a multiget of a thousand objects fits easily.
pub const MAX_REPORT_BODY_BYTES: usize = 512 * 1024;
const MAX_PROPS: usize = 256;
const MAX_HREFS: usize = 1_000;
const MAX_HREF_BYTES: usize = 1_024;

/// A property name: namespace URI and local name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PropName {
  pub namespace: String,
  pub name: String,
}

/// What a `PROPFIND` (or a report) asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Propfind {
  AllProp,
  PropName,
  Prop(Vec<PropName>),
}

/// The time range of a filter or free-busy query; an open side is unbounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TimeRange {
  pub maybe_start: Option<Timestamp>,
  pub maybe_end: Option<Timestamp>,
}

/// The component type a `calendar-query` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentKind {
  Event,
  Task,
}

/// The supported filter: a component type and an optional time range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CalendarFilter {
  /// `None`: every object.
  pub maybe_component: Option<ComponentKind>,
  pub maybe_range: Option<TimeRange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
  CalendarQuery {
    props: Propfind,
    filter: CalendarFilter,
  },
  CalendarMultiget {
    props: Propfind,
    hrefs: Vec<String>,
  },
  SyncCollection {
    /// Empty for a first sync.
    token: String,
    props: Propfind,
    maybe_limit: Option<usize>,
  },
  FreeBusyQuery {
    range: TimeRange,
  },
}

/// Why a body was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RequestError {
  #[error(transparent)]
  Xml(#[from] XmlError),
  #[error("bad request: {0}")]
  Bad(&'static str),
  /// A report or filter this server doesn't evaluate (`supported-report`, `supported-filter`).
  #[error("not supported: {0}")]
  Unsupported(&'static str),
}

impl PropName {
  pub fn new(namespace: &str, name: &str) -> Self {
    Self {
      namespace: namespace.to_owned(),
      name: name.to_owned(),
    }
  }

  pub fn is(&self, namespace: &str, name: &str) -> bool {
    self.namespace == namespace && self.name == name
  }
}

impl Propfind {
  /// A `PROPFIND` body; an empty one means `allprop`.
  pub fn parse(body: &[u8]) -> Result<Self, RequestError> {
    if body.trim_ascii().is_empty() {
      return Ok(Self::AllProp);
    }
    let root = parse_xml(body, MAX_PROPFIND_BODY_BYTES)?;
    if !root.is(NS_DAV, "propfind") {
      return Err(RequestError::Bad("the root element must be DAV:propfind"));
    }
    Self::from_parent(&root)?.ok_or(RequestError::Bad("propfind without allprop, propname or prop"))
  }

  /// `allprop`, `propname` or `prop` among the children of `parent`.
  fn from_parent(parent: &Node) -> Result<Option<Self>, RequestError> {
    let mut found = parent.children.iter().filter_map(|child| {
      if child.is(NS_DAV, "allprop") {
        Some(Ok(Self::AllProp))
      } else if child.is(NS_DAV, "propname") {
        Some(Ok(Self::PropName))
      } else if child.is(NS_DAV, "prop") {
        Some(prop_names(child).map(Self::Prop))
      } else {
        None
      }
    });
    let maybe_first = found.next().transpose()?;
    if found.next().is_some() {
      return Err(RequestError::Bad("more than one of allprop, propname and prop"));
    }
    Ok(maybe_first)
  }
}

/// The property names a `PROPPATCH` tries to set or remove (all of them are refused).
pub fn proppatch_names(body: &[u8]) -> Result<Vec<PropName>, RequestError> {
  let root = parse_xml(body, MAX_PROPFIND_BODY_BYTES)?;
  if !root.is(NS_DAV, "propertyupdate") {
    return Err(RequestError::Bad("the root element must be DAV:propertyupdate"));
  }
  let mut names = Vec::new();
  for action in &root.children {
    if !(action.is(NS_DAV, "set") || action.is(NS_DAV, "remove")) {
      continue;
    }
    for prop in action.children_named(NS_DAV, "prop") {
      names.extend(prop_names(prop)?);
      if names.len() > MAX_PROPS {
        return Err(RequestError::Bad("too many properties"));
      }
    }
  }
  Ok(names)
}

impl Report {
  pub fn parse(body: &[u8]) -> Result<Self, RequestError> {
    let root = parse_xml(body, MAX_REPORT_BODY_BYTES)?;
    let props = Propfind::from_parent(&root)?.unwrap_or(Propfind::AllProp);
    if root.is(NS_CALDAV, "calendar-multiget") {
      Ok(Self::CalendarMultiget {
        props,
        hrefs: hrefs(&root)?,
      })
    } else if root.is(NS_CALDAV, "calendar-query") {
      let filter = root
        .child(NS_CALDAV, "filter")
        .ok_or(RequestError::Bad("calendar-query without filter"))?;
      Ok(Self::CalendarQuery {
        props,
        filter: parse_filter(filter)?,
      })
    } else if root.is(NS_DAV, "sync-collection") {
      parse_sync(&root, props)
    } else if root.is(NS_CALDAV, "free-busy-query") {
      let range = root
        .child(NS_CALDAV, "time-range")
        .ok_or(RequestError::Bad("free-busy-query without time-range"))?;
      let range = parse_time_range(range)?;
      if range.maybe_start.is_none() || range.maybe_end.is_none() {
        return Err(RequestError::Bad("free-busy-query needs start and end"));
      }
      Ok(Self::FreeBusyQuery { range })
    } else {
      Err(RequestError::Unsupported("report"))
    }
  }
}

impl TimeRange {
  /// Whether `start..end` overlaps the range (RFC 4791 §9.9: a zero-length span counts when it
  /// starts inside).
  pub fn overlaps(&self, start: Timestamp, end: Timestamp) -> bool {
    let is_after_start = self
      .maybe_start
      .is_none_or(|from| end > from || (start == end && start >= from));
    let is_before_end = self.maybe_end.is_none_or(|to| start < to);
    is_after_start && is_before_end
  }

  pub fn start_or_min(&self) -> Timestamp {
    self.maybe_start.unwrap_or(Timestamp::MIN)
  }

  pub fn end_or_max(&self) -> Timestamp {
    self.maybe_end.unwrap_or(Timestamp::MAX)
  }
}

fn parse_xml(body: &[u8], max_bytes: usize) -> Result<Node, RequestError> {
  Ok(xml::parse(
    body,
    &XmlLimits {
      max_bytes,
      ..XmlLimits::default()
    },
  )?)
}

fn prop_names(prop: &Node) -> Result<Vec<PropName>, RequestError> {
  if prop.children.len() > MAX_PROPS {
    return Err(RequestError::Bad("too many properties"));
  }
  Ok(
    prop
      .children
      .iter()
      .map(|child| PropName::new(&child.namespace, &child.name))
      .collect(),
  )
}

fn hrefs(root: &Node) -> Result<Vec<String>, RequestError> {
  let hrefs: Vec<String> = root
    .children_named(NS_DAV, "href")
    .map(|href| href.text.trim().to_owned())
    .collect();
  if hrefs.len() > MAX_HREFS {
    return Err(RequestError::Bad("too many hrefs"));
  }
  if hrefs
    .iter()
    .any(|href| href.is_empty() || href.len() > MAX_HREF_BYTES)
  {
    return Err(RequestError::Bad("invalid href"));
  }
  Ok(hrefs)
}

fn parse_sync(root: &Node, props: Propfind) -> Result<Report, RequestError> {
  let token = root
    .child(NS_DAV, "sync-token")
    .map(|token| token.text.trim().to_owned())
    .unwrap_or_default();
  if token.len() > MAX_HREF_BYTES {
    return Err(RequestError::Bad("sync-token too long"));
  }
  match root.child(NS_DAV, "sync-level").map(|level| level.text.trim()) {
    Some("1") => {},
    Some("infinite") => return Err(RequestError::Unsupported("sync-level infinite")),
    _ => return Err(RequestError::Bad("sync-level is required")),
  }
  let maybe_limit = root
    .child(NS_DAV, "limit")
    .and_then(|limit| limit.child(NS_DAV, "nresults"))
    .map(|count| {
      count
        .text
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|count| *count > 0)
        .ok_or(RequestError::Bad("invalid nresults"))
    })
    .transpose()?;
  Ok(Report::SyncCollection {
    token,
    props,
    maybe_limit,
  })
}

fn parse_filter(filter: &Node) -> Result<CalendarFilter, RequestError> {
  if filter.children.len() != 1 {
    return Err(RequestError::Bad("filter needs exactly one comp-filter"));
  }
  let calendar = single_comp_filter(filter)?
    .filter(|component| component.attribute("name") == Some("VCALENDAR"))
    .ok_or(RequestError::Bad("filter must start with VCALENDAR"))?;
  if calendar
    .children
    .iter()
    .any(|child| !child.is(NS_CALDAV, "comp-filter"))
  {
    return Err(RequestError::Unsupported("filter on VCALENDAR properties"));
  }
  let Some(component) = single_comp_filter(calendar)? else {
    return Ok(CalendarFilter::default());
  };
  let kind = match component.attribute("name") {
    Some("VEVENT") => ComponentKind::Event,
    Some("VTODO") => ComponentKind::Task,
    _ => return Err(RequestError::Unsupported("component type in comp-filter")),
  };
  let mut maybe_range = None;
  for child in &component.children {
    if !child.is(NS_CALDAV, "time-range") {
      return Err(RequestError::Unsupported("filter other than time-range"));
    }
    if maybe_range.is_some() {
      return Err(RequestError::Bad("more than one time-range"));
    }
    maybe_range = Some(parse_time_range(child)?);
  }
  Ok(CalendarFilter {
    maybe_component: Some(kind),
    maybe_range,
  })
}

fn single_comp_filter(node: &Node) -> Result<Option<&Node>, RequestError> {
  let mut filters = node.children_named(NS_CALDAV, "comp-filter");
  let maybe_first = filters.next();
  if filters.next().is_some() {
    return Err(RequestError::Unsupported("more than one comp-filter"));
  }
  if maybe_first.is_some_and(|filter| filter.child(NS_CALDAV, "is-not-defined").is_some()) {
    return Err(RequestError::Unsupported("is-not-defined"));
  }
  Ok(maybe_first)
}

fn parse_time_range(node: &Node) -> Result<TimeRange, RequestError> {
  let parse = |name: &str| {
    node
      .attribute(name)
      .map(|value| utc_instant(value).ok_or(RequestError::Bad("invalid time-range value")))
      .transpose()
  };
  let range = TimeRange {
    maybe_start: parse("start")?,
    maybe_end: parse("end")?,
  };
  if range.maybe_start.is_none() && range.maybe_end.is_none() {
    return Err(RequestError::Bad("time-range without start or end"));
  }
  if let (Some(start), Some(end)) = (range.maybe_start, range.maybe_end)
    && start >= end
  {
    return Err(RequestError::Bad("time-range end before start"));
  }
  Ok(range)
}

/// A `time-range` value: a UTC date-time (`20261102T080000Z`).
fn utc_instant(value: &str) -> Option<Timestamp> {
  match parse_date_time(value.trim())? {
    (local, true) => TimeZone::UTC.to_timestamp(local).ok(),
    (_, false) => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn propfinds_parse() {
    assert_eq!(Propfind::parse(b"  ").unwrap(), Propfind::AllProp);
    let body = br#"<propfind xmlns="DAV:"><prop><getetag/><resourcetype/></prop></propfind>"#;
    assert_eq!(
      Propfind::parse(body).unwrap(),
      Propfind::Prop(vec![
        PropName::new(NS_DAV, "getetag"),
        PropName::new(NS_DAV, "resourcetype")
      ])
    );
    assert!(Propfind::parse(br#"<prop xmlns="DAV:"/>"#).is_err());
    assert!(Propfind::parse(br#"<propfind xmlns="DAV:"><allprop/><propname/></propfind>"#).is_err());
  }

  #[test]
  fn a_calendar_query_with_a_time_range_parses() {
    let body = br#"<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
      <D:prop><D:getetag/></D:prop>
      <C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT">
        <C:time-range start="20261101T000000Z" end="20261201T000000Z"/>
      </C:comp-filter></C:comp-filter></C:filter></C:calendar-query>"#;
    let Report::CalendarQuery { filter, .. } = Report::parse(body).unwrap() else {
      panic!("not a calendar-query");
    };
    assert_eq!(filter.maybe_component, Some(ComponentKind::Event));
    let range = filter.maybe_range.unwrap();
    assert_eq!(range.maybe_start.unwrap().to_string(), "2026-11-01T00:00:00Z");
  }

  #[test]
  fn unsupported_filters_and_reports_are_said_so() {
    let prop_filter = br#"<C:calendar-query xmlns:C="urn:ietf:params:xml:ns:caldav"><C:filter>
      <C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT"><C:prop-filter name="UID"/>
      </C:comp-filter></C:comp-filter></C:filter></C:calendar-query>"#;
    assert!(matches!(
      Report::parse(prop_filter),
      Err(RequestError::Unsupported(_))
    ));
    let other = br#"<D:expand-property xmlns:D="DAV:"/>"#;
    assert!(matches!(Report::parse(other), Err(RequestError::Unsupported(_))));
    let backwards = br#"<C:calendar-query xmlns:C="urn:ietf:params:xml:ns:caldav"><C:filter>
      <C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT">
      <C:time-range start="20261201T000000Z" end="20261101T000000Z"/></C:comp-filter></C:comp-filter>
      </C:filter></C:calendar-query>"#;
    assert!(matches!(Report::parse(backwards), Err(RequestError::Bad(_))));
  }

  #[test]
  fn sync_collection_and_multiget_parse() {
    let sync = br#"<D:sync-collection xmlns:D="DAV:"><D:sync-token>urn:x:1</D:sync-token>
      <D:sync-level>1</D:sync-level><D:limit><D:nresults>10</D:nresults></D:limit>
      <D:prop><D:getetag/></D:prop></D:sync-collection>"#;
    assert!(matches!(
      Report::parse(sync).unwrap(),
      Report::SyncCollection {
        maybe_limit: Some(10),
        ..
      }
    ));
    let multiget = br#"<C:calendar-multiget xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
      <D:prop><C:calendar-data/></D:prop><D:href>/dav/calendars/1/2/a.ics</D:href></C:calendar-multiget>"#;
    let Report::CalendarMultiget { hrefs, .. } = Report::parse(multiget).unwrap() else {
      panic!("not a multiget");
    };
    assert_eq!(hrefs, vec!["/dav/calendars/1/2/a.ics".to_owned()]);
  }

  #[test]
  fn proppatches_name_their_properties() {
    let body = br#"<D:propertyupdate xmlns:D="DAV:" xmlns:I="http://apple.com/ns/ical/">
      <D:set><D:prop><I:calendar-color>#ff0000</I:calendar-color></D:prop></D:set></D:propertyupdate>"#;
    assert_eq!(proppatch_names(body).unwrap().len(), 1);
  }

  #[test]
  fn ranges_overlap_like_rfc_4791() {
    let at = |text: &str| text.parse::<Timestamp>().unwrap();
    let range = TimeRange {
      maybe_start: Some(at("2026-11-02T00:00:00Z")),
      maybe_end: Some(at("2026-11-03T00:00:00Z")),
    };
    assert!(range.overlaps(at("2026-11-01T23:00:00Z"), at("2026-11-02T01:00:00Z")));
    assert!(!range.overlaps(at("2026-11-01T23:00:00Z"), at("2026-11-02T00:00:00Z")));
    assert!(range.overlaps(at("2026-11-02T00:00:00Z"), at("2026-11-02T00:00:00Z")));
    assert!(!range.overlaps(at("2026-11-03T00:00:00Z"), at("2026-11-03T01:00:00Z")));
  }
}
