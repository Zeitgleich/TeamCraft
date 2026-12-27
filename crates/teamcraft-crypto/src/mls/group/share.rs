//! The group of a shared personal calendar (docs/calendar.md §5.4): who may commit what.
//!
//! | Commit                                   | Signed by                        | Committed by             |
//! |------------------------------------------|----------------------------------|--------------------------|
//! | A new access list                        | A device of the owner            | That device              |
//! | Adding a person the list names           | The owner                        | A device of the owner    |
//! | Adding a further device of a person      | – (its user's identity key)      | That person, or the owner|
//! | A further device joining on its own      | – (its user's signed device list)| That device              |
//! | Adding a member's lost device back       | That device                      | Any member               |
//! | Removing a person or one of their devices| That person, the owner, a workspace owner or admin | Any member |
//! | Removing the owner's device              | The owner                        | Any member               |
//! | Refreshing the committer's own leaf      | –                                | Any member               |
//!
//! Everything else is refused, from everybody: the calendar's protection (it stays encrypted), a
//! move or rename, strict roles, removing the owner. Every added device must be certified by the
//! identity key the list names for its user. Removing a person ends their grant in the same commit,
//! and so does a workspace admin's removal of their last device. Taking out one's own last device
//! (signing out) doesn't: the owner's device adds the next one.

use super::*;
use crate::calendar::{
  CALENDAR_SHARE_AAD_MAGIC, CALENDAR_SHARE_EXTENSION_TYPE, ShareAccess, ShareOwner, SignedShareAccessList,
};
use crate::ids::CalendarId;
use crate::membership::HistoryShare;

/// A shared calendar's group as its context describes it, verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarShareState {
  pub calendar_id: CalendarId,
  pub owner: ShareOwner,
  pub access: ShareAccess,
}

impl ConversationGroup {
  /// Creates the group of a personal calendar its owner is about to share: the owner's anchor
  /// ([`AnchorKind::CalendarShare`]) and first access list in the context of epoch 0, both
  /// required of every leaf.
  pub fn create_calendar_share(
    provider: &impl OpenMlsProvider,
    device: &DeviceKeyPair,
    certificate: &SignedDeviceCertificate,
    conversation_id: ConversationId,
    anchor: &ChannelAnchor,
    first_list: SignedShareAccessList,
  ) -> Result<Self, MlsError> {
    let access = ShareAccess::new(first_list);
    let (calendar_id, owner) = share_owner_of(anchor)?;
    access.verify(&owner, conversation_id, calendar_id, 0)?;
    Self::create_with_anchor(
      provider,
      device,
      certificate,
      conversation_id,
      anchor,
      Some((CALENDAR_SHARE_EXTENSION_TYPE, access.to_bytes()?)),
    )
  }

  /// Whose calendar this group shares with whom, with the owner's signature checked against the
  /// key the anchor names; `None` for every other group. The anchor itself is checked by
  /// [`Self::verified_anchor`].
  pub fn calendar_share(&self) -> Result<Option<CalendarShareState>, MlsError> {
    share_state_of(self.group.extensions(), self.conversation_id, self.epoch())
  }

  /// Commits a new access list of the owner's: one group context extensions proposal that sets
  /// the access and keeps every other extension, with the signed list in the authenticated data.
  /// Checked as the members will check it first. Pending until [`Self::confirm_commit`].
  pub fn commit_share_access(
    &mut self,
    provider: &impl OpenMlsProvider,
    device: &DeviceKeyPair,
    signed: &SignedShareAccessList,
  ) -> Result<CommitOutput, MlsError> {
    let state = self.calendar_share()?.ok_or(MlsError::NotACalendarShare)?;
    let own = GroupMember {
      user_id: device.user_id(),
      device_id: device.device_id(),
    };
    let changed = self.judge_share_list(&state, signed, own)?;
    let extensions = with_share_access(self.group.extensions(), &changed)?;
    let mut aad = CALENDAR_SHARE_AAD_MAGIC.to_vec();
    aad.extend_from_slice(&signed.to_bytes()?);
    self.group.set_aad(aad);
    let result = self.stage_context_commit(provider, device, extensions);
    self.group.set_aad(Vec::new());
    let output = result?;
    self.maybe_pending = Some(PendingCommit {
      commit: output.commit.clone(),
      maybe_change: None,
      removed: Vec::new(),
      maybe_rejoin: None,
      maybe_properties_change: None,
    });
    Ok(output)
  }

