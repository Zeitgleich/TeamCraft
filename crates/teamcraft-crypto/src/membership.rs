//! Signed membership changes (e2ee.md §4.6, admin.md §2.2–§2.3).
//!
//! The server is untrusted, so "the server says Paul may add Anna" is never enough. Every add or
//! remove is a [`MembershipChange`] signed by the acting user's device key; the device key is
//! vouched for by the actor's pinned identity key, and the actor's right to make the change is
//! decided by a [`MembershipAuthority`] (backed by the signed admin roster and role assignments).
//! Member clients only commit, and only accept commits for, changes that pass
//! [`SignedMembershipChange::verify`].

use std::fmt;

use rand_core::CryptoRngCore;
use tls_codec::{DeserializeBytes as _, Serialize as _, TlsDeserializeBytes, TlsSerialize, TlsSize};

use crate::calendar::{CalendarScope, HeldCaldavPolicy};
use crate::channel_anchor::{Judged, Standing};
use crate::domain;
use crate::identity::{
  DeviceKeyPair, Ed25519Signature, IdentityError, IdentityPublicKey, SignedDeviceCertificate, VerifiedDevice,
};
use crate::ids::{ConversationId, DeviceId, UserId};

/// Version 2 binds the change to the group epoch it was signed in (security review A3).
pub(crate) const MEMBERSHIP_CHANGE_VERSION: u8 = 2;

/// Pinned identity keys of other users (trust on first use or OIDC-attested, e2ee.md §3).
/// Implemented by the client's contact store.
pub trait IdentityDirectory {
  fn pinned_identity(&self, user_id: UserId) -> Option<IdentityPublicKey>;

  /// Keys an admin's reset replaced (e2ee.md §6.7). They speak for the user only in a group that
  /// still holds one of the devices they certified, until those are removed from it.
  fn retired_identities(&self, user_id: UserId) -> Vec<IdentityPublicKey> {
    let _ = user_id;
    Vec::new()
  }

  /// Whether the user's newest signed device list names this device ([`crate::device_list`]).
  /// Checked before a device is added to a group. Users who never published a list have no
  /// answer to give; the implementation decides (e.g. by policy) whether to accept them.
  fn is_active_device(&self, device: &VerifiedDevice) -> bool {
    let _ = device;
    true
  }

  /// Like [`Self::is_active_device`], but fails closed: only a device that a verified signed
  /// device list names counts. Required where nobody else vouches for the device (a device joining
  /// a group on its own, e2ee.md §4.6).
  fn is_listed_device(&self, device: &VerifiedDevice) -> bool {
    let _ = device;
    false
  }

  /// Whether the user is a meeting guest (the server's word about the account's kind). A guest
  /// may commit changes to their own devices only: never add or remove anybody else, whatever
  /// the roster says (e2ee.md §4.6, "Meeting guests"). Wrongly answering `false` costs nothing
  /// the roster doesn't already decide; answering `true` for a member only restricts them.
  fn is_guest(&self, user_id: UserId) -> bool {
    let _ = user_id;
    false
  }

  /// Whether the user's signed device list names this device and doesn't revoke it (e2ee.md
  /// §4.6.5, check 3).
  ///
  /// - [`Judged::AsNamed`]: the list at `list_version` names it; later lists don't count.
  /// - [`Judged::Newest`]: the newest list this device holds names it unrevoked, and that list is
  ///   at least `list_version` (an older one can't name a device added later: `Unknown`). Here
  ///   `list_version` is only a lower bound: `0` asks "on the newest list", which is how a
  ///   properties change, naming no list version, is judged. An implementation must not look up
  ///   a list *at* version 0, or it refuses every move and rename.
  ///
  /// `Unknown` while the list isn't fetched or verified: the anchor grants nothing until it is.
  fn device_listing(&self, device: &VerifiedDevice, list_version: u64, judged: Judged) -> Standing {
    let _ = (device, list_version, judged);
    Standing::Unknown
  }
}

