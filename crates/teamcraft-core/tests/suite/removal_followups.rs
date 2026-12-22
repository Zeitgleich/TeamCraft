//! What happens around a removal when it doesn't go through at once (e2ee.md §4.6, removal
//! order): people the server dropped who are still in the group, an admin's change that would get
//! too old, refused removals, announcements after a crash, a server refusing the queue, and a
//! welcome whose join was cut off. Through the fake server, with injected clocks.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use crate::common;

use common::{PASSPHRASE, Peer, options, settings, settle};
use teamcraft_core::api::ServerApi;
use teamcraft_core::api::fake::{FakeServer, NetworkCut};
use teamcraft_core::client::{
  RemovalStatus, all_group_leftovers, group_leftovers, is_queue_refused, pending_removals,
  unconfirmed_removals,
};
use teamcraft_core::clock::ManualClock;
use teamcraft_core::store::{
  ConversationEvent, LocalStore, MemoryStore, MessageContent, MessageFilter, Table,
};
use teamcraft_core::workspace::RosterRole;
use teamcraft_core::{Client, ClientSettings, CoreError, PendingEnrollment};
use teamcraft_crypto::mls::MAX_CHANGE_AGE_EPOCHS;
use teamcraft_proto::{
  ChannelRole, ConversationId, ErrorCode, LastAdminChoice, LastAdminDecision, ListMlsMessagesQuery,
  MlsMessageKind, UserId,
};

const HOUR: Duration = Duration::from_secs(60 * 60);
const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

mod left_in_group {
  use super::*;

  /// The server drops Carol without any signed change: nobody signs her removal on its word (A8)
  /// and members are never asked (#661); after two fresh member lists agree, she is listed for
  /// the admin console.
  #[tokio::test]
  async fn somebody_only_the_server_dropped_is_listed_for_admins_and_never_removed() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let alice_id = alice.client.user_id();
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner)])
      .await
      .unwrap();
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let commits_before = commits(&alice, channel).await;
    let epoch_before = epoch(&mut alice, channel);
    let carol_id = carol.client.user_id();

    server.remove_member_as_admin(channel, carol_id);
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    // One mismatch is not enough.
    assert!(group_leftovers(alice.store.as_ref(), channel).unwrap().is_empty());

    alice.client.sync_mls(channel).await.unwrap();
    bob.client.sync_mls(channel).await.unwrap();
    assert_eq!(commits(&alice, channel).await, commits_before);
    assert_eq!(
      group_leftovers(alice.store.as_ref(), channel).unwrap(),
      [carol_id]
    );
    assert_eq!(group_leftovers(bob.store.as_ref(), channel).unwrap(), [carol_id]);
    assert_eq!(
      all_group_leftovers(alice.store.as_ref()).unwrap(),
      [(channel, carol_id)]
    );
    #[cfg(feature = "ui")]
    {
      use teamcraft_client_api::backend::ChatBackend;
      assert!(common::backend_of(&alice).membership_issues(channel).is_empty());
      assert!(common::backend_of(&bob).membership_issues(channel).is_empty());
      assert_eq!(
        common::backend_of(&alice).group_leftovers(),
        [(channel, carol_id)]
      );
    }
    // There is nothing to click: no removal is signed on the server's word.
    let error = alice.client.retry_removal(channel, carol_id).await.unwrap_err();
    assert!(!error.is_transient(), "{error}");
    alice.client.sync_mls(channel).await.unwrap();
    assert_eq!(commits(&alice, channel).await, commits_before);
    assert_eq!(epoch(&mut alice, channel), epoch_before);
  }

  /// Issue #661: a member who joined while this device's member list was stale is in the group
  /// but not in the cached list. A fresh list shows them, so they never count as left over.
  #[tokio::test]
  async fn a_member_missing_only_from_a_stale_cache_is_never_a_leftover() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();
    let key = channel.to_string();
    let cached = alice.store.get(Table::Members, &key).unwrap().unwrap();
    let mut stale: serde_json::Value = serde_json::from_slice(&cached).unwrap();
    stale["members"]
      .as_array_mut()
      .unwrap()
      .retain(|member| member["user"]["id"] != serde_json::json!(carol_id));
    alice
      .store
      .put(Table::Members, &key, &serde_json::to_vec(&stale).unwrap())
      .unwrap();

    for _ in 0..3 {
      alice.client.sync_mls(channel).await.unwrap();
    }

    assert!(group_leftovers(alice.store.as_ref(), channel).unwrap().is_empty());
    // The fresh list replaced the stale cache.
    let refreshed: serde_json::Value =
      serde_json::from_slice(&alice.store.get(Table::Members, &key).unwrap().unwrap()).unwrap();
    assert!(
      refreshed["members"]
        .as_array()
        .unwrap()
        .iter()
        .any(|member| member["user"]["id"] == serde_json::json!(carol_id))
    );
    #[cfg(feature = "ui")]
    {
      use teamcraft_client_api::backend::ChatBackend;
      assert!(common::backend_of(&alice).group_leftovers().is_empty());
    }
  }

  /// Somebody the server lists again isn't removed by the click.
  #[tokio::test]
  async fn the_click_does_nothing_for_somebody_the_server_lists() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let commits_before = commits(&alice, channel).await;

    let error = alice
      .client
      .retry_removal(channel, carol.client.user_id())
      .await
      .unwrap_err();
    assert!(!error.is_transient(), "{error}");
    assert_eq!(commits(&alice, channel).await, commits_before);
  }
}

mod admin_outside_the_group {
  use super::*;

