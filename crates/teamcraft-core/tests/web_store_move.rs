//! The member's store moving from the sealed records to the encrypted SQLite store on the first
//! start in the core's worker (docs/unread-model.md §9, store plan S6; `store::browser::store_move`),
//! and from the page's IndexedDB mirror into the worker's pool (one home, e2ee.md §9.1), in a
//! dedicated worker like the member core's. Run like `tests/web_sqlite.rs`:
//!
//! `cargo test --target wasm32-unknown-unknown -p teamcraft-core --no-default-features
//! --features web-sqlite,ui,test-hooks --test web_store_move`
//!
//! Every test runs within [`TEST_DEADLINE`] ([`bounded`]): a lock, a file handle or a message nobody
//! answers fails the test by name instead of hanging until the runner kills the browser. The runner
//! gives the whole file `WASM_BINDGEN_TEST_TIMEOUT` (20 s by default, more in CI and
//! `.cargo/config.toml`, issue #2727).
//!
//! `bench_move_large_workspace` (ignored) moves the web-sized large workspace (30,000 messages) and
//! reports the time: run it alone, in a release build, with `--include-ignored --nocapture`.
#![cfg(all(
  target_arch = "wasm32",
  feature = "web-sqlite",
  feature = "ui",
  feature = "test-hooks"
))]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(
  clippy::arc_with_non_send_sync,
  reason = "the large-workspace fixture takes the store as an Arc, as natively; the browser's stores stay on one thread"
)]

mod common;

use std::future::Future;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use common::large_workspace::{Seeded, Shape};
use futures_util::future::{Either, select};
use rand_core::{OsRng, RngCore};
use teamcraft_core::store::{
  DEFAULT_MESSAGE_CACHE_BYTES, IndexedDbStore, LocalStore, MessageContent, MessageFilter, OpfsStore,
  PushStore, SqlCipherLimits, SqlCipherStore, SqlOpening, SqlPlace, StoreError, StoreHome, StoredMessage,
  Table, TrackedStore, WebStore, delete_sql_store, delete_web_store, flush_sql_store_in_page,
  forget_sql_store_in_page, has_page_sql_store, has_sql_store_files, has_worker_store_files,
  open_moved_sql_store, open_push_store, open_sql_store, open_sql_store_in_page, release_sql_store_files,
  set_move_batch_for_tests, set_storage_room_for_tests, store_home, write_group,
};
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_proto::{ClientMessageId, ConversationId, Id, Snowflake, UserId};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::{console_log, wasm_bindgen_test, wasm_bindgen_test_configure};
use web_time::Instant;

wasm_bindgen_test_configure!(run_in_dedicated_worker);

/// Conversations of the stores [`fill`] writes.
const CONVERSATIONS: [i64; 3] = [11, 12, 13];
/// Records per commit of the copy in these tests: a move of [`fill`]'s store takes several batches,
/// as a member's thousands of messages do with the browser's 8,192.
const TEST_RECORDS_PER_COMMIT: usize = 256;
/// Messages per conversation: with the entries and the catalog's nodes several batches of
/// [`TEST_RECORDS_PER_COMMIT`].
const MESSAGES_EACH: u32 = 350;
/// Messages [`fill`] writes in one group, as the sync does.
const MESSAGES_PER_GROUP: u32 = 100;
/// How long one test may take: each takes a few seconds at most, also on a slow CI runner.
const TEST_DEADLINE: Duration = Duration::from_secs(60);
/// What [`fill_page_store`] writes besides messages.
const PAGE_ENTRIES: [(Table, &str, &[u8]); 3] = [
  (Table::MlsStorage, "group-epoch", b"the group's state"),
  (Table::ContentKeys, "conversation-11", b"the conversation's key"),
  (Table::Outbox, "send-1", b"the message to send"),
];
/// Messages [`fill_page_store`] writes, more than a few pages' worth.
const PAGE_MESSAGES: u32 = 2_000;
/// The web-sized large workspace of the store benchmarks (`tests/web_sqlite.rs`).
const WEB_SHAPE: Shape = Shape {
  conversations: 300,
  messages: 30_000,
};

