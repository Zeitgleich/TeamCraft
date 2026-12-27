//! [`LocalStore`] over a plain record database, encrypted record by record (e2ee.md §9.1).
//!
//! For platforms without SQLCipher: the browser (IndexedDB) and the mobile apps (plain SQLite; the
//! Android NDK has no libcrypto for SQLCipher). Every record is sealed by
//! `teamcraft-crypto::local_store` under a pseudorandom lookup ID.
//!
//! Records are read when they are asked for, not when the store opens (issue #155): an entry by its
//! lookup ID, a table's entries through its key directory, a conversation's messages through its
//! message index, a page of its feed with the reactions and replies of its rows through the feed
//! and relations indexes. All are kept in the store's catalog ([`super::sealed_catalog`]), sealed
//! like every other record. What was read last stays decrypted in bounded caches
//! ([`SealedStoreLimits`]); a page of messages costs that page, not the conversation, and opening
//! costs nothing that grows with the history. A store written before the catalog existed builds it
//! once when it is opened, in batches, and goes on where it stopped when that is interrupted. A
//! backend that must not hold up its thread takes the batches one at a time
//! ([`SealedStore::step_catalog_build`], the browser's).
//!
//! Writes go to the backend right away and update the caches. A backend that collects writes may
//! seal a record only when it writes it ([`RecordBackend::put_lazy`]), so a record rewritten before
//! then is sealed once (issue #326). The catalog nodes a group of writes changed are sealed once,
//! when the group ends; every write outside a group is a group of its own, so a message and its
//! place in the index reach the disk together.
//!
//! When the disk may no longer hold what the caches do (a group of writes rolled back, or another
//! process committed: the iOS notification extension) the caches are dropped and read again; it is
//! checked once a group of writes holds the database's write lock, and reads that walk several
//! catalog nodes see one snapshot ([`RecordBackend::begin_read`]). A group of writes belongs to the
//! thread that opened it: on the one connection another thread would see the group's uncommitted
//! records and could write into it, so every other thread waits until it ended. Groups are
//! synchronous and never stay open across a network request. The catalog is derived data: a
//! node that is damaged or disagrees with the records makes the store build it again (a new
//! generation) instead of failing, and the read or write is tried once more. The
//! entries a rolled-back group deleted are remembered ([`LocalStore::lost_deletes`]) for a backend
//! that kept them ([`RecordBackend::write_tally`] `None`, the browser's): a caller that writes its
//! state again (the MLS state) deletes them again.

use std::collections::{BTreeSet, HashMap};
use std::ops::Bound;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId as ThreadIdStd};

use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use teamcraft_crypto::local_store::LOOKUP_ID_LEN;
use teamcraft_crypto::local_store::{LocalStoreKeys, LookupId};
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_proto::{Base64Bytes, ClientMessageId, ConversationId, MessageId, ThreadId, UserId};
use zeroize::Zeroizing;

use super::commit_journal::{CommitJournal, CommitStamp, Replay, WriteSet};
use super::lru::Lru;
use super::sealed_catalog::{
  CATALOG_TABLE, CATALOG_VERSION, CatalogState, DIRECTORY_KIND, FEED_KIND, FEED_VERSION_KIND, MESSAGES_KIND,
  META_KEY, MessageEntry, MessageKey, NodeCache, NodeChange, RELATIONS_KIND, Relation, RelationKey,
  ScopedNodes, WORDS_KIND, decode, encode, encode_node, generation_prefix, is_current_node, messages_scope,
};
use super::sealed_index::{self, Direction};
use super::word_filter::{WordFilter, WordProbe};
use super::{
  Attached, AttachedRange, FeedChange, FeedSide, FeedVersion, LocalStore, MessageEdge, MessageFilter,
  MessageOrder, MessageSlot, ReadThrough, StoreError, StoredMessage, Table, UserLink, WriteTally,
};
use crate::push_preview::ShownMessage;
use crate::timing::Mark;

const ENTRY_NAMESPACE: &str = "entry";
const MESSAGE_NAMESPACE: &str = "message";
/// Records decrypted per batch while an old store's catalog is built: one group of writes each.
/// Each batch rewrites the index nodes it touched, about one per conversation, so larger batches
/// build faster: 100,000 messages in 300 conversations took 10 s at 512, 2.6 s at 4,096 and 1.3 s
/// at 16,384 (#1509, release, desktop). 4,096 keeps a batch's records to a few MiB on phones.
pub(crate) const CATALOG_BATCH: usize = 4096;
/// Entries of an index checked against their records for the edge of a conversation; all of them
/// failing means the catalog is built again anyway.
const EDGE_CANDIDATES: usize = 8;

/// The encrypted store over a record backend; see the module docs.
pub struct SealedStore<B> {
  backend: B,
  /// Shared with the seals a backend runs later ([`LazySeal`]).
  keys: Arc<LocalStoreKeys>,
  state: Mutex<State<B>>,
  /// Told when [`State::maybe_group_owner`] became free.
  group_ended: Condvar,
  entries: Mutex<EntryLog>,
}

/// How much a [`SealedStore`] keeps decrypted, in bytes (issue #1125: a count of messages says
/// little when messages differ a hundredfold in length). Each cache drops what was used least
/// recently first; nothing else grows with the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SealedStoreLimits {
  /// Decrypted entry values (MLS state, members, settings), in bytes.
  pub max_entry_bytes: usize,
  /// Decoded messages ([`StoredMessage::footprint_bytes`]): about 1 KB for a message of ordinary
  /// length.
  pub max_message_bytes: usize,
  /// Index roots, and index pages, of each of the four indexes, each of the eight caches up to
  /// this size (a page holds up to 256 entries of about 80 bytes).
  pub max_index_node_bytes: usize,
}

/// The caches, the catalog's nodes and the open group, under one lock.
struct State<B> {
  /// Entry values by table and key; `None` caches that there is none.
  values: Lru<(Table, String), Option<Zeroizing<Vec<u8>>>>,
  messages: Lru<(ConversationId, [u8; 16]), StoredMessage>,
  message_nodes: NodeCache<MessageKey, MessageEntry>,
  directory_nodes: NodeCache<String, ()>,
  feed_nodes: NodeCache<MessageKey, ()>,
  relation_nodes: NodeCache<RelationKey, ()>,
  /// The word index of each conversation, where the catalog has them ([`CatalogState::has_words`]).
  word_nodes: NodeCache<MessageKey, WordFilter>,
  /// Writes per conversation since the caches were last dropped ([`LocalStore::message_revision`]).
  revisions: HashMap<ConversationId, u64>,
  /// The catalog's [`FeedVersion`] counts as read or written, by conversation; none on disk is zero.
  feed_versions: HashMap<ConversationId, FeedVersion>,
  /// Raised whenever the caches are dropped: part of every revision.
  epoch: u64,
  depth: u32,
  /// Threads waiting in [`SealedStore::lock`] for another thread's group of writes to end: that
  /// thread ends its group early where it can ([`LocalStore::is_awaited`]), and the next group
  /// starts after them (issue #1466).
  awaiting: u32,
  /// Depth of the read group of [`LocalStore::begin_reads`]: one snapshot of the disk for many
  /// reads, held by [`Self::maybe_group_owner`] like a group of writes, without the write lock.
  read_depth: u32,
  /// The thread whose group of writes is open; every other thread waits in [`SealedStore::lock`].
  maybe_group_owner: Option<ThreadIdStd>,
  /// When the open group of writes began, while the store is timed (`timing`).
  maybe_group_started: Option<Mark>,
  /// The backend's tally when last looked at: a change means the disk moved under the caches.
  maybe_tally: Option<WriteTally>,
  /// The catalog's current generation and whether it is complete; `None`: never started.
  maybe_catalog: Option<CatalogState>,
  /// A catalog node turned out damaged, or the catalog disagreed with the records: it is built
  /// again once no group of writes is open.
  is_catalog_damaged: bool,
  /// The catalog is being built: damage found meanwhile fails the build instead of starting another.
  is_building: bool,
  /// Builds the catalog again; `None` in a process that may not build it
  /// ([`SealedStore::open_backend_without_building`]). A pointer set only where the store is opened
  /// to build, so the service worker's bundle doesn't carry the build.
  maybe_rebuild: Option<Rebuild<B>>,
  /// How this store takes part in a [`CommitJournal`], if it does.
  maybe_journal: Option<(Arc<CommitJournal>, JournalRole)>,
  /// What the open group of writes changed, while this store publishes its commits.
  maybe_written: Option<WriteSet>,
  /// The number of the last commit this store made, or found when its last group began.
  last_commit: u64,
}

/// A sealed store's part in a [`CommitJournal`] (issue #1476).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JournalRole {
  /// The app's writing connection: stages what each group of writes changed.
  Publishes,
  /// A reading connection: drops what the commits since `seen` changed.
  Follows { seen: u64 },
}

/// See [`State::maybe_rebuild`].
type Rebuild<B> = fn(&SealedStore<B>) -> Result<(), StoreError>;

/// The entries the open group of writes touched, and deletes the backend rolled back.
#[derive(Default)]
struct EntryLog {
  depth: u32,
  /// Entries written (`false`) or deleted (`true`) in the open group.
  in_group: Vec<(Table, String, bool)>,
  /// Entries deleted in groups the backend rolled back ([`LocalStore::lost_deletes`]).
  lost_deletes: BTreeSet<(Table, String)>,
}

/// Seals one record when called (again, if a seal failed).
pub type LazySeal = Box<dyn Fn() -> Result<Vec<u8>, StoreError>>;

/// Where sealed records are kept: opaque IDs and opaque bytes.
pub trait RecordBackend {
  fn put_record(&self, id: &LookupId, sealed: &[u8]) -> Result<(), StoreError>;
  fn delete_record(&self, id: &LookupId) -> Result<(), StoreError>;
  /// The record's latest bytes, including a write not on disk yet.
  fn get_record(&self, id: &LookupId) -> Result<Option<Vec<u8>>, StoreError>;
  /// Up to `limit` records after `maybe_after` in ID order: an old store's catalog is built by
  /// walking them once.
  fn records_after(
    &self,
    maybe_after: Option<&LookupId>,
    limit: usize,
  ) -> Result<Vec<(LookupId, Vec<u8>)>, StoreError>;

  /// How many records the backend holds: entries, messages and the catalog's nodes (the move to
  /// SQLCipher checks it walked them all). The default walks them; backends that know it say so.
  fn record_count(&self) -> Result<u64, StoreError> {
    let mut count = 0u64;
    let mut maybe_after = None;
    loop {
      let batch = self.records_after(maybe_after.as_ref(), CATALOG_BATCH)?;
      let Some((last, _)) = batch.last() else {
        return Ok(count);
      };
      maybe_after = Some(*last);
      count += batch.len() as u64;
    }
  }

  /// Whether the catalog keeps an index of word prefixes for search ([`LocalStore::word_candidates`],
  /// issue #1833): only where no tantivy index does that job, the browser.
  fn indexes_words(&self) -> bool {
    false
  }

  /// See [`LocalStore::purge_freed`]; backends without such files do nothing.
  fn purge_freed(&self) -> Result<(), StoreError> {
    Ok(())
  }

  /// See [`LocalStore::purge_freed_soon`].
  fn purge_freed_soon(&self) {}

  /// A write of the open group of writes freed a secret: the next
  /// [`Self::purge_freed_if_pending`] purges. Backends that don't track it keep the default.
  fn note_freed(&self) {}

  /// See [`LocalStore::purge_freed_if_pending`]; the default always purges.
  fn purge_freed_if_pending(&self) -> Result<bool, StoreError> {
    self.purge_freed().map(|()| true)
  }

  /// See [`LocalStore::wait_for_purge`].
  fn wait_for_purge(&self, max_wait: std::time::Duration) -> bool {
    let _ = max_wait;
    true
  }

  /// Called before a group of writes begins, before any lock of the store is taken: a backend may
  /// hold it back here (an overdue purge of the log, issue #1684).
  fn before_writes(&self) {}

  /// Whether [`Self::before_writes`] would hold this thread's group back now.
  fn holds_writes(&self) -> bool {
    false
  }

  /// Puts the record `seal` makes, about `size_hint` bytes. A backend that collects writes may
  /// call `seal` only when it writes the record, and not at all when a newer write of the same
  /// record comes first. Writes keep their order either way.
  fn put_lazy(&self, id: &LookupId, size_hint: usize, seal: LazySeal) -> Result<(), StoreError> {
    let _ = size_hint;
    let sealed = seal()?;
    self.put_record(id, &sealed)
  }

  /// Starts a read that sees one snapshot of the records until [`Self::end_read`], outside a group of
  /// writes; backends with one writer keep the default.
  fn begin_read(&self) -> Result<(), StoreError> {
    Ok(())
  }
  /// Ends the read [`Self::begin_read`] started.
  fn end_read(&self) {}

  /// [`LocalStore::begin_writes`] for the records.
  fn begin_writes(&self) -> Result<(), StoreError> {
    Ok(())
  }
  /// [`LocalStore::end_writes`] for the records.
  fn end_writes(&self) -> Result<(), StoreError> {
    Ok(())
  }
  /// Makes the open group fail when it ends, if the backend can undo it: a step of the group failed
  /// without a write failing (a record that didn't decode).
  fn fail_group(&self) {}
  /// [`LocalStore::write_soon`] for the records.
  fn write_soon(&self) {}
  /// [`LocalStore::write_tally`] for the records. `None`: the backend keeps every write it took
  /// and has no other writer.
  fn write_tally(&self) -> Option<WriteTally> {
    None
  }
  /// [`LocalStore::recent_write_tally`] for the records.
  fn recent_write_tally(&self) -> Option<WriteTally> {
    self.write_tally()
  }
  /// Numbers the commit of the outermost group of writes, which is about to end
  /// ([`CommitJournal`]). `None`: the group won't commit, or the backend numbers no commits.
  fn stage_commit(&self) -> Option<CommitStamp> {
    None
  }
  /// The number of the last commit as this connection sees it (its snapshot, inside a read).
  fn commit_stamp(&self) -> Option<CommitStamp> {
    None
  }
}

/// What a sealed record holds: the plaintext name next to the value, so a record names what it is
/// (the catalog of an old store is built from them).
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Record {
  Entry {
    table: String,
    key: String,
    value: Base64Bytes,
  },
  Message {
    message: Box<StoredMessage>,
  },
}

/// [`Record`] as reading an entry takes it: the record of a message is refused without reading the
/// message, so a reader of entries alone (the browser's service worker) carries no reader of every
/// kind of message (#1452).
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum EntryRecord {
  Entry {
    table: String,
    key: String,
    value: Base64Bytes,
  },
  Message,
}

/// [`Record`] as a notification reads a message ([`ShownMessage`]).
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ShownRecord {
  Entry,
  Message { message: ShownMessage },
}

/// A record as the move to SQLCipher reads it ([`SealedStore::opened_records_after`]).
#[cfg(any(
  all(feature = "sqlcipher", feature = "sealed-sqlite", not(target_arch = "wasm32")),
  all(feature = "web-sqlite", target_arch = "wasm32")
))]
pub(crate) enum OpenedRecord {
  /// An entry of a table, or of the catalog (`_catalog`, which isn't a [`Table`]).
  Entry {
    table: String,
    key: String,
    value: Zeroizing<Vec<u8>>,
  },
  Message(Box<StoredMessage>),
  /// Doesn't open with the key: damaged, or the key is wrong.
  Unopened,
}

/// Where a step of the catalog build left off ([`SealedStore::build_catalog`]).
#[derive(Debug, PartialEq, Eq)]
enum BuildProgress {
  Complete,
  /// Stopped after the batches it was allowed (tests interrupt a build this way).
  Interrupted,
}

/// A catalog build under way, one batch per [`SealedStore::step_catalog_build`].
pub(crate) struct CatalogBuild {
  generation: u64,
  maybe_after: Option<LookupId>,
  /// Went on with a build that was interrupted: no record of this run says anything about the key.
  is_resumed: bool,
  /// Damage to the catalog found on the way may start it over, once.
  may_start_over: bool,
  opened: usize,
  skipped: usize,
  batches: usize,
}

/// What one batch of a [`CatalogBuild`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BuildStep {
  /// More to do. Written, unless the backend still holds it back.
  Advanced,
  Complete,
}

impl CatalogBuild {
  /// How far the build is, 0 to 99. Records are walked in ID order and their IDs are pseudorandom,
  /// so the place in the ID space says how far: no count needed, it never moves back while the
  /// build adds its own records, and a build that goes on after a reload goes on from there.
  #[cfg_attr(not(any(target_arch = "wasm32", test)), allow(dead_code))]
  pub(crate) fn percent(&self) -> u8 {
    self.maybe_after.as_ref().map_or(0, |after| {
      let place = u32::from(u16::from_be_bytes([after.0[0], after.0[1]]));
      // At most 99: 65535 * 100 / 65536. The last batch is followed by `Complete`.
      u8::try_from(place * 100 / 65_536).unwrap_or(99)
    })
  }
}

impl Default for SealedStoreLimits {
  /// About 28 MiB at most (8 of entries, 4 of messages, 16 of index nodes, which a store of
  /// ordinary messages doesn't fill): enough for the MLS state and the open conversations of a large
  /// workspace (docs/performance.md, "Local store").
  fn default() -> Self {
    Self {
      max_entry_bytes: 8 * 1024 * 1024,
      max_message_bytes: 4 * 1024 * 1024,
      max_index_node_bytes: 2 * 1024 * 1024,
    }
  }
}

impl SealedStoreLimits {
  /// For a process that reads a few records and exits under a tight memory limit: the iOS
  /// notification extension (about 24 MB for everything).
  pub fn minimal() -> Self {
    Self {
      max_entry_bytes: 512 * 1024,
      max_message_bytes: 128 * 1024,
      max_index_node_bytes: 128 * 1024,
    }
  }
}

// Constructed by the IndexedDB and SQLite backends, which not every build has.
#[cfg_attr(
  not(any(feature = "sealed-sqlite", target_arch = "wasm32", test)),
  allow(dead_code)
)]
impl<B: RecordBackend> SealedStore<B> {
  /// Opens the store over `backend` without reading its records. A store without a complete
  /// catalog builds it first ([`Self::build_catalog`]). A key that opens no record is
  /// [`StoreError::WrongKey`]; a record that doesn't open with a key that opens others is
  /// [`StoreError::Corrupt`], when it is read.
  // The browser's store takes the build a batch at a time instead.
  #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
  pub(crate) fn open_backend(
    backend: B,
    database_key: &SymmetricKey,
    limits: SealedStoreLimits,
  ) -> Result<Self, StoreError> {
    let _step = crate::timing::step("store_open");
    let store = Self::open_backend_to_build(backend, database_key, limits)?;
    store.build_catalog(None)?;
    Ok(store)
  }

  /// [`Self::open_backend`] for a caller that runs the build itself
  /// ([`Self::start_catalog_build`]) and uses the store only once that is done.
  pub(crate) fn open_backend_to_build(
    backend: B,
    database_key: &SymmetricKey,
    limits: SealedStoreLimits,
  ) -> Result<Self, StoreError> {
    let store = Self::unbuilt(backend, database_key, limits)?;
    store.lock().maybe_rebuild = Some(Self::rebuild_catalog);
    Ok(store)
  }

  /// Opens the store without ever building its catalog: for a process that doesn't own the store
  /// (the browser's service worker) or must stay small (the iOS notification extension). It keeps
  /// the current generation up to date as it writes, so the owner's interrupted build misses
  /// nothing. A catalog that isn't complete lists less: a message it lacks is fetched instead. With
  /// no catalog yet it writes none: the owner's build reads every record anyway.
  pub(crate) fn open_backend_without_building(
    backend: B,
    database_key: &SymmetricKey,
    limits: SealedStoreLimits,
  ) -> Result<Self, StoreError> {
    let store = Self::unbuilt(backend, database_key, limits)?;
    let maybe_catalog = store.read_catalog_state()?;
    store.lock().set_catalog(maybe_catalog);
    Ok(store)
  }

