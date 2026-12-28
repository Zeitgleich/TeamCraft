//! The device links of the desktop app and the web client ([`DeviceLinkHost`], e2ee.md §5): every
//! step of both sides, and what a cancel, an expiry, a second attempt and a restart do in between.
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use teamcraft_client_api::remote::{LinkStatus, PhoneLinkStatus};
use teamcraft_core::api::fake::{FakeServer, FakeServerApi};
use teamcraft_core::client::{MAX_APPROVAL_MISSES, NewDeviceLink};
use teamcraft_core::device_link_host::{DeviceLinkHost, link_requests, reject_link_request, resume_link};
use teamcraft_core::store::MemoryStore;
use teamcraft_core::{PendingEnrollment, records};
use teamcraft_proto::DeviceLinkPlatform;

use crate::common::{self, PASSPHRASE, Peer, TestClient, clock, options, settings};

const WRONG_CODE: &str = "the code did not match the one on the new device";
const ATTEMPT_ENDED: &str = "the code did not match; start again on the new device";
const NOTHING_TO_APPROVE: &str = "there is no device waiting for approval";

mod typed_code {
  use super::*;

  #[tokio::test]
  async fn the_right_code_hands_over_the_keys_and_the_new_device_enrolls() {
    let mut pair = Pair::handshaken().await;
    let code = pair.new_device.short_code();
    // Spaces between the digits don't matter.
    let spaced: String = code.chars().flat_map(|digit| [digit, ' ']).collect();

    let receipt = pair.confirm(&spaced).await.unwrap();
    let (confirmed, laptop) = tokio::join!(receipt, pair.new_device.enroll());

    confirmed.unwrap();
    assert_eq!(
      laptop.unwrap().identity_fingerprint(),
      pair.owner.client.identity_fingerprint()
    );
    assert_eq!(pair.new_device.host.status(), LinkStatus::Idle);
    assert_eq!(pair.confirm(&code).await.err().unwrap(), NOTHING_TO_APPROVE);
  }

  #[tokio::test]
  async fn a_wrong_code_keeps_the_keys_here_and_the_last_try_still_counts() {
    let mut pair = Pair::handshaken().await;
    let wrong = pair.wrong_code();
    for _ in 1..MAX_APPROVAL_MISSES {
      assert_eq!(pair.confirm(&wrong).await.err().unwrap(), WRONG_CODE);
      pair.assert_no_keys_arrived().await;
    }

    let code = pair.new_device.short_code();
    let receipt = pair.confirm(&code).await.unwrap();

    let (confirmed, laptop) = tokio::join!(receipt, pair.new_device.enroll());
    confirmed.unwrap();
    laptop.unwrap();
  }

  #[tokio::test]
  async fn one_wrong_code_too_many_ends_the_attempt_for_the_right_one_too() {
    let mut pair = Pair::handshaken().await;
    let wrong = pair.wrong_code();
    for _ in 1..MAX_APPROVAL_MISSES {
      pair.confirm(&wrong).await.err().unwrap();
    }

    assert_eq!(pair.confirm(&wrong).await.err().unwrap(), ATTEMPT_ENDED);

    let code = pair.new_device.short_code();
    assert_eq!(pair.confirm(&code).await.err().unwrap(), NOTHING_TO_APPROVE);
    // The relay closed with the attempt: the new device says so instead of waiting on.
    assert!(pair.new_device.enroll().await.is_err());
    pair.new_device.assert_no_keys_stored();
    assert!(matches!(pair.new_device.host.status(), LinkStatus::Failed { .. }));
  }

  #[test]
  fn an_attempt_has_three_tries() {
    assert_eq!(MAX_APPROVAL_MISSES, 3);
  }

  #[tokio::test]
  async fn an_empty_code_uses_up_a_try() {
    let mut pair = Pair::handshaken().await;
    for _ in 1..MAX_APPROVAL_MISSES {
      assert_eq!(pair.confirm("").await.err().unwrap(), WRONG_CODE);
    }
    assert_eq!(pair.confirm(" - ").await.err().unwrap(), ATTEMPT_ENDED);
  }

