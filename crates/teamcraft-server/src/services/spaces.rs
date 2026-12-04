use std::collections::HashMap;

use serde_json::json;
use teamcraft_db::{
  ExpiryChange, NewSpace, NewSpaceMember, SpaceChanges, SpaceChannelCounts, SpaceDeletionSignature,
  SpaceLeft, SpaceListing, SpaceMember, SpaceView,
};
use teamcraft_proto::{
  AddSpaceMemberRequest, CategoryId, CategoryResponse, CreateCategoryRequest, CreateSpaceRequest,
  DeleteSpaceRequest, GatewayEvent, JoinPolicy, ListCategoriesResponse, ListSpaceMembersResponse,
  ListSpacesResponse, MAX_SPACE_DELETION_CHANNELS, Permission, RemoveMemberQuery, SignedSpaceDeletion,
  SpaceDeletionDocument, SpaceDeletionPreviewChannel, SpaceDeletionPreviewResponse, SpaceId,
  SpaceMemberResponse, SpaceResponse, SpaceRole, SystemEventKind, UnixMillis, UpdateCategoryRequest,
  UpdateSpaceMemberRequest, UpdateSpaceRequest, UserId, UserKind,
};
use time::OffsetDateTime;

use super::access::{allows, is_guest, is_instance_admin, load_space, require, space_target};
use super::audit::{self, Target as AuditTarget};
use super::conversations::{announce_deleted_direct, wake_sweep};
use super::convert::{category_response, offset_date_time, space_response, unix_millis, user_summary};
use super::permission_scheme::announce_conversation_rights;
use super::system_events;
use super::{validate_name, validate_text};
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

