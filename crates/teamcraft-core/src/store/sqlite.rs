//! Native [`LocalStore`] on SQLCipher (e2ee.md §9). The whole file is encrypted with a raw 256-bit
//! key from a [`DatabaseKeySource`]; nothing readable touches the disk.
//!
//! The layout has a version (`PRAGMA user_version`, [`MIGRATIONS`]); opening upgrades an older
//! database step by step and refuses a newer one instead of misreading it (issue #160).

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use teamcraft_proto::{ClientMessageId, ConversationId, Id, MessageId, ThreadId, UserId};
use zeroize::Zeroizing;

use super::sql_group::{
  Migration, MigrationKind, WriteGroup, run_migrations, sqlite_error as database_error,
};
use super::sqlite_log::{LOG_PRAGMAS, PurgeState};
use super::sqlite_wipe::wipe_free_pages;
use super::{
  Attached, AttachedRange, DatabaseKeySource, FeedChange, FeedVersion, LocalStore, MessageEdge,
  MessageFilter, MessageOrder, MessageSlot, StoreError, StoredMessage, Table, UserLink, WriteTally,
};

/// The layout steps of this store, in order ([`run_migrations`]). Released 1.0 databases carry
/// version 0 (no version was set) and the tables of version 1, apart from databases older than the
/// `in_channel` column; step 1 is written to accept both.
pub(crate) const MIGRATIONS: &[Migration] = &[
  Migration {
    version: 1,
    kind: MigrationKind::Layout(migrate_to_v1),
  },
  Migration {
    version: 2,
    kind: MigrationKind::Maintenance(wipe_free_pages),
  },
  // The MLS state is stored per entry (issue #424); versions before would read none of it.
  Migration {
    version: 3,
    kind: MigrationKind::Marker,
  },
  // The feed's columns and indexes (issue #155), filled from the records.
  Migration {
    version: 4,
    kind: MigrationKind::Layout(migrate_to_v4),
  },
  // How far each conversation's feed was rewritten (`LocalStore::feed_version`).
  Migration {
    version: 5,
    kind: MigrationKind::Layout(migrate_to_v5),
  },
  // Which messages the pinned panel lists, filled from the records (issue #1757).
  Migration {
    version: 6,
    kind: MigrationKind::Layout(migrate_to_v6),
  },
  // A thread's messages, whom a message mentions and who posted it (issue #1790), the latter two
  // filled from the records.
  Migration {
    version: 7,
    kind: MigrationKind::Layout(migrate_to_v7),
  },
];
/// How a message record spells the media type of a picture or a video (`AttachmentRef`, compact JSON):
/// the bytes [`SqlCipherStore::attached_messages`] looks for.
const MEDIA_IMAGE_MARKER: &[u8] = br#""media_type":"image/"#;
const MEDIA_VIDEO_MARKER: &[u8] = br#""media_type":"video/"#;
/// How a message record spells any attachment (`AttachmentRef`, compact JSON).
const ATTACHMENT_MARKER: &[u8] = br#""attachment_id":"#;
/// How a message record spells a pinned message (`StoredMessage`, compact JSON): the bytes the
/// layout step of version 6 looks for before it decodes a record.
const PINNED_MARKER: &[u8] = br#""is_pinned":true"#;
/// How a message record spells a text that mentions somebody (`MessageContent::Text`, compact JSON;
/// no mentions are left out): the bytes the layout step of version 7 looks for.
const MENTIONS_MARKER: &[u8] = br#""mentions":["#;
/// How a message record spells a text and a file (`MessageContent`, compact JSON): the messages the
/// layout step of version 7 decodes for their poster.
const TEXT_MARKER: &[u8] = br#""type":"text""#;
const FILE_MARKER: &[u8] = br#""type":"file""#;
/// What every web link has ([`teamcraft_proto::web_links`]), in any case of its scheme.
const LINK_MARKER: &[u8] = b"://";
/// Rows an attachments query reads at a time at least.
const MEDIA_SCAN_BATCH: usize = 64;
/// IDs a query of the feed's reactions or replies names at most at once.
const IDS_PER_QUERY: usize = 256;
/// What a message is for the feed (issue #155): a row of it, an event the import's additions are
/// decided from, a reaction to another message, a shown reply. Written from the record by
/// [`FeedColumns`]; the feed reads trust them (they count positions), so a change of what they mean
/// fills them again in a layout step. Each has a partial index, so a page of the feed, the
/// reactions to its rows and their replies read only those.
const FEED_COLUMNS_V4: &str = "
  ALTER TABLE messages ADD COLUMN is_feed_row INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE messages ADD COLUMN is_event INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE messages ADD COLUMN reaction_target BLOB;
  ALTER TABLE messages ADD COLUMN is_reply INTEGER NOT NULL DEFAULT 0;
  CREATE INDEX messages_feed ON messages (conversation_id, sort_group, sort_value, client_message_id)
    WHERE is_feed_row = 1;
  CREATE INDEX messages_events ON messages (conversation_id, sort_group, sort_value, client_message_id)
    WHERE is_event = 1;
  CREATE INDEX messages_reactions ON messages (conversation_id, reaction_target)
    WHERE reaction_target IS NOT NULL;
  CREATE INDEX messages_replies ON messages (conversation_id, thread_id) WHERE is_reply = 1;
";
/// [`FeedVersion`]'s counts per conversation; none is zero.
const FEED_VERSIONS_V5: &str = "
  CREATE TABLE feed_versions (
    conversation_id INTEGER PRIMARY KEY,
    reshaped INTEGER NOT NULL DEFAULT 0,
    edited INTEGER NOT NULL DEFAULT 0
  );
";
/// Whether a message is a pin the pinned panel lists ([`StoredMessage::is_shown_pin`]), with a partial
/// index in display order: the panel reads only the pinned messages, not the conversation (issue
/// #1757). Written from the record like the feed's columns.
const PINNED_COLUMN_V6: &str = "
  ALTER TABLE messages ADD COLUMN is_pinned INTEGER NOT NULL DEFAULT 0;
  CREATE INDEX messages_pinned ON messages (conversation_id, sort_group, sort_value, client_message_id)
    WHERE is_pinned = 1;
";
/// The reads of issue #1790, each through an index that holds only what it returns: a thread's
/// messages (placeholders and deleted ones too, which `messages_replies` leaves out), the posts of
/// a person (the sender of a [`StoredMessage::is_post`], written from the record like the feed's
/// columns) and the people a text mentions (a row per person, kept with the message).
const USER_INDEXES_V7: &str = "
  CREATE INDEX messages_threads ON messages (conversation_id, thread_id, sort_group, sort_value, client_message_id)
    WHERE thread_id IS NOT NULL;
  ALTER TABLE messages ADD COLUMN poster_id INTEGER;
  CREATE INDEX messages_posts ON messages (conversation_id, poster_id, sort_group, sort_value, client_message_id)
    WHERE poster_id IS NOT NULL;
  CREATE TABLE message_mentions (
    conversation_id INTEGER NOT NULL,
    client_message_id BLOB NOT NULL,
    user_id INTEGER NOT NULL,
    sort_group INTEGER NOT NULL,
    sort_value INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, client_message_id, user_id)
  ) WITHOUT ROWID;
  CREATE INDEX message_mentions_by_user
    ON message_mentions (conversation_id, user_id, sort_group, sort_value, client_message_id);
";
/// The feed's display order, ties broken as [`super::MessageOrder`] does.
const FEED_ORDER: &str = "ORDER BY sort_group, sort_value, client_message_id";

/// The layout this version writes.
#[cfg(test)]
const SCHEMA_VERSION: i64 = super::sql_group::latest_version(MIGRATIONS);

/// The tables of version 1.
const SCHEMA_V1: &str = "
  CREATE TABLE IF NOT EXISTS kv (
    tbl TEXT NOT NULL,
    key TEXT NOT NULL,
    value BLOB NOT NULL,
    PRIMARY KEY (tbl, key)
  );
  CREATE TABLE IF NOT EXISTS messages (
    conversation_id INTEGER NOT NULL,
    client_message_id BLOB NOT NULL,
    sort_group INTEGER NOT NULL,
    sort_value INTEGER NOT NULL,
    thread_id INTEGER,
    is_hidden INTEGER NOT NULL,
    record BLOB NOT NULL,
    PRIMARY KEY (conversation_id, client_message_id)
  );
  CREATE INDEX IF NOT EXISTS messages_order ON messages (conversation_id, sort_group, sort_value);
";

pub struct SqlCipherStore {
  inner: Mutex<Inner>,
  /// Storage spike: the feed's length kept on write, reads from the end and by anchor
  /// ([`set_spike_optimised`]).
  is_optimised: bool,
}

/// Storage spike, not for merge: stores opened while this is set keep each conversation's feed
/// length in `feed_lengths` (triggers, same transaction as the row), read the feed from its end
/// instead of counting and skipping from its start, and page by anchor with a keyset query.
static SPIKE_OPTIMISED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Storage spike: whether stores opened from now on are the optimised variant.
#[doc(hidden)]
pub fn set_spike_optimised(is_optimised: bool) {
  SPIKE_OPTIMISED.store(is_optimised, std::sync::atomic::Ordering::SeqCst);
}

