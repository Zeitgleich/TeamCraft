//! Direct messages: setting one up, retrying and giving up.

use super::ChangeSource;
use super::meeting_chat::MEETING_REMOVALS_PREFIX;
use super::rejoin::rejoin_key;
use crate::api::ServerApi;
use crate::client::Client;
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::LocalStore;
use crate::store::Table;
use rand_core::OsRng;
use teamcraft_crypto::channel_anchor::ChannelAnchor;
use teamcraft_crypto::content_key::ContentKey;
use teamcraft_crypto::content_key::ContentKeyId;
use teamcraft_crypto::membership::HistoryShare;
use teamcraft_crypto::membership::MembershipAction;
use teamcraft_proto::ConversationId;
use teamcraft_proto::ConversationKind;
use teamcraft_proto::ListMlsMessagesQuery;
use teamcraft_proto::UserId;

/// Key prefix of [`DmSetupRecord`]s in the sync state.
const DM_SETUP_PREFIX: &str = "dm-setup/";

/// A DM or group DM this device created whose MLS group doesn't hold everybody yet: kept until
/// it does, so a setup cut short is finished later (issue #228).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct DmSetupRecord {
  /// Who the user opened it with (from the user's own request, not the server's member list).
  pub(super) others: Vec<UserId>,
  pub(super) tried_at_ms: i64,
  /// Attempts so far: each doubles the wait before the next, up to `rejoin_retry_max`.
  pub(super) attempts: u32,
  /// The content key this device made when it founded the group, while it may still lose the
  /// founding race; it stops being current if it does.
  #[serde(default)]
  pub(super) maybe_founding_key_id: Option<[u8; 16]>,
  /// Everybody else is in the group except people without a device, whose first device makes
  /// their [`PendingChange::AddUser`] due: nothing to repair until then. The record stays, so a
  /// founding race with that person's first device is still settled as above.
  #[serde(default)]
  pub(super) is_waiting_for_device: bool,
  /// Waiting for a welcome (another founding won, or someone else founded): until when that is
  /// shown as "setting up encryption", and as failed afterwards, with a retry (#278).
  #[serde(default)]
  pub(super) maybe_welcome_deadline_ms: Option<i64>,
  /// Noted by `set_up_meeting_chat`: the repair checks that the conversation still is a meeting
  /// chat before it founds anything, so a record for another kind of conversation never founds a
  /// group there.
  #[serde(default)]
  pub(super) is_meeting_chat: bool,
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

pub(super) fn dm_setup_key(conversation: ConversationId) -> String {
  format!("{DM_SETUP_PREFIX}{conversation}")
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Takes the next step of this device's setup of the conversation's group, if it set one up.
  /// `Ok(false)` without a setup.
  pub(in crate::client) async fn continue_participants_setup(
    &mut self,
    id: ConversationId,
  ) -> Result<bool, CoreError> {
    let Some(setup) = self.dm_setup(id)? else {
      return Ok(false);
    };
    self.finish_dm_setup(id, &setup.others).await?;
    Ok(true)
  }

  /// Notes (or renews) the setup record of a DM, group DM or meeting chat with `others` and takes
  /// the first step of [`Self::finish_dm_setup`]: founds the group when nobody has one, joins
  /// one somebody else founded, and adds whoever of `others` is missing.
  pub(in crate::client) async fn start_participants_setup(
    &mut self,
    id: ConversationId,
    others: &[UserId],
  ) -> Result<bool, CoreError> {
    self.note_participants_setup(id, others, false)?;
    self.finish_dm_setup(id, others).await
  }

  /// Notes (or renews) the setup record of a DM, group DM or meeting chat with `others`.
  pub(super) fn note_participants_setup(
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
  pub(in crate::client) async fn finish_dm_setup(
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
  pub(super) fn note_dm_welcome_joined(&mut self, id: ConversationId) -> Result<(), CoreError> {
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
  pub(super) fn found_dm_group_anchored(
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
  pub(super) fn complete_dm_setup(
    &mut self,
    id: ConversationId,
    others: &[UserId],
  ) -> Result<bool, CoreError> {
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
    let waiting = crate::client::pending_user_additions(&self.store, id)?;
    let is_waiting_for_device = missing
      .iter()
      .all(|user| waiting.contains(&(*user, crate::client::UserAddWait::NoDevice)));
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
  pub(in crate::client) fn resume_dm_setup(
    &mut self,
    id: ConversationId,
  ) -> Result<Option<Vec<UserId>>, CoreError> {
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
  pub(in crate::client) fn forget_waiting_dm_setup(&mut self, id: ConversationId) -> Result<(), CoreError> {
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
  pub(super) fn give_up_founded_group(&mut self, id: ConversationId) -> Result<(), CoreError> {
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
  pub(super) fn is_unfinished_meeting_founding(&mut self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(self.is_unfinished_dm_founding(id)? && self.is_meeting_chat_setup(id)?)
  }

  pub(super) fn is_meeting_chat_setup(&self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(self.dm_setup(id)?.is_some_and(|setup| setup.is_meeting_chat))
  }

  /// Whether this device opened the DM and keeps its setup record.
  pub(crate) fn has_dm_setup(&self, id: ConversationId) -> Result<bool, CoreError> {
    Ok(self.dm_setup(id)?.is_some())
  }

  pub(super) fn dm_setup(&self, id: ConversationId) -> Result<Option<DmSetupRecord>, CoreError> {
    records::get_json(&self.store, Table::SyncState, &dm_setup_key(id))
  }
}
