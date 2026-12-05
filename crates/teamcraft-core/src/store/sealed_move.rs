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
//!    `<target>.tmp`. The catalog's own nodes are derived and stay behind.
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
//! One move per store at a time: a file lock beside the target (`<target>.move-lock`) is held for
//! the whole move, so a second open of the same store (another thread whose caller gave up waiting,
//! another process) waits and then finds the store moved.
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
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::clock::{Clock as _, SystemClock};

use rusqlite::{OptionalExtension, params};
use teamcraft_crypto::local_store::{LOOKUP_ID_LEN, LookupId};
use teamcraft_proto::Id as _;

use super::sealed::{CATALOG_BATCH, OpenedRecord};
use super::{
  DatabaseKeySource, LocalStore, SealedSqliteStore, SqlCipherStore, StoreError, Table, set_database_aside,
  write_group,
};

/// Records copied per transaction: as many as a catalog build decrypts per batch, a few MiB on a
/// phone.
pub const MOVE_BATCH: usize = CATALOG_BATCH;
/// The bookkeeping of a move under way, in the copy itself so it commits with each batch.
const MOVE_TABLES: &str = "
  CREATE TABLE IF NOT EXISTS sealed_move (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    after BLOB NOT NULL,
    derived INTEGER NOT NULL,
    unopened INTEGER NOT NULL
  );
  CREATE TABLE IF NOT EXISTS sealed_move_counts (
    kind INTEGER NOT NULL,
    name TEXT NOT NULL,
    count INTEGER NOT NULL,
    PRIMARY KEY (kind, name)
  );
";
/// How long the end of a move waits for the copy's log to be written back into its file: a few
/// syncs of a phone's flash.
const LOG_WRITE_BACK_WAIT: Duration = Duration::from_secs(10);
const DROP_MOVE_TABLES: &str = "DROP TABLE IF EXISTS sealed_move; DROP TABLE IF EXISTS sealed_move_counts;";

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
}

/// How a move walks the records; tests stop it early, as a kill would.
#[derive(Clone, Copy, Debug)]
struct MoveLimits {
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
  /// Waits until no other move of the store at `target` runs, in this process or another.
  fn acquire(target: &Path) -> Result<Self, std::io::Error> {
    let file = OpenOptions::new()
      .create(true)
      .truncate(false)
      .write(true)
      .open(side_file(target, ".move-lock"))?;
    file.lock()?;
    Ok(Self { _file: file })
  }
}

impl Default for MoveLimits {
  fn default() -> Self {
    Self {
      batch: MOVE_BATCH,
      #[cfg(test)]
      maybe_batches: None,
      #[cfg(test)]
      maybe_panic_in_batch: None,
    }
  }
}

impl MoveProgress {
  /// Whole percent done, 0 to 100.
  pub fn percent(&self) -> u8 {
    if self.total_records == 0 {
      return 100;
    }
    let percent = self.done_records.min(self.total_records) * 100 / self.total_records;
    u8::try_from(percent).unwrap_or(100)
  }
}

/// Moves the sealed store at `sealed` to a SQLCipher store at `target`, both keyed by `key_source`,
/// telling `progress` after each batch. Does nothing when `target` exists or there is no sealed
/// store; goes on with a move that was interrupted. The sealed files stay: remove them with
/// [`remove_sealed_store`] once `target` opened.
pub fn move_sealed_store(
  sealed: &Path,
  target: &Path,
  key_source: &impl DatabaseKeySource,
  progress: &mut dyn FnMut(MoveProgress),
) -> Result<MoveOutcome, SealedMoveError> {
  move_with(sealed, target, key_source, progress, MoveLimits::default())
}

