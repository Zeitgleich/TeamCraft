//! People added to a channel whose encryption group never took them in (issue #2718): the adder's
//! failed commit is kept and tried again, a user outside the group self-adds even with a second
//! device, and a device's requests to be added back off.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::{Peer, link_device, settings, settle};
use teamcraft_core::api::ServerApi;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::workspace_admin::ChannelOptions;
use teamcraft_core::client::{UserAddWait, pending_user_additions};
use teamcraft_core::clock::ManualClock;
use teamcraft_core::{ClientSettings, GroupAccess};
use teamcraft_proto::{AddConversationMemberRequest, ConversationId, HistoryPolicy, ListMlsMessagesQuery};

const NOW_MS: i64 = 1_800_000_000_000;
const REJOIN_RETRY: Duration = Duration::from_secs(10 * 60);

mod failed_commit {
  use super::*;

  #[tokio::test]
  async fn is_queued_and_committed_on_the_next_try() {
    let server = FakeServer::new();
    let no_stagger = ClientSettings {
      device_add_stagger: Duration::ZERO,
      ..settings()
    };
    let mut alice = Peer::enroll_with_settings(&server, "Alice", no_stagger).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let bob_id = bob.client.user_id();
    let space = alice.space().await;
    let channel = alice.client.create_channel(space, "general").await.unwrap();

    // The commit fails after the server listed Bob: the network drops a lookup it needs.
    server.fail_next_identity_lookup(bob_id);
    let added = alice
      .client
      .add_member_with_history(channel, bob_id, Some(HistoryPolicy::FromJoin))
      .await;
    assert!(added.is_err(), "the failure is still reported");
    assert!(!alice.client.group_users(channel).unwrap().contains(&bob_id));
    assert_eq!(
      pending_user_additions(alice.store.as_ref(), channel).unwrap(),
      vec![(bob_id, UserAddWait::NoKeyPackage)],
      "kept, to be tried again"
    );

    alice.client.apply_pending_changes().await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    assert!(alice.client.group_users(channel).unwrap().contains(&bob_id));
    assert!(
      pending_user_additions(alice.store.as_ref(), channel)
        .unwrap()
        .is_empty()
    );
    alice.client.send_text(channel, None, "hello Bob").await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    assert_eq!(bob.texts(channel), ["hello Bob"]);
  }

  #[tokio::test]
  async fn of_one_person_leaves_the_others_added() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    let (bob_id, carol_id) = (bob.client.user_id(), carol.client.user_id());
    let space = alice.space().await;
    let channel = alice.client.create_channel(space, "general").await.unwrap();

    server.fail_next_identity_lookup(bob_id);
    let people = [(bob_id, false), (carol_id, false)];
    let added = alice
      .client
      .add_people_to_channel(channel, &people, HistoryPolicy::FromJoin, false)
      .await;
    assert!(added.is_err());
    let in_group = alice.client.group_users(channel).unwrap();
    assert!(in_group.contains(&carol_id));
    assert!(!in_group.contains(&bob_id));
    assert_eq!(
      pending_user_additions(alice.store.as_ref(), channel).unwrap(),
      vec![(bob_id, UserAddWait::NoKeyPackage)]
    );
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
  }
}

mod outside_the_group {
  use super::*;

