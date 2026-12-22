//! Meeting guests: a guest's own ephemeral device joins the meeting chat's group when an
//! organizer's device, or an admitter's the organizer signed (#1103), lets it in; the guest only
//! accepts a group from a device of the organizer the link names or of such an admitter; nothing
//! from before the admission is readable; guests manage nobody (e2ee.md §4.6, "Meeting guests").
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use crate::common;

use common::{Peer, settle};
use teamcraft_core::PendingEnrollment;
use teamcraft_core::api::ServerApi;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::call_group_wait::{CallGroupWait, CallGroupWaitSettings};
use teamcraft_core::client::{
  VERIFIER_KEY, admits_link_arrivals, guest_key_code, guest_link_fragment, is_open_by_own_record,
};
use teamcraft_core::clock::{Clock, ManualClock};
use teamcraft_core::error::{CoreError, GuestRefusal};
use teamcraft_core::retry::millis;
use teamcraft_core::store::MemoryStore;
use teamcraft_core::upkeep::{self, Upkeep};
use teamcraft_core::workspace::RosterRole;
use teamcraft_crypto::backup::Argon2Settings;
use teamcraft_proto::{AddConversationMemberRequest, ConversationId, MeetingId, UserId};

const GUEST_NAME: &str = "Gus";
const NOW_MS: i64 = 1_800_000_000_000;
/// Far later than the test clock.
const ACCESS_ENDS_MS: i64 = 4_000_000_000_000;

struct Rig {
  server: FakeServer,
  alice: Peer,
  guest: Peer,
  chat: ConversationId,
  meeting: MeetingId,
  /// `v` of the meeting link: the organizer's fingerprint as Alice's device has it pinned.
  fingerprint: String,
  clock: Arc<ManualClock>,
  guest_clock: Arc<ManualClock>,
}

#[tokio::test]
async fn a_guest_let_in_by_the_organizer_reads_only_from_the_admission_on() {
  let mut rig = rig().await;
  rig
    .alice
    .client
    .send_text(rig.chat, None, "before the guest")
    .await
    .unwrap();
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;

  rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();
  rig
    .alice
    .client
    .send_text(rig.chat, None, "after the guest")
    .await
    .unwrap();
  settle(&mut [&mut rig.alice, &mut rig.guest]).await;
  rig.guest.client.full_sync().await.unwrap();
  rig
    .guest
    .client
    .send_text(rig.chat, None, "hello from the guest")
    .await
    .unwrap();
  settle(&mut [&mut rig.alice, &mut rig.guest]).await;

  assert!(rig.guest.client.has_group(rig.chat).unwrap());
  // The welcome opens the admission's epoch only: what was said before stays unreadable.
  assert_eq!(
    rig.guest.texts(rig.chat),
    vec!["after the guest", "hello from the guest"]
  );
  assert_eq!(
    rig.alice.texts(rig.chat),
    vec!["before the guest", "after the guest", "hello from the guest"]
  );
}

/// A guest the server admitted, who starts the call before the organizer's device let them in
/// (#796): told at once, and a retry gets in afterwards.
#[tokio::test]
async fn a_guest_is_told_clearly_until_the_organizer_let_them_in() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;
  assert!(matches!(
    rig.guest.client.prepare_call(rig.chat).await,
    Err(CoreError::CallEncryptionPending(id)) if id == rig.chat
  ));
  assert!(
    !rig.guest.client.has_group(rig.chat).unwrap(),
    "a guest never founds"
  );

  rig.organizer_lets_the_guest_in(NOW_MS + 3_600_000).await.unwrap();
  let prepared = rig.guest.client.prepare_call(rig.chat).await.unwrap();
  assert_eq!(prepared.devices.len(), 2, "the retry gets in");
}

/// #1990: admitted, the guest's page joins the call while the organizer's add is still on its
/// way. It waits for the welcome instead of failing, and the call is prepared once it came.
#[tokio::test]
async fn a_guest_joins_the_call_once_the_welcome_came_within_the_wait() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;

  let clock = rig.guest_clock.clone();
  let mut wait = CallGroupWait::start(&*clock, CallGroupWaitSettings::default());
  let mut pauses = 0;
  let prepared = loop {
    match rig.guest.client.prepare_call(rig.chat).await {
      Err(CoreError::CallEncryptionPending(id)) if id == rig.chat => {
        let pause = wait.next_pause().expect("still within the wait");
        clock.advance(millis(pause));
        pauses += 1;
        // A few seconds late, as after a real admission.
        if pauses == 3 {
          rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();
        }
      },
      other => break other.unwrap(),
    }
  };

  assert_eq!(pauses, 3, "joined at the first attempt after the welcome");
  assert_eq!(prepared.devices.len(), 2);
}

/// #1990: nobody lets the guest in. The failure stands once the wait's bound passed, never before,
/// and the guest never founds the group meanwhile.
#[tokio::test]
async fn a_guest_nobody_lets_in_is_told_once_the_wait_ran_out() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;
  let settings = CallGroupWaitSettings::default();

  let clock = rig.guest_clock.clone();
  let started_ms = clock.now_ms();
  let mut wait = CallGroupWait::start(&*clock, settings);
  let failure = loop {
    let result = rig.guest.client.prepare_call(rig.chat).await;
    let Err(CoreError::CallEncryptionPending(id)) = result else {
      panic!("only the pending failure while nobody lets the guest in");
    };
    match wait.next_pause() {
      Some(pause) => clock.advance(millis(pause)),
      None => break id,
    }
  };

  assert_eq!(failure, rig.chat);
  assert_eq!(
    clock.now_ms() - started_ms,
    millis(settings.bound),
    "the failure stands at the bound"
  );
  assert!(
    !rig.guest.client.has_group(rig.chat).unwrap(),
    "a guest never founds"
  );
}

#[tokio::test]
async fn the_link_carries_the_organizers_fingerprint_for_every_member() {
  let rig = rig().await;
  let mut bob = rig.member("Bob").await;

  bob
    .client
    .prepare_guest_link(rig.chat, rig.meeting)
    .await
    .unwrap();

  let expected = format!("{VERIFIER_KEY}={}", rig.fingerprint);
  assert_eq!(
    guest_link_fragment(&bob.store, rig.meeting),
    Some(expected.clone())
  );
  assert_eq!(guest_link_fragment(&rig.alice.store, rig.meeting), Some(expected));
  // No secret: the fragment is the fingerprint and nothing else.
  assert_eq!(rig.fingerprint.len(), 64);
}

#[tokio::test]
async fn an_admission_by_a_device_the_link_does_not_name_is_refused() {
  let mut rig = rig().await;
  // The link names another key as the organizer's: Alice's welcome is a forged admission to it.
  let other = "ab".repeat(32);
  rig
    .guest
    .client
    .set_guest_organizer_anchor(rig.chat, rig.meeting, &other)
    .unwrap();
  rig.server_admits_the_guest().await;
  rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();

  rig.guest.client.full_sync().await.unwrap();

  assert!(
    !rig.guest.client.has_group(rig.chat).unwrap(),
    "a welcome from a device the link's key didn't certify is not joined"
  );
}

#[tokio::test]
async fn a_group_the_server_made_holding_the_organizer_is_not_joined() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  // A device of the server's own founds a group and adds the organizer's published key package.
  let mut mallory = Peer::enroll(&rig.server, "Mallory").await;
  let (alice_id, guest_id) = (rig.alice.client.user_id(), rig.guest_id());
  let dm = mallory.client.open_group_dm(&[alice_id, guest_id]).await.unwrap();
  // The guest's link names the chat Mallory's group claims to be.
  rig
    .guest
    .client
    .set_guest_organizer_anchor(dm, rig.meeting, &rig.fingerprint)
    .unwrap();

  rig.guest.client.full_sync().await.unwrap();

  assert!(
    !rig.guest.client.has_group(dm).unwrap(),
    "the organizer is in the group, but the server's device added the guest"
  );
}

#[tokio::test]
async fn a_member_the_organizer_named_no_admitter_lets_no_guest_in() {
  let mut rig = rig().await;
  let mut cohost = rig.member("Cohost").await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;

  // Nothing published: only the organizer's devices let guests in.
  let refused = rig.member_lets_the_guest_in(&mut cohost).await.unwrap_err();
  assert!(
    matches!(refused, CoreError::GuestRefused(GuestRefusal::NotAnAdmitter)),
    "{refused}"
  );

  // Published while the cohost wasn't in the group yet: still not named.
  rig.publish_admitters().await;
  rig.let_into_group(&mut cohost).await;
  let refused = rig.member_lets_the_guest_in(&mut cohost).await.unwrap_err();
  assert!(
    matches!(refused, CoreError::GuestRefused(GuestRefusal::NotAnAdmitter)),
    "{refused}"
  );
}

#[tokio::test]
async fn a_guest_device_without_a_link_anchor_joins_nothing() {
  let mut rig = rig().await;
  // No organizer key: the guest's device fails closed, whatever group it is offered.
  rig.server_admits_the_guest().await;
  rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();

  rig.guest.client.full_sync().await.unwrap();

  assert!(rig.guest.client.is_guest_device().unwrap());
  assert!(!rig.guest.client.has_group(rig.chat).unwrap());
}

#[tokio::test]
async fn a_key_the_server_swaps_after_the_host_saw_its_code_is_refused() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;
  // The host's lobby entry shows the code of the key the guest's page reported.
  let guest = rig.guest_id();
  rig.alice.client.prepare_guest_key_code(guest).await.unwrap();
  let shown = guest_key_code(&rig.alice.store, guest).unwrap();
  assert_eq!(shown, rig.guest.client.own_key_code());

  // The server swaps in a key of its own before the host clicks "admit".
  rig.server.replace_identity_key(guest, vec![9; 32]);
  let refused = rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap_err();

  assert!(
    matches!(refused, CoreError::GuestRefused(GuestRefusal::KeyChanged)),
    "{refused}"
  );
  rig.guest.client.full_sync().await.unwrap();
  assert!(!rig.guest.client.has_group(rig.chat).unwrap());
}

