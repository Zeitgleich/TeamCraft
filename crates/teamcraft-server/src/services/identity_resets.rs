//! Resetting a person's encryption (e2ee.md §6.7, admin.md §3.2.7): the server locks the old devices
//! out, keeps what admins sign and deletes the keys. It decides nothing about the new key: clients
//! judge the signatures themselves. What is checked here keeps out junk that would fail there.

use serde_json::json;
use teamcraft_crypto::identity::IdentityPublicKey;
use teamcraft_crypto::ids as crypto;
use teamcraft_crypto::membership::IdentityDirectory;
use teamcraft_crypto::workspace::{WorkspaceLog, verify_log_entry};
use teamcraft_db::{IdentityReset, NewIdentityReset, ResetStepOutcome, SignedDocumentRow, StartResetOutcome};
use teamcraft_proto::{
  Base64Bytes, ConfirmIdentityResetRequest, DeviceId, GatewayEvent, IDENTITY_RESET_FORMAT,
  IDENTITY_RESETS_PAGE_SIZE, Id as _, IdentityConfirmationDocument, IdentityResetDocument, IdentityResetId,
  IdentityResetResponse, IdentityResetStatus, ListIdentityResetsQuery, ListIdentityResetsResponse,
  Permission, ResetIdentityKey, SignedResetDocument, StartIdentityResetRequest, Target, UserId, UserKind,
};

use super::access::{is_guest, require};
use super::admin::ensure_may_act_on;
use super::audit::{self, Target as AuditTarget};
use super::convert::unix_millis;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

/// Generous for the documents and a device certificate with its signature.
const MAX_DOCUMENT_BYTES: usize = 4096;

/// Starts a reset: the person's devices and sessions end now, the keys stay until [`finish`].
pub async fn start(
  state: &AppState,
  caller: &AuthenticatedUser,
  user: UserId,
  request: StartIdentityResetRequest,
) -> Result<(), ApiError> {
  ensure_may_reset(state, caller, user).await?;
  let notice: IdentityResetDocument =
    signed_by_caller(state, caller, &request.notice, WorkspaceLog::IdentityReset).await?;
  if notice.user_id != user {
    return Err(ApiError::InvalidRequest("the notice names somebody else".into()));
  }
  let outcome = state
    .database
    .start_identity_reset(&NewIdentityReset {
      reset_id: &id_bytes(notice.reset_id),
      user_id: user,
      old_key: notice.old_identity_key.as_slice(),
      payload: request.notice.payload.as_slice(),
      signature: request.notice.signature.as_slice(),
    })
    .await?;
  match outcome {
    StartResetOutcome::Started { revoked } => {
      lock_out(state, user, &revoked).await?;
      announce(state);
      record(state, caller, "encryption_reset_started", user, notice.reset_id).await
    },
    // The answer was lost; the audit log has it. The sessions end again, in case that failed.
    StartResetOutcome::AlreadyStarted => {
      state.hub.revoke_user(user);
      Ok(())
    },
    StartResetOutcome::OtherKey | StartResetOutcome::AlreadyWaiting => Err(ApiError::EncryptionResetChanged),
  }
}

/// The removals from the groups are signed: deletes the person's keys.
pub async fn finish(
  state: &AppState,
  caller: &AuthenticatedUser,
  user: UserId,
  reset: IdentityResetId,
) -> Result<(), ApiError> {
  ensure_may_reset(state, caller, user).await?;
  let outcome = state
    .database
    .finish_identity_reset(user, &id_bytes(reset))
    .await?;
  if is_new(outcome)? {
    announce(state);
    record(state, caller, "encryption_reset_finished", user, reset).await?;
  }
  Ok(())
}

/// Calls a reset off that didn't delete the keys yet.
pub async fn withdraw(
  state: &AppState,
  caller: &AuthenticatedUser,
  user: UserId,
  reset: IdentityResetId,
) -> Result<(), ApiError> {
  ensure_may_reset(state, caller, user).await?;
  let outcome = state
    .database
    .withdraw_identity_reset(user, &id_bytes(reset))
    .await?;
  if is_new(outcome)? {
    announce(state);
    record(state, caller, "encryption_reset_withdrawn", user, reset).await?;
  }
  Ok(())
}

