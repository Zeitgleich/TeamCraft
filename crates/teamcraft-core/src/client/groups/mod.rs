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

mod authority;

mod rejoin;

use self::dm_setup::{DmSetupRecord, dm_setup_key};
pub(crate) use self::rejoin::rejoin_key;
use std::collections::BTreeSet;

use teamcraft_crypto::membership::{MembershipAction, SignedMembershipChange};
use teamcraft_crypto::mls::{GroupMember, MembershipUpdate};
use teamcraft_proto::channel_name::checked_channel_name;
use teamcraft_proto::{
  ConversationId, ConversationKind, CreateChannelRequest, CreateDmRequest, CreateGroupDmRequest,
  IdempotencyKey, MlsMessageId, MlsMessageResponse, SpaceId, UserId,
};

use super::Client;
use crate::api::{ApiError, ServerApi};
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};
use crate::trust::PinnedDirectory;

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

  pub(crate) fn own_member(&self) -> GroupMember {
    GroupMember {
      user_id: convert::user(self.account.user_id),
      device_id: convert::device(self.account.device_id),
    }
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

/// The server names the conversation it answers a DM request with: only a DM or group DM is taken,
/// so it can't turn "write to these people" into a post in a channel.
fn check_direct(conversation: &teamcraft_proto::ConversationResponse) -> Result<(), CoreError> {
  match conversation.kind {
    ConversationKind::Dm | ConversationKind::Group => Ok(()),
    _ => Err(CoreError::NotADirectConversation(conversation.id)),
  }
}
