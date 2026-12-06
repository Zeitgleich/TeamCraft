//! The encrypted SQLite store in the page (store plan S7: a member's core by default, a meeting
//! guest's always): no OPFS sync access handles there, so the store runs in memory, or in memory
//! mirrored to IndexedDB (`relaxed-idb`). Run like `tests/web_sqlite.rs`; `bench_page_stores` (ignored) times a guest-sized
//! store against the sealed IndexedDB store guests used before S7.
//!
//! A test can't kill and reload the page, so "the page dies" is a snapshot of the mirror's IndexedDB
//! database, taken in a transaction made at that moment (IndexedDB runs transactions in the order
//! they were made, so the snapshot holds nothing the mirror writes later), restored into a database
//! this page never opened and opened from there, as a reloaded page would.
#![cfg(all(target_arch = "wasm32", feature = "web-sqlite", feature = "ui"))]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(
  clippy::arc_with_non_send_sync,
  reason = "the large-workspace fixture takes the store as an Arc, as natively; the browser's stores stay on one thread"
)]

mod common;

use std::ops::ControlFlow;
use std::sync::Arc;

use common::large_workspace::{Seeded, Shape};
use rand_core::{OsRng, RngCore};
use teamcraft_core::store::{
  IndexedDbStore, LocalStore, MessageContent, MessageFilter, OpfsStore, SqlCipherLimits, SqlCipherStore,
  SqlOpening, SqlPlace, StaticKeySource, StoreError, StoreHome, StoredMessage, Table, WebStore,
  delete_sql_store_in_page, flush_sql_store_in_page, has_page_sql_store, open_moved_sql_store,
  open_push_store, open_sql_store_in_page, store_home, write_group,
};
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_proto::{ClientMessageId, ConversationId, Id, Snowflake, UserId};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::{console_log, wasm_bindgen_test, wasm_bindgen_test_configure};
use web_time::Instant;

wasm_bindgen_test_configure!(run_in_browser);

/// A guest's store after a long meeting: the meeting chat and a few conversations.
const GUEST_SHAPE: Shape = Shape {
  conversations: 5,
  messages: 2_000,
};
const MARKER: &str = "a plaintext marker that must never reach IndexedDB";

#[wasm_bindgen_test]
async fn the_store_runs_in_memory_in_the_page() {
  let store =
    SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
  store.put(Table::Users, "1", b"one").unwrap();
  store.upsert_message(&message(7, 1, "hello")).unwrap();
  assert_eq!(
    store.get(Table::Users, "1").unwrap().as_deref(),
    Some(&b"one"[..])
  );
  assert_eq!(store.messages(id(7), MessageFilter::All).unwrap().len(), 1);
}

#[wasm_bindgen_test]
async fn the_page_store_keeps_its_data_in_indexed_db_encrypted() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
    .await
    .unwrap();
  store.put(Table::Users, "marker", MARKER.as_bytes()).unwrap();
  store.upsert_message(&message(7, 1, MARKER)).unwrap();
  drop(store);

  let reopened = open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
    .await
    .unwrap();
  assert_eq!(
    reopened.get(Table::Users, "marker").unwrap().as_deref(),
    Some(MARKER.as_bytes())
  );
  drop(reopened);
  // The mirror writes after the commit; give its IndexedDB transaction a moment.
  sleep_ms(200).await;
  let mirrored = indexed_db_bytes(&format!("teamcraft-sql-page-{name}")).await;
  assert!(mirrored.len() > 4096, "the pages are in IndexedDB");
  assert!(!contains(&mirrored, MARKER.as_bytes()), "a value in plaintext");
  assert!(
    !contains(&mirrored, b"SQLite format 3"),
    "an unencrypted database header"
  );
  delete_sql_store_in_page(&name).await.unwrap();
}

/// What a guest's core writes in one group before the server hears of it: the MLS state, a key
/// and the outbox entry of a send.
const DURABLE_GROUP: [(Table, &str, &[u8]); 3] = [
  (Table::MlsStorage, "group-epoch", b"the epoch after the commit"),
  (
    Table::ContentKeys,
    "conversation-7",
    b"the conversation's new key",
  ),
  (Table::Outbox, "send-1", b"the message to send"),
];

