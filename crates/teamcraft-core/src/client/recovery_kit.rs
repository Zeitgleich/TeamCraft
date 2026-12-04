//! Making a recovery kit for an account that already has a backup (e2ee.md §6.5.7), in two uploads
//! so that a kit the user got always opens the backup, even when the setup never finishes:
//!
//! 1. [`Client::stage_recovery_key`], before the key is shown: the new key's wrap of the current
//!    backup key joins the wrap list, nothing leaves it. The wrap is marked unconfirmed in the
//!    account data; the next setup replaces it, so abandoned setups don't pile up wraps.
//! 2. [`Client::set_recovery_key`], once the user checked the kit: the kit stays, the legacy
//!    passphrase and every other kit leave the list.
//!
//! A page reload or app restart between the two (iOS restarts standalone web apps when the user
//! switches apps to save the file) leaves the old factors and the new kit, all of which open the
//! backup.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rand_core::OsRng;
use teamcraft_crypto::backup::{
  BackupKey, BackupKeyWrapper, RecoveryKeyWrapper, WrapMethod, WrappedBackupKey,
};
use teamcraft_crypto::ids as crypto;
use teamcraft_crypto::recovery_key::RecoveryKey;

use super::Client;
use super::enroll::{WrapsOnMerge, decode_wrapped_keys};
use crate::account_data::{AccountData, Stamped};
use crate::api::{ApiError, ServerApi};
use crate::convert;
use crate::error::CoreError;
use crate::store::LocalStore;

