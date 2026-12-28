//! Founding groups, and making, posting and merging this device's own commits.

use super::{ChangeSource, left_members};
use crate::api::ServerApi;
use crate::client::Client;
use crate::client::admin_joins::JoinCommit;
use crate::client::pending_post_key;
use crate::client::workspace::PendingChange;
use crate::client::workspace::SharedKeys;
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::ConversationEvent;
use crate::store::LocalStore;
use crate::store::Table;
use rand_core::OsRng;
use teamcraft_crypto::channel_anchor::ChannelAnchor;
use teamcraft_crypto::content_key::ContentKey;
use teamcraft_crypto::membership::HistoryShare;
use teamcraft_crypto::membership::MembershipAction;
use teamcraft_crypto::membership::MembershipChange;
use teamcraft_crypto::mls::CommitOutput;
use teamcraft_crypto::mls::ConversationGroup;
use teamcraft_crypto::mls::MembershipUpdate;
use teamcraft_proto::Base64Bytes;
use teamcraft_proto::ConversationId;
use teamcraft_proto::DeviceId;
use teamcraft_proto::Id;
use teamcraft_proto::MlsMessageResponse;
use teamcraft_proto::MlsWelcome;
use teamcraft_proto::PostMlsCommitRequest;
use teamcraft_proto::UserId;

/// This device's commit, merged: what it did and when the server stored it.
pub(in crate::client) struct OwnCommit {
  pub(super) update: MembershipUpdate,
  pub(super) at_ms: i64,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Founds the MLS group of a channel this device created, with a first content key, and with
  /// its signed anchor in the group context if there is one (e2ee.md §4.6.5).
  pub(in crate::client) fn found_group_anchored(
    &mut self,
    conversation: ConversationId,
    maybe_anchor: Option<&ChannelAnchor>,
  ) -> Result<(), CoreError> {
    self.found_group_from(conversation, None, maybe_anchor)
  }

  /// Founds a conversation's group with `maybe_key` as the first content key (without one, a new
  /// key is made unless the conversation has a current key already) and `maybe_anchor` in its
  /// context.
  pub(super) fn found_group_from(
    &mut self,
    conversation: ConversationId,
    maybe_key: Option<ContentKey>,
    maybe_anchor: Option<&ChannelAnchor>,
  ) -> Result<(), CoreError> {
    let group = match maybe_anchor {
      Some(anchor) => ConversationGroup::create_anchored(
        &self.provider,
        &self.account.device,
        &self.account.certificate,
        convert::conversation(conversation),
        anchor,
      )?,
      None => ConversationGroup::create(
        &self.provider,
        &self.account.device,
        &self.account.certificate,
        convert::conversation(conversation),
      )?,
    };
    self.hold_founded_group(conversation, group, maybe_key)
  }

  /// Keeps a group this device has just founded, with its first content key.
  pub(in crate::client) fn hold_founded_group(
    &mut self,
    conversation: ConversationId,
    group: ConversationGroup,
    maybe_key: Option<ContentKey>,
  ) -> Result<(), CoreError> {
    self.groups.insert(conversation, group);
    let ring = self.account.key_bag.ring_mut(convert::conversation(conversation));
    match maybe_key {
      Some(key) => {
        let key_id = key.id();
        ring.insert(key)?;
        ring.set_current(key_id)?;
      },
      None if ring.current().is_none() => {
        ring.rotate(&mut OsRng);
      },
      None => {},
    }
    let maybe_current = ring.current().map(ContentKey::id);
    self.persist_group(conversation)?;
    self.persist_keys()?;
    self.forget_key_history(conversation)?;
    match maybe_current {
      Some(current) => {
        self.note_key_epochs(conversation, &[current], 0)?;
        self.note_current_at_join(conversation, current)
      },
      None => Ok(()),
    }
  }

