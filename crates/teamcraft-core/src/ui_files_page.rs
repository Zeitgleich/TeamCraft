//! The Files view's page from the store's index of messages with files (issue #1509).
//!
//! Each conversation in scope is a stream of its files, newest (or oldest) first, read from
//! [`LocalStore::attached_messages`] a few messages at a time. The streams are merged by time, so a
//! page reads the messages it shows plus about one per conversation, not every message of the
//! workspace. The page is kept until a message with files is written or removed
//! ([`LocalStore::attachments_cursor`]), so the view reads it again on every change of the app for
//! almost nothing. File names are secret: nothing here logs them.
//!
//! A search (issue #2513) reads every file of the conversations in scope, a chunk of messages at a
//! time, ranks them ([`teamcraft_client_api::file_search`]) and keeps the ranked hits, without
//! their thumbnails, until a message with files changes: the next page of the same search slices
//! them instead of reading again.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet, VecDeque};

use teamcraft_client_api::actions::FileInfo;
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::file_search::{FileHit, FileSearch, ParsedSearch};
use teamcraft_client_api::files_query::{
  FileKind, FileScope, FileSearchRun, FileSort, FilesPage, FilesQuery, SenderNames, StarredFile,
  conversations_in, search_page, sort_hits,
};
use teamcraft_client_api::model::{ConversationId, UserId};
use teamcraft_proto::AttachmentId;

use crate::error::CoreError;
use crate::store::{Attached, AttachedRange, LocalStore, StoredMessage};
use crate::ui_backend::CoreChatBackend;

/// Messages a stream reads first; a conversation whose files are listed reads more each time, up to
/// [`MAX_READ_MESSAGES`]. Small, as every conversation in scope reads once to take its place.
const FIRST_READ_MESSAGES: usize = 2;
const MAX_READ_MESSAGES: usize = 64;
/// Messages a search reads from the store at a time.
const SEARCH_READ_MESSAGES: usize = 256;
/// Messages with files one search reads at most, over all conversations in scope: far more than
/// the 10 000 files measured (issue #2513), and a bound on the work of a workspace that has more.
const MAX_SEARCH_MESSAGES: usize = 100_000;

/// The page last read, kept while nothing it comes from changes.
pub(crate) struct KeptFilesPage {
  key: PageKey,
  page: FilesPage,
}

/// What a kept page was read for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PageKey {
  scope: FileScope,
  kind: FileKind,
  sort: FileSort,
  starred: Vec<StarredFile>,
  max_files: usize,
  maybe_search: Option<FileSearch>,
  conversations: Vec<ConversationId>,
  attachments_cursor: u64,
}

/// The ranked hits of the search last run, best first, kept while nothing they come from changes.
pub(crate) struct KeptSearch {
  key: SearchKey,
  hits: Vec<(FileHit, FileInfo)>,
}

/// What kept hits were searched for: a page's key without its length.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SearchKey {
  kind: FileKind,
  starred: Vec<StarredFile>,
  search: FileSearch,
  conversations: Vec<ConversationId>,
  attachments_cursor: u64,
}

/// One conversation's files in the order of the merge, read a few messages at a time.
struct FileStream {
  conversation: ConversationId,
  /// The last message read: the next read goes on from it.
  maybe_after: Option<teamcraft_client_api::model::MessageId>,
  files: VecDeque<FileInfo>,
  next_read: usize,
  is_done: bool,
}

/// A stream's next file in the merge: the heap's greatest goes first.
#[derive(Debug, PartialEq, Eq)]
struct Head {
  /// The time the merge orders by, negated for oldest first.
  rank: (i64, i64),
  stream: usize,
}

impl<S: LocalStore> CoreChatBackend<S> {
  /// A page of the Files view, through the store's index (issue #1509).
  pub(crate) fn ui_files_page(&self, query: &FilesQuery<'_>) -> FilesPage {
    let conversations = conversations_in(self, query.scope);
    let maybe_key = self
      .store_ref()
      .attachments_cursor()
      .map(|attachments_cursor| PageKey {
        scope: query.scope,
        kind: query.kind,
        sort: query.sort,
        starred: query.starred.to_vec(),
        max_files: query.max_files,
        maybe_search: query.maybe_search.cloned(),
        conversations: conversations.clone(),
        attachments_cursor,
      });
    if let Some(key) = &maybe_key
      && let Some(kept) = self.files_page_kept.borrow().as_ref()
      && kept.key == *key
    {
      return self.with_fresh_transfers(kept.page.clone());
    }
    let _step = crate::timing::step("files_page");
    let maybe_search = query
      .maybe_search
      .and_then(|search| Some((search, search.parse()?)));
    let page = match (maybe_search, query.kind) {
      (Some((search, parsed)), _) => self.search_page(conversations, query, search, &parsed),
      (None, FileKind::Starred) => self.starred_page(&conversations, query),
      (None, _) => self.merged_page(conversations, query),
    };
    if let Some(key) = maybe_key {
      *self.files_page_kept.borrow_mut() = Some(KeptFilesPage {
        key,
        page: page.clone(),
      });
    }
    page
  }

