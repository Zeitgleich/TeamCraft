//! Calendars in administration (docs/calendar.md §9): the team calendars of a space as space admins
//! and server admins see them (metadata only, never contents), and the meetings of people who left,
//! listed for somebody to take over or cancel (§9.3).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{CalendarId, CalendarProtection, MeetingId, SpaceId, UnixMillis, UserId};

/// The longest calendar retention a workspace may set, in months (20 years).
pub const MAX_CALENDAR_RETENTION_MONTHS: u32 = 240;

/// One team calendar of a space, without its contents (admin.md §3.17): what the server knows anyway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TeamCalendarSummary {
  pub id: CalendarId,
  pub space_id: SpaceId,
  /// The plain name (a team calendar's name is readable by the server, like a channel's).
  pub name: String,
  #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
  pub maybe_color: Option<String>,
  pub protection: CalendarProtection,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_archived: bool,
  /// Members who read and write it: the space's members who aren't guests.
  pub member_count: u32,
  /// Live objects (events, tasks, changed occurrences).
  pub object_count: u32,
  /// The calendar's version, the base of an archive or restore (`expected_version`).
  pub version: u64,
  pub created_at: UnixMillis,
  /// The newest change of the calendar itself or of one of its objects.
  pub last_change_at: UnixMillis,
}

/// `GET /api/v1/spaces/{space_id}/team-calendars`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TeamCalendarsResponse {
  pub calendars: Vec<TeamCalendarSummary>,
}

/// A meeting whose organizer is deactivated and that still has occurrences ahead (docs/calendar.md
/// §9.3): nothing is cancelled silently, somebody takes it over or cancels it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LeaverMeeting {
  pub meeting_id: MeetingId,
  /// The title, readable by the server like every meeting record (docs/meetings.md).
  pub title: String,
  pub organizer: UserId,
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space_id: Option<SpaceId>,
  /// The first occurrence's start; for a series the series start.
  pub starts_at: UnixMillis,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_recurring: bool,
}

/// `GET /api/v1/meetings/left-behind`: the meetings of people who left that the caller may take over
/// or cancel (server admins: all; space admins: those of their spaces; co-hosts: their meetings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LeaverMeetingsResponse {
  pub meetings: Vec<LeaverMeeting>,
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{Id, Snowflake};

  #[test]
  fn a_summary_keeps_its_wire_shape() {
    let summary = TeamCalendarSummary {
      id: CalendarId::from_snowflake(Snowflake::new(1).unwrap()),
      space_id: SpaceId::from_snowflake(Snowflake::new(2).unwrap()),
      name: "Team".to_owned(),
      maybe_color: None,
      protection: CalendarProtection::Encrypted,
      is_archived: false,
      member_count: 3,
      object_count: 4,
      version: 7,
      created_at: UnixMillis(5),
      last_change_at: UnixMillis(6),
    };
    let json = serde_json::to_value(&summary).unwrap();
    assert_eq!(
      json,
      serde_json::json!({
        "id": "1", "space_id": "2", "name": "Team", "protection": "encrypted",
        "member_count": 3, "object_count": 4, "version": 7, "created_at": 5, "last_change_at": 6
      })
    );
  }
}