#[tokio::test]
async fn a_key_that_is_not_the_one_the_guest_reported_is_refused() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;
  let other = "cd".repeat(32);

  let refused = rig
    .alice
    .client
    .let_guest_into_meeting_chat(rig.chat, rig.guest_id(), &other, ACCESS_ENDS_MS)
    .await
    .unwrap_err();

  assert!(
    matches!(refused, CoreError::GuestRefused(GuestRefusal::NotTheKnockingKey)),
    "{refused}"
  );
}

#[tokio::test]
async fn only_the_organizers_own_record_opens_a_meeting() {
  let rig = rig().await;
  // Nothing recorded (the server's `has_lobby` is no record): no admission by itself.
  assert!(!is_open_by_own_record(&rig.alice.store, rig.meeting));
  rig.alice.client.note_meeting_lobby(rig.meeting, true).unwrap();
  assert!(!is_open_by_own_record(&rig.alice.store, rig.meeting));
  rig.alice.client.note_meeting_lobby(rig.meeting, false).unwrap();
  assert!(is_open_by_own_record(&rig.alice.store, rig.meeting));
}

#[tokio::test]
async fn a_guest_whose_access_ended_is_removed_even_if_the_server_says_nothing() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;
  rig.organizer_lets_the_guest_in(NOW_MS + 1_000).await.unwrap();
  settle(&mut [&mut rig.alice, &mut rig.guest]).await;
  assert_eq!(rig.call_devices().await, 2);

  // The meeting is over by Alice's clock; the server listed the guest all along.
  rig.clock.advance(5_000);
  rig.alice.client.full_sync().await.unwrap();

  assert_eq!(rig.call_devices().await, 1);
}

#[tokio::test]
async fn a_removed_guest_reads_nothing_sent_after_the_removal() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;
  rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();
  settle(&mut [&mut rig.alice, &mut rig.guest]).await;
  rig.guest.client.full_sync().await.unwrap();
  rig
    .alice
    .client
    .send_text(rig.chat, None, "while the guest is in")
    .await
    .unwrap();
  settle(&mut [&mut rig.alice, &mut rig.guest]).await;
  assert_eq!(rig.call_devices().await, 2);

  // The server ends the guest's session (they left, or the meeting's access ended).
  rig.server.remove_member_as_admin(rig.chat, rig.guest_id());
  settle(&mut [&mut rig.alice]).await;
  rig.alice.client.full_sync().await.unwrap();
  rig
    .alice
    .client
    .send_text(rig.chat, None, "after the removal")
    .await
    .unwrap();
  settle(&mut [&mut rig.alice, &mut rig.guest]).await;

  assert_eq!(
    rig.call_devices().await,
    1,
    "the guest's leaf is out of the group"
  );
  assert!(
    !rig
      .guest
      .texts(rig.chat)
      .contains(&"after the removal".to_owned()),
    "the removal started an epoch the guest has no keys for"
  );
}

/// #1077: a guest's device leaves the organizer's new device to the members, who would refuse its
/// commit and split the group; the guest still follows the group the members' commit makes.
#[tokio::test]
async fn a_guests_device_runs_no_member_rounds() {
  let mut rig = rig().await;
  let mut upkeep = Upkeep::new(Duration::ZERO);
  assert!(
    upkeep::runs_member_rounds(&rig.alice.client),
    "a member's device does"
  );
  assert!(!upkeep::runs_member_rounds(&rig.guest.client));

  upkeep.tick_shared(&mut rig.guest.client).await;
  assert!(
    upkeep.is_workspace_signing_due(),
    "the shared tick leaves it, as for a member"
  );

  assert!(!upkeep.run_member_rounds(&mut rig.guest.client).await);
  assert!(
    !upkeep.is_workspace_signing_due(),
    "nothing waits on a guest's device"
  );
}

#[tokio::test]
async fn a_guests_device_adds_no_other_users_new_device() {
  let mut rig = rig().await;
  rig.guest_knows_the_link();
  rig.server_admits_the_guest().await;
  rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();
  settle(&mut [&mut rig.alice, &mut rig.guest]).await;
  rig.guest.client.full_sync().await.unwrap();
  assert!(rig.guest.client.has_group(rig.chat).unwrap());

  let _laptop = common::link_device(&mut rig.alice).await;
  let added_by_guest = rig.guest.client.add_missing_devices(rig.chat).await.unwrap();
  let added_by_alice = rig.alice.client.add_missing_devices(rig.chat).await.unwrap();
  rig
    .alice
    .client
    .send_text(rig.chat, None, "with the laptop in")
    .await
    .unwrap();
  settle(&mut [&mut rig.alice, &mut rig.guest]).await;
  rig.guest.client.full_sync().await.unwrap();

  assert_eq!((added_by_guest, added_by_alice), (0, 1));
  assert_eq!(rig.guest.texts(rig.chat), vec!["with the laptop in"]);
}

/// Admitters the organizer signs (#1103): other members' devices let guests in, and the guest
/// checks the list against the organizer's key from the link.
mod admitters {
  use rand_core::OsRng;
  use teamcraft_crypto::identity::{IdentityKeyPair, IdentityPublicKey};
  use teamcraft_crypto::ids::{
    ConversationId as SignedChatId, MeetingId as SignedMeetingId, UserId as SignedUserId,
  };
  use teamcraft_crypto::meeting_admitters::{Admitter, AdmittersDraft, LinkAdmission};

  use super::*;

  #[tokio::test]
  async fn an_admitter_the_organizer_signed_lets_a_guest_in_who_reads_from_then_on() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    assert!(rig.publish_admitters().await);
    bob
      .client
      .send_text(rig.chat, None, "before the guest")
      .await
      .unwrap();
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;

    // The organizer is away: Bob's device lets the guest in.
    rig.member_lets_the_guest_in(&mut bob).await.unwrap();
    bob
      .client
      .send_text(rig.chat, None, "after the guest")
      .await
      .unwrap();
    settle(&mut [&mut bob, &mut rig.guest]).await;
    rig.guest.client.full_sync().await.unwrap();

