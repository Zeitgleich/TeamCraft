//! Calendars and their objects (docs/calendar.md §4, §11): personal calendars of one user, team
//! calendars of a space, whole-team calendars of the workspace (§4.2a), and events, tasks and occurrence overrides with revisions, tombstones and
//! a change number per calendar that devices sync by.
//!
//! An object write locks its calendar's row: writes to one calendar take their change numbers one
//! after the other, so every number below a committed one is committed too, and a sync that read up
//! to a number never misses an earlier write.

use teamcraft_proto::{
  Base64Bytes, CalendarDetails, CalendarEditRule, CalendarEntryKind, CalendarEventId, CalendarId,
  CalendarKind, CalendarOccurrenceKey, CalendarPayload, CalendarProtection, ConversationId, DeviceId,
  ICalendarText, IdempotencyKey, SealedCalendarPayload, SpaceId, UserId,
};
use time::OffsetDateTime;

use crate::calendar_access::CalendarObjectName;
use crate::database::Database;
use crate::error::DbError;
use crate::idempotency::{IdempotentKind, claim_key};
use crate::ids::{from_db, from_db_opt, to_db};

/// Calendars whose old tombstones one pruning run handles; the next run takes the rest.
const PRUNE_CALENDARS_PER_RUN: i64 = 100;
/// The transaction lock that counts whole-team calendars, which have no row of their own to lock.
const WORKSPACE_CALENDARS_LOCK: i64 = 0x5443_5743; // "TCWC"

/// A calendar as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCalendar {
  pub id: CalendarId,
  pub scope: CalendarScope,
  pub maybe_conversation_id: Option<ConversationId>,
  pub protection: CalendarProtection,
  pub protection_counter: u64,
  /// A personal calendar's last signed protection switch, opaque here.
  pub maybe_protection_record: Option<Vec<u8>>,
  pub details: CalendarDetails,
  pub maybe_anchor: Option<Vec<u8>>,
  /// Who edits an event: a mirror of the anchor's (D6).
  pub edit_rule: CalendarEditRule,
  pub is_default: bool,
  pub is_archived: bool,
  pub version: u64,
  /// The last change number of an object write.
  pub change_seq: u64,
  /// Tombstones up to this change number are pruned.
  pub pruned_seq: u64,
  pub object_count: u32,
  pub created_at: OffsetDateTime,
  /// The plain name calendar apps show for a personal calendar shared with them (its own name is
  /// sealed), stored by the device that shared it; `None` while it is encrypted.
  pub maybe_dav_name: Option<String>,
}

/// Whose calendar it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarScope {
  Personal(UserId),
  Team(SpaceId),
  /// A whole-team calendar (docs/calendar.md §4.2a).
  Workspace,
}

/// One object as stored, or its tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCalendarObject {
  /// The row's position in a full listing (the paging cursor).
  pub row_id: u64,
  pub calendar_id: CalendarId,
  pub event_id: CalendarEventId,
  pub maybe_occurrence: Option<CalendarOccurrenceKey>,
  pub entry_kind: CalendarEntryKind,
  pub revision: u64,
  /// The revision this write replaced; 0 for the first.
  pub based_on: u64,
  pub is_deleted: bool,
  /// The content; for a tombstone the signed deletion, if one was sent.
  pub maybe_payload: Option<CalendarPayload>,
  pub writer_user_id: UserId,
  pub writer_device_id: DeviceId,
  pub updated_at: OffsetDateTime,
}

/// A new calendar; the caller checked who may create it and its fields.
#[derive(Debug, Clone)]
pub struct NewCalendar<'a> {
  pub id: CalendarId,
  pub scope: CalendarScope,
  pub protection: &'a CalendarProtection,
  pub details: StoredDetails<'a>,
  pub maybe_anchor: Option<&'a [u8]>,
  pub edit_rule: &'a CalendarEditRule,
  pub is_default: bool,
  pub created_by: UserId,
  pub maybe_idempotency_key: Option<IdempotencyKey>,
  /// Calendars the user (personal), the space (team) or the workspace (whole-team) may have.
  pub max_calendars: u32,
}

/// The details as they are kept: the server keeps either form as it came.
#[derive(Debug, Clone, Copy)]
pub enum StoredDetails<'a> {
  Plain {
    name: &'a str,
    maybe_color: Option<&'a str>,
  },
  Sealed(&'a SealedCalendarPayload),
}

/// What creating a calendar ran into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateCalendarOutcome {
  Created(StoredCalendar),
  /// The idempotency key was used, or the user's default calendar exists: that calendar.
  Existing(StoredCalendar),
  LimitReached,
}

/// A change of the calendar itself; only present fields change.
#[derive(Debug, Clone, Default)]
pub struct CalendarChanges<'a> {
  pub maybe_details: Option<StoredDetails<'a>>,
  pub maybe_anchor: Option<&'a [u8]>,
  pub maybe_edit_rule: Option<&'a CalendarEditRule>,
  pub maybe_is_archived: Option<bool>,
  /// A personal calendar's new plain name for calendar apps, kept only while it is shared with
  /// them (`ServerReadable`).
  pub maybe_dav_name: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCalendarOutcome {
  Updated(Box<StoredCalendar>),
  VersionConflict { current_version: u64 },
  NotFound,
}

/// A protection switch (docs/calendar.md §5.1).
#[derive(Debug, Clone, Copy)]
pub struct ProtectionSwitch<'a> {
  pub protection: &'a CalendarProtection,
  pub counter: u64,
  /// A personal calendar's signed record, opaque here.
  pub maybe_record: Option<&'a [u8]>,
  /// The plain name calendar apps show for a personal calendar switched to readable; a switch to
  /// encrypted drops the stored one.
  pub maybe_dav_name: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionOutcome {
  Switched,
  /// The same switch was stored before.
  Unchanged,
  /// The stored counter is this one or higher.
  Stale {
    current_counter: u64,
  },
  /// A calendar shared with people stays encrypted (docs/calendar.md §5.4).
  Shared,
  NotFound,
}

/// A write of one object, if its stored revision is still `base_revision`.
#[derive(Debug, Clone)]
pub struct ObjectWrite<'a> {
  pub calendar_id: CalendarId,
  pub event_id: CalendarEventId,
  pub maybe_occurrence: Option<&'a CalendarOccurrenceKey>,
  pub base_revision: u64,
  pub change: ObjectChange<'a>,
  pub writer_user_id: UserId,
  pub writer_device_id: DeviceId,
  /// Live objects the calendar may hold.
  pub max_objects: u32,
}

