//! Which messages stand under one name, one rule for every app (#2842). Desktop and web call it per
//! row as they draw one. Android and iOS keep a copy (`Feed.kt`, `Feed.swift`), because handing them
//! every row through the ffi on the UI thread costs milliseconds per message. The cases in
//! `golden/rules/message_blocks.json` are run by the tests of all three: change the rule there first.
//!
//! What else comes between two messages (a date, the unread line, a hole in the history) is the
//! app's: it draws those, and none of them has a message after it that goes on a block.

use crate::model::{ImportedAuthorView, Message, MessageKind, MessageSource, TimestampMs, UserId};

/// Messages one person writes less than this apart form one block of bubbles (one header, as in
/// most chat apps); every platform groups them alike.
pub const MESSAGE_BLOCK_WINDOW_MS: i64 = 5 * 60_000;

/// What a message's row says about its block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockRow<'a> {
  pub author: UserId,
  /// Sources of one bot share the bot's account.
  pub maybe_source: Option<&'a MessageSource>,
  /// Imported messages of different people without an account share an account's ID.
  pub maybe_imported_author: Option<&'a ImportedAuthorView>,
  pub sent_at: TimestampMs,
  /// The day the row stands under in the user's time zone, as any number that differs per day.
  pub local_day: i64,
  /// Drawn as a line or tile of its own, without a name above it: a join, a change, a call.
  pub is_line: bool,
}

impl<'a> BlockRow<'a> {
  /// The row of `message` in a list that draws only what people wrote as bubbles.
  pub fn of(message: &'a Message, local_day: i64) -> Self {
    Self {
      author: message.author,
      maybe_source: message.maybe_source.as_deref(),
      maybe_imported_author: message.maybe_imported.as_ref().map(|mark| &mark.author),
      sent_at: message.sent_at,
      local_day,
      is_line: !matches!(message.kind, MessageKind::User),
    }
  }

  /// Whether the row goes under the name of `previous`, the row right before it. A message without
  /// text (a photo, a deleted one) does too.
  pub fn continues(&self, previous: &Self) -> bool {
    !self.is_line
      && !previous.is_line
      && self.author == previous.author
      && self.maybe_source == previous.maybe_source
      && self.maybe_imported_author == previous.maybe_imported_author
      && self.sent_at - previous.sent_at < MESSAGE_BLOCK_WINDOW_MS
      && self.local_day == previous.local_day
  }
}
