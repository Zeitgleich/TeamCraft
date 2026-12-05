//! How many message records a thread decoded (docs/unread-model.md §5, step 1): a sealed record
//! opened and decoded, or an SQLCipher row's record decoded. Each costs about 1.1 ms on a mid-range
//! phone (#2477), so the number of them is what a slow read job spent its time on; a decoded
//! message served from a cache costs nothing and is not counted.
//!
//! The count is per thread, so a job reads its own share as the difference of [`decoded_rows`]
//! before and after it ran: the apps' read lanes each run one job at a time on their own thread
//! (`teamcraft-ffi`'s `perf_jobs`), and a test reads what one call cost. A job on an async engine
//! thread also counts what other tasks of that thread did while it awaited.

use std::cell::Cell;

thread_local! {
  static DECODED: Cell<u64> = const { Cell::new(0) };
}

/// Message records this thread decoded so far; only the difference between two reads means
/// anything.
pub fn decoded_rows() -> u64 {
  DECODED.with(Cell::get)
}

/// One message record was decoded on this thread.
pub(crate) fn note_decoded() {
  DECODED.with(|decoded| decoded.set(decoded.get().wrapping_add(1)));
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn each_thread_counts_its_own_decodes() {
    let before = decoded_rows();
    note_decoded();
    note_decoded();
    let other = std::thread::spawn(|| {
      let before = decoded_rows();
      note_decoded();
      decoded_rows().wrapping_sub(before)
    })
    .join()
    .unwrap();
    assert_eq!(other, 1);
    assert_eq!(decoded_rows().wrapping_sub(before), 2);
  }
}
