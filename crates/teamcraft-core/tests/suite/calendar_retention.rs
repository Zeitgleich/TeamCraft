//! Calendar retention on the devices (docs/calendar.md §9.2): the signed `calendar_retention` lets
//! the owner's device delete entries that ended long enough ago, with signed tombstones through the
//! outbox, once a day; a legal hold on the owner keeps them. Against the fake server, on the fixed
//! test clock (2027-01-15).
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use teamcraft_client_api::calendar::view::{
  DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, ShowAsView,
};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{
  CalendarEventId, CalendarId, CalendarRetentionPolicy, ComplianceArchivePolicy, PersonHoldScope,
  PersonLegalHold, UnixMillis, WorkspacePolicy,
};

use crate::common::Peer;

#[tokio::test]
async fn entries_that_ended_before_the_retention_go_once_a_day() {
  let server = FakeServer::new();
  let mut alice = owner_with_policy(&server, retention(1)).await;
  let calendar = default_calendar(&mut alice).await;
  // Ended in November: more than a month before the clock's day. Last week's stays.
  save(&mut alice, calendar, "Old visit", "2026-11-02").await;
  save(&mut alice, calendar, "Recent visit", "2027-01-10").await;
  assert_eq!(server.calendar(calendar).unwrap().object_count, 2);

  assert_eq!(alice.client.prune_expired_calendar_entries().unwrap(), 1);
  alice.client.flush_calendar_outbox().await.unwrap();
  assert_eq!(
    server.calendar(calendar).unwrap().object_count,
    1,
    "the old one went"
  );
  assert_eq!(
    alice.client.prune_expired_calendar_entries().unwrap(),
    0,
    "not again the same day"
  );
}

#[tokio::test]
async fn without_a_retention_nothing_goes() {
  let server = FakeServer::new();
  let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
  let calendar = default_calendar(&mut alice).await;
  save(&mut alice, calendar, "Old visit", "2025-02-02").await;

  assert_eq!(alice.client.prune_expired_calendar_entries().unwrap(), 0);
  assert_eq!(server.calendar(calendar).unwrap().object_count, 1);
}

#[tokio::test]
async fn a_legal_hold_on_the_owner_keeps_the_personal_calendar() {
  let server = FakeServer::new();
  let alice_policy = |user| WorkspacePolicy {
    compliance_archive: ComplianceArchivePolicy {
      person_holds: vec![PersonLegalHold {
        user_id: user,
        scope: PersonHoldScope::All,
        reference: "Case 1".into(),
        placed_at: UnixMillis(1),
      }],
      ..WorkspacePolicy::default().compliance_archive
    },
    ..retention(1)
  };
  let mut alice = Peer::enroll(&server, "Alice").await;
  let alice_id = alice.client.user_id();
  alice
    .client
    .publish_roster(&[(alice_id, RosterRole::Owner)])
    .await
    .unwrap();
  alice.client.publish_policy(alice_policy(alice_id)).await.unwrap();
  let calendar = default_calendar(&mut alice).await;
  save(&mut alice, calendar, "Old visit", "2026-11-02").await;

  assert_eq!(alice.client.prune_expired_calendar_entries().unwrap(), 0);
  assert_eq!(server.calendar(calendar).unwrap().object_count, 1);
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

fn retention(months: u32) -> WorkspacePolicy {
  WorkspacePolicy {
    calendar_retention: CalendarRetentionPolicy {
      maybe_months: Some(months),
    },
    ..WorkspacePolicy::default()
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

/// An hour's event on `day`, saved and sent.
async fn save(peer: &mut Peer, calendar: CalendarId, title: &str, day: &str) {
  let entry = EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  };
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
    show_as: ShowAsView::Busy,
    reminder_minutes: Vec::new(),
    maybe_rule: None,
    maybe_meeting: None,
  };
  peer
    .client
    .save_calendar_entry(&entry, EditScope::Series, &draft)
    .unwrap();
  peer.client.flush_calendar_outbox().await.unwrap();
}
