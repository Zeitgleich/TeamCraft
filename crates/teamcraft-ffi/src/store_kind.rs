//! The local store the app runs on (e2ee.md §9.2): SQLCipher on Android and iOS (and on Linux, for
//! the tests). On iOS the file keeps SQLite's header in plaintext (#2528, [`key_source`]); the
//! test feature `ios-store` builds that on Linux, so the engine's tests also run on what iOS
//! ships.
//!
//! Both apps ran on the sealed store before (store plans S3, S4, docs/unread-model.md §9): the first
//! open after the update moves it ([`prepare_store`], `teamcraft_core::store::sealed_move`),
//! telling the app how far it got ([`set_store_move_listener`]). The iOS app pauses a move while it
//! is in the background ([`set_store_moves_paused`]).

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use teamcraft_core::store::sealed_move::{self, MoveOutcome, MoveProgress, SealedMoveError};
use teamcraft_core::store::{SqlCipherLimits, SqlCipherStore, StaticKeySource, StoreError};
use teamcraft_crypto::secret::SymmetricKey;

/// File name of the store after the account: `<account>.sqlcipher.db`.
pub(crate) const STORE_FILE_SUFFIX: &str = "sqlcipher.db";
/// Room for the copy's log between two write-backs (16 batches of 4,096 records).
const MOVE_LOG_BYTES: u64 = 64 * 1024 * 1024;
/// [`REPORTED_FREE_BYTES`] before the app reported any.
const FREE_BYTES_NOT_REPORTED: u64 = u64::MAX;
/// The crypto library SQLCipher is built on here (`PRAGMA cipher_provider`): CommonCrypto on Apple
/// platforms (no OpenSSL in the app, e2ee.md §9.2), OpenSSL elsewhere.
const CRYPTO_PROVIDER: &str = if cfg!(target_vendor = "apple") {
  "commoncrypto"
} else {
  "openssl"
};

pub(crate) type Backend = SqlCipherStore;
pub(crate) type Limits = SqlCipherLimits;

/// The caches of the open chat's and the push lane's read connections: they read a few
/// conversations' pages, not the whole chat list (docs/performance.md, "Local store").
pub(crate) const READ_LANE_LIMITS: Limits = SqlCipherLimits {
  max_page_cache_bytes: 1024 * 1024,
};
/// The segment prefetch's connection: it reads each message once, so a small cache does.
pub(crate) const SEGMENT_PLAN_LIMITS: Limits = SqlCipherLimits {
  max_page_cache_bytes: 256 * 1024,
};

/// The listener of [`set_store_move_listener`], if the app set one.
static MOVE_LISTENER: Mutex<Option<Arc<dyn StoreMoveListener>>> = Mutex::new(None);
/// Set while the app asks moves to wait ([`set_store_moves_paused`]).
static MOVES_PAUSED: AtomicBool = AtomicBool::new(false);
/// The free space the iOS app last reported ([`set_free_storage_bytes`]).
static REPORTED_FREE_BYTES: AtomicU64 = AtomicU64::new(FREE_BYTES_NOT_REPORTED);

/// Told how the move of the local store to its new format gets on (once after the update that
/// brought SQLCipher). Called on the thread that opens the store, a few times a second at most:
/// implementations note the value and hand over to their UI thread.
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
  /// The store at the store path came from a move: an old store beside it is a leftover.
  is_moved: bool,
}

/// SQLCipher's readers learn of commits from the database itself; nothing is handed around.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Commits;

/// Tells the app's listener, if there is one.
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
/// the first open.
#[uniffi::export]
pub fn set_store_move_listener(maybe_listener: Option<Arc<dyn StoreMoveListener>>) {
  *MOVE_LISTENER.lock().unwrap_or_else(PoisonError::into_inner) = maybe_listener;
}

/// Pauses (or lets go on) the move of the local store to its new format. The iOS app pauses it
/// whenever it is not in the foreground, also at a launch into the background: a suspended app that
/// holds a lock in the shared container is killed (0xdead10cc, #2528), and a large move outlasts
/// the background time iOS grants. A move under way stops after the chunk it is copying (well
/// under a second on a phone) and its open fails; what it copied stays, and the next open after the
/// pause is lifted goes on from there. A store that needs no move opens as ever.
#[uniffi::export]
pub fn set_store_moves_paused(is_paused: bool) {
  MOVES_PAUSED.store(is_paused, Ordering::Relaxed);
  tracing::info!(is_paused, "store moves paused");
}

