//! The web store, moved to the encrypted SQLite store on its first start after the update
//! (docs/unread-model.md §9, store plans S6 and S7; e2ee.md §9.1): the sealed records on OPFS (the
//! record log) or in IndexedDB (a member who ran in the page, a meeting guest) are copied into the
//! SQL store ([`crate::store::sealed_move`], the copy Android's move runs too), checked, and only
//! removed once the SQL store opened again. The core runs in a member's worker
//! ([`SqlPlace::Worker`]) or in the page ([`SqlPlace::Page`], a member's by default, a guest's
//! always): a guest who reloads the page during a meeting after an update keeps the device, so the
//! guest's sealed store moves too.
//!
//! A member's SQL store lives in one place (`store_home`): a core in the worker that finds it in the
//! page's mirror moves it into its pool first ([`move_from_page`]), as the same encrypted bytes.
//!
//! Neither the browser's pool nor the page's mirror has a rename, so the copy is written into the
//! store's own database and its bookkeeping marks it unfinished ([`is_copy_unfinished`]): the
//! bookkeeping goes in the copy's last transaction, after every count was checked. In the page the
//! copy is flushed to IndexedDB before the sealed records go. What an open finds:
//!
//! | SQL store                       | Sealed records | Means                                  | Does                     |
//! |---------------------------------|----------------|----------------------------------------|--------------------------|
//! | bookkeeping                     | there          | a copy was interrupted                 | goes on with it          |
//! | bookkeeping                     | gone           | the source went away mid-copy          | unreadable (§9.5)        |
//! | no bookkeeping, empty           | there          | killed before the copy's first commit  | copies                   |
//! | no bookkeeping, empty           | none           | a new member                           | opens                    |
//! | no bookkeeping, holds data      | either         | moved (sealed records are a leftover)  | removes them, opens      |
//!
//! The copy yields to the worker's other messages between its batches and tells the page how far
//! it got (the "updating your local data" screen); a handover to another tab stops it
//! ([`StoreError::InUse`]), and that tab's worker goes on where it stopped.

#[cfg(feature = "test-hooks")]
use std::cell::Cell;
use std::ops::ControlFlow;

use teamcraft_crypto::secret::SymmetricKey;

use super::BrowserRecords;
use super::idb::{self, OpenMode, RECORDS};
use super::indexed_db::IndexedDbRecords;
use super::opfs::{OpfsRecords, remove_record_log};
use super::service_worker::has_log;
use super::sql_mirror::{clear_page_sql_store, read_page_sql_database};
use super::sql_store::{
  delete_sql_database, delete_sql_database_in_page, flush_sql_store_in_page, import_into_pool,
  open_sql_store, open_sql_store_in_page,
};
use crate::store::sealed::SealedStore;
use crate::store::sealed_move::{
  COPY_LIMITS, CopyStep, MoveLimits, MoveProgress, MoveReport, SealedCopy, SealedMoveError,
  is_copy_unfinished, is_store_empty,
};
use crate::store::{SealedStoreLimits, SqlCipherLimits, SqlCipherStore, StoreError};

/// Marks a store whose move found sealed records that didn't open (damaged): those stay where they
/// are for whoever looks, as natively they are set aside, and are never removed as a leftover.
const KEPT_TABLE: &str = "CREATE TABLE IF NOT EXISTS sealed_kept (id INTEGER PRIMARY KEY CHECK (id = 0), unopened INTEGER NOT NULL);";

/// Where the SQL store runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlPlace {
  /// A member core's dedicated worker: the files on OPFS (`sahpool`).
  Worker,
  /// The page (a member's core by default, a meeting guest's always): in memory, mirrored to
  /// IndexedDB (`relaxed-idb`).
  Page,
}

/// How the store opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlOpening {
  /// It was there, or new.
  Opened,
  /// Moved from the sealed records now (or a move interrupted before was finished).
  Moved(MoveReport),
}

/// Where the sealed records of a store are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SealedSource {
  /// The record log on OPFS (a member who ran the worker before).
  RecordLog,
  /// IndexedDB's records (a member who ran in the page).
  IndexedDb,
  None,
}

