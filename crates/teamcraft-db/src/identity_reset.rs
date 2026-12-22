//! Resets of a person's encryption (e2ee.md §6.7). Every step is one transaction and can be asked
//! for again; the signed documents are opaque here.

use teamcraft_proto::{DeviceId, IdentityResetStatus, UserId};
use time::OffsetDateTime;

use crate::database::Database;
use crate::error::DbError;
use crate::ids::{from_db, to_db};

/// Serializes the changes of all resets, so a reader never sees a revision before a lower one.
const IDENTITY_RESETS_LOCK: i64 = 0x7463_7265_7365_7473;

/// A document as an admin's device signed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedDocumentRow {
  pub payload: Vec<u8>,
  pub signature: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct IdentityReset {
  pub reset_id: Vec<u8>,
  pub user_id: UserId,
  pub revision: u64,
  pub status: IdentityResetStatus,
  pub started_at: OffsetDateTime,
  pub old_key: Vec<u8>,
  pub notice: SignedDocumentRow,
  pub confirmations: Vec<SignedDocumentRow>,
  pub maybe_new_key: Option<Vec<u8>>,
  pub maybe_new_attestation: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct NewIdentityReset<'a> {
  pub reset_id: &'a [u8],
  pub user_id: UserId,
  pub old_key: &'a [u8],
  pub payload: &'a [u8],
  pub signature: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartResetOutcome {
  /// Under way; with the devices this call revoked.
  Started { revoked: Vec<DeviceId> },
  /// This very reset was started before.
  AlreadyStarted,
  /// The person has no identity key, or another one than the notice gives up.
  OtherKey,
  /// Another reset already deleted the keys; the person only has to sign in.
  AlreadyWaiting,
}

/// What a step on an existing reset did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetStepOutcome {
  Done,
  /// It was done before: nothing changed.
  AlreadyDone,
  NotFound,
  /// The reset is at another point, or it is about another key.
  OtherState,
}

