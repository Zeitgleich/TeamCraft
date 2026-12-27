//! Encryption resets (e2ee.md §6.7): an admin gives a person who lost every device a fresh start
//! without deleting the account.
//!
//! What every device does ([`Client::sync_identity_resets`]): it reads the resets, trusts a person's
//! new key only on the word of admins it verified itself, removes old devices that are still in one
//! of its groups, and brings the person back. The server's word that somebody was reset changes
//! nothing: without the signatures the key stays a changed one the user compares by hand.
//!
//! What an admin's device does ([`Client::identity_reset_step`]): signs the notice, the removals
//! from the channels and, once the person is back, the confirmation of the new key. An interrupted
//! reset is carried on from what the server lists, by any admin; every step can run twice.

use std::collections::{BTreeMap, BTreeSet};

use rand_core::{OsRng, RngCore as _};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use teamcraft_crypto::identity::IdentityPublicKey;
use teamcraft_crypto::ids as crypto;
use teamcraft_crypto::membership::MembershipAction;
use teamcraft_crypto::workspace::{WorkspaceLog, sign_log_entry, verify_log_entry};
use teamcraft_proto::identity_reset_overview::{IdentityResetOverview, IdentityResetStep, OpenIdentityReset};
use teamcraft_proto::{
  Base64Bytes, ConfirmIdentityResetRequest, ConversationId, ConversationKind, DeviceId,
  IDENTITY_RESET_FORMAT, Id as _, IdentityConfirmationDocument, IdentityResetDocument, IdentityResetId,
  IdentityResetResponse, IdentityResetStatus, SignedResetDocument, StartIdentityResetRequest, UserId,
};

use super::Client;
use super::attested::{AttestationCheck, PinCheck};
use super::groups::ChangeSource;
use super::workspace::{PendingChange, PendingOutcome};
use crate::api::ServerApi;
use crate::channel_roles::{KeyDirectory, roster_admin_keys};
use crate::convert;
use crate::error::{CoreError, IdentityResetRefusal};
use crate::records;
use crate::role_signing::{AutomaticBasis, AutomaticChange, AutomaticChangeKind, ProviderMark};
use crate::store::{LocalStore, Table};
use crate::workspace::WorkspaceState;

/// The resets this device still has something to do for, in [`Table::Account`].
const BOOK_KEY: &str = "identity_resets";
/// What the app shows of them, in [`Table::Unread`] next to the other lists the server keeps.
const OVERVIEW_KEY: &str = "identity_reset_overview";
/// Unsettled resets a device keeps; past it the oldest go, and their keys are compared by hand. A
/// server can make up any number of them.
const MAX_OPEN_RESETS: usize = 500;
/// How long a failed read or judgement waits for the next try when nothing else asks for one.
const RETRY_MS: i64 = 60_000;
/// How long the admin's signed removals have before other members' devices remove what is left of
/// the old ones in a channel. A direct conversation has no such removal, so nobody waits there.
const CHANNEL_GRACE_MS: i64 = 5 * 60_000;
/// How long after hearing that a reset was called off a removal it caused still brings the person
/// back: the news often arrives before the removals. Short, as from then on their old key is an
/// ordinary one and a removal means what it says.
const WITHDRAWN_GRACE_MS: i64 = 60 * 60_000;

