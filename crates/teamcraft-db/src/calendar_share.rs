//! Personal calendars shared with people (docs/calendar.md §5.4): the calendar's encryption group, who
//! the server hands it out to, and the offer to everyone in the team with who asked for it. The rows are this server's copy: the apps decide by the
//! owner's signed list in the group. Triggers (migrations 0146, 0147) end a share with the group membership,
//! the account and the calendar.

use teamcraft_proto::{
  CalendarId, CalendarShareLevel, ConversationId, ConversationKind, ConversationVisibility, HistoryPolicy,
  UserId,
};
use time::OffsetDateTime;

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

/// A personal calendar offered to everyone in the team, for its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTeamShare {
  pub level: CalendarShareLevel,
  /// Who asked for it, the longest waiting first.
  pub requests: Vec<UserId>,
}

/// An offered calendar, for somebody who may add it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCalendarOffer {
  pub calendar_id: CalendarId,
  pub owner: UserId,
  pub level: CalendarShareLevel,
  pub offered_at: OffsetDateTime,
  pub is_requested: bool,
}

/// What asking for an offered calendar ran into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestShareOutcome {
  /// Noted for the owner's devices.
  Requested,
  /// Asked for before, or they have access already.
  Unchanged,
  LimitReached,
  /// Not offered (any more), or the user's own.
  NotOffered,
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
  /// Access through the team, and the calendar isn't offered to it (any more).
  NotOffered,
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

  /// Shares the calendar with `user` at `level`, or changes their level; `is_through_team` says that
  /// they added an offered calendar. Answers their request, if they had one. The caller checked that
  /// the account is an active member's.
  pub async fn set_calendar_share(
    &self,
    calendar: CalendarId,
    user: UserId,
    level: &CalendarShareLevel,
    is_through_team: bool,
    max_shares: u32,
  ) -> Result<SetShareOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let maybe_row = sqlx::query!(
      r#"SELECT conversation_id, team_share_level IS NOT NULL AS "is_offered!" FROM calendars
         WHERE id = $1 AND kind = 'personal' FOR NO KEY UPDATE"#,
      to_db(calendar),
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some((group, is_offered)) = maybe_row.and_then(|row| Some((row.conversation_id?, row.is_offered)))
    else {
      return Ok(SetShareOutcome::NotShared);
    };
    if is_through_team && !is_offered {
      return Ok(SetShareOutcome::NotOffered);
    }
    let answered = delete_request(&mut tx, calendar, user).await?;
    let maybe_current = sqlx::query!(
      "SELECT level, is_through_team FROM calendar_shares WHERE calendar_id = $1 AND user_id = $2",
      to_db(calendar),
      to_db(user),
    )
    .fetch_optional(&mut *tx)
    .await?;
    let is_same = maybe_current
      .as_ref()
      .is_some_and(|held| held.level == level.as_str() && held.is_through_team == is_through_team);
    if is_same {
      if answered {
        tx.commit().await?;
      }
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
      "INSERT INTO calendar_shares (calendar_id, user_id, level, is_through_team) VALUES ($1, $2, $3, $4)
       ON CONFLICT (calendar_id, user_id)
         DO UPDATE SET level = EXCLUDED.level, is_through_team = EXCLUDED.is_through_team",
      to_db(calendar),
      to_db(user),
      level.as_str(),
      is_through_team,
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
    let was_asking = delete_request(&mut tx, calendar, user).await?;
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
    if removed + left == 0 && !was_asking {
      return Ok(false);
    }
    bump_version(&mut tx, calendar).await?;
    tx.commit().await?;
    Ok(true)
  }

  /// Offers the calendar to everyone in the team, or changes the level of the offer and of everybody
  /// who added it.
  pub async fn set_calendar_team_share(
    &self,
    calendar: CalendarId,
    level: &CalendarShareLevel,
  ) -> Result<SetShareOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let maybe_row = sqlx::query!(
      "SELECT conversation_id, team_share_level FROM calendars
       WHERE id = $1 AND kind = 'personal' FOR NO KEY UPDATE",
      to_db(calendar),
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = maybe_row.filter(|row| row.conversation_id.is_some()) else {
      return Ok(SetShareOutcome::NotShared);
    };
    if row.team_share_level.as_deref() == Some(level.as_str()) {
      return Ok(SetShareOutcome::Unchanged);
    }
    sqlx::query!(
      "UPDATE calendars SET team_share_level = $2, team_shared_at = COALESCE(team_shared_at, now()) WHERE id = $1",
      to_db(calendar),
      level.as_str(),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "UPDATE calendar_shares SET level = $2 WHERE calendar_id = $1 AND is_through_team",
      to_db(calendar),
      level.as_str(),
    )
    .execute(&mut *tx)
    .await?;
    bump_version(&mut tx, calendar).await?;
    tx.commit().await?;
    Ok(SetShareOutcome::Stored {
      is_new: row.team_share_level.is_none(),
    })
  }

  /// Ends the offer with everything that hangs on it: who asked, and the access of everybody who
  /// added the calendar, who are returned. `None` if it wasn't offered.
  pub async fn end_calendar_team_share(&self, calendar: CalendarId) -> Result<Option<Vec<UserId>>, DbError> {
    let mut tx = self.pool().begin().await?;
    let maybe_row = sqlx::query!(
      "SELECT conversation_id, team_share_level FROM calendars
       WHERE id = $1 AND kind = 'personal' FOR NO KEY UPDATE",
      to_db(calendar),
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = maybe_row.filter(|row| row.team_share_level.is_some()) else {
      return Ok(None);
    };
    sqlx::query!(
      "UPDATE calendars SET team_share_level = NULL, team_shared_at = NULL WHERE id = $1",
      to_db(calendar),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "DELETE FROM calendar_share_requests WHERE calendar_id = $1",
      to_db(calendar),
    )
    .execute(&mut *tx)
    .await?;
    let ended = sqlx::query_scalar!(
      "DELETE FROM calendar_shares WHERE calendar_id = $1 AND is_through_team RETURNING user_id",
      to_db(calendar),
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
      "DELETE FROM memberships WHERE conversation_id = $1 AND user_id = ANY($2) AND role <> 'admin'",
      row.conversation_id,
      &ended,
    )
    .execute(&mut *tx)
    .await?;
    bump_version(&mut tx, calendar).await?;
    tx.commit().await?;
    ended.into_iter().map(from_db).collect::<Result<_, _>>().map(Some)
  }

  /// The calendar's offer to everyone in the team and who asked for it; `None` without one.
  pub async fn calendar_team_share(&self, calendar: CalendarId) -> Result<Option<StoredTeamShare>, DbError> {
    let maybe_level = sqlx::query_scalar!(
      "SELECT team_share_level FROM calendars WHERE id = $1",
      to_db(calendar),
    )
    .fetch_optional(self.pool())
    .await?
    .flatten();
    let Some(level) = maybe_level else {
      return Ok(None);
    };
    let requests = sqlx::query_scalar!(
      "SELECT user_id FROM calendar_share_requests WHERE calendar_id = $1 ORDER BY created_at, user_id",
      to_db(calendar),
    )
    .fetch_all(self.pool())
    .await?;
    Ok(Some(StoredTeamShare {
      level: CalendarShareLevel::from(level),
      requests: requests.into_iter().map(from_db).collect::<Result<_, _>>()?,
    }))
  }

  /// Asks for an offered calendar. Everybody with access or asking counts towards `max_shares`, so a
  /// request that is taken can also be granted. The caller checked that `user` is a member account.
  pub async fn request_calendar_share(
    &self,
    calendar: CalendarId,
    user: UserId,
    max_shares: u32,
  ) -> Result<RequestShareOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let is_offered = sqlx::query_scalar!(
      "SELECT c.id FROM calendars c JOIN users u ON u.id = c.owner_user_id
       WHERE c.id = $1 AND c.team_share_level IS NOT NULL AND c.owner_user_id <> $2 AND c.archived_at IS NULL
         AND u.kind = 'member' AND u.deactivated_at IS NULL
       FOR NO KEY UPDATE OF c",
      to_db(calendar),
      to_db(user),
    )
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    if !is_offered {
      return Ok(RequestShareOutcome::NotOffered);
    }
    let counts = sqlx::query!(
      r#"SELECT count(*) AS "all!", COALESCE(bool_or(user_id = $2), false) AS "is_known!" FROM (
           SELECT user_id FROM calendar_shares WHERE calendar_id = $1
           UNION SELECT user_id FROM calendar_share_requests WHERE calendar_id = $1
         ) AS held"#,
      to_db(calendar),
      to_db(user),
    )
    .fetch_one(&mut *tx)
    .await?;
    if counts.is_known {
      return Ok(RequestShareOutcome::Unchanged);
    }
    if counts.all >= i64::from(max_shares) {
      return Ok(RequestShareOutcome::LimitReached);
    }
    sqlx::query!(
      "INSERT INTO calendar_share_requests (calendar_id, user_id) VALUES ($1, $2)",
      to_db(calendar),
      to_db(user),
    )
    .execute(&mut *tx)
    .await?;
    bump_version(&mut tx, calendar).await?;
    tx.commit().await?;
    Ok(RequestShareOutcome::Requested)
  }

  /// Takes `user`'s request back; `false` if there was none (any more).
  pub async fn cancel_calendar_share_request(
    &self,
    calendar: CalendarId,
    user: UserId,
  ) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    if !delete_request(&mut tx, calendar, user).await? {
      return Ok(false);
    }
    bump_version(&mut tx, calendar).await?;
    tx.commit().await?;
    Ok(true)
  }

  /// The calendars active members offer to everyone in the team and `user` neither owns nor has, by
  /// the owner's name, after the calendar `maybe_after`.
  pub async fn list_calendar_offers(
    &self,
    user: UserId,
    maybe_after: Option<CalendarId>,
    limit: u32,
  ) -> Result<Vec<StoredCalendarOffer>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT c.id, c.owner_user_id AS "owner_user_id!", c.team_share_level AS "level!",
                c.team_shared_at AS "offered_at!",
                EXISTS (SELECT 1 FROM calendar_share_requests r
                          WHERE r.calendar_id = c.id AND r.user_id = $1) AS "is_requested!"
         FROM calendars c JOIN users u ON u.id = c.owner_user_id
         WHERE c.team_share_level IS NOT NULL AND c.archived_at IS NULL AND c.owner_user_id <> $1
           AND u.kind = 'member' AND u.deactivated_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM calendar_shares s WHERE s.calendar_id = c.id AND s.user_id = $1)
           AND ($2::bigint IS NULL OR (lower(u.display_name), c.id) > (
             SELECT lower(o.display_name), a.id FROM calendars a JOIN users o ON o.id = a.owner_user_id
               WHERE a.id = $2))
         ORDER BY lower(u.display_name), c.id
         LIMIT $3"#,
      to_db(user),
      maybe_after.map(to_db),
      i64::from(limit),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(StoredCalendarOffer {
          calendar_id: from_db(row.id)?,
          owner: from_db(row.owner_user_id)?,
          level: CalendarShareLevel::from(row.level),
          offered_at: row.offered_at,
          is_requested: row.is_requested,
        })
      })
      .collect()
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

/// Drops `user`'s request, answered or taken back; whether there was one.
async fn delete_request(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  calendar: CalendarId,
  user: UserId,
) -> Result<bool, DbError> {
  let deleted = sqlx::query!(
    "DELETE FROM calendar_share_requests WHERE calendar_id = $1 AND user_id = $2",
    to_db(calendar),
    to_db(user),
  )
  .execute(&mut **tx)
  .await?;
  Ok(deleted.rows_affected() > 0)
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