impl Database {
  /// Locks the person's devices out: they are revoked, with their key packages, push registrations
  /// and sessions. A reset another admin started and didn't finish is replaced by this one.
  pub async fn start_identity_reset(&self, new: &NewIdentityReset<'_>) -> Result<StartResetOutcome, DbError> {
    let user = to_db(new.user_id);
    let mut tx = self.pool().begin().await?;
    lock(&mut tx).await?;
    let is_known = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM identity_resets WHERE reset_id = $1 AND user_id = $2) AS "known!""#,
      new.reset_id,
      user,
    )
    .fetch_one(&mut *tx)
    .await?;
    if is_known {
      return Ok(StartResetOutcome::AlreadyStarted);
    }
    let is_waiting = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM identity_resets WHERE user_id = $1 AND status = 'waiting') AS "waiting!""#,
      user,
    )
    .fetch_one(&mut *tx)
    .await?;
    if is_waiting {
      return Ok(StartResetOutcome::AlreadyWaiting);
    }
    let maybe_key = sqlx::query_scalar!(
      "SELECT public_key FROM identity_keys WHERE user_id = $1 AND revoked_at IS NULL FOR UPDATE",
      user,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if maybe_key.as_deref() != Some(new.old_key) {
      return Ok(StartResetOutcome::OtherKey);
    }
    let revision = next_revision(&mut tx).await?;
    sqlx::query!(
      "UPDATE identity_resets SET status = 'withdrawn', revision = $2 WHERE user_id = $1 AND status = 'removing'",
      user,
      revision,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      r#"INSERT INTO identity_resets
           (reset_id, user_id, status, revision, old_key, notice_payload, notice_signature)
         VALUES ($1, $2, 'removing', $3, $4, $5, $6)"#,
      new.reset_id,
      user,
      revision + 1,
      new.old_key,
      new.payload,
      new.signature,
    )
    .execute(&mut *tx)
    .await?;
    let revoked = sqlx::query_scalar!(
      "UPDATE devices SET revoked_at = now(), push_provider = NULL, push_token = NULL, push_key = NULL
       WHERE user_id = $1 AND revoked_at IS NULL RETURNING id",
      user,
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
      "DELETE FROM key_packages WHERE device_id IN (SELECT id FROM devices WHERE user_id = $1)",
      user,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM push_retries WHERE user_id = $1", user)
      .execute(&mut *tx)
      .await?;
    sqlx::query!(
      r#"DELETE FROM session_activity s USING users u
         WHERE u.id = $1
           AND ((s.issuer = u.oidc_issuer AND s.subject = u.oidc_subject)
             OR (s.issuer = $2 AND s.subject = $1::bigint::text))"#,
      user,
      crate::local_account::LOCAL_ISSUER,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StartResetOutcome::Started {
      revoked: revoked.into_iter().map(from_db).collect::<Result<_, _>>()?,
    })
  }

  /// Deletes the person's keys and what only they opened: from here on the next sign-in enrolls anew.
  pub async fn finish_identity_reset(
    &self,
    user: UserId,
    reset_id: &[u8],
  ) -> Result<ResetStepOutcome, DbError> {
    let id = to_db(user);
    let mut tx = self.pool().begin().await?;
    lock(&mut tx).await?;
    match status_of(&mut tx, id, reset_id).await?.as_deref() {
      None => return Ok(ResetStepOutcome::NotFound),
      Some("removing") => {},
      Some("waiting" | "enrolled") => return Ok(ResetStepOutcome::AlreadyDone),
      Some(_) => return Ok(ResetStepOutcome::OtherState),
    }
    // Also a device whose registration was under way when the reset started.
    sqlx::query_scalar!(
      "UPDATE devices SET revoked_at = now(), push_provider = NULL, push_token = NULL, push_key = NULL
       WHERE user_id = $1 AND revoked_at IS NULL RETURNING id",
      id,
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
      "UPDATE identity_keys SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
      id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM key_bags WHERE user_id = $1", id)
      .execute(&mut *tx)
      .await?;
    sqlx::query!("DELETE FROM device_lists WHERE user_id = $1", id)
      .execute(&mut *tx)
      .await?;
    sqlx::query!("DELETE FROM org_recovery_requests WHERE user_id = $1", id)
      .execute(&mut *tx)
      .await?;
    // Sealed to the revoked devices: nobody can open them any more.
    sqlx::query!("DELETE FROM org_recovery_shares WHERE admin_id = $1", id)
      .execute(&mut *tx)
      .await?;
    // A legal hold on the person keeps what they wrote, readable or not (admin.md §3.14).
    sqlx::query!(
      r#"DELETE FROM scheduled_messages WHERE user_id = $1
           AND NOT EXISTS (SELECT 1 FROM legal_hold_people WHERE user_id = $1)"#,
      id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      r#"DELETE FROM calendars WHERE owner_user_id = $1 AND protection = 'encrypted'
           AND NOT EXISTS (SELECT 1 FROM legal_hold_people WHERE user_id = $1 AND NOT direct_only)"#,
      id
    )
    .execute(&mut *tx)
    .await?;
    set_status(&mut tx, reset_id, "waiting").await?;
    tx.commit().await?;
    Ok(ResetStepOutcome::Done)
  }

  /// Calls the reset off while the keys are still there. The devices stay revoked.
  pub async fn withdraw_identity_reset(
    &self,
    user: UserId,
    reset_id: &[u8],
  ) -> Result<ResetStepOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    lock(&mut tx).await?;
    match status_of(&mut tx, to_db(user), reset_id).await?.as_deref() {
      None => return Ok(ResetStepOutcome::NotFound),
      Some("removing") => {},
      Some("withdrawn") => return Ok(ResetStepOutcome::AlreadyDone),
      Some(_) => return Ok(ResetStepOutcome::OtherState),
    }
    set_status(&mut tx, reset_id, "withdrawn").await?;
    tx.commit().await?;
    Ok(ResetStepOutcome::Done)
  }

  /// Stores an admin's confirmation of the key the person enrolled with, if that is `new_key`.
  pub async fn confirm_identity_reset(
    &self,
    user: UserId,
    reset_id: &[u8],
    new_key: &[u8],
    admin: UserId,
    document: &SignedDocumentRow,
  ) -> Result<ResetStepOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    lock(&mut tx).await?;
    let maybe_row = sqlx::query!(
      "SELECT new_key FROM identity_resets WHERE reset_id = $1 AND user_id = $2",
      reset_id,
      to_db(user),
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = maybe_row else {
      return Ok(ResetStepOutcome::NotFound);
    };
    if row.new_key.as_deref() != Some(new_key) {
      return Ok(ResetStepOutcome::OtherState);
    }
    // A second signature of the same admin replaces the first: the device that made it may be gone.
    sqlx::query!(
      r#"INSERT INTO identity_reset_confirmations (reset_id, admin_id, payload, signature)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (reset_id, admin_id) DO UPDATE
           SET payload = EXCLUDED.payload, signature = EXCLUDED.signature, confirmed_at = now()"#,
      reset_id,
      to_db(admin),
      document.payload,
      document.signature,
    )
    .execute(&mut *tx)
    .await?;
    let revision = next_revision(&mut tx).await?;
    sqlx::query!(
      "UPDATE identity_resets SET revision = $2 WHERE reset_id = $1",
      reset_id,
      revision
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ResetStepOutcome::Done)
  }

  /// Resets changed after `after`, oldest change first. With `maybe_viewer`, only of people who share
  /// a conversation with them (guests), and of themselves.
  pub async fn list_identity_resets(
    &self,
    after: u64,
    maybe_viewer: Option<UserId>,
    limit: i64,
  ) -> Result<Vec<IdentityReset>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT r.reset_id, r.user_id, r.status, r.revision, r.old_key, r.notice_payload,
                r.notice_signature, r.started_at, r.new_key, r.new_attestation
         FROM identity_resets r
         WHERE r.revision > $1
           AND ($2::bigint IS NULL OR r.user_id = $2 OR EXISTS (
             SELECT 1 FROM memberships x JOIN memberships y ON x.conversation_id = y.conversation_id
             WHERE x.user_id = $2 AND y.user_id = r.user_id))
         ORDER BY r.revision LIMIT $3"#,
      i64::try_from(after).unwrap_or(i64::MAX),
      maybe_viewer.map(to_db),
      limit,
    )
    .fetch_all(self.pool())
    .await?;
    let ids: Vec<Vec<u8>> = rows.iter().map(|row| row.reset_id.clone()).collect();
    let confirmations = sqlx::query!(
      r#"SELECT reset_id, payload, signature FROM identity_reset_confirmations
         WHERE reset_id = ANY($1) ORDER BY confirmed_at, admin_id"#,
      &ids,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(IdentityReset {
          user_id: from_db(row.user_id)?,
          revision: u64::try_from(row.revision)
            .map_err(|_| DbError::InvalidStoredValue("identity reset revision".into()))?,
          status: IdentityResetStatus::from(row.status),
          started_at: row.started_at,
          old_key: row.old_key,
          notice: SignedDocumentRow {
            payload: row.notice_payload,
            signature: row.notice_signature,
          },
          confirmations: confirmations
            .iter()
            .filter(|confirmation| confirmation.reset_id == row.reset_id)
            .map(|confirmation| SignedDocumentRow {
              payload: confirmation.payload.clone(),
              signature: confirmation.signature.clone(),
            })
            .collect(),
          maybe_new_key: row.new_key,
          maybe_new_attestation: row.new_attestation,
          reset_id: row.reset_id,
        })
      })
      .collect()
  }

  /// Whether the account is a meeting link guest's, which nobody ever signs in to again.
  pub async fn is_meeting_guest(&self, user: UserId) -> Result<bool, DbError> {
    let found = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM users WHERE id = $1 AND oidc_issuer = $2) AS "found!""#,
      to_db(user),
      crate::MEETING_GUEST_ISSUER,
    )
    .fetch_one(self.pool())
    .await?;
    Ok(found)
  }

  /// The person's newest reset that wasn't withdrawn: where it stands and when it was started.
  pub async fn latest_identity_reset(
    &self,
    user: UserId,
  ) -> Result<Option<(IdentityResetStatus, OffsetDateTime)>, DbError> {
    let row = sqlx::query!(
      r#"SELECT status, started_at FROM identity_resets WHERE user_id = $1 AND status <> 'withdrawn'
         ORDER BY started_at DESC LIMIT 1"#,
      to_db(user),
    )
    .fetch_optional(self.pool())
    .await?;
    Ok(row.map(|row| (IdentityResetStatus::from(row.status), row.started_at)))
  }
}

