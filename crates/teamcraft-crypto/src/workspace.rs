//! Signatures on the workspace's append-only logs: the admin roster and the policy (admin.md §2.3,
//! e2ee.md §11), each channel's role log (e2ee.md §4.6.1, issue #380), and a channel's deletion
//! (e2ee.md §4.6, issue #1135), a space's deletion (e2ee.md §4.6.5, issue #1727), a custom emoji (e2ee.md §4.13, issue #207) and a sticker pack
//! (e2ee.md §4.14, issue #2132) and a compliance export request (e2ee.md §11.4, issue #2134), which
//! are entries of no log but signed and verified the same way.
//!
//! An entry is signed by a device key over its log, version and payload; the signature travels
//! together with the device certificate, so a client can check it against the signer's identity
//! key without asking the server. Which identity keys may sign is the caller's decision: owners of
//! the roster chain (rooted in the first owner pinned on first use) for the workspace logs, the
//! channel's verified admins and the roster's admins for a channel's role log.

use sha2::{Digest, Sha256};
use tls_codec::{
  DeserializeBytes as _, Serialize as _, TlsDeserializeBytes, TlsSerialize, TlsSize, VLByteSlice,
};

use crate::domain;
use crate::identity::{
  DeviceKeyPair, Ed25519Signature, IdentityError, SignedDeviceCertificate, VerifiedDevice,
};
use crate::membership::IdentityDirectory;

/// Which log an entry belongs to; part of the signed data, so an entry can't move between logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum WorkspaceLog {
  Roster = 1,
  Policy = 2,
  /// One channel's role assignments; the payload names the channel.
  ChannelRoles = 3,
  /// A channel's signed deletion: the "version" is the group epoch it was signed for and the
  /// payload names the channel, so a role entry can't pass for a deletion or the other way round.
  ChannelDeletion = 4,
  /// A custom emoji of the workspace (issue #207): the "version" is when it was signed, and the
  /// payload names the emoji and its picture's hash.
  CustomEmoji = 5,
  /// A channel's founding in its anchor (e2ee.md §4.6.5): the "version" is the anchor's format
  /// and the payload is the founding with its first properties.
  ChannelAnchor = 6,
  /// A move or rename of an anchored channel: the "version" is the new properties version and
  /// the payload a `ChannelPropertiesChange` naming the channel and its founding.
  ChannelProperties = 7,
  /// A strict channel's roles change (e2ee.md §4.6.2): the "version" is the roles' version and the
  /// payload a `StrictRolesChange` naming the channel. Its own kind, so a §4.6.1 role entry, which
  /// a channel's founder may have signed on trust at first use, never passes for one.
  StrictRoles = 8,
  /// A space's deletion by a workspace owner or admin (e2ee.md §4.6.5, D7, issue #1727): the
  /// "version" is its signing time and the payload names the space and every channel the deleter
  /// was shown in it, so it can't pass for a channel's deletion or the other way round.
  SpaceDeletion = 9,
  /// A sticker pack of the workspace (e2ee.md §4.14, issue #2132): the "version" is the pack's
  /// version and the payload the whole pack, so an emoji's document can't pass for a pack.
  StickerPack = 10,
  /// A compliance export request (e2ee.md §11.4, issue #2134), signed by the requesting admin and
  /// each approving one over the same bytes: the "version" is the request's format and the payload
  /// the request, so no other signed document can pass for an approval.
  ComplianceExport = 11,
  /// An admin gives up a person's identity key (e2ee.md §6.7, issue #2803): the "version" is the
  /// document's format, and the payload names the person and the key.
  IdentityReset = 12,
  /// An admin vouches for the key a reset person enrolled with (e2ee.md §6.7.2). Its own kind, so
  /// giving up a key never passes for vouching for one.
  IdentityConfirmation = 13,
}

/// The signature field of a log entry: the signer's device certificate and its signature.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
struct SignedLogEntry {
  signer: SignedDeviceCertificate,
  signature: Ed25519Signature,
}

#[derive(TlsSerialize, TlsSize)]
struct SigningInput<'a> {
  log: WorkspaceLog,
  version: u64,
  payload: VLByteSlice<'a>,
}

