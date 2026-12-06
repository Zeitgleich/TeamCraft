//! A read-only copy of a member's SQL store (`sql_store`, store plans S6 and S7) for the service
//! worker's push previews (e2ee.md §7, §9.1), from where the store lives (`store_home`): the page's
//! IndexedDB mirror, read in one transaction (`sql_mirror`), or the worker's pool on OPFS, whose
//! files the service worker reads through `getFile()`, which takes no lock (it has no sync access
//! handles). Either goes into SQLite's memory VFS and is opened there. The copy never writes back:
//! whatever SQLite does to it stays in this worker's memory, and the connection refuses writes
//! (`query_only`, [`StoreError::ReadOnly`]).
//!
//! The owner may write while the copy is taken. The mirror writes a commit's pages in one
//! transaction, so the one that reads them sees whole commits. In the pool each file is taken
//! (`getFile()`) before any is
//! read: a `File` from OPFS fails to read once its file changed, so a copy whose reads all succeed
//! is the database and its log as they were at one moment, give or take a commit appended to the
//! log in between, which SQLite reads as the prefix it is. A failed read takes the copy again.
//!
//! A copy that holds the move's bookkeeping (`sealed_move`) isn't finished: the sealed records are
//! still the store, and the caller reads those.

use std::cell::Cell;

use teamcraft_crypto::local_store::LocalStoreKeys;
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_web_sqlite::rusqlite::{Connection, OpenFlags};
use teamcraft_web_sqlite::sqlite_wasm_rs::{MemVfsUtil, WasmOsCallback};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, FileSystemDirectoryHandle, FileSystemFileHandle};

use super::opfs::{dom_name, opfs_error, storage_root};
use super::sql_mirror::read_page_sql_database;
use crate::store::sealed_move::is_copy_unfinished;
use crate::store::sqlite_log::LOG_PRAGMAS;
use crate::store::{SqlCipherLimits, SqlCipherStore, StaticKeySource, StoreError};

/// The OPFS directory of every store's pool (`sql_store`).
const POOLS_DIRECTORY: &str = "teamcraft-sql";
/// Where a pool keeps its files.
const OPAQUE_DIRECTORY: &str = ".opaque";
/// The names the pool's headers give the database and its log (`sql_store`).
const DATABASE_FILE: &str = "/store.db";
const LOG_FILE: &str = "/store.db-wal";
/// A pool file's header: the name it holds (up to 512 bytes, NUL-terminated), flags, then the data
/// from this offset (`sqlite-wasm-vfs`'s `sahpool`).
const HEADER_NAME_BYTES: usize = 512;
const HEADER_BYTES: usize = 4096;
/// SQLite's page size in the browser build (`SQLITE_DEFAULT_PAGE_SIZE=8192`), for the memory VFS's
/// chunks.
const PAGE_BYTES: usize = 8192;
/// How often the copy is taken again when the owner wrote while it was read.
const COPY_ATTEMPTS: usize = 4;
/// The page cache of the copy: a preview reads a few pages.
const COPY_LIMITS: SqlCipherLimits = SqlCipherLimits {
  max_page_cache_bytes: 1024 * 1024,
};
/// `DOMException.name` of a file or directory that doesn't exist.
const NOT_FOUND: &str = "NotFoundError";
/// `DOMException.name` of a `File` whose file changed after it was taken.
const NOT_READABLE: &str = "NotReadableError";
/// The memory VFS of SQLite (`sqlite-wasm-rs`).
const MEMORY_VFS: &str = "memvfs";

thread_local! {
  /// Numbers the copies in the memory VFS, so two pushes handled at once never share one.
  static NEXT_COPY: Cell<u64> = const { Cell::new(0) };
}

/// The SQL store `name` as the service worker reads it, keyed by the browser's database key of
/// that name: the page's mirror while it holds the database (the store lives there, or its move into
/// the worker's pool hasn't finished), else the pool. `None` when there is no SQL store of it, or
/// its move from the sealed records isn't finished: the sealed records are the store then.
pub async fn open_sql_store_copy(
  name: &str,
  database_key: &SymmetricKey,
) -> Result<Option<SqlCopy>, StoreError> {
  let files = match read_page_sql_database(name).await? {
    Some(database) => CopiedFiles {
      database,
      maybe_log: None,
    },
    None => {
      let Some(pool) = pool_directory(name).await? else {
        return Ok(None);
      };
      let Some(files) = copy_files(&pool).await? else {
        return Ok(None);
      };
      files
    },
  };
  let copy = SqlCopy::open(files, database_key)?;
  if is_copy_unfinished(&copy.store)? {
    tracing::debug!("the local store is still moving; reading the sealed records");
    return Ok(None);
  }
  Ok(Some(copy))
}

