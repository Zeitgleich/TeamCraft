//! The fake server's roles, signed logs and administration.

use std::collections::BTreeSet;

use teamcraft_proto::{
  AcknowledgeSponsorshipsRequest, AdminJoinRequestChange, AdminJoinRequestResponse,
  AppendWorkspaceLogRequest, AuditEntryResponse, Base64Bytes, ChannelRole, ConversationId, ConversationKind,
  ConversationMemberResponse, ConversationResponse, ConversationVisibility, DeviceId, ErrorCode,
  ExpiringGuestResponse, ExtendGuestRequest, GatewayEvent, HistoryPolicy, Id, ListAuditQuery,
  ListAuditResponse, ListExpiringGuestsResponse, ListWorkspaceLogQuery, ListWorkspaceLogResponse,
  MessageResponse, NewSponsorshipResponse, PERSONAL_DATA_VERSION, PersonalAccount, PersonalDataResponse,
  Role, SpaceId, UnixMillis, UserGroupRoster, UserId, WorkspaceLogEntryResponse, WorkspaceLogKind,
};

use super::{
  ADMIN_JOIN_REQUEST_MS, FakeJoinRequest, FakeJoinState, FakeLeaver, FakeServer, FakeServerApi, PAGE_SIZE,
  State, WorkspaceLogFailure,
};
use crate::api::{ApiError, ServerApi};

impl FakeServer {
  /// The identity provider deactivated `user` `deactivated_for_secs` ago, like the sync does:
  /// deactivated, listed as a leaver while they are in a conversation, and admins are told.
  pub fn deactivate_leaver(&self, user: UserId, deactivated_for_secs: u64) {
    self.deactivate_user(user);
    let mut state = self.lock();
    state.leavers.insert(
      user,
      FakeLeaver {
        deactivated_for_secs,
        maybe_claim: None,
      },
    );
    let admins: Vec<UserId> = state.admins.iter().copied().collect();
    state.publish(admins, &GatewayEvent::LeaverUpdate);
  }

  /// Time passes for a leaver's grace: the server's clock, which the apps judge it by.
  pub fn age_leaver(&self, user: UserId, deactivated_for_secs: u64) {
    if let Some(leaver) = self.lock().leavers.get_mut(&user) {
      leaver.deactivated_for_secs = deactivated_for_secs;
    }
  }

  /// Another device holds a claim on the leaver.
  pub fn claim_leaver_elsewhere(&self, user: UserId, device: DeviceId) {
    if let Some(leaver) = self.lock().leavers.get_mut(&user) {
      leaver.maybe_claim = Some(device);
    }
  }

  /// Whether `user` is still listed as a leaver (not yet removed from all chats).
  pub fn is_listed_leaver(&self, user: UserId) -> bool {
    self.lock().leavers.contains_key(&user)
  }

  /// How many times `user` was claimed.
  pub fn leaver_claims(&self, user: UserId) -> u32 {
    self.lock().leaver_claims.get(&user).copied().unwrap_or(0)
  }

  /// While set, the server answers this user's REST calls with 403 and refuses the gateway
  /// handshake, both `no_teamcraft_role`: the last role was taken away in the identity provider.
  pub fn set_without_role(&self, user: UserId, is_without_role: bool) {
    let mut state = self.lock();
    if is_without_role {
      state.roleless_users.insert(user);
    } else {
      state.roleless_users.remove(&user);
    }
  }

  /// Makes reads of the channel's role log answer 503 (or work again).
  pub fn fail_role_log(&self, conversation: ConversationId, is_failing: bool) {
    let mut state = self.lock();
    if is_failing {
      state.failing_role_logs.insert(conversation);
    } else {
      state.failing_role_logs.remove(&conversation);
    }
  }

  /// Shows `reader` the channel's role log only up to `last_shown`, as a server holding back a
  /// demotion from them would (e2ee.md §4.6.3).
  pub fn withhold_role_log(&self, reader: UserId, conversation: ConversationId, last_shown: u64) {
    self
      .lock()
      .withheld_role_logs
      .insert((reader, conversation), last_shown);
  }

  /// Shows `reader` the workspace roster only up to `last_shown` (`None`: all of it again), as a
  /// server holding back a promotion from one device would (e2ee.md §4.6.2, "Epoch conflicts and
  /// convergence").
  pub fn withhold_roster(&self, reader: UserId, maybe_last_shown: Option<u64>) {
    let mut state = self.lock();
    match maybe_last_shown {
      Some(last_shown) => state.withheld_rosters.insert(reader, last_shown),
      None => state.withheld_rosters.remove(&reader),
    };
  }

  /// The next append to a role log answers 409, as if another admin got there first.
  pub fn conflict_next_role_append(&self) {
    self.lock().is_next_role_append_in_conflict = true;
  }

  /// How many requests read the channel's role log so far.
  pub fn role_log_reads(&self, conversation: ConversationId) -> usize {
    self
      .lock()
      .role_log_reads
      .get(&conversation)
      .copied()
      .unwrap_or(0)
  }

  /// How many requests read the workspace log of `kind` so far.
  pub fn workspace_log_reads(&self, kind: &WorkspaceLogKind) -> usize {
    let state = self.lock();
    match kind {
      WorkspaceLogKind::Roster => state.roster_log_reads,
      WorkspaceLogKind::Policy => state.policy_log_reads,
      _ => 0,
    }
  }

  /// Shows the roster log only up to `version` until the next read of any channel's role log, as if
  /// the newer entries were published right after the device began its pass.
  pub fn publish_roster_on_next_role_log_read(&self, version: u64) {
    self.lock().maybe_roster_shown_until_role_log_read = Some(version);
  }

