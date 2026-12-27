//! Calendar retention (docs/calendar.md §9.2): the signed policy's `calendar_retention` drops events
//! and tasks that ended more than N months ago. The server can't see when an encrypted entry ends,
//! so the devices prune: the owner's devices their personal calendars, the devices of a team
//! calendar's managers (space admins) its entries. Each deletion is the ordinary signed tombstone
//! of the outbox, so members see who deleted, and the server can't invent one. Calendars a legal
//! hold keeps are skipped.
//!
//! One pass at most per [`RETENTION_INTERVAL_MS`] and [`MAX_PRUNED_PER_PASS`] entries per pass: the
//! next pass takes the rest, so a long history goes in bounded steps.

use std::collections::BTreeMap;

use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use serde::{Deserialize, Serialize};
use teamcraft_client_api::calendar::view::{EditScope, EntryRef};
use teamcraft_proto::{CalendarEventId, CalendarKind, PersonHoldScope};

use super::Client;
use crate::api::ServerApi;
use crate::calendar_store::{self, StoredCalendar, StoredObject};
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// How often a device looks for expired entries: once a day is plenty for a rule in months.
pub const RETENTION_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
/// Entries (series with their overrides) one pass deletes at most.
pub const MAX_PRUNED_PER_PASS: usize = 100;
/// The months the store keeps whole entries for (`KEPT_PAST_MS`, 13 months): an object kept only
/// as a floor ended before that when it was read.
const KEPT_MONTHS: u32 = 13;
/// Where the time of the last pass is kept.
const LAST_PASS_KEY: &str = "calendar_retention_pass";

/// The time of the last pass, as stored.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct LastPass {
  at_ms: i64,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Queues the deletion of entries the signed `calendar_retention` lets go, if a pass is due;
  /// answers how many entries were queued. The outbox sends them with the next flush.
  pub fn prune_expired_calendar_entries(&mut self) -> Result<usize, CoreError> {
    let now_ms = self.now_ms();
    let last: LastPass = records::get_json(&self.store, Table::SyncState, LAST_PASS_KEY)?.unwrap_or_default();
    if now_ms.saturating_sub(last.at_ms) < RETENTION_INTERVAL_MS {
      return Ok(0);
    }
    let workspace = self.workspace()?;
    let maybe_months = workspace.policy.calendar_retention.maybe_months;
    let queued =
      match maybe_months.and_then(|months| cutoff_ms(now_ms, months).map(|cutoff| (months, cutoff))) {
        Some((months, cutoff)) if workspace.policy_version > 0 => self.prune_before(months, cutoff)?,
        _ => 0,
      };
    records::put_json(
      &self.store,
      Table::SyncState,
      LAST_PASS_KEY,
      &LastPass { at_ms: now_ms },
    )?;
    if queued > 0 {
      tracing::info!(entries = queued, "calendar retention queued deletions");
    }
    Ok(queued)
  }

  fn prune_before(&mut self, months: u32, cutoff_ms: i64) -> Result<usize, CoreError> {
    let mut queued = 0;
    for calendar in calendar_store::calendars(&self.store)? {
      if queued >= MAX_PRUNED_PER_PASS {
        break;
      }
      if !self.prunes(&calendar) {
        continue;
      }
      let objects = calendar_store::objects(&self.store, calendar.server.id)?;
      for event in expired_events(&objects, months, cutoff_ms) {
        if queued >= MAX_PRUNED_PER_PASS {
          break;
        }
        let entry = EntryRef {
          calendar_id: calendar.server.id,
          event_id: event,
          maybe_recurrence_key: None,
        };
        self.delete_calendar_entry(&entry, EditScope::Series)?;
        queued += 1;
      }
    }
    Ok(queued)
  }

  /// Whether this device prunes the calendar: it may write it, manages it (a personal calendar is
  /// its owner's; a team calendar's managers prune, not every member at once), and no legal hold
  /// keeps it.
  fn prunes(&self, calendar: &StoredCalendar) -> bool {
    if calendar.server.is_archived || !calendar.server.can_manage || calendar.is_shared_with_me() {
      return false;
    }
    !self.is_calendar_held(calendar)
  }

  /// Whether a legal hold of the verified policy keeps the calendar (docs/calendar.md §9.2): a team
  /// calendar's members group held by name or through a held member; a personal calendar while its
  /// owner (this user) is held with every conversation.
  pub fn is_calendar_held(&self, calendar: &StoredCalendar) -> bool {
    match calendar.server.kind {
      CalendarKind::Team | CalendarKind::Workspace => calendar
        .server
        .maybe_conversation_id
        .is_some_and(|group| crate::workspace::legal_hold_of_conversation(&self.store, group).is_some()),
      _ => {
        let me = self.user_id();
        self.workspace().is_ok_and(|workspace| {
          workspace
            .policy
            .compliance_archive
            .person_holds
            .iter()
            .any(|hold| hold.user_id == me && hold.scope != PersonHoldScope::Direct)
        })
      },
    }
  }
}

/// `now_ms` less `months` calendar months, in UTC.
fn cutoff_ms(now_ms: i64, months: u32) -> Option<i64> {
  let now = TimeZone::UTC.to_datetime(Timestamp::from_millisecond(now_ms).ok()?);
  let cutoff = now.checked_sub(Span::new().months(i64::from(months))).ok()?;
  Some(TimeZone::UTC.to_timestamp(cutoff).ok()?.as_millisecond())
}

/// The events whose every live object ended before `cutoff_ms`. A series that repeats and a task
/// that isn't done never end (`calendar_store::ended_before`); an object this device keeps only as
/// a floor ended more than 13 months before it was read, which counts for a rule of at most 13
/// months, and keeps the event otherwise. An object waiting for its keys keeps its event.
fn expired_events(objects: &[StoredObject], months: u32, cutoff_ms: i64) -> Vec<CalendarEventId> {
  let mut events: BTreeMap<CalendarEventId, bool> = BTreeMap::new();
  for object in objects {
    if object.is_deleted && object.maybe_parked.is_none() {
      continue;
    }
    let is_expired = if object.maybe_parked.is_some() {
      false
    } else if object.is_pruned {
      months <= KEPT_MONTHS
    } else {
      let entries = object.entries();
      !entries.is_empty()
        && entries
          .iter()
          .all(|entry| calendar_store::ended_before(entry, cutoff_ms))
    };
    let all = events.entry(object.event_id).or_insert(true);
    *all &= is_expired;
  }
  events
    .into_iter()
    .filter_map(|(event, is_expired)| is_expired.then_some(event))
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_cutoff_is_whole_calendar_months_back() {
    // 2026-03-31 12:00 UTC less one month is the end of February.
    let now = 1_774_958_400_000;
    let cutoff = cutoff_ms(now, 1).unwrap();
    let expected = Timestamp::from_second(1_772_280_000).unwrap().as_millisecond();
    assert_eq!(cutoff, expected);
    assert!(cutoff_ms(now, 0).is_some_and(|same| same == now));
  }
}
