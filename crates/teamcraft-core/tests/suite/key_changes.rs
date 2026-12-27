//! A person's identity key changes on the server (e2ee.md §3): this device notices, tells the user
//! and keeps the old key until the user decides, and the decision holds on all their devices.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use crate::common;

use common::{Peer, clock, link_device, settings, settle};
use teamcraft_core::CoreError;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::clock::ManualClock;
use teamcraft_core::records::{PinnedIdentity, pinned_identities};
use teamcraft_crypto::identity::{IdentityKeyPair, IdentityPublicKey};
use teamcraft_proto::{ConversationId, UserId};

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;

mod noticing {
  use super::*;

  /// No identity provider attests anything here: a first pin is never looked at again by itself.
  #[tokio::test]
  async fn a_changed_key_is_noticed_when_the_person_is_next_let_in_somewhere() {
    let mut met = Met::new().await;
    let new_key = met.swap_key();

    met.let_bob_in_somewhere().await;

    let pin = met.pin();
    assert_eq!(pin.public_key, met.old_key, "nobody decided on the new one");
    assert_eq!(pin.maybe_changed_to, Some(*new_key.as_bytes()));
    assert_eq!(met.alice.client.changed_identities().unwrap(), [met.bob_id]);
  }

  #[tokio::test]
  async fn a_key_the_server_takes_back_is_no_change_any_more() {
    let mut met = Met::new().await;
    met.swap_key();
    met.let_bob_in_somewhere().await;

    met.server.replace_identity_key(met.bob_id, met.old_key.to_vec());
    met.let_bob_in_somewhere().await;

    assert_eq!(met.alice.client.changed_identities().unwrap(), []);
    assert_eq!(met.pin().public_key, met.old_key);
  }

  /// The key may be one the admins vouched for: while the resets can't be read, the user is asked
  /// nothing, and the old key stays in use.
  #[tokio::test]
  async fn a_change_is_told_once_the_resets_could_be_read() {
    let mut met = Met::new().await;
    met.swap_key();
    met.server.cut_next_reset_list();
    met.let_bob_in_somewhere().await;
    assert_eq!(met.alice.client.changed_identities().unwrap(), []);
    assert_eq!(met.pin().public_key, met.old_key);

    met.clock.advance(MINUTE_MS + 1);
    met.let_bob_in_somewhere().await;

    assert_eq!(met.alice.client.changed_identities().unwrap(), [met.bob_id]);
    assert_eq!(met.pin().public_key, met.old_key);
  }

  /// What a device asks for every message and call must not ask the server about people's keys, also
  /// while a change waits for the user.
  #[tokio::test]
  async fn a_change_that_waits_costs_no_requests() {
    let mut met = Met::new().await;
    met.swap_key();
    met.let_bob_in_somewhere().await;
    let alice_id = met.alice.client.user_id();
    let before = met.server.rest_call_count(alice_id);

    met
      .alice
      .client
      .verified_call_devices(met.conversation)
      .await
      .unwrap();

    assert_eq!(met.server.rest_call_count(alice_id), before);
  }
}

mod deciding {
  use super::*;

  #[tokio::test]
  async fn the_key_the_user_was_shown_is_the_one_that_counts() {
    let mut met = Met::new().await;
    let new_key = met.swap_key();
    met.let_bob_in_somewhere().await;

    met
      .alice
      .client
      .accept_identity_change(met.bob_id, &shown(&new_key))
      .unwrap();

    assert_eq!(met.pin().public_key, *new_key.as_bytes());
    assert_eq!(met.pin().maybe_changed_to, None);
    // A second click, or another of the user's devices, says the same.
    met
      .alice
      .client
      .accept_identity_change(met.bob_id, &shown(&new_key))
      .unwrap();
  }

  /// The server shows another key while the user compares the first.
  #[tokio::test]
  async fn a_key_nobody_compared_is_not_accepted() {
    let mut met = Met::new().await;
    let compared = met.swap_key();
    met.let_bob_in_somewhere().await;
    let later = met.swap_key();
    met.let_bob_in_somewhere().await;

    for fingerprint in [shown(&compared), String::new(), "not a fingerprint".into()] {
      let refused = met.alice.client.accept_identity_change(met.bob_id, &fingerprint);
      assert!(matches!(refused, Err(CoreError::NotTheShownKey(user)) if user == met.bob_id));
    }

    let pin = met.pin();
    assert_eq!(pin.public_key, met.old_key);
    assert_eq!(pin.maybe_changed_to, Some(*later.as_bytes()), "still to decide");
  }

