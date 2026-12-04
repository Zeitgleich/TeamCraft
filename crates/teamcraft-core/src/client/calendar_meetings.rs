//! Meetings in the calendar (docs/calendar.md §6.1, §6.2).
//!
//! - **Linked entries:** a meeting saved from the editor is a calendar entry carrying the meeting's
//!   ID (`X-TEAMCRAFT-MEETING`); the shell creates the meeting record first (idempotent), then the
//!   entry (queued, retried). Either way round nothing is lost: a meeting without an entry still
//!   shows, from the meeting list.
//! - **Invitations:** the user's meetings from `GET /meetings` that no entry of theirs is linked
//!   to show in the default calendar, marked by the user's answer ([`meeting_occurrences`]).
//!   Answering ([`Client::answer_meeting`]) tells the server; accepting (or "maybe") also keeps the
//!   meeting as an entry of the default calendar under an ID made from the meeting's, so it stays
//!   after the meeting record is gone and the invitation is not shown twice.
//! - **Space-wide meetings** ("Everyone in Space A"): shown only while this device can believe the
//!   organizer is a member of the space who isn't a guest: vouched for by the signed roster and in
//!   the space's members group as this device holds it (crypto review of #2544, point 7). The
//!   server's word alone never puts a stranger's meeting into a member's calendar.
//! - **Their chats** are ordinary meeting chats (docs/calendar.md §6.5). While such a meeting is
//!   upcoming, the organizer's or a host's device adds the space's joiners to its group
//!   ([`Client::add_space_meeting_joiners`]): only users the signed roster vouches for and, where
//!   this device holds the space's members group, who are in it; never on the server's list alone.
//!   Every member's app holds each add commit in such a chat to the same rule
//!   ([`space_of_meeting_chat`], `trust`). Leavers go with the leftover check (`space_members`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use teamcraft_client_api::calendar::rrule::RecurrenceRule;
use teamcraft_client_api::calendar::view::{
  AuthorMark, DraftTiming, EditScope, EntryDraft, EntryKindView, EntryRef, InvitationView, MeetingAnswer,
  OccurrenceView, RangeQuery, ShowAsView, WriteState,
};
use teamcraft_proto::{
  CalendarEventId, CalendarId, CalendarKind, ConversationId, Id as _, ListMeetingsQuery, MeetingId,
  MeetingResponse, MeetingStatus, RsvpStatus, SpaceId, UnixMillis, UserId,
};

use super::Client;
use crate::api::ServerApi;
use crate::calendar_store;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// Where the listed meetings are kept for the calendar screens (they read the store only).
const MEETINGS_KEY: &str = "calendar-meetings";
/// The meeting list the calendar keeps: from a month back to a year ahead of the last read.
const LIST_BACK_MS: i64 = 31 * DAY_MS;
const LIST_AHEAD_MS: i64 = 366 * DAY_MS;
const LIST_LIMIT: u32 = 500;
const DAY_MS: i64 = 86_400_000;
/// The first bytes of the entry ID a meeting kept from an invitation gets (then the meeting's ID).
/// Byte 6 is 0, so it is never a random (version 4) event ID.
const MEETING_ENTRY_PREFIX: [u8; 8] = *b"TCMEET\0\0";

/// The listed meetings as the calendar keeps them.
#[derive(Debug, Default, Serialize, Deserialize)]
struct HeldMeetings {
  meetings: Vec<MeetingResponse>,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Reads the user's meetings for the calendar (on every gateway connection and when a
  /// `meeting_update` arrives). Space-wide meetings whose organizer this device can't believe are
  /// left out. `true` when the calendar screens should read again.
  pub async fn sync_calendar_meetings(&mut self) -> Result<bool, CoreError> {
    let now = self.now_ms();
    let query = ListMeetingsQuery {
      maybe_from: Some(UnixMillis(now - LIST_BACK_MS)),
      maybe_to: Some(UnixMillis(now + LIST_AHEAD_MS)),
      maybe_limit: Some(LIST_LIMIT),
    };
    let listed = self.api.list_meetings(&query).await?;
    let mut meetings = Vec::with_capacity(listed.meetings.len());
    for meeting in listed.meetings {
      if self.is_believable_meeting(&meeting)? {
        meetings.push(meeting);
      }
    }
    let held = HeldMeetings { meetings };
    records::put_json(&self.store, Table::SyncState, MEETINGS_KEY, &held)?;
    calendar_store::note_changed(&self.store)?;
    Ok(true)
  }

