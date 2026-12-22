//! Organization recovery end to end (e2ee.md §6.3.1) through the fake server: an owner sets it up,
//! members' clients wrap their backup keys, two admins approve after comparing the code, and a new
//! device reads the old messages. Then everything an admin's device or a member's must refuse.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::{PASSPHRASE, Peer, TestClient, clock, options, settings, settle};
use rand_core::OsRng;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::{
  OrgRecoveryAttempt, OrgRecoveryProgress, OrgRecoveryStart, org_recovery_overview,
};
use teamcraft_core::store::{LocalStore, MemoryStore, Table};
use teamcraft_core::upkeep::Upkeep;
use teamcraft_core::workspace::RosterRole;
use teamcraft_core::{
  Client, CoreError, EnrollmentOptions, EnrollmentSecret, NewBackupSecret, OrgRecoveryRefusal,
  PendingEnrollment,
};
use teamcraft_crypto::org_recovery::{RecoveryRequestKey, org_key_of_wrap_list};
use teamcraft_crypto::recovery_key::RecoveryKey;
use teamcraft_crypto::secret::SecretBytes;
use teamcraft_proto::org_recovery_overview::{
  OpenRecoveryRequest, OrgRecoveryOverview, OrgRecoverySetupState, RecoveryStanding, RenewalReason,
};
use teamcraft_proto::{ConversationId, OrgRecoveryPolicy, RecoveryRequestStatus, UserId, WorkspacePolicy};

#[tokio::test]
async fn two_admins_recover_a_user_who_lost_everything() {
  let new_passphrase = || SecretBytes::new(b"Dave's new passphrase".to_vec());
  recover_through_two_admins(
    NewBackupSecret::Passphrase(new_passphrase()),
    EnrollmentSecret::Passphrase(new_passphrase()),
  )
  .await;
}

/// The phones (#1701): the recovered account is protected by a new recovery kit, not a passphrase.
#[tokio::test]
async fn a_recovered_user_gets_a_new_recovery_kit() {
  let kit = RecoveryKey::generate(&mut OsRng);
  recover_through_two_admins(
    NewBackupSecret::RecoveryKey(kit.duplicate()),
    EnrollmentSecret::RecoveryKey(kit),
  )
  .await;
}

