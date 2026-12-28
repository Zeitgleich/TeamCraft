//! The feed: the rows a list holds, paging through them and their layout.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::CoreChatBackend;
use super::views::{Relations, ui_message_id};
use crate::error::CoreError;
use crate::imported::ImportAdditions;
use crate::store::{LocalStore, MessageFilter, MessageOrder, MessageSlot, StoredMessage};
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::model::{
  ConversationId, FeedPosition, HistoryGap, Message, PENDING_ID_BIT, ThreadId, TimestampMs, UserId,
};
use teamcraft_proto::{ClientMessageId, Id, MessageId};

/// Rows read at a time when a list's anchor is looked for by its time ([`FeedAnchor`]).
const ANCHOR_WALK_ROWS: usize = 64;

/// The oldest row a paging list holds, for [`CoreChatBackend::feed_tail`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedAnchor {
  pub id: MessageId,
  /// Finds the place again when the row itself went away (deleted, hidden).
  pub sent_at: TimestampMs,
}

/// The newest rows of a feed down to an anchor, oldest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FeedTail {
  pub messages: Vec<Message>,
  /// Rows older than the first one exist: the list can page further back.
  pub has_older: bool,
  /// Rows newer than the last one exist: a windowed list (issue #2618) can page forward, and
  /// messages arriving meanwhile don't show until it reaches the newest rows.
  pub has_newer: bool,
  /// Where the first row is in the whole feed: how many rows come before it.
  pub start: usize,
  /// How many rows the whole feed has.
  pub total: usize,
}

/// Which rows of a feed a windowed list asks for ([`CoreChatBackend::feed_window`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedSpan {
  /// The oldest row the list holds; without it the window starts `older` rows before its end.
  pub maybe_oldest: Option<FeedAnchor>,
  /// Rows to add before the oldest one: a page back.
  pub older: usize,
  /// The newest row the list holds while it doesn't reach the newest rows of the feed; without it
  /// the window runs through the newest row, and new messages show as they arrive.
  pub maybe_newest: Option<FeedAnchor>,
  /// Rows to add after the newest one: a page forward.
  pub newer: usize,
  /// The most rows the window holds. Paging forward alone drops the oldest rows; anything else
  /// (paging back, a reread of a grown tail) drops the newest, away from where the reader went.
  pub max_rows: usize,
}

/// Picks the rows of a feed of the given length, with a way to find an anchor's place in it.
type FeedRange<'a> = dyn Fn(usize, &dyn Fn(FeedAnchor) -> Option<usize>) -> std::ops::Range<usize> + 'a;

impl FeedSpan {
  /// `rows`, cut to [`Self::max_rows`] at the end the reader went away from.
  fn bounded(&self, rows: std::ops::Range<usize>) -> std::ops::Range<usize> {
    if rows.len() <= self.max_rows {
      return rows;
    }
    let max_rows = self.max_rows.max(1);
    if self.newer > 0 && self.older == 0 {
      rows.end - max_rows..rows.end
    } else {
      rows.start..rows.start + max_rows
    }
  }
}

impl FeedTail {
  /// The holes among these rows, from those of the whole feed ([`ChatBackend::history_gaps`]),
  /// each with its place counted from the first row (`index` 0: right above it). A paging list
  /// shows them where they are (issues #1156, #1423); one above the first row is read again with
  /// the page before it.
  pub fn gaps_among(&self, gaps: Vec<HistoryGap>) -> Vec<HistoryGap> {
    let end = self.start.saturating_add(self.messages.len());
    gaps
      .into_iter()
      .filter(|gap| (self.start..=end).contains(&gap.index))
      .map(|gap| HistoryGap {
        index: gap.index - self.start,
        ..gap
      })
      .collect()
  }
}

impl FeedAnchor {
  /// Where the anchor row is in `feed`, or the first row sent at or after it.
  fn position_in(self, feed: &[&StoredMessage]) -> Option<usize> {
    feed
      .iter()
      .position(|message| ui_message_id(message) == self.id)
      .or_else(|| feed.iter().position(|message| message.sent_at_ms >= self.sent_at))
  }
}

/// A conversation's feed as the lists page it (issue #155): which messages are rows, and where
/// each one's reactions and replies are. Derived once per change of the conversation's messages:
/// a list asks for its rows a few at a time (a row for its neighbour, a window per scroll), and
/// each ask walked the whole conversation.
pub(super) struct FeedView {
  /// The store's revision of the messages it was derived from; `None` (a store without revisions)
  /// is never kept.
  maybe_revision: Option<u64>,
  maybe_importer: Option<UserId>,
  /// How many messages the conversation had, a check that positions still point where they did.
  messages: usize,
  /// Positions of the rows among the conversation's messages, in display order.
  pub(super) rows: Vec<usize>,
  /// Positions of the reactions to each message (and of the votes and closes of a poll), in
  /// conversation order (the latest counts).
  reactions: HashMap<ClientMessageId, Vec<usize>>,
  /// Shown replies per thread.
  replies: HashMap<ThreadId, usize>,
}

/// What paging a store's feed index ([`LocalStore::indexes_feed`]) takes besides the index (issue
/// #155): which of its rows the lists leave out, the import account's additions
/// ([`ImportAdditions`]). A store told the policy's import account leaves them out itself, kept on
/// write ([`LocalStore::feed_hides_imports`], SQLCipher): then the layout is the index's length
/// and nothing else. A store that doesn't (the sealed store until it goes, docs/unread-model.md
/// §9), or a conversation it hasn't decided yet, is laid out from the conversation's events. A
/// list asks a position among the rows it shows; the index counts all of its own.
pub(super) struct FeedLayout {
  /// As [`FeedView::maybe_revision`].
  maybe_revision: Option<u64>,
  maybe_importer: Option<UserId>,
  /// Rows of the store's feed index.
  index_len: usize,
  /// The store keeps the import's additions out of its index ([`LocalStore::feed_hides_imports`]):
  /// the index is the feed, and nothing below is derived.
  is_kept_by_store: bool,
  /// The rows left out, by the message: shared with the entry counts ([`HiddenEvents`]).
  hidden: Rc<HashSet<ClientMessageId>>,
  /// Where they are among the index's rows, ascending.
  hidden_positions: Vec<usize>,
}

impl FeedLayout {
  /// The rows of the feed as the lists page them.
  pub(super) fn len(&self) -> usize {
    self.index_len.saturating_sub(self.hidden_positions.len())
  }

  fn is_for(&self, maybe_revision: Option<u64>, maybe_importer: Option<UserId>) -> bool {
    maybe_revision.is_some() && self.maybe_revision == maybe_revision && self.maybe_importer == maybe_importer
  }

  /// Conversations whose layouts are kept. Not a handful like [`FeedView::MAX_KEPT`]: the chat
  /// list's previews read the newest rows of every conversation in it, and with an import account
  /// deriving a layout reads every event of the conversation (its joins and additions). Kept for
  /// only a few, each preview pass read the events of the whole workspace again (issue #2477:
  /// `chat_previews` 0.5–3.5 s, once 81 s, on a phone). A layout is a few counts and the rows it
  /// leaves out, so many fit.
  const MAX_KEPT: usize = 512;

  /// Rows left out ([`Self::hidden`]) the kept layouts may hold between them, so a workspace of
  /// big imported channels doesn't keep megabytes of them.
  const MAX_KEPT_HIDDEN: usize = 200_000;

  /// Drops the layouts used longest ago, `layouts` oldest first, until both bounds hold. The
  /// newest stays whatever it holds.
  fn evict(layouts: &mut Vec<(ConversationId, Rc<FeedLayout>)>) {
    let mut hidden: usize = layouts
      .iter()
      .map(|(_, layout)| layout.hidden_positions.len())
      .sum();
    let mut excess = layouts.len().saturating_sub(Self::MAX_KEPT);
    let mut drop = 0;
    while drop + 1 < layouts.len() && (excess > 0 || hidden > Self::MAX_KEPT_HIDDEN) {
      hidden -= layouts[drop].1.hidden_positions.len();
      excess = excess.saturating_sub(1);
      drop += 1;
    }
    layouts.drain(..drop);
  }

  /// Where the feed's row at `position` is in the store's index.
  fn index_position(&self, position: usize) -> usize {
    let mut at = position;
    for hidden in &self.hidden_positions {
      if *hidden > at {
        break;
      }
      at += 1;
    }
    at
  }

