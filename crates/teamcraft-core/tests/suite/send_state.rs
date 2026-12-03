//! The ticks of own messages as every app gets them (#2536): queued, sent, delivered, read and
//! failed, in DMs, group DMs and channels, and for messages from the user's other devices. And
//! why the outbox waits while the server limits requests or can't be reached (#2535).
#![cfg(feature = "ui")]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use crate::common;

use common::{Peer, backend_of, run_commands, settle};
use teamcraft_client_api::actions::MessageExtras;
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::model::Message;
use teamcraft_client_api::send_state::{SendState, SendWait, SendWaitReason};
use teamcraft_core::api::GatewayConnection;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::ClientSettings;
use teamcraft_core::client::send_wait::{SendRetrySettings, noted};
use teamcraft_core::clock::ManualClock;
use teamcraft_core::retry::JitterMode;
use teamcraft_proto::ConversationId;

const START_MS: i64 = 1_800_000_000_000;

mod ticks {
  use super::*;

  #[tokio::test]
  async fn a_dm_message_goes_from_the_clock_to_two_blue_ticks() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(START_MS));
    let mut alice = on_clock(&server, "Alice", &clock).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let dm = alice.client.open_dm(bob.client.user_id()).await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let (alice_ui, bob_ui) = (backend_of(&alice), backend_of(&bob));

    // Offline: in the outbox, on the clock.
    server.set_offline(alice.client.user_id(), true);
    alice_ui.post_message(dm, None, "lunch at noon?");
    run_commands(&mut alice, &alice_ui).await;
    let queued = last(&alice_ui, dm);
    assert_eq!(state_of(&alice_ui, dm, &queued), Some(SendState::Queued));

    // Back online: the server has it, one tick.
    server.set_offline(alice.client.user_id(), false);
    alice.client.retry_sends_now();
    alice.client.flush_outbox().await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let sent = last(&alice_ui, dm);
    assert_ne!(sent.id, queued.id, "shown under its server ID now");
    assert_eq!(state_of(&alice_ui, dm, &sent), Some(SendState::Sent));

    // Bob's device stored it: two grey ticks.
    for frame in &bob.client.take_delivered_frames() {
      bob.gateway.send(frame).await.unwrap();
      bob.client.mark_delivered_sent(frame);
    }
    settle(&mut [&mut alice, &mut bob]).await;
    assert_eq!(state_of(&alice_ui, dm, &sent), Some(SendState::Delivered));

    // Bob read it: two blue ticks.
    bob_ui.mark_read(dm);
    run_commands(&mut bob, &bob_ui).await;
    alice_ui.refresh_read_receipts(dm);
    run_commands(&mut alice, &alice_ui).await;
    assert_eq!(state_of(&alice_ui, dm, &sent), Some(SendState::Read));

    // Bob's messages carry no state on either side; Alice's carry none on Bob's.
    assert_eq!(state_of(&bob_ui, dm, &sent), None);
  }

  #[tokio::test]
  async fn a_refused_message_is_failed_and_a_retry_queues_it_again() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let alice_ui = backend_of(&alice);
    server.refuse_posts_in(channel);
    alice_ui.post_message(channel, None, "not allowed here");
    run_commands(&mut alice, &alice_ui).await;
    let refused = last(&alice_ui, channel);
    assert_eq!(state_of(&alice_ui, channel, &refused), Some(SendState::Failed));
    assert_eq!(extras_of(&alice_ui, channel, &refused).maybe_send_wait, None);

    // "Try again" while the server still refuses: refused again, with "Try again" again.
    alice_ui.retry_send(channel, refused.id);
    run_commands(&mut alice, &alice_ui).await;
    assert_eq!(state_of(&alice_ui, channel, &refused), Some(SendState::Failed));
    settle(&mut [&mut alice, &mut bob]).await;
  }

  #[tokio::test]
  async fn group_dms_stop_at_delivered_and_channels_at_sent() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    let group = alice
      .client
      .open_group_dm(&[bob.client.user_id(), carol.client.user_id()])
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let alice_ui = backend_of(&alice);
    alice_ui.post_message(group, None, "agenda is up");
    alice_ui.post_message(channel, None, "agenda is up");
    run_commands(&mut alice, &alice_ui).await;
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let (in_group, in_channel) = (last(&alice_ui, group), last(&alice_ui, channel));
    assert_eq!(state_of(&alice_ui, group, &in_group), Some(SendState::Sent));

    // One of two stored it: still one tick.
    report_delivered(&mut bob).await;
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    assert_eq!(state_of(&alice_ui, group, &in_group), Some(SendState::Sent));
    // Both: two grey ticks.
    report_delivered(&mut carol).await;
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    assert_eq!(state_of(&alice_ui, group, &in_group), Some(SendState::Delivered));

    // Everybody read it: a group DM says who in "Seen by", the ticks stay grey (#635).
    let (bob_ui, carol_ui) = (backend_of(&bob), backend_of(&carol));
    for (peer, ui) in [(&mut bob, &bob_ui), (&mut carol, &carol_ui)] {
      ui.mark_read(group);
      ui.mark_read(channel);
      run_commands(peer, ui).await;
    }
    alice_ui.refresh_read_receipts(group);
    run_commands(&mut alice, &alice_ui).await;
    assert_eq!(alice_ui.seen_by(group, in_group.id).len(), 2);
    assert_eq!(state_of(&alice_ui, group, &in_group), Some(SendState::Delivered));
    // A channel has neither delivery nor receipts: one tick for good.
    assert_eq!(state_of(&alice_ui, channel, &in_channel), Some(SendState::Sent));
  }

  #[tokio::test]
  async fn messages_from_the_users_other_device_are_own_and_tick_alike() {
    let (_server, mut alice, mut bob, channel) = channel_with_two().await;
    let mut laptop = common::link_device(&mut alice).await;
    // The laptop asks to be added; Alice's phone adds it.
    let _gateway = laptop.connect_gateway().await.unwrap();
    alice.client.full_sync().await.unwrap();
    alice.client.apply_pending_changes().await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    laptop.full_sync().await.unwrap();
    laptop.send_text(channel, None, "from my laptop").await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;

    let (phone_ui, bob_ui) = (backend_of(&alice), backend_of(&bob));
    let from_laptop = last(&phone_ui, channel);
    assert_eq!(from_laptop.body, "from my laptop");
    assert_eq!(from_laptop.author, alice.client.user_id());
    assert_eq!(state_of(&phone_ui, channel, &from_laptop), Some(SendState::Sent));
    assert_eq!(state_of(&bob_ui, channel, &from_laptop), None);
  }
}

