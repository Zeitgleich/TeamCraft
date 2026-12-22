//! Resetting a person's encryption (e2ee.md §6.7): the account keeps its name, sign-in and
//! memberships and gets a new identity key. The server stores what admins sign and drives nothing:
//! whether a client takes the new key follows from the signatures and the client's own pin.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize, de};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{Base64Bytes, UnixMillis, UserId};

/// Resets per page of `GET /api/v1/identity-resets`.
pub const IDENTITY_RESETS_PAGE_SIZE: u32 = 100;
/// The most confirmations a workspace may ask for ([`EncryptionResetPolicy`]).
pub const MAX_RESET_CONFIRMATIONS: u8 = 5;
/// The format of the documents below, the "version" of their signed log entries.
pub const IDENTITY_RESET_FORMAT: u64 = 1;

const RESET_ID_BYTES: usize = 16;

/// A reset's random ID, chosen by the admin's client so a repeated request is the same reset. 32
/// lower-case hex digits on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IdentityResetId([u8; RESET_ID_BYTES]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a reset ID is 32 lower-case hex digits")]
pub struct IdentityResetIdError;

wire_enum! {
  /// Where a reset stands on the server.
  pub enum IdentityResetStatus {
    /// Devices and sessions are gone; the admin's client is signing the removals from the groups.
    Removing => "removing",
    /// Identity key and key bag are gone; the person sets up anew at their next sign-in.
    Waiting => "waiting",
    /// The person has a new identity key.
    Enrolled => "enrolled",
    /// Called off before the keys were deleted: the old identity key stays in use.
    Withdrawn => "withdrawn",
  }
}

/// What an admin signs to give up a person's identity key (JSON, the payload). It names the key, so
/// it counts once: after the reset nobody has that key pinned any more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct IdentityResetDocument {
  pub reset_id: IdentityResetId,
  pub user_id: UserId,
  pub old_identity_key: Base64Bytes,
  /// The version of the signed roster that makes the signer an owner or admin.
  pub roster_version: u64,
  pub signed_at_ms: i64,
}

/// What an admin signs once they compared the new key with the person (JSON, the payload). It names
/// neither signer nor time, so several admins confirm the very same thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct IdentityConfirmationDocument {
  pub reset_id: IdentityResetId,
  pub user_id: UserId,
  pub old_identity_key: Base64Bytes,
  pub new_identity_key: Base64Bytes,
}

/// A document of a reset as an admin's device signed it: the notice (`WorkspaceLog::IdentityReset`)
/// or a confirmation (`WorkspaceLog::IdentityConfirmation` of the crypto crate).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SignedResetDocument {
  /// The document as JSON, verbatim as signed.
  pub payload: Base64Bytes,
  pub signature: Base64Bytes,
}

/// `POST /api/v1/admin/users/{user_id}/encryption-reset`: locks the person's devices out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StartIdentityResetRequest {
  pub notice: SignedResetDocument,
}

/// `PUT /api/v1/admin/users/{user_id}/encryption-reset/{reset_id}/confirmation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ConfirmIdentityResetRequest {
  pub confirmation: SignedResetDocument,
}

/// The person's identity key after the reset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ResetIdentityKey {
  pub public_key: Base64Bytes,
  #[serde(rename = "attestation", default, skip_serializing_if = "Option::is_none")]
  pub maybe_attestation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct IdentityResetResponse {
  pub reset_id: IdentityResetId,
  pub user_id: UserId,
  /// Grows with every change of any reset: clients read on from the newest they have.
  pub revision: u64,
  pub status: IdentityResetStatus,
  pub started_at: UnixMillis,
  pub notice: SignedResetDocument,
  /// One per admin who confirmed the new key.
  #[serde(default)]
  pub confirmations: Vec<SignedResetDocument>,
  /// Once the person enrolled again.
  #[serde(rename = "new_key", default, skip_serializing_if = "Option::is_none")]
  pub maybe_new_key: Option<ResetIdentityKey>,
}

/// `GET /api/v1/identity-resets`: the resets of people the caller may see, oldest change first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListIdentityResetsQuery {
  /// Only changes after this revision.
  #[serde(rename = "after", default, skip_serializing_if = "Option::is_none")]
  pub maybe_after: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListIdentityResetsResponse {
  pub resets: Vec<IdentityResetResponse>,
  /// The revision to go on from, if there may be more.
  #[serde(rename = "next", default, skip_serializing_if = "Option::is_none")]
  pub maybe_next: Option<u64>,
}

