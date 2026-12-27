//! Calendars (docs/calendar.md §4, §5, §11): personal calendars of one user and team calendars of a
//! space, their objects with revisions, and sync by token. The server stores what devices sealed
//! (or the iCalendar text of a server-readable calendar) and checks who may read and write, sizes
//! and revisions; it never interprets a sealed payload.
//!
//! Who may do what is decided in one place, [`rights`]: a personal calendar is its owner's alone; a
//! team calendar is read and written by the space's members who are not guests, and managed
//! (renamed, archived, deleted) by those with `manage_space_properties` there (space admins and
//! server admins by default); a whole-team calendar (§4.2a) is read and written by every member
//! account and managed by the workspace's owners and admins. Guests never reach either. A personal
//! calendar its owner shares (§5.4, `calendar_shares`) is also read, or read and written, by the
//! people it is shared with.

use serde_json::json;
use teamcraft_db::{
  CalendarChanges, CalendarScope, CreateCalendarOutcome, Created, NewCalendar, ObjectChange, ObjectPayload,
  ObjectWrite, ObjectWriteOutcome, ProtectionOutcome, ProtectionSwitch, StoredCalendar, StoredCalendarObject,
  StoredDetails, UpdateCalendarOutcome, User,
};
use teamcraft_proto::{
  Base64Bytes, CalendarChangesQuery, CalendarChangesResponse, CalendarDetails, CalendarEditRule,
  CalendarEntryKind, CalendarEventId, CalendarId, CalendarKind, CalendarObjectResponse,
  CalendarObjectWriteResponse, CalendarOccurrenceKey, CalendarPayload, CalendarProtection, CalendarResponse,
  CalendarShare, CalendarShareLevel, CalendarSyncToken, CalendarTeamShare, ConversationId,
  CreatePersonalCalendarRequest, CreateTeamCalendarRequest, DEFAULT_CALENDAR_PAGE_SIZE,
  DeleteCalendarObjectRequest, DeviceId, GatewayEvent, ListCalendarObjectsQuery, ListCalendarObjectsResponse,
  ListCalendarsResponse, MAX_CALENDAR_ACCESS_NAME_CHARS, MAX_CALENDAR_ANCHOR_BYTES, MAX_CALENDAR_PAGE_SIZE,
  MAX_CALENDAR_PROTECTION_RECORD_BYTES, MAX_SEALED_CALENDAR_DETAILS_BYTES, Permission,
  PutCalendarObjectRequest, SealedCalendarPayload, SetCalendarProtectionRequest, SpaceId,
  SpaceMembersGroupResponse, SpaceRole, UpdateCalendarRequest, UserId, UserKind, is_brand_hex_color,
};
use time::OffsetDateTime;

use super::access::{allows, is_guest, is_instance_admin, load_space, space_target};
use super::audit::{self, Target as AuditTarget};
use super::caldav;
use super::convert::unix_millis;
use super::messages::MAX_CONTENT_KEY_ID_BYTES;
use super::{validate_channel_name, validate_name};
use crate::auth::AuthenticatedUser;
use crate::dav::ical as dav_ical;
use crate::error::ApiError;
use crate::state::AppState;

/// The version of the sync token's format: `1.<change number>`. A token of another format is
/// refused like an expired one, so the format can change without old devices going wrong.
const SYNC_TOKEN_PREFIX: &str = "1.";
const NOT_AN_EDITOR: &str = "the calendar is shared with you to read";

/// What the caller may do with one calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CalendarRights {
  /// Read its objects.
  can_use: bool,
  /// Write its objects.
  can_edit: bool,
  /// Rename, recolour, archive and delete it.
  can_manage: bool,
}

/// The caller's personal calendars and the team calendars of their spaces.
pub async fn list_calendars(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<ListCalendarsResponse, ApiError> {
  let stored = state.database.list_calendars_for_user(caller.user.id).await?;
  let mut calendars = Vec::with_capacity(stored.len());
  for calendar in &stored {
    let rights = rights(state, caller, calendar).await?;
    // The query already leaves out what isn't the caller's; this keeps the one rule in charge.
    if rights.can_use {
      calendars.push(response_for(state, caller, calendar, rights).await?);
    }
  }
  Ok(ListCalendarsResponse { calendars })
}

/// Creates a personal calendar of the caller (guests too: their personal calendar stays theirs,
/// docs/calendar.md §9.3).
pub async fn create_personal_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: CreatePersonalCalendarRequest,
) -> Result<CalendarResponse, ApiError> {
  check_protection(&request.protection)?;
  check_caldav_policy(
    state,
    &request.protection,
    &CalendarScope::Personal(caller.user.id),
  )?;
  let details = personal_details(state, &request.details)?;
  let max_calendars = state.settings.get().limits.max_personal_calendars;
  let outcome = state
    .database
    .create_calendar(&NewCalendar {
      id: state.next_id()?,
      scope: CalendarScope::Personal(caller.user.id),
      protection: &request.protection,
      details,
      maybe_anchor: None,
      edit_rule: &CalendarEditRule::Everyone,
      is_default: request.is_default,
      created_by: caller.user.id,
      maybe_idempotency_key: request.maybe_idempotency_key,
      max_calendars,
    })
    .await?;
  created(state, caller, outcome, "calendars", max_calendars).await
}

/// The space's members group (docs/calendar.md §5.2), made now if missing, for a member of the
/// space who isn't a guest: a device that needs it for a team calendar or a space-wide meeting
/// founds its encryption group. Making it links the space's team calendars to it and tells their
/// readers.
pub async fn ensure_space_members_group(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
) -> Result<SpaceMembersGroupResponse, ApiError> {
  load_space(state, caller, space).await?;
  let is_member = matches!(
    state.database.space_role(space, caller.user.id).await?,
    Some(SpaceRole::Member | SpaceRole::SpaceAdmin)
  );
  if is_guest(caller) || !is_member {
    return Err(ApiError::Forbidden(
      "only the space's members have its members group".into(),
    ));
  }
  let created = ensure_group(state, space).await?;
  Ok(SpaceMembersGroupResponse {
    conversation_id: created.id,
    is_new: created.is_new,
  })
}

