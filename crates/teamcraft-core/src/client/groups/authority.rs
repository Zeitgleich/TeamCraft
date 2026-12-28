//! Who may commit what.

use crate::api::ServerApi;
use crate::client::Client;
use crate::convert;
use crate::error::CoreError;
use crate::meeting_standing::MeetingStanding;
use crate::records;
use crate::store::LocalStore;
use crate::store::Table;
use crate::trust::RosterStanding;
use crate::trust::WorkspaceAuthority;
use crate::workspace::WorkspaceState;
use teamcraft_crypto::membership::HistoryShare;
use teamcraft_crypto::membership::MembershipAction;
use teamcraft_crypto::membership::SignedMembershipChange;
use teamcraft_proto::ConversationId;
use teamcraft_proto::ConversationKind;
use teamcraft_proto::HistoryPolicy;
use teamcraft_proto::UserId;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// The admins of the verified roster, none while it is too old to trust (an owner's re-signing
  /// is overdue), and which roster that is.
  pub(in crate::client) fn fresh_admins(
    &self,
    workspace: &WorkspaceState,
    at_ms: i64,
  ) -> (Vec<UserId>, RosterStanding) {
    let max_age_ms = i64::try_from(self.settings.workspace_max_age.as_millis()).unwrap_or(i64::MAX);
    let is_fresh = workspace.is_roster_fresh(at_ms, max_age_ms);
    let admins = if is_fresh {
      workspace.admins().collect()
    } else {
      tracing::warn!("the signed roster is stale; admins have no authority until an owner re-signs it");
      Vec::new()
    };
    let roster = RosterStanding {
      version: workspace.roster.version,
      is_fresh,
    };
    (admins, roster)
  }

  pub(in crate::client) fn group_authority(
    &mut self,
    conversation: ConversationId,
    at_ms: i64,
  ) -> Result<WorkspaceAuthority, CoreError> {
    let workspace = self.workspace()?;
    let group = self.group_or_error(conversation)?;
    let members: Vec<_> = group
      .members()?
      .into_iter()
      .map(|member| member.user_id)
      .collect();
    let member_users = members
      .iter()
      .map(|member| convert::user_from_crypto(*member))
      .collect::<Result<Vec<_>, _>>()?;
    let maybe_response: Option<teamcraft_proto::ConversationResponse> =
      records::get_json(&self.store, Table::Conversations, &conversation.to_string())?;
    let is_meeting_by_server = maybe_response
      .as_ref()
      .is_some_and(|response| response.kind == ConversationKind::Meeting);
    let maybe_organizer = maybe_response
      .as_ref()
      .and_then(|response| response.maybe_organizer_user_id);
    let is_public_channel = maybe_response.as_ref().is_some_and(|response| {
      response.kind == ConversationKind::Channel
        && response.visibility == teamcraft_proto::ConversationVisibility::Public
        && !response.is_archived
    });
    // In a meeting chat, one rule says who is a guest (#1926): everybody the signed roster doesn't
    // vouch for, but the hosts and the organizer's admitters.
    let maybe_standings = crate::client::guest::meeting_standings(
      &self.store,
      self.account.user_id,
      conversation,
      member_users.iter().copied(),
      self.meeting_time(at_ms),
    )?;
    let guests = match &maybe_standings {
      Some(standings) => standings
        .iter()
        .filter(|(_, standing)| **standing == MeetingStanding::Guest)
        .map(|(user, _)| *user)
        .collect(),
      None => self.guest_users(member_users.iter().copied())?,
    };
    let (admins, roster) = self.fresh_admins(&workspace, at_ms);
    // Signed channel roles, once the channel has any (e2ee.md §4.6.1); never the server's list.
    let role_state = self.channel_role_state(conversation)?;
    let maybe_signed_admins = role_state.is_signed().then(|| role_state.admins());
    // A space's or the workspace's members group: the same rules (docs/calendar.md §4.2a).
    let is_space_members = maybe_response
      .as_ref()
      .and_then(crate::client::MembersScope::of)
      .is_some();
    let mut authority = WorkspaceAuthority::new(members, admins, workspace.policy.admin_self_join.clone())
      .with_roster(roster)
      .with_calendar_caldav(&workspace.policy.calendar_caldav, workspace.policy_version)
      .with_admin_tenures(&workspace.admin_history)
      .with_guests(guests)
      .with_signed_channel_admins(maybe_signed_admins)
      .for_public_channel(is_public_channel)
      .like_before_v1_0_9(self.is_checking_as_before_v1_0_9);
    let maybe_vouched: Option<Vec<UserId>> = match maybe_standings {
      // In a meeting chat only members by the signed roster and the verified hosts manage others:
      // a guest the server calls a member doesn't, nor does anybody the roster doesn't vouch for.
      // Owners and admins count also outside the group (a signed change of theirs, committed by a
      // member).
      Some(standings) => Some(
        standings
          .into_iter()
          .filter(|(_, standing)| *standing == MeetingStanding::Member)
          .map(|(user, _)| user)
          .chain(workspace.roster.members.iter().map(|member| member.user_id))
          .chain(crate::client::meeting_hosts::meeting_host_users(
            &self.store,
            conversation,
            &workspace,
            self.meeting_time(at_ms),
          )?)
          .chain(crate::client::meeting_hosts::own_organizer(
            &self.store,
            self.account.user_id,
            conversation,
          )?)
          .collect(),
      ),
      // Nothing vouches for anybody yet (no verified roster, no host): the organizer the server
      // names manages the others, as before #1926.
      None if is_meeting_by_server => Some(maybe_organizer.into_iter().collect()),
      None => None,
    };
    if is_space_members {
      // Only those the signed roster vouches for are no guests (docs/calendar.md §4.2).
      let vouched: Vec<UserId> = workspace
        .roster
        .members
        .iter()
        .map(|member| member.user_id)
        .chain(workspace.roster.provider_marks.keys().copied())
        .filter(|user| workspace.vouches_for_member(*user))
        .collect();
      authority = authority.for_space_members(vouched);
    }
    if let Some(vouched) = maybe_vouched {
      // The admitters the organizer signed let guests in besides (#1103).
      let admitters = self.meeting_admitters_at(conversation, at_ms)?;
      // A space-wide meeting's chat (docs/calendar.md §6.5): anybody the signed roster doesn't
      // vouch for comes in only by an admitter or a verified host, never as a joiner of the space.
      if is_meeting_by_server && self.is_space_meeting_chat(conversation)? {
        let roster_members = workspace
          .roster
          .members
          .iter()
          .map(|member| member.user_id)
          .chain(workspace.roster.provider_marks.keys().copied())
          .filter(|user| workspace.vouches_for_member(*user));
        let letting_in = admitters
          .iter()
          .copied()
          .chain(crate::client::meeting_hosts::meeting_host_users(
            &self.store,
            conversation,
            &workspace,
            self.meeting_time(at_ms),
          )?)
          .chain(crate::client::meeting_hosts::own_organizer(
            &self.store,
            self.account.user_id,
            conversation,
          )?);
        authority = authority.for_space_meeting(roster_members, letting_in);
      }
      authority = authority
        .for_meeting_chat(vouched)
        .with_meeting_admitters(admitters);
    }
    Ok(authority)
  }

  /// The history to share when nobody chose: the signed workspace default, but full history only
  /// for users the signed roster lists. The server's per-channel policy and its "not a guest" are
  /// unsigned, so a user this client can't vouch for gets history from the join on (security
  /// review A9).
  pub(crate) fn implicit_history(&self, user: UserId) -> Result<HistoryShare, CoreError> {
    let workspace = self.workspace()?;
    let is_vouched = workspace
      .roster
      .members
      .iter()
      .any(|member| member.user_id == user);
    Ok(match workspace.policy.history_default {
      HistoryPolicy::Full if is_vouched => HistoryShare::Full,
      _ => HistoryShare::FromJoin,
    })
  }

  /// [`Self::implicit_history`] for a conversation: in a public channel nobody chose anything for
  /// the newcomer (they may have joined on their own), so they get history from their join on,
  /// whatever the workspace default says. Full history there takes an explicit choice by the member
  /// who adds them (e2ee.md §4.7). The conversation's visibility is the server's word, but trusting
  /// it can only lower what is shared.
  pub(crate) async fn implicit_history_in(
    &mut self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<HistoryShare, CoreError> {
    self.refresh_conversation(conversation).await?;
    let maybe_response: Option<teamcraft_proto::ConversationResponse> =
      records::get_json(&self.store, Table::Conversations, &conversation.to_string())?;
    let is_public = maybe_response
      .is_some_and(|response| response.visibility == teamcraft_proto::ConversationVisibility::Public);
    if is_public {
      return Ok(HistoryShare::FromJoin);
    }
    self.implicit_history(user)
  }

  /// The history `user` gets, whatever was asked for: guests only ever see it from their join on
  /// (e2ee.md §4.3), and so does somebody whose encryption was reset in a direct conversation
  /// (§6.7.4). Every way of adding somebody comes through here.
  pub(crate) async fn effective_history(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    requested: HistoryShare,
  ) -> Result<HistoryShare, CoreError> {
    let is_from_join = self.is_kept_from_past(conversation, user)? || self.is_listed_guest(user).await?;
    Ok(if is_from_join {
      HistoryShare::FromJoin
    } else {
      requested
    })
  }

  /// Whether the server lists `user` as a guest (the cached user, else the server's answer).
  pub(super) async fn is_listed_guest(&mut self, user: UserId) -> Result<bool, CoreError> {
    let summary = match records::get_json::<teamcraft_proto::UserSummary>(
      &self.store,
      Table::Users,
      &user.to_string(),
    )? {
      Some(summary) => summary,
      None => self.api.user(user).await?,
    };
    Ok(summary.kind == teamcraft_proto::UserKind::Guest)
  }

  /// Whether this guest's device commits somebody else's signed `action` itself: only somebody's
  /// own signed leave, and only while no member but guests is left to commit it (a guest's notes
  /// the import account leaves, a group of guests). Members of this version accept that commit;
  /// members of earlier versions refuse it, so wherever a member is in the group, the member
  /// commits (#1074).
  pub(super) fn may_commit_as_guest(
    &mut self,
    conversation: ConversationId,
    signed: &SignedMembershipChange,
    action: MembershipAction,
  ) -> Result<bool, CoreError> {
    let MembershipAction::RemoveUser { user_id } = action else {
      return Ok(false);
    };
    if user_id != signed.signer_user() {
      return Ok(false);
    }
    let leaver = convert::user_from_crypto(user_id)?;
    let me = self.account.user_id;
    let others: Vec<UserId> = self
      .group_users(conversation)?
      .into_iter()
      .filter(|user| *user != me && *user != leaver)
      .collect();
    let guests = self.guests_in(conversation, others.iter().copied(), self.now_ms())?;
    Ok(others.iter().all(|user| guests.contains(user)))
  }

  /// Whether the other members of `conversation` treat this device's user as a guest: a meeting
  /// guest's device, a user the server lists as a guest whom the signed roster doesn't vouch for,
  /// or in a meeting chat anybody [`MeetingStanding::Guest`] there ([`Self::guests_in`], #1926).
  /// Its commits may change only its own devices; any other the members refuse.
  pub(super) async fn is_seen_as_guest(&mut self, conversation: ConversationId) -> Result<bool, CoreError> {
    if self.is_guest_device()? {
      return Ok(true);
    }
    let me = self.account.user_id;
    if !self.guests_in(conversation, [me], self.now_ms())?.is_empty() {
      return Ok(true);
    }
    let is_vouched = self
      .workspace()?
      .roster
      .members
      .iter()
      .any(|member| member.user_id == me);
    Ok(!is_vouched && self.is_listed_guest(me).await?)
  }
}
