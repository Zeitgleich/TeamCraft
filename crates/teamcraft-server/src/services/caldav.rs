//! CalDAV access to server-readable calendars (docs/calendar.md §7): who a CalDAV request is, which
//! calendars it reaches, and the objects as CalDAV resources. A resource is one `UID`: the series
//! and its overrides, stored as one object each (§4); its ETag is the highest revision among them,
//! tombstones included, so it changes with any of them.
//!
//! Only `ServerReadable` calendars exist here, and only as far as the signed instance policy
//! (`calendar_caldav`) allows: an encrypted calendar answers like one that doesn't exist. A tool's
//! write is stored as a new revision nobody signed (apps mark it, §5.1) and announced like an app's.

use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;
use teamcraft_db::{
  BatchWriteOutcome, CalendarObjectName, CalendarScope, ObjectChange, ObjectPayload, ObjectWrite,
  ObjectWriteOutcome, StoredCalendar, StoredCalendarAccess, StoredCalendarObject, User,
};
use teamcraft_proto::{
  CalendarAccessKind, CalendarAccessMode, CalendarAccessReach, CalendarCaldavPolicy, CalendarDetails,
  CalendarEntryKind, CalendarEventId, CalendarId, CalendarOccurrenceKey, CalendarPayload, CalendarProtection,
  CalendarSubscribeLinkPolicy, DeviceId, ICalendarText, Id, Snowflake,
};
use thiserror::Error;

use super::calendar_access::{APP_PASSWORD_PREFIX, SUBSCRIBE_LINK_PREFIX};
use super::calendars::{publish, sync_token, user_may_use};
use super::secret_tokens::hash_secret_token;
use crate::dav::ical::{self as dav_ical, ResourceError};
use crate::error::ApiError;
use crate::state::AppState;

/// Objects listed per page while reading a whole calendar.
const PAGE_SIZE: u32 = 500;
/// Events whose rows are read in one query.
const EVENTS_PER_QUERY: usize = 500;
/// Changed rows one `sync-collection` answer covers; a larger change is truncated (RFC 6578 §3.6)
/// and the tool asks again from the token it got.
const SYNC_ROWS_PER_ANSWER: u32 = 500;
/// The largest `PUT` body: room for a series with many overrides, each stored object is still held
/// to `max_calendar_payload_bytes`.
pub const MAX_PUT_BYTES: usize = 1024 * 1024;
/// The name a calendar has over CalDAV when its own can't be read (a personal calendar's name is
/// sealed) and the device that shared it stored none.
const FALLBACK_PERSONAL_NAME: &str = "Calendar";

/// Who a CalDAV request is: an account and the token it came with.
#[derive(Debug, Clone)]
pub struct DavCaller {
  pub user: User,
  pub access: StoredCalendarAccess,
}

/// A calendar a token reaches.
#[derive(Debug, Clone)]
pub struct DavCalendar {
  pub calendar: StoredCalendar,
  pub display_name: String,
  pub mode: CalendarAccessMode,
}

/// One `UID` of a calendar: its stored objects that are readable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavResource {
  pub event_id: CalendarEventId,
  /// The last path segment (`<event id>.ics`, or what the tool named it).
  pub name: String,
  pub etag: String,
  pub kind: CalendarEntryKind,
  /// The stored iCalendar texts, series first.
  pub parts: Vec<String>,
}

/// What a `sync-collection` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncAnswer {
  pub changed: Vec<DavResource>,
  /// Names of resources that are gone.
  pub removed: Vec<String>,
  pub position: u64,
  pub is_truncated: bool,
}

/// The `If-Match` / `If-None-Match` of a write.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Preconditions {
  /// `If-Match`: one of these ETags (`*`: any) must be current.
  pub maybe_if_match: Option<Vec<String>>,
  /// `If-None-Match: *`: nothing may exist yet.
  pub is_create_only: bool,
}

/// What a `PUT` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutOutcome {
  pub is_created: bool,
  pub etag: String,
}

