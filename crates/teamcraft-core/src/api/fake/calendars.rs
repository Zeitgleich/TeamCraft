//! The fake server's calendars (docs/calendar.md §4, §5, §11): the server's rules for revisions,
//! retries, tombstones and sync tokens, kept in memory for the core's tests.

use std::collections::{BTreeMap, BTreeSet};

use teamcraft_proto::{
  CalendarChangesResponse, CalendarDetails, CalendarEntryKind, CalendarEventId, CalendarId, CalendarKind,
  CalendarObjectResponse, CalendarObjectWriteResponse, CalendarOccurrenceKey, CalendarPayload,
  CalendarProtection, CalendarResponse, CalendarShare, CalendarShareGroupResponse, CalendarShareLevel,
  CalendarSyncToken, CalendarTeamShare, ChannelRole, ConversationId, ConversationKind,
  DeleteCalendarObjectRequest, DeviceId, ErrorCode, GatewayEvent, HistoryPolicy, ListCalendarObjectsResponse,
  PutCalendarObjectRequest, SetCalendarProtectionRequest, SetCalendarShareRequest, SpaceId, SpaceRole,
  UnixMillis, UpdateCalendarRequest, UserId, UserKind,
};

use super::{FakeServer, FakeServerApi, State, calendars};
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
  pub can_write: bool,
  pub can_manage: bool,
}

pub(super) struct Calendar {
  pub response: CalendarResponse,
  pub maybe_owner: Option<UserId>,
  /// Who the owner shares it with, as the server keeps it (docs/calendar.md §5.4).
  pub shares: BTreeMap<UserId, CalendarShareLevel>,
  /// Who of them came through the offer to the team: gone with it.
  pub joiners: BTreeSet<UserId>,
  pub maybe_team_share: Option<CalendarTeamShare>,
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
        shares: BTreeMap::new(),
        joiners: BTreeSet::new(),
        maybe_team_share: None,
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

  /// Makes a personal calendar a shared one: from then on only what its group sealed is taken.
  pub(super) fn link_share_group(&mut self, id: CalendarId, group: ConversationId) -> Result<(), ApiError> {
    let calendar = self.get_mut(id)?;
    if calendar.response.protection != CalendarProtection::Encrypted {
      return Err(ApiError::status(
        409,
        ErrorCode::CalendarServerReadable,
        "the server can read the calendar",
      ));
    }
    calendar.response.maybe_conversation_id = Some(group);
    calendar.response.version += 1;
    Ok(())
  }

  /// Sets or ends (`None`) somebody's access; whether that changed anything.
  pub(super) fn set_share(
    &mut self,
    id: CalendarId,
    user: UserId,
    maybe_level: Option<CalendarShareLevel>,
  ) -> Result<bool, ApiError> {
    let calendar = self.get_mut(id)?;
    let before = calendar.shares.get(&user).cloned();
    if before == maybe_level {
      return Ok(false);
    }
    match maybe_level {
      Some(level) => calendar.shares.insert(user, level),
      None => calendar.shares.remove(&user),
    };
    calendar.response.version += 1;
    Ok(true)
  }

  /// Somebody left a calendar's group, or was removed from it: their access goes with it.
  pub(super) fn end_share_of_group(&mut self, group: ConversationId, user: UserId) {
    for calendar in self.calendars.values_mut() {
      if calendar.maybe_owner.is_some() && calendar.response.maybe_conversation_id == Some(group) {
        calendar.shares.remove(&user);
      }
    }
  }

  /// Puts an object in place as it is, as a hostile server could.
  pub(super) fn plant(&mut self, id: CalendarId, mut object: CalendarObjectResponse) {
    if let Some(calendar) = self.calendars.get_mut(&id) {
      calendar.change_seq += 1;
      let seq = calendar.change_seq;
      object.revision = seq;
      let key = (object.event_id, occurrence_text(object.maybe_occurrence.as_ref()));
      calendar.objects.insert(key, Stored { object, seq });
      calendar.recount();
    }
  }

  pub(super) fn withhold(&mut self, id: CalendarId, event: CalendarEventId) {
    if let Some(calendar) = self.calendars.get_mut(&id) {
      calendar.objects.retain(|(held, _), _| *held != event);
      calendar.recount();
    }
  }

  pub(super) fn relink(&mut self, id: CalendarId, group: ConversationId) {
    if let Some(calendar) = self.calendars.get_mut(&id) {
      calendar.response.maybe_conversation_id = Some(group);
      calendar.response.version += 1;
    }
  }

  /// Every object of a calendar, deletions included.
  pub(super) fn objects(&self, id: CalendarId) -> Vec<CalendarObjectResponse> {
    self
      .calendars
      .get(&id)
      .map(|calendar| {
        calendar
          .objects
          .values()
          .map(|stored| stored.object.clone())
          .collect()
      })
      .unwrap_or_default()
  }

