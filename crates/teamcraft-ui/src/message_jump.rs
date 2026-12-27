//! Jumps to a message: search, permalinks, activity, quotes, reactions and dates all ask here, and
//! the feed ([`crate::components::message_list`]) or the thread panel goes there (#2829).
//!
//! A jump stays asked until its message is in view: the backend may still be looking for the row,
//! the feed may not be mounted yet, its rows may still load and get their real heights. It ends
//! when the list says it arrived, when the user scrolls, or when they go elsewhere. The message
//! stays lit until then, and for [`HIGHLIGHT_DURATION`] after.

#[cfg(target_arch = "wasm32")]
use std::time::Duration;

use leptos::prelude::*;
use teamcraft_client_api::actions::PermalinkTarget;

use crate::model::{ConversationId, FeedPosition, MessageId, ThreadId, TimestampMs, root_message_of};
use crate::state::AppState;

/// How long a message stays lit once the jump to it arrived.
#[cfg(target_arch = "wasm32")]
const HIGHLIGHT_DURATION: Duration = Duration::from_millis(2_500);

/// The jump that is asked and hasn't arrived; at most one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageJump {
  conversation: ConversationId,
  target: JumpTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JumpTarget {
  /// A row of the feed.
  Message {
    message: MessageId,
    /// Where to go when the message turns out to be no row: the first message of its thread.
    maybe_thread: Option<ThreadId>,
  },
  /// A message in its thread's panel; the feed stays where it is.
  InThread { thread: ThreadId, message: MessageId },
  /// The first message at or after a time, the newest one when all are older.
  Date(TimestampMs),
}

/// Where a search for the first message at or after a time stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DateSearch {
  Found(MessageId),
  /// A probed message is not loaded yet; ask again when the feed changed.
  Pending,
  /// The conversation has no messages.
  Empty,
}

impl AppState {
  /// Shows a message: in its thread if it is a reply, else in the conversation, scrolled to it.
  pub fn open_message(
    &self,
    conversation: ConversationId,
    message: MessageId,
    maybe_thread: Option<ThreadId>,
  ) {
    self.open_conversation(conversation);
    let target = match maybe_thread {
      Some(thread) => {
        self.open_thread(conversation, thread);
        JumpTarget::InThread { thread, message }
      },
      None => JumpTarget::Message {
        message,
        maybe_thread: None,
      },
    };
    self.linked_message.set(Some(PermalinkTarget {
      conversation,
      message,
      maybe_thread,
    }));
    self.light_up(message);
    self.ask_jump(conversation, target);
  }

  /// Shows a message in its conversation, not in its thread's panel: a reply that is no row there
  /// shows where its thread starts.
  pub fn open_message_in_feed(
    &self,
    conversation: ConversationId,
    message: MessageId,
    maybe_thread: Option<ThreadId>,
  ) {
    self.open_message(conversation, message, None);
    self.ask_jump(
      conversation,
      JumpTarget::Message {
        message,
        maybe_thread,
      },
    );
  }

  /// Scrolls the conversation's feed to `message` and lights it up (the jump to a reaction).
  pub fn jump_to_message(&self, conversation: ConversationId, message: MessageId) {
    self.light_up(message);
    self.scroll_to_message(conversation, message);
  }

  /// Scrolls the conversation's feed to `message` without lighting it up.
  pub fn scroll_to_message(&self, conversation: ConversationId, message: MessageId) {
    self.ask_jump(
      conversation,
      JumpTarget::Message {
        message,
        maybe_thread: None,
      },
    );
  }

  /// Scrolls the conversation's feed to the first message sent at or after `at`.
  pub fn jump_to_date(&self, conversation: ConversationId, at: TimestampMs) {
    self.ask_jump(conversation, JumpTarget::Date(at));
  }

  /// Whether the feed of `conversation` still has a jump ahead of it.
  pub fn has_feed_jump(&self, conversation: ConversationId) -> bool {
    self.feed_jump(conversation).is_some()
  }

