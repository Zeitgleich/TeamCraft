//! Local store integrity (issues #160, #168, #424): a crash on any write never leaves a stuck
//! message, a group out of step with its cursor or a half-written MLS state, concurrent edits
//! converge, and a restart during linking keeps the keys the existing device handed over.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use crate::common;

use common::{PASSPHRASE, Peer, TestClient, clock, link_device, settings, settle};
use openmls_rust_crypto::OpenMlsRustCrypto;
use openmls_traits::OpenMlsProvider as _;
use teamcraft_core::api::ServerApi;
use teamcraft_core::api::fake::{FakeGateway, FakeServer, FakeServerApi};
use teamcraft_core::store::{
  ConversationEvent, LocalStore, MemoryStore, MessageContent, MessageFilter, StoreError, StoredMessage,
  Table, UnreadStart,
};
use teamcraft_core::workspace::RosterRole;
use teamcraft_core::{Client, GroupAccess, LinkOffer, PendingEnrollment};
use teamcraft_core::{mls_storage, records};
use teamcraft_proto::{ClientMessageId, ConversationId};

/// Writes a crash-test store takes before it fails; more than any scenario here needs.
const MAX_KILL_POINTS: usize = 400;

mod kill_points {
  use super::*;

  #[tokio::test]
  async fn a_crash_on_any_write_of_a_send_never_leaves_a_stuck_message() {
    for kill_point in 0..MAX_KILL_POINTS {
      let server = FakeServer::new();
      let mut bob = Peer::enroll(&server, "Bob").await;
      let (mut alice, mut alice_gateway, store) = enroll_on_kill_point_store(&server, "Alice").await;
      let channel = alice.create_channel(bob.space().await, "general").await.unwrap();
      alice.add_member(channel, bob.client.user_id()).await.unwrap();
      pump_until_quiet(&mut alice, &mut alice_gateway, &mut bob).await;

      store.crash_after(kill_point);
      let sent = alice.send_text(channel, None, "hello").await;
      let has_crashed = store.has_crashed();
      if !has_crashed {
        sent.unwrap();
      }

      // The app starts again on what reached the disk and sends what is pending.
      let durable = store.durable();
      assert_no_stuck_message(&durable, channel);
      let mut reopened = reopen(&alice, durable.clone());
      reopened.flush_outbox().await.unwrap();
      assert!(
        durable
          .messages(channel, MessageFilter::All)
          .unwrap()
          .iter()
          .all(|message| message.maybe_server_id.is_some()),
        "kill point {kill_point}: a message is still pending after the restart"
      );
      let (mut gateway, _) = reopened.connect_gateway().await.unwrap();
      pump_until_quiet(&mut reopened, &mut gateway, &mut bob).await;
      let copies = bob.texts(channel).iter().filter(|text| *text == "hello").count();
      assert!(copies <= 1, "kill point {kill_point}: sent {copies} times");
      if !has_crashed {
        assert_eq!(copies, 1);
        return;
      }
    }
    panic!("the send never finished within {MAX_KILL_POINTS} writes");
  }

  #[tokio::test]
  async fn a_crash_on_any_write_of_a_group_change_keeps_the_group_in_step() {
    for kill_point in 0..MAX_KILL_POINTS {
      let server = FakeServer::new();
      let mut alice = Peer::enroll(&server, "Alice").await;
      let carol = Peer::enroll(&server, "Carol").await;
      let (mut bob, mut bob_gateway, store) = enroll_on_kill_point_store(&server, "Bob").await;
      let channel = alice
        .client
        .create_channel(alice.space().await, "general")
        .await
        .unwrap();
      alice.client.add_member(channel, bob.user_id()).await.unwrap();
      pump_until_quiet(&mut bob, &mut bob_gateway, &mut alice).await;

      // Bob processes a commit (Carol joins, the key rotates) and a message, and dies on one write.
      store.crash_after(kill_point);
      alice
        .client
        .add_member(channel, carol.client.user_id())
        .await
        .unwrap();
      alice.client.send_text(channel, None, "before").await.unwrap();
      let processed = pump_until_quiet_or_crash(&mut bob, &mut bob_gateway, &mut alice).await;
      let has_crashed = store.has_crashed();
      if !has_crashed {
        processed.unwrap();
      }

      let mut reopened = reopen(&bob, store.durable());
      let (mut gateway, _) = reopened.connect_gateway().await.unwrap();
      pump_until_quiet(&mut reopened, &mut gateway, &mut alice).await;
      alice.client.send_text(channel, None, "after").await.unwrap();
      reopened.send_text(channel, None, "bob is here").await.unwrap();
      pump_until_quiet(&mut reopened, &mut gateway, &mut alice).await;
      let bob_texts = texts(&store.durable(), channel);
      assert!(
        bob_texts.contains(&"after".to_string()),
        "kill point {kill_point}: Bob can't read the group after the restart: {bob_texts:?}"
      );
      assert!(
        alice.texts(channel).contains(&"bob is here".to_string()),
        "kill point {kill_point}: Alice can't read Bob after his restart"
      );
      if !has_crashed {
        return;
      }
    }
    panic!("processing never finished within {MAX_KILL_POINTS} writes");
  }

