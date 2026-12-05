//! The local store the app runs on (e2ee.md §9.2): SQLCipher on Android (and on Linux, for the
//! tests), the sealed store on plain SQLite on iOS until it moves too (store plan S4,
//! docs/unread-model.md §9). The rest of the crate names only what this module exports, so the
//! engine and its lanes are the same code on both.
//!
//! Android ran on the sealed store before: the first open after the update moves it
//! ([`prepare_store`], `teamcraft_core::store::sealed_move`), telling the app how far it got
//! ([`set_store_move_listener`]).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

// The sealed store on iOS, and on Linux with the test feature `sealed-store`, so the engine's tests
// also run on what iOS ships until S4.
#[cfg(any(target_os = "ios", feature = "sealed-store"))]
pub(crate) use sealed::*;
#[cfg(not(any(target_os = "ios", feature = "sealed-store")))]
pub(crate) use sqlcipher::*;

/// The listener of [`set_store_move_listener`], if the app set one.
static MOVE_LISTENER: Mutex<Option<Arc<dyn StoreMoveListener>>> = Mutex::new(None);

/// Told how the move of the local store to its new format gets on (Android, once after the update
/// that brought SQLCipher). Called on the thread that opens the store, a few times a second at
/// most: implementations note the value and hand over to their UI thread.
#[uniffi::export(with_foreign)]
pub trait StoreMoveListener: Send + Sync {
  fn on_store_move(&self, state: StoreMoveState);
}

/// Where the move of the local store stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum StoreMoveState {
  /// Running: `percent` of the records copied, 0 to 100.
  Moving { percent: u8 },
  /// Didn't start: the device lacks about `missing_bytes` of free space for the copy. The store
  /// doesn't open until there is room; the next open tries again.
  NeedsSpace { missing_bytes: u64 },
  /// Ended, moved or not; nothing to show.
  Done,
}

/// What [`prepare_store`] did, for [`after_open`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Prepared {
  /// The store at the store path came from a move: an old store beside it is a leftover. Read
  /// only where stores move (not on iOS yet).
  #[cfg_attr(any(target_os = "ios", feature = "sealed-store"), allow(dead_code))]
  is_moved: bool,
}

/// Tells the app's listener, if there is one.
#[cfg_attr(any(target_os = "ios", feature = "sealed-store"), allow(dead_code))]
fn tell_move(state: StoreMoveState) {
  let maybe_listener = MOVE_LISTENER
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
    .clone();
  if let Some(listener) = maybe_listener {
    listener.on_store_move(state);
  }
}

/// Sets (or, with `None`, clears) who is told about the move of the local store. Call it before
/// the first open; the iOS app needn't.
#[uniffi::export]
pub fn set_store_move_listener(maybe_listener: Option<Arc<dyn StoreMoveListener>>) {
  *MOVE_LISTENER.lock().unwrap_or_else(PoisonError::into_inner) = maybe_listener;
}

/// The account's store file in `data_dir`.
pub(crate) fn store_path(data_dir: &Path, account: &str) -> PathBuf {
  data_dir.join(format!("{account}.{STORE_FILE_SUFFIX}"))
}

/// The files of the account's store that are set aside when it can't be read (issue #414): the
/// store, and on Android the sealed store it may still be moving from.
pub(crate) fn store_paths_to_set_aside(data_dir: &Path, account: &str) -> Vec<PathBuf> {
  std::iter::once(store_path(data_dir, account))
    .chain(old_store_path(data_dir, account))
    .collect()
}

#[cfg(not(any(target_os = "ios", feature = "sealed-store")))]
mod sqlcipher {
  use std::path::{Path, PathBuf};

  use teamcraft_core::store::sealed_move::{self, MoveOutcome, MoveProgress, SealedMoveError};
  use teamcraft_core::store::{SqlCipherLimits, SqlCipherStore, StaticKeySource, StoreError};

  use super::{Prepared, StoreMoveState, tell_move};

  /// File name of the store after the account: `<account>.sqlcipher.db`.
  pub(crate) const STORE_FILE_SUFFIX: &str = "sqlcipher.db";
  /// Room for the copy's log between two write-backs (16 batches of 4,096 records).
  const MOVE_LOG_BYTES: u64 = 64 * 1024 * 1024;

  pub(crate) type Backend = SqlCipherStore;
  pub(crate) type Limits = SqlCipherLimits;
  /// SQLCipher's readers learn of commits from the database itself; nothing is handed around.
  #[derive(Clone, Copy, Debug)]
  pub(crate) struct Commits;

