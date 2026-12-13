//! Each conversation's unread summary on SQLCipher (docs/unread-model.md §4.3 `ConversationSummary`,
//! §4.4): the counting rows after the read position, how many mention the user, the first of
//! them and the newest activity, kept in `conversation_summary` beside the feed length and written
//! in the transaction of every write that changes them, so a reader takes them in O(1).
//!
//! The counts hold for one start and one revision of the rules (`counted_from`, `counted_by`; 0:
//! not decided). A row write moves them by what the row was and is (O(1)); a read position that
//! moves counts the range again from the counting rows' index (`messages_counting`, no decode
//! where the flags are decided); new rules leave every conversation undecided until the core's job
//! decides it again ([`rebuild`], §4.7). A reader under other rules or another start (a mark) counts
//! instead, so the answer never depends on the job's progress.
//!
//! The newest activity is the newest `sent_at` of a readable feed row. A write that adds one moves
//! it up; a write that takes away the newest one leaves it unknown until the job looks again.

use rusqlite::{Connection, OptionalExtension, params};
use teamcraft_proto::{ConversationId, Id};
#[cfg(all(feature = "web-sqlite", target_arch = "wasm32"))]
use teamcraft_web_sqlite::rusqlite;

use super::{
  FEED_ORDER_DESC, decided_from, decode_message, decoded_first_counting, decoded_range_tally, first_flagged,
  flagged_tally,
};
use crate::read_position::ReadState;
use crate::store::{
  CountedUnread, KeptActivity, MessageOrder, RowClassifier, RowFlags, RulesRevision, StoredMessage, Table,
  UnreadStart, UnreadSummary, UnreadTally,
};

/// Rows read from the feed's end at a time to find the newest activity, as the reader's own
/// lookup does (`ui_backend`'s `last_activity`).
const ACTIVITY_ROWS: i64 = 16;

/// The summary's columns (layout v11). `counted_by` 0 and `activity_known` 0 mean "not decided":
/// the core's job decides them ([`rebuild`]). A row for every conversation that holds a message,
/// so the job finds every one.
pub(super) const SUMMARY_V11: &str = "
  ALTER TABLE conversation_summary ADD COLUMN unread INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE conversation_summary ADD COLUMN mentions INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE conversation_summary ADD COLUMN first_unread_value INTEGER;
  ALTER TABLE conversation_summary ADD COLUMN first_unread_client BLOB;
  ALTER TABLE conversation_summary ADD COLUMN counted_by INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE conversation_summary ADD COLUMN counted_from INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE conversation_summary ADD COLUMN last_activity INTEGER;
  ALTER TABLE conversation_summary ADD COLUMN activity_known INTEGER NOT NULL DEFAULT 0;
  INSERT OR IGNORE INTO conversation_summary (conversation_id)
    SELECT DISTINCT conversation_id FROM messages;
";

/// A conversation's row of `conversation_summary`, the feed length apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SummaryRow {
  /// The rules revision the counts hold under; 0: not decided.
  counted_by: i64,
  /// [`UnreadStart::lowest`] of the start they hold for.
  counted_from: i64,
  tally: UnreadTally,
  maybe_first: Option<MessageOrder>,
  activity: KeptActivity,
}

/// What a write did to one message, as the summary follows it.
pub(super) struct RowChange<'a> {
  pub(super) before: Before,
  /// The message as written, whether the feed shows it, and its flags; `None`: removed.
  pub(super) maybe_after: Option<(&'a StoredMessage, bool, RowFlags)>,
}

/// The message a write replaced or removed.
pub(super) enum Before {
  /// There was none.
  Nothing,
  /// Its record doesn't decode: it counted nowhere. Whether the feed showed it.
  Undecodable { was_shown: bool },
  Decoded {
    /// Boxed: the other variants are a flag.
    message: Box<StoredMessage>,
    was_shown: bool,
  },
}

impl Before {
  /// Whether `new` replacing this row frees what it held (issue #2609): see
  /// [`StoredMessage::is_freed_by`]. A row that doesn't decode may have held anything.
  pub(super) fn is_freed_by(&self, new: &StoredMessage) -> bool {
    match self {
      Self::Nothing => false,
      Self::Undecodable { .. } => true,
      Self::Decoded { message, .. } => message.is_freed_by(new),
    }
  }
}

