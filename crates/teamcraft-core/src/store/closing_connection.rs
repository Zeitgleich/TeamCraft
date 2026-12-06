//! Closing the sealed store's SQLite connections one at a time (issue #2542).
//!
//! In WAL mode SQLite removes the log (`-wal`) and its shared memory (`-shm`) when the last
//! connection to the database closes: that one checkpoints, and only if it gets the database's
//! exclusive lock, which it can't while another connection still holds its shared lock. The app's
//! threads (the writer, the log purge, the read lanes) close their connections at the same moment
//! when the app is suspended or the handle goes: two closing together each saw the other still
//! open, neither removed the files, and every connection was closed with the `-shm` left behind.
//! On iOS a suspended app that keeps it in the App Group container is killed (0xdead10cc, #2528);
//! the next opening also replays a log the close should have written back.
//!
//! So a connection closes only in its turn: the last one to close finds every other one closed
//! and removes the files.

use std::ops::Deref;
use std::sync::{Condvar, Mutex, PoisonError};

use rusqlite::Connection;
#[cfg(all(feature = "web-sqlite", target_arch = "wasm32"))]
use teamcraft_web_sqlite::rusqlite;

/// Whether a connection of this process is closing now. One turn for every database of the
/// process: closes are rare and short (a checkpoint of what is left in the log).
static IS_CLOSING: Mutex<bool> = Mutex::new(false);
/// Raised when a close ends.
static CLOSE_ENDED: Condvar = Condvar::new();

/// A connection of the sealed store that closes in its turn.
pub(crate) struct ClosingConnection {
  /// Declared first, so it closes before `turn` lets the next close go.
  connection: Connection,
  maybe_turn: Option<CloseTurn>,
}

/// The turn to close, taken when a [`ClosingConnection`] is dropped; ends when this is.
struct CloseTurn;

impl ClosingConnection {
  pub(crate) fn new(connection: Connection) -> Self {
    Self {
      connection,
      maybe_turn: None,
    }
  }
}

impl Deref for ClosingConnection {
  type Target = Connection;

  fn deref(&self) -> &Connection {
    &self.connection
  }
}

impl Drop for ClosingConnection {
  fn drop(&mut self) {
    // The fields drop after this: the connection closes, then the turn ends.
    self.maybe_turn = Some(CloseTurn::take());
  }
}

impl CloseTurn {
  /// Waits until no other connection of this process is closing.
  fn take() -> Self {
    let is_closing = IS_CLOSING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut is_closing = CLOSE_ENDED
      .wait_while(is_closing, |is_closing| *is_closing)
      .unwrap_or_else(PoisonError::into_inner);
    *is_closing = true;
    Self
  }
}

impl Drop for CloseTurn {
  fn drop(&mut self) {
    // A poisoned lock only means a thread panicked while it held it; the flag is still right.
    *IS_CLOSING.lock().unwrap_or_else(PoisonError::into_inner) = false;
    CLOSE_ENDED.notify_one();
  }
}

#[cfg(test)]
mod tests {
  use std::sync::mpsc;
  use std::time::Duration;

  use super::*;

  /// A close waits while another one runs, and goes once that one ended.
  #[test]
  fn a_close_waits_for_the_one_that_runs() {
    let running = CloseTurn::take();
    let (closed, was_closed) = mpsc::channel();
    let close = std::thread::spawn(move || {
      drop(ClosingConnection::new(Connection::open_in_memory().unwrap()));
      closed.send(()).unwrap();
    });
    // Never closes while the turn is taken; the wait only bounds a test that would fail.
    assert!(was_closed.recv_timeout(Duration::from_millis(100)).is_err());
    drop(running);
    was_closed.recv_timeout(Duration::from_secs(60)).unwrap();
    close.join().unwrap();
  }
}
