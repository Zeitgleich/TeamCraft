//! The purge of the SQLite stores' write-ahead log on a connection and a thread of its own
//! (issue #1684, docs/e2ee.md §4.3.1, §9.5): the sealed store's and the SQLCipher store's.
//!
//! A truncating checkpoint can only finish when no connection holds a snapshot that still reads
//! from the log. The app's read threads read through connections of their own (issue #1476), so it
//! used to fail most of the time, and each try ran on the writing connection, under its lock: every
//! write, and every read that needed the writer, waited for its syncs (1.0.29, #1657, #1678).
//!
//! Now the writer, the readers and the purge share a [`LogPurge`]. Every connection of the store in
//! this process reports when its transactions begin and end, so the purge knows when they are
//! idle, which is the earliest moment a truncation can succeed. The purge thread then truncates on
//! its own connection, which never waits for a lock: nothing else waits for it either, apart from
//! SQLite's own lock on the log for the moment of the truncation.
//!
//! The bound: a purge that is due runs at most [`LogPurgeLimits::max_delay`] late. When readers
//! never go idle for that long, new groups of writes are held back: with no new commit, every read
//! that begins after the log was written back reads from the database file alone (SQLite gives it
//! read mark 0), so the readers that pin the log only get fewer, and the truncation follows as soon
//! as the reads open at that moment end. Reads are never held back.
//!
//! The thread also takes over SQLite's automatic checkpoint (issue #1681): on the writer it ran
//! inside the commit that crossed [`BACKFILL_PAGES`], two syncs under the writer's lock. The writer
//! turns it off and asks for a passive checkpoint here instead, which waits for nobody.
//!
//! The truncation holds SQLite's write lock through its syncs, as long as the disk takes. The
//! writing connection's groups of writes take turns with it here ([`LogPurge::write_turn`]) instead
//! of waiting for that lock in SQLite, whose busy timeout would refuse a write with `database is
//! locked` once a slow sync outlasted it (issue #2651).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_int;
use std::fmt;
use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use rusqlite::hooks::Wal;
use rusqlite::{Connection, OpenFlags};
#[cfg(all(feature = "web-sqlite", target_arch = "wasm32"))]
use teamcraft_web_sqlite::rusqlite;

use super::StoreError;
use super::closing_connection::ClosingConnection;
use super::sql_group::sqlite_error;
use super::sqlite_log::{LOG_PRAGMAS, PURGE_INTERVAL, checkpoint_truncate_now};

/// Pages in the log after which a commit asks for a passive checkpoint: SQLite's own default for
/// its automatic checkpoint.
const BACKFILL_PAGES: c_int = 1000;
/// The default of [`LogPurgeLimits::max_delay`]: how late a due purge may run while readers keep
/// the log. Short against the time somebody needs to take a phone and copy its files, long against
/// a read group's length, so writes are rarely held back.
pub const DEFAULT_MAX_PURGE_DELAY: Duration = Duration::from_secs(10);
/// After a try that could not truncate although no connection of this process had a transaction
/// open (another process reads: the iOS notification extension), the next try waits this long.
const IDLE_RETRY_PAUSE: Duration = Duration::from_millis(500);
/// The longest a group of writes is held back for an overdue purge. A safety valve, not the
/// normal case: a read that waits for a held-back write (through a channel the store can't see)
/// would otherwise never end. Reaching it is logged.
const MAX_WRITE_HOLD: Duration = Duration::from_secs(5);
/// A truncation that held the writer this long, or a group of writes held back this long for an
/// overdue purge, is logged: like a long group of writes, every write waited for it.
const LONG_TRUNCATION: Duration = super::sql_group::LONG_GROUP;

/// The purge's timing (docs/e2ee.md §4.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogPurgeLimits {
  /// The most often a debounced purge ([`super::LocalStore::purge_freed_soon`]) runs.
  pub debounce: Duration,
  /// How late a due purge may run while readers keep the log, before new groups of writes are
  /// held back for it.
  pub max_delay: Duration,
}

/// The purge thread of a writing connection; dropping it runs a last purge that is due and stops
/// the thread.
pub(crate) struct LogPurger {
  purge: Arc<LogPurge>,
  maybe_thread: Option<JoinHandle<()>>,
  // The browser's store has no log purge: a measurement it never makes stays out of its download.
  #[cfg(not(target_arch = "wasm32"))]
  volume: VolumeCount,
}

/// What the writing connection appended to the write-ahead log since it opened: the commits that
/// reached it and their pages ([`super::SqlCipherStore::log_volume`]). What a write costs the disk
/// (issue #2610: commits and bytes per received message).
#[cfg(all(feature = "sqlcipher", not(target_arch = "wasm32")))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogVolume {
  /// Commits that appended pages to the log.
  pub commits: u64,
  /// Pages they appended; each is a frame of the page and a 24-byte header in the log.
  pub pages: u64,
}

/// [`LogVolume`] as [`LogPurger::after_commit`] counts it, on the committing thread.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct VolumeCount {
  commits: AtomicU64,
  pages: AtomicU64,
  /// Pages in the log after the last commit: the next commit appended what is beyond them, or all
  /// of the log once a checkpoint started it again.
  last_log_pages: AtomicI64,
}

/// What the store's connections in this process share about the log: their open transactions and
/// the purge that is due.
pub(crate) struct LogPurge {
  schedule: Mutex<Schedule>,
  /// Raised whenever the schedule changes in a way a waiting thread may care about.
  changed: Condvar,
  #[cfg(all(test, not(target_arch = "wasm32")))]
  hold: truncation_hold::Hold,
}

/// An open transaction of one of the store's connections, from [`LogPurge::transaction_began`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ticket(u64);