/// When this device looks at the resets again.
#[derive(Debug)]
pub(crate) struct ResetRounds {
  /// Something may have changed on the server: a connection, or an event.
  pub(crate) is_stale: bool,
  /// What a reset is judged by may have changed: the roster, the policy.
  pub(crate) is_judgement_due: bool,
  maybe_retry_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ResetBook {
  /// The newest revision read.
  #[serde(default)]
  after: u64,
  /// By reset, unsettled ones only.
  #[serde(default)]
  resets: BTreeMap<IdentityResetId, KnownReset>,
  /// Conversations each person's old devices left while their new key wasn't trusted here yet.
  #[serde(default)]
  away: BTreeMap<UserId, BTreeSet<ConversationId>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct KnownReset {
  reset: IdentityResetResponse,
  /// The notice was verified and this device's groups were looked through for old devices.
  #[serde(default)]
  are_removals_queued: bool,
  /// This device trusts the new key and brought the person back. Kept until the key is vouched for,
  /// so an admin still sees that the others wait.
  #[serde(default)]
  is_settled: bool,
  /// When this device heard that the reset was called off ([`WITHDRAWN_GRACE_MS`]).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  maybe_withdrawn_at_ms: Option<i64>,
}

/// What the signatures of a reset say, checked against the roster this device verified.
#[derive(Default)]
struct ResetFacts {
  /// The key the notice names. `None` while the verified roster still names that key.
  maybe_noticed_key: Option<[u8; 32]>,
  /// The notice names the key the verified roster names: the owners' word counts, the notice doesn't.
  is_overruled_by_roster: bool,
  /// Every old key a verified document says is replaced.
  replaced: BTreeSet<[u8; 32]>,
  /// Admins who confirmed the new key the server lists.
  confirmed_by: BTreeSet<UserId>,
}

impl Default for ResetRounds {
  fn default() -> Self {
    Self {
      is_stale: true,
      is_judgement_due: true,
      maybe_retry_at_ms: None,
    }
  }
}

/// What the app shows of encryption resets.
pub fn identity_reset_overview(store: &impl LocalStore) -> Result<IdentityResetOverview, CoreError> {
  Ok(records::get_json(store, Table::Unread, OVERVIEW_KEY)?.unwrap_or_default())
}

/// What every device does.
impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Reads the resets that changed and judges the open ones. Nothing but a local comparison while
  /// nothing asks for it. Returns whether the store may have changed.
  pub async fn sync_identity_resets(&mut self) -> Result<bool, CoreError> {
    let now = self.now_ms();
    let rounds = &self.identity_resets;
    let is_waiting = rounds
      .maybe_retry_at_ms
      .is_some_and(|retry_at| now < retry_at && retry_at.saturating_sub(now) <= RETRY_MS);
    if (!rounds.is_stale && !rounds.is_judgement_due) || is_waiting {
      return Ok(false);
    }
    // Boxed: rare work that would make every sync's future larger.
    let result = Box::pin(self.read_and_judge_resets()).await;
    self.identity_resets.maybe_retry_at_ms = result.is_err().then(|| now.saturating_add(RETRY_MS));
    match result {
      Err(error) if !error.is_transient() => {
        // A server without resets, or one that answers nonsense, holds nothing else up.
        tracing::warn!(%error, "encryption resets not read");
        self.identity_resets.is_stale = false;
        self.identity_resets.is_judgement_due = false;
        self.identity_resets.maybe_retry_at_ms = None;
        Ok(false)
      },
      other => other.map(|()| true),
    }
  }

  /// Reads the resets now, as something hints at one this device hasn't heard of. `false` while they
  /// can't be read, so nothing can be said about it yet.
  pub(super) async fn has_read_resets_again(&mut self) -> Result<bool, CoreError> {
    self.identity_resets.is_stale = true;
    match Box::pin(self.sync_identity_resets()).await {
      Ok(_) => Ok(!self.identity_resets.is_stale && !self.identity_resets.is_judgement_due),
      Err(error) if error.is_transient() => Ok(false),
      Err(error) => Err(error),
    }
  }

  async fn read_and_judge_resets(&mut self) -> Result<(), CoreError> {
    if self.identity_resets.is_stale {
      // Lowered before reading: an event from here on asks for another round.
      self.identity_resets.is_stale = false;
      if let Err(error) = self.read_identity_resets().await {
        self.identity_resets.is_stale = true;
        return Err(error);
      }
      self.identity_resets.is_judgement_due = true;
    }
    if self.identity_resets.is_judgement_due {
      self.identity_resets.is_judgement_due = false;
      if let Err(error) = self.judge_identity_resets().await {
        self.identity_resets.is_judgement_due = true;
        return Err(error);
      }
    }
    Ok(())
  }

  async fn read_identity_resets(&mut self) -> Result<(), CoreError> {
    let mut book = self.reset_book()?;
    let before = book.clone();
    loop {
      let read_from = book.after;
      let page = self.api.list_identity_resets(read_from).await?;
      for reset in page.resets {
        book.after = book.after.max(reset.revision);
        let maybe_known = book.resets.get(&reset.reset_id);
        let known = KnownReset {
          are_removals_queued: maybe_known.is_some_and(|known| known.are_removals_queued),
          is_settled: false,
          maybe_withdrawn_at_ms: maybe_known.and_then(|known| known.maybe_withdrawn_at_ms),
          reset,
        };
        book.resets.insert(known.reset.reset_id, known);
      }
      match page.maybe_next {
        // Only ever forward, whatever the server says: a page that leads nowhere is the last.
        Some(next) if next > read_from => book.after = book.after.max(next),
        _ => break,
      }
      if book.resets.len() > 2 * MAX_OPEN_RESETS {
        break;
      }
    }
    while book.resets.len() > MAX_OPEN_RESETS {
      let maybe_oldest = book
        .resets
        .values()
        .min_by_key(|known| known.reset.revision)
        .map(|known| known.reset.reset_id);
      let Some(oldest) = maybe_oldest else { break };
      book.resets.remove(&oldest);
    }
    if book != before {
      self.save_reset_book(&book)?;
    }
    Ok(())
  }

  /// Goes through the open resets, oldest first: what their signatures prove against the roster and
  /// the policy this device verified, and what follows from that here.
  async fn judge_identity_resets(&mut self) -> Result<(), CoreError> {
    let mut book = self.reset_book()?;
    let workspace = self.workspace()?;
    let me = self.account.user_id;
    let mut overview = IdentityResetOverview::default();
    let mut order: Vec<IdentityResetId> = book.resets.keys().copied().collect();
    order.sort_by_key(|id| {
      let reset = &book.resets[id].reset;
      (reset.started_at.0, reset.revision)
    });
    // Somebody reset twice while this device was away still has the first old key pinned here.
    let mut replaced: BTreeMap<UserId, BTreeSet<[u8; 32]>> = BTreeMap::new();
    for id in order {
      let Some(mut known) = book.resets.remove(&id) else {
        continue;
      };
      let user = known.reset.user_id;
      let facts = self.verify_reset(&known.reset, &workspace).await?;
      let all_replaced = replaced.entry(user).or_default();
      all_replaced.extend(facts.replaced.iter().copied());
      if known.reset.status == IdentityResetStatus::Withdrawn {
        // The key stays the one it was; whoever was removed already comes back with it, and whoever
        // is only now seen leaving, too.
        self.bring_back(&mut book, user).await?;
        let now = self.now_ms();
        let withdrawn_at = *known.maybe_withdrawn_at_ms.get_or_insert(now);
        known.are_removals_queued |= facts.maybe_noticed_key.is_some() || facts.is_overruled_by_roster;
        if is_within_grace(withdrawn_at, now) {
          book.resets.insert(id, known);
        }
        continue;
      }
      if facts.is_overruled_by_roster {
        // Judged again when the roster changes.
        known.are_removals_queued = false;
      }
      if !known.are_removals_queued
        && user != me
        && let Some(old_key) = facts.maybe_noticed_key
      {
        self.queue_old_device_removals(user, old_key)?;
        known.are_removals_queued = true;
      }
      let is_vouched = self
        .settle_new_key(&mut book, &mut known, &facts, all_replaced, &workspace)
        .await?;
      if is_vouched && (known.is_settled || user == me) {
        continue;
      }
      if let Some(open) = open_reset(&known.reset, &facts, &workspace)
        && !is_vouched
        && workspace.is_admin(me)
        && user != me
      {
        overview.open.push(open);
      }
      if user == me && known.reset.status == IdentityResetStatus::Enrolled {
        overview.maybe_own_code = Some(self.account.identity_public_key().comparison_code());
      }
      book.resets.insert(id, known);
    }
    // Nobody is waited for without a reset that may still bring them back.
    let waited_for: BTreeSet<UserId> = book.resets.values().map(|known| known.reset.user_id).collect();
    book.away.retain(|user, _| waited_for.contains(user));
    self.save_reset_book(&book)?;
    if identity_reset_overview(&self.store)? != overview {
      records::put_json(&self.store, Table::Unread, OVERVIEW_KEY, &overview)?;
    }
    Ok(())
  }

  /// Trusts the new key if the admins' signatures vouch for it, and brings the person back if this
  /// device trusts it now, whatever made it. Returns whether it is vouched for.
  async fn settle_new_key(
    &mut self,
    book: &mut ResetBook,
    known: &mut KnownReset,
    facts: &ResetFacts,
    replaced: &BTreeSet<[u8; 32]>,
    workspace: &WorkspaceState,
  ) -> Result<bool, CoreError> {
    let user = known.reset.user_id;
    let Some(new_key) = new_key_of(&known.reset) else {
      return Ok(false);
    };
    let maybe_on_roster = workspace.roster_identities().remove(&user);
    let is_attested = !facts.replaced.is_empty() && self.is_new_key_attested(&known.reset, &new_key).await;
    let required = required_confirmations(workspace);
    let is_vouched = match maybe_on_roster {
      // The owners' word comes first: while the roster names the old key, that one counts.
      Some(on_roster) => on_roster == new_key,
      None => is_attested || facts.confirmed_by.len() >= required,
    };
    if user == self.account.user_id {
      return Ok(is_vouched);
    }
    let maybe_pinned = records::pinned_identity(&self.store, user)?.map(|pinned| pinned.public_key);
    let is_trusted = match maybe_pinned {
      // Pinned on first use like anybody's, when it is first needed.
      None => is_vouched,
      Some(pinned) if pinned == new_key => true,
      Some(pinned) => {
        let was_retired = self.account_data().retired_keys_of(user).contains(&new_key);
        let is_replaced = is_vouched && !was_retired && replaced.contains(&pinned);
        if is_replaced {
          tracing::info!(user_id = %user, "a person's encryption was reset; trusting the new key admins vouched for");
          self.replace_pin(user, new_key, is_attested)?;
        }
        is_replaced
      },
    };
    if is_trusted && is_vouched {
      // Also where the old key was never pinned here: `is_kept_from_past` goes by it once this reset
      // has left the book.
      self.update_account_data(|data, _| {
        let mut is_changed = false;
        for key in replaced.iter().filter(|key| **key != new_key) {
          is_changed |= data.retire_key(user, *key);
        }
        is_changed
      })?;
    }
    if is_trusted && !known.is_settled {
      let is_reset_again = book
        .resets
        .values()
        .any(|other| other.reset.user_id == user && other.reset.started_at.0 > known.reset.started_at.0);
      if !is_reset_again {
        self.bring_back(book, user).await?;
      }
      known.is_settled = true;
    }
    Ok(is_vouched)
  }

  /// Whether the identity provider attested the new key for the account the owners noted.
  async fn is_new_key_attested(&self, reset: &IdentityResetResponse, new_key: &[u8; 32]) -> bool {
    let Some(settings) = self.attestation_settings() else {
      return false;
    };
    let maybe_token = reset
      .maybe_new_key
      .as_ref()
      .and_then(|key| key.maybe_attestation.as_deref());
    AttestationCheck::new(settings)
      .check(self, reset.user_id, new_key, maybe_token)
      .await
      == PinCheck::Attested
  }

  /// Queues adding `user` to the conversations their old devices left. Additions that waited because
  /// no device of theirs passed the checks are due too: the key that counts just changed.
  async fn bring_back(&mut self, book: &mut ResetBook, user: UserId) -> Result<(), CoreError> {
    self.wake_user_additions(user)?;
    let Some(conversations) = book.away.get(&user).cloned() else {
      return Ok(());
    };
    for conversation in conversations {
      match self.queue_user_return(conversation, user).await {
        Err(error) if error.is_transient() => return Err(error),
        Err(error) => {
          tracing::warn!(conversation_id = %conversation, %error, "could not bring a person back after a reset");
        },
        Ok(()) => {},
      }
    }
    book.away.remove(&user);
    Ok(())
  }

  async fn verify_reset(
    &mut self,
    reset: &IdentityResetResponse,
    workspace: &WorkspaceState,
  ) -> Result<ResetFacts, CoreError> {
    let mut facts = ResetFacts::default();
    if !self.is_workspace_fresh(workspace) {
      return Ok(facts);
    }
    let mut admins = roster_admin_keys(workspace);
    // Nobody resets themselves or vouches for their own key.
    admins.remove(&convert::user(reset.user_id));
    let maybe_notice: Option<(UserId, IdentityResetDocument)> = self
      .verify_admin_document(&reset.notice, WorkspaceLog::IdentityReset, &admins)
      .await?;
    if let Some((_, notice)) = maybe_notice
      && notice.reset_id == reset.reset_id
      && notice.user_id == reset.user_id
      && let Ok(old_key) = <[u8; 32]>::try_from(notice.old_identity_key.as_slice())
    {
      // Only an owner takes an owner or admin off the roster, so an admin alone can't have members'
      // apps throw them out (admin.md §3.2.7). A genuine reset signs that roster first.
      if roster_names(workspace, reset.user_id, &old_key) {
        facts.is_overruled_by_roster = true;
      } else {
        facts.maybe_noticed_key = Some(old_key);
        facts.replaced.insert(old_key);
      }
    }
    let Some(new_key) = new_key_of(reset) else {
      return Ok(facts);
    };
    for signed in &reset.confirmations {
      let maybe_confirmation: Option<(UserId, IdentityConfirmationDocument)> = self
        .verify_admin_document(signed, WorkspaceLog::IdentityConfirmation, &admins)
        .await?;
      if let Some((admin, confirmation)) = maybe_confirmation
        && confirmation.reset_id == reset.reset_id
        && confirmation.user_id == reset.user_id
        && confirmation.new_identity_key.as_slice() == new_key
        && let Ok(old_key) = <[u8; 32]>::try_from(confirmation.old_identity_key.as_slice())
      {
        facts.confirmed_by.insert(admin);
        // It says whose key the new one replaces, also once the admin who started is none any more.
        facts.replaced.insert(old_key);
      }
    }
    Ok(facts)
  }

  /// Reads a document one of `admins` signed with a device on their signed device list; `None` for
  /// anything else.
  async fn verify_admin_document<T: DeserializeOwned>(
    &mut self,
    signed: &SignedResetDocument,
    log: WorkspaceLog,
    admins: &BTreeMap<crypto::UserId, IdentityPublicKey>,
  ) -> Result<Option<(UserId, T)>, CoreError> {
    let directory = KeyDirectory::from_keys(admins.clone());
    let Ok(device) = verify_log_entry(
      signed.signature.as_slice(),
      log,
      IDENTITY_RESET_FORMAT,
      signed.payload.as_slice(),
      &directory,
    ) else {
      return Ok(None);
    };
    let Some(identity) = admins.get(&device.user_id()) else {
      return Ok(None);
    };
    let admin = convert::user_from_crypto(device.user_id())?;
    // The certificate outlives a device's removal; the list doesn't. Read with `fetch_device_list`, never
    // `fetch_device_lists`: that one notices a changed key, which reads the resets first and would come
    // back here without end. A change of the admin's own key is noticed when somebody next looks at them.
    let maybe_list = match self.fetch_device_list(admin, identity).await {
      Ok(maybe_list) => maybe_list,
      Err(error) if error.is_transient() => return Err(error),
      Err(error) => {
        tracing::warn!(user_id = %admin, %error, "refused the device list of an admin who signed a reset");
        None
      },
    };
    if !maybe_list.is_some_and(|list| list.is_active(&device)) {
      return Ok(None);
    }
    Ok(
      serde_json::from_slice(signed.payload.as_slice())
        .ok()
        .map(|document| (admin, document)),
    )
  }

  /// Queues removing the devices `old_key` certified from every group of this device that holds one:
  /// at once in a direct conversation, where no admin signs anything; in a channel once the admin's
  /// signed removal had time to be committed.
  fn queue_old_device_removals(&mut self, user: UserId, old_key: [u8; 32]) -> Result<(), CoreError> {
    let key = IdentityPublicKey::from_bytes(old_key);
    for (conversation, known) in self.cached_conversations()? {
      if !self.has_group(conversation)?
        || !self
          .group_or_error(conversation)?
          .holds_device_certified_by(convert::user(user), &key)?
      {
        continue;
      }
      let grace_ms = match known.kind {
        ConversationKind::Dm | ConversationKind::Group => 0,
        _ => CHANNEL_GRACE_MS,
      };
      let rank_ms = self.commit_delay_ms(conversation, DeviceId::from_snowflake(user.snowflake()))?;
      self.queue_pending(PendingChange::RemoveOldDevices {
        conversation_id: conversation,
        user_id: user,
        old_identity_key: Base64Bytes::new(old_key.to_vec()),
        not_before_ms: self.now_ms().saturating_add(grace_ms).saturating_add(rank_ms),
      })?;
    }
    Ok(())
  }

  /// Tries a due [`PendingChange::RemoveOldDevices`].
  pub(crate) async fn apply_old_device_removal(
    &mut self,
    change: &PendingChange,
  ) -> Result<PendingOutcome, CoreError> {
    let PendingChange::RemoveOldDevices {
      conversation_id,
      user_id,
      old_identity_key,
      not_before_ms,
    } = change
    else {
      return Ok(PendingOutcome::Done);
    };
    if self.now_ms() < *not_before_ms {
      return Ok(PendingOutcome::Later(change.clone()));
    }
    let (conversation, user) = (*conversation_id, *user_id);
    let Ok(old_key) = <[u8; 32]>::try_from(old_identity_key.as_slice()) else {
      return Ok(PendingOutcome::Done);
    };
    if roster_names(&self.workspace()?, user, &old_key) {
      // The owners put the key back since. Queued again if they take it off once more.
      return Ok(PendingOutcome::Done);
    }
    // Called off meanwhile: the old key is still the person's.
    let is_still_reset = self.account_data().retired_keys_of(user).contains(&old_key)
      || self
        .reset_book()?
        .resets
        .values()
        .any(|known| known.reset.user_id == user && known.reset.status != IdentityResetStatus::Withdrawn);
    if !is_still_reset || !self.has_group(conversation)? {
      return Ok(PendingOutcome::Done);
    }
    self.sync_mls(conversation).await?;
    self.remove_old_devices(conversation, user, &old_key).await?;
    Ok(PendingOutcome::Done)
  }

  /// Commits the removal of `user` from a group of this device while it holds one of the old
  /// devices.
  async fn remove_old_devices(
    &mut self,
    conversation: ConversationId,
    user: UserId,
    old_key: &[u8; 32],
  ) -> Result<(), CoreError> {
    let key = IdentityPublicKey::from_bytes(*old_key);
    if !self.has_group(conversation)?
      || !self
        .group_or_error(conversation)?
        .holds_device_certified_by(convert::user(user), &key)?
    {
      return Ok(());
    }
    let me = self.account.user_id;
    if user != me && !self.adds_others(conversation)? && !self.workspace()?.is_admin(me) {
      // A calendar somebody else shares: its owner removes them, and only a workspace owner or admin
      // besides (docs/calendar.md §5.4).
      return Ok(());
    }
    let action = MembershipAction::RemoveUser {
      user_id: convert::user(user),
    };
    self.commit_change(conversation, ChangeSource::Own(action)).await
  }

  /// Whether `user` sees nothing in `conversation` from before they were added: their encryption was
  /// reset (or their key replaced by hand) and it is no channel. Otherwise a malicious reset would
  /// be a way to read somebody's private conversations (e2ee.md §6.7.4). Goes by the server's list
  /// of resets too, verified or not: its word can only lower what is shared here. Members groups are
  /// read whole by whoever may join them.
  pub(crate) fn is_kept_from_past(
    &self,
    conversation: ConversationId,
    user: UserId,
  ) -> Result<bool, CoreError> {
    let is_reset = !self.account_data().retired_keys_of(user).is_empty()
      || self
        .reset_book()?
        .resets
        .values()
        .any(|known| known.reset.user_id == user && known.reset.status != IdentityResetStatus::Withdrawn);
    if !is_reset || self.joins_with_full_history(conversation)? {
      return Ok(false);
    }
    // The server may call a direct conversation a channel later; what this device saw first counts.
    let is_channel = self
      .cached_conversations()?
      .get(&conversation)
      .is_some_and(|known| known.kind == ConversationKind::Channel);
    Ok(!is_channel || self.is_pinned_direct(conversation)?)
  }

  /// The people whose devices of a replaced key are in the group, before a commit is read. Costs
  /// nothing on a device that never heard of a reset.
  pub(crate) fn people_with_old_devices(
    &mut self,
    conversation: ConversationId,
  ) -> Result<Vec<UserId>, CoreError> {
    let mut old_keys: Vec<(UserId, [u8; 32])> = Vec::new();
    let data = self.account_data();
    for user in data.retired_keys.keys().filter_map(|user| user.parse().ok()) {
      old_keys.extend(data.retired_keys_of(user).into_iter().map(|key| (user, key)));
    }
    let now = self.now_ms();
    for known in self.reset_book()?.resets.values() {
      let is_over = known
        .maybe_withdrawn_at_ms
        .is_some_and(|withdrawn_at| !is_within_grace(withdrawn_at, now));
      // Unverified until the removals were queued, which takes the verified notice.
      if known.are_removals_queued
        && !is_over
        && let Ok(notice) =
          serde_json::from_slice::<IdentityResetDocument>(known.reset.notice.payload.as_slice())
        && let Ok(key) = <[u8; 32]>::try_from(notice.old_identity_key.as_slice())
      {
        old_keys.push((known.reset.user_id, key));
      }
    }
    if old_keys.is_empty() || !self.has_group(conversation)? {
      return Ok(Vec::new());
    }
    let group = self.group_or_error(conversation)?;
    let mut people = Vec::new();
    for (user, key) in old_keys {
      if !people.contains(&user)
        && group.holds_device_certified_by(convert::user(user), &IdentityPublicKey::from_bytes(key))?
      {
        people.push(user);
      }
    }
    Ok(people)
  }

  /// Of `people`, whoever isn't in the group any more comes back: now if their new key is trusted
  /// already, else once it is.
  pub(crate) async fn note_old_devices_gone(
    &mut self,
    conversation: ConversationId,
    people: &[UserId],
  ) -> Result<(), CoreError> {
    if people.is_empty() || !self.has_group(conversation)? {
      return Ok(());
    }
    let present = self.group_users(conversation)?;
    for user in people.iter().copied().filter(|user| !present.contains(user)) {
      let mut book = self.reset_book()?;
      let is_waited_for = book.resets.values().any(|known| {
        known.reset.user_id == user
          && !known.is_settled
          && known.reset.status != IdentityResetStatus::Withdrawn
      });
      if is_waited_for {
        book.away.entry(user).or_default().insert(conversation);
        self.save_reset_book(&book)?;
      } else {
        self.queue_user_return(conversation, user).await?;
      }
    }
    Ok(())
  }

  fn reset_book(&self) -> Result<ResetBook, CoreError> {
    Ok(records::get_json(&self.store, Table::Account, BOOK_KEY)?.unwrap_or_default())
  }

  fn save_reset_book(&self, book: &ResetBook) -> Result<(), CoreError> {
    records::put_json(&self.store, Table::Account, BOOK_KEY, book)
  }
}

/// What an admin's device does.
impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// One step of an admin in the console.
  pub async fn identity_reset_step(&mut self, step: IdentityResetStep) -> Result<(), CoreError> {
    match step {
      IdentityResetStep::Refresh => self.refresh_identity_resets().await,
      IdentityResetStep::Reset { user_id } => self.reset_encryption(user_id).await,
      IdentityResetStep::Withdraw { user_id } => self.withdraw_encryption_reset(user_id).await,
      IdentityResetStep::Confirm { user_id, code } => self.confirm_encryption_reset(user_id, &code).await,
    }
  }