/// The workspace's members group (docs/calendar.md §4.2a), made now if missing, for a member
/// account: a device that needs it for a whole-team calendar founds its encryption group.
pub async fn ensure_workspace_members_group(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<SpaceMembersGroupResponse, ApiError> {
  if !is_workspace_member(caller) {
    return Err(ApiError::Forbidden(
      "only the workspace's members have its members group".into(),
    ));
  }
  let created = state
    .database
    .ensure_workspace_members_group(state.next_id()?)
    .await?;
  if created.is_new {
    let members = state.database.conversation_member_ids(created.id).await?;
    state.hub.publish(
      members,
      &GatewayEvent::ConversationUpdate {
        conversation_id: created.id,
      },
    );
    for calendar in state.database.list_workspace_calendars().await? {
      announce(state, &calendar).await?;
    }
  }
  Ok(SpaceMembersGroupResponse {
    conversation_id: created.id,
    is_new: created.is_new,
  })
}

/// Makes the space's members group if it is missing; a new one is announced to its members, and the
/// team calendars it was linked to to their readers.
async fn ensure_group(state: &AppState, space: SpaceId) -> Result<Created<ConversationId>, ApiError> {
  let created = state
    .database
    .ensure_space_members_group(space, state.next_id()?)
    .await?;
  if created.is_new {
    let members = state.database.conversation_member_ids(created.id).await?;
    state.hub.publish(
      members,
      &GatewayEvent::ConversationUpdate {
        conversation_id: created.id,
      },
    );
    for calendar in state.database.list_team_calendars(space).await? {
      announce(state, &calendar).await?;
    }
  }
  Ok(created)
}

/// Creates a team calendar in a space: space admins and server admins (`manage_space_properties`).
pub async fn create_team_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
  request: CreateTeamCalendarRequest,
) -> Result<CalendarResponse, ApiError> {
  let access = load_space(state, caller, space).await?;
  if is_guest(caller)
    || !allows(
      state,
      caller,
      &Permission::ManageSpaceProperties,
      &access.target(),
    )
  {
    return Err(ApiError::Forbidden(
      "only space admins create team calendars".into(),
    ));
  }
  if access.view.space.is_archived {
    return Err(ApiError::Conflict("the space is archived".into()));
  }
  check_protection(&request.protection)?;
  check_caldav_policy(state, &request.protection, &CalendarScope::Team(space))?;
  let limits = state.settings.get().limits.clone();
  // Kept byte for byte: the anchor signs it.
  validate_channel_name(&request.name, limits.max_name_length)?;
  check_color(request.maybe_color.as_deref())?;
  check_anchor(request.maybe_anchor.as_ref().map(|anchor| anchor.as_slice()))?;
  check_edit_rule(&request.edit_rule)?;
  // Its encryption group: the space's one members group, linked at creation (docs/calendar.md §5.2).
  ensure_group(state, space).await?;
  let id: CalendarId = state.next_id()?;
  let outcome = state
    .database
    .create_calendar(&NewCalendar {
      id,
      scope: CalendarScope::Team(space),
      protection: &request.protection,
      details: StoredDetails::Plain {
        name: &request.name,
        maybe_color: request.maybe_color.as_deref(),
      },
      maybe_anchor: request.maybe_anchor.as_ref().map(|anchor| anchor.as_slice()),
      edit_rule: &request.edit_rule,
      is_default: false,
      created_by: caller.user.id,
      maybe_idempotency_key: request.maybe_idempotency_key,
      max_calendars: limits.max_team_calendars_per_space,
    })
    .await?;
  if matches!(outcome, CreateCalendarOutcome::Created(_)) {
    audit::record(
      state,
      Some(caller.user.id),
      "team_calendar_created",
      Some(AuditTarget::new("calendar", id)),
      &json!({ "space_id": space.to_string() }),
    )
    .await?;
  }
  created(
    state,
    caller,
    outcome,
    "team calendars in this space",
    limits.max_team_calendars_per_space,
  )
  .await
}

/// Creates a whole-team calendar (docs/calendar.md §4.2a): the workspace's owners and admins.
pub async fn create_workspace_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: CreateTeamCalendarRequest,
) -> Result<CalendarResponse, ApiError> {
  if !is_workspace_member(caller) || !is_instance_admin(caller) {
    return Err(ApiError::Forbidden(
      "only workspace owners and admins create whole-team calendars".into(),
    ));
  }
  check_protection(&request.protection)?;
  check_caldav_policy(state, &request.protection, &CalendarScope::Workspace)?;
  let limits = state.settings.get().limits.clone();
  // Kept byte for byte: the anchor signs it.
  validate_channel_name(&request.name, limits.max_name_length)?;
  check_color(request.maybe_color.as_deref())?;
  check_anchor(request.maybe_anchor.as_ref().map(|anchor| anchor.as_slice()))?;
  check_edit_rule(&request.edit_rule)?;
  // Its encryption group: the workspace's one members group, linked at creation.
  ensure_workspace_members_group(state, caller).await?;
  let id: CalendarId = state.next_id()?;
  let outcome = state
    .database
    .create_calendar(&NewCalendar {
      id,
      scope: CalendarScope::Workspace,
      protection: &request.protection,
      details: StoredDetails::Plain {
        name: &request.name,
        maybe_color: request.maybe_color.as_deref(),
      },
      maybe_anchor: request.maybe_anchor.as_ref().map(|anchor| anchor.as_slice()),
      edit_rule: &request.edit_rule,
      is_default: false,
      created_by: caller.user.id,
      maybe_idempotency_key: request.maybe_idempotency_key,
      max_calendars: limits.max_workspace_calendars,
    })
    .await?;
  if matches!(outcome, CreateCalendarOutcome::Created(_)) {
    audit::record(
      state,
      Some(caller.user.id),
      "workspace_calendar_created",
      Some(AuditTarget::new("calendar", id)),
      &json!({}),
    )
    .await?;
  }
  created(
    state,
    caller,
    outcome,
    "whole-team calendars",
    limits.max_workspace_calendars,
  )
  .await
}