#[derive(Debug, Clone, Copy)]
pub enum ObjectChange<'a> {
  Put {
    entry_kind: &'a CalendarEntryKind,
    payload: ObjectPayload<'a>,
  },
  /// Leaves a tombstone, with the signed deletion if the device sent one.
  Delete {
    maybe_tombstone: Option<ObjectPayload<'a>>,
  },
}

/// A payload in a form the server keeps.
#[derive(Debug, Clone, Copy)]
pub enum ObjectPayload<'a> {
  Sealed(&'a SealedCalendarPayload),
  Plain(&'a ICalendarText),
}

/// What an object write ran into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectWriteOutcome {
  Written(StoredCalendarObject),
  /// The same write was stored before (a retry after a lost answer): nothing changed.
  Unchanged(StoredCalendarObject),
  /// The stored revision isn't the base (0: nothing is stored).
  Conflict {
    current_revision: u64,
  },
  Archived,
  /// A shared personal calendar takes only what is sealed in its group, and an unshared one only
  /// what isn't (docs/calendar.md §5.4).
  WrongKey,
  /// The writer may not edit this personal calendar.
  NotAnEditor,
  LimitReached,
  CalendarGone,
}

/// What a batch of object writes ran into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchWriteOutcome {
  /// All of them, in order (retries as they were stored).
  Written(Vec<StoredCalendarObject>),
  /// The first write that was refused; nothing was written.
  Refused(ObjectWriteOutcome),
}

/// Objects changed after a change number, and where the calendar stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectChanges {
  /// Oldest change first; one more than asked for when there are more.
  pub objects: Vec<StoredCalendarObject>,
  pub change_seq: u64,
  pub pruned_seq: u64,
}

/// One page of the live objects, and the calendar's change number read before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectPage {
  /// In row order; one more than asked for when there are more.
  pub objects: Vec<StoredCalendarObject>,
  pub change_seq: u64,
}

struct CalendarRow {
  id: i64,
  kind: String,
  owner_user_id: Option<i64>,
  space_id: Option<i64>,
  conversation_id: Option<i64>,
  protection: String,
  protection_counter: i64,
  protection_record: Option<Vec<u8>>,
  name: Option<String>,
  color: Option<String>,
  details_key_id: Option<Vec<u8>>,
  details_epoch: Option<i64>,
  details_ciphertext: Option<Vec<u8>>,
  anchor: Option<Vec<u8>>,
  edit_rule: String,
  is_default: bool,
  archived_at: Option<OffsetDateTime>,
  version: i64,
  change_seq: i64,
  pruned_seq: i64,
  object_count: i32,
  created_at: OffsetDateTime,
  dav_name: Option<String>,
}

struct ObjectRow {
  id: i64,
  calendar_id: i64,
  event_id: Vec<u8>,
  occurrence: String,
  entry_kind: String,
  revision: i64,
  based_on: i64,
  payload_form: Option<String>,
  content_key_id: Option<Vec<u8>>,
  mls_epoch: Option<i64>,
  ciphertext: Option<Vec<u8>>,
  ical: Option<String>,
  writer_user_id: i64,
  writer_device_id: i64,
  updated_at: OffsetDateTime,
  deleted_at: Option<OffsetDateTime>,
}

/// The columns of [`StoredDetails`].
struct DetailColumns<'a> {
  maybe_name: Option<&'a str>,
  maybe_color: Option<&'a str>,
  maybe_key_id: Option<&'a [u8]>,
  maybe_epoch: Option<i64>,
  maybe_ciphertext: Option<&'a [u8]>,
}

/// The columns of an [`ObjectPayload`].
struct PayloadColumns<'a> {
  form: &'static str,
  maybe_key_id: Option<&'a [u8]>,
  maybe_epoch: Option<i64>,
  maybe_ciphertext: Option<&'a [u8]>,
  maybe_ical: Option<&'a str>,
}

