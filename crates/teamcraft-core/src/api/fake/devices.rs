//! The fake server's devices, keys, key bags, linking and push.

use std::collections::HashSet;

use teamcraft_proto::{
  ApproveRecoveryRequest, Base64Bytes, ClaimKeyPackagesRequest, ClaimKeyPackagesResponse, ClaimedKeyPackage,
  ConfirmIdentityResetRequest, CreateDeviceLinkRequest, DeviceId, DeviceLinkClosedReason, DeviceLinkRequest,
  DeviceListResponse, DevicePushHealth, DeviceResponse, ErrorCode, GatewayEvent, GatewayInfoResponse,
  GatewayLimits, GatewayTokenKey, IdentityKeyResponse, IdentityResetId, KeyBagResponse,
  KeyPackageStatusResponse, ListDevicesResponse, NotificationSettings, PushDeliveryCounts,
  PushGatewayBinding, PushGatewayResponse, PushHealthResponse, PushKind, PushMode, PushProvider,
  PutDeviceListRequest, PutKeyBagRequest, PutRecoveryShareRequest, RecoveryRequestId,
  RecoveryRequestResponse, RecoveryResultPayload, RegisterDeviceRequest, RegisterPushRequest,
  RendezvousServerMessage, StartIdentityResetRequest, TestPushOutcome, TestPushResponse, UnixMillis,
  UpdateDeviceRequest, UploadIdentityKeyRequest, UploadKeyPackagesRequest, UserId,
};

use super::{
  Device, FAKE_GATEWAY_TOKEN_SEED, FakeLinkRequest, FakeServer, FakeServerApi, KEY_PACKAGE_MIN_VALIDITY_MS,
  KeyBagUploadFailure, State, StoredKeyPackage,
};
use crate::api::{ApiError, RendezvousFrame};
use crate::clock::{Clock, SystemClock};

impl FakeServer {
  /// The user's reads of registered devices (`GET /users/{id}/devices`) answer only after `delay`.
  pub fn delay_user_devices(&self, user: UserId, delay: std::time::Duration) {
    self.lock().user_device_delays.insert(user, delay);
  }

  /// While set, the user's reads of registered devices are refused with 403, a refusal that a
  /// retry doesn't change.
  pub fn refuse_user_devices(&self, user: UserId, is_refusing: bool) {
    let mut state = self.lock();
    if is_refusing {
      state.user_device_refusals.insert(user);
    } else {
      state.user_device_refusals.remove(&user);
    }
  }

  /// Hands the next registered device the ID `id` (of another device), as a malicious server might.
  pub fn force_next_device_id(&self, id: DeviceId) {
    self.lock().maybe_forced_device_id = Some(id);
  }

  /// The user's devices that are not revoked.
  pub fn active_devices(&self, user: UserId) -> Vec<DeviceId> {
    self
      .lock()
      .devices_of(user)
      .map(|device| device.response.id)
      .collect()
  }

  pub fn identity_key_of(&self, user: UserId) -> Option<IdentityKeyResponse> {
    self.lock().identity_keys.get(&user).cloned()
  }

  /// Drops the user's key bag, as on a server where an older client enrolled without one.
  pub fn forget_key_bag(&self, user: UserId) {
    self.lock().key_bags.remove(&user);
  }

  pub fn replace_identity_key(&self, user: UserId, public_key: Vec<u8>) {
    if let Some(entry) = self.lock().identity_keys.get_mut(&user) {
      entry.public_key = Base64Bytes::new(public_key);
    }
  }

  /// Forgets a user's identity key, so the server answers "not found" as a lying server would.
  pub fn forget_identity_key(&self, user: UserId) {
    self.lock().identity_keys.remove(&user);
  }

  /// From now on `PUT /me/status` answers 403, as with custom statuses switched off.
  /// Key bags above this size are refused from now on, like `limits.max_key_bag_bytes`.
  pub fn limit_key_bags(&self, maybe_max_bytes: Option<usize>) {
    self.lock().maybe_max_key_bag_bytes = maybe_max_bytes;
  }

