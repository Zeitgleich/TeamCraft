//! Meetings, their invitees and their chat conversation (PLAN.md §9).

use std::collections::{HashMap, HashSet};

use teamcraft_proto::{
  ChannelRole, ConversationId, IdempotencyKey, MailLanguage, MeetingAttendeeId, MeetingId, MeetingInviteId,
  SpaceId, UserId,
};
use time::OffsetDateTime;

use crate::conversation::{NewConversation, insert_conversation, insert_membership};
use crate::database::Database;
use crate::error::DbError;
use crate::idempotency::{Created, IdempotentKind, claim_key};
use crate::ids::{from_db, from_db_opt, to_db, to_db_all};

/// A stored meeting. `kind`, `status` are the wire names (`scheduled`, `instant`; `scheduled`,
/// `cancelled`, `ended`).
#[derive(Debug, Clone)]
pub struct StoredMeeting {
  pub id: MeetingId,
  pub uid: String,
  pub organizer: UserId,
  pub conversation: ConversationId,
  /// The space the meeting was scheduled in, if any (#954).
  pub maybe_space: Option<SpaceId>,
  /// "Everyone in Space A": the space whose members who aren't guests are invited, as they are at
  /// each meeting; its members group is then the meeting's chat (docs/calendar.md §6.2).
  pub maybe_invited_space: Option<SpaceId>,
  pub title: String,
  pub maybe_description: Option<String>,
  pub starts_at: OffsetDateTime,
  pub ends_at: OffsetDateTime,
  pub maybe_recurrence_rule: Option<String>,
  /// The series leaves out its occurrences on public holidays (#1053).
  pub skips_holidays: bool,
  pub kind: String,
  pub status: String,
  pub has_lobby: bool,
  pub sequence: i32,
  /// When the whole meeting was cancelled; `None` while it is on, and for meetings cancelled before
  /// this was recorded.
  pub maybe_cancelled_at: Option<OffsetDateTime>,
  /// The language of the mails the server sends for the meeting (the organizer's app language).
  pub mail_language: MailLanguage,
}

/// An invitee as stored. `rsvp` is the wire name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAttendee {
  pub id: MeetingAttendeeId,
  pub meeting: MeetingId,
  pub maybe_user: Option<UserId>,
  pub maybe_email: Option<String>,
  pub maybe_name: Option<String>,
  pub rsvp: String,
  /// The answer of a member of the invited space, not an invitee of their own.
  pub is_from_space: bool,
  /// An e-mail invitee the organizer mails from their own mail program: the server never does.
  pub is_sent_by_organizer: bool,
}

#[derive(Debug, Clone)]
pub struct NewMeeting<'a> {
  pub id: MeetingId,
  pub uid: &'a str,
  pub organizer: UserId,
  pub conversation: NewConversation<'a>,
  pub maybe_space: Option<SpaceId>,
  /// A space-wide meeting: the space whose members who aren't guests are invited ("Everyone in
  /// Space A"). They are listed in the meeting's chat, which follows the space while the meeting is
  /// upcoming (migration 0123).
  pub maybe_invited_space: Option<SpaceId>,
  pub title: &'a str,
  pub maybe_description: Option<&'a str>,
  pub starts_at: OffsetDateTime,
  pub ends_at: OffsetDateTime,
  pub maybe_recurrence_rule: Option<&'a str>,
  pub skips_holidays: bool,
  pub kind: &'a str,
  pub has_lobby: bool,
  pub mail_language: &'a MailLanguage,
  pub attendees: &'a [NewAttendee],
  pub maybe_idempotency_key: Option<IdempotencyKey>,
}

/// How the members of an invited space answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpaceAnswers {
  /// Members who aren't guests now.
  pub members: i64,
  pub accepted: i64,
  pub tentative: i64,
  pub declined: i64,
}

/// One occurrence of a series moved to another time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovedOccurrence {
  /// Its start in the series.
  pub original_start: OffsetDateTime,
  pub starts_at: OffsetDateTime,
  pub ends_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAttendee {
  pub id: MeetingAttendeeId,
  pub maybe_user: Option<UserId>,
  /// Lower-cased.
  pub maybe_email: Option<String>,
  pub maybe_name: Option<String>,
  /// The organizer mails this e-mail invitee from their own mail program. Never unset by a later
  /// list that leaves it out.
  pub is_sent_by_organizer: bool,
}

/// Fields to change; `None` keeps the stored value. An empty description clears it.
#[derive(Debug, Clone, Default)]
pub struct MeetingChanges<'a> {
  pub maybe_title: Option<&'a str>,
  pub maybe_description: Option<&'a str>,
  pub maybe_starts_at: Option<OffsetDateTime>,
  pub maybe_ends_at: Option<OffsetDateTime>,
  pub maybe_has_lobby: Option<bool>,
  /// A new RRULE value (a series is never turned back into a single meeting).
  pub maybe_recurrence_rule: Option<&'a str>,
  /// Whether the series skips public holidays; set together with a new rule.
  pub maybe_skips_holidays: Option<bool>,
  /// The organizer's app language, for the meeting's mails.
  pub maybe_mail_language: Option<&'a MailLanguage>,
}

/// A join link of a meeting: a personal one-time link, or the meeting's shared guest link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMeetingInvite {
  pub id: MeetingInviteId,
  pub meeting: MeetingId,
  pub maybe_email: Option<String>,
  pub maybe_label: Option<String>,
  pub is_redeemed: bool,
  pub maybe_guest_user: Option<UserId>,
  /// The shared link of the meeting: many guests, each gets an invite of their own.
  pub is_shared: bool,
  pub is_revoked: bool,
  /// Who issued the link; `None` once that account no longer exists.
  pub maybe_created_by: Option<UserId>,
}

/// Why a guest could not get an invite from a shared link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedInviteClaim {
  Claimed,
  /// The link was revoked (or is not a shared link).
  Revoked,
  /// The link has admitted as many guests as it may.
  Full,
}

/// A guest waiting in (or let out of) the lobby.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LobbyRow {
  pub user: UserId,
  /// `waiting`, `admitted` or `denied`.
  pub state: String,
  pub requested_at: OffsetDateTime,
}

/// How the invitee list changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttendeeDiff {
  pub added: Vec<StoredAttendee>,
  pub removed: Vec<StoredAttendee>,
  /// Guest accounts that had redeemed the personal link of a removed e-mail invitee; their
  /// sessions must end.
  pub revoked_guests: Vec<UserId>,
}

/// A signed host list to keep (#1720), with what the server reads from it.
#[derive(Debug, Clone)]
pub struct NewHostList<'a> {
  pub sequence: i64,
  pub statement: &'a [u8],
  /// The co-hosts it names.
  pub co_hosts: &'a [UserId],
  /// It names another organizer: the meeting is handed over.
  pub maybe_handover: Option<Handover>,
}

/// A meeting handed to another member of its chat: the new organizer leaves the invitee list
/// (an organizer is no invitee) and the former one joins it, under `former_attendee`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handover {
  pub new_organizer: UserId,
  pub former_attendee: MeetingAttendeeId,
}

/// What became of a host list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostListOutcome {
  Kept,
  /// A list with the same or a higher sequence is stored already.
  Stale,
  /// The caller isn't the organizer (any more).
  NotOrganizer,
  /// The meeting was handed over too often; its chain would get too long for guests to read.
  TooManyHandovers,
}

/// Which invitee an answer belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttendeeKey<'a> {
  User(UserId),
  Email(&'a str),
}

