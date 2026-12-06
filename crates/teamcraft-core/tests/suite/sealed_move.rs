//! What the move to SQLCipher leaves behind comes back (store plan S3, `store::sealed_move`): a
//! sealed store with a built search index and kept chat-list tallies is moved; on the new store a
//! search finds the same messages and the chat list shows the same counts, the index built again
//! from the copied messages and the counts read from the summary SQLCipher keeps (no tallies).
#![cfg(all(feature = "ui", feature = "sqlcipher", feature = "sealed-sqlite"))]
#![allow(clippy::unwrap_used)]

use std::ops::ControlFlow;
use std::sync::Arc;

use teamcraft_core::search::{SearchQuery, SearchService};
use teamcraft_core::search_index::SearchIndexer;
use teamcraft_core::store::sealed_move::{DERIVED_TABLES, MoveOutcome, move_lock_beside, move_sealed_store};
use teamcraft_core::store::{LocalStore, SealedSqliteStore, SqlCipherStore, Table, TrackedStore};
use teamcraft_core::ui_backend::CoreChatBackend;

use crate::common::large_workspace::{LargeWorkspace, Shape, fixture_clock, fixture_key_source};

/// Messages each indexing step takes while the index is built.
const INDEX_STEP_MESSAGES: usize = 20_000;

#[tokio::test]
async fn the_search_index_and_the_tallies_come_back_after_the_move() {
  let workspace = LargeWorkspace::<SealedSqliteStore>::build(Shape::TEST, "move-rebuild").await;
  let sealed = workspace.open();
  let listed_before = format!("{:?}", workspace.backend(&sealed).whole_list_pass().into_listed());
  build_index(&*sealed);
  let found_before = search(&*sealed, "reply");
  for table in DERIVED_TABLES
    .into_iter()
    .filter(|table| *table != Table::SearchQueue)
  {
    assert!(
      !sealed.list(table).unwrap().is_empty(),
      "{} has records to leave behind",
      table.name()
    );
  }
  assert!(!found_before.is_empty());
  drop(sealed);
  let target = workspace.database_path().with_file_name("store.sqlcipher.db");

  let outcome = move_sealed_store(
    &workspace.database_path(),
    &target,
    &move_lock_beside(&target),
    &fixture_key_source(),
    &mut |_| ControlFlow::Continue(()),
  )
  .unwrap();

  assert!(matches!(outcome, MoveOutcome::Moved(_)), "{outcome:?}");
  let moved = Arc::new(TrackedStore::new(
    SqlCipherStore::open(&target, &fixture_key_source()).unwrap(),
  ));
  for table in DERIVED_TABLES {
    assert!(
      moved.list(table).unwrap().is_empty(),
      "{} was left behind",
      table.name()
    );
  }
  // Searchable before the index is built again: what isn't indexed is read from the messages.
  assert_eq!(search(&*moved, "reply"), found_before);
  build_index(&*moved);
  assert!(
    !moved.list(Table::SearchIndex).unwrap().is_empty(),
    "the index was built again"
  );
  assert_eq!(search(&*moved, "reply"), found_before);
  let backend = CoreChatBackend::new(moved.clone(), workspace.me, fixture_clock());
  assert_eq!(
    format!("{:?}", backend.whole_list_pass().into_listed()),
    listed_before
  );
  // SQLCipher keeps each conversation's summary instead (docs/unread-model.md step 5).
  assert!(
    moved.list(Table::EntryTallies).unwrap().is_empty(),
    "no tallies on a store that keeps the summary"
  );
}

fn build_index(store: &impl LocalStore) {
  let mut indexer = SearchIndexer::new();
  while !indexer.step(store, INDEX_STEP_MESSAGES).unwrap().is_done {}
}

/// The messages a search for `term` finds, by conversation and client message ID.
fn search(store: &impl LocalStore, term: &str) -> Vec<String> {
  let query = SearchQuery {
    terms: vec![term.to_owned()],
    ..SearchQuery::default()
  };
  let mut hits: Vec<String> = SearchService::new()
    .search(store, &query)
    .unwrap()
    .hits
    .iter()
    .map(|hit| format!("{}/{}", hit.conversation_id, hit.client_message_id.to_hex()))
    .collect();
  hits.sort();
  hits
}
