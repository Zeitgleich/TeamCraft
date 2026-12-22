use serde_json::json;
use teamcraft_db::{ChannelFacts, ConversationMember, MembershipChanges, RemovalStep};
use teamcraft_proto::{
  AddConversationMemberRequest, ChannelRole, ConversationId, ConversationMemberResponse,
  ConversationVisibility, GatewayEvent, ListConversationMembersResponse, MAX_REACTIONS_SEEN_PER_REQUEST,
  MarkReactionsSeenRequest, Permission, RemoveMemberQuery, SetReadPositionRequest, SpaceRole,
  SystemEventKind, UpdateConversationMemberRequest, UserId,
};
use tracing::warn;

use super::access::{
  ConversationAccess, is_guest, load_conversation, load_conversation_for_removal, require, require_removal,
};
use super::admin::{RANK_REFUSAL, outranks};
use super::admin_join_requests;
use super::audit::{self, Target as AuditTarget};
use super::conversations::{can_list_members, ensure_open_channel};
use super::convert::user_summary;
use super::notifications;
use super::system_events;
use super::threads;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

pub async fn list_members(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
) -> Result<ListConversationMembersResponse, ApiError> {
  let access = load_conversation_for_removal(state, caller, id).await?;
  if !can_list_members(&access, caller) {
    return Err(ApiError::Forbidden(
      "only members can see who is in the channel".into(),
    ));
  }
  let members = state.database.list_conversation_members(id).await?;
  Ok(members_response(state, &members))
}

/// The answer of `GET …/members` for these members (also what `GET /sync/heads` digests).
pub fn members_response(state: &AppState, members: &[ConversationMember]) -> ListConversationMembersResponse {
  ListConversationMembersResponse {
    members: members
      .iter()
      .map(|member| ConversationMemberResponse {
        user: user_summary(state, &member.user),
        role: member.role.clone(),
      })
      .collect(),
  }
}

/// Joins a public channel of one of the caller's spaces. Guests are added by someone with `manage_members`.
pub async fn join_conversation(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
) -> Result<(), ApiError> {
  let access = load_conversation(state, caller, id).await?;
  ensure_open_channel(&access)?;
  if access.is_member() {
    return Ok(());
  }
  let is_public = access.view.conversation.visibility == ConversationVisibility::Public;
  if !is_public || is_guest(caller) || access.maybe_space_role.is_none() {
    return Err(ApiError::Forbidden(
      "this channel can only be joined by invitation".into(),
    ));
  }
  if state
    .database
    .add_conversation_member(id, caller.user.id, ChannelRole::Member)
    .await?
  {
    announce_added(state, id, caller).await?;
  }
  Ok(())
}

