//! Calendars on the device (docs/calendar.md §4, §5, §8, §11): the default calendar, offline
//! writes through the outbox, merges of concurrent edits, token expiry, the protection switch with
//! its confirmation, a removed member's write and the reminders' change notification. Against the
//! fake server, on the fixed test clock.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::view::{
  AuthorMark, CalendarRange, DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, ProtectionView,
  RangeLayout, RangeQuery, ReminderAction, ShowAsView, WriteState,
};
use teamcraft_core::api::ServerApi as _;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::ProtectionSwitchOutcome;
use teamcraft_core::store::MemoryStore;
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{CalendarEventId, CalendarId, CalendarPayload, ListCalendarObjectsQuery};

use crate::common::{self, Peer, TestClient, settle};

/// The test clock's day (`common::clock`): 2027-01-15.
const DAY: &str = "2027-01-20";

#[tokio::test]
async fn the_default_calendar_is_made_once_across_devices() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let (mut phone, _) = linked(&mut alice).await;
  // The phone looks first and makes it; the laptop finds it in the list.
  phone.ensure_default_calendar().await.unwrap();
  alice.client.sync_account_data().await.unwrap();
  assert!(
    !alice.client.ensure_default_calendar().await.unwrap(),
    "found, not made"
  );
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(server.personal_calendar_count(alice.client.user_id()), 1);
  let calendars = backend(&alice).calendars();
  assert_eq!(calendars.len(), 1);
  assert!(calendars[0].is_default);
  assert_eq!(calendars[0].protection, ProtectionView::Encrypted);
}

#[tokio::test]
async fn an_entry_made_offline_goes_up_once_back() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  server.set_offline(alice.client.user_id(), true);
  let entry = new_entry(calendar);
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &event("Dentist", "09:00", "10:00"))
    .unwrap();
  assert!(alice.client.flush_calendar_outbox().await.is_err());
  let shown = week(&backend(&alice));
  assert_eq!(shown.occurrences.len(), 1, "shown at once");
  assert_eq!(shown.occurrences[0].write_state, WriteState::Pending);

  server.set_offline(alice.client.user_id(), false);
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(alice.client.flush_calendar_outbox().await.unwrap(), 1);
  assert_eq!(
    week(&backend(&alice)).occurrences[0].write_state,
    WriteState::Synced
  );
  // The same write sent again (a lost answer) changes nothing on the server.
  assert_eq!(alice.client.flush_calendar_outbox().await.unwrap(), 0);
  assert_eq!(server.calendar(calendar).unwrap().object_count, 1);
}

#[tokio::test]
async fn concurrent_edits_from_two_devices_merge() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let entry = new_entry(calendar);
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &event("Dentist", "09:00", "10:00"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();

  // The laptop renames it; the phone, not knowing, adds a place.
  let mut renamed = event("Dentist, moved", "09:00", "10:00");
  renamed.maybe_location = None;
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &renamed)
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  let mut placed = event("Dentist", "09:00", "10:00");
  placed.maybe_location = Some("Main street 1".into());
  phone
    .save_calendar_entry(&entry, EditScope::Series, &placed)
    .unwrap();
  assert_eq!(
    phone.flush_calendar_outbox().await.unwrap(),
    0,
    "refused as stale, merged"
  );
  assert_eq!(phone.flush_calendar_outbox().await.unwrap(), 1);

  alice.client.sync_calendars(true).await.unwrap();
  let details = backend(&alice).calendar_entry(&entry).unwrap();
  assert_eq!(details.draft.title, "Dentist, moved");
  assert_eq!(details.draft.maybe_location.as_deref(), Some("Main street 1"));
  let phone_backend = CoreChatBackend::new(phone_store, phone.user_id(), common::clock());
  assert!(
    phone_backend.calendar_conflicts().is_empty(),
    "no field both changed"
  );
}

#[tokio::test]
async fn the_same_field_changed_twice_keeps_a_notice() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let entry = new_entry(calendar);
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &event("Visit", "09:00", "10:00"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &event("Visit A", "09:00", "10:00"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  phone
    .save_calendar_entry(&entry, EditScope::Series, &event("Visit B", "09:00", "10:00"))
    .unwrap();
  phone.flush_calendar_outbox().await.unwrap();
  phone.flush_calendar_outbox().await.unwrap();
  let phone_backend = CoreChatBackend::new(phone_store, phone.user_id(), common::clock());
  let notices = phone_backend.calendar_conflicts();
  assert_eq!(notices.len(), 1);
  assert_eq!(notices[0].fields, vec!["title".to_owned()]);
  assert_eq!(notices[0].maybe_losing.as_ref().unwrap().title, "Visit A");
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    backend(&alice).calendar_entry(&entry).unwrap().draft.title,
    "Visit B"
  );
}

