//! Meetings: scheduling, changing and cancelling them, the meeting chat, invitees and their
//! answers (PLAN.md §9, ARCHITECTURE.md §6.4).
//!
//! The title, time and invitee list are server-visible by design: they are in the invitation
//! e-mails anyway, and the apps show them in the calendars (docs/calendar.md §6.1). The meeting chat and the media are end-to-end encrypted.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rand_core::OsRng;
use teamcraft_client_api::calendar::invitation::{
  InvitationAttendee, InvitationPerson, InvitationTexts, MeetingInvitation,
};
use teamcraft_client_api::calendar::rrule::RecurrenceRule;
use teamcraft_crypto::identity::IdentityPublicKey;
use teamcraft_crypto::meeting_link::MeetingLinkToken;
use teamcraft_db::{
  AttendeeDiff, AttendeeKey, InvitedSpace, MeetingChanges, MovedOccurrence, NewAttendee, NewConversation,
  NewMeeting, StoredAttendee, StoredMeeting,
};
use teamcraft_proto::{
  CancelMeetingQuery, CancelScope, ConversationId, ConversationKind, ConversationVisibility,
  CreateInstantMeetingRequest, CreateMeetingRequest, GatewayEvent, HistoryPolicy, Id as _, ListMeetingsQuery,
  ListMeetingsResponse, MarkInvitationsSentRequest, MeetingAttendeeResponse, MeetingId,
  MeetingInvitationResponse, MeetingInvitee, MeetingKind, MeetingRecurrence, MeetingReplyResponse,
  MeetingResponse, MeetingStatus, MoveOccurrenceRequest, RecurrenceFrequency, RestoreMeetingRequest,
  RsvpStatus, SetRsvpRequest, SpaceAnswerCounts, SpaceId, SpaceRole, UnixMillis, UpdateMeetingRequest,
  UserId,
};
use time::{Duration, OffsetDateTime};
use tracing::warn;

use super::access::is_guest;
use super::convert::{offset_date_time, presented_name, unix_millis};
use super::meeting_occurrences::{
  Occurrence, holiday_starts, is_occurrence_start, occurrences_in, weekday_index,
};
use super::{validate_name, validate_text};
use crate::auth::{AuthError, AuthenticatedUser};
use crate::brand::Brand;
use crate::config::MailTexts;
use crate::error::ApiError;
use crate::holidays::{self, HolidaySource};
use crate::meetings::MeetingService;
use crate::meetings::ical::{self, Method};
use crate::meetings::mailer::OutgoingMail;
use crate::state::AppState;
use crate::time_zone;

const MAX_TITLE_CHARS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 5_000;
const MAX_EMAIL_CHARS: usize = 254;
/// The reminder an invitation asks the invitee's calendar for (`VALARM`), in minutes.
const INVITATION_REMINDER_MINUTES: i64 = 15;
/// Most addresses one "sent from my own mail" report names.
const MAX_SENT_INVITATIONS: usize = 100;
const MAX_RECURRENCE_INTERVAL: u32 = 100;
const MAX_RECURRENCE_COUNT: u32 = 1_000;
/// Occurrences of one series that can be cancelled one by one; the series' rule ends it beyond that.
const MAX_CANCELLED_OCCURRENCES: usize = 1_000;
const DEFAULT_LIST_LIMIT: i64 = 100;
const MAX_LIST_LIMIT: i64 = 500;
/// How far ahead a list without an end shows the occurrences of repeating meetings.
const SERIES_LIST_HORIZON: Duration = Duration::days(90);
/// How far ahead the iCalendar object of the invitation mails of a series that skips public
/// holidays has them as `EXDATE` (docs/meetings.md, "Holidays").
const CALENDAR_HOLIDAY_HORIZON: Duration = Duration::days(2 * 365);
/// "Meet now" meetings stay open this long.
const INSTANT_MEETING_DURATION: Duration = Duration::hours(8);
const DEFAULT_INSTANT_TITLE: &str = "Instant meeting";

/// Schedules a meeting: creates the meeting chat and tells the invited users.
pub async fn create_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: CreateMeetingRequest,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  require_member_account(caller)?;
  let title = validate_name(&request.title, "title", MAX_TITLE_CHARS)?;
  let maybe_description = validated_description(request.maybe_description.as_deref())?;
  let (starts_at, ends_at) = validated_times(request.starts_at, request.ends_at)?;
  let maybe_rule = request
    .maybe_recurrence
    .as_ref()
    .map(|recurrence| recurrence_rule(recurrence, starts_at))
    .transpose()?;
  let invitees = resolve_invitees(state, caller.user.id, &request.invitees).await?;
  let maybe_space = own_space(state, caller, request.maybe_space).await?;
  if let Some(space) = invitees.maybe_space {
    let is_retry = match &request.maybe_idempotency_key {
      Some(key) => state
        .database
        .meeting_of_create_key(caller.user.id, key)
        .await?
        .is_some(),
      None => false,
    };
    if !is_retry {
      let candidate = candidate_meeting(caller.user.id, starts_at, ends_at, maybe_rule.as_deref(), space);
      refuse_space_overlap(state, &candidate, None).await?;
    }
  }
  let maybe_invited_space = match invitees.maybe_space {
    Some(space) => Some(InvitedSpace {
      space,
      // Checks the organizer is a member of the space who isn't a guest (docs/calendar.md §6.2).
      members_group: super::calendars::ensure_space_members_group(state, caller, space)
        .await?
        .conversation_id,
    }),
    None => None,
  };
  let attendees = invitees.attendees;

  let id: MeetingId = state.next_id()?;
  let uid = service.uid(id);
  let new = NewMeeting {
    id,
    uid: &uid,
    organizer: caller.user.id,
    conversation: NewConversation {
      id: state.next_id()?,
      maybe_space: None,
      kind: ConversationKind::Meeting,
      maybe_name: Some(&title),
      maybe_topic: None,
      maybe_description: None,
      visibility: ConversationVisibility::Private,
      history_policy: HistoryPolicy::Full,
      maybe_category: None,
      maybe_participants_key: None,
      is_integration: false,
    },
    maybe_space,
    maybe_invited_space,
    title: &title,
    maybe_description: maybe_description.as_deref(),
    starts_at,
    ends_at,
    maybe_recurrence_rule: maybe_rule.as_deref(),
    skips_holidays: request
      .maybe_recurrence
      .as_ref()
      .is_some_and(|recurrence| recurrence.skips_holidays),
    kind: MeetingKind::Scheduled.as_str(),
    has_lobby: request.has_lobby,
    attendees: &attendees,
    maybe_idempotency_key: request.maybe_idempotency_key,
  };
  let created = state.database.create_meeting(&new).await?;
  if !created.is_new {
    // A retry of an earlier request: return that meeting; calendar entry and invitations were
    // handled by the first request.
    let meeting = load_meeting(state, created.id).await?;
    return respond(state, service, &meeting, Vec::new()).await;
  }

  let meeting = load_meeting(state, id).await?;
  announce(state, &meeting).await?;
  let attendees = mail_recipients(state, &meeting).await?;
  let undelivered =
    send_invitations(state, service, &meeting, MailKind::Invitation, &attendees, None).await?;
  respond(state, service, &meeting, undelivered).await
}

/// "Meet now": a meeting that starts immediately and is shared by link; no calendar entry, no e-mail.
/// Users it invites (the people of a call moving into it) become members of its chat.
pub async fn create_instant_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: CreateInstantMeetingRequest,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  require_member_account(caller)?;
  let title = match request.maybe_title.as_deref() {
    Some(title) => validate_name(title, "title", MAX_TITLE_CHARS)?,
    None => DEFAULT_INSTANT_TITLE.to_owned(),
  };
  let invitees: Vec<MeetingInvitee> = request
    .invitees
    .iter()
    .map(|user_id| MeetingInvitee::User { user_id: *user_id })
    .collect();
  let attendees = resolve_invitees(state, caller.user.id, &invitees)
    .await?
    .attendees;
  let maybe_space = own_space(state, caller, request.maybe_space).await?;
  let now = OffsetDateTime::now_utc();
  let id: MeetingId = state.next_id()?;
  let uid = service.uid(id);
  let created = state
    .database
    .create_meeting(&NewMeeting {
      id,
      uid: &uid,
      organizer: caller.user.id,
      conversation: NewConversation {
        id: state.next_id()?,
        maybe_space: None,
        kind: ConversationKind::Meeting,
        maybe_name: Some(&title),
        maybe_topic: None,
        maybe_description: None,
        visibility: ConversationVisibility::Private,
        history_policy: HistoryPolicy::Full,
        maybe_category: None,
        maybe_participants_key: None,
        is_integration: false,
      },
      maybe_space,
      maybe_invited_space: None,
      title: &title,
      maybe_description: None,
      starts_at: now,
      ends_at: now + INSTANT_MEETING_DURATION,
      maybe_recurrence_rule: None,
      skips_holidays: false,
      kind: MeetingKind::Instant.as_str(),
      has_lobby: true,
      attendees: &attendees,
      maybe_idempotency_key: request.maybe_idempotency_key,
    })
    .await?;
  let meeting = load_meeting(state, created.id).await?;
  if created.is_new && !attendees.is_empty() {
    // The people of a call that moves into the meeting see it at once.
    announce(state, &meeting).await?;
  }
  respond(state, service, &meeting, Vec::new()).await
}

/// The space a new meeting belongs to: the asked one if the caller is a member of it. Anything else
/// lists the meeting outside spaces rather than refusing it: somebody who is in a space's moved
/// channel but not in the space can still schedule from there, and a stranger's guess at an ID learns
/// nothing and links nothing.
async fn own_space(
  state: &AppState,
  caller: &AuthenticatedUser,
  maybe_space: Option<SpaceId>,
) -> Result<Option<SpaceId>, ApiError> {
  let Some(space) = maybe_space else {
    return Ok(None);
  };
  let maybe_role = state.database.space_role(space, caller.user.id).await?;
  Ok(maybe_role.map(|_| space))
}

/// One meeting, for the organizer, invited users and everybody in the meeting chat.
pub async fn get_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  let meeting = visible_meeting(state, caller, id).await?;
  let mut response = respond(state, service, &meeting, Vec::new()).await?;
  // A guest sees who is in the meeting, not the addresses the invitations went to.
  if is_guest(caller) {
    for attendee in &mut response.attendees {
      attendee.maybe_email = None;
    }
  }
  Ok(response)
}