  /// Makes reads of the workspace logs answer 503 (`None`: work again).
  pub fn fail_workspace_log(&self, maybe_failure: Option<WorkspaceLogFailure>) {
    self.lock().failing_workspace_log = maybe_failure;
  }

  /// Answers the channel role log with 404 while `is_lacking`, like a server from before signed
  /// channel roles (issue #380).
  pub fn set_role_log_lacking(&self, is_lacking: bool) {
    self.lock().lacks_role_log = is_lacking;
  }

  /// While set, this user's REST calls fail but the gateway still connects (REST timing out
  /// behind a flaky proxy, or the sync after `ready` being cut off).
  /// Adds an entry to `user`'s security log, as the server records what happened to an account.
  pub fn add_security_log_entry(&self, user: UserId, action: &str) {
    let mut state = self.lock();
    let id = state.next_id();
    let created_at = state.now_ms();
    state
      .security_logs
      .entry(user)
      .or_default()
      .push(AuditEntryResponse {
        id,
        maybe_actor_user_id: None,
        action: action.to_owned(),
        maybe_target_kind: Some("user".into()),
        maybe_target_id: Some(user.to_string()),
        detail: "{}".into(),
        created_at: teamcraft_proto::UnixMillis(created_at),
      });
  }

  /// The ID token `user`'s app holds now, as if it just refreshed.
  pub fn set_provider_token(&self, user: UserId, token: impl Into<String>) {
    self.lock().provider_tokens.insert(user, token.into());
  }

  /// The access token `user`'s app holds now.
  pub fn set_provider_access_token(&self, user: UserId, token: impl Into<String>) {
    self.lock().provider_access_tokens.insert(user, token.into());
  }

  /// What `user` published last.
  pub fn role_evidence_of(&self, user: UserId) -> Option<String> {
    self.lock().role_evidence.get(&user).cloned()
  }

  /// The attestation the server holds for `user`'s identity key.
  pub fn identity_attestation_of(&self, user: UserId) -> Option<String> {
    self
      .lock()
      .identity_keys
      .get(&user)
      .and_then(|key| key.maybe_attestation.clone())
  }

  /// Hands out `maybe_token` as the attestation of `user`'s identity key: what a hostile server can do.
  pub fn set_identity_attestation(&self, user: UserId, maybe_token: Option<String>) {
    if let Some(key) = self.lock().identity_keys.get_mut(&user) {
      key.maybe_attestation = maybe_token;
    }
  }

  /// Answers `PUT /me/identity-key/attestation` with 404, like a server from before it.
  pub fn lack_attestation_endpoint(&self, is_lacking: bool) {
    self.lock().lacks_attestation_endpoint = is_lacking;
  }

  /// How often apps attached an attestation to their identity key.
  pub fn attestation_uploads(&self) -> usize {
    self.lock().attestation_uploads
  }

  /// Puts a token in the owners' list as if `user` had published it, with this key: what a hostile
  /// server can do.
  pub fn forge_role_evidence(&self, user: UserId, token: impl Into<String>, public_key: Vec<u8>) {
    self
      .lock()
      .forged_role_evidence
      .push(teamcraft_proto::RoleEvidenceEntry {
        user_id: user,
        token: token.into(),
        public_key: Base64Bytes::new(public_key),
      });
  }

  /// The server keeps this expired access token of `user`, seen on a request of theirs.
  pub fn add_role_loss(&self, user: UserId, token: impl Into<String>) {
    self.lock().role_losses.push(teamcraft_proto::RoleLossEntry {
      user_id: user,
      token: token.into(),
    });
  }

  /// The server reports these people's roles gone.
  pub fn set_withdrawn_roles(&self, withdrawn: Vec<teamcraft_proto::WithdrawnRole>) {
    self.lock().withdrawn_roles = withdrawn;
  }

  /// Forgets everything published: what a server that holds evidence back shows.
  pub fn clear_role_evidence(&self) {
    let mut state = self.lock();
    state.role_evidence.clear();
    state.forged_role_evidence.clear();
  }

  /// The server pretends no roster or policy was ever signed.
  pub fn clear_workspace_logs(&self) {
    let mut state = self.lock();
    state.log_mut(&WorkspaceLogKind::Roster).clear();
    state.log_mut(&WorkspaceLogKind::Policy).clear();
  }

  pub fn workspace_log_len(&self, kind: &WorkspaceLogKind) -> usize {
    self.lock().log_mut(kind).len()
  }

  /// What `GET /guests/expiring` lists, for any caller.
  pub fn set_expiring_guests(&self, guests: Vec<ExpiringGuestResponse>) {
    self.lock().expiring_guests = guests;
  }

  /// Guests any caller became the sponsor of.
  pub fn set_new_sponsorships(&self, sponsorships: Vec<NewSponsorshipResponse>) {
    self.lock().new_sponsorships = sponsorships;
  }

  /// A malicious server makes up a request of `user` to join `conversation`, whatever it is, shows
  /// it to `recipients` (and tells them) and lets any of them "approve" it.
  pub fn plant_admin_join_request(&self, conversation: ConversationId, user: UserId, recipients: &[UserId]) {
    let mut state = self.lock();
    let mut request = FakeJoinRequest::open(state.now_ms());
    request.planted_for = recipients.iter().copied().collect();
    state.admin_join_requests.insert((conversation, user), request);
    state.publish(
      recipients.iter().copied(),
      &GatewayEvent::AdminJoinRequestUpdate {
        conversation_id: conversation,
        user_id: user,
        change: AdminJoinRequestChange::Requested,
      },
    );
  }

  /// Grants a user the server-side admin permissions (adding people to channels they're not in,
  /// posting admin proposals).
  pub fn set_admin(&self, user: UserId) {
    self.lock().admins.insert(user);
  }

