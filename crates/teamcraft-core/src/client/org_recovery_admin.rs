//! An admin's side of organization recovery (e2ee.md §6.3.1): the requests as the console shows
//! them, approving one after comparing the code the person reads out, and what this device then
//! does by itself: hand its share to the combining admin's device, or put the shares together.
//!
//! What was approved here is recorded in the encrypted store before the server hears of it, so the
//! admins can be online at different times and a restart loses nothing. The record holds the
//! request key the admin confirmed: nothing is ever sealed to another key the server shows later.
//! No secret is recorded; this device's share is fetched, still sealed to it, when it is needed.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use teamcraft_crypto::backup::{BackupKeyWrapper, WrapMethod};
use teamcraft_crypto::org_recovery::{
  ConfirmedRecoveryRequest, OrgRecoveryShare, OrgRecoveryWrapper, RecoveryRequestPublicKey, combine_shares,
};
use teamcraft_proto::org_recovery_overview::{
  OpenRecoveryRequest, OrgRecoveryOverview, OrgRecoverySetupState, OrgRecoveryStep, RecoveryStanding,
  RenewalReason,
};
use teamcraft_proto::{
  ApproveRecoveryRequest, Base64Bytes, DeviceId, OrgRecoveryStatusResponse, PutRecoveryShareRequest,
  RecoveryRequestId, RecoveryRequestResponse, RecoveryRequestStatus, RecoveryResultPayload, UserId,
  UserSummary,
};

use super::Client;
use super::enroll::decode_wrapped_keys;
use super::org_recovery::recovery_request;
use crate::api::ServerApi;
use crate::error::{CoreError, OrgRecoveryRefusal};
use crate::records;
use crate::store::{LocalStore, Table};
use crate::workspace::WorkspaceState;

/// The recoveries approved on this device, in [`Table::Account`].
const APPROVALS_KEY: &str = "org_recovery_approvals";
/// What the console shows, in [`Table::Unread`] next to the other lists the server keeps.
const OVERVIEW_KEY: &str = "org_recovery_overview";
/// The newest org key this device put together, in [`Table::Account`].
const USED_KEY_KEY: &str = "org_recovery_used_key";
/// How often an approval on this device looks for its next step when no event said so: a gateway
/// event normally does, so this only catches one that got lost.
const APPROVAL_ROUND_MS: i64 = 60_000;

/// A recovery this admin approved on this device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RecoveryApprovalRecord {
  request_id: RecoveryRequestId,
  user_id: UserId,
  /// The request key whose code the admin compared with the person.
  request_public_key: Base64Bytes,
  /// The code as the admin entered it.
  code: String,
  org_public_key: Base64Bytes,
  #[serde(default)]
  is_share_handed_in: bool,
  /// The shares were put together here and opened nothing.
  #[serde(default)]
  is_failed: bool,
}

/// What became of an approval in one round.
enum ApprovalStep {
  /// It waits for others, or for the network.
  Waiting,
  /// This device has nothing left to do for it.
  Done,
}