/// Renames, recolours, archives or restores a calendar.
pub async fn update_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  request: UpdateCalendarRequest,
) -> Result<CalendarResponse, ApiError> {
  let calendar = managed_calendar(state, caller, id).await?;
  let maybe_details = match (&calendar.scope, &request.maybe_details) {
    (_, None) => None,
    (
      CalendarScope::Team(_) | CalendarScope::Workspace,
      Some(CalendarDetails::Plain { name, maybe_color }),
    ) => {
      // Kept byte for byte: the anchor signs it.
      validate_channel_name(name, state.settings.get().limits.max_name_length)?;
      check_color(maybe_color.as_deref())?;
      Some(StoredDetails::Plain {
        name,
        maybe_color: maybe_color.as_deref(),
      })
    },
    (CalendarScope::Team(_) | CalendarScope::Workspace, Some(_)) => {
      return Err(ApiError::InvalidRequest(
        "a team calendar's name and colour are plain".into(),
      ));
    },
    (CalendarScope::Personal(_), Some(details)) => {
      let is_sealed_in_group =
        matches!(details, CalendarDetails::Sealed(sealed) if sealed.maybe_mls_epoch.is_some());
      if is_sealed_in_group != calendar.maybe_conversation_id.is_some() {
        return Err(wrong_key(&calendar));
      }
      Some(personal_details(state, details)?)
    },
  };
  if let Some(anchor) = &request.maybe_anchor {
    if matches!(calendar.scope, CalendarScope::Personal(_)) {
      return Err(ApiError::InvalidRequest(
        "only team calendars have an anchor".into(),
      ));
    }
    check_anchor(Some(anchor.as_slice()))?;
  }
  if let Some(rule) = &request.maybe_edit_rule {
    // The rule is the anchor's: it changes only with a new one.
    if request.maybe_anchor.is_none() {
      return Err(ApiError::InvalidRequest(
        "an edit rule changes only with a new anchor".into(),
      ));
    }
    check_edit_rule(rule)?;
  }
  let maybe_dav_name = checked_dav_name(&calendar.scope, request.maybe_dav_name.as_deref())?;
  let changes = CalendarChanges {
    maybe_dav_name: maybe_dav_name.as_deref(),
    maybe_details,
    maybe_anchor: request.maybe_anchor.as_ref().map(|anchor| anchor.as_slice()),
    maybe_edit_rule: request.maybe_edit_rule.as_ref(),
    maybe_is_archived: request.maybe_is_archived,
  };
  match state
    .database
    .update_calendar(id, request.expected_version, &changes)
    .await?
  {
    UpdateCalendarOutcome::Updated(updated) => {
      announce(state, &updated).await?;
      let rights = rights(state, caller, &updated).await?;
      response_for(state, caller, &updated, rights).await
    },
    UpdateCalendarOutcome::VersionConflict { current_version } => {
      Err(ApiError::VersionConflict { current_version })
    },
    UpdateCalendarOutcome::NotFound => Err(ApiError::calendar_not_found()),
  }
}

/// Deletes a calendar with its objects. The default personal calendar stays.
pub async fn delete_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<(), ApiError> {
  let calendar = managed_calendar(state, caller, id).await?;
  if calendar.is_default {
    return Err(ApiError::CalendarIsDefault);
  }
  // docs/calendar.md §9.2: a legal hold keeps calendar objects like messages.
  if super::calendar_admin::is_held(state, &calendar).await? {
    return Err(ApiError::LegalHold);
  }
  let deleted = state
    .database
    .delete_calendar(id)
    .await?
    .ok_or_else(ApiError::calendar_not_found)?;
  let maybe_details = match deleted.scope {
    CalendarScope::Team(space) => Some(("team_calendar_deleted", json!({ "space_id": space.to_string() }))),
    CalendarScope::Workspace => Some(("workspace_calendar_deleted", json!({}))),
    CalendarScope::Personal(_) => None,
  };
  if let Some((action, details)) = maybe_details {
    audit::record(
      state,
      Some(caller.user.id),
      action,
      Some(AuditTarget::new("calendar", id)),
      &details,
    )
    .await?;
  }
  // Devices read the list again and find it gone.
  let gone = StoredCalendar {
    version: deleted.version + 1,
    ..deleted
  };
  announce(state, &gone).await
}

/// Writes an event, task or override if its stored revision is still the request's base.
pub async fn put_calendar_object(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  event_id: CalendarEventId,
  request: PutCalendarObjectRequest,
) -> Result<CalendarObjectWriteResponse, ApiError> {
  let calendar = editable_calendar(state, caller, id).await?;
  check_writer_device(state, caller, request.device_id).await?;
  check_entry_kind(&request.entry_kind)?;
  let payload = object_payload(state, &calendar, &request.payload)?;
  let change = ObjectChange::Put {
    entry_kind: &request.entry_kind,
    payload,
  };
  write_object(
    state,
    caller,
    &calendar,
    event_id,
    request.maybe_occurrence.as_ref(),
    request.device_id,
    request.base_revision,
    change,
  )
  .await
}

/// Deletes an event, task or override (a tombstone) if its stored revision is still the base.
pub async fn delete_calendar_object(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  event_id: CalendarEventId,
  request: DeleteCalendarObjectRequest,
) -> Result<CalendarObjectWriteResponse, ApiError> {
  let calendar = editable_calendar(state, caller, id).await?;
  check_writer_device(state, caller, request.device_id).await?;
  let maybe_tombstone = tombstone(state, &calendar, request.maybe_tombstone.as_ref())?;
  write_object(
    state,
    caller,
    &calendar,
    event_id,
    request.maybe_occurrence.as_ref(),
    request.device_id,
    request.base_revision,
    ObjectChange::Delete { maybe_tombstone },
  )
  .await
}

