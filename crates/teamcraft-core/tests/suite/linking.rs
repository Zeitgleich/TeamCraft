//! Linking a new device to an existing one over the relay (e2ee.md §5), through the fake server.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::{Peer, clock, linked_options, settings, settle};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::{LinkAnnouncement, NewDeviceLink};
use teamcraft_core::store::MemoryStore;
use teamcraft_core::{CoreError, LinkOffer, PendingEnrollment};
use teamcraft_proto::DeviceLinkPlatform;

#[tokio::test]
async fn new_laptop_is_linked_by_scanning_its_code() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let channel = alice
    .client
    .create_channel(alice.space().await, "linked")
    .await
    .unwrap();
  alice
    .client
    .add_member(channel, bob.client.user_id())
    .await
    .unwrap();
  alice
    .client
    .send_text(channel, None, "from before the laptop")
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob]).await;

  // The laptop shows the code; the phone scans it. Both connect to the relay at the same time.
  let laptop_api = alice.api.clone();
  let offer = LinkOffer::generate();
  let code = offer.to_code();
  let (laptop_side, phone_side) = tokio::join!(
    NewDeviceLink::connect(&laptop_api, &offer),
    alice.client.start_link_approval(&code)
  );
  let (laptop_side, phone_side) = (laptop_side.unwrap(), phone_side.unwrap());
  assert_eq!(laptop_side.short_code(), phone_side.short_code());

  // The user confirmed the codes on the phone; the phone reports success once the laptop confirmed.
  let new_store = Arc::new(MemoryStore::new());
  let (approved, received) = tokio::join!(
    alice.client.complete_link_approval(phone_side),
    laptop_side.receive_secrets(&new_store, "Test device")
  );
  approved.unwrap();
  let secrets = received.unwrap();
  let link_options = linked_options(secrets);
  let mut laptop = PendingEnrollment::new()
    .complete(laptop_api, new_store, clock(), settings(), link_options)
    .await
    .unwrap();
  assert_eq!(laptop.identity_fingerprint(), alice.client.identity_fingerprint());

  alice.client.add_missing_devices(channel).await.unwrap();
  laptop.sync_welcomes().await.unwrap();
  laptop.load_older_messages(channel).await.unwrap();
  assert!(laptop.has_group(channel).unwrap());
  assert_eq!(laptop.undecrypted_count().unwrap(), 0);
}

#[tokio::test]
async fn linked_device_refuses_to_create_an_identity() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let laptop_api = alice.api.clone();
  let offer = LinkOffer::generate();
  let code = offer.to_code();
  let (laptop_side, phone_side) = tokio::join!(
    NewDeviceLink::connect(&laptop_api, &offer),
    alice.client.start_link_approval(&code)
  );
  let new_store = Arc::new(MemoryStore::new());
  let (approved, received) = tokio::join!(
    alice.client.complete_link_approval(phone_side.unwrap()),
    laptop_side.unwrap().receive_secrets(&new_store, "Test device")
  );
  approved.unwrap();
  let secrets = received.unwrap();

  // The server claims the account has no identity: a new one wrapped with a passphrase the
  // server could guess must not be created (security review B1).
  server.forget_identity_key(alice.client.user_id());
  let result = PendingEnrollment::new()
    .complete(
      laptop_api,
      new_store,
      clock(),
      settings(),
      linked_options(secrets),
    )
    .await;
  assert!(matches!(result, Err(CoreError::IdentityMissing)));
}

#[tokio::test]
async fn someone_else_cannot_take_over_the_relay() {
  let server = FakeServer::new();
  let alice = Peer::enroll(&server, "Alice").await;
  let mallory = Peer::enroll(&server, "Mallory").await;
  let offer = LinkOffer::generate();
  let code = offer.to_code();
  // Alice's new device waits on the relay; Mallory got hold of the code. The relay only joins two
  // devices of one user, so Mallory is turned away and the laptop never gets a handshake.
  let laptop_api = alice.api.clone();
  let waiting = tokio::time::timeout(
    Duration::from_millis(200),
    NewDeviceLink::connect(&laptop_api, &offer),
  );
  let (laptop_side, mallory_side) = tokio::join!(waiting, mallory.client.start_link_approval(&code));
  assert!(mallory_side.is_err());
  assert!(laptop_side.is_err(), "no handshake without the right peer");
}

