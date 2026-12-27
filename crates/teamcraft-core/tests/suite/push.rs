//! Push previews (e2ee.md §7): what a notification process shows, from the sealed wake-up and the
//! local store, fetching the message when it may.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use common::{Peer, settings, settle};
use teamcraft_core::ClientSettings;
use teamcraft_core::api::ServerApi;
use teamcraft_core::api::fake::{FakeServer, FakeServerApi};
use teamcraft_core::client::OutgoingFile;
use teamcraft_core::notified::{self, NotifiedContent, notified_conversation};
use teamcraft_core::push_preview::{
  AttachmentKind, PreviewContent, PreviewGap, PushSession, device_push_content, is_read, push_preview,
  save_device_push_content, save_push_session,
};
use teamcraft_core::push_subscription::{subscription_change, subscription_change_from};
use teamcraft_core::store::{LocalStore, MessageFilter};
use teamcraft_crypto::ids::DeviceId as DeviceIdCrypto;
use teamcraft_crypto::push::{seal_wakeup, verify_subscription_change};
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_proto::{
  ConversationId, Id, MessageId, PushContentMode, PushKind, PushProvider, PushWakeUp, SetReadPositionRequest,
};

/// The service worker's `pushsubscriptionchange` handler (issue #145): from the store alone, with an
/// expired session token, it proves the change with the push key the server holds.
#[tokio::test]
async fn the_service_worker_proves_a_rotated_subscription_with_the_push_key() {
  let (server, _alice, bob, _channel) = channel_with_two().await;
  let device = bob.client.device_id();
  let rotated = r#"{"endpoint":"https://push.example.com/rotated"}"#;
  // Nothing to send while the worker doesn't know the server.
  assert!(
    subscription_change(bob.store.as_ref(), rotated)
      .unwrap()
      .is_none()
  );
  let session = PushSession {
    server_url: "https://chat.example.com".into(),
    access_token: "expired-token".into(),
    expires_at_ms: 0,
  };
  save_push_session(bob.store.as_ref(), &session).unwrap();
  assert!(
    subscription_change(bob.store.as_ref(), "{}").unwrap().is_none(),
    "unchanged"
  );

  let change = subscription_change(bob.store.as_ref(), rotated).unwrap().unwrap();
  assert_eq!(change.server_url, "https://chat.example.com");
  assert_eq!(change.request.device_id, device);
  assert_eq!(change.request.previous_token, "{}");
  assert_eq!(change.request.token, rotated);
  let push_key = server.push_registration(device).unwrap().push_key;
  let push_key = SymmetricKey::from_slice(push_key.as_slice()).unwrap();
  let raw = u64::try_from(device.snowflake().get()).unwrap();
  verify_subscription_change(
    &push_key,
    DeviceIdCrypto::new(raw),
    "{}",
    rotated,
    change.request.mac.as_slice(),
  )
  .unwrap();
  // Nothing in the request is the access token or the push key.
  let wire = serde_json::to_string(&change.request).unwrap();
  assert!(!wire.contains("expired-token"));

  // A second rotation before a page opened: the server holds what the worker sent last time.
  let again = r#"{"endpoint":"https://push.example.com/again"}"#;
  let second = subscription_change_from(bob.store.as_ref(), rotated, again)
    .unwrap()
    .unwrap();
  assert_eq!(second.request.previous_token, rotated);
  verify_subscription_change(
    &push_key,
    DeviceIdCrypto::new(raw),
    rotated,
    again,
    second.request.mac.as_slice(),
  )
  .unwrap();
  assert!(
    subscription_change_from(bob.store.as_ref(), again, again)
      .unwrap()
      .is_none()
  );
}

#[tokio::test]
async fn preview_fetches_and_decrypts_a_message_the_app_has_not_seen() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let message = alice_says(&mut alice, channel, "lunch at noon?").await;
  let sealed = wake_up_for(&server, &bob, &alice, channel, message);

  // Bob's app hasn't processed its gateway, so only the fetch can show the text.
  let stored_before = bob.store.messages(channel, MessageFilter::All).unwrap().len();
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert_eq!(preview.content, PreviewContent::Text("lunch at noon?".into()));
  assert_eq!(preview.maybe_gap, None);
  assert_eq!(preview.maybe_conversation_name.as_deref(), Some("planning"));
  assert_eq!(preview.maybe_sender_name.as_deref(), Some("Alice"));
  assert!(!preview.is_direct);
  assert!(preview.is_conversation_verified);
  // A preview only reads: the store didn't change.
  assert_eq!(
    bob.store.messages(channel, MessageFilter::All).unwrap().len(),
    stored_before
  );
  settle(&mut [&mut bob]).await;
}

/// Opening a conversation from its notification shows what the notification showed with the link
/// gone (issue #1065): the name and the message come from the store, without a round trip, until
/// the sync stores the message itself.
#[tokio::test]
async fn the_notified_conversation_opens_from_the_store_without_the_network() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let message = alice_says(&mut alice, channel, "lunch at noon?").await;
  let sealed = wake_up_for(&server, &bob, &alice, channel, message);
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  notified::remember(bob.store.as_ref(), &preview).unwrap();

  server.set_offline(bob.client.user_id(), true);
  let notified = notified_conversation(bob.store.as_ref(), channel)
    .unwrap()
    .unwrap();
  assert_eq!(notified.maybe_name.as_deref(), Some("planning"));
  let shown = notified.maybe_message.unwrap();
  assert_eq!(shown.message_id, message);
  assert_eq!(shown.maybe_sender_name.as_deref(), Some("Alice"));
  assert_eq!(
    shown.content,
    NotifiedContent::Text {
      text: "lunch at noon?".into()
    }
  );

  // The sync brought the message: the conversation shows it from the store, the record goes.
  server.set_offline(bob.client.user_id(), false);
  settle(&mut [&mut alice, &mut bob]).await;
  assert!(
    bob
      .store
      .message_by_server_id(channel, message)
      .unwrap()
      .is_some()
  );
  assert_eq!(notified_conversation(bob.store.as_ref(), channel).unwrap(), None);
}

/// A browser rotates its Web Push subscription (`pushsubscriptionchange`, e2ee.md §7): the new one
/// is registered under the same push key, so wake-ups sealed before still open; an unchanged one
/// costs no request.
#[tokio::test]
async fn a_rotated_subscription_is_registered_under_the_same_push_key() {
  let (server, _alice, mut bob, _channel) = channel_with_two().await;
  let device = bob.client.device_id();
  let before = server.push_registration(device).unwrap();
  assert_eq!(
    bob.client.registered_push_provider().unwrap(),
    Some(PushProvider::WebPush)
  );

  assert!(
    !bob
      .client
      .renew_push_token(PushProvider::WebPush, "{}")
      .await
      .unwrap()
  );
  assert!(
    !bob
      .client
      .renew_push_token(PushProvider::Fcm, "other")
      .await
      .unwrap()
  );
  let rotated = r#"{"endpoint":"https://push.example.com/rotated"}"#;
  assert!(
    bob
      .client
      .renew_push_token(PushProvider::WebPush, rotated)
      .await
      .unwrap()
  );

  let after = server.push_registration(device).unwrap();
  assert_eq!(after.token, rotated);
  assert_eq!(after.push_key.as_slice(), before.push_key.as_slice());
  assert!(
    !bob
      .client
      .renew_push_token(PushProvider::WebPush, rotated)
      .await
      .unwrap()
  );
}