  /// Signs and commits a membership change; on an epoch conflict, catches up and tries again.
  pub(crate) async fn commit_change(
    &mut self,
    conversation: ConversationId,
    source: ChangeSource,
  ) -> Result<(), CoreError> {
    let _step = crate::timing::step("commit_change");
    let source = match source {
      // The history choice is settled before signing: every member rotates (or not) by it.
      ChangeSource::Own(MembershipAction::AddUser { user_id, history }) => {
        let history = self
          .effective_history(conversation, convert::user_from_crypto(user_id)?, history)
          .await?;
        ChangeSource::Own(MembershipAction::AddUser { user_id, history })
      },
      other => other,
    };
    let action = match &source {
      ChangeSource::Own(action) => *action,
      ChangeSource::Delegated(signed) => *signed.unverified().action(),
    };
    if let (ChangeSource::Delegated(_), MembershipAction::RemoveUser { user_id }) = (&source, action)
      && user_id == convert::user(self.account.user_id)
    {
      // MLS doesn't let a member commit its own removal: the other members commit it, and the
      // server's membership removal ends the group here.
      return Ok(());
    }
    if let ChangeSource::Delegated(signed) = &source
      && self.is_seen_as_guest(conversation).await?
      && !self.may_commit_as_guest(conversation, signed, action)?
    {
      // The members refuse a guest's commit that changes anybody else (e2ee.md §4.6, "What a
      // guest may commit"): committing it here would split the group. They commit it.
      tracing::info!(conversation_id = %conversation, "left a signed change to the members: this user is a guest");
      return Ok(());
    }
    if let MembershipAction::AddUser { user_id, history } = action
      && history
        != self
          .effective_history(conversation, convert::user_from_crypto(user_id)?, history)
          .await?
    {
      // Somebody signed full history for a guest (e2ee.md §4.3), or for a reset person in a direct
      // conversation (§6.7.4); that isn't shared.
      tracing::warn!(conversation_id = %conversation, "refused to add somebody with full history who gets none");
      return Ok(());
    }
    if let (ChangeSource::Delegated(signed), MembershipAction::AddUser { user_id, history }) =
      (&source, action)
      && signed.signer_user() == user_id
      && history != HistoryShare::FromJoin
      && !self.joins_with_full_history(conversation)?
    {
      // Somebody added themselves and signed the past for themselves: only a member who chooses
      // to share it adds somebody with full history (e2ee.md §4.7).
      tracing::warn!(conversation_id = %conversation, "refused a self-add with full history");
      return Ok(());
    }
    // An admin's self-join to a private channel: announced once this device committed it.
    let maybe_self_joiner = match (&source, action) {
      (ChangeSource::Delegated(signed), MembershipAction::AddUser { user_id, .. })
        if signed.signer_user() == user_id =>
      {
        Some(convert::user_from_crypto(user_id)?)
      },
      _ => None,
    };
    let attempts = self.settings.max_commit_attempts.max(1);
    for _ in 0..attempts {
      if !self.has_group(conversation)? {
        return Err(CoreError::NoGroup(conversation));
      }
      self.resolve_pending_commit(conversation).await?;
      let members = self.api.list_members(conversation).await?;
      let mut users: Vec<UserId> = members.members.iter().map(|member| member.user.id).collect();
      users.push(convert::user_from_crypto(action.target_user())?);
      if let ChangeSource::Delegated(signed) = &source {
        users.push(convert::user_from_crypto(signed.signer_user())?);
      }
      let directory = self.trusted_directory(users).await?;
      let with_old_devices = match action {
        MembershipAction::RemoveUser { .. } => self.people_with_old_devices(conversation)?,
        _ => Vec::new(),
      };

      let (key_packages, recipients) = match action {
        MembershipAction::AddUser { user_id, .. } => {
          self
            .claim_new_devices(conversation, convert::user_from_crypto(user_id)?, &directory)
            .await?
        },
        MembershipAction::RemoveUser { .. } | MembershipAction::RemoveDevice { .. } => {
          (Vec::new(), Vec::new())
        },
      };
      if matches!(action, MembershipAction::AddUser { .. }) && key_packages.is_empty() {
        // Every device is in the group already (or the user has none yet).
        return Ok(());
      }
      let signed = match &source {
        ChangeSource::Own(action) => {
          let epoch = self.group_or_error(conversation)?.epoch();
          MembershipChange::new(convert::conversation(conversation), epoch, *action, &mut OsRng)
            .sign(&self.account.device, self.account.certificate.clone())?
        },
        ChangeSource::Delegated(signed) => (**signed).clone(),
      };
      // This device's own decision to commit; the members check the commit at the server's time.
      // With the channel roles it has just read, as they will judge it.
      self.refresh_channel_roles_for_commit(conversation).await;
      let me = self.account.user_id;
      self.refresh_meeting_admitters_for_commit(conversation, me).await;
      let authority = self.group_authority(conversation, self.server_now_ms())?;
      let group = self
        .groups
        .get_mut(&conversation)
        .ok_or(CoreError::NoGroup(conversation))?;
      let output = match group.commit_membership_change(
        &self.provider,
        &self.account.device,
        &signed,
        &key_packages,
        &directory,
        &authority,
      ) {
        Ok(output) => output,
        // The user is already gone from the group, or another member committed this change.
        Err(
          teamcraft_crypto::mls::MlsError::ChangeDoesNotMatchCommit
          | teamcraft_crypto::mls::MlsError::ReplayedChange(_),
        ) => {
          return Ok(());
        },
        // Another commit about the user came first; the signer has to decide again.
        Err(error @ teamcraft_crypto::mls::MlsError::StaleChange { .. }) => {
          tracing::warn!(conversation_id = %conversation, %error, "dropped a stale membership change");
          return Ok(());
        },
        Err(error) => return Err(error.into()),
      };
      let epoch = group.epoch();
      let is_founding_commit = epoch == 0;
      if matches!(action, MembershipAction::AddUser { .. }) {
        // Before posting: the line about an admin who joined names who let them in, also when the
        // answer is lost and the commit is merged from the queue (`merge_own_commit`).
        self.note_pending_signer(
          conversation,
          epoch,
          convert::user_from_crypto(signed.signer_user())?,
        )?;
      }
      if let Some(own) = self.post_commit(conversation, output, &recipients).await? {
        self.remember_member_keys(conversation, &directory, own.at_ms)?;
        if let Some(share) = self.after_own_commit(conversation, &own.update, own.at_ms)? {
          self.share_history_or_queue(conversation, share).await?;
        }
        self
          .note_old_devices_gone(conversation, &with_old_devices)
          .await?;
        // After the keys went out, so the admin reads it too. For older versions only: this one
        // shows the line it derived from the commit (issue #811).
        if let Some(user) = maybe_self_joiner {
          self.announce_admin_join(conversation, user).await?;
        }
        return Ok(());
      }
      if is_founding_commit {
        // Another founding won the epoch, says the server (a DM opened on both sides at once).
        // The winner's welcome replaces this group once it checks out (`join_from_welcome`);
        // nothing is dropped on the server's word alone (e2ee.md §4.6).
        return self.sync_welcomes().await;
      }
      self.sync_mls(conversation).await?;
    }
    Err(CoreError::GaveUp {
      attempts,
      reason: "other commits kept winning the epoch".into(),
    })
  }