  /// The store before its catalog is checked: tests interrupt the build.
  fn unbuilt(backend: B, database_key: &SymmetricKey, limits: SealedStoreLimits) -> Result<Self, StoreError> {
    let maybe_tally = backend.write_tally();
    Ok(Self {
      backend,
      keys: Arc::new(LocalStoreKeys::derive(database_key)),
      state: Mutex::new(State {
        values: Lru::new(limits.max_entry_bytes),
        messages: Lru::new(limits.max_message_bytes),
        message_nodes: NodeCache::new(MESSAGES_KIND, limits.max_index_node_bytes),
        directory_nodes: NodeCache::new(DIRECTORY_KIND, limits.max_index_node_bytes),
        feed_nodes: NodeCache::new(FEED_KIND, limits.max_index_node_bytes),
        relation_nodes: NodeCache::new(RELATIONS_KIND, limits.max_index_node_bytes),
        word_nodes: NodeCache::new(WORDS_KIND, limits.max_index_node_bytes),
        revisions: HashMap::new(),
        feed_versions: HashMap::new(),
        epoch: 0,
        depth: 0,
        awaiting: 0,
        read_depth: 0,
        maybe_group_owner: None,
        maybe_group_started: None,
        maybe_tally,
        maybe_catalog: None,
        is_catalog_damaged: false,
        is_building: false,
        maybe_rebuild: None,
        maybe_journal: None,
        maybe_written: None,
        last_commit: 0,
      }),
      group_ended: Condvar::new(),
      entries: Mutex::default(),
    })
  }

  #[cfg(any(target_arch = "wasm32", feature = "sealed-sqlite"))]
  pub(crate) fn backend(&self) -> &B {
    &self.backend
  }

  /// Stages what each group of writes changes in `journal`, for this database's reading
  /// connections ([`Self::follow_commits`]). The app's writing connection; one per journal.
  pub fn publish_commits(&self, journal: Arc<CommitJournal>) {
    let mut state = self.lock();
    if let Some(stamp) = self.backend.commit_stamp() {
      state.last_commit = stamp.sequence;
    }
    state.maybe_journal = Some((journal, JournalRole::Publishes));
  }

  /// Follows the commits `journal` stages: another connection's commit drops only what it changed
  /// from this store's caches, and a commit the journal doesn't know drops everything. For a
  /// connection that only reads.
  pub fn follow_commits(&self, journal: Arc<CommitJournal>) {
    let mut state = self.lock();
    let seen = self.backend.commit_stamp().map_or(0, |stamp| stamp.sequence);
    state.maybe_journal = Some((journal, JournalRole::Follows { seen }));
    state.last_commit = seen;
  }

  /// A reader catches up with the writer: inside a group of reads it takes a new snapshot, and
  /// either way its caches follow the commits since the last look. What this thread wrote through
  /// the writer is seen from here on.
  pub fn renew_reads(&self) {
    let mut state = self.lock();
    if state.depth == 0 && state.read_depth > 0 {
      self.backend.end_read();
      if let Err(error) = self.backend.begin_read() {
        // The next read begins one by itself and reports a broken connection.
        tracing::warn!(%error, "could not take a new snapshot of the local store");
      }
    }
    if state.depth == 0 {
      self.follow_disk(&mut state);
    }
  }

  /// Numbers the commit of the group that ends and stages what it changed, if this store publishes
  /// its commits.
  /// Every commit is numbered, also of a store that publishes nothing (the notification
  /// extension): a reader must tell that something it wasn't told of was committed.
  fn stage_commit(&self, state: &mut State<B>) -> Option<(Arc<CommitJournal>, CommitStamp)> {
    let maybe_written = state.maybe_written.take();
    let stamp = self.backend.stage_commit()?;
    let (Some(written), Some((journal, JournalRole::Publishes))) = (maybe_written, &state.maybe_journal)
    else {
      return None;
    };
    let journal = Arc::clone(journal);
    journal.stage(stamp, written);
    Some((journal, stamp))
  }

  /// Builds the catalog of a store written before it, or before what this version's catalog holds,
  /// or goes on with a build that was interrupted (issue #155). Damage to a catalog found on the way
  /// starts it over under a new generation: it is derived data, so it never makes the store
  /// unreadable. At most `maybe_batches` batches (tests).
  #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
  fn build_catalog(&self, maybe_batches: Option<usize>) -> Result<BuildProgress, StoreError> {
    let _step = crate::timing::step("catalog_build");
    match self.start_catalog_build()? {
      Some(mut build) => self.run_build(&mut build, maybe_batches),
      None => Ok(BuildProgress::Complete),
    }
  }

  /// The build this store needs, if any: a new one, or the one that was interrupted. Run it with
  /// [`Self::step_catalog_build`] until it is complete, before anything else uses the store.
  pub(crate) fn start_catalog_build(&self) -> Result<Option<CatalogBuild>, StoreError> {
    let has_words = self.backend.indexes_words();
    let (generation, maybe_after) = match self.read_catalog_state()? {
      Some(complete) if complete.is_complete_for(has_words) => {
        self.lock().set_catalog(Some(complete));
        return Ok(None);
      },
      Some(CatalogState::Building {
        generation,
        maybe_after,
        version,
        has_words: was_with_words,
      }) if version == CATALOG_VERSION && was_with_words == has_words => {
        match maybe_after.as_deref().map(parse_id) {
          Some(None) => (new_generation(), None),
          Some(Some(after)) => (generation, Some(after)),
          None => (generation, None),
        }
      },
      // None, or a catalog of another version or without the word indexes: its nodes go with the
      // build.
      Some(_) | None => (new_generation(), None),
    };
    Ok(Some(self.begin_build(generation, maybe_after, true)))
  }

  /// Decrypts and notes the next batch of records: one group of writes, which saves how far the
  /// build got, so what is written is always a build that can go on from there. Every record is
  /// noted once, and a build that is killed goes on after its last batch.
  pub(crate) fn step_catalog_build(&self, build: &mut CatalogBuild) -> Result<BuildStep, StoreError> {
    self.step_catalog_build_of(build, CATALOG_BATCH)
  }

  /// [`Self::step_catalog_build`] with a batch of at most `max_records` records: a host whose only
  /// thread is the UI's keeps each group of writes short and hands the thread back in between
  /// (issue #2397).
  pub(crate) fn step_catalog_build_of(
    &self,
    build: &mut CatalogBuild,
    max_records: usize,
  ) -> Result<BuildStep, StoreError> {
    match self.build_batch(build, max_records.clamp(1, CATALOG_BATCH)) {
      Ok(BuildStep::Complete) => {
        self.lock().is_building = false;
        Ok(BuildStep::Complete)
      },
      Ok(BuildStep::Advanced) => Ok(BuildStep::Advanced),
      Err(StoreError::Corrupt(reason)) if build.may_start_over && self.take_catalog_damage() => {
        tracing::warn!(%reason, "the local store's catalog is damaged; building it again");
        *build = self.begin_build(new_generation(), None, false);
        Ok(BuildStep::Advanced)
      },
      Err(error) => {
        self.lock().is_building = false;
        Err(error)
      },
    }
  }

  /// Whether `build` has records left to go through: the step that read the last ones is the one
  /// a host reports progress after ([`crate::store::browser`]'s stepped build).
  #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
  pub(crate) fn has_more_to_build(&self, build: &CatalogBuild) -> Result<bool, StoreError> {
    Ok(
      !self
        .backend
        .records_after(build.maybe_after.as_ref(), 1)?
        .is_empty(),
    )
  }

  /// Builds the catalog again under a new generation: it was found damaged while the store is open.
  fn rebuild_catalog(&self) -> Result<(), StoreError> {
    let _step = crate::timing::step("catalog_rebuild");
    tracing::warn!("the local store's catalog disagrees with its records; building it again");
    self.lock().forget_all();
    let mut build = self.begin_build(new_generation(), None, false);
    self.run_build(&mut build, None).map(|_| ())
  }

  /// Runs `build` here and now, at most `maybe_batches` batches (tests).
  fn run_build(
    &self,
    build: &mut CatalogBuild,
    maybe_batches: Option<usize>,
  ) -> Result<BuildProgress, StoreError> {
    let mut batches = 0usize;
    loop {
      if maybe_batches.is_some_and(|allowed| batches == allowed) {
        self.lock().is_building = false;
        return Ok(BuildProgress::Interrupted);
      }
      if self.step_catalog_build(build)? == BuildStep::Complete {
        return Ok(BuildProgress::Complete);
      }
      batches += 1;
    }
  }

  fn begin_build(
    &self,
    generation: u64,
    maybe_after: Option<LookupId>,
    may_start_over: bool,
  ) -> CatalogBuild {
    let mut state = self.lock();
    state.set_catalog(Some(CatalogState::Building {
      generation,
      maybe_after: maybe_after.as_ref().map(format_id),
      version: CATALOG_VERSION,
      has_words: self.backend.indexes_words(),
    }));
    state.is_building = true;
    CatalogBuild {
      generation,
      is_resumed: maybe_after.is_some(),
      maybe_after,
      may_start_over,
      opened: 0,
      skipped: 0,
      batches: 0,
    }
  }

  /// One batch of `build`, or its end when no record is left.
  fn build_batch(&self, build: &mut CatalogBuild, max_records: usize) -> Result<BuildStep, StoreError> {
    let _step = crate::timing::step("catalog_build_batch");
    let batch = self
      .backend
      .records_after(build.maybe_after.as_ref(), max_records)?;
    let Some((last, _)) = batch.last() else {
      return self.finish_build(build);
    };
    let last = *last;
    let (generation, is_resumed) = (build.generation, build.is_resumed);
    let (opened_before, skipped_before) = (build.opened, build.skipped);
    let (mut opened, mut skipped) = (opened_before, skipped_before);
    self.grouped(|state| {
      state.note_everything();
      (opened, skipped) = (opened_before, skipped_before);
      for (id, sealed) in &batch {
        match self.open_record(id, sealed) {
          Ok(record) => {
            opened += 1;
            self.note_in_catalog(state, generation, id, record)?;
          },
          Err(_) => skipped += 1,
        }
      }
      // No record opened: the key is wrong (issue #160 handles a store whose every record is
      // damaged the same way). One that doesn't open beside others may be a node of the catalog
      // being replaced; if it is a message or an entry, reading it reports it.
      if opened == 0 && skipped > 0 && !is_resumed {
        return Err(StoreError::WrongKey);
      }
      let progress = CatalogState::Building {
        generation,
        maybe_after: Some(format_id(&last)),
        version: CATALOG_VERSION,
        has_words: self.backend.indexes_words(),
      };
      self.write_named(CATALOG_TABLE, META_KEY, &encode(&progress)?)
    })?;
    build.opened = opened;
    build.skipped = skipped;
    build.batches += 1;
    build.maybe_after = Some(last);
    Ok(BuildStep::Advanced)
  }

  fn finish_build(&self, build: &CatalogBuild) -> Result<BuildStep, StoreError> {
    let complete = CatalogState::Complete {
      generation: build.generation,
      version: CATALOG_VERSION,
      has_words: self.backend.indexes_words(),
    };
    self.grouped(|state| {
      state.note_everything();
      self.write_named(CATALOG_TABLE, META_KEY, &encode(&complete)?)
    })?;
    self.lock().set_catalog(Some(complete));
    if build.batches > 0 {
      tracing::info!(
        batches = build.batches,
        records = build.opened,
        skipped = build.skipped,
        "built the local store's catalog"
      );
    }
    Ok(BuildStep::Complete)
  }

  /// How far the catalog is built. A damaged state builds it again, under a new generation. (Under
  /// another key the state has another lookup ID and is simply not there.)
  fn read_catalog_state(&self) -> Result<Option<CatalogState>, StoreError> {
    let decoded = self
      .read_named(CATALOG_TABLE, META_KEY)
      .and_then(|maybe_bytes| maybe_bytes.map(|bytes| decode(&bytes)).transpose());
    match decoded {
      Err(StoreError::Corrupt(reason)) => {
        tracing::warn!(%reason, "the local store's catalog state is damaged; building it again");
        Ok(None)
      },
      other => other,
    }
  }

  /// Notes a record in the catalog being built. Nodes of older generations go; the current one's
  /// (of a build that was interrupted) and entries of tables this version doesn't know are left out.
  fn note_in_catalog(
    &self,
    state: &mut State<B>,
    generation: u64,
    id: &LookupId,
    record: Record,
  ) -> Result<(), StoreError> {
    match record {
      Record::Entry { table, key, value } => {
        // Entries hold the MLS state, and this copy isn't kept.
        zeroize::Zeroize::zeroize(&mut value.into_vec());
        match Table::from_name(&table) {
          Some(table) => self.directory(state, table, |nodes| sealed_index::upsert(nodes, key, ())),
          None if table == CATALOG_TABLE => {
            if is_current_node(&key, generation) {
              Ok(())
            } else {
              self.backend.note_freed();
              self.backend.delete_record(id)
            }
          },
          None => {
            tracing::warn!(table = %table, "skipping a record of an unknown table");
            Ok(())
          },
        }
      },
      Record::Message { message } => {
        self.index(state, message.conversation_id, |nodes| {
          sealed_index::upsert(nodes, MessageKey::of(&message), MessageEntry::of(&message))
        })?;
        self.note_feed_places(state, None, Some(&message))
      },
    }
  }

  /// Moves a message in its conversation's feed and relations indexes from what `maybe_earlier`
  /// says of it to what `maybe_message` says: most writes (an edit, a sent message's server ID)
  /// change little, and only what changes is written.
  fn note_feed_places(
    &self,
    state: &mut State<B>,
    maybe_earlier: Option<&StoredMessage>,
    maybe_message: Option<&StoredMessage>,
  ) -> Result<(), StoreError> {
    let Some(conversation) = maybe_earlier
      .or(maybe_message)
      .map(|message| message.conversation_id)
    else {
      return Ok(());
    };
    if let Some(change) = maybe_earlier.and_then(|earlier| FeedChange::of(earlier, maybe_message)) {
      self.note_feed_change(state, conversation, change)?;
    }
    let feed_key = |message: &StoredMessage| message.is_feed_row().then(|| MessageKey::of(message));
    let relation_keys = |message: &StoredMessage| -> Vec<RelationKey> {
      let key = MessageKey::of(message);
      Relation::of(message)
        .into_iter()
        .map(|relation| relation.key_of(key))
        .collect()
    };
    let earlier_feed = maybe_earlier.and_then(feed_key);
    let new_feed = maybe_message.and_then(feed_key);
    if earlier_feed != new_feed {
      self.feed(state, conversation, |nodes| {
        if let Some(key) = &earlier_feed {
          sealed_index::remove(nodes, key)?;
        }
        if let Some(key) = new_feed {
          sealed_index::upsert(nodes, key, ())?;
        }
        Ok(())
      })?;
    }
    let earlier_relations = maybe_earlier.map(relation_keys).unwrap_or_default();
    let new_relations = maybe_message.map(relation_keys).unwrap_or_default();
    if earlier_relations != new_relations {
      self.relations(state, conversation, |nodes| {
        for key in earlier_relations
          .iter()
          .filter(|key| !new_relations.contains(key))
        {
          sealed_index::remove(nodes, key)?;
        }
        for key in new_relations
          .iter()
          .filter(|key| !earlier_relations.contains(key))
        {
          sealed_index::upsert(nodes, *key, ())?;
        }
        Ok(())
      })?;
    }
    self.note_words(state, conversation, maybe_earlier, maybe_message)
  }

  /// Moves a message in its conversation's word index, where the catalog keeps one: a new text,
  /// an edit, a deletion.
  fn note_words(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    maybe_earlier: Option<&StoredMessage>,
    maybe_message: Option<&StoredMessage>,
  ) -> Result<(), StoreError> {
    if !state.maybe_catalog.as_ref().is_some_and(CatalogState::has_words) {
      return Ok(());
    }
    let entry =
      |message: &StoredMessage| WordFilter::of(message).map(|filter| (MessageKey::of(message), filter));
    let earlier = maybe_earlier.and_then(entry);
    let new = maybe_message.and_then(entry);
    if earlier == new {
      return Ok(());
    }
    self.words(state, conversation, |nodes| {
      if let Some((key, _)) = &earlier
        && new.as_ref().is_none_or(|(new_key, _)| new_key != key)
      {
        sealed_index::remove(nodes, key)?;
      }
      if let Some((key, filter)) = new {
        sealed_index::upsert(nodes, key, filter)?;
      }
      Ok(())
    })
  }

  /// Counts `change` in the group of writes that makes it, so the count can't get ahead of or fall
  /// behind the messages. Under a catalog's generation: a catalog built again starts over.
  fn note_feed_change(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    change: FeedChange,
  ) -> Result<(), StoreError> {
    let Some(version) = self.current_feed_version(state, conversation)? else {
      return Ok(());
    };
    let version = version.after(change);
    let key = feed_version_key(version.generation, conversation);
    let counts = [version.generation, version.reshaped, version.edited];
    self.write_named(CATALOG_TABLE, &key, &encode_node(&counts)?)?;
    state.feed_versions.insert(conversation, version);
    if let Some(written) = state.maybe_written.as_mut() {
      written.conversations.insert(conversation);
    }
    Ok(())
  }

  /// `None` until the catalog is complete: what it says of a feed is not whole yet.
  fn current_feed_version(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
  ) -> Result<Option<FeedVersion>, StoreError> {
    let Some(CatalogState::Complete { generation, .. }) = state.maybe_catalog else {
      return Ok(None);
    };
    if let Some(version) = state.feed_versions.get(&conversation) {
      return Ok(Some(*version));
    }
    let key = feed_version_key(generation, conversation);
    // Damage to it is damage to the catalog: built again under a new generation, which no reader
    // counted at.
    let result = self.read_named(CATALOG_TABLE, &key);
    state.note_catalog_result(&result);
    let version = match result?.as_deref().map(|value| decode::<[u64; 3]>(value)) {
      Some(Ok([stored, reshaped, edited])) if stored == generation => FeedVersion {
        generation,
        reshaped,
        edited,
      },
      Some(_) => {
        state.is_catalog_damaged = true;
        return Err(StoreError::Corrupt("a feed version doesn't read".into()));
      },
      None => FeedVersion {
        generation,
        ..FeedVersion::default()
      },
    };
    state.feed_versions.insert(conversation, version);
    Ok(Some(version))
  }

  /// Runs `write` as a group of writes ([`LocalStore::begin_writes`]); a failed step fails the
  /// group where the backend can undo it. Damage to the catalog found on the way builds it again
  /// (once no group is open) and runs `write` once more.
  fn grouped<T>(
    &self,
    mut write: impl FnMut(&mut State<B>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    let result = self.group_once(&mut write);
    if self.repair_catalog()? {
      return self.group_once(&mut write);
    }
    result
  }

  fn group_once<T>(
    &self,
    write: &mut impl FnMut(&mut State<B>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    self.begin_writes()?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| write(&mut self.lock())));
    if matches!(result, Ok(Err(_))) {
      self.backend.fail_group();
    }
    super::end_group(self, result)
  }

