//! "This and following" (docs/calendar.md §10.2) and reminders of entries linked to a meeting
//! (§8), through the fake server.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::view::{
  CalendarRange, DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, OccurrenceView, RangeLayout,
  RangeQuery, ShowAsView,
};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::calendar_store;
use teamcraft_core::store::MemoryStore;
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_proto::{CalendarEventId, CalendarId};

use crate::common::{self, Peer};

/// Weekly on Mondays 09:00 in Berlin, six times from 1 March 2027; the clocks go forward on 28
/// March. An override of 5 April exists. Editing "this and following" from 22 March splits the
/// series: three before, the edited rest after with COUNT recomputed, the override moved along.
#[tokio::test]
async fn this_and_following_splits_the_series_once() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let series = EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  };
  alice
    .client
    .save_calendar_entry(&series, EditScope::Series, &standup("Standup"))
    .unwrap();
  let april = occurrence_on(&alice, "2027-04-05").entry;
  let mut moved = ui(&alice).calendar_entry(&april).unwrap().draft;
  moved.title = "Standup (moved room)".into();
  alice
    .client
    .save_calendar_entry(&april, EditScope::ThisOccurrence, &moved)
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();

  let split_at = occurrence_on(&alice, "2027-03-22").entry;
  let mut edited = ui(&alice).calendar_entry(&split_at).unwrap().draft;
  edited.title = "Standup (new format)".into();
  let new_series = alice
    .client
    .save_calendar_entry(&split_at, EditScope::ThisAndFollowing, &edited)
    .unwrap();
  assert_ne!(new_series.event_id, series.event_id);
  // The same split again (a retry, another device) names the same new series.
  let again = alice
    .client
    .save_calendar_entry(&split_at, EditScope::ThisAndFollowing, &edited);
  assert!(again.is_err() || again.unwrap().event_id == new_series.event_id);
  alice.client.flush_calendar_outbox().await.unwrap();

  let expected = owned(&[
    ("2027-03-01", "Standup"),
    ("2027-03-08", "Standup"),
    ("2027-03-15", "Standup"),
    ("2027-03-22", "Standup (new format)"),
    ("2027-03-29", "Standup (new format)"),
    ("2027-04-05", "Standup (moved room)"),
  ]);
  assert_eq!(titles(&alice), expected);
  // Local times stay 09:00 across the change to summer time.
  let late = occurrence_on(&alice, "2027-03-29");
  assert_eq!(late.starts_at_ms, ms("2027-03-29T07:00:00Z"));

  // Another device of Alice's reads the same from the server: no second series, no lost one.
  let (mut phone, store) =
    common::link_device_with_store(&mut alice, common::settings(), common::clock()).await;
  phone.sync_account_data().await.unwrap();
  phone.sync_calendars(true).await.unwrap();
  let phone_ui = CoreChatBackend::new(store, phone.user_id(), common::clock());
  assert_eq!(titles_of(&range(&phone_ui)), expected);
}

/// Deleting "this and following" ends the series before the occurrence; overrides after it go.
#[tokio::test]
async fn deleting_this_and_following_keeps_only_what_came_before() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let series = EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  };
  alice
    .client
    .save_calendar_entry(&series, EditScope::Series, &standup("Standup"))
    .unwrap();
  let april = occurrence_on(&alice, "2027-04-05").entry;
  let mut moved = ui(&alice).calendar_entry(&april).unwrap().draft;
  moved.title = "Moved".into();
  alice
    .client
    .save_calendar_entry(&april, EditScope::ThisOccurrence, &moved)
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  let cut = occurrence_on(&alice, "2027-03-22").entry;
  alice
    .client
    .delete_calendar_entry(&cut, EditScope::ThisAndFollowing)
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  assert_eq!(
    titles(&alice),
    owned(&[
      ("2027-03-01", "Standup"),
      ("2027-03-08", "Standup"),
      ("2027-03-15", "Standup"),
    ])
  );
}

