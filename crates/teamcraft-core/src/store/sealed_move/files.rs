//! The one-shot move of a sealed store ([`SealedSqliteStore`], e2ee.md §9.1) to SQLCipher
//! ([`SqlCipherStore`]), for an app that ran on the sealed store until now (docs/unread-model.md
//! §9, store plan S3: Android).
//!
//! What the store holds can't all be fetched again: the device's keys, the MLS state, the outbox
//! and the pending actions are only here. So the records are copied into a new file, checked, and
//! only then put in place; the sealed file goes once the new one has opened.
//!
//! 1. The sealed store's records are walked in ID order, a batch of [`MOVE_BATCH`] at a time, as
//!    its catalog build walks them: every entry is `put` and every message `upsert`ed into
//!    `<target>.tmp`. The catalog's own nodes and the tables the app builds again
//!    ([`DERIVED_TABLES`]: the search index, its queue, the kept sidebar counts) stay behind.
//! 2. Each batch is one transaction of the copy, together with how far the walk got and how many
//!    entries of each table and messages of each conversation it copied: a process killed at any
//!    point goes on after the last batch that committed, and nothing is copied twice or missed.
//! 3. At the end the counts are checked against the copy, the bookkeeping goes, the log is written
//!    back into the file, the file is synced and renamed to `target`.
//! 4. The caller opens `target` like any store and then removes the sealed files
//!    ([`remove_sealed_store`]); until then they stay, so a copy that fails leaves the old store as
//!    it was.
//!
//! Both files are keyed by the same database key: SQLCipher takes it as its raw key, the sealed
//! store derives its record keys from it.
//!
//! The caller can pause a move ([`MoveProgress`]'s answer): the batch under way commits what it
//! copied so far and the move returns [`SealedMoveError::Paused`], letting go of every file; the
//! next call goes on from there. iOS needs it: a suspended app holding a lock in the shared
//! container is killed (#2528), and a large move takes longer than the background time it gets.
//! Only the copying pauses; the finish (indexes, check, rename) runs to its end once begun.
//!
//! One move per store at a time: a file lock is held for the whole move, so a second open of the
//! same store (another thread whose caller gave up waiting, another process) waits and then finds
//! the store moved. The caller says where the lock lives: beside the target
//! ([`move_lock_beside`]), or, on iOS, in the app's private container, since the lock file is no
//! SQLite database and a suspended app holding it in the shared container is killed (#2528).
//!
//! Records that don't open with the key (damaged) are counted, not copied; the sealed store is then
//! set aside (`….unreadable-<ms>`) instead of deleted, so nothing that might be recovered goes.
//!
//! The sealed store's own content is never changed by a move, but opening it runs its layout steps
//! and its log purge, as any open of it did.
//!
//! Keep this module until every install has moved (store plan S8 deletes the sealed store): an
//! app that skips versions still finds its sealed store here.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::clock::{Clock as _, SystemClock};

use rusqlite::{OptionalExtension, params};
use teamcraft_crypto::local_store::{LOOKUP_ID_LEN, LookupId};
use teamcraft_proto::Id as _;

use super::sealed::{CATALOG_BATCH, OpenedRecord};
use super::{
  DatabaseKeySource, LocalStore, SealedSqliteStore, SqlCipherLimits, SqlCipherStore, StoreError, Table,
  set_database_aside, write_group,
};

/// Records read (and decrypted) at a time: as many as a catalog build decrypts per batch, a few MiB
/// on a phone.
pub const MOVE_BATCH: usize = CATALOG_BATCH;
/// The bookkeeping of a move under way, in the copy itself so it commits with each batch.
const MOVE_TABLES: &str = "
  CREATE TABLE IF NOT EXISTS sealed_move (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    after BLOB NOT NULL,
    derived INTEGER NOT NULL,
    unopened INTEGER NOT NULL
  );
  CREATE TABLE IF NOT EXISTS sealed_move_indexes (
    name TEXT PRIMARY KEY,
    sql TEXT NOT NULL
  );
  CREATE TABLE IF NOT EXISTS sealed_move_counts (
    kind INTEGER NOT NULL,
    name TEXT NOT NULL,
    count INTEGER NOT NULL,
    PRIMARY KEY (kind, name)
  );
";
/// The tables the move leaves behind: an explicit list of what the app builds again from the copied
/// records on the new store's first open. Every other table, also one added later, is copied; the
/// count check covers every copied table and counts these as walked.
pub const DERIVED_TABLES: [Table; 3] = [
  // The local search index's files: with no manifest the indexer starts over and queues every
  // conversation (`search_index.rs`, `start_over`); until it caught up, a search reads the queued
  // conversations' messages themselves, so it finds what it found before. The bulk of a store
  // after the messages, and as costly to copy as to build again.
  Table::SearchIndex,
  // What waits to be indexed: subsumed by the start-over, which queues every conversation.
  Table::SearchQueue,
  // The chat list's kept counts per conversation: a missing one is counted again from the messages
  // on the next pass (`entry_tally.rs`), and kept again then.
  Table::EntryTallies,
];
/// The copy's page cache while it is written: records come in the sealed store's ID order, which
/// is random, so each insert lands on other pages of the primary keys (the secondary indexes are
/// set aside, [`set_indexes_aside`]). With SQLite's default 2 MB every insert decrypted pages again:
/// 100,000 messages took 15 s instead of 7 s on a desktop. Taken only while it is used, and only
/// for the move.
const COPY_LIMITS: SqlCipherLimits = SqlCipherLimits {
  max_page_cache_bytes: 64 * 1024 * 1024,
};
/// Where the progress stands once every record is copied, and while the move finishes.
const COPIED_PERCENT: u8 = 90;
const FINISHING_PERCENT: u8 = 95;
/// Records copied per transaction, read in chunks of [`MOVE_BATCH`]. Each commit writes (and
/// encrypts) every page it dirtied once; records come in random order, so a commit dirties pages
/// all over the primary keys, and committing every 4,096 records wrote the same pages 8 times as
/// often: 300,000 messages took 67 s cold on a 2017 phone (OnePlus 5T).
pub const RECORDS_PER_COMMIT: usize = 32_768;
/// Commits between write-backs of the copy's log: at most about 64,000 records in it.
const COMMITS_PER_LOG_WRITE_BACK: usize = 2;
/// How long the end of a move waits for the copy's log to be written back into its file: a few
/// syncs of a phone's flash.
const LOG_WRITE_BACK_WAIT: Duration = Duration::from_secs(10);
const DROP_MOVE_TABLES: &str = "DROP TABLE IF EXISTS sealed_move; DROP TABLE IF EXISTS sealed_move_counts; DROP TABLE IF EXISTS sealed_move_indexes;";
/// The copy's tables whose secondary indexes are set aside while it is written (see
/// [`set_indexes_aside`]).
const INDEXED_TABLES: &str = "'messages', 'message_mentions'";