  #[tokio::test]
  async fn a_new_attempt_starts_with_every_try() {
    let mut pair = Pair::handshaken().await;
    let wrong = pair.wrong_code();
    for _ in 1..MAX_APPROVAL_MISSES {
      pair.confirm(&wrong).await.err().unwrap();
    }

    pair.new_device.start().unwrap();
    pair.handshake().await;

    let wrong = pair.wrong_code();
    for _ in 1..MAX_APPROVAL_MISSES {
      assert_eq!(pair.confirm(&wrong).await.err().unwrap(), WRONG_CODE);
    }
    assert_eq!(pair.confirm(&wrong).await.err().unwrap(), ATTEMPT_ENDED);
  }

  /// A scan that fails is no new attempt: the one waiting keeps its handshake and its used tries.
  #[tokio::test]
  async fn a_failed_scan_leaves_the_waiting_attempt_and_its_tries() {
    let mut pair = Pair::handshaken().await;
    let wrong = pair.wrong_code();
    pair.confirm(&wrong).await.err().unwrap();

    let failed = pair
      .host
      .approve_code(Some(&pair.owner.client), "not a link code")
      .await;

    assert!(failed.is_err());
    for _ in 2..MAX_APPROVAL_MISSES {
      assert_eq!(pair.confirm(&wrong).await.err().unwrap(), WRONG_CODE);
    }
    assert_eq!(pair.confirm(&wrong).await.err().unwrap(), ATTEMPT_ENDED);
  }

  #[tokio::test]
  async fn a_cancelled_attempt_cannot_be_continued() {
    let mut pair = Pair::handshaken().await;
    let code = pair.new_device.short_code();

    pair.host.cancel_approval();

    assert_eq!(pair.confirm(&code).await.err().unwrap(), NOTHING_TO_APPROVE);
    assert!(pair.new_device.enroll().await.is_err());
    pair.new_device.assert_no_keys_stored();
  }

  #[tokio::test]
  async fn a_cancel_after_the_keys_went_out_ends_the_wait_for_the_receipt() {
    let mut pair = Pair::handshaken().await;
    let code = pair.new_device.short_code();
    let receipt = pair.confirm(&code).await.unwrap();

    pair.host.cancel_approval();

    assert!(receipt.await.is_err());
  }

  #[tokio::test]
  async fn without_an_account_nothing_is_approved() {
    let mut pair = Pair::handshaken().await;
    let code = pair.new_device.short_code();

    // The device was signed out while the dialog was open.
    let refused = pair.host.confirm::<Arc<MemoryStore>>(None, &code).await;

    assert_eq!(refused.err().unwrap(), "this device is not set up yet");
    pair.new_device.assert_no_keys_stored();
    assert_eq!(pair.confirm(&code).await.err().unwrap(), NOTHING_TO_APPROVE);
  }
}

mod new_device {
  use super::*;

  #[tokio::test]
  async fn the_status_follows_the_link() {
    let server = FakeServer::new();
    let mut owner = Peer::enroll(&server, "Alice").await;
    let mut laptop = NewDevice::of(&owner);
    assert_eq!(laptop.host.status(), LinkStatus::Idle);
    laptop.start().unwrap();
    assert!(laptop.host.is_linking());
    let code = laptop.code();
    assert!(matches!(
      laptop.host.status(),
      LinkStatus::WaitingForScan {
        maybe_expires_at_ms: None,
        ..
      }
    ));

    // Joined: the server says how long the code lives, and the UI hears of it.
    laptop
      .drive_until(|status| {
        matches!(
          status,
          LinkStatus::WaitingForScan {
            maybe_expires_at_ms: Some(_),
            ..
          }
        )
      })
      .await;
    assert_eq!(laptop.changes.get(), 1);
    assert_eq!(laptop.code(), code);

    let mut host = DeviceLinkHost::new(Rc::new(|| {}));
    let (approved, ()) = tokio::join!(
      host.approve_code(Some(&owner.client), &code),
      laptop.drive_until(is_confirm)
    );
    approved.unwrap();
    assert_eq!(laptop.changes.get(), 2);
    assert_eq!(laptop.code(), code, "the same code stays on screen");

    let short_code = laptop.short_code();
    let receipt = host.confirm(Some(&mut owner.client), &short_code).await.unwrap();
    let (confirmed, enrolled) = tokio::join!(receipt, laptop.enroll());
    confirmed.unwrap();
    enrolled.unwrap();
    assert!(!laptop.host.is_linking());
    assert_eq!(laptop.host.status(), LinkStatus::Idle);
  }