pub async fn add_member(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
  request: AddConversationMemberRequest,
) -> Result<ConversationMemberResponse, ApiError> {
  let access = load_conversation(state, caller, id).await?;
  ensure_open_channel(&access)?;
  require(state, caller, Permission::ManageMembers, &access.target())?;
  // Admins manage private channels without being members, but the signed policy decides whether
  // they may add themselves (admin.md §2.4). Members' clients enforce it for the encryption; the
  // server does not hand out the membership rows (member list, read positions, call roster) either.
  if request.user_id == caller.user.id
    && !access.is_member()
    && access.view.conversation.visibility == ConversationVisibility::Private
    && state.policy.get().admin_self_join != teamcraft_proto::AdminSelfJoin::Visible
  {
    return Err(ApiError::Forbidden(
      "the workspace policy does not let admins join private channels on their own".into(),
    ));
  }
  let role = request.maybe_role.unwrap_or(ChannelRole::Member);
  if matches!(role, ChannelRole::Unknown(_)) {
    return Err(ApiError::InvalidRequest("unknown channel role".into()));
  }
  if is_privileged(&role) {
    require(state, caller, Permission::ManageChannelRoles, &access.target())?;
  }

  let user = state
    .database
    .get_user(request.user_id)
    .await?
    .filter(|u| !u.is_deactivated);
  let Some(user) = user else {
    return Err(ApiError::user_not_found());
  };
  // Channel members must belong to the channel's space; guests were invited to the space first.
  let Some(space) = access.view.conversation.maybe_space_id else {
    return Err(ApiError::InvalidRequest(
      "not allowed for DMs and group DMs".into(),
    ));
  };
  let maybe_space_role = state.database.space_role(space, user.id).await?;
  let Some(space_role) = maybe_space_role else {
    return Err(ApiError::NotSpaceMember);
  };
  if space_role == SpaceRole::Guest && is_privileged(&role) {
    return Err(ApiError::InvalidRequest(
      "guests can't be channel admins or moderators".into(),
    ));
  }

  state
    .database
    .add_conversation_member(id, user.id, role.clone())
    .await?;
  if access.view.conversation.maybe_imported_through.is_some()
    && super::import::is_importing(state, caller.user.id)
  {
    // The import account adds the people of a conversation it imported: they see its history,
    // also as guests (e2ee.md §4.10, "Guests in imported conversations"). The mark goes with the
    // membership: a removal deletes it, and an addition by anybody else doesn't set it.
    state.database.mark_imported_history_member(id, user.id).await?;
  }
  audit::record(
    state,
    Some(caller.user.id),
    "conversation_member_added",
    Some(AuditTarget::new("conversation", id)),
    &json!({"user_id": user.id.to_string()}),
  )
  .await?;
  announce_added_user(state, id, &user).await?;
  system_events::emit(
    state,
    id,
    SystemEventKind::MemberAdded,
    Some(caller.user.id),
    Some(user.id),
  )
  .await;
  // Best effort: the membership is in; a request left open is listed no more and expires.
  admin_join_requests::resolve_on_join(state, caller.user.id, id, user.id).await;
  Ok(ConversationMemberResponse {
    user: user_summary(state, &user),
    role,
  })
}

/// Checks that the caller may remove `user_id` (or leave), without changing anything. Clients ask
/// before they commit the MLS removal, so the group never drops somebody the server then refuses
/// to remove (e2ee.md §4.6, removal order).
pub async fn check_removal(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
  user_id: UserId,
  query: &RemoveMemberQuery,
) -> Result<(), ApiError> {
  let access = load_conversation_for_removal(state, caller, id).await?;
  let is_out_of_reach = is_out_of_reach_in_members_group(state, caller, &access, user_id).await?;
  let facts = state
    .database
    .channel_facts(id)
    .await?
    .ok_or_else(ApiError::conversation_not_found)?;
  decide_removal(state, caller, &access, user_id, is_out_of_reach, query, &facts).map(|_| ())
}

