//! Leaving and deleting channels and spaces (issue #1130, e2ee.md §4.6). A check, the change and who
//! remains happen under one lock on the conversation, so a leave, a join, a restore and a deletion at
//! the same moment see each other. Deleting only marks the row, removes the memberships and records the
//! deletion for the members' devices, in one transaction; background work then clears storage and rows in batches, because a big channel would outlast the request.

use sqlx::{Postgres, Transaction};
use teamcraft_proto::{ChannelRole, ConversationId, ConversationKind, SpaceId, UserId};

use crate::audit::NewAuditEntry;
use crate::database::Database;
use crate::error::DbError;
use crate::ids::{from_db, from_db_opt, to_db, to_db_all};
use crate::legal_hold::HoldEvidence;
use crate::push_retry::delete_push_retries_of;

/// Messages removed in one statement while a channel's rows are cleared.
const MESSAGE_BATCH: i64 = 5_000;

/// A channel's signed deletion to keep with its mark (e2ee.md §4.6): bytes the server never verifies.
#[derive(Debug, Clone)]
pub struct DeletionSignature {
  /// The epoch the document names; the deletion only goes through for the group's current one.
  pub epoch: u64,
  pub payload: Vec<u8>,
  pub signature: Vec<u8>,
}

/// A space's signed deletion to keep with its mark (e2ee.md §4.6.5, D7): bytes the server never
/// verifies, kept once for the space and named to the devices of its channels' members.
#[derive(Debug, Clone)]
pub struct SpaceDeletionSignature {
  pub payload: Vec<u8>,
  pub signature: Vec<u8>,
}

/// A deleted space's kept signature.
#[derive(Debug, Clone)]
pub struct StoredSpaceDeletionSignature {
  pub space: SpaceId,
  pub payload: Vec<u8>,
  pub signature: Vec<u8>,
}

/// A channel the deleter of a space is shown (`GET /spaces/{id}/deletion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceDeletionPreviewRow {
  pub conversation: ConversationId,
  pub name: String,
  pub epoch: u64,
}

/// A deleted conversation's kept signature.
#[derive(Debug, Clone)]
pub struct StoredDeletionSignature {
  pub conversation: ConversationId,
  pub payload: Vec<u8>,
  pub signature: Vec<u8>,
}

/// What a removal is decided on, read under the conversation's lock.
#[derive(Debug, Clone)]
pub struct ChannelFacts {
  pub kind: ConversationKind,
  pub is_private: bool,
  pub is_archived: bool,
  /// The inactivity policy archived it (issue #212), and nobody restored it since.
  pub is_archived_by_policy: bool,
  pub is_imported: bool,
  pub maybe_importer: Option<UserId>,
  pub members: Vec<(UserId, ChannelRole)>,
}

impl ChannelFacts {
  pub fn is_channel(&self) -> bool {
    self.kind == ConversationKind::Channel
  }
}

/// What a removal comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalStep {
  /// The user isn't a member any more.
  Nothing,
  Remove,
  /// The last member leaves a private channel and said to delete it.
  DeleteChannel,
}

/// What happened, with who was in the conversation before.
#[derive(Debug, Clone)]
pub struct RemovalDone {
  pub step: RemovalStep,
  pub was_importer: bool,
  pub members: Vec<UserId>,
}

/// A channel of a space being deleted.
#[derive(Debug, Clone)]
pub struct SpaceChannelFacts {
  pub conversation: ConversationId,
  /// The group's epoch (0 before its first commit), locked like a channel's deletion locks it.
  pub epoch: u64,
  pub is_private: bool,
  pub maybe_importer: Option<UserId>,
  pub members: Vec<UserId>,
}

/// A marked deletion: the conversations with who was in them, and who was in the space.
#[derive(Debug, Clone, Default)]
pub struct SpaceDeletion {
  pub channels: Vec<(ConversationId, Vec<UserId>)>,
  pub members: Vec<UserId>,
}

/// What leaving a space came to.
#[derive(Debug, Clone, Default)]
pub struct SpaceLeft {
  pub left: Vec<ConversationId>,
  /// Those of them the leaver was the last member of, deleted by it.
  pub deleted: Vec<ConversationId>,
}

