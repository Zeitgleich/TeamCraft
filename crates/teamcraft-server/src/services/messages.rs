use std::collections::HashSet;

use teamcraft_db::{Conversation, HistoryQuery, NewMessage, StoredMessage};
use teamcraft_proto::{
  ConversationId, ConversationKind, GatewayEvent, Id, ListMessagesQuery, ListMessagesResponse, MessageId,
  MessageResponse, Permission, SendMessageRequest, Target, ThreadId, UserId,
};
use tracing::warn;

use super::access::{allows, load_conversation, require, sees_all_history};
use super::convert::message_response;
use super::{presence, threads, urgent};
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

pub(super) const MAX_CONTENT_KEY_ID_BYTES: usize = 64;

/// The stored message and whether this call created it (a repeated client ID returns the old one).
pub struct Sent {
  pub message: MessageResponse,
  pub is_new: bool,
}

/// Stores an opaque ciphertext and fans it out to the conversation's members over the gateway.
/// The server never sees plaintext (ARCHITECTURE.md §4.3).
pub async fn send_message(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  request: SendMessageRequest,
) -> Result<Sent, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  require(state, caller, Permission::CreatePost, &access.target())?;

  let limits = &state.settings.get().limits;
  if request.ciphertext.is_empty() {
    return Err(ApiError::InvalidRequest("ciphertext must not be empty".into()));
  }
  if request.ciphertext.len() > limits.max_ciphertext_bytes {
    return Err(ApiError::PayloadTooLarge(format!(
      "ciphertext exceeds {} bytes",
      limits.max_ciphertext_bytes
    )));
  }
  if request.content_key_id.is_empty() || request.content_key_id.len() > MAX_CONTENT_KEY_ID_BYTES {
    return Err(ApiError::InvalidRequest(
      "content_key_id has an invalid size".into(),
    ));
  }
  check_mention_count(state, caller, &access.target(), request.mentioned_user_ids.len())?;
  let is_importing = super::import::is_importing(state, caller.user.id);
  if !is_importing
    && let Err(refused) = check_large_mention(state, caller.user.id, request.mentioned_user_ids.len())
  {
    // A retry of a message stored before the budget ran out still gets its answer: it costs nothing.
    let maybe_stored = state
      .database
      .get_message_by_client_id(conversation, request.client_message_id)
      .await?;
    if maybe_stored.is_none() {
      return Err(refused);
    }
  }
  if !state
    .database
    .is_active_device_of(caller.user.id, request.device_id)
    .await?
  {
    return Err(ApiError::device_not_found());
  }

  let members: HashSet<_> = state
    .database
    .conversation_member_ids(conversation)
    .await?
    .into_iter()
    .collect();
  if let Some(stranger) = request
    .mentioned_user_ids
    .iter()
    .find(|user| !members.contains(user))
  {
    return Err(ApiError::InvalidRequest(format!(
      "mentioned user {stranger} is not in the conversation"
    )));
  }
  if request.maybe_thread_id.is_some() && !state.policy.get().threads.is_threaded_view_enabled {
    return Err(ApiError::Forbidden(
      "threads are turned off in this workspace".into(),
    ));
  }
  let maybe_thread_root = match request.maybe_thread_id {
    Some(thread) => Some(thread_root(state, conversation, thread).await?),
    None => None,
  };

  let mut mentioned = request.mentioned_user_ids.clone();
  mentioned.sort_unstable();
  mentioned.dedup();
  let outcome = state
    .database
    .store_message(&NewMessage {
      id: state.next_id()?,
      client_message_id: request.client_message_id,
      conversation_id: conversation,
      sender_user_id: caller.user.id,
      sender_device_id: request.device_id,
      maybe_thread_id: request.maybe_thread_id,
      mentioned_user_ids: &mentioned,
      is_urgent: request.is_urgent,
      is_withdrawal: request.maybe_deletes.is_some(),
      content_key_id: request.content_key_id.as_slice(),
      ciphertext: request.ciphertext.as_slice(),
    })
    .await?;

  // data-export.md §4.2: a withdrawal of an own message removes its ciphertext, or keeps it marked
  // deleted under a legal hold. Also on a repeat, which completes one a crash interrupted.
  if let Some(target) = request.maybe_deletes {
    super::legal_hold::withdraw_message(state, conversation, caller.user.id, target).await?;
  }
  let response = message_response(&outcome.message);
  if outcome.is_new {
    // The import account's announcements (people it added, a channel it archived) are part of
    // the import: synced quietly like the imported messages, never pushed (e2ee.md §4.10).
    if is_importing {
      deliver_quietly(
        state,
        &access.view.conversation.kind,
        &outcome.message,
        members,
        maybe_thread_root.as_ref(),
        time::OffsetDateTime::now_utc(),
      )
      .await?;
    } else {
      spend_large_mention(state, caller.user.id, mentioned.len());
      let audience = Audience {
        members,
        is_channel_mention: request.is_channel_mention
          && allows(state, caller, &Permission::UseChannelMentions, &access.target()),
      };
      deliver_stored(
        state,
        &access.view.conversation,
        &outcome.message,
        audience,
        maybe_thread_root.as_ref(),
        time::OffsetDateTime::now_utc(),
      )
      .await?;
    }
    // Sending is the surest sign the user is there (gateway.md, "Presence"). A failure here
    // doesn't fail the send: the message is stored and delivered.
    if let Err(error) = presence::note_user_action(state, caller.user.id, request.device_id).await {
      warn!(%error, "presence refresh after a sent message failed");
    }
  }
  Ok(Sent {
    message: response,
    is_new: outcome.is_new,
  })
}

