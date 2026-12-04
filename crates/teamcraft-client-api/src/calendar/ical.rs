//! iCalendar content lines (RFC 5545 §3.1): a bounded parser into a component tree and the writer
//! back. The shape follows CalCraft's parser (`calcraft-ical`), adapted to this crate: hard limits
//! on size, components, properties, parameters and nesting; it never recurses on input and never
//! panics.
//!
//! Property values stay as they came (still escaped), so a property this version doesn't model is
//! written back byte for byte.

use thiserror::Error;

/// Largest iCalendar text accepted by default. Payloads are bounded by the server's
/// `max_calendar_payload_bytes` (64 KiB by default); this is the parser's own ceiling.
pub const DEFAULT_MAX_ICAL_BYTES: usize = 1024 * 1024;
/// Components (`VCALENDAR`, `VEVENT`, `VALARM`, …) per text by default.
pub const DEFAULT_MAX_COMPONENTS: usize = 1_000;
/// Property lines per text by default.
pub const DEFAULT_MAX_PROPERTIES: usize = 10_000;
/// Nesting depth by default (`VCALENDAR` > `VEVENT` > `VALARM` is three).
pub const DEFAULT_MAX_DEPTH: usize = 8;
const MAX_PARAMETERS: usize = 64;
const MAX_NAME_LEN: usize = 128;
/// Content lines are folded at this many octets (RFC 5545 §3.1).
const FOLD_OCTETS: usize = 75;

/// A component such as `VCALENDAR` or `VEVENT`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Component {
  /// Uppercase component name.
  pub name: String,
  pub properties: Vec<Property>,
  pub components: Vec<Component>,
}

/// A property line. The value is kept verbatim (still escaped).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Property {
  /// Uppercase property name.
  pub name: String,
  pub parameters: Vec<Parameter>,
  pub value: String,
}

/// A property parameter, e.g. `TZID=Europe/Berlin`. Values are unquoted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Parameter {
  /// Uppercase parameter name.
  pub name: String,
  pub values: Vec<String>,
}

/// Resource limits for one parsed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseLimits {
  pub max_bytes: usize,
  pub max_components: usize,
  pub max_properties: usize,
  pub max_depth: usize,
}