/// The web core's write barrier flushes before every request that changes server state: once the
/// flush returned, the group is in IndexedDB, and a page that dies then still has it on reload.
#[wasm_bindgen_test]
async fn a_flushed_group_is_there_after_the_page_dies() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = WebStore::sql_in_page(
    open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap(),
    &name,
  );
  let mirror = open_indexed_db(&mirror_database(&name)).await;

  write_durable_group(&store);
  store.flush().await.unwrap();
  let after_crash = snapshot_now(&mirror);

  let reloaded = reload(&key, after_crash).await;
  for (table, key, value) in DURABLE_GROUP {
    assert_eq!(
      reloaded.get(table, key).unwrap().as_deref(),
      Some(value),
      "{table:?}"
    );
  }
  close_indexed_db(&mirror);
  drop(store);
  delete_sql_store_in_page(&name).await.unwrap();
}

/// Without the flush, the group that was just committed isn't in IndexedDB yet when the page dies
/// at once (the mirror writes it after the commit): what the flush is for, and what the test above
/// would catch if it didn't wait.
#[wasm_bindgen_test]
async fn without_a_flush_the_last_group_is_not_there_yet() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = WebStore::sql_in_page(
    open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap(),
    &name,
  );
  let mirror = open_indexed_db(&mirror_database(&name)).await;
  store.put(Table::Users, "before", b"flushed").unwrap();
  store.flush().await.unwrap();

  write_durable_group(&store);
  let after_crash = snapshot_now(&mirror);

  let reloaded = reload(&key, after_crash).await;
  assert_eq!(
    reloaded.get(Table::Users, "before").unwrap().as_deref(),
    Some(&b"flushed"[..])
  );
  assert_eq!(reloaded.get(Table::MlsStorage, "group-epoch").unwrap(), None);
  // The mirror goes on writing it: the next flush has it.
  store.flush().await.unwrap();
  let later = reload(&key, snapshot_now(&mirror)).await;
  assert!(later.get(Table::MlsStorage, "group-epoch").unwrap().is_some());
  close_indexed_db(&mirror);
  drop(store);
  delete_sql_store_in_page(&name).await.unwrap();
}

/// A tab lets go of the store (handed over, `Core::close`) and owns it again later: it opens what
/// IndexedDB holds, which another tab wrote meanwhile (e2ee.md §9.4), not its own older copy in
/// memory, whose pages it would otherwise write over the other tab's.
#[wasm_bindgen_test]
async fn a_page_that_owns_the_store_again_reads_what_another_tab_wrote() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = WebStore::sql_in_page(
    open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap(),
    &name,
  );
  store.put(Table::Users, "first", b"this tab").unwrap();
  store.flush().await.unwrap();
  drop(store);

  // The other tab: the store as IndexedDB holds it, opened in a page of its own (here: a copy under
  // another name), written, flushed, and its pages back where this tab's mirror reads them.
  let mirror = open_indexed_db(&mirror_database(&name)).await;
  let other = database_name();
  restore_indexed_db(&mirror_database(&other), snapshot_now(&mirror)).await;
  close_indexed_db(&mirror);
  let other_tab = open_sql_store_in_page(&other, &key, SqlCipherLimits::default())
    .await
    .unwrap();
  other_tab.put(Table::Users, "second", b"the other tab").unwrap();
  for n in 0..500 {
    other_tab
      .upsert_message(&message(7, (n % 250) as u8, "a message the other tab synced"))
      .unwrap();
  }
  drop(other_tab);
  flush_sql_store_in_page(&other).await.unwrap();
  let written = open_indexed_db(&mirror_database(&other)).await;
  restore_indexed_db(&mirror_database(&name), snapshot_now(&written)).await;
  close_indexed_db(&written);

  let again = open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
    .await
    .unwrap();

  assert_eq!(
    again.get(Table::Users, "second").unwrap().as_deref(),
    Some(&b"the other tab"[..])
  );
  assert_eq!(
    again.get(Table::Users, "first").unwrap().as_deref(),
    Some(&b"this tab"[..])
  );
  drop(again);
  delete_sql_store_in_page(&name).await.unwrap();
  delete_sql_store_in_page(&other).await.unwrap();
}

