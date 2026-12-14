//! What the local search index writes to storage (issue #2608), on the sealed store (the phones')
//! and on SQLCipher (the desktop's), over the large workspace. A measurement, not a check: the tests
//! are ignored; run them by hand, in release mode, on a real file system (not tmpfs: set `TMPDIR`),
//! before and after a change to the indexer or its pace:
//!
//! `TMPDIR=/some/disk cargo test --release -p teamcraft-core --features sqlcipher,sealed-sqlite,ui
//! --test suite -- --ignored --nocapture --test-threads 1 search_index_bench`
//!
//! Each step reads `/proc/self/io` before and after: `write_bytes` are the pages the process dirtied
//! (what the disk is sent later), `wchar` the bytes passed to `write`. A busy hour is 360 messages
//! (one every 10 s) in the longest conversation, each written in a group of its own as a live
//! receive does; only the index's steps and a purge after each hour are measured, the messages'
//! own writes are not. It runs at the old pace (a step every minute) and at the new one (every 10
//! minutes). `BENCH_SHAPE=test|large` (default large) picks the workspace.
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

use std::time::{Duration, Instant};

use teamcraft_core::search_index::SearchIndexer;
use teamcraft_core::store::{LocalStore, SealedSqliteStore, SqlCipherStore, StoreError, Table, write_group};

use crate::common::large_workspace::{FixtureStore, LargeWorkspace, Shape};

/// Messages of a busy hour: one every 10 s.
const HOUR_MESSAGES: i64 = 360;
/// Messages between two steps at the old pace (a minute) and at the new one (10 minutes).
const PACES: [(&str, i64); 2] = [("step every 1 min", 6), ("step every 10 min", 60)];
/// Single-message steps measured on the big index.
const SINGLE_STEPS: usize = 5;
const BUDGET: usize = 5_000;
const PURGE_WAIT: Duration = Duration::from_secs(60);

#[tokio::test]
#[ignore = "a measurement: run by hand with --release"]
async fn search_index_bench_1_sealed() {
  bench::<SealedSqliteStore>("sealed").await;
}

#[tokio::test]
#[ignore = "a measurement: run by hand with --release"]
async fn search_index_bench_2_sqlcipher() {
  bench::<SqlCipherStore>("sqlcipher").await;
}

async fn bench<S: FixtureStore>(name: &str) {
  let shape = match std::env::var("BENCH_SHAPE").as_deref() {
    Ok("test") => Shape::TEST,
    _ => Shape::LARGE,
  };
  let workspace = LargeWorkspace::<S>::build(shape, &format!("index-{name}")).await;
  let store = workspace.open();
  purge(store.as_ref());
  let mut indexer = SearchIndexer::new();

  let probe = Probe::start();
  let mut steps = 0;
  while !indexer.step(store.as_ref(), BUDGET).unwrap().is_done {
    steps += 1;
  }
  report(name, "first index, whole workspace", 1, steps, probe);
  purge(store.as_ref());

  let mut next = shape.rows_of(0);
  let probe = Probe::start();
  for _ in 0..SINGLE_STEPS {
    write_messages(&workspace, store.as_ref(), &mut next, 1);
    while !indexer.step(store.as_ref(), BUDGET).unwrap().is_done {}
  }
  report(
    name,
    "step for 1 new message (per step)",
    SINGLE_STEPS as u64,
    SINGLE_STEPS,
    probe,
  );
  purge(store.as_ref());

  for (label, per_step) in PACES {
    let mut probe = Probe::start();
    let mut steps = 0;
    for _ in 0..HOUR_MESSAGES / per_step {
      // The messages' own writes aren't the index's.
      probe.pause();
      write_messages(&workspace, store.as_ref(), &mut next, per_step);
      probe.resume();
      while !indexer.step(store.as_ref(), BUDGET).unwrap().is_done {}
      steps += 1;
    }
    report(name, &format!("busy hour, {label}, steps only"), 1, steps, probe);
    let probe = Probe::start();
    purge(store.as_ref());
    report(name, &format!("busy hour, {label}, purge after"), 1, 1, probe);
  }

  // The messages' own writes, with what each leaves for the index (issue #2611), per message.
  let probe = Probe::start();
  write_messages(&workspace, store.as_ref(), &mut next, HOUR_MESSAGES);
  purge(store.as_ref());
  report(
    name,
    "busy hour, a message's own write (per message)",
    HOUR_MESSAGES as u64,
    0,
    probe,
  );
  let queued = store.list(Table::SearchQueue).unwrap();
  eprintln!(
    "INDEX {name} | queue after the busy hour, before a step: {} records, {} bytes of keys and values",
    queued.len(),
    queued
      .iter()
      .map(|(key, value)| key.len() + value.len())
      .sum::<usize>()
  );
  while !indexer.step(store.as_ref(), BUDGET).unwrap().is_done {}
}

