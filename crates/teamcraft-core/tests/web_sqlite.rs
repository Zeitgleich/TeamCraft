//! The encrypted SQLite store in the browser (docs/unread-model.md §9, store plan S6), in a
//! dedicated worker like the member core's: SQLite3 Multiple Ciphers on the OPFS `sahpool` VFS.
//! Run like `tests/web_opfs.rs` (crate README, "Browser tests") with the feature on:
//!
//! `cargo test --target wasm32-unknown-unknown -p teamcraft-core --no-default-features
//! --features web-sqlite,ui --test web_sqlite`
//!
//! `bench_web_stores` (ignored) measures the SQL store against today's web stores, the sealed
//! records on OPFS (the core's worker) and in IndexedDB (the page), on a web-sized shape of the
//! large workspace: run it alone, in a release build, with `--include-ignored --nocapture`.
#![cfg(all(target_arch = "wasm32", feature = "web-sqlite", feature = "ui"))]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(
  clippy::arc_with_non_send_sync,
  reason = "the large-workspace fixture takes the store as an Arc, as natively; the browser's stores stay on one thread"
)]

mod common;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use common::large_workspace::{Seeded, Shape};
use rand_core::{OsRng, RngCore};
use teamcraft_core::row_flags::UnreadRules;
use teamcraft_core::store::{
  DEFAULT_MESSAGE_CACHE_BYTES, FeedSide, IndexedDbStore, LocalStore, MessageContent, MessageFilter,
  MessageOrder, OpfsStore, SqlCipherLimits, SqlCipherStore, StoreError, StoredMessage, Table, TrackedStore,
  WebStore as WorkerStore, delete_sql_store, open_sql_store, release_sql_store_files, write_group,
};
#[cfg(feature = "test-hooks")]
use teamcraft_core::store::{restore_sql_store_image_for_tests, sql_store_disk_image_for_tests};
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_proto::{ClientMessageId, ConversationId, Id, Snowflake, UserId};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::{console_log, wasm_bindgen_test, wasm_bindgen_test_configure};
use web_time::Instant;

wasm_bindgen_test_configure!(run_in_dedicated_worker);

/// Rows of the feed window the apps open a conversation with, and of a page the sync writes.
const PAGE_ROWS: usize = 50;
/// Messages written by the write step, in pages of [`PAGE_ROWS`].
const WRITTEN_MESSAGES: i64 = 1_000;
/// How often each step is measured; the median is reported.
const RUNS: usize = 3;
/// Runs of `bench_sql_write_cost`: enough that the checkpoints fall into several of them.
#[cfg(feature = "test-hooks")]
const WRITE_COST_RUNS: i64 = 9;
/// The bursts of `bench_send_latency`, their sends, and the pause after each: long enough that
/// the store gets its idle moment.
const SEND_BURSTS: usize = 40;
const SENDS_PER_BURST: usize = 25;
const BURST_PAUSE: Duration = Duration::from_millis(1_500);
/// A send that took this long waited for the disk (a sync), not for SQL.
const SLOW_SEND_MS: f64 = 10.0;
/// The MLS state a send saves beside its message, about a small group's.
const MLS_STATE_BYTES: usize = 8 * 1024;
/// The web-sized shape of the large workspace: the same 300 conversations and structure as
/// [`Shape::LARGE`], a third of its messages (the longest conversation 9,000 rows). The IndexedDB
/// store holds every record's ciphertext in memory, and the whole run fits a test's time.
const WEB_SHAPE: Shape = Shape {
  conversations: 300,
  messages: 30_000,
};
/// SQLite's page size in the browser build (`sqlite-wasm-rs`: `SQLITE_DEFAULT_PAGE_SIZE=8192`).
const PAGE_BYTES: u64 = 8192;
/// Messages per committed group in the crash tests.
#[cfg(feature = "test-hooks")]
const CRASH_GROUP_ROWS: u8 = 40;
/// `inline_purge::MAX_LOG_PAGES`: the most pages the log holds before a commit writes it back.
const MAX_LOG_PAGES: u64 = 1_000;
/// A log long enough for the next idle moment to write it back, and short of the bound.
const IDLE_LOG_PAGES: u64 = 640;
/// Pages a group of [`write_log_pages`] appends at least.
const LOG_GROUP_PAGES: u64 = 40;
/// Longer than the pause the store takes for idle, with room for the syncs of a busy machine.
const IDLE_WAIT: Duration = Duration::from_secs(3);
/// What the purge of an idle moment may leave in the log: the header and a frame or two.
const FRESH_LOG_BYTES: u64 = 4 * PAGE_BYTES;
/// Opens per log length of `bench_open_with_a_log`.
#[cfg(feature = "test-hooks")]
const OPEN_RUNS: usize = 9;
/// Records the tamper tests write: several pages of them.
const TAMPER_RECORDS: usize = 200;
/// A JavaScript helper: the pool file whose header names `name` (`/store.db`: the database).
const POOL_FILE_JS: &str = "const poolFile = async (path, name) => { let dir = await navigator.storage.getDirectory(); \
  for (const part of path.split('/')) dir = await dir.getDirectoryHandle(part); \
  const wanted = new TextEncoder().encode(name + '\\0'); \
  for await (const [, handle] of dir.entries()) { if (handle.kind !== 'file') continue; \
  const head = new Uint8Array(await (await handle.getFile()).slice(0, wanted.length).arrayBuffer()); \
  if (head.every((byte, at) => byte === wanted[at])) return handle; } throw new Error(`no file ${name}`); };";
/// What the encryption test looks for in the files.
const MARKER: &str = "a plaintext marker that must never reach the disk";

#[wasm_bindgen_test]
async fn store_survives_reopening() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = open(&name, &key).await;
  store.put(Table::Users, "1", b"one").unwrap();
  store.put(Table::Users, "2", b"two").unwrap();
  store.delete(Table::Users, "2").unwrap();
  store.upsert_message(&message(7, 1, "hello")).unwrap();
  store.upsert_message(&message(7, 2, "world")).unwrap();
  store.upsert_message(&message(8, 3, "elsewhere")).unwrap();
  store.delete_messages(id(8)).unwrap();
  close(store, &name);

  let reopened = open(&name, &key).await;
  assert_eq!(
    reopened.list(Table::Users).unwrap(),
    vec![("1".to_string(), b"one".to_vec())]
  );
  assert_eq!(bodies(&reopened, 7), ["hello", "world"]);
  assert!(reopened.messages(id(8), MessageFilter::All).unwrap().is_empty());
  close(reopened, &name);
  delete_sql_store(&name).await.unwrap();
}