#[tokio::test]
async fn an_expired_token_lists_the_calendar_again() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let (first, second) = (new_entry(calendar), new_entry(calendar));
  for (entry, title) in [(&first, "First"), (&second, "Second")] {
    alice
      .client
      .save_calendar_entry(entry, EditScope::Series, &event(title, "09:00", "10:00"))
      .unwrap();
  }
  alice.client.flush_calendar_outbox().await.unwrap();
  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();

  alice
    .client
    .delete_calendar_entry(&first, EditScope::Series)
    .unwrap();
  let third = new_entry(calendar);
  alice
    .client
    .save_calendar_entry(&third, EditScope::Series, &event("Third", "11:00", "12:00"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  // The deletion's tombstone was pruned: the phone's token is too old.
  server.expire_calendar_tokens(calendar);
  phone.sync_calendars(true).await.unwrap();
  let phone_backend = CoreChatBackend::new(phone_store, phone.user_id(), common::clock());
  let mut titles: Vec<String> = week(&phone_backend)
    .occurrences
    .into_iter()
    .map(|occurrence| occurrence.title)
    .collect();
  titles.sort();
  assert_eq!(titles, vec!["Second".to_owned(), "Third".to_owned()]);
}

#[tokio::test]
async fn plaintext_goes_up_only_after_this_device_confirmed() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let entry = new_entry(calendar);
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &event("Gym", "07:00", "08:00"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();

  assert_eq!(
    alice
      .client
      .switch_calendar_protection(calendar, true)
      .await
      .unwrap(),
    ProtectionSwitchOutcome::Switched
  );
  alice.client.flush_calendar_outbox().await.unwrap();
  let forms = payload_forms(&alice, calendar).await;
  assert_eq!(forms, vec![true], "the history went up readable");

  // The phone learns of the switch, but uploads nothing readable before its user confirms.
  phone.sync_calendars(true).await.unwrap();
  let phone_backend = CoreChatBackend::new(phone_store, phone.user_id(), common::clock());
  assert_eq!(
    phone_backend.calendars()[0].protection,
    ProtectionView::ServerReadableUnconfirmed
  );
  let later = new_entry(calendar);
  phone
    .save_calendar_entry(&later, EditScope::Series, &event("Run", "18:00", "19:00"))
    .unwrap();
  assert_eq!(phone.flush_calendar_outbox().await.unwrap(), 0);
  assert_eq!(server.calendar(calendar).unwrap().object_count, 1);
  assert_eq!(
    week(&phone_backend)
      .occurrences
      .iter()
      .find(|occurrence| occurrence.title == "Run")
      .unwrap()
      .write_state,
    WriteState::NeedsConfirmation
  );
  phone.confirm_calendar_readable(calendar).unwrap();
  assert_eq!(phone.flush_calendar_outbox().await.unwrap(), 1);
  assert_eq!(payload_forms(&alice, calendar).await, vec![true, true]);
}

#[tokio::test]
async fn a_removed_members_late_write_is_refused() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let mut carol = Peer::enroll(&server, "Carol").await;
  let (alice_id, bob_id, carol_id) = (
    alice.client.user_id(),
    bob.client.user_id(),
    carol.client.user_id(),
  );
  alice
    .client
    .publish_roster(&[
      (alice_id, RosterRole::Owner),
      (bob_id, RosterRole::Admin),
      (carol_id, RosterRole::Admin),
    ])
    .await
    .unwrap();
  server.set_admin(alice_id);
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  let space = alice.space().await;
  let calendar = alice
    .client
    .create_team_calendar(space, "Team", None)
    .await
    .unwrap();
  for peer in [&mut bob, &mut carol] {
    peer.client.full_sync().await.unwrap();
  }
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  let first = new_entry(calendar);
  alice
    .client
    .save_calendar_entry(&first, EditScope::Series, &event("Planning", "09:00", "10:00"))
    .unwrap();
  assert_eq!(alice.client.flush_calendar_outbox().await.unwrap(), 1);
  for peer in [&mut bob, &mut carol] {
    peer.client.sync_calendars(true).await.unwrap();
    assert_eq!(
      week(&backend(peer)).occurrences.len(),
      1,
      "members read the team's entry"
    );
  }

  // Bob is taken out of the group. His device hasn't seen it (it reads no commits here), still
  // holds the old key and writes after an entry sealed under the new one.
  alice
    .client
    .remove_from_space_members_group(space, bob_id)
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut carol]).await;
  let second = new_entry(calendar);
  alice
    .client
    .save_calendar_entry(&second, EditScope::Series, &event("Review", "11:00", "12:00"))
    .unwrap();
  assert_eq!(alice.client.flush_calendar_outbox().await.unwrap(), 1);
  bob.client.sync_calendars(true).await.unwrap();
  let late = new_entry(calendar);
  bob
    .client
    .save_calendar_entry(&late, EditScope::Series, &event("Sneaky", "13:00", "14:00"))
    .unwrap();
  assert_eq!(
    bob.client.flush_calendar_outbox().await.unwrap(),
    1,
    "the server takes it"
  );

  // Carol saw the removal commit: the late write is refused, the others are shown as verified.
  carol.client.sync_calendars(true).await.unwrap();
  let shown: Vec<(String, AuthorMark)> = week(&backend(&carol))
    .occurrences
    .into_iter()
    .map(|occurrence| (occurrence.title, occurrence.author))
    .collect();
  assert_eq!(
    shown,
    vec![
      ("Planning".to_owned(), AuthorMark::Verified),
      ("Review".to_owned(), AuthorMark::Verified)
    ]
  );
  // The remover's own device counts its own removal commit too: refused there as well, not only
  // marked as suspicious.
  alice.client.sync_calendars(true).await.unwrap();
  let shown_to_remover: Vec<(String, AuthorMark)> = week(&backend(&alice))
    .occurrences
    .into_iter()
    .map(|occurrence| (occurrence.title, occurrence.author))
    .collect();
  assert_eq!(shown_to_remover, shown);
}