    assert!(rig.guest.client.has_group(rig.chat).unwrap());
    assert_eq!(rig.guest.texts(rig.chat), vec!["after the guest"]);
    // The organizer's device takes the guest's add from Bob.
    settle(&mut [&mut rig.alice]).await;
    rig.alice.client.full_sync().await.unwrap();
    assert_eq!(rig.call_devices().await, 3);
  }

  #[tokio::test]
  async fn the_admitters_device_takes_its_guest_out_when_the_access_ends() {
    let mut rig = rig().await;
    let bob_clock = Arc::new(ManualClock::new(NOW_MS));
    let mut bob = Peer::enroll_on_clock(
      rig.server.add_user("Bob"),
      "Bob",
      common::settings(),
      Box::new(bob_clock.clone()),
    )
    .await;
    rig.add_to_chat(bob.client.user_id()).await;
    rig.let_into_group(&mut bob).await;
    rig.publish_admitters().await;
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;
    bob
      .client
      .let_guest_into_meeting_chat(
        rig.chat,
        rig.guest_id(),
        &rig.guest.client.own_fingerprint(),
        NOW_MS + 1_000,
      )
      .await
      .unwrap();
    settle(&mut [&mut rig.alice, &mut bob, &mut rig.guest]).await;
    rig.guest.client.full_sync().await.unwrap();
    assert!(rig.guest.client.has_group(rig.chat).unwrap());
    assert_eq!(rig.call_devices().await, 3);

    // The meeting is over by Bob's clock; the server listed the guest all along. Bob is no roster
    // member, but the organizer named him: his removal of the guest counts.
    bob_clock.advance(5_000);
    bob.client.full_sync().await.unwrap();
    settle(&mut [&mut rig.alice, &mut bob]).await;
    rig.alice.client.full_sync().await.unwrap();

    assert_eq!(rig.call_devices().await, 2);
  }

  #[tokio::test]
  async fn a_member_off_the_list_adds_nobody_even_past_the_guests_check() {
    let mut rig = rig().await;
    rig.publish_admitters().await;
    // Carol joined after the organizer signed, and tries the plain add, which skips the
    // admitters check of `let_guest_into_meeting_chat`.
    let mut carol = rig.member("Carol").await;
    rig.join_group(&mut carol).await;
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;

    let refused = carol
      .client
      .let_into_meeting_chat(rig.chat, rig.guest_id())
      .await
      .unwrap_err();
    rig.guest.client.full_sync().await.unwrap();

    // The members' rule refuses the change (her own device first, every other one alike), and
    // the guest's check would refuse her welcome too.
    assert!(
      matches!(
        refused,
        CoreError::Mls(teamcraft_crypto::mls::MlsError::Membership(_))
      ),
      "{refused}"
    );
    assert!(!rig.guest.client.has_group(rig.chat).unwrap());
  }

  #[tokio::test]
  async fn a_list_signed_by_another_key_lets_no_admitter_in() {
    let mut rig = rig().await;
    let mut bob = rig.admitter_lets_the_guest_in().await;
    // After Bob's device checked the organizer's list, the server serves one it signed itself,
    // naming Bob for this very meeting and chat.
    let bob_key = rig.identity_key_of(&bob).await;
    let forged = AdmittersDraft {
      sequence: u64::MAX / 2,
      ..rig.draft(vec![Admitter {
        user_id: signed_user(bob.client.user_id()),
        identity_key: bob_key,
      }])
    }
    .sign(&IdentityKeyPair::generate(&mut OsRng))
    .unwrap();
    rig
      .server
      .set_meeting_admitters(rig.chat, forged.to_bytes().unwrap());

    rig.guest.client.full_sync().await.unwrap();

    assert!(!rig.guest.client.has_group(rig.chat).unwrap());
    let _ = &mut bob;
  }

  #[tokio::test]
  async fn the_organizers_list_for_another_meeting_lets_no_admitter_in() {
    let mut rig = rig().await;
    let bob = rig.admitter_lets_the_guest_in().await;
    // The organizer also signed Bob as an admitter of another meeting, with a chat of its own; the
    // server serves that list for this chat.
    let other_chat = rig
      .server
      .create_meeting_chat(rig.alice.client.user_id(), &[bob.client.user_id()]);
    rig
      .alice
      .client
      .set_up_meeting_chat(other_chat, &[bob.client.user_id()])
      .await
      .unwrap();
    assert!(
      rig
        .alice
        .client
        .sync_meeting_admitters("8".parse().unwrap(), other_chat, ACCESS_ENDS_MS)
        .await
        .unwrap()
    );
    let moved = rig.server.meeting_admitters(other_chat).unwrap();
    rig.server.set_meeting_admitters(rig.chat, moved);

    rig.guest.client.full_sync().await.unwrap();

    assert!(!rig.guest.client.has_group(rig.chat).unwrap());
  }

  #[tokio::test]
  async fn the_organizers_list_naming_another_meeting_for_this_chat_lets_no_admitter_in() {
    let mut rig = rig().await;
    let _bob = rig.admitter_lets_the_guest_in().await;
    // Signed for this chat but under another meeting than the one the guest joined.
    rig
      .alice
      .client
      .sync_meeting_admitters("8".parse().unwrap(), rig.chat, ACCESS_ENDS_MS)
      .await
      .unwrap();

    rig.guest.client.full_sync().await.unwrap();

    assert!(!rig.guest.client.has_group(rig.chat).unwrap());
  }

  #[tokio::test]
  async fn an_older_list_than_the_guest_saw_lets_no_admitter_in() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    rig.publish_admitters().await;
    let older = rig.server.meeting_admitters(rig.chat).unwrap();
    // The organizer opens the meeting: a newer list, which the admitted guest sees.
    rig.alice.client.note_meeting_lobby(rig.meeting, false).unwrap();
    assert!(rig.publish_admitters().await);
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;
    rig.guest.client.check_meeting_admission(rig.chat).await.unwrap();
    rig.member_lets_the_guest_in(&mut bob).await.unwrap();

    // The server brings the older list back (it names Bob as well, but is older).
    rig.server.set_meeting_admitters(rig.chat, older);
    rig.guest.client.full_sync().await.unwrap();

    assert!(!rig.guest.client.has_group(rig.chat).unwrap());
  }

  #[tokio::test]
  async fn an_expired_list_lets_no_admitter_in() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    rig
      .alice
      .client
      .sync_meeting_admitters(rig.meeting, rig.chat, NOW_MS + 1_000)
      .await
      .unwrap();
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;
    rig.member_lets_the_guest_in(&mut bob).await.unwrap();

    // By the guest's clock the list ended before the welcome is opened.
    rig.guest_clock.advance(5_000);
    rig.guest.client.full_sync().await.unwrap();

    assert!(!rig.guest.client.has_group(rig.chat).unwrap());
  }

  #[tokio::test]
  async fn the_organizer_signs_anew_only_when_the_admitters_change() {
    let mut rig = rig().await;
    assert!(rig.publish_admitters().await, "the first list");
    assert!(!rig.publish_admitters().await, "nothing changed");
    let first = rig.server.meeting_admitters(rig.chat).unwrap();

    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    assert!(rig.publish_admitters().await, "Bob joined the group");
    // A guest in the group is never an admitter.
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;
    rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();
    assert!(!rig.publish_admitters().await, "the guest changes nothing");
    rig.alice.client.note_meeting_lobby(rig.meeting, false).unwrap();
    assert!(rig.publish_admitters().await, "no lobby any more");
    // A longer meeting renews the list, a shorter one keeps it.
    assert!(
      rig
        .alice
        .client
        .sync_meeting_admitters(rig.meeting, rig.chat, ACCESS_ENDS_MS + 1)
        .await
        .unwrap()
    );
    assert!(
      !rig
        .alice
        .client
        .sync_meeting_admitters(rig.meeting, rig.chat, NOW_MS)
        .await
        .unwrap()
    );
    // The server refuses the first list again.
    let refused = rig
      .alice
      .api
      .put_meeting_admitters(
        rig.chat,
        &teamcraft_proto::PutMeetingAdmittersRequest {
          statement: teamcraft_proto::Base64Bytes::new(first),
        },
      )
      .await
      .unwrap_err();
    assert!(refused.is_conflict(), "{refused}");
  }

  #[tokio::test]
  async fn members_let_link_arrivals_in_only_where_the_organizer_signed_no_lobby() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    let mut carol = rig.member("Carol").await;
    rig.publish_admitters().await;
    check(&mut bob, rig.chat).await;
    assert!(
      !admits_link_arrivals(&bob.store, rig.chat, NOW_MS),
      "the organizer kept the lobby"
    );

    rig.alice.client.note_meeting_lobby(rig.meeting, false).unwrap();
    rig.publish_admitters().await;
    let before = meetings_mark(&bob);
    check(&mut bob, rig.chat).await;
    check(&mut carol, rig.chat).await;

    assert!(admits_link_arrivals(&bob.store, rig.chat, NOW_MS));
    // The apps read the lobbies again with the meetings, so who waits is let in now (#2258).
    assert_eq!(
      meetings_mark(&bob),
      before + 1,
      "the door opening is a meetings change"
    );
    check(&mut bob, rig.chat).await;
    assert_eq!(meetings_mark(&bob), before + 1, "the same list again is none");
    assert!(
      !admits_link_arrivals(&bob.store, rig.chat, ACCESS_ENDS_MS + 1),
      "not once the list ended"
    );
    assert!(
      !admits_link_arrivals(&carol.store, rig.chat, NOW_MS),
      "Carol is not on the list"
    );
  }

  impl Rig {
    /// Bob, in the group and on the organizer's list, lets the guest in; the guest has not opened
    /// the welcome yet.
    async fn admitter_lets_the_guest_in(&mut self) -> Peer {
      let mut bob = self.member("Bob").await;
      self.let_into_group(&mut bob).await;
      self.publish_admitters().await;
      self.guest_knows_the_link();
      self.server_admits_the_guest().await;
      self.member_lets_the_guest_in(&mut bob).await.unwrap();
      bob
    }

    /// A list for this meeting and chat, unsigned yet.
    fn draft(&self, admitters: Vec<Admitter>) -> AdmittersDraft {
      AdmittersDraft {
        meeting_id: SignedMeetingId::new(self.meeting.to_string().parse().unwrap()),
        conversation_id: SignedChatId::new(self.chat.to_string().parse().unwrap()),
        sequence: 1,
        expires_at_ms: u64::try_from(ACCESS_ENDS_MS).unwrap(),
        link_admission: LinkAdmission::Lobby,
        admitters,
        maybe_invitees: None,
      }
    }

    /// The identity key the server holds for a peer.
    async fn identity_key_of(&self, peer: &Peer) -> IdentityPublicKey {
      let response = self
        .alice
        .api
        .identity_key(peer.client.user_id())
        .await
        .unwrap()
        .unwrap();
      IdentityPublicKey::from_bytes(response.public_key.as_slice().try_into().unwrap())
    }
  }

  async fn check(peer: &mut Peer, chat: ConversationId) {
    peer.client.check_meeting_admission(chat).await.unwrap();
  }

  fn signed_user(user: UserId) -> SignedUserId {
    SignedUserId::new(user.to_string().parse().unwrap())
  }
}

/// Co-hosts and handing the meeting over (#1720): the host lists the organizer signs, which a
/// guest follows from the key of its link and a member from the group's founder.
/// The organizer's device signs the admitters' validity from the schedule it recorded, not from a
/// later end the server reports (#1919).
mod schedule {
  use teamcraft_client_api::meeting_invitees::GUEST_ACCESS_GRACE_MS;
  use teamcraft_client_api::meeting_schedule::{MeetingSchedule, MeetingTimes, ScheduleNote};
  use teamcraft_crypto::ids::ConversationId as SignedChatId;
  use teamcraft_crypto::meeting_admitters::{AdmittersExpectation, SignedMeetingAdmitters};
  use teamcraft_proto::{MeetingRecurrence, RecurrenceFrequency};

  use super::*;

  const HOUR_MS: i64 = 60 * 60_000;
  const DAY_MS: i64 = 24 * HOUR_MS;

  #[tokio::test]
  async fn a_server_that_lengthens_the_meeting_does_not_lengthen_the_signed_validity() {
    let mut rig = rig().await;
    rig.schedule_here(times(NOW_MS, NOW_MS + HOUR_MS), None);

    // The server reports the meeting ten days longer than the organizer scheduled it here.
    rig.sign_for(times(NOW_MS, NOW_MS + 10 * DAY_MS)).await;

    assert_eq!(rig.signed_until(), NOW_MS + HOUR_MS + GUEST_ACCESS_GRACE_MS);
  }

  #[tokio::test]
  async fn an_edit_here_moves_the_signed_end() {
    let mut rig = rig().await;
    rig.schedule_here(times(NOW_MS, NOW_MS + HOUR_MS), None);
    let edit = teamcraft_client_api::meeting_schedule::ScheduleEdit {
      maybe_times: Some(times(NOW_MS, NOW_MS + 3 * HOUR_MS)),
      maybe_recurrence: None,
      maybe_listed_recurrence: None,
    };
    rig
      .alice
      .client
      .note_meeting_schedule(rig.meeting, ScheduleNote::Edited { edit })
      .unwrap();

    rig.sign_for(times(NOW_MS, NOW_MS + 10 * DAY_MS)).await;

    assert_eq!(rig.signed_until(), NOW_MS + 3 * HOUR_MS + GUEST_ACCESS_GRACE_MS);
  }

  #[tokio::test]
  async fn a_meeting_started_here_is_signed_no_longer_than_an_instant_meeting_lasts() {
    let mut rig = rig().await;
    // "Meet now", answered with an end months away.
    let answered = times(NOW_MS, NOW_MS + 90 * DAY_MS);
    rig
      .alice
      .client
      .note_meeting_schedule(
        rig.meeting,
        ScheduleNote::Started {
          server_times: answered,
        },
      )
      .unwrap();

    rig.sign_for(answered).await;

    let max_instant_ms = i64::try_from(common::settings().max_instant_meeting.as_millis()).unwrap();
    assert_eq!(
      rig.signed_until(),
      NOW_MS + max_instant_ms + GUEST_ACCESS_GRACE_MS
    );
  }

  #[tokio::test]
  async fn a_meeting_without_a_record_here_is_signed_until_the_servers_end() {
    // Handed over to Alice, or scheduled on another device: no record on this one.
    let mut rig = rig().await;

    rig.sign_for(times(NOW_MS, NOW_MS + DAY_MS)).await;

    assert_eq!(rig.signed_until(), NOW_MS + DAY_MS + GUEST_ACCESS_GRACE_MS);
  }

