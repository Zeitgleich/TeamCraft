//! Where the database key comes from (e2ee.md §9: "key in the OS keystore").

#[cfg(not(target_arch = "wasm32"))]
use std::cell::Cell;
#[cfg(not(target_arch = "wasm32"))]
use std::panic::{self, AssertUnwindSafe};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, PoisonError, mpsc};

use teamcraft_crypto::secret::{SYMMETRIC_KEY_LEN, SymmetricKey};

/// Name of the one thread every OS keystore call runs on.
#[cfg(not(target_arch = "wasm32"))]
const KEYSTORE_THREAD_NAME: &str = "teamcraft-keystore";

/// The queue of the keystore thread, which starts with the first call and runs for the rest of the
/// process (see [`run_outside_runtime`]).
#[cfg(not(target_arch = "wasm32"))]
static KEYSTORE_QUEUE: Mutex<Option<mpsc::Sender<KeystoreJob>>> = Mutex::new(None);

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
  /// Set on the keystore thread, so a call made from inside a call runs at once instead of waiting
  /// for the thread it is on.
  static IS_KEYSTORE_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Provides the 256-bit key of the local database, creating it on first use.
pub trait DatabaseKeySource {
  fn database_key(&self) -> Result<SymmetricKey, KeySourceError>;

  /// What the first bytes of a SQLCipher database keyed by this source hold. SQLCipher's own
  /// layout unless the platform needs the SQLite header in plaintext.
  fn file_header(&self) -> FileHeader {
    FileHeader::Encrypted
  }
}

/// What the first 32 bytes of a SQLCipher database file hold (e2ee.md §9.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileHeader {
  /// SQLCipher's default: a random salt, then ciphertext; the file looks like random bytes.
  Encrypted,
  /// SQLite's own header in plaintext (the magic string, page size, format numbers: nothing of
  /// the content), and the salt derived from the key instead of kept in the file. iOS kills a
  /// suspended app that holds a lock on a file in the shared App Group container unless it sees a
  /// SQLite database there (0xdead10cc, #2528).
  Plaintext,
}

/// A fixed key, for tests and for platforms that hand the key in from outside (mobile shells).
pub struct StaticKeySource {
  key: SymmetricKey,
  header: FileHeader,
}

#[derive(Debug, thiserror::Error)]
pub enum KeySourceError {
  #[error("OS keystore unavailable: {0}")]
  Keystore(String),
  #[error("stored database key has {0} bytes, expected {SYMMETRIC_KEY_LEN}")]
  InvalidKey(usize),
  /// The sealed file of local secrets could not be read or written (store/secret_vault.rs).
  #[error("the secrets file could not be used: {0}")]
  SecretsFile(String),
}

/// Why [`run_outside_runtime`] could not deliver the result of its call.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, thiserror::Error)]
pub enum KeystoreThreadError {
  #[error("could not start the keystore thread: {0}")]
  Spawn(#[source] std::io::Error),
  #[error("the keystore call panicked")]
  Panicked,
  /// The keystore thread is gone without an answer; the next call starts a new one.
  #[error("the keystore thread ended")]
  Ended,
}

/// One call waiting for the keystore thread.
#[cfg(not(target_arch = "wasm32"))]
type KeystoreJob = Box<dyn FnOnce() + Send>;

/// Runs a blocking OS keystore call on the keystore thread, outside any async runtime, and waits
/// for it. Every call of the process runs on that one thread, one after the other.
///
/// `keyring`'s Secret Service backend (Linux: GNOME Keyring, KWallet/ksecretd) talks D-Bus through
/// zbus' blocking API. With zbus' `tokio` feature, which the desktop build enables, that blocks on
/// a shared tokio runtime, and tokio panics when the calling thread already drives a runtime
/// ("Cannot start a runtime from within a runtime"): the client core calls the keystore from its
/// own runtime. The keystore thread carries no runtime context, so the call works from any caller,
/// and a panic in the backend comes back as an error instead of taking the caller's thread down.
///
/// One thread, not a fresh one per call, so calls never overlap: the Windows Credential Manager
/// loses changes made while another call runs. A delete that overlaps a write of any other entry
/// reports success, a read right after finds nothing, and later the entry is back (#2680: 482 of
/// 1500 deletes came back with overlapping callers, none with every call on one thread). Calls from
/// other processes can still overlap ours; nothing in this process can prevent that.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_outside_runtime<T: Send + 'static>(
  action: impl FnOnce() -> T + Send + 'static,
) -> Result<T, KeystoreThreadError> {
  if IS_KEYSTORE_THREAD.get() {
    // Waiting for the keystore thread here would wait for itself.
    return panic::catch_unwind(AssertUnwindSafe(action)).map_err(|_| KeystoreThreadError::Panicked);
  }
  let (answer, answered) = mpsc::sync_channel(1);
  send_to_keystore_thread(Box::new(move || {
    let outcome = panic::catch_unwind(AssertUnwindSafe(action));
    // The caller waits for this answer until it comes; a send fails only if the caller is gone.
    drop(answer.send(outcome));
  }))?;
  match answered.recv() {
    Ok(Ok(value)) => Ok(value),
    Ok(Err(_)) => Err(KeystoreThreadError::Panicked),
    Err(mpsc::RecvError) => Err(KeystoreThreadError::Ended),
  }
}

