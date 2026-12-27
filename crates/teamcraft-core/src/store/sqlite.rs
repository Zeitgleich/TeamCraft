//! Native [`LocalStore`] on SQLCipher (e2ee.md §9). The whole file is encrypted with a raw 256-bit
//! key from a [`DatabaseKeySource`]; nothing readable touches the disk.
//!
//! What the phones' sealed store does beside the app (storage plan S2, docs/unread-model.md §9), it
//! does too: read connections beside the writer ([`SqlCipherStore::open_reader`], issue #1476),
//! the notification extension's open ([`SqlCipherStore::open_without_building`], #1198), a number
//! on every commit, so a checkpoint of the log tells apart from another process's commit, and the
//! purge of the write-ahead log on a thread of its own (`log_purger`, #1684). A group of writes
//! belongs to the thread that began it: another thread's write waits for its end instead of
//! joining it. Reads never wait: on the writer they see the latest commit (and an open group's
//! writes), on a reader a group of reads holds one snapshot.
//!
//! The layout has a version (`PRAGMA user_version`, [`MIGRATIONS`]); opening upgrades an older
//! database step by step and refuses a newer one instead of misreading it (issue #160).

#[cfg(target_arch = "wasm32")]
use std::ffi::c_int;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::{self, ThreadId as OsThreadId};
use std::time::Duration;

#[cfg(target_arch = "wasm32")]
use futures_channel::mpsc::UnboundedReceiver;
use rand_core::{OsRng, RngCore};
#[cfg(target_arch = "wasm32")]
use rusqlite::hooks::Wal;
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, params_from_iter};
use teamcraft_crypto::local_store::sqlcipher_file_salt;
use teamcraft_proto::{ClientMessageId, ConversationId, Id, MessageId, ThreadId, UserId};
#[cfg(all(feature = "web-sqlite", target_arch = "wasm32"))]
use teamcraft_web_sqlite::rusqlite;
use zeroize::Zeroizing;

use self::summary::{Before, RowChange, SUMMARY_V11};
use super::closing_connection::ClosingConnection;
#[cfg(target_arch = "wasm32")]
use super::inline_purge::{IDLE_PAUSE, InlinePurge, MAX_LOG_PAGES};
use super::lane::LaneConnection;
#[cfg(not(target_arch = "wasm32"))]
use super::log_purger::LogVolume;
use super::log_purger::{LogPurge, LogPurgeLimits, LogPurger, Ticket};
use super::sql_group::{
  LastTally, Migration, MigrationKind, WriteGroup, check_layout_left_to_app, run_migrations,
  sqlite_error as database_error,
};
use super::sqlite_log::LOG_PRAGMAS;
#[cfg(target_arch = "wasm32")]
use super::sqlite_log::{checkpoint_truncate_now, note_log_pages, take_log_pages};
use super::sqlite_wipe::wipe_free_pages;
use super::{
  Attached, AttachedRange, ClassifySlice, CommitStamp, DatabaseKeySource, FeedChange, FeedSide, FeedVersion,
  FileHeader, LocalStore, MessageEdge, MessageFilter, MessageOrder, MessageSlot, ReadThrough, RowClassifier,
  RowFlags, RulesRevision, StoreError, StoredMessage, Table, UnreadStart, UnreadSummary, UnreadTally,
  UserLink, WriteTally,
};
use crate::imported::{ImportAdditions, ImportRole};
use crate::read_position::ReadState;
use crate::timing::Mark;

#[path = "sqlite_summary.rs"]
mod summary;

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
  // Whether the import account's additions hide a row, kept on write (docs/unread-model.md §5
  // step 4), decided later for the account the core names.
  Migration {
    version: 10,
    kind: MigrationKind::Layout(migrate_to_v10),
  },
  // Each conversation's unread summary (docs/unread-model.md §5 step 5), kept on write; decided
  // later by the core's job, which knows the rules.
  Migration {
    version: 11,
    kind: MigrationKind::Layout(migrate_to_v11),
  },
];
/// Bytes at the start of a [`FileHeader::Plaintext`] database left unencrypted: SQLite's header up
/// to the fields iOS reads to know a SQLite file (SQLCipher's recommended value; e2ee.md §9.2).
pub const PLAINTEXT_HEADER_BYTES: usize = 32;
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
/// Prepared statements a connection keeps: more than the store's distinct ones, so a write's
/// statements aren't parsed again because reads pushed them out (rusqlite keeps 16).
const STATEMENT_CACHE: usize = 64;
/// How long a statement waits for another process's lock: a group of writes of the iOS
/// notification extension, or of the app beside it. The log purge's truncation in this process is
/// waited for in the store, as long as its syncs take (`LogPurge::write_turn`, issue #2651).
const BUSY_TIMEOUT: Duration = Duration::from_secs(1);
/// The number of the last commit and the connection that made it ([`CommitStamp`], issue #1476).
/// Outside the numbered layout, as in the sealed store: versions before ignore it, and a store
/// without it (the iOS notification extension opened it first) numbers no commits until the app
/// opens it.
const COMMIT_STAMP_TABLE: &str = "
  CREATE TABLE IF NOT EXISTS commit_stamp (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    sequence INTEGER NOT NULL,
    writer INTEGER NOT NULL
  );
  INSERT OR IGNORE INTO commit_stamp (id, sequence, writer) VALUES (0, 0, 0);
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
/// Whether the import account's additions hide a row (`crate::imported::ImportRole`, issue #2518),
/// kept on write so the feed's columns are the feed as the lists show it and nothing reads a
/// conversation's events to lay it out. `hidden_by_import` marks a row of the feed
/// ([`StoredMessage::is_feed_row`]) the additions hide: its `is_feed_row` is 0, so the feed's
/// index, its length and its ranks leave it out. `import_person` is the person a row of the import
/// account adds (`is_import_addition`), or the person a row lets in or says joined: hidden after
/// the first row that adds them, in display order (#2497). A row is never both (an addition is a
/// quiet line), so one column and one partial index serve both: a write re-decides one person's
/// rows through it, not the conversation. Hidden rows are events, found through `messages_events`.
/// `import_account` names the account the rows were decided for (no row: not told yet, nothing
/// hidden); `import_undecided` lists the conversations whose events wait for the core's job to
/// decide them for it ([`LocalStore::decide_import_rows`]).
const IMPORT_FLAGS_V10: &str = "
  ALTER TABLE messages ADD COLUMN hidden_by_import INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE messages ADD COLUMN import_person INTEGER;
  ALTER TABLE messages ADD COLUMN is_import_addition INTEGER NOT NULL DEFAULT 0;
  CREATE INDEX messages_import_people
    ON messages (conversation_id, import_person, is_import_addition, sort_group, sort_value, client_message_id)
    WHERE import_person IS NOT NULL;
  CREATE TABLE import_account (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    importer INTEGER
  );
  CREATE TABLE import_undecided (conversation_id INTEGER PRIMARY KEY);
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
#[cfg(not(target_arch = "wasm32"))]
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

/// The encrypted store: a writing connection, or one opened beside it that only reads
/// ([`Self::open_reader`], issue #1476).
pub struct SqlCipherStore {
  inner: Mutex<Inner>,
  /// Raised when a group of writes or reads ends, for the threads that wait for it.
  group_ended: Condvar,
  /// A connection that only reads ([`Self::open_reader`]): every write is [`StoreError::ReadOnly`].
  is_reader: bool,
  /// The purge of the write-ahead log this connection reports its transactions to; `None` for a
  /// database in memory, which has no log.
  maybe_purge: Option<Arc<LogPurge>>,
  /// The writing connection's purge thread (issue #1684); `None` for a connection that only reads.
  maybe_purger: Option<LogPurger>,
  /// What decides the row flags of every message written ([`LocalStore::set_row_classifier`]);
  /// apart from the connection, so a write decides them before it waits for the connection.
  maybe_classifier: RwLock<Option<Arc<dyn RowClassifier>>>,
  /// The last look's [`WriteTally`], for the read threads ([`LocalStore::recent_write_tally`]).
  last_tally: LastTally,
  /// [`WriteTally::foreign`] when [`LocalStore::purge_freed_if_pending`] last looked: another
  /// connection's commits since (the iOS notification extension's) may have freed a secret this
  /// process never marked (issue #2609).
  foreign_at_purge: AtomicU64,
}

/// What one connection keeps in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqlCipherLimits {
  /// SQLite's page cache: decrypted pages kept for the next read.
  pub max_page_cache_bytes: usize,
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

/// A row's place in the display order as SQL compares it: group, value, client message ID.
type RowKey = (i64, i64, Vec<u8>);

/// What a write replaces ([`note_feed_change`]).
struct EarlierRow {
  /// It is a row of the feed's index (shown).
  was_feed_row: bool,
  /// The person it adds as the import account ([`IMPORT_FLAGS_V10`]).
  maybe_adds: Option<i64>,
  /// The message, as the unread summary follows it.
  before: Before,
}

/// For which import account the store decided its rows ([`IMPORT_FLAGS_V10`]), and whether a
/// conversation's are decided for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportState {
  /// The core hasn't named the account yet: nothing is hidden.
  Untold,
  Told {
    maybe_importer: Option<UserId>,
    /// The conversation's rows are decided for it: a write keeps them so.
    is_decided: bool,
  },
}

/// The import flags of a row ([`IMPORT_FLAGS_V10`]) as a write sets them: its own part of the rule.
/// The rows that let somebody in are decided after the write, by where that person's first
/// addition is ([`redecide_subject_rows`]).
struct ImportColumns {
  is_hidden: bool,
  maybe_adds: Option<i64>,
  maybe_subject: Option<i64>,
}

/// The connection and the group of writes or reads open on it: one lock, so a write and the group
/// it joins never disagree.
struct Inner {
  /// Closes in its turn among the store's connections (issue #2542).
  connection: ClosingConnection,
  group: WriteGroup,
  /// The thread whose group of writes is open: other threads' writes and groups wait for it to end,
  /// so they never join it. Reads never wait.
  maybe_owner: Option<OsThreadId>,
  /// Threads waiting for the owner's group to end ([`LocalStore::is_awaited`]).
  awaiting: u32,
  /// A reader: depth of the open group of reads ([`LocalStore::begin_reads`]).
  read_depth: u32,
  /// A reader: a read transaction is open for the group of reads, its snapshot.
  is_reading: bool,
  /// The transaction open on the connection, as [`SqlCipherStore::maybe_purge`] counts it.
  maybe_ticket: Option<Ticket>,
  /// The last commit this connection knows of: seen at the last look at the tally, or its own.
  maybe_known_stamp: Option<CommitStamp>,
  /// The writer: the number of its last commit, or of the last one it found when its group began.
  /// A reader: the commit its snapshot holds ([`LocalStore::snapshot_commit`]).
  commit: u64,
  /// The writer tells its readers its commits ([`SqlCipherStore::publish_commits`]).
  is_publishing: bool,
  /// This connection's mark on the commits it numbers ([`CommitStamp::writer`]).
  writer: u64,
  /// The browser's purge of the write-ahead log, on this connection ([`InlinePurge`]).
  #[cfg(target_arch = "wasm32")]
  purge: InlinePurge,
  /// The browser: wakes the task that runs purges in idle moments; `None` without one
  /// ([`SqlCipherStore::purge_when_idle`]).
  #[cfg(target_arch = "wasm32")]
  maybe_idle_wake: Option<IdleWake>,
  /// The browser: what the writes came to ([`SqlCipherStore::write_health`]).
  #[cfg(target_arch = "wasm32")]
  health: WriteHealth,
}

/// What this connection's writes came to, for the browser's "unsaved changes" signal (e2ee.md §9.4):
/// its commits so far, and whether the last outermost group (or write) was lost since. A lost
/// group is rolled back whole; nothing retries it, the sync fetches again what it held.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteHealth {
  pub commits: u32,
  pub has_lost: bool,
}

/// The way to the task that runs purges in idle moments (`browser::idle_purge`).
#[cfg(target_arch = "wasm32")]
struct IdleWake {
  sender: futures_channel::mpsc::UnboundedSender<()>,
  /// When the task looks again by itself; `None` while nothing was due.
  maybe_looks_at: Option<web_time::Instant>,
}