/// A group of writes of the writing connection, from before it takes SQLite's write lock until it
/// ended ([`LogPurge::write_turn`]): no truncation begins while one is held.
pub(crate) struct WriteTurn {
  purge: Arc<LogPurge>,
}

/// The purge's truncation of the log, from before it takes SQLite's write lock until it ended
/// ([`LogPurge::begin_truncation`]): groups of writes wait for it.
struct Truncation<'a> {
  purge: &'a LogPurge,
}

/// The state of the purge, under [`LogPurge::schedule`].
struct Schedule {
  limits: LogPurgeLimits,
  /// Open transactions by ticket, in the order they began, with the thread that began them.
  open: BTreeMap<u64, ThreadId>,
  next_ticket: u64,
  maybe_due: Option<Due>,
  /// Asked for while a checkpoint ran: it may not cover writes committed after it began.
  maybe_due_next: Option<Due>,
  /// A write freed a secret since the last purge ([`LogPurge::note_freed`]): its old copy may be in
  /// the log, and [`LogPurge::request_now_if_pending`] purges for it (issue #2609).
  has_freed: bool,
  /// Freed while a checkpoint ran: it may not cover that write.
  has_freed_next: bool,
  is_checkpointing: bool,
  /// Tickets below this were open when the last try began.
  attempt_ticket: u64,
  /// A transaction that was open when the last try began has ended since.
  has_ended_since_attempt: bool,
  /// When the last try that failed began.
  maybe_last_attempt: Option<Instant>,
  maybe_last_purge: Option<Instant>,
  /// The due purge is overdue: groups of writes wait for it ([`LogPurge::wait_before_writes`]).
  is_holding_writes: bool,
  is_closing: bool,
  has_tried_closing: bool,
  /// The log grew past [`BACKFILL_PAGES`] since the last checkpoint.
  is_backfill_due: bool,
  /// Groups of writes of the writing connection that hold their [`WriteTurn`]: open, or about to
  /// take SQLite's write lock. A truncation doesn't begin while there are any.
  writes: u32,
  /// The purge truncates the log, holding SQLite's write lock: groups of writes wait for it in
  /// [`LogPurge::write_turn`].
  is_truncating: bool,
  #[cfg(test)]
  backfills: u32,
  /// Tries that could not truncate the log.
  #[cfg(test)]
  failed_tries: u32,
  /// Groups of writes waiting for a truncation now.
  #[cfg(test)]
  waiting_writes: u32,
}

/// When a due purge may run, and when it must.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Due {
  earliest: Instant,
  deadline: Instant,
}

/// What the purge thread does next.
#[derive(Debug, PartialEq, Eq)]
enum Step {
  Checkpoint,
  /// A passive checkpoint: writes the log back as far as the readers allow, truncates nothing.
  Backfill,
  /// Until the schedule changes, or at most this long.
  Wait(Option<Duration>),
  Stop,
}

/// The purges of this process, by database path: a reading connection, opened after the writing
/// one, reports its transactions to the writer's purge.
static PURGES: Mutex<Vec<(String, Weak<LogPurge>)>> = Mutex::new(Vec::new());

thread_local! {
  /// Pages in the log after this thread's last commit on a writing connection, from SQLite's
  /// write-ahead log hook (which takes no state of its own); 0 once read.
  static LOG_PAGES: Cell<c_int> = const { Cell::new(0) };
}

impl Default for LogPurgeLimits {
  fn default() -> Self {
    Self {
      debounce: PURGE_INTERVAL,
      max_delay: DEFAULT_MAX_PURGE_DELAY,
    }
  }
}

impl LogPurger {
  /// Opens the purge's connection to the database at `path` (as the writer opened it, a `file:`
  /// URI included), lets `unlock` key it (SQLCipher) before anything is read, and starts its
  /// thread. A purge is due at once: a crash may have left a log that still holds a deleted key's
  /// pages.
  pub(crate) fn start(
    path: &Path,
    unlock: impl FnOnce(&Connection) -> Result<(), StoreError>,
  ) -> Result<Self, StoreError> {
    // Closes in its turn among the store's connections when the thread ends (issue #2542).
    let connection = ClosingConnection::new(open_connection(path, unlock)?);
    let purge = Arc::new(LogPurge::new(LogPurgeLimits::default()));
    purge.request_now();
    let thread_purge = Arc::clone(&purge);
    let thread = thread::Builder::new()
      .name("store-log-purge".into())
      .spawn(move || {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        truncation_hold::install(&thread_purge, &connection);
        run(&thread_purge, &connection);
      })
      .map_err(|error| StoreError::Database(format!("log purge thread: {error}")))?;
    register(path, &purge);
    Ok(Self {
      purge,
      maybe_thread: Some(thread),
      #[cfg(not(target_arch = "wasm32"))]
      volume: VolumeCount::default(),
    })
  }

  pub(crate) fn purge(&self) -> &Arc<LogPurge> {
    &self.purge
  }

  /// Turns SQLite's automatic checkpoint off on the writing `connection`: [`Self::after_commit`]
  /// hands it to the purge's thread.
  pub(crate) fn take_over_checkpoints(connection: &Connection) -> Result<(), StoreError> {
    // Before the hook: setting the pragma replaces the connection's hook.
    connection
      .execute_batch("PRAGMA wal_autocheckpoint = 0;")
      .map_err(sqlite_error)?;
    connection.wal_hook(Some(note_log_pages));
    Ok(())
  }

