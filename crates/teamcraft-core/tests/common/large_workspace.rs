//! A large workspace in a store on disk (docs/unread-model.md §5, step 1), shared by the tests that
//! measure what the unread counts, previews and read positions cost: ~300 conversations, a few long
//! ones, history imported by an import account (its additions and the joins they hide), and some
//! conversations never read. Rows are written straight into the store, as a sync would leave them;
//! nothing goes over the network but the enrollment.
//!
//! [`Shape::LARGE`] is the size robustness.md budgets for (300 conversations, 100,000 messages);
//! [`Shape::TEST`] keeps the same structure at a size an ordinary test run builds in seconds.
#![allow(clippy::unwrap_used, dead_code)]

#[cfg(not(target_arch = "wasm32"))]
use std::ops::Deref;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
use std::sync::Arc;

use teamcraft_core::api::fake::{FakeServer, FakeServerApi};
use teamcraft_core::imported::{ImportSource, ImportedAuthor, ImportedOrigin};
use teamcraft_core::records;
use teamcraft_core::store::{
  ConversationEvent, LocalStore, MessageContent, MessageMeta, StoreError, StoredMessage, Table, TrackedStore,
  write_group,
};
#[cfg(not(target_arch = "wasm32"))]
use teamcraft_core::store::{DEFAULT_MESSAGE_CACHE_BYTES, StaticKeySource};
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_core::workspace::WorkspaceState;
use teamcraft_core::{Client, ClientSettings, PendingEnrollment};
#[cfg(not(target_arch = "wasm32"))]
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_proto::{
  ChannelModeration, ClientMessageId, ConversationId, ConversationResponse, HistoryPolicy, Id, MessageId,
  Snowflake, UserId,
};

use super::{clock, options, settings};

/// The key of every fixture store.
#[cfg(not(target_arch = "wasm32"))]
const KEY: [u8; 32] = [0x2c; 32];
/// Rows written per group of writes while seeding.
const SEED_GROUP: i64 = 1_000;
/// Where the server IDs of a conversation's rows start, apart from every other conversation's.
const ROWS_PER_CONVERSATION_SPAN: i64 = 10_000_000;
const FIRST_SERVER_ID: i64 = 1_000_000_000;
const FIRST_SENT_AT_MS: i64 = 1_700_000_000_000;
/// The key of the workspace state record (`client::WORKSPACE_KEY`).
const WORKSPACE_KEY: &str = "state";
/// The long conversations' share of all messages, in percent: one of 30 %, two of 10 % each.
const LONG_SHARES_PERCENT: [i64; 3] = [30, 10, 10];
/// Every this many conversations, one was never read.
const NEVER_READ_EVERY: i64 = 10;
/// Every this many conversations, one holds imported history.
const IMPORTED_EVERY: i64 = 3;
/// Unread rows of the longest conversation: a reader who was away for a day.
const LONGEST_UNREAD: i64 = 300;
/// In the longest conversation, every this many rows the import account adds somebody, who joins
/// a few rows later (the order-dependent import rule, docs/unread-model.md C3).
const IMPORT_ADDITION_EVERY: i64 = 500;
/// The share of an imported conversation that is imported history, in percent.
const IMPORTED_SHARE_PERCENT: i64 = 60;
/// Every this many rows, the user wrote the message.
const OWN_EVERY: i64 = 5;

/// How big the workspace is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
  pub conversations: i64,
  pub messages: i64,
}

impl Shape {
  /// robustness.md's large workspace: 300 conversations, 100,000 messages.
  pub const LARGE: Self = Self {
    conversations: 300,
    messages: 100_000,
  };
  /// The same structure for an ordinary test run.
  pub const TEST: Self = Self {
    conversations: 300,
    messages: 6_000,
  };

  /// Rows of conversation `index`: the long ones first, the rest share what is left.
  pub fn rows_of(self, index: i64) -> i64 {
    let long = LONG_SHARES_PERCENT.len() as i64;
    match LONG_SHARES_PERCENT.get(usize::try_from(index).unwrap()) {
      Some(percent) => self.messages * percent / 100,
      None => {
        let long_rows: i64 = LONG_SHARES_PERCENT
          .iter()
          .map(|percent| self.messages * percent / 100)
          .sum();
        ((self.messages - long_rows) / (self.conversations - long)).max(1)
      },
    }
  }
}

/// The store kinds the apps run on.
#[cfg(not(target_arch = "wasm32"))]
pub trait FixtureStore: LocalStore + Sized + 'static {
  /// Opens (or creates) the store at `path`.
  fn open_at(path: &Path) -> Self;
}