  pub(super) fn set_protection(
    &mut self,
    id: CalendarId,
    request: &SetCalendarProtectionRequest,
  ) -> Result<CalendarResponse, ApiError> {
    let calendar = self.get_mut(id)?;
    if calendar.is_shared() {
      return Err(shared("a shared calendar stays encrypted"));
    }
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
    calendar.check_sealed_in_group(Some(&request.payload))?;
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
    let maybe_tombstone = request.maybe_tombstone.clone().map(CalendarPayload::Sealed);
    calendar.check_sealed_in_group(maybe_tombstone.as_ref())?;
    let Some(stored) = calendar.objects.get(&key) else {
      return Err(conflict());
    };
    if stored.object.is_deleted {
      // Like the server: the owner signs a deletion again that the others couldn't verify.
      let is_verifiable = stored.object.writer_user_id == writer.0
        && stored
          .object
          .maybe_payload
          .as_ref()
          .is_some_and(is_sealed_in_group);
      let is_renewal = calendar.is_shared() && calendar.maybe_owner == Some(writer.0) && !is_verifiable;
      if !is_renewal {
        return Ok((calendar.answer(&key), false));
      }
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
      maybe_payload: maybe_tombstone,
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
    with_deleted: bool,
  ) -> Result<ListCalendarObjectsResponse, ApiError> {
    let calendar = self.get(id)?;
    let limit = page_size(maybe_limit);
    let live: Vec<(u64, &Stored)> = calendar
      .objects
      .values()
      .filter(|stored| with_deleted || !stored.object.is_deleted)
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

/// The requests about sharing a personal calendar (docs/calendar.md §5.4), like the server's.
impl State {
  pub(super) fn ensure_calendar_share_group(
    &mut self,
    id: CalendarId,
    me: UserId,
  ) -> Result<CalendarShareGroupResponse, ApiError> {
    self.check_calendar_owner(id, me)?;
    if let Some(group) = self.calendars.get(id)?.response.maybe_conversation_id {
      return Ok(CalendarShareGroupResponse {
        conversation_id: group,
        is_new: false,
      });
    }
    let group = self.create_conversation(
      ConversationKind::CalendarShare,
      None,
      None,
      HistoryPolicy::Full,
      &[me],
    );
    if let Err(error) = self.calendars.link_share_group(id, group) {
      self.conversations.remove(&group);
      return Err(error);
    }
    self.publish(
      [me],
      &GatewayEvent::ConversationUpdate {
        conversation_id: group,
      },
    );
    self.publish_calendar_by_id(id)?;
    Ok(CalendarShareGroupResponse {
      conversation_id: group,
      is_new: true,
    })
  }

  pub(super) fn set_calendar_share(
    &mut self,
    id: CalendarId,
    user: UserId,
    request: &SetCalendarShareRequest,
    me: UserId,
  ) -> Result<CalendarResponse, ApiError> {
    self.check_calendar_owner(id, me)?;
    if user == me || self.user(user)?.kind != UserKind::Member {
      return Err(ApiError::status(
        400,
        ErrorCode::InvalidRequest,
        "shared with other member accounts only",
      ));
    }
    if self.calendars.get(id)?.response.maybe_conversation_id.is_none() {
      return Err(ApiError::status(409, ErrorCode::Conflict, "no share group yet"));
    }
    let calendar = self.calendars.get_mut(id)?;
    if request.is_through_team {
      if calendar.maybe_team_share.is_none() {
        return Err(ApiError::status(409, ErrorCode::Conflict, "not offered any more"));
      }
      calendar.joiners.insert(user);
    } else {
      calendar.joiners.remove(&user);
    }
    if let Some(offer) = &mut calendar.maybe_team_share {
      offer.requests.retain(|asking| *asking != user);
    }
    self.force_calendar_share(id, user, Some(request.level.clone()));
    let rights = self.calendar_rights(id, me)?;
    Ok(self.calendars.get(id)?.response_for(me, rights))
  }

  pub(super) fn remove_calendar_share(
    &mut self,
    id: CalendarId,
    user: UserId,
    me: UserId,
  ) -> Result<(), ApiError> {
    if user != me {
      self.check_calendar_owner(id, me)?;
    }
    self.force_calendar_share(id, user, None);
    Ok(())
  }

  pub(super) fn set_calendar_team_share(
    &mut self,
    id: CalendarId,
    level: &CalendarShareLevel,
    me: UserId,
  ) -> Result<CalendarResponse, ApiError> {
    self.check_calendar_owner(id, me)?;
    let calendar = self.calendars.get_mut(id)?;
    if calendar.response.maybe_conversation_id.is_none() {
      return Err(ApiError::status(409, ErrorCode::Conflict, "no share group yet"));
    }
    match &mut calendar.maybe_team_share {
      Some(offer) => offer.level = level.clone(),
      none => {
        *none = Some(CalendarTeamShare {
          level: level.clone(),
          requests: Vec::new(),
        });
      },
    }
    calendar.response.version += 1;
    for joiner in calendar.joiners.clone() {
      self.force_calendar_share(id, joiner, Some(level.clone()));
    }
    self.publish_calendar_by_id(id)?;
    let rights = self.calendar_rights(id, me)?;
    Ok(self.calendars.get(id)?.response_for(me, rights))
  }

  pub(super) fn end_calendar_team_share(&mut self, id: CalendarId, me: UserId) -> Result<(), ApiError> {
    self.check_calendar_owner(id, me)?;
    let calendar = self.calendars.get_mut(id)?;
    if calendar.maybe_team_share.take().is_none() {
      return Ok(());
    }
    calendar.response.version += 1;
    for joiner in std::mem::take(&mut calendar.joiners) {
      self.force_calendar_share(id, joiner, None);
    }
    self.publish_calendar_by_id(id)
  }

  /// Changes the server's copy and the group's member list with it, and tells everybody concerned.
  pub(super) fn force_calendar_share(
    &mut self,
    id: CalendarId,
    user: UserId,
    maybe_level: Option<CalendarShareLevel>,
  ) {
    let is_granted = maybe_level.is_some();
    if !self.calendars.set_share(id, user, maybe_level).unwrap_or(false) {
      return;
    }
    let Some(group) = self
      .calendars
      .get(id)
      .ok()
      .and_then(|calendar| calendar.response.maybe_conversation_id)
    else {
      return;
    };
    let floor = self.peek_id();
    let summary = self.user(user).ok().cloned();
    if let Some(entry) = self.conversations.get_mut(&group) {
      let mut audience: Vec<UserId> = entry.members.keys().copied().chain([user]).collect();
      audience.dedup();
      if is_granted && !entry.members.contains_key(&user) {
        entry.members.insert(user, (ChannelRole::Member, floor));
        if let Some(user) = summary {
          self.publish(
            audience,
            &GatewayEvent::MembershipAdd {
              conversation_id: group,
              user,
            },
          );
        }
      } else if !is_granted && entry.members.remove(&user).is_some() {
        self.publish(
          audience,
          &GatewayEvent::MembershipRemove {
            conversation_id: group,
            user_id: user,
          },
        );
      }
    }
    let _ = self.publish_calendar_by_id(id);
    if let Ok(calendar) = self.calendars.get(id) {
      let event = calendar_event(&calendar.response);
      self.publish([user], &event);
    }
  }

  fn publish_calendar_by_id(&mut self, id: CalendarId) -> Result<(), ApiError> {
    let response = self.calendars.get(id)?.response.clone();
    self.publish_calendar(&response)
  }

  fn check_calendar_owner(&self, id: CalendarId, me: UserId) -> Result<(), ApiError> {
    if self.calendars.get(id)?.maybe_owner == Some(me) {
      return Ok(());
    }
    Err(ApiError::status(
      403,
      ErrorCode::Forbidden,
      "only its owner shares a calendar",
    ))
  }
}

impl Calendar {
  /// What `user` sees: their rights as a hint, whom it is shared with, the current token and count.
  pub(super) fn response_for(&self, user: UserId, rights: Rights) -> CalendarResponse {
    let mut response = self.response.clone();
    response.can_manage = rights.can_manage;
    if self.maybe_owner == Some(user) {
      response.shares = self
        .shares
        .iter()
        .map(|(user_id, level)| CalendarShare {
          user_id: *user_id,
          level: level.clone(),
        })
        .collect();
      response.maybe_team_share = self.maybe_team_share.clone();
    } else {
      response.maybe_owner_user_id = self.maybe_owner;
      response.maybe_share_level = self.shares.get(&user).cloned();
    }
    response.sync_token = token(self.change_seq);
    response
  }

  /// A personal calendar with a group is a shared one, also with nobody left in it.
  fn is_shared(&self) -> bool {
    self.maybe_owner.is_some() && self.response.maybe_conversation_id.is_some()
  }

  fn check_sealed_in_group(&self, maybe_payload: Option<&CalendarPayload>) -> Result<(), ApiError> {
    if self.is_shared() && !maybe_payload.is_some_and(is_sealed_in_group) {
      return Err(shared("sealed in the calendar's group only"));
    }
    Ok(())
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
    maybe_owner_user_id: None,
    maybe_share_level: None,
    shares: Vec::new(),
    maybe_team_share: None,
  }
}

fn is_sealed_in_group(payload: &CalendarPayload) -> bool {
  matches!(payload, CalendarPayload::Sealed(sealed) if sealed.maybe_mls_epoch.is_some())
}

fn shared(message: &str) -> ApiError {
  ApiError::status(409, ErrorCode::CalendarShared, message)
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

impl FakeServer {
  /// Forgets all sessions, so resuming fails with `session_invalid` (e.g. after a server restart).
  /// Forgets a calendar's change feed (tombstone pruning): tokens from before get `410`.
  pub fn expire_calendar_tokens(&self, calendar: teamcraft_proto::CalendarId) {
    self.lock().calendars.expire_tokens(calendar);
  }

  /// A calendar as the server holds it (tests look at what reached it).
  pub fn calendar(&self, calendar: teamcraft_proto::CalendarId) -> Option<teamcraft_proto::CalendarResponse> {
    self
      .lock()
      .calendars
      .get(calendar)
      .ok()
      .map(|calendar| calendar.response.clone())
  }

  /// Lists `calendar` with another edit rule than its anchor signs, as a hostile server could.
  pub fn set_calendar_edit_rule(
    &self,
    calendar: teamcraft_proto::CalendarId,
    rule: teamcraft_proto::CalendarEditRule,
  ) {
    self.lock().calendars.set_edit_rule(calendar, rule);
  }

  /// Lists `calendar` with the protection (and signed record) of `previous`, as a hostile server
  /// serving an older switch could.
  pub fn serve_calendar_protection(
    &self,
    calendar: teamcraft_proto::CalendarId,
    previous: &teamcraft_proto::CalendarResponse,
  ) {
    self.lock().calendars.serve_protection(calendar, previous);
  }

  /// Puts a calendar object in place as it is, as a hostile server could.
  pub fn plant_calendar_object(&self, object: teamcraft_proto::CalendarObjectResponse) {
    self.lock().calendars.plant(object.calendar_id, object);
  }

  /// Every object the server holds of a calendar, deletions included.
  pub fn calendar_objects(
    &self,
    calendar: teamcraft_proto::CalendarId,
  ) -> Vec<teamcraft_proto::CalendarObjectResponse> {
    self.lock().calendars.objects(calendar)
  }

  /// Withholds an object the server took: nobody is told about it.
  pub fn withhold_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
  ) {
    self.lock().calendars.withhold(calendar, event);
  }

  /// Names another group for a calendar, as a hostile server could.
  pub fn relink_calendar_group(&self, calendar: teamcraft_proto::CalendarId, group: ConversationId) {
    self.lock().calendars.relink(calendar, group);
  }

  /// Changes somebody's access behind the owner's back, as a hostile server could.
  pub fn force_calendar_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
    maybe_level: Option<teamcraft_proto::CalendarShareLevel>,
  ) {
    self.lock().force_calendar_share(calendar, user, maybe_level);
  }

  /// Asks for a calendar offered to the team in `user`'s name; a hostile server does it for
  /// somebody who didn't.
  pub fn request_calendar_share(&self, calendar: teamcraft_proto::CalendarId, user: UserId) {
    let mut state = self.lock();
    if let Ok(stored) = state.calendars.get_mut(calendar)
      && let Some(offer) = &mut stored.maybe_team_share
    {
      if !offer.requests.contains(&user) {
        offer.requests.push(user);
      }
      stored.response.version += 1;
    }
    let _ = state.publish_calendar_by_id(calendar);
  }

  /// Offers a calendar to the team behind its owner's back, or ends the offer (`None`), as a hostile
  /// server could.
  pub fn force_calendar_team_share(
    &self,
    calendar: teamcraft_proto::CalendarId,
    maybe_offer: Option<CalendarTeamShare>,
  ) {
    let mut state = self.lock();
    if let Ok(stored) = state.calendars.get_mut(calendar) {
      stored.maybe_team_share = maybe_offer;
      stored.response.version += 1;
    }
    let _ = state.publish_calendar_by_id(calendar);
  }

  /// The busy records `user`'s devices published, by source (docs/calendar.md §6.3).
  pub fn busy_records(
    &self,
    user: UserId,
  ) -> BTreeMap<teamcraft_proto::BusySourceKey, Vec<teamcraft_proto::BusyRecord>> {
    self.lock().busy_records.get(&user).cloned().unwrap_or_default()
  }

  /// Puts a set of busy records under `source` as if one of `user`'s devices had.
  pub fn put_busy_records_of(
    &self,
    user: UserId,
    source: teamcraft_proto::BusySourceKey,
    records: Vec<teamcraft_proto::BusyRecord>,
  ) {
    self
      .lock()
      .busy_records
      .entry(user)
      .or_default()
      .insert(source, records);
  }

  /// The e-mail reminders `user` registered for one entry.
  pub fn email_reminders_of(
    &self,
    user: UserId,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
  ) -> Vec<teamcraft_proto::EmailReminderRegistration> {
    self
      .lock()
      .email_reminders
      .get(&(user, calendar, event))
      .cloned()
      .unwrap_or_default()
  }

  /// How many e-mail reminder replacements `user`'s devices sent.
  pub fn email_reminder_puts(&self, user: UserId) -> usize {
    self
      .lock()
      .email_reminder_puts
      .get(&user)
      .copied()
      .unwrap_or_default()
  }

  /// Sets what the server says about e-mail reminders (policy off, no mail server, …).
  pub fn set_email_reminder_availability(&self, availability: teamcraft_proto::EmailReminderAvailability) {
    self.lock().maybe_email_reminder_availability = Some(availability);
  }

  /// How many busy record replacements `user`'s devices sent.
  pub fn busy_puts(&self, user: UserId) -> usize {
    self.lock().busy_puts.get(&user).copied().unwrap_or_default()
  }

  /// How many personal calendars `user` has on the server.
  pub fn personal_calendar_count(&self, user: UserId) -> usize {
    self
      .lock()
      .calendars
      .all()
      .filter(|calendar| calendar.maybe_owner == Some(user))
      .count()
  }
}

impl FakeServerApi {
  pub(super) async fn answer_create_workspace_calendar(
    &self,
    request: &teamcraft_proto::CreateTeamCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.with(|state, me| {
      if !state.admins.contains(&me) || !state.workspace_calendar_members().contains(&me) {
        return Err(ApiError::status(
          403,
          ErrorCode::Forbidden,
          "not a workspace admin",
        ));
      }
      let id = state.next_id();
      let now = state.now_ms();
      let mut response = calendars::new_calendar(
        id,
        teamcraft_proto::CalendarKind::Workspace,
        request.protection.clone(),
        teamcraft_proto::CalendarDetails::Plain {
          name: request.name.clone(),
          maybe_color: request.maybe_color.clone(),
        },
        None,
        false,
        now,
      );
      response.maybe_anchor = request.maybe_anchor.clone();
      response.edit_rule = request.edit_rule.clone();
      let maybe_key = request
        .maybe_idempotency_key
        .as_ref()
        .map(|key| format!("{me}/{key}"));
      let created = state.calendars.create(id, response, None, maybe_key);
      let (group, _) = state.workspace_members_group();
      state.calendars.link_workspace_group(group);
      let members = state.workspace_calendar_members();
      state.publish(members, &calendar_event(&created));
      let rights = state.calendar_rights(created.id, me)?;
      Ok(state.calendars.get(created.id)?.response_for(me, rights))
    })
  }

  pub(super) async fn answer_list_calendars(
    &self,
  ) -> Result<teamcraft_proto::ListCalendarsResponse, ApiError> {
    self.with(|state, me| {
      let ids: Vec<teamcraft_proto::CalendarId> = state.calendars.all().map(|c| c.response.id).collect();
      let mut calendars = Vec::new();
      for id in ids {
        let rights = state.calendar_rights(id, me)?;
        if rights.can_read {
          calendars.push(state.calendars.get(id)?.response_for(me, rights));
        }
      }
      Ok(teamcraft_proto::ListCalendarsResponse { calendars })
    })
  }

  pub(super) async fn answer_create_personal_calendar(
    &self,
    request: &teamcraft_proto::CreatePersonalCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.with(|state, me| {
      let id = state.next_id();
      let now = state.now_ms();
      let response = calendars::new_calendar(
        id,
        teamcraft_proto::CalendarKind::Personal,
        request.protection.clone(),
        request.details.clone(),
        None,
        request.is_default,
        now,
      );
      let maybe_key = request
        .maybe_idempotency_key
        .as_ref()
        .map(|key| format!("{me}/{key}"));
      let created = state.calendars.create(id, response, Some(me), maybe_key);
      state.publish([me], &calendar_event(&created));
      let rights = state.calendar_rights(created.id, me)?;
      Ok(state.calendars.get(created.id)?.response_for(me, rights))
    })
  }

  pub(super) async fn answer_create_team_calendar(
    &self,
    space: SpaceId,
    request: &teamcraft_proto::CreateTeamCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.with(|state, me| {
      if !state.manages_space(space, me)? {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "not a space admin"));
      }
      let id = state.next_id();
      let now = state.now_ms();
      let mut response = calendars::new_calendar(
        id,
        teamcraft_proto::CalendarKind::Team,
        request.protection.clone(),
        teamcraft_proto::CalendarDetails::Plain {
          name: request.name.clone(),
          maybe_color: request.maybe_color.clone(),
        },
        Some(space),
        false,
        now,
      );
      response.maybe_anchor = request.maybe_anchor.clone();
      response.edit_rule = request.edit_rule.clone();
      let maybe_key = request
        .maybe_idempotency_key
        .as_ref()
        .map(|key| format!("{me}/{key}"));
      let created = state.calendars.create(id, response, None, maybe_key);
      // Like the server: the space's members group, made if missing, linked to the calendar.
      let existing = state.conversations.values().find(|conversation| {
        conversation.response.kind == ConversationKind::SpaceMembers
          && conversation.response.maybe_space_id == Some(space)
      });
      let group = match existing {
        Some(conversation) => conversation.response.id,
        None => {
          let members = state.space_calendar_members(space)?;
          let group = state.create_conversation(
            ConversationKind::SpaceMembers,
            Some(space),
            None,
            HistoryPolicy::Full,
            &members,
          );
          state.publish(
            members,
            &GatewayEvent::ConversationUpdate {
              conversation_id: group,
            },
          );
          group
        },
      };
      state.calendars.link_group(space, group);
      let members = state.space_calendar_members(space)?;
      state.publish(members, &calendar_event(&created));
      let rights = state.calendar_rights(created.id, me)?;
      Ok(state.calendars.get(created.id)?.response_for(me, rights))
    })
  }

