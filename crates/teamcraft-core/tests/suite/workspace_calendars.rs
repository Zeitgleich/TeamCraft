//! Whole-team calendars (docs/calendar.md §4.2a) and who edits an event (§4.2b, D6): the
//! workspace's members group joined by vouched members with full history (team calendars alike)
//! and left by someone made a guest, anchors only a workspace owner or admin signs, and the edit
//! rule "creator and admins".
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use teamcraft_client_api::calendar::view::{
  CalendarChanges, CalendarScope, ColorChange, DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef,
  ShowAsView,
};
use teamcraft_core::api::ServerApi as _;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::calendar_store::StoredCalendar;
use teamcraft_core::client::MembersScope;
use teamcraft_core::upkeep::Upkeep;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{CalendarEditRule, CalendarEventId, CalendarId, WorkspacePolicy};

use crate::common::{Peer, settle};

/// An owner creates "Vacation"; the admin on the roster joins the workspace's group with the whole
/// history and reads what was there before; the member the roster doesn't vouch for never joins.
#[tokio::test]
async fn vouched_members_join_the_whole_team_calendar_with_its_history() {
  let (_server, mut alice, mut bob, mut carol) = workspace_of_three().await;
  let calendar = whole_team(&mut alice, CalendarEditRule::Everyone).await;
  let event = write(&mut alice, calendar, "Summer break").await;

  join(&mut [&mut alice, &mut bob, &mut carol]).await;
  let group = alice
    .client
    .members_group(MembersScope::Workspace)
    .unwrap()
    .unwrap();
  assert!(bob.client.has_group(group).unwrap(), "the roster vouches for Bob");
  assert!(
    !carol.client.has_group(group).unwrap(),
    "nothing says Carol isn't a guest"
  );
  // The history share of the self-add brings the keys of what was written before.
  for _ in 0..2 {
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    bob.client.sync_calendars(true).await.unwrap();
  }
  let shown = teamcraft_core::calendar_store::calendars(&bob.store)
    .unwrap()
    .into_iter()
    .find(|stored| stored.server.id == calendar)
    .unwrap();
  assert!(!shown.is_waiting_for_access);
  assert_eq!(title_of(&bob, calendar, event), Some("Summer break".into()));
  let views = teamcraft_core::ui_backend::CoreChatBackend::new(
    bob.store.clone(),
    bob.client.user_id(),
    crate::common::clock(),
  );
  let view = teamcraft_client_api::backend::ChatBackend::calendars(&views)
    .into_iter()
    .find(|view| view.id == calendar)
    .unwrap();
  assert_eq!(view.scope, CalendarScope::Workspace);
}

/// Someone made a guest leaves the server's list of the workspace's group; a workspace owner's
/// device takes them out of the encryption group by itself, so they get no new key.
#[tokio::test]
async fn a_member_made_a_guest_leaves_the_workspace_group() {
  let (server, mut alice, mut bob, mut carol) = workspace_of_three().await;
  whole_team(&mut alice, CalendarEditRule::Everyone).await;
  join(&mut [&mut alice, &mut bob, &mut carol]).await;
  let group = alice
    .client
    .members_group(MembersScope::Workspace)
    .unwrap()
    .unwrap();
  let bob_id = bob.client.user_id();
  assert!(alice.client.group_users(group).unwrap().contains(&bob_id));

  // The server's trigger takes the new guest off the group's list, signing nothing.
  server.show_as_guest(bob_id);
  server.remove_member_as_admin(group, bob_id);
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  alice.client.full_sync().await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(
    !alice.client.group_users(group).unwrap().contains(&bob_id),
    "removed by the owner's device"
  );
}

