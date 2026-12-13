//! Strict channels (e2ee.md §4.6.2, issue #1197): a channel whose membership changes only signed
//! channel admins (and moderators, for plain members) may make, with the switch and the roles in
//! the MLS group context.
//!
//! The roles live in the group context extension [`STRICT_ROLES_EXTENSION_TYPE`]: every member of
//! an epoch holds the same context (it goes into the key schedule), so every member judges a commit
//! from the same data and the server can't show two versions of the rule. The extension holds the
//! last [`SignedStrictRolesChange`], which verifies on its own: the roles, their version and the
//! chain hash, signed by a channel admin of the context or by a workspace owner or admin.
//!
//! This module is the pure part: the encoding, the hash chain, signing, and the verdicts,
//! [`StrictRoles::check_change`] (who may change the roles), [`membership_verdict`] (who may add
//! or remove whom) and [`verify_chain`] (the roles a device that fell out carries forward along the
//! changes the server kept). Where the extension sits in the group, and how a commit's signer is
//! tied to a leaf, is [`crate::mls::ConversationGroup`]'s.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use tls_codec::{
  DeserializeBytes as _, Serialize as _, Size as _, TlsDeserializeBytes, TlsSerialize, TlsSize, VLBytes,
};

use crate::channel_anchor::{Judged, Standing};
use crate::domain;
use crate::identity::{DeviceKeyPair, IdentityPublicKey, SignedDeviceCertificate, VerifiedDevice};
use crate::ids::{ConversationId, UserId};
use crate::membership::{IdentityDirectory, MembershipAction, MembershipAuthority};
use crate::workspace::{WorkspaceLog, WorkspaceLogError, claimed_signer, sign_log_entry, verify_log_entry};

/// The private-use group context extension type of a strict channel's roles (RFC 9420 §17.3).
/// Present means strict; absent means §4.6. Nothing else switches it.
pub const STRICT_ROLES_EXTENSION_TYPE: u16 = 0xF7C0;
/// The encoding this code writes and reads. A newer one: the app has to update (and a leaf of
/// this version never announced it, so it can't be in such a group).
pub const STRICT_ROLES_FORMAT: u8 = 1;
/// Default of the client setting `max_strict_roles`: admins and moderators one context names. The
/// extension travels in every welcome and group information, so it stays small. A constant for the
/// verdict: every member must decide alike, or the group splits.
pub const MAX_STRICT_ROLES: usize = 64;
/// A larger extension isn't parsed (64 roles of about 50 bytes, the signed entry and headroom).
pub const MAX_STRICT_ROLES_BYTES: usize = 8 * 1024;
/// How many epochs after `signed_for_epoch` a roles change may still be committed (§4.6,
/// "Freshness"). A constant, not a setting, for the same reason.
pub const STRICT_CHANGE_WINDOW_EPOCHS: u64 = 32;
/// The private-use group context extension type that records where a channel's roles chain
/// stopped when strict was turned off: a [`StrictOff`]. It takes the roles extension's place, so a
/// later turning on continues the chain (e2ee.md §4.6.2, "Turning it off"). Every leaf announces it
/// (whether or not the app implements strict channels): the context of a channel that was strict
/// once keeps it, and openmls admits only leaves that announce every context extension.
pub const STRICT_OFF_EXTENSION_TYPE: u16 = 0xF7C3;
/// The encoding of a [`StrictOff`] this code writes and reads.
pub const STRICT_OFF_FORMAT: u8 = 1;
/// Marks a commit's authenticated data as a [`SignedStrictRolesChange`].
pub const STRICT_ROLES_AAD_MAGIC: &[u8] = b"TCSR";
/// The highest version a roles change may carry: what the server stores with its commit (a signed
/// 64-bit integer). A constant for the verdict, in a group as along the chain: a change above it
/// could never be committed, so the roles would be stuck.
pub const MAX_STRICT_ROLES_VERSION: u64 = i64::MAX as u64;

/// A role a strict channel's context names. Members are implicit and never listed.
#[derive(
  Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, TlsSerialize, TlsDeserializeBytes, TlsSize,
)]
#[repr(u8)]
pub enum StrictRoleKind {
  Admin = 1,
  /// May remove plain members and add nobody (D1).
  Moderator = 2,
}

/// One person's role, with the identity key their signatures are verified against: the context's,
/// not the server's directory, so every member verifies alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct StrictRole {
  pub user_id: UserId,
  pub role: StrictRoleKind,
  pub identity_key: IdentityPublicKey,
}

/// In which role a roles change was signed. Signed, so a change can't be passed off under the
/// other rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum StrictSignerRole {
  /// An admin of the context being changed, with a leaf in the tree.
  ChannelAdmin = 1,
  /// A workspace owner or admin of a fresh roster at `roster_version`.
  Workspace = 2,
}

/// A change of a strict channel's roles, the payload of a [`WorkspaceLog::StrictRoles`] entry
/// (e2ee.md §4.6.2, "Role changes while strict"). With `roles` empty it turns strict off.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct StrictRolesChange {
  pub conversation_id: ConversationId,
  /// One up per change. The first change that turns strict on starts the chain at any version.
  pub version: u64,
  /// [`StrictRolesChange::hash`] of the change this one replaces: the "off" for turning strict
  /// on again; zero for turning it on the first time.
  pub prev_hash: StrictHash,
  /// The epoch the signer saw; accepted up to [`STRICT_CHANGE_WINDOW_EPOCHS`] later.
  pub signed_for_epoch: u64,
  pub signer_role: StrictSignerRole,
  /// For a workspace signer: the roster that made them one; 0 otherwise.
  pub roster_version: u64,
  /// The channel role log entry (§4.6.1) this mirrors, for the UI and the history: never decided
  /// on.
  pub role_log_version: u64,
  pub role_log_hash: StrictHash,
  /// Ascending by user, each user once, at most [`MAX_STRICT_ROLES`].
  pub roles: Vec<StrictRole>,
}

/// A roles change with its signature: the extension's content, and the authenticated data of the
/// commit that makes it (after [`STRICT_ROLES_AAD_MAGIC`]).
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct SignedStrictRolesChange {
  change: StrictRolesChange,
  /// A workspace log entry signature (kind [`WorkspaceLog::StrictRoles`], version = the change's)
  /// over `change`.
  entry: VLBytes,
}

/// The extension as it sits in the group context.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct StrictRoles {
  format: u8,
  last_change: SignedStrictRolesChange,
}

/// Where a channel's roles chain stopped when strict was turned off: the version and chain hash of
/// the change that turned it off. The group context carries it in place of the roles
/// ([`STRICT_OFF_EXTENSION_TYPE`]), so every member judges a later turning on against the same
/// predecessor (#2481). Its content was verified when the commit that turned strict off was judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct StrictOff {
  format: u8,
  version: u64,
  hash: StrictHash,
}