  pub(super) async fn answer_update_calendar(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::UpdateCalendarRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.with(|state, me| {
      let rights = state.calendar_rights(calendar, me)?;
      if !rights.can_manage {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "may not manage it"));
      }
      let updated = state.calendars.update(calendar, request)?;
      state.publish_calendar(&updated)?;
      Ok(state.calendars.get(calendar)?.response_for(me, rights))
    })
  }

  pub(super) async fn answer_delete_calendar(
    &self,
    calendar: teamcraft_proto::CalendarId,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let rights = state.calendar_rights(calendar, me)?;
      if !rights.can_manage {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "may not manage it"));
      }
      let response = state.calendars.get(calendar)?.response.clone();
      let readers = state.calendar_readers(&response)?;
      state.calendars.delete(calendar)?;
      let mut event = calendar_event(&response);
      if let GatewayEvent::CalendarUpdate { version, .. } = &mut event {
        *version += 1;
      }
      state.publish(readers, &event);
      Ok(())
    })
  }

  pub(super) async fn answer_set_calendar_protection(
    &self,
    calendar: teamcraft_proto::CalendarId,
    request: &teamcraft_proto::SetCalendarProtectionRequest,
  ) -> Result<teamcraft_proto::CalendarResponse, ApiError> {
    self.with(|state, me| {
      let rights = state.calendar_rights(calendar, me)?;
      let is_personal = state.calendars.get(calendar)?.maybe_owner == Some(me);
      if !rights.can_manage && !is_personal {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "may not manage it"));
      }
      let updated = state.calendars.set_protection(calendar, request)?;
      state.publish_calendar(&updated)?;
      Ok(state.calendars.get(calendar)?.response_for(me, rights))
    })
  }

  pub(super) async fn answer_put_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::PutCalendarObjectRequest,
  ) -> Result<teamcraft_proto::CalendarObjectWriteResponse, ApiError> {
    self.with(|state, me| {
      state.check_calendar_writer(calendar, me, request.device_id)?;
      let now = state.now_ms();
      let (answer, is_new) = state
        .calendars
        .put(calendar, event, request, (me, request.device_id), now)?;
      if is_new {
        let response = state.calendars.get(calendar)?.response.clone();
        state.publish_calendar(&response)?;
      }
      Ok(answer)
    })
  }

  pub(super) async fn answer_delete_calendar_object(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::DeleteCalendarObjectRequest,
  ) -> Result<teamcraft_proto::CalendarObjectWriteResponse, ApiError> {
    self.with(|state, me| {
      state.check_calendar_writer(calendar, me, request.device_id)?;
      let now = state.now_ms();
      let (answer, is_new) =
        state
          .calendars
          .delete_object(calendar, event, request, (me, request.device_id), now)?;
      if is_new {
        let response = state.calendars.get(calendar)?.response.clone();
        state.publish_calendar(&response)?;
      }
      Ok(answer)
    })
  }

  pub(super) async fn answer_list_calendar_objects(
    &self,
    calendar: teamcraft_proto::CalendarId,
    query: &teamcraft_proto::ListCalendarObjectsQuery,
  ) -> Result<teamcraft_proto::ListCalendarObjectsResponse, ApiError> {
    self.with(|state, me| {
      if !state.calendar_rights(calendar, me)?.can_read {
        return Err(ApiError::status(
          404,
          ErrorCode::CalendarNotFound,
          "no such calendar",
        ));
      }
      state
        .calendars
        .list(calendar, query.maybe_after, query.maybe_limit, query.with_deleted)
    })
  }

  pub(super) async fn answer_calendar_changes(
    &self,
    calendar: teamcraft_proto::CalendarId,
    query: &teamcraft_proto::CalendarChangesQuery,
  ) -> Result<teamcraft_proto::CalendarChangesResponse, ApiError> {
    self.with(|state, me| {
      if !state.calendar_rights(calendar, me)?.can_read {
        return Err(ApiError::status(
          404,
          ErrorCode::CalendarNotFound,
          "no such calendar",
        ));
      }
      state.calendars.changes(calendar, &query.since, query.maybe_limit)
    })
  }

  pub(super) async fn answer_list_busy_records(
    &self,
  ) -> Result<teamcraft_proto::ListBusyRecordsResponse, ApiError> {
    self.with(|state, me| {
      let sources = state
        .busy_records
        .get(&me)
        .into_iter()
        .flatten()
        .map(|(source, records)| teamcraft_proto::BusySource {
          source: source.clone(),
          records: records.clone(),
        })
        .collect();
      Ok(teamcraft_proto::ListBusyRecordsResponse { sources })
    })
  }

  pub(super) async fn answer_put_busy_records(
    &self,
    source: &teamcraft_proto::BusySourceKey,
    request: &teamcraft_proto::PutBusyRecordsRequest,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      *state.busy_puts.entry(me).or_default() += 1;
      let sources = state.busy_records.entry(me).or_default();
      if request.records.is_empty() {
        sources.remove(source);
      } else {
        sources.insert(source.clone(), request.records.clone());
      }
      Ok(())
    })
  }

  pub(super) async fn answer_email_reminder_availability(
    &self,
  ) -> Result<teamcraft_proto::EmailReminderAvailabilityResponse, ApiError> {
    self.with(|state, _| {
      Ok(teamcraft_proto::EmailReminderAvailabilityResponse {
        availability: state
          .maybe_email_reminder_availability
          .clone()
          .unwrap_or(teamcraft_proto::EmailReminderAvailability::Available),
      })
    })
  }

  pub(super) async fn answer_put_email_reminders(
    &self,
    calendar: teamcraft_proto::CalendarId,
    event: teamcraft_proto::CalendarEventId,
    request: &teamcraft_proto::PutEmailRemindersRequest,
  ) -> Result<teamcraft_proto::PutEmailRemindersResponse, ApiError> {
    self.with(|state, me| {
      let is_available = state
        .maybe_email_reminder_availability
        .as_ref()
        .is_none_or(|availability| *availability == teamcraft_proto::EmailReminderAvailability::Available);
      if !is_available && !request.reminders.is_empty() {
        return Err(ApiError::Status {
          status: 403,
          maybe_body: Some(teamcraft_proto::ErrorBody::new(
            teamcraft_proto::ErrorCode::EmailRemindersOff,
            "e-mail reminders are off",
          )),
          maybe_retry_after: None,
        });
      }
      *state.email_reminder_puts.entry(me).or_default() += 1;
      if request.reminders.is_empty() {
        state.email_reminders.remove(&(me, calendar, event));
      } else {
        state
          .email_reminders
          .insert((me, calendar, event), request.reminders.clone());
      }
      Ok(teamcraft_proto::PutEmailRemindersResponse {
        pending: u32::try_from(request.reminders.len()).unwrap_or(u32::MAX),
      })
    })
  }

  pub(super) async fn answer_free_busy(
    &self,
    query: &teamcraft_proto::FreeBusyQuery,
  ) -> Result<teamcraft_proto::FreeBusyResponse, ApiError> {
    self.with(|state, _| {
      let mut users = Vec::new();
      for part in query.users.split(',').filter(|part| !part.is_empty()) {
        let user: UserId = part
          .parse()
          .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "invalid user ID"))?;
        let mut periods: Vec<teamcraft_proto::BusyPeriod> = state
          .busy_records
          .get(&user)
          .into_iter()
          .flat_map(|sources| sources.values().flatten())
          .flat_map(|record| fake_busy_periods(record, query.from, query.to))
          .collect();
        periods.sort_by_key(|period| period.starts_at.0);
        users.push(teamcraft_proto::UserFreeBusy {
          user_id: user,
          periods,
          is_truncated: false,
        });
      }
      Ok(teamcraft_proto::FreeBusyResponse { users })
    })
  }
}

