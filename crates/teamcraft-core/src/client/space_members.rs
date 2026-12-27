//! A space's members group (docs/calendar.md §5.2, e2ee.md §4.15): one anchored encryption group of
//! the space's members who aren't guests, shared by all its team calendars. Never shown as a chat.
//! The workspace's members group (§4.2a) is the same for the whole-team calendars: every member
//! account, no space ([`MembersScope`]).
//!
//! - **Made** on the server by the first device that needs it ([`Client::ensure_space_members_group`]);
//!   the device whose request made it founds the encryption group, anchored as the space's.
//! - **Joining:** the server lists every member of the space who isn't a guest; their devices sign
//!   self-adds with full history (`join_missing_groups`), which the members commit only for users
//!   the signed roster vouches for (`WorkspaceAuthority::for_space_members`).
//! - **Leaving:** workspace owners' and admins' devices sign removals of leavers (the leaver run) and
//!   of people removed from the space or made guests ([`Client::remove_from_space_members_group`]).
//! - **Team calendar protection** is the group's context ([`Client::commit_calendar_protection`]).
//! - **Who wrote when:** this device notes from every commit it verifies in which epochs each
//!   device was a member ([`Client::calendar_signer_standing`]), for judging calendar writers.

use serde::{Deserialize, Serialize};
use teamcraft_crypto::calendar::{
  CalendarProtection, CalendarScope as CalendarScopeCrypto, SignedTeamProtectionChange, SignerStanding,
  TeamCalendarProtections, TeamProtectionChange,
};
use teamcraft_crypto::mls::{GroupMember, MembershipUpdate, MlsError};
use teamcraft_proto::{
  CalendarId, ConversationId, ConversationKind, ConversationResponse, DeviceId, ErrorCode, Id as _, SpaceId,
  UserId,
};

use super::Client;
use super::member_device::GroupInfoOutcome;
use crate::api::ServerApi;
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// Where this device notes the members' epochs of a space's members group, one record per group.
const MEMBER_SPANS_PREFIX: &str = "space-members-spans/";

/// Whose members group: a space's (team calendars) or the workspace's (whole-team calendars).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembersScope {
  Space(SpaceId),
  Workspace,
}

/// What came of a team calendar protection commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectionCommit {
  /// Committed; the group's context holds the protection at this counter.
  Committed { counter: u64 },
  /// The context holds this protection already.
  Unchanged,
  /// The members wouldn't take it: this user isn't a workspace owner or admin of the fresh signed
  /// roster, or the signed policy doesn't allow a server-readable calendar.
  Refused,
  /// This device can't verify the roster or the policy yet (read again later): nothing was sent.
  Unjudgeable,
}