  /// "Remove from all chats" (#631): the admin's client signs Carol's removal from her channel,
  /// the members commit it (her devices leave, keys rotate), and only then does the server drop
  /// the rest. Only admins of the signed roster can.
  #[tokio::test]
  async fn removal_from_all_chats_is_signed_by_the_admin_and_committed_by_members() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let (alice_id, admin_id) = (alice.client.user_id(), admin.client.user_id());
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner), (admin_id, RosterRole::Admin)])
      .await
      .unwrap();
    server.set_admin(admin_id);
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;
    let carol_id = carol.client.user_id();
    let commits_before = commits(&alice, channel).await;

    let error = bob
      .client
      .admin_remove_from_all_chats(carol_id)
      .await
      .unwrap_err();
    assert!(
      matches!(error, teamcraft_core::CoreError::NotAnAdmin(_)),
      "{error}"
    );

    admin.client.admin_remove_from_all_chats(carol_id).await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, 1);
    assert!(!is_listed(&alice, channel, carol_id).await);
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;

    assert_eq!(commits(&alice, channel).await, commits_before + 1);
    assert_eq!(epoch(&mut alice, channel), epoch(&mut bob, channel));
    assert!(group_leftovers(alice.store.as_ref(), channel).unwrap().is_empty());
  }

  /// The admin can't see the members' commit; it learns the group's epoch and signs again
  /// before members would refuse the change as too old, then stops watching.
  #[tokio::test]
  async fn the_admin_signs_again_before_the_change_gets_too_old() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let (alice_id, admin_id) = (alice.client.user_id(), admin.client.user_id());
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner), (admin_id, RosterRole::Admin)])
      .await
      .unwrap();
    server.set_admin(admin_id);
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    admin.client.admin_remove_member(channel, carol_id).await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, 1);
    assert!(!is_listed(&alice, channel, carol_id).await);

    // Members committed other changes meanwhile (the fake only moves the epoch).
    server.bump_epoch(channel, MAX_CHANGE_AGE_EPOCHS / 2);
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, 1, "not due yet");

    clock.advance(millis(HOUR));
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, 2, "signed again");

    // Fresh again: the next check only looks.
    clock.advance(millis(HOUR));
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, 2);

    // Still within `removal_watch` of the first signing: signed again.
    clock.advance(millis(29 * DAY));
    server.bump_epoch(channel, MAX_CHANGE_AGE_EPOCHS / 2);
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, 3);

    // Signing again doesn't extend the watch: 31 days after the first signing it is over.
    clock.advance(millis(2 * DAY));
    server.bump_epoch(channel, MAX_CHANGE_AGE_EPOCHS / 2);
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, 3);
  }

  /// Somebody added Carol back after the admin's removal: the admin, who sees the server list
  /// her again, doesn't sign her removal again, and doesn't forget it either: it waits as
  /// unconfirmed until the admin keeps her.
  #[tokio::test]
  async fn the_admin_does_not_sign_again_after_the_user_was_added_back() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let (alice_id, admin_id) = (alice.client.user_id(), admin.client.user_id());
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner), (admin_id, RosterRole::Admin)])
      .await
      .unwrap();
    server.set_admin(admin_id);
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    admin.client.admin_remove_member(channel, carol_id).await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    alice.client.add_member(channel, carol_id).await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    assert!(is_listed(&alice, channel, carol_id).await);
    let before = proposals_by(&alice, &admin, channel).await;

    server.bump_epoch(channel, MAX_CHANGE_AGE_EPOCHS / 2);
    clock.advance(millis(HOUR));
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, before);
    assert!(is_listed(&alice, channel, carol_id).await);
    assert_eq!(
      unconfirmed_removals(admin.store.as_ref()).unwrap(),
      [(channel, carol_id)]
    );

    // It waits for the admin, however long.
    clock.advance(millis(2 * DAY));
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, before);
    admin.client.discard_removal(channel, carol_id).await.unwrap();
    assert!(unconfirmed_removals(admin.store.as_ref()).unwrap().is_empty());
    assert!(is_listed(&alice, channel, carol_id).await);
  }

  /// A hostile server lists Carol again without anybody adding her (and holds the admin's change
  /// back): the admin isn't fooled into forgetting the removal; "remove again" signs and sends it
  /// afresh.
  #[tokio::test]
  async fn a_server_listing_the_user_again_leaves_the_removal_to_the_admin() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let (alice_id, admin_id) = (alice.client.user_id(), admin.client.user_id());
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner), (admin_id, RosterRole::Admin)])
      .await
      .unwrap();
    server.set_admin(admin_id);
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    admin.client.admin_remove_member(channel, carol_id).await.unwrap();
    // On the server only: no signed addition.
    admin
      .api
      .add_member(
        channel,
        &teamcraft_proto::AddConversationMemberRequest {
          user_id: carol_id,
          maybe_role: None,
        },
      )
      .await
      .unwrap();
    server.bump_epoch(channel, MAX_CHANGE_AGE_EPOCHS / 2);
    clock.advance(millis(HOUR));
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(
      unconfirmed_removals(admin.store.as_ref()).unwrap(),
      [(channel, carol_id)]
    );
    let before = proposals_by(&alice, &admin, channel).await;

    admin.client.retry_removal(channel, carol_id).await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, before + 1);
    assert!(!is_listed(&alice, channel, carol_id).await);
    assert!(unconfirmed_removals(admin.store.as_ref()).unwrap().is_empty());
  }

  /// The server step of an admin outside the group is resumed later (it was refused): somebody
  /// may have added the user back meanwhile, which the admin can't see. It isn't sent on its own
  /// but waits for the admin.
  #[tokio::test]
  async fn a_resumed_server_step_of_an_admin_outside_the_group_waits_for_the_admin() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let (alice_id, admin_id) = (alice.client.user_id(), admin.client.user_id());
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner), (admin_id, RosterRole::Admin)])
      .await
      .unwrap();
    server.set_admin(admin_id);
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    server.refuse_removal_steps_by(admin_id, true);
    admin
      .client
      .admin_remove_member(channel, carol_id)
      .await
      .unwrap_err();
    server.refuse_removal_steps_by(admin_id, false);
    let requests = server.removal_requests();

    clock.advance(millis(2 * DAY));
    admin.client.apply_pending_changes().await.unwrap();
    assert_eq!(server.removal_requests(), requests, "not sent on its own");
    assert!(is_listed(&alice, channel, carol_id).await);
    assert_eq!(
      unconfirmed_removals(admin.store.as_ref()).unwrap(),
      [(channel, carol_id)]
    );

    admin.client.retry_removal(channel, carol_id).await.unwrap();
    assert_eq!(server.removal_requests(), requests + 1);
    assert!(!is_listed(&alice, channel, carol_id).await);
  }
}