  /// The starred files in `conversations`, each looked up by its message (at most
  /// [`teamcraft_client_api::files_query::MAX_STARRED_FILES`] reads).
  fn starred_page(&self, conversations: &[ConversationId], query: &FilesQuery<'_>) -> FilesPage {
    let mut files = self.starred_files(conversations, query.starred);
    files.sort_by(|left, right| query.sort.compare(left, right));
    let has_more = files.len() > query.max_files;
    files.truncate(query.max_files);
    FilesPage {
      files,
      has_more,
      name_matches: Vec::new(),
    }
  }

  fn starred_files(&self, conversations: &[ConversationId], stars: &[StarredFile]) -> Vec<FileInfo> {
    let in_scope: HashSet<ConversationId> = conversations.iter().copied().collect();
    let starred: HashSet<&StarredFile> = stars.iter().collect();
    let mut messages_read = HashSet::new();
    let maybe_importer = self.importer();
    stars
      .iter()
      .filter(|star| in_scope.contains(&star.0) && messages_read.insert((star.0, star.1)))
      .filter_map(|star| self.listed_message(star.0, star.1))
      .flat_map(|stored| self.files_of(&stored, maybe_importer))
      .filter(|file| starred.contains(&StarredFile::of(file)))
      .collect()
  }

  /// The best matches of a search over every file of `conversations` (issue #2513). The ranked hits
  /// are kept, so the next page of the same search only reads its files in full.
  fn search_page(
    &self,
    conversations: Vec<ConversationId>,
    query: &FilesQuery<'_>,
    search: &FileSearch,
    parsed: &ParsedSearch,
  ) -> FilesPage {
    let maybe_key = self
      .store_ref()
      .attachments_cursor()
      .map(|attachments_cursor| SearchKey {
        kind: query.kind,
        starred: query.starred.to_vec(),
        search: search.clone(),
        conversations: conversations.clone(),
        attachments_cursor,
      });
    let maybe_kept = self
      .files_search_kept
      .borrow()
      .as_ref()
      .filter(|kept| maybe_key.as_ref() == Some(&kept.key))
      .map(|kept| {
        kept
          .hits
          .iter()
          .take(query.max_files + 1)
          .cloned()
          .collect::<Vec<_>>()
      });
    let top = match maybe_kept {
      Some(top) => top,
      None => {
        let hits = self.search_hits(&conversations, query, search, parsed);
        let top = hits.iter().take(query.max_files + 1).cloned().collect();
        if let Some(key) = maybe_key {
          *self.files_search_kept.borrow_mut() = Some(KeptSearch { key, hits });
        }
        top
      },
    };
    let mut page = search_page(top, query.max_files);
    // The hits are kept light; the page reads its files in full, with where their bytes are and
    // their thumbnails (one keyed read per file).
    for file in &mut page.files {
      if let Some(full) = self.conversation_file(file.conversation, file.message, &file.file_id) {
        *file = full;
      }
    }
    page
  }

  /// Every file of `conversations` that matches, best first; read a chunk of messages at a time.
  /// The store's index lists sent messages only: a file still going up isn't searched.
  fn search_hits(
    &self,
    conversations: &[ConversationId],
    query: &FilesQuery<'_>,
    search: &FileSearch,
    parsed: &ParsedSearch,
  ) -> Vec<(FileHit, FileInfo)> {
    let _step = crate::timing::step("files_search");
    let mut run = FileSearchRun::new(search, parsed, query);
    let mut senders = SenderNames::default();
    let mut sender_of = |file: &FileInfo| senders.name_of(self, file);
    if query.kind == FileKind::Starred {
      let starred = self.starred_files(conversations, query.starred);
      let mut hits = run.hits(starred.into_iter().map(without_thumbnail), &mut sender_of);
      sort_hits(&mut hits);
      return hits;
    }
    let attached = attached_of(query.kind);
    let maybe_importer = self.importer();
    let mut hits = Vec::new();
    let mut messages_read = 0;
    for conversation in conversations {
      let mut maybe_after = None;
      while messages_read < MAX_SEARCH_MESSAGES {
        let limit = SEARCH_READ_MESSAGES.min(MAX_SEARCH_MESSAGES - messages_read);
        let messages =
          self.attached_messages(*conversation, attached, AttachedRange::Older(maybe_after), limit);
        messages_read += messages.len();
        let files = messages
          .iter()
          .flat_map(|stored| self.searched_files(stored, maybe_importer));
        hits.extend(run.hits(files, &mut sender_of));
        match messages.last().and_then(|last| last.maybe_server_id) {
          Some(last) if messages.len() == limit => maybe_after = Some(last),
          _ => break,
        }
      }
    }
    sort_hits(&mut hits);
    hits
  }

