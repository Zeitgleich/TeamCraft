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

#[cfg(target_os = "ios")]
pub(crate) use sealed::*;
#[cfg(not(target_os = "ios"))]
pub(crate) use sqlcipher::*;

/// The listener of [`set_store_move_listener`], if the app set one.
static MOVE_LISTENER: Mutex<Option<Arc<dyn StoreMoveListener>>> = Mutex::new(None);

/// Told how the move of the local store to its new format gets on (Android, once after the update
/// that brought SQLCipher). Called on the thread that opens the store, a few times a second at
/// most: implementations note the value and hand over to their UI thread.
#[uniffi::export(with_foreign)]
pub trait StoreMoveListener: Send + Sync {
  /// `Some(percent)` while the move runs, from 0 to 100; `None` once it ended, however it did.
  fn on_store_move(&self, maybe_percent: Option<u8>);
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

#[cfg(not(target_os = "ios"))]
mod sqlcipher {
  use std::path::{Path, PathBuf};

  use teamcraft_core::store::sealed_move::{self, MoveOutcome, MoveProgress, SealedMoveError};
  use teamcraft_core::store::{SqlCipherLimits, SqlCipherStore, StaticKeySource, StoreError};

  use super::{MOVE_LISTENER, PoisonError};

  /// File name of the store after the account: `<account>.sqlcipher.db`.
  pub(crate) const STORE_FILE_SUFFIX: &str = "sqlcipher.db";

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
  ) -> Result<(), StoreError> {
    if is_memory_constrained {
      return Ok(());
    }
    let sealed = sealed_store_path(data_dir, account);
    let target = super::store_path(data_dir, account);
    let mut last_percent = None;
    let mut progress = |progress: MoveProgress| {
      let percent = progress.percent();
      if last_percent != Some(percent) {
        last_percent = Some(percent);
        tell_move(Some(percent));
      }
    };
    let outcome = sealed_move::move_sealed_store(&sealed, &target, key_source, &mut progress);
    if last_percent.is_some() {
      tell_move(None);
    }
    match outcome {
      Ok(MoveOutcome::Moved(_) | MoveOutcome::AlreadyMoved | MoveOutcome::NoSealedStore) => Ok(()),
      // Unreadable with this key: the app offers to set it aside (issue #414).
      Err(SealedMoveError::Store(error)) => Err(error),
      // The sealed store stays as it was; the next open tries again.
      Err(error) => Err(StoreError::Database(error.to_string())),
    }
  }

  /// Tells the app's listener, if there is one.
  fn tell_move(maybe_percent: Option<u8>) {
    let maybe_listener = MOVE_LISTENER
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone();
    if let Some(listener) = maybe_listener {
      listener.on_store_move(maybe_percent);
    }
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
  /// open, which removes it then.
  pub(crate) fn after_open(data_dir: &Path, account: &str) {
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
}

#[cfg(target_os = "ios")]
mod sealed {
  use std::path::Path;
  use std::sync::Arc;

  use teamcraft_core::store::{
    CommitJournal, SealedSqliteStore, SealedStoreLimits, StaticKeySource, StoreError,
  };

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
  ) -> Result<(), StoreError> {
    Ok(())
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

  pub(crate) fn after_open(_data_dir: &Path, _account: &str) {}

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