  #[tokio::test]
  async fn an_occurrence_of_a_series_lasts_as_long_as_recorded() {
    let mut rig = rig().await;
    let first_start = NOW_MS - 10 * DAY_MS;
    rig.schedule_here(times(first_start, first_start + HOUR_MS), Some(daily()));

    // Today's occurrence, five hours long by the server's word.
    let start = NOW_MS + HOUR_MS;
    rig.sign_for(times(start, start + 5 * HOUR_MS)).await;

    assert_eq!(rig.signed_until(), start + HOUR_MS + GUEST_ACCESS_GRACE_MS);
  }

  /// The records go when the organizer cancels or ends the meeting here, and with its chat (#1939).
  mod records_go {
    use teamcraft_core::meeting_invitees::InviteeList;
    use teamcraft_core::store::{LocalStore, Table};

    use super::*;

    #[tokio::test]
    async fn a_meeting_closed_here_and_revived_is_signed_no_longer_than_the_close() {
      let mut rig = rig().await;
      rig.keep_records_here().await;
      let closed_at = NOW_MS;

      // Cancelled or ended for everyone here.
      rig.alice.client.forget_meeting_records(rig.meeting).unwrap();
      rig.clock.advance(60_000);

      assert!(rig.has_no_records());
      assert!(!is_open_by_own_record(rig.alice.store.as_ref(), rig.meeting));
      assert_eq!(rig.closed_at(), Some(closed_at));
      // The server brings it back, months long: nothing is signed past the close.
      rig.sign_for(times(NOW_MS, NOW_MS + 90 * DAY_MS)).await;
      assert_eq!(rig.signed_until(), closed_at);
    }

    #[tokio::test]
    async fn notes_after_the_close_keep_no_record() {
      let rig = rig().await;
      rig.alice.client.forget_meeting_records(rig.meeting).unwrap();

      rig.schedule_here(times(NOW_MS, NOW_MS + HOUR_MS), None);

      assert!(rig.has_no_records());
      assert_eq!(rig.closed_at(), Some(NOW_MS));
    }

    #[tokio::test]
    async fn a_second_close_keeps_the_first_time() {
      let rig = rig().await;
      rig.alice.client.forget_meeting_records(rig.meeting).unwrap();
      rig.clock.advance(HOUR_MS);

      rig.alice.client.forget_meeting_records(rig.meeting).unwrap();

      assert_eq!(rig.closed_at(), Some(NOW_MS));
    }

    #[tokio::test]
    async fn a_new_meeting_is_not_capped_by_a_closed_one() {
      let mut rig = rig().await;
      let closed: MeetingId = "8".parse().unwrap();
      rig.alice.client.forget_meeting_records(closed).unwrap();

      rig.sign_for(times(NOW_MS, NOW_MS + DAY_MS)).await;

      assert_eq!(rig.signed_until(), NOW_MS + DAY_MS + GUEST_ACCESS_GRACE_MS);
    }

    #[tokio::test]
    async fn a_purged_meeting_chat_takes_its_records_along() {
      let mut rig = rig().await;
      rig.keep_records_here().await;

      rig.purge_chat().await;

      assert!(rig.has_no_records());
      assert!(!rig.has_meeting_of_chat());
      assert_eq!(rig.closed_at(), Some(NOW_MS));
    }

    #[tokio::test]
    async fn a_forgotten_meeting_chat_takes_its_records_along() {
      let mut rig = rig().await;
      rig.keep_records_here().await;

      rig
        .server
        .remove_member_as_admin(rig.chat, rig.alice.client.user_id());
      settle(&mut [&mut rig.alice]).await;

      assert!(!rig.alice.client.has_group(rig.chat).unwrap());
      assert!(rig.has_no_records());
      assert!(!rig.has_meeting_of_chat());
      // On the server's word alone: the mark stays, so a re-added organizer's device signs the
      // meeting no longer than until now, however long the server says it runs.
      assert_eq!(rig.closed_at(), Some(NOW_MS));
    }

    #[tokio::test]
    async fn another_meetings_records_stay() {
      let mut rig = rig().await;
      rig.keep_records_here().await;
      let other: MeetingId = "8".parse().unwrap();
      rig.alice.client.note_meeting_lobby(other, false).unwrap();

      rig.purge_chat().await;

      assert!(is_open_by_own_record(rig.alice.store.as_ref(), other));
    }

    /// The organizer restores a meeting cancelled here (#1983): the mark goes, the records come
    /// back, and its admitters let guests in again.
    mod restored {
      use super::*;

      #[tokio::test]
      async fn the_organizers_restore_signs_the_admitters_again_and_a_guest_is_let_in() {
        let mut rig = rig().await;
        let (mut bob, _bob_clock) = rig.cancelled_with_an_admitter().await;

        let organizer = rig.alice.client.user_id();
        assert!(
          rig
            .alice
            .client
            .reopen_meeting_records(rig.meeting, organizer)
            .unwrap()
        );
        rig.sign_for(times(NOW_MS, NOW_MS + 90 * DAY_MS)).await;

        assert_eq!(rig.closed_at(), None);
        assert!(!rig.has_no_records());
        assert!(is_open_by_own_record(rig.alice.store.as_ref(), rig.meeting));
        // Signed from the schedule kept at the close, not from the server's months.
        assert_eq!(rig.signed_until(), NOW_MS + HOUR_MS + GUEST_ACCESS_GRACE_MS);
        rig.guest_knows_the_link();
        rig.server_admits_the_guest().await;
        rig.member_lets_the_guest_in(&mut bob).await.unwrap();
        settle(&mut [&mut bob, &mut rig.guest]).await;
        rig.guest.client.full_sync().await.unwrap();
        assert!(rig.guest.client.has_group(rig.chat).unwrap());
      }

      #[tokio::test]
      async fn a_meeting_still_closed_lets_no_guest_in() {
        let mut rig = rig().await;
        let (mut bob, _bob_clock) = rig.cancelled_with_an_admitter().await;

        // The server lists the meeting as running again, but nobody restored it here.
        rig.sign_for(times(NOW_MS, NOW_MS + 90 * DAY_MS)).await;

        assert_eq!(rig.closed_at(), Some(NOW_MS));
        assert_eq!(rig.signed_until(), NOW_MS);
        rig.guest_knows_the_link();
        rig.server_admits_the_guest().await;
        assert!(rig.member_lets_the_guest_in(&mut bob).await.is_err());
        rig.guest.client.full_sync().await.unwrap();
        assert!(!rig.guest.client.has_group(rig.chat).unwrap());
      }

      #[tokio::test]
      async fn a_restore_of_a_meeting_another_user_organizes_lifts_nothing() {
        let mut rig = rig().await;
        rig.keep_records_here().await;
        rig.alice.client.forget_meeting_records(rig.meeting).unwrap();
        // The restored meeting names Bob as its organizer (handed over, or the server's say).
        let bob = rig.member("Bob").await;

        let lifted = rig
          .alice
          .client
          .reopen_meeting_records(rig.meeting, bob.client.user_id())
          .unwrap();

        assert!(!lifted);
        assert_eq!(rig.closed_at(), Some(NOW_MS));
        assert!(rig.has_no_records());
        rig.clock.advance(60_000);
        rig.sign_for(times(NOW_MS, NOW_MS + DAY_MS)).await;
        assert_eq!(rig.signed_until(), NOW_MS);
      }

      #[tokio::test]
      async fn a_non_organizers_device_has_no_mark_to_lift() {
        let mut rig = rig().await;
        rig.keep_records_here().await;
        rig.alice.client.forget_meeting_records(rig.meeting).unwrap();
        let bob = rig.member("Bob").await;

        // Bob's device takes the same restore: it organizes nothing and keeps no mark.
        let lifted = bob
          .client
          .reopen_meeting_records(rig.meeting, bob.client.user_id())
          .unwrap();

        assert!(!lifted);
        // Alice's mark is hers alone, and stays.
        assert_eq!(rig.closed_at(), Some(NOW_MS));
      }

      #[tokio::test]
      async fn a_mark_without_kept_records_opens_on_the_servers_end() {
        let mut rig = rig().await;
        // Closed before anything was recorded here (or by an older version).
        rig.alice.client.forget_meeting_records(rig.meeting).unwrap();
        rig.clock.advance(60_000);

        let organizer = rig.alice.client.user_id();
        assert!(
          rig
            .alice
            .client
            .reopen_meeting_records(rig.meeting, organizer)
            .unwrap()
        );
        rig.sign_for(times(NOW_MS, NOW_MS + DAY_MS)).await;

        assert!(rig.has_no_records());
        assert_eq!(rig.signed_until(), NOW_MS + DAY_MS + GUEST_ACCESS_GRACE_MS);
      }

      impl Rig {
        /// Bob, on his own clock and in the group, can let guests in for Alice; then Alice cancels
        /// the meeting here and a minute passes for both.
        async fn cancelled_with_an_admitter(&mut self) -> (Peer, Arc<ManualClock>) {
          self.keep_records_here().await;
          let bob_clock = Arc::new(ManualClock::new(NOW_MS));
          let mut bob = Peer::enroll_on_clock(
            self.server.add_user("Bob"),
            "Bob",
            common::settings(),
            Box::new(bob_clock.clone()),
          )
          .await;
          self.add_to_chat(bob.client.user_id()).await;
          self.let_into_group(&mut bob).await;
          self.alice.client.forget_meeting_records(self.meeting).unwrap();
          self.clock.advance(60_000);
          bob_clock.advance(60_000);
          (bob, bob_clock)
        }
      }
    }

    impl Rig {
      /// The chat noted with its meeting, as the app's setup does, and both records of it.
      async fn keep_records_here(&mut self) {
        let nobody = InviteeList::Chosen {
          added: Vec::new(),
          kept: Vec::new(),
        };
        self
          .alice
          .client
          .set_up_meeting_chat_from(self.chat, Some(self.meeting), &nobody)
          .await
          .unwrap();
        self.schedule_here(times(NOW_MS, NOW_MS + HOUR_MS), None);
        self.alice.client.note_meeting_lobby(self.meeting, false).unwrap();
        assert!(!self.has_no_records());
        assert!(self.has_meeting_of_chat());
      }

