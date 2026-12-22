//! Organization recovery on every member's device (e2ee.md §6.3.1): an owner creates the org key,
//! and each member's client keeps its backup key wrapped to the org key of the verified roster
//! while the signed policy covers the person. Approving a recovery is in
//! [`super::org_recovery_admin`], asking for one in [`super::org_recovery_attempt`].

use std::collections::BTreeMap;

use rand_core::OsRng;
use teamcraft_crypto::backup::{BackupKey, BackupKeyWrapper, WrapMethod, WrappedBackupKey};
use teamcraft_crypto::identity::{DeviceAgreementPublicKey, SignedDeviceCertificate};
use teamcraft_crypto::org_recovery::{
  OrgRecoveryPublicKey, OrgRecoveryWrapper, RecoveryRequest, create_org_recovery,
};
use teamcraft_proto::{
  Base64Bytes, DeviceId, PutOrgRecoverySharesRequest, Role, SealedShare, UserId, UserKind, UserSummary,
};

use super::Client;
use crate::api::ServerApi;
use crate::convert;
use crate::error::{CoreError, OrgRecoveryRefusal};
use crate::records;
use crate::store::{LocalStore, Table};
use crate::trust::PinnedDirectory;
use crate::workspace::WorkspaceState;

/// Uploads of one [`Client::reconcile_org_recovery`]: another device of the user may upload its own
/// wraps in between, which are then checked again.
const MAX_RECONCILE_UPLOADS: usize = 3;

/// The request the server registered as `id` for `user`, as admins' clients and the recovering
/// device both build it (the server's request ID is bound into every seal of the recovery).
pub fn recovery_request(
  id: teamcraft_proto::RecoveryRequestId,
  user: UserId,
  key: teamcraft_crypto::org_recovery::RecoveryRequestPublicKey,
) -> RecoveryRequest {
  use teamcraft_proto::Id as _;
  RecoveryRequest::for_server_id(id.snowflake().get().unsigned_abs(), convert::user(user), key)
}

