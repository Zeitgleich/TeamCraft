//! The encrypted SQLite store in the page (store plan S7, a meeting guest's core): no OPFS sync
//! access handles there, so the store runs in memory, or in memory mirrored to IndexedDB
//! (`relaxed-idb`). Run like `tests/web_sqlite.rs`; `bench_page_stores` (ignored) times a guest-sized
//! store against the sealed IndexedDB store guests use today.
#![cfg(all(target_arch = "wasm32", feature = "web-sqlite", feature = "ui"))]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(
  clippy::arc_with_non_send_sync,
  reason = "the large-workspace fixture takes the store as an Arc, as natively; the browser's stores stay on one thread"
)]

mod common;

use std::sync::Arc;

use common::large_workspace::{Seeded, Shape};
use rand_core::{OsRng, RngCore};
use teamcraft_core::store::{
  IndexedDbStore, LocalStore, MessageContent, MessageFilter, OpfsStore, SqlCipherLimits, SqlCipherStore,
  StaticKeySource, StoredMessage, Table, delete_sql_store_in_page, open_sql_store_in_page,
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

/// A member's store in the page (the next step for members whose core can't run in the worker): the
/// page path against today's sealed IndexedDB store at a member's sizes, opened by a page that never
/// had it in memory. Two runs of the test runner on one browser profile and one address (the same
/// origin): `bench_page_member_build` writes the stores, then each `bench_page_member_open_*` runs
/// alone in a fresh page and reports the open and the wasm memory it took. docs/performance.md,
/// "Page members", has the commands.
mod page_members {
  use super::*;

  const SIZES: [i64; 2] = [30_000, 100_000];
  /// How long the mirror gets to write its pages to IndexedDB after the build: it writes after the
  /// commit, with no flush to wait for (the reason for S7's durable flush).
  const MIRROR_SETTLE_MS: i32 = 20_000;

  #[wasm_bindgen_test]
  #[ignore = "benchmark, first of two runs on one profile; see the module"]
  async fn bench_page_member_build() {
    let key = SymmetricKey::from_bytes(BENCH_KEY);
    for messages in SIZES {
      let shape = Shape {
        conversations: 300,
        messages,
      };
      let name = format!("teamcraft-page-bench-sql-{messages}");
      let started = Instant::now();
      let store = Arc::new(
        open_sql_store_in_page(&name, &key, SqlCipherLimits::default())
          .await
          .unwrap(),
      );
      Seeded::build(shape, Arc::clone(&store)).await;
      drop(store);
      console_log!(
        "BENCH page member build sqlite-relaxed-idb {messages}: {:.0} ms",
        millis(started)
      );
      let name = format!("teamcraft-page-bench-sealed-{messages}");
      let started = Instant::now();
      let store = Arc::new(IndexedDbStore::open(&name, &key).await.unwrap());
      Seeded::build(shape, Arc::clone(&store)).await;
      Arc::into_inner(store).unwrap().flush().await.unwrap();
      console_log!(
        "BENCH page member build sealed-indexeddb {messages}: {:.0} ms",
        millis(started)
      );
    }
    sleep_ms(MIRROR_SETTLE_MS).await;
  }

  #[wasm_bindgen_test]
  #[ignore = "benchmark, second run on the build's profile; see the module"]
  async fn bench_page_member_open_sql_30k() {
    open_sql(30_000).await;
  }

  #[wasm_bindgen_test]
  #[ignore = "benchmark, second run on the build's profile; see the module"]
  async fn bench_page_member_open_sql_100k() {
    open_sql(100_000).await;
  }

  #[wasm_bindgen_test]
  #[ignore = "benchmark, second run on the build's profile; see the module"]
  async fn bench_page_member_open_sealed_30k() {
    open_sealed(30_000).await;
  }

  #[wasm_bindgen_test]
  #[ignore = "benchmark, second run on the build's profile; see the module"]
  async fn bench_page_member_open_sealed_100k() {
    open_sealed(100_000).await;
  }

  /// The same key in both runs: the stores are keyed by it, not by the browser's key.
  const BENCH_KEY: [u8; 32] = [9; 32];

  async fn open_sql(messages: i64) {
    let key = SymmetricKey::from_bytes(BENCH_KEY);
    let before = wasm_bytes();
    let started = Instant::now();
    let store = open_sql_store_in_page(
      &format!("teamcraft-page-bench-sql-{messages}"),
      &key,
      SqlCipherLimits::default(),
    )
    .await
    .unwrap();
    let listed = store.list(Table::Conversations).unwrap().len();
    let open_ms = millis(started);
    assert!(listed >= 300, "the build's store: {listed} conversations");
    report("sqlite-relaxed-idb", messages, open_ms, before);
  }

  async fn open_sealed(messages: i64) {
    let key = SymmetricKey::from_bytes(BENCH_KEY);
    let before = wasm_bytes();
    let started = Instant::now();
    let store = IndexedDbStore::open(&format!("teamcraft-page-bench-sealed-{messages}"), &key)
      .await
      .unwrap();
    let listed = store.list(Table::Conversations).unwrap().len();
    let open_ms = millis(started);
    assert!(listed >= 300, "the build's store: {listed} conversations");
    report("sealed-indexeddb", messages, open_ms, before);
  }

  fn report(kind: &str, messages: i64, open_ms: f64, before: usize) {
    let held = wasm_bytes().saturating_sub(before);
    console_log!(
      "BENCH page member open {kind} {messages}: {open_ms:.0} ms, wasm memory +{:.1} MiB",
      held as f64 / (1024.0 * 1024.0)
    );
  }

  fn wasm_bytes() -> usize {
    core::arch::wasm32::memory_size(0) * 65_536
  }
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
