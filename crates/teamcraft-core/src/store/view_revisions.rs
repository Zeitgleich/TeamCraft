//! How far the store's writes moved what one conversation's screen reads (issue #2533).
//!
//! A screen that shows one conversation (its messages, their reactions, files and receipts, pins,
//! unseen reactions, older history, the names in it) read all of it again on every change of the
//! store: a busy channel elsewhere made the open chat re-read and re-decode everything about once a
//! second. Every committed write now moves a number: the written conversation's, when the record
//! belongs to one conversation, and the shared one otherwise (names, spaces, the workspace, records
//! this module can't place). The screen keeps the [`ViewRevision`] its last pass read at and skips
//! the next pass while it is the same.
//!
//! Conservative by construction: a record this module doesn't know is shared, so a new kind of
//! record costs re-reads, never a stale screen. Only records no conversation's screen reads (MLS
//! state, the search index, the sidebar's tallies and unread counts, the sync cursor) move nothing. The numbers move once the write committed
//! ([`super::TrackedStore`] publishes its notes then), so a reader that sees a new number reads
//! what it counts. They live in memory; the numbers are handed out from one count for the whole
//! process, and a new ledger starts with a shared number of its own, so a core opened again (after
//! a suspend, another account) never repeats what a screen kept from the one before.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use teamcraft_proto::ConversationId;

use super::Table;

/// Hands out every number of every ledger in the process: no two moves get the same one.
static LAST_NUMBER: AtomicU64 = AtomicU64::new(0);

/// Records of [`Table::SyncState`] and [`Table::Account`] keyed `{prefix}{conversation}…`: what
/// one conversation's screen shows (catch-up marks, reactions, older history and its holes, drafts,
/// bookmarks, the shared page) or what only that conversation's sync reads. Any other record of
/// these tables is shared.
const CONVERSATION_RECORD_PREFIXES: [&str; 22] = [
  "catching_up/",
  "my_reactions/",
  "early_reactions/",
  "older_history/",
  "history_gaps/",
  "history/",
  "history-jump/",
  "key_wait/",
  "live_head/",
  "newest-control/",
  "early-controls/",
  "pending_commit/",
  "pending_post/",
  "rejoin/",
  "readded/",
  "dm-setup/",
  "group-info-published/",
  "meeting-removals/",
  "media_purge/",
  "draft_reply/",
  "bookmarks/",
  "canvas/",
];

/// Records of [`Table::SyncState`] no screen reads, written as the sync goes on: the gateway's
/// session and backlog cursors (`crate::records::SYNC_KEY`).
const UNSEEN_SYNC_RECORDS: [&str; 1] = [crate::records::SYNC_KEY];

/// The numbers [`ViewRevisions`] keeps for one conversation's screen. Equal values: nothing the
/// screen reads was written in between (by this core, while it was open).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewRevision {
  /// Moves with every write of the conversation's own records and messages.
  pub conversation: u64,
  /// Moves with every write any conversation's screen may read: people, spaces, the workspace,
  /// records not placed in one conversation.
  pub shared: u64,
  /// Moves with people's presence and custom status, which a screen shows next to names: an
  /// active workspace changes them all the time, and they move nothing else a screen reads.
  pub presence: u64,
}

/// The numbers of every conversation, shared by the store's clones on all threads. Cheap to ask:
/// one short lock over memory, never held across a read or a write of the store.
#[derive(Clone, Debug)]
pub struct ViewRevisions {
  ledger: Arc<Mutex<Ledger>>,
}

/// What moved since a number a reader saw ([`ViewRevisions::moved_since`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewMovesSince {
  /// The number to ask from next time.
  pub at: u64,
  /// Every screen's number moved: also covers presence and every conversation.
  pub is_shared: bool,
  /// People's presence or custom status moved ([`ViewRevision::presence`]).
  pub is_presence: bool,
  /// The conversations whose own number moved.
  pub conversations: Vec<ConversationId>,
}

/// What a write moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewScope {
  Conversation(ConversationId),
  Shared,
  /// People's presence and custom status ([`ViewRevision::presence`]).
  Presence,
  /// No screen reads the record.
  Unseen,
}

#[derive(Debug)]
struct Ledger {
  conversations: HashMap<ConversationId, u64>,
  shared: u64,
  presence: u64,
}

impl Default for ViewRevisions {
  fn default() -> Self {
    Self {
      ledger: Arc::new(Mutex::new(Ledger {
        conversations: HashMap::new(),
        shared: next_number(),
        presence: 0,
      })),
    }
  }
}

impl ViewRevisions {
  /// Where `conversation`'s screen stands now.
  pub fn of(&self, conversation: ConversationId) -> ViewRevision {
    let ledger = self.lock();
    ViewRevision {
      conversation: ledger.conversations.get(&conversation).copied().unwrap_or(0),
      shared: ledger.shared,
      presence: ledger.presence,
    }
  }

