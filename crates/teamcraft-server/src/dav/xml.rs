//! The XML of CalDAV request bodies: a small element tree with hard limits, after CalCraft's
//! hardened parser (`calcraft-ical::xml`). Document type declarations are refused outright, so there
//! is no entity expansion (XXE, billion laughs); only the five predefined entities and character
//! references are resolved. Names are checked to be plain XML names, so echoing them into a response
//! can't break its markup.

use std::borrow::Cow;

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, XmlVersion};
use thiserror::Error;

pub const NS_DAV: &str = "DAV:";
pub const NS_CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
pub const NS_CALENDARSERVER: &str = "http://calendarserver.org/ns/";
pub const NS_APPLE_ICAL: &str = "http://apple.com/ns/ical/";

/// Namespace prefixes declared on every response's root element.
const PREFIXES: [(&str, &str); 4] = [
  ("d", NS_DAV),
  ("c", NS_CALDAV),
  ("cs", NS_CALENDARSERVER),
  ("ic", NS_APPLE_ICAL),
];
const MAX_NAME_LEN: usize = 256;
const MAX_ATTRIBUTES: usize = 16;
/// Text inside one element; hrefs and tokens are short, nothing in a request carries more.
const MAX_TEXT_LEN: usize = 8 * 1024;

/// Resource limits for one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XmlLimits {
  pub max_bytes: usize,
  pub max_depth: usize,
  pub max_elements: usize,
}

/// Why a document was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum XmlError {
  #[error("XML document larger than {max_bytes} bytes")]
  TooLarge { max_bytes: usize },
  #[error("invalid XML: {0}")]
  Invalid(&'static str),
}

/// An element with its namespace URI, unprefixed attributes and the text directly inside it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Node {
  pub namespace: String,
  pub name: String,
  pub attributes: Vec<(String, String)>,
  pub children: Vec<Node>,
  pub text: String,
}

impl Default for XmlLimits {
  fn default() -> Self {
    Self {
      max_bytes: 256 * 1024,
      max_depth: 24,
      max_elements: 10_000,
    }
  }
}

impl Node {
  pub fn is(&self, namespace: &str, name: &str) -> bool {
    self.namespace == namespace && self.name == name
  }

  pub fn child(&self, namespace: &str, name: &str) -> Option<&Node> {
    self.children.iter().find(|child| child.is(namespace, name))
  }

  pub fn children_named<'a>(&'a self, namespace: &'a str, name: &'a str) -> impl Iterator<Item = &'a Node> {
    self
      .children
      .iter()
      .filter(move |child| child.is(namespace, name))
  }

  pub fn attribute(&self, name: &str) -> Option<&str> {
    self
      .attributes
      .iter()
      .find(|(key, _)| key == name)
      .map(|(_, value)| value.as_str())
  }
}

/// Parses a document into its root element.
pub fn parse(body: &[u8], limits: &XmlLimits) -> Result<Node, XmlError> {
  if body.len() > limits.max_bytes {
    return Err(XmlError::TooLarge {
      max_bytes: limits.max_bytes,
    });
  }
  let text = std::str::from_utf8(body).map_err(|_| XmlError::Invalid("body is not UTF-8"))?;
  let text = text.strip_prefix('\u{feff}').unwrap_or(text);
  let mut reader = NsReader::from_str(text);
  reader.config_mut().expand_empty_elements = true;
  let mut stack: Vec<Node> = Vec::new();
  let mut maybe_root: Option<Node> = None;
  let mut elements = 0usize;
  loop {
    let (namespace, event) = reader
      .read_resolved_event()
      .map_err(|_| XmlError::Invalid("malformed XML"))?;
    match event {
      Event::Start(start) => {
        if maybe_root.is_some() {
          return Err(XmlError::Invalid("more than one root element"));
        }
        if stack.len() >= limits.max_depth {
          return Err(XmlError::Invalid("XML nested too deeply"));
        }
        elements += 1;
        if elements > limits.max_elements {
          return Err(XmlError::Invalid("too many XML elements"));
        }
        stack.push(start_node(namespace, &start)?);
      },
      Event::End(_) => {
        let node = stack.pop().ok_or(XmlError::Invalid("malformed XML"))?;
        match stack.last_mut() {
          Some(parent) => parent.children.push(node),
          None => maybe_root = Some(node),
        }
      },
      Event::Text(text) => push_text(&mut stack, &text.xml10_content())?,
      Event::CData(data) => push_text(&mut stack, &data)?,
      Event::GeneralRef(reference) => {
        let resolved = match reference
          .resolve_char_ref()
          .map_err(|_| XmlError::Invalid("invalid character reference"))?
        {
          Some(character) => character.to_string(),
          None => quick_xml::escape::resolve_xml_entity(&reference.xml10_content())
            .ok_or(XmlError::Invalid("unknown entity reference"))?
            .to_owned(),
        };
        push_text(&mut stack, &resolved)?;
      },
      Event::DocType(_) => {
        return Err(XmlError::Invalid("document type declarations are not allowed"));
      },
      Event::Eof if stack.is_empty() => break,
      Event::Eof => return Err(XmlError::Invalid("unexpected end of XML")),
      Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::Empty(_) => {},
    }
  }
  maybe_root.ok_or(XmlError::Invalid("empty XML document"))
}

