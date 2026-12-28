//! Linking a device as the desktop app and the web client run it (e2ee.md §5): the state between
//! the user's steps, on the new device ([`DeviceLinkHost::start`]) and on the one that approves it
//! ([`DeviceLinkHost::approve_code`], [`DeviceLinkHost::start_phone`]).
//!
//! The host's loop owns it. It keeps what differs: how a task is spawned, how the UI is answered,
//! and how the enrollment with the received keys runs. The phones have a state of their own
//! (`teamcraft-ffi`, `engine.rs`): their sync loop owns the client and pauses for an approval, and
//! their app waits for each step instead of asking for a status. They share the typed-code check
//! ([`crate::client::ApprovalAttempt`]).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use futures_util::future::LocalBoxFuture;
use teamcraft_client_api::remote::{LinkRequestView, LinkStatus, PhoneLinkStatus};
use teamcraft_crypto::backup::Argon2Settings;
use teamcraft_proto::DeviceLinkPlatform;

use crate::api::ServerApi;
use crate::client::{
  ApprovalAttempt, CodeCheck, LinkAnnouncement, LinkApproval, LinkOffer, LinkWait, LinkWaitCancel,
  LinkedSecrets, ReceiptCancel,
};
use crate::clock::{Clock, SystemClock};
use crate::error::CoreError;
use crate::store::LocalStore;
use crate::{Client, ClientSettings, EnrollmentOptions, EnrollmentSecret, PendingEnrollment, records};

const NOT_SET_UP: &str = "this device is not set up yet";
const NO_LINK: &str = "no device link in progress";
const NO_APPROVAL: &str = "there is no device waiting for approval";

/// The device links of one running core: the one that sets this device up, or those it approves.
pub struct DeviceLinkHost<A: ServerApi> {
  /// Tells the UI to read the status again; called from the tasks beside the loop.
  on_change: Rc<dyn Fn()>,
  /// New device: the link in progress.
  maybe_run: Option<LinkRun>,
  /// New device: what became of the last link, once none runs.
  last_outcome: LinkStatus,
  /// Signed-in device: the approval that waits for the typed code.
  maybe_approval: Option<ApprovalAttempt<A::Rendezvous>>,
  /// Signed-in device: the code it shows for a new phone.
  maybe_phone_link: Option<PhoneLinkRun<A::Rendezvous>>,
  /// Ends the wait for a new device's receipt when dropped.
  maybe_receipt: Option<ReceiptCancel>,
}

/// A link in progress on this (new) device.
struct LinkRun {
  device_name: String,
  view: Rc<RefCell<LinkStatus>>,
  future: LocalBoxFuture<'static, Result<LinkedSecrets, String>>,
}

/// A code this signed-in device shows for a new phone.
struct PhoneLinkRun<R> {
  code: String,
  maybe_expires_at_ms: Option<i64>,
  scanned: ScannedSlot<R>,
  /// The outcome once taken: `Scanned` moved the approval to [`DeviceLinkHost::maybe_approval`].
  maybe_outcome: Option<PhoneLinkStatus>,
  _cancel: LinkWaitCancel,
}

/// Where the wait for the phone leaves its result.
type ScannedSlot<R> = Rc<RefCell<Option<Result<LinkApproval<R>, String>>>>;