impl Database {
  /// Creates a calendar unless the user's or space's limit is reached. The owner's (or space's)
  /// row is locked for the count, so racing requests can't pass the limit together. A repeated
  /// idempotency key, or a second default calendar, creates nothing and answers with the first.
  pub async fn create_calendar(&self, new: &NewCalendar<'_>) -> Result<CreateCalendarOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let count = match new.scope {
      CalendarScope::Personal(user) => {
        sqlx::query_scalar!(
          "SELECT id FROM users WHERE id = $1 FOR NO KEY UPDATE",
          to_db(user)
        )
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query_scalar!(
          r#"SELECT count(*) AS "count!" FROM calendars WHERE owner_user_id = $1"#,
          to_db(user)
        )
        .fetch_one(&mut *tx)
        .await?
      },
      CalendarScope::Team(space) => {
        sqlx::query_scalar!(
          "SELECT id FROM spaces WHERE id = $1 FOR NO KEY UPDATE",
          to_db(space)
        )
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query_scalar!(
          r#"SELECT count(*) AS "count!" FROM calendars WHERE space_id = $1"#,
          to_db(space)
        )
        .fetch_one(&mut *tx)
        .await?
      },
      CalendarScope::Workspace => {
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", WORKSPACE_CALENDARS_LOCK)
          .execute(&mut *tx)
          .await?;
        sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM calendars WHERE kind = 'workspace'"#)
          .fetch_one(&mut *tx)
          .await?
      },
    };
    if let Some(key) = &new.maybe_idempotency_key
      && let Some(existing) = claim_key(
        &mut tx,
        new.created_by,
        IdempotentKind::Calendar,
        key,
        to_db(new.id),
      )
      .await?
    {
      tx.commit().await?;
      return self.existing_calendar(from_db(existing)?).await;
    }
    if new.is_default
      && let CalendarScope::Personal(user) = new.scope
      && let Some(existing) = sqlx::query_scalar!(
        "SELECT id FROM calendars WHERE owner_user_id = $1 AND is_default",
        to_db(user)
      )
      .fetch_optional(&mut *tx)
      .await?
    {
      // The key (if any) now names the default calendar, which is what a retry should get.
      tx.rollback().await?;
      return self.existing_calendar(from_db(existing)?).await;
    }
    if count >= i64::from(new.max_calendars) {
      return Ok(CreateCalendarOutcome::LimitReached);
    }
    let (kind, maybe_owner, maybe_space) = match new.scope {
      CalendarScope::Personal(user) => (CalendarKind::Personal, Some(to_db(user)), None),
      CalendarScope::Team(space) => (CalendarKind::Team, None, Some(to_db(space))),
      CalendarScope::Workspace => (CalendarKind::Workspace, None, None),
    };
    let details = detail_columns(&new.details)?;
    let row = sqlx::query_as!(
      CalendarRow,
      "INSERT INTO calendars
         (id, kind, owner_user_id, space_id, conversation_id, protection, name, color, details_key_id,
          details_epoch, details_ciphertext, anchor, is_default, created_by, edit_rule)
       VALUES ($1, $2, $3, $4,
         -- A team calendar is sealed under the space's members group, a whole-team calendar under
         -- the workspace's (docs/calendar.md §5.2, §4.2a).
         (SELECT c.id FROM conversations c
          WHERE ((c.space_id = $4 AND c.kind = 'space_members')
              OR ($2 = 'workspace' AND c.kind = 'workspace_members'))
            AND c.deleted_at IS NULL),
         $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
       RETURNING id, kind, owner_user_id, space_id, conversation_id, protection, protection_counter, protection_record, name, color, details_key_id,
         details_epoch, details_ciphertext, anchor, edit_rule, is_default, archived_at, version, change_seq, pruned_seq,
         object_count, created_at, dav_name",
      to_db(new.id),
      kind.as_str(),
      maybe_owner,
      maybe_space,
      new.protection.as_str(),
      details.maybe_name,
      details.maybe_color,
      details.maybe_key_id,
      details.maybe_epoch,
      details.maybe_ciphertext,
      new.maybe_anchor,
      new.is_default,
      to_db(new.created_by),
      new.edit_rule.as_str(),
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(CreateCalendarOutcome::Created(stored_calendar(row)?))
  }

  pub async fn get_calendar(&self, id: CalendarId) -> Result<Option<StoredCalendar>, DbError> {
    let maybe_row = sqlx::query_as!(
      CalendarRow,
      "SELECT id, kind, owner_user_id, space_id, conversation_id, protection, protection_counter, protection_record, name, color, details_key_id,
         details_epoch, details_ciphertext, anchor, edit_rule, is_default, archived_at, version, change_seq, pruned_seq,
         object_count, created_at, dav_name
       FROM calendars WHERE id = $1",
      to_db(id),
    )
    .fetch_optional(self.pool())
    .await?;
    maybe_row.map(stored_calendar).transpose()
  }

  /// The team calendars of a space.
  pub async fn list_team_calendars(&self, space: SpaceId) -> Result<Vec<StoredCalendar>, DbError> {
    let rows = sqlx::query_as!(
      CalendarRow,
      "SELECT id, kind, owner_user_id, space_id, conversation_id, protection, protection_counter, protection_record, name, color, details_key_id,
         details_epoch, details_ciphertext, anchor, edit_rule, is_default, archived_at, version, change_seq, pruned_seq,
         object_count, created_at, dav_name
       FROM calendars
       WHERE space_id = $1
       ORDER BY id",
      to_db(space),
    )
    .fetch_all(self.pool())
    .await?;
    rows.into_iter().map(stored_calendar).collect()
  }

  /// The whole-team calendars, oldest first. Bounded by `max_workspace_calendars`.
  pub async fn list_workspace_calendars(&self) -> Result<Vec<StoredCalendar>, DbError> {
    let rows = sqlx::query_as!(
      CalendarRow,
      "SELECT id, kind, owner_user_id, space_id, conversation_id, protection, protection_counter, protection_record, name, color, details_key_id,
         details_epoch, details_ciphertext, anchor, edit_rule, is_default, archived_at, version, change_seq, pruned_seq,
         object_count, created_at, dav_name
       FROM calendars
       WHERE kind = 'workspace'
       ORDER BY id",
    )
    .fetch_all(self.pool())
    .await?;
    rows.into_iter().map(stored_calendar).collect()
  }

  /// The user's personal calendars and those shared with them, the team calendars of the spaces they
  /// belong to as more than a guest and, for a member account, the whole-team calendars, oldest
  /// first. Bounded by the limits per user, per space and of the workspace.
  pub async fn list_calendars_for_user(&self, user: UserId) -> Result<Vec<StoredCalendar>, DbError> {
    let rows = sqlx::query_as!(
      CalendarRow,
      "SELECT id, kind, owner_user_id, space_id, conversation_id, protection, protection_counter, protection_record, name, color, details_key_id,
         details_epoch, details_ciphertext, anchor, edit_rule, is_default, archived_at, version, change_seq, pruned_seq,
         object_count, created_at, dav_name
       FROM calendars
       WHERE owner_user_id = $1
          OR space_id IN (SELECT space_id FROM space_members WHERE user_id = $1 AND role <> 'guest')
          OR (kind = 'workspace' AND EXISTS (SELECT 1 FROM users WHERE id = $1 AND kind = 'member'))
          OR id IN (SELECT calendar_id FROM calendar_shares WHERE user_id = $1)
       ORDER BY id",
      to_db(user),
    )
    .fetch_all(self.pool())
    .await?;
    rows.into_iter().map(stored_calendar).collect()
  }

  /// The calendars the user may use that are shared with other apps (`server_readable`): their
  /// personal ones, the team calendars of spaces they belong to as more than a guest (not for a
  /// guest account) and, for a member account, the whole-team calendars; oldest first. What an app
  /// password for every shared calendar reaches (docs/calendar.md §7.2). Bounded like
  /// [`Self::list_calendars_for_user`].
  pub async fn list_shared_calendars_for_user(&self, user: UserId) -> Result<Vec<StoredCalendar>, DbError> {
    let rows = sqlx::query_as!(
      CalendarRow,
      "SELECT id, kind, owner_user_id, space_id, conversation_id, protection, protection_counter, protection_record, name, color, details_key_id,
         details_epoch, details_ciphertext, anchor, edit_rule, is_default, archived_at, version, change_seq, pruned_seq,
         object_count, created_at, dav_name
       FROM calendars
       WHERE protection = 'server_readable'
         AND (owner_user_id = $1
           OR (space_id IN (SELECT space_id FROM space_members WHERE user_id = $1 AND role <> 'guest')
               AND EXISTS (SELECT 1 FROM users WHERE id = $1 AND kind <> 'guest'))
           OR (kind = 'workspace' AND EXISTS (SELECT 1 FROM users WHERE id = $1 AND kind = 'member')))
       ORDER BY id",
      to_db(user),
    )
    .fetch_all(self.pool())
    .await?;
    rows.into_iter().map(stored_calendar).collect()
  }

  /// Changes the calendar itself if its version is still `expected_version`.
  pub async fn update_calendar(
    &self,
    id: CalendarId,
    expected_version: u64,
    changes: &CalendarChanges<'_>,
  ) -> Result<UpdateCalendarOutcome, DbError> {
    let expected = to_i64(expected_version, "version")?;
    let maybe_details = changes.maybe_details.as_ref().map(detail_columns).transpose()?;
    let has_details = maybe_details.is_some();
    let details = maybe_details.unwrap_or(DetailColumns {
      maybe_name: None,
      maybe_color: None,
      maybe_key_id: None,
      maybe_epoch: None,
      maybe_ciphertext: None,
    });
    let maybe_row = sqlx::query_as!(
      CalendarRow,
      "UPDATE calendars SET
         name = CASE WHEN $3 THEN $4 ELSE name END,
         color = CASE WHEN $3 THEN $5 ELSE color END,
         details_key_id = CASE WHEN $3 THEN $6 ELSE details_key_id END,
         details_epoch = CASE WHEN $3 THEN $7 ELSE details_epoch END,
         details_ciphertext = CASE WHEN $3 THEN $8 ELSE details_ciphertext END,
         anchor = COALESCE($9, anchor),
         edit_rule = COALESCE($11, edit_rule),
         dav_name = CASE WHEN protection = 'server_readable' THEN COALESCE($12, dav_name) ELSE dav_name END,
         archived_at = CASE
           WHEN $10::boolean IS NULL THEN archived_at
           WHEN $10 THEN COALESCE(archived_at, now())
           ELSE NULL END,
         version = version + 1,
         updated_at = now()
       WHERE id = $1 AND version = $2
       RETURNING id, kind, owner_user_id, space_id, conversation_id, protection, protection_counter, protection_record, name, color, details_key_id,
         details_epoch, details_ciphertext, anchor, edit_rule, is_default, archived_at, version, change_seq, pruned_seq,
         object_count, created_at, dav_name",
      to_db(id),
      expected,
      has_details,
      details.maybe_name,
      details.maybe_color,
      details.maybe_key_id,
      details.maybe_epoch,
      details.maybe_ciphertext,
      changes.maybe_anchor,
      changes.maybe_is_archived,
      changes.maybe_edit_rule.map(|rule| rule.as_str()),
      changes.maybe_dav_name,
    )
    .fetch_optional(self.pool())
    .await?;
    if let Some(row) = maybe_row {
      return Ok(UpdateCalendarOutcome::Updated(Box::new(stored_calendar(row)?)));
    }
    Ok(match self.get_calendar(id).await? {
      Some(current) => UpdateCalendarOutcome::VersionConflict {
        current_version: current.version,
      },
      None => UpdateCalendarOutcome::NotFound,
    })
  }

  /// Switches the protection if `counter` is above the stored one. The same switch again (counter,
  /// protection and record) changes nothing; anything else at or below the stored counter is stale.
  pub async fn set_calendar_protection(
    &self,
    id: CalendarId,
    switch: &ProtectionSwitch<'_>,
  ) -> Result<ProtectionOutcome, DbError> {
    let counter = to_i64(switch.counter, "counter")?;
    let mut tx = self.pool().begin().await?;
    let Some(current) = sqlx::query!(
      r#"SELECT protection, protection_counter, protection_record,
           kind = 'personal' AND conversation_id IS NOT NULL AS "is_shared!"
         FROM calendars WHERE id = $1 FOR NO KEY UPDATE"#,
      to_db(id),
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
      return Ok(ProtectionOutcome::NotFound);
    };
    if current.is_shared && *switch.protection != CalendarProtection::Encrypted {
      return Ok(ProtectionOutcome::Shared);
    }
    if counter <= current.protection_counter {
      let is_same = counter == current.protection_counter
        && current.protection == switch.protection.as_str()
        && current.protection_record.as_deref() == switch.maybe_record;
      if is_same && current.protection == CalendarProtection::ServerReadable.as_str() {
        // The same switch again may bring the name calendar apps show (one shared before it went
        // along); nothing else changes.
        sqlx::query!(
          "UPDATE calendars SET dav_name = COALESCE($2, dav_name) WHERE id = $1",
          to_db(id),
          switch.maybe_dav_name,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(ProtectionOutcome::Unchanged);
      }
      tx.rollback().await?;
      return Ok(if is_same {
        ProtectionOutcome::Unchanged
      } else {
        ProtectionOutcome::Stale {
          current_counter: to_u64(current.protection_counter)?,
        }
      });
    }
    sqlx::query!(
      "UPDATE calendars SET protection = $2, protection_counter = $3, protection_record = $4,
         dav_name = CASE WHEN $2 = 'server_readable' THEN COALESCE($5, dav_name) ELSE NULL END,
         version = version + 1, updated_at = now()
       WHERE id = $1",
      to_db(id),
      switch.protection.as_str(),
      counter,
      switch.maybe_record,
      switch.maybe_dav_name,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ProtectionOutcome::Switched)
  }

  /// Deletes the calendar with all its objects; the deleted calendar, if there was one.
  pub async fn delete_calendar(&self, id: CalendarId) -> Result<Option<StoredCalendar>, DbError> {
    let maybe_row = sqlx::query_as!(
      CalendarRow,
      "DELETE FROM calendars WHERE id = $1
       RETURNING id, kind, owner_user_id, space_id, conversation_id, protection, protection_counter, protection_record, name, color, details_key_id,
         details_epoch, details_ciphertext, anchor, edit_rule, is_default, archived_at, version, change_seq, pruned_seq,
         object_count, created_at, dav_name",
      to_db(id),
    )
    .fetch_optional(self.pool())
    .await?;
    maybe_row.map(stored_calendar).transpose()
  }

  /// Writes or deletes one object if its stored revision is still the base; the write takes the
  /// calendar's next change number as its revision.
  pub async fn write_calendar_object(&self, write: &ObjectWrite<'_>) -> Result<ObjectWriteOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let Some(mut calendar) = lock_for_writes(&mut tx, write.calendar_id, write.writer_user_id).await? else {
      return Ok(ObjectWriteOutcome::CalendarGone);
    };
    let outcome = write_one(&mut tx, &mut calendar, write).await?;
    if matches!(outcome, ObjectWriteOutcome::Written(_)) {
      tx.commit().await?;
    }
    Ok(outcome)
  }

  /// Writes several objects of one calendar together (a CalDAV resource: a series and its
  /// overrides), and the name and UID the tool gave them: all of them or none. The first write that
  /// isn't stored or a retry ends it with that outcome.
  pub async fn write_calendar_objects(
    &self,
    calendar_id: CalendarId,
    writes: &[ObjectWrite<'_>],
    maybe_name: Option<&CalendarObjectName>,
  ) -> Result<BatchWriteOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let Some(writer) = writes.first().map(|write| write.writer_user_id) else {
      return Ok(BatchWriteOutcome::Written(Vec::new()));
    };
    let Some(mut calendar) = lock_for_writes(&mut tx, calendar_id, writer).await? else {
      return Ok(BatchWriteOutcome::Refused(ObjectWriteOutcome::CalendarGone));
    };
    let mut written = Vec::with_capacity(writes.len());
    for write in writes {
      if write.calendar_id != calendar_id || write.writer_user_id != writer {
        return Err(DbError::InvalidStoredValue(
          "a batch write of another calendar or writer".into(),
        ));
      }
      match write_one(&mut tx, &mut calendar, write).await? {
        ObjectWriteOutcome::Written(object) | ObjectWriteOutcome::Unchanged(object) => written.push(object),
        refused => return Ok(BatchWriteOutcome::Refused(refused)),
      }
    }
    if let Some(name) = maybe_name {
      sqlx::query!(
        "INSERT INTO calendar_object_names (calendar_id, event_id, name, uid) VALUES ($1, $2, $3, $4)
         ON CONFLICT (calendar_id, event_id) DO UPDATE SET name = EXCLUDED.name, uid = EXCLUDED.uid",
        to_db(calendar_id),
        name.event_id.as_bytes().as_slice(),
        name.name,
        name.uid,
      )
      .execute(&mut *tx)
      .await?;
    }
    tx.commit().await?;
    Ok(BatchWriteOutcome::Written(written))
  }

  /// Every stored row of these events of the calendar, tombstones included, in revision order.
  pub async fn calendar_event_objects(
    &self,
    calendar: CalendarId,
    events: &[CalendarEventId],
  ) -> Result<Vec<StoredCalendarObject>, DbError> {
    let ids: Vec<Vec<u8>> = events.iter().map(|event| event.as_bytes().to_vec()).collect();
    let rows = sqlx::query_as!(
      ObjectRow,
      "SELECT id, calendar_id, event_id, occurrence, entry_kind, revision, based_on, payload_form,
         content_key_id, mls_epoch, ciphertext, ical, writer_user_id, writer_device_id, updated_at, deleted_at
       FROM calendar_objects WHERE calendar_id = $1 AND event_id = ANY($2)
       ORDER BY revision",
      to_db(calendar),
      &ids,
    )
    .fetch_all(self.pool())
    .await?;
    rows.into_iter().map(stored_object).collect()
  }

  /// Objects written after `since`, oldest change first, at most `limit` plus one (to tell whether
  /// there are more), and where the calendar stands. `None` if the calendar is gone.
  pub async fn calendar_changes(
    &self,
    id: CalendarId,
    since: u64,
    limit: u32,
  ) -> Result<Option<ObjectChanges>, DbError> {
    let Some(calendar) = sqlx::query!(
      "SELECT change_seq, pruned_seq FROM calendars WHERE id = $1",
      to_db(id),
    )
    .fetch_optional(self.pool())
    .await?
    else {
      return Ok(None);
    };
    let rows = sqlx::query_as!(
      ObjectRow,
      "SELECT id, calendar_id, event_id, occurrence, entry_kind, revision, based_on, payload_form,
         content_key_id, mls_epoch, ciphertext, ical, writer_user_id, writer_device_id, updated_at, deleted_at
       FROM calendar_objects WHERE calendar_id = $1 AND revision > $2
       ORDER BY revision LIMIT $3",
      to_db(id),
      to_i64(since, "sync position")?,
      i64::from(limit) + 1,
    )
    .fetch_all(self.pool())
    .await?;
    Ok(Some(ObjectChanges {
      objects: rows.into_iter().map(stored_object).collect::<Result<_, _>>()?,
      change_seq: to_u64(calendar.change_seq)?,
      pruned_seq: to_u64(calendar.pruned_seq)?,
    }))
  }

  /// One page of the live objects after the row `after`, at most `limit` plus one. The change
  /// number is read first: a write during the listing is newer than it. `None` if the calendar is
  /// gone.
  pub async fn list_calendar_objects(
    &self,
    id: CalendarId,
    after: u64,
    limit: u32,
    with_deleted: bool,
  ) -> Result<Option<ObjectPage>, DbError> {
    let Some(change_seq) = sqlx::query_scalar!("SELECT change_seq FROM calendars WHERE id = $1", to_db(id))
      .fetch_optional(self.pool())
      .await?
    else {
      return Ok(None);
    };
    let rows = sqlx::query_as!(
      ObjectRow,
      "SELECT id, calendar_id, event_id, occurrence, entry_kind, revision, based_on, payload_form,
         content_key_id, mls_epoch, ciphertext, ical, writer_user_id, writer_device_id, updated_at, deleted_at
       FROM calendar_objects WHERE calendar_id = $1 AND (deleted_at IS NULL OR $4) AND id > $2
       ORDER BY id LIMIT $3",
      to_db(id),
      to_i64(after, "cursor")?,
      i64::from(limit) + 1,
      with_deleted,
    )
    .fetch_all(self.pool())
    .await?;
    Ok(Some(ObjectPage {
      objects: rows.into_iter().map(stored_object).collect::<Result<_, _>>()?,
      change_seq: to_u64(change_seq)?,
    }))
  }

  /// Removes tombstones deleted before `before` from up to [`PRUNE_CALENDARS_PER_RUN`] calendars,
  /// each with its calendar locked like a write, and raises their `pruned_seq`. Returns how many
  /// went; the next run takes further calendars.
  pub async fn prune_calendar_tombstones(&self, before: OffsetDateTime) -> Result<u64, DbError> {
    let calendars = sqlx::query_scalar!(
      "SELECT DISTINCT calendar_id FROM calendar_objects WHERE deleted_at < $1 LIMIT $2",
      before,
      PRUNE_CALENDARS_PER_RUN,
    )
    .fetch_all(self.pool())
    .await?;
    let mut pruned = 0;
    for calendar in calendars {
      let mut tx = self.pool().begin().await?;
      let is_present = sqlx::query_scalar!(
        "SELECT id FROM calendars WHERE id = $1 FOR NO KEY UPDATE",
        calendar
      )
      .fetch_optional(&mut *tx)
      .await?
      .is_some();
      if !is_present {
        continue;
      }
      let gone = sqlx::query!(
        r#"WITH gone AS (
             DELETE FROM calendar_objects WHERE calendar_id = $1 AND deleted_at < $2 RETURNING revision)
           SELECT count(*) AS "count!", max(revision) AS "highest" FROM gone"#,
        calendar,
        before,
      )
      .fetch_one(&mut *tx)
      .await?;
      if let Some(highest) = gone.highest {
        sqlx::query!(
          "UPDATE calendars SET pruned_seq = GREATEST(pruned_seq, $2) WHERE id = $1",
          calendar,
          highest,
        )
        .execute(&mut *tx)
        .await?;
      }
      // Names of objects whose last row went: nothing reports them any more.
      sqlx::query!(
        "DELETE FROM calendar_object_names n WHERE n.calendar_id = $1 AND NOT EXISTS
           (SELECT 1 FROM calendar_objects o WHERE o.calendar_id = n.calendar_id AND o.event_id = n.event_id)",
        calendar,
      )
      .execute(&mut *tx)
      .await?;
      pruned += u64::try_from(gone.count).unwrap_or(0);
      tx.commit().await?;
    }
    Ok(pruned)
  }