/// The apps hand the platform's token over again on every start and whenever a UnifiedPush
/// distributor re-sends its endpoint (issue #826): the push key stays, so wake-ups sealed before
/// still open, and the registration reaches the server again even when it had forgotten it.
#[tokio::test]
async fn a_token_delivered_again_keeps_the_push_key_and_is_sent_again() {
  let (server, _alice, mut bob, _channel) = channel_with_two().await;
  let device = bob.client.device_id();
  let before = server.push_registration(device).unwrap();

  server.forget_push_registration(device);
  let moved = r#"{"endpoint":"https://push.example.com/moved"}"#;
  bob
    .client
    .register_push_keeping_key(PushProvider::WebPush, moved)
    .await
    .unwrap();
  let after = server.push_registration(device).unwrap();
  assert_eq!(after.token, moved);
  assert_eq!(after.push_key.as_slice(), before.push_key.as_slice());

  // Another service starts with a key of its own.
  bob
    .client
    .register_push_keeping_key(PushProvider::Fcm, "fcm-token")
    .await
    .unwrap();
  let other = server.push_registration(device).unwrap();
  assert_ne!(other.push_key.as_slice(), before.push_key.as_slice());
}

/// Issue #1142: what failed keeps nothing half-done, and the app's retry goes through. A first
/// registration's key reaches the device only with the server's answer (issue #826).
#[tokio::test]
async fn a_failed_registration_stays_retryable() {
  let (server, _alice, mut bob, _channel) = channel_with_two().await;
  let (device, user) = (bob.client.device_id(), bob.client.user_id());
  let before = server.push_registration(device).unwrap();

  server.set_rest_failing(user, true);
  let token = r#"{"endpoint":"https://push.example.com/retried"}"#;
  let failed = bob
    .client
    .register_push_keeping_key(PushProvider::WebPush, token)
    .await;
  assert!(failed.is_err());
  assert_eq!(server.push_registration(device).unwrap().token, before.token);

  server.set_rest_failing(user, false);
  bob
    .client
    .register_push_keeping_key(PushProvider::WebPush, token)
    .await
    .unwrap();
  let after = server.push_registration(device).unwrap();
  assert_eq!(after.token, token);
  assert_eq!(after.push_key.as_slice(), before.push_key.as_slice());
}

#[tokio::test]
async fn without_a_session_only_names_are_shown_unless_the_store_has_the_message() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let message = alice_says(&mut alice, channel, "see you").await;
  let sealed = wake_up_for(&server, &bob, &alice, channel, message);

  let preview = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
    .await
    .unwrap();
  assert_eq!(preview.content, PreviewContent::Unavailable);
  assert_eq!(preview.maybe_sender_name.as_deref(), Some("Alice"));
  assert!(!preview.is_conversation_verified);

  settle(&mut [&mut alice, &mut bob]).await;
  let preview = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
    .await
    .unwrap();
  assert_eq!(preview.content, PreviewContent::Text("see you".into()));
  assert!(preview.is_conversation_verified);
}

#[tokio::test]
async fn a_wake_up_naming_another_conversation_is_not_verified() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let message = alice_says(&mut alice, channel, "for the planning channel").await;
  let other = alice
    .client
    .create_channel(alice.space().await, "other")
    .await
    .unwrap();
  // The server claims the planning message belongs to another conversation.
  let sealed = wake_up_for(&server, &bob, &alice, other, message);
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert_eq!(preview.content, PreviewContent::Unavailable);
  assert!(!preview.is_conversation_verified);
  settle(&mut [&mut alice, &mut bob]).await;
}

#[tokio::test]
async fn a_payload_sealed_with_another_key_is_rejected() {
  let (_server, mut alice, mut bob, channel) = channel_with_two().await;
  alice_says(&mut alice, channel, "hi").await;
  let foreign = seal_wakeup(
    &SymmetricKey::generate(&mut rand_core::OsRng),
    b"{}",
    &mut rand_core::OsRng,
  )
  .unwrap();
  assert!(
    push_preview(bob.store.as_ref(), Some(&bob.api), &foreign)
      .await
      .is_err()
  );
  settle(&mut [&mut bob]).await;
}

#[tokio::test]
async fn the_signed_policy_decides_what_a_notification_shows() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let (alice_id, _bob_id) = (alice.client.user_id(), bob.client.user_id());
  alice
    .client
    .publish_roster(&[(alice_id, teamcraft_core::workspace::RosterRole::Owner)])
    .await
    .unwrap();
  let mut policy = teamcraft_proto::WorkspacePolicy::default();
  policy.notifications.push_content = PushContentMode::Sender;
  alice.client.publish_policy(policy).await.unwrap();
  settle(&mut [&mut alice, &mut bob]).await;

  let message = alice_says(&mut alice, channel, "salary talk").await;
  let sealed = wake_up_for(&server, &bob, &alice, channel, message);
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  // Names stay, the text is withheld.
  assert_eq!(preview.content, PreviewContent::Unavailable);
  assert_eq!(preview.maybe_sender_name.as_deref(), Some("Alice"));
  assert_eq!(preview.maybe_gap, Some(PreviewGap::WorkspacePolicy));
  settle(&mut [&mut bob]).await;
}

/// A first direct message from somebody Bob never shared a conversation with, while Bob's app was
/// closed: neither the conversation, the sender's name nor the keys are on the device. The
/// preview falls back to what it knows and says why; the app's catch-up then shows it all.
#[tokio::test]
async fn a_first_direct_message_shows_after_the_app_caught_the_conversation_up() {
  let (server, _alice, mut bob, _channel) = channel_with_two().await;
  let mut carol = Peer::enroll(&server, "Carol").await;
  let dm = carol.client.open_dm(bob.client.user_id()).await.unwrap();
  let message = carol_says(&mut carol, dm, "are you around?").await;
  let sealed = wake_up_for(&server, &bob, &carol, dm, message);

  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  // Never dropped: a notification still comes, it just can't say more yet.
  assert_eq!(preview.content, PreviewContent::Unavailable);
  assert_eq!(preview.maybe_gap, Some(PreviewGap::NotDecrypted));
  assert!(!preview.is_conversation_verified);
  assert!(preview.needs_catch_up());

  bob.client.catch_up_for_push(dm).await.unwrap();
  let preview = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
    .await
    .unwrap();
  assert_eq!(preview.content, PreviewContent::Text("are you around?".into()));
  assert_eq!(preview.maybe_sender_name.as_deref(), Some("Carol"));
  // Named after the other person only: a ring showed "Carol, Bob" on Bob's phone.
  assert_eq!(preview.maybe_conversation_name.as_deref(), Some("Carol"));
  assert!(preview.is_direct);
  assert!(preview.is_conversation_verified);
  assert_eq!(preview.maybe_gap, None);
  assert!(!preview.needs_catch_up());
  settle(&mut [&mut carol, &mut bob]).await;
}

