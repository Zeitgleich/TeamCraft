//! The service worker's push code with SQLite (docs/e2ee.md §7, §9.1; store plan S6): the same
//! exports as `teamcraft-web-sw`, built with the member's encrypted SQLite store, so a push for a
//! member whose store moved to SQLite reads a copy of it.
//!
//! It is a module of its own so the service worker every visitor installs stays without SQLite
//! (guests never download it): `sw.js` loads it only for an account whose store moved, from the
//! signed release like every other file (`on_demand` in `release.json`), prefetched once the page
//! tells the worker the store moved and fetched within the push otherwise.
//! `scripts/finish-sw.sh` inlines its glue under its own global, `wasm_bindgen_sql`.
#![cfg(target_arch = "wasm32")]

pub use teamcraft_core::web_push::{
  handle_notification_click, handle_notification_close, handle_push, handle_subscription_change,
  push_store_kind,
};