/// How a connection takes part in the purge of the write-ahead log.
enum Purging<'a> {
  /// A database in memory: no log.
  None,
  /// The writing connection: runs the purge for the database at the path.
  Runs(&'a Path),
  /// A connection that only reads: reports its transactions to the writer's purge.
  Reports(&'a Path),
}

/// What every connection runs before its key. Natively nothing: SQLCipher has one cipher. In the
/// browser, SQLite3 Multiple Ciphers has several: ChaCha20-Poly1305 (its default, named so a change
/// of the default never changes the file format), fast in wasm without AES instructions,
/// authenticated per page; the raw key syntax below skips its passphrase derivation as SQLCipher's
/// does. And the exclusive lock first: the key's check is the first read, and a write-ahead log left
/// from before can only be opened without shared memory (which the browser's VFSs lack) once the
/// connection holds the file exclusively (`sqlite_log::LOG_PRAGMAS`).
#[cfg(not(target_arch = "wasm32"))]
const BEFORE_KEY_PRAGMAS: &str = "";
#[cfg(target_arch = "wasm32")]
const BEFORE_KEY_PRAGMAS: &str = "PRAGMA locking_mode = EXCLUSIVE; PRAGMA cipher = 'chacha20'; ";

/// The `PRAGMA key` of the database key, which every connection to the file runs first, with the
/// plaintext header where the key source asks for it.
#[derive(Clone)]
struct Unlock {
  pragma: Zeroizing<String>,
}

impl SqlCipherStore {
  /// Opens (or creates) the database at `path`, keyed by `key_source`.
  pub fn open(path: &Path, key_source: &impl DatabaseKeySource) -> Result<Self, StoreError> {
    Self::open_with_limits(path, key_source, SqlCipherLimits::default())
  }

  /// [`Self::open`] with the page cache bounded by `limits`.
  pub fn open_with_limits(
    path: &Path,
    key_source: &impl DatabaseKeySource,
    limits: SqlCipherLimits,
  ) -> Result<Self, StoreError> {
    let _step = crate::timing::step("sqlite_initialize");
    let unlock = Unlock::new(key_source)?;
    let connection = Connection::open(path).map_err(database_error)?;
    Self::set_up(&connection, &unlock, limits, LOG_PRAGMAS)?;
    Self::lay_out(&connection)?;
    Self::on(connection, Purging::Runs(path), &unlock, false)
  }

  /// [`Self::open_with_limits`] for a process that must stay small and runs next to the app (the
  /// iOS notification extension, #1198): it runs no step of the layout and no upkeep (`VACUUM`
  /// takes memory and time it doesn't have, and would keep the app out of the store), writes
  /// nothing when it opens and creates no database.
  ///
  /// A store that needs such a step is [`StoreError::LayoutBehind`], found on a read-only connection
  /// so that even its closing changes nothing; the app migrates it when it opens.
  pub fn open_without_building(
    path: &Path,
    key_source: &impl DatabaseKeySource,
    limits: SqlCipherLimits,
  ) -> Result<Self, StoreError> {
    let unlock = Unlock::new(key_source)?;
    Self::check_layout_is_left_to_app(path, &unlock)?;
    let connection = Connection::open_with_flags(
      path,
      OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(database_error)?;
    Self::set_up(&connection, &unlock, limits, LOG_PRAGMAS)?;
    Self::on(connection, Purging::Runs(path), &unlock, false)
  }

  /// A second connection to the store at `path`, which only reads: the app's read threads read
  /// beside the engine's groups of writes instead of waiting for them (issue #1476). Opened after
  /// the writing connection: it runs no step of the layout, and refuses a store that needs one.
  /// Each read sees what was committed when it ran; a group of reads sees one snapshot, which
  /// [`LaneConnection::renew_reads`] moves up.
  pub fn open_reader(
    path: &Path,
    key_source: &impl DatabaseKeySource,
    limits: SqlCipherLimits,
  ) -> Result<Self, StoreError> {
    let unlock = Unlock::new(key_source)?;
    // URI: like `open`, so a test can open both connections on a VFS of its own; an app's path is
    // never a `file:` URI.
    let connection = Connection::open_with_flags(
      path,
      OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(database_error)?;
    Self::set_up(&connection, &unlock, limits, LOG_PRAGMAS)?;
    check_layout_left_to_app(&connection, MIGRATIONS)?;
    connection
      .execute_batch("PRAGMA query_only = ON;")
      .map_err(database_error)?;
    Self::on(connection, Purging::Reports(path), &unlock, true)
  }

  /// Opens (or creates) the store on `connection`, which the platform opened on a VFS of its own:
  /// the browser's OPFS pool or IndexedDB mirror (`browser::sql_store`, store plan S6). The writing
  /// connection, with the VFS's `journal` settings and no log purge.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn open_on(
    connection: Connection,
    key_source: &impl DatabaseKeySource,
    limits: SqlCipherLimits,
    journal: &str,
  ) -> Result<Self, StoreError> {
    let _step = crate::timing::step("sqlite_initialize");
    let unlock = Unlock::new(key_source)?;
    Self::set_up(&connection, &unlock, limits, journal)?;
    Self::lay_out(&connection)?;
    Self::on(connection, Purging::None, &unlock, false)
  }

  /// An encrypted database that lives only in memory, for tests. In the browser it is not keyed:
  /// SQLite3 Multiple Ciphers refuses a key for a database in memory, whose pages never reach a
  /// disk there (only the wasm memory, which holds the decrypted rows anyway).
  pub fn open_in_memory(key_source: &impl DatabaseKeySource) -> Result<Self, StoreError> {
    #[cfg(not(target_arch = "wasm32"))]
    let unlock = Unlock::new(key_source)?;
    #[cfg(target_arch = "wasm32")]
    let unlock = {
      let _ = key_source;
      Unlock::unkeyed()
    };
    let connection = Connection::open_in_memory().map_err(database_error)?;
    Self::set_up(&connection, &unlock, SqlCipherLimits::default(), LOG_PRAGMAS)?;
    Self::lay_out(&connection)?;
    Self::on(connection, Purging::None, &unlock, false)
  }

  /// Tells the readers beside this writing connection which commit it made last
  /// ([`LocalStore::last_commit`]), so what the app derives from a read is checked against the
  /// commit the reader's snapshot holds (issue #1476). The app's writing connection; a process
  /// without readers needn't.
  ///
  /// Unlike the sealed store's, there is no journal of what each commit changed: a reader keeps no
  /// records of its own, it reads the database.
  pub fn publish_commits(&self) {
    let mut inner = self.lock();
    if let Some(stamp) = stamp_of(&inner.connection) {
      inner.commit = stamp.sequence;
    }
    inner.is_publishing = !self.is_reader;
  }

  /// Changes when the write-ahead log is purged (docs/e2ee.md §4.3.1); on the writing connection.
  pub fn set_log_purge_limits(&self, limits: LogPurgeLimits) {
    if let Some(purge) = &self.maybe_purge {
      purge.set_limits(limits);
    }
  }

  /// The crypto library SQLCipher was built on (`PRAGMA cipher_provider`): `commoncrypto` on Apple
  /// platforms, `openssl` elsewhere. The iOS app checks it once at the open (e2ee.md §9.2).
  pub fn cipher_provider(&self) -> Result<String, StoreError> {
    self
      .lock()
      .connection
      .query_row("PRAGMA cipher_provider", [], |row| row.get(0))
      .map_err(database_error)
  }

  /// Runs `statements` as a write of this connection: inside the open group of writes, if there is
  /// one. For the move from the sealed store (`super::sealed_move`), whose bookkeeping must commit
  /// with the records it copied.
  #[cfg(any(
    all(feature = "sealed-sqlite", not(target_arch = "wasm32")),
    all(feature = "web-sqlite", target_arch = "wasm32")
  ))]
  pub(crate) fn write_sql(
    &self,
    statements: impl FnOnce(&Connection) -> rusqlite::Result<usize>,
  ) -> Result<(), StoreError> {
    self.write(statements)
  }

  /// Runs `query` on this connection, as a read.
  #[cfg(any(
    all(feature = "sealed-sqlite", not(target_arch = "wasm32")),
    all(feature = "web-sqlite", target_arch = "wasm32")
  ))]
  pub(crate) fn read_sql<T>(
    &self,
    query: impl FnOnce(&Connection) -> rusqlite::Result<T>,
  ) -> Result<T, StoreError> {
    query(&self.lock().connection).map_err(database_error)
  }

  fn check_layout_is_left_to_app(path: &Path, unlock: &Unlock) -> Result<(), StoreError> {
    let connection = Connection::open_with_flags(
      path,
      OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(database_error)?;
    unlock.apply(&connection)?;
    connection.busy_timeout(BUSY_TIMEOUT).map_err(database_error)?;
    check_layout_left_to_app(&connection, MIGRATIONS)
  }

  /// Keys the connection, then the settings every connection of the store shares.
  fn set_up(
    connection: &Connection,
    unlock: &Unlock,
    limits: SqlCipherLimits,
    journal: &str,
  ) -> Result<(), StoreError> {
    unlock.apply(connection)?;
    // Freed pages are zeroed (before encryption), so an old copy of a rewritten or deleted record
    // doesn't stay readable to whoever later gets the key (issue #391). The write-ahead log holds
    // old pages (encrypted with the database key) until it is purged.
    let cache_kib = (limits.max_page_cache_bytes / 1024).max(1);
    connection
      .execute_batch(&format!(
        "{journal} PRAGMA secure_delete = ON; PRAGMA cache_size = -{cache_kib};"
      ))
      .map_err(database_error)?;
    connection.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
    connection.busy_timeout(BUSY_TIMEOUT).map_err(database_error)
  }

  /// The writing connection brings the layout up to date and numbers its commits from here.
  fn lay_out(connection: &Connection) -> Result<(), StoreError> {
    run_migrations(connection, MIGRATIONS)?;
    connection
      .execute_batch(COMMIT_STAMP_TABLE)
      .map_err(database_error)
  }

  fn on(
    connection: Connection,
    purging: Purging<'_>,
    unlock: &Unlock,
    is_reader: bool,
  ) -> Result<Self, StoreError> {
    let connection = ClosingConnection::new(connection);
    // Read before the data version: a commit in between then counts once more, never not at all.
    let maybe_known_stamp = stamp_of(&connection);
    let mut group = WriteGroup::default();
    group.watch_other_connections(&connection)?;
    // The browser has no threads for the purge, and its journal keeps no log (`sqlite_log`).
    let purging = if cfg!(target_arch = "wasm32") {
      Purging::None
    } else {
      purging
    };
    let (maybe_purge, maybe_purger) = match purging {
      Purging::None => (None, None),
      Purging::Runs(path) => {
        LogPurger::take_over_checkpoints(&connection)?;
        let unlock = unlock.clone();
        let purger = LogPurger::start(path, move |connection| unlock.apply(connection))?;
        group.take_turns_with(Arc::clone(purger.purge()));
        (Some(Arc::clone(purger.purge())), Some(purger))
      },
      Purging::Reports(path) => {
        let maybe_purge = LogPurge::of_database(path);
        if maybe_purge.is_none() {
          // Its reads then keep the log without the purge knowing; the purge still retries.
          tracing::warn!("a reading connection opened without the writer's log purge");
        }
        (maybe_purge, None)
      },
    };
    Ok(Self {
      inner: Mutex::new(Inner {
        connection,
        group,
        maybe_owner: None,
        awaiting: 0,
        read_depth: 0,
        is_reading: false,
        maybe_ticket: None,
        commit: maybe_known_stamp.map_or(0, |stamp| stamp.sequence),
        maybe_known_stamp,
        is_publishing: false,
        writer: OsRng.next_u64(),
        #[cfg(target_arch = "wasm32")]
        purge: InlinePurge::default(),
        #[cfg(target_arch = "wasm32")]
        maybe_idle_wake: None,
        #[cfg(target_arch = "wasm32")]
        health: WriteHealth::default(),
      }),
      group_ended: Condvar::new(),
      is_reader,
      maybe_purge,
      maybe_purger,
      maybe_classifier: RwLock::new(None),
      last_tally: LastTally::default(),
      foreign_at_purge: AtomicU64::new(0),
    })
  }

  /// What this writing connection appended to the write-ahead log since it opened, and the size of
  /// a page: a received message's cost on the disk (issue #2610, docs/performance.md). `None` for a
  /// connection without a log purge (one that only reads, in memory, the browser's).
  #[cfg(not(target_arch = "wasm32"))]
  pub fn log_volume(&self) -> Option<(LogVolume, u64)> {
    let purger = self.maybe_purger.as_ref()?;
    // SQLCipher answers with its own pragma's value, as text.
    let page_bytes: String = self
      .lock()
      .connection
      .query_row("PRAGMA cipher_page_size", [], |row| row.get(0))
      .ok()?;
    Some((purger.log_volume(), page_bytes.parse().ok()?))
  }

  fn classifier(&self) -> Option<Arc<dyn RowClassifier>> {
    // A poisoned lock only means another thread panicked while it swapped the pointer.
    self
      .maybe_classifier
      .read()
      .unwrap_or_else(PoisonError::into_inner)
      .clone()
  }

  /// The connection for a read: never waits for another thread's group, whose writes it sees.
  fn lock(&self) -> MutexGuard<'_, Inner> {
    // A poisoned lock only means another thread panicked; SQLite keeps the connection consistent.
    self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  /// The connection for a write: waits while another thread's group of writes is open, which the
  /// write would otherwise join (and be undone with).
  fn lock_to_write(&self) -> MutexGuard<'_, Inner> {
    let mut inner = self.lock();
    let me = thread::current().id();
    if !inner.maybe_owner.is_some_and(|owner| owner != me) {
      return inner;
    }
    inner.awaiting += 1;
    let maybe_waiting = Mark::lock_wait();
    let mut inner = self
      .group_ended
      .wait_while(inner, |inner| inner.maybe_owner.is_some_and(|owner| owner != me))
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(waiting) = maybe_waiting {
      waiting.note();
    }
    inner.awaiting -= 1;
    // A group that waits for the awaiting to have their turn may begin.
    self.group_ended.notify_all();
    inner
  }

  /// [`Self::lock_to_write`] for a thread that begins a group: the threads that waited for the last
  /// group go first, so a writer that ends its group to let them in doesn't take it back at once.
  fn lock_to_begin(&self) -> MutexGuard<'_, Inner> {
    let inner = self.lock_to_write();
    let me = thread::current().id();
    let must_wait = |inner: &mut Inner| match inner.maybe_owner {
      Some(owner) => owner != me,
      None => inner.awaiting > 0,
    };
    let mut inner = inner;
    if !must_wait(&mut inner) {
      return inner;
    }
    let maybe_waiting = Mark::turn_wait();
    // Checked again on every wake: another thread may have begun a group meanwhile.
    let inner = self
      .group_ended
      .wait_while(inner, must_wait)
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(waiting) = maybe_waiting {
      waiting.note();
    }
    inner
  }

  /// A write of the open transaction freed a secret (issue #2609): the purge's mark, which
  /// [`LocalStore::purge_freed_if_pending`] reads. Called inside the write, while its group holds
  /// its turn with the truncation, so no truncation runs between the mark and the commit.
  fn note_freed(&self) {
    if let Some(purge) = &self.maybe_purge {
      purge.note_freed();
    }
  }

  /// Waits while an overdue purge of the log holds writes back (`log_purger`).
  fn before_writes(&self) {
    if let Some(purge) = &self.maybe_purge {
      purge.wait_before_writes();
    }
  }

  /// Runs a write. Inside a group of writes a failure undoes the whole group when it ends; outside
  /// one it is a transaction of its own, so the statements of one write land together or not at
  /// all, and its commit is numbered like a group's.
  fn write(&self, statements: impl FnOnce(&Connection) -> rusqlite::Result<usize>) -> Result<(), StoreError> {
    if self.is_reader {
      return Err(StoreError::ReadOnly);
    }
    self.before_writes();
    let mut guard = self.lock_to_write();
    let inner = &mut *guard;
    if inner.group.is_open() {
      inner.group.check_open(&inner.connection)?;
      return statements(&inner.connection).map(|_| ()).map_err(|error| {
        inner.group.note_failure();
        database_error(error)
      });
    }
    self.write_alone(inner, statements)
  }

  /// A write outside a group: its own transaction, numbered.
  fn write_alone(
    &self,
    inner: &mut Inner,
    statements: impl FnOnce(&Connection) -> rusqlite::Result<usize>,
  ) -> Result<(), StoreError> {
    if let Err(error) = inner.group.begin(&inner.connection) {
      inner.group.note_failure();
      return Err(error);
    }
    Self::follow_others(inner);
    let result = statements(&inner.connection);
    let maybe_staged = match &result {
      Ok(_) => self.stage_commit(inner),
      Err(_) => {
        inner.group.note_failure();
        None
      },
    };
    let ended = inner.group.end(&inner.connection);
    #[cfg(target_arch = "wasm32")]
    if result.is_err() || ended.is_err() {
      inner.health.has_lost = true;
    }
    match (result, ended) {
      (Err(error), _) => Err(database_error(error)),
      (Ok(_), Err(error)) => Err(error),
      (Ok(_), Ok(())) => {
        self.after_commit(inner, maybe_staged);
        Ok(())
      },
    }
  }

  /// Begins a group of writes, or a nested one, with the connection locked by a thread whose turn it
  /// is.
  fn begin_writes_locked(&self, mut guard: MutexGuard<'_, Inner>) -> Result<(), StoreError> {
    let inner = &mut *guard;
    let is_outermost = !inner.group.is_open();
    inner.group.begin(&inner.connection)?;
    if is_outermost {
      inner.maybe_owner = Some(thread::current().id());
      // Looked at once the group holds the write lock: nobody else commits from here on.
      Self::follow_others(inner);
      if let Some(stamp) = stamp_of(&inner.connection) {
        inner.commit = stamp.sequence;
      }
    }
    self.note_transaction(inner);
    Ok(())
  }

  /// Counts another process's commit (the notification extension's) before this connection's own
  /// commit moves the stamp it knows: once the group holds the write lock, nobody else commits, and
  /// what moved the data version so far is in the tally ([`LocalStore::write_tally`]).
  fn follow_others(inner: &mut Inner) {
    let Inner {
      connection,
      group,
      maybe_known_stamp,
      ..
    } = inner;
    tally_foreign(connection, group, maybe_known_stamp);
  }

  /// Numbers the commit of the group that ends, if it will commit (issue #1476). Every commit is
  /// numbered, also of a process with no readers (the notification extension): the app must tell
  /// its commits from the log purge's checkpoints ([`LocalStore::write_tally`]). A failure other
  /// than a missing table (a full disk, an I/O error) fails the group.
  fn stage_commit(&self, inner: &mut Inner) -> Option<CommitStamp> {
    if !inner.group.will_commit(&inner.connection) {
      return None;
    }
    let writer = i64::from_ne_bytes(inner.writer.to_ne_bytes());
    let numbered = inner
      .connection
      .prepare_cached(
        "UPDATE commit_stamp SET sequence = sequence + 1, writer = ?1 WHERE id = 0 RETURNING sequence",
      )
      .and_then(|mut statement| statement.query_row(params![writer], |row| row.get::<_, i64>(0)));
    let sequence = match numbered {
      Ok(sequence) => sequence,
      // A store without the table (the extension opened it before the app made it) numbers
      // nothing: the app then counts every change of the data version as another's commit.
      Err(error) if is_missing_table(&error) => return None,
      Err(error) => {
        tracing::warn!(%error, "could not number a commit of the local store; the group fails");
        inner.group.note_failure();
        return None;
      },
    };
    Some(CommitStamp {
      sequence: u64::try_from(sequence).ok()?,
      writer: inner.writer,
    })
  }

  /// After a commit of this connection: the log purge may write the log back, and the commit's
  /// number is the last this connection knows of.
  fn after_commit(&self, inner: &mut Inner, maybe_staged: Option<CommitStamp>) {
    if let Some(purger) = &self.maybe_purger {
      purger.after_commit();
    }
    #[cfg(target_arch = "wasm32")]
    if !inner.group.is_open() {
      inner.health = WriteHealth {
        commits: inner.health.commits.wrapping_add(1),
        has_lost: false,
      };
      inner
        .purge
        .note_commit(web_time::Instant::now(), take_log_pages());
      Self::purge_in_commit(inner);
    }
    if let Some(stamp) = maybe_staged {
      inner.maybe_known_stamp = Some(stamp);
      inner.commit = stamp.sequence;
    }
  }

  /// Begins a reader's read transaction, and notes the commit its snapshot holds (the stamp is its
  /// first read).
  fn begin_read(&self, inner: &mut Inner) -> Result<(), StoreError> {
    if !inner.is_reading {
      inner.connection.execute_batch("BEGIN").map_err(database_error)?;
      inner.is_reading = true;
      Self::follow_disk(inner);
    }
    self.note_transaction(inner);
    Ok(())
  }

  /// Ends a reader's read transaction, if one is open.
  fn end_read(&self, inner: &mut Inner) {
    if std::mem::take(&mut inner.is_reading) {
      // Deliberately ignored: nothing was written, and the next statement reports a broken
      // connection.
      let _ = inner.connection.execute_batch("COMMIT");
    }
    self.note_transaction(inner);
  }

  /// A reader notes the commit it reads from now on.
  fn follow_disk(inner: &mut Inner) {
    if let Some(stamp) = stamp_of(&inner.connection) {
      inner.commit = inner.commit.max(stamp.sequence);
    }
  }

  /// Runs `reads`, several statements, on one snapshot: inside the open transaction, or a short one
  /// of their own (a reader's feed length and rows must agree, also when a commit lands between
  /// them).
  fn read_once<T>(
    inner: &Inner,
    reads: impl FnOnce(&Connection) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    if !inner.connection.is_autocommit() {
      return reads(&inner.connection);
    }
    inner.connection.execute_batch("BEGIN").map_err(database_error)?;
    let result = reads(&inner.connection);
    // Deliberately ignored: nothing was written, and the next statement reports a broken
    // connection.
    let _ = inner.connection.execute_batch("COMMIT");
    result
  }

  /// Tells the purge whether the connection has a transaction open now (a group of reads or of
  /// writes): one that ends may be the moment the log can be truncated.
  fn note_transaction(&self, inner: &mut Inner) {
    let Some(purge) = &self.maybe_purge else {
      return;
    };
    let is_open = inner.is_reading || inner.group.is_open();
    match (is_open, inner.maybe_ticket) {
      (true, None) => inner.maybe_ticket = Some(purge.transaction_began()),
      (false, Some(ticket)) => {
        inner.maybe_ticket = None;
        purge.transaction_ended(ticket);
      },
      _ => {},
    }
  }

  /// The group of writes that held the connection ended: the threads waiting for it go.
  fn release(&self, mut guard: MutexGuard<'_, Inner>) {
    guard.maybe_owner = None;
    drop(guard);
    self.group_ended.notify_all();
  }
}

