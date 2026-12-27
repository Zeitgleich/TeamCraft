//! The fake server's users, spaces and conversations, and who belongs to them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use teamcraft_proto::{
  AddConversationMemberRequest, AddSpaceMemberRequest, CategoryId, CategoryResponse, ChannelDeletionDocument,
  ChannelModeration, ChannelRole, ConversationId, ConversationKind, ConversationMemberResponse,
  ConversationResponse, ConversationVisibility, CreateCategoryRequest, CreateChannelRequest, CreateDmRequest,
  CreateGroupDmRequest, CreateInviteRequest, CreateSpaceRequest, DeleteConversationRequest,
  DeleteSpaceRequest, DeletedConversationSignature, DeviceId, ErrorCode, GatewayEvent, GetMeResponse,
  HistoryPolicy, InviteMail, InviteResponse, JoinPolicy, ListCategoriesResponse,
  ListConversationMembersResponse, ListConversationsResponse, ListSpaceMembersResponse, ListSpacesResponse,
  ListUserGroupRostersResponse, MoveChannelRequest, Role, SignedChannelDeletion, SignedSpaceDeletion,
  SpaceDeletionDocument, SpaceDeletionPreviewChannel, SpaceDeletionPreviewResponse, SpaceId,
  SpaceMemberResponse, SpaceMembersGroupResponse, SpaceResponse, SpaceRole, UnixMillis,
  UpdateCategoryRequest, UpdateConversationMemberRequest, UpdateConversationRequest, UpdateSpaceRequest,
  UserId, UserKind, UserSummary,
};

use super::{Conversation, DIRECTORY_PAGE, FakeServer, FakeServerApi, LastMemberStep, NetworkCut, State};
use crate::api::ApiError;

impl FakeServer {
  /// Creates a user and returns the API handle a client of that user would use.
  pub fn add_user(&self, name: &str) -> FakeServerApi {
    let mut state = self.lock();
    let id = state.next_id();
    state.users.insert(
      id,
      UserSummary {
        id,
        maybe_username: Some(name.to_lowercase()),
        display_name: name.to_string(),
        kind: UserKind::Member,
        maybe_email: None,
        maybe_organization: None,
        maybe_has_devices: None,
        is_awaiting_first_sign_in: false,
        is_deactivated: false,
        is_deleted: false,
      },
    );
    drop(state);
    FakeServerApi {
      server: self.clone(),
      user: id,
    }
  }

  /// A user the identity provider sync made before their first sign-in (docs/provisioning.md §6):
  /// the directory lists them as not yet signed in until their first device registers.
  pub fn add_precreated_user(&self, name: &str) -> FakeServerApi {
    let api = self.add_user(name);
    if let Some(user) = self.lock().users.get_mut(&api.user) {
      user.is_awaiting_first_sign_in = true;
    }
    api
  }

  /// The user's name changes (at the identity provider, say): everyone is told, like the server's
  /// `ProfileUpdate`.
  pub fn rename_user(&self, user: UserId, display_name: &str, username: &str) {
    let mut state = self.lock();
    if let Some(summary) = state.users.get_mut(&user) {
      summary.display_name = display_name.to_owned();
      summary.maybe_username = Some(username.to_owned());
    }
    let everyone: Vec<UserId> = state.users.keys().copied().collect();
    state.publish(everyone, &GatewayEvent::ProfileUpdate { user_id: user });
  }

  /// An admin deactivates the user: like the server, `GET /users/{id}` no longer finds them, and
  /// everyone is told.
  pub fn deactivate_user(&self, user: UserId) {
    let mut state = self.lock();
    if let Some(summary) = state.users.get_mut(&user) {
      summary.is_deactivated = true;
    }
    let everyone: Vec<UserId> = state.users.keys().copied().collect();
    state.publish(everyone, &GatewayEvent::ProfileUpdate { user_id: user });
  }

  /// Creates a meeting guest: a user of kind `guest`, as the server makes one for a redeemed link.
  pub fn add_guest(&self, name: &str) -> FakeServerApi {
    let api = self.add_user(name);
    if let Some(user) = self.lock().users.get_mut(&api.user) {
      user.kind = UserKind::Guest;
    }
    api
  }

  /// The server shows `user` as a guest (kind `guest`) from now on, whatever they were. Like the
  /// server's trigger, they leave the workspace's members group list (docs/calendar.md §4.2a).
  pub fn show_as_guest(&self, user: UserId) {
    let mut state = self.lock();
    if let Some(entry) = state.users.get_mut(&user) {
      entry.kind = UserKind::Guest;
    }
    for conversation in state.conversations.values_mut() {
      if conversation.response.kind == ConversationKind::WorkspaceMembers {
        conversation.members.remove(&user);
      }
    }
  }

  /// The server shows `user` as a member (kind `member`) from now on, whatever they were: a hostile
  /// server relabelling a guest (#1873).
  pub fn show_as_member(&self, user: UserId) {
    if let Some(entry) = self.lock().users.get_mut(&user) {
      entry.kind = UserKind::Member;
    }
  }

  /// From now on the server answers "not found" when asked who `user` is (`GET /users/{id}`).
  pub fn hide_user(&self, user: UserId) {
    self.lock().hidden_users.insert(user);
  }

  /// How many directory searches (`GET /users?query=`) arrived so far.
  pub fn directory_search_count(&self) -> u64 {
    self.lock().directory_searches
  }

  /// Makes the conversation's member list answer with an unreadable response (or work again).
  pub fn break_member_list(&self, conversation: ConversationId, is_broken: bool) {
    let mut state = self.lock();
    if is_broken {
      state.broken_member_lists.insert(conversation);
    } else {
      state.broken_member_lists.remove(&conversation);
    }
  }

  /// The user's member lists answer only after `delay` (a catch-up of many conversations).
  pub fn delay_member_lists(&self, user: UserId, delay: std::time::Duration) {
    self.lock().member_list_delays.insert(user, delay);
  }

  /// The user's `GET /conversations` answers only after `delay` (a long full sync).
  pub fn delay_conversation_list(&self, user: UserId, delay: std::time::Duration) {
    self.lock().conversation_list_delays.insert(user, delay);
  }

  /// A malicious server: answers every request for a group DM with `conversation` instead.
  pub fn redirect_group_dms_to(&self, conversation: ConversationId) {
    self.lock().maybe_redirected_group_dm = Some(conversation);
  }

  /// Sets when the user was last active (Unix milliseconds).
  pub fn set_last_seen(&self, user: UserId, at: i64) {
    self.lock().last_seen.insert(user, at);
  }

  /// The custom status the server keeps for the user (set through `PUT /me/status`).
  pub fn custom_status(&self, user: UserId) -> Option<teamcraft_proto::CustomStatus> {
    self.lock().custom_statuses.get(&user).cloned()
  }

  /// The inactivity policy's note on a channel, as the server shows it to who manage the channel
  /// (issue #212); `None` clears it.
  pub fn set_inactivity(
    &self,
    conversation: teamcraft_proto::ConversationId,
    maybe_status: Option<teamcraft_proto::ChannelInactivityStatus>,
  ) {
    let mut state = self.lock();
    let Some(entry) = state.conversations.get_mut(&conversation) else {
      return;
    };
    entry.response.maybe_inactivity = maybe_status;
    let members: Vec<UserId> = entry.members.keys().copied().collect();
    state.publish(
      members,
      &GatewayEvent::ConversationUpdate {
        conversation_id: conversation,
      },
    );
  }

  pub fn refuse_custom_statuses(&self, is_refused: bool) {
    self.lock().refuses_custom_statuses = is_refused;
  }

  /// The next `count` space / channel creations are made, but the answer never reaches the client.
  pub fn lose_create_answers(&self, count: u32) {
    self.lock().create_answers_to_lose = count;
  }

  /// The server lists somebody as a member with `role` whom nobody added to the encryption group.
  pub fn list_member_unsigned(&self, conversation: ConversationId, user: UserId, role: ChannelRole) {
    let mut state = self.lock();
    let floor = state.peek_id();
    if let Some(entry) = state.conversations.get_mut(&conversation) {
      entry.members.insert(user, (role, floor));
    }
  }

  /// How many channels have this name.
  pub fn channel_count(&self, name: &str) -> usize {
    let state = self.lock();
    state
      .conversations
      .values()
      .filter(|c| c.response.maybe_name.as_deref() == Some(name))
      .count()
  }

  /// From now on the server refuses `user`'s removals (and the check before them) with `403`, as
  /// for a member without the right to remove somebody.
  pub fn refuse_removals_by(&self, user: UserId) {
    self.lock().refusing_removals_by.insert(user);
  }

  /// The user's next member removal (`DELETE …/members/{user}`) or device revocation fails as
  /// `cut` says, without taking the user offline: the app was killed before sending it, or right
  /// after the server handled it.
  pub fn cut_next_removal(&self, user: UserId, cut: NetworkCut) {
    self.lock().removal_cuts.insert(user, cut);
  }

  /// While `is_refusing`, the server refuses `user`'s member removals with `403` but still allows
  /// the check before them: the remover lost the right between the two.
  pub fn refuse_removal_steps_by(&self, user: UserId, is_refusing: bool) {
    let mut state = self.lock();
    if is_refusing {
      state.refusing_removal_steps_by.insert(user);
    } else {
      state.refusing_removal_steps_by.remove(&user);
    }
  }