#[wasm_bindgen_test]
async fn a_record_log_moves_and_goes() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let store = OpfsStore::open(&name, &key).await.unwrap().0;
    fill(&store);
    store.flush().unwrap();
    drop(store);
    let mut percents = Vec::new();

    let (moved, opening) = open_moved_sql_store(
      SqlPlace::Worker,
      &name,
      &key,
      SqlCipherLimits::default(),
      |percent| {
        percents.push(percent);
        ControlFlow::Continue(())
      },
    )
    .await
    .unwrap();

    let SqlOpening::Moved(report) = opening else {
      panic!("not moved: {opening:?}");
    };
    assert_eq!(report.messages, total_messages());
    assert_eq!(report.unopened, 0);
    assert!(percents.windows(2).all(|pair| pair[0] <= pair[1]), "{percents:?}");
    assert_eq!(percents.last(), Some(&95));
    assert_filled(&moved);
    assert!(!OpfsStore::has_log(&name).await.unwrap(), "the record log went");
    close(moved, &name);
    let (again, opening) = open_plain(&name, &key).await;
    assert_eq!(opening, SqlOpening::Opened);
    assert_filled(&again);
    close(again, &name);
    delete_web_store(&name).await.unwrap();
  })
  .await;
}

#[wasm_bindgen_test]
async fn indexed_db_records_move_and_the_key_stays() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let store = IndexedDbStore::open(&name, &key).await.unwrap();
    fill(&store);
    store.flush().await.unwrap();
    drop(store);

    let (moved, opening) = open_plain(&name, &key).await;

    assert!(matches!(opening, SqlOpening::Moved(_)), "{opening:?}");
    assert_filled(&moved);
    close(moved, &name);
    let emptied = IndexedDbStore::open(&name, &key).await.unwrap();
    assert!(
      emptied.list(Table::Users).unwrap().is_empty(),
      "IndexedDB's records went"
    );
    drop(emptied);
    assert!(has_worker_store_files(&name).await.unwrap());
    delete_web_store(&name).await.unwrap();
    assert!(!has_sql_store_files(&name).await.unwrap());
  })
  .await;
}

/// A member who ran the core in the page turns the worker on (or, once #2407 is fixed, every member
/// starts in it): the store moves from the page's IndexedDB mirror into the worker's pool, the same
/// encrypted pages, every table as it was, and lives there from then on.
#[wasm_bindgen_test]
async fn a_page_store_moves_into_the_worker() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    assert_eq!(store_home(&name).await.unwrap(), StoreHome::Page, "nowhere yet");
    let page = open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap();
    fill_page_store(&page);
    let_page_go(page, &name).await;
    assert_eq!(store_home(&name).await.unwrap(), StoreHome::Page);

    let (moved, opening) = open_plain(&name, &key).await;

    assert_eq!(opening, SqlOpening::Opened);
    assert_page_store(&moved);
    assert!(
      !has_page_sql_store(&name).await.unwrap(),
      "the mirror was emptied"
    );
    close(moved, &name);
    assert_eq!(store_home(&name).await.unwrap(), StoreHome::Worker);
    let (again, opening) = open_plain(&name, &key).await;
    assert_eq!(opening, SqlOpening::Opened);
    assert_page_store(&again);
    close(again, &name);
    delete_web_store(&name).await.unwrap();
  })
  .await;
}

/// While the page's mirror holds the store it is the store: a move cut short (the pool written, the
/// mirror not emptied yet), or a pool left from an earlier try, is written over from the mirror at
/// the next start.
#[wasm_bindgen_test]
async fn the_page_store_wins_over_a_pool_until_its_move_finished() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let pool = open_sql_store(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap();
    pool.put(Table::Users, "pool", b"an earlier try").unwrap();
    close(pool, &name);
    let page = open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap();
    fill_page_store(&page);
    let_page_go(page, &name).await;
    assert_eq!(store_home(&name).await.unwrap(), StoreHome::Page);

    let (moved, _) = open_plain(&name, &key).await;

    assert_page_store(&moved);
    assert_eq!(moved.get(Table::Users, "pool").unwrap(), None);
    close(moved, &name);
    delete_web_store(&name).await.unwrap();
  })
  .await;
}

