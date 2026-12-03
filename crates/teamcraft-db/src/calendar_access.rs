//! App passwords and subscribe links for CalDAV access (docs/calendar.md §7.2), and the resource
//! names and UIDs of objects CalDAV tools wrote.
//!
//! Tokens die with what they reach, by triggers (migration 0119): a calendar switched back to
//! `encrypted` or deleted leaves every token's scope, losing a space leaves its team calendars, a
//! token left with no calendar is deleted, and a deactivated account loses all its tokens.

use teamcraft_proto::{
  CalendarAccessId, CalendarAccessKind, CalendarAccessMode, CalendarAccessScope, CalendarEventId, CalendarId,
  UserId,
};
use time::OffsetDateTime;

use crate::database::Database;
use crate::error::DbError;
use crate::ids::{from_db, to_db};

/// How long a token's last use may be off: a busy tool doesn't write a row on every request.
const LAST_USED_GRANULARITY_SECONDS: f64 = 300.0;

/// An app password or subscribe link as stored (without its hash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCalendarAccess {
  pub id: CalendarAccessId,
  pub user_id: UserId,
  pub kind: CalendarAccessKind,
  pub name: String,
  pub mode: CalendarAccessMode,
  pub scopes: Vec<CalendarAccessScope>,
  pub created_at: OffsetDateTime,
  pub maybe_last_used_at: Option<OffsetDateTime>,
}

/// A new token; the caller checked its calendars and made the secret.
#[derive(Debug, Clone)]
pub struct NewCalendarAccess<'a> {
  pub id: CalendarAccessId,
  pub user_id: UserId,
  pub kind: &'a CalendarAccessKind,
  pub name: &'a str,
  pub mode: &'a CalendarAccessMode,
  /// SHA-256 of the secret.
  pub token_hash: &'a [u8],
  pub scopes: &'a [CalendarAccessScope],
  /// Tokens the user may hold.
  pub max_per_user: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateCalendarAccessOutcome {
  Created(StoredCalendarAccess),
  LimitReached,
}

/// The name and UID a CalDAV tool gave an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarObjectName {
  pub event_id: CalendarEventId,
  pub name: String,
  pub uid: String,
}

struct TokenRow {
  id: i64,
  user_id: i64,
  kind: String,
  name: String,
  access: String,
  created_at: OffsetDateTime,
  last_used_at: Option<OffsetDateTime>,
}

struct NameRow {
  event_id: Vec<u8>,
  name: String,
  uid: String,
}