  /// The server took the new key back before the click.
  #[tokio::test]
  async fn a_change_that_is_over_is_not_accepted() {
    let mut met = Met::new().await;
    let compared = met.swap_key();
    met.let_bob_in_somewhere().await;
    met.server.replace_identity_key(met.bob_id, met.old_key.to_vec());
    met.let_bob_in_somewhere().await;

    let refused = met
      .alice
      .client
      .accept_identity_change(met.bob_id, &shown(&compared));

    assert!(matches!(refused, Err(CoreError::NotTheShownKey(_))));
    assert_eq!(met.pin().public_key, met.old_key);
  }
}

mod between_devices {
  use super::*;

  /// The device that decides may have the slower clock.
  #[tokio::test]
  async fn a_decision_counts_whatever_the_devices_clocks_say() {
    let mut met = Met::new().await;
    let mut laptop = link_device(&mut met.alice).await;
    // The laptop pinned Bob by itself, an hour later by its clock.
    laptop
      .update_account_data(|data, _| {
        data.pins.get_mut(&met.bob_id.to_string()).unwrap().updated_at_ms += HOUR_MS;
        true
      })
      .unwrap();
    let new_key = met.swap_key();
    met.let_bob_in_somewhere().await;

    met
      .alice
      .client
      .accept_identity_change(met.bob_id, &shown(&new_key))
      .unwrap();
    met.alice.client.sync_account_data().await.unwrap();
    laptop.sync_account_data().await.unwrap();
    met.alice.client.sync_account_data().await.unwrap();

    for client in [&met.alice.client, &laptop] {
      assert_eq!(
        client.account_data().pinned_key(met.bob_id),
        Some(*new_key.as_bytes())
      );
    }
    assert_eq!(met.pin().public_key, *new_key.as_bytes());
  }
}

/// Alice's app pinned Bob's key in a conversation with him.
struct Met {
  /// Alice's.
  clock: Arc<ManualClock>,
  server: FakeServer,
  alice: Peer,
  bob_id: UserId,
  conversation: ConversationId,
  old_key: [u8; 32],
}

impl Met {
  async fn new() -> Self {
    let server = FakeServer::new();
    let clock = Arc::new(*clock());
    let alice = server.add_user("Alice");
    let mut alice = Peer::enroll_on_clock(alice, "Alice", settings(), Box::new(clock.clone())).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    settle(&mut [&mut alice, &mut bob]).await;
    let bob_id = bob.client.user_id();
    let conversation = let_in_somewhere(&mut alice, bob_id).await.unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    alice.client.sync_account_data().await.unwrap();
    let old_key = pinned_identities(&*alice.store).unwrap()[&bob_id].public_key;
    Self {
      clock,
      server,
      alice,
      bob_id,
      conversation,
      old_key,
    }
  }

  /// The server shows another key for Bob from now on.
  fn swap_key(&self) -> IdentityPublicKey {
    let key = IdentityKeyPair::generate(&mut rand_core::OsRng).public_key();
    self
      .server
      .replace_identity_key(self.bob_id, key.as_bytes().to_vec());
    key
  }

  /// Alice adds Bob to another channel. What comes of it isn't the point: his devices don't fit a
  /// changed key.
  async fn let_bob_in_somewhere(&mut self) {
    let _ = let_in_somewhere(&mut self.alice, self.bob_id).await;
  }

  fn pin(&self) -> PinnedIdentity {
    pinned_identities(&*self.alice.store)
      .unwrap()
      .remove(&self.bob_id)
      .unwrap()
  }
}

async fn let_in_somewhere(peer: &mut Peer, user: UserId) -> Result<ConversationId, CoreError> {
  let space = peer.space().await;
  let channel = peer.client.create_channel(space, "project-a").await?;
  peer.client.add_member(channel, user).await?;
  Ok(channel)
}

/// The fingerprint as the app shows it.
fn shown(key: &IdentityPublicKey) -> String {
  key.fingerprint().to_string()
}
