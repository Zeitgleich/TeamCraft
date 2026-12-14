//! What a notification already told this device about a conversation (issue #1065).
//!
//! A push names the conversation and its sender and, read with the push key, carries the message.
//! Opening that conversation from the notification must show this at once, also when the sync has
//! not brought the conversation or the message yet (a slow link, a channel new to the device, a long
//! backlog). The preview only reads the store and never stores the message itself (only the sync
//! does, in order, so its cursors stay right), so the notification's view is kept here, one record
//! per conversation, until the store has caught up past it.
//!
//! The record also lists the messages pushes announced that the store doesn't hold yet: the app
//! icon badge counts them as if they were stored (docs/unread-model.md §4.6), so a badge set from a
//! push the device couldn't store yet (the preview never stores) still counts every new message.

use serde::{Deserialize, Serialize};
use teamcraft_proto::{ConversationId, MessageId, PushKind, PushWakeUp, ThreadId, UserId};

use crate::error::CoreError;
use crate::push_preview::{PreviewContent, PreviewGap, PushPreview};
use crate::records;
use crate::store::{LocalStore, MessageEdge, Table};

const NOTIFIED_RECORD_PREFIX: &str = "notified/";
/// How many announced messages a conversation's record lists: more than any badge needs between
/// two syncs, and a bound on the record.
const MAX_PENDING_MESSAGES: usize = 64;

/// What the newest notification of a conversation showed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifiedConversation {
  pub conversation_id: ConversationId,
  /// Channel name, or the other participants of a DM.
  pub maybe_name: Option<String>,
  pub is_direct: bool,
  /// The notified message, while the store doesn't have it yet.
  pub maybe_message: Option<NotifiedMessage>,
  /// The messages pushes announced, oldest first, the newest [`MAX_PENDING_MESSAGES`]. Those the
  /// store holds or that were read elsewhere no longer count ([`pending_counts`]).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub pending: Vec<PendingMessage>,
}

/// A message a push announced, for the badge until the store holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingMessage {
  pub message_id: MessageId,
  /// The server pushed it as a mention.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_mention: bool,
}

/// What a conversation's pushes announced that the store doesn't hold yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingCounts {
  pub messages: u32,
  pub mentions: u32,
}

/// The message a notification showed, as far as it could be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifiedMessage {
  pub message_id: MessageId,
  pub maybe_sender_id: Option<UserId>,
  pub maybe_sender_name: Option<String>,
  /// The name is an integration source's: shown marked as a bot.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_sender_source: bool,
  pub content: NotifiedContent,
  /// The thread it replies in: then it is not part of the conversation's own feed.
  pub maybe_thread_id: Option<ThreadId>,
}

/// What of the notified message can be shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NotifiedContent {
  Text {
    text: String,
  },
  File {
    file_name: String,
  },
  /// Not readable here yet (or withheld by the notification settings).
  Unavailable,
}