/// What a confirmation says and whether the caller may go on: the channels of a space, and those
/// private ones the viewer isn't in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpaceChannelCounts {
  pub channels: u32,
  pub hidden_private: u32,
}

impl Database {
  /// The facts without changing anything: the check a client asks before it touches the MLS group.
  pub async fn channel_facts(&self, conversation: ConversationId) -> Result<Option<ChannelFacts>, DbError> {
    let mut tx = self.pool().begin().await?;
    let facts = lock_facts(&mut tx, conversation, false).await?;
    tx.commit().await?;
    Ok(facts)
  }

  /// Removes `user` as `decide` says, under the conversation's lock. A deletion also marks the
  /// channel and writes `audit` in the same transaction. `decide` also gets the legal holds, read
  /// under that lock ([`HoldEvidence`], issue #2143).
  pub async fn remove_member_locked<E: From<DbError>>(
    &self,
    conversation: ConversationId,
    user: UserId,
    audit: &NewAuditEntry<'_>,
    decide: impl FnOnce(&ChannelFacts, &HoldEvidence) -> Result<RemovalStep, E>,
  ) -> Result<RemovalDone, E> {
    let mut tx = self.pool().begin().await.map_err(DbError::from)?;
    let Some(facts) = lock_facts(&mut tx, conversation, true).await? else {
      return Ok(RemovalDone {
        step: RemovalStep::Nothing,
        was_importer: false,
        members: Vec::new(),
      });
    };
    let evidence = Self::hold_evidence_in(&mut tx, &[conversation]).await?;
    let step = decide(&facts, &evidence)?;
    let members: Vec<UserId> = facts.members.iter().map(|(member, _)| *member).collect();
    let was_importer = step == RemovalStep::Remove && facts.maybe_importer == Some(user);
    match step {
      RemovalStep::Nothing => {},
      RemovalStep::Remove => {
        sqlx::query!(
          "UPDATE conversations SET importer_user_id = NULL WHERE id = $1 AND importer_user_id = $2",
          to_db(conversation),
          to_db(user),
        )
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
        sqlx::query!(
          "DELETE FROM memberships WHERE conversation_id = $1 AND user_id = $2",
          to_db(conversation),
          to_db(user),
        )
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
      },
      RemovalStep::DeleteChannel => {
        mark_deleted(&mut tx, conversation, &members, None).await?;
        Self::record_audit_in(&mut tx, audit).await?;
      },
    }
    tx.commit().await.map_err(DbError::from)?;
    Ok(RemovalDone {
      step,
      was_importer,
      members,
    })
  }

  /// Marks a channel deleted if `decide` allows it, given the facts and the group's epoch (both held
  /// still by locks) and the legal holds read under those locks ([`HoldEvidence`], issue #2143), with
  /// one audit row and the signature it came with, if any. `None` when it is gone.
  pub async fn delete_channel_locked<E: From<DbError>>(
    &self,
    conversation: ConversationId,
    audit: &NewAuditEntry<'_>,
    maybe_signature: Option<&DeletionSignature>,
    decide: impl FnOnce(&ChannelFacts, u64, &HoldEvidence) -> Result<(), E>,
  ) -> Result<Option<Vec<UserId>>, E> {
    let mut tx = self.pool().begin().await.map_err(DbError::from)?;
    // The epoch first, in the order of a commit: it holds this row and then needs a share lock on the
    // conversation for its foreign keys, so the other order could deadlock.
    let epoch = lock_epoch(&mut tx, conversation).await?;
    let Some(facts) = lock_facts(&mut tx, conversation, true).await? else {
      return Ok(None);
    };
    let evidence = Self::hold_evidence_in(&mut tx, &[conversation]).await?;
    decide(&facts, epoch, &evidence)?;
    let members: Vec<UserId> = facts.members.iter().map(|(member, _)| *member).collect();
    mark_deleted(&mut tx, conversation, &members, maybe_signature).await?;
    Self::record_audit_in(&mut tx, audit).await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(Some(members))
  }