#[tokio::test]
async fn without_a_session_the_preview_says_so() {
  let (server, mut alice, bob, channel) = channel_with_two().await;
  let message = alice_says(&mut alice, channel, "later").await;
  let sealed = wake_up_for(&server, &bob, &alice, channel, message);
  let preview = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
    .await
    .unwrap();
  assert_eq!(preview.maybe_gap, Some(PreviewGap::NoSession));
  assert_eq!(preview.maybe_sender_name.as_deref(), Some("Alice"));
}

#[tokio::test]
async fn the_device_setting_shows_less_than_the_policy_allows() {
  let (server, mut alice, bob, channel) = channel_with_two().await;
  let message = alice_says(&mut alice, channel, "private").await;
  let sealed = wake_up_for(&server, &bob, &alice, channel, message);
  assert_eq!(device_push_content(bob.store.as_ref()), PushContentMode::Full);

  save_device_push_content(bob.store.as_ref(), &PushContentMode::Sender).unwrap();
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert_eq!(preview.content, PreviewContent::Unavailable);
  assert_eq!(preview.maybe_sender_name.as_deref(), Some("Alice"));
  assert_eq!(preview.maybe_gap, Some(PreviewGap::DeviceSetting));
  // Withheld on purpose: nothing to catch up.
  assert!(!preview.needs_catch_up());

  save_device_push_content(bob.store.as_ref(), &PushContentMode::Generic).unwrap();
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert!(preview.maybe_sender_name.is_none() && preview.maybe_conversation_name.is_none());
}

/// The server can't tell a reaction from a message (both are encrypted) and wakes the device for
/// each (issue #1249): only a message may read as one.
#[tokio::test]
async fn every_kind_of_wake_up_ends_on_its_own_path() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let target = alice.client.send_text(channel, None, "lunch?").await.unwrap();
  let opened = |server: &FakeServer, alice: &Peer, bob: &Peer| {
    let newest = alice
      .store
      .messages(channel, MessageFilter::All)
      .unwrap()
      .iter()
      .filter_map(|message| message.maybe_server_id)
      .max()
      .unwrap();
    wake_up_for(server, bob, alice, channel, newest)
  };

  let sealed = opened(&server, &alice, &bob);
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert_eq!(preview.content, PreviewContent::Text("lunch?".into()));
  assert_eq!(preview.maybe_gap, None);

  alice.client.react(channel, target, "x", true).await.unwrap();
  assert_hidden(&bob, &opened(&server, &alice, &bob)).await;
  alice
    .client
    .edit_message(channel, target, "lunch!")
    .await
    .unwrap();
  assert_hidden(&bob, &opened(&server, &alice, &bob)).await;
  alice.client.set_pinned(channel, target, true).await.unwrap();
  assert_hidden(&bob, &opened(&server, &alice, &bob)).await;
  alice.client.delete_message(channel, target).await.unwrap();
  assert_hidden(&bob, &opened(&server, &alice, &bob)).await;

  // A system note: somebody else was added.
  let carol = Peer::enroll(&server, "Carol").await;
  alice
    .client
    .add_member(channel, carol.client.user_id())
    .await
    .unwrap();
  let sealed = opened(&server, &alice, &bob);
  assert_hidden_or_needs_keys(&mut bob, channel, &sealed).await;

  // Pictures without a caption: what the app sends is a text message with an empty body.
  let picture = |name: &str| OutgoingFile {
    file_name: name.into(),
    media_type: "image/png".into(),
    content: vec![1, 2, 3],
  };
  alice
    .client
    .send_files(channel, None, "", vec![picture("a.png"), picture("b.png")])
    .await
    .unwrap();
  let sealed = opened(&server, &alice, &bob);
  bob.client.catch_up_for_push(channel).await.unwrap();
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert_eq!(preview.maybe_gap, None);
  assert!(matches!(
    preview.content,
    PreviewContent::File {
      kind: AttachmentKind::Image,
      ..
    }
  ));
}

/// A push that overtakes the commit it needs (a member was added, the key rotated): not readable
/// by the fetch alone, readable after the app caught the conversation up.
#[tokio::test]
async fn a_push_before_the_commit_it_needs_reads_after_the_catch_up() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let carol = Peer::enroll(&server, "Carol").await;
  alice
    .client
    .add_member(channel, carol.client.user_id())
    .await
    .unwrap();
  alice
    .client
    .remove_member(channel, carol.client.user_id())
    .await
    .unwrap();
  let message = alice_says(&mut alice, channel, "after the rotation").await;
  let sealed = wake_up_for(&server, &bob, &alice, channel, message);

  let before = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert_eq!(before.maybe_gap, Some(PreviewGap::NotDecrypted));
  assert!(before.needs_catch_up());

  bob.client.catch_up_for_push(channel).await.unwrap();
  let after = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert_eq!(after.content, PreviewContent::Text("after the rotation".into()));
  assert_eq!(after.maybe_gap, None);
}

/// Being added is the one change its subject hears of; everybody else's device stays quiet.
#[tokio::test]
async fn being_added_still_shows_while_others_being_added_does_not() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let mut carol = Peer::enroll(&server, "Carol").await;
  carol
    .client
    .register_push(PushProvider::WebPush, "{}")
    .await
    .unwrap();
  alice
    .client
    .add_member(channel, carol.client.user_id())
    .await
    .unwrap();
  let added = alice
    .store
    .messages(channel, MessageFilter::All)
    .unwrap()
    .iter()
    .filter_map(|message| message.maybe_server_id)
    .max()
    .unwrap();

  carol.client.catch_up_for_push(channel).await.unwrap();
  let sealed = wake_up_for(&server, &carol, &alice, channel, added);
  let preview = push_preview(carol.store.as_ref(), Some(&carol.api), &sealed)
    .await
    .unwrap();
  assert_eq!(preview.maybe_gap, Some(PreviewGap::AddedYou));
  assert!(preview.is_conversation_verified);

  bob.client.catch_up_for_push(channel).await.unwrap();
  assert_hidden(&bob, &wake_up_for(&server, &bob, &alice, channel, added)).await;
}

