//! What a client knows about encryption resets (e2ee.md §6.7), as its core hands it to the app: an
//! admin's open ones, and the code of the person's own new key while nobody confirmed it. The core
//! builds it from what it verified; nothing here crosses the network.

use serde::{Deserialize, Serialize};

use crate::{IdentityResetId, IdentityResetStatus, UnixMillis, UserId};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityResetOverview {
  /// The resets an admin still has something to do for, or waits for; empty for everybody else.
  pub open: Vec<OpenIdentityReset>,
  /// This person's own encryption was reset and an admin has yet to confirm the new key: the code
  /// they read out.
  pub maybe_own_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenIdentityReset {
  pub reset_id: IdentityResetId,
  pub user_id: UserId,
  pub status: IdentityResetStatus,
  pub started_at: UnixMillis,
  /// Admins whose confirmation this device verified.
  pub confirmed_by: Vec<UserId>,
  /// How many the signed policy asks for.
  pub confirmations_required: u8,
}

/// One step of an admin in the console.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum IdentityResetStep {
  Refresh,
  /// Resets the person's encryption, or carries an interrupted reset on.
  Reset {
    user_id: UserId,
  },
  /// Calls an unfinished reset off; the person keeps their key.
  Withdraw {
    user_id: UserId,
  },
  /// Confirms the person's new key by the code they read out.
  Confirm {
    user_id: UserId,
    code: String,
  },
}