  /// Where the index's row at `index_position` is in the feed.
  fn row_position(&self, index_position: usize) -> usize {
    index_position
      - self
        .hidden_positions
        .partition_point(|hidden| *hidden < index_position)
  }
}

impl FeedView {
  /// Conversations whose views are kept (the open one, a thread or call beside it, a few recent).
  const MAX_KEPT: usize = 4;

  pub(super) fn of(
    all: &[StoredMessage],
    maybe_revision: Option<u64>,
    maybe_importer: Option<UserId>,
  ) -> Self {
    #[cfg(test)]
    tests::FEED_VIEWS_DERIVED.with(|derived| derived.set(derived.get() + 1));
    let mut additions = ImportAdditions::new(maybe_importer);
    let mut rows = Vec::new();
    let mut reactions: HashMap<ClientMessageId, Vec<usize>> = HashMap::new();
    let mut replies: HashMap<ThreadId, usize> = HashMap::new();
    for (at, message) in all.iter().enumerate() {
      if additions.shows(message) {
        rows.push(at);
      }
      if let Some(target) = message.relation_target() {
        reactions.entry(target).or_default().push(at);
      }
      if message.counts_as_reply()
        && let Some(thread) = message.maybe_thread_id
      {
        *replies.entry(thread).or_default() += 1;
      }
    }
    Self {
      maybe_revision,
      maybe_importer,
      messages: all.len(),
      rows,
      reactions,
      replies,
    }
  }

  fn is_for(
    &self,
    maybe_revision: Option<u64>,
    maybe_importer: Option<UserId>,
    all: &[StoredMessage],
  ) -> bool {
    maybe_revision.is_some()
      && self.maybe_revision == maybe_revision
      && self.maybe_importer == maybe_importer
      && self.messages == all.len()
  }

  /// The reactions and replies of the messages at `rows`, for showing them.
  pub(super) fn relations<'a>(
    &self,
    all: &'a [StoredMessage],
    rows: &[usize],
    maybe_importer: Option<UserId>,
  ) -> Relations<'a> {
    let mut reactions = HashMap::new();
    let mut replies = HashMap::new();
    for &at in rows {
      let message = &all[at];
      if let Some(positions) = self.reactions.get(&message.client_message_id) {
        reactions.insert(
          message.client_message_id,
          positions.iter().map(|&position| &all[position]).collect(),
        );
      }
      if let Some(server_id) = message.maybe_server_id {
        let thread = ThreadId::from_snowflake(server_id.snowflake());
        if let Some(count) = self.replies.get(&thread) {
          replies.insert(thread, *count);
        }
      }
    }
    Relations {
      reactions,
      replies,
      maybe_importer,
    }
  }
}

impl<S: LocalStore> CoreChatBackend<S> {
  /// The newest rows of a conversation's feed down to `maybe_oldest` (the oldest row a list
  /// holds), and `older` rows before it: what a list that pages back shows, reread on every change
  /// without losing the rows it already paged to or jumping when new ones arrive (issue #1058).
  /// Without an anchor, or when the anchor row went away and none sent at or after
  /// `oldest_sent_at` remains, it is the newest `older` rows.
  pub fn feed_tail(
    &self,
    conversation: ConversationId,
    maybe_oldest: Option<FeedAnchor>,
    older: usize,
  ) -> FeedTail {
    self.feed_window(
      conversation,
      FeedSpan {
        maybe_oldest,
        older,
        maybe_newest: None,
        newer: 0,
        max_rows: usize::MAX,
      },
    )
  }

  /// The rows of a windowed list (issue #2618): from its oldest row and `older` rows before it to
  /// its newest row and `newer` rows after it, or through the newest row of the feed without a
  /// newest anchor ([`Self::feed_tail`]). Reread on every change, it keeps the rows the list holds;
  /// at most [`FeedSpan::max_rows`] of them, so paging in one direction drops rows at the other
  /// end and memory stays bounded however far the reader scrolls.
  pub fn feed_window(&self, conversation: ConversationId, span: FeedSpan) -> FeedTail {
    self.feed_rows_where(conversation, &|len, locate| {
      let end = span
        .maybe_newest
        .and_then(locate)
        .map_or(len, |at| at.saturating_add(1).saturating_add(span.newer).min(len));
      let oldest_at = span.maybe_oldest.and_then(locate).unwrap_or(end).min(end);
      span.bounded(oldest_at.saturating_sub(span.older)..end)
    })
  }

  /// The feed opened at `message` (a search hit, a link, a notification, the activity list):
  /// `older` rows before it and `newer` rows after it, found by the feed index however far back it
  /// is, so a jump reads two pages whatever the distance (issue #2618). `None` when the message is
  /// no feed row (a thread reply, deleted, not on this device).
  pub fn feed_window_at(
    &self,
    conversation: ConversationId,
    message: MessageId,
    older: usize,
    newer: usize,
  ) -> Option<FeedTail> {
    let FeedPosition::At(index) = self.feed_position(conversation, message) else {
      return None;
    };
    Some(self.feed_rows_where(conversation, &|len, _| {
      let end = index.saturating_add(1).saturating_add(newer).min(len);
      index.saturating_sub(older).min(end)..end
    }))
  }

  /// The feed rows `rows` picks, given the feed's length and a way to find an anchor's place in
  /// it: from the store's feed index where it has one, else from the kept feed view.
  fn feed_rows_where(&self, conversation: ConversationId, rows: &FeedRange<'_>) -> FeedTail {
    if self.store.indexes_feed() {
      let layout = self.feed_layout(conversation);
      let len = layout.len();
      let range = rows(len, &|anchor| self.anchor_position(conversation, &layout, anchor));
      return FeedTail {
        messages: self.indexed_rows(conversation, &layout, range.start, range.end),
        has_older: range.start > 0,
        has_newer: range.end < len,
        start: range.start,
        total: len,
      };
    }
    let mut tail = FeedTail::default();
    let maybe_importer = self.importer();
    self.with_feed(conversation, &mut |all, view| {
      let feed: Vec<&StoredMessage> = view.rows.iter().map(|&at| &all[at]).collect();
      let len = feed.len();
      let range = rows(len, &|anchor| anchor.position_in(&feed));
      let picked = &view.rows[range.clone()];
      let relations = view.relations(all, picked, maybe_importer);
      tail = FeedTail {
        messages: picked
          .iter()
          .map(|&at| self.to_message_among(&all[at], &relations))
          .collect(),
        has_older: range.start > 0,
        has_newer: range.end < len,
        start: range.start,
        total: len,
      };
    });
    tail
  }

  /// [`Self::message_page`] from the store's feed index.
  pub(super) fn indexed_page(
    &self,
    conversation: ConversationId,
    start: usize,
    len: usize,
  ) -> (usize, Vec<Message>) {
    let layout = self.feed_layout(conversation);
    let end = start.saturating_add(len).min(layout.len());
    let messages = self.indexed_rows(conversation, &layout, start.min(end), end);
    (layout.len(), messages)
  }

  /// The rows `start..end` of the feed as the lists show them, with their reactions and replies.
  fn indexed_rows(
    &self,
    conversation: ConversationId,
    layout: &FeedLayout,
    start: usize,
    end: usize,
  ) -> Vec<Message> {
    let rows = self.layout_rows(conversation, layout, start, end);
    self.with_indexed_relations(conversation, &rows, layout.maybe_importer)
  }

  /// `rows` of a conversation as the lists show them, their reactions and replies read from the
  /// store's indexes.
  pub(super) fn with_indexed_relations(
    &self,
    conversation: ConversationId,
    rows: &[StoredMessage],
    maybe_importer: Option<UserId>,
  ) -> Vec<Message> {
    let targets: Vec<ClientMessageId> = rows.iter().map(|row| row.client_message_id).collect();
    let threads: Vec<ThreadId> = rows
      .iter()
      .filter_map(|row| row.maybe_server_id)
      .map(|server_id| ThreadId::from_snowflake(server_id.snowflake()))
      .collect();
    let reactions = self.read(
      self
        .store
        .reactions_to(conversation, &targets)
        .map_err(CoreError::from),
    );
    let counts = self.read(
      self
        .store
        .reply_counts(conversation, &threads)
        .map_err(CoreError::from),
    );
    let relations = Relations::indexed(&reactions, &threads, &counts, maybe_importer);
    rows
      .iter()
      .map(|row| self.to_message_among(row, &relations))
      .collect()
  }