/// The caller's meetings in a time range, soonest first.
pub async fn list_meetings(
  state: &AppState,
  caller: &AuthenticatedUser,
  query: ListMeetingsQuery,
) -> Result<ListMeetingsResponse, ApiError> {
  let service = service_of(state)?;
  let from = match query.maybe_from {
    Some(millis) => time_from_millis(millis)?,
    None => OffsetDateTime::now_utc(),
  };
  let maybe_to = query.maybe_to.map(time_from_millis).transpose()?;
  let limit = query
    .maybe_limit
    .map_or(DEFAULT_LIST_LIMIT, i64::from)
    .clamp(1, MAX_LIST_LIMIT);
  let stored = state
    .database
    .list_meetings_of_user(caller.user.id, from, maybe_to, limit)
    .await?;
  let series: Vec<MeetingId> = stored
    .iter()
    .filter(|meeting| meeting.maybe_recurrence_rule.is_some())
    .map(|meeting| meeting.id)
    .collect();
  let cancelled = state.database.cancelled_occurrences(&series).await?;
  let kept = state.database.kept_holidays(&series).await?;
  let moved = state.database.moved_occurrences(&series).await?;
  // One query for the holiday regions of all organizers of listed series, one source each (#1441).
  let organizers: Vec<UserId> = stored
    .iter()
    .filter(|meeting| meeting.maybe_recurrence_rule.is_some() && meeting.skips_holidays)
    .map(|meeting| meeting.organizer)
    .collect::<HashSet<_>>()
    .into_iter()
    .collect();
  let regions = state.database.holiday_regions(&organizers).await?;
  let mut sources: HashMap<UserId, Option<Box<dyn HolidaySource>>> = HashMap::new();
  let (from_ms, horizon_ms) = (
    unix_millis(from).0,
    unix_millis(maybe_to.unwrap_or(from + SERIES_LIST_HORIZON)).0,
  );
  let mut meetings = Vec::with_capacity(stored.len());
  let mut zones: HashMap<UserId, TimeZone> = HashMap::new();
  // One query for the links of all listed meetings, one brand and key per organizer (#987 review).
  let mut links = LinkCache::for_meetings(state, &stored).await?;
  let hosted = super::meeting_guests::hosted_lobbies(state, caller, &stored).await?;
  for meeting in &stored {
    let join_url = links.link(state, service, meeting).await?;
    let mut response = respond_with_link(state, meeting, Vec::new(), join_url).await?;
    response.can_host_lobby = hosted.contains(&meeting.id);
    let Some(recurrence) = response.maybe_recurrence.clone() else {
      meetings.push(response);
      continue;
    };
    // A series is stored once; the list shows each occurrence in the range.
    let zone = match zones.get(&meeting.organizer) {
      Some(zone) => zone.clone(),
      None => {
        let zone = organizer_zone(state, meeting.organizer).await?;
        zones.insert(meeting.organizer, zone.clone());
        zone
      },
    };
    let zone = &zone;
    let (first, last) = (unix_millis(meeting.starts_at).0, unix_millis(meeting.ends_at).0);
    if response.status == MeetingStatus::Cancelled {
      // A cancelled series is listed once, marked, at the occurrence that was next when it was
      // cancelled; after that it is gone (issue #1006: not a dead entry every day).
      let Some(cancelled_at) = meeting.maybe_cancelled_at else {
        continue;
      };
      let maybe_next = occurrences_in(
        first,
        last - first,
        &recurrence,
        zone,
        unix_millis(cancelled_at).0,
        horizon_ms,
      )
      .into_iter()
      .next()
      .filter(|occurrence| occurrence.ends_at_ms > from_ms);
      if let Some(occurrence) = maybe_next {
        meetings.push(at_occurrence(
          &response,
          occurrence.starts_at_ms,
          occurrence.ends_at_ms,
        ));
      }
      continue;
    }
    let skipped: HashSet<i64> = cancelled
      .get(&meeting.id)
      .map(|starts| starts.iter().map(|start| unix_millis(*start).0).collect())
      .unwrap_or_default();
    let occurrences = occurrences_in(first, last - first, &recurrence, zone, from_ms, horizon_ms);
    let maybe_holidays = sources
      .entry(meeting.organizer)
      .or_insert_with(|| holidays::source_of(state, regions.get(&meeting.organizer).map(String::as_str)));
    let on_holidays = holiday_skips(
      meeting,
      &occurrences,
      zone,
      maybe_holidays.as_deref(),
      kept.get(&meeting.id).map_or(&[][..], Vec::as_slice),
    );
    let moves: HashMap<i64, &MovedOccurrence> = moved
      .get(&meeting.id)
      .map(|list| {
        list
          .iter()
          .map(|entry| (unix_millis(entry.original_start).0, entry))
          .collect()
      })
      .unwrap_or_default();
    for occurrence in occurrences {
      let mut listed = match moves.get(&occurrence.starts_at_ms) {
        Some(entry) => MeetingResponse {
          maybe_occurrence_of: Some(UnixMillis(occurrence.starts_at_ms)),
          ..at_occurrence(
            &response,
            unix_millis(entry.starts_at).0,
            unix_millis(entry.ends_at).0,
          )
        },
        None => at_occurrence(&response, occurrence.starts_at_ms, occurrence.ends_at_ms),
      };
      let is_cancelled = skipped.contains(&occurrence.starts_at_ms);
      if is_cancelled || on_holidays.contains(&occurrence.starts_at_ms) {
        listed.status = MeetingStatus::Cancelled;
        listed.is_occurrence_cancelled = true;
        // A cancellation says more than the holiday: restoring takes it back first.
        listed.is_occurrence_holiday = !is_cancelled;
        listed.can_host_lobby = false;
      }
      meetings.push(listed);
    }
  }
  meetings.sort_by_key(|meeting| (meeting.starts_at.0, meeting.id));
  meetings.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
  Ok(ListMeetingsResponse {
    meetings,
    maybe_server_now: Some(unix_millis(OffsetDateTime::now_utc())),
  })
}

/// Changes a meeting (organizer only): the invited users hear about it.
pub async fn update_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
  request: UpdateMeetingRequest,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  let before = organizer_meeting(state, caller, id).await?;
  let title = request
    .maybe_title
    .as_deref()
    .map(|title| validate_name(title, "title", MAX_TITLE_CHARS))
    .transpose()?;
  let maybe_description = request
    .maybe_description
    .as_deref()
    .map(|text| validate_text(text, "description", MAX_DESCRIPTION_CHARS).map(|()| text))
    .transpose()?;
  let (starts_at, ends_at) = validated_times(
    request
      .maybe_starts_at
      .unwrap_or_else(|| unix_millis(before.starts_at)),
    request
      .maybe_ends_at
      .unwrap_or_else(|| unix_millis(before.ends_at)),
  )?;
  let maybe_rule = match &request.maybe_recurrence {
    Some(_) if before.kind != MeetingKind::Scheduled.as_str() => {
      return Err(ApiError::InvalidRequest("only scheduled meetings repeat".into()));
    },
    Some(recurrence) => Some(recurrence_rule(recurrence, starts_at)?),
    None => None,
  };
  let wanted = match &request.maybe_invitees {
    Some(invitees) => {
      let resolved = resolve_invitees(state, caller.user.id, invitees).await?;
      // The chat of a space-wide meeting is the space's members group: the space can't change.
      if resolved.maybe_space != before.maybe_invited_space {
        return Err(ApiError::InvalidRequest(
          "the invited space is set when the meeting is scheduled".into(),
        ));
      }
      Some(resolved.attendees)
    },
    None => None,
  };

  if let Some(space) = before.maybe_invited_space {
    let is_moved =
      request.maybe_starts_at.is_some() || request.maybe_ends_at.is_some() || maybe_rule.is_some();
    if is_moved {
      let candidate = StoredMeeting {
        starts_at,
        ends_at,
        maybe_recurrence_rule: maybe_rule
          .clone()
          .or_else(|| before.maybe_recurrence_rule.clone()),
        ..candidate_meeting(before.organizer, starts_at, ends_at, None, space)
      };
      refuse_space_overlap(state, &candidate, Some(before.id)).await?;
    }
  }
  let users_before = state.database.meeting_user_ids(&before).await?;
  let Some(updated) = state
    .database
    .update_meeting(
      id,
      &MeetingChanges {
        maybe_title: title.as_deref(),
        maybe_description,
        maybe_starts_at: request.maybe_starts_at.map(|_| starts_at),
        maybe_ends_at: request.maybe_ends_at.map(|_| ends_at),
        maybe_has_lobby: request.maybe_has_lobby,
        maybe_recurrence_rule: maybe_rule.as_deref(),
        maybe_skips_holidays: request
          .maybe_recurrence
          .as_ref()
          .map(|recurrence| recurrence.skips_holidays),
      },
    )
    .await?
  else {
    return Err(ApiError::meeting_not_found());
  };
  let diff = match &wanted {
    Some(wanted) => state.database.replace_attendees(&updated, wanted).await?,
    None => AttendeeDiff::default(),
  };
  super::meeting_guests::end_removed_guests(state, caller.user.id, &updated, &diff.revoked_guests).await?;

  let mut audience = users_before;
  audience.extend(state.database.meeting_user_ids(&updated).await?);
  audience.sort_unstable();
  audience.dedup();
  state
    .hub
    .publish(audience, &GatewayEvent::MeetingUpdate { meeting_id: id });

  let mut undelivered = send_invitations(
    state,
    service,
    &updated,
    MailKind::Cancellation,
    &diff.removed,
    None,
  )
  .await?;
  let current = mail_recipients(state, &updated).await?;
  let (added, kept): (Vec<_>, Vec<_>) = current
    .into_iter()
    .partition(|attendee| diff.added.iter().any(|new| new.id == attendee.id));
  undelivered.extend(send_invitations(state, service, &updated, MailKind::Invitation, &added, None).await?);
  undelivered.extend(send_invitations(state, service, &updated, MailKind::Update, &kept, None).await?);
  respond(state, service, &updated, undelivered).await
}

/// Cancels a meeting, one occurrence of a repeating one, or an occurrence and all after it
/// (organizer only). The meeting chat stays readable.
pub async fn cancel_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
  query: CancelMeetingQuery,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  let meeting = organizer_meeting(state, caller, id).await?;
  let scope = query.maybe_scope.unwrap_or(CancelScope::Series);
  if let CancelScope::Unknown(scope) = &scope {
    return Err(ApiError::InvalidRequest(format!(
      "unknown cancel scope {scope:?}"
    )));
  }
  // A meeting that doesn't repeat has one occurrence: itself.
  let Some(recurrence) = series_rule(&meeting).filter(|_| scope != CancelScope::Series) else {
    return cancel_series(state, service, meeting).await;
  };
  let at = query
    .maybe_occurrence
    .ok_or_else(|| ApiError::InvalidRequest("the occurrence to cancel is missing".into()))?;
  let zone = &organizer_zone(state, meeting.organizer).await?;
  if !is_occurrence_start(unix_millis(meeting.starts_at).0, &recurrence, zone, at.0) {
    return Err(ApiError::InvalidRequest(
      "not an occurrence of the meeting".into(),
    ));
  }
  match scope {
    CancelScope::Following if at == unix_millis(meeting.starts_at) => {
      cancel_series(state, service, meeting).await
    },
    CancelScope::Following => end_series_before(state, service, &meeting, recurrence, at).await,
    _ => cancel_occurrence(state, service, &meeting, at).await,
  }
}

/// Cancels the whole meeting: the chat is archived but stays readable.
async fn cancel_series(
  state: &AppState,
  service: &MeetingService,
  meeting: StoredMeeting,
) -> Result<MeetingResponse, ApiError> {
  let id = meeting.id;
  if !state.database.cancel_meeting(&meeting).await? {
    return Err(ApiError::Conflict("the meeting is not scheduled".into()));
  }
  let cancelled = load_meeting(state, id).await?;
  announce(state, &cancelled).await?;
  let attendees = mail_recipients(state, &cancelled).await?;
  let undelivered = send_invitations(
    state,
    service,
    &cancelled,
    MailKind::Cancellation,
    &attendees,
    None,
  )
  .await?;
  respond(state, service, &cancelled, undelivered).await
}