mod waiting {
  use super::*;

  #[tokio::test]
  async fn a_rate_limit_says_so_at_once_and_holds_until_retry_after() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(START_MS));
    let mut alice = on_clock(&server, "Alice", &clock).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let dm = alice.client.open_dm(bob.client.user_id()).await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let alice_ui = backend_of(&alice);
    let me = alice.client.user_id();

    server.set_rate_limited(me, Duration::from_secs(30));
    alice_ui.post_message(dm, None, "hello?");
    run_commands(&mut alice, &alice_ui).await;
    let queued = last(&alice_ui, dm);
    let extras = extras_of(&alice_ui, dm, &queued);
    assert_eq!(extras.maybe_send_state, Some(SendState::Queued));
    let wait = extras
      .maybe_send_wait
      .expect("a wait the server asked for says why at once");
    assert_eq!(wait.reason, SendWaitReason::RateLimited);
    let retry_at = wait.maybe_retry_at_ms.expect("when it tries again");
    assert!(retry_at >= START_MS + 30_000, "never before Retry-After");

    // A second message of the burst: the line moves under it, the first keeps just the clock.
    clock.advance(1_000);
    alice_ui.post_message(dm, None, "anyone there?");
    run_commands(&mut alice, &alice_ui).await;
    let newest = last(&alice_ui, dm);
    assert_ne!(newest.id, queued.id);
    assert_eq!(state_of(&alice_ui, dm, &queued), Some(SendState::Queued));
    assert_eq!(extras_of(&alice_ui, dm, &queued).maybe_send_wait, None);
    assert_eq!(
      extras_of(&alice_ui, dm, &newest)
        .maybe_send_wait
        .map(|wait| wait.reason),
      Some(SendWaitReason::RateLimited)
    );

    // Within Retry-After nothing is asked, also not on a reconnect or another send.
    let calls = server.rest_call_count(me);
    clock.advance(10_000);
    alice.client.retry_sends_now();
    alice.client.flush_outbox().await.unwrap();
    assert_eq!(server.rest_call_count(me), calls, "the server's wait holds");
    assert_eq!(state_of(&alice_ui, dm, &queued), Some(SendState::Queued));

    // After it: sent, and the reason is gone.
    server.clear_rate_limited(me);
    clock.advance(retry_at - clock_now(&clock));
    alice.client.flush_outbox().await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let sent = last(&alice_ui, dm);
    assert_eq!(state_of(&alice_ui, dm, &sent), Some(SendState::Sent));
    assert_eq!(noted(alice.store.as_ref()).unwrap(), None);
  }

  #[tokio::test]
  async fn an_unreachable_server_says_so_after_a_few_tries() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(START_MS));
    let mut alice = on_clock(&server, "Alice", &clock).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let dm = alice.client.open_dm(bob.client.user_id()).await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let alice_ui = backend_of(&alice);
    let me = alice.client.user_id();

    server.set_offline(me, true);
    alice_ui.post_message(dm, None, "anyone?");
    run_commands(&mut alice, &alice_ui).await;
    let queued = last(&alice_ui, dm);

    // Tried again after the pauses, and failed again: now it says why.
    for _ in 0..3 {
      clock.advance(10_000);
      alice.client.flush_outbox().await.unwrap();
    }
    assert_eq!(
      extras_of(&alice_ui, dm, &queued).maybe_send_wait,
      Some(SendWait {
        reason: SendWaitReason::Unreachable,
        maybe_retry_at_ms: None,
      })
    );

    // The network comes back: tried at once, sent, the reason gone.
    server.set_offline(me, false);
    alice.client.retry_sends_now();
    alice.client.flush_outbox().await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    assert_eq!(
      state_of(&alice_ui, dm, &last(&alice_ui, dm)),
      Some(SendState::Sent)
    );
    assert_eq!(noted(alice.store.as_ref()).unwrap(), None);
  }

  #[tokio::test]
  async fn a_server_error_with_retry_after_names_the_server() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(START_MS));
    let mut alice = on_clock(&server, "Alice", &clock).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let dm = alice.client.open_dm(bob.client.user_id()).await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let alice_ui = backend_of(&alice);

    server.set_unavailable(alice.client.user_id(), Duration::from_secs(20));
    alice_ui.post_message(dm, None, "still there?");
    run_commands(&mut alice, &alice_ui).await;
    let queued = last(&alice_ui, dm);
    assert_eq!(
      extras_of(&alice_ui, dm, &queued)
        .maybe_send_wait
        .map(|wait| wait.reason),
      Some(SendWaitReason::ServerUnavailable)
    );
    server.clear_unavailable(alice.client.user_id());
    clock.advance(20_000);
    alice.client.flush_outbox().await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    assert_eq!(
      state_of(&alice_ui, dm, &last(&alice_ui, dm)),
      Some(SendState::Sent)
    );
  }
}

