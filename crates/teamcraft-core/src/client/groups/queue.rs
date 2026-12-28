//! The MLS queue: welcomes, commits and proposals in order.

use super::history_keys::add_sealed_keys;
use super::rejoin::{RejoinRecord, rejoin_key};
use super::{ADMIN_CHANGE_MAGIC, REJOIN_REQUEST_MAGIC, left_members};
use crate::api::ApiError;
use crate::api::ServerApi;
use crate::client::Client;
use crate::client::admin_joins::JoinCommit;
use crate::client::pending_post_key;
use crate::client::strict_channels;
use crate::client::workspace::PendingChange;
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::LocalStore;
use crate::store::Table;
use crate::trust::PinnedDirectory;
use teamcraft_crypto::membership::HistoryShare;
use teamcraft_crypto::membership::MembershipAction;
use teamcraft_crypto::membership::MembershipChange;
use teamcraft_crypto::mls::GroupEvent;
use teamcraft_proto::Base64Bytes;
use teamcraft_proto::ConversationId;
use teamcraft_proto::Id;
use teamcraft_proto::ListMlsMessagesQuery;
use teamcraft_proto::ListMlsMessagesResponse;
use teamcraft_proto::MlsMessageKind;
use teamcraft_proto::MlsMessageResponse;
use teamcraft_proto::PostMlsCommitRequest;
use teamcraft_proto::UserId;

/// Rounds of "catch up, send the lost commit again" before [`Client::sync_mls`] leaves a commit
/// pending for the next sync.
const PENDING_COMMIT_ROUNDS: u32 = 3;

/// Where the queue left this device after one pass of [`Client::sync_mls`].
struct CatchUp {
  /// An entry from a later epoch came with every earlier one handled: this device missed or
  /// refused a commit the others merged.
  is_behind: bool,
  current_epoch: u64,
}

/// What processing one MLS queue entry led to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MlsProgress {
  Done,
  /// The entry is from a later epoch than ours: fetch the backlog first.
  NeedsBacklog,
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

impl<A: ServerApi, S: LocalStore> Client<A, S> {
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
        .strip_prefix(crate::client::member_device::DEVICE_ADD_REQUEST_MAGIC)
        && message.sender_device_id != self.account.device_id
      {
        self
          .note_device_add_request(conversation, message.sender_device_id, user)
          .await?;
      }
      if message.payload.as_slice() == crate::client::key_reask::CURRENT_KEY_REQUEST_MAGIC {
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
}