impl SummaryRow {
  fn to_summary(self) -> UnreadSummary {
    UnreadSummary {
      maybe_counted: RulesRevision::from_kept(self.counted_by).map(|revision| CountedUnread {
        revision,
        lowest: self.counted_from,
        tally: self.tally,
        maybe_first: self.maybe_first,
      }),
      activity: self.activity,
    }
  }
}

impl RowChange<'_> {
  /// The message before the write, if it counted after `lowest`, with its place.
  fn counted_before(&self, lowest: i64, classifier: &dyn RowClassifier) -> Option<(MessageOrder, RowFlags)> {
    let Before::Decoded { message, .. } = &self.before else {
      return None;
    };
    let flags = classifier.flags(message);
    (flags.counts && is_after(message, lowest)).then(|| (message.order(), flags))
  }

  /// The message as written, if it counts after `lowest`, with its place.
  fn counted_after(&self, lowest: i64) -> Option<(MessageOrder, RowFlags)> {
    let (message, _, flags) = self.maybe_after?;
    (flags.counts && is_after(message, lowest)).then(|| (message.order(), flags))
  }

  /// The newest activity after the write, given the one kept before it.
  fn activity_after(&self, kept: KeptActivity) -> KeptActivity {
    let maybe_newest = match kept {
      KeptActivity::Unknown => return KeptActivity::Unknown,
      KeptActivity::None => None,
      KeptActivity::At(at) => Some(at),
    };
    let maybe_added = self
      .maybe_after
      .filter(|(message, is_shown, _)| *is_shown && message.maybe_unreadable.is_none())
      .map(|(message, _, _)| message.sent_at_ms);
    let is_lost = match &self.before {
      Before::Nothing => false,
      Before::Undecodable { was_shown } => *was_shown,
      Before::Decoded { message, was_shown } => {
        let maybe_removed = (*was_shown && message.maybe_unreadable.is_none()).then_some(message.sent_at_ms);
        maybe_removed.is_some_and(|removed| {
          maybe_newest.is_some_and(|newest| removed >= newest)
            && maybe_added.is_none_or(|added| added < removed)
        })
      },
    };
    if is_lost {
      return KeptActivity::Unknown;
    }
    maybe_newest
      .max(maybe_added)
      .map_or(KeptActivity::None, KeptActivity::At)
  }
}

/// `conversation`'s summary as kept; `None` when the store holds no row of it.
pub(super) fn read(
  connection: &Connection,
  conversation: ConversationId,
) -> rusqlite::Result<Option<UnreadSummary>> {
  Ok(read_row(connection, conversation)?.map(SummaryRow::to_summary))
}

/// Follows a write of one message (§4.4): the counts by what the message was and is, where they
/// hold under the writer's rules; the newest activity. The first message of a conversation is
/// decided at once: nothing before it needs counting.
pub(super) fn note_row_change(
  connection: &Connection,
  conversation: ConversationId,
  change: &RowChange<'_>,
  maybe_classifier: Option<&dyn RowClassifier>,
) -> rusqlite::Result<()> {
  let Some(row) = read_row(connection, conversation)? else {
    return rebuild(connection, conversation, maybe_classifier);
  };
  let mut next = row;
  match maybe_classifier {
    // A row the rules didn't decide: the counts no longer hold, the job decides them again.
    None => next.counted_by = 0,
    Some(classifier) if row.counted_by == classifier.revision().get() => {
      follow_counts(connection, conversation, &mut next, change, classifier)?;
    },
    Some(_) => {},
  }
  next.activity = change.activity_after(row.activity);
  if next != row {
    write_row(connection, conversation, &next)?;
  }
  Ok(())
}

/// The read position of `conversation` was written as `state` (`None`: removed): counts that hold
/// under the writer's rules are counted again from the new start, from the counting rows' index.
/// Without rules they no longer hold: the job decides them again.
pub(super) fn note_read_state(
  connection: &Connection,
  conversation: ConversationId,
  maybe_state: Option<&ReadState>,
  maybe_classifier: Option<&dyn RowClassifier>,
) -> rusqlite::Result<()> {
  let Some(mut row) = read_row(connection, conversation)? else {
    return Ok(());
  };
  let lowest = start_of(maybe_state).lowest();
  if row.counted_by == 0 || row.counted_from == lowest {
    return Ok(());
  }
  match maybe_classifier {
    Some(classifier) if row.counted_by == classifier.revision().get() => {
      count_from(connection, conversation, &mut row, lowest, classifier)?;
    },
    // Other rules hold them: the job decides them anyway.
    Some(_) => return Ok(()),
    None => row.counted_by = 0,
  }
  write_row(connection, conversation, &row)
}