/// Storage spike: the feed's length per conversation, kept by triggers on `messages`.
const SPIKE_FEED_LENGTHS: &str = "
  CREATE TABLE feed_lengths (conversation_id INTEGER PRIMARY KEY, len INTEGER NOT NULL);
  INSERT INTO feed_lengths (conversation_id, len)
    SELECT conversation_id, count(*) FROM messages WHERE is_feed_row = 1 GROUP BY conversation_id;
  CREATE TRIGGER feed_lengths_insert AFTER INSERT ON messages WHEN NEW.is_feed_row = 1 BEGIN
    INSERT INTO feed_lengths (conversation_id, len) VALUES (NEW.conversation_id, 1)
      ON CONFLICT (conversation_id) DO UPDATE SET len = len + 1;
  END;
  CREATE TRIGGER feed_lengths_delete AFTER DELETE ON messages WHEN OLD.is_feed_row = 1 BEGIN
    UPDATE feed_lengths SET len = len - 1 WHERE conversation_id = OLD.conversation_id;
  END;
  CREATE TRIGGER feed_lengths_update AFTER UPDATE OF is_feed_row, conversation_id ON messages
    WHEN OLD.is_feed_row != NEW.is_feed_row OR OLD.conversation_id != NEW.conversation_id BEGIN
    UPDATE feed_lengths SET len = len - OLD.is_feed_row WHERE conversation_id = OLD.conversation_id;
    INSERT INTO feed_lengths (conversation_id, len) VALUES (NEW.conversation_id, NEW.is_feed_row)
      ON CONFLICT (conversation_id) DO UPDATE SET len = len + NEW.is_feed_row;
  END;
";
/// The feed's display order backwards, for reads from its end.
const FEED_ORDER_DESC: &str = "ORDER BY sort_group DESC, sort_value DESC, client_message_id DESC";

/// The feed's columns of a message ([`FEED_COLUMNS_V4`]).
struct FeedColumns {
  is_feed_row: bool,
  is_event: bool,
  maybe_reaction_target: Option<[u8; 16]>,
  is_reply: bool,
  /// [`PINNED_COLUMN_V6`].
  is_pinned: bool,
  /// The poster of a post ([`USER_INDEXES_V7`]).
  maybe_poster: Option<i64>,
}

/// The connection and the group of writes open on it: one lock, so a write and the group it joins
/// never disagree.
struct Inner {
  connection: Connection,
  group: WriteGroup,
  purge: PurgeState,
}

impl SqlCipherStore {
  /// Opens (or creates) the database at `path`, keyed by `key_source`.
  pub fn open(path: &Path, key_source: &impl DatabaseKeySource) -> Result<Self, StoreError> {
    let connection = Connection::open(path).map_err(database_error)?;
    Self::initialize(connection, key_source)
  }

  /// An encrypted database that lives only in memory, for tests.
  pub fn open_in_memory(key_source: &impl DatabaseKeySource) -> Result<Self, StoreError> {
    Self::initialize(Connection::open_in_memory().map_err(database_error)?, key_source)
  }

  fn initialize(connection: Connection, key_source: &impl DatabaseKeySource) -> Result<Self, StoreError> {
    let _step = crate::timing::step("sqlite_initialize");
    let key = key_source.database_key()?;
    let hex: Zeroizing<String> = Zeroizing::new(
      key
        .expose_secret()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect(),
    );
    // Raw key syntax: SQLCipher uses the 256 bits directly instead of deriving them from a passphrase.
    let pragma = Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", hex.as_str()));
    connection.execute_batch(&pragma).map_err(database_error)?;
    // The key is only checked on first access; a wrong one shows up as "not a database".
    connection
      .query_row("SELECT count(*) FROM sqlite_master", [], |row| {
        row.get::<_, i64>(0)
      })
      .map_err(|_| StoreError::WrongKey)?;
    // Freed pages are zeroed (before encryption), so an old copy of a rewritten or deleted record
    // doesn't stay readable to whoever later gets the key (issue #391). The write-ahead log holds
    // old pages (encrypted with the database key) until it is purged.
    connection
      .execute_batch(&format!("{LOG_PRAGMAS} PRAGMA secure_delete = ON;"))
      .map_err(database_error)?;
    run_migrations(&connection, MIGRATIONS)?;
    let is_optimised = SPIKE_OPTIMISED.load(std::sync::atomic::Ordering::SeqCst);
    if is_optimised {
      let has_lengths: i64 = connection
        .query_row(
          "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'feed_lengths'",
          [],
          |row| row.get(0),
        )
        .map_err(database_error)?;
      if has_lengths == 0 {
        connection
          .execute_batch(SPIKE_FEED_LENGTHS)
          .map_err(database_error)?;
      }
    }
    let mut group = WriteGroup::default();
    group.watch_other_connections(&connection)?;
    // A crash may have left a log that still holds a deleted record's pages (issue #1684).
    let mut purge = PurgeState::new(Duration::ZERO);
    purge.force();
    purge.run_if_due(&connection);
    Ok(Self {
      inner: Mutex::new(Inner {
        connection,
        group,
        purge,
      }),
      is_optimised,
    })
  }

  fn lock(&self) -> MutexGuard<'_, Inner> {
    // A poisoned lock only means another thread panicked; SQLite keeps the connection consistent.
    self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  /// Runs a write; a failure inside a group of writes undoes the whole group when it ends.
  fn write(&self, statement: impl FnOnce(&Connection) -> rusqlite::Result<usize>) -> Result<(), StoreError> {
    let mut inner = self.lock();
    let Inner {
      connection, group, ..
    } = &mut *inner;
    group.check_open(connection)?;
    let result = statement(&inner.connection);
    match result {
      Ok(_) => Ok(()),
      Err(error) => {
        inner.group.note_failure();
        Err(database_error(error))
      },
    }
  }
}

impl SqlCipherStore {
  /// Storage spike: the rows `start..start + len` of a feed of `total` rows, read from its end
  /// (`LIMIT … OFFSET` from the end: no offset for the newest rows).
  fn feed_rows_from_end(
    &self,
    conversation: ConversationId,
    start: usize,
    len: usize,
    total: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let take = len.min(total.saturating_sub(start));
    let skip = total.saturating_sub(start + take);
    let inner = self.lock();
    let mut records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1 {FEED_ORDER_DESC}
         LIMIT ?2 OFFSET ?3"
      ))
      .and_then(|mut statement| {
        statement
          .query_map(
            params![
              conversation.snowflake().get(),
              i64::try_from(take).unwrap_or(i64::MAX),
              i64::try_from(skip).unwrap_or(i64::MAX)
            ],
            |row| row.get(0),
          )?
          .collect()
      })
      .map_err(database_error)?;
    records.reverse();
    records.iter().map(|record| decode_message(record)).collect()
  }

  /// Storage spike: [`LocalStore::feed_ranks`] of several orders, the index walked from its end
  /// down to the first of them (anchors and hidden lines sit near the end), keys only.
  fn feed_ranks_from_end(
    &self,
    conversation: ConversationId,
    orders: &[MessageOrder],
  ) -> Result<Vec<usize>, StoreError> {
    let total = self.feed_len(conversation)?;
    let mut sorted: Vec<(usize, MessageOrder)> = orders.iter().copied().enumerate().collect();
    sorted.sort_by_key(|(_, order)| std::cmp::Reverse(*order));
    let Some((_, first)) = sorted.last().copied() else {
      return Ok(Vec::new());
    };
    let inner = self.lock();
    let mut statement = inner
      .connection
      .prepare_cached(&format!(
        "SELECT sort_group, sort_value, client_message_id FROM messages
         WHERE conversation_id = ?1 AND is_feed_row = 1
           AND (sort_group, sort_value, client_message_id) >= (?2, ?3, ?4) {FEED_ORDER_DESC}"
      ))
      .map_err(database_error)?;
    let mut rows = statement
      .query(params![
        conversation.snowflake().get(),
        first.group,
        first.value,
        first.client_message_id.as_slice()
      ])
      .map_err(database_error)?;
    let mut ranks = vec![0; orders.len()];
    let mut pending = sorted.into_iter().peekable();
    // Rows at or after each pending order seen so far: all rows read until a row sorts before it.
    let mut seen = 0usize;
    while let Some(row) = rows.next().map_err(database_error)? {
      let client: Vec<u8> = row.get(2).map_err(database_error)?;
      let row_order = MessageOrder {
        group: row.get(0).map_err(database_error)?,
        value: row.get(1).map_err(database_error)?,
        client_message_id: client.try_into().unwrap_or([0; 16]),
      };
      while let Some((at, _)) = pending.next_if(|(_, order)| *order > row_order) {
        ranks[at] = total.saturating_sub(seen);
      }
      seen += 1;
    }
    for (at, _) in pending {
      ranks[at] = total.saturating_sub(seen);
    }
    Ok(ranks)
  }

  /// [`LocalStore::feed_ranks`] of several orders: the feed's index walked once from its start to
  /// the last of them, reading keys only.
  fn feed_ranks_by_walk(
    &self,
    conversation: ConversationId,
    orders: &[MessageOrder],
  ) -> Result<Vec<usize>, StoreError> {
    let mut sorted: Vec<(usize, MessageOrder)> = orders.iter().copied().enumerate().collect();
    sorted.sort_by_key(|(_, order)| *order);
    let Some((_, last)) = sorted.last().copied() else {
      return Ok(Vec::new());
    };
    let inner = self.lock();
    let mut statement = inner
      .connection
      .prepare_cached(&format!(
        "SELECT sort_group, sort_value, client_message_id FROM messages
         WHERE conversation_id = ?1 AND is_feed_row = 1
           AND (sort_group, sort_value, client_message_id) < (?2, ?3, ?4) {FEED_ORDER}"
      ))
      .map_err(database_error)?;
    let mut rows = statement
      .query(params![
        conversation.snowflake().get(),
        last.group,
        last.value,
        last.client_message_id.as_slice()
      ])
      .map_err(database_error)?;
    let mut ranks = vec![0; orders.len()];
    let mut pending = sorted.into_iter().peekable();
    let mut before = 0usize;
    while let Some(row) = rows.next().map_err(database_error)? {
      let client: Vec<u8> = row.get(2).map_err(database_error)?;
      let row_order = MessageOrder {
        group: row.get(0).map_err(database_error)?,
        value: row.get(1).map_err(database_error)?,
        client_message_id: client.try_into().unwrap_or([0; 16]),
      };
      while let Some((at, _)) = pending.next_if(|(_, order)| *order <= row_order) {
        ranks[at] = before;
      }
      before += 1;
    }
    for (at, _) in pending {
      ranks[at] = before;
    }
    Ok(ranks)
  }
}

