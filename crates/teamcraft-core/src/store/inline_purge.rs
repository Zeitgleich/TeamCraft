//! When the browser's store purges its write-ahead log (docs/e2ee.md §4.3.1, §9.5): the worker has
//! no thread for `log_purger`, and its connection holds the file alone, so a truncating checkpoint
//! runs on that connection, between groups of writes.
//!
//! In Chromium each of a checkpoint's syncs takes tens of milliseconds, so a commit doesn't run one
//! (issue #2768): a purge waits for a moment without writes ([`InlinePurge::next_idle_run`]), which
//! a timer finds (`browser::idle_purge`). What must not wait does run in the commit
//! ([`InlinePurge::is_due_in_commit`]): a purge asked for at once, and a debounced one that writes
//! without a pause kept from its moment for [`MAX_IDLE_DELAY`]. The log's length has a bound of its
//! own ([`MAX_LOG_PAGES`]), which SQLite's log hook keeps whatever the timer does.

use std::ffi::c_int;
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use super::sqlite_log::{BACKFILL_PAGES, PURGE_INTERVAL};

/// Pages in the log from which on the next idle moment writes it back: early enough that a burst of
/// writes rarely reaches [`MAX_LOG_PAGES`].
const IDLE_BACKFILL_PAGES: c_int = MAX_LOG_PAGES / 2;
/// Pages in the log from which on the commit itself writes it back, as SQLite's automatic
/// checkpoint does: the bound while the idle moment never comes (constant writes, a timer that
/// doesn't run). A start after a crash reads the whole log, so a higher one would slow it down
/// (docs/performance.md).
pub(crate) const MAX_LOG_PAGES: c_int = BACKFILL_PAGES;
/// How long nothing was committed before a moment counts as idle: longer than the pauses inside a
/// burst (a catch-up, the writes around one send).
pub(crate) const IDLE_PAUSE: Duration = Duration::from_secs(1);
/// How late a debounced purge may run while writes leave no idle moment.
const MAX_IDLE_DELAY: Duration = Duration::from_secs(10);

/// What the purge waits for. The caller passes the time, so the rules are tested without a clock.
#[derive(Debug, Default)]
pub(crate) struct InlinePurge {
  /// Somebody runs the purges of idle moments; without, a due purge runs in the commit.
  has_idle_runner: bool,
  is_due_now: bool,
  /// Since when a debounced purge is due.
  maybe_due_soon: Option<Instant>,
  /// When the last purge ran.
  maybe_last: Option<Instant>,
  /// When a purge last failed in an idle moment, until one ran.
  maybe_failed: Option<Instant>,
  maybe_last_commit: Option<Instant>,
  log_pages: c_int,
}

impl InlinePurge {
  /// From now on purges wait for idle moments, in which the caller runs them.
  pub(crate) fn wait_for_idle(&mut self) {
    self.has_idle_runner = true;
  }

  /// A purge that must not wait: with the next commit, or now.
  pub(crate) fn request_now(&mut self) {
    self.is_due_now = true;
  }

  /// A purge at most every [`PURGE_INTERVAL`].
  pub(crate) fn request_soon(&mut self, now: Instant) {
    self.maybe_due_soon.get_or_insert(now);
  }

  /// The store closes: what waited for its interval doesn't any more.
  pub(crate) fn request_on_close(&mut self) {
    self.is_due_now |= self.maybe_due_soon.is_some();
  }

  /// A commit left `log_pages` pages in the log; 0 if it appended none, or wrote the log back at its
  /// bound: what the log's file holds then stays until the next commit begins it again.
  pub(crate) fn note_commit(&mut self, now: Instant, log_pages: c_int) {
    self.maybe_last_commit = Some(now);
    if log_pages > 0 {
      self.log_pages = log_pages;
    }
  }

  /// The log was truncated: nothing is due.
  pub(crate) fn note_purged(&mut self, now: Instant) {
    *self = Self {
      has_idle_runner: self.has_idle_runner,
      maybe_last: Some(now),
      maybe_last_commit: self.maybe_last_commit,
      ..Self::default()
    };
  }

  /// A purge in an idle moment failed: it stays due, and idle moments try again after a
  /// [`PURGE_INTERVAL`].
  pub(crate) fn note_idle_failure(&mut self, now: Instant) {
    self.maybe_failed = Some(now);
  }

  /// Whether a purge should run now if nobody waits for this connection.
  pub(crate) fn is_due(&self, now: Instant) -> bool {
    self.is_due_now
      || self.log_pages >= IDLE_BACKFILL_PAGES
      || (self.maybe_due_soon.is_some() && interval_left(self.maybe_last, now).is_zero())
  }

  /// Whether a purge runs in the commit (or the request) that is ending, which waits for it.
  pub(crate) fn is_due_in_commit(&self, now: Instant) -> bool {
    if self.is_due_now {
      return true;
    }
    let Some(asked) = self.maybe_due_soon else {
      return false;
    };
    if !interval_left(self.maybe_last, now).is_zero() {
      return false;
    }
    // Late counts from when it could have run: asked for, and the interval over.
    let due = self
      .maybe_last
      .map_or(asked, |last| asked.max(last + PURGE_INTERVAL));
    !self.has_idle_runner || now.saturating_duration_since(due) >= MAX_IDLE_DELAY
  }