      /// The server deleted the chat, and Alice's device purges it after the retention.
      async fn purge_chat(&mut self) {
        self.server.hide_from(self.alice.client.user_id(), self.chat);
        self.alice.client.full_sync().await.unwrap();
        let retention = common::settings().deleted_conversation_retention;
        let retention_ms = i64::try_from(retention.as_millis()).unwrap();
        self.clock.advance(retention_ms);
        self.alice.client.full_sync().await.unwrap();
      }

      fn has_no_records(&self) -> bool {
        let keys = self.sync_state_keys();
        !keys.contains(&format!("meeting-lobby-record/{}", self.meeting))
          && !keys.contains(&format!("meeting-schedule-record/{}", self.meeting))
      }

      /// When Alice's device closed the meeting, from its mark.
      fn closed_at(&self) -> Option<i64> {
        let bytes = self
          .alice
          .store
          .get(Table::SyncState, &format!("meeting-closed/{}", self.meeting))
          .unwrap()?;
        let mark: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(mark["meeting"], serde_json::json!(self.meeting));
        mark["closed_at_ms"].as_i64()
      }

      fn has_meeting_of_chat(&self) -> bool {
        self
          .sync_state_keys()
          .contains(&format!("meeting-of-chat/{}", self.chat))
      }

      fn sync_state_keys(&self) -> Vec<String> {
        self
          .alice
          .store
          .list(Table::SyncState)
          .unwrap()
          .into_iter()
          .map(|(key, _)| key)
          .collect()
      }
    }
  }

  impl Rig {
    fn schedule_here(&self, times: MeetingTimes, maybe_recurrence: Option<MeetingRecurrence>) {
      let schedule = MeetingSchedule {
        times,
        maybe_recurrence,
      };
      self
        .alice
        .client
        .note_meeting_schedule(self.meeting, ScheduleNote::Scheduled { schedule })
        .unwrap();
    }

    async fn sign_for(&mut self, server_times: MeetingTimes) {
      let is_signed = self
        .alice
        .client
        .sync_scheduled_meeting_admitters(self.meeting, self.chat, server_times)
        .await
        .unwrap();
      assert!(is_signed);
    }

    /// The end of the newest admitters on the server, checked against Alice's key.
    fn signed_until(&self) -> i64 {
      let bytes = self.server.meeting_admitters(self.chat).unwrap();
      let organizer: teamcraft_crypto::identity::IdentityFingerprint = self.fingerprint.parse().unwrap();
      let verified = SignedMeetingAdmitters::from_bytes(&bytes)
        .unwrap()
        .verify(&AdmittersExpectation {
          organizer: &organizer,
          maybe_meeting_id: None,
          conversation_id: SignedChatId::new(self.chat.to_string().parse().unwrap()),
          now_ms: 0,
          maybe_seen_sequence: None,
        })
        .unwrap();
      i64::try_from(verified.expires_at_ms()).unwrap()
    }
  }

  fn times(starts_at_ms: i64, ends_at_ms: i64) -> MeetingTimes {
    MeetingTimes {
      starts_at_ms,
      ends_at_ms,
    }
  }

  fn daily() -> MeetingRecurrence {
    MeetingRecurrence {
      frequency: RecurrenceFrequency::Daily,
      interval: 1,
      weekdays: Vec::new(),
      maybe_count: None,
      maybe_until: None,
      skips_holidays: false,
    }
  }
}

mod hosts {
  use rand_core::OsRng;
  use teamcraft_core::client::HostsChange;
  use teamcraft_crypto::identity::{IdentityKeyPair, IdentityPublicKey};
  use teamcraft_crypto::ids::{
    ConversationId as SignedChatId, MeetingId as SignedMeetingId, UserId as SignedUserId,
  };
  use teamcraft_crypto::meeting_hosts::{Host, HostsDraft};

  use super::*;

  #[tokio::test]
  async fn a_co_host_lets_a_guest_in_while_the_organizer_is_away() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    // No admitters were published: only the host list names Bob.
    rig.name_hosts(&[bob.client.user_id()], None).await;
    bob
      .client
      .send_text(rig.chat, None, "before the guest")
      .await
      .unwrap();
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;

    // The organizer left the call; Bob's device lets the guest in.
    rig.member_lets_the_guest_in(&mut bob).await.unwrap();
    bob
      .client
      .send_text(rig.chat, None, "after the guest")
      .await
      .unwrap();
    settle(&mut [&mut bob, &mut rig.guest]).await;
    rig.guest.client.full_sync().await.unwrap();