/// What a channel's group context says about its roles, before a roles change: the predecessor a
/// change is judged against ([`StrictRoles::check_change`]).
#[derive(Clone, Copy, Debug)]
pub enum StrictState<'a> {
  /// Never strict in this group: turning strict on starts the chain at any version.
  NeverStrict,
  /// Strict was turned off: turning it on again continues the chain after this "off".
  Off(&'a StrictOff),
  Strict(&'a StrictRoles),
}

/// A SHA-256 value of the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct StrictHash([u8; 32]);

/// The signer of a membership change as the verdict sees them (e2ee.md §4.6.2, "Who may do what").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrictSigner {
  /// An admin of the context, signing with a device that has a leaf.
  ChannelAdmin,
  /// A moderator of the context, signing with a device that has a leaf.
  Moderator,
  /// A workspace owner or admin of a fresh roster.
  Workspace,
  /// Anybody else: a member, guest, space admin or scheme holder (D2), a role holder without a
  /// leaf, or a user outside the group.
  Other,
}

/// Why a strict channel's roles or one of its commits are refused.
#[derive(Debug, thiserror::Error)]
pub enum StrictRolesError {
  #[error("strict roles of {size} bytes are larger than {max}")]
  TooLarge { size: usize, max: usize },
  /// A newer format or role: the app has to update.
  #[error("strict roles in a newer format; the app has to update")]
  MustUpdate,
  #[error("strict roles don't parse: {0}")]
  Malformed(tls_codec::Error),
  #[error("roles change for conversation {0}, not this one")]
  WrongConversation(ConversationId),
  #[error("{0} roles, more than {MAX_STRICT_ROLES}")]
  TooManyRoles(usize),
  #[error("roles aren't ascending by user, each once")]
  UnorderedRoles,
  #[error("strict roles without an admin")]
  NoAdmin,
  #[error("no admin of the new roles has a leaf in the group")]
  NoAdminWithLeaf,
  #[error("roles change to version {offered}, expected {expected}")]
  WrongVersion { expected: u64, offered: u64 },
  #[error("roles change doesn't continue the current roles")]
  BrokenChain,
  #[error("roles change signed in epoch {signed_epoch} is stale in epoch {current_epoch}")]
  Stale { signed_epoch: u64, current_epoch: u64 },
  #[error("roles change signature: {0}")]
  Signature(WorkspaceLogError),
  #[error("{0} may not make this roles change")]
  NotAllowed(UserId),
  /// The roster that makes the signer a workspace owner or admin can't be verified yet: hold the
  /// commit back and read the roster again; it isn't refused for that.
  #[error("roster version {0} can't be verified yet")]
  RosterUnknown(u64),
  /// The signed device list of a channel admin who signed a link of the chain ([`verify_chain`])
  /// can't be verified yet, or doesn't name the signing device: read it again; nothing is refused
  /// for it.
  #[error("the device list of {0} can't be verified yet")]
  DeviceListUnknown(UserId),
  /// No change of this version continues the chain, but changes of later versions follow: a link
  /// is missing ([`verify_chain`]).
  #[error("no roles change of version {0} continues the chain, but later ones follow")]
  ChainGap(u64),
  /// Two signed changes of one version both continue the chain ([`verify_chain`]): the device can't
  /// tell which one the group took.
  #[error("the roles chain forks")]
  AmbiguousChain,
  /// The roles are at [`MAX_STRICT_ROLES_VERSION`]: no change can follow them.
  #[error("roles version {0} has no next version")]
  VersionExhausted(u64),
  #[error("strict is off; there is nothing to turn off")]
  NotStrict,
  /// Only channels: a meeting chat never becomes strict (and DMs and the notes are the caller's
  /// to keep out).
  #[error("only a channel can be strict")]
  NotAChannel,
  #[error("signing failed: {0}")]
  Signing(WorkspaceLogError),
  #[error("encoding failed: {0}")]
  Encoding(tls_codec::Error),
}

/// What a verified roles change does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrictRolesVerdict {
  /// The channel turns strict, or its roles change.
  Roles(StrictRoles),
  /// Strict is turned off: the roles extension makes way for this record of where the chain
  /// stopped.
  Off(StrictOff),
}

/// One link of a strict channel's roles chain as the server keeps it (`GET …/mls/strict`, e2ee.md
/// §4.6.2): the version it was stored under and the [`SignedStrictRolesChange`]'s bytes, unparsed.
/// The server keeps every commit's change, so a version can have several: a member's junk, a
/// change the group refused, the one it took.
#[derive(Clone, Copy, Debug)]
pub struct ChainLink<'a> {
  pub version: u64,
  pub change: &'a [u8],
}

/// Where a verified roles chain ends ([`verify_chain`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainEnd {
  /// Strict, with these roles: the known ones when the chain held nothing after them.
  Roles(StrictRoles),
  /// Strict was turned off by the change of this version, whose chain hash is `hash`.
  Off { version: u64, hash: StrictHash },
}

/// Verifies a strict channel's roles chain one version at a time ([`verify_chain`] does it at
/// once), so the caller reads what a step needs ([`Self::signers_for_next`]: the signers' device
/// lists, the roster) only for the links it reaches, and stops at the first that fails.
#[derive(Clone, Debug)]
pub struct ChainVerifier {
  conversation_id: ConversationId,
  /// Where the chain ends after the versions taken so far.
  end: ChainEnd,
  /// The admins of every roles the chain went through, the known ones included, with the identity
  /// keys those roles named: who may sign a link that forks the chain ([`Rule::Fork`]).
  past_admins: BTreeMap<UserId, Vec<IdentityPublicKey>>,
}

/// Who signs the links of the next version that continue the chain, unverified: the users whose
/// identity and device list the step needs, and whether it needs a fresh roster.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChainSigners {
  pub users: Vec<UserId>,
  pub has_workspace_signer: bool,
}

/// What one link of the next version does to the chain.
enum Candidate {
  Continues(ChainEnd),
  /// Not a change the previous roles allow (junk, another conversation, an unauthorized signer):
  /// passed over.
  Ignored,
  /// Signed for a predecessor the chain doesn't hold: a link is missing, or the chain forks.
  Unchained,
  /// Its signer can't be judged yet: an admin's key verified it but their device list can't be
  /// read, or this device holds no fresh roster.
  Retry(StrictRolesError),
}

/// Whether a link was signed by somebody the end of the chain lets sign the next change. Only such
/// a link may refuse the chain (a fork, a newer format): the server keeps every member's commit
/// unverified, so anything else is anybody's junk (#2484).
enum Authentication {
  Signed,
  Unsigned,
  /// The signer's device list or roster can't be verified yet.
  Unknown(StrictRolesError),
}

