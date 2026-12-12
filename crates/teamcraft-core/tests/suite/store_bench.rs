//! The native stores on one large workspace, through the same `LocalStore` API: the sealed store
//! (sealed records on plain SQLite, the phones' store today) and the SQLCipher store (the
//! desktop's). A measurement, not a check: the tests are ignored; run them by hand, in release mode,
//! before and after a change to either store:
//!
//! `cargo test --release -p teamcraft-core --features sqlcipher,sealed-sqlite,ui --test suite --
//! --ignored --nocapture --test-threads 1 store_bench`
//!
//! `BENCH_SHAPE=test|large` (default large) picks the workspace, `BENCH_RUNS` (default 3) how often
//! each step is measured; the median is reported (and the p95 of each step's runs). `BENCH_HINTS=complete|tenth` gives every
//! conversation the server's counts as a hint (docs/unread-model.md §4.6), every one caught up or
//! every tenth not, so the chat list combines the hint with rows; without it there is none. Every run opens the store anew, as an app start
//! does, so no run profits from an earlier one's caches. Each step runs warm (the operating
//! system's page cache holds the files) and cold (the store's files evicted from it before each run
//! with `fadvise(DONTNEED)` after a sync), as an app start after the system dropped its pages.
#![cfg(all(
  feature = "ui",
  feature = "sqlcipher",
  feature = "sealed-sqlite",
  target_os = "linux"
))]
#![allow(clippy::unwrap_used)]
#![allow(
  clippy::print_stderr,
  reason = "a measurement run by hand prints its numbers with --nocapture"
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_core::chat_list_pass::SliceLimit;
use teamcraft_core::clock::SystemClock;
use teamcraft_core::count_hint::{CountBasis, ServerHint};
use teamcraft_core::records::put_json;
use teamcraft_core::row_flags::UnreadRules;
use teamcraft_core::store::{
  FeedSide, LocalStore, MessageEdge, MessageFilter, MessageOrder, SealedSqliteStore, SqlCipherStore,
  StoreChanges, StoreError, Table, decoded_rows, write_group,
};
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_core::ui_snapshot::{SnapshotCache, SnapshotRead};
use teamcraft_proto::{ConversationId, Id, MessageId, Snowflake};

use crate::common::large_workspace::{FixtureStore, LargeWorkspace, Shape};

/// Rows of the feed window the apps open a conversation with, and of a page the sync writes
/// (`ClientSettings::history_page_size`).
const PAGE_ROWS: usize = 50;
/// Rows of a conversation's feed the apps' chat list previews read (`teamcraft-ffi`'s
/// `PREVIEW_ROWS`).
const PREVIEW_ROWS: usize = 8;
/// Messages written by the write step, in pages of [`PAGE_ROWS`].
const WRITTEN_MESSAGES: i64 = 1_000;

#[tokio::test]
#[ignore = "a measurement: run by hand with --release"]
async fn store_bench_1_sealed() {
  bench::<SealedSqliteStore>("sealed").await;
}

#[tokio::test]
#[ignore = "a measurement: run by hand with --release"]
async fn store_bench_2_sqlcipher() {
  bench::<SqlCipherStore>("sqlcipher").await;
}

