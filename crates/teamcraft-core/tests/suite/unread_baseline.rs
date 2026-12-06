//! How many message records the unread paths decode today on a large workspace (docs/unread-model.md
//! §5, step 1): the numbers the later steps of that plan lower. Each bound is today's measured
//! value; a step that lowers one lowers its bound in the same pull request, so a path that starts to
//! read history again fails here.
//!
//! Every measurement opens the store anew, as a start of the app does, so what an earlier one
//! cached in memory doesn't help it. The big run is a measurement, not a check: run it by hand with
//! `--release`:
//!
//! `cargo test --release -p teamcraft-core --all-features --test suite -- --ignored --nocapture
//! unread_baseline`
#![cfg(feature = "ui")]
#![allow(clippy::unwrap_used)]

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_core::store::{StoreChanges, decoded_rows};
use teamcraft_core::ui_backend::CoreCommand;
use teamcraft_core::ui_snapshot::SnapshotCache;

use crate::common::large_workspace::{FixtureStore, LargeWorkspace, Shape};

/// Rows of a conversation's feed the apps' chat list previews read (`teamcraft-ffi`'s
/// `PREVIEW_ROWS`).
const PREVIEW_ROWS: usize = 8;

/// Records each path decoded, once each on a store opened anew.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Decoded {
  /// The chat list pass of the first start (`conversations`): no counts kept yet.
  chat_list_first: u64,
  /// The chat list pass of the next start: the counts the first one kept.
  chat_list_next: u64,
  /// The previews of every conversation (`chat_previews`).
  chat_previews: u64,
  /// The whole snapshot (desktop, web, `snapshot`).
  snapshot: u64,
  /// The "new messages" line of the longest conversation (`first_unread`).
  first_unread: u64,
  /// Mark read of the longest conversation (`mark_read`).
  mark_read: u64,
}

#[cfg(feature = "sealed-sqlite")]
mod sealed {
  use teamcraft_core::store::SealedSqliteStore;

  use super::*;

  /// Today's decodes on the sealed store (the apps' store), measured at release 1.0.50 on
  /// [`Shape::TEST`]: the snapshot decodes about every row. Later steps lower these bounds (step 5:
  /// the chat list and previews to the rows they show).
  const TODAY: Decoded = Decoded {
    chat_list_first: 1_722,
    chat_list_next: 0,
    chat_previews: 2_603,
    snapshot: 5_970,
    first_unread: 256,
    // Step 2 (#2606): mark read takes the newest row from the feed index, decoding none.
    mark_read: 0,
  };

  #[tokio::test]
  async fn the_unread_paths_decode_no_more_than_today() {
    let workspace = LargeWorkspace::<SealedSqliteStore>::build(Shape::TEST, "sealed-baseline").await;
    let decoded = measure(&workspace).await;
    eprintln!("sealed store, {:?}: {decoded:#?}", Shape::TEST);
    assert_within(decoded, TODAY);
  }

  #[tokio::test]
  #[ignore = "a measurement: run by hand with --release"]
  async fn measure_the_large_workspace() {
    let workspace = LargeWorkspace::<SealedSqliteStore>::build(Shape::LARGE, "sealed-large").await;
    eprintln!(
      "sealed store, {:?}: {:#?}",
      Shape::LARGE,
      measure(&workspace).await
    );
  }
}

#[cfg(feature = "sqlcipher")]
mod sqlcipher {
  use teamcraft_core::store::SqlCipherStore;

  use super::*;

  /// Today's decodes on the SQLCipher store, measured at release 1.0.50 on [`Shape::TEST`]. Later
  /// steps lower these bounds. Step 4 keeps the import's additions out of the feed on write: no
  /// event is decoded to lay a feed out, so the previews decode the rows they show (300 × 8).
  /// Step 5 keeps each conversation's summary on write: the chat list and the snapshot read it
  /// and decode nothing (before: 1,548 and 5,970), the "new messages" line takes its first unread
  /// row from it and decodes that row alone (before: 256).
  const TODAY: Decoded = Decoded {
    chat_list_first: 0,
    chat_list_next: 0,
    chat_previews: 2_400,
    snapshot: 0,
    first_unread: 1,
    // Step 2 (#2606): mark read takes the newest row from the feed index, decoding none.
    mark_read: 0,
  };

