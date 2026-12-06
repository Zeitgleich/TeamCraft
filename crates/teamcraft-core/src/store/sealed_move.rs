//! The one-shot move of a sealed store ([`SealedStore`], e2ee.md §9.1) to SQLCipher
//! ([`SqlCipherStore`]), for an app that ran on the sealed store until now (docs/unread-model.md
//! §9): Android's sealed SQLite file (store plan S3, [`files`]) and the browser's sealed records on
//! OPFS or in IndexedDB (S6, `browser::store_move`). The copy is the same on both; only where the
//! copy lives and how it is put in place differ.
//!
//! What the store holds can't all be fetched again: the device's keys, the MLS state, the outbox
//! and the pending actions are only here. So the records are copied into a new database, checked,
//! and only then used; the sealed records go once the new store has opened.
//!
//! 1. The sealed store's records are walked in ID order, a chunk of [`MOVE_BATCH`] at a time, as
//!    its catalog build walks them: every entry is `put` and every message `upsert`ed into the
//!    copy. The catalog's own nodes and the tables the app builds again ([`DERIVED_TABLES`]: the
//!    search index, its queue, the kept sidebar counts) stay behind.
//! 2. Each batch ([`SealedCopy::step`]) is one transaction of the copy, together with how far the
//!    walk got and how many entries of each table and messages of each conversation it copied: a
//!    process killed at any point goes on after the last batch that committed, and nothing is
//!    copied twice or missed.
//! 3. At the end ([`SealedCopy::finish`]) the counts are checked against the copy, the indexes set
//!    aside are built again, the bookkeeping goes and the log is written back into the file.
//!
//! The caller can pause a move (its progress callback answers [`ControlFlow::Break`]): the batch
//! under way commits what it copied so far and the move returns [`SealedMoveError::Paused`]; the
//! next try goes on from there. iOS pauses when the app leaves the foreground (#2528), the browser
//! when another tab takes the store over. Only the copying pauses; the finish runs to its end.
//!
//! Records that don't open with the key (damaged) are counted, not copied; the caller then keeps
//! the sealed store aside instead of deleting it, so nothing that might be recovered goes.
//!
//! Keep this module until every install has moved (store plan S8 deletes the sealed store): an
//! app that skips versions still finds its sealed store here.

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::time::Duration;

use rusqlite::{OptionalExtension, params};
use teamcraft_crypto::local_store::{LOOKUP_ID_LEN, LookupId};
use teamcraft_proto::Id as _;
#[cfg(target_arch = "wasm32")]
use teamcraft_web_sqlite::rusqlite;

use super::sealed::{CATALOG_BATCH, OpenedRecord, RecordBackend, SealedStore};
use super::{LocalStore, SqlCipherLimits, SqlCipherStore, StoreError, Table, write_group};

#[cfg(not(target_arch = "wasm32"))]
mod files;

#[cfg(not(target_arch = "wasm32"))]
pub use files::{move_lock_beside, move_sealed_store, remove_move_lock, remove_sealed_store, temporary_path};

/// Records read (and decrypted) at a time: as many as a catalog build decrypts per batch, a few MiB
/// on a phone.
pub const MOVE_BATCH: usize = CATALOG_BATCH;
/// The bookkeeping of a move under way, in the copy itself so it commits with each batch. Its
/// `sealed_move` table marks a copy that isn't finished: [`SealedCopy::finish`] drops it last.
pub(crate) const MOVE_TABLES: &str = "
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
/// for the move. In the browser a quarter: the wasm memory never shrinks, and a browser's store is
/// smaller (no files there, a member's web history).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const COPY_LIMITS: SqlCipherLimits = SqlCipherLimits {
  max_page_cache_bytes: 64 * 1024 * 1024,
};
#[cfg(target_arch = "wasm32")]
pub(crate) const COPY_LIMITS: SqlCipherLimits = SqlCipherLimits {
  max_page_cache_bytes: 16 * 1024 * 1024,
};
/// Where the progress stands once every record is copied, and while the move finishes.
const COPIED_PERCENT: u8 = 90;
const FINISHING_PERCENT: u8 = 95;
/// Records copied per transaction, read in chunks of [`MOVE_BATCH`]. Each commit writes (and
/// encrypts) every page it dirtied once; records come in random order, so a commit dirties pages
/// all over the primary keys, and committing every 4,096 records wrote the same pages 8 times as
/// often: 300,000 messages took 67 s cold on a 2017 phone (OnePlus 5T). In the browser fewer: the
/// worker yields between batches (the page's messages get in, and its progress), and the log of a
/// batch takes room in the origin's quota until it is written back.
#[cfg(not(target_arch = "wasm32"))]
pub const RECORDS_PER_COMMIT: usize = 32_768;
#[cfg(target_arch = "wasm32")]
pub const RECORDS_PER_COMMIT: usize = 8_192;
/// Commits between write-backs of the copy's log: at most about 64,000 records in it natively.
const COMMITS_PER_LOG_WRITE_BACK: usize = 2;
/// How long the end of a batch waits for the copy's log to be written back into its file: a few
/// syncs of a phone's flash.
pub(crate) const LOG_WRITE_BACK_WAIT: Duration = Duration::from_secs(10);
const DROP_MOVE_TABLES: &str = "DROP TABLE IF EXISTS sealed_move_counts; DROP TABLE IF EXISTS sealed_move_indexes; DROP TABLE IF EXISTS sealed_move;";
/// The copy's tables whose secondary indexes are set aside while it is written (see
/// [`set_indexes_aside`]).
const INDEXED_TABLES: &str = "'messages', 'message_mentions'";