  /// Resets `user`'s encryption, or carries an interrupted reset on: takes an admin off the roster
  /// (their old key must not act as one), has the server lock the devices out, signs the removal
  /// from every channel, then has the server delete the keys. A channel that fails leaves the keys
  /// in place; resetting again finishes it.
  pub async fn reset_encryption(&mut self, user: UserId) -> Result<(), CoreError> {
    self.sync_workspace().await?;
    self.refresh_identity_resets().await?;
    self.ensure_may_reset(user)?;
    let (reset_id, old_key) = match self.open_reset_of(user, IdentityResetStatus::Removing)? {
      Some(open) => {
        self.take_off_roster_for_reset(user).await?;
        let notice: IdentityResetDocument = serde_json::from_slice(open.notice.payload.as_slice())
          .map_err(|error| CoreError::Corrupt(error.to_string()))?;
        let old_key = <[u8; 32]>::try_from(notice.old_identity_key.as_slice())
          .map_err(|_| CoreError::Corrupt("the notice of a reset names no identity key".into()))?;
        (open.reset_id, old_key)
      },
      None => self.start_encryption_reset(user).await?,
    };
    let mut maybe_failure = None;
    for channel in self.api.admin_channels_of(user).await? {
      if let Err(error) = self.sign_old_device_removal(channel, user, &old_key).await {
        tracing::warn!(conversation_id = %channel, %error, "a reset person's removal from a channel failed");
        maybe_failure.get_or_insert(error);
      }
    }
    if let Some(failure) = maybe_failure {
      return Err(failure);
    }
    self.api.finish_identity_reset(user, reset_id).await?;
    self.refresh_identity_resets().await
  }