    assert!(rig.guest.client.has_group(rig.chat).unwrap());
    assert_eq!(rig.guest.texts(rig.chat), vec!["after the guest"]);
    // The organizer's device takes the co-host's add when it is back.
    settle(&mut [&mut rig.alice]).await;
    rig.alice.client.full_sync().await.unwrap();
    assert_eq!(rig.call_devices().await, 3);
  }

  #[tokio::test]
  async fn a_co_host_the_organizer_took_off_lets_no_guest_in() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    rig.name_hosts(&[bob.client.user_id()], None).await;
    rig.name_hosts(&[], None).await;
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;

    let refused = rig.member_lets_the_guest_in(&mut bob).await.unwrap_err();

    assert!(
      matches!(refused, CoreError::GuestRefused(GuestRefusal::NotAnAdmitter)),
      "{refused}"
    );
  }

  #[tokio::test]
  async fn a_host_list_the_server_forges_lets_nobody_in() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    // The server serves a list in the organizer's name, signed with a key of its own.
    let forged = rig.host_draft(rig.alice.client.user_id(), &bob).await;
    let forger = IdentityKeyPair::generate(&mut OsRng);
    let forged = HostsDraft {
      organizer: Host {
        user_id: signed_user(rig.alice.client.user_id()),
        identity_key: forger.public_key(),
      },
      ..forged
    }
    .sign(&forger)
    .unwrap();
    rig
      .server
      .set_meeting_hosts(rig.chat, vec![forged.to_bytes().unwrap()]);
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;

    let refused = rig.member_lets_the_guest_in(&mut bob).await.unwrap_err();

    assert!(
      matches!(refused, CoreError::GuestRefused(GuestRefusal::NotAnAdmitter)),
      "{refused}"
    );
  }

  #[tokio::test]
  async fn a_guest_refuses_a_co_hosts_welcome_once_the_server_swaps_the_list() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    rig.name_hosts(&[bob.client.user_id()], None).await;
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;
    rig.member_lets_the_guest_in(&mut bob).await.unwrap();
    // Before the guest opens the welcome, the server swaps the organizer's list for one naming
    // Bob that another key signed.
    let forger = IdentityKeyPair::generate(&mut OsRng);
    let forged = rig
      .host_draft(rig.alice.client.user_id(), &bob)
      .await
      .sign(&forger)
      .unwrap();
    rig
      .server
      .set_meeting_hosts(rig.chat, vec![forged.to_bytes().unwrap()]);

    rig.guest.client.full_sync().await.unwrap();

    assert!(!rig.guest.client.has_group(rig.chat).unwrap());
  }

  #[tokio::test]
  async fn a_guest_with_a_link_from_before_the_handover_is_let_in_by_the_new_organizer() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    // Alice hands the meeting to Bob and stays co-host.
    let alice_id = rig.alice.client.user_id();
    rig.name_hosts(&[alice_id], Some(bob.client.user_id())).await;
    let organizer = bob
      .api
      .conversation(rig.chat)
      .await
      .unwrap()
      .maybe_organizer_user_id;
    assert_eq!(organizer, Some(bob.client.user_id()));
    // The guest has the link Alice copied before: her key.
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;

    rig.member_lets_the_guest_in(&mut bob).await.unwrap();
    bob
      .client
      .send_text(rig.chat, None, "from the new organizer")
      .await
      .unwrap();
    settle(&mut [&mut bob, &mut rig.guest]).await;
    rig.guest.client.full_sync().await.unwrap();

    assert!(rig.guest.client.has_group(rig.chat).unwrap());
    assert_eq!(rig.guest.texts(rig.chat), vec!["from the new organizer"]);
  }

  #[tokio::test]
  async fn after_the_handover_links_carry_the_new_key_and_the_former_organizer_still_admits() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    let alice_id = rig.alice.client.user_id();
    rig.name_hosts(&[alice_id], Some(bob.client.user_id())).await;
    // Bob's device signs the hosts again with his key (it does so with the admitters' upkeep).
    assert!(
      bob
        .client
        .sync_meeting_hosts(rig.meeting, rig.chat)
        .await
        .unwrap()
    );
    assert!(
      !bob
        .client
        .sync_meeting_hosts(rig.meeting, rig.chat)
        .await
        .unwrap(),
      "once"
    );
    bob
      .client
      .prepare_guest_link(rig.chat, rig.meeting)
      .await
      .unwrap();
    let new_fingerprint = guest_link_fragment(&bob.store, rig.meeting)
      .unwrap()
      .strip_prefix(&format!("{VERIFIER_KEY}="))
      .unwrap()
      .to_owned();
    assert_ne!(new_fingerprint, rig.fingerprint, "Bob's key now");
    rig
      .guest
      .client
      .set_guest_organizer_anchor(rig.chat, rig.meeting, &new_fingerprint)
      .unwrap();
    rig.server_admits_the_guest().await;

    // Alice, co-host now, lets the guest with Bob's link in.
    rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();
    settle(&mut [&mut rig.alice, &mut bob, &mut rig.guest]).await;
    rig.guest.client.full_sync().await.unwrap();

    assert!(rig.guest.client.has_group(rig.chat).unwrap());
    // Bob's device takes his co-host's add.
    bob.client.full_sync().await.unwrap();
    assert_eq!(bob.client.verified_call_devices(rig.chat).await.unwrap().len(), 3);
  }

  #[tokio::test]
  async fn a_member_added_after_the_handover_joins_the_group_the_former_organizer_founded() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    rig
      .name_hosts(&[rig.alice.client.user_id()], Some(bob.client.user_id()))
      .await;
    let mut carol = rig.member("Carol").await;

    bob
      .client
      .let_into_meeting_chat(rig.chat, carol.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut bob, &mut carol]).await;
    carol.client.full_sync().await.unwrap();

    assert!(carol.client.has_group(rig.chat).unwrap());
  }

  #[tokio::test]
  async fn only_the_organizer_names_hosts() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;

    let refused = bob
      .client
      .change_meeting_hosts(&HostsChange {
        meeting: rig.meeting,
        conversation: rig.chat,
        co_hosts: vec![bob.client.user_id()],
        maybe_new_organizer: None,
      })
      .await
      .unwrap_err();

    assert!(matches!(refused, CoreError::NotMeetingOrganizer(_)), "{refused}");
    assert!(matches!(
      teamcraft_core::client::meeting_hosts_change(&bob.store, rig.chat),
      Some(teamcraft_core::client::HostsChangeRecord::Failed { .. })
    ));
    assert!(rig.server.meeting_hosts(rig.chat).is_empty());
  }

  impl Rig {
    /// Alice's device names the co-hosts, or hands the meeting over.
    async fn name_hosts(&mut self, co_hosts: &[UserId], maybe_new_organizer: Option<UserId>) {
      self
        .alice
        .client
        .change_meeting_hosts(&HostsChange {
          meeting: self.meeting,
          conversation: self.chat,
          co_hosts: co_hosts.to_vec(),
          maybe_new_organizer,
        })
        .await
        .unwrap();
      assert_eq!(
        teamcraft_core::client::meeting_hosts_change(&self.alice.store, self.chat),
        Some(teamcraft_core::client::HostsChangeRecord::Saved)
      );
    }

    /// A list for this meeting and chat naming `co_host`, signed as `signer`, unsigned yet.
    async fn host_draft(&self, signer: UserId, co_host: &Peer) -> HostsDraft {
      let response = self
        .alice
        .api
        .identity_key(co_host.client.user_id())
        .await
        .unwrap()
        .unwrap();
      let identity_key = IdentityPublicKey::from_bytes(response.public_key.as_slice().try_into().unwrap());
      HostsDraft {
        meeting_id: SignedMeetingId::new(self.meeting.to_string().parse().unwrap()),
        conversation_id: SignedChatId::new(self.chat.to_string().parse().unwrap()),
        sequence: u64::MAX / 2,
        signer_user_id: signed_user(signer),
        organizer: Host {
          user_id: signed_user(signer),
          identity_key,
        },
        co_hosts: vec![Host {
          user_id: signed_user(co_host.client.user_id()),
          identity_key,
        }],
        maybe_previous: None,
      }
    }
  }

  fn signed_user(user: UserId) -> SignedUserId {
    SignedUserId::new(user.to_string().parse().unwrap())
  }

  /// The phone apps' lobby (#1859): a host admits from the server's lobby entry, and the core
  /// decides by the entry and its own checks how the person gets in.
  mod lobby {
    use teamcraft_core::meeting_invitees::InviteeList;
    use teamcraft_core::meeting_lobby::UNSIGNED_GUEST_ACCESS_MS;
    use teamcraft_crypto::meeting_admitters::{
      AdmittersExpectation, SignedMeetingAdmitters, VerifiedMeetingAdmitters,
    };
    use teamcraft_proto::LobbyEntry;

    /// The release whose apps read signed invitees: the instance's minimum here.
    const SIGNING_RELEASE: &str = "1.0.32";

    use super::*;

    #[tokio::test]
    async fn a_co_host_admits_a_guest_from_the_lobby_entry() {
      let mut rig = rig().await;
      let mut bob = rig.member("Bob").await;
      rig.let_into_group(&mut bob).await;
      rig.name_hosts(&[bob.client.user_id()], None).await;
      rig.guest_knows_the_link();
      rig.server_admits_the_guest().await;

      let entry = rig.lobby_entry(Some(rig.guest.client.own_fingerprint()));
      bob
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await
        .unwrap();
      bob.client.send_text(rig.chat, None, "welcome").await.unwrap();
      settle(&mut [&mut bob, &mut rig.guest]).await;
      rig.guest.client.full_sync().await.unwrap();

      assert!(rig.guest.client.has_group(rig.chat).unwrap());
      assert_eq!(rig.guest.texts(rig.chat), vec!["welcome"]);
    }

    #[tokio::test]
    async fn a_guest_whose_device_is_not_set_up_is_not_let_in() {
      let mut rig = rig().await;
      rig.guest_knows_the_link();
      rig.server_admits_the_guest().await;

      let entry = rig.lobby_entry(None);
      let result = rig
        .alice
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await;

      assert!(matches!(
        result,
        Err(CoreError::GuestRefused(GuestRefusal::NotEnrolled))
      ));
      settle(&mut [&mut rig.alice, &mut rig.guest]).await;
      assert!(!rig.guest.client.has_group(rig.chat).unwrap());
    }

    #[tokio::test]
    async fn an_entry_the_server_gave_another_key_is_refused() {
      let mut rig = rig().await;
      rig.guest_knows_the_link();
      rig.server_admits_the_guest().await;

      let entry = rig.lobby_entry(Some("ab".repeat(32)));
      let result = rig
        .alice
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await;

      assert!(matches!(
        result,
        Err(CoreError::GuestRefused(GuestRefusal::NotTheKnockingKey))
      ));
      settle(&mut [&mut rig.alice, &mut rig.guest]).await;
      assert!(!rig.guest.client.has_group(rig.chat).unwrap());
    }

    #[tokio::test]
    async fn a_member_no_host_list_names_admits_nobody_from_the_lobby() {
      let mut rig = rig().await;
      let mut bob = rig.member("Bob").await;
      rig.let_into_group(&mut bob).await;
      rig.guest_knows_the_link();
      rig.server_admits_the_guest().await;

      // The server may list Bob as a host; only the organizer's signed list counts.
      let entry = rig.lobby_entry(Some(rig.guest.client.own_fingerprint()));
      let result = bob
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await;

      assert!(matches!(
        result,
        Err(CoreError::GuestRefused(GuestRefusal::NotAnAdmitter))
      ));
      settle(&mut [&mut bob, &mut rig.guest]).await;
      assert!(!rig.guest.client.has_group(rig.chat).unwrap());
    }

    /// A hostile server relabels the guest as a member (#1873): the guest path is taken all the
    /// same, the reported key is checked, and the guest's access ends.
    #[tokio::test]
    async fn a_guest_the_server_calls_a_member_is_let_in_as_a_guest() {
      let mut rig = rig().await;
      rig.server.show_as_member(rig.guest_id());
      rig.guest_knows_the_link();
      rig.server_admits_the_guest().await;

      let other_key = rig.relabelled_entry(Some("ab".repeat(32)));
      let refused = rig
        .alice
        .client
        .let_in_from_lobby(rig.chat, &other_key, ACCESS_ENDS_MS)
        .await;
      assert!(
        matches!(
          refused,
          Err(CoreError::GuestRefused(GuestRefusal::NotTheKnockingKey))
        ),
        "the knock's key is checked as for any guest"
      );

      let entry = rig.relabelled_entry(Some(rig.guest.client.own_fingerprint()));
      rig
        .alice
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await
        .unwrap();
      settle(&mut [&mut rig.alice, &mut rig.guest]).await;
      assert_eq!(rig.call_devices().await, 2);

      // No signed end for the meeting on Alice's device: the guest's access lasts the grace from
      // the admission, not until the far end the server asked for.
      rig.clock.advance(UNSIGNED_GUEST_ACCESS_MS + 1_000);
      rig.alice.client.full_sync().await.unwrap();
      assert_eq!(rig.call_devices().await, 1);
    }

    /// A hostile server lengthens the meeting (#1873): the organizer's signed admitters' end wins.
    #[tokio::test]
    async fn a_longer_end_from_the_server_doesnt_lengthen_a_guests_access() {
      let mut rig = rig().await;
      rig
        .alice
        .client
        .sync_meeting_admitters(rig.meeting, rig.chat, NOW_MS + 10_000)
        .await
        .unwrap();
      rig.guest_knows_the_link();
      rig.server_admits_the_guest().await;

      let entry = rig.lobby_entry(Some(rig.guest.client.own_fingerprint()));
      rig
        .alice
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await
        .unwrap();
      settle(&mut [&mut rig.alice, &mut rig.guest]).await;
      rig.clock.advance(5_000);
      rig.alice.client.full_sync().await.unwrap();
      assert_eq!(rig.call_devices().await, 2, "still within the signed end");

      rig.clock.advance(10_000);
      rig.alice.client.full_sync().await.unwrap();
      assert_eq!(rig.call_devices().await, 1);
    }

    #[tokio::test]
    async fn a_member_the_signed_roster_vouches_for_is_let_in_as_a_member() {
      let mut rig = rig().await;
      let mut bob = rig.member("Bob").await;
      rig.vouch_for(bob.client.user_id()).await;

      let entry = rig.member_entry(&bob);
      rig
        .alice
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await
        .unwrap();
      settle(&mut [&mut rig.alice, &mut bob]).await;
      bob.client.full_sync().await.unwrap();

      assert!(bob.client.has_group(rig.chat).unwrap());
    }

    #[tokio::test]
    async fn a_member_the_signed_roster_doesnt_vouch_for_is_not_let_in_as_one() {
      let mut rig = rig().await;
      let mut bob = rig.member("Bob").await;

      let entry = rig.member_entry(&bob);
      let result = rig
        .alice
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await;

      assert!(matches!(
        result,
        Err(CoreError::GuestRefused(GuestRefusal::NotASignedMember))
      ));
      settle(&mut [&mut rig.alice, &mut bob]).await;
      bob.client.full_sync().await.unwrap();
      assert!(!bob.client.has_group(rig.chat).unwrap());
    }

    /// The #1839 carry-over (users in the group, guests left out, may stay on the organizer's
    /// list) doesn't count a guest the server calls a member as an invitee.
    #[tokio::test]
    async fn the_carry_over_leaves_out_a_guest_the_server_calls_a_member() {
      let mut rig = rig().await;
      rig.server.set_minimum_client_version(SIGNING_RELEASE);
      rig.server.show_as_member(rig.guest_id());
      rig.guest_knows_the_link();
      rig.server_admits_the_guest().await;
      let entry = rig.relabelled_entry(Some(rig.guest.client.own_fingerprint()));
      rig
        .alice
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await
        .unwrap();
      settle(&mut [&mut rig.alice, &mut rig.guest]).await;

      // An edit sends the server's list as it stands, the relabelled guest on it.
      let edit = InviteeList::Chosen {
        added: Vec::new(),
        kept: vec![rig.guest_id()],
      };
      rig
        .alice
        .client
        .update_meeting_chat_members_from(rig.chat, None, &edit, &[])
        .await
        .unwrap();
      rig.publish_admitters().await;

      let invitees = rig.signed_invitees();
      assert!(!invitees.contains(&rig.guest_id().to_string().parse().unwrap()));
    }

    /// A guest another device admitted, whom the server calls a member: the organizer's device
    /// neither carries them over as an invitee nor signs them as an admitter (#1873 review).
    #[tokio::test]
    async fn the_organizer_doesnt_vouch_for_a_guest_another_device_admitted() {
      let mut rig = rig().await;
      rig.server.set_minimum_client_version(SIGNING_RELEASE);
      let mut bob = rig.member("Bob").await;
      rig.let_into_group(&mut bob).await;
      rig.publish_admitters().await;
      rig.guest_knows_the_link();
      rig.server_admits_the_guest().await;
      rig.server.show_as_member(rig.guest_id());

      let entry = rig.relabelled_entry(Some(rig.guest.client.own_fingerprint()));
      bob
        .client
        .let_in_from_lobby(rig.chat, &entry, ACCESS_ENDS_MS)
        .await
        .unwrap();
      settle(&mut [&mut rig.alice, &mut bob, &mut rig.guest]).await;
      rig.alice.client.full_sync().await.unwrap();
      assert_eq!(rig.call_devices().await, 3, "the guest is in Alice's group");

      let edit = InviteeList::Chosen {
        added: Vec::new(),
        kept: vec![rig.guest_id()],
      };
      rig
        .alice
        .client
        .update_meeting_chat_members_from(rig.chat, None, &edit, &[])
        .await
        .unwrap();
      rig.publish_admitters().await;

      let guest: u64 = rig.guest_id().to_string().parse().unwrap();
      let statement = rig.signed_statement();
      let invitees: Vec<u64> = statement
        .maybe_invitees()
        .unwrap()
        .iter()
        .map(|user| user.get())
        .collect();
      assert!(!invitees.contains(&guest), "not carried over");
      let admitters: Vec<u64> = statement
        .admitters()
        .iter()
        .map(|admitter| admitter.user_id.get())
        .collect();
      assert!(!admitters.contains(&guest), "not an admitter");
      let bob_id: u64 = bob.client.user_id().to_string().parse().unwrap();
      assert!(admitters.contains(&bob_id), "Bob, on the roster, still is");
    }

    impl Rig {
      /// The guest's entry in the lobby as the server lists it, with the fingerprint the server
      /// says the guest's page reported.
      fn lobby_entry(&self, maybe_fingerprint: Option<String>) -> LobbyEntry {
        self.entry_of(self.guest_id(), "guest", maybe_fingerprint)
      }

      /// The guest's entry as a hostile server lists it: as a member.
      fn relabelled_entry(&self, maybe_fingerprint: Option<String>) -> LobbyEntry {
        self.entry_of(self.guest_id(), "member", maybe_fingerprint)
      }

      /// A member's knock, without a reported key.
      fn member_entry(&self, member: &Peer) -> LobbyEntry {
        self.entry_of(member.client.user_id(), "member", None)
      }

      fn entry_of(&self, user: UserId, kind: &str, maybe_fingerprint: Option<String>) -> LobbyEntry {
        serde_json::from_value(serde_json::json!({
          "user": {"id": user.to_string(), "display_name": GUEST_NAME, "kind": kind},
          "requested_at": NOW_MS,
          "is_by_link": true,
          "has_device": maybe_fingerprint.is_some(),
          "knock_fingerprint": maybe_fingerprint,
        }))
        .unwrap()
      }

      /// The raw invitee IDs of the newest admitters on the server, checked against Alice's key.
      fn signed_invitees(&self) -> Vec<u64> {
        self
          .signed_statement()
          .maybe_invitees()
          .unwrap()
          .iter()
          .map(|user| user.get())
          .collect()
      }

      /// The newest admitters on the server, checked against Alice's key.
      fn signed_statement(&self) -> VerifiedMeetingAdmitters {
        let bytes = self.server.meeting_admitters(self.chat).unwrap();
        let organizer: teamcraft_crypto::identity::IdentityFingerprint = self.fingerprint.parse().unwrap();
        SignedMeetingAdmitters::from_bytes(&bytes)
          .unwrap()
          .verify(&AdmittersExpectation {
            organizer: &organizer,
            maybe_meeting_id: None,
            conversation_id: SignedChatId::new(self.chat.to_string().parse().unwrap()),
            now_ms: 0,
            maybe_seen_sequence: None,
          })
          .unwrap()
      }
    }
  }
}

