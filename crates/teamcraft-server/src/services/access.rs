//! Loads what the permission evaluator needs and turns "no" into the right error.
//!
//! Things the caller can't see are reported as *not found* rather than *forbidden*, so private
//! spaces and channels don't leak their existence (ARCHITECTURE.md §5.2).

use teamcraft_db::{ConversationView, SpaceView};
use teamcraft_proto::{
  ALL_PERMISSIONS, ChannelContext, ChannelRole, ConversationId, ConversationKind, ConversationVisibility,
  HistoryPolicy, JoinPolicy, Permission, PermissionScope, Role, SpaceContext, SpaceId, SpaceRole, Target,
  UserKind, is_allowed,
};

use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

/// A space the caller may know about.
pub struct SpaceAccess {
  pub view: SpaceView,
}

/// A conversation the caller may know about, with the context to evaluate permissions on it.
pub struct ConversationAccess {
  pub view: ConversationView,
  pub maybe_space_role: Option<SpaceRole>,
}

pub fn is_instance_admin(caller: &AuthenticatedUser) -> bool {
  matches!(caller.role, Role::Admin | Role::Owner)
}

pub fn is_guest(caller: &AuthenticatedUser) -> bool {
  caller.user.kind == UserKind::Guest || caller.role == Role::Guest
}

/// Whether the caller sees the conversation's history from before they joined: a `full`
/// conversation, and not a guest unless the import account added them (e2ee.md §4.10, "Guests in
/// imported conversations"). The members' clients decide who can read it; this keeps the server
/// from handing out more.
pub fn sees_all_history(caller: &AuthenticatedUser, view: &ConversationView) -> bool {
  let is_added_by_import = view
    .maybe_membership
    .as_ref()
    .is_some_and(|membership| membership.sees_imported_history);
  view.conversation.history_policy == HistoryPolicy::Full && (!is_guest(caller) || is_added_by_import)
}

/// `Ok` if the permission is granted on the target, `Forbidden` otherwise.
pub fn require(
  state: &AppState,
  caller: &AuthenticatedUser,
  permission: Permission,
  target: &Target,
) -> Result<(), ApiError> {
  if allows(state, caller, &permission, target) {
    Ok(())
  } else {
    Err(ApiError::Forbidden(format!("missing permission {permission}")))
  }
}

/// Whether the permission is granted on the target, with the scheme of the target's space.
pub fn allows(
  state: &AppState,
  caller: &AuthenticatedUser,
  permission: &Permission,
  target: &Target,
) -> bool {
  let scheme = state.scheme.for_space(space_of(target));
  is_allowed(&scheme, &caller.role, permission, target)
}

/// The channel permissions the caller holds on a conversation target, as UI hints in
/// [`teamcraft_proto::ConversationResponse::maybe_my_permissions`] (issue #691). Share links
/// switched off for the instance take `create_share_link` away from everybody.
pub fn channel_permissions(state: &AppState, caller: &AuthenticatedUser, target: &Target) -> Vec<Permission> {
  let scheme = state.scheme.for_space(space_of(target));
  let are_shares_enabled = state.settings.get().shares.is_enabled;
  ALL_PERMISSIONS
    .iter()
    .filter(|permission| {
      matches!(
        permission.scope(),
        Some(PermissionScope::ChannelContent | PermissionScope::ChannelManagement)
      )
    })
    .filter(|permission| are_shares_enabled || **permission != Permission::CreateShareLink)
    .filter(|permission| is_allowed(&scheme, &caller.role, permission, target))
    .cloned()
    .collect()
}

/// The space a target lies in, whose own scheme applies.
fn space_of(target: &Target) -> Option<SpaceId> {
  match target {
    Target::Instance => None,
    Target::Space(space) => space.maybe_space_id,
    Target::Channel(channel) => channel
      .maybe_space
      .as_ref()
      .and_then(|space| space.maybe_space_id),
  }
}

pub fn space_target(maybe_space_id: Option<SpaceId>, maybe_role: Option<SpaceRole>) -> Target {
  Target::Space(SpaceContext {
    maybe_role,
    maybe_space_id,
  })
}

impl SpaceAccess {
  pub fn target(&self) -> Target {
    space_target(Some(self.view.space.id), self.view.maybe_role.clone())
  }
}

impl ConversationAccess {
  pub fn target(&self) -> Target {
    channel_target(&self.view, self.maybe_space_role.clone())
  }