mod added_back {
  use super::*;

  /// Alice's removal of Carol waits for its refused server step; Alice adds Carol back. The
  /// pending removal is gone: its retry doesn't drop Carol's new membership.
  #[tokio::test]
  async fn the_removers_own_addition_drops_the_pending_removal() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let mut alice = enroll_with_clock(&server, "Alice", &clock, settings()).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    server.refuse_removal_steps_by(alice.client.user_id(), true);
    alice.client.remove_member(channel, carol_id).await.unwrap_err();
    server.refuse_removal_steps_by(alice.client.user_id(), false);
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    alice.client.add_member(channel, carol_id).await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let requests = server.removal_requests();

    clock.advance(millis(2 * DAY));
    alice.client.apply_pending_changes().await.unwrap();
    assert_eq!(server.removal_requests(), requests);
    assert!(is_listed(&alice, channel, carol_id).await);
    assert!(
      pending_removals(alice.store.as_ref(), channel)
        .unwrap()
        .is_empty()
    );
  }

  /// Bob's removal of Carol waits for its server step; Alice adds Carol back and Bob's device
  /// sees the commit: Bob's retry days later leaves Carol's membership alone.
  #[tokio::test]
  async fn an_observed_addition_drops_another_members_pending_removal() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut bob = enroll_with_clock(&server, "Bob", &clock, settings()).await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    server.refuse_removal_steps_by(bob.client.user_id(), true);
    bob.client.remove_member(channel, carol_id).await.unwrap_err();
    server.refuse_removal_steps_by(bob.client.user_id(), false);
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    alice.client.add_member(channel, carol_id).await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let requests = server.removal_requests();

    clock.advance(millis(2 * DAY));
    bob.client.apply_pending_changes().await.unwrap();
    assert_eq!(server.removal_requests(), requests);
    assert!(is_listed(&alice, channel, carol_id).await);
    assert!(pending_removals(bob.store.as_ref(), channel).unwrap().is_empty());
  }

  /// Even without seeing the addition (the commit came with a welcome it joined from), a member
  /// whose group holds the user again doesn't run the server step.
  #[tokio::test]
  async fn a_retried_server_step_skips_a_user_back_in_the_group() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut bob = enroll_with_clock(&server, "Bob", &clock, settings()).await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    server.refuse_removal_steps_by(bob.client.user_id(), true);
    bob.client.remove_member(channel, carol_id).await.unwrap_err();
    server.refuse_removal_steps_by(bob.client.user_id(), false);
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    // Bob's pending removal comes back as an older version of the app left it.
    let key = format!("removal/{channel}/{carol_id}");
    let stored = bob.store.get(Table::PendingChanges, &key).unwrap();
    alice.client.add_member(channel, carol_id).await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    bob
      .store
      .put(Table::PendingChanges, &key, &stored.unwrap())
      .unwrap();
    let requests = server.removal_requests();

    clock.advance(millis(2 * DAY));
    bob.client.apply_pending_changes().await.unwrap();
    assert_eq!(server.removal_requests(), requests);
    assert!(is_listed(&alice, channel, carol_id).await);
  }
}

mod refused {
  use super::*;

  /// The remover lost the right between the check and the server step: the server step is
  /// tried again after 1 h, 2 h, 2 h (the ceiling), then shown as failed until "retry".
  #[tokio::test]
  async fn a_refused_removal_backs_off_and_then_shows_as_failed() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let removal_settings = ClientSettings {
      removal_retry: HOUR,
      removal_retry_max: 2 * HOUR,
      removal_attempts: 4,
      ..settings()
    };
    let mut alice = enroll_with_clock(&server, "Alice", &clock, removal_settings).await;
    let mut bob = Peer::enroll(&server, "Bob").await;
    let mut carol = Peer::enroll(&server, "Carol").await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    server.refuse_removal_steps_by(alice.client.user_id(), true);
    alice.client.remove_member(channel, carol_id).await.unwrap_err();
    assert_eq!(server.removal_requests(), 1);
    assert_eq!(
      pending_removals(alice.store.as_ref(), channel).unwrap(),
      [(carol_id, RemovalStatus::Pending)]
    );

    for (wait, requests) in [
      (HOUR - MINUTE, 1),
      (MINUTE, 2),
      (2 * HOUR - MINUTE, 2),
      (MINUTE, 3),
      (2 * HOUR - MINUTE, 3),
      (MINUTE, 4),
    ] {
      clock.advance(millis(wait));
      alice.client.apply_pending_changes().await.unwrap();
      assert_eq!(server.removal_requests(), requests);
    }
    assert_eq!(
      pending_removals(alice.store.as_ref(), channel).unwrap(),
      [(carol_id, RemovalStatus::Failed)]
    );
    #[cfg(feature = "ui")]
    {
      use teamcraft_client_api::backend::ChatBackend;
      use teamcraft_client_api::model::MembershipIssue;
      assert!(
        common::backend_of(&alice)
          .membership_issues(channel)
          .contains(&MembershipIssue::RemovalFailed { user: carol_id })
      );
    }
    // Failed waits for the user, however long.
    clock.advance(millis(Duration::from_secs(10 * 24 * 60 * 60)));
    alice.client.apply_pending_changes().await.unwrap();
    assert_eq!(server.removal_requests(), 4);

    server.refuse_removal_steps_by(alice.client.user_id(), false);
    alice.client.retry_removal(channel, carol_id).await.unwrap();
    assert_eq!(server.removal_requests(), 5);
    assert!(!is_listed(&alice, channel, carol_id).await);
    assert!(
      pending_removals(alice.store.as_ref(), channel)
        .unwrap()
        .is_empty()
    );
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    // Announced once, with the first round's commit.
    assert_eq!(
      count(
        &bob,
        channel,
        &ConversationEvent::MemberRemoved { user: carol_id }
      ),
      1
    );
  }
}

mod announced_once {
  use super::*;

  #[tokio::test]
  async fn a_removal_finished_on_a_later_round_announces_it_once() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();