/// The epochs each device was a member of a space's members group in, as this device saw them.
#[derive(Debug, Default, Serialize, Deserialize)]
struct MemberSpans {
  spans: Vec<MemberSpan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MemberSpan {
  user: UserId,
  device: DeviceId,
  joined_epoch: u64,
  #[serde(rename = "removed_epoch", default, skip_serializing_if = "Option::is_none")]
  maybe_removed_epoch: Option<u64>,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// The space's members group, made on the server if it is missing; the device whose request
  /// made it founds its encryption group, anchored as the space's (e2ee.md §4.15). Other devices
  /// join it with a self-add on their next sync. Refused for a guest.
  pub async fn ensure_space_members_group(&mut self, space: SpaceId) -> Result<ConversationId, CoreError> {
    self.ensure_members_group(MembersScope::Space(space)).await
  }

  /// The workspace's members group (docs/calendar.md §4.2a), like
  /// [`Self::ensure_space_members_group`]. Refused for a guest.
  pub async fn ensure_workspace_members_group(&mut self) -> Result<ConversationId, CoreError> {
    self.ensure_members_group(MembersScope::Workspace).await
  }

  /// The members group of `scope`, made on the server if missing, founded here if this request
  /// made it.
  pub async fn ensure_members_group(&mut self, scope: MembersScope) -> Result<ConversationId, CoreError> {
    let answer = match scope {
      MembersScope::Space(space) => self.api.ensure_space_members_group(space).await?,
      MembersScope::Workspace => self.api.ensure_workspace_members_group().await?,
    };
    let conversation = answer.conversation_id;
    let response = self.api.conversation(conversation).await?;
    if MembersScope::of(&response) != Some(scope) {
      return Err(CoreError::InvalidRequest(
        "the server named another conversation as the members group".into(),
      ));
    }
    records::put_json(
      &self.store,
      Table::Conversations,
      &conversation.to_string(),
      &response,
    )?;
    if answer.is_new && !self.has_group(conversation)? {
      self.found_members_group(conversation, scope).await?;
    }
    Ok(conversation)
  }

  /// For a space's members group the server lists this user in, on every sync before a self-add
  /// (`join_missing_groups`): founds it if nobody did (the device whose request made it crashed
  /// before founding), and drops a group of this device's that lost the founding to another one.
  /// The server keeps the first group information of epoch 0, so two founders never fork: the
  /// second one's group is dropped and it asks to be let into the first one. `true` when this
  /// device is in the group now (nothing more to do).
  pub(crate) async fn settle_space_members_founding(
    &mut self,
    response: &teamcraft_proto::ConversationResponse,
  ) -> Result<bool, CoreError> {
    let conversation = response.id;
    let Some(scope) = MembersScope::of(response) else {
      return Ok(false);
    };
    if self.has_group(conversation)? {
      if self.group_or_error(conversation)?.epoch() > 0 {
        return Ok(true);
      }
      return match self.publish_group_info_if_missing(conversation).await? {
        GroupInfoOutcome::Superseded => {
          tracing::info!(conversation_id = %conversation, "another device founded the space's members group first; joining that one");
          self.drop_group(conversation)?;
          Ok(false)
        },
        GroupInfoOutcome::OnServer | GroupInfoOutcome::NotPublished => Ok(true),
      };
    }
    if self.is_group_founded(conversation).await? {
      return Ok(false);
    }
    tracing::info!(conversation_id = %conversation, "nobody founded the members group; founding it");
    self.found_members_group(conversation, scope).await
  }

  /// Founds the group, always anchored whatever the instance's minimum version (its context
  /// carries the team calendars' protection, which only an anchored members group takes,
  /// docs/calendar.md §5.1; no app from before calendars knows this kind), and publishes its group
  /// information at once: the first one the server keeps is the group. `false` if another device's
  /// came first (this one's is dropped).
  async fn found_members_group(
    &mut self,
    conversation: ConversationId,
    scope: MembersScope,
  ) -> Result<bool, CoreError> {
    let list_version = self.own_device_list_version().await?;
    let anchor = self.sign_members_founding(conversation, scope, list_version)?;
    self.found_group_anchored(conversation, Some(&anchor))?;
    if self.publish_group_info_if_missing(conversation).await? == GroupInfoOutcome::Superseded {
      self.drop_group(conversation)?;
      return Ok(false);
    }
    Box::pin(self.pin_own_founding(conversation)).await;
    self.note_own_founding_span(conversation)?;
    Ok(true)
  }

  /// Notes this device as the first member of a group it founded.
  pub(super) fn note_own_founding_span(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
    let epoch = self.group_or_error(conversation)?.epoch();
    self.note_member_spans(conversation, &[self.own_member_ids()], &[], epoch)
  }

  /// Whether a device founded the group already, by what the server holds of it.
  pub(super) async fn is_group_founded(&mut self, conversation: ConversationId) -> Result<bool, CoreError> {
    match self.api.mls_group_info(conversation).await {
      Ok(_) => Ok(true),
      Err(error) if error.is_not_found() => Ok(self.mls_server_epoch(conversation).await? > 0),
      Err(error) => Err(error.into()),
    }
  }

  /// The group's epoch on the server.
  async fn mls_server_epoch(&mut self, conversation: ConversationId) -> Result<u64, CoreError> {
    let query = teamcraft_proto::ListMlsMessagesQuery {
      maybe_after: None,
      maybe_limit: Some(1),
    };
    Ok(
      self
        .api
        .list_mls_messages(conversation, &query)
        .await?
        .current_epoch,
    )
  }

  /// The space's members group as this device knows it from its conversation list.
  pub fn space_members_group(&self, space: SpaceId) -> Result<Option<ConversationId>, CoreError> {
    self.members_group(MembersScope::Space(space))
  }

  /// The members group of `scope` as this device knows it from its conversation list.
  pub fn members_group(&self, scope: MembersScope) -> Result<Option<ConversationId>, CoreError> {
    Ok(
      self
        .cached_conversations()?
        .into_values()
        .find(|conversation| MembersScope::of(conversation) == Some(scope))
        .map(|conversation| conversation.id),
    )
  }

  /// The team calendars' protections in the group's current context (docs/calendar.md §5.1):
  /// plaintext goes to the server only while this says `ServerReadable`.
  pub fn calendar_protections(
    &mut self,
    conversation: ConversationId,
  ) -> Result<TeamCalendarProtections, CoreError> {
    Ok(self.group_or_error(conversation)?.calendar_protections()?)
  }

  /// Switches a team calendar's protection by a commit of its group (docs/calendar.md §5.1),
  /// signed by this device. Only a workspace owner or admin of the fresh signed roster gets it
  /// through, and only as far as the signed policy's `calendar_caldav` allows: the members check
  /// both, so the commit isn't even made otherwise. On an epoch conflict it catches up and tries
  /// again. The server's mirror (`PUT /calendars/{id}/protection`) is the caller's next step.
  pub async fn commit_calendar_protection(
    &mut self,
    conversation: ConversationId,
    scope: MembersScope,
    calendar: CalendarId,
    protection: CalendarProtection,
  ) -> Result<ProtectionCommit, CoreError> {
    // Judged on the newest roster and policy, which the change names (crypto review 2, point 3).
    Box::pin(self.sync_workspace()).await?;
    let attempts = self.settings.max_commit_attempts.max(1);
    for _ in 0..attempts {
      self.resolve_pending_commit(conversation).await?;
      let current = self
        .calendar_protections(conversation)?
        .get(convert::calendar(calendar));
      if current.protection == protection {
        return Ok(ProtectionCommit::Unchanged);
      }
      let counter = current.counter.saturating_add(1);
      let signed = self.sign_protection_change(conversation, scope, calendar, protection, counter)?;
      let users = self
        .group_or_error(conversation)?
        .members()?
        .into_iter()
        .map(|member| convert::user_from_crypto(member.user_id))
        .collect::<Result<Vec<_>, _>>()?;
      let directory = self.trusted_directory(users).await?;
      let authority = self.group_authority(conversation, self.server_now_ms())?;
      let group = self
        .groups
        .get_mut(&conversation)
        .ok_or(CoreError::NoGroup(conversation))?;
      let output = match group.commit_calendar_protection(
        &self.provider,
        &self.account.device,
        &signed,
        &directory,
        &authority,
      ) {
        Ok(output) => output,
        Err(MlsError::CalendarProtectionRefused(_)) => return Ok(ProtectionCommit::Refused),
        Err(error) if error.is_calendar_retry() => return Ok(ProtectionCommit::Unjudgeable),
        Err(error) => return Err(error.into()),
      };
      if self.post_commit(conversation, output, &[]).await?.is_some() {
        self.note_calendar_protection_changer(calendar, counter, self.account.user_id)?;
        return Ok(ProtectionCommit::Committed { counter });
      }
      self.sync_mls(conversation).await?;
    }
    Err(CoreError::GaveUp {
      attempts,
      reason: "other commits kept winning the epoch".into(),
    })
  }

  /// Signs the removal of `user` from the space's members group, for a workspace owner or admin
  /// who removes them from the space or makes them a guest (docs/calendar.md §9.3), before the
  /// server's change. Nothing to do where this device doesn't know the group or the user isn't in
  /// its encryption group; anybody else's signature the members wouldn't take.
  pub async fn remove_from_space_members_group(
    &mut self,
    space: SpaceId,
    user: UserId,
  ) -> Result<(), CoreError> {
    let me = self.account.user_id;
    let Some(conversation) = self.space_members_group(space)? else {
      return Ok(());
    };
    if user == me || !self.workspace()?.is_admin(me) {
      return Ok(());
    }
    if self.has_group(conversation)? && !self.group_users(conversation)?.contains(&user) {
      return Ok(());
    }
    // Only owners take admins and owners out of a members group (docs/calendar.md §9.3). The space
    // has its own rule, so its change goes on, and the group follows as after a space admin's:
    // [`Self::remove_space_member_leftovers`].
    match self.api.check_member_removal(conversation, user).await {
      Err(error) if error.error_code() == Some(&ErrorCode::Forbidden) => return Ok(()),
      checked => checked?,
    }
    self.record_and_run_removal(conversation, user, None).await
  }

  /// Removes the users a space's members group, or an upcoming space-wide meeting's chat, has left
  /// over (in the encryption group, no longer on the server's list, confirmed twice): what a space
  /// admin's removal or demotion leaves, which only a workspace owner's or admin's signature takes
  /// out (crypto review 2, point 4). Runs on
  /// every such device in the group; a failure stays for the next check.
  pub(crate) async fn remove_space_member_leftovers(
    &mut self,
    conversation: ConversationId,
    users: &[UserId],
  ) -> Result<(), CoreError> {
    let me = self.account.user_id;
    // An upcoming space-wide meeting's chat too: who left the space or became a guest leaves its
    // group (docs/calendar.md §6.5); the server takes them off its list there for the meeting's
    // space, so two fresh lists agree only on such people (or on anybody else gone from the chat).
    let is_followed =
      self.is_space_members_group(conversation)? || self.is_upcoming_space_meeting_chat(conversation)?;
    if users.is_empty() || !is_followed || !self.workspace()?.is_admin(me) {
      return Ok(());
    }
    for user in users.iter().copied().filter(|user| *user != me) {
      if let Err(error) = self.admin_remove_group_leftover(conversation, user).await {
        tracing::warn!(conversation_id = %conversation, %error, "removing somebody who left the space from its members group failed; tried again on the next check");
      }
    }
    Ok(())
  }

  /// The people removed from the space (or made guests) whom its members group still holds, as
  /// this device sees it: they still get the team calendars' new keys until a workspace owner's or
  /// admin's device removes them. For the space's member list ("removal pending").
  pub fn pending_space_member_removals(&self, space: SpaceId) -> Result<Vec<UserId>, CoreError> {
    pending_space_member_removals_in(&self.store, space)
  }

  /// In which epochs `device` of `user` was a member of the group, as far as this device saw it
  /// (for [`teamcraft_crypto::calendar::judge_team_writer`]): from the commits it verified; a
  /// member already in the group when this device came in counts from epoch 0. `None` for a device
  /// this device never saw in the group (left before it joined): its objects are shown as by an
  /// author no longer verifiable, never dropped (crypto review 2, point 5).
  pub fn calendar_signer_standing(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    device: DeviceId,
  ) -> Result<Option<SignerStanding>, CoreError> {
    let spans = self.member_spans(conversation)?;
    if let Some(span) = spans
      .spans
      .iter()
      .rev()
      .find(|span| span.user == user && span.device == device)
    {
      return Ok(Some(SignerStanding {
        joined_epoch: span.joined_epoch,
        maybe_removed_epoch: span.maybe_removed_epoch,
      }));
    }
    let is_member = self
      .group_or_error(conversation)?
      .members()?
      .into_iter()
      .any(|member| member.user_id == convert::user(user) && member.device_id == convert::device(device));
    Ok(is_member.then_some(SignerStanding {
      joined_epoch: 0,
      maybe_removed_epoch: None,
    }))
  }

  /// Notes a verified commit of a space's members group: who joined and who left in `epoch`, the
  /// epoch the commit made. Other conversations keep nothing.
  pub(crate) fn note_space_member_changes(
    &mut self,
    conversation: ConversationId,
    update: &MembershipUpdate,
  ) -> Result<(), CoreError> {
    if (update.added.is_empty() && update.removed.is_empty()) || !self.keeps_member_spans(conversation)? {
      return Ok(());
    }
    let epoch = self.group_or_error(conversation)?.epoch();
    let added = update
      .added
      .iter()
      .map(|member| {
        Ok((
          convert::user_from_crypto(member.user_id)?,
          convert::device_from_crypto(member.device_id)?,
        ))
      })
      .collect::<Result<Vec<_>, CoreError>>()?;
    let removed = update
      .removed
      .iter()
      .map(|member| {
        Ok((
          convert::user_from_crypto(member.user_id)?,
          convert::device_from_crypto(member.device_id)?,
        ))
      })
      .collect::<Result<Vec<_>, CoreError>>()?;
    self.note_member_spans(conversation, &added, &removed, epoch)
  }

  /// Whether somebody joining on their own gets the whole history: in a space's members group, yes
  /// (docs/calendar.md §4.2, "History for joiners": every event of the space's team calendars);
  /// the members still take the self-add only from somebody the signed roster vouches for.
  /// A shared personal calendar is read whole too, by whom its owner lets in (§5.4): by the group
  /// this device holds, not by the server's word.
  pub(crate) fn joins_with_full_history(&self, conversation: ConversationId) -> Result<bool, CoreError> {
    let is_shared_calendar = self
      .groups
      .get(&conversation)
      .is_some_and(|group| matches!(group.calendar_share(), Ok(Some(_))));
    Ok(is_shared_calendar || self.is_space_members_group(conversation)?)
  }

  /// Notes this device's own merged commit of a space's members group: the devices it added and
  /// removed, from the group before and after. Its own removals then count like anybody's: a
  /// removed member's late write is refused here too, not only marked.
  pub(crate) fn note_space_member_diff(
    &mut self,
    conversation: ConversationId,
    before: &[GroupMember],
    after: &[GroupMember],
  ) -> Result<(), CoreError> {
    if !self.keeps_member_spans(conversation)? {
      return Ok(());
    }
    let ids = |members: &mut dyn Iterator<Item = &GroupMember>| {
      members
        .map(|member| {
          Ok((
            convert::user_from_crypto(member.user_id)?,
            convert::device_from_crypto(member.device_id)?,
          ))
        })
        .collect::<Result<Vec<_>, CoreError>>()
    };
    let added = ids(&mut after.iter().filter(|member| !before.contains(member)))?;
    let removed = ids(&mut before.iter().filter(|member| !after.contains(member)))?;
    if added.is_empty() && removed.is_empty() {
      return Ok(());
    }
    let epoch = self.group_or_error(conversation)?.epoch();
    self.note_member_spans(conversation, &added, &removed, epoch)
  }

  /// Notes who signed a team calendar protection change another member's commit made, for the
  /// calendar's quiet line.
  pub(crate) fn note_calendar_protection_changes(
    &mut self,
    update: &MembershipUpdate,
  ) -> Result<(), CoreError> {
    let Some(signed) = &update.maybe_calendar_protection_change else {
      return Ok(());
    };
    let change = signed.unverified();
    let calendar = CalendarId::from_snowflake(
      i64::try_from(change.calendar_id.get())
        .ok()
        .and_then(|raw| teamcraft_proto::Snowflake::new(raw).ok())
        .ok_or_else(|| CoreError::InvalidRequest("a calendar ID out of range".into()))?,
    );
    let signer = convert::user_from_crypto(signed.signer_user())?;
    self.note_calendar_protection_changer(calendar, change.counter, signer)
  }

  /// Who made a team calendar's protection change at `counter`, if this device noted it.
  #[cfg(feature = "ui")]
  pub(crate) fn calendar_protection_changer(
    &self,
    calendar: CalendarId,
    counter: u64,
  ) -> Result<Option<UserId>, CoreError> {
    let maybe_noted: Option<ProtectionChanger> =
      records::get_json(&self.store, Table::AppliedChanges, &changer_key(calendar))?;
    Ok(
      maybe_noted
        .filter(|noted| noted.counter == counter)
        .map(|noted| noted.user),
    )
  }

  fn note_calendar_protection_changer(
    &self,
    calendar: CalendarId,
    counter: u64,
    user: UserId,
  ) -> Result<(), CoreError> {
    records::put_json(
      &self.store,
      Table::AppliedChanges,
      &changer_key(calendar),
      &ProtectionChanger { counter, user },
    )
  }

  /// Whether this device notes who was a member when: in every group that seals calendars.
  fn keeps_member_spans(&mut self, conversation: ConversationId) -> Result<bool, CoreError> {
    if self.is_space_members_group(conversation)? {
      return Ok(true);
    }
    Ok(self.has_group(conversation)? && self.group_or_error(conversation)?.calendar_share()?.is_some())
  }

  /// Whether the conversation is a members group (a space's or the workspace's).
  fn is_space_members_group(&self, conversation: ConversationId) -> Result<bool, CoreError> {
    let maybe_known: Option<teamcraft_proto::ConversationResponse> =
      records::get_json(&self.store, Table::Conversations, &conversation.to_string())?;
    Ok(maybe_known.is_some_and(|known| MembersScope::of(&known).is_some()))
  }

  fn sign_protection_change(
    &mut self,
    conversation: ConversationId,
    scope: MembersScope,
    calendar: CalendarId,
    protection: CalendarProtection,
    counter: u64,
  ) -> Result<SignedTeamProtectionChange, CoreError> {
    let workspace = self.workspace()?;
    let epoch = self.group_or_error(conversation)?.epoch();
    Ok(
      TeamProtectionChange {
        conversation_id: convert::conversation(conversation),
        scope: scope.crypto(),
        calendar_id: convert::calendar(calendar),
        protection,
        counter,
        signed_for_epoch: epoch,
        policy_version: workspace.policy_version,
        roster_version: workspace.roster.version,
        signed_at_ms: u64::try_from(self.now_ms()).unwrap_or(0),
      }
      .sign(&self.account.device, self.account.certificate.clone())
      .map_err(MlsError::from)?,
    )
  }

  fn own_member_ids(&self) -> (UserId, DeviceId) {
    (self.account.user_id, self.account.device_id)
  }

  fn member_spans(&self, conversation: ConversationId) -> Result<MemberSpans, CoreError> {
    Ok(records::get_json(&self.store, Table::AppliedChanges, &spans_key(conversation))?.unwrap_or_default())
  }

  fn note_member_spans(
    &mut self,
    conversation: ConversationId,
    added: &[(UserId, DeviceId)],
    removed: &[(UserId, DeviceId)],
    epoch: u64,
  ) -> Result<(), CoreError> {
    let mut spans = self.member_spans(conversation)?;
    for (user, device) in removed {
      match spans
        .spans
        .iter_mut()
        .rev()
        .find(|span| span.user == *user && span.device == *device && span.maybe_removed_epoch.is_none())
      {
        Some(span) => span.maybe_removed_epoch = Some(epoch),
        // In the group before this device saw it join.
        None => spans.spans.push(MemberSpan {
          user: *user,
          device: *device,
          joined_epoch: 0,
          maybe_removed_epoch: Some(epoch),
        }),
      }
    }
    for (user, device) in added {
      spans.spans.push(MemberSpan {
        user: *user,
        device: *device,
        joined_epoch: epoch,
        maybe_removed_epoch: None,
      });
    }
    records::put_json(
      &self.store,
      Table::AppliedChanges,
      &spans_key(conversation),
      &spans,
    )
  }
}

/// Who made a team calendar's protection change, at which counter.
#[derive(Serialize, Deserialize)]
struct ProtectionChanger {
  counter: u64,
  user: UserId,
}

fn changer_key(calendar: CalendarId) -> String {
  format!("calendar-protection-by/{calendar}")
}

fn spans_key(conversation: ConversationId) -> String {
  format!("{MEMBER_SPANS_PREFIX}{conversation}")
}

/// [`Client::pending_space_member_removals`] from the store alone, for the UI adapter.
pub fn pending_space_member_removals_in(
  store: &impl LocalStore,
  space: SpaceId,
) -> Result<Vec<UserId>, CoreError> {
  let maybe_group = records::list_json::<teamcraft_proto::ConversationResponse>(store, Table::Conversations)?
    .into_iter()
    .find(|conversation| {
      conversation.kind == ConversationKind::SpaceMembers && conversation.maybe_space_id == Some(space)
    });
  match maybe_group {
    Some(group) => super::group_health::leftover_users_in(store, group.id),
    None => Ok(Vec::new()),
  }
}

impl MembersScope {
  /// The scope of a members group as the server lists it; `None` for another conversation.
  pub fn of(conversation: &ConversationResponse) -> Option<Self> {
    match (&conversation.kind, conversation.maybe_space_id) {
      (ConversationKind::SpaceMembers, Some(space)) => Some(Self::Space(space)),
      (ConversationKind::WorkspaceMembers, None) => Some(Self::Workspace),
      _ => None,
    }
  }

  /// The members group a team or whole-team calendar is sealed in; `None` for a personal one.
  pub fn of_calendar(calendar: &teamcraft_proto::CalendarResponse) -> Option<Self> {
    match (&calendar.kind, calendar.maybe_space_id) {
      (teamcraft_proto::CalendarKind::Team, Some(space)) => Some(Self::Space(space)),
      (teamcraft_proto::CalendarKind::Workspace, None) => Some(Self::Workspace),
      _ => None,
    }
  }

  /// What the group's anchor and the calendars' anchors and protection changes name.
  pub fn crypto(self) -> CalendarScopeCrypto {
    match self {
      Self::Space(space) => CalendarScopeCrypto::Space {
        space_id: convert::space(space),
      },
      Self::Workspace => CalendarScopeCrypto::Workspace,
    }
  }
}