/// The limits on who a message may name. Which of the named IDs came from a group is inside the
/// ciphertext, so a server that can't read it enforces `use_group_mentions` the only way it can: a
/// sender without the permission may name only a few people per message (docs/e2ee.md §4.4).
pub(super) fn check_mention_count(
  state: &AppState,
  caller: &AuthenticatedUser,
  target: &Target,
  count: usize,
) -> Result<(), ApiError> {
  let limits = &state.settings.get().limits;
  if count > limits.max_mentions_per_message {
    return Err(ApiError::InvalidRequest("too many mentions".into()));
  }
  if count > limits.max_mentions_without_group_mentions
    && !allows(state, caller, &Permission::UseGroupMentions, target)
  {
    return Err(ApiError::Forbidden(format!(
      "missing permission {}",
      Permission::UseGroupMentions
    )));
  }
  Ok(())
}

/// Whether a message naming `count` people is a large mention (notifications.md, "Group
/// mentions"): more than a sender without `use_group_mentions` may name.
fn is_large_mention(state: &AppState, count: usize) -> bool {
  count > state.settings.get().limits.max_mentions_without_group_mentions
}

/// Refuses a large mention with `429` while the sender's hourly budget is used up; the device's
/// outbox sends it again later. Spends nothing: see [`spend_large_mention`].
pub(super) fn check_large_mention(state: &AppState, sender: UserId, count: usize) -> Result<(), ApiError> {
  if !is_large_mention(state, count) {
    return Ok(());
  }
  let per_hour = state.settings.get().limits.max_large_mentions_per_user_per_hour;
  state
    .rate_limits
    .check_large_mention(sender, per_hour, std::time::Instant::now())
}

/// Spends the budget for a large mention once the server stored it as a new message, so a retry
/// of a message it already has costs nothing.
pub(super) fn spend_large_mention(state: &AppState, sender: UserId, count: usize) {
  if !is_large_mention(state, count) {
    return;
  }
  let per_hour = state.settings.get().limits.max_large_mentions_per_user_per_hour;
  state
    .rate_limits
    .spend_large_mention(sender, per_hour, std::time::Instant::now());
}