  /// Member removals (`DELETE …/members/{user}`) requested so far, refused or not.
  pub fn removal_requests(&self) -> u64 {
    self.lock().removal_requests
  }

  /// Sends an event as the server would (for events whose endpoints the fake doesn't have, like
  /// read receipts and acknowledgements).
  /// A sync's `deleted_conversation_ids` names this for `user`, true or not.
  pub fn claim_deleted(&self, user: UserId, conversation: ConversationId) {
    self
      .lock()
      .deleted_conversations
      .entry(user)
      .or_default()
      .push(conversation);
  }

  /// A sync's `signed_deletions` shows this for the conversation, true or not; `claim_deleted` or
  /// [`Self::hide_from`] name the conversation.
  pub fn claim_signed_deletion(&self, conversation: ConversationId, signed: SignedChannelDeletion) {
    self.lock().deletion_signatures.insert(conversation, signed);
  }

  /// A sync's `signed_space_deletions` shows this for the conversation, true or not;
  /// `claim_deleted` or [`Self::hide_from`] name the conversation.
  pub fn claim_signed_space_deletion(&self, conversation: ConversationId, signed: SignedSpaceDeletion) {
    self.lock().space_deletion_signatures.insert(conversation, signed);
  }

  /// The server says from now on that the conversation is a channel, or anything else.
  pub fn relabel_conversation(&self, conversation: ConversationId, kind: ConversationKind) {
    if let Some(entry) = self.lock().conversations.get_mut(&conversation) {
      entry.response.kind = kind;
    }
  }

  /// The server says from now on that the conversation is in this space, without a move.
  pub fn relabel_space(&self, conversation: ConversationId, space: SpaceId) {
    if let Some(entry) = self.lock().conversations.get_mut(&conversation) {
      entry.response.maybe_space_id = Some(space);
    }
  }

  /// The space's signed deletion kept with a conversation, if the deleter signed one.
  pub fn space_deletion_signature(&self, conversation: ConversationId) -> Option<SignedSpaceDeletion> {
    self.lock().space_deletion_signatures.get(&conversation).cloned()
  }

  /// The signature kept with a conversation's deletion.
  pub fn deletion_signature(&self, conversation: ConversationId) -> Option<SignedChannelDeletion> {
    self.lock().deletion_signatures.get(&conversation).cloned()
  }

  /// The server stops listing the conversation for `user` and claims it was deleted: returns their
  /// membership for [`Self::restore_for`].
  pub fn hide_from(&self, user: UserId, conversation: ConversationId) -> Option<(ChannelRole, i64)> {
    let mut state = self.lock();
    state
      .deleted_conversations
      .entry(user)
      .or_default()
      .push(conversation);
    state
      .conversations
      .get_mut(&conversation)
      .and_then(|entry| entry.members.remove(&user))
  }

  /// The server stops listing the conversation for `user`, without a word: returns their membership
  /// for [`Self::restore_for`].
  pub fn omit_from(&self, user: UserId, conversation: ConversationId) -> Option<(ChannelRole, i64)> {
    self
      .lock()
      .conversations
      .get_mut(&conversation)
      .and_then(|entry| entry.members.remove(&user))
  }

  /// Lists it again and takes the claim back.
  pub fn restore_for(
    &self,
    user: UserId,
    conversation: ConversationId,
    membership: Option<(ChannelRole, i64)>,
  ) {
    let mut state = self.lock();
    if let Some(claims) = state.deleted_conversations.get_mut(&user) {
      claims.retain(|claimed| *claimed != conversation);
    }
    if let (Some(entry), Some(membership)) = (state.conversations.get_mut(&conversation), membership) {
      entry.members.insert(user, membership);
    }
  }

  pub fn has_conversation(&self, conversation: ConversationId) -> bool {
    self.lock().conversations.contains_key(&conversation)
  }

  /// The next `delete_conversation` is answered with this error.
  pub fn answer_next_delete_with(&self, status: u16, code: ErrorCode) {
    self.lock().maybe_delete_answer = Some((status, code));
  }

  /// Removes a member on the server's own authority (admin action, deactivation).
  pub fn remove_member_as_admin(&self, conversation: ConversationId, user: UserId) {
    let mut state = self.lock();
    let Some(entry) = state.conversations.get_mut(&conversation) else {
      return;
    };
    entry.members.remove(&user);
    let mut audience: Vec<UserId> = entry.members.keys().copied().collect();
    audience.push(user);
    state.publish(
      audience,
      &GatewayEvent::MembershipRemove {
        conversation_id: conversation,
        user_id: user,
      },
    );
  }

  /// Takes a known user out of every space, so `add_space_member` has someone to add.
  pub fn make_space_outsider(&self, user: UserId) {
    self.lock().space_outsiders.insert(user);
  }

  /// People added to spaces so far (`add_space_member`), in order.
  pub fn space_member_adds(&self) -> Vec<(SpaceId, AddSpaceMemberRequest)> {
    self.lock().space_member_adds.clone()
  }

  /// The personal messages of the invitations sent so far, in order.
  pub fn invite_messages(&self) -> Vec<Option<String>> {
    self.lock().invite_messages.clone()
  }

  /// The invitation e-mails of the next created invitations fail (the mail server refuses them).
  pub fn fail_invite_mail(&self) {
    self.lock().does_invite_mail_fail = true;
  }

  /// Space invitations sent so far.
  pub fn invites(&self) -> Vec<InviteResponse> {
    self.lock().invites.clone()
  }

  /// Marks a conversation as having guests in it, as the server reports once a guest joins.
  pub fn set_contains_guests(&self, conversation: ConversationId) {
    if let Some(entry) = self.lock().conversations.get_mut(&conversation) {
      entry.response.contains_guests = true;
    }
  }

  /// What the server answers as `my_permissions` for the conversation from now on (the same for
  /// every member); `None` answers like an older server.
  pub fn set_my_permissions(
    &self,
    conversation: ConversationId,
    maybe_permissions: Option<Vec<teamcraft_proto::Permission>>,
  ) {
    if let Some(entry) = self.lock().conversations.get_mut(&conversation) {
      entry.response.maybe_my_permissions = maybe_permissions;
    }
  }
}

impl FakeServerApi {
  /// [`Self::with`], failing as [`FakeServer::cut_next_removal`] asked.
  pub(super) fn with_removal_cut<R>(
    &self,
    action: impl FnOnce(&mut State, UserId) -> Result<R, ApiError>,
  ) -> Result<R, ApiError> {
    let maybe_cut = self.server.lock().removal_cuts.remove(&self.user);
    match maybe_cut {
      None => self.with(action),
      Some(NetworkCut::BeforeRequest) => Err(ApiError::Network("fake server: never sent".into())),
      Some(NetworkCut::ResponseLost) => {
        // Deliberately ignored: the client never learns the outcome.
        let _ = self.with(action);
        Err(ApiError::Network("fake server: answer lost".into()))
      },
    }
  }

  pub(super) async fn answer_me(&self) -> Result<GetMeResponse, ApiError> {
    self.with(|state, me| {
      let user = state.user(me)?;
      Ok(GetMeResponse {
        id: me,
        maybe_username: user.maybe_username.clone(),
        display_name: user.display_name.clone(),
        role: Role::Member,
        maybe_max_attachment_bytes: state.maybe_max_attachment_bytes,
        maybe_draft_file_retention_days: state.maybe_draft_file_retention_days,
        maybe_max_key_bag_bytes: None,
        maybe_poll_limits: state.maybe_poll_limits,
        maybe_motion_limits: state.maybe_motion_limits,
      })
    })
  }

  pub(super) async fn answer_user(&self, user: UserId) -> Result<UserSummary, ApiError> {
    self.with(|state, _| {
      if state.hidden_users.contains(&user) {
        return Err(ApiError::status(404, ErrorCode::UserNotFound, "unknown user"));
      }
      let summary = state.user(user)?;
      // Like the server: a deleted account's tombstone is shown, a deactivated one is not.
      if summary.is_deactivated && !summary.is_deleted {
        return Err(ApiError::status(404, ErrorCode::UserNotFound, "unknown user"));
      }
      Ok(summary.clone())
    })
  }

  /// People by name, a page of [`DIRECTORY_PAGE`] at a time; `after` is the last user's ID. Filters
  /// on title and department match nothing: the fake keeps no profiles.
  pub(super) async fn answer_directory_people(
    &self,
    query: &teamcraft_proto::DirectoryPeopleQuery,
  ) -> Result<teamcraft_proto::DirectoryPeopleResponse, ApiError> {
    let needle = query.query.trim().to_lowercase();
    let maybe_after: Option<UserId> = query.maybe_after.as_deref().and_then(|after| after.parse().ok());
    self.with(|state, _| {
      let mut people: Vec<teamcraft_proto::DirectoryPerson> = state
        .users
        .values()
        .filter(|user| user.kind != teamcraft_proto::UserKind::Bot)
        .filter(|user| query.maybe_kind.as_ref().is_none_or(|kind| &user.kind == kind))
        .filter(|_| query.maybe_title.is_none() && query.maybe_department.is_none())
        .filter(|user| {
          query
            .maybe_organization
            .as_ref()
            .is_none_or(|organization| user.maybe_organization.as_ref() == Some(organization))
        })
        .filter(|user| user.display_name.to_lowercase().contains(&needle))
        .filter(|user| maybe_after.is_none_or(|after| user.id > after))
        .map(|user| teamcraft_proto::DirectoryPerson {
          user: user.clone(),
          maybe_title: None,
          maybe_department: None,
          presence: teamcraft_proto::PresenceState::Offline,
        })
        .collect();
      let maybe_next_after =
        (people.len() > DIRECTORY_PAGE).then(|| people[DIRECTORY_PAGE - 1].user.id.to_string());
      people.truncate(DIRECTORY_PAGE);
      Ok(teamcraft_proto::DirectoryPeopleResponse {
        people,
        maybe_next_after,
      })
    })
  }

