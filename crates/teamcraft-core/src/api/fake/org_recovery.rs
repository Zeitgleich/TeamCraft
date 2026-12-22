//! The fake server's organization recovery (e2ee.md §6.3.1): shares per org key, requests with
//! approvals, and the relayed sealed material, with the server's rules, kept in memory for the
//! core's tests. The `serve_*` switches are what a hostile server would do.

use std::collections::BTreeMap;

use teamcraft_crypto::org_recovery::{RecoveryRequestPublicKey, org_key_of_wrap_list};
use teamcraft_proto::{
  ApproveRecoveryRequest, Base64Bytes, CreateRecoveryRequest, DeviceId, ErrorCode, GatewayEvent,
  KeyBagResponse, ListRecoveryRequestsResponse, OrgRecoveryKeyStatus, OrgRecoverySharesResponse,
  OrgRecoveryStatusResponse, OwnRecoveryShare, PutOrgRecoverySharesRequest, PutRecoveryShareRequest,
  RecoveryApproval, RecoveryMaterialResponse, RecoveryRequestId, RecoveryRequestResponse,
  RecoveryRequestStatus, RecoveryResultPayload, RecoveryShare, RecoveryShareHolder, UnixMillis, UserId,
};

use super::{FakeServer, FakeServerApi, State};
use crate::api::ApiError;
use crate::client::OrgRecoveryRequestApi;

const REQUEST_TTL_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Default)]
pub(super) struct OrgRecovery {
  keys: Vec<StoredKey>,
  requests: BTreeMap<RecoveryRequestId, StoredRequest>,
  /// How many admins the server asks for; the tests' policies ask for two.
  maybe_required: Option<u32>,
  /// A hostile server's request keys, shown to admins instead of the recovering device's.
  swapped_keys: BTreeMap<RecoveryRequestId, [u8; 32]>,
}

struct StoredKey {
  version: u64,
  org_key: Base64Bytes,
  threshold: u8,
  shares: Vec<(DeviceId, UserId, Base64Bytes)>,
  created_at: UnixMillis,
  maybe_opened_at: Option<UnixMillis>,
}

struct StoredRequest {
  response: RecoveryRequestResponse,
  shares: Vec<RecoveryShare>,
  maybe_result: Option<Base64Bytes>,
}

impl FakeServer {
  /// The hostile server shows admins `key` as the request's key.
  pub fn swap_recovery_request_key(&self, id: RecoveryRequestId, key: [u8; 32]) {
    self.lock().org_recovery.swapped_keys.insert(id, key);
  }

  /// The hostile server names `key` as the org key of the request.
  pub fn claim_recovery_org_key(&self, id: RecoveryRequestId, key: [u8; 32]) {
    if let Some(request) = self.lock().org_recovery.requests.get_mut(&id) {
      request.response.org_public_key = Base64Bytes::new(key.to_vec());
    }
  }

  /// The hostile server takes `count` approvals for enough.
  pub fn require_recovery_approvals(&self, count: u32) {
    self.lock().org_recovery.maybe_required = Some(count);
  }

  /// The key versions there are shares of, newest first.
  pub fn org_recovery_versions(&self) -> Vec<u64> {
    let state = self.lock();
    state
      .org_recovery
      .keys
      .iter()
      .rev()
      .map(|key| key.version)
      .collect()
  }

  /// The request as stored, whatever its state.
  pub fn recovery_request_of(&self, id: RecoveryRequestId) -> Option<RecoveryRequestResponse> {
    let state = self.lock();
    state
      .org_recovery
      .requests
      .get(&id)
      .map(|request| request.response.clone())
  }
}

impl State {
  fn require_recovery_admin(&self, me: UserId) -> Result<(), ApiError> {
    if self.admins.contains(&me) {
      Ok(())
    } else {
      Err(ApiError::status(
        403,
        ErrorCode::Forbidden,
        "only admins can do that",
      ))
    }
  }

  fn publish_recovery(&mut self, id: RecoveryRequestId, user: UserId) {
    let mut audience: Vec<UserId> = self.admins.iter().copied().collect();
    audience.push(user);
    self.publish(audience, &GatewayEvent::OrgRecoveryUpdate { request_id: id });
  }