/// Switches a calendar's protection (docs/calendar.md §5.1). A personal calendar's switch is a
/// record signed by one of the owner's devices with a growing counter; the server keeps it for the
/// other devices and refuses a counter that isn't higher. A team calendar's switch is a commit of
/// its group: this only mirrors it as a hint for listings.
pub async fn set_calendar_protection(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  request: SetCalendarProtectionRequest,
) -> Result<CalendarResponse, ApiError> {
  // Any member of a team or whole-team calendar may mirror a switch (docs/calendar.md §5.1: any
  // vouched member makes it readable); the members' apps judge the signed change in the group, and
  // the audit log names who did it.
  let calendar = editable_calendar(state, caller, id).await?;
  if matches!(calendar.scope, CalendarScope::Personal(owner) if owner != caller.user.id) {
    return Err(ApiError::Forbidden(
      "only the owner decides a personal calendar's protection".into(),
    ));
  }
  check_protection(&request.protection)?;
  check_caldav_policy(state, &request.protection, &calendar.scope)?;
  let maybe_record = request
    .maybe_signed_record
    .as_ref()
    .map(|record| record.as_slice());
  match (&calendar.scope, maybe_record) {
    (CalendarScope::Personal(_), None) => {
      return Err(ApiError::InvalidRequest(
        "a personal calendar's protection switch is a signed record".into(),
      ));
    },
    (CalendarScope::Personal(_), Some(record))
      if record.is_empty() || record.len() > MAX_CALENDAR_PROTECTION_RECORD_BYTES =>
    {
      return Err(ApiError::InvalidRequest(format!(
        "signed_record must be 1 to {MAX_CALENDAR_PROTECTION_RECORD_BYTES} bytes"
      )));
    },
    (CalendarScope::Team(_) | CalendarScope::Workspace, Some(_)) => {
      return Err(ApiError::InvalidRequest(
        "a team calendar's protection is signed in its group, not here".into(),
      ));
    },
    _ => {},
  }
  if i64::try_from(request.counter).is_err() {
    return Err(ApiError::InvalidRequest("counter is out of range".into()));
  }
  let maybe_dav_name = checked_dav_name(&calendar.scope, request.maybe_dav_name.as_deref())?;
  let switch = ProtectionSwitch {
    protection: &request.protection,
    counter: request.counter,
    maybe_record,
    maybe_dav_name: maybe_dav_name.as_deref(),
  };
  match state.database.set_calendar_protection(id, &switch).await? {
    ProtectionOutcome::Switched => {
      // docs/calendar.md §9.1: a team calendar's switch is the space admins' decision, a
      // whole-team calendar's the workspace admins', audited.
      let maybe_details = match calendar.scope {
        CalendarScope::Team(space) => Some(json!({
          "space_id": space.to_string(),
          "protection": request.protection.as_str(),
          "counter": request.counter,
        })),
        CalendarScope::Workspace => Some(json!({
          "protection": request.protection.as_str(),
          "counter": request.counter,
        })),
        CalendarScope::Personal(_) => None,
      };
      if let Some(details) = maybe_details {
        audit::record(
          state,
          Some(caller.user.id),
          "team_calendar_protection_changed",
          Some(AuditTarget::new("calendar", id)),
          &details,
        )
        .await?;
      }
    },
    ProtectionOutcome::Unchanged => {},
    ProtectionOutcome::Stale { current_counter } => {
      return Err(ApiError::VersionConflict {
        current_version: current_counter,
      });
    },
    ProtectionOutcome::Shared => return Err(ApiError::CalendarShared),
    ProtectionOutcome::NotFound => return Err(ApiError::calendar_not_found()),
  }
  let updated = state
    .database
    .get_calendar(id)
    .await?
    .ok_or_else(ApiError::calendar_not_found)?;
  if updated.version != calendar.version {
    announce(state, &updated).await?;
  }
  let rights = rights(state, caller, &updated).await?;
  response_for(state, caller, &updated, rights).await
}

/// The objects changed after a sync token, deletions included.
pub async fn calendar_changes(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  query: &CalendarChangesQuery,
) -> Result<CalendarChangesResponse, ApiError> {
  usable_calendar(state, caller, id).await?;
  let since = parse_sync_token(&query.since).ok_or(ApiError::CalendarSyncTokenExpired)?;
  let limit = page_size(query.maybe_limit);
  let mut changes = state
    .database
    .calendar_changes(id, since, limit)
    .await?
    .ok_or_else(ApiError::calendar_not_found)?;
  // A token from the future (another calendar's, or a database restored from a backup) or from
  // before the kept deletions can't be continued.
  if since > changes.change_seq || since < changes.pruned_seq {
    return Err(ApiError::CalendarSyncTokenExpired);
  }
  let has_more = changes.objects.len() > to_usize(limit);
  changes.objects.truncate(to_usize(limit));
  let last_revision = changes.objects.last().map_or(since, |object| object.revision);
  let position = if has_more {
    last_revision
  } else {
    last_revision.max(changes.change_seq)
  };
  Ok(CalendarChangesResponse {
    changes: changes.objects.iter().map(object_response).collect(),
    sync_token: sync_token(position),
    has_more,
  })
}

/// One page of a full listing of the live objects, on request with the deletions.
pub async fn list_calendar_objects(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
  query: &ListCalendarObjectsQuery,
) -> Result<ListCalendarObjectsResponse, ApiError> {
  usable_calendar(state, caller, id).await?;
  let limit = page_size(query.maybe_limit);
  let mut page = state
    .database
    .list_calendar_objects(id, query.maybe_after.unwrap_or(0), limit, query.with_deleted)
    .await?
    .ok_or_else(ApiError::calendar_not_found)?;
  let has_more = page.objects.len() > to_usize(limit);
  page.objects.truncate(to_usize(limit));
  let maybe_next_after = page
    .objects
    .last()
    .filter(|_| has_more)
    .map(|object| object.row_id);
  Ok(ListCalendarObjectsResponse {
    objects: page.objects.iter().map(object_response).collect(),
    sync_token: sync_token(page.change_seq),
    maybe_next_after,
  })
}