impl LocalStore for SqlCipherStore {
  fn get(&self, table: Table, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
    self
      .lock()
      .connection
      .query_row(
        "SELECT value FROM kv WHERE tbl = ?1 AND key = ?2",
        params![table.name(), key],
        |row| row.get(0),
      )
      .optional()
      .map_err(database_error)
  }

  fn put(&self, table: Table, key: &str, value: &[u8]) -> Result<(), StoreError> {
    self.write(|connection| {
      connection.execute(
        "INSERT INTO kv (tbl, key, value) VALUES (?1, ?2, ?3)
         ON CONFLICT (tbl, key) DO UPDATE SET value = excluded.value",
        params![table.name(), key, value],
      )
    })
  }

  fn delete(&self, table: Table, key: &str) -> Result<(), StoreError> {
    self.write(|connection| {
      connection.execute(
        "DELETE FROM kv WHERE tbl = ?1 AND key = ?2",
        params![table.name(), key],
      )
    })
  }

  fn list(&self, table: Table) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    let inner = self.lock();
    let mut statement = inner
      .connection
      .prepare("SELECT key, value FROM kv WHERE tbl = ?1 ORDER BY key")
      .map_err(database_error)?;
    let rows = statement
      .query_map(params![table.name()], |row| Ok((row.get(0)?, row.get(1)?)))
      .map_err(database_error)?;
    rows.collect::<Result<_, _>>().map_err(database_error)
  }

  /// A range of the primary key `(tbl, key)`: keys compare bytewise (UTF-8 in code point order),
  /// so the keys starting with `prefix` are those from it up to the next string after all of them.
  fn list_prefix(&self, table: Table, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    let Some(end) = prefix_end(prefix) else {
      return Ok(
        self
          .list(table)?
          .into_iter()
          .filter(|(key, _)| key.starts_with(prefix))
          .collect(),
      );
    };
    let inner = self.lock();
    let mut statement = inner
      .connection
      .prepare_cached("SELECT key, value FROM kv WHERE tbl = ?1 AND key >= ?2 AND key < ?3 ORDER BY key")
      .map_err(database_error)?;
    let rows = statement
      .query_map(params![table.name(), prefix, end], |row| {
        Ok((row.get(0)?, row.get(1)?))
      })
      .map_err(database_error)?;
    rows.collect::<Result<_, _>>().map_err(database_error)
  }

  fn upsert_message(&self, message: &StoredMessage) -> Result<(), StoreError> {
    let record = serde_json::to_vec(message).map_err(|error| StoreError::Corrupt(error.to_string()))?;
    let (sort_group, sort_value) = message.sort_key();
    let feed = FeedColumns::of(message);
    self.write(|connection| {
      note_feed_change(
        connection,
        message.conversation_id,
        message.client_message_id,
        Some(message),
      )?;
      connection.execute(
        "INSERT INTO messages
           (conversation_id, client_message_id, sort_group, sort_value, thread_id, is_hidden, in_channel, record,
            is_feed_row, is_event, reaction_target, is_reply, is_pinned, poster_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT (conversation_id, client_message_id) DO UPDATE SET
           sort_group = excluded.sort_group, sort_value = excluded.sort_value,
           thread_id = excluded.thread_id, is_hidden = excluded.is_hidden,
           in_channel = excluded.in_channel, record = excluded.record,
           is_feed_row = excluded.is_feed_row, is_event = excluded.is_event,
           reaction_target = excluded.reaction_target, is_reply = excluded.is_reply,
           is_pinned = excluded.is_pinned, poster_id = excluded.poster_id",
        params![
          message.conversation_id.snowflake().get(),
          message.client_message_id.as_bytes().as_slice(),
          sort_group,
          sort_value,
          message.maybe_thread_id.map(|thread| thread.snowflake().get()),
          message.is_hidden(),
          message.is_also_in_channel(),
          record,
          feed.is_feed_row,
          feed.is_event,
          feed.maybe_reaction_target.as_ref().map(<[u8; 16]>::as_slice),
          feed.is_reply,
          feed.is_pinned,
          feed.maybe_poster,
        ],
      )?;
      write_mentions(connection, message)
    })
  }

  fn message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    let maybe_record: Option<Vec<u8>> = self
      .lock()
      .connection
      .query_row(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND client_message_id = ?2",
        params![
          conversation.snowflake().get(),
          client_message_id.as_bytes().as_slice()
        ],
        |row| row.get(0),
      )
      .optional()
      .map_err(database_error)?;
    maybe_record.map(|record| decode_message(&record)).transpose()
  }

  /// Server messages sort by their ID (`sort_group` 0), so the order index finds one directly. A
  /// line derived from a commit sorts by the commit's ID in the same group; it is no server
  /// message, whatever ID the server gave the commit.
  fn message_by_server_id(
    &self,
    conversation: ConversationId,
    server_id: MessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    let inner = self.lock();
    let mut statement = inner
      .connection
      .prepare(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND sort_group = 0 AND sort_value = ?2",
      )
      .map_err(database_error)?;
    let records: Vec<Vec<u8>> = statement
      .query_map(
        params![conversation.snowflake().get(), server_id.snowflake().get()],
        |row| row.get(0),
      )
      .map_err(database_error)?
      .collect::<Result<_, _>>()
      .map_err(database_error)?;
    for record in records {
      let message = decode_message(&record)?;
      if message.maybe_server_id == Some(server_id) {
        return Ok(Some(message));
      }
    }
    Ok(None)
  }

  /// Walks the order index from the end: server messages sort by their ID in `sort_group` 0, so the
  /// first record there with a server ID is the answer; lines this device derived share the group
  /// and are skipped.
  fn edge_server_id(
    &self,
    conversation: ConversationId,
    edge: MessageEdge,
  ) -> Result<Option<MessageId>, StoreError> {
    let order = match edge {
      MessageEdge::Oldest => "ASC",
      MessageEdge::Newest => "DESC",
    };
    let inner = self.lock();
    let mut statement = inner
      .connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND sort_group = 0 ORDER BY sort_value {order}"
      ))
      .map_err(database_error)?;
    let mut rows = statement
      .query(params![conversation.snowflake().get()])
      .map_err(database_error)?;
    while let Some(row) = rows.next().map_err(database_error)? {
      let record: Vec<u8> = row.get(0).map_err(database_error)?;
      // Placeholders don't count (`LocalStore::edge_server_id`).
      let message = decode_message(&record)?;
      if let Some(server_id) = message
        .maybe_server_id
        .filter(|_| message.maybe_unreadable.is_none())
      {
        return Ok(Some(server_id));
      }
    }
    Ok(None)
  }

  /// One place of the order index.
  fn messages_at(
    &self,
    conversation: ConversationId,
    slot: MessageSlot,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let conversation = conversation.snowflake().get();
    let inner = self.lock();
    let records: Vec<Vec<u8>> = match slot {
      MessageSlot::At(position) => inner
        .connection
        .prepare_cached(
          "SELECT record FROM messages WHERE conversation_id = ?1 AND sort_group = 0 AND sort_value = ?2",
        )
        .and_then(|mut statement| {
          statement
            .query_map(params![conversation, position.snowflake().get()], |row| {
              row.get(0)
            })?
            .collect()
        }),
      MessageSlot::Pending => inner
        .connection
        .prepare_cached(
          "SELECT record FROM messages WHERE conversation_id = ?1 AND sort_group = 1 ORDER BY sort_value",
        )
        .and_then(|mut statement| {
          statement
            .query_map(params![conversation], |row| row.get(0))?
            .collect()
        }),
    }
    .map_err(database_error)?;
    records.iter().map(|record| decode_message(record)).collect()
  }

  /// The order index from `from` on. Not preselected on `is_hidden`: a row written by an older
  /// version may say "listed" for a kind this one hides, so the record decides.
  fn controls_from(
    &self,
    conversation: ConversationId,
    from: MessageId,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND sort_group = 0 AND sort_value >= ?2 \
         ORDER BY sort_value, client_message_id",
      )
      .and_then(|mut statement| {
        statement
          .query_map(
            params![conversation.snowflake().get(), from.snowflake().get()],
            |row| row.get(0),
          )?
          .collect()
      })
      .map_err(database_error)?;
    let mut controls = Vec::new();
    for record in &records {
      let message = decode_message(record)?;
      if message.is_control_from(from) {
        controls.push(message);
      }
    }
    Ok(controls)
  }

  fn messages(
    &self,
    conversation: ConversationId,
    filter: MessageFilter,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let (condition, maybe_thread) = match filter {
      MessageFilter::All => ("", None),
      MessageFilter::TopLevel => (
        "AND (thread_id IS NULL OR in_channel = 1) AND is_hidden = 0",
        None,
      ),
      MessageFilter::Thread(thread) => (
        "AND thread_id = ?2 AND is_hidden = 0",
        Some(thread.snowflake().get()),
      ),
    };
    let sql = format!(
      "SELECT record FROM messages WHERE conversation_id = ?1 {condition} ORDER BY sort_group, sort_value"
    );
    let mut statement = inner.connection.prepare(&sql).map_err(database_error)?;
    let mut values = vec![conversation.snowflake().get()];
    values.extend(maybe_thread);
    let records: Vec<Vec<u8>> = statement
      .query_map(params_from_iter(values), |row| row.get(0))
      .map_err(database_error)?
      .collect::<Result<_, _>>()
      .map_err(database_error)?;
    // The columns only preselect: a row written by an older version may say "listed" for a kind
    // this one hides (an admin's join as a message, issue #811), so the record decides.
    let mut messages = Vec::with_capacity(records.len());
    for record in &records {
      let message = decode_message(record)?;
      if message.matches(filter) {
        messages.push(message);
      }
    }
    Ok(messages)
  }

  /// Walks the order index from the range's start and tests the records' bytes for an attachment
  /// (of a picture or video type for media), without decoding them: only matches are decoded (and
  /// checked again, as a text can contain the same words). Stops at `limit`, so a page costs what it
  /// returns plus the messages without such attachments in between.
  fn attached_messages(
    &self,
    conversation: ConversationId,
    kind: Attached,
    range: AttachedRange,
    limit: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let (comparison, order, mut maybe_cursor) = match range {
      AttachedRange::Older(maybe_from) => ("<", "DESC", maybe_from.map(|from| from.snowflake().get())),
      AttachedRange::Newer(maybe_from) => (">", "ASC", maybe_from.map(|from| from.snowflake().get())),
    };
    let [first_marker, second_marker] = match kind {
      Attached::Media => [MEDIA_IMAGE_MARKER, MEDIA_VIDEO_MARKER],
      Attached::Document | Attached::Any => [ATTACHMENT_MARKER, ATTACHMENT_MARKER],
      Attached::Link => [LINK_MARKER, LINK_MARKER],
    };
    let batch = i64::try_from(limit.saturating_mul(2).max(MEDIA_SCAN_BATCH)).unwrap_or(i64::MAX);
    let mut found = Vec::new();
    while found.len() < limit {
      let cursor_condition = match maybe_cursor {
        Some(_) => format!("AND sort_value {comparison} ?4"),
        None => String::new(),
      };
      let sql = format!(
        "SELECT sort_value, record FROM messages
         WHERE conversation_id = ?1 AND sort_group = 0 AND is_hidden = 0
           AND (instr(record, ?2) > 0 OR instr(record, ?3) > 0) {cursor_condition}
         ORDER BY sort_value {order} LIMIT {batch}"
      );
      let mut statement = inner.connection.prepare(&sql).map_err(database_error)?;
      let mut values = vec![
        Value::Integer(conversation.snowflake().get()),
        Value::Blob(first_marker.to_vec()),
        Value::Blob(second_marker.to_vec()),
      ];
      values.extend(maybe_cursor.map(Value::Integer));
      let rows: Vec<(i64, Vec<u8>)> = statement
        .query_map(params_from_iter(values), |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)?;
      let is_last_batch = i64::try_from(rows.len()).is_ok_and(|read| read < batch);
      for (sort_value, record) in rows {
        maybe_cursor = Some(sort_value);
        let message = decode_message(&record)?;
        if message.has_attached(kind) {
          found.push(message);
          if found.len() == limit {
            break;
          }
        }
      }
      if is_last_batch {
        break;
      }
    }
    Ok(found)
  }

  fn indexes_feed(&self) -> bool {
    true
  }

  fn feed_len(&self, conversation: ConversationId) -> Result<usize, StoreError> {
    if self.is_optimised {
      let len: i64 = self
        .lock()
        .connection
        .prepare_cached("SELECT len FROM feed_lengths WHERE conversation_id = ?1")
        .and_then(|mut statement| {
          statement
            .query_row(params![conversation.snowflake().get()], |row| row.get(0))
            .optional()
        })
        .map_err(database_error)?
        .unwrap_or(0);
      return Ok(usize::try_from(len).unwrap_or(0));
    }
    let count: i64 = self
      .lock()
      .connection
      .prepare_cached("SELECT count(*) FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1")
      .and_then(|mut statement| {
        statement.query_row(params![conversation.snowflake().get()], |row| row.get(0))
      })
      .map_err(database_error)?;
    Ok(usize::try_from(count).unwrap_or(0))
  }

  /// A range of the feed's index; the offset steps through the index only, not the records.
  fn feed_rows(
    &self,
    conversation: ConversationId,
    start: usize,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    if self.is_optimised {
      let total = self.feed_len(conversation)?;
      if start >= total / 2 {
        return self.feed_rows_from_end(conversation, start, len, total);
      }
    }
    let inner = self.lock();
    let records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1 {FEED_ORDER}
         LIMIT ?2 OFFSET ?3"
      ))
      .and_then(|mut statement| {
        statement
          .query_map(
            params![
              conversation.snowflake().get(),
              i64::try_from(len).unwrap_or(i64::MAX),
              i64::try_from(start).unwrap_or(i64::MAX)
            ],
            |row| row.get(0),
          )?
          .collect()
      })
      .map_err(database_error)?;
    records.iter().map(|record| decode_message(record)).collect()
  }

  /// One order is counted from the end of the index, where the lists' anchors are; several in one
  /// walk from its start up to the last of them.
  fn feed_ranks(
    &self,
    conversation: ConversationId,
    orders: &[MessageOrder],
  ) -> Result<Vec<usize>, StoreError> {
    match orders {
      [] => Ok(Vec::new()),
      [order] => {
        let len = self.feed_len(conversation)?;
        let after: i64 = self
          .lock()
          .connection
          .prepare_cached(
            "SELECT count(*) FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1
               AND (sort_group, sort_value, client_message_id) >= (?2, ?3, ?4)",
          )
          .and_then(|mut statement| {
            statement.query_row(
              params![
                conversation.snowflake().get(),
                order.group,
                order.value,
                order.client_message_id.as_slice()
              ],
              |row| row.get(0),
            )
          })
          .map_err(database_error)?;
        Ok(vec![len.saturating_sub(usize::try_from(after).unwrap_or(0))])
      },
      orders if self.is_optimised => self.feed_ranks_from_end(conversation, orders),
      orders => self.feed_ranks_by_walk(conversation, orders),
    }
  }

  fn feed_rows_before(
    &self,
    conversation: ConversationId,
    before: MessageOrder,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    if !self.is_optimised {
      let rank = self.feed_ranks(conversation, &[before])?[0];
      let start = rank.saturating_sub(len);
      return self.feed_rows(conversation, start, rank - start);
    }
    let inner = self.lock();
    let mut records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1
           AND (sort_group, sort_value, client_message_id) < (?2, ?3, ?4) {FEED_ORDER_DESC} LIMIT ?5"
      ))
      .and_then(|mut statement| {
        statement
          .query_map(
            params![
              conversation.snowflake().get(),
              before.group,
              before.value,
              before.client_message_id.as_slice(),
              i64::try_from(len).unwrap_or(i64::MAX)
            ],
            |row| row.get(0),
          )?
          .collect()
      })
      .map_err(database_error)?;
    records.reverse();
    records.iter().map(|record| decode_message(record)).collect()
  }

  fn event_messages(&self, conversation: ConversationId) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND is_event = 1 {FEED_ORDER}"
      ))
      .and_then(|mut statement| {
        statement
          .query_map(params![conversation.snowflake().get()], |row| row.get(0))?
          .collect()
      })
      .map_err(database_error)?;
    records.iter().map(|record| decode_message(record)).collect()
  }

  /// The pinned index's rows only. The column preselects; the record decides, as for the feed.
  fn pinned_messages(&self, conversation: ConversationId) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND is_pinned = 1 {FEED_ORDER}"
      ))
      .and_then(|mut statement| {
        statement
          .query_map(params![conversation.snowflake().get()], |row| row.get(0))?
          .collect()
      })
      .map_err(database_error)?;
    let mut pinned = Vec::with_capacity(records.len());
    for record in &records {
      let message = decode_message(record)?;
      if message.is_shown_pin() {
        pinned.push(message);
      }
    }
    Ok(pinned)
  }

  /// The posts' index, or the mentions' table, walked back from the end: only the rows returned.
  /// The index preselects; the record decides.
  fn user_messages(
    &self,
    conversation: ConversationId,
    user: UserId,
    link: UserLink,
    limit: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let sql = match link {
      UserLink::Posted => {
        "SELECT record FROM messages WHERE conversation_id = ?1 AND poster_id = ?2
         ORDER BY sort_group DESC, sort_value DESC, client_message_id DESC LIMIT ?3"
      },
      UserLink::Mentioned => {
        "SELECT messages.record FROM message_mentions JOIN messages
           ON messages.conversation_id = message_mentions.conversation_id
          AND messages.client_message_id = message_mentions.client_message_id
         WHERE message_mentions.conversation_id = ?1 AND message_mentions.user_id = ?2
         ORDER BY message_mentions.sort_group DESC, message_mentions.sort_value DESC,
           message_mentions.client_message_id DESC
         LIMIT ?3"
      },
    };
    let inner = self.lock();
    let records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(sql)
      .and_then(|mut statement| {
        statement
          .query_map(
            params![
              conversation.snowflake().get(),
              user.snowflake().get(),
              i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            |row| row.get(0),
          )?
          .collect()
      })
      .map_err(database_error)?;
    let mut linked = Vec::with_capacity(records.len());
    for record in &records {
      let message = decode_message(record)?;
      if message.links(user, link) {
        linked.push(message);
      }
    }
    Ok(linked)
  }

  fn reactions_to(
    &self,
    conversation: ConversationId,
    targets: &[ClientMessageId],
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let mut reactions = Vec::new();
    for chunk in targets.chunks(IDS_PER_QUERY) {
      let sql = format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND reaction_target IN ({})",
        placeholders(chunk.len())
      );
      let mut values = vec![Value::Integer(conversation.snowflake().get())];
      values.extend(chunk.iter().map(|target| Value::Blob(target.as_bytes().to_vec())));
      let records: Vec<Vec<u8>> = inner
        .connection
        .prepare(&sql)
        .and_then(|mut statement| {
          statement
            .query_map(params_from_iter(values), |row| row.get(0))?
            .collect()
        })
        .map_err(database_error)?;
      for record in &records {
        reactions.push(decode_message(record)?);
      }
    }
    reactions.sort_by_key(StoredMessage::order);
    Ok(reactions)
  }

  fn reply_counts(
    &self,
    conversation: ConversationId,
    threads: &[ThreadId],
  ) -> Result<Vec<usize>, StoreError> {
    let inner = self.lock();
    let mut counts = vec![0; threads.len()];
    for (chunk_at, chunk) in threads.chunks(IDS_PER_QUERY).enumerate() {
      let sql = format!(
        "SELECT thread_id, count(*) FROM messages
         WHERE conversation_id = ?1 AND is_reply = 1 AND thread_id IN ({}) GROUP BY thread_id",
        placeholders(chunk.len())
      );
      let mut values = vec![conversation.snowflake().get()];
      values.extend(chunk.iter().map(|thread| thread.snowflake().get()));
      let found: Vec<(i64, i64)> = inner
        .connection
        .prepare(&sql)
        .and_then(|mut statement| {
          statement
            .query_map(params_from_iter(values), |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
        })
        .map_err(database_error)?;
      for (thread, count) in found {
        for (at, asked) in chunk.iter().enumerate() {
          if asked.snowflake().get() == thread {
            counts[chunk_at * IDS_PER_QUERY + at] = usize::try_from(count).unwrap_or(0);
          }
        }
      }
    }
    Ok(counts)
  }

  fn feed_version(&self, conversation: ConversationId) -> Result<Option<FeedVersion>, StoreError> {
    self
      .lock()
      .connection
      .query_row(
        "SELECT reshaped, edited FROM feed_versions WHERE conversation_id = ?1",
        params![conversation.snowflake().get()],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
      )
      .optional()
      .map_err(database_error)
      .map(|maybe_counts| {
        let (reshaped, edited) = maybe_counts.unwrap_or_default();
        Some(FeedVersion {
          generation: 0,
          reshaped: reshaped.unsigned_abs(),
          edited: edited.unsigned_abs(),
        })
      })
  }

  fn delete_messages(&self, conversation: ConversationId) -> Result<(), StoreError> {
    self.write(|connection| {
      bump_feed_version(connection, conversation, FeedChange::Reshaped)?;
      connection.execute(
        "DELETE FROM message_mentions WHERE conversation_id = ?1",
        params![conversation.snowflake().get()],
      )?;
      connection.execute(
        "DELETE FROM messages WHERE conversation_id = ?1",
        params![conversation.snowflake().get()],
      )
    })
  }

  fn delete_message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<(), StoreError> {
    self.write(|connection| {
      note_feed_change(connection, conversation, client_message_id, None)?;
      connection.execute(
        "DELETE FROM message_mentions WHERE conversation_id = ?1 AND client_message_id = ?2",
        params![
          conversation.snowflake().get(),
          client_message_id.as_bytes().as_slice()
        ],
      )?;
      connection.execute(
        "DELETE FROM messages WHERE conversation_id = ?1 AND client_message_id = ?2",
        params![
          conversation.snowflake().get(),
          client_message_id.as_bytes().as_slice()
        ],
      )
    })
  }

  fn begin_writes(&self) -> Result<(), StoreError> {
    let mut inner = self.lock();
    let Inner {
      connection, group, ..
    } = &mut *inner;
    group.begin(connection)
  }

  fn end_writes(&self) -> Result<(), StoreError> {
    let mut inner = self.lock();
    let Inner {
      connection,
      group,
      purge,
    } = &mut *inner;
    group.end(connection)?;
    // The group is committed whatever happens to the purge: a failed one stays due and must not
    // make the committed writes look failed.
    if !group.is_open() {
      purge.run_if_due(connection);
    }
    Ok(())
  }

  fn fail_writes(&self) {
    self.lock().group.note_failure();
  }

  /// Writes the log back into the database (whose freed pages `secure_delete` zeroes) and
  /// truncates it, so no old page version stays in the log file. Inside a group of writes it waits
  /// for the group's commit: a checkpoint before would write half of the group to the database.
  fn purge_freed(&self) -> Result<(), StoreError> {
    let mut inner = self.lock();
    let Inner {
      connection,
      group,
      purge,
    } = &mut *inner;
    purge.force();
    if !group.is_open() {
      purge.run_if_due(connection);
    }
    Ok(())
  }

  fn purge_freed_soon(&self) {
    let mut inner = self.lock();
    let Inner {
      connection,
      group,
      purge,
    } = &mut *inner;
    purge.is_due = true;
    if !group.is_open() {
      purge.run_if_due(connection);
    }
  }

  fn write_tally(&self) -> Option<WriteTally> {
    let mut inner = self.lock();
    let Inner {
      connection, group, ..
    } = &mut *inner;
    Some(group.tally(connection))
  }
}

