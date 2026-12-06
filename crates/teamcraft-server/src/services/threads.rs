//! Followed threads, the threads inbox and unread counts (PLAN.md §3).

use teamcraft_db::{StoredMessage, ThreadActivity, ThreadQuery, ThreadStanding};
use teamcraft_proto::{
  ConversationId, ConversationUnread, GatewayEvent, Id, ListThreadsQuery, ListThreadsResponse, MessageId,
  SetThreadReadRequest, ThreadCounts, ThreadFollowState, ThreadId, ThreadSummary, UnreadResponse, UserId,
};

use super::access::load_conversation;
use super::convert::message_response;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

/// Applies the automatic follow rules for a stored reply, then tells the devices of every follower
/// (their counts changed) and of whoever started following their new counts, in a task of its own.
pub async fn record_reply(
  state: &AppState,
  root: &StoredMessage,
  reply: &StoredMessage,
) -> Result<(), ApiError> {
  let thread = ThreadId::from_snowflake(root.id.snowflake());
  let changed = state
    .database
    .record_thread_activity(&ThreadActivity {
      conversation: reply.conversation_id,
      thread,
      message: reply.id,
      sender: reply.sender_user_id,
      root_sender: root.sender_user_id,
      mentioned: &reply.mentioned_user_ids,
      follows_mentions_by_default: state.policy.get().threads.auto_follows_mentioned_threads,
    })
    .await?;
  // Off the reply's path: a thread with many followers must not delay the sender's send. The
  // order against other updates doesn't matter, clients keep the newest counts.
  let state = state.clone();
  let conversation = reply.conversation_id;
  tokio::spawn(async move {
    announce(&state, conversation, thread, &changed, Announce::WithFollowers).await;
  });
  Ok(())
}

/// Follows a thread; replies written before this moment count as read.
pub async fn follow_thread(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  thread: ThreadId,
) -> Result<(), ApiError> {
  require_thread(state, caller, conversation, thread).await?;
  state
    .database
    .set_thread_follow(caller.user.id, conversation, thread, true)
    .await?;
  announce(
    state,
    conversation,
    thread,
    &[caller.user.id],
    Announce::OnlyThese,
  )
  .await;
  Ok(())
}

/// Unfollows a thread; later replies don't bring it back (only the user's own reply does).
pub async fn unfollow_thread(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  thread: ThreadId,
) -> Result<(), ApiError> {
  require_thread(state, caller, conversation, thread).await?;
  state
    .database
    .set_thread_follow(caller.user.id, conversation, thread, false)
    .await?;
  announce(
    state,
    conversation,
    thread,
    &[caller.user.id],
    Announce::OnlyThese,
  )
  .await;
  Ok(())
}

/// Moves the caller's read position in a followed thread forward.
pub async fn set_thread_read(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  thread: ThreadId,
  request: SetThreadReadRequest,
) -> Result<(), ApiError> {
  require_thread(state, caller, conversation, thread).await?;
  let reply = state
    .database
    .get_message(conversation, request.message_id)
    .await?
    .filter(|message| message.maybe_thread_id == Some(thread))
    .ok_or_else(|| ApiError::InvalidRequest("not a reply in this thread".into()))?;
  if !state
    .database
    .set_thread_read_position(caller.user.id, conversation, thread, reply.id)
    .await?
  {
    return Err(ApiError::Conflict("the thread is not followed".into()));
  }
  announce(
    state,
    conversation,
    thread,
    &[caller.user.id],
    Announce::OnlyThese,
  )
  .await;
  tokio::spawn(crate::push::routing::dismiss_read(
    state.clone(),
    caller.user.id,
    conversation,
    Some(thread),
    reply.id,
  ));
  Ok(())
}

/// The caller's followed threads with unread counts, most recently active first.
pub async fn list_threads(
  state: &AppState,
  caller: &AuthenticatedUser,
  query: ListThreadsQuery,
) -> Result<ListThreadsResponse, ApiError> {
  let limits = &state.settings.get().limits;
  let limit = query
    .maybe_limit
    .unwrap_or(limits.default_page_size)
    .clamp(1, limits.max_page_size);
  let mut rows = state
    .database
    .list_followed_threads(
      caller.user.id,
      &ThreadQuery {
        unread_only: query.unread_only,
        maybe_before: query.maybe_before,
        limit: i64::from(limit),
      },
    )
    .await?;
  let has_more = rows.len() > limit as usize;
  rows.truncate(limit as usize);

  // No capacity hint from the row count: `limit` above caps the page (max_page_size).
  let mut threads = Vec::new();
  for row in rows {
    let maybe_last_reply = state
      .database
      .get_message(row.conversation, row.last_reply)
      .await?
      .map(|message| message_response(&message));
    threads.push(ThreadSummary {
      conversation_id: row.conversation,
      thread_id: row.thread,
      follow_reason: row.reason.into(),
      reply_count: row.reply_count,
      unread_count: row.unread_count,
      mention_count: row.mention_count,
      maybe_last_reply,
      maybe_last_read: row.maybe_last_read,
    });
  }
  Ok(ListThreadsResponse { threads, has_more })
}