  #[tokio::test]
  async fn a_code_that_runs_out_fails_and_a_new_start_clears_it() {
    let server = FakeServer::new();
    let owner = Peer::enroll(&server, "Alice").await;
    let mut laptop = NewDevice::of(&owner);
    laptop.start().unwrap();
    laptop.drive_until(is_joined).await;

    server.expire_relays();

    assert!(laptop.enroll().await.is_err());
    assert!(matches!(laptop.host.status(), LinkStatus::Failed { .. }));
    laptop.start().unwrap();
    assert!(matches!(laptop.host.status(), LinkStatus::WaitingForScan { .. }));
  }

  #[tokio::test]
  async fn a_second_start_replaces_the_first_code() {
    let server = FakeServer::new();
    let owner = Peer::enroll(&server, "Alice").await;
    let mut laptop = NewDevice::of(&owner);
    laptop.start().unwrap();
    laptop.drive_until(is_joined).await;
    let first = laptop.code();

    laptop.start().unwrap();
    laptop.drive_until(is_joined).await;

    assert_ne!(laptop.code(), first);
    let mut host = DeviceLinkHost::new(Rc::new(|| {}));
    assert!(
      host.approve_code(Some(&owner.client), &first).await.is_err(),
      "nobody waits for the first code any more"
    );
  }

  #[tokio::test]
  async fn a_cancel_ends_the_link_and_drops_keys_that_had_arrived() {
    let mut pair = Pair::handshaken().await;
    pair.hand_over_keys().await;
    assert!(
      records::load_pending_link(&pair.new_device.store)
        .unwrap()
        .is_some()
    );

    pair.new_device.cancel();

    assert!(!pair.new_device.host.is_linking());
    assert_eq!(pair.new_device.host.status(), LinkStatus::Idle);
    pair.new_device.assert_no_keys_stored();
    assert!(pair.new_device.resume().await.is_none());
  }

  #[tokio::test]
  async fn a_restart_after_the_keys_arrived_finishes_the_link() {
    let mut pair = Pair::handshaken().await;
    pair.hand_over_keys().await;

    // The app stopped before it enrolled; the next start finds the keys in the store.
    pair.new_device.host = DeviceLinkHost::new(Rc::new(|| {}));
    let laptop = pair.new_device.resume().await.unwrap();

    assert_eq!(
      laptop.identity_fingerprint(),
      pair.owner.client.identity_fingerprint()
    );
  }

  #[tokio::test]
  async fn a_restart_without_a_connection_keeps_the_keys_for_the_next_one() {
    let mut pair = Pair::handshaken().await;
    pair.hand_over_keys().await;
    let user = pair.owner.client.user_id();

    pair.server.set_offline(user, true);
    let offline = resume_link(
      pair.new_device.api.clone(),
      pair.new_device.store.clone(),
      settings(),
      options(PASSPHRASE).argon2,
    )
    .await;

    assert!(offline.is_err_and(|error| error.is_transient()));
    pair.server.set_offline(user, false);
    assert!(pair.new_device.resume().await.is_some());
  }

  #[tokio::test]
  async fn a_restart_before_the_keys_arrived_has_nothing_to_finish() {
    let pair = Pair::handshaken().await;
    assert!(pair.new_device.resume().await.is_none());
  }