/// Decides `conversation`'s summary again (§4.7): the counts from its stored read position under
/// `maybe_classifier`'s rules (left undecided without), the newest activity from the feed's end.
pub(super) fn rebuild(
  connection: &Connection,
  conversation: ConversationId,
  maybe_classifier: Option<&dyn RowClassifier>,
) -> rusqlite::Result<()> {
  let mut row = read_row(connection, conversation)?.unwrap_or_default();
  row.activity = newest_activity(connection, conversation)?;
  match maybe_classifier {
    Some(classifier) => {
      let lowest = start_of(stored_read_state(connection, conversation)?.as_ref()).lowest();
      count_from(connection, conversation, &mut row, lowest, classifier)?;
      row.counted_by = classifier.revision().get();
    },
    None => row.counted_by = 0,
  }
  write_row(connection, conversation, &row)
}

/// The newest conversation whose counts aren't decided under `maybe_revision` (all of them without
/// one: only the activity is decided then), or whose activity isn't known.
pub(super) fn next_undecided(
  connection: &Connection,
  maybe_revision: Option<RulesRevision>,
) -> rusqlite::Result<Option<i64>> {
  match maybe_revision {
    Some(revision) => connection
      .prepare_cached(
        "SELECT conversation_id FROM conversation_summary WHERE counted_by != ?1 OR activity_known = 0
         ORDER BY conversation_id DESC LIMIT 1",
      )?
      .query_row(params![revision.get()], |row| row.get(0))
      .optional(),
    None => connection
      .prepare_cached(
        "SELECT conversation_id FROM conversation_summary WHERE activity_known = 0
         ORDER BY conversation_id DESC LIMIT 1",
      )?
      .query_row([], |row| row.get(0))
      .optional(),
  }
}

/// New rules: no conversation's counts hold until the job decided them under `revision`.
pub(super) fn forget_other_rules(
  connection: &Connection,
  revision: RulesRevision,
) -> rusqlite::Result<usize> {
  connection
    .prepare_cached("UPDATE conversation_summary SET counted_by = 0 WHERE counted_by != ?1")?
    .execute(params![revision.get()])
}

/// Whether a conversation's flags or summary are decided under other rules than `revision`: then
/// handing the store `revision` forgets them, which is a write.
pub(super) fn decided_under_other_rules(
  connection: &Connection,
  revision: RulesRevision,
) -> rusqlite::Result<bool> {
  let other_feeds = connection
    .prepare_cached("SELECT 1 FROM classified_feeds WHERE revision != ?1 LIMIT 1")?
    .exists(params![revision.get()])?;
  if other_feeds {
    return Ok(true);
  }
  connection
    .prepare_cached("SELECT 1 FROM conversation_summary WHERE counted_by NOT IN (0, ?1) LIMIT 1")?
    .exists(params![revision.get()])
}

/// The rows the feed shows changed beside the messages written (the import's additions): the
/// newest activity of `maybe_conversation` (`None`: of all) is looked up again.
pub(super) fn forget_activity(
  connection: &Connection,
  maybe_conversation: Option<ConversationId>,
) -> rusqlite::Result<usize> {
  match maybe_conversation {
    Some(conversation) => connection
      .prepare_cached("UPDATE conversation_summary SET activity_known = 0 WHERE conversation_id = ?1")?
      .execute(params![conversation.snowflake().get()]),
    None => connection.execute("UPDATE conversation_summary SET activity_known = 0", []),
  }
}

/// Every message of `conversation` went: nothing counts, nothing is newest. The counts hold under
/// the rules and from the start they held before.
pub(super) fn note_emptied(connection: &Connection, conversation: ConversationId) -> rusqlite::Result<usize> {
  connection
    .prepare_cached(
      "UPDATE conversation_summary SET feed_len = 0, unread = 0, mentions = 0, first_unread_value = NULL,
         first_unread_client = NULL, last_activity = NULL, activity_known = 1
       WHERE conversation_id = ?1",
    )?
    .execute(params![conversation.snowflake().get()])
}