  /// Runs `read` on one snapshot of the records, after dropping the caches if the disk moved under
  /// them. Damage to the catalog found on the way builds it again and runs `read` once more.
  fn reading<T>(
    &self,
    mut read: impl FnMut(&mut State<B>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    let result = self.read_once(&mut read);
    if self.repair_catalog()? {
      return self.read_once(&mut read);
    }
    result
  }

  /// Holds the state's lock throughout: a group of writes, which needs it, can't start on this
  /// connection in the middle of the snapshot.
  fn read_once<T>(
    &self,
    read: &mut impl FnMut(&mut State<B>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    let mut state = self.lock();
    let is_snapshot = state.depth == 0 && state.read_depth == 0;
    if is_snapshot {
      self.backend.begin_read()?;
      self.follow_disk(&mut state);
    }
    let result = read(&mut state);
    if is_snapshot {
      self.backend.end_read();
    }
    result
  }

  /// Drops the caches if the disk moved under them since the last look (another process committed,
  /// or a group of writes rolled back). Not inside a group: its own changes must stay, and nobody
  /// else commits while it holds the write lock.
  fn follow_disk(&self, state: &mut State<B>) {
    if let Some((journal, JournalRole::Follows { seen })) = &state.maybe_journal
      && let Some(now) = self.backend.commit_stamp()
    {
      let (journal, seen) = (Arc::clone(journal), *seen);
      state.maybe_journal = Some((Arc::clone(&journal), JournalRole::Follows { seen: now.sequence }));
      // A reader commits nothing: only the numbered commits tell what moved, the data version adds
      // nothing to them (and may run ahead of the snapshot).
      state.maybe_tally = self.backend.write_tally();
      match journal.replay(seen, now) {
        Replay::Unchanged => {},
        Replay::Sets(sets) => {
          if sets.iter().any(|written| state.forget(written)) {
            self.follow_catalog(state);
          }
        },
        Replay::Unknown => {
          state.forget_all();
          self.follow_catalog(state);
        },
      }
      return;
    }
    let maybe_tally = self.backend.write_tally();
    if maybe_tally != state.maybe_tally {
      state.forget_all();
      state.maybe_tally = maybe_tally;
    }
  }

  /// A reading connection reads the catalog's state again: the writer built or started it over.
  fn follow_catalog(&self, state: &mut State<B>) {
    match self.read_catalog_state() {
      Ok(maybe_catalog) => state.set_catalog(maybe_catalog),
      // The next read that needs it reports it; the old state's nodes are gone from the cache.
      Err(error) => tracing::warn!(%error, "could not read the local store's catalog state"),
    }
  }

  /// Builds the catalog again if it was found damaged and no group of writes is open; whether it
  /// did, so the caller tries again. A process that may not build goes on without a catalog.
  fn repair_catalog(&self) -> Result<bool, StoreError> {
    let maybe_rebuild = {
      let mut state = self.lock();
      if !state.is_catalog_damaged || state.depth > 0 || state.is_building {
        return Ok(false);
      }
      state.is_catalog_damaged = false;
      if state.maybe_rebuild.is_none() {
        state.set_catalog(None);
      }
      state.maybe_rebuild
    };
    if let Some(rebuild) = maybe_rebuild {
      rebuild(self)?;
    }
    Ok(true)
  }

  /// Whether damage was found, forgetting it.
  fn take_catalog_damage(&self) -> bool {
    std::mem::take(&mut self.lock().is_catalog_damaged)
  }

  fn lock(&self) -> MutexGuard<'_, State<B>> {
    // A poisoned lock only means another thread panicked; the caches stay consistent with what
    // each step wrote.
    let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let me = thread::current().id();
    if !state.maybe_group_owner.is_some_and(|owner| owner != me) {
      return state;
    }
    state.awaiting += 1;
    let maybe_waiting = Mark::lock_wait();
    let mut state = self
      .group_ended
      .wait_while(state, |state| {
        state.maybe_group_owner.is_some_and(|owner| owner != me)
      })
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(waiting) = maybe_waiting {
      waiting.note();
    }
    state.awaiting -= 1;
    // A group that waits for the awaiting to have their turn may begin.
    self.group_ended.notify_all();
    state
  }

  /// [`Self::lock`] for a thread that begins a group of writes: the threads that waited for the last
  /// group go first, so a writer that ends its group to let them read doesn't take it back at once.
  fn lock_to_begin(&self) -> MutexGuard<'_, State<B>> {
    let state = self.lock();
    if state.depth > 0 {
      return state;
    }
    let me = thread::current().id();
    let must_wait = |state: &mut State<B>| match state.maybe_group_owner {
      Some(owner) => owner != me,
      None => state.awaiting > 0,
    };
    let mut state = state;
    if !must_wait(&mut state) {
      return state;
    }
    let maybe_waiting = Mark::turn_wait();
    // Checked again on every wake: another thread may have begun a group meanwhile.
    let state = self
      .group_ended
      .wait_while(state, must_wait)
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(waiting) = maybe_waiting {
      waiting.note();
    }
    state
  }

  /// Runs `step` on `table`'s key directory.
  fn directory<T>(
    &self,
    state: &mut State<B>,
    table: Table,
    step: impl FnOnce(&mut ScopedNodes<'_, String, ()>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    let read = |key: &str| {
      self
        .read_named(CATALOG_TABLE, key)
        .map(|value| value.map(|value| value.to_vec()))
    };
    let result = step(&mut ScopedNodes {
      cache: &mut state.directory_nodes,
      scope: table.name(),
      read: &read,
    });
    state.note_catalog_result(&result);
    result
  }

  /// Runs `step` on `conversation`'s message index.
  fn index<T>(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    step: impl FnOnce(&mut ScopedNodes<'_, MessageKey, MessageEntry>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    let read = |key: &str| {
      self
        .read_named(CATALOG_TABLE, key)
        .map(|value| value.map(|value| value.to_vec()))
    };
    let scope = messages_scope(conversation);
    let result = step(&mut ScopedNodes {
      cache: &mut state.message_nodes,
      scope: &scope,
      read: &read,
    });
    state.note_catalog_result(&result);
    result
  }

  /// Runs `step` on `conversation`'s feed index.
  fn feed<T>(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    step: impl FnOnce(&mut ScopedNodes<'_, MessageKey, ()>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    let read = |key: &str| {
      self
        .read_named(CATALOG_TABLE, key)
        .map(|value| value.map(|value| value.to_vec()))
    };
    let scope = messages_scope(conversation);
    let result = step(&mut ScopedNodes {
      cache: &mut state.feed_nodes,
      scope: &scope,
      read: &read,
    });
    state.note_catalog_result(&result);
    result
  }

  /// Runs `step` on `conversation`'s relations index.
  fn relations<T>(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    step: impl FnOnce(&mut ScopedNodes<'_, RelationKey, ()>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    let read = |key: &str| {
      self
        .read_named(CATALOG_TABLE, key)
        .map(|value| value.map(|value| value.to_vec()))
    };
    let scope = messages_scope(conversation);
    let result = step(&mut ScopedNodes {
      cache: &mut state.relation_nodes,
      scope: &scope,
      read: &read,
    });
    state.note_catalog_result(&result);
    result
  }

  /// Runs `step` on `conversation`'s word index.
  fn words<T>(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    step: impl FnOnce(&mut ScopedNodes<'_, MessageKey, WordFilter>) -> Result<T, StoreError>,
  ) -> Result<T, StoreError> {
    let read = |key: &str| {
      self
        .read_named(CATALOG_TABLE, key)
        .map(|value| value.map(|value| value.to_vec()))
    };
    let scope = messages_scope(conversation);
    let result = step(&mut ScopedNodes {
      cache: &mut state.word_nodes,
      scope: &scope,
      read: &read,
    });
    state.note_catalog_result(&result);
    result
  }

  /// The messages `relation` lists in `conversation`'s relations index, as their keys.
  fn related_keys(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    relation: Relation,
  ) -> Result<Vec<MessageKey>, StoreError> {
    let mut keys = Vec::new();
    let first = relation.first_key();
    self.relations(state, conversation, |nodes| {
      sealed_index::scan(
        nodes,
        Bound::Included(&first),
        Direction::Forward,
        &mut |key, ()| {
          let is_inside = relation.holds(key);
          if is_inside {
            keys.push(key.message_key());
          }
          is_inside
        },
      )
    })?;
    Ok(keys)
  }

  /// The newest `limit` messages `relation` lists in `conversation`'s relations index, as their
  /// keys, newest first: a walk back from the relation's end that stops after them.
  fn newest_related_keys(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    relation: Relation,
    limit: usize,
  ) -> Result<Vec<MessageKey>, StoreError> {
    let mut keys = Vec::new();
    if limit == 0 {
      return Ok(keys);
    }
    let last = relation.last_key();
    self.relations(state, conversation, |nodes| {
      sealed_index::scan(
        nodes,
        Bound::Included(&last),
        Direction::Backward,
        &mut |key, ()| {
          let is_inside = relation.holds(key);
          if is_inside {
            keys.push(key.message_key());
          }
          is_inside && keys.len() < limit
        },
      )
    })?;
    Ok(keys)
  }

  /// The keys of `conversation`'s index that `keep` picks, walking from `from` in `direction`
  /// until `keep` says to stop (`None`).
  fn index_keys(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    from: Bound<&MessageKey>,
    direction: Direction,
    keep: &mut dyn FnMut(&MessageKey, MessageEntry) -> Option<bool>,
  ) -> Result<Vec<MessageKey>, StoreError> {
    let mut keys = Vec::new();
    self.index(state, conversation, |nodes| {
      sealed_index::scan(
        nodes,
        from,
        direction,
        &mut |key, entry| match keep(key, *entry) {
          Some(true) => {
            keys.push(*key);
            true
          },
          Some(false) => true,
          None => false,
        },
      )
    })?;
    Ok(keys)
  }

  /// The messages of `keys` in that order, each checked against its key: one the index lists but
  /// the disk lacks, or holds at another place, is left out and the catalog is built again.
  fn load_messages(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    keys: &[MessageKey],
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let mut messages = Vec::with_capacity(keys.len());
    let mut mismatched = 0usize;
    for key in keys {
      match self.cached_message(state, conversation, key.client_message_id())? {
        Some(message) if MessageKey::of(&message) == *key => messages.push(message),
        Some(_) | None => mismatched += 1,
      }
    }
    if mismatched > 0 {
      tracing::warn!(
        conversation_id = %conversation,
        mismatched,
        "the local store's message index disagrees with its records"
      );
      state.is_catalog_damaged = true;
    }
    Ok(messages)
  }

  /// [`Self::load_messages`] for what a feed or relations index lists: a message that isn't what
  /// `is_listed` asks for is left out, and the catalog is built again.
  fn load_listed(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    keys: &[MessageKey],
    is_listed: impl Fn(&StoredMessage) -> bool,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let mut messages = self.load_messages(state, conversation, keys)?;
    let loaded = messages.len();
    messages.retain(|message| is_listed(message));
    if messages.len() < loaded {
      tracing::warn!(
        conversation_id = %conversation,
        "the local store's feed indexes disagree with its records"
      );
      state.is_catalog_damaged = true;
    }
    Ok(messages)
  }

  fn cached_message(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    let key = (conversation, *client_message_id.as_bytes());
    if let Some(message) = state.messages.get(&key) {
      return Ok(Some(message.clone()));
    }
    let id = self.message_id(conversation, client_message_id);
    let Some(sealed) = self.backend.get_record(&id)? else {
      return Ok(None);
    };
    let Record::Message { message } = self.open_record(&id, &sealed)? else {
      return Err(StoreError::Corrupt("a message record holds an entry".into()));
    };
    state
      .messages
      .insert(key, (*message).clone(), message.footprint_bytes());
    Ok(Some(*message))
  }

  /// The version a write replaces or removes. One that doesn't read counts as absent, so the write
  /// puts a good record in its place; failing here would fail the whole group of writes around it
  /// (a catch-up batch) on every retry.
  fn earlier_message(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    match self.cached_message(state, conversation, client_message_id) {
      Err(StoreError::Corrupt(reason)) => {
        // Only the reason is logged, never the record's content.
        tracing::warn!(%conversation, %reason, "an earlier version of a message doesn't read; replacing it");
        Ok(None)
      },
      other => other,
    }
  }

  fn cached_value(
    &self,
    state: &mut State<B>,
    table: Table,
    key: &str,
  ) -> Result<Option<Vec<u8>>, StoreError> {
    let cache_key = (table, key.to_string());
    if let Some(maybe_value) = state.values.get(&cache_key) {
      return Ok(maybe_value.as_ref().map(|value| value.to_vec()));
    }
    let maybe_value = self.read_named(table.name(), key)?;
    let result = maybe_value.as_ref().map(|value| value.to_vec());
    let weight = entry_weight(key, maybe_value.as_ref().map_or(0, |value| value.len()));
    state.values.insert(cache_key, maybe_value, weight);
    Ok(result)
  }

  /// The value of an entry, read from the backend.
  fn read_named(&self, table: &str, key: &str) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
    let id = self.entry_id(table, key);
    let Some(sealed) = self.backend.get_record(&id)? else {
      return Ok(None);
    };
    match self.open_as::<EntryRecord>(&id, &sealed)? {
      EntryRecord::Entry {
        table: found_table,
        key: found_key,
        value,
      } if found_table == table && found_key == key => Ok(Some(Zeroizing::new(value.into_vec()))),
      EntryRecord::Entry { value, .. } => {
        zeroize::Zeroize::zeroize(&mut value.into_vec());
        Err(StoreError::Corrupt(
          "a record holds another entry than its name".into(),
        ))
      },
      EntryRecord::Message => Err(StoreError::Corrupt("an entry's record holds a message".into())),
    }
  }

  /// A record opened whole; a message among them counts as decoded ([`super::decoded_rows`]).
  fn open_record(&self, id: &LookupId, sealed: &[u8]) -> Result<Record, StoreError> {
    let record = self.open_as(id, sealed)?;
    if matches!(record, Record::Message { .. }) {
      super::note_decoded();
    }
    Ok(record)
  }

  /// A record read as `T`: [`Record`], or one of the narrower readers of it.
  fn open_as<T: serde::de::DeserializeOwned>(&self, id: &LookupId, sealed: &[u8]) -> Result<T, StoreError> {
    // The key opened the catalog, so a record that doesn't open is damaged (or swapped).
    let plaintext = self
      .keys
      .open(id, sealed)
      .map_err(|_| StoreError::Corrupt("a record of the local database doesn't open".into()))?;
    serde_json::from_slice(plaintext.expose_secret()).map_err(|error| StoreError::Corrupt(error.to_string()))
  }

  /// [`Self::cached_message`] as far as a notification reads it: from the cache when the message is
  /// there, else only that part of its record, which isn't cached.
  fn shown_message(
    &self,
    state: &mut State<B>,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<Option<ShownMessage>, StoreError> {
    let key = (conversation, *client_message_id.as_bytes());
    if let Some(message) = state.messages.get(&key) {
      return Ok(Some(ShownMessage::from(message)));
    }
    let id = self.message_id(conversation, client_message_id);
    let Some(sealed) = self.backend.get_record(&id)? else {
      return Ok(None);
    };
    match self.open_as::<ShownRecord>(&id, &sealed)? {
      ShownRecord::Message { message } => {
        super::note_decoded();
        Ok(Some(message))
      },
      ShownRecord::Entry => Err(StoreError::Corrupt("a message record holds an entry".into())),
    }
  }

  /// Seals an entry when the backend writes it. Until then the seal holds the value; it is wiped
  /// when the seal is dropped (sealed, or replaced by a newer write): entries hold the MLS state,
  /// with key package private keys and epoch secrets.
  fn write_named(&self, table: &str, key: &str, value: &[u8]) -> Result<(), StoreError> {
    let id = self.entry_id(table, key);
    let pending = PendingEntry {
      table: table.to_string(),
      key: key.to_string(),
      value: Zeroizing::new(value.to_vec()),
    };
    let size_hint = pending.size_hint();
    let keys = Arc::clone(&self.keys);
    let seal = Box::new(move || pending.seal(&keys, &id));
    self.backend.put_lazy(&id, size_hint, seal)
  }

  /// Writes an entry whose seal fails until `is_sealable` is set: nothing else makes a seal fail, so
  /// a browser test can't reach that path otherwise. Not in the store's directory.
  #[cfg(feature = "test-support")]
  pub fn put_sealing_when(
    &self,
    table: Table,
    key: &str,
    value: &[u8],
    is_sealable: std::rc::Rc<std::cell::Cell<bool>>,
  ) -> Result<(), StoreError> {
    let id = self.entry_id(table.name(), key);
    let pending = PendingEntry {
      table: table.name().to_string(),
      key: key.to_string(),
      value: Zeroizing::new(value.to_vec()),
    };
    let size_hint = pending.size_hint();
    let keys = Arc::clone(&self.keys);
    let seal = Box::new(move || {
      if is_sealable.get() {
        pending.seal(&keys, &id)
      } else {
        Err(StoreError::Database("made to fail".into()))
      }
    });
    self.backend.put_lazy(&id, size_hint, seal)
  }

  /// Whether a thread holds a group of writes open.
  #[cfg(all(test, feature = "sealed-sqlite", not(target_arch = "wasm32")))]
  pub(super) fn has_group_owner(&self) -> bool {
    self.lock().maybe_group_owner.is_some()
  }

  /// Writes the catalog nodes the ending group changed.
  fn flush_catalog(&self, state: &mut State<B>) -> Result<(), StoreError> {
    if let Some(written) = state.maybe_written.as_mut() {
      written.scopes[0].extend(state.message_nodes.dirty_scopes());
      written.scopes[1].extend(state.directory_nodes.dirty_scopes());
      written.scopes[2].extend(state.feed_nodes.dirty_scopes());
      written.scopes[3].extend(state.relation_nodes.dirty_scopes());
      written.scopes[4].extend(state.word_nodes.dirty_scopes());
    }
    let changes = state
      .message_nodes
      .take_dirty()?
      .into_iter()
      .chain(state.directory_nodes.take_dirty()?)
      .chain(state.feed_nodes.take_dirty()?)
      .chain(state.relation_nodes.take_dirty()?)
      .chain(state.word_nodes.take_dirty()?);
    for NodeChange { key, maybe_value } in changes {
      match maybe_value {
        Some(value) => self.write_named(CATALOG_TABLE, &key, &value)?,
        None => {
          // A node goes when the entries it listed went: in the browser it lists their words.
          self.backend.note_freed();
          self.backend.delete_record(&self.entry_id(CATALOG_TABLE, &key))?;
        },
      }
    }
    Ok(())
  }

  pub(crate) fn entry_id(&self, table: &str, key: &str) -> LookupId {
    let mut name = table.as_bytes().to_vec();
    name.push(0);
    name.extend_from_slice(key.as_bytes());
    self.keys.lookup_id(ENTRY_NAMESPACE, &name)
  }

  fn message_id(&self, conversation: ConversationId, client_message_id: ClientMessageId) -> LookupId {
    let mut name = conversation.to_string().into_bytes();
    name.push(0);
    name.extend_from_slice(client_message_id.as_bytes());
    self.keys.lookup_id(MESSAGE_NAMESPACE, &name)
  }

  /// Deletes the message records of `conversation` still on the disk. The index lists all of them
  /// unless it is damaged; this reads every record, so a conversation that goes away leaves nothing
  /// behind even then. Rare (a conversation removed for this user).
  fn sweep_messages(&self, state: &mut State<B>, conversation: ConversationId) -> Result<(), StoreError> {
    let (mut maybe_after, mut swept) = (None, 0usize);
    loop {
      let batch = self.backend.records_after(maybe_after.as_ref(), CATALOG_BATCH)?;
      let Some((last, _)) = batch.last() else {
        break;
      };
      maybe_after = Some(*last);
      for (id, sealed) in &batch {
        // One that doesn't open is no reason to keep the others.
        if let Ok(Record::Message { message }) = self.open_record(id, sealed)
          && message.conversation_id == conversation
        {
          self.backend.delete_record(id)?;
          swept += 1;
        }
      }
    }
    if swept > 0 {
      tracing::warn!(conversation_id = %conversation, swept, "deleted messages the index didn't list");
      state.is_catalog_damaged = true;
    }
    Ok(())
  }

  /// How many records the backend holds ([`RecordBackend::record_count`]).
  #[cfg(any(
    all(feature = "sqlcipher", feature = "sealed-sqlite", not(target_arch = "wasm32")),
    all(feature = "web-sqlite", target_arch = "wasm32")
  ))]
  pub(crate) fn record_count(&self) -> Result<u64, StoreError> {
    self.backend.record_count()
  }

  /// Up to `limit` records after `maybe_after` in ID order, each opened, with nothing cached: the
  /// move to SQLCipher walks the records once, as the catalog build does, without the catalog.
  #[cfg(any(
    all(feature = "sqlcipher", feature = "sealed-sqlite", not(target_arch = "wasm32")),
    all(feature = "web-sqlite", target_arch = "wasm32")
  ))]
  pub(crate) fn opened_records_after(
    &self,
    maybe_after: Option<&LookupId>,
    limit: usize,
  ) -> Result<Vec<(LookupId, OpenedRecord)>, StoreError> {
    let batch = self.backend.records_after(maybe_after, limit)?;
    Ok(
      batch
        .into_iter()
        .map(|(id, sealed)| {
          let opened = match self.open_record(&id, &sealed) {
            Ok(Record::Entry { table, key, value }) => OpenedRecord::Entry {
              table,
              key,
              value: Zeroizing::new(value.into_vec()),
            },
            Ok(Record::Message { message }) => OpenedRecord::Message(message),
            Err(_) => OpenedRecord::Unopened,
          };
          (id, opened)
        })
        .collect(),
    )
  }

  /// Removes a stored message from the disk, its index and the cache.
  fn remove_message(&self, state: &mut State<B>, message: &StoredMessage) -> Result<(), StoreError> {
    let conversation = message.conversation_id;
    self.backend.note_freed();
    self
      .backend
      .delete_record(&self.message_id(conversation, message.client_message_id))?;
    self.index(state, conversation, |nodes| {
      sealed_index::remove(nodes, &MessageKey::of(message)).map(|_| ())
    })?;
    self.note_feed_places(state, Some(message), None)?;
    state
      .messages
      .remove(&(conversation, *message.client_message_id.as_bytes()));
    state.note_message(conversation, message.client_message_id);
    state.bump(conversation);
    Ok(())
  }
}