/// Cancels the whole meeting of an organizer who left (docs/calendar.md §9.3), like the organizer's
/// own cancellation; `calendar_admin` checked who asks.
pub(super) async fn cancel_for_leaver(state: &AppState, id: MeetingId) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  let meeting = load_meeting(state, id).await?;
  if meeting.status != MeetingStatus::Scheduled.as_str() {
    return Err(ApiError::Conflict("the meeting is not scheduled".into()));
  }
  cancel_series(state, service, meeting).await
}

/// Cancels one occurrence of a series: the invitees get a cancellation of that occurrence only
/// (the series' `EXDATE` in later mails).
async fn cancel_occurrence(
  state: &AppState,
  service: &MeetingService,
  meeting: &StoredMeeting,
  at: UnixMillis,
) -> Result<MeetingResponse, ApiError> {
  let starts_at = time_from_millis(at)?;
  if is_skipped_holiday(state, meeting, at).await? {
    return Err(ApiError::Conflict(
      "the occurrence is left out as a public holiday already".into(),
    ));
  }
  let already = state.database.cancelled_occurrences(&[meeting.id]).await?;
  if already.get(&meeting.id).map_or(0, Vec::len) >= MAX_CANCELLED_OCCURRENCES {
    return Err(ApiError::InvalidRequest(format!(
      "at most {MAX_CANCELLED_OCCURRENCES} occurrences can be cancelled one by one"
    )));
  }
  if !state.database.cancel_occurrence(meeting.id, starts_at).await? {
    return Err(ApiError::Conflict("the occurrence is cancelled already".into()));
  }
  let updated = load_meeting(state, meeting.id).await?;
  announce(state, &updated).await?;
  let attendees = mail_recipients(state, &updated).await?;
  let undelivered = send_invitations(
    state,
    service,
    &updated,
    MailKind::Cancellation,
    &attendees,
    Some(OccurrenceMail::in_series(&updated, starts_at)),
  )
  .await?;
  let response = respond(state, service, &updated, undelivered).await?;
  let mut cancelled = at_occurrence(
    &response,
    at.0,
    at.0 + (response.ends_at.0 - response.starts_at.0),
  );
  cancelled.status = MeetingStatus::Cancelled;
  cancelled.is_occurrence_cancelled = true;
  Ok(cancelled)
}

/// Cancels an occurrence and every one after it: the series now ends before it (`UNTIL`), and the
/// invitees get the changed series.
async fn end_series_before(
  state: &AppState,
  service: &MeetingService,
  meeting: &StoredMeeting,
  mut recurrence: MeetingRecurrence,
  at: UnixMillis,
) -> Result<MeetingResponse, ApiError> {
  recurrence.maybe_count = None;
  // `UNTIL` has whole seconds and includes an occurrence starting then.
  recurrence.maybe_until = Some(UnixMillis(at.0 - 1_000));
  let rule = recurrence_rule(&recurrence, meeting.starts_at)?;
  let Some(updated) = state
    .database
    .update_meeting(
      meeting.id,
      &MeetingChanges {
        maybe_recurrence_rule: Some(&rule),
        ..MeetingChanges::default()
      },
    )
    .await?
  else {
    return Err(ApiError::meeting_not_found());
  };
  announce(state, &updated).await?;
  let attendees = mail_recipients(state, &updated).await?;
  let undelivered = send_invitations(state, service, &updated, MailKind::Update, &attendees, None).await?;
  respond(state, service, &updated, undelivered).await
}

/// Takes back a cancellation (organizer only): of one occurrence, or of the whole meeting while it
/// is not over. The invitees get the meeting again.
pub async fn restore_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
  request: RestoreMeetingRequest,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  let meeting = owned_meeting(state, caller, id).await?;
  match request.maybe_occurrence {
    Some(at) => {
      if meeting.status != MeetingStatus::Scheduled.as_str() {
        return Err(ApiError::Conflict("the meeting is not scheduled".into()));
      }
      let starts_at = time_from_millis(at)?;
      // A moved occurrence goes back to its time in the series.
      let was_moved = state.database.unmove_occurrence(id, starts_at).await?;
      let was_cancelled = state.database.restore_occurrence(id, starts_at).await?;
      // On a public holiday the series skips, restoring keeps the meeting on that day.
      let was_holiday = is_skipped_holiday(state, &meeting, at).await?;
      if was_holiday {
        let kept = state.database.kept_holidays(&[id]).await?;
        if kept.get(&id).map_or(0, Vec::len) >= MAX_CANCELLED_OCCURRENCES {
          return Err(ApiError::InvalidRequest(format!(
            "at most {MAX_CANCELLED_OCCURRENCES} holidays can be kept one by one"
          )));
        }
        state.database.keep_holiday(id, starts_at).await?;
      }
      if !was_cancelled && !was_holiday && !was_moved {
        return Err(ApiError::Conflict(
          "the occurrence is not cancelled or moved".into(),
        ));
      }
    },
    None => {
      let is_over = meeting.maybe_recurrence_rule.is_none() && meeting.ends_at <= OffsetDateTime::now_utc();
      if is_over {
        return Err(ApiError::Conflict("the meeting is over".into()));
      }
      if !state.database.restore_meeting(&meeting).await? {
        return Err(ApiError::Conflict("the meeting is not cancelled".into()));
      }
    },
  }
  let restored = load_meeting(state, id).await?;
  announce(state, &restored).await?;
  let attendees = mail_recipients(state, &restored).await?;
  let undelivered = send_invitations(state, service, &restored, MailKind::Update, &attendees, None).await?;
  let response = respond(state, service, &restored, undelivered).await?;
  Ok(match request.maybe_occurrence {
    Some(at) => at_occurrence(
      &response,
      at.0,
      at.0 + (response.ends_at.0 - response.starts_at.0),
    ),
    None => response,
  })
}

/// Moves one occurrence of a series to another time (organizer only): an occurrence override of
/// the meeting record (docs/calendar.md §6.1). The invitees get an update of that occurrence.
pub async fn move_occurrence(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
  occurrence: UnixMillis,
  request: MoveOccurrenceRequest,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  let meeting = organizer_meeting(state, caller, id).await?;
  let Some(recurrence) = series_rule(&meeting) else {
    return Err(ApiError::InvalidRequest(
      "only an occurrence of a series moves alone".into(),
    ));
  };
  let zone = &organizer_zone(state, meeting.organizer).await?;
  if !is_occurrence_start(unix_millis(meeting.starts_at).0, &recurrence, zone, occurrence.0) {
    return Err(ApiError::InvalidRequest(
      "not an occurrence of the meeting".into(),
    ));
  }
  let (starts_at, ends_at) = validated_times(request.starts_at, request.ends_at)?;
  if let Some(space) = meeting.maybe_invited_space {
    let candidate = candidate_meeting(meeting.organizer, starts_at, ends_at, None, space);
    refuse_space_overlap(state, &candidate, Some(id)).await?;
  }
  let moved = state.database.moved_occurrences(&[id]).await?;
  let original_start = time_from_millis(occurrence)?;
  let is_moved_already = moved
    .get(&id)
    .is_some_and(|list| list.iter().any(|entry| entry.original_start == original_start));
  if !is_moved_already && moved.get(&id).map_or(0, Vec::len) >= MAX_CANCELLED_OCCURRENCES {
    return Err(ApiError::InvalidRequest(format!(
      "at most {MAX_CANCELLED_OCCURRENCES} occurrences can be moved one by one"
    )));
  }
  let entry = MovedOccurrence {
    original_start,
    starts_at,
    ends_at,
  };
  if !state.database.move_occurrence(id, &entry).await? {
    return Err(ApiError::meeting_not_found());
  }
  let updated = load_meeting(state, id).await?;
  announce(state, &updated).await?;
  let attendees = mail_recipients(state, &updated).await?;
  let mail = OccurrenceMail {
    recurrence_id: original_start,
    starts_at,
    ends_at,
  };
  let undelivered =
    send_invitations(state, service, &updated, MailKind::Update, &attendees, Some(mail)).await?;
  let response = respond(state, service, &updated, undelivered).await?;
  let mut listed = at_occurrence(&response, unix_millis(starts_at).0, unix_millis(ends_at).0);
  listed.maybe_occurrence_of = Some(occurrence);
  Ok(listed)
}

/// Makes the meeting's link anew (hosts: the organizer, chat admins and co-hosts, #1720), in one
/// transaction: a new token, so the old link names nothing any more; the shared guest link and
/// every unredeemed personal link of the meeting are revoked; guests still waiting lose the "came
/// with the link" mark and wait for a click. Guests already let in stay. The invitees get an
/// update with the new link.
pub async fn renew_link(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  let meeting = super::meeting_guests::host_meeting(state, caller, id).await?;
  let token = MeetingLinkToken::generate(&mut OsRng);
  state.database.renew_meeting_link(id, token.as_str()).await?;
  announce(state, &meeting).await?;
  let attendees = mail_recipients(state, &meeting).await?;
  let undelivered = if meeting.kind == MeetingKind::Scheduled.as_str() {
    send_invitations(state, service, &meeting, MailKind::Update, &attendees, None).await?
  } else {
    Vec::new()
  };
  respond(state, service, &meeting, undelivered).await
}

/// What the organizer's app needs besides the meeting to write the invitation they send from their
/// own mail program (organizer only, also of a cancelled meeting: its cancellation is sent the
/// same way). docs/meetings.md, "Invitations from your own mail".
pub async fn invitation(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
) -> Result<MeetingInvitationResponse, ApiError> {
  let service = service_of(state)?;
  let meeting = owned_meeting(state, caller, id).await?;
  let brand = organizer_brand(state, &meeting).await?;
  // The app writes its own, verified link; the parts don't need the server's.
  let parts = invitation_parts(state, service, &brand, &meeting, String::new()).await?;
  Ok(MeetingInvitationResponse {
    uid: meeting.uid.clone(),
    sequence: i64::from(meeting.sequence),
    organizer_email: parts.organizer.email,
    maybe_organizer_name: parts.organizer.maybe_name,
    time_zone: parts.zone_name,
    maybe_recurrence_rule: parts.maybe_rule,
    excluded_starts: parts
      .excluded_starts
      .iter()
      .map(|start| UnixMillis(start.as_millisecond()))
      .collect(),
    brand_name: parts.brand_name,
    maybe_help_url: parts.maybe_help_url,
    maybe_link_color: parts.maybe_link_color,
  })
}

/// The organizer sends these e-mail invitees' invitations from their own mail program from now on
/// (organizer only): the server mails them nothing more. Every address must name an e-mail
/// invitee of the meeting.
pub async fn mark_invitations_sent(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
  request: MarkInvitationsSentRequest,
) -> Result<MeetingResponse, ApiError> {
  let service = service_of(state)?;
  let meeting = owned_meeting(state, caller, id).await?;
  if request.emails.is_empty() || request.emails.len() > MAX_SENT_INVITATIONS {
    return Err(ApiError::InvalidRequest(format!(
      "name 1 to {MAX_SENT_INVITATIONS} addresses"
    )));
  }
  let mut emails: Vec<String> = request
    .emails
    .iter()
    .map(|email| validated_email(email))
    .collect::<Result<_, _>>()?;
  emails.sort_unstable();
  emails.dedup();
  let unknown = state.database.mark_sent_by_organizer(id, &emails).await?;
  if !unknown.is_empty() {
    return Err(ApiError::InvalidRequest(format!(
      "{} invitees are not invited by e-mail address",
      unknown.len()
    )));
  }
  announce(state, &meeting).await?;
  respond(state, service, &meeting, Vec::new()).await
}

