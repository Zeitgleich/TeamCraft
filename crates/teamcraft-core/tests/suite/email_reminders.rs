//! E-mail reminders (docs/calendar.md §8.2): registered with the server when an entry gets one,
//! replaced when it changes, cancelled when the entry is deleted, nothing sent again while nothing
//! changed, a series registered for its next occurrences only, and nothing while the policy or the
//! server rule e-mail reminders out. App reminders never go to the server. Against the fake
//! server, on the fixed test clock (2027-01-15).
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::reminder_draft::{ReminderDraft, ReminderUnit, ReminderWhen};
use teamcraft_client_api::calendar::view::{
  DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, ShowAsView,
};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{
  CalendarEmailReminderPolicy, CalendarEventId, CalendarId, EmailReminderAvailability, ReminderChannel,
  WorkspacePolicy,
};

use crate::common::{self, Peer};

/// 2027-02-03T08:00:00Z: an hour before the test event.
const FEB_3_EIGHT_MS: i64 = 1_801_641_600_000;

#[tokio::test]
async fn an_entry_registers_changes_and_cancels_its_e_mail_reminders() {
  let server = FakeServer::new();
  let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
  let me = alice.client.user_id();
  let calendar = default_calendar(&mut alice).await;
  alice.client.refresh_email_reminder_availability().await.unwrap();
  let event = save(
    &mut alice,
    calendar,
    None,
    vec![email_before(1, ReminderUnit::Hours)],
    None,
  )
  .await;

  alice.client.sync_email_reminders().await.unwrap();
  let registered = server.email_reminders_of(me, calendar, event);
  assert_eq!(registered.len(), 1);
  assert_eq!(registered[0].fire_at.0, FEB_3_EIGHT_MS);
  assert_eq!(registered[0].content.title, "Review");
  assert_eq!(registered[0].content.time_zone, "UTC");

  let puts = server.email_reminder_puts(me);
  alice.client.sync_email_reminders().await.unwrap();
  assert_eq!(
    server.email_reminder_puts(me),
    puts,
    "nothing changed, nothing sent"
  );

  save(
    &mut alice,
    calendar,
    Some(event),
    vec![email_before(2, ReminderUnit::Hours), app_before(10)],
    None,
  )
  .await;
  alice.client.sync_email_reminders().await.unwrap();
  let registered = server.email_reminders_of(me, calendar, event);
  assert_eq!(registered.len(), 1, "the app reminder stays on the devices");
  assert_eq!(registered[0].fire_at.0, FEB_3_EIGHT_MS - 3_600_000);

  alice
    .client
    .delete_calendar_entry(&entry_ref(calendar, event), EditScope::Series)
    .unwrap();
  alice.client.flush_calendar_outbox().await.unwrap();
  alice.client.sync_email_reminders().await.unwrap();
  assert!(server.email_reminders_of(me, calendar, event).is_empty());
}

#[tokio::test]
async fn app_reminders_and_a_series_beyond_its_next_occurrences_stay_on_the_device() {
  let server = FakeServer::new();
  let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
  let me = alice.client.user_id();
  let calendar = default_calendar(&mut alice).await;
  alice.client.refresh_email_reminder_availability().await.unwrap();
  let only_app = save(&mut alice, calendar, None, vec![app_before(10)], None).await;
  let daily = save(
    &mut alice,
    calendar,
    None,
    vec![email_before(1, ReminderUnit::Hours)],
    Some("FREQ=DAILY"),
  )
  .await;
  alice.client.sync_email_reminders().await.unwrap();
  assert!(server.email_reminders_of(me, calendar, only_app).is_empty());
  let registered = server.email_reminders_of(me, calendar, daily);
  assert_eq!(
    registered.len(),
    teamcraft_proto::MAX_EMAIL_REMINDER_OCCURRENCES as usize,
    "the next occurrences only; the device registers more as the series goes on"
  );
}

