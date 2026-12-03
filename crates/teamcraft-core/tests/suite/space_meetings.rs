//! Space-wide meetings' chats (docs/calendar.md §6.5): an ordinary meeting chat whose group the
//! organizer's device opens to the space's joiners only when the signed roster vouches for them,
//! whose members refuse anybody else's add as a joiner, and from which a workspace owner's or
//! admin's device takes leavers out once two fresh member lists agree. Against the fake server.
#![allow(clippy::unwrap_used)]

use crate::common;

use common::{Peer, settle};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::workspace::RosterRole;
use teamcraft_proto::{
  ChannelRole, ConversationId, Id as _, MeetingId, MeetingKind, MeetingResponse, MeetingStatus, Snowflake,
  SpaceId, UnixMillis, UserId,
};

/// 2030-01-01 09:00 UTC: after the test clock, so the meeting is upcoming.
const STARTS_AT: i64 = 1_893_488_400_000;

/// Joiners go in only when the roster vouches for them, on the organizer's device; a member's add
/// of somebody else in such a chat is refused.
#[tokio::test]
async fn the_organizer_adds_only_joiners_the_roster_vouches_for() {
  let (server, mut alice, mut bob, mut carol, mut dave) = rig().await;
  let chat = space_meeting(&server, &mut alice, &mut bob).await;
  let (carol_id, dave_id) = (carol.client.user_id(), dave.client.user_id());

  // Dave (on the roster) and Carol (on nobody's list) joined the space: the server lists both.
  server.list_member_unsigned(chat, dave_id, ChannelRole::Member);
  server.list_member_unsigned(chat, carol_id, ChannelRole::Member);
  alice.client.add_space_meeting_joiners().await.unwrap();
  for peer in [&mut dave, &mut carol] {
    peer.client.full_sync().await.unwrap();
  }
  settle(&mut [&mut alice, &mut bob, &mut carol, &mut dave]).await;
  let users = alice.client.group_users(chat).unwrap();
  assert!(users.contains(&dave_id), "a vouched joiner goes in");
  assert!(!users.contains(&carol_id), "never on the server's list alone");

  // Bob, a member who isn't a host, can't bring Carol in as one of the space either.
  bob.client.sync_calendar_meetings().await.unwrap();
  let _refused = bob.client.add_member(chat, carol_id).await;
  settle(&mut [&mut alice, &mut bob, &mut carol, &mut dave]).await;
  assert!(
    !alice.client.group_users(chat).unwrap().contains(&carol_id),
    "the members refuse the add"
  );
}

/// Somebody removed from the space (the server takes them off the chat's list) leaves the group of
/// an upcoming space-wide meeting by the workspace owner's device, once two fresh lists agree.
#[tokio::test]
async fn a_leaver_of_the_space_leaves_the_meetings_group() {
  let (server, mut alice, mut bob, mut carol, mut dave) = rig().await;
  let chat = space_meeting(&server, &mut alice, &mut bob).await;
  let dave_id = dave.client.user_id();
  server.list_member_unsigned(chat, dave_id, ChannelRole::Member);
  alice.client.add_space_meeting_joiners().await.unwrap();
  dave.client.full_sync().await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol, &mut dave]).await;
  assert!(alice.client.group_users(chat).unwrap().contains(&dave_id));

  // A space admin removed Dave from the space: the server drops him from the chat, signing nothing.
  server.remove_member_as_admin(chat, dave_id);
  settle(&mut [&mut alice, &mut bob, &mut carol, &mut dave]).await;
  alice.client.full_sync().await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol, &mut dave]).await;
  assert!(
    !alice.client.group_users(chat).unwrap().contains(&dave_id),
    "removed by the workspace owner's device"
  );
}

/// Alice owns the workspace, Bob and Dave are admins on the signed roster, Carol is on nobody's
/// list.
async fn rig() -> (FakeServer, Peer, Peer, Peer, Peer) {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let mut carol = Peer::enroll(&server, "Carol").await;
  let mut dave = Peer::enroll(&server, "Dave").await;
  let roster = [
    (alice.client.user_id(), RosterRole::Owner),
    (bob.client.user_id(), RosterRole::Admin),
    (dave.client.user_id(), RosterRole::Admin),
  ];
  alice.client.publish_roster(&roster).await.unwrap();
  settle(&mut [&mut alice, &mut bob, &mut carol, &mut dave]).await;
  (server, alice, bob, carol, dave)
}

/// Alice's meeting for everyone in a space, with Bob named: its chat founded by her device with
/// Bob in it, and listed to both.
async fn space_meeting(server: &FakeServer, alice: &mut Peer, bob: &mut Peer) -> ConversationId {
  let (alice_id, bob_id) = (alice.client.user_id(), bob.client.user_id());
  let chat = server.create_meeting_chat(alice_id, &[bob_id]);
  alice.client.set_up_meeting_chat(chat, &[bob_id]).await.unwrap();
  bob.client.full_sync().await.unwrap();
  server.set_listed_meetings(vec![meeting(chat, alice_id)]);
  alice.client.sync_calendar_meetings().await.unwrap();
  chat
}

fn meeting(chat: ConversationId, organizer: UserId) -> MeetingResponse {
  MeetingResponse {
    id: MeetingId::from_snowflake(Snowflake::new(77).unwrap()),
    title: "All hands".into(),
    maybe_description: None,
    starts_at: UnixMillis(STARTS_AT),
    ends_at: UnixMillis(STARTS_AT + 3_600_000),
    kind: MeetingKind::Scheduled,
    status: MeetingStatus::Scheduled,
    has_lobby: true,
    organizer_user_id: organizer,
    conversation_id: chat,
    maybe_space: None,
    join_url: "https://chat.example.com/meeting/x".into(),
    maybe_recurrence: None,
    is_occurrence_cancelled: false,
    is_occurrence_holiday: false,
    can_host_lobby: false,
    co_host_user_ids: Vec::new(),
    maybe_invited_space: Some(SpaceId::from_snowflake(Snowflake::new(55).unwrap())),
    maybe_space_answers: None,
    maybe_occurrence_of: None,
    attendees: Vec::new(),
    undelivered_invitations: Vec::new(),
  }
}