/// Escapes text content and attribute values.
pub fn escape(text: &str) -> Cow<'_, str> {
  quick_xml::escape::escape(text)
}

/// The `xmlns` declarations of a response's root element.
pub fn root_namespaces() -> String {
  PREFIXES
    .iter()
    .map(|(prefix, namespace)| format!(" xmlns:{prefix}=\"{namespace}\""))
    .collect()
}

/// An empty or filled element named by namespace and local name, with the response's prefixes
/// where they apply. `name` must be an XML name ([`is_xml_name`]): parsed names are.
pub fn element(namespace: &str, name: &str, maybe_inner: Option<&str>) -> String {
  let (open, close) = match PREFIXES.iter().find(|(_, known)| *known == namespace) {
    Some((prefix, _)) => (format!("{prefix}:{name}"), format!("{prefix}:{name}")),
    None => (
      format!("x:{name} xmlns:x=\"{}\"", escape(namespace)),
      format!("x:{name}"),
    ),
  };
  match maybe_inner {
    Some(inner) if !inner.is_empty() => format!("<{open}>{inner}</{close}>"),
    _ => format!("<{open}/>"),
  }
}

/// Whether `name` is an XML 1.0 name without `:` (an NCName): exactly the names this parser takes
/// and a response can carry.
pub fn is_xml_name(name: &str) -> bool {
  let mut characters = name.chars();
  characters.next().is_some_and(is_name_start_char) && characters.all(is_name_char)
}

fn push_text(stack: &mut [Node], text: &str) -> Result<(), XmlError> {
  if let Some(node) = stack.last_mut() {
    if node.text.len() + text.len() > MAX_TEXT_LEN {
      return Err(XmlError::Invalid("XML text too long"));
    }
    node.text.push_str(text);
  }
  Ok(())
}

fn start_node(namespace: ResolveResult<'_>, start: &BytesStart<'_>) -> Result<Node, XmlError> {
  let namespace = match namespace {
    ResolveResult::Bound(namespace) => namespace.0.to_owned(),
    ResolveResult::Unbound => String::new(),
    ResolveResult::Unknown(_) => return Err(XmlError::Invalid("undeclared namespace prefix")),
  };
  check_len(&namespace)?;
  let local_name = start.local_name();
  let name: &str = local_name.into_inner();
  check_name(name)?;
  let mut attributes = Vec::new();
  for attribute in start.attributes() {
    let attribute = attribute.map_err(|_| XmlError::Invalid("malformed attribute"))?;
    let key: &str = attribute.key.into_inner();
    // Namespace declarations and prefixed attributes aren't needed.
    if key.starts_with("xmlns") || key.contains(':') {
      continue;
    }
    if attributes.len() >= MAX_ATTRIBUTES {
      return Err(XmlError::Invalid("too many attributes"));
    }
    check_name(key)?;
    let value = attribute
      .normalized_value(XmlVersion::Implicit1_0)
      .map_err(|_| XmlError::Invalid("malformed attribute value"))?;
    check_len(&value)?;
    attributes.push((key.to_owned(), value.into_owned()));
  }
  Ok(Node {
    namespace,
    name: name.to_owned(),
    attributes,
    ..Node::default()
  })
}

