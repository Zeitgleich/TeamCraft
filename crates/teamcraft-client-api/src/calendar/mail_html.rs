//! The look of TeamCraft's HTML mail (meeting invitations, reminder mails): a light card with its
//! own text and background colours on every block, so it reads the same in light and dark mail
//! programs and in Outlook, never relying on the program's dark mode. Inline styles and tables
//! only, the system fonts, no images, nothing loaded from elsewhere, no tracking. Every text from
//! people goes through [`escape_html`].
//!
//! A mail is [`document_start`], its blocks ([`heading`], [`line`], [`meeting_block`], …) and
//! [`DOCUMENT_END`].

use teamcraft_proto::is_brand_hex_color;

/// Links and buttons without a brand colour.
const DEFAULT_LINK_COLOR: &str = "#005dfc";
/// The system fonts every mail program has.
const FONT_STACK: &str = "-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif";
/// The card's text and background, set on every block (a program in dark mode keeps them).
const TEXT_COLOR: &str = "#1f1f1f";
const BACKGROUND_COLOR: &str = "#ffffff";
/// Labels and the footer: 5.7:1 on the background.
const MUTED_COLOR: &str = "#5f6368";
/// Separator lines.
const RULE_COLOR: &str = "#dadce0";
/// The widest the card gets.
const MAX_WIDTH_PX: u32 = 600;

/// The separator line around an invitation's meeting block in the plain text (as the large
/// calendar vendors draw it).
pub const SEPARATOR: &str =
  "________________________________________________________________________________";

/// The end of the document [`document_start`] opened.
pub const DOCUMENT_END: &str = "</td></tr></table>\n</td></tr></table>\n</body></html>\n";

/// The meeting block of a mail: the join button between two separator lines, and small links below.
pub struct MeetingBlock<'a> {
  /// "TeamCraft meeting", above the button.
  pub heading: &'a str,
  pub join_url: &'a str,
  /// "Join meeting".
  pub join_label: &'a str,
  /// `#rrggbb` of the button; the default without one.
  pub maybe_color: Option<&'a str>,
  /// Text lines below the button (a meeting code), label and value.
  pub details: Vec<(&'a str, &'a str)>,
  /// Small links below, text and URL ("Help", "Meeting options").
  pub links: Vec<(&'a str, &'a str)>,
}

/// The start of a mail's HTML document up to the opened card, in `language`.
pub fn document_start(language: &str) -> String {
  let text = format!("color:{TEXT_COLOR};background-color:{BACKGROUND_COLOR}");
  format!(
    "<!DOCTYPE html>\n<html lang=\"{}\"><head><meta charset=\"utf-8\">\
     <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
     <meta name=\"color-scheme\" content=\"light\"><meta name=\"supported-color-schemes\" content=\"light\"></head>\n\
     <body style=\"margin:0;padding:0;{text}\">\n\
     <table role=\"presentation\" width=\"100%\" cellspacing=\"0\" cellpadding=\"0\" border=\"0\" bgcolor=\"{BACKGROUND_COLOR}\" style=\"border-collapse:collapse;{text}\"><tr><td align=\"left\" style=\"padding:24px 16px;{text}\">\n\
     <table role=\"presentation\" width=\"100%\" cellspacing=\"0\" cellpadding=\"0\" border=\"0\" bgcolor=\"{BACKGROUND_COLOR}\" style=\"max-width:{MAX_WIDTH_PX}px;border-collapse:collapse;{text}\"><tr><td style=\"font-family:{FONT_STACK};font-size:15px;line-height:1.5;{text}\">\n",
    escape_html(language)
  )
}

/// The title of the mail.
pub fn heading(text: &str) -> String {
  format!(
    "<h1 style=\"margin:0 0 8px;font-size:22px;line-height:1.3;font-weight:600;color:{TEXT_COLOR}\">{}</h1>\n",
    escape_html(text)
  )
}

/// A short status line above the title ("This meeting has been cancelled.").
pub fn status(text: &str) -> String {
  format!(
    "<p style=\"margin:0 0 16px;font-size:15px;font-weight:600;color:{TEXT_COLOR}\">{}</p>\n",
    paragraph(text)
  )
}

/// A line of the entry (its time).
pub fn line(text: &str) -> String {
  format!(
    "<p style=\"margin:0 0 4px;color:{TEXT_COLOR}\">{}</p>\n",
    escape_html(text)
  )
}

/// A line with a label ("Organizer: Olive").
pub fn labelled_line(label: &str, value: &str) -> String {
  format!(
    "<p style=\"margin:0 0 4px;color:{TEXT_COLOR}\"><span style=\"color:{MUTED_COLOR}\">{}:</span> {}</p>\n",
    escape_html(label),
    escape_html(value)
  )
}

/// Text people wrote (a description), line breaks kept.
pub fn text_block(text: &str) -> String {
  format!(
    "<p style=\"margin:16px 0 0;color:{TEXT_COLOR}\">{}</p>\n",
    paragraph(text)
  )
}