/// Setup, wrap, request, two approvals, combine, a new device that reads the old messages, and the
/// rotation. `new_secret` protects Dave's fresh backup key; `unlock_after` sets up another device.
async fn recover_through_two_admins(new_secret: NewBackupSecret, unlock_after: EnrollmentSecret) {
  let mut team = Team::with_recovery().await;
  let dave_id = team.dave.client.user_id();
  let old_org_key = team.org_key_of_dave().unwrap();
  let channel = team.history().await;
  let wrapped = team.server.wrapped_backup_keys_of(dave_id).unwrap();

  // Dave lost his phone and his kit. His new device shows a code, which he reads to the admins.
  let attempt = team.dave_asks().await;
  let code = attempt.verification_code();
  assert_eq!(team.standing_for_bob().await, RecoveryStanding::CanApprove);
  team
    .bob
    .client
    .approve_org_recovery(attempt.request_id(), &code)
    .await
    .unwrap();
  assert_eq!(team.standing_for_bob().await, RecoveryStanding::Approved);
  assert_eq!(
    attempt.progress(&team.dave.api).await.unwrap(),
    OrgRecoveryProgress::Waiting {
      approvals: 1,
      required_approvals: 2
    }
  );
  // Bob's app is closed when the owner approves; he hands his share in once it runs again.
  team.restart_bob().await;
  team
    .owner
    .client
    .approve_org_recovery(attempt.request_id(), &code)
    .await
    .unwrap();
  assert_eq!(team.standing_for(true).await, RecoveryStanding::Unlocking);
  team.bob.client.refresh_org_recovery().await.unwrap();
  // Handing in is done once, however often the round runs.
  let shares_in = || {
    team
      .server
      .recovery_request_of(attempt.request_id())
      .unwrap()
      .shares_received
  };
  assert_eq!(shares_in(), 1);
  team.owner.client.refresh_org_recovery().await.unwrap();
  assert_eq!(
    attempt.progress(&team.dave.api).await.unwrap(),
    OrgRecoveryProgress::Ready
  );
  assert!(overview(&team.owner).requests.is_empty());

  let secret = attempt
    .enrollment_secret(&team.dave.api, new_secret)
    .await
    .unwrap()
    .unwrap();
  let mut new_device = enroll_device(&team.dave, secret).await.unwrap();
  assert_eq!(
    new_device.identity_fingerprint(),
    team.dave.client.identity_fingerprint()
  );

  // With the recovered key bag the new device reads Dave's history once it is in the group.
  team.owner.client.add_missing_devices(channel).await.unwrap();
  new_device.sync_welcomes().await.unwrap();
  new_device.load_older_messages(channel).await.unwrap();
  assert_eq!(texts_of(&new_device, channel), vec!["before Dave lost his phone"]);

  // The admins saw the old backup key, so the account moved to a new one (security review B5):
  // the old passphrase no longer opens the key bag, the new secret does.
  assert_ne!(team.server.wrapped_backup_keys_of(dave_id).unwrap(), wrapped);
  assert!(
    enroll_device(&team.dave, options(PASSPHRASE).secret)
      .await
      .is_err()
  );
  let with_new = enroll_device(&team.dave, unlock_after).await.unwrap();
  assert_eq!(
    with_new.identity_fingerprint(),
    team.dave.client.identity_fingerprint()
  );

  // The owner's device knows the old org secret now: the console asks for a new key, and members
  // follow the roster to it (security review B4).
  assert!(renewal(&overview(&team.owner)).contains(&RenewalReason::Used));
  team.bob.client.refresh_org_recovery().await.unwrap();
  assert!(overview(&team.bob).is_renewal_due());
  team.owner.client.set_up_org_recovery().await.unwrap();
  assert!(!overview(&team.owner).is_renewal_due());
  new_device.sync_workspace().await.unwrap();
  assert!(new_device.reconcile_org_recovery().await.unwrap());
  let new_org_key = team.org_key_of_dave().unwrap();
  assert_ne!(new_org_key, old_org_key);
  assert!(
    !new_device.reconcile_org_recovery().await.unwrap(),
    "nothing to do once wrapped to the current key"
  );
}

mod wrapping {
  use super::*;

  /// Members do nothing for it: the wrap comes and goes with the signed roster and policy.
  #[tokio::test]
  async fn the_wrap_follows_the_signed_policy() {
    let mut team = Team::with_recovery().await;
    assert!(team.org_key_of_dave().is_some());
    team
      .publish_policy(OrgRecoveryPolicy {
        is_enabled_for_members: false,
        ..WorkspacePolicy::default().org_recovery
      })
      .await;
    assert_eq!(team.org_key_of_dave(), None, "dropped once the policy is off");
    team.publish_policy(WorkspacePolicy::default().org_recovery).await;
    assert!(team.org_key_of_dave().is_some());
    // Dave's own passphrase still opens the account after all of it.
    enroll_device(&team.dave, options(PASSPHRASE).secret)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn nothing_is_wrapped_without_an_org_key_in_the_roster() {
    let mut team = Team::new().await;
    // Shares the server claims to have say nothing: only the roster names the key.
    assert!(!team.dave.client.reconcile_org_recovery().await.unwrap());
    assert_eq!(team.org_key_of_dave(), None);
    team.owner.client.refresh_org_recovery().await.unwrap();
    assert_eq!(overview(&team.owner).setup, OrgRecoverySetupState::NotSetUp);
  }

  /// An upload that fails is not lost: the key bag stays dirty and the next account sync sends it.
  #[tokio::test]
  async fn a_wrap_made_offline_goes_out_later() {
    let mut team = Team::new().await;
    team.owner.client.set_up_org_recovery().await.unwrap();
    team.dave.client.sync_workspace().await.unwrap();
    team.server.set_offline(team.dave.client.user_id(), true);
    assert!(team.dave.client.reconcile_org_recovery().await.is_err());
    assert_eq!(team.org_key_of_dave(), None);
    team.server.set_offline(team.dave.client.user_id(), false);
    team.dave.client.sync_account_data().await.unwrap();
    assert!(team.org_key_of_dave().is_some());
  }
}

mod setup {
  use super::*;