/// How often a wrap list change is made again on the newest key bag when another device of the
/// user uploaded in between (each attempt is one fetch and one upload).
const MAX_WRAP_CHANGE_ATTEMPTS: usize = 3;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Adds a wrap of the current backup key under `recovery_key`, the key of a kit being made, to
  /// the wrap list on the server (e2ee.md §6.5.4). Called before the kit is shown or saved: once
  /// this returns, the kit opens the backup whatever happens to the setup. The other factors stay;
  /// the wrap of an earlier setup that never finished is replaced. Calling it again with the same
  /// key keeps its wrap.
  pub async fn stage_recovery_key(&mut self, recovery_key: &RecoveryKey) -> Result<(), CoreError> {
    let wrapper = RecoveryKeyWrapper::new(recovery_key);
    self
      .change_wrap_list(|context, wraps, data| {
        let earlier = unconfirmed_kit_wraps(data);
        let mut kept = Vec::with_capacity(wraps.len() + 1);
        let mut maybe_own = None;
        for wrap in wraps {
          if wrap.method() != WrapMethod::RecoveryKey {
            kept.push(wrap);
          } else if maybe_own.is_none() && context.opens(&wrapper, &wrap) {
            maybe_own = Some(kit_wrap_id(&wrap));
            kept.push(wrap);
          } else if !earlier.contains(&kit_wrap_id(&wrap)) {
            // A confirmed kit (or one an older app made): only a finished setup removes it.
            kept.push(wrap);
          }
        }
        let own = match maybe_own {
          Some(id) => id,
          None => {
            let wrap = context.wrap(&wrapper)?;
            let id = kit_wrap_id(&wrap);
            kept.push(wrap);
            id
          },
        };
        data.maybe_unconfirmed_kit_wraps = Some(Stamped {
          value: vec![own],
          updated_at_ms: context.now_ms,
          is_removed: false,
        });
        Ok(kept)
      })
      .await
  }

  /// Makes `recovery_key`, the key of a kit the user saved and checked, the account's kit
  /// (e2ee.md §6.5.7): its wrap stays (or is added, if the setup's first upload didn't happen), the
  /// legacy passphrase's and every other kit's leave the list, so those stop opening the backup.
  /// The other factors (org, passkey) stay. The backup key itself doesn't change, so the user's
  /// other devices carry on.
  pub async fn set_recovery_key(&mut self, recovery_key: &RecoveryKey) -> Result<(), CoreError> {
    let wrapper = RecoveryKeyWrapper::new(recovery_key);
    self
      .change_wrap_list(|context, wraps, data| {
        let mut kept = Vec::with_capacity(wraps.len() + 1);
        let mut has_own = false;
        for wrap in wraps {
          match wrap.method() {
            WrapMethod::Passphrase => {},
            WrapMethod::RecoveryKey => {
              if !has_own && context.opens(&wrapper, &wrap) {
                has_own = true;
                kept.push(wrap);
              }
            },
            _ => kept.push(wrap),
          }
        }
        if !has_own {
          kept.push(context.wrap(&wrapper)?);
        }
        data.maybe_unconfirmed_kit_wraps = Some(Stamped {
          value: Vec::new(),
          updated_at_ms: context.now_ms,
          is_removed: false,
        });
        data.maybe_recovery_key_set_at = Some(context.now_ms);
        Ok(kept)
      })
      .await
  }

  /// Changes the wrap list (and the account data that goes with it) and uploads the key bag with
  /// it. When another device uploaded in between, `change` runs again on the newest bag and wraps,
  /// so nothing that device changed is lost (robustness.md, multi-device). On any other failure
  /// this device's copy goes back to what it was, so a change the server never took isn't
  /// uploaded later by a background sync.
  async fn change_wrap_list(
    &mut self,
    change: impl Fn(
      &WrapContext,
      Vec<WrappedBackupKey>,
      &mut AccountData,
    ) -> Result<Vec<WrappedBackupKey>, CoreError>,
  ) -> Result<(), CoreError> {
    let mut attempt = 1;
    loop {
      let before_wraps = self.wrapped_keys_blob().await?;
      let before_data = self.account_data();
      let context = WrapContext {
        user: convert::user(self.account.user_id),
        backup_key: self.account.backup_key(),
        now_ms: self.now_ms(),
      };
      let mut data = before_data.clone();
      let wraps = change(&context, decode_wrapped_keys(&before_wraps)?, &mut data)?;
      match self.upload_changed_wraps(&wraps, data).await {
        Ok(WrapUpload::Stored) => return Ok(()),
        Ok(WrapUpload::Conflict(_)) if attempt < MAX_WRAP_CHANGE_ATTEMPTS => {
          tracing::info!(
            attempt,
            "the key bag changed on another device; changing the wrap list again"
          );
          // Takes the other device's wraps and merges its account data; `change` runs on them.
          let remote = self.api.key_bag().await?;
          self.merge_key_bag(
            remote.encrypted_key_bag.as_slice(),
            remote.version,
            remote.wrapped_backup_keys.as_slice(),
            WrapsOnMerge::Adopt,
          )?;
          attempt += 1;
        },
        outcome => {
          self.store_wrapped_keys_blob(&before_wraps)?;
          self.update_account_data(|stored, _now| {
            *stored = before_data;
            true
          })?;
          return match outcome {
            Ok(WrapUpload::Conflict(error)) => Err(error.into()),
            Ok(WrapUpload::Stored) => Ok(()),
            Err(error) => Err(error),
          };
        },
      }
    }
  }

  /// Stores `wraps` and `data` on this device and uploads the key bag with them, once.
  async fn upload_changed_wraps(
    &mut self,
    wraps: &[WrappedBackupKey],
    data: AccountData,
  ) -> Result<WrapUpload, CoreError> {
    self.store_wrapped_keys(wraps)?;
    self.update_account_data(|stored, _now| {
      *stored = data;
      true
    })?;
    let request = self.key_bag_request().await?;
    match self.api.put_key_bag(&request.put).await {
      Ok(stored) => {
        self.note_key_bag_stored(request.sequence, stored.version)?;
        Ok(WrapUpload::Stored)
      },
      Err(error) if error.is_version_conflict() => Ok(WrapUpload::Conflict(error)),
      Err(error) => Err(error.into()),
    }
  }
}

/// What one upload of a changed wrap list did.
enum WrapUpload {
  Stored,
  /// Another device uploaded first (the server's compare-and-swap refused this one).
  Conflict(ApiError),
}

/// What a wrap list change needs from the account, taken fresh for every attempt (another device
/// may have rotated the backup key meanwhile, e2ee.md §6.6).
struct WrapContext {
  user: crypto::UserId,
  backup_key: BackupKey,
  now_ms: i64,
}

impl WrapContext {
  fn opens(&self, wrapper: &RecoveryKeyWrapper, wrap: &WrappedBackupKey) -> bool {
    wrapper.unwrap_key(self.user, wrap).is_ok()
  }

  fn wrap(&self, wrapper: &RecoveryKeyWrapper) -> Result<WrappedBackupKey, CoreError> {
    Ok(wrapper.wrap_key(self.user, &self.backup_key, &mut OsRng)?)
  }
}

/// Names a recovery-key wrap in the account data: its public parameters, which hold a random salt
/// of its own (e2ee.md §6.5.2), so no two wraps share them. Not secret: the server stores them.
pub(crate) fn kit_wrap_id(wrap: &WrappedBackupKey) -> String {
  STANDARD.encode(wrap.parameters())
}

fn unconfirmed_kit_wraps(data: &AccountData) -> Vec<String> {
  data
    .maybe_unconfirmed_kit_wraps
    .as_ref()
    .map(|stamped| stamped.value.clone())
    .unwrap_or_default()
}