  fn open_recovery(&mut self, id: RecoveryRequestId) -> Result<&mut StoredRequest, ApiError> {
    self
      .org_recovery
      .requests
      .get_mut(&id)
      .filter(|request| is_open(&request.response))
      .ok_or_else(|| conflict("the request is not open"))
  }

  fn org_wrap_key_of(&self, user: UserId) -> Option<Base64Bytes> {
    let bag: &KeyBagResponse = self.key_bags.get(&user)?;
    org_key_of_wrap_list(bag.wrapped_backup_keys.as_slice())
      .map(|key| Base64Bytes::new(key.as_bytes().to_vec()))
  }

  pub(super) fn hide_org_key_use(&mut self) {
    for key in &mut self.org_recovery.keys {
      key.maybe_opened_at = None;
    }
  }

  pub(super) fn put_org_recovery_shares(
    &mut self,
    me: UserId,
    request: &PutOrgRecoverySharesRequest,
  ) -> Result<(), ApiError> {
    self.require_recovery_admin(me)?;
    let current = self.org_recovery.keys.last().map_or(0, |key| key.version);
    if request.key_version <= current {
      return Err(ApiError::status(
        409,
        ErrorCode::VersionConflict,
        "stale key version",
      ));
    }
    let mut shares = Vec::new();
    for share in &request.shares {
      let owner = self
        .devices
        .get(&share.device_id)
        .map(|device| device.user)
        .filter(|user| self.admins.contains(user))
        .ok_or_else(|| ApiError::status(400, ErrorCode::InvalidRequest, "not an admin's device"))?;
      shares.push((share.device_id, owner, share.sealed.clone()));
    }
    let used: Vec<Base64Bytes> = self
      .key_bags
      .keys()
      .filter_map(|user| self.org_wrap_key_of(*user))
      .collect();
    self.org_recovery.keys.retain(|key| {
      used.contains(&key.org_key) || request.maybe_keep_org_public_key.as_ref() == Some(&key.org_key)
    });
    let created_at = UnixMillis(self.now_ms());
    self.org_recovery.keys.push(StoredKey {
      version: request.key_version,
      org_key: request.org_public_key.clone(),
      threshold: request.threshold,
      shares,
      created_at,
      maybe_opened_at: None,
    });
    Ok(())
  }

  pub(super) fn my_org_recovery_shares(&self, me: UserId) -> Result<OrgRecoverySharesResponse, ApiError> {
    self.require_recovery_admin(me)?;
    let shares = self
      .org_recovery
      .keys
      .iter()
      .flat_map(|key| {
        key
          .shares
          .iter()
          .filter(|(_, admin, _)| *admin == me)
          .map(|(device, _, sealed)| OwnRecoveryShare {
            device_id: *device,
            key_version: key.version,
            org_public_key: key.org_key.clone(),
            sealed: sealed.clone(),
          })
      })
      .collect();
    Ok(OrgRecoverySharesResponse { shares })
  }

  pub(super) fn org_recovery_status(&self, me: UserId) -> Result<OrgRecoveryStatusResponse, ApiError> {
    self.require_recovery_admin(me)?;
    let keys = self
      .org_recovery
      .keys
      .iter()
      .rev()
      .map(|key| OrgRecoveryKeyStatus {
        key_version: key.version,
        org_public_key: key.org_key.clone(),
        threshold: key.threshold,
        created_at: key.created_at,
        holders: key
          .shares
          .iter()
          .filter(|(device, _, _)| self.devices.contains_key(device))
          .map(|(device_id, admin_id, _)| RecoveryShareHolder {
            admin_id: *admin_id,
            device_id: *device_id,
          })
          .collect(),
        protected_count: u32::try_from(
          self
            .key_bags
            .keys()
            .filter(|user| self.org_wrap_key_of(**user).as_ref() == Some(&key.org_key))
            .count(),
        )
        .unwrap_or(u32::MAX),
        maybe_opened_at: key.maybe_opened_at,
      })
      .collect();
    Ok(OrgRecoveryStatusResponse { keys })
  }