/// In a meeting chat, a member is who the owners' signed roster vouches for, or a verified host;
/// everybody else is a guest on every member's device, whatever the server calls them (#1926).
mod unvouched {
  use teamcraft_core::client::{HostsChange, is_meeting_guest};
  use teamcraft_core::store::{LocalStore, Table};

  use super::*;

  #[tokio::test]
  async fn a_guest_the_server_calls_a_member_is_marked_a_guest_on_a_device_that_didnt_admit_them() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    rig.publish_admitters().await;
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;
    rig.member_lets_the_guest_in(&mut bob).await.unwrap();
    settle(&mut [&mut rig.alice, &mut bob, &mut rig.guest]).await;
    rig.alice.client.full_sync().await.unwrap();
    assert_eq!(rig.call_devices().await, 3, "the guest is in Alice's group");

    // The server calls the guest a member; Alice's device didn't let them in.
    rig.server.show_as_member(rig.guest_id());
    rig.alice.client.full_sync().await.unwrap();

    assert!(rig.is_guest_on_alices_device(rig.guest_id()));
    assert!(!rig.is_guest_on_alices_device(bob.client.user_id()));
    assert!(!rig.is_guest_on_alices_device(rig.alice.client.user_id()));
  }

  /// Every role against the roster: the owner, an admin, a co-host by the verified host list, an
  /// admitter the organizer signed, and plain members the roster doesn't vouch for, with the server
  /// calling everybody a member.
  #[tokio::test]
  async fn every_role_is_judged_by_the_roster_and_the_verified_lists() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    let mut carol = rig.member("Carol").await;
    rig.join_group(&mut carol).await;
    rig.name_co_host(&bob).await.unwrap();
    rig.publish_admitters().await;

    let (alice, bob, carol) = (
      rig.alice.client.user_id(),
      bob.client.user_id(),
      carol.client.user_id(),
    );
    assert!(!rig.is_guest_on_alices_device(alice), "the owner");
    assert!(!rig.is_guest_on_alices_device(bob), "an admin and co-host");
    assert!(
      rig.is_guest_on_alices_device(carol),
      "a member the roster doesn't vouch for"
    );

    rig.vouch_for(carol).await;
    assert!(!rig.is_guest_on_alices_device(carol), "once the roster vouches");
  }

  #[tokio::test]
  async fn a_member_the_roster_doesnt_vouch_for_leaves_others_devices_to_the_members() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    let mut carol = rig.member("Carol").await;
    rig.join_group(&mut carol).await;
    carol.client.full_sync().await.unwrap();

    let _laptop = common::link_device(&mut rig.alice).await;
    let added_by_carol = carol.client.add_missing_devices(rig.chat).await.unwrap();
    let added_by_alice = rig.alice.client.add_missing_devices(rig.chat).await.unwrap();
    rig
      .alice
      .client
      .send_text(rig.chat, None, "with the laptop in")
      .await
      .unwrap();
    settle(&mut [&mut rig.alice, &mut bob, &mut carol]).await;
    carol.client.full_sync().await.unwrap();

    // Her commit would touch Alice's devices, which the members refuse from a guest: left to them.
    assert_eq!((added_by_carol, added_by_alice), (0, 1));
    assert_eq!(carol.texts(rig.chat), vec!["with the laptop in"]);
  }

  #[tokio::test]
  async fn the_organizer_names_no_host_the_roster_doesnt_vouch_for() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    let mut carol = rig.member("Carol").await;
    rig.join_group(&mut carol).await;

    let refused = rig.name_co_host(&carol).await.unwrap_err();
    assert!(
      matches!(refused, CoreError::HostNotVouched(user) if user == carol.client.user_id()),
      "{refused}"
    );
    assert!(rig.server.meeting_hosts(rig.chat).is_empty());

    rig.server.show_as_member(rig.guest_id());
    let refused = rig
      .alice
      .client
      .change_meeting_hosts(&HostsChange {
        meeting: rig.meeting,
        conversation: rig.chat,
        co_hosts: Vec::new(),
        maybe_new_organizer: Some(rig.guest_id()),
      })
      .await
      .unwrap_err();
    assert!(matches!(refused, CoreError::HostNotVouched(_)), "{refused}");

    rig.vouch_for(carol.client.user_id()).await;
    rig.name_co_host(&carol).await.unwrap();
  }

  /// The case #1926 exists for: somebody the server calls a member, whom the signed roster
  /// doesn't vouch for, commits a change to somebody else from an app that doesn't apply the rule
  /// (modified, or one that never read the roster). The members' devices refuse it, so the change
  /// doesn't reach them: before #1926 they took it, as the server's word made Carol a member.
  #[tokio::test]
  async fn somebody_only_the_server_calls_a_member_changes_nobody_else() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    let mut carol = rig.member("Carol").await;
    rig.join_group(&mut carol).await;
    settle(&mut [&mut rig.alice, &mut bob, &mut carol]).await;
    bob.client.full_sync().await.unwrap();
    let before = bob.client.verified_call_devices(rig.chat).await.unwrap().len();
    assert_eq!(before, 3);

    // Carol's app forgets the roster and what it verified of the meeting, and commits Alice's new
    // laptop into the group.
    carol.store.delete(Table::Workspace, "state").unwrap();
    for key in [
      format!("meeting-hosts/{}", rig.chat),
      format!("meeting-admitters/{}", rig.chat),
      format!("meeting-pinned-founder/{}", rig.chat),
    ] {
      carol.store.delete(Table::SyncState, &key).unwrap();
    }
    let _laptop = common::link_device(&mut rig.alice).await;
    let added_by_carol = carol.client.add_missing_devices(rig.chat).await.unwrap();
    assert_eq!(added_by_carol, 1, "the modified app committed the change");
    settle(&mut [&mut bob]).await;
    bob.client.full_sync().await.unwrap();

    let carol_id = carol.client.user_id();
    assert!(is_meeting_guest(
      &bob.store,
      bob.client.user_id(),
      rig.chat,
      carol_id,
      NOW_MS
    ));
    assert_eq!(
      bob.client.verified_call_devices(rig.chat).await.unwrap().len(),
      before,
      "Bob's device refused Carol's commit"
    );
  }

  /// A hostile server names the guest the organizer of the chat and calls them a member: no host
  /// list or roster says so, so they stay a guest.
  #[tokio::test]
  async fn a_guest_the_server_names_the_organizer_is_still_a_guest() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;
    rig.organizer_lets_the_guest_in(ACCESS_ENDS_MS).await.unwrap();
    settle(&mut [&mut rig.alice, &mut bob, &mut rig.guest]).await;

    rig.server.show_as_member(rig.guest_id());
    rig.server.set_organizer_of_chat(rig.chat, rig.guest_id());
    bob.client.full_sync().await.unwrap();

    assert!(is_meeting_guest(
      &bob.store,
      bob.client.user_id(),
      rig.chat,
      rig.guest_id(),
      NOW_MS
    ));
    assert!(!is_meeting_guest(
      &bob.store,
      bob.client.user_id(),
      rig.chat,
      rig.alice.client.user_id(),
      NOW_MS
    ));
  }

  /// A hostile server says the meeting chat is a channel: a device that verified the organizer's
  /// admitters for it keeps judging it as a meeting chat.
  #[tokio::test]
  async fn a_meeting_chat_the_server_calls_a_channel_keeps_the_rule() {
    let mut rig = rig().await;
    let mut bob = rig.member("Bob").await;
    rig.let_into_group(&mut bob).await;
    let mut carol = rig.member("Carol").await;
    rig.join_group(&mut carol).await;
    rig.publish_admitters().await;
    // Bob's device verifies the admitters when it lets somebody in.
    rig.guest_knows_the_link();
    rig.server_admits_the_guest().await;
    rig.member_lets_the_guest_in(&mut bob).await.unwrap();
    let carol_id = carol.client.user_id();
    assert!(is_meeting_guest(
      &bob.store,
      bob.client.user_id(),
      rig.chat,
      carol_id,
      NOW_MS
    ));

    rig
      .server
      .relabel_conversation(rig.chat, teamcraft_proto::ConversationKind::Channel);
    bob.client.full_sync().await.unwrap();

    assert!(is_meeting_guest(
      &bob.store,
      bob.client.user_id(),
      rig.chat,
      carol_id,
      NOW_MS
    ));
  }

  /// No verified roster and nothing verified that names a host: every device applies the rule of
  /// before #1926 alike, so the laptop goes in once and the group doesn't split over who judges a
  /// plain member's commit how.
  #[tokio::test]
  async fn without_a_roster_the_devices_judge_alike() {
    let mut rig = rig().await;
    let mut carol = rig.member("Carol").await;
    rig.join_group(&mut carol).await;
    assert!(rig.alice.client.workspace().unwrap().roster.members.is_empty());

    let _laptop = common::link_device(&mut rig.alice).await;
    let added_by_carol = carol.client.add_missing_devices(rig.chat).await.unwrap();
    settle(&mut [&mut rig.alice, &mut carol]).await;
    rig.alice.client.full_sync().await.unwrap();
    let added_by_alice = rig.alice.client.add_missing_devices(rig.chat).await.unwrap();
    settle(&mut [&mut rig.alice, &mut carol]).await;
    carol.client.full_sync().await.unwrap();

    assert_eq!(added_by_carol + added_by_alice, 1, "the laptop went in once");
    assert_eq!(rig.call_devices().await, 3);
    assert_eq!(
      carol.client.verified_call_devices(rig.chat).await.unwrap().len(),
      3
    );
  }

  impl Rig {
    fn is_guest_on_alices_device(&self, user: UserId) -> bool {
      is_meeting_guest(
        &self.alice.store,
        self.alice.client.user_id(),
        self.chat,
        user,
        self.clock.now_ms(),
      )
    }

    async fn name_co_host(&mut self, co_host: &Peer) -> Result<(), CoreError> {
      self
        .alice
        .client
        .change_meeting_hosts(&HostsChange {
          meeting: self.meeting,
          conversation: self.chat,
          co_hosts: vec![co_host.client.user_id()],
          maybe_new_organizer: None,
        })
        .await
    }
  }
}