impl Drop for SqlCipherStore {
  fn drop(&mut self) {
    // Closing the app is the last chance to clear what the interval kept back.
    let mut inner = self.lock();
    let Inner {
      connection, purge, ..
    } = &mut *inner;
    if purge.is_due {
      purge.force();
      purge.run_if_due(connection);
    }
  }
}

impl std::fmt::Debug for SqlCipherStore {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("SqlCipherStore")
  }
}

/// The rows of [`USER_INDEXES_V7`]'s mentions table for `message`, replacing the ones it had.
fn write_mentions(connection: &Connection, message: &StoredMessage) -> rusqlite::Result<usize> {
  let conversation = message.conversation_id.snowflake().get();
  let client_message_id = message.client_message_id.as_bytes().as_slice();
  let mut written = connection
    .prepare_cached("DELETE FROM message_mentions WHERE conversation_id = ?1 AND client_message_id = ?2")?
    .execute(params![conversation, client_message_id])?;
  let (sort_group, sort_value) = message.sort_key();
  for (link, user) in message.linked_users() {
    if link == UserLink::Mentioned {
      written += connection
        .prepare_cached(
          "INSERT INTO message_mentions (conversation_id, client_message_id, user_id, sort_group, sort_value)
           VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![
          conversation,
          client_message_id,
          user.snowflake().get(),
          sort_group,
          sort_value
        ])?;
    }
  }
  Ok(written)
}

