//! MLS groups per conversation: creation, signed membership changes with rebase on conflict,
//! welcomes, and processing the server's ordered MLS queue (e2ee.md §4, §4.6).

mod meeting_chat;

mod dm_setup;

mod additions;

mod queue;

mod commit;

pub use self::dm_setup::{DmSetupStatus, dm_setup_status};
pub(super) use self::meeting_chat::group_info_published_key;
pub(crate) use self::queue::{BacklogReads, MlsProgress};
mod history_keys;

mod welcome;

use self::dm_setup::{DmSetupRecord, dm_setup_key};
use std::collections::BTreeSet;

use rand_core::OsRng;
use teamcraft_crypto::membership::{HistoryShare, MembershipAction, SignedMembershipChange};
use teamcraft_crypto::mls::{GroupMember, MembershipUpdate, RejoinRequest, SignedRejoinRequest};
use teamcraft_proto::channel_name::checked_channel_name;
use teamcraft_proto::{
  Base64Bytes, ClaimKeyPackagesRequest, ConversationId, ConversationKind, CreateChannelRequest,
  CreateDmRequest, CreateGroupDmRequest, DeviceId, HistoryPolicy, Id, IdempotencyKey, MlsMessageId,
  MlsMessageKind, MlsMessageResponse, PostMlsMessageRequest, SpaceId, UserId,
};

use super::Client;
use super::workspace::PendingChange;
use crate::api::{ApiError, ServerApi};
use crate::convert;
use crate::error::CoreError;
use crate::meeting_standing::MeetingStanding;
use crate::records;
use crate::retry::{RetryPolicy, millis};
use crate::store::{LocalStore, Table};
use crate::trust::{PinnedDirectory, RosterStanding, WorkspaceAuthority};
use crate::workspace::WorkspaceState;

/// Who signs a membership change this device commits.
#[derive(Clone, Debug)]
pub(crate) enum ChangeSource {
  /// This device signs the change itself.
  Own(MembershipAction),
  /// Another user (a workspace admin who isn't a member) signed it; this device commits it on
  /// their behalf (admin.md §2.2).
  Delegated(Box<SignedMembershipChange>),
}

/// Marks an MLS "proposal" entry that carries a signed admin change instead of an MLS proposal.
pub(crate) const ADMIN_CHANGE_MAGIC: &[u8] = b"TCAC";
/// Marks an MLS "proposal" entry that carries a device's signed request to be added back.
pub(crate) const REJOIN_REQUEST_MAGIC: &[u8] = b"TCRJ";
/// Tries of a create request whose answer was lost; all carry the same idempotency key.
pub(crate) const CREATE_ATTEMPTS: u32 = 3;
/// Key prefix of [`ReaddedRecord`]s in the applied changes.
const READDED_PREFIX: &str = "readded/";

/// That this device asked to be added back to a group, and when.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct RejoinRecord {
  requested_at_ms: i64,
  /// Requests of a device without a group (a welcome it couldn't join) so far: each doubles the
  /// wait before the next, up to `rejoin_retry_max`.
  #[serde(default)]
  attempts: u32,
}