  #[tokio::test]
  async fn only_owners_set_it_up() {
    let mut team = Team::new().await;
    assert!(matches!(
      team.bob.client.set_up_org_recovery().await,
      Err(CoreError::NotAnOwner)
    ));
    assert!(matches!(
      team.dave.client.set_up_org_recovery().await,
      Err(CoreError::NotAnOwner)
    ));
    assert!(team.server.org_recovery_versions().is_empty());
  }

  #[tokio::test]
  async fn it_takes_as_many_admins_as_must_approve() {
    let mut team = Team::new().await;
    team.publish_roster(&[]).await;
    assert!(matches!(
      team.owner.client.set_up_org_recovery().await,
      Err(CoreError::OrgRecovery(OrgRecoveryRefusal::TooFewAdmins {
        required: 2,
        available: 1
      }))
    ));
  }

  /// An owner's role is signed after their app connected: the console's view comes with the roster,
  /// and follows the policy, with nothing asking for it.
  #[tokio::test]
  async fn the_console_hears_of_a_role_signed_after_connecting() {
    let server = FakeServer::new();
    let mut owner = Peer::enroll(&server, "Owner").await;
    let mut upkeep = Upkeep::new(Duration::from_secs(60));
    upkeep.run_member_rounds(&mut owner.client).await;
    assert_eq!(org_recovery_overview(owner.client.store()).unwrap(), None);

    let owner_id = owner.client.user_id();
    server.set_admin(owner_id);
    owner
      .client
      .publish_roster(&[(owner_id, RosterRole::Owner)])
      .await
      .unwrap();
    assert!(upkeep.run_member_rounds(&mut owner.client).await);
    assert!(overview(&owner).is_enabled);

    owner
      .client
      .publish_policy(WorkspacePolicy {
        org_recovery: OrgRecoveryPolicy {
          is_enabled_for_members: false,
          ..WorkspacePolicy::default().org_recovery
        },
        ..WorkspacePolicy::default()
      })
      .await
      .unwrap();
    upkeep.run_member_rounds(&mut owner.client).await;
    assert!(!overview(&owner).is_enabled);
  }

  /// The console says who holds a share, and asks for a new key when the admins changed.
  #[tokio::test]
  async fn changed_admins_ask_for_a_renewal() {
    let mut team = Team::with_recovery().await;
    let (owner_id, bob_id, dave_id) = team.ids();
    team.owner.client.refresh_org_recovery().await.unwrap();
    let OrgRecoverySetupState::SetUp {
      holders,
      is_held_here,
      renewal: reasons,
      ..
    } = overview(&team.owner).setup
    else {
      panic!("not set up");
    };
    assert_eq!(holders.len(), 2);
    assert!(holders.contains(&owner_id) && holders.contains(&bob_id));
    assert!(is_held_here);
    // They share no conversation, and the console still names him.
    let people = overview(&team.owner).people;
    assert!(
      people
        .iter()
        .any(|person| person.id == bob_id && !person.display_name.is_empty())
    );
    assert!(reasons.is_empty());

    // Dave replaces Bob as an admin.
    team.publish_roster(&[dave_id]).await;
    team.owner.client.refresh_org_recovery().await.unwrap();
    let shown = overview(&team.owner);
    assert_eq!(
      renewal(&shown),
      vec![
        RenewalReason::TooFewHolders,
        RenewalReason::FormerAdmins { users: vec![bob_id] },
        RenewalReason::AdminsWithoutShare { users: vec![dave_id] },
      ]
    );
    assert!(shown.is_renewal_due());
    team.owner.client.set_up_org_recovery().await.unwrap();
    assert!(renewal(&overview(&team.owner)).is_empty());
    // Bob is no admin any more: his device forgets what it showed.
    team.bob.client.sync_workspace().await.unwrap();
    team.bob.client.refresh_org_recovery().await.unwrap();
    assert_eq!(org_recovery_overview(team.bob.client.store()).unwrap(), None);
  }

  /// The server withholds an admin's device list, so it could offer a device they revoked: that
  /// admin gets no share, and the console says so.
  #[tokio::test]
  async fn an_admin_without_a_device_list_gets_no_share() {
    let mut team = Team::new().await;
    let (owner_id, bob_id, dave_id) = team.ids();
    team.publish_roster(&[bob_id, dave_id]).await;
    withhold_device_list(&team.server, &team.owner, bob_id);
    team.owner.client.set_up_org_recovery().await.unwrap();
    let shown = overview(&team.owner);
    let OrgRecoverySetupState::SetUp { holders, .. } = &shown.setup else {
      panic!("not set up");
    };
    assert_eq!(holders.len(), 2);
    assert!(holders.contains(&owner_id) && holders.contains(&dave_id));
    assert_eq!(
      renewal(&shown),
      vec![RenewalReason::AdminsWithoutShare { users: vec![bob_id] }]
    );
  }