/// Only a workspace owner or admin anchors a whole-team calendar: one the server lets a member the
/// roster doesn't list create is never shown, and neither is a guest let in by the server.
#[tokio::test]
async fn a_whole_team_calendar_a_non_admin_anchored_is_refused() {
  let (server, mut alice, mut bob, mut carol) = workspace_of_three().await;
  whole_team(&mut alice, CalendarEditRule::Everyone).await;
  join(&mut [&mut alice, &mut bob, &mut carol]).await;
  // A hostile server lets Carol create one; her device signs the anchor (and already refuses to
  // show what it signed itself).
  server.set_admin(carol.client.user_id());
  assert!(
    carol
      .client
      .create_group_calendar(
        MembersScope::Workspace,
        "Payroll",
        None,
        CalendarEditRule::Everyone,
      )
      .await
      .is_err()
  );
  let forged = carol
    .api
    .list_calendars()
    .await
    .unwrap()
    .calendars
    .into_iter()
    .find(|listed| {
      listed.maybe_anchor.is_some()
        && listed.kind == teamcraft_proto::CalendarKind::Workspace
        && listed.details == payroll()
    })
    .unwrap()
    .id;
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  alice.client.sync_calendars(true).await.unwrap();
  assert!(
    !teamcraft_core::calendar_store::calendars(&alice.store)
      .unwrap()
      .iter()
      .any(|stored| stored.server.id == forged),
    "an anchor by somebody who isn't a workspace owner or admin"
  );
}

/// "Only the creator and admins edit an event": an admin edits anybody's event; once Bob is no
/// admin his device neither offers nor makes an edit of Alice's event, and a modified client's edit
/// that gets out anyway is refused by Alice's device, which keeps her revision.
#[tokio::test]
async fn under_creator_and_admins_only_they_edit_an_event() {
  let (_server, mut alice, mut bob, mut carol) = workspace_of_three().await;
  let calendar = whole_team(&mut alice, CalendarEditRule::CreatorAndAdmins).await;
  join(&mut [&mut alice, &mut bob, &mut carol]).await;
  let event = write(&mut alice, calendar, "Inventory").await;
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(title_of(&bob, calendar, event), Some("Inventory".into()));
  // An admin edits anybody's event.
  edit(&mut bob, calendar, event, "Inventory (moved)").unwrap();
  bob.client.flush_calendar_outbox().await.unwrap();
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    title_of(&alice, calendar, event),
    Some("Inventory (moved)".into())
  );

  // Bob is no admin any more: his device offers no edit of Alice's event and refuses one.
  let alice_id = alice.client.user_id();
  alice
    .client
    .publish_roster(&[(alice_id, RosterRole::Owner)])
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  bob.client.full_sync().await.unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert!(edit(&mut bob, calendar, event, "Mine now").is_err());
  let details = teamcraft_core::calendar_store::entry_details(&bob.store, &entry_ref(calendar, event))
    .unwrap()
    .unwrap();
  assert!(!details.can_edit, "the screens offer no edit");

  // A modified client skips its own check: the members refuse the revision.
  let mut tampered = teamcraft_core::calendar_store::calendar(&bob.store, calendar)
    .unwrap()
    .unwrap();
  tampered.edit_rule = CalendarEditRule::Everyone;
  teamcraft_core::calendar_store::put_calendar(&bob.store, &tampered).unwrap();
  edit(&mut bob, calendar, event, "Mine now").unwrap();
  bob.client.flush_calendar_outbox().await.unwrap();
  alice.client.sync_calendars(true).await.unwrap();
  assert_eq!(
    title_of(&alice, calendar, event),
    Some("Inventory (moved)".into()),
    "the revision of somebody who is neither the creator nor an admin"
  );
}

/// The rule is the anchor's: changing it signs a new anchor version, and every member reads it from
/// there, not from the server's mirror.
#[tokio::test]
async fn the_edit_rule_changes_with_a_new_anchor() {
  let (server, mut alice, mut bob, mut carol) = workspace_of_three().await;
  let calendar = whole_team(&mut alice, CalendarEditRule::Everyone).await;
  join(&mut [&mut alice, &mut bob, &mut carol]).await;
  alice
    .client
    .change_calendar(
      calendar,
      &CalendarChanges {
        maybe_name: None,
        color: ColorChange::Keep,
        maybe_is_archived: None,
        maybe_edit_rule: Some(CalendarEditRule::CreatorAndAdmins),
      },
    )
    .await
    .unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(edit_rule_of(&bob, calendar), CalendarEditRule::CreatorAndAdmins);

  // The server flips its mirror back: nobody's device follows.
  server.set_calendar_edit_rule(calendar, CalendarEditRule::Everyone);
  bob.client.sync_calendars(true).await.unwrap();
  assert_eq!(edit_rule_of(&bob, calendar), CalendarEditRule::CreatorAndAdmins);
}

