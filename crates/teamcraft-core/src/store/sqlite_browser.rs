//! What the store does only in the browser: the purge of the write-ahead log in the commit and in
//! idle moments, its log hook, and what the writes came to. The policy of the purge is
//! [`InlinePurge`].

use std::ffi::c_int;
use std::time::Duration;

use futures_channel::mpsc::UnboundedReceiver;
use rusqlite::Connection;
use rusqlite::hooks::Wal;
#[cfg(feature = "web-sqlite")]
use teamcraft_web_sqlite::rusqlite;

use super::super::inline_purge::{IDLE_PAUSE, InlinePurge, MAX_LOG_PAGES};
use super::super::sqlite_log::{checkpoint_truncate_now, note_log_pages};
use super::{Inner, SqlCipherStore, StoreError, database_error};

/// What this connection's writes came to, for the browser's "unsaved changes" signal (e2ee.md §9.4):
/// its commits so far, and whether the last outermost group (or write) was lost since. A lost
/// group is rolled back whole; nothing retries it, the sync fetches again what it held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteHealth {
  pub commits: u32,
  pub has_lost: bool,
}

/// What a connection keeps for the browser beside what it keeps everywhere.
#[derive(Default)]
pub(super) struct BrowserState {
  /// The purge of the write-ahead log, on this connection ([`InlinePurge`]).
  pub(super) purge: InlinePurge,
  /// Wakes the task that runs purges in idle moments; `None` without one
  /// ([`SqlCipherStore::purge_when_idle`]).
  maybe_idle_wake: Option<IdleWake>,
  /// What the writes came to ([`SqlCipherStore::write_health`]).
  pub(super) health: WriteHealth,
}

/// The way to the task that runs purges in idle moments (`browser::idle_purge`).
struct IdleWake {
  sender: futures_channel::mpsc::UnboundedSender<()>,
  /// When the task looks again by itself; `None` while nothing was due.
  maybe_looks_at: Option<web_time::Instant>,
}

impl SqlCipherStore {
  /// What this connection's writes came to: commits so far, and whether a group was lost since the
  /// last commit (the browser's "unsaved changes" signal, `browser::WebStore::flush`).
  pub fn write_health(&self) -> WriteHealth {
    self.lock().browser.health
  }

  /// Forgets a lost group (the reason it was lost went away): the next look is healthy until the
  /// next loss.
  pub fn forget_lost_writes(&self) {
    self.lock().browser.health.has_lost = false;
  }

  /// From now on due purges, and the write-back of a long log, wait for a moment without writes,
  /// which the caller finds: it calls [`Self::purge_when_idle`] now, after the time that answers, and
  /// at each word of this answer (a purge became due earlier). SQLite's automatic checkpoint, which
  /// ran in a commit, goes; the log's bound stays in the commit ([`MAX_LOG_PAGES`]). The answer ends
  /// with the store.
  pub(in crate::store) fn leave_purges_to_idle(&self) -> Result<UnboundedReceiver<()>, StoreError> {
    let mut inner = self.lock();
    // Before the hook: setting the pragma replaces the connection's hook.
    inner
      .connection
      .execute_batch("PRAGMA wal_autocheckpoint = 0;")
      .map_err(database_error)?;
    inner.connection.wal_hook(Some(bound_log));
    inner.browser.purge.wait_for_idle();
    let (sender, woken) = futures_channel::mpsc::unbounded();
    inner.browser.maybe_idle_wake = Some(IdleWake {
      sender,
      maybe_looks_at: None,
    });
    Ok(woken)
  }

  /// Runs the purge that is due if the moment is idle; how long to wait before asking again, or
  /// `None` if nothing is due any more.
  pub(in crate::store) fn purge_when_idle(&self) -> Option<Duration> {
    let mut inner = self.lock();
    let is_idle = !inner.group.is_open();
    if is_idle && inner.browser.purge.next_idle_run(web_time::Instant::now()) == Some(Duration::ZERO) {
      if Self::truncate_log(&mut inner) {
        Self::begin_log(&inner.connection);
      } else {
        inner.browser.purge.note_idle_failure(web_time::Instant::now());
      }
    }
    let now = web_time::Instant::now();
    let maybe_wait = if is_idle {
      inner.browser.purge.next_idle_run(now)
    } else {
      Some(IDLE_PAUSE)
    };
    if let Some(wake) = &mut inner.browser.maybe_idle_wake {
      wake.maybe_looks_at = maybe_wait.map(|wait| now + wait);
    }
    maybe_wait
  }

