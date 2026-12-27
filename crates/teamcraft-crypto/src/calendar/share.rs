//! Who may read and edit a shared personal calendar (docs/calendar.md §5.4, e2ee.md §4.15), as
//! state the server can't grant, raise or roll back.
//!
//! A shared personal calendar has a group of its own, founded by its owner. Its context carries
//! [`ShareAccess`]: the owner's signed [`ShareAccessList`] and the grants that signed removals
//! ended since. Every member of an epoch holds the same context. The commit rules are
//! [`crate::mls::ConversationGroup`]'s; this module holds the encoding, the signing and the pure
//! checks.
//!
//! **Levels.** Every member holds the group's key, so what a reader may not do is refused by the
//! members' apps: [`ShareAccess::writer_standing`] says what the signed state makes of a writer in
//! the epoch their entry names.
//!
//! **Former editors.** Somebody who loses the right to edit still holds the older keys and could
//! write into the past. They stay on the list as a [`FormerEditor`] until the owner's device has
//! sealed again everything they wrote last. Until then their entries are marked; once the list
//! no longer names them, every device, also one that joined later, refuses them.

use tls_codec::{DeserializeBytes as _, Serialize as _, TlsDeserializeBytes, TlsSerialize, TlsSize};

use super::CalendarCryptoError;
use crate::domain;
use crate::identity::{
  DeviceKeyPair, Ed25519Signature, IdentityPublicKey, SignedDeviceCertificate, VerifiedDevice,
};
use crate::ids::{CalendarId, ConversationId, UserId};

/// The private-use group context extension type of a shared calendar's access (RFC 9420 §17.3).
pub const CALENDAR_SHARE_EXTENSION_TYPE: u16 = 0xF7C4;
/// Marks a commit's authenticated data as a [`SignedShareAccessList`].
pub const CALENDAR_SHARE_AAD_MAGIC: &[u8] = b"TCCS";
/// Most people one list names: bounds what a hostile context can make members parse. How many a
/// calendar may be shared with is the server's setting, far below.
pub const MAX_SHARE_GRANTS: usize = 1024;
const SHARE_LIST_VERSION: u8 = 1;

/// The access of a shared calendar as its group's context holds it.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct ShareAccess {
  signed: SignedShareAccessList,
  /// Grants a signed removal ended since the owner signed the list, sorted by user. Part of the
  /// removal's commit, so nobody gets back in on an old grant (a reactivated account, a guest who
  /// is a member again): only a new list of the owner's grants again.
  ended: Vec<EndedGrant>,
}

/// What the owner signs: everybody the calendar is shared with.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct ShareAccessList {
  pub conversation_id: ConversationId,
  pub calendar_id: CalendarId,
  /// 0 at the founding, one up per list.
  pub counter: u64,
  /// The epoch the signer saw. The list is committed in exactly this epoch, so it can't undo a
  /// removal its signer didn't know of.
  pub signed_for_epoch: u64,
  /// Everything written before the first share is sealed under the group's key: from then on
  /// nothing under the owner's personal key counts. Never taken back.
  pub history: HistorySeal,
  /// Sorted by user, one each; never the owner.
  pub grants: Vec<ShareGrant>,
  /// Sorted by user, one each: whose last entries aren't all sealed again yet.
  pub former_editors: Vec<FormerEditor>,
}

/// One person's access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct ShareGrant {
  pub user_id: UserId,
  /// The identity key the owner granted access to. After an encryption reset the person has
  /// another one, and the owner has to confirm it.
  pub identity_key: IdentityPublicKey,
  pub level: ShareLevel,
  /// The first epoch with this level (and key).
  pub since_epoch: u64,
}

/// What somebody may do with a calendar shared with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum ShareLevel {
  Read = 1,
  Edit = 2,
}

/// Whether what the calendar held before the first share is sealed under the group's key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, TlsSerialize, TlsDeserializeBytes, TlsSize)]
#[repr(u8)]
pub enum HistorySeal {
  Pending = 1,
  Complete = 2,
}

/// Somebody who lost the right to edit and whose entries aren't all sealed again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct FormerEditor {
  pub user_id: UserId,
  /// The first epoch without the right.
  pub until_epoch: u64,
}

/// A grant a signed removal ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct EndedGrant {
  pub user_id: UserId,
  /// The first epoch without it.
  pub from_epoch: u64,
}

