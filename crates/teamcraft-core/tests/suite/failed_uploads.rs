//! Messages whose files fail for good (issue #2820): one with nothing else in it is not sent, it
//! waits as failed with its files for a retry or its removal.
#![cfg(feature = "ui")]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use common::{Peer, backend_of, clock, run_commands, settings, settle};
use teamcraft_client_api::actions::{
  FileFailure, FileInfo, FileSource, FileTransfer, MessageExtras, MessagePriority, OutgoingFile,
  OutgoingMessage,
};
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::model::{Message, Placeholder};
use teamcraft_client_api::send_state::SendState;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::Client;
use teamcraft_core::pending_work::PendingWork;
use teamcraft_core::records;
use teamcraft_core::store::{LocalStore, MessageContent, Table};
use teamcraft_proto::ConversationId;

/// The largest file (plain size) the published limit lets through.
const LIMIT_BYTES: u64 = 3000;

mod not_sent {
  use super::*;

  #[tokio::test]
  async fn a_message_whose_only_file_failed_stays_unsent_and_says_why() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let alice_ui = backend_of(&alice);
    publish_limit(&server, &mut [&mut alice, &mut bob], LIMIT_BYTES).await;
    let count_before = backend_of(&bob).message_count(channel);

    send(&mut alice, channel, "", vec![big_file()]).await;
    settle(&mut [&mut alice, &mut bob]).await;

    assert_eq!(backend_of(&bob).message_count(channel), count_before);
    let (message, extras) = last(&alice_ui, channel);
    assert_eq!(
      message.body, "big.bin",
      "a preview names the file, not a deleted message"
    );
    assert_eq!(message.maybe_placeholder, None);
    assert!(extras.is_send_failed);
    assert_eq!(extras.maybe_send_state, Some(SendState::Failed));
    assert_eq!(extras.files[0].transfer, too_large(Some(LIMIT_BYTES)));
    let work = PendingWork::read(&alice.store).unwrap();
    assert_eq!((work.sends, work.uploads), (0, 0), "nothing keeps the app awake");
  }

  #[tokio::test]
  async fn all_of_several_files_failing_keeps_the_message_too() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    publish_limit(&server, &mut [&mut alice, &mut bob], LIMIT_BYTES).await;
    let count_before = backend_of(&bob).message_count(channel);

    send(&mut alice, channel, " \n", vec![big_file(), big_file()]).await;
    settle(&mut [&mut alice, &mut bob]).await;

    assert_eq!(backend_of(&bob).message_count(channel), count_before);
    let (_, extras) = last(&backend_of(&alice), channel);
    assert!(extras.is_send_failed);
    assert_eq!(extras.files.len(), 2);
  }

  #[tokio::test]
  async fn a_restart_keeps_it_failed_and_sends_nothing() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    publish_limit(&server, &mut [&mut alice, &mut bob], LIMIT_BYTES).await;
    let count_before = backend_of(&bob).message_count(channel);
    send(&mut alice, channel, "", vec![big_file()]).await;

    let mut alice = restart(alice).await;
    alice.client.upload_pending().await.unwrap();
    assert_eq!(alice.client.flush_outbox().await.unwrap().sent, 0);
    settle(&mut [&mut alice, &mut bob]).await;

    assert_eq!(backend_of(&bob).message_count(channel), count_before);
    let (_, extras) = last(&backend_of(&alice), channel);
    assert!(extras.is_send_failed);
    assert_eq!(extras.files[0].transfer, too_large(Some(LIMIT_BYTES)));
  }

  #[tokio::test]
  async fn a_file_queued_offline_that_is_too_large_is_not_sent_once_back() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let alice_ui = backend_of(&alice);
    // The server refuses it; the client doesn't know the limit.
    server.set_max_attachment_bytes(1024);
    server.set_offline(alice.client.user_id(), true);
    let count_before = backend_of(&bob).message_count(channel);
    alice_ui.send_message(outgoing(channel, "", vec![big_file()]));
    for command in alice_ui.drain_commands() {
      let _ = alice.client.run_ui_command(command).await;
    }
    assert!(
      !last(&alice_ui, channel).1.is_send_failed,
      "it waits for the network"
    );

    server.set_offline(alice.client.user_id(), false);
    alice.client.upload_pending().await.unwrap();
    alice.client.flush_outbox().await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;

    assert_eq!(backend_of(&bob).message_count(channel), count_before);
    let (_, extras) = last(&alice_ui, channel);
    assert!(extras.is_send_failed);
    assert_eq!(extras.files[0].transfer, too_large(None));
  }

  #[tokio::test]
  async fn a_blank_message_left_in_the_outbox_is_not_sent() {
    let (_server, mut alice, mut bob, channel) = channel_with_two().await;
    let count_before = backend_of(&bob).message_count(channel);
    let draft = records::Draft {
      conversation_id: channel,
      maybe_thread_id: None,
      content: MessageContent::text("", Vec::new()),
    };
    records::enqueue_message(&alice.store, alice.client.user_id(), 1, draft).unwrap();

    let report = alice.client.flush_outbox().await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;

    assert_eq!((report.sent, report.failed), (0, 1));
    assert_eq!(backend_of(&bob).message_count(channel), count_before);
  }
}