/// Issue #2445: the frame with the keys gets lost on the way. The existing device hears nothing
/// back, sends the same sealed frame again, and both devices finish as if nothing happened.
#[tokio::test(start_paused = true)]
async fn a_lost_transfer_frame_is_sent_again_and_the_link_succeeds() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let laptop_api = alice.api.clone();
  let offer = LinkOffer::generate();
  let code = offer.to_code();
  let (laptop_side, phone_side) = tokio::join!(
    NewDeviceLink::connect(&laptop_api, &offer),
    alice.client.start_link_approval(&code)
  );
  server.lose_relay_frames(1);
  let new_store = Arc::new(MemoryStore::new());
  let started = tokio::time::Instant::now();
  let (approved, received) = tokio::join!(
    alice.client.complete_link_approval(phone_side.unwrap()),
    laptop_side.unwrap().receive_secrets(&new_store, "Test device")
  );
  approved.unwrap();
  let secrets = received.unwrap();
  assert_eq!(
    started.elapsed(),
    Duration::from_secs(20),
    "one resend after 20 s of silence"
  );
  let laptop = PendingEnrollment::new()
    .complete(
      laptop_api,
      new_store,
      clock(),
      settings(),
      linked_options(secrets),
    )
    .await
    .unwrap();
  assert_eq!(laptop.identity_fingerprint(), alice.client.identity_fingerprint());
}

/// Every copy of the keys gets lost: the existing device gives up after a minute and says so, and
/// the new device learns that the keys are not coming, instead of waiting for ever.
#[tokio::test(start_paused = true)]
async fn a_transfer_lost_every_time_fails_on_both_devices() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let laptop_api = alice.api.clone();
  let offer = LinkOffer::generate();
  let code = offer.to_code();
  let (laptop_side, phone_side) = tokio::join!(
    NewDeviceLink::connect(&laptop_api, &offer),
    alice.client.start_link_approval(&code)
  );
  server.lose_relay_frames(3);
  let new_store = Arc::new(MemoryStore::new());
  let started = tokio::time::Instant::now();
  let (approved, received) = tokio::join!(
    // The existing device leaves the relay with its failure, which the new device hears.
    alice.client.complete_link_approval(phone_side.unwrap()),
    laptop_side.unwrap().receive_secrets(&new_store, "Test device")
  );
  assert!(
    matches!(approved, Err(CoreError::LinkNotConfirmed)),
    "{approved:?}"
  );
  assert_eq!(started.elapsed(), Duration::from_secs(60));
  assert!(
    matches!(received, Err(CoreError::LinkNotConfirmed)),
    "{received:?}"
  );
  assert!(
    !teamcraft_core::records::has_pending_link(&*new_store).unwrap(),
    "nothing half-received is kept"
  );
}

/// Issue #415: the wait for the new device's receipt holds the relay, not the client. The apps run it
/// on a task of their own ([`LinkReceipt::detach`]); these tests run it the same way, on a local
/// set, while the "loop" goes on with the client. Time is tokio's paused clock: a minute of silence
/// passes only when nothing else is left to do.
mod receipt_beside_the_loop {
  use teamcraft_core::api::fake::FakeRendezvous;
  use teamcraft_core::client::LinkReceipt;
  use tokio::task::LocalSet;
  use tokio::time::Instant;

  use super::*;