/// A mention on the notes reaches the member it names as "mentioned you in the notes", with the
/// page to open; everybody else's device stays quiet, as for any page edit (issue #2361).
#[tokio::test]
async fn a_mention_in_the_notes_shows_only_to_the_member_it_names() {
  let (server, mut alice, mut bob, channel) = channel_with_two().await;
  let mut carol = Peer::enroll(&server, "Carol").await;
  alice
    .client
    .add_member(channel, carol.client.user_id())
    .await
    .unwrap();
  carol
    .client
    .register_push(PushProvider::WebPush, "{}")
    .await
    .unwrap();
  let page = teamcraft_proto::CanvasPageId::parse("a1").unwrap();
  alice
    .client
    .send_canvas_update(
      channel,
      Some(page.clone()),
      vec![1, 2, 3],
      false,
      vec![bob.client.user_id()],
    )
    .await
    .unwrap();
  let edit = alice
    .store
    .messages(channel, MessageFilter::All)
    .unwrap()
    .iter()
    .filter_map(|message| message.maybe_server_id)
    .max()
    .unwrap();

  bob.client.catch_up_for_push(channel).await.unwrap();
  let sealed = wake_up_for(&server, &bob, &alice, channel, edit);
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
    .await
    .unwrap();
  assert_eq!(preview.maybe_gap, Some(PreviewGap::MentionedInNotes));
  assert_eq!(
    preview.content,
    PreviewContent::Unavailable,
    "never the page's text"
  );
  // Who mentioned them, and that it is in the notes, is said only as far as the content policy goes.
  let sender_only = preview
    .clone()
    .limited_by(&PushContentMode::Sender, PreviewGap::WorkspacePolicy);
  assert_eq!(sender_only.maybe_gap, Some(PreviewGap::WorkspacePolicy));
  assert_eq!(sender_only.maybe_sender_name, preview.maybe_sender_name);
  let generic = preview
    .clone()
    .limited_by(&PushContentMode::Generic, PreviewGap::DeviceSetting);
  assert_eq!(generic.maybe_gap, Some(PreviewGap::DeviceSetting));
  assert!(generic.maybe_sender_name.is_none() && generic.maybe_conversation_name.is_none());
  assert_eq!(preview.maybe_notes.and_then(|notes| notes.maybe_page), Some(page));

  carol.client.catch_up_for_push(channel).await.unwrap();
  assert_hidden(&carol, &wake_up_for(&server, &carol, &alice, channel, edit)).await;
}

/// Read on another device: the record says so as soon as this device has fetched it.
#[tokio::test]
async fn a_message_past_the_read_position_counts_as_read() {
  let (_server, mut alice, mut bob, channel) = channel_with_two().await;
  let first = alice_says(&mut alice, channel, "first").await;
  let second = alice_says(&mut alice, channel, "second").await;
  let wake_up = |message| PushWakeUp {
    kind: PushKind::Message,
    conversation_id: channel,
    maybe_message_id: Some(message),
    maybe_sender_id: Some(alice.client.user_id()),
    is_urgent: false,
    maybe_thread_id: None,
    maybe_call_id: None,
    maybe_sent_at: None,
    maybe_meeting: None,
    maybe_message: None,
  };
  assert!(!is_read(bob.store.as_ref(), &wake_up(first)));

  bob.client.catch_up_for_push(channel).await.unwrap();
  bob
    .api
    .set_read_position(channel, &SetReadPositionRequest { message_id: first })
    .await
    .unwrap();
  bob.client.catch_up_for_push(channel).await.unwrap();
  assert!(is_read(bob.store.as_ref(), &wake_up(first)));
  assert!(!is_read(bob.store.as_ref(), &wake_up(second)));
  // A thread has its own read position: not this one.
  let in_thread = PushWakeUp {
    maybe_thread_id: Some(teamcraft_proto::ThreadId::from_snowflake(first.snowflake())),
    ..wake_up(first)
  };
  assert!(!is_read(bob.store.as_ref(), &in_thread));
}

/// A key rotated with the change: the fetch can't read it yet, the catch-up can; then it is hidden.
async fn assert_hidden_or_needs_keys(bob: &mut Peer, channel: ConversationId, sealed: &[u8]) {
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), sealed)
    .await
    .unwrap();
  if preview.needs_catch_up() {
    bob.client.catch_up_for_push(channel).await.unwrap();
  }
  assert_hidden(bob, sealed).await;
}

async fn assert_hidden(bob: &Peer, sealed: &[u8]) {
  let preview = push_preview(bob.store.as_ref(), Some(&bob.api), sealed)
    .await
    .unwrap();
  assert_eq!(preview.maybe_gap, Some(PreviewGap::Hidden));
  assert_eq!(preview.content, PreviewContent::Unavailable);
  // Doesn't read as a failure: nothing to catch up, and it can be told apart for the app.
  assert!(!preview.needs_catch_up());
}

/// The message in the wake-up (issue #1670): read without a token or a connection, checked like a
/// fetched one, and every failure goes the way a push without it goes.
mod message_in_the_wake_up {
  use super::*;

  use teamcraft_core::push_guard;
  use teamcraft_proto::{ListMessagesQuery, MessageResponse, PushedMessage, UserId};

  #[tokio::test]
  async fn it_shows_without_a_session_or_the_network() {
    let (server, mut alice, bob, channel) = channel_with_two().await;
    let message = alice_says(&mut alice, channel, "lunch at noon?").await;
    let stored = stored(&alice, channel, message).await;
    let sealed = carrying(&server, &bob, &stored, pushed(&stored));
    server.set_offline(bob.client.user_id(), true);

    let preview = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert_eq!(preview.content, PreviewContent::Text("lunch at noon?".into()));
    assert_eq!(preview.maybe_gap, None);
    assert!(preview.is_conversation_verified);
    // Nothing for the server to add: the engine asks for no token and fetches nothing.
    assert!(!preview.needs_server());
    assert!(!preview.needs_catch_up());
  }

  #[tokio::test]
  async fn before_the_commit_it_needs_it_goes_to_the_fetch_and_the_catch_up() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let carol = Peer::enroll(&server, "Carol").await;
    let carol_id = carol.client.user_id();
    alice.client.add_member(channel, carol_id).await.unwrap();
    alice.client.remove_member(channel, carol_id).await.unwrap();
    let message = alice_says(&mut alice, channel, "after the rotation").await;
    let stored = stored(&alice, channel, message).await;
    let sealed = carrying(&server, &bob, &stored, pushed(&stored));

    // The store's look: a key this device doesn't hold yet reads as no message at all, so the
    // engine fetches as it did before.
    let store_only = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert_eq!(store_only.maybe_gap, Some(PreviewGap::NoSession));
    assert!(store_only.needs_server());
    let fetched = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
      .await
      .unwrap();
    assert_eq!(fetched.maybe_gap, Some(PreviewGap::NotDecrypted));
    assert!(fetched.needs_catch_up());