/// Asking where a store lives opens no IndexedDB database that isn't there: the mirror would find
/// one at its version without its object store.
#[wasm_bindgen_test]
async fn looking_for_the_page_store_creates_nothing() {
  let name = database_name();

  assert!(!has_page_sql_store(&name).await.unwrap());
  assert_eq!(store_home(&name).await.unwrap(), StoreHome::Page);

  assert!(!database_exists(&mirror_database(&name)).await);
}

/// A member's (or a guest's) store the page ran on before: the sealed IndexedDB store moves into
/// the page's SQL store, is on disk before the sealed records go, and opens as moved after. A guest
/// whose page reloads after an update keeps the device this way.
#[wasm_bindgen_test]
async fn a_sealed_store_moves_into_the_page_store() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let sealed = IndexedDbStore::open(&name, &key).await.unwrap();
  write_durable_group(&sealed);
  sealed
    .upsert_message(&message(7, 1, "before the update"))
    .unwrap();
  sealed.flush().await.unwrap();
  drop(sealed);

  let (moved, opening) =
    open_moved_sql_store(SqlPlace::Page, &name, &key, SqlCipherLimits::default(), |_| {
      ControlFlow::Continue(())
    })
    .await
    .unwrap();

  let SqlOpening::Moved(report) = opening else {
    panic!("not moved: {opening:?}");
  };
  assert_eq!(report.messages, 1);
  for (table, key, value) in DURABLE_GROUP {
    assert_eq!(
      moved.get(table, key).unwrap().as_deref(),
      Some(value),
      "{table:?}"
    );
  }
  assert_eq!(moved.messages(id(7), MessageFilter::All).unwrap().len(), 1);
  let emptied = IndexedDbStore::open(&name, &key).await.unwrap();
  assert!(
    emptied.list(Table::Outbox).unwrap().is_empty(),
    "the sealed records went"
  );
  drop(emptied);
  let mirror = open_indexed_db(&mirror_database(&name)).await;
  let on_disk = reload(&key, snapshot_now(&mirror)).await;
  assert!(
    on_disk.get(Table::Outbox, "send-1").unwrap().is_some(),
    "the copy was in IndexedDB before the sealed records went"
  );
  close_indexed_db(&mirror);
  drop(moved);
  let (again, opening) =
    open_moved_sql_store(SqlPlace::Page, &name, &key, SqlCipherLimits::default(), |_| {
      ControlFlow::Continue(())
    })
    .await
    .unwrap();
  assert_eq!(opening, SqlOpening::Opened);
  assert!(again.get(Table::Outbox, "send-1").unwrap().is_some());
  drop(again);
  delete_sql_store_in_page(&name).await.unwrap();
  OpfsStore::delete(&name).await.unwrap();
}

/// A page that never opened the store deletes its IndexedDB database (a later guest page cleaning
/// up after one closed without leaving).
#[wasm_bindgen_test]
async fn another_page_deletes_the_mirrors_database() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = WebStore::sql_in_page(
    open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap(),
    &name,
  );
  store.put(Table::Users, "1", b"one").unwrap();
  store.flush().await.unwrap();
  let left_behind = database_name();
  let mirror = open_indexed_db(&mirror_database(&name)).await;
  restore_indexed_db(&mirror_database(&left_behind), snapshot_now(&mirror)).await;
  close_indexed_db(&mirror);
  assert!(database_exists(&mirror_database(&left_behind)).await);

  delete_sql_store_in_page(&left_behind).await.unwrap();

  assert!(!database_exists(&mirror_database(&left_behind)).await);
  drop(store);
  delete_sql_store_in_page(&name).await.unwrap();
}