  pub(super) async fn answer_directory_filters(
    &self,
    _query: &teamcraft_proto::DirectoryFiltersQuery,
  ) -> Result<teamcraft_proto::DirectoryFiltersResponse, ApiError> {
    self.with(|state, _| {
      let organizations: BTreeSet<String> = state
        .users
        .values()
        .filter_map(|user| user.maybe_organization.clone())
        .collect();
      Ok(teamcraft_proto::DirectoryFiltersResponse {
        organizations: organizations.into_iter().collect(),
        departments: Vec::new(),
        titles: Vec::new(),
      })
    })
  }

  /// The fake keeps no channel directory: always one empty page.
  pub(super) async fn answer_directory_channels(
    &self,
    _query: &teamcraft_proto::DirectoryChannelsQuery,
  ) -> Result<teamcraft_proto::DirectoryChannelsResponse, ApiError> {
    Ok(teamcraft_proto::DirectoryChannelsResponse {
      channels: Vec::new(),
      maybe_next_after: None,
    })
  }

  /// Every open invitation, newest first, in one page.
  pub(super) async fn answer_directory_invitations(
    &self,
    query: &teamcraft_proto::DirectoryInvitationsQuery,
  ) -> Result<teamcraft_proto::DirectoryInvitationsResponse, ApiError> {
    self.with(|state, _| {
      let invitations = state
        .invites
        .iter()
        .rev()
        .filter(|invite| query.maybe_space_id.is_none_or(|space| invite.space_id == space))
        .filter_map(|invite| {
          let sponsor = state.users.get(&invite.sponsor_user_id)?.clone();
          let space_name = state.spaces.get(&invite.space_id)?.name.clone();
          Some(teamcraft_proto::DirectoryInvitation {
            id: invite.id,
            space_id: invite.space_id,
            space_name,
            email: invite.email.clone(),
            role: invite.role.clone(),
            sponsor,
            maybe_expires_at: invite.maybe_expires_at,
            is_expired: false,
            can_resend: true,
          })
        })
        .collect();
      Ok(teamcraft_proto::DirectoryInvitationsResponse {
        invitations,
        maybe_next_after: None,
      })
    })
  }

  pub(super) async fn answer_search_users(
    &self,
    query: &str,
  ) -> Result<teamcraft_proto::SearchUsersResponse, ApiError> {
    let needle = query.trim().to_lowercase();
    self.with(|state, _| {
      state.directory_searches += 1;
      let mut users: Vec<UserSummary> = state
        .users
        .values()
        .filter(|user| {
          user.display_name.to_lowercase().contains(&needle)
            || user
              .maybe_username
              .as_deref()
              .is_some_and(|name| name.to_lowercase().contains(&needle))
        })
        .cloned()
        .collect();
      users.sort_by(|a, b| (&a.display_name, a.id).cmp(&(&b.display_name, b.id)));
      users.truncate(DIRECTORY_PAGE);
      for user in &mut users {
        user.maybe_has_devices = Some(state.devices_of(user.id).next().is_some());
      }
      Ok(teamcraft_proto::SearchUsersResponse { users })
    })
  }

  pub(super) async fn answer_list_spaces(&self) -> Result<ListSpacesResponse, ApiError> {
    self.with(|state, _| {
      state.default_space_entry();
      Ok(ListSpacesResponse {
        spaces: state.spaces.values().cloned().collect(),
      })
    })
  }

  pub(super) async fn answer_list_user_group_rosters(
    &self,
  ) -> Result<ListUserGroupRostersResponse, ApiError> {
    let state = self.server.lock();
    if state.user_groups_refused.contains(&self.user) {
      return Err(ApiError::status(403, ErrorCode::Forbidden, "not for guests"));
    }
    Ok(ListUserGroupRostersResponse {
      groups: state.user_groups.clone(),
      admin_ids: state.admin_ids.clone(),
    })
  }

  pub(super) async fn answer_list_conversations(&self) -> Result<ListConversationsResponse, ApiError> {
    let maybe_delay = self
      .server
      .lock()
      .conversation_list_delays
      .get(&self.user)
      .copied();
    if let Some(delay) = maybe_delay {
      crate::platform::sleep(delay).await;
    }
    self.with(|state, me| {
      let conversations = state
        .conversations
        .values()
        .filter(|conversation| conversation.members.contains_key(&me))
        .map(|conversation| conversation.view(me))
        .collect();
      let deleted_conversation_ids = state.deleted_conversations.get(&me).cloned().unwrap_or_default();
      let signed_deletions = deleted_conversation_ids
        .iter()
        .filter_map(|id| {
          state
            .deletion_signatures
            .get(id)
            .map(|signed| DeletedConversationSignature {
              conversation_id: *id,
              signed_deletion: signed.clone(),
            })
        })
        .collect();
      let mut signed_space_deletions: Vec<SignedSpaceDeletion> = Vec::new();
      for id in &deleted_conversation_ids {
        if let Some(signed) = state.space_deletion_signatures.get(id)
          && !signed_space_deletions.contains(signed)
        {
          signed_space_deletions.push(signed.clone());
        }
      }
      Ok(ListConversationsResponse {
        conversations,
        deleted_conversation_ids,
        signed_deletions,
        signed_space_deletions,
      })
    })
  }

  pub(super) async fn answer_conversation(
    &self,
    conversation: ConversationId,
  ) -> Result<ConversationResponse, ApiError> {
    self.with(|state, me| {
      // Like the server: instance admins see channels they aren't in.
      if state.admins.contains(&me) {
        return Ok(state.conversation(conversation)?.view(me));
      }
      Ok(state.member_conversation(conversation, me)?.view(me))
    })
  }

  pub(super) async fn answer_list_members(
    &self,
    conversation: ConversationId,
  ) -> Result<ListConversationMembersResponse, ApiError> {
    let maybe_delay = self.server.lock().member_list_delays.get(&self.user).copied();
    if let Some(delay) = maybe_delay {
      crate::platform::sleep(delay).await;
    }
    self.with(|state, me| state.members_answer(conversation, me))
  }

  pub(super) async fn answer_create_channel(
    &self,
    space: SpaceId,
    request: &CreateChannelRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.with(|state, me| {
      if let Some(key) = request.maybe_idempotency_key
        && let Some(existing) = state.created_channels.get(&(me, key))
      {
        return Ok(state.conversation(*existing)?.view(me));
      }
      let history = request
        .maybe_history_policy
        .clone()
        .unwrap_or(HistoryPolicy::Full);
      let id = state.create_conversation(
        ConversationKind::Channel,
        Some(space),
        Some(request.name.clone()),
        history,
        &[me],
      );
      let entry = state.conversation_mut(id)?;
      // The creator administers the channel.
      if let Some((role, _)) = entry.members.get_mut(&me) {
        *role = ChannelRole::Admin;
      }
      entry.response.visibility = request.visibility.clone();
      entry.response.maybe_topic = request.maybe_topic.clone();
      entry.response.maybe_category_id = request.maybe_category_id;
      if request.is_anchored {
        entry.maybe_anchored_founder = Some(me);
      }
      if let Some(key) = request.maybe_idempotency_key {
        state.created_channels.insert((me, key), id);
      }
      state.publish([me], &GatewayEvent::ConversationUpdate { conversation_id: id });
      if state.create_answers_to_lose > 0 {
        state.create_answers_to_lose -= 1;
        return Err(ApiError::Network("fake answer lost".into()));
      }
      Ok(state.conversation(id)?.view(me))
    })
  }