/// The person enrolled: ends the reset that waited for it, inside the enrollment's transaction, which
/// took [`lock`] first. Returns whether there was one.
pub(crate) async fn note_enrollment(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  user: i64,
  new_key: &[u8],
  maybe_attestation: Option<&str>,
) -> Result<bool, DbError> {
  let revision = next_revision(tx).await?;
  let ended = sqlx::query!(
    r#"UPDATE identity_resets SET status = 'enrolled', new_key = $2, new_attestation = $3, revision = $4
       WHERE user_id = $1 AND status = 'waiting'"#,
    user,
    new_key,
    maybe_attestation,
    revision,
  )
  .execute(&mut **tx)
  .await?;
  Ok(ended.rows_affected() > 0)
}

/// A later attestation of the key a reset ended with; under [`lock`].
pub(crate) async fn note_attestation(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  user: i64,
  key: &[u8],
  attestation: &str,
) -> Result<(), DbError> {
  let revision = next_revision(tx).await?;
  sqlx::query!(
    r#"UPDATE identity_resets SET new_attestation = $3, revision = $4
       WHERE reset_id = (SELECT reset_id FROM identity_resets
                         WHERE user_id = $1 AND new_key = $2 ORDER BY started_at DESC LIMIT 1)"#,
    user,
    key,
    attestation,
    revision,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Taken before any row, by everything that writes a reset or the key it is about: one order, so two
/// of them never wait for each other.
pub(crate) async fn lock(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<(), DbError> {
  sqlx::query!("SELECT pg_advisory_xact_lock($1)", IDENTITY_RESETS_LOCK)
    .execute(&mut **tx)
    .await?;
  Ok(())
}

/// The next free revision; under [`lock`].
async fn next_revision(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<i64, DbError> {
  let next = sqlx::query_scalar!(r#"SELECT COALESCE(max(revision), 0) + 1 AS "next!" FROM identity_resets"#)
    .fetch_one(&mut **tx)
    .await?;
  Ok(next)
}

async fn status_of(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  user: i64,
  reset_id: &[u8],
) -> Result<Option<String>, DbError> {
  let status = sqlx::query_scalar!(
    "SELECT status FROM identity_resets WHERE reset_id = $1 AND user_id = $2",
    reset_id,
    user,
  )
  .fetch_optional(&mut **tx)
  .await?;
  Ok(status)
}

async fn set_status(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  reset_id: &[u8],
  status: &str,
) -> Result<(), DbError> {
  let revision = next_revision(tx).await?;
  sqlx::query!(
    "UPDATE identity_resets SET status = $2, revision = $3 WHERE reset_id = $1",
    reset_id,
    status,
    revision,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}