  /// docs/calendar.md §6.5: on the organizer's and the hosts' devices, adds the joiners of the
  /// invited space to the groups of the upcoming space-wide meetings (after each read of the
  /// meetings). Joiners are the users the server lists in the meeting's chat whom the signed roster
  /// vouches for and, where this device holds the space's members group, who are in it; anybody
  /// else waits. A chat that fails doesn't stop the others.
  pub async fn add_space_meeting_joiners(&mut self) -> Result<(), CoreError> {
    let now = self.now_ms();
    let held: HeldMeetings =
      records::get_json(&self.store, Table::SyncState, MEETINGS_KEY)?.unwrap_or_default();
    let mut chats = BTreeSet::new();
    for meeting in held
      .meetings
      .iter()
      .filter(|meeting| is_upcoming_space_meeting(meeting, now))
    {
      let Some(space) = meeting.maybe_invited_space else {
        continue;
      };
      if self.hosts_meeting_chat(meeting, now)? {
        chats.insert((meeting.conversation_id, space));
      }
    }
    for (chat, space) in chats {
      if let Err(error) = self.add_space_joiners_to(chat, space).await {
        tracing::debug!(conversation_id = %chat, %error, "space joiners wait for the next round");
      }
    }
    Ok(())
  }

  /// The users of the space a space-wide meeting's chat may hold besides those named: vouched for
  /// by the signed roster, and in the space's members group where this device holds it. Also what
  /// an edit of the named invitees leaves in the group.
  pub(crate) fn space_member_in_chat(&mut self, space: SpaceId, user: UserId) -> Result<bool, CoreError> {
    if !self.workspace()?.vouches_for_member(user) {
      return Ok(false);
    }
    match self.space_members_group(space)? {
      Some(group) if self.has_group(group)? => Ok(self.group_users(group)?.contains(&user)),
      _ => Ok(true),
    }
  }

  /// Whether this device's user organizes the meeting or hosts it by the verified host list.
  fn hosts_meeting_chat(&mut self, meeting: &MeetingResponse, now: i64) -> Result<bool, CoreError> {
    let me = self.user_id();
    if meeting.organizer_user_id == me {
      return Ok(true);
    }
    let workspace = self.workspace()?;
    let hosts = super::meeting_hosts::meeting_host_users(
      &self.store,
      meeting.conversation_id,
      &workspace,
      self.meeting_time(now),
    )?;
    Ok(hosts.contains(&me))
  }

  /// [`Self::add_space_meeting_joiners`] for one chat, once its group is on this device.
  async fn add_space_joiners_to(&mut self, chat: ConversationId, space: SpaceId) -> Result<(), CoreError> {
    if !self.has_group(chat)? {
      return Ok(());
    }
    let listed = self.api.list_members(chat).await?;
    let mut everyone = self.group_users(chat)?;
    let mut is_joined = false;
    for member in listed.members {
      let user = member.user.id;
      if !everyone.contains(&user) && self.space_member_in_chat(space, user)? {
        everyone.push(user);
        is_joined = true;
      }
    }
    if is_joined {
      Box::pin(self.set_up_meeting_chat_with(chat, &everyone)).await?;
    }
    Ok(())
  }

  /// The meetings mark (`LiveMarks::meetings`): moves with every `meeting_update`.
  pub fn meetings_mark(&self) -> Result<u64, CoreError> {
    Ok(crate::read_state::marks(&self.store)?.meetings)
  }