  #[tokio::test(start_paused = true)]
  async fn the_client_keeps_working_while_the_receipt_is_awaited() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let channel = alice
      .client
      .create_channel(alice.space().await, "general")
      .await
      .unwrap();
    let (laptop_side, receipt) = keys_sent(&mut alice).await;
    let (waiting, _cancel) = receipt.detach();
    LocalSet::new()
      .run_until(async move {
        let started = Instant::now();
        let outcome = tokio::task::spawn_local(waiting);
        tokio::task::yield_now().await;
        // The loop goes on with the client while the new device has not answered yet.
        alice.client.send_text(channel, None, "meanwhile").await.unwrap();
        settle(&mut [&mut alice]).await;
        assert_eq!(alice.texts(channel), ["meanwhile"]);
        assert!(!outcome.is_finished(), "no receipt yet");

        // The new device opens the keys and confirms; the wait ends with success at once.
        let new_store = Arc::new(MemoryStore::new());
        laptop_side.receive_secrets(&new_store, "Laptop").await.unwrap();
        outcome.await.unwrap().unwrap();
        assert_eq!(started.elapsed(), Duration::ZERO, "no timeout was involved");
      })
      .await;
  }

  #[tokio::test(start_paused = true)]
  async fn a_new_device_that_never_confirms_fails_after_a_minute_and_the_loop_goes_on() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let channel = alice
      .client
      .create_channel(alice.space().await, "general")
      .await
      .unwrap();
    // The new device keeps its side of the relay open but never reads the keys (it went to sleep).
    let (silent_laptop, receipt) = keys_sent(&mut alice).await;
    let (waiting, _cancel) = receipt.detach();
    LocalSet::new()
      .run_until(async move {
        let started = Instant::now();
        let outcome = tokio::task::spawn_local(waiting);
        tokio::task::yield_now().await;
        alice.client.send_text(channel, None, "meanwhile").await.unwrap();
        assert!(!outcome.is_finished());

        let result = outcome.await.unwrap();
        assert!(matches!(result, Err(CoreError::LinkNotConfirmed)), "{result:?}");
        assert_eq!(started.elapsed(), Duration::from_secs(60));
        // The client is still usable after the failure.
        alice.client.send_text(channel, None, "after").await.unwrap();
        drop(silent_laptop);
      })
      .await;
  }

  #[tokio::test(start_paused = true)]
  async fn cancelling_ends_the_wait_at_once() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let (laptop_side, receipt) = keys_sent(&mut alice).await;
    let (waiting, cancel) = receipt.detach();
    LocalSet::new()
      .run_until(async move {
        let started = Instant::now();
        let outcome = tokio::task::spawn_local(waiting);
        tokio::task::yield_now().await;

        // The user closed the dialog.
        cancel.cancel();

        let result = outcome.await.unwrap();
        assert!(matches!(result, Err(CoreError::LinkCancelled)), "{result:?}");
        assert_eq!(started.elapsed(), Duration::ZERO, "no minute of waiting");
        drop(laptop_side);
      })
      .await;
  }

  #[tokio::test(start_paused = true)]
  async fn dropping_the_handle_cancels_too() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let (laptop_side, receipt) = keys_sent(&mut alice).await;
    let (waiting, cancel) = receipt.detach();
    // The app stopped: its handle went with it.
    drop(cancel);
    assert!(matches!(waiting.await, Err(CoreError::LinkCancelled)));
    drop(laptop_side);
  }

  /// The handshake of a new laptop of `owner`, and the keys sent after the user confirmed the code.
  async fn keys_sent(owner: &mut Peer) -> (NewDeviceLink<FakeRendezvous>, LinkReceipt<FakeRendezvous>) {
    let api = owner.api.clone();
    let offer = LinkOffer::generate();
    let code = offer.to_code();
    let (laptop_side, approval) = tokio::join!(
      NewDeviceLink::connect(&api, &offer),
      owner.client.start_link_approval(&code)
    );
    let receipt = owner.client.send_link_transfer(approval.unwrap()).await.unwrap();
    (laptop_side.unwrap(), receipt)
  }
}

mod announced {
  use super::*;

  /// The new device waits in the relay and the user asked for the prompt on the other devices.
  async fn connect_and_announce(
    api: &teamcraft_core::api::fake::FakeServerApi,
    offer: &LinkOffer,
    announcement: &LinkAnnouncement,
  ) -> Result<NewDeviceLink<teamcraft_core::api::fake::FakeRendezvous>, CoreError> {
    let (link, announced) = tokio::join!(
      NewDeviceLink::connect(api, offer),
      offer.announce(api, announcement)
    );
    announced.unwrap();
    link
  }