  #[tokio::test]
  async fn a_device_that_is_set_up_or_has_no_store_starts_no_link() {
    let server = FakeServer::new();
    let owner = Peer::enroll(&server, "Alice").await;
    let mut host = DeviceLinkHost::new(Rc::new(|| {}));

    let set_up = host.start(
      owner.api.clone(),
      Some(&owner.client),
      Some(&owner.store),
      "Laptop".to_owned(),
    );
    let no_store = host.start::<Arc<MemoryStore>>(owner.api.clone(), None, None, "Laptop".to_owned());

    assert!(set_up.is_err() && no_store.is_err());
    assert!(!host.is_linking());
  }
}

mod prompt {
  use super::*;

  #[tokio::test]
  async fn an_announced_device_is_reviewed_and_still_needs_its_code() {
    let mut pair = Pair::announced().await;
    let requests = link_requests(Some(&pair.owner.client));
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].device_name, "Laptop");
    assert_eq!(requests[0].platform, DeviceLinkPlatform::Linux);

    let (reviewed, ()) = tokio::join!(
      pair
        .host
        .review_request(Some(&mut pair.owner.client), &requests[0].id),
      pair.new_device.drive_until(is_confirm)
    );

    reviewed.unwrap();
    let wrong = pair.wrong_code();
    assert_eq!(pair.confirm(&wrong).await.err().unwrap(), WRONG_CODE);
    pair.assert_no_keys_arrived().await;
    let code = pair.new_device.short_code();
    let receipt = pair.confirm(&code).await.unwrap();
    let (confirmed, laptop) = tokio::join!(receipt, pair.new_device.enroll());
    confirmed.unwrap();
    laptop.unwrap();
  }

  #[tokio::test]
  async fn a_rejected_request_leaves_nothing_to_approve() {
    let mut pair = Pair::announced().await;
    let id = link_requests(Some(&pair.owner.client))[0].id.clone();

    reject_link_request(Some(&mut pair.owner.client), &id)
      .await
      .unwrap();

    assert!(link_requests(Some(&pair.owner.client)).is_empty());
    assert_eq!(pair.confirm("123456").await.err().unwrap(), NOTHING_TO_APPROVE);
    assert!(pair.new_device.enroll().await.is_err());
  }

  #[tokio::test]
  async fn only_a_running_link_is_announced() {
    let server = FakeServer::new();
    let owner = Peer::enroll(&server, "Alice").await;
    let mut laptop = NewDevice::of(&owner);
    assert!(laptop.announce().await.is_err());
    laptop.start().unwrap();
    laptop.cancel();
    assert!(laptop.announce().await.is_err());
    assert_eq!(server.link_requests_held(), 0);
  }
}

mod phone {
  use super::*;

  #[tokio::test]
  async fn a_phone_that_scanned_the_code_gets_the_keys_only_for_its_own_code() {
    let server = FakeServer::new();
    let mut owner = Peer::enroll(&server, "Alice").await;
    let mut host = DeviceLinkHost::new(Rc::new(|| {}));
    assert_eq!(host.phone_status(), PhoneLinkStatus::Idle);
    let waiting = host.start_phone(&owner.api, Some(&owner.client)).await.unwrap();
    let PhoneLinkStatus::WaitingForScan {
      code,
      maybe_expires_at_ms: Some(_),
    } = host.phone_status()
    else {
      panic!("no code to scan");
    };

    let phone_api = owner.api.clone();
    let ((), phone) = tokio::join!(waiting, NewDeviceLink::join_scanned(&phone_api, &code));
    let phone = phone.unwrap();

    assert_eq!(host.phone_status(), PhoneLinkStatus::Scanned);
    let wrong = other_code(&phone.short_code());
    let refused = host.confirm(Some(&mut owner.client), &wrong).await;
    assert_eq!(refused.err().unwrap(), WRONG_CODE);
    // Reading the status again starts no new attempt: the used try stays used.
    assert_eq!(host.phone_status(), PhoneLinkStatus::Scanned);
    for _ in 2..MAX_APPROVAL_MISSES {
      host.confirm(Some(&mut owner.client), &wrong).await.err().unwrap();
    }
    let receipt = host.confirm(Some(&mut owner.client), &phone.short_code()).await;
    let phone_store = Arc::new(MemoryStore::new());
    let (confirmed, received) = tokio::join!(receipt.unwrap(), phone.receive_secrets(&phone_store, "Phone"));
    confirmed.unwrap();
    received.unwrap();
  }

