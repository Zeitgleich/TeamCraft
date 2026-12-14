//! The local search index brought up to date on a thread of its own (issue #2534).
//!
//! A step of the indexer ([`SearchIndexer::step`]: tantivy's indexing, its commit and merges, and
//! the save's groups of writes) took about a second on a phone, p95 1.8 s, and ran on the client's
//! thread: the sync loop and every engine job waited for it. The step only needs the store, so a
//! host that can give it a view of the store of its own (a read connection that writes through the
//! writer, like the app's read lanes) runs it here: the client's upkeep only wakes the thread
//! ([`crate::Client::index_search_step`]), and the thread works through the queue in steps. The
//! steps write in small groups (issue #1967, [`crate::search_index`]), so the engine's own groups
//! come in between; the indexing itself holds no group at all.
//!
//! The thread keeps its copy of the index in memory between the paced steps (reading it back
//! decrypts every file of the index), and gives it back once it had nothing to do for a little
//! longer than the pace ([`SearchIndexSettings::keep_loaded`]). It ends once the handle is dropped,
//! after the step it is in.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::time::Duration;

use crate::search_index::{SearchIndexSettings, SearchIndexer};
use crate::store::LocalStore;

/// The handle on the indexing thread; dropping it ends the thread.
#[derive(Debug)]
pub struct SearchIndexThread {
  /// Room for one wake: one that waits already covers the next.
  wake: SyncSender<()>,
}

impl SearchIndexThread {
  /// Starts the thread over `store`, indexing and merging as `settings` say. `keep` is held for as
  /// long as the thread runs and dropped when it ends, after the store (a host's note that a thread
  /// still has the store open).
  pub fn start<S, K>(store: S, settings: SearchIndexSettings, keep: K) -> std::io::Result<Self>
  where
    S: LocalStore + Send + 'static,
    K: Send + 'static,
  {
    Self::start_with(store, settings, keep, |_| {})
  }

  /// Asks the thread to index what waits. Never waits.
  pub fn request(&self) {
    match self.wake.try_send(()) {
      // A wake waits already: the thread looks at the whole queue anyway.
      Ok(()) | Err(TrySendError::Full(())) => {},
      Err(TrySendError::Disconnected(())) => tracing::debug!("the search index thread has ended"),
    }
  }

  fn start_with<S, K>(
    store: S,
    settings: SearchIndexSettings,
    keep: K,
    #[cfg_attr(not(test), allow(unused_variables))] observe: impl Fn(Observed) + Send + 'static,
  ) -> std::io::Result<Self>
  where
    S: LocalStore + Send + 'static,
    K: Send + 'static,
  {
    let (wake, woken) = mpsc::sync_channel(1);
    std::thread::Builder::new()
      .name("teamcraft-search-index".into())
      .spawn(move || {
        // Moved into locals, so the store is dropped (its connection closed) before `keep` tells
        // the host the thread let go of it. Left in the closure's captures, the store would drop
        // after the body's locals: the host stopped waiting while its connection still closed,
        // and a process exiting then crashed in SQLCipher's torn-down state (#2640).
        let _keep = keep;
        let store = store;
        run(&store, &woken, &settings, &observe);
      })?;
    Ok(Self { wake })
  }
}

/// What [`run`] reports to an observer (tests): a step begins, or the queue is done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Observed {
  Stepping,
  Done,
}

/// The thread: waits for a wake, then steps until the queue is done or the handle went.
fn run(
  store: &impl LocalStore,
  woken: &Receiver<()>,
  settings: &SearchIndexSettings,
  observe: &dyn Fn(Observed),
) {
  let mut indexer = SearchIndexer::with_settings(settings);
  let keep_loaded: Duration = settings.keep_loaded();
  loop {
    let wake = if indexer.is_loaded() {
      match woken.recv_timeout(keep_loaded) {
        Ok(()) => Ok(()),
        Err(RecvTimeoutError::Timeout) => {
          indexer.release();
          continue;
        },
        Err(RecvTimeoutError::Disconnected) => Err(()),
      }
    } else {
      woken.recv().map_err(|_| ())
    };
    if wake.is_err() {
      return;
    }
    loop {
      observe(Observed::Stepping);
      match indexer.step(store, settings.step_messages) {
        Ok(step) if step.is_done => break,
        Ok(_) => {},
        Err(error) => {
          tracing::warn!(%error, "the local search index was not brought up to date");
          indexer.release();
          break;
        },
      }
      // A backlog goes on step after step, unless the handle went meanwhile.
      if matches!(woken.try_recv(), Err(TryRecvError::Disconnected)) {
        return;
      }
    }
    observe(Observed::Done);
  }
}

#[cfg(test)]
mod tests {
  use std::sync::mpsc::Sender;
  use std::sync::{Arc, Mutex};

  use std::sync::atomic::{AtomicI64, Ordering};

  use teamcraft_proto::ClientMessageId;

  use super::*;
  use crate::search_index::read_pending;
  use crate::store::tests::id;
  use crate::store::{MemoryStore, MessageContent, StoredMessage, Table, TrackedStore, write_group};