/// An admin compared the new key with the person and vouches for it.
pub async fn confirm(
  state: &AppState,
  caller: &AuthenticatedUser,
  user: UserId,
  reset: IdentityResetId,
  request: ConfirmIdentityResetRequest,
) -> Result<(), ApiError> {
  ensure_may_reset(state, caller, user).await?;
  let document: IdentityConfirmationDocument = signed_by_caller(
    state,
    caller,
    &request.confirmation,
    WorkspaceLog::IdentityConfirmation,
  )
  .await?;
  if document.user_id != user || document.reset_id != reset {
    return Err(ApiError::InvalidRequest(
      "the confirmation names another reset".into(),
    ));
  }
  let outcome = state
    .database
    .confirm_identity_reset(
      user,
      &id_bytes(reset),
      document.new_identity_key.as_slice(),
      caller.user.id,
      &SignedDocumentRow {
        payload: request.confirmation.payload.as_slice().to_vec(),
        signature: request.confirmation.signature.as_slice().to_vec(),
      },
    )
    .await?;
  if is_new(outcome)? {
    announce(state);
    record(state, caller, "encryption_reset_key_confirmed", user, reset).await?;
  }
  Ok(())
}

/// The resets of people the caller may see: everybody's for members, those they share a
/// conversation with for guests.
pub async fn list(
  state: &AppState,
  caller: &AuthenticatedUser,
  query: ListIdentityResetsQuery,
) -> Result<ListIdentityResetsResponse, ApiError> {
  let rows = state
    .database
    .list_identity_resets(
      query.maybe_after.unwrap_or(0),
      is_guest(caller).then_some(caller.user.id),
      i64::from(IDENTITY_RESETS_PAGE_SIZE),
    )
    .await?;
  let maybe_next = (rows.len() == IDENTITY_RESETS_PAGE_SIZE as usize)
    .then(|| rows.last().map(|row| row.revision))
    .flatten();
  Ok(ListIdentityResetsResponse {
    resets: rows.into_iter().map(response).collect::<Result<_, _>>()?,
    maybe_next,
  })
}

/// Refuses a new device or identity key of somebody whose encryption is being reset: while the old
/// devices are removed, a new one would be removed with them. Afterwards it takes a sign-in newer
/// than the reset, or a lost device whose session at the identity provider still runs could take the
/// account's new key.
pub async fn ensure_may_set_up(state: &AppState, caller: &AuthenticatedUser) -> Result<(), ApiError> {
  match state.database.latest_identity_reset(caller.user.id).await? {
    Some((IdentityResetStatus::Removing, _)) => Err(ApiError::EncryptionResetRunning),
    Some((_, started_at)) if caller.authenticated_at <= started_at.unix_timestamp() => {
      Err(ApiError::EncryptionResetSignIn)
    },
    Some(_) if caller.is_sign_in_time_guessed => {
      // Let through, or nobody of this provider could set up again (e2ee.md §6.7.3).
      tracing::warn!(user_id = %caller.user.id, "set up after an encryption reset without auth_time in the access token: a session from before the reset can't be told from a new sign-in");
      Ok(())
    },
    _ => Ok(()),
  }
}

/// Who resets whom: `manage_users`, by rank (admins and owners only by owners), never oneself, and
/// only accounts people sign in to.
async fn ensure_may_reset(
  state: &AppState,
  caller: &AuthenticatedUser,
  user: UserId,
) -> Result<(), ApiError> {
  require(state, caller, Permission::ManageUsers, &Target::Instance)?;
  if user == caller.user.id {
    return Err(ApiError::InvalidRequest(
      "nobody resets their own encryption: another admin does".into(),
    ));
  }
  let target = state
    .database
    .get_user(user)
    .await?
    .filter(|user| !user.is_deactivated)
    .ok_or_else(ApiError::user_not_found)?;
  if !matches!(target.kind, UserKind::Member | UserKind::Guest)
    || state.database.is_meeting_guest(user).await?
  {
    return Err(ApiError::InvalidRequest(
      "only accounts people sign in to can be reset".into(),
    ));
  }
  ensure_may_act_on(state, caller, user).await
}