  async fn existing_calendar(&self, id: CalendarId) -> Result<CreateCalendarOutcome, DbError> {
    let calendar = self
      .get_calendar(id)
      .await?
      .ok_or_else(|| DbError::InvalidStoredValue("calendar went away".into()))?;
    Ok(CreateCalendarOutcome::Existing(calendar))
  }
}

/// The calendar's write state, locked for this transaction.
struct WriteState {
  is_archived: bool,
  /// For a personal calendar: whether it has a share group, and whether the writer may edit it.
  maybe_personal: Option<PersonalWriteState>,
  change_seq: i64,
  object_count: i32,
}

#[derive(Clone, Copy)]
struct PersonalWriteState {
  is_shared: bool,
  is_owner: bool,
  can_edit: bool,
}

/// Locks the calendar's row for `writer`'s object writes; `None` if it is gone. Shares change under
/// the same lock, so a right that was taken away counts for every later write.
async fn lock_for_writes(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  calendar: CalendarId,
  writer: UserId,
) -> Result<Option<WriteState>, DbError> {
  let row = sqlx::query!(
    r#"SELECT archived_at, change_seq, object_count, kind = 'personal' AS "is_personal!",
         conversation_id IS NOT NULL AS "has_group!", owner_user_id
       FROM calendars WHERE id = $1 FOR NO KEY UPDATE"#,
    to_db(calendar),
  )
  .fetch_optional(&mut **tx)
  .await?;
  let Some(row) = row else {
    return Ok(None);
  };
  let maybe_personal = if row.is_personal {
    let is_owner = row.owner_user_id == Some(to_db(writer));
    // After the lock, in a statement of its own: it sees what a share change before it committed.
    let can_edit = is_owner
      || sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM calendar_shares
             WHERE calendar_id = $1 AND user_id = $2 AND level = 'edit') AS "can_edit!""#,
        to_db(calendar),
        to_db(writer),
      )
      .fetch_one(&mut **tx)
      .await?;
    Some(PersonalWriteState {
      is_shared: row.has_group,
      is_owner,
      can_edit,
    })
  } else {
    None
  };
  Ok(Some(WriteState {
    is_archived: row.archived_at.is_some(),
    maybe_personal,
    change_seq: row.change_seq,
    object_count: row.object_count,
  }))
}

