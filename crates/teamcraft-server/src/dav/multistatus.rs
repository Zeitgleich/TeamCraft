//! `207 Multi-Status` answers (RFC 4918 §13): one `response` per resource, its properties grouped
//! by status.

use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use super::request::PropName;
use super::xml;

/// The properties of one resource: found ones with their value, missing ones by name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PropResponse {
  pub href: String,
  pub found: Vec<(PropName, String)>,
  pub missing: Vec<PropName>,
}

/// A `multistatus` body being written.
#[derive(Debug, Clone, Default)]
pub struct Multistatus {
  body: String,
  maybe_sync_token: Option<String>,
}

impl Multistatus {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn push(&mut self, response: &PropResponse) {
    self.body.push_str("<d:response><d:href>");
    self.body.push_str(&xml::escape(&response.href));
    self.body.push_str("</d:href>");
    if !response.found.is_empty() || response.missing.is_empty() {
      self.body.push_str("<d:propstat><d:prop>");
      for (name, value) in &response.found {
        self
          .body
          .push_str(&xml::element(&name.namespace, &name.name, Some(value)));
      }
      self.body.push_str("</d:prop>");
      self.push_status_line(StatusCode::OK);
      self.body.push_str("</d:propstat>");
    }
    if !response.missing.is_empty() {
      self.push_props(&response.missing, StatusCode::NOT_FOUND);
    }
    self.body.push_str("</d:response>");
  }

  /// A resource answered by status alone (a multiget's unknown href, a sync's removed resource).
  pub fn push_status(&mut self, href: &str, code: StatusCode) {
    self.body.push_str("<d:response><d:href>");
    self.body.push_str(&xml::escape(href));
    self.body.push_str("</d:href>");
    self.push_status_line(code);
    self.body.push_str("</d:response>");
  }

  /// Every property of a `PROPPATCH` refused.
  pub fn push_forbidden_props(&mut self, href: &str, names: &[PropName]) {
    self.body.push_str("<d:response><d:href>");
    self.body.push_str(&xml::escape(href));
    self.body.push_str("</d:href>");
    self.push_props(names, StatusCode::FORBIDDEN);
    self.body.push_str("</d:response>");
  }

  pub fn set_sync_token(&mut self, token: &str) {
    self.maybe_sync_token = Some(token.to_owned());
  }

  fn push_props(&mut self, names: &[PropName], code: StatusCode) {
    self.body.push_str("<d:propstat><d:prop>");
    for name in names {
      self
        .body
        .push_str(&xml::element(&name.namespace, &name.name, None));
    }
    self.body.push_str("</d:prop>");
    self.push_status_line(code);
    self.body.push_str("</d:propstat>");
  }

  fn push_status_line(&mut self, code: StatusCode) {
    self.body.push_str("<d:status>HTTP/1.1 ");
    self.body.push_str(code.as_str());
    self.body.push(' ');
    self.body.push_str(code.canonical_reason().unwrap_or(""));
    self.body.push_str("</d:status>");
  }
}

impl IntoResponse for Multistatus {
  fn into_response(self) -> Response {
    let mut body = format!(
      "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<d:multistatus{}>",
      xml::root_namespaces()
    );
    body.push_str(&self.body);
    if let Some(token) = &self.maybe_sync_token {
      body.push_str("<d:sync-token>");
      body.push_str(&xml::escape(token));
      body.push_str("</d:sync-token>");
    }
    body.push_str("</d:multistatus>");
    (
      StatusCode::MULTI_STATUS,
      [(
        CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
      )],
      body,
    )
      .into_response()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::dav::xml::{NS_DAV, XmlLimits, parse};

  #[tokio::test]
  async fn an_answer_is_well_formed_xml_with_found_and_missing_props() {
    let mut answer = Multistatus::new();
    answer.push(&PropResponse {
      href: "/dav/a&b/".into(),
      found: vec![(
        PropName::new(NS_DAV, "displayname"),
        xml::escape("A <&> B").into_owned(),
      )],
      missing: vec![PropName::new("urn:other", "thing")],
    });
    answer.push_status("/dav/gone.ics", StatusCode::NOT_FOUND);
    answer.set_sync_token("urn:x-teamcraft:calendar-sync:1.5");
    let response = answer.into_response();
    assert_eq!(response.status(), StatusCode::MULTI_STATUS);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let root = parse(&body, &XmlLimits::default()).unwrap();
    assert!(root.is(NS_DAV, "multistatus"));
    assert_eq!(root.children_named(NS_DAV, "response").count(), 2);
    let first = root.child(NS_DAV, "response").unwrap();
    assert_eq!(first.child(NS_DAV, "href").unwrap().text, "/dav/a&b/");
    assert_eq!(first.children_named(NS_DAV, "propstat").count(), 2);
    assert_eq!(
      root.child(NS_DAV, "sync-token").unwrap().text,
      "urn:x-teamcraft:calendar-sync:1.5"
    );
  }
}