/// A push reads a copy of the store where it lives (e2ee.md §9.1, "Push previews"): the page's
/// mirror while the core runs in the page, the worker's pool once the store moved there.
#[wasm_bindgen_test]
async fn a_push_reads_the_store_where_it_lives() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let page = open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap();
    fill_page_store(&page);
    let_page_go(page, &name).await;

    let from_page = open_push_store(&name, &key).await.unwrap();
    assert_push_reads_page_store(&from_page);
    drop(from_page);

    let (moved, _) = open_plain(&name, &key).await;
    close(moved, &name);
    let from_pool = open_push_store(&name, &key).await.unwrap();
    assert_push_reads_page_store(&from_pool);
    drop(from_pool);
    delete_web_store(&name).await.unwrap();
  })
  .await;
}

#[wasm_bindgen_test]
async fn a_new_member_opens_an_empty_store() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);

    let (store, opening) = open_plain(&name, &key).await;

    assert_eq!(opening, SqlOpening::Opened);
    assert!(store.list(Table::Users).unwrap().is_empty());
    close(store, &name);
    delete_web_store(&name).await.unwrap();
  })
  .await;
}

#[wasm_bindgen_test]
async fn a_stopped_move_goes_on_where_it_stopped() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let store = OpfsStore::open(&name, &key).await.unwrap().0;
    fill(&store);
    store.flush().unwrap();
    drop(store);

    // A handover to another tab while the copy runs: it stops after its first batch.
    let stopped = open_moved_sql_store(
      SqlPlace::Worker,
      &name,
      &key,
      SqlCipherLimits::default(),
      |percent| {
        if percent > 0 {
          ControlFlow::Break(())
        } else {
          ControlFlow::Continue(())
        }
      },
    )
    .await;
    assert!(matches!(stopped, Err(StoreError::InUse)), "{stopped:?}");
    release_sql_store_files(&name).unwrap();
    assert!(
      OpfsStore::has_log(&name).await.unwrap(),
      "the sealed records stay"
    );
    let mut first_percent = None;
    let (moved, opening) = open_moved_sql_store(
      SqlPlace::Worker,
      &name,
      &key,
      SqlCipherLimits::default(),
      |percent| {
        first_percent.get_or_insert(percent);
        ControlFlow::Continue(())
      },
    )
    .await
    .unwrap();

    assert!(matches!(opening, SqlOpening::Moved(_)), "{opening:?}");
    assert!(first_percent.unwrap() > 0, "went on after the first batch");
    assert_filled(&moved);
    close(moved, &name);
    delete_web_store(&name).await.unwrap();
  })
  .await;
}

#[wasm_bindgen_test]
async fn a_wrong_key_keeps_the_sealed_records_and_no_copy() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let store = OpfsStore::open(&name, &key).await.unwrap().0;
    fill(&store);
    store.flush().unwrap();
    drop(store);
    let wrong = SymmetricKey::generate(&mut OsRng);

    let refused = open_moved_sql_store(
      SqlPlace::Worker,
      &name,
      &wrong,
      SqlCipherLimits::default(),
      |_| ControlFlow::Continue(()),
    )
    .await;

    assert!(matches!(refused, Err(StoreError::WrongKey)), "{refused:?}");
    release_sql_store_files(&name).unwrap();
    assert!(OpfsStore::has_log(&name).await.unwrap());
    // The copy under the wrong key was dropped: the right key starts the move afresh.
    let (moved, opening) = open_plain(&name, &key).await;
    assert!(matches!(opening, SqlOpening::Moved(_)), "{opening:?}");
    assert_filled(&moved);
    close(moved, &name);
    delete_web_store(&name).await.unwrap();
  })
  .await;
}

#[wasm_bindgen_test]
async fn a_moved_store_removes_sealed_records_left_over() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let (moved, _) = open_plain(&name, &key).await;
    moved.put(Table::Users, "1", b"one").unwrap();
    close(moved, &name);
    // Sealed records written after the move (an old version's tab).
    let sealed = IndexedDbStore::open(&name, &key).await.unwrap();
    sealed.put(Table::Users, "2", b"two").unwrap();
    sealed.flush().await.unwrap();
    drop(sealed);

    let (store, opening) = open_plain(&name, &key).await;

    assert_eq!(opening, SqlOpening::Opened);
    assert_eq!(
      store.list(Table::Users).unwrap(),
      vec![("1".to_owned(), b"one".to_vec())]
    );
    close(store, &name);
    let sealed = IndexedDbStore::open(&name, &key).await.unwrap();
    assert!(sealed.list(Table::Users).unwrap().is_empty());
    drop(sealed);
    delete_web_store(&name).await.unwrap();
  })
  .await;
}