  /// The verdict on another member's commit in a shared calendar's group.
  pub(super) fn authorize_share_commit(
    &self,
    state: &CalendarShareState,
    staged: &StagedCommit,
    sender_index: LeafNodeIndex,
    authenticated_data: &[u8],
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<(MembershipUpdate, Option<ChangeId>), MlsError> {
    let committer = self
      .group
      .member(sender_index)
      .ok_or(MlsError::ChangeDoesNotMatchCommit)?;
    let committer = credential::member_of(committer)?;
    if let Some(signed) = authenticated_data.strip_prefix(CALENDAR_SHARE_AAD_MAGIC) {
      ensure_only_context_change(staged)?;
      if let Some(leaf) = staged.update_path_leaf_node() {
        self.verify_same_identity(sender_index, leaf, directory)?;
      }
      let signed = SignedShareAccessList::from_bytes(signed)?;
      let changed = self.judge_share_list(state, &signed, committer)?;
      self.ensure_share_context(staged, Some(&changed))?;
      let update = MembershipUpdate {
        is_share_access_change: true,
        ..MembershipUpdate::default()
      };
      return Ok((update, None));
    }
    let proposed = self.verify_commit_contents_in(staged, sender_index, directory, true)?;
    for added in &proposed.added {
      check_share_device(state, added)?;
    }
    let mut update = MembershipUpdate {
      added: proposed.added.iter().map(GroupMember::from).collect(),
      removed: proposed.removed.clone(),
      is_self_removed: staged.self_removed(),
      ..MembershipUpdate::default()
    };
    if let Some(request) = authenticated_data.strip_prefix(REJOIN_AAD_MAGIC) {
      self.ensure_share_context(staged, None)?;
      let verified = SignedRejoinRequest::from_bytes(request)?.verify(directory)?;
      let (_, member) = self.check_verified_rejoin(&verified)?;
      if update.added != [member] || update.removed != [member] {
        return Err(MlsError::ChangeDoesNotMatchCommit);
      }
      update.maybe_rejoined = Some(member);
      return Ok((update, Some(verified.request().request_id())));
    }
    if authenticated_data.is_empty() {
      self.ensure_share_context(staged, None)?;
      if !proposed.removed.is_empty() {
        return Err(MlsError::MissingSignedChange);
      }
      if !proposed.added.is_empty() {
        self.check_device_additions(&proposed)?;
        check_share_device_adder(state, committer.user_id, &proposed)?;
      }
      return Ok((update, None));
    }
    let signed = SignedMembershipChange::from_bytes(authenticated_data)?;
    let change = self.authorize_share_change(state, &signed, committer.user_id, directory, authority)?;
    self.check_change_matches(&change, &proposed)?;
    let maybe_ended = self.share_access_after(state, &change, signed.signer_user())?;
    self.ensure_share_context(staged, maybe_ended.as_ref())?;
    update.is_share_access_change = maybe_ended.is_some();
    update.maybe_signer = Some(signed.signer_user());
    update.maybe_change = Some(change);
    Ok((update, None))
  }

  /// Verifies a signed membership change of this group and its signer's right to it, committed by
  /// `committer`.
  pub(super) fn authorize_share_change(
    &self,
    state: &CalendarShareState,
    signed: &SignedMembershipChange,
    committer: UserId,
    directory: &impl IdentityDirectory,
    authority: &impl MembershipAuthority,
  ) -> Result<MembershipChange, MlsError> {
    let signer = signed.signer_user();
    let change = signed.unverified();
    let refused = || MlsError::ShareRefused {
      signer,
      action: *change.action(),
    };
    let key = if signer == state.owner.user_id {
      state.owner.identity_key
    } else {
      directory
        .pinned_identity(signer)
        .ok_or(MembershipError::UnknownSigner(signer))?
    };
    signed.verify_signed_by(&key)?;
    let is_owner = signer == state.owner.user_id;
    match *change.action() {
      MembershipAction::AddUser { user_id, history } => {
        let is_granted = state.access.grant(user_id).is_some();
        // The committer hands the keys over, so it has to be the owner's too, not only the
        // signature on an add somebody else kept.
        let is_allowed =
          is_owner && committer == signer && is_granted && matches!(history, HistoryShare::Full);
        if !is_allowed {
          return Err(refused());
        }
      },
      MembershipAction::RemoveUser { user_id } => {
        // The calendar ends with its owner's account, not with a removal.
        if user_id == state.owner.user_id {
          return Err(refused());
        }
        if !is_owner && signer != user_id {
          check_workspace_remover(signer, authority, refused)?;
        }
      },
      MembershipAction::RemoveDevice { user_id, .. } => {
        if !is_owner && signer != user_id {
          if user_id == state.owner.user_id {
            return Err(refused());
          }
          check_workspace_remover(signer, authority, refused)?;
        }
      },
    }
    Ok(change.clone())
  }

  /// The access after `signer`'s `change`, if it ends a grant ([`self`]).
  pub(super) fn share_access_after(
    &self,
    state: &CalendarShareState,
    change: &MembershipChange,
    signer: UserId,
  ) -> Result<Option<ShareAccess>, MlsError> {
    let target = change.action().target_user();
    let ends = match change.action() {
      MembershipAction::AddUser { .. } => false,
      MembershipAction::RemoveUser { .. } => true,
      MembershipAction::RemoveDevice { .. } => {
        signer != target && signer != state.owner.user_id && self.is_last_device(change.action())?
      },
    };
    Ok(
      (ends && state.access.grant(target).is_some()).then(|| state.access.without_user(target, self.epoch())),
    )
  }

  /// Whether the removal leaves its user no device in the group.
  fn is_last_device(&self, action: &MembershipAction) -> Result<bool, MlsError> {
    let removed: Vec<GroupMember> = self
      .leaves_removed_by(action)?
      .into_iter()
      .map(|(_, member)| member)
      .collect();
    let keeps_device = self
      .members()?
      .iter()
      .any(|member| member.user_id == action.target_user() && !removed.contains(member));
    Ok(!keeps_device)
  }

  /// The checks of a device's own commit that adds further devices of a member.
  pub(super) fn check_share_additions(
    &self,
    committer: UserId,
    proposed: &ProposedMembership,
  ) -> Result<(), MlsError> {
    let Some(state) = self.calendar_share()? else {
      return Ok(());
    };
    for added in &proposed.added {
      check_share_device(&state, added)?;
    }
    check_share_device_adder(&state, committer, proposed)
  }

  /// Whether `device` may be in this group: always outside a shared calendar's, there only under
  /// the identity key the owner granted access to.
  pub(super) fn check_share_member(&self, device: &VerifiedDevice) -> Result<(), MlsError> {
    match self.calendar_share()? {
      Some(state) => check_share_device(&state, device),
      None => Ok(()),
    }
  }

  /// Refuses what a shared calendar's group never does ([`self`]'s table) before this device
  /// commits it.
  pub(super) fn ensure_not_calendar_share(&self) -> Result<(), MlsError> {
    match self.calendar_share()? {
      Some(_) => Err(MlsError::UnsupportedProposal),
      None => Ok(()),
    }
  }

  /// The access after the owner's list, if `committer` is the device that signed it.
  fn judge_share_list(
    &self,
    state: &CalendarShareState,
    signed: &SignedShareAccessList,
    committer: GroupMember,
  ) -> Result<ShareAccess, MlsError> {
    let (changed, signer) = state
      .access
      .with_list(signed.clone(), &state.owner, self.epoch())?;
    // The committer is a member, so a device removed as revoked can't bring its list in, nor can
    // anybody for it.
    if GroupMember::from(&signer) != committer {
      return Err(MlsError::ShareListNotOwners(committer.user_id));
    }
    Ok(changed)
  }

  /// The commit's context is the current one, with the access set to `maybe_access` if given.
  fn ensure_share_context(
    &self,
    staged: &StagedCommit,
    maybe_access: Option<&ShareAccess>,
  ) -> Result<(), MlsError> {
    let expected = match maybe_access {
      Some(access) => with_share_access(self.group.extensions(), access)?,
      None => self.group.extensions().clone(),
    };
    if staged.group_context().extensions() == &expected {
      Ok(())
    } else {
      Err(MlsError::ContextChangeMismatch)
    }
  }
}

/// The verified share state in a group context; `None` for a context of another kind of group.
pub(super) fn share_state_of(
  extensions: &Extensions<GroupContext>,
  conversation_id: ConversationId,
  epoch: u64,
) -> Result<Option<CalendarShareState>, MlsError> {
  let Some(bytes) = anchor_bytes_of(extensions) else {
    return Ok(None);
  };
  // An anchor this version can't read grants nothing, but isn't a shared calendar's either: a
  // channel with a newer anchor keeps working (e2ee.md §4.6.5).
  let Ok(anchor) = ChannelAnchor::from_bytes(bytes, DEFAULT_MAX_ANCHOR_BYTES) else {
    return Ok(None);
  };
  if !matches!(anchor.founding().kind, AnchorKind::CalendarShare { .. }) {
    return Ok(None);
  }
  let (calendar_id, owner) = share_owner_of(&anchor)?;
  let bytes = extensions
    .unknown(CALENDAR_SHARE_EXTENSION_TYPE)
    .ok_or(MlsError::NotACalendarShare)?;
  let access = ShareAccess::from_bytes(&bytes.0)?;
  access.verify(&owner, conversation_id, calendar_id, epoch)?;
  Ok(Some(CalendarShareState {
    calendar_id,
    owner,
    access,
  }))
}

/// `extensions` with the share access replaced, every other extension byte for byte.
pub(super) fn with_share_access(
  extensions: &Extensions<GroupContext>,
  access: &ShareAccess,
) -> Result<Extensions<GroupContext>, MlsError> {
  let access = access.to_bytes()?;
  let replaced = extensions
    .iter()
    .map(|extension| match extension {
      Extension::Unknown(CALENDAR_SHARE_EXTENSION_TYPE, _) => {
        Extension::Unknown(CALENDAR_SHARE_EXTENSION_TYPE, UnknownExtension(access.clone()))
      },
      other => other.clone(),
    })
    .collect();
  Extensions::from_vec(replaced).map_err(|error| MlsError::openmls("calendar share extension", error))
}

/// The calendar and owner a share group's anchor names: only a founding by the owner makes one.
fn share_owner_of(anchor: &ChannelAnchor) -> Result<(CalendarId, ShareOwner), MlsError> {
  match (anchor.founding().kind, anchor.founding().origin) {
    (
      AnchorKind::CalendarShare { calendar_id },
      AnchorOrigin::Founded {
        founder_user_id,
        founder_identity_key,
      },
    ) => Ok((
      calendar_id,
      ShareOwner {
        user_id: founder_user_id,
        identity_key: founder_identity_key,
      },
    )),
    _ => Err(MlsError::NotACalendarShare),
  }
}

/// The device is the owner's or of somebody with access, certified by the identity key the signed
/// state names: a key that replaced it (an encryption reset) needs the owner's word first.
fn check_share_device(state: &CalendarShareState, device: &VerifiedDevice) -> Result<(), MlsError> {
  let maybe_key = if device.user_id() == state.owner.user_id {
    Some(state.owner.identity_key)
  } else {
    state
      .access
      .grant(device.user_id())
      .map(|grant| grant.identity_key)
  };
  if maybe_key.is_some_and(|key| key == *device.identity_key()) {
    Ok(())
  } else {
    Err(MlsError::NotShared(device.user_id()))
  }
}

/// Further devices are added by their own user or the owner, by nobody else.
fn check_share_device_adder(
  state: &CalendarShareState,
  committer: UserId,
  proposed: &ProposedMembership,
) -> Result<(), MlsError> {
  let is_allowed =
    committer == state.owner.user_id || proposed.added.iter().all(|device| device.user_id() == committer);
  if is_allowed {
    Ok(())
  } else {
    Err(MlsError::GuestOverreach)
  }
}

fn check_workspace_remover(
  signer: UserId,
  authority: &impl MembershipAuthority,
  refused: impl FnOnce() -> MlsError,
) -> Result<(), MlsError> {
  match authority.workspace_signer(signer, 0, Judged::Newest) {
    Standing::Confirmed => Ok(()),
    Standing::Unknown => Err(MlsError::CalendarRosterNeeded(signer)),
    Standing::Refused => Err(refused()),
  }
}

/// The commit carries one group context extensions proposal by a member and nothing else.
fn ensure_only_context_change(staged: &StagedCommit) -> Result<(), MlsError> {
  let mut proposals = 0usize;
  for queued in staged.queued_proposals() {
    if !matches!(queued.proposal(), Proposal::GroupContextExtensions(_)) {
      return Err(MlsError::UnsupportedProposal);
    }
    if !matches!(queued.sender(), Sender::Member(_)) {
      return Err(MlsError::ExternalSender);
    }
    proposals += 1;
  }
  if proposals == 1 {
    Ok(())
  } else {
    Err(MlsError::ContextChangeMismatch)
  }
}