  /// After a commit on the writing connection, on the thread that committed: asks for a passive
  /// checkpoint once the log is long.
  pub(crate) fn after_commit(&self) {
    let log_pages = LOG_PAGES.with(|pages| pages.replace(0));
    #[cfg(not(target_arch = "wasm32"))]
    self.volume.note(log_pages);
    if log_pages >= BACKFILL_PAGES {
      self.purge.request_backfill();
    }
  }

  /// What the writing connection appended to the log since it opened.
  #[cfg(all(feature = "sqlcipher", not(target_arch = "wasm32")))]
  pub(crate) fn log_volume(&self) -> LogVolume {
    LogVolume {
      commits: self.volume.commits.load(Ordering::Relaxed),
      pages: self.volume.pages.load(Ordering::Relaxed),
    }
  }
}

impl Drop for LogPurger {
  fn drop(&mut self) {
    {
      let mut schedule = self.purge.lock();
      schedule.is_closing = true;
    }
    self.purge.changed.notify_all();
    if let Some(thread) = self.maybe_thread.take()
      && thread.join().is_err()
    {
      tracing::warn!("the log purge thread panicked");
    }
  }
}

#[cfg(not(target_arch = "wasm32"))]
impl VolumeCount {
  /// A commit left `log_pages` pages in the log (0: it appended none, SQLite's hook didn't run).
  fn note(&self, log_pages: c_int) {
    if log_pages <= 0 {
      return;
    }
    let log_pages = i64::from(log_pages);
    let last = self.last_log_pages.swap(log_pages, Ordering::Relaxed);
    let appended = if log_pages > last {
      log_pages - last
    } else {
      log_pages
    };
    self.commits.fetch_add(1, Ordering::Relaxed);
    self
      .pages
      .fetch_add(u64::try_from(appended).unwrap_or(0), Ordering::Relaxed);
  }
}

impl LogPurge {
  fn new(limits: LogPurgeLimits) -> Self {
    Self {
      schedule: Mutex::new(Schedule::new(limits)),
      changed: Condvar::new(),
      #[cfg(all(test, not(target_arch = "wasm32")))]
      hold: truncation_hold::Hold::default(),
    }
  }

  /// The purge of the writer opened at `path` in this process, for a connection that only reads.
  pub(crate) fn of_database(path: &Path) -> Option<Arc<Self>> {
    let key = path.to_string_lossy();
    lock_ignoring_poison(&PURGES)
      .iter()
      .rev()
      .filter(|(registered, _)| *registered == key)
      .find_map(|(_, purge)| purge.upgrade())
  }

  pub(crate) fn set_limits(&self, limits: LogPurgeLimits) {
    self.lock().limits = limits;
    self.changed.notify_all();
  }

  /// A purge as soon as the readers allow (a deleted key).
  pub(crate) fn request_now(&self) {
    let now = Instant::now();
    let mut schedule = self.lock();
    let due = Due {
      earliest: now,
      deadline: now + schedule.limits.max_delay,
    };
    schedule.add_due(due);
    drop(schedule);
    self.changed.notify_all();
  }

  /// A purge at most every [`LogPurgeLimits::debounce`] (the MLS state, saved for every message).
  pub(crate) fn request_soon(&self) {
    let now = Instant::now();
    let mut schedule = self.lock();
    let earliest = schedule
      .maybe_last_purge
      .map_or(now, |last| (last + schedule.limits.debounce).max(now));
    let due = Due {
      earliest,
      deadline: earliest + schedule.limits.max_delay,
    };
    schedule.add_due(due);
    drop(schedule);
    self.changed.notify_all();
  }

  /// A write freed a secret (a deleted record, a replaced key, an overwritten MLS state): the next
  /// [`Self::request_now_if_pending`] purges. Schedules nothing by itself; the writer asks for the
  /// purge it needs ([`Self::request_now`], [`Self::request_soon`]) as before (issue #2609).
  pub(crate) fn note_freed(&self) {
    let mut schedule = self.lock();
    if schedule.is_checkpointing {
      schedule.has_freed_next = true;
    } else {
      schedule.has_freed = true;
    }
  }

  /// [`Self::request_now`] if a purge is pending: asked for and not run yet, or something freed
  /// since the last purge ([`Self::note_freed`]). Whether it asked; a checkpoint that runs right
  /// now counts as pending too, and [`Self::wait_until_purged`] waits for it (issue #2609).
  pub(crate) fn request_now_if_pending(&self) -> bool {
    let is_pending = {
      let schedule = self.lock();
      schedule.is_pending() || schedule.has_freed || schedule.has_freed_next
    };
    if is_pending {
      self.request_now();
    }
    is_pending
  }

  fn request_backfill(&self) {
    self.lock().is_backfill_due = true;
    self.changed.notify_all();
  }

  /// Waits until a passive checkpoint ran, at most `max_wait`; whether one did.
  #[cfg(all(test, feature = "sealed-sqlite"))]
  pub(crate) fn wait_for_backfill(&self, max_wait: Duration) -> bool {
    let (schedule, _) = self
      .changed
      .wait_timeout_while(self.lock(), max_wait, |schedule| schedule.backfills == 0)
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    schedule.backfills > 0
  }

  /// A connection began a transaction (a read snapshot or a group of writes).
  pub(crate) fn transaction_began(&self) -> Ticket {
    let mut schedule = self.lock();
    let ticket = schedule.next_ticket;
    schedule.next_ticket += 1;
    schedule.open.insert(ticket, thread::current().id());
    Ticket(ticket)
  }

  /// The transaction of `ticket` ended; the purge may run now.
  pub(crate) fn transaction_ended(&self, ticket: Ticket) {
    let mut schedule = self.lock();
    schedule.open.remove(&ticket.0);
    if ticket.0 < schedule.attempt_ticket {
      schedule.has_ended_since_attempt = true;
    }
    let may_run = schedule.maybe_due.is_some() && (schedule.open.is_empty() || schedule.is_holding_writes);
    drop(schedule);
    if may_run {
      self.changed.notify_all();
    }
  }