impl<B> SealedStore<B> {
  fn entry_log(&self) -> MutexGuard<'_, EntryLog> {
    // A poisoned lock only means another thread panicked; the log stays usable.
    self
      .entries
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  /// Notes a write (`is_delete`: a delete) of an entry that the backend took: inside a group it
  /// counts once the group ended, outside one it reached the disk.
  fn note_entry_write(&self, table: Table, key: &str, is_delete: bool) {
    let mut log = self.entry_log();
    if log.depth > 0 {
      log.in_group.push((table, key.to_string(), is_delete));
    } else {
      log.lost_deletes.remove(&(table, key.to_string()));
    }
  }
}

impl<B> State<B> {
  /// The disk may no longer hold what the caches do: nothing kept or derived counts any more.
  fn forget_all(&mut self) {
    self.values.clear();
    self.messages.clear();
    self.message_nodes.clear();
    self.directory_nodes.clear();
    self.feed_nodes.clear();
    self.relation_nodes.clear();
    self.word_nodes.clear();
    self.revisions.clear();
    self.feed_versions.clear();
    self.epoch += 1;
  }

  /// Switches to the generation `maybe_catalog` names.
  fn set_catalog(&mut self, maybe_catalog: Option<CatalogState>) {
    let maybe_generation = maybe_catalog.as_ref().map(CatalogState::generation);
    self.message_nodes.set_generation(maybe_generation);
    self.directory_nodes.set_generation(maybe_generation);
    self.feed_nodes.set_generation(maybe_generation);
    self.relation_nodes.set_generation(maybe_generation);
    self.word_nodes.set_generation(maybe_generation);
    self.feed_versions.clear();
    self.maybe_catalog = maybe_catalog;
  }

  /// An index step reads and writes only catalog nodes: a record it calls corrupt is the catalog's.
  fn note_catalog_result<T>(&mut self, result: &Result<T, StoreError>) {
    if matches!(result, Err(StoreError::Corrupt(_))) {
      self.is_catalog_damaged = true;
    }
  }

  fn bump(&mut self, conversation: ConversationId) {
    let writes = self.revisions.entry(conversation).or_default();
    *writes = writes.wrapping_add(1);
    if let Some(written) = self.maybe_written.as_mut() {
      written.conversations.insert(conversation);
    }
  }

  fn note_value(&mut self, table: Table, key: &str) {
    if let Some(written) = self.maybe_written.as_mut() {
      written.values.insert((table, key.to_string()));
    }
  }

  fn note_message(&mut self, conversation: ConversationId, client_message_id: ClientMessageId) {
    if let Some(written) = self.maybe_written.as_mut() {
      written
        .messages
        .insert((conversation, *client_message_id.as_bytes()));
    }
  }

  fn note_everything(&mut self) {
    if let Some(written) = self.maybe_written.as_mut() {
      written.is_everything = true;
    }
  }

  /// Drops what another connection's commit changed ([`CommitJournal`]); whether the catalog itself
  /// changed, so its state is read again.
  fn forget(&mut self, written: &WriteSet) -> bool {
    if written.is_everything {
      self.forget_all();
      return true;
    }
    for key in &written.values {
      self.values.remove(key);
    }
    for key in &written.messages {
      self.messages.remove(key);
    }
    if !written.wiped.is_empty() {
      self.messages.retain(|(held, _)| !written.wiped.contains(held));
    }
    for conversation in written.conversations.iter().chain(&written.wiped) {
      let writes = self.revisions.entry(*conversation).or_default();
      *writes = writes.wrapping_add(1);
      self.feed_versions.remove(conversation);
    }
    for scope in &written.scopes[0] {
      self.message_nodes.forget_scope(scope);
    }
    for scope in &written.scopes[1] {
      self.directory_nodes.forget_scope(scope);
    }
    for scope in &written.scopes[2] {
      self.feed_nodes.forget_scope(scope);
    }
    for scope in &written.scopes[3] {
      self.relation_nodes.forget_scope(scope);
    }
    for scope in &written.scopes[4] {
      self.word_nodes.forget_scope(scope);
    }
    false
  }
}

impl<B: RecordBackend> LocalStore for SealedStore<B> {
  fn get(&self, table: Table, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
    self.reading(|state| self.cached_value(state, table, key))
  }

  fn put(&self, table: Table, key: &str, value: &[u8]) -> Result<(), StoreError> {
    self.grouped(|state| {
      if table.freed_on(key).is_freed_by_put() {
        self.backend.note_freed();
      }
      self.write_named(table.name(), key, value)?;
      self.directory(state, table, |nodes| {
        sealed_index::upsert(nodes, key.to_string(), ())
      })?;
      let weight = entry_weight(key, value.len());
      state.values.insert(
        (table, key.to_string()),
        Some(Zeroizing::new(value.to_vec())),
        weight,
      );
      state.note_value(table, key);
      Ok(())
    })?;
    self.note_entry_write(table, key, false);
    Ok(())
  }

  fn delete(&self, table: Table, key: &str) -> Result<(), StoreError> {
    let deleted = self.grouped(|state| {
      state
        .values
        .insert((table, key.to_string()), None, entry_weight(key, 0));
      state.note_value(table, key);
      if table.freed_on(key).is_freed_by_delete() {
        self.backend.note_freed();
      }
      self.backend.delete_record(&self.entry_id(table.name(), key))?;
      self.directory(state, table, |nodes| {
        sealed_index::remove(nodes, &key.to_string()).map(|_| ())
      })
    });
    match deleted {
      Ok(()) => {
        self.note_entry_write(table, key, true);
        Ok(())
      },
      Err(error) => {
        // Maybe gone from the cache, maybe not from the disk (inside a group the group fails too).
        let mut log = self.entry_log();
        if log.depth > 0 {
          log.in_group.push((table, key.to_string(), true));
        } else {
          log.lost_deletes.insert((table, key.to_string()));
        }
        Err(error)
      },
    }
  }

  fn list(&self, table: Table) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    self.list_from(table, "")
  }

  fn list_prefix(&self, table: Table, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    self.list_from(table, prefix)
  }

  fn upsert_message(&self, message: &StoredMessage) -> Result<(), StoreError> {
    let conversation = message.conversation_id;
    self.grouped(|state| {
      let maybe_earlier = self.earlier_message(state, conversation, message.client_message_id)?;
      if maybe_earlier
        .as_ref()
        .is_some_and(|earlier| earlier.is_freed_by(message))
      {
        self.backend.note_freed();
      }
      // A message that moved in the order (sent, so now at its server ID) leaves its old place.
      if let Some(earlier) = &maybe_earlier
        && MessageKey::of(earlier) != MessageKey::of(message)
      {
        self.index(state, conversation, |nodes| {
          sealed_index::remove(nodes, &MessageKey::of(earlier)).map(|_| ())
        })?;
      }
      self.note_feed_places(state, maybe_earlier.as_ref(), Some(message))?;
      // Sealed at once: a message is written about once, so there is nothing to save by waiting.
      let id = self.message_id(conversation, message.client_message_id);
      let record = Record::Message {
        message: Box::new(message.clone()),
      };
      self
        .backend
        .put_record(&id, &seal_record(&self.keys, &id, &record)?)?;
      self.index(state, conversation, |nodes| {
        sealed_index::upsert(nodes, MessageKey::of(message), MessageEntry::of(message))
      })?;
      state.messages.insert(
        (conversation, *message.client_message_id.as_bytes()),
        message.clone(),
        message.footprint_bytes(),
      );
      state.note_message(conversation, message.client_message_id);
      state.bump(conversation);
      Ok(())
    })
  }

  fn message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    self.reading(|state| self.cached_message(state, conversation, client_message_id))
  }

  /// One place of the index: server messages sort by their ID.
  fn message_by_server_id(
    &self,
    conversation: ConversationId,
    server_id: MessageId,
  ) -> Result<Option<StoredMessage>, StoreError> {
    self.reading(|state| {
      let keys = self.index_keys(
        state,
        conversation,
        Bound::Included(&MessageKey::first_at(server_id)),
        Direction::Forward,
        &mut |key, entry| {
          key
            .is_at(server_id)
            .then_some(entry.server_id() == Some(server_id))
        },
      )?;
      Ok(
        self
          .load_messages(state, conversation, &keys)?
          .into_iter()
          .find(|message| message.maybe_server_id == Some(server_id)),
      )
    })
  }

  /// [`Self::message_by_server_id`] reading only what a notification shows of the message.
  fn shown_message_by_server_id(
    &self,
    conversation: ConversationId,
    server_id: MessageId,
  ) -> Result<Option<ShownMessage>, StoreError> {
    self.reading(|state| {
      let keys = self.index_keys(
        state,
        conversation,
        Bound::Included(&MessageKey::first_at(server_id)),
        Direction::Forward,
        &mut |key, entry| {
          key
            .is_at(server_id)
            .then_some(entry.server_id() == Some(server_id))
        },
      )?;
      for key in &keys {
        if let Some(message) = self.shown_message(state, conversation, key.client_message_id())?
          && message.conversation_id == conversation
          && message.maybe_server_id == Some(server_id)
        {
          return Ok(Some(message));
        }
      }
      Ok(None)
    })
  }

  /// Walks the index from that end; lines, pending messages and placeholders don't count.
  fn edge_server_id(
    &self,
    conversation: ConversationId,
    edge: MessageEdge,
  ) -> Result<Option<MessageId>, StoreError> {
    let direction = match edge {
      MessageEdge::Oldest => Direction::Forward,
      MessageEdge::Newest => Direction::Backward,
    };
    self.reading(|state| {
      let mut found = 0usize;
      let keys = self.index_keys(
        state,
        conversation,
        Bound::Unbounded,
        direction,
        &mut |_, entry| {
          if found == EDGE_CANDIDATES {
            return None;
          }
          let is_candidate = entry.readable_server_id().is_some();
          found += usize::from(is_candidate);
          Some(is_candidate)
        },
      )?;
      // The cursor of a catch-up: an entry without its message must not move it past a gap.
      Ok(
        self
          .load_messages(state, conversation, &keys)?
          .iter()
          .filter(|message| message.maybe_unreadable.is_none())
          .find_map(|message| message.maybe_server_id),
      )
    })
  }

  /// Walks the message index from the newest entry and reads no record: an entry carries its
  /// server ID, and one of the server's order without it is a line this device derived.
  fn read_through(&self, conversation: ConversationId) -> Result<ReadThrough, StoreError> {
    self.reading(|state| {
      let mut through = ReadThrough::default();
      self.index_keys(
        state,
        conversation,
        Bound::Unbounded,
        Direction::Backward,
        &mut |key, entry| {
          // Pending messages sort after the server's and have no place yet.
          if key.0 != 0 {
            return Some(false);
          }
          if let Some(server_id) = entry.server_id() {
            through.maybe_server_id = Some(server_id);
            return None;
          }
          if through.maybe_line.is_none() {
            through.maybe_line = teamcraft_proto::Snowflake::new(key.1)
              .ok()
              .map(<MessageId as teamcraft_proto::Id>::from_snowflake);
          }
          Some(false)
        },
      )?;
      Ok(through)
    })
  }

  fn messages_at(
    &self,
    conversation: ConversationId,
    slot: MessageSlot,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading(|state| {
      let keys = match slot {
        MessageSlot::At(position) => self.index_keys(
          state,
          conversation,
          Bound::Included(&MessageKey::first_at(position)),
          Direction::Forward,
          &mut |key, _| key.is_at(position).then_some(true),
        )?,
        MessageSlot::Pending => self.index_keys(
          state,
          conversation,
          Bound::Included(&MessageKey::first_pending()),
          Direction::Forward,
          &mut |_, _| Some(true),
        )?,
      };
      self.load_messages(state, conversation, &keys)
    })
  }

  /// A thread's messages from the relations index (its root, the pages that hold them and their
  /// records, issue #1790); the rest walk the message index.
  fn messages(
    &self,
    conversation: ConversationId,
    filter: MessageFilter,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    if let MessageFilter::Thread(thread) = filter {
      return self.reading(|state| {
        let keys = self.related_keys(state, conversation, Relation::InThread(thread))?;
        self.load_listed(state, conversation, &keys, |message| message.matches(filter))
      });
    }
    self.reading(|state| {
      let keys = self.index_keys(
        state,
        conversation,
        Bound::Unbounded,
        Direction::Forward,
        &mut |_, entry| Some(entry.may_match(filter)),
      )?;
      let mut messages = self.load_messages(state, conversation, &keys)?;
      messages.retain(|message| message.matches(filter));
      Ok(messages)
    })
  }

  fn message_revision(&self, conversation: ConversationId) -> Option<u64> {
    let mut state = self.lock();
    if state.depth == 0 {
      self.follow_disk(&mut state);
    }
    let writes = state.revisions.get(&conversation).copied().unwrap_or(0);
    Some((state.epoch << 32) | (writes & u64::from(u32::MAX)))
  }

  /// Walks the index from the range's start, reading only the messages with attachments it returns.
  fn attached_messages(
    &self,
    conversation: ConversationId,
    kind: Attached,
    range: AttachedRange,
    limit: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let (from, direction) = match range {
      AttachedRange::Older(Some(from)) => (Bound::Excluded(MessageKey::first_at(from)), Direction::Backward),
      AttachedRange::Older(None) => (Bound::Unbounded, Direction::Backward),
      AttachedRange::Newer(Some(from)) => (Bound::Excluded(MessageKey::last_at(from)), Direction::Forward),
      AttachedRange::Newer(None) => (Bound::Unbounded, Direction::Forward),
    };
    self.reading(|state| {
      let mut found = 0;
      let keys = self.index_keys(state, conversation, from.as_ref(), direction, &mut |_, entry| {
        if found == limit {
          return None;
        }
        let is_attached = entry.has_attached(kind);
        found += usize::from(is_attached);
        Some(is_attached)
      })?;
      let mut messages = self.load_messages(state, conversation, &keys)?;
      messages.retain(|message| message.has_attached(kind));
      Ok(messages)
    })
  }

  fn indexes_feed(&self) -> bool {
    true
  }

  fn feed_version(&self, conversation: ConversationId) -> Result<Option<FeedVersion>, StoreError> {
    self.reading(|state| self.current_feed_version(state, conversation))
  }

  /// From the feed index's root alone.
  fn feed_len(&self, conversation: ConversationId) -> Result<usize, StoreError> {
    self.reading(|state| {
      self.feed(state, conversation, |nodes| {
        Ok(sealed_index::IndexNodes::root(nodes)?.len())
      })
    })
  }

  /// The feed index's root, the pages that hold the range, and the messages of the range.
  fn feed_rows(
    &self,
    conversation: ConversationId,
    start: usize,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading(|state| {
      let keys = self.feed(state, conversation, |nodes| {
        sealed_index::keys_at(nodes, start, len)
      })?;
      self.load_listed(state, conversation, &keys, StoredMessage::is_feed_row)
    })
  }

  fn feed_ranks(
    &self,
    conversation: ConversationId,
    orders: &[MessageOrder],
  ) -> Result<Vec<usize>, StoreError> {
    self.reading(|state| {
      self.feed(state, conversation, |nodes| {
        orders
          .iter()
          .map(|order| sealed_index::rank(nodes, &MessageKey::from(*order)))
          .collect()
      })
    })
  }

  /// The message index from `from` on, then the messages.
  fn messages_from(
    &self,
    conversation: ConversationId,
    from: MessageOrder,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let from = MessageKey::from(from);
    self.reading(|state| {
      let mut found = 0;
      let keys = self.index_keys(
        state,
        conversation,
        Bound::Included(&from),
        Direction::Forward,
        &mut |_, _| {
          if found == len {
            return None;
          }
          found += 1;
          Some(true)
        },
      )?;
      self.load_messages(state, conversation, &keys)
    })
  }

  /// The anchor's rank and the pages beside it, from the feed index in one pass, then the messages.
  fn feed_rows_beside(
    &self,
    conversation: ConversationId,
    anchor: MessageOrder,
    side: FeedSide,
    len: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    let anchor_key = MessageKey::from(anchor);
    self.reading(|state| {
      let keys = self.feed(state, conversation, |nodes| {
        let rank = sealed_index::rank(nodes, &anchor_key)?;
        match side {
          FeedSide::Before => {
            let start = rank.saturating_sub(len);
            sealed_index::keys_at(nodes, start, rank - start)
          },
          // The anchor's own key, if it is a row, sits at its rank.
          FeedSide::After => Ok(
            sealed_index::keys_at(nodes, rank, len.saturating_add(1))?
              .into_iter()
              .filter(|key| *key != anchor_key)
              .take(len)
              .collect(),
          ),
        }
      })?;
      self.load_listed(state, conversation, &keys, StoredMessage::is_feed_row)
    })
  }

  fn event_messages(&self, conversation: ConversationId) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading(|state| {
      let keys = self.related_keys(state, conversation, Relation::Event)?;
      self.load_listed(state, conversation, &keys, StoredMessage::is_event)
    })
  }

  /// Walks the relations index's events from the newest and reads their records one at a time
  /// until one is wanted.
  fn newest_event(
    &self,
    conversation: ConversationId,
    is_wanted: &dyn Fn(&StoredMessage) -> bool,
  ) -> Result<Option<StoredMessage>, StoreError> {
    self.reading(|state| {
      let keys = self.related_keys(state, conversation, Relation::Event)?;
      for key in keys.iter().rev() {
        let listed = self.load_listed(
          state,
          conversation,
          std::slice::from_ref(key),
          StoredMessage::is_event,
        )?;
        if let Some(found) = listed.into_iter().find(|message| is_wanted(message)) {
          return Ok(Some(found));
        }
      }
      Ok(None)
    })
  }

  /// The relations index lists them in display order: its root, the page that holds them, and
  /// their records, whatever the conversation's length.
  fn pinned_messages(&self, conversation: ConversationId) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading(|state| {
      let keys = self.related_keys(state, conversation, Relation::Pinned)?;
      self.load_listed(state, conversation, &keys, StoredMessage::is_shown_pin)
    })
  }

  /// Walks the message index from `from` on and reads only the records its entries mark as readable
  /// and hidden: a backlog's end replays the controls since its newest page without reading the
  /// conversation's history (issue #2440: 141 s on a phone, with the engine and the writer held).
  fn controls_from(
    &self,
    conversation: ConversationId,
    from: MessageId,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading(|state| {
      let keys = self.index_keys(
        state,
        conversation,
        Bound::Included(&MessageKey::first_at(from)),
        Direction::Forward,
        &mut |_, entry| Some(entry.is_readable_hidden()),
      )?;
      let mut controls = self.load_messages(state, conversation, &keys)?;
      // The entry only preselects; the record decides.
      controls.retain(|message| message.is_control_from(from));
      Ok(controls)
    })
  }

  /// A walk back through the relations index that stops after `limit` of them: their pages and
  /// records, whatever the conversation's length.
  fn user_messages(
    &self,
    conversation: ConversationId,
    user: UserId,
    link: UserLink,
    limit: usize,
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading(|state| {
      let keys = self.newest_related_keys(state, conversation, Relation::linking(link, user), limit)?;
      self.load_listed(state, conversation, &keys, |message| message.links(user, link))
    })
  }

  /// Issue #1833: the word index's pages, then only the messages whose filter passes.
  fn word_candidates(
    &self,
    conversation: ConversationId,
    probe: &WordProbe,
  ) -> Result<Option<Vec<StoredMessage>>, StoreError> {
    self.reading(|state| {
      let has_complete_words = state
        .maybe_catalog
        .as_ref()
        .is_some_and(|catalog| catalog.is_complete_for(true));
      if !has_complete_words {
        return Ok(None);
      }
      let mut keys = Vec::new();
      self.words(state, conversation, |nodes| {
        sealed_index::scan(nodes, Bound::Unbounded, Direction::Forward, &mut |key, filter| {
          if filter.may_contain(probe) {
            keys.push(*key);
          }
          true
        })
      })?;
      let messages = self.load_listed(state, conversation, &keys, |message| {
        message.searchable_text().is_some()
      })?;
      Ok(Some(messages))
    })
  }

  fn reactions_to(
    &self,
    conversation: ConversationId,
    targets: &[ClientMessageId],
  ) -> Result<Vec<StoredMessage>, StoreError> {
    self.reading(|state| {
      let mut keys = Vec::new();
      for target in targets {
        keys.extend(self.related_keys(state, conversation, Relation::ReactionTo(*target))?);
      }
      keys.sort_unstable();
      keys.dedup();
      self.load_listed(state, conversation, &keys, |message| {
        message
          .relation_target()
          .is_some_and(|target| targets.contains(&target))
      })
    })
  }

  fn reply_counts(
    &self,
    conversation: ConversationId,
    threads: &[ThreadId],
  ) -> Result<Vec<usize>, StoreError> {
    self.reading(|state| {
      threads
        .iter()
        .map(|thread| {
          self
            .related_keys(state, conversation, Relation::ReplyIn(*thread))
            .map(|keys| keys.len())
        })
        .collect()
    })
  }

  fn delete_messages(&self, conversation: ConversationId) -> Result<(), StoreError> {
    self.grouped(|state| {
      self.backend.note_freed();
      let keys = self.index_keys(
        state,
        conversation,
        Bound::Unbounded,
        Direction::Forward,
        &mut |_, _| Some(true),
      )?;
      for key in keys {
        self
          .backend
          .delete_record(&self.message_id(conversation, key.client_message_id()))?;
      }
      self.index(state, conversation, |nodes| sealed_index::clear(nodes))?;
      self.feed(state, conversation, |nodes| sealed_index::clear(nodes))?;
      self.relations(state, conversation, |nodes| sealed_index::clear(nodes))?;
      self.words(state, conversation, |nodes| sealed_index::clear(nodes))?;
      self.sweep_messages(state, conversation)?;
      self.note_feed_change(state, conversation, FeedChange::Reshaped)?;
      state.messages.retain(|(held, _)| *held != conversation);
      if let Some(written) = state.maybe_written.as_mut() {
        written.wiped.insert(conversation);
      }
      state.bump(conversation);
      Ok(())
    })
  }

  fn delete_message(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Result<(), StoreError> {
    self.grouped(
      |state| match self.earlier_message(state, conversation, client_message_id)? {
        Some(message) => self.remove_message(state, &message),
        None => {
          state.note_message(conversation, client_message_id);
          // Maybe a record the cache and the index don't know (one that didn't open).
          self.backend.note_freed();
          self
            .backend
            .delete_record(&self.message_id(conversation, client_message_id))
        },
      },
    )
  }

  fn purge_freed(&self) -> Result<(), StoreError> {
    // Not in the middle of another thread's group on this connection.
    let _state = self.lock();
    self.backend.purge_freed()
  }

  fn purge_freed_soon(&self) {
    self.backend.purge_freed_soon();
  }

  fn purge_freed_if_pending(&self) -> Result<bool, StoreError> {
    // Not in the middle of another thread's group on this connection.
    let _state = self.lock();
    self.backend.purge_freed_if_pending()
  }

  fn wait_for_purge(&self, max_wait: std::time::Duration) -> bool {
    self.backend.wait_for_purge(max_wait)
  }

  fn is_awaited(&self) -> bool {
    self.lock().awaiting > 0
  }

  fn snapshot_commit(&self) -> Option<u64> {
    match self.lock().maybe_journal {
      Some((_, JournalRole::Follows { seen })) => Some(seen),
      _ => None,
    }
  }

  fn last_commit(&self) -> Option<u64> {
    let state = self.lock();
    matches!(state.maybe_journal, Some((_, JournalRole::Publishes))).then_some(state.last_commit)
  }

  fn renew_snapshot(&self) {
    self.renew_reads();
  }

  fn begin_reads(&self) -> Result<(), StoreError> {
    let mut state = self.lock_to_begin();
    if state.depth == 0 && state.read_depth == 0 {
      self.backend.begin_read()?;
      self.follow_disk(&mut state);
      state.maybe_group_owner = Some(thread::current().id());
    }
    state.read_depth += 1;
    Ok(())
  }

  fn end_reads(&self) {
    let mut state = self.lock();
    state.read_depth = state.read_depth.saturating_sub(1);
    if state.read_depth == 0 && state.depth == 0 {
      self.backend.end_read();
      state.maybe_group_owner = None;
      drop(state);
      self.group_ended.notify_all();
    }
  }

  fn begin_writes(&self) -> Result<(), StoreError> {
    self.backend.before_writes();
    let state = self.lock_to_begin();
    self.begin_writes_locked(state)
  }

  fn try_begin_writes(&self) -> Result<bool, StoreError> {
    if self.backend.holds_writes() {
      return Ok(false);
    }
    let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let me = thread::current().id();
    // What `lock_to_begin` waits for: another thread's group, or threads that waited for the last.
    let would_wait = match state.maybe_group_owner {
      Some(owner) => owner != me,
      None => state.awaiting > 0,
    };
    if would_wait {
      return Ok(false);
    }
    self.begin_writes_locked(state).map(|()| true)
  }

  fn end_writes(&self) -> Result<(), StoreError> {
    let mut state = self.lock();
    state.depth = state.depth.saturating_sub(1);
    let is_group_over = state.depth == 0;
    let mut maybe_panic = None;
    if state.depth == 0
      && (state.message_nodes.has_dirty()
        || state.directory_nodes.has_dirty()
        || state.feed_nodes.has_dirty()
        || state.relation_nodes.has_dirty()
        || state.word_nodes.has_dirty())
    {
      // A panic here must still end the group: left open, every later group would nest in it, report
      // success and never commit. It fails the group, and goes on once the group has ended.
      let flushed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.flush_catalog(&mut state)));
      match flushed {
        Ok(Ok(())) => {},
        Ok(Err(error)) => {
          tracing::error!(%error, "could not write the local store's catalog");
          self.backend.fail_group();
        },
        Err(panic) => {
          self.backend.fail_group();
          maybe_panic = Some(panic);
        },
      }
    }
    let maybe_staged = if state.depth == 0 {
      self.stage_commit(&mut state)
    } else {
      None
    };
    let ended = self.backend.end_writes();
    if let Some((journal, stamp)) = maybe_staged {
      if ended.is_err() || maybe_panic.is_some() {
        journal.withdraw(stamp.sequence);
      } else {
        state.last_commit = stamp.sequence;
      }
    }
    if state.depth == 0
      && let Some(started) = state.maybe_group_started.take()
    {
      started.note();
    }
    if state.depth == 0 {
      // What moved here is a rollback or another process: this one's commits don't count.
      let maybe_tally = self.backend.write_tally();
      if ended.is_err() || maybe_panic.is_some() || maybe_tally != state.maybe_tally {
        state.forget_all();
      }
      state.maybe_tally = maybe_tally;
    }
    drop(state);
    let mut log = self.entry_log();
    log.depth = log.depth.saturating_sub(1);
    if log.depth == 0 {
      let touched = std::mem::take(&mut log.in_group);
      for (table, key, is_delete) in touched {
        if ended.is_ok() {
          log.lost_deletes.remove(&(table, key));
        } else if is_delete {
          log.lost_deletes.insert((table, key));
        }
      }
    }
    drop(log);
    if is_group_over {
      let mut state = self.lock();
      if state.read_depth > 0 {
        // Within a read group, which goes on with a snapshot after these writes. Deliberately
        // ignored: the next read takes one by itself if this fails.
        let _ = self.backend.begin_read();
      } else {
        state.maybe_group_owner = None;
        drop(state);
        self.group_ended.notify_all();
      }
    }
    if let Some(panic) = maybe_panic {
      std::panic::resume_unwind(panic);
    }
    ended
  }

  fn fail_writes(&self) {
    self.backend.fail_group();
  }

  fn write_soon(&self) {
    self.backend.write_soon();
  }

  fn write_tally(&self) -> Option<WriteTally> {
    self.backend.write_tally()
  }

  fn recent_write_tally(&self) -> Option<WriteTally> {
    self.backend.recent_write_tally()
  }

  fn lost_deletes(&self, table: Table) -> Vec<String> {
    self
      .entry_log()
      .lost_deletes
      .iter()
      .filter(|(lost_table, _)| *lost_table == table)
      .map(|(_, key)| key.clone())
      .collect()
  }
}