  /// Posts a staged commit and merges it once the server took it. `Ok(None)` if another commit won
  /// the epoch (the commit is discarded). If the outcome is unknown (the answer was lost), the
  /// commit stays pending and is merged when it shows up in the group's queue
  /// ([`Self::sync_mls`]), so the device never falls an epoch behind its own commit (e2ee.md §4.6).
  pub(in crate::client) async fn post_commit(
    &mut self,
    conversation: ConversationId,
    output: CommitOutput,
    recipients: &[DeviceId],
  ) -> Result<Option<OwnCommit>, CoreError> {
    let _step = crate::timing::step("post_commit");
    let epoch = self.group_or_error(conversation)?.epoch();
    let welcomes = match &output.maybe_welcome {
      Some(welcome) => recipients
        .iter()
        .map(|device| MlsWelcome {
          device_id: *device,
          welcome: Base64Bytes::new(welcome.clone()),
        })
        .collect(),
      None => Vec::new(),
    };
    let is_rewind = self.is_strict_rewind(conversation);
    let maybe_replaces = match is_rewind {
      true => self.strict_rewind_replaces(conversation)?,
      false => None,
    };
    let request = PostMlsCommitRequest {
      maybe_strict: self.take_strict_hint(conversation),
      maybe_replaces,
      device_id: self.account.device_id,
      epoch,
      commit: Base64Bytes::new(output.commit),
      welcomes,
      // A very large group's information is left out rather than making the commit too large.
      maybe_group_info: output
        .maybe_group_info
        .filter(|info| info.len() <= self.settings.max_group_info_bytes)
        .map(Base64Bytes::new),
    };
    if !is_rewind && self.is_strict_stopped(conversation)? {
      // Stopped at a refused commit: the group is at the last good epoch, and only an admin's
      // continuation goes out from here (e2ee.md §4.6.2, D4). Keys don't rotate, removals wait.
      self.discard_pending_commit(conversation)?;
      return Err(CoreError::StrictStopped(conversation));
    }
    // Kept before sending, so a restart mid-request still finds the commit.
    self.persist_group(conversation)?;
    records::put_json(
      &self.store,
      Table::AppliedChanges,
      &pending_post_key(conversation),
      &request,
    )?;
    let posted = if is_rewind {
      self.api.rewind_mls(conversation, &request).await
    } else {
      self.api.post_mls_commit(conversation, &request).await
    };
    match posted {
      Ok(response) => {
        let update = self.merge_own_commit(conversation, &response.commit)?;
        let maybe_hinted = request.maybe_strict.as_ref().map(|hint| hint.version);
        self.note_known_strict_roles(conversation, maybe_hinted)?;
        Ok(Some(OwnCommit {
          update,
          at_ms: response.commit.id.snowflake().unix_millis(),
        }))
      },
      Err(error) if error.is_epoch_conflict() => {
        self.discard_pending_commit(conversation)?;
        Ok(None)
      },
      Err(error) if error.is_transient() => {
        tracing::warn!(conversation_id = %conversation, %error, "commit outcome unknown; kept until the group's queue shows it");
        Err(error.into())
      },
      Err(error) => {
        // A definite refusal: the server didn't store it.
        self.discard_pending_commit(conversation)?;
        Err(error.into())
      },
    }
  }