/// What a user without a known signed device list means for their certified devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MissingDeviceList {
  AcceptCertified,
  Refuse,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Owners: creates a new org key with one share for every owner and admin of the signed roster,
  /// sealed to each of their verified devices, and names the key in the roster. Also how the key is
  /// renewed: after a recovery, whose combining admin may know the old secret (security review B4),
  /// and when the admins changed.
  ///
  /// The shares are stored before the roster names the key, so members never wrap to a key nobody
  /// can put together. If it stops in between, the old key stays in use and doing it again is safe.
  pub async fn set_up_org_recovery(&mut self) -> Result<(), CoreError> {
    // Custodians come from the signed roster, so their identity keys do too (security review B6).
    self.sync_workspace().await?;
    let workspace = self.workspace()?;
    if !self.is_verified_owner(&workspace) {
      return Err(CoreError::NotAnOwner);
    }
    let custodians = self.recovery_custodians(&workspace).await?;
    let required = workspace.policy.org_recovery.approvals();
    let available = u8::try_from(custodians.len()).unwrap_or(u8::MAX);
    if available < required {
      return Err(OrgRecoveryRefusal::TooFewAdmins { required, available }.into());
    }
    let setup = create_org_recovery(required, available, &mut OsRng)
      .map_err(|error| CoreError::Corrupt(error.to_string()))?;
    let mut shares = Vec::new();
    for ((admin, devices), share) in custodians.iter().zip(&setup.shares) {
      for (device_id, agreement_key) in devices {
        let sealed = share
          .seal_for_device(convert::user(*admin), agreement_key)
          .map_err(|error| CoreError::Corrupt(error.to_string()))?;
        shares.push(SealedShare {
          device_id: *device_id,
          sealed: Base64Bytes::new(sealed),
        });
      }
    }
    let newest_version = self
      .api
      .org_recovery_status()
      .await?
      .keys
      .iter()
      .map(|key| key.key_version)
      .max()
      .unwrap_or(0);
    self
      .api
      .put_org_recovery_shares(&PutOrgRecoverySharesRequest {
        key_version: newest_version.saturating_add(1),
        org_public_key: Base64Bytes::new(setup.public_key.as_bytes().to_vec()),
        threshold: required,
        shares,
        maybe_keep_org_public_key: workspace.roster.maybe_org_recovery_key.clone(),
      })
      .await?;
    self.publish_org_recovery_key(setup.public_key.as_bytes()).await?;
    tracing::info!(
      custodians = available,
      required,
      "created a new organization recovery key"
    );
    // The key is in force; this device's own wrap and the console's view follow on their own if
    // they can't now.
    if let Err(error) = self.reconcile_org_recovery().await {
      tracing::warn!(%error, "could not wrap the backup key to the new org recovery key");
    }
    if let Err(error) = self.refresh_org_recovery().await {
      tracing::debug!(%error, "could not read the organization recovery after setting it up");
    }
    Ok(())
  }

  /// Owners and admins of the signed roster with at least one device on their signed device list,
  /// and those devices. An admin whose list the server doesn't show gets no share.
  /// At most 255, the number of shares there can be.
  async fn recovery_custodians(
    &mut self,
    workspace: &WorkspaceState,
  ) -> Result<BTreeMap<UserId, Vec<(DeviceId, DeviceAgreementPublicKey)>>, CoreError> {
    let mut custodians = BTreeMap::new();
    for admin in workspace.admins() {
      let devices = match self.listed_agreement_keys(admin).await {
        Ok(devices) => devices,
        // Never signed in: they get a share the next time the key is renewed.
        Err(CoreError::UnknownIdentity(_)) => continue,
        Err(error) => return Err(error),
      };
      if !devices.is_empty() && custodians.len() < usize::from(u8::MAX) {
        custodians.insert(admin, devices);
      }
    }
    Ok(custodians)
  }

  /// Every member: makes the backup key's org wrap what the signed roster and policy say. Wraps it
  /// to the roster's org key while the policy covers this person, replaces a wrap to an earlier key
  /// and drops it once the policy no longer covers them. Reads only the local store while nothing
  /// is to do. An upload that fails is sent with the next account sync (the key bag stays dirty).
  /// Returns whether the wraps changed.
  pub async fn reconcile_org_recovery(&mut self) -> Result<bool, CoreError> {
    if self.is_guest_device()? {
      return Ok(false);
    }
    let mut is_changed = false;
    for _ in 0..MAX_RECONCILE_UPLOADS {
      let maybe_wanted = self.wanted_org_key().await?;
      let mut keys = self.current_wrapped_keys().await?;
      let is_wrapped = keys.iter().any(|key| key.method() == WrapMethod::OrgRecovery);
      let is_current = match &maybe_wanted {
        Some(wanted) => keys
          .iter()
          .any(|key| OrgRecoveryPublicKey::of_wrap(key).as_ref() == Some(wanted)),
        None => !is_wrapped,
      };
      if is_current {
        return Ok(is_changed);
      }
      // Dropping a wrap never waits; making one needs a roster that still grants authority, so a
      // server that withholds newer rosters can't have keys wrapped for admins who left.
      if maybe_wanted.is_some() && !self.is_workspace_fresh(&self.workspace()?) {
        return Ok(is_changed);
      }
      keys.retain(|key| key.method() != WrapMethod::OrgRecovery);
      if let Some(wanted) = maybe_wanted {
        keys.push(self.wrap_to_org_key(wanted, &self.account.backup_key())?);
      }
      self.store_wrapped_keys(&keys)?;
      self.sync.is_key_bag_dirty = true;
      self.persist_sync()?;
      // A newer bag of another device wins with its wraps; the next turn checks those.
      self.upload_key_bag().await?;
      is_changed = true;
    }
    Ok(is_changed)
  }

  /// `backup_key` wrapped to the org key of the verified roster, if the signed policy covers this
  /// person (a rotation's new key, §6.6).
  pub(crate) async fn org_recovery_wrap_for(
    &mut self,
    backup_key: &BackupKey,
  ) -> Result<Option<WrappedBackupKey>, CoreError> {
    let Some(key) = self.wanted_org_key().await? else {
      return Ok(None);
    };
    self.wrap_to_org_key(key, backup_key).map(Some)
  }

  fn wrap_to_org_key(
    &self,
    org_key: OrgRecoveryPublicKey,
    backup_key: &BackupKey,
  ) -> Result<WrappedBackupKey, CoreError> {
    Ok(OrgRecoveryWrapper::for_wrapping(org_key).wrap_key(
      convert::user(self.account.user_id),
      backup_key,
      &mut OsRng,
    )?)
  }

  /// The org key this person's backup key belongs wrapped to, from the verified roster and policy
  /// alone.
  async fn wanted_org_key(&self) -> Result<Option<OrgRecoveryPublicKey>, CoreError> {
    let workspace = self.workspace()?;
    let Some(key) = &workspace.roster.maybe_org_recovery_key else {
      return Ok(None);
    };
    let me = self.account.user_id;
    let policy = &workspace.policy.org_recovery;
    // Both switches say the same: no need to know which one applies.
    let is_covered = if policy.is_enabled_for_members == policy.is_enabled_for_guests {
      policy.is_enabled_for_members
    } else if workspace.vouches_for_member(me) {
      policy.is_enabled_for_members
    } else {
      let kind = match records::get_json::<UserSummary>(&self.store, Table::Users, &me.to_string())? {
        Some(summary) => summary.kind,
        None if self.api.me().await?.role == Role::Guest => UserKind::Guest,
        None => UserKind::Member,
      };
      workspace.covers_org_recovery(me, &kind)
    };
    if !is_covered {
      return Ok(None);
    }
    OrgRecoveryPublicKey::from_slice(key.as_slice())
      .map(Some)
      .ok_or_else(|| CoreError::Corrupt("bad org recovery key".into()))
  }

  /// The X25519 keys of `user`'s devices whose registration certificate verifies against the
  /// trusted identity key (roster or pinned). Without a device list every certified device counts;
  /// shares of the org key use [`Self::listed_agreement_keys`].
  pub(crate) async fn verified_agreement_keys(
    &mut self,
    user: UserId,
  ) -> Result<Vec<(DeviceId, DeviceAgreementPublicKey)>, CoreError> {
    self
      .agreement_keys(user, MissingDeviceList::AcceptCertified)
      .await
  }

  /// Like [`Self::verified_agreement_keys`], but only devices the user's signed device list names:
  /// none without a list. A certificate never expires, so a server that withholds the list could
  /// otherwise offer a revoked device. Every enrollment publishes a list.
  pub(crate) async fn listed_agreement_keys(
    &mut self,
    user: UserId,
  ) -> Result<Vec<(DeviceId, DeviceAgreementPublicKey)>, CoreError> {
    self.agreement_keys(user, MissingDeviceList::Refuse).await
  }

  async fn agreement_keys(
    &mut self,
    user: UserId,
    missing_list: MissingDeviceList,
  ) -> Result<Vec<(DeviceId, DeviceAgreementPublicKey)>, CoreError> {
    let directory: PinnedDirectory = self.trusted_directory([user]).await?;
    let identity =
      teamcraft_crypto::membership::IdentityDirectory::pinned_identity(&directory, convert::user(user))
        .ok_or(CoreError::UnknownIdentity(user))?;
    let maybe_list = directory.device_list(convert::user(user));
    if maybe_list.is_none() && missing_list == MissingDeviceList::Refuse {
      tracing::warn!(user_id = %user, "no signed device list; none of the user's devices is trusted");
      return Ok(Vec::new());
    }
    let mut keys = Vec::new();
    for device in self.api.list_user_devices(user).await?.devices {
      let Ok(certificate) = SignedDeviceCertificate::from_bytes(device.cross_signature.as_slice()) else {
        continue;
      };
      let Ok(verified) = certificate.verify(&identity) else {
        continue;
      };
      // The registered public key starts with the signing key the certificate vouches for.
      // Registration certificates carry no device ID; the signed device list binds the server's
      // ID to the key and leaves out revoked devices (security review A12, B6).
      let is_listed = maybe_list.is_none_or(|list| {
        list.devices().iter().any(|entry| {
          entry.device_id == convert::device(device.id) && entry.signing_key == *verified.signing_key()
        })
      });
      if is_listed
        && verified
          .ensure_signing_key(device.public_key.as_slice().get(..32).unwrap_or_default())
          .is_ok()
      {
        keys.push((device.id, *verified.agreement_key()));
      }
    }
    Ok(keys)
  }
}