/// Alice owns the workspace, Bob is an admin on the signed roster, Carol is on nobody's list; the
/// server makes Alice an admin too.
async fn workspace_of_three() -> (FakeServer, Peer, Peer, Peer) {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let mut carol = Peer::enroll(&server, "Carol").await;
  let (alice_id, bob_id) = (alice.client.user_id(), bob.client.user_id());
  server.set_admin(alice_id);
  server.set_admin(bob_id);
  alice
    .client
    .publish_roster(&[(alice_id, RosterRole::Owner), (bob_id, RosterRole::Admin)])
    .await
    .unwrap();
  alice
    .client
    .publish_policy(WorkspacePolicy::default())
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  (server, alice, bob, carol)
}

async fn whole_team(owner: &mut Peer, edit_rule: CalendarEditRule) -> CalendarId {
  owner
    .client
    .create_group_calendar(MembersScope::Workspace, "Vacation", None, edit_rule)
    .await
    .unwrap()
}

/// Everybody syncs until the self-adds are committed.
async fn join(peers: &mut [&mut Peer]) {
  for peer in peers.iter_mut() {
    peer.client.full_sync().await.unwrap();
  }
  settle(peers).await;
  for peer in peers.iter_mut() {
    peer.client.sync_calendars(true).await.unwrap();
  }
}

fn stored(peer: &Peer, calendar: CalendarId) -> StoredCalendar {
  teamcraft_core::calendar_store::calendar(&peer.store, calendar)
    .unwrap()
    .unwrap()
}

async fn write(peer: &mut Peer, calendar: CalendarId, title: &str) -> CalendarEventId {
  let event = CalendarEventId::random();
  peer
    .client
    .save_calendar_entry(&entry_ref(calendar, event), EditScope::Series, &draft(title))
    .unwrap();
  assert_eq!(peer.client.flush_calendar_outbox().await.unwrap(), 1);
  event
}

fn edit(peer: &mut Peer, calendar: CalendarId, event: CalendarEventId, title: &str) -> Result<(), String> {
  peer
    .client
    .save_calendar_entry(&entry_ref(calendar, event), EditScope::Series, &draft(title))
    .map(drop)
    .map_err(|error| error.to_string())
}

fn title_of(peer: &Peer, calendar: CalendarId, event: CalendarEventId) -> Option<String> {
  teamcraft_core::calendar_store::entry_details(&peer.store, &entry_ref(calendar, event))
    .unwrap()
    .map(|details| details.draft.title)
}

fn edit_rule_of(peer: &Peer, calendar: CalendarId) -> CalendarEditRule {
  teamcraft_core::calendar_store::calendar(&peer.store, calendar)
    .unwrap()
    .unwrap()
    .edit_rule
}

fn entry_ref(calendar: CalendarId, event: CalendarEventId) -> EntryRef {
  EntryRef {
    calendar_id: calendar,
    event_id: event,
    maybe_recurrence_key: None,
  }
}