  /// Calls a reset off that didn't delete the keys yet. The sessions and devices that ended stay
  /// ended; the person signs in again and opens their key bag.
  pub async fn withdraw_encryption_reset(&mut self, user: UserId) -> Result<(), CoreError> {
    self.refresh_identity_resets().await?;
    self.ensure_may_reset(user)?;
    let open = self
      .open_reset_of(user, IdentityResetStatus::Removing)?
      .ok_or(IdentityResetRefusal::NotOpen)?;
    self.api.withdraw_identity_reset(user, open.reset_id).await?;
    self.refresh_identity_resets().await
  }

  /// Confirms the key `user` enrolled with after a reset, by the code they read out.
  pub async fn confirm_encryption_reset(&mut self, user: UserId, code: &str) -> Result<(), CoreError> {
    self.sync_workspace().await?;
    self.refresh_identity_resets().await?;
    self.ensure_may_reset(user)?;
    let reset = self
      .open_reset_of(user, IdentityResetStatus::Enrolled)?
      .ok_or(IdentityResetRefusal::NotOpen)?;
    let new_key = new_key_of(&reset).ok_or(IdentityResetRefusal::NotOpen)?;
    if !IdentityPublicKey::from_bytes(new_key).has_comparison_code(code) {
      return Err(IdentityResetRefusal::CodeMismatch.into());
    }
    let workspace = self.workspace()?;
    let facts = self.verify_reset(&reset, &workspace).await?;
    // What the admins signed, or, once whoever started it is no admin any more, the key this device
    // trusted for the person all along.
    let maybe_pinned = records::pinned_identity(&self.store, user)?
      .map(|pinned| pinned.public_key)
      .filter(|pinned| *pinned != new_key);
    let old_key = facts
      .maybe_noticed_key
      .or(maybe_pinned)
      .or_else(|| facts.replaced.first().copied())
      .ok_or(IdentityResetRefusal::KeyNotTrusted)?;
    let document = IdentityConfirmationDocument {
      reset_id: reset.reset_id,
      user_id: user,
      old_identity_key: Base64Bytes::new(old_key.to_vec()),
      new_identity_key: Base64Bytes::new(new_key.to_vec()),
    };
    let request = ConfirmIdentityResetRequest {
      confirmation: self.sign_reset_document(WorkspaceLog::IdentityConfirmation, &document)?,
    };
    self
      .api
      .confirm_identity_reset(user, reset.reset_id, &request)
      .await?;
    self.refresh_identity_resets().await
  }