/// The meeting block: separator, heading, join button, details, small links, separator.
pub fn meeting_block(block: &MeetingBlock<'_>) -> String {
  let color = link_color(block.maybe_color);
  let mut out = rule("24px 0 20px");
  out.push_str(&format!(
    "<p style=\"margin:0 0 12px;font-size:17px;font-weight:600;color:{TEXT_COLOR}\">{}</p>\n",
    escape_html(block.heading)
  ));
  out.push_str(&button(block.join_url, block.join_label, color));
  for (label, value) in &block.details {
    out.push_str(&labelled_line(label, value));
  }
  out.push_str(&small_links(&block.links, color));
  out.push_str(&rule("20px 0 0"));
  out
}

/// A row of small links ("Help · Meeting options"); nothing without links.
pub fn small_links(links: &[(&str, &str)], color: &str) -> String {
  let links: Vec<String> = links
    .iter()
    .map(|(text, url)| link(url, text, color, ""))
    .collect();
  if links.is_empty() {
    return String::new();
  }
  format!(
    "<p style=\"margin:12px 0 0;font-size:13px;color:{MUTED_COLOR}\">{}</p>\n",
    links.join(" &middot; ")
  )
}

/// The small print at the end, after a separator.
pub fn footer(text: &str) -> String {
  let mut out = rule("24px 0 12px");
  out.push_str(&format!(
    "<p style=\"margin:0;font-size:12px;color:{MUTED_COLOR}\">{}</p>\n",
    escape_html(text)
  ));
  out
}

/// A button-like link: the brand colour as background, its text black or white, whichever reads.
/// A value that isn't an http(s) URL stays text.
pub fn button(url: &str, text: &str, color: &str) -> String {
  if !is_web(url) {
    return line(text);
  }
  let text_color = text_on(color);
  format!(
    "<table role=\"presentation\" cellspacing=\"0\" cellpadding=\"0\" border=\"0\" style=\"border-collapse:separate;margin:0 0 12px\"><tr>\
     <td bgcolor=\"{color}\" style=\"border-radius:6px;background-color:{color}\">\
     <a href=\"{}\" style=\"display:inline-block;padding:10px 20px;font-family:{FONT_STACK};font-size:15px;font-weight:600;line-height:1.2;color:{text_color};background-color:{color};border-radius:6px;text-decoration:none\">{}</a>\
     </td></tr></table>\n",
    escape_html(url),
    escape_html(text)
  )
}

/// The colour of links: the brand's when it is a colour, else the default.
pub fn link_color(maybe_brand_color: Option<&str>) -> &str {
  maybe_brand_color
    .filter(|color| is_brand_hex_color(color))
    .unwrap_or(DEFAULT_LINK_COLOR)
}

/// A link; a value that isn't an http(s) URL stays text.
pub fn link(url: &str, text: &str, color: &str, style: &str) -> String {
  if !is_web(url) {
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

fn is_web(url: &str) -> bool {
  url.starts_with("https://") || url.starts_with("http://")
}

/// A separator line with `margin`.
fn rule(margin: &str) -> String {
  format!(
    "<table role=\"presentation\" width=\"100%\" cellspacing=\"0\" cellpadding=\"0\" border=\"0\" style=\"border-collapse:collapse;margin:{margin}\"><tr><td style=\"border-top:1px solid {RULE_COLOR};font-size:0;line-height:0;height:1px\">&nbsp;</td></tr></table>\n"
  )
}

/// Black or white, whichever has more contrast on `color` (`#rrggbb`; white for anything else).
fn text_on(color: &str) -> &'static str {
  let channel = |index: usize| {
    color
      .get(index..index + 2)
      .and_then(|hex| u8::from_str_radix(hex, 16).ok())
      .map(|value| {
        let value = f64::from(value) / 255.0;
        if value <= 0.039_28 {
          value / 12.92
        } else {
          ((value + 0.055) / 1.055).powf(2.4)
        }
      })
  };
  match (channel(1), channel(3), channel(5)) {
    (Some(red), Some(green), Some(blue)) => {
      let luminance = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
      // Contrast with white (1.05 / (L + 0.05)) against contrast with black ((L + 0.05) / 0.05).
      if 1.05 / (luminance + 0.05) >= (luminance + 0.05) / 0.05 {
        "#ffffff"
      } else {
        "#000000"
      }
    },
    _ => "#ffffff",
  }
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
    assert!(!button("javascript:alert(1)", "Join", "#123456").contains("href"));
  }

  #[test]
  fn the_button_text_reads_on_its_colour() {
    assert_eq!(text_on("#005dfc"), "#ffffff");
    assert_eq!(text_on("#0b7f78"), "#ffffff");
    assert_eq!(text_on("#ffd60a"), "#000000");
    assert_eq!(text_on("#ffffff"), "#000000");
    assert!(button("https://x.example/m", "Join", "#ffd60a").contains("color:#000000"));
  }

  #[test]
  fn every_block_sets_its_own_text_colour_on_a_light_background() {
    let start = document_start("en");
    assert!(start.contains("<meta name=\"color-scheme\" content=\"light\">"));
    assert!(start.contains("bgcolor=\"#ffffff\""));
    for block in [heading("T"), line("L"), labelled_line("A", "B"), text_block("D")] {
      assert!(block.contains(&format!("color:{TEXT_COLOR}")), "{block}");
    }
  }
}