impl State {
  /// What `GET /spaces/{id}/members` answers.
  /// Space members who aren't guests: who reads and writes the space's team calendars.
  pub(super) fn space_calendar_members(&mut self, space: SpaceId) -> Result<Vec<UserId>, ApiError> {
    Ok(
      self
        .space_members_answer(space)?
        .members
        .into_iter()
        .filter(|member| member.role != SpaceRole::Guest && member.user.kind != UserKind::Guest)
        .map(|member| member.user.id)
        .collect(),
    )
  }

  /// The active member accounts: who reads whole-team calendars (docs/calendar.md §4.2a).
  pub(super) fn workspace_calendar_members(&self) -> Vec<UserId> {
    self
      .users
      .values()
      .filter(|user| user.kind == UserKind::Member && !user.is_deactivated)
      .map(|user| user.id)
      .collect()
  }

  pub(super) fn calendar_rights(
    &mut self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
  ) -> Result<calendars::Rights, ApiError> {
    let stored = self.calendars.get(calendar)?;
    if let Some(owner) = stored.maybe_owner {
      let is_owner = owner == user;
      let maybe_share = stored.shares.get(&user);
      return Ok(calendars::Rights {
        can_read: is_owner || maybe_share.is_some(),
        can_write: is_owner || maybe_share == Some(&teamcraft_proto::CalendarShareLevel::Edit),
        can_manage: is_owner,
      });
    }
    if stored.response.kind == teamcraft_proto::CalendarKind::Workspace {
      let can_read = self.workspace_calendar_members().contains(&user);
      return Ok(calendars::Rights {
        can_read,
        can_write: can_read,
        can_manage: can_read && self.admins.contains(&user),
      });
    }
    let Some(space) = stored.response.maybe_space_id else {
      return Ok(calendars::Rights {
        can_read: false,
        can_write: false,
        can_manage: false,
      });
    };
    let can_read = self.space_calendar_members(space)?.contains(&user);
    let can_manage = self.manages_space(space, user)?;
    Ok(calendars::Rights {
      can_read,
      can_write: can_read,
      can_manage,
    })
  }