/// Whose signature lets a link do what to the chain.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
  /// Continue it, or make the app update: a channel admin of the roles at its end, or a workspace
  /// signer.
  Next,
  /// Fork it (a predecessor the chain doesn't hold): an admin of any roles along it, or a workspace
  /// signer. The roles at the end may be a branch the group never took, whose admins needn't be
  /// those who signed the real next change.
  Fork,
}

/// A link's change as this app reads it.
enum ReadLink {
  Known(SignedStrictRolesChange),
  /// Written by a newer app: a role or signer kind this one doesn't know.
  Newer(NewerSignedChange),
}

/// A [`SignedStrictRolesChange`] whose signer role or roles hold values this app doesn't know: the
/// same encoding with those fields left raw, so its signer can still be checked.
#[derive(TlsDeserializeBytes, TlsSize)]
struct NewerSignedChange {
  change: NewerChange,
  entry: VLBytes,
}

/// [`StrictRolesChange`] with its signer role and roles unparsed.
#[derive(TlsDeserializeBytes, TlsSize)]
struct NewerChange {
  conversation_id: ConversationId,
  version: u64,
  prev_hash: StrictHash,
  signed_for_epoch: u64,
  signer_role: u8,
  roster_version: u64,
  role_log_version: u64,
  role_log_hash: StrictHash,
  roles: VLBytes,
}

/// What a change's signature is checked against: the entry and the bytes it signs.
struct LinkSignature<'a> {
  entry: &'a [u8],
  version: u64,
  payload: Vec<u8>,
  /// `None`: a signer role a newer app wrote.
  maybe_signer_role: Option<StrictSignerRole>,
  roster_version: u64,
}

impl StrictRolesChange {
  /// The labelled hash the next change's `prev_hash` holds: over the change without its
  /// signature, so a re-signed change of the same content chains the same.
  pub fn hash(&self) -> Result<StrictHash, StrictRolesError> {
    let encoded = self
      .tls_serialize_detached()
      .map_err(StrictRolesError::Encoding)?;
    Ok(StrictHash(
      Sha256::digest(domain::labeled(domain::STRICT_ROLES, &encoded)).into(),
    ))
  }

  /// Signs the change with the device's key; `certificate` is that device's certificate.
  pub fn sign(
    self,
    device: &DeviceKeyPair,
    certificate: &SignedDeviceCertificate,
  ) -> Result<SignedStrictRolesChange, StrictRolesError> {
    let payload = self
      .tls_serialize_detached()
      .map_err(StrictRolesError::Encoding)?;
    let entry = sign_log_entry(
      device,
      certificate,
      WorkspaceLog::StrictRoles,
      self.version,
      &payload,
    )
    .map_err(StrictRolesError::Signing)?;
    Ok(SignedStrictRolesChange {
      change: self,
      entry: VLBytes::new(entry),
    })
  }

  /// Roles ascending by user, each once, within [`MAX_STRICT_ROLES`].
  fn check_roles(&self) -> Result<(), StrictRolesError> {
    if self.roles.len() > MAX_STRICT_ROLES {
      return Err(StrictRolesError::TooManyRoles(self.roles.len()));
    }
    let is_ascending = self
      .roles
      .windows(2)
      .all(|pair| pair[0].user_id < pair[1].user_id);
    if !is_ascending {
      return Err(StrictRolesError::UnorderedRoles);
    }
    Ok(())
  }
}

impl SignedStrictRolesChange {
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, StrictRolesError> {
    if bytes.len() > MAX_STRICT_ROLES_BYTES {
      return Err(StrictRolesError::TooLarge {
        size: bytes.len(),
        max: MAX_STRICT_ROLES_BYTES,
      });
    }
    Self::tls_deserialize_exact_bytes(bytes).map_err(StrictRolesError::Malformed)
  }

  pub fn to_bytes(&self) -> Result<Vec<u8>, StrictRolesError> {
    self.tls_serialize_detached().map_err(StrictRolesError::Encoding)
  }

  /// The change, as signed; its signature is checked by [`StrictRoles::check_change`] only.
  pub fn change(&self) -> &StrictRolesChange {
    &self.change
  }

  /// The user the entry claims as signer, unverified.
  pub fn claimed_signer(&self) -> Result<UserId, WorkspaceLogError> {
    claimed_signer(self.entry.as_slice())
  }

  /// The entry's signature with what it is checked against.
  fn signature(&self) -> Result<LinkSignature<'_>, StrictRolesError> {
    let payload = self
      .change
      .tls_serialize_detached()
      .map_err(StrictRolesError::Encoding)?;
    Ok(LinkSignature {
      entry: self.entry.as_slice(),
      version: self.change.version,
      payload,
      maybe_signer_role: Some(self.change.signer_role),
      roster_version: self.change.roster_version,
    })
  }
}

impl StrictRoles {
  /// Parses the extension's content: within [`MAX_STRICT_ROLES_BYTES`], completely, in a known
  /// format, with valid roles. Its signature was checked when the commit that set it was judged
  /// (or, joining, is the caller's to judge with [`Self::check_change`] semantics).
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, StrictRolesError> {
    if bytes.len() > MAX_STRICT_ROLES_BYTES {
      return Err(StrictRolesError::TooLarge {
        size: bytes.len(),
        max: MAX_STRICT_ROLES_BYTES,
      });
    }
    match bytes.first() {
      None => return Err(StrictRolesError::Malformed(tls_codec::Error::EndOfStream)),
      Some(&format) if format != STRICT_ROLES_FORMAT => return Err(StrictRolesError::MustUpdate),
      Some(_) => {},
    }
    // An unknown value is a role or signer kind a newer app wrote.
    let roles = Self::tls_deserialize_exact_bytes(bytes).map_err(|error| match error {
      tls_codec::Error::UnknownValue(_) => StrictRolesError::MustUpdate,
      other => StrictRolesError::Malformed(other),
    })?;
    roles.last_change.change.check_roles()?;
    if roles.last_change.change.roles.is_empty() {
      // An empty list turns strict off: it is never in a context.
      return Err(StrictRolesError::NoAdmin);
    }
    Ok(roles)
  }

  pub fn to_bytes(&self) -> Result<Vec<u8>, StrictRolesError> {
    self.tls_serialize_detached().map_err(StrictRolesError::Encoding)
  }

  /// Roles from a change nobody checked, for tests that forge contexts.
  #[cfg(test)]
  pub(crate) fn for_tests(last_change: SignedStrictRolesChange) -> Self {
    Self {
      format: STRICT_ROLES_FORMAT,
      last_change,
    }
  }

  /// The change that set these roles.
  pub fn last_change(&self) -> &SignedStrictRolesChange {
    &self.last_change
  }

  pub fn version(&self) -> u64 {
    self.last_change.change.version
  }

