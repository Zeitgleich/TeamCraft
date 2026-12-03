//! "Tell me about new and changed events" (docs/calendar.md §8) and "waiting for access".
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::settings::CalendarLook;
use teamcraft_client_api::calendar::view::{
  DraftTiming, EditScope, EntryChange, EntryDraft, EntryKindView, EntryRef, ShowAsView,
};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{CalendarEventId, CalendarId};

use crate::common::{self, Peer, settle};

#[tokio::test]
async fn changes_by_others_notify_only_where_turned_on() {
  let (_server, mut alice, mut bob, mut carol, calendar) = team_of_three().await;
  // Carol isn't vouched for: she waits for access; Bob is in.
  carol.client.sync_calendars(true).await.unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(waiting(&carol, calendar), Some(true));
  assert_eq!(waiting(&bob, calendar), Some(false));

  let mut settings = ui(&bob).personal_calendar_settings();
  settings.calendars.insert(
    calendar,
    CalendarLook {
      notifies_changes: true,
      ..CalendarLook::default()
    },
  );
  bob.client.set_calendar_settings(&settings).unwrap();

  let entry = EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  };
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &draft("Planning"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  let notices = ui(&bob).calendar_change_notices();
  assert_eq!(notices.len(), 1);
  assert_eq!(
    (
      notices[0].title.as_str(),
      notices[0].change,
      notices[0].changed_by
    ),
    ("Planning", EntryChange::Created, alice.client.user_id())
  );

  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &draft("Planning moved"))
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  let notices = ui(&bob).calendar_change_notices();
  assert_eq!(notices.len(), 1, "one notice per entry");
  assert_eq!(notices[0].change, EntryChange::Changed);
  let bob_ui = ui(&bob);
  bob_ui.calendar_command(
    teamcraft_client_api::calendar::view::CalendarCommand::DismissChangeNotice { id: notices[0].id },
  );
  common::run_commands(&mut bob, &bob_ui).await;
  assert!(ui(&bob).calendar_change_notices().is_empty());

  // Alice didn't turn it on, and her own changes never notify her.
  assert!(ui(&alice).calendar_change_notices().is_empty());
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
}

/// Alice owns the workspace and made a team calendar, Bob is an admin on the roster (vouched),
/// Carol is on nobody's list.
async fn team_of_three() -> (FakeServer, Peer, Peer, Peer, CalendarId) {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let mut carol = Peer::enroll(&server, "Carol").await;
  let (alice_id, bob_id) = (alice.client.user_id(), bob.client.user_id());
  alice
    .client
    .publish_roster(&[(alice_id, RosterRole::Owner), (bob_id, RosterRole::Admin)])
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
  for peer in [&mut alice, &mut bob, &mut carol] {
    peer.client.sync_calendars(true).await.unwrap();
  }
  (server, alice, bob, carol, calendar)
}

fn ui(peer: &Peer) -> CoreChatBackend<std::sync::Arc<teamcraft_core::store::MemoryStore>> {
  CoreChatBackend::new(peer.store.clone(), peer.client.user_id(), common::clock())
}

fn waiting(peer: &Peer, calendar: CalendarId) -> Option<bool> {
  ui(peer)
    .calendars()
    .into_iter()
    .find(|view| view.id == calendar)
    .map(|view| view.is_waiting_for_access)
}

fn draft(title: &str) -> EntryDraft {
  EntryDraft {
    kind: EntryKindView::Event,
    title: title.into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: "2027-03-02T09:00".into(),
      end: "2027-03-02T10:00".into(),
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