impl Database {
  /// Creates the meeting, its chat conversation (the organizer is admin there) and the invitees;
  /// invited users become members of the chat, and so do the invited space's members who aren't
  /// guests.
  pub async fn create_meeting(&self, new: &NewMeeting<'_>) -> Result<Created<MeetingId>, DbError> {
    let mut tx = self.pool().begin().await?;
    if let Some(key) = &new.maybe_idempotency_key {
      let maybe_existing = claim_key(
        &mut tx,
        new.organizer,
        IdempotentKind::Meeting,
        key,
        to_db(new.id),
      )
      .await?;
      if let Some(existing) = maybe_existing {
        return Ok(Created {
          id: from_db(existing)?,
          is_new: false,
        });
      }
    }
    insert_conversation(&mut tx, &new.conversation).await?;
    insert_membership(&mut tx, new.conversation.id, new.organizer, ChannelRole::Admin).await?;
    sqlx::query!(
      r#"INSERT INTO meetings (id, uid, organizer_user_id, conversation_id, title, description, starts_at,
                               ends_at, recurrence_rule, kind, has_lobby, space_id, skips_holidays,
                               invited_space_id, mail_language)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)"#,
      to_db(new.id),
      new.uid,
      to_db(new.organizer),
      to_db(new.conversation.id),
      new.title,
      new.maybe_description,
      new.starts_at,
      new.ends_at,
      new.maybe_recurrence_rule,
      new.kind,
      new.has_lobby,
      new.maybe_space.map(to_db),
      new.skips_holidays,
      new.maybe_invited_space.map(to_db),
      new.mail_language.as_str(),
    )
    .execute(&mut *tx)
    .await?;
    for attendee in new.attendees {
      insert_attendee(&mut tx, new.id, attendee).await?;
      if let Some(user) = attendee.maybe_user.filter(|user| *user != new.organizer) {
        insert_membership(&mut tx, new.conversation.id, user, ChannelRole::Member).await?;
      }
    }
    if let Some(space) = new.maybe_invited_space {
      sqlx::query!(
        r#"INSERT INTO memberships (conversation_id, user_id, role)
           SELECT $1, sm.user_id, 'member' FROM space_members sm
           WHERE sm.space_id = $2 AND sm.role <> 'guest'
           ON CONFLICT DO NOTHING"#,
        to_db(new.conversation.id),
        to_db(space),
      )
      .execute(&mut *tx)
      .await?;
    }
    tx.commit().await?;
    Ok(Created {
      id: new.id,
      is_new: true,
    })
  }

  pub async fn get_meeting(&self, id: MeetingId) -> Result<Option<StoredMeeting>, DbError> {
    let row = sqlx::query!(
      r#"SELECT id, uid, organizer_user_id, conversation_id, title, description, starts_at, ends_at,
                recurrence_rule, kind, status, has_lobby, sequence, cancelled_at, space_id, skips_holidays,
                invited_space_id, mail_language
         FROM meetings WHERE id = $1"#,
      to_db(id),
    )
    .fetch_optional(self.pool())
    .await?;
    row
      .map(|row| {
        Ok(StoredMeeting {
          id: from_db(row.id)?,
          uid: row.uid,
          organizer: from_db(row.organizer_user_id)?,
          conversation: from_db(row.conversation_id)?,
          maybe_space: from_db_opt(row.space_id)?,
          maybe_invited_space: from_db_opt(row.invited_space_id)?,
          title: row.title,
          maybe_description: row.description,
          starts_at: row.starts_at,
          ends_at: row.ends_at,
          maybe_recurrence_rule: row.recurrence_rule,
          skips_holidays: row.skips_holidays,
          kind: row.kind,
          status: row.status,
          has_lobby: row.has_lobby,
          sequence: row.sequence,
          maybe_cancelled_at: row.cancelled_at,
          mail_language: MailLanguage::from(row.mail_language),
        })
      })
      .transpose()
  }

  pub async fn get_meeting_by_uid(&self, uid: &str) -> Result<Option<StoredMeeting>, DbError> {
    let id = sqlx::query_scalar!("SELECT id FROM meetings WHERE uid = $1", uid)
      .fetch_optional(self.pool())
      .await?;
    match id {
      Some(id) => self.get_meeting(from_db(id)?).await,
      None => Ok(None),
    }
  }

  /// Meetings the user organizes or is invited to (by name, or as a member of an invited space who
  /// isn't a guest) that end after `from` and start before `to`,
  /// soonest first. Cancelled meetings are included (clients show them struck through) until the
  /// organizer takes them off the lists. A repeating series is included whatever `from` is, as its
  /// stored first occurrence; the caller expands it.
  pub async fn list_meetings_of_user(
    &self,
    user: UserId,
    from: OffsetDateTime,
    maybe_to: Option<OffsetDateTime>,
    limit: i64,
  ) -> Result<Vec<StoredMeeting>, DbError> {
    let ids = sqlx::query_scalar!(
      r#"SELECT m.id FROM meetings m
         WHERE (m.ends_at > $2 OR m.recurrence_rule IS NOT NULL) AND ($3::timestamptz IS NULL OR m.starts_at < $3)
           AND m.hidden_at IS NULL
           AND (m.organizer_user_id = $1
                OR EXISTS (SELECT 1 FROM meeting_attendees a
                           WHERE a.meeting_id = m.id AND a.user_id = $1 AND NOT a.is_from_space)
                OR EXISTS (SELECT 1 FROM space_members sm
                           WHERE sm.space_id = m.invited_space_id AND sm.user_id = $1 AND sm.role <> 'guest'))
         ORDER BY m.starts_at, m.id LIMIT $4"#,
      to_db(user),
      from,
      maybe_to,
      limit,
    )
    .fetch_all(self.pool())
    .await?;
    let mut meetings = Vec::with_capacity(ids.len());
    for id in ids {
      if let Some(meeting) = self.get_meeting(from_db(id)?).await? {
        meetings.push(meeting);
      }
    }
    Ok(meetings)
  }

  /// Users among `users` that are in a meeting at `now` (organizer, or invited and not declined; not
  /// cancelled), with the end of the latest such meeting.
  pub async fn users_in_meeting(
    &self,
    users: &[UserId],
    now: OffsetDateTime,
  ) -> Result<HashMap<UserId, OffsetDateTime>, DbError> {
    let raw: Vec<i64> = users.iter().map(|user| to_db(*user)).collect();
    let rows = sqlx::query!(
      r#"SELECT u.user_id AS "user_id!", max(m.ends_at) AS "ends_at!"
         FROM meetings m
         JOIN LATERAL (
           SELECT m.organizer_user_id AS user_id
           UNION
           SELECT a.user_id FROM meeting_attendees a
            WHERE a.meeting_id = m.id AND a.user_id IS NOT NULL AND a.rsvp <> 'declined' AND NOT a.is_from_space
           UNION
           SELECT sm.user_id FROM space_members sm
            WHERE sm.space_id = m.invited_space_id AND sm.role <> 'guest'
              AND NOT EXISTS (SELECT 1 FROM meeting_attendees d
                              WHERE d.meeting_id = m.id AND d.user_id = sm.user_id AND d.rsvp = 'declined')
         ) u ON true
         WHERE m.status = 'scheduled' AND m.starts_at <= $2 AND m.ends_at > $2
           AND u.user_id = ANY($1)
         GROUP BY u.user_id"#,
      &raw,
      now,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.user_id)?, row.ends_at)))
      .collect()
  }

  /// The invitees, and the answers of the invited space's members while they are members who
  /// aren't guests.
  pub async fn list_attendees(&self, meeting: MeetingId) -> Result<Vec<StoredAttendee>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT a.id, a.meeting_id, a.user_id, a.email, a.display_name, a.rsvp, a.is_from_space,
                a.sent_by_organizer
         FROM meeting_attendees a JOIN meetings m ON m.id = a.meeting_id
         WHERE a.meeting_id = $1
           AND (NOT a.is_from_space
                OR EXISTS (SELECT 1 FROM space_members sm
                           WHERE sm.space_id = m.invited_space_id AND sm.user_id = a.user_id
                             AND sm.role <> 'guest'))
         ORDER BY a.id"#,
      to_db(meeting),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(StoredAttendee {
          id: from_db(row.id)?,
          meeting: from_db(row.meeting_id)?,
          maybe_user: from_db_opt(row.user_id)?,
          maybe_email: row.email,
          maybe_name: row.display_name,
          rsvp: row.rsvp,
          is_from_space: row.is_from_space,
          is_sent_by_organizer: row.sent_by_organizer,
        })
      })
      .collect()
  }

  /// Marks the meeting's e-mail invitees with these (lower-cased) addresses as mailed by the
  /// organizer from their own mail program. Returns the addresses that name no e-mail invitee of the
  /// meeting; nothing is marked then.
  pub async fn mark_sent_by_organizer(
    &self,
    meeting: MeetingId,
    emails: &[String],
  ) -> Result<Vec<String>, DbError> {
    let mut tx = self.pool().begin().await?;
    let known = sqlx::query_scalar!(
      r#"SELECT email AS "email!" FROM meeting_attendees
         WHERE meeting_id = $1 AND user_id IS NULL AND email = ANY($2)"#,
      to_db(meeting),
      emails,
    )
    .fetch_all(&mut *tx)
    .await?;
    let unknown: Vec<String> = emails
      .iter()
      .filter(|email| !known.contains(email))
      .cloned()
      .collect();
    if !unknown.is_empty() {
      return Ok(unknown);
    }
    sqlx::query!(
      r#"UPDATE meeting_attendees SET sent_by_organizer = true
         WHERE meeting_id = $1 AND user_id IS NULL AND email = ANY($2)"#,
      to_db(meeting),
      emails,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Vec::new())
  }

  /// Applies the changes and increases the iCalendar sequence. Returns the new meeting.
  pub async fn update_meeting(
    &self,
    id: MeetingId,
    changes: &MeetingChanges<'_>,
  ) -> Result<Option<StoredMeeting>, DbError> {
    sqlx::query!(
      r#"UPDATE meetings SET
           title = COALESCE($2, title),
           description = CASE WHEN $3::text IS NULL THEN description WHEN $3 = '' THEN NULL ELSE $3 END,
           starts_at = COALESCE($4, starts_at),
           ends_at = COALESCE($5, ends_at),
           has_lobby = COALESCE($6, has_lobby),
           recurrence_rule = COALESCE($7, recurrence_rule),
           skips_holidays = COALESCE($8, skips_holidays),
           mail_language = COALESCE($9, mail_language),
           sequence = sequence + 1
         WHERE id = $1"#,
      to_db(id),
      changes.maybe_title,
      changes.maybe_description,
      changes.maybe_starts_at,
      changes.maybe_ends_at,
      changes.maybe_has_lobby,
      changes.maybe_recurrence_rule,
      changes.maybe_skips_holidays,
      changes.maybe_mail_language.map(MailLanguage::as_str),
    )
    .execute(self.pool())
    .await?;
    self.get_meeting(id).await
  }

  /// Replaces the invitee list. People who stay keep their answer; invited users join the chat and
  /// removed users leave it (the organizer always stays, and so does a member of the invited space
  /// who isn't a guest); the space members' answers stay.
  pub async fn replace_attendees(
    &self,
    meeting: &StoredMeeting,
    wanted: &[NewAttendee],
  ) -> Result<AttendeeDiff, DbError> {
    let mut tx = self.pool().begin().await?;
    let current: Vec<StoredAttendee> = self
      .list_attendees(meeting.id)
      .await?
      .into_iter()
      .filter(|attendee| !attendee.is_from_space)
      .collect();
    let mut diff = AttendeeDiff::default();

    for existing in &current {
      let is_kept = wanted.iter().any(|candidate| same_person(existing, candidate));
      if !is_kept {
        sqlx::query!("DELETE FROM meeting_attendees WHERE id = $1", to_db(existing.id))
          .execute(&mut *tx)
          .await?;
        if let Some(user) = existing.maybe_user.filter(|user| *user != meeting.organizer) {
          sqlx::query!(
            r#"DELETE FROM memberships
               WHERE conversation_id = $1 AND user_id = $2
                 AND NOT EXISTS (SELECT 1 FROM space_members sm
                                 WHERE sm.space_id = $3 AND sm.user_id = $2 AND sm.role <> 'guest')"#,
            to_db(meeting.conversation),
            to_db(user),
            meeting.maybe_invited_space.map(to_db),
          )
          .execute(&mut *tx)
          .await?;
          // Somebody taken off the meeting hosts it no more (#1720).
          sqlx::query!(
            "DELETE FROM meeting_co_hosts WHERE meeting_id = $1 AND user_id = $2",
            to_db(meeting.id),
            to_db(user),
          )
          .execute(&mut *tx)
          .await?;
        }
        if let Some(email) = &existing.maybe_email {
          // The personal join link of a removed invitee must stop working: an unused invite is
          // deleted (a later re-invitation gets a fresh one), a redeemed one is revoked and its
          // guest account reported so the caller ends the session.
          sqlx::query!(
            "DELETE FROM meeting_invites WHERE meeting_id = $1 AND lower(email) = lower($2) AND redeemed_at IS NULL",
            to_db(meeting.id),
            email,
          )
          .execute(&mut *tx)
          .await?;
          let guests = sqlx::query_scalar!(
            r#"UPDATE meeting_invites SET revoked_at = now()
               WHERE meeting_id = $1 AND lower(email) = lower($2) AND redeemed_at IS NOT NULL AND revoked_at IS NULL
               RETURNING guest_user_id"#,
            to_db(meeting.id),
            email,
          )
          .fetch_all(&mut *tx)
          .await?;
          for guest in guests.into_iter().flatten() {
            diff.revoked_guests.push(from_db(guest)?);
          }
        }
        diff.removed.push(existing.clone());
      }
    }
    for candidate in wanted {
      if let Some(existing) = current.iter().find(|existing| same_person(existing, candidate)) {
        if candidate.is_sent_by_organizer && !existing.is_sent_by_organizer {
          sqlx::query!(
            "UPDATE meeting_attendees SET sent_by_organizer = true WHERE id = $1",
            to_db(existing.id),
          )
          .execute(&mut *tx)
          .await?;
        }
        continue;
      }
      insert_attendee(&mut tx, meeting.id, candidate).await?;
      if let Some(user) = candidate.maybe_user.filter(|user| *user != meeting.organizer) {
        sqlx::query!(
          r#"INSERT INTO memberships (conversation_id, user_id, role) VALUES ($1, $2, 'member')
             ON CONFLICT DO NOTHING"#,
          to_db(meeting.conversation),
          to_db(user),
        )
        .execute(&mut *tx)
        .await?;
      }
      diff.added.push(StoredAttendee {
        id: candidate.id,
        meeting: meeting.id,
        maybe_user: candidate.maybe_user,
        maybe_email: candidate.maybe_email.clone(),
        maybe_name: candidate.maybe_name.clone(),
        rsvp: "needs_action".into(),
        is_from_space: false,
        is_sent_by_organizer: candidate.is_sent_by_organizer,
      });
    }
    tx.commit().await?;
    Ok(diff)
  }

  /// The meeting whose chat is this conversation.
  pub async fn get_meeting_by_conversation(
    &self,
    conversation: ConversationId,
  ) -> Result<Option<StoredMeeting>, DbError> {
    let id = sqlx::query_scalar!(
      "SELECT id FROM meetings WHERE conversation_id = $1",
      to_db(conversation)
    )
    .fetch_optional(self.pool())
    .await?;
    match id {
      Some(id) => self.get_meeting(from_db(id)?).await,
      None => Ok(None),
    }
  }

  /// The host ended the meeting for everyone. `false` if it was not scheduled.
  pub async fn end_meeting(&self, id: MeetingId) -> Result<bool, DbError> {
    let result = sqlx::query!(
      "UPDATE meetings SET status = 'ended' WHERE id = $1 AND status = 'scheduled'",
      to_db(id)
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() == 1)
  }

  /// Marks the meeting cancelled and archives its chat. Returns `false` if it was not scheduled.
  pub async fn cancel_meeting(&self, meeting: &StoredMeeting) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    let result = sqlx::query!(
      r#"UPDATE meetings SET status = 'cancelled', cancelled_at = now(), sequence = sequence + 1
         WHERE id = $1 AND status = 'scheduled'"#,
      to_db(meeting.id),
    )
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
      return Ok(false);
    }
    sqlx::query!(
      "UPDATE conversations SET archived_at = now() WHERE id = $1 AND archived_at IS NULL",
      to_db(meeting.conversation),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
  }

  /// Takes a cancellation back: the meeting is scheduled again and its chat no longer archived.
  /// `false` if it was not cancelled.
  pub async fn restore_meeting(&self, meeting: &StoredMeeting) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    let result = sqlx::query!(
      r#"UPDATE meetings SET status = 'scheduled', cancelled_at = NULL, hidden_at = NULL, sequence = sequence + 1
         WHERE id = $1 AND status = 'cancelled'"#,
      to_db(meeting.id),
    )
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
      return Ok(false);
    }
    sqlx::query!(
      "UPDATE conversations SET archived_at = NULL WHERE id = $1",
      to_db(meeting.conversation),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
  }

  /// Takes a cancelled meeting off everybody's lists; its chat stays. `false` if it is not cancelled.
  pub async fn hide_meeting(&self, id: MeetingId) -> Result<bool, DbError> {
    let result = sqlx::query!(
      "UPDATE meetings SET hidden_at = now() WHERE id = $1 AND status = 'cancelled' AND hidden_at IS NULL",
      to_db(id),
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() == 1)
  }

  /// Cancels one occurrence of a series (by its start in the series) and increases the iCalendar
  /// sequence. `false` if it was cancelled already.
  pub async fn cancel_occurrence(
    &self,
    meeting: MeetingId,
    starts_at: OffsetDateTime,
  ) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    let result = sqlx::query!(
      r#"INSERT INTO meeting_cancelled_occurrences (meeting_id, starts_at) VALUES ($1, $2)
         ON CONFLICT DO NOTHING"#,
      to_db(meeting),
      starts_at,
    )
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
      return Ok(false);
    }
    bump_sequence(&mut tx, meeting).await?;
    tx.commit().await?;
    Ok(true)
  }

  /// Takes back the cancellation of one occurrence. `false` if it was not cancelled.
  pub async fn restore_occurrence(
    &self,
    meeting: MeetingId,
    starts_at: OffsetDateTime,
  ) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    let result = sqlx::query!(
      "DELETE FROM meeting_cancelled_occurrences WHERE meeting_id = $1 AND starts_at = $2",
      to_db(meeting),
      starts_at,
    )
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
      return Ok(false);
    }
    bump_sequence(&mut tx, meeting).await?;
    tx.commit().await?;
    Ok(true)
  }

  /// The cancelled occurrences of the meetings, soonest first per meeting.
  pub async fn cancelled_occurrences(
    &self,
    meetings: &[MeetingId],
  ) -> Result<HashMap<MeetingId, Vec<OffsetDateTime>>, DbError> {
    let raw: Vec<i64> = meetings.iter().map(|meeting| to_db(*meeting)).collect();
    let rows = sqlx::query!(
      r#"SELECT meeting_id, starts_at FROM meeting_cancelled_occurrences
         WHERE meeting_id = ANY($1) ORDER BY meeting_id, starts_at"#,
      &raw,
    )
    .fetch_all(self.pool())
    .await?;
    let mut found: HashMap<MeetingId, Vec<OffsetDateTime>> = HashMap::new();
    for row in rows {
      found
        .entry(from_db(row.meeting_id)?)
        .or_default()
        .push(row.starts_at);
    }
    Ok(found)
  }

  /// Keeps one occurrence of a series on a public holiday (by its start in the series), which the
  /// series would skip, and increases the iCalendar sequence. `false` if it was kept already.
  pub async fn keep_holiday(&self, meeting: MeetingId, starts_at: OffsetDateTime) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    let result = sqlx::query!(
      r#"INSERT INTO meeting_kept_holidays (meeting_id, starts_at) VALUES ($1, $2)
         ON CONFLICT DO NOTHING"#,
      to_db(meeting),
      starts_at,
    )
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
      return Ok(false);
    }
    bump_sequence(&mut tx, meeting).await?;
    tx.commit().await?;
    Ok(true)
  }

  /// The occurrences on public holidays the organizers of the meetings keep, soonest first per
  /// meeting.
  pub async fn kept_holidays(
    &self,
    meetings: &[MeetingId],
  ) -> Result<HashMap<MeetingId, Vec<OffsetDateTime>>, DbError> {
    let raw: Vec<i64> = meetings.iter().map(|meeting| to_db(*meeting)).collect();
    let rows = sqlx::query!(
      r#"SELECT meeting_id, starts_at FROM meeting_kept_holidays
         WHERE meeting_id = ANY($1) ORDER BY meeting_id, starts_at"#,
      &raw,
    )
    .fetch_all(self.pool())
    .await?;
    let mut found: HashMap<MeetingId, Vec<OffsetDateTime>> = HashMap::new();
    for row in rows {
      found
        .entry(from_db(row.meeting_id)?)
        .or_default()
        .push(row.starts_at);
    }
    Ok(found)
  }

  /// Records an answer: of an invitee, or of a member of the invited space who isn't a guest
  /// (`new_answer_id` names the row such an answer gets).
  pub async fn set_rsvp(
    &self,
    meeting: MeetingId,
    key: &AttendeeKey<'_>,
    rsvp: &str,
    new_answer_id: MeetingAttendeeId,
  ) -> Result<bool, DbError> {
    let (maybe_user, maybe_email) = match key {
      AttendeeKey::User(user) => (Some(to_db(*user)), None),
      AttendeeKey::Email(email) => (None, Some(*email)),
    };
    let result = sqlx::query!(
      r#"UPDATE meeting_attendees SET rsvp = $4
         WHERE meeting_id = $1 AND (user_id = $2 OR lower(email) = lower($3))"#,
      to_db(meeting),
      maybe_user,
      maybe_email,
      rsvp,
    )
    .execute(self.pool())
    .await?;
    if result.rows_affected() > 0 {
      return Ok(true);
    }
    // A member of the invited space who isn't a guest answers for themselves: a row of their own.
    let AttendeeKey::User(user) = key else {
      return Ok(false);
    };
    let inserted = sqlx::query!(
      r#"INSERT INTO meeting_attendees (id, meeting_id, user_id, rsvp, is_from_space)
         SELECT $3, m.id, $2, $4, true FROM meetings m
         JOIN space_members sm ON sm.space_id = m.invited_space_id AND sm.user_id = $2 AND sm.role <> 'guest'
         WHERE m.id = $1 AND m.organizer_user_id <> $2
         ON CONFLICT (meeting_id, user_id) WHERE user_id IS NOT NULL DO UPDATE SET rsvp = EXCLUDED.rsvp"#,
      to_db(meeting),
      to_db(*user),
      to_db(new_answer_id),
      rsvp,
    )
    .execute(self.pool())
    .await?;
    Ok(inserted.rows_affected() > 0)
  }

  /// How the members of the invited space answered a space-wide meeting; `None` for another one.
  pub async fn space_answers(&self, meeting: &StoredMeeting) -> Result<Option<SpaceAnswers>, DbError> {
    let Some(space) = meeting.maybe_invited_space else {
      return Ok(None);
    };
    let row = sqlx::query!(
      r#"SELECT count(*) AS "members!",
                count(*) FILTER (WHERE a.rsvp = 'accepted') AS "accepted!",
                count(*) FILTER (WHERE a.rsvp = 'tentative') AS "tentative!",
                count(*) FILTER (WHERE a.rsvp = 'declined') AS "declined!"
         FROM space_members sm
         LEFT JOIN meeting_attendees a ON a.meeting_id = $2 AND a.user_id = sm.user_id
         WHERE sm.space_id = $1 AND sm.role <> 'guest'"#,
      to_db(space),
      to_db(meeting.id),
    )
    .fetch_one(self.pool())
    .await?;
    Ok(Some(SpaceAnswers {
      members: row.members,
      accepted: row.accepted,
      tentative: row.tentative,
      declined: row.declined,
    }))
  }

  /// The members of the invited space who aren't guests and want space-wide meetings mailed to
  /// them (`space_meeting_notifies`), besides the organizer and the people invited by name.
  pub async fn space_meeting_mail_recipients(&self, meeting: &StoredMeeting) -> Result<Vec<UserId>, DbError> {
    let Some(space) = meeting.maybe_invited_space else {
      return Ok(Vec::new());
    };
    let ids = sqlx::query_scalar!(
      r#"SELECT sm.user_id FROM space_members sm
         JOIN users u ON u.id = sm.user_id AND u.deactivated_at IS NULL
         JOIN user_notification_settings s ON s.user_id = sm.user_id AND s.space_meeting_notifies
         WHERE sm.space_id = $1 AND sm.role <> 'guest' AND sm.user_id <> $2
           AND NOT EXISTS (SELECT 1 FROM meeting_attendees a
                           WHERE a.meeting_id = $3 AND a.user_id = sm.user_id AND NOT a.is_from_space)
         ORDER BY sm.user_id"#,
      to_db(space),
      to_db(meeting.organizer),
      to_db(meeting.id),
    )
    .fetch_all(self.pool())
    .await?;
    ids.into_iter().map(from_db).collect()
  }

  /// Moves one occurrence of a series (by its start in the series); `false` if the meeting is gone.
  pub async fn move_occurrence(&self, meeting: MeetingId, moved: &MovedOccurrence) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    let result = sqlx::query!(
      r#"INSERT INTO meeting_moved_occurrences (meeting_id, original_start, starts_at, ends_at)
         SELECT id, $2, $3, $4 FROM meetings WHERE id = $1
         ON CONFLICT (meeting_id, original_start) DO UPDATE SET starts_at = $3, ends_at = $4"#,
      to_db(meeting),
      moved.original_start,
      moved.starts_at,
      moved.ends_at,
    )
    .execute(&mut *tx)
    .await?;
    bump_sequence(&mut tx, meeting).await?;
    tx.commit().await?;
    Ok(result.rows_affected() > 0)
  }

  /// Puts a moved occurrence back at its time in the series; `false` if it wasn't moved.
  pub async fn unmove_occurrence(
    &self,
    meeting: MeetingId,
    original_start: OffsetDateTime,
  ) -> Result<bool, DbError> {
    let result = sqlx::query!(
      "DELETE FROM meeting_moved_occurrences WHERE meeting_id = $1 AND original_start = $2",
      to_db(meeting),
      original_start,
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() > 0)
  }

  /// The moved occurrences of these series, by meeting, in the order of their start in the series.
  pub async fn moved_occurrences(
    &self,
    meetings: &[MeetingId],
  ) -> Result<HashMap<MeetingId, Vec<MovedOccurrence>>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT meeting_id, original_start, starts_at, ends_at FROM meeting_moved_occurrences
         WHERE meeting_id = ANY($1) ORDER BY meeting_id, original_start"#,
      &to_db_all(meetings),
    )
    .fetch_all(self.pool())
    .await?;
    let mut moved: HashMap<MeetingId, Vec<MovedOccurrence>> = HashMap::new();
    for row in rows {
      moved
        .entry(from_db(row.meeting_id)?)
        .or_default()
        .push(MovedOccurrence {
          original_start: row.original_start,
          starts_at: row.starts_at,
          ends_at: row.ends_at,
        });
    }
    Ok(moved)
  }

  /// Removes a meeting with its chat and invitees (rollback of a failed creation).
  pub async fn delete_meeting(&self, meeting: &StoredMeeting) -> Result<(), DbError> {
    // The key goes with the meeting, so a retry after an undone creation creates it again.
    sqlx::query!(
      "DELETE FROM create_idempotency_keys WHERE kind = 'meeting' AND resource_id = $1",
      to_db(meeting.id)
    )
    .execute(self.pool())
    .await?;
    sqlx::query!(
      "DELETE FROM channel_role_log WHERE conversation_id = $1",
      to_db(meeting.conversation)
    )
    .execute(self.pool())
    .await?;
    sqlx::query!(
      "DELETE FROM conversations WHERE id = $1",
      to_db(meeting.conversation)
    )
    .execute(self.pool())
    .await?;
    Ok(())
  }

  /// E-mail addresses of the users that have one.
  pub async fn get_user_emails(&self, users: &[UserId]) -> Result<HashMap<UserId, String>, DbError> {
    let raw: Vec<i64> = users.iter().map(|user| to_db(*user)).collect();
    let rows = sqlx::query!(
      "SELECT id, email AS \"email!\" FROM users WHERE id = ANY($1) AND email IS NOT NULL",
      &raw,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.id)?, row.email)))
      .collect()
  }

  /// A link the host hands out by hand.
  pub async fn create_label_invite(
    &self,
    meeting: MeetingId,
    id: MeetingInviteId,
    maybe_label: Option<&str>,
    created_by: UserId,
  ) -> Result<(), DbError> {
    sqlx::query!(
      "INSERT INTO meeting_invites (id, meeting_id, label, created_by) VALUES ($1, $2, $3, $4)",
      to_db(id),
      to_db(meeting),
      maybe_label,
      to_db(created_by),
    )
    .execute(self.pool())
    .await?;
    Ok(())
  }

  pub async fn get_meeting_invite(
    &self,
    id: MeetingInviteId,
  ) -> Result<Option<StoredMeetingInvite>, DbError> {
    let row = sqlx::query!(
      r#"SELECT id, meeting_id, email, label, redeemed_at IS NOT NULL AS "is_redeemed!", guest_user_id,
                is_shared, revoked_at IS NOT NULL AS "is_revoked!", created_by
         FROM meeting_invites WHERE id = $1"#,
      to_db(id),
    )
    .fetch_optional(self.pool())
    .await?;
    row
      .map(|row| {
        Ok(StoredMeetingInvite {
          id: from_db(row.id)?,
          meeting: from_db(row.meeting_id)?,
          maybe_email: row.email,
          maybe_label: row.label,
          is_redeemed: row.is_redeemed,
          maybe_guest_user: from_db_opt(row.guest_user_id)?,
          is_shared: row.is_shared,
          is_revoked: row.is_revoked,
          maybe_created_by: from_db_opt(row.created_by)?,
        })
      })
      .transpose()
  }

  /// The live shared guest link of the meeting, or a new one with `new_id`.
  pub async fn ensure_shared_invite(
    &self,
    meeting: MeetingId,
    new_id: MeetingInviteId,
    created_by: UserId,
  ) -> Result<MeetingInviteId, DbError> {
    let id = sqlx::query_scalar!(
      r#"INSERT INTO meeting_invites (id, meeting_id, created_by, is_shared) VALUES ($1, $2, $3, true)
         ON CONFLICT (meeting_id) WHERE is_shared AND revoked_at IS NULL
         DO UPDATE SET is_shared = EXCLUDED.is_shared
         RETURNING id"#,
      to_db(new_id),
      to_db(meeting),
      to_db(created_by),
    )
    .fetch_one(self.pool())
    .await?;
    from_db(id)
  }

  /// Revokes the meeting's live shared guest link; `false` if it has none.
  pub async fn revoke_shared_invite(&self, meeting: MeetingId) -> Result<bool, DbError> {
    let result = sqlx::query!(
      "UPDATE meeting_invites SET revoked_at = now() WHERE meeting_id = $1 AND is_shared AND revoked_at IS NULL",
      to_db(meeting),
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() > 0)
  }

  /// Makes a one-time invite `id` for one guest of the shared link `shared`, if the link is live and
  /// has handed out fewer than `max_guests` invites. The link's row is locked while counting, so
  /// concurrent guests can't exceed the limit.
  pub async fn claim_shared_invite(
    &self,
    shared: MeetingInviteId,
    id: MeetingInviteId,
    label: &str,
    max_guests: u32,
    waiting_since: OffsetDateTime,
  ) -> Result<SharedInviteClaim, DbError> {
    let mut tx = self.pool().begin().await?;
    let Some(link) = sqlx::query!(
      r#"SELECT meeting_id, created_by FROM meeting_invites
         WHERE id = $1 AND is_shared AND revoked_at IS NULL FOR UPDATE"#,
      to_db(shared),
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
      return Ok(SharedInviteClaim::Revoked);
    };
    // A place counts once its guest is let in (#987 review): waiting guests and claims not yet
    // redeemed have a bound of their own, so a leaked link can't fill the meeting, only the lobby,
    // until the organizer makes the link anew. Turned away, left and ended guests count nowhere.
    let places = sqlx::query!(
      r#"SELECT
           count(*) FILTER (WHERE l.state = 'admitted' AND u.deactivated_at IS NULL) AS "admitted!",
           count(*) FILTER (WHERE (i.guest_user_id IS NULL AND i.created_at > $2)
                             OR (l.state = 'waiting' AND l.requested_at > $2
                                 AND u.deactivated_at IS NULL)) AS "waiting!"
         FROM meeting_invites i
         LEFT JOIN meeting_lobby l ON l.meeting_id = i.meeting_id AND l.user_id = i.guest_user_id
         LEFT JOIN users u ON u.id = i.guest_user_id
         WHERE i.shared_invite_id = $1"#,
      to_db(shared),
      waiting_since,
    )
    .fetch_one(&mut *tx)
    .await?;
    if places.admitted >= i64::from(max_guests) || places.waiting >= i64::from(max_guests) {
      return Ok(SharedInviteClaim::Full);
    }
    sqlx::query!(
      r#"INSERT INTO meeting_invites (id, meeting_id, label, created_by, shared_invite_id)
         VALUES ($1, $2, $3, $4, $5)"#,
      to_db(id),
      link.meeting_id,
      label,
      link.created_by,
      to_db(shared),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(SharedInviteClaim::Claimed)
  }

  /// Marks the invite redeemed by `guest`; `false` if it was redeemed before.
  pub async fn redeem_meeting_invite(&self, id: MeetingInviteId, guest: UserId) -> Result<bool, DbError> {
    let result = sqlx::query!(
      "UPDATE meeting_invites SET redeemed_at = now(), guest_user_id = $2 WHERE id = $1 AND redeemed_at IS NULL",
      to_db(id),
      to_db(guest),
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() > 0)
  }

  /// Puts the guest into the lobby as waiting, or returns the existing state.
  pub async fn enter_lobby(&self, meeting: MeetingId, user: UserId) -> Result<LobbyRow, DbError> {
    let row = sqlx::query!(
      r#"INSERT INTO meeting_lobby (meeting_id, user_id) VALUES ($1, $2)
         ON CONFLICT (meeting_id, user_id) DO UPDATE SET meeting_id = EXCLUDED.meeting_id
         RETURNING state, requested_at"#,
      to_db(meeting),
      to_db(user),
    )
    .fetch_one(self.pool())
    .await?;
    Ok(LobbyRow {
      user,
      state: row.state,
      requested_at: row.requested_at,
    })
  }

  /// A member who is not in the meeting chat knocks: they wait in the lobby. Returns the row and
  /// whether the knock is news for the hosts: a first knock, or a member admitted before who is no
  /// longer in the chat (waiting again). Knocking again while waiting, or after being denied,
  /// changes nothing.
  pub async fn knock_lobby(&self, meeting: MeetingId, user: UserId) -> Result<(LobbyRow, bool), DbError> {
    let maybe_changed = sqlx::query!(
      r#"INSERT INTO meeting_lobby (meeting_id, user_id) VALUES ($1, $2)
         ON CONFLICT (meeting_id, user_id) DO UPDATE
           SET state = 'waiting', requested_at = now(), decided_at = NULL, decided_by = NULL
           WHERE meeting_lobby.state = 'admitted'
         RETURNING state, requested_at"#,
      to_db(meeting),
      to_db(user),
    )
    .fetch_optional(self.pool())
    .await?;
    if let Some(row) = maybe_changed {
      let entry = LobbyRow {
        user,
        state: row.state,
        requested_at: row.requested_at,
      };
      return Ok((entry, true));
    }
    let existing = self
      .get_lobby_entry(meeting, user)
      .await?
      // Only gone if the meeting was deleted in between.
      .ok_or(DbError::Query(sqlx::Error::RowNotFound))?;
    Ok((existing, false))
  }

  /// Gives back the place a shared link handed out when the guest never got in with it (their
  /// account or the redemption failed), so failures don't use up the link.
  pub async fn release_shared_invite_claim(&self, id: MeetingInviteId) -> Result<(), DbError> {
    sqlx::query!(
      "DELETE FROM meeting_invites WHERE id = $1 AND shared_invite_id IS NOT NULL AND redeemed_at IS NULL",
      to_db(id),
    )
    .execute(self.pool())
    .await?;
    Ok(())
  }

  pub async fn get_lobby_entry(&self, meeting: MeetingId, user: UserId) -> Result<Option<LobbyRow>, DbError> {
    let row = sqlx::query!(
      "SELECT state, requested_at FROM meeting_lobby WHERE meeting_id = $1 AND user_id = $2",
      to_db(meeting),
      to_db(user),
    )
    .fetch_optional(self.pool())
    .await?;
    Ok(row.map(|row| LobbyRow {
      user,
      state: row.state,
      requested_at: row.requested_at,
    }))
  }

  /// Active guests of meetings whose access has ended: the meeting is over for longer than
  /// `grace_secs`, or it was cancelled. At most `limit`, oldest meeting first; the caller
  /// deactivates them and asks again.
  pub async fn list_guests_past_access(
    &self,
    now: OffsetDateTime,
    grace_secs: f64,
    limit: i64,
  ) -> Result<Vec<(MeetingId, UserId)>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT DISTINCT l.user_id, l.meeting_id, m.ends_at
         FROM meeting_lobby l
         JOIN meetings m ON m.id = l.meeting_id
         JOIN users u ON u.id = l.user_id
         WHERE u.kind = 'guest' AND u.deactivated_at IS NULL
           AND (m.status <> 'scheduled' OR m.ends_at + make_interval(secs => $2) < $1)
         ORDER BY m.ends_at, l.user_id
         LIMIT $3"#,
      now,
      grace_secs,
      limit,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.meeting_id)?, from_db(row.user_id)?)))
      .collect()
  }

  /// Active guests a host let into the meeting whose chat is `conversation`. Empty for a
  /// conversation that is no meeting chat.
  pub async fn admitted_guests_of_chat(&self, conversation: ConversationId) -> Result<Vec<UserId>, DbError> {
    let ids = sqlx::query_scalar!(
      r#"SELECT DISTINCT l.user_id
         FROM meetings m
         JOIN meeting_lobby l ON l.meeting_id = m.id
         JOIN users u ON u.id = l.user_id
         WHERE m.conversation_id = $1 AND l.state = 'admitted'
           AND u.kind = 'guest' AND u.deactivated_at IS NULL
         ORDER BY l.user_id"#,
      to_db(conversation),
    )
    .fetch_all(self.pool())
    .await?;
    ids.into_iter().map(from_db).collect()
  }

  /// Active guests a host let into a scheduled meeting, with the meeting's chat: a page of at
  /// most `limit` by guest, after `maybe_after`.
  pub async fn list_admitted_guests(
    &self,
    maybe_after: Option<UserId>,
    limit: i64,
  ) -> Result<Vec<(ConversationId, UserId)>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT DISTINCT l.user_id, m.conversation_id
         FROM meeting_lobby l
         JOIN meetings m ON m.id = l.meeting_id
         JOIN users u ON u.id = l.user_id
         WHERE l.state = 'admitted' AND m.status = 'scheduled'
           AND u.kind = 'guest' AND u.deactivated_at IS NULL
           AND l.user_id > $1
         ORDER BY l.user_id
         LIMIT $2"#,
      maybe_after.map_or(i64::MIN, to_db),
      limit,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.conversation_id)?, from_db(row.user_id)?)))
      .collect()
  }

  /// The meeting's link token, stored as `candidate` if the meeting has none yet (meetings from
  /// before #987 get theirs on first need).
  pub async fn ensure_meeting_link(&self, meeting: MeetingId, candidate: &str) -> Result<String, DbError> {
    // Read first: listing meetings asks for every link, and nearly all exist already.
    if let Some(token) = self.meeting_links(&[meeting]).await?.remove(&meeting) {
      return Ok(token);
    }
    sqlx::query!(
      "INSERT INTO meeting_links (meeting_id, token) VALUES ($1, $2) ON CONFLICT (meeting_id) DO NOTHING",
      to_db(meeting),
      candidate,
    )
    .execute(self.pool())
    .await?;
    let row = sqlx::query!(
      "SELECT token FROM meeting_links WHERE meeting_id = $1",
      to_db(meeting),
    )
    .fetch_one(self.pool())
    .await?;
    Ok(row.token)
  }

  /// Gives the meeting a new link token in one transaction (#987 review): the old token names
  /// nothing from now on, every live shared link and unredeemed personal invite of the meeting is
  /// revoked, and guests still waiting lose the "came with the link" mark, so they wait for a
  /// host's click like guests of old links.
  pub async fn renew_meeting_link(&self, meeting: MeetingId, token: &str) -> Result<(), DbError> {
    let mut tx = self.pool().begin().await?;
    sqlx::query!(
      r#"INSERT INTO meeting_links (meeting_id, token) VALUES ($1, $2)
         ON CONFLICT (meeting_id) DO UPDATE SET token = EXCLUDED.token, created_at = now()"#,
      to_db(meeting),
      token,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      r#"UPDATE meeting_invites SET revoked_at = now()
         WHERE meeting_id = $1 AND revoked_at IS NULL AND (is_shared OR redeemed_at IS NULL)"#,
      to_db(meeting),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "UPDATE meeting_lobby SET is_by_link = false WHERE meeting_id = $1 AND state = 'waiting'",
      to_db(meeting),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
  }

  /// The link tokens of the meetings that have one.
  pub async fn meeting_links(&self, meetings: &[MeetingId]) -> Result<HashMap<MeetingId, String>, DbError> {
    let rows = sqlx::query!(
      "SELECT meeting_id, token FROM meeting_links WHERE meeting_id = ANY($1)",
      &to_db_all(meetings),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.meeting_id)?, row.token)))
      .collect()
  }

  /// The meeting a link token names, if any.
  pub async fn meeting_by_link(&self, token: &str) -> Result<Option<MeetingId>, DbError> {
    let row = sqlx::query!("SELECT meeting_id FROM meeting_links WHERE token = $1", token)
      .fetch_optional(self.pool())
      .await?;
    row.map(|row| from_db(row.meeting_id)).transpose()
  }

  /// Notes whether `user` knocked with the meeting link's token (current at the time).
  pub async fn mark_lobby_by_link(
    &self,
    meeting: MeetingId,
    user: UserId,
    is_by_link: bool,
  ) -> Result<(), DbError> {
    sqlx::query!(
      "UPDATE meeting_lobby SET is_by_link = $3 WHERE meeting_id = $1 AND user_id = $2",
      to_db(meeting),
      to_db(user),
      is_by_link,
    )
    .execute(self.pool())
    .await?;
    Ok(())
  }

  /// The users of the meeting's lobby who knocked with its link's token.
  pub async fn lobby_by_link(&self, meeting: MeetingId) -> Result<HashSet<UserId>, DbError> {
    let rows = sqlx::query!(
      "SELECT user_id FROM meeting_lobby WHERE meeting_id = $1 AND is_by_link",
      to_db(meeting),
    )
    .fetch_all(self.pool())
    .await?;
    rows.into_iter().map(|row| from_db(row.user_id)).collect()
  }

  /// Notes the identity key fingerprint a waiting guest's page reports with its device, once.
  /// `true` the first time (the hosts are told then); `false` when it was reported before or the
  /// guest no longer waits.
  pub async fn set_knock_fingerprint(
    &self,
    meeting: MeetingId,
    user: UserId,
    fingerprint: &str,
  ) -> Result<bool, DbError> {
    let result = sqlx::query!(
      r#"UPDATE meeting_lobby SET knock_fingerprint = $3, device_announced_at = now()
         WHERE meeting_id = $1 AND user_id = $2 AND state = 'waiting' AND device_announced_at IS NULL"#,
      to_db(meeting),
      to_db(user),
      fingerprint,
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() == 1)
  }

  /// The fingerprints guests of the meeting reported with their devices, by guest.
  pub async fn knock_fingerprints(&self, meeting: MeetingId) -> Result<HashMap<UserId, String>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT user_id, knock_fingerprint AS "fingerprint!" FROM meeting_lobby
         WHERE meeting_id = $1 AND knock_fingerprint IS NOT NULL"#,
      to_db(meeting),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.user_id)?, row.fingerprint)))
      .collect()
  }

  /// How many guests of the shared link `guest` came with are let in now; `None` when the guest
  /// came with no shared link (a personal invite has its own single place).
  pub async fn admitted_of_guests_link(
    &self,
    meeting: MeetingId,
    guest: UserId,
  ) -> Result<Option<i64>, DbError> {
    let row = sqlx::query!(
      r#"SELECT (SELECT count(*) FROM meeting_invites j
                 JOIN meeting_lobby l ON l.meeting_id = j.meeting_id AND l.user_id = j.guest_user_id
                 JOIN users u ON u.id = l.user_id
                 WHERE j.shared_invite_id = i.shared_invite_id AND l.state = 'admitted'
                   AND u.deactivated_at IS NULL) AS "admitted!"
         FROM meeting_invites i
         WHERE i.meeting_id = $1 AND i.guest_user_id = $2 AND i.shared_invite_id IS NOT NULL"#,
      to_db(meeting),
      to_db(guest),
    )
    .fetch_optional(self.pool())
    .await?;
    Ok(row.map(|row| row.admitted))
  }

  /// Notes that `user`'s app lets guests in by the flow without a link secret (#987).
  pub async fn mark_guest_admitter(&self, user: UserId) -> Result<(), DbError> {
    sqlx::query!(
      r#"INSERT INTO guest_admitters (user_id) VALUES ($1)
         ON CONFLICT (user_id) DO UPDATE SET seen_at = now()"#,
      to_db(user),
    )
    .execute(self.pool())
    .await?;
    Ok(())
  }

  /// Whether `user`'s app was seen letting guests in by the flow without a link secret.
  pub async fn is_guest_admitter(&self, user: UserId) -> Result<bool, DbError> {
    let row = sqlx::query!(
      "SELECT 1 AS one FROM guest_admitters WHERE user_id = $1",
      to_db(user)
    )
    .fetch_optional(self.pool())
    .await?;
    Ok(row.is_some())
  }

  /// Keeps the organizer's signed admitters of a meeting (#1103) unless a statement with the same
  /// or a higher sequence is stored already. Whether it was kept.
  pub async fn put_meeting_admitters(
    &self,
    meeting: MeetingId,
    sequence: i64,
    statement: &[u8],
  ) -> Result<bool, DbError> {
    let result = sqlx::query!(
      r#"INSERT INTO meeting_admitters (meeting_id, sequence, statement) VALUES ($1, $2, $3)
         ON CONFLICT (meeting_id) DO UPDATE
           SET sequence = EXCLUDED.sequence, statement = EXCLUDED.statement, updated_at = now()
           WHERE meeting_admitters.sequence < EXCLUDED.sequence"#,
      to_db(meeting),
      sequence,
      statement,
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() == 1)
  }

  /// The newest signed admitters of a meeting, as the organizer's device published them.
  pub async fn meeting_admitters(&self, meeting: MeetingId) -> Result<Option<Vec<u8>>, DbError> {
    let row = sqlx::query!(
      "SELECT statement FROM meeting_admitters WHERE meeting_id = $1",
      to_db(meeting),
    )
    .fetch_optional(self.pool())
    .await?;
    Ok(row.map(|row| row.statement))
  }

  /// Keeps a host list the organizer signed (#1720) and the co-hosts it names; a handover also
  /// makes the new organizer the meeting's organizer (and chat admin, the former one a member and
  /// an invitee who accepted) and increases the iCalendar sequence. Refused when `caller` no longer
  /// organizes the meeting, when a list with the same or a higher sequence is stored, or after
  /// `max_handovers` handovers. Every handover is kept; of the other lists only the newest.
  pub async fn put_meeting_hosts(
    &self,
    meeting: MeetingId,
    caller: UserId,
    list: &NewHostList<'_>,
    max_handovers: i64,
  ) -> Result<HostListOutcome, DbError> {
    let mut tx = self.pool().begin().await?;
    let Some(row) = sqlx::query!(
      "SELECT organizer_user_id, conversation_id FROM meetings WHERE id = $1 FOR UPDATE",
      to_db(meeting),
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
      return Ok(HostListOutcome::NotOrganizer);
    };
    if from_db::<UserId>(row.organizer_user_id)? != caller {
      return Ok(HostListOutcome::NotOrganizer);
    }
    let stored = sqlx::query!(
      r#"SELECT max(sequence) AS newest, count(*) FILTER (WHERE is_handover) AS "handovers!"
         FROM meeting_host_lists WHERE meeting_id = $1"#,
      to_db(meeting),
    )
    .fetch_one(&mut *tx)
    .await?;
    if stored.newest.is_some_and(|newest| newest >= list.sequence) {
      return Ok(HostListOutcome::Stale);
    }
    if list.maybe_handover.is_some() && stored.handovers >= max_handovers {
      return Ok(HostListOutcome::TooManyHandovers);
    }
    sqlx::query!(
      r#"INSERT INTO meeting_host_lists (meeting_id, sequence, statement, is_handover)
         VALUES ($1, $2, $3, $4)"#,
      to_db(meeting),
      list.sequence,
      list.statement,
      list.maybe_handover.is_some(),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "DELETE FROM meeting_host_lists WHERE meeting_id = $1 AND sequence < $2 AND NOT is_handover",
      to_db(meeting),
      list.sequence,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "DELETE FROM meeting_co_hosts WHERE meeting_id = $1",
      to_db(meeting)
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      r#"INSERT INTO meeting_co_hosts (meeting_id, user_id) SELECT $1, unnest($2::bigint[])
         ON CONFLICT DO NOTHING"#,
      to_db(meeting),
      &to_db_all(list.co_hosts),
    )
    .execute(&mut *tx)
    .await?;
    if let Some(handover) = list.maybe_handover {
      sqlx::query!(
        "UPDATE meetings SET organizer_user_id = $2, sequence = sequence + 1 WHERE id = $1",
        to_db(meeting),
        to_db(handover.new_organizer),
      )
      .execute(&mut *tx)
      .await?;
      sqlx::query!(
        "DELETE FROM meeting_attendees WHERE meeting_id = $1 AND user_id = $2",
        to_db(meeting),
        to_db(handover.new_organizer),
      )
      .execute(&mut *tx)
      .await?;
      sqlx::query!(
        r#"INSERT INTO meeting_attendees (id, meeting_id, user_id, rsvp) VALUES ($1, $2, $3, 'accepted')
           ON CONFLICT DO NOTHING"#,
        to_db(handover.former_attendee),
        to_db(meeting),
        to_db(caller),
      )
      .execute(&mut *tx)
      .await?;
      sqlx::query!(
        r#"UPDATE memberships SET role = CASE WHEN user_id = $2 THEN 'admin' ELSE 'member' END
           WHERE conversation_id = $1 AND user_id IN ($2, $3)"#,
        row.conversation_id,
        to_db(handover.new_organizer),
        to_db(caller),
      )
      .execute(&mut *tx)
      .await?;
    }
    tx.commit().await?;
    Ok(HostListOutcome::Kept)
  }

  /// The host lists a checker follows (#1720): every handover and the newest list, oldest first.
  pub async fn meeting_host_lists(&self, meeting: MeetingId) -> Result<Vec<Vec<u8>>, DbError> {
    Ok(
      sqlx::query_scalar!(
        "SELECT statement FROM meeting_host_lists WHERE meeting_id = $1 ORDER BY sequence",
        to_db(meeting),
      )
      .fetch_all(self.pool())
      .await?,
    )
  }

  /// The co-hosts of each of `meetings` that has any (#1720). One query for a whole list.
  pub async fn meeting_co_hosts(
    &self,
    meetings: &[MeetingId],
  ) -> Result<HashMap<MeetingId, Vec<UserId>>, DbError> {
    let rows = sqlx::query!(
      "SELECT meeting_id, user_id FROM meeting_co_hosts WHERE meeting_id = ANY($1) ORDER BY meeting_id, user_id",
      &to_db_all(meetings),
    )
    .fetch_all(self.pool())
    .await?;
    let mut co_hosts: HashMap<MeetingId, Vec<UserId>> = HashMap::new();
    for row in rows {
      co_hosts
        .entry(from_db(row.meeting_id)?)
        .or_default()
        .push(from_db(row.user_id)?);
    }
    Ok(co_hosts)
  }

  /// Guests waiting for a decision, longest waiting first.
  pub async fn list_waiting(&self, meeting: MeetingId) -> Result<Vec<LobbyRow>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT user_id, state, requested_at FROM meeting_lobby
         WHERE meeting_id = $1 AND state = 'waiting' ORDER BY requested_at, user_id"#,
      to_db(meeting),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(LobbyRow {
          user: from_db(row.user_id)?,
          state: row.state,
          requested_at: row.requested_at,
        })
      })
      .collect()
  }

  /// Admits or denies a waiting guest (`state` is `admitted` or `denied`); an admitted guest joins
  /// the meeting chat. `false` if the guest was not waiting.
  pub async fn decide_lobby(
    &self,
    meeting: &StoredMeeting,
    user: UserId,
    state: &str,
    decided_by: UserId,
  ) -> Result<bool, DbError> {
    let mut tx = self.pool().begin().await?;
    let result = sqlx::query!(
      r#"UPDATE meeting_lobby SET state = $3, decided_at = now(), decided_by = $4
         WHERE meeting_id = $1 AND user_id = $2 AND state = 'waiting'"#,
      to_db(meeting.id),
      to_db(user),
      state,
      to_db(decided_by),
    )
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
      return Ok(false);
    }
    if state == "admitted" {
      sqlx::query!(
        "INSERT INTO memberships (conversation_id, user_id, role) VALUES ($1, $2, 'member') ON CONFLICT DO NOTHING",
        to_db(meeting.conversation),
        to_db(user),
      )
      .execute(&mut *tx)
      .await?;
    }
    tx.commit().await?;
    Ok(true)
  }

  /// Members of the meeting chat who may host: the organizer, chat admins and co-hosts (#1720).
  pub async fn meeting_host_ids(&self, meeting: &StoredMeeting) -> Result<Vec<UserId>, DbError> {
    let ids = sqlx::query_scalar!(
      r#"SELECT user_id FROM memberships WHERE conversation_id = $1
           AND (role = 'admin' OR user_id IN (SELECT user_id FROM meeting_co_hosts WHERE meeting_id = $2))
         ORDER BY user_id"#,
      to_db(meeting.conversation),
      to_db(meeting.id),
    )
    .fetch_all(self.pool())
    .await?;
    let mut hosts: Vec<UserId> = ids.into_iter().map(from_db).collect::<Result<_, _>>()?;
    if !hosts.contains(&meeting.organizer) {
      hosts.push(meeting.organizer);
    }
    Ok(hosts)
  }

  /// The user's role in each of `conversations` they are a member of; the others are left out.
  /// One query for a whole meeting list (#1305).
  pub async fn member_roles(
    &self,
    user: UserId,
    conversations: &[ConversationId],
  ) -> Result<HashMap<ConversationId, ChannelRole>, DbError> {
    let rows = sqlx::query!(
      "SELECT conversation_id, role FROM memberships WHERE user_id = $1 AND conversation_id = ANY($2)",
      to_db(user),
      &to_db_all(conversations),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| Ok((from_db(row.conversation_id)?, ChannelRole::from(row.role))))
      .collect()
  }

  /// IDs of users the meeting concerns: organizer and invited users.
  /// The organizer, the users invited by name and the invited space's members who aren't guests.
  pub async fn meeting_user_ids(&self, meeting: &StoredMeeting) -> Result<Vec<UserId>, DbError> {
    let ids = sqlx::query_scalar!(
      r#"SELECT user_id AS "user_id!" FROM meeting_attendees WHERE meeting_id = $1 AND user_id IS NOT NULL
         UNION
         SELECT user_id FROM space_members WHERE space_id = $2 AND role <> 'guest'"#,
      to_db(meeting.id),
      meeting.maybe_invited_space.map(to_db),
    )
    .fetch_all(self.pool())
    .await?;
    let mut users: Vec<UserId> = ids.into_iter().map(from_db).collect::<Result<_, _>>()?;
    users.push(meeting.organizer);
    users.sort_unstable();
    users.dedup();
    Ok(users)
  }
}