#[wasm_bindgen_test]
async fn another_key_cannot_open_the_store() {
  let name = database_name();
  let store = open(&name, &SymmetricKey::generate(&mut OsRng)).await;
  store.put(Table::Account, "account", b"secret").unwrap();
  close(store, &name);

  let result = open_sql_store(
    &name,
    &SymmetricKey::generate(&mut OsRng),
    SqlCipherLimits::default(),
  )
  .await;
  assert!(matches!(result, Err(StoreError::WrongKey)), "{result:?}");
  release_sql_store_files(&name).unwrap();
  delete_sql_store(&name).await.unwrap();
}

/// Nothing readable reaches OPFS: neither a value nor SQLite's own header (the cipher encrypts
/// every page, the first one included).
#[wasm_bindgen_test]
async fn the_files_hold_no_plaintext() {
  let name = database_name();
  let store = open(&name, &SymmetricKey::generate(&mut OsRng)).await;
  store.put(Table::Users, "marker", MARKER.as_bytes()).unwrap();
  store.upsert_message(&message(7, 1, MARKER)).unwrap();
  close(store, &name);

  let bytes = pool_bytes(&name).await;
  assert!(bytes.len() > 4096, "the pool holds the database");
  assert!(!contains(&bytes, MARKER.as_bytes()), "a value in plaintext");
  assert!(
    !contains(&bytes, b"SQLite format 3"),
    "an unencrypted database header"
  );
  delete_sql_store(&name).await.unwrap();
}

/// Keying through the bare VFS (no SQLite3 Multiple Ciphers shim) fails, and the error never
/// carries the key or the keying statement (rusqlite quotes the SQL of a statement it couldn't
/// prepare).
#[cfg(feature = "test-hooks")]
#[wasm_bindgen_test]
async fn a_keying_error_never_carries_the_key() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let error = teamcraft_core::store::open_sql_store_without_cipher_shim(&name, &key)
    .await
    .unwrap_err()
    .to_string();
  let sql_key = teamcraft_crypto::local_store::LocalStoreKeys::derive_sql_database_key(&key);
  assert!(error.contains("keying the local store failed"), "{error}");
  assert!(
    !error.contains(&hex(sql_key.expose_secret())),
    "the SQL key in the error"
  );
  assert!(
    !error.contains(&hex(key.expose_secret())),
    "the database key in the error"
  );
  assert!(!error.contains("PRAGMA key"), "the keying statement in the error");
  release_sql_store_files(&name).unwrap();
  delete_sql_store(&name).await.unwrap();
}

/// A byte changed inside an encrypted page fails its tag (ChaCha20-Poly1305 per page): the read is
/// `Corrupt`, never other data.
#[wasm_bindgen_test]
async fn a_changed_page_fails_to_read() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  fill_and_close(&name, &key).await;
  let pages = database_pages(&name).await;
  tamper(&name, "flip", pages - 1, 0).await;

  let result = read_back(&name, &key).await;
  assert!(matches!(result, Err(StoreError::Corrupt(_))), "{result:?}");
  delete_sql_store(&name).await.unwrap();
}

/// Two pages swapped fail too: each page's one-time key is derived with its page number, so a
/// page moved to another place doesn't open there.
#[wasm_bindgen_test]
async fn swapped_pages_fail_to_read() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  fill_and_close(&name, &key).await;
  let pages = database_pages(&name).await;
  tamper(&name, "swap", pages - 2, pages - 1).await;

  let result = read_back(&name, &key).await;
  assert!(matches!(result, Err(StoreError::Corrupt(_))), "{result:?}");
  delete_sql_store(&name).await.unwrap();
}

/// One owner (e2ee.md §9.4): while the store is open, its pool holds every file of it with a sync
/// access handle, which no other worker gets (the error the next owner's worker would see, and
/// that the open reports as `InUse`); released, they are free.
#[wasm_bindgen_test]
async fn the_pool_holds_its_files_until_released() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = open(&name, &key).await;
  store.put(Table::Users, "1", b"one").unwrap();
  let refused = lock_pool_files(&name).await;
  assert!(
    refused
      .iter()
      .all(|outcome| outcome.as_ref().err().map(String::as_str) == Some("NoModificationAllowedError")),
    "{refused:?}"
  );
  close(store, &name);
  let taken = lock_pool_files(&name).await;
  assert!(taken.iter().all(Result::is_ok), "{taken:?}");

  let reopened = open(&name, &key).await;
  drop(reopened);
  release_sql_store_files(&name).unwrap();
  delete_sql_store(&name).await.unwrap();
}

/// docs/e2ee.md §4.3.1 in the browser: the worker has no purge thread, so `purge_freed` truncates
/// the write-ahead log on the store's own connection; afterwards only the database file holds
/// pages, no log with old versions of them.
#[wasm_bindgen_test]
async fn purging_truncates_the_log() {
  let name = database_name();
  let store = open(&name, &SymmetricKey::generate(&mut OsRng)).await;
  for client in 1..=50 {
    store.upsert_message(&message(7, client, MARKER)).unwrap();
  }
  store.delete_messages(id(7)).unwrap();
  let before = pool_file_sizes(&name).await;
  store.purge_freed().unwrap();
  let after = pool_file_sizes(&name).await;
  let holding = |sizes: &[f64]| sizes.iter().filter(|size| **size > 4096.0).count();
  assert!(holding(&before) >= 2, "a log next to the database: {before:?}");
  assert_eq!(holding(&after), 1, "only the database: {after:?}");
  close(store, &name);
  delete_sql_store(&name).await.unwrap();
}

#[wasm_bindgen_test]
async fn deleting_removes_the_pool() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = open(&name, &key).await;
  store.put(Table::Users, "1", b"one").unwrap();
  drop(store);
  delete_sql_store(&name).await.unwrap();
  assert!(pool_bytes(&name).await.is_empty());
}

