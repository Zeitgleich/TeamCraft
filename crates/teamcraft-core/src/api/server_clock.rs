//! How far the server's clock runs ahead of this device's, from the `Date` of the server's answers
//! (robustness.md, "Time"): a check that the members judge at the server's time (the signed
//! roster's freshness, e2ee.md §3.1) is judged here at the same time, not at a device clock that
//! may be days off.

use std::sync::atomic::{AtomicI64, Ordering};

use super::dpop::clock_offset_of;

/// Stands for "no `Date` read yet".
const UNKNOWN: i64 = i64::MIN;

/// The newest offset an answer's `Date` named; shared by the handles on one server.
#[derive(Debug)]
pub struct ServerClockOffset {
  offset_ms: AtomicI64,
}

impl ServerClockOffset {
  pub fn new() -> Self {
    Self {
      offset_ms: AtomicI64::new(UNKNOWN),
    }
  }

  /// Takes in an answer's `Date` (an IMF-fixdate). One that can't be read changes nothing.
  pub fn note_date(&self, date: &str) {
    if let Some(offset_secs) = clock_offset_of(date) {
      self
        .offset_ms
        .store(offset_secs.saturating_mul(1_000), Ordering::Relaxed);
    }
  }

  /// The server's clock minus this device's system clock, to the second; `None` before any `Date`.
  pub fn offset_ms(&self) -> Option<i64> {
    let offset_ms = self.offset_ms.load(Ordering::Relaxed);
    (offset_ms != UNKNOWN).then_some(offset_ms)
  }
}

impl Default for ServerClockOffset {
  fn default() -> Self {
    Self::new()
  }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;
  use crate::api::dpop::tests::http_date;
  use crate::clock::{Clock, SystemClock};

  const DAY_SECS: i64 = 86_400;

  #[test]
  fn nothing_is_known_before_a_date() {
    assert_eq!(ServerClockOffset::new().offset_ms(), None);
  }

  #[test]
  fn a_date_ahead_or_behind_gives_the_offset() {
    for days in [-3, 3] {
      let offset = ServerClockOffset::new();
      let server_now = SystemClock.now_ms().div_euclid(1_000) + days * DAY_SECS;
      offset.note_date(&http_date(server_now));
      let measured = offset.offset_ms().unwrap();
      assert!(
        (measured - days * DAY_SECS * 1_000).abs() <= 2_000,
        "{days} days: {measured}"
      );
    }
  }

  #[test]
  fn an_unreadable_date_keeps_the_last_offset() {
    let offset = ServerClockOffset::new();
    offset.note_date(&http_date(SystemClock.now_ms().div_euclid(1_000) + 600));
    let before = offset.offset_ms();
    offset.note_date("yesterday");
    offset.note_date("");
    assert_eq!(offset.offset_ms(), before);
  }
}