  pub fn is_member(&self) -> bool {
    self.view.maybe_membership.is_some()
  }

  pub fn role(&self) -> Option<&ChannelRole> {
    self.view.maybe_membership.as_ref().map(|m| &m.role)
  }
}

/// The permission target of a conversation for a caller with this role in its space.
pub fn channel_target(view: &ConversationView, maybe_space_role: Option<SpaceRole>) -> Target {
  let conversation = &view.conversation;
  Target::Channel(ChannelContext {
    maybe_space: conversation.maybe_space_id.map(|space| SpaceContext {
      maybe_role: maybe_space_role,
      maybe_space_id: Some(space),
    }),
    visibility: conversation.visibility.clone(),
    is_archived: conversation.is_archived,
    maybe_role: view.maybe_membership.as_ref().map(|m| m.role.clone()),
    moderation: conversation.moderation.clone(),
  })
}

/// Loads a space the caller may see: a member, an open space (not for guests) or any space for admins.
pub async fn load_space(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: SpaceId,
) -> Result<SpaceAccess, ApiError> {
  let view = state
    .database
    .get_space(id, caller.user.id)
    .await?
    .ok_or_else(ApiError::space_not_found)?;
  let is_visible = view.maybe_role.is_some()
    || (view.space.join_policy == JoinPolicy::Open && !is_guest(caller) && !view.space.is_archived)
    || is_instance_admin(caller);
  if is_visible {
    Ok(SpaceAccess { view })
  } else {
    Err(ApiError::space_not_found())
  }
}

/// Loads a conversation the caller may see.
///
/// Members always can. Public channels are visible to non-guest members of their space. Instance
/// admins see all channels (metadata only, never DMs).
pub async fn load_conversation(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
) -> Result<ConversationAccess, ApiError> {
  let (view, maybe_space_role) = conversation_and_space_role(state, caller, id).await?;
  visible_conversation(caller, view, maybe_space_role)
}

/// Loads a conversation to take somebody out of it: what [`load_conversation`] shows, and the
/// members groups for whoever manages the workspace's users. They remove a leaver or a deleted
/// account from there without being in the group (docs/calendar.md §9.3); everything else of a
/// members group stays unknown to them.
pub async fn load_conversation_for_removal(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
) -> Result<ConversationAccess, ApiError> {
  let (view, maybe_space_role) = conversation_and_space_role(state, caller, id).await?;
  if view.conversation.kind.is_members_group()
    && allows(state, caller, &Permission::ManageUsers, &Target::Instance)
  {
    return Ok(ConversationAccess {
      view,
      maybe_space_role,
    });
  }
  visible_conversation(caller, view, maybe_space_role)
}

/// `Ok` if the caller may take others out of the conversation. A members group follows the space
/// and the accounts, so its removals go with managing users, never with a role in the group or
/// the space.
pub fn require_removal(
  state: &AppState,
  caller: &AuthenticatedUser,
  access: &ConversationAccess,
) -> Result<(), ApiError> {
  if access.view.conversation.kind.is_members_group() {
    require(state, caller, Permission::ManageUsers, &Target::Instance)
  } else {
    require(state, caller, Permission::ManageMembers, &access.target())
  }
}

fn visible_conversation(
  caller: &AuthenticatedUser,
  view: ConversationView,
  maybe_space_role: Option<SpaceRole>,
) -> Result<ConversationAccess, ApiError> {
  let conversation = &view.conversation;
  let is_channel = conversation.kind == ConversationKind::Channel;
  let is_visible = view.maybe_membership.is_some()
    || (is_channel
      && conversation.visibility == ConversationVisibility::Public
      && !is_guest(caller)
      && maybe_space_role.is_some())
    || (is_channel && is_instance_admin(caller));
  if is_visible {
    Ok(ConversationAccess {
      view,
      maybe_space_role,
    })
  } else {
    Err(ApiError::conversation_not_found())
  }
}

async fn conversation_and_space_role(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
) -> Result<(ConversationView, Option<SpaceRole>), ApiError> {
  let view = state
    .database
    .get_conversation(id, caller.user.id)
    .await?
    .ok_or_else(ApiError::conversation_not_found)?;
  let maybe_space_role = match view.conversation.maybe_space_id {
    Some(space) => state.database.space_role(space, caller.user.id).await?,
    None => None,
  };
  Ok((view, maybe_space_role))
}