/// Moves `next`'s counts by the message the write replaced and the one it wrote, both under
/// `classifier` from `next`'s start on; the first unread row sought again if the write took it.
fn follow_counts(
  connection: &Connection,
  conversation: ConversationId,
  next: &mut SummaryRow,
  change: &RowChange<'_>,
  classifier: &dyn RowClassifier,
) -> rusqlite::Result<()> {
  let lowest = next.counted_from;
  let maybe_before = change.counted_before(lowest, classifier);
  let maybe_after = change.counted_after(lowest);
  if let Some((_, flags)) = maybe_before {
    next.tally.rows = next.tally.rows.saturating_sub(1);
    next.tally.mentions = next.tally.mentions.saturating_sub(usize::from(flags.mentions_me));
  }
  if let Some((_, flags)) = maybe_after {
    next.tally.add(flags);
  }
  let took_first = maybe_before.is_some_and(|(order, _)| {
    next.maybe_first == Some(order) && maybe_after.map(|(after, _)| after) != Some(order)
  });
  if took_first {
    next.maybe_first = range_first(connection, conversation, lowest, classifier)?;
  } else if let Some((order, _)) = maybe_after
    && next.maybe_first.is_none_or(|first| order < first)
  {
    next.maybe_first = Some(order);
  }
  Ok(())
}

/// Counts `row` again from `lowest` on under `classifier`.
fn count_from(
  connection: &Connection,
  conversation: ConversationId,
  row: &mut SummaryRow,
  lowest: i64,
  classifier: &dyn RowClassifier,
) -> rusqlite::Result<()> {
  row.counted_from = lowest;
  row.tally = range_tally(connection, conversation, lowest, classifier)?;
  row.maybe_first = range_first(connection, conversation, lowest, classifier)?;
  Ok(())
}

/// The counting rows from server ID `lowest` on: the counting rows' index from where the flags are
/// decided, the rows before that decoded (`SqlCipherStore::unread_tally`).
pub(super) fn range_tally(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
  classifier: &dyn RowClassifier,
) -> rusqlite::Result<UnreadTally> {
  let Some(decided) = decided_from(connection, conversation, classifier)? else {
    return decoded_range_tally(connection, conversation, lowest, i64::MAX, classifier);
  };
  let before = if lowest < decided {
    decoded_range_tally(connection, conversation, lowest, decided, classifier)?
  } else {
    UnreadTally::default()
  };
  Ok(before + flagged_tally(connection, conversation, lowest.max(decided))?)
}

/// The first counting row from server ID `lowest` on, found as [`range_tally`] counts.
pub(super) fn range_first(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
  classifier: &dyn RowClassifier,
) -> rusqlite::Result<Option<MessageOrder>> {
  let Some(decided) = decided_from(connection, conversation, classifier)? else {
    return decoded_first_counting(connection, conversation, lowest, i64::MAX, classifier);
  };
  if lowest < decided
    && let Some(first) = decoded_first_counting(connection, conversation, lowest, decided, classifier)?
  {
    return Ok(Some(first));
  }
  first_flagged(connection, conversation, lowest.max(decided))
}

/// The newest `sent_at` among the readable rows the feed shows, read from its end a few rows at a
/// time up to the first readable one; the newest time among the rows read counts, so a clock a
/// little off within them doesn't matter.
fn newest_activity(connection: &Connection, conversation: ConversationId) -> rusqlite::Result<KeptActivity> {
  let mut statement = connection.prepare_cached(&format!(
    "SELECT record FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1 {FEED_ORDER_DESC}
     LIMIT ?2 OFFSET ?3"
  ))?;
  let mut offset = 0i64;
  loop {
    let records: Vec<Vec<u8>> = statement
      .query_map(
        params![conversation.snowflake().get(), ACTIVITY_ROWS, offset],
        |row| row.get(0),
      )?
      .collect::<rusqlite::Result<_>>()?;
    if records.is_empty() {
      return Ok(KeptActivity::None);
    }
    let maybe_newest = records
      .iter()
      .filter_map(|record| decode_message(record).ok())
      .filter(|message| message.maybe_unreadable.is_none())
      .map(|message| message.sent_at_ms)
      .max();
    if let Some(newest) = maybe_newest {
      return Ok(KeptActivity::At(newest));
    }
    offset += ACTIVITY_ROWS;
  }
}