/// Takes a cancelled meeting off everybody's lists (organizer only); its chat stays.
pub async fn hide_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
) -> Result<(), ApiError> {
  service_of(state)?;
  let meeting = owned_meeting(state, caller, id).await?;
  if !state.database.hide_meeting(id).await? {
    return Err(ApiError::Conflict(
      "only a cancelled meeting can be removed".into(),
    ));
  }
  announce(state, &meeting).await
}

/// The starts of the meeting's occurrences from `from_ms` up to `to_ms` that aren't cancelled or
/// left out as public holidays, soonest first.
pub(super) async fn occurrence_starts(
  state: &AppState,
  meeting: &StoredMeeting,
  from_ms: i64,
  to_ms: i64,
) -> Result<Vec<i64>, ApiError> {
  let (first, last) = (unix_millis(meeting.starts_at).0, unix_millis(meeting.ends_at).0);
  let Some(recurrence) = series_rule(meeting) else {
    return Ok(if (from_ms..to_ms).contains(&first) {
      vec![first]
    } else {
      Vec::new()
    });
  };
  let zone = &organizer_zone(state, meeting.organizer).await?;
  let cancelled: HashSet<i64> = state
    .database
    .cancelled_occurrences(&[meeting.id])
    .await?
    .remove(&meeting.id)
    .unwrap_or_default()
    .iter()
    .map(|start| unix_millis(*start).0)
    .collect();
  let occurrences = occurrences_in(first, last - first, &recurrence, zone, from_ms, to_ms);
  let on_holidays = series_holiday_skips(state, meeting, &occurrences, zone).await?;
  // A moved occurrence is due at its new time, wherever its start in the series was.
  let moved: HashMap<i64, i64> = state
    .database
    .moved_occurrences(&[meeting.id])
    .await?
    .remove(&meeting.id)
    .unwrap_or_default()
    .iter()
    .map(|entry| {
      (
        unix_millis(entry.original_start).0,
        unix_millis(entry.starts_at).0,
      )
    })
    .collect();
  let mut starts: Vec<i64> = occurrences
    .iter()
    .map(|occurrence| occurrence.starts_at_ms)
    .filter(|start| !cancelled.contains(start) && !on_holidays.contains(start))
    .map(|start| moved.get(&start).copied().unwrap_or(start))
    .chain(
      moved
        .iter()
        .filter(|(original, _)| !(from_ms..to_ms).contains(*original) && !cancelled.contains(*original))
        .map(|(_, start)| *start),
    )
    .filter(|start| (from_ms..to_ms).contains(start))
    .collect();
  starts.sort_unstable();
  starts.dedup();
  Ok(starts)
}

/// The starts among `occurrences` the series leaves out as public holidays: none unless it skips
/// them and its organizer has holidays; the ones the organizer kept stay.
fn holiday_skips(
  meeting: &StoredMeeting,
  occurrences: &[Occurrence],
  zone: &TimeZone,
  maybe_holidays: Option<&dyn HolidaySource>,
  kept: &[OffsetDateTime],
) -> HashSet<i64> {
  let Some(source) = maybe_holidays.filter(|_| meeting.skips_holidays) else {
    return HashSet::new();
  };
  let mut skipped = holiday_starts(occurrences, zone, source);
  for start in kept {
    skipped.remove(&unix_millis(*start).0);
  }
  skipped
}

/// [`holiday_skips`] of one series, with the organizer's holidays and the kept ones looked up.
async fn series_holiday_skips(
  state: &AppState,
  meeting: &StoredMeeting,
  occurrences: &[Occurrence],
  zone: &TimeZone,
) -> Result<HashSet<i64>, ApiError> {
  if !meeting.skips_holidays {
    return Ok(HashSet::new());
  }
  let Some(source) = organizer_holidays(state, meeting.organizer).await? else {
    return Ok(HashSet::new());
  };
  let kept = state
    .database
    .kept_holidays(&[meeting.id])
    .await?
    .remove(&meeting.id)
    .unwrap_or_default();
  Ok(holiday_skips(
    meeting,
    occurrences,
    zone,
    Some(source.as_ref()),
    &kept,
  ))
}

/// Whether the series has an occurrence starting at `at` that it leaves out as a public holiday.
async fn is_skipped_holiday(
  state: &AppState,
  meeting: &StoredMeeting,
  at: UnixMillis,
) -> Result<bool, ApiError> {
  let Some(recurrence) = series_rule(meeting).filter(|_| meeting.skips_holidays) else {
    return Ok(false);
  };
  let zone = &organizer_zone(state, meeting.organizer).await?;
  let first = unix_millis(meeting.starts_at).0;
  if !is_occurrence_start(first, &recurrence, zone, at.0) {
    return Ok(false);
  }
  let occurrence = Occurrence {
    starts_at_ms: at.0,
    ends_at_ms: at.0.saturating_add(unix_millis(meeting.ends_at).0 - first),
  };
  Ok(
    series_holiday_skips(state, meeting, &[occurrence], zone)
      .await?
      .contains(&at.0),
  )
}

/// The listed entry of one occurrence: the series' response at that occurrence's time.
fn at_occurrence(response: &MeetingResponse, starts_at_ms: i64, ends_at_ms: i64) -> MeetingResponse {
  MeetingResponse {
    starts_at: UnixMillis(starts_at_ms),
    ends_at: UnixMillis(ends_at_ms),
    ..response.clone()
  }
}

/// The repeat rule of a series; `None` for a meeting that doesn't repeat.
fn series_rule(meeting: &StoredMeeting) -> Option<MeetingRecurrence> {
  meeting
    .maybe_recurrence_rule
    .as_deref()
    .and_then(parse_recurrence_rule)
}

/// The caller's answer to an invitation.
pub async fn set_rsvp(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
  request: SetRsvpRequest,
) -> Result<(), ApiError> {
  service_of(state)?;
  if matches!(request.status, RsvpStatus::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown RSVP status".into()));
  }
  let meeting = visible_meeting(state, caller, id).await?;
  if !state
    .database
    .set_rsvp(
      id,
      &AttendeeKey::User(caller.user.id),
      request.status.as_str(),
      state.next_id()?,
    )
    .await?
  {
    return Err(ApiError::Forbidden("only invitees can answer".into()));
  }
  after_rsvp(state, &meeting).await
}

/// Checks the bearer token of the inbox handler that forwards RSVP e-mail.
pub fn authenticate_inbox(state: &AppState, maybe_presented: Option<&str>) -> Result<(), ApiError> {
  let service = service_of(state)?;
  let presented = maybe_presented.ok_or(AuthError::MissingToken)?;
  match service.check_inbox_token(presented.as_bytes()) {
    Some(true) => Ok(()),
    Some(false) => Err(AuthError::InvalidToken("not the inbox token".into()).into()),
    None => Err(ApiError::Unavailable(
      "receiving replies is not configured".into(),
    )),
  }
}

/// Applies the answers of an iMIP REPLY (RFC 6047) received by e-mail. Answers for unknown
/// meetings or people are ignored; a malformed object is rejected.
///
/// `sender` is the authenticated envelope sender the inbox handler saw. A reply is only accepted
/// from the attendee it answers for: anybody who knows the meeting UID and the invitees' addresses
/// (they are in every invitation) could otherwise change everybody's answer.
pub async fn receive_reply(
  state: &AppState,
  ics: &str,
  sender: &str,
) -> Result<MeetingReplyResponse, ApiError> {
  let reply = ical::parse_reply(ics).map_err(|error| ApiError::InvalidRequest(error.to_string()))?;
  let sender = address_of(sender);
  if reply.entries.iter().any(|entry| entry.email != sender) {
    return Err(ApiError::Forbidden(
      "the sender is not the attendee the reply answers for".into(),
    ));
  }
  let mut applied = 0;
  for entry in &reply.entries {
    if apply_email_rsvp(state, &reply.uid, &entry.email, &entry.rsvp).await? {
      applied += 1;
    }
  }
  Ok(MeetingReplyResponse { applied })
}

/// The bare, lower-cased address of `Name <user@example.org>` or `user@example.org`.
fn address_of(sender: &str) -> String {
  let inner = match (sender.rfind('<'), sender.rfind('>')) {
    (Some(start), Some(end)) if start < end => &sender[start + 1..end],
    _ => sender,
  };
  inner.trim().to_lowercase()
}

/// Applies an answer received by e-mail (an iMIP REPLY). Unknown meetings and people are ignored
/// by the caller; this reports whether the answer matched an invitee.
pub async fn apply_email_rsvp(
  state: &AppState,
  uid: &str,
  email: &str,
  status: &RsvpStatus,
) -> Result<bool, ApiError> {
  service_of(state)?;
  let Some(meeting) = state.database.get_meeting_by_uid(uid).await? else {
    return Ok(false);
  };
  let email = email.to_lowercase();
  if !state
    .database
    .set_rsvp(
      meeting.id,
      &AttendeeKey::Email(&email),
      status.as_str(),
      state.next_id()?,
    )
    .await?
  {
    return Ok(false);
  }
  after_rsvp(state, &meeting).await?;
  Ok(true)
}

async fn after_rsvp(state: &AppState, meeting: &StoredMeeting) -> Result<(), ApiError> {
  let current = load_meeting(state, meeting.id).await?;
  announce(state, &current).await
}

/// What every invitation of a meeting carries, read from the database once per mail run: the
/// builder (`teamcraft_client_api::calendar::invitation`) turns it into the calendar object and the
/// mail bodies, the same one the organizer's app writes for their own mail.
struct InvitationParts {
  meeting: StoredMeeting,
  organizer: InvitationPerson,
  /// The organizer's IANA zone the times are written in.
  zone_name: String,
  /// The RRULE in the organizer's wall clock.
  maybe_rule: Option<String>,
  excluded_starts: Vec<Timestamp>,
  join_url: String,
  options_url: String,
  maybe_help_url: Option<String>,
  maybe_link_color: Option<String>,
  brand_name: String,
  attendees: Vec<InvitationAttendee>,
}

impl InvitationParts {
  /// The whole meeting as `method` says it, with `maybe_intro` before the bodies.
  fn invitation(&self, method: Method) -> Result<MeetingInvitation, ApiError> {
    Ok(MeetingInvitation {
      method: method.into(),
      uid: self.meeting.uid.clone(),
      sequence: i64::from(self.meeting.sequence),
      stamp: Timestamp::now(),
      title: self.meeting.title.clone(),
      maybe_description: self.meeting.maybe_description.clone(),
      starts_at: timestamp_of(self.meeting.starts_at)?,
      ends_at: timestamp_of(self.meeting.ends_at)?,
      zone: self.zone_name.clone(),
      maybe_recurrence_rule: self.maybe_rule.clone(),
      excluded_starts: self.excluded_starts.clone(),
      maybe_recurrence_id: None,
      join_url: self.join_url.clone(),
      maybe_options_url: Some(self.options_url.clone()),
      maybe_help_url: self.maybe_help_url.clone(),
      maybe_link_color: self.maybe_link_color.clone(),
      maybe_reminder: Some(jiff::SignedDuration::from_mins(INVITATION_REMINDER_MINUTES)),
      organizer: self.organizer.clone(),
      attendees: self.attendees.clone(),
      texts: InvitationTexts::english(&self.brand_name),
    })
  }
}

