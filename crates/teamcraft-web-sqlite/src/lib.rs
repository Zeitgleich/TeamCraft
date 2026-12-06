//! SQLite for the browser's local store (Cargo.toml says why this is a crate of its own): the
//! crates `teamcraft-core`'s SQL store uses on wasm32, re-exported. Empty on other targets.

#[cfg(target_arch = "wasm32")]
pub use rusqlite;
#[cfg(target_arch = "wasm32")]
pub use sqlite_wasm_rs;
#[cfg(target_arch = "wasm32")]
pub use sqlite_wasm_vfs;