/// One write inside a transaction that holds the calendar's lock.
async fn write_one(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  calendar: &mut WriteState,
  write: &ObjectWrite<'_>,
) -> Result<ObjectWriteOutcome, DbError> {
  let occurrence = write.maybe_occurrence.map_or("", CalendarOccurrenceKey::as_str);
  let maybe_existing = sqlx::query_as!(
    ObjectRow,
    "SELECT id, calendar_id, event_id, occurrence, entry_kind, revision, based_on, payload_form,
       content_key_id, mls_epoch, ciphertext, ical, writer_user_id, writer_device_id, updated_at, deleted_at
     FROM calendar_objects WHERE calendar_id = $1 AND event_id = $2 AND occurrence = $3",
    to_db(write.calendar_id),
    write.event_id.as_bytes().as_slice(),
    occurrence,
  )
  .fetch_optional(&mut **tx)
  .await?
  .map(stored_object)
  .transpose()?;
  if let Some(existing) = &maybe_existing
    && is_same_write(existing, write)
  {
    return Ok(ObjectWriteOutcome::Unchanged(existing.clone()));
  }
  if let Some(personal) = calendar.maybe_personal {
    if !personal.can_edit {
      return Ok(ObjectWriteOutcome::NotAnEditor);
    }
    if personal.is_shared != write.is_sealed_in_group() {
      return Ok(ObjectWriteOutcome::WrongKey);
    }
  }
  let current_revision = maybe_existing.as_ref().map_or(0, |existing| existing.revision);
  if write.base_revision != current_revision {
    return Ok(ObjectWriteOutcome::Conflict { current_revision });
  }
  if calendar.is_archived {
    return Ok(ObjectWriteOutcome::Archived);
  }
  let (entry_kind, maybe_payload, count_change) = match (&write.change, &maybe_existing) {
    (ObjectChange::Put { entry_kind, payload }, maybe_existing) => {
      let was_live = maybe_existing
        .as_ref()
        .is_some_and(|existing| !existing.is_deleted);
      (*entry_kind, Some(payload_columns(payload)?), i32::from(!was_live))
    },
    (ObjectChange::Delete { maybe_tombstone }, Some(existing))
      if !existing.is_deleted || is_tombstone_renewal(calendar, write, existing) =>
    {
      (
        &existing.entry_kind,
        maybe_tombstone.as_ref().map(payload_columns).transpose()?,
        -i32::from(!existing.is_deleted),
      )
    },
    // Deleted already: nothing changes.
    (ObjectChange::Delete { .. }, Some(existing)) => {
      return Ok(ObjectWriteOutcome::Unchanged(existing.clone()));
    },
    // Nothing stored to delete.
    (ObjectChange::Delete { .. }, None) => return Ok(ObjectWriteOutcome::Conflict { current_revision: 0 }),
  };
  let is_delete = matches!(write.change, ObjectChange::Delete { .. });
  if is_delete && occurrence.is_empty() {
    // The entry is gone: nobody is reminded of it by e-mail any more (docs/calendar.md §8.2).
    sqlx::query!(
      "DELETE FROM calendar_email_reminders WHERE calendar_id = $1 AND event_id = $2",
      to_db(write.calendar_id),
      write.event_id.as_bytes().as_slice(),
    )
    .execute(&mut **tx)
    .await?;
  }
  if count_change > 0 && i64::from(calendar.object_count) >= i64::from(write.max_objects) {
    return Ok(ObjectWriteOutcome::LimitReached);
  }
  let revision = calendar.change_seq + 1;
  sqlx::query!(
    "UPDATE calendars SET change_seq = $2, object_count = object_count + $3 WHERE id = $1",
    to_db(write.calendar_id),
    revision,
    count_change,
  )
  .execute(&mut **tx)
  .await?;
  calendar.change_seq = revision;
  calendar.object_count += count_change;
  let payload = maybe_payload;
  let row = sqlx::query_as!(
    ObjectRow,
    "INSERT INTO calendar_objects
       (calendar_id, event_id, occurrence, entry_kind, revision, based_on, payload_form, content_key_id,
        mls_epoch, ciphertext, ical, writer_user_id, writer_device_id, deleted_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
             CASE WHEN $14 THEN now() END)
     ON CONFLICT (calendar_id, event_id, occurrence) DO UPDATE SET
       entry_kind = EXCLUDED.entry_kind, revision = EXCLUDED.revision, based_on = EXCLUDED.based_on,
       payload_form = EXCLUDED.payload_form, content_key_id = EXCLUDED.content_key_id,
       mls_epoch = EXCLUDED.mls_epoch, ciphertext = EXCLUDED.ciphertext, ical = EXCLUDED.ical,
       writer_user_id = EXCLUDED.writer_user_id, writer_device_id = EXCLUDED.writer_device_id,
       updated_at = now(), deleted_at = EXCLUDED.deleted_at
     RETURNING id, calendar_id, event_id, occurrence, entry_kind, revision, based_on, payload_form,
       content_key_id, mls_epoch, ciphertext, ical, writer_user_id, writer_device_id, updated_at, deleted_at",
    to_db(write.calendar_id),
    write.event_id.as_bytes().as_slice(),
    occurrence,
    entry_kind.as_str(),
    revision,
    to_i64(write.base_revision, "revision")?,
    payload.as_ref().map(|columns| columns.form),
    payload.as_ref().and_then(|columns| columns.maybe_key_id),
    payload.as_ref().and_then(|columns| columns.maybe_epoch),
    payload.as_ref().and_then(|columns| columns.maybe_ciphertext),
    payload.as_ref().and_then(|columns| columns.maybe_ical),
    to_db(write.writer_user_id),
    to_db(write.writer_device_id),
    is_delete,
  )
  .fetch_one(&mut **tx)
  .await?;
  Ok(ObjectWriteOutcome::Written(stored_object(row)?))
}

