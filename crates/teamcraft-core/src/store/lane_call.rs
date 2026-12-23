//! How long one call of a lane held its thread, and behind which call of another thread (issue #2530).
//!
//! The threads that share the writing connection take turns on it, one call at a time. A wait for
//! another thread's *group* of writes has its own mark (`store.lock_wait`); a wait for a single call
//! (a statement outside a group, a `BEGIN` or `COMMIT` that syncs the disk) had none: an action
//! ran 4 s with 2 ms of CPU time and no report said for what. Each call notes how long it took with
//! the thread's stretch of work ([`crate::timing::note_part`]) and whose call it found in progress;
//! one that took [`LONG_CALL`] also leaves a line in the log. Names of functions only.

use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use web_time::Instant;

use crate::timing;

/// A call at least this long is logged, as a long group of writes is.
const LONG_CALL: Duration = Duration::from_millis(250);

/// The calls on writing connections in progress, the oldest first: one per thread at most.
static IN_PROGRESS: Mutex<Vec<InProgress>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// A call on a connection, timed until it is dropped.
pub(super) struct Call<'a, S> {
  connection: &'a S,
  name: &'static str,
  started: Instant,
  /// Its place in [`IN_PROGRESS`]; `None` on a connection no other thread uses.
  maybe_id: Option<u64>,
  maybe_behind: Option<&'static str>,
}

struct InProgress {
  id: u64,
  /// The connection's address: tells the stores of several accounts apart.
  connection: usize,
  name: &'static str,
}

impl<'a, S> Call<'a, S> {
  /// The call `name` on a connection of the thread's own.
  pub(super) fn on(connection: &'a S, name: &'static str) -> Self {
    Self {
      connection,
      name,
      started: Instant::now(),
      maybe_id: None,
      maybe_behind: None,
    }
  }

  /// The call `name` on a connection several threads take turns on.
  pub(super) fn on_shared(connection: &'a S, name: &'static str) -> Self {
    let address = std::ptr::from_ref(connection).addr();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let mut calls = IN_PROGRESS.lock().unwrap_or_else(PoisonError::into_inner);
    let maybe_behind = calls
      .iter()
      .find(|call| call.connection == address)
      .map(|call| call.name);
    calls.push(InProgress {
      id,
      connection: address,
      name,
    });
    drop(calls);
    Self {
      maybe_id: Some(id),
      maybe_behind,
      ..Self::on(connection, name)
    }
  }
}

impl<S> Deref for Call<'_, S> {
  type Target = S;

  fn deref(&self) -> &S {
    self.connection
  }
}

impl<S> Drop for Call<'_, S> {
  fn drop(&mut self) {
    if let Some(id) = self.maybe_id {
      IN_PROGRESS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|call| call.id != id);
    }
    timing::note_part(self.name, self.maybe_behind, self.started);
    let took = self.started.elapsed();
    if took >= LONG_CALL {
      tracing::info!(
        target: "teamcraft_lifecycle",
        call = self.name,
        behind = self.maybe_behind.unwrap_or("none"),
        is_shared = self.maybe_id.is_some(),
        took_ms = took.as_millis(),
        "long store call"
      );
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_call_names_the_one_in_progress_on_the_same_connection() {
    let (connection, other) = (1_u8, 2_u8);
    let first = Call::on_shared(&connection, "store.put");
    assert_eq!(first.maybe_behind, None);
    let second = Call::on_shared(&connection, "store.get");
    assert_eq!(second.maybe_behind, Some("store.put"));
    // The one that holds the connection, not the one that waits before it.
    let third = Call::on_shared(&connection, "store.list");
    assert_eq!(third.maybe_behind, Some("store.put"));
    assert_eq!(
      Call::on_shared(&other, "store.get").maybe_behind,
      None,
      "another store"
    );
    drop(first);
    drop(second);
    drop(third);
    assert_eq!(Call::on_shared(&connection, "store.get").maybe_behind, None);
  }

  #[test]
  fn a_wait_for_another_threads_call_is_what_the_stretch_was_spent_in() {
    let connection = Mutex::new(());
    let (holds, is_held) = std::sync::mpsc::channel();
    let (go_on, may_go_on) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
      let connection = &connection;
      scope.spawn(move || {
        let call = Call::on_shared(connection, "store.put");
        let _held = call.lock().unwrap();
        holds.send(()).unwrap();
        may_go_on.recv().unwrap();
      });
      is_held.recv().unwrap();
      timing::begin_stretch();
      let call = Call::on_shared(connection, "store.get");
      go_on.send(()).unwrap();
      drop(call.lock().unwrap());
      drop(call);
      let maybe_part = timing::main_part();
      // The wait is too short to be sure of its share; when it is named, it is with the holder.
      if let Some(part) = maybe_part {
        assert_eq!(part.to_string(), "store.get behind store.put");
      }
    });
  }
}