impl<B: RecordBackend> SealedStore<B> {
  /// Begins a group of writes, or a nested one, with the state locked by a thread whose turn it is.
  fn begin_writes_locked(&self, mut state: MutexGuard<'_, State<B>>) -> Result<(), StoreError> {
    if state.depth == 0 && state.read_depth > 0 {
      // A read group's snapshot ends for the writes, and begins again after them.
      self.backend.end_read();
    }
    self.backend.begin_writes()?;
    if state.depth == 0 {
      // Looked at once the group holds the write lock: a commit of another process it waited for
      // counts, and nobody else commits from here on.
      self.follow_disk(&mut state);
      state.maybe_group_owner = Some(thread::current().id());
      state.maybe_group_started = Mark::write_group();
      if matches!(state.maybe_journal, Some((_, JournalRole::Publishes))) {
        if let Some(stamp) = self.backend.commit_stamp() {
          state.last_commit = stamp.sequence;
        }
        state.maybe_written = Some(WriteSet::default());
      }
    }
    state.depth += 1;
    drop(state);
    self.entry_log().depth += 1;
    Ok(())
  }

  /// The entries of `table` whose key starts with `prefix`, through the table's directory.
  fn list_from(&self, table: Table, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
    self.reading(|state| {
      let mut keys = Vec::new();
      let start = prefix.to_string();
      self.directory(state, table, |nodes| {
        sealed_index::scan(
          nodes,
          Bound::Included(&start),
          Direction::Forward,
          &mut |key, ()| {
            let is_inside = key.starts_with(prefix);
            if is_inside {
              keys.push(key.clone());
            }
            is_inside
          },
        )
      })?;
      let mut entries = Vec::with_capacity(keys.len());
      for key in keys {
        if let Some(value) = self.cached_value(state, table, &key)? {
          entries.push((key, value));
        }
      }
      Ok(entries)
    })
  }
}

/// An entry waiting to be sealed ([`SealedStore::write_named`]); the value is wiped on drop.
struct PendingEntry {
  table: String,
  key: String,
  value: Zeroizing<Vec<u8>>,
}

impl PendingEntry {
  /// About the sealed size (the value travels as base64), for a backend's batch accounting.
  fn size_hint(&self) -> usize {
    self.value.len().saturating_mul(4) / 3 + self.key.len() + 64
  }

  fn seal(&self, keys: &LocalStoreKeys, id: &LookupId) -> Result<Vec<u8>, StoreError> {
    let record = Record::Entry {
      table: self.table.clone(),
      key: self.key.clone(),
      value: Base64Bytes::new(self.value.to_vec()),
    };
    let sealed = seal_record(keys, id, &record);
    // The record's copy of the value doesn't wipe itself.
    if let Record::Entry { value, .. } = record {
      zeroize::Zeroize::zeroize(&mut value.into_vec());
    }
    sealed
  }
}

impl<B> std::fmt::Debug for SealedStore<B> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("SealedStore").finish_non_exhaustive()
  }
}

/// A random generation for a catalog about to be built.
fn feed_version_key(generation: u64, conversation: ConversationId) -> String {
  format!(
    "{}/{FEED_VERSION_KIND}/{conversation}",
    generation_prefix(generation)
  )
}

fn new_generation() -> u64 {
  rand_core::RngCore::next_u64(&mut OsRng)
}

/// What a cached entry counts towards [`SealedStoreLimits::max_entry_bytes`].
fn entry_weight(key: &str, value_len: usize) -> usize {
  key.len() + value_len + 64
}

fn seal_record(keys: &LocalStoreKeys, id: &LookupId, record: &Record) -> Result<Vec<u8>, StoreError> {
  let plaintext =
    Zeroizing::new(serde_json::to_vec(record).map_err(|error| StoreError::Corrupt(error.to_string()))?);
  keys
    .seal(id, &plaintext, &mut OsRng)
    .map_err(|error| StoreError::Database(error.to_string()))
}

