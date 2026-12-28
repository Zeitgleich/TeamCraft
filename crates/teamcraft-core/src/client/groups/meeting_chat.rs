//! Meeting chats: setting one up, its members and removals.

use super::dm_setup::dm_setup_key;
use super::{ChangeSource, conversation_members};
use crate::api::ServerApi;
use crate::client::Client;
use crate::client::meeting_records::meeting_of_chat_key;
use crate::client::member_device::GroupInfoOutcome;
use crate::client::member_device::MemberDeviceJoin;
use crate::convert;
use crate::error::CoreError;
use crate::meeting_invitees::InviteeList;
use crate::mls_storage::adopt_mls_entries;
use crate::records;
use crate::store::LocalStore;
use crate::store::Table;
use openmls_rust_crypto::OpenMlsRustCrypto;
use teamcraft_crypto::membership::HistoryShare;
use teamcraft_crypto::membership::MembershipAction;
use teamcraft_crypto::mls::ConversationGroup;
use teamcraft_crypto::mls::MlsError;
use teamcraft_proto::Base64Bytes;
use teamcraft_proto::ConversationId;
use teamcraft_proto::ConversationKind;
use teamcraft_proto::Id;
use teamcraft_proto::MeetingId;
use teamcraft_proto::MlsMessageResponse;
use teamcraft_proto::PostMlsCommitRequest;
use teamcraft_proto::UserId;

/// Key prefix of the notes in [`Table::SyncState`] that the server holds a meeting chat's group
/// information (#494).
const GROUP_INFO_PUBLISHED_PREFIX: &str = "group-info-published/";
/// Key prefix of the lists of users taken off a meeting's invitees whom this device still has to
/// remove from the chat's group, in [`Table::SyncState`].
pub(super) const MEETING_REMOVALS_PREFIX: &str = "meeting-removals/";

/// Where this device notes a DM setup it hasn't finished.
fn meeting_removals_key(conversation: ConversationId) -> String {
  format!("{MEETING_REMOVALS_PREFIX}{conversation}")
}

