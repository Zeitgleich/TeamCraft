//! Free/busy on the devices (docs/calendar.md §6.3): the user's calendars published as title-less
//! busy records, and the lookup behind the editor's "Find a time".
//!
//! Each calendar the user didn't leave out is one source, under an opaque key kept in the synced
//! calendar settings (`CalendarLook::maybe_busy_source`), so all of the user's devices replace the
//! same set and the server never learns which calendar a time comes from. A device compares what it
//! would publish with what it last published and sends only the sources that changed, so a repeated
//! round sends nothing; once per gateway connection it reads what the server holds and drops
//! sources no calendar maps to any more (a calendar deleted or left out on another device, a key
//! two devices made at once). Nothing goes up while the verified policy has free/busy off.

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use teamcraft_client_api::calendar::busy::{self, FreeBusyLookup, FreeBusyState, FreeBusyView};
use teamcraft_proto::{
  BusyRecord, BusySourceKey, CalendarEventId, CalendarFreeBusyPolicy, CalendarId, FreeBusyQuery,
  FreeBusyResponse, PutBusyRecordsRequest, UserId,
};

use super::Client;
use crate::api::ServerApi;
use crate::calendar_store;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// Where the sets this device last published are kept.
const PUBLISHED_KEY: &str = "busy_published";
/// Where the latest free/busy answers are kept ("Find a time", colleagues' calendars).
const LOOKUP_KEY: &str = "free_busy_lookups";
/// The answers kept: enough for the editor's grid and the calendar views open at once, so they
/// don't push each other out and ask again in turn.
const MAX_KEPT_LOOKUPS: usize = 8;
/// An answer is asked again after this long.
const LOOKUP_FRESH_MS: i64 = 60_000;
/// A question still out after this long is asked again (its answer was lost with the app).
const LOOKUP_PATIENCE_MS: i64 = 30_000;

/// The sets the server holds as far as this device knows, by source key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Published {
  sources: BTreeMap<String, Vec<BusyRecord>>,
}

/// A free/busy question and its answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredLookup {
  lookup: FreeBusyLookup,
  view: FreeBusyView,
  at_ms: i64,
}