#[tokio::test]
async fn with_the_policy_off_or_no_mail_server_nothing_is_registered() {
  let server = FakeServer::new();
  let policy = WorkspacePolicy {
    calendar_email_reminders: CalendarEmailReminderPolicy::Off,
    ..WorkspacePolicy::default()
  };
  let mut alice = owner_with_policy(&server, policy).await;
  let me = alice.client.user_id();
  let calendar = default_calendar(&mut alice).await;
  alice.client.refresh_email_reminder_availability().await.unwrap();
  let event = save(
    &mut alice,
    calendar,
    None,
    vec![email_before(1, ReminderUnit::Hours)],
    None,
  )
  .await;
  alice.client.sync_email_reminders().await.unwrap();
  assert!(server.email_reminders_of(me, calendar, event).is_empty());
  assert_eq!(server.email_reminder_puts(me), 0);
  let rules = common::backend_of(&alice).calendar_access_rules().reminders;
  assert!(!rules.allows_email, "the apps don't offer e-mail");

  let server = FakeServer::new();
  server.set_email_reminder_availability(EmailReminderAvailability::NoMailServer);
  let mut bob = owner_with_policy(&server, WorkspacePolicy::default()).await;
  let calendar = default_calendar(&mut bob).await;
  bob.client.refresh_email_reminder_availability().await.unwrap();
  let event = save(
    &mut bob,
    calendar,
    None,
    vec![email_before(1, ReminderUnit::Hours)],
    None,
  )
  .await;
  bob.client.sync_email_reminders().await.unwrap();
  assert!(
    server
      .email_reminders_of(bob.client.user_id(), calendar, event)
      .is_empty()
  );
  let rules = common::backend_of(&bob).calendar_access_rules().reminders;
  assert!(!rules.allows_email);
  assert_eq!(
    rules.maybe_email_unavailable,
    Some(EmailReminderAvailability::NoMailServer)
  );
}

#[tokio::test]
async fn a_server_that_stops_sending_mail_is_asked_again() {
  let server = FakeServer::new();
  let mut alice = owner_with_policy(&server, WorkspacePolicy::default()).await;
  let me = alice.client.user_id();
  let calendar = default_calendar(&mut alice).await;
  alice.client.refresh_email_reminder_availability().await.unwrap();
  server.set_email_reminder_availability(EmailReminderAvailability::PolicyOff);
  let event = save(
    &mut alice,
    calendar,
    None,
    vec![email_before(1, ReminderUnit::Hours)],
    None,
  )
  .await;
  alice.client.sync_email_reminders().await.unwrap();
  assert!(server.email_reminders_of(me, calendar, event).is_empty());
  assert_eq!(
    teamcraft_core::client::email_reminder_availability(&alice.store).unwrap(),
    Some(EmailReminderAvailability::PolicyOff)
  );
}

fn app_before(minutes: u32) -> ReminderDraft {
  ReminderDraft::app_before_minutes(minutes)
}

fn email_before(amount: u32, unit: ReminderUnit) -> ReminderDraft {
  ReminderDraft {
    channel: ReminderChannel::Email,
    when: ReminderWhen::Before { amount, unit },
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

/// "Review", 2027-02-03 09:00–10:00 UTC, saved and sent; a new one unless `maybe_event` names it.
async fn save(
  peer: &mut Peer,
  calendar: CalendarId,
  maybe_event: Option<CalendarEventId>,
  reminders: Vec<ReminderDraft>,
  maybe_rule: Option<&str>,
) -> CalendarEventId {
  let event = maybe_event.unwrap_or_else(CalendarEventId::random);
  let draft = EntryDraft {
    kind: EntryKindView::Event,
    title: "Review".into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: "2027-02-03T09:00".into(),
      end: "2027-02-03T10:00".into(),
      maybe_zone: Some("UTC".into()),
    }),
    maybe_due: None,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as: ShowAsView::Busy,
    reminders,
    maybe_rule: maybe_rule.map(str::to_owned),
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