/// What a move found and did.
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

/// A copy of a sealed store into a SQLCipher store under way: [`Self::begin`], [`Self::step`]
/// until every record is walked, then [`Self::finish`]. The caller owns both stores and decides
/// what happens between batches (the browser's worker yields there).
pub(crate) struct SealedCopy<'a, B: RecordBackend> {
  source: &'a SealedStore<B>,
  copy: &'a SqlCipherStore,
  limits: MoveLimits,
  total_records: u64,
  state: MoveState,
  batch_number: usize,
  /// The caller asked to pause: the next step stops before it copies.
  is_paused: bool,
}

/// What one [`SealedCopy::step`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyStep {
  /// Copied a batch; more may follow.
  Copied,
  /// Every record is walked: [`SealedCopy::finish`] next.
  Walked,
  /// Tests: stopped as if the process was killed.
  #[cfg(test)]
  Stopped,
}

/// How a move walks the records; tests stop it early, as a kill would.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MoveLimits {
  /// Records per commit ([`RECORDS_PER_COMMIT`]).
  pub(crate) batch: usize,
  /// Stop after this many batches, as if the process was killed then.
  #[cfg(test)]
  pub(crate) maybe_batches: Option<usize>,
  /// Panic inside this batch's transaction, after its first record, as a kill in the middle would.
  #[cfg(test)]
  pub(crate) maybe_panic_in_batch: Option<usize>,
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

impl SealedMoveError {
  /// The copy was found wrong (or the key doesn't open the sealed records): it starts over next
  /// time. Any other failure (no room, an I/O error) goes on from the last batch.
  pub fn drops_the_copy(&self) -> bool {
    matches!(self, Self::Mismatch { .. } | Self::Store(StoreError::WrongKey))
  }
}

impl<'a, B: RecordBackend> SealedCopy<'a, B> {
  /// Begins copying `source` into `copy`, or goes on with a copy begun before (its bookkeeping is
  /// in `copy`). `source` must not change until the copy is done.
  pub(crate) fn begin(
    source: &'a SealedStore<B>,
    copy: &'a SqlCipherStore,
    limits: MoveLimits,
    progress: &mut dyn FnMut(MoveProgress) -> ControlFlow<()>,
  ) -> Result<Self, SealedMoveError> {
    copy.write_sql(|connection| connection.execute_batch(MOVE_TABLES).map(|()| 0))?;
    set_indexes_aside(copy)?;
    let total_records = source.record_count()?;
    let state = MoveState::read(copy)?;
    if state.maybe_after.is_some() {
      tracing::info!(
        done = state.done(),
        total = total_records,
        "going on with the move of the local store"
      );
    }
    let mut begun = Self {
      source,
      copy,
      limits,
      total_records,
      state,
      batch_number: 0,
      is_paused: false,
    };
    begun.is_paused = progress(begun.progress(MoveStage::Copying)).is_break();
    Ok(begun)
  }