/// Remembers what `preview` showed of a message, unless an equally new or newer notification of
/// the same conversation is kept already (a retry or a late push). Rings and withdrawals keep
/// nothing, and neither does a preview that names nothing.
pub fn remember(store: &impl LocalStore, preview: &PushPreview) -> Result<(), CoreError> {
  let wake_up = &preview.wake_up;
  let (PushKind::Message | PushKind::Mention, Some(message_id)) = (&wake_up.kind, wake_up.maybe_message_id)
  else {
    return Ok(());
  };
  // A reaction or an edit shows nothing, so there is nothing to show again on opening.
  if preview.maybe_gap == Some(PreviewGap::Hidden) {
    return Ok(());
  }
  let content = NotifiedContent::from(&preview.content);
  if preview.maybe_conversation_name.is_none()
    && preview.maybe_sender_name.is_none()
    && content == NotifiedContent::Unavailable
  {
    return Ok(());
  }
  let key = record_key(wake_up.conversation_id);
  let maybe_kept: Option<NotifiedConversation> = records::get_json(store, Table::Account, &key)?;
  let maybe_kept_message = maybe_kept.as_ref().and_then(|kept| kept.maybe_message.as_ref());
  if maybe_kept_message.is_some_and(|kept| kept.message_id >= message_id) {
    return Ok(());
  }
  let mut pending = maybe_kept
    .as_ref()
    .map(|kept| kept.pending.clone())
    .unwrap_or_default();
  // A thread's replies count in the thread, not in the conversation (docs/unread-model.md §7.6),
  // and system lines ("added you", a notes mention) are not messages at all (§4.2).
  let is_message = !matches!(
    preview.maybe_gap,
    Some(PreviewGap::AddedYou | PreviewGap::MentionedInNotes)
  );
  if wake_up.maybe_thread_id.is_none() && is_message {
    pending.push(PendingMessage {
      message_id,
      is_mention: wake_up.kind == PushKind::Mention,
    });
    let excess = pending.len().saturating_sub(MAX_PENDING_MESSAGES);
    pending.drain(..excess);
  }
  let notified = NotifiedConversation {
    conversation_id: wake_up.conversation_id,
    // A retry without the name keeps the one an earlier notification knew.
    maybe_name: preview
      .maybe_conversation_name
      .clone()
      .or_else(|| maybe_kept.and_then(|kept| kept.maybe_name)),
    is_direct: preview.is_direct,
    maybe_message: Some(NotifiedMessage {
      message_id,
      maybe_sender_id: wake_up.maybe_sender_id,
      maybe_sender_name: preview.maybe_sender_name.clone(),
      is_sender_source: preview.is_sender_source,
      content,
      maybe_thread_id: wake_up.maybe_thread_id,
    }),
    pending,
  };
  records::put_json(store, Table::Account, &key, &notified)
}

/// A `dismiss` says the conversation was read elsewhere up to its message: the messages pushes
/// announced up to there no longer count. A thread's dismiss leaves them: they are the
/// conversation's own.
pub fn note_read_elsewhere(store: &impl LocalStore, wake_up: &PushWakeUp) -> Result<(), CoreError> {
  let (PushKind::Dismiss, Some(read_through), None) =
    (&wake_up.kind, wake_up.maybe_message_id, wake_up.maybe_thread_id)
  else {
    return Ok(());
  };
  let key = record_key(wake_up.conversation_id);
  let Some(mut notified) = records::get_json::<NotifiedConversation>(store, Table::Account, &key)? else {
    return Ok(());
  };
  let before = notified.pending.len();
  notified
    .pending
    .retain(|pending| pending.message_id > read_through);
  if notified.pending.len() == before {
    return Ok(());
  }
  records::put_json(store, Table::Account, &key, &notified)
}

/// Per conversation, the messages pushes announced that the store doesn't hold yet and that
/// weren't read elsewhere: what the badge adds to the device's own count. Reads one record per
/// conversation with a notification kept, and its newest stored message; writes nothing.
pub fn pending_counts(store: &impl LocalStore) -> Result<Vec<(ConversationId, PendingCounts)>, CoreError> {
  let mut counts = Vec::new();
  for (_, bytes) in store.list_prefix(Table::Account, NOTIFIED_RECORD_PREFIX)? {
    let Ok(notified) = serde_json::from_slice::<NotifiedConversation>(&bytes) else {
      continue;
    };
    if notified.pending.is_empty() {
      continue;
    }
    let maybe_newest = store.edge_server_id(notified.conversation_id, MessageEdge::Newest)?;
    let held = |pending: &&PendingMessage| maybe_newest.is_some_and(|newest| newest >= pending.message_id);
    let not_held: Vec<&PendingMessage> = notified.pending.iter().filter(|pending| !held(pending)).collect();
    if not_held.is_empty() {
      continue;
    }
    counts.push((
      notified.conversation_id,
      PendingCounts {
        messages: u32::try_from(not_held.len()).unwrap_or(u32::MAX),
        mentions: u32::try_from(not_held.iter().filter(|pending| pending.is_mention).count())
          .unwrap_or(u32::MAX),
      },
    ));
  }
  Ok(counts)
}