  /// Marks a space and all of its conversations deleted if `decide` allows it, given their facts and
  /// their groups' epochs (held still by locks) and the legal holds read under those locks
  /// ([`HoldEvidence`], issue #2143), with one audit row and the signature it came with, if any.
  /// `None` when it is gone.
  pub async fn delete_space_locked<E: From<DbError>>(
    &self,
    space: SpaceId,
    audit: &NewAuditEntry<'_>,
    maybe_signature: Option<&SpaceDeletionSignature>,
    decide: impl FnOnce(&[SpaceChannelFacts], &HoldEvidence) -> Result<(), E>,
  ) -> Result<Option<SpaceDeletion>, E> {
    let mut tx = self.pool().begin().await.map_err(DbError::from)?;
    let is_there = sqlx::query_scalar!(
      "SELECT id FROM spaces WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
      to_db(space),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(DbError::from)?;
    if is_there.is_none() {
      return Ok(None);
    }
    // The epochs before the conversations, in the order of a commit (`delete_channel_locked`).
    let epochs = sqlx::query!(
      r#"SELECT h.conversation_id, h.epoch FROM mls_epoch_heads h
         JOIN conversations c ON c.id = h.conversation_id
         WHERE c.space_id = $1 AND c.deleted_at IS NULL
         ORDER BY h.conversation_id FOR UPDATE OF h"#,
      to_db(space),
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(DbError::from)?;
    let rows = sqlx::query!(
      r#"SELECT id, visibility, importer_user_id FROM conversations
         WHERE space_id = $1 AND deleted_at IS NULL ORDER BY id FOR UPDATE"#,
      to_db(space),
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(DbError::from)?;
    let mut deletion = SpaceDeletion::default();
    let mut facts = Vec::with_capacity(rows.len());
    for row in rows {
      let members = member_ids(&mut tx, row.id).await?;
      let epoch = epochs
        .iter()
        .find(|head| head.conversation_id == row.id)
        .map_or(0, |head| u64::try_from(head.epoch).unwrap_or(u64::MAX));
      facts.push(SpaceChannelFacts {
        conversation: from_db(row.id)?,
        epoch,
        is_private: row.visibility == "private",
        maybe_importer: from_db_opt(row.importer_user_id)?,
        members: members.clone(),
      });
      deletion.channels.push((from_db(row.id)?, members));
    }
    let channels: Vec<ConversationId> = facts.iter().map(|channel| channel.conversation).collect();
    let evidence = Self::hold_evidence_in(&mut tx, &channels).await?;
    decide(&facts, &evidence)?;
    if let Some(signed) = maybe_signature {
      sqlx::query!(
        r#"INSERT INTO space_deletion_signatures (space_id, payload, signature)
           VALUES ($1, $2, $3) ON CONFLICT DO NOTHING"#,
        to_db(space),
        &signed.payload,
        &signed.signature,
      )
      .execute(&mut *tx)
      .await
      .map_err(DbError::from)?;
      let channels: Vec<i64> = deletion
        .channels
        .iter()
        .map(|(channel, _)| to_db(*channel))
        .collect();
      sqlx::query!(
        r#"INSERT INTO space_deletion_channels (conversation_id, space_id)
           SELECT unnest($1::bigint[]), $2 ON CONFLICT DO NOTHING"#,
        &channels,
        to_db(space),
      )
      .execute(&mut *tx)
      .await
      .map_err(DbError::from)?;
    }
    for (channel, members) in &deletion.channels {
      mark_deleted(&mut tx, *channel, members, None).await?;
    }
    let space_members = sqlx::query_scalar!(
      "DELETE FROM space_members WHERE space_id = $1 RETURNING user_id",
      to_db(space),
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(DbError::from)?;
    deletion.members = space_members
      .into_iter()
      .map(from_db)
      .collect::<Result<_, DbError>>()?;
    sqlx::query!("UPDATE spaces SET deleted_at = now() WHERE id = $1", to_db(space))
      .execute(&mut *tx)
      .await
      .map_err(DbError::from)?;
    Self::record_audit_in(&mut tx, audit).await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(Some(deletion))
  }

  /// What deleting these spaces would take, as `viewer` sees it.
  pub async fn space_channel_counts(
    &self,
    viewer: UserId,
    spaces: &[SpaceId],
  ) -> Result<Vec<(SpaceId, SpaceChannelCounts)>, DbError> {
    let ids: Vec<i64> = spaces.iter().map(|space| to_db(*space)).collect();
    let rows = sqlx::query!(
      r#"SELECT c.space_id AS "space_id!", count(*) AS "channels!",
                count(*) FILTER (WHERE c.visibility = 'private' AND m.user_id IS NULL) AS "hidden!"
         FROM conversations c
         LEFT JOIN memberships m ON m.conversation_id = c.id AND m.user_id = $1
         WHERE c.space_id = ANY($2) AND c.deleted_at IS NULL
         GROUP BY c.space_id"#,
      to_db(viewer),
      &ids,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok((
          from_db(row.space_id)?,
          SpaceChannelCounts {
            channels: u32::try_from(row.channels).unwrap_or(u32::MAX),
            hidden_private: u32::try_from(row.hidden).unwrap_or(u32::MAX),
          },
        ))
      })
      .collect()
  }

  /// The channels deleting `space` takes as `viewer` may see them (public ones, those they are in,
  /// all of them with `sees_all`), with their names and their groups' epochs now, oldest first.
  pub async fn space_deletion_preview(
    &self,
    space: SpaceId,
    viewer: UserId,
    sees_all: bool,
  ) -> Result<Vec<SpaceDeletionPreviewRow>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT c.id, c.name, h.epoch AS "maybe_epoch?" FROM conversations c
         LEFT JOIN mls_epoch_heads h ON h.conversation_id = c.id
         WHERE c.space_id = $1 AND c.deleted_at IS NULL
           AND ($3 OR c.visibility <> 'private' OR EXISTS
             (SELECT 1 FROM memberships m WHERE m.conversation_id = c.id AND m.user_id = $2))
         ORDER BY c.id"#,
      to_db(space),
      to_db(viewer),
      sees_all,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(SpaceDeletionPreviewRow {
          conversation: from_db(row.id)?,
          name: row.name.unwrap_or_default(),
          epoch: row
            .maybe_epoch
            .map_or(0, |epoch| u64::try_from(epoch).unwrap_or(u64::MAX)),
        })
      })
      .collect()
  }