  /// The main read thread's connection: SQLite's default page cache.
  pub(crate) fn main_read_limits() -> Limits {
    SqlCipherLimits::default()
  }
  /// The caches of the open chat's and the push lane's read connections: they read a few
  /// conversations' pages, not the whole chat list (docs/performance.md, "Local store").
  pub(crate) const READ_LANE_LIMITS: Limits = SqlCipherLimits {
    max_page_cache_bytes: 1024 * 1024,
  };
  /// The segment prefetch's connection: it reads each message once, so a small cache does.
  pub(crate) const SEGMENT_PLAN_LIMITS: Limits = SqlCipherLimits {
    max_page_cache_bytes: 256 * 1024,
  };

  /// The store an earlier version left beside this one, while it may still be there.
  pub(crate) fn old_store_path(data_dir: &Path, account: &str) -> Option<PathBuf> {
    Some(sealed_store_path(data_dir, account))
  }

  /// The store the app ran on before SQLCipher (Android up to store plan S3).
  pub(crate) fn sealed_store_path(data_dir: &Path, account: &str) -> PathBuf {
    data_dir.join(format!("{account}.teamcraft.db"))
  }

  /// Brings the account's store to SQLCipher before it opens: moves a sealed store left by an
  /// earlier version, or goes on with a move that was interrupted. Not in a process short of
  /// memory, which leaves the move to the app.
  pub(crate) fn prepare_store(
    data_dir: &Path,
    account: &str,
    key_source: &StaticKeySource,
    is_memory_constrained: bool,
  ) -> Result<Prepared, StoreError> {
    if is_memory_constrained {
      return Ok(Prepared { is_moved: false });
    }
    let sealed = sealed_store_path(data_dir, account);
    let target = super::store_path(data_dir, account);
    check_room(data_dir, &sealed, &target)?;
    let mut maybe_last_percent = None;
    let mut progress = |progress: MoveProgress| {
      let percent = progress.percent();
      if maybe_last_percent != Some(percent) {
        maybe_last_percent = Some(percent);
        tell_move(StoreMoveState::Moving { percent });
      }
    };
    let outcome = sealed_move::move_sealed_store(&sealed, &target, key_source, &mut progress);
    if maybe_last_percent.is_some() {
      tell_move(StoreMoveState::Done);
    }
    if let Err(error) = &outcome
      && is_disk_full(error)
    {
      // The copy stays and goes on once there is room; the app says how much to free.
      let sealed_bytes = std::fs::metadata(&sealed).map_or(0, |metadata| metadata.len());
      tell_move(StoreMoveState::NeedsSpace {
        missing_bytes: finishing_bytes(sealed_bytes).max(MOVE_LOG_BYTES),
      });
    }
    match outcome {
      Ok(MoveOutcome::Moved(_) | MoveOutcome::AlreadyMoved) => Ok(Prepared { is_moved: true }),
      Ok(MoveOutcome::NoSealedStore) => Ok(Prepared { is_moved: false }),
      // Unreadable with this key: the app offers to set it aside (issue #414).
      Err(SealedMoveError::Store(error)) => Err(error),
      // The sealed store stays as it was; the next open tries again.
      Err(error) => Err(StoreError::Database(error.to_string())),
    }
  }

  /// Refuses a move the disk has no room for, telling the app how much to free. At its peak (the
  /// indexes built again at the end, in the log before its last write-back) the copy and its log
  /// took 70 % of the sealed file (300,000 messages); the search index left behind only lowers it.
  /// So three quarters of it, and the log between two write-backs ([`MOVE_LOG_BYTES`]). Both files
  /// exist until the move is done. A move under way needs only what is left of it, but never less
  /// than its finish takes ([`finishing_bytes`]).
  fn check_room(data_dir: &Path, sealed: &Path, target: &Path) -> Result<(), StoreError> {
    let io_error = |error: std::io::Error| StoreError::Database(format!("checking the local store: {error}"));
    if target.try_exists().map_err(io_error)? || !sealed.try_exists().map_err(io_error)? {
      return Ok(());
    }
    let Some(free_bytes) = free_bytes(data_dir) else {
      return Ok(());
    };
    let needed = needed_bytes(sealed, target);
    if free_bytes >= needed {
      return Ok(());
    }
    let missing_bytes = needed - free_bytes;
    tracing::warn!(missing_bytes, "no room to move the local store");
    tell_move(StoreMoveState::NeedsSpace { missing_bytes });
    Err(StoreError::Database(format!(
      "not enough free space to move the local store ({missing_bytes} bytes missing)"
    )))
  }