/// Removes a member, or leaves when `user_id` is the caller. The last member's leave deletes a
/// private channel if they said so. Idempotent: removing somebody who is no longer a member
/// succeeds, so a retry after a lost answer or a second admin doing the same finishes instead of
/// failing.
pub async fn remove_member(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
  user_id: UserId,
  query: &RemoveMemberQuery,
) -> Result<(), ApiError> {
  let access = load_conversation_for_removal(state, caller, id).await?;
  let is_out_of_reach = is_out_of_reach_in_members_group(state, caller, &access, user_id).await?;
  let audit_target = AuditTarget::new("conversation", id);
  let audit = audit::prepared(
    state,
    caller.user.id,
    "channel_deleted_last_member",
    &audit_target,
  )?;
  let done = state
    .database
    .remove_member_locked(id, user_id, &audit, |facts, maybe_policy| {
      match decide_removal(state, caller, &access, user_id, is_out_of_reach, query, facts)? {
        // data-export.md §4.2: leaving that would delete a held channel is refused, by the policy
        // read under the lock (#2143).
        RemovalStep::DeleteChannel if super::legal_hold::is_held_in(maybe_policy, id)? => {
          Err(ApiError::LegalHold)
        },
        step => Ok(step),
      }
    })
    .await?;
  match done.step {
    RemovalStep::Nothing => return Ok(()),
    RemovalStep::DeleteChannel => {
      super::conversations::announce_deleted(state, id, &done.members, None).await;
      return Ok(());
    },
    RemovalStep::Remove => {},
  }
  if user_id != caller.user.id {
    audit::record(
      state,
      Some(caller.user.id),
      "conversation_member_removed",
      Some(AuditTarget::new("conversation", id)),
      &json!({"user_id": user_id.to_string()}),
    )
    .await?;
  }
  state.hub.publish(
    done.members.iter().copied(),
    &GatewayEvent::MembershipRemove {
      conversation_id: id,
      user_id,
    },
  );
  let kind = if user_id == caller.user.id {
    SystemEventKind::MemberLeft
  } else {
    SystemEventKind::MemberRemoved
  };
  // The import account leaves without a line in the conversation (e2ee.md §4.10), and a members group
  // is never shown as a chat.
  if !done.was_importer && !access.view.conversation.kind.is_members_group() {
    system_events::emit(state, id, kind, Some(caller.user.id), Some(user_id)).await;
  }
  super::calls::evict_from_call(state, id, user_id).await;
  Ok(())
}

/// Changes a member's role (needs `manage_channel_roles`) or the caller's own preferences.
pub async fn update_member(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
  user_id: UserId,
  request: UpdateConversationMemberRequest,
) -> Result<(), ApiError> {
  let access = load_conversation(state, caller, id).await?;
  let request_role = request.maybe_role.clone();
  let is_self = user_id == caller.user.id;
  let has_preferences = request.maybe_notification_level.is_some() || request.maybe_is_favorite.is_some();
  if has_preferences && !is_self {
    return Err(ApiError::Forbidden(
      "preferences can only be changed for yourself".into(),
    ));
  }
  if !access.is_member() && is_self {
    return Err(ApiError::Forbidden("not a member of this conversation".into()));
  }

  if let Some(role) = &request.maybe_role {
    ensure_open_channel(&access)?;
    require(state, caller, Permission::ManageChannelRoles, &access.target())?;
    if matches!(role, ChannelRole::Unknown(_)) {
      return Err(ApiError::InvalidRequest("unknown channel role".into()));
    }
    let members = state.database.list_conversation_members(id).await?;
    let Some(target) = members.iter().find(|m| m.user.id == user_id) else {
      return Err(ApiError::user_not_found());
    };
    if is_privileged(role) {
      // Guests of the instance or of the channel's space (as in `add_member`).
      let maybe_space_role = match access.view.conversation.maybe_space_id {
        Some(space) => state.database.space_role(space, user_id).await?,
        None => None,
      };
      if target.user.kind == teamcraft_proto::UserKind::Guest
        || matches!(maybe_space_role, None | Some(SpaceRole::Guest))
      {
        return Err(ApiError::InvalidRequest(
          "guests can't be channel admins or moderators".into(),
        ));
      }
    }
    if target.role == ChannelRole::Admin
      && *role != ChannelRole::Admin
      && state.database.count_channel_admins(id).await? <= 1
    {
      return Err(ApiError::Conflict("a channel needs at least one admin".into()));
    }
  }
  if let Some(level) = &request.maybe_notification_level
    && matches!(level, teamcraft_proto::NotificationLevel::Unknown(_))
  {
    return Err(ApiError::InvalidRequest("unknown notification level".into()));
  }

  state
    .database
    .update_membership(
      id,
      user_id,
      &MembershipChanges {
        maybe_role: request.maybe_role,
        maybe_notification_level: request.maybe_notification_level,
        maybe_is_favorite: request.maybe_is_favorite,
      },
    )
    .await?;
  if let Some(role) = &request_role {
    audit::record(
      state,
      Some(caller.user.id),
      "conversation_member_role_changed",
      Some(AuditTarget::new("conversation", id)),
      &json!({"user_id": user_id.to_string(), "role": role.as_str()}),
    )
    .await?;
    system_events::emit(
      state,
      id,
      SystemEventKind::RoleChanged,
      Some(caller.user.id),
      Some(user_id),
    )
    .await;
  }
  let members = state.database.conversation_member_ids(id).await?;
  state
    .hub
    .publish(members, &GatewayEvent::ConversationUpdate { conversation_id: id });
  Ok(())
}

