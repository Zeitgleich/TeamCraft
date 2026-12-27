//! Formatting a page's text (e2ee.md §4.11): the rules the desktop and web editor
//! (`teamcraft-ui`) and the phones (`teamcraft-ffi`) share for text typed with formatting picked
//! before it, and for links.

use std::ops::Range;

use url::Url;

use super::editor::utf16_len;
use super::{Block, CanvasDoc, Focus, InlineMark, Typed, byte_offset, is_page_link, typed_range};
use crate::markdown::with_scheme;

/// A link in a block's text: where it is (UTF-16 units) and its address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkAt<'a> {
  pub start: u32,
  pub end: u32,
  pub url: &'a str,
}

impl Block {
  /// The link a caret stands in or at an end of, or the first one a selection touches
  /// (`start..end` in UTF-16 units), with all of its text: a link with a bold word in it is one.
  pub fn link_in(&self, start: u32, end: u32) -> Option<LinkAt<'_>> {
    let (from, to) = (byte_offset(&self.text, start), byte_offset(&self.text, end));
    let is_touched = |link: &Range<usize>| {
      if from == to {
        link.start <= from && from <= link.end
      } else {
        link.start < to && from < link.end
      }
    };
    let (range, url) = self.links().into_iter().find(|(range, _)| is_touched(range))?;
    Some(LinkAt {
      start: utf16_len(&self.text[..range.start]),
      end: utf16_len(&self.text[..range.end]),
      url,
    })
  }

  /// The links of the text in bytes, neighbouring spans of one address joined.
  fn links(&self) -> Vec<(Range<usize>, &str)> {
    let mut links: Vec<(Range<usize>, &str)> = Vec::new();
    for span in &self.spans {
      let Some(url) = span.style.maybe_link.as_deref() else {
        continue;
      };
      match links.last_mut() {
        Some((range, last)) if *last == url && range.end == span.start => range.end = span.end,
        _ => links.push((span.start..span.end, url)),
      }
    }
    links
  }
}

impl CanvasDoc {
  /// Gives what was just typed in a block, whose text was `old` before, the formatting picked for
  /// it at the caret (a formatting and whether it is on).
  pub fn mark_typed(&mut self, id: &str, old: &str, marks: &[(InlineMark, bool)]) -> Vec<Vec<u8>> {
    if marks.is_empty() {
      return Vec::new();
    }
    let Some(block) = self.block(id).filter(|block| !block.kind.is_code()) else {
      return Vec::new();
    };
    let Some((start, end)) = typed_range(old, &block.text) else {
      return Vec::new();
    };
    marks
      .iter()
      .filter_map(|(mark, is_on)| self.set_mark(id, start, end, *mark, *is_on))
      .collect()
  }

  /// The link dialog's "Save": links `start..end` (UTF-16 units) to `url`. With only a caret,
  /// `label` goes in there as the link's text; without one the link the caret stands in gets the
  /// new address, and where there is none the address itself goes in. Nothing for an address
  /// [`is_page_link`] refuses, and in code.
  pub fn apply_link(&mut self, id: &str, start: u32, end: u32, url: &str, label: &str) -> Typed {
    let Some(block) = self.block(id).filter(|block| !block.kind.is_code()) else {
      return Typed::default();
    };
    if !is_page_link(url) {
      return Typed::default();
    }
    if start != end {
      return Typed {
        updates: self.set_link(id, start, end, Some(url)).into_iter().collect(),
        maybe_focus: None,
      };
    }
    let label = label.trim();
    if label.is_empty()
      && let Some(LinkAt { start, end, .. }) = block.link_in(start, end)
    {
      return Typed {
        updates: self.set_link(id, start, end, Some(url)).into_iter().collect(),
        maybe_focus: None,
      };
    }
    let inserted = if label.is_empty() { url } else { label };
    let at = byte_offset(&block.text, start);
    let text = format!("{}{inserted}{}", &block.text[..at], &block.text[at..]);
    // Counted from where the text really was split: a caret inside a wide character is moved.
    let start = utf16_len(&block.text[..at]);
    let after = start + utf16_len(inserted);
    let typing = self.set_text(id, &text);
    let linking = self.set_link(id, start, after, Some(url));
    Typed {
      updates: typing.into_iter().chain(linking).collect(),
      maybe_focus: Some(Focus {
        block: id.to_owned(),
        caret: after,
      }),
    }
  }