#[wasm_bindgen_test]
async fn a_pool_another_worker_holds_is_in_use() {
  bounded(async {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let (store, _) = open_plain(&name, &key).await;
    close(store, &name);
    // Another tab's worker holding the files, as its pool does.
    let held = hold_pool_files(&name).await;

    let refused = open_moved_sql_store(SqlPlace::Worker, &name, &key, SqlCipherLimits::default(), |_| {
      ControlFlow::Continue(())
    })
    .await;

    assert!(matches!(refused, Err(StoreError::InUse)), "{refused:?}");
    release_handles(&held);
    delete_sql_store(&name).await.unwrap();
  })
  .await;
}

mod service_worker {
  use super::*;

  #[wasm_bindgen_test]
  async fn reads_a_copy_of_the_sql_store_while_the_worker_holds_it() {
    bounded(async {
      let name = database_name();
      let key = SymmetricKey::generate(&mut OsRng);
      let (store, _) = open_plain(&name, &key).await;
      store.put(Table::Users, "1", b"one").unwrap();
      store.upsert_message(&message(11, 1)).unwrap();
      // Not written back: the newest commits are in the log only.
      store.put(Table::Users, "2", b"two").unwrap();

      let pushed = open_push_store(&name, &key).await.unwrap();

      assert!(pushed.is_sql());
      assert_eq!(pushed.get(Table::Users, "2").unwrap(), Some(b"two".to_vec()));
      assert_eq!(pushed.messages(id(11), MessageFilter::All).unwrap().len(), 1);
      assert!(
        pushed.put(Table::Users, "3", b"three").is_err(),
        "the copy never writes"
      );
      drop(pushed);
      assert_eq!(store.get(Table::Users, "3").unwrap(), None);
      close(store, &name);
      delete_web_store(&name).await.unwrap();
    })
    .await;
  }

  #[wasm_bindgen_test]
  async fn a_store_still_moving_is_read_from_its_sealed_records() {
    bounded(async {
      let name = database_name();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = OpfsStore::open(&name, &key).await.unwrap().0;
      fill(&store);
      store.flush().unwrap();
      drop(store);
      let stopped = open_moved_sql_store(
        SqlPlace::Worker,
        &name,
        &key,
        SqlCipherLimits::default(),
        |percent| {
          if percent > 0 {
            ControlFlow::Break(())
          } else {
            ControlFlow::Continue(())
          }
        },
      )
      .await;
      assert!(matches!(stopped, Err(StoreError::InUse)), "{stopped:?}");
      release_sql_store_files(&name).unwrap();

      let pushed = open_push_store(&name, &key).await.unwrap();

      assert!(!pushed.is_sql());
      let first = Table::ALL[0];
      assert_eq!(
        pushed.get(first, "key-0").unwrap(),
        Some(format!("value of {}", first.name()).into_bytes())
      );
      drop(pushed);
      delete_web_store(&name).await.unwrap();
    })
    .await;
  }

  #[wasm_bindgen_test]
  async fn a_member_who_never_moved_is_read_from_the_sealed_records() {
    bounded(async {
      let name = database_name();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = IndexedDbStore::open(&name, &key).await.unwrap();
      store.put(Table::Users, "1", b"one").unwrap();
      store.flush().await.unwrap();
      drop(store);

      let pushed = open_push_store(&name, &key).await.unwrap();

      assert!(!pushed.is_sql());
      assert_eq!(pushed.get(Table::Users, "1").unwrap(), Some(b"one".to_vec()));
      drop(pushed);
      delete_web_store(&name).await.unwrap();
    })
    .await;
  }
}

mod quota {
  use super::*;

  #[wasm_bindgen_test]
  async fn a_group_lost_to_a_full_quota_is_reported_until_there_is_room() {
    bounded(async {
      let name = database_name();
      let key = SymmetricKey::generate(&mut OsRng);
      let (store, _) = open_plain(&name, &key).await;
      let store = WebStore::sql(store);

      store.begin_writes().unwrap();
      store.put(Table::Users, "1", b"one").unwrap();
      // As SQLite does when the pool's write is refused: the group rolls back whole.
      store.fail_writes();
      assert!(store.end_writes().is_err());
      set_storage_room_for_tests(Some(1024));
      let full = store.flush().await;
      let stays_full = store.flush().await;
      set_storage_room_for_tests(Some(1 << 30));
      let room_again = store.flush().await;
      set_storage_room_for_tests(None);

      assert!(matches!(full, Err(StoreError::QuotaExceeded)), "{full:?}");
      assert!(
        matches!(stays_full, Err(StoreError::QuotaExceeded)),
        "{stays_full:?}"
      );
      assert!(room_again.is_ok(), "{room_again:?}");
      assert!(!store.is_backlogged());
      assert!(
        store.get(Table::Users, "1").unwrap().is_none(),
        "the lost group left nothing"
      );
      drop(store);
      release_sql_store_files(&name).unwrap();
      delete_sql_store(&name).await.unwrap();
    })
    .await;
  }