/// Tells the free space for the app's important data (iOS: `volumeAvailableCapacityForImportantUsage`,
/// which counts what iOS frees on demand), so a move that can't fit is refused before it fills the
/// disk ([`StoreMoveState::NeedsSpace`]). The iOS app reports it before the store opens. Android
/// reads the file system itself; elsewhere ignored.
#[uniffi::export]
pub fn set_free_storage_bytes(free_bytes: u64) {
  REPORTED_FREE_BYTES.store(free_bytes, Ordering::Relaxed);
}

/// The key source of the account's store: on iOS with SQLite's header in plaintext (e2ee.md §9.2,
/// #2528), so iOS knows the file as a database; its salt is derived from the key
/// (`teamcraft_crypto::local_store::sqlcipher_file_salt`). Android keeps SQLCipher's own header.
pub(crate) fn key_source(key: SymmetricKey) -> StaticKeySource {
  if cfg!(any(target_os = "ios", feature = "ios-store")) {
    StaticKeySource::with_plaintext_header(key)
  } else {
    StaticKeySource::new(key)
  }
}

/// The account's store file in `data_dir`.
pub(crate) fn store_path(data_dir: &Path, account: &str) -> PathBuf {
  data_dir.join(format!("{account}.{STORE_FILE_SUFFIX}"))
}

/// The files of the account's store that are set aside when it can't be read (issue #414): the
/// store, and the sealed store it may still be moving from.
pub(crate) fn store_paths_to_set_aside(data_dir: &Path, account: &str) -> Vec<PathBuf> {
  vec![
    store_path(data_dir, account),
    sealed_store_path(data_dir, account),
  ]
}

/// The main read thread's connection: SQLite's default page cache.
pub(crate) fn main_read_limits() -> Limits {
  SqlCipherLimits::default()
}

/// The store the app ran on before SQLCipher (Android up to store plan S3, iOS up to S4).
pub(crate) fn sealed_store_path(data_dir: &Path, account: &str) -> PathBuf {
  data_dir.join(format!("{account}.teamcraft.db"))
}

/// Brings the account's store to SQLCipher before it opens: moves a sealed store left by an
/// earlier version, or goes on with a move that was interrupted. Not in a process short of
/// memory (the iOS notification extension), which leaves the move to the app: its open finds no
/// store yet and fails, as before the first sign-in. While moves are paused
/// ([`set_store_moves_paused`]) a store that still has to move doesn't open.
pub(crate) fn prepare_store(
  data_dir: &Path,
  account: &str,
  key_source: &StaticKeySource,
  is_memory_constrained: bool,
) -> Result<Prepared, StoreError> {
  let sealed = sealed_store_path(data_dir, account);
  let target = store_path(data_dir, account);
  if is_memory_constrained || MOVES_PAUSED.load(Ordering::Relaxed) {
    // Checked here, so an open that may not move never reaches the files: the extension's own
    // open of a missing store would fail too, but as a damaged store.
    if is_move_due(&sealed, &target)? {
      return Err(paused());
    }
    return Ok(Prepared { is_moved: false });
  }
  check_room(data_dir, &sealed, &target)?;
  let lock = move_lock_path(data_dir, account)?;
  let mut maybe_last_percent = None;
  let mut progress = |progress: MoveProgress| {
    let percent = progress.percent();
    if maybe_last_percent != Some(percent) {
      maybe_last_percent = Some(percent);
      tell_move(StoreMoveState::Moving { percent });
    }
    if MOVES_PAUSED.load(Ordering::Relaxed) {
      ControlFlow::Break(())
    } else {
      ControlFlow::Continue(())
    }
  };
  let outcome = sealed_move::move_sealed_store(&sealed, &target, &lock, key_source, &mut progress);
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
    // Never "unreadable": the store is fine, the app opens it again in the foreground.
    Err(SealedMoveError::Paused) => Err(paused()),
    // The sealed store stays as it was; the next open tries again.
    Err(error) => Err(StoreError::Database(error.to_string())),
  }
}

/// Where the moves of the account's store take their lock ([`sealed_move::move_sealed_store`]). On
/// iOS in the app's own container, not beside the store: the lock file is no database, and a
/// suspended app holding a lock on it in the shared App Group container is killed (#2528), e.g.
/// when its background time runs out during a move's finish. The notification extension shares only
/// that container, but never moves (it refuses while a move is due), so it needs no lock.
/// Elsewhere beside the store.
pub(crate) fn move_lock_path(data_dir: &Path, account: &str) -> Result<PathBuf, StoreError> {
  let target = store_path(data_dir, account);
  let Some(folder) = private_folder(data_dir)? else {
    return Ok(sealed_move::move_lock_beside(&target));
  };
  std::fs::create_dir_all(&folder)
    .map_err(|error| StoreError::Database(format!("creating the folder of the move lock: {error}")))?;
  Ok(folder.join(format!("{account}.{STORE_FILE_SUFFIX}.move-lock")))
}