  /// The next key bag upload fails as `failure` says (an interrupted upload).
  pub fn fail_next_key_bag_upload(&self, failure: KeyBagUploadFailure) {
    self.lock().maybe_key_bag_upload_failure = Some(failure);
  }

  /// What `GET /me/notification-settings` answers for the user from now on.
  pub fn set_notification_settings(&self, user: UserId, settings: NotificationSettings) {
    self.lock().notification_settings.insert(user, settings);
  }

  /// Revokes a device, as the device list or an admin would, and announces it like the server.
  pub fn revoke_device(&self, user: UserId, device: DeviceId) {
    self.lock().revoke_device(user, device);
  }

  /// The next key package upload is stored, but the answer never reaches the client.
  pub fn lose_next_key_package_answer(&self) {
    self.lock().key_package_answers_to_lose += 1;
  }

  /// The next lookup of `user`'s identity key (by anyone) fails with a network error.
  pub fn fail_next_identity_lookup(&self, user: UserId) {
    self.lock().failing_identity_lookups.insert(user);
  }

  /// From now on revoked devices stay listed and keep their key packages (a stale server).
  pub fn ignore_revocations(&self) {
    self.lock().is_ignoring_revocations = true;
  }

  /// Replaces the device's regular key packages with garbage, as a broken or malicious server
  /// could.
  pub fn corrupt_key_packages(&self, device: DeviceId) {
    if let Some(packages) = self.lock().key_packages.get_mut(&device) {
      for package in &mut packages.regular {
        package.bytes = Base64Bytes::new(b"not a key package".to_vec());
      }
    }
  }

  /// Regular key packages the device has on the server, expired or not.
  pub fn stored_key_packages(&self, device: DeviceId) -> usize {
    self
      .lock()
      .key_packages
      .get(&device)
      .map_or(0, |packages| packages.regular.len())
  }

  /// Serves `list` as the user's device list, as a server holding back a newer one would.
  pub fn serve_device_list(&self, user: UserId, list: DeviceListResponse) {
    self.lock().device_lists.insert(user, list);
  }

  pub fn device_list_of(&self, user: UserId) -> Option<DeviceListResponse> {
    self.lock().device_lists.get(&user).cloned()
  }

  /// Forgets the user's signed device list, as a server that lost it (or never kept one) would.
  pub fn forget_device_list(&self, user: UserId) {
    self.lock().device_lists.remove(&user);
  }

  /// Forgets that org keys were used, as a server that keeps it from the admins would.
  pub fn hide_org_key_use(&self) {
    self.lock().hide_org_key_use();
  }

  /// The devices that replaced their whole key package stock so far, in order (e2ee.md §4.6.2,
  /// "Older clients").
  pub fn stock_replacements(&self) -> Vec<DeviceId> {
    self.lock().stock_replacements.clone()
  }

  /// The regular key packages a device has on the server, unused.
  pub fn key_package_count(&self, device: DeviceId) -> usize {
    self
      .lock()
      .key_packages
      .get(&device)
      .map_or(0, |packages| packages.regular.len())
  }

  /// A user's wrapped backup keys, as the (still missing) recovery endpoint would hand them to the
  /// approving admins.
  pub fn wrapped_backup_keys_of(&self, user: UserId) -> Option<Vec<u8>> {
    self
      .lock()
      .key_bags
      .get(&user)
      .map(|bag| bag.wrapped_backup_keys.as_slice().to_vec())
  }

  /// The key bag stored for a user.
  pub fn key_bag_of(&self, user: UserId) -> Option<KeyBagResponse> {
    self.lock().key_bags.get(&user).cloned()
  }