  #[wasm_bindgen_test]
  async fn a_full_quota_pauses_the_sync() {
    bounded(async {
      let name = database_name();
      let key = SymmetricKey::generate(&mut OsRng);
      let (store, _) = open_plain(&name, &key).await;
      let store = WebStore::sql(store);
      let revision = store.write_revision();
      store.put(Table::Users, "1", b"one").unwrap();
      assert_ne!(store.write_revision(), revision, "a commit moves the revision");

      store.begin_writes().unwrap();
      store.put(Table::Users, "2", b"two").unwrap();
      store.fail_writes();
      assert!(store.end_writes().is_err());
      set_storage_room_for_tests(Some(0));
      assert!(store.flush().await.is_err());
      let is_paused = store.is_backlogged();
      // A later group that commits (a read marker, room freed elsewhere) ends it.
      set_storage_room_for_tests(None);
      store.put(Table::Users, "3", b"three").unwrap();
      let flushed = store.flush().await;

      assert!(is_paused);
      assert!(flushed.is_ok(), "{flushed:?}");
      assert!(!store.is_backlogged());
      drop(store);
      release_sql_store_files(&name).unwrap();
      delete_sql_store(&name).await.unwrap();
    })
    .await;
  }

  #[wasm_bindgen_test]
  async fn a_lost_group_with_room_is_reported_once() {
    bounded(async {
      let name = database_name();
      let key = SymmetricKey::generate(&mut OsRng);
      let (store, _) = open_plain(&name, &key).await;
      let store = WebStore::sql(store);

      store.begin_writes().unwrap();
      store.put(Table::Users, "1", b"one").unwrap();
      store.fail_writes();
      assert!(store.end_writes().is_err());
      set_storage_room_for_tests(Some(1 << 30));
      let first = store.flush().await;
      let second = store.flush().await;
      set_storage_room_for_tests(None);

      assert!(matches!(first, Err(StoreError::GroupFailed(_))), "{first:?}");
      assert!(second.is_ok(), "{second:?}");
      drop(store);
      release_sql_store_files(&name).unwrap();
      delete_sql_store(&name).await.unwrap();
    })
    .await;
  }
}

/// A member's store moving from the page's mirror into the worker's pool (the member turns the
/// worker on; every member once it is the default, #2407): 100,000 messages, built in the page path
/// here in the worker (IndexedDB is there too), then moved by the worker's open.
#[wasm_bindgen_test]
#[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
async fn bench_move_page_store_to_worker() {
  set_move_batch_for_tests(None);
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let shape = Shape {
    conversations: 300,
    messages: 100_000,
  };
  let store = Arc::new(
    open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap(),
  );
  let seeded = Seeded::build(shape, Arc::clone(&store)).await;
  let_page_go(Arc::into_inner(store).unwrap(), &name).await;
  let started = Instant::now();

  let (moved, opening) = open_plain(&name, &key).await;

  let move_ms = started.elapsed().as_secs_f64() * 1000.0;
  assert_eq!(opening, SqlOpening::Opened);
  console_log!("BENCH move from the page to the worker, 100,000 messages: {move_ms:.0} ms");
  assert!(moved.feed_len(seeded.longest).unwrap() > 0);
  close(moved, &name);
  delete_web_store(&name).await.unwrap();
}