/// A [`ShareAccessList`] with the owner's device certificate and signature.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct SignedShareAccessList {
  version: u8,
  list: ShareAccessList,
  signer: SignedDeviceCertificate,
  signature: Ed25519Signature,
}

/// Who the anchor of the group names as the calendar's owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShareOwner {
  pub user_id: UserId,
  pub identity_key: IdentityPublicKey,
}

/// Somebody the owner wants to have access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShareTarget {
  pub user_id: UserId,
  pub identity_key: IdentityPublicKey,
  pub level: ShareLevel,
}

/// What a new list does besides naming who has access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareProgress {
  pub history: HistorySeal,
  /// Former editors, as [`ShareAccess::former_editors`] named them, whose last entries are all
  /// sealed again: they leave the list.
  pub settled: Vec<FormerEditor>,
}

/// What the signed state makes of a writer in an epoch ([`ShareAccess::writer_standing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareWriterStanding {
  /// The owner, or somebody who may edit and could in that epoch.
  Editor,
  /// Could edit in that epoch, lost it since, and their entries aren't all sealed again: a new
  /// entry of theirs may be an honest late one or written into the past. Shown, marked.
  Former,
  /// May not edit, or couldn't in that epoch.
  Refused,
}

impl Default for ShareProgress {
  fn default() -> Self {
    Self {
      history: HistorySeal::Pending,
      settled: Vec::new(),
    }
  }
}

impl ShareAccessList {
  /// The list a calendar's group is founded with: nobody but the owner.
  pub fn founding(conversation_id: ConversationId, calendar_id: CalendarId) -> Self {
    Self {
      conversation_id,
      calendar_id,
      counter: 0,
      signed_for_epoch: 0,
      history: HistorySeal::Pending,
      grants: Vec::new(),
      former_editors: Vec::new(),
    }
  }

  /// Signs the list with the owner's device; `certificate` must be that device's.
  pub fn sign(
    self,
    device: &DeviceKeyPair,
    certificate: SignedDeviceCertificate,
  ) -> Result<SignedShareAccessList, CalendarCryptoError> {
    let claimed = certificate.unverified();
    let own = device.public_keys();
    if claimed.user_id != device.user_id()
      || claimed.device_id != own.device_id
      || claimed.signing_key != own.signing_key
    {
      return Err(CalendarCryptoError::SignerMismatch);
    }
    let signature = device.sign_labeled(
      domain::CALENDAR_SHARE_ACCESS,
      &list_body(SHARE_LIST_VERSION, &self)?,
    );
    Ok(SignedShareAccessList {
      version: SHARE_LIST_VERSION,
      list: self,
      signer: certificate,
      signature,
    })
  }

  fn grant_of(&self, user: UserId) -> Option<&ShareGrant> {
    self.grants.iter().find(|grant| grant.user_id == user)
  }

  /// Sorted, one entry each, within the bound, without the owner.
  fn check_shape(&self, owner: UserId) -> Result<(), CalendarCryptoError> {
    let is_sorted = self
      .grants
      .windows(2)
      .all(|pair| pair[0].user_id < pair[1].user_id)
      && self
        .former_editors
        .windows(2)
        .all(|pair| pair[0].user_id < pair[1].user_id);
    let is_bounded = self.grants.len() <= MAX_SHARE_GRANTS && self.former_editors.len() <= MAX_SHARE_GRANTS;
    if is_sorted && is_bounded && self.grant_of(owner).is_none() {
      Ok(())
    } else {
      Err(CalendarCryptoError::Malformed)
    }
  }
}

impl SignedShareAccessList {
  pub fn to_bytes(&self) -> Result<Vec<u8>, CalendarCryptoError> {
    Ok(self.tls_serialize_detached()?)
  }

  pub fn from_bytes(bytes: &[u8]) -> Result<Self, CalendarCryptoError> {
    let signed = Self::tls_deserialize_exact_bytes(bytes)?;
    signed.check_version()?;
    Ok(signed)
  }

  /// The claimed list; don't act on it before [`Self::verify`].
  pub fn unverified(&self) -> &ShareAccessList {
    &self.list
  }

  /// Checks that a device of `owner` signed the list, under the identity key the group's anchor
  /// names, and its shape. Returns the signing device.
  pub fn verify(&self, owner: &ShareOwner) -> Result<VerifiedDevice, CalendarCryptoError> {
    self.check_version()?;
    let device = self
      .signer
      .verify(&owner.identity_key)
      .map_err(|_| CalendarCryptoError::InvalidSignature)?;
    if device.user_id() != owner.user_id {
      return Err(CalendarCryptoError::WrongOwner);
    }
    device
      .signing_key()
      .verify_labeled(
        domain::CALENDAR_SHARE_ACCESS,
        &list_body(self.version, &self.list)?,
        &self.signature,
      )
      .map_err(|_| CalendarCryptoError::InvalidSignature)?;
    self.list.check_shape(owner.user_id)?;
    Ok(device)
  }

