//! Native [`LocalStore`] on SQLCipher (e2ee.md §9). The whole file is encrypted with a raw 256-bit
//! key from a [`DatabaseKeySource`]; nothing readable touches the disk.
//!
//! The layout has a version (`PRAGMA user_version`, [`MIGRATIONS`]); opening upgrades an older
//! database step by step and refuses a newer one instead of misreading it (issue #160).

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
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
  Attached, AttachedRange, ClassifySlice, DatabaseKeySource, FeedChange, FeedSide, FeedVersion, LocalStore,
  MessageEdge, MessageFilter, MessageOrder, MessageSlot, ReadThrough, RowClassifier, RowFlags, StoreError,
  StoredMessage, Table, UnreadStart, UnreadTally, UserLink, WriteTally,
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
  // Each conversation's feed length, kept on write (storage plan PR 1), counted once here.
  Migration {
    version: 8,
    kind: MigrationKind::Layout(migrate_to_v8),
  },
  // The unread counts' row flags (docs/unread-model.md §4.3), decided later by the core's rules.
  Migration {
    version: 9,
    kind: MigrationKind::Layout(migrate_to_v9),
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
/// What the store keeps per conversation so a read needn't count its messages: for now the length
/// of its feed ([`LocalStore::feed_len`]), written in the same transaction as the rows that change
/// it. The unread model's summary (docs/unread-model.md) adds its columns here. The layout step
/// counts the feeds of an existing database once.
const CONVERSATION_SUMMARY_V8: &str = "
  CREATE TABLE conversation_summary (
    conversation_id INTEGER PRIMARY KEY,
    feed_len INTEGER NOT NULL DEFAULT 0
  );
  INSERT INTO conversation_summary (conversation_id, feed_len)
    SELECT conversation_id, count(*) FROM messages WHERE is_feed_row = 1 GROUP BY conversation_id;
";
/// The unread counts' row flags (docs/unread-model.md §4.3, §4.4): whether a message counts as
/// unread after the read position, whether it then mentions the user, and the revision of the
/// rules that decided both ([`super::RulesRevision`]; 0: not decided). The partial index holds the
/// counting rows only, with the mention, so a range count or a first-unread seek reads it alone.
/// `classified_feeds` says from where on a conversation's flags were all decided by which rules;
/// a conversation without a row there, or with other rules, is counted by decoding its rows. The
/// layout step decides nothing: the store doesn't know the rules, the core's job does it
/// (`crate::row_flags`).
const ROW_FLAGS_V9: &str = "
  ALTER TABLE messages ADD COLUMN counts INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE messages ADD COLUMN mentions_me INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE messages ADD COLUMN classified_by INTEGER NOT NULL DEFAULT 0;
  CREATE INDEX messages_counting
    ON messages (conversation_id, sort_group, sort_value, client_message_id, mentions_me) WHERE counts = 1;
  CREATE TABLE classified_feeds (
    conversation_id INTEGER PRIMARY KEY,
    revision INTEGER NOT NULL,
    classified_from INTEGER NOT NULL
  );
";
/// The feed's display order, ties broken as [`super::MessageOrder`] does.
const FEED_ORDER: &str = "ORDER BY sort_group, sort_value, client_message_id";
/// The feed's display order backwards, for reads from its end.
const FEED_ORDER_DESC: &str = "ORDER BY sort_group DESC, sort_value DESC, client_message_id DESC";
/// Rows a rank probe counts from either end of the feed before it tries again with four times as
/// many ([`rank_from_nearer_end`]): small, so a rank near either end costs little, also the one
/// near the start that the probe from the end misses first.
const RANK_PROBE_ROWS: usize = 64;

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
  /// What decides the row flags of every message written ([`LocalStore::set_row_classifier`]);
  /// apart from the connection, so a write decides them before it waits for the connection.
  maybe_classifier: RwLock<Option<Arc<dyn RowClassifier>>>,
}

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
      maybe_classifier: RwLock::new(None),
    })
  }

  fn classifier(&self) -> Option<Arc<dyn RowClassifier>> {
    // A poisoned lock only means another thread panicked while it swapped the pointer.
    self
      .maybe_classifier
      .read()
      .unwrap_or_else(PoisonError::into_inner)
      .clone()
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

  /// [`Self::write`] for a write of several statements that must land together. Inside a group of
  /// writes the group's transaction holds them (a failure undoes the group); outside one they run in
  /// a savepoint, so a crash or a failure between them leaves none of them.
  fn write_atomic(
    &self,
    statements: impl FnOnce(&Connection) -> rusqlite::Result<usize>,
  ) -> Result<(), StoreError> {
    self.write(|connection| {
      if !connection.is_autocommit() {
        return statements(connection);
      }
      connection.execute_batch("SAVEPOINT message_write")?;
      match statements(connection) {
        Ok(changed) => {
          connection.execute_batch("RELEASE message_write")?;
          Ok(changed)
        },
        Err(error) => {
          // The write already failed; a failed rollback leaves the savepoint to the next one, which
          // SQLite nests. The first error is the one worth reporting.
          let _ = connection.execute_batch("ROLLBACK TO message_write; RELEASE message_write");
          Err(error)
        },
      }
    })
  }
}

impl SqlCipherStore {
  /// The rows `start..start + len` of a feed of `total` rows, read from whichever end of its index
  /// is nearer: the newest rows skip nothing, older ones skip the rows after them.
  fn feed_rows_from_nearer_end(
    connection: &Connection,
    conversation: ConversationId,
    start: usize,
    len: usize,
    total: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let take = len.min(total.saturating_sub(start));
    if take == 0 {
      return Ok(Vec::new());
    }
    let after = total - start - take;
    let (order, skip, is_backwards) = if after < start {
      (FEED_ORDER_DESC, after, true)
    } else {
      (FEED_ORDER, start, false)
    };
    let mut records: Vec<Vec<u8>> = connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1 {order}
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
    if is_backwards {
      records.reverse();
    }
    records.iter().map(|record| decode_message(record)).collect()
  }