  pub(super) async fn answer_ensure_space_members_group(
    &self,
    space: SpaceId,
  ) -> Result<SpaceMembersGroupResponse, ApiError> {
    self.with(|state, me| {
      let existing = state.conversations.values().find(|conversation| {
        conversation.response.kind == ConversationKind::SpaceMembers
          && conversation.response.maybe_space_id == Some(space)
      });
      if let Some(conversation) = existing {
        return Ok(SpaceMembersGroupResponse {
          conversation_id: conversation.response.id,
          is_new: false,
        });
      }
      // Like the server: every member of the space who isn't a guest.
      let members: Vec<UserId> = state
        .space_members_answer(space)?
        .members
        .into_iter()
        .filter(|member| {
          member.role != SpaceRole::Guest && member.user.kind != teamcraft_proto::UserKind::Guest
        })
        .map(|member| member.user.id)
        .collect();
      if !members.contains(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "not a member of the space",
        ));
      }
      let id = state.create_conversation(
        ConversationKind::SpaceMembers,
        Some(space),
        None,
        HistoryPolicy::Full,
        &members,
      );
      state.publish(members, &GatewayEvent::ConversationUpdate { conversation_id: id });
      state.calendars.link_group(space, id);
      Ok(SpaceMembersGroupResponse {
        conversation_id: id,
        is_new: true,
      })
    })
  }

  pub(super) async fn answer_ensure_workspace_members_group(
    &self,
  ) -> Result<SpaceMembersGroupResponse, ApiError> {
    self.with(|state, me| {
      if !state.workspace_calendar_members().contains(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "not a member of the workspace",
        ));
      }
      let (id, is_new) = state.workspace_members_group();
      Ok(SpaceMembersGroupResponse {
        conversation_id: id,
        is_new,
      })
    })
  }

  pub(super) async fn answer_create_dm(
    &self,
    request: &CreateDmRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.with(|state, me| {
      state.user(request.user_id)?;
      let existing = state.conversations.values().find(|conversation| {
        conversation.response.kind == ConversationKind::Dm
          && conversation.members.contains_key(&me)
          && conversation.members.contains_key(&request.user_id)
          // A DM with oneself has one member (notes to self).
          && (request.user_id != me || conversation.members.len() == 1)
      });
      if let Some(conversation) = existing {
        return Ok(conversation.view(me));
      }
      let participants = if request.user_id == me {
        vec![me]
      } else {
        vec![me, request.user_id]
      };
      let id = state.create_conversation(
        ConversationKind::Dm,
        None,
        None,
        HistoryPolicy::Full,
        &participants,
      );
      // Like the server: a DM's participants are the people it was opened for (issue #643).
      let summaries = participants
        .iter()
        .map(|user| state.user(*user).cloned())
        .collect::<Result<Vec<_>, _>>()?;
      if let Some(conversation) = state.conversations.get_mut(&id) {
        conversation.response.participants = summaries;
      }
      state.publish(
        [me, request.user_id],
        &GatewayEvent::ConversationUpdate { conversation_id: id },
      );
      Ok(state.conversation(id)?.view(me))
    })
  }

  pub(super) async fn answer_create_group_dm(
    &self,
    request: &CreateGroupDmRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.with(|state, me| {
      let mut participants: Vec<UserId> = request.user_ids.clone();
      participants.push(me);
      participants.sort();
      participants.dedup();
      for user in &participants {
        state.user(*user)?;
      }
      if let Some(redirected) = state.maybe_redirected_group_dm {
        return Ok(state.conversation(redirected)?.view(me));
      }
      let existing = state.conversations.values().find(|conversation| {
        conversation.response.kind == ConversationKind::Group
          && conversation.members.len() == participants.len()
          && participants
            .iter()
            .all(|user| conversation.members.contains_key(user))
      });
      if let Some(conversation) = existing {
        return Ok(conversation.view(me));
      }
      let id = state.create_conversation(
        ConversationKind::Group,
        None,
        None,
        HistoryPolicy::Full,
        &participants,
      );
      state.publish(
        participants.clone(),
        &GatewayEvent::ConversationUpdate { conversation_id: id },
      );
      Ok(state.conversation(id)?.view(me))
    })
  }

  pub(super) async fn answer_add_member(
    &self,
    conversation: ConversationId,
    request: &AddConversationMemberRequest,
  ) -> Result<ConversationMemberResponse, ApiError> {
    self.with(|state, me| {
      let floor = state.peek_id();
      let user = state.user(request.user_id)?.clone();
      let entry = state.actor_conversation_mut(conversation, me)?;
      let role = request.maybe_role.clone().unwrap_or(ChannelRole::Member);
      entry.members.insert(user.id, (role.clone(), floor));
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      state.publish(
        members,
        &GatewayEvent::MembershipAdd {
          conversation_id: conversation,
          user: user.clone(),
        },
      );
      Ok(ConversationMemberResponse { user, role })
    })
  }

  pub(super) async fn answer_check_member_removal(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let entry = state.removal_target(conversation, user, me)?;
      refuse_last_admin(entry, user, me)
    })
  }

  pub(super) async fn answer_remove_member(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<(), ApiError> {
    self.with_removal_cut(|state, me| {
      state.removal_requests += 1;
      if state.refusing_removal_steps_by.contains(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "may not remove members",
        ));
      }
      let entry = state.removal_target(conversation, user, me)?;
      refuse_last_admin(entry, user, me)?;
      let mut recipients: Vec<UserId> = entry.members.keys().copied().collect();
      if entry.members.remove(&user).is_none() {
        // Idempotent like the server: already gone.
        return Ok(());
      }
      state.calendars.end_share_of_group(conversation, user);
      recipients.retain(|member| *member != user);
      // The removed user learns about it once, then stops receiving the conversation's events.
      recipients.push(user);
      state.publish(
        recipients,
        &GatewayEvent::MembershipRemove {
          conversation_id: conversation,
          user_id: user,
        },
      );
      Ok(())
    })
  }

  pub(super) async fn answer_check_leave(
    &self,
    conversation: ConversationId,
    _me: UserId,
    deletes_if_last: bool,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let entry = state.removal_target(conversation, me, me)?;
      refuse_last_admin(entry, me, me)?;
      if last_member_step(entry, me) == LastMemberStep::Deletes && !deletes_if_last {
        return Err(last_member_refusal());
      }
      Ok(())
    })
  }

  pub(super) async fn answer_leave_conversation(
    &self,
    conversation: ConversationId,
    _me: UserId,
    deletes_if_last: bool,
  ) -> Result<(), ApiError> {
    self.with_removal_cut(|state, me| {
      state.removal_requests += 1;
      if state.refusing_removal_steps_by.contains(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "may not remove members",
        ));
      }
      let entry = state.removal_target(conversation, me, me)?;
      refuse_last_admin(entry, me, me)?;
      if last_member_step(entry, me) == LastMemberStep::Deletes {
        if !deletes_if_last {
          return Err(last_member_refusal());
        }
        state.delete_channel(conversation, vec![me], None);
        return Ok(());
      }
      let mut recipients: Vec<UserId> = entry.members.keys().copied().collect();
      if entry.members.remove(&me).is_none() {
        return Ok(());
      }
      recipients.retain(|member| *member != me);
      recipients.push(me);
      state.publish(
        recipients,
        &GatewayEvent::MembershipRemove {
          conversation_id: conversation,
          user_id: me,
        },
      );
      Ok(())
    })
  }

  pub(super) async fn answer_delete_space(
    &self,
    space: SpaceId,
    request: &DeleteSpaceRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let is_space_admin = state.space_roles.get(&(space, me)) == Some(&SpaceRole::SpaceAdmin);
      if !is_space_admin && !state.admins.contains(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "missing permission delete_space",
        ));
      }
      if !state.spaces.contains_key(&space) {
        return Err(ApiError::status(404, ErrorCode::SpaceNotFound, "no such space"));
      }
      let channels: Vec<(ConversationId, Vec<UserId>, u64)> = state
        .conversations
        .iter()
        .filter(|(_, entry)| entry.response.maybe_space_id == Some(space))
        .map(|(id, entry)| (*id, entry.members.keys().copied().collect(), entry.epoch))
        .collect();
      if let Some(signed) = &request.maybe_signed_deletion {
        let document: SpaceDeletionDocument = serde_json::from_slice(signed.payload.as_slice())
          .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "not a space deletion document"))?;
        if document.space_id != space {
          return Err(ApiError::status(
            400,
            ErrorCode::InvalidRequest,
            "the signed deletion is for another space",
          ));
        }
        if let Some((_, _, epoch)) = channels.iter().find(|(id, _, epoch)| {
          document
            .channels
            .iter()
            .any(|named| named.conversation_id == *id && named.epoch != *epoch)
        }) {
          return Err(ApiError::status(
            409,
            ErrorCode::EpochConflict,
            format!("the group is in epoch {epoch}"),
          ));
        }
      }
      let channels: Vec<(ConversationId, Vec<UserId>)> = channels
        .into_iter()
        .map(|(id, members, _)| (id, members))
        .collect();
      let mut told: Vec<UserId> = state
        .space_roles
        .keys()
        .filter(|(of, _)| *of == space)
        .map(|(_, user)| *user)
        .collect();
      for (channel, members) in channels {
        told.extend(members.iter().copied());
        state.delete_channel_of_space(channel, members, request.maybe_signed_deletion.clone());
      }
      if state.spaces.remove(&space).is_none() {
        return Err(ApiError::status(404, ErrorCode::SpaceNotFound, "no such space"));
      }
      state.deleted_spaces.insert(space);
      state.space_roles.retain(|(of, _), _| *of != space);
      state.publish(told, &GatewayEvent::SpaceUpdate { space_id: space });
      Ok(())
    })
  }

  pub(super) async fn answer_space_deletion_preview(
    &self,
    space: SpaceId,
  ) -> Result<SpaceDeletionPreviewResponse, ApiError> {
    self.with(|state, me| {
      let is_space_admin = state.space_roles.get(&(space, me)) == Some(&SpaceRole::SpaceAdmin);
      if !is_space_admin && !state.admins.contains(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "missing permission delete_space",
        ));
      }
      if !state.spaces.contains_key(&space) {
        return Err(ApiError::status(404, ErrorCode::SpaceNotFound, "no such space"));
      }
      let mut channels: Vec<SpaceDeletionPreviewChannel> = state
        .conversations
        .iter()
        .filter(|(_, entry)| entry.response.maybe_space_id == Some(space))
        .map(|(id, entry)| SpaceDeletionPreviewChannel {
          conversation_id: *id,
          name: entry.response.maybe_name.clone().unwrap_or_default(),
          epoch: entry.epoch,
        })
        .collect();
      channels.sort_by_key(|channel| channel.conversation_id);
      Ok(SpaceDeletionPreviewResponse { channels })
    })
  }

  pub(super) async fn answer_delete_conversation(
    &self,
    conversation: ConversationId,
    request: &DeleteConversationRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      if let Some((status, code)) = state.maybe_delete_answer.take() {
        return Err(ApiError::status(status, code, "refused"));
      }
      let is_instance_admin = state.admins.contains(&me);
      let entry = state.actor_conversation_mut(conversation, me)?;
      if entry.response.kind != ConversationKind::Channel {
        return Err(ApiError::status(
          400,
          ErrorCode::NotAChannel,
          "not allowed for DMs and group DMs",
        ));
      }
      let is_channel_admin = entry
        .members
        .get(&me)
        .is_some_and(|(own, _)| *own == ChannelRole::Admin);
      if !is_channel_admin && !is_instance_admin {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "missing permission delete_channel",
        ));
      }
      if entry.response.maybe_importer_user_id.is_some() {
        return Err(ApiError::status(
          409,
          ErrorCode::ImportInProgress,
          "an import account holds this channel",
        ));
      }
      if let Some(signed) = &request.maybe_signed_deletion {
        let document = fake_deletion_document(signed)?;
        if document.conversation_id != conversation {
          return Err(ApiError::status(
            400,
            ErrorCode::InvalidRequest,
            "the signed deletion is for another channel",
          ));
        }
        if document.epoch != entry.epoch {
          return Err(ApiError::status(
            409,
            ErrorCode::EpochConflict,
            format!("the group is in epoch {}", entry.epoch),
          ));
        }
      }
      let members = entry.members.keys().copied().collect();
      state.delete_channel(conversation, members, request.maybe_signed_deletion.clone());
      Ok(())
    })
  }

  pub(super) async fn answer_update_member(
    &self,
    conversation: ConversationId,
    user: UserId,
    request: &UpdateConversationMemberRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let is_instance_admin = state.admins.contains(&me);
      if let Some(role) = &request.maybe_role {
        // Like the server: channel admins and workspace admins manage roles; guests stay members;
        // a channel keeps an admin. (The clients also never change their own role.)
        if user == me {
          return Err(ApiError::status(
            403,
            ErrorCode::Forbidden,
            "people can't change their own role",
          ));
        }
        let is_guest = state.user(user)?.kind == UserKind::Guest
          || state
            .conversation(conversation)?
            .response
            .maybe_space_id
            .and_then(|space| state.space_roles.get(&(space, user)))
            .is_some_and(|role| *role == SpaceRole::Guest);
        if is_guest && *role != ChannelRole::Member {
          return Err(ApiError::status(
            400,
            ErrorCode::InvalidRequest,
            "guests can't be channel admins or moderators",
          ));
        }
        let entry = state.actor_conversation_mut(conversation, me)?;
        let is_channel_admin = entry
          .members
          .get(&me)
          .is_some_and(|(own, _)| *own == ChannelRole::Admin);
        if !is_channel_admin && !is_instance_admin {
          return Err(ApiError::status(
            403,
            ErrorCode::Forbidden,
            "missing permission manage_channel_roles",
          ));
        }
        if matches!(role, ChannelRole::Unknown(_)) {
          return Err(ApiError::status(
            400,
            ErrorCode::InvalidRequest,
            "unknown channel role",
          ));
        }
        let admins = entry
          .members
          .values()
          .filter(|(held, _)| *held == ChannelRole::Admin)
          .count();
        let Some((held, _)) = entry.members.get_mut(&user) else {
          return Err(ApiError::status(404, ErrorCode::UserNotFound, "not a member"));
        };
        if *held == ChannelRole::Admin && *role != ChannelRole::Admin && admins <= 1 {
          return Err(ApiError::status(
            409,
            ErrorCode::Conflict,
            "a channel needs at least one admin",
          ));
        }
        *held = role.clone();
        return Ok(());
      }
      let entry = state.member_conversation_mut(conversation, me)?;
      if let Some(is_favorite) = request.maybe_is_favorite {
        if user != me {
          return Err(ApiError::status(
            403,
            ErrorCode::Forbidden,
            "only own preferences",
          ));
        }
        entry.favorites.insert(me, is_favorite);
      }
      Ok(())
    })
  }

  pub(super) async fn answer_set_custom_status(
    &self,
    request: &teamcraft_proto::SetCustomStatusRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      if state.refuses_custom_statuses {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "custom statuses are switched off; choose one of the presets",
        ));
      }
      // Like the server: a duration ends on this clock and wins over the client's end.
      let now = state.now_ms();
      let maybe_expires_at = match (request.maybe_expires_in_seconds, request.maybe_expires_at) {
        (Some(seconds), _) => Some(teamcraft_proto::UnixMillis(
          now.saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX).saturating_mul(1000)),
        )),
        (None, Some(at)) if at.0 <= now => {
          return Err(ApiError::status(
            400,
            ErrorCode::InvalidRequest,
            "expires_at must be in the future",
          ));
        },
        (None, maybe_at) => maybe_at,
      };
      let status = teamcraft_proto::CustomStatus {
        maybe_emoji: request.maybe_emoji.clone(),
        maybe_text: request.maybe_text.clone(),
        maybe_expires_at,
        maybe_activity: None,
      };
      state.custom_statuses.insert(me, status);
      Ok(())
    })
  }

  pub(super) async fn answer_clear_custom_status(&self) -> Result<(), ApiError> {
    self.with(|state, me| {
      state.custom_statuses.remove(&me);
      Ok(())
    })
  }

  pub(super) async fn answer_list_presence(
    &self,
    users: &[UserId],
  ) -> Result<teamcraft_proto::ListPresenceResponse, ApiError> {
    self.with(|state, _| {
      Ok(teamcraft_proto::ListPresenceResponse {
        presences: users
          .iter()
          .map(|user| teamcraft_proto::UserPresence {
            user_id: *user,
            state: teamcraft_proto::PresenceState::Offline,
            maybe_status: state.custom_statuses.get(user).cloned(),
            maybe_last_seen: state
              .last_seen
              .get(user)
              .filter(|_| !state.hidden_last_seen.contains(user))
              .copied()
              .map(teamcraft_proto::UnixMillis),
          })
          .collect(),
      })
    })
  }

  pub(super) async fn answer_put_privacy(
    &self,
    request: &teamcraft_proto::UpdatePrivacyRequest,
  ) -> Result<teamcraft_proto::PrivacyResponse, ApiError> {
    self.with(|state, me| {
      if request.last_seen == teamcraft_proto::LastSeenVisibility::Nobody {
        state.hidden_last_seen.insert(me);
      } else {
        state.hidden_last_seen.remove(&me);
      }
      Ok(privacy_of(state, me))
    })
  }

  pub(super) async fn answer_join_space(&self, space: SpaceId) -> Result<SpaceResponse, ApiError> {
    self.with(|state, _| {
      let entry = state
        .spaces
        .get_mut(&space)
        .ok_or_else(|| ApiError::status(404, ErrorCode::SpaceNotFound, "no such space"))?;
      if entry.join_policy != JoinPolicy::Open || entry.is_archived {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "invitation only"));
      }
      entry.maybe_my_role.get_or_insert(SpaceRole::Member);
      Ok(entry.clone())
    })
  }

  pub(super) async fn answer_add_space_member(
    &self,
    space: SpaceId,
    request: &AddSpaceMemberRequest,
  ) -> Result<SpaceMemberResponse, ApiError> {
    self.with(|state, _| {
      state.default_space_entry();
      if !state.spaces.contains_key(&space) {
        return Err(ApiError::status(404, ErrorCode::SpaceNotFound, "no such space"));
      }
      let user = state.user(request.user_id)?.clone();
      // Like the server: never a role change through an add.
      if !state.space_outsiders.contains(&request.user_id) {
        let current = state
          .space_roles
          .get(&(space, request.user_id))
          .cloned()
          .unwrap_or(SpaceRole::Member);
        if current != request.role {
          return Err(ApiError::status(409, ErrorCode::Conflict, "already a member"));
        }
        return Ok(SpaceMemberResponse {
          user,
          role: current,
          maybe_expires_at: None,
          maybe_sponsor_user_id: None,
        });
      }
      state.space_outsiders.remove(&request.user_id);
      state.space_member_adds.push((space, request.clone()));
      Ok(SpaceMemberResponse {
        user,
        role: request.role.clone(),
        maybe_expires_at: request.maybe_expires_at,
        maybe_sponsor_user_id: None,
      })
    })
  }

  pub(super) async fn answer_join_conversation(&self, conversation: ConversationId) -> Result<(), ApiError> {
    self.with(|state, me| {
      let floor = state.peek_id();
      let user = state.user(me)?.clone();
      let entry = state.conversation_mut(conversation)?;
      if entry.response.visibility != ConversationVisibility::Public || entry.response.is_archived {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "not a public channel",
        ));
      }
      if entry.members.contains_key(&me) {
        return Err(ApiError::status(
          409,
          ErrorCode::AlreadyJoined,
          "already a member",
        ));
      }
      entry.members.insert(me, (ChannelRole::Member, floor));
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      state.publish(
        members,
        &GatewayEvent::MembershipAdd {
          conversation_id: conversation,
          user,
        },
      );
      Ok(())
    })
  }

  pub(super) async fn answer_update_conversation(
    &self,
    conversation: ConversationId,
    request: &UpdateConversationRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.with(|state, me| {
      let entry = state.member_conversation_mut(conversation, me)?;
      let response = &mut entry.response;
      // Like the server: a strict channel is made public only after strict is off (e2ee.md §4.6.2).
      let is_strict = response.maybe_strict.as_ref().is_some_and(|hint| hint.is_strict);
      if is_strict && request.maybe_visibility == Some(ConversationVisibility::Public) {
        return Err(ApiError::status(
          409,
          ErrorCode::Conflict,
          "turn strict off before making the channel public",
        ));
      }
      if let Some(name) = &request.maybe_name {
        response.maybe_name = Some(name.clone());
      }
      if let Some(topic) = &request.maybe_topic {
        response.maybe_topic = (!topic.is_empty()).then(|| topic.clone());
      }
      if let Some(description) = &request.maybe_description {
        response.maybe_description = (!description.is_empty()).then(|| description.clone());
      }
      if let Some(visibility) = &request.maybe_visibility {
        response.visibility = visibility.clone();
      }
      if let Some(is_archived) = request.maybe_is_archived {
        response.is_archived = is_archived;
      }
      if let Some(category) = request.maybe_category_id {
        response.maybe_category_id = Some(category);
      } else if request.clear_category {
        response.maybe_category_id = None;
      }
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      let view = entry.view(me);
      state.publish(
        members,
        &GatewayEvent::ConversationUpdate {
          conversation_id: conversation,
        },
      );
      Ok(view)
    })
  }

  pub(super) async fn answer_snooze_inactivity(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::SnoozeInactivityRequest,
  ) -> Result<teamcraft_proto::ChannelInactivityStatus, ApiError> {
    self.with(|state, me| {
      let now_ms = state.now_ms();
      let entry = state.member_conversation_mut(conversation, me)?;
      let days = request
        .maybe_days
        .unwrap_or(teamcraft_proto::DEFAULT_INACTIVITY_SNOOZE_DAYS);
      let status = teamcraft_proto::ChannelInactivityStatus {
        maybe_snoozed_until: Some(UnixMillis(now_ms.saturating_add(i64::from(days) * 86_400_000))),
        ..teamcraft_proto::ChannelInactivityStatus::default()
      };
      entry.response.maybe_inactivity = Some(status.clone());
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      state.publish(
        members,
        &GatewayEvent::ConversationUpdate {
          conversation_id: conversation,
        },
      );
      Ok(status)
    })
  }

  pub(super) async fn answer_move_conversation(
    &self,
    conversation: ConversationId,
    request: &MoveChannelRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.with(|state, me| {
      let entry = state.member_conversation_mut(conversation, me)?;
      entry.response.maybe_space_id = Some(request.space_id);
      entry.response.maybe_category_id = request.maybe_category_id;
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      let view = entry.view(me);
      state.publish(
        members,
        &GatewayEvent::ConversationUpdate {
          conversation_id: conversation,
        },
      );
      Ok(view)
    })
  }

  pub(super) async fn answer_list_joinable(
    &self,
    space: SpaceId,
  ) -> Result<ListConversationsResponse, ApiError> {
    self.with(|state, me| {
      let conversations = state
        .conversations
        .values()
        .filter(|conversation| {
          conversation.response.maybe_space_id == Some(space)
            && conversation.response.visibility == ConversationVisibility::Public
            && !conversation.members.contains_key(&me)
        })
        .map(|conversation| conversation.view(me))
        .collect();
      Ok(ListConversationsResponse {
        conversations,
        deleted_conversation_ids: Vec::new(),
        signed_deletions: Vec::new(),
        signed_space_deletions: Vec::new(),
      })
    })
  }

  pub(super) async fn answer_create_space(
    &self,
    request: &CreateSpaceRequest,
  ) -> Result<SpaceResponse, ApiError> {
    self.with(|state, me| {
      state.default_space_entry();
      if let Some(key) = request.maybe_idempotency_key
        && let Some(existing) = state.created_spaces.get(&(me, key))
        && let Some(space) = state.spaces.get(existing)
      {
        return Ok(space.clone());
      }
      let id: SpaceId = state.next_id();
      let space = SpaceResponse {
        id,
        name: request.name.clone(),
        maybe_icon: request.maybe_icon.clone(),
        maybe_color: request.maybe_color.clone(),
        maybe_description: request.maybe_description.clone(),
        maybe_image: None,
        join_policy: request.join_policy.clone(),
        is_archived: false,
        maybe_brand_id: None,
        maybe_my_role: Some(SpaceRole::SpaceAdmin),
        maybe_my_notifications: None,
        member_count: 1,
        can_add_members: true,
        can_invite_guests: true,
        can_manage_space: true,
        can_delete_space: true,
        deleted_channel_count: 0,
        can_create_channels: true,
      };
      state.spaces.insert(id, space.clone());
      if let Some(key) = request.maybe_idempotency_key {
        state.created_spaces.insert((me, key), id);
      }
      Ok(space)
    })
  }

  pub(super) async fn answer_update_space(
    &self,
    space: SpaceId,
    request: &UpdateSpaceRequest,
  ) -> Result<SpaceResponse, ApiError> {
    self.with(|state, _| {
      state.default_space_entry();
      let entry = state
        .spaces
        .get_mut(&space)
        .ok_or_else(|| ApiError::status(404, ErrorCode::SpaceNotFound, "no such space"))?;
      if let Some(name) = &request.maybe_name {
        entry.name = name.clone();
      }
      if let Some(description) = &request.maybe_description {
        entry.maybe_description = (!description.is_empty()).then(|| description.clone());
      }
      if let Some(color) = &request.maybe_color {
        entry.maybe_color = (!color.is_empty()).then(|| color.clone());
      }
      if let Some(policy) = &request.maybe_join_policy {
        entry.join_policy = policy.clone();
      }
      if let Some(is_archived) = request.maybe_is_archived {
        entry.is_archived = is_archived;
      }
      Ok(entry.clone())
    })
  }

  pub(super) async fn answer_list_categories(
    &self,
    space: SpaceId,
  ) -> Result<ListCategoriesResponse, ApiError> {
    self.with(|state, _| {
      let mut categories: Vec<CategoryResponse> = state
        .categories
        .values()
        .filter(|category| category.space_id == space)
        .cloned()
        .collect();
      categories.sort_by_key(|category| category.position);
      Ok(ListCategoriesResponse { categories })
    })
  }

  pub(super) async fn answer_create_category(
    &self,
    space: SpaceId,
    request: &CreateCategoryRequest,
  ) -> Result<CategoryResponse, ApiError> {
    self.with(|state, _| {
      let id: CategoryId = state.next_id();
      let position = request
        .maybe_position
        .unwrap_or_else(|| i32::try_from(state.categories.len()).unwrap_or(i32::MAX));
      let category = CategoryResponse {
        id,
        space_id: space,
        name: request.name.clone(),
        position,
      };
      state.categories.insert(id, category.clone());
      Ok(category)
    })
  }

  pub(super) async fn answer_update_category(
    &self,
    space: SpaceId,
    category: CategoryId,
    request: &UpdateCategoryRequest,
  ) -> Result<CategoryResponse, ApiError> {
    self.with(|state, _| {
      let entry = state
        .categories
        .get_mut(&category)
        .filter(|entry| entry.space_id == space)
        .ok_or_else(|| ApiError::status(404, ErrorCode::CategoryNotFound, "no such category"))?;
      if let Some(name) = &request.maybe_name {
        entry.name = name.clone();
      }
      if let Some(position) = request.maybe_position {
        entry.position = position;
      }
      Ok(entry.clone())
    })
  }

  pub(super) async fn answer_delete_category(
    &self,
    space: SpaceId,
    category: CategoryId,
  ) -> Result<(), ApiError> {
    self.with(|state, _| match state.categories.get(&category) {
      Some(entry) if entry.space_id == space => {
        state.categories.remove(&category);
        Ok(())
      },
      _ => Err(ApiError::status(
        404,
        ErrorCode::CategoryNotFound,
        "no such category",
      )),
    })
  }

  pub(super) async fn answer_create_invite(
    &self,
    space: SpaceId,
    request: &CreateInviteRequest,
  ) -> Result<InviteResponse, ApiError> {
    self.with(|state, me| {
      let invite = InviteResponse {
        id: state.next_id(),
        space_id: space,
        email: request.email.clone(),
        role: request.role.clone(),
        channel_ids: request.channel_ids.clone(),
        sponsor_user_id: me,
        maybe_expires_at: request.maybe_expires_at,
        maybe_mail: None,
      };
      state.invites.push(invite.clone());
      state.invite_messages.push(request.maybe_message.clone());
      // Only the answer to creating tells what became of the e-mail, as on the server.
      Ok(InviteResponse {
        maybe_mail: Some(if state.does_invite_mail_fail {
          InviteMail::NotSent
        } else {
          InviteMail::Sent
        }),
        ..invite
      })
    })
  }

  pub(super) async fn answer_list_invites(
    &self,
    space: SpaceId,
  ) -> Result<teamcraft_proto::ListInvitesResponse, ApiError> {
    self.with(|state, _| {
      Ok(teamcraft_proto::ListInvitesResponse {
        invites: state
          .invites
          .iter()
          .filter(|invite| invite.space_id == space)
          .cloned()
          .collect(),
      })
    })
  }

  pub(super) async fn answer_resend_invite(
    &self,
    space: SpaceId,
    invite: teamcraft_proto::InviteId,
  ) -> Result<(), ApiError> {
    self.with(|state, _| {
      if state
        .invites
        .iter()
        .any(|candidate| candidate.id == invite && candidate.space_id == space)
      {
        Ok(())
      } else {
        Err(ApiError::status(404, ErrorCode::InviteNotFound, "no such invite"))
      }
    })
  }

  pub(super) async fn answer_delete_invite(
    &self,
    space: SpaceId,
    invite: teamcraft_proto::InviteId,
  ) -> Result<(), ApiError> {
    self.with(|state, _| {
      let before = state.invites.len();
      state
        .invites
        .retain(|candidate| !(candidate.id == invite && candidate.space_id == space));
      if state.invites.len() == before {
        return Err(ApiError::status(404, ErrorCode::InviteNotFound, "no such invite"));
      }
      Ok(())
    })
  }

  pub(super) async fn answer_update_space_member(
    &self,
    space: SpaceId,
    user: UserId,
    request: &teamcraft_proto::UpdateSpaceMemberRequest,
  ) -> Result<SpaceMemberResponse, ApiError> {
    self.with(|state, _| {
      let summary = state.user(user)?.clone();
      state.space_roles.insert((space, user), request.role.clone());
      Ok(SpaceMemberResponse {
        user: summary,
        role: request.role.clone(),
        maybe_expires_at: request.maybe_expires_at,
        maybe_sponsor_user_id: None,
      })
    })
  }

  pub(super) async fn answer_remove_space_member(
    &self,
    space: SpaceId,
    user: UserId,
  ) -> Result<(), ApiError> {
    self.with(|state, _| {
      state.user(user)?;
      state.space_roles.remove(&(space, user));
      state.space_outsiders.insert(user);
      Ok(())
    })
  }
}