/// The pool gathers a commit's log frames in memory and writes them in one go (#2637), but a
/// commit is in the files when it returns: a tab killed right after it keeps it.
#[cfg(feature = "test-hooks")]
#[wasm_bindgen_test]
async fn a_commit_is_in_the_files_when_it_returns() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = open(&name, &key).await;
  write_messages(&store, 7, 1..=CRASH_GROUP_ROWS);
  let (database, journal) = sql_store_disk_image_for_tests(&name).unwrap();
  assert!(!journal.is_empty(), "the commit is in the log");

  let after_crash = restore_crash_image(&key, &database, &journal).await;
  assert_eq!(bodies(&after_crash.1, 7).len(), usize::from(CRASH_GROUP_ROWS));
  after_crash.close().await;
  close(store, &name);
  delete_sql_store(&name).await.unwrap();
}

/// A tab killed while a commit's frames are being written (part of them in the log, or none of
/// the commit frame) keeps every commit before it, and the store opens.
#[cfg(feature = "test-hooks")]
#[wasm_bindgen_test]
async fn a_torn_commit_keeps_the_commits_before_it() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = open(&name, &key).await;
  write_messages(&store, 7, 1..=CRASH_GROUP_ROWS);
  let (_, first_journal) = sql_store_disk_image_for_tests(&name).unwrap();
  // In the middle of the next group, before its commit: what a crash there leaves.
  let in_group = write_group(&store, || {
    for client in CRASH_GROUP_ROWS + 1..=2 * CRASH_GROUP_ROWS {
      store.upsert_message(&message(8, client, &crash_body(client)))?;
    }
    sql_store_disk_image_for_tests(&name)
  })
  .unwrap();
  let (database, journal) = sql_store_disk_image_for_tests(&name).unwrap();
  assert!(
    journal.len() > first_journal.len(),
    "the second commit follows the first"
  );
  assert_eq!(
    journal[..first_journal.len()],
    first_journal[..],
    "the log only grows"
  );

  let added = journal.len() - first_journal.len();
  let torn = [
    first_journal.len() + 24,
    first_journal.len() + added / 2,
    journal.len() - 1,
  ];
  let mut images = vec![in_group];
  images.extend(
    torn
      .iter()
      .map(|cut| (database.clone(), journal[..*cut].to_vec())),
  );
  for (database, journal) in images {
    let after_crash = restore_crash_image(&key, &database, &journal).await;
    assert_eq!(
      bodies(&after_crash.1, 7).len(),
      usize::from(CRASH_GROUP_ROWS),
      "first commit kept"
    );
    assert!(bodies(&after_crash.1, 8).is_empty(), "nothing of the torn one");
    after_crash.close().await;
  }
  let whole = restore_crash_image(&key, &database, &journal).await;
  assert_eq!(bodies(&whole.1, 8).len(), usize::from(CRASH_GROUP_ROWS));
  whole.close().await;
  close(store, &name);
  delete_sql_store(&name).await.unwrap();
}

/// The worker's store purges its log in idle moments (#2768): no commit of a burst waits for a
/// sync, not even once the log is long; the pause after it writes the log back and truncates it,
/// and the first commit after that doesn't sync either.
#[wasm_bindgen_test]
async fn a_commit_never_waits_for_a_sync() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = worker_store(&name, &key).await;
  // A debounced purge whose interval has just begun: the long log below doesn't wait for it.
  store.purge_freed().unwrap();
  store.purge_freed_soon();
  store.put(Table::Users, "before", b"the burst").unwrap();
  teamcraft_core::platform::sleep(Duration::ZERO).await;
  let syncs = Syncs::watch();
  write_log_pages(&store, IDLE_LOG_PAGES);
  assert_eq!(syncs.count(), 0, "in the burst");
  assert!(log_bytes(&name).await > IDLE_LOG_PAGES * PAGE_BYTES);

  teamcraft_core::platform::sleep(IDLE_WAIT).await;
  assert!(syncs.count() >= 2, "the log and the database, in the pause");
  assert!(log_bytes(&name).await <= FRESH_LOG_BYTES, "truncated");

  let in_pause = syncs.count();
  store.put(Table::Users, "after", b"the pause").unwrap();
  assert_eq!(syncs.count(), in_pause, "the first commit of the new log");
  drop(store);
  release_sql_store_files(&name).unwrap();
  let reopened = open(&name, &key).await;
  assert_eq!(
    reopened.get(Table::Users, "after").unwrap().as_deref(),
    Some(&b"the pause"[..])
  );
  close(reopened, &name);
  delete_sql_store(&name).await.unwrap();
}

/// Writes without a pause, or a timer that never runs (a frozen tab), keep the log at its bound.
#[wasm_bindgen_test]
async fn the_log_is_bounded_without_an_idle_moment() {
  let name = database_name();
  let store = worker_store(&name, &SymmetricKey::generate(&mut OsRng)).await;
  // Never hands the thread back: no timer runs.
  write_log_pages(&store, 3 * MAX_LOG_PAGES);
  let log = log_bytes(&name).await;
  assert!(log > (MAX_LOG_PAGES - LOG_GROUP_PAGES) * PAGE_BYTES, "{log}");
  assert!(log < (MAX_LOG_PAGES + 2 * LOG_GROUP_PAGES) * PAGE_BYTES, "{log}");
  drop(store);
  release_sql_store_files(&name).unwrap();
  delete_sql_store(&name).await.unwrap();
}

/// A tab killed between the commits and the purge, or in the middle of it (some pages of the
/// database written back, the log still whole), keeps every commit.
#[cfg(feature = "test-hooks")]
#[wasm_bindgen_test]
async fn a_tab_killed_before_or_in_the_purge_keeps_every_commit() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = worker_store(&name, &key).await;
  write_messages(&store, 7, 1..=CRASH_GROUP_ROWS);
  store.purge_freed().unwrap();
  write_messages(&store, 8, 1..=CRASH_GROUP_ROWS);
  write_log_pages(&store, IDLE_LOG_PAGES);
  let records = store.list(Table::Users).unwrap().len();
  let (before, journal) = sql_store_disk_image_for_tests(&name).unwrap();
  teamcraft_core::platform::sleep(IDLE_WAIT).await;
  let (after, new_journal) = sql_store_disk_image_for_tests(&name).unwrap();
  assert!(new_journal.len() < journal.len(), "the purge ran");

  let page = usize::try_from(PAGE_BYTES).unwrap();
  let half = before.len() / page / 2 * page;
  let torn: Vec<u8> = after[..half].iter().chain(&before[half..]).copied().collect();
  let other_half: Vec<u8> = before[..half].iter().chain(&after[half..]).copied().collect();
  for (database, journal) in [
    (&before, &journal),
    (&torn, &journal),
    (&other_half, &journal),
    (&after, &journal),
    (&after, &new_journal),
    (&after, &Vec::new()),
  ] {
    let after_crash = restore_crash_image(&key, database, journal).await;
    for conversation in [7, 8] {
      assert_eq!(
        bodies(&after_crash.1, conversation).len(),
        usize::from(CRASH_GROUP_ROWS)
      );
    }
    assert_eq!(after_crash.1.list(Table::Users).unwrap().len(), records);
    after_crash.close().await;
  }
  drop(store);
  release_sql_store_files(&name).unwrap();
  delete_sql_store(&name).await.unwrap();
}