  /// Before a group of writes begins: waits while an overdue purge holds writes back, unless this
  /// thread has a transaction open itself (its read would keep the purge waiting for this write).
  pub(crate) fn wait_before_writes(&self) {
    let schedule = self.lock();
    if !schedule.is_holding_writes || schedule.is_held_by(thread::current().id()) {
      return;
    }
    let _waiting = crate::timing::Mark::purge_hold();
    let started = Instant::now();
    let (schedule, waited) = self
      .changed
      .wait_timeout_while(schedule, MAX_WRITE_HOLD, |schedule| {
        schedule.is_holding_writes && !schedule.is_closing
      })
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    let held = started.elapsed();
    if held >= LONG_TRUNCATION && !waited.timed_out() {
      tracing::info!(
        target: "teamcraft_lifecycle",
        waited_ms = held.as_millis(),
        "a write waited for the overdue log purge"
      );
    }
    if waited.timed_out() {
      tracing::warn!(
        open_transactions = schedule.open.len(),
        "a write waited the longest for the overdue log purge and goes ahead"
      );
    }
  }

  /// Before the writing connection takes SQLite's write lock for a group of writes (`BEGIN
  /// IMMEDIATE`): waits while the purge truncates the log, and keeps the next truncation from
  /// beginning until the turn is dropped, once the group ended.
  ///
  /// The truncation holds SQLite's write lock through its syncs. Met in SQLite, that lock let a
  /// write wait only the busy timeout and then refused it (`database is locked`), also when a slow
  /// disk kept the truncation longer: an antivirus scan, a Windows runner's syncs (issue #2651).
  /// Here the write waits as long as the truncation takes, which itself waits for nothing but the
  /// disk: its connection never waits for a lock.
  pub(crate) fn write_turn(self: &Arc<Self>) -> WriteTurn {
    let mut schedule = self.lock();
    if schedule.is_truncating {
      let _waiting = crate::timing::Mark::purge_hold();
      #[cfg(test)]
      {
        schedule.waiting_writes += 1;
        self.changed.notify_all();
      }
      schedule = self
        .changed
        .wait_while(schedule, |schedule| schedule.is_truncating)
        .unwrap_or_else(|poisoned| poisoned.into_inner());
      #[cfg(test)]
      {
        schedule.waiting_writes -= 1;
      }
    }
    schedule.writes += 1;
    WriteTurn {
      purge: Arc::clone(self),
    }
  }

  /// Waits until a group of writes waits for a truncation, at most `max_wait`; whether one does.
  #[cfg(test)]
  pub(crate) fn wait_for_waiting_write(&self, max_wait: Duration) -> bool {
    let (schedule, _) = self
      .changed
      .wait_timeout_while(self.lock(), max_wait, |schedule| schedule.waiting_writes == 0)
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    schedule.waiting_writes > 0
  }

  /// Tries so far that could not truncate the log.
  #[cfg(all(test, feature = "sqlcipher", not(target_arch = "wasm32")))]
  pub(crate) fn failed_tries(&self) -> u32 {
    self.lock().failed_tries
  }

  /// Waits until a try after the first `seen` could not truncate the log, at most `max_wait`;
  /// whether one did.
  #[cfg(all(test, feature = "sqlcipher", not(target_arch = "wasm32")))]
  pub(crate) fn wait_for_failed_try(&self, seen: u32, max_wait: Duration) -> bool {
    let (schedule, _) = self
      .changed
      .wait_timeout_while(self.lock(), max_wait, |schedule| schedule.failed_tries <= seen)
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    schedule.failed_tries > seen
  }

  /// Whether [`Self::wait_before_writes`] would wait now.
  pub(crate) fn holds_writes(&self) -> bool {
    let schedule = self.lock();
    schedule.is_holding_writes && !schedule.is_closing && !schedule.is_held_by(thread::current().id())
  }

  /// Waits until no purge is due, at most `max_wait`; whether none is.
  pub(crate) fn wait_until_purged(&self, max_wait: Duration) -> bool {
    let (schedule, _) = self
      .changed
      .wait_timeout_while(self.lock(), max_wait, |schedule| schedule.is_pending())
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    !schedule.is_pending()
  }

  /// Before the purge's truncation takes SQLite's write lock: `None` while a group of writes holds
  /// its turn (the truncation couldn't take the lock either), else the truncation, which groups of
  /// writes wait for until it is dropped.
  fn begin_truncation(&self) -> Option<Truncation<'_>> {
    let mut schedule = self.lock();
    if schedule.writes > 0 {
      return None;
    }
    schedule.is_truncating = true;
    Some(Truncation { purge: self })
  }

  fn lock(&self) -> MutexGuard<'_, Schedule> {
    lock_ignoring_poison(&self.schedule)
  }
}

impl fmt::Debug for LogPurge {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("LogPurge").finish_non_exhaustive()
  }
}

impl Drop for WriteTurn {
  fn drop(&mut self) {
    let mut schedule = self.purge.lock();
    schedule.writes = schedule.writes.saturating_sub(1);
  }
}

impl fmt::Debug for WriteTurn {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("WriteTurn").finish_non_exhaustive()
  }
}

impl Drop for Truncation<'_> {
  fn drop(&mut self) {
    self.purge.lock().is_truncating = false;
    self.purge.changed.notify_all();
  }
}