/// [`move_sealed_store`] within `limits`. A file system that can't tell whether a file is there
/// fails the move: taking that for "no store" would open an empty one and lose the old.
fn move_with(
  sealed: &Path,
  target: &Path,
  key_source: &impl DatabaseKeySource,
  progress: &mut dyn FnMut(MoveProgress),
  limits: MoveLimits,
) -> Result<MoveOutcome, SealedMoveError> {
  let _moving = MoveLock::acquire(target)?;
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
  progress: &mut dyn FnMut(MoveProgress),
  limits: MoveLimits,
) -> Result<CopyEnd, SealedMoveError> {
  let source = SealedSqliteStore::open_to_move(sealed, key_source)?;
  let copy = open_copy(temporary, key_source)?;
  copy.write_sql(|connection| connection.execute_batch(MOVE_TABLES).map(|()| 0))?;
  let total_records = source.record_count()?;
  let mut state = MoveState::read(&copy)?;
  if state.maybe_after.is_some() {
    tracing::info!(
      done = state.done(),
      total = total_records,
      "going on with the move of the local store"
    );
  }
  progress(MoveProgress {
    done_records: state.done(),
    total_records,
  });
  for batch_number in 0usize.. {
    // Only tests stop or kill a move at a batch.
    #[cfg(not(test))]
    let _ = batch_number;
    #[cfg(test)]
    if limits.maybe_batches == Some(batch_number) {
      return Ok(CopyEnd::Stopped);
    }
    let batch = source.opened_records_after(state.maybe_after.as_ref(), limits.batch)?;
    let Some((last, _)) = batch.last() else {
      break;
    };
    let last = *last;
    let is_first = state.maybe_after.is_none();
    let mut tally = BatchTally::default();
    #[cfg(test)]
    let panics = limits.maybe_panic_in_batch == Some(batch_number);
    write_group(&copy, || {
      for (_, record) in batch {
        tally.copy(&copy, record)?;
        #[cfg(test)]
        assert!(!panics, "killed in the middle of a batch");
      }
      // Not one record opened, from the start: the key is wrong (as the catalog build decides).
      if is_first && tally.counts.is_empty() && tally.derived == 0 && tally.unopened > 0 {
        return Err(StoreError::WrongKey);
      }
      tally.save(&copy, &last)
    })?;
    state.add(last, tally);
    progress(MoveProgress {
      done_records: state.done(),
      total_records,
    });
  }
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

/// The copy at `temporary`, created or as an interrupted move left it. One that doesn't open (its
/// creation was cut short) is started over.
fn open_copy(
  temporary: &Path,
  key_source: &impl DatabaseKeySource,
) -> Result<SqlCipherStore, SealedMoveError> {
  match SqlCipherStore::open(temporary, key_source) {
    Ok(copy) => Ok(copy),
    Err(error) if error.is_unreadable() => {
      tracing::warn!(%error, "the unfinished copy of the local store doesn't open; starting it over");
      remove_database_files(temporary)?;
      Ok(SqlCipherStore::open(temporary, key_source)?)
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
  /// Copies one record into `copy`, counting it.
  fn copy(&mut self, copy: &SqlCipherStore, record: OpenedRecord) -> Result<(), StoreError> {
    match record {
      OpenedRecord::Entry { table, key, value } => match Table::from_name(&table) {
        Some(known) => {
          copy.put(known, &key, &value)?;
          *self.counts.entry((Tally::Table, table)).or_default() += 1;
        },
        // The catalog's nodes: derived, and unknown to SQLCipher.
        None => self.derived += 1,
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

    let outcome = move_sealed_store(&place.sealed, &place.target, &key(), &mut |progress| {
      seen.push(progress);
    })
    .unwrap();

    let MoveOutcome::Moved(report) = outcome else {
      panic!("not moved: {outcome:?}");
    };
    assert_eq!(report.entries, Table::ALL.len() as u64);
    assert_eq!(
      report.messages,
      CONVERSATIONS.len() as u64 * u64::from(MESSAGES_EACH)
    );
    assert_eq!(report.unopened, 0);
    assert!(report.derived > 0, "the catalog's nodes stay behind");
    assert_eq!(seen.last().map(MoveProgress::percent), Some(100));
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

      let outcome = move_sealed_store(&sealed, &target, &fixtures::key(), &mut |_| {}).unwrap();

      assert!(matches!(outcome, MoveOutcome::Moved(_)), "{name}: {outcome:?}");
      fixtures::check(&SqlCipherStore::open(&target, &fixtures::key()).unwrap(), &name);
      let _ = std::fs::remove_dir_all(directory);
    }
  }

  #[test]
  fn a_second_open_moves_nothing() {
    let place = Place::new("twice");
    fill(&place);
    move_sealed_store(&place.sealed, &place.target, &key(), &mut |_| {}).unwrap();
    let mut was_told = false;

    let again = move_sealed_store(&place.sealed, &place.target, &key(), &mut |_| was_told = true).unwrap();
    assert!(remove_sealed_store(&place.sealed).unwrap());
    let after_removal =
      move_sealed_store(&place.sealed, &place.target, &key(), &mut |_| was_told = true).unwrap();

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
          scope.spawn(|| move_sealed_store(&place.sealed, &place.target, &key(), &mut |_| {}).unwrap())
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

    let outcome = move_sealed_store(&place.sealed, &place.target, &key(), &mut |_| {}).unwrap();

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
  fn a_new_install_has_nothing_to_move() {
    let place = Place::new("new");

    let outcome = move_sealed_store(&place.sealed, &place.target, &key(), &mut |_| {}).unwrap();

    assert_eq!(outcome, MoveOutcome::NoSealedStore);
    assert!(!place.target.exists());
  }

  #[test]
  fn a_wrong_key_keeps_the_sealed_store_and_leaves_no_copy() {
    let place = Place::new("wrong-key");
    fill(&place);
    let before = std::fs::read(&place.sealed).unwrap();
    let wrong = StaticKeySource::new(SymmetricKey::from_bytes([4; 32]));

    let refused = move_sealed_store(&place.sealed, &place.target, &wrong, &mut |_| {});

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

        let outcome = move_with(&place.sealed, &place.target, &key(), &mut |_| {}, stopped).unwrap();
        assert_eq!(outcome, MoveOutcome::Stopped, "stopped after {stop_after}");
        assert!(!place.target.exists());
        let mut first_progress = None;
        let resumed = move_with(
          &place.sealed,
          &place.target,
          &key(),
          &mut |progress| {
            first_progress.get_or_insert(progress);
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
            &key(),
            &mut |_| {},
            limited(usize::MAX, Some(kill_in)),
          )
        });
        assert!(killed.is_err());
        let mut first_progress = None;
        let resumed = move_with(
          &place.sealed,
          &place.target,
          &key(),
          &mut |progress| {
            first_progress.get_or_insert(progress);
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
        &mut |_| {},
        limited_batch(),
      )
      .unwrap();
      assert!(matches!(copied, CopyEnd::Copied(_)));

      let resumed = move_sealed_store(&place.sealed, &place.target, &key(), &mut |_| {}).unwrap();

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
        &key(),
        &mut |_| {},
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

      let refused = move_with(&place.sealed, &place.target, &key(), &mut |_| {}, limited_batch());

      assert!(
        matches!(refused, Err(SealedMoveError::Mismatch { .. })),
        "{refused:?}"
      );
      assert!(!place.target.exists());
      assert!(!temporary_path(&place.target).exists());
      assert_eq!(std::fs::read(&place.sealed).unwrap(), before);
      // The next open starts over and succeeds.
      let again = move_sealed_store(&place.sealed, &place.target, &key(), &mut |_| {}).unwrap();
      assert!(matches!(again, MoveOutcome::Moved(_)), "{again:?}");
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

  /// The moved store holds exactly what the sealed one does.
  fn assert_same(place: &Place) {
    let sealed = SealedSqliteStore::open(&place.sealed, &key()).unwrap();
    let moved = SqlCipherStore::open(&place.target, &key()).unwrap();
    for table in Table::ALL {
      assert_eq!(
        moved.list(table).unwrap(),
        sealed.list(table).unwrap(),
        "{}",
        table.name()
      );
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
