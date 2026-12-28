//! Asking back into a group, and answering such a request.

use super::REJOIN_REQUEST_MAGIC;
use crate::api::ServerApi;
use crate::client::Client;
use crate::client::workspace::PendingChange;
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::retry::RetryPolicy;
use crate::retry::millis;
use crate::store::LocalStore;
use crate::store::Table;
use rand_core::OsRng;
use teamcraft_crypto::mls::GroupMember;
use teamcraft_crypto::mls::RejoinRequest;
use teamcraft_crypto::mls::SignedRejoinRequest;
use teamcraft_proto::Base64Bytes;
use teamcraft_proto::ClaimKeyPackagesRequest;
use teamcraft_proto::ConversationId;
use teamcraft_proto::DeviceId;
use teamcraft_proto::Id;
use teamcraft_proto::MlsMessageKind;
use teamcraft_proto::PostMlsMessageRequest;
use teamcraft_proto::UserId;

/// Key prefix of [`ReaddedRecord`]s in the applied changes.
const READDED_PREFIX: &str = "readded/";

/// That this device asked to be added back to a group, and when.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct RejoinRecord {
  pub(super) requested_at_ms: i64,
  /// Requests of a device without a group (a welcome it couldn't join) so far: each doubles the
  /// wait before the next, up to `rejoin_retry_max`.
  #[serde(default)]
  pub(super) attempts: u32,
}

/// When a device was last added back to a group, in server time (the commit's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ReaddedRecord {
  at_ms: i64,
}

/// Where this device notes that it asked to be added back to a group.
pub(crate) fn rejoin_key(conversation: ConversationId) -> String {
  format!("rejoin/{conversation}")
}

/// Where a member notes when another device was last added back to the conversation's group.
fn readded_key(conversation: ConversationId, device: DeviceId) -> String {
  format!("{READDED_PREFIX}{conversation}/{device}")
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// This device fell out of the group: it asks the members, with a request it signs, to add it
  /// back (e2ee.md §4.6). It keeps its old group until the welcome comes, and asks again after
  /// [`ClientSettings::rejoin_retry`] if none does.
  ///
  /// [`ClientSettings::rejoin_retry`]: crate::client::ClientSettings::rejoin_retry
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
  pub(super) fn rejoin_wait_ms(&self, attempts: u32) -> i64 {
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
          match crate::client::workspace::current_epoch_of(&error) {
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

  pub(crate) fn has_requested_rejoin(&self, conversation: ConversationId) -> Result<bool, CoreError> {
    Ok(
      records::get_json::<RejoinRecord>(&self.store, Table::AppliedChanges, &rejoin_key(conversation))?
        .is_some(),
    )
  }

  /// Queues adding back a device that asked for it, if its request checks out here and the device
  /// wasn't added back within `rejoin_cooldown` before the request (server times, issue #149).
  pub(super) async fn note_rejoin_request(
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
  pub(super) fn note_device_readded(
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
}
