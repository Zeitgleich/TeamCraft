//! Free/busy on the devices (docs/calendar.md §6.3): the user's calendars published as title-less
//! busy records when entries are created, changed and deleted, nothing sent again while nothing
//! changed, calendars left out and entries shown as free not published, nothing while the signed
//! policy has it off, and "Find a time" through the UI adapter. Against the fake server, on the
//! fixed test clock (2027-01-15).
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::busy::{FreeBusyLookup, FreeBusyState};
use teamcraft_client_api::calendar::colleagues::{
  ColleagueChange, ColleaguesNotice, ColleaguesQuery, of_backend as colleague_calendars,
};
use teamcraft_client_api::calendar::view::{
  DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, ShowAsView,
};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{BusyKind, CalendarEventId, CalendarFreeBusyPolicy, CalendarId, WorkspacePolicy};

use crate::common::{self, Peer};

/// 2027-02-01T00:00:00Z, 2027-02-08T00:00:00Z and 2027-02-03T09:00:00Z.
const FEB_1_MS: i64 = 1_801_440_000_000;
const FEB_8_MS: i64 = 1_802_044_800_000;
const FEB_3_NINE_MS: i64 = 1_801_645_200_000;

mod publishing {
  use super::*;

  #[tokio::test]
  async fn created_changed_and_deleted_entries_are_published_once_each() {
    let server = FakeServer::new();
    let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
    let calendar = default_calendar(&mut alice).await;
    let entry = save(
      &mut alice,
      calendar,
      None,
      "Dentist",
      "2027-02-03",
      ShowAsView::Busy,
    )
    .await;

    alice.client.publish_busy_records(true).await.unwrap();
    let published = server.busy_records(alice.client.user_id());
    assert_eq!(published.len(), 1, "one source for the one calendar");
    let records = published.values().next().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].start, "2027-02-03T09:00:00");
    assert_eq!(records[0].zone, "UTC");
    assert_eq!(records[0].duration_secs, 3600);
    assert_eq!(records[0].kind, BusyKind::Busy);
    // The source isn't the calendar's ID, and nothing carries the title.
    let source = published.keys().next().unwrap().as_str().to_owned();
    assert_ne!(source, calendar.to_string());
    assert!(!serde_json::to_string(&published).unwrap().contains("Dentist"));

    let puts = server.busy_puts(alice.client.user_id());
    alice.client.publish_busy_records(false).await.unwrap();
    assert_eq!(
      server.busy_puts(alice.client.user_id()),
      puts,
      "nothing changed, nothing sent"
    );

    save(
      &mut alice,
      calendar,
      Some(entry),
      "Dentist",
      "2027-02-04",
      ShowAsView::Tentative,
    )
    .await;
    alice.client.publish_busy_records(false).await.unwrap();
    let records = server
      .busy_records(alice.client.user_id())
      .remove(&key(&source))
      .unwrap();
    assert_eq!(records[0].start, "2027-02-04T09:00:00");
    assert_eq!(records[0].kind, BusyKind::Tentative);

    alice
      .client
      .delete_calendar_entry(&entry_ref(calendar, entry), EditScope::Series)
      .unwrap();
    alice.client.flush_calendar_outbox().await.unwrap();
    alice.client.publish_busy_records(false).await.unwrap();
    assert!(server.busy_records(alice.client.user_id()).is_empty());
  }

  #[tokio::test]
  async fn a_calendar_left_out_is_withdrawn_and_shown_as_free_stays_unpublished() {
    let server = FakeServer::new();
    let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
    let calendar = default_calendar(&mut alice).await;
    save(
      &mut alice,
      calendar,
      None,
      "Lunch",
      "2027-02-03",
      ShowAsView::Free,
    )
    .await;
    alice.client.publish_busy_records(true).await.unwrap();
    assert!(
      server.busy_records(alice.client.user_id()).is_empty(),
      "shown as free"
    );

    save(
      &mut alice,
      calendar,
      None,
      "Review",
      "2027-02-05",
      ShowAsView::Busy,
    )
    .await;
    alice.client.publish_busy_records(false).await.unwrap();
    assert_eq!(server.busy_records(alice.client.user_id()).len(), 1);

    let mut settings = common::backend_of(&alice).personal_calendar_settings();
    settings
      .calendars
      .entry(calendar)
      .or_default()
      .is_free_busy_excluded = true;
    alice.client.set_calendar_settings(&settings).unwrap();
    alice.client.publish_busy_records(false).await.unwrap();
    assert!(
      server.busy_records(alice.client.user_id()).is_empty(),
      "the private calendar went"
    );
  }

  #[tokio::test]
  async fn with_the_policy_off_nothing_is_published() {
    let server = FakeServer::new();
    let policy = WorkspacePolicy {
      calendar_free_busy: CalendarFreeBusyPolicy::Off,
      ..WorkspacePolicy::default()
    };
    let mut alice = owner_with_policy(&server, policy).await;
    let calendar = default_calendar(&mut alice).await;
    save(
      &mut alice,
      calendar,
      None,
      "Dentist",
      "2027-02-03",
      ShowAsView::Busy,
    )
    .await;
    alice.client.publish_busy_records(true).await.unwrap();
    assert!(server.busy_records(alice.client.user_id()).is_empty());
    assert_eq!(server.busy_puts(alice.client.user_id()), 0);
  }

  #[tokio::test]
  async fn a_source_no_calendar_maps_to_is_dropped_on_a_full_round() {
    let server = FakeServer::new();
    let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
    let calendar = default_calendar(&mut alice).await;
    save(
      &mut alice,
      calendar,
      None,
      "Dentist",
      "2027-02-03",
      ShowAsView::Busy,
    )
    .await;
    alice.client.publish_busy_records(true).await.unwrap();
    // Another device of Alice's (or an old key) left a set behind.
    let records = server
      .busy_records(alice.client.user_id())
      .into_values()
      .next()
      .unwrap();
    server.put_busy_records_of(alice.client.user_id(), key("stray-source"), records);
    assert_eq!(server.busy_records(alice.client.user_id()).len(), 2);

    alice.client.publish_busy_records(true).await.unwrap();
    let published = server.busy_records(alice.client.user_id());
    assert_eq!(published.len(), 1);
    assert!(!published.contains_key(&key("stray-source")));
  }
}