  async fn refresh_identity_resets(&mut self) -> Result<(), CoreError> {
    self.identity_resets.is_stale = true;
    self.identity_resets.maybe_retry_at_ms = None;
    self.read_and_judge_resets().await
  }

  /// The rules every member's device checks the signatures by, so nothing is signed in vain.
  fn ensure_may_reset(&self, user: UserId) -> Result<(), CoreError> {
    let me = self.account.user_id;
    let workspace = self.workspace()?;
    let is_on_roster = workspace.is_admin(user);
    if user == me
      || !self.is_fresh_admin(&workspace, me)
      || (is_on_roster && !self.is_verified_owner(&workspace))
    {
      return Err(IdentityResetRefusal::NotAllowed.into());
    }
    Ok(())
  }

  fn open_reset_of(
    &self,
    user: UserId,
    status: IdentityResetStatus,
  ) -> Result<Option<IdentityResetResponse>, CoreError> {
    Ok(
      self
        .reset_book()?
        .resets
        .into_values()
        .map(|known| known.reset)
        .filter(|reset| reset.user_id == user && reset.status == status)
        .max_by_key(|reset| reset.started_at.0),
    )
  }

  /// An owner's or admin's old key loses the role first. Not an edit by hand: with a new key and a
  /// token of the provider the role comes back by itself (e2ee.md §3.1.3).
  async fn take_off_roster_for_reset(&mut self, user: UserId) -> Result<(), CoreError> {
    let state = self.workspace()?;
    if !state.roster.members.iter().any(|member| member.user_id == user) {
      return Ok(());
    }
    let floor = self.newest_provider_time();
    let mut document = state.roster.clone();
    document.members.retain(|member| member.user_id != user);
    let maybe_mark = state.provider_marks.get(&user);
    document.provider_marks.insert(
      user,
      ProviderMark {
        maybe_subject: maybe_mark.and_then(|mark| mark.maybe_subject.clone()),
        issued_at: maybe_mark.map_or(floor, |mark| mark.issued_at.max(floor)),
        maybe_by_hand: None,
      },
    );
    let change = AutomaticChange {
      user_id: user,
      change: AutomaticChangeKind::Removed,
      basis: AutomaticBasis::EncryptionReset,
      maybe_issued_at: None,
    };
    self.append_roster_automatically(document, vec![change]).await
  }