impl<A: ServerApi + 'static> DeviceLinkHost<A> {
  pub fn new(on_change: Rc<dyn Fn()>) -> Self {
    Self {
      on_change,
      maybe_run: None,
      last_outcome: LinkStatus::Idle,
      maybe_approval: None,
      maybe_phone_link: None,
      maybe_receipt: None,
    }
  }

  /// New device: shows a code and waits for an existing device to scan it. The loop drives the wait
  /// with [`Self::linked`]. A new start replaces a link still running.
  pub fn start<S: LocalStore + Clone + 'static>(
    &mut self,
    api: A,
    maybe_client: Option<&Client<A, S>>,
    maybe_store: Option<&S>,
    device_name: String,
  ) -> Result<(), String> {
    if maybe_client.is_some() {
      return Err("this device is already set up".to_owned());
    }
    let store = maybe_store.ok_or("the local database is not open")?.clone();
    let offer = LinkOffer::generate();
    let view = Rc::new(RefCell::new(LinkStatus::WaitingForScan {
      code: offer.to_code(),
      maybe_expires_at_ms: None,
    }));
    let future = Box::pin(link_task(
      api,
      store,
      device_name.clone(),
      offer,
      view.clone(),
      self.on_change.clone(),
    ));
    self.last_outcome = LinkStatus::Idle;
    self.maybe_run = Some(LinkRun {
      device_name,
      view,
      future,
    });
    Ok(())
  }

  /// Whether this (new) device has a link in progress.
  pub fn is_linking(&self) -> bool {
    self.maybe_run.is_some()
  }

  /// New device: resolves once the running link has the keys or failed; never without a link. May
  /// be dropped and called again. [`Self::take_linked`] takes the result.
  pub async fn linked(&mut self) -> Result<LinkedSecrets, String> {
    match &mut self.maybe_run {
      Some(run) => run.future.as_mut().await,
      None => std::future::pending().await,
    }
  }

  /// New device: the existing device handed over the keys, or the link failed. The host enrolls
  /// with the options and reports back with [`Self::finish`]. `None` if no link runs any more.
  pub fn take_linked(
    &mut self,
    result: Result<LinkedSecrets, String>,
    argon2: Argon2Settings,
  ) -> Option<Result<EnrollmentOptions, String>> {
    let run = self.maybe_run.take()?;
    Some(result.map(|secrets| EnrollmentOptions {
      device_name: run.device_name,
      // Linked devices get the backup key from the existing device; no passphrase is involved.
      secret: EnrollmentSecret::Linked(secrets),
      argon2,
      maybe_attestation: None,
    }))
  }

  /// New device: how the link ended, for [`Self::status`].
  pub fn finish(&mut self, outcome: Result<(), String>) {
    self.last_outcome = match outcome {
      Ok(()) => LinkStatus::Idle,
      Err(message) => LinkStatus::Failed { message },
    };
  }

  pub fn status(&self) -> LinkStatus {
    self
      .maybe_run
      .as_ref()
      .map_or(self.last_outcome.clone(), |run| run.view.borrow().clone())
  }

  /// New device: the user gave up on linking. Keys from an earlier attempt aren't used any more.
  pub fn cancel<S: LocalStore>(&mut self, maybe_client: Option<&Client<A, S>>, maybe_store: Option<&S>) {
    self.stop();
    self.last_outcome = LinkStatus::Idle;
    if maybe_client.is_none()
      && let Some(store) = maybe_store
      && let Err(error) = records::delete_pending_link(store)
    {
      tracing::warn!(%error, "could not drop the keys of an abandoned device link");
    }
  }

  /// New device: ends the running link and leaves the rest as it is.
  pub fn stop(&mut self) {
    self.maybe_run = None;
  }

  /// New device: asks the other devices to approve this one. Hands the code's key to the server, so
  /// only when the user chooses it (e2ee.md §5).
  pub async fn announce(&self, api: &A, platform: DeviceLinkPlatform) -> Result<(), String> {
    let run = self.maybe_run.as_ref().ok_or(NO_LINK)?;
    let code = match &*run.view.borrow() {
      LinkStatus::WaitingForScan { code, .. } | LinkStatus::Confirm { code, .. } => code.clone(),
      _ => return Err(NO_LINK.to_owned()),
    };
    let announcement = LinkAnnouncement {
      device_name: run.device_name.clone(),
      platform,
    };
    let offer = LinkOffer::parse(&code).map_err(describe_failure)?;
    offer
      .announce(api, &announcement)
      .await
      .map_err(|error| error.to_string())
  }

  /// Existing device: joins the new device's link; the user types the short code next
  /// ([`Self::confirm`]).
  pub async fn approve_code<S: LocalStore>(
    &mut self,
    maybe_client: Option<&Client<A, S>>,
    code: &str,
  ) -> Result<(), String> {
    let client = maybe_client.ok_or(NOT_SET_UP)?;
    let approval = client.start_link_approval(code).await.map_err(describe_failure)?;
    self.maybe_approval = Some(ApprovalAttempt::new(approval));
    Ok(())
  }

  /// Existing device: takes up a request from a prompt; the typed-code check is the same as for a
  /// scanned code ([`Self::confirm`]).
  pub async fn review_request<S: LocalStore>(
    &mut self,
    maybe_client: Option<&mut Client<A, S>>,
    id: &str,
  ) -> Result<(), String> {
    let client = maybe_client.ok_or(NOT_SET_UP)?;
    let approval = client.review_link_request(id).await.map_err(describe_failure)?;
    self.maybe_approval = Some(ApprovalAttempt::new(approval));
    Ok(())
  }

  /// Signed-in device: shows a code a new phone scans (*Link a phone*, issue #998). The host spawns
  /// the returned wait beside its loop; once the phone answered, the user types the code it shows
  /// ([`Self::confirm`]). A new start or a cancel closes the earlier code.
  pub async fn start_phone<S: LocalStore>(
    &mut self,
    api: &A,
    maybe_client: Option<&Client<A, S>>,
  ) -> Result<LocalBoxFuture<'static, ()>, String> {
    if maybe_client.is_none() {
      return Err(NOT_SET_UP.to_owned());
    }
    self.maybe_phone_link = None;
    let offer = LinkOffer::generate_for_new_phone();
    let wait = LinkWait::join(api, &offer).await.map_err(describe_failure)?;
    let maybe_expires_at_ms = expiry_at_ms(wait.maybe_expires_in());
    let (waiting, cancel) = wait.detach_approval();
    let scanned = ScannedSlot::default();
    let slot = scanned.clone();
    let on_change = self.on_change.clone();
    self.maybe_phone_link = Some(PhoneLinkRun {
      code: offer.to_code(),
      maybe_expires_at_ms,
      scanned,
      maybe_outcome: None,
      _cancel: cancel,
    });
    Ok(Box::pin(async move {
      let outcome = waiting.await.map_err(describe_failure);
      *slot.borrow_mut() = Some(outcome);
      on_change();
    }))
  }

  /// Where the code for a new phone stands; once scanned, the approval waits for the typed code.
  pub fn phone_status(&mut self) -> PhoneLinkStatus {
    let Some(run) = self.maybe_phone_link.as_mut() else {
      return PhoneLinkStatus::Idle;
    };
    if let Some(outcome) = &run.maybe_outcome {
      return outcome.clone();
    }
    let status = match run.scanned.borrow_mut().take() {
      None => {
        return PhoneLinkStatus::WaitingForScan {
          code: run.code.clone(),
          maybe_expires_at_ms: run.maybe_expires_at_ms,
        };
      },
      Some(Ok(approval)) => {
        self.maybe_approval = Some(ApprovalAttempt::new(approval));
        PhoneLinkStatus::Scanned
      },
      Some(Err(message)) => PhoneLinkStatus::Failed { message },
    };
    run.maybe_outcome = Some(status.clone());
    status
  }

  /// Existing device: compares what the user typed with the short code; only a match hands over the
  /// keys, and a few wrong codes end the attempt ([`ApprovalAttempt::check`]). The host spawns the
  /// returned wait for the new device's receipt beside its loop (issue #415): it can take up to a
  /// minute when the new device went away. One receipt is awaited at a time; a wait still running
  /// for an earlier link ends as cancelled.
  pub async fn confirm<S: LocalStore>(
    &mut self,
    maybe_client: Option<&mut Client<A, S>>,
    typed: &str,
  ) -> Result<LocalBoxFuture<'static, Result<(), String>>, String> {
    let attempt = self.maybe_approval.take().ok_or(NO_APPROVAL)?;
    let approval = match attempt.check(typed) {
      CodeCheck::Matched(approval) => approval,
      CodeCheck::Rejected(attempt) => {
        self.maybe_approval = Some(attempt);
        return Err("the code did not match the one on the new device".to_owned());
      },
      CodeCheck::Ended => {
        return Err("the code did not match; start again on the new device".to_owned());
      },
    };
    let client = maybe_client.ok_or(NOT_SET_UP)?;
    let receipt = client
      .send_link_transfer(approval)
      .await
      .map_err(describe_failure)?;
    let (waiting, cancel) = receipt.detach();
    self.maybe_receipt = Some(cancel);
    Ok(Box::pin(async move {
      let outcome = waiting.await.map_err(describe_failure);
      if let Err(message) = &outcome {
        tracing::info!(%message, "the device link was not confirmed");
      }
      outcome
    }))
  }

  /// Existing device: drops the approval and the code for a new phone. The wait for a receipt ends
  /// too, and whoever waits for it hears that it was cancelled.
  pub fn cancel_approval(&mut self) {
    self.maybe_approval = None;
    self.maybe_phone_link = None;
    self.maybe_receipt = None;
  }
}