async fn bench<S: FixtureStore>(name: &str) {
  let shape = shape();
  let runs = runs();
  let build_start = Instant::now();
  let workspace = LargeWorkspace::<S>::build(shape, &format!("bench-{name}")).await;
  let build = build_start.elapsed();
  eprintln!(
    "BENCH {name} shape={shape:?} runs={runs} build={} ms database={} KiB",
    build.as_millis(),
    database_bytes(&workspace) / 1024
  );
  put_hints(&workspace);
  let longest = workspace.longest;
  let mid_anchor = mid_anchor(&workspace, longest);
  let mut report = Report::new(name, &workspace);

  report.both("app start (open, chat list, newest 50)", runs, || {
    let started = Instant::now();
    let store = workspace.open();
    let backend = workspace.backend(&store);
    assert_eq!(
      backend.whole_list_pass().into_listed().len(),
      workspace.conversations.len()
    );
    assert_eq!(
      backend.feed_tail(longest, None, PAGE_ROWS).messages.len(),
      PAGE_ROWS
    );
    started.elapsed()
  });

  report.both("open", runs, || drop(workspace.open()));

  report.both("chat list (whole list pass)", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    let started = Instant::now();
    let listed = backend.whole_list_pass().into_listed().len();
    assert_eq!(listed, workspace.conversations.len());
    started.elapsed()
  });

  report.both("chat previews (newest 8 of every conversation)", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    let started = Instant::now();
    for conversation in &workspace.conversations {
      assert!(
        !backend
          .feed_tail(*conversation, None, PREVIEW_ROWS)
          .messages
          .is_empty()
      );
    }
    started.elapsed()
  });

  report.both("snapshot (desktop, web)", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    let started = Instant::now();
    let snapshot = SnapshotCache::new(1).snapshot(&backend, StoreChanges::default(), || None);
    assert!(!snapshot.conversations.is_empty());
    started.elapsed()
  });

  // The slices end by time: the backend runs on the system's clock, as in the apps. On a desktop the
  // apps' 40 ms slice holds about all of it, so the web's half frame shows how it divides.
  for (label, slice_ms) in [
    ("snapshot: longest slice of 40 ms (apps)", 40),
    ("snapshot: longest slice of 8 ms (web)", 8),
  ] {
    report.both(label, runs, || {
      let store = workspace.open();
      let backend = CoreChatBackend::new(store.clone(), workspace.me, Box::new(SystemClock));
      let mut cache = SnapshotCache::new(1);
      let limit = SliceLimit {
        max_ms: slice_ms,
        max_entries: usize::MAX,
      };
      let mut longest = Duration::ZERO;
      loop {
        let started = Instant::now();
        let read = cache.advance(&backend, StoreChanges::default(), None, limit);
        longest = longest.max(started.elapsed());
        if read == SnapshotRead::Ready {
          return longest;
        }
      }
    });
  }

  report.both("UI feed_tail, newest 50", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    let started = Instant::now();
    assert_eq!(
      backend.feed_tail(longest, None, PAGE_ROWS).messages.len(),
      PAGE_ROWS
    );
    started.elapsed()
  });

  report.both("UI message_extras, newest 50", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    let ids: Vec<MessageId> = backend
      .feed_tail(longest, None, PAGE_ROWS)
      .messages
      .iter()
      .map(|message| message.id)
      .collect();
    let started = Instant::now();
    assert_eq!(backend.message_extras(longest, &ids).len(), PAGE_ROWS);
    started.elapsed()
  });

  report.both("UI tail extras (gaps, authors, undecrypted)", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    let authors = backend
      .feed_tail(longest, None, PAGE_ROWS)
      .messages
      .iter()
      .map(|message| message.author)
      .collect();
    let started = Instant::now();
    let _ = backend.history_gaps(longest);
    let _ = backend.me_and_known_users(&authors);
    let _ = backend.undecrypted_count(longest);
    started.elapsed()
  });

  report.both("store: newest 50 (feed_len + feed_rows)", runs, || {
    let store = workspace.open_raw();
    let started = Instant::now();
    let len = store.feed_len(longest).unwrap();
    let rows = store.feed_rows(longest, len - PAGE_ROWS, PAGE_ROWS).unwrap();
    assert_eq!(rows.len(), PAGE_ROWS);
    started.elapsed()
  });

  report.both("store: 50 before an anchor mid-history", runs, || {
    let store = workspace.open_raw();
    let started = Instant::now();
    let rows = store
      .feed_rows_beside(longest, mid_anchor, FeedSide::Before, PAGE_ROWS)
      .unwrap();
    assert_eq!(rows.len(), PAGE_ROWS);
    started.elapsed()
  });

  report.both("store: 50 at rank len/2 (feed_rows)", runs, || {
    let store = workspace.open_raw();
    let started = Instant::now();
    let len = store.feed_len(longest).unwrap();
    let rows = store.feed_rows(longest, len / 2, PAGE_ROWS).unwrap();
    assert_eq!(rows.len(), PAGE_ROWS);
    started.elapsed()
  });

  report.both("store: whole long conversation", runs, || {
    let store = workspace.open_raw();
    let started = Instant::now();
    let messages = store.messages(longest, MessageFilter::TopLevel).unwrap();
    assert!(i64::try_from(messages.len()).unwrap() >= shape.rows_of(0));
    started.elapsed()
  });

  // Writes go past the seeded rows of the longest conversation (index 0); each run writes its own.
  let mut next_row = shape.rows_of(0);
  report.warm("write 1,000 messages, groups of 50", runs, || {
    let store = workspace.open();
    decide_flags_on_write(store.as_ref());
    let first = next_row;
    next_row += WRITTEN_MESSAGES;
    let started = Instant::now();
    for page_start in (first..first + WRITTEN_MESSAGES).step_by(PAGE_ROWS) {
      write_page(&workspace, store.as_ref(), page_start);
    }
    started.elapsed()
  });

  report.warm("catch-up page (edge, write 50, show 50)", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    decide_flags_on_write(store.as_ref());
    let first = next_row;
    next_row += i64::try_from(PAGE_ROWS).unwrap();
    let started = Instant::now();
    let _: Option<MessageId> = newest_server_id(store.as_ref(), longest);
    write_page(&workspace, store.as_ref(), first);
    assert_eq!(
      backend.feed_tail(longest, None, PAGE_ROWS).messages.len(),
      PAGE_ROWS
    );
    started.elapsed()
  });

  // After an update, or another import account: the job decides every conversation with events
  // once (docs/unread-model.md §5 step 4), in 40 ms slices; this is their sum. Nothing for the
  // sealed store, which keeps no such flag.
  report.warm("decide the import's additions, whole workspace", runs, || {
    let store = workspace.open_raw();
    store.set_import_account(None).unwrap();
    let started = Instant::now();
    store.set_import_account(Some(workspace.importer)).unwrap();
    while let Some(conversation) = store.next_import_undecided().unwrap() {
      store.decide_import_rows(conversation).unwrap();
    }
    started.elapsed()
  });

  eprintln!(
    "BENCH {name} database after writes={} KiB",
    database_bytes(&workspace) / 1024
  );
  report.print();
}

