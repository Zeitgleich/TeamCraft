use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{ConversationId, MessageId, MessageResponse, ThreadId};

wire_enum! {
  /// Why a user follows a thread.
  pub enum ThreadFollowReason {
    /// The user wrote the root message and somebody replied.
    Started => "started",
    /// The user replied in the thread.
    Replied => "replied",
    /// The user was mentioned in the thread.
    Mentioned => "mentioned",
    /// The user followed the thread themselves.
    Manual => "manual",
  }
}

/// A followed thread in the threads inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ThreadSummary {
  pub conversation_id: ConversationId,
  /// The root message.
  pub thread_id: ThreadId,
  pub follow_reason: ThreadFollowReason,
  pub reply_count: u32,
  /// Replies by others after the user's thread read position.
  pub unread_count: u32,
  /// Unread replies that mention the user.
  pub mention_count: u32,
  /// The newest reply (ciphertext), for the preview.
  #[serde(rename = "last_reply", default, skip_serializing_if = "Option::is_none")]
  pub maybe_last_reply: Option<MessageResponse>,
  /// The user's thread read position: the newest reply they read on any device. Absent while they
  /// read none (they follow from before the first reply) and from servers before 1.0.51.
  #[serde(
    rename = "last_read_message_id",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub maybe_last_read: Option<MessageId>,
}

/// Where a user stands in one thread after a change, as `thread_update` carries it
/// (docs/unread-model.md §4.2, "Thread unread"): the client keeps it instead of reading every
/// followed thread and `GET /unread` again.
///
/// On the wire one flat object, `{"follow": "following", "follow_reason": …, "reply_count": …}` or
/// `{"follow": "unfollowed"}` ([`ThreadFollowWire`]): a plain struct decodes with less code in the
/// web bundle than a tagged enum inside the tagged gateway event.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ThreadFollowWire", into = "ThreadFollowWire")]
pub enum ThreadFollowState {
  /// The user follows the thread; its counts relative to their read position.
  Following(ThreadCounts),
  /// The user doesn't follow the thread (unfollowed it, or left the conversation).
  Unfollowed,
  /// A state this version does not know (or a server that sends none, or a `following` without
  /// its counts): the client keeps what it has until its next read of the threads.
  #[default]
  Unknown,
}

/// A followed thread's counts for one user, as [`ThreadSummary`] has them without the preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadCounts {
  pub follow_reason: ThreadFollowReason,
  pub reply_count: u32,
  /// Replies by others after the user's thread read position.
  pub unread_count: u32,
  /// Unread replies that mention the user.
  pub mention_count: u32,
  /// The newest reply, by anyone.
  pub maybe_last_reply_id: Option<MessageId>,
  /// The user's thread read position, as in [`ThreadSummary::maybe_last_read`].
  pub maybe_last_read: Option<MessageId>,
}

wire_enum! {
  /// [`ThreadFollowState`]'s tag on the wire.
  enum ThreadFollowTag {
    Following => "following",
    Unfollowed => "unfollowed",
  }
}

/// [`ThreadFollowState`] as it travels: every field optional, the tag says which apply.
#[derive(Default, Serialize, Deserialize)]
struct ThreadFollowWire {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  follow: Option<ThreadFollowTag>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  follow_reason: Option<ThreadFollowReason>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  reply_count: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  unread_count: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  mention_count: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  last_reply_id: Option<MessageId>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  last_read_message_id: Option<MessageId>,
}

impl From<ThreadFollowWire> for ThreadFollowState {
  fn from(wire: ThreadFollowWire) -> Self {
    match wire.follow {
      Some(ThreadFollowTag::Following) => match (
        wire.follow_reason,
        wire.reply_count,
        wire.unread_count,
        wire.mention_count,
      ) {
        (Some(follow_reason), Some(reply_count), Some(unread_count), Some(mention_count)) => {
          Self::Following(ThreadCounts {
            follow_reason,
            reply_count,
            unread_count,
            mention_count,
            maybe_last_reply_id: wire.last_reply_id,
            maybe_last_read: wire.last_read_message_id,
          })
        },
        _ => Self::Unknown,
      },
      Some(ThreadFollowTag::Unfollowed) => Self::Unfollowed,
      Some(ThreadFollowTag::Unknown(_)) | None => Self::Unknown,
    }
  }
}

impl From<ThreadFollowState> for ThreadFollowWire {
  fn from(state: ThreadFollowState) -> Self {
    match state {
      ThreadFollowState::Following(counts) => Self {
        follow: Some(ThreadFollowTag::Following),
        follow_reason: Some(counts.follow_reason),
        reply_count: Some(counts.reply_count),
        unread_count: Some(counts.unread_count),
        mention_count: Some(counts.mention_count),
        last_reply_id: counts.maybe_last_reply_id,
        last_read_message_id: counts.maybe_last_read,
      },
      ThreadFollowState::Unfollowed => Self {
        follow: Some(ThreadFollowTag::Unfollowed),
        ..Self::default()
      },
      ThreadFollowState::Unknown => Self::default(),
    }
  }
}

/// Query of `GET /api/v1/threads`: followed threads, most recently active first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListThreadsQuery {
  /// Only threads with unread replies.
  #[serde(default)]
  pub unread_only: bool,
  /// Only threads whose newest reply is older than this message ID.
  #[serde(rename = "before", default, skip_serializing_if = "Option::is_none")]
  pub maybe_before: Option<MessageId>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListThreadsResponse {
  pub threads: Vec<ThreadSummary>,
  pub has_more: bool,
}

/// Body of `PUT /api/v1/conversations/{id}/threads/{thread_id}/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SetThreadReadRequest {
  /// The newest reply the user has seen.
  pub message_id: MessageId,
}

/// Unread state of one conversation (top-level messages; thread replies count in the threads). The
/// counts cover at most the newest `limits.max_unread_counted` (default 1000) unread messages: a count
/// at that value means "that many or more", and mentions are counted among those messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ConversationUnread {
  pub conversation_id: ConversationId,
  pub unread_count: u32,
  /// Unread messages that mention the user.
  pub mention_count: u32,
}

/// Response of `GET /api/v1/unread`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UnreadResponse {
  /// Only conversations with something unread.
  pub conversations: Vec<ConversationUnread>,
  /// Followed threads with unread replies.
  pub unread_thread_count: u32,
  /// Unread thread replies that mention the user.
  pub thread_mention_count: u32,
  /// `limits.max_unread_counted`: the highest count the server reports for a conversation, so a
  /// client that counts new messages itself stops there too. Absent from servers before 1.0.1.
  #[serde(rename = "max_counted", default, skip_serializing_if = "Option::is_none")]
  pub maybe_max_counted: Option<u32>,
  /// An ID taken after the counts were read: messages with a higher ID are not in them. A client
  /// that counts live `message_create` events itself counts only those, so events that queued
  /// while this answer was on its way are not counted twice. Absent from servers before 1.0.2.
  #[serde(rename = "counted_through", default, skip_serializing_if = "Option::is_none")]
  pub maybe_counted_through: Option<MessageId>,
}
