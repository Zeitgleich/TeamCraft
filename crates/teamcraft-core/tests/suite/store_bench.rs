//! Storage spike: the sealed store (sealed records on plain SQLite, the apps' store today) against
//! the SQLCipher store (the desktop's), on the same large workspace and through the same
//! `LocalStore` API, as the apps read and write it. A measurement, not a check: both tests are
//! ignored; run them by hand, in release mode:
//!
//! `cargo test --release -p teamcraft-core --features sqlcipher,sealed-sqlite,ui --test suite --
//! --ignored --nocapture --test-threads 1 store_bench`
//!
//! `BENCH_SHAPE=test|large` (default large) picks the workspace, `BENCH_RUNS` (default 3) how often
//! each step is measured on a store opened anew; the median is reported, with min and max. Every
//! step opens the store anew, as an app start does, so no step profits from an earlier one's
//! caches. The operating system's page cache stays warm: "cold" is the first open of the process.
#![cfg(all(feature = "ui", feature = "sqlcipher", feature = "sealed-sqlite"))]
#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use teamcraft_core::store::{
  LocalStore, MessageFilter, SealedSqliteStore, SqlCipherStore, StoreError, decoded_rows, write_group,
};
use teamcraft_proto::{ConversationId, MessageId};

use crate::common::large_workspace::{FixtureStore, LargeWorkspace, Shape};

/// Rows of the feed window the apps open a conversation with, and of a page the sync writes
/// (`ClientSettings::history_page_size`).
const PAGE_ROWS: usize = 50;
/// Messages written by the write step, in pages of [`PAGE_ROWS`].
const WRITTEN_MESSAGES: i64 = 1_000;

#[tokio::test]
#[ignore = "a measurement: run by hand with --release"]
async fn store_bench_sealed() {
  bench::<SealedSqliteStore>("sealed").await;
}

#[tokio::test]
#[ignore = "a measurement: run by hand with --release"]
async fn store_bench_sqlcipher() {
  bench::<SqlCipherStore>("sqlcipher").await;
}

async fn bench<S: FixtureStore>(name: &str) {
  let shape = shape();
  let runs = runs();
  let build_start = Instant::now();
  let workspace = LargeWorkspace::<S>::build(shape, &format!("bench-{name}")).await;
  let build = build_start.elapsed();
  let bytes = database_bytes(&workspace);
  eprintln!(
    "BENCH {name} shape={shape:?} runs={runs} build={} ms database={} KiB",
    build.as_millis(),
    bytes / 1024
  );
  let longest = workspace.longest;
  let mut report = Report::new(name);

  report.once("open, cold (first open)", || drop(workspace.open()));
  report.measure("open, warm", runs, || drop(workspace.open()));

  report.measure("chat list (whole list pass)", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    let started = Instant::now();
    let listed = backend.whole_list_pass().into_listed().len();
    assert_eq!(listed, workspace.conversations.len());
    started.elapsed()
  });

  report.measure("feed window, newest 50 rows", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
    let started = Instant::now();
    assert_eq!(
      backend.feed_tail(longest, None, PAGE_ROWS).messages.len(),
      PAGE_ROWS
    );
    started.elapsed()
  });

  report.measure("feed window, 50 rows mid-history", runs, || {
    let store = workspace.open();
    let started = Instant::now();
    let len = store.feed_len(longest).unwrap();
    let rows = store.feed_rows(longest, len / 2, PAGE_ROWS).unwrap();
    assert_eq!(rows.len(), PAGE_ROWS);
    started.elapsed()
  });

  report.measure("whole long conversation", runs, || {
    let store = workspace.open();
    let started = Instant::now();
    let messages = store.messages(longest, MessageFilter::TopLevel).unwrap();
    assert!(i64::try_from(messages.len()).unwrap() >= shape.rows_of(0));
    started.elapsed()
  });

  // Writes go past the seeded rows of the longest conversation (index 0); each run writes its own.
  let mut next_row = shape.rows_of(0);
  report.measure("write 1,000 messages, groups of 50", runs, || {
    let store = workspace.open();
    let first = next_row;
    next_row += WRITTEN_MESSAGES;
    let started = Instant::now();
    for page_start in (first..first + WRITTEN_MESSAGES).step_by(PAGE_ROWS) {
      write_page(&workspace, store.as_ref(), page_start);
    }
    started.elapsed()
  });

  report.measure("catch-up page (edge, write 50, show 50)", runs, || {
    let store = workspace.open();
    let backend = workspace.backend(&store);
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

  eprintln!(
    "BENCH {name} database after writes={} KiB",
    database_bytes(&workspace) / 1024
  );
  report.print();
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

/// What a catch-up asks first: the newest server ID the conversation holds.
fn newest_server_id(store: &impl LocalStore, conversation: ConversationId) -> Option<MessageId> {
  store
    .edge_server_id(conversation, teamcraft_core::store::MessageEdge::Newest)
    .unwrap()
}

/// The database file with its write-ahead log.
fn database_bytes<S: FixtureStore>(workspace: &LargeWorkspace<S>) -> u64 {
  let path = workspace.database_path();
  ["", "-wal"]
    .iter()
    .map(|suffix| {
      std::fs::metadata(format!("{}{suffix}", path.display()))
        .map(|metadata| metadata.len())
        .unwrap_or(0)
    })
    .sum()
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
struct Report {
  name: String,
  steps: Vec<Step>,
}

struct Step {
  label: &'static str,
  times: Vec<Duration>,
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

impl Report {
  fn new(name: &str) -> Self {
    Self {
      name: name.into(),
      steps: Vec::new(),
    }
  }

  fn once<T: Timed>(&mut self, label: &'static str, work: impl FnMut() -> T) {
    self.measure(label, 1, work);
  }

  /// Runs `work` `runs` times; it times itself (returns the [`Duration`]) or is timed whole.
  fn measure<T: Timed>(&mut self, label: &'static str, runs: usize, mut work: impl FnMut() -> T) {
    let mut times = Vec::with_capacity(runs);
    let before = decoded_rows();
    for _ in 0..runs {
      let started = Instant::now();
      let timed = work();
      times.push(timed.into_time(started.elapsed()));
    }
    let decoded = decoded_rows().wrapping_sub(before) / runs.max(1) as u64;
    times.sort();
    eprintln!(
      "BENCH {} {label}: median {:.1} ms (min {:.1}, max {:.1}), decoded {decoded}",
      self.name,
      millis(times[times.len() / 2]),
      millis(times[0]),
      millis(times[times.len() - 1]),
    );
    self.steps.push(Step {
      label,
      times,
      decoded,
    });
  }

  fn print(&self) {
    eprintln!("BENCH {} summary (median ms | decoded rows per run)", self.name);
    for step in &self.steps {
      eprintln!(
        "BENCH {} | {:<40} | {:>10.1} | {:>8}",
        self.name,
        step.label,
        millis(step.times[step.times.len() / 2]),
        step.decoded
      );
    }
  }
}

fn millis(duration: Duration) -> f64 {
  duration.as_secs_f64() * 1_000.0
}
