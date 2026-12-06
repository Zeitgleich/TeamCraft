//! Which conversations' entries changed since a reader last asked, so the UI's totals
//! (`teamcraft_core::attention::AttentionLedger`, docs/unread-model.md §4.5) take a change in
//! proportion to what changed instead of reading every conversation again.

use std::collections::{BTreeSet, VecDeque};

use crate::model::ConversationId;

/// How many changes a [`ChangeLog`] remembers; a reader further behind reads everything again.
const MAX_LOGGED_CHANGES: usize = 256;

/// The answer to "which conversations changed since this mark".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversationChanges {
  /// Hand it back on the next ask.
  pub mark: u64,
  /// The conversations whose entry may differ, or `None` when any may: the first ask, a replaced
  /// snapshot, or a reader the log no longer reaches.
  pub maybe_changed: Option<BTreeSet<ConversationId>>,
}

/// The conversations each change touched, newest last, bounded by [`MAX_LOGGED_CHANGES`].
#[derive(Clone, Debug)]
pub struct ChangeLog {
  mark: u64,
  /// Marks at or below this one can't be answered: the log dropped what came after them, or
  /// everything changed then.
  floor: u64,
  changes: VecDeque<(u64, BTreeSet<ConversationId>)>,
}

impl ConversationChanges {
  /// Any conversation may have changed.
  pub fn everything(mark: u64) -> Self {
    Self {
      mark,
      maybe_changed: None,
    }
  }
}

impl Default for ChangeLog {
  /// Marks start at 1: 0 is a reader's "nothing read yet".
  fn default() -> Self {
    Self {
      mark: 1,
      floor: 1,
      changes: VecDeque::new(),
    }
  }
}

impl ChangeLog {
  /// Notes a change of `conversations`.
  pub fn note(&mut self, conversations: impl IntoIterator<Item = ConversationId>) {
    let conversations: BTreeSet<ConversationId> = conversations.into_iter().collect();
    if conversations.is_empty() {
      return;
    }
    self.mark += 1;
    self.changes.push_back((self.mark, conversations));
    while self.changes.len() > MAX_LOGGED_CHANGES {
      if let Some((dropped, _)) = self.changes.pop_front() {
        self.floor = dropped;
      }
    }
  }

  /// Notes that any conversation may have changed.
  pub fn note_everything(&mut self) {
    self.mark += 1;
    self.floor = self.mark;
    self.changes.clear();
  }

  /// What changed after `since`.
  pub fn since(&self, since: u64) -> ConversationChanges {
    if since == 0 || since < self.floor || since > self.mark {
      return ConversationChanges::everything(self.mark);
    }
    let changed = self
      .changes
      .iter()
      .filter(|(mark, _)| *mark > since)
      .flat_map(|(_, conversations)| conversations.iter().copied())
      .collect();
    ConversationChanges {
      mark: self.mark,
      maybe_changed: Some(changed),
    }
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Id, Snowflake};

  use super::*;

  #[test]
  fn a_reader_gets_what_changed_after_its_mark() {
    let mut log = ChangeLog::default();
    let first = log.since(0);
    assert_eq!(first.maybe_changed, None, "the first ask reads everything");
    log.note([id(1)]);
    log.note([id(2), id(1)]);
    let changes = log.since(first.mark);
    assert_eq!(changes.maybe_changed, Some(BTreeSet::from([id(1), id(2)])));
    assert_eq!(log.since(changes.mark).maybe_changed, Some(BTreeSet::new()));
  }

  #[test]
  fn a_reader_the_log_no_longer_reaches_reads_everything() {
    let mut log = ChangeLog::default();
    log.note([id(1)]);
    let mark = log.since(0).mark;
    for raw in 0..=MAX_LOGGED_CHANGES as i64 {
      log.note([id(raw + 2)]);
    }
    assert_eq!(log.since(mark).maybe_changed, None);
    let current = log.since(0).mark;
    log.note_everything();
    assert_eq!(log.since(current).maybe_changed, None, "everything changed");
  }

  fn id(raw: i64) -> ConversationId {
    ConversationId::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
