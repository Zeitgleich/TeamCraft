//! The idle moments of the worker's store (issue #2768): a purge of the write-ahead log syncs files,
//! tens of milliseconds each in Chromium, so it runs from a timer once nothing was committed for a
//! moment, not in the commit a send waits for. Which purge is due when is `inline_purge`'s; the
//! timer runs only while one is. Without it (a frozen tab, writes without a pause) the bounds there
//! hold in the commit.

use std::pin::pin;
use std::rc::Rc;

use futures_util::StreamExt;
use futures_util::future::{Either, select};

use crate::platform;
use crate::store::{SqlCipherStore, StoreError};

/// Runs `store`'s purges in its idle moments for as long as it lives; holds it only while one runs,
/// so whoever drops the store closes it.
pub(super) fn purge_when_idle(store: &Rc<SqlCipherStore>) -> Result<(), StoreError> {
  let mut woken = store.leave_purges_to_idle()?;
  let store = Rc::downgrade(store);
  wasm_bindgen_futures::spawn_local(async move {
    while let Some(maybe_wait) = store.upgrade().map(|store| store.purge_when_idle()) {
      let word = match maybe_wait {
        Some(wait) => match select(woken.next(), pin!(platform::sleep(wait))).await {
          Either::Left((word, _)) => word,
          Either::Right(_) => Some(()),
        },
        None => woken.next().await,
      };
      // The store closed.
      if word.is_none() {
        return;
      }
    }
  });
  Ok(())
}