  /// The free space a move of `sealed` to `target` needs now ([`check_room`]).
  fn needed_bytes(sealed: &Path, target: &Path) -> u64 {
    let size_of = |path: PathBuf| std::fs::metadata(path).map_or(0, |metadata| metadata.len());
    let with_log = |path: &Path| size_of(path.to_path_buf()) + size_of(side_file(path, "-wal"));
    let sealed_bytes = with_log(sealed);
    let copied_bytes = with_log(&sealed_move::temporary_path(target));
    (sealed_bytes / 4 * 3 + MOVE_LOG_BYTES)
      .saturating_sub(copied_bytes)
      .max(finishing_bytes(sealed_bytes))
  }

  /// What the finish of a move writes on top of the copy: the indexes built again, in the log until
  /// its last write-back (11 % of the sealed file at 300,000 messages), so an eighth of it.
  fn finishing_bytes(sealed_bytes: u64) -> u64 {
    sealed_bytes / 8
  }

  /// A move that ran out of disk: SQLite's "database or disk is full", or a file write that found
  /// no room.
  fn is_disk_full(error: &SealedMoveError) -> bool {
    match error {
      SealedMoveError::Io(error) => error.kind() == std::io::ErrorKind::StorageFull,
      SealedMoveError::Store(StoreError::Database(message)) => message.contains("disk is full"),
      _ => false,
    }
  }

  /// Free space for the app in `folder`'s file system; `None` where it can't be read (the move
  /// then finds out by trying).
  #[cfg(any(target_os = "android", target_os = "linux"))]
  fn free_bytes(folder: &Path) -> Option<u64> {
    match rustix::fs::statvfs(folder) {
      Ok(stats) => Some(stats.f_bavail.saturating_mul(stats.f_frsize)),
      Err(error) => {
        tracing::debug!(%error, "could not read the free space of the local store's folder");
        None
      },
    }
  }

  #[cfg(not(any(target_os = "android", target_os = "linux")))]
  fn free_bytes(_folder: &Path) -> Option<u64> {
    None
  }

  /// SQLite's file beside the database at `path`.
  fn side_file(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
  }

  /// The account's writing connection.
  pub(crate) fn open_writer(
    path: &Path,
    key_source: &StaticKeySource,
    is_memory_constrained: bool,
  ) -> Result<Backend, StoreError> {
    if is_memory_constrained {
      SqlCipherStore::open_without_building(path, key_source, SqlCipherLimits::minimal())
    } else {
      SqlCipherStore::open(path, key_source)
    }
  }

  /// After the writing connection opened: the sealed store it was moved from goes (unlinking is
  /// quick; its records are already in the new store). A kill before that leaves it for the next
  /// open, which removes it then. Only after a move: a store that came about otherwise never
  /// deletes a sealed one.
  pub(crate) fn after_open(prepared: Prepared, data_dir: &Path, account: &str) {
    if !prepared.is_moved {
      return;
    }
    if let Err(error) = sealed_move::remove_move_lock(&super::store_path(data_dir, account)) {
      tracing::debug!(%error, "could not remove the local store's move lock");
    }
    match sealed_move::remove_sealed_store(&sealed_store_path(data_dir, account)) {
      Ok(true) => tracing::info!("removed the local store's old format"),
      Ok(false) => {},
      // Harmless but for the space: the next open tries again.
      Err(error) => tracing::warn!(%error, "could not remove the local store's old format"),
    }
  }

  /// The writer tells its readers which commit it made last, if it has readers.
  pub(crate) fn publish_commits(writer: &Backend, has_readers: bool) -> Commits {
    if has_readers {
      writer.publish_commits();
    }
    Commits
  }

  /// A connection that only reads, beside the writer.
  pub(crate) fn open_reader(
    path: &Path,
    key_source: &StaticKeySource,
    limits: Limits,
    _commits: &Commits,
  ) -> Result<Backend, StoreError> {
    SqlCipherStore::open_reader(path, key_source, limits)
  }
  #[cfg(test)]
  mod tests {
    use super::*;

    #[test]
    fn a_full_disk_is_told_apart_from_other_failures() {
      let full = SealedMoveError::Store(StoreError::Database("database or disk is full".into()));
      let no_room = SealedMoveError::Io(std::io::Error::from(std::io::ErrorKind::StorageFull));
      let locked = SealedMoveError::Store(StoreError::Database("database is locked".into()));

      assert!(is_disk_full(&full));
      assert!(is_disk_full(&no_room));
      assert!(!is_disk_full(&locked));
      assert!(!is_disk_full(&SealedMoveError::LogLeftBeside));
    }