/// The app's own container on iOS: `Library/Caches` under `HOME`, which iOS sets to the app's
/// sandbox (`NSHomeDirectory()`), never to the App Group container.
#[cfg(target_os = "ios")]
fn private_folder(_data_dir: &Path) -> Result<Option<PathBuf>, StoreError> {
  let home = std::env::var_os("HOME")
    .ok_or_else(|| StoreError::Database("no private folder for the local store's move lock".into()))?;
  Ok(Some(PathBuf::from(home).join("Library").join("Caches")))
}

/// Tests of the iOS store (`ios-store`): a folder beside the data folder stands for the app's own
/// container.
#[cfg(all(feature = "ios-store", not(target_os = "ios")))]
fn private_folder(data_dir: &Path) -> Result<Option<PathBuf>, StoreError> {
  Ok(Some(side_file(data_dir, ".private")))
}

/// Android: the store's folder is the app's own.
#[cfg(not(any(target_os = "ios", feature = "ios-store")))]
fn private_folder(_data_dir: &Path) -> Result<Option<PathBuf>, StoreError> {
  Ok(None)
}

/// Whether the store at `target` still has to come from the sealed store: a move begun, or one
/// about to begin.
fn is_move_due(sealed: &Path, target: &Path) -> Result<bool, StoreError> {
  let io_error = |error: std::io::Error| StoreError::Database(format!("checking the local store: {error}"));
  Ok(!target.try_exists().map_err(io_error)? && sealed.try_exists().map_err(io_error)?)
}

/// The open refused while the move waits for the app in the foreground ([`set_store_moves_paused`],
/// or a process that never moves).
fn paused() -> StoreError {
  tracing::info!("the move of the local store waits for the app in the foreground");
  StoreError::Database("the move of the local store is paused".into())
}

/// Refuses a move the disk has no room for, telling the app how much to free. At its peak (the
/// indexes built again at the end, in the log before its last write-back) the copy and its log
/// took 70 % of the sealed file (300,000 messages); the search index left behind only lowers it.
/// So three quarters of it, and the log between two write-backs ([`MOVE_LOG_BYTES`]). Both files
/// exist until the move is done. A move under way needs only what is left of it, but never less
/// than its finish takes ([`finishing_bytes`]).
fn check_room(data_dir: &Path, sealed: &Path, target: &Path) -> Result<(), StoreError> {
  if !is_move_due(sealed, target)? {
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
/// then finds out by trying; one that finds the disk full stops, keeps its copy and asks for room,
/// [`StoreMoveState::NeedsSpace`]).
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

/// iOS: what the app reported ([`set_free_storage_bytes`]). The file system's own free space
/// leaves out what iOS frees on demand (caches, purgeable files) and would refuse moves that fit.
#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn free_bytes(_folder: &Path) -> Option<u64> {
  match REPORTED_FREE_BYTES.load(Ordering::Relaxed) {
    FREE_BYTES_NOT_REPORTED => None,
    free_bytes => Some(free_bytes),
  }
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
  let store = if is_memory_constrained {
    SqlCipherStore::open_without_building(path, key_source, SqlCipherLimits::minimal())
  } else {
    SqlCipherStore::open(path, key_source)
  }?;
  check_crypto_provider(&store);
  Ok(store)
}

/// Logs the crypto library SQLCipher runs on, once per open, and flags one that isn't
/// [`CRYPTO_PROVIDER`]: a build that picked up an OpenSSL from its environment (e2ee.md §9.2).
fn check_crypto_provider(store: &Backend) {
  match store.cipher_provider() {
    Ok(provider) if provider == CRYPTO_PROVIDER => {
      tracing::info!(%provider, "local store crypto provider");
    },
    Ok(provider) => {
      tracing::warn!(%provider, expected = CRYPTO_PROVIDER, "local store on an unexpected crypto provider");
      debug_assert!(false, "SQLCipher runs on {provider}, not {CRYPTO_PROVIDER}");
    },
    Err(error) => tracing::warn!(%error, "could not read the local store's crypto provider"),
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
  match move_lock_path(data_dir, account) {
    Ok(lock) => {
      if let Err(error) = sealed_move::remove_move_lock(&lock) {
        tracing::debug!(%error, "could not remove the local store's move lock");
      }
    },
    Err(error) => tracing::debug!(%error, "no move lock to remove"),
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