    bob.client.catch_up_for_push(channel).await.unwrap();
    server.set_offline(bob.client.user_id(), true);
    let after = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert_eq!(after.content, PreviewContent::Text("after the rotation".into()));
  }

  #[tokio::test]
  async fn a_ciphertext_under_another_sender_or_message_is_not_shown_from_the_wake_up() {
    let (server, mut alice, bob, channel) = channel_with_two().await;
    let first = alice_says(&mut alice, channel, "the real one").await;
    let second = alice_says(&mut alice, channel, "swapped in").await;
    let first = stored(&alice, channel, first).await;
    let second = stored(&alice, channel, second).await;

    // The server names the first message but carries the second's ciphertext with the first's
    // client ID: the signature binds the client ID, so it doesn't open.
    let swapped = PushedMessage {
      client_message_id: first.client_message_id,
      ..pushed(&second)
    };
    let sealed = carrying(&server, &bob, &first, swapped);
    let without_session = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert_eq!(without_session.content, PreviewContent::Unavailable);
    assert!(!without_session.is_conversation_verified);
    // The fetch still finds the real message.
    let fetched = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
      .await
      .unwrap();
    assert_eq!(fetched.content, PreviewContent::Text("the real one".into()));

    // A sender it doesn't come from.
    let other_sender = MessageResponse {
      sender_user_id: bob.client.user_id(),
      ..first.clone()
    };
    let sealed = carrying(&server, &bob, &other_sender, pushed(&first));
    let preview = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert_eq!(preview.content, PreviewContent::Unavailable);
  }

  #[tokio::test]
  async fn a_ciphertext_named_for_another_conversation_is_not_shown() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let other = alice
      .client
      .create_channel(alice.space().await, "other")
      .await
      .unwrap();
    alice
      .client
      .add_member(other, bob.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let message = alice_says(&mut alice, channel, "for the planning channel").await;
    let stored = stored(&alice, channel, message).await;
    let elsewhere = MessageResponse {
      conversation_id: other,
      ..stored.clone()
    };
    let sealed = carrying(&server, &bob, &elsewhere, pushed(&stored));
    let preview = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert_eq!(preview.content, PreviewContent::Unavailable);
    assert!(!preview.is_conversation_verified);
  }

  /// A push delivered again (a gateway's replay, a retry) and the sync that brings the message
  /// later: one notification, and the store then shows the same text.
  #[tokio::test]
  async fn a_message_read_from_the_wake_up_is_announced_once() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let message = alice_says(&mut alice, channel, "only once").await;
    let stored = stored(&alice, channel, message).await;
    let sealed = carrying(&server, &bob, &stored, pushed(&stored));

    let first = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert!(!push_guard::is_duplicate(bob.store.as_ref(), &first.wake_up).unwrap());
    let again = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert!(push_guard::is_duplicate(bob.store.as_ref(), &again.wake_up).unwrap());

    settle(&mut [&mut alice, &mut bob]).await;
    let synced = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert_eq!(synced.content, first.content);
    assert!(push_guard::is_duplicate(bob.store.as_ref(), &synced.wake_up).unwrap());
  }

  /// What the server stores for the message, as a fetch returns it.
  async fn stored(sender: &Peer, channel: ConversationId, message: MessageId) -> MessageResponse {
    sender
      .api
      .list_messages(channel, &ListMessagesQuery::default())
      .await
      .unwrap()
      .messages
      .into_iter()
      .find(|stored| stored.id == message)
      .unwrap()
  }

  fn pushed(message: &MessageResponse) -> PushedMessage {
    PushedMessage {
      client_message_id: message.client_message_id,
      sender_device_id: message.sender_device_id,
      content_key_id: message.content_key_id.clone(),
      ciphertext: message.ciphertext.clone(),
    }
  }

  /// Seals what the server pushes for `named` with `carried` inside, padded as it pads.
  fn carrying(server: &FakeServer, bob: &Peer, named: &MessageResponse, carried: PushedMessage) -> Vec<u8> {
    let registration = server.push_registration(bob.client.device_id()).unwrap();
    let key = SymmetricKey::from_slice(registration.push_key.as_slice()).unwrap();
    let sender: UserId = named.sender_user_id;
    let wake_up = PushWakeUp {
      maybe_message: Some(carried),
      ..PushWakeUp::for_message(PushKind::Message, named.conversation_id, named.id, sender, false)
    };
    teamcraft_crypto::push::seal_wakeup_padded(
      &key,
      &serde_json::to_vec(&wake_up).unwrap(),
      2048,
      &mut rand_core::OsRng,
    )
    .unwrap()
  }
}

async fn channel_with_two() -> (FakeServer, Peer, Peer, ConversationId) {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let channel = alice
    .client
    .create_channel(alice.space().await, "planning")
    .await
    .unwrap();
  alice
    .client
    .add_member(channel, bob.client.user_id())
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob]).await;
  bob
    .client
    .register_push(PushProvider::WebPush, "{}")
    .await
    .unwrap();
  (server, alice, bob, channel)
}

async fn alice_says(alice: &mut Peer, channel: ConversationId, text: &str) -> MessageId {
  carol_says(alice, channel, text).await
}

async fn carol_says(sender: &mut Peer, channel: ConversationId, text: &str) -> MessageId {
  sender.client.send_text(channel, None, text).await.unwrap();
  sender
    .store
    .messages(channel, MessageFilter::TopLevel)
    .unwrap()
    .last()
    .and_then(|message| message.maybe_server_id)
    .unwrap()
}

/// Seals what the server would push for Alice's message.
fn wake_up_for(
  server: &FakeServer,
  bob: &Peer,
  alice: &Peer,
  channel: ConversationId,
  message: MessageId,
) -> Vec<u8> {
  let registration = server.push_registration(bob.client.device_id()).unwrap();
  let key = SymmetricKey::from_slice(registration.push_key.as_slice()).unwrap();
  let wake_up = PushWakeUp {
    kind: PushKind::Message,
    conversation_id: channel,
    maybe_message_id: Some(message),
    maybe_sender_id: Some(alice.client.user_id()),
    is_urgent: false,
    maybe_thread_id: None,
    maybe_call_id: None,
    maybe_sent_at: None,
    maybe_meeting: None,
    maybe_message: None,
  };
  seal_wakeup(
    &key,
    &serde_json::to_vec(&wake_up).unwrap(),
    &mut rand_core::OsRng,
  )
  .unwrap()
}

/// Device tokens sealed for the push gateway (docs/push-gateway.md): the server only ever holds a
/// blob that the gateway opens for this one server.
mod sealed_tokens {
  use super::*;