pub async fn list_spaces(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<ListSpacesResponse, ApiError> {
  let listing = if is_instance_admin(caller) {
    SpaceListing::All
  } else if is_guest(caller) {
    SpaceListing::Mine
  } else {
    SpaceListing::MineAndJoinable
  };
  let views = state
    .database
    .list_spaces_for_user(caller.user.id, listing)
    .await?;
  let counts = deletion_counts(state, caller, &views).await?;
  Ok(ListSpacesResponse {
    spaces: views
      .iter()
      .map(|view| {
        let counts = counts.get(&view.space.id).copied().unwrap_or_default();
        space_for_caller(state, caller, view, counts)
      })
      .collect(),
  })
}

/// What deleting the spaces would take, for those the caller may delete; asked only for them.
async fn deletion_counts(
  state: &AppState,
  caller: &AuthenticatedUser,
  views: &[SpaceView],
) -> Result<HashMap<SpaceId, SpaceChannelCounts>, ApiError> {
  let deletable: Vec<SpaceId> = views
    .iter()
    .filter(|view| {
      let target = space_target(Some(view.space.id), view.maybe_role.clone());
      require(state, caller, Permission::DeleteSpace, &target).is_ok()
    })
    .map(|view| view.space.id)
    .collect();
  if deletable.is_empty() {
    return Ok(HashMap::new());
  }
  Ok(
    state
      .database
      .space_channel_counts(caller.user.id, &deletable)
      .await?
      .into_iter()
      .collect(),
  )
}

pub async fn create_space(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: CreateSpaceRequest,
) -> Result<SpaceResponse, ApiError> {
  require(
    state,
    caller,
    Permission::CreateSpace,
    &teamcraft_proto::Target::Instance,
  )?;
  let limits = &state.settings.get().limits;
  let name = validate_name(&request.name, "space name", limits.max_name_length)?;
  for text in [
    &request.maybe_icon,
    &request.maybe_color,
    &request.maybe_description,
  ]
  .into_iter()
  .flatten()
  {
    validate_text(text, "space field", limits.max_text_length)?;
  }
  let id: SpaceId = state.next_id()?;
  let created = state
    .database
    .create_space(&NewSpace {
      id,
      name: &name,
      maybe_icon: request.maybe_icon.as_deref(),
      maybe_color: request.maybe_color.as_deref(),
      maybe_description: request.maybe_description.as_deref(),
      join_policy: request.join_policy,
      creator: caller.user.id,
      maybe_idempotency_key: request.maybe_idempotency_key,
    })
    .await?;
  // A retry of an earlier request: return that space, do not audit a second creation.
  if created.is_new {
    audit::record(
      state,
      Some(caller.user.id),
      "space_created",
      Some(AuditTarget::new("space", id)),
      &json!({}),
    )
    .await?;
  }
  let access = load_space(state, caller, created.id).await?;
  Ok(space_for_caller(
    state,
    caller,
    &access.view,
    SpaceChannelCounts::default(),
  ))
}

pub async fn get_space(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
) -> Result<SpaceResponse, ApiError> {
  let view = load_space(state, caller, id).await?.view;
  let counts = deletion_counts(state, caller, std::slice::from_ref(&view)).await?;
  let counts = counts.get(&id).copied().unwrap_or_default();
  Ok(space_for_caller(state, caller, &view, counts))
}

/// The space as the caller sees it, with what they may do in it (UI hints; every request is checked
/// again).
fn space_for_caller(
  state: &AppState,
  caller: &AuthenticatedUser,
  view: &SpaceView,
  counts: SpaceChannelCounts,
) -> SpaceResponse {
  let target = space_target(Some(view.space.id), view.maybe_role.clone());
  let is_open_for_changes = !view.space.is_archived;
  let may = |permission| is_open_for_changes && require(state, caller, permission, &target).is_ok();
  let can_delete_space = require(state, caller, Permission::DeleteSpace, &target).is_ok()
    && (is_instance_admin(caller) || counts.hidden_private == 0);
  SpaceResponse {
    can_add_members: may(Permission::ManageSpaceMembers),
    can_invite_guests: may(Permission::InviteGuest),
    can_manage_space: may(Permission::ManageSpaceProperties),
    can_delete_space,
    deleted_channel_count: if can_delete_space { counts.channels } else { 0 },
    can_create_channels: may(Permission::CreateChannel),
    ..space_response(view)
  }
}

pub async fn update_space(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
  request: UpdateSpaceRequest,
) -> Result<SpaceResponse, ApiError> {
  let access = load_space(state, caller, id).await?;
  require(state, caller, Permission::ManageSpaceProperties, &access.target())?;
  let limits = &state.settings.get().limits;
  let maybe_name = request
    .maybe_name
    .as_deref()
    .map(|n| validate_name(n, "space name", limits.max_name_length))
    .transpose()?;
  for text in [
    &request.maybe_icon,
    &request.maybe_color,
    &request.maybe_description,
  ]
  .into_iter()
  .flatten()
  {
    validate_text(text, "space field", limits.max_text_length)?;
  }
  if let Some(brand_id) = request.maybe_brand_id.as_deref()
    && !brand_id.is_empty()
    && !state.brands.current().is_known_id(brand_id)
  {
    return Err(ApiError::InvalidRequest("unknown brand".into()));
  }
  // Archiving or restoring a space takes its channels along, as one operation (issue #212).
  let archive_change = request
    .maybe_is_archived
    .filter(|wants_archived| *wants_archived != access.view.space.is_archived);
  if let Some(wants_archived) = archive_change {
    Box::pin(set_archived_with_channels(state, caller, id, wants_archived)).await?;
  }
  state
    .database
    .update_space(
      id,
      &SpaceChanges {
        maybe_brand_id: request.maybe_brand_id.as_deref(),
        maybe_name: maybe_name.as_deref(),
        maybe_icon: request.maybe_icon.as_deref(),
        maybe_color: request.maybe_color.as_deref(),
        maybe_description: request.maybe_description.as_deref(),
        maybe_join_policy: request.maybe_join_policy,
        maybe_is_archived: None,
      },
    )
    .await?;
  audit::record(
    state,
    Some(caller.user.id),
    "space_updated",
    Some(AuditTarget::new("space", id)),
    &json!({}),
  )
  .await?;
  notify_space(state, id, &GatewayEvent::SpaceUpdate { space_id: id }).await?;
  get_space(state, caller, id).await
}

/// Archives a space with every open channel in it in one transaction, or restores it with exactly the
/// channels that archiving took along: channels archived before, by hand or by the inactivity policy,
/// stay as they are. A channel nobody can run (no channel admin among its members) stays archived
/// until an admin assigns an owner (admin.md §3.1.1). Members hear of each channel as of any archive
/// or restore.
async fn set_archived_with_channels(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
  wants_archived: bool,
) -> Result<(), ApiError> {
  let now = time::OffsetDateTime::now_utc();
  let (action, channels, details) = if wants_archived {
    let Some(archive) = state.database.archive_space_with_channels(id, now).await? else {
      return Ok(());
    };
    let count = archive.channels.len();
    ("space_archived", archive.channels, json!({"channels": count}))
  } else {
    let policy = state.policy.get().inactivity.clone();
    let maybe_snooze_until = policy
      .is_enabled
      .then(|| now + time::Duration::days(i64::from(policy.snooze_days)));
    let Some(restore) = state
      .database
      .restore_space_with_channels(id, maybe_snooze_until)
      .await?
    else {
      return Ok(());
    };
    let details = json!({"channels": restore.restored.len(), "left_archived": restore.left_archived.len()});
    ("space_restored", restore.restored, details)
  };
  audit::record(
    state,
    Some(caller.user.id),
    action,
    Some(AuditTarget::new("space", id)),
    &details,
  )
  .await?;
  let kind = if wants_archived {
    SystemEventKind::Archived
  } else {
    SystemEventKind::Unarchived
  };
  for channel in channels {
    system_events::emit(state, channel, kind.clone(), Some(caller.user.id), None).await;
    let members = state.database.conversation_member_ids(channel).await?;
    state.hub.publish(
      members,
      &GatewayEvent::ConversationUpdate {
        conversation_id: channel,
      },
    );
  }
  Ok(())
}

/// The largest signed space deletion's payload: every channel with its ID, epoch and name hash.
const MAX_SPACE_DELETION_PAYLOAD_BYTES: usize = 256 * 1024;
/// The largest signature (a device certificate and its signature), as for a channel's deletion.
const MAX_SPACE_DELETION_SIGNATURE_BYTES: usize = 4096;

/// What deleting a space takes, for the deleter's confirmation and signature (`delete_space`, e2ee.md
/// §4.6.5, D7): the channels the caller may see, with their names and their groups' epochs now.
pub async fn space_deletion_preview(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
) -> Result<SpaceDeletionPreviewResponse, ApiError> {
  let access = load_space(state, caller, id).await?;
  require(state, caller, Permission::DeleteSpace, &access.target())?;
  let rows = state
    .database
    .space_deletion_preview(id, caller.user.id, is_instance_admin(caller))
    .await?;
  Ok(SpaceDeletionPreviewResponse {
    channels: rows
      .into_iter()
      .map(|row| SpaceDeletionPreviewChannel {
        conversation_id: row.conversation,
        name: row.name,
        epoch: row.epoch,
      })
      .collect(),
  })
}

/// Deletes a space with all of its channels for everybody, archived or not, also with people in it
/// (`delete_space`: workspace admins and owners, and the admins of the space unless it holds a
/// private channel they aren't in; admin.md §3.1.1). Marks it and its channels in one transaction,
/// then background work clears them ([`super::conversations::sweep_deleted`]). Answers 404 once it is
/// gone, which clients take as done. A signed deletion must name each channel it lists that is in
/// the space with its group's epoch at this moment (under the locks), so that a commit since refuses
/// it on the devices; whom it names is for the members' devices to judge.
pub async fn delete_space(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
  request: DeleteSpaceRequest,
) -> Result<(), ApiError> {
  let maybe_checked = request
    .maybe_signed_deletion
    .as_ref()
    .map(|signed| check_signed_space_deletion(signed, id))
    .transpose()?;
  let access = load_space(state, caller, id).await?;
  require(state, caller, Permission::DeleteSpace, &access.target())?;
  let audit_target = AuditTarget::new("space", id);
  let audit = audit::prepared(state, caller.user.id, "space_deleted", &audit_target)?;
  let sees_all = is_instance_admin(caller);
  let maybe_signature = maybe_checked.as_ref().map(|(_, signature)| signature);
  let maybe_deletion = state
    .database
    .delete_space_locked(id, &audit, maybe_signature, |channels, maybe_policy| {
      if channels.iter().any(|channel| channel.maybe_importer.is_some()) {
        return Err(ApiError::ImportInProgress);
      }
      // data-export.md §4.2: a space with a held channel stays, by the policy read under the
      // lock (#2143).
      let held = super::legal_hold::held_in(maybe_policy)?;
      if channels
        .iter()
        .any(|channel| held.contains(&channel.conversation))
      {
        return Err(ApiError::LegalHold);
      }
      if let Some((document, _)) = &maybe_checked
        && let Some(stale) = channels.iter().find(|channel| {
          document
            .channels
            .iter()
            .any(|signed| signed.conversation_id == channel.conversation && signed.epoch != channel.epoch)
        })
      {
        return Err(ApiError::EpochConflict {
          current_epoch: stale.epoch,
        });
      }
      let has_hidden = channels
        .iter()
        .any(|channel| channel.is_private && !channel.members.contains(&caller.user.id));
      if has_hidden && !sees_all {
        return Err(ApiError::SpaceHasHiddenChannels);
      }
      Ok(())
    })
    .await?;
  let Some(deletion) = maybe_deletion else {
    return Err(ApiError::space_not_found());
  };
  for (channel, members) in &deletion.channels {
    for member in members {
      super::calls::evict_from_call(state, *channel, *member).await;
    }
    announce_deleted_direct(
      state,
      *channel,
      members,
      None,
      request.maybe_signed_deletion.clone(),
    );
    crate::webhooks::emit_for_conversation(
      state,
      teamcraft_proto::WebhookEventKind::ChannelDeleted,
      *channel,
      Some(caller.user.id),
      None,
      None,
    )
    .await;
  }
  // A device asks for the spaces again and finds this one gone; one that is away does at its next
  // sync.
  state.hub.publish(
    deletion.members.iter().copied(),
    &GatewayEvent::SpaceUpdate { space_id: id },
  );
  wake_sweep(state);
  Ok(())
}

/// The checks of a signed space deletion the server can make: sizes, that its document reads, names
/// this space and each channel once, and not too many. The signature is for the members' devices.
fn check_signed_space_deletion(
  signed: &SignedSpaceDeletion,
  id: SpaceId,
) -> Result<(SpaceDeletionDocument, SpaceDeletionSignature), ApiError> {
  if signed.payload.is_empty() || signed.payload.len() > MAX_SPACE_DELETION_PAYLOAD_BYTES {
    return Err(ApiError::InvalidRequest(
      "the signed deletion's payload has an invalid size".into(),
    ));
  }
  if signed.signature.is_empty() || signed.signature.len() > MAX_SPACE_DELETION_SIGNATURE_BYTES {
    return Err(ApiError::InvalidRequest(
      "the signed deletion's signature has an invalid size".into(),
    ));
  }
  let document: SpaceDeletionDocument = serde_json::from_slice(signed.payload.as_slice())
    .map_err(|e| ApiError::InvalidRequest(format!("the payload is not a space deletion document: {e}")))?;
  if document.space_id != id {
    return Err(ApiError::InvalidRequest(
      "the signed deletion is for another space".into(),
    ));
  }
  if document.channels.len() > MAX_SPACE_DELETION_CHANNELS {
    return Err(ApiError::InvalidRequest(
      "the signed deletion names too many channels".into(),
    ));
  }
  let mut named: Vec<_> = document
    .channels
    .iter()
    .map(|channel| channel.conversation_id)
    .collect();
  named.sort_unstable();
  if named.windows(2).any(|pair| pair[0] == pair[1]) {
    return Err(ApiError::InvalidRequest(
      "the signed deletion names a channel twice".into(),
    ));
  }
  let signature = SpaceDeletionSignature {
    payload: signed.payload.as_slice().to_vec(),
    signature: signed.signature.as_slice().to_vec(),
  };
  Ok((document, signature))
}

/// Joins an open space as a member. Guests are never self-joining; they are invited.
pub async fn join_space(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
) -> Result<SpaceResponse, ApiError> {
  let access = load_space(state, caller, id).await?;
  if access.view.maybe_role.is_none() {
    let space = &access.view.space;
    if is_guest(caller) || space.join_policy != JoinPolicy::Open || space.is_archived {
      return Err(ApiError::Forbidden(
        "this space can only be joined by invitation".into(),
      ));
    }
    state
      .database
      .upsert_space_member(&NewSpaceMember {
        space: id,
        user: caller.user.id,
        role: SpaceRole::Member,
        expiry: ExpiryChange::Keep,
        maybe_sponsor: None,
      })
      .await?;
    announce_member(state, id, caller.user.id).await?;
  }
  get_space(state, caller, id).await
}

pub async fn list_space_members(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
) -> Result<ListSpaceMembersResponse, ApiError> {
  require_roster_access(state, caller, id).await?;
  let members = state.database.list_space_members(id).await?;
  Ok(space_members_response(state, &members))
}

/// Who may see who is in a space. Guests have no directory; only non-guest members and admins see
/// the roster.
pub(super) async fn require_roster_access(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
) -> Result<(), ApiError> {
  let access = load_space(state, caller, id).await?;
  if is_guest(caller) || (access.view.maybe_role.is_none() && !is_instance_admin(caller)) {
    return Err(ApiError::Forbidden(
      "the member list is not available to you".into(),
    ));
  }
  Ok(())
}

/// The answer of `GET /spaces/{id}/members` for these members (also what `GET /sync/heads`
/// digests).
pub fn space_members_response(state: &AppState, members: &[SpaceMember]) -> ListSpaceMembersResponse {
  ListSpaceMembersResponse {
    members: members
      .iter()
      .map(|member| SpaceMemberResponse {
        user: user_summary(state, &member.user),
        role: member.role.clone(),
        maybe_expires_at: member.maybe_expires_at.map(unix_millis),
        maybe_sponsor_user_id: member.maybe_sponsor,
      })
      .collect(),
  }
}

pub async fn add_space_member(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
  request: AddSpaceMemberRequest,
) -> Result<SpaceMemberResponse, ApiError> {
  let access = load_space(state, caller, id).await?;
  require_member_management(state, caller, &request.role, &access.target())?;
  let user = state
    .database
    .get_user(request.user_id)
    .await?
    .filter(|u| !u.is_deactivated);
  let Some(user) = user else {
    return Err(ApiError::user_not_found());
  };
  check_role_fits_user(&user.kind, &request.role)?;
  // Adding is idempotent, but never changes the role of someone already in the space: that is
  // `update_space_member`, which also guards the last space admin.
  if let Some(current) = state.database.space_role(id, user.id).await? {
    if current == request.role {
      return member_response(state, id, &user, current).await;
    }
    return Err(ApiError::Conflict(
      "already a member of the space; change the role instead".into(),
    ));
  }
  let expiry = new_member_expiry(state, &request.role, request.maybe_expires_at)?;
  if let ExpiryChange::Set(at) = expiry
    && request.maybe_expires_at.is_some()
  {
    super::guests::check_new_expiry(state, caller, &access.target(), at)?;
  }

  state
    .database
    .upsert_space_member(&NewSpaceMember {
      space: id,
      user: user.id,
      role: request.role.clone(),
      expiry,
      maybe_sponsor: Some(caller.user.id),
    })
    .await?;
  audit::record(
    state,
    Some(caller.user.id),
    "space_member_added",
    Some(AuditTarget::new("space", id)),
    &json!({"user_id": user.id.to_string(), "role": request.role.as_str()}),
  )
  .await?;
  announce_member(state, id, user.id).await?;
  member_response(state, id, &user, request.role).await
}

pub async fn update_space_member(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
  user_id: UserId,
  request: UpdateSpaceMemberRequest,
) -> Result<SpaceMemberResponse, ApiError> {
  let access = load_space(state, caller, id).await?;
  let maybe_current = state.database.space_role(id, user_id).await?;
  let is_allowed = permissions_to_change(maybe_current.as_ref(), &request.role)
    .iter()
    .any(|permission| allows(state, caller, permission, &access.target()));
  if !is_allowed {
    return Err(ApiError::Forbidden("you may not change this member".into()));
  }
  let current = maybe_current.ok_or_else(ApiError::user_not_found)?;
  let user = state
    .database
    .get_user(user_id)
    .await?
    .ok_or_else(ApiError::user_not_found)?;
  check_role_fits_user(&user.kind, &request.role)?;
  if current == SpaceRole::SpaceAdmin && request.role != SpaceRole::SpaceAdmin {
    ensure_not_last_admin(state, id).await?;
  }
  let expiry = changed_expiry(&request.role, request.maybe_expires_at, request.clears_expiry)?;
  super::guests::check_expiry_change(state, caller, &access, user_id, expiry).await?;
  // Only ever a member who is still here: a removal or the expiry at the same moment stands.
  if !state
    .database
    .update_space_member(id, user_id, &request.role, expiry)
    .await?
  {
    return Err(ApiError::user_not_found());
  }
  audit::record(
    state,
    Some(caller.user.id),
    "space_member_role_changed",
    Some(AuditTarget::new("space", id)),
    &json!({"user_id": user_id.to_string(), "role": request.role.as_str()}),
  )
  .await?;
  if current != request.role || expiry != ExpiryChange::Keep {
    super::guests::note_terms_change(state, caller, id, user_id, expiry).await?;
  }
  notify_space(state, id, &GatewayEvent::SpaceUpdate { space_id: id }).await?;
  if request.role == SpaceRole::Guest && current != SpaceRole::Guest {
    announce_members_group_left(state, id, user_id).await?;
  }
  // A space admin manages every channel of the space: the member's `my_permissions` there changed.
  if current != request.role {
    announce_conversation_rights(state, id, Some(user_id)).await;
  }
  member_response(state, id, &user, request.role).await
}

/// A member made a guest left the space's members group (the database's trigger took them out,
/// docs/calendar.md §9.3): its members' devices hear it, so a workspace owner's or admin's device
/// signs the removal from the encryption group.
async fn announce_members_group_left(state: &AppState, id: SpaceId, user_id: UserId) -> Result<(), ApiError> {
  let Some(group) = state.database.space_members_group(id).await? else {
    return Ok(());
  };
  let members = state.database.conversation_member_ids(group).await?;
  state.hub.publish(
    members.into_iter().chain([user_id]),
    &GatewayEvent::MembershipRemove {
      conversation_id: group,
      user_id,
    },
  );
  Ok(())
}

/// Removes a member (or leaves, if `user_id` is the caller). Also removes them from the space's channels.
pub async fn remove_space_member(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
  user_id: UserId,
  query: &RemoveMemberQuery,
) -> Result<(), ApiError> {
  let access = load_space(state, caller, id).await?;
  if user_id != caller.user.id {
    require(state, caller, Permission::ManageSpaceMembers, &access.target())?;
  }
  let current = state
    .database
    .space_role(id, user_id)
    .await?
    .ok_or_else(ApiError::user_not_found)?;
  if current == SpaceRole::SpaceAdmin {
    ensure_not_last_admin(state, id).await?;
  }

  // Leaving, and saying so: a private channel doesn't stay behind without members.
  let deletes_memberless = user_id == caller.user.id && query.maybe_delete_if_last == Some(true);
  let left = remove_everywhere(state, id, user_id, deletes_memberless).await?;
  audit::record(
    state,
    Some(caller.user.id),
    "space_member_removed",
    Some(AuditTarget::new("space", id)),
    &json!({
      "user_id": user_id.to_string(),
      "deleted_channels": left.deleted.iter().map(ToString::to_string).collect::<Vec<_>>(),
    }),
  )
  .await?;
  Ok(())
}

/// Removes the user from the space and its channels in one transaction and tells everybody
/// concerned. Used by the removal endpoint and by the guest expiry job, which never deletes anything.
pub async fn remove_everywhere(
  state: &AppState,
  id: SpaceId,
  user_id: UserId,
  deletes_memberless: bool,
) -> Result<SpaceLeft, ApiError> {
  let remaining_before = state.database.list_space_members(id).await?;
  let left = state
    .database
    .remove_space_member(id, user_id, deletes_memberless, |maybe_policy| {
      // data-export.md §4.2: a held channel stays, without members, by the policy read under the
      // channels' locks (#2143).
      super::legal_hold::held_in(maybe_policy)
    })
    .await?;
  announce_left(state, id, user_id, &remaining_before, &left).await?;
  Ok(left)
}

/// Removes a guest whose membership ran out at `now`, unless somebody extended it or made them a
/// member after the expiry job read its list: then `None`, and nothing changed.
pub(super) async fn remove_expired(
  state: &AppState,
  id: SpaceId,
  user_id: UserId,
  now: OffsetDateTime,
) -> Result<Option<SpaceLeft>, ApiError> {
  let remaining_before = state.database.list_space_members(id).await?;
  let Some(left) = state.database.remove_expired_guest(id, user_id, now).await? else {
    return Ok(None);
  };
  announce_left(state, id, user_id, &remaining_before, &left).await?;
  Ok(Some(left))
}

async fn announce_left(
  state: &AppState,
  id: SpaceId,
  user_id: UserId,
  remaining_before: &[SpaceMember],
  left: &SpaceLeft,
) -> Result<(), ApiError> {
  // A guest concerns the sponsor and the admins too; anybody who left has fewer guests to hear about.
  let audience = remaining_before
    .iter()
    .find(|member| member.user.id == user_id && member.role == SpaceRole::Guest)
    .map_or_else(
      || vec![user_id],
      |guest| super::guests::terms_audience(remaining_before, user_id, guest.maybe_sponsor),
    );
  state.hub.publish(audience, &GatewayEvent::GuestTermsUpdate);
  state.hub.publish(
    remaining_before
      .iter()
      .map(|member| member.user.id)
      .chain([user_id]),
    &GatewayEvent::SpaceMemberRemove {
      space_id: id,
      user_id,
    },
  );
  for channel in &left.left {
    let channel = *channel;
    super::calls::evict_from_call(state, channel, user_id).await;
    if left.deleted.contains(&channel) {
      announce_deleted_direct(state, channel, &[user_id], None, None);
      continue;
    }
    let members = state.database.conversation_member_ids(channel).await?;
    state.hub.publish(
      members.into_iter().chain([user_id]),
      &GatewayEvent::MembershipRemove {
        conversation_id: channel,
        user_id,
      },
    );
  }
  if !left.deleted.is_empty() {
    wake_sweep(state);
  }
  Ok(())
}

/// The expiry of a newly added member: guests get the given one or the configured default.
fn new_member_expiry(
  state: &AppState,
  role: &SpaceRole,
  maybe_requested: Option<UnixMillis>,
) -> Result<ExpiryChange, ApiError> {
  if *role != SpaceRole::Guest {
    return match maybe_requested {
      Some(_) => Err(ApiError::InvalidRequest("only guests expire".into())),
      None => Ok(ExpiryChange::Keep),
    };
  }
  if let Some(millis) = maybe_requested {
    return Ok(ExpiryChange::Set(future_time(millis)?));
  }
  let days = super::workspace::effective_guest_expiry_days(state);
  Ok(if days == 0 {
    ExpiryChange::Keep
  } else {
    ExpiryChange::Set(OffsetDateTime::now_utc() + time::Duration::days(i64::from(days)))
  })
}

fn changed_expiry(
  role: &SpaceRole,
  maybe_requested: Option<UnixMillis>,
  clears: bool,
) -> Result<ExpiryChange, ApiError> {
  match (maybe_requested, clears) {
    (Some(_), true) => Err(ApiError::InvalidRequest(
      "set or clear the expiry, not both".into(),
    )),
    (None, false) => Ok(ExpiryChange::Keep),
    _ if *role != SpaceRole::Guest => Err(ApiError::InvalidRequest("only guests expire".into())),
    (Some(millis), false) => Ok(ExpiryChange::Set(future_time(millis)?)),
    (None, true) => Ok(ExpiryChange::Clear),
  }
}

fn future_time(millis: UnixMillis) -> Result<OffsetDateTime, ApiError> {
  let at = offset_date_time(millis).ok_or_else(|| ApiError::InvalidRequest("invalid expires_at".into()))?;
  if at <= OffsetDateTime::now_utc() {
    return Err(ApiError::InvalidRequest(
      "expires_at must be in the future".into(),
    ));
  }
  Ok(at)
}

async fn member_response(
  state: &AppState,
  space: SpaceId,
  user: &teamcraft_db::User,
  role: SpaceRole,
) -> Result<SpaceMemberResponse, ApiError> {
  let terms = state.database.space_member_terms(space, user.id).await?;
  Ok(SpaceMemberResponse {
    user: user_summary(state, user),
    role,
    maybe_expires_at: terms.and_then(|(expires, _)| expires).map(unix_millis),
    maybe_sponsor_user_id: terms.and_then(|(_, sponsor)| sponsor),
  })
}

pub async fn list_categories(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
) -> Result<ListCategoriesResponse, ApiError> {
  let access = load_space(state, caller, id).await?;
  if access.view.maybe_role.is_none() && !is_instance_admin(caller) && is_guest(caller) {
    return Err(ApiError::space_not_found());
  }
  let categories = state.database.list_categories(id).await?;
  Ok(ListCategoriesResponse {
    categories: categories.iter().map(category_response).collect(),
  })
}

pub async fn create_category(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
  request: CreateCategoryRequest,
) -> Result<CategoryResponse, ApiError> {
  let access = load_space(state, caller, id).await?;
  require(state, caller, Permission::ManageSpaceProperties, &access.target())?;
  let name = validate_name(
    &request.name,
    "category name",
    state.settings.get().limits.max_name_length,
  )?;
  let category = state
    .database
    .create_category(state.next_id()?, id, &name, request.maybe_position)
    .await?;
  notify_space(state, id, &GatewayEvent::SpaceUpdate { space_id: id }).await?;
  Ok(category_response(&category))
}

pub async fn update_category(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
  category: CategoryId,
  request: UpdateCategoryRequest,
) -> Result<CategoryResponse, ApiError> {
  let access = load_space(state, caller, space).await?;
  require(state, caller, Permission::ManageSpaceProperties, &access.target())?;
  load_category(state, space, category).await?;
  let maybe_name = request
    .maybe_name
    .as_deref()
    .map(|n| validate_name(n, "category name", state.settings.get().limits.max_name_length))
    .transpose()?;
  state
    .database
    .update_category(category, maybe_name.as_deref(), request.maybe_position)
    .await?;
  notify_space(state, space, &GatewayEvent::SpaceUpdate { space_id: space }).await?;
  Ok(category_response(&load_category(state, space, category).await?))
}

pub async fn delete_category(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
  category: CategoryId,
) -> Result<(), ApiError> {
  let access = load_space(state, caller, space).await?;
  require(state, caller, Permission::ManageSpaceProperties, &access.target())?;
  load_category(state, space, category).await?;
  state.database.delete_category(category).await?;
  notify_space(state, space, &GatewayEvent::SpaceUpdate { space_id: space }).await?;
  Ok(())
}

async fn load_category(
  state: &AppState,
  space: SpaceId,
  category: CategoryId,
) -> Result<teamcraft_db::Category, ApiError> {
  state
    .database
    .get_category(category)
    .await?
    .filter(|c| c.space_id == space)
    .ok_or_else(ApiError::category_not_found)
}

/// Adding a guest needs `invite_guest`, anyone else `manage_space_members`.
pub(super) fn require_member_management(
  state: &AppState,
  caller: &AuthenticatedUser,
  role: &SpaceRole,
  target: &teamcraft_proto::Target,
) -> Result<(), ApiError> {
  let permission = if *role == SpaceRole::Guest {
    Permission::InviteGuest
  } else {
    Permission::ManageSpaceMembers
  };
  require(state, caller, permission, target)
}

/// What lets somebody change a member to `requested`; any one of them will do. `invite_guest` covers
/// a guest's terms only: demoting somebody takes `demote_to_guest`, or managing the space's members
/// (space admins always could, and may demote to a member anyway).
fn permissions_to_change(maybe_current: Option<&SpaceRole>, requested: &SpaceRole) -> &'static [Permission] {
  match (maybe_current, requested) {
    (Some(SpaceRole::Guest), SpaceRole::Guest) => &[Permission::InviteGuest],
    (_, SpaceRole::Guest) => &[Permission::ManageSpaceMembers, Permission::DemoteToGuest],
    _ => &[Permission::ManageSpaceMembers],
  }
}

