//! Thread counts and thread read positions (docs/unread-model.md §5 step 9): the server's counts
//! arrive with each `thread_update`, a read here clears its thread at once, and positions from
//! other devices, offline reads and reconnects merge without moving back.
#![cfg(feature = "ui")]
#![allow(clippy::unwrap_used)]

use crate::common;

use common::{Peer, backend_of, run_commands, settle};
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::model::thread_id_of;
use teamcraft_core::api::ServerApi;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::GatewayOutcome;
use teamcraft_core::store::{LocalStore, MemoryStore, MessageFilter};
use teamcraft_core::thread_read::{self, FollowedThread};
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_proto::{
  ConversationId, GatewayEvent, MessageId, SetThreadReadRequest, ThreadCounts, ThreadFollowReason,
  ThreadFollowState, ThreadId,
};

#[tokio::test]
async fn a_thread_update_carries_the_counts_and_nothing_is_read_again() {
  let mut scene = Scene::new().await;
  let reads = scene.server.thread_list_reads();

  scene.bob_replies("first").await;
  scene.bob_replies("second").await;

  let thread = scene.alice_thread();
  assert_eq!((thread.reply_count, thread.shown_counts()), (2, (2, 0)));
  assert_eq!(
    scene.server.thread_list_reads(),
    reads,
    "no GET /threads per thread_update"
  );
  assert_eq!(scene.alice_ui.live_snapshot().unwrap().threads[0].unread_count, 2);
}

/// #2647: the phones' list is the core's `followed_threads()`: the kept counts with the thread's
/// messages, and a read here clears the count.
#[tokio::test]
async fn the_followed_threads_list_has_the_counts_and_the_thread() {
  let mut scene = Scene::new().await;
  scene.bob_replies("first").await;
  scene.bob_replies("second").await;

  let rows = scene.alice_ui.followed_threads();
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].conversation, scene.channel);
  assert_eq!((rows[0].reply_count, rows[0].unread_replies), (2, 2));
  assert!(!rows[0].participant_ids.is_empty());

  scene.alice_ui.mark_thread_read(scene.channel, scene.thread);
  for command in scene.alice_ui.drain_commands() {
    scene.alice.client.run_ui_command(command).await.unwrap();
  }
  assert_eq!(scene.alice_ui.followed_threads()[0].unread_replies, 0);
}

#[tokio::test]
async fn reading_a_thread_clears_it_at_once_and_the_server_confirms() {
  let mut scene = Scene::new().await;
  scene.bob_replies("first").await;
  let newest = scene.bob_replies("second").await;

  scene.alice_ui.mark_thread_read(scene.channel, scene.thread);
  for command in scene.alice_ui.drain_commands() {
    scene.alice.client.run_ui_command(command).await.unwrap();
    // Before the server's answer arrives over the gateway: the count is gone already.
    assert_eq!(scene.alice_thread().shown_counts(), (0, 0));
  }
  assert_eq!(
    scene
      .server
      .thread_read_position(scene.channel, scene.thread, scene.alice.client.user_id()),
    Some(newest)
  );

  settle(&mut [&mut scene.alice]).await;
  let thread = scene.alice_thread();
  assert_eq!(thread.shown_counts(), (0, 0));
  assert_eq!(thread.unread_count, 0, "the server's own count followed");
  assert_eq!(thread.read.maybe_server, Some(newest));
}

/// Another device's read reaches this one as the server's position; this device's own read, and
/// a late answer with older counts, never take a read back.
#[tokio::test]
async fn two_devices_reading_a_thread_converge_and_never_move_back() {
  let mut scene = Scene::new().await;
  let first = scene.bob_replies("first").await;
  let second = scene.bob_replies("second").await;

  // The laptop reads the first reply: the phone learns it from the server.
  scene.other_device_reads(first).await;
  let thread = scene.alice_thread();
  assert_eq!(thread.read.maybe_server, Some(first));
  assert_eq!(thread.shown_counts(), (1, 0));

  // The phone reads everything; then the laptop's older position arrives late.
  scene.alice_ui.mark_thread_read(scene.channel, scene.thread);
  run_commands(&mut scene.alice, &scene.alice_ui).await;
  scene.other_device_reads(first).await;
  let thread = scene.alice_thread();
  assert_eq!(thread.read.effective(), Some(second));
  assert_eq!(thread.shown_counts(), (0, 0));

  // An update sent before the server took the phone's read comes in last: stale, ignored.
  scene.publish_to_alice(ThreadFollowState::Following(counts(2, Some(second), None)));
  settle(&mut [&mut scene.alice]).await;
  let thread = scene.alice_thread();
  assert_eq!(thread.shown_counts(), (0, 0));
  assert_eq!(thread.read.maybe_server, Some(second));
}