/// When a device was last added back to a group, in server time (the commit's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ReaddedRecord {
  at_ms: i64,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Creates a channel; this device founds its MLS group and first content key.
  pub async fn create_channel(&mut self, space: SpaceId, name: &str) -> Result<ConversationId, CoreError> {
    let request = CreateChannelRequest {
      name: name.to_string(),
      visibility: teamcraft_proto::ConversationVisibility::Private,
      maybe_category_id: None,
      maybe_history_policy: None,
      maybe_topic: None,
      maybe_description: None,
      is_integration: false,
      is_anchored: false,
      maybe_idempotency_key: Some(IdempotencyKey::random()),
    };
    self.create_channel_from(space, &request).await
  }

  pub(crate) async fn create_channel_from(
    &mut self,
    space: SpaceId,
    request: &CreateChannelRequest,
  ) -> Result<ConversationId, CoreError> {
    // NFC and no invisible, bidi or control characters (e2ee.md §4.6.5): the name is sent, stored
    // and signed byte for byte as checked here. The field checks it first.
    let name = checked_channel_name(&request.name)?;
    let normalized;
    let request = if name == request.name {
      request
    } else {
      normalized = CreateChannelRequest {
        name,
        ..request.clone()
      };
      &normalized
    };
    // Before the server creates anything: once anchoring is on, a channel this device can't anchor
    // isn't created at all (e2ee.md §4.6.5, D2).
    let maybe_list_version = Box::pin(self.prepare_anchored_founding()).await?;
    // Tells the server who alone may sign the role log's first entry (e2ee.md §4.6.5).
    let anchored;
    let request = if maybe_list_version.is_some() && !request.is_anchored {
      anchored = CreateChannelRequest {
        is_anchored: true,
        ..request.clone()
      };
      &anchored
    } else {
      request
    };
    let mut attempt = 1;
    // A lost answer is retried with the same request, hence the same idempotency key: the server
    // returns the channel it already made instead of a second one.
    let conversation = loop {
      match self.api.create_channel(space, request).await {
        Err(ApiError::Network(_)) if request.maybe_idempotency_key.is_some() && attempt < CREATE_ATTEMPTS => {
          attempt += 1;
        },
        other => break other?,
      }
    };
    records::put_json(
      &self.store,
      Table::Conversations,
      &conversation.id.to_string(),
      &conversation,
    )?;
    // A repeated create (idempotency key) returns the channel we already founded.
    if !self.has_group(conversation.id)? {
      // What this device asked for, never the server's answer (e2ee.md §4.6.5, "Founding").
      let maybe_anchor = maybe_list_version
        .map(|version| self.sign_founding(conversation.id, space, &request.name, version))
        .transpose()?;
      self.found_group_anchored(conversation.id, maybe_anchor.as_ref())?;
      if maybe_anchor.is_some() {
        Box::pin(self.pin_own_founding(conversation.id)).await;
      }
      // The creator is the channel's first admin, signed so members don't take the server's word
      // for it (e2ee.md §4.6.1).
      self.found_channel_roles(conversation.id).await;
    }
    Ok(conversation.id)
  }

  /// Opens (or returns) the DM with `user`. The first side to get there founds the group and adds
  /// the other; if both try at once, the loser joins the winner's group (first commit wins).
  pub async fn open_dm(&mut self, user: UserId) -> Result<ConversationId, CoreError> {
    let conversation = self.api.create_dm(&CreateDmRequest { user_id: user }).await?;
    check_direct(&conversation)?;
    self.found_participants_group(conversation, &[user]).await
  }

  /// Makes the user's notes to self when there are none yet ([`ClientSettings::creates_notes_to_self`]):
  /// a DM with oneself, whose group holds only this user's devices; their other devices join it
  /// like any further device. Two devices making it at once end up in one conversation (the
  /// server returns the existing one) and one group (first commit wins).
  pub(crate) async fn ensure_notes_to_self(&mut self) -> Result<(), CoreError> {
    if !self.settings.creates_notes_to_self {
      return Ok(());
    }
    let me = self.user_id();
    let has_notes = self
      .cached_conversations()?
      .values()
      .any(|conversation| conversation.is_notes_to_self(me));
    if has_notes {
      return Ok(());
    }
    self.open_dm(me).await.map(drop)
  }

  /// Opens (or returns) the group DM with exactly these people (and the user). Founding works
  /// like [`Self::open_dm`]: whoever commits first owns the group, the others join by welcome.
  pub async fn open_group_dm(&mut self, users: &[UserId]) -> Result<ConversationId, CoreError> {
    let conversation = self
      .api
      .create_group_dm(&CreateGroupDmRequest {
        user_ids: users.to_vec(),
      })
      .await?;
    check_direct(&conversation)?;
    let me = self.user_id();
    let others: Vec<UserId> = conversation_members(users, me);
    self.found_participants_group(conversation, &others).await
  }

  /// Stores a DM or group DM and founds its MLS group with `others`, unless this device already
  /// has it or someone else founded it first. Until the group holds everybody, a setup record
  /// stays behind so that a setup cut short (crash, lost network) is finished on a later sync
  /// ([`Self::repair_dm_setups`]).
  pub(super) async fn found_participants_group(
    &mut self,
    conversation: teamcraft_proto::ConversationResponse,
    others: &[UserId],
  ) -> Result<ConversationId, CoreError> {
    let id = conversation.id;
    self.pin_if_direct(&conversation)?;
    self.keep_conversation_record(&conversation)?;
    let maybe_setup = records::get_json::<DmSetupRecord>(&self.store, Table::SyncState, &dm_setup_key(id))?;
    if self.has_group(id)? && maybe_setup.is_none() {
      return Ok(id);
    }
    self.start_participants_setup(id, others).await?;
    Ok(id)
  }

  /// Records the verified signing keys of the group's devices, which message signatures are
  /// checked against (security review A10), and retries messages that waited for them.
  /// `at_ms` is the server's time of the commit (or welcome) that showed the members: a device
  /// added back after it left counts again from then on.
  pub(crate) fn remember_member_keys(
    &mut self,
    conversation: ConversationId,
    directory: &PinnedDirectory,
    at_ms: i64,
  ) -> Result<(), CoreError> {
    let Some(group) = self.groups.get(&conversation) else {
      return Ok(());
    };
    let mut is_new = false;
    for device in group.verified_members(directory)? {
      let user = convert::user_from_crypto(device.user_id())?;
      let device_id = convert::device_from_crypto(device.device_id())?;
      // A member again (added back): what it signs from now on counts; what it signed while out
      // still doesn't.
      let key = format!("{conversation}/{user}/{device_id}");
      // Only while it is out: the first commit (or welcome) that shows it again is the one that
      // added it back; later ones must not move its return.
      if let Some(absence) = records::removed_sender(&self.store, &key)?
        && absence.left_at_ms <= at_ms
        && absence
          .maybe_back_at_ms
          .is_none_or(|back| back < absence.left_at_ms)
      {
        records::merge_removed_sender(
          &self.store,
          &key,
          &crate::account_data::SenderAbsence {
            left_at_ms: absence.left_at_ms,
            maybe_back_at_ms: Some(at_ms),
          },
        )?;
        self.update_account_data(|data, _| data.note_sender_back(&key, at_ms))?;
      }
      if records::device_signing_key(&self.store, user, device_id)?.as_ref() != Some(device.signing_key()) {
        records::put_device_signing_key(&self.store, user, device_id, device.signing_key())?;
        is_new = true;
      }
    }
    if is_new {
      self.retry_undecrypted(conversation)?;
    }
    Ok(())
  }

  /// The devices in the conversation's MLS group on this device.
  pub fn group_device_ids(
    &mut self,
    conversation: ConversationId,
  ) -> Result<BTreeSet<teamcraft_proto::DeviceId>, CoreError> {
    let group = self.group_or_error(conversation)?;
    group
      .members()?
      .into_iter()
      .map(|member| convert::device_from_crypto(member.device_id))
      .collect()
  }

  /// Who may make signed changes in the group, with the signed roster's freshness judged at
  /// `at_ms` (the server's time of the commit being checked).
  /// The users with a device in the conversation's group.
  pub fn group_users(&mut self, conversation: ConversationId) -> Result<Vec<UserId>, CoreError> {
    let mut users = Vec::new();
    for member in self.group_or_error(conversation)?.members()? {
      let user = convert::user_from_crypto(member.user_id)?;
      if !users.contains(&user) {
        users.push(user);
      }
    }
    Ok(users)
  }

  /// The admins of the verified roster, none while it is too old to trust (an owner's re-signing
  /// is overdue), and which roster that is.
  pub(super) fn fresh_admins(&self, workspace: &WorkspaceState, at_ms: i64) -> (Vec<UserId>, RosterStanding) {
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

  pub(super) fn group_authority(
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
    let maybe_standings = super::guest::meeting_standings(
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
      .and_then(super::MembersScope::of)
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
          .chain(super::meeting_hosts::meeting_host_users(
            &self.store,
            conversation,
            &workspace,
            self.meeting_time(at_ms),
          )?)
          .chain(super::meeting_hosts::own_organizer(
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
          .chain(super::meeting_hosts::meeting_host_users(
            &self.store,
            conversation,
            &workspace,
            self.meeting_time(at_ms),
          )?)
          .chain(super::meeting_hosts::own_organizer(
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
  async fn is_listed_guest(&mut self, user: UserId) -> Result<bool, CoreError> {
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
  fn may_commit_as_guest(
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
  async fn is_seen_as_guest(&mut self, conversation: ConversationId) -> Result<bool, CoreError> {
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

  /// This device fell out of the group: it asks the members, with a request it signs, to add it
  /// back (e2ee.md §4.6). It keeps its old group until the welcome comes, and asks again after
  /// [`ClientSettings::rejoin_retry`] if none does.
  ///
  /// [`ClientSettings::rejoin_retry`]: super::ClientSettings::rejoin_retry
  pub(crate) async fn request_rejoin(
    &mut self,
    conversation: ConversationId,
    current_epoch: u64,
  ) -> Result<(), CoreError> {
    if self.is_strict_stopped(conversation)? {
      // Stopped at a refused commit, not fallen out: asking to be added back would bring this
      // device into the group that holds what it refused (e2ee.md §4.6.2, D4).
      tracing::debug!(conversation_id = %conversation, "not asking to be added back: stopped in a strict channel");
      return Ok(());
    }
    let now = self.now_ms();
    let maybe_record =
      records::get_json::<RejoinRecord>(&self.store, Table::AppliedChanges, &rejoin_key(conversation))?;
    let attempts = maybe_record.as_ref().map_or(0, |record| record.attempts);
    if let Some(record) = &maybe_record
      && now.saturating_sub(record.requested_at_ms) < self.rejoin_wait_ms(record.attempts)
    {
      return Ok(());
    }
    tracing::warn!(conversation_id = %conversation, "this device fell out of the MLS group; asking to be added back");
    if self.has_pending_commit(conversation)? {
      self.discard_pending_commit(conversation)?;
    }
    // A member needs a key package of this device to add it back.
    if let Err(error) = self.top_up_key_packages().await {
      tracing::debug!(%error, "key packages not topped up before asking to rejoin");
    }
    let has_group = self.has_group(conversation)?;
    let result = self.post_rejoin_request(conversation, current_epoch).await;
    // A device without a group has no queue that would make it ask again: every try counts, also
    // a failed one, so it asks at a growing interval instead of on every sync.
    let attempts = if has_group { 0 } else { attempts.saturating_add(1) };
    if has_group && !matches!(result, Ok(true)) {
      return result.map(|_| ());
    }
    records::put_json(
      &self.store,
      Table::AppliedChanges,
      &rejoin_key(conversation),
      &RejoinRecord {
        requested_at_ms: now,
        attempts,
      },
    )?;
    result.map(|_| ())
  }

  /// How long after a rejoin request this device waits before asking again: `rejoin_retry`, for a
  /// device without a group doubled with every request up to `rejoin_retry_max`.
  fn rejoin_wait_ms(&self, attempts: u32) -> i64 {
    // The shared backoff (`crate::retry`), without jitter: one DM's rejoin requests, not a fleet.
    let policy = RetryPolicy::new(self.settings.rejoin_retry, self.settings.rejoin_retry_max);
    millis(policy.backoff(attempts.saturating_sub(1)))
  }

  /// Posts the signed rejoin request; `Ok(false)` when the group moved on meanwhile.
  async fn post_rejoin_request(
    &mut self,
    conversation: ConversationId,
    current_epoch: u64,
  ) -> Result<bool, CoreError> {
    let mut epoch = current_epoch;
    for round in 0..2 {
      let signed = RejoinRequest::new(
        convert::conversation(conversation),
        epoch,
        self.own_member(),
        &mut OsRng,
      )
      .sign(&self.account.device, self.account.certificate.clone())?;
      let mut payload = REJOIN_REQUEST_MAGIC.to_vec();
      payload.extend_from_slice(&signed.to_bytes()?);
      let request = PostMlsMessageRequest {
        device_id: self.account.device_id,
        epoch,
        kind: MlsMessageKind::Proposal,
        payload: Base64Bytes::new(payload),
      };
      match self.api.post_mls_message(conversation, &request).await {
        Ok(stored) => {
          self.advance_cursor(conversation, &stored)?;
          return Ok(true);
        },
        // Without a group (a welcome that couldn't be joined) there is no queue to catch up
        // with: the conflict names the epoch to ask for.
        Err(error) if error.is_epoch_conflict() && round == 0 && !self.has_group(conversation)? => {
          match super::workspace::current_epoch_of(&error) {
            Some(current) => epoch = current,
            None => return Err(error.into()),
          }
        },
        // The group moved on meanwhile; the next sync asks for the new epoch.
        Err(error) if error.is_epoch_conflict() => return Ok(false),
        Err(error) => return Err(error.into()),
      }
    }
    Ok(false)
  }

  pub(crate) fn own_member(&self) -> GroupMember {
    GroupMember {
      user_id: convert::user(self.account.user_id),
      device_id: convert::device(self.account.device_id),
    }
  }

  pub(crate) fn has_requested_rejoin(&self, conversation: ConversationId) -> Result<bool, CoreError> {
    Ok(
      records::get_json::<RejoinRecord>(&self.store, Table::AppliedChanges, &rejoin_key(conversation))?
        .is_some(),
    )
  }

  /// Queues adding back a device that asked for it, if its request checks out here and the device
  /// wasn't added back within `rejoin_cooldown` before the request (server times, issue #149).
  async fn note_rejoin_request(
    &mut self,
    conversation: ConversationId,
    bytes: &[u8],
    requested_at_ms: i64,
  ) -> Result<(), CoreError> {
    if !self.has_group(conversation)? {
      return Ok(());
    }
    let signed = match SignedRejoinRequest::from_bytes(bytes) {
      Ok(signed) => signed,
      Err(error) => {
        tracing::warn!(conversation_id = %conversation, %error, "ignored a malformed rejoin request");
        return Ok(());
      },
    };
    let user = convert::user_from_crypto(signed.unverified().device().user_id)?;
    let directory = self.pin_identities([user]).await?;
    let member = match self
      .group_or_error(conversation)?
      .check_rejoin_request(&signed, &directory)
    {
      Ok(member) => member,
      Err(error) => {
        tracing::warn!(conversation_id = %conversation, %error, "ignored a rejoin request");
        return Ok(());
      },
    };
    let device = convert::device_from_crypto(member.device_id)?;
    if self.was_readded_recently(conversation, device, requested_at_ms)? {
      tracing::warn!(
        conversation_id = %conversation,
        device_id = %device,
        "ignored a rejoin request for a device added back shortly before"
      );
      return Ok(());
    }
    let not_before_ms = self
      .now_ms()
      .saturating_add(self.commit_delay_ms(conversation, device)?)
      .saturating_add(self.strict_rejoin_delay_ms(conversation)?);
    self.queue_pending(PendingChange::Rejoin {
      conversation_id: conversation,
      user_id: user,
      device_id: device,
      request: Base64Bytes::new(bytes.to_vec()),
      not_before_ms,
      attempts: 0,
    })
  }

  /// Answers a device's rejoin request: removes its old leaf and adds it from a fresh key
  /// package. `Ok(true)` when done, here or by another member; `Ok(false)` to retry later.
  pub(crate) async fn answer_rejoin(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    device: DeviceId,
    request: &[u8],
  ) -> Result<bool, CoreError> {
    if !self.has_group(conversation)? {
      return Ok(true);
    }
    // Adding back another user's device is a commit the members refuse from a guest (e2ee.md
    // §4.6, "What a guest may commit", #1077): left to them, who queued the request as well.
    if user != self.account.user_id && self.is_seen_as_guest(conversation).await? {
      tracing::info!(conversation_id = %conversation, "left a rejoin request to the members: this user is a guest");
      return Ok(true);
    }
    // Another member may have answered meanwhile.
    self.sync_mls(conversation).await?;
    let key = PendingChange::rejoin_key(conversation, device);
    if self.store.get(Table::PendingChanges, &key)?.is_none() {
      return Ok(true);
    }
    self.resolve_pending_commit(conversation).await?;
    let signed = SignedRejoinRequest::from_bytes(request)?;
    let directory = self.trusted_directory([user]).await?;
    let claim = ClaimKeyPackagesRequest {
      conversation_id: conversation,
      maybe_only_device_ids: Some(vec![device]),
      exclude_device_ids: Vec::new(),
    };
    let claimed = match self.api.claim_key_packages(user, &claim).await {
      Ok(claimed) => claimed,
      Err(error) if error.error_code() == Some(&teamcraft_proto::ErrorCode::KeyPackageExhausted) => {
        return Ok(false);
      },
      Err(error) => return Err(error.into()),
    };
    let Some(package) = claimed
      .packages
      .into_iter()
      .find(|package| package.device_id == device)
    else {
      return Ok(false);
    };
    let group = self
      .groups
      .get_mut(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?;
    let output = group.commit_rejoin(
      &self.provider,
      &self.account.device,
      &signed,
      package.key_package.as_slice(),
      &directory,
    )?;
    let Some(own) = self.post_commit(conversation, output, &[device]).await? else {
      return Ok(false);
    };
    if let Some(share) = self.after_own_commit(conversation, &own.update, own.at_ms)?
      && let Err(error) = self.share_history_or_queue(conversation, share).await
    {
      // Queued when it may work later; the device is back in the group either way.
      tracing::warn!(conversation_id = %conversation, %error, "keys for a device added back not sent yet");
    }
    tracing::info!(conversation_id = %conversation, device_id = %device, "added back a device that fell out of the group");
    Ok(true)
  }

  /// A commit that added `device` back merged at `at_ms` (server time): a waiting request for it is
  /// answered, and further requests are ignored for `rejoin_cooldown`.
  fn note_device_readded(
    &mut self,
    conversation: ConversationId,
    device: GroupMember,
    at_ms: i64,
  ) -> Result<(), CoreError> {
    let device = convert::device_from_crypto(device.device_id)?;
    self.store.delete(
      Table::PendingChanges,
      &PendingChange::rejoin_key(conversation, device),
    )?;
    let key = readded_key(conversation, device);
    let is_newer = records::get_json::<ReaddedRecord>(&self.store, Table::AppliedChanges, &key)?
      .is_none_or(|record| record.at_ms < at_ms);
    if is_newer {
      records::put_json(&self.store, Table::AppliedChanges, &key, &ReaddedRecord { at_ms })?;
    }
    Ok(())
  }

  /// Whether `device` was added back less than `rejoin_cooldown` before `requested_at_ms`, or after
  /// it (an old request). A record past the cooldown is dropped.
  fn was_readded_recently(
    &mut self,
    conversation: ConversationId,
    device: DeviceId,
    requested_at_ms: i64,
  ) -> Result<bool, CoreError> {
    let key = readded_key(conversation, device);
    let Some(record) = records::get_json::<ReaddedRecord>(&self.store, Table::AppliedChanges, &key)? else {
      return Ok(false);
    };
    let cooldown_ms = i64::try_from(self.settings.rejoin_cooldown.as_millis()).unwrap_or(i64::MAX);
    if requested_at_ms >= record.at_ms.saturating_add(cooldown_ms) {
      self.store.delete(Table::AppliedChanges, &key)?;
      return Ok(false);
    }
    Ok(true)
  }

  /// Drops the re-add records whose cooldown is over by the newest server time this device saw
  /// (its MLS queue cursors), so they don't pile up (issue #391); [`Self::was_readded_recently`]
  /// would drop them for the next request anyway. A request older than the re-add (replayed) is
  /// then answered once more, bounded by the request's own freshness (e2ee.md §4.6).
  pub(crate) fn prune_readded_records(&mut self) -> Result<(), CoreError> {
    let Some(server_now_ms) = self
      .sync
      .mls_cursors
      .values()
      .map(|cursor| cursor.snowflake().unix_millis())
      .max()
    else {
      return Ok(());
    };
    let cooldown_ms = i64::try_from(self.settings.rejoin_cooldown.as_millis()).unwrap_or(i64::MAX);
    let mut pruned = 0_usize;
    let records =
      records::list_json_with_prefix::<ReaddedRecord>(&self.store, Table::AppliedChanges, READDED_PREFIX)?;
    for (key, record) in records {
      if server_now_ms >= record.at_ms.saturating_add(cooldown_ms) {
        self.store.delete(Table::AppliedChanges, &key)?;
        pruned += 1;
      }
    }
    if pruned > 0 {
      tracing::debug!(pruned, "dropped re-add records past their cooldown");
    }
    Ok(())
  }

  pub(crate) fn advance_cursor(
    &mut self,
    conversation: ConversationId,
    message: &MlsMessageResponse,
  ) -> Result<(), CoreError> {
    let cursor = self.sync.mls_cursors.entry(conversation).or_insert(message.id);
    if *cursor < message.id {
      *cursor = message.id;
    }
    self.persist_sync()
  }

  /// Puts the group's queue cursor right after `id`, also back: the group just joined starts
  /// there.
  fn set_cursor(&mut self, conversation: ConversationId, id: MlsMessageId) -> Result<(), CoreError> {
    self.sync.mls_cursors.insert(conversation, id);
    self.persist_sync()
  }

  /// Keeps the server's record of a conversation this device just asked for, with its read
  /// position merged into the register ([`crate::read_position`]) in the same group of writes.
  fn keep_conversation_record(
    &self,
    response: &teamcraft_proto::ConversationResponse,
  ) -> Result<(), CoreError> {
    crate::store::write_group(&self.store, || -> Result<(), CoreError> {
      records::put_json(
        &self.store,
        Table::Conversations,
        &response.id.to_string(),
        response,
      )?;
      crate::read_position::merge_server(&self.store, response)
    })
  }
}

/// The other people of a group DM: `users` without the user and without duplicates, in order.
fn conversation_members(users: &[UserId], me: UserId) -> Vec<UserId> {
  let mut seen = BTreeSet::new();
  users
    .iter()
    .copied()
    .filter(|user| *user != me && seen.insert(*user))
    .collect()
}

/// Devices a commit took out of the group for good (a rejoining device stays).
fn left_members(update: &MembershipUpdate) -> Vec<GroupMember> {
  update
    .removed
    .iter()
    .filter(|member| Some(**member) != update.maybe_rejoined)
    .copied()
    .collect()
}

/// Where this device notes that it asked to be added back to a group.
pub(crate) fn rejoin_key(conversation: ConversationId) -> String {
  format!("rejoin/{conversation}")
}

/// Where a member notes when another device was last added back to the conversation's group.
fn readded_key(conversation: ConversationId, device: DeviceId) -> String {
  format!("{READDED_PREFIX}{conversation}/{device}")
}

/// The server names the conversation it answers a DM request with: only a DM or group DM is taken,
/// so it can't turn "write to these people" into a post in a channel.
fn check_direct(conversation: &teamcraft_proto::ConversationResponse) -> Result<(), CoreError> {
  match conversation.kind {
    ConversationKind::Dm | ConversationKind::Group => Ok(()),
    _ => Err(CoreError::NotADirectConversation(conversation.id)),
  }
}
