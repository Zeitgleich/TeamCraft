//! The store the web core runs on: the sealed records ([`BrowserStore`]) for a core in the page
//! (guests, and members whose core runs there until S7), and the encrypted SQLite store for a
//! member's core in its worker (store plan S6, `store_move`). One type, so the core and everything
//! that takes its client is written once; it reads and writes as a [`LocalStore`] through either.
//!
//! What only the web core asks of its store (flushing before a request that changes server state,
//! the page going away, the "unsaved changes" signal of e2ee.md §9.4) is here, per store.

use std::ops::Deref;

#[cfg(feature = "web-sqlite")]
use std::cell::Cell;

use super::BrowserStore;
use crate::store::{LocalStore, StoreError};
#[cfg(feature = "web-sqlite")]
use crate::store::{SqlCipherStore, WriteHealth};

/// What the web core calls on the SQL store, through a trait object ([`SqlWebStore`]).
#[cfg(feature = "web-sqlite")]
trait SqlHandle {
  fn local(&self) -> &(dyn LocalStore + 'static);
  fn write_health(&self) -> WriteHealth;
  fn forget_lost_writes(&self);
  fn purge_freed_soon(&self);
}

/// Room the origin's storage must have left for a lost group of writes not to count as a full quota:
/// a group of a catch-up writes a few MiB.
#[cfg(feature = "web-sqlite")]
const MIN_ROOM_BYTES: u64 = 16 * 1024 * 1024;

/// The web core's store.
#[allow(
  clippy::large_enum_variant,
  reason = "one store per core, held once behind an `Rc`: its size doesn't add up"
)]
pub enum WebStore {
  /// The sealed records, in IndexedDB or on OPFS.
  Sealed(BrowserStore),
  /// The encrypted SQLite store in the member core's worker.
  #[cfg(feature = "web-sqlite")]
  Sql(SqlWebStore),
}

/// The SQL store as the web core holds it: SQLite answers a write at once, so what the sealed
/// store's queue keeps (writes waiting for room) is only whether a group was lost, and whether the
/// origin's quota was why.
///
/// The store is held behind [`SqlHandle`], a trait object made in the `sql_store` split
/// (`teamcraft-ui` `areas::open_sql_store`): the app's main module, which a guest loads before
/// the lobby and the desktop page compiles, then holds no direct call into SQLite, only calls
/// through the object's table, and the splitter leaves SQLite in the split (#2633).
#[cfg(feature = "web-sqlite")]
pub struct SqlWebStore {
  store: Box<dyn SqlHandle>,
  /// The last lost group found the origin's storage full: the owner pauses its sync (#1201).
  is_quota_full: Cell<bool>,
}

impl WebStore {
  /// The sealed store.
  pub fn sealed(store: BrowserStore) -> Self {
    Self::Sealed(store)
  }

  /// The SQL store opened in the member core's worker.
  #[cfg(feature = "web-sqlite")]
  pub fn sql(store: SqlCipherStore) -> Self {
    Self::Sql(SqlWebStore {
      store: Box::new(store),
      is_quota_full: Cell::new(false),
    })
  }

  /// Whether this is the encrypted SQLite store.
  pub fn is_sql(&self) -> bool {
    !matches!(self, Self::Sealed(_))
  }

  /// Whether the store's files are on OPFS (the core's worker): the record log or the SQL store.
  pub fn is_on_opfs(&self) -> bool {
    match self {
      Self::Sealed(store) => store.is_on_opfs(),
      #[cfg(feature = "web-sqlite")]
      Self::Sql(_) => true,
    }
  }

  /// Makes everything written so far durable; fails with the reason while writes are unsaved.
  /// The sealed store writes what waits; the SQL store wrote every commit already, and reports a
  /// group it lost: [`StoreError::QuotaExceeded`] while the origin's storage is full.
  pub async fn flush(&self) -> Result<(), StoreError> {
    match self {
      Self::Sealed(store) => store.flush().await,
      #[cfg(feature = "web-sqlite")]
      Self::Sql(store) => store.flush().await,
    }
  }

  /// The page is being hidden, frozen or unloaded: the sealed store saves what it can now; the SQL
  /// store writes its log back soon (its commits are in the log already).
  pub fn write_now(&self) {
    match self {
      Self::Sealed(store) => store.write_now(),
      #[cfg(feature = "web-sqlite")]
      Self::Sql(store) => store.store.purge_freed_soon(),
    }
  }

  /// Changes with every write: a reader can tell whether anything was written since it last
  /// looked.
  pub fn write_revision(&self) -> u32 {
    match self {
      Self::Sealed(store) => store.write_revision(),
      #[cfg(feature = "web-sqlite")]
      Self::Sql(store) => store.store.write_health().commits,
    }
  }

