//! Followed threads, thread read positions and unread counts (PLAN.md §3).

use teamcraft_proto::{ConversationId, MessageId, ThreadId, UserId};

use crate::database::Database;
use crate::error::DbError;
use crate::ids::{from_db, from_db_opt, to_db, to_db_all};

/// A reply that was just stored in a thread.
#[derive(Debug, Clone)]
pub struct ThreadActivity<'a> {
  pub conversation: ConversationId,
  pub thread: ThreadId,
  pub message: MessageId,
  pub sender: UserId,
  /// Author of the thread's root message.
  pub root_sender: UserId,
  pub mentioned: &'a [UserId],
  /// What mentioned members follow who never chose (the workspace's default).
  pub follows_mentions_by_default: bool,
}

/// A thread the user follows, with counts relative to their read position.
#[derive(Debug, Clone)]
pub struct FollowedThread {
  pub conversation: ConversationId,
  pub thread: ThreadId,
  /// `started`, `replied`, `mentioned` or `manual`.
  pub reason: String,
  pub reply_count: u32,
  pub unread_count: u32,
  pub mention_count: u32,
  pub last_reply: MessageId,
  /// The user's thread read position; `None` while they read no reply.
  pub maybe_last_read: Option<MessageId>,
}

/// One user's standing in one thread right after a change, for `thread_update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStanding {
  pub user: UserId,
  /// `None`: the user doesn't follow the thread (unfollowed, or no longer a member).
  pub maybe_counts: Option<ThreadStandingCounts>,
}

/// A followed thread's counts for one user, relative to their read position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStandingCounts {
  /// `started`, `replied`, `mentioned` or `manual`.
  pub reason: String,
  pub reply_count: u32,
  pub unread_count: u32,
  pub mention_count: u32,
  /// `None` while the thread has no reply.
  pub maybe_last_reply: Option<MessageId>,
  pub maybe_last_read: Option<MessageId>,
}

/// Filter and page of the threads inbox.
#[derive(Debug, Clone)]
pub struct ThreadQuery {
  pub unread_only: bool,
  pub maybe_before: Option<MessageId>,
  pub limit: i64,
}

/// Unread top-level messages of one conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConversationUnreadRow {
  pub conversation: ConversationId,
  pub unread_count: u32,
  pub mention_count: u32,
}

/// Unread replies in followed threads, summed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThreadUnreadTotals {
  pub unread_thread_count: u32,
  pub mention_count: u32,
}