/// Why a CalDAV request was refused; the DAV layer turns it into a status and an error body.
#[derive(Debug, Error)]
pub enum DavError {
  #[error("not found")]
  NotFound,
  #[error("forbidden: {0}")]
  Forbidden(&'static str),
  /// A CalDAV or WebDAV precondition (403 with the condition named).
  #[error("precondition {0:?} not met")]
  Precondition(DavCondition),
  /// `If-Match` / `If-None-Match` don't hold (412).
  #[error("precondition failed")]
  PreconditionFailed,
  /// Someone else changed the resource during the write (409).
  #[error("conflict: {0}")]
  Conflict(&'static str),
  #[error("bad request: {0}")]
  BadRequest(String),
  #[error("request body too large")]
  TooLarge,
  /// The calendar is full (507).
  #[error("the calendar is full")]
  InsufficientStorage,
  #[error(transparent)]
  Api(#[from] ApiError),
}

/// The named preconditions of RFC 4791 §5.3.2.1, §7, RFC 4918 and RFC 6578 this server reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DavCondition {
  ValidCalendarData,
  ValidCalendarObjectResource,
  SupportedCalendarComponent,
  MaxResourceSize,
  /// Another resource of the calendar has the UID; the href of that one.
  NoUidConflict(String),
  ValidSyncToken,
  SupportedFilter,
  SupportedReport,
  NeedPrivileges,
}

impl From<teamcraft_db::DbError> for DavError {
  fn from(error: teamcraft_db::DbError) -> Self {
    Self::Api(error.into())
  }
}

/// Whether the signed instance rule lets this calendar be readable by the server (§5.1, D3). A
/// value this version doesn't know forbids.
pub fn policy_allows(policy: &CalendarCaldavPolicy, scope: &CalendarScope) -> bool {
  match policy {
    CalendarCaldavPolicy::Allowed => true,
    CalendarCaldavPolicy::TeamCalendarsOnly => {
      matches!(scope, CalendarScope::Team(_) | CalendarScope::Workspace)
    },
    CalendarCaldavPolicy::Forbidden | CalendarCaldavPolicy::Unknown(_) => false,
  }
}

/// The device a tool's writes are recorded with: none (a tool has no device and signs nothing).
pub fn tool_device() -> DeviceId {
  DeviceId::from_snowflake(Snowflake::ZERO)
}

/// The account behind an app password, if the username names it. `None` for anything else, so the
/// caller answers 401 alike for an unknown token, a revoked one and a deactivated account.
pub async fn authenticate(
  state: &AppState,
  username: &str,
  password: &str,
) -> Result<Option<DavCaller>, ApiError> {
  let Some(caller) = token_caller(
    state,
    password,
    APP_PASSWORD_PREFIX,
    &CalendarAccessKind::AppPassword,
  )
  .await?
  else {
    return Ok(None);
  };
  let is_named = username == caller.user.id.to_string()
    || caller
      .user
      .maybe_username
      .as_deref()
      .is_some_and(|known| known.eq_ignore_ascii_case(username));
  Ok(is_named.then_some(caller))
}

/// The account behind a subscribe link's secret, while subscribe links are allowed.
pub async fn subscriber(state: &AppState, secret: &str) -> Result<Option<DavCaller>, ApiError> {
  if state.policy.get().calendar_subscribe_links != CalendarSubscribeLinkPolicy::Allowed {
    return Ok(None);
  }
  token_caller(
    state,
    secret,
    SUBSCRIBE_LINK_PREFIX,
    &CalendarAccessKind::SubscribeLink,
  )
  .await
}

/// Refuses everything while the instance forbids CalDAV (§5.1): nothing is served.
pub fn ensure_served(state: &AppState) -> Result<(), DavError> {
  if state.policy.get().calendar_caldav == CalendarCaldavPolicy::Allowed
    || state.policy.get().calendar_caldav == CalendarCaldavPolicy::TeamCalendarsOnly
  {
    Ok(())
  } else {
    Err(DavError::Forbidden(
      "the workspace policy doesn't allow CalDAV access",
    ))
  }
}

/// The calendars the token reaches and may be served now: every calendar the user shares with
/// other apps right now, or those of the chosen ones that still are.
pub async fn calendars(state: &AppState, caller: &DavCaller) -> Result<Vec<DavCalendar>, ApiError> {
  match &caller.access.reach {
    CalendarAccessReach::AllShared => {
      let shared = state
        .database
        .list_shared_calendars_for_user(caller.user.id)
        .await?;
      let policy = state.policy.get().calendar_caldav.clone();
      Ok(
        shared
          .into_iter()
          .filter(|calendar| policy_allows(&policy, &calendar.scope))
          .map(|calendar| dav_calendar(caller, calendar))
          .collect(),
      )
    },
    CalendarAccessReach::Selected { calendars } => {
      let mut found = Vec::with_capacity(calendars.len());
      for id in calendars {
        if let Some(calendar) = servable(state, caller, *id).await? {
          found.push(calendar);
        }
      }
      Ok(found)
    },
    CalendarAccessReach::Unknown => Ok(Vec::new()),
  }
}

/// One calendar the token reaches; any other answers not found.
pub async fn calendar(state: &AppState, caller: &DavCaller, id: CalendarId) -> Result<DavCalendar, DavError> {
  servable(state, caller, id).await?.ok_or(DavError::NotFound)
}

/// Every resource of the calendar.
pub async fn all_resources(
  state: &AppState,
  calendar: &StoredCalendar,
) -> Result<Vec<DavResource>, ApiError> {
  let mut events: Vec<CalendarEventId> = Vec::new();
  let mut after = 0;
  loop {
    let Some(page) = state
      .database
      .list_calendar_objects(calendar.id, after, PAGE_SIZE, false)
      .await?
    else {
      return Ok(Vec::new());
    };
    let has_more = page.objects.len() > to_usize(PAGE_SIZE);
    for object in page.objects.iter().take(to_usize(PAGE_SIZE)) {
      if !events.contains(&object.event_id) {
        events.push(object.event_id);
      }
      after = object.row_id;
    }
    if !has_more {
      break;
    }
  }
  resources_of(state, calendar, &events).await
}

/// The resources of these events that exist (in the order asked).
pub async fn resources_of(
  state: &AppState,
  calendar: &StoredCalendar,
  events: &[CalendarEventId],
) -> Result<Vec<DavResource>, ApiError> {
  let mut resources = Vec::with_capacity(events.len());
  for chunk in events.chunks(EVENTS_PER_QUERY) {
    let rows = state.database.calendar_event_objects(calendar.id, chunk).await?;
    let names = state.database.calendar_object_names(calendar.id, chunk).await?;
    let mut by_event: HashMap<CalendarEventId, Vec<StoredCalendarObject>> = HashMap::new();
    for row in rows {
      by_event.entry(row.event_id).or_default().push(row);
    }
    for event in chunk {
      let rows = by_event.remove(event).unwrap_or_default();
      let name = resource_name(*event, &names);
      if let Some(resource) = resource(*event, name, &rows) {
        resources.push(resource);
      }
    }
  }
  Ok(resources)
}

/// The resource a tool names by path segment, if it exists.
pub async fn resource_named(
  state: &AppState,
  calendar: &StoredCalendar,
  name: &str,
) -> Result<Option<DavResource>, ApiError> {
  let Some(event) = event_named(state, calendar.id, name).await? else {
    return Ok(None);
  };
  Ok(resources_of(state, calendar, &[event]).await?.pop())
}

/// Stores what a tool `PUT` (RFC 4791 §5.3.2): checked and split into the series and its overrides,
/// overrides it no longer has deleted, one revision each, all or none.
pub async fn put_resource(
  state: &AppState,
  caller: &DavCaller,
  calendar: &DavCalendar,
  name: &str,
  body: &str,
  preconditions: &Preconditions,
) -> Result<PutOutcome, DavError> {
  ensure_writable(state, caller, calendar)?;
  let max_object_bytes = state.settings.get().limits.max_calendar_payload_bytes;
  let split = dav_ical::split_resource(body, &dav_ical::put_limits(MAX_PUT_BYTES)).map_err(|error| {
    DavError::Precondition(match error {
      ResourceError::Unparseable(_) => DavCondition::ValidCalendarData,
      ResourceError::UnsupportedComponent(_) => DavCondition::SupportedCalendarComponent,
      ResourceError::InvalidObject(_) => DavCondition::ValidCalendarObjectResource,
    })
  })?;
  if split
    .parts
    .iter()
    .any(|part| u64::try_from(part.ical.len()).unwrap_or(u64::MAX) > max_object_bytes)
  {
    return Err(DavError::Precondition(DavCondition::MaxResourceSize));
  }
  let target = place_resource(state, &calendar.calendar, name, &split.uid).await?;
  let rows = state
    .database
    .calendar_event_objects(calendar.calendar.id, &[target.event_id])
    .await?;
  let maybe_current = resource(target.event_id, name.to_owned(), &rows);
  check_preconditions(preconditions, maybe_current.as_ref())?;
  let device = tool_device();
  let max_objects = state.settings.get().limits.max_events_per_calendar;
  let by_occurrence: BTreeMap<Option<CalendarOccurrenceKey>, &StoredCalendarObject> = rows
    .iter()
    .map(|row| (row.maybe_occurrence.clone(), row))
    .collect();
  let texts: Vec<ICalendarText> = split
    .parts
    .iter()
    .map(|part| ICalendarText::new(part.ical.clone()))
    .collect();
  let mut writes = Vec::new();
  for (part, text) in split.parts.iter().zip(&texts) {
    let maybe_row = by_occurrence.get(&part.maybe_occurrence);
    if maybe_row.is_some_and(|row| !row.is_deleted && plain_text(row) == Some(part.ical.as_str())) {
      continue;
    }
    writes.push(ObjectWrite {
      calendar_id: calendar.calendar.id,
      event_id: target.event_id,
      maybe_occurrence: part.maybe_occurrence.as_ref(),
      base_revision: maybe_row.map_or(0, |row| row.revision),
      change: ObjectChange::Put {
        entry_kind: &split.kind,
        payload: ObjectPayload::Plain(text),
      },
      writer_user_id: caller.user.id,
      writer_device_id: device,
      max_objects,
    });
  }
  for row in rows.iter().filter(|row| !row.is_deleted) {
    if !split
      .parts
      .iter()
      .any(|part| part.maybe_occurrence == row.maybe_occurrence)
    {
      writes.push(ObjectWrite {
        calendar_id: calendar.calendar.id,
        event_id: target.event_id,
        maybe_occurrence: row.maybe_occurrence.as_ref(),
        base_revision: row.revision,
        change: ObjectChange::Delete {
          maybe_tombstone: None,
        },
        writer_user_id: caller.user.id,
        writer_device_id: device,
        max_objects,
      });
    }
  }
  let is_created = maybe_current.is_none();
  let previous_revision = rows.iter().map(|row| row.revision).max().unwrap_or(0);
  if writes.is_empty() && target.maybe_name.is_none() {
    return Ok(PutOutcome {
      is_created,
      etag: etag(previous_revision),
    });
  }
  let written = store(state, &calendar.calendar, &writes, target.maybe_name.as_ref()).await?;
  let revision = written
    .iter()
    .map(|object| object.revision)
    .max()
    .unwrap_or(0)
    .max(previous_revision);
  Ok(PutOutcome {
    is_created,
    etag: etag(revision),
  })
}

/// Deletes a resource: tombstones for the series and every override.
pub async fn delete_resource(
  state: &AppState,
  caller: &DavCaller,
  calendar: &DavCalendar,
  name: &str,
  preconditions: &Preconditions,
) -> Result<(), DavError> {
  ensure_writable(state, caller, calendar)?;
  let event = event_named(state, calendar.calendar.id, name)
    .await?
    .ok_or(DavError::NotFound)?;
  let rows = state
    .database
    .calendar_event_objects(calendar.calendar.id, &[event])
    .await?;
  let current = resource(event, name.to_owned(), &rows).ok_or(DavError::NotFound)?;
  check_preconditions(preconditions, Some(&current))?;
  let device = tool_device();
  let max_objects = state.settings.get().limits.max_events_per_calendar;
  let writes: Vec<ObjectWrite<'_>> = rows
    .iter()
    .filter(|row| !row.is_deleted)
    .map(|row| ObjectWrite {
      calendar_id: calendar.calendar.id,
      event_id: event,
      maybe_occurrence: row.maybe_occurrence.as_ref(),
      base_revision: row.revision,
      change: ObjectChange::Delete {
        maybe_tombstone: None,
      },
      writer_user_id: caller.user.id,
      writer_device_id: device,
      max_objects,
    })
    .collect();
  store(state, &calendar.calendar, &writes, None).await?;
  Ok(())
}

/// The changes since a `sync-collection` token's position (RFC 6578), or everything for a first
/// sync. A position from another calendar's future or before the kept deletions is refused
/// (`valid-sync-token`): the tool syncs from scratch.
pub async fn sync(
  state: &AppState,
  calendar: &StoredCalendar,
  maybe_since: Option<u64>,
  maybe_limit: Option<usize>,
) -> Result<SyncAnswer, DavError> {
  let Some(since) = maybe_since else {
    // The position is read before the listing: a write during it is newer than the token.
    let position = state
      .database
      .get_calendar(calendar.id)
      .await?
      .ok_or(DavError::NotFound)?
      .change_seq;
    return Ok(SyncAnswer {
      changed: all_resources(state, calendar).await?,
      removed: Vec::new(),
      position,
      is_truncated: false,
    });
  };
  let limit = maybe_limit
    .and_then(|limit| u32::try_from(limit).ok())
    .unwrap_or(SYNC_ROWS_PER_ANSWER)
    .clamp(1, SYNC_ROWS_PER_ANSWER);
  let changes = state
    .database
    .calendar_changes(calendar.id, since, limit)
    .await?
    .ok_or(DavError::NotFound)?;
  if since > changes.change_seq || since < changes.pruned_seq {
    return Err(DavError::Precondition(DavCondition::ValidSyncToken));
  }
  let is_truncated = changes.objects.len() > to_usize(limit);
  let rows = &changes.objects[..changes.objects.len().min(to_usize(limit))];
  let last = rows.last().map_or(since, |row| row.revision);
  let position = if is_truncated {
    last
  } else {
    last.max(changes.change_seq)
  };
  let mut events: Vec<CalendarEventId> = Vec::new();
  for row in rows {
    if !events.contains(&row.event_id) {
      events.push(row.event_id);
    }
  }
  let changed = resources_of(state, calendar, &events).await?;
  let names = state.database.calendar_object_names(calendar.id, &events).await?;
  let removed = events
    .iter()
    .filter(|event| !changed.iter().any(|resource| resource.event_id == **event))
    .map(|event| resource_name(*event, &names))
    .collect();
  Ok(SyncAnswer {
    changed,
    removed,
    position,
    is_truncated,
  })
}

/// The busy times of the calendar's events inside the range (RFC 4791 §7.10).
pub async fn busy_periods(
  state: &AppState,
  calendar: &StoredCalendar,
  range: &crate::dav::request::TimeRange,
) -> Result<Vec<dav_ical::BusyPeriod>, ApiError> {
  let mut periods = Vec::new();
  for resource in all_resources(state, calendar).await? {
    let parts: Vec<&str> = resource.parts.iter().map(String::as_str).collect();
    periods.extend(dav_ical::busy_periods(&parts, range));
  }
  periods.sort_by_key(|period| (period.start, period.end));
  Ok(periods)
}

/// The calendar as one iCalendar text (a subscribe link): every resource's objects with their zones.
pub async fn whole_calendar(
  state: &AppState,
  calendar: &StoredCalendar,
  now: Timestamp,
) -> Result<String, ApiError> {
  let resources = all_resources(state, calendar).await?;
  let parts: Vec<&str> = resources
    .iter()
    .flat_map(|resource| resource.parts.iter().map(String::as_str))
    .collect();
  Ok(dav_ical::assemble(&parts, now))
}

/// The ETag of a resource whose highest revision is `revision`.
pub fn etag(revision: u64) -> String {
  format!("\"{revision}\"")
}

/// The calendar's sync token as a URI (RFC 6578 §3.2 asks for one).
pub fn sync_token_uri(position: u64) -> String {
  format!("urn:x-teamcraft:calendar-sync:{}", sync_token(position).as_str())
}

/// The position a token names; `None` for anything this server didn't make.
pub fn parse_sync_token_uri(token: &str) -> Option<u64> {
  let inner = token.strip_prefix("urn:x-teamcraft:calendar-sync:")?;
  super::calendars::parse_sync_token(&teamcraft_proto::CalendarSyncToken::new(inner.to_owned()))
}

async fn token_caller(
  state: &AppState,
  secret: &str,
  prefix: &str,
  kind: &CalendarAccessKind,
) -> Result<Option<DavCaller>, ApiError> {
  if !secret.starts_with(prefix) {
    return Ok(None);
  }
  let Some(access) = state
    .database
    .use_calendar_access(&hash_secret_token(secret))
    .await?
  else {
    return Ok(None);
  };
  if access.kind != *kind {
    return Ok(None);
  }
  let Some(user) = state.database.get_user(access.user_id).await? else {
    return Ok(None);
  };
  // A deactivated account's tokens are refused at once (§9.3); the database drops them too.
  if user.is_deactivated || user.is_deleted {
    return Ok(None);
  }
  Ok(Some(DavCaller { user, access }))
}

async fn servable(
  state: &AppState,
  caller: &DavCaller,
  id: CalendarId,
) -> Result<Option<DavCalendar>, ApiError> {
  let is_reached = match &caller.access.reach {
    CalendarAccessReach::AllShared => true,
    CalendarAccessReach::Selected { calendars } => calendars.contains(&id),
    CalendarAccessReach::Unknown => false,
  };
  if !is_reached {
    return Ok(None);
  }
  let Some(calendar) = state.database.get_calendar(id).await? else {
    return Ok(None);
  };
  let is_servable = calendar.protection == CalendarProtection::ServerReadable
    && policy_allows(&state.policy.get().calendar_caldav, &calendar.scope)
    && user_may_use(state, &caller.user, &calendar).await?;
  if !is_servable {
    return Ok(None);
  }
  Ok(Some(dav_calendar(caller, calendar)))
}

/// A servable calendar with the name calendar apps show: a team calendar's plain one, the name the
/// sharing device stored for a personal one.
fn dav_calendar(caller: &DavCaller, calendar: StoredCalendar) -> DavCalendar {
  let display_name = match (&calendar.details, &calendar.maybe_dav_name) {
    (CalendarDetails::Plain { name, .. }, _) if !name.is_empty() => name.clone(),
    (_, Some(name)) => name.clone(),
    _ => FALLBACK_PERSONAL_NAME.to_owned(),
  };
  DavCalendar {
    calendar,
    display_name,
    mode: caller.access.mode.clone(),
  }
}

fn ensure_writable(state: &AppState, caller: &DavCaller, calendar: &DavCalendar) -> Result<(), DavError> {
  if calendar.mode != CalendarAccessMode::ReadWrite {
    return Err(DavError::Precondition(DavCondition::NeedPrivileges));
  }
  if calendar.calendar.is_archived {
    return Err(DavError::Forbidden("the calendar is archived"));
  }
  state.rate_limits.check_user_write(caller.user.id)?;
  Ok(())
}

/// Where a `PUT` goes: the event it names, and the name row to keep when the tool's name or UID
/// isn't the default.
struct Placement {
  event_id: CalendarEventId,
  maybe_name: Option<CalendarObjectName>,
}

/// The event a `PUT` to `name` with `uid` writes (RFC 4791 §5.3.2.1 `no-uid-conflict`: a UID lives
/// in one resource of the calendar, and a resource keeps its UID).
async fn place_resource(
  state: &AppState,
  calendar: &StoredCalendar,
  name: &str,
  uid: &str,
) -> Result<Placement, DavError> {
  let by_name = event_named(state, calendar.id, name).await?;
  let by_uid = event_of_uid(state, calendar.id, uid).await?;
  let event_id = match (by_name, by_uid) {
    (Some(named), Some(owner)) if named != owner => {
      return Err(uid_conflict(state, calendar, owner).await);
    },
    (Some(named), _) => {
      let rows = state
        .database
        .calendar_event_objects(calendar.id, &[named])
        .await?;
      let names = state
        .database
        .calendar_object_names(calendar.id, &[named])
        .await?;
      let stored_uid = names
        .first()
        .map_or_else(|| named.to_string(), |row| row.uid.clone());
      if rows.iter().any(|row| !row.is_deleted) && !same_uid(&stored_uid, uid) {
        return Err(DavError::Precondition(DavCondition::NoUidConflict(
          resource_name(named, &names),
        )));
      }
      named
    },
    (None, Some(owner)) => {
      let rows = state
        .database
        .calendar_event_objects(calendar.id, &[owner])
        .await?;
      if rows.iter().any(|row| !row.is_deleted) {
        return Err(uid_conflict(state, calendar, owner).await);
      }
      owner
    },
    (None, None) => match CalendarEventId::parse(uid) {
      Ok(id) => id,
      Err(_) => CalendarEventId::random(),
    },
  };
  let is_default = name == default_name(event_id) && uid == event_id.to_string();
  Ok(Placement {
    event_id,
    maybe_name: (!is_default).then(|| CalendarObjectName {
      event_id,
      name: name.to_owned(),
      uid: uid.to_owned(),
    }),
  })
}

async fn uid_conflict(state: &AppState, calendar: &StoredCalendar, owner: CalendarEventId) -> DavError {
  match state.database.calendar_object_names(calendar.id, &[owner]).await {
    Ok(names) => DavError::Precondition(DavCondition::NoUidConflict(resource_name(owner, &names))),
    Err(error) => error.into(),
  }
}

/// The event a path segment names: one a tool named so, or `<event id>.ics` of one nobody renamed.
async fn event_named(
  state: &AppState,
  calendar: CalendarId,
  name: &str,
) -> Result<Option<CalendarEventId>, ApiError> {
  if let Some(row) = state
    .database
    .find_calendar_object_name(calendar, Some(name), None)
    .await?
    .filter(|row| row.name == name)
  {
    return Ok(Some(row.event_id));
  }
  let Some(event) = name
    .strip_suffix(".ics")
    .and_then(|stem| CalendarEventId::parse(stem).ok())
    .filter(|event| default_name(*event) == name)
  else {
    return Ok(None);
  };
  let is_renamed = !state
    .database
    .calendar_object_names(calendar, &[event])
    .await?
    .is_empty();
  Ok((!is_renamed).then_some(event))
}

/// The event whose UID this is: a tool's mapped UID, or an event ID used as UID.
async fn event_of_uid(
  state: &AppState,
  calendar: CalendarId,
  uid: &str,
) -> Result<Option<CalendarEventId>, ApiError> {
  if let Some(row) = state
    .database
    .find_calendar_object_name(calendar, None, Some(uid))
    .await?
    .filter(|row| row.uid == uid)
  {
    return Ok(Some(row.event_id));
  }
  let Ok(event) = CalendarEventId::parse(uid) else {
    return Ok(None);
  };
  let rows = state.database.calendar_event_objects(calendar, &[event]).await?;
  Ok((!rows.is_empty()).then_some(event))
}

/// Writes the batch and tells the calendar's readers; the rows written.
async fn store(
  state: &AppState,
  calendar: &StoredCalendar,
  writes: &[ObjectWrite<'_>],
  maybe_name: Option<&CalendarObjectName>,
) -> Result<Vec<StoredCalendarObject>, DavError> {
  match state
    .database
    .write_calendar_objects(calendar.id, writes, maybe_name)
    .await?
  {
    BatchWriteOutcome::Written(written) => {
      if let Some(revision) = written.iter().map(|object| object.revision).max() {
        publish(state, calendar, sync_token(revision), calendar.version).await?;
      }
      Ok(written)
    },
    BatchWriteOutcome::Refused(ObjectWriteOutcome::Conflict { .. }) => {
      Err(DavError::Conflict("the resource changed during the write"))
    },
    BatchWriteOutcome::Refused(ObjectWriteOutcome::Archived) => {
      Err(DavError::Forbidden("the calendar is archived"))
    },
    BatchWriteOutcome::Refused(ObjectWriteOutcome::LimitReached) => Err(DavError::InsufficientStorage),
    BatchWriteOutcome::Refused(_) => Err(DavError::NotFound),
  }
}

fn check_preconditions(
  preconditions: &Preconditions,
  maybe_current: Option<&DavResource>,
) -> Result<(), DavError> {
  if preconditions.is_create_only && maybe_current.is_some() {
    return Err(DavError::PreconditionFailed);
  }
  if let Some(tags) = &preconditions.maybe_if_match {
    let is_met =
      maybe_current.is_some_and(|current| tags.iter().any(|tag| tag == "*" || *tag == current.etag));
    if !is_met {
      return Err(DavError::PreconditionFailed);
    }
  }
  Ok(())
}

/// The resource of one event's rows: its readable live objects, the series first. `None` when none
/// is readable (all deleted, or still sealed after the switch to readable).
fn resource(event_id: CalendarEventId, name: String, rows: &[StoredCalendarObject]) -> Option<DavResource> {
  let mut live: Vec<&StoredCalendarObject> = rows
    .iter()
    .filter(|row| !row.is_deleted && plain_text(row).is_some())
    .collect();
  let first = live.first()?;
  let kind = first.entry_kind.clone();
  live.sort_by(|left, right| left.maybe_occurrence.cmp(&right.maybe_occurrence));
  let revision = rows.iter().map(|row| row.revision).max().unwrap_or(0);
  Some(DavResource {
    event_id,
    name,
    etag: etag(revision),
    kind,
    parts: live
      .iter()
      .filter_map(|row| plain_text(row).map(str::to_owned))
      .collect(),
  })
}

fn plain_text(row: &StoredCalendarObject) -> Option<&str> {
  match &row.maybe_payload {
    Some(CalendarPayload::Plain { ical }) => Some(ical.as_str()),
    _ => None,
  }
}

fn resource_name(event: CalendarEventId, names: &[CalendarObjectName]) -> String {
  names
    .iter()
    .find(|row| row.event_id == event)
    .map_or_else(|| default_name(event), |row| row.name.clone())
}

fn default_name(event: CalendarEventId) -> String {
  format!("{event}.ics")
}

/// UIDs compare exactly; an event ID used as UID in either case.
fn same_uid(stored: &str, uid: &str) -> bool {
  stored == uid
    || CalendarEventId::parse(stored)
      .ok()
      .zip(CalendarEventId::parse(uid).ok())
      .is_some_and(|(left, right)| left == right)
}

fn to_usize(value: u32) -> usize {
  usize::try_from(value).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_policy_decides_which_calendars_may_be_readable() {
    let personal = CalendarScope::Personal(teamcraft_proto::UserId::from_snowflake(
      Snowflake::new(1).unwrap(),
    ));
    let team = CalendarScope::Team(teamcraft_proto::SpaceId::from_snowflake(
      Snowflake::new(2).unwrap(),
    ));
    assert!(policy_allows(&CalendarCaldavPolicy::Allowed, &personal));
    assert!(!policy_allows(
      &CalendarCaldavPolicy::TeamCalendarsOnly,
      &personal
    ));
    assert!(policy_allows(&CalendarCaldavPolicy::TeamCalendarsOnly, &team));
    assert!(policy_allows(
      &CalendarCaldavPolicy::TeamCalendarsOnly,
      &CalendarScope::Workspace
    ));
    assert!(!policy_allows(&CalendarCaldavPolicy::Forbidden, &team));
    assert!(!policy_allows(
      &CalendarCaldavPolicy::Unknown("later".into()),
      &team
    ));
  }

  #[test]
  fn sync_token_uris_round_trip_and_foreign_ones_are_refused() {
    assert_eq!(parse_sync_token_uri(&sync_token_uri(42)), Some(42));
    assert_eq!(parse_sync_token_uri("urn:x-teamcraft:calendar-sync:2.5"), None);
    assert_eq!(parse_sync_token_uri("http://example.com/sync/5"), None);
  }

  #[test]
  fn preconditions_follow_etags() {
    let current = DavResource {
      event_id: CalendarEventId::random(),
      name: "a.ics".into(),
      etag: etag(5),
      kind: CalendarEntryKind::Event,
      parts: Vec::new(),
    };
    let if_match = |tags: &[&str]| Preconditions {
      maybe_if_match: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
      is_create_only: false,
    };
    assert!(check_preconditions(&if_match(&["\"5\""]), Some(&current)).is_ok());
    assert!(check_preconditions(&if_match(&["\"4\""]), Some(&current)).is_err());
    assert!(check_preconditions(&if_match(&["*"]), None).is_err());
    let create = Preconditions {
      maybe_if_match: None,
      is_create_only: true,
    };
    assert!(check_preconditions(&create, None).is_ok());
    assert!(check_preconditions(&create, Some(&current)).is_err());
  }

  #[test]
  fn event_ids_as_uids_compare_in_either_case() {
    assert!(same_uid(
      "0f8fad5b-d9cb-469f-a165-70867728950e",
      "0F8FAD5B-D9CB-469F-A165-70867728950E"
    ));
    assert!(!same_uid("a@example.com", "A@example.com"));
  }
}