    server.lose_next_commit_answer(alice.client.user_id());
    alice.client.remove_member(channel, carol_id).await.unwrap_err();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    alice.client.apply_pending_changes().await.unwrap();
    alice.client.apply_pending_changes().await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;

    assert!(!is_listed(&alice, channel, carol_id).await);
    assert_eq!(
      count(
        &bob,
        channel,
        &ConversationEvent::MemberRemoved { user: carol_id }
      ),
      1
    );
    assert_eq!(
      count(
        &carol,
        channel,
        &ConversationEvent::MemberRemoved { user: carol_id }
      ),
      0
    );
  }

  /// The goodbye went out, then the leave was cut off and the app restarted: leaving again
  /// finishes the same leave without a second goodbye.
  #[tokio::test]
  async fn leaving_again_after_an_interrupted_leave_says_goodbye_once() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;

    server.cut_next_proposal(carol.client.user_id(), NetworkCut::BeforeRequest);
    let error = carol.client.leave_channel(channel, false).await.unwrap_err();
    assert!(error.is_transient(), "{error}");
    let mut carol = restart(carol).await;
    carol.client.leave_channel(channel, false).await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    bob.client.apply_pending_changes().await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    carol.client.apply_pending_changes().await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;

    assert_eq!(count(&bob, channel, &ConversationEvent::Left), 1);
    assert!(!is_listed(&alice, channel, carol.client.user_id()).await);
    assert!(!carol.client.has_group(channel).unwrap());
  }
}

mod refused_queue {
  use super::*;

  /// A server that lists Bob but refuses him the group's queue can't make him stop following it
  /// unnoticed: the group stays, the refusal is shown.
  #[tokio::test]
  async fn a_member_refused_the_queue_sees_it() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;

    server.refuse_queue_to(bob.client.user_id());
    bob.client.sync_mls(channel).await.unwrap();

    assert!(is_queue_refused(bob.store.as_ref(), channel).unwrap());
    assert!(bob.client.has_group(channel).unwrap());
    assert!(is_cached(&bob, channel));
    #[cfg(feature = "ui")]
    {
      use teamcraft_client_api::backend::ChatBackend;
      use teamcraft_client_api::model::MembershipIssue;
      assert!(
        common::backend_of(&bob)
          .membership_issues(channel)
          .contains(&MembershipIssue::GroupRefused)
      );
    }
  }

  /// Expected while leaving: the server dropped the membership, the commit is still to come.
  #[tokio::test]
  async fn a_leaving_device_refused_the_queue_stays_quiet() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;

    carol.client.leave_channel(channel, false).await.unwrap();
    server.refuse_queue_to(carol.client.user_id());
    carol.client.sync_mls(channel).await.unwrap();

    assert!(!is_queue_refused(carol.store.as_ref(), channel).unwrap());
  }

  /// The server says the user isn't a member any more: the conversation goes, as on its
  /// removal event.
  #[tokio::test]
  async fn a_member_the_server_no_longer_lists_loses_the_conversation() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;

    // Bob's client misses the server's removal event.
    server.set_gateway_silent(bob.client.user_id(), true);
    server.remove_member_as_admin(channel, bob.client.user_id());
    bob.client.sync_mls(channel).await.unwrap();

    assert!(!is_queue_refused(bob.store.as_ref(), channel).unwrap());
    assert!(!bob.client.has_group(channel).unwrap());
    assert!(!is_cached(&bob, channel));
  }
}

mod welcome {
  use super::*;

  /// Dave opens the welcome (which spends his key package), then the network drops while he
  /// pins Carol, whom the server dropped but who is still in the tree. He asks to be added back,
  /// a member does, and he reads what follows.
  #[tokio::test]
  async fn a_cut_off_welcome_join_is_followed_by_a_rejoin_request() {
    let server = FakeServer::new();
    let quick = ClientSettings {
      device_add_stagger: Duration::ZERO,
      ..settings()
    };
    let mut alice = Peer::enroll_with_settings(&server, "Alice", quick.clone()).await;
    let mut bob = Peer::enroll_with_settings(&server, "Bob", quick.clone()).await;
    let mut carol = Peer::enroll_with_settings(&server, "Carol", quick.clone()).await;
    let mut dave = Peer::enroll_with_settings(&server, "Dave", quick).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    server.remove_member_as_admin(channel, carol.client.user_id());
    settle(&mut [&mut alice, &mut bob]).await;

    server.fail_next_identity_lookup(carol.client.user_id());
    alice
      .client
      .add_member(channel, dave.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob, &mut dave]).await;

    // The rejoin request, and the commit that answered it with a second welcome.
    assert_eq!(proposals_by(&alice, &dave, channel).await, 1);
    assert!(dave.client.has_group(channel).unwrap());
    alice.client.send_text(channel, None, "welcome").await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut dave]).await;
    assert_eq!(dave.texts(channel).last().map(String::as_str), Some("welcome"));
  }
}

mod welcome_retry {
  use super::*;

  /// The rejoin request after a cut-off welcome doesn't go out either: the next syncs don't ask
  /// on every round but after `rejoin_retry`, and the request still gets Dave in.
  #[tokio::test]
  async fn a_failed_rejoin_request_is_asked_again_after_a_wait() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let quick = ClientSettings {
      device_add_stagger: Duration::ZERO,
      ..settings()
    };
    let mut alice = Peer::enroll_with_settings(&server, "Alice", quick.clone()).await;
    let mut bob = Peer::enroll_with_settings(&server, "Bob", quick.clone()).await;
    let mut carol = Peer::enroll_with_settings(&server, "Carol", quick.clone()).await;
    let mut dave = enroll_with_clock(&server, "Dave", &clock, quick).await;
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    server.remove_member_as_admin(channel, carol.client.user_id());
    settle(&mut [&mut alice, &mut bob]).await;