impl Database {
  /// Applies the automatic follow rules for a stored reply and returns every user whose follow
  /// state changed:
  ///
  /// - the sender follows (also again after an unfollow: replying is explicit),
  /// - the root author follows when somebody else replies,
  /// - mentioned members follow if they enabled `auto_follow_mentioned_threads` (or, when they never
  ///   chose, if the workspace default says so).
  ///
  /// Users who unfollowed manually are not brought back by anyone else's reply.
  pub async fn record_thread_activity(&self, activity: &ThreadActivity<'_>) -> Result<Vec<UserId>, DbError> {
    let mut tx = self.pool().begin().await?;
    let sender_reason = if activity.sender == activity.root_sender {
      "started"
    } else {
      "replied"
    };
    sqlx::query!(
      r#"INSERT INTO threads_followed (user_id, conversation_id, thread_id, state, reason, last_read_message_id)
         VALUES ($1, $2, $3, 'following', $4, $5)
         ON CONFLICT (user_id, conversation_id, thread_id) DO UPDATE SET
           reason = CASE WHEN threads_followed.state = 'unfollowed' THEN EXCLUDED.reason
                         ELSE threads_followed.reason END,
           state = 'following',
           last_read_message_id = GREATEST(COALESCE(threads_followed.last_read_message_id, 0),
                                           EXCLUDED.last_read_message_id),
           updated_at = now()"#,
      to_db(activity.sender),
      to_db(activity.conversation),
      to_db(activity.thread),
      sender_reason,
      to_db(activity.message),
    )
    .execute(&mut *tx)
    .await?;
    let mut changed = vec![activity.sender];

    let root_author = sqlx::query_scalar!(
      r#"INSERT INTO threads_followed (user_id, conversation_id, thread_id, state, reason)
         SELECT user_id, conversation_id, $3, 'following', 'started' FROM memberships
         WHERE conversation_id = $1 AND user_id = $2 AND user_id <> $4
         ON CONFLICT DO NOTHING RETURNING user_id"#,
      to_db(activity.conversation),
      to_db(activity.root_sender),
      to_db(activity.thread),
      to_db(activity.sender),
    )
    .fetch_all(&mut *tx)
    .await?;
    let mentioned = sqlx::query_scalar!(
      r#"INSERT INTO threads_followed (user_id, conversation_id, thread_id, state, reason)
         SELECT ms.user_id, ms.conversation_id, $3, 'following', 'mentioned'
         FROM memberships ms JOIN users u ON u.id = ms.user_id
         WHERE ms.conversation_id = $1 AND ms.user_id = ANY($2) AND ms.user_id <> $4
           AND COALESCE(u.auto_follow_mentioned_threads, $5)
         ON CONFLICT DO NOTHING RETURNING user_id"#,
      to_db(activity.conversation),
      &to_db_all(activity.mentioned),
      to_db(activity.thread),
      to_db(activity.sender),
      activity.follows_mentions_by_default,
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    for raw in root_author.into_iter().chain(mentioned) {
      changed.push(from_db(raw)?);
    }
    Ok(changed)
  }

  /// Follows (starting "from now": existing replies count as read) or unfollows a thread.
  pub async fn set_thread_follow(
    &self,
    user: UserId,
    conversation: ConversationId,
    thread: ThreadId,
    is_following: bool,
  ) -> Result<(), DbError> {
    if is_following {
      sqlx::query!(
        r#"INSERT INTO threads_followed (user_id, conversation_id, thread_id, state, reason, last_read_message_id)
           VALUES ($1, $2, $3, 'following', 'manual',
                   (SELECT MAX(id) FROM messages WHERE conversation_id = $2 AND thread_id = $3))
           ON CONFLICT (user_id, conversation_id, thread_id) DO UPDATE SET
             last_read_message_id = CASE WHEN threads_followed.state = 'unfollowed'
               THEN EXCLUDED.last_read_message_id ELSE threads_followed.last_read_message_id END,
             reason = CASE WHEN threads_followed.state = 'unfollowed' THEN 'manual'
               ELSE threads_followed.reason END,
             state = 'following', updated_at = now()"#,
        to_db(user),
        to_db(conversation),
        to_db(thread),
      )
      .execute(self.pool())
      .await?;
    } else {
      sqlx::query!(
        r#"INSERT INTO threads_followed (user_id, conversation_id, thread_id, state, reason)
           VALUES ($1, $2, $3, 'unfollowed', 'manual')
           ON CONFLICT (user_id, conversation_id, thread_id) DO UPDATE SET
             state = 'unfollowed', updated_at = now()"#,
        to_db(user),
        to_db(conversation),
        to_db(thread),
      )
      .execute(self.pool())
      .await?;
    }
    Ok(())
  }

  /// Moves the thread read position forward (never back). Returns `false` if the user does not
  /// follow the thread.
  pub async fn set_thread_read_position(
    &self,
    user: UserId,
    conversation: ConversationId,
    thread: ThreadId,
    message: MessageId,
  ) -> Result<bool, DbError> {
    let result = sqlx::query!(
      r#"UPDATE threads_followed
         SET last_read_message_id = GREATEST(COALESCE(last_read_message_id, 0), $4), updated_at = now()
         WHERE user_id = $1 AND conversation_id = $2 AND thread_id = $3 AND state = 'following'"#,
      to_db(user),
      to_db(conversation),
      to_db(thread),
      to_db(message),
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() > 0)
  }

  /// The user's followed threads in conversations they are still a member of, newest activity first.
  /// Fetches `limit + 1` rows so the caller can tell whether more exist.
  pub async fn list_followed_threads(
    &self,
    user: UserId,
    query: &ThreadQuery,
  ) -> Result<Vec<FollowedThread>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT tf.conversation_id, tf.thread_id, tf.reason, tf.last_read_message_id,
                COUNT(m.id) AS "reply_count!",
                MAX(m.id) AS "last_reply!",
                COUNT(m.id) FILTER (WHERE m.id > COALESCE(tf.last_read_message_id, 0) AND NOT m.is_imported
                                      AND NOT m.is_withdrawal AND m.deleted_at IS NULL
                                      AND m.sender_user_id <> tf.user_id) AS "unread!",
                COUNT(m.id) FILTER (WHERE m.id > COALESCE(tf.last_read_message_id, 0) AND NOT m.is_imported
                                      AND NOT m.is_withdrawal AND m.deleted_at IS NULL
                                      AND m.sender_user_id <> tf.user_id
                                      AND tf.user_id = ANY(m.mentioned_user_ids)) AS "mentions!"
         FROM threads_followed tf
         JOIN memberships ms ON ms.conversation_id = tf.conversation_id AND ms.user_id = tf.user_id
         JOIN messages m ON m.conversation_id = tf.conversation_id AND m.thread_id = tf.thread_id
         WHERE tf.user_id = $1 AND tf.state = 'following'
         GROUP BY tf.conversation_id, tf.thread_id, tf.reason, tf.last_read_message_id
         HAVING ($2::bigint IS NULL OR MAX(m.id) < $2)
            AND (NOT $3 OR COUNT(m.id) FILTER (WHERE m.id > COALESCE(tf.last_read_message_id, 0) AND NOT m.is_imported
                                                 AND NOT m.is_withdrawal AND m.deleted_at IS NULL
                                                 AND m.sender_user_id <> tf.user_id) > 0)
         ORDER BY MAX(m.id) DESC
         LIMIT $4"#,
      to_db(user),
      query.maybe_before.map(to_db),
      query.unread_only,
      query.limit + 1,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(FollowedThread {
          conversation: from_db(row.conversation_id)?,
          thread: from_db(row.thread_id)?,
          reason: row.reason,
          reply_count: saturating_u32(row.reply_count),
          unread_count: saturating_u32(row.unread),
          mention_count: saturating_u32(row.mentions),
          last_reply: from_db(row.last_reply)?,
          maybe_last_read: from_db_opt(row.last_read_message_id)?,
        })
      })
      .collect()
  }

  /// The standing in `thread` of `users`, and of every follower when `with_followers` (a new reply
  /// changes all their counts), counted like [`Self::list_followed_threads`]. A user who never
  /// followed the thread or left the conversation is listed as not following. One look at the
  /// thread's replies for the totals, then one index range per follower over their unread replies.
  pub async fn thread_standings(
    &self,
    conversation: ConversationId,
    thread: ThreadId,
    users: &[UserId],
    with_followers: bool,
  ) -> Result<Vec<ThreadStanding>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT tf.user_id, tf.state, tf.reason, tf.last_read_message_id,
                totals.reply_count AS "reply_count!", totals.last_reply,
                counted.unread AS "unread!", counted.mentions AS "mentions!"
         FROM threads_followed tf
         JOIN memberships ms ON ms.conversation_id = tf.conversation_id AND ms.user_id = tf.user_id
         CROSS JOIN (
           SELECT COUNT(*) AS reply_count, MAX(m.id) AS last_reply
           FROM messages m WHERE m.conversation_id = $1 AND m.thread_id = $2
         ) totals
         CROSS JOIN LATERAL (
           SELECT COUNT(*) AS unread,
                  COUNT(*) FILTER (WHERE tf.user_id = ANY(m.mentioned_user_ids)) AS mentions
           FROM messages m
           WHERE m.conversation_id = tf.conversation_id AND m.thread_id = tf.thread_id
             AND m.id > COALESCE(tf.last_read_message_id, 0) AND NOT m.is_imported
             AND NOT m.is_withdrawal AND m.deleted_at IS NULL
             AND m.sender_user_id <> tf.user_id
         ) counted
         WHERE tf.conversation_id = $1 AND tf.thread_id = $2
           AND (tf.user_id = ANY($3) OR ($4 AND tf.state = 'following'))"#,
      to_db(conversation),
      to_db(thread),
      &to_db_all(users),
      with_followers,
    )
    .fetch_all(self.pool())
    .await?;
    let mut standings = Vec::with_capacity(rows.len().max(users.len()));
    for row in rows {
      let user = from_db(row.user_id)?;
      let maybe_counts = if row.state == "following" {
        Some(ThreadStandingCounts {
          reason: row.reason,
          reply_count: saturating_u32(row.reply_count),
          unread_count: saturating_u32(row.unread),
          mention_count: saturating_u32(row.mentions),
          maybe_last_reply: from_db_opt(row.last_reply)?,
          maybe_last_read: from_db_opt(row.last_read_message_id)?,
        })
      } else {
        None
      };
      standings.push(ThreadStanding { user, maybe_counts });
    }
    for &user in users {
      if !standings.iter().any(|standing| standing.user == user) {
        standings.push(ThreadStanding {
          user,
          maybe_counts: None,
        });
      }
    }
    Ok(standings)
  }

  /// Unread top-level messages per conversation (only those with something unread), by what the
  /// server can see of docs/unread-model.md §4.2: messages from before the user joined, the user's
  /// own messages, imported history and withdrawals (a `deletes` row, and a message withdrawn under a
  /// legal hold) don't count. Reactions, edits, votes and pins are ciphertext like any message, so
  /// they do: the devices' own counts leave them out (§4.6). At most `max_counted` of the
  /// newest unread messages of a conversation are looked at, so the answer is `max_counted` for "that
  /// many or more" and the cost no longer depends on how long the user has not read a huge channel;
  /// mentions are counted among those messages.
  pub async fn conversation_unread_counts(
    &self,
    user: UserId,
    max_counted: u32,
  ) -> Result<Vec<ConversationUnreadRow>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT ms.conversation_id,
                counted.unread AS "unread!",
                counted.mentions AS "mentions!"
         FROM memberships ms
         CROSS JOIN LATERAL (
           SELECT COUNT(*) AS unread,
                  COUNT(*) FILTER (WHERE ms.user_id = ANY(newest.mentioned_user_ids)) AS mentions
           FROM (
             SELECT m.mentioned_user_ids
             FROM messages m
             WHERE m.conversation_id = ms.conversation_id AND m.thread_id IS NULL
               AND m.sender_user_id <> ms.user_id
               AND m.id > COALESCE(ms.last_read_message_id, 0) AND NOT m.is_imported
               AND NOT m.is_withdrawal AND m.deleted_at IS NULL
               AND m.id >= tc_snowflake_floor(ms.joined_at)
             ORDER BY m.id DESC
             LIMIT $2
           ) newest
         ) counted
         WHERE ms.user_id = $1 AND counted.unread > 0
         ORDER BY ms.conversation_id"#,
      to_db(user),
      i64::from(max_counted),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(ConversationUnreadRow {
          conversation: from_db(row.conversation_id)?,
          unread_count: saturating_u32(row.unread),
          mention_count: saturating_u32(row.mentions),
        })
      })
      .collect()
  }

  /// Unread and mention counts of one conversation for one member (zero when they are not a member
  /// or read everything), counted like [`Self::conversation_unread_counts`]. Cheap enough to run
  /// whenever the member's read position moves.
  pub async fn conversation_unread_count(
    &self,
    conversation: ConversationId,
    user: UserId,
    max_counted: u32,
  ) -> Result<ConversationUnreadRow, DbError> {
    let maybe_row = sqlx::query!(
      r#"SELECT counted.unread AS "unread!",
                counted.mentions AS "mentions!"
         FROM memberships ms
         CROSS JOIN LATERAL (
           SELECT COUNT(*) AS unread,
                  COUNT(*) FILTER (WHERE ms.user_id = ANY(newest.mentioned_user_ids)) AS mentions
           FROM (
             SELECT m.mentioned_user_ids
             FROM messages m
             WHERE m.conversation_id = ms.conversation_id AND m.thread_id IS NULL
               AND m.sender_user_id <> ms.user_id
               AND m.id > COALESCE(ms.last_read_message_id, 0) AND NOT m.is_imported
               AND NOT m.is_withdrawal AND m.deleted_at IS NULL
               AND m.id >= tc_snowflake_floor(ms.joined_at)
             ORDER BY m.id DESC
             LIMIT $3
           ) newest
         ) counted
         WHERE ms.conversation_id = $1 AND ms.user_id = $2"#,
      to_db(conversation),
      to_db(user),
      i64::from(max_counted),
    )
    .fetch_optional(self.pool())
    .await?;
    Ok(ConversationUnreadRow {
      conversation,
      unread_count: maybe_row.as_ref().map_or(0, |row| saturating_u32(row.unread)),
      mention_count: maybe_row.as_ref().map_or(0, |row| saturating_u32(row.mentions)),
    })
  }

  /// Number of followed threads with unread replies and the unread replies that mention the user.
  pub async fn thread_unread_totals(&self, user: UserId) -> Result<ThreadUnreadTotals, DbError> {
    let row = sqlx::query!(
      r#"SELECT COUNT(*) AS "threads!", COALESCE(SUM(t.mentions), 0)::bigint AS "mentions!"
         FROM (
           SELECT COUNT(m.id) FILTER (WHERE tf.user_id = ANY(m.mentioned_user_ids)) AS mentions
           FROM threads_followed tf
           JOIN memberships ms ON ms.conversation_id = tf.conversation_id AND ms.user_id = tf.user_id
           JOIN messages m ON m.conversation_id = tf.conversation_id AND m.thread_id = tf.thread_id
           WHERE tf.user_id = $1 AND tf.state = 'following'
             AND m.id > COALESCE(tf.last_read_message_id, 0) AND NOT m.is_imported AND m.sender_user_id <> tf.user_id
             AND NOT m.is_withdrawal AND m.deleted_at IS NULL
           GROUP BY tf.conversation_id, tf.thread_id
         ) t"#,
      to_db(user),
    )
    .fetch_one(self.pool())
    .await?;
    Ok(ThreadUnreadTotals {
      unread_thread_count: saturating_u32(row.threads),
      mention_count: saturating_u32(row.mentions),
    })
  }
}

fn saturating_u32(count: i64) -> u32 {
  u32::try_from(count).unwrap_or(u32::MAX)
}
