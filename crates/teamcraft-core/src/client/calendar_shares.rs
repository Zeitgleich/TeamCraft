//! Sharing a personal calendar with people (docs/calendar.md §5.4, e2ee.md §4.15); offering it to
//! everyone in the team is `calendar_team_shares`.
//!
//! - **Who has access** is the owner's signed list in the context of the calendar's group. This
//!   module reads it ([`Client::read_sharing`]) and, on the owner's devices, writes it. The
//!   server's copy is never read as a right, nor as somebody to give access to.
//! - **What the owner decided** is kept in this device's store until the group says so
//!   ([`ShareWork`]): a crash, a lost answer or being offline in between is finished by
//!   [`Client::settle_calendar_shares`].
//! - **Sealing again.** After the first share, and after somebody lost the right to edit, an owner's
//!   device seals and signs what the group's members couldn't verify otherwise. What is left to do
//!   shows in the stored objects, so any of the owner's devices goes on where one stopped.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use teamcraft_client_api::calendar::view::{
  CalendarSharingView, SharedEntries, SharedPersonState, SharedPersonView,
};
use teamcraft_crypto::calendar::{
  FormerEditor, HistorySeal, ShareAccess, ShareAccessList, ShareLevel, ShareProgress, ShareTarget,
};
use teamcraft_crypto::identity::IdentityPublicKey;
use teamcraft_crypto::membership::{HistoryShare, IdentityDirectory as _, MembershipAction};
use teamcraft_crypto::mls::{CalendarShareState, ConversationGroup};
use teamcraft_proto::{
  CalendarDetails, CalendarEventId, CalendarId, CalendarShare, CalendarShareLevel, ConversationId,
  ConversationKind, SetCalendarShareRequest, UpdateCalendarRequest, UserId,
};

use super::Client;
use super::calendar_team_shares::team_share_view;
use super::calendar_writes::{Reseal, retry_delay_ms};
use super::groups::ChangeSource;
use super::member_device::GroupInfoOutcome;
use super::pending_add::is_worth_retrying;
use super::workspace::PendingChange;
use crate::account_data::AccountData;
use crate::api::ServerApi;
use crate::calendar_store::{
  self, CalendarSharing, FormerCalendarEditor, SharingRight, SharingState, StoredCalendar, StoredObject,
};
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// What the owner decided and the group doesn't say yet, per calendar, in [`Table::SyncState`].
const WORK_PREFIX: &str = "calendar-share-work/";
/// Objects sealed again per round: the rounds between give everything else its turn.
const RESEAL_BATCH: usize = 50;

/// After this many tries in a row that got no further, the owner is told that entries wait.
const SHOWN_WAITING_AFTER: u32 = 2;

/// How far a change of a calendar's sharing got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareChange {
  /// The group says so.
  Done,
  /// Decided, and finished by this device once it can (offline, or not in the group yet).
  Pending,
}

/// The owner's decision about one person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum ShareIntent {
  Grant { level: CalendarShareLevel },
  Withdraw,
}

/// One calendar's open decisions, and when the next try is due.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct ShareWork {
  #[serde(default)]
  pub(super) people: BTreeMap<UserId, ShareIntent>,
  #[serde(default)]
  attempts: u32,
  #[serde(default)]
  next_attempt_ms: i64,
}

/// What a round left of the work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Round {
  Done,
  /// More of the same: goes on with the next round.
  More,
  /// Something else has to happen first (a device, a key): tried again after a pause.
  Waiting,
}

