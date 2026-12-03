//! The fake server's calendars (docs/calendar.md §4, §5, §11): the server's rules for revisions,
//! retries, tombstones and sync tokens, kept in memory for the core's tests.

use std::collections::BTreeMap;

use teamcraft_proto::{
  CalendarChangesResponse, CalendarDetails, CalendarEntryKind, CalendarEventId, CalendarId, CalendarKind,
  CalendarObjectResponse, CalendarObjectWriteResponse, CalendarOccurrenceKey, CalendarPayload,
  CalendarProtection, CalendarResponse, CalendarSyncToken, ConversationId, DeleteCalendarObjectRequest,
  DeviceId, ErrorCode, ListCalendarObjectsResponse, PutCalendarObjectRequest, SetCalendarProtectionRequest,
  SpaceId, UnixMillis, UpdateCalendarRequest, UserId,
};

use crate::api::ApiError;

/// Objects per page when a request names no limit (like the server).
const PAGE_SIZE: usize = 200;

/// Every calendar the fake server holds.
#[derive(Default)]
pub(super) struct Calendars {
  calendars: BTreeMap<CalendarId, Calendar>,
  /// Idempotency keys of creates, to the calendar they made.
  created: BTreeMap<String, CalendarId>,
}

/// Who asks: the caller's rights on one calendar, as the fake server's caller worked them out.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rights {
  pub can_read: bool,
  pub can_manage: bool,
}

pub(super) struct Calendar {
  pub response: CalendarResponse,
  pub maybe_owner: Option<UserId>,
  change_seq: u64,
  /// Tokens below this are refused with `calendar_sync_token_expired`.
  pruned_seq: u64,
  objects: BTreeMap<(CalendarEventId, String), Stored>,
}

struct Stored {
  object: CalendarObjectResponse,
  /// The change number of its last write, for the change feed.
  seq: u64,
}

impl Calendars {
  pub(super) fn get(&self, id: CalendarId) -> Result<&Calendar, ApiError> {
    self
      .calendars
      .get(&id)
      .ok_or_else(|| ApiError::status(404, ErrorCode::CalendarNotFound, "no such calendar"))
  }

  /// Lists a calendar's protection as given, as a hostile server could (an older signed switch).
  pub(super) fn serve_protection(&mut self, id: CalendarId, previous: &CalendarResponse) {
    if let Some(calendar) = self.calendars.get_mut(&id) {
      calendar.response.protection = previous.protection.clone();
      calendar.response.protection_counter = previous.protection_counter;
      calendar.response.maybe_protection_record = previous.maybe_protection_record.clone();
    }
  }

  pub(super) fn all(&self) -> impl Iterator<Item = &Calendar> {
    self.calendars.values()
  }

  /// A new calendar, or the one an earlier request with the same key (or the user's default) made.
  pub(super) fn create(
    &mut self,
    id: CalendarId,
    response: CalendarResponse,
    maybe_owner: Option<UserId>,
    maybe_key: Option<String>,
  ) -> CalendarResponse {
    if let Some(existing) = maybe_key.as_ref().and_then(|key| self.created.get(key))
      && let Some(calendar) = self.calendars.get(existing)
    {
      return calendar.response.clone();
    }
    if response.is_default
      && let Some(existing) = self
        .calendars
        .values()
        .find(|calendar| calendar.response.is_default && calendar.maybe_owner == maybe_owner)
    {
      return existing.response.clone();
    }
    if let Some(key) = maybe_key {
      self.created.insert(key, id);
    }
    self.calendars.insert(
      id,
      Calendar {
        response: response.clone(),
        maybe_owner,
        change_seq: 0,
        pruned_seq: 0,
        objects: BTreeMap::new(),
      },
    );
    response
  }

  pub(super) fn update(
    &mut self,
    id: CalendarId,
    request: &UpdateCalendarRequest,
  ) -> Result<CalendarResponse, ApiError> {
    let calendar = self.get_mut(id)?;
    if request.expected_version != calendar.response.version {
      return Err(conflict());
    }
    if let Some(details) = &request.maybe_details {
      calendar.response.details = details.clone();
    }
    if let Some(anchor) = &request.maybe_anchor {
      calendar.response.maybe_anchor = Some(anchor.clone());
    }
    if let Some(rule) = &request.maybe_edit_rule {
      calendar.response.edit_rule = rule.clone();
    }
    if let Some(is_archived) = request.maybe_is_archived {
      calendar.response.is_archived = is_archived;
    }
    calendar.response.version += 1;
    Ok(calendar.response.clone())
  }