  #[tokio::test]
  async fn a_scanned_code_alone_never_reaches_the_server_as_a_request() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let laptop_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let code = offer.to_code();
    let (laptop_side, phone_side) = tokio::join!(
      NewDeviceLink::connect(&laptop_api, &offer),
      alice.client.start_link_approval(&code)
    );
    assert_eq!(
      laptop_side.unwrap().short_code(),
      phone_side.unwrap().short_code()
    );
    settle(&mut [&mut alice]).await;
    assert!(alice.client.link_requests().is_empty());
    assert!(server.link_requests_held() == 0);
  }

  #[tokio::test]
  async fn a_failed_join_keeps_the_request_listed() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let laptop_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let announcement = tablet();
    let waiting = tokio::time::timeout(
      Duration::from_millis(200),
      connect_and_announce(&laptop_api, &offer, &announcement),
    );
    let (_, id) = tokio::join!(waiting, async {
      settle(&mut [&mut alice]).await;
      server.set_offline(alice.client.user_id(), true);
      let id = alice.client.link_requests()[0].id.clone();
      assert!(alice.client.review_link_request(&id).await.is_err());
      server.set_offline(alice.client.user_id(), false);
      id
    });
    assert_eq!(alice.client.link_requests()[0].id, id, "the user may try again");
  }

  fn tablet() -> LinkAnnouncement {
    LinkAnnouncement {
      device_name: "Tablet".into(),
      platform: DeviceLinkPlatform::Android,
    }
  }

  #[tokio::test]
  async fn a_new_device_shows_up_on_the_existing_one_which_links_it_without_scanning() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let laptop_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let announcement = tablet();

    let (laptop_side, approval) =
      tokio::join!(connect_and_announce(&laptop_api, &offer, &announcement), async {
        settle(&mut [&mut alice]).await;
        let requests = alice.client.link_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].device_name, "Tablet");
        assert_eq!(requests[0].platform, DeviceLinkPlatform::Android);
        assert!(requests[0].seconds_left > 0);
        let approval = alice.client.review_link_request(&requests[0].id).await.unwrap();
        // Taken up: the prompt is gone, and a second review of it is refused.
        assert!(alice.client.link_requests().is_empty());
        assert!(matches!(
          alice.client.review_link_request(&requests[0].id).await,
          Err(CoreError::LinkRequestGone)
        ));
        approval
      });
    let laptop_side = laptop_side.unwrap();
    assert_eq!(laptop_side.short_code(), approval.short_code());

    let new_store = Arc::new(MemoryStore::new());
    let (approved, received) = tokio::join!(
      alice.client.complete_link_approval(approval),
      laptop_side.receive_secrets(&new_store, "Tablet")
    );
    approved.unwrap();
    assert!(received.is_ok());
  }

  #[tokio::test]
  async fn a_denied_request_stops_the_new_device_and_clears_the_prompt() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let laptop_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let announcement = tablet();

    let (laptop_side, rejected) =
      tokio::join!(connect_and_announce(&laptop_api, &offer, &announcement), async {
        settle(&mut [&mut alice]).await;
        let id = alice.client.link_requests()[0].id.clone();
        alice.client.reject_link_request(&id).await
      });
    rejected.unwrap();
    assert!(matches!(laptop_side, Err(CoreError::LinkDenied)));
    assert!(alice.client.link_requests().is_empty());
    // Nothing is left to read after a reconnect either.
    settle(&mut [&mut alice]).await;
    assert!(alice.client.link_requests().is_empty());
  }

  #[tokio::test]
  async fn a_request_the_new_device_gave_up_disappears() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let laptop_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let announcement = tablet();

    let waiting = tokio::time::timeout(
      Duration::from_millis(200),
      connect_and_announce(&laptop_api, &offer, &announcement),
    );
    let (waited, seen) = tokio::join!(waiting, async {
      settle(&mut [&mut alice]).await;
      alice.client.link_requests().len()
    });
    assert!(waited.is_err(), "nobody answered the handshake");
    assert_eq!(seen, 1);
    settle(&mut [&mut alice]).await;
    assert!(alice.client.link_requests().is_empty());
  }

  /// Denying a request the server no longer holds fails with a reason the user can read, and the
  /// request leaves the list (it would otherwise stay until the next connect).
  #[tokio::test]
  async fn denying_a_request_that_is_gone_says_so_and_drops_it() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let laptop_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let announcement = tablet();

    let waiting = tokio::time::timeout(
      Duration::from_millis(200),
      connect_and_announce(&laptop_api, &offer, &announcement),
    );
    let (_, id) = tokio::join!(waiting, async {
      settle(&mut [&mut alice]).await;
      alice.client.link_requests()[0].id.clone()
    });
    // The new device gave up; this device has not heard of it yet.

    assert!(matches!(
      alice.client.reject_link_request(&id).await,
      Err(CoreError::LinkRequestGone)
    ));
    assert!(alice.client.link_requests().is_empty());
  }

  #[tokio::test]
  async fn only_the_users_own_devices_see_the_request() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut mallory = Peer::enroll(&server, "Mallory").await;
    let laptop_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let announcement = tablet();

    let waiting = tokio::time::timeout(
      Duration::from_millis(200),
      connect_and_announce(&laptop_api, &offer, &announcement),
    );
    let (_, (alices, mallorys)) = tokio::join!(waiting, async {
      settle(&mut [&mut alice, &mut mallory]).await;
      (
        alice.client.link_requests().len(),
        mallory.client.link_requests().len(),
      )
    });
    assert_eq!((alices, mallorys), (1, 0));
    // Another user's request is unknown to Mallory, as if it never existed.
    assert!(matches!(
      mallory.client.reject_link_request(&offer_id(&offer)).await,
      Err(CoreError::LinkRequestGone)
    ));
  }

  fn offer_id(offer: &LinkOffer) -> String {
    offer.to_code().split(':').nth(1).unwrap().to_string()
  }
}

