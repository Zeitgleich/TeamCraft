//! MLS groups per conversation: creation, signed membership changes with rebase on conflict,
//! welcomes, and processing the server's ordered MLS queue (e2ee.md §4, §4.6).

use std::collections::{BTreeMap, BTreeSet};

use openmls_rust_crypto::OpenMlsRustCrypto;
use rand_core::OsRng;
use teamcraft_crypto::channel_anchor::ChannelAnchor;
use teamcraft_crypto::content_key::{ContentKey, ContentKeyId};
use teamcraft_crypto::identity::VerifiedDevice;
use teamcraft_crypto::membership::{
  HistoryShare, MembershipAction, MembershipChange, SignedMembershipChange,
};
use teamcraft_crypto::mls::{
  CommitOutput, ContentKeyBundle, ConversationGroup, GroupEvent, GroupMember, MembershipUpdate, MlsError,
  RejoinRequest, SignedRejoinRequest, VerifiedWelcome,
};
use teamcraft_proto::channel_name::checked_channel_name;
use teamcraft_proto::{
  AddConversationMemberRequest, Base64Bytes, ClaimKeyPackagesRequest, ConversationId, ConversationKind,
  CreateChannelRequest, CreateDmRequest, CreateGroupDmRequest, DeviceId, HistoryPolicy, Id, IdempotencyKey,
  ListMlsMessagesQuery, ListMlsMessagesResponse, MeetingId, MlsMessageId, MlsMessageKind, MlsMessageResponse,
  MlsWelcome, PostMlsCommitRequest, PostMlsMessageRequest, SpaceId, UserId,
};

use super::admin_joins::JoinCommit;
use super::key_history::{SealedShare, ShareGuard};
use super::meeting_records::meeting_of_chat_key;
use super::member_device::{GroupInfoOutcome, MemberDeviceJoin};
use super::strict_channels::{self, StrictWelcome};
use super::workspace::{PendingChange, SharedKeys};
use super::{Client, pending_post_key};
use crate::api::{ApiError, ServerApi};
use crate::convert;
use crate::error::CoreError;
use crate::meeting_invitees::InviteeList;
use crate::meeting_standing::MeetingStanding;
use crate::mls_storage::adopt_mls_entries;
use crate::records;
use crate::retry::{RetryPolicy, millis};
use crate::store::{AwayChange, ConversationEvent, LocalStore, Table};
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
/// Rounds of "catch up, send the lost commit again" before [`Client::sync_mls`] leaves a commit
/// pending for the next sync.
const PENDING_COMMIT_ROUNDS: u32 = 3;
/// Tries of a create request whose answer was lost; all carry the same idempotency key.
pub(crate) const CREATE_ATTEMPTS: u32 = 3;
/// Key prefix of [`DmSetupRecord`]s in the sync state.
const DM_SETUP_PREFIX: &str = "dm-setup/";
/// Key prefix of [`ReaddedRecord`]s in the applied changes.
const READDED_PREFIX: &str = "readded/";
/// Key prefix of the notes in [`Table::SyncState`] that the server holds a meeting chat's group
/// information (#494).
const GROUP_INFO_PUBLISHED_PREFIX: &str = "group-info-published/";
/// Key prefix of the lists of users taken off a meeting's invitees whom this device still has to
/// remove from the chat's group, in [`Table::SyncState`].
const MEETING_REMOVALS_PREFIX: &str = "meeting-removals/";

/// This device's commit, merged: what it did and when the server stored it.
pub(super) struct OwnCommit {
  update: MembershipUpdate,
  at_ms: i64,
}

/// Where the queue left this device after one pass of [`Client::sync_mls`].
struct CatchUp {
  /// An entry from a later epoch came with every earlier one handled: this device missed or
  /// refused a commit the others merged.
  is_behind: bool,
  current_epoch: u64,
}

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

/// A DM or group DM this device created whose MLS group doesn't hold everybody yet: kept until
/// it does, so a setup cut short is finished later (issue #228).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct DmSetupRecord {
  /// Who the user opened it with (from the user's own request, not the server's member list).
  others: Vec<UserId>,
  tried_at_ms: i64,
  /// Attempts so far: each doubles the wait before the next, up to `rejoin_retry_max`.
  attempts: u32,
  /// The content key this device made when it founded the group, while it may still lose the
  /// founding race; it stops being current if it does.
  #[serde(default)]
  maybe_founding_key_id: Option<[u8; 16]>,
  /// Everybody else is in the group except people without a device, whose first device makes
  /// their [`PendingChange::AddUser`] due: nothing to repair until then. The record stays, so a
  /// founding race with that person's first device is still settled as above.
  #[serde(default)]
  is_waiting_for_device: bool,
  /// Waiting for a welcome (another founding won, or someone else founded): until when that is
  /// shown as "setting up encryption", and as failed afterwards, with a retry (#278).
  #[serde(default)]
  maybe_welcome_deadline_ms: Option<i64>,
  /// Noted by `set_up_meeting_chat`: the repair checks that the conversation still is a meeting
  /// chat before it founds anything, so a record for another kind of conversation never founds a
  /// group there.
  #[serde(default)]
  is_meeting_chat: bool,
}

/// Where the setup of a DM this device created stands, for the UI (#278).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmSetupStatus {
  /// Waiting for the welcome into the group the other side founded; shown as failed after
  /// `remaining` (the UI plans one timer for it).
  WaitingForWelcome { remaining: std::time::Duration },
  /// No welcome within `dm_welcome_timeout`: the user can retry ([`Client::retry_dm_setup`]).
  Failed,
}

/// The setup status of `conversation` at `now_ms`; `None` when nothing is waited for. Read by the
/// UI from the store.
pub fn dm_setup_status(
  store: &impl LocalStore,
  conversation: ConversationId,
  now_ms: i64,
) -> Result<Option<DmSetupStatus>, CoreError> {
  let maybe_setup: Option<DmSetupRecord> =
    records::get_json(store, Table::SyncState, &dm_setup_key(conversation))?;
  Ok(maybe_setup.and_then(|setup| {
    let deadline = setup.maybe_welcome_deadline_ms?;
    Some(match u64::try_from(deadline.saturating_sub(now_ms)) {
      Ok(remaining_ms) if remaining_ms > 0 => DmSetupStatus::WaitingForWelcome {
        remaining: std::time::Duration::from_millis(remaining_ms),
      },
      _ => DmSetupStatus::Failed,
    })
  }))
}

/// What became of opening a welcome.
enum WelcomeJoin {
  Joined(Box<JoinedWelcome>),
  /// Not for this device or not acceptable; the welcome is done with.
  Rejected(MlsError),
  /// This device's leaf is in the members' tree, but it has no group and can't open the welcome
  /// again, so it asks to be added back: the welcome was opened (which spends the key package)
  /// and a network error stopped the join, or its key package was deleted already (e2ee.md
  /// §4.3.1) while the server still lists the user in the conversation.
  KeyPackageSpent,
}

/// A welcome opened and its group joined ([`WelcomeJoin::Joined`]).
struct JoinedWelcome {
  group: ConversationGroup,
  directory: PinnedDirectory,
  /// The member whose commit made the welcome.
  sender: GroupMember,
  /// Who is new or gone since this device's last tree, after an add-back into a strict channel
  /// (e2ee.md §4.6.2).
  away_lines: Vec<(UserId, AwayChange)>,
}

/// The claimed key packages of one user that can go into a commit.
#[derive(Default)]
struct UsablePackages {
  key_packages: Vec<Vec<u8>>,
  recipients: Vec<teamcraft_proto::DeviceId>,
  /// Why the first left-out package was refused.
  maybe_first_error: Option<MlsError>,
}