  #[tokio::test]
  async fn the_unread_paths_decode_no_more_than_today() {
    let workspace = LargeWorkspace::<SqlCipherStore>::build(Shape::TEST, "sqlcipher-baseline").await;
    let decoded = measure(&workspace).await;
    eprintln!("SQLCipher store, {:?}: {decoded:#?}", Shape::TEST);
    assert_within(decoded, TODAY);
  }
}

/// What each path decodes on a store opened anew.
async fn measure<S: FixtureStore>(workspace: &LargeWorkspace<S>) -> Decoded {
  // Measures this thread's decodes: the test's runtime runs the commands on it too.
  let longest = workspace.longest;

  let store = workspace.open();
  let backend = workspace.backend(&store);
  let chat_list_first = decoded_by(|| {
    let pass = backend.whole_list_pass();
    assert_eq!(
      pass.into_listed().len(),
      workspace.conversations.len(),
      "the seeded conversations are what the list shows"
    );
  });
  drop((backend, store));

  let store = workspace.open();
  let backend = workspace.backend(&store);
  let chat_list_next = decoded_by(|| drop(backend.whole_list_pass()));
  drop((backend, store));

  let store = workspace.open();
  let backend = workspace.backend(&store);
  let chat_previews = decoded_by(|| {
    for conversation in &workspace.conversations {
      assert!(
        !backend
          .feed_tail(*conversation, None, PREVIEW_ROWS)
          .messages
          .is_empty()
      );
    }
  });
  drop((backend, store));

  let store = workspace.open();
  let backend = workspace.backend(&store);
  let snapshot = decoded_by(|| {
    let snapshot = SnapshotCache::new(1).snapshot(&backend, StoreChanges::default(), || None);
    assert!(!snapshot.conversations.is_empty());
  });
  drop((backend, store));

  let store = workspace.open();
  let backend = workspace.backend(&store);
  let first_unread = decoded_by(|| {
    assert!(
      backend.first_unread(longest).is_some(),
      "the longest has unread rows"
    );
  });
  drop((backend, store));

  let store = workspace.open();
  let mut client = workspace.client(&store);
  let before = decoded_rows();
  // The read position can't reach the fake server, which doesn't know the seeded conversations;
  // the local half this measures is done before the request.
  let _ = client
    .run_ui_command(CoreCommand::MarkRead {
      conversation: longest,
    })
    .await;
  let mark_read = decoded_rows().wrapping_sub(before);

  Decoded {
    chat_list_first,
    chat_list_next,
    chat_previews,
    snapshot,
    first_unread,
    mark_read,
  }
}

fn decoded_by(work: impl FnOnce()) -> u64 {
  let before = decoded_rows();
  work();
  decoded_rows().wrapping_sub(before)
}

/// Each path decodes at most what it did when the bound was set.
fn assert_within(decoded: Decoded, bound: Decoded) {
  let pairs = [
    (
      "chat list, first start",
      decoded.chat_list_first,
      bound.chat_list_first,
    ),
    (
      "chat list, next start",
      decoded.chat_list_next,
      bound.chat_list_next,
    ),
    ("chat previews", decoded.chat_previews, bound.chat_previews),
    ("snapshot", decoded.snapshot, bound.snapshot),
    ("first unread", decoded.first_unread, bound.first_unread),
    ("mark read", decoded.mark_read, bound.mark_read),
  ];
  let over: Vec<String> = pairs
    .iter()
    .filter(|(_, measured, bound)| measured > bound)
    .map(|(path, measured, bound)| format!("{path}: {measured} > {bound}"))
    .collect();
  assert!(over.is_empty(), "decodes more than today: {over:?}");
}