/// Decides whether a user may make a membership change in a conversation (admin.md §2.3).
///
/// The implementation must base its answer on signed data only – the admin roster rooted in the
/// server owner's identity key, signed space/channel role assignments and the signed workspace
/// policy – never on the server's word. That roster is not built yet; this trait is the seam.
pub trait MembershipAuthority {
  fn is_authorized(&self, actor: UserId, conversation_id: ConversationId, action: &MembershipAction) -> bool;

  /// Whether the user is a workspace owner or admin at `roster_version` of the signed roster
  /// (e2ee.md §4.6.5, check 4, moves and renames): with [`Judged::Newest`] that roster must also
  /// be fresh (the newest one held, and no newer one demotes or removes them). `Unknown` while the
  /// roster can't be verified: it grants nothing.
  fn workspace_signer(&self, user_id: UserId, roster_version: u64, judged: Judged) -> Standing {
    let _ = (user_id, roster_version, judged);
    Standing::Unknown
  }

  /// Whether the user was an admin of the space in the signed roster at `roster_version`, the one
  /// a team calendar's protection change names (docs/calendar.md §5.1). Judged as of that version,
  /// also by a device holding a newer roster (from its record of admin tenures), so every member
  /// decides alike. `Unknown` while the device can't tell (it holds an older roster, or none that
  /// verifies): read it first; it grants nothing.
  fn calendar_admin(&self, user_id: UserId, scope: CalendarScope, roster_version: u64) -> Standing {
    let _ = (user_id, scope, roster_version);
    Standing::Unknown
  }

  /// Whether the user was a member of `scope` the signed roster vouches for as no guest, as of
  /// `roster_version` (docs/calendar.md §5.1: any such member may make a group calendar readable).
  /// `Unknown` while the device can't tell: read the roster first; it grants nothing.
  fn calendar_member(&self, user_id: UserId, scope: CalendarScope, roster_version: u64) -> Standing {
    let _ = (user_id, scope, roster_version);
    Standing::Unknown
  }

  /// The signed instance policy's `calendar_caldav` rule with the policy version it is from;
  /// `None` while no verified policy is held, which allows nothing but switching back to encrypted.
  fn calendar_caldav(&self) -> Option<HeldCaldavPolicy> {
    None
  }
}

/// Random identifier of a change, so a member client can refuse to apply the same signed change
/// twice (e.g. the server replaying an old "add Anna" after Anna was removed again).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct ChangeId([u8; 16]);

/// What should happen to the conversation's membership.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum MembershipAction {
  /// Add all devices of a user; `history` tells the committing client which past content keys to
  /// share (e2ee.md §4.3).
  #[tls_codec(discriminant = 1)]
  AddUser { user_id: UserId, history: HistoryShare },
  /// Remove all devices of a user.
  #[tls_codec(discriminant = 2)]
  RemoveUser { user_id: UserId },
  /// Remove one device, e.g. a lost laptop.
  #[tls_codec(discriminant = 3)]
  RemoveDevice { user_id: UserId, device_id: DeviceId },
}

/// The "Share history" choice of the add dialog (e2ee.md §4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum HistoryShare {
  Full = 1,
  FromJoin = 2,
}

/// An unsigned membership change.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct MembershipChange {
  version: u8,
  change_id: ChangeId,
  conversation_id: ConversationId,
  /// The group epoch the signer saw. A change is only committed in that epoch, or a few later if
  /// nothing changed the target user since, so an old signed change can't be replayed (for example
  /// to re-add a user who was removed afterwards) to devices that never saw it.
  epoch: u64,
  action: MembershipAction,
}

/// A membership change with the actor's device certificate and device signature. This is the
/// "signed admin action" of admin.md §2.2 and travels in the authenticated data of the MLS commit.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct SignedMembershipChange {
  change: MembershipChange,
  signer: SignedDeviceCertificate,
  signature: Ed25519Signature,
}

/// A change whose signature, signer identity and authorization were checked. Only
/// [`SignedMembershipChange::verify`] creates it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedMembershipChange {
  change: MembershipChange,
  actor: VerifiedDevice,
}