#[wasm_bindgen_test]
#[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
async fn bench_move_large_workspace() {
  set_move_batch_for_tests(None);
  for kind in ["record log", "IndexedDB"] {
    let name = database_name();
    let key = SymmetricKey::generate(&mut OsRng);
    let started = Instant::now();
    let seeded = if kind == "record log" {
      let store = Arc::new(OpfsStore::open(&name, &key).await.unwrap().0);
      let seeded = Seeded::build(WEB_SHAPE, Arc::clone(&store)).await;
      let store = Arc::into_inner(store).unwrap();
      store.flush().unwrap();
      store.checkpoint().unwrap();
      seeded
    } else {
      let store = Arc::new(IndexedDbStore::open(&name, &key).await.unwrap());
      let seeded = Seeded::build(WEB_SHAPE, Arc::clone(&store)).await;
      Arc::into_inner(store).unwrap().flush().await.unwrap();
      seeded
    };
    console_log!(
      "BENCH move from {kind}: built in {:.0} ms",
      started.elapsed().as_secs_f64() * 1000.0
    );
    let started = Instant::now();

    let (moved, opening) = open_plain(&name, &key).await;

    let move_ms = started.elapsed().as_secs_f64() * 1000.0;
    let SqlOpening::Moved(report) = opening else {
      panic!("not moved: {opening:?}");
    };
    console_log!(
      "BENCH move from {kind}: {move_ms:.0} ms, {} entries, {} messages, {} left behind",
      report.entries,
      report.messages,
      report.derived
    );
    let longest = seeded.longest;
    assert!(moved.feed_len(longest).unwrap() >= usize::try_from(WEB_SHAPE.rows_of(0)).unwrap());
    let tracked = Arc::new(TrackedStore::with_message_cache(
      std::rc::Rc::new(moved),
      DEFAULT_MESSAGE_CACHE_BYTES,
    ));
    let listed = seeded.backend(&tracked).whole_list_pass().into_listed();
    assert_eq!(listed.len(), seeded.conversations.len());
    drop(tracked);
    release_sql_store_files(&name).unwrap();
    delete_web_store(&name).await.unwrap();
  }
}

/// Runs a test's body with the copy's test batch ([`TEST_RECORDS_PER_COMMIT`]) and fails it after
/// [`TEST_DEADLINE`]: a hang (a lock, a file handle or a message nobody answers) then names the test,
/// instead of the runner killing the browser with every test after it unreported (issue #2727).
async fn bounded(body: impl Future<Output = ()>) {
  set_move_batch_for_tests(Some(TEST_RECORDS_PER_COMMIT));
  let deadline = teamcraft_core::platform::sleep(TEST_DEADLINE);
  let has_finished = matches!(select(pin!(body), pin!(deadline)).await, Either::Left(_));
  set_move_batch_for_tests(None);
  if !has_finished {
    panic!(
      "the test didn't finish within {} s: something it waits for never answers",
      TEST_DEADLINE.as_secs()
    );
  }
}

/// Takes a sync access handle on every file of the store's pool, as another worker's pool would.
async fn hold_pool_files(name: &str) -> js_sys::Array {
  let hold = js_sys::Function::new_with_args(
    "path",
    "return (async () => { let dir = await navigator.storage.getDirectory(); \
     for (const part of path.split('/')) dir = await dir.getDirectoryHandle(part); \
     const handles = []; for await (const [, handle] of dir.entries()) { \
     if (handle.kind === 'file') handles.push(await handle.createSyncAccessHandle()); } \
     return handles; })();",
  );
  let path = format!("teamcraft-sql/{name}/.opaque");
  let promise: js_sys::Promise = hold.call1(&JsValue::NULL, &path.into()).unwrap().into();
  JsFuture::from(promise).await.unwrap().unchecked_into()
}

/// Closes the handles [`hold_pool_files`] took.
fn release_handles(handles: &js_sys::Array) {
  for handle in handles.iter() {
    handle
      .unchecked_into::<web_sys::FileSystemSyncAccessHandle>()
      .close();
  }
}

/// [`open_moved_sql_store`] without watching the progress.
async fn open_plain(name: &str, key: &SymmetricKey) -> (SqlCipherStore, SqlOpening) {
  open_moved_sql_store(SqlPlace::Worker, name, key, SqlCipherLimits::default(), |_| {
    ControlFlow::Continue(())
  })
  .await
  .unwrap()
}

fn close(store: SqlCipherStore, name: &str) {
  drop(store);
  release_sql_store_files(name).unwrap();
}

