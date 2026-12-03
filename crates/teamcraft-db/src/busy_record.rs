//! Busy records (docs/calendar.md §6.3): what a user's apps publish of the user's calendars for
//! free/busy, one replace-set per opaque source. The record itself is JSON the server checked
//! before; here it is only stored with the window it can fall into.

use teamcraft_proto::{BusySourceKey, MeetingId, UserId};
use time::OffsetDateTime;

use crate::database::Database;
use crate::error::DbError;
use crate::ids::{from_db, to_db};

/// One record to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewBusyRecord<'a> {
  /// The record's key inside its source.
  pub record: &'a str,
  /// The record as JSON (`teamcraft_proto::BusyRecord`).
  pub body: String,
  /// The earliest start of any of its occurrences.
  pub starts_at: OffsetDateTime,
  /// The latest end of any of its occurrences; `None`: a series without end.
  pub maybe_ends_at: Option<OffsetDateTime>,
}

/// The limits a replacement is held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusyRecordLimits {
  pub max_sources: u32,
  pub max_records: u32,
}

/// What became of a replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceBusyOutcome {
  Replaced,
  /// The user would publish more sources than allowed; nothing changed.
  TooManySources,
  /// The user would hold more records than allowed; nothing changed.
  TooManyRecords,
}

/// A stored record, as JSON, with its owner and source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBusyRecord {
  pub user: UserId,
  pub source: String,
  pub body: String,
}

/// A scheduled meeting one of the asked-for users organizes or didn't decline: a single meeting's
/// times, or a series' first occurrence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyMeeting {
  pub user: UserId,
  pub meeting: MeetingId,
  pub starts_at: OffsetDateTime,
  pub ends_at: OffsetDateTime,
  pub is_series: bool,
}

impl Database {
  /// Replaces the records of one source of the user; an empty set removes the source. The user's
  /// row is locked, so two devices replacing at once are counted against the limits one after the
  /// other.
  pub async fn replace_busy_records(
    &self,
    user: UserId,
    source: &BusySourceKey,
    records: &[NewBusyRecord<'_>],
    limits: BusyRecordLimits,
  ) -> Result<ReplaceBusyOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    sqlx::query!("SELECT id FROM users WHERE id = $1 FOR UPDATE", to_db(user))
      .fetch_optional(&mut *tx)
      .await?;
    let others = sqlx::query!(
      r#"SELECT count(DISTINCT source) AS "sources!", count(*) AS "records!"
         FROM busy_records WHERE user_id = $1 AND source <> $2"#,
      to_db(user),
      source.as_str(),
    )
    .fetch_one(&mut *tx)
    .await?;
    if !records.is_empty() && others.sources >= i64::from(limits.max_sources) {
      return Ok(ReplaceBusyOutcome::TooManySources);
    }
    let count = i64::try_from(records.len()).unwrap_or(i64::MAX);
    if others.records.saturating_add(count) > i64::from(limits.max_records) {
      return Ok(ReplaceBusyOutcome::TooManyRecords);
    }
    sqlx::query!(
      "DELETE FROM busy_records WHERE user_id = $1 AND source = $2",
      to_db(user),
      source.as_str(),
    )
    .execute(&mut *tx)
    .await?;
    for record in records {
      sqlx::query!(
        "INSERT INTO busy_records (user_id, source, record, body, starts_at, ends_at)
         VALUES ($1, $2, $3, $4::text::jsonb, $5, $6)",
        to_db(user),
        source.as_str(),
        record.record,
        record.body,
        record.starts_at,
        record.maybe_ends_at,
      )
      .execute(&mut *tx)
      .await?;
    }
    tx.commit().await?;
    Ok(ReplaceBusyOutcome::Replaced)
  }

  /// Every record of the user, by source and record key.
  pub async fn list_busy_records(&self, user: UserId) -> Result<Vec<StoredBusyRecord>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT user_id, source, body::text AS "body!" FROM busy_records
         WHERE user_id = $1 ORDER BY source, record"#,
      to_db(user),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(StoredBusyRecord {
          user: from_db(row.user_id)?,
          source: row.source,
          body: row.body,
        })
      })
      .collect()
  }

  /// The records of `users` that can have an occurrence overlapping `from..to`.
  pub async fn busy_records_between(
    &self,
    users: &[UserId],
    from: OffsetDateTime,
    to: OffsetDateTime,
  ) -> Result<Vec<StoredBusyRecord>, DbError> {
    let raw: Vec<i64> = users.iter().map(|user| to_db(*user)).collect();
    let rows = sqlx::query!(
      r#"SELECT user_id, source, body::text AS "body!" FROM busy_records
         WHERE user_id = ANY($1) AND starts_at < $3 AND (ends_at IS NULL OR ends_at > $2)
         ORDER BY user_id, source, record"#,
      &raw,
      from,
      to,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(StoredBusyRecord {
          user: from_db(row.user_id)?,
          source: row.source,
          body: row.body,
        })
      })
      .collect()
  }

  /// Removes every busy record of the instance (the signed policy turned free/busy off). Returns how
  /// many went.
  pub async fn delete_all_busy_records(&self) -> Result<u64, DbError> {
    let done = sqlx::query!("DELETE FROM busy_records")
      .execute(self.pool())
      .await?;
    Ok(done.rows_affected())
  }

  /// The scheduled meetings of `users` (organizer, or invited and not declined) that can overlap
  /// `from..to`: single meetings that do, and every series that started before `to` (the caller
  /// expands it).
  pub async fn busy_meetings_between(
    &self,
    users: &[UserId],
    from: OffsetDateTime,
    to: OffsetDateTime,
  ) -> Result<Vec<BusyMeeting>, DbError> {
    let raw: Vec<i64> = users.iter().map(|user| to_db(*user)).collect();
    let rows = sqlx::query!(
      r#"SELECT u.user_id AS "user_id!", m.id, m.starts_at, m.ends_at,
           (m.recurrence_rule IS NOT NULL) AS "is_series!"
         FROM meetings m
         JOIN LATERAL (
           SELECT m.organizer_user_id AS user_id
           UNION
           SELECT a.user_id FROM meeting_attendees a
            WHERE a.meeting_id = m.id AND a.user_id IS NOT NULL AND a.rsvp <> 'declined'
         ) u ON true
         WHERE m.status = 'scheduled' AND u.user_id = ANY($1) AND m.starts_at < $3
           AND (m.ends_at > $2 OR m.recurrence_rule IS NOT NULL)
         ORDER BY u.user_id, m.starts_at, m.id"#,
      &raw,
      from,
      to,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(BusyMeeting {
          user: from_db(row.user_id)?,
          meeting: from_db(row.id)?,
          starts_at: row.starts_at,
          ends_at: row.ends_at,
          is_series: row.is_series,
        })
      })
      .collect()
  }
}