  /// The feed row the jump goes to, once the backend told it: an index lookup, independent of the
  /// rows the feed has loaded. Read again on every backend change, so it follows the message when
  /// rows arrive before it.
  pub fn jump_row(&self, conversation: ConversationId) -> Option<usize> {
    let JumpTarget::Message { message, .. } = self.feed_jump(conversation)? else {
      return None;
    };
    self.read(|backend| {
      let FeedPosition::At(index) = backend.feed_position(conversation, message) else {
        return None;
      };
      // The feed's length and the position are read apart: a row past the end is on its way, and
      // another message there means that rows arrived since the position was told.
      let is_there = index < backend.message_count(conversation)
        && backend
          .messages(conversation, index, 1)
          .first()
          .is_none_or(|row| row.id == message);
      is_there.then_some(index)
    })
  }

  /// The message a jump goes to in the panel of `thread`.
  pub fn thread_jump(&self, conversation: ConversationId, thread: ThreadId) -> Option<MessageId> {
    let jump = self.message_jump.get()?;
    match jump.target {
      JumpTarget::InThread { thread: of, message } if jump.conversation == conversation && of == thread => {
        Some(message)
      },
      _ => None,
    }
  }

  /// Takes a jump of the feed on as the backend answers: a date becomes the message found there, a
  /// message that is no row its thread's first one, and what can't be found ends the jump. The feed
  /// calls this again on every backend change.
  pub fn advance_jump(&self, conversation: ConversationId) {
    let Some(target) = self.feed_jump(conversation) else {
      return;
    };
    match target {
      JumpTarget::InThread { .. } => {},
      JumpTarget::Date(at) => match self.find_date(conversation, at) {
        DateSearch::Found(message) => self.scroll_to_message(conversation, message),
        DateSearch::Pending => {},
        DateSearch::Empty => self.end_jump(conversation),
      },
      JumpTarget::Message {
        message,
        maybe_thread,
      } => {
        if self.read(|backend| backend.feed_position(conversation, message)) != FeedPosition::Absent {
          return;
        }
        match maybe_thread {
          Some(thread) => self.jump_to_message(conversation, root_message_of(thread)),
          None => self.end_jump(conversation),
        }
      },
    }
  }

  /// The jump in `conversation` is over: the message is in view, or the user went on themselves.
  pub fn end_jump(&self, conversation: ConversationId) {
    let is_here = self
      .message_jump
      .get_untracked()
      .is_some_and(|jump| jump.conversation == conversation);
    if is_here {
      self.message_jump.set(None);
      self.fade_highlight();
    }
  }

  /// The user went to another conversation: a jump that hasn't arrived is not for it.
  pub(crate) fn drop_jump(&self) {
    if let Some(jump) = self.message_jump.get_untracked() {
      self.end_jump(jump.conversation);
    }
  }

  fn ask_jump(&self, conversation: ConversationId, target: JumpTarget) {
    self.message_jump.set(Some(MessageJump { conversation, target }));
  }

  fn feed_jump(&self, conversation: ConversationId) -> Option<JumpTarget> {
    let jump = self.message_jump.get()?;
    let is_here = jump.conversation == conversation && !matches!(jump.target, JumpTarget::InThread { .. });
    is_here.then_some(jump.target)
  }

  /// Bisects the feed, which is in time order; asks for the history around the date first when the
  /// device doesn't hold it.
  fn find_date(&self, conversation: ConversationId, at: TimestampMs) -> DateSearch {
    if !self.read(|backend| backend.is_history_loaded(conversation, at)) {
      let is_asked = self
        .requested_history
        .try_update_value(|asked| asked.replace((conversation, at)) == Some((conversation, at)));
      if is_asked == Some(false) {
        self.write(|backend| backend.request_history_at(conversation, at));
      }
      return DateSearch::Pending;
    }
    self.requested_history.set_value(None);
    self.read(|backend| {
      first_at_or_after(backend.message_count(conversation), at, |index| {
        backend
          .messages(conversation, index, 1)
          .first()
          .map(|message| (message.id, message.sent_at))
      })
    })
  }