/// §8: an entry linked to a meeting gets the server's meeting push; the device plans no reminder of
/// its own for it.
#[tokio::test]
async fn an_entry_linked_to_a_meeting_gets_no_own_reminder() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let entry = EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  };
  let mut single = standup("Review");
  single.maybe_rule = None;
  single.reminders =
    vec![teamcraft_client_api::calendar::reminder_draft::ReminderDraft::app_before_minutes(10)];
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &single)
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  let now = ms("2027-03-01T00:00:00Z");
  assert_eq!(
    ui(&alice)
      .next_calendar_reminders(now, None, Some("UTC"), 10)
      .len(),
    1,
    "an ordinary entry reminds"
  );
  // Link it to a meeting, as the meetings flow does (#2552): X-TEAMCRAFT-MEETING on the entry.
  let key = teamcraft_core::calendar_store::object_key(calendar, entry.event_id, None);
  let mut object = teamcraft_core::calendar_store::object(&alice.store, &key)
    .unwrap()
    .unwrap();
  let text = object.maybe_ical.clone().unwrap();
  object.maybe_ical = Some(text.replacen(
    "BEGIN:VEVENT\r\n",
    "BEGIN:VEVENT\r\nX-TEAMCRAFT-MEETING:42\r\n",
    1,
  ));
  teamcraft_core::calendar_store::put_object(&alice.store, &object).unwrap();
  assert!(
    ui(&alice)
      .next_calendar_reminders(now, None, Some("UTC"), 10)
      .is_empty(),
    "the server's meeting push reminds instead"
  );
}

pub(crate) fn standup(title: &str) -> EntryDraft {
  EntryDraft {
    kind: EntryKindView::Event,
    title: title.into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: "2027-03-01T09:00".into(),
      end: "2027-03-01T09:30".into(),
      maybe_zone: Some("Europe/Berlin".into()),
    }),
    maybe_due: None,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as: ShowAsView::Busy,
    reminders: Vec::new(),
    maybe_rule: Some("FREQ=WEEKLY;COUNT=6".into()),
    maybe_meeting: None,
  }
}

async fn default_calendar(peer: &mut Peer) -> CalendarId {
  peer.client.ensure_default_calendar().await.unwrap();
  teamcraft_core::calendar_store::calendars(&peer.store)
    .unwrap()
    .into_iter()
    .find(|calendar| calendar.server.is_default)
    .unwrap()
    .server
    .id
}

/// Changes one occurrence of a series on the device that made it, after the series went up; also
/// where an older version left the series without the secret its occurrences need.
#[tokio::test]
async fn one_occurrence_changes_on_the_device_that_made_the_series() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let series = EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  };
  alice
    .client
    .save_calendar_entry(&series, EditScope::Series, &standup("Standup"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  rename_occurrence(&mut alice, "2027-03-08", "Standup, by phone").await;

  lose_series_secret(&alice, &series);
  alice.client.sync_calendars(true).await.unwrap();
  rename_occurrence(&mut alice, "2027-03-15", "Standup, in the park").await;

  let titles = titles(&alice);
  assert_eq!(titles.len(), 6);
  assert_eq!(titles[1].1, "Standup, by phone");
  assert_eq!(titles[2].1, "Standup, in the park");
}

/// The series is read again for its secret while the server can't be reached: a deletion and a change
/// made before the next good listing still go up as such.
#[tokio::test]
async fn a_failed_reread_for_the_secret_loses_no_change() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let user = alice.client.user_id();
  let calendar = default_calendar(&mut alice).await;
  let (deleted, edited) = (new_series(calendar), new_series(calendar));
  for (series, title) in [(&deleted, "Old round"), (&edited, "Standup")] {
    alice
      .client
      .save_calendar_entry(series, EditScope::Series, &standup(title))
      .unwrap();
  }
  alice.client.flush_calendar_outbox().await.unwrap();
  lose_series_secret(&alice, &deleted);
  lose_series_secret(&alice, &edited);
  let revision = stored_series(&alice, &edited).revision;

  server.set_offline(user, true);
  assert!(alice.client.sync_calendars(false).await.is_err());
  assert_eq!(stored_series(&alice, &edited).revision, revision);
  alice
    .client
    .delete_calendar_entry(&deleted, EditScope::Series)
    .unwrap();
  alice
    .client
    .save_calendar_entry(&edited, EditScope::Series, &standup("Standup, shorter"))
    .unwrap();

  server.set_offline(user, false);
  alice.client.sync_calendars(true).await.unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  alice.client.sync_calendars(true).await.unwrap();
  let on_server = |series: &EntryRef| {
    server
      .calendar_objects(calendar)
      .into_iter()
      .find(|object| object.event_id == series.event_id)
      .unwrap()
  };
  assert!(on_server(&deleted).is_deleted);
  assert!(on_server(&edited).revision > revision);
  let titles = titles(&alice);
  assert_eq!(titles.len(), 6);
  assert!(titles.iter().all(|(_, title)| title == "Standup, shorter"));
}