mod after_the_failure {
  use super::*;

  #[tokio::test]
  async fn a_retry_sends_the_message_once_with_its_file() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    publish_limit(&server, &mut [&mut alice, &mut bob], LIMIT_BYTES).await;
    let count_before = backend_of(&bob).message_count(channel);
    send(&mut alice, channel, "", vec![big_file()]).await;
    let mut alice = restart(alice).await;
    let alice_ui = backend_of(&alice);
    let (message, _) = last(&alice_ui, channel);

    // Still too large: it fails again, and stays.
    alice_ui.retry_send(channel, message.id);
    run_commands(&mut alice, &alice_ui).await;
    settle(&mut [&mut alice, &mut bob]).await;
    assert!(last(&alice_ui, channel).1.is_send_failed);
    assert_eq!(backend_of(&bob).message_count(channel), count_before);

    // An admin raised the limit; a second tap changes nothing.
    publish_limit(&server, &mut [&mut alice, &mut bob], 1_000_000).await;
    alice_ui.retry_send(channel, message.id);
    alice_ui.retry_send(channel, message.id);
    run_commands(&mut alice, &alice_ui).await;
    settle(&mut [&mut alice, &mut bob]).await;

    let bob_ui = backend_of(&bob);
    assert_eq!(bob_ui.message_count(channel), count_before + 1);
    let (received, extras) = last(&bob_ui, channel);
    assert_eq!(received.body, "big.bin");
    assert_eq!(names(&extras.files), ["big.bin"]);
    let (_, own) = last(&alice_ui, channel);
    assert!(!own.is_send_failed);
    assert_eq!(own.files.len(), 1);
    assert!(records::outbox(&alice.store).unwrap().is_empty());
  }

  #[tokio::test]
  async fn deleting_it_leaves_nothing_behind() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let alice_ui = backend_of(&alice);
    publish_limit(&server, &mut [&mut alice, &mut bob], LIMIT_BYTES).await;
    let count_before = alice_ui.message_count(channel);
    send(&mut alice, channel, "", vec![big_file()]).await;
    let (message, _) = last(&alice_ui, channel);

    alice_ui.discard_unsent(channel, message.id);
    run_commands(&mut alice, &alice_ui).await;

    assert_eq!(alice_ui.message_count(channel), count_before);
    assert!(records::outbox(&alice.store).unwrap().is_empty());
    assert!(alice.store.list(Table::PendingUploads).unwrap().is_empty());
  }

  #[tokio::test]
  async fn a_draft_file_that_is_gone_fails_by_name_and_a_retry_keeps_it_failed() {
    let (_server, mut alice, mut bob, channel) = channel_with_two().await;
    let alice_ui = backend_of(&alice);
    let count_before = backend_of(&bob).message_count(channel);
    let mut gone = big_file();
    gone.source = FileSource::Draft { id: "00".repeat(16) };

    send(&mut alice, channel, "", vec![gone]).await;
    let (message, extras) = last(&alice_ui, channel);
    assert!(extras.is_send_failed);
    assert_eq!(names(&extras.files), ["big.bin"]);
    let missing = FileTransfer::UploadFailed {
      reason: FileFailure::Missing,
      maybe_limit_bytes: None,
    };
    assert_eq!(extras.files[0].transfer, missing);

    alice_ui.retry_send(channel, message.id);
    run_commands(&mut alice, &alice_ui).await;
    settle(&mut [&mut alice, &mut bob]).await;
    let (_, extras) = last(&alice_ui, channel);
    assert!(extras.is_send_failed, "there is nothing to upload");
    assert_eq!(extras.files[0].transfer, missing);
    assert_eq!(backend_of(&bob).message_count(channel), count_before);
  }
}

mod sent_without_the_failed_part {
  use super::*;

  #[tokio::test]
  async fn text_goes_out_and_the_sender_sees_the_failed_file() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    publish_limit(&server, &mut [&mut alice, &mut bob], LIMIT_BYTES).await;

    send(&mut alice, channel, "the backup", vec![big_file()]).await;
    settle(&mut [&mut alice, &mut bob]).await;

    let (received, extras) = last(&backend_of(&bob), channel);
    assert_eq!(received.body, "the backup");
    assert!(extras.files.is_empty());
    let (_, own) = last(&backend_of(&alice), channel);
    assert!(!own.is_send_failed);
    assert_eq!(own.files[0].transfer, too_large(Some(LIMIT_BYTES)));
  }

  #[tokio::test]
  async fn the_other_files_go_out_and_the_sender_sees_the_failed_one() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    publish_limit(&server, &mut [&mut alice, &mut bob], LIMIT_BYTES).await;

    let small = file("small.txt", b"fits".to_vec());
    send(&mut alice, channel, "", vec![big_file(), small]).await;
    settle(&mut [&mut alice, &mut bob]).await;

    let (_, extras) = last(&backend_of(&bob), channel);
    assert_eq!(names(&extras.files), ["small.txt"]);
    let (_, own) = last(&backend_of(&alice), channel);
    assert!(!own.is_send_failed);
    assert_eq!(names(&own.files), ["small.txt", "big.bin"]);
  }
}