pub(in crate::client) fn group_info_published_key(conversation: ConversationId) -> String {
  format!("{GROUP_INFO_PUBLISHED_PREFIX}{conversation}")
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Sets up the encryption group of a meeting chat this device just scheduled or started (the
  /// server creates the chat with the meeting, without a group; e2ee.md §4.6, "Meeting chats"):
  /// founded like a group DM's with the users the organizer invited, from the organizer's own
  /// request and never the server's member list, and finished later if cut short. The group's
  /// information is published right away, so the organizer's other devices join it even while
  /// it holds nobody else. A group the server already has (information published, or epochs
  /// past 0) is joined, never founded again. `Ok(true)` once everybody invited is in.
  pub async fn set_up_meeting_chat(
    &mut self,
    id: ConversationId,
    invitees: &[UserId],
  ) -> Result<bool, CoreError> {
    let chosen = InviteeList::Chosen {
      added: invitees.to_vec(),
      kept: Vec::new(),
    };
    self.set_up_meeting_chat_from(id, None, &chosen).await
  }

  /// [`Self::set_up_meeting_chat`] for the meeting `maybe_meeting` (the app's, from the meeting it
  /// scheduled or joins; without it, the one the server names for the chat), which a founding
  /// signs into the group's anchor once anchoring is on (D10, #1747), with the invitees as `list`
  /// names them: the organizer's own choice, or the server's attendees (a host's Join), of which
  /// only users the organizer's newest signed list names are added (#1726, e2ee.md §4.6.5,
  /// "Meetings (D10)"); anybody else knocks at the lobby.
  pub async fn set_up_meeting_chat_from(
    &mut self,
    id: ConversationId,
    maybe_meeting: Option<MeetingId>,
    list: &InviteeList,
  ) -> Result<bool, CoreError> {
    // A members group is never a meeting's chat, also not a space-wide meeting's (docs/calendar.md
    // §6.5): the server can't make this device found or manage one as a meeting's. Unknown while
    // offline: the setup is noted below and the chat's kind checked again before anything is made.
    if self.is_calendar_group_chat(id).await.unwrap_or(false) {
      return Ok(true);
    }
    if let Some(meeting) = maybe_meeting {
      self.note_meeting_of_chat(id, meeting)?;
    }
    let admitted = self.meeting_invitees_to_add(id, list).await?;
    self.set_up_meeting_chat_with(id, &admitted).await
  }

  /// Whether `id` is an encryption group of calendars (as this device knows it, else as the server
  /// says: the server can only make this device leave a chat alone).
  async fn is_calendar_group_chat(&mut self, id: ConversationId) -> Result<bool, CoreError> {
    let maybe_kind = self
      .cached_conversations()?
      .get(&id)
      .map(|known| known.kind.clone());
    let kind = match maybe_kind {
      Some(kind) => kind,
      None => self.api.conversation(id).await?.kind,
    };
    Ok(kind.is_members_group())
  }

  /// Notes the meeting the app named for a meeting chat, for its founding.
  pub(in crate::client) fn note_meeting_of_chat(
    &self,
    id: ConversationId,
    meeting: MeetingId,
  ) -> Result<(), CoreError> {
    records::put_json(&self.store, Table::SyncState, &meeting_of_chat_key(id), &meeting)
  }

  /// The meeting a meeting chat's founding names: the app's, else the server's for the chat.
  async fn meeting_of_chat(&mut self, id: ConversationId) -> Result<Option<MeetingId>, CoreError> {
    let maybe_noted = self.noted_meeting_of_chat(id)?;
    if maybe_noted.is_some() {
      return Ok(maybe_noted);
    }
    Ok(self.api.conversation(id).await?.maybe_meeting_id)
  }

  /// Founds a meeting chat's group (only the organizer's devices get here): anchored with the
  /// meeting once the instance's minimum client version reaches the anchoring release, like a
  /// channel (D2, D10), and pinned at once; unanchored before, or without a meeting to name.
  pub(super) async fn found_meeting_group(&mut self, id: ConversationId) -> Result<(), CoreError> {
    let maybe_anchor = match self.meeting_of_chat(id).await? {
      Some(meeting) => match Box::pin(self.prepare_anchored_founding()).await? {
        Some(version) => Some(self.sign_meeting_founding(id, meeting, version)?),
        None => None,
      },
      None => {
        tracing::warn!(conversation_id = %id, "no meeting named for the meeting chat; founded without an anchor");
        None
      },
    };
    self.found_dm_group_anchored(id, maybe_anchor.as_ref())?;
    if maybe_anchor.is_some() {
      Box::pin(self.pin_own_founding(id)).await;
    }
    Ok(())
  }

  /// [`Self::set_up_meeting_chat`] once the invitees are decided.
  pub(in crate::client) async fn set_up_meeting_chat_with(
    &mut self,
    id: ConversationId,
    invitees: &[UserId],
  ) -> Result<bool, CoreError> {
    let had_setup = self.dm_setup(id)?.is_some();
    let me = self.user_id();
    let others = conversation_members(invitees, me);
    // Nothing to do, and no request to make, when this device is in a group that holds everybody.
    if !had_setup && self.has_group(id)? && self.group_holds(id, &others)? {
      return Ok(true);
    }
    // Noted before anything can fail: a setup cut short here (no network, the app closed) is
    // finished on a later sync (`repair_dm_setups`).
    self.note_participants_setup(id, &others, true)?;
    let conversation = self.api.conversation(id).await?;
    if conversation.kind != ConversationKind::Meeting {
      self.store.delete(Table::SyncState, &dm_setup_key(id))?;
      return Err(CoreError::NotAMeetingChat(id));
    }
    self.pin_if_direct(&conversation)?;
    self.keep_conversation_record(&conversation)?;
    if !self.has_group(id)? && !had_setup && self.server_has_group_info(id).await? {
      // Founded already (by this user's other device): this device joins it, never founds.
      self.store.delete(Table::SyncState, &dm_setup_key(id))?;
      if matches!(
        self.join_as_member_device(id).await?,
        MemberDeviceJoin::Unjoinable | MemberDeviceJoin::NotAMember
      ) {
        // The information on the server can't be joined, or this user has no other device that
        // could be in that group (a member planted it, or it is not the organizer's group): the
        // organizer founds the group anew and replaces it.
        self.note_participants_setup(id, &others, true)?;
        return self.found_again_replacing(id, &others).await;
      }
      return self.has_group(id);
    }
    let is_complete = self.finish_dm_setup(id, &others).await?;
    if self.has_group(id)? && self.publish_group_info_if_missing(id).await? == GroupInfoOutcome::Superseded {
      // Two devices of the organizer founded it at once and the other one was first: this one
      // joins that group, then adds whoever is still missing; if that group can't be joined, the
      // organizer founds anew and replaces it.
      return match Box::pin(self.rejoin_superseded_group(id)).await? {
        MemberDeviceJoin::Unjoinable | MemberDeviceJoin::NotAMember => {
          self.found_again_replacing(id, &others).await
        },
        MemberDeviceJoin::Joined => self.finish_dm_setup(id, &others).await,
        // Still in its own group, which isn't the server's: adding to it would fork the two.
        MemberDeviceJoin::Waiting => self.complete_dm_setup(id, &others),
      };
    }
    Ok(is_complete)
  }

  /// The group information at epoch 0 can't be joined: founds this device's group (the organizer's
  /// own request is the only thing that gets here) and publishes its information over it, which
  /// the server allows the organizer while the group is in epoch 0.
  async fn found_again_replacing(
    &mut self,
    id: ConversationId,
    others: &[UserId],
  ) -> Result<bool, CoreError> {
    tracing::warn!(conversation_id = %id, "the meeting chat's group information can't be joined; founding the group anew");
    let is_complete = self.finish_dm_setup(id, others).await?;
    if self.has_group(id)? && self.mls_epoch(id)? == Some(0) {
      self.publish_group_info(id, true).await?;
    }
    Ok(is_complete)
  }

  /// The organizer changed who is invited to a meeting (`PATCH /meetings/{id}`): `invitees` is the
  /// whole invitee list as the organizer just saved it, `removed` the users taken off it. Signed by
  /// this device: the users missing from the encryption group are added (or wait for their first
  /// device), the removed ones are removed, with a commit that rotates the key so they read nothing
  /// new. Never from the server's member list; guests the host admitted stay (e2ee.md §4.6,
  /// "Meeting chats"). `Ok(true)` once everybody invited is in.
  pub async fn update_meeting_chat_members(
    &mut self,
    id: ConversationId,
    invitees: &[UserId],
    removed: &[UserId],
  ) -> Result<bool, CoreError> {
    let chosen = InviteeList::Chosen {
      added: invitees.to_vec(),
      kept: Vec::new(),
    };
    self
      .update_meeting_chat_members_from(id, None, &chosen, removed)
      .await
  }

  /// [`Self::update_meeting_chat_members`] with the invitees as `list` names them: users carried
  /// over from the server's list (an edit sends the whole list, an edit finished after a restart
  /// has only the server's) are added only where the organizer's newest signed list names them.
  /// Removals need no signature: the server's word can only take people out.
  pub async fn update_meeting_chat_members_from(
    &mut self,
    id: ConversationId,
    maybe_meeting: Option<MeetingId>,
    list: &InviteeList,
    removed: &[UserId],
  ) -> Result<bool, CoreError> {
    // As in `set_up_meeting_chat_from`.
    if self.is_calendar_group_chat(id).await.unwrap_or(false) {
      return Ok(true);
    }
    if let Some(meeting) = maybe_meeting {
      self.note_meeting_of_chat(id, meeting)?;
    }
    let admitted = self.meeting_invitees_to_add(id, list).await?;
    let invitees = admitted.as_slice();
    let is_complete = Box::pin(self.set_up_meeting_chat_with(id, invitees)).await?;
    let me = self.user_id();
    let removed = self.removals_beside_space(id, removed)?;
    // Noted before anything can fail: the removal is finished later (`repair_dm_setups`), also
    // when this commit is lost or the app is closed. Somebody invited again isn't removed.
    let mut pending = self.pending_meeting_removals(id)?;
    pending.retain(|user| !invitees.contains(user));
    for user in removed {
      if user != me && !invitees.contains(&user) && !pending.contains(&user) {
        pending.push(user);
      }
    }
    self.save_meeting_removals(id, &pending)?;
    self.apply_meeting_removals(id).await?;
    Ok(is_complete)
  }

  /// The users taken off a meeting's names who leave its group: in a space-wide meeting's chat not
  /// those the space still invites (docs/calendar.md §6.5).
  fn removals_beside_space(
    &mut self,
    id: ConversationId,
    removed: &[UserId],
  ) -> Result<Vec<UserId>, CoreError> {
    #[cfg(feature = "ui")]
    if let Some(space) = crate::client::calendar_meetings::space_of_meeting_chat(&self.store, id)? {
      let mut leaving = Vec::new();
      for user in removed {
        if !self.space_member_in_chat(space, *user)? {
          leaving.push(*user);
        }
      }
      return Ok(leaving);
    }
    // Without the calendar no meetings are held, so no chat is known as a space-wide meeting's.
    #[cfg(not(feature = "ui"))]
    let _ = id;
    Ok(removed.to_vec())
  }

  /// Whether the meetings this device holds name `id` as a space-wide meeting's chat.
  pub(super) fn is_space_meeting_chat(&self, id: ConversationId) -> Result<bool, CoreError> {
    #[cfg(feature = "ui")]
    return Ok(crate::client::calendar_meetings::space_of_meeting_chat(&self.store, id)?.is_some());
    #[cfg(not(feature = "ui"))]
    {
      let _ = id;
      Ok(false)
    }
  }

  /// Whether the meetings this device holds name `id` as the chat of a space-wide meeting still to
  /// come (docs/calendar.md §6.5).
  pub(in crate::client) fn is_upcoming_space_meeting_chat(
    &self,
    id: ConversationId,
  ) -> Result<bool, CoreError> {
    #[cfg(feature = "ui")]
    return crate::client::calendar_meetings::is_upcoming_space_meeting_chat(&self.store, id, self.now_ms());
    #[cfg(not(feature = "ui"))]
    {
      let _ = id;
      Ok(false)
    }
  }

  /// Removes the users the organizer took off a meeting's invitee list from the encryption group,
  /// one signed commit each, and forgets each once it is out. Without a group on this device
  /// nothing happens now (the record waits). Admitted guests and members are not on the list.
  pub(in crate::client) async fn apply_meeting_removals(
    &mut self,
    id: ConversationId,
  ) -> Result<(), CoreError> {
    let pending = self.pending_meeting_removals(id)?;
    if pending.is_empty() || !self.has_group(id)? {
      return Ok(());
    }
    let mut remaining = Vec::new();
    let mut maybe_error = None;
    for user in pending {
      if !self.group_users(id)?.contains(&user) {
        continue;
      }
      let removed = self
        .commit_change(
          id,
          ChangeSource::Own(MembershipAction::RemoveUser {
            user_id: convert::user(user),
          }),
        )
        .await;
      match removed {
        Ok(()) if !self.group_users(id)?.contains(&user) => {},
        Ok(()) => remaining.push(user),
        Err(error) => {
          remaining.push(user);
          maybe_error.get_or_insert(error);
        },
      }
    }
    self.save_meeting_removals(id, &remaining)?;
    maybe_error.map_or(Ok(()), Err)
  }

  pub(in crate::client) fn pending_meeting_removals(
    &self,
    id: ConversationId,
  ) -> Result<Vec<UserId>, CoreError> {
    Ok(records::get_json(&self.store, Table::SyncState, &meeting_removals_key(id))?.unwrap_or_default())
  }

  pub(in crate::client) fn save_meeting_removals(
    &self,
    id: ConversationId,
    users: &[UserId],
  ) -> Result<(), CoreError> {
    if users.is_empty() {
      return Ok(self.store.delete(Table::SyncState, &meeting_removals_key(id))?);
    }
    records::put_json(&self.store, Table::SyncState, &meeting_removals_key(id), &users)
  }

  /// This device founded a meeting chat's group alone while another device's group holds epoch 0
  /// on the server: gives its own up and joins the server's by external commit, so the organizer's
  /// devices never run two groups (e2ee.md §4.6, "Meeting chats").
  ///
  /// The founded group stays until the server accepted the join: the join runs on a provider of
  /// its own, and the server's word that the epoch moved on is no proof of anything. The proof is
  /// the group information: it opens, every leaf verifies and the group's first member is this
  /// user (only this user's devices found this user's meeting chats, which this device knows from
  /// having founded one). Otherwise, or without a link's key bag to judge old information by, this
  /// device asks to be added and keeps its group. Tried at most every `rejoin_retry`.
  pub(in crate::client) async fn rejoin_superseded_group(
    &mut self,
    id: ConversationId,
  ) -> Result<MemberDeviceJoin, CoreError> {
    if self.is_member_join_too_soon(id) {
      return Ok(MemberDeviceJoin::Waiting);
    }
    self.member_join_attempts.insert(id, self.now_ms());
    tracing::info!(conversation_id = %id, "another device may have founded the meeting chat's group first");
    let me = self.user_id();
    let members = self.api.list_members(id).await?;
    let directory = self
      .trusted_directory(members.members.iter().map(|member| member.user.id).chain([me]))
      .await?;
    if !self.has_other_devices(&directory)? {
      self.member_join_attempts.remove(&id);
      return Ok(MemberDeviceJoin::NotAMember);
    }
    let maybe_info = if self.has_key_bag_from_link()? {
      match self.api.mls_group_info(id).await {
        Ok(info) => Some(info),
        Err(error) if error.is_not_found() => None,
        Err(error) => return Err(error.into()),
      }
    } else {
      None
    };
    let Some(info) = maybe_info else {
      self.request_device_addition(id).await?;
      return Ok(MemberDeviceJoin::Waiting);
    };
    let staging = OpenMlsRustCrypto::default();
    let joined = ConversationGroup::join_external(
      &staging,
      &self.account.device,
      &self.account.certificate,
      info.group_info.as_slice(),
      convert::conversation(id),
      self.account_data().group_epoch(id),
      &directory,
    );
    let (group, output) = match joined {
      Ok(joined) => joined,
      Err(MlsError::MissingSignedChange) => {
        self.member_join_attempts.remove(&id);
        return Ok(MemberDeviceJoin::NotAMember);
      },
      Err(MlsError::AlreadyInGroup) => {
        // This device's own group, which it can't follow (an entry it refused, or a join of its
        // own whose answer was lost): not another group at all. Added back with a fresh leaf.
        self.request_rejoin(id, info.epoch).await?;
        return Ok(MemberDeviceJoin::Waiting);
      },
      Err(error) => {
        tracing::warn!(conversation_id = %id, %error, "could not join the group that may have replaced this one");
        self.request_device_addition(id).await?;
        return Ok(MemberDeviceJoin::Unjoinable);
      },
    };
    let is_founded_by_this_user = match group.members()?.first() {
      Some(founder) => convert::user_from_crypto(founder.user_id)? == me,
      None => false,
    };
    if !is_founded_by_this_user {
      tracing::warn!(conversation_id = %id, "group information of a group this device can't take for its own; not joined");
      self.request_device_addition(id).await?;
      return Ok(MemberDeviceJoin::Unjoinable);
    }
    let epoch = group.epoch().saturating_sub(1);
    let maybe_group_info = output
      .maybe_group_info
      .filter(|group_info| group_info.len() <= self.settings.max_group_info_bytes)
      .map(Base64Bytes::new);
    let request = PostMlsCommitRequest {
      maybe_strict: None,
      maybe_replaces: None,
      device_id: self.account.device_id,
      epoch,
      commit: Base64Bytes::new(output.commit),
      welcomes: Vec::new(),
      maybe_group_info,
    };
    let response = match self.api.post_mls_commit(id, &request).await {
      Ok(response) => response,
      Err(error) if error.is_epoch_conflict() => {
        self.member_join_attempts.remove(&id);
        return Ok(MemberDeviceJoin::Waiting);
      },
      // The founded group is untouched. If the server took the commit after all, the next try
      // finds this device in its group and asks to be added back.
      Err(error) => return Err(error.into()),
    };
    self.replace_founded_group(id, group, &staging, &response.commit)?;
    self.remember_member_keys(id, &directory, response.commit.id.snowflake().unix_millis())?;
    self.finish_member_join(id)?;
    self.retry_undecrypted(id)?;
    tracing::info!(conversation_id = %id, "joined the group that was founded first");
    Ok(MemberDeviceJoin::Joined)
  }

  /// The server accepted the join into `group`, staged on a provider of its own: it takes the
  /// founded group's place, in one group of writes with the records about it.
  fn replace_founded_group(
    &mut self,
    id: ConversationId,
    group: ConversationGroup,
    staging: &OpenMlsRustCrypto,
    commit: &MlsMessageResponse,
  ) -> Result<(), CoreError> {
    if self.group(id)?.is_some()
      && let Some(founded) = self.groups.remove(&id)
    {
      founded.delete(&self.provider)?;
    }
    adopt_mls_entries(staging, &self.provider)?;
    self.atomically(|client| {
      client.delete_group_records(id)?;
      client.groups.insert(id, group);
      client.forget_key_history(id)?;
      client.wait_for_current_key(id, None)?;
      client.persist_group_at(id, commit)
    })
  }

  fn group_holds(&mut self, id: ConversationId, users: &[UserId]) -> Result<bool, CoreError> {
    let in_group = self.group_users(id)?;
    Ok(users.iter().all(|user| in_group.contains(user)))
  }

  /// "Admit" by a host of a meeting: lets the admitted user's devices into the chat's encryption
  /// group with history from now on, signed by this host's device. Only ever on the host's own
  /// decision, never because the server made somebody a member (e2ee.md §4.6, "Meeting chats").
  /// Only the devices the user has now go in: nothing waits for a device that appears later,
  /// unattended (the server could register one of its own).
  pub async fn let_into_meeting_chat(&mut self, id: ConversationId, user: UserId) -> Result<(), CoreError> {
    if !self.has_group(id)? {
      return Err(CoreError::NoGroup(id));
    }
    let is_meeting_chat = self
      .cached_conversations()?
      .get(&id)
      .is_some_and(|response| response.kind == ConversationKind::Meeting);
    if !is_meeting_chat {
      return Err(CoreError::NotAMeetingChat(id));
    }
    let history = self.effective_history(id, user, HistoryShare::FromJoin).await?;
    self
      .commit_change(
        id,
        ChangeSource::Own(MembershipAction::AddUser {
          user_id: convert::user(user),
          history,
        }),
      )
      .await?;
    if !self.group_users(id)?.contains(&user) {
      tracing::info!(conversation_id = %id, "the admitted user has no device to let in yet");
    }
    Ok(())
  }

  pub(in crate::client) fn has_published_meeting_group_info(
    &self,
    id: ConversationId,
  ) -> Result<bool, CoreError> {
    Ok(records::get_json::<bool>(&self.store, Table::SyncState, &group_info_published_key(id))?.is_some())
  }

  pub(in crate::client) fn note_meeting_group_info_published(
    &self,
    id: ConversationId,
  ) -> Result<(), CoreError> {
    records::put_json(
      &self.store,
      Table::SyncState,
      &group_info_published_key(id),
      &true,
    )
  }

  async fn server_has_group_info(&mut self, id: ConversationId) -> Result<bool, CoreError> {
    match self.api.mls_group_info(id).await {
      Ok(_) => Ok(true),
      Err(error) if error.is_not_found() => Ok(false),
      Err(error) => Err(error.into()),
    }
  }
}