async fn invitation_parts(
  state: &AppState,
  service: &MeetingService,
  brand: &Brand,
  meeting: &StoredMeeting,
  join_url: String,
) -> Result<InvitationParts, ApiError> {
  let attendees = state.database.list_attendees(meeting.id).await?;
  let user_ids: Vec<UserId> = attendees
    .iter()
    .filter_map(|attendee| attendee.maybe_user)
    .chain([meeting.organizer])
    .collect();
  let emails = state.database.get_user_emails(&user_ids).await?;
  let names = presented_names(state, &user_ids).await?;
  let organizer = InvitationPerson {
    email: emails
      .get(&meeting.organizer)
      .cloned()
      .unwrap_or_else(|| service.organizer_fallback_address().to_owned()),
    // Without an address of their own the organizer is the brand's calendar identity.
    maybe_name: match (
      emails.contains_key(&meeting.organizer),
      &brand.mail.maybe_imip_organizer_name,
    ) {
      (false, Some(brand_name)) => Some(brand_name.clone()),
      _ => names.get(&meeting.organizer).cloned(),
    },
  };
  let attendees = attendees
    .iter()
    .filter_map(|attendee| {
      let email = attendee
        .maybe_email
        .clone()
        .or_else(|| attendee.maybe_user.and_then(|user| emails.get(&user).cloned()))?;
      Some(InvitationAttendee {
        person: InvitationPerson {
          email,
          maybe_name: displayed_name(attendee, &names),
        },
        rsvp: RsvpStatus::from(attendee.rsvp.clone()),
      })
    })
    .collect();
  let zone = organizer_zone(state, meeting.organizer).await?;
  let (maybe_rule, excluded_starts) = series_parts(state, meeting, &zone).await?;
  Ok(InvitationParts {
    meeting: meeting.clone(),
    organizer,
    zone_name: zone.iana_name().unwrap_or("UTC").to_owned(),
    maybe_rule,
    excluded_starts,
    join_url,
    options_url: options_url(service, brand, meeting.id),
    maybe_help_url: brand
      .response
      .links
      .maybe_documentation
      .clone()
      .or_else(|| brand.response.links.maybe_support.clone())
      .filter(|url| url.starts_with("https://")),
    maybe_link_color: brand.response.colors.light.get("accent").cloned(),
    brand_name: brand.display_name.clone(),
    attendees,
  })
}

/// The RRULE of a series in the organizer's wall clock and the starts it leaves out (cancelled
/// occurrences, skipped holidays); nothing for a single meeting.
async fn series_parts(
  state: &AppState,
  meeting: &StoredMeeting,
  zone: &TimeZone,
) -> Result<(Option<String>, Vec<Timestamp>), ApiError> {
  let Some(rule) = &meeting.maybe_recurrence_rule else {
    return Ok((None, Vec::new()));
  };
  let mut excluded = state
    .database
    .cancelled_occurrences(&[meeting.id])
    .await?
    .remove(&meeting.id)
    .unwrap_or_default();
  let holidays = calendar_holidays(state, meeting, zone).await?;
  excluded.extend(holidays.iter().copied());
  excluded.sort_unstable();
  excluded.dedup();
  let excluded = excluded
    .into_iter()
    .map(timestamp_of)
    .collect::<Result<Vec<_>, _>>()?;
  Ok((Some(zoned_rule(rule, meeting.starts_at, zone)), excluded))
}

/// Where the organizer opens the meeting in the app ("Meeting options" of an invitation): the
/// meeting's own address, which opens it for its members and lets nobody else in.
fn options_url(service: &MeetingService, brand: &Brand, meeting: MeetingId) -> String {
  let origin = brand.origin();
  if origin.is_empty() {
    service.join_url(&meeting.to_string())
  } else {
    format!("{origin}/meeting/{meeting}")
  }
}

fn timestamp_of(time: OffsetDateTime) -> Result<Timestamp, ApiError> {
  Timestamp::from_millisecond(unix_millis(time).0)
    .map_err(|_| ApiError::InvalidRequest("time out of range".into()))
}

/// The starts the mailed iCalendar object leaves out as public holidays: from the first occurrence up to
/// [`CALENDAR_HOLIDAY_HORIZON`] from now (or from the first occurrence, when that is later).
async fn calendar_holidays(
  state: &AppState,
  meeting: &StoredMeeting,
  zone: &TimeZone,
) -> Result<Vec<OffsetDateTime>, ApiError> {
  let Some(recurrence) = series_rule(meeting).filter(|_| meeting.skips_holidays) else {
    return Ok(Vec::new());
  };
  let (first, last) = (unix_millis(meeting.starts_at).0, unix_millis(meeting.ends_at).0);
  let horizon_ms = unix_millis(OffsetDateTime::now_utc().max(meeting.starts_at) + CALENDAR_HOLIDAY_HORIZON).0;
  let occurrences = occurrences_in(first, last - first, &recurrence, zone, first, horizon_ms);
  let mut starts: Vec<i64> = series_holiday_skips(state, meeting, &occurrences, zone)
    .await?
    .into_iter()
    .collect();
  starts.sort_unstable();
  starts
    .into_iter()
    .map(|start| time_from_millis(UnixMillis(start)))
    .collect()
}

/// One occurrence a mail is about: its start in the series (`RECURRENCE-ID`) and its time now.
#[derive(Debug, Clone, Copy)]
struct OccurrenceMail {
  recurrence_id: OffsetDateTime,
  starts_at: OffsetDateTime,
  ends_at: OffsetDateTime,
}

impl OccurrenceMail {
  /// The occurrence at its time in the series.
  fn in_series(meeting: &StoredMeeting, recurrence_id: OffsetDateTime) -> Self {
    Self {
      recurrence_id,
      starts_at: recurrence_id,
      ends_at: recurrence_id + (meeting.ends_at - meeting.starts_at),
    }
  }
}

/// Which e-mail template and iMIP method an invitation uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MailKind {
  Invitation,
  Update,
  Cancellation,
}

/// The update of a changed meeting to `recipients` (a handover, #1720); the addresses it could not
/// be sent to.
pub(super) async fn send_update_mails(
  state: &AppState,
  service: &MeetingService,
  meeting: &StoredMeeting,
  recipients: &[StoredAttendee],
) -> Result<Vec<String>, ApiError> {
  send_invitations(state, service, meeting, MailKind::Update, recipients, None).await
}

/// Sends the iMIP e-mail of `kind` to the attendees that have an address and returns the addresses
/// it could not be sent to. Everybody gets the meeting link, the same one "Copy link" gives
/// (docs/meetings.md, "Links").
/// With `maybe_occurrence` the mail is about one occurrence of the series.
async fn send_invitations(
  state: &AppState,
  service: &MeetingService,
  meeting: &StoredMeeting,
  kind: MailKind,
  recipients: &[StoredAttendee],
  maybe_occurrence: Option<OccurrenceMail>,
) -> Result<Vec<String>, ApiError> {
  // The organizer mails these invitees from their own mail program (docs/meetings.md,
  // "Invitations from your own mail"): no second invitation, update or cancellation from here.
  let recipients: Vec<&StoredAttendee> = recipients
    .iter()
    .filter(|attendee| !attendee.is_sent_by_organizer)
    .collect();
  if recipients.is_empty() {
    return Ok(Vec::new());
  }
  let brand = organizer_brand(state, meeting).await?;
  let Some(mailer) = state
    .brand_mail
    .mailer_for(&brand.id)
    .or_else(|| service.mailer())
  else {
    return Ok(Vec::new());
  };
  let user_ids: Vec<UserId> = recipients
    .iter()
    .filter_map(|attendee| attendee.maybe_user)
    .collect();
  let emails = state.database.get_user_emails(&user_ids).await?;
  let names = presented_names(
    state,
    &user_ids
      .iter()
      .copied()
      .chain([meeting.organizer])
      .collect::<Vec<_>>(),
  )
  .await?;
  let organizer_name = names.get(&meeting.organizer).cloned().unwrap_or_default();
  let join_url = meeting_link(state, service, &brand, meeting).await?;
  let parts = invitation_parts(state, service, &brand, meeting, join_url.clone()).await?;
  let mut undelivered = Vec::new();
  // The instance's mail identity is not for bulk mail: an organizer has an hourly budget. What
  // exceeds it counts as undelivered (the invitees still see the meeting in the app).
  let mailable: Vec<&StoredAttendee> = recipients
    .iter()
    .copied()
    .filter(|attendee| {
      attendee.maybe_email.is_some() || attendee.maybe_user.is_some_and(|user| emails.contains_key(&user))
    })
    .collect();
  let budget = state.settings.get().limits.max_meeting_mails_per_user_per_hour;
  let is_within_budget = u32::try_from(mailable.len())
    .is_ok_and(|count| state.rate_limits.spend_mails(meeting.organizer, count, budget));
  if !is_within_budget {
    warn!(meeting_id = %meeting.id, "the organizer's hourly e-mail budget is used up");
    return Ok(
      mailable
        .iter()
        .filter_map(|attendee| {
          attendee
            .maybe_email
            .clone()
            .or_else(|| attendee.maybe_user.and_then(|user| emails.get(&user).cloned()))
        })
        .collect(),
    );
  }
  for attendee in recipients {
    let Some(address) = attendee
      .maybe_email
      .clone()
      .or_else(|| attendee.maybe_user.and_then(|user| emails.get(&user).cloned()))
    else {
      continue;
    };
    let texts = &state.settings.get().meeting_mail.texts;
    let shown = match maybe_occurrence {
      Some(occurrence) => StoredMeeting {
        starts_at: occurrence.starts_at,
        ends_at: occurrence.ends_at,
        ..meeting.clone()
      },
      None => meeting.clone(),
    };
    let (subject, intro, method) = compose(texts, &shown, kind, &organizer_name, &join_url);
    let mut invitation = parts.invitation(method)?;
    if let Some(occurrence) = maybe_occurrence {
      invitation.starts_at = timestamp_of(shown.starts_at)?;
      invitation.ends_at = timestamp_of(shown.ends_at)?;
      invitation.maybe_recurrence_rule = None;
      invitation.excluded_starts.clear();
      invitation.maybe_recurrence_id = Some(timestamp_of(occurrence.recurrence_id)?);
    }
    let mail = OutgoingMail {
      to_address: address.clone(),
      maybe_to_name: displayed_name(attendee, &names),
      subject,
      text: invitation.plain_body(Some(&intro)),
      method,
      ics: invitation.to_ics(),
      maybe_html: Some(invitation.html_body(Some(&intro))),
      maybe_from_name: None,
      maybe_from_address: None,
    }
    .as_brand(&brand);
    if let Err(error) = mailer.send(&mail).await {
      warn!(%error, meeting_id = %meeting.id, "sending an invitation failed");
      undelivered.push(address);
    }
  }
  Ok(undelivered)
}