  /// Takes an admin off the roster, signs the notice and has the server lock the person's devices
  /// out. What refuses the reset is checked first, so a refusal costs nobody their role.
  async fn start_encryption_reset(&mut self, user: UserId) -> Result<(IdentityResetId, [u8; 32]), CoreError> {
    let published = self
      .api
      .identity_key(user)
      .await?
      .ok_or(IdentityResetRefusal::NothingToReset)?;
    self.pin_identities([user]).await?;
    self
      .note_published_key(user, published.public_key.as_slice())
      .await?;
    let pinned = records::pinned_identity(&self.store, user)?
      .filter(|pinned| pinned.maybe_changed_to.is_none())
      .ok_or(IdentityResetRefusal::KeyNotTrusted)?;
    self.take_off_roster_for_reset(user).await?;
    let (reset_id, notice) = self.sign_reset_notice(user, pinned.public_key)?;
    let request = StartIdentityResetRequest { notice };
    self.api.start_identity_reset(user, &request).await?;
    // Known here before the removals: this device may be the only one to bring the person back.
    self.refresh_identity_resets().await?;
    Ok((reset_id, pinned.public_key))
  }

  /// The notice that gives up `old_key`. Checks nothing: public only for tests of what others make of
  /// a notice this admin may not sign.
  #[doc(hidden)]
  pub fn sign_reset_notice(
    &self,
    user: UserId,
    old_key: [u8; 32],
  ) -> Result<(IdentityResetId, SignedResetDocument), CoreError> {
    let mut id = [0u8; 16];
    OsRng.fill_bytes(&mut id);
    let reset_id = IdentityResetId::from_bytes(id);
    let document = IdentityResetDocument {
      reset_id,
      user_id: user,
      old_identity_key: Base64Bytes::new(old_key.to_vec()),
      roster_version: self.workspace()?.roster.version,
      signed_at_ms: self.server_now_ms(),
    };
    let notice = self.sign_reset_document(WorkspaceLog::IdentityReset, &document)?;
    Ok((reset_id, notice))
  }