  #[test]
  fn waking_the_thread_never_waits_for_its_step() {
    let store = TrackedStore::new(Arc::new(MemoryStore::new()));
    queue_messages(&store, 50);
    let (events, seen) = mpsc::channel();
    let gate = Gate::closed();
    let thread = SearchIndexThread::start_with(store.clone(), steps_of(10), (), {
      let gate = gate.clone();
      observed_by(events, move || gate.wait())
    })
    .unwrap();
    thread.request();
    assert_eq!(seen.recv().unwrap(), Observed::Stepping);

    // The step is held: the engine's side goes on, wakes again and writes, none of it waiting.
    for _ in 0..100 {
      thread.request();
    }
    write_group(&store, || store.put(Table::Users, "1", b"{}")).unwrap();

    gate.open();
    wait_until_done(&seen);
    assert!(read_pending(&store).unwrap().is_empty());
  }

  #[test]
  fn a_backlog_is_worked_through_step_after_step() {
    let store = TrackedStore::new(Arc::new(MemoryStore::new()));
    queue_messages(&store, 95);
    let (events, seen) = mpsc::channel();
    let thread =
      SearchIndexThread::start_with(store.clone(), steps_of(10), (), observed_by(events, || {})).unwrap();
    thread.request();
    let steps = wait_until_done(&seen);
    assert!(steps >= 10, "{steps} steps for 95 messages of 10 a step");
    assert!(read_pending(&store).unwrap().is_empty());

    // Later messages wait for the next wake.
    queue_messages(&store, 3);
    thread.request();
    wait_until_done(&seen);
    assert!(read_pending(&store).unwrap().is_empty());
  }

  #[test]
  fn the_thread_ends_with_its_handle_and_lets_go_of_what_it_keeps() {
    let store = TrackedStore::new(Arc::new(MemoryStore::new()));
    let (kept, released) = mpsc::channel::<()>();
    let thread = SearchIndexThread::start(store, steps_of(10), kept).unwrap();
    drop(thread);
    // The sender it kept goes with the thread.
    assert!(released.recv().is_err());
  }

  /// #2640: what the thread keeps tells the host it let go of the store, so it goes after the
  /// store: a host that stops waiting then may exit, and a connection still closing crashed.
  #[test]
  fn the_store_is_closed_before_the_thread_lets_go_of_what_it_keeps() {
    let memory = Arc::new(MemoryStore::new());
    let maybe_store = Arc::downgrade(&memory);
    let (closed, was_closed) = mpsc::channel();
    let thread = SearchIndexThread::start(
      TrackedStore::new(memory),
      steps_of(10),
      StoreClosedCheck { maybe_store, closed },
    )
    .unwrap();
    drop(thread);
    assert_eq!(was_closed.recv(), Ok(true), "the store was still open");
  }

  /// Settings with steps of `messages`.
  fn steps_of(messages: usize) -> SearchIndexSettings {
    SearchIndexSettings {
      step_messages: messages,
      ..SearchIndexSettings::default()
    }
  }

  /// Writes `count` new messages into one conversation, as a receive does: they wait for the index.
  fn queue_messages(store: &impl LocalStore, count: usize) {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    for _ in 0..count {
      let n = NEXT.fetch_add(1, Ordering::Relaxed);
      let message = StoredMessage {
        conversation_id: id(7),
        client_message_id: ClientMessageId::random(),
        maybe_server_id: Some(id(1_000 + n)),
        sender_user_id: id(1),
        maybe_thread_id: None,
        sent_at_ms: n,
        content: MessageContent::text("a queued message", Vec::new()),
        is_edited: false,
        edits: Vec::new(),
        maybe_edit_id: None,
        is_pinned: false,
        maybe_verified_commit: None,
        maybe_server_change: None,
        maybe_unreadable: None,
      };
      store.upsert_message(&message).unwrap();
    }
  }

  /// Counts the steps until the thread says the queue is done.
  fn wait_until_done(seen: &Receiver<Observed>) -> usize {
    let mut steps = 0;
    loop {
      match seen.recv_timeout(Duration::from_secs(30)).unwrap() {
        Observed::Stepping => steps += 1,
        Observed::Done => return steps,
      }
    }
  }

  /// Reports to `events`; `before_step` runs as a step begins.
  fn observed_by(
    events: Sender<Observed>,
    before_step: impl Fn() + Send + 'static,
  ) -> impl Fn(Observed) + Send {
    let events = Mutex::new(events);
    move |observed| {
      let _ = events.lock().unwrap().send(observed);
      if matches!(observed, Observed::Stepping) {
        before_step();
      }
    }
  }

  /// Kept by the thread; tells, when dropped, whether the store was gone by then.
  struct StoreClosedCheck {
    maybe_store: std::sync::Weak<MemoryStore>,
    closed: Sender<bool>,
  }

  impl Drop for StoreClosedCheck {
    fn drop(&mut self) {
      // A test that already failed has dropped the receiver; nothing to tell then.
      let _ = self.closed.send(self.maybe_store.upgrade().is_none());
    }
  }

  /// Holds the thread's first step until the test opens it.
  #[derive(Clone)]
  struct Gate(Arc<(Mutex<bool>, std::sync::Condvar)>);

  impl Gate {
    fn closed() -> Self {
      Self(Arc::new((Mutex::new(false), std::sync::Condvar::new())))
    }

    fn wait(&self) {
      let (open, changed) = &*self.0;
      let mut is_open = open.lock().unwrap();
      while !*is_open {
        is_open = changed.wait(is_open).unwrap();
      }
    }

    fn open(&self) {
      let (open, changed) = &*self.0;
      *open.lock().unwrap() = true;
      changed.notify_all();
    }
  }
}