  /// The pinned messages of a conversation, in display order. A store that indexes the feed keeps
  /// an index of them too and reads only those, with their reactions and replies through its
  /// indexes (issue #1757: the panel read the whole conversation, 3 to 9 s on Android).
  pub(crate) fn pinned_messages_of(&self, conversation: ConversationId) -> Vec<Message> {
    if !self.store.indexes_feed() {
      let all = self.all_messages(conversation);
      let relations = Relations::of(&all, self.importer());
      return all
        .iter()
        .filter(|stored| stored.is_shown_pin())
        .map(|stored| self.to_message_among(stored, &relations))
        .collect();
    }
    let rows = self.read(self.store.pinned_messages(conversation).map_err(CoreError::from));
    self.with_indexed_relations(conversation, &rows, self.importer())
  }

  /// One message as the lists show it, read by its key; its reactions and replies through the
  /// store's indexes where it has them, not by reading the conversation.
  pub(crate) fn message_by_client_id(
    &self,
    conversation: ConversationId,
    client_message_id: ClientMessageId,
  ) -> Option<Message> {
    let stored = self.read(
      self
        .store
        .message(conversation, client_message_id)
        .map_err(CoreError::from),
    )?;
    if !self.store.indexes_feed() {
      return Some(self.to_message(&stored, &self.all_messages(conversation)));
    }
    self
      .with_indexed_relations(conversation, std::slice::from_ref(&stored), self.importer())
      .pop()
  }

  /// The stored messages of the rows `start..end` of the feed.
  fn layout_rows(
    &self,
    conversation: ConversationId,
    layout: &FeedLayout,
    start: usize,
    end: usize,
  ) -> Vec<StoredMessage> {
    let Some(last) = end.checked_sub(1).filter(|last| *last >= start) else {
      return Vec::new();
    };
    let first = layout.index_position(start);
    let len = layout.index_position(last) + 1 - first;
    let mut rows = self.read(
      self
        .store
        .feed_rows(conversation, first, len)
        .map_err(CoreError::from),
    );
    rows.retain(|row| !layout.hidden.contains(&row.client_message_id));
    rows
  }

  /// Where the anchor row is in the feed, or the row its time puts it at
  /// ([`FeedAnchor::position_in`]).
  fn anchor_position(
    &self,
    conversation: ConversationId,
    layout: &FeedLayout,
    anchor: FeedAnchor,
  ) -> Option<usize> {
    self
      .row_position(conversation, layout, anchor.id)
      .or_else(|| self.position_by_time(conversation, layout, anchor.sent_at))
  }

  /// Where the feed row of `message` is: its rank in the store's feed index, read for that one
  /// row. `None` when the message is no row (a thread reply, hidden, deleted, not held).
  pub(super) fn row_position(
    &self,
    conversation: ConversationId,
    layout: &FeedLayout,
    message: MessageId,
  ) -> Option<usize> {
    let slot = if message.snowflake().get() & PENDING_ID_BIT != 0 {
      MessageSlot::Pending
    } else {
      MessageSlot::At(message)
    };
    let candidates = self.read(
      self
        .store
        .messages_at(conversation, slot)
        .map_err(CoreError::from),
    );
    // Rows the store keeps out of its index: only events can be, read only when one is here.
    let kept_out: HashSet<ClientMessageId> =
      if layout.is_kept_by_store && candidates.iter().any(StoredMessage::is_event) {
        self
          .read(
            self
              .store
              .import_hidden_rows(conversation)
              .map_err(CoreError::from),
          )
          .into_iter()
          .collect()
      } else {
        HashSet::new()
      };
    // The first in display order, as a whole read finds it: a line can sit at a message's place.
    let row = candidates
      .iter()
      .filter(|candidate| {
        candidate.is_feed_row()
          && ui_message_id(candidate) == message
          && !layout.hidden.contains(&candidate.client_message_id)
          && !kept_out.contains(&candidate.client_message_id)
      })
      .min_by_key(|candidate| candidate.order())?;
    let ranks = self.read(
      self
        .store
        .feed_ranks(conversation, &[row.order()])
        .map_err(CoreError::from),
    );
    ranks.first().map(|rank| layout.row_position(*rank))
  }

  /// The anchor row went away (deleted, hidden): the oldest row of the run of rows from the newest
  /// back that were sent at or after `sent_at`. Reads as far back as the list held rows, in steps;
  /// a whole read would find the same row unless clocks put an older row after a newer one.
  fn position_by_time(
    &self,
    conversation: ConversationId,
    layout: &FeedLayout,
    sent_at: TimestampMs,
  ) -> Option<usize> {
    let mut maybe_found = None;
    let mut end = layout.len();
    while end > 0 {
      let start = end.saturating_sub(ANCHOR_WALK_ROWS);
      let rows = self.layout_rows(conversation, layout, start, end);
      for (offset, row) in rows.iter().enumerate().rev() {
        if row.sent_at_ms < sent_at {
          return maybe_found;
        }
        maybe_found = Some(start + offset);
      }
      if rows.is_empty() {
        break;
      }
      end = start;
    }
    maybe_found
  }

  /// A conversation's [`FeedLayout`], derived again only when its messages changed since it was
  /// kept (a store without revisions derives it every time).
  pub(super) fn feed_layout(&self, conversation: ConversationId) -> Rc<FeedLayout> {
    let maybe_revision = self.store.message_revision(conversation);
    let maybe_importer = self.importer();
    let mut layouts = self.layouts.borrow_mut();
    let maybe_kept = layouts
      .iter()
      .position(|(held, _)| *held == conversation)
      .map(|at| layouts.remove(at).1);
    let layout = match maybe_kept {
      Some(layout) if layout.is_for(maybe_revision, maybe_importer) => layout,
      _ => Rc::new(self.derive_layout(conversation, maybe_revision, maybe_importer)),
    };
    if layout.maybe_revision.is_some() {
      layouts.push((conversation, Rc::clone(&layout)));
      FeedLayout::evict(&mut layouts);
    }
    layout
  }

  /// Reads what [`FeedLayout`] holds. A store that keeps the import's additions out of its feed
  /// index ([`LocalStore::feed_hides_imports`]) is the feed as shown: its length is all there is to
  /// read. Otherwise, only with an import account, the events are read, the only messages its
  /// additions can be.
  fn derive_layout(
    &self,
    conversation: ConversationId,
    maybe_revision: Option<u64>,
    maybe_importer: Option<UserId>,
  ) -> FeedLayout {
    #[cfg(test)]
    tests::FEED_LAYOUTS_DERIVED.with(|derived| derived.set(derived.get() + 1));
    let index_len = self.read(self.store.feed_len(conversation).map_err(CoreError::from));
    let is_kept_by_store = self
      .store
      .feed_hides_imports(conversation, maybe_importer)
      .unwrap_or_else(|error| {
        // Laid out as before: right, only slower.
        tracing::debug!(%error, "could not tell whether the store hides the import's additions");
        false
      });
    let mut hidden = Rc::default();
    let mut hidden_positions = Vec::new();
    if maybe_importer.is_some() && !is_kept_by_store {
      let events = self.read(self.store.event_messages(conversation).map_err(CoreError::from));
      let mut additions = ImportAdditions::new(maybe_importer);
      let left_out: Vec<&StoredMessage> = events
        .iter()
        .filter(|message| message.is_feed_row() && !additions.shows(message))
        .collect();
      let orders: Vec<_> = left_out.iter().map(|message| message.order()).collect();
      hidden_positions = self.read(
        self
          .store
          .feed_ranks(conversation, &orders)
          .map_err(CoreError::from),
      );
      hidden_positions.sort_unstable();
      hidden = Rc::new(left_out.iter().map(|message| message.client_message_id).collect());
    }
    FeedLayout {
      maybe_revision,
      maybe_importer,
      index_len,
      is_kept_by_store,
      hidden,
      hidden_positions,
    }
  }

