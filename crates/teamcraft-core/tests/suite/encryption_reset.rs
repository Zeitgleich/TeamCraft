//! Resetting a person's encryption end to end (e2ee.md §6.7) through the fake server: the old
//! devices leave every conversation, the person enrolls with a new key, an admin confirms it and
//! everybody's app takes them back. Then what a hostile server and an interruption can't do.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use std::time::Duration;

use common::{Peer, settings, settle};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::identity_reset_overview;
use teamcraft_core::records;
use teamcraft_core::workspace::RosterRole;
use teamcraft_core::{ClientSettings, CoreError, IdentityResetRefusal};
use teamcraft_crypto::identity::{IdentityKeyPair, IdentityPublicKey};
use teamcraft_proto::identity_reset_overview::OpenIdentityReset;
use teamcraft_proto::{
  Base64Bytes, ConversationId, EncryptionResetPolicy, IdentityResetStatus, ResetIdentityKey, UserId,
  WorkspacePolicy,
};

#[tokio::test]
async fn a_reset_person_comes_back_everywhere_with_a_new_key() {
  let mut team = Team::new().await;
  let dave_id = team.dave.client.user_id();
  let chats = team.chats_with_dave().await;
  let old_key = team.dave.client.identity_fingerprint();

  team.owner.client.reset_encryption(dave_id).await.unwrap();
  team.settle_without_dave().await;
  assert_eq!(team.status(), IdentityResetStatus::Waiting);
  team.assert_dave_is_in(&chats, false);

  // Dave signs in on a new phone: new key, new recovery kit.
  team.dave = Peer::enroll_with(team.dave.api.clone(), "Dave", no_stagger()).await;
  team.settle().await;
  assert_ne!(team.dave.client.identity_fingerprint(), old_key);
  assert_eq!(team.status(), IdentityResetStatus::Enrolled);
  team.assert_dave_is_in(&chats, false);
  let open = team.open_reset();
  assert_eq!((open.confirmed_by.len(), open.confirmations_required), (0, 1));

  let code = team.code_of_dave();
  assert_refused(
    team
      .bob
      .client
      .confirm_encryption_reset(dave_id, "0000-0000-0000-0000-0000-0000-0000-0000")
      .await,
    IdentityResetRefusal::CodeMismatch,
  );
  team
    .bob
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();
  team.settle().await;
  team.apply_pending().await;
  team.assert_dave_is_in(&chats, true);
  assert!(
    identity_reset_overview(team.owner.client.store())
      .unwrap()
      .open
      .is_empty()
  );
  assert_eq!(
    identity_reset_overview(team.dave.client.store())
      .unwrap()
      .maybe_own_code,
    None
  );

  for chat in chats {
    team
      .carol
      .client
      .send_text(chat, None, "welcome back")
      .await
      .unwrap();
    team.settle().await;
    assert!(team.dave.texts(chat).contains(&"welcome back".to_owned()));
    team.dave.client.send_text(chat, None, "thanks").await.unwrap();
    team.settle().await;
    assert!(team.carol.texts(chat).contains(&"thanks".to_owned()));
  }
}

#[tokio::test]
async fn the_policy_may_ask_for_two_admins() {
  let mut team = Team::new().await;
  let dave_id = team.dave.client.user_id();
  let policy = WorkspacePolicy {
    maybe_encryption_reset: Some(EncryptionResetPolicy {
      confirmations_required: 2,
    }),
    ..WorkspacePolicy::default()
  };
  team.owner.client.publish_policy(policy).await.unwrap();
  let chats = team.chats_with_dave().await;
  team.reset_and_enroll_again().await;

  let code = team.code_of_dave();
  team
    .bob
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();
  // The same admin twice is still one.
  team
    .bob
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();
  team.settle().await;
  team.apply_pending().await;
  team.assert_dave_is_in(&chats, false);
  team
    .owner
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();
  team.settle().await;
  team.apply_pending().await;
  team.assert_dave_is_in(&chats, true);
}

#[tokio::test]
async fn an_interrupted_reset_is_carried_on_by_another_admin() {
  let mut team = Team::new().await;
  let dave_id = team.dave.client.user_id();
  let chats = team.chats_with_dave().await;
  team.server.refuse_next_reset_finish();
  assert!(team.owner.client.reset_encryption(dave_id).await.is_err());
  assert_eq!(team.status(), IdentityResetStatus::Removing);
  team.settle_without_dave().await;

  team.bob.client.reset_encryption(dave_id).await.unwrap();
  team.settle_without_dave().await;
  assert_eq!(
    team.server.identity_resets().len(),
    1,
    "carried on, not started again"
  );
  assert_eq!(team.status(), IdentityResetStatus::Waiting);
  team.assert_dave_is_in(&chats, false);
  assert_refused(
    team.bob.client.withdraw_encryption_reset(dave_id).await,
    IdentityResetRefusal::NotOpen,
  );
}