  /// Issue #2610: each received message is one group of writes with its row, the row's counts and
  /// the session's cursor. A crash on any write of a burst leaves every message with its count and
  /// the cursor past it, or none of them; the resumed session's replay then stores and counts each
  /// message once, and the server's count (the hint, step 6) never moves with a message.
  #[tokio::test]
  async fn a_crash_on_any_write_of_received_messages_keeps_count_and_cursor_with_them() {
    for kill_point in 0..MAX_KILL_POINTS {
      let server = FakeServer::new();
      let mut alice = Peer::enroll(&server, "Alice").await;
      let (mut bob, mut bob_gateway, store) = enroll_on_kill_point_store(&server, "Bob").await;
      let channel = alice
        .client
        .create_channel(alice.space().await, "general")
        .await
        .unwrap();
      alice.client.add_member(channel, bob.user_id()).await.unwrap();
      pump_until_quiet(&mut bob, &mut bob_gateway, &mut alice).await;
      let before = Received::of(&store.durable(), channel);

      // Three messages wait on Bob's connection; his device applies them and dies on one write.
      for n in 0..BURST {
        alice
          .client
          .send_text(channel, None, &format!("burst {n}"))
          .await
          .unwrap();
      }
      store.crash_after(kill_point);
      let processed = bob.pump(&mut bob_gateway).await;
      let has_crashed = store.has_crashed();
      if !has_crashed {
        processed.unwrap();
      }

      let after = Received::of(&store.durable(), channel);
      let stored = after.messages - before.messages;
      assert_eq!(
        after.unread - before.unread,
        stored,
        "kill point {kill_point}: the unread count left its messages"
      );
      // docs/unread-model.md §4.6: a received message never moves the server's count, so a
      // message applied in part and received again can't count twice.
      assert_eq!(
        after.maybe_hint, before.maybe_hint,
        "kill point {kill_point}: a received message moved the server's count"
      );
      assert_eq!(
        after.last_seq - before.last_seq,
        stored,
        "kill point {kill_point}: the cursor left its messages"
      );
      let mut reopened = reopen(&bob, store.durable());
      let (mut gateway, _) = reopened.connect_gateway().await.unwrap();
      pump_until_quiet(&mut reopened, &mut gateway, &mut alice).await;
      let replayed = Received::of(&store.durable(), channel);
      assert_eq!(
        replayed.unread - before.unread,
        BURST,
        "kill point {kill_point}: the replay counted a message twice or not at all"
      );
      for n in 0..BURST {
        let text = format!("burst {n}");
        let copies = texts(&store.durable(), channel)
          .iter()
          .filter(|stored| **stored == text)
          .count();
        assert_eq!(copies, 1, "kill point {kill_point}: {text} stored {copies} times");
      }
      if !has_crashed {
        assert_eq!(stored, BURST);
        return;
      }
    }
    panic!("processing never finished within {MAX_KILL_POINTS} writes");
  }