/// What processing one MLS queue entry led to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MlsProgress {
  Done,
  /// The entry is from a later epoch than ours: fetch the backlog first.
  NeedsBacklog,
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
  pub(super) fn note_meeting_of_chat(&self, id: ConversationId, meeting: MeetingId) -> Result<(), CoreError> {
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
  async fn found_meeting_group(&mut self, id: ConversationId) -> Result<(), CoreError> {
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
  pub(super) async fn set_up_meeting_chat_with(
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
    if let Some(space) = super::calendar_meetings::space_of_meeting_chat(&self.store, id)? {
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
  fn is_space_meeting_chat(&self, id: ConversationId) -> Result<bool, CoreError> {
    #[cfg(feature = "ui")]
    return Ok(super::calendar_meetings::space_of_meeting_chat(&self.store, id)?.is_some());
    #[cfg(not(feature = "ui"))]
    {
      let _ = id;
      Ok(false)
    }
  }

  /// Whether the meetings this device holds name `id` as the chat of a space-wide meeting still to
  /// come (docs/calendar.md §6.5).
  pub(super) fn is_upcoming_space_meeting_chat(&self, id: ConversationId) -> Result<bool, CoreError> {
    #[cfg(feature = "ui")]
    return super::calendar_meetings::is_upcoming_space_meeting_chat(&self.store, id, self.now_ms());
    #[cfg(not(feature = "ui"))]
    {
      let _ = id;
      Ok(false)
    }
  }

  /// Removes the users the organizer took off a meeting's invitee list from the encryption group,
  /// one signed commit each, and forgets each once it is out. Without a group on this device
  /// nothing happens now (the record waits). Admitted guests and members are not on the list.
  pub(super) async fn apply_meeting_removals(&mut self, id: ConversationId) -> Result<(), CoreError> {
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

  pub(super) fn pending_meeting_removals(&self, id: ConversationId) -> Result<Vec<UserId>, CoreError> {
    Ok(records::get_json(&self.store, Table::SyncState, &meeting_removals_key(id))?.unwrap_or_default())
  }

  pub(super) fn save_meeting_removals(&self, id: ConversationId, users: &[UserId]) -> Result<(), CoreError> {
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
  pub(super) async fn rejoin_superseded_group(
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

  pub(super) fn has_published_meeting_group_info(&self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(records::get_json::<bool>(&self.store, Table::SyncState, &group_info_published_key(id))?.is_some())
  }

  pub(super) fn note_meeting_group_info_published(&self, id: ConversationId) -> Result<(), CoreError> {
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

  /// Takes the next step of this device's setup of the conversation's group, if it set one up.
  /// `Ok(false)` without a setup.
  pub(super) async fn continue_participants_setup(&mut self, id: ConversationId) -> Result<bool, CoreError> {
    let Some(setup) = self.dm_setup(id)? else {
      return Ok(false);
    };
    self.finish_dm_setup(id, &setup.others).await?;
    Ok(true)
  }

  /// Notes (or renews) the setup record of a DM, group DM or meeting chat with `others` and takes
  /// the first step of [`Self::finish_dm_setup`]: founds the group when nobody has one, joins
  /// one somebody else founded, and adds whoever of `others` is missing.
  pub(super) async fn start_participants_setup(
    &mut self,
    id: ConversationId,
    others: &[UserId],
  ) -> Result<bool, CoreError> {
    self.note_participants_setup(id, others, false)?;
    self.finish_dm_setup(id, others).await
  }

  /// Notes (or renews) the setup record of a DM, group DM or meeting chat with `others`.
  fn note_participants_setup(
    &mut self,
    id: ConversationId,
    others: &[UserId],
    is_meeting_chat: bool,
  ) -> Result<(), CoreError> {
    let maybe_setup = self.dm_setup(id)?;
    // Asked for by the user: tried now, whatever the backoff of an earlier attempt says.
    let setup = DmSetupRecord {
      others: others.to_vec(),
      tried_at_ms: self.now_ms(),
      attempts: maybe_setup
        .as_ref()
        .map_or(0, |record| record.attempts)
        .saturating_add(1),
      maybe_founding_key_id: maybe_setup.and_then(|record| record.maybe_founding_key_id),
      is_waiting_for_device: false,
      maybe_welcome_deadline_ms: None,
      is_meeting_chat,
    };
    records::put_json(&self.store, Table::SyncState, &dm_setup_key(id), &setup)
  }

  /// Finishes the MLS setup of DMs this device created whose setup was cut short, at a growing
  /// interval per DM (`rejoin_retry` doubled per attempt, up to `rejoin_retry_max`). One DM
  /// failing doesn't keep the others from being repaired. Returns how many were completed.
  pub(crate) async fn repair_dm_setups(&mut self) -> Result<usize, CoreError> {
    let mut repaired = 0;
    // Meeting chat setups queued but lost before they ran (#2258).
    let mut maybe_first_error = self.finish_owed_meeting_setups().await.err();
    // Guests this device admitted whose access has ended leave the group even if the server's
    // removal event never came.
    self.queue_ended_guests()?;
    // Removals from meeting chats' groups that did not go through yet.
    let removals: Vec<(String, Vec<UserId>)> =
      records::list_json_with_prefix(&self.store, Table::SyncState, MEETING_REMOVALS_PREFIX)?;
    for (key, _) in removals {
      let Some(id) = key
        .strip_prefix(MEETING_REMOVALS_PREFIX)
        .and_then(|id| id.parse::<ConversationId>().ok())
      else {
        continue;
      };
      match self.apply_meeting_removals(id).await {
        Ok(()) => {},
        Err(error) if error.is_transient() => {
          maybe_first_error.get_or_insert(error);
        },
        Err(error) => {
          tracing::warn!(conversation_id = %id, %error, "could not remove a user from a meeting chat's group");
        },
      }
    }
    let conversations = self.cached_conversations()?;
    let setups: Vec<(String, DmSetupRecord)> =
      records::list_json_with_prefix(&self.store, Table::SyncState, DM_SETUP_PREFIX)?;
    for (key, setup) in setups {
      let Some(id) = key
        .strip_prefix(DM_SETUP_PREFIX)
        .and_then(|id| id.parse::<ConversationId>().ok())
      else {
        continue;
      };
      let (is_member, kind) = match conversations.get(&id) {
        Some(response) => (response.maybe_my_membership.is_some(), response.kind.clone()),
        // Noted before the conversation was known here (a meeting chat whose setup was cut off
        // right away): asked once more instead of dropped.
        None => match self.api.conversation(id).await {
          Ok(response) => {
            self.pin_if_direct(&response)?;
            self.keep_conversation_record(&response)?;
            (response.maybe_my_membership.is_some(), response.kind)
          },
          Err(error) if error.is_not_found() || error.is_forbidden() => (false, ConversationKind::Dm),
          Err(error) => {
            maybe_first_error.get_or_insert(error.into());
            continue;
          },
        },
      };
      // A meeting chat's record never founds a group in a conversation of another kind.
      if setup.is_meeting_chat && kind != ConversationKind::Meeting {
        self.store.delete(Table::SyncState, &key)?;
        continue;
      }
      if !is_member {
        // Gone or left: nothing to set up any more.
        self.store.delete(Table::SyncState, &key)?;
        continue;
      }
      let now = self.now_ms();
      // Waiting for somebody's first device costs nothing; `device_add` wakes it.
      if setup.is_waiting_for_device
        || now.saturating_sub(setup.tried_at_ms) < self.rejoin_wait_ms(setup.attempts)
      {
        continue;
      }
      records::put_json(
        &self.store,
        Table::SyncState,
        &key,
        &DmSetupRecord {
          tried_at_ms: now,
          attempts: setup.attempts.saturating_add(1),
          ..setup.clone()
        },
      )?;
      match self.finish_dm_setup(id, &setup.others).await {
        Ok(true) => repaired += 1,
        Ok(false) => {},
        // Network trouble fails the sync (it is retried); anything else waits for the next try
        // here instead of failing every sync.
        Err(error) if error.is_transient() => {
          maybe_first_error.get_or_insert(error);
        },
        Err(error) => {
          tracing::warn!(conversation_id = %id, %error, "could not finish setting up a DM");
        },
      }
    }
    maybe_first_error.map_or(Ok(repaired), Err)
  }

  /// One idempotent step towards a complete DM group: settles a commit whose answer was lost,
  /// joins a group someone else founded, founds the group only when neither the server nor this
  /// device has one, and adds whoever is missing. A group of one this device founded is given up
  /// only for a verified welcome of the winner's group ([`Self::join_from_welcome`]), never on
  /// the server's word, so the group never forks and a server can't make devices found again and
  /// again (e2ee.md §4.6). `Ok(true)` once everybody is in.
  pub(super) async fn finish_dm_setup(
    &mut self,
    id: ConversationId,
    others: &[UserId],
  ) -> Result<bool, CoreError> {
    if self.has_group(id)? {
      self.resolve_pending_commit(id).await?;
    }
    self.sync_welcomes().await?;
    let query = ListMlsMessagesQuery {
      maybe_after: None,
      maybe_limit: Some(1),
    };
    let server_epoch = self.api.list_mls_messages(id, &query).await?.current_epoch;
    let is_meeting_chat = self.dm_setup(id)?.is_some_and(|setup| setup.is_meeting_chat);
    match self.mls_epoch(id)? {
      // A meeting chat is only ever founded by the organizer's devices: the winner is the
      // organizer's other device, which sends this one no welcome. It joins by external commit.
      // Unless that commit is the other device joining this very group: the queue tells.
      Some(0) if server_epoch > 0 && is_meeting_chat => {
        // Boxed: a sync's future is large, and this rare path would add it to every setup's.
        Box::pin(self.sync_mls(id)).await?;
        if self.mls_epoch(id)?.is_none_or(|epoch| epoch == 0) {
          // Not joined (yet): adding to this group would only lose the epoch again.
          return self.complete_dm_setup(id, others);
        }
      },
      Some(0) if server_epoch > 0 => {
        // Another founding won, says the server: this device waits for the winner's welcome.
        // Adding now would only lose the epoch again and spend the others' key packages.
        tracing::info!(conversation_id = %id, "waiting for the welcome of the DM group that was founded first");
        self.note_waiting_for_welcome(id)?;
        if self.has_requested_rejoin(id)? {
          // That welcome was opened but not joined (its key package is spent): ask the members
          // again, at the rejoin backoff; their new welcome replaces this group once it checks out.
          self.request_rejoin(id, server_epoch).await?;
        }
        return self.complete_dm_setup(id, others);
      },
      Some(_) => {},
      None if server_epoch == 0 && is_meeting_chat => Box::pin(self.found_meeting_group(id)).await?,
      None if server_epoch == 0 => self.found_dm_group(id)?,
      None => {
        // Someone else founded it: their welcome is on the way, or another device of this user is
        // in the group and adds this one.
        if let Err(error) = self.join_as_member_device(id).await {
          tracing::debug!(conversation_id = %id, %error, "not joined as a further device");
        }
        if !self.has_group(id)? {
          self.note_waiting_for_welcome(id)?;
        }
        return self.complete_dm_setup(id, others);
      },
    }
    for user in others {
      if self.group_users(id)?.contains(user) {
        continue;
      }
      self
        .commit_change(
          id,
          ChangeSource::Own(MembershipAction::AddUser {
            user_id: convert::user(*user),
            history: HistoryShare::Full,
          }),
        )
        .await?;
      if self.group_users(id)?.contains(user) {
        continue;
      }
      // Somebody who hasn't set up the app yet goes in when their first device appears.
      if self.wait_for_first_device(id, *user, HistoryShare::Full).await? {
        continue;
      }
      if self.is_unfinished_dm_founding(id)? {
        // Nothing went in (another founding won the epoch, or no key packages): try later.
        break;
      }
    }
    self.complete_dm_setup(id, others)
  }

  /// "Retry" on a DM whose setup waits for a welcome (#278): tries the setup again now, and if
  /// the welcome is still missing, asks the members once more, with a signed rejoin request, to
  /// add this device (the welcome may be lost, or its key package spent). The wait starts anew.
  pub async fn retry_dm_setup(&mut self, id: ConversationId) -> Result<(), CoreError> {
    let Some(setup) = self.dm_setup(id)? else {
      return Ok(());
    };
    let setup = DmSetupRecord {
      tried_at_ms: self.now_ms(),
      maybe_welcome_deadline_ms: None,
      ..setup
    };
    records::put_json(&self.store, Table::SyncState, &dm_setup_key(id), &setup)?;
    if self.finish_dm_setup(id, &setup.others).await? {
      return Ok(());
    }
    let is_waiting = self
      .dm_setup(id)?
      .is_some_and(|setup| setup.maybe_welcome_deadline_ms.is_some());
    if !is_waiting {
      return Ok(());
    }
    let query = ListMlsMessagesQuery {
      maybe_after: None,
      maybe_limit: Some(1),
    };
    let server_epoch = self.api.list_mls_messages(id, &query).await?.current_epoch;
    // The user asked: not held back by the backoff of an earlier request.
    self.store.delete(Table::AppliedChanges, &rejoin_key(id))?;
    self.request_rejoin(id, server_epoch).await
  }

  /// Starts the wait for a welcome, unless it runs already.
  fn note_waiting_for_welcome(&mut self, id: ConversationId) -> Result<(), CoreError> {
    let Some(setup) = self.dm_setup(id)? else {
      return Ok(());
    };
    if setup.maybe_welcome_deadline_ms.is_some() {
      return Ok(());
    }
    let timeout_ms = i64::try_from(self.settings.dm_welcome_timeout.as_millis()).unwrap_or(i64::MAX);
    let setup = DmSetupRecord {
      maybe_welcome_deadline_ms: Some(self.now_ms().saturating_add(timeout_ms)),
      ..setup
    };
    records::put_json(&self.store, Table::SyncState, &dm_setup_key(id), &setup)
  }

  /// The welcome a DM's setup waited for was joined: the setup is done if everybody is in, and
  /// waits for no welcome any more either way.
  fn note_dm_welcome_joined(&mut self, id: ConversationId) -> Result<(), CoreError> {
    let Some(setup) = self.dm_setup(id)? else {
      return Ok(());
    };
    let setup = DmSetupRecord {
      maybe_welcome_deadline_ms: None,
      ..setup
    };
    records::put_json(&self.store, Table::SyncState, &dm_setup_key(id), &setup)?;
    self.complete_dm_setup(id, &setup.others).map(|_| ())
  }

  /// Founds a DM's group. A content key this device makes for it is noted in the setup record
  /// first, so that giving the group up later (another founding won) can stop using it.
  fn found_dm_group(&mut self, id: ConversationId) -> Result<(), CoreError> {
    self.found_dm_group_anchored(id, None)
  }

  /// [`Self::found_dm_group`] with `maybe_anchor` in the group context (a meeting chat, D10).
  fn found_dm_group_anchored(
    &mut self,
    id: ConversationId,
    maybe_anchor: Option<&ChannelAnchor>,
  ) -> Result<(), CoreError> {
    let has_current = self
      .account
      .key_bag
      .ring(convert::conversation(id))
      .is_some_and(|ring| ring.current().is_some());
    let maybe_key = (!has_current).then(|| ContentKey::generate(&mut OsRng));
    if let Some(key) = &maybe_key
      && let Some(setup) = self.dm_setup(id)?
    {
      let setup = DmSetupRecord {
        maybe_founding_key_id: Some(*key.id().as_bytes()),
        ..setup
      };
      records::put_json(&self.store, Table::SyncState, &dm_setup_key(id), &setup)?;
    }
    self.found_group_from(id, maybe_key, maybe_anchor)
  }

  /// Forgets the setup record once this device is in a group that holds everybody. Done as well
  /// when the only ones missing wait for their first device: the record stays, marked so that
  /// nothing retries it ([`DmSetupRecord::is_waiting_for_device`]).
  fn complete_dm_setup(&mut self, id: ConversationId, others: &[UserId]) -> Result<bool, CoreError> {
    if !self.has_group(id)? {
      return Ok(false);
    }
    let users = self.group_users(id)?;
    let missing: Vec<UserId> = others
      .iter()
      .copied()
      .filter(|user| !users.contains(user))
      .collect();
    if missing.is_empty() {
      self.store.delete(Table::SyncState, &dm_setup_key(id))?;
      return Ok(true);
    }
    let waiting = super::pending_user_additions(&self.store, id)?;
    let is_waiting_for_device = missing
      .iter()
      .all(|user| waiting.contains(&(*user, super::UserAddWait::NoDevice)));
    if !is_waiting_for_device {
      return Ok(false);
    }
    if let Some(setup) = self.dm_setup(id)? {
      let setup = DmSetupRecord {
        is_waiting_for_device: true,
        ..setup
      };
      records::put_json(&self.store, Table::SyncState, &dm_setup_key(id), &setup)?;
    }
    Ok(true)
  }

  /// The people a DM was opened with, while its setup isn't finished; the setup is retried by
  /// [`Self::repair_dm_setups`] again (no longer waiting for a device).
  pub(super) fn resume_dm_setup(&mut self, id: ConversationId) -> Result<Option<Vec<UserId>>, CoreError> {
    let Some(setup) = self.dm_setup(id)? else {
      return Ok(None);
    };
    let others = setup.others.clone();
    let setup = DmSetupRecord {
      is_waiting_for_device: false,
      ..setup
    };
    records::put_json(&self.store, Table::SyncState, &dm_setup_key(id), &setup)?;
    Ok(Some(others))
  }

  /// A DM whose other side never set up the app: the setup record that only waited for their first
  /// device goes (nothing is left to repair or race), the pending addition keeps the wait's end.
  pub(super) fn forget_waiting_dm_setup(&mut self, id: ConversationId) -> Result<(), CoreError> {
    if self
      .dm_setup(id)?
      .is_some_and(|setup| setup.is_waiting_for_device)
    {
      self.store.delete(Table::SyncState, &dm_setup_key(id))?;
    }
    Ok(())
  }

  /// Gives up a group of one that lost the founding race, once the winner's welcome checked out.
  /// The founding content key stops being current, or this device would keep encrypting with a
  /// key nobody else has; it stays in the ring (and the key bag) for what was encrypted with it.
  fn give_up_founded_group(&mut self, id: ConversationId) -> Result<(), CoreError> {
    // The joined group took over the MLS state stored under this group ID: only the records
    // about the founded one go, deleting its MLS state would delete the joined group's.
    self.forget_group_records(id)?;
    let Some(setup) = self.dm_setup(id)? else {
      return Ok(());
    };
    if let Some(key_id) = setup.maybe_founding_key_id {
      self
        .account
        .key_bag
        .ring_mut(convert::conversation(id))
        .unset_current(ContentKeyId::from_bytes(key_id));
      self.persist_keys()?;
    }
    let setup = DmSetupRecord {
      maybe_founding_key_id: None,
      ..setup
    };
    records::put_json(&self.store, Table::SyncState, &dm_setup_key(id), &setup)
  }

  /// Whether this device holds a DM group it founded and nobody else is in: still at epoch 0, no
  /// commit of its own in flight, and the DM's setup not finished.
  pub(crate) fn is_unfinished_dm_founding(&mut self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(
      self.store.get(Table::SyncState, &dm_setup_key(id))?.is_some()
        && self.mls_epoch(id)? == Some(0)
        && !self.has_pending_commit(id)?,
    )
  }

  /// Whether this device leaves the conversation's MLS queue unread because its group is an
  /// unfinished founding. Not a meeting chat's: while the founder waits for an invitee (one
  /// who hasn't set up the app, or has no key package), the organizer's other device may join the
  /// group by external commit or ask to be added, both through the queue (e2ee.md §4.6, #796).
  pub(crate) fn ignores_queue_while_founding(&mut self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(self.is_unfinished_dm_founding(id)? && !self.is_meeting_chat_setup(id)?)
  }

  /// [`Self::is_unfinished_dm_founding`] of a meeting chat's group.
  fn is_unfinished_meeting_founding(&mut self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(self.is_unfinished_dm_founding(id)? && self.is_meeting_chat_setup(id)?)
  }

  fn is_meeting_chat_setup(&self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(self.dm_setup(id)?.is_some_and(|setup| setup.is_meeting_chat))
  }

  /// Whether this device opened the DM and keeps its setup record.
  pub(crate) fn has_dm_setup(&self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(self.dm_setup(id)?.is_some())
  }

  fn dm_setup(&self, id: ConversationId) -> Result<Option<DmSetupRecord>, CoreError> {
    records::get_json(&self.store, Table::SyncState, &dm_setup_key(id))
  }

  /// Adds `user` to the conversation on the server and in the MLS group, and shares history keys
  /// according to the conversation's history policy (e2ee.md §4.3).
  pub async fn add_member(&mut self, conversation: ConversationId, user: UserId) -> Result<(), CoreError> {
    self.add_member_with_history(conversation, user, None).await
  }

  /// Like [`Self::add_member`], with an explicit "share history" choice (guests still only get
  /// what is sent from their join on). Announces the addition to the members.
  pub async fn add_member_with_history(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    maybe_history: Option<HistoryPolicy>,
  ) -> Result<(), CoreError> {
    self.cancel_removal_on_add(conversation, user)?;
    self
      .api
      .add_member(
        conversation,
        &AddConversationMemberRequest {
          user_id: user,
          maybe_role: None,
        },
      )
      .await?;
    let requested = match maybe_history {
      Some(HistoryPolicy::FromJoin) => HistoryShare::FromJoin,
      Some(HistoryPolicy::Full) => HistoryShare::Full,
      // No choice made: the signed default, not the server's word for the channel (A9).
      _ => self.implicit_history_in(conversation, user).await?,
    };
    // A failed commit is queued and tried again (issue #2718): the user is a member already, so
    // the line saying so goes out either way, and the failure is still reported.
    let (history, committed) = match self.commit_addition(conversation, user, requested).await {
      Ok(history) => (history, Ok(())),
      Err(error) => (requested, Err(error)),
    };
    let shared = match history {
      HistoryShare::FromJoin => HistoryPolicy::FromJoin,
      _ => HistoryPolicy::Full,
    };
    let announced = self
      .announce(
        conversation,
        ConversationEvent::MemberAdded {
          user,
          history: shared,
        },
      )
      .await;
    committed.and(announced)
  }

  /// This device's own MLS add of `user`, whom the server lists already, with the history the user
  /// may get of `requested`; a commit that could not happen now, or failed, is queued. Returns the
  /// history shared.
  pub(crate) async fn commit_addition(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    requested: HistoryShare,
  ) -> Result<HistoryShare, CoreError> {
    let _step = crate::timing::step("commit_addition");
    let committed = self.try_commit_addition(conversation, user, requested).await;
    match committed {
      Ok(history) => {
        self
          .queue_user_addition_if_missing(conversation, user, history)
          .await?;
        Ok(history)
      },
      Err(error) => {
        // The server lists the user already, and only this device decided to add them: without
        // the queued addition nobody ever would (e2ee.md §4.6, "Asking again for a lost
        // hand-over"; issue #2718).
        self.queue_failed_user_addition(conversation, user, requested, &error)?;
        Err(error)
      },
    }
  }

  async fn try_commit_addition(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    requested: HistoryShare,
  ) -> Result<HistoryShare, CoreError> {
    let history = self.effective_history(conversation, user, requested).await?;
    self
      .commit_change(
        conversation,
        ChangeSource::Own(MembershipAction::AddUser {
          user_id: convert::user(user),
          history,
        }),
      )
      .await?;
    Ok(history)
  }

  /// Adds devices of current members that aren't in the group yet (a colleague's new laptop).
  /// These need no signed change: each device is cross-signed by its user (e2ee.md §4.6).
  pub async fn add_missing_devices(&mut self, conversation: ConversationId) -> Result<usize, CoreError> {
    self.resolve_pending_commit(conversation).await?;
    let members = self.api.list_members(conversation).await?;
    let directory = self
      .trusted_directory(members.members.iter().map(|member| member.user.id))
      .await?;
    let group_devices = self.group_device_ids(conversation)?;
    let group_users: BTreeSet<UserId> = self.group_users(conversation)?.into_iter().collect();
    // A guest's device adds further devices of its own user only: the members refuse a guest's
    // commit that touches anybody else (e2ee.md §4.6, "What a guest may commit", #1077), so
    // committing another member's new device here would split the group. The members add it.
    // The same in the group of a shared calendar, where only its owner adds others (docs/calendar.md
    // §5.4).
    let maybe_only = if self.is_seen_as_guest(conversation).await? || !self.adds_others(conversation)? {
      Some(self.account.user_id)
    } else {
      None
    };
    let mut key_packages = Vec::new();
    let mut recipients = Vec::new();
    for member in &members.members {
      if maybe_only.is_some_and(|only| only != member.user.id) {
        continue;
      }
      // Only further devices of users in the group go in without a signed change. A user the
      // server still lists but who has no device here is being removed (the server's membership
      // goes after the MLS removal) or not added yet: claiming their key packages would waste them.
      if !group_users.contains(&member.user.id) {
        continue;
      }
      let devices = self.api.list_user_devices(member.user.id).await?;
      if devices
        .devices
        .iter()
        .all(|device| group_devices.contains(&device.id))
      {
        continue;
      }
      let claimed = self
        .api
        .claim_key_packages(member.user.id, &ClaimKeyPackagesRequest::new(conversation))
        .await?;
      // Other users' devices still go in when one user's packages are all bad.
      let usable = self.usable_key_packages(conversation, member.user.id, claimed.packages, &directory)?;
      key_packages.extend(usable.key_packages);
      recipients.extend(usable.recipients);
    }
    if key_packages.is_empty() {
      return Ok(0);
    }
    let group = self
      .groups
      .get_mut(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?;
    let output =
      group.commit_device_additions(&self.provider, &self.account.device, &key_packages, &directory)?;
    let Some(own) = self.post_commit(conversation, output, &recipients).await? else {
      return Err(CoreError::GaveUp {
        attempts: 1,
        reason: "another commit won the epoch".into(),
      });
    };
    self.remember_member_keys(conversation, &directory, own.at_ms)?;
    Ok(recipients.len())
  }

  /// Whether this user's device may add further devices of other members: everywhere but in the
  /// group of a calendar somebody else shares.
  pub(crate) fn adds_others(&mut self, conversation: ConversationId) -> Result<bool, CoreError> {
    let me = convert::user(self.account.user_id);
    Ok(
      !self
        .group_or_error(conversation)?
        .calendar_share()?
        .is_some_and(|held| held.owner.user_id != me),
    )
  }

  /// Fetches welcomes for this device and joins those groups. Spent key packages aren't deleted
  /// while this runs (a welcome later in the queue may need one, issue #395): a rejoin request for
  /// an unopenable welcome tops up the key packages, whose cleanup waits for the last page.
  pub async fn sync_welcomes(&mut self) -> Result<(), CoreError> {
    self.are_welcomes_synced = false;
    self.is_welcome_cursor_held = false;
    loop {
      let query = ListMlsMessagesQuery {
        maybe_after: self.sync.maybe_welcome_cursor,
        maybe_limit: None,
      };
      let page = self.api.list_welcomes(self.account.device_id, &query).await?;
      for welcome in &page.messages {
        self.join_from_welcome(welcome).await?;
      }
      if !page.has_more || page.messages.is_empty() {
        self.are_welcomes_synced = true;
        return Ok(());
      }
    }
  }

  /// Processes the conversation's MLS queue after the last entry this device handled. A commit of
  /// this device whose answer was lost is merged when it shows up there, or sent again when the
  /// server never got it. A device that can't follow the group any more asks to be added back
  /// (e2ee.md §4.6).
  pub async fn sync_mls(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
    self.sync_mls_from(conversation, None, None).await
  }

  /// [`Self::sync_mls`] with the queue's first page already read (a catch-up reads several
  /// conversations' pages at once, issue #247).
  pub(crate) async fn sync_mls_from(
    &mut self,
    conversation: ConversationId,
    maybe_first: Option<Result<ListMlsMessagesResponse, ApiError>>,
    maybe_members: Option<Vec<UserId>>,
  ) -> Result<(), CoreError> {
    let _step = crate::timing::step("mls_catch_up");
    if self.ignores_queue_while_founding(conversation)? {
      // Nobody else is in this group, so the queue can only hold another founding's group
      // (whose welcome replaces this one) or nothing: following it would only refuse its entries
      // and ask to be added back to a group this device was never in.
      return Ok(());
    }
    let mut catch_up = match self.catch_up_mls(conversation, maybe_first, maybe_members).await {
      Ok(catch_up) => catch_up,
      // The server no longer lets this user read the queue: removed, with the removal commit
      // still to come or refused, or a server that wants this device to stop following the
      // group. Quiet only for the first; otherwise logged and shown (`note_queue_refused`).
      Err(CoreError::Api(error)) if error.is_not_found() || error.is_forbidden() => {
        return self.note_queue_refused(conversation).await;
      },
      Err(error) => return Err(error),
    };
    for _ in 0..PENDING_COMMIT_ROUNDS {
      if catch_up.is_behind || !self.has_pending_commit(conversation)? {
        break;
      }
      // Neither this commit nor another one for the epoch is in the queue: the server never got
      // it. Another commit may win meanwhile; the next pass finds out.
      self.post_pending_again(conversation).await?;
      catch_up = self.catch_up_mls(conversation, None, None).await?;
    }
    if catch_up.current_epoch > 0 && self.is_unfinished_meeting_founding(conversation)? {
      // A meeting chat's founder that read the queue and is still at epoch 0. Those commits may be
      // of a group the organizer's other device founded first, which sends this one no welcome.
      // The group information decides, not the queue or the epoch (e2ee.md §4.6).
      // Boxed: this rare join would otherwise add its size to every sync's future.
      Box::pin(self.rejoin_superseded_group(conversation)).await?;
      return Ok(());
    }
    // A request that went unanswered (members ignore repeats within `rejoin_cooldown`, issue
    // #149): the cursor went past the entries that showed this device behind, the epoch still does.
    let is_still_out = !catch_up.is_behind
      && self.has_requested_rejoin(conversation)?
      && self
        .mls_epoch(conversation)?
        .is_some_and(|epoch| epoch < catch_up.current_epoch);
    if catch_up.is_behind || is_still_out {
      return self.request_rejoin(conversation, catch_up.current_epoch).await;
    }
    if !self.has_pending_commit(conversation)? {
      self.mls_current.insert(conversation);
    }
    self.clear_queue_refused(conversation)?;
    self.note_group_leftovers(conversation)?;
    // Not a reason to fail the sync: the suspects stay and are checked on the next one.
    if let Err(error) = self.check_group_leftovers(conversation).await {
      tracing::debug!(conversation_id = %conversation, %error, "could not check users left in the group yet");
    }
    Ok(())
  }

  /// Catches up the conversation's MLS queue once per gateway connection before the outbox sends
  /// into it, so nothing goes out under a key that a member removed meanwhile still holds.
  pub(crate) async fn ensure_mls_current(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
    if self.mls_current.contains(&conversation) || !self.has_group(conversation)? {
      return Ok(());
    }
    self.sync_mls(conversation).await
  }

  /// One pass over the queue after the cursor, starting with `maybe_first` and with the member list
  /// `maybe_members` when they were read ahead (in the same catch-up, so the same answer the pass
  /// would read itself).
  async fn catch_up_mls(
    &mut self,
    conversation: ConversationId,
    maybe_first: Option<Result<ListMlsMessagesResponse, ApiError>>,
    maybe_members: Option<Vec<UserId>>,
  ) -> Result<CatchUp, CoreError> {
    let mut reads = BacklogReads::new(conversation);
    reads.maybe_members = maybe_members;
    self.maybe_backlog_reads = Some(reads);
    let outcome = self.catch_up_mls_pages(conversation, maybe_first).await;
    self.maybe_backlog_reads = None;
    outcome
  }

  async fn catch_up_mls_pages(
    &mut self,
    conversation: ConversationId,
    mut maybe_first: Option<Result<ListMlsMessagesResponse, ApiError>>,
  ) -> Result<CatchUp, CoreError> {
    loop {
      let page = match maybe_first.take() {
        Some(first) => first?,
        None => {
          let query = ListMlsMessagesQuery {
            maybe_after: self.sync.mls_cursors.get(&conversation).copied(),
            maybe_limit: None,
          };
          self.api.list_mls_messages(conversation, &query).await?
        },
      };
      for message in &page.messages {
        if self.process_mls(message).await? == MlsProgress::NeedsBacklog {
          // Every earlier entry was handled and the group is still an epoch behind: this device
          // missed or refused a commit the others merged. The cursor stays: once the device is
          // added back, the entries after its welcome are still to be read.
          tracing::warn!(conversation_id = %conversation, mls_message_id = %message.id, "MLS entry from a future epoch");
          return Ok(CatchUp {
            is_behind: true,
            current_epoch: page.current_epoch,
          });
        }
        // A commit is a tree to verify and merge: the next one waits for the UI's turn.
        self.hand_back_thread().await;
      }
      if !page.has_more || page.messages.is_empty() {
        return Ok(CatchUp {
          is_behind: false,
          current_epoch: page.current_epoch,
        });
      }
    }
  }

  /// The conversation's members as the server lists them now: read once per pass over its MLS
  /// queue, which is the same answer for every entry of the pass.
  async fn backlog_members(&mut self, conversation: ConversationId) -> Result<Vec<UserId>, ApiError> {
    if let Some(reads) = self.backlog_reads_of(conversation)
      && let Some(members) = &reads.maybe_members
    {
      return Ok(members.clone());
    }
    let members: Vec<UserId> = self
      .api
      .list_members(conversation)
      .await?
      .members
      .into_iter()
      .map(|member| member.user.id)
      .collect();
    if let Some(reads) = self.backlog_reads_of(conversation) {
      reads.maybe_members = Some(members.clone());
    }
    Ok(members)
  }

  /// [`Self::trusted_directory`], with each user's device list read once per pass over the queue:
  /// a backlog of commits read it again for every member and entry, one round trip after the
  /// other (issue #972).
  async fn backlog_trusted_directory(
    &mut self,
    conversation: ConversationId,
    users: Vec<UserId>,
  ) -> Result<PinnedDirectory, CoreError> {
    let Some(read) = self
      .backlog_reads_of(conversation)
      .map(|reads| reads.device_lists_read.clone())
    else {
      return self.trusted_directory(users).await;
    };
    let unread: Vec<UserId> = users
      .iter()
      .copied()
      .filter(|user| !read.contains(user))
      .collect();
    if !unread.is_empty() {
      self.trusted_directory(unread.iter().copied()).await?;
    }
    if let Some(reads) = self.backlog_reads_of(conversation) {
      reads.device_lists_read.extend(unread);
    }
    self.pin_identities(users).await
  }

  fn backlog_reads_of(&mut self, conversation: ConversationId) -> Option<&mut BacklogReads> {
    self
      .maybe_backlog_reads
      .as_mut()
      .filter(|reads| reads.conversation == conversation)
  }

  /// Handles one MLS queue entry of a group (commit, proposal or application message; welcomes go
  /// through [`Self::join_from_welcome`]).
  pub(crate) async fn process_mls(&mut self, message: &MlsMessageResponse) -> Result<MlsProgress, CoreError> {
    let _step = crate::timing::step("mls_process");
    let conversation = message.conversation_id;
    if message.kind == MlsMessageKind::Welcome {
      return Ok(MlsProgress::Done);
    }
    if message.kind == MlsMessageKind::Proposal {
      // An admin's signed change for this group; queued and verified when it is committed.
      if let Some(signed) = message.payload.as_slice().strip_prefix(ADMIN_CHANGE_MAGIC) {
        self.queue_pending(PendingChange::Delegated {
          conversation_id: conversation,
          change: Base64Bytes::new(signed.to_vec()),
        })?;
      }
      if let Some(request) = message.payload.as_slice().strip_prefix(REJOIN_REQUEST_MAGIC)
        && message.sender_device_id != self.account.device_id
      {
        let requested_at_ms = message.id.snowflake().unix_millis();
        self
          .note_rejoin_request(conversation, request, requested_at_ms)
          .await?;
      }
      if let Some(user) = message
        .payload
        .as_slice()
        .strip_prefix(super::member_device::DEVICE_ADD_REQUEST_MAGIC)
        && message.sender_device_id != self.account.device_id
      {
        self
          .note_device_add_request(conversation, message.sender_device_id, user)
          .await?;
      }
      if message.payload.as_slice() == super::key_reask::CURRENT_KEY_REQUEST_MAGIC {
        self.note_current_key_request(conversation, message.sender_device_id)?;
      }
      // A strict channel's ready ask, an answer or an outside signer's roles change (e2ee.md
      // §4.6.2). Boxed: it may read device lists and the roster.
      Box::pin(self.note_strict_proposal(message)).await?;
      self.advance_cursor(conversation, message)?;
      return Ok(MlsProgress::Done);
    }
    if self
      .sync
      .mls_cursors
      .get(&conversation)
      .is_some_and(|cursor| *cursor >= message.id)
    {
      return Ok(MlsProgress::Done);
    }
    let Some(group) = self.group(conversation)? else {
      // Not (yet) a member of the group; the welcome brings the state.
      return Ok(MlsProgress::Done);
    };
    let epoch = group.epoch();
    let is_own = message.sender_device_id == self.account.device_id;
    if message.epoch < epoch || (is_own && message.kind == MlsMessageKind::Application) {
      self.advance_cursor(conversation, message)?;
      return Ok(MlsProgress::Done);
    }
    if message.epoch > epoch {
      if self.is_strict_stopped(conversation)? {
        // Stopped at a refused commit: later epochs build on it (e2ee.md §4.6.2, D4). Passed over,
        // and the next commit for this device's own epoch is taken.
        self.advance_cursor(conversation, message)?;
        return Ok(MlsProgress::Done);
      }
      return Ok(MlsProgress::NeedsBacklog);
    }

    if message.kind == MlsMessageKind::Commit {
      // A reset may explain who this commit removes or lets back in.
      Box::pin(self.sync_identity_resets()).await?;
    }
    // Only a commit removes anybody.
    let with_old_devices = match message.kind {
      MlsMessageKind::Commit => self.people_with_old_devices(conversation)?,
      _ => Vec::new(),
    };
    let mut users: Vec<UserId> = match self.backlog_members(conversation).await {
      Ok(members) => members,
      // The server dropped this user's membership already: the removal commit goes first and the
      // server's membership after it (e2ee.md §4.6), so this is likely that commit. Who is in the
      // group is all it needs to verify. Anything else is a server refusing a member: logged, and
      // `sync_mls` shows it if it refuses the queue too.
      Err(error) if error.is_not_found() || error.is_forbidden() => {
        if !self.has_own_pending_leave(conversation)? {
          tracing::warn!(conversation_id = %conversation, %error, "the server refused the member list; verifying against the group");
        }
        self.group_users(conversation)?
      },
      Err(error) => return Err(error.into()),
    };
    // Who the entry's signed change adds or removes, and who signed it: a commit read long after
    // (a device that slept) may add somebody who has left again since, whom today's member list
    // no longer names, and without their pinned key the commit is refused and the device falls
    // out of the group (issue #972). Only read here; processing verifies the change as always.
    for named in teamcraft_crypto::mls::users_named_in_change(message.payload.as_slice()) {
      let user = convert::user_from_crypto(named)?;
      if !users.contains(&user) {
        users.push(user);
      }
    }
    // A commit may add devices: check them against the newest device lists, read once per pass
    // over the queue.
    let named = users.clone();
    let directory = if message.kind == MlsMessageKind::Commit {
      self.backlog_trusted_directory(conversation, users).await?
    } else {
      self.pin_identities(users).await?
    };
    // The server's time of the entry, the same for every member: merge decisions don't depend on
    // the clock of the device that makes them (a skewed clock would split the group).
    let at_ms = message.id.snowflake().unix_millis();
    // Who is a guest in the commit's conversation (#1926): in a meeting chat everybody the signed
    // roster doesn't vouch for, also where the server calls them a member. Judged over the group's
    // own users too: a guest the server leaves out of its member list is in the tree all the same,
    // and may be the committer.
    let mut judged = named;
    if self.has_group(conversation)? {
      for user in self.group_users(conversation)? {
        if !judged.contains(&user) {
          judged.push(user);
        }
      }
    }
    let directory = directory.with_guests(self.guests_in(conversation, judged, at_ms)?);
    if message.kind == MlsMessageKind::Commit
      && let Some(pending) = self.group_or_error(conversation)?.pending_commit()
    {
      if is_own && pending.is_commit(message.payload.as_slice()) {
        // This device's commit, whose answer was lost: the server took it. The hint sent with it
        // names the roles change's version, if it made one (read before the merge forgets it).
        let maybe_hinted = records::get_json::<PostMlsCommitRequest>(
          &self.store,
          Table::AppliedChanges,
          &pending_post_key(conversation),
        )?
        .and_then(|request| request.maybe_strict)
        .map(|hint| hint.version);
        let update = self.merge_own_commit(conversation, message)?;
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
        self.note_known_strict_roles(conversation, maybe_hinted)?;
        self
          .note_old_devices_gone(conversation, &with_old_devices)
          .await?;
        return Ok(MlsProgress::Done);
      }
      // Another commit won the epoch.
      self.discard_pending_commit(conversation)?;
    }
    if message.kind == MlsMessageKind::Commit {
      self.refresh_channel_roles_for_commit(conversation).await;
      if let Some(signer) = teamcraft_crypto::mls::users_named_in_change(message.payload.as_slice()).last() {
        let signer = convert::user_from_crypto(*signer)?;
        self
          .refresh_meeting_admitters_for_commit(conversation, signer)
          .await;
      }
    }
    let group = self.group_or_error(conversation)?;
    let is_strict_commit =
      strict_channels::ENABLED && group.is_strict() && message.kind == MlsMessageKind::Commit;
    let reads_roster = is_strict_commit
      && group.strict_roles()?.is_some_and(|roles| {
        teamcraft_crypto::mls::strict_commit_reads_roster(message.payload.as_slice(), &roles)
      });
    // In the group of a shared calendar only a workspace owner or admin removes somebody else's
    // devices besides its owner (docs/calendar.md §5.4): whether the signer is one, the roster says.
    let is_outside_removal = message.kind == MlsMessageKind::Commit
      && group.calendar_share()?.is_some_and(|held| {
        let users = teamcraft_crypto::mls::users_named_in_change(message.payload.as_slice());
        matches!(users.as_slice(), [target, signer] if signer != target && *signer != held.owner.user_id)
      });
    // A team calendar's protection change is judged on the roster and the policy version it
    // names (crypto review 2, point 3): read them first, as for strict channels.
    let is_protection_commit = message.kind == MlsMessageKind::Commit
      && teamcraft_crypto::mls::calendar_protection_change_of(message.payload.as_slice()).is_some();
    if reads_roster || is_protection_commit || is_outside_removal {
      // A change a workspace signer may have made in a strict channel: judged on the newest
      // roster, read first (e2ee.md §4.6.2, "Workspace signers"). First, not on a retry:
      // processing spends the epoch's handshake secret, so the commit can't be judged twice. A
      // failed read holds the entry: the cursor stays and nothing was spent.
      // Boxed: this rare read would otherwise add its size to every entry's future.
      Box::pin(self.sync_workspace()).await?;
    }
    let authority = self.group_authority(conversation, at_ms)?;
    let group = self
      .groups
      .get_mut(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?;
    let before = group.members()?;
    let result = group.process_message(&self.provider, message.payload.as_slice(), &directory, &authority);
    if let Err(error) = &result
      && ((is_strict_commit && error.is_strict_retry()) || error.is_calendar_retry())
    {
      // No roster judges the signer, the newest read included (withheld or stale): this device
      // can't follow, and is brought back like one that fell out (§4.6.2, "Epoch conflicts and
      // convergence"). The commit was decrypted, so it can't be judged again on this group: the
      // cursor goes past it and the device asks to be added back now, as nothing later in the
      // queue may show it behind.
      tracing::warn!(conversation_id = %conversation, mls_message_id = %message.id, %error, "no roster or policy to judge the commit by; asking to be added back");
      self.persist_group_at(conversation, message)?;
      let query = ListMlsMessagesQuery {
        maybe_after: None,
        maybe_limit: Some(1),
      };
      let current_epoch = self
        .api
        .list_mls_messages(conversation, &query)
        .await?
        .current_epoch;
      Box::pin(self.request_rejoin(conversation, current_epoch)).await?;
      return Ok(MlsProgress::Done);
    }
    if result.is_ok() {
      self.remember_member_keys(conversation, &directory, at_ms)?;
    }
    // The version of a strict roles change the commit made: what an "off" is noted with.
    let maybe_strict_version = match &result {
      Ok(GroupEvent::MembershipChanged(update)) => update
        .maybe_strict_roles_change
        .as_ref()
        .map(|signed| signed.change().version),
      _ => None,
    };
    match result {
      Ok(GroupEvent::ContentKeys { sender, bundle }) => {
        self.apply_bundle(conversation, bundle, epoch, sender)?;
      },
      Ok(GroupEvent::SealedContentKeys { sender, sealed }) => {
        if sealed.recipient() != self.own_member() {
          self.note_sealed_keys_sent(conversation, sender, sealed.recipient())?;
        } else {
          match sealed.open(&self.account.device) {
            // Keys of epochs this device missed; none of them becomes current (e2ee.md §4.6).
            Ok(bundle) => {
              let ring = self.account.key_bag.ring_mut(convert::conversation(conversation));
              let clashing = add_sealed_keys(ring, &bundle);
              if clashing > 0 {
                // A member sent other key material under a known ID: never replaces a key, and
                // doesn't hold up the queue.
                tracing::warn!(conversation_id = %conversation, mls_message_id = %message.id, clashing, "skipped sealed content keys that clash with known ones");
              }
              self.persist_keys()?;
              self.retry_undecrypted(conversation)?;
            },
            Err(error) => {
              tracing::warn!(conversation_id = %conversation, mls_message_id = %message.id, %error, "rejected content keys sealed to this device");
            },
          }
        }
      },
      Ok(GroupEvent::MembershipChanged(update)) => {
        if update.is_self_removed {
          self.drop_group(conversation)?;
          if update.maybe_rejoined == Some(self.own_member()) {
            // A member replaced this device's leaf; its welcome brings the new group.
            records::put_json(
              &self.store,
              Table::AppliedChanges,
              &rejoin_key(conversation),
              &RejoinRecord {
                requested_at_ms: self.now_ms(),
                attempts: 0,
              },
            )?;
          }
          return Ok(MlsProgress::Done);
        }
        if let Some(device) = update.maybe_rejoined {
          // Somebody answered that device's request already.
          self.note_device_readded(conversation, device, at_ms)?;
        }
        if update.maybe_properties_change.is_some() {
          // A move or rename: the floor rises with it (e2ee.md §4.6.5).
          self.note_anchor_inside(conversation, &directory)?;
        }
        self.note_member_changes(conversation, &before, &update)?;
        self.note_space_member_changes(conversation, &update)?;
        self.note_calendar_protection_changes(&update)?;
        #[cfg(feature = "ui")]
        if self.is_calendar_share_group(conversation)? {
          // Who has access, or who is in the group, changed.
          self.note_calendar_list_stale()?;
        }
        // Never silent (admin.md §2.4): told from the commit just verified, not from a message.
        let after = self.group_or_error(conversation)?.members()?;
        self.note_admin_joins(
          conversation,
          &JoinCommit {
            id: message.id,
            before: &before,
            after: &after,
            maybe_signer: update.maybe_signer.map(convert::user_from_crypto).transpose()?,
          },
        )?;
        if let (Some(rejoined), Some(committer)) = (update.maybe_rejoined, update.maybe_committer) {
          self.follow_up_rejoin(conversation, rejoined, committer)?;
        }
        if update.maybe_change.is_none() && update.maybe_rejoined.is_none() {
          // Further devices of members (an external join, or a colleague's commit): their key
          // bag may lack the current key (#178). One member hands it over (e2ee.md §4.6).
          for added in &update.added {
            self.queue_current_key_share(conversation, *added)?;
          }
        }
        let is_from_join_add = matches!(
          update.maybe_change.as_ref().map(MembershipChange::action),
          Some(MembershipAction::AddUser {
            history: HistoryShare::FromJoin,
            ..
          })
        );
        self.note_removed_senders(conversation, &left_members(&update), at_ms)?;
        self.note_meeting_membership(conversation, &update)?;
        // A signed addition committed now is newer than this device's removal of the user: an
        // earlier one about them would make it stale (Freshness).
        if let Some(MembershipAction::AddUser { user_id, .. }) =
          update.maybe_change.as_ref().map(MembershipChange::action)
        {
          self.cancel_removal_on_add(conversation, convert::user_from_crypto(*user_id)?)?;
        }
        // A rejoin too: the device added back takes the new epoch's key.
        if !update.removed.is_empty() || is_from_join_add {
          self.rotate_to_epoch_key(conversation)?;
        }
        if !update.removed.is_empty() {
          self.note_group_leftovers(conversation)?;
          self
            .note_old_devices_gone(conversation, &with_old_devices)
            .await?;
        }
      },
      Err(error) if is_strict_commit => {
        // A strict channel refuses without coming back: a commit its rule refuses, or one this
        // device can't read at its own epoch, stops it here (e2ee.md §4.6.2, D4).
        self.persist_strict_stop_at(message, &error)?;
        return Ok(MlsProgress::Done);
      },
      Err(error) => {
        // A rejected commit (unauthorized, forged credential) or undecryptable entry is skipped
        // and reported; the group stays in its epoch (e2ee.md §4.6, admin.md §2.3).
        tracing::warn!(conversation_id = %conversation, mls_message_id = %message.id, %error, "rejected MLS message");
      },
    }
    if message.kind == MlsMessageKind::Commit {
      self.note_known_strict_roles(conversation, maybe_strict_version)?;
    }
    self.persist_group_at(conversation, message)?;
    Ok(MlsProgress::Done)
  }

  /// Founds the MLS group of a channel this device created, with a first content key, and with
  /// its signed anchor in the group context if there is one (e2ee.md §4.6.5).
  pub(super) fn found_group_anchored(
    &mut self,
    conversation: ConversationId,
    maybe_anchor: Option<&ChannelAnchor>,
  ) -> Result<(), CoreError> {
    self.found_group_from(conversation, None, maybe_anchor)
  }

  /// Founds a conversation's group with `maybe_key` as the first content key (without one, a new
  /// key is made unless the conversation has a current key already) and `maybe_anchor` in its
  /// context.
  fn found_group_from(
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
  pub(super) fn hold_founded_group(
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
  pub(super) async fn post_commit(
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
  pub(super) async fn resolve_pending_commit(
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
  async fn post_pending_again(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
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
  fn merge_own_commit(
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

  fn discard_pending_commit(&mut self, conversation: ConversationId) -> Result<(), CoreError> {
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
      &super::admin_joins::pending_signer_key(conversation),
    )?;
    Ok(())
  }

  pub(super) fn has_pending_commit(&mut self, conversation: ConversationId) -> Result<bool, CoreError> {
    Ok(
      self
        .group(conversation)?
        .is_some_and(|group| group.has_pending_commit()),
    )
  }

  /// The local consequences of this device's merged commit, which the server stored at `at_ms`.
  /// Returns the content keys the new member still needs.
  fn after_own_commit(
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

  /// Shares content keys after an addition now; offline, they are queued and sent later.
  async fn share_history_or_queue(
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
  pub(super) async fn send_history(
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
  pub(super) async fn send_import_history(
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
        .filter(|key| imported.contains(&super::key_history::key_hex(key.id())))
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
      let name = super::key_history::member_key(member)?;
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
  fn apply_bundle(
    &mut self,
    conversation: ConversationId,
    bundle: ContentKeyBundle,
    epoch: u64,
    sender: GroupMember,
  ) -> Result<(), CoreError> {
    let is_waiting = super::member_device::is_waiting_for_current_key(&self.store, conversation)?;
    // History from a plain bundle only as the new member of a member on an earlier version: from
    // the device whose commit made this device's welcome, in the epoch it joined, while it still
    // waits for its first current key. Anything else gets only the current key.
    let is_own_history = is_waiting
      && super::member_device::welcome_origin(&self.store, conversation)?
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
        super::member_device::end_current_key_wait(&self.store, conversation)?;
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
  async fn member_directory(&mut self, conversation: ConversationId) -> Result<PinnedDirectory, CoreError> {
    let members = self.api.list_members(conversation).await?;
    self
      .pin_identities(members.members.iter().map(|member| member.user.id))
      .await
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

  /// Notes whom a merged commit took out or let in again, for the invitees a meeting's host may
  /// add (#1726); in every conversation, so the server's kind for it can't suppress the note.
  fn note_meeting_membership(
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
  fn note_removed_senders(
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
  fn rotate_to_epoch_key(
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
    super::member_device::end_current_key_wait(&self.store, conversation)?;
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

  pub(crate) async fn join_from_welcome(&mut self, welcome: &MlsMessageResponse) -> Result<(), CoreError> {
    let _step = crate::timing::step("mls_join_welcome");
    let conversation = welcome.conversation_id;
    if self.is_welcome_outdated(conversation, welcome)? {
      return self.welcome_handled(welcome);
    }
    // A DM group of one this device founded and nobody joined (setup cut short, or opened on both
    // sides at once): a welcome may be of the group that was founded first. It replaces ours only
    // once it checks out (`join_welcome_group`); without this, it would be dropped as one for a
    // group this device already follows.
    let maybe_founded_for = match self.is_unfinished_dm_founding(conversation)? {
      true => self.dm_setup(conversation)?.map(|setup| setup.others),
      false => None,
    };
    if maybe_founded_for.is_none()
      && self.has_group(conversation)?
      && !self.has_requested_rejoin(conversation)?
    {
      // A welcome to a later epoch of a group this device follows: the queue decides first. A
      // commit that replaced this device's leaf comes before its welcome and drops the group.
      self.sync_mls(conversation).await?;
      if self.is_welcome_outdated(conversation, welcome)? {
        return self.welcome_handled(welcome);
      }
    }
    let is_rejoin = self.has_requested_rejoin(conversation)?;
    if maybe_founded_for.is_none() && self.has_group(conversation)? {
      if !is_rejoin {
        return self.welcome_handled(welcome);
      }
      // This device asked to be added back: the welcome replaces the group it can't follow. In a
      // strict channel its tree is kept first, to tell who is new or gone once it is back.
      self.keep_strict_last_tree(conversation)?;
      self.drop_group(conversation)?;
    }
    match self
      .join_welcome_group(conversation, welcome, maybe_founded_for.as_deref(), is_rejoin)
      .await?
    {
      WelcomeJoin::Joined(joined) => {
        let JoinedWelcome {
          group,
          directory,
          sender: welcome_sender,
          away_lines,
        } = *joined;
        // The joining epoch's key: the members switched to it if they shared history from the
        // join on; the committer's bundle says which key is current.
        let key = group.epoch_content_key(&self.provider)?;
        let key_id = key.id();
        let joined_epoch = group.epoch();
        // What this device had in an earlier membership doesn't count for this one.
        self.forget_key_history(conversation)?;
        super::member_device::end_current_key_wait(&self.store, conversation)?;
        if !is_rejoin {
          // The key bag's current key may be stale (#178): a member's bundle brings the current
          // one (the adder's history share, or the hand-over to a further device).
          let origin = super::member_device::WelcomeOrigin::new(welcome_sender, joined_epoch)?;
          self.wait_for_current_key(conversation, Some(origin))?;
        }
        self.note_key_epochs(conversation, &[key_id], joined_epoch)?;
        let ring = self.account.key_bag.ring_mut(convert::conversation(conversation));
        ring.insert(key)?;
        if is_rejoin {
          // The members switched to this epoch's key with the commit that added this device back;
          // only members of the epoch can derive it (security review A5).
          ring.set_current(key_id)?;
          self.note_current_at_join(conversation, key_id)?;
        }
        // The key, the joined group, the welcome cursor and the MLS cursor go to the store
        // together (issue #160): a crash never leaves a group whose welcome counts as unhandled.
        self.atomically(|client| {
          client.persist_keys()?;
          client.groups.insert(conversation, group);
          client.persist_group(conversation)?;
          client
            .store
            .delete(Table::AppliedChanges, &rejoin_key(conversation))?;
          client.store.delete(
            Table::AppliedChanges,
            &super::member_device::device_add_key(conversation),
          )?;
          client.forget_self_add(conversation)?;
          client.welcome_handled(welcome)?;
          client.remember_member_keys(conversation, &directory, welcome.id.snowflake().unix_millis())?;
          // Everything up to the welcome belongs to epochs before we joined; everything after it
          // is this group's, also what this device passed over without a group (its own requests,
          // entries it couldn't read), which may have moved the cursor past the keys sealed to it.
          client.set_cursor(conversation, welcome.id)
        })?;
        self.note_dm_welcome_joined(conversation)?;
        #[cfg(feature = "ui")]
        if self.is_group_of_listed_calendar(conversation)? {
          // The server lists a shared or a group calendar before this device is in its group: what
          // was read until now waits for access.
          self.note_calendar_list_stale()?;
        }
        self.note_changed_while_away(conversation, welcome.id, &away_lines)?;
        if let Ok(response) = self.api.conversation(conversation).await {
          self.store_conversation(
            &response,
            super::server_changes::Observed::FromServer { maybe_head: None },
          )?;
        }
        self.sync_mls(conversation).await
      },
      WelcomeJoin::Rejected(error) => {
        tracing::warn!(conversation_id = %conversation, %error, "rejected welcome");
        self.welcome_handled(welcome)
      },
      WelcomeJoin::KeyPackageSpent => {
        // Noted before the welcome counts as handled, so the request is made even if posting it
        // fails now (`join_missing_groups` asks again).
        records::put_json(
          &self.store,
          Table::AppliedChanges,
          &rejoin_key(conversation),
          &RejoinRecord {
            requested_at_ms: 0,
            attempts: 0,
          },
        )?;
        self.welcome_handled(welcome)?;
        self.request_rejoin(conversation, welcome.epoch).await
      },
    }
  }

  /// Verifies and joins the group a welcome brings, with the directory it was verified against.
  /// Identities are pinned for everybody the welcome's tree holds, not only whom the server lists:
  /// somebody removed after the welcome was made is still in its tree, their removal commit next in
  /// the queue, while the server dropped them already (its membership goes after the MLS removal,
  /// e2ee.md §4.6). Every leaf is verified against its user's pinned identity either way.
  /// `maybe_founded_for`: the DM's other participants, when this device holds a group of one it
  /// founded for it, which the welcome's group replaces only if it is that DM's group, made by one
  /// of its participants (e2ee.md §4.6). A welcome that doesn't check out leaves the group as is.
  async fn join_welcome_group(
    &mut self,
    conversation: ConversationId,
    welcome: &MlsMessageResponse,
    maybe_founded_for: Option<&[UserId]>,
    is_rejoin: bool,
  ) -> Result<WelcomeJoin, CoreError> {
    // Pinned before the welcome is opened, which takes this device's key package: a network error
    // here leaves the welcome for the next try. A conversation the server doesn't let this user
    // read (left, removed, or a misrouted welcome) has no group to join.
    let members = match self.api.list_members(conversation).await {
      Ok(members) => members,
      Err(error) if error.is_not_found() || error.is_forbidden() => {
        return Ok(WelcomeJoin::Rejected(MlsError::UnexpectedMessage(
          "welcome for a conversation this user isn't in",
        )));
      },
      Err(error) => return Err(error.into()),
    };
    let me = self.user_id();
    let is_meeting_chat = self.is_meeting_chat_setup(conversation)?;
    let is_listed = members.members.iter().any(|member| member.user.id == me);
    self
      .pin_identities(members.members.iter().map(|member| member.user.id))
      .await?;
    if let Some(others) = maybe_founded_for {
      // The newest device lists of everybody the DM's group may hold, before the welcome is
      // opened: a revoked device must not be the one that replaces this device's group.
      let me = self.user_id();
      let maybe_importer = crate::imported::importer(&self.store);
      self
        .trusted_directory(others.iter().copied().chain([me]).chain(maybe_importer))
        .await?;
    }
    let stage = match maybe_founded_for {
      Some(_) => ConversationGroup::stage_join_replacing,
      None => ConversationGroup::stage_join,
    };
    let staged = match stage(
      &self.provider,
      welcome.payload.as_slice(),
      convert::conversation(conversation),
    ) {
      Ok(staged) => staged,
      // The key package is gone (deleted after it expired or was replaced, e2ee.md §4.3.1): the
      // members' tree holds this device's leaf, so it asks to be added back, unless the user is no
      // longer in the conversation (a welcome replayed or misrouted after leaving): the members
      // wouldn't answer, and the server would refuse the request (issue #395).
      Err(MlsError::NoMatchingKeyPackage) if !is_listed => {
        tracing::info!(conversation_id = %conversation, "welcome for a spent key package of a conversation this user isn't in; dropped");
        return Ok(WelcomeJoin::Rejected(MlsError::NoMatchingKeyPackage));
      },
      Err(MlsError::NoMatchingKeyPackage) => {
        tracing::warn!(conversation_id = %conversation, "welcome for a key package this device no longer holds; asking to be added back");
        return Ok(WelcomeJoin::KeyPackageSpent);
      },
      Err(error) => return Ok(WelcomeJoin::Rejected(error)),
    };
    let mut users = Vec::new();
    for user in staged.claimed_users()? {
      users.push(convert::user_from_crypto(user)?);
    }
    // Pinned above already, except somebody removed meanwhile.
    let directory = match self.pin_identities(users).await {
      Ok(directory) => directory,
      // openmls takes the key package while it decrypts the welcome, before the tree can be read,
      // so the welcome can't be opened a second time: this device's leaf is in the members' tree
      // but it has no group. It asks to be added back like a device that fell out (e2ee.md §4.6).
      Err(error) if error.is_transient() => {
        tracing::warn!(conversation_id = %conversation, %error, "welcome opened but not joined; asking to be added back");
        return Ok(WelcomeJoin::KeyPackageSpent);
      },
      Err(error) => return Err(error),
    };
    // A meeting chat's group needn't match this device's list (an invitee without a device, a guest
    // somebody admitted, a list changed on another device): `is_founded_by_organizer` below decides.
    if let Some(others) = maybe_founded_for.filter(|_| !is_meeting_chat) {
      let me = self.own_member();
      let maybe_importer = crate::imported::importer(&self.store);
      let checked = staged
        .verify(&directory)
        .and_then(|verified| check_dm_welcome(&verified, me, others, maybe_importer));
      if let Err(error) = checked {
        return Ok(WelcomeJoin::Rejected(error));
      }
    }
    let welcome_sender = match staged.sender() {
      Ok(sender) => sender,
      Err(error) => return Ok(WelcomeJoin::Rejected(error)),
    };
    // Back into a channel the user's devices knew strict: only from an admin of those roles, or on
    // the user's word (e2ee.md §4.6.2, "Falling out in a strict channel").
    // Boxed: the check may read the roster, which would add its size to every join's future.
    let away_lines =
      match Box::pin(self.check_strict_welcome(conversation, &staged, &directory, is_rejoin)).await {
        Ok(StrictWelcome::Open(lines)) => lines,
        Ok(StrictWelcome::Refused(error)) => return Ok(WelcomeJoin::Rejected(error)),
        // Opened already: be added back once the network is there, as for a failed pin.
        Err(error) if error.is_transient() => return Ok(WelcomeJoin::KeyPackageSpent),
        Err(error) => return Err(error),
      };
    let group = match staged.complete(&self.provider, &directory) {
      Ok(group) => group,
      Err(error) => return Ok(WelcomeJoin::Rejected(error)),
    };
    // A welcome or add-back into a group without the pinned anchor, with another founding or
    // below the floor: the device stays out (e2ee.md §4.6.5, "Stripping and replacing").
    match Box::pin(self.admit_anchor_entering(conversation, &group)).await {
      Ok(Ok(())) => {},
      Ok(Err(refusal)) => {
        group.delete(&self.provider)?;
        tracing::warn!(conversation_id = %conversation, %refusal, "welcome refused against the channel's anchor");
        return Ok(WelcomeJoin::Rejected(MlsError::UnexpectedMessage(
          "welcome into a group the channel's anchor pin refuses",
        )));
      },
      // Opened already: be added back once the network is there, as for a failed pin.
      Err(error) if error.is_transient() => {
        group.delete(&self.provider)?;
        return Ok(WelcomeJoin::KeyPackageSpent);
      },
      Err(error) => {
        group.delete(&self.provider)?;
        return Err(error);
      },
    }
    match self
      .is_founded_by_organizer(conversation, &group, &directory, Some(welcome_sender))
      .await
    {
      Ok(true) => {},
      Ok(false) => {
        tracing::warn!(conversation_id = %conversation, "welcome into a meeting chat group its organizer didn't found; dropped");
        // Opening the welcome stored the group.
        group.delete(&self.provider)?;
        return Ok(WelcomeJoin::Rejected(MlsError::UnexpectedMessage(
          "the meeting chat's group was not founded by its organizer",
        )));
      },
      // The welcome is opened already: like a failed pin, be added back once the network is there.
      Err(error) if error.is_transient() => {
        group.delete(&self.provider)?;
        return Ok(WelcomeJoin::KeyPackageSpent);
      },
      Err(error) => {
        group.delete(&self.provider)?;
        return Err(error);
      },
    };
    if maybe_founded_for.is_some() {
      // Only now that the join went through: a failed one leaves the founded group as it was.
      tracing::info!(conversation_id = %conversation, "joined the DM group that was founded first");
      self.give_up_founded_group(conversation)?;
    }
    Ok(WelcomeJoin::Joined(Box::new(JoinedWelcome {
      group,
      directory,
      sender: welcome_sender,
      away_lines,
    })))
  }

  /// Whether this device's group is already at or past the welcome's epoch.
  fn is_welcome_outdated(
    &mut self,
    conversation: ConversationId,
    welcome: &MlsMessageResponse,
  ) -> Result<bool, CoreError> {
    Ok(
      self
        .group(conversation)?
        .is_some_and(|group| welcome.epoch <= group.epoch()),
    )
  }

  /// Moves the welcome cursor past `welcome` once it has been joined or definitely rejected. Only
  /// then: a welcome skipped after a network error would be lost, and with it the conversation.
  fn welcome_handled(&mut self, welcome: &MlsMessageResponse) -> Result<(), CoreError> {
    if self.is_welcome_cursor_held {
      // Handled out of order (a catch-up's focused conversation): the in-order pass meets it
      // again and finds it outdated.
      return Ok(());
    }
    self.sync.maybe_welcome_cursor = Some(
      self
        .sync
        .maybe_welcome_cursor
        .map_or(welcome.id, |cursor| cursor.max(welcome.id)),
    );
    self.persist_sync()
  }

  /// Claims key packages for the user's devices that aren't in the group yet.
  async fn claim_new_devices(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    directory: &PinnedDirectory,
  ) -> Result<(Vec<Vec<u8>>, Vec<teamcraft_proto::DeviceId>), CoreError> {
    let claimed = match self
      .api
      .claim_key_packages(user, &ClaimKeyPackagesRequest::new(conversation))
      .await
    {
      Ok(claimed) => claimed,
      Err(error) if error.error_code() == Some(&teamcraft_proto::ErrorCode::KeyPackageExhausted) => {
        return Ok((Vec::new(), Vec::new()));
      },
      Err(error) => return Err(error.into()),
    };
    let usable = self.usable_key_packages(conversation, user, claimed.packages, directory)?;
    match usable.maybe_first_error {
      // An app from before the channel anchor can't be in an anchored channel (e2ee.md §4.6.5):
      // the adder is told that person has to update, before anything is sent.
      Some(MlsError::MustUpdate(_)) if usable.key_packages.is_empty() => Err(CoreError::MustUpdate {
        user,
        name: self.display_name(user)?,
      }),
      // Not one device of the user can be added: say why instead of doing nothing.
      Some(error) if usable.key_packages.is_empty() => Err(error.into()),
      _ => Ok((usable.key_packages, usable.recipients)),
    }
  }

  /// The claimed packages of `user`'s devices that aren't in the group yet and pass the checks a
  /// commit makes. A bad package (expired, revoked device, not the device or user the server says)
  /// is left out and logged, so one broken device doesn't keep its user's other devices out.
  fn usable_key_packages(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    claimed: Vec<teamcraft_proto::ClaimedKeyPackage>,
    directory: &PinnedDirectory,
  ) -> Result<UsablePackages, CoreError> {
    let in_group = self.group_device_ids(conversation)?;
    let group = self
      .groups
      .get(&conversation)
      .ok_or(CoreError::NoGroup(conversation))?;
    let mut usable = UsablePackages::default();
    // The server claims for every device of the user, including ones already in the group (and
    // this device); those packages are wasted (crate README: server gaps).
    for package in claimed {
      if in_group.contains(&package.device_id) {
        continue;
      }
      let bytes = package.key_package.into_vec();
      match group.check_key_package(&self.provider, &bytes, directory) {
        Ok(member)
          if member.user_id == convert::user(user)
            && member.device_id == convert::device(package.device_id) =>
        {
          usable.recipients.push(package.device_id);
          usable.key_packages.push(bytes);
        },
        Ok(_) => {
          tracing::warn!(conversation_id = %conversation, device_id = %package.device_id, "skipped a key package of another device");
          usable
            .maybe_first_error
            .get_or_insert(MlsError::UnexpectedMessage("key package of another device"));
        },
        Err(error) => {
          tracing::warn!(conversation_id = %conversation, device_id = %package.device_id, %error, "skipped an invalid key package");
          usable.maybe_first_error.get_or_insert(error);
        },
      }
    }
    Ok(usable)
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
    if !super::admin_joins::is_told_in(maybe_response.as_ref()) || !self.workspace()?.is_admin(user) {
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
fn add_sealed_keys(
  ring: &mut teamcraft_crypto::content_key::ContentKeyRing,
  bundle: &ContentKeyBundle,
) -> usize {
  bundle
    .keys()
    .iter()
    .filter(|key| ring.insert(key.duplicate()).is_err())
    .count()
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

/// Whether a verified welcome is of the DM this device founded a group of one for: its tree holds
/// exactly this user and the DM's other participants (this device among them), and one of those
/// participants, or another device of this user, made it. The import account of the signed
/// workspace policy (`maybe_importer`) may also have made it and be in it: it founds the groups of
/// the DMs it imports (e2ee.md §4.10), adds the people without a device later, and leaves once
/// both people are in.
fn check_dm_welcome(
  verified: &VerifiedWelcome,
  me: GroupMember,
  others: &[UserId],
  maybe_importer: Option<UserId>,
) -> Result<(), MlsError> {
  let maybe_importer = maybe_importer
    .map(convert::user)
    .filter(|importer| *importer != me.user_id);
  let mut in_tree: BTreeSet<_> = verified.members.iter().map(|member| member.user_id).collect();
  let is_importers =
    maybe_importer.is_some_and(|importer| verified.sender.user_id == importer && in_tree.remove(&importer));
  let expected: BTreeSet<_> = others
    .iter()
    .map(|user| convert::user(*user))
    .chain([me.user_id])
    .collect();
  // The import account adds a participant without a device yet once they set one up, as this
  // device would have: such a participant isn't in its tree yet.
  let is_the_dms = if is_importers {
    in_tree.is_subset(&expected)
  } else {
    in_tree == expected
  };
  if !is_the_dms {
    return Err(MlsError::UnexpectedMessage(
      "the welcome's group isn't the DM's participants",
    ));
  }
  if !verified.members.contains(&me) {
    return Err(MlsError::UnexpectedMessage(
      "the welcome's group doesn't hold this device",
    ));
  }
  let sender = verified.sender;
  let is_participant = sender.user_id != me.user_id && expected.contains(&sender.user_id);
  let is_own_other_device = sender.user_id == me.user_id && sender.device_id != me.device_id;
  if !is_participant && !is_own_other_device && !is_importers {
    return Err(MlsError::UnexpectedMessage(
      "the welcome wasn't made by another participant",
    ));
  }
  Ok(())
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

/// Where this device notes a DM setup it hasn't finished.
fn meeting_removals_key(conversation: ConversationId) -> String {
  format!("{MEETING_REMOVALS_PREFIX}{conversation}")
}

pub(super) fn group_info_published_key(conversation: ConversationId) -> String {
  format!("{GROUP_INFO_PUBLISHED_PREFIX}{conversation}")
}

fn dm_setup_key(conversation: ConversationId) -> String {
  format!("{DM_SETUP_PREFIX}{conversation}")
}

/// Where this device notes that it asked to be added back to a group.
pub(crate) fn rejoin_key(conversation: ConversationId) -> String {
  format!("rejoin/{conversation}")
}

/// Where a member notes when another device was last added back to the conversation's group.
fn readded_key(conversation: ConversationId, device: DeviceId) -> String {
  format!("{READDED_PREFIX}{conversation}/{device}")
}

/// What a pass over one conversation's MLS queue read once for all its entries: the member list
/// the server gives now, and whose device lists were read during the pass.
#[derive(Debug)]
pub(crate) struct BacklogReads {
  conversation: ConversationId,
  maybe_members: Option<Vec<UserId>>,
  device_lists_read: std::collections::HashSet<UserId>,
}

impl BacklogReads {
  fn new(conversation: ConversationId) -> Self {
    Self {
      conversation,
      maybe_members: None,
      device_lists_read: std::collections::HashSet::new(),
    }
  }
}

/// The server names the conversation it answers a DM request with: only a DM or group DM is taken,
/// so it can't turn "write to these people" into a post in a channel.
fn check_direct(conversation: &teamcraft_proto::ConversationResponse) -> Result<(), CoreError> {
  match conversation.kind {
    ConversationKind::Dm | ConversationKind::Group => Ok(()),
    _ => Err(CoreError::NotADirectConversation(conversation.id)),
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::Snowflake;

  use super::*;

  const ME: i64 = 10;
  const BOB: i64 = 20;
  const CAROL: i64 = 30;
  const IMPORTER: i64 = 40;
  const MY_PHONE: i64 = 1;
  const MY_LAPTOP: i64 = 2;
  const BOB_PHONE: i64 = 3;
  const CAROL_PHONE: i64 = 4;
  const IMPORTER_DEVICE: i64 = 5;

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

  mod dm_welcome {
    use super::*;

    #[test]
    fn the_other_participants_welcome_checks_out() {
      let welcome = welcome_of(
        &[member(ME, MY_PHONE), member(BOB, BOB_PHONE)],
        member(BOB, BOB_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_ok());
    }

    #[test]
    fn another_device_of_the_user_may_have_made_it() {
      let welcome = welcome_of(
        &[
          member(ME, MY_PHONE),
          member(ME, MY_LAPTOP),
          member(BOB, BOB_PHONE),
        ],
        member(ME, MY_LAPTOP),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_ok());
    }

    #[test]
    fn a_tree_with_someone_else_is_refused() {
      let welcome = welcome_of(
        &[
          member(ME, MY_PHONE),
          member(BOB, BOB_PHONE),
          member(CAROL, CAROL_PHONE),
        ],
        member(BOB, BOB_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_err());
    }

    #[test]
    fn a_tree_without_a_participant_is_refused() {
      let welcome = welcome_of(
        &[member(ME, MY_PHONE), member(CAROL, CAROL_PHONE)],
        member(CAROL, CAROL_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_err());
      let group_dm = welcome_of(
        &[member(ME, MY_PHONE), member(BOB, BOB_PHONE)],
        member(BOB, BOB_PHONE),
      );
      assert!(check_dm_welcome(&group_dm, member(ME, MY_PHONE), &[user(BOB), user(CAROL)], None).is_err());
    }

    #[test]
    fn a_tree_without_this_device_is_refused() {
      let welcome = welcome_of(
        &[member(ME, MY_LAPTOP), member(BOB, BOB_PHONE)],
        member(BOB, BOB_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_err());
    }

    #[test]
    fn the_import_account_of_the_policy_may_have_made_it() {
      let welcome = welcome_of(
        &[
          member(ME, MY_PHONE),
          member(BOB, BOB_PHONE),
          member(IMPORTER, IMPORTER_DEVICE),
        ],
        member(IMPORTER, IMPORTER_DEVICE),
      );
      let me = member(ME, MY_PHONE);
      assert!(check_dm_welcome(&welcome, me, &[user(BOB)], Some(user(IMPORTER))).is_ok());
      // Anybody else is somebody the DM isn't for.
      assert!(check_dm_welcome(&welcome, me, &[user(BOB)], None).is_err());
      assert!(check_dm_welcome(&welcome, me, &[user(BOB)], Some(user(CAROL))).is_err());
      // Bob has no device yet: the import account adds him later.
      let without_bob = welcome_of(
        &[member(ME, MY_PHONE), member(IMPORTER, IMPORTER_DEVICE)],
        member(IMPORTER, IMPORTER_DEVICE),
      );
      assert!(check_dm_welcome(&without_bob, me, &[user(BOB)], Some(user(IMPORTER))).is_ok());
      // Nobody else comes in with it, and only a welcome the import account made may lack him.
      let with_carol = welcome_of(
        &[
          member(ME, MY_PHONE),
          member(CAROL, CAROL_PHONE),
          member(IMPORTER, IMPORTER_DEVICE),
        ],
        member(IMPORTER, IMPORTER_DEVICE),
      );
      assert!(check_dm_welcome(&with_carol, me, &[user(BOB)], Some(user(IMPORTER))).is_err());
      let bobs_without_bob = welcome_of(
        &[member(ME, MY_PHONE), member(IMPORTER, IMPORTER_DEVICE)],
        member(ME, MY_LAPTOP),
      );
      assert!(check_dm_welcome(&bobs_without_bob, me, &[user(BOB)], Some(user(IMPORTER))).is_err());
    }

    #[test]
    fn a_welcome_this_device_made_itself_is_refused() {
      let welcome = welcome_of(
        &[member(ME, MY_PHONE), member(BOB, BOB_PHONE)],
        member(ME, MY_PHONE),
      );
      assert!(check_dm_welcome(&welcome, member(ME, MY_PHONE), &[user(BOB)], None).is_err());
    }
  }

  fn welcome_of(members: &[GroupMember], sender: GroupMember) -> VerifiedWelcome {
    VerifiedWelcome {
      members: members.to_vec(),
      sender,
    }
  }

  fn member(user_id: i64, device_id: i64) -> GroupMember {
    GroupMember {
      user_id: convert::user(user(user_id)),
      device_id: convert::device(DeviceId::from_snowflake(Snowflake::new(device_id).unwrap())),
    }
  }

  fn user(id: i64) -> UserId {
    UserId::from_snowflake(Snowflake::new(id).unwrap())
  }
}