/// The brand meeting mail goes out as: the organizer's home brand (their e-mail domain), else the
/// default brand.
pub(super) async fn organizer_brand(
  state: &AppState,
  meeting: &StoredMeeting,
) -> Result<Arc<Brand>, ApiError> {
  let emails = state.database.get_user_emails(&[meeting.organizer]).await?;
  let brands = state.brands.current();
  Ok(Arc::clone(
    emails
      .get(&meeting.organizer)
      .map_or(brands.default_brand(), |email| brands.for_email(email)),
  ))
}

/// The meeting's link on the organizer's brand's host (or the service's base when the brand has
/// none): `<origin>/meeting/<token>#v=<fingerprint>`, the fingerprint of the organizer's identity
/// key as this server holds it (e2ee.md §4.6, "Meeting guests"). Without an identity key the link
/// has no fragment. Mails, the calendar event and the API's `join_url` all carry this link.
pub(super) async fn meeting_link(
  state: &AppState,
  service: &MeetingService,
  brand: &Brand,
  meeting: &StoredMeeting,
) -> Result<String, ApiError> {
  let token = link_token(state, meeting.id).await?;
  let maybe_fingerprint = organizer_fingerprint(state, meeting.organizer).await?;
  Ok(compose_link(service, brand, &token, maybe_fingerprint.as_deref()))
}

fn compose_link(
  service: &MeetingService,
  brand: &Brand,
  token: &str,
  maybe_fingerprint: Option<&str>,
) -> String {
  let origin = brand.origin();
  let mut link = if origin.is_empty() {
    service.join_url(token)
  } else {
    format!("{origin}/meeting/{token}")
  };
  if let Some(fingerprint) = maybe_fingerprint {
    link.push_str("#v=");
    link.push_str(fingerprint);
  }
  link
}

/// The meeting's link token, made now for a meeting that has none (one from before #987).
/// The links of many meetings: their tokens in one query, the brand and identity key fingerprint
/// once per organizer.
struct LinkCache {
  tokens: HashMap<MeetingId, String>,
  organizers: HashMap<UserId, (Arc<Brand>, Option<String>)>,
}

impl LinkCache {
  async fn for_meetings(state: &AppState, meetings: &[StoredMeeting]) -> Result<Self, ApiError> {
    let ids: Vec<MeetingId> = meetings.iter().map(|meeting| meeting.id).collect();
    Ok(Self {
      tokens: state.database.meeting_links(&ids).await?,
      organizers: HashMap::new(),
    })
  }

  async fn link(
    &mut self,
    state: &AppState,
    service: &MeetingService,
    meeting: &StoredMeeting,
  ) -> Result<String, ApiError> {
    let token = match self.tokens.get(&meeting.id) {
      Some(token) => token.clone(),
      None => link_token(state, meeting.id).await?,
    };
    let (brand, maybe_fingerprint) = match self.organizers.get(&meeting.organizer) {
      Some(known) => known.clone(),
      None => {
        let brand = organizer_brand(state, meeting).await?;
        let maybe_fingerprint = organizer_fingerprint(state, meeting.organizer).await?;
        self
          .organizers
          .insert(meeting.organizer, (Arc::clone(&brand), maybe_fingerprint.clone()));
        (brand, maybe_fingerprint)
      },
    };
    Ok(compose_link(
      service,
      &brand,
      &token,
      maybe_fingerprint.as_deref(),
    ))
  }
}

pub(super) async fn link_token(state: &AppState, meeting: MeetingId) -> Result<String, ApiError> {
  let candidate = MeetingLinkToken::generate(&mut OsRng);
  Ok(
    state
      .database
      .ensure_meeting_link(meeting, candidate.as_str())
      .await?,
  )
}

/// The hex fingerprint of the organizer's identity key, if they have one.
pub(super) async fn organizer_fingerprint(
  state: &AppState,
  organizer: UserId,
) -> Result<Option<String>, ApiError> {
  let Some(key) = state.database.get_identity_key(organizer).await? else {
    return Ok(None);
  };
  let Ok(bytes) = <[u8; 32]>::try_from(key.public_key.as_slice()) else {
    warn!(user_id = %organizer, "an identity key has the wrong size");
    return Ok(None);
  };
  Ok(Some(
    IdentityPublicKey::from_bytes(bytes).fingerprint().to_string(),
  ))
}

/// Subject, opening text and iMIP method of a mail from the configured templates. The invitation
/// builder adds the meeting's description and the meeting block (join link, help, options) after
/// the opening text.
fn compose(
  texts: &MailTexts,
  meeting: &StoredMeeting,
  kind: MailKind,
  organizer_name: &str,
  join_url: &str,
) -> (String, String, Method) {
  let (subject, body, method) = match kind {
    MailKind::Invitation => (&texts.invitation_subject, &texts.invitation_body, Method::Request),
    MailKind::Update => (&texts.update_subject, &texts.update_body, Method::Request),
    MailKind::Cancellation => (
      &texts.cancellation_subject,
      &texts.cancellation_body,
      Method::Cancel,
    ),
  };
  let start = format_human(meeting.starts_at);
  let end = format_human(meeting.ends_at);
  let description = meeting
    .maybe_description
    .as_deref()
    .map(|text| format!("{text}\n"))
    .unwrap_or_default();
  let values = [
    ("title", meeting.title.as_str()),
    ("organizer", organizer_name),
    ("start", start.as_str()),
    ("end", end.as_str()),
    ("description", description.as_str()),
    ("join_url", join_url),
  ];
  (fill(subject, &values), fill(body, &values), method)
}

/// Replaces `{name}` placeholders in a single pass, so substituted values are never expanded again.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
  let mut out = String::with_capacity(template.len());
  let mut rest = template;
  while let Some(open) = rest.find('{') {
    out.push_str(&rest[..open]);
    let after = &rest[open + 1..];
    match after.find('}').and_then(|close| {
      let name = &after[..close];
      values
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| (close, *value))
    }) {
      Some((close, value)) => {
        out.push_str(value);
        rest = &after[close + 1..];
      },
      None => {
        out.push('{');
        rest = after;
      },
    }
  }
  out.push_str(rest);
  out
}

/// `2030-01-01 09:00 UTC`.
fn format_human(time: OffsetDateTime) -> String {
  let utc = time.to_offset(time::UtcOffset::UTC);
  format!(
    "{:04}-{:02}-{:02} {:02}:{:02} UTC",
    utc.year(),
    u8::from(utc.month()),
    utc.day(),
    utc.hour(),
    utc.minute()
  )
}

/// Turns the invitee list of a request into attendee rows: users are looked up, external people are
/// identified by their lower-cased e-mail address; duplicates and the organizer are dropped.
/// A request's invitees as stored: people by name, and the invited space.
struct ResolvedInvitees {
  attendees: Vec<NewAttendee>,
  maybe_space: Option<SpaceId>,
}

/// Checks and resolves the invitees. "Everyone in Space A" (at most one space) needs an organizer
/// who is a member of the space and not a guest; next to it only the space's members may be named
/// (its chat is the space's members group, docs/calendar.md §6.2 "As built").
async fn resolve_invitees(
  state: &AppState,
  organizer: UserId,
  invitees: &[MeetingInvitee],
) -> Result<ResolvedInvitees, ApiError> {
  let max_invitees = state.settings.get().meeting_mail.max_invitees;
  if invitees.len() > max_invitees {
    return Err(ApiError::InvalidRequest(format!(
      "at most {max_invitees} invitees"
    )));
  }
  let spaces: Vec<SpaceId> = invitees
    .iter()
    .filter_map(|invitee| match invitee {
      MeetingInvitee::SpaceMembers { space_id } => Some(*space_id),
      _ => None,
    })
    .collect::<HashSet<_>>()
    .into_iter()
    .collect();
  let maybe_space = match spaces.as_slice() {
    [] => None,
    [space] => Some(*space),
    _ => {
      return Err(ApiError::InvalidRequest(
        "a meeting invites at most one space".into(),
      ));
    },
  };
  if let Some(space) = maybe_space
    && !is_space_member(state, space, organizer).await?
  {
    return Err(ApiError::Forbidden(
      "only a member of the space who isn't a guest invites everyone in it".into(),
    ));
  }
  let user_ids: Vec<UserId> = invitees
    .iter()
    .filter_map(|invitee| match invitee {
      MeetingInvitee::User { user_id } => Some(*user_id),
      _ => None,
    })
    .collect();
  let users: HashMap<UserId, _> = state
    .database
    .get_users(&user_ids)
    .await?
    .into_iter()
    .map(|user| (user.id, user))
    .collect();

  let mut seen_users = HashSet::new();
  let mut seen_emails = HashSet::new();
  let mut attendees = Vec::new();
  for invitee in invitees {
    match invitee {
      MeetingInvitee::User { user_id } => {
        let user = users
          .get(user_id)
          .filter(|user| !user.is_deactivated)
          .ok_or_else(|| ApiError::InvalidRequest(format!("unknown user {user_id}")))?;
        if let Some(space) = maybe_space
          && !is_space_member(state, space, *user_id).await?
        {
          return Err(ApiError::InvalidRequest(
            "next to everyone in a space, only its members can be invited".into(),
          ));
        }
        if *user_id != organizer && seen_users.insert(*user_id) {
          attendees.push(NewAttendee {
            id: state.next_id()?,
            maybe_user: Some(*user_id),
            maybe_email: None,
            maybe_name: Some(user.display_name.clone()),
            is_sent_by_organizer: false,
          });
        }
      },
      MeetingInvitee::External { .. } if maybe_space.is_some() => {
        return Err(ApiError::InvalidRequest(
          "next to everyone in a space, only its members can be invited".into(),
        ));
      },
      MeetingInvitee::External {
        email,
        maybe_name,
        is_sent_by_organizer,
      } => {
        let email = validated_email(email)?;
        // External invitees get a guest session: the guest rules apply to them as well.
        super::invites::check_guest_domain(state, &email)?;
        let maybe_name = maybe_name
          .as_deref()
          .map(|name| validate_name(name, "invitee name", MAX_TITLE_CHARS))
          .transpose()?;
        if seen_emails.insert(email.clone()) {
          attendees.push(NewAttendee {
            id: state.next_id()?,
            maybe_user: None,
            maybe_email: Some(email),
            maybe_name,
            is_sent_by_organizer: *is_sent_by_organizer,
          });
        }
      },
      MeetingInvitee::SpaceMembers { .. } => {},
      MeetingInvitee::Unknown => {
        return Err(ApiError::InvalidRequest("unknown invitee kind".into()));
      },
    }
  }
  Ok(ResolvedInvitees {
    attendees,
    maybe_space,
  })
}

/// Whether the user is a member of the space who isn't a guest.
async fn is_space_member(state: &AppState, space: SpaceId, user: UserId) -> Result<bool, ApiError> {
  Ok(matches!(
    state.database.space_role(space, user).await?,
    Some(SpaceRole::Member | SpaceRole::SpaceAdmin)
  ))
}