/// What the newest notification showed of `conversation`, for opening it before the sync brought
/// it. The message is left out once the store has caught up to it (it is shown from there, or
/// was deleted meanwhile); nothing is shown once the store knows the conversation too.
///
/// Only reads (issue #2225): the app asks this on a read thread, which never writes, so a record
/// the store caught up with stays until [`forget_caught_up`] drops it on a thread that writes.
pub fn notified_conversation(
  store: &impl LocalStore,
  conversation: ConversationId,
) -> Result<Option<NotifiedConversation>, CoreError> {
  Ok(match look(store, conversation)? {
    Look::Shown(notified) => Some(notified),
    Look::Nothing | Look::CaughtUp => None,
  })
}

/// Whether the store caught up with what a notification of `conversation` showed, so
/// [`forget_caught_up`] has a record to drop.
pub fn is_caught_up(store: &impl LocalStore, conversation: ConversationId) -> Result<bool, CoreError> {
  Ok(matches!(look(store, conversation)?, Look::CaughtUp))
}

/// Drops the record of `conversation`'s notification once the store caught up with it. Looks again
/// first: a notification that came after the read that asked for this is kept.
pub fn forget_caught_up(store: &impl LocalStore, conversation: ConversationId) -> Result<(), CoreError> {
  if matches!(look(store, conversation)?, Look::CaughtUp) {
    store.delete(Table::Account, &record_key(conversation))?;
  }
  Ok(())
}

/// What the store holds of a conversation's notification, measured against what it caught up to.
enum Look {
  /// No notification is kept.
  Nothing,
  /// The store has the conversation and is past the notified message: the record has done its job.
  CaughtUp,
  /// Still worth showing; without the message once the store passed it.
  Shown(NotifiedConversation),
}

fn look(store: &impl LocalStore, conversation: ConversationId) -> Result<Look, CoreError> {
  let key = record_key(conversation);
  let Some(mut notified) = records::get_json::<NotifiedConversation>(store, Table::Account, &key)? else {
    return Ok(Look::Nothing);
  };
  let maybe_newest = store.edge_server_id(conversation, MessageEdge::Newest)?;
  if let (Some(message), Some(newest)) = (&notified.maybe_message, maybe_newest)
    && newest >= message.message_id
  {
    notified.maybe_message = None;
  }
  let is_conversation_stored = store
    .get(Table::Conversations, &conversation.to_string())?
    .is_some();
  if notified.maybe_message.is_none() && is_conversation_stored {
    return Ok(Look::CaughtUp);
  }
  Ok(Look::Shown(notified))
}

fn record_key(conversation: ConversationId) -> String {
  format!("{NOTIFIED_RECORD_PREFIX}{conversation}")
}

