//! Saved items, drafts and saved searches (account data inside the key bag, e2ee.md §6.4).

use teamcraft_crypto::identity::{IdentityFingerprint, IdentityPublicKey};
use teamcraft_crypto::key_bag::EncryptedKeyBag;

use super::Client;
use super::enroll::WrapsOnMerge;
use teamcraft_proto::synced_settings::{SettingWrite, SettingsWritten, write_settings};
use teamcraft_proto::{Base64Bytes, ConversationId, Id, MessageId, Snowflake, UserId};

use crate::account_data::{AccountData, PinnedKey};
use crate::api::ServerApi;
use crate::convert;
use crate::error::CoreError;
use crate::read_state;
use crate::records;
use crate::store::{LocalStore, Table};
use crate::voice_played::PlayedVoices;

/// The decoded account data, kept next to the key bag for readers without the backup key (the UI).
pub(crate) const ACCOUNT_DATA_KEY: &str = "account_data";
/// How far ahead of this device the server's clock may put the start of the record of played voice
/// messages. The start never moves back, so a wrong clock must not end the marks for good.
const MAX_RECORD_LEAD_MS: i64 = 24 * 3_600_000;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// The user's saved items, drafts and saved searches as this device knows them.
  pub fn account_data(&self) -> AccountData {
    AccountData::from_bytes(self.account.key_bag.account_data()).unwrap_or_else(|error| {
      tracing::error!(%error, "account data in the key bag is unreadable");
      AccountData::default()
    })
  }

  /// Changes the account data; `change` returns whether anything changed. Uploaded with the key bag
  /// on the next sync round.
  pub fn update_account_data(
    &mut self,
    change: impl FnOnce(&mut AccountData, i64) -> bool,
  ) -> Result<(), CoreError> {
    let mut data = self.account_data();
    if !change(&mut data, self.now_ms()) {
      return Ok(());
    }
    self.store_account_data(&data)?;
    self.persist_keys()
  }

  /// Applies this device's writes to the synced settings (e2ee.md §6.4). They wait for upload like
  /// any account data, also across a restart, so a change made offline goes out later. What would
  /// break the size bound stays on this device and is reported; the rest is written.
  pub fn write_synced_settings(&mut self, writes: &[SettingWrite]) -> Result<(), CoreError> {
    let device = self.device_id();
    let mut written = SettingsWritten::default();
    self.update_account_data(|data, _now| {
      written = write_settings(&mut data.settings.entries, writes, device);
      written.is_changed
    })?;
    if written.is_changed {
      read_state::update_marks(&self.store, |marks| marks.settings += 1)?;
    }
    if written.refused.is_empty() {
      Ok(())
    } else {
      Err(CoreError::SettingsTooLarge {
        keys: written.refused,
      })
    }
  }

  /// Writes the decoded account data next to the key bag for readers without the backup key (the
  /// UI), as the key bag holds it now: after enrollment, before anything changed it.
  pub(crate) fn mirror_account_data(&mut self) -> Result<(), CoreError> {
    let data = self.account_data();
    self.store_account_data(&data)
  }

  /// Records that the recovery passphrase was set now (issue #410): in the account data, so the
  /// user's other devices learn it with the next key bag upload. Leaves the stored key bag alone
  /// (enrollment stores it with the account); [`Self::update_account_data`] does that otherwise.
  pub(crate) fn note_passphrase_set(&mut self) -> Result<(), CoreError> {
    let mut data = self.account_data();
    data.maybe_recovery_passphrase_set_at = Some(self.now_ms());
    self.store_account_data(&data)?;
    self.sync.is_key_bag_dirty = true;
    self.persist_sync()
  }

  /// The account's recovery kit was made now (e2ee.md §6.5.4), for Settings to show when.
  pub(crate) fn note_recovery_key_set(&mut self) -> Result<(), CoreError> {
    let mut data = self.account_data();
    data.maybe_recovery_key_set_at = Some(self.now_ms());
    self.store_account_data(&data)?;
    self.sync.is_key_bag_dirty = true;
    self.persist_sync()
  }

  /// Whether local key bag changes (content keys or account data) wait for upload.
  pub fn is_key_bag_dirty(&self) -> bool {
    self.sync.is_key_bag_dirty
  }

  /// Brings the account data up to date with the user's other devices: merges a newer key bag
  /// from the server, and uploads local changes.
  pub async fn sync_account_data(&mut self) -> Result<(), CoreError> {
    let _step = crate::timing::step("account_data_sync");
    // Boxed: rarely more than a store read, and it keeps every sync's future small.
    Box::pin(self.resume_backup_key_rotation()).await?;
    let remote = match self.read_ahead.key_bag.take() {
      Some(remote) => remote?,
      None => self.api.key_bag().await?,
    };
    if remote.version > self.sync.key_bag_version {
      self.merge_key_bag(
        remote.encrypted_key_bag.as_slice(),
        remote.version,
        remote.wrapped_backup_keys.as_slice(),
        WrapsOnMerge::Adopt,
      )?;
    }
    self.note_account_merged()?;
    self.note_server_clock()?;
    self.start_voice_record()?;
    self.share_trust_decisions()?;
    if self.sync.is_key_bag_dirty {
      self.upload_key_bag().await?;
    }
    Ok(())
  }

  /// This device knows what the account holds now, so settings may start following it: a device that
  /// hasn't merged yet can't tell an empty account from one it hasn't heard of.
  fn note_account_merged(&self) -> Result<(), CoreError> {
    if read_state::marks(&self.store)?.settings == 0 {
      read_state::update_marks(&self.store, |marks| marks.settings = 1)?;
    }
    Ok(())
  }

  /// Starts the record of played voice messages (issue #204) once the account is merged and no device
  /// keeps one: what was sent before now counts as played. By the server's clock, which made the
  /// messages' IDs.
  fn start_voice_record(&mut self) -> Result<(), CoreError> {
    let offset_ms = self
      .api
      .server_clock_offset_ms()
      .unwrap_or(0)
      .min(MAX_RECORD_LEAD_MS);
    self.update_account_data(|data, now_ms| {
      if data.maybe_voice_played.is_some() {
        return false;
      }
      let since = Snowflake::cursor_before(now_ms.saturating_add(offset_ms));
      data.maybe_voice_played = Some(PlayedVoices::starting_after(MessageId::from_snowflake(since)));
      true
    })
  }

  /// Tells the UI that the server refuses this device's key bag as too large. A failure to record it
  /// is only logged: the upload is tried again anyway.
  pub(crate) fn note_key_bag_refused(&self) {
    if let Err(error) = read_state::update_marks(&self.store, |marks| marks.key_bag_refused += 1) {
      tracing::warn!(%error, "the refused key bag could not be recorded");
    }
  }

  /// Compares the identity key the server shows for `user` with the one pinned here, and records a
  /// changed one for the user to decide on (e2ee.md §3); the pinned key stays in use. A key the admins
  /// vouched for after an encryption reset is no question for the user (§6.7.2), so the resets are
  /// read first, once per new key; the answer is that key if it is pinned now.
  pub(super) async fn note_published_key(
    &mut self,
    user: UserId,
    published: &[u8],
  ) -> Result<Option<[u8; 32]>, CoreError> {
    let Some(pinned) = records::pinned_identity(&self.store, user)? else {
      return Ok(None);
    };
    let published = identity_key_of(user, published)?;
    // What the owners signed for an owner or admin counts before any pin.
    let is_expected =
      published == pinned.public_key || self.workspace()?.roster_identities().get(&user) == Some(&published);
    if is_expected {
      if pinned.maybe_changed_to.is_some() {
        let entry = records::PinnedIdentity {
          maybe_changed_to: None,
          ..pinned
        };
        records::pin_identity(&self.store, user, &entry)?;
      }
      return Ok(None);
    }
    if pinned.maybe_changed_to == Some(published) || user == self.account.user_id {
      return Ok(None);
    }
    if !self.has_read_resets_again().await? {
      // Nobody's devices are let in by the new key meanwhile; the next look asks again.
      tracing::debug!(user_id = %user, "a changed identity key waits for the encryption resets");
      return Ok(None);
    }
    let Some(pinned) = records::pinned_identity(&self.store, user)? else {
      return Ok(None);
    };
    if pinned.public_key == published {
      return Ok(Some(published));
    }
    tracing::warn!(user_id = %user, "identity key changed on the server; keeping the pinned key");
    let entry = records::PinnedIdentity {
      maybe_changed_to: Some(published),
      ..pinned
    };
    records::pin_identity(&self.store, user, &entry)?;
    Ok(None)
  }

  /// Accepts the changed identity key of `user` that was shown as `shown_fingerprint`, after the user
  /// compared it: this device and, through the account data, the user's other devices use it from now
  /// on. The server may have shown another key since, which nobody compared: that one is refused.
  pub fn accept_identity_change(&mut self, user: UserId, shown_fingerprint: &str) -> Result<(), CoreError> {
    let is_shown = |key: &[u8; 32]| {
      shown_fingerprint
        .parse::<IdentityFingerprint>()
        .is_ok_and(|shown| IdentityPublicKey::from_bytes(*key).fingerprint() == shown)
    };
    let pinned = records::pinned_identity(&self.store, user)?.ok_or(CoreError::NotTheShownKey(user))?;
    if is_shown(&pinned.public_key) {
      // Accepted already, by a second click or on another device.
      return Ok(());
    }
    let new_key = pinned
      .maybe_changed_to
      .filter(is_shown)
      .ok_or(CoreError::NotTheShownKey(user))?;
    self.replace_pin(user, new_key, false)
  }

  /// Trusts `new_key` for `user` from now on instead of the pinned one, which is never pinned again.
  /// The old key's device list goes with it: it says nothing about the new key's devices.
  pub(crate) fn replace_pin(
    &mut self,
    user: UserId,
    new_key: [u8; 32],
    is_attested: bool,
  ) -> Result<(), CoreError> {
    let maybe_old = records::pinned_identity(&self.store, user)?;
    let entry = records::PinnedIdentity {
      public_key: new_key,
      maybe_changed_to: None,
      is_attested,
      maybe_attestation_checked_at_ms: None,
    };
    crate::store::write_group(&self.store, || {
      records::pin_identity(&self.store, user, &entry)?;
      self
        .store
        .delete(Table::DeviceLists, &user.to_string())
        .map_err(CoreError::from)
    })?;
    self.update_account_data(|data, now| {
      let mut is_changed = data.pin(user, new_key, now);
      if let Some(old) = maybe_old
        && old.public_key != new_key
      {
        is_changed |= data.retire_key(user, old.public_key);
      }
      is_changed
    })
  }

  /// Brings this device's pins and the account data's into line: decisions from the user's other
  /// devices win (they are the user's own), this device's new pins are added for the others.
  fn share_trust_decisions(&mut self) -> Result<(), CoreError> {
    let shared = self.account_data();
    let mut local = records::pinned_identities(&self.store)?;
    for (user, entry) in &mut local {
      if let Some(key) = shared.pinned_key(*user)
        && key != entry.public_key
      {
        entry.public_key = key;
        entry.maybe_changed_to = None;
        entry.is_attested = false;
        // Looked up for the other key: the server is asked again when this one is next needed.
        entry.maybe_attestation_checked_at_ms = None;
        records::pin_identity(&self.store, *user, entry)?;
        // Signed by the key before: the new key's is read when it is next needed.
        self.store.delete(Table::DeviceLists, &user.to_string())?;
      }
    }
    let workspace_root = self.workspace()?.maybe_root;
    self.update_account_data(|data, now| {
      let mut is_changed = false;
      for (user, entry) in &local {
        if data.pinned_key(*user).is_none() && entry.maybe_changed_to.is_none() {
          is_changed |= data.pin(*user, entry.public_key, now);
        }
      }
      if data.maybe_workspace_root.is_none()
        && let Some(root) = &workspace_root
      {
        data.maybe_workspace_root = Some(PinnedKey {
          user_id: root.user_id,
          public_key: Base64Bytes::new(root.identity_key.to_vec()),
        });
        is_changed = true;
      }
      is_changed
    })
  }

  /// Merges another device's key bag: content keys are added, account data entries take the newer
  /// side. A bag older than one this device saw is refused (security review B11).
  pub(crate) fn merge_key_bag(
    &mut self,
    encrypted: &[u8],
    version: u64,
    wrapped_keys: &[u8],
    wraps: WrapsOnMerge,
  ) -> Result<(), CoreError> {
    let _step = crate::timing::step("key_bag_merge");
    let encrypted = EncryptedKeyBag::from_bytes(encrypted)?;
    if encrypted.sequence() < self.sync.key_bag_sequence {
      return Err(CoreError::KeyBagRollback {
        seen: self.sync.key_bag_sequence,
        offered: encrypted.sequence(),
      });
    }
    let (decrypted, is_rotated) = self.open_key_bag(&encrypted, wrapped_keys)?;
    self.sync.key_bag_sequence = encrypted.sequence();
    // After another device rotated the backup key, this device's own wraps wrap the old one: it
    // takes the server's in any case (e2ee.md §6.6).
    if wraps == WrapsOnMerge::Adopt || is_rotated {
      self.store_wrapped_keys_blob(wrapped_keys)?;
    }
    let mut gained = Vec::new();
    for ring in decrypted.conversations() {
      // A device that joined by external commit takes the current key from a member, not from
      // a key bag that may predate the last key switch (#178).
      let conversation = convert::conversation_from_crypto(ring.conversation_id())?;
      let is_waiting = super::member_device::is_waiting_for_current_key(&self.store, conversation)?;
      let local = self.account.key_bag.ring_mut(ring.conversation_id());
      let known = local.len();
      for key in ring.keys() {
        local.insert(key.duplicate())?;
      }
      if local.len() > known {
        gained.push(conversation);
      }
      if local.current().is_none()
        && !is_waiting
        && let Some(current) = ring.current()
      {
        local.set_current(current.id())?;
      }
    }
    let remote_data = AccountData::from_bytes(decrypted.account_data())
      .map_err(|error| CoreError::Corrupt(error.to_string()))?;
    if remote_data.settings.opaque_count() > 0 {
      // Kept for whoever can read them; the keys and pins in this bag go on as usual.
      tracing::warn!(
        count = remote_data.settings.opaque_count(),
        "the key bag holds synced settings this version can't read"
      );
    }
    let mut data = self.account_data();
    let settings_before = data.settings.entries.clone();
    let calendar_reminders_before = data.calendar_reminders.clone();
    let reminders_before = data.reminders.clone();
    data.merge(&remote_data, self.now_ms());
    self.store_account_data(&data)?;
    if data.settings.entries != settings_before {
      // The calendar settings are among them (hidden calendars, docs/calendar.md §10.4).
      read_state::update_marks(&self.store, |marks| {
        marks.settings += 1;
        marks.calendars += 1;
        marks.calendar_reminders += 1;
      })?;
    }
    if data.reminders != reminders_before {
      read_state::update_marks(&self.store, |marks| marks.reminders += 1)?;
    }
    if data.calendar_reminders != calendar_reminders_before {
      // Another device dismissed, snoozed or chose reminders (docs/calendar.md §8.1).
      read_state::update_marks(&self.store, |marks| marks.calendar_reminders += 1)?;
    }
    // Removals another device of the user saw count here before the next message is decrypted.
    self.apply_shared_removals()?;
    // Entries the other device didn't have yet still need an upload.
    if data != remote_data {
      self.sync.is_key_bag_dirty = true;
    }
    self.sync.key_bag_version = version;
    records::save_key_bag(&self.store, &self.account)?;
    self.persist_sync()?;
    self.retry_with_new_keys(&gained);
    if is_rotated && wraps == WrapsOnMerge::KeepOwn {
      // The caller's new wraps were made for the old key and are gone; it asks the user again.
      return Err(CoreError::BackupKeyRotated);
    }
    Ok(())
  }

  /// Tries the parked messages of the conversations whose key ring gained keys in a merge, so
  /// messages waiting for a key the user's other devices had fill in now, not at the conversation's
  /// next catch-up (issue #888). Only those conversations, and only when something is parked there.
  /// A failure is logged: the merge is stored, and the next catch-up tries again.
  fn retry_with_new_keys(&mut self, conversations: &[ConversationId]) {
    for conversation in conversations {
      if let Err(error) = self.retry_undecrypted(*conversation) {
        tracing::warn!(conversation_id = %conversation, %error, "parked messages not tried again after a key bag merge");
      }
    }
  }

  fn store_account_data(&mut self, data: &AccountData) -> Result<(), CoreError> {
    let bytes = data
      .to_bytes()
      .map_err(|error| CoreError::Corrupt(error.to_string()))?;
    self.account.key_bag.set_account_data(bytes);
    records::put_json(&self.store, Table::Account, ACCOUNT_DATA_KEY, data)
  }
}

/// The account data as last stored by the engine (for readers without the key bag).
pub fn stored_account_data(store: &impl LocalStore) -> Result<AccountData, CoreError> {
  let _step = crate::timing::step("account_data_read");
  Ok(records::get_json(store, Table::Account, ACCOUNT_DATA_KEY)?.unwrap_or_default())
}

/// The identity key of `user` as the server sent it.
pub(super) fn identity_key_of(user: UserId, bytes: &[u8]) -> Result<[u8; 32], CoreError> {
  bytes
    .try_into()
    .map_err(|_| CoreError::Corrupt(format!("identity key of {user} has the wrong size")))
}
