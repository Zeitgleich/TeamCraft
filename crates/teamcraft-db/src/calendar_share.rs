//! Personal calendars shared with single people (docs/calendar.md §5.4): the calendar's encryption
//! group and who the server hands it out to. The rows are this server's copy: the apps decide by the
//! owner's signed list in the group. Triggers (migration 0146) end a share with the group membership,
//! the account and the calendar.

use teamcraft_proto::{
  CalendarId, CalendarShareLevel, ConversationId, ConversationKind, ConversationVisibility, HistoryPolicy,
  UserId,
};

use crate::conversation::{NewConversation, insert_conversation};
use crate::database::Database;
use crate::error::DbError;
use crate::idempotency::Created;
use crate::ids::{from_db, from_db_opt, to_db};

/// Somebody a calendar is shared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCalendarShare {
  pub user_id: UserId,
  pub level: CalendarShareLevel,
}

/// What asking for a calendar's share group ran into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareGroupOutcome {
  Ready(Created<ConversationId>),
  /// The calendar is readable by the server (CalDAV): shared or CalDAV, not both.
  ServerReadable,
  /// No such personal calendar.
  NotFound,
}

/// What sharing a calendar with somebody ran into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetShareOutcome {
  /// Stored; `is_new`: they had no access before.
  Stored {
    is_new: bool,
  },
  Unchanged,
  LimitReached,
  /// The calendar has no share group yet, or is gone.
  NotShared,
}

impl Database {
  /// The personal calendar's share group: the existing one, or `new_id` made now with `owner` as its
  /// only member. From then on the calendar takes no object under the owner's personal key. The
  /// calendar's row is locked, so two devices at once get the same group.
  pub async fn ensure_calendar_share_group(
    &self,
    calendar: CalendarId,
    owner: UserId,
    new_id: ConversationId,
  ) -> Result<ShareGroupOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let Some(row) = sqlx::query!(
      "SELECT conversation_id, protection FROM calendars
       WHERE id = $1 AND kind = 'personal' AND owner_user_id = $2 FOR NO KEY UPDATE",
      to_db(calendar),
      to_db(owner),
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
      return Ok(ShareGroupOutcome::NotFound);
    };
    if let Some(existing) = from_db_opt(row.conversation_id)? {
      return Ok(ShareGroupOutcome::Ready(Created {
        id: existing,
        is_new: false,
      }));
    }
    if row.protection != "encrypted" {
      return Ok(ShareGroupOutcome::ServerReadable);
    }
    insert_conversation(
      &mut tx,
      &NewConversation {
        id: new_id,
        maybe_space: None,
        kind: ConversationKind::CalendarShare,
        maybe_name: None,
        maybe_topic: None,
        maybe_description: None,
        visibility: ConversationVisibility::Private,
        history_policy: HistoryPolicy::Full,
        maybe_category: None,
        maybe_participants_key: None,
        is_integration: false,
      },
    )
    .await?;
    sqlx::query!(
      "INSERT INTO memberships (conversation_id, user_id, role) VALUES ($1, $2, 'admin')",
      to_db(new_id),
      to_db(owner),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "UPDATE calendars SET conversation_id = $2, version = version + 1, updated_at = now() WHERE id = $1",
      to_db(calendar),
      to_db(new_id),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ShareGroupOutcome::Ready(Created {
      id: new_id,
      is_new: true,
    }))
  }

  /// Shares the calendar with `user` at `level`, or changes their level. The caller checked that the
  /// account is an active member's.
  pub async fn set_calendar_share(
    &self,
    calendar: CalendarId,
    user: UserId,
    level: &CalendarShareLevel,
    max_shares: u32,
  ) -> Result<SetShareOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let maybe_group = sqlx::query_scalar!(
      "SELECT conversation_id FROM calendars WHERE id = $1 AND kind = 'personal' FOR NO KEY UPDATE",
      to_db(calendar),
    )
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    let Some(group) = maybe_group else {
      return Ok(SetShareOutcome::NotShared);
    };
    let maybe_current = sqlx::query_scalar!(
      "SELECT level FROM calendar_shares WHERE calendar_id = $1 AND user_id = $2",
      to_db(calendar),
      to_db(user),
    )
    .fetch_optional(&mut *tx)
    .await?;
    if maybe_current.as_deref() == Some(level.as_str()) {
      return Ok(SetShareOutcome::Unchanged);
    }
    let is_new = maybe_current.is_none();
    if is_new {
      let count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM calendar_shares WHERE calendar_id = $1"#,
        to_db(calendar),
      )
      .fetch_one(&mut *tx)
      .await?;
      if count >= i64::from(max_shares) {
        return Ok(SetShareOutcome::LimitReached);
      }
    }
    sqlx::query!(
      "INSERT INTO calendar_shares (calendar_id, user_id, level) VALUES ($1, $2, $3)
       ON CONFLICT (calendar_id, user_id) DO UPDATE SET level = EXCLUDED.level",
      to_db(calendar),
      to_db(user),
      level.as_str(),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "INSERT INTO memberships (conversation_id, user_id, role) VALUES ($1, $2, 'member')
       ON CONFLICT DO NOTHING",
      group,
      to_db(user),
    )
    .execute(&mut *tx)
    .await?;
    bump_version(&mut tx, calendar).await?;
    tx.commit().await?;
    Ok(SetShareOutcome::Stored { is_new })
  }

  /// Takes `user`'s access away; `false` if they had none. Their membership of the group ends with
  /// it. The calendar's row is locked: a write of theirs is either in before or refused.
  pub async fn remove_calendar_share(&self, calendar: CalendarId, user: UserId) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    let maybe_group = sqlx::query_scalar!(
      "SELECT conversation_id FROM calendars WHERE id = $1 AND kind = 'personal' FOR NO KEY UPDATE",
      to_db(calendar),
    )
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    let removed = sqlx::query!(
      "DELETE FROM calendar_shares WHERE calendar_id = $1 AND user_id = $2",
      to_db(calendar),
      to_db(user),
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let left = sqlx::query!(
      "DELETE FROM memberships WHERE conversation_id = $1 AND user_id = $2 AND role <> 'admin'",
      maybe_group,
      to_db(user),
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if removed + left == 0 {
      return Ok(false);
    }
    bump_version(&mut tx, calendar).await?;
    tx.commit().await?;
    Ok(true)
  }

  /// Everybody the calendar is shared with, by user.
  pub async fn calendar_shares(&self, calendar: CalendarId) -> Result<Vec<StoredCalendarShare>, DbError> {
    let rows = sqlx::query!(
      "SELECT user_id, level FROM calendar_shares WHERE calendar_id = $1 ORDER BY user_id",
      to_db(calendar),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(StoredCalendarShare {
          user_id: from_db(row.user_id)?,
          level: CalendarShareLevel::from(row.level),
        })
      })
      .collect()
  }

  /// What `user` may do with a calendar shared with them; `None` if it isn't.
  pub async fn calendar_share_level(
    &self,
    calendar: CalendarId,
    user: UserId,
  ) -> Result<Option<CalendarShareLevel>, DbError> {
    let maybe_level = sqlx::query_scalar!(
      "SELECT level FROM calendar_shares WHERE calendar_id = $1 AND user_id = $2",
      to_db(calendar),
      to_db(user),
    )
    .fetch_optional(self.pool())
    .await?;
    Ok(maybe_level.map(CalendarShareLevel::from))
  }
}

async fn bump_version(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  calendar: CalendarId,
) -> Result<(), DbError> {
  sqlx::query!(
    "UPDATE calendars SET version = version + 1, updated_at = now() WHERE id = $1",
    to_db(calendar),
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}
