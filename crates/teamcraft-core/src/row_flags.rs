//! The unread counts' row flags (docs/unread-model.md §4.3, §4.7): the one row classifier
//! ([`RowClass`]) handed to the store, which decides every message it writes by it (a new
//! message, a decrypted placeholder, an edited target: all are a write of the row), the job that
//! decides the rows written before, or under other rules, and the counts of a conversation under
//! its [`UnreadBoundary`].
//!
//! The rules are the user's [`MentionRule`] and the workspace's import account, both read from the
//! store, with a revision hashed from them: a change of either (a keyword, the display name, the
//! policy) is a new revision, and the store stops trusting the flags of the old one. The job then
//! decides each conversation's rows after its read position again, a slice at a time; rows before
//! it never count, so they need no flags. Until a conversation is decided, the store counts it by
//! decoding its rows, with the same classifier.

use std::sync::Arc;
use std::time::{Duration, Instant};

use teamcraft_client_api::notify::MentionRule;
use teamcraft_proto::{ConversationId, Id, UserId};

use crate::error::CoreError;
use crate::notify_rules::stored_mention_rule;
use crate::read_position;
use crate::store::{
  ClassifySlice, LocalStore, MessageOrder, RowClassifier, RowFlags, RulesRevision, StoredMessage,
  UnreadStart, UnreadTally,
};
use crate::unread_rule::RowRules;
pub use crate::unread_rule::{RowClass, UnreadBoundary};

/// What the classifier decides by besides the rules: raised when [`RowClass::of`] changes what it
/// decides, so a store upgraded with the app decides its rows again.
const CLASSIFIER_VERSION: u32 = 1;
/// Rows the job looks at per call into the store: a short hold of its connection, so the writes of
/// the engine and the reads of other lanes get their turn between two.
const ROWS_PER_CALL: usize = 128;
/// How long a slice of the job runs at most before it hands the thread back
/// (docs/unread-model.md §4.8, the cache lane's budget).
pub const DEFAULT_SLICE: Duration = Duration::from_millis(40);

/// The rules a row's flags are decided by: the user's mention rule and the import account.
#[derive(Debug)]
pub struct UnreadRules {
  mention: MentionRule,
  maybe_importer: Option<UserId>,
  revision: RulesRevision,
}

/// Decides the rows that wait for flags, a slice at a time ([`Self::step`]). Kept by the host's
/// loop between slices; a restart begins again at the conversation, and the rows decided before
/// are passed over without decoding.
#[derive(Clone, Debug, Default)]
pub struct RowFlagsJob {
  maybe_at: Option<Resume>,
  is_backlog: bool,
}

/// When a slice of [`RowFlagsJob::step`] ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowFlagsSlice {
  /// How long it runs at most, on the monotonic clock (it makes one call at least).
  pub max_duration: Duration,
  /// Rows it looks at at most; `usize::MAX` for no count.
  pub max_rows: usize,
}

/// Where the job stopped: in which conversation, after which row, under which rules, and from
/// where it began deciding that conversation.
#[derive(Clone, Copy, Debug)]
struct Resume {
  conversation: ConversationId,
  revision: RulesRevision,
  after: MessageOrder,
  start: UnreadStart,
}

/// Hands the store the current rules, so every row written from now on carries flags: the app
/// calls it when its client opens, before the catch-up writes anything. Nothing for a store that
/// keeps no flags, or before enrollment; a failure only leaves the job to do it.
pub fn install(store: &impl LocalStore) {
  // The import account first: the store decides which rows its additions hide on every write.
  if let Err(error) = store.set_import_account(crate::imported::importer(store)) {
    tracing::warn!(%error, "import account not handed to the store yet");
  }
  if !store.keeps_row_flags() {
    return;
  }
  let Some(rules) = UnreadRules::from_store(store) else {
    return;
  };
  if let Err(error) = store.set_row_classifier(Arc::new(rules)) {
    tracing::warn!(%error, "unread row rules not handed to the store yet");
  }
}