/// Opens the SQL store `name` at `place`, moving the sealed records into it the first time.
/// `on_progress` hears the move's percent and may stop it ([`StoreError::InUse`]).
pub async fn open_moved_sql_store(
  place: SqlPlace,
  name: &str,
  database_key: &SymmetricKey,
  limits: SqlCipherLimits,
  mut on_progress: impl FnMut(u8) -> ControlFlow<()>,
) -> Result<(SqlCipherStore, SqlOpening), StoreError> {
  if place == SqlPlace::Worker {
    move_from_page(name, database_key).await?;
  }
  let store = place.open(name, database_key, limits).await?;
  let is_unfinished = is_copy_unfinished(&store)?;
  if !is_unfinished && !is_store_empty(&store)? {
    remove_leftover(place, name, &store).await;
    return Ok((store, SqlOpening::Opened));
  }
  let source = find_sealed(place, name).await?;
  match (is_unfinished, source) {
    (false, SealedSource::None) => return Ok((store, SqlOpening::Opened)),
    (true, SealedSource::None) => {
      tracing::error!("the local store's move lost its sealed records");
      return Err(StoreError::Corrupt(
        "the move of the local store lost its source".into(),
      ));
    },
    _ => {},
  }
  // The copy runs with a page cache of its own; the store opens again with the caller's limits.
  drop(store);
  let report = move_into(place, name, database_key, source, &mut on_progress).await?;
  let store = place.open(name, database_key, limits).await?;
  // The sealed records go only once the copy is on disk.
  place.flush(name).await?;
  if report.unopened == 0 {
    remove_sealed(place, name).await;
  }
  tracing::info!(
    entries = report.entries,
    messages = report.messages,
    derived = report.derived,
    unopened = report.unopened,
    "moved the local store to SQLite"
  );
  Ok((store, SqlOpening::Moved(report)))
}

/// Moves a store the page's mirror holds (the member ran the core in the page) into this worker's
/// pool: the same encrypted pages under the same key, so a byte copy of the database, written over
/// whatever the pool held, flushed to OPFS and opened before the mirror is emptied. Until the mirror
/// is empty it is the store (`store_home`), and a move cut short is made again from it. What the
/// page's move from the sealed records left unfinished goes on in the pool (its bookkeeping is in
/// the database).
async fn move_from_page(name: &str, database_key: &SymmetricKey) -> Result<(), StoreError> {
  let Some(database) = read_page_sql_database(name).await? else {
    return Ok(());
  };
  let started_ms = js_sys::Date::now();
  import_into_pool(name, &database).await?;
  // The key opens it and its schema reads, as the store's next open needs.
  drop(open_sql_store(name, database_key, COPY_LIMITS).await?);
  clear_page_sql_store(name).await?;
  tracing::info!(
    bytes = database.len(),
    move_ms = js_sys::Date::now() - started_ms,
    "moved the local store from the page into the worker"
  );
  Ok(())
}

/// Copies the sealed records at `source` into the SQL store `name`, going on with a copy begun
/// before. A copy found wrong is deleted, so the next start copies again; the sealed records never
/// change.
async fn move_into(
  place: SqlPlace,
  name: &str,
  database_key: &SymmetricKey,
  source: SealedSource,
  on_progress: &mut impl FnMut(u8) -> ControlFlow<()>,
) -> Result<MoveReport, StoreError> {
  let sealed = open_source(name, database_key, source).await?;
  let copy = place.open(name, database_key, COPY_LIMITS).await?;
  let started_ms = js_sys::Date::now();
  let copied = copy_all(&sealed, &copy, on_progress).await;
  drop(copy);
  drop(sealed);
  match copied {
    Ok(report) => {
      tracing::info!(
        move_ms = js_sys::Date::now() - started_ms,
        "copied the sealed local store"
      );
      Ok(report)
    },
    Err(error) => {
      if error.drops_the_copy() {
        tracing::warn!(%error, "the copy of the local store is dropped; the next start copies again");
        place.delete_database(name).await?;
      }
      Err(match error {
        SealedMoveError::Store(error) => error,
        // Another tab takes the store over: its worker goes on where this one stopped.
        SealedMoveError::Paused => StoreError::InUse,
        other => StoreError::Database(other.to_string()),
      })
    },
  }
}

/// The copy's batches, with a yield between them: the worker's thread is the core's, so the page's
/// messages get in, and a handover stops the copy where it is.
async fn copy_all(
  sealed: &SealedStore<BrowserRecords>,
  copy: &SqlCipherStore,
  on_progress: &mut impl FnMut(u8) -> ControlFlow<()>,
) -> Result<MoveReport, SealedMoveError> {
  let mut progress = |progress: MoveProgress| on_progress(progress.percent());
  let mut run = SealedCopy::begin(sealed, copy, move_limits(), &mut progress)?;
  loop {
    let step = run.step(&mut progress)?;
    crate::platform::sleep(std::time::Duration::ZERO).await;
    if step == CopyStep::Walked {
      break;
    }
  }
  let unopened = run.unopened();
  if unopened > 0 {
    tracing::warn!(unopened, "records of the local store didn't open; keeping them");
    copy.write_sql(|connection| {
      connection.execute_batch(KEPT_TABLE)?;
      connection.execute(
        "INSERT OR REPLACE INTO sealed_kept (id, unopened) VALUES (0, ?1)",
        [i64::try_from(unopened).unwrap_or(i64::MAX)],
      )
    })?;
  }
  run.finish(&mut progress)
}

/// The copy's batches: [`crate::store::sealed_move::RECORDS_PER_COMMIT`] records each, or what a
/// test set ([`set_move_batch_for_tests`]).
fn move_limits() -> MoveLimits {
  #[cfg_attr(not(feature = "test-hooks"), allow(unused_mut))]
  let mut limits = MoveLimits::default();
  #[cfg(feature = "test-hooks")]
  if let Some(batch) = TEST_BATCH.with(Cell::get) {
    limits.batch = batch;
  }
  limits
}

