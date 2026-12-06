//! The unread counts' row flags on the large workspace (docs/unread-model.md §5, step 3b): once the
//! job decided the rows after each read position, a range count and the first unread row come
//! from the index alone and equal a recount that decides every row by `UnreadBoundary::is_unread`.
#![cfg(all(feature = "ui", feature = "sqlcipher"))]
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use teamcraft_core::read_position;
use teamcraft_core::row_flags::{RowClass, RowFlagsJob, RowFlagsSlice, UnreadBoundary, UnreadRules};
use teamcraft_core::store::{
  LocalStore, MessageFilter, MessageOrder, SqlCipherStore, UnreadTally, decoded_rows, write_group,
};
use teamcraft_proto::{ConversationId, MessageId};

use crate::common::large_workspace::{LargeWorkspace, Shape};

/// Rows a summary's newest activity is looked up in at a time, from the feed's end (the store's
/// `sqlite_summary::ACTIVITY_ROWS`).
const ACTIVITY_ROWS: usize = 16;

#[tokio::test]
async fn range_counts_from_flags_equal_a_recount() {
  let workspace = LargeWorkspace::<SqlCipherStore>::build_before_rules(Shape::TEST, "row-flags").await;
  let store = workspace.open();
  let rules = UnreadRules::from_store(&store).unwrap();
  let waiting: u64 = workspace
    .conversations
    .iter()
    .map(|conversation| feed_rows_unread(&store, *conversation, read_boundary(&store, *conversation)))
    .sum();

  // And the summaries (step 5): each conversation's newest activity, from the newest rows of its
  // feed (at most a slice of `ACTIVITY_ROWS`), once.
  let newest: u64 = workspace
    .conversations
    .iter()
    .map(|conversation| u64::try_from(store.feed_len(*conversation).unwrap().min(ACTIVITY_ROWS)).unwrap())
    .sum();
  let before = decoded_rows();
  run_job(&store);
  assert_eq!(
    decoded_rows() - before,
    waiting + newest,
    "each row after a read position decoded once, none before, and the newest rows once"
  );
  assert_eq!(store.next_unclassified().unwrap(), None);

  let before = decoded_rows();
  let counted: Vec<(UnreadTally, Option<MessageOrder>)> = workspace
    .conversations
    .iter()
    .map(|conversation| {
      counts(
        &store,
        &rules,
        *conversation,
        read_boundary(&store, *conversation),
      )
    })
    .collect();
  assert_eq!(decoded_rows() - before, 0, "counted from the index alone");
  for (conversation, counted) in workspace.conversations.iter().zip(&counted) {
    let boundary = read_boundary(&store, *conversation);
    assert_eq!(
      *counted,
      recount(&store, &rules, *conversation, boundary),
      "{conversation}"
    );
  }
  let longest = workspace
    .conversations
    .iter()
    .position(|conversation| *conversation == workspace.longest)
    .unwrap();
  assert!(
    counted[longest].0.rows > 0,
    "the longest conversation has unread rows"
  );

  // Marks well before the read position, on somebody else's row and on the user's own: the rows
  // between are decoded, the rest come from the index, the own marked row is unread and first.
  let read = read_position::read_state(&store, workspace.longest)
    .unwrap()
    .effective();
  let well_before = store.feed_len(workspace.longest).unwrap() - 600;
  for is_own in [false, true] {
    let mark = row_at(&store, workspace.longest, well_before, |message| {
      match rules.class_of(message) {
        RowClass::Own => is_own,
        RowClass::Counts { .. } => !is_own,
        RowClass::Never => false,
      }
    });
    let boundary = UnreadBoundary::new(Some(mark), read);
    let marked = counts(&store, &rules, workspace.longest, boundary);
    assert_eq!(
      marked,
      recount(&store, &rules, workspace.longest, boundary),
      "own: {is_own}"
    );
    assert_eq!(
      marked.1.map(|first| first.value),
      Some(teamcraft_proto::Id::snowflake(mark).get()),
      "own: {is_own}"
    );
  }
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

/// The client hands the store the rules when it opens: what a catch-up writes before the job's
/// first slice carries flags, keeps the conversations decided and counts like a recount.
#[tokio::test]
async fn rows_written_after_the_client_opened_carry_flags() {
  let workspace = LargeWorkspace::<SqlCipherStore>::build(Shape::TEST, "row-flags-writes").await;
  run_job(&workspace.open());
  let store = workspace.open();
  let _client = workspace.client(&store);
  let written = [0, 1, 7];
  for index in written {
    let first = workspace.shape.rows_of(index);
    write_group(store.as_ref(), || {
      for n in first..first + 30 {
        store.upsert_message(&workspace.later_row(index, n))?;
      }
      Ok::<_, teamcraft_core::store::StoreError>(())
    })
    .unwrap();
  }
  assert_eq!(store.next_unclassified().unwrap(), None, "still decided");
  let before = decoded_rows();
  run_job(store.as_ref());
  assert_eq!(decoded_rows() - before, 0, "the job finds nothing to decide");
  let rules = UnreadRules::from_store(&store).unwrap();
  for index in written {
    let conversation = workspace.conversations[usize::try_from(index).unwrap()];
    let boundary = read_boundary(&store, conversation);
    let before = decoded_rows();
    let counted = counts(&store, &rules, conversation, boundary);
    assert_eq!(decoded_rows() - before, 0, "{conversation}");
    assert_eq!(
      counted,
      recount(&store, &rules, conversation, boundary),
      "{conversation}"
    );
  }
}

/// Slices until none wait, each ending by its row count.
fn run_job(store: &impl LocalStore) {
  let mut job = RowFlagsJob::default();
  let limit = RowFlagsSlice {
    max_duration: Duration::MAX,
    max_rows: 500,
  };
  while job.step(store, limit).unwrap() {}
}

fn read_boundary(store: &impl LocalStore, conversation: ConversationId) -> UnreadBoundary {
  UnreadBoundary::new(
    None,
    read_position::read_state(store, conversation)
      .unwrap()
      .effective(),
  )
}

fn counts(
  store: &impl LocalStore,
  rules: &UnreadRules,
  conversation: ConversationId,
  boundary: UnreadBoundary,
) -> (UnreadTally, Option<MessageOrder>) {
  (
    rules.unread_tally(store, conversation, boundary).unwrap(),
    rules.first_unread(store, conversation, boundary).unwrap(),
  )
}

/// The counts by deciding every row of the conversation by the one boundary rule.
fn recount(
  store: &impl LocalStore,
  rules: &UnreadRules,
  conversation: ConversationId,
  boundary: UnreadBoundary,
) -> (UnreadTally, Option<MessageOrder>) {
  let mut tally = UnreadTally::default();
  let mut maybe_first = None;
  for message in store.messages(conversation, MessageFilter::TopLevel).unwrap() {
    let class = rules.class_of(&message);
    if !boundary.is_unread(&message, class) {
      continue;
    }
    tally.rows += 1;
    tally.mentions += usize::from(class.mentions_me());
    maybe_first.get_or_insert(message.order());
  }
  (tally, maybe_first)
}

/// Server rows of the feed after the boundary's start: what the job decodes.
/// The rows of the feed after `boundary`: the import's additions the store keeps out of its feed
/// (step 4) are events, which never count, and need no flags.
fn feed_rows_unread(store: &impl LocalStore, conversation: ConversationId, boundary: UnreadBoundary) -> u64 {
  let messages = store.messages(conversation, MessageFilter::TopLevel).unwrap();
  let kept_out = store.import_hidden_rows(conversation).unwrap();
  let count = messages
    .iter()
    .filter(|message| {
      message.is_feed_row()
        && boundary.start().holds(message)
        && !kept_out.contains(&message.client_message_id)
    })
    .count();
  u64::try_from(count).unwrap()
}

/// The server ID of the first feed row from position `at` on that `pick` takes.
fn row_at(
  store: &impl LocalStore,
  conversation: ConversationId,
  at: usize,
  pick: impl Fn(&teamcraft_core::store::StoredMessage) -> bool,
) -> MessageId {
  store
    .feed_rows(conversation, at, 50)
    .unwrap()
    .into_iter()
    .find(|message| pick(message))
    .and_then(|message| message.maybe_server_id)
    .unwrap()
}