/// Lowercase hex, for backends with text keys and the catalog's progress.
pub(crate) fn format_id(id: &LookupId) -> String {
  id.0.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn parse_id(text: &str) -> Option<LookupId> {
  if text.len() != LOOKUP_ID_LEN * 2 {
    return None;
  }
  let mut id = [0u8; LOOKUP_ID_LEN];
  for (index, byte) in id.iter_mut().enumerate() {
    *byte = u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()?;
  }
  Some(LookupId(id))
}

#[cfg(test)]
mod tests {
  use std::cell::Cell;
  use std::collections::BTreeMap;
  use std::sync::Mutex;

  use super::*;
  use crate::store::tests::{exercise_store, id, media_content, message};

  const CONVERSATIONS: i64 = 3;
  const MESSAGES_PER_CONVERSATION: i64 = 1_500;

  /// Issue #840 asked whether a failed seal fails the group: [`RecordBackend::put_lazy`] seals
  /// outside the backend's write, so nothing in the backend notices. The store's own group does.
  #[test]
  fn a_failed_seal_fails_the_group_it_is_in() {
    let records = Records::default();
    let key = SymmetricKey::generate(&mut OsRng);
    let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
    records.put_trouble.set(PutTrouble::SealFails);
    assert!(store.put(Table::Users, "9", b"value").is_err());
    assert_eq!(records.failed_groups.get(), 1);
  }

  /// A panic inside one of the store's own groups ends that group too: left open, every later write
  /// would land in a group that never commits.
  #[test]
  fn a_panic_inside_a_write_ends_its_group_failed() {
    let records = Records::default();
    let key = SymmetricKey::generate(&mut OsRng);
    let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
    records.put_trouble.set(PutTrouble::Panics);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let _ = store.put(Table::Users, "9", b"value");
    }));
    assert!(panicked.is_err());
    assert_eq!(records.failed_groups.get(), 1);
    assert_eq!(store.lock().depth, 0, "the group ended");
    store.put(Table::Users, "9", b"value").unwrap();
    assert_eq!(store.get(Table::Users, "9").unwrap(), Some(b"value".to_vec()));
  }

  #[test]
  fn sealed_store_behaves_like_a_store_and_reopens() {
    let records = Records::default();
    let key = SymmetricKey::generate(&mut OsRng);
    let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
    exercise_store(&store);
    store.put(Table::Users, "9", b"recognizable plaintext").unwrap();
    assert!(
      records
        .map
        .lock()
        .unwrap()
        .values()
        .all(|sealed| !sealed.windows(12).any(|window| window == b"recognizable")),
      "nothing readable reaches the backend"
    );

    let reopened = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
    assert_eq!(
      reopened.get(Table::Users, "9").unwrap(),
      Some(b"recognizable plaintext".to_vec())
    );
    let wrong = SealedStore::open_backend(
      &records,
      &SymmetricKey::generate(&mut OsRng),
      SealedStoreLimits::default(),
    );
    assert!(matches!(wrong, Err(StoreError::WrongKey)));
  }

  #[test]
  fn ids_round_trip_through_hex() {
    let id = LookupId([0xab; LOOKUP_ID_LEN]);
    assert_eq!(parse_id(&format_id(&id)), Some(id));
    assert_eq!(parse_id("zz"), None);
  }

  mod lazy {
    use super::*;

    /// Issue #155: opening reads the catalog's state and nothing else, however long the history.
    #[test]
    fn opening_reads_no_record_but_the_catalogs_state() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      fill(&SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap());

      records.reads.set(0);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::minimal()).unwrap();
      assert_eq!(records.reads.get(), 1);

      let newest = store
        .message_by_server_id(id(1), id(server_id(1, MESSAGES_PER_CONVERSATION - 1)))
        .unwrap()
        .unwrap();
      assert_eq!(
        newest.client_message_id,
        client_id(1, MESSAGES_PER_CONVERSATION - 1)
      );
      assert!(
        records.reads.get() < 10,
        "a message is a root, a page and the record: {} reads",
        records.reads.get()
      );
    }

    #[test]
    fn caches_stay_within_their_limits() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      fill(&SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap());
      let limits = SealedStoreLimits::minimal();
      let store = SealedStore::open_backend(&records, &key, limits).unwrap();
      for conversation in 0..CONVERSATIONS {
        let all = store.messages(id(conversation), MessageFilter::All).unwrap();
        assert_eq!(all.len(), usize::try_from(MESSAGES_PER_CONVERSATION).unwrap());
      }
      let state = store.lock();
      assert!(state.messages.held() <= limits.max_message_bytes);
      assert!(state.values.held() <= limits.max_entry_bytes);
    }

    /// Issue #1125: the decoded messages are bounded by their size, not their number: a channel of
    /// long messages stays within the figure, however few of them it takes to reach it.
    #[test]
    fn long_messages_are_bounded_by_their_bytes() {
      const COUNT: i64 = 300;
      const BODY_BYTES: usize = 64 * 1024;
      let limits = SealedStoreLimits {
        max_message_bytes: 1024 * 1024,
        ..SealedStoreLimits::default()
      };
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, limits).unwrap();
      for n in 0..COUNT {
        let mut long = numbered(0, n);
        long.content = crate::store::MessageContent::Text {
          body: "x".repeat(BODY_BYTES),
          mentions: Vec::new(),
          meta: Default::default(),
        };
        store.upsert_message(&long).unwrap();
        assert!(
          store.lock().messages.held() <= limits.max_message_bytes,
          "after write {n}"
        );
      }
      // Far fewer than the count limit allowed before, and the whole channel still reads.
      let held = store.lock().messages.held();
      assert!(
        held >= BODY_BYTES && held <= limits.max_message_bytes,
        "{held} bytes"
      );
      let all = store.messages(id(0), MessageFilter::All).unwrap();
      assert_eq!(all.len(), usize::try_from(COUNT).unwrap());
      assert!(store.lock().messages.held() <= limits.max_message_bytes);
    }

    /// Issue #155: opening a conversation reads the page it shows, however long the history. A cold
    /// store: only records are counted, and every one of them read is decrypted.
    #[cfg(feature = "ui")]
    #[test]
    fn the_first_page_of_a_large_channel_reads_that_page() {
      const MESSAGES: i64 = 50_000;
      const PAGE: usize = 50;
      /// The page, its feed and relations nodes, and the few entries a row looks at (the policy).
      const MAX_READS: usize = PAGE + 30;

      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let conversation = id::<ConversationId>(1);
      {
        let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
        for start in (0..MESSAGES).step_by(1_000) {
          crate::store::write_group(&store, || {
            for n in start..start + 1_000 {
              store.upsert_message(&numbered(1, n))?;
            }
            Ok::<_, StoreError>(())
          })
          .unwrap();
        }
        // The newest row has a reaction and a reply, far from the row's own place.
        let newest = numbered(1, MESSAGES - 1);
        let mut reaction = numbered(1, MESSAGES);
        reaction.content = crate::store::MessageContent::Reaction {
          target: newest.client_message_id,
          emoji: "+1".into(),
          is_added: true,
          maybe_custom: None,
        };
        store.upsert_message(&reaction).unwrap();
        let mut reply = numbered(1, MESSAGES + 1);
        reply.maybe_thread_id = Some(id(server_id(1, MESSAGES - 1)));
        store.upsert_message(&reply).unwrap();
      }

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let backend = crate::ui_backend::CoreChatBackend::new(
        std::rc::Rc::new(store),
        id(2),
        Box::new(crate::clock::ManualClock::new(0)),
      );
      records.reads.set(0);
      let count = usize::try_from(MESSAGES).unwrap();
      let (total, page) =
        teamcraft_client_api::backend::ChatBackend::message_page(&backend, conversation, count - PAGE, PAGE);
      let reads = records.reads.get();
      assert_eq!(total, count);
      assert_eq!(page.len(), PAGE);
      let newest = page.last().unwrap();
      assert_eq!(newest.reactions.len(), 1);
      assert_eq!(newest.reply_count, 1);
      assert!(reads <= MAX_READS, "{reads} records read for {PAGE} rows");

      records.reads.set(0);
      let tail = backend.feed_tail(conversation, None, PAGE);
      assert_eq!(tail.messages.len(), PAGE);
      assert!(tail.has_older);
      assert!(
        records.reads.get() <= MAX_READS,
        "{} records",
        records.reads.get()
      );
    }

    /// A message sent moves from the pending end of the index to its server ID.
    #[test]
    fn a_sent_message_moves_to_its_place() {
      let records = Records::default();
      let store = SealedStore::open_backend(
        &records,
        &SymmetricKey::generate(&mut OsRng),
        SealedStoreLimits::default(),
      )
      .unwrap();
      let conversation = id(7);
      store
        .upsert_message(&message(conversation, 1, Some(10), None, 1))
        .unwrap();
      let mut pending = message(conversation, 2, None, None, 2);
      store.upsert_message(&pending).unwrap();
      store
        .upsert_message(&message(conversation, 3, Some(30), None, 3))
        .unwrap();
      pending.maybe_server_id = Some(id(20));
      store.upsert_message(&pending).unwrap();
      let order: Vec<u8> = store
        .messages(conversation, MessageFilter::All)
        .unwrap()
        .iter()
        .map(|message| message.client_message_id.as_bytes()[0])
        .collect();
      assert_eq!(order, [1, 2, 3]);
      assert!(
        store
          .messages_at(conversation, MessageSlot::Pending)
          .unwrap()
          .is_empty()
      );
    }
  }

  mod catalog {
    use super::*;

    /// Issue #155: a store written before the catalog existed reads back whole.
    #[test]
    fn a_store_written_before_the_catalog_reads_back_whole() {
      let (records, key) = legacy_store();
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      check(&store);
    }

    /// Killed midway (here: stopped after two batches), the build goes on after the last batch it
    /// saved instead of starting over, and nothing is lost.
    #[test]
    fn an_interrupted_build_goes_on_where_it_stopped() {
      let (records, key) = legacy_store();
      let store = SealedStore::unbuilt(&records, &key, SealedStoreLimits::default()).unwrap();
      assert_eq!(store.build_catalog(Some(2)).unwrap(), BuildProgress::Interrupted);
      drop(store);

      records.reads.set(0);
      let total = records.map.lock().unwrap().len();
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      assert!(
        records.reads.get() < total,
        "the first two batches are not read again: {} of {total}",
        records.reads.get()
      );
      check(&store);
      assert!(matches!(
        store.read_catalog_state().unwrap(),
        Some(CatalogState::Complete { .. })
      ));
    }

    /// Issue #1127: the steps a browser takes between its yields: each is saved as it goes, the
    /// percentage only rises, and one who stops after any step finds the place again on the next open.
    #[test]
    fn a_stepped_build_rises_and_goes_on_from_where_it_stopped() {
      let (records, key) = legacy_store();
      let store = SealedStore::open_backend_to_build(&records, &key, SealedStoreLimits::default()).unwrap();
      let mut build = store.start_catalog_build().unwrap().unwrap();
      assert_eq!(build.percent(), 0);
      let mut last = 0;
      for _ in 0..2 {
        assert_eq!(store.step_catalog_build(&mut build).unwrap(), BuildStep::Advanced);
        assert!(build.percent() >= last);
        last = build.percent();
      }
      assert!(last > 0, "two of about nine batches are past the start");
      drop(store);

      let store = SealedStore::open_backend_to_build(&records, &key, SealedStoreLimits::default()).unwrap();
      let mut build = store.start_catalog_build().unwrap().unwrap();
      assert_eq!(
        build.percent(),
        last,
        "the reopened build starts where it stopped"
      );
      while store.step_catalog_build(&mut build).unwrap() == BuildStep::Advanced {
        assert!(build.percent() >= last);
        assert!(build.percent() < 100);
        last = build.percent();
      }
      check(&store);
      drop(store);

      let store = SealedStore::open_backend_to_build(&records, &key, SealedStoreLimits::default()).unwrap();
      assert!(store.start_catalog_build().unwrap().is_none(), "built once");
      check(&store);
    }

    /// A key that opens nothing is found in the first step, without writing anything that would
    /// make the next open with the right key believe a build is under way.
    #[test]
    fn a_stepped_build_with_another_key_is_the_wrong_key() {
      let (records, _) = legacy_store();
      let other = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend_to_build(&records, &other, SealedStoreLimits::default()).unwrap();
      let mut build = store.start_catalog_build().unwrap().unwrap();
      assert!(matches!(
        store.step_catalog_build(&mut build),
        Err(StoreError::WrongKey)
      ));
    }

    /// Issue #155: a catalog from before the feed's indexes (no version in its state) is built again
    /// under a new generation when the store opens, and a build killed midway goes on where it
    /// stopped.
    #[test]
    fn a_catalog_from_before_the_feed_indexes_gets_them() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      fill(&store);
      let old_generation = store.read_catalog_state().unwrap().unwrap().generation();
      let old_state = format!(r#"{{"state":"complete","generation":{old_generation}}}"#);
      store
        .grouped(|_| store.write_named(CATALOG_TABLE, META_KEY, old_state.as_bytes()))
        .unwrap();
      drop(store);

      let store = SealedStore::unbuilt(&records, &key, SealedStoreLimits::default()).unwrap();
      assert_eq!(store.build_catalog(Some(1)).unwrap(), BuildProgress::Interrupted);
      let state = store.read_catalog_state().unwrap().unwrap();
      assert!(matches!(
        state,
        CatalogState::Building {
          version: CATALOG_VERSION,
          ..
        }
      ));
      assert_ne!(state.generation(), old_generation);
      drop(store);

      records.reads.set(0);
      let total = records.map.lock().unwrap().len();
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      assert!(
        records.reads.get() < total,
        "the batch that was built is not read again: {} of {total}",
        records.reads.get()
      );
      let count = usize::try_from(MESSAGES_PER_CONVERSATION).unwrap();
      for conversation in 0..CONVERSATIONS {
        assert_eq!(store.feed_len(id(conversation)).unwrap(), count);
        let newest = store.feed_rows(id(conversation), count - 1, 1).unwrap();
        assert_eq!(
          newest,
          vec![numbered(conversation, MESSAGES_PER_CONVERSATION - 1)]
        );
      }
      assert!(matches!(
        store.read_catalog_state().unwrap(),
        Some(CatalogState::Complete {
          version: CATALOG_VERSION,
          ..
        })
      ));
    }

    /// Issue #1509: a catalog of version 2 knows no files. The store builds it again when it opens,
    /// and the Files view then finds documents and pictures through the index.
    #[test]
    fn a_catalog_from_before_the_files_index_gets_it() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      fill(&store);
      let mut document = numbered(1, MESSAGES_PER_CONVERSATION);
      document.content = media_content("application/pdf");
      let mut picture = numbered(1, MESSAGES_PER_CONVERSATION + 1);
      picture.content = media_content("image/png");
      store.upsert_message(&document).unwrap();
      store.upsert_message(&picture).unwrap();
      let old_generation = store.read_catalog_state().unwrap().unwrap().generation();
      let old_state = format!(r#"{{"state":"complete","generation":{old_generation},"version":2}}"#);
      store
        .grouped(|_| store.write_named(CATALOG_TABLE, META_KEY, old_state.as_bytes()))
        .unwrap();
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let state = store.read_catalog_state().unwrap().unwrap();
      assert!(matches!(
        state,
        CatalogState::Complete {
          version: CATALOG_VERSION,
          ..
        }
      ));
      assert_ne!(state.generation(), old_generation, "built again");
      let files = |kind| {
        store
          .attached_messages(id(1), kind, AttachedRange::Older(None), 10)
          .unwrap()
          .into_iter()
          .map(|stored| stored.client_message_id)
          .collect::<Vec<_>>()
      };
      assert_eq!(
        files(Attached::Any),
        [picture.client_message_id, document.client_message_id]
      );
      assert_eq!(files(Attached::Document), [document.client_message_id]);
      assert_eq!(files(Attached::Media), [picture.client_message_id]);
    }

    /// Issue #609: a catalog of version 3 knows no links. The store builds it again when it opens,
    /// and the Files & links tab then finds the messages with web links through the index.
    #[test]
    fn a_catalog_from_before_the_links_index_gets_it() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      fill(&store);
      let mut linked = numbered(1, MESSAGES_PER_CONVERSATION);
      linked.content = crate::store::MessageContent::Text {
        body: "See https://example.com/plan".into(),
        mentions: Vec::new(),
        meta: Default::default(),
      };
      store.upsert_message(&linked).unwrap();
      let old_generation = store.read_catalog_state().unwrap().unwrap().generation();
      // What a version-3 build wrote: the same entries without the links bit.
      let old_state = format!(r#"{{"state":"complete","generation":{old_generation},"version":3}}"#);
      store
        .grouped(|_| store.write_named(CATALOG_TABLE, META_KEY, old_state.as_bytes()))
        .unwrap();
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let state = store.read_catalog_state().unwrap().unwrap();
      assert!(matches!(
        state,
        CatalogState::Complete {
          version: CATALOG_VERSION,
          ..
        }
      ));
      assert_ne!(state.generation(), old_generation, "built again");
      let linked_ids: Vec<_> = store
        .attached_messages(id(1), Attached::Link, AttachedRange::Older(None), 10)
        .unwrap()
        .into_iter()
        .map(|stored| stored.client_message_id)
        .collect();
      assert_eq!(linked_ids, [linked.client_message_id]);
    }

    /// Issue #1757: the pinned panel of a conversation with 100,000 messages reads the relations
    /// index's root, the page that holds the pins, and the pinned records: what it lists, not the
    /// conversation (it read and decrypted all of it, 3 to 9 s on Android).
    #[test]
    fn the_pinned_panel_reads_only_the_pins() {
      const MESSAGES: i64 = 100_000;
      const CHANNEL: i64 = 7;
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let pinned_at = [3, MESSAGES / 2, MESSAGES - 2];
      for start in (0..MESSAGES).step_by(10_000) {
        crate::store::write_group(&store, || {
          for n in start..start + 10_000 {
            let mut stored = numbered(CHANNEL, n);
            stored.is_pinned = pinned_at.contains(&n);
            store.upsert_message(&stored)?;
          }
          Ok::<_, StoreError>(())
        })
        .unwrap();
      }
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::minimal()).unwrap();
      records.reads.set(0);
      let pinned: Vec<ClientMessageId> = store
        .pinned_messages(id(CHANNEL))
        .unwrap()
        .into_iter()
        .map(|stored| stored.client_message_id)
        .collect();
      let expected: Vec<ClientMessageId> = pinned_at.iter().map(|n| client_id(CHANNEL, *n)).collect();
      assert_eq!(pinned, expected, "in display order");
      assert!(
        records.reads.get() <= 2 + pinned_at.len(),
        "a root, a page and the pinned records: {} reads",
        records.reads.get()
      );

      // Unpinned, then the conversation removed: the index follows.
      let mut unpinned = numbered(CHANNEL, MESSAGES / 2);
      unpinned.is_pinned = false;
      store.upsert_message(&unpinned).unwrap();
      records.reads.set(0);
      assert_eq!(store.pinned_messages(id(CHANNEL)).unwrap().len(), 2);
      assert!(records.reads.get() <= 2 + pinned_at.len());
      store.delete_messages(id(CHANNEL)).unwrap();
      assert!(store.pinned_messages(id(CHANNEL)).unwrap().is_empty());
    }

    /// Issue #2440: the end of a backlog replays the controls since its newest page. In a
    /// conversation of 100,000 messages it reads the index from there and the control records in
    /// it, not the conversation: the whole read took 141 s on a phone, holding the engine's thread
    /// and the store's writer (a setting saved meanwhile waited 50 s).
    #[test]
    fn controls_from_a_point_read_only_the_range() {
      const MESSAGES: i64 = 100_000;
      const CHANNEL: i64 = 8;
      const FROM: i64 = MESSAGES - 50;
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let controls_at = [3, MESSAGES / 2, FROM, MESSAGES - 2];
      for start in (0..MESSAGES).step_by(10_000) {
        crate::store::write_group(&store, || {
          for n in start..start + 10_000 {
            let mut stored = numbered(CHANNEL, n);
            if controls_at.contains(&n) {
              stored.content = crate::store::MessageContent::Pin {
                target: client_id(CHANNEL, 0),
                is_pinned: true,
              };
            }
            store.upsert_message(&stored)?;
          }
          Ok::<_, StoreError>(())
        })
        .unwrap();
      }
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::minimal()).unwrap();
      records.reads.set(0);
      let from: MessageId = id(server_id(CHANNEL, FROM));
      let controls: Vec<ClientMessageId> = store
        .controls_from(id(CHANNEL), from)
        .unwrap()
        .into_iter()
        .map(|stored| stored.client_message_id)
        .collect();
      assert_eq!(
        controls,
        [client_id(CHANNEL, FROM), client_id(CHANNEL, MESSAGES - 2)]
      );
      assert!(
        records.reads.get() <= 8,
        "the index from there and two records, not 100,000: {} reads",
        records.reads.get()
      );
    }

    /// Issue #1757: a catalog of version 4 knows no pins. The store builds it again when it opens,
    /// and the pinned panel then finds the pins made before the upgrade through the index.
    #[test]
    fn a_catalog_from_before_the_pinned_index_gets_it() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      fill(&store);
      let mut pinned = numbered(1, 10);
      pinned.is_pinned = true;
      let mut later = numbered(1, MESSAGES_PER_CONVERSATION - 1);
      later.is_pinned = true;
      store.upsert_message(&later).unwrap();
      store.upsert_message(&pinned).unwrap();
      let old_generation = store.read_catalog_state().unwrap().unwrap().generation();
      // What a version-4 build wrote: the same indexes without the pins. Here the pins' entries are
      // taken out of the relations index, as version 4 never wrote them.
      store
        .grouped(|state| {
          store.relations(state, id(1), |nodes| {
            for message in [&pinned, &later] {
              sealed_index::remove(nodes, &Relation::Pinned.key_of(MessageKey::of(message)))?;
            }
            Ok(())
          })
        })
        .unwrap();
      assert!(store.pinned_messages(id(1)).unwrap().is_empty(), "no pins known");
      let old_state = format!(r#"{{"state":"complete","generation":{old_generation},"version":4}}"#);
      store
        .grouped(|_| store.write_named(CATALOG_TABLE, META_KEY, old_state.as_bytes()))
        .unwrap();
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let state = store.read_catalog_state().unwrap().unwrap();
      assert!(matches!(
        state,
        CatalogState::Complete {
          version: CATALOG_VERSION,
          ..
        }
      ));
      assert_ne!(state.generation(), old_generation, "built again");
      assert_eq!(store.pinned_messages(id(1)).unwrap(), vec![pinned, later]);
      assert!(store.pinned_messages(id(0)).unwrap().is_empty());
    }

    /// Issue #1790: in a conversation with 100,000 messages a thread, a person's mentions and the
    /// newest posts of a person read the relations index's root, the pages that hold them and their
    /// records: what they return, not the conversation.
    #[test]
    fn threads_mentions_and_posts_read_only_what_they_return() {
      const MESSAGES: i64 = 100_000;
      const CHANNEL: i64 = 7;
      let (me, peer) = (id::<UserId>(2), id::<UserId>(3));
      let thread = id::<ThreadId>(server_id(CHANNEL, 10));
      let replies = [11, MESSAGES / 2, MESSAGES - 3];
      let mentions = [5, 70_000, MESSAGES - 2];
      let peer_posts = [20, 21, MESSAGES - 1];
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      for start in (0..MESSAGES).step_by(10_000) {
        crate::store::write_group(&store, || {
          for n in start..start + 10_000 {
            store.upsert_message(&shaped(
              CHANNEL,
              n,
              thread,
              &replies,
              &mentions,
              &peer_posts,
              me,
              peer,
            ))?;
          }
          Ok::<_, StoreError>(())
        })
        .unwrap();
      }
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::minimal()).unwrap();
      let clients = |messages: Vec<StoredMessage>| -> Vec<ClientMessageId> {
        messages
          .into_iter()
          .map(|stored| stored.client_message_id)
          .collect()
      };
      let of = |ns: &[i64]| -> Vec<ClientMessageId> { ns.iter().map(|n| client_id(CHANNEL, *n)).collect() };
      let newest_first =
        |ns: &[i64]| -> Vec<ClientMessageId> { ns.iter().rev().map(|n| client_id(CHANNEL, *n)).collect() };

      records.reads.set(0);
      let in_thread = clients(
        store
          .messages(id(CHANNEL), MessageFilter::Thread(thread))
          .unwrap(),
      );
      assert_eq!(in_thread, of(&replies), "in display order");
      assert!(
        records.reads.get() <= 3 + replies.len(),
        "{} reads",
        records.reads.get()
      );

      records.reads.set(0);
      let mentioning = clients(
        store
          .user_messages(id(CHANNEL), me, UserLink::Mentioned, 50)
          .unwrap(),
      );
      assert_eq!(mentioning, newest_first(&mentions));
      assert!(
        records.reads.get() <= 3 + mentions.len(),
        "{} reads",
        records.reads.get()
      );

      records.reads.set(0);
      let posted = clients(
        store
          .user_messages(id(CHANNEL), peer, UserLink::Posted, 2)
          .unwrap(),
      );
      assert_eq!(posted, newest_first(&peer_posts[1..]), "the newest two");
      assert!(records.reads.get() <= 3 + 2, "{} reads", records.reads.get());

      // Everybody else posted the rest: the newest few of them are a few reads too.
      records.reads.set(0);
      let posted = store
        .user_messages(id(CHANNEL), id(1), UserLink::Posted, 5)
        .unwrap();
      assert_eq!(posted.len(), 5);
      assert!(records.reads.get() <= 3 + 5, "{} reads", records.reads.get());
    }

    /// The `n`th message of [`threads_mentions_and_posts_read_only_what_they_return`]: a reply of
    /// `thread`, a mention of `me` or a post of `peer` where the lists say so.
    #[allow(clippy::too_many_arguments)]
    fn shaped(
      conversation: i64,
      n: i64,
      thread: ThreadId,
      replies: &[i64],
      mentions: &[i64],
      peer_posts: &[i64],
      me: UserId,
      peer: UserId,
    ) -> StoredMessage {
      let mut stored = numbered(conversation, n);
      if replies.contains(&n) {
        stored.maybe_thread_id = Some(thread);
      }
      if mentions.contains(&n) {
        stored.content = crate::store::MessageContent::Text {
          body: "hi".into(),
          mentions: vec![me],
          meta: Default::default(),
        };
      }
      if peer_posts.contains(&n) {
        stored.sender_user_id = peer;
      }
      stored
    }

    /// Issue #1790: a catalog of version 5 knows no threads, mentions or posts. The store builds it
    /// again when it opens, and the reads then find those written before the upgrade.
    #[test]
    fn a_catalog_from_before_the_thread_and_people_indexes_gets_them() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      fill(&store);
      let (me, peer) = (id::<UserId>(2), id::<UserId>(3));
      let thread = id::<ThreadId>(server_id(1, 10));
      let shaped_at = |n| shaped(1, n, thread, &[11, 12], &[11, 30], &[30], me, peer);
      let written: Vec<StoredMessage> = [11, 12, 30].into_iter().map(shaped_at).collect();
      for stored in &written {
        store.upsert_message(stored).unwrap();
      }
      let old_generation = store.read_catalog_state().unwrap().unwrap().generation();
      // What a version-5 build wrote: the same indexes without these relations.
      store
        .grouped(|state| {
          store.relations(state, id(1), |nodes| {
            for message in &written {
              for relation in Relation::of(message) {
                if matches!(
                  relation,
                  Relation::InThread(_) | Relation::Mentions(_) | Relation::PostedBy(_)
                ) {
                  sealed_index::remove(nodes, &relation.key_of(MessageKey::of(message)))?;
                }
              }
            }
            Ok(())
          })
        })
        .unwrap();
      assert!(
        store
          .messages(id(1), MessageFilter::Thread(thread))
          .unwrap()
          .is_empty(),
        "no thread known"
      );
      let old_state = format!(r#"{{"state":"complete","generation":{old_generation},"version":5}}"#);
      store
        .grouped(|_| store.write_named(CATALOG_TABLE, META_KEY, old_state.as_bytes()))
        .unwrap();
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let state = store.read_catalog_state().unwrap().unwrap();
      assert!(matches!(
        state,
        CatalogState::Complete {
          version: CATALOG_VERSION,
          ..
        }
      ));
      assert_ne!(state.generation(), old_generation, "built again");
      assert_eq!(
        store.messages(id(1), MessageFilter::Thread(thread)).unwrap(),
        written[..2]
      );
      assert_eq!(
        store.user_messages(id(1), me, UserLink::Mentioned, 10).unwrap(),
        vec![written[2].clone(), written[0].clone()]
      );
      assert_eq!(
        store.user_messages(id(1), peer, UserLink::Posted, 10).unwrap(),
        vec![written[2].clone()]
      );
      assert!(
        store
          .user_messages(id(0), me, UserLink::Mentioned, 10)
          .unwrap()
          .is_empty()
      );
    }

    /// What building the catalog again for version 3 costs on a large store (#1509): every record
    /// is opened once. A measurement, not a check:
    /// `cargo test --release -p teamcraft-core --all-features --lib -- --ignored --nocapture
    /// measure_the_catalog_rebuild`.
    #[test]
    #[ignore = "a measurement: run by hand with --release"]
    #[allow(clippy::print_stderr, reason = "the numbers are what this test is for")]
    fn measure_the_catalog_rebuild() {
      const MESSAGES: i64 = 100_000;
      const CONVERSATIONS: i64 = 300;
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      for start in (0..MESSAGES).step_by(1_000) {
        crate::store::write_group(&store, || {
          for n in start..start + 1_000 {
            let mut stored = numbered(n % CONVERSATIONS, n);
            if n % 20 == 0 {
              stored.content = media_content("application/pdf");
            }
            store.upsert_message(&stored)?;
          }
          Ok::<_, StoreError>(())
        })
        .unwrap();
      }
      let generation = store.read_catalog_state().unwrap().unwrap().generation();
      let old_state = format!(r#"{{"state":"complete","generation":{generation},"version":2}}"#);
      store
        .grouped(|_| store.write_named(CATALOG_TABLE, META_KEY, old_state.as_bytes()))
        .unwrap();
      drop(store);
      let records_total = records.map.lock().unwrap().len();
      let started = std::time::Instant::now();
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let elapsed = started.elapsed();
      eprintln!(
        "catalog 2 -> 3: {records_total} records in {:.0} ms, {:.1} us per record",
        elapsed.as_secs_f64() * 1000.0,
        elapsed.as_secs_f64() * 1e6 / f64::from(u32::try_from(records_total).unwrap())
      );
      assert_eq!(
        store
          .attached_messages(id(0), Attached::Document, AttachedRange::Older(None), 1)
          .unwrap()
          .len(),
        1
      );
    }

    /// A row the feed lists whose message says otherwise is left out, and the catalog is built again.
    #[test]
    fn a_feed_index_that_disagrees_with_a_message_is_built_again() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let conversation = id(1);
      let kept = numbered(1, 0);
      let mut gone = numbered(1, 1);
      store.upsert_message(&kept).unwrap();
      store.upsert_message(&gone).unwrap();
      // The record changes as a writer that doesn't keep the feed index would change it.
      gone.content = crate::store::MessageContent::Deleted;
      let record_id = store.message_id(conversation, gone.client_message_id);
      let record = Record::Message {
        message: Box::new(gone),
      };
      let sealed = seal_record(&store.keys, &record_id, &record).unwrap();
      records.map.lock().unwrap().insert(record_id, sealed);
      store.lock().messages.clear();

      assert_eq!(store.feed_rows(conversation, 0, 10).unwrap(), vec![kept]);
      assert_eq!(store.feed_len(conversation).unwrap(), 1);
    }

    /// Records as the versions before the catalog wrote them: the same records, no catalog.
    fn legacy_store() -> (Records, SymmetricKey) {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let keys = LocalStoreKeys::derive(&key);
      let store = SealedStore::unbuilt(&records, &key, SealedStoreLimits::default()).unwrap();
      let write = |id: LookupId, record: Record| {
        let sealed = seal_record(&keys, &id, &record).unwrap();
        records.map.lock().unwrap().insert(id, sealed);
      };
      for conversation in 0..CONVERSATIONS {
        for n in 0..MESSAGES_PER_CONVERSATION {
          let stored = numbered(conversation, n);
          let id = store.message_id(stored.conversation_id, stored.client_message_id);
          write(
            id,
            Record::Message {
              message: Box::new(stored),
            },
          );
        }
      }
      for n in 0..100 {
        write(
          store.entry_id(Table::Users.name(), &n.to_string()),
          Record::Entry {
            table: Table::Users.name().into(),
            key: n.to_string(),
            value: Base64Bytes::new(vec![u8::try_from(n).unwrap(); 8]),
          },
        );
      }
      // A table of a newer version stays on disk, unlisted.
      write(
        store.entry_id("from_the_future", "1"),
        Record::Entry {
          table: "from_the_future".into(),
          key: "1".into(),
          value: Base64Bytes::new(vec![1]),
        },
      );
      (records, key)
    }

    fn check(store: &SealedStore<&Records>) {
      for conversation in 0..CONVERSATIONS {
        let all = store.messages(id(conversation), MessageFilter::All).unwrap();
        assert_eq!(all.len(), usize::try_from(MESSAGES_PER_CONVERSATION).unwrap());
        assert!(all.windows(2).all(|pair| pair[0].sort_key() < pair[1].sort_key()));
        assert_eq!(
          store
            .edge_server_id(id(conversation), MessageEdge::Newest)
            .unwrap(),
          Some(id(server_id(conversation, MESSAGES_PER_CONVERSATION - 1)))
        );
      }
      let users = store.list(Table::Users).unwrap();
      assert_eq!(users.len(), 100);
      assert_eq!(store.get(Table::Users, "42").unwrap(), Some(vec![42; 8]));
    }
  }

  /// Issue #1833: the browser's index of word prefixes, which its search reads instead of every
  /// message.
  mod words {
    use teamcraft_client_api::search::find_ci;

    use super::*;
    use crate::store::MessageContent;

    const CHANNEL: i64 = 1;
    const TEXTS: [&str; 8] = [
      "Meeting notes from Monday",
      "please review the PR before lunch",
      "Rechnung 2026-11 an Kunde A",
      "größere Änderung am Server",
      "the build broke again, see build-log",
      "Lunch? Pizza at noon",
      "",
      "notes: server restart at 23:00",
    ];

    /// What the index lets through, checked against the text, is what substring search finds
    /// where the term starts a word, and never less.
    #[test]
    fn candidates_agree_with_substring_search_on_word_prefixes() {
      let records = with_words();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      write_texts(&store);
      let mut file = numbered(CHANNEL, 50);
      file.content = media_content("application/pdf");
      store.upsert_message(&file).unwrap();
      let file_name = file.searchable_text().unwrap().to_string();
      let mut event = numbered(CHANNEL, 51);
      event.content = MessageContent::Deleted;
      store.upsert_message(&event).unwrap();
      let all = store.messages(id(CHANNEL), MessageFilter::All).unwrap();

      let file_word = file_name
        .split(|character: char| !character.is_alphanumeric())
        .find(|word| !word.is_empty())
        .unwrap()
        .to_string();
      for term in [
        "mee", "notes", "MON", "pr", "lunch", "rech", "2026", "11", "kunde", "grö", "ÄND", "serv", "server",
        "build", "build-l", "log", "23:00", "pizza", "zebra", "a", "n", &file_word,
      ] {
        let found = found(&store, term);
        let starting_a_word: Vec<ClientMessageId> = all
          .iter()
          .filter(|message| {
            message
              .searchable_text()
              .is_some_and(|text| starts_a_word(text, term))
          })
          .map(|message| message.client_message_id)
          .collect();
        let substring: Vec<ClientMessageId> = all
          .iter()
          .filter(|message| {
            message
              .searchable_text()
              .is_some_and(|text| find_ci(text, term).is_some())
          })
          .map(|message| message.client_message_id)
          .collect();
        assert!(
          starting_a_word.iter().all(|wanted| found.contains(wanted)),
          "{term}: {found:?} misses some of {starting_a_word:?}"
        );
        assert!(
          found.iter().all(|hit| substring.contains(hit)),
          "{term}: {found:?} beyond {substring:?}"
        );
      }
    }

    #[test]
    fn edits_and_deletions_move_the_index() {
      let records = with_words();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let mut stored = text(CHANNEL, 1, "alpha beta");
      store.upsert_message(&stored).unwrap();
      store.upsert_message(&text(CHANNEL, 2, "alphabet soup")).unwrap();
      assert_eq!(found(&store, "alp").len(), 2);

      stored.content = text(CHANNEL, 1, "gamma delta").content;
      store.upsert_message(&stored).unwrap();
      assert_eq!(found(&store, "alp"), [client_id(CHANNEL, 2)]);
      assert_eq!(found(&store, "gam"), [client_id(CHANNEL, 1)]);

      store.delete_message(id(CHANNEL), client_id(CHANNEL, 1)).unwrap();
      assert!(found(&store, "gam").is_empty());
      let mut tombstone = text(CHANNEL, 2, "");
      tombstone.content = MessageContent::Deleted;
      store.upsert_message(&tombstone).unwrap();
      assert!(found(&store, "alp").is_empty());

      store.upsert_message(&text(CHANNEL, 3, "omega")).unwrap();
      store.delete_messages(id(CHANNEL)).unwrap();
      assert!(found(&store, "ome").is_empty());
      drop(store);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      assert!(found(&store, "ome").is_empty());
    }

    /// A store from before the index (or any store without it) builds it once when the browser opens
    /// it; one whose backend keeps none has none to offer.
    #[test]
    fn a_catalog_without_word_indexes_gets_them_once() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      write_texts(&store);
      assert_eq!(store.word_candidates(id(CHANNEL), &probe("notes")).unwrap(), None);
      let old_generation = store.read_catalog_state().unwrap().unwrap().generation();
      drop(store);

      records.indexes_words.set(true);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let state = store.read_catalog_state().unwrap().unwrap();
      assert!(state.is_complete_for(true));
      assert_ne!(state.generation(), old_generation, "built again");
      assert_eq!(
        found(&store, "notes"),
        [client_id(CHANNEL, 0), client_id(CHANNEL, 7)]
      );
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      assert_eq!(
        store.read_catalog_state().unwrap().unwrap().generation(),
        state.generation(),
        "built once"
      );
    }

    /// A build of the word indexes stopped midway (a reload) goes on from there, and finds all.
    #[test]
    fn an_interrupted_build_of_the_word_indexes_goes_on() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      fill(&store);
      write_texts(&store);
      drop(store);

      records.indexes_words.set(true);
      let store = SealedStore::unbuilt(&records, &key, SealedStoreLimits::default()).unwrap();
      assert_eq!(store.build_catalog(Some(1)).unwrap(), BuildProgress::Interrupted);
      let maybe_state = store.read_catalog_state().unwrap();
      assert!(matches!(
        maybe_state,
        Some(CatalogState::Building { has_words: true, .. })
      ));
      drop(store);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      let state = store.read_catalog_state().unwrap().unwrap();
      assert!(state.is_complete_for(true));
      assert_eq!(state.generation(), maybe_state.unwrap().generation(), "went on");
      assert_eq!(
        found(&store, "notes"),
        [client_id(CHANNEL, 0), client_id(CHANNEL, 7)]
      );
      assert_eq!(
        found(&store, "message").len(),
        usize::try_from(MESSAGES_PER_CONVERSATION).unwrap() - TEXTS.len()
      );
    }

    #[test]
    fn a_damaged_word_index_is_built_again() {
      let records = with_words();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      write_texts(&store);
      let generation = store.read_catalog_state().unwrap().unwrap().generation();
      drop(store);
      let root = store_entry(&records, &key, &format!("{generation:016x}/w/{CHANNEL}/r"));
      records.map.lock().unwrap().insert(root, vec![1; 64]);

      let store = SealedStore::open_backend(&records, &key, SealedStoreLimits::default()).unwrap();
      assert_eq!(
        found(&store, "notes"),
        [client_id(CHANNEL, 0), client_id(CHANNEL, 7)]
      );
      assert_ne!(
        store.read_catalog_state().unwrap().unwrap().generation(),
        generation,
        "built again"
      );
    }

    fn with_words() -> Records {
      let records = Records::default();
      records.indexes_words.set(true);
      records
    }

    fn write_texts(store: &SealedStore<&Records>) {
      for (n, body) in (0..).zip(TEXTS) {
        store.upsert_message(&text(CHANNEL, n, body)).unwrap();
      }
    }

    fn text(conversation: i64, n: i64, body: &str) -> StoredMessage {
      let mut stored = numbered(conversation, n);
      stored.content = MessageContent::Text {
        body: body.into(),
        mentions: Vec::new(),
        meta: Default::default(),
      };
      stored
    }

    fn probe(term: &str) -> WordProbe {
      WordProbe::of_terms([term])
    }

    /// The messages the index lets through for `term` that hold it, as search checks them.
    fn found(store: &SealedStore<&Records>, term: &str) -> Vec<ClientMessageId> {
      store
        .word_candidates(id(CHANNEL), &probe(term))
        .unwrap()
        .unwrap()
        .into_iter()
        .filter(|message| find_ci(message.searchable_text().unwrap(), term).is_some())
        .map(|message| message.client_message_id)
        .collect()
    }

    /// Whether `term` occurs in `text` where a word starts.
    fn starts_a_word(text: &str, term: &str) -> bool {
      text.char_indices().any(|(offset, _)| {
        let is_word_start = text[..offset]
          .chars()
          .next_back()
          .is_none_or(|before| !before.is_alphanumeric());
        is_word_start && find_ci(&text[offset..], term).is_some_and(|(start, _)| start == 0)
      })
    }

    fn store_entry(records: &Records, key: &SymmetricKey, name: &str) -> LookupId {
      SealedStore::unbuilt(records, key, SealedStoreLimits::default())
        .unwrap()
        .entry_id(CATALOG_TABLE, name)
    }
  }

  /// The catalog is derived data: whatever happens to it, the records decide and the store goes on.
  mod repair {
    use super::*;

    const CHANNEL: i64 = 1;
    const MESSAGES: i64 = 100;

    #[test]
    fn a_notification_reads_what_the_whole_message_says() {
      let (records, key) = filled();
      for n in [0, 5, MESSAGES - 1] {
        let server = id(server_id(CHANNEL, n));
        // From the record alone, then from the cache the whole read filled.
        let cold = open(&records, &key)
          .shown_message_by_server_id(id(CHANNEL), server)
          .unwrap();
        let store = open(&records, &key);
        let whole = store.message_by_server_id(id(CHANNEL), server).unwrap();
        assert!(whole.is_some());
        assert_eq!(cold, whole.as_ref().map(ShownMessage::from));
        assert_eq!(
          store.shown_message_by_server_id(id(CHANNEL), server).unwrap(),
          cold
        );
      }
      let missing = id(server_id(CHANNEL, MESSAGES + 1));
      assert_eq!(
        open(&records, &key)
          .shown_message_by_server_id(id(CHANNEL), missing)
          .unwrap(),
        None
      );
    }

    #[test]
    fn a_tampered_index_page_is_built_again() {
      let (records, key) = filled();
      let page = page_id(&records, &key);
      records.map.lock().unwrap().insert(page, vec![1; 64]);
      assert_all_listed(&open(&records, &key));
    }

    #[test]
    fn a_missing_index_page_is_built_again() {
      let (records, key) = filled();
      let page = page_id(&records, &key);
      records.map.lock().unwrap().remove(&page);
      assert_all_listed(&open(&records, &key));
    }

    /// An older copy of a page is sealed correctly but lists less than its root says.
    #[test]
    fn a_rolled_back_index_page_is_built_again() {
      let (records, key) = filled();
      let page = page_id(&records, &key);
      let old = records.map.lock().unwrap()[&page].clone();
      open(&records, &key)
        .upsert_message(&numbered(CHANNEL, MESSAGES))
        .unwrap();
      records.map.lock().unwrap().insert(page, old);
      let store = open(&records, &key);
      assert_eq!(
        store.messages(id(CHANNEL), MessageFilter::All).unwrap().len(),
        usize::try_from(MESSAGES + 1).unwrap()
      );
    }

    #[test]
    fn a_damaged_catalog_state_never_makes_the_store_unreadable() {
      let (records, key) = filled();
      let meta = open(&records, &key).entry_id(CATALOG_TABLE, META_KEY);
      records.map.lock().unwrap().insert(meta, vec![1; 64]);
      assert_all_listed(&open(&records, &key));
    }

    /// The cursor of a catch-up must not move past a message that isn't there.
    #[test]
    fn an_entry_without_its_record_is_no_edge() {
      let (records, key) = filled();
      let store = open(&records, &key);
      let newest = store.message_id(id(CHANNEL), client_id(CHANNEL, MESSAGES - 1));
      drop(store);
      records.map.lock().unwrap().remove(&newest);
      let store = open(&records, &key);
      assert_eq!(
        store.edge_server_id(id(CHANNEL), MessageEdge::Newest).unwrap(),
        Some(id(server_id(CHANNEL, MESSAGES - 2)))
      );
      assert_eq!(
        store.messages(id(CHANNEL), MessageFilter::All).unwrap().len(),
        usize::try_from(MESSAGES - 1).unwrap()
      );
    }

    /// Issue #1126: a catch-up writes its messages as one group; one message whose earlier
    /// version doesn't read must not fail the group again on every retry.
    #[test]
    fn a_damaged_earlier_version_does_not_fail_a_group_of_writes() {
      let (records, key) = filled();
      let store = open(&records, &key);
      let damaged = store.message_id(id(CHANNEL), client_id(CHANNEL, 5));
      drop(store);
      records.map.lock().unwrap().insert(damaged, vec![1; 64]);

      let store = open(&records, &key);
      let mut fresh = numbered(CHANNEL, 5);
      fresh.maybe_server_id = Some(id(server_id(CHANNEL, 5)));
      let catch_up = [
        numbered(CHANNEL, MESSAGES),
        fresh.clone(),
        numbered(CHANNEL, MESSAGES + 1),
      ];
      crate::store::write_group(&store, || {
        for message in &catch_up {
          store.upsert_message(message)?;
        }
        Ok::<_, StoreError>(())
      })
      .unwrap();

      assert_eq!(
        store.message(id(CHANNEL), client_id(CHANNEL, 5)).unwrap(),
        Some(fresh)
      );
      assert_eq!(
        store.messages(id(CHANNEL), MessageFilter::All).unwrap().len(),
        usize::try_from(MESSAGES + 2).unwrap()
      );
    }

    #[test]
    fn a_damaged_message_can_be_deleted() {
      let (records, key) = filled();
      let store = open(&records, &key);
      let damaged = store.message_id(id(CHANNEL), client_id(CHANNEL, 5));
      drop(store);
      records.map.lock().unwrap().insert(damaged, vec![1; 64]);

      let store = open(&records, &key);
      store.delete_message(id(CHANNEL), client_id(CHANNEL, 5)).unwrap();
      assert!(!records.map.lock().unwrap().contains_key(&damaged));
    }

    #[test]
    fn a_record_at_another_place_than_its_entry_says_is_not_answered_for_it() {
      let (records, key) = filled();
      let keys = LocalStoreKeys::derive(&key);
      let store = open(&records, &key);
      let moved_id = store.message_id(id(CHANNEL), client_id(CHANNEL, 5));
      let mut moved = numbered(CHANNEL, 5);
      moved.maybe_server_id = Some(id(server_id(CHANNEL, MESSAGES + 50)));
      let sealed = seal_record(
        &keys,
        &moved_id,
        &Record::Message {
          message: Box::new(moved),
        },
      )
      .unwrap();
      drop(store);
      records.map.lock().unwrap().insert(moved_id, sealed);

      let shown = open(&records, &key)
        .shown_message_by_server_id(id(CHANNEL), id(server_id(CHANNEL, 5)))
        .unwrap();
      assert!(shown.is_none());
      let store = open(&records, &key);
      let at_old_place = store
        .message_by_server_id(id(CHANNEL), id(server_id(CHANNEL, 5)))
        .unwrap();
      assert!(at_old_place.is_none());
      assert_eq!(
        store.edge_server_id(id(CHANNEL), MessageEdge::Newest).unwrap(),
        Some(id(server_id(CHANNEL, MESSAGES + 50))),
        "built again from the records"
      );
    }

    #[test]
    fn a_new_generation_leaves_no_node_of_the_old_one() {
      let (records, key) = filled();
      let page = page_id(&records, &key);
      let store = open(&records, &key);
      let root = store.entry_id(CATALOG_TABLE, &root_key_of(&store));
      drop(store);
      records.map.lock().unwrap().insert(page, vec![1; 64]);
      assert_all_listed(&open(&records, &key));
      // The damaged page opens no more, so nobody can tell it from a damaged record: it stays,
      // never read again.
      assert!(!records.map.lock().unwrap().contains_key(&root));
    }

    #[test]
    fn deleting_a_conversation_also_takes_records_its_index_doesnt_list() {
      let (records, key) = filled();
      let keys = LocalStoreKeys::derive(&key);
      let store = open(&records, &key);
      let stray = numbered(CHANNEL, MESSAGES + 1);
      let stray_id = store.message_id(stray.conversation_id, stray.client_message_id);
      let sealed = seal_record(
        &keys,
        &stray_id,
        &Record::Message {
          message: Box::new(stray),
        },
      )
      .unwrap();
      records.map.lock().unwrap().insert(stray_id, sealed);

      store.delete_messages(id(CHANNEL)).unwrap();

      assert!(!records.map.lock().unwrap().contains_key(&stray_id));
      assert!(
        store
          .messages(id(CHANNEL), MessageFilter::All)
          .unwrap()
          .is_empty()
      );
    }

    /// The notification extension and the service worker never run the build.
    #[test]
    fn a_process_that_may_not_build_leaves_an_old_store_alone() {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let keys = LocalStoreKeys::derive(&key);
      let store = SealedStore::unbuilt(&records, &key, SealedStoreLimits::minimal()).unwrap();
      let stored = numbered(CHANNEL, 0);
      let message_id = store.message_id(stored.conversation_id, stored.client_message_id);
      let sealed = seal_record(
        &keys,
        &message_id,
        &Record::Message {
          message: Box::new(stored),
        },
      )
      .unwrap();
      let entry_id = store.entry_id(Table::Users.name(), "1");
      let entry = seal_record(
        &keys,
        &entry_id,
        &Record::Entry {
          table: Table::Users.name().into(),
          key: "1".into(),
          value: Base64Bytes::new(vec![7]),
        },
      )
      .unwrap();
      drop(store);
      records
        .map
        .lock()
        .unwrap()
        .extend([(message_id, sealed), (entry_id, entry)]);

      let store =
        SealedStore::open_backend_without_building(&records, &key, SealedStoreLimits::minimal()).unwrap();
      assert_eq!(store.get(Table::Users, "1").unwrap(), Some(vec![7]));
      assert_eq!(
        store
          .message_by_server_id(id(CHANNEL), id(server_id(CHANNEL, 0)))
          .unwrap(),
        None,
        "not found, so it is fetched"
      );
      store.put(Table::Users, "2", &[8]).unwrap();
      assert_eq!(store.get(Table::Users, "2").unwrap(), Some(vec![8]));
      assert_eq!(
        store.read_catalog_state().unwrap(),
        None,
        "the owner still builds it"
      );
      assert_eq!(records.map.lock().unwrap().len(), 3, "no catalog record written");
    }

    fn filled() -> (Records, SymmetricKey) {
      let records = Records::default();
      let key = SymmetricKey::generate(&mut OsRng);
      let store = open(&records, &key);
      crate::store::write_group(&store, || {
        for n in 0..MESSAGES {
          store.upsert_message(&numbered(CHANNEL, n))?;
        }
        Ok::<_, StoreError>(())
      })
      .unwrap();
      drop(store);
      (records, key)
    }

    fn open<'a>(records: &'a Records, key: &SymmetricKey) -> SealedStore<&'a Records> {
      SealedStore::open_backend(records, key, SealedStoreLimits::default()).unwrap()
    }

    fn assert_all_listed(store: &SealedStore<&Records>) {
      assert_eq!(
        store.messages(id(CHANNEL), MessageFilter::All).unwrap().len(),
        usize::try_from(MESSAGES).unwrap()
      );
    }

    /// The record of the channel's first (here its only) index page.
    fn page_id(records: &Records, key: &SymmetricKey) -> LookupId {
      let store = open(records, key);
      let root = root_key_of(&store);
      store.entry_id(CATALOG_TABLE, &format!("{}0", root.trim_end_matches('r')))
    }

    fn root_key_of(store: &SealedStore<&Records>) -> String {
      let generation = store.lock().maybe_catalog.as_ref().unwrap().generation();
      format!("{generation:016x}/m/{CHANNEL}/r")
    }
  }

  /// A backend that keeps the sealed bytes in a map and counts the records it reads.
  #[derive(Default)]
  struct Records {
    map: Mutex<BTreeMap<LookupId, Vec<u8>>>,
    reads: Cell<usize>,
    /// How the next lazy put goes wrong, if it does.
    put_trouble: Cell<PutTrouble>,
    failed_groups: Cell<usize>,
    /// Keeps word indexes, as the browser's backend does.
    indexes_words: Cell<bool>,
  }

  #[derive(Clone, Copy, Default)]
  enum PutTrouble {
    #[default]
    None,
    SealFails,
    Panics,
  }

  impl RecordBackend for &Records {
    fn indexes_words(&self) -> bool {
      self.indexes_words.get()
    }

    fn put_record(&self, id: &LookupId, sealed: &[u8]) -> Result<(), StoreError> {
      self.map.lock().unwrap().insert(*id, sealed.to_vec());
      Ok(())
    }

    fn put_lazy(&self, id: &LookupId, _size_hint: usize, seal: LazySeal) -> Result<(), StoreError> {
      match self.put_trouble.take() {
        PutTrouble::None => self.put_record(id, &seal()?),
        PutTrouble::SealFails => Err(StoreError::Database("made to fail".into())),
        PutTrouble::Panics => panic!("made to panic"),
      }
    }

    fn fail_group(&self) {
      self.failed_groups.set(self.failed_groups.get() + 1);
    }

    fn delete_record(&self, id: &LookupId) -> Result<(), StoreError> {
      self.map.lock().unwrap().remove(id);
      Ok(())
    }

    fn get_record(&self, id: &LookupId) -> Result<Option<Vec<u8>>, StoreError> {
      self.reads.set(self.reads.get() + 1);
      Ok(self.map.lock().unwrap().get(id).cloned())
    }

    fn records_after(
      &self,
      maybe_after: Option<&LookupId>,
      limit: usize,
    ) -> Result<Vec<(LookupId, Vec<u8>)>, StoreError> {
      let records = self.map.lock().unwrap();
      let range = match maybe_after {
        Some(after) => records.range((Bound::Excluded(*after), Bound::Unbounded)),
        None => records.range(..),
      };
      let batch: Vec<_> = range
        .take(limit)
        .map(|(id, sealed)| (*id, sealed.clone()))
        .collect();
      self.reads.set(self.reads.get() + batch.len());
      Ok(batch)
    }
  }

  /// Issue #1790: what the UI shows of a large conversation through the store's indexes reads what
  /// it shows, not the conversation, also through the UI's message cache (which the conversation
  /// isn't in): the thread view and marking it read, the conversation's last activity, recent
  /// mentions, the sent list and the conversation's files; the first build of the activity feed and
  /// a page of the conversation's files (issue #1814).
  #[cfg(feature = "ui")]
  mod ui_reads {
    use teamcraft_client_api::backend::{ChatBackend, SearchBackend};
    use teamcraft_proto::{
      ChannelModeration, ConversationKind, ConversationResponse, ConversationVisibility, HistoryPolicy,
    };

    use super::*;
    use crate::command::CoreCommand;
    use crate::store::{DEFAULT_MESSAGE_CACHE_BYTES, MessageContent, TrackedStore};
    use crate::ui_backend::CoreChatBackend;

    const MESSAGES: i64 = 20_000;
    const CHANNEL: i64 = 7;
    /// Reads of tables (the conversation's record, users, settings) and of the indexes besides
    /// what is shown: a whole read of the conversation reads every one of its messages.
    const MAX_READS: usize = 60;

    #[test]
    fn what_the_lists_show_of_a_large_conversation_is_all_they_read() {
      let me = id::<UserId>(2);
      let thread = id::<ThreadId>(server_id(CHANNEL, 10));
      let replies = [11, MESSAGES / 2, MESSAGES - 5];
      let mentions = [5, MESSAGES - 4];
      let mine = [MESSAGES / 2 + 1, MESSAGES - 5, MESSAGES - 3];
      let records: &'static Records = Box::leak(Box::default());
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(records, &key, SealedStoreLimits::default()).unwrap();
      for start in (0..MESSAGES).step_by(5_000) {
        crate::store::write_group(&store, || {
          for n in start..start + 5_000 {
            let mut stored = numbered(CHANNEL, n);
            if replies.contains(&n) {
              stored.maybe_thread_id = Some(thread);
            }
            if mine.contains(&n) {
              stored.sender_user_id = me;
            }
            if mentions.contains(&n) {
              stored.content = MessageContent::Text {
                body: format!("@me {n}"),
                mentions: vec![me],
                meta: Default::default(),
              };
            }
            if (MESSAGES - 8..=MESSAGES - 6).contains(&n) {
              stored.content = media_content("image/png");
            }
            store.upsert_message(&stored)?;
          }
          Ok::<_, StoreError>(())
        })
        .unwrap();
      }
      let mut pending = message(id(CHANNEL), 0, None, None, 3 * MESSAGES);
      pending.client_message_id = client_id(CHANNEL, -1);
      pending.sender_user_id = me;
      store.upsert_message(&pending).unwrap();
      crate::records::put_json(
        &store,
        Table::Conversations,
        &id::<ConversationId>(CHANNEL).to_string(),
        &channel(),
      )
      .unwrap();
      drop(store);

      let store = SealedStore::open_backend(records, &key, SealedStoreLimits::minimal()).unwrap();
      let tracked = TrackedStore::with_message_cache(store, DEFAULT_MESSAGE_CACHE_BYTES);
      let backend = CoreChatBackend::new(tracked, me, Box::new(crate::clock::ManualClock::new(0)));
      let conversation = id::<ConversationId>(CHANNEL);
      let message_id = |n: i64| id::<MessageId>(server_id(CHANNEL, n));
      let reads = |what: &str, read: &mut dyn FnMut()| {
        records.reads.set(0);
        read();
        assert!(
          records.reads.get() <= MAX_READS,
          "{what}: {} reads",
          records.reads.get()
        );
      };

      reads("the thread", &mut || {
        let shown: Vec<MessageId> = backend
          .thread(conversation, thread)
          .iter()
          .map(|message| message.id)
          .collect();
        let expected: Vec<MessageId> = [10].iter().chain(&replies).map(|n| message_id(*n)).collect();
        assert_eq!(shown, expected);
      });
      reads("marking the thread read", &mut || {
        backend.mark_thread_read(conversation, thread);
      });
      assert!(backend.drain_commands().contains(&CoreCommand::MarkThreadRead {
        conversation,
        thread,
        message: message_id(MESSAGES - 5),
      }));
      reads("the last activity", &mut || {
        assert_eq!(backend.last_activity(conversation), Some(3 * MESSAGES));
      });
      reads("recent mentions", &mut || {
        let shown: Vec<MessageId> = backend
          .recent_mentions()
          .iter()
          .map(|hit| hit.message.id)
          .collect();
        assert_eq!(shown, [message_id(MESSAGES - 4), message_id(5)]);
      });
      reads("the sent list", &mut || {
        let sent: Vec<MessageId> = backend
          .sent_messages(None)
          .iter()
          .map(|item| item.message)
          .collect();
        let expected: Vec<MessageId> = mine.iter().rev().map(|n| message_id(*n)).collect();
        assert_eq!(sent, expected);
      });
      // Issue #1814: the first build of the activity feed reads my mentions and posts, the threads
      // they are in and the feed's newest rows, not the conversation.
      reads("the activity feed", &mut || {
        let mut shown: Vec<MessageId> = backend.activity().items.iter().map(|item| item.message).collect();
        shown.sort_unstable();
        let expected: Vec<MessageId> = [5, 11, MESSAGES / 2, MESSAGES - 4]
          .iter()
          .map(|n| message_id(*n))
          .collect();
        assert_eq!(shown, expected);
      });
      // The Files & links tab's first page: the index from its end up to the page's messages.
      reads("a page of the conversation's files", &mut || {
        let page = backend.conversation_files_page(conversation, 2).unwrap();
        let shown: Vec<MessageId> = page.files.iter().map(|file| file.message).collect();
        assert_eq!(shown, [message_id(MESSAGES - 6), message_id(MESSAGES - 7)]);
        assert!(page.has_more);
      });
      // All of them: the message index's pages are walked whole (they say which messages have
      // files), but no message without files is read.
      records.reads.set(0);
      let files = backend.conversation_files(conversation);
      assert_eq!(files.len(), 3);
      assert_eq!(files[0].message, message_id(MESSAGES - 6));
      assert!(
        records.reads.get() <= MAX_READS + usize::try_from(MESSAGES).unwrap() / 100,
        "the conversation's files: {} reads",
        records.reads.get()
      );
    }

    /// Issue #1833: the browser's search reads the conversation's word index and the messages it
    /// lets through, not every message as it did before.
    #[test]
    fn a_search_reads_the_word_index_not_every_message() {
      let me = id::<UserId>(2);
      let needles = [3, MESSAGES / 2, MESSAGES - 1];
      let records: &'static Records = Box::leak(Box::default());
      records.indexes_words.set(true);
      let key = SymmetricKey::generate(&mut OsRng);
      let store = SealedStore::open_backend(records, &key, SealedStoreLimits::default()).unwrap();
      for start in (0..MESSAGES).step_by(5_000) {
        crate::store::write_group(&store, || {
          for n in start..start + 5_000 {
            let mut stored = numbered(CHANNEL, n);
            let body = if needles.contains(&n) {
              format!("found the Needle-{n}")
            } else {
              format!("message number {n} about haystacks")
            };
            stored.content = MessageContent::Text {
              body,
              mentions: Vec::new(),
              meta: Default::default(),
            };
            store.upsert_message(&stored)?;
          }
          Ok::<_, StoreError>(())
        })
        .unwrap();
      }
      crate::records::put_json(
        &store,
        Table::Conversations,
        &id::<ConversationId>(CHANNEL).to_string(),
        &channel(),
      )
      .unwrap();
      drop(store);

      let search = |term: &str| {
        let store = SealedStore::open_backend(records, &key, SealedStoreLimits::minimal()).unwrap();
        let tracked = TrackedStore::with_message_cache(store, DEFAULT_MESSAGE_CACHE_BYTES);
        let backend = CoreChatBackend::new(tracked, me, Box::new(crate::clock::ManualClock::new(0)));
        records.reads.set(0);
        let query = teamcraft_client_api::search::parse_query(term);
        let mut found: Vec<ClientMessageId> = backend
          .word_index_candidates(&query, &crate::search_scope::ConversationScope::All)
          .iter()
          .map(|message| message.client_message_id)
          .collect();
        found.sort_unstable_by_key(|client| *client.as_bytes());
        (found, records.reads.get())
      };
      let expected: Vec<ClientMessageId> = needles.iter().map(|n| client_id(CHANNEL, *n)).collect();
      let (found, reads) = search("needl");
      assert_eq!(found, expected);
      // The index's root and pages (about 80 for 20,000 messages) and the few messages it passes.
      let index_reads = MAX_READS + usize::try_from(MESSAGES).unwrap() / 100;
      assert!(reads <= index_reads, "with the word index: {reads} reads");

      // Before: a store without the index reads every message of the conversation.
      records.indexes_words.set(false);
      let (found, reads) = search("needl");
      assert_eq!(found, expected);
      assert!(
        reads >= usize::try_from(MESSAGES).unwrap(),
        "without the word index: {reads} reads"
      );
    }

    fn channel() -> ConversationResponse {
      ConversationResponse {
        maybe_strict: None,
        id: id(CHANNEL),
        maybe_space_id: None,
        kind: ConversationKind::Channel,
        maybe_name: Some("big".into()),
        maybe_topic: None,
        maybe_description: None,
        visibility: ConversationVisibility::Private,
        history_policy: HistoryPolicy::Full,
        maybe_category_id: None,
        is_archived: false,
        moderation: ChannelModeration::default(),
        is_integration: false,
        contains_guests: false,
        maybe_organizer_user_id: None,
        maybe_meeting_id: None,
        maybe_my_permissions: None,
        maybe_importer_user_id: None,
        maybe_imported_through: None,
        maybe_inactivity: None,
        maybe_my_membership: None,
        participants: Vec::new(),
        maybe_image: None,
      }
    }
  }

  fn fill(store: &SealedStore<&Records>) {
    crate::store::write_group(store, || {
      for conversation in 0..CONVERSATIONS {
        for n in 0..MESSAGES_PER_CONVERSATION {
          store.upsert_message(&numbered(conversation, n))?;
        }
      }
      for n in 0..100 {
        store.put(Table::Users, &n.to_string(), &[1; 64])?;
      }
      Ok::<_, StoreError>(())
    })
    .unwrap();
  }

  fn numbered(conversation: i64, n: i64) -> StoredMessage {
    let mut stored = message(id(conversation), 0, Some(server_id(conversation, n)), None, n);
    stored.client_message_id = client_id(conversation, n);
    stored
  }

  fn server_id(conversation: i64, n: i64) -> i64 {
    1_000_000 * (conversation + 1) + n
  }

  fn client_id(conversation: i64, n: i64) -> ClientMessageId {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&conversation.to_be_bytes());
    bytes[8..].copy_from_slice(&n.to_be_bytes());
    ClientMessageId::from_bytes(bytes)
  }
}