  use base64::Engine as _;
  use base64::engine::general_purpose::URL_SAFE_NO_PAD;
  use teamcraft_core::api::fake::FAKE_GATEWAY_TOKEN_SEED;
  use teamcraft_crypto::push_gateway::{BoundToken, open_bound_token};
  use teamcraft_proto::{BOUND_TOKEN_PREFIX, PushGatewayBinding};

  const SERVER_ID: &str = "0123456789abcdef0123456789abcdef";
  const APNS_TOKEN: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

  fn through_gateway(server: &FakeServer, providers: Vec<PushProvider>) {
    server.set_push_gateway(Some(PushGatewayBinding {
      url: "https://gateway.example.com".into(),
      server_id: SERVER_ID.into(),
      providers,
    }));
  }

  /// What the gateway would learn from the registration.
  fn opened(server: &FakeServer, peer: &Peer) -> BoundToken {
    let registration = server.push_registration(peer.client.device_id()).unwrap();
    let blob = URL_SAFE_NO_PAD
      .decode(registration.token.strip_prefix(BOUND_TOKEN_PREFIX).unwrap())
      .unwrap();
    open_bound_token(&FAKE_GATEWAY_TOKEN_SEED, &blob).unwrap()
  }

  #[tokio::test]
  async fn the_server_gets_a_sealed_token_bound_to_itself_never_the_raw_one() {
    let server = FakeServer::new();
    let mut bob = Peer::enroll(&server, "Bob").await;
    through_gateway(&server, vec![PushProvider::Apns, PushProvider::Fcm]);

    bob
      .client
      .register_push(PushProvider::Apns, APNS_TOKEN)
      .await
      .unwrap();

    let registration = server.push_registration(bob.client.device_id()).unwrap();
    assert!(registration.token.starts_with(BOUND_TOKEN_PREFIX));
    assert!(!registration.token.contains(APNS_TOKEN));
    let bound = opened(&server, &bob);
    assert_eq!(bound.token, APNS_TOKEN);
    assert_eq!(bound.provider, "apns");
    assert_eq!(bound.server_id, SERVER_ID);
    let now = i64::try_from(bound.expires_at_ms).unwrap();
    assert!(now > 0);
    settle(&mut [&mut bob]).await;
  }

  #[tokio::test]
  async fn self_built_apps_give_servers_without_a_gateway_the_raw_token() {
    let server = FakeServer::new();
    let mut bob = Peer::enroll(&server, "Bob").await;

    bob
      .client
      .register_push(PushProvider::Fcm, "fcm-token")
      .await
      .unwrap();
    assert_eq!(
      server.push_registration(bob.client.device_id()).unwrap().token,
      "fcm-token"
    );

    // A gateway for FCM only: APNs goes to Apple directly, and Web Push never uses it.
    through_gateway(&server, vec![PushProvider::Fcm]);
    bob
      .client
      .register_push(PushProvider::Apns, APNS_TOKEN)
      .await
      .unwrap();
    assert_eq!(
      server.push_registration(bob.client.device_id()).unwrap().token,
      APNS_TOKEN
    );
    bob
      .client
      .register_push(PushProvider::WebPush, "{}")
      .await
      .unwrap();
    assert_eq!(
      server.push_registration(bob.client.device_id()).unwrap().token,
      "{}"
    );
    settle(&mut [&mut bob]).await;
  }

  #[tokio::test]
  async fn the_token_is_sealed_again_only_when_due_keeping_the_push_key() {
    let server = FakeServer::new();
    let mut bob = Peer::enroll(&server, "Bob").await;
    through_gateway(&server, vec![PushProvider::Apns]);
    bob
      .client
      .register_push(PushProvider::Apns, APNS_TOKEN)
      .await
      .unwrap();
    let first = server.push_registration(bob.client.device_id()).unwrap();

    // Nothing is due right after registering.
    assert!(!bob.client.refresh_push().await.unwrap());
    assert_eq!(
      server.push_registration(bob.client.device_id()).unwrap().token,
      first.token
    );

    // Sealed longer ago than the setting allows: a new blob, the same push key, the old blob revoked.
    bob.client.set_push_reseal_after(std::time::Duration::ZERO);
    assert!(bob.client.refresh_push().await.unwrap());
    let second = server.push_registration(bob.client.device_id()).unwrap();
    assert_ne!(second.token, first.token);
    assert_eq!(second.push_key, first.push_key);
    assert_eq!(opened(&server, &bob).token, APNS_TOKEN);
    let old_blob = URL_SAFE_NO_PAD
      .decode(first.token.strip_prefix(BOUND_TOKEN_PREFIX).unwrap())
      .unwrap();
    assert_eq!(server.revoked_gateway_tokens(), vec![old_blob]);
    settle(&mut [&mut bob]).await;
  }

  #[tokio::test]
  async fn a_server_that_changes_how_it_sends_has_the_registration_redone() {
    let server = FakeServer::new();
    let mut bob = Peer::enroll(&server, "Bob").await;
    bob
      .client
      .register_push(PushProvider::Apns, APNS_TOKEN)
      .await
      .unwrap();
    assert!(!bob.client.refresh_push().await.unwrap());

    // The server moves to a gateway: the raw token is replaced by a sealed one.
    through_gateway(&server, vec![PushProvider::Apns]);
    assert!(bob.client.refresh_push().await.unwrap());
    assert_eq!(opened(&server, &bob).token, APNS_TOKEN);

    // Another server ID (the server's key changed): sealed again for the new one.
    server.set_push_gateway(Some(PushGatewayBinding {
      url: "https://gateway.example.com".into(),
      server_id: "ffffffffffffffffffffffffffffffff".into(),
      providers: vec![PushProvider::Apns],
    }));
    assert!(bob.client.refresh_push().await.unwrap());
    assert_eq!(
      opened(&server, &bob).server_id,
      "ffffffffffffffffffffffffffffffff"
    );
    settle(&mut [&mut bob]).await;
  }

  #[tokio::test]
  async fn leaving_the_server_ends_the_sealed_token_at_the_gateway() {
    let server = FakeServer::new();
    let mut bob = Peer::enroll(&server, "Bob").await;
    through_gateway(&server, vec![PushProvider::Apns]);
    bob
      .client
      .register_push(PushProvider::Apns, APNS_TOKEN)
      .await
      .unwrap();
    let blob = URL_SAFE_NO_PAD
      .decode(
        server
          .push_registration(bob.client.device_id())
          .unwrap()
          .token
          .strip_prefix(BOUND_TOKEN_PREFIX)
          .unwrap(),
      )
      .unwrap();

    bob.client.unregister_push().await.unwrap();

    assert!(server.push_registration(bob.client.device_id()).is_none());
    assert_eq!(server.revoked_gateway_tokens(), vec![blob]);
    // Nothing is left to renew.
    assert!(!bob.client.refresh_push().await.unwrap());
    settle(&mut [&mut bob]).await;
  }