/// How somebody comes to have access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AccessThrough {
  /// The owner named them.
  Owner,
  /// They added a calendar offered to everyone in the team.
  Team,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Shares one of the user's own calendars with a member of the team, or changes their level. Not
  /// queued while offline: it happens now or fails visibly. Somebody signed out everywhere gets the
  /// keys from this user's devices once they have a device again.
  pub async fn share_calendar(
    &mut self,
    calendar: CalendarId,
    user: UserId,
    level: CalendarShareLevel,
  ) -> Result<ShareChange, CoreError> {
    self.check_not_own(user)?;
    self.check_shareable(calendar, &level)?;
    Box::pin(self.sync_workspace()).await?;
    // Before a group is founded for nobody: a calendar once shared never goes back.
    self.share_identity(user).await?;
    if !self.workspace()?.vouches_for_member(user) {
      return Err(CoreError::InvalidRequest(
        "calendars are shared with members of the team only".into(),
      ));
    }
    // Named by the owner from here on, whatever becomes of an offer to the team they came through.
    let was_joiner = self.note_team_joiner(calendar, user, false)?;
    self.note_share_intent(calendar, user, Some(ShareIntent::Grant { level }))?;
    match Box::pin(self.settle_people(calendar)).await {
      Ok(Round::Waiting) => Ok(ShareChange::Pending),
      Ok(Round::Done | Round::More) => Ok(ShareChange::Done),
      Err(error) => {
        let outcome = self.undo_grant(calendar, user, error).await;
        if was_joiner && outcome.is_err() {
          self.note_team_joiner(calendar, user, true)?;
        }
        outcome
      },
    }
  }

  /// Whether one of the user's own calendars can be shared at `level`.
  pub(super) fn check_shareable(
    &mut self,
    calendar: CalendarId,
    level: &CalendarShareLevel,
  ) -> Result<(), CoreError> {
    let stored = self.own_personal_calendar(calendar)?;
    if share_level(level).is_none() {
      return Err(CoreError::InvalidRequest("an unknown share level".into()));
    }
    // Shared or readable for calendar apps, not both; by the user's own record, not the server's.
    if self.verified_protection(&stored)?.0 {
      return Err(CoreError::InvalidRequest(
        "a calendar the server can read isn't shared".into(),
      ));
    }
    Ok(())
  }

  /// A grant that failed on the way. If the owner's list has it already, only letting the person in
  /// is left, which this device goes on with; else nothing of it stays.
  async fn undo_grant(
    &mut self,
    calendar: CalendarId,
    user: UserId,
    error: CoreError,
  ) -> Result<ShareChange, CoreError> {
    self.note_share_intent(calendar, user, None)?;
    let has_access = self
      .refresh_sharing(calendar)
      .await
      .ok()
      .flatten()
      .is_some_and(|state| state.shares.iter().any(|share| share.user_id == user));
    if has_access && is_worth_retrying(&error) {
      return Ok(ShareChange::Pending);
    }
    if !has_access && let Err(failure) = self.api.remove_calendar_share(calendar, user).await {
      // The server's copy gives nobody a key, and the owner's next change of it says so again.
      tracing::debug!(calendar_id = %calendar, %failure, "the server keeps a share the owner's list doesn't have");
    }
    Err(error)
  }

  /// Takes somebody's access to one of the user's own calendars away. Kept and finished later when
  /// the server can't be reached now.
  pub async fn withdraw_calendar_share(
    &mut self,
    calendar: CalendarId,
    user: UserId,
  ) -> Result<ShareChange, CoreError> {
    self.check_not_own(user)?;
    if !self.own_personal_calendar(calendar)?.is_shared_personal() {
      return Err(CoreError::InvalidRequest("the calendar isn't shared".into()));
    }
    self.note_share_intent(calendar, user, Some(ShareIntent::Withdraw))?;
    match Box::pin(self.settle_people(calendar)).await {
      Ok(Round::Waiting) => Ok(ShareChange::Pending),
      Ok(_) => Ok(ShareChange::Done),
      Err(error) if is_worth_retrying(&error) => {
        tracing::debug!(calendar_id = %calendar, %error, "a withdrawal waits for the server");
        Ok(ShareChange::Pending)
      },
      Err(error) => Err(error),
    }
  }

  /// Whose access the user withdrew without the group saying so yet, for the screens.
  pub fn pending_withdrawals(&self, calendar: CalendarId) -> Result<Vec<UserId>, CoreError> {
    Ok(
      self
        .share_work(calendar)?
        .people
        .into_iter()
        .filter(|(_, intent)| *intent == ShareIntent::Withdraw)
        .map(|(user, _)| user)
        .collect(),
    )
  }

  /// Gives up a calendar somebody shares with the user: signed, so the grant ends in the group too,
  /// which any member's device commits.
  pub async fn leave_shared_calendar(&mut self, calendar: CalendarId) -> Result<(), CoreError> {
    let stored = self.known_calendar(calendar)?;
    if !stored.is_shared_with_me() {
      return Err(CoreError::InvalidRequest(
        "the calendar isn't shared with this user".into(),
      ));
    }
    let me = self.account.user_id;
    let maybe_group = stored.sealing_group();
    if let Some(group) = maybe_group
      && self.has_group(group)?
    {
      let action = MembershipAction::RemoveUser {
        user_id: convert::user(me),
      };
      self.post_admin_change(group, action).await?;
    }
    self.api.remove_calendar_share(calendar, me).await?;
    if let Some(group) = maybe_group {
      self.forget_conversation(group)?;
    }
    calendar_store::forget_calendar(&self.store, calendar)?;
    calendar_store::note_changed(&self.store)
  }

  /// Goes on with what the sharing of the user's own calendars still needs: decisions about people
  /// that didn't get through, access of people who left the team, people without a device in the
  /// group, and sealing entries again. Reads the local store only while nothing is due. Returns
  /// whether anything changed.
  pub async fn settle_calendar_shares(&mut self) -> Result<bool, CoreError> {
    let now = self.now_ms();
    let mut is_changed = false;
    for calendar in calendar_store::calendars(&self.store)? {
      let id = calendar.server.id;
      if self.share_work(id)?.next_attempt_ms > now || !self.has_share_work(&calendar)? {
        continue;
      }
      let round = Box::pin(self.settle_share(id)).await;
      let mut work = self.share_work(id)?;
      match &round {
        Ok(Round::Done | Round::More) => {
          is_changed = true;
          work.attempts = 0;
          work.next_attempt_ms = 0;
        },
        Ok(Round::Waiting) | Err(_) => {
          work.attempts = work.attempts.saturating_add(1);
          // The dialog stops saying it is being worked on ([`calendar_sharing_view`]).
          is_changed |= work.attempts == SHOWN_WAITING_AFTER;
          work.next_attempt_ms = now.saturating_add(retry_delay_ms(work.attempts));
        },
      }
      self.put_share_work(id, &work)?;
      if let Err(error) = round {
        if error.is_transient() {
          return Err(error);
        }
        tracing::warn!(calendar_id = %id, %error, "the sharing of a calendar isn't settled yet");
      }
    }
    if is_changed {
      calendar_store::note_changed(&self.store)?;
    }
    Ok(is_changed)
  }

  /// A personal calendar's group and what its owner signed there, as of now; `None` for a calendar
  /// that isn't shared. A group once verified is kept, whatever the server lists later, and named to
  /// the owner's other devices.
  pub(super) async fn read_sharing(
    &mut self,
    calendar: &StoredCalendar,
  ) -> Result<Option<CalendarSharing>, CoreError> {
    let id = calendar.server.id;
    let is_mine = calendar.is_own_personal();
    let maybe_noted = if is_mine {
      self.account_data().calendar_share_group(&id.to_string())
    } else {
      None
    };
    let maybe_held = calendar
      .maybe_sharing
      .as_ref()
      .filter(|sharing| sharing.maybe_state.is_some())
      .map(|sharing| sharing.group);
    let maybe_listed = calendar.server.maybe_conversation_id;
    let Some(group) = maybe_noted.or(maybe_held).or(maybe_listed) else {
      return Ok(None);
    };
    if maybe_listed.is_some_and(|listed| listed != group) {
      tracing::warn!(calendar_id = %id, "the server lists another group for a shared calendar; keeping the known one");
    }
    let maybe_state = match self.verified_share(calendar, group)? {
      Some(held) if self.is_owner_key_current(&held).await? => Some(self.sharing_state(&held, group)?),
      _ => None,
    };
    if is_mine && maybe_state.is_some() {
      self.update_account_data(|data, _| data.note_calendar_share_group(&id.to_string(), group))?;
    }
    Ok(Some(CalendarSharing { group, maybe_state }))
  }

  /// What the group's verified context says, if it is this calendar's group and its owner's: the
  /// user themselves for their own calendar, else the person the server lists. `None` while this
  /// device isn't in the group, and for any other group.
  pub(super) fn verified_share(
    &mut self,
    calendar: &StoredCalendar,
    group: ConversationId,
  ) -> Result<Option<CalendarShareState>, CoreError> {
    if !self.has_group(group)? {
      return Ok(None);
    }
    let owner = calendar
      .server
      .maybe_owner_user_id
      .unwrap_or(self.account.user_id);
    let maybe_held = self.group_or_error(group)?.calendar_share()?.filter(|held| {
      held.calendar_id == convert::calendar(calendar.server.id) && held.owner.user_id == convert::user(owner)
    });
    if maybe_held.is_none() {
      tracing::warn!(calendar_id = %calendar.server.id, conversation_id = %group, "the server named a group that isn't this calendar's");
    }
    Ok(maybe_held)
  }

  /// Whether the group's founder is who its calendar's owner is today: an encryption reset leaves a
  /// group nobody can sign for any more.
  async fn is_owner_key_current(&mut self, held: &CalendarShareState) -> Result<bool, CoreError> {
    if held.owner.user_id == convert::user(self.account.user_id) {
      return Ok(held.owner.identity_key == self.account.identity_public_key());
    }
    let owner = convert::user_from_crypto(held.owner.user_id)?;
    let directory = self.trusted_directory([owner]).await?;
    Ok(directory.pinned_identity(held.owner.user_id) == Some(held.owner.identity_key))
  }

  fn sharing_state(
    &mut self,
    held: &CalendarShareState,
    group: ConversationId,
  ) -> Result<SharingState, CoreError> {
    let me = convert::user(self.account.user_id);
    let right = if held.owner.user_id == me {
      SharingRight::Owner
    } else {
      match held.access.grant(me).map(|grant| grant.level) {
        Some(ShareLevel::Edit) => SharingRight::Edit,
        Some(ShareLevel::Read) => SharingRight::Read,
        None => SharingRight::Nothing,
      }
    };
    let present = self.group_users(group)?;
    let mut shares = Vec::new();
    let mut absent = Vec::new();
    for grant in held.access.grants() {
      let user_id = convert::user_from_crypto(grant.user_id)?;
      shares.push(CalendarShare {
        user_id,
        level: match grant.level {
          ShareLevel::Read => CalendarShareLevel::Read,
          ShareLevel::Edit => CalendarShareLevel::Edit,
        },
      });
      if !present.contains(&user_id) {
        absent.push(user_id);
      }
    }
    let former_editors = held
      .access
      .former_editors()
      .iter()
      .map(|former| {
        Ok(FormerCalendarEditor {
          user: convert::user_from_crypto(former.user_id)?,
          until_epoch: former.until_epoch,
        })
      })
      .collect::<Result<Vec<_>, CoreError>>()?;
    Ok(SharingState {
      owner: convert::user_from_crypto(held.owner.user_id)?,
      right,
      is_history_sealed: held.access.list().history == HistorySeal::Complete,
      shares,
      former_editors,
      absent,
    })
  }

  /// Whether the conversation is the group of a shared calendar this device is in.
  pub(super) fn is_calendar_share_group(&mut self, conversation: ConversationId) -> Result<bool, CoreError> {
    Ok(self.has_group(conversation)? && self.group_or_error(conversation)?.calendar_share()?.is_some())
  }

  /// One of the user's own calendars, to change who has access to it.
  pub(super) fn own_personal_calendar(&self, calendar: CalendarId) -> Result<StoredCalendar, CoreError> {
    let stored = self.known_calendar(calendar)?;
    if stored.is_own_personal() {
      Ok(stored)
    } else {
      Err(CoreError::InvalidRequest(
        "only an own personal calendar is shared".into(),
      ))
    }
  }

  fn check_not_own(&self, user: UserId) -> Result<(), CoreError> {
    if user == self.account.user_id {
      Err(CoreError::InvalidRequest("the calendar is the user's own".into()))
    } else {
      Ok(())
    }
  }

  /// Whether the sharing of the calendar needs anything of this device, by the local store.
  fn has_share_work(&mut self, calendar: &StoredCalendar) -> Result<bool, CoreError> {
    if !calendar.is_own_personal() {
      return Ok(false);
    }
    let is_people_work = !self.share_work(calendar.server.id)?.people.is_empty();
    if is_people_work || calendar.is_complete_copy || self.has_team_share_work(calendar)? {
      return Ok(true);
    }
    let Some((sharing, state)) = calendar.maybe_sharing.as_ref().zip(calendar.sharing_state()) else {
      return Ok(false);
    };
    if !state.is_history_sealed || !state.former_editors.is_empty() {
      return Ok(true);
    }
    for user in &state.absent {
      if self
        .stored_pending(&PendingChange::user_add_key(sharing.group, *user))?
        .is_none()
      {
        return Ok(true);
      }
    }
    Ok(!self.unvouched(state)?.is_empty())
  }

  /// People with access who aren't members of the team any more, by the signed roster. A removal
  /// signed from outside ends the access of somebody in the group; this ends that of somebody who
  /// never had a device in it, too.
  fn unvouched(&self, state: &SharingState) -> Result<Vec<UserId>, CoreError> {
    let workspace = self.workspace()?;
    if workspace.roster.members.is_empty() {
      // A device that hasn't read the roster yet knows nobody.
      return Ok(Vec::new());
    }
    Ok(
      state
        .shares
        .iter()
        .map(|share| share.user_id)
        .filter(|user| !workspace.vouches_for_member(*user))
        .collect(),
    )
  }

  /// One round of what a shared calendar needs.
  async fn settle_share(&mut self, calendar: CalendarId) -> Result<Round, CoreError> {
    let stored = self.known_calendar(calendar)?;
    if let Some(state) = stored.sharing_state().cloned()
      && !self.unvouched(&state)?.is_empty()
    {
      // Decided on the roster as it is now, not on an older one this device still holds.
      self.sync_workspace().await?;
      for user in self.unvouched(&state)? {
        tracing::info!(calendar_id = %calendar, "somebody who left the team loses their access to a shared calendar");
        self.note_share_intent(calendar, user, Some(ShareIntent::Withdraw))?;
      }
    }
    if self.settle_people(calendar).await? == Round::Waiting {
      return Ok(Round::Waiting);
    }
    // Somebody who can't be let in yet doesn't keep the others from their entries.
    let team = self.settle_team_share(calendar).await?;
    let entries = self.seal_calendar_again(calendar).await?;
    Ok(if entries == Round::Done { team } else { entries })
  }

  /// Brings what the owner decided about people into the group, withdrawals first.
  pub(super) async fn settle_people(&mut self, calendar: CalendarId) -> Result<Round, CoreError> {
    let people = self.share_work(calendar)?.people;
    let stored = self.known_calendar(calendar)?;
    if people.is_empty() && !stored.is_shared_personal() {
      return Ok(Round::Done);
    }
    for user in people
      .iter()
      .filter(|(_, intent)| **intent == ShareIntent::Withdraw)
      .map(|(user, _)| *user)
    {
      // The server stops handing out and taking entries at once, before the group follows.
      self.api.remove_calendar_share(calendar, user).await?;
    }
    let Some(group) = self.ensure_share_group(calendar).await? else {
      return Ok(Round::Waiting);
    };
    self.sync_mls(group).await?;
    for (user, intent) in people {
      match intent {
        ShareIntent::Withdraw => self.end_access(calendar, group, user).await?,
        ShareIntent::Grant { level } => {
          let given = self
            .give_access(calendar, group, user, level, AccessThrough::Owner)
            .await;
          if given.as_ref().is_err_and(|error| !is_worth_retrying(error)) {
            // Won't work later either: a grant isn't tried again on its own.
            self.note_share_intent(calendar, user, None)?;
          }
          given?;
        },
      }
      self.note_share_intent(calendar, user, None)?;
    }
    let absent = self
      .refresh_sharing(calendar)
      .await?
      .map(|state| state.absent)
      .unwrap_or_default();
    for user in absent {
      if self
        .stored_pending(&PendingChange::user_add_key(group, user))?
        .is_none()
      {
        self.let_in(group, user).await?;
      }
    }
    self.refresh_sharing(calendar).await?;
    Ok(Round::Done)
  }

  /// Gives `user` access at `level`: the server's copy, the owner's list, then their devices.
  pub(super) async fn give_access(
    &mut self,
    calendar: CalendarId,
    group: ConversationId,
    user: UserId,
    level: CalendarShareLevel,
    through: AccessThrough,
  ) -> Result<(), CoreError> {
    let Some(crypto_level) = share_level(&level) else {
      return Err(CoreError::InvalidRequest("an unknown share level".into()));
    };
    let request = SetCalendarShareRequest {
      level,
      is_through_team: through == AccessThrough::Team,
    };
    self.api.set_calendar_share(calendar, user, &request).await?;
    if crypto_level == ShareLevel::Read {
      // Somebody may lose the right to edit now ([`Self::end_access`]).
      self.sync_calendar(calendar).await?;
    }
    let target = ShareTarget {
      user_id: convert::user(user),
      identity_key: self.share_identity(user).await?,
      level: crypto_level,
    };
    self
      .commit_share_list(calendar, group, &ShareProgress::default(), |access| {
        let mut targets = targets_of(access);
        targets.retain(|held| held.user_id != target.user_id);
        targets.push(target);
        targets
      })
      .await?;
    if self.group_users(group)?.contains(&user) {
      return Ok(());
    }
    self.let_in(group, user).await
  }

  /// The verified identity key a grant for `user` names.
  async fn share_identity(&mut self, user: UserId) -> Result<IdentityPublicKey, CoreError> {
    let directory = self.trusted_directory([user]).await?;
    match directory.pinned_identity(convert::user(user)) {
      Some(key) => Ok(key),
      None => Err(CoreError::NotSetUp {
        user,
        name: self.display_name(user)?,
      }),
    }
  }

  /// Adds somebody the owner's list names with the whole history; without a usable device of theirs
  /// the addition waits for one.
  async fn let_in(&mut self, group: ConversationId, user: UserId) -> Result<(), CoreError> {
    match self.commit_addition(group, user, HistoryShare::Full).await {
      Ok(_) => Ok(()),
      Err(error) if is_worth_retrying(&error) => Err(error),
      Err(error) => {
        tracing::warn!(conversation_id = %group, %error, "somebody a calendar is shared with isn't in its group yet");
        Ok(())
      },
    }
  }

  /// Ends `user`'s access in the group; the server's copy went first.
  async fn end_access(
    &mut self,
    calendar: CalendarId,
    group: ConversationId,
    user: UserId,
  ) -> Result<(), CoreError> {
    // Everything they wrote while they could, read while it still counts as an editor's: what
    // shows up later is marked, and a backdated entry has less time to pass for an honest one.
    self.sync_calendar(calendar).await?;
    self
      .store
      .delete(Table::PendingChanges, &PendingChange::user_add_key(group, user))?;
    if self.group_users(group)?.contains(&user) {
      let action = MembershipAction::RemoveUser {
        user_id: convert::user(user),
      };
      self.commit_change(group, ChangeSource::Own(action)).await?;
    }
    // Without a device in the group there was nothing to remove, but the grant still stands.
    self
      .commit_share_list(calendar, group, &ShareProgress::default(), |access| {
        let mut targets = targets_of(access);
        targets.retain(|held| held.user_id != convert::user(user));
        targets
      })
      .await
  }

  /// The calendar's group with this device in it, made and founded if the calendar was never shared.
  /// `None` while another device of the user has to let this one in.
  pub(super) async fn ensure_share_group(
    &mut self,
    calendar: CalendarId,
  ) -> Result<Option<ConversationId>, CoreError> {
    let stored = self.known_calendar(calendar)?;
    if let Some(sharing) = &stored.maybe_sharing
      && sharing.maybe_state.is_some()
      && self.has_group(sharing.group)?
    {
      return Ok(Some(sharing.group));
    }
    let answer = self.api.ensure_calendar_share_group(calendar).await?;
    let group = answer.conversation_id;
    if self
      .account_data()
      .calendar_share_group(&calendar.to_string())
      .is_some_and(|known| known != group)
    {
      return Err(CoreError::InvalidRequest(
        "the server named another group for the calendar".into(),
      ));
    }
    let response = self.api.conversation(group).await?;
    if response.kind != ConversationKind::CalendarShare {
      return Err(CoreError::InvalidRequest(
        "the server named another conversation as the calendar's group".into(),
      ));
    }
    records::put_json(&self.store, Table::Conversations, &group.to_string(), &response)?;
    if self.has_group(group)?
      && self.group_or_error(group)?.epoch() == 0
      && self.publish_group_info_if_missing(group).await? == GroupInfoOutcome::Superseded
    {
      // Another device of the user founded it first: this one asks to be let into that one.
      self.drop_group(group)?;
    }
    if !self.has_group(group)? {
      let is_founded = !answer.is_new && self.is_group_founded(group).await?;
      if is_founded {
        self.join_as_member_device(group).await?;
      } else {
        self.found_share_group(group, calendar).await?;
      }
    }
    if self.verified_share(&stored, group)?.is_none() {
      return Ok(None);
    }
    // The calendar list names the group only from the next sync on; the screens show it now.
    let mut stored = self.known_calendar(calendar)?;
    if stored.server.maybe_conversation_id.is_none() {
      stored.server.maybe_conversation_id = Some(group);
      calendar_store::put_calendar(&self.store, &stored)?;
    }
    self.refresh_sharing(calendar).await?;
    Ok(Some(group))
  }

  /// Founds the group with an empty access list and publishes its group information at once: the
  /// first one the server keeps is the group, so two of the user's devices never fork it.
  async fn found_share_group(
    &mut self,
    group: ConversationId,
    calendar: CalendarId,
  ) -> Result<(), CoreError> {
    let list_version = self.own_device_list_version().await?;
    let anchor = self.sign_share_founding(group, calendar, list_version)?;
    let first_list = ShareAccessList::founding(convert::conversation(group), convert::calendar(calendar))
      .sign(&self.account.device, self.account.certificate.clone())?;
    let founded = ConversationGroup::create_calendar_share(
      &self.provider,
      &self.account.device,
      &self.account.certificate,
      convert::conversation(group),
      &anchor,
      first_list,
    )?;
    self.hold_founded_group(group, founded, None)?;
    if self.publish_group_info_if_missing(group).await? == GroupInfoOutcome::Superseded {
      return self.drop_group(group);
    }
    Box::pin(self.pin_own_founding(group)).await;
    self.note_own_founding_span(group)
  }

  /// Signs and commits the owner's next access list: `change` makes the people it names from the
  /// access as it is. Nothing is committed if it says the same. On an epoch conflict it catches up
  /// and decides again on the new state.
  pub(super) async fn commit_share_list(
    &mut self,
    calendar: CalendarId,
    group: ConversationId,
    progress: &ShareProgress,
    change: impl Fn(&ShareAccess) -> Vec<ShareTarget>,
  ) -> Result<(), CoreError> {
    let stored = self.known_calendar(calendar)?;
    let attempts = self.settings.max_commit_attempts.max(1);
    for _ in 0..attempts {
      self.resolve_pending_commit(group).await?;
      let held = self
        .verified_share(&stored, group)?
        .ok_or(CoreError::NoGroup(group))?;
      let mut targets = change(&held.access);
      targets.sort_by_key(|target| target.user_id);
      let mut current = targets_of(&held.access);
      current.sort_by_key(|target| target.user_id);
      let is_settling = progress.history > held.access.list().history || !progress.settled.is_empty();
      if targets == current && !is_settling {
        return Ok(());
      }
      let epoch = self.group_or_error(group)?.epoch();
      let signed = held
        .access
        .next_list(&targets, progress, epoch)
        .sign(&self.account.device, self.account.certificate.clone())?;
      let mls_group = self.groups.get_mut(&group).ok_or(CoreError::NoGroup(group))?;
      let output = mls_group.commit_share_access(&self.provider, &self.account.device, &signed)?;
      if self.post_commit(group, output, &[]).await?.is_some() {
        return Ok(());
      }
      self.sync_mls(group).await?;
    }
    Err(CoreError::GaveUp {
      attempts,
      reason: "other commits kept winning the epoch".into(),
    })
  }

  /// Seals what the calendar's readers can't verify again: everything from before the first share,
  /// and what a former editor wrote last. Once nothing is left the owner's list says so.
  async fn seal_calendar_again(&mut self, calendar: CalendarId) -> Result<Round, CoreError> {
    let mut stored = self.known_calendar(calendar)?;
    let Some(sharing) = stored.maybe_sharing.clone() else {
      return Ok(Round::Done);
    };
    let Some(state) = sharing.maybe_state else {
      return Ok(Round::Waiting);
    };
    if state.is_history_sealed && state.former_editors.is_empty() {
      if stored.is_complete_copy {
        stored.is_complete_copy = false;
        stored.maybe_kept_from_ms = None;
        calendar_store::put_calendar(&self.store, &stored)?;
      }
      return Ok(Round::Done);
    }
    if self.sync.is_key_bag_dirty {
      // From here on the entries depend on the group's key: it goes up with the key bag first.
      self.upload_key_bag().await?;
    }
    if !self.has_sealing_keys(&stored, sharing.group) {
      return Ok(Round::Waiting);
    }
    if !stored.is_complete_copy {
      self.keep_complete_copy(&mut stored)?;
    }
    // Read after the server stopped taking writes in the old form and of the former editors: what
    // isn't here now can't come any more.
    self.sync_calendar(calendar).await?;
    if !state.is_history_sealed {
      self.reseal_details(calendar).await?;
    }
    let (mut sealed, mut has_parked, mut is_outdated) = (0, false, false);
    let objects = calendar_store::objects(&self.store, calendar)?;
    let deleted_series: BTreeSet<CalendarEventId> = objects
      .iter()
      .filter(|object| {
        object.maybe_occurrence.is_none() && object.is_deleted && object.maybe_parked.is_none()
      })
      .map(|object| object.event_id)
      .collect();
    for object in objects {
      // A changed occurrence of a deleted series can't be opened without the series' secret, now or
      // later, and shows nowhere: nothing waits for it.
      let is_orphaned = object.maybe_occurrence.is_some() && deleted_series.contains(&object.event_id);
      has_parked |= object.maybe_parked.is_some() && !is_orphaned;
      if !needs_sealing(&state, &object) {
        continue;
      }
      if sealed == RESEAL_BATCH {
        return Ok(Round::More);
      }
      match self.reseal_object(&object).await? {
        Reseal::Sealed => sealed += 1,
        Reseal::Outdated => is_outdated = true,
        // The keys are here ([`Self::has_sealing_keys`]), so what is missing is the series of a
        // changed occurrence, or any text at all (an object this device refused). The owner's own
        // screens show neither (`calendar_store::range` goes by the series), so the people it is
        // shared with miss nothing the owner has, and there is nothing to tell the owner.
        Reseal::Impossible => {
          tracing::debug!(calendar_id = %calendar, "left out an object of a shared calendar that shows nowhere");
        },
      }
    }
    if is_outdated {
      // Written, or its deletion dropped, since the read: the whole list tells which.
      let mut stored = self.known_calendar(calendar)?;
      stored.maybe_token = None;
      calendar_store::put_calendar(&self.store, &stored)?;
      return Ok(Round::Waiting);
    }
    if has_parked {
      return Ok(Round::Waiting);
    }
    let progress = ShareProgress {
      history: HistorySeal::Complete,
      settled: state
        .former_editors
        .iter()
        .map(|former| FormerEditor {
          user_id: convert::user(former.user),
          until_epoch: former.until_epoch,
        })
        .collect(),
    };
    self
      .commit_share_list(calendar, sharing.group, &progress, targets_of)
      .await?;
    self.refresh_sharing(calendar).await?;
    Ok(Round::More)
  }

  /// Whether this device holds the group's key, which seals the entries, and the owner's, which the
  /// entries and the name from before the first share are still under.
  fn has_sealing_keys(&self, calendar: &StoredCalendar, group: ConversationId) -> bool {
    let bag = &self.account.key_bag;
    let is_name_waiting = matches!(&calendar.server.details, CalendarDetails::Sealed(sealed) if sealed.maybe_mls_epoch.is_none())
      && calendar.maybe_opened_details.is_none();
    bag.ring(convert::conversation(group)).is_some()
      && (!is_name_waiting || bag.calendar_ring(convert::calendar(calendar.server.id)).is_some())
  }

  /// Has the calendar listed again from its beginning, deletions included, and kept that way.
  fn keep_complete_copy(&self, calendar: &mut StoredCalendar) -> Result<(), CoreError> {
    calendar.is_complete_copy = true;
    calendar.maybe_kept_from_ms = Some(i64::MIN);
    calendar.maybe_token = None;
    calendar_store::put_calendar(&self.store, calendar)?;
    for mut object in calendar_store::objects(&self.store, calendar.server.id)? {
      if object.is_pruned {
        // Only its floor was kept: opened again from the listing.
        object.revision = 0;
        calendar_store::put_object(&self.store, &object)?;
      }
    }
    Ok(())
  }

  /// Seals the calendar's name and colour under the group's key, if they still are under the
  /// owner's. A name this device can't open with the key at hand (somebody tampered with it) is one
  /// the owner doesn't see either: the others see the owner's name until the calendar is renamed,
  /// which seals the new name in the group.
  async fn reseal_details(&mut self, calendar: CalendarId) -> Result<(), CoreError> {
    let stored = self.known_calendar(calendar)?;
    let is_due =
      matches!(&stored.server.details, CalendarDetails::Sealed(sealed) if sealed.maybe_mls_epoch.is_none());
    let Some(opened) = stored.maybe_opened_details.as_ref().filter(|_| is_due) else {
      return Ok(());
    };
    let version = opened.version.saturating_add(1);
    let details = self.seal_personal_details(&stored, &stored.name(), stored.color(), version)?;
    let request = UpdateCalendarRequest {
      expected_version: stored.server.version,
      maybe_details: Some(details),
      maybe_anchor: None,
      maybe_edit_rule: None,
      maybe_is_archived: None,
      maybe_dav_name: None,
    };
    match self.api.update_calendar(calendar, &request).await {
      Ok(updated) => {
        self.take_listed_calendar(updated).await?;
        Ok(())
      },
      Err(error) => {
        // Changed on another device: the next round starts from the new name.
        self.note_calendar_list_stale()?;
        Err(error.into())
      },
    }
  }

  /// Reads the calendar's sharing from its group again.
  pub(super) async fn refresh_sharing(
    &mut self,
    calendar: CalendarId,
  ) -> Result<Option<SharingState>, CoreError> {
    let stored = self.known_calendar(calendar)?;
    let maybe_sharing = self.read_sharing(&stored).await?;
    let mut stored = self.known_calendar(calendar)?;
    let maybe_state = maybe_sharing
      .as_ref()
      .and_then(|sharing| sharing.maybe_state.clone());
    if stored.maybe_sharing != maybe_sharing {
      stored.is_waiting_for_access = maybe_state.is_none();
      stored.maybe_sharing = maybe_sharing;
      calendar_store::put_calendar(&self.store, &stored)?;
      calendar_store::note_changed(&self.store)?;
    }
    Ok(maybe_state)
  }

  pub(super) fn share_work(&self, calendar: CalendarId) -> Result<ShareWork, CoreError> {
    share_work(&self.store, calendar)
  }

  fn put_share_work(&self, calendar: CalendarId, work: &ShareWork) -> Result<(), CoreError> {
    if work.people.is_empty() && work.next_attempt_ms == 0 {
      return Ok(self.store.delete(Table::SyncState, &work_key(calendar))?);
    }
    records::put_json(&self.store, Table::SyncState, &work_key(calendar), work)
  }

  /// Notes the owner's decision about somebody, due at once, or that it is carried out (`None`).
  pub(super) fn note_share_intent(
    &self,
    calendar: CalendarId,
    user: UserId,
    maybe_intent: Option<ShareIntent>,
  ) -> Result<(), CoreError> {
    let mut work = self.share_work(calendar)?;
    match maybe_intent {
      Some(intent) => {
        work.people.insert(user, intent);
        work.attempts = 0;
        work.next_attempt_ms = 0;
      },
      None => {
        work.people.remove(&user);
      },
    }
    self.put_share_work(calendar, &work)
  }
}

