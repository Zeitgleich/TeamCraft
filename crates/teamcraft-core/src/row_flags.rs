//! The unread counts' row flags (docs/unread-model.md §4.3, §4.7): the one row classifier
//! ([`RowClass::of`]) handed to the store, which decides every message it writes by it (a new
//! message, a decrypted placeholder, an edited target: all are a write of the row), and the job
//! that decides the rows written before, or under other rules.
//!
//! The rules are the user's [`MentionRule`] and the workspace's import account, both read from the
//! store, with a revision hashed from them: a change of either (a keyword, the display name, the
//! policy) is a new revision, and the store stops trusting the flags of the old one. The job then
//! decides each conversation's rows after its read position again, a slice at a time; rows before
//! it never count, so they need no flags. Until a conversation is decided, the store counts it by
//! decoding its rows, with the same classifier.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use teamcraft_client_api::notify::MentionRule;
use teamcraft_proto::{ConversationId, UserId};

use crate::error::CoreError;
use crate::notify_rules::stored_mention_rule;
use crate::read_position;
use crate::store::{
  ClassifySlice, LocalStore, MessageOrder, RowClassifier, RowFlags, RulesRevision, StoredMessage, UnreadStart,
};
use crate::unread_rule::{RowClass, RowRules};

/// What the classifier decides by besides the rules: raised when [`RowClass::of`] changes what it
/// decides, so a store upgraded with the app decides its rows again.
const CLASSIFIER_VERSION: u32 = 1;
/// Rows the job looks at per call into the store: a short hold of its connection, so the writes of
/// the engine and the reads of other lanes get their turn between two.
const ROWS_PER_CALL: usize = 128;
/// How long a slice of the job runs at most before it hands the thread back
/// (docs/unread-model.md §4.8, the cache lane's budget).
pub const DEFAULT_SLICE_MS: i64 = 40;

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
  /// Time on the caller's clock after which the slice ends (it makes one call at least).
  pub max_ms: i64,
  /// Rows it looks at at most; `usize::MAX` for no count.
  pub max_rows: usize,
}

/// Where the job stopped: in which conversation, after which row, under which rules.
#[derive(Clone, Copy, Debug)]
struct Resume {
  conversation: ConversationId,
  revision: RulesRevision,
  after: MessageOrder,
}

impl UnreadRules {
  pub fn new(mention: MentionRule, maybe_importer: Option<UserId>) -> Self {
    let mut hasher = DefaultHasher::new();
    (CLASSIFIER_VERSION, &mention, maybe_importer).hash(&mut hasher);
    Self {
      mention,
      maybe_importer,
      revision: RulesRevision::from_hash(hasher.finish()),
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
}

impl RowClassifier for UnreadRules {
  fn revision(&self) -> RulesRevision {
    self.revision
  }

  fn flags(&self, message: &StoredMessage) -> RowFlags {
    let rules = RowRules {
      mention: &self.mention,
      maybe_importer: self.maybe_importer,
    };
    match RowClass::of(message, &rules) {
      RowClass::Counts { mentions_me } => RowFlags {
        counts: true,
        mentions_me,
      },
      RowClass::Own | RowClass::Never => RowFlags::default(),
    }
  }
}

impl Default for RowFlagsSlice {
  fn default() -> Self {
    Self {
      max_ms: DEFAULT_SLICE_MS,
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
  /// wait. `now_ms` is the host's clock. Returns [`Self::is_backlog`]. Nothing for a store that
  /// keeps no flags, or before enrollment.
  pub fn step(
    &mut self,
    store: &impl LocalStore,
    now_ms: &dyn Fn() -> i64,
    limit: RowFlagsSlice,
  ) -> Result<bool, CoreError> {
    self.is_backlog = false;
    if !store.keeps_row_flags() {
      return Ok(false);
    }
    let Some(rules) = UnreadRules::from_store(store) else {
      return Ok(false);
    };
    self.step_with(store, Arc::new(rules), now_ms, limit)
  }

  /// [`Self::step`] under `rules`.
  fn step_with(
    &mut self,
    store: &impl LocalStore,
    rules: Arc<UnreadRules>,
    now_ms: &dyn Fn() -> i64,
    limit: RowFlagsSlice,
  ) -> Result<bool, CoreError> {
    let revision = rules.revision;
    store.set_row_classifier(rules)?;
    let started = now_ms();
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
      // A read state that doesn't decode is no position: the rows are decided from the start.
      let start = read_position::read_state(store, conversation)
        .unwrap_or_default()
        .effective()
        .map_or(UnreadStart::Everything, UnreadStart::After);
      let rows = ROWS_PER_CALL.min(limit.max_rows.saturating_sub(looked_at)).max(1);
      let slice = store.classify_rows(conversation, start, maybe_resume.map(|at| at.after), rows)?;
      looked_at = looked_at.saturating_add(rows);
      if let ClassifySlice::Continue(after) = slice {
        self.maybe_at = Some(Resume {
          conversation,
          revision,
          after,
        });
      }
      if looked_at >= limit.max_rows || now_ms().saturating_sub(started) >= limit.max_ms {
        self.is_backlog = true;
        return Ok(true);
      }
    }
  }
}

#[cfg(test)]
#[cfg(all(feature = "sqlcipher", not(target_arch = "wasm32")))]
mod tests {
  use rand_core::OsRng;
  use teamcraft_crypto::secret::SymmetricKey;
  use teamcraft_proto::ConversationId;

  use super::*;
  use crate::store::{EditRecord, MessageContent, SqlCipherStore, StaticKeySource};
  use crate::unread_rule::tests::{IMPORTER, every_kind_of_row, id, rule, text};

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
    let limit = RowFlagsSlice {
      max_ms: i64::MAX,
      max_rows: 4,
    };
    let mut job = RowFlagsJob::default();
    // No account in the store: the job decides by rules handed in directly.
    let mut slices = 0;
    loop {
      slices += 1;
      let more = job.step_with(&store, Arc::new(rules()), &|| 0, limit).unwrap();
      if !more {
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