impl Database {
  /// Stores a token unless the user holds `max_per_user` already. The user's row is locked for the
  /// count, so racing requests can't pass the limit together.
  pub async fn create_calendar_access(
    &self,
    new: &NewCalendarAccess<'_>,
  ) -> Result<CreateCalendarAccessOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    sqlx::query!(
      "SELECT id FROM users WHERE id = $1 FOR UPDATE",
      to_db(new.user_id)
    )
    .fetch_optional(&mut *tx)
    .await?;
    let held = sqlx::query_scalar!(
      r#"SELECT count(*) AS "count!" FROM calendar_access_tokens WHERE user_id = $1"#,
      to_db(new.user_id),
    )
    .fetch_one(&mut *tx)
    .await?;
    if usize::try_from(held).unwrap_or(usize::MAX) >= new.max_per_user {
      return Ok(CreateCalendarAccessOutcome::LimitReached);
    }
    let row = sqlx::query_as!(
      TokenRow,
      "INSERT INTO calendar_access_tokens (id, user_id, kind, name, access, token_hash)
       VALUES ($1, $2, $3, $4, $5, $6)
       RETURNING id, user_id, kind, name, access, created_at, last_used_at",
      to_db(new.id),
      to_db(new.user_id),
      new.kind.as_str(),
      new.name,
      new.mode.as_str(),
      new.token_hash,
    )
    .fetch_one(&mut *tx)
    .await?;
    for scope in new.scopes {
      sqlx::query!(
        "INSERT INTO calendar_access_scopes (token_id, calendar_id, display_name) VALUES ($1, $2, $3)",
        to_db(new.id),
        to_db(scope.calendar_id),
        scope.maybe_display_name.as_deref(),
      )
      .execute(&mut *tx)
      .await?;
    }
    tx.commit().await?;
    Ok(CreateCalendarAccessOutcome::Created(stored_access(
      row,
      new.scopes.to_vec(),
    )?))
  }

  /// The user's tokens, newest first.
  pub async fn list_calendar_access(&self, user: UserId) -> Result<Vec<StoredCalendarAccess>, DbError> {
    let rows = sqlx::query_as!(
      TokenRow,
      "SELECT id, user_id, kind, name, access, created_at, last_used_at FROM calendar_access_tokens
       WHERE user_id = $1 ORDER BY id DESC",
      to_db(user),
    )
    .fetch_all(self.pool())
    .await?;
    let mut tokens = Vec::with_capacity(rows.len());
    for row in rows {
      let scopes = self.calendar_access_scopes(row.id).await?;
      tokens.push(stored_access(row, scopes)?);
    }
    Ok(tokens)
  }

  /// Deletes one of the user's tokens; the deleted one, if it was theirs.
  pub async fn delete_calendar_access(
    &self,
    user: UserId,
    id: CalendarAccessId,
  ) -> Result<Option<StoredCalendarAccess>, DbError> {
    let mut tx = self.pool().begin().await?;
    let Some(row) = sqlx::query_as!(
      TokenRow,
      "SELECT id, user_id, kind, name, access, created_at, last_used_at FROM calendar_access_tokens
       WHERE id = $1 AND user_id = $2 FOR UPDATE",
      to_db(id),
      to_db(user),
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
      return Ok(None);
    };
    let scopes = scopes_of(&mut tx, row.id).await?;
    sqlx::query!("DELETE FROM calendar_access_tokens WHERE id = $1", to_db(id))
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    Ok(Some(stored_access(row, scopes)?))
  }

  /// The token whose secret has this hash, and notes its use (at most every few minutes).
  pub async fn use_calendar_access(
    &self,
    token_hash: &[u8],
  ) -> Result<Option<StoredCalendarAccess>, DbError> {
    let Some(row) = sqlx::query_as!(
      TokenRow,
      "SELECT id, user_id, kind, name, access, created_at, last_used_at FROM calendar_access_tokens
       WHERE token_hash = $1",
      token_hash,
    )
    .fetch_optional(self.pool())
    .await?
    else {
      return Ok(None);
    };
    sqlx::query!(
      "UPDATE calendar_access_tokens SET last_used_at = now()
       WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - make_interval(secs => $2))",
      row.id,
      LAST_USED_GRANULARITY_SECONDS,
    )
    .execute(self.pool())
    .await?;
    let scopes = self.calendar_access_scopes(row.id).await?;
    Ok(Some(stored_access(row, scopes)?))
  }

  /// The names and UIDs tools gave these objects of the calendar (only those that have one).
  pub async fn calendar_object_names(
    &self,
    calendar: CalendarId,
    events: &[CalendarEventId],
  ) -> Result<Vec<CalendarObjectName>, DbError> {
    let ids: Vec<Vec<u8>> = events.iter().map(|event| event.as_bytes().to_vec()).collect();
    let rows = sqlx::query_as!(
      NameRow,
      "SELECT event_id, name, uid FROM calendar_object_names WHERE calendar_id = $1 AND event_id = ANY($2)",
      to_db(calendar),
      &ids,
    )
    .fetch_all(self.pool())
    .await?;
    rows.into_iter().map(object_name).collect()
  }

  /// The object a tool named so, by its resource name or by its UID.
  pub async fn find_calendar_object_name(
    &self,
    calendar: CalendarId,
    maybe_name: Option<&str>,
    maybe_uid: Option<&str>,
  ) -> Result<Option<CalendarObjectName>, DbError> {
    let row = sqlx::query_as!(
      NameRow,
      "SELECT event_id, name, uid FROM calendar_object_names
       WHERE calendar_id = $1 AND (name = $2 OR uid = $3) LIMIT 1",
      to_db(calendar),
      maybe_name,
      maybe_uid,
    )
    .fetch_optional(self.pool())
    .await?;
    row.map(object_name).transpose()
  }

  async fn calendar_access_scopes(&self, token: i64) -> Result<Vec<CalendarAccessScope>, DbError> {
    let mut connection = self.pool().acquire().await?;
    scopes_of(&mut connection, token).await
  }
}

async fn scopes_of(
  connection: &mut sqlx::PgConnection,
  token: i64,
) -> Result<Vec<CalendarAccessScope>, DbError> {
  let rows = sqlx::query!(
    "SELECT calendar_id, display_name FROM calendar_access_scopes WHERE token_id = $1 ORDER BY calendar_id",
    token,
  )
  .fetch_all(&mut *connection)
  .await?;
  rows
    .into_iter()
    .map(|row| {
      Ok(CalendarAccessScope {
        calendar_id: from_db(row.calendar_id)?,
        maybe_display_name: row.display_name,
      })
    })
    .collect()
}

fn stored_access(row: TokenRow, scopes: Vec<CalendarAccessScope>) -> Result<StoredCalendarAccess, DbError> {
  Ok(StoredCalendarAccess {
    id: from_db(row.id)?,
    user_id: from_db(row.user_id)?,
    kind: CalendarAccessKind::from(row.kind),
    name: row.name,
    mode: CalendarAccessMode::from(row.access),
    scopes,
    created_at: row.created_at,
    maybe_last_used_at: row.last_used_at,
  })
}

fn object_name(row: NameRow) -> Result<CalendarObjectName, DbError> {
  let bytes: [u8; 16] = row
    .event_id
    .as_slice()
    .try_into()
    .map_err(|_| DbError::InvalidStoredValue("calendar event ID".into()))?;
  Ok(CalendarObjectName {
    event_id: CalendarEventId::from_bytes(bytes),
    name: row.name,
    uid: row.uid,
  })
}