  /// Lights up a message so the eye finds it, until the jump to it ended and a moment longer.
  fn light_up(&self, message: MessageId) {
    self.highlight_round.update_value(|round| *round += 1);
    self.highlighted.set(Some(message));
  }

  /// Takes the light away after [`HIGHLIGHT_DURATION`], unless a message was lit up meanwhile.
  #[cfg(target_arch = "wasm32")]
  fn fade_highlight(&self) {
    use crate::reactive::SetIfAlive;
    let state = *self;
    let round = state.highlight_round.get_value();
    set_timeout(
      move || {
        if state.highlight_round.try_get_value() == Some(round) {
          state.highlighted.set_if_alive(None);
        }
      },
      HIGHLIGHT_DURATION,
    );
  }

  /// Timers run in the page only: host tests keep the highlight.
  #[cfg(not(target_arch = "wasm32"))]
  fn fade_highlight(&self) {}
}

/// Binary search over the feed: the first message sent at or after `at`, or the newest one when
/// every message is older. `probe` returns `None` while a message is not loaded.
fn first_at_or_after(
  count: usize,
  at: TimestampMs,
  probe: impl Fn(usize) -> Option<(MessageId, TimestampMs)>,
) -> DateSearch {
  let (mut low, mut high) = (0, count);
  // What was probed last is the newest message as long as nothing was sent at or after `at`.
  let mut search = DateSearch::Empty;
  let mut is_found = false;
  while low < high {
    let middle = low + (high - low) / 2;
    let Some((message, sent_at)) = probe(middle) else {
      return DateSearch::Pending;
    };
    if sent_at >= at {
      high = middle;
      is_found = true;
      search = DateSearch::Found(message);
    } else {
      low = middle + 1;
      if !is_found {
        search = DateSearch::Found(message);
      }
    }
  }
  search
}

#[cfg(test)]
mod tests {
  use std::cell::{Cell, RefCell};
  use std::rc::Rc;

  use teamcraft_client_api::backend::{Backend, ChatBackend};
  use teamcraft_client_api::model::{
    Conversation, CustomStatus, Message, PresenceStatus, Space, SpaceId, ThreadSummary, User, UserId,
    thread_id_of,
  };

  use super::*;
  use crate::hybrid::Hybrid;
  use crate::mock::MockBackend;
  use crate::model::id_from_raw;
  use crate::settings::Settings;
  use crate::state::{MainView, SidePanel};

  const NOW: TimestampMs = 1_792_584_000_000;

  /// Opened from search before the conversation's feed was loaded (web and desktop page it from
  /// the core): the jump waits for the row, without reading the conversation.
  #[test]
  fn a_message_far_back_knows_its_row_on_the_first_open() {
    let (state, chat) = paging_state();
    let (_, channel) = first_channel(&state);
    let message = chat.row(channel, 0).id;

    state.open_message(channel, message, None);
    assert_eq!(state.view.get(), MainView::Conversation(channel));
    state.advance_jump(channel);
    assert_eq!(state.jump_row(channel), None, "the row is not known yet");
    assert!(state.has_feed_jump(channel));

    chat.is_answered.set(true);
    state.advance_jump(channel);
    assert_eq!(state.jump_row(channel), Some(0));
    assert_eq!(state.highlighted.get(), Some(message));
    let count = chat.inner.message_count(channel);
    assert!(
      chat.reads.borrow().iter().all(|(_, len)| *len < count),
      "no read of the whole conversation: {:?}",
      chat.reads.borrow()
    );
  }

  /// Only the list knows when the message is in view: until then the jump stays, however often its
  /// row is read.
  #[test]
  fn a_jump_stays_until_the_list_ends_it() {
    let state = test_state();
    let (_, channel) = first_channel(&state);
    let message = first_row(&state, channel).id;
    state.open_message(channel, message, None);
    for _ in 0..3 {
      state.advance_jump(channel);
      assert_eq!(state.jump_row(channel), Some(0));
    }
    state.end_jump(channel);
    assert_eq!(state.jump_row(channel), None);
    assert!(!state.has_feed_jump(channel));
  }

