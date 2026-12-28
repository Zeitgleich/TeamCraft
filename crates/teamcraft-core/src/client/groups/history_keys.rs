//! History keys: sharing, importing and rotating them.

use crate::api::ServerApi;
use crate::client::Client;
use crate::client::key_history::SealedShare;
use crate::client::key_history::ShareGuard;
use crate::client::workspace::PendingChange;
use crate::client::workspace::SharedKeys;
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::LocalStore;
use crate::trust::PinnedDirectory;
use rand_core::OsRng;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use teamcraft_crypto::content_key::ContentKey;
use teamcraft_crypto::content_key::ContentKeyId;
use teamcraft_crypto::identity::VerifiedDevice;
use teamcraft_crypto::membership::HistoryShare;
use teamcraft_crypto::membership::MembershipAction;
use teamcraft_crypto::membership::MembershipChange;
use teamcraft_crypto::mls::ContentKeyBundle;
use teamcraft_crypto::mls::GroupMember;
use teamcraft_crypto::mls::MembershipUpdate;
use teamcraft_proto::Base64Bytes;
use teamcraft_proto::ConversationId;
use teamcraft_proto::DeviceId;
use teamcraft_proto::MlsMessageKind;
use teamcraft_proto::PostMlsMessageRequest;
use teamcraft_proto::UserId;

/// The keys of a bundle sent to the whole group that this device takes: its current key only, or
/// every key when it is this device's own history from a member on an earlier version, which
/// shares history with a new member that way.
fn plain_bundle_keys(bundle: &ContentKeyBundle, is_own_history: bool) -> Vec<ContentKey> {
  bundle
    .keys()
    .iter()
    .filter(|key| is_own_history || bundle.current() == Some(key.id()))
    .map(ContentKey::duplicate)
    .collect()
}