    server.fail_next_identity_lookup(carol.client.user_id());
    server.cut_next_proposal(dave.client.user_id(), NetworkCut::BeforeRequest);
    alice
      .client
      .add_member(channel, dave.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let error = dave.client.sync_welcomes().await.unwrap_err();
    assert!(error.is_transient(), "{error}");

    dave.client.full_sync().await.unwrap();
    assert_eq!(proposals_by(&alice, &dave, channel).await, 0, "not on every sync");

    clock.advance(millis(Duration::from_secs(10 * 60)));
    dave.client.full_sync().await.unwrap();
    assert_eq!(proposals_by(&alice, &dave, channel).await, 1);
    settle(&mut [&mut alice, &mut bob, &mut dave]).await;
    assert!(dave.client.has_group(channel).unwrap());
  }
}

mod leftover_removal {
  use super::*;

  /// Issue #734: the admin console's "Remove from the group" on a confirmed leftover. The admin's
  /// device, a member of the group, signs and commits the removal itself; keys rotate.
  #[tokio::test]
  async fn an_admin_in_the_group_removes_a_confirmed_leftover() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let alice_id = alice.client.user_id();
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner)])
      .await
      .unwrap();
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();
    let bob_id = bob.client.user_id();
    server.remove_member_as_admin(channel, carol_id);
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    alice.client.sync_mls(channel).await.unwrap();
    bob.client.sync_mls(channel).await.unwrap();
    assert_eq!(
      group_leftovers(alice.store.as_ref(), channel).unwrap(),
      [carol_id]
    );
    let commits_before = commits(&alice, channel).await;

    // Not for members, and only for somebody recorded as left over.
    let error = bob
      .client
      .admin_remove_group_leftover(channel, carol_id)
      .await
      .unwrap_err();
    assert!(
      matches!(error, teamcraft_core::CoreError::NotAnAdmin(_)),
      "{error}"
    );
    let error = alice
      .client
      .admin_remove_group_leftover(channel, bob_id)
      .await
      .unwrap_err();
    assert!(!error.is_transient(), "{error}");
    assert_eq!(commits(&alice, channel).await, commits_before);

    alice
      .client
      .admin_remove_group_leftover(channel, carol_id)
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;
    assert_eq!(commits(&alice, channel).await, commits_before + 1);
    assert!(group_leftovers(alice.store.as_ref(), channel).unwrap().is_empty());
    assert_eq!(epoch(&mut alice, channel), epoch(&mut bob, channel));
    // Again is fine: nothing left to remove.
    let error = alice
      .client
      .admin_remove_group_leftover(channel, carol_id)
      .await
      .unwrap_err();
    assert!(!error.is_transient(), "{error}");
  }
}

mod account_deletion {
  use super::*;

