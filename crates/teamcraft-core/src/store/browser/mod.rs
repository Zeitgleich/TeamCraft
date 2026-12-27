//! The persistent browser store (e2ee.md §9): the encrypted SQLite store on OPFS in the core's
//! dedicated worker or in the page on an IndexedDB mirror; the sealed records (IndexedDB, or OPFS
//! in a worker, issue #2266) it moves from.

mod browser_key;
mod browser_store;
mod dpop_key;
pub(crate) mod idb;
#[cfg(feature = "web-sqlite")]
mod idle_purge;
mod indexed_db;
mod opfs;
mod own_sound;
pub(crate) mod picked;
mod service_worker;
#[cfg(feature = "web-sqlite")]
mod sql_copy;
mod sql_mirror;
#[cfg(feature = "web-sqlite")]
mod sql_store;
#[cfg(feature = "web-sqlite")]
mod store_move;
mod vault;
mod web_store;

pub use browser_key::{browser_database_key, browser_database_key_without_upgrade};
pub use browser_store::{BrowserRecords, BrowserStore};
pub use dpop_key::{browser_dpop_prover, browser_dpop_prover_or_new};
pub use idb::{IdbFailureHook, set_failure_hook as set_idb_failure_hook};
pub use indexed_db::{IndexedDbRecords, IndexedDbStore};
pub use opfs::{OpfsOpening, OpfsRecords, OpfsStore, has_sql_store_files};
pub use own_sound::{own_sound_delete, own_sound_get, own_sound_put};
pub use service_worker::{OpfsCopy, PushStore, ServiceWorkerRecords, ServiceWorkerStore, open_push_store};
#[cfg(all(feature = "web-sqlite", feature = "test-hooks"))]
pub use sql_copy::open_encrypted_in_memory_for_tests;
#[cfg(feature = "web-sqlite")]
pub use sql_copy::{SqlCopy, open_sql_store_copy};
pub use sql_mirror::has_page_sql_store;
#[cfg(feature = "web-sqlite")]
pub use sql_store::{
  delete_sql_store, delete_sql_store_in_page, flush_sql_store_in_page, forget_sql_store_in_page,
  open_sql_store, open_sql_store_in_page, release_sql_store_files,
};
#[cfg(all(feature = "web-sqlite", feature = "test-hooks"))]
pub use sql_store::{
  open_sql_store_without_cipher_shim, restore_sql_store_image_for_tests, sql_store_disk_image_for_tests,
};
#[cfg(all(feature = "web-sqlite", feature = "test-hooks"))]
pub use store_move::set_move_batch_for_tests;
#[cfg(feature = "web-sqlite")]
pub use store_move::{SqlOpening, SqlPlace, open_moved_sql_store};
pub use vault::{VaultValue, vault_delete, vault_get, vault_put};
#[cfg(feature = "web-sqlite")]
pub use web_store::SqlWebStore;
#[cfg(all(feature = "web-sqlite", feature = "test-hooks"))]
pub use web_store::set_storage_room_for_tests;
pub use web_store::{StoreHome, WebStore, delete_web_store, has_worker_store_files, store_home};