  /// Issue #811: a crash on any write while a member's device processes an admin's addition
  /// leaves exactly one "joined as a workspace admin" line once the commit is processed again.
  #[tokio::test]
  async fn a_crash_while_an_admin_joins_leaves_one_line() {
    for kill_point in 0..MAX_KILL_POINTS {
      let server = FakeServer::new();
      let mut alice = Peer::enroll(&server, "Alice").await;
      let dave = Peer::enroll(&server, "Dave").await;
      let (mut bob, mut bob_gateway, store) = enroll_on_kill_point_store(&server, "Bob").await;
      let (alice_id, dave_id) = (alice.client.user_id(), dave.client.user_id());
      alice
        .client
        .publish_roster(&[(alice_id, RosterRole::Owner), (dave_id, RosterRole::Admin)])
        .await
        .unwrap();
      let channel = alice
        .client
        .create_channel(alice.space().await, "private")
        .await
        .unwrap();
      alice.client.add_member(channel, bob.user_id()).await.unwrap();
      pump_until_quiet(&mut bob, &mut bob_gateway, &mut alice).await;

      // Bob's device verifies Alice's commit that brings the admin in, and dies on one write.
      store.crash_after(kill_point);
      alice.client.add_member(channel, dave_id).await.unwrap();
      let processed = pump_until_quiet_or_crash(&mut bob, &mut bob_gateway, &mut alice).await;
      let has_crashed = store.has_crashed();
      if !has_crashed {
        processed.unwrap();
      }

      let mut reopened = reopen(&bob, store.durable());
      let (mut gateway, _) = reopened.connect_gateway().await.unwrap();
      pump_until_quiet(&mut reopened, &mut gateway, &mut alice).await;
      assert_eq!(
        admin_lines(&store.durable(), channel),
        1,
        "kill point {kill_point}"
      );
      if !has_crashed {
        return;
      }
    }
    panic!("processing never finished within {MAX_KILL_POINTS} writes");
  }

  /// Issue #818: a crash on any write while a member's device sees the server archive a channel and
  /// receives the announcement leaves exactly one "archived" line, naming who archived it, once the
  /// device is back.
  #[tokio::test]
  async fn a_crash_while_a_channel_is_archived_leaves_one_named_line() {
    for kill_point in 0..MAX_KILL_POINTS {
      let server = FakeServer::new();
      let mut alice = Peer::enroll(&server, "Alice").await;
      let (mut bob, mut bob_gateway, store) = enroll_on_kill_point_store(&server, "Bob").await;
      let channel = alice
        .client
        .create_channel(alice.space().await, "ops")
        .await
        .unwrap();
      alice.client.add_member(channel, bob.user_id()).await.unwrap();
      pump_until_quiet(&mut bob, &mut bob_gateway, &mut alice).await;

      store.crash_after(kill_point);
      alice
        .client
        .update_channel(
          channel,
          &teamcraft_proto::UpdateConversationRequest {
            maybe_is_archived: Some(true),
            ..Default::default()
          },
        )
        .await
        .unwrap();
      let processed = pump_until_quiet_or_crash(&mut bob, &mut bob_gateway, &mut alice).await;
      let has_crashed = store.has_crashed();
      if !has_crashed {
        processed.unwrap();
      }

      let mut reopened = reopen(&bob, store.durable());
      let (mut gateway, _) = reopened.connect_gateway().await.unwrap();
      pump_until_quiet(&mut reopened, &mut gateway, &mut alice).await;
      assert_eq!(
        archived_lines(&store.durable(), channel),
        vec![Some(alice.client.user_id())],
        "kill point {kill_point}"
      );
      if !has_crashed {
        return;
      }
    }
    panic!("processing never finished within {MAX_KILL_POINTS} writes");
  }