impl ObjectWrite<'_> {
  /// Whether the payload names a group's epoch: sealed with a group's key, not a personal one.
  fn is_sealed_in_group(&self) -> bool {
    let maybe_payload = match &self.change {
      ObjectChange::Put { payload, .. } => Some(payload),
      ObjectChange::Delete { maybe_tombstone } => maybe_tombstone.as_ref(),
    };
    matches!(maybe_payload, Some(ObjectPayload::Sealed(sealed)) if sealed.maybe_mls_epoch.is_some())
  }
}

/// Whether the owner of a shared personal calendar signs a deletion again (docs/calendar.md §5.4):
/// one under the personal key, from before the first share, or one of somebody who lost the right to
/// edit. The people it is shared with couldn't verify the old one.
fn is_tombstone_renewal(
  calendar: &WriteState,
  write: &ObjectWrite<'_>,
  existing: &StoredCalendarObject,
) -> bool {
  let is_current = existing.writer_user_id == write.writer_user_id
    && matches!(&existing.maybe_payload, Some(CalendarPayload::Sealed(sealed)) if sealed.maybe_mls_epoch.is_some());
  write.is_sealed_in_group()
    && !is_current
    && calendar
      .maybe_personal
      .is_some_and(|personal| personal.is_shared && personal.is_owner)
}