impl LaneConnection for SqlCipherStore {
  /// A reader in a group of reads ends its snapshot and takes a new one; outside one it notes the
  /// commit its next reads see. The writer reads what it wrote anyway.
  fn renew_reads(&self) {
    if !self.is_reader {
      return;
    }
    let mut guard = self.lock();
    let inner = &mut *guard;
    if inner.read_depth == 0 {
      Self::follow_disk(inner);
      return;
    }
    // Each end and begin reaches the purge, which may truncate in between.
    self.end_read(inner);
    if let Err(error) = self.begin_read(inner) {
      // The next read begins one by itself and reports a broken connection.
      tracing::warn!(%error, "could not take a new snapshot of the local store");
    }
  }
}

impl SqlCipherLimits {
  /// For a process that must stay small (the iOS notification extension).
  pub const fn minimal() -> Self {
    Self {
      max_page_cache_bytes: 256 * 1024,
    }
  }
}

impl Default for SqlCipherLimits {
  /// SQLite's own default page cache (2,000 KiB).
  fn default() -> Self {
    Self {
      max_page_cache_bytes: 2000 * 1024,
    }
  }
}

impl Unlock {
  fn new(key_source: &impl DatabaseKeySource) -> Result<Self, StoreError> {
    let key = key_source.database_key()?;
    let mut hex: Zeroizing<String> = Zeroizing::new(
      key
        .expose_secret()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect(),
    );
    let header = match key_source.file_header() {
      FileHeader::Encrypted => String::new(),
      FileHeader::Plaintext => {
        // Raw key with an explicit salt (the 16 bytes after the key): the file no longer holds it.
        for byte in sqlcipher_file_salt(&key) {
          hex.push_str(&format!("{byte:02x}"));
        }
        format!(" PRAGMA cipher_plaintext_header_size = {PLAINTEXT_HEADER_BYTES};")
      },
    };
    // Raw key syntax: SQLCipher uses the 256 bits directly instead of deriving them from a passphrase.
    Ok(Self {
      pragma: Zeroizing::new(format!(
        "{BEFORE_KEY_PRAGMAS}PRAGMA key = \"x'{}'\";{header}",
        hex.as_str()
      )),
    })
  }

  /// No key: a database in the browser's memory ([`SqlCipherStore::open_in_memory`]).
  #[cfg(target_arch = "wasm32")]
  fn unkeyed() -> Self {
    Self {
      pragma: Zeroizing::new(String::new()),
    }
  }