/// Queues a call for the keystore thread, starting the thread on the first call.
#[cfg(not(target_arch = "wasm32"))]
fn send_to_keystore_thread(job: KeystoreJob) -> Result<(), KeystoreThreadError> {
  let mut queue = KEYSTORE_QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
  let sender = match queue.take() {
    Some(sender) => sender,
    None => start_keystore_thread()?,
  };
  // Not put back when the thread is gone, so the next call starts a new one.
  sender.send(job).map_err(|_| KeystoreThreadError::Ended)?;
  *queue = Some(sender);
  Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn start_keystore_thread() -> Result<mpsc::Sender<KeystoreJob>, KeystoreThreadError> {
  let (sender, jobs) = mpsc::channel::<KeystoreJob>();
  std::thread::Builder::new()
    .name(KEYSTORE_THREAD_NAME.to_owned())
    .spawn(move || {
      IS_KEYSTORE_THREAD.set(true);
      for job in jobs {
        job();
      }
    })
    .map_err(KeystoreThreadError::Spawn)?;
  Ok(sender)
}

impl StaticKeySource {
  pub fn new(key: SymmetricKey) -> Self {
    Self {
      key,
      header: FileHeader::Encrypted,
    }
  }

  /// `key` for a database whose SQLite header stays in plaintext ([`FileHeader::Plaintext`]).
  pub fn with_plaintext_header(key: SymmetricKey) -> Self {
    Self {
      key,
      header: FileHeader::Plaintext,
    }
  }
}

impl DatabaseKeySource for StaticKeySource {
  fn database_key(&self) -> Result<SymmetricKey, KeySourceError> {
    Ok(self.key.duplicate())
  }

  fn file_header(&self) -> FileHeader {
    self.header
  }
}

impl std::fmt::Debug for StaticKeySource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("StaticKeySource([redacted])")
  }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
  use super::*;

  mod outside_runtime {
    use super::*;

    #[tokio::test]
    async fn a_blocking_runtime_call_works_from_inside_a_runtime() {
      // What zbus' blocking API does under the hood; called directly here, it panics.
      let answer = run_outside_runtime(|| block_on_fresh_runtime(async { 42 })).unwrap();
      assert_eq!(answer, 42);
    }

    #[tokio::test]
    async fn the_call_sees_no_runtime_context() {
      let has_runtime = run_outside_runtime(|| tokio::runtime::Handle::try_current().is_ok()).unwrap();
      assert!(!has_runtime);
    }

    #[test]
    fn a_panicking_call_is_an_error() {
      let outcome = run_outside_runtime(|| panic!("backend bug"));
      assert!(
        matches!(outcome, Err(KeystoreThreadError::Panicked)),
        "{outcome:?}"
      );
    }

    /// #2680: the Windows Credential Manager loses deletes when calls overlap, so no two keystore
    /// calls of the process may run at once, whichever threads they come from.
    #[test]
    fn every_call_runs_on_the_one_keystore_thread() {
      let first = run_outside_runtime(current_thread).unwrap();
      let callers: Vec<_> = (0..8)
        .map(|_| std::thread::spawn(|| run_outside_runtime(current_thread).unwrap()))
        .collect();
      for caller in callers {
        assert_eq!(caller.join().unwrap(), first);
      }
      assert_eq!(run_outside_runtime(current_thread).unwrap(), first);
      assert_ne!(first.0, std::thread::current().id());
      assert_eq!(first.1.as_deref(), Some(KEYSTORE_THREAD_NAME));
    }

    #[test]
    fn a_panicking_call_leaves_the_thread_to_the_next_call() {
      let before = run_outside_runtime(current_thread).unwrap();
      assert!(matches!(
        run_outside_runtime(|| panic!("backend bug")),
        Err(KeystoreThreadError::Panicked)
      ));
      assert_eq!(run_outside_runtime(current_thread).unwrap(), before);
    }

    #[test]
    fn a_call_from_inside_a_call_runs_at_once() {
      let (outer, inner) = run_outside_runtime(|| {
        let inner = run_outside_runtime(current_thread).unwrap();
        (current_thread(), inner)
      })
      .unwrap();
      assert_eq!(inner, outer);
    }
  }

  fn current_thread() -> (std::thread::ThreadId, Option<String>) {
    let thread = std::thread::current();
    (thread.id(), thread.name().map(str::to_owned))
  }

  fn block_on_fresh_runtime<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
      .build()
      .unwrap()
      .block_on(future)
  }
}