/// Where the sealed records of `name` are. A record log on OPFS wins: once it exists, IndexedDB's
/// records are stale or gone (e2ee.md §9.1). Only a member's worker ever wrote one, so the page
/// looks in IndexedDB alone. Looking creates nothing.
async fn find_sealed(place: SqlPlace, name: &str) -> Result<SealedSource, StoreError> {
  if place == SqlPlace::Worker && has_log(name).await? {
    return Ok(SealedSource::RecordLog);
  }
  if indexed_db_record_count(name).await? > 0 {
    return Ok(SealedSource::IndexedDb);
  }
  Ok(SealedSource::None)
}

/// The sealed store at `source`, opened to be copied: no catalog build, the smallest caches (the
/// copy reads every record once).
async fn open_source(
  name: &str,
  database_key: &SymmetricKey,
  source: SealedSource,
) -> Result<SealedStore<BrowserRecords>, StoreError> {
  let records = match source {
    SealedSource::RecordLog => BrowserRecords::Opfs(OpfsRecords::open(name).await?.0),
    SealedSource::IndexedDb | SealedSource::None => {
      BrowserRecords::IndexedDb(IndexedDbRecords::read(name, OpenMode::Upgrade).await?)
    },
  };
  SealedStore::open_backend_without_building(records, database_key, SealedStoreLimits::minimal())
}

/// How many records IndexedDB's record store of `name` holds; the database is the one that wraps
/// the database key, so it exists anyway.
async fn indexed_db_record_count(name: &str) -> Result<u64, StoreError> {
  let database = idb::open_database_with(name, OpenMode::Upgrade).await?;
  let counted = idb::count(&database, RECORDS).await;
  database.close();
  counted
}

/// Removes the sealed records a moved store left behind, unless its move kept them (damaged ones).
async fn remove_leftover(place: SqlPlace, name: &str, store: &SqlCipherStore) {
  let is_kept = store.read_sql(|connection| {
    connection.query_row(
      "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sealed_kept')",
      [],
      |row| row.get::<_, bool>(0),
    )
  });
  match is_kept {
    Ok(false) => remove_sealed(place, name).await,
    Ok(true) => {},
    Err(error) => tracing::debug!(%error, "could not tell whether the old local store is kept"),
  }
}

/// Removes the sealed records of `name`: the record log's directory and IndexedDB's records. The
/// IndexedDB database stays: it wraps the database key the SQL store's key comes from. Failing is
/// harmless but for the space; the next start tries again.
async fn remove_sealed(place: SqlPlace, name: &str) {
  match find_sealed(place, name).await {
    Ok(SealedSource::None) => return,
    Ok(_) => {},
    Err(error) => {
      tracing::warn!(%error, "could not look for the local store's old format");
      return;
    },
  }
  if place == SqlPlace::Worker
    && let Err(error) = remove_record_log(name).await
  {
    tracing::warn!(%error, "could not remove the local store's old record log");
  }
  let cleared = async {
    let database = idb::open_database_with(name, OpenMode::Upgrade).await?;
    let cleared = idb::clear(&database, RECORDS).await;
    database.close();
    cleared
  };
  match cleared.await {
    Ok(()) => tracing::info!("removed the local store's old format"),
    Err(error) => tracing::warn!(%error, "could not remove the local store's old IndexedDB records"),
  }
}

impl SqlPlace {
  /// Opens (or creates) the SQL store `name` here.
  async fn open(
    self,
    name: &str,
    database_key: &SymmetricKey,
    limits: SqlCipherLimits,
  ) -> Result<SqlCipherStore, StoreError> {
    match self {
      Self::Worker => open_sql_store(name, database_key, limits).await,
      Self::Page => open_sql_store_in_page(name, database_key, limits).await,
    }
  }

  /// Makes every commit so far durable: OPFS has it already, the page's mirror is waited for.
  async fn flush(self, name: &str) -> Result<(), StoreError> {
    match self {
      Self::Worker => Ok(()),
      Self::Page => flush_sql_store_in_page(name).await,
    }
  }

  /// Deletes the database of the closed store `name` (a copy found wrong).
  async fn delete_database(self, name: &str) -> Result<(), StoreError> {
    match self {
      Self::Worker => delete_sql_database(name),
      Self::Page => delete_sql_database_in_page(name).await,
    }
  }
}

#[cfg(feature = "test-hooks")]
thread_local! {
  static TEST_BATCH: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Tests: records per commit of the copy (`None`: the browser's own again), so a test store of a few
/// hundred records takes several batches, as a member's does with thousands, and the browser tests
/// stay within the runner's time (issue #2727).
#[cfg(feature = "test-hooks")]
pub fn set_move_batch_for_tests(maybe_records: Option<usize>) {
  TEST_BATCH.with(|batch| batch.set(maybe_records.map(|records| records.max(1))));
}