  /// Issue #910: a crash on any write while a recovered device founds the notes anew leaves no
  /// group (founded again on the next start) or the group with a fresh key, never the group
  /// writing with the key the lost device knows.
  #[tokio::test]
  async fn a_crash_while_the_notes_are_founded_anew_never_keeps_the_old_key() {
    for kill_point in 0..MAX_KILL_POINTS {
      let server = FakeServer::new();
      let mut phone = Peer::enroll_with_settings(&server, "Alice", settings().with_notes_to_self()).await;
      let me = phone.client.user_id();
      let notes = phone.client.open_dm(me).await.unwrap();
      phone.client.send_text(notes, None, "buy milk").await.unwrap();
      let old_key = phone.content_key_of(notes, "buy milk").await;
      let store = Arc::new(KillPointStore::default());
      let mut laptop = PendingEnrollment::new()
        .complete(
          phone.api.clone(),
          store.clone(),
          clock(),
          settings().with_notes_to_self(),
          common::options(PASSPHRASE),
        )
        .await
        .unwrap();
      laptop.revoke_device(phone.client.device_id()).await.unwrap();

      store.crash_after(kill_point);
      let synced = laptop.full_sync().await;
      let has_crashed = store.has_crashed();
      if !has_crashed {
        synced.unwrap();
      }

      let durable = store.durable();
      let mut reopened = reopen(&laptop, durable.clone());
      reopened.full_sync().await.unwrap();
      assert_eq!(
        reopened.group_access(notes).unwrap(),
        GroupAccess::Member,
        "kill point {kill_point}: the notes stay locked"
      );
      reopened.send_text(notes, None, "eggs").await.unwrap();
      let key = content_key_of(&reopened, &durable, notes, "eggs").await;
      assert_ne!(
        key, old_key,
        "kill point {kill_point}: writing with the lost device's key"
      );
      if !has_crashed {
        return;
      }
    }
    panic!("founding the notes anew never finished within {MAX_KILL_POINTS} writes");
  }

  /// Issue #424: the MLS state is one record per entry; a crash on any write of a save leaves
  /// the state of before or of after the save on disk, never a mix of both.
  #[test]
  fn a_crash_on_any_write_of_an_mls_save_leaves_the_state_before_or_after_it() {
    for kill_point in 0..MAX_KILL_POINTS {
      let store = KillPointStore::default();
      let provider = OpenMlsRustCrypto::default();
      let saved = mls_storage::SavedMlsStorage::default();
      for key in ["tree", "context", "secrets", "key package"] {
        set_entry(&provider, key, Some("epoch 1"));
      }
      mls_storage::save_mls_storage(&store, &provider, &saved).unwrap();
      let before = entries(&provider);
      for key in ["tree", "context", "secrets"] {
        set_entry(&provider, key, Some("epoch 2"));
      }
      set_entry(&provider, "key package", None);
      set_entry(&provider, "proposal", Some("epoch 2"));
      let after = entries(&provider);

      store.crash_after(kill_point);
      let saving = mls_storage::save_mls_storage(&store, &provider, &saved);
      let has_crashed = store.has_crashed();

      let (on_disk, _) = mls_storage::load_mls_storage(&*store.durable()).unwrap();
      let on_disk = entries(&on_disk);
      assert!(
        on_disk == before || on_disk == after,
        "kill point {kill_point}: half old, half new: {on_disk:?}"
      );
      if !has_crashed {
        saving.unwrap();
        assert_eq!(on_disk, after);
        return;
      }
    }
    panic!("the save never finished within {MAX_KILL_POINTS} writes");
  }

  /// Issue #424: a crash on any write while the one MLS record of a version before 1.0.9 moves to
  /// entries keeps the old record (moved on the next start) or the entries; nothing is lost.
  #[test]
  fn a_crash_on_any_write_of_the_move_to_entries_loses_no_mls_state() {
    let mut old: Vec<(String, String)> = (0..20)
      .map(|index| (format!("entry {index}"), format!("value {index}")))
      .collect();
    old.sort();
    for kill_point in 0..MAX_KILL_POINTS {
      let store = KillPointStore::default();
      store
        .put(Table::MlsStorage, "provider", &legacy_record(&old))
        .unwrap();

      store.crash_after(kill_point);
      let moving = mls_storage::load_mls_storage(&store);
      let has_crashed = store.has_crashed();

      let durable = store.durable();
      let (reopened, _) = mls_storage::load_mls_storage(&*durable).unwrap();
      let expected: Vec<(Vec<u8>, Vec<u8>)> = old
        .iter()
        .map(|(key, value)| (key.clone().into_bytes(), value.clone().into_bytes()))
        .collect();
      assert_eq!(entries(&reopened), expected, "kill point {kill_point}");
      assert_ne!(
        durable.get(Table::MlsStorage, "provider").unwrap(),
        Some(legacy_record(&old)),
        "kill point {kill_point}: moved on the start after"
      );
      if !has_crashed {
        assert_eq!(entries(&moving.unwrap().0), expected);
        return;
      }
    }
    panic!("the move never finished within {MAX_KILL_POINTS} writes");
  }