impl State {
  /// The workspace's members group, made now with every member account if missing (`true`).
  pub(super) fn workspace_members_group(&mut self) -> (ConversationId, bool) {
    let existing = self
      .conversations
      .values()
      .find(|conversation| conversation.response.kind == ConversationKind::WorkspaceMembers);
    if let Some(conversation) = existing {
      return (conversation.response.id, false);
    }
    let members = self.workspace_calendar_members();
    let id = self.create_conversation(
      ConversationKind::WorkspaceMembers,
      None,
      None,
      HistoryPolicy::Full,
      &members,
    );
    self.publish(members, &GatewayEvent::ConversationUpdate { conversation_id: id });
    self.calendars.link_workspace_group(id);
    (id, true)
  }

  /// Space admins and server admins manage a space's team calendars (like the server's rights).
  pub(super) fn manages_space(&mut self, space: SpaceId, user: UserId) -> Result<bool, ApiError> {
    if self.admins.contains(&user) {
      return Ok(true);
    }
    let is_space_admin = self
      .space_members_answer(space)?
      .members
      .iter()
      .any(|member| member.user.id == user && member.role == SpaceRole::SpaceAdmin);
    Ok(is_space_admin)
  }

  pub(super) fn space_members_answer(
    &mut self,
    space: SpaceId,
  ) -> Result<ListSpaceMembersResponse, ApiError> {
    self.default_space_entry();
    if !self.spaces.contains_key(&space) {
      return Err(ApiError::status(404, ErrorCode::SpaceNotFound, "no such space"));
    }
    let members = self
      .users
      .values()
      .filter(|user| !self.space_outsiders.contains(&user.id))
      .map(|user| SpaceMemberResponse {
        user: user.clone(),
        role: self
          .space_roles
          .get(&(space, user.id))
          .cloned()
          .unwrap_or(SpaceRole::Member),
        maybe_expires_at: None,
        maybe_sponsor_user_id: None,
      })
      .collect();
    Ok(ListSpaceMembersResponse { members })
  }

