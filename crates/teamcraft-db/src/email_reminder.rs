//! E-mail reminders of calendar entries (docs/calendar.md §8.2): what devices registered per entry,
//! and the send job's bookkeeping. The content is JSON the server checked before; here it is only
//! stored and handed back.
//!
//! A pending row's `next_attempt_at` is also the claim: a server that takes a row moves it past the
//! lease, so another instance doesn't take it, and one that crashes leaves it to whoever looks after
//! the lease. The finishing methods only touch a row still under the same claim, so a device that
//! changed the reminder meanwhile wins.

use std::time::Duration;

use teamcraft_proto::{CalendarEventId, CalendarId, UserId};
use time::OffsetDateTime;

use crate::database::Database;
use crate::error::DbError;
use crate::ids::{from_db, to_db};

/// One registration of a replacement set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEmailReminder<'a> {
  pub key: &'a str,
  pub fire_at: OffsetDateTime,
  /// The end of the occurrence.
  pub ends_at: OffsetDateTime,
  /// What the mail says, as JSON (`teamcraft_proto::EmailReminderContent`).
  pub content: String,
}

/// What became of a replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceEmailRemindersOutcome {
  /// Stored; the entry's reminders that wait to be sent.
  Replaced { pending: u32 },
  /// The user would wait for more reminders than allowed; nothing changed.
  LimitReached,
}

/// A due reminder a server took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedEmailReminder {
  pub user: UserId,
  pub calendar: CalendarId,
  pub event: CalendarEventId,
  pub key: String,
  pub fire_at: OffsetDateTime,
  pub ends_at: OffsetDateTime,
  pub content: String,
  /// Tries including this one.
  pub attempts: u32,
  /// The claim: the finishing methods change the row only while it is still this.
  pub claimed_until: OffsetDateTime,
}

