//! A personal calendar's protection switch on the user's other devices (docs/calendar.md §5.1):
//! applied by itself where the device knows the latest state, refused when older, asked once only
//! on a device restored from a backup alone.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::view::{
  CalendarView, DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, ProtectionView, ShowAsView,
};
use teamcraft_core::CoreError;
use teamcraft_core::api::ServerApi as _;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::ProtectionSwitchOutcome;
use teamcraft_core::store::MemoryStore;
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_proto::{CalendarEventId, CalendarId, CalendarPayload, ListCalendarObjectsQuery};

use crate::common::{self, Peer, TestClient};

/// The phone was linked before; Alice switches on her computer. The phone saw the earlier state,
/// verifies the newer switch of a listed device and applies it with a quiet line: no question,
/// and its writes go up readable at once.
#[tokio::test]
async fn an_existing_device_applies_a_newer_switch_by_itself() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(
    view(&phone, &phone_store, calendar).protection,
    ProtectionView::Encrypted
  );

  switch(&mut alice, calendar, true).await;
  phone.sync_calendars(true).await.unwrap();
  let shown = view(&phone, &phone_store, calendar);
  assert_eq!(shown.protection, ProtectionView::ServerReadable);
  let notice = shown.maybe_protection_notice.unwrap();
  assert!(notice.is_readable && notice.maybe_changed_by.is_none());

  phone
    .save_calendar_entry(&new_entry(calendar), EditScope::Series, &event("Run"))
    .unwrap();
  assert_eq!(
    phone.flush_calendar_outbox().await.unwrap(),
    1,
    "no question first"
  );
  assert_eq!(payload_forms(&alice, calendar).await, vec![true]);
}

/// The server serves the older "readable" switch again after the switch back: refused by the
/// counter on the user's devices, which stay encrypted.
#[tokio::test]
async fn an_older_switch_is_refused() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();
  switch(&mut alice, calendar, true).await;
  let readable = server.calendar(calendar).unwrap();
  phone.sync_calendars(true).await.unwrap();
  switch(&mut alice, calendar, false).await;
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(
    view(&phone, &phone_store, calendar).protection,
    ProtectionView::Encrypted
  );

  server.serve_calendar_protection(calendar, &readable);
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(
    view(&phone, &phone_store, calendar).protection,
    ProtectionView::Encrypted,
    "the older switch is refused"
  );
}

/// A device linked after the switch gets the latest state device to device (with the key bag of
/// the link): readable at once, no question, and an older switch the server serves is refused.
#[tokio::test]
async fn a_linked_device_carries_the_counters_over() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  switch(&mut alice, calendar, true).await;
  let readable = server.calendar(calendar).unwrap();
  switch(&mut alice, calendar, false).await;
  alice.client.full_sync().await.unwrap();

  // The server hides the switch back from the new device.
  server.serve_calendar_protection(calendar, &readable);
  let (mut phone, phone_store) = linked(&mut alice).await;
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(
    view(&phone, &phone_store, calendar).protection,
    ProtectionView::Encrypted,
    "the link carried the newer switch back"
  );
}