/// Whether the stored object is exactly what this write would store on its base: a retry.
fn is_same_write(existing: &StoredCalendarObject, write: &ObjectWrite<'_>) -> bool {
  if existing.based_on != write.base_revision || existing.writer_device_id != write.writer_device_id {
    return false;
  }
  match (&write.change, &existing.maybe_payload) {
    (ObjectChange::Delete { maybe_tombstone }, maybe_stored) if existing.is_deleted => {
      match (maybe_tombstone, maybe_stored) {
        (None, None) => true,
        (Some(tombstone), Some(stored)) => is_same_payload(tombstone, stored),
        _ => false,
      }
    },
    (ObjectChange::Put { entry_kind, payload }, Some(stored)) if !existing.is_deleted => {
      existing.entry_kind == **entry_kind && is_same_payload(payload, stored)
    },
    _ => false,
  }
}

fn is_same_payload(payload: &ObjectPayload<'_>, stored: &CalendarPayload) -> bool {
  match (payload, stored) {
    (ObjectPayload::Sealed(sealed), CalendarPayload::Sealed(stored)) => *sealed == stored,
    (ObjectPayload::Plain(ical), CalendarPayload::Plain { ical: stored }) => *ical == stored,
    _ => false,
  }
}

fn detail_columns<'a>(details: &StoredDetails<'a>) -> Result<DetailColumns<'a>, DbError> {
  Ok(match details {
    StoredDetails::Plain { name, maybe_color } => DetailColumns {
      maybe_name: Some(name),
      maybe_color: *maybe_color,
      maybe_key_id: None,
      maybe_epoch: None,
      maybe_ciphertext: None,
    },
    StoredDetails::Sealed(sealed) => DetailColumns {
      maybe_name: None,
      maybe_color: None,
      maybe_key_id: Some(sealed.content_key_id.as_slice()),
      maybe_epoch: sealed
        .maybe_mls_epoch
        .map(|epoch| to_i64(epoch, "epoch"))
        .transpose()?,
      maybe_ciphertext: Some(sealed.ciphertext.as_slice()),
    },
  })
}