fn draft(title: &str) -> EntryDraft {
  EntryDraft {
    kind: EntryKindView::Event,
    title: title.into(),
    maybe_location: None,
    maybe_description: None,
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: "2027-07-20T09:00".into(),
      end: "2027-07-20T10:00".into(),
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

fn payroll() -> teamcraft_proto::CalendarDetails {
  teamcraft_proto::CalendarDetails::Plain {
    name: "Payroll".into(),
    maybe_color: None,
  }
}

/// The same for a space's team calendar: an entry sealed in the group's first epoch, before anybody
/// else joined, is read by the joiners (the key they got with the history counts from epoch 0).
#[tokio::test]
async fn a_joiner_reads_what_a_team_calendar_held_before() {
  let (_server, mut alice, mut bob, mut carol) = workspace_of_three().await;
  let space = alice.space().await;
  let calendar = alice
    .client
    .create_group_calendar(MembersScope::Space(space), "T", None, CalendarEditRule::Everyone)
    .await
    .unwrap();
  let event = write(&mut alice, calendar, "Before").await;
  join(&mut [&mut alice, &mut bob, &mut carol]).await;
  for _ in 0..2 {
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    bob.client.sync_calendars(true).await.unwrap();
  }
  assert_eq!(title_of(&bob, calendar, event), Some("Before".into()));
}

/// The server lists a group calendar before the joiner's device is in its group: a list read in
/// between waits for access, and joining the group ends that by itself, without a new connection.
#[tokio::test]
async fn a_list_read_before_the_group_is_read_again_after_joining() {
  for is_of_a_space in [false, true] {
    let (_server, mut alice, mut bob, _carol) = workspace_of_three().await;
    let scope = match is_of_a_space {
      true => MembersScope::Space(alice.space().await),
      false => MembersScope::Workspace,
    };
    let calendar = alice
      .client
      .create_group_calendar(scope, "T", None, CalendarEditRule::Everyone)
      .await
      .unwrap();
    let event = write(&mut alice, calendar, "Before").await;
    // The round of a new connection reads everything; the later ones only what is due.
    let mut upkeep = Upkeep::new(Duration::from_secs(60));
    bob.client.sync_calendars(true).await.unwrap();
    upkeep.run_calendar_round(&mut bob.client).await;
    assert!(
      stored(&bob, calendar).is_waiting_for_access,
      "space: {is_of_a_space}"
    );

    for _ in 0..3 {
      bob.client.full_sync().await.unwrap();
      settle(&mut [&mut alice, &mut bob]).await;
      upkeep.run_calendar_round(&mut bob.client).await;
    }
    let group = alice.client.members_group(scope).unwrap().unwrap();
    assert!(bob.client.has_group(group).unwrap());
    assert!(
      !stored(&bob, calendar).is_waiting_for_access,
      "space: {is_of_a_space}"
    );
    assert_eq!(
      title_of(&bob, calendar, event),
      Some("Before".into()),
      "space: {is_of_a_space}"
    );
  }
}

/// docs/calendar.md §5.1: every member sees who made a group calendar readable and when, from the
/// group's context (the switching device too), and the mark goes when it is encrypted again.
#[tokio::test]
async fn every_member_sees_who_made_a_whole_team_calendar_readable() {
  let (_server, mut alice, mut bob, mut carol) = workspace_of_three().await;
  let calendar = whole_team(&mut alice, CalendarEditRule::Everyone).await;
  join(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(
    bob
      .client
      .switch_calendar_protection(calendar, true, None)
      .await
      .unwrap(),
    teamcraft_core::client::ProtectionSwitchOutcome::Switched
  );
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  alice.client.sync_calendars(true).await.unwrap();
  bob.client.sync_calendars(true).await.unwrap();
  for peer in [&alice, &bob] {
    let readable_by = teamcraft_core::calendar_store::calendar(&peer.store, calendar)
      .unwrap()
      .unwrap()
      .maybe_readable_by
      .unwrap();
    assert_eq!(readable_by.user, bob.client.user_id());
    assert!(readable_by.at_ms > 0);
  }
  let notice = teamcraft_core::calendar_store::calendar(&alice.store, calendar)
    .unwrap()
    .unwrap()
    .maybe_protection_notice
    .unwrap();
  assert_eq!(notice.maybe_changed_by, Some(bob.client.user_id()));

  bob
    .client
    .switch_calendar_protection(calendar, false, None)
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  alice.client.sync_calendars(true).await.unwrap();
  assert!(
    teamcraft_core::calendar_store::calendar(&alice.store, calendar)
      .unwrap()
      .unwrap()
      .maybe_readable_by
      .is_none()
  );
}