/// What [`move_sealed_store`] found and did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveOutcome {
  /// No sealed store: a new install, or one that never opened a store.
  NoSealedStore,
  /// The SQLCipher store is there already; a sealed one beside it is left over.
  AlreadyMoved,
  Moved(MoveReport),
  /// Tests: stopped as if the process was killed. Never leads to a new store.
  #[cfg(test)]
  Stopped,
}

/// What a move copied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MoveReport {
  pub entries: u64,
  pub messages: u64,
  /// The catalog's nodes, which the SQLCipher store doesn't need.
  pub derived: u64,
  /// Records that didn't open with the key (damaged): the sealed store couldn't read them either.
  pub unopened: u64,
}

/// How far a move is: records walked of all the sealed store holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveProgress {
  pub done_records: u64,
  pub total_records: u64,
  pub stage: MoveStage,
}

/// What a move is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStage {
  /// Copying the records.
  Copying,
  /// Every record copied: building the indexes again, checking the copy, writing back its log
  /// (about a quarter of the copying's time on a large store).
  Finishing,
}

/// Why a move stopped. The sealed store is never changed by one; a copy that was checked and
/// failed is deleted, so the next try starts over.
#[derive(Debug, thiserror::Error)]
pub enum SealedMoveError {
  #[error(transparent)]
  Store(#[from] StoreError),
  #[error("moving the local store: {0}")]
  Io(#[from] std::io::Error),
  /// The copy holds another number of records than the sealed store had: a bug, never ignored.
  #[error("the copy of the local store holds {copied} of {what}, the sealed store {expected}")]
  Mismatch {
    what: String,
    expected: u64,
    copied: u64,
  },
  /// The copy's log wasn't written back into its file in time; the next try goes on.
  #[error("the log of the local store's copy wasn't written back")]
  LogNotWrittenBack,
  /// The closed copy still had a log beside it, which the rename would leave behind.
  #[error("the copy of the local store kept a log beside it")]
  LogLeftBeside,
  /// The caller paused it: what was copied stays, the next try goes on from there.
  #[error("the move of the local store was paused")]
  Paused,
}

/// How a move walks the records; tests stop it early, as a kill would.
#[derive(Clone, Copy, Debug)]
struct MoveLimits {
  /// Records per commit ([`RECORDS_PER_COMMIT`]).
  batch: usize,
  /// Stop after this many batches, as if the process was killed then.
  #[cfg(test)]
  maybe_batches: Option<usize>,
  /// Panic inside this batch's transaction, after its first record, as a kill in the middle would.
  #[cfg(test)]
  maybe_panic_in_batch: Option<usize>,
}

/// What one count of the bookkeeping counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tally {
  /// A table's entries, by [`Table::name`].
  Table = 0,
  /// A conversation's messages, by the conversation's snowflake.
  Conversation = 1,
}

/// How far the walk got, as the copy's bookkeeping holds it.
#[derive(Debug, Default)]
struct MoveState {
  maybe_after: Option<LookupId>,
  counts: BTreeMap<(Tally, String), u64>,
  derived: u64,
  unopened: u64,
}

/// What one batch copied.
#[derive(Debug, Default)]
struct BatchTally {
  counts: BTreeMap<(Tally, String), u64>,
  derived: u64,
  unopened: u64,
}

/// Held for a whole move of the store at a target; a second mover waits for it.
struct MoveLock {
  _file: File,
}

impl MoveLock {
  /// Waits until no other move holding the lock at `lock` runs, in this process or another.
  fn acquire(lock: &Path) -> Result<Self, std::io::Error> {
    let file = OpenOptions::new()
      .create(true)
      .truncate(false)
      .write(true)
      .open(lock)?;
    file.lock()?;
    Ok(Self { _file: file })
  }
}

impl Default for MoveLimits {
  fn default() -> Self {
    Self {
      batch: RECORDS_PER_COMMIT,
      #[cfg(test)]
      maybe_batches: None,
      #[cfg(test)]
      maybe_panic_in_batch: None,
    }
  }
}

impl MoveProgress {
  /// Whole percent done, 0 to 100: copying is the first 90, finishing the rest, so the bar doesn't
  /// stand at 100 while the indexes are built.
  pub fn percent(&self) -> u8 {
    match self.stage {
      MoveStage::Finishing => FINISHING_PERCENT,
      MoveStage::Copying if self.total_records == 0 => COPIED_PERCENT,
      MoveStage::Copying => {
        let done = self.done_records.min(self.total_records) * u64::from(COPIED_PERCENT) / self.total_records;
        u8::try_from(done).unwrap_or(COPIED_PERCENT)
      },
    }
  }
}

/// Moves the sealed store at `sealed` to a SQLCipher store at `target`, both keyed by `key_source`,
/// telling `progress` after each chunk of records. Does nothing when `target` exists or there is
/// no sealed store; goes on with a move that was interrupted. The sealed files stay: remove them
/// with [`remove_sealed_store`] once `target` opened.
///
/// `progress` answering [`ControlFlow::Break`] pauses the copy ([`SealedMoveError::Paused`]).
/// `lock` is the file every move of this store locks ([`move_lock_beside`] where the store's folder
/// may hold it).
pub fn move_sealed_store(
  sealed: &Path,
  target: &Path,
  lock: &Path,
  key_source: &impl DatabaseKeySource,
  progress: &mut dyn FnMut(MoveProgress) -> ControlFlow<()>,
) -> Result<MoveOutcome, SealedMoveError> {
  move_with(sealed, target, lock, key_source, progress, MoveLimits::default())
}

/// [`move_sealed_store`] within `limits`. A file system that can't tell whether a file is there
/// fails the move: taking that for "no store" would open an empty one and lose the old.
fn move_with(
  sealed: &Path,
  target: &Path,
  lock: &Path,
  key_source: &impl DatabaseKeySource,
  progress: &mut dyn FnMut(MoveProgress) -> ControlFlow<()>,
  limits: MoveLimits,
) -> Result<MoveOutcome, SealedMoveError> {
  let _moving = MoveLock::acquire(lock)?;
  if target.try_exists()? {
    return Ok(MoveOutcome::AlreadyMoved);
  }
  let temporary = temporary_path(target);
  if !sealed.try_exists()? {
    remove_database_files(&temporary)?;
    return Ok(MoveOutcome::NoSealedStore);
  }
  let _step = crate::timing::step("sealed_move");
  let report = match copy(sealed, &temporary, key_source, progress, limits) {
    Ok(CopyEnd::Copied(report)) => report,
    // Stopped as if killed (tests): the copy stays as it is.
    #[cfg(test)]
    Ok(CopyEnd::Stopped) => return Ok(MoveOutcome::Stopped),
    Err(error) => {
      // A copy found wrong starts over next time; one only interrupted (no room, an I/O error) goes
      // on from its last batch.
      if matches!(
        error,
        SealedMoveError::Mismatch { .. } | SealedMoveError::Store(StoreError::WrongKey)
      ) {
        remove_database_files(&temporary)?;
      }
      return Err(error);
    },
  };
  place(&temporary, target)?;
  if report.unopened > 0 {
    // Damaged records the sealed store would have reported as unreadable: kept for whoever looks.
    tracing::warn!(
      unopened = report.unopened,
      "records of the local store didn't open; kept it aside"
    );
    set_database_aside(sealed, SystemClock.now_ms())?;
  }
  tracing::info!(
    entries = report.entries,
    messages = report.messages,
    derived = report.derived,
    unopened = report.unopened,
    "moved the local store to SQLCipher"
  );
  Ok(MoveOutcome::Moved(report))
}

/// The move lock of the store at `target` beside it (`<target>.move-lock`), for a folder that may
/// hold a file that isn't a database while the app is suspended (not iOS's shared container).
pub fn move_lock_beside(target: &Path) -> PathBuf {
  side_file(target, ".move-lock")
}

/// Removes the move lock at `lock` ([`MoveLock`]), once the store it guarded opened: no move of
/// it runs any more.
pub fn remove_move_lock(lock: &Path) -> Result<(), std::io::Error> {
  remove_if_present(lock)
}

/// Removes the sealed store's files (database, log, shared memory), once its SQLCipher successor
/// opened; whether there were any. Its records are ciphertext under the database key, which the new
/// store keeps using, so they are deleted, not overwritten: flash keeps old blocks anyway (e2ee.md
/// §9.2).
pub fn remove_sealed_store(sealed: &Path) -> Result<bool, std::io::Error> {
  let existed = sealed.exists();
  remove_database_files(sealed)?;
  Ok(existed)
}

/// Where a move builds the SQLCipher store before it is put at `target`.
pub fn temporary_path(target: &Path) -> PathBuf {
  let mut name = target.as_os_str().to_owned();
  name.push(".tmp");
  PathBuf::from(name)
}

/// How [`copy`] ended.
enum CopyEnd {
  Copied(MoveReport),
  #[cfg(test)]
  Stopped,
}

/// Copies every record of the sealed store at `sealed` into the copy at `temporary`, resuming one
/// begun before, and checks it. The copy is closed when this returns.
fn copy(
  sealed: &Path,
  temporary: &Path,
  key_source: &impl DatabaseKeySource,
  progress: &mut dyn FnMut(MoveProgress) -> ControlFlow<()>,
  limits: MoveLimits,
) -> Result<CopyEnd, SealedMoveError> {
  let source = SealedSqliteStore::open_to_move(sealed, key_source)?;
  let copy = open_copy(temporary, key_source)?;
  copy.write_sql(|connection| connection.execute_batch(MOVE_TABLES).map(|()| 0))?;
  set_indexes_aside(&copy)?;
  let total_records = source.record_count()?;
  let mut state = MoveState::read(&copy)?;
  if state.maybe_after.is_some() {
    tracing::info!(
      done = state.done(),
      total = total_records,
      "going on with the move of the local store"
    );
  }
  let mut is_paused = progress(MoveProgress {
    done_records: state.done(),
    total_records,
    stage: MoveStage::Copying,
  })
  .is_break();
  for batch_number in 0usize.. {
    if is_paused {
      return Err(SealedMoveError::Paused);
    }
    #[cfg(test)]
    if limits.maybe_batches == Some(batch_number) {
      return Ok(CopyEnd::Stopped);
    }
    let is_first = state.maybe_after.is_none();
    let mut maybe_cursor = state.maybe_after;
    let mut tally = BatchTally::default();
    #[cfg(test)]
    let panics = limits.maybe_panic_in_batch == Some(batch_number);
    let done_before = state.done();
    write_group(&copy, || {
      let mut read = 0;
      // Read in chunks: a commit's records never all sit in memory at once. A pause ends the batch
      // after the chunk under way: what it copied commits.
      while read < limits.batch && !is_paused {
        let chunk =
          source.opened_records_after(maybe_cursor.as_ref(), (limits.batch - read).min(MOVE_BATCH))?;
        let Some((last, _)) = chunk.last() else {
          break;
        };
        maybe_cursor = Some(*last);
        read += chunk.len();
        for (_, record) in chunk {
          tally.copy(&copy, record)?;
          #[cfg(test)]
          assert!(!panics, "killed in the middle of a batch");
        }
        is_paused = progress(MoveProgress {
          done_records: done_before + tally.done(),
          total_records,
          stage: MoveStage::Copying,
        })
        .is_break();
      }
      // Not one record opened, from the start: the key is wrong (as the catalog build decides).
      if is_first && tally.counts.is_empty() && tally.derived == 0 && tally.unopened > 0 {
        return Err(StoreError::WrongKey);
      }
      match maybe_cursor {
        Some(last) if read > 0 => tally.save(&copy, &last),
        _ => Ok(()),
      }
    })?;
    let Some(last) = maybe_cursor.filter(|_| tally.done() > 0) else {
      if is_paused {
        return Err(SealedMoveError::Paused);
      }
      break;
    };
    // The log is written back every few commits: the disk needs room for the copy, not for it
    // twice, and a write-back after every commit cost more than the commit on a large copy. Not
    // when pausing: it can take seconds, and the next try's purge does it.
    if !is_paused && batch_number % COMMITS_PER_LOG_WRITE_BACK == COMMITS_PER_LOG_WRITE_BACK - 1 {
      copy.purge_freed()?;
      copy.wait_for_purge(LOG_WRITE_BACK_WAIT);
    }
    state.add(last, tally);
    is_paused |= progress(MoveProgress {
      done_records: state.done(),
      total_records,
      stage: MoveStage::Copying,
    })
    .is_break();
  }
  // The last chance to pause: the finish runs to its end.
  if progress(MoveProgress {
    done_records: state.done(),
    total_records,
    stage: MoveStage::Finishing,
  })
  .is_break()
  {
    return Err(SealedMoveError::Paused);
  }
  restore_indexes(&copy)?;
  // The walk saw every record the sealed store holds (it doesn't change during the move), and the
  // copy holds every one it copied.
  check_count(
    "records of the sealed store walked".into(),
    total_records,
    state.done(),
  )?;
  state.verify(&copy)?;
  copy.write_sql(|connection| connection.execute_batch(DROP_MOVE_TABLES).map(|()| 0))?;
  // The store's own purge writes the log back and truncates it: a checkpoint of ours beside it
  // would find its connection busy (seen on a phone).
  copy.purge_freed()?;
  let is_written_back = copy.wait_for_purge(LOG_WRITE_BACK_WAIT);
  drop(copy);
  if !is_written_back {
    return Err(SealedMoveError::LogNotWrittenBack);
  }
  Ok(CopyEnd::Copied(state.report()))
}

/// Sets the secondary indexes of the message tables aside while the copy is written: records come
/// in the sealed store's ID order, which is random, so every insert dirtied pages all over each
/// index, and a batch took longer the larger the copy grew (300,000 messages: 0.1 s to 0.3 s per
/// batch of 4,096 on a desktop). Their definitions are kept in the copy's bookkeeping, in the same
/// transaction as the drop, so a move that resumes finds them; [`restore_indexes`] builds them
/// again in one sorted pass. The primary keys stay: every write looks rows up by them.
fn set_indexes_aside(copy: &SqlCipherStore) -> Result<(), StoreError> {
  copy.write_sql(|connection| {
    let indexes: Vec<(String, String)> = connection
      .prepare(&format!(
        "SELECT name, sql FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL AND tbl_name IN ({INDEXED_TABLES})"
      ))?
      .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
      .collect::<Result<_, _>>()?;
    let mut written = 0;
    for (name, sql) in indexes {
      written += connection.execute(
        "INSERT INTO sealed_move_indexes (name, sql) VALUES (?1, ?2) ON CONFLICT (name) DO NOTHING",
        params![name, sql],
      )?;
      connection.execute_batch(&format!("DROP INDEX \"{}\";", name.replace('"', "\"\"")))?;
    }
    Ok(written)
  })
}

/// Builds the indexes [`set_indexes_aside`] set aside again, from their kept definitions.
fn restore_indexes(copy: &SqlCipherStore) -> Result<(), StoreError> {
  copy.write_sql(|connection| {
    let definitions: Vec<String> = connection
      .prepare("SELECT sql FROM sealed_move_indexes ORDER BY name")?
      .query_map([], |row| row.get(0))?
      .collect::<Result<_, _>>()?;
    for sql in &definitions {
      connection.execute_batch(sql)?;
    }
    connection.execute("DELETE FROM sealed_move_indexes", [])
  })
}

/// The copy at `temporary`, created or as an interrupted move left it. One that doesn't open (its
/// creation was cut short) is started over.
fn open_copy(
  temporary: &Path,
  key_source: &impl DatabaseKeySource,
) -> Result<SqlCipherStore, SealedMoveError> {
  match SqlCipherStore::open_with_limits(temporary, key_source, COPY_LIMITS) {
    Ok(copy) => Ok(copy),
    Err(error) if error.is_unreadable() => {
      tracing::warn!(%error, "the unfinished copy of the local store doesn't open; starting it over");
      remove_database_files(temporary)?;
      Ok(SqlCipherStore::open_with_limits(
        temporary,
        key_source,
        COPY_LIMITS,
      )?)
    },
    Err(error) => Err(error.into()),
  }
}

/// Puts the closed, complete copy at `target`: its log must be empty (written back into the file),
/// the file synced, then renamed, and the rename synced in the folder.
fn place(temporary: &Path, target: &Path) -> Result<(), SealedMoveError> {
  let log = side_file(temporary, "-wal");
  if log.metadata().is_ok_and(|metadata| metadata.len() > 0) {
    return Err(SealedMoveError::LogLeftBeside);
  }
  for side in ["-wal", "-shm"] {
    remove_if_present(&side_file(temporary, side))?;
  }
  File::open(temporary)?.sync_all()?;
  std::fs::rename(temporary, target)?;
  if let Some(folder) = target.parent() {
    sync_folder(folder)?;
  }
  Ok(())
}

/// Makes a rename in `folder` durable. Not every platform opens a folder as a file (Windows); there
/// the rename is as durable as the file system makes it.
fn sync_folder(folder: &Path) -> Result<(), std::io::Error> {
  match OpenOptions::new().read(true).open(folder) {
    Ok(directory) => directory.sync_all().or_else(|error| {
      // Some file systems refuse to sync a folder; the rename stands.
      tracing::debug!(%error, "could not sync the folder of the local store");
      Ok(())
    }),
    Err(error) => {
      tracing::debug!(%error, "could not open the folder of the local store to sync it");
      Ok(())
    },
  }
}

/// Deletes a SQLite database and its log and shared memory; missing files are fine.
fn remove_database_files(path: &Path) -> Result<(), std::io::Error> {
  // The log first: a database must never find another one's log under its name.
  for side in ["-wal", "-shm"] {
    remove_if_present(&side_file(path, side))?;
  }
  remove_if_present(path)
}

fn remove_if_present(path: &Path) -> Result<(), std::io::Error> {
  match std::fs::remove_file(path) {
    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
    _ => Ok(()),
  }
}

/// SQLite's file beside the database at `path`: its log (`-wal`) or shared memory (`-shm`).
fn side_file(path: &Path, suffix: &str) -> PathBuf {
  let mut name = path.as_os_str().to_owned();
  name.push(suffix);
  PathBuf::from(name)
}

impl MoveState {
  /// The bookkeeping of the copy; empty for a new one.
  fn read(copy: &SqlCipherStore) -> Result<Self, StoreError> {
    copy.read_sql(|connection| {
      let maybe_head: Option<(Vec<u8>, i64, i64)> = connection
        .query_row(
          "SELECT after, derived, unopened FROM sealed_move WHERE id = 0",
          [],
          |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
      let Some((after, derived, unopened)) = maybe_head else {
        return Ok(Self::default());
      };
      let mut statement = connection.prepare("SELECT kind, name, count FROM sealed_move_counts")?;
      let counts = statement
        .query_map([], |row| {
          let kind = if row.get::<_, i64>(0)? == Tally::Table as i64 {
            Tally::Table
          } else {
            Tally::Conversation
          };
          Ok(((kind, row.get::<_, String>(1)?), count_of(row.get(2)?)))
        })?
        .collect::<Result<BTreeMap<_, _>, _>>()?;
      // A cursor that isn't a lookup ID can't come from here; starting over is safe (copying is
      // idempotent) and the check at the end still counts.
      let maybe_after = <[u8; LOOKUP_ID_LEN]>::try_from(after.as_slice())
        .ok()
        .map(LookupId);
      Ok(Self {
        maybe_after,
        counts: if maybe_after.is_some() {
          counts
        } else {
          BTreeMap::new()
        },
        derived: count_of(derived),
        unopened: count_of(unopened),
      })
    })
  }

  fn add(&mut self, last: LookupId, tally: BatchTally) {
    self.maybe_after = Some(last);
    for (name, count) in tally.counts {
      *self.counts.entry(name).or_default() += count;
    }
    self.derived += tally.derived;
    self.unopened += tally.unopened;
  }

  fn done(&self) -> u64 {
    self.counts.values().sum::<u64>() + self.derived + self.unopened
  }

  fn report(&self) -> MoveReport {
    let sum_of = |kind: Tally| -> u64 {
      self
        .counts
        .iter()
        .filter(|((counted, _), _)| *counted == kind)
        .map(|(_, count)| count)
        .sum()
    };
    MoveReport {
      entries: sum_of(Tally::Table),
      messages: sum_of(Tally::Conversation),
      derived: self.derived,
      unopened: self.unopened,
    }
  }

  /// Every table and conversation of the copy holds as many rows as were copied into it, and no
  /// other rows are there.
  fn verify(&self, copy: &SqlCipherStore) -> Result<(), SealedMoveError> {
    for ((kind, name), expected) in &self.counts {
      let copied = copy.read_sql(|connection| match kind {
        Tally::Table => {
          connection.query_row("SELECT count(*) FROM kv WHERE tbl = ?1", params![name], |row| {
            row.get::<_, i64>(0)
          })
        },
        Tally::Conversation => connection.query_row(
          "SELECT count(*) FROM messages WHERE conversation_id = ?1",
          params![name.parse::<i64>().unwrap_or(-1)],
          |row| row.get::<_, i64>(0),
        ),
      })?;
      check_count(
        match kind {
          Tally::Table => format!("table {name}"),
          Tally::Conversation => format!("conversation {name}"),
        },
        *expected,
        count_of(copied),
      )?;
    }
    let report = self.report();
    let (entries, messages) = copy.read_sql(|connection| {
      Ok((
        connection.query_row("SELECT count(*) FROM kv", [], |row| row.get::<_, i64>(0))?,
        connection.query_row("SELECT count(*) FROM messages", [], |row| row.get::<_, i64>(0))?,
      ))
    })?;
    check_count("all entries".into(), report.entries, count_of(entries))?;
    check_count("all messages".into(), report.messages, count_of(messages))
  }
}

impl BatchTally {
  /// Records the batch walked so far.
  fn done(&self) -> u64 {
    self.counts.values().sum::<u64>() + self.derived + self.unopened
  }