#[derive(Debug, thiserror::Error)]
pub enum MembershipError {
  #[error("unsupported membership change version {0}")]
  UnsupportedVersion(u8),
  #[error("no pinned identity key for signer {0}")]
  UnknownSigner(UserId),
  #[error("signer's device certificate is invalid: {0}")]
  InvalidSignerCertificate(IdentityError),
  #[error("membership change signature is invalid")]
  InvalidSignature,
  #[error("signing device does not match the certificate passed along")]
  CertificateMismatch,
  #[error("user {actor} may not perform {action:?} in conversation {conversation_id}")]
  Unauthorized {
    actor: UserId,
    conversation_id: ConversationId,
    action: MembershipAction,
  },
  #[error("encoding failed: {0}")]
  Encoding(#[from] tls_codec::Error),
}

impl MembershipError {
  /// Whether the data is in a newer format than this version reads: the app has to update,
  /// it is neither damaged nor tampered with (#2707).
  pub fn is_from_newer_version(&self) -> bool {
    matches!(self, Self::UnsupportedVersion(version) if *version > MEMBERSHIP_CHANGE_VERSION)
  }
}

impl ChangeId {
  pub fn generate(rng: &mut impl CryptoRngCore) -> Self {
    let mut bytes = [0u8; 16];
    rng.fill_bytes(&mut bytes);
    Self(bytes)
  }

  /// Restores a change ID from local storage (replay protection survives restarts).
  pub fn from_bytes(bytes: [u8; 16]) -> Self {
    Self(bytes)
  }

  pub fn as_bytes(&self) -> &[u8; 16] {
    &self.0
  }
}

impl fmt::Debug for ChangeId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("ChangeId(")?;
    for byte in self.0 {
      write!(f, "{byte:02x}")?;
    }
    f.write_str(")")
  }
}

impl MembershipAction {
  /// The user whose membership changes.
  pub fn target_user(&self) -> UserId {
    match self {
      Self::AddUser { user_id, .. } | Self::RemoveUser { user_id } | Self::RemoveDevice { user_id, .. } => {
        *user_id
      },
    }
  }
}

impl MembershipChange {
  pub fn new(
    conversation_id: ConversationId,
    epoch: u64,
    action: MembershipAction,
    rng: &mut impl CryptoRngCore,
  ) -> Self {
    Self {
      version: MEMBERSHIP_CHANGE_VERSION,
      change_id: ChangeId::generate(rng),
      conversation_id,
      epoch,
      action,
    }
  }

  pub fn change_id(&self) -> ChangeId {
    self.change_id
  }

  pub fn conversation_id(&self) -> ConversationId {
    self.conversation_id
  }

  /// The group epoch the change was signed for.
  pub fn epoch(&self) -> u64 {
    self.epoch
  }

  pub fn action(&self) -> &MembershipAction {
    &self.action
  }

  /// Signs the change with the actor's device key. `certificate` must be that device's certificate.
  pub fn sign(
    self,
    device: &DeviceKeyPair,
    certificate: SignedDeviceCertificate,
  ) -> Result<SignedMembershipChange, MembershipError> {
    let claimed = certificate.unverified();
    let own = device.public_keys();
    if claimed.user_id != device.user_id()
      || claimed.device_id != own.device_id
      || claimed.signing_key != own.signing_key
    {
      return Err(MembershipError::CertificateMismatch);
    }
    let signature = device.sign_labeled(domain::MEMBERSHIP_CHANGE, &self.tls_serialize_detached()?);
    Ok(SignedMembershipChange {
      change: self,
      signer: certificate,
      signature,
    })
  }
}

impl SignedMembershipChange {
  pub fn to_bytes(&self) -> Result<Vec<u8>, MembershipError> {
    Ok(self.tls_serialize_detached()?)
  }

  pub fn from_bytes(bytes: &[u8]) -> Result<Self, MembershipError> {
    Ok(Self::tls_deserialize_exact_bytes(bytes)?)
  }

  /// The claimed, unverified change. Don't act on it before [`Self::verify`].
  pub fn unverified(&self) -> &MembershipChange {
    &self.change
  }

