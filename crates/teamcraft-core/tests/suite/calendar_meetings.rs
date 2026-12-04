//! Meetings in the calendar (docs/calendar.md §6.1, §6.2): invitations from the meeting list,
//! answering them, entries linked to a meeting (no meeting twice, none lost when the entry isn't
//! saved yet), and space-wide meetings whose organizer the device can't believe. Against the fake
//! server, on the fixed test clock.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::calendar::settings::CalendarLook;
use teamcraft_client_api::calendar::view::{
  CalendarRange, DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, MeetingAnswer, RangeLayout,
  RangeQuery, ShowAsView,
};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::store::MemoryStore;
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_proto::{
  CalendarEventId, CalendarId, ConversationId, Id as _, MeetingAttendeeResponse, MeetingId, MeetingKind,
  MeetingResponse, MeetingStatus, RsvpStatus, Snowflake, SpaceId, UnixMillis, UserId,
};

use crate::common::{self, Peer};

#[tokio::test]
async fn an_invitation_shows_until_answered_and_accepting_keeps_it() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let me = alice.client.user_id();
  let meeting = meeting(7, id(900), Some(me));
  server.set_listed_meetings(vec![meeting.clone()]);
  alice.client.sync_calendar_meetings().await.unwrap();

  let shown = week(&alice).occurrences;
  assert_eq!(shown.len(), 1);
  let invitation = shown[0].maybe_invitation.clone().unwrap();
  assert_eq!(invitation.answer, MeetingAnswer::NeedsAction);
  assert_eq!(shown[0].maybe_meeting_id, Some(meeting.id));
  assert_eq!(shown[0].entry.calendar_id, calendar);
  assert_eq!(shown[0].show_as, ShowAsView::Tentative);

  alice
    .client
    .answer_meeting(meeting.id, MeetingAnswer::Accepted)
    .await
    .unwrap();
  assert_eq!(server.meeting_answers(), vec![(meeting.id, RsvpStatus::Accepted)]);
  let kept = week(&alice).occurrences;
  assert_eq!(kept.len(), 1, "the kept entry, not the invitation besides it");
  assert!(kept[0].maybe_invitation.is_none());
  assert_eq!(kept[0].maybe_meeting_id, Some(meeting.id));
  assert_eq!(kept[0].title, "Planning");
  // Accepting again (another device, a retry) keeps it once.
  alice
    .client
    .answer_meeting(meeting.id, MeetingAnswer::Accepted)
    .await
    .unwrap();
  assert_eq!(week(&alice).occurrences.len(), 1);
  alice.client.flush_calendar_outbox().await.unwrap();

  // The meeting record goes (cancelled and hidden): the entry stays in the calendar.
  server.set_listed_meetings(Vec::new());
  alice.client.sync_calendar_meetings().await.unwrap();
  assert_eq!(week(&alice).occurrences.len(), 1);

  // Declining takes the entry away again.
  server.set_listed_meetings(vec![meeting.clone()]);
  alice.client.sync_calendar_meetings().await.unwrap();
  alice
    .client
    .answer_meeting(meeting.id, MeetingAnswer::Declined)
    .await
    .unwrap();
  let declined = week(&alice).occurrences;
  assert_eq!(declined.len(), 1);
  assert_eq!(
    declined[0]
      .maybe_invitation
      .as_ref()
      .map(|invitation| invitation.answer),
    Some(MeetingAnswer::Declined)
  );
}

#[tokio::test]
async fn a_meeting_saved_from_the_editor_shows_once_and_never_goes_missing() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let me = alice.client.user_id();
  // The meeting record was made; the app stopped before it saved the entry.
  let meeting = meeting(8, me, None);
  server.set_listed_meetings(vec![meeting.clone()]);
  alice.client.sync_calendar_meetings().await.unwrap();
  let shown = week(&alice).occurrences;
  assert_eq!(shown.len(), 1, "the meeting still shows, from the list");
  assert!(shown[0].maybe_invitation.as_ref().unwrap().is_organizer);

  // The editor saves the entry linked to it (again after a retry: the same entry ID).
  let entry = EntryRef {
    calendar_id: calendar,
    event_id: CalendarEventId::random(),
    maybe_recurrence_key: None,
  };
  let mut draft = event("Planning, with agenda");
  draft.maybe_meeting = Some(meeting.id);
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &draft)
    .unwrap();
  alice
    .client
    .save_calendar_entry(&entry, EditScope::Series, &draft)
    .unwrap();
  let linked = week(&alice).occurrences;
  assert_eq!(linked.len(), 1, "the entry, and the meeting not besides it");
  assert_eq!(linked[0].title, "Planning, with agenda");
  assert_eq!(linked[0].maybe_meeting_id, Some(meeting.id));
  assert!(linked[0].has_meeting);
  let details = backend(&alice).calendar_entry(&entry).unwrap();
  assert_eq!(
    details.draft.maybe_meeting,
    Some(meeting.id),
    "edits keep the link"
  );
}