/// A read-only copy of the SQL store in this worker's memory; its files go when it is dropped.
pub struct SqlCopy {
  // Fields drop in this order: the connection closes before its files go.
  store: SqlCipherStore,
  _files: MemoryFiles,
}

/// A copy's files in the memory VFS, removed when dropped.
struct MemoryFiles {
  memory: MemVfsUtil<WasmOsCallback>,
  database: String,
}

/// The database and its log, copied out of the pool.
struct CopiedFiles {
  database: Vec<u8>,
  maybe_log: Option<Vec<u8>>,
}

impl SqlCopy {
  fn open(files: CopiedFiles, database_key: &SymmetricKey) -> Result<Self, StoreError> {
    let memory = MemVfsUtil::<WasmOsCallback>::new();
    let number = NEXT_COPY.with(|next| next.replace(next.get() + 1));
    let database = format!("/push-copy-{number}.db");
    let import = |path: &str, bytes: &[u8]| {
      memory
        .import_db_unchecked(path, bytes, PAGE_BYTES)
        .map_err(|error| StoreError::Database(format!("copying the local store: {error}")))
    };
    // A failed import leaves nothing behind that a later copy's number could meet.
    import(&database, &files.database)?;
    if let Some(log) = &files.maybe_log {
      import(&format!("{database}-wal"), log)?;
    }
    let files = MemoryFiles { memory, database };
    let store = Self::open_copied(&files.database, database_key)?;
    Ok(Self { store, _files: files })
  }

  fn open_copied(database: &str, database_key: &SymmetricKey) -> Result<SqlCipherStore, StoreError> {
    let connection = Connection::open_with_flags_and_vfs(
      database,
      OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
      format!("multipleciphers-{MEMORY_VFS}").as_str(),
    )
    .map_err(|error| StoreError::Database(error.to_string()))?;
    let key = StaticKeySource::new(LocalStoreKeys::derive_sql_database_key(database_key));
    let store = SqlCipherStore::open_on(connection, &key, COPY_LIMITS, LOG_PRAGMAS)?;
    store.read_sql(|connection| connection.execute_batch("PRAGMA query_only = ON;"))?;
    Ok(store)
  }

  /// [`Self::open_copied`] without `query_only`, for the write benchmark.
  #[cfg(feature = "test-hooks")]
  fn open_copied_writable(database: &str, database_key: &SymmetricKey) -> Result<SqlCipherStore, StoreError> {
    let connection = Connection::open_with_flags_and_vfs(
      database,
      OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
      format!("multipleciphers-{MEMORY_VFS}").as_str(),
    )
    .map_err(|error| StoreError::Database(error.to_string()))?;
    let key = StaticKeySource::new(LocalStoreKeys::derive_sql_database_key(database_key));
    SqlCipherStore::open_on(connection, &key, SqlCipherLimits::default(), LOG_PRAGMAS)
  }

  /// The store, to read.
  pub fn store(&self) -> &SqlCipherStore {
    &self.store
  }
}

impl Drop for MemoryFiles {
  fn drop(&mut self) {
    self.memory.delete_db(&format!("{}-wal", self.database));
    self.memory.delete_db(&self.database);
  }
}

/// Tests: an encrypted store in the memory VFS (keyed as on OPFS, no file under it), to tell the
/// cipher's cost from OPFS's in a benchmark. Its files stay in the memory VFS until the worker ends.
#[cfg(feature = "test-hooks")]
pub fn open_encrypted_in_memory_for_tests(database_key: &SymmetricKey) -> Result<SqlCipherStore, StoreError> {
  let memory = MemVfsUtil::<WasmOsCallback>::new();
  let number = NEXT_COPY.with(|next| next.replace(next.get() + 1));
  let database = format!("/bench-{number}.db");
  let _ = &memory;
  SqlCopy::open_copied_writable(&database, database_key)
}

/// The pool directory of the store `name`, if there is one. Creates nothing.
async fn pool_directory(name: &str) -> Result<Option<FileSystemDirectoryHandle>, StoreError> {
  let root = match storage_root().await {
    Ok(root) => root,
    Err(error) => {
      tracing::debug!(%error, "no origin private file system");
      return Ok(None);
    },
  };
  let Some(pools) = existing_directory(&root, POOLS_DIRECTORY).await? else {
    return Ok(None);
  };
  let Some(pool) = existing_directory(&pools, name).await? else {
    return Ok(None);
  };
  existing_directory(&pool, OPAQUE_DIRECTORY).await
}

