//! What a search of the file lists costs with many files (issue #2513, robustness.md, "Large
//! data"). A measurement, not a check: run it by hand, with `--release`:
//!
//! `cargo test --release -p teamcraft-core --all-features --test suite -- --ignored --nocapture
//! measure_the_files_search`
//!
//! 10,000 messages with a file each (pictures with a 4 KiB thumbnail, PDFs, spreadsheets) in one
//! conversation of a sealed SQLite store (the desktop's), plus 2,000 more in 20 others. "First" is
//! a search typed anew: it reads every file of the scope. "Next page" is the same search with one
//! more page: it slices the kept hits.
#![cfg(all(feature = "ui", feature = "sealed-sqlite"))]
#![allow(clippy::print_stderr, reason = "the numbers are what this test is for")]
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::file_search::{FileSearch, SearchWords};
use teamcraft_client_api::files_query::{FILES_PAGE_SIZE, FileKind, FileScope, FileSort, FilesQuery};
use teamcraft_core::clock::SystemClock;
use teamcraft_core::records;
use teamcraft_core::store::{
  AttachmentRef, DEFAULT_MESSAGE_CACHE_BYTES, LocalStore, MessageContent, SealedSqliteStore, StaticKeySource,
  StoredMessage, Table, TrackedStore, write_group,
};
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_crypto::secret::SymmetricKey;
use teamcraft_proto::{
  Base64Bytes, ClientMessageId, ConversationId, ConversationResponse, Id, Snowflake, UserId,
};

const LARGE_FILES: i64 = 10_000;
const OTHER_CONVERSATIONS: i64 = 20;
const FILES_PER_OTHER: i64 = 100;
const THUMBNAIL_BYTES: usize = 4 * 1024;
const RUNS: usize = 5;
const SENT_FROM_MS: i64 = 1_760_000_000_000;

#[test]
#[ignore = "a measurement: run by hand with --release"]
fn measure_the_files_search() {
  let directory = std::env::temp_dir().join(format!("teamcraft-files-search-{}", std::process::id()));
  std::fs::create_dir_all(&directory).unwrap();
  // The desktop's store: tracked (its change cursors keep a search's hits), with the message cache.
  let store = TrackedStore::with_message_cache(
    Arc::new(
      SealedSqliteStore::open(
        &directory.join("store.db"),
        &StaticKeySource::new(SymmetricKey::from_bytes([7; 32])),
      )
      .unwrap(),
    ),
    DEFAULT_MESSAGE_CACHE_BYTES,
  );
  let me: UserId = id(76);
  let started = Instant::now();
  seed(&store, me);
  eprintln!(
    "seeded {} files in {:?}",
    LARGE_FILES + OTHER_CONVERSATIONS * FILES_PER_OTHER,
    started.elapsed()
  );
  let backend = CoreChatBackend::new(store, me, Box::new(SystemClock));
  let cases = [
    (
      "conversation, name with a typo",
      FileScope::Conversation(conversation_id(0)),
      "rechnug",
    ),
    (
      "conversation, pdf + month      ",
      FileScope::Conversation(conversation_id(0)),
      "pdf march",
    ),
    (
      "conversation, no match        ",
      FileScope::Conversation(conversation_id(0)),
      "zzzz",
    ),
    ("everything, name             ", FileScope::Everything, "report"),
  ];
  for (label, scope, text) in cases {
    let search = search(text);
    let first = measure(
      // A new search each run: the kept hits are for another text then.
      || drop(backend.files_page(&query(scope, &self::search("other"), FILES_PAGE_SIZE))),
      || {
        backend
          .files_page(&query(scope, &search, FILES_PAGE_SIZE))
          .unwrap()
          .files
          .len()
      },
    );
    let next = measure(
      || (),
      || {
        backend
          .files_page(&query(scope, &search, 2 * FILES_PAGE_SIZE))
          .unwrap()
          .files
          .len()
      },
    );
    eprintln!(
      "{label}  first p50 {:>8.2} ms  next page p50 {:>6.2} ms  ({} shown)  peak {} MiB",
      ms(first.0),
      ms(next.0),
      next.1,
      peak_mib()
    );
  }
  drop(backend);
  std::fs::remove_dir_all(&directory).unwrap();
}

fn query(scope: FileScope, search: &FileSearch, max_files: usize) -> FilesQuery<'_> {
  FilesQuery {
    scope,
    kind: FileKind::All,
    sort: FileSort::Newest,
    starred: &[],
    max_files,
    maybe_search: Some(search),
  }
}