/// Guest accounts only ever get the guest role (they can't be promoted by space admins).
fn check_role_fits_user(kind: &UserKind, role: &SpaceRole) -> Result<(), ApiError> {
  if *kind == UserKind::Guest && *role != SpaceRole::Guest {
    return Err(ApiError::InvalidRequest(
      "guest accounts can only have the guest role".into(),
    ));
  }
  if matches!(role, SpaceRole::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown space role".into()));
  }
  Ok(())
}

async fn ensure_not_last_admin(state: &AppState, space: SpaceId) -> Result<(), ApiError> {
  if state.database.count_space_admins(space).await? <= 1 {
    return Err(ApiError::Conflict(
      "a space needs at least one space admin".into(),
    ));
  }
  Ok(())
}

async fn announce_member(state: &AppState, space: SpaceId, user: UserId) -> Result<(), ApiError> {
  let members = state.database.list_space_members(space).await?;
  if let Some(member) = members.iter().find(|m| m.user.id == user) {
    state.hub.publish(
      members.iter().map(|m| m.user.id),
      &GatewayEvent::SpaceMemberAdd {
        space_id: space,
        user: user_summary(state, &member.user),
      },
    );
  }
  Ok(())
}

pub(super) async fn notify_space(
  state: &AppState,
  space: SpaceId,
  event: &GatewayEvent,
) -> Result<(), ApiError> {
  let members = state.database.list_space_members(space).await?;
  state.hub.publish(members.iter().map(|m| m.user.id), event);
  Ok(())
}