  #[test]
  fn a_message_in_a_thread_jumps_in_its_panel_only() {
    let state = test_state();
    let (_, channel) = first_channel(&state);
    let root = first_row(&state, channel).id;
    let thread = thread_id_of(root);
    state.open_message(channel, root, Some(thread));
    assert_eq!(
      state.panel.get(),
      SidePanel::Thread {
        conversation: channel,
        thread
      }
    );
    assert_eq!(state.thread_jump(channel, thread), Some(root));
    assert!(!state.has_feed_jump(channel));
    assert_eq!(state.jump_row(channel), None);
  }

  #[test]
  fn a_reply_opened_in_the_conversation_goes_to_the_start_of_its_thread() {
    let state = test_state();
    let (_, channel) = first_channel(&state);
    let root = first_row(&state, channel).id;
    state.open_message_in_feed(channel, id_from_raw(999_999_999), Some(thread_id_of(root)));
    state.advance_jump(channel);
    assert_eq!(state.jump_row(channel), Some(0));
    assert_eq!(state.highlighted.get(), Some(root));
  }

  #[test]
  fn a_message_that_is_nowhere_ends_the_jump() {
    let (state, chat) = paging_state();
    let (_, channel) = first_channel(&state);
    chat.is_answered.set(true);
    state.open_message(channel, id_from_raw(999_999_999), None);
    state.advance_jump(channel);
    assert!(!state.has_feed_jump(channel));
  }

  #[test]
  fn a_waiting_jump_is_dropped_when_another_conversation_opens() {
    let (state, chat) = paging_state();
    let (space, channel) = first_channel(&state);
    let other = state
      .read(|backend| backend.space_conversations(space))
      .into_iter()
      .map(|conversation| conversation.id)
      .find(|id| *id != channel)
      .expect("demo data has two channels");

    state.open_message(channel, chat.row(channel, 0).id, None);
    state.open_conversation(other);
    chat.is_answered.set(true);
    state.open_conversation(channel);
    assert_eq!(state.jump_row(channel), None, "the user went elsewhere meanwhile");
  }

  /// A position told before older history arrived points at another message by then.
  #[test]
  fn a_position_that_holds_another_message_is_no_row() {
    let (state, chat) = paging_state();
    let (_, channel) = first_channel(&state);
    chat.is_answered.set(true);
    state.open_message(channel, chat.row(channel, 1).id, None);
    assert_eq!(state.jump_row(channel), Some(1));
    *chat.maybe_first_shown.borrow_mut() = Some(chat.row(channel, 0));
    assert_eq!(state.jump_row(channel), None);
  }

  #[test]
  fn a_date_goes_to_its_first_message() {
    let state = test_state();
    let (_, channel) = first_channel(&state);
    let rows = state.read(|backend| backend.messages(channel, 0, 3));
    state.jump_to_date(channel, rows[2].sent_at);
    state.advance_jump(channel);
    let expected = rows.iter().position(|row| row.sent_at >= rows[2].sent_at);
    assert_eq!(state.jump_row(channel), expected);
    assert_eq!(state.highlighted.get(), None);
  }

  mod date_search {
    use super::*;

    const TIMES: [i64; 5] = [10, 20, 20, 30, 50];

    #[test]
    fn the_first_message_on_or_after_a_time_is_found() {
      let search = |at| first_at_or_after(TIMES.len(), at, probe);
      assert_eq!(search(0), found(0));
      assert_eq!(search(20), found(1));
      assert_eq!(search(21), found(3));
      assert_eq!(search(99), found(4), "the newest one when all are older");
      assert_eq!(first_at_or_after(0, 5, probe), DateSearch::Empty);
    }

    #[test]
    fn a_message_not_loaded_yet_means_ask_again() {
      assert_eq!(first_at_or_after(5, 5, |_| None), DateSearch::Pending);
    }

    fn probe(index: usize) -> Option<(MessageId, i64)> {
      TIMES.get(index).map(|at| (id_from_raw(index as u64 + 1), *at))
    }

    fn found(index: usize) -> DateSearch {
      DateSearch::Found(id_from_raw(index as u64 + 1))
    }
  }