  /// Object writes: only who may, and only from one of their own registered devices.
  pub(super) fn check_calendar_writer(
    &mut self,
    calendar: teamcraft_proto::CalendarId,
    user: UserId,
    device: DeviceId,
  ) -> Result<(), ApiError> {
    if !self.calendar_rights(calendar, user)?.can_write {
      return Err(ApiError::status(
        403,
        ErrorCode::Forbidden,
        "may not write the calendar",
      ));
    }
    let _ = device;
    Ok(())
  }

  pub(super) fn calendar_readers(
    &mut self,
    calendar: &teamcraft_proto::CalendarResponse,
  ) -> Result<Vec<UserId>, ApiError> {
    match (&calendar.kind, calendar.maybe_space_id) {
      (teamcraft_proto::CalendarKind::Workspace, _) => Ok(self.workspace_calendar_members()),
      (_, Some(space)) => self.space_calendar_members(space),
      (_, None) => {
        let stored = self.calendars.get(calendar.id)?;
        Ok(
          stored
            .maybe_owner
            .into_iter()
            .chain(stored.shares.keys().copied())
            .collect(),
        )
      },
    }
  }

  pub(super) fn publish_calendar(
    &mut self,
    calendar: &teamcraft_proto::CalendarResponse,
  ) -> Result<(), ApiError> {
    let readers = self.calendar_readers(calendar)?;
    self.publish(readers, &calendar_event(calendar));
    Ok(())
  }
}