/// The page being hidden purges a long log at once; a store that closes right after a burst leaves
/// no log, and its timer doesn't keep it open.
#[wasm_bindgen_test]
async fn a_hidden_or_closed_store_leaves_no_long_log() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = worker_store(&name, &key).await;
  write_log_pages(&store, IDLE_LOG_PAGES);
  store.write_now();
  assert!(log_bytes(&name).await <= FRESH_LOG_BYTES, "hidden");
  write_log_pages(&store, IDLE_LOG_PAGES);
  drop(store);
  // Fails while the store is open.
  release_sql_store_files(&name).unwrap();
  let reopened = open(&name, &key).await;
  assert!(!reopened.list(Table::Users).unwrap().is_empty());
  close(reopened, &name);
  delete_sql_store(&name).await.unwrap();
}

/// What a start pays for the log a killed tab left: the open and a first read, with logs up to the
/// bound (docs/performance.md, #2768).
#[cfg(feature = "test-hooks")]
#[wasm_bindgen_test]
#[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
async fn bench_open_with_a_log() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = worker_store(&name, &key).await;
  store.purge_freed().unwrap();
  // A group appends a few pages more than its records: the last log stays short of the bound.
  for pages in [0, MAX_LOG_PAGES / 4, MAX_LOG_PAGES / 2, MAX_LOG_PAGES * 4 / 5] {
    if pages > 0 {
      write_log_pages(&store, pages);
    }
    let (database, journal) = sql_store_disk_image_for_tests(&name).unwrap();
    store.purge_freed().unwrap();
    let mut runs = Vec::new();
    for _ in 0..OPEN_RUNS {
      let copy = database_name();
      restore_sql_store_image_for_tests(&copy, &database, &journal)
        .await
        .unwrap();
      let started = Instant::now();
      let opened = open(&copy, &key).await;
      opened.get(Table::Users, "0").unwrap();
      runs.push(millis(started));
      close(opened, &copy);
      delete_sql_store(&copy).await.unwrap();
    }
    runs.sort_by(f64::total_cmp);
    console_log!(
      "BENCH open with a log of {:.1} MiB: median {:.1} ms, {:.1} to {:.1}",
      mib(journal.len() as f64),
      runs[OPEN_RUNS / 2],
      runs[0],
      runs[OPEN_RUNS - 1]
    );
  }
  drop(store);
  release_sql_store_files(&name).unwrap();
  delete_sql_store(&name).await.unwrap();
}

/// The SQL store against today's web stores, through the same `LocalStore` API and the UI's
/// reads (docs/unread-model.md §9). Opens are in this worker: the first one installs the pool or
/// opens the files for the first time; later ones open them again after closing (a handover's or
/// a new worker's open, but with the wasm compiled and the browser's caches warm).
#[wasm_bindgen_test]
#[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
async fn bench_web_stores() {
  console_log!("BENCH shape={WEB_SHAPE:?} runs={RUNS}");
  bench::<SqlCipherStore>().await;
  bench::<OpfsStore>().await;
  bench::<IndexedDbStore>().await;
}

/// Where the SQL store's write time goes: the same writes as `bench_web_stores` on the store in
/// memory (no file, no encryption: the browser's memory database is unkeyed) and on OPFS.
#[cfg(feature = "test-hooks")]
#[wasm_bindgen_test]
#[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
async fn bench_sql_write_cost() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = Arc::new(open(&name, &key).await);
  let seeded = Seeded::build(WEB_SHAPE, Arc::clone(&store)).await;
  let opfs = Arc::into_inner(store).unwrap();
  // The same workspace in memory: unkeyed (SQL work only), and keyed in the memory VFS (plus the
  // cipher), so the writes find the same rows around them.
  let source = || teamcraft_core::store::StaticKeySource::new(key.duplicate());
  let memory = Arc::new(SqlCipherStore::open_in_memory(&source()).unwrap());
  let _ = Seeded::build(WEB_SHAPE, Arc::clone(&memory)).await;
  let memory = Arc::into_inner(memory).unwrap();
  let encrypted = Arc::new(teamcraft_core::store::open_encrypted_in_memory_for_tests(&key).unwrap());
  let _ = Seeded::build(WEB_SHAPE, Arc::clone(&encrypted)).await;
  let encrypted = Arc::into_inner(encrypted).unwrap();
  let opfs = WorkerStore::sql(opfs);
  time_writes("opfs", &opfs, &seeded);
  time_writes("memory, encrypted", &encrypted, &seeded);
  time_writes("memory", &memory, &seeded);
  drop(opfs);
  release_sql_store_files(&name).unwrap();
  delete_sql_store(&name).await.unwrap();
}

/// The writes of `bench_sql_write_cost` on one store, without handing the thread back.
#[cfg(feature = "test-hooks")]
fn time_writes(label: &str, store: &impl LocalStore, seeded: &Seeded) {
  if let Some(rules) = UnreadRules::from_store(store) {
    store.set_row_classifier(Arc::new(rules)).unwrap();
  }
  let mut runs = Vec::new();
  for run in 0..WRITE_COST_RUNS {
    let first = WEB_SHAPE.rows_of(0) + run * WRITTEN_MESSAGES;
    let started = Instant::now();
    for page_start in (first..first + WRITTEN_MESSAGES).step_by(PAGE_ROWS) {
      write_group(store, || {
        for n in page_start..page_start + i64::try_from(PAGE_ROWS).unwrap() {
          store.upsert_message(&seeded.later_row(0, n))?;
        }
        Ok::<_, StoreError>(())
      })
      .unwrap();
    }
    runs.push(millis(started));
  }
  runs.sort_by(f64::total_cmp);
  let median = runs[runs.len() / 2];
  let groups = WRITTEN_MESSAGES as f64 / PAGE_ROWS as f64;
  console_log!(
    "BENCH sql writes {label}: 1,000 messages in groups of 50, committed {median:.1} ms, {:.1} to {:.1} ({:.2} ms per group)",
    runs[0],
    runs[runs.len() - 1],
    median / groups
  );
}