  /// An entry the server puts into a channel's role log without any check: a hostile server, or
  /// a client that skipped them. Returns its version.
  pub fn plant_role_log_entry(
    &self,
    conversation: ConversationId,
    payload: Vec<u8>,
    signature: Vec<u8>,
  ) -> u64 {
    let mut state = self.lock();
    let created_at = UnixMillis(state.next_id::<UserId>().snowflake().unix_millis());
    let Some(entry) = state.conversations.get_mut(&conversation) else {
      return 0;
    };
    let version = entry.role_log.len() as u64 + 1;
    entry.role_log.push(teamcraft_proto::ChannelRoleLogEntryResponse {
      version,
      payload: Base64Bytes::new(payload),
      signature: Base64Bytes::new(signature),
      maybe_signer_device_id: None,
      created_at,
    });
    version
  }

  /// The channel's role log as stored.
  pub fn role_log(&self, conversation: ConversationId) -> Vec<teamcraft_proto::ChannelRoleLogEntryResponse> {
    self
      .lock()
      .conversations
      .get(&conversation)
      .map(|entry| entry.role_log.clone())
      .unwrap_or_default()
  }

  /// Sets a member's role on the server alone, as an older client or a hostile server would: no
  /// signed entry goes with it.
  pub fn set_channel_role_unsigned(&self, conversation: ConversationId, user: UserId, role: ChannelRole) {
    if let Some(entry) = self.lock().conversations.get_mut(&conversation)
      && let Some(held) = entry.members.get_mut(&user)
    {
      held.0 = role;
    }
  }

  /// The groups the server answers `GET /user-groups/rosters` with from now on.
  pub fn set_user_groups(&self, groups: Vec<UserGroupRoster>) {
    self.lock().user_groups = groups;
  }

  /// Like a guest's: the groups are refused from now on.
  /// The admins and owners the rosters announce as `@admins` (empty: switched off).
  pub fn set_admin_ids(&self, admins: Vec<UserId>) {
    self.lock().admin_ids = admins;
  }

  pub fn refuse_user_groups_to(&self, user: UserId) {
    self.lock().user_groups_refused.insert(user);
  }

  /// Appends a log entry without any checks, as a compromised server could.
  pub fn inject_workspace_entry(&self, kind: WorkspaceLogKind, payload: Vec<u8>, signature: Vec<u8>) {
    let mut state = self.lock();
    let log = state.log_mut(&kind);
    let version = log.len() as u64 + 1;
    log.push(WorkspaceLogEntryResponse {
      kind: kind.clone(),
      version,
      payload: Base64Bytes::new(payload),
      signature: Base64Bytes::new(signature),
      maybe_signer_device_id: None,
      created_at: UnixMillis(i64::try_from(version).unwrap_or(0)),
    });
    let everyone: Vec<UserId> = state.users.keys().copied().collect();
    state.publish(everyone, &GatewayEvent::WorkspaceUpdate { kind, version });
  }
}

impl FakeServerApi {
  pub(super) async fn answer_expiring_guests(&self) -> Result<ListExpiringGuestsResponse, ApiError> {
    let state = self.server.lock();
    Ok(ListExpiringGuestsResponse {
      guests: state.expiring_guests.clone(),
      new_sponsorships: state.new_sponsorships.clone(),
    })
  }

  pub(super) async fn answer_acknowledge_sponsorships(
    &self,
    request: &AcknowledgeSponsorshipsRequest,
  ) -> Result<(), ApiError> {
    let mut state = self.server.lock();
    state
      .new_sponsorships
      .retain(|entry| entry.handed_over_at.0 > request.through.0);
    Ok(())
  }

  pub(super) async fn answer_extend_guest(
    &self,
    space: SpaceId,
    user: UserId,
    request: &ExtendGuestRequest,
  ) -> Result<(), ApiError> {
    let mut state = self.server.lock();
    state
      .expiring_guests
      .iter_mut()
      .filter(|guest| guest.space_id == space && guest.user.id == user)
      .for_each(|guest| guest.expires_at = request.expires_at);
    Ok(())
  }

  pub(super) async fn answer_admin_join_requests(&self) -> Result<Vec<AdminJoinRequestResponse>, ApiError> {
    self.with(|state, me| {
      let mut requests = Vec::new();
      for ((conversation, user), request) in &state.admin_join_requests {
        let Some(entry) = state.conversations.get(conversation) else {
          continue;
        };
        let is_owner = entry
          .members
          .get(&me)
          .is_some_and(|(role, _)| *role == ChannelRole::Admin);
        let is_shown = *user == me || is_owner || request.planted_for.contains(&me);
        if request.state == FakeJoinState::Open && is_shown && !entry.members.contains_key(user) {
          requests.push(state.admin_join_response(*conversation, *user, request.requested_at)?);
        }
      }
      Ok(requests)
    })
  }