/// The server's counts as a hint for every conversation, as `GET /unread` leaves them, by
/// `BENCH_HINTS`: every conversation caught up (`complete`) or every tenth not (`tenth`), with the
/// hint counted through its newest row but one, so those count a range from the index.
fn put_hints<S: FixtureStore>(workspace: &LargeWorkspace<S>) {
  let every_incomplete = match std::env::var("BENCH_HINTS").as_deref() {
    Ok("complete") => usize::MAX,
    Ok("tenth") => 10,
    _ => return,
  };
  let store = workspace.open_raw();
  write_group(&store, || {
    for (index, conversation) in workspace.conversations.iter().enumerate() {
      let maybe_newest = newest_server_id(&store, *conversation);
      let basis = CountBasis {
        maybe_hint: Some(ServerHint {
          unread: 3,
          mentions: 1,
          maybe_counted_through: maybe_newest
            .map(|newest| MessageId::from_snowflake(Snowflake::new(newest.snowflake().get() - 1).unwrap())),
        }),
        is_caught_up: index % every_incomplete != every_incomplete - 1,
      };
      put_json(&store, Table::CountHints, &conversation.to_string(), &basis).unwrap();
    }
    Ok::<_, StoreError>(())
  })
  .unwrap();
  eprintln!("BENCH hints: every {every_incomplete}th conversation not caught up");
}

/// The order of the row in the middle of the longest conversation's feed: where a list that
/// scrolled back half way pages from.
fn mid_anchor<S: FixtureStore>(workspace: &LargeWorkspace<S>, conversation: ConversationId) -> MessageOrder {
  let store = workspace.open_raw();
  let len = store.feed_len(conversation).unwrap();
  store.feed_rows(conversation, len / 2, 1).unwrap()[0].order()
}

/// One page of the sync: [`PAGE_ROWS`] messages of the longest conversation in one group.
fn write_page<S: FixtureStore>(workspace: &LargeWorkspace<S>, store: &impl LocalStore, first: i64) {
  write_group(store, || {
    for n in first..first + i64::try_from(PAGE_ROWS).unwrap() {
      store.upsert_message(&workspace.later_row(0, n))?;
    }
    Ok::<_, StoreError>(())
  })
  .unwrap();
}

/// The unread counts' rules, handed to the store as the app's upkeep does: a store that keeps row
/// flags decides them on every write (docs/unread-model.md §4.3).
fn decide_flags_on_write(store: &impl LocalStore) {
  if let Some(rules) = UnreadRules::from_store(store) {
    store.set_row_classifier(Arc::new(rules)).unwrap();
  }
}

/// What a catch-up asks first: the newest server ID the conversation holds.
fn newest_server_id(store: &impl LocalStore, conversation: ConversationId) -> Option<MessageId> {
  store.edge_server_id(conversation, MessageEdge::Newest).unwrap()
}

/// The database file with its write-ahead log.
fn database_bytes<S: FixtureStore>(workspace: &LargeWorkspace<S>) -> u64 {
  database_files(workspace)
    .iter()
    .filter(|path| !path.to_string_lossy().ends_with("-shm"))
    .map(|path| {
      std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
    })
    .sum()
}

