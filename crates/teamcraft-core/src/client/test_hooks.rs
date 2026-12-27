//! Hooks for this crate's own test suite (feature `test-hooks`, only ever a dev-dependency
//! feature, never in an app): a client that plays a modified one.

use teamcraft_crypto::membership::MembershipAction;
use teamcraft_crypto::mls::{MlsError, test_hooks};
use teamcraft_crypto::strict_roles::{SignedStrictRolesChange, StrictRolesChange};
use teamcraft_proto::ConversationId;

use super::Client;
use super::groups::ChangeSource;
use crate::api::ServerApi;
use crate::error::CoreError;
use crate::store::LocalStore;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Signs `action` with this device and commits it without judging whether this user may make
  /// it, as a modified client could (e2ee.md §4.6.2, finding 3): the server takes a commit from
  /// any member, and the members judge it. Nothing else of the change's flow runs (no server
  /// membership step, no announcement). This device merges its own commit once the server took it,
  /// so it follows what it committed.
  pub async fn commit_unchecked_change(
    &mut self,
    conversation: ConversationId,
    action: MembershipAction,
  ) -> Result<(), CoreError> {
    test_hooks::set_unchecked_commits(true);
    let result = self.commit_change(conversation, ChangeSource::Own(action)).await;
    test_hooks::set_unchecked_commits(false);
    result
  }

  /// Signs a strict channel's roles change with this device as it is, judged by nobody and
  /// committed nowhere, as a modified client could (e2ee.md §4.6.2): what a hostile server puts
  /// into the chain it shows a device that fell out.
  pub fn sign_strict_roles_unchecked(
    &self,
    change: StrictRolesChange,
  ) -> Result<SignedStrictRolesChange, CoreError> {
    change
      .sign(&self.account.device, &self.account.certificate)
      .map_err(|error| MlsError::from(error).into())
  }
}

#[cfg(feature = "ui")]
impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// A personal calendar's details sealed under this account's ring of it but signed by `signer`,
  /// any device: what a removed device that kept the ring key (or a modified client) could upload.
  pub fn seal_calendar_details_as(
    &self,
    calendar: teamcraft_proto::CalendarId,
    details_json: &[u8],
    version: u64,
    signer: &teamcraft_crypto::identity::DeviceKeyPair,
  ) -> Result<teamcraft_proto::CalendarDetails, CoreError> {
    let ring = self
      .account
      .key_bag
      .calendar_ring(crate::convert::calendar(calendar))
      .ok_or(CoreError::InvalidRequest("no ring for the calendar".into()))?;
    let sealed = teamcraft_crypto::calendar::seal_calendar_details(
      teamcraft_crypto::calendar::SealingKey::Personal(ring),
      ring.calendar_id(),
      details_json,
      version,
      signer,
      &mut rand_core::OsRng,
    )
    .map_err(MlsError::from)?;
    Ok(teamcraft_proto::CalendarDetails::Sealed(
      teamcraft_proto::SealedCalendarPayload {
        content_key_id: teamcraft_proto::Base64Bytes::new(sealed.content_key_id.as_bytes().to_vec()),
        maybe_mls_epoch: None,
        ciphertext: teamcraft_proto::Base64Bytes::new(sealed.envelope),
      },
    ))
  }
}
