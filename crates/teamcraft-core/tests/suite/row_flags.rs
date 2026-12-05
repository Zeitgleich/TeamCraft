//! The unread counts' row flags on the large workspace (docs/unread-model.md §5, step 3b): once the
//! job decided the rows after each read position, a range count and the first unread row come
//! from the index alone and equal a recount that decodes every row.
#![cfg(all(feature = "ui", feature = "sqlcipher"))]
#![allow(clippy::unwrap_used)]

use teamcraft_core::read_position;
use teamcraft_core::row_flags::{RowFlagsJob, RowFlagsSlice, UnreadRules};
use teamcraft_core::store::{
  LocalStore, MessageFilter, MessageOrder, RowClassifier, SqlCipherStore, UnreadStart, UnreadTally,
  decoded_rows,
};
use teamcraft_proto::{ConversationId, MessageId};

use crate::common::large_workspace::{LargeWorkspace, Shape};

#[tokio::test]
async fn range_counts_from_flags_equal_a_recount() {
  let workspace = LargeWorkspace::<SqlCipherStore>::build(Shape::TEST, "row-flags").await;
  let store = workspace.open();
  let rules = UnreadRules::from_store(&store).unwrap();
  let waiting: u64 = workspace
    .conversations
    .iter()
    .map(|conversation| feed_rows_from(&store, *conversation, start_of(&store, *conversation)))
    .sum();

  let before = decoded_rows();
  run_job(&store);
  assert_eq!(
    decoded_rows() - before,
    waiting,
    "each row after a read position decoded once, none before"
  );
  assert_eq!(store.next_unclassified().unwrap(), None);

  let before = decoded_rows();
  let counted: Vec<(UnreadTally, Option<MessageOrder>)> = workspace
    .conversations
    .iter()
    .map(|conversation| {
      let start = start_of(&store, *conversation);
      (
        store.unread_tally(*conversation, start, &rules).unwrap(),
        store.first_unread(*conversation, start, &rules).unwrap(),
      )
    })
    .collect();
  assert_eq!(decoded_rows() - before, 0, "counted from the index alone");
  for (conversation, counts) in workspace.conversations.iter().zip(&counted) {
    let start = start_of(&store, *conversation);
    assert_eq!(
      *counts,
      recount(&store, *conversation, start, &rules),
      "{conversation}"
    );
  }
  let longest = workspace
    .conversations
    .iter()
    .position(|c| *c == workspace.longest)
    .unwrap();
  assert!(
    counted[longest].0.rows > 0,
    "the longest conversation has unread rows"
  );

  // A mark well before the read position: the rows between are decoded, the rest from the index.
  let mark = UnreadStart::From(server_id_at(&store, workspace.longest, 100));
  assert_eq!(
    (
      store.unread_tally(workspace.longest, mark, &rules).unwrap(),
      store.first_unread(workspace.longest, mark, &rules).unwrap()
    ),
    recount(&store, workspace.longest, mark, &rules)
  );
}

/// A restart finds every row decided: the job decodes nothing again.
#[tokio::test]
async fn a_restart_decides_nothing_again() {
  let workspace = LargeWorkspace::<SqlCipherStore>::build(Shape::TEST, "row-flags-restart").await;
  run_job(&workspace.open());
  let store = workspace.open();
  let before = decoded_rows();
  run_job(&store);
  assert_eq!(decoded_rows() - before, 0);
  assert_eq!(store.next_unclassified().unwrap(), None);
}

/// Slices until none wait; the clock stands still, so each slice ends by its row count.
fn run_job(store: &impl LocalStore) {
  let mut job = RowFlagsJob::default();
  let limit = RowFlagsSlice {
    max_ms: i64::MAX,
    max_rows: 500,
  };
  while job.step(store, &|| 0, limit).unwrap() {}
}

fn start_of(store: &impl LocalStore, conversation: ConversationId) -> UnreadStart {
  read_position::read_state(store, conversation)
    .unwrap()
    .effective()
    .map_or(UnreadStart::Everything, UnreadStart::After)
}

/// The counts by decoding every row of the conversation.
fn recount(
  store: &impl LocalStore,
  conversation: ConversationId,
  start: UnreadStart,
  rules: &UnreadRules,
) -> (UnreadTally, Option<MessageOrder>) {
  let mut tally = UnreadTally::default();
  let mut maybe_first = None;
  for message in store.messages(conversation, MessageFilter::TopLevel).unwrap() {
    let flags = rules.flags(&message);
    if !start.holds(&message) || !flags.counts {
      continue;
    }
    tally.rows += 1;
    tally.mentions += usize::from(flags.mentions_me);
    maybe_first.get_or_insert(message.order());
  }
  (tally, maybe_first)
}

/// Server rows of the feed in the range: what the job decodes.
fn feed_rows_from(store: &impl LocalStore, conversation: ConversationId, start: UnreadStart) -> u64 {
  let messages = store.messages(conversation, MessageFilter::TopLevel).unwrap();
  messages
    .iter()
    .filter(|message| message.is_feed_row() && start.holds(message))
    .count() as u64
}

fn server_id_at(store: &impl LocalStore, conversation: ConversationId, at: usize) -> MessageId {
  store.feed_rows(conversation, at, 1).unwrap()[0]
    .maybe_server_id
    .unwrap()
}