#[cfg(test)]
mod tests {
  mod changing_a_member {
    use super::super::*;

    fn needs(current: SpaceRole, requested: SpaceRole) -> &'static [Permission] {
      permissions_to_change(Some(&current), &requested)
    }

    #[test]
    fn inviting_guests_covers_a_guests_terms_and_nothing_else() {
      use SpaceRole::{Guest, Member, SpaceAdmin};
      assert_eq!(needs(Guest, Guest), [Permission::InviteGuest]);
      for current in [Member, SpaceAdmin] {
        assert!(
          !needs(current.clone(), Guest).contains(&Permission::InviteGuest),
          "{current:?}"
        );
        assert!(needs(current, Guest).contains(&Permission::DemoteToGuest));
      }
      assert_eq!(needs(Guest, Member), [Permission::ManageSpaceMembers]);
      assert_eq!(needs(Member, SpaceAdmin), [Permission::ManageSpaceMembers]);
    }
  }

  use super::*;

  #[test]
  fn guest_accounts_only_fit_the_guest_role() {
    assert!(check_role_fits_user(&UserKind::Guest, &SpaceRole::Guest).is_ok());
    assert!(check_role_fits_user(&UserKind::Guest, &SpaceRole::Member).is_err());
    assert!(check_role_fits_user(&UserKind::Guest, &SpaceRole::SpaceAdmin).is_err());
    assert!(check_role_fits_user(&UserKind::Member, &SpaceRole::SpaceAdmin).is_ok());
    assert!(check_role_fits_user(&UserKind::Member, &SpaceRole::Unknown("x".into())).is_err());
  }
}