  /// Copies the next batch in one transaction of the copy, with its bookkeeping. A pause asked for
  /// meanwhile ends the batch after the chunk under way (what it copied commits), and the next
  /// step returns [`SealedMoveError::Paused`].
  pub(crate) fn step(
    &mut self,
    progress: &mut dyn FnMut(MoveProgress) -> ControlFlow<()>,
  ) -> Result<CopyStep, SealedMoveError> {
    if self.is_paused {
      return Err(SealedMoveError::Paused);
    }
    #[cfg(test)]
    if self.limits.maybe_batches == Some(self.batch_number) {
      return Ok(CopyStep::Stopped);
    }
    let (source, copy, batch, total_records) =
      (self.source, self.copy, self.limits.batch, self.total_records);
    let is_first = self.state.maybe_after.is_none();
    let mut maybe_cursor = self.state.maybe_after;
    let mut tally = BatchTally::default();
    #[cfg(test)]
    let panics = self.limits.maybe_panic_in_batch == Some(self.batch_number);
    let done_before = self.state.done();
    let mut is_paused = false;
    write_group(copy, || {
      let mut read = 0;
      // Read in chunks: a commit's records never all sit in memory at once.
      while read < batch && !is_paused {
        let chunk = source.opened_records_after(maybe_cursor.as_ref(), (batch - read).min(MOVE_BATCH))?;
        let Some((last, _)) = chunk.last() else {
          break;
        };
        maybe_cursor = Some(*last);
        read += chunk.len();
        for (_, record) in chunk {
          tally.copy(copy, record)?;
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
        Some(last) if read > 0 => tally.save(copy, &last),
        _ => Ok(()),
      }
    })?;
    let Some(last) = maybe_cursor.filter(|_| tally.done() > 0) else {
      if is_paused {
        return Err(SealedMoveError::Paused);
      }
      return Ok(CopyStep::Walked);
    };
    // The log is written back every few commits: the disk needs room for the copy, not for it
    // twice, and a write-back after every commit cost more than the commit on a large copy. Not
    // when pausing: it can take seconds, and the next try's purge does it.
    if !is_paused && self.batch_number % COMMITS_PER_LOG_WRITE_BACK == COMMITS_PER_LOG_WRITE_BACK - 1 {
      copy.purge_freed()?;
      copy.wait_for_purge(LOG_WRITE_BACK_WAIT);
    }
    self.batch_number += 1;
    self.state.add(last, tally);
    self.is_paused = is_paused || progress(self.progress(MoveStage::Copying)).is_break();
    Ok(CopyStep::Copied)
  }

  /// Every record walked: builds the indexes set aside again, checks the counts, drops the
  /// bookkeeping (the copy is complete from then on) and asks for the log's write-back. Doesn't
  /// wait for it. Its progress is the last chance to pause: once begun, it runs to its end.
  pub(crate) fn finish(
    self,
    progress: &mut dyn FnMut(MoveProgress) -> ControlFlow<()>,
  ) -> Result<MoveReport, SealedMoveError> {
    if progress(self.progress(MoveStage::Finishing)).is_break() {
      return Err(SealedMoveError::Paused);
    }
    restore_indexes(self.copy)?;
    // The walk saw every record the sealed store holds (it doesn't change during the move), and the
    // copy holds every one it copied.
    check_count(
      "records of the sealed store walked".into(),
      self.total_records,
      self.state.done(),
    )?;
    self.state.verify(self.copy)?;
    self
      .copy
      .write_sql(|connection| connection.execute_batch(DROP_MOVE_TABLES).map(|()| 0))?;
    // The store's own purge writes the log back and truncates it: a checkpoint of ours beside it
    // would find its connection busy (seen on a phone).
    self.copy.purge_freed()?;
    Ok(self.state.report())
  }

  /// Records walked so far that didn't open with the key (damaged).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn unopened(&self) -> u64 {
    self.state.unopened
  }

  fn progress(&self, stage: MoveStage) -> MoveProgress {
    MoveProgress {
      done_records: self.state.done(),
      total_records: self.total_records,
      stage,
    }
  }
}

/// Whether `copy` holds the bookkeeping of a copy that isn't finished ([`MOVE_TABLES`]).
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn is_copy_unfinished(copy: &SqlCipherStore) -> Result<bool, StoreError> {
  copy.read_sql(|connection| {
    connection.query_row(
      "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sealed_move')",
      [],
      |row| row.get(0),
    )
  })
}

/// Whether `store` holds no entry and no message: nothing a move could have copied into it.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn is_store_empty(store: &SqlCipherStore) -> Result<bool, StoreError> {
  store.read_sql(|connection| {
    connection.query_row(
      "SELECT NOT EXISTS (SELECT 1 FROM kv) AND NOT EXISTS (SELECT 1 FROM messages)",
      [],
      |row| row.get(0),
    )
  })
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