  /// Channels marked deleted and not cleared yet, with their pictures' keys, at most `limit`.
  pub async fn marked_deleted_conversations(
    &self,
    limit: i64,
  ) -> Result<Vec<(ConversationId, Option<String>)>, DbError> {
    let rows = sqlx::query!(
      "SELECT id, image_key FROM conversations WHERE deleted_at IS NOT NULL ORDER BY id LIMIT $1",
      limit,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.id)?, row.image_key)))
      .collect()
  }

  /// Clears the rows of a marked conversation, its objects being gone: messages in batches, then the
  /// row with what hangs on it. Finished attachments go; an upload still running stays without a
  /// conversation, and the sweep of unfinished uploads frees what it leaves. Idempotent.
  pub async fn clear_deleted_conversation(&self, conversation: ConversationId) -> Result<(), DbError> {
    loop {
      let removed = sqlx::query!(
        r#"DELETE FROM messages WHERE id IN
             (SELECT id FROM messages WHERE conversation_id = $1 ORDER BY id LIMIT $2)"#,
        to_db(conversation),
        MESSAGE_BATCH,
      )
      .execute(self.pool())
      .await?
      .rows_affected();
      if removed == 0 {
        break;
      }
    }
    loop {
      let removed = sqlx::query!(
        r#"DELETE FROM mls_messages WHERE id IN
             (SELECT id FROM mls_messages WHERE conversation_id = $1 ORDER BY id LIMIT $2)"#,
        to_db(conversation),
        MESSAGE_BATCH,
      )
      .execute(self.pool())
      .await?
      .rows_affected();
      if removed == 0 {
        break;
      }
    }
    let mut tx = self.pool().begin().await?;
    // A signed deletion's log stays for the devices that were away, until the signature goes.
    sqlx::query!(
      r#"DELETE FROM channel_role_log WHERE conversation_id = $1 AND NOT EXISTS
           (SELECT 1 FROM conversation_deletion_signatures s WHERE s.conversation_id = $1)"#,
      to_db(conversation),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "DELETE FROM attachments WHERE conversation_id = $1 AND completed_at IS NOT NULL",
      to_db(conversation),
    )
    .execute(&mut *tx)
    .await?;
    // Normally gone with the marking; a wake-up queued by a send racing it is removed here.
    delete_push_retries_of(&mut tx, &[to_db(conversation)]).await?;
    sqlx::query!(
      "DELETE FROM conversations WHERE id = $1 AND deleted_at IS NOT NULL",
      to_db(conversation),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
  }

  /// The signatures of the deletions this user's devices are told about
  /// ([`Self::deleted_conversations_of`]).
  pub async fn deletion_signatures_of(&self, user: UserId) -> Result<Vec<StoredDeletionSignature>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT s.conversation_id, s.payload, s.signature
         FROM deleted_conversations d
         JOIN conversation_deletion_signatures s ON s.conversation_id = d.conversation_id
         WHERE d.user_id = $1 ORDER BY s.conversation_id"#,
      to_db(user),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(StoredDeletionSignature {
          conversation: from_db(row.conversation_id)?,
          payload: row.payload,
          signature: row.signature,
        })
      })
      .collect()
  }

  /// The signed deletions of spaces whose channels this user's devices are told were deleted
  /// ([`Self::deleted_conversations_of`]), each once.
  pub async fn space_deletion_signatures_of(
    &self,
    user: UserId,
  ) -> Result<Vec<StoredSpaceDeletionSignature>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT s.space_id, s.payload, s.signature FROM space_deletion_signatures s
         WHERE EXISTS (SELECT 1 FROM space_deletion_channels c
           JOIN deleted_conversations d ON d.conversation_id = c.conversation_id
           WHERE c.space_id = s.space_id AND d.user_id = $1)
         ORDER BY s.space_id"#,
      to_db(user),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(StoredSpaceDeletionSignature {
          space: from_db(row.space_id)?,
          payload: row.payload,
          signature: row.signature,
        })
      })
      .collect()
  }

  /// Whether `user` may still read the role log of a deleted conversation: they were told of its
  /// signed deletion, and verifying it may take entries their device missed.
  pub async fn can_read_deleted_role_log(
    &self,
    user: UserId,
    conversation: ConversationId,
  ) -> Result<bool, DbError> {
    let found = sqlx::query_scalar!(
      r#"SELECT 1 AS "found!" FROM deleted_conversations d
         JOIN conversation_deletion_signatures s ON s.conversation_id = d.conversation_id
         WHERE d.user_id = $1 AND d.conversation_id = $2"#,
      to_db(user),
      to_db(conversation),
    )
    .fetch_optional(self.pool())
    .await?;
    Ok(found.is_some())
  }

  /// Spaces marked deleted whose conversations are cleared, with their pictures' keys.
  pub async fn cleared_deleted_spaces(&self, limit: i64) -> Result<Vec<(SpaceId, Option<String>)>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT s.id, s.image_key FROM spaces s
         WHERE s.deleted_at IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM conversations c WHERE c.space_id = s.id)
         ORDER BY s.id LIMIT $1"#,
      limit,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.id)?, row.image_key)))
      .collect()
  }

  pub async fn clear_deleted_space(&self, space: SpaceId) -> Result<(), DbError> {
    sqlx::query!(
      "DELETE FROM spaces WHERE id = $1 AND deleted_at IS NOT NULL",
      to_db(space),
    )
    .execute(self.pool())
    .await?;
    Ok(())
  }
}