  /// The page is hidden or goes away: a debounced purge or a long log's write-back whose time has
  /// come runs now, since nobody waits for the store and an idle moment may not come any more.
  pub(in crate::store) fn purge_when_hidden(&self) {
    let mut inner = self.lock();
    inner.browser.purge.request_soon(web_time::Instant::now());
    if !inner.group.is_open() {
      Self::purge_if_due(&mut inner);
      Self::wake_idle_runner(&mut inner);
    }
  }

  /// Asks for a purge ([`InlinePurge`]), which runs here only if it must not wait.
  pub(super) fn purge_inline(&self, request: impl FnOnce(&mut InlinePurge)) {
    let mut inner = self.lock();
    request(&mut inner.browser.purge);
    if !inner.group.is_open() {
      Self::purge_in_commit(&mut inner);
    }
  }

  /// Outside a group of writes: runs the purge that must not wait, and leaves the others to the
  /// next idle moment.
  pub(super) fn purge_in_commit(inner: &mut Inner) {
    if inner.browser.purge.is_due_in_commit(web_time::Instant::now()) {
      Self::truncate_log(inner);
    }
    Self::wake_idle_runner(inner);
  }

  pub(super) fn purge_if_due(inner: &mut Inner) {
    if inner.browser.purge.is_due(web_time::Instant::now()) {
      Self::truncate_log(inner);
    }
  }

  /// Tells the task of the idle moments about a purge that is due before it looks again.
  fn wake_idle_runner(inner: &mut Inner) {
    let now = web_time::Instant::now();
    if let Some(wait) = inner.browser.purge.next_idle_run(now)
      && let Some(wake) = &mut inner.browser.maybe_idle_wake
      && wake.maybe_looks_at.is_none_or(|looks_at| now + wait < looks_at)
      // Without a receiver nobody runs idle purges; the bounds in the commit hold.
      && wake.sender.unbounded_send(()).is_ok()
    {
      wake.maybe_looks_at = Some(now + wait);
    }
  }

  /// Begins the truncated log with a write that changes nothing: SQLite syncs a new log's header
  /// with its first commit, which would otherwise be the next send.
  fn begin_log(connection: &Connection) {
    let begun = connection
      .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
      .and_then(|version| connection.execute_batch(&format!("PRAGMA user_version = {version}")));
    if let Err(error) = begun {
      // The next commit begins it then, and reports what is wrong.
      tracing::debug!(%error, "could not begin the local store's log again");
    }
  }

  /// Truncates the log, outside a group of writes; whether it did. A failed or incomplete purge
  /// stays due.
  fn truncate_log(inner: &mut Inner) -> bool {
    match checkpoint_truncate_now(&inner.connection) {
      Ok(true) => {
        inner.browser.purge.note_purged(web_time::Instant::now());
        return true;
      },
      Ok(false) => tracing::debug!("the local store's log purge didn't finish; it stays due"),
      Err(error) => tracing::warn!(%error, "could not purge the local store's log; it stays due"),
    }
    false
  }
}

/// The log hook of a store whose purges wait for idle moments: notes the log's length, and at
/// [`MAX_LOG_PAGES`] writes it back in the commit, as SQLite's automatic checkpoint does (the next
/// commit then begins the log again).
fn bound_log(log: &Wal, pages: c_int) -> rusqlite::Result<()> {
  if pages < MAX_LOG_PAGES {
    return note_log_pages(log, pages);
  }
  match log.checkpoint() {
    Ok(()) => note_log_pages(log, 0),
    Err(error) => {
      // Not the commit's failure, which is in the log: the next one tries again.
      tracing::debug!(%error, "could not write the local store's log back in a commit");
      note_log_pages(log, pages)
    },
  }
}