  /// Issue #630: "Delete account" signs the removal from every channel first (members commit it,
  /// keys rotate), then the server deletes. Their 1:1 DM is deleted and the other side drops it
  /// with its history; the account shows as a tombstone.
  #[tokio::test]
  async fn the_admin_signs_the_removals_then_the_server_deletes_the_account() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let (alice_id, admin_id) = (alice.client.user_id(), admin.client.user_id());
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner), (admin_id, RosterRole::Admin)])
      .await
      .unwrap();
    server.set_admin(admin_id);
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let carol_id = carol.client.user_id();
    let dm = bob.client.open_dm(carol_id).await.unwrap();
    bob.client.send_text(dm, None, "hello").await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;
    assert!(is_cached(&bob, dm));
    let commits_before = commits(&alice, channel).await;

    let error = bob.client.admin_delete_user(carol_id, &[]).await.unwrap_err();
    assert!(
      matches!(error, teamcraft_core::CoreError::NotAnAdmin(_)),
      "{error}"
    );
    let error = admin.client.admin_delete_user(admin_id, &[]).await.unwrap_err();
    assert!(!error.is_transient(), "{error}");

    admin.client.admin_delete_user(carol_id, &[]).await.unwrap();
    assert_eq!(proposals_by(&alice, &admin, channel).await, 1);
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;

    // The members committed the signed removal: she can't read anything new.
    assert_eq!(commits(&alice, channel).await, commits_before + 1);
    // The DM went, with what Bob kept of it.
    // Hidden, and without its secrets; the history stays for now on the server's word (e2ee.md §4.6).
    assert!(!is_cached(&bob, dm));
    assert!(
      !bob
        .store
        .messages(dm, MessageFilter::TopLevel)
        .unwrap()
        .is_empty()
    );
    assert!(!bob.client.has_group(dm).unwrap());
    // Everybody sees the tombstone.
    let known: teamcraft_proto::UserSummary = serde_json::from_slice(
      &bob
        .store
        .get(Table::Users, &carol_id.to_string())
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(known.is_deleted && known.is_deactivated, "{known:?}");
    #[cfg(feature = "ui")]
    {
      use teamcraft_client_api::backend::ChatBackend;
      let backend = common::backend_of(&bob);
      assert!(backend.user(carol_id).unwrap().is_deleted);
      assert!(
        backend.users().iter().all(|user| user.id != carol_id),
        "people lists leave it out"
      );
      assert!(
        backend
          .direct_conversations()
          .iter()
          .all(|conversation| conversation.id != dm)
      );
    }
    // A retry after a lost answer succeeds.
    admin.client.admin_delete_user(carol_id, &[]).await.unwrap();
  }

  /// Issue #2784: Carol is the only channel admin of three channels. One has Bob in it, and the
  /// admin chose that Bob takes over; one has Alice in it, and the admin chose to delete it; one has
  /// nobody else. Without those choices the deletion is refused and no channel loses its admin;
  /// with them every channel is handled, none is left without an admin, and the account is gone.
  #[tokio::test]
  async fn the_last_channel_admin_hands_over_or_the_channel_goes_then_the_account_is_deleted() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let (alice_id, bob_id, carol_id, admin_id) = (
      alice.client.user_id(),
      bob.client.user_id(),
      carol.client.user_id(),
      admin.client.user_id(),
    );
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner), (admin_id, RosterRole::Admin)])
      .await
      .unwrap();
    server.set_admin(admin_id);
    let handed_over = named_channel(&mut carol, "handed-over", &mut [&mut bob]).await;
    let deleted = named_channel(&mut carol, "deleted", &mut [&mut alice]).await;
    let alone = named_channel(&mut carol, "alone", &mut []).await;
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;

    // Without a choice the server refuses her removal, and the deletion stops before the server's
    // step: she is still there, still the channel's admin.
    let error = admin.client.admin_delete_user(carol_id, &[]).await.unwrap_err();
    assert_eq!(api_code(&error), Some(ErrorCode::LastChannelAdmin), "{error}");
    assert_eq!(
      role_in(&bob, handed_over, carol_id).await,
      Some(ChannelRole::Admin)
    );

    // Somebody who isn't a workspace admin can't hand a channel over on the way.
    let pass_to_bob = LastAdminDecision {
      conversation_id: handed_over,
      maybe_name: Some("handed-over".into()),
      choice: LastAdminChoice::PassTo { user_id: bob_id },
    };
    let error = bob
      .client
      .admin_delete_user(carol_id, std::slice::from_ref(&pass_to_bob))
      .await
      .unwrap_err();
    assert!(matches!(error, CoreError::NotAnAdmin(_)), "{error}");
    assert_eq!(
      role_in(&bob, handed_over, bob_id).await,
      Some(ChannelRole::Member)
    );

    let decisions = [
      pass_to_bob,
      LastAdminDecision {
        conversation_id: deleted,
        maybe_name: Some("deleted".into()),
        choice: LastAdminChoice::DeleteChannel,
      },
    ];
    // The admin isn't in the channel: where its device can't vouch for the new admin, the account
    // is deleted all the same and the admin hears which channel's new admin isn't confirmed.
    expect_deleted(admin.client.admin_delete_user(carol_id, &decisions).await);
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;

    assert_eq!(role_in(&bob, handed_over, bob_id).await, Some(ChannelRole::Admin));
    assert_eq!(role_in(&bob, handed_over, carol_id).await, None);
    assert!(!server.has_conversation(deleted) || alice.api.conversation(deleted).await.is_err());
    // Nobody else was in it: it stays without members, for an admin to find (admin.md §3.1.1).
    assert!(admin.api.list_members(alone).await.unwrap().members.is_empty());
    let known: teamcraft_proto::UserSummary = serde_json::from_slice(
      &bob
        .store
        .get(Table::Users, &carol_id.to_string())
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(known.is_deleted, "{known:?}");
    // A retry after a lost answer changes nothing and succeeds.
    expect_deleted(admin.client.admin_delete_user(carol_id, &decisions).await);
  }

  /// Security review of #2784: the channel deletions, which can't be undone, wait until every new
  /// admin is in. A pick the server refuses (here somebody who isn't in the channel, as a forged
  /// listing could offer) stops the deletion before any channel is deleted or anyone removed.
  #[tokio::test]
  async fn a_refused_handover_deletes_no_channel_and_keeps_the_account() {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let (alice_id, carol_id, admin_id) = (
      alice.client.user_id(),
      carol.client.user_id(),
      admin.client.user_id(),
    );
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner), (admin_id, RosterRole::Admin)])
      .await
      .unwrap();
    server.set_admin(admin_id);
    let kept = named_channel(&mut carol, "kept", &mut [&mut alice]).await;
    let handed_over = named_channel(&mut carol, "handed-over", &mut [&mut bob]).await;
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;

    // Listed first, the deletion still waits for the handover, which names somebody not in it.
    let decisions = [
      LastAdminDecision {
        conversation_id: kept,
        maybe_name: Some("kept".into()),
        choice: LastAdminChoice::DeleteChannel,
      },
      LastAdminDecision {
        conversation_id: handed_over,
        maybe_name: Some("handed-over".into()),
        choice: LastAdminChoice::PassTo { user_id: alice_id },
      },
    ];
    let error = admin
      .client
      .admin_delete_user(carol_id, &decisions)
      .await
      .unwrap_err();
    assert!(
      !matches!(error, CoreError::HandoverNotConfirmed { .. }),
      "{error}"
    );
    assert!(alice.api.conversation(kept).await.is_ok(), "nothing was deleted");
    assert_eq!(role_in(&alice, kept, carol_id).await, Some(ChannelRole::Admin));
    assert_eq!(
      role_in(&bob, handed_over, carol_id).await,
      Some(ChannelRole::Admin)
    );
    let known: teamcraft_proto::UserSummary = serde_json::from_slice(
      &bob
        .store
        .get(Table::Users, &carol_id.to_string())
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(!known.is_deleted, "{known:?}");
  }

  /// A device that was away when the DM was deleted hides it on its next full sync; the server's word alone keeps the history for now (e2ee.md §4.6).
  #[tokio::test]
  async fn a_device_that_was_away_hides_the_deleted_dm_on_its_next_sync() {
    let server = FakeServer::new();
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let alice_id = alice.client.user_id();
    alice
      .client
      .publish_roster(&[(alice_id, RosterRole::Owner)])
      .await
      .unwrap();
    server.set_admin(alice_id);
    let carol_id = carol.client.user_id();
    let dm = bob.client.open_dm(carol_id).await.unwrap();
    bob.client.send_text(dm, None, "hello").await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol]).await;

    alice.client.admin_delete_user(carol_id, &[]).await.unwrap();
    // Bob's device doesn't read its gateway (offline beyond the resume window): only the sync.
    bob.client.full_sync().await.unwrap();
    assert!(!is_cached(&bob, dm));
    assert!(
      !bob
        .store
        .messages(dm, MessageFilter::TopLevel)
        .unwrap()
        .is_empty()
    );
  }
}

/// Issue #2800: the server's list of a person's conversations names the members groups they are in
/// (docs/calendar.md §9.3), a space's and the workspace's. "Delete account" and "Remove from all
/// chats" sign the removal from these like from a channel, and the members rotate the keys.
mod members_groups {
  use super::*;

