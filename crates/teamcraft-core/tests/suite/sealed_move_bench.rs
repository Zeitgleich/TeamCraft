//! The move of a large sealed store to SQLCipher (`store::sealed_move`, store plan S3), measured:
//! how long the first start after the update takes for a phone's store. A measurement, not a
//! check: the tests are ignored; run them by hand, in release mode.
//!
//! Seed a sealed store once (on a desktop: building it on a phone takes long), with the large
//! workspace's messages and the local search index built from them:
//!
//! `MOVE_BENCH_MESSAGES=300000 MOVE_BENCH_OUT=/path/sealed.db cargo test --release -p teamcraft-core
//! --features sqlcipher,sealed-sqlite,ui --test suite -- --ignored --nocapture sealed_move_bench_seed`
//!
//! Then move a copy of it, warm (the file in the page cache) and cold (evicted with
//! `fadvise(DONTNEED)` after a sync), `MOVE_BENCH_RUNS` times each (default 2):
//!
//! `MOVE_BENCH_SEALED=/path/sealed.db … -- --ignored --nocapture sealed_move_bench_run`
//!
//! On a phone: build the suite in the Android build image (`cargo ndk --platform 26 -t arm64-v8a
//! test --release -p teamcraft-core --features sqlcipher,sealed-sqlite,ui --test suite --no-run`),
//! push the binary and the seeded file to `/data/local/tmp`, run it there with `TMPDIR` set to it.
#![cfg(all(
  feature = "ui",
  feature = "sqlcipher",
  feature = "sealed-sqlite",
  any(target_os = "linux", target_os = "android")
))]
#![allow(clippy::unwrap_used)]
#![allow(
  clippy::print_stderr,
  reason = "a measurement run by hand prints its numbers with --nocapture"
)]

use std::path::{Path, PathBuf};
use std::time::Instant;

use teamcraft_core::search_index::SearchIndexer;
use teamcraft_core::store::sealed_move::{
  DERIVED_TABLES, MoveOutcome, move_sealed_store, remove_sealed_store,
};
use teamcraft_core::store::{LocalStore, SealedSqliteStore, Table};

use crate::common::large_workspace::{LargeWorkspace, Shape, fixture_key_source};

/// Messages the search index takes per step while it is built.
const INDEX_STEP_MESSAGES: usize = 20_000;

#[tokio::test]
#[ignore = "a measurement: run by hand with --release"]
async fn sealed_move_bench_seed() {
  let out = PathBuf::from(std::env::var("MOVE_BENCH_OUT").expect("MOVE_BENCH_OUT: where to write the store"));
  let shape = Shape {
    conversations: env_number("MOVE_BENCH_CONVERSATIONS", 300),
    messages: env_number("MOVE_BENCH_MESSAGES", 100_000),
  };
  let started = Instant::now();
  let workspace = LargeWorkspace::<SealedSqliteStore>::build(shape, "move-bench").await;
  eprintln!("MOVE seed {shape:?}: messages written in {:?}", started.elapsed());
  let store = workspace.open_raw();
  let indexing = Instant::now();
  let mut indexer = SearchIndexer::new();
  while !indexer.step(&store, INDEX_STEP_MESSAGES).unwrap().is_done {}
  eprintln!("MOVE seed: search index built in {:?}", indexing.elapsed());
  print_tables(&store);
  drop(store);
  copy_database(&workspace.database_path(), &out);
  eprintln!(
    "MOVE seed: {} bytes written to {}",
    file_bytes(&out),
    out.display()
  );
}