  /// The rows of a conversation's feed index the lists leave out, for the entry counts' pass over
  /// all its messages ([`HiddenEvents`]): from the store's flag where it keeps them out of its
  /// index (an index read, no record), else the layout's.
  pub(super) fn hidden_rows(&self, conversation: ConversationId) -> Rc<HashSet<ClientMessageId>> {
    let layout = self.feed_layout(conversation);
    if !layout.is_kept_by_store {
      return Rc::clone(&layout.hidden);
    }
    let rows = self.read(
      self
        .store
        .import_hidden_rows(conversation)
        .map_err(CoreError::from),
    );
    Rc::new(rows.into_iter().collect())
  }

  /// How many rows of the feed sort at or before the server message `after`: where a hole after
  /// it shows ([`ChatBackend::history_gaps`]).
  pub(super) fn rows_through(&self, conversation: ConversationId, after: MessageId) -> usize {
    let value = teamcraft_proto::Id::snowflake(after).get();
    if self.store.indexes_feed() {
      let layout = self.feed_layout(conversation);
      let past = MessageOrder {
        group: 0,
        value,
        client_message_id: [u8::MAX; 16],
      };
      let ranks = self.read(
        self
          .store
          .feed_ranks(conversation, &[past])
          .map_err(CoreError::from),
      );
      return ranks.first().map_or(0, |rank| layout.row_position(*rank));
    }
    let mut rows = 0;
    self.with_feed(conversation, &mut |all, view| {
      rows = view.rows.partition_point(|at| all[*at].sort_key() <= (0, value));
    });
    rows
  }

  /// Hands `read` a conversation's messages and its [`FeedView`], derived again only when the
  /// messages changed since it was kept (a store without revisions derives it every time).
  pub(super) fn with_feed(
    &self,
    conversation: ConversationId,
    read: &mut dyn FnMut(&[StoredMessage], &FeedView),
  ) {
    let maybe_revision = self.store.message_revision(conversation);
    let maybe_importer = self.importer();
    let mut maybe_kept = {
      let mut feeds = self.feeds.borrow_mut();
      feeds
        .iter()
        .position(|(held, _)| *held == conversation)
        .map(|at| feeds.remove(at).1)
    };
    self.with_all_messages(conversation, &mut |all| {
      let view = match maybe_kept.take() {
        Some(view) if view.is_for(maybe_revision, maybe_importer, all) => view,
        _ => FeedView::of(all, maybe_revision, maybe_importer),
      };
      read(all, &view);
      maybe_kept = Some(view);
    });
    if let Some(view) = maybe_kept.filter(|view| view.maybe_revision.is_some()) {
      let mut feeds = self.feeds.borrow_mut();
      if feeds.len() >= FeedView::MAX_KEPT {
        feeds.remove(0);
      }
      feeds.push((conversation, view));
    }
  }

  /// A conversation's messages lent to `read` without a copy where the store holds them.
  pub(crate) fn with_all_messages(
    &self,
    conversation: ConversationId,
    read: &mut dyn FnMut(&[StoredMessage]),
  ) {
    self.read(
      self
        .store
        .with_all_messages(conversation, read)
        .map_err(CoreError::from),
    );
  }

  pub(crate) fn all_messages(&self, conversation: ConversationId) -> Vec<StoredMessage> {
    self.read(
      self
        .store
        .messages(conversation, MessageFilter::All)
        .map_err(CoreError::from),
    )
  }
}

#[cfg(test)]
mod tests {

  use super::*;
  use crate::clock::ManualClock;
  use crate::store::MemoryStore;
  use crate::store::MessageContent;
  use crate::store::Unreadable;
  use crate::ui_backend::tests::{id, plain};
  use teamcraft_client_api::model::OlderHistory;
  use teamcraft_client_api::model::Placeholder;

  thread_local! {
    /// How often a [`FeedView`] was derived on this thread.
    pub(super) static FEED_VIEWS_DERIVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How often a [`FeedLayout`] was derived on this thread.
    pub(super) static FEED_LAYOUTS_DERIVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
  }

  /// Issue #155: a list asking for its rows one at a time walks the conversation once per change.
  #[test]
  fn rows_asked_one_by_one_derive_the_feed_once_per_change() {
    let store =
      crate::store::TrackedStore::with_message_cache(std::sync::Arc::new(MemoryStore::new()), 1_000);
    let conversation = id::<ConversationId>(10);
    let backend = CoreChatBackend::new(store.clone(), id(1), Box::new(ManualClock::new(1_000)));
    let text = |client: u8, server_id: i64| plain(conversation, client, server_id, "hello");
    store.upsert_message(&text(1, 101)).unwrap();
    let mut reaction = plain(conversation, 2, 102, "");
    reaction.content = MessageContent::Reaction {
      target: ClientMessageId::from_bytes([1; 16]),
      emoji: "+1".into(),
      is_added: true,
      maybe_custom: None,
    };
    store.upsert_message(&reaction).unwrap();
    store.upsert_message(&text(3, 103)).unwrap();

    let before = FEED_VIEWS_DERIVED.with(std::cell::Cell::get);
    assert_eq!(backend.message_count(conversation), 2);
    let first = backend.messages(conversation, 0, 1);
    let second = backend.messages(conversation, 1, 1);
    assert_eq!(
      first[0].reactions.len(),
      1,
      "a row's reaction is found without the rest"
    );
    assert!(second[0].reactions.is_empty());
    assert_eq!(FEED_VIEWS_DERIVED.with(std::cell::Cell::get) - before, 1);

    store.upsert_message(&text(4, 104)).unwrap();
    assert_eq!(backend.message_count(conversation), 3);
    assert_eq!(FEED_VIEWS_DERIVED.with(std::cell::Cell::get) - before, 2);
  }

  mod feed_tail {
    use super::*;

    #[test]
    fn without_an_anchor_it_is_the_newest_rows() {
      let (backend, conversation) = feed_of(5);
      let tail = backend.feed_tail(conversation, None, 2);
      assert_eq!(server_ids(&tail), [104, 105]);
      assert!(tail.has_older);
    }

    #[test]
    fn it_keeps_the_rows_paged_to_and_adds_older_ones() {
      let (backend, conversation) = feed_of(5);
      let tail = backend.feed_tail(conversation, Some(anchor(103, 3_000)), 1);
      assert_eq!(server_ids(&tail), [102, 103, 104, 105]);
      assert!(tail.has_older);
      let all = backend.feed_tail(conversation, Some(anchor(102, 2_000)), 10);
      assert_eq!(server_ids(&all), [101, 102, 103, 104, 105]);
      assert!(!all.has_older);
    }

    #[test]
    fn a_gone_anchor_is_found_again_by_its_time() {
      let (backend, conversation) = feed_of(5);
      let tail = backend.feed_tail(conversation, Some(anchor(999, 2_500)), 0);
      assert_eq!(server_ids(&tail), [103, 104, 105]);
    }

    /// Issue #2618: a jump far back reads a page on each side of the message, not the rows from
    /// the newest down to it.
    #[test]
    fn a_window_at_a_message_reads_a_page_on_each_side() {
      let (backend, conversation) = feed_of(10);
      let window = backend.feed_window_at(conversation, id(104), 2, 3).unwrap();
      assert_eq!(server_ids(&window), [102, 103, 104, 105, 106, 107]);
      assert!(window.has_older && window.has_newer);
      assert_eq!((window.start, window.total), (1, 10));

      let at_newest = backend.feed_window_at(conversation, id(110), 2, 3).unwrap();
      assert_eq!(server_ids(&at_newest), [108, 109, 110]);
      assert!(at_newest.has_older && !at_newest.has_newer);
      let at_oldest = backend.feed_window_at(conversation, id(101), 2, 1).unwrap();
      assert_eq!(server_ids(&at_oldest), [101, 102]);
      assert!(!at_oldest.has_older && at_oldest.has_newer);

      assert_eq!(
        backend.feed_window_at(conversation, id(999), 2, 2),
        None,
        "no row of the feed"
      );
    }