pub async fn set_read_position(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
  request: SetReadPositionRequest,
) -> Result<(), ApiError> {
  let access = load_conversation(state, caller, id).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden("not a member of this conversation".into()));
  }
  if state
    .database
    .get_message(id, request.message_id)
    .await?
    .is_none()
  {
    return Err(ApiError::InvalidRequest("unknown message".into()));
  }
  let has_moved = state
    .database
    .set_read_position(id, caller.user.id, request.message_id)
    .await?;
  // A position at or behind the stored one (a retry, another device read further, a lagging
  // client) changes no count: the devices are told only when it moved (unread-model.md step 10).
  if has_moved {
    // Other devices of the same user update their unread markers.
    state.hub.publish(
      [caller.user.id],
      &GatewayEvent::ConversationUpdate { conversation_id: id },
    );
    // The position is stored; a failed count must not fail the request (nor skip the push dismissal
    // and the read receipt below). The devices' next resync repairs the counts.
    if let Err(error) = threads::publish_unread(state, caller.user.id, id).await {
      warn!(conversation_id = %id, %error, "could not send the new unread counts");
    }
  }
  // Phones that show a notification for what was just read remove it.
  tokio::spawn(crate::push::routing::dismiss_read(
    state.clone(),
    caller.user.id,
    id,
    None,
    request.message_id,
  ));
  notifications::publish_read_receipt(
    state,
    caller.user.id,
    &access.view.conversation,
    request.message_id,
  )
  .await?;
  Ok(())
}

/// Adds reaction messages the caller saw to their seen state (notifications.md, "Reactions to my
/// messages"). The server can't tell reactions from other messages; it checks that every ID is a
/// message of the conversation, and the state only grows.
pub async fn mark_reactions_seen(
  state: &AppState,
  caller: &AuthenticatedUser,
  id: ConversationId,
  request: MarkReactionsSeenRequest,
) -> Result<(), ApiError> {
  let mut messages = request.message_ids;
  if messages.is_empty() || messages.len() > MAX_REACTIONS_SEEN_PER_REQUEST {
    return Err(ApiError::InvalidRequest(format!(
      "name 1 to {MAX_REACTIONS_SEEN_PER_REQUEST} messages"
    )));
  }
  messages.sort_unstable();
  messages.dedup();
  let access = load_conversation(state, caller, id).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden("not a member of this conversation".into()));
  }
  if state.database.count_messages_of(id, &messages).await? != messages.len() {
    return Err(ApiError::InvalidRequest("unknown message".into()));
  }
  let max_ids = state.settings.get().limits.max_seen_reactions;
  if state
    .database
    .add_reactions_seen(id, caller.user.id, &messages, max_ids)
    .await?
    .is_none()
  {
    return Err(ApiError::Forbidden("not a member of this conversation".into()));
  }
  // The user's other devices read the conversation again, with the new state.
  state.hub.publish(
    [caller.user.id],
    &GatewayEvent::ConversationUpdate { conversation_id: id },
  );
  Ok(())
}