#[tokio::test]
async fn a_reset_called_off_keeps_the_key_and_can_be_started_again() {
  let mut team = Team::new().await;
  let dave_id = team.dave.client.user_id();
  let chats = team.chats_with_dave().await;
  let old_key = team.dave.client.identity_fingerprint();
  team.server.refuse_next_reset_finish();
  assert!(team.owner.client.reset_encryption(dave_id).await.is_err());
  team.bob.client.withdraw_encryption_reset(dave_id).await.unwrap();
  team.settle_without_dave().await;
  assert_eq!(team.status(), IdentityResetStatus::Withdrawn);
  assert!(
    identity_reset_overview(team.bob.client.store())
      .unwrap()
      .open
      .is_empty()
  );
  let pinned = &records::pinned_identities(team.carol.client.store()).unwrap()[&dave_id];
  let pinned = IdentityPublicKey::from_bytes(pinned.public_key).fingerprint();
  assert_eq!(pinned.to_string(), old_key, "nobody gave the key up");

  team.reset_and_enroll_again().await;
  let code = team.code_of_dave();
  team
    .bob
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();
  team.settle().await;
  team.apply_pending().await;
  team.assert_dave_is_in(&chats, true);
}

#[tokio::test]
async fn only_an_owner_resets_an_admin_who_loses_the_role() {
  let mut team = Team::new().await;
  let (owner_id, bob_id) = (team.owner.client.user_id(), team.bob.client.user_id());
  let refused = [
    team.bob.client.reset_encryption(owner_id).await,
    team.bob.client.reset_encryption(bob_id).await,
    team.carol.client.reset_encryption(bob_id).await,
  ];
  for outcome in refused {
    assert_refused(outcome, IdentityResetRefusal::NotAllowed);
  }
  assert!(team.server.identity_resets().is_empty());

  team.owner.client.reset_encryption(bob_id).await.unwrap();
  team.carol.client.full_sync().await.unwrap();
  assert!(!team.carol.client.workspace().unwrap().is_admin(bob_id));
}

mod a_hostile_server {
  use super::*;

  #[tokio::test]
  async fn cant_make_up_a_reset() {
    let mut team = Team::new().await;
    let dave_id = team.dave.client.user_id();
    let chats = team.chats_with_dave().await;
    // A well-formed notice, signed by an admin of another workspace.
    let genuine = {
      let mut other = Team::new().await;
      let dave = other.dave.client.user_id();
      other.owner.client.reset_encryption(dave).await.unwrap();
      other.server.identity_resets().remove(0)
    };
    let mut forged = genuine;
    forged.user_id = dave_id;
    forged.status = IdentityResetStatus::Enrolled;
    let attacker = attacker_key();
    forged.maybe_new_key = Some(reset_key(&attacker));
    team.server.forge_identity_reset(forged);
    team.settle().await;
    team.apply_pending().await;
    team.assert_dave_is_in(&chats, true);
    team.assert_nobody_trusts(dave_id, &attacker);
  }

  #[tokio::test]
  async fn cant_swap_the_new_key() {
    let mut team = Team::new().await;
    let dave_id = team.dave.client.user_id();
    let chats = team.chats_with_dave().await;
    team.reset_and_enroll_again().await;
    let code = team.code_of_dave();
    let attacker = attacker_key();
    let reset_id = team.server.identity_resets()[0].reset_id;

    // Before the confirmation: the code Dave reads out doesn't fit.
    team
      .server
      .alter_identity_reset(reset_id, |reset| reset.maybe_new_key = Some(reset_key(&attacker)));
    team.settle().await;
    assert_refused(
      team.bob.client.confirm_encryption_reset(dave_id, &code).await,
      IdentityResetRefusal::CodeMismatch,
    );
    team.assert_nobody_trusts(dave_id, &attacker);

    // After it: the confirmation names Dave's key, not the attacker's.
    let genuine = IdentityPublicKey::from_bytes(team.dave.client.identity_public_key_bytes());
    team
      .server
      .alter_identity_reset(reset_id, |reset| reset.maybe_new_key = Some(reset_key(&genuine)));
    team
      .bob
      .client
      .confirm_encryption_reset(dave_id, &code)
      .await
      .unwrap();
    team
      .server
      .alter_identity_reset(reset_id, |reset| reset.maybe_new_key = Some(reset_key(&attacker)));
    team.owner.client.sync_identity_resets().await.unwrap();
    team.assert_nobody_trusts(dave_id, &attacker);
    team.assert_dave_is_in(&chats, false);
  }
}

/// Dave is to be reset. Owner and Bob are admins, Carol is a member.
struct Team {
  server: FakeServer,
  owner: Peer,
  bob: Peer,
  carol: Peer,
  dave: Peer,
}