#[cfg(all(feature = "sealed-sqlite", not(target_arch = "wasm32")))]
impl FixtureStore for teamcraft_core::store::SealedSqliteStore {
  fn open_at(path: &Path) -> Self {
    Self::open(path, &key_source()).unwrap()
  }
}

#[cfg(all(feature = "sqlcipher", not(target_arch = "wasm32")))]
impl FixtureStore for teamcraft_core::store::SqlCipherStore {
  fn open_at(path: &Path) -> Self {
    Self::open(path, &key_source()).unwrap()
  }
}

/// The store as the apps read it: tracked, with the message cache.
#[cfg(not(target_arch = "wasm32"))]
pub type AppStore<S> = Arc<TrackedStore<S>>;

/// A large workspace on disk. Each [`Self::open`] opens the store anew, as an app start does, so
/// what one measurement cached in memory never helps the next. The directory goes when it drops.
#[cfg(not(target_arch = "wasm32"))]
pub struct LargeWorkspace<S: FixtureStore> {
  seeded: Seeded,
  directory: PathBuf,
  _store: std::marker::PhantomData<S>,
}

/// The workspace written into a store: who is who, and which conversation is which. Works on any
/// store, also one the caller opened (the browser's, whose opens are async).
pub struct Seeded {
  pub shape: Shape,
  pub me: UserId,
  pub importer: UserId,
  /// In the store's order of creation; the longest first.
  pub conversations: Vec<ConversationId>,
  /// The conversations the user never read.
  pub never_read: Vec<ConversationId>,
  /// The conversation with the most rows, [`LONGEST_UNREAD`] of them unread, and import additions
  /// among them.
  pub longest: ConversationId,
  server: FakeServer,
  api: FakeServerApi,
}

/// When the store is handed the unread rules ([`LargeWorkspace::build`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rules {
  /// Before the workspace is written, as the app does.
  First,
  /// Never while it is written: a store from before the row flags.
  #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
  Later,
}

#[cfg(not(target_arch = "wasm32"))]
impl<S: FixtureStore> LargeWorkspace<S> {
  /// Enrolls the user against a fake server and writes the workspace into a new store, the unread
  /// rules handed to it first, as the app does when its client opens.
  pub async fn build(shape: Shape, name: &str) -> Self {
    Self::build_with(shape, name, Rules::First).await
  }

  /// [`Self::build`] as a version before the row flags wrote it (1.0.50): rows without flags, no
  /// summary decided, all left to the job after an update (docs/unread-model.md §4.7).
  pub async fn build_before_rules(shape: Shape, name: &str) -> Self {
    Self::build_with(shape, name, Rules::Later).await
  }

  async fn build_with(shape: Shape, name: &str, rules: Rules) -> Self {
    let directory =
      std::env::temp_dir().join(format!("teamcraft-large-workspace-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let store = Arc::new(S::open_at(&directory.join("store.db")));
    let seeded = Seeded::build_with(shape, store, rules).await;
    Self {
      seeded,
      directory,
      _store: std::marker::PhantomData,
    }
  }

  /// The store, opened anew: nothing of an earlier open is cached.
  pub fn open(&self) -> AppStore<S> {
    Arc::new(TrackedStore::with_message_cache(
      S::open_at(&self.directory.join("store.db")),
      DEFAULT_MESSAGE_CACHE_BYTES,
    ))
  }

  /// The bare store, opened anew: no tracking, no message cache.
  pub fn open_raw(&self) -> S {
    S::open_at(&self.database_path())
  }

  /// The store's database file.
  pub fn database_path(&self) -> PathBuf {
    self.directory.join("store.db")
  }
}

#[cfg(not(target_arch = "wasm32"))]
impl<S: FixtureStore> Deref for LargeWorkspace<S> {
  type Target = Seeded;

  fn deref(&self) -> &Seeded {
    &self.seeded
  }
}

impl Seeded {
  /// Enrolls the user against a fake server and writes the workspace into `store`, the unread
  /// rules handed to it first, as the app does when its client opens.
  pub async fn build<S: LocalStore + 'static>(shape: Shape, store: Arc<S>) -> Self {
    Self::build_with(shape, store, Rules::First).await
  }

  async fn build_with<S: LocalStore + 'static>(shape: Shape, store: Arc<S>, rules: Rules) -> Self {
    let server = FakeServer::new();
    let api = server.add_user("Alice");
    let client = PendingEnrollment::new()
      .complete(
        api.clone(),
        store.clone(),
        clock(),
        settings(),
        options(super::PASSPHRASE),
      )
      .await
      .unwrap();
    let me = client.user_id();
    drop(client);
    let importer: UserId = id(90);
    let mut seeded = Self {
      shape,
      me,
      importer,
      conversations: Vec::new(),
      never_read: Vec::new(),
      longest: conversation_id(0),
      server,
      api,
    };
    seeded.seed(store.as_ref(), rules);
    seeded
  }