/// What a publishing round did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusyPublishOutcome {
  /// Sources replaced or removed on the server.
  pub sent: usize,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Publishes the user's busy records where they changed (docs/calendar.md §6.3). With
  /// `is_full` (a new gateway connection) the server's sets are read first, so drift and sources
  /// of calendars gone elsewhere are put right. Nothing goes up while the verified policy has
  /// free/busy off.
  pub async fn publish_busy_records(&mut self, is_full: bool) -> Result<BusyPublishOutcome, CoreError> {
    if self.workspace()?.policy.calendar_free_busy != CalendarFreeBusyPolicy::Published {
      // The server dropped every record when the policy went off; nothing of ours is there.
      records::put_json(
        &self.store,
        Table::SyncState,
        PUBLISHED_KEY,
        &Published::default(),
      )?;
      return Ok(BusyPublishOutcome::default());
    }
    let mapped = self.busy_sources()?;
    let wanted = self.wanted_busy_records(&mapped)?;
    let mut published: Published =
      records::get_json(&self.store, Table::SyncState, PUBLISHED_KEY)?.unwrap_or_default();
    if is_full {
      published = self.server_busy_records().await?;
    }
    let mut outcome = BusyPublishOutcome::default();
    for (source, records) in &wanted {
      if published.sources.get(source) != Some(records) {
        self.put_busy_source(source, records.clone()).await?;
        published.sources.insert(source.clone(), records.clone());
        self.keep_published(&published)?;
        outcome.sent += 1;
      }
    }
    // Sources nothing here publishes any more: a calendar left out or emptied, a key no calendar
    // maps to. A key another device made for a calendar this one hasn't read yet is in the settings
    // and stays, except on a full round: the calendar list was just read, so its calendar is gone.
    let settings_keys: Vec<String> = calendar_store::settings(&self.account_data())
      .calendars
      .values()
      .filter_map(|look| look.maybe_busy_source.clone())
      .collect();
    let stale: Vec<String> = published
      .sources
      .keys()
      .filter(|source| !wanted.contains_key(*source))
      .filter(|source| {
        is_full || mapped.values().any(|key| key == *source) || !settings_keys.contains(source)
      })
      .cloned()
      .collect();
    for source in stale {
      self.put_busy_source(&source, Vec::new()).await?;
      published.sources.remove(&source);
      self.keep_published(&published)?;
      outcome.sent += 1;
    }
    Ok(outcome)
  }

  /// Asks the server for a "Find a time" answer and keeps it for [`free_busy_view`]; a failure is
  /// kept as `Failed` (the editor says so), not raised. Noted as asked first, so a read while the
  /// question is out doesn't ask again, and a question a read queued again meanwhile is skipped:
  /// the reads only queue it (issue #2643).
  pub(crate) async fn look_up_free_busy(&mut self, lookup: &FreeBusyLookup) -> Result<(), CoreError> {
    let now_ms = self.now_ms();
    let (shown, is_due) = free_busy_view(&self.store, lookup, now_ms)?;
    if !is_due {
      return Ok(());
    }
    note_free_busy_asked(&self.store, lookup, &shown, now_ms)?;
    let view = match self.free_busy(&lookup.users, lookup.from_ms, lookup.to_ms).await {
      Ok(answer) => FreeBusyView {
        state: FreeBusyState::Ready,
        users: answer.users,
      },
      Err(error) => {
        tracing::debug!(%error, "free/busy couldn't be asked");
        FreeBusyView {
          state: FreeBusyState::Failed,
          users: Vec::new(),
        }
      },
    };
    keep_lookup(&self.store, lookup, &view, self.now_ms())?;
    calendar_store::note_changed(&self.store)
  }

  /// What a publishing round depends on: the calendar mark (entries, calendars and settings) and
  /// the verified policy's version. The upkeep publishes again when it moved.
  pub fn busy_round_key(&self) -> Result<(u64, u64), CoreError> {
    let marks = crate::read_state::marks(&self.store)?;
    Ok((marks.calendars, self.workspace()?.policy_version))
  }

  /// When the named users are busy between `from_ms` and `to_ms` (the editor's "Find a time"),
  /// asked of the server: their published busy times and their meetings.
  pub async fn free_busy(
    &self,
    users: &[UserId],
    from_ms: i64,
    to_ms: i64,
  ) -> Result<FreeBusyResponse, CoreError> {
    let users: Vec<String> = users.iter().map(ToString::to_string).collect();
    let query = FreeBusyQuery {
      users: users.join(","),
      from: from_ms,
      to: to_ms,
    };
    Ok(self.api.free_busy(&query).await?)
  }

  /// The source key of every calendar this device holds, made where missing (and synced with the
  /// settings). Calendars the user left out keep theirs, so their set can be removed.
  fn busy_sources(&mut self) -> Result<BTreeMap<CalendarId, String>, CoreError> {
    let mut settings = calendar_store::settings(&self.account_data());
    let mut is_changed = false;
    let mut mapped = BTreeMap::new();
    for calendar in calendar_store::calendars(&self.store)? {
      // Somebody else's appointments say nothing about when this user is free.
      if calendar.is_shared_with_me() {
        continue;
      }
      let look = settings.calendars.entry(calendar.server.id).or_default();
      let key = match look
        .maybe_busy_source
        .clone()
        .filter(|key| BusySourceKey::parse(key).is_ok())
      {
        Some(key) => key,
        None if look.is_free_busy_excluded => continue,
        None => {
          // Random, not derived from the calendar ID: the server mustn't be able to map it back.
          let key = CalendarEventId::random().to_string();
          look.maybe_busy_source = Some(key.clone());
          is_changed = true;
          key
        },
      };
      mapped.insert(calendar.server.id, key);
    }
    if is_changed {
      self.set_calendar_settings(&settings)?;
    }
    Ok(mapped)
  }

  /// What this device would publish now, by source: the calendars not left out, with at least
  /// one record each.
  fn wanted_busy_records(
    &self,
    mapped: &BTreeMap<CalendarId, String>,
  ) -> Result<BTreeMap<String, Vec<BusyRecord>>, CoreError> {
    let zone = calendar_store::viewer_zone_name(&self.store)?;
    let now = Timestamp::from_millisecond(self.now_ms()).unwrap_or(Timestamp::UNIX_EPOCH);
    let mut wanted = BTreeMap::new();
    for (calendar, source) in mapped {
      if self.is_left_out(*calendar) {
        continue;
      }
      let mut records = Vec::new();
      for (series, overrides) in calendar_store::shown_events(&self.store, *calendar)? {
        records.extend(busy::records_of(&series, &overrides, &zone, now));
      }
      if !records.is_empty() {
        wanted.insert(source.clone(), busy::number_records(records));
      }
    }
    Ok(wanted)
  }

  /// Whether the user left the calendar out of free/busy.
  fn is_left_out(&self, calendar: CalendarId) -> bool {
    calendar_store::settings(&self.account_data()).is_free_busy_excluded(calendar)
  }

  async fn server_busy_records(&self) -> Result<Published, CoreError> {
    let listed = self.api.list_busy_records().await?;
    Ok(Published {
      sources: listed
        .sources
        .into_iter()
        .map(|source| (source.source.as_str().to_owned(), source.records))
        .collect(),
    })
  }

  async fn put_busy_source(&self, source: &str, records: Vec<BusyRecord>) -> Result<(), CoreError> {
    let key = BusySourceKey::parse(source).map_err(|error| CoreError::InvalidRequest(error.to_string()))?;
    self
      .api
      .put_busy_records(&key, &PutBusyRecordsRequest { records })
      .await?;
    Ok(())
  }

  fn keep_published(&self, published: &Published) -> Result<(), CoreError> {
    records::put_json(&self.store, Table::SyncState, PUBLISHED_KEY, published)
  }
}