/// Why iCalendar text was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IcalError {
  #[error("iCalendar text larger than {max_bytes} bytes")]
  TooLarge { max_bytes: usize },
  #[error("malformed iCalendar text: {0}")]
  Malformed(&'static str),
  #[error("iCalendar limit exceeded: {0}")]
  Limit(&'static str),
  #[error("invalid calendar object: {0}")]
  Invalid(&'static str),
}

impl Default for ParseLimits {
  fn default() -> Self {
    Self {
      max_bytes: DEFAULT_MAX_ICAL_BYTES,
      max_components: DEFAULT_MAX_COMPONENTS,
      max_properties: DEFAULT_MAX_PROPERTIES,
      max_depth: DEFAULT_MAX_DEPTH,
    }
  }
}

impl Component {
  pub fn new(name: &str) -> Self {
    Self {
      name: name.to_owned(),
      ..Self::default()
    }
  }

  pub fn property(&self, name: &str) -> Option<&Property> {
    self.properties.iter().find(|property| property.name == name)
  }

  pub fn properties_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Property> {
    self
      .properties
      .iter()
      .filter(move |property| property.name == name)
  }

  /// The text with CRLF line endings and folded lines.
  pub fn to_ical(&self) -> String {
    let mut out = String::new();
    write_component(self, &mut out);
    out
  }
}

impl Property {
  pub fn new(name: &str, value: impl Into<String>) -> Self {
    Self {
      name: name.to_owned(),
      parameters: Vec::new(),
      value: value.into(),
    }
  }

  /// Adds a parameter with one value.
  pub fn with_parameter(mut self, name: &str, value: impl Into<String>) -> Self {
    self.parameters.push(Parameter {
      name: name.to_owned(),
      values: vec![value.into()],
    });
    self
  }

  /// The first value of a parameter.
  pub fn parameter(&self, name: &str) -> Option<&str> {
    self
      .parameters
      .iter()
      .find(|parameter| parameter.name == name)
      .and_then(|parameter| parameter.values.first())
      .map(String::as_str)
  }

  /// The value as text (`TEXT` values: escapes undone).
  pub fn text(&self) -> String {
    unescape_text(&self.value)
  }
}

/// Parses iCalendar text with exactly one top-level component.
pub fn parse(text: &str, limits: &ParseLimits) -> Result<Component, IcalError> {
  if text.len() > limits.max_bytes {
    return Err(IcalError::TooLarge {
      max_bytes: limits.max_bytes,
    });
  }
  let text = text.strip_prefix('\u{feff}').unwrap_or(text);
  let mut stack: Vec<Component> = Vec::new();
  let mut maybe_root: Option<Component> = None;
  let mut components = 0usize;
  let mut properties = 0usize;
  for line in unfold(text) {
    let line = line?;
    if line.is_empty() {
      continue;
    }
    if maybe_root.is_some() {
      return Err(IcalError::Malformed("content after the end of the calendar"));
    }
    let property = parse_line(&line)?;
    match property.name.as_str() {
      "BEGIN" => {
        if stack.len() >= limits.max_depth {
          return Err(IcalError::Limit("components nested too deeply"));
        }
        components += 1;
        if components > limits.max_components {
          return Err(IcalError::Limit("too many components"));
        }
        stack.push(Component::new(&component_name(&property.value)?));
      },
      "END" => {
        let name = component_name(&property.value)?;
        let component = stack.pop().ok_or(IcalError::Malformed("END without BEGIN"))?;
        if component.name != name {
          return Err(IcalError::Malformed("mismatched END"));
        }
        match stack.last_mut() {
          Some(parent) => parent.components.push(component),
          None => maybe_root = Some(component),
        }
      },
      _ => {
        properties += 1;
        if properties > limits.max_properties {
          return Err(IcalError::Limit("too many properties"));
        }
        stack
          .last_mut()
          .ok_or(IcalError::Malformed("property outside of a component"))?
          .properties
          .push(property);
      },
    }
  }
  if !stack.is_empty() {
    return Err(IcalError::Malformed("unterminated component"));
  }
  maybe_root.ok_or(IcalError::Malformed("no component"))
}

/// Undoes `TEXT` escapes: `\\`, `\;`, `\,`, `\n` / `\N`.
pub fn unescape_text(value: &str) -> String {
  let mut out = String::with_capacity(value.len());
  let mut characters = value.chars();
  while let Some(character) = characters.next() {
    if character != '\\' {
      out.push(character);
      continue;
    }
    match characters.next() {
      Some('n' | 'N') => out.push('\n'),
      Some(other) => out.push(other),
      None => out.push('\\'),
    }
  }
  out
}

/// Escapes text for a `TEXT` value.
pub fn escape_text(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for character in text.chars() {
    match character {
      '\\' => out.push_str("\\\\"),
      ';' => out.push_str("\\;"),
      ',' => out.push_str("\\,"),
      '\n' => out.push_str("\\n"),
      '\r' => {},
      other => out.push(other),
    }
  }
  out
}

/// Splits into logical lines, joining folded continuation lines.
fn unfold(text: &str) -> impl Iterator<Item = Result<String, IcalError>> + '_ {
  let mut lines = text
    .split('\n')
    .map(|line| line.strip_suffix('\r').unwrap_or(line))
    .peekable();
  std::iter::from_fn(move || {
    let first = lines.next()?;
    let mut line = first.to_owned();
    while let Some(next) = lines.peek() {
      match next.strip_prefix([' ', '\t']) {
        Some(rest) => {
          line.push_str(rest);
          lines.next();
        },
        None => break,
      }
    }
    // Control characters other than HTAB are not allowed (RFC 5545 §3.1).
    if line
      .chars()
      .any(|character| character.is_control() && character != '\t')
    {
      return Some(Err(IcalError::Malformed("control character in content line")));
    }
    Some(Ok(line))
  })
}

fn component_name(value: &str) -> Result<String, IcalError> {
  if value.is_empty() || value.len() > MAX_NAME_LEN || !is_name(value) {
    return Err(IcalError::Malformed("invalid component name"));
  }
  Ok(value.to_ascii_uppercase())
}

fn is_name(text: &str) -> bool {
  text
    .bytes()
    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Parses `name *(";" param) ":" value`.
fn parse_line(line: &str) -> Result<Property, IcalError> {
  let name_end = line
    .find([';', ':'])
    .ok_or(IcalError::Malformed("content line without ':'"))?;
  let name = &line[..name_end];
  if name.is_empty() || name.len() > MAX_NAME_LEN || !is_name(name) {
    return Err(IcalError::Malformed("invalid property name"));
  }
  let mut parameters = Vec::new();
  let mut rest = &line[name_end..];
  while let Some(after) = rest.strip_prefix(';') {
    if parameters.len() >= MAX_PARAMETERS {
      return Err(IcalError::Limit("too many parameters"));
    }
    let equals = after
      .find('=')
      .ok_or(IcalError::Malformed("parameter without '='"))?;
    let parameter_name = &after[..equals];
    if parameter_name.is_empty() || parameter_name.len() > MAX_NAME_LEN || !is_name(parameter_name) {
      return Err(IcalError::Malformed("invalid parameter name"));
    }
    let (values, remaining) = parse_parameter_values(&after[equals + 1..])?;
    parameters.push(Parameter {
      name: parameter_name.to_ascii_uppercase(),
      values,
    });
    rest = remaining;
  }
  let value = rest
    .strip_prefix(':')
    .ok_or(IcalError::Malformed("content line without ':'"))?;
  Ok(Property {
    name: name.to_ascii_uppercase(),
    parameters,
    value: value.to_owned(),
  })
}

/// Parses `param-value *("," param-value)` and returns the remaining input.
fn parse_parameter_values(mut input: &str) -> Result<(Vec<String>, &str), IcalError> {
  let mut values = Vec::new();
  loop {
    if values.len() >= MAX_PARAMETERS {
      return Err(IcalError::Limit("too many parameter values"));
    }
    if let Some(quoted) = input.strip_prefix('"') {
      let end = quoted
        .find('"')
        .ok_or(IcalError::Malformed("unterminated quoted parameter"))?;
      values.push(quoted[..end].to_owned());
      input = &quoted[end + 1..];
    } else {
      let end = input.find([',', ';', ':']).unwrap_or(input.len());
      values.push(input[..end].to_owned());
      input = &input[end..];
    }
    match input.strip_prefix(',') {
      Some(next) => input = next,
      None => return Ok((values, input)),
    }
  }
}

/// Writes a component and its children. Depth is bounded by how components are made: the parser's
/// limit, or the mapping's fixed shape.
fn write_component(component: &Component, out: &mut String) {
  write_line(&format!("BEGIN:{}", component.name), out);
  for property in &component.properties {
    write_line(&property_line(property), out);
  }
  for child in &component.components {
    write_component(child, out);
  }
  write_line(&format!("END:{}", component.name), out);
}

fn property_line(property: &Property) -> String {
  let mut line = property.name.clone();
  for parameter in &property.parameters {
    line.push(';');
    line.push_str(&parameter.name);
    line.push('=');
    let values: Vec<String> = parameter
      .values
      .iter()
      .map(|value| quote_parameter(value))
      .collect();
    line.push_str(&values.join(","));
  }
  line.push(':');
  line.push_str(&property.value);
  line
}

/// Quotes a parameter value that contains a separator; a double quote can't be represented and is
/// dropped (RFC 5545 §3.2), and so are control characters.
fn quote_parameter(value: &str) -> String {
  // Control characters would end the content line (a display name from elsewhere).
  let clean: String = value
    .chars()
    .filter(|character| *character != '"' && !character.is_control())
    .collect();
  if clean.contains([':', ';', ',']) {
    format!("\"{clean}\"")
  } else {
    clean
  }
}

/// Appends a content line, folded at 75 octets on character boundaries, with CRLF.
fn write_line(line: &str, out: &mut String) {
  let mut octets = 0;
  for character in line.chars() {
    let width = character.len_utf8();
    if octets + width > FOLD_OCTETS {
      out.push_str("\r\n ");
      octets = 1;
    }
    out.push(character);
    octets += width;
  }
  out.push_str("\r\n");
}

#[cfg(test)]
mod tests {
  use super::*;

  const SMALL: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nSUMMARY;LANGUAGE=en:Hello\\, world\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

  mod parsing {
    use super::*;

    #[test]
    fn a_calendar_parses_into_a_tree() {
      let root = parse(SMALL, &ParseLimits::default()).unwrap();
      assert_eq!(root.name, "VCALENDAR");
      let event = &root.components[0];
      assert_eq!(event.name, "VEVENT");
      let summary = event.property("SUMMARY").unwrap();
      assert_eq!(summary.parameter("LANGUAGE"), Some("en"));
      assert_eq!(summary.text(), "Hello, world");
    }

    #[test]
    fn folded_lines_are_joined() {
      let text = "BEGIN:VCALENDAR\r\nX-LONG:ab\r\n c\r\n\td\r\nEND:VCALENDAR\r\n";
      let root = parse(text, &ParseLimits::default()).unwrap();
      assert_eq!(root.property("X-LONG").unwrap().value, "abcd");
    }

    #[test]
    fn quoted_parameters_keep_separators() {
      let text = "BEGIN:VCALENDAR\r\nATTENDEE;CN=\"Doe, Jane\";ROLE=REQ-PARTICIPANT:mailto:jane@example.com\r\nEND:VCALENDAR\r\n";
      let root = parse(text, &ParseLimits::default()).unwrap();
      let attendee = root.property("ATTENDEE").unwrap();
      assert_eq!(attendee.parameter("CN"), Some("Doe, Jane"));
      assert_eq!(attendee.value, "mailto:jane@example.com");
    }
  }

  mod hostile_input {
    use super::*;

    #[test]
    fn empty_text_is_refused() {
      assert_eq!(
        parse("", &ParseLimits::default()),
        Err(IcalError::Malformed("no component"))
      );
      assert_eq!(
        parse("\r\n\r\n", &ParseLimits::default()),
        Err(IcalError::Malformed("no component"))
      );
    }

    #[test]
    fn truncated_text_is_refused() {
      let truncated = &SMALL[..SMALL.len() / 2];
      assert!(parse(truncated, &ParseLimits::default()).is_err());
    }

    #[test]
    fn oversized_text_is_refused_before_parsing() {
      let limits = ParseLimits {
        max_bytes: 16,
        ..ParseLimits::default()
      };
      assert_eq!(parse(SMALL, &limits), Err(IcalError::TooLarge { max_bytes: 16 }));
    }

    #[test]
    fn deep_nesting_is_refused() {
      let mut text = String::new();
      for _ in 0..20 {
        text.push_str("BEGIN:X\r\n");
      }
      assert_eq!(
        parse(&text, &ParseLimits::default()),
        Err(IcalError::Limit("components nested too deeply"))
      );
    }

    #[test]
    fn too_many_components_are_refused() {
      let mut text = String::from("BEGIN:VCALENDAR\r\n");
      for _ in 0..20 {
        text.push_str("BEGIN:VEVENT\r\nEND:VEVENT\r\n");
      }
      text.push_str("END:VCALENDAR\r\n");
      let limits = ParseLimits {
        max_components: 10,
        ..ParseLimits::default()
      };
      assert_eq!(
        parse(&text, &limits),
        Err(IcalError::Limit("too many components"))
      );
    }

    #[test]
    fn malformed_lines_are_refused() {
      for text in [
        "BEGIN:VCALENDAR\r\nNOCOLON\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nBAD NAME:x\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nX;P:x\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nX;P=\"open:x\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nEND:VEVENT\r\n",
        "END:VCALENDAR\r\n",
        "SUMMARY:outside\r\n",
        "BEGIN:VCALENDAR\r\nX:a\u{0}b\r\nEND:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\nBEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n",
      ] {
        assert!(parse(text, &ParseLimits::default()).is_err(), "{text:?}");
      }
    }

    #[test]
    fn many_parameters_are_refused() {
      let parameters = ";A=1".repeat(MAX_PARAMETERS + 1);
      let text = format!("BEGIN:VCALENDAR\r\nX{parameters}:v\r\nEND:VCALENDAR\r\n");
      assert_eq!(
        parse(&text, &ParseLimits::default()),
        Err(IcalError::Limit("too many parameters"))
      );
    }
  }

  mod writing {
    use super::*;

    #[test]
    fn text_escapes_round_trip() {
      let text = "a\\b;c,d\ne";
      assert_eq!(unescape_text(&escape_text(text)), text);
      assert_eq!(escape_text(text), "a\\\\b\\;c\\,d\\ne");
    }

    #[test]
    fn long_lines_fold_on_character_boundaries_and_parse_back() {
      let mut root = Component::new("VCALENDAR");
      let summary = "ä".repeat(100);
      root
        .properties
        .push(Property::new("SUMMARY", escape_text(&summary)).with_parameter("X-NOTE", "a:b"));
      let text = root.to_ical();
      assert!(text.split("\r\n").all(|line| line.len() <= FOLD_OCTETS));
      let parsed = parse(&text, &ParseLimits::default()).unwrap();
      assert_eq!(parsed, root);
    }
  }
}