mod failures_are_visible {
  use teamcraft_core::api::{RendezvousConnection, ServerApi};
  use teamcraft_proto::RendezvousClientMessage;

  use super::*;

  #[tokio::test]
  async fn scanning_a_code_nobody_waits_for_fails_at_once() {
    // Issue #645: the new device's code expired (or it went to sleep) before the phone scanned it.
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let code = LinkOffer::generate().to_code();

    let result = alice.client.start_link_approval(&code).await;

    assert!(
      matches!(result, Err(CoreError::LinkPeerGone)),
      "{:?}",
      result.err()
    );
  }

  #[tokio::test]
  async fn foreign_and_other_version_codes_say_what_is_wrong() {
    for foreign in ["", "https://example.com/menu", "tclink2:short:key"] {
      assert!(
        matches!(LinkOffer::parse(foreign), Err(CoreError::LinkCodeInvalid)),
        "{foreign}"
      );
    }
    let ours = LinkOffer::generate().to_code();
    let newer = ours.replacen("tclink2:", "tclink9:", 1);
    assert!(matches!(
      LinkOffer::parse(&newer),
      Err(CoreError::LinkVersionMismatch { theirs: 9, .. })
    ));
  }

  #[tokio::test(start_paused = true)]
  async fn a_new_device_that_stops_answering_times_out() {
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let code = LinkOffer::generate().to_code();
    let rendezvous_id = code.split(':').nth(1).unwrap().to_owned();
    // The new device joined its relay and then went silent (asleep, offline).
    let mut silent = alice.api.connect_rendezvous().await.unwrap();
    silent
      .send_control(&RendezvousClientMessage::Join {
        maybe_dpop_proof: None,
        token: alice.api.gateway_token().await.unwrap(),
        rendezvous_id,
      })
      .await
      .unwrap();

    let result = alice.client.start_link_approval(&code).await;

    assert!(
      matches!(result, Err(CoreError::LinkTimedOut)),
      "{:?}",
      result.err()
    );
    drop(silent);
  }
}

/// Issue #998: the code goes on the screen that can't scan. A new phone scans the code a signed-in
/// computer shows for it (*Link a phone*); each kind of code is refused by the wrong side.
mod link_a_phone {
  use std::time::Duration;