  /// The claimed, unverified signer: whose identity key to look up before [`Self::verify`].
  pub fn signer_user(&self) -> UserId {
    self.signer.unverified().user_id
  }

  /// Checks the signer's certificate against its pinned identity key, the device signature over
  /// the change and the signer's authorization for the action.
  pub fn verify(
    &self,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<VerifiedMembershipChange, MembershipError> {
    let signer_user = self.signer.unverified().user_id;
    let pinned = directory
      .pinned_identity(signer_user)
      .ok_or(MembershipError::UnknownSigner(signer_user))?;
    let actor = self.verify_signed_by(&pinned)?;
    if !authority.is_authorized(actor.user_id(), self.change.conversation_id, &self.change.action) {
      return Err(MembershipError::Unauthorized {
        actor: actor.user_id(),
        conversation_id: self.change.conversation_id,
        action: self.change.action,
      });
    }
    Ok(VerifiedMembershipChange {
      change: self.change.clone(),
      actor,
    })
  }

  /// Checks the version, the signer's certificate against `identity` and the device signature
  /// over the change, and nothing about the signer's right to make it. For a strict channel
  /// (e2ee.md §4.6.2), whose context names the identity key a role holder signs under; the caller
  /// judges the right.
  pub fn verify_signed_by(&self, identity: &IdentityPublicKey) -> Result<VerifiedDevice, MembershipError> {
    if self.change.version != MEMBERSHIP_CHANGE_VERSION {
      return Err(MembershipError::UnsupportedVersion(self.change.version));
    }
    let actor = self
      .signer
      .verify(identity)
      .map_err(MembershipError::InvalidSignerCertificate)?;
    actor
      .signing_key()
      .verify_labeled(
        domain::MEMBERSHIP_CHANGE,
        &self.change.tls_serialize_detached()?,
        &self.signature,
      )
      .map_err(|_| MembershipError::InvalidSignature)?;
    Ok(actor)
  }
}

impl VerifiedMembershipChange {
  pub fn change(&self) -> &MembershipChange {
    &self.change
  }

  pub fn actor(&self) -> &VerifiedDevice {
    &self.actor
  }
}

#[cfg(test)]
pub(crate) mod tests {
  use std::collections::{HashMap, HashSet};

  use rand_core::OsRng;

  use super::*;
  use crate::identity::IdentityKeyPair;

  const CONVERSATION: ConversationId = ConversationId::new(500);
  const ANNA: UserId = UserId::new(2);

  #[test]
  fn signed_change_round_trips_and_verifies() {
    let admin = TestUser::new(1);
    let directory = TestDirectory::with(&[&admin]);
    let authority = TestAuthority::allowing(&[admin.user_id]);
    let change = add_anna();
    let signed = change
      .clone()
      .sign(&admin.device, admin.certificate.clone())
      .unwrap();

    let decoded = SignedMembershipChange::from_bytes(&signed.to_bytes().unwrap()).unwrap();
    let verified = decoded.verify(&directory, &authority).unwrap();

    assert_eq!(verified.change(), &change);
    assert_eq!(verified.actor().user_id(), admin.user_id);
    assert_eq!(verified.change().action().target_user(), ANNA);
  }

  #[test]
  fn any_cross_signed_device_of_the_actor_may_sign() {
    let admin = TestUser::new(1);
    let admin_phone = admin.new_device(101);
    let directory = TestDirectory::with(&[&admin]);
    let signed = add_anna()
      .sign(&admin_phone.device, admin_phone.certificate.clone())
      .unwrap();
    let verified = signed
      .verify(&directory, &TestAuthority::allowing(&[admin.user_id]))
      .unwrap();
    assert_eq!(verified.actor().device_id(), DeviceId::new(101));
  }

  mod rejection {
    use super::*;

    #[test]
    fn rejects_unauthorized_actor() {
      let member = TestUser::new(3);
      let directory = TestDirectory::with(&[&member]);
      let signed = add_anna()
        .sign(&member.device, member.certificate.clone())
        .unwrap();

      assert!(matches!(
        signed.verify(&directory, &TestAuthority::allowing(&[])),
        Err(MembershipError::Unauthorized { .. })
      ));
    }