  pub(super) fn delete(&mut self, id: CalendarId) -> Result<(), ApiError> {
    if self.get(id)?.response.is_default {
      return Err(ApiError::status(
        409,
        ErrorCode::CalendarIsDefault,
        "the default calendar stays",
      ));
    }
    self.calendars.remove(&id);
    Ok(())
  }

  pub(super) fn set_protection(
    &mut self,
    id: CalendarId,
    request: &SetCalendarProtectionRequest,
  ) -> Result<CalendarResponse, ApiError> {
    let calendar = self.get_mut(id)?;
    let response = &mut calendar.response;
    let is_same = request.counter == response.protection_counter
      && request.protection == response.protection
      && request.maybe_signed_record == response.maybe_protection_record;
    if is_same {
      return Ok(response.clone());
    }
    if request.counter <= response.protection_counter {
      return Err(conflict());
    }
    if response.kind == CalendarKind::Personal && request.maybe_signed_record.is_none() {
      return Err(ApiError::status(
        400,
        ErrorCode::InvalidRequest,
        "a personal switch needs a record",
      ));
    }
    response.protection = request.protection.clone();
    response.protection_counter = request.counter;
    response.maybe_protection_record = request.maybe_signed_record.clone();
    response.version += 1;
    Ok(response.clone())
  }

  /// Sets the members group of the space's team calendars (the server links them on creation).
  pub(super) fn link_group(&mut self, space: SpaceId, conversation: ConversationId) {
    for calendar in self.calendars.values_mut() {
      if calendar.response.maybe_space_id == Some(space) && calendar.response.maybe_conversation_id.is_none()
      {
        calendar.response.maybe_conversation_id = Some(conversation);
      }
    }
  }

  pub(super) fn set_edit_rule(&mut self, id: CalendarId, rule: teamcraft_proto::CalendarEditRule) {
    if let Some(calendar) = self.calendars.get_mut(&id) {
      calendar.response.edit_rule = rule;
      calendar.response.version += 1;
    }
  }

  /// Links the whole-team calendars without a group to the workspace's members group.
  pub(super) fn link_workspace_group(&mut self, conversation: ConversationId) {
    for calendar in self.calendars.values_mut() {
      if calendar.response.kind == CalendarKind::Workspace
        && calendar.response.maybe_conversation_id.is_none()
      {
        calendar.response.maybe_conversation_id = Some(conversation);
      }
    }
  }

  pub(super) fn put(
    &mut self,
    id: CalendarId,
    event: CalendarEventId,
    request: &PutCalendarObjectRequest,
    writer: (UserId, DeviceId),
    now: i64,
  ) -> Result<(CalendarObjectWriteResponse, bool), ApiError> {
    let calendar = self.get_mut(id)?;
    calendar.check_writable()?;
    let form_matches = matches!(
      (&request.payload, &calendar.response.protection),
      (CalendarPayload::Sealed(_), CalendarProtection::Encrypted)
        | (CalendarPayload::Plain { .. }, CalendarProtection::ServerReadable)
    );
    if !form_matches {
      return Err(ApiError::status(
        400,
        ErrorCode::InvalidRequest,
        "the payload's form doesn't match the protection",
      ));
    }
    let key = (event, occurrence_text(request.maybe_occurrence.as_ref()));
    let maybe_stored = calendar.objects.get(&key);
    if let Some(stored) = maybe_stored {
      let is_retry = stored.object.revision > request.base_revision
        && stored.object.writer_device_id == writer.1
        && stored.object.maybe_payload.as_ref() == Some(&request.payload)
        && !stored.object.is_deleted;
      if is_retry {
        return Ok((calendar.answer(&key), false));
      }
    }
    let stored_revision = maybe_stored.map_or(0, |stored| stored.object.revision);
    if stored_revision != request.base_revision {
      return Err(conflict());
    }
    calendar.change_seq += 1;
    let seq = calendar.change_seq;
    let object = CalendarObjectResponse {
      calendar_id: id,
      event_id: event,
      maybe_occurrence: request.maybe_occurrence.clone(),
      entry_kind: request.entry_kind.clone(),
      revision: seq,
      is_deleted: false,
      maybe_payload: Some(request.payload.clone()),
      writer_device_id: writer.1,
      writer_user_id: writer.0,
      updated_at: UnixMillis(now),
    };
    calendar.objects.insert(key.clone(), Stored { object, seq });
    calendar.recount();
    Ok((calendar.answer(&key), true))
  }