  /// Who handed a share in knows that the combining admin can know the key, whatever the server
  /// says about it, until the key is renewed.
  #[tokio::test]
  async fn an_approver_remembers_the_use_the_server_hides() {
    let mut team = Team::with_recovery().await;
    let first = team.dave_asks().await;
    team.approve_by_both(&first).await;
    team.server.hide_org_key_use();
    team.bob.client.refresh_org_recovery().await.unwrap();
    assert_eq!(renewal(&overview(&team.bob)), vec![RenewalReason::Used]);

    // Renewed: the note was about the key before.
    team.owner.client.set_up_org_recovery().await.unwrap();
    team.bob.client.sync_workspace().await.unwrap();
    team.bob.client.refresh_org_recovery().await.unwrap();
    assert!(renewal(&overview(&team.bob)).is_empty());
  }

  /// A later recovery with an earlier key, for somebody still wrapped to it, doesn't make the
  /// approver forget that the current key was used.
  #[tokio::test]
  async fn using_an_earlier_key_keeps_the_note_about_the_current_one() {
    let mut team = Team::with_recovery().await;
    let mut erin = Peer::enroll(&team.server, "Erin").await;
    erin.client.sync_workspace().await.unwrap();
    assert!(erin.client.reconcile_org_recovery().await.unwrap());
    let with_earlier_key = OrgRecoveryAttempt::start(&erin.api).await.unwrap();
    let OrgRecoveryStart::Started(with_earlier_key) = with_earlier_key else {
      panic!("recovery is unavailable");
    };
    team.owner.client.set_up_org_recovery().await.unwrap();
    team.settle().await;

    let with_current_key = team.dave_asks().await;
    team.approve_by_both(&with_current_key).await;
    team.server.hide_org_key_use();
    team.approve_by_both(&with_earlier_key).await;
    team.server.hide_org_key_use();
    team.bob.client.refresh_org_recovery().await.unwrap();
    assert!(renewal(&overview(&team.bob)).contains(&RenewalReason::Used));
    assert_eq!(
      with_earlier_key.progress(&erin.api).await.unwrap(),
      OrgRecoveryProgress::Ready
    );
  }

  /// A person still wrapped to the key before can be recovered after a renewal.
  #[tokio::test]
  async fn a_renewal_strands_nobody() {
    let mut team = Team::with_recovery().await;
    let attempt = team.dave_asks().await;
    team.owner.client.set_up_org_recovery().await.unwrap();
    assert_eq!(team.server.org_recovery_versions(), vec![2, 1]);
    team.approve_by_both(&attempt).await;
    assert_eq!(
      attempt.progress(&team.dave.api).await.unwrap(),
      OrgRecoveryProgress::Ready
    );
  }
}

mod refusals {
  use super::*;

  #[tokio::test]
  async fn a_wrong_code_approves_nothing() {
    let mut team = Team::with_recovery().await;
    let attempt = team.dave_asks().await;
    for code in ["", "0000", "0000-0000-0000-0000-0000-0000-0000-0000"] {
      assert_refused(
        team
          .bob
          .client
          .approve_org_recovery(attempt.request_id(), code)
          .await,
        OrgRecoveryRefusal::CodeMismatch,
      );
    }
    team.assert_nobody_approved(&attempt);
  }

  /// The server shows the admins a key of its own: the code Dave reads out doesn't fit it.
  #[tokio::test]
  async fn a_swapped_request_key_is_refused() {
    let mut team = Team::with_recovery().await;
    let attempt = team.dave_asks().await;
    let servers_key = RecoveryRequestKey::generate(&mut OsRng).public_key();
    team
      .server
      .swap_recovery_request_key(attempt.request_id(), *servers_key.as_bytes());
    assert_refused(
      team
        .bob
        .client
        .approve_org_recovery(attempt.request_id(), &attempt.verification_code())
        .await,
      OrgRecoveryRefusal::CodeMismatch,
    );
    team.assert_nobody_approved(&attempt);
  }