/// What a send waits for in the worker's store: one message and the MLS state per group, the purge
/// asked for as the MLS storage does, in bursts with a pause between them, as people write. Reports
/// the spread, not only the median: a checkpoint's syncs hit few sends, but hard (#2768).
#[wasm_bindgen_test]
#[ignore = "benchmark; run alone in release with --include-ignored --nocapture"]
async fn bench_send_latency() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let store = Arc::new(open(&name, &key).await);
  let seeded = Seeded::build(WEB_SHAPE, Arc::clone(&store)).await;
  let store = Arc::into_inner(store).unwrap();
  if let Some(rules) = UnreadRules::from_store(&store) {
    store.set_row_classifier(Arc::new(rules)).unwrap();
  }
  store.purge_freed().unwrap();
  // As the core holds it: with whatever it does between the commits.
  let store = WorkerStore::sql(store);
  let syncs = Syncs::watch();
  let mut waited_for = 0;
  let mut sends = Vec::new();
  let mut row = WEB_SHAPE.rows_of(0);
  for burst in 0..SEND_BURSTS {
    for send in 0..SENDS_PER_BURST {
      let state = [u8::try_from((burst + send) % 251).unwrap(); MLS_STATE_BYTES];
      let synced = syncs.count();
      let started = Instant::now();
      write_group(&store, || {
        store.upsert_message(&seeded.later_row(0, row))?;
        store.put(Table::MlsStorage, "bench", &state)
      })
      .unwrap();
      store.purge_freed_soon();
      sends.push(millis(started));
      waited_for += syncs.count() - synced;
      row += 1;
    }
    teamcraft_core::platform::sleep(BURST_PAUSE).await;
  }
  let total: f64 = sends.iter().sum();
  let slow = sends.iter().filter(|send| **send >= SLOW_SEND_MS).count();
  sends.sort_by(f64::total_cmp);
  let at = |share: f64| sends[((sends.len() - 1) as f64 * share) as usize];
  console_log!(
    "BENCH sends: {} in bursts of {SENDS_PER_BURST}, total {total:.0} ms, median {:.2}, p95 {:.2}, p99 {:.2}, max {:.1} ms, {slow} of {SLOW_SEND_MS} ms or more; {waited_for} of {} syncs in a send",
    sends.len(),
    at(0.5),
    at(0.95),
    at(0.99),
    at(1.0),
    syncs.count(),
  );
  drop(store);
  release_sql_store_files(&name).unwrap();
  delete_sql_store(&name).await.unwrap();
}

/// A web store kind: how it opens, closes and how much it holds.
trait WebStore: LocalStore + Sized + 'static {
  const NAME: &'static str;

  async fn open(name: &str, key: &SymmetricKey) -> Self;

  /// Writes out what is pending and closes the store, so the next open starts from the files.
  async fn close(self, name: &str);

  /// The bytes the store keeps in the browser's storage.
  async fn bytes(name: &str) -> f64;

  /// Deletes the closed store.
  async fn delete_store(name: &str);
}

impl WebStore for SqlCipherStore {
  const NAME: &'static str = "sqlite-wasm";

  async fn open(name: &str, key: &SymmetricKey) -> Self {
    open_sql_store(name, key, SqlCipherLimits::default())
      .await
      .unwrap()
  }

  async fn close(self, name: &str) {
    drop(self);
    release_sql_store_files(name).unwrap();
  }

  async fn bytes(name: &str) -> f64 {
    pool_bytes(name).await.len() as f64
  }

  async fn delete_store(name: &str) {
    delete_sql_store(name).await.unwrap();
  }
}

impl WebStore for OpfsStore {
  const NAME: &'static str = "sealed-opfs";

  async fn open(name: &str, key: &SymmetricKey) -> Self {
    OpfsStore::open(name, key).await.unwrap().0
  }

  async fn close(self, _name: &str) {
    self.flush().unwrap();
    // What the app does when its page is hidden: the next open reads the index, not the log.
    self.checkpoint().unwrap();
  }

  async fn bytes(name: &str) -> f64 {
    directory_bytes(&format!("teamcraft-stores/{name}")).await
  }

  async fn delete_store(name: &str) {
    OpfsStore::delete(name).await.unwrap();
  }
}

impl WebStore for IndexedDbStore {
  const NAME: &'static str = "sealed-indexeddb";

  async fn open(name: &str, key: &SymmetricKey) -> Self {
    IndexedDbStore::open(name, key).await.unwrap()
  }

  async fn close(self, _name: &str) {
    self.flush().await.unwrap();
  }

  async fn bytes(name: &str) -> f64 {
    indexed_db_record_bytes(name).await
  }

  async fn delete_store(name: &str) {
    // Removes the IndexedDB database with the (absent) OPFS log.
    OpfsStore::delete(name).await.unwrap();
  }
}