  pub(super) fn delete_object(
    &mut self,
    id: CalendarId,
    event: CalendarEventId,
    request: &DeleteCalendarObjectRequest,
    writer: (UserId, DeviceId),
    now: i64,
  ) -> Result<(CalendarObjectWriteResponse, bool), ApiError> {
    let calendar = self.get_mut(id)?;
    calendar.check_writable()?;
    let key = (event, occurrence_text(request.maybe_occurrence.as_ref()));
    let Some(stored) = calendar.objects.get(&key) else {
      return Err(conflict());
    };
    if stored.object.is_deleted {
      return Ok((calendar.answer(&key), false));
    }
    if stored.object.revision != request.base_revision {
      return Err(conflict());
    }
    if calendar.response.protection == CalendarProtection::Encrypted && request.maybe_tombstone.is_none() {
      return Err(ApiError::status(
        400,
        ErrorCode::InvalidRequest,
        "an encrypted calendar needs a signed deletion",
      ));
    }
    calendar.change_seq += 1;
    let seq = calendar.change_seq;
    let entry_kind = stored.object.entry_kind.clone();
    let object = CalendarObjectResponse {
      calendar_id: id,
      event_id: event,
      maybe_occurrence: request.maybe_occurrence.clone(),
      entry_kind,
      revision: seq,
      is_deleted: true,
      maybe_payload: request.maybe_tombstone.clone().map(CalendarPayload::Sealed),
      writer_device_id: writer.1,
      writer_user_id: writer.0,
      updated_at: UnixMillis(now),
    };
    calendar.objects.insert(key.clone(), Stored { object, seq });
    calendar.recount();
    Ok((calendar.answer(&key), true))
  }

  pub(super) fn list(
    &self,
    id: CalendarId,
    maybe_after: Option<u64>,
    maybe_limit: Option<u32>,
  ) -> Result<ListCalendarObjectsResponse, ApiError> {
    let calendar = self.get(id)?;
    let limit = page_size(maybe_limit);
    let live: Vec<(u64, &Stored)> = calendar
      .objects
      .values()
      .filter(|stored| !stored.object.is_deleted)
      .enumerate()
      .map(|(index, stored)| (u64::try_from(index).unwrap_or(u64::MAX) + 1, stored))
      .filter(|(row, _)| maybe_after.is_none_or(|after| *row > after))
      .collect();
    let page: Vec<&(u64, &Stored)> = live.iter().take(limit).collect();
    let maybe_next_after = (live.len() > limit).then(|| page.last().map_or(0, |(row, _)| *row));
    Ok(ListCalendarObjectsResponse {
      objects: page.iter().map(|(_, stored)| stored.object.clone()).collect(),
      sync_token: token(calendar.change_seq),
      maybe_next_after,
    })
  }

  pub(super) fn changes(
    &self,
    id: CalendarId,
    since: &CalendarSyncToken,
    maybe_limit: Option<u32>,
  ) -> Result<CalendarChangesResponse, ApiError> {
    let calendar = self.get(id)?;
    let since_seq = parse_token(since)?;
    if since_seq < calendar.pruned_seq || since_seq > calendar.change_seq {
      return Err(ApiError::status(
        410,
        ErrorCode::CalendarSyncTokenExpired,
        "sync token expired",
      ));
    }
    let limit = page_size(maybe_limit);
    let mut changed: Vec<&Stored> = calendar
      .objects
      .values()
      .filter(|stored| stored.seq > since_seq)
      .collect();
    changed.sort_by_key(|stored| stored.seq);
    let has_more = changed.len() > limit;
    changed.truncate(limit);
    let last = changed.last().map_or(calendar.change_seq, |stored| stored.seq);
    Ok(CalendarChangesResponse {
      changes: changed.iter().map(|stored| stored.object.clone()).collect(),
      sync_token: token(if has_more { last } else { calendar.change_seq }),
      has_more,
    })
  }