/// Removes tombstones past `calendar_tombstone_retention_days` (housekeeping, never a request).
pub async fn prune_tombstones(state: &AppState, now: OffsetDateTime) -> Result<u64, ApiError> {
  let days = state.settings.get().limits.calendar_tombstone_retention_days;
  let before = now - time::Duration::days(i64::from(days));
  Ok(state.database.prune_calendar_tombstones(before).await?)
}

/// The name calendar apps show for a personal calendar shared with them (docs/calendar.md §7.2),
/// checked like a name; other calendars' names are plain already, so theirs is dropped.
fn checked_dav_name(scope: &CalendarScope, maybe_name: Option<&str>) -> Result<Option<String>, ApiError> {
  match (scope, maybe_name) {
    (CalendarScope::Personal(_), Some(name)) => Ok(Some(validate_name(
      name,
      "dav_name",
      MAX_CALENDAR_ACCESS_NAME_CHARS,
    )?)),
    _ => Ok(None),
  }
}

/// Whether `user` may give the calendar's contents to the server or an app (CalDAV tokens, e-mail
/// reminders; they carry the account, not a role): its owner (personal), or a member of the space who
/// isn't a guest (team). Not somebody a personal calendar is shared with (§5.4).
pub(crate) async fn user_may_use(
  state: &AppState,
  user: &User,
  calendar: &StoredCalendar,
) -> Result<bool, ApiError> {
  Ok(match calendar.scope {
    CalendarScope::Personal(owner) => owner == user.id,
    CalendarScope::Team(_) if user.kind == UserKind::Guest => false,
    CalendarScope::Team(space) => matches!(
      state.database.space_role(space, user.id).await?,
      Some(SpaceRole::Member | SpaceRole::SpaceAdmin)
    ),
    // Every member account (docs/calendar.md §4.2a): no guests, no bots.
    CalendarScope::Workspace => user.kind == UserKind::Member,
  })
}

/// What the caller may do with the calendar: the one rule of docs/calendar.md §4.1, §4.2.
pub(super) async fn rights(
  state: &AppState,
  caller: &AuthenticatedUser,
  calendar: &StoredCalendar,
) -> Result<CalendarRights, ApiError> {
  match calendar.scope {
    CalendarScope::Personal(owner) => {
      let is_owner = owner == caller.user.id;
      // Shared with them (§5.4): the rows end with the account, a guest never has one.
      let maybe_share = if is_owner || is_guest(caller) {
        None
      } else {
        state
          .database
          .calendar_share_level(calendar.id, caller.user.id)
          .await?
      };
      Ok(CalendarRights {
        can_use: is_owner || maybe_share.is_some(),
        can_edit: is_owner || maybe_share == Some(CalendarShareLevel::Edit),
        can_manage: is_owner,
      })
    },
    CalendarScope::Team(space) => {
      if is_guest(caller) {
        return Ok(CalendarRights {
          can_use: false,
          can_edit: false,
          can_manage: false,
        });
      }
      let maybe_role = state.database.space_role(space, caller.user.id).await?;
      let is_member = user_may_use(state, &caller.user, calendar).await?;
      let can_manage = allows(
        state,
        caller,
        &Permission::ManageSpaceProperties,
        &space_target(Some(space), maybe_role.clone()),
      ) && (is_member || maybe_role.is_none());
      Ok(CalendarRights {
        can_use: is_member,
        can_edit: is_member,
        can_manage,
      })
    },
    CalendarScope::Workspace => {
      let is_member = is_workspace_member(caller);
      Ok(CalendarRights {
        can_use: is_member,
        can_edit: is_member,
        can_manage: is_member && is_instance_admin(caller),
      })
    },
  }
}

/// A member account that isn't a guest by its role either: who reads whole-team calendars.
pub(super) fn is_workspace_member(caller: &AuthenticatedUser) -> bool {
  caller.user.kind == UserKind::Member && !is_guest(caller)
}

/// A calendar the caller may read and write; one they don't know of is not found.
pub(crate) async fn usable_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<StoredCalendar, ApiError> {
  let calendar = state
    .database
    .get_calendar(id)
    .await?
    .ok_or_else(ApiError::calendar_not_found)?;
  let rights = rights(state, caller, &calendar).await?;
  match rights {
    CalendarRights { can_use: true, .. } => Ok(calendar),
    // A server admin outside the space manages it, but reads nothing (admin.md §2).
    CalendarRights { can_manage: true, .. } => Err(ApiError::Forbidden(
      "only members of the space use its calendars".into(),
    )),
    _ => Err(ApiError::calendar_not_found()),
  }
}

/// A calendar the caller may write objects of. The database checks a personal calendar's share again
/// under the calendar's lock.
async fn editable_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<StoredCalendar, ApiError> {
  let calendar = usable_calendar(state, caller, id).await?;
  if rights(state, caller, &calendar).await?.can_edit {
    Ok(calendar)
  } else {
    Err(ApiError::Forbidden(NOT_AN_EDITOR.into()))
  }
}

/// A calendar the caller may rename, archive and delete.
pub(super) async fn managed_calendar(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: CalendarId,
) -> Result<StoredCalendar, ApiError> {
  let calendar = state
    .database
    .get_calendar(id)
    .await?
    .ok_or_else(ApiError::calendar_not_found)?;
  match rights(state, caller, &calendar).await? {
    CalendarRights { can_manage: true, .. } => Ok(calendar),
    CalendarRights { can_use: true, .. } => {
      Err(ApiError::Forbidden("only admins manage this calendar".into()))
    },
    _ => Err(ApiError::calendar_not_found()),
  }
}

async fn created(
  state: &AppState,
  caller: &AuthenticatedUser,
  outcome: CreateCalendarOutcome,
  what: &'static str,
  max: u32,
) -> Result<CalendarResponse, ApiError> {
  let calendar = match outcome {
    CreateCalendarOutcome::Created(calendar) => {
      announce(state, &calendar).await?;
      calendar
    },
    CreateCalendarOutcome::Existing(calendar) => calendar,
    CreateCalendarOutcome::LimitReached => return Err(ApiError::CalendarLimit { what, max }),
  };
  let rights = rights(state, caller, &calendar).await?;
  if !rights.can_use && !rights.can_manage {
    // An idempotency key of the caller can only name the caller's own creation.
    return Err(ApiError::calendar_not_found());
  }
  response_for(state, caller, &calendar, rights).await
}