/// What the console shows of organization recovery; `None` on a device of somebody who isn't an
/// admin, or before it was read once.
pub fn org_recovery_overview(store: &impl LocalStore) -> Result<Option<OrgRecoveryOverview>, CoreError> {
  records::get_json(store, Table::Unread, OVERVIEW_KEY)
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// One step of an admin in the console.
  pub async fn org_recovery_step(&mut self, step: OrgRecoveryStep) -> Result<(), CoreError> {
    match step {
      OrgRecoveryStep::Refresh => self.refresh_org_recovery().await,
      OrgRecoveryStep::SetUp => {
        self.set_up_org_recovery().await?;
        self.refresh_org_recovery().await
      },
      OrgRecoveryStep::Approve { request, code } => self.approve_org_recovery(request, &code).await,
      OrgRecoveryStep::Deny { request } => self.deny_org_recovery(request).await,
    }
  }

  /// Approves the recovery `id` after the admin entered the `code` the person read out, on this
  /// device. Every check is made against what this device verified: that this user is an admin of a
  /// fresh signed roster and not the person, that the policy covers the person, that the org key is
  /// one the roster named, and that the code belongs to the request key.
  ///
  /// The approval is recorded first. Without a connection it goes out once there is one
  /// ([`RecoveryStanding::Sending`]).
  pub async fn approve_org_recovery(&mut self, id: RecoveryRequestId, code: &str) -> Result<(), CoreError> {
    self.sync_workspace().await?;
    let request = self
      .api
      .open_recovery_requests()
      .await?
      .requests
      .into_iter()
      .find(|request| request.id == id)
      .ok_or(OrgRecoveryRefusal::RequestClosed)?;
    self.ensure_may_approve(&request)?;
    confirm(&request, code)?;
    let maybe_mine = request
      .approvals
      .iter()
      .find(|approval| approval.admin_id == self.account.user_id);
    match maybe_mine {
      // Approved on another device of this admin, which carries it on.
      Some(mine) if mine.device_id != self.account.device_id => return self.refresh_org_recovery().await,
      Some(_) => {},
      None if request.status != RecoveryRequestStatus::Pending => {
        return Err(OrgRecoveryRefusal::RequestClosed.into());
      },
      None => {},
    }
    // Before anything is recorded or sent: a device without a share must not count as an approval.
    self.own_org_share(&request.org_public_key).await?;
    let mut approvals = self.org_recovery_approvals()?;
    approvals.retain(|approval| approval.request_id != id);
    approvals.push(RecoveryApprovalRecord {
      request_id: id,
      user_id: request.user.id,
      request_public_key: request.request_public_key.clone(),
      code: code.to_owned(),
      org_public_key: request.org_public_key.clone(),
      is_share_handed_in: false,
      is_failed: false,
    });
    self.save_org_recovery_approvals(&approvals)?;
    match self.refresh_org_recovery().await {
      // Recorded: the member rounds send it once the network is back.
      Err(error) if error.is_transient() => return self.show_as_sending(id),
      other => other?,
    }
    if self
      .org_recovery_approvals()?
      .iter()
      .any(|approval| approval.request_id == id && approval.is_failed)
    {
      return Err(OrgRecoveryRefusal::SharesUnusable.into());
    }
    Ok(())
  }

  /// The console says that the approval waits for the network.
  fn show_as_sending(&self, id: RecoveryRequestId) -> Result<(), CoreError> {
    let Some(mut overview) = org_recovery_overview(&self.store)? else {
      return Ok(());
    };
    for request in &mut overview.requests {
      if request.id == id {
        request.standing = RecoveryStanding::Sending;
      }
    }
    records::put_json(&self.store, Table::Unread, OVERVIEW_KEY, &overview)
  }

  /// Turns a recovery down; the person sees it on their device.
  pub async fn deny_org_recovery(&mut self, id: RecoveryRequestId) -> Result<(), CoreError> {
    match self.api.deny_recovery(id).await {
      // Answered, withdrawn or expired meanwhile.
      Err(error) if error.is_not_found() || error.is_conflict() => {
        self.refresh_org_recovery().await?;
        return Err(OrgRecoveryRefusal::RequestClosed.into());
      },
      other => other?,
    }
    self.refresh_org_recovery().await
  }

  /// The admin's part of the member rounds: carries the approvals made on this device on, and
  /// reads the requests again when an event or a new connection said they may have changed. Nothing
  /// for anybody but the admins of the signed roster. Returns whether the store changed.
  pub(crate) async fn run_org_recovery_round(&mut self) -> Result<bool, CoreError> {
    if !self.is_org_recovery_stale && self.org_recovery_approvals()?.is_empty() {
      return Ok(false);
    }
    let now = self.now_ms();
    let is_due = |maybe_at: Option<i64>| {
      maybe_at.is_none_or(|at| now.saturating_sub(at) >= APPROVAL_ROUND_MS || at > now)
    };
    // A read that failed on this connection waits for the next interval too, whatever asked for it:
    // the round runs on every tick, a few seconds apart.
    if !is_due(self.maybe_org_recovery_failed_ms)
      || (!self.is_org_recovery_stale && !is_due(self.maybe_org_recovery_read_ms))
    {
      return Ok(false);
    }
    let before = org_recovery_overview(&self.store)?;
    self.refresh_org_recovery().await?;
    Ok(org_recovery_overview(&self.store)? != before)
  }

  /// Reads the open requests and who holds shares, carries the approvals made on this device on,
  /// and stores what the console shows.
  pub async fn refresh_org_recovery(&mut self) -> Result<(), CoreError> {
    self.maybe_org_recovery_read_ms = Some(self.now_ms());
    let workspace = self.workspace()?;
    if self.is_guest_device()? || !workspace.is_admin(self.account.user_id) {
      self.is_org_recovery_stale = false;
      return self.forget_org_recovery();
    }
    // Lowered before reading: an event from here on asks for another round.
    self.is_org_recovery_stale = false;
    let read =
      async { futures_util::try_join!(self.api.open_recovery_requests(), self.api.org_recovery_status()) };
    let (listed, status) = match read.await {
      Ok(read) => {
        self.maybe_org_recovery_failed_ms = None;
        read
      },
      Err(error) => {
        self.is_org_recovery_stale = true;
        self.maybe_org_recovery_failed_ms = self.maybe_org_recovery_read_ms;
        return Err(error.into());
      },
    };
    let mut requests = listed.requests;
    let mut waiting = Vec::new();
    for mut approval in self.org_recovery_approvals()? {
      match self.carry_on_recovery(&mut approval, &mut requests).await {
        Ok(ApprovalStep::Waiting) => {},
        Ok(ApprovalStep::Done) => continue,
        Err(error) if is_final(&error) => {
          tracing::warn!(%error, request_id = %approval.request_id, "this recovery can't be carried on");
          approval.is_failed = true;
        },
        // The network, a roster too old to act on, a device list still to come: the next round.
        Err(error) => {
          tracing::debug!(%error, request_id = %approval.request_id, "recovery not carried on yet");
        },
      }
      waiting.push(approval);
    }
    self.save_org_recovery_approvals(&waiting)?;
    let workspace = self.workspace()?;
    let mut overview = self.build_overview(&workspace, requests, &status, &waiting)?;
    overview.people = self.unknown_admins(&workspace, &status, &overview).await?;
    if org_recovery_overview(&self.store)?.as_ref() != Some(&overview) {
      records::put_json(&self.store, Table::Unread, OVERVIEW_KEY, &overview)?;
    }
    Ok(())
  }

  /// The next step of an approval made on this device, by what the server lists now. A step that
  /// changes the request replaces it in `requests`.
  async fn carry_on_recovery(
    &mut self,
    approval: &mut RecoveryApprovalRecord,
    requests: &mut Vec<RecoveryRequestResponse>,
  ) -> Result<ApprovalStep, CoreError> {
    let Some(position) = requests
      .iter()
      .position(|request| request.id == approval.request_id)
    else {
      // Answered, withdrawn or expired.
      return Ok(ApprovalStep::Done);
    };
    if approval.is_failed {
      return Ok(ApprovalStep::Waiting);
    }
    let me = self.account.user_id;
    let mut request = requests[position].clone();
    let confirmed = confirm_again(&request, approval)?;
    if request.status == RecoveryRequestStatus::Pending && !is_approved_by(&request, me) {
      self.sync_workspace().await?;
      self.ensure_may_approve(&request)?;
      let approve = ApproveRecoveryRequest {
        device_id: self.account.device_id,
      };
      request = match self.api.approve_recovery(approval.request_id, &approve).await {
        Ok(request) => request,
        // An earlier attempt whose answer was lost, or the request closed: the next round reads
        // which. Until then nothing more is done here.
        Err(error) if error.is_conflict() || error.is_not_found() => {
          self.is_org_recovery_stale = true;
          return Ok(ApprovalStep::Waiting);
        },
        Err(error) => return Err(error.into()),
      };
      confirm_again(&request, approval)?;
      requests[position] = request.clone();
    }
    if request.status != RecoveryRequestStatus::Approved {
      return Ok(ApprovalStep::Waiting);
    }
    let (Some(combiner), Some(combiner_device)) = (
      request.maybe_combining_admin_id,
      request.maybe_combining_device_id,
    ) else {
      return Ok(ApprovalStep::Waiting);
    };
    if combiner != me {
      if !approval.is_share_handed_in {
        self
          .hand_in_share(&request, &confirmed, combiner, combiner_device)
          .await?;
        approval.is_share_handed_in = true;
      }
      return Ok(ApprovalStep::Waiting);
    }
    // This admin's other device combines, or shares are still missing.
    if combiner_device != self.account.device_id
      || request.shares_received.saturating_add(1) < request.required_approvals
    {
      return Ok(ApprovalStep::Waiting);
    }
    self.combine_and_deliver(&request, &confirmed).await?;
    requests.remove(position);
    Ok(ApprovalStep::Done)
  }

  /// Seals this device's share to the combining admin's device, for this request only. The combiner
  /// must be an admin of a fresh signed roster and not the person (security review B4), and the
  /// device on that admin's signed device list; without the list the next round tries again.
  async fn hand_in_share(
    &mut self,
    request: &RecoveryRequestResponse,
    confirmed: &ConfirmedRecoveryRequest,
    combiner: UserId,
    combiner_device: DeviceId,
  ) -> Result<(), CoreError> {
    self.sync_workspace().await?;
    self.ensure_may_approve(request)?;
    if combiner == request.user.id || !self.is_fresh_admin(&self.workspace()?, combiner) {
      return Err(CoreError::NotAnAdmin(combiner));
    }
    let share = self.own_org_share(&request.org_public_key).await?;
    let (_, agreement_key) = self
      .listed_agreement_keys(combiner)
      .await?
      .into_iter()
      .find(|(device, _)| *device == combiner_device)
      .ok_or_else(|| CoreError::Corrupt("the combining admin's device is not verified".into()))?;
    let sealed = share
      .seal_for_request(&agreement_key, confirmed.request())
      .map_err(|error| CoreError::Corrupt(error.to_string()))?;
    // From here on the combiner can know the org secret, whether or not the recovery completes, and
    // the server could hide it: this device remembers it by itself.
    self.note_org_key_used(&request.org_public_key)?;
    self
      .api
      .put_recovery_share(
        request.id,
        &PutRecoveryShareRequest {
          sealed: Base64Bytes::new(sealed),
        },
      )
      .await?;
    Ok(())
  }

  /// The combining admin: joins this device's share with the other approvers', opens the person's
  /// org-wrapped backup key and seals it to the request key whose code the admin compared (security
  /// review B3). The org secret exists only inside this call; an owner renews the org key
  /// afterwards ([`Self::set_up_org_recovery`]).
  async fn combine_and_deliver(
    &mut self,
    request: &RecoveryRequestResponse,
    confirmed: &ConfirmedRecoveryRequest,
  ) -> Result<(), CoreError> {
    self.sync_workspace().await?;
    self.ensure_may_approve(request)?;
    let own = self.own_org_share(&request.org_public_key).await?;
    let material = self.api.recovery_material(request.id).await?;
    let mut shares = vec![own];
    for share in &material.shares {
      shares.push(
        OrgRecoveryShare::open_for_request(
          &self.account.device,
          confirmed.request(),
          share.sealed.as_slice(),
        )
        .map_err(|_| OrgRecoveryRefusal::SharesUnusable)?,
      );
    }
    let secret = combine_shares(&shares).map_err(|_| OrgRecoveryRefusal::SharesUnusable)?;
    // Too few or wrong shares combine to another secret: it isn't the key of the signed roster.
    let org_key = secret
      .public_key()
      .map_err(|_| OrgRecoveryRefusal::SharesUnusable)?;
    if org_key.as_bytes().as_slice() != request.org_public_key.as_slice() {
      return Err(OrgRecoveryRefusal::SharesUnusable.into());
    }
    // From here on this device could open every wrap to this key: say so even if the server doesn't.
    self.note_org_key_used(&request.org_public_key)?;
    let unwrapper =
      OrgRecoveryWrapper::for_unwrapping(secret).map_err(|_| OrgRecoveryRefusal::SharesUnusable)?;
    let wrapped = decode_wrapped_keys(material.wrapped_backup_keys.as_slice())
      .map_err(|_| OrgRecoveryRefusal::SharesUnusable)?
      .into_iter()
      .find(|wrapped| wrapped.method() == WrapMethod::OrgRecovery)
      .ok_or(OrgRecoveryRefusal::SharesUnusable)?;
    let backup_key = unwrapper
      .unwrap_key(confirmed.request().user_id(), &wrapped)
      .map_err(|_| OrgRecoveryRefusal::SharesUnusable)?;
    let sealed = confirmed
      .seal_backup_key(&backup_key)
      .map_err(|error| CoreError::Corrupt(error.to_string()))?;
    self
      .api
      .put_recovery_result(
        request.id,
        &RecoveryResultPayload {
          sealed_backup_key: Base64Bytes::new(sealed),
        },
      )
      .await?;
    tracing::info!(request_id = %request.id, "delivered the backup key of an organization recovery");
    Ok(())
  }

  /// Whether this user may take part in the recovery at all, by the signed roster and policy.
  fn ensure_may_approve(&self, request: &RecoveryRequestResponse) -> Result<(), CoreError> {
    let workspace = self.workspace()?;
    let me = self.account.user_id;
    if !self.is_fresh_admin(&workspace, me) {
      return Err(CoreError::NotAnAdmin(me));
    }
    if request.user.id == me {
      return Err(OrgRecoveryRefusal::OwnRequest.into());
    }
    if !workspace.covers_org_recovery(request.user.id, &request.user.kind) {
      return Err(OrgRecoveryRefusal::NotCovered.into());
    }
    if !workspace.knows_org_recovery_key(&request.org_public_key) {
      return Err(OrgRecoveryRefusal::UnknownOrgKey.into());
    }
    Ok(())
  }

  /// Remembers that somebody may know the secret of `org_key`, so the console asks for a renewal.
  /// Only for the roster's current key: a recovery with an earlier one, kept for people still
  /// wrapped to it, must not replace what is known about the current key.
  fn note_org_key_used(&self, org_key: &Base64Bytes) -> Result<(), CoreError> {
    if self.workspace()?.roster.maybe_org_recovery_key.as_ref() == Some(org_key) {
      records::put_json(&self.store, Table::Account, USED_KEY_KEY, org_key)?;
    }
    Ok(())
  }

  /// This device's share of `org_key`, opened. It stays on the server, sealed to the device.
  async fn own_org_share(&self, org_key: &Base64Bytes) -> Result<OrgRecoveryShare, CoreError> {
    let listed = self.api.my_org_recovery_shares().await?;
    listed
      .shares
      .iter()
      .filter(|share| share.device_id == self.account.device_id && share.org_public_key == *org_key)
      .find_map(|share| {
        OrgRecoveryShare::open_on_device(&self.account.device, share.sealed.as_slice())
          .inspect_err(|error| tracing::warn!(%error, "the share sealed to this device doesn't open"))
          .ok()
      })
      .ok_or_else(|| OrgRecoveryRefusal::NoShare.into())
  }

  fn build_overview(
    &self,
    workspace: &WorkspaceState,
    requests: Vec<RecoveryRequestResponse>,
    status: &OrgRecoveryStatusResponse,
    approvals: &[RecoveryApprovalRecord],
  ) -> Result<OrgRecoveryOverview, CoreError> {
    let policy = &workspace.policy.org_recovery;
    let mut requests: Vec<OpenRecoveryRequest> = requests
      .into_iter()
      .map(|request| OpenRecoveryRequest {
        standing: self.standing(workspace, &request, status, approvals),
        id: request.id,
        created_at: request.created_at,
        expires_at: request.expires_at,
        approved_by: request
          .approvals
          .iter()
          .map(|approval| approval.admin_id)
          .collect(),
        required_approvals: request.required_approvals,
        user: request.user,
      })
      .collect();
    requests.sort_by_key(|request| request.created_at);
    Ok(OrgRecoveryOverview {
      is_enabled: policy.is_enabled_for_members || policy.is_enabled_for_guests,
      approvals_required: policy.approvals(),
      admin_count: u32::try_from(workspace.admins().count()).unwrap_or(u32::MAX),
      is_owner: self.is_verified_owner(workspace),
      setup: self.setup_state(workspace, status)?,
      requests,
      people: Vec::new(),
    })
  }

  /// The summaries of the admins the console names who share no conversation with this one. Asked
  /// for once each; without an answer the console shows the ID until the next read.
  async fn unknown_admins(
    &self,
    workspace: &WorkspaceState,
    status: &OrgRecoveryStatusResponse,
    overview: &OrgRecoveryOverview,
  ) -> Result<Vec<UserSummary>, CoreError> {
    let mut named: BTreeSet<UserId> = workspace.admins().collect();
    named.extend(
      status
        .keys
        .iter()
        .flat_map(|key| &key.holders)
        .map(|holder| holder.admin_id),
    );
    named.extend(overview.requests.iter().flat_map(|request| &request.approved_by));
    let known = org_recovery_overview(&self.store)?.map_or_else(Vec::new, |before| before.people);
    let mut people = Vec::new();
    for user in named {
      if self.store.get(Table::Users, &user.to_string())?.is_some() {
        continue;
      }
      if let Some(summary) = known.iter().find(|summary| summary.id == user) {
        people.push(summary.clone());
        continue;
      }
      match self.api.user(user).await {
        Ok(summary) => people.push(summary),
        Err(error) => tracing::debug!(%error, "an admin's name is not known yet"),
      }
    }
    Ok(people)
  }

  /// Which org key is the organization's says the signed roster; who holds shares of it, the server.
  fn setup_state(
    &self,
    workspace: &WorkspaceState,
    status: &OrgRecoveryStatusResponse,
  ) -> Result<OrgRecoverySetupState, CoreError> {
    let Some(org_key) = &workspace.roster.maybe_org_recovery_key else {
      return Ok(OrgRecoverySetupState::NotSetUp);
    };
    let approvals = workspace.policy.org_recovery.approvals();
    let maybe_key = status.keys.iter().find(|key| key.org_public_key == *org_key);
    let listed = maybe_key.map_or(&[][..], |key| key.holders.as_slice());
    let holding: BTreeSet<UserId> = listed.iter().map(|holder| holder.admin_id).collect();
    let (holders, former): (Vec<UserId>, Vec<UserId>) =
      holding.iter().partition(|user| workspace.is_admin(**user));
    let missing: Vec<UserId> = workspace
      .admins()
      .filter(|admin| !holding.contains(admin))
      .collect();
    let used_here: Option<Base64Bytes> = records::get_json(&self.store, Table::Account, USED_KEY_KEY)?;
    let mut renewal = Vec::new();
    if maybe_key.is_some_and(|key| key.maybe_opened_at.is_some()) || used_here.as_ref() == Some(org_key) {
      renewal.push(RenewalReason::Used);
    }
    if holders.len() < usize::from(maybe_key.map_or(approvals, |key| key.threshold)) {
      renewal.push(RenewalReason::TooFewHolders);
    }
    if !former.is_empty() {
      renewal.push(RenewalReason::FormerAdmins { users: former });
    }
    if maybe_key.is_some_and(|key| key.threshold != approvals) {
      renewal.push(RenewalReason::ApprovalsChanged);
    }
    if !missing.is_empty() {
      renewal.push(RenewalReason::AdminsWithoutShare { users: missing });
    }
    Ok(OrgRecoverySetupState::SetUp {
      is_held_here: listed
        .iter()
        .any(|holder| holder.device_id == self.account.device_id),
      holders,
      protected_count: maybe_key.map_or(0, |key| key.protected_count),
      renewal,
    })
  }

  fn standing(
    &self,
    workspace: &WorkspaceState,
    request: &RecoveryRequestResponse,
    status: &OrgRecoveryStatusResponse,
    approvals: &[RecoveryApprovalRecord],
  ) -> RecoveryStanding {
    let me = self.account.user_id;
    if request.user.id == me {
      return RecoveryStanding::Own;
    }
    let maybe_mine = approvals
      .iter()
      .find(|approval| approval.request_id == request.id);
    if maybe_mine.is_some_and(|approval| approval.is_failed) {
      return RecoveryStanding::Failed;
    }
    if request.status == RecoveryRequestStatus::Approved {
      return RecoveryStanding::Unlocking;
    }
    if is_approved_by(request, me) {
      return RecoveryStanding::Approved;
    }
    if maybe_mine.is_some() {
      return RecoveryStanding::Sending;
    }
    if !workspace.covers_org_recovery(request.user.id, &request.user.kind) {
      return RecoveryStanding::NotCovered;
    }
    let is_held_here = status
      .keys
      .iter()
      .filter(|key| key.org_public_key == request.org_public_key)
      .flat_map(|key| &key.holders)
      .any(|holder| holder.device_id == self.account.device_id);
    if is_held_here && workspace.knows_org_recovery_key(&request.org_public_key) {
      RecoveryStanding::CanApprove
    } else {
      RecoveryStanding::NoShare
    }
  }

  fn org_recovery_approvals(&self) -> Result<Vec<RecoveryApprovalRecord>, CoreError> {
    Ok(records::get_json(&self.store, Table::Account, APPROVALS_KEY)?.unwrap_or_default())
  }

  fn save_org_recovery_approvals(&self, approvals: &[RecoveryApprovalRecord]) -> Result<(), CoreError> {
    if self.org_recovery_approvals()? == approvals {
      return Ok(());
    }
    records::put_json(&self.store, Table::Account, APPROVALS_KEY, &approvals)
  }

  /// Not an admin (any more): nothing of it stays on this device.
  fn forget_org_recovery(&self) -> Result<(), CoreError> {
    if org_recovery_overview(&self.store)?.is_some() {
      self.store.delete(Table::Unread, OVERVIEW_KEY)?;
    }
    if !self.org_recovery_approvals()?.is_empty() {
      self.store.delete(Table::Account, APPROVALS_KEY)?;
    }
    Ok(())
  }
}

