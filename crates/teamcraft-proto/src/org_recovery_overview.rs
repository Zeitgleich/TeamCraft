//! What an admin's client knows about organization recovery (e2ee.md §6.3.1), as its core hands it
//! to the console. The core builds it from the signed roster and policy it verified and what the
//! server says; nothing here crosses the network.

use serde::{Deserialize, Serialize};

use crate::{RecoveryRequestId, UnixMillis, UserId, UserSummary};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgRecoveryOverview {
  /// The signed policy covers members or guests.
  pub is_enabled: bool,
  /// How many admins the signed policy asks to approve.
  pub approvals_required: u8,
  /// The owners and admins of the signed roster.
  pub admin_count: u32,
  /// Whether this user is an owner of the signed roster: only owners set recovery up.
  pub is_owner: bool,
  pub setup: OrgRecoverySetupState,
  /// Oldest first.
  pub requests: Vec<OpenRecoveryRequest>,
  /// The admins named above whom this device knows from no conversation, for their names.
  #[serde(default)]
  pub people: Vec<UserSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OrgRecoverySetupState {
  /// The signed roster names no org key.
  NotSetUp,
  SetUp {
    /// Admins of the signed roster with a device that holds a share.
    holders: Vec<UserId>,
    /// Whether this device holds one: only such a device can approve.
    is_held_here: bool,
    /// People whose backup key is wrapped to the current org key, as the server counts them.
    protected_count: u32,
    /// Why an owner should create a new org key; empty when nothing asks for it.
    renewal: Vec<RenewalReason>,
  },
}

/// Why the org key should be renewed. All of them end with a new key and new shares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum RenewalReason {
  /// It was put together for a recovery, so the admin who did that may know it.
  Used,
  /// Fewer admins hold shares than a recovery needs: nobody can be recovered.
  TooFewHolders,
  /// Admins of the signed roster without a share.
  AdminsWithoutShare { users: Vec<UserId> },
  /// People with a share who are no admins any more.
  FormerAdmins { users: Vec<UserId> },
  /// The policy asks for another number of approvals than the shares were made for.
  ApprovalsChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRecoveryRequest {
  pub id: RecoveryRequestId,
  pub user: UserSummary,
  pub created_at: UnixMillis,
  pub expires_at: UnixMillis,
  /// The admins who approved so far.
  pub approved_by: Vec<UserId>,
  pub required_approvals: u32,
  pub standing: RecoveryStanding,
}

/// What this admin can do about a request, or waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryStanding {
  CanApprove,
  /// Approved on this device; it goes out as soon as there is a connection.
  Sending,
  /// The admin's own request: others decide.
  Own,
  /// This device holds no share of the person's org key.
  NoShare,
  /// The signed policy doesn't cover the person.
  NotCovered,
  /// This admin approved; other admins still have to.
  Approved,
  /// Enough admins approved; their devices hand in the shares when they are online.
  Unlocking,
  /// This device put the shares together and they opened nothing: the person has to ask again.
  Failed,
}

/// What an admin does about organization recovery in the console; the core carries it out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum OrgRecoveryStep {
  /// The console shows it: read the requests and who holds shares now.
  Refresh,
  /// Owners: create an org key and hand its shares to the admins' devices, the first or a new one.
  SetUp,
  /// Approve a request, with the code the person read out.
  Approve {
    request: RecoveryRequestId,
    code: String,
  },
  Deny {
    request: RecoveryRequestId,
  },
}

impl RenewalReason {
  /// Whether an owner should act now. An admin without a share alone doesn't ask for it: they may
  /// have no device yet, and enough others can approve.
  pub fn is_pressing(&self) -> bool {
    !matches!(self, Self::AdminsWithoutShare { .. })
  }
}

impl OrgRecoveryOverview {
  /// Whether enough admins are on the signed roster to set recovery up.
  pub fn has_enough_admins(&self) -> bool {
    self.admin_count >= u32::from(self.approvals_required)
  }

  pub fn renewal(&self) -> &[RenewalReason] {
    match &self.setup {
      OrgRecoverySetupState::NotSetUp => &[],
      OrgRecoverySetupState::SetUp { renewal, .. } => renewal,
    }
  }

  pub fn request_of(&self, user: UserId) -> Option<&OpenRecoveryRequest> {
    self.requests.iter().find(|request| request.user.id == user)
  }

  /// Whether an owner should create a new org key now.
  pub fn is_renewal_due(&self) -> bool {
    self.renewal().iter().any(RenewalReason::is_pressing)
  }
}