  use teamcraft_core::LinkCodeKind;
  use teamcraft_core::api::fake::RELAY_TTL_SECS;
  use teamcraft_core::client::LinkWait;

  use super::*;

  #[tokio::test]
  async fn a_new_phone_scans_the_code_a_signed_in_computer_shows() {
    let server = FakeServer::new();
    let mut computer = Peer::enroll(&server, "Alice").await;
    let offer = LinkOffer::generate_for_new_phone();
    assert_eq!(offer.kind(), LinkCodeKind::ShownBySignedInDevice);
    let code = offer.to_code();
    assert!(code.starts_with("tcjoin2:"));
    // The computer waits in the relay first and knows how long its code is good for.
    let wait = LinkWait::join(&computer.api, &offer).await.unwrap();
    assert_eq!(wait.maybe_expires_in(), Some(Duration::from_secs(RELAY_TTL_SECS)));

    let phone_api = computer.api.clone();
    let (approval, phone_side) =
      tokio::join!(wait.approval(), NewDeviceLink::join_scanned(&phone_api, &code));
    let (approval, phone_side) = (approval.unwrap(), phone_side.unwrap());
    // The user types the code the phone shows into the computer; it matches only the real phone.
    assert_eq!(approval.short_code(), phone_side.short_code());

    let phone_store = Arc::new(MemoryStore::new());
    let (approved, received) = tokio::join!(
      computer.client.complete_link_approval(approval),
      phone_side.receive_secrets(&phone_store, "Phone")
    );
    approved.unwrap();
    let phone = PendingEnrollment::new()
      .complete(
        phone_api,
        phone_store,
        clock(),
        settings(),
        linked_options(received.unwrap()),
      )
      .await
      .unwrap();
    assert_eq!(
      phone.identity_fingerprint(),
      computer.client.identity_fingerprint()
    );
  }

  #[tokio::test]
  async fn a_signed_in_device_refuses_a_code_meant_for_the_new_phone() {
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let offer = LinkOffer::generate_for_new_phone();
    let _wait = LinkWait::join(&alice.api, &offer).await.unwrap();

    let result = alice.client.start_link_approval(&offer.to_code()).await;

    assert!(
      matches!(result, Err(CoreError::LinkCodeForNewDevice)),
      "{:?}",
      result.err()
    );
  }

  #[tokio::test]
  async fn a_new_phone_refuses_the_code_of_another_new_device() {
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let offer = LinkOffer::generate();
    let _wait = LinkWait::join(&alice.api, &offer).await.unwrap();

    let result = NewDeviceLink::join_scanned(&alice.api, &offer.to_code()).await;

    assert!(
      matches!(result, Err(CoreError::LinkCodeForSignedInDevice)),
      "{:?}",
      result.err()
    );
  }

  #[tokio::test]
  async fn the_wrong_kind_of_wait_is_refused_too() {
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let for_phone = LinkWait::join(&alice.api, &LinkOffer::generate_for_new_phone())
      .await
      .unwrap();
    assert!(matches!(
      for_phone.new_device(&alice.api).await,
      Err(CoreError::LinkCodeForNewDevice)
    ));
    let for_computer = LinkWait::join(&alice.api, &LinkOffer::generate()).await.unwrap();
    assert!(matches!(
      for_computer.approval().await,
      Err(CoreError::LinkCodeForSignedInDevice)
    ));
  }

  #[tokio::test]
  async fn a_phone_that_scans_a_code_nobody_shows_any_more_fails_at_once() {
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let code = LinkOffer::generate_for_new_phone().to_code();

    let result = NewDeviceLink::join_scanned(&alice.api, &code).await;

    assert!(
      matches!(result, Err(CoreError::LinkPeerGone)),
      "{:?}",
      result.err()
    );
  }