  /// Answers a meeting: the server first, then the calendar. Accepting or "maybe" keeps the meeting
  /// as an entry of the default calendar (once); declining takes that entry away.
  pub async fn answer_meeting(&mut self, meeting: MeetingId, answer: MeetingAnswer) -> Result<(), CoreError> {
    let status = match answer {
      MeetingAnswer::NeedsAction => RsvpStatus::NeedsAction,
      MeetingAnswer::Accepted => RsvpStatus::Accepted,
      MeetingAnswer::Tentative => RsvpStatus::Tentative,
      MeetingAnswer::Declined => RsvpStatus::Declined,
    };
    self.api.set_meeting_rsvp(meeting, status.clone()).await?;
    let me = self.user_id();
    let mut held: HeldMeetings =
      records::get_json(&self.store, Table::SyncState, MEETINGS_KEY)?.unwrap_or_default();
    for listed in held.meetings.iter_mut().filter(|listed| listed.id == meeting) {
      set_own_answer(listed, me, &status);
    }
    records::put_json(&self.store, Table::SyncState, MEETINGS_KEY, &held)?;
    let Some(calendar) = default_calendar(&self.store)?.map(|default| default.id) else {
      calendar_store::note_changed(&self.store)?;
      return Ok(());
    };
    let entry = EntryRef {
      calendar_id: calendar,
      event_id: meeting_entry_id(meeting),
      maybe_recurrence_key: None,
    };
    let (maybe_kept, _) = calendar_store::event_entries(&self.store, calendar, entry.event_id)?;
    match answer {
      MeetingAnswer::Accepted | MeetingAnswer::Tentative => {
        // The series as the server lists it: its first listed occurrence carries the rule.
        let maybe_first = held
          .meetings
          .iter()
          .filter(|listed| listed.id == meeting)
          .min_by_key(|listed| listed.starts_at.0);
        if let Some(first) = maybe_first
          && maybe_kept.is_none()
        {
          let draft = kept_draft(first, answer);
          self.save_calendar_entry(&entry, EditScope::Series, &draft)?;
        }
      },
      MeetingAnswer::Declined if maybe_kept.is_some() => {
        self.delete_calendar_entry(&entry, EditScope::Series)?;
      },
      MeetingAnswer::Declined | MeetingAnswer::NeedsAction => {},
    }
    calendar_store::note_changed(&self.store)?;
    Ok(())
  }

  /// Whether this device can believe the listed meeting is the user's: any meeting of people by
  /// name, and a space-wide one only while its organizer is vouched for by the signed roster and,
  /// where this device is in the space's members group, a member of that group. Its chat is a
  /// meeting chat of its own, never a members group.
  fn is_believable_meeting(&mut self, meeting: &MeetingResponse) -> Result<bool, CoreError> {
    let Some(space) = meeting.maybe_invited_space else {
      return Ok(true);
    };
    let organizer = meeting.organizer_user_id;
    if !self.workspace()?.vouches_for_member(organizer) {
      return Ok(false);
    }
    let maybe_group = self.space_members_group(space)?;
    if maybe_group == Some(meeting.conversation_id) {
      return Ok(false);
    }
    match maybe_group {
      Some(group) if self.has_group(group)? => Ok(
        self
          .group_or_error(group)?
          .members()?
          .iter()
          .any(|member| member.user_id == crate::convert::user(organizer)),
      ),
      // Not in the group yet (it waits for its self-add): the roster's word is all there is.
      _ => Ok(true),
    }
  }
}

/// The listed meetings in the query's range that no entry is linked to, as occurrences of the
/// default calendar (docs/calendar.md §6.1): invitations and the organizer's meetings from before
/// the calendar. Cancelled ones are shown cancelled.
pub fn meeting_occurrences(
  store: &impl LocalStore,
  query: &RangeQuery,
  me: UserId,
) -> Result<Vec<OccurrenceView>, CoreError> {
  let Some(default) = default_calendar(store)? else {
    return Ok(Vec::new());
  };
  let calendar = default.id;
  let settings = calendar_store::settings(&super::stored_account_data(store)?);
  // The same rule as the range view (`calendar_store::shown_calendars`): a named set decides, else
  // the default calendar being hidden hides its meetings too.
  let is_shown = if query.calendars.is_empty() {
    !settings.is_calendar_hidden(calendar)
  } else {
    query.calendars.contains(&calendar)
  };
  if !is_shown {
    return Ok(Vec::new());
  }
  // The colour as the range view resolves it: the user's look first, then the calendar's own.
  let maybe_color = settings
    .calendars
    .get(&calendar)
    .and_then(|look| look.maybe_color.clone())
    .or(default.maybe_color);
  let held: HeldMeetings = records::get_json(store, Table::SyncState, MEETINGS_KEY)?.unwrap_or_default();
  let linked: BTreeSet<MeetingId> = calendar_store::linked_meetings(store)?;
  Ok(
    held
      .meetings
      .iter()
      .filter(|meeting| !linked.contains(&meeting.id))
      .filter(|meeting| meeting.ends_at.0 > query.from_ms && meeting.starts_at.0 < query.to_ms)
      .map(|meeting| invitation_occurrence(meeting, calendar, maybe_color.clone(), me))
      .collect(),
  )
}