/// Whether the recovery can't go on from this device: another key than the one confirmed here, or
/// shares that open nothing. The person has to ask again.
fn is_final(error: &CoreError) -> bool {
  matches!(
    error,
    CoreError::OrgRecovery(
      OrgRecoveryRefusal::CodeMismatch
        | OrgRecoveryRefusal::UnknownOrgKey
        | OrgRecoveryRefusal::NoShare
        | OrgRecoveryRefusal::SharesUnusable
    )
  )
}

fn is_approved_by(request: &RecoveryRequestResponse, admin: UserId) -> bool {
  request
    .approvals
    .iter()
    .any(|approval| approval.admin_id == admin)
}

/// The request with the key the server shows, confirmed by the code the person read out.
fn confirm(request: &RecoveryRequestResponse, code: &str) -> Result<ConfirmedRecoveryRequest, CoreError> {
  let key = <[u8; 32]>::try_from(request.request_public_key.as_slice())
    .map_err(|_| CoreError::Corrupt("bad recovery request key".into()))?;
  recovery_request(
    request.id,
    request.user.id,
    RecoveryRequestPublicKey::from_bytes(key),
  )
  .confirm(code)
  .map_err(|_| OrgRecoveryRefusal::CodeMismatch.into())
}

/// [`confirm`] for a request approved here earlier: it must still be the very request, with the key,
/// the person and the org key the admin approved.
fn confirm_again(
  request: &RecoveryRequestResponse,
  approval: &RecoveryApprovalRecord,
) -> Result<ConfirmedRecoveryRequest, CoreError> {
  if request.request_public_key != approval.request_public_key
    || request.user.id != approval.user_id
    || request.org_public_key != approval.org_public_key
  {
    return Err(OrgRecoveryRefusal::CodeMismatch.into());
  }
  confirm(request, &approval.code)
}