/// Reads what a removal is decided on, with the row locked when `is_for_update`. `None` when the
/// conversation is gone or marked deleted.
async fn lock_facts(
  tx: &mut Transaction<'_, Postgres>,
  conversation: ConversationId,
  is_for_update: bool,
) -> Result<Option<ChannelFacts>, DbError> {
  let row = sqlx::query!(
    r#"SELECT kind, visibility, archived_at IS NOT NULL AS "is_archived!", importer_user_id,
              COALESCE(archive_origin = 'inactivity', false) AS "is_archived_by_policy!",
              imported_through_message_id, deleted_at IS NOT NULL AS "is_deleted!"
       FROM conversations WHERE id = $1"#,
    to_db(conversation),
  )
  .fetch_optional(&mut **tx)
  .await?;
  if is_for_update {
    sqlx::query_scalar!(
      "SELECT id FROM conversations WHERE id = $1 FOR UPDATE",
      to_db(conversation),
    )
    .fetch_optional(&mut **tx)
    .await?;
  }
  let Some(row) = row.filter(|row| !row.is_deleted) else {
    return Ok(None);
  };
  let members = sqlx::query!(
    "SELECT user_id, role FROM memberships WHERE conversation_id = $1",
    to_db(conversation),
  )
  .fetch_all(&mut **tx)
  .await?;
  Ok(Some(ChannelFacts {
    kind: ConversationKind::from(row.kind),
    is_private: row.visibility == "private",
    is_archived: row.is_archived,
    is_archived_by_policy: row.is_archived_by_policy,
    is_imported: row.imported_through_message_id.is_some(),
    maybe_importer: from_db_opt(row.importer_user_id)?,
    members: members
      .into_iter()
      .map(|member| Ok((from_db(member.user_id)?, ChannelRole::from(member.role))))
      .collect::<Result<_, DbError>>()?,
  }))
}

