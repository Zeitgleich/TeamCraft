//! The look of TeamCraft's HTML mail (meeting invitations, reminder mails): simple inline styles
//! that Outlook, Gmail and Apple Mail show alike, in light and dark; no images, nothing loaded from
//! elsewhere, no tracking. Every text from people goes through [`escape_html`].

use teamcraft_proto::is_brand_hex_color;

/// Links without a brand colour.
const DEFAULT_LINK_COLOR: &str = "#005dfc";
/// The system fonts every mail program has.
const FONT_STACK: &str = "-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif";

/// The separator line around an invitation's meeting block (as the large calendar vendors draw it).
pub const SEPARATOR: &str =
  "________________________________________________________________________________";

/// The start of a mail's HTML document up to the opened `<body>`, in `language`.
pub fn document_start(language: &str) -> String {
  format!(
    "<!DOCTYPE html>\n<html lang=\"{}\"><head><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\"></head>\n<body style=\"font-family:{FONT_STACK};font-size:14px;line-height:1.45\">\n",
    escape_html(language)
  )
}

/// The end of the document [`document_start`] opened.
pub const DOCUMENT_END: &str = "</body></html>\n";

/// The colour of links: the brand's when it is a colour, else the default.
pub fn link_color(maybe_brand_color: Option<&str>) -> &str {
  maybe_brand_color
    .filter(|color| is_brand_hex_color(color))
    .unwrap_or(DEFAULT_LINK_COLOR)
}

/// A link; a value that isn't an http(s) URL stays text.
pub fn link(url: &str, text: &str, color: &str, style: &str) -> String {
  let is_web = url.starts_with("https://") || url.starts_with("http://");
  if !is_web {
    return escape_html(text);
  }
  format!(
    "<a href=\"{}\" style=\"color:{color};text-decoration:underline;{style}\">{}</a>",
    escape_html(url),
    escape_html(text)
  )
}

/// Text as an HTML paragraph's content: escaped, line breaks kept.
pub fn paragraph(text: &str) -> String {
  escape_html(text).replace("\r\n", "\n").replace('\n', "<br>\n")
}

/// Text for HTML content or an attribute value.
pub fn escape_html(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for character in text.chars() {
    match character {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      other => out.push(other),
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn markup_and_quotes_are_escaped() {
    assert_eq!(
      escape_html("<b a=\"x\">'&'</b>"),
      "&lt;b a=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/b&gt;"
    );
    assert_eq!(paragraph("a\r\nb<"), "a<br>\nb&lt;");
  }

  #[test]
  fn only_web_addresses_become_links_and_the_colour_must_be_one() {
    assert_eq!(link("javascript:alert(1)", "x<", "#000", ""), "x&lt;");
    assert!(
      link("https://example.com/?a=1&b=2", "Join", "#123456", "")
        .contains("href=\"https://example.com/?a=1&amp;b=2\"")
    );
    assert_eq!(link_color(Some("#123456")), "#123456");
    assert_eq!(link_color(Some("red;background:url(x)")), DEFAULT_LINK_COLOR);
    assert_eq!(link_color(None), DEFAULT_LINK_COLOR);
  }
}