/// What a page store holds in these tests: local-only state (MLS state, a key, the outbox) and a
/// conversation's messages.
fn fill_page_store(store: &impl LocalStore) {
  write_group(store, || -> Result<(), StoreError> {
    for (table, key, value) in PAGE_ENTRIES {
      store.put(table, key, value)?;
    }
    for n in 0..PAGE_MESSAGES {
      store.upsert_message(&message(CONVERSATIONS[0], n))?;
    }
    Ok(())
  })
  .unwrap();
}

fn assert_page_store(store: &impl LocalStore) {
  for (table, key, value) in PAGE_ENTRIES {
    assert_eq!(
      store.get(table, key).unwrap().as_deref(),
      Some(value),
      "{table:?}"
    );
  }
  let messages = store.messages(id(CONVERSATIONS[0]), MessageFilter::All).unwrap();
  assert_eq!(messages.len(), PAGE_MESSAGES as usize);
}

fn assert_push_reads_page_store(push: &PushStore) {
  let PushStore::Sql(copy) = push else {
    panic!("the push read the sealed records");
  };
  assert_page_store(copy.store());
}

/// The page's core lets go of its store (`Core::close`): closed, flushed to IndexedDB, forgotten in
/// memory.
async fn let_page_go(store: SqlCipherStore, name: &str) {
  drop(store);
  flush_sql_store_in_page(name).await.unwrap();
  forget_sql_store_in_page(name);
}

/// One entry in every table (the MLS state, the outbox and the pending actions among them), and
/// [`MESSAGES_EACH`] messages in each of [`CONVERSATIONS`], in groups as the sync writes them.
fn fill(store: &impl LocalStore) {
  write_group(store, || -> Result<(), StoreError> {
    for (index, table) in Table::ALL.into_iter().enumerate() {
      store.put(
        table,
        &format!("key-{index}"),
        format!("value of {}", table.name()).as_bytes(),
      )?;
    }
    Ok(())
  })
  .unwrap();
  for conversation in CONVERSATIONS {
    for first in (0..MESSAGES_EACH).step_by(MESSAGES_PER_GROUP as usize) {
      write_group(store, || -> Result<(), StoreError> {
        for n in first..(first + MESSAGES_PER_GROUP).min(MESSAGES_EACH) {
          store.upsert_message(&message(conversation, n))?;
        }
        Ok(())
      })
      .unwrap();
    }
  }
}

/// The store holds what [`fill`] wrote, but for the tables built again after a move.
fn assert_filled(store: &SqlCipherStore) {
  let derived = [Table::SearchIndex, Table::SearchQueue, Table::EntryTallies];
  for (index, table) in Table::ALL.into_iter().enumerate() {
    let expected = if derived.contains(&table) {
      Vec::new()
    } else {
      vec![(
        format!("key-{index}"),
        format!("value of {}", table.name()).into_bytes(),
      )]
    };
    assert_eq!(store.list(table).unwrap(), expected, "{}", table.name());
  }
  for conversation in CONVERSATIONS {
    let conversation: ConversationId = id(conversation);
    let messages = store.messages(conversation, MessageFilter::All).unwrap();
    assert_eq!(messages.len(), MESSAGES_EACH as usize, "{conversation}");
    assert_eq!(store.feed_len(conversation).unwrap(), MESSAGES_EACH as usize);
  }
}

fn total_messages() -> u64 {
  CONVERSATIONS.len() as u64 * u64::from(MESSAGES_EACH)
}

fn message(conversation: i64, n: u32) -> StoredMessage {
  let mut client = [0u8; 16];
  client[..4].copy_from_slice(&n.to_be_bytes());
  StoredMessage {
    conversation_id: id(conversation),
    client_message_id: ClientMessageId::from_bytes(client),
    maybe_server_id: Some(id(1_000_000 + i64::from(n))),
    sender_user_id: id::<UserId>(5),
    maybe_thread_id: None,
    sent_at_ms: 1_700_000_000_000 + i64::from(n),
    content: MessageContent::text(format!("message {n} of {conversation}"), Vec::new()),
    is_edited: false,
    edits: Vec::new(),
    maybe_edit_id: None,
    is_pinned: false,
    maybe_verified_commit: None,
    maybe_server_change: None,
    maybe_unreadable: None,
  }
}

fn id<T: Id>(raw: i64) -> T {
  T::from_snowflake(Snowflake::new(raw).unwrap())
}

fn database_name() -> String {
  format!("teamcraft-test-{}", OsRng.next_u64())
}