  /// Settles a commit whose answer was lost before this device commits again: merged if the queue
  /// shows it, discarded if another commit won, sent again if the server never got it.
  pub(in crate::client) async fn resolve_pending_commit(
    &mut self,
    conversation: ConversationId,
  ) -> Result<(), CoreError> {
    let _step = crate::timing::step("resolve_pending_commit");
    if !self.has_pending_commit(conversation)? {
      return Ok(());
    }
    self.sync_mls(conversation).await?;
    if self.has_pending_commit(conversation)? {
      return Err(CoreError::CommitPending(conversation));
    }
    Ok(())
  }

  /// Sends the pending commit again, exactly as before. Merged if the server takes it; on an epoch
  /// conflict it stays pending, and the queue tells whether it was this commit or another.
  pub(super) async fn post_pending_again(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
    let Some(request) = records::get_json::<PostMlsCommitRequest>(
      &self.store,
      Table::AppliedChanges,
      &pending_post_key(conversation),
    )?
    else {
      // Nothing to send it with: drop it, the queue decides.
      return self.discard_pending_commit(conversation);
    };
    match self.api.post_mls_commit(conversation, &request).await {
      Ok(response) => {
        let with_old_devices = self.people_with_old_devices(conversation)?;
        let update = self.merge_own_commit(conversation, &response.commit)?;
        let directory = self.member_directory(conversation).await?;
        let at_ms = response.commit.id.snowflake().unix_millis();
        self.remember_member_keys(conversation, &directory, at_ms)?;
        if update.maybe_properties_change.is_some() {
          self.note_anchor_inside(conversation, &directory)?;
        }
        if let Some(share) = self.after_own_commit(conversation, &update, at_ms)? {
          self.queue_pending(PendingChange::ShareHistory {
            conversation_id: conversation,
            share,
          })?;
        }
        let maybe_hinted = request.maybe_strict.as_ref().map(|hint| hint.version);
        self.note_known_strict_roles(conversation, maybe_hinted)?;
        self.note_old_devices_gone(conversation, &with_old_devices).await
      },
      Err(error) if error.is_epoch_conflict() => Ok(()),
      Err(error) if error.is_transient() => Err(error.into()),
      Err(error) => {
        self.discard_pending_commit(conversation)?;
        Err(error.into())
      },
    }
  }