fn payload_columns<'a>(payload: &ObjectPayload<'a>) -> Result<PayloadColumns<'a>, DbError> {
  Ok(match payload {
    ObjectPayload::Sealed(sealed) => PayloadColumns {
      form: "sealed",
      maybe_key_id: Some(sealed.content_key_id.as_slice()),
      maybe_epoch: sealed
        .maybe_mls_epoch
        .map(|epoch| to_i64(epoch, "epoch"))
        .transpose()?,
      maybe_ciphertext: Some(sealed.ciphertext.as_slice()),
      maybe_ical: None,
    },
    ObjectPayload::Plain(ical) => PayloadColumns {
      form: "plain",
      maybe_key_id: None,
      maybe_epoch: None,
      maybe_ciphertext: None,
      maybe_ical: Some(ical.as_str()),
    },
  })
}

fn stored_calendar(row: CalendarRow) -> Result<StoredCalendar, DbError> {
  let scope = match (CalendarKind::from(row.kind), row.owner_user_id, row.space_id) {
    (CalendarKind::Personal, Some(user), None) => CalendarScope::Personal(from_db(user)?),
    (CalendarKind::Team, None, Some(space)) => CalendarScope::Team(from_db(space)?),
    (CalendarKind::Workspace, None, None) => CalendarScope::Workspace,
    _ => return Err(DbError::InvalidStoredValue("calendar scope".into())),
  };
  let details = match (row.name, row.details_key_id, row.details_ciphertext) {
    (Some(name), None, None) => CalendarDetails::Plain {
      name,
      maybe_color: row.color,
    },
    (None, Some(key_id), Some(ciphertext)) => CalendarDetails::Sealed(SealedCalendarPayload {
      content_key_id: Base64Bytes::new(key_id),
      maybe_mls_epoch: row.details_epoch.map(to_u64).transpose()?,
      ciphertext: Base64Bytes::new(ciphertext),
    }),
    _ => return Err(DbError::InvalidStoredValue("calendar details".into())),
  };
  Ok(StoredCalendar {
    id: from_db(row.id)?,
    scope,
    maybe_conversation_id: from_db_opt(row.conversation_id)?,
    protection: CalendarProtection::from(row.protection),
    protection_counter: to_u64(row.protection_counter)?,
    maybe_protection_record: row.protection_record,
    details,
    maybe_anchor: row.anchor,
    edit_rule: CalendarEditRule::from(row.edit_rule),
    is_default: row.is_default,
    is_archived: row.archived_at.is_some(),
    version: to_u64(row.version)?,
    change_seq: to_u64(row.change_seq)?,
    pruned_seq: to_u64(row.pruned_seq)?,
    object_count: u32::try_from(row.object_count)
      .map_err(|_| DbError::InvalidStoredValue("object count".into()))?,
    created_at: row.created_at,
    maybe_dav_name: row.dav_name,
  })
}

fn stored_object(row: ObjectRow) -> Result<StoredCalendarObject, DbError> {
  let event_bytes: [u8; 16] = row
    .event_id
    .as_slice()
    .try_into()
    .map_err(|_| DbError::InvalidStoredValue("calendar event ID".into()))?;
  let maybe_occurrence = match row.occurrence.as_str() {
    "" => None,
    key => Some(
      CalendarOccurrenceKey::parse(key).map_err(|_| DbError::InvalidStoredValue("occurrence key".into()))?,
    ),
  };
  let maybe_payload = match (
    row.payload_form.as_deref(),
    row.content_key_id,
    row.ciphertext,
    row.ical,
  ) {
    (None, ..) => None,
    (Some("sealed"), Some(key_id), Some(ciphertext), _) => {
      Some(CalendarPayload::Sealed(SealedCalendarPayload {
        content_key_id: Base64Bytes::new(key_id),
        maybe_mls_epoch: row.mls_epoch.map(to_u64).transpose()?,
        ciphertext: Base64Bytes::new(ciphertext),
      }))
    },
    (Some("plain"), _, _, Some(ical)) => Some(CalendarPayload::Plain {
      ical: ICalendarText::new(ical),
    }),
    _ => return Err(DbError::InvalidStoredValue("calendar payload".into())),
  };
  Ok(StoredCalendarObject {
    row_id: to_u64(row.id)?,
    calendar_id: from_db(row.calendar_id)?,
    event_id: CalendarEventId::from_bytes(event_bytes),
    maybe_occurrence,
    entry_kind: CalendarEntryKind::from(row.entry_kind),
    revision: to_u64(row.revision)?,
    based_on: to_u64(row.based_on)?,
    is_deleted: row.deleted_at.is_some(),
    maybe_payload,
    writer_user_id: from_db(row.writer_user_id)?,
    writer_device_id: from_db(row.writer_device_id)?,
    updated_at: row.updated_at,
  })
}

fn to_i64(value: u64, what: &str) -> Result<i64, DbError> {
  i64::try_from(value).map_err(|_| DbError::InvalidStoredValue(format!("{what} out of range")))
}

fn to_u64(value: i64) -> Result<u64, DbError> {
  u64::try_from(value).map_err(|_| DbError::InvalidStoredValue("negative counter".into()))
}