  /// [`LocalStore::feed_ranks`] of several orders: the ranks of the first and the last from the
  /// nearer end, then the feed's index walked between them, reading keys only.
  fn feed_ranks_by_walk(
    connection: &Connection,
    conversation: ConversationId,
    orders: &[MessageOrder],
    total: usize,
  ) -> Result<Vec<usize>, StoreError> {
    let mut sorted: Vec<(usize, MessageOrder)> = orders.iter().copied().enumerate().collect();
    sorted.sort_by_key(|(_, order)| *order);
    let (Some((_, first)), Some((_, last))) = (sorted.first().copied(), sorted.last().copied()) else {
      return Ok(Vec::new());
    };
    let first_rank = rank_from_nearer_end(connection, conversation, &first, total)?;
    let mut statement = connection
      .prepare_cached(&format!(
        "SELECT sort_group, sort_value, client_message_id FROM messages
         WHERE conversation_id = ?1 AND is_feed_row = 1
           AND (sort_group, sort_value, client_message_id) >= (?2, ?3, ?4)
           AND (sort_group, sort_value, client_message_id) < (?5, ?6, ?7) {FEED_ORDER}"
      ))
      .map_err(database_error)?;
    let mut rows = statement
      .query(params![
        conversation.snowflake().get(),
        first.group,
        first.value,
        first.client_message_id.as_slice(),
        last.group,
        last.value,
        last.client_message_id.as_slice()
      ])
      .map_err(database_error)?;
    let mut ranks = vec![0; orders.len()];
    let mut pending = sorted.into_iter().peekable();
    let mut before = first_rank;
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
    let maybe_classifier = self.classifier();
    let (flags, classified_by) = maybe_classifier
      .as_ref()
      .map_or((RowFlags::default(), 0), |classifier| {
        (classifier.flags(message), classifier.revision().get())
      });
    self.write_atomic(|connection| {
      // A row decided by other rules than its conversation's (another process, none at all): the
      // conversation counts by decoding until the job decides it again.
      connection
        .prepare_cached("DELETE FROM classified_feeds WHERE conversation_id = ?1 AND revision != ?2")?
        .execute(params![message.conversation_id.snowflake().get(), classified_by])?;
      let was_feed_row = note_feed_change(
        connection,
        message.conversation_id,
        message.client_message_id,
        Some(message),
      )?;
      add_feed_len(
        connection,
        message.conversation_id,
        i64::from(feed.is_feed_row) - i64::from(was_feed_row),
      )?;
      connection.execute(
        "INSERT INTO messages
           (conversation_id, client_message_id, sort_group, sort_value, thread_id, is_hidden, in_channel, record,
            is_feed_row, is_event, reaction_target, is_reply, is_pinned, poster_id, counts, mentions_me,
            classified_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT (conversation_id, client_message_id) DO UPDATE SET
           sort_group = excluded.sort_group, sort_value = excluded.sort_value,
           thread_id = excluded.thread_id, is_hidden = excluded.is_hidden,
           in_channel = excluded.in_channel, record = excluded.record,
           is_feed_row = excluded.is_feed_row, is_event = excluded.is_event,
           reaction_target = excluded.reaction_target, is_reply = excluded.is_reply,
           is_pinned = excluded.is_pinned, poster_id = excluded.poster_id,
           counts = excluded.counts, mentions_me = excluded.mentions_me,
           classified_by = excluded.classified_by",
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
          flags.counts,
          flags.mentions_me,
          classified_by,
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
  /// Walks the order index from the newest server-ordered row: a row that is no event is a server
  /// message; only an event's record is decoded, to tell a line this device derived from the
  /// server's event messages.
  fn read_through(&self, conversation: ConversationId) -> Result<ReadThrough, StoreError> {
    let inner = self.lock();
    let mut statement = inner
      .connection
      .prepare_cached(
        "SELECT sort_value, CASE WHEN is_event = 1 THEN record END FROM messages
           WHERE conversation_id = ?1 AND sort_group = 0 ORDER BY sort_value DESC",
      )
      .map_err(database_error)?;
    let mut rows = statement
      .query(params![conversation.snowflake().get()])
      .map_err(database_error)?;
    let mut through = ReadThrough::default();
    while let Some(row) = rows.next().map_err(database_error)? {
      let maybe_event: Option<Vec<u8>> = row.get(1).map_err(database_error)?;
      let maybe_message = maybe_event.map(|record| decode_message(&record)).transpose()?;
      match maybe_message {
        Some(message) if message.maybe_server_id.is_none() => {
          through.maybe_line = through.maybe_line.or(message.line_position());
        },
        Some(message) => {
          through.maybe_server_id = message.maybe_server_id;
          break;
        },
        None => {
          let raw: i64 = row.get(0).map_err(database_error)?;
          through.maybe_server_id = teamcraft_proto::Snowflake::new(raw)
            .ok()
            .map(MessageId::from_snowflake);
          break;
        },
      }
    }
    Ok(through)
  }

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

  fn keeps_row_flags(&self) -> bool {
    true
  }

  /// Flags decided by other rules than `classifier`'s stop counting for their conversations: the
  /// conversations' `classified_feeds` rows go, in one statement, and the job decides them again.
  fn set_row_classifier(&self, classifier: Arc<dyn RowClassifier>) -> Result<(), StoreError> {
    let revision = classifier.revision();
    let is_same = self
      .classifier()
      .is_some_and(|current| current.revision() == revision);
    if !is_same {
      self.write(|connection| {
        connection.execute(
          "DELETE FROM classified_feeds WHERE revision != ?1",
          params![revision.get()],
        )
      })?;
    }
    *self
      .maybe_classifier
      .write()
      .unwrap_or_else(PoisonError::into_inner) = Some(classifier);
    Ok(())
  }

  /// The newest conversation with feed rows and no decided flags; those without feed rows have no
  /// row that could count.
  fn next_unclassified(&self) -> Result<Option<ConversationId>, StoreError> {
    if self.classifier().is_none() {
      return Ok(None);
    }
    let maybe_raw: Option<i64> = self
      .lock()
      .connection
      .prepare_cached(
        "SELECT summary.conversation_id FROM conversation_summary AS summary
         WHERE summary.feed_len > 0 AND NOT EXISTS
           (SELECT 1 FROM classified_feeds AS done WHERE done.conversation_id = summary.conversation_id)
         ORDER BY summary.conversation_id DESC LIMIT 1",
      )
      .and_then(|mut statement| statement.query_row([], |row| row.get(0)).optional())
      .map_err(database_error)?;
    Ok(maybe_raw.and_then(conversation_of))
  }

  /// Reads the feed's server rows in order through the feed's index, decodes those whose flags
  /// another revision (or none) decided, and writes their flags; at the end the conversation is
  /// noted as decided from `start` on.
  fn classify_rows(
    &self,
    conversation: ConversationId,
    start: UnreadStart,
    maybe_resume: Option<MessageOrder>,
    max_rows: usize,
  ) -> Result<ClassifySlice, StoreError> {
    let Some(classifier) = self.classifier() else {
      return Ok(ClassifySlice::Done);
    };
    let revision = classifier.revision().get();
    // From the later of the cursor and the start: rows the start passed meanwhile need no flags.
    let (after_value, after_client) = match maybe_resume {
      Some(resume) if resume.value >= start.lowest() => (resume.value, resume.client_message_id.to_vec()),
      _ => (start.lowest(), Vec::new()),
    };
    let mut outcome = Ok(ClassifySlice::Done);
    self.write_atomic(|connection| {
      let rows = undecided_rows(
        connection,
        conversation,
        revision,
        after_value,
        &after_client,
        max_rows,
      )?;
      let mut update = connection.prepare_cached(
        "UPDATE messages SET counts = ?2, mentions_me = ?3, classified_by = ?4 WHERE rowid = ?1",
      )?;
      let mut undecodable = 0usize;
      for row in &rows {
        let Some(record) = &row.maybe_record else {
          continue;
        };
        // A record that doesn't decode counts nowhere, as a decoding count fails on it.
        let flags = decode_message(record).map_or_else(
          |_| {
            undecodable += 1;
            RowFlags::default()
          },
          |message| classifier.flags(&message),
        );
        update.execute(params![row.rowid, flags.counts, flags.mentions_me, revision])?;
      }
      if undecodable > 0 {
        tracing::warn!(
          undecodable,
          "messages left out of the unread counts: their records don't decode"
        );
      }
      if let Some(last) = rows.last().filter(|_| rows.len() >= max_rows) {
        outcome = Ok(ClassifySlice::Continue(last.order));
        return Ok(rows.len());
      }
      // Another writer may have written a row by other rules behind the cursor: the conversation
      // stays undecided, and the job's next pass decides that row.
      if has_undecided_rows(connection, conversation, revision, start.lowest())? {
        return Ok(rows.len());
      }
      connection
        .prepare_cached(
          "INSERT INTO classified_feeds (conversation_id, revision, classified_from) VALUES (?1, ?2, ?3)
           ON CONFLICT (conversation_id) DO UPDATE SET
             classified_from = min(classified_from, excluded.classified_from), revision = excluded.revision",
        )?
        .execute(params![conversation.snowflake().get(), revision, start.lowest()])
    })?;
    outcome
  }

  /// The counting rows' index from where the flags are decided; the rows before that, if `start`
  /// lies before it, decoded. A conversation the current rules haven't decided is decoded whole
  /// from `start`.
  fn unread_tally(
    &self,
    conversation: ConversationId,
    start: UnreadStart,
    classifier: &dyn RowClassifier,
  ) -> Result<UnreadTally, StoreError> {
    let inner = self.lock();
    let connection = &inner.connection;
    let lowest = start.lowest();
    let Some(decided_from) = decided_from(connection, conversation, classifier)? else {
      return decoded_range_tally(connection, conversation, lowest, i64::MAX, classifier);
    };
    let before = if lowest < decided_from {
      decoded_range_tally(connection, conversation, lowest, decided_from, classifier)?
    } else {
      UnreadTally::default()
    };
    Ok(before + flagged_tally(connection, conversation, lowest.max(decided_from))?)
  }

  /// As [`Self::unread_tally`]: one seek in the counting rows' index where the flags are decided.
  fn first_unread(
    &self,
    conversation: ConversationId,
    start: UnreadStart,
    classifier: &dyn RowClassifier,
  ) -> Result<Option<MessageOrder>, StoreError> {
    let inner = self.lock();
    let connection = &inner.connection;
    let lowest = start.lowest();
    let Some(decided_from) = decided_from(connection, conversation, classifier)? else {
      return decoded_first_counting(connection, conversation, lowest, i64::MAX, classifier);
    };
    if lowest < decided_from
      && let Some(first) = decoded_first_counting(connection, conversation, lowest, decided_from, classifier)?
    {
      return Ok(Some(first));
    }
    first_flagged(connection, conversation, lowest.max(decided_from))
  }

  /// One lookup: the length is kept on write ([`CONVERSATION_SUMMARY_V8`]).
  fn feed_len(&self, conversation: ConversationId) -> Result<usize, StoreError> {
    stored_feed_len(&self.lock().connection, conversation)
  }

  /// A range of the feed's index from its nearer end; the offset steps through the index only, not
  /// the records, and the newest rows need none.
  fn feed_rows(
    &self,
    conversation: ConversationId,
    start: usize,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let total = stored_feed_len(&inner.connection, conversation)?;
    Self::feed_rows_from_nearer_end(&inner.connection, conversation, start, len, total)
  }

  /// A rank counted from the nearer end of the index; several in one walk between the first and the
  /// last of them.
  fn feed_ranks(
    &self,
    conversation: ConversationId,
    orders: &[MessageOrder],
  ) -> Result<Vec<usize>, StoreError> {
    let inner = self.lock();
    let total = stored_feed_len(&inner.connection, conversation)?;
    match orders {
      [] => Ok(Vec::new()),
      [order] => Ok(vec![rank_from_nearer_end(
        &inner.connection,
        conversation,
        order,
        total,
      )?]),
      orders => Self::feed_ranks_by_walk(&inner.connection, conversation, orders, total),
    }
  }

  /// A keyset read of the feed's index from the anchor: no rank, no offset.
  fn feed_rows_beside(
    &self,
    conversation: ConversationId,
    anchor: MessageOrder,
    side: FeedSide,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let (comparison, order) = match side {
      FeedSide::Before => ("<", FEED_ORDER_DESC),
      FeedSide::After => (">", FEED_ORDER),
    };
    let inner = self.lock();
    let mut records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1
           AND (sort_group, sort_value, client_message_id) {comparison} (?2, ?3, ?4) {order} LIMIT ?5"
      ))
      .and_then(|mut statement| {
        statement
          .query_map(
            params![
              conversation.snowflake().get(),
              anchor.group,
              anchor.value,
              anchor.client_message_id.as_slice(),
              i64::try_from(len).unwrap_or(i64::MAX)
            ],
            |row| row.get(0),
          )?
          .collect()
      })
      .map_err(database_error)?;
    if side == FeedSide::Before {
      records.reverse();
    }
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
    self.write_atomic(|connection| {
      bump_feed_version(connection, conversation, FeedChange::Reshaped)?;
      connection.execute(
        "UPDATE conversation_summary SET feed_len = 0 WHERE conversation_id = ?1",
        params![conversation.snowflake().get()],
      )?;
      connection.execute(
        "DELETE FROM message_mentions WHERE conversation_id = ?1",
        params![conversation.snowflake().get()],
      )?;
      forget_classified(connection, conversation)?;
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
    self.write_atomic(|connection| {
      let was_feed_row = note_feed_change(connection, conversation, client_message_id, None)?;
      add_feed_len(connection, conversation, -i64::from(was_feed_row))?;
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

#[cfg(test)]
impl SqlCipherStore {
  /// A row's flags and the revision that decided them (0: none).
  pub(crate) fn flags_of(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> (RowFlags, i64) {
    self
      .lock()
      .connection
      .query_row(
        "SELECT counts, mentions_me, classified_by FROM messages
         WHERE conversation_id = ?1 AND client_message_id = ?2",
        params![
          conversation.snowflake().get(),
          client_message_id.as_bytes().as_slice()
        ],
        |row| {
          Ok((
            RowFlags {
              counts: row.get(0)?,
              mentions_me: row.get(1)?,
            },
            row.get(2)?,
          ))
        },
      )
      .unwrap()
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

/// A feed row [`LocalStore::classify_rows`] looked at: its record only if its flags need deciding.
struct UndecidedRow {
  rowid: i64,
  order: MessageOrder,
  maybe_record: Option<Vec<u8>>,
}

/// Up to `max_rows` server rows of the feed after (`after_client` empty: from) `after_value`, in
/// order, with the records of those `revision` didn't decide.
fn undecided_rows(
  connection: &Connection,
  conversation: ConversationId,
  revision: i64,
  after_value: i64,
  after_client: &[u8],
  max_rows: usize,
) -> rusqlite::Result<Vec<UndecidedRow>> {
  // Resuming: after the last row looked at. Starting: from the range's first server ID on (an
  // empty blob sorts before every client message ID).
  let comparison = if after_client.is_empty() { ">=" } else { ">" };
  connection
    .prepare_cached(&format!(
      "SELECT rowid, sort_value, client_message_id,
         CASE WHEN classified_by = ?2 THEN NULL ELSE record END
       FROM messages
       WHERE conversation_id = ?1 AND is_feed_row = 1 AND sort_group = 0
         AND (sort_value, client_message_id) {comparison} (?3, ?4)
       ORDER BY sort_value, client_message_id LIMIT ?5"
    ))?
    .query_map(
      params![
        conversation.snowflake().get(),
        revision,
        after_value,
        after_client,
        i64::try_from(max_rows).unwrap_or(i64::MAX)
      ],
      |row| {
        let client: Vec<u8> = row.get(2)?;
        Ok(UndecidedRow {
          rowid: row.get(0)?,
          order: MessageOrder {
            group: 0,
            value: row.get(1)?,
            client_message_id: client.try_into().unwrap_or([0; 16]),
          },
          maybe_record: row.get(3)?,
        })
      },
    )?
    .collect()
}

/// Whether a server row of the feed from server ID `lowest` on carries flags of other rules than
/// `revision`: keys and the flags' column only, no record.
fn has_undecided_rows(
  connection: &Connection,
  conversation: ConversationId,
  revision: i64,
  lowest: i64,
) -> rusqlite::Result<bool> {
  connection
    .prepare_cached(
      "SELECT 1 FROM messages
       WHERE conversation_id = ?1 AND is_feed_row = 1 AND sort_group = 0 AND sort_value >= ?2
         AND classified_by != ?3
       LIMIT 1",
    )?
    .exists(params![conversation.snowflake().get(), lowest, revision])
}

/// From which server ID on `conversation`'s flags are all decided by `classifier`'s rules; `None`
/// when they aren't.
fn decided_from(
  connection: &Connection,
  conversation: ConversationId,
  classifier: &dyn RowClassifier,
) -> Result<Option<i64>, StoreError> {
  connection
    .prepare_cached(
      "SELECT classified_from FROM classified_feeds WHERE conversation_id = ?1 AND revision = ?2",
    )
    .and_then(|mut statement| {
      statement
        .query_row(
          params![conversation.snowflake().get(), classifier.revision().get()],
          |row| row.get(0),
        )
        .optional()
    })
    .map_err(database_error)
}

/// The counting rows from server ID `lowest` on, and their mentions: the partial index alone.
fn flagged_tally(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
) -> Result<UnreadTally, StoreError> {
  let (rows, mentions): (i64, i64) = connection
    .prepare_cached(
      "SELECT count(*), coalesce(sum(mentions_me), 0) FROM messages
       WHERE conversation_id = ?1 AND counts = 1 AND sort_group = 0 AND sort_value >= ?2",
    )
    .and_then(|mut statement| {
      statement.query_row(params![conversation.snowflake().get(), lowest], |row| {
        Ok((row.get(0)?, row.get(1)?))
      })
    })
    .map_err(database_error)?;
  Ok(UnreadTally {
    rows: usize::try_from(rows).unwrap_or(0),
    mentions: usize::try_from(mentions).unwrap_or(0),
  })
}

/// The first counting row from server ID `lowest` on: one seek in the partial index.
fn first_flagged(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
) -> Result<Option<MessageOrder>, StoreError> {
  connection
    .prepare_cached(
      "SELECT sort_value, client_message_id FROM messages
       WHERE conversation_id = ?1 AND counts = 1 AND sort_group = 0 AND sort_value >= ?2
       ORDER BY sort_value, client_message_id LIMIT 1",
    )
    .and_then(|mut statement| {
      statement
        .query_row(params![conversation.snowflake().get(), lowest], |row| {
          let client: Vec<u8> = row.get(1)?;
          Ok(MessageOrder {
            group: 0,
            value: row.get(0)?,
            client_message_id: client.try_into().unwrap_or([0; 16]),
          })
        })
        .optional()
    })
    .map_err(database_error)
}

/// Visits the decoded server rows of the feed with IDs in `lowest..below`, in order, until `visit`
/// says to stop.
fn visit_decoded_range(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
  below: i64,
  visit: &mut dyn FnMut(&StoredMessage) -> bool,
) -> Result<(), StoreError> {
  let mut statement = connection
    .prepare_cached(&format!(
      "SELECT record FROM messages
       WHERE conversation_id = ?1 AND is_feed_row = 1 AND sort_group = 0
         AND sort_value >= ?2 AND sort_value < ?3 {FEED_ORDER}"
    ))
    .map_err(database_error)?;
  let mut rows = statement
    .query(params![conversation.snowflake().get(), lowest, below])
    .map_err(database_error)?;
  while let Some(row) = rows.next().map_err(database_error)? {
    let record: Vec<u8> = row.get(0).map_err(database_error)?;
    // A record that doesn't decode counts nowhere, as the job leaves it out of the flags: the
    // answer is the same before and after the job reached it.
    let Ok(message) = decode_message(&record) else {
      tracing::warn!("a message left out of the unread counts: its record doesn't decode");
      continue;
    };
    if !visit(&message) {
      break;
    }
  }
  Ok(())
}

/// [`flagged_tally`] by decoding the rows with IDs in `lowest..below`.
fn decoded_range_tally(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
  below: i64,
  classifier: &dyn RowClassifier,
) -> Result<UnreadTally, StoreError> {
  let mut tally = UnreadTally::default();
  visit_decoded_range(connection, conversation, lowest, below, &mut |message| {
    tally.add(classifier.flags(message));
    true
  })?;
  Ok(tally)
}

/// [`first_flagged`] by decoding the rows with IDs in `lowest..below`.
fn decoded_first_counting(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
  below: i64,
  classifier: &dyn RowClassifier,
) -> Result<Option<MessageOrder>, StoreError> {
  let mut maybe_first = None;
  visit_decoded_range(connection, conversation, lowest, below, &mut |message| {
    if classifier.flags(message).counts {
      maybe_first = Some(message.order());
    }
    maybe_first.is_none()
  })?;
  Ok(maybe_first)
}

/// `conversation`'s flags are no longer all decided: its rows went.
fn forget_classified(connection: &Connection, conversation: ConversationId) -> rusqlite::Result<usize> {
  connection
    .prepare_cached("DELETE FROM classified_feeds WHERE conversation_id = ?1")?
    .execute(params![conversation.snowflake().get()])
}

fn conversation_of(raw: i64) -> Option<ConversationId> {
  teamcraft_proto::Snowflake::new(raw)
    .ok()
    .map(ConversationId::from_snowflake)
}

fn decode_message(record: &[u8]) -> Result<StoredMessage, StoreError> {
  super::note_decoded();
  serde_json::from_slice(record).map_err(|error| StoreError::Corrupt(error.to_string()))
}

/// Version 8: the per-conversation summary with each feed's length, counted once from the feed's
/// columns (no record is decoded). From here on every write keeps it.
fn migrate_to_v8(connection: &Connection) -> Result<(), StoreError> {
  let _step = crate::timing::step("sqlite_migrate");
  connection
    .execute_batch(CONVERSATION_SUMMARY_V8)
    .map_err(database_error)
}

/// Version 9: the row flags, their index and the table of decided conversations, all empty: no
/// conversation counts from flags until the core's job decided them (`crate::row_flags`).
fn migrate_to_v9(connection: &Connection) -> Result<(), StoreError> {
  let _step = crate::timing::step("sqlite_migrate");
  connection.execute_batch(ROW_FLAGS_V9).map_err(database_error)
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
/// feed, and says whether the stored message is a row of the feed's index now (`false` when there
/// is none): what the write changes of the feed's length. A record that doesn't decode counts as a
/// change, whatever it was.
fn note_feed_change(
  connection: &Connection,
  conversation: ConversationId,
  client_message_id: ClientMessageId,
  maybe_new: Option<&StoredMessage>,
) -> rusqlite::Result<bool> {
  let maybe_earlier: Option<(Vec<u8>, bool)> = connection
    .prepare_cached(
      "SELECT record, is_feed_row FROM messages WHERE conversation_id = ?1 AND client_message_id = ?2",
    )?
    .query_row(
      params![
        conversation.snowflake().get(),
        client_message_id.as_bytes().as_slice()
      ],
      |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()?;
  let Some((record, was_feed_row)) = maybe_earlier else {
    return Ok(false);
  };
  let maybe_change = match decode_message(&record) {
    Ok(earlier) => FeedChange::of(&earlier, maybe_new),
    Err(_) => Some(FeedChange::Reshaped),
  };
  if let Some(change) = maybe_change {
    bump_feed_version(connection, conversation, change)?;
  }
  Ok(was_feed_row)
}

/// Moves `conversation`'s kept feed length by `delta` (nothing for 0), in the write's transaction.
fn add_feed_len(connection: &Connection, conversation: ConversationId, delta: i64) -> rusqlite::Result<()> {
  if delta == 0 {
    return Ok(());
  }
  connection
    .prepare_cached(
      "INSERT INTO conversation_summary (conversation_id, feed_len) VALUES (?1, ?2)
       ON CONFLICT (conversation_id) DO UPDATE SET feed_len = feed_len + excluded.feed_len",
    )?
    .execute(params![conversation.snowflake().get(), delta])?;
  Ok(())
}

/// `conversation`'s kept feed length; 0 for one the store has no row of.
fn stored_feed_len(connection: &Connection, conversation: ConversationId) -> Result<usize, StoreError> {
  let maybe_len: Option<i64> = connection
    .prepare_cached("SELECT feed_len FROM conversation_summary WHERE conversation_id = ?1")
    .and_then(|mut statement| {
      statement
        .query_row(params![conversation.snowflake().get()], |row| row.get(0))
        .optional()
    })
    .map_err(database_error)?;
  Ok(usize::try_from(maybe_len.unwrap_or(0)).unwrap_or(0))
}

/// How many rows of the feed sort before `order`, counted from whichever end of the index is
/// nearer: both ends are probed for a few rows, then for four times as many, until one probe ends
/// short of its limit. The cost follows the distance to the nearer end, not the feed's length.
fn rank_from_nearer_end(
  connection: &Connection,
  conversation: ConversationId,
  order: &MessageOrder,
  total: usize,
) -> Result<usize, StoreError> {
  let mut limit = RANK_PROBE_ROWS;
  loop {
    let after = count_beside(connection, conversation, order, ">=", limit)?;
    if after < limit {
      return Ok(total.saturating_sub(after));
    }
    let before = count_beside(connection, conversation, order, "<", limit)?;
    if before < limit {
      return Ok(before);
    }
    limit = limit.saturating_mul(4);
  }
}

/// How many rows of the feed compare to `order` as `comparison` says, counting at most `limit`.
fn count_beside(
  connection: &Connection,
  conversation: ConversationId,
  order: &MessageOrder,
  comparison: &str,
  limit: usize,
) -> Result<usize, StoreError> {
  let count: i64 = connection
    .prepare_cached(&format!(
      "SELECT count(*) FROM (SELECT 1 FROM messages WHERE conversation_id = ?1 AND is_feed_row = 1
         AND (sort_group, sort_value, client_message_id) {comparison} (?2, ?3, ?4) LIMIT ?5)"
    ))
    .and_then(|mut statement| {
      statement.query_row(
        params![
          conversation.snowflake().get(),
          order.group,
          order.value,
          order.client_message_id.as_slice(),
          i64::try_from(limit).unwrap_or(i64::MAX)
        ],
        |row| row.get(0),
      )
    })
    .map_err(database_error)?;
  Ok(usize::try_from(count).unwrap_or(0))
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

  /// Storage plan PR 1: a database from before the kept feed lengths gets them, counted once from
  /// the feed's columns; opened again, the step doesn't run again (a length left as it was shows
  /// it), and writes after the upgrade move it.
  #[test]
  fn a_database_before_the_kept_feed_lengths_has_them_counted_once() {
    use crate::store::tests::{id, message};

    let directory = scratch_dir();
    let path = directory.join("store.db");
    let key = SymmetricKey::generate(&mut OsRng);
    let (conversation, other) = (id(7), id(8));
    let mut rows: Vec<StoredMessage> = (1..=5u8)
      .map(|at| message(conversation, at, Some(100 + i64::from(at)), None, i64::from(at)))
      .collect();
    rows[1].content = crate::store::MessageContent::Deleted;
    rows.push(message(other, 9, Some(200), None, 9));
    {
      // The layout and the writes of the version before: no lengths kept.
      let connection = Connection::open(&path).unwrap();
      keyed(&connection, &key);
      run_migrations(&connection, &MIGRATIONS[..7]).unwrap();
      for row in &rows {
        let (sort_group, sort_value) = row.sort_key();
        connection
          .execute(
            "INSERT INTO messages
               (conversation_id, client_message_id, sort_group, sort_value, is_hidden, in_channel, record, is_feed_row)
             VALUES (?1, ?2, ?3, ?4, 0, 0, ?5, ?6)",
            params![
              row.conversation_id.snowflake().get(),
              row.client_message_id.as_bytes().as_slice(),
              sort_group,
              sort_value,
              serde_json::to_vec(row).unwrap(),
              FeedColumns::of(row).is_feed_row,
            ],
          )
          .unwrap();
      }
    }
    let store = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
    assert_eq!(store.feed_len(conversation).unwrap(), 4);
    assert_eq!(store.feed_len(other).unwrap(), 1);
    assert_eq!(store.feed_rows(conversation, 3, 5).unwrap().len(), 1);
    // A length set by hand stays through a second open: the step ran once.
    store
      .lock()
      .connection
      .execute(
        "UPDATE conversation_summary SET feed_len = 40 WHERE conversation_id = ?1",
        params![other.snowflake().get()],
      )
      .unwrap();
    drop(store);
    let store = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
    assert_eq!(store.feed_len(other).unwrap(), 40);
    store
      .upsert_message(&message(conversation, 6, Some(106), None, 6))
      .unwrap();
    assert_eq!(store.feed_len(conversation).unwrap(), 5);
    drop(store);
    std::fs::remove_dir_all(&directory).unwrap();
  }

  /// A rank in a feed longer than a probe is counted from the nearer end, in any place: the probes
  /// grow until one ends short. Several ranks are walked between the first and the last.
  #[test]
  fn ranks_in_a_long_feed_are_counted_from_the_nearer_end() {
    use crate::store::tests::{id, message};

    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    let conversation = id(11);
    let total = RANK_PROBE_ROWS * 5 + 7;
    let rows: Vec<StoredMessage> = (0..total)
      .map(|at| {
        let mut row = message(conversation, 0, Some(1_000 + at as i64), None, at as i64);
        row.client_message_id = ClientMessageId::from_bytes((at as u128).to_be_bytes());
        row
      })
      .collect();
    store.begin_writes().unwrap();
    for row in &rows {
      store.upsert_message(row).unwrap();
    }
    store.end_writes().unwrap();
    assert_eq!(store.feed_len(conversation).unwrap(), total);
    let places = [
      0,
      1,
      RANK_PROBE_ROWS - 1,
      RANK_PROBE_ROWS,
      total / 2,
      total - RANK_PROBE_ROWS,
      total - 1,
    ];
    for at in places {
      assert_eq!(store.feed_ranks(conversation, &[rows[at].order()]).unwrap(), [at]);
      let window = store.feed_rows(conversation, at, 3).unwrap();
      assert_eq!(window, rows[at..(at + 3).min(total)].to_vec(), "rows at {at}");
    }
    let orders: Vec<MessageOrder> = places.iter().rev().map(|at| rows[*at].order()).collect();
    let expected: Vec<usize> = places.iter().rev().copied().collect();
    assert_eq!(store.feed_ranks(conversation, &orders).unwrap(), expected);
    let newest = store
      .feed_rows_beside(conversation, rows[total - 1].order(), FeedSide::Before, 50)
      .unwrap();
    assert_eq!(newest, rows[total - 51..total - 1].to_vec());
  }

  /// A group SQLite rolled back takes the lengths its writes moved along, and a failed write
  /// outside a group moves none.
  #[test]
  fn a_rolled_back_write_takes_its_feed_length_along() {
    use crate::store::tests::{id, message};

    let store =
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap();
    let conversation = id(12);
    store
      .upsert_message(&message(conversation, 1, Some(10), None, 1))
      .unwrap();
    store.begin_writes().unwrap();
    store
      .upsert_message(&message(conversation, 2, Some(11), None, 2))
      .unwrap();
    assert_eq!(store.feed_len(conversation).unwrap(), 2);
    store.lock().connection.execute_batch("ROLLBACK").unwrap();
    store.end_writes().unwrap_err();
    assert_eq!(store.feed_len(conversation).unwrap(), 1);
    // The mentions' table refuses the write after the length moved: the savepoint undoes both.
    store
      .lock()
      .connection
      .execute_batch(
        "CREATE TRIGGER refuse_mentions BEFORE INSERT ON message_mentions BEGIN SELECT RAISE(ABORT, 'refused'); END;",
      )
      .unwrap();
    let mut mentioning = message(conversation, 3, Some(12), None, 3);
    mentioning.content = crate::store::MessageContent::Text {
      body: "hi".into(),
      mentions: vec![id(1)],
      meta: Default::default(),
    };
    store.upsert_message(&mentioning).unwrap_err();
    assert_eq!(store.feed_len(conversation).unwrap(), 1);
    assert!(
      store
        .message(conversation, mentioning.client_message_id)
        .unwrap()
        .is_none()
    );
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

  mod row_flags {
    use std::sync::Arc;

    use super::*;
    use crate::store::tests::{id, message};
    use crate::store::{MessageContent, RulesRevision, decoded_rows};

    /// A text counts; it mentions the user when it holds the keyword.
    struct Keyword {
      word: &'static str,
      revision: i64,
    }

    /// docs/unread-model.md §5 step 3b: a database of release 1.0.50 (layout 7) gets the columns
    /// empty. It counts by decoding until its rows are decided, then from the index alone; the
    /// rows before the read position are never decided.
    #[test]
    fn a_database_of_1_0_50_counts_from_flags_once_decided() {
      let directory = scratch_dir();
      let path = directory.join("store.db");
      let key = SymmetricKey::generate(&mut OsRng);
      let conversation = id(7);
      let rows: Vec<StoredMessage> = (1..=6u8)
        .map(|at| message(conversation, at, Some(100 + i64::from(at)), None, i64::from(at)))
        .collect();
      {
        let connection = Connection::open(&path).unwrap();
        keyed(&connection, &key);
        run_migrations(&connection, &MIGRATIONS[..7]).unwrap();
        for row in &rows {
          let (sort_group, sort_value) = row.sort_key();
          connection
            .execute(
              "INSERT INTO messages
                 (conversation_id, client_message_id, sort_group, sort_value, is_hidden, in_channel, record,
                  is_feed_row)
               VALUES (?1, ?2, ?3, ?4, 0, 0, ?5, 1)",
              params![
                row.conversation_id.snowflake().get(),
                row.client_message_id.as_bytes().as_slice(),
                sort_group,
                sort_value,
                serde_json::to_vec(row).unwrap(),
              ],
            )
            .unwrap();
        }
      }
      let store = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
      let version: i64 = store
        .lock()
        .connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
      assert_eq!(version, SCHEMA_VERSION);
      assert_eq!(store.next_unclassified().unwrap(), None, "no rules yet");
      let rules = keyword("5", 1);
      store.set_row_classifier(rules.clone()).unwrap();
      let read = UnreadStart::After(id(102));
      let expected = UnreadTally { rows: 4, mentions: 1 };
      assert_eq!(
        store.unread_tally(conversation, read, rules.as_ref()).unwrap(),
        expected
      );

      assert_eq!(store.next_unclassified().unwrap(), Some(conversation));
      classify_all(&store, conversation, read);
      assert_eq!(store.next_unclassified().unwrap(), None);
      let before = decoded_rows();
      assert_eq!(
        store.unread_tally(conversation, read, rules.as_ref()).unwrap(),
        expected
      );
      assert_eq!(
        store.first_unread(conversation, read, rules.as_ref()).unwrap(),
        Some(rows[2].order())
      );
      assert_eq!(decoded_rows() - before, 0, "counted from the index");
      assert_eq!(
        store.flags_of(conversation, rows[0].client_message_id).1,
        0,
        "before the read"
      );
      assert_eq!(
        store.flags_of(conversation, rows[4].client_message_id),
        (
          RowFlags {
            counts: true,
            mentions_me: true
          },
          1
        )
      );
      drop(store);
      std::fs::remove_dir_all(&directory).unwrap();
    }

    /// §4.7: other rules stop the flags counting; the conversation is decoded until decided again.
    #[test]
    fn other_rules_decide_the_rows_again() {
      let store = store();
      let conversation = id(7);
      for at in 1..=4u8 {
        store
          .upsert_message(&message(conversation, at, Some(100 + i64::from(at)), None, 0))
          .unwrap();
      }
      let first = keyword("3", 1);
      store.set_row_classifier(first.clone()).unwrap();
      classify_all(&store, conversation, UnreadStart::Everything);
      let second = keyword("4", 2);
      store.set_row_classifier(second.clone()).unwrap();
      assert_eq!(store.next_unclassified().unwrap(), Some(conversation));
      let before = decoded_rows();
      let expected = UnreadTally { rows: 4, mentions: 1 };
      assert_eq!(
        store
          .unread_tally(conversation, UnreadStart::Everything, second.as_ref())
          .unwrap(),
        expected
      );
      assert_eq!(decoded_rows() - before, 4, "decoded while undecided");
      classify_all(&store, conversation, UnreadStart::Everything);
      let before = decoded_rows();
      assert_eq!(
        store
          .unread_tally(conversation, UnreadStart::Everything, second.as_ref())
          .unwrap(),
        expected
      );
      assert_eq!(decoded_rows() - before, 0);
      assert_eq!(
        store
          .flags_of(conversation, ClientMessageId::from_bytes([4; 16]))
          .1,
        2
      );
    }

    /// Rows written by the current rules are decided already: the job reads their keys only.
    #[test]
    fn rows_written_under_the_rules_need_no_decoding() {
      let store = store();
      let conversation = id(7);
      store.set_row_classifier(keyword("2", 1)).unwrap();
      for at in 1..=4u8 {
        store
          .upsert_message(&message(conversation, at, Some(100 + i64::from(at)), None, 0))
          .unwrap();
      }
      let before = decoded_rows();
      classify_all(&store, conversation, UnreadStart::Everything);
      assert_eq!(decoded_rows() - before, 0);
    }

    /// A write that nobody decided (another process without the rules) undoes the conversation's
    /// decision; so does dropping its history.
    #[test]
    fn an_undecided_write_or_a_wipe_forgets_the_decision() {
      let store = store();
      let conversation = id(7);
      store
        .upsert_message(&message(conversation, 1, Some(101), None, 0))
        .unwrap();
      store.set_row_classifier(keyword("1", 1)).unwrap();
      classify_all(&store, conversation, UnreadStart::Everything);
      assert_eq!(store.next_unclassified().unwrap(), None);

      let undecided = store_beside(&store);
      undecided
        .upsert_message(&message(conversation, 2, Some(102), None, 0))
        .unwrap();
      assert_eq!(store.next_unclassified().unwrap(), Some(conversation));
      classify_all(&store, conversation, UnreadStart::Everything);
      store.delete_messages(conversation).unwrap();
      store
        .upsert_message(&message(conversation, 3, Some(103), None, 0))
        .unwrap();
      assert_eq!(store.next_unclassified().unwrap(), Some(conversation));
    }

    /// A mark before where the flags are decided: the rows between are decoded, the rest counted
    /// from the index.
    #[test]
    fn a_mark_before_the_decided_rows_decodes_only_those_between() {
      let store = store();
      let conversation = id(7);
      for at in 1..=6u8 {
        store
          .upsert_message(&message(conversation, at, Some(100 + i64::from(at)), None, 0))
          .unwrap();
      }
      // Written before the rules came: undecided.
      let rules = keyword("2", 1);
      store.set_row_classifier(rules.clone()).unwrap();
      classify_all(&store, conversation, UnreadStart::After(id(104)));
      let mark = UnreadStart::From(id(102));
      let before = decoded_rows();
      assert_eq!(
        store.unread_tally(conversation, mark, rules.as_ref()).unwrap(),
        UnreadTally { rows: 5, mentions: 1 }
      );
      assert_eq!(decoded_rows() - before, 3, "rows 2, 3 and 4");
      assert_eq!(
        store.first_unread(conversation, mark, rules.as_ref()).unwrap(),
        Some(message(conversation, 2, Some(102), None, 0).order())
      );
    }

    /// A second writer (another process) writes a row behind the job's cursor by other rules:
    /// the conversation is not noted as decided until the job decided that row too.
    #[test]
    fn a_row_written_behind_the_cursor_by_other_rules_is_decided_again() {
      let store = store();
      let conversation = id(7);
      for at in 1..=6u8 {
        store
          .upsert_message(&message(conversation, at, Some(100 + i64::from(at)), None, 0))
          .unwrap();
      }
      store.set_row_classifier(keyword("2", 1)).unwrap();
      let ClassifySlice::Continue(after) = store
        .classify_rows(conversation, UnreadStart::Everything, None, 2)
        .unwrap()
      else {
        panic!("rows wait");
      };
      store_beside(&store)
        .upsert_message(&message(conversation, 1, Some(101), None, 0))
        .unwrap();
      let mut maybe_resume = Some(after);
      while let ClassifySlice::Continue(after) = store
        .classify_rows(conversation, UnreadStart::Everything, maybe_resume, 2)
        .unwrap()
      {
        maybe_resume = Some(after);
      }
      assert_eq!(store.next_unclassified().unwrap(), Some(conversation));
      classify_all(&store, conversation, UnreadStart::Everything);
      assert_eq!(store.next_unclassified().unwrap(), None);
      assert_eq!(
        store
          .flags_of(conversation, ClientMessageId::from_bytes([1; 16]))
          .1,
        1
      );
    }

    /// A record that doesn't decode counts nowhere, before the job reached it and after.
    #[test]
    fn an_undecodable_row_counts_the_same_before_and_after_the_job() {
      let store = store();
      let conversation = id(7);
      for at in 1..=3u8 {
        store
          .upsert_message(&message(conversation, at, Some(100 + i64::from(at)), None, 0))
          .unwrap();
      }
      store
        .lock()
        .connection
        .execute(
          "UPDATE messages SET record = x'00ff' WHERE client_message_id = ?1",
          params![[2u8; 16].as_slice()],
        )
        .unwrap();
      let rules = keyword("3", 1);
      store.set_row_classifier(rules.clone()).unwrap();
      let expected = UnreadTally { rows: 2, mentions: 1 };
      assert_eq!(
        store
          .unread_tally(conversation, UnreadStart::Everything, rules.as_ref())
          .unwrap(),
        expected
      );
      classify_all(&store, conversation, UnreadStart::Everything);
      assert_eq!(store.next_unclassified().unwrap(), None);
      assert_eq!(
        store
          .unread_tally(conversation, UnreadStart::Everything, rules.as_ref())
          .unwrap(),
        expected
      );
    }

    #[test]
    fn a_range_count_reads_only_the_counting_rows_index() {
      let store = store();
      let plan: Vec<String> = store
        .lock()
        .connection
        .prepare(
          "EXPLAIN QUERY PLAN SELECT count(*), coalesce(sum(mentions_me), 0) FROM messages
           WHERE conversation_id = 1 AND counts = 1 AND sort_group = 0 AND sort_value >= 5",
        )
        .unwrap()
        .query_map([], |row| row.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
      assert!(
        plan
          .iter()
          .any(|step| step.contains("COVERING INDEX messages_counting")),
        "{plan:?}"
      );
    }

    impl RowClassifier for Keyword {
      fn revision(&self) -> RulesRevision {
        RulesRevision::from_hash(u64::try_from(self.revision).unwrap() << 1)
      }

      fn flags(&self, message: &StoredMessage) -> RowFlags {
        match &message.content {
          MessageContent::Text { body, .. } => RowFlags {
            counts: true,
            mentions_me: body.contains(self.word),
          },
          _ => RowFlags::default(),
        }
      }
    }

    fn keyword(word: &'static str, revision: i64) -> Arc<Keyword> {
      Arc::new(Keyword { word, revision })
    }

    fn classify_all(store: &SqlCipherStore, conversation: ConversationId, start: UnreadStart) {
      let mut maybe_resume = None;
      while let ClassifySlice::Continue(after) =
        store.classify_rows(conversation, start, maybe_resume, 2).unwrap()
      {
        maybe_resume = Some(after);
      }
    }

    fn store() -> SqlCipherStore {
      SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap()
    }

    /// The same database without the rules: another process. In memory, one connection is
    /// all there is, so the rules are taken off for a write and given back.
    fn store_beside(store: &SqlCipherStore) -> Beside<'_> {
      Beside(store)
    }

    struct Beside<'a>(&'a SqlCipherStore);

    impl Beside<'_> {
      fn upsert_message(&self, message: &StoredMessage) -> Result<(), StoreError> {
        let maybe_rules = self.0.maybe_classifier.write().unwrap().take();
        let result = self.0.upsert_message(message);
        *self.0.maybe_classifier.write().unwrap() = maybe_rules;
        result
      }
    }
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