  /// How long until a purge may run in an idle moment (zero: now), if nothing is committed
  /// meanwhile; `None` while none is due or nobody runs them.
  pub(crate) fn next_idle_run(&self, now: Instant) -> Option<Duration> {
    if !self.has_idle_runner {
      return None;
    }
    let until_due = if self.is_due_now || self.log_pages >= IDLE_BACKFILL_PAGES {
      Duration::ZERO
    } else if self.maybe_due_soon.is_some() {
      interval_left(self.maybe_last, now)
    } else {
      return None;
    };
    let pause_left = self.maybe_last_commit.map_or(Duration::ZERO, |last| {
      IDLE_PAUSE.saturating_sub(now.saturating_duration_since(last))
    });
    Some(
      until_due
        .max(pause_left)
        .max(interval_left(self.maybe_failed, now)),
    )
  }
}

/// What is left at `now` of the [`PURGE_INTERVAL`] that began at `maybe_since`.
fn interval_left(maybe_since: Option<Instant>, now: Instant) -> Duration {
  maybe_since.map_or(Duration::ZERO, |since| {
    PURGE_INTERVAL.saturating_sub(now.saturating_duration_since(since))
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  const SHORT: Duration = Duration::from_millis(1);

  #[test]
  fn without_an_idle_runner_a_due_purge_runs_in_the_commit() {
    let start = Instant::now();
    let mut purge = InlinePurge::default();
    purge.note_commit(start, 10);
    assert!(!purge.is_due_in_commit(start), "nothing asked for");
    purge.request_soon(start);
    assert!(purge.is_due_in_commit(start));
    assert_eq!(purge.next_idle_run(start), None);

    purge.note_purged(start);
    purge.request_soon(start);
    assert!(!purge.is_due_in_commit(start + PURGE_INTERVAL - SHORT));
    assert!(purge.is_due_in_commit(start + PURGE_INTERVAL));
  }

  #[test]
  fn a_long_log_waits_for_a_pause_and_not_for_the_interval() {
    let start = Instant::now();
    let mut purge = with_idle_runner();
    purge.note_purged(start);
    purge.note_commit(start, IDLE_BACKFILL_PAGES - 1);
    assert_eq!(purge.next_idle_run(start), None);
    purge.note_commit(start, IDLE_BACKFILL_PAGES);
    assert_eq!(purge.next_idle_run(start), Some(IDLE_PAUSE));
    assert!(!purge.is_due_in_commit(start), "a commit never pays for it");

    let later = start + IDLE_PAUSE - SHORT;
    purge.note_commit(later, IDLE_BACKFILL_PAGES + 5);
    assert_eq!(
      purge.next_idle_run(later),
      Some(IDLE_PAUSE),
      "a commit begins the pause again"
    );
    assert_eq!(purge.next_idle_run(later + IDLE_PAUSE), Some(Duration::ZERO));

    purge.note_purged(later + IDLE_PAUSE);
    assert_eq!(purge.next_idle_run(later + IDLE_PAUSE), None);
  }

  #[test]
  fn a_debounced_purge_waits_for_its_interval_and_a_pause() {
    let start = Instant::now();
    let mut purge = with_idle_runner();
    purge.note_purged(start);
    purge.request_soon(start);
    assert_eq!(purge.next_idle_run(start), Some(PURGE_INTERVAL));
    let over = start + PURGE_INTERVAL;
    purge.note_commit(over, 3);
    assert_eq!(purge.next_idle_run(over), Some(IDLE_PAUSE));
    assert_eq!(purge.next_idle_run(over + IDLE_PAUSE), Some(Duration::ZERO));
  }

  #[test]
  fn writes_without_a_pause_delay_a_debounced_purge_only_so_long() {
    let start = Instant::now();
    let mut purge = with_idle_runner();
    purge.request_soon(start);
    assert!(!purge.is_due_in_commit(start + MAX_IDLE_DELAY - SHORT));
    assert!(purge.is_due_in_commit(start + MAX_IDLE_DELAY));

    // Asked for right after a purge, it is late only after the interval and the delay; asking
    // again doesn't move that.
    purge.note_purged(start);
    purge.request_soon(start);
    purge.request_soon(start + PURGE_INTERVAL);
    let late = start + PURGE_INTERVAL + MAX_IDLE_DELAY;
    assert!(!purge.is_due_in_commit(late - SHORT));
    assert!(purge.is_due_in_commit(late));
  }

  #[test]
  fn an_urgent_purge_never_waits() {
    let start = Instant::now();
    let mut purge = with_idle_runner();
    purge.note_purged(start);
    purge.request_now();
    assert!(purge.is_due_in_commit(start));
  }

  #[test]
  fn a_failed_purge_stays_due_and_is_tried_again_an_interval_later() {
    let start = Instant::now();
    let mut purge = with_idle_runner();
    purge.note_commit(start, IDLE_BACKFILL_PAGES);
    let tried = start + IDLE_PAUSE;
    purge.note_idle_failure(tried);
    assert_eq!(purge.next_idle_run(tried), Some(PURGE_INTERVAL));
    assert!(purge.is_due(tried), "the page being hidden still tries it");
  }

  #[test]
  fn closing_runs_what_waited_for_its_interval() {
    let start = Instant::now();
    let mut purge = with_idle_runner();
    purge.note_purged(start);
    purge.request_on_close();
    assert!(!purge.is_due(start), "nothing waited");
    purge.request_soon(start);
    assert!(!purge.is_due(start));
    purge.request_on_close();
    assert!(purge.is_due(start));
  }

  fn with_idle_runner() -> InlinePurge {
    let mut purge = InlinePurge::default();
    purge.wait_for_idle();
    purge
  }
}
