//! A space's members group (docs/calendar.md §5.2, e2ee.md §4.15): founded anchored by the device
//! that made it, joined by the space's members the signed roster vouches for with full history,
//! and the team calendars' protection as its context, changed by a commit.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use common::{Peer, settle};
use teamcraft_core::api::ServerApi as _;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::{MembersScope, ProtectionCommit};
use teamcraft_core::workspace::RosterRole;
use teamcraft_crypto::calendar::CalendarProtection;
use teamcraft_proto::{CalendarCaldavPolicy, CalendarId, Id, Snowflake, SpaceRole, WorkspacePolicy};

#[tokio::test]
async fn vouched_members_join_and_an_admin_switches_a_team_calendar() {
  let (server, mut alice, mut bob, mut carol) = space_of_three().await;
  let space = alice.space().await;
  let group = alice.client.ensure_space_members_group(space).await.unwrap();
  assert!(alice.client.has_group(group).unwrap(), "the maker founds it");
  assert_eq!(
    bob.client.ensure_space_members_group(space).await.unwrap(),
    group,
    "one group per space"
  );
  for peer in [&mut bob, &mut carol] {
    peer.client.full_sync().await.unwrap();
  }
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(bob.client.has_group(group).unwrap(), "the roster vouches for Bob");
  assert!(
    !carol.client.has_group(group).unwrap(),
    "nothing signed says Carol isn't a guest"
  );
  assert_eq!(
    alice
      .client
      .calendar_signer_standing(group, bob.client.user_id(), bob.client.device_id())
      .unwrap()
      .map(|standing| standing.maybe_removed_epoch),
    Some(None)
  );

  let calendar = calendar_id();
  assert_eq!(
    alice
      .client
      .commit_calendar_protection(
        group,
        MembersScope::Space(space),
        calendar,
        CalendarProtection::ServerReadable
      )
      .await
      .unwrap(),
    ProtectionCommit::Committed { counter: 1 }
  );
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  let held = bob.client.calendar_protections(group).unwrap();
  assert_eq!(
    held
      .get(teamcraft_crypto::ids::CalendarId::new(
        u64::try_from(calendar.snowflake().get()).unwrap()
      ))
      .protection,
    CalendarProtection::ServerReadable
  );
  assert_eq!(
    bob
      .client
      .commit_calendar_protection(
        group,
        MembersScope::Space(space),
        calendar,
        CalendarProtection::ServerReadable
      )
      .await
      .unwrap(),
    ProtectionCommit::Unchanged
  );
  drop(server);
}

#[tokio::test]
async fn the_signed_policy_can_forbid_readable_calendars() {
  let (_server, mut alice, mut bob, mut carol) = space_of_three().await;
  alice
    .client
    .publish_policy(WorkspacePolicy {
      calendar_caldav: CalendarCaldavPolicy::Forbidden,
      ..WorkspacePolicy::default()
    })
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  let space = alice.space().await;
  let group = alice.client.ensure_space_members_group(space).await.unwrap();
  assert_eq!(
    alice
      .client
      .commit_calendar_protection(
        group,
        MembersScope::Space(space),
        calendar_id(),
        CalendarProtection::ServerReadable,
      )
      .await
      .unwrap(),
    ProtectionCommit::Refused
  );
}

/// Crypto review 2, point 4: somebody a space admin takes out of the space stays in the members
/// group until a workspace owner's or admin's device removes them; such a device in the group does
/// so by itself once two fresh member lists agree, and shows it as pending until then.
#[tokio::test]
async fn a_workspace_admins_device_removes_who_left_the_space_from_its_members_group() {
  let (server, mut alice, mut bob, mut carol) = space_of_three().await;
  let space = alice.space().await;
  let group = alice.client.ensure_space_members_group(space).await.unwrap();
  bob.client.full_sync().await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  let bob_id = bob.client.user_id();
  assert!(alice.client.group_users(group).unwrap().contains(&bob_id));

  // The server drops Bob's membership (a space admin removed him), signing nothing.
  server.remove_member_as_admin(group, bob_id);
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert_eq!(
    alice.client.pending_space_member_removals(space).unwrap(),
    vec![bob_id],
    "pending while one list said so"
  );
  // What the space's member list shows ("removal pending").
  let ui = teamcraft_core::ui_backend::CoreChatBackend::new(
    alice.store.clone(),
    alice.client.user_id(),
    common::clock(),
  );
  assert_eq!(
    teamcraft_client_api::backend::ChatBackend::space_pending_removals(&ui, space),
    vec![bob_id]
  );
  alice.client.full_sync().await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(
    !alice.client.group_users(group).unwrap().contains(&bob_id),
    "removed by the workspace owner's device"
  );
}

/// The server lets an admin take another admin out of a space, but not out of its members group:
/// that is for owners (docs/calendar.md §9.3). The space's change goes on without the signature,
/// and the group follows once the server took the person off its list, as in the test above.
#[tokio::test]
async fn an_admin_removes_from_the_space_whom_only_an_owner_takes_out_of_its_members_group() {
  let (server, mut alice, mut bob, mut carol) = space_of_three().await;
  let space = alice.space().await;
  let group = alice.client.ensure_space_members_group(space).await.unwrap();
  bob.client.full_sync().await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  let bob_id = bob.client.user_id();
  server.refuse_removals_by(alice.client.user_id());

  alice.client.remove_space_member(space, bob_id).await.unwrap();
  assert!(
    alice.client.group_users(group).unwrap().contains(&bob_id),
    "nothing signed that the server refuses"
  );
  alice
    .client
    .set_space_role(space, bob_id, SpaceRole::Guest)
    .await
    .unwrap();
}

/// The device whose request made the members group crashed before founding it: the next member
/// device that syncs founds it, and the others (that device included) are let into that one group.
#[tokio::test]
async fn a_members_group_nobody_founded_is_founded_by_the_next_member_once() {
  let (_server, mut alice, mut bob, mut carol) = space_of_three().await;
  let space = alice.space().await;
  // The server made it; nobody founded it.
  let group = alice
    .api
    .ensure_space_members_group(space)
    .await
    .unwrap()
    .conversation_id;
  assert!(!alice.client.has_group(group).unwrap());
  bob.client.full_sync().await.unwrap();
  assert!(bob.client.has_group(group).unwrap(), "founded by the next member");
  alice.client.full_sync().await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(
    !alice.client.has_group(group).unwrap()
      || alice
        .client
        .group_users(group)
        .unwrap()
        .contains(&bob.client.user_id()),
    "never a second group"
  );
  alice.client.full_sync().await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  assert!(alice.client.has_group(group).unwrap(), "let into Bob's group");
  let mut users = alice.client.group_users(group).unwrap();
  let mut bobs = bob.client.group_users(group).unwrap();
  users.sort();
  bobs.sort();
  assert_eq!(users, bobs, "one group");
}

/// Alice owns the workspace, Bob is an admin on the signed roster, Carol is on nobody's list.
async fn space_of_three() -> (FakeServer, Peer, Peer, Peer) {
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
  // A server-readable calendar is judged by the signed policy (allowed by default, D3).
  alice
    .client
    .publish_policy(WorkspacePolicy::default())
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  (server, alice, bob, carol)
}

fn calendar_id() -> CalendarId {
  CalendarId::from_snowflake(Snowflake::new(4242).unwrap())
}