  /// The message with this server ID, when the Files view may list it (one indexed read).
  fn listed_message(
    &self,
    conversation: ConversationId,
    message: teamcraft_client_api::model::MessageId,
  ) -> Option<StoredMessage> {
    self
      .read(
        self
          .store_ref()
          .message_by_server_id(conversation, message)
          .map_err(CoreError::from),
      )
      .filter(|stored| stored.has_attached(Attached::Any))
  }

  /// The newest (or oldest) files of `conversations`, merged by time. Name and size order the
  /// newest files of the page's length (the view says so).
  fn merged_page(&self, conversations: Vec<ConversationId>, query: &FilesQuery<'_>) -> FilesPage {
    let is_oldest_first = query.sort == FileSort::Oldest;
    let maybe_importer = self.importer();
    let mut streams: Vec<FileStream> = conversations
      .into_iter()
      .map(|conversation| FileStream {
        conversation,
        maybe_after: None,
        files: VecDeque::new(),
        next_read: FIRST_READ_MESSAGES,
        is_done: false,
      })
      .collect();
    let mut heads = BinaryHeap::new();
    for (index, stream) in streams.iter_mut().enumerate() {
      self.fill(stream, query.kind, is_oldest_first, maybe_importer);
      heads.extend(head(stream, index, is_oldest_first));
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    // One more than the page tells whether there are more.
    while files.len() <= query.max_files
      && let Some(Head { stream: index, .. }) = heads.pop()
    {
      let stream = &mut streams[index];
      if let Some(file) = stream.files.pop_front()
        && seen.insert(StarredFile::of(&file))
      {
        files.push(file);
      }
      if stream.files.is_empty() {
        self.fill(stream, query.kind, is_oldest_first, maybe_importer);
      }
      heads.extend(head(stream, index, is_oldest_first));
    }
    let has_more = files.len() > query.max_files;
    files.truncate(query.max_files);
    files.sort_by(|left, right| query.sort.compare(left, right));
    FilesPage {
      files,
      has_more,
      name_matches: Vec::new(),
    }
  }

  /// Reads the stream's next messages with files until it has a file of `kind` or is done.
  fn fill(
    &self,
    stream: &mut FileStream,
    kind: FileKind,
    is_oldest_first: bool,
    maybe_importer: Option<UserId>,
  ) {
    let attached = attached_of(kind);
    while stream.files.is_empty() && !stream.is_done {
      let range = match is_oldest_first {
        true => AttachedRange::Newer(stream.maybe_after),
        false => AttachedRange::Older(stream.maybe_after),
      };
      let limit = stream.next_read;
      let messages = self.read(
        self
          .store_ref()
          .attached_messages(stream.conversation, attached, range, limit)
          .map_err(CoreError::from),
      );
      stream.is_done = messages.len() < limit;
      stream.next_read = (limit * 2).min(MAX_READ_MESSAGES);
      match messages.last().and_then(|last| last.maybe_server_id) {
        Some(last) => stream.maybe_after = Some(last),
        None => stream.is_done = true,
      }
      stream.files.extend(
        messages
          .iter()
          .flat_map(|stored| self.files_of(stored, maybe_importer))
          .filter(|file| kind.includes(file)),
      );
    }
  }

  /// `page` with where each file's bytes are now: a download moves without a write of a message.
  fn with_fresh_transfers(&self, mut page: FilesPage) -> FilesPage {
    for file in &mut page.files {
      if let Ok(attachment) = file.file_id.parse::<AttachmentId>() {
        file.transfer = self.download_view(attachment, file.size_bytes);
      }
    }
    page
  }
}

impl Ord for Head {
  fn cmp(&self, other: &Self) -> Ordering {
    // Ties go to the stream listed first, so the order doesn't depend on the heap.
    self
      .rank
      .cmp(&other.rank)
      .then_with(|| other.stream.cmp(&self.stream))
  }
}

impl PartialOrd for Head {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

/// The messages with files the store reads for files of `kind`.
fn attached_of(kind: FileKind) -> Attached {
  match kind {
    FileKind::Media => Attached::Media,
    FileKind::Documents => Attached::Document,
    FileKind::All | FileKind::Starred => Attached::Any,
  }
}

/// A file as a search keeps it: thousands of hits mustn't hold their thumbnails (#2509).
fn without_thumbnail(mut file: FileInfo) -> FileInfo {
  file.maybe_thumbnail_png = None;
  file
}

/// The heap entry of the stream's next file, if it has one.
fn head(stream: &FileStream, index: usize, is_oldest_first: bool) -> Option<Head> {
  let file = stream.files.front()?;
  let sent_at = file.maybe_sent_at.unwrap_or(i64::MIN);
  let message = teamcraft_proto::Id::snowflake(file.message).get();
  let rank = match is_oldest_first {
    true => (sent_at.saturating_neg(), message.saturating_neg()),
    false => (sent_at, message),
  };
  Some(Head { rank, stream: index })
}