  #[tokio::test]
  async fn a_user_with_a_second_device_self_adds_instead_of_waiting_as_a_further_device() {
    let server = FakeServer::new();
    let (mut alice, channel) = channel_of_alice(&server).await;
    // A commit publishes the group information a device outside the group reads.
    let mut bob = Peer::enroll(&server, "Bob").await;
    alice
      .client
      .add_member(channel, bob.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    // A second device: Carol's first one used to take itself for a further device of a user in
    // the group and only post device-add requests, which nobody acts on.
    let _carol_laptop = link_device(&mut carol).await;
    put_in_on_the_server(&alice, channel, &carol).await;

    carol.client.full_sync().await.unwrap();
    let from_carol = payloads_from(&alice, &carol, channel).await;
    assert!(
      from_carol.iter().any(|payload| payload.starts_with(b"TCAC")),
      "the signed self-add went out"
    );

    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    alice.client.apply_pending_changes().await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let in_group = alice.client.group_users(channel).unwrap();
    assert!(in_group.contains(&carol.client.user_id()), "{in_group:?}");
    assert_eq!(carol.client.group_access(channel).unwrap(), GroupAccess::Member);
  }

  #[tokio::test]
  async fn a_further_device_of_a_user_in_the_group_still_asks_as_one() {
    let server = FakeServer::new();
    let (mut alice, channel) = channel_of_alice(&server).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    alice
      .client
      .add_member(channel, bob.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    // Bob's second device, enrolled without a link: no key bag from a link, so it asks.
    let mut bob_laptop = Peer::enroll_as(bob.api.clone(), "Bob laptop").await;
    server.set_offline(alice.client.user_id(), true);

    bob_laptop.client.full_sync().await.unwrap();
    let from_laptop = payloads_from(&bob, &bob_laptop, channel).await;
    assert!(from_laptop.iter().any(|payload| payload.starts_with(b"TCDA")));
    assert!(!from_laptop.iter().any(|payload| payload.starts_with(b"TCAC")));
  }
}

#[tokio::test]
async fn device_add_requests_back_off() {
  let server = FakeServer::new();
  let (mut alice, channel) = channel_of_alice(&server).await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  alice
    .client
    .add_member(channel, bob.client.user_id())
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob]).await;
  let clock = Arc::new(ManualClock::new(NOW_MS));
  let mut laptop =
    Peer::enroll_on_clock(bob.api.clone(), "Bob laptop", settings(), Box::new(clock.clone())).await;
  // Nobody answers: the only member is offline.
  server.set_offline(alice.client.user_id(), true);

  let mut counts = Vec::new();
  for _ in 0..4 {
    laptop.client.full_sync().await.unwrap();
    counts.push(count_from(&bob, &laptop, channel, b"TCDA").await);
    clock.advance(ms(REJOIN_RETRY) + 1);
  }
  // Asked at once, after `rejoin_retry`, then only once twice that has gone by.
  assert_eq!(counts, [1, 2, 2, 3]);
}

/// Alice's public channel, its group founded on her device.
async fn channel_of_alice(server: &FakeServer) -> (Peer, ConversationId) {
  let mut alice = Peer::enroll(server, "Alice").await;
  let space = alice.space().await;
  let options = ChannelOptions {
    name: "general".into(),
    is_private: false,
    maybe_topic: None,
    maybe_category: None,
    maybe_history: None,
    is_integration: false,
    maybe_idempotency_key: None,
  };
  let channel = alice.client.create_channel_with(space, options).await.unwrap();
  (alice, channel)
}

/// The server lists `user` in the channel; no member committed them.
async fn put_in_on_the_server(alice: &Peer, channel: ConversationId, user: &Peer) {
  alice
    .api
    .add_member(
      channel,
      &AddConversationMemberRequest {
        user_id: user.client.user_id(),
        maybe_role: None,
      },
    )
    .await
    .unwrap();
}

async fn payloads_from(reader: &Peer, sender: &Peer, channel: ConversationId) -> Vec<Vec<u8>> {
  reader
    .api
    .list_mls_messages(channel, &ListMlsMessagesQuery::default())
    .await
    .unwrap()
    .messages
    .into_iter()
    .filter(|entry| entry.sender_device_id == sender.client.device_id())
    .map(|entry| entry.payload.into_vec())
    .collect()
}

async fn count_from(reader: &Peer, sender: &Peer, channel: ConversationId, magic: &[u8]) -> usize {
  payloads_from(reader, sender, channel)
    .await
    .iter()
    .filter(|payload| payload.starts_with(magic))
    .count()
}

fn ms(duration: Duration) -> i64 {
  i64::try_from(duration.as_millis()).unwrap()
}
