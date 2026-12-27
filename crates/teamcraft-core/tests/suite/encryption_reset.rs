//! Resetting a person's encryption end to end (e2ee.md §6.7) through the fake server: the old
//! devices leave every conversation, the person enrolls with a new key, an admin confirms it and
//! everybody's app takes them back. Then what a hostile server and an interruption can't do.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::{Peer, settings, settle};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::{identity_reset_overview, pending_user_additions};
use teamcraft_core::clock::ManualClock;
use teamcraft_core::records;
use teamcraft_core::workspace::RosterRole;
use teamcraft_core::{ClientSettings, CoreError, IdentityResetRefusal};
use teamcraft_crypto::identity::{IdentityKeyPair, IdentityPublicKey};
use teamcraft_proto::identity_reset_overview::OpenIdentityReset;
use teamcraft_proto::{
  Base64Bytes, ConversationId, EncryptionResetPolicy, IdentityResetResponse, IdentityResetStatus,
  ResetIdentityKey, UnixMillis, UserId, WorkspacePolicy,
};

/// Later than the five minutes members leave the admin's signed removals in a channel.
const PAST_GRACE_MS: i64 = 30 * 60_000;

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

  let direct = chats[2];
  let old_key = team.carol.content_key_of(direct, "hello").await;
  assert!(!team.dave.client.has_content_key(direct, &old_key));
  assert!(!team.dave.texts(direct).contains(&"hello".to_owned()));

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

/// A member's app may see the new key before it heard of the reset: it asks for the admins' word
/// first, so the user is warned of nothing they would have to decide on.
#[tokio::test]
async fn a_key_the_admins_vouched_for_is_never_shown_as_a_change() {
  let mut team = Team::new().await;
  let dave_id = team.dave.client.user_id();
  team.chats_with_dave().await;
  team.owner.client.reset_encryption(dave_id).await.unwrap();
  team.dave = Peer::enroll_with(team.dave.api.clone(), "Dave", no_stagger()).await;
  settle(&mut [&mut team.owner, &mut team.bob, &mut team.dave]).await;
  let code = team.code_of_dave();
  team
    .bob
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();

  // Carol's app has read nothing since before the reset.
  let space = team.carol.space().await;
  let channel = team
    .carol
    .client
    .create_channel(space, "project-b")
    .await
    .unwrap();
  team.carol.client.add_member(channel, dave_id).await.unwrap();

  assert_eq!(team.carol.client.changed_identities().unwrap(), []);
  let pinned = records::pinned_identities(&team.carol.store).unwrap()[&dave_id].public_key;
  assert_eq!(pinned, team.dave.client.identity_public_key_bytes());
}

/// The key of the admin who signed the reset changed too. Noticing that reads the resets, and judging
/// those looks at the admin again: it ends there, and each change is what it would be alone.
#[tokio::test]
async fn a_changed_key_of_the_admin_who_signed_a_reset_is_noticed_beside_it() {
  let mut team = Team::new().await;
  let (owner_id, dave_id) = (team.owner.client.user_id(), team.dave.client.user_id());
  team.chats_with_dave().await;
  team.owner.client.reset_encryption(dave_id).await.unwrap();
  team.dave = Peer::enroll_with(team.dave.api.clone(), "Dave", no_stagger()).await;
  settle(&mut [&mut team.owner, &mut team.bob, &mut team.dave]).await;
  let code = team.code_of_dave();
  team
    .bob
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();
  let owner_key = team.owner.client.identity_public_key_bytes();
  let changed_key = attacker_key();
  team
    .server
    .replace_identity_key(owner_id, changed_key.as_bytes().to_vec());

  // Carol's app has read nothing since before the reset, and looks at the admin first.
  let space = team.carol.space().await;
  let carol = &mut team.carol.client;
  let channel = carol.create_channel(space, "project-b").await.unwrap();
  // Whether the owner gets in isn't the point.
  let _ = carol.add_member(channel, owner_id).await;
  assert_eq!(carol.changed_identities().unwrap(), [owner_id]);
  carol.add_member(channel, dave_id).await.unwrap();

  assert_eq!(carol.changed_identities().unwrap(), [owner_id]);
  let pinned = records::pinned_identities(&team.carol.store).unwrap();
  assert_eq!(pinned[&owner_id].public_key, owner_key);
  assert_eq!(pinned[&owner_id].maybe_changed_to, Some(*changed_key.as_bytes()));
  assert_eq!(
    pinned[&dave_id].public_key,
    team.dave.client.identity_public_key_bytes()
  );
}

/// Until an admin compared the new key it is the user's decision (e2ee.md §6.7.2), and the admin's word
/// ends the question.
#[tokio::test]
async fn the_admins_word_ends_a_change_the_user_was_told_of() {
  let mut team = Team::new().await;
  let dave_id = team.dave.client.user_id();
  let chats = team.chats_with_dave().await;
  team.reset_and_enroll_again().await;
  let _ = team.carol.client.add_member(chats[1], dave_id).await;
  let _ = team.carol.client.add_missing_devices(chats[1]).await;
  assert_eq!(team.carol.client.changed_identities().unwrap(), [dave_id]);

  let code = team.code_of_dave();
  team
    .bob
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();
  team.settle().await;

  assert_eq!(team.carol.client.changed_identities().unwrap(), []);
}