  fn apply(&self, connection: &Connection) -> Result<(), StoreError> {
    // Never the error's text: rusqlite's error for a statement it couldn't prepare quotes the SQL,
    // which here holds the key (`SqlInputError`); its code says enough.
    connection.execute_batch(&self.pragma).map_err(|error| {
      StoreError::Database(format!(
        "keying the local store failed ({:?})",
        error.sqlite_error_code()
      ))
    })?;
    // The key is only checked on first access; a wrong one shows up as "not a database".
    connection
      .query_row("SELECT count(*) FROM sqlite_master", [], |row| {
        row.get::<_, i64>(0)
      })
      .map(|_| ())
      .map_err(|_| StoreError::WrongKey)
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

  /// A read position written moves its conversation's unread summary in the same transaction
  /// (docs/unread-model.md §4.4).
  fn put(&self, table: Table, key: &str, value: &[u8]) -> Result<(), StoreError> {
    let maybe_moved = read_state_of(table, key, Some(value));
    let maybe_classifier = maybe_moved.as_ref().and_then(|_| self.classifier());
    self.write(|connection| {
      if table.freed_on(key).is_freed_by_put() {
        self.note_freed();
      }
      let written = connection
        .prepare_cached(
          "INSERT INTO kv (tbl, key, value) VALUES (?1, ?2, ?3)
           ON CONFLICT (tbl, key) DO UPDATE SET value = excluded.value",
        )?
        .execute(params![table.name(), key, value])?;
      if let Some((conversation, maybe_state)) = &maybe_moved {
        summary::note_read_state(
          connection,
          *conversation,
          maybe_state.as_ref(),
          maybe_classifier.as_deref(),
        )?;
      }
      Ok(written)
    })
  }

  fn delete(&self, table: Table, key: &str) -> Result<(), StoreError> {
    let maybe_moved = read_state_of(table, key, None);
    let maybe_classifier = maybe_moved.as_ref().and_then(|_| self.classifier());
    self.write(|connection| {
      let deleted = connection.execute(
        "DELETE FROM kv WHERE tbl = ?1 AND key = ?2",
        params![table.name(), key],
      )?;
      // A record that wasn't there frees nothing: a received message deletes its entry in
      // `Undecrypted` whether there was one or not.
      if deleted > 0 && table.freed_on(key).is_freed_by_delete() {
        self.note_freed();
      }
      if let Some((conversation, _)) = &maybe_moved {
        summary::note_read_state(connection, *conversation, None, maybe_classifier.as_deref())?;
      }
      Ok(deleted)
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
    self.write(|connection| {
      // A row decided by other rules than its conversation's (another process, none at all): the
      // conversation counts by decoding until the job decides it again.
      connection
        .prepare_cached("DELETE FROM classified_feeds WHERE conversation_id = ?1 AND revision != ?2")?
        .execute(params![message.conversation_id.snowflake().get(), classified_by])?;
      let conversation = message.conversation_id;
      let earlier = note_feed_change(connection, conversation, message.client_message_id, Some(message))?;
      if earlier.before.is_freed_by(message) {
        self.note_freed();
      }
      // Only events can be the import's additions or what they hide (`ImportRole`): other rows
      // need no lookup, unless the row they replace was an addition.
      let state = if feed.is_event || earlier.maybe_adds.is_some() {
        ImportState::of(connection, conversation)?
      } else {
        ImportState::Untold
      };
      let mut import = ImportColumns::of(message, feed.is_feed_row, state);
      // A row that lets somebody in: hidden after the import account's first addition of them.
      if state.is_decided()
        && let Some(person) = import.maybe_subject
        && let Some(first) = first_addition(connection, conversation, person)?
      {
        import.is_hidden = first < (i64::from(sort_group), sort_value, message.client_message_id.as_bytes().to_vec());
      }
      let is_shown = feed.is_feed_row && !import.is_hidden;
      // Cached: parsing this statement anew cost more than writing the row (a profile of
      // `store_bench`'s writes).
      connection.prepare_cached(
        "INSERT INTO messages
           (conversation_id, client_message_id, sort_group, sort_value, thread_id, is_hidden, in_channel, record,
            is_feed_row, is_event, reaction_target, is_reply, is_pinned, poster_id, counts, mentions_me,
            classified_by, hidden_by_import, import_person, is_import_addition)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
         ON CONFLICT (conversation_id, client_message_id) DO UPDATE SET
           sort_group = excluded.sort_group, sort_value = excluded.sort_value,
           thread_id = excluded.thread_id, is_hidden = excluded.is_hidden,
           in_channel = excluded.in_channel, record = excluded.record,
           is_feed_row = excluded.is_feed_row, is_event = excluded.is_event,
           reaction_target = excluded.reaction_target, is_reply = excluded.is_reply,
           is_pinned = excluded.is_pinned, poster_id = excluded.poster_id,
           counts = excluded.counts, mentions_me = excluded.mentions_me,
           classified_by = excluded.classified_by, hidden_by_import = excluded.hidden_by_import,
           import_person = excluded.import_person, is_import_addition = excluded.is_import_addition",
      )?
      .execute(params![
          conversation.snowflake().get(),
          message.client_message_id.as_bytes().as_slice(),
          sort_group,
          sort_value,
          message.maybe_thread_id.map(|thread| thread.snowflake().get()),
          message.is_hidden(),
          message.is_also_in_channel(),
          record,
          is_shown,
          feed.is_event,
          feed.maybe_reaction_target.as_ref().map(<[u8; 16]>::as_slice),
          feed.is_reply,
          feed.is_pinned,
          feed.maybe_poster,
          flags.counts,
          flags.mentions_me,
          classified_by,
          import.is_hidden,
          import.maybe_person(),
          import.maybe_adds.is_some(),
        ])?;
      // The summary first: a conversation's first row decides it whole, and its row then takes the
      // feed length.
      let change = RowChange {
        before: earlier.before,
        maybe_after: Some((message, is_shown, flags)),
      };
      summary::note_row_change(connection, conversation, &change, maybe_classifier.as_deref())?;
      add_feed_len(
        connection,
        conversation,
        i64::from(is_shown) - i64::from(earlier.was_feed_row),
      )?;
      // The rows of the people this row adds, or added before: hidden or shown again by where the
      // import account's first addition of them is now (#2497), also when it arrives after them
      // (a backlog, a gap repaired).
      if state.is_decided() {
        let maybe_before = earlier.maybe_adds.filter(|person| Some(*person) != import.maybe_adds);
        for person in [maybe_before, import.maybe_adds].into_iter().flatten() {
          redecide_subject_rows(connection, conversation, person)?;
        }
      }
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
    // A connection that only reads keeps the rules for its counts and writes nothing; nor does a
    // store all of whose decisions are under these rules (a process that must not write when it
    // opens, #1198, can be handed them).
    if !is_same && !self.is_reader && self.row_rules_differ(revision)? {
      self.write(|connection| {
        summary::forget_other_rules(connection, revision)?;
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

  /// Two lookups, no write: a decided feed or a decided summary under another revision.
  fn row_rules_differ(&self, revision: RulesRevision) -> Result<bool, StoreError> {
    summary::decided_under_other_rules(&self.lock().connection, revision).map_err(database_error)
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
    self.write(|connection| {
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
    summary::range_tally(&self.lock().connection, conversation, start.lowest(), classifier)
      .map_err(database_error)
  }

  /// As [`Self::unread_tally`]: one seek in the counting rows' index where the flags are decided.
  fn first_unread(
    &self,
    conversation: ConversationId,
    start: UnreadStart,
    classifier: &dyn RowClassifier,
  ) -> Result<Option<MessageOrder>, StoreError> {
    summary::range_first(&self.lock().connection, conversation, start.lowest(), classifier)
      .map_err(database_error)
  }

  fn keeps_summary(&self) -> bool {
    true
  }

  fn unread_summary(&self, conversation: ConversationId) -> Result<Option<UnreadSummary>, StoreError> {
    summary::read(&self.lock().connection, conversation).map_err(database_error)
  }

  fn next_unsummarized(&self) -> Result<Option<ConversationId>, StoreError> {
    let maybe_revision = self.classifier().map(|classifier| classifier.revision());
    let maybe_raw =
      summary::next_undecided(&self.lock().connection, maybe_revision).map_err(database_error)?;
    Ok(maybe_raw.and_then(conversation_of))
  }

  /// Under the rules the store was handed: without them, the activity alone.
  fn rebuild_summary(&self, conversation: ConversationId) -> Result<(), StoreError> {
    let maybe_classifier = self.classifier();
    self.write(|connection| {
      summary::rebuild(connection, conversation, maybe_classifier.as_deref())?;
      Ok(1)
    })
  }

  /// Another account than the rows were decided for: the rows it hid show again, in one statement
  /// through their index, and every conversation with events waits for the job, which decides it
  /// for the new account ([`LocalStore::decide_import_rows`]). Meanwhile its feed is the feed of
  /// all rows, which the core lays out as before. A connection that only reads leaves it to the
  /// writer.
  fn set_import_account(&self, maybe_importer: Option<UserId>) -> Result<bool, StoreError> {
    if self.is_reader {
      return Ok(false);
    }
    let raw = maybe_importer.map(|importer| importer.snowflake().get());
    let is_same = {
      let inner = self.lock();
      let maybe_told: Option<Option<i64>> = inner
        .connection
        .prepare_cached("SELECT importer FROM import_account WHERE id = 0")
        .and_then(|mut statement| statement.query_row([], |row| row.get(0)).optional())
        .map_err(database_error)?;
      maybe_told == Some(raw)
    };
    if is_same {
      return Ok(false);
    }
    self.write(|connection| {
      let shown_again: Vec<(i64, i64)> = connection
        .prepare(
          "SELECT conversation_id, count(*) FROM messages WHERE is_event = 1 AND hidden_by_import = 1
           GROUP BY conversation_id",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
      for (conversation, rows) in shown_again {
        if let Some(conversation) = conversation_of(conversation) {
          add_feed_len(connection, conversation, rows)?;
          bump_feed_version(connection, conversation, FeedChange::Reshaped)?;
          summary::forget_activity(connection, Some(conversation))?;
        }
      }
      connection.execute_batch(
        "UPDATE messages SET is_feed_row = 1, hidden_by_import = 0 WHERE is_event = 1 AND hidden_by_import = 1;
         UPDATE messages SET import_person = NULL, is_import_addition = 0 WHERE import_person IS NOT NULL;
         DELETE FROM import_undecided;",
      )?;
      connection.execute(
        "INSERT INTO import_account (id, importer) VALUES (0, ?1)
         ON CONFLICT (id) DO UPDATE SET importer = excluded.importer",
        params![raw],
      )?;
      // Without an account nothing is hidden: every conversation is decided as it is.
      if raw.is_none() {
        return Ok(0);
      }
      connection.execute(
        "INSERT INTO import_undecided (conversation_id) SELECT DISTINCT conversation_id FROM messages
         WHERE is_event = 1",
        [],
      )
    })?;
    Ok(true)
  }

  /// The highest conversation ID first; the order matters little, each is decided once.
  fn next_import_undecided(&self) -> Result<Option<ConversationId>, StoreError> {
    let maybe_raw: Option<i64> = self
      .lock()
      .connection
      .prepare_cached("SELECT conversation_id FROM import_undecided ORDER BY conversation_id DESC LIMIT 1")
      .and_then(|mut statement| statement.query_row([], |row| row.get(0)).optional())
      .map_err(database_error)?;
    Ok(maybe_raw.and_then(conversation_of))
  }

  /// Decodes the conversation's events in display order (`messages_events`) and decides each
  /// through [`ImportAdditions::shows`], the pass every other store lays the feed out with; the
  /// feed's length and version follow in the same transaction. A record that doesn't decode keeps
  /// its columns, as for the feed's columns.
  fn decide_import_rows(&self, conversation: ConversationId) -> Result<(), StoreError> {
    if self.is_reader {
      return Ok(());
    }
    self.write(|connection| {
      let state = ImportState::of(connection, conversation)?;
      let ImportState::Told { maybe_importer, .. } = state else {
        return Ok(0);
      };
      let rows: Vec<(i64, Vec<u8>, bool, bool)> = connection
        .prepare_cached(&format!(
          "SELECT rowid, record, is_feed_row, hidden_by_import FROM messages
           WHERE conversation_id = ?1 AND is_event = 1 {FEED_ORDER}"
        ))?
        .query_map(params![conversation.snowflake().get()], |row| {
          Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
      let mut update = connection.prepare_cached(
        "UPDATE messages SET is_feed_row = ?2, hidden_by_import = ?3, import_person = ?4, is_import_addition = ?5
         WHERE rowid = ?1",
      )?;
      let mut additions = ImportAdditions::new(maybe_importer);
      let mut delta = 0i64;
      let mut is_changed = false;
      for (rowid, record, was_shown, was_hidden) in rows {
        let Ok(message) = decode_message(&record) else {
          continue;
        };
        let is_feed_row = message.is_feed_row();
        let columns = ImportColumns::of(&message, is_feed_row, state);
        let is_hidden = is_feed_row && !additions.shows(&message);
        let is_shown = is_feed_row && !is_hidden;
        update.execute(params![
          rowid,
          is_shown,
          is_hidden,
          columns.maybe_person(),
          columns.maybe_adds.is_some()
        ])?;
        delta += i64::from(is_shown) - i64::from(was_shown);
        is_changed |= is_hidden != was_hidden;
      }
      add_feed_len(connection, conversation, delta)?;
      if is_changed {
        bump_feed_version(connection, conversation, FeedChange::Reshaped)?;
        summary::forget_activity(connection, Some(conversation))?;
      }
      connection.execute(
        "DELETE FROM import_undecided WHERE conversation_id = ?1",
        params![conversation.snowflake().get()],
      )
    })
  }

  /// Two lookups: the account, and whether the conversation waits for the job.
  fn feed_hides_imports(
    &self,
    conversation: ConversationId,
    maybe_importer: Option<UserId>,
  ) -> Result<bool, StoreError> {
    let state = ImportState::of(&self.lock().connection, conversation).map_err(database_error)?;
    Ok(state.is_decided() && state.maybe_importer() == maybe_importer)
  }

  /// The events' index (`messages_events`), the flag beside: IDs alone, no record decoded.
  fn import_hidden_rows(&self, conversation: ConversationId) -> Result<Vec<ClientMessageId>, StoreError> {
    let inner = self.lock();
    let ids: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(
        "SELECT client_message_id FROM messages WHERE conversation_id = ?1 AND is_event = 1 AND hidden_by_import = 1",
      )
      .and_then(|mut statement| {
        statement
          .query_map(params![conversation.snowflake().get()], |row| row.get(0))?
          .collect()
      })
      .map_err(database_error)?;
    Ok(
      ids
        .into_iter()
        .filter_map(|id| <[u8; 16]>::try_from(id).ok())
        .map(ClientMessageId::from_bytes)
        .collect(),
    )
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
    Self::read_once(&inner, |connection| {
      let total = stored_feed_len(connection, conversation)?;
      Self::feed_rows_from_nearer_end(connection, conversation, start, len, total)
    })
  }

  /// A rank counted from the nearer end of the index; several in one walk between the first and the
  /// last of them.
  fn feed_ranks(
    &self,
    conversation: ConversationId,
    orders: &[MessageOrder],
  ) -> Result<Vec<usize>, StoreError> {
    if orders.is_empty() {
      return Ok(Vec::new());
    }
    let inner = self.lock();
    Self::read_once(&inner, |connection| {
      let total = stored_feed_len(connection, conversation)?;
      match orders {
        [order] => Ok(vec![rank_from_nearer_end(
          connection,
          conversation,
          order,
          total,
        )?]),
        orders => Self::feed_ranks_by_walk(connection, conversation, orders, total),
      }
    })
  }

  /// A keyset read of the feed's index from the anchor: no rank, no offset.
  /// The order index's range from `from` on.
  fn messages_from(
    &self,
    conversation: ConversationId,
    from: MessageOrder,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let inner = self.lock();
    let records: Vec<Vec<u8>> = inner
      .connection
      .prepare_cached(&format!(
        "SELECT record FROM messages WHERE conversation_id = ?1
           AND (sort_group, sort_value, client_message_id) >= (?2, ?3, ?4) {FEED_ORDER} LIMIT ?5"
      ))
      .and_then(|mut statement| {
        statement
          .query_map(
            params![
              conversation.snowflake().get(),
              from.group,
              from.value,
              from.client_message_id.as_slice(),
              i64::try_from(len).unwrap_or(i64::MAX)
            ],
            |row| row.get(0),
          )?
          .collect()
      })
      .map_err(database_error)?;
    records.iter().map(|record| decode_message(record)).collect()
  }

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
    self.write(|connection| {
      self.note_freed();
      bump_feed_version(connection, conversation, FeedChange::Reshaped)?;
      summary::note_emptied(connection, conversation)?;
      connection.execute(
        "DELETE FROM message_mentions WHERE conversation_id = ?1",
        params![conversation.snowflake().get()],
      )?;
      forget_classified(connection, conversation)?;
      // No events left to decide.
      connection.execute(
        "DELETE FROM import_undecided WHERE conversation_id = ?1",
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
    let maybe_classifier = self.classifier();
    self.write(|connection| {
      let earlier = note_feed_change(connection, conversation, client_message_id, None)?;
      if !matches!(earlier.before, Before::Nothing) {
        self.note_freed();
      }
      add_feed_len(connection, conversation, -i64::from(earlier.was_feed_row))?;
      connection.execute(
        "DELETE FROM message_mentions WHERE conversation_id = ?1 AND client_message_id = ?2",
        params![
          conversation.snowflake().get(),
          client_message_id.as_bytes().as_slice()
        ],
      )?;
      let deleted = connection.execute(
        "DELETE FROM messages WHERE conversation_id = ?1 AND client_message_id = ?2",
        params![
          conversation.snowflake().get(),
          client_message_id.as_bytes().as_slice()
        ],
      )?;
      if !matches!(earlier.before, Before::Nothing) {
        let change = RowChange {
          before: earlier.before,
          maybe_after: None,
        };
        summary::note_row_change(connection, conversation, &change, maybe_classifier.as_deref())?;
      }
      // The rows its addition hid show again, unless an earlier addition hides them.
      if let Some(person) = earlier.maybe_adds
        && ImportState::of(connection, conversation)?.is_decided()
      {
        redecide_subject_rows(connection, conversation, person)?;
      }
      Ok(deleted)
    })
  }

  fn purge_freed(&self) -> Result<(), StoreError> {
    if let Some(purge) = &self.maybe_purge {
      purge.request_now();
    }
    #[cfg(target_arch = "wasm32")]
    self.purge_inline(InlinePurge::request_now);
    Ok(())
  }

  fn purge_freed_soon(&self) {
    if let Some(purge) = &self.maybe_purge {
      purge.request_soon();
    }
    #[cfg(target_arch = "wasm32")]
    self.purge_inline(|purge| purge.request_soon(web_time::Instant::now()));
  }

  /// The browser's store has no purge thread and keeps no mark: it purges as
  /// [`LocalStore::purge_freed`] does.
  ///
  /// The marks of [`LogPurge::note_freed`] are this process's. Another process writing the same
  /// file (the iOS notification extension: MLS saves, consumed key packages) marks in its own
  /// memory, and may be suspended before its purge could truncate. So a commit of another
  /// connection since the last look counts as freeing: SQLite's data version, told apart from the
  /// purge thread's checkpoints by the commit stamp ([`LocalStore::write_tally`]). The purge asked
  /// for then covers it; one that can't finish stays due.
  fn purge_freed_if_pending(&self) -> Result<bool, StoreError> {
    if cfg!(target_arch = "wasm32") {
      return self.purge_freed().map(|()| true);
    }
    let Some(purge) = &self.maybe_purge else {
      return Ok(false);
    };
    // A data version that can't be read already counts as another's commit (`tally_checking`).
    match self.write_tally() {
      Some(tally) => {
        if self.foreign_at_purge.swap(tally.foreign, Ordering::AcqRel) != tally.foreign {
          purge.note_freed();
        }
      },
      None => {
        // Fails closed: without a look, another process may have freed something.
        tracing::debug!("no look at other connections' commits; purging the log on stop");
        purge.note_freed();
      },
    }
    Ok(purge.request_now_if_pending())
  }

  fn wait_for_purge(&self, max_wait: Duration) -> bool {
    self
      .maybe_purge
      .as_ref()
      .is_none_or(|purge| purge.wait_until_purged(max_wait))
  }

  fn is_awaited(&self) -> bool {
    self.lock().awaiting > 0
  }

  fn snapshot_commit(&self) -> Option<u64> {
    self.is_reader.then(|| self.lock().commit)
  }

  fn last_commit(&self) -> Option<u64> {
    let inner = self.lock();
    inner.is_publishing.then_some(inner.commit)
  }

  fn renew_snapshot(&self) {
    self.renew_reads();
  }

  /// On a reader, a read transaction: the reads up to [`Self::end_reads`] see one snapshot. Nobody
  /// waits for it, and it waits for nobody. On the writer a group of reads is nothing: its reads see
  /// the latest commit, and the writes of a group another thread holds open; a snapshot there would
  /// make other threads' writes wait for the reads, or the reads for a group (the desktop's core
  /// thread runs both the engine and the UI's reads).
  fn begin_reads(&self) -> Result<(), StoreError> {
    if !self.is_reader {
      return Ok(());
    }
    let mut guard = self.lock();
    let inner = &mut *guard;
    if inner.read_depth == 0 {
      self.begin_read(inner)?;
    }
    inner.read_depth += 1;
    Ok(())
  }

  fn end_reads(&self) {
    if !self.is_reader {
      return;
    }
    let mut guard = self.lock();
    let inner = &mut *guard;
    inner.read_depth = inner.read_depth.saturating_sub(1);
    if inner.read_depth == 0 {
      self.end_read(inner);
    }
  }

  /// Waits while another thread's group of writes is open (it would otherwise join it), and while
  /// an overdue log purge holds writes back (at most `MAX_WRITE_HOLD`, 5 s).
  fn begin_writes(&self) -> Result<(), StoreError> {
    if self.is_reader {
      return Err(StoreError::ReadOnly);
    }
    self.before_writes();
    let inner = self.lock_to_begin();
    self.begin_writes_locked(inner)
  }

  fn try_begin_writes(&self) -> Result<bool, StoreError> {
    if self.is_reader {
      return Err(StoreError::ReadOnly);
    }
    if self
      .maybe_purge
      .as_ref()
      .is_some_and(|purge| purge.holds_writes())
    {
      return Ok(false);
    }
    let inner = self.lock();
    let me = thread::current().id();
    // What `lock_to_begin` waits for: another thread's group, or threads that waited for the last.
    let would_wait = match inner.maybe_owner {
      Some(owner) => owner != me,
      None => inner.awaiting > 0,
    };
    if would_wait {
      return Ok(false);
    }
    self.begin_writes_locked(inner).map(|()| true)
  }

  fn end_writes(&self) -> Result<(), StoreError> {
    let mut guard = self.lock();
    let inner = &mut *guard;
    let maybe_staged = self.stage_commit(inner);
    let ended = inner.group.end(&inner.connection);
    if inner.group.is_open() {
      return ended;
    }
    if ended.is_ok() {
      self.after_commit(inner, maybe_staged);
    } else {
      #[cfg(target_arch = "wasm32")]
      {
        inner.health.has_lost = true;
      }
    }
    self.note_transaction(inner);
    self.release(guard);
    ended
  }

  fn fail_writes(&self) {
    self.lock().group.note_failure();
  }

  /// A change of SQLite's data version with no new numbered commit is a checkpoint of the log by
  /// another connection (the purge's, issue #1684), which changes no record: it doesn't count as
  /// another connection's commit, which would drop the caches and save the whole MLS state.
  fn write_tally(&self) -> Option<WriteTally> {
    Some(self.last_tally.keep(look_at_tally(&mut self.lock())))
  }

  /// Issue #2711: a read thread looked here at every read, through the writer's lock, and waited
  /// while another thread held it in a `BEGIN` behind the log purge's truncation or a commit.
  fn recent_write_tally(&self) -> Option<WriteTally> {
    self.last_tally.look_or_last(&self.inner, look_at_tally)
  }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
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
    // Closing the app is the last chance to clear what the interval kept back: the purge thread
    // tries once more before it stops. A transaction left open counts as ended.
    let maybe_ticket = self.lock().maybe_ticket.take();
    if let (Some(purge), Some(ticket)) = (&self.maybe_purge, maybe_ticket) {
      purge.transaction_ended(ticket);
    }
    drop(self.maybe_purger.take());
    #[cfg(target_arch = "wasm32")]
    {
      let mut inner = self.lock();
      if !inner.group.is_open() {
        inner.purge.request_on_close();
        Self::purge_if_due(&mut inner);
      }
    }
  }
}

#[cfg(target_arch = "wasm32")]
impl SqlCipherStore {
  /// What this connection's writes came to: commits so far, and whether a group was lost since the
  /// last commit (the browser's "unsaved changes" signal, `browser::WebStore::flush`).
  pub fn write_health(&self) -> WriteHealth {
    self.lock().health
  }

  /// Forgets a lost group (the reason it was lost went away): the next look is healthy until the
  /// next loss.
  pub fn forget_lost_writes(&self) {
    self.lock().health.has_lost = false;
  }

  /// From now on due purges, and the write-back of a long log, wait for a moment without writes,
  /// which the caller finds: it calls [`Self::purge_when_idle`] now, after the time that answers, and
  /// at each word of this answer (a purge became due earlier). SQLite's automatic checkpoint, which
  /// ran in a commit, goes; the log's bound stays in the commit ([`MAX_LOG_PAGES`]). The answer ends
  /// with the store.
  pub(super) fn leave_purges_to_idle(&self) -> Result<UnboundedReceiver<()>, StoreError> {
    let mut inner = self.lock();
    // Before the hook: setting the pragma replaces the connection's hook.
    inner
      .connection
      .execute_batch("PRAGMA wal_autocheckpoint = 0;")
      .map_err(database_error)?;
    inner.connection.wal_hook(Some(bound_log));
    inner.purge.wait_for_idle();
    let (sender, woken) = futures_channel::mpsc::unbounded();
    inner.maybe_idle_wake = Some(IdleWake {
      sender,
      maybe_looks_at: None,
    });
    Ok(woken)
  }

  /// Runs the purge that is due if the moment is idle; how long to wait before asking again, or
  /// `None` if nothing is due any more.
  pub(super) fn purge_when_idle(&self) -> Option<Duration> {
    let mut inner = self.lock();
    let is_idle = !inner.group.is_open();
    if is_idle && inner.purge.next_idle_run(web_time::Instant::now()) == Some(Duration::ZERO) {
      if Self::truncate_log(&mut inner) {
        Self::begin_log(&inner.connection);
      } else {
        inner.purge.note_idle_failure(web_time::Instant::now());
      }
    }
    let now = web_time::Instant::now();
    let maybe_wait = if is_idle {
      inner.purge.next_idle_run(now)
    } else {
      Some(IDLE_PAUSE)
    };
    if let Some(wake) = &mut inner.maybe_idle_wake {
      wake.maybe_looks_at = maybe_wait.map(|wait| now + wait);
    }
    maybe_wait
  }

  /// The page is hidden or goes away: a debounced purge or a long log's write-back whose time has
  /// come runs now, since nobody waits for the store and an idle moment may not come any more.
  pub(super) fn purge_when_hidden(&self) {
    let mut inner = self.lock();
    inner.purge.request_soon(web_time::Instant::now());
    if !inner.group.is_open() {
      Self::purge_if_due(&mut inner);
      Self::wake_idle_runner(&mut inner);
    }
  }

  /// Asks for a purge ([`InlinePurge`]), which runs here only if it must not wait.
  fn purge_inline(&self, request: impl FnOnce(&mut InlinePurge)) {
    let mut inner = self.lock();
    request(&mut inner.purge);
    if !inner.group.is_open() {
      Self::purge_in_commit(&mut inner);
    }
  }

  /// Outside a group of writes: runs the purge that must not wait, and leaves the others to the
  /// next idle moment.
  fn purge_in_commit(inner: &mut Inner) {
    if inner.purge.is_due_in_commit(web_time::Instant::now()) {
      Self::truncate_log(inner);
    }
    Self::wake_idle_runner(inner);
  }

  fn purge_if_due(inner: &mut Inner) {
    if inner.purge.is_due(web_time::Instant::now()) {
      Self::truncate_log(inner);
    }
  }

  /// Tells the task of the idle moments about a purge that is due before it looks again.
  fn wake_idle_runner(inner: &mut Inner) {
    let now = web_time::Instant::now();
    if let Some(wait) = inner.purge.next_idle_run(now)
      && let Some(wake) = &mut inner.maybe_idle_wake
      && wake.maybe_looks_at.is_none_or(|looks_at| now + wait < looks_at)
      // Without a receiver nobody runs idle purges; the bounds in the commit hold.
      && wake.sender.unbounded_send(()).is_ok()
    {
      wake.maybe_looks_at = Some(now + wait);
    }
  }

  /// Begins the truncated log with a write that changes nothing: SQLite syncs a new log's header
  /// with its first commit, which would otherwise be the next send.
  fn begin_log(connection: &Connection) {
    let begun = connection
      .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
      .and_then(|version| connection.execute_batch(&format!("PRAGMA user_version = {version}")));
    if let Err(error) = begun {
      // The next commit begins it then, and reports what is wrong.
      tracing::debug!(%error, "could not begin the local store's log again");
    }
  }

  /// Truncates the log, outside a group of writes; whether it did. A failed or incomplete purge
  /// stays due.
  fn truncate_log(inner: &mut Inner) -> bool {
    match checkpoint_truncate_now(&inner.connection) {
      Ok(true) => {
        inner.purge.note_purged(web_time::Instant::now());
        return true;
      },
      Ok(false) => tracing::debug!("the local store's log purge didn't finish; it stays due"),
      Err(error) => tracing::warn!(%error, "could not purge the local store's log; it stays due"),
    }
    false
  }
}

/// The log hook of a store whose purges wait for idle moments: notes the log's length, and at
/// [`MAX_LOG_PAGES`] writes it back in the commit, as SQLite's automatic checkpoint does (the next
/// commit then begins the log again).
#[cfg(target_arch = "wasm32")]
fn bound_log(log: &Wal, pages: c_int) -> rusqlite::Result<()> {
  if pages < MAX_LOG_PAGES {
    return note_log_pages(log, pages);
  }
  match log.checkpoint() {
    Ok(()) => note_log_pages(log, 0),
    Err(error) => {
      // Not the commit's failure, which is in the log: the next one tries again.
      tracing::debug!(%error, "could not write the local store's log back in a commit");
      note_log_pages(log, pages)
    },
  }
}

impl std::fmt::Debug for SqlCipherStore {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("SqlCipherStore")
  }
}

/// The tally of `group`, where a moved data version counts as another connection's commit only if
/// the commit number moved too: a checkpoint of the log by the purge's connection (issue #1684)
/// changes no record, and counting it would drop the caches and save the whole MLS state. The known
/// number moves only here, when the data version moved, and with this connection's own commits: a
/// commit between the two reads then still counts at the next look.
/// The tally, looked at under the connection's lock.
fn look_at_tally(inner: &mut Inner) -> WriteTally {
  let Inner {
    connection,
    group,
    maybe_known_stamp,
    ..
  } = inner;
  tally_foreign(connection, group, maybe_known_stamp)
}

fn tally_foreign(
  connection: &Connection,
  group: &mut WriteGroup,
  maybe_known_stamp: &mut Option<CommitStamp>,
) -> WriteTally {
  group.tally_checking(connection, || {
    let maybe_now = stamp_of(connection);
    let is_commit = maybe_now.is_none() || maybe_now != *maybe_known_stamp;
    *maybe_known_stamp = maybe_now;
    is_commit
  })
}

/// SQLite's answer for a table that isn't there (`commit_stamp` in a store the app hasn't opened).
fn is_missing_table(error: &rusqlite::Error) -> bool {
  matches!(error, rusqlite::Error::SqliteFailure(_, Some(message)) if message.starts_with("no such table"))
}

/// The number of the last commit to the database `connection` sees; `None` without the table.
fn stamp_of(connection: &Connection) -> Option<CommitStamp> {
  let (sequence, writer): (i64, i64) = connection
    .prepare_cached("SELECT sequence, writer FROM commit_stamp WHERE id = 0")
    .and_then(|mut statement| statement.query_row([], |row| Ok((row.get(0)?, row.get(1)?))))
    .ok()?;
  Some(CommitStamp {
    sequence: u64::try_from(sequence).ok()?,
    writer: u64::from_ne_bytes(writer.to_ne_bytes()),
  })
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
) -> rusqlite::Result<Option<i64>> {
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
}

/// The counting rows from server ID `lowest` on, and their mentions: the partial index alone.
fn flagged_tally(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
) -> rusqlite::Result<UnreadTally> {
  let (rows, mentions): (i64, i64) = connection
    .prepare_cached(
      "SELECT count(*), coalesce(sum(mentions_me), 0) FROM messages
       WHERE conversation_id = ?1 AND counts = 1 AND sort_group = 0 AND sort_value >= ?2",
    )
    .and_then(|mut statement| {
      statement.query_row(params![conversation.snowflake().get(), lowest], |row| {
        Ok((row.get(0)?, row.get(1)?))
      })
    })?;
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
) -> rusqlite::Result<Option<MessageOrder>> {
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
}

/// Visits the decoded server rows of the feed with IDs in `lowest..below`, in order, until `visit`
/// says to stop.
fn visit_decoded_range(
  connection: &Connection,
  conversation: ConversationId,
  lowest: i64,
  below: i64,
  visit: &mut dyn FnMut(&StoredMessage) -> bool,
) -> rusqlite::Result<()> {
  let mut statement = connection.prepare_cached(&format!(
    "SELECT record FROM messages
     WHERE conversation_id = ?1 AND is_feed_row = 1 AND sort_group = 0
       AND sort_value >= ?2 AND sort_value < ?3 {FEED_ORDER}"
  ))?;
  let mut rows = statement.query(params![conversation.snowflake().get(), lowest, below])?;
  while let Some(row) = rows.next()? {
    let record: Vec<u8> = row.get(0)?;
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
) -> rusqlite::Result<UnreadTally> {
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
) -> rusqlite::Result<Option<MessageOrder>> {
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

/// The conversation and its read state when `key` of `table` is a read state (`None` for the
/// state: removed, or a record that doesn't decode, which the core reads as none too).
fn read_state_of(
  table: Table,
  key: &str,
  maybe_value: Option<&[u8]>,
) -> Option<(ConversationId, Option<ReadState>)> {
  if table != Table::ReadStates {
    return None;
  }
  let conversation = key.parse().ok()?;
  Some((
    conversation,
    maybe_value.and_then(|value| serde_json::from_slice(value).ok()),
  ))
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

/// Version 10: the import flags, their indexes and tables, all empty: the store is told the import
/// account when the client opens, and the core's job then decides the conversations with events
/// (`crate::row_flags::RowFlagsJob`); until then their feeds are laid out as before.
fn migrate_to_v10(connection: &Connection) -> Result<(), StoreError> {
  let _step = crate::timing::step("sqlite_migrate");
  connection.execute_batch(IMPORT_FLAGS_V10).map_err(database_error)
}

fn migrate_to_v11(connection: &Connection) -> Result<(), StoreError> {
  connection.execute_batch(SUMMARY_V11).map_err(database_error)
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
/// feed, and says what the stored message is to it now ([`EarlierRow`]; the default when there is
/// none): what the write changes of the feed's length, and whose rows its addition decided. A
/// record that doesn't decode counts as a change, whatever it was.
fn note_feed_change(
  connection: &Connection,
  conversation: ConversationId,
  client_message_id: ClientMessageId,
  maybe_new: Option<&StoredMessage>,
) -> rusqlite::Result<EarlierRow> {
  let maybe_earlier: Option<(Vec<u8>, bool, Option<i64>)> = connection
    .prepare_cached(
      "SELECT record, is_feed_row, CASE WHEN is_import_addition = 1 THEN import_person END FROM messages
       WHERE conversation_id = ?1 AND client_message_id = ?2",
    )?
    .query_row(
      params![
        conversation.snowflake().get(),
        client_message_id.as_bytes().as_slice()
      ],
      |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()?;
  let Some((record, was_feed_row, maybe_adds)) = maybe_earlier else {
    return Ok(EarlierRow {
      was_feed_row: false,
      maybe_adds: None,
      before: Before::Nothing,
    });
  };
  let (maybe_change, before) = match decode_message(&record) {
    Ok(earlier) => (
      FeedChange::of(&earlier, maybe_new),
      Before::Decoded {
        message: Box::new(earlier),
        was_shown: was_feed_row,
      },
    ),
    Err(_) => (
      Some(FeedChange::Reshaped),
      Before::Undecodable {
        was_shown: was_feed_row,
      },
    ),
  };
  if let Some(change) = maybe_change {
    bump_feed_version(connection, conversation, change)?;
  }
  Ok(EarlierRow {
    was_feed_row,
    maybe_adds,
    before,
  })
}

/// Where the import account's first addition of `person` is in `conversation`'s display order, as
/// (group, value, client message ID): one row of `messages_import_people`.
fn first_addition(
  connection: &Connection,
  conversation: ConversationId,
  person: i64,
) -> rusqlite::Result<Option<RowKey>> {
  connection
    .prepare_cached(&format!(
      "SELECT sort_group, sort_value, client_message_id FROM messages
       WHERE conversation_id = ?1 AND import_person = ?2 AND is_import_addition = 1 {FEED_ORDER} LIMIT 1"
    ))?
    .query_row(params![conversation.snowflake().get(), person], |row| {
      Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .optional()
}

/// Hides or shows `person`'s rows of `conversation` that let them in or say they joined
/// (`import_person`, no addition): hidden after the import account's first addition of them in display order
/// (`crate::imported::ImportAdditions`), shown before it or without one. Reads that person's rows
/// alone, through their indexes; moves the feed's length with them.
fn redecide_subject_rows(
  connection: &Connection,
  conversation: ConversationId,
  person: i64,
) -> rusqlite::Result<()> {
  let maybe_first = first_addition(connection, conversation, person)?;
  let rows: Vec<(i64, RowKey, bool)> = connection
    .prepare_cached(
      "SELECT rowid, sort_group, sort_value, client_message_id, hidden_by_import FROM messages
       WHERE conversation_id = ?1 AND import_person = ?2 AND is_import_addition = 0",
    )?
    .query_map(params![conversation.snowflake().get(), person], |row| {
      Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?), row.get(4)?))
    })?
    .collect::<rusqlite::Result<_>>()?;
  let mut update = connection
    .prepare_cached("UPDATE messages SET hidden_by_import = ?2, is_feed_row = ?3 WHERE rowid = ?1")?;
  let mut delta = 0i64;
  let mut is_changed = false;
  for (rowid, order, was_hidden) in rows {
    // Such a row is a feed row that is no quiet line: shown unless hidden here.
    let is_hidden = maybe_first.as_ref().is_some_and(|first| *first < order);
    if is_hidden != was_hidden {
      update.execute(params![rowid, is_hidden, !is_hidden])?;
      delta += if is_hidden { -1 } else { 1 };
      is_changed = true;
    }
  }
  if is_changed {
    add_feed_len(connection, conversation, delta)?;
    bump_feed_version(connection, conversation, FeedChange::Reshaped)?;
    summary::forget_activity(connection, Some(conversation))?;
  }
  Ok(())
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
  connection
    .prepare_cached(
      "INSERT INTO feed_versions (conversation_id, reshaped, edited) VALUES (?1, ?2, ?3)
       ON CONFLICT (conversation_id) DO UPDATE SET
         reshaped = reshaped + excluded.reshaped, edited = edited + excluded.edited",
    )?
    .execute(params![conversation.snowflake().get(), reshaped, edited])?;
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

impl ImportState {
  /// One lookup of the account and the conversation.
  fn of(connection: &Connection, conversation: ConversationId) -> rusqlite::Result<Self> {
    let maybe_told: Option<(Option<i64>, bool)> = connection
      .prepare_cached(
        "SELECT importer, EXISTS (SELECT 1 FROM import_undecided WHERE conversation_id = ?1)
         FROM import_account WHERE id = 0",
      )?
      .query_row(params![conversation.snowflake().get()], |row| {
        Ok((row.get(0)?, row.get(1)?))
      })
      .optional()?;
    Ok(match maybe_told {
      None => Self::Untold,
      Some((maybe_raw, is_undecided)) => Self::Told {
        maybe_importer: maybe_raw.and_then(user_of),
        is_decided: !is_undecided,
      },
    })
  }

  fn maybe_importer(self) -> Option<UserId> {
    match self {
      Self::Untold => None,
      Self::Told { maybe_importer, .. } => maybe_importer,
    }
  }

  fn is_decided(self) -> bool {
    matches!(self, Self::Told { is_decided: true, .. })
  }
}

impl ImportColumns {
  /// `message`'s flags, a row of the feed or not (`is_feed_row`): the additions decide feed rows
  /// only, as a pass in display order does. A quiet line is hidden once its conversation is
  /// decided; until then nothing is, and the job decides it whole.
  fn of(message: &StoredMessage, is_feed_row: bool, state: ImportState) -> Self {
    let role = if is_feed_row {
      ImportRole::of(message, state.maybe_importer())
    } else {
      ImportRole::default()
    };
    Self {
      is_hidden: state.is_decided() && role.is_quiet,
      maybe_adds: role.maybe_adds.map(|user| user.snowflake().get()),
      maybe_subject: role.maybe_subject.map(|user| user.snowflake().get()),
    }
  }

  /// The person of `import_person`: whom the row adds, or else whom it lets in (never both).
  fn maybe_person(&self) -> Option<i64> {
    self.maybe_adds.or(self.maybe_subject)
  }
}

fn user_of(raw: i64) -> Option<UserId> {
  teamcraft_proto::Snowflake::new(raw)
    .ok()
    .map(UserId::from_snowflake)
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

// The tests are the native store's (files, threads); the browser's are tests/web_sqlite*.rs.
#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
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

  /// A failed keying statement reports its error code, never its SQL: rusqlite's error for a
  /// statement it couldn't prepare quotes the whole batch, which holds the key.
  #[test]
  fn a_keying_error_never_carries_the_key() {
    let key = SymmetricKey::generate(&mut OsRng);
    let hex: String = key
      .expose_secret()
      .iter()
      .map(|byte| format!("{byte:02x}"))
      .collect();
    let mut unlock = Unlock::new(&StaticKeySource::new(key)).unwrap();
    // A statement SQLite can't prepare after the key, as a VFS without encryption fails the key.
    unlock.pragma.push_str(" PRAGMA (;");
    let connection = Connection::open_in_memory().unwrap();
    let error = unlock.apply(&connection).unwrap_err().to_string();
    assert!(
      error.starts_with("database error: keying the local store failed"),
      "{error}"
    );
    assert!(!error.contains(&hex), "the key in the error");
    assert!(!error.contains("PRAGMA key"), "the keying statement in the error");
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

  /// The iOS store (e2ee.md §9.2, #2528): SQLite's header in plaintext, nothing else.
  mod plaintext_header {
    use super::*;

    #[test]
    fn the_file_starts_with_sqlites_header_and_hides_the_rest() {
      let directory = scratch_dir();
      let path = directory.join("store.db");
      let key = SymmetricKey::generate(&mut OsRng);
      {
        let store =
          SqlCipherStore::open(&path, &StaticKeySource::with_plaintext_header(key.duplicate())).unwrap();
        store
          .put(Table::Users, "1", b"very recognizable plaintext")
          .unwrap();
        store.purge_freed().unwrap();
        store.wait_for_purge(Duration::from_secs(10));
      }

      let raw = std::fs::read(&path).unwrap();
      assert!(raw.starts_with(b"SQLite format 3\0"));
      assert!(!raw.windows(12).any(|window| window == b"recognizable"));
      // Page 1 past the header is ciphertext: no schema text either.
      assert!(!raw.windows(12).any(|window| window == b"CREATE TABLE"));
      let reopened = SqlCipherStore::open(&path, &StaticKeySource::with_plaintext_header(key)).unwrap();
      assert_eq!(
        reopened.get(Table::Users, "1").unwrap(),
        Some(b"very recognizable plaintext".to_vec())
      );
      drop(reopened);
      std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn it_opens_only_with_its_key_and_its_header() {
      let directory = scratch_dir();
      let path = directory.join("store.db");
      let key = SymmetricKey::generate(&mut OsRng);
      drop(SqlCipherStore::open(&path, &StaticKeySource::with_plaintext_header(key.duplicate())).unwrap());

      let other_key = SqlCipherStore::open(
        &path,
        &StaticKeySource::with_plaintext_header(SymmetricKey::generate(&mut OsRng)),
      );
      // The salt would be read from the header, which is SQLite's: the key's own salt is needed.
      let salt_in_file = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate()));

      assert!(matches!(other_key, Err(StoreError::WrongKey)));
      assert!(matches!(salt_in_file, Err(StoreError::WrongKey)));
      std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn readers_and_the_extensions_open_follow_the_writer() {
      let directory = scratch_dir();
      let path = directory.join("store.db");
      let key = || StaticKeySource::with_plaintext_header(SymmetricKey::from_bytes([9; 32]));
      let writer = SqlCipherStore::open(&path, &key()).unwrap();
      writer.publish_commits();
      let reader = SqlCipherStore::open_reader(&path, &key(), SqlCipherLimits::minimal()).unwrap();

      writer.put(Table::Users, "1", b"one").unwrap();

      assert_eq!(reader.get(Table::Users, "1").unwrap(), Some(b"one".to_vec()));
      drop((reader, writer));
      let extension =
        SqlCipherStore::open_without_building(&path, &key(), SqlCipherLimits::minimal()).unwrap();
      assert_eq!(extension.get(Table::Users, "1").unwrap(), Some(b"one".to_vec()));
      drop(extension);
      std::fs::remove_dir_all(&directory).unwrap();
    }

    /// The iOS app checks `commoncrypto` at the open; this build (Linux) is on OpenSSL.
    #[test]
    fn the_store_tells_its_crypto_provider() {
      let store = SqlCipherStore::open_in_memory(&StaticKeySource::with_plaintext_header(
        SymmetricKey::from_bytes([9; 32]),
      ))
      .unwrap();
      let expected = if cfg!(target_vendor = "apple") {
        "commoncrypto"
      } else {
        "openssl"
      };
      assert_eq!(store.cipher_provider().unwrap(), expected);
    }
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
    // The purge an open runs first: on a busy machine it could run after the write below and
    // truncate the log this test copies.
    assert!(store.wait_for_purge(Duration::from_secs(10)));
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
    // The purge thread clears it as soon as it runs.
    assert!(reopened.wait_for_purge(Duration::from_secs(10)));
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

  /// Storage plan S2 (docs/unread-model.md §9): the store as the phones' lanes use it.
  mod lanes {
    use std::sync::mpsc;

    use super::*;
    use crate::store::tests::{id, message};
    use crate::store::{LaneStore, MessageFilter, TrackedStore, read_together, write_group};

    #[test]
    fn two_readers_read_beside_the_writers_open_group_and_see_its_commit_after_renewing() {
      let lanes = Lanes::open();
      let (first, second) = (lanes.reader(), lanes.reader());
      lanes.writer.put(Table::Users, "a", b"1").unwrap();

      lanes.writer.begin_writes().unwrap();
      lanes.writer.put(Table::Users, "a", b"2").unwrap();
      first.begin_reads().unwrap();
      assert_eq!(first.get(Table::Users, "a").unwrap(), Some(b"1".to_vec()));
      assert_eq!(second.get(Table::Users, "a").unwrap(), Some(b"1".to_vec()));
      let seen = first.snapshot_commit().unwrap();
      lanes.writer.end_writes().unwrap();

      assert!(lanes.writer.last_commit().unwrap() > seen);
      assert_eq!(
        first.get(Table::Users, "a").unwrap(),
        Some(b"1".to_vec()),
        "a group of reads keeps its snapshot"
      );
      assert_eq!(
        second.get(Table::Users, "a").unwrap(),
        Some(b"2".to_vec()),
        "a read outside one sees the commit"
      );
      first.renew_reads();
      assert_eq!(first.get(Table::Users, "a").unwrap(), Some(b"2".to_vec()));
      assert_eq!(first.snapshot_commit(), lanes.writer.last_commit());
      first.end_reads();
      second.renew_reads();
      assert_eq!(second.snapshot_commit(), lanes.writer.last_commit());
      drop((first, second));
      lanes.finish();
    }

    #[test]
    fn a_reader_refuses_writes_and_its_lane_writes_through_the_writer() {
      let lanes = Lanes::open();
      let reader = lanes.reader();
      assert!(matches!(
        reader.put(Table::Users, "a", b"1"),
        Err(StoreError::ReadOnly)
      ));
      assert!(matches!(reader.begin_writes(), Err(StoreError::ReadOnly)));
      assert!(matches!(reader.try_begin_writes(), Err(StoreError::ReadOnly)));
      assert_eq!(reader.write_tally().map(|tally| tally.lost), Some(0));

      let lane = LaneStore::reader(Arc::clone(&lanes.writer), reader);
      lane.put(Table::Users, "a", b"1").unwrap();
      assert_eq!(lane.get(Table::Users, "a").unwrap(), Some(b"1".to_vec()));
      drop(lane);
      lanes.finish();
    }

    /// How the app wires them (`teamcraft-ffi` `LaneOpener`): the engine's tracked store on the
    /// writer, a read lane sharing its notes on a reader.
    /// The phones open the store as lanes (`TrackedStore` over `LaneStore`, a reader beside the
    /// writer). Every row-flag and summary call reaches the store through them: a call left to the
    /// trait's default answers "no flags" and the counts silently decode (step 3b did, until step
    /// 5). Each call here is checked against what the default would answer.
    #[test]
    fn the_lanes_reach_the_row_flags_and_the_summary() {
      let lanes = Lanes::open();
      let lane = TrackedStore::new(LaneStore::reader(Arc::clone(&lanes.writer), lanes.reader()));
      let conversation = id(7);
      assert!(lane.keeps_row_flags(), "default: false");
      assert!(lane.keeps_summary(), "default: false");
      // Written before the rules: nothing decided.
      lane
        .upsert_message(&message(conversation, 1, Some(10), None, 1))
        .unwrap();
      let rules = super::row_flags::keyword("deploy", 1);
      assert!(!lane.row_rules_differ(rules.revision()).unwrap(), "default: true");
      lane.set_row_classifier(rules.clone()).unwrap();
      assert_eq!(
        lane.next_unclassified().unwrap(),
        Some(conversation),
        "default: none"
      );
      assert_eq!(
        lane
          .classify_rows(conversation, UnreadStart::Everything, None, 10)
          .unwrap(),
        ClassifySlice::Done
      );
      assert_eq!(lane.next_unclassified().unwrap(), None);
      assert_eq!(
        lane.next_unsummarized().unwrap(),
        Some(conversation),
        "default: none"
      );
      lane.rebuild_summary(conversation).unwrap();
      assert_eq!(lane.next_unsummarized().unwrap(), None);
      // Written under the rules through the lane: flagged, and the summary follows.
      let row = message(conversation, 2, Some(11), None, 2);
      lane.upsert_message(&row).unwrap();
      assert_eq!(
        lanes.writer.flags_of(conversation, row.client_message_id).1,
        rules.revision().get()
      );
      let summary = lane.unread_summary(conversation).unwrap().expect("default: none");
      let counted = summary.maybe_counted.expect("decided");
      assert!(counted.holds(rules.revision(), UnreadStart::Everything));
      assert_eq!(counted.tally.rows, 2);
      assert_eq!(
        counted.maybe_first,
        Some(message(conversation, 1, Some(10), None, 1).order())
      );
      let before = crate::store::decoded_rows();
      assert_eq!(
        lane
          .unread_tally(conversation, UnreadStart::Everything, rules.as_ref())
          .unwrap()
          .rows,
        2
      );
      assert_eq!(
        lane
          .first_unread(conversation, UnreadStart::Everything, rules.as_ref())
          .unwrap(),
        counted.maybe_first
      );
      assert_eq!(
        crate::store::decoded_rows() - before,
        0,
        "from the index: the default decodes"
      );
      drop(lane);
      lanes.finish();
    }

    #[test]
    fn a_read_lane_sees_what_the_engine_committed() {
      let lanes = Lanes::open();
      let engine = TrackedStore::new(LaneStore::writer(Arc::clone(&lanes.writer)));
      let read_lane = engine.sharing(LaneStore::read_only(Arc::clone(&lanes.writer), lanes.reader()));
      let conversation = id(7);

      write_group(&engine, || {
        engine.upsert_message(&message(conversation, 1, Some(10), None, 1))?;
        engine.upsert_message(&message(conversation, 2, Some(11), None, 2))
      })
      .unwrap();

      let read = read_together(&read_lane, || {
        read_lane.messages(conversation, MessageFilter::All)
      })
      .unwrap();
      assert_eq!(read.len(), 2);
      assert_eq!(read_lane.snapshot_commit(), engine.last_commit());
      drop((engine, read_lane));
      lanes.finish();
    }

    /// A reader that asked while the engine committed got the conversation's new revision and was
    /// told it may keep what it derives: from a snapshot older than the commit that was the feed
    /// without the rows just written, shown until the next write to the conversation. Every write
    /// here adds one row, so a revision the reader may keep counts the rows its snapshot holds.
    #[test]
    fn a_read_lane_keeps_a_revision_only_with_the_rows_it_counts() {
      const GROUPS: u32 = 300;
      const ROWS_A_GROUP: u32 = 5;
      let lanes = Lanes::open();
      let engine = TrackedStore::new(LaneStore::writer(Arc::clone(&lanes.writer)));
      let read_lane = engine.sharing(LaneStore::read_only(Arc::clone(&lanes.writer), lanes.reader()));
      let conversation = id(7);
      let (done, is_done) = mpsc::channel::<()>();
      let reading = std::thread::spawn(move || {
        let mut wrong = Vec::new();
        while is_done.try_recv() == Err(mpsc::TryRecvError::Empty) {
          let (maybe_revision, len) = read_together(&read_lane, || {
            let maybe_revision = read_lane.message_revision(conversation);
            read_lane.feed_len(conversation).map(|len| (maybe_revision, len))
          })
          .unwrap();
          if let Some(revision) = maybe_revision {
            // The revision's low half counts the writes.
            let counted = usize::try_from(revision & u64::from(u32::MAX)).unwrap();
            if counted != len {
              wrong.push((counted, len));
            }
          }
        }
        wrong
      });

      for group in 0..GROUPS {
        write_group(&engine, || {
          for row in 0..ROWS_A_GROUP {
            let at = i64::from(group * ROWS_A_GROUP + row + 1);
            let mut written = message(conversation, 0, Some(1_000 + at), None, at);
            let mut client = [0; 16];
            client[..8].copy_from_slice(&at.to_be_bytes());
            written.client_message_id = ClientMessageId::from_bytes(client);
            engine.upsert_message(&written)?;
          }
          Ok::<_, StoreError>(())
        })
        .unwrap();
      }
      drop(done);
      let wrong = reading.join().unwrap();
      assert_eq!(wrong, [], "(rows the revision counts, rows the snapshot holds)");
      drop(engine);
      lanes.finish();
    }

    #[test]
    fn another_threads_write_waits_for_the_group_and_survives_its_rollback() {
      let lanes = Lanes::open();
      lanes.writer.begin_writes().unwrap();
      lanes.writer.put(Table::Users, "a", b"rolled back").unwrap();
      let (done, finished) = mpsc::channel();
      let writer = Arc::clone(&lanes.writer);
      let other = std::thread::spawn(move || {
        writer.put(Table::Users, "b", b"kept").unwrap();
        done.send(()).unwrap();
      });
      while !lanes.writer.is_awaited() {
        std::thread::yield_now();
      }
      assert!(finished.try_recv().is_err(), "it waits for the group");
      std::thread::scope(|scope| {
        let tried = scope
          .spawn(|| lanes.writer.try_begin_writes().unwrap())
          .join()
          .unwrap();
        assert!(!tried, "another thread doesn't begin one beside it");
      });
      assert!(
        lanes.writer.try_begin_writes().unwrap(),
        "its own thread nests one"
      );

      lanes.writer.fail_writes();
      // The nested group of `try_begin_writes`, then the outer one.
      lanes.writer.end_writes().unwrap();
      assert!(lanes.writer.end_writes().is_err());
      other.join().unwrap();

      assert_eq!(lanes.writer.get(Table::Users, "a").unwrap(), None);
      assert_eq!(
        lanes.writer.get(Table::Users, "b").unwrap(),
        Some(b"kept".to_vec())
      );
      lanes.finish();
    }

    /// The desktop's core thread runs the engine and the UI's reads: a long group of writes on
    /// another thread (the search index's) never holds its reads up, nor a reader's.
    #[test]
    fn reads_and_groups_of_reads_never_wait_for_another_threads_group() {
      let lanes = Lanes::open();
      lanes.writer.put(Table::Users, "a", b"1").unwrap();
      let reader = lanes.reader();
      let (began, group_began) = mpsc::channel();
      let (end, may_end) = mpsc::channel::<()>();
      let writer = Arc::clone(&lanes.writer);
      let holder = std::thread::spawn(move || {
        write_group(&*writer, || {
          writer.put(Table::Users, "a", b"2")?;
          began.send(()).unwrap();
          may_end.recv().unwrap();
          Ok::<_, StoreError>(())
        })
        .unwrap();
      });
      group_began.recv().unwrap();

      let (read, has_read) = mpsc::channel();
      let (writer, reading) = (Arc::clone(&lanes.writer), Arc::clone(&reader));
      std::thread::spawn(move || {
        let on_writer = read_together(&*writer, || writer.get(Table::Users, "a")).unwrap();
        let on_reader = read_together(&*reading, || reading.get(Table::Users, "a")).unwrap();
        read.send((on_writer, on_reader)).unwrap();
      });
      let (on_writer, on_reader) = has_read
        .recv_timeout(Duration::from_secs(10))
        .expect("the reads waited for the group");
      assert_eq!(
        on_writer,
        Some(b"2".to_vec()),
        "the writer reads the open group's write"
      );
      assert_eq!(
        on_reader,
        Some(b"1".to_vec()),
        "a reader reads what was committed"
      );
      assert!(!lanes.writer.is_awaited());

      end.send(()).unwrap();
      holder.join().unwrap();
      drop(reader);
      lanes.finish();
    }

    /// The app must notice that the extension committed (its MLS state may be newer), also when the
    /// app's own next commit comes before it looks.
    #[test]
    fn another_process_commit_counts_when_an_own_commit_follows_it() {
      let lanes = Lanes::open();
      let extension = || {
        SqlCipherStore::open_without_building(&lanes.path, &lanes.key, SqlCipherLimits::minimal()).unwrap()
      };
      assert_eq!(lanes.writer.write_tally().map(|tally| tally.foreign), Some(0));

      extension().put(Table::Users, "b", b"1").unwrap();
      lanes.writer.put(Table::Users, "a", b"alone").unwrap();
      assert_eq!(
        lanes.writer.write_tally().map(|tally| tally.foreign),
        Some(1),
        "a write outside a group"
      );

      extension().put(Table::Users, "b", b"2").unwrap();
      write_group(&*lanes.writer, || lanes.writer.put(Table::Users, "a", b"grouped")).unwrap();
      assert_eq!(
        lanes.writer.write_tally().map(|tally| tally.foreign),
        Some(2),
        "a group of writes"
      );
      lanes.finish();
    }

    /// The iOS notification extension commits from another process; the app's writer counts it,
    /// and only it: the log purge's checkpoints are no commits.
    #[test]
    fn another_process_commit_counts_and_a_purge_does_not() {
      let lanes = Lanes::open();
      lanes.writer.put(Table::Users, "a", b"1").unwrap();
      lanes.writer.purge_freed().unwrap();
      assert!(lanes.writer.wait_for_purge(Duration::from_secs(10)));
      assert_eq!(lanes.writer.write_tally(), Some(WriteTally::default()));

      let extension =
        SqlCipherStore::open_without_building(&lanes.path, &lanes.key, SqlCipherLimits::minimal()).unwrap();
      extension.put(Table::Users, "b", b"from the extension").unwrap();
      drop(extension);
      assert_eq!(lanes.writer.write_tally().map(|tally| tally.foreign), Some(1));
      assert_eq!(
        lanes.writer.write_tally().map(|tally| tally.foreign),
        Some(1),
        "counted once"
      );

      let reader = lanes.reader();
      let before = reader.snapshot_commit().unwrap();
      lanes.writer.put(Table::Users, "c", b"3").unwrap();
      reader.renew_reads();
      assert!(reader.snapshot_commit().unwrap() > before);
      assert_eq!(
        reader.get(Table::Users, "b").unwrap(),
        Some(b"from the extension".to_vec())
      );
      drop(reader);
      lanes.finish();
    }

    #[test]
    fn the_extension_refuses_a_store_that_needs_a_layout_step_and_leaves_it_untouched() {
      let directory = scratch_dir();
      let path = directory.join("store.db");
      let key = SymmetricKey::generate(&mut OsRng);
      {
        let connection = Connection::open(&path).unwrap();
        keyed(&connection, &key);
        connection.execute_batch(LOG_PRAGMAS).unwrap();
        run_migrations(&connection, &MIGRATIONS[..7]).unwrap();
      }
      let before = std::fs::read(&path).unwrap();

      let opened = SqlCipherStore::open_without_building(
        &path,
        &StaticKeySource::new(key.duplicate()),
        SqlCipherLimits::minimal(),
      );
      assert!(
        matches!(opened, Err(StoreError::LayoutBehind { found: 7, supported }) if supported == SCHEMA_VERSION)
      );
      assert_eq!(std::fs::read(&path).unwrap(), before, "nothing written");
      assert!(matches!(
        SqlCipherStore::open_reader(
          &path,
          &StaticKeySource::new(key.duplicate()),
          SqlCipherLimits::default()
        ),
        Err(StoreError::LayoutBehind { .. })
      ));
      assert!(matches!(
        SqlCipherStore::open_without_building(
          &path,
          &StaticKeySource::new(SymmetricKey::generate(&mut OsRng)),
          SqlCipherLimits::minimal()
        ),
        Err(StoreError::WrongKey)
      ));

      let missing = directory.join("missing.db");
      assert!(
        SqlCipherStore::open_without_building(
          &missing,
          &StaticKeySource::new(key),
          SqlCipherLimits::minimal()
        )
        .is_err()
      );
      assert!(!missing.exists(), "the extension creates no store");
      std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn the_extension_reads_and_writes_a_current_store() {
      let lanes = Lanes::open();
      lanes.writer.put(Table::Users, "a", b"1").unwrap();
      let extension =
        SqlCipherStore::open_without_building(&lanes.path, &lanes.key, SqlCipherLimits::minimal()).unwrap();
      let cache_size: i64 = extension
        .lock()
        .connection
        .query_row("PRAGMA cache_size", [], |row| row.get(0))
        .unwrap();
      assert_eq!(cache_size, -256);
      assert_eq!(extension.get(Table::Users, "a").unwrap(), Some(b"1".to_vec()));
      write_group(&extension, || extension.put(Table::Users, "b", b"2")).unwrap();
      assert_eq!(lanes.writer.get(Table::Users, "b").unwrap(), Some(b"2".to_vec()));
      drop(extension);
      lanes.finish();
    }

    /// Issue #417 / #1684: once a secret is freed, the purge truncates the log, also with readers
    /// beside the writer; a reader's open snapshot holds it back until it ends.
    #[test]
    fn a_purge_after_a_freed_secret_truncates_the_log_once_the_readers_let_it() {
      let lanes = Lanes::open();
      let reader = lanes.reader();
      lanes.writer.put(Table::MlsStorage, "secret", &[9; 8192]).unwrap();
      assert!(lanes.writer.wait_for_purge(Duration::from_secs(10)));
      reader.begin_reads().unwrap();
      assert!(reader.get(Table::MlsStorage, "secret").unwrap().is_some());
      lanes.writer.delete(Table::MlsStorage, "secret").unwrap();
      lanes.writer.purge_freed().unwrap();
      assert!(
        !lanes.writer.wait_for_purge(Duration::from_millis(500)),
        "the reader's snapshot holds the purge back"
      );
      assert!(log_len(&lanes.path) > 0);

      reader.end_reads();
      assert!(lanes.writer.wait_for_purge(Duration::from_secs(10)));
      assert_eq!(log_len(&lanes.path), 0, "the log is truncated");
      assert_eq!(lanes.writer.get(Table::MlsStorage, "secret").unwrap(), None);
      drop(reader);
      lanes.finish();
    }

    /// Issue #2651: the purge's truncation holds SQLite's write lock through its syncs, as long as
    /// the disk takes: seconds on a Windows runner, where the large workspace's enrollment and seed
    /// failed with `database is locked`. A write that begins meanwhile waits for it in the store;
    /// in SQLite it waited the busy timeout, a second, and was refused. A reader of another process
    /// keeps the truncation in SQLite with the lock held, as a slow sync does, until the test lets
    /// it go.
    #[test]
    fn a_write_waits_for_the_purges_truncation_however_long_it_holds_the_lock() {
      let lanes = Lanes::open();
      assert!(lanes.writer.wait_for_purge(Duration::from_secs(10)));
      lanes.writer.put(Table::Users, "a", b"1").unwrap();
      let other_process = lanes.other_connection();
      other_process.execute_batch("BEGIN").unwrap();
      other_process
        .query_row("SELECT count(*) FROM kv", [], |row| row.get::<_, i64>(0))
        .unwrap();
      let purge = Arc::clone(lanes.writer.maybe_purge.as_ref().unwrap());
      let held = purge.hold_next_truncation();
      lanes.writer.purge_freed().unwrap();
      // The waits only bound a test that would fail.
      assert!(held.wait_until_held(Duration::from_secs(10)));
      let probe = lanes.other_connection();
      assert!(
        probe.execute_batch("BEGIN IMMEDIATE").is_err(),
        "the truncation holds SQLite's write lock"
      );

      let writer = Arc::clone(&lanes.writer);
      let write = std::thread::spawn(move || writer.put(Table::Users, "b", b"2"));
      let is_waiting = purge.wait_for_waiting_write(BUSY_TIMEOUT * 10);
      drop(held);
      // Refused after SQLite's busy timeout (`database is locked`) if it waited for the lock there.
      write.join().unwrap().unwrap();
      assert!(is_waiting, "the write waits for the truncation in the store");
      assert_eq!(lanes.writer.get(Table::Users, "b").unwrap(), Some(b"2".to_vec()));
      drop((probe, other_process));
      lanes.finish();
    }

    /// Another connection stays open (the extension's), so SQLite doesn't checkpoint the log when
    /// the store closes: only the purge's last try clears it.
    #[test]
    fn closing_the_store_clears_a_debounced_purge() {
      let lanes = Lanes::open();
      lanes.writer.set_log_purge_limits(LogPurgeLimits {
        debounce: Duration::from_secs(3600),
        max_delay: Duration::from_secs(3600),
      });
      assert!(lanes.writer.wait_for_purge(Duration::from_secs(10)));
      let other = Connection::open(&lanes.path).unwrap();
      lanes.key.database_key().map(|key| keyed(&other, &key)).unwrap();
      other
        .query_row("SELECT count(*) FROM kv", [], |row| row.get::<_, i64>(0))
        .unwrap();
      lanes.writer.put(Table::MlsStorage, "state", &[3; 8192]).unwrap();
      lanes.writer.delete(Table::MlsStorage, "state").unwrap();
      lanes.writer.purge_freed_soon();
      assert!(
        !lanes.writer.wait_for_purge(Duration::from_millis(200)),
        "it waits for the interval"
      );
      assert!(log_len(&lanes.path) > 0);
      let Lanes {
        writer,
        path,
        directory,
        ..
      } = lanes;
      drop(writer);
      assert_eq!(log_len(&path), 0, "closing purged what was due");
      drop(other);
      std::fs::remove_dir_all(&directory).unwrap();
    }

    struct Lanes {
      writer: Arc<SqlCipherStore>,
      key: StaticKeySource,
      path: std::path::PathBuf,
      directory: std::path::PathBuf,
    }

    impl Lanes {
      fn open() -> Self {
        let directory = scratch_dir();
        let path = directory.join("store.db");
        let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
        let writer = Arc::new(SqlCipherStore::open(&path, &key).unwrap());
        writer.publish_commits();
        Self {
          writer,
          key,
          path,
          directory,
        }
      }

      fn reader(&self) -> Arc<SqlCipherStore> {
        Arc::new(SqlCipherStore::open_reader(&self.path, &self.key, SqlCipherLimits::default()).unwrap())
      }

      /// A connection of "another process", which the purge doesn't know of and which never waits
      /// for a lock.
      fn other_connection(&self) -> Connection {
        let connection = Connection::open(&self.path).unwrap();
        self
          .key
          .database_key()
          .map(|key| keyed(&connection, &key))
          .unwrap();
        connection.busy_timeout(Duration::ZERO).unwrap();
        connection
      }

      fn finish(self) {
        drop(self.writer);
        std::fs::remove_dir_all(&self.directory).unwrap();
      }
    }

    fn log_len(path: &std::path::Path) -> u64 {
      std::fs::metadata(path.with_extension("db-wal")).map_or(0, |metadata| metadata.len())
    }
  }

  /// Issue #2609: the app going to the background purges the log only if something secret was
  /// freed since the last purge (#417): what each kind of write leaves pending.
  mod purge_pending {
    use std::time::Duration;

    use super::*;
    use crate::store::tests::{id, message};

    /// Long against a purge of a small test log, which the thread runs at once.
    const PURGED_WITHIN: Duration = Duration::from_secs(10);

    #[test]
    fn a_received_message_leaves_no_purge_pending() {
      let store = Purged::open();
      store
        .upsert_message(&message(id(7), 1, Some(100), None, 1))
        .unwrap();
      store
        .put(Table::SyncState, crate::records::SYNC_KEY, b"100")
        .unwrap();
      store.put(Table::SearchQueue, "7/1", b"").unwrap();
      store.put(Table::Unread, "unread", b"1").unwrap();
      store.put(Table::Conversations, "7", b"newer").unwrap();
      // Not there: frees nothing.
      store.delete(Table::Undecrypted, "7/1").unwrap();
      assert!(!store.purge_freed_if_pending().unwrap());
      store.finish();
    }

    #[test]
    fn a_sent_message_moving_to_its_server_id_leaves_no_purge_pending() {
      let store = Purged::open();
      store.upsert_message(&message(id(7), 1, None, None, 1)).unwrap();
      store.settle();
      let mut sent = message(id(7), 1, Some(100), None, 1);
      sent.is_pinned = true;
      store.upsert_message(&sent).unwrap();
      assert!(!store.purge_freed_if_pending().unwrap());
      store.finish();
    }

    #[test]
    fn a_saved_mls_state_leaves_a_purge_pending() {
      let store = Purged::open();
      store.put(Table::MlsStorage, "epoch", b"secret").unwrap();
      assert_pending_then_purged(&store);
      store.finish();
    }

    #[test]
    fn a_debounced_purge_counts_as_pending() {
      let store = Purged::open();
      // Not due before the look, however long this thread is kept from it.
      store.set_log_purge_limits(LogPurgeLimits {
        debounce: Duration::from_secs(3600),
        ..LogPurgeLimits::default()
      });
      store.purge_freed_soon();
      assert_pending_then_purged(&store);
      store.finish();
    }

    #[test]
    fn a_changed_key_leaves_a_purge_pending() {
      let store = Purged::open();
      store.put(Table::Account, "account", b"new keys").unwrap();
      assert_pending_then_purged(&store);
      store.put(Table::ContentKeys, "7", b"ring").unwrap();
      assert_pending_then_purged(&store);
      store
        .put(Table::SyncState, "wrapped_backup_keys", b"wrapped")
        .unwrap();
      assert_pending_then_purged(&store);
      store.finish();
    }

    #[test]
    fn a_deleted_record_leaves_a_purge_pending() {
      let store = Purged::open();
      store.put(Table::Users, "a", b"someone").unwrap();
      store.settle();
      store.delete(Table::Users, "a").unwrap();
      assert_pending_then_purged(&store);
      store.finish();
    }

    #[test]
    fn deleted_messages_leave_a_purge_pending() {
      let store = Purged::open();
      store
        .upsert_message(&message(id(7), 1, Some(100), None, 1))
        .unwrap();
      store
        .upsert_message(&message(id(7), 2, Some(101), None, 2))
        .unwrap();
      store.settle();
      store
        .delete_message(id(7), ClientMessageId::from_bytes([1; 16]))
        .unwrap();
      assert_pending_then_purged(&store);
      store.delete_messages(id(7)).unwrap();
      assert_pending_then_purged(&store);
      store.finish();
    }

    #[test]
    fn a_replaced_content_leaves_a_purge_pending() {
      let store = Purged::open();
      store
        .upsert_message(&message(id(7), 1, Some(100), None, 1))
        .unwrap();
      store.settle();
      let mut emptied = message(id(7), 1, Some(100), None, 1);
      emptied.content = crate::store::MessageContent::Unknown;
      store.upsert_message(&emptied).unwrap();
      assert_pending_then_purged(&store);
      store.finish();
    }

    /// A key package that a welcome consumed is deleted and purged at once
    /// (`client::key_packages`); the purge stays pending until it ran. An open transaction keeps
    /// the purge thread waiting meanwhile: without it the thread may be done before the look
    /// (issue #2760).
    #[test]
    fn a_consumed_key_package_leaves_a_purge_pending_until_purged() {
      let store = Purged::open();
      store.consume_key_package();
      let (purge, open) = store.keep_purge_waiting();
      store.purge_freed().unwrap();
      assert!(store.purge_freed_if_pending().unwrap(), "a purge is pending");
      assert!(log_len(&store.path) > 0, "the deleted key's page is in the log");

      purge.transaction_ended(open);
      assert!(store.wait_for_purge(PURGED_WITHIN));
      assert_eq!(log_len(&store.path), 0, "the purge truncated the log");
      assert!(!store.purge_freed_if_pending().unwrap());
      store.finish();
    }

    /// Issue #2760: the purge thread done before anybody looks. Nothing is pending then because
    /// the log is truncated already, not because the purge was lost.
    #[test]
    fn a_purge_that_ran_before_the_look_truncated_the_log() {
      let store = Purged::open();
      store.consume_key_package();
      assert!(log_len(&store.path) > 0, "the deleted key's page is in the log");
      store.purge_freed().unwrap();
      assert!(store.wait_for_purge(PURGED_WITHIN));
      assert!(!store.purge_freed_if_pending().unwrap());
      assert_eq!(log_len(&store.path), 0, "the purge truncated the log");
      store.finish();
    }

    /// Issue #2760: a purge asked for before the deletion committed (the one every open asks for,
    /// say) tries while the group is open, overdue at once. It may not count as the deletion's.
    #[test]
    fn a_purge_that_tries_before_the_commit_stays_pending_for_it() {
      let store = Purged::open();
      store.put(Table::MlsStorage, "key_package", b"private").unwrap();
      store.settle();
      store.set_log_purge_limits(LogPurgeLimits {
        debounce: Duration::ZERO,
        max_delay: Duration::ZERO,
      });
      let purge = Arc::clone(store.maybe_purge.as_ref().unwrap());
      store.begin_writes().unwrap();
      store.delete(Table::MlsStorage, "key_package").unwrap();
      let tries = purge.failed_tries();
      store.purge_freed().unwrap();
      assert!(
        purge.wait_for_failed_try(tries, PURGED_WITHIN),
        "the purge tries beside the open group"
      );
      store.end_writes().unwrap();

      assert!(store.wait_for_purge(PURGED_WITHIN));
      assert_eq!(log_len(&store.path), 0, "the purge covers the commit");
      assert!(!store.purge_freed_if_pending().unwrap());
      store.finish();
    }

    /// Review of #2609: another process (the iOS notification extension) writing the same file
    /// marks what it frees in its own memory. Its commit leaves a purge pending here; this
    /// process's own purges (checkpoints by another connection, too) don't.
    #[test]
    fn another_process_commit_leaves_a_purge_pending() {
      let store = Purged::open();
      let extension =
        SqlCipherStore::open_without_building(&store.path, &store.key, SqlCipherLimits::minimal()).unwrap();
      extension.put(Table::MlsStorage, "epoch", b"secret").unwrap();
      assert!(store.purge_freed_if_pending().unwrap(), "the extension's commit");
      assert!(store.wait_for_purge(PURGED_WITHIN));
      assert!(!store.purge_freed_if_pending().unwrap(), "seen and purged");

      // A received message in the extension counts too: this process can't tell what it freed.
      extension
        .put(Table::SyncState, crate::records::SYNC_KEY, b"101")
        .unwrap();
      drop(extension);
      assert!(store.purge_freed_if_pending().unwrap());
      store.settle();
      store.finish();
    }

    /// What `stop()` skips is a truncation, never a commit: the files as a kill leaves them right
    /// after it hold every write (issue #2609).
    #[test]
    fn a_kill_after_a_skipped_purge_keeps_every_commit() {
      let store = Purged::open();
      store
        .upsert_message(&message(id(7), 1, Some(100), None, 1))
        .unwrap();
      store
        .put(Table::SyncState, crate::records::SYNC_KEY, b"100")
        .unwrap();
      assert!(!store.purge_freed_if_pending().unwrap());
      assert!(log_len(&store.path) > 0, "the commits wait in the log");

      let copy = scratch_dir();
      for suffix in ["db", "db-wal"] {
        std::fs::copy(
          store.path.with_extension(suffix),
          copy.join("store").with_extension(suffix),
        )
        .unwrap();
      }
      let reopened = SqlCipherStore::open(&copy.join("store.db"), &store.key).unwrap();
      assert_eq!(
        reopened.get(Table::SyncState, crate::records::SYNC_KEY).unwrap(),
        Some(b"100".to_vec())
      );
      assert!(
        reopened
          .message(id(7), ClientMessageId::from_bytes([1; 16]))
          .unwrap()
          .is_some()
      );
      drop(reopened);
      std::fs::remove_dir_all(&copy).unwrap();
      store.finish();
    }

    /// A SQLCipher store on disk, whose first purge (on opening) ran.
    struct Purged {
      store: SqlCipherStore,
      key: StaticKeySource,
      path: std::path::PathBuf,
      directory: std::path::PathBuf,
    }

    impl Purged {
      fn open() -> Self {
        let directory = scratch_dir();
        let path = directory.join("store.db");
        let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
        let store = SqlCipherStore::open(&path, &key).unwrap();
        let purged = Self {
          store,
          key,
          path,
          directory,
        };
        purged.settle();
        purged
      }

      /// Purges what is pending, as a stop does, and waits for it.
      fn settle(&self) {
        self.store.purge_freed_if_pending().unwrap();
        assert!(self.store.wait_for_purge(PURGED_WITHIN));
        assert!(
          !self.store.purge_freed_if_pending().unwrap(),
          "nothing pending after a purge"
        );
      }

      /// Writes a key package's private part and deletes it again: its page is in the log, and
      /// nobody asked for the purge yet.
      fn consume_key_package(&self) {
        self
          .store
          .put(Table::MlsStorage, "key_package", b"private")
          .unwrap();
        self.settle();
        self.store.delete(Table::MlsStorage, "key_package").unwrap();
      }

      /// Keeps the purges asked for from now on waiting, as a read thread's open transaction
      /// does, until it is reported ended.
      fn keep_purge_waiting(&self) -> (Arc<LogPurge>, Ticket) {
        self.store.set_log_purge_limits(LogPurgeLimits {
          max_delay: Duration::from_secs(3600),
          ..LogPurgeLimits::default()
        });
        let purge = Arc::clone(self.store.maybe_purge.as_ref().unwrap());
        let open = purge.transaction_began();
        (purge, open)
      }

      fn finish(self) {
        drop(self.store);
        std::fs::remove_dir_all(&self.directory).unwrap();
      }
    }

    impl std::ops::Deref for Purged {
      type Target = SqlCipherStore;

      fn deref(&self) -> &SqlCipherStore {
        &self.store
      }
    }

    /// For a write that asked for no purge of its own, or only a debounced one: after
    /// [`LocalStore::purge_freed`] the purge thread may be done before the look (issue #2760).
    fn assert_pending_then_purged(store: &Purged) {
      assert!(store.purge_freed_if_pending().unwrap(), "a purge is pending");
      assert!(store.wait_for_purge(PURGED_WITHIN));
      assert_eq!(log_len(&store.path), 0, "the purge truncated the log");
      assert!(
        !store.purge_freed_if_pending().unwrap(),
        "nothing pending after the purge"
      );
    }

    fn log_len(path: &std::path::Path) -> u64 {
      std::fs::metadata(path.with_extension("db-wal")).map_or(0, |metadata| metadata.len())
    }
  }

  mod row_flags {
    use std::sync::Arc;

    use super::*;
    use crate::store::tests::{id, message};
    use crate::store::{MessageContent, RulesRevision, decoded_rows};

    /// A text counts; it mentions the user when it holds the keyword.
    pub(super) struct Keyword {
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

    pub(super) fn keyword(word: &'static str, revision: i64) -> Arc<Keyword> {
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