/// The group's epoch (0 before its first commit), locked: a commit racing the deletion waits, and
/// then finds the memberships gone or a higher epoch, which a verifying device takes as stale.
async fn lock_epoch(
  tx: &mut Transaction<'_, Postgres>,
  conversation: ConversationId,
) -> Result<u64, DbError> {
  let epoch = sqlx::query_scalar!(
    "SELECT epoch FROM mls_epoch_heads WHERE conversation_id = $1 FOR UPDATE",
    to_db(conversation),
  )
  .fetch_optional(&mut **tx)
  .await?;
  Ok(epoch.map_or(0, |epoch| u64::try_from(epoch).unwrap_or(u64::MAX)))
}

async fn member_ids(tx: &mut Transaction<'_, Postgres>, conversation: i64) -> Result<Vec<UserId>, DbError> {
  let ids = sqlx::query_scalar!(
    "SELECT user_id FROM memberships WHERE conversation_id = $1",
    conversation,
  )
  .fetch_all(&mut **tx)
  .await?;
  ids.into_iter().map(from_db).collect()
}

async fn mark_deleted(
  tx: &mut Transaction<'_, Postgres>,
  conversation: ConversationId,
  members: &[UserId],
  maybe_signature: Option<&DeletionSignature>,
) -> Result<(), DbError> {
  if let Some(signed) = maybe_signature {
    sqlx::query!(
      r#"INSERT INTO conversation_deletion_signatures (conversation_id, payload, signature)
         VALUES ($1, $2, $3) ON CONFLICT DO NOTHING"#,
      to_db(conversation),
      &signed.payload,
      &signed.signature,
    )
    .execute(&mut **tx)
    .await?;
  }
  sqlx::query!(
    "UPDATE conversations SET deleted_at = now() WHERE id = $1",
    to_db(conversation),
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    r#"INSERT INTO deleted_conversations (user_id, conversation_id)
       SELECT unnest($1::bigint[]), $2 ON CONFLICT DO NOTHING"#,
    &to_db_all(members),
    to_db(conversation),
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "DELETE FROM memberships WHERE conversation_id = $1",
    to_db(conversation),
  )
  .execute(&mut **tx)
  .await?;
  delete_push_retries_of(tx, &[to_db(conversation)]).await?;
  Ok(())
}

/// Leaving a space: of the channels `user` just left, marks those nobody is in any more deleted, if
/// private and not imported, and records it for `user`'s other devices. Returns them.
pub(crate) async fn mark_memberless_private_deleted(
  tx: &mut Transaction<'_, Postgres>,
  left: &[i64],
  kept: &[ConversationId],
  user: UserId,
) -> Result<Vec<i64>, DbError> {
  let kept = to_db_all(kept);
  let deleted = sqlx::query_scalar!(
    r#"UPDATE conversations c SET deleted_at = now()
       WHERE c.id = ANY($1) AND c.kind = 'channel' AND c.visibility = 'private'
         AND c.imported_through_message_id IS NULL AND c.importer_user_id IS NULL
         AND NOT c.id = ANY($2)
         AND NOT EXISTS (SELECT 1 FROM memberships m WHERE m.conversation_id = c.id)
       RETURNING c.id"#,
    left,
    &kept,
  )
  .fetch_all(&mut **tx)
  .await?;
  sqlx::query!(
    r#"INSERT INTO deleted_conversations (user_id, conversation_id)
       SELECT $1, unnest($2::bigint[]) ON CONFLICT DO NOTHING"#,
    to_db(user),
    &deleted,
  )
  .execute(&mut **tx)
  .await?;
  delete_push_retries_of(tx, &deleted).await?;
  Ok(deleted)
}