/// The rules of a removal, on facts read under the conversation's lock: who may remove whom, that
/// an active channel keeps an admin, and that only the last member of a private channel that wasn't
/// imported can delete it by leaving. Anyone can join a public channel and leave it again, and imported
/// history can't come back, so those stay without members, findable for an admin (admin.md §3.1.1).
fn decide_removal(
  state: &AppState,
  caller: &AuthenticatedUser,
  access: &ConversationAccess,
  user_id: UserId,
  is_out_of_reach: bool,
  query: &RemoveMemberQuery,
  facts: &ChannelFacts,
) -> Result<RemovalStep, ApiError> {
  let is_self = user_id == caller.user.id;
  // The import account leaves a DM or notes it imported into like a channel (e2ee.md §4.10).
  let is_importer_leaving = is_self && facts.maybe_importer == Some(caller.user.id);
  // Nobody leaves a members group by itself: it follows the space and the account.
  let is_from_members_group = !is_self && facts.kind.is_members_group();
  if !is_importer_leaving && !facts.is_channel() && !is_from_members_group {
    return Err(ApiError::NotAChannel);
  }
  if !is_self {
    require_removal(state, caller, access)?;
  }
  let Some((_, target_role)) = facts.members.iter().find(|(member, _)| *member == user_id) else {
    return Ok(RemovalStep::Nothing);
  };
  // After the membership: a retry finds nobody to remove, whatever became of the account.
  if is_out_of_reach {
    return Err(ApiError::Forbidden(RANK_REFUSAL.into()));
  }
  // Moderators remove members; removing a moderator or an admin takes the right to manage roles.
  if !is_self && is_privileged(target_role) {
    require(state, caller, Permission::ManageChannelRoles, &access.target())?;
  }
  let admins = facts
    .members
    .iter()
    .filter(|(_, role)| *role == ChannelRole::Admin)
    .count();
  // An archived channel takes no role changes, so its last admin could never get out otherwise; a
  // workspace admin can still assign an owner (admin.md §3.1.1).
  let is_leaving_archived = is_self && facts.is_archived;
  if *target_role == ChannelRole::Admin && facts.members.len() > 1 && admins <= 1 && !is_leaving_archived {
    return Err(ApiError::LastChannelAdmin);
  }
  let can_delete_by_leaving = is_self
    && facts.members.len() == 1
    && facts.is_channel()
    && facts.is_private
    && !facts.is_imported
    && facts.maybe_importer.is_none();
  match (can_delete_by_leaving, query.maybe_delete_if_last) {
    (true, Some(true)) => Ok(RemovalStep::DeleteChannel),
    (true, Some(false)) => Err(ApiError::LastMember),
    _ => Ok(RemovalStep::Remove),
  }
}

/// Whether the target is an admin or owner the caller may not act on, for a removal from a members
/// group: it goes with managing users, so it has their rank rule (`ensure_may_act_on`). Channels
/// have their own rules. Read before the conversation is locked.
async fn is_out_of_reach_in_members_group(
  state: &AppState,
  caller: &AuthenticatedUser,
  access: &ConversationAccess,
  user_id: UserId,
) -> Result<bool, ApiError> {
  if !access.view.conversation.kind.is_members_group() {
    return Ok(false);
  }
  let maybe_role = state.database.get_user_oidc_role(user_id).await?.flatten();
  Ok(!outranks(caller, maybe_role.as_deref()))
}

async fn announce_added(
  state: &AppState,
  id: ConversationId,
  caller: &AuthenticatedUser,
) -> Result<(), ApiError> {
  announce_added_user(state, id, &caller.user).await
}

/// Tells the conversation's members (and the new one) that `user` is in.
pub(crate) async fn announce_added_user(
  state: &AppState,
  id: ConversationId,
  user: &teamcraft_db::User,
) -> Result<(), ApiError> {
  let members = state.database.conversation_member_ids(id).await?;
  state.hub.publish(
    members,
    &GatewayEvent::MembershipAdd {
      conversation_id: id,
      user: user_summary(state, user),
    },
  );
  Ok(())
}

/// Roles that give powers over other members: only somebody who manages roles hands them out or
/// removes their holders.
fn is_privileged(role: &ChannelRole) -> bool {
  matches!(role, ChannelRole::Admin | ChannelRole::Moderator)
}