impl UnreadRules {
  pub fn new(mention: MentionRule, maybe_importer: Option<UserId>) -> Self {
    // A hash of a fixed algorithm over a fixed encoding: the same revision in every build, so a
    // new toolchain doesn't decide every row again.
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&CLASSIFIER_VERSION.to_le_bytes());
    hasher.update(&mention.canonical_bytes());
    match maybe_importer {
      Some(importer) => {
        hasher.update(&[1]);
        hasher.update(&importer.snowflake().get().to_le_bytes());
      },
      None => hasher.update(&[0]),
    }
    Self {
      mention,
      maybe_importer,
      // Shifted so `RulesRevision::from_hash` keeps all 32 bits.
      revision: RulesRevision::from_hash(u64::from(hasher.finalize()) << 1),
    }
  }

  /// The rules as the store knows the user, the preferences and the policy; `None` before
  /// enrollment.
  pub fn from_store(store: &impl LocalStore) -> Option<Self> {
    Some(Self::new(
      stored_mention_rule(store)?,
      crate::imported::importer(store),
    ))
  }

  /// What `message` is to the counts (docs/unread-model.md §4.2).
  pub fn class_of(&self, message: &StoredMessage) -> RowClass {
    RowClass::of(
      message,
      &RowRules {
        mention: &self.mention,
        maybe_importer: self.maybe_importer,
      },
    )
  }

  /// How many rows of `conversation` are unread under `boundary`, and how many of them mention the
  /// user: the store's counting rows from the boundary's start, and the marked row when it is the
  /// user's own ([`UnreadBoundary::is_unread`]).
  pub fn unread_tally(
    &self,
    store: &impl LocalStore,
    conversation: ConversationId,
    boundary: UnreadBoundary,
  ) -> Result<UnreadTally, CoreError> {
    let mut tally = store.unread_tally(conversation, boundary.start(), self)?;
    if self.marked_own_row(store, conversation, boundary)?.is_some() {
      tally.rows += 1;
    }
    Ok(tally)
  }

  /// The first unread row of `conversation` under `boundary`: the marked row when it is the user's
  /// own (it is the range's first), else the store's first counting row.
  pub fn first_unread(
    &self,
    store: &impl LocalStore,
    conversation: ConversationId,
    boundary: UnreadBoundary,
  ) -> Result<Option<MessageOrder>, CoreError> {
    if let Some(order) = self.marked_own_row(store, conversation, boundary)? {
      return Ok(Some(order));
    }
    Ok(store.first_unread(conversation, boundary.start(), self)?)
  }

  /// The marked row, if the user marked their own message unread: one lookup.
  fn marked_own_row(
    &self,
    store: &impl LocalStore,
    conversation: ConversationId,
    boundary: UnreadBoundary,
  ) -> Result<Option<MessageOrder>, CoreError> {
    let Some(mark) = boundary.maybe_mark() else {
      return Ok(None);
    };
    let Some(row) = store.message_by_server_id(conversation, mark)? else {
      return Ok(None);
    };
    let class = self.class_of(&row);
    Ok((class == RowClass::Own && boundary.is_unread(&row, class)).then(|| row.order()))
  }
}

impl RowClassifier for UnreadRules {
  fn revision(&self) -> RulesRevision {
    self.revision
  }

  fn flags(&self, message: &StoredMessage) -> RowFlags {
    match self.class_of(message) {
      RowClass::Counts { mentions_me } => RowFlags {
        counts: true,
        mentions_me,
      },
      // The user's own marked row is the one own row that is unread: decided by its boundary,
      // not by a flag (`UnreadRules::unread_tally`).
      RowClass::Own | RowClass::Never => RowFlags::default(),
    }
  }
}

impl Default for RowFlagsSlice {
  fn default() -> Self {
    Self {
      max_duration: DEFAULT_SLICE,
      max_rows: usize::MAX,
    }
  }
}

impl RowFlagsJob {
  /// Whether the last slice stopped with rows still waiting: the host runs the next one soon
  /// instead of on its next tick.
  pub fn is_backlog(&self) -> bool {
    self.is_backlog
  }

  /// Hands the store the current rules, then decides waiting rows until `limit` or until none
  /// wait. Returns [`Self::is_backlog`]. Nothing for a store that keeps no flags, or before
  /// enrollment.
  ///
  /// The import's additions (docs/unread-model.md §5 step 4) are decided with what the slice has
  /// left: the counts decode until their rows carry flags, a feed not decided yet is laid out as
  /// before, so the counts go first.
  pub fn step(&mut self, store: &impl LocalStore, limit: RowFlagsSlice) -> Result<bool, CoreError> {
    let started = Instant::now();
    self.is_backlog = false;
    let is_flags_backlog = match UnreadRules::from_store(store).filter(|_| store.keeps_row_flags()) {
      Some(rules) => self.step_with(store, Arc::new(rules), limit)?,
      None => false,
    };
    let left = limit.max_duration.saturating_sub(started.elapsed());
    let is_import_backlog = if is_flags_backlog || left.is_zero() {
      store.next_import_undecided()?.is_some()
    } else {
      decide_import_rows(store, left)?
    };
    self.is_backlog = is_flags_backlog || is_import_backlog;
    Ok(self.is_backlog)
  }