/// `conversation`'s read state as the core stored it; `None` when there is none or it doesn't
/// decode (the core then reads the default too).
fn stored_read_state(
  connection: &Connection,
  conversation: ConversationId,
) -> rusqlite::Result<Option<ReadState>> {
  let maybe_bytes: Option<Vec<u8>> = connection
    .prepare_cached("SELECT value FROM kv WHERE tbl = ?1 AND key = ?2")?
    .query_row(
      params![Table::ReadStates.name(), conversation.to_string()],
      |row| row.get(0),
    )
    .optional()?;
  Ok(maybe_bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok()))
}

/// Where the unread rows of a conversation with `maybe_state` start, a mark apart: the core's rule
/// (`UnreadBoundary::start` without a mark).
pub(super) fn start_of(maybe_state: Option<&ReadState>) -> UnreadStart {
  maybe_state
    .and_then(ReadState::effective)
    .map_or(UnreadStart::Everything, UnreadStart::After)
}

/// Whether `message` is a server message from `lowest` on ([`UnreadStart::holds`]).
fn is_after(message: &StoredMessage, lowest: i64) -> bool {
  message
    .maybe_server_id
    .is_some_and(|id| id.snowflake().get() >= lowest)
}

fn read_row(connection: &Connection, conversation: ConversationId) -> rusqlite::Result<Option<SummaryRow>> {
  connection
    .prepare_cached(
      "SELECT counted_by, counted_from, unread, mentions, first_unread_value, first_unread_client,
         last_activity, activity_known
       FROM conversation_summary WHERE conversation_id = ?1",
    )?
    .query_row(params![conversation.snowflake().get()], |row| {
      let maybe_first_value: Option<i64> = row.get(4)?;
      let maybe_first_client: Option<Vec<u8>> = row.get(5)?;
      let maybe_activity: Option<i64> = row.get(6)?;
      let is_activity_known: bool = row.get(7)?;
      let maybe_first = match maybe_first_value.zip(maybe_first_client) {
        Some((value, client)) => match <[u8; 16]>::try_from(client) {
          Ok(client_message_id) => Some(Some(MessageOrder {
            group: 0,
            value,
            client_message_id,
          })),
          // A first row that doesn't read: the counts don't hold, the job decides them again.
          Err(_) => None,
        },
        None => Some(None),
      };
      Ok(SummaryRow {
        counted_by: if maybe_first.is_some() { row.get(0)? } else { 0 },
        counted_from: row.get(1)?,
        tally: UnreadTally {
          rows: usize::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
          mentions: usize::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
        },
        maybe_first: maybe_first.flatten(),
        activity: match (is_activity_known, maybe_activity) {
          (false, _) => KeptActivity::Unknown,
          (true, None) => KeptActivity::None,
          (true, Some(at)) => KeptActivity::At(at),
        },
      })
    })
    .optional()
}

fn write_row(
  connection: &Connection,
  conversation: ConversationId,
  row: &SummaryRow,
) -> rusqlite::Result<()> {
  let (is_activity_known, maybe_activity) = match row.activity {
    KeptActivity::Unknown => (false, None),
    KeptActivity::None => (true, None),
    KeptActivity::At(at) => (true, Some(at)),
  };
  connection
    .prepare_cached(
      "INSERT INTO conversation_summary
         (conversation_id, counted_by, counted_from, unread, mentions, first_unread_value, first_unread_client,
          last_activity, activity_known)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
       ON CONFLICT (conversation_id) DO UPDATE SET
         counted_by = excluded.counted_by, counted_from = excluded.counted_from, unread = excluded.unread,
         mentions = excluded.mentions, first_unread_value = excluded.first_unread_value,
         first_unread_client = excluded.first_unread_client, last_activity = excluded.last_activity,
         activity_known = excluded.activity_known",
    )?
    .execute(params![
      conversation.snowflake().get(),
      row.counted_by,
      row.counted_from,
      i64::try_from(row.tally.rows).unwrap_or(i64::MAX),
      i64::try_from(row.tally.mentions).unwrap_or(i64::MAX),
      row.maybe_first.map(|first| first.value),
      row.maybe_first.map(|first| first.client_message_id.to_vec()),
      maybe_activity,
      is_activity_known,
    ])?;
  Ok(())
}
