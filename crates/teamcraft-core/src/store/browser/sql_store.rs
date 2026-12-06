//! The encrypted SQLite store in the browser (docs/unread-model.md §9, store plan S6): the same
//! [`SqlCipherStore`] as on the desktop, on SQLite3 Multiple Ciphers compiled to wasm
//! (`sqlite-wasm-rs`), with its files in the origin private file system through the `sahpool` VFS.
//! Everything that differs from the native store's open is here; the journal and the cipher are
//! the two browser lines of `sqlite_log` and `sqlite`.
//!
//! - **Where:** a dedicated worker only (sync access handles), the member core's (#2363). No
//!   COOP/COEP: `sahpool` needs no `SharedArrayBuffer`.
//! - **Files:** one pool per store, in `teamcraft-sql/<database name>`: a few files with random
//!   names in `.opaque`, each a 4 KiB header (the name of the file it holds) and the encrypted
//!   pages. The pool's handles lock every file of it for this worker (one owner, e2ee.md §9.4), so
//!   two accounts' stores in two tabs never share a pool.
//! - **Key:** the browser's database key (IndexedDB, wrapped by a non-extractable Web Crypto key,
//!   e2ee.md §9.1), through `LocalStoreKeys::derive_sql_database_key` so the SQLite file and the
//!   sealed records never share a key while both exist. Nothing of it passes through JavaScript:
//!   the key reaches SQLite as a `PRAGMA` inside wasm.
//! - **In the page** (a meeting guest's core, S7): no sync access handles there, so
//!   [`open_sql_store_in_page`] keeps the database in memory and mirrors its pages to IndexedDB
//!   (`relaxed-idb` VFS): it loads the whole file when it opens and writes changed pages in the
//!   background after each commit (`synchronous = OFF`), so a crash of the tab can lose the last
//!   commits, and two tabs are not kept apart by a lock (the Web Lock of e2ee.md §9.4 is).
//! - **Used** by a member's core in its worker (`store_move` moves the sealed records in on the
//!   first start); the page and guests stay on the sealed store until S7.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use teamcraft_crypto::local_store::LocalStoreKeys;
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_web_sqlite::rusqlite::{Connection, OpenFlags};
use teamcraft_web_sqlite::sqlite_wasm_rs::WasmOsCallback;
use teamcraft_web_sqlite::sqlite_wasm_vfs::relaxed_idb::{
  self, Preload, RelaxedIdbCfgBuilder, RelaxedIdbUtil,
};
use teamcraft_web_sqlite::sqlite_wasm_vfs::sahpool::{
  OpfsSAHError, OpfsSAHPoolCfgBuilder, OpfsSAHPoolUtil, install,
};
use wasm_bindgen_futures::JsFuture;
use web_sys::FileSystemRemoveOptions;

use super::opfs::{dom_name, opfs_error, storage_root};
use crate::store::sqlite_log::LOG_PRAGMAS;
use crate::store::{SqlCipherLimits, SqlCipherStore, StaticKeySource, StoreError};

/// The OPFS directory of every store's pool.
const POOLS_DIRECTORY: &str = "teamcraft-sql";
/// The database's file name inside its pool.
const DATABASE_FILE: &str = "/store.db";
/// Files a pool keeps ready: the database, its journal, and room for SQLite's own temporary files
/// (in memory with `SQLITE_TEMP_STORE=2`, so mostly unused). The pool grows when it needs more.
const POOL_FILES: u32 = 4;
/// The page's journal: as on OPFS, but `relaxed-idb` refuses any `synchronous` but `OFF` (it
/// writes to IndexedDB after the commit, not during it).
const PAGE_PRAGMAS: &str =
  "PRAGMA locking_mode = EXCLUSIVE; PRAGMA journal_mode = TRUNCATE; PRAGMA synchronous = OFF;";
/// `DOMException.name` of a sync access handle another worker holds.
const LOCKED: &str = "NoModificationAllowedError";
/// `DOMException.name` of a file or directory that doesn't exist.
const NOT_FOUND: &str = "NotFoundError";

thread_local! {
  /// The pools this worker installed, by database name. A pool stays registered with SQLite for
  /// the worker's life; [`release_sql_store_files`] closes its handles.
  static POOLS: RefCell<HashMap<String, Rc<OpfsSAHPoolUtil>>> = RefCell::new(HashMap::new());
  /// The IndexedDB mirrors this page installed, by database name.
  static MIRRORS: RefCell<HashMap<String, Rc<RelaxedIdbUtil>>> = RefCell::new(HashMap::new());
}