  /// Serves `bag` as the user's key bag with a newer version number, as a server rolling back to
  /// an older upload (or swapping the wrapped keys) would.
  pub fn serve_key_bag(&self, user: UserId, mut bag: KeyBagResponse) {
    let mut state = self.lock();
    bag.version = state.key_bags.get(&user).map_or(1, |current| current.version + 1);
    state.key_bags.insert(user, bag);
  }

  /// The push registration of a device (to seal wake-ups in tests).
  pub fn push_registration(&self, device: DeviceId) -> Option<RegisterPushRequest> {
    self.lock().push_registrations.get(&device).cloned()
  }

  /// Forgets a device's push registration, as the server does when a push service calls it gone.
  pub fn forget_push_registration(&self, device: DeviceId) {
    self.lock().push_registrations.remove(&device);
  }

  /// Makes the server send through a push gateway (apps then seal their device tokens).
  pub fn set_push_gateway(&self, maybe_binding: Option<PushGatewayBinding>) {
    self.lock().push_gateway = maybe_binding;
  }

  /// The public key the fake gateway publishes (any fixed key; tests open sealed tokens with
  /// [`FAKE_GATEWAY_TOKEN_SEED`]).
  pub fn gateway_token_public_key() -> [u8; 32] {
    teamcraft_crypto::push_gateway::token_public_key(&FAKE_GATEWAY_TOKEN_SEED).unwrap_or([0; 32])
  }

  /// The gateway URLs the revocations went to.
  pub fn revoked_gateway_urls(&self) -> Vec<String> {
    self.lock().revoked_gateway_urls.clone()
  }

  /// Sealed tokens revoked so far.
  pub fn revoked_gateway_tokens(&self) -> Vec<Vec<u8>> {
    self.lock().revoked_gateway_tokens.clone()
  }
}