  /// Whether the owner should pause its sync: writes wait for room (sealed), or the last group was
  /// lost to a full quota (SQL; until a flush finds room again).
  pub fn is_backlogged(&self) -> bool {
    match self {
      Self::Sealed(store) => store.is_backlogged(),
      #[cfg(feature = "web-sqlite")]
      Self::Sql(store) => store.is_quota_full.get(),
    }
  }
}

impl Deref for WebStore {
  type Target = dyn LocalStore;

  fn deref(&self) -> &Self::Target {
    match self {
      Self::Sealed(store) => store,
      #[cfg(feature = "web-sqlite")]
      Self::Sql(store) => store.store.local(),
    }
  }
}

#[cfg(feature = "web-sqlite")]
impl SqlHandle for SqlCipherStore {
  fn local(&self) -> &(dyn LocalStore + 'static) {
    self
  }

  fn write_health(&self) -> WriteHealth {
    SqlCipherStore::write_health(self)
  }

  fn forget_lost_writes(&self) {
    SqlCipherStore::forget_lost_writes(self);
  }

  fn purge_freed_soon(&self) {
    LocalStore::purge_freed_soon(self);
  }
}

#[cfg(feature = "web-sqlite")]
impl SqlWebStore {
  /// A lost group is reported once: as [`StoreError::QuotaExceeded`] for as long as the origin's
  /// storage stays full (the sync pauses meanwhile), else as the failed group it was. Once there is
  /// room again it is forgotten: what it held comes back with the sync.
  async fn flush(&self) -> Result<(), StoreError> {
    if !self.store.write_health().has_lost {
      self.is_quota_full.set(false);
      return Ok(());
    }
    if storage_room().await.is_some_and(|room| room < MIN_ROOM_BYTES) {
      if !self.is_quota_full.replace(true) {
        tracing::warn!("the origin's storage is full; a group of local writes was lost");
      }
      return Err(StoreError::QuotaExceeded);
    }
    let was_full = self.is_quota_full.replace(false);
    self.store.forget_lost_writes();
    if was_full {
      tracing::info!("the origin's storage has room again");
      return Ok(());
    }
    Err(StoreError::GroupFailed(
      "a group of local writes was not saved".into(),
    ))
  }
}

/// Deletes the store `name` wherever it is: its SQL store's pool, the record log, and the IndexedDB
/// database (records and the key's wrapping). Every store of it must be closed.
pub async fn delete_web_store(name: &str) -> Result<(), StoreError> {
  #[cfg(feature = "web-sqlite")]
  super::delete_sql_store(name).await?;
  super::OpfsStore::delete(name).await
}

/// Whether the store `name` left the page for the core's worker: OPFS holds its record log's files
/// or its SQL store's pool. Only a worker opens it then; IndexedDB's records were emptied. Looks at
/// names only: the worker of the page before may still hold the files (#2397).
pub async fn has_worker_store_files(name: &str) -> Result<bool, StoreError> {
  if super::has_sql_store_files(name).await? {
    return Ok(true);
  }
  super::OpfsStore::has_log_files(name).await
}

/// Bytes the origin may still store (`navigator.storage.estimate()`, quota minus usage); `None`
/// where the browser doesn't say. Tests set it ([`set_storage_room_for_tests`]).
#[cfg(feature = "web-sqlite")]
async fn storage_room() -> Option<u64> {
  #[cfg(feature = "test-hooks")]
  if let Some(room) = TEST_ROOM.with(Cell::get) {
    return Some(room);
  }
  let manager = storage_manager()?;
  let estimate = wasm_bindgen_futures::JsFuture::from(manager.estimate().ok()?)
    .await
    .ok()?;
  let field = |name: &str| {
    js_sys::Reflect::get(&estimate, &name.into())
      .ok()
      .and_then(|value| value.as_f64())
  };
  let (quota, usage) = (field("quota")?, field("usage")?);
  // Byte counts far below 2^53.
  Some((quota - usage).max(0.0) as u64)
}

/// The origin's storage manager, from a worker or the page.
#[cfg(feature = "web-sqlite")]
fn storage_manager() -> Option<web_sys::StorageManager> {
  use wasm_bindgen::JsCast as _;
  let global = js_sys::global();
  if let Some(scope) = global.dyn_ref::<web_sys::WorkerGlobalScope>() {
    return Some(scope.navigator().storage());
  }
  web_sys::window().map(|window| window.navigator().storage())
}

#[cfg(all(feature = "web-sqlite", feature = "test-hooks"))]
thread_local! {
  static TEST_ROOM: Cell<Option<u64>> = const { Cell::new(None) };
}

/// Tests: the room [`storage_room`] reports, instead of the browser's estimate (`None`: the
/// browser's again).
#[cfg(all(feature = "web-sqlite", feature = "test-hooks"))]
pub fn set_storage_room_for_tests(maybe_room: Option<u64>) {
  TEST_ROOM.with(|room| room.set(maybe_room));
}