  /// This admin's removal of the old devices from one channel: committed where this device is in the
  /// group, else signed for the members to commit. Signed again after an interruption, a removal
  /// finds nobody left and changes nothing. The membership on the server stays.
  async fn sign_old_device_removal(
    &mut self,
    channel: ConversationId,
    user: UserId,
    old_key: &[u8; 32],
  ) -> Result<(), CoreError> {
    if self.has_group(channel)? {
      return self.remove_old_devices(channel, user, old_key).await;
    }
    let action = MembershipAction::RemoveUser {
      user_id: convert::user(user),
    };
    self.post_admin_change(channel, action).await.map(|_| ())
  }

  fn sign_reset_document<T: Serialize>(
    &self,
    log: WorkspaceLog,
    document: &T,
  ) -> Result<SignedResetDocument, CoreError> {
    let payload = serde_json::to_vec(document).map_err(|error| CoreError::Corrupt(error.to_string()))?;
    let signature = sign_log_entry(
      &self.account.device,
      &self.account.certificate,
      log,
      IDENTITY_RESET_FORMAT,
      &payload,
    )?;
    Ok(SignedResetDocument {
      payload: Base64Bytes::new(payload),
      signature: Base64Bytes::new(signature),
    })
  }
}

/// Whether a reset heard to be called off at `withdrawn_at_ms` is recent. A clock set back since
/// then ends it, too.
fn is_within_grace(withdrawn_at_ms: i64, now_ms: i64) -> bool {
  (0..=WITHDRAWN_GRACE_MS).contains(&now_ms.saturating_sub(withdrawn_at_ms))
}