/// How a personal calendar is shared, for the screens: what the owner signed, with this device's
/// open decisions laid over it. `None` for a calendar that isn't shared.
pub(crate) fn calendar_sharing_view(
  store: &impl LocalStore,
  calendar: &StoredCalendar,
  data: &AccountData,
) -> Result<Option<CalendarSharingView>, CoreError> {
  if calendar.server.kind.is_group() {
    return Ok(None);
  }
  if let Some(owner) = calendar
    .server
    .maybe_owner_user_id
    .filter(|_| calendar.is_shared_with_me())
  {
    return Ok(Some(CalendarSharingView::WithMe { owner }));
  }
  let work = share_work(store, calendar.server.id)?;
  let maybe_team = team_share_view(calendar, data);
  if !calendar.is_shared_personal() && work.people.is_empty() && maybe_team.is_none() {
    return Ok(None);
  }
  let joiners = data.calendar_team_joiners(calendar.server.id);
  let maybe_state = calendar.sharing_state();
  let mut people: BTreeMap<UserId, SharedPersonView> = BTreeMap::new();
  for share in maybe_state
    .map(|state| state.shares.as_slice())
    .unwrap_or_default()
  {
    let is_through_team = joiners.contains(&share.user_id);
    let has_device = maybe_state.is_some_and(|state| !state.absent.contains(&share.user_id));
    people.insert(
      share.user_id,
      SharedPersonView {
        user_id: share.user_id,
        level: share.level.clone(),
        state: if is_through_team && maybe_team.is_none() {
          // The offer they came through ended.
          SharedPersonState::Withdrawing
        } else if has_device {
          SharedPersonState::Active
        } else {
          SharedPersonState::NoDevice
        },
        is_through_team,
      },
    );
  }
  for (user_id, intent) in work.people {
    match intent {
      ShareIntent::Grant { level } => {
        people.insert(
          user_id,
          SharedPersonView {
            user_id,
            level,
            state: SharedPersonState::Granting,
            is_through_team: false,
          },
        );
      },
      ShareIntent::Withdraw => {
        if let Some(person) = people.get_mut(&user_id) {
          person.state = SharedPersonState::Withdrawing;
        }
      },
    }
  }
  let entries = match maybe_state {
    Some(state) if state.is_history_sealed => SharedEntries::All,
    _ if work.attempts >= SHOWN_WAITING_AFTER => SharedEntries::Waiting,
    _ => SharedEntries::Sealing,
  };
  Ok(Some(CalendarSharingView::Mine {
    people: people.into_values().collect(),
    entries,
    maybe_team,
  }))
}