fn decode_message(record: &[u8]) -> Result<StoredMessage, StoreError> {
  super::note_decoded();
  serde_json::from_slice(record).map_err(|error| StoreError::Corrupt(error.to_string()))
}

fn migrate_to_v5(connection: &Connection) -> Result<(), StoreError> {
  let _step = crate::timing::step("sqlite_migrate");
  connection.execute_batch(FEED_VERSIONS_V5).map_err(database_error)
}

/// Version 6: the pinned column and its index (issue #1757), set from the records of the pinned
/// messages. Only records whose bytes say they are pinned are decoded, and the record decides; one
/// that doesn't decode stays unpinned, as for the feed's columns.
fn migrate_to_v6(connection: &Connection) -> Result<(), StoreError> {
  let _step = crate::timing::step("sqlite_migrate");
  connection
    .execute_batch(PINNED_COLUMN_V6)
    .map_err(database_error)?;
  let mut select = connection
    .prepare("SELECT rowid, record FROM messages WHERE instr(record, ?1) > 0")
    .map_err(database_error)?;
  let mut update = connection
    .prepare("UPDATE messages SET is_pinned = 1 WHERE rowid = ?1")
    .map_err(database_error)?;
  let mut rows = select.query(params![PINNED_MARKER]).map_err(database_error)?;
  while let Some(row) = rows.next().map_err(database_error)? {
    let rowid: i64 = row.get(0).map_err(database_error)?;
    let record: Vec<u8> = row.get(1).map_err(database_error)?;
    if decode_message(&record).is_ok_and(|message| message.is_shown_pin()) {
      update.execute(params![rowid]).map_err(database_error)?;
    }
  }
  Ok(())
}

/// Version 7: the thread index, the posts' column and index, and the mentions' table (issue #1790).
/// Only the server messages whose bytes spell a text or a file are decoded, and the record decides;
/// one that doesn't decode is in neither, as for the feed's columns.
fn migrate_to_v7(connection: &Connection) -> Result<(), StoreError> {
  let _step = crate::timing::step("sqlite_migrate");
  connection
    .execute_batch(USER_INDEXES_V7)
    .map_err(database_error)?;
  let mut select = connection
    .prepare(
      "SELECT rowid, record FROM messages
       WHERE sort_group = 0 AND (instr(record, ?1) > 0 OR instr(record, ?2) > 0)",
    )
    .map_err(database_error)?;
  let mut update = connection
    .prepare("UPDATE messages SET poster_id = ?2 WHERE rowid = ?1")
    .map_err(database_error)?;
  let mut rows = select
    .query(params![TEXT_MARKER, FILE_MARKER])
    .map_err(database_error)?;
  while let Some(row) = rows.next().map_err(database_error)? {
    let rowid: i64 = row.get(0).map_err(database_error)?;
    let record: Vec<u8> = row.get(1).map_err(database_error)?;
    let Ok(message) = decode_message(&record) else {
      continue;
    };
    if message.is_post() {
      update
        .execute(params![rowid, message.sender_user_id.snowflake().get()])
        .map_err(database_error)?;
    }
    if record
      .windows(MENTIONS_MARKER.len())
      .any(|window| window == MENTIONS_MARKER)
    {
      write_mentions(connection, &message).map_err(database_error)?;
    }
  }
  Ok(())
}

/// Counts what replacing the stored message with `maybe_new` (`None`: removing it) changes of the
/// feed. Before the write it counts: a crash between the two only makes a reader count again. A
/// record that doesn't decode counts as a change, whatever it was.
fn note_feed_change(
  connection: &Connection,
  conversation: ConversationId,
  client_message_id: ClientMessageId,
  maybe_new: Option<&StoredMessage>,
) -> rusqlite::Result<()> {
  let maybe_record: Option<Vec<u8>> = connection
    .query_row(
      "SELECT record FROM messages WHERE conversation_id = ?1 AND client_message_id = ?2",
      params![
        conversation.snowflake().get(),
        client_message_id.as_bytes().as_slice()
      ],
      |row| row.get(0),
    )
    .optional()?;
  let Some(record) = maybe_record else {
    return Ok(());
  };
  let maybe_change = match decode_message(&record) {
    Ok(earlier) => FeedChange::of(&earlier, maybe_new),
    Err(_) => Some(FeedChange::Reshaped),
  };
  match maybe_change {
    Some(change) => bump_feed_version(connection, conversation, change),
    None => Ok(()),
  }
}