/// Existing device: the open requests of new devices, for the prompt.
pub fn link_requests<A: ServerApi, S: LocalStore>(
  maybe_client: Option<&Client<A, S>>,
) -> Vec<LinkRequestView> {
  let Some(client) = maybe_client else {
    return Vec::new();
  };
  client
    .link_requests()
    .into_iter()
    .map(|request| LinkRequestView {
      id: request.id,
      device_name: request.device_name,
      platform: request.platform,
      seconds_left: request.seconds_left,
    })
    .collect()
}

/// Existing device: the user turned a request down.
pub async fn reject_link_request<A: ServerApi, S: LocalStore>(
  maybe_client: Option<&mut Client<A, S>>,
  id: &str,
) -> Result<(), String> {
  let client = maybe_client.ok_or(NOT_SET_UP)?;
  client.reject_link_request(id).await.map_err(describe_failure)
}

/// A device link whose keys arrived before the app stopped finishes enrolling now (issue #168).
/// `Ok(None)` if there is none, or if its keys can't work: they are dropped, and the user links
/// again. An error means that the keys are kept for the next try.
pub async fn resume_link<A: ServerApi, S: LocalStore + Clone>(
  api: A,
  store: S,
  settings: ClientSettings,
  argon2: Argon2Settings,
) -> Result<Option<Client<A, S>>, CoreError> {
  match PendingEnrollment::resume_link(api, store, Box::new(SystemClock), settings, argon2).await {
    Ok(maybe_client) => Ok(maybe_client),
    Err(error) if error.is_transient() || error.is_sign_in_required() => Err(error),
    Err(error) => {
      tracing::warn!(%error, "could not finish the enrollment of an interrupted device link");
      Ok(None)
    },
  }
}

