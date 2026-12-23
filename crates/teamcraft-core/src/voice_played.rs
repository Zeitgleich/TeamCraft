//! Which voice messages the user played (issue #204), in the account data (e2ee.md §6.4) so that
//! one played on the phone isn't marked as unplayed on the laptop. The server learns neither the
//! messages nor how many there are.
//!
//! Playing only goes one way, so merging needs no clock: the union of what the devices played, and
//! the later start of the two.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use teamcraft_proto::MessageId;

/// Played messages the record names. Past it the oldest falls out and the record starts after it,
/// so the record stays below about 12 kB however long the account lives.
pub const MAX_PLAYED_VOICES: usize = 500;

/// The voice messages the user played, among those sent after `since`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayedVoices {
  /// Every voice message up to this one counts as played: what was there before the user's first
  /// device kept a record (old history, imports), and what fell out of `messages`.
  since: MessageId,
  #[serde(default)]
  messages: BTreeSet<MessageId>,
}

impl PlayedVoices {
  /// A record that starts now: voice messages up to `since` count as played.
  pub fn starting_after(since: MessageId) -> Self {
    Self {
      since,
      messages: BTreeSet::new(),
    }
  }

  pub fn is_played(&self, message: MessageId) -> bool {
    message <= self.since || self.messages.contains(&message)
  }

  /// Records that the user played `message`; `false` when it counted as played already.
  pub fn note(&mut self, message: MessageId) -> bool {
    if self.is_played(message) {
      return false;
    }
    self.messages.insert(message);
    self.shed();
    true
  }

  /// Takes in what another device of the user played.
  pub fn merge(&mut self, other: &Self) {
    self.since = self.since.max(other.since);
    self.messages.extend(&other.messages);
    self.shed();
  }

  /// Keeps the bound, and drops what `since` covers.
  fn shed(&mut self) {
    while self.messages.len() > MAX_PLAYED_VOICES
      && let Some(oldest) = self.messages.pop_first()
    {
      self.since = self.since.max(oldest);
    }
    let since = self.since;
    self.messages.retain(|message| *message > since);
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, Snowflake};

  use super::*;

  #[test]
  fn only_later_messages_count_as_unplayed_until_played() {
    let mut played = PlayedVoices::starting_after(id(10));
    assert!(played.is_played(id(9)) && played.is_played(id(10)));
    assert!(!played.is_played(id(11)));
    assert!(played.note(id(11)));
    assert!(played.is_played(id(11)));
    assert!(!played.note(id(11)), "played already");
    assert!(!played.note(id(5)), "older than the record");
  }

  #[test]
  fn merging_is_the_same_from_both_sides() {
    let mut phone = PlayedVoices::starting_after(id(10));
    phone.note(id(12));
    phone.note(id(30));
    let mut laptop = PlayedVoices::starting_after(id(20));
    laptop.note(id(25));
    let (mut left, mut right) = (phone.clone(), laptop.clone());
    left.merge(&laptop);
    right.merge(&phone);
    assert_eq!(left, right);
    assert!([12, 20, 25, 30].iter().all(|raw| left.is_played(id(*raw))));
    assert!(!left.is_played(id(26)));
    let before = left.clone();
    left.merge(&laptop);
    assert_eq!(left, before, "a replay changes nothing");
  }

  #[test]
  fn stays_bounded_and_never_marks_a_played_one_again() {
    let count = MAX_PLAYED_VOICES as i64 + 50;
    let mut phone = PlayedVoices::starting_after(id(0));
    let mut laptop = phone.clone();
    for raw in 1..=count {
      let device = if raw % 2 == 0 { &mut phone } else { &mut laptop };
      device.note(id(raw));
    }
    let mut merged = phone.clone();
    merged.merge(&laptop);
    laptop.merge(&phone);
    assert_eq!(merged, laptop);
    assert_eq!(merged.messages.len(), MAX_PLAYED_VOICES);
    assert!((1..=count).all(|raw| merged.is_played(id(raw))));
    assert!(!merged.is_played(id(count + 1)));
    // As large as it gets, with IDs as long as they get.
    let longest = PlayedVoices {
      since: id(i64::MAX - 1_000),
      messages: (0..MAX_PLAYED_VOICES as i64)
        .map(|raw| id(i64::MAX - raw))
        .collect(),
    };
    assert!(serde_json::to_vec(&longest).unwrap().len() < 12 * 1024);
  }

  #[test]
  fn wire_form_is_stable() {
    let mut played = PlayedVoices::starting_after(id(7));
    played.note(id(9));
    played.note(id(8));
    let json = r#"{"since":"7","messages":["8","9"]}"#;
    assert_eq!(serde_json::to_string(&played).unwrap(), json);
    assert_eq!(serde_json::from_str::<PlayedVoices>(json).unwrap(), played);
  }

  fn id(raw: i64) -> MessageId {
    MessageId::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
