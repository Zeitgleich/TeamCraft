//! The fake server's encryption resets (e2ee.md §6.7), with the server's rules, kept in memory for
//! the core's tests. The `forge_*` and `alter_*` switches are what a hostile server would do.

use std::collections::BTreeSet;

use teamcraft_proto::{
  ConfirmIdentityResetRequest, DeviceId, ErrorCode, GatewayEvent, IdentityConfirmationDocument,
  IdentityKeyResponse, IdentityResetDocument, IdentityResetId, IdentityResetResponse, IdentityResetStatus,
  ListIdentityResetsResponse, ResetIdentityKey, StartIdentityResetRequest, UnixMillis, UserId,
};

use super::{FakeServer, State};
use crate::api::ApiError;

#[derive(Default)]
pub(super) struct IdentityResets {
  revision: u64,
  resets: Vec<StoredReset>,
  is_next_finish_refused: bool,
  is_next_list_cut: bool,
}

struct StoredReset {
  response: IdentityResetResponse,
  confirmed_by: Vec<UserId>,
}

impl FakeServer {
  /// The resets as stored, oldest first.
  pub fn identity_resets(&self) -> Vec<IdentityResetResponse> {
    let state = self.lock();
    let stored = &state.identity_resets.resets;
    stored.iter().map(|reset| reset.response.clone()).collect()
  }

  /// The next `finish` answers 503: the admin's app was interrupted before the last step.
  pub fn refuse_next_reset_finish(&self) {
    self.lock().identity_resets.is_next_finish_refused = true;
  }

  /// The network fails under the next reading of the resets.
  pub fn cut_next_reset_list(&self) {
    self.lock().identity_resets.is_next_list_cut = true;
  }

  /// The hostile server lists a reset of its own making.
  pub fn forge_identity_reset(&self, mut reset: IdentityResetResponse) {
    let mut state = self.lock();
    reset.revision = state.next_reset_revision();
    state.identity_resets.resets.push(StoredReset {
      response: reset,
      confirmed_by: Vec::new(),
    });
    state.announce_resets();
  }

  /// The hostile server changes a stored reset.
  pub fn alter_identity_reset(&self, id: IdentityResetId, change: impl FnOnce(&mut IdentityResetResponse)) {
    let mut state = self.lock();
    let revision = state.next_reset_revision();
    if let Some(stored) = state.reset_mut(id) {
      change(&mut stored.response);
      stored.response.revision = revision;
    }
    state.announce_resets();
  }
}

impl State {
  pub(super) fn list_identity_resets(&mut self, after: u64) -> Result<ListIdentityResetsResponse, ApiError> {
    if std::mem::take(&mut self.identity_resets.is_next_list_cut) {
      return Err(ApiError::Network("fake server: reset list cut".into()));
    }
    let mut resets: Vec<IdentityResetResponse> = self
      .identity_resets
      .resets
      .iter()
      .map(|stored| stored.response.clone())
      .filter(|reset| reset.revision > after)
      .collect();
    resets.sort_by_key(|reset| reset.revision);
    Ok(ListIdentityResetsResponse {
      resets,
      maybe_next: None,
    })
  }