/// What versions before #2820 sent: a text message with nothing in it.
#[tokio::test]
async fn an_empty_message_that_exists_already_is_no_deleted_one() {
  let (_server, mut alice, mut bob, channel) = channel_with_two().await;
  alice.client.send_text(channel, None, "hello").await.unwrap();
  settle(&mut [&mut alice, &mut bob]).await;
  let bob_ui = backend_of(&bob);
  let (message, _) = last(&bob_ui, channel);
  let mut stored = bob
    .store
    .messages(channel, teamcraft_core::store::MessageFilter::All)
    .unwrap()
    .into_iter()
    .find(|stored| stored.maybe_server_id == Some(message.id))
    .unwrap();
  stored.content = MessageContent::text("", Vec::new());
  bob.store.upsert_message(&stored).unwrap();

  let (message, extras) = last(&bob_ui, channel);
  assert_eq!(message.maybe_placeholder, Some(Placeholder::Empty));
  assert!(!extras.is_deleted);

  stored.content = MessageContent::Deleted;
  bob.store.upsert_message(&stored).unwrap();
  let extras = bob_ui.message_extras(channel, &[message.id]).remove(0);
  assert!(extras.is_deleted);
}

async fn channel_with_two() -> (FakeServer, Peer, Peer, ConversationId) {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let channel = alice
    .client
    .create_channel(alice.space().await, "files")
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

/// The server's limit changes to files of `plain_bytes`, and the devices hear of it.
async fn publish_limit(server: &FakeServer, peers: &mut [&mut Peer], plain_bytes: u64) {
  let users: Vec<_> = peers.iter().map(|peer| peer.client.user_id()).collect();
  let max_attachment_bytes = teamcraft_crypto::attachment::encrypted_len(
    plain_bytes,
    teamcraft_crypto::attachment::DEFAULT_CHUNK_SIZE,
  );
  server.publish_event(
    &users,
    &teamcraft_proto::GatewayEvent::AttachmentLimitUpdate { max_attachment_bytes },
  );
  settle(peers).await;
}

async fn send(peer: &mut Peer, conversation: ConversationId, body: &str, files: Vec<OutgoingFile>) {
  let ui = backend_of(peer);
  ui.send_message(outgoing(conversation, body, files));
  run_commands(peer, &ui).await;
}

/// The app is killed and started again on the same store.
async fn restart(peer: Peer) -> Peer {
  let Peer {
    name,
    api,
    store,
    client,
    ..
  } = peer;
  drop(client);
  let mut client = Client::open(api.clone(), store.clone(), clock(), settings())
    .unwrap()
    .unwrap();
  let (gateway, _) = client.connect_gateway().await.unwrap();
  Peer {
    name,
    api,
    store,
    client,
    gateway,
  }
}

fn outgoing(conversation: ConversationId, body: &str, files: Vec<OutgoingFile>) -> OutgoingMessage {
  OutgoingMessage {
    maybe_client_message_id: None,
    conversation,
    maybe_thread: None,
    body: body.into(),
    maybe_reply_to: None,
    maybe_reply_attachment: None,
    priority: MessagePriority::Normal,
    wants_acknowledgement: false,
    is_silent: false,
    also_send_to_channel: false,
    files,
    link_preview: Default::default(),
  }
}

fn big_file() -> OutgoingFile {
  file("big.bin", vec![7; 4096])
}

fn file(name: &str, bytes: Vec<u8>) -> OutgoingFile {
  OutgoingFile {
    file_name: name.into(),
    media_type: "application/octet-stream".into(),
    source: FileSource::Bytes { bytes },
    maybe_thumbnail: None,
    maybe_duration_ms: None,
    maybe_waveform: None,
    maybe_draft_id: None,
    maybe_motion: None,
  }
}

fn too_large(maybe_limit_bytes: Option<u64>) -> FileTransfer {
  FileTransfer::UploadFailed {
    reason: FileFailure::TooLarge,
    maybe_limit_bytes,
  }
}

fn names(files: &[FileInfo]) -> Vec<&str> {
  files.iter().map(|file| file.file_name.as_str()).collect()
}

fn last(backend: &impl ChatBackend, conversation: ConversationId) -> (Message, MessageExtras) {
  let count = backend.message_count(conversation);
  let message = backend.messages(conversation, count - 1, 1).remove(0);
  let extras = backend.message_extras(conversation, &[message.id]).remove(0);
  (message, extras)
}