  /// What `GET …/members` answers `me`.
  pub(super) fn members_answer(
    &self,
    conversation: ConversationId,
    me: UserId,
  ) -> Result<ListConversationMembersResponse, ApiError> {
    if self.broken_member_lists.contains(&conversation) {
      return Err(ApiError::Decode("fake server: unreadable member list".into()));
    }
    // Instance admins may list any conversation's members, like the server.
    let entry = if self.admins.contains(&me) {
      self.conversation(conversation)?
    } else {
      self.member_conversation(conversation, me)?
    };
    let members = entry
      .members
      .iter()
      .map(|(user, (role, _))| (*user, role.clone()))
      .collect::<Vec<_>>();
    let members = members
      .into_iter()
      .map(|(user, role)| {
        Ok(ConversationMemberResponse {
          user: self.user(user)?.clone(),
          role,
        })
      })
      .collect::<Result<_, ApiError>>()?;
    Ok(ListConversationMembersResponse { members })
  }

  /// The default space as an entry of `spaces`, created on first use.
  pub(super) fn default_space_entry(&mut self) {
    let id = self.space();
    if self.deleted_spaces.contains(&id) {
      return;
    }
    self.spaces.entry(id).or_insert_with(|| SpaceResponse {
      id,
      name: "Space A".into(),
      maybe_icon: None,
      maybe_color: None,
      maybe_description: None,
      maybe_image: None,
      join_policy: JoinPolicy::Open,
      is_archived: false,
      maybe_brand_id: None,
      maybe_my_role: Some(SpaceRole::Member),
      maybe_my_notifications: None,
      member_count: 0,
      can_add_members: false,
      can_invite_guests: false,
      can_manage_space: false,
      can_delete_space: false,
      deleted_channel_count: 0,
      can_create_channels: false,
    });
  }