#[tokio::test]
async fn reminders_move_their_mark_and_a_dismissal_withdraws_them() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let ui = backend(&alice);
  let before = ui.calendar_reminders_mark();
  let entry = new_entry(calendar);
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &event("Call", "09:00", "09:30"))
    .unwrap();
  assert!(ui.calendar_reminders_mark() > before);
  let now = ms("2027-01-20T07:00:00Z");
  let reminders = ui.next_calendar_reminders(now, None, Some("UTC"), 10);
  assert_eq!(reminders.len(), 1);
  assert_eq!(reminders[0].fire_at_ms, ms("2027-01-20T08:50:00Z"));
  assert_eq!(reminders[0].title, "Call");
  assert_eq!(reminders[0].kind, EntryKindView::Event);

  let mark = ui.calendar_reminders_mark();
  alice
    .client
    .record_reminder_action(
      &entry,
      reminders[0].occurrence_starts_at_ms,
      ReminderAction::Dismiss,
    )
    .unwrap();
  assert!(ui.calendar_reminders_mark() > mark);
  assert!(ui.next_calendar_reminders(now, None, Some("UTC"), 10).is_empty());
}

/// The user's default calendar after a first sync.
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

/// A second device of `owner`, with the key bag (and the calendar rings in it) read.
async fn linked(owner: &mut Peer) -> (TestClient, Arc<MemoryStore>) {
  let (mut phone, store) = common::link_device_with_store(owner, common::settings(), common::clock()).await;
  phone.sync_account_data().await.unwrap();
  (phone, store)
}

fn backend(peer: &Peer) -> CoreChatBackend<Arc<MemoryStore>> {
  CoreChatBackend::new(peer.store.clone(), peer.client.user_id(), common::clock())
}

fn new_entry(calendar: CalendarId) -> EntryRef {
  EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  }
}

fn event(title: &str, start: &str, end: &str) -> EntryDraft {
  EntryDraft {
    kind: EntryKindView::Event,
    title: title.into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: format!("{DAY}T{start}"),
      end: format!("{DAY}T{end}"),
      maybe_zone: Some("UTC".into()),
    }),
    maybe_due: None,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as: ShowAsView::Busy,
    reminder_minutes: vec![10],
    maybe_rule: None,
  }
}

/// The week of [`DAY`], as an agenda.
fn week(backend: &CoreChatBackend<Arc<MemoryStore>>) -> CalendarRange {
  backend.calendar_range(&RangeQuery {
    from_ms: ms("2027-01-18T00:00:00Z"),
    to_ms: ms("2027-01-25T00:00:00Z"),
    maybe_zone: Some("UTC".into()),
    layout: RangeLayout::Agenda,
    calendars: Vec::new(),
  })
}

/// Whether each live object on the server is plaintext.
async fn payload_forms(peer: &Peer, calendar: CalendarId) -> Vec<bool> {
  peer
    .api
    .list_calendar_objects(calendar, &ListCalendarObjectsQuery::default())
    .await
    .unwrap()
    .objects
    .into_iter()
    .map(|object| matches!(object.maybe_payload, Some(CalendarPayload::Plain { .. })))
    .collect()
}

fn ms(text: &str) -> i64 {
  text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}