    #[test]
    fn rejects_unsigned_change() {
      // A change with an all-zero "signature", as a server would have to forge it.
      let admin = TestUser::new(1);
      let mut signed = add_anna().sign(&admin.device, admin.certificate.clone()).unwrap();
      signed.signature = Ed25519Signature::from_bytes([0; 64]);

      assert!(matches!(
        signed.verify(
          &TestDirectory::with(&[&admin]),
          &TestAuthority::allowing(&[admin.user_id])
        ),
        Err(MembershipError::InvalidSignature)
      ));
    }

    #[test]
    fn rejects_change_signed_by_other_device() {
      // The server swaps in the admin's certificate but signs with a key of its own.
      let admin = TestUser::new(1);
      let server = TestUser::new(1);
      let forged = add_anna()
        .sign(&server.device, server.certificate.clone())
        .unwrap();
      let swapped = SignedMembershipChange {
        signer: admin.certificate.clone(),
        ..forged
      };

      assert!(matches!(
        swapped.verify(
          &TestDirectory::with(&[&admin]),
          &TestAuthority::allowing(&[admin.user_id])
        ),
        Err(MembershipError::InvalidSignature)
      ));
    }

    #[test]
    fn rejects_signer_certified_by_unpinned_identity() {
      // The server invents a device for the admin, certified by an identity key it controls.
      let admin = TestUser::new(1);
      let impostor = TestUser::new(1);
      let signed = add_anna()
        .sign(&impostor.device, impostor.certificate.clone())
        .unwrap();

      assert!(matches!(
        signed.verify(
          &TestDirectory::with(&[&admin]),
          &TestAuthority::allowing(&[admin.user_id])
        ),
        Err(MembershipError::InvalidSignerCertificate(
          IdentityError::IdentityKeyMismatch
        ))
      ));
      assert!(matches!(
        signed.verify(
          &TestDirectory::with(&[]),
          &TestAuthority::allowing(&[admin.user_id])
        ),
        Err(MembershipError::UnknownSigner(_))
      ));
    }

    #[test]
    fn rejects_tampered_action_or_conversation() {
      let admin = TestUser::new(1);
      let directory = TestDirectory::with(&[&admin]);
      let authority = TestAuthority::allowing(&[admin.user_id]);
      let signed = add_anna().sign(&admin.device, admin.certificate.clone()).unwrap();

      let mut other_user = signed.clone();
      other_user.change.action = MembershipAction::AddUser {
        user_id: UserId::new(66),
        history: HistoryShare::Full,
      };
      let mut other_history = signed.clone();
      other_history.change.action = MembershipAction::AddUser {
        user_id: ANNA,
        history: HistoryShare::Full,
      };
      let mut other_conversation = signed.clone();
      other_conversation.change.conversation_id = ConversationId::new(501);
      let mut other_epoch = signed.clone();
      other_epoch.change.epoch = 9;

      for tampered in [other_user, other_history, other_conversation, other_epoch] {
        assert!(matches!(
          tampered.verify(&directory, &authority),
          Err(MembershipError::InvalidSignature)
        ));
      }
    }

    #[test]
    fn rejects_signing_with_foreign_certificate() {
      let admin = TestUser::new(1);
      let other = TestUser::new(4);
      assert!(matches!(
        add_anna().sign(&admin.device, other.certificate.clone()),
        Err(MembershipError::CertificateMismatch)
      ));
    }