  /// Copies one record into `copy`, counting it.
  fn copy(&mut self, copy: &SqlCipherStore, record: OpenedRecord) -> Result<(), StoreError> {
    match record {
      OpenedRecord::Entry { table, key, value } => match Table::from_name(&table) {
        Some(known) if !DERIVED_TABLES.contains(&known) => {
          copy.put(known, &key, &value)?;
          *self.counts.entry((Tally::Table, table)).or_default() += 1;
        },
        // Rebuilt after the move, or the catalog's nodes (unknown to SQLCipher).
        Some(_) | None => self.derived += 1,
      },
      OpenedRecord::Message(message) => {
        copy.upsert_message(&message)?;
        let conversation = message.conversation_id.snowflake().get().to_string();
        *self
          .counts
          .entry((Tally::Conversation, conversation))
          .or_default() += 1;
      },
      OpenedRecord::Unopened => self.unopened += 1,
    }
    Ok(())
  }

  /// Notes in the copy's bookkeeping that the batch up to `last` is copied, in the batch's group.
  fn save(&self, copy: &SqlCipherStore, last: &LookupId) -> Result<(), StoreError> {
    copy.write_sql(|connection| {
      let mut written = connection.execute(
        "INSERT INTO sealed_move (id, after, derived, unopened) VALUES (0, ?1, ?2, ?3)
         ON CONFLICT (id) DO UPDATE SET
           after = excluded.after,
           derived = derived + excluded.derived,
           unopened = unopened + excluded.unopened",
        params![
          last.0.as_slice(),
          sql_count(self.derived),
          sql_count(self.unopened)
        ],
      )?;
      let mut statement = connection.prepare_cached(
        "INSERT INTO sealed_move_counts (kind, name, count) VALUES (?1, ?2, ?3)
         ON CONFLICT (kind, name) DO UPDATE SET count = count + excluded.count",
      )?;
      for ((kind, name), count) in &self.counts {
        written += statement.execute(params![*kind as i64, name, sql_count(*count)])?;
      }
      Ok(written)
    })
  }
}

fn check_count(what: String, expected: u64, copied: u64) -> Result<(), SealedMoveError> {
  if expected == copied {
    Ok(())
  } else {
    Err(SealedMoveError::Mismatch {
      what,
      expected,
      copied,
    })
  }
}

fn count_of(count: i64) -> u64 {
  u64::try_from(count).unwrap_or(0)
}

fn sql_count(count: u64) -> i64 {
  i64::try_from(count).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
  use teamcraft_crypto::secret::SymmetricKey;
  use teamcraft_proto::{ClientMessageId, ConversationId, MessageId, Snowflake, UserId};

  use super::super::fixtures;
  use super::super::{MessageContent, MessageFilter, StaticKeySource, StoredMessage};
  use super::*;

  const KEY: [u8; 32] = [3; 32];
  /// Conversations of the store [`fill`] writes, and messages in each.
  const CONVERSATIONS: [i64; 3] = [11, 12, 13];
  const MESSAGES_EACH: u8 = 20;
  /// Few records per batch, so a small store takes many batches.
  const SMALL_BATCH: usize = 7;

  #[test]
  fn every_table_and_every_message_moves() {
    let place = Place::new("all");
    fill(&place);
    let mut seen = Vec::new();

    let outcome = move_sealed_store(
      &place.sealed,
      &place.target,
      &move_lock_beside(&place.target),
      &key(),
      &mut |progress| {
        seen.push(progress);
        ControlFlow::Continue(())
      },
    )
    .unwrap();

    let MoveOutcome::Moved(report) = outcome else {
      panic!("not moved: {outcome:?}");
    };
    assert_eq!(report.entries, (Table::ALL.len() - DERIVED_TABLES.len()) as u64);
    assert_eq!(
      report.messages,
      CONVERSATIONS.len() as u64 * u64::from(MESSAGES_EACH)
    );
    assert_eq!(report.unopened, 0);
    assert!(report.derived > 0, "the catalog's nodes stay behind");
    let percents: Vec<u8> = seen.iter().map(MoveProgress::percent).collect();
    assert!(percents.windows(2).all(|pair| pair[0] <= pair[1]), "{percents:?}");
    assert!(percents.contains(&COPIED_PERCENT), "{percents:?}");
    assert_eq!(
      seen.last().map(|progress| progress.stage),
      Some(MoveStage::Finishing)
    );
    assert_eq!(percents.last(), Some(&FINISHING_PERCENT));
    assert!(!temporary_path(&place.target).exists());
    assert!(
      place.sealed.exists(),
      "kept until the caller opened the new store"
    );
    assert_same(&place);
  }

  #[test]
  fn every_released_sealed_database_moves() {
    for fixture in fixtures::fixture_files() {
      let name = fixture.file_name().unwrap().to_string_lossy().into_owned();
      if !name.ends_with("-sealed.db") {
        continue;
      }
      let directory = fixtures::scratch_dir();
      let sealed = directory.join(&name);
      std::fs::copy(&fixture, &sealed).unwrap();
      let target = directory.join("moved.db");

      let outcome = move_sealed_store(
        &sealed,
        &target,
        &move_lock_beside(&target),
        &fixtures::key(),
        &mut |_| ControlFlow::Continue(()),
      )
      .unwrap();

      assert!(matches!(outcome, MoveOutcome::Moved(_)), "{name}: {outcome:?}");
      fixtures::check(&SqlCipherStore::open(&target, &fixtures::key()).unwrap(), &name);
      let _ = std::fs::remove_dir_all(directory);
    }
  }

  #[test]
  fn a_second_open_moves_nothing() {
    let place = Place::new("twice");
    fill(&place);
    move_sealed_store(
      &place.sealed,
      &place.target,
      &move_lock_beside(&place.target),
      &key(),
      &mut |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let mut was_told = false;

    let again = move_sealed_store(
      &place.sealed,
      &place.target,
      &move_lock_beside(&place.target),
      &key(),
      &mut |_| {
        was_told = true;
        ControlFlow::Continue(())
      },
    )
    .unwrap();
    assert!(remove_sealed_store(&place.sealed).unwrap());
    let after_removal = move_sealed_store(
      &place.sealed,
      &place.target,
      &move_lock_beside(&place.target),
      &key(),
      &mut |_| {
        was_told = true;
        ControlFlow::Continue(())
      },
    )
    .unwrap();

    assert_eq!(again, MoveOutcome::AlreadyMoved);
    assert_eq!(after_removal, MoveOutcome::AlreadyMoved);
    assert!(!was_told);
    assert!(!place.sealed.exists());
    assert!(!remove_sealed_store(&place.sealed).unwrap());
  }

  #[test]
  fn two_moves_at_once_move_once() {
    let place = Place::new("concurrent");
    fill(&place);

    let outcomes: Vec<MoveOutcome> = std::thread::scope(|scope| {
      let movers: Vec<_> = (0..2)
        .map(|_| {
          scope.spawn(|| {
            move_sealed_store(
              &place.sealed,
              &place.target,
              &move_lock_beside(&place.target),
              &key(),
              &mut |_| ControlFlow::Continue(()),
            )
            .unwrap()
          })
        })
        .collect();
      movers.into_iter().map(|mover| mover.join().unwrap()).collect()
    });

    assert_eq!(
      outcomes
        .iter()
        .filter(|outcome| matches!(outcome, MoveOutcome::Moved(_)))
        .count(),
      1,
      "{outcomes:?}"
    );
    assert!(outcomes.contains(&MoveOutcome::AlreadyMoved), "{outcomes:?}");
    assert_same(&place);
  }

  #[test]
  fn damaged_records_keep_the_sealed_store_aside() {
    let place = Place::new("damaged");
    fill(&place);
    damage_one_record(&place.sealed);

    let outcome = move_sealed_store(
      &place.sealed,
      &place.target,
      &move_lock_beside(&place.target),
      &key(),
      &mut |_| ControlFlow::Continue(()),
    )
    .unwrap();

    let MoveOutcome::Moved(report) = outcome else {
      panic!("not moved: {outcome:?}");
    };
    assert_eq!(report.unopened, 1);
    assert!(!place.sealed.exists(), "set aside, not left for deletion");
    let kept: Vec<_> = std::fs::read_dir(&place.directory)
      .unwrap()
      .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
      .filter(|name| name.starts_with("alice.teamcraft.db.unreadable-"))
      .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(!remove_sealed_store(&place.sealed).unwrap());
  }

  #[test]
  fn the_search_index_starts_over_on_the_moved_store() {
    let place = Place::new("search");
    fill(&place);
    move_sealed_store(
      &place.sealed,
      &place.target,
      &move_lock_beside(&place.target),
      &key(),
      &mut |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let moved = SqlCipherStore::open(&place.target, &key()).unwrap();
    // The conversations the indexer queues are the listed ones.
    for conversation in CONVERSATIONS {
      moved
        .put(
          Table::Conversations,
          &id::<ConversationId>(conversation).to_string(),
          b"{}",
        )
        .unwrap();
    }

    crate::search_index::SearchIndexer::new().step(&moved, 0).unwrap();

    let queued: Vec<String> = moved
      .list(Table::SearchQueue)
      .unwrap()
      .into_iter()
      .map(|(key, _)| key)
      .collect();
    assert_eq!(queued.len(), CONVERSATIONS.len(), "{queued:?}");
    assert!(moved.get(Table::SearchIndex, "manifest").unwrap().is_some());
  }

  #[test]
  fn a_new_install_has_nothing_to_move() {
    let place = Place::new("new");

    let outcome = move_sealed_store(
      &place.sealed,
      &place.target,
      &move_lock_beside(&place.target),
      &key(),
      &mut |_| ControlFlow::Continue(()),
    )
    .unwrap();

    assert_eq!(outcome, MoveOutcome::NoSealedStore);
    assert!(!place.target.exists());
  }

  #[test]
  fn a_wrong_key_keeps_the_sealed_store_and_leaves_no_copy() {
    let place = Place::new("wrong-key");
    fill(&place);
    let before = std::fs::read(&place.sealed).unwrap();
    let wrong = StaticKeySource::new(SymmetricKey::from_bytes([4; 32]));

    let refused = move_sealed_store(
      &place.sealed,
      &place.target,
      &move_lock_beside(&place.target),
      &wrong,
      &mut |_| ControlFlow::Continue(()),
    );

    assert!(
      matches!(refused, Err(SealedMoveError::Store(StoreError::WrongKey))),
      "{refused:?}"
    );
    assert!(!place.target.exists());
    assert!(!temporary_path(&place.target).exists());
    assert_eq!(std::fs::read(&place.sealed).unwrap(), before);
  }

  mod resume {
    use super::*;

    #[test]
    fn a_move_killed_between_batches_goes_on_where_it_stopped() {
      for stop_after in [0, 1, 5, 9] {
        let place = Place::new(&format!("between-{stop_after}"));
        fill(&place);
        let stopped = limited(stop_after, None);

        let outcome = move_with(
          &place.sealed,
          &place.target,
          &move_lock_beside(&place.target),
          &key(),
          &mut |_| ControlFlow::Continue(()),
          stopped,
        )
        .unwrap();
        assert_eq!(outcome, MoveOutcome::Stopped, "stopped after {stop_after}");
        assert!(!place.target.exists());
        let mut first_progress = None;
        let resumed = move_with(
          &place.sealed,
          &place.target,
          &move_lock_beside(&place.target),
          &key(),
          &mut |progress| {
            first_progress.get_or_insert(progress);
            ControlFlow::Continue(())
          },
          limited_batch(),
        )
        .unwrap();

        assert!(matches!(resumed, MoveOutcome::Moved(_)), "{resumed:?}");
        let resumed_at = first_progress.unwrap().done_records;
        assert_eq!(
          resumed_at,
          (stop_after * SMALL_BATCH) as u64,
          "stopped after {stop_after}"
        );
        assert_same(&place);
      }
    }

    #[test]
    fn a_move_killed_inside_a_batch_loses_that_batch_only() {
      for kill_in in [0, 3] {
        let place = Place::new(&format!("inside-{kill_in}"));
        fill(&place);

        let killed = std::panic::catch_unwind(|| {
          move_with(
            &place.sealed,
            &place.target,
            &move_lock_beside(&place.target),
            &key(),
            &mut |_| ControlFlow::Continue(()),
            limited(usize::MAX, Some(kill_in)),
          )
        });
        assert!(killed.is_err());
        let mut first_progress = None;
        let resumed = move_with(
          &place.sealed,
          &place.target,
          &move_lock_beside(&place.target),
          &key(),
          &mut |progress| {
            first_progress.get_or_insert(progress);
            ControlFlow::Continue(())
          },
          limited_batch(),
        )
        .unwrap();

        assert!(matches!(resumed, MoveOutcome::Moved(_)), "{resumed:?}");
        assert_eq!(
          first_progress.unwrap().done_records,
          (kill_in * SMALL_BATCH) as u64
        );
        assert_same(&place);
      }
    }

    #[test]
    fn a_move_killed_before_the_rename_copies_again_and_finishes() {
      let place = Place::new("before-rename");
      fill(&place);
      // The copy as a kill after the check left it: complete, its bookkeeping gone, not renamed.
      let copied = copy(
        &place.sealed,
        &temporary_path(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
        limited_batch(),
      )
      .unwrap();
      assert!(matches!(copied, CopyEnd::Copied(_)));

      let resumed = move_sealed_store(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
      )
      .unwrap();

      assert!(matches!(resumed, MoveOutcome::Moved(_)), "{resumed:?}");
      assert_same(&place);
    }

    #[test]
    fn a_copy_that_fails_its_check_is_dropped_and_the_sealed_store_kept() {
      let place = Place::new("mismatch");
      fill(&place);
      let before = std::fs::read(&place.sealed).unwrap();
      move_with(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
        limited(3, None),
      )
      .unwrap();
      // A row of the copy goes missing behind the move's back.
      let copy = SqlCipherStore::open(&temporary_path(&place.target), &key()).unwrap();
      let (table, (copied_key, _)) = Table::ALL
        .into_iter()
        .find_map(|table| {
          copy
            .list(table)
            .unwrap()
            .into_iter()
            .next()
            .map(|entry| (table, entry))
        })
        .expect("the first batches copied an entry");
      copy.delete(table, &copied_key).unwrap();
      drop(copy);

      let refused = move_with(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
        limited_batch(),
      );

      assert!(
        matches!(refused, Err(SealedMoveError::Mismatch { .. })),
        "{refused:?}"
      );
      assert!(!place.target.exists());
      assert!(!temporary_path(&place.target).exists());
      assert_eq!(std::fs::read(&place.sealed).unwrap(), before);
      // The next open starts over and succeeds.
      let again = move_sealed_store(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
      )
      .unwrap();
      assert!(matches!(again, MoveOutcome::Moved(_)), "{again:?}");
      assert_same(&place);
    }

    #[test]
    fn a_paused_move_keeps_what_it_copied_and_goes_on_from_there() {
      let place = Place::new("paused");
      fill(&place);
      let mut chunks = 0;

      let paused = move_with(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |progress| {
          if progress.done_records > 0 {
            chunks += 1;
          }
          if chunks == 3 {
            ControlFlow::Break(())
          } else {
            ControlFlow::Continue(())
          }
        },
        limited_batch(),
      );

      assert!(matches!(paused, Err(SealedMoveError::Paused)), "{paused:?}");
      assert!(!place.target.exists());
      assert!(temporary_path(&place.target).exists(), "the copy stays");
      let mut first_progress = None;
      let resumed = move_with(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |progress| {
          first_progress.get_or_insert(progress);
          ControlFlow::Continue(())
        },
        limited_batch(),
      )
      .unwrap();
      assert!(matches!(resumed, MoveOutcome::Moved(_)), "{resumed:?}");
      assert!(
        first_progress.unwrap().done_records > 0,
        "the chunks before the pause were kept"
      );
      assert_same(&place);
    }

    #[test]
    fn a_move_paused_before_it_began_copies_nothing() {
      let place = Place::new("paused-at-once");
      fill(&place);
      let before = std::fs::read(&place.sealed).unwrap();

      let paused = move_sealed_store(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Break(()),
      );

      assert!(matches!(paused, Err(SealedMoveError::Paused)), "{paused:?}");
      assert!(!place.target.exists());
      assert_eq!(std::fs::read(&place.sealed).unwrap(), before);
      let resumed = move_sealed_store(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
      )
      .unwrap();
      assert!(matches!(resumed, MoveOutcome::Moved(_)), "{resumed:?}");
      assert_same(&place);
    }

    #[test]
    fn a_pause_asked_at_the_finish_leaves_it_for_the_next_try() {
      let place = Place::new("paused-at-finish");
      fill(&place);

      let paused = move_sealed_store(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |progress| {
          if progress.stage == MoveStage::Finishing {
            ControlFlow::Break(())
          } else {
            ControlFlow::Continue(())
          }
        },
      );

      assert!(matches!(paused, Err(SealedMoveError::Paused)), "{paused:?}");
      assert!(!place.target.exists());
      let resumed = move_sealed_store(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
      )
      .unwrap();
      assert!(matches!(resumed, MoveOutcome::Moved(_)), "{resumed:?}");
      assert_same(&place);
    }

    fn limited_batch() -> MoveLimits {
      limited(usize::MAX, None)
    }

    fn limited(batches: usize, maybe_panic_in_batch: Option<usize>) -> MoveLimits {
      MoveLimits {
        batch: SMALL_BATCH,
        maybe_batches: (batches != usize::MAX).then_some(batches),
        maybe_panic_in_batch,
      }
    }
  }

  /// A sealed store and where its move goes, in a folder of its own.
  struct Place {
    directory: PathBuf,
    sealed: PathBuf,
    target: PathBuf,
  }

  impl Place {
    fn new(name: &str) -> Self {
      let directory = fixtures::scratch_dir().join(name);
      std::fs::create_dir_all(&directory).unwrap();
      Self {
        sealed: directory.join("alice.teamcraft.db"),
        target: directory.join("alice.sqlcipher.db"),
        directory,
      }
    }
  }

  impl Drop for Place {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.directory);
    }
  }

  /// One entry in every table (the MLS state, the outbox and the pending actions among them), and
  /// messages in a few conversations, a thread reply and a hidden one among them.
  fn fill(place: &Place) {
    let store = SealedSqliteStore::open(&place.sealed, &key()).unwrap();
    write_group(&store, || -> Result<(), StoreError> {
      for (index, table) in Table::ALL.into_iter().enumerate() {
        store.put(
          table,
          &format!("key-{index}"),
          format!("value of {}", table.name()).as_bytes(),
        )?;
      }
      for conversation in CONVERSATIONS {
        for client in 0..MESSAGES_EACH {
          store.upsert_message(&message(conversation, client))?;
        }
      }
      Ok(())
    })
    .unwrap();
  }

  /// Flips a byte of one record's ciphertext, as a damaged disk would.
  fn damage_one_record(sealed: &Path) {
    let connection = rusqlite::Connection::open(sealed).unwrap();
    let (id, mut value): (Vec<u8>, Vec<u8>) = connection
      .query_row(
        "SELECT id, value FROM sealed_records ORDER BY id LIMIT 1 OFFSET 5",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
      )
      .unwrap();
    let middle = value.len() / 2;
    value[middle] ^= 0xff;
    connection
      .execute(
        "UPDATE sealed_records SET value = ?1 WHERE id = ?2",
        params![value, id],
      )
      .unwrap();
  }

  /// The moved store holds exactly what the sealed one does, but for the tables built again.
  fn assert_same(place: &Place) {
    let sealed = SealedSqliteStore::open(&place.sealed, &key()).unwrap();
    let moved = SqlCipherStore::open(&place.target, &key()).unwrap();
    for table in Table::ALL {
      let expected = if DERIVED_TABLES.contains(&table) {
        Vec::new()
      } else {
        sealed.list(table).unwrap()
      };
      assert_eq!(moved.list(table).unwrap(), expected, "{}", table.name());
    }
    for conversation in CONVERSATIONS {
      let conversation: ConversationId = id(conversation);
      assert_eq!(
        moved.messages(conversation, MessageFilter::All).unwrap(),
        sealed.messages(conversation, MessageFilter::All).unwrap(),
        "{conversation}"
      );
      assert_eq!(
        moved.feed_len(conversation).unwrap(),
        sealed.feed_len(conversation).unwrap(),
        "{conversation}"
      );
    }
  }

  fn message(conversation: i64, client: u8) -> StoredMessage {
    StoredMessage {
      conversation_id: id(conversation),
      client_message_id: ClientMessageId::from_bytes([client; 16]),
      // The last one waits in the outbox.
      maybe_server_id: (client + 1 < MESSAGES_EACH).then(|| id::<MessageId>(1_000 + i64::from(client))),
      sender_user_id: id::<UserId>(5),
      maybe_thread_id: (client == 4).then(|| id(1_003)),
      sent_at_ms: 1_700_000_000_000 + i64::from(client),
      content: MessageContent::text(format!("message {client} of {conversation}"), Vec::new()),
      is_edited: false,
      edits: Vec::new(),
      maybe_edit_id: None,
      is_pinned: client == 2,
      maybe_verified_commit: None,
      maybe_server_change: None,
      maybe_unreadable: None,
    }
  }

  fn key() -> StaticKeySource {
    StaticKeySource::new(SymmetricKey::from_bytes(KEY))
  }

  fn id<T: teamcraft_proto::Id>(raw: i64) -> T {
    T::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