/// The "Find a time" answer to `lookup` as far as this device has it, and whether to ask the server
/// (again): nothing kept for it, kept longer than a minute, or asked and lost.
pub(crate) fn free_busy_view(
  store: &impl LocalStore,
  lookup: &FreeBusyLookup,
  now_ms: i64,
) -> Result<(FreeBusyView, bool), CoreError> {
  let kept: Vec<StoredLookup> = records::get_json(store, Table::SyncState, LOOKUP_KEY)?.unwrap_or_default();
  let Some(stored) = kept.into_iter().find(|stored| stored.lookup == *lookup) else {
    let view = FreeBusyView {
      state: FreeBusyState::Loading,
      users: Vec::new(),
    };
    return Ok((view, true));
  };
  let age_ms = now_ms.abs_diff(stored.at_ms);
  let is_due = match stored.view.state {
    FreeBusyState::Loading => age_ms >= LOOKUP_PATIENCE_MS.unsigned_abs(),
    _ => age_ms >= LOOKUP_FRESH_MS.unsigned_abs(),
  };
  let mut view = stored.view;
  if is_due {
    view.state = FreeBusyState::Loading;
  }
  Ok((view, is_due))
}

/// Notes that `lookup` was asked of the server, keeping a previous answer to show meanwhile.
pub(crate) fn note_free_busy_asked(
  store: &impl LocalStore,
  lookup: &FreeBusyLookup,
  view: &FreeBusyView,
  now_ms: i64,
) -> Result<(), CoreError> {
  keep_lookup(store, lookup, view, now_ms)
}

/// Keeps `view` as the answer to `lookup`, the newest first, dropping the oldest beyond
/// [`MAX_KEPT_LOOKUPS`].
fn keep_lookup(
  store: &impl LocalStore,
  lookup: &FreeBusyLookup,
  view: &FreeBusyView,
  now_ms: i64,
) -> Result<(), CoreError> {
  let mut kept: Vec<StoredLookup> =
    records::get_json(store, Table::SyncState, LOOKUP_KEY)?.unwrap_or_default();
  kept.retain(|stored| stored.lookup != *lookup);
  kept.insert(
    0,
    StoredLookup {
      lookup: lookup.clone(),
      view: view.clone(),
      at_ms: now_ms,
    },
  );
  kept.truncate(MAX_KEPT_LOOKUPS);
  records::put_json(store, Table::SyncState, LOOKUP_KEY, &kept)
}