/// Opens (or creates) the store `name`, keyed by the browser's database key of that name. In a
/// dedicated worker only; another worker that holds the files is [`StoreError::InUse`], a scope
/// without sync access handles [`StoreError::Database`].
pub async fn open_sql_store(
  name: &str,
  database_key: &SymmetricKey,
  limits: SqlCipherLimits,
) -> Result<SqlCipherStore, StoreError> {
  let pool = pool_of(name).await?;
  if pool.is_paused() {
    pool.unpause_vfs().await.map_err(pool_error)?;
  }
  let connection = Connection::open_with_flags_and_vfs(
    DATABASE_FILE,
    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    encrypting(&vfs_name(name)).as_str(),
  )
  .map_err(|error| StoreError::Database(error.to_string()))?;
  let key = StaticKeySource::new(LocalStoreKeys::derive_sql_database_key(database_key));
  SqlCipherStore::open_on(connection, &key, limits, LOG_PRAGMAS)
}

/// [`open_sql_store`] on the pool's bare VFS, without SQLite3 Multiple Ciphers' shim: keying fails
/// there. For the test that the failure never carries the key (feature `test-hooks`).
#[cfg(feature = "test-hooks")]
pub async fn open_sql_store_without_cipher_shim(
  name: &str,
  database_key: &SymmetricKey,
) -> Result<SqlCipherStore, StoreError> {
  let pool = pool_of(name).await?;
  if pool.is_paused() {
    pool.unpause_vfs().await.map_err(pool_error)?;
  }
  let connection = Connection::open_with_flags_and_vfs(
    DATABASE_FILE,
    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    vfs_name(name).as_str(),
  )
  .map_err(|error| StoreError::Database(error.to_string()))?;
  let key = StaticKeySource::new(LocalStoreKeys::derive_sql_database_key(database_key));
  SqlCipherStore::open_on(connection, &key, SqlCipherLimits::default(), LOG_PRAGMAS)
}

/// Opens (or creates) the store `name` in the page, where OPFS has no sync access handles: in
/// memory, mirrored to IndexedDB (module docs). Loads the whole database first.
pub async fn open_sql_store_in_page(
  name: &str,
  database_key: &SymmetricKey,
  limits: SqlCipherLimits,
) -> Result<SqlCipherStore, StoreError> {
  let mirror = mirror_of(name).await?;
  mirror
    .preload_db(vec![DATABASE_FILE.to_owned()])
    .await
    .map_err(|error| StoreError::Database(format!("IndexedDB mirror: {error}")))?;
  let connection = Connection::open_with_flags_and_vfs(
    DATABASE_FILE,
    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    encrypting(&mirror_vfs_name(name)).as_str(),
  )
  .map_err(|error| StoreError::Database(error.to_string()))?;
  let key = StaticKeySource::new(LocalStoreKeys::derive_sql_database_key(database_key));
  SqlCipherStore::open_on(connection, &key, limits, PAGE_PRAGMAS)
}

/// Deletes the page's store `name` (closed first) from its IndexedDB mirror.
pub async fn delete_sql_store_in_page(name: &str) -> Result<(), StoreError> {
  let mirror = mirror_of(name).await?;
  mirror
    .delete_db(DATABASE_FILE)
    .map_err(|error| StoreError::Database(format!("IndexedDB mirror: {error}")))?
    .await
    .map_err(|error| StoreError::Database(format!("IndexedDB mirror: {error}")))
}

/// The IndexedDB mirror of the store `name`, installed on first use in this page. Nothing is
/// loaded here; the open loads its database.
async fn mirror_of(name: &str) -> Result<Rc<RelaxedIdbUtil>, StoreError> {
  if let Some(mirror) = MIRRORS.with(|mirrors| mirrors.borrow().get(name).cloned()) {
    return Ok(mirror);
  }
  let config = RelaxedIdbCfgBuilder::new()
    .vfs_name(&mirror_vfs_name(name))
    .preload(Preload::None)
    .build();
  let mirror = relaxed_idb::install::<WasmOsCallback>(&config, false)
    .await
    .map_err(|error| StoreError::Database(format!("IndexedDB mirror: {error}")))?;
  let mirror = Rc::new(mirror);
  MIRRORS.with(|mirrors| mirrors.borrow_mut().insert(name.to_owned(), Rc::clone(&mirror)));
  Ok(mirror)
}

/// The mirror's VFS, and the name of its IndexedDB database.
fn mirror_vfs_name(name: &str) -> String {
  format!("teamcraft-sql-page-{name}")
}

/// Closes the file handles of the store `name`'s pool, as ending the worker would, so another
/// worker (the next owner tab's) can open it while this one goes on. The store must be dropped
/// first: SQLite can't use a paused pool. The next [`open_sql_store`] here takes them again.
pub fn release_sql_store_files(name: &str) -> Result<(), StoreError> {
  match POOLS.with(|pools| pools.borrow().get(name).cloned()) {
    Some(pool) if !pool.is_paused() => pool.pause_vfs().map_err(pool_error),
    _ => Ok(()),
  }
}