    #[test]
    fn a_resumed_move_still_asks_for_room_to_finish() {
      let directory = std::env::temp_dir().join(format!("teamcraft-room-{}", std::process::id()));
      std::fs::create_dir_all(&directory).unwrap();
      let (sealed, target) = (directory.join("a.teamcraft.db"), directory.join("a.sqlcipher.db"));
      // Sparse: only the lengths count.
      let sized = |path: &Path, bytes: u64| std::fs::File::create(path).unwrap().set_len(bytes).unwrap();
      sized(&sealed, 2 << 30);
      // A copy as large as the sealed file: nothing is left to copy, but the finish needs room.
      sized(&sealed_move::temporary_path(&target), 2 << 30);

      let needed = needed_bytes(&sealed, &target);

      assert_eq!(needed, finishing_bytes(2 << 30));
      std::fs::remove_dir_all(&directory).unwrap();
    }
  }
}

#[cfg(any(target_os = "ios", feature = "sealed-store"))]
mod sealed {
  use std::path::Path;
  use std::sync::Arc;

  use teamcraft_core::store::{
    CommitJournal, SealedSqliteStore, SealedStoreLimits, StaticKeySource, StoreError,
  };

  use super::Prepared;

  /// File name of the store after the account: `<account>.teamcraft.db`.
  pub(crate) const STORE_FILE_SUFFIX: &str = "teamcraft.db";

  pub(crate) type Backend = SealedSqliteStore;
  pub(crate) type Limits = SealedStoreLimits;
  /// What each commit of the writer changed, for its readers' caches.
  pub(crate) type Commits = Arc<CommitJournal>;

  /// The main read thread's connection: the default caches.
  pub(crate) fn main_read_limits() -> Limits {
    SealedStoreLimits::default()
  }
  /// The caches of the open chat's read connection: it reads a few conversations' pages, not the
  /// whole chat list, so half the default (docs/performance.md, "Local store").
  pub(crate) const READ_LANE_LIMITS: Limits = SealedStoreLimits {
    max_entry_bytes: 4 * 1024 * 1024,
    max_message_bytes: 2 * 1024 * 1024,
    max_index_node_bytes: 1024 * 1024,
  };
  /// The segment prefetch's connection: it reads each message once, so small caches do.
  pub(crate) const SEGMENT_PLAN_LIMITS: Limits = SealedStoreLimits {
    max_entry_bytes: 1024 * 1024,
    max_message_bytes: 1024 * 1024,
    max_index_node_bytes: 512 * 1024,
  };

  /// No store of another format beside it.
  pub(crate) fn old_store_path(_data_dir: &Path, _account: &str) -> Option<std::path::PathBuf> {
    None
  }

  /// Nothing to move: the iOS app stays on the sealed store for now.
  pub(crate) fn prepare_store(
    _data_dir: &Path,
    _account: &str,
    _key_source: &StaticKeySource,
    _is_memory_constrained: bool,
  ) -> Result<Prepared, StoreError> {
    Ok(Prepared { is_moved: false })
  }

  /// The account's writing connection. A process short of memory never builds the catalog: a
  /// first push after an update would run it under the limit.
  pub(crate) fn open_writer(
    path: &Path,
    key_source: &StaticKeySource,
    is_memory_constrained: bool,
  ) -> Result<Backend, StoreError> {
    if is_memory_constrained {
      SealedSqliteStore::open_without_building(path, key_source, SealedStoreLimits::minimal())
    } else {
      SealedSqliteStore::open(path, key_source)
    }
  }

  pub(crate) fn after_open(_prepared: Prepared, _data_dir: &Path, _account: &str) {}

  /// The writer stages what each commit changed for its readers, if it has readers.
  pub(crate) fn publish_commits(writer: &Backend, has_readers: bool) -> Commits {
    let journal = CommitJournal::new();
    if has_readers {
      writer.publish_commits(Arc::clone(&journal));
    }
    journal
  }

  /// A connection that only reads, beside the writer, following its commits.
  pub(crate) fn open_reader(
    path: &Path,
    key_source: &StaticKeySource,
    limits: Limits,
    commits: &Commits,
  ) -> Result<Backend, StoreError> {
    SealedSqliteStore::open_reader(path, key_source, limits, Arc::clone(commits))
  }
}