/// The space a space-wide meeting's chat invites, as the meetings this device holds name it: its
/// group's add commits are held to the space's rule (docs/calendar.md §6.5). `None` for any other
/// chat, also when no listed meeting names it.
pub(crate) fn space_of_meeting_chat(
  store: &impl LocalStore,
  conversation: ConversationId,
) -> Result<Option<SpaceId>, CoreError> {
  let held: HeldMeetings = records::get_json(store, Table::SyncState, MEETINGS_KEY)?.unwrap_or_default();
  Ok(
    held
      .meetings
      .iter()
      .filter(|meeting| meeting.conversation_id == conversation)
      .find_map(|meeting| meeting.maybe_invited_space),
  )
}

/// The members' join links of the meetings this device holds, for e-mail reminders
/// (docs/calendar.md §8.2).
pub(crate) fn meeting_join_urls(
  store: &impl LocalStore,
) -> Result<std::collections::BTreeMap<teamcraft_proto::MeetingId, String>, CoreError> {
  let held: HeldMeetings = records::get_json(store, Table::SyncState, MEETINGS_KEY)?.unwrap_or_default();
  Ok(
    held
      .meetings
      .into_iter()
      .filter(|meeting| !meeting.join_url.is_empty())
      .map(|meeting| (meeting.id, meeting.join_url))
      .collect(),
  )
}

/// Whether `conversation` is the chat of a space-wide meeting still to come at `now_ms`, as the
/// meetings this device holds say: its leftovers are taken out like a members group's
/// (docs/calendar.md §6.5).
pub(crate) fn is_upcoming_space_meeting_chat(
  store: &impl LocalStore,
  conversation: ConversationId,
  now_ms: i64,
) -> Result<bool, CoreError> {
  let held: HeldMeetings = records::get_json(store, Table::SyncState, MEETINGS_KEY)?.unwrap_or_default();
  Ok(
    held
      .meetings
      .iter()
      .any(|meeting| meeting.conversation_id == conversation && is_upcoming_space_meeting(meeting, now_ms)),
  )
}

/// Whether a listed meeting is space-wide and still to come: scheduled, and a series or not over.
fn is_upcoming_space_meeting(meeting: &MeetingResponse, now_ms: i64) -> bool {
  meeting.maybe_invited_space.is_some()
    && meeting.status == MeetingStatus::Scheduled
    && (meeting.maybe_recurrence.is_some() || meeting.ends_at.0 > now_ms)
}

/// The entry ID of a meeting kept from an invitation: the same on every device of the user, so
/// accepting twice keeps it once.
pub fn meeting_entry_id(meeting: MeetingId) -> CalendarEventId {
  let mut bytes = [0u8; 16];
  bytes[..8].copy_from_slice(&MEETING_ENTRY_PREFIX);
  bytes[8..].copy_from_slice(&meeting.snowflake().get().to_be_bytes());
  CalendarEventId::from_bytes(bytes)
}

/// The user's answer to a listed meeting: their own row, else none yet.
pub fn own_answer(meeting: &MeetingResponse, me: UserId) -> MeetingAnswer {
  let maybe_status = meeting
    .attendees
    .iter()
    .find(|attendee| attendee.maybe_user_id == Some(me))
    .map(|attendee| &attendee.rsvp);
  match maybe_status {
    Some(RsvpStatus::Accepted) => MeetingAnswer::Accepted,
    Some(RsvpStatus::Tentative) => MeetingAnswer::Tentative,
    Some(RsvpStatus::Declined) => MeetingAnswer::Declined,
    _ if meeting.organizer_user_id == me => MeetingAnswer::Accepted,
    _ => MeetingAnswer::NeedsAction,
  }
}