#[tokio::test]
async fn an_invitation_follows_the_default_calendars_colour_and_visibility_at_once() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let calendar = default_calendar(&mut alice).await;
  let me = alice.client.user_id();
  server.set_listed_meetings(vec![meeting(7, id(900), Some(me))]);
  alice.client.sync_calendar_meetings().await.unwrap();
  assert_eq!(week(&alice).occurrences[0].maybe_color, None);

  // The user's look of the calendar colours the meeting like the entries of the calendar.
  let mut settings = backend(&alice).personal_calendar_settings();
  settings.calendars.insert(
    calendar,
    CalendarLook {
      maybe_color: Some("#aa3366".into()),
      ..CalendarLook::default()
    },
  );
  alice.client.set_calendar_settings(&settings).unwrap();
  assert_eq!(
    week(&alice).occurrences[0].maybe_color.as_deref(),
    Some("#aa3366")
  );

  // Hiding the calendar hides them, unless the query names the calendar.
  settings.calendars.insert(
    calendar,
    CalendarLook {
      is_hidden: true,
      ..CalendarLook::default()
    },
  );
  let mark = backend(&alice).calendar_mark();
  alice.client.set_calendar_settings(&settings).unwrap();
  assert!(
    backend(&alice).calendar_mark() > mark,
    "hiding moves the mark too"
  );
  assert!(week(&alice).occurrences.is_empty());
  let named = backend(&alice).calendar_range(&RangeQuery {
    from_ms: ms("2027-01-18T00:00:00Z"),
    to_ms: ms("2027-01-25T00:00:00Z"),
    maybe_zone: Some("UTC".into()),
    maybe_language: None,
    layout: RangeLayout::Agenda,
    calendars: vec![calendar],
  });
  assert_eq!(named.occurrences.len(), 1);
}

#[tokio::test]
async fn a_space_wide_meeting_of_an_organizer_the_roster_doesnt_vouch_for_stays_out() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  default_calendar(&mut alice).await;
  let me = alice.client.user_id();
  let mut stranger = meeting(9, id(901), Some(me));
  stranger.maybe_invited_space = Some(SpaceId::from_snowflake(Snowflake::new(55).unwrap()));
  let named = meeting(10, id(902), Some(me));
  server.set_listed_meetings(vec![stranger, named.clone()]);
  alice.client.sync_calendar_meetings().await.unwrap();
  let shown = week(&alice).occurrences;
  assert_eq!(shown.len(), 1);
  assert_eq!(shown[0].maybe_meeting_id, Some(named.id));
}

/// A meeting on the test week's Wednesday, 10:00 to 11:00 UTC, by `organizer`, inviting `invitee`.
fn meeting(raw: i64, organizer: UserId, maybe_invitee: Option<UserId>) -> MeetingResponse {
  let starts_at = ms("2027-01-20T10:00:00Z");
  MeetingResponse {
    id: MeetingId::from_snowflake(Snowflake::new(raw).unwrap()),
    title: "Planning".into(),
    maybe_description: None,
    starts_at: UnixMillis(starts_at),
    ends_at: UnixMillis(starts_at + 3_600_000),
    kind: MeetingKind::Scheduled,
    status: MeetingStatus::Scheduled,
    has_lobby: true,
    organizer_user_id: organizer,
    conversation_id: ConversationId::from_snowflake(Snowflake::new(raw + 1_000).unwrap()),
    maybe_space: None,
    join_url: "https://chat.example.com/meeting/x".into(),
    maybe_recurrence: None,
    is_occurrence_cancelled: false,
    is_occurrence_holiday: false,
    can_host_lobby: false,
    co_host_user_ids: Vec::new(),
    maybe_invited_space: None,
    maybe_space_answers: None,
    maybe_occurrence_of: None,
    attendees: maybe_invitee
      .map(|user| MeetingAttendeeResponse {
        maybe_user_id: Some(user),
        maybe_email: None,
        maybe_name: None,
        rsvp: RsvpStatus::NeedsAction,
        is_sent_by_organizer: false,
      })
      .into_iter()
      .collect(),
    undelivered_invitations: Vec::new(),
  }
}

fn id(raw: i64) -> UserId {
  UserId::from_snowflake(Snowflake::new(raw).unwrap())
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

fn backend(peer: &Peer) -> CoreChatBackend<Arc<MemoryStore>> {
  CoreChatBackend::new(peer.store.clone(), peer.client.user_id(), common::clock())
}

fn event(title: &str) -> EntryDraft {
  EntryDraft {
    kind: EntryKindView::Event,
    title: title.into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: "2027-01-20T10:00".into(),
      end: "2027-01-20T11:00".into(),
      maybe_zone: Some("UTC".into()),
    }),
    maybe_due: None,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as: ShowAsView::Busy,
    reminders: Vec::new(),
    maybe_rule: None,
    maybe_meeting: None,
  }
}

fn week(peer: &Peer) -> CalendarRange {
  backend(peer).calendar_range(&RangeQuery {
    from_ms: ms("2027-01-18T00:00:00Z"),
    to_ms: ms("2027-01-25T00:00:00Z"),
    maybe_zone: Some("UTC".into()),
    maybe_language: None,
    layout: RangeLayout::Agenda,
    calendars: Vec::new(),
  })
}

fn ms(text: &str) -> i64 {
  text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}