  pub(super) fn open_recovery_requests(&self, me: UserId) -> Result<ListRecoveryRequestsResponse, ApiError> {
    self.require_recovery_admin(me)?;
    let requests = self
      .org_recovery
      .requests
      .values()
      .filter(|request| is_open(&request.response))
      .map(|request| {
        let mut shown = request.response.clone();
        if let Some(key) = self.org_recovery.swapped_keys.get(&shown.id) {
          shown.request_public_key = Base64Bytes::new(key.to_vec());
          shown.fingerprint = RecoveryRequestPublicKey::from_bytes(*key).fingerprint();
        }
        shown
      })
      .collect();
    Ok(ListRecoveryRequestsResponse { requests })
  }

  pub(super) fn approve_recovery(
    &mut self,
    me: UserId,
    id: RecoveryRequestId,
    body: &ApproveRecoveryRequest,
  ) -> Result<RecoveryRequestResponse, ApiError> {
    self.require_recovery_admin(me)?;
    let now = UnixMillis(self.now_ms());
    let request = &mut self.open_recovery(id)?.response;
    if request.user.id == me {
      return Err(ApiError::status(403, ErrorCode::Forbidden, "not your own"));
    }
    if request.status != RecoveryRequestStatus::Pending
      || request.approvals.iter().any(|approval| approval.admin_id == me)
    {
      return Err(conflict("approved already"));
    }
    request.approvals.push(RecoveryApproval {
      admin_id: me,
      device_id: body.device_id,
      approved_at: now,
    });
    if request.approvals.len() >= request.required_approvals as usize {
      request.status = RecoveryRequestStatus::Approved;
      request.maybe_combining_admin_id = Some(me);
      request.maybe_combining_device_id = Some(body.device_id);
    }
    let answer = request.clone();
    self.publish_recovery(id, answer.user.id);
    Ok(answer)
  }

  pub(super) fn deny_recovery(&mut self, me: UserId, id: RecoveryRequestId) -> Result<(), ApiError> {
    self.require_recovery_admin(me)?;
    let request = &mut self.open_recovery(id)?.response;
    request.status = RecoveryRequestStatus::Denied;
    let user = request.user.id;
    self.publish_recovery(id, user);
    Ok(())
  }

  pub(super) fn put_recovery_share(
    &mut self,
    me: UserId,
    id: RecoveryRequestId,
    body: &PutRecoveryShareRequest,
  ) -> Result<(), ApiError> {
    let request = self.open_recovery(id)?;
    if request.response.status != RecoveryRequestStatus::Approved {
      return Err(conflict("the request is not waiting for shares"));
    }
    request.shares.retain(|share| share.from_admin_id != me);
    request.shares.push(RecoveryShare {
      from_admin_id: me,
      sealed: body.sealed.clone(),
    });
    request.response.shares_received = u32::try_from(request.shares.len()).unwrap_or(u32::MAX);
    let user = request.response.user.id;
    self.publish_recovery(id, user);
    Ok(())
  }

  pub(super) fn recovery_material(
    &mut self,
    me: UserId,
    id: RecoveryRequestId,
  ) -> Result<RecoveryMaterialResponse, ApiError> {
    let now = UnixMillis(self.now_ms());
    let request = self.open_recovery(id)?;
    if request.response.maybe_combining_admin_id != Some(me) {
      return Err(ApiError::status(
        403,
        ErrorCode::Forbidden,
        "only the combining admin",
      ));
    }
    if request.shares.len() + 1 < request.response.required_approvals as usize {
      return Err(conflict("shares are missing"));
    }
    let (user, shares, org_key) = (
      request.response.user.id,
      request.shares.clone(),
      request.response.org_public_key.clone(),
    );
    for key in &mut self.org_recovery.keys {
      if key.org_key == org_key {
        key.maybe_opened_at = Some(now);
      }
    }
    let bag = self
      .key_bags
      .get(&user)
      .ok_or_else(|| ApiError::status(404, ErrorCode::KeyBagNotFound, "no key bag"))?;
    Ok(RecoveryMaterialResponse {
      wrapped_backup_keys: bag.wrapped_backup_keys.clone(),
      shares,
    })
  }