  /// A row after the seeded history of conversation `index` (`n` at or past its seeded rows), as a
  /// sync would write it next.
  pub fn later_row(&self, index: i64, n: i64) -> StoredMessage {
    assert!(n >= self.shape.rows_of(index), "row {n} is seeded already");
    self.row(index, n, n + 1)
  }

  /// The UI adapter over `store`, as the apps create it.
  pub fn backend<S: LocalStore + 'static>(
    &self,
    store: &Arc<TrackedStore<S>>,
  ) -> CoreChatBackend<Arc<TrackedStore<S>>> {
    CoreChatBackend::new(store.clone(), self.me, clock())
  }

  /// The client of the enrolled device over `store`, for commands (mark read).
  pub fn client<S: LocalStore + 'static>(
    &self,
    store: &Arc<TrackedStore<S>>,
  ) -> Client<FakeServerApi, Arc<TrackedStore<S>>> {
    // Invariant: the workspace enrolled this store when it was built, so the account is there.
    Client::open(
      self.api.clone(),
      store.clone(),
      clock(),
      ClientSettings::default(),
    )
    .unwrap()
    .unwrap()
  }

  fn seed(&mut self, store: &impl LocalStore, rules: Rules) {
    let mut state = WorkspaceState::default();
    state.policy.import.maybe_importer = Some(self.importer);
    records::put_json(store, Table::Workspace, WORKSPACE_KEY, &state).unwrap();
    // As the client tells the store when it opens, before a sync writes anything
    // (`row_flags::install`): the store keeps the import's additions out of its feed on write.
    store.set_import_account(Some(self.importer)).unwrap();
    // And the unread rules: every row written from here on carries its flags, and each
    // conversation's summary is kept on write (docs/unread-model.md §4.4).
    if rules == Rules::First {
      teamcraft_core::row_flags::install(store);
    }
    for index in 0..self.shape.conversations {
      let conversation = conversation_id(index);
      let rows = self.shape.rows_of(index);
      let maybe_read_through = self.read_position(index, rows);
      let record = conversation_record(conversation, self.me, peer_of(index), maybe_read_through);
      records::put_json(store, Table::Conversations, &conversation.to_string(), &record).unwrap();
      // The read position lives in the register (#2606), filled as a sync fills it: the backend
      // alone never runs the upgrade that would fill it from the records (`fill_once`).
      let response: ConversationResponse = serde_json::from_value(record).unwrap();
      teamcraft_core::read_position::merge_server(store, &response).unwrap();
      for start in (0..rows).step_by(usize::try_from(SEED_GROUP).unwrap()) {
        write_group(store, || {
          for n in start..(start + SEED_GROUP).min(rows) {
            store.upsert_message(&self.row(index, n, rows))?;
          }
          Ok::<_, StoreError>(())
        })
        .unwrap();
      }
      self.conversations.push(conversation);
      if maybe_read_through.is_none() {
        self.never_read.push(conversation);
      }
    }
  }

  /// The server ID the user read through in conversation `index` of `rows` rows: none for every
  /// [`NEVER_READ_EVERY`]th, else a few rows before the newest (none to eight), and
  /// [`LONGEST_UNREAD`] before it in the longest.
  fn read_position(&self, index: i64, rows: i64) -> Option<MessageId> {
    if index % NEVER_READ_EVERY == NEVER_READ_EVERY - 1 {
      return None;
    }
    let unread = if index == 0 {
      LONGEST_UNREAD
    } else {
      (index % 5) * 2
    };
    let read_rows = (rows - unread).max(1);
    Some(server_id(index, read_rows - 1))
  }

  /// Row `n` of conversation `index`, which has `rows` rows.
  fn row(&self, index: i64, n: i64, rows: i64) -> StoredMessage {
    let peer = peer_of(index);
    let is_imported = index % IMPORTED_EVERY == 0;
    let imported_rows = if is_imported {
      rows * IMPORTED_SHARE_PERCENT / 100
    } else {
      0
    };
    let (sender, content) = match n {
      // The import account joins, and adds the peer; the peer's own join later is hidden.
      0 if is_imported => (self.importer, event(ConversationEvent::Joined)),
      1 if is_imported => (self.importer, added(peer)),
      n if is_imported && n == imported_rows => (peer, event(ConversationEvent::Joined)),
      n if n < imported_rows => (self.importer, imported_text(peer, n)),
      // In the longest conversation the import account keeps adding people, also among the unread
      // rows, and each joins a few rows later.
      n if index == 0 && n % IMPORT_ADDITION_EVERY == 2 => (self.importer, added(newcomer(n))),
      n if index == 0 && n % IMPORT_ADDITION_EVERY == 5 && n >= 5 => {
        (newcomer(n - 3), event(ConversationEvent::Joined))
      },
      n if n % OWN_EVERY == 0 => (self.me, text("A reply of mine, of the usual length.")),
      _ => (peer, text("A message of the usual length in a long history.")),
    };
    StoredMessage {
      conversation_id: conversation_id(index),
      client_message_id: client_message_id(index, n),
      maybe_server_id: Some(server_id(index, n)),
      sender_user_id: sender,
      maybe_thread_id: None,
      sent_at_ms: FIRST_SENT_AT_MS + index * 1_000 + n,
      content,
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

#[cfg(not(target_arch = "wasm32"))]
impl<S: FixtureStore> Drop for LargeWorkspace<S> {
  fn drop(&mut self) {
    // A leftover directory only costs disk space in the temporary directory.
    let _ = std::fs::remove_dir_all(&self.directory);
  }
}

fn conversation_record(
  conversation: ConversationId,
  me: UserId,
  peer: UserId,
  maybe_read_through: Option<MessageId>,
) -> serde_json::Value {
  let person = |user: UserId, name: &str| serde_json::json!({ "id": user, "display_name": name, "kind": "member", "is_deactivated": false });
  let mut membership = serde_json::json!({
    "role": "member",
    "notification_level": "all",
    "is_favorite": false,
  });
  if let Some(read_through) = maybe_read_through {
    membership["last_read_message_id"] = serde_json::json!(read_through);
  }
  let record = serde_json::json!({
    "id": conversation,
    "kind": "dm",
    "visibility": "private",
    "history_policy": "from_join",
    "is_archived": false,
    "moderation": ChannelModeration::default(),
    "contains_guests": false,
    "participants": [person(me, "Alice"), person(peer, "Sam Doe")],
    "my_membership": membership,
  });
  // The store takes any JSON, but a record the app can't decode is skipped when read.
  serde_json::from_value::<ConversationResponse>(record.clone()).unwrap();
  record
}

fn text(body: &str) -> MessageContent {
  MessageContent::text(body, Vec::new())
}

/// A message of the old system, imported by the import account in `author`'s name.
fn imported_text(author: UserId, n: i64) -> MessageContent {
  MessageContent::Text {
    body: "An imported message from the old chat system.".into(),
    mentions: Vec::new(),
    meta: MessageMeta {
      maybe_imported: Some(Box::new(ImportedOrigin {
        source: ImportSource::Synology,
        source_id: format!("post-{n}"),
        author: ImportedAuthor::User { user_id: author },
        sent_at_ms: FIRST_SENT_AT_MS - 1_000_000 + n,
        maybe_edited_at_ms: None,
        reactions: Vec::new(),
        missing_files: Vec::new(),
      })),
      ..MessageMeta::default()
    },
  }
}

fn event(event: ConversationEvent) -> MessageContent {
  MessageContent::Event { event }
}

fn added(user: UserId) -> MessageContent {
  event(ConversationEvent::MemberAdded {
    user,
    history: HistoryPolicy::Full,
  })
}

/// The person the longest conversation's addition at row `n` adds.
fn newcomer(n: i64) -> UserId {
  id(1_000 + n)
}

fn peer_of(index: i64) -> UserId {
  id(100 + index)
}

fn conversation_id(index: i64) -> ConversationId {
  id(1_000_000 + index)
}

fn server_id(index: i64, n: i64) -> MessageId {
  id(FIRST_SERVER_ID + index * ROWS_PER_CONVERSATION_SPAN + n)
}

fn client_message_id(index: i64, n: i64) -> ClientMessageId {
  let mut bytes = [0u8; 16];
  bytes[..8].copy_from_slice(&index.to_be_bytes());
  bytes[8..].copy_from_slice(&n.to_be_bytes());
  ClientMessageId::from_bytes(bytes)
}

fn id<T: Id>(raw: i64) -> T {
  T::from_snowflake(Snowflake::new(raw).unwrap())
}

/// The clock the workspace's backends run on.
pub fn fixture_clock() -> Box<dyn teamcraft_core::clock::Clock> {
  clock()
}

/// The key every large workspace's store is encrypted with.
#[cfg(not(target_arch = "wasm32"))]
pub fn fixture_key_source() -> StaticKeySource {
  key_source()
}

#[cfg(not(target_arch = "wasm32"))]
fn key_source() -> StaticKeySource {
  StaticKeySource::new(SymmetricKey::from_bytes(KEY))
}