  fn check_version(&self) -> Result<(), CalendarCryptoError> {
    if self.version == SHARE_LIST_VERSION {
      Ok(())
    } else {
      Err(CalendarCryptoError::UnsupportedVersion(self.version))
    }
  }
}

impl ShareAccess {
  /// The access right after the owner's `signed` list was committed (or founded).
  pub fn new(signed: SignedShareAccessList) -> Self {
    Self {
      signed,
      ended: Vec::new(),
    }
  }

  pub fn from_bytes(bytes: &[u8]) -> Result<Self, CalendarCryptoError> {
    let access = Self::tls_deserialize_exact_bytes(bytes)?;
    access.signed.check_version()?;
    Ok(access)
  }

  pub fn to_bytes(&self) -> Result<Vec<u8>, CalendarCryptoError> {
    Ok(self.tls_serialize_detached()?)
  }

  /// Checks the access of `calendar`'s group in `epoch` on its own, as a joining device does: the
  /// owner signed the list for this group and an epoch not ahead of it, and the ended grants are
  /// grants of it. Whoever made the context can only have ended grants, never made one.
  pub fn verify(
    &self,
    owner: &ShareOwner,
    conversation_id: ConversationId,
    calendar_id: CalendarId,
    epoch: u64,
  ) -> Result<(), CalendarCryptoError> {
    self.signed.verify(owner)?;
    let list = self.list();
    if list.conversation_id != conversation_id
      || list.calendar_id != calendar_id
      || list.signed_for_epoch > epoch
    {
      return Err(CalendarCryptoError::Malformed);
    }
    let is_sorted = self
      .ended
      .windows(2)
      .all(|pair| pair[0].user_id < pair[1].user_id);
    let are_grants = self
      .ended
      .iter()
      .all(|ended| list.grant_of(ended.user_id).is_some() && ended.from_epoch <= epoch);
    if is_sorted && are_grants {
      Ok(())
    } else {
      Err(CalendarCryptoError::Malformed)
    }
  }

  /// The owner's list; [`Self::grant`] leaves out what ended since.
  pub fn list(&self) -> &ShareAccessList {
    &self.signed.list
  }

  /// Somebody's access now; `None` without one or once it ended.
  pub fn grant(&self, user: UserId) -> Option<&ShareGrant> {
    self.list().grant_of(user).filter(|_| !self.has_ended(user))
  }

  /// Everybody with access now.
  pub fn grants(&self) -> impl Iterator<Item = &ShareGrant> {
    self
      .list()
      .grants
      .iter()
      .filter(|grant| !self.has_ended(grant.user_id))
  }

  /// Who lost the right to edit and whose entries aren't all sealed again: from the owner's list
  /// and by removals since. Sorted by user.
  pub fn former_editors(&self) -> Vec<FormerEditor> {
    let mut former = self.list().former_editors.clone();
    for ended in &self.ended {
      let could_edit = self
        .list()
        .grant_of(ended.user_id)
        .is_some_and(|grant| grant.level == ShareLevel::Edit);
      if could_edit {
        note_former(&mut former, ended.user_id, ended.from_epoch);
      }
    }
    former
  }

  /// What the signed state makes of an entry `writer` made in `epoch`.
  pub fn writer_standing(&self, owner: UserId, writer: UserId, epoch: u64) -> ShareWriterStanding {
    let is_editor = writer == owner
      || self
        .grant(writer)
        .is_some_and(|grant| grant.level == ShareLevel::Edit && grant.since_epoch <= epoch);
    if is_editor {
      return ShareWriterStanding::Editor;
    }
    let was_editor = self
      .former_editors()
      .iter()
      .any(|former| former.user_id == writer && epoch < former.until_epoch);
    if was_editor {
      ShareWriterStanding::Former
    } else {
      ShareWriterStanding::Refused
    }
  }