async fn bench<S: WebStore>() {
  let name = database_name();
  let key = SymmetricKey::generate(&mut OsRng);
  let label = S::NAME;
  let started = Instant::now();
  let store = Arc::new(S::open(&name, &key).await);
  let seeded = Seeded::build(WEB_SHAPE, Arc::clone(&store)).await;
  close_shared(store, &name).await;
  let build_ms = millis(started);
  let bytes = S::bytes(&name).await;
  console_log!("BENCH {label} build={build_ms:.0} ms size={:.1} MiB", mib(bytes));
  let longest = seeded.longest;
  let mid_anchor = {
    let store = S::open(&name, &key).await;
    let len = store.feed_len(longest).unwrap();
    let order: MessageOrder = store.feed_rows(longest, len / 2, 1).unwrap()[0].order();
    store.close(&name).await;
    order
  };
  let mut report = Report::new(label);

  // The first open of this kind in the worker was the build's; this is the first one of the files
  // the build left.
  let first = {
    let started = Instant::now();
    let (store, raw) = open_tracked::<S>(&name, &key).await;
    let backend = seeded.backend(&store);
    assert_eq!(
      backend.whole_list_pass().into_listed().len(),
      seeded.conversations.len()
    );
    assert_eq!(
      backend.feed_tail(longest, None, PAGE_ROWS).messages.len(),
      PAGE_ROWS
    );
    let elapsed = millis(started);
    drop(backend);
    close_tracked(store, raw, &name).await;
    elapsed
  };
  report.single("app start, first open (open, chat list, newest 50)", first);

  let mut runs = Vec::new();
  for _ in 0..RUNS {
    let started = Instant::now();
    let (store, raw) = open_tracked::<S>(&name, &key).await;
    let backend = seeded.backend(&store);
    assert_eq!(
      backend.whole_list_pass().into_listed().len(),
      seeded.conversations.len()
    );
    assert_eq!(
      backend.feed_tail(longest, None, PAGE_ROWS).messages.len(),
      PAGE_ROWS
    );
    runs.push(millis(started));
    drop(backend);
    close_tracked(store, raw, &name).await;
  }
  report.median("app start, reopen (open, chat list, newest 50)", runs);

  let mut runs = Vec::new();
  for _ in 0..RUNS {
    let started = Instant::now();
    let store = S::open(&name, &key).await;
    runs.push(millis(started));
    store.close(&name).await;
  }
  report.median("open", runs);

  let mut runs = Vec::new();
  for _ in 0..RUNS {
    let (store, raw) = open_tracked::<S>(&name, &key).await;
    let backend = seeded.backend(&store);
    let started = Instant::now();
    assert_eq!(
      backend.whole_list_pass().into_listed().len(),
      seeded.conversations.len()
    );
    runs.push(millis(started));
    drop(backend);
    close_tracked(store, raw, &name).await;
  }
  report.median("chat list (whole list pass)", runs);

  let mut runs = Vec::new();
  for _ in 0..RUNS {
    let store = S::open(&name, &key).await;
    let started = Instant::now();
    let len = store.feed_len(longest).unwrap();
    let rows = store.feed_rows(longest, len - PAGE_ROWS, PAGE_ROWS).unwrap();
    assert_eq!(rows.len(), PAGE_ROWS);
    runs.push(millis(started));
    store.close(&name).await;
  }
  report.median("newest 50 rows (store)", runs);

  let mut runs = Vec::new();
  for _ in 0..RUNS {
    let store = S::open(&name, &key).await;
    let started = Instant::now();
    let rows = store
      .feed_rows_beside(longest, mid_anchor, FeedSide::Before, PAGE_ROWS)
      .unwrap();
    assert_eq!(rows.len(), PAGE_ROWS);
    runs.push(millis(started));
    store.close(&name).await;
  }
  report.median("50 rows before an anchor, mid-history", runs);

  let mut runs = Vec::new();
  for _ in 0..RUNS {
    let store = S::open(&name, &key).await;
    let started = Instant::now();
    let messages = store.messages(longest, MessageFilter::TopLevel).unwrap();
    assert!(i64::try_from(messages.len()).unwrap() >= WEB_SHAPE.rows_of(0));
    runs.push(millis(started));
    store.close(&name).await;
  }
  report.median("whole conversation (longest, top level)", runs);

  let mut runs = Vec::new();
  let mut committed = Vec::new();
  let mut next_row = WEB_SHAPE.rows_of(0);
  for _ in 0..RUNS {
    let store = S::open(&name, &key).await;
    if let Some(rules) = UnreadRules::from_store(&store) {
      store.set_row_classifier(Arc::new(rules)).unwrap();
    }
    let first = next_row;
    next_row += WRITTEN_MESSAGES;
    let started = Instant::now();
    for page_start in (first..first + WRITTEN_MESSAGES).step_by(PAGE_ROWS) {
      write_group(&store, || {
        for n in page_start..page_start + i64::try_from(PAGE_ROWS).unwrap() {
          store.upsert_message(&seeded.later_row(0, n))?;
        }
        Ok::<_, StoreError>(())
      })
      .unwrap();
    }
    committed.push(millis(started));
    // Written means on the disk: the sealed stores write in the background until they flush.
    store.close(&name).await;
    runs.push(millis(started));
  }
  report.median("write 1,000 messages, groups of 50, until stored", runs);
  report.median(
    "write 1,000 messages, groups of 50, committed (before the close)",
    committed,
  );

  let after = S::bytes(&name).await;
  console_log!("BENCH {label} size after writes={:.1} MiB", mib(after));
  report.print(bytes);
  S::delete_store(&name).await;
}

/// Closes a store that the enrollment's client shared.
async fn close_shared<S: WebStore>(store: Arc<S>, name: &str) {
  let store = Arc::into_inner(store).expect("only the bench holds the store");
  store.close(name).await;
}

/// The store as the apps read it: tracked, with the message cache; and the store itself, to close.
async fn open_tracked<S: WebStore>(name: &str, key: &SymmetricKey) -> (Arc<TrackedStore<Rc<S>>>, Rc<S>) {
  let raw = Rc::new(S::open(name, key).await);
  let tracked = Arc::new(TrackedStore::with_message_cache(
    Rc::clone(&raw),
    DEFAULT_MESSAGE_CACHE_BYTES,
  ));
  (tracked, raw)
}

async fn close_tracked<S: WebStore>(store: Arc<TrackedStore<Rc<S>>>, raw: Rc<S>, name: &str) {
  drop(store);
  let raw = Rc::into_inner(raw).expect("only the bench holds the store");
  raw.close(name).await;
}

/// The steps measured, printed as a table at the end.
struct Report {
  label: &'static str,
  steps: Vec<(&'static str, f64)>,
}

impl Report {
  fn new(label: &'static str) -> Self {
    Self {
      label,
      steps: Vec::new(),
    }
  }

  fn single(&mut self, step: &'static str, millis: f64) {
    self.steps.push((step, millis));
  }

  fn median(&mut self, step: &'static str, mut runs: Vec<f64>) {
    runs.sort_by(f64::total_cmp);
    self.steps.push((step, runs[runs.len() / 2]));
  }