fn check_len(value: &str) -> Result<(), XmlError> {
  if value.len() > MAX_NAME_LEN {
    return Err(XmlError::Invalid("XML name or value too long"));
  }
  Ok(())
}

fn check_name(name: &str) -> Result<(), XmlError> {
  check_len(name)?;
  if !is_xml_name(name) {
    return Err(XmlError::Invalid("invalid XML name"));
  }
  Ok(())
}

/// `NameStartChar` of XML 1.0 (fifth edition, §2.3) without `:`.
fn is_name_start_char(character: char) -> bool {
  matches!(character,
    'A'..='Z' | '_' | 'a'..='z'
    | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
    | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
    | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
    | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

/// `NameChar` of XML 1.0 (fifth edition, §2.3) without `:`.
fn is_name_char(character: char) -> bool {
  is_name_start_char(character)
    || matches!(character,
      '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_propfind_parses_with_namespaces() {
    let body = br#"<?xml version="1.0"?>
      <D:propfind xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
        <D:prop><D:displayname/><C:calendar-home-set/></D:prop>
      </D:propfind>"#;
    let root = parse(body, &XmlLimits::default()).unwrap();
    assert!(root.is(NS_DAV, "propfind"));
    let prop = root.child(NS_DAV, "prop").unwrap();
    assert!(prop.children[1].is(NS_CALDAV, "calendar-home-set"));
  }

  #[test]
  fn document_types_and_unknown_entities_are_refused() {
    let billion_laughs = br#"<?xml version="1.0"?><!DOCTYPE lolz [<!ENTITY lol "lol">]><a>&lol;</a>"#;
    assert!(parse(billion_laughs, &XmlLimits::default()).is_err());
    let external = br#"<!DOCTYPE a SYSTEM "file:///etc/passwd"><a/>"#;
    assert!(parse(external, &XmlLimits::default()).is_err());
    assert!(parse(b"<a>&unknown;</a>", &XmlLimits::default()).is_err());
    let root = parse(b"<a>&lt;&#65;&amp;</a>", &XmlLimits::default()).unwrap();
    assert_eq!(root.text, "<A&");
  }

  #[test]
  fn limits_hold() {
    let limits = XmlLimits {
      max_bytes: 1000,
      max_depth: 3,
      max_elements: 5,
    };
    assert!(matches!(
      parse(&[b' '; 1001], &limits),
      Err(XmlError::TooLarge { .. })
    ));
    assert!(parse(b"<a><b><c><d/></c></b></a>", &limits).is_err());
    assert!(parse(b"<a><b/><b/><b/><b/><b/></a>", &limits).is_err());
    assert!(parse(b"<a><b/><b/></a>", &limits).is_ok());
  }

  #[test]
  fn malformed_documents_are_refused() {
    for body in [
      &b""[..],
      b"<a>",
      b"<a></b>",
      b"<a/><b/>",
      b"<x:a/>",
      b"\xff\xfe",
      b"<a b='1' b='2'/>",
    ] {
      assert!(parse(body, &XmlLimits::default()).is_err(), "{body:?}");
    }
  }

  #[test]
  fn elements_are_written_with_known_or_declared_prefixes() {
    assert_eq!(
      element(NS_DAV, "getetag", Some("\"5\"")),
      "<d:getetag>\"5\"</d:getetag>"
    );
    assert_eq!(
      element("urn:x&y", "thing", None),
      "<x:thing xmlns:x=\"urn:x&amp;y\"/>"
    );
    assert!(is_xml_name("calendar-data"));
    assert!(!is_xml_name("a:b") && !is_xml_name("1a") && !is_xml_name(""));
  }
}