  /// The list that gives access to exactly `targets`, for the owner to sign in `epoch`. A grant
  /// that stays as it is keeps its start; everybody who loses the right to edit is noted as a
  /// former editor.
  pub fn next_list(&self, targets: &[ShareTarget], progress: &ShareProgress, epoch: u64) -> ShareAccessList {
    let next_epoch = epoch.saturating_add(1);
    let mut grants: Vec<ShareGrant> = targets
      .iter()
      .map(|target| {
        let maybe_kept = self
          .grant(target.user_id)
          .filter(|held| held.level == target.level && held.identity_key == target.identity_key);
        ShareGrant {
          user_id: target.user_id,
          identity_key: target.identity_key,
          level: target.level,
          since_epoch: maybe_kept.map_or(next_epoch, |held| held.since_epoch),
        }
      })
      .collect();
    grants.sort_by_key(|grant| grant.user_id);
    let mut former_editors = self.former_editors();
    for held in self.grants().filter(|held| held.level == ShareLevel::Edit) {
      if !grants.contains(held) {
        note_former(&mut former_editors, held.user_id, next_epoch);
      }
    }
    // By the whole entry: somebody who loses the right again now has another one, so what was
    // sealed for the first loss doesn't settle the second.
    former_editors.retain(|former| !progress.settled.contains(former));
    let current = self.list();
    ShareAccessList {
      conversation_id: current.conversation_id,
      calendar_id: current.calendar_id,
      counter: current.counter.saturating_add(1),
      signed_for_epoch: epoch,
      history: current.history.max(progress.history),
      grants,
      former_editors,
    }
  }

  /// The access after the owner's `signed` list is committed in `epoch`, if it continues this one:
  /// exactly what [`Self::next_list`] makes of its grants, so it forgets no former editor
  /// unnoticed and takes nothing back. Also returns the signing device, which the group checks to
  /// be the committer.
  pub fn with_list(
    &self,
    signed: SignedShareAccessList,
    owner: &ShareOwner,
    epoch: u64,
  ) -> Result<(Self, VerifiedDevice), CalendarCryptoError> {
    let device = signed.verify(owner)?;
    let offered = &signed.list;
    if offered.counter != self.list().counter.saturating_add(1) {
      return Err(CalendarCryptoError::CounterRolledBack {
        seen: self.list().counter,
        offered: offered.counter,
      });
    }
    let targets: Vec<ShareTarget> = offered
      .grants
      .iter()
      .map(|grant| ShareTarget {
        user_id: grant.user_id,
        identity_key: grant.identity_key,
        level: grant.level,
      })
      .collect();
    let progress = ShareProgress {
      history: offered.history,
      settled: self
        .former_editors()
        .into_iter()
        .filter(|former| !offered.former_editors.contains(former))
        .collect(),
    };
    if self.next_list(&targets, &progress, epoch) != *offered {
      return Err(CalendarCryptoError::Malformed);
    }
    Ok((Self::new(signed), device))
  }

  /// The access after a signed removal takes `user`'s last device out in `epoch`.
  pub fn without_user(&self, user: UserId, epoch: u64) -> Self {
    let mut next = self.clone();
    if next.grant(user).is_some() {
      next.ended.push(EndedGrant {
        user_id: user,
        from_epoch: epoch.saturating_add(1),
      });
      next.ended.sort_by_key(|ended| ended.user_id);
    }
    next
  }

  fn has_ended(&self, user: UserId) -> bool {
    self.ended.iter().any(|ended| ended.user_id == user)
  }
}

/// Notes that `user` can't edit from `until_epoch` on; the later one of two counts.
fn note_former(former: &mut Vec<FormerEditor>, user: UserId, until_epoch: u64) {
  match former.iter_mut().find(|entry| entry.user_id == user) {
    Some(entry) => entry.until_epoch = entry.until_epoch.max(until_epoch),
    None => {
      former.push(FormerEditor {
        user_id: user,
        until_epoch,
      });
      former.sort_by_key(|entry| entry.user_id);
    },
  }
}