  fn set_entry(provider: &OpenMlsRustCrypto, key: &str, maybe_value: Option<&str>) {
    match maybe_value {
      Some(value) => provider
        .storage()
        .set_value(key.as_bytes().to_vec(), value.as_bytes().to_vec()),
      None => provider.storage().remove_value(key.as_bytes()),
    }
  }

  fn entries(provider: &OpenMlsRustCrypto) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut entries: Vec<_> = provider
      .storage()
      .values
      .read()
      .unwrap()
      .iter()
      .map(|(key, value)| (key.clone(), value.clone()))
      .collect();
    entries.sort();
    entries
  }

  /// The one MLS record of a version before 1.0.9: length-prefixed keys and values.
  fn legacy_record(entries: &[(String, String)]) -> Vec<u8> {
    let mut encoded = Vec::new();
    for (key, value) in entries {
      for chunk in [key.as_bytes(), value.as_bytes()] {
        encoded.extend_from_slice(&u32::try_from(chunk.len()).unwrap().to_be_bytes());
        encoded.extend_from_slice(chunk);
      }
    }
    encoded
  }
}

mod linking {
  use super::*;

  #[tokio::test]
  async fn a_restart_after_the_transfer_finishes_enrolling_without_a_new_link() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let laptop_store = Arc::new(MemoryStore::new());
    receive_link(&mut alice, &laptop_store).await;
    // The laptop stops here: the phone reported success, the laptop has no account yet.
    assert!(
      Client::open(alice.api.clone(), laptop_store.clone(), clock(), settings())
        .unwrap()
        .is_none()
    );

    let laptop = PendingEnrollment::resume_link(
      alice.api.clone(),
      laptop_store.clone(),
      clock(),
      settings(),
      common::options(PASSPHRASE).argon2,
    )
    .await
    .unwrap()
    .expect("the stored keys finish the enrollment");
    assert_eq!(laptop.identity_fingerprint(), alice.client.identity_fingerprint());
    assert_ne!(laptop.device_id(), alice.client.device_id());
    // Done once: the keys are gone from the pending record, the account is stored.
    assert!(records::load_pending_link(&laptop_store).unwrap().is_none());
    assert!(
      Client::open(alice.api.clone(), laptop_store, clock(), settings())
        .unwrap()
        .is_some()
    );
  }

  #[tokio::test]
  async fn resuming_offline_keeps_the_keys_for_the_next_start() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let laptop_store = Arc::new(MemoryStore::new());
    receive_link(&mut alice, &laptop_store).await;

    server.set_offline(alice.client.user_id(), true);
    let offline = PendingEnrollment::resume_link(
      alice.api.clone(),
      laptop_store.clone(),
      clock(),
      settings(),
      common::options(PASSPHRASE).argon2,
    )
    .await;
    assert!(offline.unwrap_err().is_transient());
    assert!(records::load_pending_link(&laptop_store).unwrap().is_some());

    server.set_offline(alice.client.user_id(), false);
    let resumed = PendingEnrollment::resume_link(
      alice.api.clone(),
      laptop_store,
      clock(),
      settings(),
      common::options(PASSPHRASE).argon2,
    )
    .await
    .unwrap();
    assert!(resumed.is_some());
  }

  #[tokio::test]
  async fn keys_of_a_link_for_another_account_are_dropped() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let bob = Peer::enroll(&server, "Bob").await;
    let store = Arc::new(MemoryStore::new());
    receive_link(&mut alice, &store).await;
    // Signed in as somebody else on this device since.
    let resumed = PendingEnrollment::resume_link(
      bob.api.clone(),
      store.clone(),
      clock(),
      settings(),
      common::options(PASSPHRASE).argon2,
    )
    .await
    .unwrap();
    assert!(resumed.is_none());
    assert!(records::load_pending_link(&store).unwrap().is_none());
  }

  /// Links a new device of `owner` whose secrets land in `store`, and stops before it enrolls.
  async fn receive_link(owner: &mut Peer, store: &Arc<MemoryStore>) {
    let offer = LinkOffer::generate();
    let code = offer.to_code();
    let (new_side, owner_side) = tokio::join!(
      teamcraft_core::client::NewDeviceLink::connect(&owner.api, &offer),
      owner.client.start_link_approval(&code)
    );
    let (approved, received) = tokio::join!(
      owner.client.complete_link_approval(owner_side.unwrap()),
      new_side.unwrap().receive_secrets(store, "Laptop")
    );
    approved.unwrap();
    drop(received.unwrap());
    let pending = records::load_pending_link(store).unwrap().unwrap();
    assert_eq!(pending.device_name, "Laptop");
  }
}