  fn print(&self, bytes: f64) {
    for (step, millis) in &self.steps {
      console_log!("BENCH {} | {step} | {millis:.1} ms", self.label);
    }
    console_log!("BENCH {} | store size | {:.1} MiB", self.label, mib(bytes));
  }
}

async fn open(name: &str, key: &SymmetricKey) -> SqlCipherStore {
  open_sql_store(name, key, SqlCipherLimits::default())
    .await
    .unwrap()
}

/// The store as the core's worker holds it: its log is purged in idle moments.
async fn worker_store(name: &str, key: &SymmetricKey) -> WorkerStore {
  WorkerStore::sql(open(name, key).await)
}

/// Commits groups that append at least `pages` pages to the log, without handing the thread back.
fn write_log_pages(store: &impl LocalStore, pages: u64) {
  let mut record = vec![0; usize::try_from(PAGE_BYTES).unwrap()];
  for _ in 0..pages.div_ceil(LOG_GROUP_PAGES) {
    // New content every time: SQLite doesn't write a page that stays as it was.
    OsRng.fill_bytes(&mut record);
    write_group(store, || {
      // A record as large as a page takes one of its own.
      (0..LOG_GROUP_PAGES).try_for_each(|n| store.put(Table::Users, &n.to_string(), &record))
    })
    .unwrap();
  }
}

/// The write-ahead log's length: of the pool's files the one named so.
async fn log_bytes(name: &str) -> u64 {
  pool_file_bytes(name, "/store.db-wal").await
}

/// Counts the syncs of every sync access handle in this worker, until dropped.
struct Syncs;

impl Syncs {
  fn watch() -> Self {
    js_sys::eval(
      "(() => { const handle = FileSystemSyncAccessHandle.prototype; const flush = handle.flush; \
       globalThis.syncs = { count: 0, restore: () => { handle.flush = flush; } }; \
       handle.flush = function () { globalThis.syncs.count += 1; return flush.call(this); }; })()",
    )
    .unwrap();
    Self
  }