mod find_a_time {
  use super::*;

  #[tokio::test]
  async fn the_ui_asks_the_server_once_and_reads_the_answer() {
    let server = FakeServer::new();
    let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
    let calendar = default_calendar(&mut alice).await;
    save(
      &mut alice,
      calendar,
      None,
      "Dentist",
      "2027-02-03",
      ShowAsView::Busy,
    )
    .await;
    alice.client.publish_busy_records(true).await.unwrap();

    let backend = common::backend_of(&alice);
    let lookup = FreeBusyLookup {
      users: vec![alice.client.user_id()],
      from_ms: FEB_1_MS,
      to_ms: FEB_8_MS,
    };
    assert_eq!(backend.free_busy(&lookup).state, FreeBusyState::Loading);
    assert_eq!(
      backend.free_busy(&lookup).state,
      FreeBusyState::Loading,
      "still out"
    );
    let mark = backend.calendar_mark();
    common::run_commands(&mut alice, &backend).await;
    assert!(backend.calendar_mark() > mark, "the answer moves the mark");

    let view = backend.free_busy(&lookup);
    assert_eq!(view.state, FreeBusyState::Ready);
    assert_eq!(view.users.len(), 1);
    assert_eq!(view.users[0].periods.len(), 1);
    assert_eq!(view.users[0].periods[0].starts_at.0, FEB_3_NINE_MS);
    assert!(backend.drain_commands().is_empty(), "asked once");
  }
}

mod colleagues {
  use super::*;