/// Whether the verified roster names `key` as `user`'s.
fn roster_names(workspace: &WorkspaceState, user: UserId, key: &[u8; 32]) -> bool {
  workspace.roster_identities().get(&user) == Some(key)
}

fn new_key_of(reset: &IdentityResetResponse) -> Option<[u8; 32]> {
  if reset.status != IdentityResetStatus::Enrolled {
    return None;
  }
  <[u8; 32]>::try_from(reset.maybe_new_key.as_ref()?.public_key.as_slice()).ok()
}

/// How many admins the signed policy asks to confirm a new key; one without a policy.
fn required_confirmations(workspace: &WorkspaceState) -> usize {
  workspace
    .policy
    .maybe_encryption_reset
    .unwrap_or_default()
    .confirmations()
}

/// The reset as the console shows it; `None` for a state this version doesn't know.
fn open_reset(
  reset: &IdentityResetResponse,
  facts: &ResetFacts,
  workspace: &WorkspaceState,
) -> Option<OpenIdentityReset> {
  if !matches!(
    reset.status,
    IdentityResetStatus::Removing | IdentityResetStatus::Waiting | IdentityResetStatus::Enrolled
  ) {
    return None;
  }
  Some(OpenIdentityReset {
    reset_id: reset.reset_id,
    user_id: reset.user_id,
    status: reset.status.clone(),
    started_at: reset.started_at,
    confirmed_by: facts.confirmed_by.iter().copied().collect(),
    confirmations_required: u8::try_from(required_confirmations(workspace)).unwrap_or(u8::MAX),
  })
}