impl Schedule {
  fn new(limits: LogPurgeLimits) -> Self {
    Self {
      limits,
      open: BTreeMap::new(),
      next_ticket: 0,
      maybe_due: None,
      maybe_due_next: None,
      has_freed: false,
      has_freed_next: false,
      is_checkpointing: false,
      attempt_ticket: 0,
      has_ended_since_attempt: true,
      maybe_last_attempt: None,
      maybe_last_purge: None,
      is_holding_writes: false,
      is_closing: false,
      has_tried_closing: false,
      is_backfill_due: false,
      writes: 0,
      is_truncating: false,
      #[cfg(test)]
      backfills: 0,
      #[cfg(test)]
      failed_tries: 0,
      #[cfg(test)]
      waiting_writes: 0,
    }
  }

  fn add_due(&mut self, due: Due) {
    let slot = if self.is_checkpointing {
      &mut self.maybe_due_next
    } else {
      &mut self.maybe_due
    };
    *slot = Some(slot.map_or(due, |earlier| earlier.merge(due)));
  }

  fn is_pending(&self) -> bool {
    self.maybe_due.is_some() || self.maybe_due_next.is_some() || self.is_checkpointing
  }

  fn is_held_by(&self, thread: ThreadId) -> bool {
    self.open.values().any(|owner| *owner == thread)
  }

  /// What the purge thread does at `now`: the purge if it can run, else a due backfill.
  fn next_step(&mut self, now: Instant) -> Step {
    match self.next_purge_step(now) {
      Step::Wait(_) if self.is_backfill_due && !self.is_closing => Step::Backfill,
      step => step,
    }
  }

  fn next_purge_step(&mut self, now: Instant) -> Step {
    if self.is_closing {
      // One last try of a due purge; SQLite's own checkpoint when the last connection closes and
      // the next start of the app cover what it can't finish.
      if self.maybe_due.is_some() && !self.has_tried_closing {
        self.has_tried_closing = true;
        return Step::Checkpoint;
      }
      return Step::Stop;
    }
    let Some(due) = self.maybe_due else {
      return Step::Wait(None);
    };
    if now < due.earliest {
      return Step::Wait(Some(due.earliest - now));
    }
    if now >= due.deadline && !self.is_holding_writes {
      tracing::debug!("readers kept the write-ahead log past the purge's deadline; holding writes back");
      self.is_holding_writes = true;
    }
    if self.is_holding_writes {
      return self.next_step_holding(now);
    }
    if !self.open.is_empty() {
      return Step::Wait(Some(due.deadline - now));
    }
    match self.retry_pause_left(now) {
      Some(left) => Step::Wait(Some(left.min(due.deadline - now))),
      None => Step::Checkpoint,
    }
  }

  /// With writes held back: a try is worth it once every transaction that was open at the last
  /// try has ended, since reads begun after the log was written back don't keep it.
  fn next_step_holding(&self, now: Instant) -> Step {
    let is_older_open = self
      .open
      .keys()
      .next()
      .is_some_and(|oldest| *oldest < self.attempt_ticket);
    if is_older_open {
      return Step::Wait(None);
    }
    if self.has_ended_since_attempt {
      return Step::Checkpoint;
    }
    // Nothing of this process changed since the last try (another process reads).
    match self.retry_pause_left(now) {
      Some(left) => Step::Wait(Some(left)),
      None => Step::Checkpoint,
    }
  }

  fn retry_pause_left(&self, now: Instant) -> Option<Duration> {
    let next = self.maybe_last_attempt? + IDLE_RETRY_PAUSE;
    (now < next).then(|| next - now)
  }

  fn begin_attempt(&mut self, now: Instant) {
    self.is_checkpointing = true;
    self.attempt_ticket = self.next_ticket;
    self.has_ended_since_attempt = false;
    self.maybe_last_attempt = Some(now);
  }

  fn end_attempt(&mut self, outcome: &Result<bool, StoreError>, started: Instant) {
    self.is_checkpointing = false;
    let maybe_next = self.maybe_due_next.take();
    let has_freed_next = std::mem::take(&mut self.has_freed_next);
    match outcome {
      Ok(true) => {
        self.is_backfill_due = false;
        self.maybe_due = maybe_next;
        // The truncation took every write committed before it began with it.
        self.has_freed = has_freed_next;
        self.maybe_last_purge = Some(started);
        // The pause is for tries that failed: the next purge runs as soon as the readers allow.
        self.maybe_last_attempt = None;
        self.is_holding_writes = false;
      },
      Ok(false) => {
        tracing::debug!("the write-ahead log could not be truncated yet; trying again when readers allow");
        self.maybe_due = merge(self.maybe_due, maybe_next);
        self.has_freed |= has_freed_next;
      },
      Err(error) => {
        tracing::warn!(%error, "could not truncate the write-ahead log; trying again later");
        self.maybe_due = merge(self.maybe_due, maybe_next);
        self.has_freed |= has_freed_next;
        // A failing disk must not hold writes back for good; the next step holds them again once
        // the pause is over.
        self.is_holding_writes = false;
        self.has_ended_since_attempt = false;
      },
    }
  }
}

impl Due {
  fn merge(self, other: Self) -> Self {
    Self {
      earliest: self.earliest.min(other.earliest),
      deadline: self.deadline.min(other.deadline),
    }
  }
}

fn merge(maybe_due: Option<Due>, maybe_other: Option<Due>) -> Option<Due> {
  match (maybe_due, maybe_other) {
    (Some(due), Some(other)) => Some(due.merge(other)),
    (maybe_due, maybe_other) => maybe_due.or(maybe_other),
  }
}