  fn test_state() -> AppState {
    AppState::new(Rc::new(MockBackend::new(NOW)), Settings::for_tests(), None)
  }

  fn paging_state() -> (AppState, Rc<Paging>) {
    let chat = Rc::new(Paging::default());
    let backend: Rc<dyn Backend> = Rc::new(Hybrid::over_chat(Rc::clone(&chat)));
    (AppState::new(backend, Settings::for_tests(), None), chat)
  }

  fn first_channel(state: &AppState) -> (SpaceId, ConversationId) {
    state.read(|backend| {
      let space = backend.spaces()[0].id;
      (space, backend.space_conversations(space)[0].id)
    })
  }

  fn first_row(state: &AppState, conversation: ConversationId) -> Message {
    state
      .read(|backend| backend.messages(conversation, 0, 1))
      .remove(0)
  }

  /// A chat like the web and desktop core client: the feed's rows arrive page by page (none
  /// here), and the row of a message is answered asynchronously (once `is_answered`).
  struct Paging {
    inner: MockBackend,
    is_answered: Cell<bool>,
    reads: RefCell<Vec<(usize, usize)>>,
    /// What a read of a single row shows; nothing otherwise.
    maybe_first_shown: RefCell<Option<Message>>,
  }

  impl Default for Paging {
    fn default() -> Self {
      Self {
        inner: MockBackend::new(NOW),
        is_answered: Cell::new(false),
        reads: RefCell::default(),
        maybe_first_shown: RefCell::default(),
      }
    }
  }

  impl Paging {
    fn row(&self, conversation: ConversationId, index: usize) -> Message {
      self.inner.messages(conversation, index, 1).remove(0)
    }
  }

  impl ChatBackend for Paging {
    fn feed_position(&self, conversation: ConversationId, message: MessageId) -> FeedPosition {
      if !self.is_answered.get() {
        return FeedPosition::Pending;
      }
      self.inner.feed_position(conversation, message)
    }

    fn messages(&self, _conversation: ConversationId, start: usize, len: usize) -> Vec<Message> {
      self.reads.borrow_mut().push((start, len));
      self.maybe_first_shown.borrow().iter().cloned().collect()
    }

    fn message_count(&self, conversation: ConversationId) -> usize {
      self.inner.message_count(conversation)
    }

    fn me(&self) -> User {
      self.inner.me()
    }

    fn user(&self, id: UserId) -> Option<User> {
      self.inner.user(id)
    }

    fn users(&self) -> Vec<User> {
      self.inner.users()
    }

    fn spaces(&self) -> Vec<Space> {
      self.inner.spaces()
    }

    fn space_conversations(&self, space: SpaceId) -> Vec<Conversation> {
      self.inner.space_conversations(space)
    }

    fn direct_conversations(&self) -> Vec<Conversation> {
      self.inner.direct_conversations()
    }

    fn conversation(&self, id: ConversationId) -> Option<Conversation> {
      self.inner.conversation(id)
    }

    fn thread(&self, conversation: ConversationId, thread: ThreadId) -> Vec<Message> {
      self.inner.thread(conversation, thread)
    }

    fn followed_threads(&self) -> Vec<ThreadSummary> {
      self.inner.followed_threads()
    }

    fn post_message(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, body: &str) {
      self.inner.post_message(conversation, maybe_thread, body);
    }

    fn toggle_reaction(&self, conversation: ConversationId, message: MessageId, emoji: &str) {
      self.inner.toggle_reaction(conversation, message, emoji);
    }

    fn mark_read(&self, conversation: ConversationId) {
      self.inner.mark_read(conversation);
    }

    fn set_favorite(&self, conversation: ConversationId, is_favorite: bool) {
      self.inner.set_favorite(conversation, is_favorite);
    }

    fn set_presence(&self, presence: PresenceStatus) {
      self.inner.set_presence(presence);
    }

    fn set_custom_status(&self, maybe_status: Option<CustomStatus>) {
      self.inner.set_custom_status(maybe_status);
    }
  }
}