fn search(text: &str) -> FileSearch {
  FileSearch {
    text: text.to_owned(),
    now_ms: SENT_FROM_MS + 400 * 86_400_000,
    utc_offset_minutes: 60,
    words: SearchWords {
      months: [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
      ]
      .into_iter()
      .map(str::to_owned)
      .collect(),
      ..SearchWords::default()
    },
  }
}

/// The median of [`RUNS`] runs, each after an untimed `prepare`, and the files the last one showed.
fn measure(prepare: impl Fn(), run: impl Fn() -> usize) -> (Duration, usize) {
  let mut runs: Vec<Duration> = Vec::with_capacity(RUNS);
  let mut shown = 0;
  for _ in 0..RUNS {
    prepare();
    let started = Instant::now();
    shown = run();
    runs.push(started.elapsed());
  }
  runs.sort();
  (runs[RUNS / 2], shown)
}

fn seed(store: &impl LocalStore, me: UserId) {
  let peer: UserId = id(77);
  for index in 0..=OTHER_CONVERSATIONS {
    let conversation = conversation_id(index);
    records::put_json(
      store,
      Table::Conversations,
      &conversation.to_string(),
      &conversation_record(conversation, me, peer),
    )
    .unwrap();
    let count = if index == 0 { LARGE_FILES } else { FILES_PER_OTHER };
    for start in (0..count).step_by(1_000) {
      write_group(store, || {
        for n in start..(start + 1_000).min(count) {
          store.upsert_message(&message(conversation, peer, index, n))?;
        }
        Ok::<_, teamcraft_core::store::StoreError>(())
      })
      .unwrap();
    }
  }
}

fn conversation_record(conversation: ConversationId, me: UserId, peer: UserId) -> serde_json::Value {
  let person = |user: UserId, name: &str| serde_json::json!({ "id": user, "display_name": name, "kind": "member", "is_deactivated": false });
  let record = serde_json::json!({
    "id": conversation,
    "kind": "dm",
    "visibility": "private",
    "history_policy": "from_join",
    "is_archived": false,
    "moderation": teamcraft_proto::ChannelModeration::default(),
    "contains_guests": false,
    "participants": [person(me, "Alice"), person(peer, "Sam Doe")],
  });
  serde_json::from_value::<ConversationResponse>(record.clone()).unwrap();
  record
}

fn message(conversation: ConversationId, sender: UserId, index: i64, n: i64) -> StoredMessage {
  let mut client_message_id = [0u8; 16];
  client_message_id[..8].copy_from_slice(&index.to_be_bytes());
  client_message_id[8..].copy_from_slice(&n.to_be_bytes());
  let (file_name, media_type, maybe_thumbnail) = match n % 3 {
    0 => (
      format!("IMG_{n:05}.jpg"),
      "image/jpeg",
      Some(Base64Bytes::new(vec![0xA5; THUMBNAIL_BYTES])),
    ),
    1 => (format!("Rechnung_{n:05}.pdf"), "application/pdf", None),
    _ => (
      format!("Quarterly report {n}.xlsx"),
      "application/vnd.ms-excel",
      None,
    ),
  };
  let attachment = AttachmentRef {
    attachment_id: id(5_000_000_000 + index * 100_000 + n),
    key: Base64Bytes::new(vec![1; 32]),
    ciphertext_sha256: Base64Bytes::new(vec![2; 32]),
    file_name,
    media_type: media_type.to_owned(),
    size_bytes: 100_000,
    maybe_thumbnail,
    maybe_dimensions: None,
    maybe_duration_ms: None,
    maybe_waveform: None,
    maybe_motion: None,
  };
  StoredMessage {
    conversation_id: conversation,
    client_message_id: ClientMessageId::from_bytes(client_message_id),
    maybe_server_id: Some(id(1_000_000_000 + index * 10_000_000 + n)),
    sender_user_id: sender,
    maybe_thread_id: None,
    // One file an hour.
    sent_at_ms: SENT_FROM_MS + n * 3_600_000,
    content: MessageContent::File { attachment },
    is_edited: false,
    edits: Vec::new(),
    maybe_edit_id: None,
    is_pinned: false,
    maybe_verified_commit: None,
    maybe_server_change: None,
    maybe_unreadable: None,
  }
}

/// The process's peak resident memory (Linux; 0 elsewhere).
fn peak_mib() -> u64 {
  std::fs::read_to_string("/proc/self/status")
    .ok()
    .and_then(|status| {
      status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
    })
    .map_or(0, |kib| kib / 1024)
}

fn conversation_id(index: i64) -> ConversationId {
  id(1_000_000 + index)
}

fn id<T: Id>(raw: i64) -> T {
  T::from_snowflake(Snowflake::new(raw).unwrap())
}

fn ms(duration: Duration) -> f64 {
  duration.as_secs_f64() * 1000.0
}