  /// Takes the link away: from the selection, or all of the link a caret stands in.
  pub fn remove_link(&mut self, id: &str, start: u32, end: u32) -> Option<Vec<u8>> {
    let (start, end) = if start == end {
      let block = self.block(id)?;
      let link = block.link_in(start, end)?;
      (link.start, link.end)
    } else {
      (start, end)
    };
    self.set_link(id, start, end, None)
  }
}

/// The address a user typed for a link, as it is stored: `example.com` means
/// `https://example.com`. `None` when it is no address or a page may not link there
/// ([`is_page_link`]).
pub fn page_link(typed: &str) -> Option<String> {
  let url = with_scheme(typed.trim());
  // `javascript:x` got a scheme too, but has no host and port.
  (is_page_link(&url) && Url::parse(&url).is_ok()).then_some(url)
}

#[cfg(test)]
mod tests {
  use super::super::{BlockKind, TextSpan, TextStyle};
  use super::*;

  const URL: &str = "https://example.com";
  const OTHER_URL: &str = "https://example.com/other";

  #[test]
  fn text_typed_with_a_picked_formatting_gets_it_and_nothing_else_does() {
    let (mut doc, id) = page("one ");
    doc.set_text(&id, "one two").unwrap();

    let updates = doc.mark_typed(&id, "one ", &[(InlineMark::Bold, true), (InlineMark::Code, true)]);

    assert_eq!(updates.len(), 2);
    let block = doc.block(&id).unwrap();
    assert!(block.has_mark(4, 7, InlineMark::Bold));
    assert!(block.has_mark(4, 7, InlineMark::Code));
    assert!(!block.has_mark(0, 4, InlineMark::Bold));
  }

  #[test]
  fn a_formatting_picked_off_ends_the_bold_text_before_the_caret() {
    let (mut doc, id) = page("one");
    doc.set_mark(&id, 0, 3, InlineMark::Bold, true).unwrap();
    doc.set_text(&id, "one two").unwrap();

    doc.mark_typed(&id, "one", &[(InlineMark::Bold, false)]);

    let block = doc.block(&id).unwrap();
    assert!(block.has_mark(0, 3, InlineMark::Bold));
    assert!(!block.has_mark(3, 7, InlineMark::Bold));
  }

  #[test]
  fn deleting_and_code_take_no_formatting() {
    let (mut doc, id) = page("one");
    doc.set_text(&id, "on").unwrap();
    assert!(doc.mark_typed(&id, "one", &[(InlineMark::Bold, true)]).is_empty());
    doc.set_kind(&id, BlockKind::Code).unwrap();
    doc.set_text(&id, "onto").unwrap();
    assert!(doc.mark_typed(&id, "on", &[(InlineMark::Bold, true)]).is_empty());
  }

  #[test]
  fn the_link_at_a_caret_is_found_at_both_of_its_ends() {
    let block = linked();
    let link = LinkAt {
      start: 4,
      end: 8,
      url: URL,
    };
    assert_eq!(block.link_in(6, 6), Some(link.clone()));
    assert_eq!(block.link_in(4, 4), Some(link.clone()));
    assert_eq!(block.link_in(8, 8), Some(link.clone()));
    assert_eq!(block.link_in(2, 2), None);
    assert_eq!(block.link_in(0, 5), Some(link));
    // A selection that starts right behind the link isn't in it.
    assert_eq!(block.link_in(8, 12), None);
  }