  /// The server swaps the key only after the admin compared the code: this device handed nothing
  /// in, and says that the recovery failed.
  #[tokio::test]
  async fn a_key_swapped_after_the_approval_gets_no_share() {
    let mut team = Team::with_recovery().await;
    let attempt = team.dave_asks().await;
    let code = attempt.verification_code();
    team
      .bob
      .client
      .approve_org_recovery(attempt.request_id(), &code)
      .await
      .unwrap();
    team
      .owner
      .client
      .approve_org_recovery(attempt.request_id(), &code)
      .await
      .unwrap();
    let servers_key = RecoveryRequestKey::generate(&mut OsRng).public_key();
    team
      .server
      .swap_recovery_request_key(attempt.request_id(), *servers_key.as_bytes());
    assert_eq!(team.standing_for_bob().await, RecoveryStanding::Failed);
    let request = team.server.recovery_request_of(attempt.request_id()).unwrap();
    assert_eq!(request.shares_received, 0);
  }

  /// Without the combining admin's device list nothing vouches for the device the server names: no
  /// share, until the list shows up.
  #[tokio::test]
  async fn a_combiner_without_a_device_list_gets_no_share() {
    let mut team = Team::with_recovery().await;
    let owner_id = team.owner.client.user_id();
    let attempt = team.dave_asks().await;
    let list = team.server.device_list_of(owner_id).unwrap();
    withhold_device_list(&team.server, &team.bob, owner_id);
    team.approve_by_both(&attempt).await;
    let shares_in = |server: &FakeServer| {
      let request = server.recovery_request_of(attempt.request_id()).unwrap();
      request.shares_received
    };
    assert_eq!(shares_in(&team.server), 0);
    assert_eq!(team.standing_for_bob().await, RecoveryStanding::Unlocking);
    assert!(
      renewal(&overview(&team.bob)).is_empty(),
      "nothing was handed over"
    );

    team.server.serve_device_list(owner_id, list);
    team.bob.client.refresh_org_recovery().await.unwrap();
    assert_eq!(shares_in(&team.server), 1);
    assert_eq!(renewal(&overview(&team.bob)), vec![RenewalReason::Used]);
  }

  /// The server takes one approval for enough: one share opens nothing.
  #[tokio::test]
  async fn one_admin_alone_cannot_recover() {
    let mut team = Team::with_recovery().await;
    team.server.require_recovery_approvals(1);
    let attempt = team.dave_asks().await;
    assert_refused(
      team
        .bob
        .client
        .approve_org_recovery(attempt.request_id(), &attempt.verification_code())
        .await,
      OrgRecoveryRefusal::SharesUnusable,
    );
    assert_eq!(team.standing_for_bob().await, RecoveryStanding::Failed);
    let request = team.server.recovery_request_of(attempt.request_id()).unwrap();
    assert!(!request.has_result);
  }

  /// The server calls Dave an admin; the signed roster doesn't.
  #[tokio::test]
  async fn somebody_the_roster_does_not_name_cannot_approve() {
    let team = Team::with_recovery().await;
    let mut erin = Peer::enroll(&team.server, "Erin").await;
    team.server.set_admin(erin.client.user_id());
    let attempt = team.dave_asks().await;
    assert!(matches!(
      erin
        .client
        .approve_org_recovery(attempt.request_id(), &attempt.verification_code())
        .await,
      Err(CoreError::NotAnAdmin(_))
    ));
    team.assert_nobody_approved(&attempt);
  }

  #[tokio::test]
  async fn nobody_approves_their_own_recovery() {
    let mut team = Team::with_recovery().await;
    let OrgRecoveryStart::Started(attempt) = OrgRecoveryAttempt::start(&team.bob.api).await.unwrap() else {
      panic!("Bob is wrapped too");
    };
    assert_refused(
      team
        .bob
        .client
        .approve_org_recovery(attempt.request_id(), &attempt.verification_code())
        .await,
      OrgRecoveryRefusal::OwnRequest,
    );
    assert_eq!(team.standing_for_bob().await, RecoveryStanding::Own);
    team.assert_nobody_approved(&attempt);
  }