fn database_files<S: FixtureStore>(workspace: &LargeWorkspace<S>) -> Vec<PathBuf> {
  let path = workspace.database_path();
  ["", "-wal", "-shm"]
    .iter()
    .map(|suffix| PathBuf::from(format!("{}{suffix}", path.display())))
    .filter(|path| path.exists())
    .collect()
}

/// Drops the store's files from the page cache: written back first, then `DONTNEED`.
fn evict<S: FixtureStore>(workspace: &LargeWorkspace<S>) {
  for path in database_files(workspace) {
    let file = std::fs::OpenOptions::new()
      .read(true)
      .write(true)
      .open(&path)
      .unwrap();
    file.sync_all().unwrap();
    rustix::fs::fadvise(&file, 0, None, rustix::fs::Advice::DontNeed).unwrap();
  }
}

fn shape() -> Shape {
  match std::env::var("BENCH_SHAPE").as_deref() {
    Ok("test") => Shape::TEST,
    _ => Shape::LARGE,
  }
}

fn runs() -> usize {
  std::env::var("BENCH_RUNS")
    .ok()
    .and_then(|runs| runs.parse().ok())
    .unwrap_or(3)
}

/// The steps measured, in order.
struct Report<'a, S: FixtureStore> {
  name: String,
  workspace: &'a LargeWorkspace<S>,
  steps: Vec<Step>,
}

struct Step {
  label: &'static str,
  warm: Duration,
  maybe_cold: Option<Duration>,
  decoded: u64,
}

/// What a measured step returns: the time it took, or nothing to time the whole closure.
trait Timed {
  fn into_time(self, whole: Duration) -> Duration;
}

impl Timed for () {
  fn into_time(self, whole: Duration) -> Duration {
    whole
  }
}

impl Timed for Duration {
  fn into_time(self, _whole: Duration) -> Duration {
    self
  }
}

impl<'a, S: FixtureStore> Report<'a, S> {
  fn new(name: &str, workspace: &'a LargeWorkspace<S>) -> Self {
    Self {
      name: name.into(),
      workspace,
      steps: Vec::new(),
    }
  }

  /// Warm, then cold.
  fn both<T: Timed>(&mut self, label: &'static str, runs: usize, mut work: impl FnMut() -> T) {
    let (warm, decoded) = self.median(label, "warm", runs, false, &mut work);
    let (cold, _) = self.median(label, "cold", runs, true, &mut work);
    self.steps.push(Step {
      label,
      warm,
      maybe_cold: Some(cold),
      decoded,
    });
  }

  fn warm<T: Timed>(&mut self, label: &'static str, runs: usize, mut work: impl FnMut() -> T) {
    let (warm, decoded) = self.median(label, "warm", runs, false, &mut work);
    self.steps.push(Step {
      label,
      warm,
      maybe_cold: None,
      decoded,
    });
  }

  /// Runs `work` `runs` times; it times itself (returns the [`Duration`]) or is timed whole.
  fn median<T: Timed>(
    &self,
    label: &str,
    kind: &str,
    runs: usize,
    is_cold: bool,
    work: &mut impl FnMut() -> T,
  ) -> (Duration, u64) {
    let mut times = Vec::with_capacity(runs);
    let mut decoded = 0;
    for _ in 0..runs {
      if is_cold {
        evict(self.workspace);
      }
      let before = decoded_rows();
      let started = Instant::now();
      let timed = work();
      times.push(timed.into_time(started.elapsed()));
      decoded = decoded_rows().wrapping_sub(before);
    }
    times.sort();
    // The nearest-rank 95th percentile: with fewer than 20 runs it is the slowest.
    let p95 = times[(times.len() * 95).div_ceil(100).saturating_sub(1)];
    eprintln!(
      "BENCH {} {label} {kind}: median {:.1} ms (min {:.1}, p95 {:.1}, max {:.1}), decoded {decoded}",
      self.name,
      millis(times[times.len() / 2]),
      millis(times[0]),
      millis(p95),
      millis(times[times.len() - 1]),
    );
    (times[times.len() / 2], decoded)
  }

  fn print(&self) {
    eprintln!(
      "BENCH {} summary | step | warm ms | cold ms | decoded rows",
      self.name
    );
    for step in &self.steps {
      let cold = step
        .maybe_cold
        .map_or_else(|| "-".to_string(), |cold| format!("{:.1}", millis(cold)));
      eprintln!(
        "BENCH {} | {:<42} | {:>9.1} | {:>9} | {:>7}",
        self.name,
        step.label,
        millis(step.warm),
        cold,
        step.decoded
      );
    }
  }
}

fn millis(duration: Duration) -> f64 {
  duration.as_secs_f64() * 1_000.0
}