  pub(super) async fn answer_request_admin_join(
    &self,
    conversation: ConversationId,
  ) -> Result<AdminJoinRequestResponse, ApiError> {
    self.with(|state, me| {
      if !state.admins.contains(&me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "admins only"));
      }
      let entry = state.conversation(conversation)?;
      if entry.response.visibility != ConversationVisibility::Private || entry.members.contains_key(&me) {
        return Err(ApiError::status(409, ErrorCode::Conflict, "nothing to ask for"));
      }
      let key = (conversation, me);
      match state.admin_join_requests.get(&key).map(|request| request.state) {
        Some(FakeJoinState::Open) => {},
        Some(FakeJoinState::Declined | FakeJoinState::Withdrawn) => {
          return Err(ApiError::status(
            409,
            ErrorCode::AdminJoinRequestTooSoon,
            "asked recently",
          ));
        },
        Some(FakeJoinState::Approved) | None => {
          let request = FakeJoinRequest::open(state.now_ms());
          state.admin_join_requests.insert(key, request);
          state.publish_admin_join(conversation, me, AdminJoinRequestChange::Requested);
        },
      }
      let requested_at = state.admin_join_requests[&key].requested_at;
      state.admin_join_response(conversation, me, requested_at)
    })
  }

  pub(super) async fn answer_approve_admin_join(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<ConversationMemberResponse, ApiError> {
    self.with(|state, me| {
      let key = (conversation, user);
      let is_planted_for_me = state
        .admin_join_requests
        .get(&key)
        .is_some_and(|request| request.planted_for.contains(&me));
      // A planted request: the malicious server lets anybody "approve" it.
      if !is_planted_for_me {
        state.require_channel_owner(conversation, me)?;
      }
      let summary = state.user(user)?.clone();
      let answer = ConversationMemberResponse {
        user: summary.clone(),
        role: ChannelRole::Member,
      };
      match state.admin_join_requests.get_mut(&key) {
        Some(request) if request.state == FakeJoinState::Open => {
          request.state = FakeJoinState::Approved;
          request.maybe_decided_by = Some(me);
        },
        // This owner's retry: answered again, nothing changes.
        Some(request) if request.state == FakeJoinState::Approved && request.maybe_decided_by == Some(me) => {
          return Ok(answer);
        },
        _ => {
          return Err(ApiError::status(
            404,
            ErrorCode::AdminJoinRequestNotFound,
            "no open request",
          ));
        },
      }
      let floor = state.peek_id();
      let entry = state.conversation_mut(conversation)?;
      if entry.members.insert(user, (ChannelRole::Member, floor)).is_none() {
        let members: Vec<UserId> = entry.members.keys().copied().collect();
        state.publish(
          members,
          &GatewayEvent::MembershipAdd {
            conversation_id: conversation,
            user: summary,
          },
        );
      }
      state.publish_admin_join(conversation, user, AdminJoinRequestChange::Approved);
      Ok(answer)
    })
  }

  pub(super) async fn answer_close_admin_join(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let (closed, change) = if user == me {
        (FakeJoinState::Withdrawn, AdminJoinRequestChange::Withdrawn)
      } else {
        state.require_channel_owner(conversation, me)?;
        (FakeJoinState::Declined, AdminJoinRequestChange::Declined)
      };
      if let Some(request) = state
        .admin_join_requests
        .get_mut(&(conversation, user))
        .filter(|request| request.state == FakeJoinState::Open)
      {
        request.state = closed;
        request.maybe_decided_by = Some(me);
        state.publish_admin_join(conversation, user, change);
      }
      Ok(())
    })
  }

  pub(super) async fn answer_admin_channels_of(&self, user: UserId) -> Result<Vec<ConversationId>, ApiError> {
    self.with(|state, me| {
      if !state.admins.contains(&me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "administrators only"));
      }
      Ok(
        state
          .conversations
          .iter()
          // Like the server's list of one person: the members groups too (docs/calendar.md §9.3).
          .filter(|(_, entry)| {
            (entry.response.kind == ConversationKind::Channel || entry.response.kind.is_members_group())
              && entry.members.contains_key(&user)
          })
          .map(|(id, _)| *id)
          .collect(),
      )
    })
  }

  pub(super) async fn answer_admin_remove_leaver_from_chats(&self, user: UserId) -> Result<(), ApiError> {
    if !self.server.lock().leavers.contains_key(&user) {
      return Err(ApiError::status(409, ErrorCode::Conflict, "no longer a leaver"));
    }
    self.admin_remove_from_chats(user).await
  }

  pub(super) async fn answer_admin_list_leavers(
    &self,
    query: &teamcraft_proto::ListLeaversQuery,
  ) -> Result<teamcraft_proto::ListLeaversResponse, ApiError> {
    self.with(|state, me| {
      if !state.admins.contains(&me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "administrators only"));
      }
      let page = usize::try_from(teamcraft_proto::LEAVERS_PAGE_SIZE).unwrap_or(usize::MAX);
      let leavers: Vec<teamcraft_proto::Leaver> = state
        .leavers
        .iter()
        .filter(|(user, _)| query.maybe_after.is_none_or(|after| **user > after))
        .take(page)
        .map(|(user, leaver)| teamcraft_proto::Leaver {
          user_id: *user,
          deactivated_for_secs: leaver.deactivated_for_secs,
          is_claimed: leaver
            .maybe_claim
            .is_some_and(|claim| Some(claim) != query.maybe_device_id),
        })
        .collect();
      let maybe_next = (leavers.len() == page)
        .then(|| leavers.last().map(|leaver| leaver.user_id))
        .flatten();
      Ok(teamcraft_proto::ListLeaversResponse { leavers, maybe_next })
    })
  }

  pub(super) async fn answer_admin_claim_leaver(
    &self,
    user: UserId,
    request: &teamcraft_proto::ClaimLeaverRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      if !state.admins.contains(&me) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "administrators only"));
      }
      let Some(leaver) = state.leavers.get_mut(&user) else {
        return Err(ApiError::status(404, ErrorCode::UserNotFound, "not a leaver"));
      };
      if leaver.maybe_claim.is_some_and(|claim| claim != request.device_id) {
        return Err(ApiError::status(
          409,
          ErrorCode::LeaverClaimed,
          "claimed by another device",
        ));
      }
      leaver.maybe_claim = Some(request.device_id);
      *state.leaver_claims.entry(user).or_default() += 1;
      Ok(())
    })
  }

  pub(super) async fn answer_admin_remove_from_chats(&self, user: UserId) -> Result<(), ApiError> {
    let me = self.user;
    if !self.server.lock().admins.contains(&me) {
      return Err(ApiError::status(403, ErrorCode::Forbidden, "administrators only"));
    }
    self.server.lock().leavers.remove(&user);
    let conversations: Vec<ConversationId> = self
      .server
      .lock()
      .conversations
      .iter()
      .filter(|(_, entry)| entry.members.contains_key(&user))
      .map(|(id, _)| *id)
      .collect();
    for conversation in conversations {
      self.server.remove_member_as_admin(conversation, user);
    }
    Ok(())
  }

  pub(super) async fn answer_admin_delete_user(&self, user: UserId) -> Result<(), ApiError> {
    let me = self.user;
    let mut state = self.server.lock();
    if !state.admins.contains(&me) {
      return Err(ApiError::status(403, ErrorCode::Forbidden, "administrators only"));
    }
    if user == me {
      return Err(ApiError::status(
        409,
        ErrorCode::CannotDeleteSelf,
        "admins can't delete their own account",
      ));
    }
    state.delete_user(user);
    Ok(())
  }

  pub(super) async fn answer_admin_assign_channel_owner(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<(), ApiError> {
    let me = self.user;
    let mut state = self.server.lock();
    if !state.admins.contains(&me) {
      return Err(ApiError::status(403, ErrorCode::Forbidden, "administrators only"));
    }
    let entry = state.conversation_mut(conversation)?;
    let Some(held) = entry.members.get_mut(&user) else {
      return Err(ApiError::status(
        409,
        ErrorCode::Conflict,
        "the new owner must be an active member of the channel",
      ));
    };
    held.0 = ChannelRole::Admin;
    Ok(())
  }

  pub(super) async fn answer_provision_users(
    &self,
    request: &teamcraft_proto::ProvisionUsersRequest,
  ) -> Result<teamcraft_proto::ProvisionUsersResponse, ApiError> {
    self.with(|state, _| {
      let users = request
        .usernames
        .iter()
        .map(|username| {
          let maybe_id = state
            .users
            .values()
            .find(|user| user.maybe_username.as_deref() == Some(username.as_str()))
            .map(|user| user.id);
          teamcraft_proto::ProvisionedUser {
            username: username.clone(),
            maybe_user_id: maybe_id,
            status: if maybe_id.is_some() {
              teamcraft_proto::ProvisionStatus::Existing
            } else {
              teamcraft_proto::ProvisionStatus::NotFound
            },
          }
        })
        .collect();
      Ok(teamcraft_proto::ProvisionUsersResponse { users })
    })
  }

  pub(super) async fn answer_import_dm(
    &self,
    request: &teamcraft_proto::ImportDmRequest,
  ) -> Result<ConversationResponse, ApiError> {
    self.with(|state, me| {
      let participants: BTreeSet<UserId> = request.participants.iter().copied().collect();
      for user in &participants {
        state.user(*user)?;
      }
      let maybe_existing = state
        .conversations
        .iter()
        .find(|(_, conversation)| {
          conversation.response.kind == ConversationKind::Dm
            && conversation
              .response
              .participants
              .iter()
              .map(|user| user.id)
              .collect::<BTreeSet<_>>()
              == participants
        })
        .map(|(id, _)| *id);
      let id = match maybe_existing {
        Some(id) => id,
        None => {
          let members: Vec<UserId> = participants.iter().copied().collect();
          let id = state.create_conversation(ConversationKind::Dm, None, None, HistoryPolicy::Full, &members);
          let summaries = members
            .iter()
            .map(|user| state.user(*user).cloned())
            .collect::<Result<Vec<_>, _>>()?;
          if let Some(conversation) = state.conversations.get_mut(&id) {
            conversation.response.participants = summaries;
          }
          id
        },
      };
      let floor = state.peek_id();
      let conversation = state
        .conversations
        .get_mut(&id)
        .ok_or_else(|| ApiError::status(404, ErrorCode::ChannelNotFound, "unknown conversation"))?;
      conversation
        .members
        .entry(me)
        .or_insert((ChannelRole::Member, floor));
      conversation.response.maybe_importer_user_id = Some(me);
      let told: Vec<UserId> = conversation.members.keys().copied().collect();
      state.publish(told, &GatewayEvent::ConversationUpdate { conversation_id: id });
      Ok(state.conversation(id)?.view(me))
    })
  }

  pub(super) async fn answer_import_messages(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::ImportMessagesRequest,
  ) -> Result<teamcraft_proto::ImportMessagesResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, request.device_id)?;
      // Like the server: one sequence for every conversation.
      let mut maybe_last = state
        .conversations
        .values()
        .flat_map(|entry| entry.messages.iter())
        .filter(|stored| stored.id.snowflake().worker() == teamcraft_proto::IMPORT_WORKER)
        .map(|stored| stored.id)
        .max();
      let entry = state.member_conversation_mut(conversation, me)?;
      let mut stored = Vec::new();
      for message in &request.messages {
        if let Some(existing) = entry
          .messages
          .iter()
          .find(|stored| stored.client_message_id == message.client_message_id)
        {
          stored.push(teamcraft_proto::ImportedMessageId {
            client_message_id: message.client_message_id,
            id: existing.id,
          });
          continue;
        }
        let id = teamcraft_proto::next_import_id(maybe_last)
          .ok_or_else(|| ApiError::status(409, ErrorCode::ImportWindowFull, "no room"))?;
        maybe_last = Some(id);
        let response = MessageResponse {
          id,
          client_message_id: message.client_message_id,
          conversation_id: conversation,
          sender_user_id: me,
          sender_device_id: request.device_id,
          maybe_thread_id: message.maybe_thread_id,
          mentioned_user_ids: Vec::new(),
          is_urgent: false,
          content_key_id: message.content_key_id.clone(),
          ciphertext: message.ciphertext.clone(),
        };
        let at = entry.messages.partition_point(|stored| stored.id < id);
        entry.messages.insert(at, response);
        stored.push(teamcraft_proto::ImportedMessageId {
          client_message_id: message.client_message_id,
          id,
        });
      }
      Ok(teamcraft_proto::ImportMessagesResponse { messages: stored })
    })
  }

  pub(super) async fn answer_set_import_member_state(
    &self,
    conversation: ConversationId,
    user: UserId,
    request: &teamcraft_proto::ImportMemberStateRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let entry = state.member_conversation_mut(conversation, me)?;
      if let Some(read) = request.maybe_read_through {
        let position = entry.read_positions.entry(user).or_insert(read);
        *position = (*position).max(read);
      }
      if request.is_favorite {
        entry.favorites.insert(user, true);
      }
      Ok(())
    })
  }

  pub(super) async fn answer_finish_import(&self, conversation: ConversationId) -> Result<(), ApiError> {
    self.with(|state, me| {
      let entry = state.member_conversation_mut(conversation, me)?;
      entry.response.maybe_imported_through = entry
        .messages
        .iter()
        .filter(|stored| stored.id.snowflake().worker() == teamcraft_proto::IMPORT_WORKER)
        .map(|stored| stored.id)
        .max();
      let told: Vec<UserId> = entry.members.keys().copied().collect();
      state.publish(
        told,
        &GatewayEvent::ConversationUpdate {
          conversation_id: conversation,
        },
      );
      Ok(())
    })
  }

  pub(super) async fn answer_admin_space_names(&self) -> Result<Vec<(SpaceId, String)>, ApiError> {
    self.with(|state, _| {
      state.default_space_entry();
      Ok(
        state
          .spaces
          .values()
          .map(|space| (space.id, space.name.clone()))
          .collect(),
      )
    })
  }

  pub(super) async fn answer_admin_channel_names(
    &self,
    space: SpaceId,
  ) -> Result<Vec<(ConversationId, Option<String>)>, ApiError> {
    self.with(|state, _| {
      Ok(
        state
          .conversations
          .iter()
          .filter(|(_, entry)| entry.response.maybe_space_id == Some(space))
          .map(|(id, entry)| (*id, entry.response.maybe_name.clone()))
          .collect(),
      )
    })
  }

  pub(super) async fn answer_admin_find_user(&self, username: &str) -> Result<Option<UserId>, ApiError> {
    self.with(|state, _| {
      Ok(
        state
          .users
          .values()
          .find(|user| user.maybe_username.as_deref() == Some(username))
          .map(|user| user.id),
      )
    })
  }

  pub(super) async fn answer_personal_data(&self) -> Result<PersonalDataResponse, ApiError> {
    let spaces = self.list_spaces().await?.spaces;
    let conversations = self.list_conversations().await?.conversations;
    self.with(|state, me| {
      let user = state.user(me)?;
      Ok(PersonalDataResponse {
        version: PERSONAL_DATA_VERSION,
        generated_at: teamcraft_proto::UnixMillis(state.now_ms()),
        account: PersonalAccount {
          id: me,
          maybe_username: user.maybe_username.clone(),
          display_name: user.display_name.clone(),
          kind: user.kind.clone(),
          role: Role::Member,
          maybe_organization: user.maybe_organization.clone(),
          created_at: teamcraft_proto::UnixMillis(0),
          is_deactivated: user.is_deactivated,
        },
        maybe_profile: None,
        maybe_privacy: None,
        maybe_notification_settings: None,
        maybe_email_digest: None,
        maybe_holiday_region: None,
        devices: Vec::new(),
        spaces,
        conversations,
        scheduled_messages: Vec::new(),
        maybe_key_bag: None,
      })
    })
  }

  pub(super) async fn answer_security_log(
    &self,
    query: &ListAuditQuery,
  ) -> Result<ListAuditResponse, ApiError> {
    self.with(|state, me| {
      let limit = query
        .maybe_limit
        .map_or(PAGE_SIZE, |limit| limit as usize)
        .clamp(1, PAGE_SIZE);
      let newest_first: Vec<&AuditEntryResponse> = state
        .security_logs
        .get(&me)
        .map(|entries| entries.iter().rev().collect())
        .unwrap_or_default();
      let selected: Vec<AuditEntryResponse> = newest_first
        .into_iter()
        .filter(|entry| query.maybe_before.is_none_or(|before| entry.id < before))
        .take(limit + 1)
        .cloned()
        .collect();
      let has_more = selected.len() > limit;
      Ok(ListAuditResponse {
        entries: selected.into_iter().take(limit).collect(),
        has_more,
      })
    })
  }

  pub(super) fn answer_provider_tokens(&self) -> Option<super::ProviderTokens> {
    let state = self.server.lock();
    state
      .provider_tokens
      .get(&self.user)
      .map(|id_token| super::ProviderTokens {
        id_token: id_token.clone(),
        access_token: state
          .provider_access_tokens
          .get(&self.user)
          .cloned()
          .unwrap_or_else(|| "h.e30.s".to_owned()),
        maybe_prover: None,
      })
  }

  pub(super) async fn answer_put_role_evidence(
    &self,
    request: &teamcraft_proto::PutRoleEvidenceRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, user| {
      state.role_evidence.insert(user, request.token.clone());
      let everyone: Vec<UserId> = state.users.keys().copied().collect();
      state.publish(everyone, &GatewayEvent::RoleEvidenceUpdate);
      Ok(())
    })
  }

  pub(super) async fn answer_put_identity_key_attestation(
    &self,
    request: &teamcraft_proto::PutIdentityKeyAttestationRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      if state.lacks_attestation_endpoint {
        return Err(ApiError::Status {
          status: 404,
          maybe_body: None,
          maybe_retry_after: None,
        });
      }
      let key = state
        .identity_keys
        .get_mut(&me)
        .ok_or_else(|| ApiError::status(404, ErrorCode::IdentityKeyNotFound, "no identity key"))?;
      key.maybe_attestation = Some(request.token.clone());
      state.attestation_uploads += 1;
      state.note_reset_attestation(me, &request.token);
      Ok(())
    })
  }

  pub(super) async fn answer_list_role_evidence(
    &self,
  ) -> Result<teamcraft_proto::ListRoleEvidenceResponse, ApiError> {
    self.with(|state, _| {
      let mut entries = Vec::new();
      for (user, token) in &state.role_evidence {
        if let Some(key) = state.identity_keys.get(user) {
          entries.push(teamcraft_proto::RoleEvidenceEntry {
            user_id: *user,
            token: token.clone(),
            public_key: key.public_key.clone(),
          });
        }
      }
      entries.extend(state.forged_role_evidence.iter().cloned());
      Ok(teamcraft_proto::ListRoleEvidenceResponse {
        entries,
        withdrawn: state.withdrawn_roles.clone(),
        role_losses: state.role_losses.clone(),
      })
    })
  }

  pub(super) async fn answer_list_workspace_log(
    &self,
    kind: &WorkspaceLogKind,
    query: &ListWorkspaceLogQuery,
  ) -> Result<ListWorkspaceLogResponse, ApiError> {
    self.with(|state, me| {
      match kind {
        WorkspaceLogKind::Roster => state.roster_log_reads += 1,
        WorkspaceLogKind::Policy => state.policy_log_reads += 1,
        _ => {},
      }
      let after = query.maybe_after.unwrap_or(0);
      let is_failing = match state.failing_workspace_log {
        Some(WorkspaceLogFailure::Every) => true,
        Some(WorkspaceLogFailure::RosterFromTheStart) => after == 0 && *kind == WorkspaceLogKind::Roster,
        None => false,
      };
      if is_failing {
        return Err(ApiError::status(503, ErrorCode::Unavailable, "try again later"));
      }
      let limit = query
        .maybe_limit
        .map_or(PAGE_SIZE, |limit| limit as usize)
        .clamp(1, PAGE_SIZE);
      let mut entries: Vec<WorkspaceLogEntryResponse> = state
        .log_mut(kind)
        .iter()
        .filter(|entry| entry.version > after)
        .cloned()
        .collect();
      if *kind == WorkspaceLogKind::Roster
        && let Some(shown_until) = state.maybe_roster_shown_until_role_log_read
      {
        entries.retain(|entry| entry.version <= shown_until);
      }
      if *kind == WorkspaceLogKind::Roster
        && let Some(last_shown) = state.withheld_rosters.get(&me).copied()
      {
        entries.retain(|entry| entry.version <= last_shown);
      }
      let has_more = entries.len() > limit;
      entries.truncate(limit);
      Ok(ListWorkspaceLogResponse { entries, has_more })
    })
  }

  pub(super) async fn answer_append_workspace_log(
    &self,
    kind: &WorkspaceLogKind,
    request: &AppendWorkspaceLogRequest,
  ) -> Result<WorkspaceLogEntryResponse, ApiError> {
    self.with(|state, me| {
      state.ensure_own_device(me, request.signer_device_id)?;
      // Like the server: the root of trust must be recoverable.
      if *kind == WorkspaceLogKind::Roster
        && request.expected_version == 0
        && !(state.identity_keys.contains_key(&me) && state.key_bags.contains_key(&me))
      {
        return Err(ApiError::status(
          409,
          ErrorCode::Conflict,
          "no key bag for the root",
        ));
      }
      let created_at = UnixMillis(state.next_id::<UserId>().snowflake().get());
      let log = state.log_mut(kind);
      let current = log.len() as u64;
      if request.expected_version != current {
        return Err(ApiError::status(
          409,
          ErrorCode::VersionConflict,
          format!("stored version is {current}"),
        ));
      }
      let entry = WorkspaceLogEntryResponse {
        kind: kind.clone(),
        version: current + 1,
        payload: request.payload.clone(),
        signature: request.signature.clone(),
        maybe_signer_device_id: Some(request.signer_device_id),
        created_at,
      };
      log.push(entry.clone());
      let everyone: Vec<UserId> = state.users.keys().copied().collect();
      state.publish(
        everyone,
        &GatewayEvent::WorkspaceUpdate {
          kind: kind.clone(),
          version: entry.version,
        },
      );
      Ok(entry)
    })
  }

  pub(super) async fn answer_list_channel_role_log(
    &self,
    conversation: ConversationId,
    query: &teamcraft_proto::ListChannelRoleLogQuery,
  ) -> Result<teamcraft_proto::ListChannelRoleLogResponse, ApiError> {
    self.with(|state, me| {
      *state.role_log_reads.entry(conversation).or_default() += 1;
      state.maybe_roster_shown_until_role_log_read = None;
      if state.failing_role_logs.contains(&conversation) {
        return Err(ApiError::status(503, ErrorCode::Unavailable, "try again later"));
      }
      if state.lacks_role_log {
        return Err(ApiError::Status {
          status: 404,
          maybe_body: None,
          maybe_retry_after: None,
        });
      }
      let after = query.maybe_after.unwrap_or(0);
      // A device that was away verifies a signed deletion against what it missed.
      let is_told_of_deletion = state
        .deleted_conversations
        .get(&me)
        .is_some_and(|claims| claims.contains(&conversation));
      if !state.conversations.contains_key(&conversation)
        && is_told_of_deletion
        && let Some(log) = state.deleted_role_logs.get(&conversation)
      {
        return Ok(teamcraft_proto::ListChannelRoleLogResponse {
          entries: log
            .iter()
            .filter(|entry| entry.version > after)
            .cloned()
            .collect(),
          has_more: false,
        });
      }
      let limit = query
        .maybe_limit
        .map_or(PAGE_SIZE, |limit| limit as usize)
        .clamp(1, PAGE_SIZE);
      let last_shown = state
        .withheld_role_logs
        .get(&(me, conversation))
        .copied()
        .unwrap_or(u64::MAX);
      let entry = state.actor_conversation_mut(conversation, me)?;
      let mut entries: Vec<_> = entry
        .role_log
        .iter()
        .filter(|entry| entry.version > after && entry.version <= last_shown)
        .cloned()
        .collect();
      let has_more = entries.len() > limit;
      entries.truncate(limit);
      Ok(teamcraft_proto::ListChannelRoleLogResponse { entries, has_more })
    })
  }

  pub(super) async fn answer_append_channel_role_log(
    &self,
    conversation: ConversationId,
    request: &teamcraft_proto::AppendChannelRoleLogRequest,
  ) -> Result<teamcraft_proto::ChannelRoleLogEntryResponse, ApiError> {
    self.with(|state, me| {
      let is_in_conflict = std::mem::take(&mut state.is_next_role_append_in_conflict);
      if state.lacks_role_log {
        return Err(ApiError::Status {
          status: 404,
          maybe_body: None,
          maybe_retry_after: None,
        });
      }
      state.ensure_own_device(me, request.signer_device_id)?;
      let is_instance_admin = state.admins.contains(&me);
      let created_at = UnixMillis(state.next_id::<UserId>().snowflake().unix_millis());
      let entry = state.actor_conversation_mut(conversation, me)?;
      // Like the server: open channels only, by channel admins and workspace admins; the payload
      // names this channel and the next version. Signatures are the clients' business.
      if entry.response.kind != ConversationKind::Channel || entry.response.is_archived {
        return Err(ApiError::status(
          400,
          ErrorCode::InvalidRequest,
          "not an open channel",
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
          "missing permission manage_channel_roles",
        ));
      }
      let document: teamcraft_proto::ChannelRolesDocument =
        serde_json::from_slice(request.payload.as_slice())
          .map_err(|error| ApiError::status(400, ErrorCode::InvalidRequest, error.to_string()))?;
      let current = entry.role_log.len() as u64;
      if document.conversation_id != conversation || document.version != request.expected_version + 1 {
        return Err(ApiError::status(
          400,
          ErrorCode::InvalidRequest,
          "the document names another channel or version",
        ));
      }
      // Like the server: an anchored channel's first entry only from its creator.
      if request.expected_version == 0 && entry.maybe_anchored_founder.is_some_and(|founder| founder != me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "only the channel's founder signs its first role entry",
        ));
      }
      if is_in_conflict || request.expected_version != current {
        return Err(ApiError::status(
          409,
          ErrorCode::VersionConflict,
          format!("stored version is {current}"),
        ));
      }
      let appended = teamcraft_proto::ChannelRoleLogEntryResponse {
        version: current + 1,
        payload: request.payload.clone(),
        signature: request.signature.clone(),
        maybe_signer_device_id: Some(request.signer_device_id),
        created_at,
      };
      entry.role_log.push(appended.clone());
      let members: Vec<UserId> = entry.members.keys().copied().collect();
      state.publish(
        members,
        &GatewayEvent::ChannelRolesUpdate {
          conversation_id: conversation,
          version: appended.version,
        },
      );
      Ok(appended)
    })
  }
}