fn list_body(version: u8, list: &ShareAccessList) -> Result<Vec<u8>, CalendarCryptoError> {
  let mut body = vec![version];
  body.extend_from_slice(&list.tls_serialize_detached()?);
  Ok(body)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::membership::tests::TestUser;

  const CONVERSATION: ConversationId = ConversationId::new(42);
  const CALENDAR: CalendarId = CalendarId::new(77);
  const OWNER: u64 = 1;
  const BOB: u64 = 2;
  const CAROL: u64 = 3;

  #[test]
  fn a_downgraded_editors_entries_are_former_until_settled_then_refused() {
    let world = World::new();
    let access = world.with(&world.founding(), &[(BOB, ShareLevel::Edit)], none(), 0);
    let bob = UserId::new(BOB);
    let standing = |access: &ShareAccess, epoch| access.writer_standing(UserId::new(OWNER), bob, epoch);
    assert_eq!(
      standing(&access, 0),
      ShareWriterStanding::Refused,
      "before the grant"
    );
    assert_eq!(standing(&access, 1), ShareWriterStanding::Editor);

    let lowered = world.with(&access, &[(BOB, ShareLevel::Read)], none(), 5);
    assert_eq!(standing(&lowered, 5), ShareWriterStanding::Former);
    assert_eq!(standing(&lowered, 6), ShareWriterStanding::Refused);

    let settled = ShareProgress {
      settled: lowered.former_editors(),
      ..none()
    };
    let settled = world.with(&lowered, &[(BOB, ShareLevel::Read)], settled, 6);
    assert_eq!(standing(&settled, 5), ShareWriterStanding::Refused);
    assert_eq!(
      settled.writer_standing(UserId::new(OWNER), UserId::new(OWNER), 0),
      ShareWriterStanding::Editor
    );
  }

  #[test]
  fn a_removal_makes_a_former_editor_and_the_next_list_keeps_them() {
    let world = World::new();
    let bob = UserId::new(BOB);
    let access = world.with(&world.founding(), &[(BOB, ShareLevel::Edit)], none(), 0);
    let removed = access.without_user(bob, 3);
    assert!(removed.grant(bob).is_none());
    assert_eq!(removed.grants().count(), 0);
    let expected = vec![FormerEditor {
      user_id: bob,
      until_epoch: 4,
    }];
    assert_eq!(removed.former_editors(), expected);
    removed.verify(&world.owner(), CONVERSATION, CALENDAR, 4).unwrap();
    // Granted again: a new start, and the entries from before still wait to be sealed again.
    let again = world.with(&removed, &[(BOB, ShareLevel::Edit)], none(), 4);
    assert_eq!(again.grant(bob).unwrap().since_epoch, 5);
    assert_eq!(again.former_editors(), expected);
  }

  /// The owner's own app sealed what Bob wrote before his first loss; a second one isn't settled
  /// by it.
  #[test]
  fn settling_a_loss_does_not_settle_a_later_one() {
    let world = World::new();
    let access = world.with(&world.founding(), &[(BOB, ShareLevel::Edit)], none(), 0);
    let lowered = world.with(&access, &[(BOB, ShareLevel::Read)], none(), 2);
    let raised = world.with(&lowered, &[(BOB, ShareLevel::Edit)], none(), 3);
    let progress = ShareProgress {
      settled: raised.former_editors(),
      ..none()
    };
    let lowered = world.with(&raised, &[(BOB, ShareLevel::Read)], progress, 7);
    assert_eq!(
      lowered.former_editors(),
      vec![FormerEditor {
        user_id: UserId::new(BOB),
        until_epoch: 8
      }]
    );
  }

  /// A list that forgets a former editor made in the same step, backdates a grant or takes the
  /// sealed history back isn't what the state before it leads to.
  #[test]
  fn a_list_that_does_not_continue_the_state_is_refused() {
    let world = World::new();
    let sealed = ShareProgress {
      history: HistorySeal::Complete,
      ..none()
    };
    let access = world.with(&world.founding(), &[(BOB, ShareLevel::Edit)], sealed, 0);
    let honest = access.next_list(&[world.target(BOB, ShareLevel::Read)], &none(), 4);
    let mut forgets = honest.clone();
    forgets.former_editors.clear();
    let mut backdates = honest.clone();
    backdates.grants[0].since_epoch = 1;
    let mut takes_back = honest.clone();
    takes_back.history = HistorySeal::Pending;
    let mut other_group = honest.clone();
    other_group.conversation_id = ConversationId::new(43);
    let mut other_epoch = honest.clone();
    other_epoch.signed_for_epoch = 3;
    let mut skips = honest.clone();
    skips.counter += 1;
    let mut names_owner = honest.clone();
    names_owner.grants[0].user_id = UserId::new(OWNER);
    for list in [
      forgets,
      backdates,
      takes_back,
      other_group,
      other_epoch,
      skips,
      names_owner,
    ] {
      assert!(
        access
          .with_list(world.sign(list.clone()), &world.owner(), 4)
          .is_err(),
        "{list:?}"
      );
    }
    access.with_list(world.sign(honest), &world.owner(), 4).unwrap();
  }

  #[test]
  fn only_the_owners_signature_counts() {
    let world = World::new();
    let list = world
      .founding()
      .next_list(&[world.target(BOB, ShareLevel::Edit)], &none(), 0);
    let by_bob = list
      .clone()
      .sign(&world.bob.device, world.bob.certificate.clone())
      .unwrap();
    assert!(by_bob.verify(&world.owner()).is_err());
    // Another identity key under the owner's ID, as a server would make one up.
    let impostor = TestUser::new(OWNER);
    let forged = list
      .clone()
      .sign(&impostor.device, impostor.certificate.clone())
      .unwrap();
    assert!(forged.verify(&world.owner()).is_err());
    // Any changed byte.
    let bytes = world.sign(list).to_bytes().unwrap();
    for index in 0..bytes.len() {
      let mut tampered = bytes.clone();
      tampered[index] ^= 1;
      let is_taken = SignedShareAccessList::from_bytes(&tampered)
        .is_ok_and(|signed| signed.verify(&world.owner()).is_ok());
      assert!(!is_taken, "byte {index}");
    }
    assert!(SignedShareAccessList::from_bytes(&bytes[..bytes.len() - 1]).is_err());
    assert!(SignedShareAccessList::from_bytes(&[]).is_err());
  }

  #[test]
  fn a_context_can_only_end_grants_the_owner_gave() {
    let world = World::new();
    let access = world.with(&world.founding(), &[(BOB, ShareLevel::Edit)], none(), 0);
    let verify = |access: &ShareAccess, epoch| access.verify(&world.owner(), CONVERSATION, CALENDAR, epoch);
    verify(&access, 1).unwrap();
    let mut stranger = access.clone();
    stranger.ended.push(EndedGrant {
      user_id: UserId::new(CAROL),
      from_epoch: 1,
    });
    assert!(verify(&stranger, 1).is_err());
    let ended = access.without_user(UserId::new(BOB), 5);
    assert!(verify(&ended, 5).is_err(), "ended in the future");
    let mut twice = ended.clone();
    twice.ended.push(twice.ended[0]);
    assert!(verify(&twice, 9).is_err());
    let bytes = ended.to_bytes().unwrap();
    assert_eq!(ShareAccess::from_bytes(&bytes).unwrap(), ended);
    assert!(ShareAccess::from_bytes(&bytes[..bytes.len() - 1]).is_err());
  }

  struct World {
    owner: TestUser,
    bob: TestUser,
    carol: TestUser,
  }

  impl World {
    fn new() -> Self {
      Self {
        owner: TestUser::new(OWNER),
        bob: TestUser::new(BOB),
        carol: TestUser::new(CAROL),
      }
    }

    fn owner(&self) -> ShareOwner {
      ShareOwner {
        user_id: self.owner.user_id,
        identity_key: self.owner.identity.public_key(),
      }
    }

    fn founding(&self) -> ShareAccess {
      ShareAccess::new(self.sign(ShareAccessList::founding(CONVERSATION, CALENDAR)))
    }

    fn target(&self, user: u64, level: ShareLevel) -> ShareTarget {
      let user = if user == BOB { &self.bob } else { &self.carol };
      ShareTarget {
        user_id: user.user_id,
        identity_key: user.identity.public_key(),
        level,
      }
    }

    fn sign(&self, list: ShareAccessList) -> SignedShareAccessList {
      list
        .sign(&self.owner.device, self.owner.certificate.clone())
        .unwrap()
    }

    /// The access after the owner's next list.
    fn with(
      &self,
      access: &ShareAccess,
      people: &[(u64, ShareLevel)],
      progress: ShareProgress,
      epoch: u64,
    ) -> ShareAccess {
      let targets: Vec<ShareTarget> = people
        .iter()
        .map(|(user, level)| self.target(*user, *level))
        .collect();
      let list = access.next_list(&targets, &progress, epoch);
      access.with_list(self.sign(list), &self.owner(), epoch).unwrap().0
    }
  }

  fn none() -> ShareProgress {
    ShareProgress::default()
  }

  #[test]
  fn a_list_is_signed_only_with_its_devices_certificate() {
    let world = World::new();
    let list = ShareAccessList::founding(CONVERSATION, CALENDAR);
    assert!(matches!(
      list.sign(&world.owner.device, world.bob.certificate.clone()),
      Err(CalendarCryptoError::SignerMismatch)
    ));
  }
}