/// Input of [`log_entry_hash`].
#[derive(TlsSerialize, TlsSize)]
struct HashInput<'a> {
  log: WorkspaceLog,
  version: u64,
  payload: VLByteSlice<'a>,
  signature: VLByteSlice<'a>,
}

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceLogError {
  #[error("signer {0} is not a trusted owner")]
  UntrustedSigner(crate::ids::UserId),
  #[error("signer's device certificate is invalid: {0}")]
  InvalidCertificate(IdentityError),
  #[error("log entry signature is invalid")]
  InvalidSignature,
  #[error("encoding failed: {0}")]
  Encoding(#[from] tls_codec::Error),
}

/// Signs an entry; the result goes into the entry's `signature` field.
pub fn sign_log_entry(
  device: &DeviceKeyPair,
  certificate: &SignedDeviceCertificate,
  log: WorkspaceLog,
  version: u64,
  payload: &[u8],
) -> Result<Vec<u8>, WorkspaceLogError> {
  let input = SigningInput {
    log,
    version,
    payload: VLByteSlice(payload),
  }
  .tls_serialize_detached()?;
  let signature = device.sign_labeled(domain::WORKSPACE_LOG, &input);
  Ok(
    SignedLogEntry {
      signer: certificate.clone(),
      signature,
    }
    .tls_serialize_detached()?,
  )
}

/// The signer an entry claims, unverified: whose identity key to look up (pin) before
/// [`verify_log_entry`].
pub fn claimed_signer(signature: &[u8]) -> Result<crate::ids::UserId, WorkspaceLogError> {
  Ok(
    SignedLogEntry::tls_deserialize_exact_bytes(signature)?
      .signer
      .unverified()
      .user_id,
  )
}

/// Verifies an entry against the identity keys in `owners` (those who may sign this entry).
/// Returns the signing device.
pub fn verify_log_entry(
  signature: &[u8],
  log: WorkspaceLog,
  version: u64,
  payload: &[u8],
  owners: &impl IdentityDirectory,
) -> Result<VerifiedDevice, WorkspaceLogError> {
  let entry = SignedLogEntry::tls_deserialize_exact_bytes(signature)?;
  let signer = entry.signer.unverified().user_id;
  let identity = owners
    .pinned_identity(signer)
    .ok_or(WorkspaceLogError::UntrustedSigner(signer))?;
  let device = entry
    .signer
    .verify(&identity)
    .map_err(WorkspaceLogError::InvalidCertificate)?;
  let input = SigningInput {
    log,
    version,
    payload: VLByteSlice(payload),
  }
  .tls_serialize_detached()?;
  device
    .signing_key()
    .verify_labeled(domain::WORKSPACE_LOG, &input, &entry.signature)
    .map_err(|_| WorkspaceLogError::InvalidSignature)?;
  Ok(device)
}

/// The hash of a whole log entry (signature included). The next entry's signed document names it,
/// so the entries form a chain: a server that shows two clients different entries for one version
/// can be caught by comparing heads (security review A6).
pub fn log_entry_hash(
  log: WorkspaceLog,
  version: u64,
  payload: &[u8],
  signature: &[u8],
) -> Result<[u8; 32], WorkspaceLogError> {
  let input = HashInput {
    log,
    version,
    payload: VLByteSlice(payload),
    signature: VLByteSlice(signature),
  }
  .tls_serialize_detached()?;
  Ok(Sha256::digest(domain::labeled(domain::WORKSPACE_LOG_HASH, &input)).into())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::membership::tests::{TestDirectory, TestUser};

  const PAYLOAD: &[u8] = br#"{"version":1}"#;

  #[test]
  fn owner_signature_verifies() {
    let owner = TestUser::new(1);
    let signature = sign_log_entry(
      &owner.device,
      &owner.certificate,
      WorkspaceLog::Policy,
      1,
      PAYLOAD,
    )
    .unwrap();
    let device = verify_log_entry(
      &signature,
      WorkspaceLog::Policy,
      1,
      PAYLOAD,
      &TestDirectory::with(&[&owner]),
    )
    .unwrap();
    assert_eq!(device.user_id(), owner.user_id);
  }

  mod rejection {
    use super::*;

    /// A role entry of the right person can't be replayed as a deletion, with the same version and
    /// payload.
    #[test]
    fn a_signature_for_another_log_does_not_verify_as_a_deletion() {
      let owner = TestUser::new(1);
      let signature = sign_log_entry(
        &owner.device,
        &owner.certificate,
        WorkspaceLog::ChannelRoles,
        7,
        PAYLOAD,
      )
      .unwrap();
      assert!(matches!(
        verify_log_entry(
          &signature,
          WorkspaceLog::ChannelDeletion,
          7,
          PAYLOAD,
          &TestDirectory::with(&[&owner]),
        ),
        Err(WorkspaceLogError::InvalidSignature)
      ));
    }

    /// A channel's deletion can't pass for a space's deletion, nor the other way round, with the
    /// same version and payload (#1727).
    #[test]
    fn channel_and_space_deletions_do_not_verify_as_each_other() {
      let owner = TestUser::new(1);
      let directory = TestDirectory::with(&[&owner]);
      for (signed_as, verified_as) in [
        (WorkspaceLog::ChannelDeletion, WorkspaceLog::SpaceDeletion),
        (WorkspaceLog::SpaceDeletion, WorkspaceLog::ChannelDeletion),
        (WorkspaceLog::ChannelProperties, WorkspaceLog::SpaceDeletion),
        (WorkspaceLog::CustomEmoji, WorkspaceLog::StickerPack),
        (WorkspaceLog::StickerPack, WorkspaceLog::CustomEmoji),
        (WorkspaceLog::IdentityReset, WorkspaceLog::IdentityConfirmation),
        (WorkspaceLog::IdentityConfirmation, WorkspaceLog::IdentityReset),
        (WorkspaceLog::ComplianceExport, WorkspaceLog::IdentityReset),
      ] {
        let signature = sign_log_entry(&owner.device, &owner.certificate, signed_as, 7, PAYLOAD).unwrap();
        assert!(matches!(
          verify_log_entry(&signature, verified_as, 7, PAYLOAD, &directory),
          Err(WorkspaceLogError::InvalidSignature)
        ));
        assert!(verify_log_entry(&signature, signed_as, 7, PAYLOAD, &directory).is_ok());
      }
    }

    #[test]
    fn rejects_non_owner_and_forged_identity() {
      let owner = TestUser::new(1);
      let admin = TestUser::new(2);
      let impostor = TestUser::new(1);
      let owners = TestDirectory::with(&[&owner]);
      let by_admin = sign_log_entry(
        &admin.device,
        &admin.certificate,
        WorkspaceLog::Roster,
        1,
        PAYLOAD,
      )
      .unwrap();
      let by_impostor = sign_log_entry(
        &impostor.device,
        &impostor.certificate,
        WorkspaceLog::Roster,
        1,
        PAYLOAD,
      )
      .unwrap();

      assert!(matches!(
        verify_log_entry(&by_admin, WorkspaceLog::Roster, 1, PAYLOAD, &owners),
        Err(WorkspaceLogError::UntrustedSigner(_))
      ));
      assert!(matches!(
        verify_log_entry(&by_impostor, WorkspaceLog::Roster, 1, PAYLOAD, &owners),
        Err(WorkspaceLogError::InvalidCertificate(_))
      ));
    }

    #[test]
    fn rejects_entry_moved_to_other_version_log_or_payload() {
      let owner = TestUser::new(1);
      let owners = TestDirectory::with(&[&owner]);
      let signature = sign_log_entry(
        &owner.device,
        &owner.certificate,
        WorkspaceLog::Policy,
        3,
        PAYLOAD,
      )
      .unwrap();
      for (log, version, payload) in [
        (WorkspaceLog::Roster, 3, PAYLOAD),
        (WorkspaceLog::ChannelRoles, 3, PAYLOAD),
        (WorkspaceLog::Policy, 4, PAYLOAD),
        (WorkspaceLog::Policy, 3, br#"{"version":3}"#.as_slice()),
      ] {
        assert!(matches!(
          verify_log_entry(&signature, log, version, payload, &owners),
          Err(WorkspaceLogError::InvalidSignature)
        ));
      }
      assert!(verify_log_entry(&[1, 2, 3], WorkspaceLog::Policy, 3, PAYLOAD, &owners).is_err());
    }
  }
}