impl Team {
  async fn new() -> Self {
    let server = FakeServer::new();
    let mut team = Self {
      owner: Peer::enroll_with_settings(&server, "Owner", no_stagger()).await,
      bob: Peer::enroll_with_settings(&server, "Bob", no_stagger()).await,
      carol: Peer::enroll_with_settings(&server, "Carol", no_stagger()).await,
      dave: Peer::enroll_with_settings(&server, "Dave", no_stagger()).await,
      server,
    };
    let (owner_id, bob_id) = (team.owner.client.user_id(), team.bob.client.user_id());
    team.server.set_admin(owner_id);
    team.server.set_admin(bob_id);
    let roster = [(owner_id, RosterRole::Owner), (bob_id, RosterRole::Admin)];
    team.owner.client.publish_roster(&roster).await.unwrap();
    team.settle().await;
    team
  }

  /// A channel of everybody, one no admin is in, and a direct conversation.
  async fn chats_with_dave(&mut self) -> Vec<ConversationId> {
    let (bob_id, carol_id, dave_id) = (
      self.bob.client.user_id(),
      self.carol.client.user_id(),
      self.dave.client.user_id(),
    );
    let space = self.owner.space().await;
    let everybody = self.owner.client.create_channel(space, "general").await.unwrap();
    for user in [bob_id, carol_id, dave_id] {
      self.owner.client.add_member(everybody, user).await.unwrap();
    }
    let without_admin = self
      .carol
      .client
      .create_channel(space, "project-a")
      .await
      .unwrap();
    self
      .carol
      .client
      .add_member(without_admin, dave_id)
      .await
      .unwrap();
    let direct = self.carol.client.open_dm(dave_id).await.unwrap();
    self.settle().await;
    self.carol.client.send_text(direct, None, "hello").await.unwrap();
    self.settle().await;
    let chats = vec![everybody, without_admin, direct];
    self.assert_dave_is_in(&chats, true);
    chats
  }

  async fn reset_and_enroll_again(&mut self) {
    let dave_id = self.dave.client.user_id();
    self.owner.client.reset_encryption(dave_id).await.unwrap();
    self.settle_without_dave().await;
    self.dave = Peer::enroll_with(self.dave.api.clone(), "Dave", no_stagger()).await;
    self.settle().await;
  }

  async fn settle(&mut self) {
    settle(&mut [&mut self.owner, &mut self.bob, &mut self.carol, &mut self.dave]).await;
  }

  /// Dave's old device is gone; nobody runs it any more.
  async fn settle_without_dave(&mut self) {
    settle(&mut [&mut self.owner, &mut self.bob, &mut self.carol]).await;
    for peer in [&mut self.owner, &mut self.bob, &mut self.carol] {
      peer.client.apply_pending_changes().await.unwrap();
    }
    settle(&mut [&mut self.owner, &mut self.bob, &mut self.carol]).await;
  }

  async fn apply_pending(&mut self) {
    for _ in 0..2 {
      for peer in [&mut self.owner, &mut self.bob, &mut self.carol, &mut self.dave] {
        peer.client.apply_pending_changes().await.unwrap();
      }
      self.settle().await;
    }
  }

  fn status(&self) -> IdentityResetStatus {
    self.server.identity_resets().last().unwrap().status.clone()
  }

  fn open_reset(&self) -> OpenIdentityReset {
    let mut open = identity_reset_overview(self.bob.client.store()).unwrap().open;
    assert_eq!(open.len(), 1);
    open.remove(0)
  }

  /// What Dave's new device shows for Dave to read out.
  fn code_of_dave(&self) -> String {
    identity_reset_overview(self.dave.client.store())
      .unwrap()
      .maybe_own_code
      .unwrap()
  }

  #[track_caller]
  fn assert_dave_is_in(&mut self, chats: &[ConversationId], expected: bool) {
    let dave_id = self.dave.client.user_id();
    let is_in = |chat: &ConversationId| {
      let users = self.carol.client.group_users(*chat).unwrap();
      users.contains(&dave_id)
    };
    let found: Vec<bool> = chats.iter().map(is_in).collect();
    assert_eq!(
      found,
      vec![expected; chats.len()],
      "the channel, the one without admins, the DM"
    );
  }

  fn assert_nobody_trusts(&self, user: UserId, key: &IdentityPublicKey) {
    for peer in [&self.owner, &self.bob, &self.carol] {
      let pins = records::pinned_identities(&peer.store).unwrap();
      let maybe_pinned = pins.get(&user).map(|pinned| pinned.public_key);
      assert_ne!(maybe_pinned, Some(*key.as_bytes()), "{}", peer.name);
    }
  }
}

fn no_stagger() -> ClientSettings {
  ClientSettings {
    device_add_stagger: Duration::ZERO,
    ..settings()
  }
}

fn attacker_key() -> IdentityPublicKey {
  IdentityKeyPair::generate(&mut rand_core::OsRng).public_key()
}

fn reset_key(key: &IdentityPublicKey) -> ResetIdentityKey {
  ResetIdentityKey {
    public_key: Base64Bytes::new(key.as_bytes().to_vec()),
    maybe_attestation: None,
  }
}

fn assert_refused(outcome: Result<(), CoreError>, expected: IdentityResetRefusal) {
  match outcome {
    Err(CoreError::IdentityReset(refusal)) => assert_eq!(refusal, expected),
    other => panic!("expected {expected:?}, got {other:?}"),
  }
}