/// Waits for the existing device to answer, shows the short code, then waits for the keys.
async fn link_task<A: ServerApi, S: LocalStore>(
  api: A,
  store: S,
  device_name: String,
  offer: LinkOffer,
  view: Rc<RefCell<LinkStatus>>,
  on_change: Rc<dyn Fn()>,
) -> Result<LinkedSecrets, String> {
  let wait = LinkWait::join(&api, &offer).await.map_err(describe_failure)?;
  *view.borrow_mut() = LinkStatus::WaitingForScan {
    code: offer.to_code(),
    maybe_expires_at_ms: expiry_at_ms(wait.maybe_expires_in()),
  };
  on_change();
  let link = wait.new_device(&api).await.map_err(describe_failure)?;
  *view.borrow_mut() = LinkStatus::Confirm {
    code: offer.to_code(),
    short_code: link.short_code(),
  };
  on_change();
  link
    .receive_secrets(&store, &device_name)
    .await
    .map_err(describe_failure)
}

/// When a code that stays valid for `maybe_left` stops working, on this machine's clock.
fn expiry_at_ms(maybe_left: Option<Duration>) -> Option<i64> {
  maybe_left.map(|left| {
    SystemClock
      .now_ms()
      .saturating_add(i64::try_from(left.as_millis()).unwrap_or(i64::MAX))
  })
}

/// Error text of a failed user action: its kind first, so the UI words it (`ActionFailure`).
fn describe_failure(error: CoreError) -> String {
  error.to_failure().to_wire()
}