  /// [`Self::step`] under `rules`.
  fn step_with(
    &mut self,
    store: &impl LocalStore,
    rules: Arc<UnreadRules>,
    limit: RowFlagsSlice,
  ) -> Result<bool, CoreError> {
    let revision = rules.revision;
    store.set_row_classifier(rules)?;
    let started = Instant::now();
    let mut looked_at = 0usize;
    loop {
      // Rows decided under other rules before a change: the conversation begins again.
      let maybe_resume = self.maybe_at.take().filter(|at| at.revision == revision);
      let Some(conversation) = maybe_resume.map(|at| at.conversation).map_or_else(
        || store.next_unclassified(),
        |conversation| Ok(Some(conversation)),
      )?
      else {
        return Ok(false);
      };
      let now_start = read_position::read_state(store, conversation)?
        .effective()
        .map_or(UnreadStart::Everything, UnreadStart::After);
      // Resumed: from the later of where it began and where the read position is now. Rows read
      // meanwhile need no flags, and rows before where it began were never decided.
      let start = maybe_resume.map_or(now_start, |at| later(at.start, now_start));
      let rows = ROWS_PER_CALL.min(limit.max_rows.saturating_sub(looked_at)).max(1);
      let slice = store.classify_rows(conversation, start, maybe_resume.map(|at| at.after), rows)?;
      looked_at = looked_at.saturating_add(rows);
      if let ClassifySlice::Continue(after) = slice {
        self.maybe_at = Some(Resume {
          conversation,
          revision,
          after,
          start,
        });
      }
      if looked_at >= limit.max_rows || started.elapsed() >= limit.max_duration {
        self.is_backlog = true;
        return Ok(true);
      }
    }
  }
}

/// Decides the conversations whose rows wait for the import account the store was told (at client
/// open and with every write of the verified workspace state), one per call into the store
/// (docs/unread-model.md §5 step 4), until none waits or `max_duration` is up: whether some still
/// wait. A conversation is decided in one go; its events, not its messages, are read. Nothing for
/// a store that keeps no such flag.
fn decide_import_rows(store: &impl LocalStore, max_duration: Duration) -> Result<bool, CoreError> {
  let started = Instant::now();
  let mut maybe_last = None;
  while let Some(conversation) = store.next_import_undecided()? {
    // One that stays undecided (a connection that only reads) is left to the writer.
    if maybe_last == Some(conversation) {
      return Ok(false);
    }
    store.decide_import_rows(conversation)?;
    maybe_last = Some(conversation);
    if started.elapsed() >= max_duration {
      return Ok(store.next_import_undecided()?.is_some());
    }
  }
  Ok(false)
}

/// Of two starts, the one whose range is the shorter.
fn later(first: UnreadStart, second: UnreadStart) -> UnreadStart {
  if second.lowest() > first.lowest() {
    second
  } else {
    first
  }
}

#[cfg(test)]
#[cfg(all(feature = "sqlcipher", not(target_arch = "wasm32")))]
mod tests {
  use rand_core::OsRng;
  use teamcraft_crypto::secret::SymmetricKey;
  use teamcraft_proto::ConversationId;

  use super::*;
  use crate::store::{EditRecord, MessageContent, SqlCipherStore, StaticKeySource, Table};
  use crate::unread_rule::tests::{IMPORTER, ME, every_kind_of_row, id, rule, text};

  /// docs/unread-model.md §4.2 through the store: every kind of row, written as a sync writes it,
  /// carries the flags of its class; the placeholder written again decrypted is decided again.
  #[test]
  fn every_kind_of_row_is_written_with_its_flags() {
    let store = store();
    let rules = rules();
    store.set_row_classifier(Arc::new(rules)).unwrap();
    for (name, row, expected) in every_kind_of_row() {
      store.upsert_message(&row).unwrap();
      let (flags, revision) = store.flags_of(row.conversation_id, row.client_message_id);
      assert_eq!(flags, flags_of(expected), "{name}");
      assert_eq!(revision, self::rules().revision.get(), "{name}");
    }
  }