  #[tokio::test]
  async fn deleting_an_account_from_outside_the_groups_signs_the_removals_there_too() {
    let mut scene = scene(AdminPlace::OutsideTheGroups).await;
    let before = scene.commits().await;

    let carol_id = scene.carol_id;
    scene.admin.client.admin_delete_user(carol_id, &[]).await.unwrap();
    for group in scene.groups {
      assert_eq!(
        proposals_by(&scene.alice, &scene.admin, group).await,
        1,
        "the admin's signed change waits for a member to commit it"
      );
    }
    scene.settle().await;

    scene.assert_carol_is_out(before).await;
    let known: teamcraft_proto::UserSummary = serde_json::from_slice(
      &scene
        .bob
        .store
        .get(Table::Users, &carol_id.to_string())
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(known.is_deleted, "{known:?}");
  }

  #[tokio::test]
  async fn deleting_an_account_from_inside_the_groups_commits_the_removals_itself() {
    let mut scene = scene(AdminPlace::InTheGroups).await;
    let before = scene.commits().await;
    let carol_id = scene.carol_id;
    scene.admin.client.admin_delete_user(carol_id, &[]).await.unwrap();
    scene.settle().await;
    scene.assert_carol_is_out(before).await;
  }

  #[tokio::test]
  async fn removing_from_all_chats_signs_the_removals_there_too() {
    let mut scene = scene(AdminPlace::OutsideTheGroups).await;
    let before = scene.commits().await;
    let carol_id = scene.carol_id;
    scene
      .admin
      .client
      .admin_remove_from_all_chats(carol_id)
      .await
      .unwrap();
    scene.settle().await;
    scene.assert_carol_is_out(before).await;
  }

  /// What #2800 left behind: the first try took Carol out of her channel, and the groups refused.
  /// The second try finds only the groups listed and finishes, also after a lost answer.
  #[tokio::test]
  async fn a_retry_after_a_partial_failure_finishes() {
    let mut scene = scene(AdminPlace::OutsideTheGroups).await;
    let before = scene.commits().await;
    let carol_id = scene.carol_id;
    let channel = scene.channel;
    scene
      .admin
      .client
      .admin_remove_member(channel, carol_id)
      .await
      .unwrap();
    scene.settle().await;
    assert_eq!(
      scene.admin.api.admin_channels_of(carol_id).await.unwrap().len(),
      scene.groups.len()
    );

    scene
      .server
      .cut_next_removal(scene.admin.client.user_id(), NetworkCut::ResponseLost);
    let error = scene
      .admin
      .client
      .admin_delete_user(carol_id, &[])
      .await
      .unwrap_err();
    assert!(error.is_transient(), "{error}");
    scene.admin.client.admin_delete_user(carol_id, &[]).await.unwrap();
    scene.settle().await;
    scene.assert_carol_is_out(before).await;
  }

  /// Still in the space and signed in, Carol's app asks for the groups again: no longer listed, it
  /// isn't let back in.
  #[tokio::test]
  async fn somebody_removed_is_not_let_back_in_while_still_in_the_space() {
    let mut scene = scene(AdminPlace::OutsideTheGroups).await;
    let before = scene.commits().await;
    let carol_id = scene.carol_id;
    for group in scene.groups {
      scene
        .admin
        .client
        .admin_remove_member(group, carol_id)
        .await
        .unwrap();
    }
    scene.settle().await;
    scene.carol.client.full_sync().await.unwrap();
    scene.settle().await;
    for (group, before) in scene.groups.into_iter().zip(before) {
      assert_eq!(commits(&scene.alice, group).await, before + 1, "no addition");
      assert!(!scene.alice.client.group_users(group).unwrap().contains(&carol_id));
      assert!(!scene.carol.client.has_group(group).unwrap());
    }
  }

  #[derive(PartialEq)]
  enum AdminPlace {
    InTheGroups,
    OutsideTheGroups,
  }

  /// Alice (owner), Bob and Carol are in a channel, the space's members group and the workspace's.
  struct Scene {
    server: FakeServer,
    alice: Peer,
    bob: Peer,
    carol: Peer,
    admin: Peer,
    channel: ConversationId,
    groups: [ConversationId; 2],
    carol_id: UserId,
  }

  impl Scene {
    async fn settle(&mut self) {
      settle(&mut [&mut self.alice, &mut self.bob, &mut self.carol, &mut self.admin]).await;
    }

    /// The commits of both groups.
    async fn commits(&self) -> [usize; 2] {
      [
        commits(&self.alice, self.groups[0]).await,
        commits(&self.alice, self.groups[1]).await,
      ]
    }

    /// One commit more in each group, by which every member left Carol behind in the old epoch.
    async fn assert_carol_is_out(&mut self, before: [usize; 2]) {
      for (group, before) in self.groups.into_iter().zip(before) {
        assert_eq!(commits(&self.alice, group).await, before + 1);
        assert_eq!(epoch(&mut self.alice, group), epoch(&mut self.bob, group));
        for member in [&mut self.alice, &mut self.bob] {
          assert!(!member.client.group_users(group).unwrap().contains(&self.carol_id));
        }
        assert!(!is_listed(&self.alice, group, self.carol_id).await);
        assert!(
          group_leftovers(self.alice.store.as_ref(), group)
            .unwrap()
            .is_empty()
        );
      }
      assert!(
        self
          .admin
          .api
          .admin_channels_of(self.carol_id)
          .await
          .unwrap()
          .is_empty()
      );
    }
  }

  async fn scene(place: AdminPlace) -> Scene {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(1_800_000_000_000));
    let (mut alice, mut bob, mut carol) = three(&server).await;
    let mut admin = enroll_with_clock(&server, "Admin", &clock, settings()).await;
    let [alice_id, bob_id, carol_id, admin_id] =
      [&alice, &bob, &carol, &admin].map(|peer| peer.client.user_id());
    let staying = [
      (alice_id, RosterRole::Owner),
      (bob_id, RosterRole::Admin),
      (admin_id, RosterRole::Admin),
    ];
    let mut with_carol = staying.to_vec();
    with_carol.push((carol_id, RosterRole::Admin));
    // The members let in only whom the signed roster vouches for: Carol joins as an admin, and is
    // an ordinary member again before anything is removed.
    alice.client.publish_roster(&with_carol).await.unwrap();
    server.set_admin(admin_id);
    let channel = channel_with(&mut alice, &mut [&mut bob, &mut carol]).await;
    let space = alice.space().await;
    let groups = [
      alice.client.ensure_space_members_group(space).await.unwrap(),
      alice.client.ensure_workspace_members_group().await.unwrap(),
    ];
    if place == AdminPlace::OutsideTheGroups {
      for group in groups {
        server.remove_member_as_admin(group, admin_id);
      }
    }
    for peer in [&mut alice, &mut bob, &mut carol, &mut admin] {
      settle(&mut [&mut *peer]).await;
      peer.client.full_sync().await.unwrap();
    }
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;
    alice.client.publish_roster(&staying).await.unwrap();
    settle(&mut [&mut alice, &mut bob, &mut carol, &mut admin]).await;
    for group in groups {
      assert!(alice.client.group_users(group).unwrap().contains(&carol_id));
      assert_eq!(
        admin.client.has_group(group).unwrap(),
        place == AdminPlace::InTheGroups
      );
    }
    Scene {
      server,
      alice,
      bob,
      carol,
      admin,
      channel,
      groups,
      carol_id,
    }
  }
}