#[tokio::test]
#[ignore = "a measurement: run by hand with --release"]
async fn sealed_move_bench_run() {
  let seeded = PathBuf::from(std::env::var("MOVE_BENCH_SEALED").expect("MOVE_BENCH_SEALED: a seeded store"));
  let runs = env_number("MOVE_BENCH_RUNS", 2);
  let directory = std::env::temp_dir().join(format!("teamcraft-move-bench-{}", std::process::id()));
  std::fs::create_dir_all(&directory).unwrap();
  let sealed = directory.join("bench.teamcraft.db");
  let target = directory.join("bench.sqlcipher.db");
  for is_cold in [false, true] {
    for run in 0..runs {
      remove_sealed_store(&target).unwrap();
      copy_database(&seeded, &sealed);
      if is_cold {
        evict(&sealed);
        if side_file(&sealed, "-wal").exists() {
          evict(&side_file(&sealed, "-wal"));
        }
      } else {
        // Read once, so the page cache holds it.
        let _ = std::fs::read(&sealed).unwrap();
      }
      let sealed_bytes = file_bytes(&sealed);
      let started = Instant::now();
      let mut last_progress = None;
      let outcome = move_sealed_store(&sealed, &target, &fixture_key_source(), &mut |progress| {
        last_progress = Some(progress);
      })
      .unwrap();
      let took = started.elapsed();
      let MoveOutcome::Moved(report) = outcome else {
        panic!("not moved: {outcome:?}");
      };
      let records = last_progress.map_or(0, |progress| progress.total_records);
      eprintln!(
        "MOVE {} run {run}: {:.1} s, sealed {:.1} MB → sqlcipher {:.1} MB, {records} records ({} entries, {} messages, {} left behind, {} unopened), {:.1} MB/s, {:.0} records/s",
        if is_cold { "cold" } else { "warm" },
        took.as_secs_f64(),
        megabytes(sealed_bytes),
        megabytes(file_bytes(&target)),
        report.entries,
        report.messages,
        report.derived,
        report.unopened,
        megabytes(sealed_bytes) / took.as_secs_f64(),
        records as f64 / took.as_secs_f64(),
      );
      remove_sealed_store(&sealed).unwrap();
    }
  }
  let _ = std::fs::remove_dir_all(&directory);
}

/// What each table holds, in records and plaintext bytes, and how much of it the move leaves behind.
fn print_tables(store: &SealedSqliteStore) {
  let (mut copied, mut left) = (0usize, 0usize);
  for table in Table::ALL {
    let entries = store.list(table).unwrap();
    let bytes: usize = entries.iter().map(|(key, value)| key.len() + value.len()).sum();
    if bytes > 0 {
      eprintln!(
        "MOVE seed table {}: {} entries, {:.1} MB",
        table.name(),
        entries.len(),
        megabytes(bytes as u64)
      );
    }
    if DERIVED_TABLES.contains(&table) {
      left += bytes;
    } else {
      copied += bytes;
    }
  }
  eprintln!(
    "MOVE seed entries: {:.1} MB copied, {:.1} MB left behind (rebuilt)",
    megabytes(copied as u64),
    megabytes(left as u64)
  );
}

/// Copies a database with its log, if it has one.
fn copy_database(from: &Path, to: &Path) {
  std::fs::copy(from, to).unwrap();
  let _ = std::fs::remove_file(side_file(to, "-wal"));
  if side_file(from, "-wal").exists() {
    std::fs::copy(side_file(from, "-wal"), side_file(to, "-wal")).unwrap();
  }
}

/// Drops the file from the page cache: written back first, then `DONTNEED`.
fn evict(path: &Path) {
  let file = std::fs::OpenOptions::new()
    .read(true)
    .write(true)
    .open(path)
    .unwrap();
  file.sync_all().unwrap();
  rustix::fs::fadvise(&file, 0, None, rustix::fs::Advice::DontNeed).unwrap();
}

fn side_file(path: &Path, suffix: &str) -> PathBuf {
  PathBuf::from(format!("{}{suffix}", path.display()))
}

fn file_bytes(path: &Path) -> u64 {
  std::fs::metadata(path).map_or(0, |metadata| metadata.len())
}

fn megabytes(bytes: u64) -> f64 {
  bytes as f64 / 1_000_000.0
}

fn env_number<T: std::str::FromStr>(name: &str, default: T) -> T {
  std::env::var(name)
    .ok()
    .and_then(|value| value.parse().ok())
    .unwrap_or(default)
}
