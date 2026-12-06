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

/// [`install`] for a process that must not write when it opens (the iOS notification extension,
/// #1198): the store gets the rules in memory only when it holds nothing decided under other
/// rules, so handing them writes nothing; then the rows this process writes carry flags and the
/// summaries stay decided. Otherwise nothing, as before: its writes leave the counts to the app's
/// job. The import account is the app's to tell.
pub fn install_without_writing(store: &impl LocalStore) {
  if !store.keeps_row_flags() {
    return;
  }
  let Some(rules) = UnreadRules::from_store(store) else {
    return;
  };
  if let Err(error) = hand_over_if_current(store, Arc::new(rules)) {
    tracing::warn!(%error, "unread row rules not handed to the store");
  }
}

/// Hands `rules` to the store if that writes nothing; whether it did.
fn hand_over_if_current(store: &impl LocalStore, rules: Arc<UnreadRules>) -> Result<bool, CoreError> {
  if store.row_rules_differ(rules.revision())? {
    return Ok(false);
  }
  store.set_row_classifier(rules)?;
  Ok(true)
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
  /// before, so the counts go first. The conversations' summaries (§4.7) come last: built from
  /// the flags, they read no row once those are decided, and the import's decisions change their
  /// activity.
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
    let left = limit.max_duration.saturating_sub(started.elapsed());
    let is_summary_backlog = if is_flags_backlog || is_import_backlog || left.is_zero() {
      store.next_unsummarized()?.is_some()
    } else {
      rebuild_summaries(store, left)?
    };
    self.is_backlog = is_flags_backlog || is_import_backlog || is_summary_backlog;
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

/// Decides the summaries that wait (docs/unread-model.md §4.7: an upgrade, new rules, a
/// conversation written without them, an activity a write took away), one conversation per call
/// into the store, until none waits or `max_duration` is up: whether some still wait. Nothing for
/// a store that keeps none.
fn rebuild_summaries(store: &impl LocalStore, max_duration: Duration) -> Result<bool, CoreError> {
  let started = Instant::now();
  let mut maybe_last = None;
  while let Some(conversation) = store.next_unsummarized()? {
    // One that stays undecided (a connection that only reads) is left to the writer.
    if maybe_last == Some(conversation) {
      return Ok(false);
    }
    store.rebuild_summary(conversation)?;
    maybe_last = Some(conversation);
    if started.elapsed() >= max_duration {
      return Ok(store.next_unsummarized()?.is_some());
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

  /// docs/unread-model.md §5 step 5: the summary kept on write against a full recount.
  mod summary {
    use teamcraft_proto::MessageId;

    use super::*;
    use crate::read_position::ReadState;
    use crate::store::{KeptActivity, MessageContent, MessageFilter, StoreError};
    use crate::unread_rule::tests::{PEER, placeholder, rule_with};

    /// Messages of the model: server IDs from 1 to this, written in any order (a backlog, a gap
    /// repaired) and again (decrypted, edited, tombstoned).
    const MESSAGES: u64 = 60;

    /// Random writes (others' and own messages in any order, placeholders and their decryption,
    /// edits, deletes and tombstones), read positions moving (this device, another device,
    /// part-way, to the newest), marks set and cleared, new rules and slices of the job. After
    /// every step a summary that holds equals a full recount by the classifier, and what a reader
    /// takes (the summary, or a count where it doesn't hold) equals it too. Once the job is done,
    /// the summary holds.
    #[test]
    fn the_summary_equals_a_recount_after_every_step() {
      for seed in 1..=16 {
        run_model(seed, 300);
      }
    }

    /// A conversation's first message decides its summary at once: nothing before it to count.
    #[test]
    fn a_conversation_s_first_message_decides_its_summary() {
      let store = store();
      let rules = Arc::new(rules());
      store
        .set_row_classifier(Arc::clone(&rules) as Arc<dyn RowClassifier>)
        .unwrap();
      store.upsert_message(&text(3, PEER, "the deploy")).unwrap();
      let summary = store.unread_summary(id(10)).unwrap().unwrap();
      let counted = summary.maybe_counted.unwrap();
      assert_eq!(counted.revision, rules.revision());
      assert_eq!(counted.tally, UnreadTally { rows: 1, mentions: 1 });
      assert_eq!(counted.maybe_first, Some(text(3, PEER, "").order()));
      assert_eq!(summary.activity, KeptActivity::At(3_000));
    }

    /// §4.4: a backlog page before the read position changes nothing of the counts, and reads no
    /// row to find that out.
    #[test]
    fn a_backlog_before_the_read_position_leaves_the_counts() {
      let store = store();
      let conversation: ConversationId = id(10);
      store.set_row_classifier(Arc::new(rules())).unwrap();
      for n in 40..=50 {
        store.upsert_message(&text(n, PEER, "hello")).unwrap();
      }
      read_through(&store, conversation, 45);
      let before = store.unread_summary(conversation).unwrap();
      let decoded = crate::store::decoded_rows();
      for n in (1..40).rev() {
        store.upsert_message(&text(n, PEER, "older")).unwrap();
      }
      assert_eq!(crate::store::decoded_rows() - decoded, 0);
      let after = store.unread_summary(conversation).unwrap();
      assert_eq!(after, before);
      assert_eq!(after.unwrap().maybe_counted.unwrap().tally.rows, 5);
    }

    /// New rules: no summary holds until the job decided it under them; meanwhile a reader counts.
    #[test]
    fn new_rules_wait_for_the_job() {
      let store = store();
      let conversation: ConversationId = id(10);
      store.set_row_classifier(Arc::new(rules())).unwrap();
      store.upsert_message(&text(1, PEER, "the release")).unwrap();
      let other = Arc::new(UnreadRules::new(
        rule_with(&["release".to_owned()]),
        Some(id(IMPORTER)),
      ));
      store
        .set_row_classifier(Arc::clone(&other) as Arc<dyn RowClassifier>)
        .unwrap();
      assert_eq!(store.next_unsummarized().unwrap(), Some(conversation));
      assert!(
        store
          .unread_summary(conversation)
          .unwrap()
          .unwrap()
          .maybe_counted
          .is_none()
      );
      let mut job = RowFlagsJob::default();
      while job.step_with(&store, Arc::clone(&other), rows(64)).unwrap() {}
      assert!(!rebuild_summaries(&store, Duration::MAX).unwrap());
      let counted = store
        .unread_summary(conversation)
        .unwrap()
        .unwrap()
        .maybe_counted
        .unwrap();
      assert_eq!(counted.revision, other.revision());
      assert_eq!(counted.tally, UnreadTally { rows: 1, mentions: 1 });
    }

    /// A crash in the middle of a received event's group of writes (issue #2610) leaves all of it
    /// or none, the sync's cursor included: the event comes again and counts once, also when it
    /// comes twice.
    #[test]
    fn a_crash_mid_group_leaves_all_or_nothing_and_a_replay_counts_once() {
      let directory = std::env::temp_dir().join(format!(
        "teamcraft-summary-{}",
        rand_core::RngCore::next_u64(&mut OsRng)
      ));
      std::fs::create_dir_all(&directory).unwrap();
      let path = directory.join("store.db");
      let key = SymmetricKey::generate(&mut OsRng);
      let conversation: ConversationId = id(10);
      {
        let store = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
        store.set_row_classifier(Arc::new(rules())).unwrap();
        store.upsert_message(&text(1, PEER, "hello")).unwrap();
        store.begin_writes().unwrap();
        store.upsert_message(&text(2, PEER, "the deploy")).unwrap();
        store.put(Table::SyncState, "cursor", b"2").unwrap();
        // The app dies here: the group never ends.
      }
      let store = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
      store.set_row_classifier(Arc::new(rules())).unwrap();
      assert_eq!(store.get(Table::SyncState, "cursor").unwrap(), None);
      assert_eq!(tally(&store, conversation), UnreadTally { rows: 1, mentions: 0 });
      for _ in 0..2 {
        crate::store::write_group(&store, || -> Result<(), StoreError> {
          store.upsert_message(&text(2, PEER, "the deploy"))?;
          store.put(Table::SyncState, "cursor", b"2")
        })
        .unwrap();
        assert_eq!(tally(&store, conversation), UnreadTally { rows: 2, mentions: 1 });
      }
      drop(store);
      std::fs::remove_dir_all(&directory).unwrap();
    }

    /// A process that must not write when it opens (the iOS notification extension) gets the rules
    /// the app handed the store, without a write, and its rows keep the summary decided; rules the
    /// store doesn't hold yet are left to the app.
    #[test]
    fn a_process_that_must_not_write_keeps_the_summary_decided() {
      let directory = std::env::temp_dir().join(format!(
        "teamcraft-summary-{}",
        rand_core::RngCore::next_u64(&mut OsRng)
      ));
      std::fs::create_dir_all(&directory).unwrap();
      let path = directory.join("store.db");
      let key = SymmetricKey::generate(&mut OsRng);
      let conversation: ConversationId = id(10);
      {
        let app = SqlCipherStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
        app.set_row_classifier(Arc::new(rules())).unwrap();
        app.upsert_message(&text(1, PEER, "hello")).unwrap();
      }
      let extension = SqlCipherStore::open(&path, &StaticKeySource::new(key)).unwrap();
      let other = Arc::new(UnreadRules::new(
        rule_with(&["release".to_owned()]),
        Some(id(IMPORTER)),
      ));
      let before = extension.last_commit();
      assert!(
        !hand_over_if_current(&extension, other).unwrap(),
        "other rules would write"
      );
      assert!(hand_over_if_current(&extension, Arc::new(rules())).unwrap());
      assert_eq!(extension.last_commit(), before, "handed over without a write");
      extension.upsert_message(&text(2, PEER, "the deploy")).unwrap();
      assert_eq!(
        tally(&extension, conversation),
        UnreadTally { rows: 2, mentions: 1 }
      );
      drop(extension);
      std::fs::remove_dir_all(&directory).unwrap();
    }

    /// A rules hash of 0 is no revision: the store keeps 0 for "not decided".
    #[test]
    fn no_rules_are_revision_zero() {
      assert_eq!(RulesRevision::from_hash(0).get(), 1);
      assert_eq!(RulesRevision::from_hash(1).get(), 1);
    }

    fn tally(store: &SqlCipherStore, conversation: ConversationId) -> UnreadTally {
      store
        .unread_summary(conversation)
        .unwrap()
        .unwrap()
        .maybe_counted
        .unwrap()
        .tally
    }

    fn run_model(seed: u64, steps: usize) {
      let store = store();
      let conversation: ConversationId = id(10);
      let all_rules = [
        Arc::new(rules()),
        Arc::new(UnreadRules::new(
          rule_with(&["release".to_owned()]),
          Some(id(IMPORTER)),
        )),
      ];
      let mut current = 0;
      store
        .set_row_classifier(Arc::clone(&all_rules[0]) as Arc<dyn RowClassifier>)
        .unwrap();
      let mut random = Random(seed);
      let mut job = RowFlagsJob::default();
      let mut read = ReadState::default();
      let mut maybe_mark: Option<MessageId> = None;
      for step in 0..steps {
        let n = i64::try_from(1 + random.below(MESSAGES)).unwrap();
        let what = random.below(13);
        match what {
          0..=2 => store.upsert_message(&text(n, PEER, body(&mut random))).unwrap(),
          // An own message: sent, the read position moves to it (as the core does).
          3 => {
            store.upsert_message(&text(n, ME, "mine")).unwrap();
            if random.below(2) == 0 {
              read.maybe_local = read.maybe_local.max(text(n, ME, "").maybe_server_id);
              put_read(&store, conversation, &read);
            }
          },
          4 => store.upsert_message(&placeholder(n)).unwrap(),
          // Decrypted, or edited: the same message written again.
          5 => store.upsert_message(&text(n, PEER, body(&mut random))).unwrap(),
          6 => {
            let mut row = text(n, PEER, body(&mut random));
            row.is_edited = true;
            store.upsert_message(&row).unwrap();
          },
          7 => store
            .delete_message(conversation, text(n, PEER, "").client_message_id)
            .unwrap(),
          8 => {
            let mut row = text(n, PEER, "");
            row.content = MessageContent::Deleted;
            store.upsert_message(&row).unwrap();
          },
          // The read position moves: this device's, or another's through the server; part-way or
          // to the newest.
          9 => {
            let to = if random.below(3) == 0 { MESSAGES as i64 } else { n };
            let position = text(to, PEER, "").maybe_server_id;
            if random.below(2) == 0 {
              read.maybe_server = read.maybe_server.max(position);
            } else {
              read.maybe_local = read.maybe_local.max(position);
            }
            put_read(&store, conversation, &read);
          },
          10 => {
            maybe_mark = match maybe_mark {
              Some(_) => None,
              None => text(n, PEER, "").maybe_server_id,
            };
          },
          11 => {
            current = 1 - current;
            store
              .set_row_classifier(Arc::clone(&all_rules[current]) as Arc<dyn RowClassifier>)
              .unwrap();
          },
          _ => {
            let max_rows = usize::try_from(1 + random.below(8)).unwrap();
            job
              .step_with(&store, Arc::clone(&all_rules[current]), rows(max_rows))
              .unwrap();
            if !job.is_backlog() {
              rebuild_summaries(&store, Duration::MAX).unwrap();
            }
          },
        }
        let context = format!("seed {seed}, step {step}, operation {what}");
        check(
          &store,
          conversation,
          &all_rules[current],
          &read,
          maybe_mark,
          &context,
        );
      }
      while job
        .step_with(&store, Arc::clone(&all_rules[current]), rows(64))
        .unwrap()
      {}
      rebuild_summaries(&store, Duration::MAX).unwrap();
      let summary = store.unread_summary(conversation).unwrap().unwrap();
      let counted = summary.maybe_counted.expect("decided once the job is done");
      assert_eq!(counted.revision, all_rules[current].revision(), "seed {seed}");
      assert_ne!(summary.activity, KeptActivity::Unknown, "seed {seed}");
      check(
        &store,
        conversation,
        &all_rules[current],
        &read,
        None,
        &format!("seed {seed}, done"),
      );
    }

    fn check(
      store: &SqlCipherStore,
      conversation: ConversationId,
      rules: &UnreadRules,
      read: &ReadState,
      maybe_mark: Option<MessageId>,
      context: &str,
    ) {
      let unmarked = UnreadBoundary::new(None, read.effective());
      let summary = store.unread_summary(conversation).unwrap().unwrap_or_default();
      if let Some(counted) = summary
        .maybe_counted
        .filter(|counted| counted.revision == rules.revision())
      {
        assert_eq!(counted.lowest, unmarked.start().lowest(), "{context}: start");
        assert_eq!(
          (counted.tally, counted.maybe_first),
          recount(store, conversation, rules, unmarked),
          "{context}: kept counts"
        );
      }
      let boundary = UnreadBoundary::new(maybe_mark, read.effective());
      let taken = match summary
        .maybe_counted
        .filter(|counted| maybe_mark.is_none() && counted.holds(rules.revision(), boundary.start()))
      {
        Some(counted) => counted.tally,
        None => rules.unread_tally(store, conversation, boundary).unwrap(),
      };
      assert_eq!(
        taken,
        recount(store, conversation, rules, boundary).0,
        "{context}: taken"
      );
      if summary.activity != KeptActivity::Unknown {
        assert_eq!(
          summary.activity,
          newest_activity(store, conversation),
          "{context}: activity"
        );
      }
    }

    /// The unread rows by decoding every message, as the reader's rule decides them.
    fn recount(
      store: &SqlCipherStore,
      conversation: ConversationId,
      rules: &UnreadRules,
      boundary: UnreadBoundary,
    ) -> (UnreadTally, Option<MessageOrder>) {
      let mut tally = UnreadTally::default();
      let mut maybe_first = None;
      for message in store.messages(conversation, MessageFilter::TopLevel).unwrap() {
        let class = rules.class_of(&message);
        if message.is_feed_row() && boundary.is_unread(&message, class) {
          tally.rows += 1;
          tally.mentions += usize::from(class.mentions_me());
          maybe_first = maybe_first.or(Some(message.order()));
        }
      }
      (tally, maybe_first)
    }

    fn newest_activity(store: &SqlCipherStore, conversation: ConversationId) -> KeptActivity {
      let rows = store
        .feed_rows(conversation, 0, store.feed_len(conversation).unwrap())
        .unwrap();
      rows
        .iter()
        .filter(|message| message.maybe_unreadable.is_none())
        .map(|message| message.sent_at_ms)
        .max()
        .map_or(KeptActivity::None, KeptActivity::At)
    }

    fn put_read(store: &SqlCipherStore, conversation: ConversationId, read: &ReadState) {
      crate::records::put_json(store, Table::ReadStates, &conversation.to_string(), read).unwrap();
    }

    fn body(random: &mut Random) -> &'static str {
      ["hello", "the deploy", "the release", "@here look", "plain"][usize::try_from(random.below(5)).unwrap()]
    }

    /// A small deterministic generator (xorshift): the same seed, the same steps.
    struct Random(u64);

    impl Random {
      fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
      }
    }
  }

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