  /// §4.4: an edit is the target written again, its mention decided on the new text.
  #[test]
  fn an_edit_decides_the_mention_again() {
    let store = store();
    store.set_row_classifier(Arc::new(rules())).unwrap();
    let mut row = text(40, 2, "plain words");
    store.upsert_message(&row).unwrap();
    assert!(
      !store
        .flags_of(row.conversation_id, row.client_message_id)
        .0
        .mentions_me
    );
    row.edits.push(EditRecord {
      body: "plain words".into(),
      replaced_at_ms: 1,
    });
    row.is_edited = true;
    if let MessageContent::Text { body, .. } = &mut row.content {
      *body = "about the deploy".into();
    }
    store.upsert_message(&row).unwrap();
    assert!(
      store
        .flags_of(row.conversation_id, row.client_message_id)
        .0
        .mentions_me
    );
  }

  /// The job decides what waits, slice by slice, and stops at the slice's limit.
  #[test]
  fn the_job_decides_in_slices_and_resumes() {
    let store = store();
    let conversation: ConversationId = id(10);
    for n in 1..=10 {
      store.upsert_message(&text(n, 2, "hello")).unwrap();
    }
    store.set_row_classifier(Arc::new(rules())).unwrap();
    let mut job = RowFlagsJob::default();
    // No account in the store: the job decides by rules handed in directly.
    let mut slices = 0;
    loop {
      slices += 1;
      if !job.step_with(&store, Arc::new(rules()), rows(4)).unwrap() {
        break;
      }
    }
    assert_eq!(slices, 4, "4 + 4 + 2 rows, then one that finds none waiting");
    assert_eq!(store.next_unclassified().unwrap(), None);
    assert!(
      store
        .flags_of(conversation, text(10, 2, "").client_message_id)
        .0
        .counts
    );
  }

  /// Step 4: told the policy's import account, the store leaves the conversations written before
  /// to the job, which decides them, so their feeds leave the import's additions out.
  #[test]
  fn the_job_decides_the_import_s_additions_of_rows_written_before() {
    use crate::store::{ConversationEvent, LocalStore as _};
    use crate::workspace::WorkspaceState;

    let store = store();
    let conversation: ConversationId = id(10);
    let adding = StoredMessage {
      sender_user_id: id(IMPORTER),
      content: MessageContent::Event {
        event: ConversationEvent::MemberAdded {
          user: id(5),
          history: teamcraft_proto::HistoryPolicy::Full,
        },
      },
      ..text(1, IMPORTER, "")
    };
    store.upsert_message(&adding).unwrap();
    store.upsert_message(&text(2, 2, "hello")).unwrap();
    assert_eq!(store.feed_len(conversation).unwrap(), 2, "not told yet: all rows");
    let mut state = WorkspaceState::default();
    state.policy.import.maybe_importer = Some(id(IMPORTER));
    // Stored as a workspace sync stores it: the store is told the account, and its conversation
    // with events waits for the job.
    crate::client::store_workspace(&store, &state).unwrap();
    assert_eq!(store.next_import_undecided().unwrap(), Some(conversation));

    let mut job = RowFlagsJob::default();
    assert!(!job.step(&store, RowFlagsSlice::default()).unwrap());
    assert_eq!(store.next_import_undecided().unwrap(), None);
    assert!(
      store
        .feed_hides_imports(conversation, Some(id(IMPORTER)))
        .unwrap()
    );
    assert_eq!(store.feed_len(conversation).unwrap(), 1);
    assert_eq!(
      store.import_hidden_rows(conversation).unwrap(),
      vec![adding.client_message_id]
    );
  }

  /// §4.2, decision 5: the user's own message marked unread is unread, and the first; other own
  /// rows are not.
  #[test]
  fn a_marked_own_row_is_unread_and_first() {
    let store = store();
    let conversation: ConversationId = id(10);
    store.set_row_classifier(Arc::new(rules())).unwrap();
    for (n, sender) in [(1, 2), (2, ME), (3, 2), (4, ME), (5, 2)] {
      store.upsert_message(&text(n, sender, "hello")).unwrap();
    }
    let rules = rules();
    let marked = UnreadBoundary::new(Some(text(2, ME, "").maybe_server_id.unwrap()), None);
    assert_eq!(
      rules.unread_tally(&store, conversation, marked).unwrap(),
      UnreadTally { rows: 3, mentions: 0 },
      "the marked own row, rows 3 and 5"
    );
    assert_eq!(
      rules.first_unread(&store, conversation, marked).unwrap(),
      Some(text(2, ME, "").order())
    );
    let marked_other = UnreadBoundary::new(Some(text(3, 2, "").maybe_server_id.unwrap()), None);
    assert_eq!(
      rules
        .unread_tally(&store, conversation, marked_other)
        .unwrap()
        .rows,
      2
    );
  }

