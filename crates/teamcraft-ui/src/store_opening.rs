//! Opening the account's local store in the browser: what the start screen shows while it takes a
//! while, and how long the core's worker waits for store files another worker still holds (#2666).
//!
//! The worker's store (OPFS `sahpool`) opens its files with exclusive sync access handles. A tab
//! that hands over closes them before the Web Lock passes (`WorkerLink::close`, e2ee.md §9.4). A tab
//! that crashed, was killed or discarded can't: the browser lets go of its handles on its own time,
//! after the lock is already free, and other projects report several seconds (up to 10 s in
//! Chromium). The next owner tries again with backoff for [`OPEN_PATIENCE`], shows that it waits,
//! and only then gives up with an error the user can retry.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// How long the worker keeps trying to open store files another worker holds: well above the
/// longest release time reported for a crashed tab's handles (about 10 s).
pub const OPEN_PATIENCE: Duration = Duration::from_secs(20);
/// The first pause after a refused open: a tab that handed over in order lets go within it.
const FIRST_RETRY: Duration = Duration::from_millis(200);
/// The longest pause between two attempts, so the store opens soon after the handles are free.
const MAX_RETRY: Duration = Duration::from_secs(2);

/// What the start screen shows while the local store opens, once it takes a while.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoreOpening {
  /// The store's first catalog build, or its move from IndexedDB (#1127): how far it is.
  Building { percent: u8 },
  /// Another tab or window of the app still holds the store's files (one that crashed or was
  /// closed lets go of them late): the worker tries again.
  WaitingForFiles,
}

/// When to try again to open store files another worker holds: doubling pauses up to
/// [`MAX_RETRY`], for [`OPEN_PATIENCE`] in all. The caller's clock decides (tests inject it).
#[derive(Clone, Debug)]
pub struct OpenRetry {
  started_ms: i64,
  next_pause: Duration,
}

impl OpenRetry {
  /// A wait that started at `now_ms` (milliseconds of the caller's clock).
  pub fn new(now_ms: i64) -> Self {
    Self {
      started_ms: now_ms,
      next_pause: FIRST_RETRY,
    }
  }

  /// The pause before the next attempt after a refusal at `now_ms`, or `None` once the patience
  /// is used up. A pause never reaches past the patience, so the last attempt is right at its end.
  /// A tab that was frozen meanwhile (its clock jumped) still made its attempt after the freeze.
  pub fn next_pause(&mut self, now_ms: i64) -> Option<Duration> {
    let waited = Duration::from_millis(now_ms.saturating_sub(self.started_ms).max(0).unsigned_abs());
    let left = OPEN_PATIENCE.checked_sub(waited).filter(|left| !left.is_zero())?;
    let pause = self.next_pause.min(left);
    self.next_pause = (self.next_pause * 2).min(MAX_RETRY);
    Some(pause)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const START_MS: i64 = 1_000_000;

  #[test]
  fn pauses_double_up_to_the_cap() {
    let mut retry = OpenRetry::new(START_MS);
    let pauses: Vec<_> = (0..6)
      .map(|_| retry.next_pause(START_MS).map(|pause| pause.as_millis()))
      .collect();
    assert_eq!(
      pauses,
      [
        Some(200),
        Some(400),
        Some(800),
        Some(1600),
        Some(2000),
        Some(2000)
      ]
    );
  }

  #[test]
  fn waits_the_whole_patience_then_gives_up() {
    let mut retry = OpenRetry::new(START_MS);
    let mut now_ms = START_MS;
    let mut attempts = 1;
    // Every attempt is refused; each takes no time of its own.
    while let Some(pause) = retry.next_pause(now_ms) {
      now_ms += i64::try_from(pause.as_millis()).unwrap();
      attempts += 1;
    }
    let waited_ms = u128::try_from(now_ms - START_MS).unwrap();
    assert_eq!(waited_ms, OPEN_PATIENCE.as_millis());
    // 200 + 400 + 800 + 1600 ms, then every 2 s: a handle let go of late is found soon.
    assert_eq!(attempts, 14);
  }

  #[test]
  fn slow_attempts_count_against_the_patience() {
    let mut retry = OpenRetry::new(START_MS);
    // An attempt that itself took 19.9 s leaves a pause of 100 ms at most.
    let pause = retry.next_pause(START_MS + 19_900).unwrap();
    assert_eq!(pause, Duration::from_millis(100));
    assert_eq!(retry.next_pause(START_MS + 20_000), None);
  }

  #[test]
  fn a_frozen_tab_gives_up_after_its_attempt() {
    let mut retry = OpenRetry::new(START_MS);
    assert!(retry.next_pause(START_MS).is_some());
    // The tab was frozen (discarded, hidden) for a minute: the attempt after the pause ran, and
    // was refused again.
    assert_eq!(retry.next_pause(START_MS + 60_000), None);
  }

  #[test]
  fn a_clock_that_went_back_does_not_wait_longer() {
    let mut retry = OpenRetry::new(START_MS);
    let pause = retry.next_pause(START_MS - 5_000).unwrap();
    assert_eq!(pause, FIRST_RETRY);
    assert_eq!(retry.next_pause(START_MS + 20_000), None);
  }

  #[test]
  fn the_opening_state_is_tagged_json() {
    let json = serde_json::to_value(StoreOpening::Building { percent: 40 }).unwrap();
    assert_eq!(json, serde_json::json!({ "kind": "building", "percent": 40 }));
    let json = serde_json::to_value(StoreOpening::WaitingForFiles).unwrap();
    assert_eq!(json, serde_json::json!({ "kind": "waiting_for_files" }));
  }
}