    #[test]
    fn a_window_keeps_its_rows_and_pages_both_ways() {
      let (backend, conversation) = feed_of(10);
      let kept = backend.feed_window(conversation, span(Some(103), 0, Some(106), 0, 100));
      assert_eq!(server_ids(&kept), [103, 104, 105, 106]);
      assert!(kept.has_older && kept.has_newer);
      let newer = backend.feed_window(conversation, span(Some(103), 0, Some(106), 2, 100));
      assert_eq!(server_ids(&newer), [103, 104, 105, 106, 107, 108]);
      let older = backend.feed_window(conversation, span(Some(103), 1, Some(106), 0, 100));
      assert_eq!(server_ids(&older), [102, 103, 104, 105, 106]);
      let to_end = backend.feed_window(conversation, span(Some(103), 0, Some(108), 5, 100));
      assert_eq!(server_ids(&to_end).last(), Some(&110));
      assert!(!to_end.has_newer, "the window reached the newest row");
    }

    /// Issue #2618: memory stays bounded however far the reader pages, in either direction.
    #[test]
    fn a_window_drops_rows_at_the_end_the_reader_left() {
      let (backend, conversation) = feed_of(10);
      let forward = backend.feed_window(conversation, span(Some(103), 0, Some(106), 3, 4));
      assert_eq!(
        server_ids(&forward),
        [106, 107, 108, 109],
        "paging forward drops the oldest"
      );
      assert!(forward.has_older && forward.has_newer);
      let back = backend.feed_window(conversation, span(Some(104), 3, Some(107), 0, 4));
      assert_eq!(
        server_ids(&back),
        [101, 102, 103, 104],
        "paging back drops the newest"
      );
      assert!(!back.has_older && back.has_newer);
      let grown_tail = backend.feed_window(conversation, span(Some(104), 0, None, 0, 3));
      assert_eq!(server_ids(&grown_tail), [104, 105, 106], "the reader's rows stay");
      assert!(grown_tail.has_newer, "new rows wait for the jump to the newest");
    }

    #[test]
    fn a_gone_newest_anchor_is_found_again_by_its_time() {
      let (backend, conversation) = feed_of(6);
      let window = backend.feed_window(
        conversation,
        FeedSpan {
          maybe_oldest: Some(anchor(102, 2_000)),
          older: 0,
          maybe_newest: Some(anchor(999, 3_500)),
          newer: 0,
          max_rows: 100,
        },
      );
      assert_eq!(server_ids(&window), [102, 103, 104], "through the row sent next");
    }

    /// Issue #1438: the holes of the whole feed, placed among the rows a paging list holds.
    #[test]
    fn holes_are_placed_among_its_rows() {
      let (backend, conversation) = feed_of(5);
      let tail = backend.feed_tail(conversation, None, 3);
      assert_eq!(tail.start, 2);
      let gap = |index: usize| HistoryGap {
        after: id(100),
        index,
        status: OlderHistory::Available,
      };
      let among: Vec<usize> = tail
        .gaps_among(vec![gap(1), gap(2), gap(4), gap(5), gap(6)])
        .into_iter()
        .map(|gap| gap.index)
        .collect();
      assert_eq!(among, [0, 2, 3], "above its first row up to below its last");
    }

    #[test]
    fn hidden_rows_and_thread_replies_are_left_out_and_replies_sent_to_the_channel_kept() {
      let (backend, conversation, store) = feed_with_store(3);
      let reply = |n: i64, is_also_in_channel: bool| StoredMessage {
        maybe_thread_id: Some(ThreadId::from_snowflake(id::<MessageId>(101).snowflake())),
        content: MessageContent::Text {
          body: format!("reply {n}"),
          mentions: Vec::new(),
          meta: crate::store::MessageMeta {
            is_also_in_channel,
            ..Default::default()
          },
        },
        ..stored(conversation, n)
      };
      store.upsert_message(&reply(4, true)).unwrap();
      store.upsert_message(&reply(5, false)).unwrap();
      let reaction = StoredMessage {
        content: MessageContent::Reaction {
          target: stored(conversation, 3).client_message_id,
          emoji: "+1".to_string(),
          is_added: true,
          maybe_custom: None,
        },
        ..stored(conversation, 6)
      };
      store.upsert_message(&reaction).unwrap();

      assert_eq!(backend.message_count(conversation), 4);
      let tail = backend.feed_tail(conversation, None, 2);
      assert_eq!(server_ids(&tail), [103, 104], "the newest two feed rows");
      let count = backend.message_count(conversation);
      let page = backend.messages(conversation, count - 2, 2);
      let paged: Vec<i64> = page.iter().map(|message| message.id.snowflake().get()).collect();
      assert_eq!(paged, [103, 104], "count and page agree");
    }

    fn feed_of(count: i64) -> (CoreChatBackend<std::sync::Arc<MemoryStore>>, ConversationId) {
      let (backend, conversation, _) = feed_with_store(count);
      (backend, conversation)
    }

    /// Issue #888: a placeholder in a thread shows there, but the root's reply count leaves it out
    /// until it is decrypted (it may turn out to be a reaction or an edit).
    #[test]
    fn thread_reply_counts_leave_placeholders_out() {
      let (backend, conversation, store) = feed_with_store(1);
      let thread = ThreadId::from_snowflake(id::<MessageId>(101).snowflake());
      let mut reply = stored(conversation, 2);
      reply.maybe_thread_id = Some(thread);
      let mut placeholder = stored(conversation, 3);
      placeholder.maybe_thread_id = Some(thread);
      placeholder.content = MessageContent::Unknown;
      placeholder.maybe_unreadable = Some(Unreadable::Waiting { since_ms: 0 });
      store.upsert_message(&reply).unwrap();
      store.upsert_message(&placeholder).unwrap();

      assert_eq!(backend.messages(conversation, 0, 10)[0].reply_count, 1);
      let rows = backend.thread(conversation, thread);
      assert_eq!(rows.len(), 3, "root, reply and the placeholder");
      assert_eq!(rows[2].maybe_placeholder, Some(Placeholder::Waiting));
    }

    fn feed_with_store(
      count: i64,
    ) -> (
      CoreChatBackend<std::sync::Arc<MemoryStore>>,
      ConversationId,
      std::sync::Arc<MemoryStore>,
    ) {
      let store = std::sync::Arc::new(MemoryStore::new());
      let conversation = id::<ConversationId>(10);
      for n in 1..=count {
        store.upsert_message(&stored(conversation, n)).unwrap();
      }
      let backend = CoreChatBackend::new(store.clone(), id(1), Box::new(ManualClock::new(10_000)));
      (backend, conversation, store)
    }

    fn stored(conversation: ConversationId, n: i64) -> StoredMessage {
      StoredMessage {
        conversation_id: conversation,
        client_message_id: ClientMessageId::from_bytes([u8::try_from(n).unwrap(); 16]),
        maybe_server_id: Some(id(100 + n)),
        sender_user_id: id(2),
        maybe_thread_id: None,
        sent_at_ms: n * 1_000,
        content: MessageContent::Text {
          body: format!("message {n}"),
          mentions: Vec::new(),
          meta: Default::default(),
        },
        is_edited: false,
        edits: Vec::new(),
        maybe_edit_id: None,
        is_pinned: false,
        maybe_verified_commit: None,
        maybe_server_change: None,
        maybe_unreadable: None,
      }
    }

    fn anchor(server_id: i64, sent_at: TimestampMs) -> FeedAnchor {
      FeedAnchor {
        id: id(server_id),
        sent_at,
      }
    }

    fn span(
      maybe_oldest: Option<i64>,
      older: usize,
      maybe_newest: Option<i64>,
      newer: usize,
      max_rows: usize,
    ) -> FeedSpan {
      let at = |server_id: i64| anchor(server_id, (server_id - 100) * 1_000);
      FeedSpan {
        maybe_oldest: maybe_oldest.map(at),
        older,
        maybe_newest: maybe_newest.map(at),
        newer,
        max_rows,
      }
    }

    fn server_ids(tail: &FeedTail) -> Vec<i64> {
      tail
        .messages
        .iter()
        .map(|message| message.id.snowflake().get())
        .collect()
    }
  }

