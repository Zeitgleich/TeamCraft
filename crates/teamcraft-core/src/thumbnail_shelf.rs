//! The thumbnails the core's answers named lately (issue #2674). An answer carries a
//! [`ThumbnailRef`] in place of a thumbnail's bytes and puts the bytes here; the app reads them once
//! with `ChatQuery::Thumbnails` and keeps them itself, so an album's thumbnails cross to the app
//! once per run instead of in every read of its message and draft.
//!
//! One shelf per process: the apps answer from several backends (the mobile apps' read threads,
//! the engine), and a thumbnail named by one is fetched through another. Bounded by
//! [`SHELF_BUDGET_BYTES`], least recently named first out; every answer that names a thumbnail
//! names it again, so what a screen shows stays. One that was dropped before the app fetched it
//! (more than the budget of other thumbnails named in between) reads as missing, and is here again
//! with the next answer that names it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use teamcraft_client_api::thumbnails::{ThumbnailBytes, ThumbnailKey, ThumbnailRef};

/// Bytes the shelf keeps at most: several hundred thumbnails (at most `MAX_THUMBNAIL_BYTES` each,
/// tens of KB usually), more than any screen or page of files names at once.
pub const SHELF_BUDGET_BYTES: usize = 24 * 1024 * 1024;

static SHELF: LazyLock<Mutex<Shelf>> = LazyLock::new(|| Mutex::new(Shelf::new(SHELF_BUDGET_BYTES)));

/// Thumbnails by key, least recently named first out.
struct Shelf {
  budget_bytes: usize,
  used_bytes: usize,
  /// Bumped on every naming: the order of [`Self::by_use`].
  clock: u64,
  entries: HashMap<ThumbnailKey, Entry>,
  by_use: BTreeMap<u64, ThumbnailKey>,
}

struct Entry {
  bytes: Arc<[u8]>,
  last_named: u64,
}

/// Puts `bytes` on the shelf and returns their reference for an answer.
pub fn shelve(bytes: &[u8]) -> ThumbnailRef {
  let reference = ThumbnailRef::of(bytes);
  lock().keep(&reference.key, bytes);
  reference
}

/// The thumbnails of `keys` the shelf holds, in the order asked; a missing one has no bytes.
pub fn find(keys: &[ThumbnailKey]) -> Vec<ThumbnailBytes> {
  let shelf = lock();
  keys
    .iter()
    .map(|key| ThumbnailBytes {
      key: key.clone(),
      maybe_bytes: shelf.get(key).map(|bytes| bytes.to_vec()),
    })
    .collect()
}

/// Drops every thumbnail: the account they were decrypted for left this process.
pub fn clear() {
  lock().clear();
}

fn lock() -> std::sync::MutexGuard<'static, Shelf> {
  // A panic while holding the lock leaves a consistent map (every change is one insert or remove).
  SHELF.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shelf {
  fn new(budget_bytes: usize) -> Self {
    Self {
      budget_bytes,
      used_bytes: 0,
      clock: 0,
      entries: HashMap::new(),
      by_use: BTreeMap::new(),
    }
  }

  /// Keeps `bytes` under `key`, or marks the ones kept as named now; drops the least recently named
  /// beyond the budget. One larger than the whole budget isn't kept.
  fn keep(&mut self, key: &ThumbnailKey, bytes: &[u8]) {
    self.clock += 1;
    let now = self.clock;
    if let Some(entry) = self.entries.get_mut(key) {
      self.by_use.remove(&entry.last_named);
      entry.last_named = now;
      self.by_use.insert(now, key.clone());
      return;
    }
    if bytes.len() > self.budget_bytes {
      return;
    }
    self.entries.insert(
      key.clone(),
      Entry {
        bytes: Arc::from(bytes),
        last_named: now,
      },
    );
    self.by_use.insert(now, key.clone());
    self.used_bytes += bytes.len();
    self.trim();
  }

  fn get(&self, key: &ThumbnailKey) -> Option<Arc<[u8]>> {
    self.entries.get(key).map(|entry| entry.bytes.clone())
  }

  fn trim(&mut self) {
    while self.used_bytes > self.budget_bytes {
      let Some((_, oldest)) = self.by_use.pop_first() else {
        return;
      };
      if let Some(entry) = self.entries.remove(&oldest) {
        self.used_bytes -= entry.bytes.len();
      }
    }
  }

  fn clear(&mut self) {
    self.entries.clear();
    self.by_use.clear();
    self.used_bytes = 0;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_thumbnail_is_found_by_the_key_its_answer_named() {
    let mut shelf = Shelf::new(1024);
    let reference = ThumbnailRef::of(b"picture");
    shelf.keep(&reference.key, b"picture");
    assert_eq!(shelf.get(&reference.key).as_deref(), Some(&b"picture"[..]));
    assert_eq!(shelf.get(&ThumbnailKey::of(b"other")), None);
  }

  #[test]
  fn the_least_recently_named_go_first_beyond_the_budget() {
    let mut shelf = Shelf::new(10);
    let (a, b, c) = (
      ThumbnailKey::of(b"a"),
      ThumbnailKey::of(b"b"),
      ThumbnailKey::of(b"c"),
    );
    shelf.keep(&a, &[1; 4]);
    shelf.keep(&b, &[2; 4]);
    // Named again: now newer than b.
    shelf.keep(&a, &[1; 4]);
    shelf.keep(&c, &[3; 4]);
    assert!(shelf.get(&b).is_none(), "the oldest named went");
    assert!(shelf.get(&a).is_some() && shelf.get(&c).is_some());
    assert_eq!(shelf.used_bytes, 8);
  }

  #[test]
  fn one_larger_than_the_budget_is_not_kept() {
    let mut shelf = Shelf::new(4);
    let key = ThumbnailKey::of(b"large");
    shelf.keep(&key, &[0; 5]);
    assert!(shelf.get(&key).is_none());
    assert_eq!(shelf.used_bytes, 0);
  }

  #[test]
  fn the_same_bytes_are_kept_once() {
    let mut shelf = Shelf::new(100);
    let key = ThumbnailKey::of(b"same");
    shelf.keep(&key, b"same");
    shelf.keep(&key, b"same");
    assert_eq!(shelf.used_bytes, 4);
    assert_eq!(shelf.by_use.len(), 1);
  }

  #[test]
  fn clearing_drops_everything() {
    let mut shelf = Shelf::new(100);
    let key = ThumbnailKey::of(b"x");
    shelf.keep(&key, b"x");
    shelf.clear();
    assert!(shelf.get(&key).is_none());
    assert_eq!(shelf.used_bytes, 0);
  }

  #[test]
  fn the_process_shelf_hands_out_what_an_answer_named() {
    let reference = shelve(b"process-wide thumbnail");
    let found = find(&[reference.key.clone(), ThumbnailKey::of(b"never named")]);
    assert_eq!(
      found[0].maybe_bytes.as_deref(),
      Some(&b"process-wide thumbnail"[..])
    );
    assert_eq!(found[1].maybe_bytes, None);
  }
}