fn bump_feed_version(
  connection: &Connection,
  conversation: ConversationId,
  change: FeedChange,
) -> rusqlite::Result<()> {
  let (reshaped, edited) = match change {
    FeedChange::Reshaped => (1, 0),
    FeedChange::Edited => (0, 1),
  };
  connection.execute(
    "INSERT INTO feed_versions (conversation_id, reshaped, edited) VALUES (?1, ?2, ?3)
     ON CONFLICT (conversation_id) DO UPDATE SET
       reshaped = reshaped + excluded.reshaped, edited = edited + excluded.edited",
    params![conversation.snowflake().get(), reshaped, edited],
  )?;
  Ok(())
}

/// Version 4: the feed's columns and indexes, filled from every record (issue #155). A record that
/// doesn't decode keeps the defaults, as no row of the feed; reading it fails as before.
fn migrate_to_v4(connection: &Connection) -> Result<(), StoreError> {
  let _step = crate::timing::step("sqlite_migrate");
  connection
    .execute_batch(FEED_COLUMNS_V4)
    .map_err(database_error)?;
  let mut select = connection
    .prepare("SELECT rowid, record FROM messages")
    .map_err(database_error)?;
  let mut update = connection
    .prepare(
      "UPDATE messages SET is_feed_row = ?2, is_event = ?3, reaction_target = ?4, is_reply = ?5
       WHERE rowid = ?1",
    )
    .map_err(database_error)?;
  let mut rows = select.query([]).map_err(database_error)?;
  let mut undecodable = 0usize;
  while let Some(row) = rows.next().map_err(database_error)? {
    let rowid: i64 = row.get(0).map_err(database_error)?;
    let record: Vec<u8> = row.get(1).map_err(database_error)?;
    let Ok(message) = decode_message(&record) else {
      undecodable += 1;
      continue;
    };
    let feed = FeedColumns::of(&message);
    update
      .execute(params![
        rowid,
        feed.is_feed_row,
        feed.is_event,
        feed.maybe_reaction_target.as_ref().map(<[u8; 16]>::as_slice),
        feed.is_reply,
      ])
      .map_err(database_error)?;
  }
  if undecodable > 0 {
    tracing::warn!(
      undecodable,
      "messages left out of the feed's index: their records don't decode"
    );
  }
  Ok(())
}

impl FeedColumns {
  fn of(message: &StoredMessage) -> Self {
    Self {
      is_feed_row: message.is_feed_row(),
      is_event: message.is_event(),
      maybe_reaction_target: message.relation_target().map(|target| *target.as_bytes()),
      is_reply: message.counts_as_reply(),
      is_pinned: message.is_shown_pin(),
      maybe_poster: message
        .is_post()
        .then(|| message.sender_user_id.snowflake().get()),
    }
  }
}

/// `?2, ?3, …` for `count` values after the conversation.
fn placeholders(count: usize) -> String {
  (2..count + 2)
    .map(|at| format!("?{at}"))
    .collect::<Vec<_>>()
    .join(", ")
}

/// Version 1: the tables, and the `in_channel` column that early 1.0 previews lacked (thread
/// replies also sent to the conversation, `MessageMeta::is_also_in_channel`).
fn migrate_to_v1(connection: &Connection) -> Result<(), StoreError> {
  let _step = crate::timing::step("sqlite_migrate");
  connection.execute_batch(SCHEMA_V1).map_err(database_error)?;
  let has_in_channel = connection
    .prepare("SELECT 1 FROM pragma_table_info('messages') WHERE name = 'in_channel'")
    .and_then(|mut statement| statement.exists([]))
    .map_err(database_error)?;
  if !has_in_channel {
    connection
      .execute_batch("ALTER TABLE messages ADD COLUMN in_channel INTEGER NOT NULL DEFAULT 0")
      .map_err(database_error)?;
  }
  Ok(())
}

/// The first string after every string that starts with `prefix`: its last character raised by
/// one. `None` when there is none (empty, or only the highest code points).
fn prefix_end(prefix: &str) -> Option<String> {
  let mut chars: Vec<char> = prefix.chars().collect();
  while let Some(last) = chars.pop() {
    let next = (u32::from(last) + 1..=u32::from(char::MAX)).find_map(char::from_u32);
    if let Some(next) = next {
      chars.push(next);
      return Some(chars.into_iter().collect());
    }
  }
  None
}

#[cfg(test)]
mod tests {
  use rand_core::OsRng;
  use teamcraft_crypto::secret::SymmetricKey;

  use super::*;
  use crate::store::StaticKeySource;
  use crate::store::tests::exercise_store;

  /// Issue #391: freed pages are zeroed, so a deleted record's old copy doesn't stay in the file.
  #[test]
  fn a_prefix_ends_after_every_key_that_starts_with_it() {
    assert_eq!(prefix_end("7/").as_deref(), Some("70"));
    assert_eq!(prefix_end("a\u{10FFFF}").as_deref(), Some("b"));
    assert_eq!(prefix_end(""), None);
    assert_eq!(prefix_end("\u{10FFFF}"), None);
  }

  #[test]
  fn freed_pages_are_overwritten() {
    let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
    let store = SqlCipherStore::open_in_memory(&key).unwrap();
    let secure_delete: i64 = store
      .lock()
      .connection
      .query_row("PRAGMA secure_delete", [], |row| row.get(0))
      .unwrap();
    assert_eq!(secure_delete, 1);
  }

  #[test]
  fn sqlcipher_store_behaves_like_a_store() {
    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    exercise_store(&store);
  }

  /// Storage spike: the optimised variant passes the same checks (feed reads among them). The flag
  /// is global: run alone (`spike_optimised`), as a parallel test would open optimised stores too.
  #[test]
  fn spike_optimised_sqlcipher_store_behaves_like_a_store() {
    set_spike_optimised(true);
    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    set_spike_optimised(false);
    assert!(store.is_optimised);
    exercise_store(&store);
  }

