//! Row flags: what the unread counts need of a message, kept beside it so a count needn't decode it
//! (docs/unread-model.md §4.3, §4.4). The store doesn't know the user's rules: the core hands it a
//! [`RowClassifier`] ([`super::LocalStore::set_row_classifier`]), which decides every message the
//! store writes. A store that keeps flags counts a range of a conversation from them; every other
//! store, and a range the flags don't cover yet, is counted by decoding its rows with the same
//! classifier, so both give the same answer.

use teamcraft_proto::{ConversationId, Id, MessageId};

use super::{LocalStore, MessageFilter, MessageOrder, StoreError, StoredMessage};

/// What a message is to the unread counts (docs/unread-model.md §4.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowFlags {
  /// Somebody else's message on the feed: unread once it is after the read position.
  pub counts: bool,
  /// It counts and mentions the user.
  pub mentions_me: bool,
}

/// Which rules decided a message's flags: a hash of them, so flags decided under other rules are
/// told apart and decided again (§4.7). Never 0, which the store keeps for "not decided".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RulesRevision(i64);

/// Decides the [`RowFlags`] of a message: the core's rules, handed to the store.
pub trait RowClassifier: Send + Sync {
  /// The revision of the rules [`Self::flags`] decides by.
  fn revision(&self) -> RulesRevision;
  /// `message`'s flags.
  fn flags(&self, message: &StoredMessage) -> RowFlags;
}

/// Where a conversation's unread rows start (`crate::unread_rule::UnreadBoundary`): after the read
/// position, or from a "mark unread" mark on. Only server messages ever count, so a server ID
/// places it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnreadStart {
  /// Never read: every counting row.
  Everything,
  /// The rows after this one (the read position).
  After(MessageId),
  /// This row and the rows after it (the mark).
  From(MessageId),
}

/// How many counting rows a range of a conversation holds, and how many of them mention the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnreadTally {
  pub rows: usize,
  pub mentions: usize,
}

/// What a store keeps of a conversation's unread state on write ([`LocalStore::unread_summary`],
/// docs/unread-model.md §4.3 `ConversationSummary`): read in O(1) instead of counting rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnreadSummary {
  /// The counts, if they are decided: `None` until the store's job decided them (an upgrade, other
  /// rules, a conversation written without rules).
  pub maybe_counted: Option<CountedUnread>,
  pub activity: KeptActivity,
}

/// A conversation's unread counts as the store keeps them: under which rules and from which start
/// they hold ([`Self::holds`]); a reader under other rules or another start counts instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CountedUnread {
  pub revision: RulesRevision,
  /// [`UnreadStart::lowest`] of the start they were counted from.
  pub lowest: i64,
  pub tally: UnreadTally,
  /// The first counting row from the start on.
  pub maybe_first: Option<MessageOrder>,
}

/// The newest `sent_at` among a conversation's readable feed rows, as the store keeps it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeptActivity {
  /// Not known: a write removed the newest row, or the store hasn't looked yet.
  #[default]
  Unknown,
  /// The feed holds no readable row.
  None,
  /// Milliseconds since the epoch, as the rows' `sent_at_ms`.
  At(i64),
}

/// What a slice of classifying a conversation's rows left ([`LocalStore::classify_rows`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassifySlice {
  /// Every row from the start on carries flags of the current rules.
  Done,
  /// Rows after this one wait.
  Continue(MessageOrder),
}

impl RulesRevision {
  /// The revision named by `hash`, a hash of the rules.
  pub fn from_hash(hash: u64) -> Self {
    // Kept to 63 bits, as SQL keeps a signed integer; 0 is taken.
    Self(i64::try_from(hash >> 1).unwrap_or(i64::MAX).max(1))
  }

  pub fn get(self) -> i64 {
    self.0
  }

  /// The revision a store kept as [`Self::get`]; `None` for 0, "not decided".
  #[cfg(any(
    all(feature = "sqlcipher", not(target_arch = "wasm32")),
    all(feature = "web-sqlite", target_arch = "wasm32")
  ))]
  pub(crate) fn from_kept(raw: i64) -> Option<Self> {
    (raw != 0).then_some(Self(raw))
  }
}

impl UnreadStart {
  /// The smallest server ID (as its snowflake) the range holds.
  pub fn lowest(self) -> i64 {
    match self {
      Self::Everything => i64::MIN,
      Self::After(id) => id.snowflake().get().saturating_add(1),
      Self::From(id) => id.snowflake().get(),
    }
  }

  /// Whether `message` is inside the range: a server message at or after [`Self::lowest`].
  pub fn holds(self, message: &StoredMessage) -> bool {
    message
      .maybe_server_id
      .is_some_and(|id| id.snowflake().get() >= self.lowest())
  }
}

impl CountedUnread {
  /// Whether these counts are the ones of `start` under the rules of `revision`.
  pub fn holds(&self, revision: RulesRevision, start: UnreadStart) -> bool {
    self.revision == revision && self.lowest == start.lowest()
  }
}

impl UnreadTally {
  /// Adds `flags` of a counting row.
  pub(crate) fn add(&mut self, flags: RowFlags) {
    if flags.counts {
      self.rows += 1;
      self.mentions += usize::from(flags.mentions_me);
    }
  }
}

impl std::ops::Add for UnreadTally {
  type Output = Self;

  fn add(self, other: Self) -> Self {
    Self {
      rows: self.rows + other.rows,
      mentions: self.mentions + other.mentions,
    }
  }
}

/// [`LocalStore::unread_tally`] by decoding the conversation's feed: the stores without flags.
pub(crate) fn decoded_tally(
  store: &(impl LocalStore + ?Sized),
  conversation: ConversationId,
  start: UnreadStart,
  classifier: &dyn RowClassifier,
) -> Result<UnreadTally, StoreError> {
  let mut tally = UnreadTally::default();
  store.visit_messages(conversation, MessageFilter::TopLevel, &mut |message| {
    if start.holds(message) {
      tally.add(classifier.flags(message));
    }
  })?;
  Ok(tally)
}

/// [`LocalStore::first_unread`] by decoding the conversation's feed: the stores without flags.
pub(crate) fn decoded_first_unread(
  store: &(impl LocalStore + ?Sized),
  conversation: ConversationId,
  start: UnreadStart,
  classifier: &dyn RowClassifier,
) -> Result<Option<MessageOrder>, StoreError> {
  let mut maybe_first: Option<MessageOrder> = None;
  store.visit_messages(conversation, MessageFilter::TopLevel, &mut |message| {
    if maybe_first.is_none() && start.holds(message) && classifier.flags(message).counts {
      maybe_first = Some(message.order());
    }
  })?;
  Ok(maybe_first)
}