#[tokio::test]
async fn a_thread_read_offline_stays_read_and_reaches_the_server_when_back() {
  let mut scene = Scene::new().await;
  let newest = scene.bob_replies("first").await;
  let me = scene.alice.client.user_id();
  scene.server.set_offline(me, true);

  scene.alice_ui.mark_thread_read(scene.channel, scene.thread);
  run_commands(&mut scene.alice, &scene.alice_ui).await;
  assert_eq!(scene.alice_thread().shown_counts(), (0, 0));
  assert_eq!(scene.alice.client.pending_action_count().unwrap(), 1);
  assert_eq!(
    scene.server.thread_read_position(scene.channel, scene.thread, me),
    None
  );
  // A list read while the position still waits keeps it.
  scene.server.set_offline(me, false);
  scene.alice.client.refresh_read_state().await.unwrap();
  assert_eq!(scene.alice_thread().shown_counts(), (0, 0));

  assert_eq!(scene.alice.client.flush_pending_actions().await.unwrap(), 1);
  assert_eq!(
    scene.server.thread_read_position(scene.channel, scene.thread, me),
    Some(newest)
  );
  settle(&mut [&mut scene.alice]).await;
  assert_eq!(scene.alice_thread().read.maybe_server, Some(newest));
}

#[tokio::test]
async fn a_thread_update_before_and_after_a_local_read() {
  let mut scene = Scene::new().await;
  // Before: the update with the reply's count is in, then the user reads.
  let first = scene.bob_replies("first").await;
  assert_eq!(scene.alice_thread().shown_counts(), (1, 0));
  let me = scene.alice.client.user_id();
  scene.server.set_offline(me, true);
  scene.alice_ui.mark_thread_read(scene.channel, scene.thread);
  run_commands(&mut scene.alice, &scene.alice_ui).await;
  assert_eq!(scene.alice_thread().shown_counts(), (0, 0));

  // After: an update that doesn't know the read yet (the server's count of the same reply).
  scene.server.set_offline(me, false);
  scene.publish_to_alice(ThreadFollowState::Following(counts(1, Some(first), None)));
  settle(&mut [&mut scene.alice]).await;
  assert_eq!(scene.alice_thread().shown_counts(), (0, 0));

  // A newer reply than the read counts again, by the server's word.
  scene.alice.client.flush_pending_actions().await.unwrap();
  scene.bob_replies("second").await;
  assert_eq!(scene.alice_thread().shown_counts(), (1, 0));
}

#[tokio::test]
async fn an_unfollow_removes_the_thread_and_an_unknown_state_changes_nothing() {
  let mut scene = Scene::new().await;
  scene.bob_replies("first").await;

  scene.publish_to_alice(ThreadFollowState::Unknown);
  settle(&mut [&mut scene.alice]).await;
  assert_eq!(scene.alice_thread().shown_counts(), (1, 0));

  scene.publish_to_alice(ThreadFollowState::Unfollowed);
  settle(&mut [&mut scene.alice]).await;
  assert!(
    thread_read::get(scene.alice.store.as_ref(), scene.channel, scene.thread)
      .unwrap()
      .is_none()
  );
}