  fn count(&self) -> u32 {
    js_sys::eval("globalThis.syncs.count").unwrap().as_f64().unwrap() as u32
  }
}

impl Drop for Syncs {
  fn drop(&mut self) {
    js_sys::eval("globalThis.syncs.restore()").unwrap();
  }
}

fn close(store: SqlCipherStore, name: &str) {
  drop(store);
  release_sql_store_files(name).unwrap();
}

/// A store opened from a crash image under a name of its own.
#[cfg(feature = "test-hooks")]
struct Restored(String, SqlCipherStore);

#[cfg(feature = "test-hooks")]
impl Restored {
  async fn close(self) {
    close(self.1, &self.0);
    delete_sql_store(&self.0).await.unwrap();
  }
}

/// Opens the files a crash left (`sql_store_disk_image_for_tests`) as the next start would.
#[cfg(feature = "test-hooks")]
async fn restore_crash_image(key: &SymmetricKey, database: &[u8], journal: &[u8]) -> Restored {
  let name = database_name();
  restore_sql_store_image_for_tests(&name, database, journal)
    .await
    .unwrap();
  let store = open(&name, key).await;
  Restored(name, store)
}

/// One committed group of messages in `conversation`, a few log frames each.
#[cfg(feature = "test-hooks")]
fn write_messages(store: &impl LocalStore, conversation: i64, clients: std::ops::RangeInclusive<u8>) {
  write_group(store, || {
    for client in clients {
      store.upsert_message(&message(conversation, client, &crash_body(client)))?;
    }
    Ok::<_, StoreError>(())
  })
  .unwrap();
}

/// A body long enough that a group of [`CRASH_GROUP_ROWS`] spans many pages.
#[cfg(feature = "test-hooks")]
fn crash_body(client: u8) -> String {
  format!("{client} {}", "crash ".repeat(300))
}

/// Records over several pages, written back from the log into the database file, and closed.
async fn fill_and_close(name: &str, key: &SymmetricKey) {
  let store = open(name, key).await;
  for n in 0..TAMPER_RECORDS {
    store.put(Table::Users, &format!("{n:04}"), &[7; 512]).unwrap();
  }
  store.purge_freed().unwrap();
  close(store, name);
}

/// Opens the store again and reads every record of the tampered table.
async fn read_back(name: &str, key: &SymmetricKey) -> Result<usize, StoreError> {
  let opened = open_sql_store(name, key, SqlCipherLimits::default()).await;
  let result = opened.and_then(|store| {
    let read = store.list(Table::Users).map(|records| records.len());
    drop(store);
    read
  });
  release_sql_store_files(name).unwrap();
  result
}

/// The database file's pages (after its 4 KiB pool header), of [`PAGE_BYTES`] each.
async fn database_pages(name: &str) -> u32 {
  let bytes = database_file_bytes(name).await;
  assert_eq!(bytes % PAGE_BYTES, 0, "whole pages: {bytes}");
  let pages = u32::try_from(bytes / PAGE_BYTES).unwrap();
  assert!(pages >= 4, "several pages: {pages}");
  pages
}

async fn database_file_bytes(name: &str) -> u64 {
  pool_file_bytes(name, "/store.db").await
}

/// The bytes the pool file named `file` holds (after its header).
async fn pool_file_bytes(name: &str, file: &str) -> u64 {
  let size = js_sys::Function::new_with_args(
    "path, name",
    &format!(
      "{POOL_FILE_JS} return (async () => {{ const file = await poolFile(path, name); \
     return (await file.getFile()).size - 4096; }})();"
    ),
  );
  let path = format!("teamcraft-sql/{name}/.opaque");
  let promise: js_sys::Promise = size
    .call2(&JsValue::NULL, &path.into(), &file.into())
    .unwrap()
    .into();
  JsFuture::from(promise).await.unwrap().as_f64().unwrap() as u64
}

/// Changes the database file in place: `flip` inverts one byte in the middle of page `first`
/// (counted from 0); `swap` exchanges pages `first` and `second`.
async fn tamper(name: &str, mode: &str, first: u32, second: u32) {
  let tamper = js_sys::Function::new_with_args(
    "path, mode, first, second, pageBytes",
    &format!(
      "{POOL_FILE_JS} return (async () => {{ const file = await poolFile(path, '/store.db'); \
     const access = await file.createSyncAccessHandle(); \
     const at = (page) => 4096 + page * pageBytes; \
     if (mode === 'flip') {{ const byte = new Uint8Array(1); const offset = at(first) + pageBytes / 2; \
       access.read(byte, {{ at: offset }}); byte[0] ^= 0xff; access.write(byte, {{ at: offset }}); }} \
     else {{ const a = new Uint8Array(pageBytes); const b = new Uint8Array(pageBytes); \
       access.read(a, {{ at: at(first) }}); access.read(b, {{ at: at(second) }}); \
       access.write(b, {{ at: at(first) }}); access.write(a, {{ at: at(second) }}); }} \
     access.flush(); access.close(); }})();"
    ),
  );
  let path = format!("teamcraft-sql/{name}/.opaque");
  let arguments = js_sys::Array::of5(
    &path.into(),
    &mode.into(),
    &first.into(),
    &second.into(),
    &JsValue::from_f64(PAGE_BYTES as f64),
  );
  let promise: js_sys::Promise = tamper.apply(&JsValue::NULL, &arguments).unwrap().into();
  JsFuture::from(promise).await.unwrap();
}

#[cfg(feature = "test-hooks")]
fn hex(bytes: &[u8]) -> String {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Every byte of the store's pool files (released first), in directory order; empty without them.
async fn pool_bytes(name: &str) -> Vec<u8> {
  let read = js_sys::Function::new_with_args(
    "path",
    "return (async () => { let dir = await navigator.storage.getDirectory(); \
     try { for (const part of path.split('/')) dir = await dir.getDirectoryHandle(part); } \
     catch (error) { if (error.name === 'NotFoundError') return new Uint8Array(0); throw error; } \
     const parts = []; for await (const [, handle] of dir.entries()) { \
     if (handle.kind === 'file') parts.push(new Uint8Array(await (await handle.getFile()).arrayBuffer())); } \
     const total = parts.reduce((sum, part) => sum + part.length, 0); \
     const all = new Uint8Array(total); let at = 0; for (const part of parts) { all.set(part, at); at += part.length; } \
     return all; })();",
  );
  let path = format!("teamcraft-sql/{name}/.opaque");
  let promise: js_sys::Promise = read.call1(&JsValue::NULL, &path.into()).unwrap().into();
  js_sys::Uint8Array::new(&JsFuture::from(promise).await.unwrap()).to_vec()
}

/// The size of each file of the store's pool (a 4 KiB header each, then what it holds).
async fn pool_file_sizes(name: &str) -> Vec<f64> {
  let sizes = js_sys::Function::new_with_args(
    "path",
    "return (async () => { let dir = await navigator.storage.getDirectory(); \
     for (const part of path.split('/')) dir = await dir.getDirectoryHandle(part); \
     const sizes = []; for await (const [, handle] of dir.entries()) { \
     if (handle.kind === 'file') sizes.push((await handle.getFile()).size); } return sizes; })();",
  );
  let path = format!("teamcraft-sql/{name}/.opaque");
  let promise: js_sys::Promise = sizes.call1(&JsValue::NULL, &path.into()).unwrap().into();
  let sizes: js_sys::Array = JsFuture::from(promise).await.unwrap().unchecked_into();
  sizes.iter().map(|size| size.as_f64().unwrap()).collect()
}

/// Tries a sync access handle on every file of the store's pool (closing each one it gets): the
/// error name per file, or `Ok`.
async fn lock_pool_files(name: &str) -> Vec<Result<(), String>> {
  let lock = js_sys::Function::new_with_args(
    "path",
    "return (async () => { let dir = await navigator.storage.getDirectory(); \
     for (const part of path.split('/')) dir = await dir.getDirectoryHandle(part); \
     const outcomes = []; for await (const [, handle] of dir.entries()) { \
     if (handle.kind !== 'file') continue; \
     try { const access = await handle.createSyncAccessHandle(); access.close(); outcomes.push(''); } \
     catch (error) { outcomes.push(error.name); } } return outcomes; })();",
  );
  let path = format!("teamcraft-sql/{name}/.opaque");
  let promise: js_sys::Promise = lock.call1(&JsValue::NULL, &path.into()).unwrap().into();
  let outcomes: js_sys::Array = JsFuture::from(promise).await.unwrap().unchecked_into();
  outcomes
    .iter()
    .map(|outcome| {
      let outcome = outcome.as_string().unwrap();
      if outcome.is_empty() { Ok(()) } else { Err(outcome) }
    })
    .collect()
}

/// The size of every file below an OPFS directory.
async fn directory_bytes(path: &str) -> f64 {
  let size = js_sys::Function::new_with_args(
    "path",
    "return (async () => { let dir = await navigator.storage.getDirectory(); \
     for (const part of path.split('/')) dir = await dir.getDirectoryHandle(part); \
     let total = 0; const walk = async (at) => { for await (const [, handle] of at.entries()) { \
     if (handle.kind === 'file') total += (await handle.getFile()).size; else await walk(handle); } }; \
     await walk(dir); return total; })();",
  );
  let promise: js_sys::Promise = size.call1(&JsValue::NULL, &path.into()).unwrap().into();
  JsFuture::from(promise).await.unwrap().as_f64().unwrap()
}

/// The bytes of the IndexedDB store's records (their ciphertext; the browser's own files around
/// them are not visible to a page).
async fn indexed_db_record_bytes(name: &str) -> f64 {
  let count = js_sys::Function::new_with_args(
    "name",
    "return new Promise((resolve, reject) => { const open = indexedDB.open(name); \
     open.onerror = () => reject(open.error); open.onsuccess = () => { const db = open.result; \
     const all = db.transaction('records').objectStore('records').getAll(); \
     all.onerror = () => reject(all.error); all.onsuccess = () => { db.close(); \
     resolve(all.result.reduce((sum, value) => sum + value.byteLength, 0)); }; }; });",
  );
  let promise: js_sys::Promise = count.call1(&JsValue::NULL, &name.into()).unwrap().into();
  JsFuture::from(promise).await.unwrap().as_f64().unwrap()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
  haystack.windows(needle.len()).any(|window| window == needle)
}

fn millis(started: Instant) -> f64 {
  started.elapsed().as_secs_f64() * 1000.0
}

fn mib(bytes: f64) -> f64 {
  bytes / (1024.0 * 1024.0)
}

fn bodies(store: &impl LocalStore, conversation: i64) -> Vec<String> {
  store
    .messages(id(conversation), MessageFilter::TopLevel)
    .unwrap()
    .into_iter()
    .map(|message| match message.content {
      MessageContent::Text { body, .. } => body,
      other => panic!("not a text: {other:?}"),
    })
    .collect()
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