#[allow(clippy::too_many_arguments)]
async fn write_object(
  state: &AppState,
  caller: &AuthenticatedUser,
  calendar: &StoredCalendar,
  event_id: CalendarEventId,
  maybe_occurrence: Option<&CalendarOccurrenceKey>,
  device: DeviceId,
  base_revision: u64,
  change: ObjectChange<'_>,
) -> Result<CalendarObjectWriteResponse, ApiError> {
  // Revisions are positive 64-bit integers in the database; a larger base matches nothing.
  if i64::try_from(base_revision).is_err() {
    return Err(ApiError::InvalidRequest("base_revision is out of range".into()));
  }
  let outcome = state
    .database
    .write_calendar_object(&ObjectWrite {
      calendar_id: calendar.id,
      event_id,
      maybe_occurrence,
      base_revision,
      change,
      writer_user_id: caller.user.id,
      writer_device_id: device,
      max_objects: state.settings.get().limits.max_events_per_calendar,
    })
    .await?;
  match outcome {
    ObjectWriteOutcome::Written(object) => {
      let token = sync_token(object.revision);
      publish(state, calendar, token.clone(), calendar.version).await?;
      Ok(CalendarObjectWriteResponse {
        object: object_response(&object),
        sync_token: token,
      })
    },
    ObjectWriteOutcome::Unchanged(object) => Ok(CalendarObjectWriteResponse {
      object: object_response(&object),
      sync_token: sync_token(object.revision),
    }),
    ObjectWriteOutcome::Conflict { current_revision } => Err(ApiError::VersionConflict {
      current_version: current_revision,
    }),
    ObjectWriteOutcome::WrongKey => Err(wrong_key(calendar)),
    ObjectWriteOutcome::NotAnEditor => Err(ApiError::Forbidden(NOT_AN_EDITOR.into())),
    ObjectWriteOutcome::Archived => Err(ApiError::CalendarArchived),
    ObjectWriteOutcome::LimitReached => Err(ApiError::CalendarLimit {
      what: "objects in this calendar",
      max: state.settings.get().limits.max_events_per_calendar,
    }),
    ObjectWriteOutcome::CalendarGone => Err(ApiError::calendar_not_found()),
  }
}

/// Tells the calendar's readers' devices that it changed.
pub(super) async fn announce(state: &AppState, calendar: &StoredCalendar) -> Result<(), ApiError> {
  publish(state, calendar, sync_token(calendar.change_seq), calendar.version).await
}

pub(crate) async fn publish(
  state: &AppState,
  calendar: &StoredCalendar,
  sync_token: CalendarSyncToken,
  version: u64,
) -> Result<(), ApiError> {
  let audience = audience(state, calendar).await?;
  state.hub.publish(
    audience,
    &GatewayEvent::CalendarUpdate {
      calendar_id: calendar.id,
      sync_token,
      version,
    },
  );
  Ok(())
}

/// Who reads the calendar: its owner and the people it is shared with, or the space's members who are not guests.
async fn audience(state: &AppState, calendar: &StoredCalendar) -> Result<Vec<UserId>, ApiError> {
  Ok(match calendar.scope {
    CalendarScope::Personal(owner) => {
      let mut audience = vec![owner];
      if calendar.maybe_conversation_id.is_some() {
        let shares = state.database.calendar_shares(calendar.id).await?;
        audience.extend(shares.into_iter().map(|share| share.user_id));
      }
      audience
    },
    CalendarScope::Team(space) => state
      .database
      .list_space_members(space)
      .await?
      .into_iter()
      .filter(|member| matches!(member.role, SpaceRole::Member | SpaceRole::SpaceAdmin))
      .filter(|member| member.user.kind != UserKind::Guest)
      .map(|member| member.user.id)
      .collect(),
    CalendarScope::Workspace => state.database.active_member_ids().await?,
  })
}

/// What a write in the wrong form runs into: a shared personal calendar takes only what is sealed in
/// its group, another one nothing that is.
fn wrong_key(calendar: &StoredCalendar) -> ApiError {
  if calendar.maybe_conversation_id.is_some() {
    ApiError::CalendarShared
  } else {
    ApiError::InvalidRequest("a personal calendar that isn't shared has no group to seal in".into())
  }
}

async fn check_writer_device(
  state: &AppState,
  caller: &AuthenticatedUser,
  device: DeviceId,
) -> Result<(), ApiError> {
  if state.database.is_active_device_of(caller.user.id, device).await? {
    Ok(())
  } else {
    Err(ApiError::Forbidden(
      "device_id is not an active device of the caller".into(),
    ))
  }
}

fn check_protection(protection: &CalendarProtection) -> Result<(), ApiError> {
  match protection {
    CalendarProtection::Encrypted | CalendarProtection::ServerReadable => Ok(()),
    CalendarProtection::Unknown(other) => Err(ApiError::InvalidRequest(format!(
      "unknown calendar protection {other}"
    ))),
  }
}

/// The signed instance rule (§5.1, D3): the server refuses to hold plaintext the policy forbids,
/// whatever a device signed.
fn check_caldav_policy(
  state: &AppState,
  protection: &CalendarProtection,
  scope: &CalendarScope,
) -> Result<(), ApiError> {
  if *protection == CalendarProtection::ServerReadable
    && !caldav::policy_allows(&state.policy.get().calendar_caldav, scope)
  {
    return Err(ApiError::CaldavNotAllowed(
      "the workspace policy doesn't allow this calendar to be readable by the server".into(),
    ));
  }
  Ok(())
}