  /// Where what every screen may read stands ([`ViewRevision::shared`]).
  pub fn shared(&self) -> u64 {
    self.lock().shared
  }

  /// What moved after `since` (a [`ViewMovesSince::at`] of this process): for a reader that keeps
  /// answers of many conversations (the desktop and web UI) and asks once per change.
  pub fn moved_since(&self, since: u64) -> ViewMovesSince {
    let ledger = self.lock();
    ViewMovesSince {
      // Read under the lock: every number of this ledger handed out later is above it.
      at: LAST_NUMBER.load(Ordering::Relaxed),
      is_shared: ledger.shared > since,
      is_presence: ledger.presence > since,
      conversations: ledger
        .conversations
        .iter()
        .filter(|(_, number)| **number > since)
        .map(|(conversation, _)| *conversation)
        .collect(),
    }
  }

  /// Moves the numbers the committed writes of `scopes` touch.
  pub(crate) fn publish(&self, scopes: impl IntoIterator<Item = ViewScope>) {
    let mut ledger = self.lock();
    for scope in scopes {
      ledger.publish(scope);
    }
  }

  /// Something was written that this core can't tell apart (another process's commit): every
  /// screen reads again.
  pub(crate) fn publish_everything(&self) {
    self.lock().publish(ViewScope::Shared);
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, Ledger> {
    // Invariant-free numbers: at worst a screen reads once more.
    self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

impl Ledger {
  fn publish(&mut self, scope: ViewScope) {
    match scope {
      ViewScope::Conversation(conversation) => {
        self.conversations.insert(conversation, next_number());
      },
      ViewScope::Shared => self.shared = next_number(),
      ViewScope::Presence => self.presence = next_number(),
      ViewScope::Unseen => {},
    }
  }
}

fn next_number() -> u64 {
  LAST_NUMBER.fetch_add(1, Ordering::Relaxed) + 1
}

/// What a write of `key` in `table` moves.
pub(crate) fn view_scope(table: Table, key: &str) -> ViewScope {
  match table {
    // Keyed `conversation` or `conversation/…`.
    Table::Conversations
    | Table::Members
    | Table::ContentKeys
    | Table::AppliedChanges
    | Table::Threads
    | Table::ReadReceipts
    | Table::MessageAcks
    | Table::Outbox
    | Table::PendingUploads
    | Table::PendingPreviews
    | Table::RemovedSenders
    | Table::BallotBoxes
    | Table::ReadStates
    | Table::Undecrypted => leading_conversation(key),
    Table::SyncState if UNSEEN_SYNC_RECORDS.contains(&key) => ViewScope::Unseen,
    // The server's unread counts of every conversation, amended with each message: only the
    // sidebar's counts read them (the live snapshot), never a conversation's own screen. A busy
    // channel rewrites it with every message.
    Table::Unread if key == crate::read_state::UNREAD_KEY => ViewScope::Unseen,
    Table::SyncState | Table::Account => CONVERSATION_RECORD_PREFIXES
      .iter()
      .find_map(|prefix| key.strip_prefix(prefix))
      .map_or(ViewScope::Shared, leading_conversation),
    // Derived for the search, the sidebar or the encryption only; no conversation's screen reads them.
    Table::MlsStorage
    | Table::SearchIndex
    | Table::SearchQueue
    | Table::SearchSegments
    | Table::SegmentAnnouncements
    | Table::EntryTallies => ViewScope::Unseen,
    // Presence states, last seen, the presence log and custom statuses: shown next to names only.
    Table::Presence | Table::AnnouncedPresence => ViewScope::Presence,
    // The calendar screens re-read on a shared move; no conversation's screen reads them.
    Table::Calendars | Table::CalendarObjects | Table::CalendarOutbox => ViewScope::Shared,
    Table::Spaces
    | Table::Users
    | Table::PinnedIdentities
    | Table::Workspace
    | Table::PendingChanges
    | Table::SavedSearches
    | Table::Unread
    | Table::FileTransfers
    | Table::ShareLinks
    | Table::Categories
    | Table::ChannelBrowser
    | Table::SpaceRosters
    | Table::SpaceInvites
    | Table::DeviceLists
    | Table::DeviceKeys
    | Table::PendingActions
    | Table::Downloads => ViewScope::Shared,
  }
}

/// The conversation a key starts with (`conversation` or `conversation/…`); shared when it starts
/// with none.
fn leading_conversation(key: &str) -> ViewScope {
  let head = key.split_once('/').map_or(key, |(head, _)| head);
  head.parse().map_or(ViewScope::Shared, ViewScope::Conversation)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::store::tests::id;

  #[test]
  fn a_conversations_records_move_only_its_number() {
    let revisions = ViewRevisions::default();
    let (busy, open) = (id::<ConversationId>(7), id::<ConversationId>(8));
    let before = revisions.of(open);
    for (table, key) in [
      (Table::Conversations, format!("{busy}")),
      (Table::Outbox, format!("{busy}/0011")),
      (Table::Undecrypted, format!("{busy}/5")),
      (Table::SyncState, format!("catching_up/{busy}")),
      (Table::SyncState, format!("my_reactions/{busy}/1/2/3")),
      (Table::SyncState, format!("older_history/{busy}")),
      (Table::Account, format!("draft_reply/{busy}")),
    ] {
      revisions.publish([view_scope(table, &key)]);
    }
    assert_eq!(revisions.of(open), before);
    assert_ne!(revisions.of(busy), before);
  }

  #[test]
  fn records_it_cannot_place_move_every_screen() {
    let revisions = ViewRevisions::default();
    let open = id::<ConversationId>(8);
    for (table, key) in [
      (Table::Users, "5"),
      (Table::SyncState, "something_new"),
      (Table::SyncState, "catching_up/not-an-id"),
      (Table::Account, "account"),
      (Table::Outbox, "garbage"),
    ] {
      let before = revisions.of(open);
      revisions.publish([view_scope(table, key)]);
      assert_ne!(revisions.of(open), before, "{table:?} {key}");
    }
  }

  #[test]
  fn records_no_screen_reads_move_nothing() {
    let revisions = ViewRevisions::default();
    let open = id::<ConversationId>(8);
    let before = revisions.of(open);
    for (table, key) in [
      (Table::MlsStorage, "anything"),
      (Table::SearchQueue, "8/0011"),
      (Table::EntryTallies, "8"),
      (Table::SyncState, crate::records::SYNC_KEY),
      (Table::Unread, crate::read_state::UNREAD_KEY),
    ] {
      revisions.publish([view_scope(table, key)]);
    }
    assert_eq!(revisions.of(open), before);
  }

  #[test]
  fn a_reader_learns_what_moved_since_its_last_look() {
    let revisions = ViewRevisions::default();
    let (busy, open) = (id::<ConversationId>(7), id::<ConversationId>(8));
    let first = revisions.moved_since(0);
    assert!(first.is_shared, "a new ledger moved every screen");
    revisions.publish([ViewScope::Conversation(busy)]);
    let second = revisions.moved_since(first.at);
    assert_eq!(
      (second.is_shared, second.conversations.as_slice()),
      (false, [busy].as_slice())
    );
    // Nothing moved: `at` may still have grown, as other ledgers of the process hand out numbers.
    let unchanged = revisions.moved_since(second.at);
    assert!(unchanged.at >= second.at);
    assert_eq!(
      unchanged,
      ViewMovesSince {
        at: unchanged.at,
        ..ViewMovesSince::default()
      }
    );
    revisions.publish([ViewScope::Conversation(open), ViewScope::Shared]);
    let third = revisions.moved_since(second.at);
    assert!(third.is_shared && third.conversations == [open]);
  }

  /// An active workspace's presence updates move only the presence number (issue #2533).
  #[test]
  fn presence_moves_only_its_own_number() {
    let revisions = ViewRevisions::default();
    let open = id::<ConversationId>(8);
    let before = revisions.of(open);
    let seen = revisions.moved_since(0).at;
    for (table, key) in [(Table::Presence, "5"), (Table::AnnouncedPresence, "5")] {
      revisions.publish([view_scope(table, key)]);
    }
    let after = revisions.of(open);
    assert_eq!(
      (after.conversation, after.shared),
      (before.conversation, before.shared)
    );
    assert_ne!(after.presence, before.presence);
    let moved = revisions.moved_since(seen);
    assert!(moved.is_presence && !moved.is_shared && moved.conversations.is_empty());
  }

  #[test]
  fn a_new_ledger_never_repeats_an_old_ones_numbers() {
    let open = id::<ConversationId>(8);
    let old = ViewRevisions::default();
    let kept = old.of(open);
    assert_ne!(ViewRevisions::default().of(open), kept);
  }

  #[test]
  fn a_number_never_comes_back() {
    let revisions = ViewRevisions::default();
    let open = id::<ConversationId>(8);
    revisions.publish([ViewScope::Conversation(open)]);
    let first = revisions.of(open);
    revisions.publish([ViewScope::Shared, ViewScope::Conversation(open)]);
    let second = revisions.of(open);
    assert!(second.conversation > first.conversation && second.shared > first.shared);
    revisions.publish_everything();
    assert_ne!(revisions.of(open), second);
  }
}
