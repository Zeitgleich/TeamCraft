//! A space's `space_members` group (docs/calendar.md §5.2): one conversation per space whose members
//! are the space's members who aren't guests, kept so by a trigger on `space_members` (migration
//! 0118), and the encryption group of all the space's team calendars. And the workspace's one
//! `workspace_members` group (§4.2a): the member accounts (no guests, no bots), kept so by a trigger
//! on `users` (migration 0122), the encryption group of the whole-team calendars.

use teamcraft_proto::{
  ConversationId, ConversationKind, ConversationVisibility, HistoryPolicy, SpaceId, UserId,
};

use crate::conversation::{NewConversation, insert_conversation};
use crate::database::Database;
use crate::error::DbError;
use crate::idempotency::Created;
use crate::ids::{from_db, to_db};

/// The transaction lock that makes the workspace's members group once.
const WORKSPACE_MEMBERS_GROUP_LOCK: i64 = 0x5443_574d; // "TCWM"

impl Database {
  /// The space's members group: the existing one, or `new_id` made now with every member of the
  /// space who isn't a guest. Either way the space's team calendars without a group are linked to
  /// it. Two callers at once get the same group: the space row is locked first.
  pub async fn ensure_space_members_group(
    &self,
    space: SpaceId,
    new_id: ConversationId,
  ) -> Result<Created<ConversationId>, DbError> {
    let mut tx = self.pool().begin().await?;
    sqlx::query_scalar!(
      "SELECT id FROM spaces WHERE id = $1 FOR NO KEY UPDATE",
      to_db(space)
    )
    .fetch_one(&mut *tx)
    .await?;
    let maybe_existing = sqlx::query_scalar!(
      r#"SELECT id FROM conversations
         WHERE space_id = $1 AND kind = 'space_members' AND deleted_at IS NULL"#,
      to_db(space)
    )
    .fetch_optional(&mut *tx)
    .await?;
    let created = match maybe_existing {
      Some(existing) => Created {
        id: from_db(existing)?,
        is_new: false,
      },
      None => {
        insert_conversation(
          &mut tx,
          &NewConversation {
            id: new_id,
            maybe_space: Some(space),
            kind: ConversationKind::SpaceMembers,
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
          r#"INSERT INTO memberships (conversation_id, user_id, role)
             SELECT $1, sm.user_id, 'member' FROM space_members sm
             WHERE sm.space_id = $2 AND sm.role <> 'guest'"#,
          to_db(new_id),
          to_db(space)
        )
        .execute(&mut *tx)
        .await?;
        Created {
          id: new_id,
          is_new: true,
        }
      },
    };
    sqlx::query!(
      r#"UPDATE calendars SET conversation_id = $1, version = version + 1, updated_at = now()
         WHERE space_id = $2 AND kind = 'team' AND conversation_id IS NULL"#,
      to_db(created.id),
      to_db(space)
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(created)
  }

  /// The space's members group, if one was made.
  pub async fn space_members_group(&self, space: SpaceId) -> Result<Option<ConversationId>, DbError> {
    let maybe_id = sqlx::query_scalar!(
      r#"SELECT id FROM conversations
         WHERE space_id = $1 AND kind = 'space_members' AND deleted_at IS NULL"#,
      to_db(space)
    )
    .fetch_optional(self.pool())
    .await?;
    maybe_id.map(from_db).transpose()
  }

  /// The workspace's members group: the existing one, or `new_id` made now with every member
  /// account that is active. Either way the whole-team calendars without a group are linked to it.
  /// Two callers at once get the same group: a transaction lock orders them.
  pub async fn ensure_workspace_members_group(
    &self,
    new_id: ConversationId,
  ) -> Result<Created<ConversationId>, DbError> {
    let mut tx = self.pool().begin().await?;
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", WORKSPACE_MEMBERS_GROUP_LOCK)
      .execute(&mut *tx)
      .await?;
    let maybe_existing = sqlx::query_scalar!(
      r#"SELECT id FROM conversations WHERE kind = 'workspace_members' AND deleted_at IS NULL"#
    )
    .fetch_optional(&mut *tx)
    .await?;
    let created = match maybe_existing {
      Some(existing) => Created {
        id: from_db(existing)?,
        is_new: false,
      },
      None => {
        insert_conversation(
          &mut tx,
          &NewConversation {
            id: new_id,
            maybe_space: None,
            kind: ConversationKind::WorkspaceMembers,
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
          r#"INSERT INTO memberships (conversation_id, user_id, role)
             SELECT $1, u.id, 'member' FROM users u
             WHERE u.kind = 'member' AND u.deactivated_at IS NULL"#,
          to_db(new_id)
        )
        .execute(&mut *tx)
        .await?;
        Created {
          id: new_id,
          is_new: true,
        }
      },
    };
    sqlx::query!(
      r#"UPDATE calendars SET conversation_id = $1, version = version + 1, updated_at = now()
         WHERE kind = 'workspace' AND conversation_id IS NULL"#,
      to_db(created.id)
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(created)
  }

  /// The active member accounts (no guests, no bots): who reads the whole-team calendars.
  pub async fn active_member_ids(&self) -> Result<Vec<UserId>, DbError> {
    let ids = sqlx::query_scalar!(
      r#"SELECT id FROM users WHERE kind = 'member' AND deactivated_at IS NULL ORDER BY id"#
    )
    .fetch_all(self.pool())
    .await?;
    ids.into_iter().map(from_db).collect()
  }

  /// The workspace's members group, if one was made.
  pub async fn workspace_members_group(&self) -> Result<Option<ConversationId>, DbError> {
    let maybe_id = sqlx::query_scalar!(
      r#"SELECT id FROM conversations WHERE kind = 'workspace_members' AND deleted_at IS NULL"#
    )
    .fetch_optional(self.pool())
    .await?;
    maybe_id.map(from_db).transpose()
  }
}