fn check_edit_rule(rule: &CalendarEditRule) -> Result<(), ApiError> {
  match rule {
    CalendarEditRule::Everyone | CalendarEditRule::CreatorAndAdmins => Ok(()),
    CalendarEditRule::Unknown(other) => Err(ApiError::InvalidRequest(format!("unknown edit rule {other}"))),
  }
}

fn check_entry_kind(kind: &CalendarEntryKind) -> Result<(), ApiError> {
  match kind {
    CalendarEntryKind::Event | CalendarEntryKind::Task => Ok(()),
    CalendarEntryKind::Unknown(other) => Err(ApiError::InvalidRequest(format!("unknown entry kind {other}"))),
  }
}

fn check_color(maybe_color: Option<&str>) -> Result<(), ApiError> {
  match maybe_color {
    Some(color) if !is_brand_hex_color(color) => Err(ApiError::InvalidRequest(
      "color must be a hex colour like #3366cc".into(),
    )),
    _ => Ok(()),
  }
}

fn check_anchor(maybe_anchor: Option<&[u8]>) -> Result<(), ApiError> {
  match maybe_anchor {
    Some(anchor) if anchor.is_empty() || anchor.len() > MAX_CALENDAR_ANCHOR_BYTES => Err(
      ApiError::InvalidRequest(format!("anchor must be 1 to {MAX_CALENDAR_ANCHOR_BYTES} bytes")),
    ),
    _ => Ok(()),
  }
}

fn check_sealed(sealed: &SealedCalendarPayload, max_bytes: u64, what: &str) -> Result<(), ApiError> {
  if sealed.content_key_id.is_empty() || sealed.content_key_id.len() > MAX_CONTENT_KEY_ID_BYTES {
    return Err(ApiError::InvalidRequest(format!(
      "content_key_id must be 1 to {MAX_CONTENT_KEY_ID_BYTES} bytes"
    )));
  }
  if sealed.ciphertext.is_empty() {
    return Err(ApiError::InvalidRequest(format!("{what} is empty")));
  }
  if u64::try_from(sealed.ciphertext.len()).unwrap_or(u64::MAX) > max_bytes {
    return Err(ApiError::PayloadTooLarge(format!(
      "{what} is larger than {max_bytes} bytes"
    )));
  }
  if sealed
    .maybe_mls_epoch
    .is_some_and(|epoch| i64::try_from(epoch).is_err())
  {
    return Err(ApiError::InvalidRequest("mls_epoch is out of range".into()));
  }
  Ok(())
}

/// A personal calendar's details: a plain name (trimmed, as other names; empty for the apps' own
/// word) or sealed ones.
fn personal_details<'a>(
  state: &AppState,
  details: &'a CalendarDetails,
) -> Result<StoredDetails<'a>, ApiError> {
  match details {
    CalendarDetails::Plain { name, maybe_color } => {
      let max_chars = state.settings.get().limits.max_name_length;
      // Empty: the apps show their own word for it (the default calendar, §4.1, whose name each
      // device shows in its language) or keep the real name in sealed details later.
      if !name.is_empty() && validate_name(name, "calendar name", max_chars)? != *name {
        return Err(ApiError::InvalidRequest(
          "calendar name must not start or end with spaces".into(),
        ));
      }
      check_color(maybe_color.as_deref())?;
      Ok(StoredDetails::Plain {
        name,
        maybe_color: maybe_color.as_deref(),
      })
    },
    CalendarDetails::Sealed(sealed) => {
      check_sealed(
        sealed,
        MAX_SEALED_CALENDAR_DETAILS_BYTES as u64,
        "sealed calendar details",
      )?;
      Ok(StoredDetails::Sealed(sealed))
    },
    CalendarDetails::Unknown => Err(ApiError::InvalidRequest("unknown calendar details form".into())),
  }
}

/// The signed deletion of a tombstone: required for an encrypted calendar (§5.2), optional for a
/// server-readable one, whose tools can't sign.
fn tombstone<'a>(
  state: &AppState,
  calendar: &StoredCalendar,
  maybe_tombstone: Option<&'a SealedCalendarPayload>,
) -> Result<Option<ObjectPayload<'a>>, ApiError> {
  match (&calendar.protection, maybe_tombstone) {
    (CalendarProtection::Encrypted, None) => Err(ApiError::InvalidRequest(
      "deleting from an encrypted calendar takes a signed tombstone".into(),
    )),
    (_, Some(sealed)) => {
      check_sealed(
        sealed,
        state.settings.get().limits.max_calendar_payload_bytes,
        "tombstone",
      )?;
      Ok(Some(ObjectPayload::Sealed(sealed)))
    },
    (_, None) => Ok(None),
  }
}

/// The payload in the form the calendar's protection asks for, within the size limit.
fn object_payload<'a>(
  state: &AppState,
  calendar: &StoredCalendar,
  payload: &'a CalendarPayload,
) -> Result<ObjectPayload<'a>, ApiError> {
  let max_bytes = state.settings.get().limits.max_calendar_payload_bytes;
  match (&calendar.protection, payload) {
    (CalendarProtection::Encrypted, CalendarPayload::Sealed(sealed)) => {
      check_sealed(sealed, max_bytes, "payload")?;
      Ok(ObjectPayload::Sealed(sealed))
    },
    (CalendarProtection::ServerReadable, CalendarPayload::Plain { ical }) => {
      if ical.as_str().is_empty() {
        return Err(ApiError::InvalidRequest("ical is empty".into()));
      }
      if u64::try_from(ical.as_str().len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(ApiError::PayloadTooLarge(format!(
          "ical is larger than {max_bytes} bytes"
        )));
      }
      // The checks a CalDAV tool's object goes through (§7.1), so readers get no less from apps.
      let limits = dav_ical::put_limits(usize::try_from(max_bytes).unwrap_or(usize::MAX));
      dav_ical::split_resource(ical.as_str(), &limits)
        .map_err(|error| ApiError::InvalidRequest(format!("ical: {error}")))?;
      Ok(ObjectPayload::Plain(ical))
    },
    (CalendarProtection::Encrypted, _) => Err(ApiError::InvalidRequest(
      "an encrypted calendar takes sealed payloads only".into(),
    )),
    (_, _) => Err(ApiError::InvalidRequest(
      "a server-readable calendar takes plain iCalendar payloads only".into(),
    )),
  }
}