/// Adds the keys sealed to this device; a key whose ID the ring knows with other material is
/// skipped (counted), never replaced.
pub(super) fn add_sealed_keys(
  ring: &mut teamcraft_crypto::content_key::ContentKeyRing,
  bundle: &ContentKeyBundle,
) -> usize {
  bundle
    .keys()
    .iter()
    .filter(|key| ring.insert(key.duplicate()).is_err())
    .count()
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Shares content keys after an addition now; offline, they are queued and sent later.
  pub(super) async fn share_history_or_queue(
    &mut self,
    conversation: ConversationId,
    share: SharedKeys,
  ) -> Result<(), CoreError> {
    match self.share_history(conversation, share).await {
      Err(error) if error.is_transient() => {
        self.queue_pending(PendingChange::ShareHistory {
          conversation_id: conversation,
          share,
        })?;
        Err(error)
      },
      other => other,
    }
  }

  /// Sends the content keys a new member needs: the current key to the group, the history (if
  /// shared) sealed to the new member's devices.
  pub(crate) async fn share_history(
    &mut self,
    conversation: ConversationId,
    share: SharedKeys,
  ) -> Result<(), CoreError> {
    let _step = crate::timing::step("share_history");
    // The bundle names a current key the new member takes: never one only the key bag knows.
    let (bundle, handed) = match share {
      SharedKeys::HistoryFor { user_id, added_epoch } => {
        let handed = self
          .hand_over_key(conversation, true)?
          .ok_or(CoreError::NoContentKey(conversation))?;
        let bundle =
          ContentKeyBundle::epoch_key(convert::conversation(conversation), handed.key().duplicate());
        self.send_bundle(conversation, &bundle, None).await?;
        self.adopt_handed_over_key(conversation, &handed)?;
        return self.send_history(conversation, user_id, added_epoch).await;
      },
      SharedKeys::FullHistory => {
        tracing::info!(conversation_id = %conversation, "a history share of an earlier version sends only the current key");
        let handed = self
          .hand_over_key(conversation, true)?
          .ok_or(CoreError::NoContentKey(conversation))?;
        (
          ContentKeyBundle::epoch_key(convert::conversation(conversation), handed.key().duplicate()),
          handed,
        )
      },
      SharedKeys::CurrentKey => {
        let handed = self
          .hand_over_key(conversation, false)?
          .ok_or(CoreError::NoContentKey(conversation))?;
        (
          ContentKeyBundle::epoch_key(convert::conversation(conversation), handed.key().duplicate()),
          handed,
        )
      },
      SharedKeys::ImportHistoryFor { user_id, added_epoch } => {
        let handed = self
          .hand_over_key(conversation, false)?
          .ok_or(CoreError::NoContentKey(conversation))?;
        let bundle =
          ContentKeyBundle::epoch_key(convert::conversation(conversation), handed.key().duplicate());
        self.send_bundle(conversation, &bundle, None).await?;
        self.adopt_handed_over_key(conversation, &handed)?;
        return self.send_import_history(conversation, user_id, added_epoch).await;
      },
      SharedKeys::MissedKeys { user_id, device_id } => {
        return self.send_missed_keys(conversation, user_id, device_id).await;
      },
    };
    self.send_bundle(conversation, &bundle, None).await?;
    self.adopt_handed_over_key(conversation, &handed)
  }

  /// Seals every key of the conversation to each of `user`'s devices in the group, in bundles of at
  /// most `max_missed_keys` keys: the history of a member added with it in `added_epoch` (e2ee.md
  /// §4.3). The other members, who may have joined from the join on, see that keys went to them,
  /// not which (#403). Nothing goes out unless this device saw the user stay a member since: a
  /// share still pending after a removal (and maybe a new addition from the join on) is dropped,
  /// also one the group moves past while it is being sent.
  pub(in crate::client) async fn send_history(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    added_epoch: u64,
  ) -> Result<(), CoreError> {
    if !self.stayed_member_since(conversation, user, added_epoch)? {
      tracing::info!(conversation_id = %conversation, "dropped a history share: the member left since the addition");
      return Ok(());
    }
    if self.is_kept_from_past(conversation, user)? {
      // Decided before this device heard of the reset.
      tracing::info!(conversation_id = %conversation, "dropped a history share: the member's encryption was reset");
      return Ok(());
    }
    let keys = self.ring_keys(conversation);
    self.seal_history_to(conversation, user, added_epoch, &keys).await
  }

  /// Seals the keys of the import ([`Self::import_keys`]) to each of `user`'s devices in the group:
  /// a guest the import grant names, added from the join on in `added_epoch` (e2ee.md §4.10,
  /// "Guests in imported conversations"). Like [`Self::send_history`], nothing goes out unless the
  /// user stayed a member since.
  pub(in crate::client) async fn send_import_history(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    added_epoch: u64,
  ) -> Result<(), CoreError> {
    if !self.stayed_member_since(conversation, user, added_epoch)? {
      tracing::info!(conversation_id = %conversation, "dropped an import history share: the member left since the addition");
      return Ok(());
    }
    self.check_legacy_import_keys(conversation).await?;
    let keys = self.import_history_keys(conversation)?;
    tracing::info!(conversation_id = %conversation, keys = keys.len(), "sharing the imported history with a guest the import grant names");
    self.seal_history_to(conversation, user, added_epoch, &keys).await
  }

  /// The keys of the ring that are the import's ([`Self::import_keys`]).
  fn import_history_keys(&self, conversation: ConversationId) -> Result<Vec<ContentKey>, CoreError> {
    let imported = self.import_keys(conversation)?;
    Ok(
      self
        .ring_keys(conversation)
        .into_iter()
        .filter(|key| imported.contains(&crate::client::key_history::key_hex(key.id())))
        .collect(),
    )
  }

  /// Seals the import keys of `conversation` (e2ee.md §4.10, "The import key") to each verified
  /// member device of the group whose user may read the import ([`Self::may_get_import_key`]), for
  /// the keys `sealed` doesn't name for it (`key ID → devices`). A device that joined after the key
  /// changed gets the earlier keys too, or the messages under them stay unreadable for it. The
  /// bundles name no current key, so nobody writes under them. Returns what went out, as
  /// `(user/device, key ID)`.
  pub(crate) async fn seal_import_keys(
    &mut self,
    conversation: ConversationId,
    keys: &[(String, ContentKey)],
    sealed: &BTreeMap<String, BTreeSet<String>>,
  ) -> Result<Vec<(String, String)>, CoreError> {
    let me = self.own_member();
    let mut due = Vec::new();
    for member in self.group_or_error(conversation)?.members()? {
      let name = crate::client::key_history::member_key(member)?;
      let is_sealed = |id: &String| sealed.get(id).is_some_and(|devices| devices.contains(&name));
      let missing: Vec<usize> = (0..keys.len())
        .filter(|index| !is_sealed(&keys[*index].0))
        .collect();
      if member != me && !missing.is_empty() {
        due.push((member, name, missing));
      }
    }
    // Decided per user before anything is asked of the server: who may not read stays out of
    // `sealed` and is asked again (locally) next time, in case they may by then.
    let mut eligible = Vec::with_capacity(due.len());
    for (member, name, missing) in due {
      let user = convert::user_from_crypto(member.user_id)?;
      if self.may_get_import_key(conversation, user).await? {
        eligible.push((member, name, missing));
      }
    }
    if eligible.is_empty() {
      return Ok(Vec::new());
    }
    let directory = self.member_directory(conversation).await?;
    let mut done = Vec::new();
    for (member, name, missing) in eligible {
      let recipient = match self
        .group_or_error(conversation)?
        .verified_member(member, &directory)
      {
        Ok(Some(device)) => device,
        Ok(None) => continue,
        Err(error) => {
          tracing::warn!(conversation_id = %conversation, %error, "import key not sealed to a device that doesn't verify");
          continue;
        },
      };
      let guard = self.share_guard(conversation, member, SealedShare::MissedKeys)?;
      let to_send: Vec<ContentKey> = missing.iter().map(|index| keys[*index].1.duplicate()).collect();
      self
        .seal_keys_to(conversation, &to_send, &recipient, &guard)
        .await?;
      done.extend(missing.iter().map(|index| (name.clone(), keys[*index].0.clone())));
    }
    Ok(done)
  }

  /// Whether `user`, a member of the group, gets the import key of `conversation`: a guest only
  /// when the import grant names them, anybody else only when the import's mapping or the
  /// verified roster names them ([`Self::is_import_reader`]). Being a member, or not a guest, is
  /// the server's word and never enough on its own (security review A9). When the server doesn't
  /// say whether the user is a guest (a refusal, not a network error), they don't.
  async fn may_get_import_key(
    &mut self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<bool, CoreError> {
    if self.is_import_granted(conversation, user)? {
      return Ok(true);
    }
    if !self.is_import_reader(conversation, user)? || self.is_kept_from_past(conversation, user)? {
      return Ok(false);
    }
    match self.is_listed_guest(user).await {
      Ok(is_guest) => Ok(!is_guest),
      Err(error) if error.is_transient() => Err(error),
      Err(error) => {
        tracing::warn!(conversation_id = %conversation, %error, "could not tell whether a member is a guest; not sealing the import key to them");
        Ok(false)
      },
    }
  }

  /// Seals `keys` to each of `user`'s verified devices in the group, as the history of their
  /// addition in `added_epoch`.
  async fn seal_history_to(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    added_epoch: u64,
    keys: &[ContentKey],
  ) -> Result<(), CoreError> {
    if keys.is_empty() {
      return Ok(());
    }
    let directory = self.member_directory(conversation).await?;
    let crypto_user = convert::user(user);
    let group = self.group_or_error(conversation)?;
    let mut recipients = Vec::new();
    for member in group.members()? {
      if member.user_id != crypto_user {
        continue;
      }
      match group.verified_member(member, &directory) {
        Ok(Some(device)) => recipients.push(device),
        Ok(None) => {},
        // One device whose leaf doesn't verify doesn't keep the history from the others.
        Err(error) => {
          tracing::warn!(conversation_id = %conversation, %error, "history not sealed to a device that doesn't verify");
        },
      }
    }
    let share = SealedShare::HistoryOf { added_epoch };
    let mut guarded = Vec::with_capacity(recipients.len());
    for recipient in recipients {
      let guard = self.share_guard(conversation, GroupMember::from(&recipient), share)?;
      guarded.push((recipient, guard));
    }
    for (recipient, guard) in &guarded {
      self.seal_keys_to(conversation, keys, recipient, guard).await?;
    }
    Ok(())
  }

  /// Every key of the conversation's ring: the history a member shares.
  fn ring_keys(&self, conversation: ConversationId) -> Vec<ContentKey> {
    self
      .account
      .key_bag
      .ring(convert::conversation(conversation))
      .map(|ring| ring.keys().iter().map(ContentKey::duplicate).collect())
      .unwrap_or_default()
  }

  /// Seals `keys` to `recipient` alone, in bundles of at most `max_missed_keys` keys that name no
  /// current key (e2ee.md §4.6). `guard` is checked again before every bundle: once the share is
  /// no longer due (the device was removed since, maybe added again), the rest is dropped.
  async fn seal_keys_to(
    &mut self,
    conversation: ConversationId,
    keys: &[ContentKey],
    recipient: &VerifiedDevice,
    guard: &ShareGuard,
  ) -> Result<(), CoreError> {
    let chunk_len = self.settings.max_missed_keys.max(1);
    for chunk in keys.chunks(chunk_len) {
      let bundle = ContentKeyBundle::without_current(
        convert::conversation(conversation),
        chunk.iter().map(ContentKey::duplicate).collect(),
      );
      if !self
        .send_bundle_while_due(conversation, &bundle, Some(recipient), Some(guard))
        .await?
      {
        tracing::info!(conversation_id = %conversation, "dropped the rest of a sealed key share: the device left the group since");
        return Ok(());
      }
    }
    Ok(())
  }

  /// Sends every key of the ring in one bundle to the whole group, as clients before v1.0.3 shared
  /// history with a new member. Only for tests of how this version takes such bundles.
  #[doc(hidden)]
  pub async fn send_history_to_the_group_as_before(
    &mut self,
    conversation: ConversationId,
  ) -> Result<(), CoreError> {
    let ring = self.account.key_bag.ring_mut(convert::conversation(conversation));
    let bundle = ContentKeyBundle::full_history(ring, &mut OsRng);
    self.persist_keys()?;
    self.send_bundle(conversation, &bundle, None).await
  }

  /// Seals to a device added back the keys of the epochs it was a member in (e2ee.md §4.6). A
  /// device whose leaf came in with a signed full-history addition gets that history (every key
  /// of the ring) as the addition shared it with the user: it may never have opened that welcome
  /// (#400). Done when there are none or the device is no longer in the group.
  async fn send_missed_keys(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    device: DeviceId,
  ) -> Result<(), CoreError> {
    let member = GroupMember {
      user_id: convert::user(user),
      device_id: convert::device(device),
    };
    let (keys, share) = if self.is_owed_full_history_now(conversation, user, member).await? {
      tracing::info!(conversation_id = %conversation, device_id = %device, "sharing the history of its full-history addition with a device added back");
      (self.ring_keys(conversation), SealedShare::AdditionHistory)
    } else {
      let mut keys = self.missed_keys(conversation, member)?;
      if self.is_import_granted(conversation, user)? {
        // A guest the import grant names gets the import's keys back too (e2ee.md §4.10).
        self.check_legacy_import_keys(conversation).await?;
        for key in self.import_history_keys(conversation)? {
          if !keys.iter().any(|known| known.id() == key.id()) {
            keys.push(key);
          }
        }
      }
      (keys, SealedShare::MissedKeys)
    };
    if keys.is_empty() {
      return Ok(());
    }
    let guard = self.share_guard(conversation, member, share)?;
    let directory = self.member_directory(conversation).await?;
    let Some(recipient) = self
      .group_or_error(conversation)?
      .verified_member(member, &directory)?
    else {
      return Ok(());
    };
    self.seal_keys_to(conversation, &keys, &recipient, &guard).await
  }

  /// [`Self::is_owed_full_history`], and the user may still get the full history: one the server
  /// now shows as a guest gets nothing more (its word can only lower what is shared). When the
  /// server doesn't say who the user is (a refusal, not a network error), the device gets the
  /// keys of the epochs it was a member in, like any device added back.
  async fn is_owed_full_history_now(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    member: GroupMember,
  ) -> Result<bool, CoreError> {
    if !self.is_owed_full_history(conversation, member)? {
      return Ok(false);
    }
    match self
      .effective_history(conversation, user, HistoryShare::Full)
      .await
    {
      Ok(history) => Ok(history == HistoryShare::Full),
      Err(error) if error.is_transient() => Err(error),
      Err(error) => {
        tracing::warn!(conversation_id = %conversation, %error, "could not tell whether a member may get the full history; sharing only the keys it missed");
        Ok(false)
      },
    }
  }

  /// Applies a content key bundle a member sent to the whole group in `epoch`: only its current
  /// key, which every member may have; history goes sealed to the members it is for (#403). The
  /// key is noted with that epoch (every member then got it). A device that just joined waits for
  /// a member's current key (#178) and takes the first one sent to it; it also takes the history
  /// of a plain bundle, which members on earlier versions send a member they add.
  pub(super) fn apply_bundle(
    &mut self,
    conversation: ConversationId,
    bundle: ContentKeyBundle,
    epoch: u64,
    sender: GroupMember,
  ) -> Result<(), CoreError> {
    let is_waiting = crate::client::member_device::is_waiting_for_current_key(&self.store, conversation)?;
    // History from a plain bundle only as the new member of a member on an earlier version: from
    // the device whose commit made this device's welcome, in the epoch it joined, while it still
    // waits for its first current key. Anything else gets only the current key.
    let is_own_history = is_waiting
      && crate::client::member_device::welcome_origin(&self.store, conversation)?
        .is_some_and(|origin| origin.is(sender, epoch));
    let maybe_current = bundle.current();
    let keys = plain_bundle_keys(&bundle, is_own_history);
    if keys.len() < bundle.keys().len() {
      tracing::info!(conversation_id = %conversation, ignored = bundle.keys().len() - keys.len(), "ignored history keys sent to the whole group");
    }
    // Only the current key counts as one every member of the epoch got.
    let ids: Vec<ContentKeyId> = maybe_current.into_iter().collect();
    let ring = self.account.key_bag.ring_mut(convert::conversation(conversation));
    let clashing = keys
      .into_iter()
      .filter(|key| ring.insert(key.duplicate()).is_err())
      .count();
    if clashing > 0 {
      tracing::warn!(conversation_id = %conversation, clashing, "skipped content keys that clash with known ones");
    }
    if let Some(current) = maybe_current.filter(|current| ring.get(*current).is_some()) {
      if ring.current().is_none() {
        ring.set_current(current)?;
      }
      if is_waiting {
        ring.set_current(current)?;
        crate::client::member_device::end_current_key_wait(&self.store, conversation)?;
        // The first current key after the join: the group's key at the join (e2ee.md §4.15).
        self.note_current_at_join(conversation, current)?;
      }
      // The new device has it now; nobody else needs to send it.
      self.drop_current_key_shares(conversation)?;
    }
    self.persist_keys()?;
    self.note_key_epochs(conversation, &ids, epoch)?;
    self.retry_undecrypted(conversation)
  }

  /// Pinned identities of the conversation's members, to check the group's devices against.
  pub(super) async fn member_directory(
    &mut self,
    conversation: ConversationId,
  ) -> Result<PinnedDirectory, CoreError> {
    let members = self.api.list_members(conversation).await?;
    self
      .pin_identities(members.members.iter().map(|member| member.user.id))
      .await
  }

  /// Notes whom a merged commit took out or let in again, for the invitees a meeting's host may
  /// add (#1726); in every conversation, so the server's kind for it can't suppress the note.
  pub(super) fn note_meeting_membership(
    &mut self,
    conversation: ConversationId,
    update: &MembershipUpdate,
  ) -> Result<(), CoreError> {
    let maybe_action = update.maybe_change.as_ref().map(MembershipChange::action);
    let Some(action) = maybe_action.filter(|action| {
      matches!(
        action,
        MembershipAction::RemoveUser { .. } | MembershipAction::AddUser { .. }
      )
    }) else {
      return Ok(());
    };
    match action {
      MembershipAction::RemoveUser { user_id } => {
        self.note_invitee_removed(conversation, convert::user_from_crypto(*user_id)?)
      },
      MembershipAction::AddUser { user_id, .. } => {
        self.note_invitee_added(conversation, convert::user_from_crypto(*user_id)?)
      },
      MembershipAction::RemoveDevice { .. } => Ok(()),
    }
  }

  /// Notes when devices left the conversation, at the server's time of the removal commit:
  /// messages they sign for a later time are refused. Server times on both sides, so a skewed local
  /// clock refuses nothing it shouldn't.
  pub(super) fn note_removed_senders(
    &mut self,
    conversation: ConversationId,
    removed: &[GroupMember],
    at_ms: i64,
  ) -> Result<(), CoreError> {
    for member in removed {
      let key = format!(
        "{conversation}/{}/{}",
        convert::user_from_crypto(member.user_id)?,
        convert::device_from_crypto(member.device_id)?
      );
      records::merge_removed_sender(
        &self.store,
        &key,
        &crate::account_data::SenderAbsence {
          left_at_ms: at_ms,
          maybe_back_at_ms: None,
        },
      )?;
      // The user's other (and future) devices refuse its later messages too.
      self.update_account_data(|data, _| data.note_removed_sender(&key, at_ms))?;
    }
    Ok(())
  }

  /// Switches to the content key of the group's current epoch (after a removal or a "from join"
  /// addition, security review A5).
  pub(super) fn rotate_to_epoch_key(
    &mut self,
    conversation: ConversationId,
  ) -> Result<teamcraft_crypto::content_key::ContentKey, CoreError> {
    self.group_or_error(conversation)?;
    let key = self
      .groups
      .get(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?
      .epoch_content_key(&self.provider)?;
    let ring = self.account.key_bag.ring_mut(convert::conversation(conversation));
    ring.insert(key.duplicate())?;
    ring.set_current(key.id())?;
    self.persist_keys()?;
    // A device that joined by external commit has the current key now (#178).
    crate::client::member_device::end_current_key_wait(&self.store, conversation)?;
    self.drop_current_key_shares(conversation)?;
    // A new device of the user won't join from group information older than this (e2ee.md §4.6).
    let epoch = self.group_or_error(conversation)?.epoch();
    self.note_key_epochs(conversation, &[key.id()], epoch)?;
    if epoch == self.group_or_error(conversation)?.joined_epoch() {
      // Joined by external commit: this is the group's key at the join (e2ee.md §4.15).
      self.note_current_at_join(conversation, key.id())?;
    }
    self.update_account_data(|data, _| data.note_group_epoch(conversation, epoch))?;
    Ok(key)
  }

  /// Sends content keys to the group as an MLS application message.
  /// With `maybe_recipient`, sealed to that member device only.
  pub(crate) async fn send_bundle(
    &mut self,
    conversation: ConversationId,
    bundle: &ContentKeyBundle,
    maybe_recipient: Option<&VerifiedDevice>,
  ) -> Result<(), CoreError> {
    self
      .send_bundle_while_due(conversation, bundle, maybe_recipient, None)
      .await
      .map(|_| ())
  }

  /// [`Self::send_bundle`]; with `maybe_guard`, the share is checked again before every try, after
  /// the group caught up with another member's commits: `Ok(false)` once it is no longer due, and
  /// nothing went out (#403, #400).
  async fn send_bundle_while_due(
    &mut self,
    conversation: ConversationId,
    bundle: &ContentKeyBundle,
    maybe_recipient: Option<&VerifiedDevice>,
    maybe_guard: Option<&ShareGuard>,
  ) -> Result<bool, CoreError> {
    let attempts = self.settings.max_commit_attempts.max(1);
    for _ in 0..attempts {
      self.resolve_pending_commit(conversation).await?;
      if let Some(guard) = maybe_guard
        && !self.is_share_still_due(conversation, guard)?
      {
        return Ok(false);
      }
      let group = self
        .groups
        .get_mut(&conversation)
        .ok_or(CoreError::NoGroup(conversation))?;
      let payload = match maybe_recipient {
        Some(recipient) => {
          group.send_sealed_content_keys(&self.provider, &self.account.device, recipient, bundle)?
        },
        None => group.send_content_keys(&self.provider, &self.account.device, bundle)?,
      };
      let request = PostMlsMessageRequest {
        device_id: self.account.device_id,
        epoch: group.epoch(),
        kind: MlsMessageKind::Application,
        payload: Base64Bytes::new(payload),
      };
      self.persist_group(conversation)?;
      match self.api.post_mls_message(conversation, &request).await {
        Ok(stored) => {
          self.advance_cursor(conversation, &stored)?;
          return Ok(true);
        },
        Err(error) if error.is_epoch_conflict() => self.sync_mls(conversation).await?,
        Err(error) => return Err(error.into()),
      }
    }
    Err(CoreError::GaveUp {
      attempts,
      reason: "content keys could not be sent in the current epoch".into(),
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  mod missed_keys {
    use teamcraft_crypto::content_key::ContentKeyRing;
    use teamcraft_crypto::secret::SymmetricKey;

    use super::*;

    #[test]
    fn a_bundle_sent_to_the_whole_group_gives_members_only_its_current_key() {
      // Issue #403: a full-history bundle of an earlier version reaches every member.
      let conversation = teamcraft_crypto::ids::ConversationId::new(5);
      let mut ring = ContentKeyRing::new(conversation);
      let old = ring.rotate(&mut OsRng).id();
      let current = ring.rotate(&mut OsRng).id();
      let bundle = ContentKeyBundle::full_history(&mut ring, &mut OsRng);
      let ids = |keys: Vec<ContentKey>| keys.iter().map(ContentKey::id).collect::<Vec<_>>();

      assert_eq!(ids(plain_bundle_keys(&bundle, false)), [current]);
      assert_eq!(
        ids(plain_bundle_keys(&bundle, true)),
        [old, current],
        "a device that just joined is the new member"
      );
      let without_current =
        ContentKeyBundle::without_current(conversation, vec![ContentKey::generate(&mut OsRng)]);
      assert!(plain_bundle_keys(&without_current, false).is_empty());
    }

    #[test]
    fn a_sealed_key_that_clashes_with_a_known_one_is_skipped_and_the_rest_added() {
      let conversation = teamcraft_crypto::ids::ConversationId::new(5);
      let mut ring = ContentKeyRing::new(conversation);
      let known = ring.rotate(&mut OsRng).duplicate();
      let clashing = ContentKey::from_parts(known.id(), SymmetricKey::generate(&mut OsRng));
      let fresh = ContentKey::generate(&mut OsRng);
      let fresh_id = fresh.id();
      let bundle = ContentKeyBundle::without_current(conversation, vec![clashing, fresh]);

      assert_eq!(add_sealed_keys(&mut ring, &bundle), 1);
      assert!(ring.get(fresh_id).is_some(), "the others still go in");
      assert_eq!(ring.len(), 2);
      assert_eq!(
        ring.current().map(ContentKey::id),
        Some(known.id()),
        "the current key stays"
      );
      // The known key keeps its material: a message under it still opens with the original.
      let mut original = ContentKeyRing::new(conversation);
      original.insert(known).unwrap();
      assert!(ring.insert(original.keys()[0].duplicate()).is_ok());
    }
  }
}