  pub fn conversation_id(&self) -> ConversationId {
    self.last_change.change.conversation_id
  }

  /// The admins and moderators, ascending by user.
  pub fn roles(&self) -> &[StrictRole] {
    &self.last_change.change.roles
  }

  pub fn role_of(&self, user_id: UserId) -> Option<&StrictRole> {
    self.roles().iter().find(|role| role.user_id == user_id)
  }

  pub fn admins(&self) -> impl Iterator<Item = &StrictRole> {
    self
      .roles()
      .iter()
      .filter(|role| role.role == StrictRoleKind::Admin)
  }

  /// The hash a change of these roles must name as `prev_hash`.
  pub fn hash(&self) -> Result<StrictHash, StrictRolesError> {
    self.last_change.change.hash()
  }

  /// The verdict on a roles change committed in `epoch` to a group whose context is in `state` and
  /// whose tree holds `leaves` (e2ee.md §4.6.2, "Turning it on", "Role changes while strict").
  /// Reads only the context, the tree and, for a workspace signer, the roster, so every member
  /// decides alike.
  ///
  /// - Turning on: a workspace signer (D3), at least one admin. After an "off" it continues the
  ///   chain: the version after the "off"'s and the "off"'s hash as `prev_hash` (#2481). In a group
  ///   that was never strict it starts the chain: any version, a zero `prev_hash`.
  /// - A change while strict: version one up and `prev_hash` the current roles' hash, signed by an
  ///   admin of the current roles whose signing device has a leaf, or by a workspace signer.
  /// - Turning off: the same signers, with no roles.
  /// - Every change: fresh, for this conversation, its roles in order; new roles keep an admin
  ///   with a leaf, so a channel can't be handed to nobody.
  pub fn check_change(
    state: StrictState<'_>,
    signed: &SignedStrictRolesChange,
    conversation_id: ConversationId,
    epoch: u64,
    leaves: &[TreeLeaf],
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<StrictRolesVerdict, StrictRolesError> {
    let change = &signed.change;
    if change.conversation_id != conversation_id {
      return Err(StrictRolesError::WrongConversation(change.conversation_id));
    }
    change.check_roles()?;
    if change.signed_for_epoch > epoch || epoch - change.signed_for_epoch > STRICT_CHANGE_WINDOW_EPOCHS {
      return Err(StrictRolesError::Stale {
        signed_epoch: change.signed_for_epoch,
        current_epoch: epoch,
      });
    }
    let maybe_current = match state {
      StrictState::Strict(current) => Some(current),
      StrictState::NeverStrict | StrictState::Off(_) => None,
    };
    match maybe_current {
      None => {
        if change.roles.is_empty() {
          return Err(StrictRolesError::NotStrict);
        }
        let expected_prev_hash = match state {
          StrictState::Off(off) => {
            let expected = next_version_after(off.version)?;
            if change.version != expected {
              return Err(StrictRolesError::WrongVersion {
                expected,
                offered: change.version,
              });
            }
            off.hash
          },
          StrictState::NeverStrict | StrictState::Strict(_) => StrictHash::ZERO,
        };
        // Turning on at the highest version would leave the roles nothing to change to.
        next_version_after(change.version)?;
        if change.prev_hash != expected_prev_hash {
          return Err(StrictRolesError::BrokenChain);
        }
        if change.signer_role != StrictSignerRole::Workspace {
          return Err(StrictRolesError::NotAllowed(signed.claimed_signer_or_nobody()));
        }
      },
      Some(current) => {
        let expected = next_version_after(current.version())?;
        if change.version != expected {
          return Err(StrictRolesError::WrongVersion {
            expected,
            offered: change.version,
          });
        }
        if change.prev_hash != current.hash()? {
          return Err(StrictRolesError::BrokenChain);
        }
      },
    }
    match change.signer_role {
      StrictSignerRole::ChannelAdmin => {
        let current = maybe_current.ok_or(StrictRolesError::NotStrict)?;
        let device = signed.verify_as_admin_of(current)?;
        if !has_leaf(&device, leaves) {
          return Err(StrictRolesError::NotAllowed(device.user_id()));
        }
      },
      StrictSignerRole::Workspace => {
        signed.verify_as_workspace_signer(directory, authority, Judged::Newest)?
      },
    }
    if change.roles.is_empty() {
      return Ok(StrictRolesVerdict::Off(StrictOff::after(change)?));
    }
    let next = Self {
      format: STRICT_ROLES_FORMAT,
      last_change: signed.clone(),
    };
    if next.admins().next().is_none() {
      return Err(StrictRolesError::NoAdmin);
    }
    let has_admin_with_leaf = next
      .admins()
      .any(|admin| leaves.iter().any(|leaf| leaf.verifies_as(admin)));
    if !has_admin_with_leaf {
      return Err(StrictRolesError::NoAdminWithLeaf);
    }
    Ok(StrictRolesVerdict::Roles(next))
  }

  /// The signer class of a verified signing device, by these roles: an admin or moderator only
  /// if the device's certificate verified under the identity key the roles name and the device
  /// has a leaf (`leaves`). Workspace signers are the caller's to find (they need the roster).
  pub fn signer_class(&self, device: &VerifiedDevice, leaves: &[TreeLeaf]) -> StrictSigner {
    let Some(role) = self.role_of(device.user_id()) else {
      return StrictSigner::Other;
    };
    if device.identity_key() != &role.identity_key || !has_leaf(device, leaves) {
      return StrictSigner::Other;
    }
    match role.role {
      StrictRoleKind::Admin => StrictSigner::ChannelAdmin,
      StrictRoleKind::Moderator => StrictSigner::Moderator,
    }
  }
}

impl SignedStrictRolesChange {
  fn claimed_signer_or_nobody(&self) -> UserId {
    self.claimed_signer().unwrap_or(UserId::new(0))
  }

  /// Verifies the change as signed by an admin of `previous`: under the identity key those roles
  /// name, with no roster. Returns the signing device; whether it may sign (a leaf, a listing) is
  /// the caller's to check.
  fn verify_as_admin_of(&self, previous: &StrictRoles) -> Result<VerifiedDevice, StrictRolesError> {
    self.signature()?.verify_as_admin_of(previous)
  }

  /// Verifies the change as signed by a workspace owner or admin of the roster it names, judged
  /// `judged`.
  fn verify_as_workspace_signer(
    &self,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
    judged: Judged,
  ) -> Result<(), StrictRolesError> {
    self
      .signature()?
      .verify_as_workspace_signer(directory, authority, judged)
  }
}

impl LinkSignature<'_> {
  /// Whether the change may have been signed as `role`: as it says, or under either role when a
  /// newer app wrote a role this one doesn't know.
  fn may_be(&self, role: StrictSignerRole) -> bool {
    self.maybe_signer_role.is_none_or(|signed_as| signed_as == role)
  }