  pub(super) fn space(&mut self) -> SpaceId {
    if let Some(space) = self.space {
      return space;
    }
    let space = self.next_id();
    self.space = Some(space);
    space
  }

  pub(super) fn conversation_mut(
    &mut self,
    conversation: ConversationId,
  ) -> Result<&mut Conversation, ApiError> {
    self
      .conversations
      .get_mut(&conversation)
      .ok_or_else(|| ApiError::status(404, ErrorCode::ChannelNotFound, "unknown conversation"))
  }

  pub(super) fn conversation(&self, conversation: ConversationId) -> Result<&Conversation, ApiError> {
    self
      .conversations
      .get(&conversation)
      .ok_or_else(|| ApiError::status(404, ErrorCode::ChannelNotFound, "unknown conversation"))
  }

  pub(super) fn users_sharing_conversation(&self, user: UserId) -> HashSet<UserId> {
    self
      .conversations
      .values()
      .filter(|conversation| conversation.members.contains_key(&user))
      .flat_map(|conversation| conversation.members.keys().copied())
      .collect()
  }

  pub(super) fn member_conversation(
    &self,
    conversation: ConversationId,
    me: UserId,
  ) -> Result<&Conversation, ApiError> {
    let found = self.conversation(conversation)?;
    if found.members.contains_key(&me) {
      Ok(found)
    } else {
      Err(ApiError::status(404, ErrorCode::ChannelNotFound, "not a member"))
    }
  }

  /// The conversation `me` may remove somebody from: as a member, or as a server admin (also in
  /// conversations they aren't in).
  /// Like the server's `purge_channel`: gone for everybody, and recorded for devices that are away.
  pub(super) fn delete_channel(
    &mut self,
    conversation: ConversationId,
    members: Vec<UserId>,
    maybe_signed_deletion: Option<SignedChannelDeletion>,
  ) {
    if let Some(removed) = self.conversations.remove(&conversation)
      && maybe_signed_deletion.is_some()
    {
      self.deleted_role_logs.insert(conversation, removed.role_log);
    }
    if let Some(signed) = &maybe_signed_deletion {
      self.deletion_signatures.insert(conversation, signed.clone());
    }
    for member in &members {
      self
        .deleted_conversations
        .entry(*member)
        .or_default()
        .push(conversation);
    }
    self.publish(
      members,
      &GatewayEvent::ConversationDelete {
        conversation_id: conversation,
        maybe_signed_deletion,
        maybe_signed_space_deletion: None,
      },
    );
  }

  /// A channel that goes with its space, with the space's signed deletion if it came with one.
  pub(super) fn delete_channel_of_space(
    &mut self,
    conversation: ConversationId,
    members: Vec<UserId>,
    maybe_signed_space_deletion: Option<SignedSpaceDeletion>,
  ) {
    self.conversations.remove(&conversation);
    if let Some(signed) = &maybe_signed_space_deletion {
      self
        .space_deletion_signatures
        .insert(conversation, signed.clone());
    }
    for member in &members {
      self
        .deleted_conversations
        .entry(*member)
        .or_default()
        .push(conversation);
    }
    self.publish(
      members,
      &GatewayEvent::ConversationDelete {
        conversation_id: conversation,
        maybe_signed_deletion: None,
        maybe_signed_space_deletion,
      },
    );
  }

