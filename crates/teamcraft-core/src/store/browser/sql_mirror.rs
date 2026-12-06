//! The page's SQL store as IndexedDB holds it (e2ee.md §9.1), read and emptied without SQLite:
//! every start asks where a member's store lives ([`super::store_home`]), the service worker reads
//! it for a push (`sql_copy`), and a member's core in the worker moves it into its pool
//! (`store_move`).
//!
//! The mirror (`relaxed-idb`, `sql_store`) keeps the database's encrypted pages in one object store,
//! `blocks`, one value `{ path, offset, data }` per page under the key `[path, offset]`, and writes
//! a commit's changed pages in one transaction. So a read-only transaction over the database's
//! range reads the pages of whole commits, never half of one.

#[cfg(feature = "web-sqlite")]
use js_sys::Uint8Array;
use js_sys::{Array, Reflect};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
#[cfg(feature = "web-sqlite")]
use web_sys::IdbTransactionMode;
use web_sys::{IdbDatabase, IdbKeyRange, IdbOpenDbRequest};

use super::idb::{self, OnDrop, js_error, request_result};
use crate::store::StoreError;

/// The database's file in the mirror (`sql_store`).
const DATABASE_FILE: &str = "/store.db";
/// The mirror's object store.
const BLOCKS: &str = "blocks";
/// `DOMException.name` of an open whose upgrade was aborted: the database wasn't there.
const ABORTED: &str = "AbortError";

/// The IndexedDB database of the page store `name`'s mirror; also the name of its VFS.
pub(crate) fn mirror_database_name(name: &str) -> String {
  format!("teamcraft-sql-page-{name}")
}

/// Whether the mirror of the store `name` holds a database. Creates no database.
pub async fn has_page_sql_store(name: &str) -> Result<bool, StoreError> {
  let Some(database) = open_existing(&mirror_database_name(name)).await? else {
    return Ok(false);
  };
  let counted = count_pages(&database).await;
  database.close();
  Ok(counted? > 0)
}

/// Whether the origin lists the IndexedDB database of the store `name`'s mirror, holding pages or
/// not; `true` where the browser can't list its databases. What the service worker's push code
/// without SQLite refuses: the sealed records of such a store are gone or going. Opens nothing.
#[cfg(not(feature = "web-sqlite"))]
pub(crate) async fn has_page_sql_database(name: &str) -> Result<bool, StoreError> {
  let mirror = mirror_database_name(name);
  Ok(match listed_databases(&idb::factory()?).await? {
    Some(listed) => listed.contains(&mirror),
    None => true,
  })
}

/// The database of the store `name` as its mirror holds it, its encrypted pages in order, read in
/// one transaction; `None` when the mirror holds none.
#[cfg(feature = "web-sqlite")]
pub(crate) async fn read_page_sql_database(name: &str) -> Result<Option<Vec<u8>>, StoreError> {
  let Some(database) = open_existing(&mirror_database_name(name)).await? else {
    return Ok(None);
  };
  let read = read_pages(&database).await;
  database.close();
  read
}

/// Empties the mirror of the store `name`, in one transaction. The database stays: a page that had
/// the store open keeps the mirror's connection to it for its life, so deleting it would wait for
/// that page (and an open meanwhile would wait for the delete). `delete_sql_store_in_page` deletes
/// it with the account's store.
#[cfg(feature = "web-sqlite")]
pub(crate) async fn clear_page_sql_store(name: &str) -> Result<(), StoreError> {
  let Some(database) = open_existing(&mirror_database_name(name)).await? else {
    return Ok(());
  };
  let cleared = delete_pages(&database).await;
  database.close();
  cleared
}

/// Opens the database `name` at its version if it exists. Never creates it: the mirror would then
/// find a database at its version without its object store. Looks at the origin's list of
/// databases first (`indexedDB.databases()`); an open that would create the database (deleted
/// since, or a browser without the list) aborts its upgrade, which leaves nothing behind.
async fn open_existing(name: &str) -> Result<Option<IdbDatabase>, StoreError> {
  let factory = idb::factory()?;
  if let Some(listed) = listed_databases(&factory).await?
    && !listed.iter().any(|listed| listed == name)
  {
    return Ok(None);
  }
  let request = factory.open(name).map_err(|error| js_error("open", &error))?;
  let on_upgrade = Closure::<dyn FnMut(web_sys::Event)>::new({
    let request = request.clone();
    move |_| abort_upgrade(&request)
  });
  request.set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));
  let detach = OnDrop::new(|| request.set_onupgradeneeded(None));
  let opened = request_result(&request).await;
  drop(detach);
  match opened {
    Ok(database) => Ok(Some(database.unchecked_into())),
    Err(_)
      if request
        .error()
        .ok()
        .flatten()
        .is_some_and(|error| error.name() == ABORTED) =>
    {
      Ok(None)
    },
    Err(error) => Err(error),
  }
}