/// The database and its log out of `pool`, taken again while the owner writes in between.
/// `None` when the pool holds no database.
async fn copy_files(pool: &FileSystemDirectoryHandle) -> Result<Option<CopiedFiles>, StoreError> {
  for _ in 0..COPY_ATTEMPTS {
    let taken = take_files(pool).await?;
    let Some(database) = taken.maybe_database else {
      return Ok(None);
    };
    let database = match read_data(&database).await {
      Ok(bytes) => bytes,
      Err(Unreadable::Changed) => continue,
      Err(Unreadable::Failed(error)) => return Err(error),
    };
    let maybe_log = match &taken.maybe_log {
      Some(log) => match read_data(log).await {
        Ok(bytes) => Some(bytes),
        Err(Unreadable::Changed) => continue,
        Err(Unreadable::Failed(error)) => return Err(error),
      },
      None => None,
    };
    return Ok(Some(CopiedFiles { database, maybe_log }));
  }
  Err(StoreError::Database(
    "the local store kept changing while it was copied".into(),
  ))
}

/// Each file of the pool taken (`getFile()`) before any is read, by the name its header gives it.
struct TakenFiles {
  maybe_database: Option<Blob>,
  maybe_log: Option<Blob>,
}

/// Why a file wasn't read.
enum Unreadable {
  /// It changed after it was taken: take the copy again.
  Changed,
  Failed(StoreError),
}

async fn take_files(pool: &FileSystemDirectoryHandle) -> Result<TakenFiles, StoreError> {
  let mut taken = TakenFiles {
    maybe_database: None,
    maybe_log: None,
  };
  let entries = pool.values();
  loop {
    let next = JsFuture::from(entries.next().map_err(|error| opfs_error("pool", &error))?)
      .await
      .map_err(|error| opfs_error("pool", &error))?;
    let is_done = js_sys::Reflect::get(&next, &"done".into())
      .ok()
      .is_some_and(|done| done.is_truthy());
    if is_done {
      return Ok(taken);
    }
    let value = js_sys::Reflect::get(&next, &"value".into()).map_err(|error| opfs_error("pool", &error))?;
    let Ok(handle) = value.dyn_into::<FileSystemFileHandle>() else {
      continue;
    };
    let file: Blob = JsFuture::from(handle.get_file())
      .await
      .map_err(|error| opfs_error("pool file", &error))?
      .unchecked_into();
    match header_name(&file).await?.as_deref() {
      Some(DATABASE_FILE) => taken.maybe_database = Some(file),
      Some(LOG_FILE) => taken.maybe_log = Some(file),
      _ => {},
    }
  }
}

/// The name a pool file's header gives it; `None` for a file holding nothing.
async fn header_name(file: &Blob) -> Result<Option<String>, StoreError> {
  let head = file
    .slice_with_f64_and_f64(0.0, HEADER_NAME_BYTES as f64)
    .map_err(|error| opfs_error("pool header", &error))?;
  let bytes = match array_of(&head).await {
    Ok(bytes) => bytes,
    // Changed since: the copy reads it again anyway.
    Err(Unreadable::Changed) => return Ok(None),
    Err(Unreadable::Failed(error)) => return Err(error),
  };
  let len = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
  if len == 0 {
    return Ok(None);
  }
  Ok(String::from_utf8(bytes[..len].to_vec()).ok())
}

/// The data of a pool file, after its header.
async fn read_data(file: &Blob) -> Result<Vec<u8>, Unreadable> {
  if file.size() <= HEADER_BYTES as f64 {
    return Ok(Vec::new());
  }
  let data = file
    .slice_with_f64(HEADER_BYTES as f64)
    .map_err(|error| Unreadable::Failed(opfs_error("pool file", &error)))?;
  array_of(&data).await
}

async fn array_of(blob: &Blob) -> Result<Vec<u8>, Unreadable> {
  match JsFuture::from(blob.array_buffer()).await {
    Ok(buffer) => Ok(js_sys::Uint8Array::new(&buffer).to_vec()),
    Err(error) if dom_name(&error).as_deref() == Some(NOT_READABLE) => Err(Unreadable::Changed),
    Err(error) => Err(Unreadable::Failed(opfs_error("pool file", &error))),
  }
}

async fn existing_directory(
  parent: &FileSystemDirectoryHandle,
  name: &str,
) -> Result<Option<FileSystemDirectoryHandle>, StoreError> {
  match JsFuture::from(parent.get_directory_handle(name)).await {
    Ok(handle) => Ok(Some(handle.unchecked_into())),
    Err(error) if dom_name(&error).as_deref() == Some(NOT_FOUND) => Ok(None),
    Err(error) => Err(opfs_error("directory", &error)),
  }
}