impl FakeServerApi {
  pub(super) async fn answer_start_identity_reset(
    &self,
    user: UserId,
    request: &StartIdentityResetRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| state.start_identity_reset(me, user, request))
  }

  pub(super) async fn answer_confirm_identity_reset(
    &self,
    _user: UserId,
    reset: IdentityResetId,
    request: &ConfirmIdentityResetRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| state.confirm_identity_reset(me, reset, request))
  }

  pub(super) async fn answer_approve_recovery(
    &self,
    id: RecoveryRequestId,
    request: &ApproveRecoveryRequest,
  ) -> Result<RecoveryRequestResponse, ApiError> {
    self.with(|state, me| state.approve_recovery(me, id, request))
  }

  pub(super) async fn answer_put_recovery_share(
    &self,
    id: RecoveryRequestId,
    request: &PutRecoveryShareRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| state.put_recovery_share(me, id, request))
  }

  pub(super) async fn answer_put_recovery_result(
    &self,
    id: RecoveryRequestId,
    request: &RecoveryResultPayload,
  ) -> Result<(), ApiError> {
    self.with(|state, me| state.put_recovery_result(me, id, request))
  }

  pub(super) async fn answer_register_device(
    &self,
    request: &RegisterDeviceRequest,
  ) -> Result<DeviceResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_may_set_up(me)?;
      let id = match state.maybe_forced_device_id.take() {
        Some(forced) => forced,
        None => state.next_id(),
      };
      let response = DeviceResponse {
        id,
        name: request.name.clone(),
        public_key: request.public_key.clone(),
        cross_signature: request.cross_signature.clone(),
        maybe_push_provider: None,
        created_at: UnixMillis(0),
      };
      state.devices.insert(
        id,
        Device {
          user: me,
          response: response.clone(),
        },
      );
      // A device needs a sign-in.
      if let Some(user) = state.users.get_mut(&me) {
        user.is_awaiting_first_sign_in = false;
      }
      // Like the server: everybody sharing a conversation, and the user's other devices.
      let mut audience = state.users_sharing_conversation(me);
      audience.insert(me);
      state.publish(
        audience,
        &GatewayEvent::DeviceAdd {
          user_id: me,
          device_id: id,
        },
      );
      Ok(response)
    })
  }

  pub(super) async fn answer_list_user_devices(&self, user: UserId) -> Result<ListDevicesResponse, ApiError> {
    let maybe_delay = self.server.lock().user_device_delays.get(&self.user).copied();
    if let Some(delay) = maybe_delay {
      crate::platform::sleep(delay).await;
    }
    self.with(|state, me| {
      if state.user_device_refusals.contains(&me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "not allowed"));
      }
      Ok(ListDevicesResponse {
        devices: state
          .devices_of(user)
          .map(|device| {
            // Like the server: other users get the keys, not the name or the push service.
            if user == me {
              device.response.clone()
            } else {
              DeviceResponse {
                name: String::new(),
                maybe_push_provider: None,
                ..device.response.clone()
              }
            }
          })
          .collect(),
      })
    })
  }

  pub(super) async fn answer_update_device(
    &self,
    device: DeviceId,
    request: &UpdateDeviceRequest,
  ) -> Result<DeviceResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, device)?;
      let name = request.name.trim();
      if name.is_empty() {
        return Err(ApiError::status(
          400,
          ErrorCode::InvalidRequest,
          "empty device name",
        ));
      }
      let stored = state
        .devices
        .get_mut(&device)
        .ok_or_else(|| ApiError::status(404, ErrorCode::DeviceNotFound, "unknown device"))?;
      stored.response.name = name.to_owned();
      Ok(stored.response.clone())
    })
  }

  pub(super) async fn answer_put_identity_key(
    &self,
    request: &UploadIdentityKeyRequest,
  ) -> Result<IdentityKeyResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_may_set_up(me)?;
      if state.identity_keys.contains_key(&me) {
        return Err(ApiError::status(409, ErrorCode::Conflict, "identity key exists"));
      }
      // Like the server: the key and its first key bag in one transaction.
      let key_bag = request.maybe_key_bag.as_ref().ok_or_else(|| {
        ApiError::status(
          400,
          ErrorCode::InvalidRequest,
          "a new identity key needs its key bag",
        )
      })?;
      let version = state.key_bags.get(&me).map_or(0, |bag| bag.version) + 1;
      state.key_bags.insert(
        me,
        KeyBagResponse {
          version,
          encrypted_key_bag: key_bag.encrypted_key_bag.clone(),
          wrapped_backup_keys: key_bag.wrapped_backup_keys.clone(),
          updated_at: UnixMillis(0),
        },
      );
      let stored = IdentityKeyResponse {
        user_id: me,
        public_key: request.public_key.clone(),
        signature: request.signature.clone(),
        maybe_attestation: request.maybe_attestation.clone(),
        created_at: UnixMillis(0),
        maybe_key_bag_version: None,
      };
      state.identity_keys.insert(me, stored.clone());
      state.note_reset_enrollment(me, &stored);
      Ok(IdentityKeyResponse {
        maybe_key_bag_version: Some(version),
        ..stored
      })
    })
  }

  pub(super) async fn answer_identity_key(
    &self,
    user: UserId,
  ) -> Result<Option<IdentityKeyResponse>, ApiError> {
    self.with(|state, _| {
      if state.failing_identity_lookups.remove(&user) {
        return Err(ApiError::Network("fake server: identity lookup cut".into()));
      }
      Ok(state.identity_keys.get(&user).cloned())
    })
  }

  pub(super) async fn answer_put_device_list(
    &self,
    request: &PutDeviceListRequest,
  ) -> Result<DeviceListResponse, ApiError> {
    self.with(|state, me| {
      let current = state.device_lists.get(&me).map_or(0, |list| list.sequence);
      if request.expected_sequence != current || request.sequence <= current {
        return Err(ApiError::status(
          409,
          ErrorCode::VersionConflict,
          format!("stored device list is {current}"),
        ));
      }
      let stored = DeviceListResponse {
        sequence: request.sequence,
        signed_list: request.signed_list.clone(),
      };
      state.device_lists.insert(me, stored.clone());
      Ok(stored)
    })
  }

  pub(super) async fn answer_revoke_device(&self, device: DeviceId) -> Result<(), ApiError> {
    self.with_removal_cut(|state, me| {
      if state.devices.get(&device).is_none_or(|entry| entry.user != me) {
        return Err(ApiError::status(404, ErrorCode::DeviceNotFound, "no such device"));
      }
      state.revoke_device(me, device);
      Ok(())
    })
  }

  pub(super) async fn answer_announce_device_link(
    &self,
    request: &CreateDeviceLinkRequest,
  ) -> Result<DeviceLinkRequest, ApiError> {
    self.with(|state, me| {
      let is_waiting = state.relays.get(&request.rendezvous_id).is_some_and(|relay| {
        relay.endpoints.len() == 1 && relay.endpoints.iter().all(|(_, user, _)| *user == me)
      });
      if !is_waiting || state.link_requests.contains_key(&request.rendezvous_id) {
        return Err(ApiError::status(
          409,
          ErrorCode::Conflict,
          "no device is waiting at that rendezvous",
        ));
      }
      let announced = DeviceLinkRequest {
        id: request.rendezvous_id.clone(),
        key: request.key.clone(),
        device_name: request.device_name.clone(),
        platform: request.platform.clone(),
        expires_in_secs: 300,
      };
      state.link_requests.insert(
        announced.id.clone(),
        FakeLinkRequest {
          user: me,
          request: announced.clone(),
        },
      );
      state.publish(
        [me],
        &GatewayEvent::DeviceLinkRequested {
          request: announced.clone(),
        },
      );
      Ok(announced)
    })
  }

  pub(super) async fn answer_device_links(&self) -> Result<Vec<DeviceLinkRequest>, ApiError> {
    self.with(|state, me| {
      Ok(
        state
          .link_requests
          .values()
          .filter(|entry| entry.user == me)
          .map(|entry| entry.request.clone())
          .collect(),
      )
    })
  }

  pub(super) async fn answer_reject_device_link(&self, request_id: &str) -> Result<(), ApiError> {
    self.with(|state, me| {
      if state
        .link_requests
        .get(request_id)
        .is_none_or(|entry| entry.user != me)
      {
        return Err(ApiError::status(
          404,
          ErrorCode::DeviceLinkNotFound,
          "no such link request",
        ));
      }
      state.link_requests.remove(request_id);
      if let Some(relay) = state.relays.get(request_id) {
        for (_, _, waiting) in &relay.endpoints {
          let _ = waiting.unbounded_send(RendezvousFrame::Control(RendezvousServerMessage::Rejected));
        }
      }
      state.publish(
        [me],
        &GatewayEvent::DeviceLinkClosed {
          request_id: request_id.to_owned(),
          reason: DeviceLinkClosedReason::Rejected,
        },
      );
      Ok(())
    })
  }

  pub(super) async fn answer_withdraw_device_link(&self, request_id: &str) -> Result<(), ApiError> {
    self.with(|state, me| {
      if state
        .link_requests
        .get(request_id)
        .is_none_or(|entry| entry.user != me)
      {
        return Err(ApiError::status(
          404,
          ErrorCode::DeviceLinkNotFound,
          "no such link request",
        ));
      }
      state.link_requests.remove(request_id);
      state.publish(
        [me],
        &GatewayEvent::DeviceLinkClosed {
          request_id: request_id.to_owned(),
          reason: DeviceLinkClosedReason::Withdrawn,
        },
      );
      Ok(())
    })
  }

  pub(super) async fn answer_upload_key_packages(
    &self,
    device: DeviceId,
    request: &UploadKeyPackagesRequest,
  ) -> Result<KeyPackageStatusResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, device)?;
      let now = state.now_ms();
      let regular = request
        .key_packages
        .iter()
        .map(|bytes| stored_key_package(bytes, false, now))
        .collect::<Result<Vec<_>, _>>()?;
      let maybe_last_resort = request
        .maybe_last_resort
        .as_ref()
        .map(|bytes| stored_key_package(bytes, true, now))
        .transpose()?;
      let packages = state.key_packages.entry(device).or_default();
      if request.replaces_stock {
        packages.regular.clear();
        state.stock_replacements.push(device);
      }
      let packages = state.key_packages.entry(device).or_default();
      packages.regular.extend(regular);
      if let Some(last_resort) = maybe_last_resort {
        packages.maybe_last_resort = Some(last_resort);
      }
      let status = packages.status(now);
      if state.key_package_answers_to_lose > 0 {
        state.key_package_answers_to_lose -= 1;
        return Err(ApiError::Network("fake answer lost".into()));
      }
      Ok(status)
    })
  }

  pub(super) async fn answer_key_package_status(
    &self,
    device: DeviceId,
  ) -> Result<KeyPackageStatusResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, device)?;
      let now = state.now_ms();
      Ok(
        state
          .key_packages
          .get(&device)
          .map(|packages| packages.status(now))
          .unwrap_or(KeyPackageStatusResponse {
            available: 0,
            expiring_soon: 0,
            has_last_resort: false,
          }),
      )
    })
  }

  pub(super) async fn answer_claim_key_packages(
    &self,
    user: UserId,
    request: &ClaimKeyPackagesRequest,
  ) -> Result<ClaimKeyPackagesResponse, ApiError> {
    self.with(|state, me| {
      let conversation = state.conversation(request.conversation_id)?;
      if !conversation.members.contains_key(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "only members can add devices",
        ));
      }
      if !conversation.members.contains_key(&user) {
        return Err(ApiError::status(
          400,
          ErrorCode::InvalidRequest,
          "user is not a member",
        ));
      }
      let valid_until = state.now_ms().saturating_add(KEY_PACKAGE_MIN_VALIDITY_MS);
      let devices: Vec<DeviceId> = state.devices_of(user).map(|device| device.response.id).collect();
      let mut packages = Vec::new();
      for device in devices {
        let Some(stock) = state.key_packages.get_mut(&device) else {
          continue;
        };
        // Like the server: packages expiring too soon are deleted, never handed out.
        stock
          .regular
          .retain(|package| package.expires_at_ms > valid_until);
        if let Some(key_package) = stock.regular.pop_front() {
          packages.push(ClaimedKeyPackage {
            device_id: device,
            key_package: key_package.bytes,
            is_last_resort: false,
          });
        } else if let Some(last_resort) = stock
          .maybe_last_resort
          .as_ref()
          .filter(|package| package.expires_at_ms > valid_until)
        {
          packages.push(ClaimedKeyPackage {
            device_id: device,
            key_package: last_resort.bytes.clone(),
            is_last_resort: true,
          });
        }
      }
      if packages.is_empty() {
        return Err(ApiError::status(
          409,
          ErrorCode::KeyPackageExhausted,
          "no key package left",
        ));
      }
      Ok(ClaimKeyPackagesResponse { packages })
    })
  }

  pub(super) async fn answer_put_key_bag(
    &self,
    request: &PutKeyBagRequest,
  ) -> Result<KeyBagResponse, ApiError> {
    self.with(|state, me| {
      let maybe_failure = state.maybe_key_bag_upload_failure.take();
      if maybe_failure == Some(KeyBagUploadFailure::BeforeStoring) {
        return Err(ApiError::Network("connection reset".into()));
      }
      let current = state.key_bags.get(&me).map_or(0, |bag| bag.version);
      if request.expected_version != current {
        return Err(ApiError::status(
          409,
          ErrorCode::VersionConflict,
          format!("stored version is {current}"),
        ));
      }
      if state
        .maybe_max_key_bag_bytes
        .is_some_and(|limit| request.encrypted_key_bag.len() > limit)
      {
        return Err(ApiError::status(
          413,
          ErrorCode::PayloadTooLarge,
          "key bag too large",
        ));
      }
      let stored = KeyBagResponse {
        version: current + 1,
        encrypted_key_bag: request.encrypted_key_bag.clone(),
        wrapped_backup_keys: request.wrapped_backup_keys.clone(),
        updated_at: UnixMillis(0),
      };
      state.key_bags.insert(me, stored.clone());
      state.device_wakes += u32::from(request.should_wake_devices);
      // Like the server: the user's devices learn about the new version.
      state.publish(
        [me],
        &GatewayEvent::KeyBagUpdate {
          version: stored.version,
        },
      );
      if maybe_failure == Some(KeyBagUploadFailure::ResponseLost) {
        return Err(ApiError::Network("connection reset".into()));
      }
      Ok(stored)
    })
  }

  pub(super) async fn answer_key_bag(&self) -> Result<KeyBagResponse, ApiError> {
    self.with(|state, me| {
      state
        .key_bags
        .get(&me)
        .cloned()
        .ok_or_else(|| ApiError::status(404, ErrorCode::KeyBagNotFound, "no key bag"))
    })
  }

  pub(super) async fn answer_register_push(
    &self,
    device: DeviceId,
    request: &RegisterPushRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, device)?;
      state.push_registrations.insert(device, request.clone());
      Ok(())
    })
  }

  pub(super) async fn answer_push_gateway(&self) -> Result<PushGatewayResponse, ApiError> {
    self.with(|state, _| {
      Ok(PushGatewayResponse {
        maybe_gateway: state.push_gateway.clone(),
      })
    })
  }

  pub(super) async fn answer_gateway_info(
    &self,
    _gateway_url: &str,
  ) -> Result<GatewayInfoResponse, ApiError> {
    let public = FakeServer::gateway_token_public_key();
    Ok(GatewayInfoResponse {
      version: "1.0.0".into(),
      providers: vec![PushProvider::Apns, PushProvider::Fcm],
      is_registration_open: true,
      limits: GatewayLimits {
        pushes_per_second: 50,
        burst: 200,
        pushes_per_day: 200_000,
        pushes_per_token_per_minute: 30,
      },
      token_key: GatewayTokenKey {
        key_id: teamcraft_crypto::push_gateway::token_key_id(&public)
          .iter()
          .map(|byte| format!("{byte:02x}"))
          .collect(),
        algorithm: "hpke-x25519-hkdf-sha256-chacha20poly1305".into(),
        public_key: Base64Bytes::new(public.to_vec()),
      },
      are_bound_tokens_required: true,
      max_token_lifetime_secs: 90 * 24 * 3600,
      kinds: vec![
        PushKind::Message,
        PushKind::Mention,
        PushKind::Call,
        PushKind::Dismiss,
        PushKind::Test,
      ],
    })
  }

  pub(super) async fn answer_revoke_gateway_token(
    &self,
    gateway_url: &str,
    sealed_token: &[u8],
  ) -> Result<(), ApiError> {
    self.with(|state, _| {
      state.revoked_gateway_urls.push(gateway_url.to_owned());
      state.revoked_gateway_tokens.push(sealed_token.to_vec());
      Ok(())
    })
  }

  pub(super) async fn answer_unregister_push(&self, device: DeviceId) -> Result<(), ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, device)?;
      state.push_registrations.remove(&device);
      Ok(())
    })
  }

  pub(super) async fn answer_send_test_push(&self, device: DeviceId) -> Result<TestPushResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, device)?;
      let maybe_provider = state
        .push_registrations
        .get(&device)
        .map(|registration| registration.provider.clone());
      Ok(TestPushResponse {
        outcome: if maybe_provider.is_some() {
          TestPushOutcome::Sent
        } else {
          TestPushOutcome::NotRegistered
        },
        maybe_provider,
        sent_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_my_push_health(&self) -> Result<PushHealthResponse, ApiError> {
    self.with(|state, me| {
      let devices = state
        .devices_of(me)
        .map(|device| {
          let maybe_provider = state
            .push_registrations
            .get(&device.response.id)
            .map(|registration| registration.provider.clone());
          DevicePushHealth {
            device_id: device.response.id,
            counts: PushDeliveryCounts {
              sent: u64::from(maybe_provider.is_some()),
              maybe_last_sent_at: maybe_provider.as_ref().map(|_| UnixMillis(1_000)),
              ..PushDeliveryCounts::default()
            },
            maybe_provider,
          }
        })
        .collect();
      Ok(PushHealthResponse { devices })
    })
  }

  pub(super) async fn answer_notification_settings(&self) -> Result<NotificationSettings, ApiError> {
    self.with(|state, me| {
      Ok(
        state
          .notification_settings
          .get(&me)
          .cloned()
          .unwrap_or_else(default_notification_settings),
      )
    })
  }
}

impl State {
  pub(super) fn ensure_own_device(&self, me: UserId, device: DeviceId) -> Result<(), ApiError> {
    match self.devices.get(&device) {
      Some(found) if found.user == me => Ok(()),
      _ => Err(ApiError::status(404, ErrorCode::DeviceNotFound, "unknown device")),
    }
  }

  pub(super) fn revoke_device(&mut self, user: UserId, device: DeviceId) {
    let state = self;
    if !state.is_ignoring_revocations {
      state.devices.remove(&device);
      state.key_packages.remove(&device);
    }
    let mut audience: HashSet<UserId> = state
      .conversations
      .values()
      .filter(|conversation| conversation.members.contains_key(&user))
      .flat_map(|conversation| conversation.members.keys().copied())
      .collect();
    audience.insert(user);
    state.publish(
      audience,
      &GatewayEvent::DeviceRemove {
        user_id: user,
        device_id: device,
      },
    );
  }
}

/// Checks an uploaded package like the server and records its expiry on the fake's clock: the
/// validity it has left now on the system clock, from `now_ms`.
pub(super) fn stored_key_package(
  bytes: &Base64Bytes,
  is_last_resort: bool,
  now_ms: i64,
) -> Result<StoredKeyPackage, ApiError> {
  let invalid = |message: String| ApiError::status(400, ErrorCode::InvalidKeyPackage, message);
  let info = teamcraft_crypto::mls::inspect_key_package(bytes.as_slice())
    .map_err(|error| invalid(error.to_string()))?;
  if info.is_last_resort != is_last_resort {
    return Err(invalid("the last_resort extension does not match".into()));
  }
  let not_after_ms = i64::try_from(info.not_after_unix_secs)
    .unwrap_or(i64::MAX)
    .saturating_mul(1000);
  let left_ms = not_after_ms.saturating_sub(SystemClock.now_ms());
  if left_ms <= KEY_PACKAGE_MIN_VALIDITY_MS {
    return Err(invalid("the key package expires too soon".into()));
  }
  Ok(StoredKeyPackage {
    bytes: bytes.clone(),
    expires_at_ms: now_ms.saturating_add(left_ms),
  })
}

pub(super) fn default_notification_settings() -> NotificationSettings {
  NotificationSettings {
    auto_follow_mentioned_threads: true,
    push_mode: PushMode::AwayOnly,
    send_read_receipts: true,
    maybe_dnd_schedule: None,
    maybe_uses_desktop_attention: None,
    maybe_level: None,
    maybe_default_level: None,
    maybe_meeting_reminder_minutes: None,
    maybe_notifies_meeting_start: None,
    maybe_space_meeting_notifies: None,
    maybe_send_delivery_receipts: None,
  }
}