  #[test]
  fn a_link_with_a_bold_word_is_one_link() {
    let (mut doc, id) = page("see the docs");
    doc.set_link(&id, 4, 12, Some(URL)).unwrap();
    doc.set_mark(&id, 8, 12, InlineMark::Bold, true).unwrap();

    let block = doc.block(&id).unwrap();
    assert_eq!(
      block.link_in(5, 5).map(|link| (link.start, link.end)),
      Some((4, 12))
    );

    doc.remove_link(&id, 5, 5).unwrap();
    let block = doc.block(&id).unwrap();
    assert_eq!(block.link_in(0, 12), None);
    assert!(block.has_mark(8, 12, InlineMark::Bold));
  }

  #[test]
  fn a_link_goes_on_the_selection_or_in_at_the_caret() {
    let (mut doc, id) = page("see docs");
    assert_eq!(doc.apply_link(&id, 4, 8, URL, "").maybe_focus, None);
    assert_eq!(doc.block(&id).unwrap().link_in(4, 8).unwrap().url, URL);

    let (mut doc, id) = page("😀 see ");
    let typed = doc.apply_link(&id, 7, 7, URL, " docs ");
    assert_eq!(typed.maybe_focus.unwrap().caret, 11);
    let block = doc.block(&id).unwrap();
    assert_eq!(block.text, "😀 see docs");
    assert_eq!(
      block.link_in(7, 11).map(|link| (link.start, link.end)),
      Some((7, 11))
    );

    let (mut doc, id) = page("");
    doc.apply_link(&id, 0, 0, URL, " ");
    assert_eq!(doc.block(&id).unwrap().text, URL);
  }

  #[test]
  fn saving_at_a_caret_in_a_link_changes_its_address() {
    let (mut doc, id) = page("see docs");
    doc.set_link(&id, 4, 8, Some(URL)).unwrap();

    doc.apply_link(&id, 6, 6, OTHER_URL, "");

    let block = doc.block(&id).unwrap();
    assert_eq!(block.text, "see docs");
    assert_eq!(block.link_in(6, 6).unwrap().url, OTHER_URL);
  }

  #[test]
  fn no_link_to_another_scheme_and_none_in_code() {
    let (mut doc, id) = page("docs");
    assert!(
      doc
        .apply_link(&id, 0, 4, "javascript:alert(1)", "")
        .updates
        .is_empty()
    );
    assert!(
      doc
        .apply_link(&id, 0, 0, "javascript:alert(1)", "x")
        .updates
        .is_empty()
    );
    doc.set_kind(&id, BlockKind::Code).unwrap();
    assert!(doc.apply_link(&id, 0, 4, URL, "").updates.is_empty());
    assert_eq!(doc.block(&id).unwrap().text, "docs");
  }

  #[test]
  fn a_typed_address_gets_its_scheme() {
    assert_eq!(
      page_link(" example.com/a "),
      Some("https://example.com/a".to_owned())
    );
    assert_eq!(
      page_link("http://example.com"),
      Some("http://example.com".to_owned())
    );
    for refused in [
      "",
      " ",
      "javascript:alert(1)",
      "ftp://example.com",
      "two words",
      "teamcraft://x",
    ] {
      assert_eq!(page_link(refused), None, "{refused}");
    }
  }

  fn page(text: &str) -> (CanvasDoc, String) {
    let mut doc = CanvasDoc::new();
    let (id, _) = doc.insert_block(None, BlockKind::Paragraph, text);
    (doc, id)
  }

  fn linked() -> Block {
    Block {
      id: "a".to_owned(),
      kind: BlockKind::Paragraph,
      text: "see docs now".to_owned(),
      is_checked: false,
      spans: vec![TextSpan {
        start: 4,
        end: 8,
        style: TextStyle {
          maybe_link: Some(URL.to_owned()),
          ..TextStyle::default()
        },
      }],
      maybe_file: None,
    }
  }
}