#[tokio::test]
async fn concurrent_edits_from_two_devices_converge() {
  let server = FakeServer::new();
  let mut phone = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let channel = phone
    .client
    .create_channel(phone.space().await, "general")
    .await
    .unwrap();
  phone
    .client
    .add_member(channel, bob.client.user_id())
    .await
    .unwrap();
  settle(&mut [&mut phone, &mut bob]).await;
  let original = phone
    .client
    .send_text(channel, None, "Meeting at 10")
    .await
    .unwrap();
  settle(&mut [&mut phone, &mut bob]).await;
  phone.client.upload_key_bag().await.unwrap();
  let mut laptop = linked_peer(&mut phone).await;
  laptop.client.full_sync().await.unwrap();
  settle(&mut [&mut phone, &mut laptop, &mut bob]).await;

  // Both devices edit before either hears of the other's edit; the laptop's reaches the server last.
  phone
    .client
    .edit_message(channel, original, "Meeting at 11")
    .await
    .unwrap();
  laptop
    .client
    .edit_message(channel, original, "Meeting at 12")
    .await
    .unwrap();
  assert!(
    records::outbox(&laptop.store).unwrap().is_empty(),
    "the laptop's edit went out"
  );
  settle(&mut [&mut phone, &mut laptop, &mut bob]).await;

  for peer in [&phone, &laptop, &bob] {
    let stored = peer.store.message(channel, original).unwrap().unwrap();
    assert!(
      matches!(&stored.content, MessageContent::Text { body, .. } if body == "Meeting at 12"),
      "{} shows {:?}",
      peer.name,
      stored.content
    );
  }
}

/// Messages of a burst ([`kill_points::a_crash_on_any_write_of_received_messages_keeps_count_and_cursor_with_them`]).
const BURST: u64 = 3;

/// What reached the disk of a conversation's received messages: how many are stored, the unread
/// count of them, the server's count kept as the hint, and the gateway session's cursor.
struct Received {
  messages: u64,
  unread: u64,
  maybe_hint: Option<teamcraft_core::count_hint::ServerHint>,
  last_seq: u64,
}

impl Received {
  fn of(store: &MemoryStore, conversation: ConversationId) -> Self {
    let rules = teamcraft_core::row_flags::UnreadRules::from_store(store).unwrap();
    let start = match teamcraft_core::read_position::read_state(store, conversation)
      .unwrap()
      .effective()
    {
      Some(read) => UnreadStart::After(read),
      None => UnreadStart::Everything,
    };
    let unread = store.unread_tally(conversation, start, &rules).unwrap().rows as u64;
    Self {
      messages: texts(store, conversation).len() as u64,
      unread,
      maybe_hint: teamcraft_core::count_hint::basis(store, conversation)
        .unwrap()
        .maybe_hint,
      last_seq: records::load_sync_state(store)
        .unwrap()
        .maybe_gateway_session
        .map_or(0, |session| session.last_seq),
    }
  }
}

/// A store that crashes: armed with [`Self::crash_after`], it takes that many writes, then fails
/// every write as a dead process would. [`Self::durable`] is what reached the disk: writes outside
/// a group, and groups that ended before the crash.
#[derive(Default)]
struct KillPointStore {
  live: MemoryStore,
  durable: Arc<MemoryStore>,
  state: Mutex<KillState>,
}