  #[tokio::test]
  async fn a_code_that_runs_out_says_so() {
    let server = FakeServer::new();
    let owner = Peer::enroll(&server, "Alice").await;
    let mut host = DeviceLinkHost::new(Rc::new(|| {}));
    let waiting = host.start_phone(&owner.api, Some(&owner.client)).await.unwrap();

    server.expire_relays();
    waiting.await;

    assert!(matches!(host.phone_status(), PhoneLinkStatus::Failed { .. }));
    // It stays that way until the user starts again.
    assert!(matches!(host.phone_status(), PhoneLinkStatus::Failed { .. }));
  }

  #[tokio::test]
  async fn a_second_code_or_a_cancel_closes_the_first() {
    let server = FakeServer::new();
    let mut owner = Peer::enroll(&server, "Alice").await;
    let mut host = DeviceLinkHost::new(Rc::new(|| {}));
    let first = host.start_phone(&owner.api, Some(&owner.client)).await.unwrap();
    let second = host.start_phone(&owner.api, Some(&owner.client)).await.unwrap();

    // The first wait ends at once and says nothing about the second code.
    first.await;
    assert!(matches!(
      host.phone_status(),
      PhoneLinkStatus::WaitingForScan { .. }
    ));

    host.cancel_approval();
    second.await;
    assert_eq!(host.phone_status(), PhoneLinkStatus::Idle);
    let nothing = host.confirm(Some(&mut owner.client), "123456").await;
    assert_eq!(nothing.err().unwrap(), NOTHING_TO_APPROVE);
  }
}

/// A signed-in device and a new one of the same account, each with its host.
struct Pair {
  server: FakeServer,
  owner: Peer,
  host: DeviceLinkHost<FakeServerApi>,
  new_device: NewDevice,
}

impl Pair {
  /// Both ran the handshake: the new device shows its short code, the owner may type it.
  async fn handshaken() -> Self {
    let mut pair = Self::started().await;
    pair.handshake().await;
    pair
  }

  /// The new device asked for the prompt, and the owner's device lists it.
  async fn announced() -> Self {
    let mut pair = Self::started().await;
    pair.new_device.drive_until(is_joined).await;
    pair.new_device.announce().await.unwrap();
    common::settle(&mut [&mut pair.owner]).await;
    pair
  }

  async fn started() -> Self {
    let server = FakeServer::new();
    let owner = Peer::enroll(&server, "Alice").await;
    let mut new_device = NewDevice::of(&owner);
    new_device.start().unwrap();
    Self {
      server,
      owner,
      host: DeviceLinkHost::new(Rc::new(|| {})),
      new_device,
    }
  }

  async fn handshake(&mut self) {
    self.new_device.drive_until(is_joined).await;
    let code = self.new_device.code();
    let (approved, ()) = tokio::join!(
      self.host.approve_code(Some(&self.owner.client), &code),
      self.new_device.drive_until(is_confirm)
    );
    approved.unwrap();
  }

  async fn confirm(
    &mut self,
    typed: &str,
  ) -> Result<futures_util::future::LocalBoxFuture<'static, Result<(), String>>, String> {
    self.host.confirm(Some(&mut self.owner.client), typed).await
  }

  /// The user confirmed and the keys are in the new device's store, but it has not enrolled yet.
  async fn hand_over_keys(&mut self) {
    let code = self.new_device.short_code();
    let receipt = self.confirm(&code).await.unwrap();
    let (confirmed, secrets) = tokio::join!(receipt, self.new_device.host.linked());
    confirmed.unwrap();
    secrets.unwrap();
  }

  fn wrong_code(&self) -> String {
    other_code(&self.new_device.short_code())
  }

  /// The new device still waits for the keys, however often it is asked.
  async fn assert_no_keys_arrived(&mut self) {
    for _ in 0..10 {
      tokio::select! {
        biased;
        _ = self.new_device.host.linked() => panic!("the link ended before the code matched"),
        () = tokio::task::yield_now() => {},
      }
    }
    assert!(is_confirm(&self.new_device.host.status()));
    self.new_device.assert_no_keys_stored();
  }
}