/// The counters come from the key bag inside the link transfer, before the new device ever reads
/// one from the server: a server that keeps serving the older bag (with the lower counter) and the
/// older "readable" record gets the bag refused, and the phone stays encrypted.
#[tokio::test]
async fn a_linked_device_refuses_an_older_key_bag_from_the_server() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  switch(&mut alice, calendar, true).await;
  alice.client.full_sync().await.unwrap();
  let readable = server.calendar(calendar).unwrap();
  let older_bag = server.key_bag_of(alice.api.user_id()).unwrap();
  switch(&mut alice, calendar, false).await;
  alice.client.full_sync().await.unwrap();
  let floor = alice
    .client
    .account_data()
    .calendar_protection(&calendar.to_string())
    .cloned()
    .unwrap();
  assert!(!floor.is_readable && floor.counter > readable.protection_counter);

  // From before the link on, the server serves the older bag and the older switch.
  server.serve_key_bag(alice.api.user_id(), older_bag);
  server.serve_calendar_protection(calendar, &readable);
  let (mut phone, phone_store) =
    common::link_device_with_store(&mut alice, common::settings(), common::clock()).await;
  assert_eq!(
    phone.account_data().calendar_protection(&calendar.to_string()),
    Some(&floor),
    "the floor came with the transfer"
  );
  assert!(matches!(
    phone.sync_account_data().await,
    Err(CoreError::KeyBagRollback { .. })
  ));
  phone.sync_calendars(true).await.unwrap();
  assert_eq!(
    phone.account_data().calendar_protection(&calendar.to_string()),
    Some(&floor)
  );
  assert_eq!(
    view(&phone, &phone_store, calendar).protection,
    ProtectionView::Encrypted
  );

  phone
    .save_calendar_entry(&new_entry(calendar), EditScope::Series, &event("Ride"))
    .unwrap();
  // Whether the server takes the write against its older listing or not, it never gets plaintext.
  phone.flush_calendar_outbox().await.unwrap();
  assert!(
    !payload_forms(&alice, calendar).await.contains(&true),
    "nothing went up readable"
  );
}

/// A device restored from the backup alone, with no other device to tell it the latest state,
/// asks once when it first sees a calendar readable; nothing goes up readable before.
#[tokio::test]
async fn a_device_restored_alone_asks_once() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  switch(&mut alice, calendar, true).await;
  alice.client.full_sync().await.unwrap();

  let mut restored = Peer::enroll_as(alice.api.clone(), "Restored").await;
  restored.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    view(&restored.client, &restored.store, calendar).protection,
    ProtectionView::ServerReadableUnconfirmed
  );
  restored
    .client
    .save_calendar_entry(&new_entry(calendar), EditScope::Series, &event("Swim"))
    .unwrap();
  assert_eq!(
    restored.client.flush_calendar_outbox().await.unwrap(),
    0,
    "asked first"
  );
  restored.client.confirm_calendar_readable(calendar).unwrap();
  assert_eq!(restored.client.flush_calendar_outbox().await.unwrap(), 1);

  // Once is enough: the next switch is applied by itself there too.
  switch(&mut alice, calendar, false).await;
  switch(&mut alice, calendar, true).await;
  restored.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    view(&restored.client, &restored.store, calendar).protection,
    ProtectionView::ServerReadable
  );
}

async fn switch(peer: &mut Peer, calendar: CalendarId, is_readable: bool) {
  assert_eq!(
    peer
      .client
      .switch_calendar_protection(calendar, is_readable, None)
      .await
      .unwrap(),
    ProtectionSwitchOutcome::Switched
  );
  peer.client.flush_calendar_outbox().await.unwrap();
}

fn view(client: &TestClient, store: &Arc<MemoryStore>, calendar: CalendarId) -> CalendarView {
  CoreChatBackend::new(store.clone(), client.user_id(), common::clock())
    .calendars()
    .into_iter()
    .find(|view| view.id == calendar)
    .unwrap()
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

async fn linked(owner: &mut Peer) -> (TestClient, Arc<MemoryStore>) {
  let (mut phone, store) = common::link_device_with_store(owner, common::settings(), common::clock()).await;
  phone.sync_account_data().await.unwrap();
  (phone, store)
}

fn new_entry(calendar: CalendarId) -> EntryRef {
  EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  }
}

fn event(title: &str) -> EntryDraft {
  EntryDraft {
    kind: EntryKindView::Event,
    title: title.into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: "2027-01-20T07:00".into(),
      end: "2027-01-20T08:00".into(),
      maybe_zone: Some("UTC".into()),
    }),
    maybe_due: None,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as: ShowAsView::Busy,
    reminder_minutes: Vec::new(),
    maybe_rule: None,
    maybe_meeting: None,
  }
}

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