/// Writes `count` messages into the longest conversation, one group each, as a live receive does.
fn write_messages<S: FixtureStore>(
  workspace: &LargeWorkspace<S>,
  store: &impl LocalStore,
  next: &mut i64,
  count: i64,
) {
  for _ in 0..count {
    write_group(store, || {
      store.upsert_message(&workspace.later_row(0, *next))?;
      Ok::<_, StoreError>(())
    })
    .unwrap();
    *next += 1;
  }
}

fn purge(store: &impl LocalStore) {
  store.purge_freed().unwrap();
  assert!(store.wait_for_purge(PURGE_WAIT), "the purge finished");
}

fn report(name: &str, label: &str, units: u64, steps: usize, probe: Probe) {
  let (io, elapsed) = probe.finish();
  let units = units.max(1) as f64;
  eprintln!(
    "INDEX {name} | {label:<44} | steps {steps:>4} | write_bytes {:>10.1} KiB | wchar {:>10.1} KiB | {:>9.1} ms",
    io.write_bytes as f64 / units / 1024.0,
    io.wchar as f64 / units / 1024.0,
    elapsed.as_secs_f64() * 1_000.0 / units,
  );
}

/// `/proc/self/io` at one moment.
#[derive(Clone, Copy, Debug, Default)]
struct Io {
  write_bytes: u64,
  wchar: u64,
}

impl Io {
  fn now() -> Self {
    let text = std::fs::read_to_string("/proc/self/io").unwrap();
    let mut io = Self::default();
    for line in text.lines() {
      let Some((key, value)) = line.split_once(':') else {
        continue;
      };
      let value: u64 = value.trim().parse().unwrap_or(0);
      match key {
        "write_bytes" => io.write_bytes = value,
        "wchar" => io.wchar = value,
        _ => {},
      }
    }
    io
  }
}

/// What a measured stretch wrote and how long it took, with pauses left out.
struct Probe {
  io: Io,
  started: Instant,
  maybe_paused: Option<(Io, Instant)>,
  paused_io: Io,
  paused_for: Duration,
}

impl Probe {
  fn start() -> Self {
    Self {
      io: Io::now(),
      started: Instant::now(),
      maybe_paused: None,
      paused_io: Io::default(),
      paused_for: Duration::ZERO,
    }
  }

  fn pause(&mut self) {
    self.maybe_paused = Some((Io::now(), Instant::now()));
  }

  fn resume(&mut self) {
    let Some((io, at)) = self.maybe_paused.take() else {
      return;
    };
    let now = Io::now();
    self.paused_io.write_bytes += now.write_bytes - io.write_bytes;
    self.paused_io.wchar += now.wchar - io.wchar;
    self.paused_for += at.elapsed();
  }

  fn finish(self) -> (Io, Duration) {
    let now = Io::now();
    let io = Io {
      write_bytes: now.write_bytes - self.io.write_bytes - self.paused_io.write_bytes,
      wchar: now.wchar - self.io.wchar - self.paused_io.wchar,
    };
    (io, self.started.elapsed().saturating_sub(self.paused_for))
  }
}