/// Whether the owner has to seal the object again: it is from before the first share, or a former
/// editor wrote it last, in an epoch before they lost the right.
fn needs_sealing(state: &SharingState, object: &StoredObject) -> bool {
  if object.is_gone || object.is_pruned || object.maybe_parked.is_some() {
    return false;
  }
  match object.maybe_sealed_epoch {
    None => !state.is_history_sealed,
    Some(epoch) => state
      .former_editors
      .iter()
      .any(|former| former.user == object.writer_user_id && epoch < former.until_epoch),
  }
}

pub(super) fn targets_of(access: &ShareAccess) -> Vec<ShareTarget> {
  access
    .grants()
    .map(|grant| ShareTarget {
      user_id: grant.user_id,
      identity_key: grant.identity_key,
      level: grant.level,
    })
    .collect()
}

pub(super) fn share_level(level: &CalendarShareLevel) -> Option<ShareLevel> {
  match level {
    CalendarShareLevel::Read => Some(ShareLevel::Read),
    CalendarShareLevel::Edit => Some(ShareLevel::Edit),
    CalendarShareLevel::Unknown(_) => None,
  }
}

fn share_work(store: &impl LocalStore, calendar: CalendarId) -> Result<ShareWork, CoreError> {
  Ok(records::get_json(store, Table::SyncState, &work_key(calendar))?.unwrap_or_default())
}

fn work_key(calendar: CalendarId) -> String {
  format!("{WORK_PREFIX}{calendar}")
}