/// The purge thread: runs the checkpoint whenever [`Schedule::next_step`] says so, until closed.
fn run(purge: &LogPurge, connection: &Connection) {
  let mut schedule = purge.lock();
  loop {
    schedule = match schedule.next_step(Instant::now()) {
      Step::Stop => return,
      Step::Wait(None) => purge
        .changed
        .wait(schedule)
        .unwrap_or_else(|poisoned| poisoned.into_inner()),
      Step::Wait(Some(duration)) => {
        purge
          .changed
          .wait_timeout(schedule, duration)
          .unwrap_or_else(|poisoned| poisoned.into_inner())
          .0
      },
      Step::Backfill => {
        schedule.is_backfill_due = false;
        drop(schedule);
        if let Err(error) = connection.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(())) {
          tracing::warn!(%error, "could not write the write-ahead log back");
        }
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut schedule = purge.lock();
        #[cfg(test)]
        {
          schedule.backfills += 1;
        }
        purge.changed.notify_all();
        schedule
      },
      Step::Checkpoint => {
        let started = Instant::now();
        schedule.begin_attempt(started);
        drop(schedule);
        let outcome = purge_log(purge, connection);
        let mut schedule = purge.lock();
        schedule.end_attempt(&outcome, started);
        #[cfg(test)]
        if !matches!(outcome, Ok(true)) {
          schedule.failed_tries += 1;
        }
        purge.changed.notify_all();
        schedule
      },
    };
  }
}

/// Truncates the log, after writing it back without the writer's lock (issue #2530): a truncating
/// checkpoint takes SQLite's write lock while it writes the log back and syncs, and every group of
/// writes waits for it in SQLite (the actions' thread, a sent message, for seconds on a phone's
/// flash after half a minute of a busy channel). A passive checkpoint first writes back what the
/// readers allow, beside the writes; the truncation then only has the rest left.
///
/// The truncation takes its turn with the writing connection's groups of writes
/// ([`LogPurge::write_turn`]): it doesn't begin while one holds its turn, and those that begin
/// meanwhile wait for it in the store, not in SQLite (issue #2651).
fn purge_log(purge: &LogPurge, connection: &Connection) -> Result<bool, StoreError> {
  if let Err(error) = connection.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(())) {
    // The truncation writes back everything itself; only slower.
    tracing::debug!(%error, "could not write the write-ahead log back before truncating it");
  }
  // A group of writes holds SQLite's write lock, or is about to take it: the truncation couldn't
  // take it either. Tried again once the group ended, as when another process writes.
  let Some(_truncation) = purge.begin_truncation() else {
    return Ok(false);
  };
  let started = Instant::now();
  let outcome = checkpoint_truncate_now(connection);
  let held = started.elapsed();
  if held >= LONG_TRUNCATION {
    tracing::info!(
      target: "teamcraft_lifecycle",
      held_ms = held.as_millis(),
      is_done = matches!(outcome, Ok(true)),
      "log purge held the writer"
    );
  }
  outcome
}

/// The purge's own connection: it never waits for a lock, so a checkpoint that can't finish
/// returns at once instead of holding anything up.
fn open_connection(
  path: &Path,
  unlock: impl FnOnce(&Connection) -> Result<(), StoreError>,
) -> Result<Connection, StoreError> {
  let connection = Connection::open_with_flags(
    path,
    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
  )
  .map_err(sqlite_error)?;
  unlock(&connection)?;
  connection.execute_batch(LOG_PRAGMAS).map_err(sqlite_error)?;
  connection.busy_timeout(Duration::ZERO).map_err(sqlite_error)?;
  Ok(connection)
}

/// SQLite's write-ahead log hook on the writing connection, after each commit.
fn note_log_pages(_wal: &Wal, pages: c_int) -> rusqlite::Result<()> {
  LOG_PAGES.with(|cell| cell.set(pages));
  Ok(())
}

fn register(path: &Path, purge: &Arc<LogPurge>) {
  let mut purges = lock_ignoring_poison(&PURGES);
  purges.retain(|(_, registered)| registered.strong_count() > 0);
  purges.push((path.to_string_lossy().into_owned(), Arc::downgrade(purge)));
}

fn lock_ignoring_poison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  // A poisoned lock only means another thread panicked; the schedule stays consistent.
  mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Keeps a truncation inside SQLite, holding the write lock, for as long as a test wants: as a