#[derive(Default)]
struct KillState {
  maybe_writes_left: Option<usize>,
  has_crashed: bool,
  depth: u32,
  group: Vec<Write>,
}

#[derive(Clone)]
enum Write {
  Put(Table, String, Vec<u8>),
  Delete(Table, String),
  Upsert(Box<StoredMessage>),
  DeleteMessages(ConversationId),
  DeleteMessage(ConversationId, ClientMessageId),
}

impl KillPointStore {
  fn crash_after(&self, writes: usize) {
    self.state.lock().unwrap().maybe_writes_left = Some(writes);
  }

  fn has_crashed(&self) -> bool {
    self.state.lock().unwrap().has_crashed
  }

  fn durable(&self) -> Arc<MemoryStore> {
    self.durable.clone()
  }

  fn write(&self, write: Write) -> Result<(), StoreError> {
    let mut state = self.state.lock().unwrap();
    if state.has_crashed {
      return Err(crashed());
    }
    if let Some(left) = state.maybe_writes_left.as_mut() {
      if *left == 0 {
        state.has_crashed = true;
        return Err(crashed());
      }
      *left -= 1;
    }
    apply(&self.live, &write)?;
    if state.depth > 0 {
      state.group.push(write);
      Ok(())
    } else {
      apply(&self.durable, &write)
    }
  }
}

impl LocalStore for KillPointStore {
  fn get(&self, table: Table, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
    self.live.get(table, key)
  }

  fn put(&self, table: Table, key: &str, value: &[u8]) -> Result<(), StoreError> {
    self.write(Write::Put(table, key.to_string(), value.to_vec()))
  }

  fn delete(&self, table: Table, key: &str) -> Result<(), StoreError> {
    self.write(Write::Delete(table, key.to_string()))
  }

  fn list(&self, table: Table) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    self.live.list(table)
  }

  fn upsert_message(&self, message: &StoredMessage) -> Result<(), StoreError> {
    self.write(Write::Upsert(Box::new(message.clone())))
  }

  fn message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    self.live.message(conversation, client_message_id)
  }

  fn messages(
    &self,
    conversation: ConversationId,
    filter: MessageFilter,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self.live.messages(conversation, filter)
  }

  fn delete_messages(&self, conversation: ConversationId) -> Result<(), StoreError> {
    self.write(Write::DeleteMessages(conversation))
  }

  fn delete_message(&self, conversation: ConversationId, message: ClientMessageId) -> Result<(), StoreError> {
    self.write(Write::DeleteMessage(conversation, message))
  }

  fn begin_writes(&self) -> Result<(), StoreError> {
    let mut state = self.state.lock().unwrap();
    if state.has_crashed {
      return Err(crashed());
    }
    state.depth += 1;
    Ok(())
  }

  fn end_writes(&self) -> Result<(), StoreError> {
    let mut state = self.state.lock().unwrap();
    state.depth = state.depth.saturating_sub(1);
    if state.depth > 0 {
      return Ok(());
    }
    let group = std::mem::take(&mut state.group);
    if state.has_crashed {
      return Err(crashed());
    }
    for write in &group {
      apply(&self.durable, write)?;
    }
    Ok(())
  }
}

fn apply(store: &MemoryStore, write: &Write) -> Result<(), StoreError> {
  match write {
    Write::Put(table, key, value) => store.put(*table, key, value),
    Write::Delete(table, key) => store.delete(*table, key),
    Write::Upsert(message) => store.upsert_message(message),
    Write::DeleteMessages(conversation) => store.delete_messages(*conversation),
    Write::DeleteMessage(conversation, message) => store.delete_message(*conversation, *message),
  }
}

fn crashed() -> StoreError {
  StoreError::Database("the app crashed".into())
}

type KillPointClient = Client<FakeServerApi, Arc<KillPointStore>>;

async fn enroll_on_kill_point_store(
  server: &FakeServer,
  name: &str,
) -> (KillPointClient, FakeGateway, Arc<KillPointStore>) {
  let api = server.add_user(name);
  let store = Arc::new(KillPointStore::default());
  let mut client = PendingEnrollment::new()
    .complete(
      api,
      store.clone(),
      clock(),
      settings(),
      common::options(PASSPHRASE),
    )
    .await
    .unwrap();
  let (gateway, _) = client.connect_gateway().await.unwrap();
  (client, gateway, store)
}