  /// Merges this device's pending commit, which the server stored as `entry`.
  pub(super) fn merge_own_commit(
    &mut self,
    conversation: ConversationId,
    entry: &MlsMessageResponse,
  ) -> Result<MembershipUpdate, CoreError> {
    let group = self
      .groups
      .get_mut(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?;
    let before = group.members()?;
    // The epoch the commit was made in, as this device knows it (not the server's word).
    let epoch = group.epoch();
    let update = group.confirm_commit(&self.provider)?;
    let after = group.members()?;
    // The merged state, what it noted and the cursor past the commit go to the store together
    // (issue #160).
    self.atomically(|client| {
      client.note_member_changes(conversation, &before, &update)?;
      // This device's own additions and removals count for the calendar writers it judges too.
      client.note_space_member_diff(conversation, &before, &after)?;
      if update.maybe_change.is_none() && update.maybe_rejoined.is_none() {
        // This device's own addition of further devices of members: they wait for a current key
        // like any (#178); this device takes its turn with the others.
        for added in after.iter().filter(|member| !before.contains(member)) {
          client.queue_current_key_share(conversation, *added)?;
        }
      }
      // This device's own commit is as verified as one it receives (issue #811).
      let maybe_signer = client.take_pending_signer(conversation, epoch)?;
      client.note_admin_joins(
        conversation,
        &JoinCommit {
          id: entry.id,
          before: &before,
          after: &after,
          maybe_signer,
        },
      )?;
      client.persist_group(conversation)?;
      client
        .store
        .delete(Table::AppliedChanges, &pending_post_key(conversation))?;
      if let Some(device) = update.maybe_rejoined {
        client.note_device_readded(conversation, device, entry.id.snowflake().unix_millis())?;
      }
      client.advance_cursor(conversation, entry)
    })?;
    Ok(update)
  }

  pub(super) fn discard_pending_commit(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
    let group = self
      .groups
      .get_mut(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?;
    group.discard_commit(&self.provider)?;
    self.persist_group(conversation)?;
    self
      .store
      .delete(Table::AppliedChanges, &pending_post_key(conversation))?;
    self.store.delete(
      Table::AppliedChanges,
      &crate::client::admin_joins::pending_signer_key(conversation),
    )?;
    Ok(())
  }

  pub(in crate::client) fn has_pending_commit(
    &mut self,
    conversation: ConversationId,
  ) -> Result<bool, CoreError> {
    Ok(
      self
        .group(conversation)?
        .is_some_and(|group| group.has_pending_commit()),
    )
  }

  /// The local consequences of this device's merged commit, which the server stored at `at_ms`.
  /// Returns the content keys the new member still needs.
  pub(super) fn after_own_commit(
    &mut self,
    conversation: ConversationId,
    update: &MembershipUpdate,
    at_ms: i64,
  ) -> Result<Option<SharedKeys>, CoreError> {
    self.note_removed_senders(conversation, &left_members(update), at_ms)?;
    self.note_meeting_membership(conversation, update)?;
    if let Some(MembershipAction::AddUser { user_id, .. }) =
      update.maybe_change.as_ref().map(MembershipChange::action)
    {
      // Also an admin's signed addition this device committed.
      self.cancel_removal_on_add(conversation, convert::user_from_crypto(*user_id)?)?;
    }
    match update.maybe_change.as_ref().map(MembershipChange::action) {
      Some(MembershipAction::AddUser {
        history: HistoryShare::Full,
        user_id,
      }) => Ok(Some(SharedKeys::HistoryFor {
        user_id: convert::user_from_crypto(*user_id)?,
        added_epoch: self.group_or_error(conversation)?.epoch(),
      })),
      Some(MembershipAction::AddUser {
        history: HistoryShare::FromJoin,
        user_id,
      }) => {
        self.rotate_to_epoch_key(conversation)?;
        let user = convert::user_from_crypto(*user_id)?;
        // The import device seals the import's keys to a guest its import grant names, whose
        // addition it committed (e2ee.md §4.10, "Guests in imported conversations").
        if self.is_import_granted(conversation, user)? {
          return Ok(Some(SharedKeys::ImportHistoryFor {
            user_id: user,
            added_epoch: self.group_or_error(conversation)?.epoch(),
          }));
        }
        Ok(Some(SharedKeys::CurrentKey))
      },
      // Every remaining member derives the new key from the removal commit (e2ee.md §4.2).
      Some(MembershipAction::RemoveUser { .. } | MembershipAction::RemoveDevice { .. }) => {
        self.rotate_to_epoch_key(conversation)?;
        self.note_group_leftovers(conversation)?;
        Ok(None)
      },
      // Everybody switches to the new epoch's key, which the device added back derives from its
      // welcome. The keys of the epochs it missed are sealed to it (e2ee.md §4.6).
      None => match update.maybe_rejoined {
        Some(device) => {
          self.rotate_to_epoch_key(conversation)?;
          Ok(Some(SharedKeys::MissedKeys {
            user_id: convert::user_from_crypto(device.user_id)?,
            device_id: convert::device_from_crypto(device.device_id)?,
          }))
        },
        // Further devices of members: the user's key bag carries the history.
        None => Ok(None),
      },
    }
  }

  /// Tells members on older versions that a workspace admin joined a private channel by themselves
  /// (admin.md §2.4); this version shows the line it derives from the commit instead and keeps the
  /// message hidden (issue #811). A self-join to a public channel is an ordinary join and says
  /// nothing here.
  async fn announce_admin_join(
    &mut self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<(), CoreError> {
    let maybe_response: Option<teamcraft_proto::ConversationResponse> =
      records::get_json(&self.store, Table::Conversations, &conversation.to_string())?;
    // Where the line is shown: a private channel. The import account's self-join to a DM or notes
    // (e2ee.md §4.10) tells nothing.
    if !crate::client::admin_joins::is_told_in(maybe_response.as_ref()) || !self.workspace()?.is_admin(user) {
      return Ok(());
    }
    self
      .announce(
        conversation,
        ConversationEvent::AdminJoined {
          user,
          is_approved: false,
        },
      )
      .await
  }
}