  #[test]
  fn file_is_encrypted_and_needs_the_right_key() {
    let directory = std::env::temp_dir().join(format!("teamcraft-core-test-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("store.db");
    let _ = std::fs::remove_file(&path);
    let key = SymmetricKey::generate(&mut OsRng);
    {
      let store = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
      store
        .put(Table::Users, "1", b"very recognizable plaintext")
        .unwrap();
    }
    let raw = std::fs::read(&path).unwrap();
    assert!(!raw.windows(12).any(|window| window == b"recognizable"));
    assert!(!raw.starts_with(b"SQLite format 3"));

    let wrong = SqlCipherStore::open(&path, &StaticKeySource::new(SymmetricKey::generate(&mut OsRng)));
    assert!(matches!(wrong, Err(StoreError::WrongKey)));
    let reopened = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    assert_eq!(
      reopened.get(Table::Users, "1").unwrap(),
      Some(b"very recognizable plaintext".to_vec())
    );
    // Windows can't delete a database file that is still open.
    drop(reopened);
    std::fs::remove_dir_all(&directory).unwrap();
  }

  #[test]
  fn migration_steps_are_numbered() {
    crate::store::sql_group::tests::assert_numbered(MIGRATIONS);
  }

  /// Issues #811, #818: an admin's join or an archiving as a message that an older version stored
  /// as listed is hidden now, without rewriting the database.
  #[test]
  fn a_row_listed_by_an_older_version_follows_what_this_one_hides() {
    use teamcraft_proto::{Id, Snowflake};

    use crate::store::{ConversationEvent, MessageContent};

    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    let id = |raw: i64| Snowflake::new(raw).unwrap();
    let conversation = ConversationId::from_snowflake(id(1));
    let announced = StoredMessage {
      conversation_id: conversation,
      client_message_id: ClientMessageId::from_bytes([1; 16]),
      maybe_server_id: Some(MessageId::from_snowflake(id(100))),
      sender_user_id: teamcraft_proto::UserId::from_snowflake(id(2)),
      maybe_thread_id: None,
      sent_at_ms: 1_000,
      content: MessageContent::Event {
        event: ConversationEvent::AdminJoined {
          user: teamcraft_proto::UserId::from_snowflake(id(3)),
          is_approved: false,
        },
      },
      is_edited: false,
      edits: Vec::new(),
      maybe_edit_id: None,
      is_pinned: false,
      maybe_verified_commit: None,
      maybe_server_change: None,
      maybe_unreadable: None,
    };
    let archived = StoredMessage {
      client_message_id: ClientMessageId::from_bytes([2; 16]),
      maybe_server_id: Some(MessageId::from_snowflake(id(101))),
      content: MessageContent::Event {
        event: ConversationEvent::Archived,
      },
      ..announced.clone()
    };
    store.upsert_message(&announced).unwrap();
    store.upsert_message(&archived).unwrap();
    store
      .lock()
      .connection
      .execute("UPDATE messages SET is_hidden = 0", [])
      .unwrap();

    assert!(
      store
        .messages(conversation, MessageFilter::TopLevel)
        .unwrap()
        .is_empty()
    );
    assert_eq!(
      store.messages(conversation, MessageFilter::All).unwrap(),
      vec![announced, archived]
    );
  }

  #[test]
  fn an_interrupted_group_of_writes_leaves_none_of_them() {
    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    {
      let store = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
      store.put(Table::Users, "before", b"kept").unwrap();
      store.begin_writes().unwrap();
      store.put(Table::Outbox, "1", b"entry").unwrap();
      store.put(Table::SyncState, "sync", b"cursor").unwrap();
      // The app dies here: the group never ends.
    }
    let reopened = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    assert_eq!(
      reopened.get(Table::Users, "before").unwrap(),
      Some(b"kept".to_vec())
    );
    assert_eq!(reopened.get(Table::Outbox, "1").unwrap(), None);
    assert_eq!(reopened.get(Table::SyncState, "sync").unwrap(), None);
    // And the reopened store commits groups again.
    crate::store::write_group(&reopened, || reopened.put(Table::Outbox, "2", b"entry")).unwrap();
    drop(reopened);
    std::fs::remove_dir_all(&directory).unwrap();
  }

  #[test]
  fn a_panic_undoes_its_group() {
    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    crate::store::tests::a_panic_undoes_its_group(&store);
  }

  /// A write outside a group that fails is lost: the MLS state would be written again. MLS saves
  /// always run in a group, so this is the rule for everybody else.
  #[test]
  fn a_failed_write_outside_a_group_counts_as_lost() {
    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    store
      .lock()
      .connection
      .execute_batch("ALTER TABLE kv RENAME TO kv_gone")
      .unwrap();
    assert!(store.put(Table::SyncState, "sync", b"cursor").is_err());
    assert_eq!(store.write_tally(), Some(WriteTally { lost: 1, foreign: 0 }));
  }

  #[test]
  fn a_failed_write_undoes_its_group() {
    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    store.begin_writes().unwrap();
    store.put(Table::Outbox, "1", b"entry").unwrap();
    // A write SQLite refuses: the table is gone.
    store
      .lock()
      .connection
      .execute_batch("ALTER TABLE kv RENAME TO kv_gone")
      .unwrap();
    assert!(store.put(Table::SyncState, "sync", b"cursor").is_err());
    store
      .lock()
      .connection
      .execute_batch("ALTER TABLE kv_gone RENAME TO kv")
      .unwrap();
    assert!(matches!(store.end_writes(), Err(StoreError::GroupFailed(_))));
    assert_eq!(store.get(Table::Outbox, "1").unwrap(), None);
    let lost = Some(WriteTally { lost: 1, foreign: 0 });
    assert_eq!(store.write_tally(), lost);
    crate::store::write_group(&store, || store.put(Table::Outbox, "2", b"entry")).unwrap();
    assert_eq!(store.write_tally(), lost, "a commit changes nothing");
  }

  /// Issue #424 review, H1: the layout marks the MLS state per entry; 1.0.8 (its steps end before
  /// the marker) refuses such a database instead of reading no MLS state.
  #[test]
  fn a_version_before_the_mls_state_per_entry_refuses_the_database() {
    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    let as_in_1_0_8 = &MIGRATIONS[..2];
    assert!(matches!(
      run_migrations(&store.lock().connection, as_in_1_0_8),
      Err(StoreError::NewerSchema { found, supported: 2 }) if found == SCHEMA_VERSION
    ));
  }

  /// Issue #155: a database from before the feed's columns gets them, filled from its records.
  #[test]
  fn a_database_before_the_feed_columns_has_them_filled() {
    use crate::store::tests::{id, message};
    use crate::store::{MessageContent, MessageOrder};

    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    let conversation = id(5);
    let root = message(conversation, 1, Some(100), None, 1);
    let reply = message(conversation, 2, Some(110), Some(100), 2);
    let mut reaction = message(conversation, 3, Some(120), None, 3);
    reaction.content = MessageContent::Reaction {
      target: root.client_message_id,
      emoji: "+1".into(),
      is_added: true,
      maybe_custom: None,
    };
    let later = message(conversation, 4, Some(130), None, 4);
    {
      let connection = Connection::open(&path).unwrap();
      keyed(&connection, &key);
      run_migrations(&connection, &MIGRATIONS[..3]).unwrap();
      for stored in [&root, &reply, &reaction, &later] {
        let (sort_group, sort_value) = stored.sort_key();
        connection
          .execute(
            "INSERT INTO messages
               (conversation_id, client_message_id, sort_group, sort_value, thread_id, is_hidden, in_channel, record)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
            params![
              conversation.snowflake().get(),
              stored.client_message_id.as_bytes().as_slice(),
              sort_group,
              sort_value,
              stored.maybe_thread_id.map(|thread| thread.snowflake().get()),
              stored.is_hidden(),
              serde_json::to_vec(stored).unwrap(),
            ],
          )
          .unwrap();
      }
    }
    let store = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    assert_eq!(store.feed_len(conversation).unwrap(), 2);
    assert_eq!(store.feed_rows(conversation, 1, 5).unwrap(), vec![later.clone()]);
    assert_eq!(store.feed_ranks(conversation, &[later.order()]).unwrap(), [1]);
    let past_all = MessageOrder {
      value: i64::MAX,
      ..later.order()
    };
    assert_eq!(
      store
        .feed_ranks(conversation, &[past_all, root.order(), later.order()])
        .unwrap(),
      [2, 0, 1]
    );
    assert_eq!(
      store
        .reactions_to(conversation, &[root.client_message_id])
        .unwrap(),
      vec![reaction]
    );
    assert_eq!(store.reply_counts(conversation, &[id(100)]).unwrap(), [1]);
    drop(store);
    std::fs::remove_dir_all(&directory).unwrap();
  }

  /// Issue #1757: a database from before the pinned column gets it, filled from its records, and
  /// the pinned panel's read finds the pins made before the upgrade (a body that only spells a pin
  /// is none).
  #[test]
  fn a_database_before_the_pinned_column_has_it_filled() {
    use crate::store::MessageContent;
    use crate::store::tests::{id, message};

    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    let conversation = id(6);
    let mut pinned = message(conversation, 1, Some(100), None, 1);
    pinned.is_pinned = true;
    let mut spelled = message(conversation, 2, Some(110), None, 2);
    spelled.content = MessageContent::Text {
      body: r#"{"is_pinned":true}"#.into(),
      mentions: Vec::new(),
      meta: Default::default(),
    };
    let mut control = message(conversation, 3, Some(120), None, 3);
    control.content = MessageContent::Pin {
      target: pinned.client_message_id,
      is_pinned: true,
    };
    control.is_pinned = true;
    let mut pending = message(conversation, 4, None, None, 4);
    pending.is_pinned = true;
    {
      let connection = Connection::open(&path).unwrap();
      keyed(&connection, &key);
      run_migrations(&connection, &MIGRATIONS[..5]).unwrap();
      for stored in [&pinned, &spelled, &control, &pending] {
        let (sort_group, sort_value) = stored.sort_key();
        connection
          .execute(
            "INSERT INTO messages
               (conversation_id, client_message_id, sort_group, sort_value, thread_id, is_hidden, in_channel, record)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
            params![
              conversation.snowflake().get(),
              stored.client_message_id.as_bytes().as_slice(),
              sort_group,
              sort_value,
              stored.maybe_thread_id.map(|thread| thread.snowflake().get()),
              stored.is_hidden(),
              serde_json::to_vec(stored).unwrap(),
            ],
          )
          .unwrap();
      }
    }
    let store = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    assert_eq!(
      store.pinned_messages(conversation).unwrap(),
      vec![pinned.clone(), pending]
    );
    let marked: i64 = store
      .lock()
      .connection
      .query_row("SELECT count(*) FROM messages WHERE is_pinned = 1", [], |row| {
        row.get(0)
      })
      .unwrap();
    assert_eq!(marked, 2, "only the shown pins are marked");
    pinned.is_pinned = false;
    store.upsert_message(&pinned).unwrap();
    assert_eq!(store.pinned_messages(conversation).unwrap().len(), 1);
    drop(store);
    std::fs::remove_dir_all(&directory).unwrap();
  }

  /// Issue #1790: a database from before the posts' column and the mentions' table gets them,
  /// filled from its records, and the reads find the posts and mentions written before the upgrade
  /// (a body that only spells a mention is none, a pending message is no post). The thread index
  /// needs no filling: the thread's read finds its replies at once.
  #[test]
  fn a_database_before_the_people_indexes_has_them_filled() {
    use crate::store::tests::{id, media_content, message};
    use crate::store::{MessageContent, UserLink};

    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    let conversation = id(6);
    let (me, peer) = (id::<UserId>(1), id::<UserId>(2));
    let mut mention = message(conversation, 1, Some(100), None, 1);
    mention.sender_user_id = peer;
    mention.content = MessageContent::Text {
      body: "hi".into(),
      mentions: vec![me, peer],
      meta: Default::default(),
    };
    let mut spelled = message(conversation, 2, Some(110), Some(100), 2);
    spelled.content = MessageContent::Text {
      body: r#""mentions":[1]"#.into(),
      mentions: Vec::new(),
      meta: Default::default(),
    };
    let mut file = message(conversation, 3, Some(120), Some(100), 3);
    file.content = media_content("image/png");
    let pending = message(conversation, 4, None, None, 4);
    let mut reaction = message(conversation, 5, Some(130), None, 5);
    reaction.content = MessageContent::Reaction {
      target: mention.client_message_id,
      emoji: "👍".into(),
      is_added: true,
      maybe_custom: None,
    };
    let written = [&mention, &spelled, &file, &pending, &reaction];
    {
      let connection = Connection::open(&path).unwrap();
      keyed(&connection, &key);
      run_migrations(&connection, &MIGRATIONS[..6]).unwrap();
      for stored in written {
        let (sort_group, sort_value) = stored.sort_key();
        connection
          .execute(
            "INSERT INTO messages
               (conversation_id, client_message_id, sort_group, sort_value, thread_id, is_hidden, in_channel, record)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
            params![
              conversation.snowflake().get(),
              stored.client_message_id.as_bytes().as_slice(),
              sort_group,
              sort_value,
              stored.maybe_thread_id.map(|thread| thread.snowflake().get()),
              stored.is_hidden(),
              serde_json::to_vec(stored).unwrap(),
            ],
          )
          .unwrap();
      }
    }
    let store = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    let mentions = |user| {
      store
        .user_messages(conversation, user, UserLink::Mentioned, 10)
        .unwrap()
    };
    let posts = |user| {
      store
        .user_messages(conversation, user, UserLink::Posted, 10)
        .unwrap()
    };
    assert_eq!(mentions(me), vec![mention.clone()]);
    assert_eq!(mentions(peer), vec![mention.clone()]);
    assert_eq!(posts(peer), vec![mention.clone()]);
    assert_eq!(posts(me), vec![file.clone(), spelled.clone()], "newest first");
    assert_eq!(
      store
        .messages(conversation, MessageFilter::Thread(id(100)))
        .unwrap(),
      vec![spelled.clone(), file.clone()]
    );
    // Written after the upgrade: the indexes follow.
    mention.content = MessageContent::Text {
      body: "hi".into(),
      mentions: vec![peer],
      meta: Default::default(),
    };
    store.upsert_message(&mention).unwrap();
    assert!(mentions(me).is_empty());
    store
      .delete_message(conversation, mention.client_message_id)
      .unwrap();
    assert!(mentions(peer).is_empty());
    assert!(posts(peer).is_empty());
    drop(store);
    std::fs::remove_dir_all(&directory).unwrap();
  }

  /// Issue #424 review, H2: a commit of another connection to the same file (another process)
  /// shows in the tally, so the next MLS save writes the whole state.
  #[test]
  fn another_connections_commit_shows_in_the_tally() {
    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    // Theirs first: opening truncates the log, which moves the other connection's data version.
    let theirs = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
    let ours = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    ours.put(Table::Users, "1", b"ours").unwrap();
    assert_eq!(ours.write_tally(), Some(WriteTally::default()));
    theirs.put(Table::Users, "2", b"theirs").unwrap();
    assert_eq!(ours.write_tally().map(|tally| tally.foreign), Some(1));
    drop((ours, theirs));
    std::fs::remove_dir_all(&directory).unwrap();
  }

  /// Issue #424: a save of the MLS state in a group SQLite rolled back (a full disk) went
  /// through as far as the save could tell. The tally tells the next save, which writes the
  /// whole state again: the database holds what the provider holds, also after a restart.
  #[test]
  fn the_mls_state_is_written_again_after_a_rolled_back_group() {
    use openmls_traits::OpenMlsProvider as _;

    use crate::mls_storage::{SavedMlsStorage, load_mls_storage, save_mls_storage};

    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    let provider = openmls_rust_crypto::OpenMlsRustCrypto::default();
    let set = |key: &[u8], maybe_value: Option<&[u8]>| match maybe_value {
      Some(value) => provider.storage().set_value(key.to_vec(), value.to_vec()),
      None => provider.storage().remove_value(key),
    };
    {
      let store = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
      let saved = SavedMlsStorage::default();
      set(b"epoch", Some(b"1"));
      set(b"spent key package", Some(b"secret"));
      save_mls_storage(&store, &provider, &saved).unwrap();

      set(b"epoch", Some(b"2"));
      set(b"spent key package", None);
      store.begin_writes().unwrap();
      save_mls_storage(&store, &provider, &saved).unwrap();
      store.lock().connection.execute_batch("ROLLBACK").unwrap();
      assert!(store.end_writes().is_err());

      set(b"next group", Some(b"3"));
      save_mls_storage(&store, &provider, &saved).unwrap();
    }
    let reopened = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    let (loaded, _) = load_mls_storage(&reopened).unwrap();
    assert_eq!(
      *loaded.storage().values.read().unwrap(),
      *provider.storage().values.read().unwrap()
    );
    drop(reopened);
    std::fs::remove_dir_all(&directory).unwrap();
  }

  #[test]
  fn a_rolled_back_group_takes_its_feed_version_along() {
    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    let conversation = crate::store::tests::id(10);
    let row = crate::store::tests::message(conversation, 1, Some(10), None, 1);
    store.upsert_message(&row).unwrap();
    let before = store.feed_version(conversation).unwrap();
    store.begin_writes().unwrap();
    store
      .upsert_message(&crate::store::StoredMessage {
        is_edited: true,
        ..row
      })
      .unwrap();
    assert_ne!(store.feed_version(conversation).unwrap(), before);
    store.lock().connection.execute_batch("ROLLBACK").unwrap();
    store.end_writes().unwrap_err();
    assert_eq!(store.feed_version(conversation).unwrap(), before);
  }

  #[test]
  fn writes_after_sqlite_rolled_the_group_back_are_refused() {
    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    store.begin_writes().unwrap();
    store.put(Table::Outbox, "1", b"entry").unwrap();
    // What SQLite does on a full disk: the transaction is gone.
    store.lock().connection.execute_batch("ROLLBACK").unwrap();
    assert!(matches!(
      store.put(Table::SyncState, "sync", b"cursor"),
      Err(StoreError::GroupFailed(_))
    ));
    assert!(store.end_writes().is_err());
    assert_eq!(
      store.get(Table::SyncState, "sync").unwrap(),
      None,
      "not committed on its own"
    );
    // The next group works again.
    crate::store::write_group(&store, || store.put(Table::Outbox, "2", b"entry")).unwrap();
    assert!(store.get(Table::Outbox, "2").unwrap().is_some());
  }

  #[test]
  fn a_database_of_the_first_layout_is_upgraded() {
    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    {
      // Early 1.0 previews: no `in_channel` column, no version.
      let connection = Connection::open(&path).unwrap();
      keyed(&connection, &key);
      connection.execute_batch(SCHEMA_V1).unwrap();
      connection
        .execute(
          "INSERT INTO kv (tbl, key, value) VALUES ('saved_searches', 'legacy', x'6f6e65')",
          [],
        )
        .unwrap();
    }
    let store = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
    assert_eq!(
      store.get(Table::SavedSearches, "legacy").unwrap(),
      Some(b"one".to_vec())
    );
    exercise_store(&store);
    let version: i64 = store
      .lock()
      .connection
      .query_row("PRAGMA user_version", [], |row| row.get(0))
      .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    drop(store);
    // Opening again finds nothing to do.
    SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    std::fs::remove_dir_all(&directory).unwrap();
  }

  #[test]
  fn a_database_of_a_newer_version_is_refused_untouched() {
    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    drop(SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap());
    {
      let connection = Connection::open(&path).unwrap();
      keyed(&connection, &key);
      connection.execute_batch("PRAGMA user_version = 99").unwrap();
    }
    let opened = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate()));
    let Err(error) = opened else {
      panic!("a newer layout opened");
    };
    assert!(
      matches!(
        error,
        StoreError::NewerSchema {
          found: 99,
          supported: SCHEMA_VERSION
        }
      ),
      "{error:?}"
    );
    assert!(error.is_unreadable());
    let connection = Connection::open(&path).unwrap();
    keyed(&connection, &key);
    let version: i64 = connection
      .query_row("PRAGMA user_version", [], |row| row.get(0))
      .unwrap();
    assert_eq!(version, 99, "left as it was");
    drop(connection);
    std::fs::remove_dir_all(&directory).unwrap();
  }