/// What the write barrier adds to a request in a guest's page: a flush after a small group (a
/// send: the message and its outbox entry; an MLS commit's state) and after a catch-up's group of
/// 50 messages, on a guest-sized store. Medians of 20.
#[wasm_bindgen_test]
#[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
async fn bench_page_flush() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = Arc::new(WebStore::sql_in_page(
    open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap(),
    &name,
  ));
  Seeded::build(GUEST_SHAPE, Arc::clone(&store)).await;
  store.flush().await.unwrap();
  let mut small = Vec::new();
  let mut catch_up = Vec::new();
  for round in 0..20_u8 {
    write_durable_group(store.as_ref());
    let started = Instant::now();
    store.flush().await.unwrap();
    small.push(millis(started));
    write_group(store.as_ref(), || -> Result<(), StoreError> {
      for n in 0..50_u8 {
        store.upsert_message(&message(
          9,
          n.wrapping_add(round.wrapping_mul(50)),
          "a message of a catch-up",
        ))?;
      }
      Ok(())
    })
    .unwrap();
    let started = Instant::now();
    store.flush().await.unwrap();
    catch_up.push(millis(started));
  }
  console_log!(
    "BENCH page flush: small group {:.1} ms, 50 messages {:.1} ms (medians of 20)",
    median(small),
    median(catch_up)
  );
  drop(store);
  delete_sql_store_in_page(&name).await.unwrap();
}

/// A guest-sized store in the page: the SQL store on its IndexedDB mirror and in memory, against
/// the sealed IndexedDB store.
#[wasm_bindgen_test]
#[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
async fn bench_page_stores() {
  let key = SymmetricKey::generate(&mut OsRng);

  let name = database_name();
  let started = Instant::now();
  let store = Arc::new(
    open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap(),
  );
  let seeded = Seeded::build(GUEST_SHAPE, Arc::clone(&store)).await;
  let build_ms = millis(started);
  drop(store);
  sleep_ms(500).await;
  let mut opens = Vec::new();
  for _ in 0..3 {
    let started = Instant::now();
    let store = open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
      .await
      .unwrap();
    let tail = store.feed_len(seeded.longest).unwrap();
    assert!(tail > 0);
    opens.push(millis(started));
  }
  console_log!(
    "BENCH page sqlite-relaxed-idb build={build_ms:.0} ms open+feed_len={:.1} ms (reopen in the same page: from the mirror's memory)",
    median(opens)
  );
  delete_sql_store_in_page(&name).await.unwrap();

  let started = Instant::now();
  let store = Arc::new(SqlCipherStore::open_in_memory(&StaticKeySource::new(key.duplicate())).unwrap());
  let _seeded = Seeded::build(GUEST_SHAPE, Arc::clone(&store)).await;
  console_log!("BENCH page sqlite-memory build={:.0} ms", millis(started));

  let name = database_name();
  let started = Instant::now();
  let store = Arc::new(IndexedDbStore::open(&name, &key).await.unwrap());
  let seeded = Seeded::build(GUEST_SHAPE, Arc::clone(&store)).await;
  store.flush().await.unwrap();
  let build_ms = millis(started);
  drop(store);
  let mut opens = Vec::new();
  for _ in 0..3 {
    let started = Instant::now();
    let store = IndexedDbStore::open(&name, &key).await.unwrap();
    assert!(store.feed_len(seeded.longest).unwrap() > 0);
    opens.push(millis(started));
  }
  console_log!(
    "BENCH page sealed-indexeddb build={build_ms:.0} ms open+feed_len={:.1} ms",
    median(opens)
  );
  OpfsStore::delete(&name).await.unwrap();
}

/// A member's store in the page (a member's core runs there by default): the page path against the
/// sealed IndexedDB store members used before, at a member's sizes, opened by a page that never had
/// it in memory. The test runner can't load a second page on the same origin, so each store's
/// IndexedDB database is copied, as it is, into one this page never opened, and that copy is opened:
/// the whole open reads from IndexedDB, as a fresh page's would. What each holds in memory is the
/// database (the page path, in the mirror's pages) or every record's ciphertext (the sealed store);
/// the wasm memory is printed beside it (SQLite's page cache and the Rust heap). The first start
/// after the update moves the sealed store in (`bench_page_member_move`). docs/performance.md,
/// "Page members", has the numbers.
mod page_members {
  use super::*;