/// Reads a document and checks that a device of the caller signed it.
async fn signed_by_caller<T: serde::de::DeserializeOwned>(
  state: &AppState,
  caller: &AuthenticatedUser,
  signed: &SignedResetDocument,
  log: WorkspaceLog,
) -> Result<T, ApiError> {
  let refused = |what: &str| ApiError::InvalidRequest(format!("the signed document {what}"));
  if signed.payload.len() > MAX_DOCUMENT_BYTES || signed.signature.len() > MAX_DOCUMENT_BYTES {
    return Err(refused("is too long"));
  }
  let key = state
    .database
    .get_identity_key(caller.user.id)
    .await?
    .and_then(|key| <[u8; 32]>::try_from(key.public_key).ok())
    .ok_or_else(ApiError::identity_key_not_found)?;
  let signer = OneSigner {
    user: crypto::UserId::new(
      u64::try_from(caller.user.id.snowflake().get())
        .map_err(|error| ApiError::Internal(error.to_string()))?,
    ),
    key: IdentityPublicKey::from_bytes(key),
  };
  verify_log_entry(
    signed.signature.as_slice(),
    log,
    IDENTITY_RESET_FORMAT,
    signed.payload.as_slice(),
    &signer,
  )
  .map_err(|_| refused("isn't signed by one of the caller's devices"))?;
  serde_json::from_slice(signed.payload.as_slice()).map_err(|_| refused("can't be read"))
}

/// Ends the person's connections and tells whoever shares a conversation with them which devices
/// are gone.
async fn lock_out(state: &AppState, user: UserId, revoked: &[DeviceId]) -> Result<(), ApiError> {
  state.hub.revoke_user(user);
  let audience = state.database.users_sharing_conversation(user).await?;
  for device in revoked {
    state.hub.publish(
      audience.iter().copied(),
      &GatewayEvent::DeviceRemove {
        user_id: user,
        device_id: *device,
      },
    );
  }
  Ok(())
}

/// Resets are rare and every client that has the person pinned needs them.
pub fn announce(state: &AppState) {
  state.hub.publish_all(&GatewayEvent::IdentityResetUpdate);
}

fn is_new(outcome: ResetStepOutcome) -> Result<bool, ApiError> {
  match outcome {
    ResetStepOutcome::Done => Ok(true),
    ResetStepOutcome::AlreadyDone => Ok(false),
    ResetStepOutcome::NotFound => Err(ApiError::identity_reset_not_found()),
    ResetStepOutcome::OtherState => Err(ApiError::EncryptionResetChanged),
  }
}

async fn record(
  state: &AppState,
  caller: &AuthenticatedUser,
  action: &str,
  user: UserId,
  reset: IdentityResetId,
) -> Result<(), ApiError> {
  audit::record(
    state,
    Some(caller.user.id),
    action,
    Some(AuditTarget::new("user", user)),
    &json!({"reset_id": reset.to_string()}),
  )
  .await
}

fn response(row: IdentityReset) -> Result<IdentityResetResponse, ApiError> {
  let reset_id = <[u8; 16]>::try_from(row.reset_id.as_slice())
    .map(IdentityResetId::from_bytes)
    .map_err(|_| ApiError::Internal("a stored reset ID has the wrong size".into()))?;
  Ok(IdentityResetResponse {
    reset_id,
    user_id: row.user_id,
    revision: row.revision,
    status: row.status,
    started_at: unix_millis(row.started_at),
    notice: signed_document(row.notice),
    confirmations: row.confirmations.into_iter().map(signed_document).collect(),
    maybe_new_key: row.maybe_new_key.map(|key| ResetIdentityKey {
      public_key: Base64Bytes::new(key),
      maybe_attestation: row.maybe_new_attestation,
    }),
  })
}

fn signed_document(row: SignedDocumentRow) -> SignedResetDocument {
  SignedResetDocument {
    payload: Base64Bytes::new(row.payload),
    signature: Base64Bytes::new(row.signature),
  }
}

fn id_bytes(id: IdentityResetId) -> [u8; 16] {
  *id.as_bytes()
}

/// The caller's identity key, as the only one that may have signed.
struct OneSigner {
  user: crypto::UserId,
  key: IdentityPublicKey,
}

impl IdentityDirectory for OneSigner {
  fn pinned_identity(&self, user: crypto::UserId) -> Option<IdentityPublicKey> {
    (user == self.user).then_some(self.key)
  }
}