  #[tokio::test]
  async fn opened_calendars_show_blocks_next_to_a_find_a_time_answer() {
    let server = FakeServer::new();
    let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
    let calendar = default_calendar(&mut alice).await;
    save(
      &mut alice,
      calendar,
      None,
      "Dentist",
      "2027-02-03",
      ShowAsView::Busy,
    )
    .await;
    alice.client.publish_busy_records(true).await.unwrap();
    let me = alice.client.user_id();
    let settings = teamcraft_core::calendar_store::settings(&alice.client.account_data())
      .with_colleague(me, ColleagueChange::Open);
    alice.client.set_calendar_settings(&settings).unwrap();

    let backend = common::backend_of(&alice);
    let query = ColleaguesQuery {
      from_ms: FEB_1_MS,
      to_ms: FEB_8_MS,
      maybe_zone: None,
    };
    // "Find a time" asks a different question at the same time: both answers are kept.
    let day = FreeBusyLookup {
      users: vec![me],
      from_ms: FEB_1_MS,
      to_ms: FEB_1_MS + 86_400_000,
    };
    assert!(colleague_calendars(&backend, &query).is_loading);
    assert_eq!(backend.free_busy(&day).state, FreeBusyState::Loading);
    common::run_commands(&mut alice, &backend).await;

    let laid_out = colleague_calendars(&backend, &query);
    assert!(!laid_out.is_loading);
    assert_eq!(laid_out.maybe_notice, None);
    assert_eq!(laid_out.people.len(), 1);
    let wednesday = &laid_out.people[0].days[2];
    assert_eq!(wednesday.day, "2027-02-03");
    assert_eq!(wednesday.blocks.len(), 1);
    assert_eq!(wednesday.blocks[0].kind, BusyKind::Busy);
    assert_eq!(laid_out.overlay[2].blocks.len(), 1);
    assert_eq!(backend.free_busy(&day).state, FreeBusyState::Ready);
    assert!(
      backend.drain_commands().is_empty(),
      "neither answer pushed the other out"
    );
  }

  #[tokio::test]
  async fn with_the_policy_off_the_views_say_so() {
    let server = FakeServer::new();
    let policy = WorkspacePolicy {
      calendar_free_busy: CalendarFreeBusyPolicy::Off,
      ..WorkspacePolicy::default()
    };
    let mut alice = owner_with_policy(&server, policy).await;
    let me = alice.client.user_id();
    let settings = teamcraft_core::calendar_store::settings(&alice.client.account_data())
      .with_colleague(me, ColleagueChange::Open);
    alice.client.set_calendar_settings(&settings).unwrap();
    let backend = common::backend_of(&alice);
    let query = ColleaguesQuery {
      from_ms: FEB_1_MS,
      to_ms: FEB_8_MS,
      maybe_zone: None,
    };
    assert_eq!(
      colleague_calendars(&backend, &query).maybe_notice,
      Some(ColleaguesNotice::BusyTimesOff)
    );
  }
}

/// Alice, the workspace's owner, with `policy` signed.
async fn owner_with_policy(server: &FakeServer, policy: WorkspacePolicy) -> Peer {
  let mut alice = Peer::enroll(server, "Alice").await;
  let alice_id = alice.client.user_id();
  alice
    .client
    .publish_roster(&[(alice_id, RosterRole::Owner)])
    .await
    .unwrap();
  alice.client.publish_policy(policy).await.unwrap();
  alice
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

/// An hour's event at 09:00 UTC on `day`, saved and sent; a new one unless `maybe_event` names it.
async fn save(
  peer: &mut Peer,
  calendar: CalendarId,
  maybe_event: Option<CalendarEventId>,
  title: &str,
  day: &str,
  show_as: ShowAsView,
) -> CalendarEventId {
  let event = maybe_event.unwrap_or_else(CalendarEventId::random);
  let draft = EntryDraft {
    kind: EntryKindView::Event,
    title: title.into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: format!("{day}T09:00"),
      end: format!("{day}T10:00"),
      maybe_zone: Some("UTC".into()),
    }),
    maybe_due: None,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as,
    reminders: Vec::new(),
    maybe_rule: None,
    maybe_meeting: None,
  };
  peer
    .client
    .save_calendar_entry(&entry_ref(calendar, event), EditScope::Series, &draft)
    .unwrap();
  peer.client.flush_calendar_outbox().await.unwrap();
  event
}

fn entry_ref(calendar: CalendarId, event: CalendarEventId) -> EntryRef {
  EntryRef {
    calendar_id: calendar,
    event_id: event,
    maybe_recurrence_key: None,
  }
}

fn key(source: &str) -> teamcraft_proto::BusySourceKey {
  teamcraft_proto::BusySourceKey::parse(source).unwrap()
}