    #[test]
    fn rejects_unknown_version_and_malformed_bytes() {
      let admin = TestUser::new(1);
      let mut signed = add_anna().sign(&admin.device, admin.certificate.clone()).unwrap();
      signed.change.version = 7;
      assert!(matches!(
        signed.verify(
          &TestDirectory::with(&[&admin]),
          &TestAuthority::allowing(&[admin.user_id])
        ),
        Err(MembershipError::UnsupportedVersion(7))
      ));
      assert!(SignedMembershipChange::from_bytes(&[]).is_err());
      let mut bytes = add_anna()
        .sign(&admin.device, admin.certificate.clone())
        .unwrap()
        .to_bytes()
        .unwrap();
      bytes[1 + 16 + 8 + 8] = 9; // unknown action discriminant
      assert!(SignedMembershipChange::from_bytes(&bytes).is_err());
    }
  }

  fn add_anna() -> MembershipChange {
    MembershipChange::new(
      CONVERSATION,
      0,
      MembershipAction::AddUser {
        user_id: ANNA,
        history: HistoryShare::FromJoin,
      },
      &mut OsRng,
    )
  }

  /// A user with one device, for tests across modules.
  pub(crate) struct TestUser {
    pub(crate) user_id: UserId,
    pub(crate) identity: IdentityKeyPair,
    pub(crate) device: DeviceKeyPair,
    pub(crate) certificate: SignedDeviceCertificate,
  }

  impl TestUser {
    pub(crate) fn new(user_id: u64) -> Self {
      Self::with_identity(user_id, IdentityKeyPair::generate(&mut OsRng), user_id * 100)
    }

    /// Another device of the same user, certified by the same identity key.
    pub(crate) fn new_device(&self, device_id: u64) -> Self {
      Self::with_identity(
        self.user_id.get(),
        IdentityKeyPair::from_secret(&self.identity.to_secret()),
        device_id,
      )
    }

    fn with_identity(user_id: u64, identity: IdentityKeyPair, device_id: u64) -> Self {
      let user_id = UserId::new(user_id);
      let device = DeviceKeyPair::generate(user_id, DeviceId::new(device_id), &mut OsRng);
      let certificate = identity.certify_device(user_id, &device.public_keys()).unwrap();
      Self {
        user_id,
        identity,
        device,
        certificate,
      }
    }
  }

  #[derive(Default)]
  pub(crate) struct TestDirectory(HashMap<UserId, IdentityPublicKey>);

  impl TestDirectory {
    pub(crate) fn with(users: &[&TestUser]) -> Self {
      Self(
        users
          .iter()
          .map(|user| (user.user_id, user.identity.public_key()))
          .collect(),
      )
    }
  }

  impl IdentityDirectory for TestDirectory {
    fn pinned_identity(&self, user_id: UserId) -> Option<IdentityPublicKey> {
      self.0.get(&user_id).copied()
    }

    /// Every test device counts as named in its user's signed device list.
    fn is_listed_device(&self, _device: &VerifiedDevice) -> bool {
      true
    }

    fn device_listing(&self, _device: &VerifiedDevice, _list_version: u64, _judged: Judged) -> Standing {
      Standing::Confirmed
    }
  }

  /// Lets the listed users make any change, plus everyone remove themselves. The second set holds
  /// rights from the server's roles (space admins, custom schemes): any change, but no workspace
  /// signer.
  pub(crate) struct TestAuthority(HashSet<UserId>, HashSet<UserId>);

  impl TestAuthority {
    pub(crate) fn allowing(users: &[UserId]) -> Self {
      Self(users.iter().copied().collect(), HashSet::new())
    }

    /// Also lets `users` make any change by a server role that isn't signed (e2ee.md §4.6.2, D2).
    pub(crate) fn with_schemes(mut self, users: &[UserId]) -> Self {
      self.1 = users.iter().copied().collect();
      self
    }
  }

  impl MembershipAuthority for TestAuthority {
    fn is_authorized(
      &self,
      actor: UserId,
      _conversation_id: ConversationId,
      action: &MembershipAction,
    ) -> bool {
      self.0.contains(&actor) || self.1.contains(&actor) || action.target_user() == actor
    }

    /// The listed users are workspace admins of every roster.
    fn workspace_signer(&self, user_id: UserId, _roster_version: u64, _judged: Judged) -> Standing {
      if self.0.contains(&user_id) {
        Standing::Confirmed
      } else {
        Standing::Refused
      }
    }
  }
}