/// The calendar as `caller` sees it, with who a personal one is shared with (its owner) or what the
/// caller may do with it (somebody it is shared with).
pub(super) async fn response_for(
  state: &AppState,
  caller: &AuthenticatedUser,
  calendar: &StoredCalendar,
  rights: CalendarRights,
) -> Result<CalendarResponse, ApiError> {
  let mut response = calendar_response(calendar, rights);
  match calendar.scope {
    CalendarScope::Personal(owner) if owner != caller.user.id => {
      response.maybe_owner_user_id = Some(owner);
      response.maybe_share_level = Some(if rights.can_edit {
        CalendarShareLevel::Edit
      } else {
        CalendarShareLevel::Read
      });
    },
    CalendarScope::Personal(_) if calendar.maybe_conversation_id.is_some() => {
      response.shares = state
        .database
        .calendar_shares(calendar.id)
        .await?
        .into_iter()
        .map(|share| CalendarShare {
          user_id: share.user_id,
          level: share.level,
        })
        .collect();
      response.maybe_team_share = state
        .database
        .calendar_team_share(calendar.id)
        .await?
        .map(|offer| CalendarTeamShare {
          level: offer.level,
          requests: offer.requests,
        });
    },
    _ => {},
  }
  Ok(response)
}

fn calendar_response(calendar: &StoredCalendar, rights: CalendarRights) -> CalendarResponse {
  let (kind, maybe_space_id) = match calendar.scope {
    CalendarScope::Personal(_) => (CalendarKind::Personal, None),
    CalendarScope::Team(space) => (CalendarKind::Team, Some(space)),
    CalendarScope::Workspace => (CalendarKind::Workspace, None),
  };
  CalendarResponse {
    id: calendar.id,
    kind,
    protection: calendar.protection.clone(),
    protection_counter: calendar.protection_counter,
    maybe_protection_record: calendar.maybe_protection_record.clone().map(Base64Bytes::new),
    maybe_space_id,
    maybe_conversation_id: calendar.maybe_conversation_id,
    details: calendar.details.clone(),
    maybe_anchor: calendar.maybe_anchor.clone().map(Base64Bytes::new),
    edit_rule: calendar.edit_rule.clone(),
    is_default: calendar.is_default,
    is_archived: calendar.is_archived,
    version: calendar.version,
    sync_token: sync_token(calendar.change_seq),
    object_count: calendar.object_count,
    created_at: unix_millis(calendar.created_at),
    can_manage: rights.can_manage,
    maybe_owner_user_id: None,
    maybe_share_level: None,
    shares: Vec::new(),
    maybe_team_share: None,
  }
}

fn object_response(object: &StoredCalendarObject) -> CalendarObjectResponse {
  CalendarObjectResponse {
    calendar_id: object.calendar_id,
    event_id: object.event_id,
    maybe_occurrence: object.maybe_occurrence.clone(),
    entry_kind: object.entry_kind.clone(),
    revision: object.revision,
    is_deleted: object.is_deleted,
    maybe_payload: object.maybe_payload.clone(),
    writer_device_id: object.writer_device_id,
    writer_user_id: object.writer_user_id,
    updated_at: unix_millis(object.updated_at),
  }
}

pub(crate) fn sync_token(position: u64) -> CalendarSyncToken {
  CalendarSyncToken::new(format!("{SYNC_TOKEN_PREFIX}{position}"))
}

/// The change number a token stands for; `None` for anything this server didn't make.
pub(crate) fn parse_sync_token(token: &CalendarSyncToken) -> Option<u64> {
  let digits = token.as_str().strip_prefix(SYNC_TOKEN_PREFIX)?;
  if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
    return None;
  }
  digits
    .parse()
    .ok()
    .filter(|position| i64::try_from(*position).is_ok())
}

fn page_size(maybe_limit: Option<u32>) -> u32 {
  maybe_limit
    .unwrap_or(DEFAULT_CALENDAR_PAGE_SIZE)
    .clamp(1, MAX_CALENDAR_PAGE_SIZE)
}

fn to_usize(value: u32) -> usize {
  usize::try_from(value).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_sync_token_round_trips() {
    for position in [0, 1, 42, i64::MAX as u64] {
      assert_eq!(parse_sync_token(&sync_token(position)), Some(position));
    }
  }

  #[test]
  fn foreign_or_malformed_sync_tokens_are_refused() {
    for token in [
      "",
      "1.",
      "2.5",
      "1.-1",
      "1.+5",
      "1.5x",
      "1. 5",
      "5",
      "1.99999999999999999999",
      "1.9223372036854775808",
    ] {
      assert_eq!(
        parse_sync_token(&CalendarSyncToken::new(token.into())),
        None,
        "{token:?}"
      );
    }
  }

  #[test]
  fn page_sizes_are_bounded() {
    assert_eq!(page_size(None), DEFAULT_CALENDAR_PAGE_SIZE);
    assert_eq!(page_size(Some(0)), 1);
    assert_eq!(page_size(Some(10_000)), MAX_CALENDAR_PAGE_SIZE);
  }

  #[test]
  fn colours_and_anchors_are_checked() {
    assert!(check_color(None).is_ok());
    assert!(check_color(Some("#3366cc")).is_ok());
    assert!(check_color(Some("blue")).is_err());
    assert!(check_anchor(Some(&[])).is_err());
    assert!(check_anchor(Some(&vec![1; MAX_CALENDAR_ANCHOR_BYTES + 1])).is_err());
    assert!(check_anchor(Some(&[1])).is_ok());
  }

  #[test]
  fn unknown_wire_values_are_refused() {
    assert!(check_protection(&CalendarProtection::Unknown("split".into())).is_err());
    assert!(check_entry_kind(&CalendarEntryKind::Unknown("journal".into())).is_err());
  }
}