  /// [`SignedStrictRolesChange::verify_as_admin_of`].
  fn verify_as_admin_of(&self, previous: &StrictRoles) -> Result<VerifiedDevice, StrictRolesError> {
    let claimed = claimed_signer(self.entry).unwrap_or(UserId::new(0));
    let role = previous
      .role_of(claimed)
      .filter(|role| role.role == StrictRoleKind::Admin)
      .ok_or(StrictRolesError::NotAllowed(claimed))?;
    if self.roster_version != 0 {
      return Err(StrictRolesError::NotAllowed(claimed));
    }
    self.verify(&OneKey {
      user_id: role.user_id,
      key: role.identity_key,
    })
  }

  /// Verifies the change as signed by one of `past_admins` under one of the identity keys roles
  /// named for them, with no roster.
  fn verify_as_past_admin(
    &self,
    past_admins: &BTreeMap<UserId, Vec<IdentityPublicKey>>,
  ) -> Result<VerifiedDevice, StrictRolesError> {
    let claimed = claimed_signer(self.entry).unwrap_or(UserId::new(0));
    let keys = past_admins
      .get(&claimed)
      .ok_or(StrictRolesError::NotAllowed(claimed))?;
    if self.roster_version != 0 {
      return Err(StrictRolesError::NotAllowed(claimed));
    }
    keys
      .iter()
      .find_map(|key| {
        self
          .verify(&OneKey {
            user_id: claimed,
            key: *key,
          })
          .ok()
      })
      .ok_or(StrictRolesError::NotAllowed(claimed))
  }

  /// [`SignedStrictRolesChange::verify_as_workspace_signer`].
  fn verify_as_workspace_signer(
    &self,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
    judged: Judged,
  ) -> Result<(), StrictRolesError> {
    let device = self.verify(directory)?;
    let user = device.user_id();
    match authority.workspace_signer(user, self.roster_version, judged) {
      Standing::Confirmed => Ok(()),
      Standing::Unknown => Err(StrictRolesError::RosterUnknown(self.roster_version)),
      Standing::Refused => Err(StrictRolesError::NotAllowed(user)),
    }
  }

  /// Verifies the change as signed by a workspace signer along the chain ([`verify_chain`]): an
  /// owner or admin of the roster it names ([`Judged::AsNamed`]) whom the newest roster this
  /// device holds confirms. That roster only confirms its current owners and admins, so a signer
  /// it doesn't name, or a roster version above it, is refused, not left to judge later (#2485):
  /// the caller reads a fresh roster before, so a link's content can't put the device on retry.
  /// A demoted admin's genuine change is refused with it (the chain then ends before it, or
  /// refuses itself, and the known roles judge). `RosterUnknown` only while this device holds no
  /// fresh roster at all, whoever signed the link.
  fn verify_as_chain_workspace_signer(
    &self,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<(), StrictRolesError> {
    let device = self.verify(directory)?;
    let user = device.user_id();
    if authority.workspace_signer(user, self.roster_version, Judged::AsNamed) == Standing::Confirmed {
      return Ok(());
    }
    // Version 0 as of the newest roster: `Unknown` only without a fresh roster to judge by, which
    // is this device's state, not the link's.
    match authority.workspace_signer(user, 0, Judged::Newest) {
      Standing::Unknown => Err(StrictRolesError::RosterUnknown(self.roster_version)),
      Standing::Confirmed | Standing::Refused => Err(StrictRolesError::NotAllowed(user)),
    }
  }

  /// Verifies the entry under `keys`; returns the signing device.
  fn verify(&self, keys: &impl IdentityDirectory) -> Result<VerifiedDevice, StrictRolesError> {
    verify_log_entry(
      self.entry,
      WorkspaceLog::StrictRoles,
      self.version,
      &self.payload,
      keys,
    )
    .map_err(StrictRolesError::Signature)
  }
}

impl NewerSignedChange {
  /// The signature of a change in `bytes` (this change's encoding): over the change's bytes as
  /// they were sent, since this app can't encode them again.
  fn signature<'a>(&'a self, bytes: &'a [u8]) -> LinkSignature<'a> {
    let change_size = bytes.len().saturating_sub(self.entry.tls_serialized_len());
    LinkSignature {
      entry: self.entry.as_slice(),
      version: self.change.version,
      payload: bytes[..change_size].to_vec(),
      maybe_signer_role: StrictSignerRole::tls_deserialize_exact_bytes(&[self.change.signer_role]).ok(),
      roster_version: self.change.roster_version,
    }
  }
}

impl ChainEnd {
  /// The version of the change the chain ends with.
  pub fn version(&self) -> u64 {
    match self {
      Self::Roles(roles) => roles.version(),
      Self::Off { version, .. } => *version,
    }
  }

  /// The roles at the end; `None` once strict is off.
  pub fn maybe_roles(&self) -> Option<&StrictRoles> {
    match self {
      Self::Roles(roles) => Some(roles),
      Self::Off { .. } => None,
    }
  }