/// Unread and mention counts of all conversations and followed threads.
pub async fn get_unread(state: &AppState, caller: &AuthenticatedUser) -> Result<UnreadResponse, ApiError> {
  let max_counted = state.settings.get().limits.max_unread_counted;
  let conversations = state
    .database
    .conversation_unread_counts(caller.user.id, max_counted)
    .await?
    .into_iter()
    .map(|row| ConversationUnread {
      conversation_id: row.conversation,
      unread_count: row.unread_count,
      mention_count: row.mention_count,
    })
    .collect();
  let totals = state.database.thread_unread_totals(caller.user.id).await?;
  // Taken after the counts: a message with a higher ID was created after they were read (issue
  // #259). One still being written while they were read can have a lower ID and be missing from
  // both until the conversation's next `unread_update` or the client's next connection.
  let counted_through = state.next_id()?;
  Ok(UnreadResponse {
    conversations,
    unread_thread_count: totals.unread_thread_count,
    thread_mention_count: totals.mention_count,
    maybe_max_counted: Some(max_counted),
    maybe_counted_through: Some(counted_through),
  })
}

/// Sends the user's devices their new counts of the conversation (issue #183: clients keep their
/// badges from events instead of polling `GET /unread`).
pub async fn publish_unread(
  state: &AppState,
  user: UserId,
  conversation: ConversationId,
) -> Result<(), ApiError> {
  let row = state
    .database
    .conversation_unread_count(conversation, user, state.settings.get().limits.max_unread_counted)
    .await?;
  state.hub.publish(
    [user],
    &GatewayEvent::UnreadUpdate {
      conversation_id: conversation,
      unread_count: row.unread_count,
      mention_count: row.mention_count,
    },
  );
  Ok(())
}

/// The caller must be a member and `thread` must be the root message of a thread in the conversation.
async fn require_thread(
  state: &AppState,
  caller: &AuthenticatedUser,
  conversation: ConversationId,
  thread: ThreadId,
) -> Result<(), ApiError> {
  let access = load_conversation(state, caller, conversation).await?;
  if !access.is_member() {
    return Err(ApiError::Forbidden("only members can follow threads".into()));
  }
  state
    .database
    .get_message(conversation, MessageId::from_snowflake(thread.snowflake()))
    .await?
    .filter(|root| root.maybe_thread_id.is_none())
    .ok_or_else(|| ApiError::InvalidRequest("not the root message of a thread".into()))?;
  Ok(())
}

/// Who [`announce`] tells besides the users it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Announce {
  OnlyThese,
  /// Also every follower of the thread: a new reply changes all their counts.
  WithFollowers,
}

/// Sends each user's devices their standing in the thread (docs/unread-model.md §5 step 9), so
/// they keep the counts instead of reading every followed thread and `GET /unread` again. The
/// change it reports is already stored: a failed count is logged, and the devices' next read of
/// the threads (every connect) repairs what they missed.
async fn announce(
  state: &AppState,
  conversation: ConversationId,
  thread: ThreadId,
  users: &[UserId],
  whom: Announce,
) {
  let standings = match state
    .database
    .thread_standings(conversation, thread, users, whom == Announce::WithFollowers)
    .await
  {
    Ok(standings) => standings,
    Err(error) => {
      tracing::warn!(%error, conversation_id = %conversation, thread_id = %thread, "could not count the thread for its followers");
      return;
    },
  };
  for standing in standings {
    state.hub.publish(
      [standing.user],
      &GatewayEvent::ThreadUpdate {
        conversation_id: conversation,
        thread_id: thread,
        state: follow_state(standing),
      },
    );
  }
}

fn follow_state(standing: ThreadStanding) -> ThreadFollowState {
  match standing.maybe_counts {
    Some(counts) => ThreadFollowState::Following(ThreadCounts {
      follow_reason: counts.reason.into(),
      reply_count: counts.reply_count,
      unread_count: counts.unread_count,
      mention_count: counts.mention_count,
      maybe_last_reply_id: counts.maybe_last_reply,
      maybe_last_read: counts.maybe_last_read,
    }),
    None => ThreadFollowState::Unfollowed,
  }
}
