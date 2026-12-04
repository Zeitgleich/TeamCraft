//! The wording of the mails about calendar entries (meeting invitations, e-mail reminders) in the
//! recipient's or organizer's language, from Fluent files compiled in (`i18n/mail/*.ftl`). The
//! server and the apps write the same words: an invitation the organizer sends from their own mail
//! reads like the server's. English is the source language and the fallback.
//!
//! The server's other texts use `teamcraft_ops::texts`, which can't build for the browser; this is
//! the same small wrapper for the shared calendar code.

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use teamcraft_proto::MailLanguage;
use tracing::warn;
use unic_langid::LanguageIdentifier;

/// English, the source language.
pub const ENGLISH_SOURCE: &str = include_str!("../../i18n/mail/en.ftl");
/// German.
pub const GERMAN_SOURCE: &str = include_str!("../../i18n/mail/de.ftl");

/// The mail texts of one language.
pub struct MailTexts {
  tag: &'static str,
  bundle: FluentBundle<FluentResource>,
  fallback: FluentBundle<FluentResource>,
}

impl MailTexts {
  /// The texts of `language`; English for a language without its own.
  pub fn new(language: &MailLanguage) -> Self {
    let (tag, source) = match language {
      MailLanguage::De => ("de", GERMAN_SOURCE),
      MailLanguage::En | MailLanguage::Unknown(_) => ("en", ENGLISH_SOURCE),
    };
    Self {
      tag,
      bundle: bundle(tag, source),
      fallback: bundle("en", ENGLISH_SOURCE),
    }
  }

  /// The BCP 47 tag of the language the texts are in (`lang` of the HTML, `LANGUAGE` of iCalendar).
  pub fn tag(&self) -> &'static str {
    self.tag
  }

  /// A text without arguments.
  pub fn get(&self, key: &str) -> String {
    self.format(key, &[])
  }

  /// A text with string arguments.
  pub fn format(&self, key: &str, args: &[(&str, &str)]) -> String {
    let mut fluent_args = FluentArgs::new();
    for (name, value) in args {
      fluent_args.set(*name, FluentValue::from(*value));
    }
    for bundle in [&self.bundle, &self.fallback] {
      if let Some(pattern) = bundle.get_message(key).and_then(|message| message.value()) {
        let mut errors = Vec::new();
        return bundle
          .format_pattern(pattern, Some(&fluent_args), &mut errors)
          .into_owned();
      }
    }
    warn!(key, "missing mail text");
    key.to_owned()
  }
}

fn bundle(tag: &str, source: &str) -> FluentBundle<FluentResource> {
  let langid: LanguageIdentifier = tag.parse().unwrap_or_default();
  let mut bundle = FluentBundle::new(vec![langid]);
  // Isolation marks would end up in the mail.
  bundle.set_use_isolating(false);
  let resource = FluentResource::try_new(source.to_owned()).unwrap_or_else(|(resource, errors)| {
    warn!(error_count = errors.len(), "invalid mail texts");
    resource
  });
  if bundle.add_resource(resource).is_err() {
    warn!("duplicate message ids in the mail texts");
  }
  bundle
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn both_languages_have_the_same_messages_and_parse() {
    let ids = |source: &'static str| {
      assert!(FluentResource::try_new(source.to_owned()).is_ok());
      let mut ids: Vec<&str> = source
        .lines()
        .filter(|line| line.starts_with(|c: char| c.is_ascii_lowercase()))
        .filter_map(|line| line.split_once(" = ").map(|(id, _)| id))
        .collect();
      ids.sort_unstable();
      ids
    };
    assert_eq!(ids(ENGLISH_SOURCE), ids(GERMAN_SOURCE));
    assert!(ids(ENGLISH_SOURCE).len() > 30);
  }

  #[test]
  fn german_for_german_and_english_for_everything_else() {
    let german = MailTexts::new(&MailLanguage::De);
    assert_eq!(german.tag(), "de");
    assert_eq!(german.get("invitation-join"), "Jetzt teilnehmen");
    let french = MailTexts::new(&MailLanguage::Unknown("fr".into()));
    assert_eq!(french.tag(), "en");
    assert_eq!(
      french.format("invitation-subject", &[("title", "Review")]),
      "Invitation: Review"
    );
    assert_eq!(french.get("no-such-text"), "no-such-text");
  }
}