impl Database {
  /// Replaces the user's e-mail reminders of one entry, in one transaction. A registration that is
  /// stored unchanged keeps its state, so a retry or a second device never mails twice; a changed
  /// time or text waits again, except a sent one whose time has passed. Pending rows left out of the
  /// set are removed while their time is ahead; those due already stay for the send job. The user's
  /// row is locked, so two devices replacing at once are counted against `max_pending` one after the
  /// other.
  pub async fn replace_email_reminders(
    &self,
    user: UserId,
    calendar: CalendarId,
    event: CalendarEventId,
    reminders: &[NewEmailReminder<'_>],
    max_pending: u32,
    now: OffsetDateTime,
  ) -> Result<ReplaceEmailRemindersOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    sqlx::query!("SELECT id FROM users WHERE id = $1 FOR UPDATE", to_db(user))
      .fetch_optional(&mut *tx)
      .await?;
    let keys: Vec<String> = reminders.iter().map(|reminder| reminder.key.to_owned()).collect();
    let fire_ats: Vec<OffsetDateTime> = reminders.iter().map(|reminder| reminder.fire_at).collect();
    let ends_ats: Vec<OffsetDateTime> = reminders.iter().map(|reminder| reminder.ends_at).collect();
    let contents: Vec<String> = reminders
      .iter()
      .map(|reminder| reminder.content.clone())
      .collect();
    sqlx::query!(
      r#"INSERT INTO calendar_email_reminders AS r
           (user_id, calendar_id, event_id, reminder_key, fire_at, ends_at, content, next_attempt_at,
            created_at, updated_at)
         SELECT $1, $2, $3, n.key, n.fire_at, n.ends_at, n.content::jsonb, n.fire_at, $8, $8
         FROM UNNEST($4::text[], $5::timestamptz[], $6::timestamptz[], $7::text[])
           AS n (key, fire_at, ends_at, content)
         ON CONFLICT (user_id, calendar_id, event_id, reminder_key) DO UPDATE SET
           state = CASE WHEN (r.fire_at = EXCLUDED.fire_at AND r.ends_at = EXCLUDED.ends_at
                              AND r.content = EXCLUDED.content)
                          OR (r.state = 'sent' AND EXCLUDED.fire_at <= $8)
                     THEN r.state ELSE 'pending' END,
           attempts = CASE WHEN (r.fire_at = EXCLUDED.fire_at AND r.ends_at = EXCLUDED.ends_at
                                 AND r.content = EXCLUDED.content)
                             OR (r.state = 'sent' AND EXCLUDED.fire_at <= $8)
                        THEN r.attempts ELSE 0 END,
           next_attempt_at = CASE WHEN (r.fire_at = EXCLUDED.fire_at AND r.ends_at = EXCLUDED.ends_at
                                        AND r.content = EXCLUDED.content)
                                    OR (r.state = 'sent' AND EXCLUDED.fire_at <= $8)
                               THEN r.next_attempt_at ELSE EXCLUDED.fire_at END,
           sent_at = CASE WHEN (r.fire_at = EXCLUDED.fire_at AND r.ends_at = EXCLUDED.ends_at
                                AND r.content = EXCLUDED.content)
                            OR (r.state = 'sent' AND EXCLUDED.fire_at <= $8)
                       THEN r.sent_at END,
           updated_at = CASE WHEN r.fire_at = EXCLUDED.fire_at AND r.ends_at = EXCLUDED.ends_at
                                  AND r.content = EXCLUDED.content
                          THEN r.updated_at ELSE $8 END,
           fire_at = EXCLUDED.fire_at,
           ends_at = EXCLUDED.ends_at,
           content = EXCLUDED.content"#,
      to_db(user),
      to_db(calendar),
      event.as_bytes().as_slice(),
      &keys,
      &fire_ats,
      &ends_ats,
      &contents,
      now,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "DELETE FROM calendar_email_reminders
       WHERE user_id = $1 AND calendar_id = $2 AND event_id = $3 AND state = 'pending'
         AND fire_at > $5 AND NOT (reminder_key = ANY($4))",
      to_db(user),
      to_db(calendar),
      event.as_bytes().as_slice(),
      &keys,
      now,
    )
    .execute(&mut *tx)
    .await?;
    let counts = sqlx::query!(
      r#"SELECT count(*) AS "user_pending!",
                count(*) FILTER (WHERE calendar_id = $2 AND event_id = $3) AS "entry_pending!"
         FROM calendar_email_reminders WHERE user_id = $1 AND state = 'pending'"#,
      to_db(user),
      to_db(calendar),
      event.as_bytes().as_slice(),
    )
    .fetch_one(&mut *tx)
    .await?;
    // Cancelling always works, also for a user above a limit that was lowered.
    if !reminders.is_empty() && counts.user_pending > i64::from(max_pending) {
      // Dropping the transaction undoes the replacement.
      return Ok(ReplaceEmailRemindersOutcome::LimitReached);
    }
    tx.commit().await?;
    Ok(ReplaceEmailRemindersOutcome::Replaced {
      pending: u32::try_from(counts.entry_pending).unwrap_or(u32::MAX),
    })
  }

