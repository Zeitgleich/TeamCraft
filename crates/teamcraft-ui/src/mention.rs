//! Finding the `@mention`, `#channel`, `/command` or `:emoji` being typed in the composer, on UTF-16 offsets
//! (what the browser's selection reports), and the people a mention's query finds, for the composer
//! and the notes' editor.

use crate::model::User;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerKind {
  Mention,
  Command,
  /// `:po`: emoji whose shortcode or name starts with it.
  Emoji,
  /// `#ge`: channels whose name starts with it; picking one inserts a link to the channel.
  Channel,
}

/// Letters typed after `:` before emoji are suggested, so `:)` and `12:30` stay quiet.
const MIN_EMOJI_QUERY_CHARS: usize = 2;

/// The word being typed that opens a picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
  pub kind: TriggerKind,
  /// What was typed after the `@`, `#`, `/` or `:`.
  pub query: String,
  /// UTF-16 offset of the `@`, `#`, `/` or `:`.
  pub start: usize,
}

/// How well a name fits what was typed: 0 when one of `names` starts with it, 1 when one contains
/// it, `None` when none does.
pub fn name_rank(query: &str, names: &[&str]) -> Option<u8> {
  let needle = query.to_lowercase();
  names
    .iter()
    .map(|name| name.to_lowercase())
    .filter_map(|name| {
      if name.starts_with(&needle) {
        Some(0)
      } else if name.contains(&needle) {
        Some(1)
      } else {
        None
      }
    })
    .min()
}

/// The people to offer after `@query`, with how well their name fits ([`name_rank`]), the best
/// first and by name among equals. Bots and deactivated accounts are never offered.
pub fn matching_people(query: &str, people: impl IntoIterator<Item = User>) -> Vec<(u8, User)> {
  let mut ranked: Vec<(u8, User)> = people
    .into_iter()
    .filter(|user| !user.is_bot && !user.is_deactivated)
    .filter_map(|user| Some((name_rank(query, &[&user.username, &user.display_name])?, user)))
    .collect();
  ranked.sort_by_key(|(rank, user)| (*rank, user.display_name.to_lowercase()));
  ranked
}

fn is_mention_char(character: char) -> bool {
  character.is_alphanumeric() || matches!(character, '_' | '.' | '-')
}

/// The trigger right before the cursor: `@na` after a space or at the start (a mention), `/he` at
/// the very start of the text (a command), or `:po` after a space or at the start (an emoji).
pub fn trigger(text: &str, cursor: usize) -> Option<Trigger> {
  let mut offset = 0;
  let mut before: Vec<(usize, char)> = Vec::new();
  for character in text.chars() {
    if offset >= cursor {
      break;
    }
    before.push((offset, character));
    offset += character.len_utf16();
  }
  let word_start = before
    .iter()
    .rposition(|(_, character)| !is_mention_char(*character))
    .unwrap_or(0);
  let (marker_at, marker) = *before.get(word_start)?;
  let query: String = before[word_start + 1..]
    .iter()
    .map(|(_, character)| *character)
    .collect();
  let preceded_by_boundary = word_start == 0 || before[word_start - 1].1.is_whitespace();
  match marker {
    '@' if preceded_by_boundary => Some(Trigger {
      kind: TriggerKind::Mention,
      query,
      start: marker_at,
    }),
    '/' if marker_at == 0 && !query.contains('.') => Some(Trigger {
      kind: TriggerKind::Command,
      query,
      start: 0,
    }),
    '#' if preceded_by_boundary && !query.contains('.') => Some(Trigger {
      kind: TriggerKind::Channel,
      query,
      start: marker_at,
    }),
    ':' if preceded_by_boundary && is_emoji_query(&query) => Some(Trigger {
      kind: TriggerKind::Emoji,
      query,
      start: marker_at,
    }),
    _ => None,
  }
}

/// Long enough, starting with a letter or digit and without dots (`:-)`, `:..` stay text).
fn is_emoji_query(query: &str) -> bool {
  query.chars().count() >= MIN_EMOJI_QUERY_CHARS
    && query.chars().next().is_some_and(char::is_alphanumeric)
    && !query.contains('.')
}

