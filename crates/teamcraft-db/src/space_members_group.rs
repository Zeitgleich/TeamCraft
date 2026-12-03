//! A space's `space_members` group (docs/calendar.md §5.2): one conversation per space whose members
//! are the space's members who aren't guests, kept so by a trigger on `space_members` (migration
//! 0118), and the encryption group of all the space's team calendars.

use teamcraft_proto::{ConversationId, ConversationKind, ConversationVisibility, HistoryPolicy, SpaceId};

use crate::conversation::{NewConversation, insert_conversation};
use crate::database::Database;
use crate::error::DbError;
use crate::idempotency::Created;
use crate::ids::{from_db, to_db};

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
}
