//! How far this device's clock is off the server's, kept for what runs without a connection
//! (docs/reminders.md, "Clocks"): the UI, and a phone that sets an alarm while offline.

use super::Client;
use crate::api::ServerApi;
use crate::error::CoreError;
use crate::read_state;
use crate::records;
use crate::store::{LocalStore, Table};

const CLOCK_OFFSET_KEY: &str = "server_clock_offset_ms";
/// The server's word counts up to this much: a hostile one moves a reminder by a day at most.
const MAX_CLOCK_OFFSET_MS: i64 = 24 * 3_600_000;
/// Answers name whole seconds and take their time; smaller changes are noise.
const CLOCK_NOISE_MS: i64 = 30_000;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Keeps the offset the server's answers named, and has alarms set again when it moved.
  pub(crate) fn note_server_clock(&self) -> Result<(), CoreError> {
    let Some(offset_ms) = self.api.server_clock_offset_ms() else {
      return Ok(());
    };
    let offset_ms = match offset_ms.clamp(-MAX_CLOCK_OFFSET_MS, MAX_CLOCK_OFFSET_MS) {
      small if small.abs() < CLOCK_NOISE_MS => 0,
      offset_ms => offset_ms,
    };
    if (offset_ms - server_clock_offset_ms(&self.store)).abs() < CLOCK_NOISE_MS {
      return Ok(());
    }
    records::put_json(&self.store, Table::SyncState, CLOCK_OFFSET_KEY, &offset_ms)?;
    read_state::update_marks(&self.store, |marks| marks.reminders += 1)
  }
}

/// The server's clock minus this device's, as far as this device knows; 0 before it heard any.
pub(crate) fn server_clock_offset_ms(store: &impl LocalStore) -> i64 {
  match records::get_json(store, Table::SyncState, CLOCK_OFFSET_KEY) {
    Ok(maybe_offset_ms) => maybe_offset_ms.unwrap_or_default(),
    Err(error) => {
      tracing::warn!(%error, "the server clock offset doesn't read");
      0
    },
  }
}