#[cfg(test)]
mod tests {
  use super::*;

  mod people {
    use super::*;
    use crate::model::{DeviceSetup, PresenceStatus, id_from_raw};

    #[test]
    fn names_starting_with_the_query_come_first_then_by_name() {
      let people = vec![
        person(1, "zoe", "Joanna Doe"),
        person(2, "mara", "anna Zed"),
        person(3, "anton", "Bert Ex"),
        person(4, "kim", "Kim"),
      ];
      let found = matching_people("AN", people);
      assert_eq!(names(&found), ["anna Zed", "Bert Ex", "Joanna Doe"]);
      assert_eq!(found.iter().map(|(rank, _)| *rank).collect::<Vec<_>>(), [0, 0, 1]);
    }

    #[test]
    fn bots_and_deactivated_accounts_are_never_offered() {
      let bot = User {
        is_bot: true,
        ..person(1, "a", "A")
      };
      let gone = User {
        is_deactivated: true,
        ..person(2, "ab", "Ab")
      };
      let found = matching_people("", vec![bot, gone, person(3, "abc", "Abc")]);
      assert_eq!(names(&found), ["Abc"]);
    }

    fn names(found: &[(u8, User)]) -> Vec<&str> {
      found.iter().map(|(_, user)| user.display_name.as_str()).collect()
    }

    fn person(id: u64, username: &str, display_name: &str) -> User {
      User {
        id: id_from_raw(id),
        username: username.to_owned(),
        display_name: display_name.to_owned(),
        presence: PresenceStatus::Offline,
        maybe_custom_status: None,
        avatar_hue: 0,
        is_guest: false,
        is_bot: false,
        maybe_organization: None,
        device_setup: DeviceSetup::Unknown,
        is_deactivated: false,
        is_deleted: false,
        maybe_email: None,
      }
    }
  }

  #[test]
  fn mentions_open_after_a_boundary_only() {
    let found = trigger("hi @sa", 6).expect("a mention");
    assert_eq!(
      (found.kind, found.query.as_str(), found.start),
      (TriggerKind::Mention, "sa", 3)
    );
    assert!(trigger("mail me@sa", 10).is_none());
    assert_eq!(trigger("@", 1).map(|found| found.query), Some(String::new()));
    assert!(trigger("hi @sam there", 13).is_none());
  }

  #[test]
  fn commands_open_only_at_the_start() {
    let found = trigger("/he", 3).expect("a command");
    assert_eq!((found.kind, found.query.as_str()), (TriggerKind::Command, "he"));
    assert!(trigger("a /he", 5).is_none());
    assert!(trigger("/usr/bin", 8).is_none());
  }

  #[test]
  fn emoji_open_after_two_characters_at_a_boundary() {
    let found = trigger("nice :po", 8).expect("an emoji");
    assert_eq!(
      (found.kind, found.query.as_str(), found.start),
      (TriggerKind::Emoji, "po", 5)
    );
    assert_eq!(
      trigger(":thumbs", 7).map(|found| found.kind),
      Some(TriggerKind::Emoji)
    );
    assert!(trigger("hi :p", 5).is_none());
    assert!(trigger("at 12:30", 8).is_none());
    assert!(trigger("see http://example", 18).is_none());
    assert!(trigger("hi :-)", 6).is_none());
    assert!(trigger(":tada: ", 7).is_none());
  }

  #[test]
  fn channels_open_after_a_boundary_only() {
    let found = trigger("see #ge", 7).expect("a channel");
    assert_eq!(
      (found.kind, found.query.as_str(), found.start),
      (TriggerKind::Channel, "ge", 4)
    );
    assert_eq!(
      trigger("#", 1).map(|found| found.kind),
      Some(TriggerKind::Channel)
    );
    assert!(trigger("issue#12", 8).is_none());
    assert!(trigger("a #b.c", 6).is_none());
    assert!(trigger("see #general now", 16).is_none());
  }
}