  /// The page path's sizes; the sealed store only up to [`SEALED_UP_TO`] (it goes with S8).
  const SIZES: [i64; 3] = [30_000, 100_000, 300_000];
  const SEALED_UP_TO: i64 = 100_000;
  /// How long the mirror gets to write its pages to IndexedDB after the build.
  const MIRROR_SETTLE_MS: i32 = 15_000;

  #[wasm_bindgen_test]
  #[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
  async fn bench_page_members() {
    let key = SymmetricKey::generate(&mut OsRng);
    for messages in SIZES {
      let shape = Shape {
        conversations: 300,
        messages,
      };
      let built = database_name();
      let store = Arc::new(
        open_sql_store_in_page(&built, &key, SqlCipherLimits::default())
          .await
          .unwrap(),
      );
      Seeded::build(shape, Arc::clone(&store)).await;
      drop(store);
      flush_sql_store_in_page(&built).await.unwrap();
      sleep_ms(MIRROR_SETTLE_MS).await;
      let fresh = database_name();
      copy_database(&mirror_database(&built), &mirror_database(&fresh)).await;
      delete_sql_store_in_page(&built).await.unwrap();
      let held = indexed_db_bytes(&mirror_database(&fresh)).await.len();
      let wasm_before = wasm_mib();
      let started = Instant::now();
      let store = open_sql_store_in_page(&fresh, &key, SqlCipherLimits::default())
        .await
        .unwrap();
      let open_ms = millis(started);
      let listed = store.list(Table::Conversations).unwrap().len();
      assert!(listed >= 300, "{listed} conversations");
      report("sqlite-relaxed-idb", messages, open_ms, held);
      console_log!(
        "BENCH page member sqlite-relaxed-idb {messages}: wasm memory {wasm_before:.1} -> {:.1} MiB (the build's high-water mark)",
        wasm_mib()
      );
      // What a push in the service worker reads: a copy of the mirror, opened in memory.
      let started = Instant::now();
      let push = open_push_store(&fresh, &key).await.unwrap();
      let push_ms = millis(started);
      assert!(push.is_sql());
      drop(push);
      console_log!("BENCH page member sqlite-relaxed-idb {messages}: a push's copy {push_ms:.0} ms");
      drop(store);
      delete_sql_store_in_page(&fresh).await.unwrap();
      if messages > SEALED_UP_TO {
        continue;
      }

      let sealed = database_name();
      let store = Arc::new(IndexedDbStore::open(&sealed, &key).await.unwrap());
      Seeded::build(shape, Arc::clone(&store)).await;
      Arc::into_inner(store).unwrap().flush().await.unwrap();
      let held = indexed_db_record_bytes(&sealed).await;
      let started = Instant::now();
      let store = IndexedDbStore::open(&sealed, &key).await.unwrap();
      let listed = store.list(Table::Conversations).unwrap().len();
      let open_ms = millis(started);
      assert!(listed >= 300, "{listed} conversations");
      report("sealed-indexeddb", messages, open_ms, held);
      drop(store);
      OpfsStore::delete(&sealed).await.unwrap();
    }
  }

  /// A member's first start in the page after the update: the sealed IndexedDB store moves into the
  /// page's SQL store (`store_move`, `SqlPlace::Page`), flushed before the sealed records go.
  #[wasm_bindgen_test]
  #[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
  async fn bench_page_member_move() {
    let key = SymmetricKey::generate(&mut OsRng);
    for messages in [30_000, SEALED_UP_TO] {
      let shape = Shape {
        conversations: 300,
        messages,
      };
      let name = database_name();
      let store = Arc::new(IndexedDbStore::open(&name, &key).await.unwrap());
      Seeded::build(shape, Arc::clone(&store)).await;
      Arc::into_inner(store).unwrap().flush().await.unwrap();
      let wasm_before = wasm_mib();
      let tasks = watch_long_tasks();
      let started = Instant::now();
      let (moved, opening) =
        open_moved_sql_store(SqlPlace::Page, &name, &key, SqlCipherLimits::default(), |_| {
          ControlFlow::Continue(())
        })
        .await
        .unwrap();
      let move_ms = millis(started);
      assert!(matches!(opening, SqlOpening::Moved(_)), "{opening:?}");
      // The observer reports after the task that ended; give it a turn.
      sleep_ms(100).await;
      console_log!(
        "BENCH page member move {messages}: {move_ms:.0} ms, long tasks {}, wasm memory {wasm_before:.1} -> {:.1} MiB",
        long_tasks(&tasks),
        wasm_mib()
      );
      drop(moved);
      delete_sql_store_in_page(&name).await.unwrap();
      OpfsStore::delete(&name).await.unwrap();
    }
  }