  #[tokio::test]
  async fn a_detached_wait_hands_over_the_approval_or_ends_when_stopped() {
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let offer = LinkOffer::generate_for_new_phone();
    let code = offer.to_code();
    let (waiting, _cancel) = LinkWait::join(&alice.api, &offer)
      .await
      .unwrap()
      .detach_approval();
    let (approval, phone_side) = tokio::join!(waiting, NewDeviceLink::join_scanned(&alice.api, &code));
    assert_eq!(approval.unwrap().short_code(), phone_side.unwrap().short_code());

    let (waiting, cancel) = LinkWait::join(&alice.api, &LinkOffer::generate_for_new_phone())
      .await
      .unwrap()
      .detach_approval();
    drop(cancel);
    assert!(matches!(waiting.await, Err(CoreError::LinkCancelled)));
  }

  #[tokio::test]
  async fn a_code_that_runs_out_tells_the_side_showing_it() {
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let for_phone = LinkWait::join(&alice.api, &LinkOffer::generate_for_new_phone())
      .await
      .unwrap();
    let for_computer = LinkWait::join(&alice.api, &LinkOffer::generate()).await.unwrap();

    server.expire_relays();

    // Both screens then offer a fresh code.
    assert!(matches!(
      for_phone.approval().await,
      Err(CoreError::LinkCodeExpired)
    ));
    assert!(matches!(
      for_computer.new_device(&alice.api).await,
      Err(CoreError::LinkCodeExpired)
    ));
  }
}

/// Issue #2783: a new app opens the web client's link page on the same phone, with its code in the
/// fragment. The browser reads it as a scanned code: the same relay, lifetime and one-time use.
mod approved_in_the_browser {
  use super::*;

  const ORIGIN: &str = "https://chat.example.com";

  /// What the browser reads from the address the app opened.
  fn code_on_the_page(offer: &LinkOffer) -> String {
    let url = offer.page_url(ORIGIN).unwrap();
    let (_, fragment) = url.split_once('#').unwrap();
    LinkOffer::from_page_fragment(fragment).unwrap().to_code()
  }

  #[tokio::test]
  async fn the_browser_links_the_app_with_the_code_from_the_page() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let app_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let code = code_on_the_page(&offer);

    let (app_side, browser_side) = tokio::join!(
      NewDeviceLink::connect(&app_api, &offer),
      alice.client.start_link_approval(&code)
    );
    let (app_side, browser_side) = (app_side.unwrap(), browser_side.unwrap());
    assert_eq!(app_side.short_code(), browser_side.short_code());

    let new_store = Arc::new(MemoryStore::new());
    let (approved, received) = tokio::join!(
      alice.client.complete_link_approval(browser_side),
      app_side.receive_secrets(&new_store, "Test phone")
    );
    approved.unwrap();
    received.unwrap();
  }

  #[tokio::test]
  async fn a_used_page_link_is_refused() {
    let server = FakeServer::new();
    let mut alice = Peer::enroll(&server, "Alice").await;
    let app_api = alice.api.clone();
    let offer = LinkOffer::generate();
    let code = code_on_the_page(&offer);
    let (app_side, browser_side) = tokio::join!(
      NewDeviceLink::connect(&app_api, &offer),
      alice.client.start_link_approval(&code)
    );
    let new_store = Arc::new(MemoryStore::new());
    let (approved, received) = tokio::join!(
      alice.client.complete_link_approval(browser_side.unwrap()),
      app_side.unwrap().receive_secrets(&new_store, "Test phone")
    );
    approved.unwrap();
    received.unwrap();

    // The page opened again from the browser's history, or a copy of the address: nobody waits.
    let again = alice.client.start_link_approval(&code).await;

    assert!(matches!(again, Err(CoreError::LinkPeerGone)), "{:?}", again.err());
  }

  #[tokio::test]
  async fn an_expired_page_link_is_refused() {
    let server = FakeServer::new();
    let alice = Peer::enroll(&server, "Alice").await;
    let offer = LinkOffer::generate();
    let code = code_on_the_page(&offer);
    let waiting = teamcraft_core::client::LinkWait::join(&alice.api, &offer)
      .await
      .unwrap();

    server.expire_relays();

    assert!(matches!(
      waiting.new_device(&alice.api).await,
      Err(CoreError::LinkCodeExpired)
    ));
    let late = alice.client.start_link_approval(&code).await;
    assert!(matches!(late, Err(CoreError::LinkPeerGone)), "{:?}", late.err());
  }
}