/// Deletes the database of the store `name` in its pool, which this worker installed: a copy the
/// move found wrong (`store_move`). The store must be closed; the pool stays.
pub(super) fn delete_sql_database(name: &str) -> Result<(), StoreError> {
  match POOLS.with(|pools| pools.borrow().get(name).cloned()) {
    Some(pool) => pool.delete_db(DATABASE_FILE).map(|_| ()).map_err(pool_error),
    None => Ok(()),
  }
}

/// Deletes the store `name`: its database and its pool's files. The store must be closed, and no
/// other worker may hold it ([`StoreError::InUse`]). The database key in IndexedDB stays: the
/// sealed store of the same name uses it until the switch.
pub async fn delete_sql_store(name: &str) -> Result<(), StoreError> {
  if let Some(pool) = POOLS.with(|pools| pools.borrow_mut().remove(name))
    && !pool.is_paused()
  {
    // Empties the database's file in the pool, before its handles close.
    pool.delete_db(DATABASE_FILE).map_err(pool_error)?;
    pool.pause_vfs().map_err(pool_error)?;
  }
  let root = storage_root().await?;
  let pools = match JsFuture::from(root.get_directory_handle(POOLS_DIRECTORY)).await {
    Ok(handle) => web_sys::FileSystemDirectoryHandle::from(handle),
    Err(error) if dom_name(&error).as_deref() == Some(NOT_FOUND) => return Ok(()),
    Err(error) => return Err(opfs_error("sql pools", &error)),
  };
  let options = FileSystemRemoveOptions::new();
  options.set_recursive(true);
  match JsFuture::from(pools.remove_entry_with_options(name, &options)).await {
    Ok(_) => Ok(()),
    Err(error) => match dom_name(&error).as_deref() {
      Some(NOT_FOUND) => Ok(()),
      Some(LOCKED) => Err(StoreError::InUse),
      _ => Err(opfs_error("delete sql store", &error)),
    },
  }
}

/// Whether OPFS holds a pool of the store `name` (moved to SQLite, or moving): from the page too,
/// creating nothing and opening no file, since a worker may hold them (#2397).
pub async fn has_sql_store_files(name: &str) -> Result<bool, StoreError> {
  let root = match storage_root().await {
    Ok(root) => root,
    Err(error) => {
      tracing::debug!(%error, "no origin private file system");
      return Ok(false);
    },
  };
  let pools = match JsFuture::from(root.get_directory_handle(POOLS_DIRECTORY)).await {
    Ok(handle) => web_sys::FileSystemDirectoryHandle::from(handle),
    Err(error) if dom_name(&error).as_deref() == Some(NOT_FOUND) => return Ok(false),
    Err(error) => return Err(opfs_error("sql pools", &error)),
  };
  match JsFuture::from(pools.get_directory_handle(name)).await {
    Ok(_) => Ok(true),
    Err(error) if dom_name(&error).as_deref() == Some(NOT_FOUND) => Ok(false),
    Err(error) => Err(opfs_error("sql pool", &error)),
  }
}

/// The pool of the store `name`, installed on first use in this worker.
async fn pool_of(name: &str) -> Result<Rc<OpfsSAHPoolUtil>, StoreError> {
  if let Some(pool) = POOLS.with(|pools| pools.borrow().get(name).cloned()) {
    return Ok(pool);
  }
  let config = OpfsSAHPoolCfgBuilder::new()
    .vfs_name(&vfs_name(name))
    .directory(&format!("{POOLS_DIRECTORY}/{name}"))
    .initial_capacity(POOL_FILES)
    .build();
  // Not the default VFS: an `open` elsewhere in the worker never lands in a store's pool.
  let pool = install::<WasmOsCallback>(&config, false)
    .await
    .map_err(pool_error)?;
  let pool = Rc::new(pool);
  POOLS.with(|pools| pools.borrow_mut().insert(name.to_owned(), Rc::clone(&pool)));
  Ok(pool)
}

/// SQLite3 Multiple Ciphers encrypts only through its wrapper around a VFS: opening by the name
/// `multipleciphers-<VFS>` creates that wrapper the first time (`sqlite3mcCheckVfs`). Opened on the
/// bare VFS, keying fails ("encryption is not supported by the VFS"), so a store never ends up
/// unencrypted by mistake.
fn encrypting(vfs: &str) -> String {
  format!("multipleciphers-{vfs}")
}

/// One VFS per store: SQLite finds a pool by its VFS name.
fn vfs_name(name: &str) -> String {
  format!("teamcraft-sql-{name}")
}

fn pool_error(error: OpfsSAHError) -> StoreError {
  match &error {
    OpfsSAHError::CreateSyncAccessHandle(js) if dom_name(js).as_deref() == Some(LOCKED) => StoreError::InUse,
    OpfsSAHError::NotSupported => {
      StoreError::Database("OPFS sync access handles need a dedicated worker".into())
    },
    _ => StoreError::Database(format!("OPFS pool: {error}")),
  }
}