  /// Starts noting the page's long tasks (over 50 ms; Chromium only, elsewhere nothing).
  fn watch_long_tasks() -> JsValue {
    js_sys::Function::new_no_args(
      "const tasks = []; try { new PerformanceObserver((list) => { for (const entry of list.getEntries()) \
       tasks.push(entry.duration); }).observe({ type: 'longtask' }); } catch (error) {} return tasks;",
    )
    .call0(&JsValue::NULL)
    .unwrap()
  }

  /// Count, longest and total of the long tasks [`watch_long_tasks`] noted.
  fn long_tasks(tasks: &JsValue) -> String {
    let durations: Vec<f64> = js_sys::Array::from(tasks)
      .iter()
      .filter_map(|duration| duration.as_f64())
      .collect();
    let longest = durations.iter().copied().fold(0.0, f64::max);
    let total: f64 = durations.iter().sum();
    format!(
      "{} (longest {longest:.0} ms, {total:.0} ms in all)",
      durations.len()
    )
  }

  /// The page's wasm memory: SQLite's page cache, the Rust heap and what the move holds.
  fn wasm_mib() -> f64 {
    let memory: js_sys::WebAssembly::Memory = wasm_bindgen::memory().unchecked_into();
    let buffer: js_sys::ArrayBuffer = memory.buffer().unchecked_into();
    f64::from(buffer.byte_length()) / (1024.0 * 1024.0)
  }

  fn report(kind: &str, messages: i64, open_ms: f64, held_bytes: usize) {
    console_log!(
      "BENCH page member {kind} {messages}: open from IndexedDB {open_ms:.0} ms, held in memory {:.1} MiB",
      held_bytes as f64 / (1024.0 * 1024.0)
    );
  }

  /// Copies the IndexedDB database `from` into a new one, `to`: the same version, object stores and
  /// records.
  async fn copy_database(from: &str, to: &str) {
    let copy = js_sys::Function::new_with_args(
      "from, to",
      "return (async () => { \
       const open = (name, version, upgrade) => new Promise((resolve, reject) => { \
         const request = version ? indexedDB.open(name, version) : indexedDB.open(name); \
         request.onerror = () => reject(request.error); \
         if (upgrade) request.onupgradeneeded = () => upgrade(request.result); \
         request.onsuccess = () => resolve(request.result); }); \
       const done = (request) => new Promise((resolve, reject) => { \
         request.onsuccess = () => resolve(request.result); request.onerror = () => reject(request.error); }); \
       const source = await open(from); \
       const stores = [...source.objectStoreNames].map((name) => { \
         const store = source.transaction(name).objectStore(name); \
         return { name, keyPath: store.keyPath, autoIncrement: store.autoIncrement, \
           indexes: [...store.indexNames].map((index) => { const found = store.index(index); \
             return { name: index, keyPath: found.keyPath, unique: found.unique, multiEntry: found.multiEntry }; }) }; }); \
       const target = await open(to, source.version, (db) => { for (const store of stores) { \
         const created = db.createObjectStore(store.name, { keyPath: store.keyPath, autoIncrement: store.autoIncrement }); \
         for (const index of store.indexes) created.createIndex(index.name, index.keyPath, { unique: index.unique, multiEntry: index.multiEntry }); } }); \
       for (const store of stores) { \
         const reading = source.transaction(store.name).objectStore(store.name); \
         const [keys, values] = [await done(reading.getAllKeys()), await done(reading.getAll())]; \
         const writing = target.transaction(store.name, 'readwrite'); const into = writing.objectStore(store.name); \
         values.forEach((value, at) => store.keyPath === null ? into.put(value, keys[at]) : into.put(value)); \
         await new Promise((resolve, reject) => { writing.oncomplete = resolve; writing.onerror = () => reject(writing.error); }); } \
       source.close(); target.close(); })();",
    );
    let promise: js_sys::Promise = copy
      .call2(&JsValue::NULL, &from.into(), &to.into())
      .unwrap()
      .into();
    JsFuture::from(promise).await.unwrap();
  }