/// A server restart or a dropped connection: a resume replays the missed `thread_update`s; a fresh
/// session (the replay is gone) reads the list in its sync and has the counts all the same. Either
/// reads the list per connection, not per update.
#[tokio::test]
async fn a_resume_replays_the_updates_and_a_fresh_session_reads_the_threads_once() {
  let mut scene = Scene::new().await;
  scene.bob_replies("first").await;
  let me = scene.alice.client.user_id();

  scene.server.drop_gateways(me);
  scene.bob_replies_unseen("while away").await;
  let reads = scene.server.thread_list_reads();
  let (gateway, outcome) = scene.alice.client.connect_gateway().await.unwrap();
  scene.alice.gateway = gateway;
  settle(&mut [&mut scene.alice]).await;
  assert_eq!(outcome, GatewayOutcome::Resumed);
  assert_eq!(scene.alice_thread().shown_counts(), (2, 0));
  // Once per connection, however many updates were replayed (the resume's read ahead is dropped
  // when there is a replay and read again after it, so `GET /unread` counts the replayed ones).
  assert!(scene.server.thread_list_reads() - reads <= 2);

  scene.server.expire_sessions();
  scene.server.drop_gateways(me);
  // The restart ended Bob's session too.
  let bob = scene.bob.client.user_id();
  scene.server.drop_gateways(bob);
  scene.bob.gateway = scene.bob.client.connect_gateway().await.unwrap().0;
  scene.bob_replies_unseen("after the restart").await;
  let reads = scene.server.thread_list_reads();
  let (gateway, outcome) = scene.alice.client.connect_gateway().await.unwrap();
  scene.alice.gateway = gateway;
  settle(&mut [&mut scene.alice]).await;
  assert_eq!(outcome, GatewayOutcome::Fresh);
  let thread = scene.alice_thread();
  assert_eq!((thread.reply_count, thread.shown_counts()), (3, (3, 0)));
  assert!(scene.server.thread_list_reads() - reads <= 2);
}

/// Alice starts a thread in a channel with Bob; Bob's replies make her follow it.
struct Scene {
  server: FakeServer,
  alice: Peer,
  bob: Peer,
  alice_ui: CoreChatBackend<std::sync::Arc<MemoryStore>>,
  channel: ConversationId,
  thread: ThreadId,
}

impl Scene {
  async fn new() -> Self {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let channel = alice
      .client
      .create_channel(alice.space().await, "team")
      .await
      .unwrap();
    alice
      .client
      .add_member(channel, bob.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let alice_ui = backend_of(&alice);
    alice_ui.post_message(channel, None, "what do you think?");
    run_commands(&mut alice, &alice_ui).await;
    settle(&mut [&mut alice, &mut bob]).await;
    let root = alice_ui.messages(channel, 0, 10)[0].id;
    Self {
      server,
      alice,
      bob,
      alice_ui,
      channel,
      thread: thread_id_of(root),
    }
  }

  /// Bob replies; both devices take what arrives. The reply's server ID.
  async fn bob_replies(&mut self, body: &str) -> MessageId {
    let reply = self.bob_replies_unseen(body).await;
    settle(&mut [&mut self.alice, &mut self.bob]).await;
    reply
  }

  /// Bob replies while Alice's device takes nothing in.
  async fn bob_replies_unseen(&mut self, body: &str) -> MessageId {
    self
      .bob
      .client
      .send_text(self.channel, Some(self.thread), body)
      .await
      .unwrap();
    settle(&mut [&mut self.bob]).await;
    self
      .bob
      .store
      .messages(self.channel, MessageFilter::Thread(self.thread))
      .unwrap()
      .iter()
      .filter_map(|stored| stored.maybe_server_id)
      .max()
      .unwrap()
  }

  /// Alice's other device reads the thread through `message`; this device takes the update.
  async fn other_device_reads(&mut self, message: MessageId) {
    self
      .alice
      .api
      .set_thread_read(
        self.channel,
        self.thread,
        &SetThreadReadRequest { message_id: message },
      )
      .await
      .unwrap();
    settle(&mut [&mut self.alice]).await;
  }

  fn publish_to_alice(&self, state: ThreadFollowState) {
    self.server.publish_event(
      &[self.alice.client.user_id()],
      &GatewayEvent::ThreadUpdate {
        conversation_id: self.channel,
        thread_id: self.thread,
        state,
      },
    );
  }

  fn alice_thread(&self) -> FollowedThread {
    thread_read::get(self.alice.store.as_ref(), self.channel, self.thread)
      .unwrap()
      .unwrap()
  }
}

fn counts(
  unread: u32,
  maybe_last_reply: Option<MessageId>,
  maybe_last_read: Option<MessageId>,
) -> ThreadCounts {
  ThreadCounts {
    follow_reason: ThreadFollowReason::Started,
    reply_count: unread,
    unread_count: unread,
    mention_count: 0,
    maybe_last_reply_id: maybe_last_reply,
    maybe_last_read,
  }
}