/// Every change sent to invitees increases the event's iCalendar SEQUENCE.
async fn bump_sequence(tx: &mut sqlx::PgConnection, meeting: MeetingId) -> Result<(), DbError> {
  sqlx::query!(
    "UPDATE meetings SET sequence = sequence + 1 WHERE id = $1",
    to_db(meeting)
  )
  .execute(tx)
  .await?;
  Ok(())
}

fn same_person(existing: &StoredAttendee, candidate: &NewAttendee) -> bool {
  match (existing.maybe_user, candidate.maybe_user) {
    (Some(a), Some(b)) => a == b,
    (None, None) => existing.maybe_email == candidate.maybe_email,
    _ => false,
  }
}

async fn insert_attendee(
  tx: &mut sqlx::PgConnection,
  meeting: MeetingId,
  attendee: &NewAttendee,
) -> Result<(), DbError> {
  sqlx::query!(
    r#"INSERT INTO meeting_attendees (id, meeting_id, user_id, email, display_name, sent_by_organizer)
       VALUES ($1, $2, $3, $4, $5, $6)"#,
    to_db(attendee.id),
    to_db(meeting),
    attendee.maybe_user.map(to_db),
    attendee.maybe_email,
    attendee.maybe_name,
    attendee.is_sent_by_organizer && attendee.maybe_user.is_none(),
  )
  .execute(tx)
  .await?;
  Ok(())
}