  /// The bytes of the sealed store's records: what it reads into memory at open.
  async fn indexed_db_record_bytes(name: &str) -> usize {
    let count = js_sys::Function::new_with_args(
      "name",
      "return new Promise((resolve, reject) => { const open = indexedDB.open(name); \
       open.onerror = () => reject(open.error); open.onsuccess = () => { const db = open.result; \
       const all = db.transaction('records').objectStore('records').getAll(); \
       all.onerror = () => reject(all.error); all.onsuccess = () => { db.close(); \
       resolve(all.result.reduce((sum, value) => sum + value.byteLength, 0)); }; }; });",
    );
    let promise: js_sys::Promise = count.call1(&JsValue::NULL, &name.into()).unwrap().into();
    JsFuture::from(promise).await.unwrap().as_f64().unwrap() as usize
  }
}

/// The IndexedDB database of the page store `name` (`relaxed-idb`'s, named after its VFS).
fn mirror_database(name: &str) -> String {
  format!("teamcraft-sql-page-{name}")
}

/// [`DURABLE_GROUP`] in one group of writes.
fn write_durable_group(store: &impl LocalStore) {
  write_group(store, || -> Result<(), StoreError> {
    for (table, key, value) in DURABLE_GROUP {
      store.put(table, key, value)?;
    }
    Ok(())
  })
  .unwrap();
}

/// A page loading again after it died at `snapshot`: the mirror's database restored into one this
/// page never opened, and the store opened from it.
async fn reload(key: &SymmetricKey, snapshot: js_sys::Promise) -> SqlCipherStore {
  let fresh = database_name();
  restore_indexed_db(&mirror_database(&fresh), snapshot).await;
  open_sql_store_in_page(&fresh, key, SqlCipherLimits::default())
    .await
    .unwrap()
}

/// Opens the IndexedDB database `name` (which exists), to take snapshots of it.
async fn open_indexed_db(name: &str) -> JsValue {
  let open = js_sys::Function::new_with_args(
    "name",
    "return new Promise((resolve, reject) => { const open = indexedDB.open(name); \
     open.onerror = () => reject(open.error); open.onsuccess = () => resolve(open.result); });",
  );
  let promise: js_sys::Promise = open.call1(&JsValue::NULL, &name.into()).unwrap().into();
  JsFuture::from(promise).await.unwrap()
}

fn close_indexed_db(database: &JsValue) {
  database.unchecked_ref::<web_sys::IdbDatabase>().close();
}

/// Everything the open IndexedDB `database` holds now: the transaction is made before this
/// returns, so writes queued after it (the mirror's) aren't in it.
fn snapshot_now(database: &JsValue) -> js_sys::Promise {
  let snapshot = js_sys::Function::new_with_args(
    "db",
    "const names = [...db.objectStoreNames]; const tx = db.transaction(names, 'readonly'); \
     const done = (request) => new Promise((resolve, reject) => { \
       request.onsuccess = () => resolve(request.result); request.onerror = () => reject(request.error); }); \
     const stores = names.map((name) => { const store = tx.objectStore(name); \
       return { name, keyPath: store.keyPath, autoIncrement: store.autoIncrement, \
         keys: done(store.getAllKeys()), values: done(store.getAll()) }; }); \
     return Promise.all(stores.map(async (store) => ({ ...store, keys: await store.keys, values: await store.values }))) \
       .then((stores) => ({ version: db.version, stores }));",
  );
  snapshot.call1(&JsValue::NULL, database).unwrap().into()
}