impl State {
  pub(super) fn admin_join_response(
    &self,
    conversation: ConversationId,
    user: UserId,
    requested_at: i64,
  ) -> Result<AdminJoinRequestResponse, ApiError> {
    Ok(AdminJoinRequestResponse {
      conversation_id: conversation,
      user: self.user(user)?.clone(),
      requested_at: UnixMillis(requested_at),
      expires_at: UnixMillis(requested_at.saturating_add(ADMIN_JOIN_REQUEST_MS)),
    })
  }

  /// Requests are decided by the channel's owners (members with the channel role `admin`).
  pub(super) fn require_channel_owner(
    &self,
    conversation: ConversationId,
    me: UserId,
  ) -> Result<(), ApiError> {
    let is_owner = self
      .conversation(conversation)?
      .members
      .get(&me)
      .is_some_and(|(role, _)| *role == ChannelRole::Admin);
    if is_owner {
      Ok(())
    } else {
      Err(ApiError::status(403, ErrorCode::Forbidden, "owners only"))
    }
  }

  /// Tells the channel's owners and the admin, as the server does.
  pub(super) fn publish_admin_join(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    change: AdminJoinRequestChange,
  ) {
    let mut recipients: Vec<UserId> = self
      .conversations
      .get(&conversation)
      .map(|entry| {
        entry
          .members
          .iter()
          .filter(|(_, (role, _))| *role == ChannelRole::Admin)
          .map(|(member, _)| *member)
          .collect()
      })
      .unwrap_or_default();
    recipients.push(user);
    self.publish(
      recipients,
      &GatewayEvent::AdminJoinRequestUpdate {
        conversation_id: conversation,
        user_id: user,
        change,
      },
    );
  }

  pub(super) fn log_mut(&mut self, kind: &WorkspaceLogKind) -> &mut Vec<WorkspaceLogEntryResponse> {
    match kind {
      WorkspaceLogKind::Policy => &mut self.policy_log,
      _ => &mut self.roster_log,
    }
  }
}