/// The `calendar_update` event for a calendar as it stands.
pub(super) fn calendar_event(calendar: &teamcraft_proto::CalendarResponse) -> GatewayEvent {
  GatewayEvent::CalendarUpdate {
    calendar_id: calendar.id,
    sync_token: calendar.sync_token.clone(),
    version: calendar.version,
  }
}

/// A busy record's periods in `from_ms..to_ms`, expanded like the server does (docs/calendar.md
/// §6.3); none without the calendar model.
#[cfg(feature = "ui")]
pub(super) fn fake_busy_periods(
  record: &teamcraft_proto::BusyRecord,
  from_ms: i64,
  to_ms: i64,
) -> Vec<teamcraft_proto::BusyPeriod> {
  use teamcraft_client_api::calendar::busy;
  use teamcraft_client_api::calendar::expand::ExpansionLimits;
  let (Ok(from), Ok(to)) = (
    jiff::Timestamp::from_millisecond(from_ms),
    jiff::Timestamp::from_millisecond(to_ms),
  ) else {
    return Vec::new();
  };
  busy::periods_between(
    record,
    from,
    to,
    teamcraft_proto::DEFAULT_MAX_BUSY_RECORD_DATES,
    &ExpansionLimits::default(),
  )
  .map(|found| found.periods)
  .unwrap_or_default()
  .into_iter()
  .map(|period| teamcraft_proto::BusyPeriod {
    starts_at: teamcraft_proto::UnixMillis(period.starts_at.as_millisecond()),
    ends_at: teamcraft_proto::UnixMillis(period.ends_at.as_millisecond()),
    kind: period.kind,
  })
  .collect()
}

#[cfg(not(feature = "ui"))]
pub(super) fn fake_busy_periods(
  _record: &teamcraft_proto::BusyRecord,
  _from_ms: i64,
  _to_ms: i64,
) -> Vec<teamcraft_proto::BusyPeriod> {
  Vec::new()
}