/// Whom a mail about the meeting goes to: the invitees by name, and the invited space's members
/// who asked for space-wide meetings by mail (`space_meeting_notifies`, default off).
async fn mail_recipients(state: &AppState, meeting: &StoredMeeting) -> Result<Vec<StoredAttendee>, ApiError> {
  let mut recipients: Vec<StoredAttendee> = state
    .database
    .list_attendees(meeting.id)
    .await?
    .into_iter()
    .filter(|attendee| !attendee.is_from_space)
    .collect();
  for user in state.database.space_meeting_mail_recipients(meeting).await? {
    recipients.push(StoredAttendee {
      id: state.next_id()?,
      meeting: meeting.id,
      maybe_user: Some(user),
      maybe_email: None,
      maybe_name: None,
      rsvp: RsvpStatus::NeedsAction.as_str().to_owned(),
      is_from_space: true,
      is_sent_by_organizer: false,
    });
  }
  Ok(recipients)
}

/// A conservative address check: one `@`, a dotted domain, no whitespace, quotes, angle brackets or
/// control characters (the address ends up in iCalendar and e-mail headers).
fn validated_email(raw: &str) -> Result<String, ApiError> {
  let email = raw.trim().to_lowercase();
  let invalid = || ApiError::InvalidRequest(format!("{raw:?} is not a valid e-mail address"));
  let (local, domain) = email.split_once('@').ok_or_else(invalid)?;
  let is_clean = |part: &str| {
    !part.is_empty()
      && part.chars().all(|c| {
        !c.is_control()
          && !c.is_whitespace()
          && !matches!(c, '"' | '<' | '>' | '\\' | ',' | ';' | '@' | '(' | ')')
      })
  };
  if email.len() > MAX_EMAIL_CHARS || !is_clean(local) || !is_clean(domain) || !domain.contains('.') {
    return Err(invalid());
  }
  if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
    return Err(invalid());
  }
  Ok(email)
}

/// The stored RRULE of a valid recurrence of a series starting at `starts_at`. `BYDAY` names the
/// organizer's days ([`zoned_rule`] writes them next to the zoned start).
fn recurrence_rule(recurrence: &MeetingRecurrence, starts_at: OffsetDateTime) -> Result<String, ApiError> {
  if matches!(recurrence.frequency, RecurrenceFrequency::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown recurrence frequency".into()));
  }
  if !(1..=MAX_RECURRENCE_INTERVAL).contains(&recurrence.interval) {
    return Err(ApiError::InvalidRequest(format!(
      "the recurrence interval must be between 1 and {MAX_RECURRENCE_INTERVAL}"
    )));
  }
  if recurrence.weekdays.iter().any(|day| weekday_index(day).is_none()) {
    return Err(ApiError::InvalidRequest("unknown weekday".into()));
  }
  if !recurrence.weekdays.is_empty() && recurrence.frequency == RecurrenceFrequency::Monthly {
    return Err(ApiError::InvalidRequest(
      "weekdays go with daily and weekly series".into(),
    ));
  }
  if let Some(count) = recurrence.maybe_count
    && !(1..=MAX_RECURRENCE_COUNT).contains(&count)
  {
    return Err(ApiError::InvalidRequest(format!(
      "the recurrence count must be between 1 and {MAX_RECURRENCE_COUNT}"
    )));
  }
  if let Some(until) = recurrence.maybe_until {
    if recurrence.maybe_count.is_some() {
      return Err(ApiError::InvalidRequest(
        "a series ends after a count or on a date, not both".into(),
      ));
    }
    if time_from_millis(until)? < starts_at {
      return Err(ApiError::InvalidRequest(
        "the series ends before it starts".into(),
      ));
    }
  }
  stored_rule(recurrence, starts_at)
}

/// The RRULE text kept with the meeting, written by the calendar's recurrence engine
/// (`teamcraft_client_api::calendar::rrule`, one implementation for the apps and the server).
fn stored_rule(recurrence: &MeetingRecurrence, starts_at: OffsetDateTime) -> Result<String, ApiError> {
  let first = utc_datetime(starts_at)?;
  RecurrenceRule::from_meeting(recurrence, first)
    .map(|rule| rule.to_ical())
    .ok_or_else(|| ApiError::InvalidRequest("unknown recurrence frequency".into()))
}

/// The stored rule as a calendar reads it next to a `DTSTART` in the organizer's zone: its
/// `BYDAY` days are the organizer's already, a monthly day is the organizer's day of the first
/// meeting, and the time stays on the organizer's wall clock across a daylight-saving change.
fn zoned_rule(rule: &str, first_start: OffsetDateTime, zone: &TimeZone) -> String {
  let Some(recurrence) = parse_recurrence_rule(rule) else {
    return rule.to_owned();
  };
  let Ok(start) = Timestamp::from_millisecond(unix_millis(first_start).0) else {
    return rule.to_owned();
  };
  RecurrenceRule::from_meeting(&recurrence, zone.to_datetime(start))
    .map_or_else(|| rule.to_owned(), |written| written.to_ical())
}

/// The wall clock of `time` in UTC.
fn utc_datetime(time: OffsetDateTime) -> Result<jiff::civil::DateTime, ApiError> {
  Timestamp::from_millisecond(unix_millis(time).0)
    .map(|instant| TimeZone::UTC.to_datetime(instant))
    .map_err(|_| ApiError::InvalidRequest("time out of range".into()))
}

fn validated_description(maybe_text: Option<&str>) -> Result<Option<String>, ApiError> {
  match maybe_text.map(str::trim).filter(|text| !text.is_empty()) {
    Some(text) => {
      validate_text(text, "description", MAX_DESCRIPTION_CHARS)?;
      Ok(Some(text.to_owned()))
    },
    None => Ok(None),
  }
}

fn validated_times(
  starts_at: UnixMillis,
  ends_at: UnixMillis,
) -> Result<(OffsetDateTime, OffsetDateTime), ApiError> {
  let (start, end) = (time_from_millis(starts_at)?, time_from_millis(ends_at)?);
  if end <= start {
    return Err(ApiError::InvalidRequest("ends_at must be after starts_at".into()));
  }
  Ok((start, end))
}

/// The time zone a series repeats in: the organizer's profile zone, UTC without one.
/// The holidays the organizer's series skip: their own region, else the instance's, and the
/// instance's feed (#1441).
async fn organizer_holidays(
  state: &AppState,
  organizer: UserId,
) -> Result<Option<Box<dyn HolidaySource>>, ApiError> {
  let maybe_region = state.database.holiday_region(organizer).await?;
  Ok(holidays::source_of(state, maybe_region.as_deref()))
}

async fn organizer_zone(state: &AppState, organizer: UserId) -> Result<TimeZone, ApiError> {
  let profile = state.database.get_profile(organizer).await?;
  Ok(
    profile
      .maybe_time_zone
      .and_then(|zone| time_zone::named(&zone))
      .unwrap_or(TimeZone::UTC),
  )
}

fn time_from_millis(millis: UnixMillis) -> Result<OffsetDateTime, ApiError> {
  offset_date_time(millis).ok_or_else(|| ApiError::InvalidRequest("time is out of range".into()))
}

/// Guests don't schedule meetings.
fn require_member_account(caller: &AuthenticatedUser) -> Result<(), ApiError> {
  if is_guest(caller) {
    return Err(ApiError::Forbidden("guests can't create meetings".into()));
  }
  Ok(())
}

fn service_of(state: &AppState) -> Result<&MeetingService, ApiError> {
  state
    .maybe_meetings
    .as_deref()
    .ok_or_else(|| ApiError::Unavailable("meetings are not configured".into()))
}

async fn load_meeting(state: &AppState, id: MeetingId) -> Result<StoredMeeting, ApiError> {
  state
    .database
    .get_meeting(id)
    .await?
    .ok_or_else(ApiError::meeting_not_found)
}

/// The meeting, if the caller organizes it, is invited or is in its chat; everybody else gets "not found".
async fn visible_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
) -> Result<StoredMeeting, ApiError> {
  let meeting = load_meeting(state, id).await?;
  let members = state
    .database
    .conversation_member_ids(meeting.conversation)
    .await?;
  if members.contains(&caller.user.id) {
    Ok(meeting)
  } else {
    Err(ApiError::meeting_not_found())
  }
}

/// The meeting, if the caller organizes it and it is still scheduled.
async fn organizer_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
) -> Result<StoredMeeting, ApiError> {
  let meeting = owned_meeting(state, caller, id).await?;
  if meeting.status != MeetingStatus::Scheduled.as_str() {
    return Err(ApiError::Conflict("the meeting is not scheduled".into()));
  }
  Ok(meeting)
}

/// The meeting, if the caller organizes it, whatever its status.
async fn owned_meeting(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: MeetingId,
) -> Result<StoredMeeting, ApiError> {
  let meeting = visible_meeting(state, caller, id).await?;
  if meeting.organizer != caller.user.id {
    return Err(ApiError::Forbidden("only the organizer can do that".into()));
  }
  Ok(meeting)
}

/// Tells the organizer and the invited users to refetch the meeting.
pub(super) async fn announce(state: &AppState, meeting: &StoredMeeting) -> Result<(), ApiError> {
  let users = state.database.meeting_user_ids(meeting).await?;
  state.hub.publish(
    users,
    &GatewayEvent::MeetingUpdate {
      meeting_id: meeting.id,
    },
  );
  Ok(())
}

/// What people see of the users among `attendees`, as the directory policy wants it (the names
/// stored with the attendee rows are snapshots of the raw display names, never shown).
async fn presented_attendee_names(
  state: &AppState,
  attendees: &[StoredAttendee],
) -> Result<HashMap<UserId, String>, ApiError> {
  let ids: Vec<UserId> = attendees
    .iter()
    .filter_map(|attendee| attendee.maybe_user)
    .collect();
  presented_names(state, &ids).await
}

async fn presented_names(state: &AppState, ids: &[UserId]) -> Result<HashMap<UserId, String>, ApiError> {
  let policy = state.policy.get();
  Ok(
    state
      .database
      .get_users(ids)
      .await?
      .iter()
      .map(|user| (user.id, presented_name(&policy.directory, user)))
      .collect(),
  )
}

async fn respond(
  state: &AppState,
  service: &MeetingService,
  meeting: &StoredMeeting,
  undelivered_invitations: Vec<String>,
) -> Result<MeetingResponse, ApiError> {
  let brand = organizer_brand(state, meeting).await?;
  let join_url = meeting_link(state, service, &brand, meeting).await?;
  respond_with_link(state, meeting, undelivered_invitations, join_url).await
}

async fn respond_with_link(
  state: &AppState,
  meeting: &StoredMeeting,
  undelivered_invitations: Vec<String>,
  join_url: String,
) -> Result<MeetingResponse, ApiError> {
  let attendees = state.database.list_attendees(meeting.id).await?;
  let names = presented_attendee_names(state, &attendees).await?;
  let co_host_user_ids = state
    .database
    .meeting_co_hosts(&[meeting.id])
    .await?
    .remove(&meeting.id)
    .unwrap_or_default();
  Ok(MeetingResponse {
    id: meeting.id,
    title: meeting.title.clone(),
    maybe_description: meeting.maybe_description.clone(),
    starts_at: unix_millis(meeting.starts_at),
    ends_at: unix_millis(meeting.ends_at),
    kind: MeetingKind::from(meeting.kind.clone()),
    status: MeetingStatus::from(meeting.status.clone()),
    has_lobby: meeting.has_lobby,
    organizer_user_id: meeting.organizer,
    conversation_id: meeting.conversation,
    maybe_space: meeting.maybe_space,
    join_url,
    maybe_recurrence: series_rule(meeting).map(|recurrence| MeetingRecurrence {
      skips_holidays: meeting.skips_holidays,
      ..recurrence
    }),
    is_occurrence_cancelled: false,
    is_occurrence_holiday: false,
    can_host_lobby: false,
    co_host_user_ids,
    maybe_invited_space: meeting.maybe_invited_space,
    maybe_space_answers: state
      .database
      .space_answers(meeting)
      .await?
      .map(|answers| SpaceAnswerCounts {
        members: count(answers.members),
        accepted: count(answers.accepted),
        tentative: count(answers.tentative),
        declined: count(answers.declined),
      }),
    maybe_occurrence_of: None,
    attendees: attendees
      .iter()
      .map(|attendee| attendee_response(attendee, &names))
      .collect(),
    undelivered_invitations,
  })
}