  /// Issue #155: a store's feed index shows what a whole read of the conversation shows.
  #[cfg(all(
    any(feature = "sqlcipher", feature = "sealed-sqlite"),
    not(target_arch = "wasm32")
  ))]
  mod indexed_feed {
    use rand_core::OsRng;
    use teamcraft_crypto::secret::SymmetricKey;

    use super::*;
    #[cfg(feature = "sealed-sqlite")]
    use crate::entry_tally::EntryNeed;
    #[cfg(feature = "sealed-sqlite")]
    use crate::notify_rules::MentionPreferences;
    use crate::records;
    use crate::store::ConversationEvent;
    use crate::store::StaticKeySource;
    use crate::store::Table;
    use crate::workspace::WorkspaceState;
    #[cfg(feature = "sealed-sqlite")]
    use teamcraft_proto::ConversationKind as ConversationKindProto;
    #[cfg(feature = "sealed-sqlite")]
    use teamcraft_proto::ConversationResponse;
    #[cfg(feature = "sealed-sqlite")]
    use teamcraft_proto::ConversationVisibility;

    const IMPORTER: i64 = 9;
    const ADDED: i64 = 3;
    const OTHER: i64 = 4;
    const LET_IN_FIRST: i64 = 6;
    const CONVERSATION: i64 = 10;

    #[cfg(feature = "sqlcipher")]
    #[test]
    fn sqlcipher_pages_the_feed_like_a_whole_read() {
      for maybe_importer in [None, Some(IMPORTER)] {
        let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
        let store = crate::store::SqlCipherStore::open_in_memory(&key).unwrap();
        pages_like_a_whole_read(store, maybe_importer);
      }
    }

    /// docs/unread-model.md §5 step 4: told the import account, SQLCipher keeps its additions out
    /// of the feed on write, also when they arrive after the rows they hide (a backlog in reverse,
    /// a gap repaired), and when the job decides rows written before; the feed is the store's
    /// index then, and pages as a whole read does.
    #[cfg(feature = "sqlcipher")]
    #[test]
    fn sqlcipher_keeps_the_import_s_additions_out_of_its_feed() {
      for is_reversed in [false, true] {
        for is_told_first in [true, false] {
          let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
          let indexed = with_policy(
            crate::store::SqlCipherStore::open_in_memory(&key).unwrap(),
            Some(IMPORTER),
          );
          if is_told_first {
            indexed.store.set_import_account(Some(id(IMPORTER))).unwrap();
          }
          let mut messages = messages();
          if is_reversed {
            messages.reverse();
          }
          for message in &messages {
            indexed.store.upsert_message(message).unwrap();
          }
          if !is_told_first {
            assert!(
              !indexed
                .store
                .feed_hides_imports(id(CONVERSATION), Some(id(IMPORTER)))
                .unwrap()
            );
            indexed.store.set_import_account(Some(id(IMPORTER))).unwrap();
            assert_eq!(
              indexed.store.next_import_undecided().unwrap(),
              Some(id(CONVERSATION))
            );
            indexed.store.decide_import_rows(id(CONVERSATION)).unwrap();
            assert_eq!(indexed.store.next_import_undecided().unwrap(), None);
          }
          assert!(
            indexed
              .store
              .feed_hides_imports(id(CONVERSATION), Some(id(IMPORTER)))
              .unwrap(),
            "reversed {is_reversed}, told first {is_told_first}"
          );
          let whole = with_policy(MemoryStore::new(), Some(IMPORTER));
          fill(&whole.store);
          assert_pages_alike(&indexed, &whole);
        }
      }
    }

    /// Review of #2622: the verified policy's account goes to the store with the state's write, so
    /// a change (the import done: none; another account) pages like a whole read at once, before
    /// any tick of the job; telling the same account again forgets nothing.
    #[cfg(feature = "sqlcipher")]
    #[test]
    fn a_policy_change_lays_the_feed_out_for_the_new_account_at_once() {
      let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
      let store = crate::store::TrackedStore::with_message_cache(
        crate::store::SqlCipherStore::open_in_memory(&key).unwrap(),
        1 << 20,
      );
      let indexed = CoreChatBackend::new(store, id(1), Box::new(ManualClock::new(0)));
      let tell = |maybe_importer: Option<i64>| {
        let mut state = WorkspaceState::default();
        state.policy.import.maybe_importer = maybe_importer.map(id);
        crate::client::store_workspace(&indexed.store, &state).unwrap();
      };
      tell(Some(IMPORTER));
      fill(&indexed.store);
      let conversation = id(CONVERSATION);
      assert!(
        indexed
          .store
          .feed_hides_imports(conversation, Some(id(IMPORTER)))
          .unwrap()
      );

      let revision = indexed.store.message_revision(conversation);
      tell(Some(IMPORTER));
      assert_eq!(
        indexed.store.message_revision(conversation),
        revision,
        "the same account"
      );

      for maybe_next in [None, Some(OTHER), Some(IMPORTER)] {
        tell(maybe_next);
        assert_ne!(indexed.store.message_revision(conversation), revision);
        let whole = with_policy(MemoryStore::new(), maybe_next);
        fill(&whole.store);
        assert_pages_alike(&indexed, &whole);
      }
    }

    /// Another import account shows the rows the first one hid until the store decided them for
    /// the new one; no account hides none.
    #[cfg(feature = "sqlcipher")]
    #[test]
    fn another_import_account_decides_the_rows_again() {
      let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
      let store = crate::store::SqlCipherStore::open_in_memory(&key).unwrap();
      store.set_import_account(Some(id(IMPORTER))).unwrap();
      fill(&store);
      let conversation = id(CONVERSATION);
      let hidden_by_importer = store.feed_len(conversation).unwrap();
      let all_rows = MemoryStore::new();
      fill(&all_rows);
      let all = all_rows.feed_len(conversation).unwrap();
      assert!(hidden_by_importer < all);

      store.set_import_account(None).unwrap();
      assert_eq!(store.feed_len(conversation).unwrap(), all);
      assert!(store.feed_hides_imports(conversation, None).unwrap());
      assert!(store.import_hidden_rows(conversation).unwrap().is_empty());

      store.set_import_account(Some(id(IMPORTER))).unwrap();
      assert_eq!(store.feed_len(conversation).unwrap(), all, "until decided");
      assert!(
        !store
          .feed_hides_imports(conversation, Some(id(IMPORTER)))
          .unwrap()
      );
      store.decide_import_rows(conversation).unwrap();
      assert_eq!(store.feed_len(conversation).unwrap(), hidden_by_importer);
      assert_eq!(
        store.import_hidden_rows(conversation).unwrap().len(),
        all - hidden_by_importer
      );
    }

    #[cfg(feature = "sealed-sqlite")]
    #[test]
    fn the_sealed_store_pages_the_feed_like_a_whole_read() {
      for maybe_importer in [None, Some(IMPORTER)] {
        let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
        let store = crate::store::SealedSqliteStore::open_in_memory(&key).unwrap();
        pages_like_a_whole_read(store, maybe_importer);
      }
    }

    /// A layout is kept while the conversation doesn't change, so a list asking row by row reads
    /// it once.
    #[cfg(feature = "sealed-sqlite")]
    #[test]
    fn rows_asked_one_by_one_derive_the_layout_once_per_change() {
      let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
      let store = crate::store::SealedSqliteStore::open_in_memory(&key).unwrap();
      let backend = with_policy(store, Some(IMPORTER));
      fill(&backend.store);

      let before = FEED_LAYOUTS_DERIVED.with(std::cell::Cell::get);
      let count = backend.message_count(id(CONVERSATION));
      for row in 0..count {
        assert_eq!(backend.messages(id(CONVERSATION), row, 1).len(), 1);
      }
      assert_eq!(FEED_LAYOUTS_DERIVED.with(std::cell::Cell::get) - before, 1);

      backend
        .store
        .upsert_message(&text(100, Some(2_000), 2_000, None))
        .unwrap();
      assert_eq!(backend.message_count(id(CONVERSATION)), count + 1);
      assert_eq!(FEED_LAYOUTS_DERIVED.with(std::cell::Cell::get) - before, 2);
    }

    /// Issue #2518: the unread counts of an imported conversation never read the feed's layout (the
    /// import's additions): no event counts (docs/unread-model.md §4.2), and the counts are what a
    /// pass over all of it says.
    #[cfg(feature = "sealed-sqlite")]
    #[test]
    fn unread_counts_never_read_the_events() {
      let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
      let backend = with_policy(
        crate::store::SealedSqliteStore::open_in_memory(&key).unwrap(),
        Some(IMPORTER),
      );
      let whole = with_policy(MemoryStore::new(), Some(IMPORTER));
      fill(&backend.store);
      fill(&whole.store);
      crate::read_position::merge_server(&backend.store, &channel()).unwrap();
      crate::read_position::merge_server(&whole.store, &channel()).unwrap();
      // The layouts the counts read, and that they agree with a pass over every message.
      let count = || {
        let preferences = MentionPreferences::default();
        let before = FEED_LAYOUTS_DERIVED.with(std::cell::Cell::get);
        let counts = backend.entry_counts(&channel(), None, None, &preferences, EntryNeed::Unread);
        backend.flush_entry_tallies();
        let derived = FEED_LAYOUTS_DERIVED.with(std::cell::Cell::get) - before;
        let expected = whole.entry_counts(&channel(), None, None, &preferences, EntryNeed::Unread);
        assert_eq!(counts.unread.messages, expected.unread.messages);
        assert_eq!(counts.unread.mentions, expected.unread.mentions);
        derived
      };
      let write = |message: &StoredMessage| {
        backend.store.upsert_message(message).unwrap();
        whole.store.upsert_message(message).unwrap();
      };

      // Read up to just before the newest messages: a count reads only what comes after.
      assert_eq!(count() + count(), 0, "no event among the unread rows: none read");
      let mut new = text(90, Some(3_000), 3_000, None);
      new.sender_user_id = id(OTHER);
      write(&new);
      assert_eq!(count(), 0);

      // The person the import added says they joined: an event, never counted, no layout read.
      let mut joined = text(91, Some(3_010), 3_010, None);
      joined.sender_user_id = id(ADDED);
      joined.content = MessageContent::Event {
        event: ConversationEvent::Joined,
      };
      write(&joined);
      assert_eq!(count(), 0);
    }

    /// The moved call is the newest `CallMoved` among the events, found from the newest.
    #[cfg(feature = "sealed-sqlite")]
    #[test]
    fn the_moved_call_is_the_newest_one() {
      let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
      let backend = with_policy(
        crate::store::SealedSqliteStore::open_in_memory(&key).unwrap(),
        None,
      );
      fill(&backend.store);
      assert!(backend.ui_moved_call(id(CONVERSATION)).is_none());
      for (client, server, room) in [(80u8, 2_000, 500), (81, 2_010, 501)] {
        let mut moved = text(client, Some(server), server, None);
        moved.content = MessageContent::Event {
          event: ConversationEvent::CallMoved {
            meeting: id(room),
            added: Vec::new(),
            maybe_call: None,
          },
        };
        backend.store.upsert_message(&moved).unwrap();
      }
      backend
        .store
        .upsert_message(&text(82, Some(2_020), 2_020, None))
        .unwrap();
      let moved = backend.ui_moved_call(id(CONVERSATION)).unwrap();
      assert_eq!(moved.room, id(501));
      assert_eq!(moved.moved_at, 2_010);
    }

    #[cfg(feature = "sealed-sqlite")]
    fn channel() -> ConversationResponse {
      let last_read: MessageId = id(2_999);
      ConversationResponse {
        maybe_strict: None,
        id: id(CONVERSATION),
        maybe_space_id: None,
        kind: ConversationKindProto::Channel,
        maybe_name: Some("general".into()),
        maybe_topic: None,
        maybe_description: None,
        visibility: ConversationVisibility::Public,
        history_policy: teamcraft_proto::HistoryPolicy::Full,
        maybe_category_id: None,
        is_archived: false,
        moderation: Default::default(),
        is_integration: false,
        contains_guests: false,
        maybe_organizer_user_id: None,
        maybe_meeting_id: None,
        maybe_my_permissions: None,
        maybe_importer_user_id: None,
        maybe_imported_through: None,
        maybe_inactivity: None,
        maybe_my_membership: Some(
          serde_json::from_value(serde_json::json!({
            "role": "member",
            "notification_level": "all",
            "is_favorite": false,
            "last_read_message_id": last_read,
          }))
          .unwrap(),
        ),
        participants: Vec::new(),
        maybe_image: None,
      }
    }

    /// Issue #2477: the chat list reads the newest rows of every conversation in it on every
    /// change. With an import account a layout reads all of a conversation's events, so a list
    /// read again must not derive them again: only the conversation that changed costs a read.
    #[cfg(feature = "sealed-sqlite")]
    #[test]
    fn previews_of_a_large_workspace_derive_layouts_only_for_changes() {
      const CONVERSATIONS: i64 = 300;
      const PREVIEW_ROWS: usize = 8;
      let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
      let store = crate::store::SealedSqliteStore::open_in_memory(&key).unwrap();
      let backend = with_policy(store, Some(IMPORTER));
      let conversations: Vec<ConversationId> = (0..CONVERSATIONS).map(|n| id(1_000 + n)).collect();
      for conversation in &conversations {
        for n in 0..12u8 {
          let mut message = text(n + 1, Some(1_000 + i64::from(n)), 1_000 + i64::from(n), None);
          message.conversation_id = *conversation;
          if n < 4 {
            message.sender_user_id = id(IMPORTER);
            message.content = MessageContent::Event {
              event: ConversationEvent::MemberAdded {
                user: id(100 + i64::from(n)),
                history: teamcraft_proto::HistoryPolicy::Full,
              },
            };
          }
          backend.store.upsert_message(&message).unwrap();
        }
      }
      let derived = || FEED_LAYOUTS_DERIVED.with(std::cell::Cell::get);
      let read_list = || {
        for conversation in &conversations {
          let tail = backend.feed_tail(*conversation, None, PREVIEW_ROWS);
          assert_eq!(tail.messages.len(), PREVIEW_ROWS);
        }
      };

      let before = derived();
      read_list();
      assert_eq!(derived() - before, conversations.len());

      // The list again, unchanged: nothing derived, not one per conversation.
      let before = derived();
      read_list();
      assert_eq!(derived() - before, 0);

      // A message in one conversation derives that one's layout again, and only it.
      let mut new = text(200, Some(2_000), 2_000, None);
      new.conversation_id = conversations[7];
      backend.store.upsert_message(&new).unwrap();
      let before = derived();
      read_list();
      assert_eq!(derived() - before, 1);
    }

    /// Issue #2518: on SQLCipher told the import account, a preview is the store's read of its
    /// rows: no event of the conversation is decoded to lay the feed out.
    #[cfg(feature = "sqlcipher")]
    #[test]
    fn sqlcipher_previews_decode_only_the_rows_they_show() {
      const CONVERSATIONS: i64 = 20;
      const PREVIEW_ROWS: usize = 8;
      let key = StaticKeySource::new(SymmetricKey::generate(&mut OsRng));
      let store = crate::store::SqlCipherStore::open_in_memory(&key).unwrap();
      store.set_import_account(Some(id(IMPORTER))).unwrap();
      let backend = with_policy(store, Some(IMPORTER));
      let conversations: Vec<ConversationId> = (0..CONVERSATIONS).map(|n| id(1_000 + n)).collect();
      for conversation in &conversations {
        for n in 0..12u8 {
          let mut message = text(n + 1, Some(1_000 + i64::from(n)), 1_000 + i64::from(n), None);
          message.conversation_id = *conversation;
          if n % 3 == 0 {
            message.sender_user_id = id(IMPORTER);
            message.content = MessageContent::Event {
              event: ConversationEvent::MemberAdded {
                user: id(100 + i64::from(n)),
                history: teamcraft_proto::HistoryPolicy::Full,
              },
            };
          }
          backend.store.upsert_message(&message).unwrap();
        }
      }
      let before = crate::store::decoded_rows();
      for conversation in &conversations {
        let tail = backend.feed_tail(*conversation, None, PREVIEW_ROWS);
        assert_eq!(tail.messages.len(), PREVIEW_ROWS);
        // Twelve rows, four of them the import's additions.
        assert!(!tail.has_older);
        assert!(tail.messages.iter().all(|message| message.author != id(IMPORTER)));
      }
      assert_eq!(
        crate::store::decoded_rows() - before,
        CONVERSATIONS.unsigned_abs() * PREVIEW_ROWS as u64
      );
    }

    fn pages_like_a_whole_read<S: LocalStore>(store: S, maybe_importer: Option<i64>) {
      let whole = with_policy(MemoryStore::new(), maybe_importer);
      let indexed = with_policy(store, maybe_importer);
      fill(&whole.store);
      fill(&indexed.store);
      assert_pages_alike(&indexed, &whole);
    }

    fn assert_pages_alike<S: LocalStore>(indexed: &CoreChatBackend<S>, whole: &CoreChatBackend<MemoryStore>) {
      assert!(indexed.store.indexes_feed());
      assert!(!whole.store.indexes_feed());
      let conversation = id(CONVERSATION);

      let count = whole.message_count(conversation);
      assert!(count > 10, "{count} rows");
      assert_eq!(indexed.message_count(conversation), count);
      for start in 0..=count + 1 {
        for len in [0, 1, 3, count, usize::MAX] {
          assert_eq!(
            indexed.message_page(conversation, start, len),
            whole.message_page(conversation, start, len),
            "page {start}+{len}"
          );
        }
      }

      let rows = whole.messages(conversation, 0, count);
      // Where a hole after a message shows (#1156): after the same rows either way.
      let afters = rows
        .iter()
        .map(|row| row.id)
        .chain([id(1), id(1_055), id(777_777)]);
      for after in afters {
        assert_eq!(
          indexed.rows_through(conversation, after),
          whole.rows_through(conversation, after),
          "after {after}"
        );
      }
      assert_eq!(whole.rows_through(conversation, rows[0].id), 1);
      // A jump to a message (search, link) finds its row by the index, as a whole read does; a
      // thread reply and an unknown message are no row.
      for row in &rows {
        let position = whole.feed_position(conversation, row.id);
        assert_eq!(
          indexed.feed_position(conversation, row.id),
          position,
          "{}",
          row.id
        );
        match position {
          FeedPosition::At(index) => assert_eq!(rows[index].id, row.id),
          other => panic!("{} not found: {other:?}", row.id),
        }
      }
      for absent in [id(1_540), id(777_777)] {
        assert_eq!(whole.feed_position(conversation, absent), FeedPosition::Absent);
        assert_eq!(indexed.feed_position(conversation, absent), FeedPosition::Absent);
      }
      let mut anchors: Vec<Option<FeedAnchor>> = rows
        .iter()
        .map(|row| {
          Some(FeedAnchor {
            id: row.id,
            sent_at: row.sent_at,
          })
        })
        .collect();
      anchors.push(None);
      // Rows that went away: the row sent at or after the time takes the anchor's place.
      anchors.push(Some(FeedAnchor {
        id: id(1_055),
        sent_at: 1_060,
      }));
      anchors.push(Some(FeedAnchor {
        id: id(777_777),
        sent_at: 999_999,
      }));
      for anchor in &anchors {
        for older in [0, 1, 4, count] {
          assert_eq!(
            indexed.feed_tail(conversation, *anchor, older),
            whole.feed_tail(conversation, *anchor, older),
            "from {anchor:?}, {older} older"
          );
        }
      }
      // Issue #2618: windows between two anchors, paged and cut either way, and around a row.
      for maybe_oldest in anchors.iter().step_by(3) {
        for maybe_newest in anchors.iter().step_by(4) {
          for (older, newer, max_rows) in [(0, 0, count), (2, 0, 3), (0, 2, 3), (1, 1, count)] {
            let span = FeedSpan {
              maybe_oldest: *maybe_oldest,
              older,
              maybe_newest: *maybe_newest,
              newer,
              max_rows,
            };
            assert_eq!(
              indexed.feed_window(conversation, span),
              whole.feed_window(conversation, span),
              "{span:?}"
            );
          }
        }
      }
      for row in &rows {
        assert_eq!(
          indexed.feed_window_at(conversation, row.id, 2, 3),
          whole.feed_window_at(conversation, row.id, 2, 3),
          "at {}",
          row.id
        );
      }
    }

    fn with_policy<S: LocalStore>(store: S, maybe_importer: Option<i64>) -> CoreChatBackend<S> {
      let backend = CoreChatBackend::new(store, id(1), Box::new(ManualClock::new(0)));
      let mut state = WorkspaceState::default();
      state.policy.import.maybe_importer = maybe_importer.map(id);
      records::put_json(
        &backend.store,
        Table::Workspace,
        crate::client::WORKSPACE_KEY,
        &state,
      )
      .unwrap();
      backend
    }

    fn fill(store: &impl LocalStore) {
      for message in &messages() {
        store.upsert_message(message).unwrap();
      }
    }

    /// Rows with reactions and replies, the import account's additions among them (one after a
    /// member let that person in, #2497), some deleted, a line at a message's place and two
    /// messages not sent yet.
    fn messages() -> Vec<StoredMessage> {
      let added = |client: u8, sender: i64, server: i64, user: i64| {
        let mut line = text(client, Some(server), server, None);
        line.sender_user_id = id(sender);
        line.content = MessageContent::Event {
          event: ConversationEvent::MemberAdded {
            user: id(user),
            history: teamcraft_proto::HistoryPolicy::Full,
          },
        };
        line
      };
      let joined = |client: u8, sender: i64, server: i64| {
        let mut line = text(client, Some(server), server, None);
        line.sender_user_id = id(sender);
        line.content = MessageContent::Event {
          event: ConversationEvent::Joined,
        };
        line
      };
      let mut messages = vec![
        joined(1, IMPORTER, 1_000),
        // A member lets somebody in before the import account adds them: shown; their joining
        // after the addition is not.
        added(6, OTHER, 1_005, LET_IN_FIRST),
        added(2, IMPORTER, 1_010, ADDED),
        added(7, IMPORTER, 1_015, LET_IN_FIRST),
        added(3, OTHER, 1_020, ADDED),
        joined(4, ADDED, 1_030),
        joined(8, LET_IN_FIRST, 1_035),
        joined(5, OTHER, 1_040),
      ];
      for n in 0..40u8 {
        let server = 1_100 + i64::from(n) * 10;
        messages.push(text(10 + n, Some(server), server, None));
      }
      let target = ClientMessageId::from_bytes([10; 16]);
      let reaction = |client: u8, sender: i64, server: i64, is_added: bool| {
        let mut message = text(client, Some(server), server, None);
        message.sender_user_id = id(sender);
        message.content = MessageContent::Reaction {
          target,
          emoji: "+1".into(),
          is_added,
          maybe_custom: None,
        };
        message
      };
      messages.push(reaction(60, 2, 1_500, true));
      messages.push(reaction(61, 1, 1_510, true));
      messages.push(reaction(62, 2, 1_520, false));
      messages.push(reaction(63, OTHER, 1_530, true));
      messages.push(text(64, Some(1_540), 1_540, Some(1_100)));
      messages.push(text(65, Some(1_550), 1_550, Some(1_100)));
      let mut also_in_channel = text(66, Some(1_560), 1_560, Some(1_110));
      if let MessageContent::Text { meta, .. } = &mut also_in_channel.content {
        meta.is_also_in_channel = true;
      }
      messages.push(also_in_channel);
      let mut deleted_reply = text(67, Some(1_570), 1_570, Some(1_100));
      deleted_reply.content = MessageContent::Deleted;
      messages.push(deleted_reply);
      let mut deleted = text(68, Some(1_580), 1_580, None);
      deleted.content = MessageContent::Deleted;
      messages.push(deleted);
      let mut waiting_reply = text(69, Some(1_590), 1_590, Some(1_100));
      waiting_reply.maybe_unreadable = Some(Unreadable::Waiting { since_ms: 1 });
      messages.push(waiting_reply);
      messages.push(added(70, IMPORTER, 1_600, OTHER));
      // A line sitting at the place of a message.
      let mut line = joined(71, IMPORTER, 1_200);
      line.maybe_server_id = None;
      line.maybe_verified_commit = Some(id(1_200));
      messages.push(line);
      messages.push(text(72, None, 3_000, None));
      messages.push(text(73, None, 3_100, None));
      messages
    }

    fn text(
      client: u8,
      maybe_server: Option<i64>,
      sent_at_ms: i64,
      maybe_thread: Option<i64>,
    ) -> StoredMessage {
      StoredMessage {
        conversation_id: id(CONVERSATION),
        client_message_id: ClientMessageId::from_bytes([client; 16]),
        maybe_server_id: maybe_server.map(id),
        sender_user_id: id(2),
        maybe_thread_id: maybe_thread.map(id),
        sent_at_ms,
        content: MessageContent::Text {
          body: format!("message {client}"),
          mentions: Vec::new(),
          meta: Default::default(),
        },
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
}