/// Reading a series again for its secret takes the revision this device has, never an older one.
#[tokio::test]
async fn a_reread_for_the_secret_takes_no_older_revision() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let series = new_series(calendar);
  let mut old = None;
  for title in ["Standup", "Standup, shorter", "Standup, at ten"] {
    alice
      .client
      .save_calendar_entry(&series, EditScope::Series, &standup(title))
      .unwrap();
    alice.client.flush_calendar_outbox().await.unwrap();
    old = old.or_else(|| server.calendar_objects(calendar).into_iter().next());
  }
  let old = old.unwrap();
  assert_eq!((old.revision, stored_series(&alice, &series).revision), (1, 3));
  lose_series_secret(&alice, &series);
  server.plant_calendar_object(old);
  alice.client.sync_calendars(true).await.unwrap();

  assert_eq!(stored_series(&alice, &series).revision, 3);
  assert!(titles(&alice).iter().all(|(_, title)| title == "Standup, at ten"));
}

/// Leaves the series as a version that didn't keep its secret did, due for a read.
fn lose_series_secret(peer: &Peer, series: &EntryRef) {
  let mut object = stored_series(peer, series);
  assert!(object.maybe_series_secret.take().is_some());
  calendar_store::put_object(&peer.store, &object).unwrap();
  let mut calendar = calendar_store::calendar(&peer.store, series.calendar_id)
    .unwrap()
    .unwrap();
  calendar.has_series_secrets = false;
  calendar.is_stale = true;
  calendar_store::put_calendar(&peer.store, &calendar).unwrap();
}

fn stored_series(peer: &Peer, series: &EntryRef) -> calendar_store::StoredObject {
  let key = calendar_store::object_key(series.calendar_id, series.event_id, None);
  calendar_store::object(&peer.store, &key).unwrap().unwrap()
}

fn new_series(calendar_id: CalendarId) -> EntryRef {
  EntryRef {
    calendar_id,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  }
}

async fn rename_occurrence(peer: &mut Peer, day: &str, title: &str) {
  let occurrence = occurrence_on(peer, day).entry;
  let mut changed = ui(peer).calendar_entry(&occurrence).unwrap().draft;
  changed.title = title.into();
  peer
    .client
    .save_calendar_entry(&occurrence, EditScope::ThisOccurrence, &changed)
    .unwrap();
  assert_eq!(peer.client.flush_calendar_outbox().await.unwrap(), 1);
}

fn ui(peer: &Peer) -> CoreChatBackend<Arc<MemoryStore>> {
  CoreChatBackend::new(peer.store.clone(), peer.client.user_id(), common::clock())
}

fn range(backend: &CoreChatBackend<Arc<MemoryStore>>) -> CalendarRange {
  backend.calendar_range(&RangeQuery {
    from_ms: ms("2027-02-01T00:00:00Z"),
    to_ms: ms("2027-06-01T00:00:00Z"),
    maybe_zone: Some("Europe/Berlin".into()),
    maybe_language: None,
    layout: RangeLayout::Agenda,
    calendars: Vec::new(),
  })
}

pub(crate) fn occurrence_on(peer: &Peer, day: &str) -> OccurrenceView {
  range(&ui(peer))
    .occurrences
    .into_iter()
    .find(|occurrence| day_of(occurrence) == day)
    .unwrap()
}

fn day_of(occurrence: &OccurrenceView) -> String {
  let berlin = teamcraft_client_api::calendar::time::named("Europe/Berlin").unwrap();
  berlin
    .to_datetime(jiff::Timestamp::from_millisecond(occurrence.starts_at_ms).unwrap())
    .date()
    .to_string()
}

pub(crate) fn titles(peer: &Peer) -> Vec<(String, String)> {
  titles_of(&range(&ui(peer)))
}

fn titles_of(range: &CalendarRange) -> Vec<(String, String)> {
  range
    .occurrences
    .iter()
    .map(|occurrence| (day_of(occurrence), occurrence.title.clone()))
    .collect()
}

pub(crate) fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
  pairs
    .iter()
    .map(|(day, title)| ((*day).to_owned(), (*title).to_owned()))
    .collect()
}

fn ms(text: &str) -> i64 {
  text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}