struct NewDevice {
  api: FakeServerApi,
  store: Arc<MemoryStore>,
  host: DeviceLinkHost<FakeServerApi>,
  /// How often the UI was told to read the status again.
  changes: Rc<Cell<u32>>,
}

impl NewDevice {
  fn of(owner: &Peer) -> Self {
    let changes = Rc::new(Cell::new(0));
    let counted = changes.clone();
    Self {
      api: owner.api.clone(),
      store: Arc::new(MemoryStore::new()),
      host: DeviceLinkHost::new(Rc::new(move || counted.set(counted.get() + 1))),
      changes,
    }
  }

  fn start(&mut self) -> Result<(), String> {
    self
      .host
      .start(self.api.clone(), None, Some(&self.store), "Laptop".to_owned())
  }

  fn cancel(&mut self) {
    self.host.cancel(None, Some(&self.store));
  }

  async fn announce(&self) -> Result<(), String> {
    self.host.announce(&self.api, DeviceLinkPlatform::Linux).await
  }

  /// Runs the link as the host's loop does until its status is the wanted one.
  async fn drive_until(&mut self, is_wanted: impl Fn(&LinkStatus) -> bool) {
    while !is_wanted(&self.host.status()) {
      tokio::select! {
        biased;
        result = self.host.linked() => panic!("the link ended early: {:?}", result.err()),
        () = tokio::task::yield_now() => {},
      }
    }
  }

  /// Waits for the keys and enrolls with them, as the hosts do.
  async fn enroll(&mut self) -> Result<TestClient, String> {
    let result = self.host.linked().await;
    let options = self.host.take_linked(result, options(PASSPHRASE).argon2).unwrap();
    let outcome = match options {
      Ok(options) => PendingEnrollment::new()
        .complete(self.api.clone(), self.store.clone(), clock(), settings(), options)
        .await
        .map_err(|error| error.to_string()),
      Err(message) => Err(message),
    };
    self
      .host
      .finish(outcome.as_ref().map(|_| ()).map_err(Clone::clone));
    outcome
  }

  /// What the app does with its store on the next start.
  async fn resume(&self) -> Option<TestClient> {
    resume_link(
      self.api.clone(),
      self.store.clone(),
      settings(),
      options(PASSPHRASE).argon2,
    )
    .await
    .unwrap()
  }

  fn code(&self) -> String {
    match self.host.status() {
      LinkStatus::WaitingForScan { code, .. } | LinkStatus::Confirm { code, .. } => code,
      other => panic!("no code on screen: {other:?}"),
    }
  }

  fn short_code(&self) -> String {
    match self.host.status() {
      LinkStatus::Confirm { short_code, .. } => short_code,
      other => panic!("no short code on screen: {other:?}"),
    }
  }

  fn assert_no_keys_stored(&self) {
    assert!(records::load_pending_link(&self.store).unwrap().is_none());
  }
}

fn is_joined(status: &LinkStatus) -> bool {
  matches!(
    status,
    LinkStatus::WaitingForScan {
      maybe_expires_at_ms: Some(_),
      ..
    }
  )
}

fn is_confirm(status: &LinkStatus) -> bool {
  matches!(status, LinkStatus::Confirm { .. })
}

/// A code of the same length that differs from `code` in its first digit.
fn other_code(code: &str) -> String {
  let first = if code.starts_with('0') { "1" } else { "0" };
  format!("{first}{}", &code[1..])
}