/// The client of `client`'s account on `durable`, as the app opens it after a crash.
fn reopen<S: LocalStore>(client: &Client<FakeServerApi, S>, durable: Arc<MemoryStore>) -> TestClient {
  Client::open(client.api().clone(), durable, clock(), settings())
    .unwrap()
    .expect("the account survived")
}

/// The content key ID the server stored for the text message `text` in `store`.
async fn content_key_of<S: LocalStore>(
  client: &Client<FakeServerApi, S>,
  store: &MemoryStore,
  conversation: ConversationId,
  text: &str,
) -> Vec<u8> {
  let server_id = store
    .messages(conversation, MessageFilter::TopLevel)
    .unwrap()
    .into_iter()
    .find(|message| matches!(&message.content, MessageContent::Text { body, .. } if body == text))
    .and_then(|message| message.maybe_server_id)
    .unwrap();
  client
    .api()
    .list_messages(conversation, &teamcraft_proto::ListMessagesQuery::default())
    .await
    .unwrap()
    .messages
    .into_iter()
    .find(|message| message.id == server_id)
    .unwrap()
    .content_key_id
    .as_slice()
    .to_vec()
}

/// Every own message without a server ID is in the outbox: nothing shows "sending" forever.
fn assert_no_stuck_message(store: &MemoryStore, conversation: ConversationId) {
  for message in store.messages(conversation, MessageFilter::All).unwrap() {
    if message.maybe_server_id.is_none() {
      let key = records::outbox_key(conversation, message.client_message_id);
      assert!(
        store.get(Table::Outbox, &key).unwrap().is_some(),
        "a pending message without its outbox entry"
      );
    }
  }
}

async fn pump_until_quiet<S: LocalStore>(
  client: &mut Client<FakeServerApi, S>,
  gateway: &mut FakeGateway,
  other: &mut Peer,
) {
  pump_until_quiet_or_crash(client, gateway, other).await.unwrap();
}

async fn pump_until_quiet_or_crash<S: LocalStore>(
  client: &mut Client<FakeServerApi, S>,
  gateway: &mut FakeGateway,
  other: &mut Peer,
) -> Result<(), teamcraft_core::CoreError> {
  for _ in 0..50 {
    let handled = client.pump(gateway).await? + other.client.pump(&mut other.gateway).await.unwrap();
    if handled == 0 {
      return Ok(());
    }
  }
  panic!("clients did not settle");
}

/// A second device of `owner`'s account, connected.
async fn linked_peer(owner: &mut Peer) -> Peer {
  let mut client = link_device(owner).await;
  let (gateway, _) = client.connect_gateway().await.unwrap();
  Peer {
    name: format!("{} (laptop)", owner.name),
    api: owner.api.clone(),
    store: client.store().clone(),
    client,
    gateway,
  }
}

/// How many "joined as a workspace admin" lines `store` lists in `conversation`.
fn admin_lines(store: &MemoryStore, conversation: ConversationId) -> usize {
  store
    .messages(conversation, MessageFilter::TopLevel)
    .unwrap()
    .into_iter()
    .filter(|message| {
      matches!(
        message.content,
        MessageContent::Event {
          event: ConversationEvent::AdminJoined { .. }
        }
      )
    })
    .count()
}

/// Whom each "archived" line `store` lists in `conversation` names.
fn archived_lines(store: &MemoryStore, conversation: ConversationId) -> Vec<Option<teamcraft_proto::UserId>> {
  store
    .messages(conversation, MessageFilter::TopLevel)
    .unwrap()
    .into_iter()
    .filter(|message| {
      message.content
        == MessageContent::Event {
          event: ConversationEvent::Archived,
        }
    })
    .map(|message| message.maybe_actor())
    .collect()
}

fn texts(store: &MemoryStore, conversation: ConversationId) -> Vec<String> {
  store
    .messages(conversation, MessageFilter::TopLevel)
    .unwrap()
    .into_iter()
    .filter_map(|message| match message.content {
      MessageContent::Text { body, .. } => Some(body),
      _ => None,
    })
    .collect()
}