async fn three(server: &FakeServer) -> (Peer, Peer, Peer) {
  (
    Peer::enroll(server, "Alice").await,
    Peer::enroll(server, "Bob").await,
    Peer::enroll(server, "Carol").await,
  )
}

/// A peer whose client runs on `clock`, to move its time.
async fn enroll_with_clock(
  server: &FakeServer,
  name: &str,
  clock: &Arc<ManualClock>,
  client_settings: ClientSettings,
) -> Peer {
  let api = server.add_user(name);
  let store = Arc::new(MemoryStore::new());
  let mut client = PendingEnrollment::new()
    .complete(
      api.clone(),
      store.clone(),
      Box::new(clock.clone()),
      client_settings,
      options(PASSPHRASE),
    )
    .await
    .unwrap();
  let (gateway, _) = client.connect_gateway().await.unwrap();
  Peer {
    name: name.to_string(),
    api,
    store,
    client,
    gateway,
  }
}

/// A channel of `owner` with `others` added and joined.
async fn named_channel(owner: &mut Peer, name: &str, others: &mut [&mut Peer]) -> ConversationId {
  let space = owner.space().await;
  let channel = owner.client.create_channel(space, name).await.unwrap();
  for other in others.iter() {
    owner
      .client
      .add_member(channel, other.client.user_id())
      .await
      .unwrap();
  }
  let mut peers: Vec<&mut Peer> = vec![owner];
  peers.extend(others.iter_mut().map(|peer| &mut **peer));
  settle(&mut peers).await;
  channel
}

/// The role the server lists for `user` in the channel, read by a member.
async fn role_in(reader: &Peer, channel: ConversationId, user: UserId) -> Option<ChannelRole> {
  reader
    .api
    .list_members(channel)
    .await
    .unwrap()
    .members
    .into_iter()
    .find(|member| member.user.id == user)
    .map(|member| member.role)
}

/// The account deletion went through: done, or done with the named channel's new admin left the
/// server's word.
fn expect_deleted(result: Result<(), CoreError>) {
  match result {
    Ok(()) => {},
    Err(CoreError::HandoverNotConfirmed { channels }) => assert_eq!(channels, vec!["handed-over".to_owned()]),
    Err(error) => panic!("the deletion failed: {error}"),
  }
}

fn api_code(error: &CoreError) -> Option<ErrorCode> {
  match error {
    CoreError::Api(api) => api.error_code().cloned(),
    _ => None,
  }
}

async fn channel_with(owner: &mut Peer, others: &mut [&mut Peer]) -> ConversationId {
  let space = owner.space().await;
  let channel = owner.client.create_channel(space, "general").await.unwrap();
  for other in others.iter() {
    owner
      .client
      .add_member(channel, other.client.user_id())
      .await
      .unwrap();
  }
  let mut peers: Vec<&mut Peer> = vec![owner];
  peers.extend(others.iter_mut().map(|peer| &mut **peer));
  settle(&mut peers).await;
  channel
}

async fn restart(peer: Peer) -> Peer {
  let Peer { name, api, store, .. } = peer;
  let mut client = Client::open(api.clone(), store.clone(), common::clock(), settings())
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

fn epoch(peer: &mut Peer, channel: ConversationId) -> u64 {
  peer.client.mls_epoch(channel).unwrap().unwrap()
}

async fn is_listed(peer: &Peer, channel: ConversationId, user: UserId) -> bool {
  peer
    .api
    .list_members(channel)
    .await
    .unwrap()
    .members
    .iter()
    .any(|member| member.user.id == user)
}

async fn commits(peer: &Peer, channel: ConversationId) -> usize {
  mls_entries(peer, channel)
    .await
    .iter()
    .filter(|entry| entry.kind == MlsMessageKind::Commit)
    .count()
}

/// Signed changes `sender` posted into the group's queue, as `reader` (a member) sees them.
async fn proposals_by(reader: &Peer, sender: &Peer, channel: ConversationId) -> usize {
  let device = sender.client.device_id();
  mls_entries(reader, channel)
    .await
    .iter()
    .filter(|entry| entry.kind == MlsMessageKind::Proposal && entry.sender_device_id == device)
    .count()
}

async fn mls_entries(peer: &Peer, channel: ConversationId) -> Vec<teamcraft_proto::MlsMessageResponse> {
  peer
    .api
    .list_mls_messages(channel, &ListMlsMessagesQuery::default())
    .await
    .unwrap()
    .messages
}

/// How often `event` shows in the peer's history of the conversation.
fn count(peer: &Peer, channel: ConversationId, event: &ConversationEvent) -> usize {
  peer
    .store
    .messages(channel, MessageFilter::TopLevel)
    .unwrap()
    .into_iter()
    .filter(|message| matches!(&message.content, MessageContent::Event { event: shown } if shown == event))
    .count()
}

fn millis(duration: Duration) -> i64 {
  i64::try_from(duration.as_millis()).unwrap()
}

/// Whether the conversation is still in the peer's conversation list.
fn is_cached(peer: &Peer, channel: ConversationId) -> bool {
  peer
    .store
    .get(Table::Conversations, &channel.to_string())
    .unwrap()
    .is_some()
}