  pub(super) fn put_recovery_result(
    &mut self,
    me: UserId,
    id: RecoveryRequestId,
    body: &RecoveryResultPayload,
  ) -> Result<(), ApiError> {
    let request = self.open_recovery(id)?;
    if request.response.maybe_combining_admin_id != Some(me) {
      return Err(ApiError::status(
        403,
        ErrorCode::Forbidden,
        "only the combining admin",
      ));
    }
    request.maybe_result = Some(body.sealed_backup_key.clone());
    request.response.has_result = true;
    request.response.status = RecoveryRequestStatus::Completed;
    let user = request.response.user.id;
    self.publish_recovery(id, user);
    Ok(())
  }
}

impl OrgRecoveryRequestApi for FakeServerApi {
  async fn create_recovery_request(
    &self,
    request: &CreateRecoveryRequest,
  ) -> Result<RecoveryRequestResponse, ApiError> {
    self.with(|state, me| {
      let org_key = state
        .org_wrap_key_of(me)
        .ok_or_else(|| conflict("no organization wrap"))?;
      let threshold = state
        .org_recovery
        .keys
        .iter()
        .find(|key| key.org_key == org_key)
        .map(|key| u32::from(key.threshold))
        .ok_or_else(|| conflict("recovery is not set up"))?;
      let key = <[u8; 32]>::try_from(request.request_public_key.as_slice())
        .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "bad request key"))?;
      let now = state.now_ms();
      let response = RecoveryRequestResponse {
        id: state.next_id(),
        user: state.user(me)?.clone(),
        fingerprint: RecoveryRequestPublicKey::from_bytes(key).fingerprint(),
        request_public_key: request.request_public_key.clone(),
        org_public_key: org_key,
        status: RecoveryRequestStatus::Pending,
        created_at: UnixMillis(now),
        expires_at: UnixMillis(now + REQUEST_TTL_MS),
        required_approvals: state.org_recovery.maybe_required.unwrap_or(threshold),
        approvals: Vec::new(),
        maybe_combining_admin_id: None,
        maybe_combining_device_id: None,
        shares_received: 0,
        has_result: false,
      };
      state.org_recovery.requests.insert(
        response.id,
        StoredRequest {
          response: response.clone(),
          shares: Vec::new(),
          maybe_result: None,
        },
      );
      state.publish_recovery(response.id, me);
      Ok(response)
    })
  }

  async fn recovery_request(&self, id: RecoveryRequestId) -> Result<RecoveryRequestResponse, ApiError> {
    self.with(|state, _| {
      state
        .org_recovery
        .requests
        .get(&id)
        .map(|request| request.response.clone())
        .ok_or_else(|| ApiError::status(404, ErrorCode::RecoveryRequestNotFound, "no such request"))
    })
  }

  async fn recovery_result(&self, id: RecoveryRequestId) -> Result<RecoveryResultPayload, ApiError> {
    self.with(|state, _| {
      state
        .org_recovery
        .requests
        .get(&id)
        .and_then(|request| request.maybe_result.clone())
        .map(|sealed_backup_key| RecoveryResultPayload { sealed_backup_key })
        .ok_or_else(|| conflict("the result is not ready"))
    })
  }

  async fn cancel_recovery_request(&self, id: RecoveryRequestId) -> Result<(), ApiError> {
    self.with(|state, me| {
      state.open_recovery(id)?.response.status = RecoveryRequestStatus::Cancelled;
      state.publish_recovery(id, me);
      Ok(())
    })
  }

  async fn stored_wrapped_keys(&self) -> Result<Vec<u8>, ApiError> {
    self.with(|state, me| {
      state
        .key_bags
        .get(&me)
        .map(|bag| bag.wrapped_backup_keys.as_slice().to_vec())
        .ok_or_else(|| ApiError::status(404, ErrorCode::KeyBagNotFound, "no key bag"))
    })
  }
}

fn is_open(request: &RecoveryRequestResponse) -> bool {
  matches!(
    request.status,
    RecoveryRequestStatus::Pending | RecoveryRequestStatus::Approved
  )
}

fn conflict(message: &str) -> ApiError {
  ApiError::status(409, ErrorCode::Conflict, message)
}