  pub(super) fn start_identity_reset(
    &mut self,
    me: UserId,
    user: UserId,
    request: &StartIdentityResetRequest,
  ) -> Result<(), ApiError> {
    self.require_reset_admin(me)?;
    let notice: IdentityResetDocument = serde_json::from_slice(request.notice.payload.as_slice())
      .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "unreadable notice"))?;
    if self.reset_mut(notice.reset_id).is_some() {
      return Ok(());
    }
    let has_the_key = self
      .identity_keys
      .get(&user)
      .is_some_and(|key| key.public_key == notice.old_identity_key);
    if !has_the_key {
      return Err(changed());
    }
    let revision = self.next_reset_revision();
    for stored in &mut self.identity_resets.resets {
      if stored.response.user_id == user && stored.response.status == IdentityResetStatus::Removing {
        stored.response.status = IdentityResetStatus::Withdrawn;
        stored.response.revision = revision;
      }
    }
    let revision = self.next_reset_revision();
    self.identity_resets.resets.push(StoredReset {
      response: IdentityResetResponse {
        reset_id: notice.reset_id,
        user_id: user,
        revision,
        status: IdentityResetStatus::Removing,
        started_at: UnixMillis(i64::try_from(revision).unwrap_or(i64::MAX)),
        notice: request.notice.clone(),
        confirmations: Vec::new(),
        maybe_new_key: None,
      },
      confirmed_by: Vec::new(),
    });
    let theirs: Vec<DeviceId> = self
      .devices
      .iter()
      .filter(|(_, device)| device.user == user)
      .map(|(id, _)| *id)
      .collect();
    for device in theirs {
      self.revoke_device(user, device);
    }
    self.announce_resets();
    Ok(())
  }

  pub(super) fn finish_identity_reset(
    &mut self,
    me: UserId,
    user: UserId,
    id: IdentityResetId,
  ) -> Result<(), ApiError> {
    self.require_reset_admin(me)?;
    if std::mem::take(&mut self.identity_resets.is_next_finish_refused) {
      return Err(ApiError::status(503, ErrorCode::Internal, "try again later"));
    }
    match self.reset_status(id)? {
      IdentityResetStatus::Removing => {},
      IdentityResetStatus::Waiting | IdentityResetStatus::Enrolled => return Ok(()),
      _ => return Err(changed()),
    }
    self.identity_keys.remove(&user);
    self.key_bags.remove(&user);
    self.device_lists.remove(&user);
    self.set_reset(id, |reset| reset.status = IdentityResetStatus::Waiting);
    Ok(())
  }

  pub(super) fn withdraw_identity_reset(&mut self, me: UserId, id: IdentityResetId) -> Result<(), ApiError> {
    self.require_reset_admin(me)?;
    match self.reset_status(id)? {
      IdentityResetStatus::Removing => {},
      IdentityResetStatus::Withdrawn => return Ok(()),
      _ => return Err(changed()),
    }
    self.set_reset(id, |reset| reset.status = IdentityResetStatus::Withdrawn);
    Ok(())
  }

  pub(super) fn confirm_identity_reset(
    &mut self,
    me: UserId,
    id: IdentityResetId,
    request: &ConfirmIdentityResetRequest,
  ) -> Result<(), ApiError> {
    self.require_reset_admin(me)?;
    let document: IdentityConfirmationDocument =
      serde_json::from_slice(request.confirmation.payload.as_slice())
        .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "unreadable confirmation"))?;
    let stored = self.reset_mut(id).ok_or_else(not_found)?;
    let maybe_key = stored.response.maybe_new_key.as_ref();
    if maybe_key.map(|key| &key.public_key) != Some(&document.new_identity_key) {
      return Err(changed());
    }
    match stored.confirmed_by.iter().position(|admin| *admin == me) {
      Some(position) => stored.response.confirmations[position] = request.confirmation.clone(),
      None => {
        stored.confirmed_by.push(me);
        stored.response.confirmations.push(request.confirmation.clone());
      },
    }
    self.set_reset(id, |_| {});
    Ok(())
  }

  /// Like the server: no new device while the old ones are being removed.
  pub(super) fn ensure_may_set_up(&self, me: UserId) -> Result<(), ApiError> {
    let is_removing =
      self.identity_resets.resets.iter().any(|stored| {
        stored.response.user_id == me && stored.response.status == IdentityResetStatus::Removing
      });
    if is_removing {
      return Err(ApiError::status(
        409,
        ErrorCode::EncryptionResetRunning,
        "an administrator is resetting this account's encryption",
      ));
    }
    Ok(())
  }

  /// The person is back with `key`: a waiting reset ends.
  pub(super) fn note_reset_enrollment(&mut self, user: UserId, key: &IdentityKeyResponse) {
    let maybe_id = self
      .identity_resets
      .resets
      .iter()
      .find(|stored| {
        stored.response.user_id == user && stored.response.status == IdentityResetStatus::Waiting
      })
      .map(|stored| stored.response.reset_id);
    if let Some(id) = maybe_id {
      let new_key = ResetIdentityKey {
        public_key: key.public_key.clone(),
        maybe_attestation: key.maybe_attestation.clone(),
      };
      self.set_reset(id, |reset| {
        reset.status = IdentityResetStatus::Enrolled;
        reset.maybe_new_key = Some(new_key);
      });
    }
  }

  /// Like the server: everybody hears that the identity provider vouches for a reset person's key.
  pub(super) fn note_reset_attestation(&mut self, user: UserId, token: &str) {
    let maybe_id = self
      .identity_resets
      .resets
      .iter()
      .find(|stored| {
        stored.response.user_id == user && stored.response.status == IdentityResetStatus::Enrolled
      })
      .map(|stored| stored.response.reset_id);
    if let Some(id) = maybe_id {
      self.set_reset(id, |reset| {
        if let Some(key) = &mut reset.maybe_new_key {
          key.maybe_attestation = Some(token.to_owned());
        }
      });
    }
  }

  fn require_reset_admin(&self, me: UserId) -> Result<(), ApiError> {
    if self.admins.contains(&me) {
      return Ok(());
    }
    Err(ApiError::status(403, ErrorCode::Forbidden, "administrators only"))
  }

  fn reset_mut(&mut self, id: IdentityResetId) -> Option<&mut StoredReset> {
    let mut stored = self.identity_resets.resets.iter_mut();
    stored.find(|stored| stored.response.reset_id == id)
  }

  fn reset_status(&mut self, id: IdentityResetId) -> Result<IdentityResetStatus, ApiError> {
    self
      .reset_mut(id)
      .map(|stored| stored.response.status.clone())
      .ok_or_else(not_found)
  }

  fn set_reset(&mut self, id: IdentityResetId, change: impl FnOnce(&mut IdentityResetResponse)) {
    let revision = self.next_reset_revision();
    if let Some(stored) = self.reset_mut(id) {
      change(&mut stored.response);
      stored.response.revision = revision;
    }
    self.announce_resets();
  }

  fn next_reset_revision(&mut self) -> u64 {
    self.identity_resets.revision += 1;
    self.identity_resets.revision
  }

  fn announce_resets(&mut self) {
    let everyone: BTreeSet<UserId> = self.users.keys().copied().collect();
    self.publish(everyone, &GatewayEvent::IdentityResetUpdate);
  }
}

fn changed() -> ApiError {
  ApiError::status(
    409,
    ErrorCode::EncryptionResetChanged,
    "the reset is at another point",
  )
}

fn not_found() -> ApiError {
  ApiError::status(404, ErrorCode::EncryptionResetNotFound, "no such reset")
}