  /// Dave's bag is wrapped to a key only the server ever named.
  #[tokio::test]
  async fn an_org_key_no_roster_named_is_refused() {
    let mut team = Team::with_recovery().await;
    let attempt = team.dave_asks().await;
    team.server.claim_recovery_org_key(attempt.request_id(), [7; 32]);
    assert_refused(
      team
        .bob
        .client
        .approve_org_recovery(attempt.request_id(), &attempt.verification_code())
        .await,
      OrgRecoveryRefusal::UnknownOrgKey,
    );
    team.assert_nobody_approved(&attempt);
  }

  #[tokio::test]
  async fn a_policy_that_is_off_is_respected() {
    let mut team = Team::with_recovery().await;
    let attempt = team.dave_asks().await;
    team
      .publish_policy(OrgRecoveryPolicy {
        is_enabled_for_members: false,
        ..WorkspacePolicy::default().org_recovery
      })
      .await;
    assert_refused(
      team
        .bob
        .client
        .approve_org_recovery(attempt.request_id(), &attempt.verification_code())
        .await,
      OrgRecoveryRefusal::NotCovered,
    );
    assert_eq!(team.standing_for_bob().await, RecoveryStanding::NotCovered);
    team.assert_nobody_approved(&attempt);
  }

  #[tokio::test]
  async fn a_closed_request_cannot_be_approved_or_denied() {
    let mut team = Team::with_recovery().await;
    let attempt = team.dave_asks().await;
    team
      .owner
      .client
      .deny_org_recovery(attempt.request_id())
      .await
      .unwrap();
    let request = team.server.recovery_request_of(attempt.request_id()).unwrap();
    assert_eq!(request.status, RecoveryRequestStatus::Denied);
    assert_refused(
      team
        .bob
        .client
        .approve_org_recovery(attempt.request_id(), &attempt.verification_code())
        .await,
      OrgRecoveryRefusal::RequestClosed,
    );
    assert_refused(
      team.bob.client.deny_org_recovery(attempt.request_id()).await,
      OrgRecoveryRefusal::RequestClosed,
    );
  }
}

/// An owner, an admin and a member, each on one device.
struct Team {
  server: FakeServer,
  owner: Peer,
  bob: Peer,
  dave: Peer,
}

impl Team {
  async fn new() -> Self {
    let server = FakeServer::new();
    let mut team = Self {
      owner: Peer::enroll(&server, "Owner").await,
      bob: Peer::enroll(&server, "Bob").await,
      dave: Peer::enroll(&server, "Dave").await,
      server,
    };
    let (owner_id, bob_id, _) = team.ids();
    team.server.set_admin(owner_id);
    team.server.set_admin(bob_id);
    team.publish_roster(&[bob_id]).await;
    team
  }

  /// The owner set recovery up; everybody's client heard of it and did its part.
  async fn with_recovery() -> Self {
    let mut team = Self::new().await;
    team.owner.client.set_up_org_recovery().await.unwrap();
    team.settle().await;
    assert!(team.org_key_of_dave().is_some(), "wrapped without Dave's doing");
    team
  }

  fn ids(&self) -> (UserId, UserId, UserId) {
    (
      self.owner.client.user_id(),
      self.bob.client.user_id(),
      self.dave.client.user_id(),
    )
  }

  async fn settle(&mut self) {
    settle(&mut [&mut self.owner, &mut self.bob, &mut self.dave]).await;
  }

  async fn publish_roster(&mut self, admins: &[UserId]) {
    let mut members = vec![(self.owner.client.user_id(), RosterRole::Owner)];
    for admin in admins {
      self.server.set_admin(*admin);
      members.push((*admin, RosterRole::Admin));
    }
    self.owner.client.publish_roster(&members).await.unwrap();
    self.settle().await;
  }

  async fn publish_policy(&mut self, org_recovery: OrgRecoveryPolicy) {
    self
      .owner
      .client
      .publish_policy(WorkspacePolicy {
        org_recovery,
        ..WorkspacePolicy::default()
      })
      .await
      .unwrap();
    self.settle().await;
  }

  /// A channel with a message Dave can read.
  async fn history(&mut self) -> ConversationId {
    let space = self.owner.space().await;
    let channel = self.owner.client.create_channel(space, "history").await.unwrap();
    let dave_id = self.dave.client.user_id();
    self.owner.client.add_member(channel, dave_id).await.unwrap();
    self.settle().await;
    self
      .owner
      .client
      .send_text(channel, None, "before Dave lost his phone")
      .await
      .unwrap();
    self.settle().await;
    self.dave.client.upload_key_bag().await.unwrap();
    channel
  }