  #[test]
  fn a_damaged_file_is_reported_as_unreadable() {
    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    {
      let store = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
      for index in 0..200 {
        store.put(Table::Users, &index.to_string(), &[7u8; 512]).unwrap();
      }
    }
    // Overwrite pages past the first: SQLCipher's page MAC catches the damage on read.
    let mut bytes = std::fs::read(&path).unwrap();
    let length = bytes.len();
    for byte in &mut bytes[4096..length] {
      *byte ^= 0xa5;
    }
    std::fs::write(&path, &bytes).unwrap();
    let error = match SqlCipherStore::open(&path, &StaticKeySource::new(key)) {
      Err(error) => error,
      Ok(store) => store.list(Table::Users).unwrap_err(),
    };
    assert!(error.is_unreadable(), "{error:?}");
    std::fs::remove_dir_all(&directory).unwrap();
  }

  fn keyed(connection: &Connection, key: &SymmetricKey) {
    let hex: String = key
      .expose_secret()
      .iter()
      .map(|byte| format!("{byte:02x}"))
      .collect();
    connection
      .execute_batch(&format!("PRAGMA key = \"x'{hex}'\";"))
      .unwrap();
  }

  /// Issue #1684: a crash left the log on disk; the next opening truncates it.
  #[test]
  fn opening_the_store_clears_a_log_left_by_a_crash() {
    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = || StaticKeySource::new(SymmetricKey::from_bytes([5; 32]));
    let store = SqlCipherStore::open(&path, &key()).unwrap();
    store.put(Table::MlsStorage, "state", &[7; 4096]).unwrap();
    let crashed = scratch_dir();
    let crashed_path = crashed.join("store.db");
    std::fs::copy(&path, &crashed_path).unwrap();
    std::fs::copy(
      path.with_extension("db-wal"),
      crashed_path.with_extension("db-wal"),
    )
    .unwrap();
    assert!(
      std::fs::metadata(crashed_path.with_extension("db-wal"))
        .unwrap()
        .len()
        > 0
    );
    drop(store);

    let reopened = SqlCipherStore::open(&crashed_path, &key()).unwrap();
    assert_eq!(
      std::fs::metadata(crashed_path.with_extension("db-wal"))
        .unwrap()
        .len(),
      0,
      "the log the crash left was not truncated"
    );
    assert_eq!(
      reopened.get(Table::MlsStorage, "state").unwrap(),
      Some(vec![7; 4096])
    );
    drop(reopened);
    std::fs::remove_dir_all(&directory).unwrap();
    std::fs::remove_dir_all(&crashed).unwrap();
  }

  fn scratch_dir() -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!(
      "teamcraft-sqlcipher-{}",
      rand_core::RngCore::next_u64(&mut OsRng)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    directory
  }
}