/// Resetting a person's encryption, part of the signed policy (e2ee.md §6.7.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EncryptionResetPolicy {
  /// Admins who must confirm a new key the identity provider can't vouch for. Read it with
  /// [`Self::confirmations`].
  pub confirmations_required: u8,
}

impl IdentityResetId {
  pub fn from_bytes(bytes: [u8; RESET_ID_BYTES]) -> Self {
    Self(bytes)
  }

  pub fn as_bytes(&self) -> &[u8; RESET_ID_BYTES] {
    &self.0
  }
}

impl fmt::Display for IdentityResetId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
  }
}

impl FromStr for IdentityResetId {
  type Err = IdentityResetIdError;

  fn from_str(text: &str) -> Result<Self, Self::Err> {
    let is_canonical =
      text.len() == 2 * RESET_ID_BYTES && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if !is_canonical {
      return Err(IdentityResetIdError);
    }
    u128::from_str_radix(text, 16)
      .map(|value| Self(value.to_be_bytes()))
      .map_err(|_| IdentityResetIdError)
  }
}

impl Serialize for IdentityResetId {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(self)
  }
}

impl<'de> Deserialize<'de> for IdentityResetId {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    String::deserialize(deserializer)?
      .parse()
      .map_err(de::Error::custom)
  }
}

impl utoipa::PartialSchema for IdentityResetId {
  fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
    utoipa::openapi::schema::ObjectBuilder::new()
      .schema_type(utoipa::openapi::schema::SchemaType::Type(
        utoipa::openapi::schema::Type::String,
      ))
      .pattern(Some("^[0-9a-f]{32}$"))
      .into()
  }
}

impl ToSchema for IdentityResetId {}

impl Default for EncryptionResetPolicy {
  fn default() -> Self {
    Self {
      confirmations_required: 1,
    }
  }
}

impl EncryptionResetPolicy {
  /// How many different admins must confirm: never none, whatever a policy says.
  pub fn confirmations(self) -> usize {
    usize::from(self.confirmations_required.max(1))
  }

  pub fn is_valid(self) -> bool {
    (1..=MAX_RESET_CONFIRMATIONS).contains(&self.confirmations_required)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{Id as _, Snowflake};

  const ID: &str = "000102030405060708090a0b0c0d0eff";

  #[test]
  fn reset_ids_have_one_spelling() {
    let id: IdentityResetId = ID.parse().unwrap();
    assert_eq!(id.to_string(), ID);
    assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{ID}\""));
    for bad in [
      "",
      "00",
      &ID.to_uppercase(),
      &format!("+{}", &ID[1..]),
      &format!("{ID}0"),
    ] {
      assert!(bad.parse::<IdentityResetId>().is_err(), "{bad}");
    }
  }

  #[test]
  fn the_signed_documents_keep_their_format() {
    let user_id = UserId::from_snowflake(Snowflake::new(7).unwrap());
    let notice = IdentityResetDocument {
      reset_id: ID.parse().unwrap(),
      user_id,
      old_identity_key: Base64Bytes::new(vec![1]),
      roster_version: 3,
      signed_at_ms: 1_000,
    };
    assert_eq!(
      serde_json::to_string(&notice).unwrap(),
      format!(
        r#"{{"reset_id":"{ID}","user_id":"7","old_identity_key":"AQ==","roster_version":3,"signed_at_ms":1000}}"#
      )
    );
    let confirmation = IdentityConfirmationDocument {
      reset_id: ID.parse().unwrap(),
      user_id,
      old_identity_key: Base64Bytes::new(vec![1]),
      new_identity_key: Base64Bytes::new(vec![2]),
    };
    assert_eq!(
      serde_json::to_string(&confirmation).unwrap(),
      format!(r#"{{"reset_id":"{ID}","user_id":"7","old_identity_key":"AQ==","new_identity_key":"Ag=="}}"#)
    );
  }

  #[test]
  fn a_policy_never_asks_for_nobody() {
    let none = EncryptionResetPolicy {
      confirmations_required: 0,
    };
    assert_eq!(none.confirmations(), 1);
    assert!(!none.is_valid());
    assert_eq!(EncryptionResetPolicy::default().confirmations(), 1);
  }

  #[test]
  fn an_unknown_status_is_kept() {
    let status: IdentityResetStatus = serde_json::from_str("\"paused\"").unwrap();
    assert_eq!(status, IdentityResetStatus::Unknown("paused".into()));
  }
}