  /// The chain hash of the change the chain ends with.
  fn hash(&self) -> Result<StrictHash, StrictRolesError> {
    match self {
      Self::Roles(roles) => roles.hash(),
      Self::Off { hash, .. } => Ok(*hash),
    }
  }
}

/// Carries the roles a device knew (`known`) forward along the signed changes the server kept
/// after them, ascending by version (e2ee.md §4.6.2, "Falling out in a strict channel"), for a
/// device that missed the commits that made them. A version may have several changes (the server
/// keeps every commit's); of each, the chain takes those that continue it (the next version, the
/// previous change's hash as `prev_hash`, this conversation, stored under their own version) and
/// whose signer the previous roles allow:
///
/// - a channel admin of the previous roles: certified by the identity key those roles name, and
///   the signing device named and not revoked on that user's newest signed device list, signed by
///   that same key. "A role counts only with a leaf" needs the tree of the commit's epoch, which
///   such a device doesn't have; the listing stands in for it (the residual cases are in e2ee.md);
/// - a workspace owner or admin of the roster the change names ([`Judged::AsNamed`]) whom the
///   newest roster confirms (the caller reads a fresh roster first). One it doesn't name, or a
///   roster version above it, is refused like any unauthorized signer, not left to judge later:
///   any member can sign a change that claims to be a workspace signer's (#2485);
/// - after strict was turned off, only turning it on again: a workspace signer, the "off"'s hash as
///   `prev_hash`, roles with an admin.
///
/// Changes nobody of those signed, or that don't parse, are passed over: the server keeps every
/// member's change unverified, so only a change one of those signed may refuse the chain (#2484).
/// Refused: such a change signed for a predecessor the chain doesn't hold (a missing link or a fork,
/// [`StrictRolesError::BrokenChain`]), or in a newer format ([`StrictRolesError::MustUpdate`]),
/// a version none of whose changes continues the chain while later ones follow that an admin along
/// the chain or a workspace signer signed ([`StrictRolesError::ChainGap`]; after anybody else's,
/// the chain ends there), and two changes of one version that both continue it
/// ([`StrictRolesError::AmbiguousChain`]): wherever the chain forks, not only at its end, or an
/// admin demoted later could sign a branch one longer than the real one and have it taken. The
/// device list of an admin whose key verified a link, or a fresh roster this device doesn't hold,
/// is [`StrictRolesError::DeviceListUnknown`] or [`StrictRolesError::RosterUnknown`]: read them
/// again; nothing is refused for that. Neither comes from a link nobody the chain trusts signed,
/// so no member's change can keep a device retrying. Links aren't tied to commits and the epoch
/// window isn't checked (the device knows neither): a signed change the group never took verifies
/// too, which is what e2ee.md's residual risks are about.
pub fn verify_chain(
  known: &StrictRoles,
  links: &[ChainLink<'_>],
  directory: &impl IdentityDirectory,
  authority: &impl MembershipAuthority,
) -> Result<ChainEnd, StrictRolesError> {
  let mut verifier = ChainVerifier::new(known);
  let mut rest = links;
  while let Some(tail) = verifier.take_next(rest, directory, authority)? {
    rest = tail;
  }
  verifier.finish()
}

impl ChainVerifier {
  pub fn new(known: &StrictRoles) -> Self {
    let mut verifier = Self {
      conversation_id: known.conversation_id(),
      end: ChainEnd::Roles(known.clone()),
      past_admins: BTreeMap::new(),
    };
    verifier.remember_admins();
    verifier
  }

  /// The version whose changes the next step takes.
  pub fn next_version(&self) -> Result<u64, StrictRolesError> {
    next_version_after(self.end.version())
  }

  /// Who signs the changes at the front of `rest` that the next step judges, as far as this device
  /// tells without their device lists or the roster: the channel admins of any roles along the
  /// chain whose identity key verifies a link of the next version (whatever predecessor it names:
  /// a fork they sign refuses the chain), and whether a link claims a workspace signer (whose
  /// identity keys the roster holds). A link none of them signed names nobody, so a member's junk
  /// can't make the device read device lists or run over its signer limits.
  pub fn signers_for_next(&self, rest: &[ChainLink<'_>]) -> ChainSigners {
    let mut signers = ChainSigners::default();
    let Ok(next) = self.next_version() else {
      return signers;
    };
    for link in rest.iter().take_while(|link| link.version == next) {
      let Some(read) = self.read_next(link) else {
        continue;
      };
      let Ok(signature) = read.signature(link.change) else {
        continue;
      };
      signers.has_workspace_signer |= signature.may_be(StrictSignerRole::Workspace);
      if !signature.may_be(StrictSignerRole::ChannelAdmin) {
        continue;
      }
      if let Ok(device) = signature.verify_as_past_admin(&self.past_admins)
        && !signers.users.contains(&device.user_id())
      {
        signers.users.push(device.user_id());
      }
    }
    signers
  }

  /// Takes the changes of the next version from the front of `rest` and returns what follows them;
  /// `None` once the chain ends (nothing left, or no change of the next version continues it).
  pub fn take_next<'r, 'a>(
    &mut self,
    rest: &'r [ChainLink<'a>],
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<Option<&'r [ChainLink<'a>]>, StrictRolesError> {
    let Some(first) = rest.first() else {
      return Ok(None);
    };
    let next = self.next_version()?;
    if first.version != next {
      // A later version without the next one: a gap only if somebody the chain trusts signed
      // what follows; a member can store a change under any version (#2485).
      if first.version > next && !self.is_signed_by_a_chain_signer(rest, directory, authority) {
        return Ok(None);
      }
      return Err(StrictRolesError::WrongVersion {
        expected: next,
        offered: first.version,
      });
    }
    let count = rest.iter().take_while(|link| link.version == next).count();
    let (candidates, tail) = rest.split_at(count);
    let mut maybe_next: Option<(StrictHash, ChainEnd)> = None;
    let mut maybe_retry = None;
    for link in candidates {
      match self.judge(link, directory, authority)? {
        Candidate::Continues(end) => {
          let hash = end.hash()?;
          match &maybe_next {
            None => maybe_next = Some((hash, end)),
            // The same change carried by two commits.
            Some((taken, _)) if *taken == hash => {},
            Some(_) => return Err(StrictRolesError::AmbiguousChain),
          }
        },
        Candidate::Ignored => {},
        Candidate::Unchained => return Err(StrictRolesError::BrokenChain),
        Candidate::Retry(error) => {
          maybe_retry.get_or_insert(error);
        },
      }
    }
    // A change whose signer can't be judged yet may be the one the group took.
    if let Some(error) = maybe_retry {
      return Err(error);
    }
    let Some((_, end)) = maybe_next else {
      return if self.is_signed_by_a_chain_signer(tail, directory, authority) {
        Err(StrictRolesError::ChainGap(next))
      } else {
        Ok(None)
      };
    };
    self.end = end;
    self.remember_admins();
    Ok(Some(tail))
  }

  /// Where the chain ends.
  pub fn finish(self) -> Result<ChainEnd, StrictRolesError> {
    Ok(self.end)
  }

  /// What `link` (of the next version) does to the chain. Only a link signed by somebody the end
  /// of the chain lets sign the next change may refuse it ([`Self::authenticate`]): one that forks
  /// it, or one of a newer format (the app has to update). The server keeps every member's commit
  /// unverified, so anything else is passed over.
  fn judge(
    &self,
    link: &ChainLink<'_>,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<Candidate, StrictRolesError> {
    let signed = match self.read_next(link) {
      None => return Ok(Candidate::Ignored),
      Some(ReadLink::Known(signed)) => signed,
      Some(ReadLink::Newer(newer)) => {
        let signature = newer.signature(link.change);
        return match self.authenticate(&signature, Rule::Next, directory, authority) {
          Authentication::Signed => Err(StrictRolesError::MustUpdate),
          Authentication::Unsigned => Ok(Candidate::Ignored),
          Authentication::Unknown(error) => Ok(Candidate::Retry(error)),
        };
      },
    };
    let prev_hash = signed.change.prev_hash;
    match &self.end {
      ChainEnd::Roles(previous) if prev_hash == previous.hash()? => {
        self.judge_change(&signed, directory, authority)
      },
      // Only turning on again continues an "off", naming it as its predecessor (#2481).
      ChainEnd::Off { hash, .. } if prev_hash == *hash => {
        self.judge_turning_on(&signed, directory, authority)
      },
      // A first turning on (zero `prev_hash`) continues nothing after an "off": the group's
      // context records the "off", and its members take only a turning on that names it.
      ChainEnd::Off { .. } if prev_hash == StrictHash::ZERO => Ok(Candidate::Ignored),
      // Turning on while strict continues nothing: a group takes it only when strict is off.
      ChainEnd::Roles(_) if prev_hash == StrictHash::ZERO => Ok(Candidate::Ignored),
      _ => Ok(
        match self.authenticate(&signed.signature()?, Rule::Fork, directory, authority) {
          Authentication::Signed => Candidate::Unchained,
          Authentication::Unsigned => Candidate::Ignored,
          Authentication::Unknown(error) => Candidate::Retry(error),
        },
      ),
    }
  }

  /// A change of the roles at the end: signed by an admin of them (listed) or a workspace signer
  /// as named.
  fn judge_change(
    &self,
    signed: &SignedStrictRolesChange,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<Candidate, StrictRolesError> {
    if signed.change.check_roles().is_err() {
      return Ok(Candidate::Ignored);
    }
    let authentication = self.authenticate(&signed.signature()?, Rule::Next, directory, authority);
    candidate_after(signed, authentication)
  }

  /// Turning strict on again after an "off": a workspace signer as named, with roles.
  fn judge_turning_on(
    &self,
    signed: &SignedStrictRolesChange,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<Candidate, StrictRolesError> {
    let change = &signed.change;
    if change.roles.is_empty()
      || change.check_roles().is_err()
      || change.signer_role != StrictSignerRole::Workspace
    {
      return Ok(Candidate::Ignored);
    }
    let authentication = self.authenticate(&signed.signature()?, Rule::Next, directory, authority);
    candidate_after(signed, authentication)
  }

  /// Whether `signature` is of somebody `rule` lets sign the link: a channel admin (listed) of the
  /// roles at the end ([`Rule::Next`]; after "off", nobody) or of any roles along the chain
  /// ([`Rule::Fork`]), or a workspace signer as named; under the role the change says, or under
  /// both when a newer app wrote a role this one doesn't know.
  fn authenticate(
    &self,
    signature: &LinkSignature<'_>,
    rule: Rule,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Authentication {
    let mut maybe_unknown = None;
    let maybe_admin = match (rule, &self.end) {
      (Rule::Next, ChainEnd::Roles(previous)) => Some(signature.verify_as_admin_of(previous)),
      (Rule::Next, ChainEnd::Off { .. }) => None,
      (Rule::Fork, _) => Some(signature.verify_as_past_admin(&self.past_admins)),
    };
    if signature.may_be(StrictSignerRole::ChannelAdmin)
      && let Some(admin) = maybe_admin
    {
      match admin.and_then(|device| listed_signer(&device, directory)) {
        Ok(()) => return Authentication::Signed,
        Err(error @ StrictRolesError::DeviceListUnknown(_)) => maybe_unknown = Some(error),
        Err(_) => {},
      }
    }
    if signature.may_be(StrictSignerRole::Workspace) {
      match signature.verify_as_chain_workspace_signer(directory, authority) {
        Ok(()) => return Authentication::Signed,
        Err(error @ StrictRolesError::RosterUnknown(_)) => {
          maybe_unknown.get_or_insert(error);
        },
        Err(_) => {},
      }
    }
    maybe_unknown.map_or(Authentication::Unsigned, Authentication::Unknown)
  }

  /// Whether any of `links` (of later versions than the next) was signed by an admin of any roles
  /// along the chain, under the identity key those roles named, or by a workspace signer the
  /// roster confirms: only then does a version without a continuing change mean a missing link
  /// ([`StrictRolesError::ChainGap`]) rather than the chain's end. The roles between are unknown,
  /// so no device list is read for it (nor waited for): a former admin's key is enough to refuse,
  /// as for a fork, and anything else is junk anybody could store under any version.
  fn is_signed_by_a_chain_signer(
    &self,
    links: &[ChainLink<'_>],
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> bool {
    links.iter().any(|link| {
      let Ok(read) = read_link(link.change) else {
        return false;
      };
      let (conversation_id, version) = read.conversation_and_version();
      if conversation_id != self.conversation_id || version != link.version {
        return false;
      }
      let Ok(signature) = read.signature(link.change) else {
        return false;
      };
      let is_past_admin = signature.may_be(StrictSignerRole::ChannelAdmin)
        && signature.verify_as_past_admin(&self.past_admins).is_ok();
      is_past_admin
        || (signature.may_be(StrictSignerRole::Workspace)
          && signature
            .verify_as_chain_workspace_signer(directory, authority)
            .is_ok())
    })
  }

  /// Adds the admins of the roles at the end to [`Self::past_admins`].
  fn remember_admins(&mut self) {
    let ChainEnd::Roles(roles) = &self.end else {
      return;
    };
    for admin in roles.admins() {
      let keys = self.past_admins.entry(admin.user_id).or_default();
      if !keys.contains(&admin.identity_key) {
        keys.push(admin.identity_key);
      }
    }
  }

  /// `link`'s change, if it parses and is one of this conversation stored under its own version.
  fn read_next(&self, link: &ChainLink<'_>) -> Option<ReadLink> {
    let read = read_link(link.change).ok()?;
    let (conversation_id, version) = read.conversation_and_version();
    (conversation_id == self.conversation_id && version == link.version).then_some(read)
  }
}

impl ReadLink {
  /// The conversation and version the change names.
  fn conversation_and_version(&self) -> (ConversationId, u64) {
    match self {
      Self::Known(signed) => (signed.change.conversation_id, signed.change.version),
      Self::Newer(newer) => (newer.change.conversation_id, newer.change.version),
    }
  }

  /// The signature of the change read from `bytes`.
  fn signature<'a>(&'a self, bytes: &'a [u8]) -> Result<LinkSignature<'a>, StrictRolesError> {
    match self {
      Self::Known(signed) => signed.signature(),
      Self::Newer(newer) => Ok(newer.signature(bytes)),
    }
  }
}

/// The signing device of an admin's change is named and not revoked on its user's newest device
/// list, and that list is the one signed by the identity key the roles name.
fn listed_signer(
  device: &VerifiedDevice,
  directory: &impl IdentityDirectory,
) -> Result<(), StrictRolesError> {
  let user = device.user_id();
  let standing = if directory.pinned_identity(user).as_ref() == Some(device.identity_key()) {
    directory.device_listing(device, 0, Judged::Newest)
  } else {
    Standing::Unknown
  };
  match standing {
    Standing::Confirmed => Ok(()),
    Standing::Unknown => Err(StrictRolesError::DeviceListUnknown(user)),
    Standing::Refused => Err(StrictRolesError::NotAllowed(user)),
  }
}

/// Where the chain ends after `signed`, once its signer is judged.
fn candidate_after(
  signed: &SignedStrictRolesChange,
  authentication: Authentication,
) -> Result<Candidate, StrictRolesError> {
  match authentication {
    Authentication::Signed => {},
    Authentication::Unknown(error) => return Ok(Candidate::Retry(error)),
    Authentication::Unsigned => return Ok(Candidate::Ignored),
  }
  let change = &signed.change;
  if change.roles.is_empty() {
    return Ok(Candidate::Continues(ChainEnd::Off {
      version: change.version,
      hash: change.hash()?,
    }));
  }
  let next = StrictRoles {
    format: STRICT_ROLES_FORMAT,
    last_change: signed.clone(),
  };
  if next.admins().next().is_none() {
    return Ok(Candidate::Ignored);
  }
  Ok(Candidate::Continues(ChainEnd::Roles(next)))
}

/// A link's change. An unknown value is a role or signer kind a newer app wrote: read with those
/// fields raw ([`NewerSignedChange`]), so its signer can still be checked.
fn read_link(bytes: &[u8]) -> Result<ReadLink, StrictRolesError> {
  if bytes.len() > MAX_STRICT_ROLES_BYTES {
    return Err(StrictRolesError::TooLarge {
      size: bytes.len(),
      max: MAX_STRICT_ROLES_BYTES,
    });
  }
  match SignedStrictRolesChange::tls_deserialize_exact_bytes(bytes) {
    Ok(signed) => Ok(ReadLink::Known(signed)),
    Err(tls_codec::Error::UnknownValue(_)) => NewerSignedChange::tls_deserialize_exact_bytes(bytes)
      .map(ReadLink::Newer)
      .map_err(StrictRolesError::Malformed),
    Err(other) => Err(StrictRolesError::Malformed(other)),
  }
}

/// The version after `version`; none after [`MAX_STRICT_ROLES_VERSION`], in a group as along the
/// chain.
fn next_version_after(version: u64) -> Result<u64, StrictRolesError> {
  version
    .checked_add(1)
    .filter(|next| *next <= MAX_STRICT_ROLES_VERSION)
    .ok_or(StrictRolesError::VersionExhausted(version))
}

impl StrictOff {
  /// The record of `off`, the change that turns strict off.
  pub fn after(off: &StrictRolesChange) -> Result<Self, StrictRolesError> {
    Ok(Self {
      format: STRICT_OFF_FORMAT,
      version: off.version,
      hash: off.hash()?,
    })
  }

  /// Parses the extension's content: completely, in a known format.
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, StrictRolesError> {
    match bytes.first() {
      None => return Err(StrictRolesError::Malformed(tls_codec::Error::EndOfStream)),
      Some(&format) if format != STRICT_OFF_FORMAT => return Err(StrictRolesError::MustUpdate),
      Some(_) => {},
    }
    Self::tls_deserialize_exact_bytes(bytes).map_err(StrictRolesError::Malformed)
  }

  pub fn to_bytes(&self) -> Result<Vec<u8>, StrictRolesError> {
    self.tls_serialize_detached().map_err(StrictRolesError::Encoding)
  }

  /// The version of the change that turned strict off.
  pub fn version(&self) -> u64 {
    self.version
  }

  /// The chain hash of the change that turned strict off.
  pub fn hash(&self) -> StrictHash {
    self.hash
  }
}

impl StrictHash {
  pub const ZERO: Self = Self([0; 32]);

  pub const fn from_bytes(bytes: [u8; 32]) -> Self {
    Self(bytes)
  }

  pub const fn as_bytes(&self) -> &[u8; 32] {
    &self.0
  }
}

/// A leaf of the group's tree as it stands, unverified: its certificate and the signature key it
/// signs MLS with. The strict rules verify a leaf against the identity key the context names,
/// never against the directory, so every member decides alike.
#[derive(Clone, Debug)]
pub struct TreeLeaf {
  pub certificate: SignedDeviceCertificate,
  pub signature_key: Vec<u8>,
}

impl TreeLeaf {
  /// Whether this leaf is a device of the role's user, certified by the role's identity key.
  fn verifies_as(&self, role: &StrictRole) -> bool {
    self.certificate.unverified().user_id == role.user_id
      && self
        .certificate
        .verify(&role.identity_key)
        .is_ok_and(|device| device.ensure_signing_key(&self.signature_key).is_ok())
  }
}

/// Who may add or remove whom in a strict channel (e2ee.md §4.6.2, "Who may do what"): a pure
/// function of the signer's class, the action and the target's role in the context.
///
/// | Signer           | Add | Remove a member | Remove a moderator or admin | Remove another's device |
/// |------------------|-----|-----------------|-----------------------------|-------------------------|
/// | Channel admin    | yes | yes             | yes                         | yes                     |
/// | Moderator (D1)   | no  | yes             | no                          | no                      |
/// | Workspace signer | yes | yes             | yes                         | yes                     |
/// | Anybody else     | no  | no              | no                          | no                      |
///
/// Leaving is always allowed: a user's own removal and the removal of their own device, whoever
/// they are. A workspace signer is further bound by the policy (`admin_self_join`), which the
/// caller checks.
pub fn membership_verdict(
  signer_user: UserId,
  signer: StrictSigner,
  action: &MembershipAction,
  maybe_target_role: Option<StrictRoleKind>,
) -> bool {
  let is_own = match *action {
    MembershipAction::RemoveUser { user_id } | MembershipAction::RemoveDevice { user_id, .. } => {
      user_id == signer_user
    },
    MembershipAction::AddUser { .. } => false,
  };
  if is_own {
    return true;
  }
  match signer {
    StrictSigner::ChannelAdmin | StrictSigner::Workspace => true,
    StrictSigner::Moderator => {
      matches!(action, MembershipAction::RemoveUser { .. }) && maybe_target_role.is_none()
    },
    StrictSigner::Other => false,
  }
}

/// Whether the (verified) device has a leaf in the tree: one of its user and device that signs
/// with the key the device's certificate names.
pub fn has_leaf(device: &VerifiedDevice, leaves: &[TreeLeaf]) -> bool {
  leaves.iter().any(|leaf| {
    let claimed = leaf.certificate.unverified();
    claimed.user_id == device.user_id()
      && claimed.device_id == device.device_id()
      && device.ensure_signing_key(&leaf.signature_key).is_ok()
  })
}

/// Only the identity key the roles name may sign as that role.
struct OneKey {
  user_id: UserId,
  key: IdentityPublicKey,
}

impl IdentityDirectory for OneKey {
  fn pinned_identity(&self, user_id: UserId) -> Option<IdentityPublicKey> {
    (user_id == self.user_id).then_some(self.key)
  }
}

#[cfg(test)]
mod tests;