  /// The conversation `me` takes `user` out of, with the server's rules by kind (`decide_removal`):
  /// an admin outside it sees channels and members groups, only an admin removes somebody from a
  /// members group and nobody leaves one, and other conversations are no channels.
  pub(super) fn removal_target(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    me: UserId,
  ) -> Result<&mut Conversation, ApiError> {
    if self.refusing_removals_by.contains(&me) {
      return Err(ApiError::status(
        403,
        ErrorCode::Forbidden,
        "may not remove members",
      ));
    }
    let is_admin = self.admins.contains(&me);
    let entry = self.conversation_mut(conversation)?;
    let kind = &entry.response.kind;
    let is_members_group = kind.is_members_group();
    let is_channel = *kind == ConversationKind::Channel;
    if !entry.members.contains_key(&me) && !(is_admin && (is_channel || is_members_group)) {
      return Err(ApiError::status(404, ErrorCode::ChannelNotFound, "not a member"));
    }
    let is_importer_leaving = user == me && entry.response.maybe_importer_user_id == Some(me);
    let is_removable = is_channel || is_importer_leaving || (is_members_group && user != me);
    if !is_removable {
      return Err(ApiError::status(
        400,
        ErrorCode::NotAChannel,
        "not allowed for DMs and group DMs",
      ));
    }
    if is_members_group && !is_admin {
      return Err(ApiError::status(
        403,
        ErrorCode::Forbidden,
        "missing permission manage_users",
      ));
    }
    Ok(entry)
  }

  pub(super) fn member_conversation_mut(
    &mut self,
    conversation: ConversationId,
    me: UserId,
  ) -> Result<&mut Conversation, ApiError> {
    match self.conversations.get_mut(&conversation) {
      Some(found) if found.members.contains_key(&me) => Ok(found),
      _ => Err(ApiError::status(404, ErrorCode::ChannelNotFound, "not a member")),
    }
  }

  /// The conversation if `me` is a member or a workspace admin (who may manage every channel).
  pub(super) fn actor_conversation_mut(
    &mut self,
    conversation: ConversationId,
    me: UserId,
  ) -> Result<&mut Conversation, ApiError> {
    let is_admin = self.admins.contains(&me);
    match self.conversations.get_mut(&conversation) {
      Some(found) if found.members.contains_key(&me) || is_admin => Ok(found),
      _ => Err(ApiError::status(404, ErrorCode::ChannelNotFound, "not a member")),
    }
  }

  pub(super) fn create_conversation(
    &mut self,
    kind: ConversationKind,
    maybe_space: Option<SpaceId>,
    maybe_name: Option<String>,
    history_policy: HistoryPolicy,
    members: &[UserId],
  ) -> ConversationId {
    let id = self.next_id();
    let floor = self.peek_id();
    let response = ConversationResponse {
      maybe_strict: None,
      id,
      maybe_space_id: maybe_space,
      kind,
      maybe_name,
      maybe_topic: None,
      maybe_description: None,
      visibility: ConversationVisibility::Private,
      history_policy,
      maybe_category_id: None,
      is_archived: false,
      moderation: ChannelModeration::default(),
      is_integration: false,
      contains_guests: false,
      maybe_organizer_user_id: None,
      maybe_meeting_id: None,
      maybe_my_permissions: None,
      maybe_importer_user_id: None,
      maybe_imported_through: None,
      maybe_inactivity: None,
      maybe_my_membership: None,
      participants: Vec::new(),
      maybe_image: None,
    };
    let members = members
      .iter()
      .map(|user| (*user, (ChannelRole::Member, floor)))
      .collect();
    self.conversations.insert(
      id,
      Conversation {
        response,
        members,
        epoch: 0,
        mls: Vec::new(),
        messages: Vec::new(),
        favorites: HashMap::new(),
        read_positions: HashMap::new(),
        delivered_positions: HashMap::new(),
        reactions_seen: HashMap::new(),
        thread_read_positions: HashMap::new(),
        pinned: HashSet::new(),
        ballot_boxes: BTreeMap::new(),
        maybe_group_info: None,
        strict_changes: Vec::new(),
        role_log: Vec::new(),
        maybe_anchored_founder: None,
      },
    );
    id
  }

  /// What `DELETE /admin/users/{id}` does: 1:1 DMs (and group DMs that would keep one other
  /// person) go, the user leaves every other conversation, their devices and keys go, and the
  /// account becomes a tombstone. Idempotent.
  pub(super) fn delete_user(&mut self, user: UserId) {
    let theirs: Vec<ConversationId> = self
      .conversations
      .iter()
      .filter(|(_, entry)| entry.members.contains_key(&user))
      .map(|(id, _)| *id)
      .collect();
    let mut co_members = BTreeSet::new();
    for conversation in theirs {
      let Some(entry) = self.conversations.get_mut(&conversation) else {
        continue;
      };
      entry.members.remove(&user);
      let remaining: Vec<UserId> = entry.members.keys().copied().collect();
      co_members.extend(remaining.iter().copied());
      let is_direct = matches!(
        entry.response.kind,
        ConversationKind::Dm | ConversationKind::Group
      );
      if is_direct && (entry.response.kind == ConversationKind::Dm || remaining.len() <= 1) {
        self.conversations.remove(&conversation);
        for other in &remaining {
          self
            .deleted_conversations
            .entry(*other)
            .or_default()
            .push(conversation);
        }
        self.publish(
          remaining,
          &GatewayEvent::ConversationDelete {
            conversation_id: conversation,
            maybe_signed_deletion: None,
            maybe_signed_space_deletion: None,
          },
        );
      } else {
        self.publish(
          remaining,
          &GatewayEvent::MembershipRemove {
            conversation_id: conversation,
            user_id: user,
          },
        );
      }
    }
    let devices: Vec<DeviceId> = self
      .devices
      .iter()
      .filter(|(_, device)| device.user == user)
      .map(|(id, _)| *id)
      .collect();
    for device in devices {
      self.devices.remove(&device);
      self.key_packages.remove(&device);
      self.publish(
        co_members.iter().copied(),
        &GatewayEvent::DeviceRemove {
          user_id: user,
          device_id: device,
        },
      );
    }
    self.identity_keys.remove(&user);
    self.key_bags.remove(&user);
    self.admins.remove(&user);
    if let Some(summary) = self.users.get_mut(&user) {
      summary.is_deactivated = true;
      summary.is_deleted = true;
      summary.display_name = "Deleted user".to_owned();
      summary.maybe_username = None;
    }
    let everyone: Vec<UserId> = self.users.keys().copied().collect();
    self.publish(everyone, &GatewayEvent::ProfileUpdate { user_id: user });
  }

  /// The members of a conversation (none for an unknown one).
  pub(super) fn member_ids(&self, conversation: ConversationId) -> Vec<UserId> {
    self
      .conversations
      .get(&conversation)
      .map(|entry| entry.members.keys().copied().collect())
      .unwrap_or_default()
  }
}

pub(super) fn privacy_of(state: &State, user: UserId) -> teamcraft_proto::PrivacyResponse {
  teamcraft_proto::PrivacyResponse {
    last_seen: if state.hidden_last_seen.contains(&user) {
      teamcraft_proto::LastSeenVisibility::Nobody
    } else {
      teamcraft_proto::LastSeenVisibility::Everyone
    },
    is_last_seen_available: true,
  }
}

/// The server's rule (`authorize_removal`): the last admin of an active channel with others in it
/// hands the role on first; leaving an archived channel is always allowed.
pub(super) fn refuse_last_admin(entry: &Conversation, user: UserId, me: UserId) -> Result<(), ApiError> {
  let is_admin = |role: &ChannelRole| *role == ChannelRole::Admin;
  let is_last_admin = entry.members.get(&user).is_some_and(|(role, _)| is_admin(role))
    && entry.members.values().filter(|(role, _)| is_admin(role)).count() <= 1;
  let is_leaving_archived = user == me && entry.response.is_archived;
  if entry.response.kind == ConversationKind::Channel
    && is_last_admin
    && entry.members.len() > 1
    && !is_leaving_archived
  {
    return Err(ApiError::status(
      409,
      ErrorCode::LastChannelAdmin,
      "make another member channel admin first, or delete the channel",
    ));
  }
  Ok(())
}

/// The server's rule: only the last member of a private channel that wasn't imported deletes it.
pub(super) fn last_member_step(entry: &Conversation, me: UserId) -> LastMemberStep {
  let response = &entry.response;
  let deletes = entry.members.len() == 1
    && entry.members.contains_key(&me)
    && response.kind == ConversationKind::Channel
    && response.visibility == ConversationVisibility::Private
    && response.maybe_imported_through.is_none()
    && response.maybe_importer_user_id.is_none();
  if deletes {
    LastMemberStep::Deletes
  } else {
    LastMemberStep::Stays
  }
}

pub(super) fn last_member_refusal() -> ApiError {
  ApiError::status(409, ErrorCode::LastMember, "leaving deletes this channel")
}

/// What the server reads of a signed deletion.
pub(super) fn fake_deletion_document(
  signed: &SignedChannelDeletion,
) -> Result<ChannelDeletionDocument, ApiError> {
  serde_json::from_slice(signed.payload.as_slice())
    .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "not a deletion document"))
}