/// Alice on a clock the test moves, with an outbox backoff without jitter.
async fn on_clock(server: &FakeServer, name: &str, clock: &Arc<ManualClock>) -> Peer {
  let settings = ClientSettings {
    send_retry: SendRetrySettings {
      jitter: JitterMode::None,
      ..SendRetrySettings::default()
    },
    ..common::settings()
  };
  Peer::enroll_on_clock(server.add_user(name), name, settings, Box::new(clock.clone())).await
}

fn clock_now(clock: &Arc<ManualClock>) -> i64 {
  use teamcraft_core::clock::Clock;
  clock.now_ms()
}

/// Reports how far `peer`'s device has the messages, as its runner does while connected.
async fn report_delivered(peer: &mut Peer) {
  for frame in &peer.client.take_delivered_frames() {
    peer.gateway.send(frame).await.unwrap();
    peer.client.mark_delivered_sent(frame);
  }
}

fn extras_of(backend: &impl ChatBackend, conversation: ConversationId, message: &Message) -> MessageExtras {
  backend.message_extras(conversation, &[message.id]).remove(0)
}

/// What the ticks of `message` show in `backend`'s app.
fn state_of(
  backend: &impl ChatBackend,
  conversation: ConversationId,
  message: &Message,
) -> Option<SendState> {
  let extras = extras_of(backend, conversation, message);
  SendState::shown(message, Some(&extras), backend.me().id)
}

fn last(backend: &impl ChatBackend, conversation: ConversationId) -> Message {
  let count = backend.message_count(conversation);
  backend.messages(conversation, count - 1, 1).remove(0)
}

async fn channel_with_two() -> (FakeServer, Peer, Peer, ConversationId) {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let channel = alice
    .client
    .create_channel(alice.space().await, "ticks")
    .await
    .unwrap();
  alice
    .client
    .add_member(channel, bob.client.user_id())
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob]).await;
  (server, alice, bob, channel)
}
