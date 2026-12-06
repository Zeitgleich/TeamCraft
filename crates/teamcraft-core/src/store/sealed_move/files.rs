//! Android's and iOS's move (store plan S3, S4): the sealed SQLite file `<account>.teamcraft.db`
//! is copied ([`super::SealedCopy`]) into `<target>.tmp`, which is then synced and renamed to
//! `target`.
//!
//! 1. The copy is written beside the target, never at it: a target that exists is a finished move.
//! 2. At the end the copy's log must be empty (written back into the file), the file is synced,
//!    renamed and the folder synced.
//! 3. The caller opens `target` like any store and then removes the sealed files
//!    ([`remove_sealed_store`]); until then they stay, so a copy that fails leaves the old store as
//!    it was.
//!
//! Both files are keyed by the same database key: SQLCipher takes it as its raw key, the sealed
//! store derives its record keys from it.
//!
//! One move per store at a time: a file lock is held for the whole move, so a second open of the
//! same store (another thread whose caller gave up waiting, another process) waits and then finds
//! the store moved. The caller says where the lock lives: beside the target
//! ([`move_lock_beside`]), or, on iOS, in the app's private container, since the lock file is no
//! SQLite database and a suspended app holding it in the shared container is killed (#2528).
//!
//! Damaged records: the sealed store is set aside (`….unreadable-<ms>`) instead of deleted.
//!
//! The sealed store's own content is never changed by a move, but opening it runs its layout steps
//! and its log purge, as any open of it did.

use std::fs::{File, OpenOptions};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use crate::clock::{Clock as _, SystemClock};

use super::{
  COPY_LIMITS, CopyStep, LOG_WRITE_BACK_WAIT, MoveLimits, MoveOutcome, MoveProgress, MoveReport, SealedCopy,
  SealedMoveError,
};
use crate::store::{
  DatabaseKeySource, LocalStore as _, SealedSqliteStore, SqlCipherStore, set_database_aside,
};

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
      // A copy found wrong starts over next time; one only interrupted (no room, an I/O error, a
      // pause) goes on from its last batch.
      if error.drops_the_copy() {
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
  let mut run = SealedCopy::begin(&source, &copy, limits, progress)?;
  let mut step = run.step(progress)?;
  while step == CopyStep::Copied {
    step = run.step(progress)?;
  }
  #[cfg(test)]
  if step == CopyStep::Stopped {
    return Ok(CopyEnd::Stopped);
  }
  let report = run.finish(progress)?;
  let is_written_back = copy.wait_for_purge(LOG_WRITE_BACK_WAIT);
  drop(copy);
  if !is_written_back {
    return Err(SealedMoveError::LogNotWrittenBack);
  }
  Ok(CopyEnd::Copied(report))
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

#[cfg(test)]
mod tests {
  use teamcraft_crypto::secret::SymmetricKey;
  use teamcraft_proto::{ClientMessageId, ConversationId, MessageId, Snowflake, UserId};

  use rusqlite::params;

  use super::super::{
    COPIED_PERCENT, DERIVED_TABLES, FINISHING_PERCENT, MoveStage, is_copy_unfinished, is_store_empty,
  };
  use super::*;
  use crate::store::fixtures;
  use crate::store::{
    MessageContent, MessageFilter, StaticKeySource, StoreError, StoredMessage, Table, write_group,
  };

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
    fn an_interrupted_copy_is_marked_unfinished_and_a_finished_one_is_not() {
      let place = Place::new("marked");
      fill(&place);
      move_with(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
        limited(2, None),
      )
      .unwrap();
      let stopped = SqlCipherStore::open(&temporary_path(&place.target), &key()).unwrap();
      assert!(is_copy_unfinished(&stopped).unwrap());
      assert!(!is_store_empty(&stopped).unwrap());
      drop(stopped);

      move_sealed_store(
        &place.sealed,
        &place.target,
        &move_lock_beside(&place.target),
        &key(),
        &mut |_| ControlFlow::Continue(()),
      )
      .unwrap();

      let moved = SqlCipherStore::open(&place.target, &key()).unwrap();
      assert!(!is_copy_unfinished(&moved).unwrap());
      let empty = SqlCipherStore::open_in_memory(&key()).unwrap();
      assert!(is_store_empty(&empty).unwrap());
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