/// The names of the origin's IndexedDB databases; `None` where the browser can't list them.
async fn listed_databases(factory: &web_sys::IdbFactory) -> Result<Option<Vec<String>>, StoreError> {
  let Some(list) = Reflect::get(factory, &JsValue::from_str("databases"))
    .ok()
    .and_then(|list| list.dyn_into::<js_sys::Function>().ok())
  else {
    return Ok(None);
  };
  let promise = list
    .call0(factory)
    .map_err(|error| js_error("databases", &error))?;
  let listed = JsFuture::from(js_sys::Promise::from(promise))
    .await
    .map_err(|error| js_error("databases", &error))?;
  let names = Array::from(&listed)
    .iter()
    .filter_map(|info| Reflect::get(&info, &JsValue::from_str("name")).ok()?.as_string())
    .collect();
  Ok(Some(names))
}

fn abort_upgrade(request: &IdbOpenDbRequest) {
  if let Some(transaction) = request.transaction()
    && let Err(error) = transaction.abort()
  {
    tracing::debug!(error = %crate::platform::describe_js_error(&error), "could not abort an IndexedDB upgrade");
  }
}

/// How many pages of the database the mirror holds.
async fn count_pages(database: &IdbDatabase) -> Result<u64, StoreError> {
  if !database.object_store_names().contains(BLOCKS) {
    return Ok(0);
  }
  let request = database
    .transaction_with_str(BLOCKS)
    .and_then(|transaction| transaction.object_store(BLOCKS))
    .and_then(|blocks| blocks.count_with_key(&database_range()?))
    .map_err(|error| js_error("count", &error))?;
  let count = request_result(&request).await?.as_f64().unwrap_or(0.0);
  // Counts are whole numbers far below 2^53.
  Ok(count as u64)
}

/// The database's pages, joined in order. A page missing in between (or of another size) is a
/// mirror that can't be the database: [`StoreError::Corrupt`].
#[cfg(feature = "web-sqlite")]
async fn read_pages(database: &IdbDatabase) -> Result<Option<Vec<u8>>, StoreError> {
  if !database.object_store_names().contains(BLOCKS) {
    return Ok(None);
  }
  let request = database
    .transaction_with_str(BLOCKS)
    .and_then(|transaction| transaction.object_store(BLOCKS))
    .and_then(|blocks| blocks.get_all_with_key(&database_range()?))
    .map_err(|error| js_error("read", &error))?;
  let pages = Array::from(&request_result(&request).await?);
  if pages.length() == 0 {
    return Ok(None);
  }
  let mut bytes = Vec::new();
  let mut maybe_page_bytes = None;
  for page in pages.iter() {
    let offset = Reflect::get(&page, &JsValue::from_str("offset"))
      .ok()
      .and_then(|offset| offset.as_f64());
    let data = Reflect::get(&page, &JsValue::from_str("data"))
      .ok()
      .and_then(|data| data.dyn_into::<Uint8Array>().ok());
    let (Some(offset), Some(data)) = (offset, data) else {
      return Err(StoreError::Corrupt("a page of the page store's mirror".into()));
    };
    let page_bytes = *maybe_page_bytes.get_or_insert(data.length() as usize);
    // Offsets are whole numbers far below 2^53.
    if offset as usize != bytes.len() || data.length() as usize != page_bytes {
      return Err(StoreError::Corrupt(
        "the page store's mirror misses a page".into(),
      ));
    }
    let start = bytes.len();
    bytes.resize(start + page_bytes, 0);
    data.copy_to(&mut bytes[start..]);
  }
  Ok(Some(bytes))
}

/// Deletes the database's pages, in one transaction.
#[cfg(feature = "web-sqlite")]
async fn delete_pages(database: &IdbDatabase) -> Result<(), StoreError> {
  if !database.object_store_names().contains(BLOCKS) {
    return Ok(());
  }
  let transaction = database
    .transaction_with_str_and_mode(BLOCKS, IdbTransactionMode::Readwrite)
    .map_err(|error| js_error("clear", &error))?;
  transaction
    .object_store(BLOCKS)
    .and_then(|blocks| blocks.delete(&database_range()?))
    .map_err(|error| js_error("clear", &error))?;
  idb::transaction_done(&transaction).await
}

/// The keys of the database's pages: `[file, 0]` to `[file, ∞]`, as the mirror reads them.
fn database_range() -> Result<JsValue, JsValue> {
  let bound = |offset: f64| Array::of2(&JsValue::from_str(DATABASE_FILE), &JsValue::from_f64(offset));
  IdbKeyRange::bound(&bound(0.0), &bound(f64::INFINITY)).map(JsValue::from)
}