impl From<&PreviewContent> for NotifiedContent {
  fn from(content: &PreviewContent) -> Self {
    match content {
      PreviewContent::Text(text) => Self::Text { text: text.clone() },
      PreviewContent::File { file_name, .. } => Self::File {
        file_name: file_name.clone(),
      },
      PreviewContent::Unavailable => Self::Unavailable,
    }
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{ClientMessageId, Id, PushWakeUp, Snowflake};

  use super::*;
  use crate::store::{MemoryStore, MessageContent, StoredMessage};

  const CONVERSATION: i64 = 10;

  #[test]
  fn a_notified_message_is_kept_until_the_store_has_it() {
    let store = MemoryStore::new();
    remember(&store, &preview(5, "lunch?")).unwrap();
    let notified = notified_conversation(&store, conversation()).unwrap().unwrap();
    assert_eq!(notified.maybe_name.as_deref(), Some("planning"));
    let message = notified.maybe_message.unwrap();
    assert_eq!(message.message_id, message_id(5));
    assert_eq!(message.maybe_sender_name.as_deref(), Some("Alice"));
    assert_eq!(
      message.content,
      NotifiedContent::Text {
        text: "lunch?".into()
      }
    );

    // The sync stored the conversation and caught up past the message: nothing left to add.
    store_conversation(&store);
    store.upsert_message(&stored_message(5)).unwrap();
    assert_eq!(notified_conversation(&store, conversation()).unwrap(), None);
    // Reading wrote nothing (issue #2225): the record goes on a thread that writes.
    assert!(is_caught_up(&store, conversation()).unwrap());
    assert!(
      store
        .get(Table::Account, &record_key(conversation()))
        .unwrap()
        .is_some()
    );
    forget_caught_up(&store, conversation()).unwrap();
    assert!(
      store
        .get(Table::Account, &record_key(conversation()))
        .unwrap()
        .is_none()
    );
    assert!(!is_caught_up(&store, conversation()).unwrap());
  }

  #[test]
  fn forgetting_keeps_a_notification_that_came_after_the_read() {
    let store = MemoryStore::new();
    remember(&store, &preview(5, "lunch?")).unwrap();
    store_conversation(&store);
    store.upsert_message(&stored_message(5)).unwrap();
    assert!(is_caught_up(&store, conversation()).unwrap());
    // A newer push lands between the read and the write that would drop the record.
    remember(&store, &preview(6, "and coffee?")).unwrap();
    forget_caught_up(&store, conversation()).unwrap();
    let notified = notified_conversation(&store, conversation()).unwrap().unwrap();
    assert_eq!(notified.maybe_message.unwrap().message_id, message_id(6));
  }

  #[test]
  fn the_message_is_dropped_once_the_store_passed_it_even_without_the_conversation() {
    let store = MemoryStore::new();
    remember(&store, &preview(5, "lunch?")).unwrap();
    store.upsert_message(&stored_message(6)).unwrap();
    let notified = notified_conversation(&store, conversation()).unwrap().unwrap();
    assert_eq!(notified.maybe_message, None);
    assert_eq!(notified.maybe_name.as_deref(), Some("planning"));
  }

  #[test]
  fn an_older_or_repeated_notification_never_replaces_a_newer_one() {
    let store = MemoryStore::new();
    remember(&store, &preview(7, "newer")).unwrap();
    remember(&store, &preview(6, "older")).unwrap();
    let mut retry = preview(7, "x");
    retry.content = PreviewContent::Unavailable;
    remember(&store, &retry).unwrap();
    let message = notified_conversation(&store, conversation())
      .unwrap()
      .unwrap()
      .maybe_message
      .unwrap();
    assert_eq!(message.content, NotifiedContent::Text { text: "newer".into() });
  }

  #[test]
  fn a_later_notification_without_the_name_keeps_the_known_one() {
    let store = MemoryStore::new();
    remember(&store, &preview(5, "first")).unwrap();
    let mut later = preview(6, "second");
    later.maybe_conversation_name = None;
    remember(&store, &later).unwrap();
    let notified = notified_conversation(&store, conversation()).unwrap().unwrap();
    assert_eq!(notified.maybe_name.as_deref(), Some("planning"));
    assert_eq!(notified.maybe_message.unwrap().message_id, message_id(6));
  }

  #[test]
  fn rings_withdrawals_and_empty_previews_keep_nothing() {
    let store = MemoryStore::new();
    let mut ring = preview(5, "x");
    ring.wake_up.kind = PushKind::Call;
    remember(&store, &ring).unwrap();
    let mut dismiss = preview(5, "x");
    dismiss.wake_up.kind = PushKind::Dismiss;
    remember(&store, &dismiss).unwrap();
    let mut generic = preview(5, "x");
    generic.maybe_conversation_name = None;
    generic.maybe_sender_name = None;
    generic.content = PreviewContent::Unavailable;
    remember(&store, &generic).unwrap();
    assert_eq!(notified_conversation(&store, conversation()).unwrap(), None);
  }

  /// Issue #1115: the app stays alive while the extension shows a push; opening the conversation
  /// shows what the extension stored, without a relaunch.
  #[cfg(feature = "sealed-sqlite")]
  #[test]
  fn what_the_extension_remembers_reaches_a_running_app() {
    use teamcraft_crypto::secret::SymmetricKey;

    use crate::store::{SealedSqliteStore, StaticKeySource, TrackedStore};

    let directory = std::env::temp_dir().join(format!(
      "teamcraft-notified-{}",
      rand_core::RngCore::next_u64(&mut rand_core::OsRng)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut rand_core::OsRng);
    let app = TrackedStore::with_message_cache(
      SealedSqliteStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap(),
      1 << 20,
    );
    let extension = SealedSqliteStore::open(&path, &StaticKeySource::new(key)).unwrap();
    assert_eq!(notified_conversation(&app, conversation()).unwrap(), None);

    remember(&extension, &preview(5, "lunch?")).unwrap();

    let notified = notified_conversation(&app, conversation()).unwrap().unwrap();
    assert_eq!(notified.maybe_message.unwrap().message_id, message_id(5));
    drop((app, extension));
    std::fs::remove_dir_all(&directory).unwrap();
  }

  mod pending {
    use super::*;

    #[test]
    fn announced_messages_count_until_the_store_holds_them() {
      let store = MemoryStore::new();
      remember(&store, &preview(5, "one")).unwrap();
      remember(&store, &mention(6)).unwrap();
      // A retry of the same message counts once.
      remember(&store, &preview(6, "again")).unwrap();
      assert_eq!(
        counts(&store),
        Some(PendingCounts {
          messages: 2,
          mentions: 1
        })
      );

      // The sync stored the first: only the second is left to add.
      store_conversation(&store);
      store.upsert_message(&stored_message(5)).unwrap();
      assert_eq!(
        counts(&store),
        Some(PendingCounts {
          messages: 1,
          mentions: 1
        })
      );
      store.upsert_message(&stored_message(6)).unwrap();
      assert_eq!(counts(&store), None);
    }

    #[test]
    fn read_elsewhere_ends_what_it_covers() {
      let store = MemoryStore::new();
      for message in [5, 6, 7] {
        remember(&store, &preview(message, "hi")).unwrap();
      }
      note_read_elsewhere(&store, &dismiss(6, None)).unwrap();
      assert_eq!(
        counts(&store),
        Some(PendingCounts {
          messages: 1,
          mentions: 0
        })
      );
      // A thread's dismiss leaves the conversation's own messages.
      note_read_elsewhere(&store, &dismiss(7, Some(9))).unwrap();
      assert_eq!(
        counts(&store),
        Some(PendingCounts {
          messages: 1,
          mentions: 0
        })
      );
      note_read_elsewhere(&store, &dismiss(7, None)).unwrap();
      assert_eq!(counts(&store), None);
    }

    #[test]
    fn thread_replies_and_hidden_changes_add_nothing() {
      let store = MemoryStore::new();
      let mut reply = preview(5, "in a thread");
      reply.wake_up.maybe_thread_id = Some(ThreadId::from_snowflake(Snowflake::new(9).unwrap()));
      remember(&store, &reply).unwrap();
      let mut reaction = preview(6, "");
      reaction.maybe_gap = Some(PreviewGap::Hidden);
      remember(&store, &reaction).unwrap();
      assert_eq!(counts(&store), None);
    }

    #[test]
    fn the_line_that_added_the_user_is_not_a_message() {
      let store = MemoryStore::new();
      let mut added = preview(5, "");
      added.maybe_gap = Some(PreviewGap::AddedYou);
      remember(&store, &added).unwrap();
      remember(&store, &preview(6, "first")).unwrap();
      remember(&store, &preview(7, "second")).unwrap();
      let mut notes = preview(8, "");
      notes.maybe_gap = Some(PreviewGap::MentionedInNotes);
      remember(&store, &notes).unwrap();
      // The badge adds the two texts, like the row's unread count (§4.2); the line still opens
      // the conversation from the notification.
      assert_eq!(
        counts(&store),
        Some(PendingCounts {
          messages: 2,
          mentions: 0
        })
      );
      assert!(notified_conversation(&store, conversation()).unwrap().is_some());
    }

    #[test]
    fn the_list_is_bounded() {
      let store = MemoryStore::new();
      let total = MAX_PENDING_MESSAGES as i64 + 10;
      for message in 1..=total {
        remember(&store, &preview(message, "hi")).unwrap();
      }
      assert_eq!(
        counts(&store),
        Some(PendingCounts {
          messages: MAX_PENDING_MESSAGES as u32,
          mentions: 0
        })
      );
    }

    fn counts(store: &MemoryStore) -> Option<PendingCounts> {
      let all = pending_counts(store).unwrap();
      assert!(all.len() <= 1);
      all.first().map(|(id, counts)| {
        assert_eq!(*id, conversation());
        *counts
      })
    }

    fn mention(message: i64) -> PushPreview {
      let mut preview = preview(message, "@me");
      preview.wake_up.kind = PushKind::Mention;
      preview
    }

    fn dismiss(read_through: i64, maybe_thread: Option<i64>) -> PushWakeUp {
      PushWakeUp {
        kind: PushKind::Dismiss,
        maybe_thread_id: maybe_thread.map(|raw| ThreadId::from_snowflake(Snowflake::new(raw).unwrap())),
        ..preview(read_through, "").wake_up
      }
    }
  }

  fn preview(message: i64, text: &str) -> PushPreview {
    PushPreview {
      wake_up: PushWakeUp {
        kind: PushKind::Message,
        conversation_id: conversation(),
        maybe_message_id: Some(message_id(message)),
        maybe_sender_id: Some(UserId::from_snowflake(Snowflake::new(3).unwrap())),
        is_urgent: false,
        maybe_thread_id: None,
        maybe_call_id: None,
        maybe_sent_at: None,
        maybe_meeting: None,
        maybe_message: None,
      },
      maybe_conversation_name: Some("planning".into()),
      maybe_sender_name: Some("Alice".into()),
      is_sender_source: false,
      maybe_sender_source_picture: None,
      maybe_channel_image_version: None,
      content: PreviewContent::Text(text.into()),
      maybe_picture: None,
      is_direct: false,
      is_silent: false,
      is_conversation_verified: true,
      maybe_gap: None,
      maybe_notes: None,
    }
  }

  fn conversation() -> ConversationId {
    ConversationId::from_snowflake(Snowflake::new(CONVERSATION).unwrap())
  }

  fn message_id(id: i64) -> MessageId {
    MessageId::from_snowflake(Snowflake::new(id).unwrap())
  }

  fn store_conversation(store: &MemoryStore) {
    store
      .put(Table::Conversations, &conversation().to_string(), b"{}")
      .unwrap();
  }

  fn stored_message(id: i64) -> StoredMessage {
    StoredMessage {
      conversation_id: conversation(),
      client_message_id: ClientMessageId::from_bytes([id as u8; 16]),
      maybe_server_id: Some(message_id(id)),
      sender_user_id: UserId::from_snowflake(Snowflake::new(3).unwrap()),
      maybe_thread_id: None,
      sent_at_ms: 0,
      content: MessageContent::Text {
        body: "hello".into(),
        mentions: Vec::new(),
        meta: Default::default(),
      },
      is_edited: false,
      edits: Vec::new(),
      maybe_edit_id: None,
      is_pinned: false,
      maybe_verified_commit: None,
      maybe_server_change: None,
      maybe_unreadable: None,
    }
  }
}
