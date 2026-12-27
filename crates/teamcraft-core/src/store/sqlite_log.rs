//! The write-ahead log of the SQLite stores and its purge (docs/e2ee.md §4.3.1, §9.5): commits go
//! to the log, and old page versions are cleared from it by a truncating checkpoint, at once after
//! a deletion and at most every [`PURGE_INTERVAL`] after the many small saves of the MLS state.
//! Both stores purge on a connection and a thread of their own (`log_purger`): their read threads
//! have connections of their own (issue #1476), whose snapshots a purge on the writer's connection
//! would have to wait for.

use std::cell::Cell;
use std::ffi::c_int;
use std::time::Duration;

use rusqlite::Connection;
use rusqlite::hooks::Wal;
#[cfg(all(feature = "web-sqlite", target_arch = "wasm32"))]
use teamcraft_web_sqlite::rusqlite;

use super::StoreError;
use super::sql_group::sqlite_error;

/// Journal settings both SQLite stores open with. WAL: a commit appends to the log, so a write is
/// one sync instead of the rollback journal's create, two syncs of the journal, a sync of the
/// database and the journal's deletion (issue #972). `synchronous = NORMAL`: the log is synced at
/// checkpoints, not on every commit; a commit is still atomic and survives a crash of the app, and
/// only a power loss or OS crash may take back the last commits, which the client repairs like a
/// lost write (the sync reads what came after its cursors again, the outbox sends again with the
/// same idempotency key).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const LOG_PRAGMAS: &str = "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;";
/// The browser (store plan S6): WAL as natively, which on OPFS costs one sync per checkpoint
/// instead of the rollback journal's several per commit (about 5 times faster to write, PR
/// measurements). Its VFSs have no shared memory, so the one connection holds the file
/// exclusively (`locking_mode = EXCLUSIVE`, set before the key, `sqlite::BEFORE_KEY_PRAGMAS`) and
/// keeps the log's index in its own memory; it also keeps its page cache between transactions. The
/// worker has no thread for the purge: the connection truncates the log itself
/// (`sqlite::InlinePurge`).
#[cfg(target_arch = "wasm32")]
pub(crate) const LOG_PRAGMAS: &str =
  "PRAGMA locking_mode = EXCLUSIVE; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;";
/// The most often a debounced purge ([`super::LocalStore::purge_freed_soon`]) truncates the log: a
/// checkpoint costs two or three syncs, and the MLS storage is saved for every processed message.
/// Old snapshots can stay in the log this long while the app runs (docs/e2ee.md §4.3.1).
pub(crate) const PURGE_INTERVAL: Duration = Duration::from_secs(30);
/// Pages in the log from which on it is written back: SQLite's own default for its automatic
/// checkpoint.
pub(crate) const BACKFILL_PAGES: c_int = 1000;

thread_local! {
  /// Pages in the log after this thread's last commit on a connection with [`note_log_pages`], from
  /// SQLite's write-ahead log hook (which takes no state of its own); 0 once read.
  static LOG_PAGES: Cell<c_int> = const { Cell::new(0) };
}

/// `PRAGMA wal_checkpoint(TRUNCATE)` with the connection's own busy timeout; `true` only if it ran
/// to the end: not blocked by a reader or writer (`busy`) and every frame of the log written back.
pub(crate) fn checkpoint_truncate_now(connection: &Connection) -> Result<bool, StoreError> {
  let (busy, log_frames, checkpointed_frames): (i64, i64, i64) = connection
    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
      Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .map_err(sqlite_error)?;
  // Without a log (a database that is not in WAL mode) SQLite answers -1 for both counts.
  Ok(busy == 0 && log_frames == checkpointed_frames)
}

/// SQLite's write-ahead log hook on the writing connection, after each commit.
pub(crate) fn note_log_pages(_wal: &Wal, pages: c_int) -> rusqlite::Result<()> {
  LOG_PAGES.with(|cell| cell.set(pages));
  Ok(())
}

/// Pages in the log after the commit that just ended on this thread; 0 if it appended none.
pub(crate) fn take_log_pages() -> c_int {
  LOG_PAGES.with(|pages| pages.replace(0))
}