  async fn dave_asks(&self) -> OrgRecoveryAttempt {
    match OrgRecoveryAttempt::start(&self.dave.api).await.unwrap() {
      OrgRecoveryStart::Started(attempt) => attempt,
      OrgRecoveryStart::Unavailable => panic!("recovery is unavailable"),
    }
  }

  async fn approve_by_both(&mut self, attempt: &OrgRecoveryAttempt) {
    let code = attempt.verification_code();
    let id = attempt.request_id();
    self.bob.client.approve_org_recovery(id, &code).await.unwrap();
    self.owner.client.approve_org_recovery(id, &code).await.unwrap();
    self.bob.client.refresh_org_recovery().await.unwrap();
    self.owner.client.refresh_org_recovery().await.unwrap();
  }

  /// Bob's app starts again from its store.
  async fn restart_bob(&mut self) {
    let mut client = Client::open(self.bob.api.clone(), self.bob.store.clone(), clock(), settings())
      .unwrap()
      .unwrap();
    let (gateway, _) = client.connect_gateway().await.unwrap();
    self.bob.client = client;
    self.bob.gateway = gateway;
  }

  async fn standing_for_bob(&mut self) -> RecoveryStanding {
    self.standing_for(false).await
  }

  async fn standing_for(&mut self, is_owner: bool) -> RecoveryStanding {
    let peer = if is_owner { &mut self.owner } else { &mut self.bob };
    peer.client.refresh_org_recovery().await.unwrap();
    let requests: Vec<OpenRecoveryRequest> = overview(peer).requests;
    assert_eq!(requests.len(), 1);
    requests[0].standing
  }

  /// The org key Dave's stored key bag is wrapped to.
  fn org_key_of_dave(&self) -> Option<[u8; 32]> {
    let wraps = self
      .server
      .wrapped_backup_keys_of(self.dave.client.user_id())
      .unwrap();
    org_key_of_wrap_list(&wraps).map(|key| *key.as_bytes())
  }

  fn assert_nobody_approved(&self, attempt: &OrgRecoveryAttempt) {
    let request = self.server.recovery_request_of(attempt.request_id()).unwrap();
    assert_eq!(request.status, RecoveryRequestStatus::Pending);
    assert!(request.approvals.is_empty());
  }
}

/// The server shows nobody `user`'s device list, and `peer` never saw it.
fn withhold_device_list(server: &FakeServer, peer: &Peer, user: UserId) {
  server.forget_device_list(user);
  peer.store.delete(Table::DeviceLists, &user.to_string()).unwrap();
}

fn overview(peer: &Peer) -> OrgRecoveryOverview {
  org_recovery_overview(peer.client.store()).unwrap().unwrap()
}

fn renewal(overview: &OrgRecoveryOverview) -> Vec<RenewalReason> {
  overview.renewal().to_vec()
}

fn assert_refused(outcome: Result<(), CoreError>, expected: OrgRecoveryRefusal) {
  match outcome {
    Err(CoreError::OrgRecovery(refusal)) => assert_eq!(refusal, expected),
    other => panic!("expected {expected:?}, got {other:?}"),
  }
}

/// Sets up a fresh device of `person`'s account with `secret`.
async fn enroll_device(person: &Peer, secret: EnrollmentSecret) -> Result<TestClient, CoreError> {
  PendingEnrollment::new()
    .complete(
      person.api.clone(),
      Arc::new(MemoryStore::new()),
      clock(),
      settings(),
      EnrollmentOptions {
        secret,
        ..options(PASSPHRASE)
      },
    )
    .await
}

fn texts_of(client: &TestClient, channel: ConversationId) -> Vec<String> {
  teamcraft_core::store::LocalStore::messages(
    client.store().as_ref(),
    channel,
    teamcraft_core::store::MessageFilter::TopLevel,
  )
  .unwrap()
  .into_iter()
  .filter_map(|message| match message.content {
    teamcraft_core::store::MessageContent::Text { body, .. } => Some(body),
    _ => None,
  })
  .collect()
}
