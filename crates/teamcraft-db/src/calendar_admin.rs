//! Calendars in administration (docs/calendar.md §9): the team calendars of a space with what the
//! console shows of them (never their contents), and the meetings people who left still organize.

use teamcraft_proto::{CalendarId, CalendarProtection, MeetingId, SpaceId, UserId};
use time::OffsetDateTime;

use crate::database::Database;
use crate::error::DbError;
use crate::ids::{from_db, from_db_opt, to_db};

/// Most meetings one listing of left-behind meetings returns; a long list is worked off from the top.
const MAX_LEFT_BEHIND_MEETINGS: i64 = 500;

/// One team calendar with its counts, as the console lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamCalendarRow {
  pub id: CalendarId,
  pub space_id: SpaceId,
  pub name: String,
  pub maybe_color: Option<String>,
  pub protection: CalendarProtection,
  pub is_archived: bool,
  /// The space's members who aren't guests.
  pub member_count: u32,
  pub object_count: u32,
  pub version: u64,
  pub created_at: OffsetDateTime,
  /// The newest of the calendar's own change and its newest object write.
  pub last_change_at: OffsetDateTime,
}

/// A scheduled meeting whose organizer is deactivated, still on or ahead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftBehindMeeting {
  pub id: MeetingId,
  pub title: String,
  pub organizer: UserId,
  pub maybe_space: Option<SpaceId>,
  pub starts_at: OffsetDateTime,
  pub is_recurring: bool,
}

/// Whose left-behind meetings a listing returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftBehindScope {
  /// Every one: a server admin.
  All,
  /// Those of spaces this user is a space admin of, and those this user co-hosts.
  ManagedBy(UserId),
}

impl Database {
  /// The team calendars of a space with their member and object counts and their last change,
  /// oldest first. Bounded by `max_team_calendars_per_space`.
  pub async fn team_calendar_rows(&self, space: SpaceId) -> Result<Vec<TeamCalendarRow>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT c.id, c.space_id AS "space_id!", c.name AS "name!", c.color, c.protection, c.archived_at,
           c.object_count, c.version, c.created_at,
           GREATEST(c.updated_at, COALESCE(
             (SELECT o.updated_at FROM calendar_objects o WHERE o.calendar_id = c.id ORDER BY o.revision DESC LIMIT 1),
             c.updated_at)) AS "last_change_at!",
           (SELECT count(*) FROM space_members m WHERE m.space_id = c.space_id AND m.role <> 'guest') AS "member_count!"
         FROM calendars c
         WHERE c.space_id = $1 AND c.kind = 'team'
         ORDER BY c.id"#,
      to_db(space),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(TeamCalendarRow {
          id: from_db(row.id)?,
          space_id: from_db(row.space_id)?,
          name: row.name,
          maybe_color: row.color,
          protection: CalendarProtection::from(row.protection),
          is_archived: row.archived_at.is_some(),
          member_count: u32::try_from(row.member_count).unwrap_or(u32::MAX),
          object_count: u32::try_from(row.object_count).unwrap_or(0),
          version: u64::try_from(row.version).unwrap_or(0),
          created_at: row.created_at,
          last_change_at: row.last_change_at,
        })
      })
      .collect()
  }

  /// Scheduled meetings whose organizer is deactivated and that haven't ended before `now`: a
  /// single meeting until its end, a series while its rule may still produce occurrences (the
  /// rule's end isn't read here; a series that ran out is cancelled or ended by whoever looks).
  /// Soonest first, at most [`MAX_LEFT_BEHIND_MEETINGS`].
  pub async fn left_behind_meetings(
    &self,
    scope: LeftBehindScope,
    now: OffsetDateTime,
  ) -> Result<Vec<LeftBehindMeeting>, DbError> {
    let (is_all, viewer) = match scope {
      LeftBehindScope::All => (true, 0),
      LeftBehindScope::ManagedBy(user) => (false, to_db(user)),
    };
    let rows = sqlx::query!(
      r#"SELECT m.id, m.title, m.organizer_user_id, m.space_id, m.starts_at, m.recurrence_rule
         FROM meetings m
         JOIN users u ON u.id = m.organizer_user_id
         WHERE u.deactivated_at IS NOT NULL
           AND m.status = 'scheduled'
           AND (m.ends_at > $2 OR m.recurrence_rule IS NOT NULL)
           AND ($1
             OR EXISTS (SELECT 1 FROM space_members s
                        WHERE s.space_id = m.space_id AND s.user_id = $3 AND s.role = 'space_admin')
             OR EXISTS (SELECT 1 FROM meeting_co_hosts h WHERE h.meeting_id = m.id AND h.user_id = $3))
         ORDER BY m.starts_at, m.id
         LIMIT $4"#,
      is_all,
      now,
      viewer,
      MAX_LEFT_BEHIND_MEETINGS,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(LeftBehindMeeting {
          id: from_db(row.id)?,
          title: row.title,
          organizer: from_db(row.organizer_user_id)?,
          maybe_space: from_db_opt(row.space_id)?,
          starts_at: row.starts_at,
          is_recurring: row.recurrence_rule.is_some(),
        })
      })
      .collect()
  }
}