  /// §4.7: the read position moves while the job is in a conversation. The rows read meanwhile
  /// are not decoded, and the conversation counts from the flags from the new position on.
  #[test]
  fn a_read_position_moved_mid_job_skips_the_rows_read() {
    let store = store();
    let conversation: ConversationId = id(10);
    for n in 1..=10 {
      store.upsert_message(&text(n, 2, "hello")).unwrap();
    }
    let mut job = RowFlagsJob::default();
    assert!(job.step_with(&store, Arc::new(rules()), rows(4)).unwrap());
    read_through(&store, conversation, 7);
    let before = crate::store::decoded_rows();
    while job.step_with(&store, Arc::new(rules()), rows(4)).unwrap() {}
    assert_eq!(crate::store::decoded_rows() - before, 3, "rows 8 to 10 only");
    assert_eq!(
      store.flags_of(conversation, text(6, 2, "").client_message_id).1,
      0
    );
    let before = crate::store::decoded_rows();
    let boundary = UnreadBoundary::new(None, text(7, 2, "").maybe_server_id);
    assert_eq!(
      rules().unread_tally(&store, conversation, boundary).unwrap().rows,
      3
    );
    assert_eq!(crate::store::decoded_rows() - before, 0);
  }

  /// A read state gone mid-job (history wiped, store repaired): the conversation is decided from
  /// where the job began, never from before rows it didn't decide.
  #[test]
  fn a_read_state_gone_mid_job_keeps_the_start() {
    let store = store();
    let conversation: ConversationId = id(10);
    for n in 1..=10 {
      store.upsert_message(&text(n, 2, "hello")).unwrap();
    }
    read_through(&store, conversation, 2);
    let mut job = RowFlagsJob::default();
    assert!(job.step_with(&store, Arc::new(rules()), rows(4)).unwrap());
    store
      .delete(Table::ReadStates, &conversation.to_string())
      .unwrap();
    while job.step_with(&store, Arc::new(rules()), rows(4)).unwrap() {}
    assert_eq!(
      store.flags_of(conversation, text(1, 2, "").client_message_id).1,
      0
    );
    let everything = UnreadBoundary::new(None, None);
    let before = crate::store::decoded_rows();
    assert_eq!(
      rules()
        .unread_tally(&store, conversation, everything)
        .unwrap()
        .rows,
      10
    );
    assert_eq!(
      crate::store::decoded_rows() - before,
      2,
      "rows 1 and 2, undecided"
    );
  }

  /// A read state that doesn't decode stops the job with the error, deciding nothing.
  #[test]
  fn an_unreadable_read_state_is_reported() {
    let store = store();
    let conversation: ConversationId = id(10);
    store.upsert_message(&text(1, 2, "hello")).unwrap();
    store
      .put(Table::ReadStates, &conversation.to_string(), b"not json")
      .unwrap();
    let mut job = RowFlagsJob::default();
    assert!(job.step_with(&store, Arc::new(rules()), rows(4)).is_err());
    assert_eq!(store.next_unclassified().unwrap(), Some(conversation));
  }

  /// The revision depends on the rules alone, in every build.
  #[test]
  fn the_revision_is_stable() {
    let other = UnreadRules::new(rule(), None);
    assert_ne!(rules().revision, other.revision);
    assert_eq!(rules().revision.get(), STABLE_REVISION);
  }

  /// The revision of [`rules`] as this version computes it: a change means every store decides its
  /// rows again, so it changes only with [`CLASSIFIER_VERSION`] or the rule's encoding.
  const STABLE_REVISION: i64 = 116_316_073;

  fn rows(max_rows: usize) -> RowFlagsSlice {
    RowFlagsSlice {
      max_duration: Duration::MAX,
      max_rows,
    }
  }

  fn read_through(store: &SqlCipherStore, conversation: ConversationId, n: i64) {
    let state = crate::read_position::ReadState {
      maybe_server: text(n, 2, "").maybe_server_id,
      ..Default::default()
    };
    crate::records::put_json(store, Table::ReadStates, &conversation.to_string(), &state).unwrap();
  }

  fn rules() -> UnreadRules {
    UnreadRules::new(rule(), Some(id(IMPORTER)))
  }

  fn flags_of(class: RowClass) -> RowFlags {
    match class {
      RowClass::Counts { mentions_me } => RowFlags {
        counts: true,
        mentions_me,
      },
      RowClass::Own | RowClass::Never => RowFlags::default(),
    }
  }

  fn store() -> SqlCipherStore {
    SqlCipherStore::open_in_memory(&StaticKeySource::new(SymmetricKey::generate(&mut OsRng))).unwrap()
  }
}