impl Rig {
  fn guest_id(&self) -> UserId {
    self.guest.client.user_id()
  }

  /// The guest read the organizer's fingerprint from the link.
  fn guest_knows_the_link(&self) {
    self
      .guest
      .client
      .set_guest_organizer_anchor(self.chat, self.meeting, &self.fingerprint)
      .unwrap();
  }

  /// A member's device lets the guest's device into the group.
  async fn member_lets_the_guest_in(&self, member: &mut Peer) -> Result<(), CoreError> {
    member
      .client
      .let_guest_into_meeting_chat(
        self.chat,
        self.guest_id(),
        &self.guest.client.own_fingerprint(),
        ACCESS_ENDS_MS,
      )
      .await
  }

  /// Alice's device lets a member into the meeting chat's group, and the member's device joins.
  /// The member is Alice's colleague: on the roster Alice signs, so her device vouches for them
  /// as a member (an admitter, an invitee it carries over, #1873).
  async fn let_into_group(&mut self, member: &mut Peer) {
    self.vouch_for(member.client.user_id()).await;
    self.join_group(member).await;
  }

  /// [`Self::let_into_group`] for a member Alice's roster doesn't name.
  async fn join_group(&mut self, member: &mut Peer) {
    self
      .alice
      .client
      .let_into_meeting_chat(self.chat, member.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut self.alice, member]).await;
    member.client.full_sync().await.unwrap();
    assert!(member.client.has_group(self.chat).unwrap());
  }

  /// Alice, the first owner, puts `user` on the roster she signs (as an admin: the roster's way of
  /// naming somebody in these tests; a plain member is vouched for by a noted provider account).
  async fn vouch_for(&mut self, user: UserId) {
    let workspace = self.alice.client.workspace().unwrap();
    let mut roles: Vec<(UserId, RosterRole)> = workspace
      .roster
      .members
      .iter()
      .map(|member| (member.user_id, member.role.clone()))
      .collect();
    if roles.is_empty() {
      roles.push((self.alice.client.user_id(), RosterRole::Owner));
    }
    if roles.iter().any(|(listed, _)| *listed == user) {
      return;
    }
    roles.push((user, RosterRole::Admin));
    self.alice.client.publish_roster(&roles).await.unwrap();
  }

  /// Alice's device signs and publishes who may let guests in, as its group stands.
  async fn publish_admitters(&mut self) -> bool {
    self
      .alice
      .client
      .sync_meeting_admitters(self.meeting, self.chat, ACCESS_ENDS_MS)
      .await
      .unwrap()
  }

  /// The server lets the guest into the chat (a host's "admit"), without any encryption group.
  async fn server_admits_the_guest(&self) {
    self.add_to_chat(self.guest_id()).await;
  }

  /// Alice's device, the organizer's, lets the guest's device into the group.
  async fn organizer_lets_the_guest_in(&mut self, access_ends_at_ms: i64) -> Result<(), CoreError> {
    self
      .alice
      .client
      .let_guest_into_meeting_chat(
        self.chat,
        self.guest_id(),
        &self.guest.client.own_fingerprint(),
        access_ends_at_ms,
      )
      .await
  }

  /// A member of the meeting chat on the server, who isn't the organizer.
  async fn member(&self, name: &str) -> Peer {
    let peer = Peer::enroll(&self.server, name).await;
    self.add_to_chat(peer.client.user_id()).await;
    peer
  }

  async fn add_to_chat(&self, user: UserId) {
    self
      .alice
      .api
      .add_member(
        self.chat,
        &AddConversationMemberRequest {
          user_id: user,
          maybe_role: None,
        },
      )
      .await
      .unwrap();
  }

  async fn call_devices(&mut self) -> usize {
    self
      .alice
      .client
      .verified_call_devices(self.chat)
      .await
      .unwrap()
      .len()
  }
}

async fn rig() -> Rig {
  let server = FakeServer::new();
  let clock = Arc::new(ManualClock::new(NOW_MS));
  let mut alice = Peer::enroll_on_clock(
    server.add_user("Alice"),
    "Alice",
    common::settings(),
    Box::new(clock.clone()),
  )
  .await;
  let guest_api = server.add_guest(GUEST_NAME);
  let store = Arc::new(MemoryStore::new());
  let guest_clock = Arc::new(ManualClock::new(NOW_MS));
  let mut client = PendingEnrollment::complete_as_guest(
    guest_api.clone(),
    store.clone(),
    Box::new(guest_clock.clone()),
    common::settings(),
    "Browser".into(),
    Argon2Settings {
      memory_kib: 64,
      iterations: 1,
      parallelism: 1,
    },
  )
  .await
  .unwrap();
  let (gateway, _) = client.connect_gateway().await.unwrap();
  let guest = Peer {
    name: GUEST_NAME.into(),
    api: guest_api,
    store,
    client,
    gateway,
  };
  let chat = server.create_meeting_chat(alice.client.user_id(), &[]);
  alice.client.set_up_meeting_chat(chat, &[]).await.unwrap();
  let meeting: MeetingId = "7".parse().unwrap();
  alice.client.prepare_guest_link(chat, meeting).await.unwrap();
  let fingerprint = guest_link_fragment(&alice.store, meeting)
    .unwrap()
    .strip_prefix(&format!("{VERIFIER_KEY}="))
    .unwrap()
    .to_owned();
  Rig {
    server,
    alice,
    guest,
    chat,
    meeting,
    fingerprint,
    clock,
    guest_clock,
  }
}

/// How many meeting changes `peer`'s device noted (the apps read the meetings again on each).
fn meetings_mark(peer: &Peer) -> u64 {
  teamcraft_core::read_state::marks(&peer.store).unwrap().meetings
}