  /// Takes up to `limit` pending reminders due at `now` for `lease` and counts the try. Concurrent
  /// servers take different rows.
  pub async fn claim_due_email_reminders(
    &self,
    now: OffsetDateTime,
    lease: Duration,
    limit: i64,
  ) -> Result<Vec<ClaimedEmailReminder>, DbError> {
    let rows = sqlx::query!(
      r#"UPDATE calendar_email_reminders r
         SET next_attempt_at = $1 + make_interval(secs => $2), attempts = r.attempts + 1
         FROM (SELECT user_id, calendar_id, event_id, reminder_key FROM calendar_email_reminders
               WHERE state = 'pending' AND next_attempt_at <= $1
               ORDER BY next_attempt_at
               LIMIT $3
               FOR UPDATE SKIP LOCKED) due
         WHERE r.user_id = due.user_id AND r.calendar_id = due.calendar_id
           AND r.event_id = due.event_id AND r.reminder_key = due.reminder_key
         RETURNING r.user_id, r.calendar_id, r.event_id, r.reminder_key, r.fire_at, r.ends_at,
                   r.content::text AS "content!", r.attempts, r.next_attempt_at"#,
      now,
      lease.as_secs_f64(),
      limit,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(ClaimedEmailReminder {
          user: from_db(row.user_id)?,
          calendar: from_db(row.calendar_id)?,
          event: event_id(&row.event_id)?,
          key: row.reminder_key,
          fire_at: row.fire_at,
          ends_at: row.ends_at,
          content: row.content,
          attempts: u32::try_from(row.attempts).unwrap_or(0),
          claimed_until: row.next_attempt_at,
        })
      })
      .collect()
  }

  /// The reminder went out. `false`: a device changed it meanwhile, which then stands.
  pub async fn finish_email_reminder_sent(
    &self,
    reminder: &ClaimedEmailReminder,
    now: OffsetDateTime,
  ) -> Result<bool, DbError> {
    let done = sqlx::query!(
      "UPDATE calendar_email_reminders SET state = 'sent', sent_at = $6, updated_at = $6
       WHERE user_id = $1 AND calendar_id = $2 AND event_id = $3 AND reminder_key = $4
         AND state = 'pending' AND next_attempt_at = $5",
      to_db(reminder.user),
      to_db(reminder.calendar),
      reminder.event.as_bytes().as_slice(),
      reminder.key,
      reminder.claimed_until,
      now,
    )
    .execute(self.pool())
    .await?;
    Ok(done.rows_affected() == 1)
  }

  /// The try failed: the next one is at `retry_at`.
  pub async fn retry_email_reminder(
    &self,
    reminder: &ClaimedEmailReminder,
    retry_at: OffsetDateTime,
  ) -> Result<bool, DbError> {
    let done = sqlx::query!(
      "UPDATE calendar_email_reminders SET next_attempt_at = $6
       WHERE user_id = $1 AND calendar_id = $2 AND event_id = $3 AND reminder_key = $4
         AND state = 'pending' AND next_attempt_at = $5",
      to_db(reminder.user),
      to_db(reminder.calendar),
      reminder.event.as_bytes().as_slice(),
      reminder.key,
      reminder.claimed_until,
      retry_at,
    )
    .execute(self.pool())
    .await?;
    Ok(done.rows_affected() == 1)
  }

  /// The reminder is given up: tried too often, too late for its occurrence, or not allowed any
  /// more. It stays as `failed`, so the same registration doesn't wait again.
  pub async fn finish_email_reminder_failed(
    &self,
    reminder: &ClaimedEmailReminder,
    now: OffsetDateTime,
  ) -> Result<bool, DbError> {
    let done = sqlx::query!(
      "UPDATE calendar_email_reminders SET state = 'failed', updated_at = $6
       WHERE user_id = $1 AND calendar_id = $2 AND event_id = $3 AND reminder_key = $4
         AND state = 'pending' AND next_attempt_at = $5",
      to_db(reminder.user),
      to_db(reminder.calendar),
      reminder.event.as_bytes().as_slice(),
      reminder.key,
      reminder.claimed_until,
      now,
    )
    .execute(self.pool())
    .await?;
    Ok(done.rows_affected() == 1)
  }

  /// Every reminder that waits, of every user (the policy turned e-mail reminders off).
  pub async fn delete_pending_email_reminders(&self) -> Result<u64, DbError> {
    let done = sqlx::query!("DELETE FROM calendar_email_reminders WHERE state = 'pending'")
      .execute(self.pool())
      .await?;
    Ok(done.rows_affected())
  }

  /// Forgets reminders that fired (sent or given up) before `before`. Returns how many.
  pub async fn prune_email_reminders(&self, before: OffsetDateTime) -> Result<u64, DbError> {
    let done = sqlx::query!(
      "DELETE FROM calendar_email_reminders WHERE state <> 'pending' AND updated_at < $1",
      before,
    )
    .execute(self.pool())
    .await?;
    Ok(done.rows_affected())
  }

  /// Reminders of the user that wait to be sent.
  pub async fn count_pending_email_reminders(&self, user: UserId) -> Result<u32, DbError> {
    let count = sqlx::query_scalar!(
      r#"SELECT count(*) AS "count!" FROM calendar_email_reminders
         WHERE user_id = $1 AND state = 'pending'"#,
      to_db(user),
    )
    .fetch_one(self.pool())
    .await?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
  }
}

fn event_id(raw: &[u8]) -> Result<CalendarEventId, DbError> {
  let bytes: [u8; 16] = raw
    .try_into()
    .map_err(|_| DbError::InvalidStoredValue("an event ID is not 16 bytes".into()))?;
  Ok(CalendarEventId::from_bytes(bytes))
}