  /// Forgets the change feed up to now, as tombstone pruning does: older tokens get `410`.
  pub(super) fn expire_tokens(&mut self, id: CalendarId) {
    if let Some(calendar) = self.calendars.get_mut(&id) {
      calendar.objects.retain(|_, stored| !stored.object.is_deleted);
      calendar.pruned_seq = calendar.change_seq;
    }
  }

  fn get_mut(&mut self, id: CalendarId) -> Result<&mut Calendar, ApiError> {
    self
      .calendars
      .get_mut(&id)
      .ok_or_else(|| ApiError::status(404, ErrorCode::CalendarNotFound, "no such calendar"))
  }
}

impl Calendar {
  /// What the caller sees: its rights as a hint, the current token and count.
  pub(super) fn response_for(&self, rights: Rights) -> CalendarResponse {
    let mut response = self.response.clone();
    response.can_manage = rights.can_manage;
    response.sync_token = token(self.change_seq);
    response
  }

  fn check_writable(&self) -> Result<(), ApiError> {
    if self.response.is_archived {
      return Err(ApiError::status(
        409,
        ErrorCode::CalendarArchived,
        "the calendar is archived",
      ));
    }
    Ok(())
  }

  fn recount(&mut self) {
    let live = self
      .objects
      .values()
      .filter(|stored| !stored.object.is_deleted)
      .count();
    self.response.object_count = u32::try_from(live).unwrap_or(u32::MAX);
    self.response.sync_token = token(self.change_seq);
  }

  fn answer(&self, key: &(CalendarEventId, String)) -> CalendarObjectWriteResponse {
    CalendarObjectWriteResponse {
      object: self
        .objects
        .get(key)
        .map(|stored| stored.object.clone())
        .unwrap_or_else(|| unreachable_object(self.response.id)),
      sync_token: token(self.change_seq),
    }
  }
}

/// A personal calendar's first response.
pub(super) fn new_calendar(
  id: CalendarId,
  kind: CalendarKind,
  protection: CalendarProtection,
  details: CalendarDetails,
  maybe_space_id: Option<SpaceId>,
  is_default: bool,
  now: i64,
) -> CalendarResponse {
  CalendarResponse {
    id,
    kind,
    protection,
    protection_counter: 0,
    maybe_protection_record: None,
    maybe_space_id,
    maybe_conversation_id: None,
    details,
    maybe_anchor: None,
    is_default,
    is_archived: false,
    version: 1,
    sync_token: token(0),
    object_count: 0,
    created_at: UnixMillis(now),
    can_manage: false,
    edit_rule: teamcraft_proto::CalendarEditRule::Everyone,
  }
}

fn occurrence_text(maybe: Option<&CalendarOccurrenceKey>) -> String {
  maybe.map(|key| key.as_str().to_owned()).unwrap_or_default()
}

fn token(seq: u64) -> CalendarSyncToken {
  CalendarSyncToken::new(format!("1.{seq}"))
}

fn parse_token(token: &CalendarSyncToken) -> Result<u64, ApiError> {
  token
    .as_str()
    .strip_prefix("1.")
    .and_then(|seq| seq.parse().ok())
    .ok_or_else(|| ApiError::status(410, ErrorCode::CalendarSyncTokenExpired, "unknown token"))
}

fn page_size(maybe_limit: Option<u32>) -> usize {
  maybe_limit
    .map_or(PAGE_SIZE, |limit| usize::try_from(limit).unwrap_or(PAGE_SIZE))
    .clamp(1, 500)
}

fn conflict() -> ApiError {
  ApiError::status(409, ErrorCode::VersionConflict, "stale revision")
}

/// Never answered: [`Calendar::answer`] is called right after the key was written.
fn unreachable_object(calendar_id: CalendarId) -> CalendarObjectResponse {
  CalendarObjectResponse {
    calendar_id,
    event_id: CalendarEventId::from_bytes([0; 16]),
    maybe_occurrence: None,
    entry_kind: CalendarEntryKind::Event,
    revision: 0,
    is_deleted: true,
    maybe_payload: None,
    writer_device_id: teamcraft_proto::Id::from_snowflake(teamcraft_proto::Snowflake::ZERO),
    writer_user_id: teamcraft_proto::Id::from_snowflake(teamcraft_proto::Snowflake::ZERO),
    updated_at: UnixMillis(0),
  }
}