  #[tokio::test]
  async fn an_app_built_for_a_gateway_never_hands_out_its_raw_token() {
    let server = FakeServer::new();
    let mut bob = Peer::enroll_with_settings(
      &server,
      "Bob",
      ClientSettings {
        maybe_push_gateway_url: Some("https://store-app-gateway.example.com".into()),
        ..settings()
      },
    )
    .await;
    // The server names no gateway (or none for this provider): no registration at all.
    for providers in [None, Some(vec![PushProvider::Fcm])] {
      server.set_push_gateway(providers.map(|providers| PushGatewayBinding {
        url: "https://gateway.example.com".into(),
        server_id: SERVER_ID.into(),
        providers,
      }));
      assert!(
        bob
          .client
          .register_push(PushProvider::Apns, APNS_TOKEN)
          .await
          .is_err()
      );
      assert!(server.push_registration(bob.client.device_id()).is_none());
    }

    // Registered sealed, then the server stops naming a gateway: the sealed registration stays,
    // it is not replaced by the raw token.
    through_gateway(&server, vec![PushProvider::Apns]);
    bob
      .client
      .register_push(PushProvider::Apns, APNS_TOKEN)
      .await
      .unwrap();
    server.set_push_gateway(None);
    assert!(bob.client.refresh_push().await.is_err());
    let registered = server.push_registration(bob.client.device_id()).unwrap().token;
    assert!(registered.starts_with(BOUND_TOKEN_PREFIX), "{registered}");
    assert!(server.revoked_gateway_tokens().is_empty());
    settle(&mut [&mut bob]).await;
  }

  #[tokio::test]
  async fn the_gateway_an_app_was_built_for_wins_over_the_one_the_server_names() {
    let server = FakeServer::new();
    // The fake gateway answers for any URL; the server's own URL would be gateway.example.com.
    let mut bob = Peer::enroll_with_settings(
      &server,
      "Bob",
      ClientSettings {
        maybe_push_gateway_url: Some("https://store-app-gateway.example.com".into()),
        ..settings()
      },
    )
    .await;
    through_gateway(&server, vec![PushProvider::Apns]);
    bob
      .client
      .register_push(PushProvider::Apns, APNS_TOKEN)
      .await
      .unwrap();
    bob.client.unregister_push().await.unwrap();

    assert_eq!(
      server.revoked_gateway_urls(),
      vec!["https://store-app-gateway.example.com".to_owned()]
    );
    settle(&mut [&mut bob]).await;
  }
}

/// The iOS notification extension's probe (issue #839, e2ee.md §7.2): it catches the conversation
/// up on a throwaway overlay through a read-only API, so the text shows again after key changes and
/// in new conversations while nothing is saved and nothing is sent.
mod probe {
  use super::*;

  use teamcraft_core::api::ReadOnlyApi;
  use teamcraft_core::clock::SystemClock;
  use teamcraft_core::push_probe::{PROBE_OVERLAY_BYTES, ProbeReport, probe_push};
  use teamcraft_core::store::{MemoryStore, MessageContent, OverlayStore, Table};
  use teamcraft_proto::{ListMessagesQuery, ListMlsMessagesQuery};

  /// Everything the store holds, written out: a probe leaves it exactly as it was.
  fn everything(store: &MemoryStore, conversations: &[ConversationId]) -> String {
    let tables: Vec<_> = Table::ALL
      .iter()
      .map(|table| store.list(*table).unwrap())
      .collect();
    let messages: Vec<_> = conversations
      .iter()
      .map(|conversation| store.messages(*conversation, MessageFilter::All).unwrap())
      .collect();
    format!("{tables:?}{messages:?}")
  }

  /// What the server holds that a catch-up could change: the conversation's MLS queue and messages,
  /// the device's key packages and its read position.
  async fn server_side(server: &FakeServer, bob: &Peer, conversation: ConversationId) -> String {
    let queue = bob
      .api
      .list_mls_messages(conversation, &ListMlsMessagesQuery::default())
      .await
      .map(|page| page.messages.len());
    let messages = bob
      .api
      .list_messages(conversation, &ListMessagesQuery::default())
      .await
      .map(|page| page.messages.len());
    let key_packages = bob
      .api
      .key_package_status(bob.client.device_id())
      .await
      .map(|status| format!("{status:?}"));
    let read = server.read_position(conversation, bob.client.user_id());
    format!("{queue:?} {messages:?} {key_packages:?} {read:?}")
  }

  /// Bob's extension opens the push: the probe's preview, with the store and the server checked
  /// before and after.
  async fn probed(
    server: &FakeServer,
    bob: &Peer,
    conversation: ConversationId,
    sealed: &[u8],
  ) -> (teamcraft_core::push_preview::PushPreview, ProbeReport) {
    let conversations = [conversation];
    let stored_before = everything(&bob.store, &conversations);
    let server_before = server_side(server, bob, conversation).await;
    let overlay = OverlayStore::new(bob.store.as_ref(), PROBE_OVERLAY_BYTES);
    let (preview, report) = probe_push(
      bob.api.clone(),
      &overlay,
      Box::new(SystemClock),
      settings(),
      sealed,
    )
    .await
    .unwrap()
    .unwrap();
    drop(overlay);
    assert_eq!(
      everything(&bob.store, &conversations),
      stored_before,
      "the probe wrote to the store"
    );
    assert_eq!(
      server_side(server, bob, conversation).await,
      server_before,
      "the probe changed something on the server"
    );
    (preview, report)
  }

  #[tokio::test]
  async fn a_first_direct_message_shows_without_the_app() {
    let (server, _alice, mut bob, _channel) = channel_with_two().await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    let dm = carol.client.open_dm(bob.client.user_id()).await.unwrap();
    let message = carol_says(&mut carol, dm, "are you around?").await;
    let sealed = wake_up_for(&server, &bob, &carol, dm, message);
    let preview = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
      .await
      .unwrap();
    assert!(preview.needs_catch_up());

    let (preview, _) = probed(&server, &bob, dm, &sealed).await;
    assert_eq!(preview.content, PreviewContent::Text("are you around?".into()));
    assert_eq!(preview.maybe_sender_name.as_deref(), Some("Carol"));
    assert_eq!(preview.maybe_conversation_name.as_deref(), Some("Carol"));
    assert_eq!(preview.maybe_gap, None);
    assert!(preview.is_conversation_verified);

    // The welcome is still there for the app: its key package wasn't spent.
    bob.client.catch_up_for_push(dm).await.unwrap();
    let preview = push_preview::<FakeServerApi>(bob.store.as_ref(), None, &sealed)
      .await
      .unwrap();
    assert_eq!(preview.content, PreviewContent::Text("are you around?".into()));
    settle(&mut [&mut carol, &mut bob]).await;
  }