/// slow disk keeps it through its syncs (issue #2651), but on cue. The purge's connection gets a
/// busy handler, which SQLite calls while the truncation waits for a reader with the write lock
/// held; it gives up at once, as the connection's zero busy timeout does, unless a test armed it.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod truncation_hold {
  use std::cell::RefCell;
  use std::sync::{Arc, Condvar, Mutex};
  use std::time::Duration;

  use rusqlite::Connection;

  use super::{LogPurge, lock_ignoring_poison};

  thread_local! {
    /// The purge whose connection this thread runs.
    static PURGE: RefCell<Option<Arc<LogPurge>>> = const { RefCell::new(None) };
  }

  /// The hold of one purge's next truncation.
  #[derive(Default)]
  pub(super) struct Hold {
    state: Mutex<State>,
    changed: Condvar,
  }

  #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
  enum State {
    /// The busy handler gives up at once.
    #[default]
    Off,
    /// The next truncation that waits for a reader holds until released.
    Armed,
    Holding,
    Released,
  }

  /// A truncation held in SQLite, from [`LogPurge::hold_next_truncation`]; dropping it lets the
  /// truncation go on: it gives up on the reader and ends.
  pub(crate) struct HeldTruncation<'a> {
    purge: &'a LogPurge,
  }

  /// On the purge's thread, before it runs.
  pub(super) fn install(purge: &Arc<LogPurge>, connection: &Connection) {
    PURGE.with(|slot| *slot.borrow_mut() = Some(Arc::clone(purge)));
    // Deliberately ignored: without the handler the truncation never holds, and the test that
    // armed it fails waiting for the hold.
    let _ = connection.busy_handler(Some(hold_while_busy));
  }

  fn hold_while_busy(_count: i32) -> bool {
    if let Some(purge) = PURGE.with(|slot| slot.borrow().clone()) {
      purge.hold.hold();
    }
    false
  }

  impl Hold {
    fn hold(&self) {
      let mut state = lock_ignoring_poison(&self.state);
      if *state != State::Armed {
        return;
      }
      *state = State::Holding;
      self.changed.notify_all();
      let _released = self
        .changed
        .wait_while(state, |state| *state == State::Holding)
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    }

    fn set(&self, state: State) {
      *lock_ignoring_poison(&self.state) = state;
      self.changed.notify_all();
    }
  }

  impl LogPurge {
    /// The next truncation that waits for a reader keeps SQLite's write lock until the returned
    /// hold is dropped.
    pub(crate) fn hold_next_truncation(&self) -> HeldTruncation<'_> {
      self.hold.set(State::Armed);
      HeldTruncation { purge: self }
    }
  }

  impl HeldTruncation<'_> {
    /// Waits until the truncation holds SQLite's write lock, at most `max_wait`; whether it does.
    pub(crate) fn wait_until_held(&self, max_wait: Duration) -> bool {
      let hold = &self.purge.hold;
      let (state, _) = hold
        .changed
        .wait_timeout_while(lock_ignoring_poison(&hold.state), max_wait, |state| {
          *state != State::Holding
        })
        .unwrap_or_else(|poisoned| poisoned.into_inner());
      *state == State::Holding
    }
  }

  impl Drop for HeldTruncation<'_> {
    fn drop(&mut self) {
      self.purge.hold.set(State::Released);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const LIMITS: LogPurgeLimits = LogPurgeLimits {
    debounce: Duration::from_secs(30),
    max_delay: Duration::from_secs(10),
  };

  mod idle_readers {
    use super::*;

    #[test]
    fn a_due_purge_waits_for_open_transactions_and_runs_once_they_end() {
      let (mut schedule, now) = due_now();
      schedule.open.insert(0, thread::current().id());
      assert!(matches!(schedule.next_step(now), Step::Wait(Some(_))));
      schedule.open.clear();
      assert_eq!(schedule.next_step(now), Step::Checkpoint);
    }

    #[test]
    fn a_try_that_failed_while_idle_waits_before_the_next() {
      let (mut schedule, now) = due_now();
      schedule.begin_attempt(now);
      schedule.end_attempt(&Ok(false), now);
      assert!(matches!(schedule.next_step(now), Step::Wait(Some(_))));
      assert_eq!(schedule.next_step(now + IDLE_RETRY_PAUSE), Step::Checkpoint);
    }

    #[test]
    fn a_purge_after_one_that_finished_runs_at_once() {
      let (mut schedule, now) = due_now();
      schedule.begin_attempt(now);
      schedule.end_attempt(&Ok(true), now);
      schedule.add_due(Due {
        earliest: now,
        deadline: now + LIMITS.max_delay,
      });
      assert_eq!(schedule.next_step(now), Step::Checkpoint);
    }

    #[test]
    fn a_purge_asked_for_during_a_checkpoint_stays_due_after_it() {
      let (mut schedule, now) = due_now();
      schedule.begin_attempt(now);
      schedule.add_due(Due {
        earliest: now,
        deadline: now + LIMITS.max_delay,
      });
      schedule.end_attempt(&Ok(true), now);
      assert!(
        schedule.maybe_due.is_some(),
        "its writes may be after the checkpoint"
      );
    }

    /// Issue #2609: a secret freed while a checkpoint ran may be after it, so the mark outlives it;
    /// one freed before is gone with the truncation.
    #[test]
    fn a_secret_freed_during_a_checkpoint_stays_pending_after_it() {
      let purge = LogPurge::new(LIMITS);
      purge.note_freed();
      let now = Instant::now();
      purge.lock().begin_attempt(now);
      purge.note_freed();
      purge.lock().end_attempt(&Ok(true), now);
      assert!(purge.lock().has_freed, "freed after the checkpoint began");
      let now = Instant::now();
      purge.lock().begin_attempt(now);
      purge.lock().end_attempt(&Ok(true), now);
      assert!(!purge.lock().has_freed, "the truncation took it");
    }

    #[test]
    fn a_failed_checkpoint_keeps_what_was_freed_pending() {
      let purge = LogPurge::new(LIMITS);
      let now = Instant::now();
      purge.lock().begin_attempt(now);
      purge.note_freed();
      purge.lock().end_attempt(&Ok(false), now);
      assert!(purge.lock().has_freed);
      purge.lock().begin_attempt(now);
      purge
        .lock()
        .end_attempt(&Err(StoreError::Database("disk".into())), now);
      assert!(purge.lock().has_freed);
      assert!(purge.request_now_if_pending());
    }

    #[test]
    fn nothing_freed_asks_for_no_purge() {
      let purge = LogPurge::new(LIMITS);
      assert!(!purge.request_now_if_pending());
      assert!(!purge.lock().is_pending());
      purge.note_freed();
      assert!(purge.request_now_if_pending());
      assert!(purge.lock().maybe_due.is_some(), "asked for at once");
    }

    #[test]
    fn a_debounced_purge_waits_for_the_interval() {
      let purge = LogPurge::new(LIMITS);
      purge.lock().maybe_last_purge = Some(Instant::now());
      purge.request_soon();
      let mut schedule = purge.lock();
      let due = schedule.maybe_due.unwrap();
      assert!(due.earliest > Instant::now() + LIMITS.debounce / 2);
      assert!(matches!(schedule.next_step(Instant::now()), Step::Wait(Some(_))));
    }
  }

  mod deadline {
    use super::*;

    #[test]
    fn an_overdue_purge_holds_writes_and_runs_beside_open_reads() {
      let (mut schedule, now) = due_now();
      schedule.open.insert(0, thread::current().id());
      let late = now + LIMITS.max_delay;
      assert_eq!(
        schedule.next_step(late),
        Step::Checkpoint,
        "it writes the log back while the read goes on"
      );
      assert!(schedule.is_holding_writes);
    }

    #[test]
    fn after_a_try_it_waits_for_the_reads_that_were_open_then() {
      let (mut schedule, now) = due_now();
      let late = now + LIMITS.max_delay;
      schedule.open.insert(0, thread::current().id());
      schedule.next_ticket = 1;
      schedule.next_step(late);
      schedule.begin_attempt(late);
      schedule.end_attempt(&Ok(false), late);
      // A read begun after the try, while the older one still runs.
      schedule.next_ticket = 2;
      schedule.open.insert(1, thread::current().id());
      assert_eq!(schedule.next_step(late), Step::Wait(None));
      schedule.open.remove(&0);
      schedule.has_ended_since_attempt = true;
      assert_eq!(
        schedule.next_step(late),
        Step::Checkpoint,
        "a read begun after the log was written back doesn't keep it"
      );
    }

    #[test]
    fn a_finished_purge_lets_writes_go() {
      let (mut schedule, now) = due_now();
      let late = now + LIMITS.max_delay;
      schedule.next_step(late);
      schedule.begin_attempt(late);
      schedule.end_attempt(&Ok(true), late);
      assert!(!schedule.is_holding_writes);
      assert!(!schedule.is_pending());
    }

    #[test]
    fn a_failing_disk_does_not_hold_writes_for_good() {
      let (mut schedule, now) = due_now();
      let late = now + LIMITS.max_delay;
      schedule.next_step(late);
      schedule.begin_attempt(late);
      schedule.end_attempt(&Err(StoreError::Database("disk".into())), late);
      assert!(!schedule.is_holding_writes);
      assert!(schedule.is_pending());
    }

    #[test]
    fn a_thread_with_an_open_read_is_not_held() {
      let purge = LogPurge::new(LIMITS);
      let ticket = purge.transaction_began();
      purge.lock().is_holding_writes = true;
      let started = Instant::now();
      purge.wait_before_writes();
      assert!(started.elapsed() < MAX_WRITE_HOLD / 2, "it would wait for itself");
      purge.transaction_ended(ticket);
    }
  }

  mod backfill {
    use super::*;

    #[test]
    fn a_backfill_runs_while_the_purge_waits_for_readers() {
      let (mut schedule, now) = due_now();
      schedule.open.insert(0, thread::current().id());
      schedule.is_backfill_due = true;
      assert_eq!(schedule.next_step(now), Step::Backfill);
    }

    #[test]
    fn a_purge_that_can_run_goes_first_and_covers_the_backfill() {
      let (mut schedule, now) = due_now();
      schedule.is_backfill_due = true;
      assert_eq!(schedule.next_step(now), Step::Checkpoint);
      schedule.begin_attempt(now);
      schedule.end_attempt(&Ok(true), now);
      assert_eq!(schedule.next_step(now), Step::Wait(None));
    }
  }

  /// Issue #2651: the truncation and the writing connection's groups of writes take turns in the
  /// store, so a write never meets the truncation's lock in SQLite, whose busy timeout refused it.
  mod write_turns {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn a_truncation_does_not_begin_while_a_group_of_writes_holds_its_turn() {
      let purge = Arc::new(LogPurge::new(LIMITS));
      let turn = purge.write_turn();
      assert!(purge.begin_truncation().is_none());
      drop(turn);
      assert!(purge.begin_truncation().is_some());
    }

    #[test]
    fn a_group_of_writes_waits_for_the_truncation_until_it_ends() {
      let purge = Arc::new(LogPurge::new(LIMITS));
      let truncation = purge.begin_truncation().unwrap();
      let (began, has_begun) = mpsc::channel();
      let writer = {
        let purge = Arc::clone(&purge);
        thread::spawn(move || {
          let _turn = purge.write_turn();
          began.send(()).unwrap();
        })
      };
      // The waits only bound a test that would fail.
      assert!(purge.wait_for_waiting_write(Duration::from_secs(60)));
      assert!(has_begun.try_recv().is_err(), "not while the truncation runs");
      drop(truncation);
      has_begun.recv_timeout(Duration::from_secs(60)).unwrap();
      writer.join().unwrap();
      assert!(
        purge.begin_truncation().is_some(),
        "the group's turn ended with it"
      );
    }
  }

  mod closing {
    use super::*;

    #[test]
    fn closing_tries_a_due_purge_once_and_stops() {
      let (mut schedule, now) = due_now();
      schedule.open.insert(0, thread::current().id());
      schedule.is_closing = true;
      assert_eq!(schedule.next_step(now), Step::Checkpoint);
      schedule.begin_attempt(now);
      schedule.end_attempt(&Ok(false), now);
      assert_eq!(schedule.next_step(now), Step::Stop);
    }
  }

  fn due_now() -> (Schedule, Instant) {
    let now = Instant::now();
    let mut schedule = Schedule::new(LIMITS);
    schedule.add_due(Due {
      earliest: now,
      deadline: now + LIMITS.max_delay,
    });
    (schedule, now)
  }
}