/// The setup of a group DM stays open while somebody in it has no device yet, and adds whoever is
/// missing with the whole history. Not somebody who was reset: a server could keep a setup open.
#[tokio::test]
async fn an_unfinished_group_dm_gives_a_reset_person_no_history() {
  let mut team = Team::new().await;
  let (bob_id, dave_id) = (team.bob.client.user_id(), team.dave.client.user_id());
  let erin_api = team.server.add_user("Erin");
  let erin_id = erin_api.user_id();
  let others = [bob_id, dave_id, erin_id];
  let group = team.carol.client.open_group_dm(&others).await.unwrap();
  team.settle().await;
  team.carol.client.send_text(group, None, "before").await.unwrap();
  team.settle().await;
  assert!(team.dave.texts(group).contains(&"before".to_owned()));
  let old_key = team.carol.content_key_of(group, "before").await;
  let is_erin_awaited = |team: &Team| {
    pending_user_additions(team.carol.store.as_ref(), group)
      .unwrap()
      .iter()
      .any(|(user, _)| *user == erin_id)
  };
  assert!(is_erin_awaited(&team), "the setup is still open");

  team.reset_and_enroll_again().await;
  let code = team.code_of_dave();
  team
    .bob
    .client
    .confirm_encryption_reset(dave_id, &code)
    .await
    .unwrap();
  team.settle().await;
  // Every way back in: the return, the setup's repair, and opening the conversation again.
  team.carol.client.open_group_dm(&others).await.unwrap();
  team.apply_pending().await;
  team.assert_dave_is_in(&[group], true);
  assert!(is_erin_awaited(&team), "the setup is still open");
  assert_no_past(&team.dave, group, &old_key);

  // The setup goes on once Erin has a device, and shares the history with Erin only.
  let mut erin = Peer::enroll_with(erin_api, "Erin", no_stagger()).await;
  team.settle().await;
  team.apply_pending().await;
  settle(&mut [&mut team.carol, &mut team.dave, &mut erin]).await;
  assert!(erin.client.has_content_key(group, &old_key));
  assert_no_past(&team.dave, group, &old_key);

  team.carol.client.send_text(group, None, "after").await.unwrap();
  team.settle().await;
  assert!(team.dave.texts(group).contains(&"after".to_owned()));
}

#[tokio::test]
async fn a_refused_reset_leaves_the_role() {
  let mut team = Team::new().await;
  let version = team.owner.client.workspace().unwrap().roster.version;
  let bob_id = team.bob.client.user_id();
  team.server.forget_identity_key(bob_id);
  assert_refused(
    team.owner.client.reset_encryption(bob_id).await,
    IdentityResetRefusal::NothingToReset,
  );
  let workspace = team.owner.client.workspace().unwrap();
  assert!(workspace.is_admin(bob_id));
  assert_eq!(workspace.roster.version, version);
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

  /// Bob, an admin, signs a notice against an owner, which only an owner may, and the server hands
  /// it out.
  #[tokio::test]
  async fn cant_have_an_owner_thrown_out_with_an_admins_help() {
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let mut team = Team::on_clock(&clock).await;
    let owner_id = team.owner.client.user_id();
    let bob_id = team.bob.client.user_id();
    let dave_id = team.dave.client.user_id();
    let with_dave = [
      (owner_id, RosterRole::Owner),
      (bob_id, RosterRole::Admin),
      (dave_id, RosterRole::Owner),
    ];
    team.owner.client.publish_roster(&with_dave).await.unwrap();
    let chats = team.chats_with_dave().await;
    let (everybody, direct) = (chats[0], chats[2]);
    let old_key = team.dave.client.identity_public_key_bytes();
    let (reset_id, notice) = team.bob.client.sign_reset_notice(dave_id, old_key).unwrap();
    team.server.forge_identity_reset(IdentityResetResponse {
      reset_id,
      user_id: dave_id,
      revision: 0,
      status: IdentityResetStatus::Waiting,
      started_at: UnixMillis(1_800_000_000_000),
      notice,
      confirmations: Vec::new(),
      maybe_new_key: None,
    });
    team.settle().await;
    team.apply_pending().await;
    team.assert_dave_is_in(&chats, true);
    clock.advance(PAST_GRACE_MS);
    team.settle().await;
    team.apply_pending().await;
    team.assert_dave_is_in(&chats, true);

    // Once an owner took the person off, the same notice counts: at once where no admin signs.
    team
      .owner
      .client
      .publish_roster(&[(owner_id, RosterRole::Owner), (bob_id, RosterRole::Admin)])
      .await
      .unwrap();
    team.settle().await;
    team.run_reset_rounds().await;
    team.settle_without_dave().await;
    team.assert_dave_is_in(&[direct], false);
    team.assert_dave_is_in(&[everybody], true);
    // Put back before the removal from the channels is due: it isn't carried out any more.
    team.owner.client.publish_roster(&with_dave).await.unwrap();
    team.settle().await;
    clock.advance(PAST_GRACE_MS);
    team.settle().await;
    team.apply_pending().await;
    team.assert_dave_is_in(&[everybody], true);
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
    Self::on_clock(&Arc::from(common::clock())).await
  }

  /// Everybody on a clock the test moves.
  async fn on_clock(clock: &Arc<ManualClock>) -> Self {
    let server = FakeServer::new();
    let enroll = |name: &'static str| {
      Peer::enroll_on_clock(server.add_user(name), name, no_stagger(), Box::new(clock.clone()))
    };
    let mut team = Self {
      owner: enroll("Owner").await,
      bob: enroll("Bob").await,
      carol: enroll("Carol").await,
      dave: enroll("Dave").await,
      server: server.clone(),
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

  /// What the upkeep does every few seconds.
  async fn run_reset_rounds(&mut self) {
    for peer in [&mut self.owner, &mut self.bob, &mut self.carol] {
      peer.client.sync_identity_resets().await.unwrap();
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

#[track_caller]
fn assert_no_past(peer: &Peer, chat: ConversationId, old_key: &[u8]) {
  assert!(
    !peer.client.has_content_key(chat, old_key),
    "no history share reached the new device"
  );
  assert!(!peer.texts(chat).contains(&"before".to_owned()));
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