  /// A member added and removed again: two commits and a new content key the extension's fetch
  /// alone can't read.
  #[tokio::test]
  async fn a_message_after_a_rotation_and_a_removal_shows_without_the_app() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let carol = Peer::enroll(&server, "Carol").await;
    alice
      .client
      .add_member(channel, carol.client.user_id())
      .await
      .unwrap();
    alice
      .client
      .remove_member(channel, carol.client.user_id())
      .await
      .unwrap();
    let message = alice_says(&mut alice, channel, "after the rotation").await;
    let sealed = wake_up_for(&server, &bob, &alice, channel, message);
    let before = push_preview(bob.store.as_ref(), Some(&bob.api), &sealed)
      .await
      .unwrap();
    assert_eq!(before.maybe_gap, Some(PreviewGap::NotDecrypted));
    let epoch = bob.client.mls_epoch(channel).unwrap();

    let (preview, _) = probed(&server, &bob, channel, &sealed).await;
    assert_eq!(preview.content, PreviewContent::Text("after the rotation".into()));
    assert_eq!(preview.maybe_gap, None);
    assert_eq!(
      bob.client.mls_epoch(channel).unwrap(),
      epoch,
      "the app's group is where it was"
    );

    // The app follows the same commits afterwards.
    bob.client.catch_up_for_push(channel).await.unwrap();
    assert!(bob.client.mls_epoch(channel).unwrap() > epoch);
    assert_eq!(
      bob.texts(channel).last().map(String::as_str),
      Some("after the rotation")
    );
    settle(&mut [&mut alice, &mut bob]).await;
  }

  /// A member added "from joining on": the commit that adds Carol comes with the message.
  #[tokio::test]
  async fn a_message_after_a_member_was_added_shows_without_the_app() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let carol = Peer::enroll(&server, "Carol").await;
    alice
      .client
      .add_member(channel, carol.client.user_id())
      .await
      .unwrap();
    let message = alice_says(&mut alice, channel, "welcome carol").await;
    let sealed = wake_up_for(&server, &bob, &alice, channel, message);

    let (preview, _) = probed(&server, &bob, channel, &sealed).await;
    assert_eq!(preview.content, PreviewContent::Text("welcome carol".into()));
    assert_eq!(preview.maybe_gap, None);
    settle(&mut [&mut alice, &mut bob]).await;
  }

  /// A message from a device of Alice's that Bob never saw.
  #[tokio::test]
  async fn a_message_from_a_senders_new_device_shows_without_the_app() {
    let (server, mut alice, mut bob, channel) = channel_with_two().await;
    let mut laptop = common::link_device(&mut alice).await;
    // The laptop asks to be added, Alice's phone adds it (Bob's app doesn't run meanwhile).
    let _gateway = laptop.connect_gateway().await.unwrap();
    alice.client.full_sync().await.unwrap();
    alice.client.apply_pending_changes().await.unwrap();
    settle(&mut [&mut alice]).await;
    laptop.full_sync().await.unwrap();
    assert_eq!(
      laptop.group_access(channel).unwrap(),
      teamcraft_core::GroupAccess::Member
    );
    laptop.send_text(channel, None, "from my laptop").await.unwrap();
    let message = laptop
      .store()
      .messages(channel, MessageFilter::TopLevel)
      .unwrap()
      .into_iter()
      .find(
        |message| matches!(&message.content, MessageContent::Text { body, .. } if body == "from my laptop"),
      )
      .and_then(|message| message.maybe_server_id)
      .unwrap();
    let sealed = wake_up_for(&server, &bob, &alice, channel, message);

    let (preview, _) = probed(&server, &bob, channel, &sealed).await;
    assert_eq!(preview.content, PreviewContent::Text("from my laptop".into()));
    assert_eq!(preview.maybe_gap, None);
    settle(&mut [&mut alice, &mut bob]).await;
  }

  /// Whatever a catch-up tries to change on the server is refused before it is sent: the inner API
  /// never sees the call.
  #[tokio::test]
  async fn the_read_only_api_refuses_every_change_before_it_reaches_the_server() {
    let (server, _alice, bob, channel) = channel_with_two().await;
    let api = ReadOnlyApi::new(bob.api.clone());
    let user = bob.client.user_id();
    let calls_before = server.rest_call_count(user);
    let position = SetReadPositionRequest {
      message_id: MessageId::from_snowflake(channel.snowflake()),
    };
    assert!(api.set_read_position(channel, &position).await.is_err());
    assert!(
      api
        .post_mls_message(
          channel,
          &teamcraft_proto::PostMlsMessageRequest {
            device_id: bob.client.device_id(),
            epoch: 0,
            kind: teamcraft_proto::MlsMessageKind::Proposal,
            payload: teamcraft_proto::Base64Bytes::new(vec![1]),
          }
        )
        .await
        .is_err()
    );
    assert!(api.revoke_device(bob.client.device_id()).await.is_err());
    assert!(api.unregister_push(bob.client.device_id()).await.is_err());
    assert!(api.join_conversation(channel).await.is_err());
    assert!(api.connect_gateway().await.is_err());
    assert!(api.get_blob("https://blobs.example.com/a").await.is_err());
    assert!(api.provider_tokens().is_none());
    assert_eq!(
      server.rest_call_count(user),
      calls_before,
      "nothing reached the server"
    );
    assert_eq!(api.refusal_count(), 7);
    assert_eq!(api.refused_calls()[0], "set_read_position");

    // Reads go through.
    assert!(api.list_members(channel).await.is_ok());
    assert!(server.rest_call_count(user) > calls_before);
  }

  /// The probe's memory is bounded: past it a write fails like a full disk, and nothing is left
  /// behind.
  #[tokio::test]
  async fn a_probe_past_its_memory_bound_fails_and_leaves_the_store_alone() {
    let (server, _alice, bob, _channel) = channel_with_two().await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    let dm = carol.client.open_dm(bob.client.user_id()).await.unwrap();
    let message = carol_says(&mut carol, dm, "are you around?").await;
    let sealed = wake_up_for(&server, &bob, &carol, dm, message);
    let stored_before = everything(&bob.store, &[dm]);

    // So little that no write of the catch-up fits (opening the client writes none, #1198): it stops
    // at the first one, and the extension shows what it had.
    let overlay = OverlayStore::new(bob.store.as_ref(), 1);
    let (preview, report) = probe_push(
      bob.api.clone(),
      &overlay,
      Box::new(SystemClock),
      settings(),
      &sealed,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(preview.maybe_gap.is_some(), "not read: {preview:?}");
    assert_eq!(report.overlay_bytes, 0);
    drop(overlay);
    assert_eq!(everything(&bob.store, &[dm]), stored_before);
  }
}