/// Writes a [`snapshot_now`] into the new IndexedDB database `to`.
async fn restore_indexed_db(to: &str, snapshot: js_sys::Promise) {
  let snapshot = JsFuture::from(snapshot).await.unwrap();
  let restore = js_sys::Function::new_with_args(
    "to, snapshot",
    "return new Promise((resolve, reject) => { const open = indexedDB.open(to, snapshot.version); \
     open.onerror = () => reject(open.error); \
     open.onupgradeneeded = () => { for (const store of snapshot.stores) open.result.createObjectStore(store.name, \
       { keyPath: store.keyPath, autoIncrement: store.autoIncrement }); }; \
     open.onsuccess = () => { const db = open.result; const names = snapshot.stores.map((store) => store.name); \
       if (names.length === 0) { db.close(); resolve(); return; } \
       const tx = db.transaction(names, 'readwrite'); \
       for (const store of snapshot.stores) { const into = tx.objectStore(store.name); \
         store.values.forEach((value, at) => store.keyPath === null ? into.put(value, store.keys[at]) : into.put(value)); } \
       tx.oncomplete = () => { db.close(); resolve(); }; tx.onerror = () => reject(tx.error); }; });",
  );
  let promise: js_sys::Promise = restore
    .call2(&JsValue::NULL, &to.into(), &snapshot)
    .unwrap()
    .into();
  JsFuture::from(promise).await.unwrap();
}

/// Whether the browser lists an IndexedDB database `name`.
async fn database_exists(name: &str) -> bool {
  let list = js_sys::Function::new_with_args(
    "name",
    "return indexedDB.databases().then((all) => all.some((database) => database.name === name));",
  );
  let promise: js_sys::Promise = list.call1(&JsValue::NULL, &name.into()).unwrap().into();
  JsFuture::from(promise).await.unwrap().as_bool().unwrap()
}

/// Every value of every object store of an IndexedDB database, concatenated (byte arrays only).
async fn indexed_db_bytes(database: &str) -> Vec<u8> {
  let read = js_sys::Function::new_with_args(
    "name",
    "return new Promise((resolve, reject) => { const open = indexedDB.open(name); \
     open.onerror = () => reject(open.error); open.onsuccess = async () => { const db = open.result; \
     const parts = []; const collect = (value) => { if (value instanceof Uint8Array) parts.push(value); \
     else if (value instanceof ArrayBuffer) parts.push(new Uint8Array(value)); \
     else if (value && typeof value === 'object') for (const inner of Object.values(value)) collect(inner); }; \
     for (const store of db.objectStoreNames) { await new Promise((done, fail) => { \
     const all = db.transaction(store).objectStore(store).getAll(); all.onerror = () => fail(all.error); \
     all.onsuccess = () => { for (const value of all.result) collect(value); done(); }; }); } \
     db.close(); const total = parts.reduce((sum, part) => sum + part.length, 0); \
     const bytes = new Uint8Array(total); let at = 0; for (const part of parts) { bytes.set(part, at); at += part.length; } \
     resolve(bytes); }; });",
  );
  let promise: js_sys::Promise = read.call1(&JsValue::NULL, &database.into()).unwrap().into();
  js_sys::Uint8Array::new(&JsFuture::from(promise).await.unwrap()).to_vec()
}

async fn sleep_ms(ms: i32) {
  let promise = js_sys::Promise::new(&mut |resolve, _| {
    let global: web_sys::Window = js_sys::global().unchecked_into();
    global
      .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms)
      .unwrap();
  });
  JsFuture::from(promise).await.unwrap();
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
  haystack.windows(needle.len()).any(|window| window == needle)
}

fn millis(started: Instant) -> f64 {
  started.elapsed().as_secs_f64() * 1000.0
}

fn median(mut runs: Vec<f64>) -> f64 {
  runs.sort_by(f64::total_cmp);
  runs[runs.len() / 2]
}

fn message(conversation: i64, client: u8, text: &str) -> StoredMessage {
  StoredMessage {
    conversation_id: id::<ConversationId>(conversation),
    client_message_id: ClientMessageId::from_bytes([client; 16]),
    maybe_server_id: None,
    sender_user_id: id::<UserId>(1),
    maybe_thread_id: None,
    sent_at_ms: 1_700_000_000_000 + i64::from(client),
    content: MessageContent::text(text, Vec::new()),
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