/// A thread's root, which must be a top-level message of the conversation, with threads turned on.
pub(super) async fn thread_root(
  state: &AppState,
  conversation: ConversationId,
  thread: ThreadId,
) -> Result<StoredMessage, ApiError> {
  if !state.policy.get().threads.is_threaded_view_enabled {
    return Err(ApiError::Forbidden(
      "threads are turned off in this workspace".into(),
    ));
  }
  state
    .database
    .get_message(conversation, MessageId::from_snowflake(thread.snowflake()))
    .await?
    .filter(|root| root.maybe_thread_id.is_none())
    .ok_or_else(|| ApiError::InvalidRequest("thread root is not a message of this conversation".into()))
}

/// Who a stored message goes to besides those it names.
pub(super) struct Audience {
  pub members: HashSet<UserId>,
  /// It addresses the whole conversation and the sender may do that
  /// ([`SendMessageRequest::is_channel_mention`]); not stored with the message, only routed.
  pub is_channel_mention: bool,
}

/// What follows a freshly stored message: thread records, urgent reminders, the gateway and the push.
/// A scheduled message goes the same way at its release (docs/scheduled-messages.md).
pub(super) async fn deliver_stored(
  state: &AppState,
  conversation: &Conversation,
  message: &StoredMessage,
  audience: Audience,
  maybe_thread_root: Option<&StoredMessage>,
  now: time::OffsetDateTime,
) -> Result<(), ApiError> {
  deliver_quietly(
    state,
    &conversation.kind,
    message,
    audience.members,
    maybe_thread_root,
    now,
  )
  .await?;
  tokio::spawn(crate::push::routing::notify_message(
    state.clone(),
    crate::push::routing::NewMessageEvent {
      conversation: conversation.id,
      kind: conversation.kind.clone(),
      message: message.id,
      sender: message.sender_user_id,
      mentioned: message.mentioned_user_ids.clone(),
      maybe_thread: message.maybe_thread_id,
      is_urgent: message.is_urgent,
      is_channel_mention: audience.is_channel_mention,
      is_integration: conversation.is_integration,
      maybe_pushed: crate::push::routing::pushed_message(message),
    },
  ));
  Ok(())
}

/// [`deliver_stored`] without the push.
async fn deliver_quietly(
  state: &AppState,
  kind: &ConversationKind,
  message: &StoredMessage,
  members: HashSet<UserId>,
  maybe_thread_root: Option<&StoredMessage>,
  now: time::OffsetDateTime,
) -> Result<(), ApiError> {
  if let Some(root) = maybe_thread_root {
    threads::record_reply(state, root, message).await?;
  }
  urgent::schedule_reminders(state, kind, message, now).await?;
  state.hub.publish(
    members,
    &GatewayEvent::MessageCreate {
      message: message_response(message),
    },
  );
  Ok(())
}

/// One page of history, newest first (or oldest first with `after`). Guests and channels with the
/// `from_join` policy only see messages created after the caller joined.
pub async fn list_messages(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  query: ListMessagesQuery,
) -> Result<ListMessagesResponse, ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  let Some(membership) = &access.view.maybe_membership else {
    return Err(ApiError::Forbidden("only members can read messages".into()));
  };
  if query.maybe_before.is_some() && query.maybe_after.is_some() {
    return Err(ApiError::InvalidRequest("use either before or after".into()));
  }

  let limits = &state.settings.get().limits;
  let limit = query
    .maybe_limit
    .unwrap_or(limits.default_page_size)
    .clamp(1, limits.max_page_size);
  let sees_all_history = sees_all_history(caller, &access.view);
  let mut messages = state
    .database
    .list_messages(&HistoryQuery {
      conversation,
      maybe_before: query.maybe_before,
      maybe_after: query.maybe_after,
      maybe_not_before: if sees_all_history {
        None
      } else {
        Some(membership.joined_floor)
      },
      // A DM's participants get its imported history, which predates their joining (e2ee.md §4.10).
      sees_imported: matches!(
        access.view.conversation.kind,
        ConversationKind::Dm | ConversationKind::Group
      ),
      limit: i64::from(limit),
    })
    .await?;

  let has_more = messages.len() > limit as usize;
  messages.truncate(limit as usize);
  Ok(ListMessagesResponse {
    messages: messages.iter().map(message_response).collect(),
    has_more,
  })
}
