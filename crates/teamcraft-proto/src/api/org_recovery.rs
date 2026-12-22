//! Organization recovery (e2ee.md §6.3.1). Everything secret is sealed on the clients; the server
//! stores the sealed bytes, counts approvals, relays material to the right device and keeps the
//! audit trail the affected user sees.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{Base64Bytes, DeviceId, RecoveryRequestId, UnixMillis, UserId, UserSummary};

wire_enum! {
  pub enum RecoveryRequestStatus {
    /// Waiting for approvals.
    Pending => "pending",
    /// Enough admins approved; the combining admin's device now collects the shares.
    Approved => "approved",
    /// The backup key reached the recovering device.
    Completed => "completed",
    Denied => "denied",
    /// The person withdrew it.
    Cancelled => "cancelled",
    Expired => "expired",
  }
}

/// A share of the org secret sealed to one device of one admin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SealedShare {
  pub device_id: DeviceId,
  pub sealed: Base64Bytes,
}

/// `PUT /api/v1/org-recovery/shares`: an owner stores the shares of a new org key, before the
/// signed roster names it. `key_version` only grows. Shares of earlier keys stay while somebody's
/// backup key is wrapped to them, or while they are `keep_org_public_key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutOrgRecoverySharesRequest {
  pub key_version: u64,
  pub org_public_key: Base64Bytes,
  /// How many shares recover the org secret (at least 2).
  pub threshold: u8,
  pub shares: Vec<SealedShare>,
  /// The org key the signed roster still names: it is in use until the new roster is stored.
  #[serde(
    rename = "keep_org_public_key",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_keep_org_public_key: Option<Base64Bytes>,
}

/// A share sealed to one of the caller's devices, with the org key it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OwnRecoveryShare {
  pub device_id: DeviceId,
  pub key_version: u64,
  pub org_public_key: Base64Bytes,
  pub sealed: Base64Bytes,
}

/// `GET /api/v1/org-recovery/shares/mine`: the shares sealed to the caller's devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OrgRecoverySharesResponse {
  pub shares: Vec<OwnRecoveryShare>,
}

/// An admin's device that has a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecoveryShareHolder {
  pub admin_id: UserId,
  pub device_id: DeviceId,
}

/// One org key the server keeps shares for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OrgRecoveryKeyStatus {
  pub key_version: u64,
  pub org_public_key: Base64Bytes,
  pub threshold: u8,
  pub created_at: UnixMillis,
  /// Active devices of active people with a share. Somebody who is no admin any more stays listed:
  /// the owner is asked to renew the key then.
  pub holders: Vec<RecoveryShareHolder>,
  /// Active people whose backup key is wrapped to this key.
  pub protected_count: u32,
  /// When an admin last combined the shares: the key should be renewed since.
  #[serde(rename = "opened_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_opened_at: Option<UnixMillis>,
}

/// `GET /api/v1/org-recovery/status`, for admins. Which of the keys is the organization's says only
/// the signed roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OrgRecoveryStatusResponse {
  /// Newest first.
  pub keys: Vec<OrgRecoveryKeyStatus>,
}

/// `POST /api/v1/org-recovery/requests`: a new device of the person asks for recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateRecoveryRequest {
  /// The one-time X25519 public key admins seal the backup key to.
  pub request_public_key: Base64Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecoveryApproval {
  pub admin_id: UserId,
  pub device_id: DeviceId,
  pub approved_at: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecoveryRequestResponse {
  pub id: RecoveryRequestId,
  pub user: UserSummary,
  /// Computed by the server from the key; the recovering device shows the same one and admins
  /// compare them before approving.
  pub fingerprint: String,
  pub request_public_key: Base64Bytes,
  /// The org key the person's backup key is wrapped to: approving needs a share of this one.
  pub org_public_key: Base64Bytes,
  pub status: RecoveryRequestStatus,
  pub created_at: UnixMillis,
  pub expires_at: UnixMillis,
  pub required_approvals: u32,
  pub approvals: Vec<RecoveryApproval>,
  /// Set once enough admins approved: the approvers seal their shares to this admin's device.
  #[serde(
    rename = "combining_admin_id",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_combining_admin_id: Option<UserId>,
  #[serde(
    rename = "combining_device_id",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_combining_device_id: Option<DeviceId>,
  /// Shares the other approvers handed in so far.
  pub shares_received: u32,
  pub has_result: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListRecoveryRequestsResponse {
  pub requests: Vec<RecoveryRequestResponse>,
}

/// `POST /api/v1/org-recovery/requests/{id}/approve`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApproveRecoveryRequest {
  /// The admin device the approval is made on; the last approver combines the shares there.
  pub device_id: DeviceId,
}

/// `PUT /api/v1/org-recovery/requests/{id}/share`: an approver's share, sealed to the combining
/// admin's device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutRecoveryShareRequest {
  pub sealed: Base64Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecoveryShare {
  pub from_admin_id: UserId,
  pub sealed: Base64Bytes,
}

/// `GET /api/v1/org-recovery/requests/{id}/material`: what the combining admin's device needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecoveryMaterialResponse {
  /// The user's wrapped backup keys as stored with the key bag; the org-wrapped entry is in there.
  pub wrapped_backup_keys: Base64Bytes,
  pub shares: Vec<RecoveryShare>,
}

/// `PUT` and `GET /api/v1/org-recovery/requests/{id}/result`: the backup key sealed to the
/// request key, from the combining admin to the recovering device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecoveryResultPayload {
  pub sealed_backup_key: Base64Bytes,
}