/// How far ahead the meetings of a space are compared for overlaps (a series beyond it isn't).
const SPACE_OVERLAP_HORIZON: Duration = Duration::days(400);

/// A meeting not stored yet (or a change of one), for [`refuse_space_overlap`].
fn candidate_meeting(
  organizer: UserId,
  starts_at: OffsetDateTime,
  ends_at: OffsetDateTime,
  maybe_rule: Option<&str>,
  space: SpaceId,
) -> StoredMeeting {
  StoredMeeting {
    id: MeetingId::from_snowflake(teamcraft_proto::Snowflake::ZERO),
    uid: String::new(),
    organizer,
    conversation: ConversationId::from_snowflake(teamcraft_proto::Snowflake::ZERO),
    maybe_space: None,
    maybe_invited_space: Some(space),
    title: String::new(),
    maybe_description: None,
    starts_at,
    ends_at,
    maybe_recurrence_rule: maybe_rule.map(str::to_owned),
    skips_holidays: false,
    kind: MeetingKind::Scheduled.as_str().to_owned(),
    status: MeetingStatus::Scheduled.as_str().to_owned(),
    has_lobby: false,
    sequence: 0,
    maybe_cancelled_at: None,
  }
}

/// Refuses a space-wide meeting (or a change of one) that would overlap another scheduled
/// space-wide meeting of the same space: they share the space's members group as their chat, and a
/// conversation has one call, so two at the same time would end up in one call (docs/calendar.md
/// §6.5). Compared from now (or the meeting's start, if earlier) over [`SPACE_OVERLAP_HORIZON`].
async fn refuse_space_overlap(
  state: &AppState,
  candidate: &StoredMeeting,
  maybe_except: Option<MeetingId>,
) -> Result<(), ApiError> {
  let Some(space) = candidate.maybe_invited_space else {
    return Ok(());
  };
  let others = state.database.space_wide_meetings(space, maybe_except).await?;
  if others.is_empty() {
    return Ok(());
  }
  let from = OffsetDateTime::now_utc().min(candidate.starts_at);
  let to = from.max(candidate.starts_at) + SPACE_OVERLAP_HORIZON;
  let (from_ms, to_ms) = (unix_millis(from).0, unix_millis(to).0);
  let spans = |meeting: &StoredMeeting, starts: Vec<i64>| {
    let length = unix_millis(meeting.ends_at).0 - unix_millis(meeting.starts_at).0;
    starts.into_iter().map(move |start| (start, start + length))
  };
  let mine: Vec<(i64, i64)> = spans(
    candidate,
    occurrence_starts(state, candidate, from_ms, to_ms).await?,
  )
  .collect();
  for other in &others {
    let theirs: Vec<(i64, i64)> =
      spans(other, occurrence_starts(state, other, from_ms, to_ms).await?).collect();
    let overlaps = mine.iter().any(|(start, end)| {
      theirs
        .iter()
        .any(|(other_start, other_end)| start < other_end && other_start < end)
    });
    if overlaps {
      return Err(ApiError::Conflict(format!(
        "another meeting for everyone in this space overlaps it ({}): they would share one call",
        other.id
      )));
    }
  }
  Ok(())
}

fn count(value: i64) -> u32 {
  u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

fn attendee_response(attendee: &StoredAttendee, names: &HashMap<UserId, String>) -> MeetingAttendeeResponse {
  MeetingAttendeeResponse {
    maybe_user_id: attendee.maybe_user,
    maybe_email: attendee.maybe_email.clone(),
    maybe_name: displayed_name(attendee, names),
    rsvp: RsvpStatus::from(attendee.rsvp.clone()),
    is_sent_by_organizer: attendee.is_sent_by_organizer,
  }
}

/// A user attendee under the directory policy's name, an external one under the name the organizer
/// gave.
fn displayed_name(attendee: &StoredAttendee, names: &HashMap<UserId, String>) -> Option<String> {
  match attendee.maybe_user {
    Some(user) => names.get(&user).cloned().or_else(|| attendee.maybe_name.clone()),
    None => attendee.maybe_name.clone(),
  }
}

/// Reads back the rule `recurrence_rule` wrote.
/// The meeting form of a stored rule; `None` for a rule a meeting can't hold.
fn parse_recurrence_rule(rule: &str) -> Option<MeetingRecurrence> {
  RecurrenceRule::parse(rule).ok()?.to_meeting()
}

#[cfg(test)]
mod tests {
  use super::*;

  mod emails {
    use super::*;

    #[test]
    fn addresses_are_trimmed_and_lowercased() {
      assert_eq!(validated_email("  Gus@Example.ORG ").unwrap(), "gus@example.org");
    }

    #[test]
    fn header_injection_and_malformed_addresses_are_rejected() {
      for bad in [
        "",
        "no-at-sign",
        "a@b",
        "@example.org",
        "a@",
        "a b@example.org",
        "a@exa mple.org",
        "a@example.org\r\nBcc: x@example.org",
        "a\"b@example.org",
        "<a@example.org>",
        "a@@example.org",
        "a@.example.org",
        "a@example..org",
        "a@example.org.",
      ] {
        assert!(validated_email(bad).is_err(), "{bad:?}");
      }
      assert!(validated_email(&format!("{}@example.org", "a".repeat(250))).is_err());
    }
  }

  mod recurrence {
    use teamcraft_proto::Weekday;

    use super::*;

    #[test]
    fn rules_round_trip() {
      let weekly = MeetingRecurrence {
        maybe_count: Some(5),
        ..series(RecurrenceFrequency::Weekly, 2)
      };
      let rule = recurrence_rule(&weekly, start()).unwrap();
      assert_eq!(rule, "FREQ=WEEKLY;INTERVAL=2;COUNT=5");
      assert_eq!(parse_recurrence_rule(&rule), Some(weekly));
      let open = series(RecurrenceFrequency::Daily, 1);
      assert_eq!(
        parse_recurrence_rule(&recurrence_rule(&open, start()).unwrap()),
        Some(open)
      );
    }

    #[test]
    fn work_days_and_an_end_date_round_trip() {
      let work_days = MeetingRecurrence {
        weekdays: vec![
          Weekday::Friday,
          Weekday::Monday,
          Weekday::Tuesday,
          Weekday::Wednesday,
          Weekday::Thursday,
        ],
        maybe_until: Some(UnixMillis(1_924_991_999_000)),
        ..series(RecurrenceFrequency::Daily, 1)
      };
      let rule = recurrence_rule(&work_days, start()).unwrap();
      assert_eq!(rule, "FREQ=DAILY;UNTIL=20301231T235959Z;BYDAY=MO,TU,WE,TH,FR");
      let parsed = parse_recurrence_rule(&rule).unwrap();
      assert_eq!(parsed.weekdays.first(), Some(&Weekday::Monday));
      assert_eq!(parsed.weekdays.len(), 5);
      assert_eq!(parsed.maybe_until, work_days.maybe_until);
    }

    #[test]
    fn out_of_range_values_are_rejected() {
      let base = series(RecurrenceFrequency::Daily, 1);
      for bad in [
        MeetingRecurrence {
          interval: 0,
          ..base.clone()
        },
        MeetingRecurrence {
          interval: 101,
          ..base.clone()
        },
        MeetingRecurrence {
          maybe_count: Some(0),
          ..base.clone()
        },
        MeetingRecurrence {
          maybe_count: Some(1001),
          ..base.clone()
        },
        MeetingRecurrence {
          maybe_count: Some(3),
          maybe_until: Some(UnixMillis(1_924_991_999_000)),
          ..base.clone()
        },
        MeetingRecurrence {
          maybe_until: Some(UnixMillis(0)),
          ..base.clone()
        },
        MeetingRecurrence {
          weekdays: vec![Weekday::Unknown("someday".into())],
          ..base.clone()
        },
        MeetingRecurrence {
          weekdays: vec![Weekday::Monday],
          ..series(RecurrenceFrequency::Monthly, 1)
        },
        MeetingRecurrence {
          frequency: RecurrenceFrequency::Unknown("hourly".into()),
          ..base
        },
      ] {
        assert!(recurrence_rule(&bad, start()).is_err(), "{bad:?}");
      }
    }

    #[test]
    fn calendars_get_the_organizers_days_next_to_a_zoned_start() {
      let zone = time_zone::named("Europe/Berlin").unwrap();
      // Monday 2030-01-07 00:30 in Berlin is Sunday 23:30 UTC; the invitation starts in Berlin.
      let first = OffsetDateTime::from_unix_timestamp(1_893_972_600).unwrap();
      let rule = "FREQ=WEEKLY;INTERVAL=1;BYDAY=MO,FR";
      assert_eq!(zoned_rule(rule, first, &zone), "FREQ=WEEKLY;BYDAY=MO,FR");
      // A monthly series is on the organizer's day of its first meeting (Monday the 7th).
      assert_eq!(
        zoned_rule("FREQ=MONTHLY;INTERVAL=1", first, &zone),
        "FREQ=MONTHLY;BYMONTHDAY=7"
      );
    }

    fn series(frequency: RecurrenceFrequency, interval: u32) -> MeetingRecurrence {
      MeetingRecurrence {
        frequency,
        interval,
        weekdays: Vec::new(),
        maybe_count: None,
        maybe_until: None,
        skips_holidays: false,
      }
    }

    fn start() -> OffsetDateTime {
      OffsetDateTime::from_unix_timestamp(1_893_830_400).unwrap()
    }
  }

  mod templates {
    use super::*;

    #[test]
    fn placeholders_are_replaced_once_and_unknown_ones_stay() {
      let values = [("title", "A {join_url}"), ("join_url", "https://x")];
      assert_eq!(
        fill("T: {title} / {join_url} / {nope} {", &values),
        "T: A {join_url} / https://x / {nope} {"
      );
    }

    #[test]
    fn times_are_shown_in_utc() {
      let time = OffsetDateTime::from_unix_timestamp(1_893_488_400).unwrap();
      assert_eq!(format_human(time), "2030-01-01 09:00 UTC");
    }
  }

  mod times {
    use super::*;

    #[test]
    fn the_end_must_follow_the_start() {
      assert!(validated_times(UnixMillis(2_000), UnixMillis(1_000)).is_err());
      assert!(validated_times(UnixMillis(1_000), UnixMillis(1_000)).is_err());
      assert!(validated_times(UnixMillis(1_000), UnixMillis(2_000)).is_ok());
    }
  }
}