fn invitation_occurrence(
  meeting: &MeetingResponse,
  calendar: CalendarId,
  maybe_color: Option<String>,
  me: UserId,
) -> OccurrenceView {
  let answer = own_answer(meeting, me);
  OccurrenceView {
    entry: EntryRef {
      calendar_id: calendar,
      event_id: meeting_entry_id(meeting.id),
      maybe_recurrence_key: None,
    },
    kind: EntryKindView::Event,
    title: meeting.title.clone(),
    maybe_location: None,
    maybe_color,
    starts_at_ms: meeting.starts_at.0,
    ends_at_ms: meeting.ends_at.0,
    is_all_day: false,
    first_day: String::new(),
    last_day: String::new(),
    is_recurring: meeting.maybe_recurrence.is_some(),
    is_changed_occurrence: meeting.maybe_occurrence_of.is_some(),
    is_cancelled: meeting.status == MeetingStatus::Cancelled,
    is_done: false,
    show_as: match answer {
      MeetingAnswer::Accepted => ShowAsView::Busy,
      MeetingAnswer::Declined => ShowAsView::Free,
      MeetingAnswer::Tentative | MeetingAnswer::NeedsAction => ShowAsView::Tentative,
    },
    has_meeting: true,
    maybe_meeting_id: Some(meeting.id),
    maybe_invitation: Some(InvitationView {
      meeting_id: meeting.id,
      organizer: meeting.organizer_user_id,
      answer,
      maybe_space: meeting.maybe_invited_space,
      is_organizer: meeting.organizer_user_id == me,
    }),
    write_state: WriteState::Synced,
    author: AuthorMark::Verified,
  }
}

/// The entry a meeting is kept as once accepted: its title, time (UTC), rule and description,
/// linked to it.
fn kept_draft(meeting: &MeetingResponse, answer: MeetingAnswer) -> EntryDraft {
  let utc = |millis: i64| {
    jiff::Timestamp::from_millisecond(millis)
      .map(|instant| jiff::tz::TimeZone::UTC.to_datetime(instant))
      .map(|local| local.strftime("%Y-%m-%dT%H:%M:%S").to_string())
      .unwrap_or_default()
  };
  let maybe_rule = meeting.maybe_recurrence.as_ref().and_then(|recurrence| {
    let first = jiff::Timestamp::from_millisecond(meeting.starts_at.0).ok()?;
    RecurrenceRule::from_meeting(recurrence, jiff::tz::TimeZone::UTC.to_datetime(first))
      .map(|rule| rule.to_ical())
  });
  EntryDraft {
    kind: EntryKindView::Event,
    title: meeting.title.clone(),
    maybe_location: None,
    maybe_description: meeting.maybe_description.clone(),
    maybe_color: None,
    maybe_timing: Some(DraftTiming::Timed {
      start: utc(meeting.starts_at.0),
      end: utc(meeting.ends_at.0),
      maybe_zone: Some("UTC".to_owned()),
    }),
    maybe_due: None,
    priority: 0,
    is_done: false,
    assignees: Vec::new(),
    show_as: if answer == MeetingAnswer::Tentative {
      ShowAsView::Tentative
    } else {
      ShowAsView::Busy
    },
    // The meeting's own server push reminds (docs/calendar.md §8).
    reminders: Vec::new(),
    maybe_rule,
    maybe_meeting: Some(meeting.id),
  }
}

fn set_own_answer(meeting: &mut MeetingResponse, me: UserId, status: &RsvpStatus) {
  match meeting
    .attendees
    .iter_mut()
    .find(|attendee| attendee.maybe_user_id == Some(me))
  {
    Some(attendee) => attendee.rsvp = status.clone(),
    None => meeting.attendees.push(teamcraft_proto::MeetingAttendeeResponse {
      maybe_user_id: Some(me),
      maybe_email: None,
      maybe_name: None,
      rsvp: status.clone(),
      is_sent_by_organizer: false,
    }),
  }
}

/// The default calendar's ID and its own colour.
struct DefaultCalendar {
  id: CalendarId,
  maybe_color: Option<String>,
}

fn default_calendar(store: &impl LocalStore) -> Result<Option<DefaultCalendar>, CoreError> {
  Ok(
    calendar_store::calendars(store)?
      .into_iter()
      .find(|calendar| calendar.server.kind == CalendarKind::Personal && calendar.server.is_default)
      .map(|calendar| DefaultCalendar {
        id: calendar.server.id,
        maybe_color: calendar.color(),
      }),
  )
}
