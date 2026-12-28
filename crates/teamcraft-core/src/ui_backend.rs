//! [`ChatBackend`] of `teamcraft-client-api` over the local store (feature `ui`).
//!
//! The UI's trait is synchronous and reads the *already decrypted* store (crates/teamcraft-client-api
//! backend.rs), which is exactly what the store holds. Writes don't go to the network here:
//! messages and reactions are put into the outbox, everything else becomes a [`CoreCommand`] the
//! app's sync task drains and runs against the server. After either, the sync task flushes.

mod counts;
mod feed;
mod views;

pub(crate) use self::counts::{CountAhead, EntryCounts, UnreadCounts};
pub use self::counts::{CountedTallies, TallyKeeper};
use self::counts::{LiveUnread, SteppedScan};
pub use self::feed::{FeedAnchor, FeedSpan, FeedTail};
use self::feed::{FeedLayout, FeedView};
use self::views::{Relations, channel_member_view, hue, reactions_of, view_kind};
pub(crate) use self::views::{imported_author_view, ui_message_id};

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use teamcraft_client_api::actions::{
  BrowsableChannel, CategoryInfo, ChannelChanges, NewChannel, NewSpace, SpaceChanges, SpaceInvite,
};
use teamcraft_client_api::actions::{
  FileInfo, LinkedMessage, MediaAnchor, MediaPage, MessageExtras, OutgoingMessage, PermalinkTarget,
  SavedItem, ShareLink, ShareLinkOptions,
};
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::calls::{
  BackgroundImageInfo, OrgBackgroundInfo, OrgBackgroundRule, OrgBackgrounds,
};
use teamcraft_client_api::files_query::{FilesPage, FilesQuery};
use teamcraft_client_api::live::LiveSnapshot;
use teamcraft_client_api::meeting_invitees::ChatInvitees;
use teamcraft_client_api::model::{
  Bookmark, Conversation, ConversationId, CustomStatus, DeviceSetup, FeedPosition, GapEdge, HistoryGap,
  InviteMailState, JoinableSpace, MembershipIssue, MentionableGroup, Message, OlderHistory, PendingInvite,
  PresenceStatus, Space, SpaceId, SpaceMember, SpaceRoster, ThreadId, ThreadRowCounts, ThreadSummary,
  TimestampMs, TypingNow, UnseenReactions, User, UserId, hue_from_hex,
};
use teamcraft_proto::synced_settings::{SettingWrite, SyncedSettings};
use teamcraft_proto::{
  AttachmentId, ClientMessageId, ConversationKind as ConversationKindProto, ConversationResponse, Id,
  InviteId, JoinPolicy, ListConversationMembersResponse, ListInvitesResponse, MessageId, SpaceResponse,
  SpaceRole, UserKind, UserSummary,
};
use teamcraft_proto::{BackgroundId, InviteMail, OrgBackgroundId, ScheduledMessageId};
use teamcraft_proto::{CategoryId, HistoryPolicy};

use teamcraft_proto::{DEFAULT_MAX_MENTIONS_PER_MESSAGE, DEFAULT_MAX_MENTIONS_WITHOUT_GROUP_MENTIONS};

use teamcraft_client_api::notify::{expanded_mentions, group_mention_reach};
use teamcraft_client_api::receipts::{ReadIndicator, seen_by};
use teamcraft_client_api::scheduled::ScheduledOverview;

use crate::account_data::AccountData;
use crate::client::ForwardScope;
use crate::client::history_gaps::{Gap, read_record as read_gaps_record};
use crate::client::older_history::{is_failure_current, older_history_record};
use crate::client::workspace_admin::StoredRoster;
use crate::clock::Clock;
use crate::command::history_jump_key;
pub use crate::command::{CommandPart, CoreCommand, RedactedText};
pub use crate::entry_tally::EntryNeed;
use crate::entry_tally::EntryTally;
use crate::error::CoreError;
use crate::group_mentions::{may_mention_groups, mentionable_groups, stored_rosters};
use crate::meeting_invitees::InviteeList;
use crate::people_names::shown_name;
use crate::read_position::ReadState;
use crate::records::{self, Draft};
use crate::store::{
  LocalStore, MessageContent, MessageEdge, MessageFilter, MessageMeta, StoreError, StoredMessage, Table,
  read_together,
};
use crate::unread_rule::MentionMemo;
/// Rows of the feed read at a time when its newest readable message is looked for from the end
/// ([`ChatBackend::last_activity`]).
const LAST_ACTIVITY_ROWS: usize = 16;

/// How many followed threads the threads list holds (#2647): the first page of `GET /threads`
/// (the server's default page size), not every thread. Threads whose root isn't on this device
/// yet don't count against it.
const FOLLOWED_THREADS_PAGE: usize = 50;

/// The holes of `conversation` and how the last request for one stands, given that of this run.
fn history_gaps_of(
  store: &impl LocalStore,
  conversation: ConversationId,
  maybe_request: Option<u64>,
) -> Result<(Vec<Gap>, OlderHistory), CoreError> {
  let Some(record) = read_gaps_record(store, conversation)? else {
    return Ok((Vec::new(), OlderHistory::Available));
  };
  let status = match maybe_request {
    None => OlderHistory::Available,
    Some(request) if record.answered != request => OlderHistory::Loading,
    Some(_) => match record.maybe_failed_in {
      Some(failed_in) if is_failure_current(store, failed_in)? => OlderHistory::Failed,
      _ => OlderHistory::Available,
    },
  };
  Ok((record.gaps, status))
}

/// The next request number of a conversation: past the last one, and past the clock's milliseconds
/// so that it differs from those of earlier runs, whose answers are in the store.
fn next_request(
  requests: &RefCell<HashMap<ConversationId, u64>>,
  conversation: ConversationId,
  now: u64,
) -> u64 {
  let mut requests = requests.borrow_mut();
  let last = requests.entry(conversation).or_default();
  *last = now.max(*last + 1);
  *last
}

/// How the reading back through `conversation` stands, given the last request of this run.
fn older_history_of(
  store: &impl LocalStore,
  conversation: ConversationId,
  maybe_request: Option<u64>,
) -> Result<OlderHistory, CoreError> {
  let maybe_record = older_history_record(store, conversation)?;
  let is_beginning = maybe_record.is_some_and(|record| record.is_at_beginning());
  let Some(request) = maybe_request else {
    // Nothing is on its way, and how an earlier run's request ended is no matter now.
    return Ok(if is_beginning {
      OlderHistory::Complete
    } else {
      OlderHistory::Available
    });
  };
  let Some(record) = maybe_record.filter(|record| record.answered == request) else {
    return Ok(OlderHistory::Loading);
  };
  if let Some(failed_in) = record.maybe_failed_in
    && is_failure_current(store, failed_in)?
  {
    return Ok(OlderHistory::Failed);
  }
  Ok(if is_beginning {
    OlderHistory::Complete
  } else {
    OlderHistory::Available
  })
}

pub struct CoreChatBackend<S> {
  store: S,
  me: UserId,
  clock: Box<dyn Clock>,
  commands: Rc<RefCell<Vec<CoreCommand>>>,
  /// Who types where; shared with the client when [`Self::with_typing`] was given its state.
  typing: crate::TypingState,
  /// Who has which page of the notes open; shared with the client when
  /// [`Self::with_canvas_presence`] was given it.
  canvas_presence: crate::CanvasPresenceState,
  /// File transfers in flight; shared with the client when [`Self::with_transfers`] was given them.
  transfers: crate::transfers::Transfers,
  /// When reads last asked the server for something, so the UI's repeated reads don't flood it.
  pub(crate) requests: RefCell<crate::ui_people::RequestLog>,
  /// Whether a message mentions the user, per message and edit, under the rules it was decided by.
  pub(crate) mentions: RefCell<MentionMemo>,
  /// The activity feed's entries per conversation, kept while it doesn't change.
  pub(crate) activity: RefCell<HashMap<ConversationId, crate::ui_activity::KeptActivity>>,
  /// The user's own messages per conversation, kept while it doesn't change (#1220).
  pub(crate) sent: RefCell<HashMap<ConversationId, crate::ui_drafts::KeptSent>>,
  /// Each space's members as a set, kept while its stored member list doesn't change (#701).
  pub(crate) space_members_kept: RefCell<HashMap<SpaceId, crate::space_dms::KeptMembers>>,
  /// The Files view's page last read, kept while no message with files changes (#1509).
  pub(crate) files_page_kept: RefCell<Option<crate::ui_files_page::KeptFilesPage>>,
  /// The Files search's ranked hits, kept while no message with files changes (#2513).
  pub(crate) files_search_kept: RefCell<Option<crate::ui_files_page::KeptSearch>>,
  /// Tallies counted and not kept yet ([`Self::flush_entry_tallies`]).
  entry_tallies: RefCell<BTreeMap<ConversationId, EntryTally>>,
  /// Who writes the tallies instead of this backend ([`Self::with_tally_keeper`]).
  maybe_tally_keeper: Option<TallyKeeper>,
  /// What the snapshot's entries count ([`Self::with_entry_need`]).
  entry_need: EntryNeed,
  /// The unread rows of conversations whose counts follow the store's journal of writes
  /// ([`EntryNeed::Unread`]): a change costs a read of what it changed (issue #1466).
  live_unread: RefCell<HashMap<ConversationId, LiveUnread>>,
  /// Scans of unread counts the chat list advances a step at a time between its slices
  /// ([`Self::advance_unread_scan`], issue #2477).
  unread_scans: RefCell<HashMap<ConversationId, SteppedScan>>,
  /// Whether this backend already asked for the default calendar (§4.1): once per backend, since
  /// the calendar screens read the calendars on every render and a refused request must not
  /// repeat at render speed.
  has_asked_default_calendar: std::cell::Cell<bool>,
  /// When the tallies of followed counts were last handed to the store.
  followed_kept_at: std::cell::Cell<Option<TimestampMs>>,
  /// The feed rows of the conversations read last, kept while their messages don't change.
  feeds: RefCell<Vec<(ConversationId, FeedView)>>,
  /// What paging an indexed feed needs of the conversations read last, kept likewise.
  layouts: RefCell<Vec<(ConversationId, Rc<FeedLayout>)>>,
  /// The last request for older history per conversation since this backend started.
  older_requests: RefCell<HashMap<ConversationId, u64>>,
  /// The last request for a hole's history per conversation since this backend started.
  gap_requests: RefCell<HashMap<ConversationId, u64>>,
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) search: RefCell<crate::ui_search::UiSearchState>,
  /// What every entry of a chat list slice reads alike, while one runs ([`Self::with_pass_memo`]).
  pass_memo: RefCell<Option<PassMemo>>,
  /// The server's counts of every conversation, while a chat list slice or a full snapshot read
  /// runs ([`Self::with_count_hints`]).
  count_hints: RefCell<Option<Rc<crate::count_hint::KnownHints>>>,
}

/// How much of a conversation an entry carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryDetail {
  /// All of it (the desktop's sidebar, a conversation's header).
  Full,
  /// What the mobile apps' chat lists show (issue #1819): no channel's member list and no
  /// bookmarks, a record each per conversation that the list never shows. A direct message keeps
  /// its members, which name it.
  List,
}

/// What the entries of a chat list slice read alike, read once for the slice (issue #1819): the
/// import account, the spaces, the few conversations with a catch-up mark, and the read states.
/// The last two are a scan of the store's key directory each; asked per conversation they were a
/// lookup each.
pub(crate) struct PassMemo {
  maybe_importer: Option<UserId>,
  spaces: BTreeMap<SpaceId, SpaceResponse>,
  catching_up: BTreeSet<ConversationId>,
  read_states: BTreeMap<ConversationId, ReadState>,
}

/// Puts back the memo that was there before [`CoreChatBackend::with_pass_memo`], also when the run
/// panicked: the read thread goes on, and a memo left behind would answer later reads.
struct MemoRestore<'a> {
  slot: &'a RefCell<Option<PassMemo>>,
  maybe_outer: Option<PassMemo>,
}

impl Drop for MemoRestore<'_> {
  fn drop(&mut self) {
    self.slot.replace(self.maybe_outer.take());
  }
}

impl<S: LocalStore> CoreChatBackend<S> {
  /// `store` is shared with the sync engine (e.g. an `Arc`); `me` is the signed-in user.
  pub fn new(store: S, me: UserId, clock: Box<dyn Clock>) -> Self {
    Self {
      store,
      me,
      clock,
      commands: Rc::new(RefCell::new(Vec::new())),
      typing: crate::TypingState::default(),
      canvas_presence: crate::CanvasPresenceState::default(),
      transfers: crate::transfers::Transfers::new(),
      requests: RefCell::default(),
      mentions: RefCell::default(),
      activity: RefCell::default(),
      sent: RefCell::default(),
      space_members_kept: RefCell::default(),
      files_page_kept: RefCell::default(),
      files_search_kept: RefCell::default(),
      entry_tallies: RefCell::default(),
      maybe_tally_keeper: None,
      entry_need: EntryNeed::Everything,
      live_unread: RefCell::default(),
      unread_scans: RefCell::default(),
      has_asked_default_calendar: std::cell::Cell::new(false),
      followed_kept_at: std::cell::Cell::new(None),
      feeds: RefCell::default(),
      layouts: RefCell::default(),
      older_requests: RefCell::default(),
      gap_requests: RefCell::default(),
      #[cfg(not(target_arch = "wasm32"))]
      search: RefCell::new(Default::default()),
      pass_memo: RefCell::new(None),
      count_hints: RefCell::new(None),
    }
  }

  /// Reads typing indicators from the client's state ([`crate::Client::typing_state`]).
  #[must_use]
  pub fn with_typing(mut self, typing: crate::TypingState) -> Self {
    self.typing = typing;
    self
  }

  /// Reads who has a page of the notes open from the client's state.
  pub fn with_canvas_presence(mut self, canvas_presence: crate::CanvasPresenceState) -> Self {
    self.canvas_presence = canvas_presence;
    self
  }

  /// What a snapshot's entries count. The mobile apps show no message count or last activity of
  /// the snapshot ([`EntryNeed::Unread`]): their counts then never read history older than the
  /// read position (issue #1466).
  #[must_use]
  pub fn with_entry_need(mut self, need: EntryNeed) -> Self {
    self.entry_need = need;
    self
  }

  /// Hands the tallies a flush would write to `keeper` instead ([`CountedTallies`]): a backend on
  /// a thread whose reads must not wait for the store's write lock never takes it (issue #1962).
  #[must_use]
  pub fn with_tally_keeper(mut self, keeper: TallyKeeper) -> Self {
    self.maybe_tally_keeper = Some(keeper);
    self
  }

  pub(crate) fn entry_need(&self) -> EntryNeed {
    self.entry_need
  }

  /// Reads the progress of file transfers from the client ([`crate::Client::transfers`]).
  #[must_use]
  pub fn with_transfers(mut self, transfers: crate::transfers::Transfers) -> Self {
    self.transfers = transfers;
    self
  }

  pub(crate) fn transfers(&self) -> &crate::transfers::Transfers {
    &self.transfers
  }

  /// Takes the queued commands (the sync task runs them).
  pub fn drain_commands(&self) -> Vec<CoreCommand> {
    std::mem::take(&mut *self.commands.borrow_mut())
  }

  /// The deactivated and deleted accounts this device knows: [`ChatBackend::users`] leaves them out
  /// of lists and pickers (issue #654), but they still name their old messages. The mobile apps
  /// read them next to the snapshot (issue #751).
  pub fn former_users(&self) -> Vec<User> {
    self
      .summaries()
      .values()
      .filter(|summary| summary.is_deactivated)
      .map(|summary| self.to_user(summary))
      .collect()
  }

  /// The user and the accounts among `ids` this device knows, former ones included: a feed draws
  /// names and the user's own messages with them before the snapshot is read. The user comes first.
  /// One record per author, not every user: the mobile feeds read this on every change (#1623), and
  /// a page has a few authors where a workspace has thousands of users (as `me()`, issue #1758).
  pub fn me_and_known_users(&self, ids: &BTreeSet<UserId>) -> (User, Vec<User>) {
    let known = ids
      .iter()
      .filter(|id| **id != self.me)
      .filter_map(|id| self.summary_of(*id))
      .map(|summary| self.to_user(&summary))
      .collect();
    (self.me(), known)
  }

  pub(crate) fn me_id(&self) -> UserId {
    self.me
  }

  pub(crate) fn now_ms(&self) -> i64 {
    self.clock.now_ms()
  }

  /// The import account of the verified workspace policy (e2ee.md §4.10).
  pub(crate) fn importer(&self) -> Option<UserId> {
    if let Some(memo) = self.pass_memo.borrow().as_ref() {
      return memo.maybe_importer;
    }
    crate::imported::importer(self.store_ref())
  }

  /// Runs `run` with `memo` answering what every entry reads alike. Only for reads within one look
  /// at the store: the memo doesn't follow writes.
  pub(crate) fn with_pass_memo<T>(&self, memo: PassMemo, run: impl FnOnce() -> T) -> T {
    let _restore = MemoRestore {
      slot: &self.pass_memo,
      maybe_outer: self.pass_memo.replace(Some(memo)),
    };
    run()
  }

  /// Runs `run` with `hints` answering for the server's counts instead of a lookup per entry. Only
  /// for reads within one look at the store, as [`Self::with_pass_memo`].
  pub(crate) fn with_count_hints<T>(
    &self,
    maybe_hints: Option<Rc<crate::count_hint::KnownHints>>,
    run: impl FnOnce() -> T,
  ) -> T {
    let maybe_outer = self.count_hints.replace(maybe_hints);
    let result = run();
    self.count_hints.replace(maybe_outer);
    result
  }

  /// The server's counts of every conversation from the store now, for
  /// [`Self::with_count_hints`]; none when they don't read (each entry then looks its own up).
  pub(crate) fn read_count_hints(&self) -> Option<Rc<crate::count_hint::KnownHints>> {
    crate::count_hint::KnownHints::read(&self.store)
      .inspect_err(|error| tracing::warn!(%error, "could not read the server's counts at once"))
      .ok()
      .map(Rc::new)
  }

  /// What every entry of a chat list slice reads alike, from the store now ([`PassMemo`]).
  pub(crate) fn read_pass_memo(&self) -> PassMemo {
    let spaces: Vec<SpaceResponse> = self.read(records::list_json(&self.store, Table::Spaces));
    PassMemo {
      maybe_importer: crate::imported::importer(&self.store),
      spaces: spaces.into_iter().map(|space| (space.id, space)).collect(),
      catching_up: self
        .keyed_by_conversation(Table::SyncState, crate::client::CATCHING_UP_PREFIX)
        .into_keys()
        .collect(),
      read_states: self.read(crate::read_position::all(&self.store)),
    }
  }

  /// The records of `table` keyed `{prefix}{conversation}`, by conversation; others are skipped.
  fn keyed_by_conversation(&self, table: Table, prefix: &str) -> BTreeMap<ConversationId, Vec<u8>> {
    let listed = self.read(self.store.list_prefix(table, prefix).map_err(CoreError::from));
    listed
      .into_iter()
      .filter_map(|(key, value)| Some((key.strip_prefix(prefix)?.parse().ok()?, value)))
      .collect()
  }

  /// Whether `conversation` has a catch-up under way.
  fn is_catching_up(&self, conversation: ConversationId) -> bool {
    if let Some(memo) = self.pass_memo.borrow().as_ref() {
      return memo.catching_up.contains(&conversation);
    }
    self.read(crate::client::is_catching_up(&self.store, conversation))
  }

  /// The read position of `conversation` ([`crate::read_position`]): the only one any count, line
  /// or activity entry reads.
  pub(crate) fn read_state(&self, conversation: ConversationId) -> ReadState {
    if let Some(memo) = self.pass_memo.borrow().as_ref() {
      return memo.read_states.get(&conversation).copied().unwrap_or_default();
    }
    self.read(crate::read_position::read_state(&self.store, conversation))
  }

  /// A space's record, as stored.
  pub fn space_record(&self, space: SpaceId) -> Option<SpaceResponse> {
    if let Some(memo) = self.pass_memo.borrow().as_ref() {
      return memo.spaces.get(&space).cloned();
    }
    self.read(records::get_json(&self.store, Table::Spaces, &space.to_string()))
  }

  pub(crate) fn store_ref(&self) -> &S {
    &self.store
  }

  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn queue_command(&self, command: CoreCommand) {
    self.command(command);
  }

  /// The user read `conversation` while the client is busy (a connect, issue #778): what the badge
  /// counts from moves in the store now, so it goes at once. The read position goes out, and an
  /// unread mark the user set clears, with the [`ChatBackend::mark_read`] the host runs once the
  /// client is free.
  pub fn show_read_now(&self, conversation: ConversationId) {
    let cleared = crate::read_position::mark_read_here(&self.store, conversation, None)
      .and_then(|through| crate::count_hint::note_read_here(&self.store, conversation, through));
    self.read(cleared);
  }

  pub(crate) fn command(&self, command: CoreCommand) {
    self.commands.borrow_mut().push(command);
  }

  /// Reads that fail (corrupt store) are logged and show as empty: the UI has no error channel here.
  pub(crate) fn read<T: Default>(&self, result: Result<T, CoreError>) -> T {
    result.unwrap_or_else(|error| {
      tracing::error!(%error, "local store read failed");
      T::default()
    })
  }

  /// The app language the user last used the calendar in, as the language of the mails the server
  /// writes for a meeting they schedule or change (#2574); English before any was kept.
  pub fn viewer_mail_language(&self) -> teamcraft_proto::MailLanguage {
    self.read(crate::calendar_store::viewer_language(&self.store))
  }

  /// The zone and language a calendar read was asked in: when one differs from what the store
  /// keeps, the engine keeps it. Reads only (issue #2643): the apps' read threads must not write,
  /// and the reminders a push-woken Android app reads did.
  fn note_calendar_viewer(&self, maybe_zone: Option<&str>, maybe_language: Option<&str>) {
    let maybe_zone = maybe_zone
      .filter(|zone| self.read(crate::calendar_store::is_new_viewer_zone(&self.store, zone)))
      .map(str::to_owned);
    let maybe_language = maybe_language
      .filter(|language| {
        self.read(crate::calendar_store::is_new_viewer_language(
          &self.store,
          language,
        ))
      })
      .map(str::to_owned);
    if maybe_zone.is_none() && maybe_language.is_none() {
      return;
    }
    self.command(CoreCommand::Calendar(Box::new(
      teamcraft_client_api::calendar::view::CalendarCommand::NoteViewer {
        maybe_zone,
        maybe_language,
      },
    )));
  }

  pub(crate) fn summaries(&self) -> BTreeMap<UserId, UserSummary> {
    let list: Vec<UserSummary> = self.read(records::list_json(&self.store, Table::Users));
    list.into_iter().map(|user| (user.id, user)).collect()
  }

  /// One user's summary, by its record (keyed by the user's ID): [`Self::summaries`] reads and
  /// decodes every user, and the chat list asked for one per direct message (issue #1758).
  pub(crate) fn summary_of(&self, user: UserId) -> Option<UserSummary> {
    self.read(records::get_json(&self.store, Table::Users, &user.to_string()))
  }

  /// The entries of the stored conversations `is_listed` picks, in the store's order. One pass
  /// reads the users, preferences and account data once and keeps the tallies it counted in one
  /// group at the end: per conversation, they cost a decrypt and a disk wait each (issue #1466).
  fn conversations_where(&self, is_listed: impl Fn(&ConversationResponse) -> bool) -> Vec<Conversation> {
    let listed = read_together(&self.store, || {
      Ok::<_, StoreError>(self.conversations_listed(&is_listed))
    });
    // Only beginning or ending the look can fail, which the reads inside would have too.
    listed.unwrap_or_else(|error| {
      tracing::error!(%error, "local store read failed");
      self.conversations_listed(&is_listed)
    })
  }

  fn conversations_listed(&self, is_listed: &impl Fn(&ConversationResponse) -> bool) -> Vec<Conversation> {
    let users = self.summaries();
    let preferences = self.mention_preferences();
    let account = self.account_data();
    let conversations = self
      .conversations_raw()
      .iter()
      .filter(|conversation| is_listed(conversation))
      .map(|conversation| {
        self.listed_conversation(conversation, &users, &preferences, &account, EntryDetail::Full)
      })
      .collect();
    self.flush_entry_tallies();
    conversations
  }

  pub(crate) fn conversations_raw(&self) -> Vec<ConversationResponse> {
    let mut conversations: Vec<ConversationResponse> =
      self.read(records::list_json(&self.store, Table::Conversations));
    // The encryption groups of calendars are no chats (docs/calendar.md §5.2): nothing in the UI
    // lists them.
    conversations.retain(|conversation| !conversation.kind.is_members_group());
    conversations
  }

  /// One conversation as stored: one record, where [`Self::conversations_raw`] decodes all of them
  /// (a find in the whole list ran on every read of a page of rows, issue #2397).
  pub(crate) fn conversation_raw(&self, conversation: ConversationId) -> Option<ConversationResponse> {
    self.read(records::get_json(
      &self.store,
      Table::Conversations,
      &conversation.to_string(),
    ))
  }

  pub(crate) fn members(&self, conversation: ConversationId) -> Vec<UserId> {
    let maybe: Option<ListConversationMembersResponse> = self.read(records::get_json(
      &self.store,
      Table::Members,
      &conversation.to_string(),
    ));
    maybe
      .map(|list| list.members.into_iter().map(|member| member.user.id).collect())
      .unwrap_or_default()
  }

  /// The members of a conversation whose receipts show as ticks (a DM, #635); `None` elsewhere.
  pub(crate) fn tick_members(&self, conversation: ConversationId) -> Option<Vec<UserId>> {
    let response = self.conversation_raw(conversation)?;
    (ReadIndicator::of(view_kind(&response)) == ReadIndicator::Ticks).then(|| self.members(conversation))
  }

  /// How far every other member has the conversation on a device (delivered ticks, issue #598).
  pub(crate) fn delivered_up_to(&self, conversation: ConversationId) -> Option<MessageId> {
    self.read(crate::read_state::delivered_to_others(&self.store, conversation))
  }

  /// How far each other member read, as far as this device heard (gateway events and
  /// [`CoreCommand::RefreshReadReceipts`]).
  pub(crate) fn read_receipts(&self, conversation: ConversationId) -> Vec<(UserId, MessageId)> {
    self
      .read(crate::read_state::read_receipts(&self.store, conversation))
      .into_iter()
      .collect()
  }

  /// The account data as stored (marks, drafts); the default when it doesn't read.
  pub(crate) fn account_data(&self) -> AccountData {
    self.read(crate::client::stored_account_data(&self.store))
  }

  /// `@username` mentions of conversation members in a message body.
  /// A text message as a send seals it: `@username` and the groups it may mention here expanded
  /// to the people they notify, the group handles recorded inside the ciphertext for receivers.
  pub(crate) fn text_mentioning(
    &self,
    conversation: ConversationId,
    body: &str,
    mut meta: MessageMeta,
  ) -> MessageContent {
    meta.custom_emoji = self
      .read(crate::custom_emoji::stored_set(&self.store))
      .refs_in(body)
      .into_boxed_slice();
    if !body.contains('@') {
      meta.group_mentions = Vec::new();
      return MessageContent::Text {
        body: body.to_owned(),
        mentions: Vec::new(),
        meta,
      };
    }
    let direct = self.mentions_in(conversation, body);
    let may_mention = self.may_mention_groups_in(conversation);
    let reach = group_mention_reach(body, &self.mentionable_groups_in(conversation, may_mention));
    let cap = mention_cap(may_mention);
    meta.group_mentions = reach.handles.clone();
    MessageContent::Text {
      body: body.to_owned(),
      mentions: expanded_mentions(direct, &reach, cap),
      meta,
    }
  }

  /// How many people a message in the conversation may name ([`mention_cap`]).
  pub(crate) fn mention_cap_in(&self, conversation: ConversationId) -> usize {
    mention_cap(self.may_mention_groups_in(conversation))
  }

  fn may_mention_groups_in(&self, conversation: ConversationId) -> bool {
    let maybe_response: Option<ConversationResponse> = self.read(records::get_json(
      &self.store,
      Table::Conversations,
      &conversation.to_string(),
    ));
    maybe_response.as_ref().is_some_and(may_mention_groups)
  }

  fn mentionable_groups_in(&self, conversation: ConversationId, may_mention: bool) -> Vec<MentionableGroup> {
    if !may_mention {
      return Vec::new();
    }
    let rosters = self.read(stored_rosters(&self.store));
    let members: BTreeSet<UserId> = self.members(conversation).into_iter().collect();
    mentionable_groups(&rosters, &members, self.me, true)
  }

  pub(crate) fn mentions_in(&self, conversation: ConversationId, body: &str) -> Vec<UserId> {
    // Most messages mention nobody: sending them reads neither the user directory nor the members.
    if !body.contains('@') {
      return Vec::new();
    }
    let users = self.summaries();
    let members = self.members(conversation);
    let mut mentions: Vec<UserId> = body
      .split(|character: char| {
        character.is_whitespace() || matches!(character, ',' | '.' | ':' | ';' | '!' | '?')
      })
      .filter_map(|word| word.strip_prefix('@'))
      .filter_map(|name| {
        members.iter().copied().find(|member| {
          users
            .get(member)
            .and_then(|summary| summary.maybe_username.as_deref())
            .is_some_and(|username| username.eq_ignore_ascii_case(name))
        })
      })
      .collect();
    mentions.sort();
    mentions.dedup();
    mentions
  }

  /// Writes a message to the outbox; returns its ID (or `None` if the store failed, logged).
  pub(crate) fn enqueue(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    content: MessageContent,
  ) -> Option<ClientMessageId> {
    self.enqueue_as(conversation, maybe_thread, content, None)
  }

  /// [`Self::enqueue`] under the ID the UI picked and already shows the row by (issue #778). A
  /// message of that ID that is stored already (the same action twice, a retry after a lost answer)
  /// is not written again: it may be sent or confirmed by now.
  pub(crate) fn enqueue_as(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    content: MessageContent,
    maybe_id: Option<ClientMessageId>,
  ) -> Option<ClientMessageId> {
    let draft = Draft {
      conversation_id: conversation,
      maybe_thread_id: maybe_thread,
      content,
    };
    let written = match maybe_id {
      Some(id) => match self.store.message(conversation, id) {
        Ok(Some(_)) => return Some(id),
        Ok(None) => {
          records::enqueue_message_as(&self.store, self.me, self.clock.now_ms(), draft, id).map(|()| id)
        },
        Err(error) => Err(CoreError::from(error)),
      },
      None => records::enqueue_message(&self.store, self.me, self.clock.now_ms(), draft),
    };
    match written {
      Ok(id) => {
        self.command(CoreCommand::FlushOutbox);
        Some(id)
      },
      Err(error) => {
        tracing::error!(%error, "could not write message to the outbox");
        None
      },
    }
  }
}

impl<S: LocalStore> ChatBackend for CoreChatBackend<S> {
  fn me(&self) -> User {
    self
      .summary_of(self.me)
      .map(|summary| self.to_user(&summary))
      .unwrap_or_else(|| User {
        id: self.me,
        username: String::new(),
        display_name: String::new(),
        presence: PresenceStatus::Online,
        maybe_custom_status: self.custom_status_of(self.me),
        avatar_hue: hue(self.me),
        is_guest: false,
        is_bot: false,
        maybe_organization: None,
        is_deactivated: false,
        is_deleted: false,
        device_setup: DeviceSetup::HasDevices,
        maybe_email: None,
      })
  }

  fn user(&self, id: UserId) -> Option<User> {
    self.summary_of(id).map(|summary| self.to_user(&summary))
  }

  fn users(&self) -> Vec<User> {
    self
      .summaries()
      .values()
      .filter(|summary| !summary.is_deactivated)
      .map(|summary| self.to_user(summary))
      .collect()
  }

  fn search_people(&self, query: &str) -> Vec<User> {
    self.ui_search_people(query)
  }

  fn spaces(&self) -> Vec<Space> {
    let spaces: Vec<SpaceResponse> = self.read(records::list_json(&self.store, Table::Spaces));
    // A channel moved into a space keeps its members, who may not belong to the space itself.
    let conversations = self.conversations_raw();
    let spaces: Vec<SpaceResponse> = spaces
      .into_iter()
      .filter(|space| space.maybe_my_role.is_some() || has_channel_in(&conversations, space.id))
      .collect();
    let ids: Vec<SpaceId> = spaces.iter().map(|space| space.id).collect();
    let mut direct = self.space_direct_conversations_of(&ids, &conversations);
    spaces
      .into_iter()
      .map(|space| Space {
        id: space.id,
        name: space.name,
        hue: space
          .maybe_color
          .as_deref()
          .and_then(hue_from_hex)
          .unwrap_or_else(|| hue(space.id)),
        maybe_color: space.maybe_color,
        maybe_image_version: space.maybe_image.map(|image| image.version),
        unread_count: 0,
        mention_count: 0,
        maybe_description: space.maybe_description,
        member_count: space.member_count,
        join_policy: space.join_policy,
        can_add_members: space.can_add_members,
        can_invite_guests: space.can_invite_guests,
        can_manage_space: space.can_manage_space,
        can_delete_space: space.can_delete_space,
        deleted_channel_count: space.deleted_channel_count,
        // An older server leaves the hint out (taken as allowed); its guests still create nothing.
        can_create_channels: space.can_create_channels && space.maybe_my_role != Some(SpaceRole::Guest),
        maybe_my_role: space.maybe_my_role.clone(),
        direct_conversations: direct.remove(&space.id).unwrap_or_default(),
      })
      .collect()
  }

  fn space_conversations(&self, space: SpaceId) -> Vec<Conversation> {
    self.conversations_where(|conversation| conversation.maybe_space_id == Some(space))
  }

  fn direct_conversations(&self) -> Vec<Conversation> {
    self.conversations_where(|conversation| {
      matches!(
        conversation.kind,
        ConversationKindProto::Dm | ConversationKindProto::Group
      )
    })
  }

  fn meeting_conversations(&self) -> Vec<Conversation> {
    self.conversations_where(|conversation| conversation.kind == ConversationKindProto::Meeting)
  }

  fn conversation(&self, id: ConversationId) -> Option<Conversation> {
    let users = self.summaries();
    let preferences = self.mention_preferences();
    self
      .conversation_raw(id)
      .map(|conversation| self.to_conversation(&conversation, &users, &preferences))
  }

  fn undecrypted_count(&self, conversation: ConversationId) -> usize {
    // Parked under "<conversation>/<client message ID>" (`client::messaging`); the keys suffice.
    let prefix = format!("{conversation}/");
    self
      .read(
        self
          .store
          .list_prefix(Table::Undecrypted, &prefix)
          .map_err(CoreError::from),
      )
      .len()
  }

  /// The rows of the feed, as [`Self::message_page`] pages them.
  fn message_count(&self, conversation: ConversationId) -> usize {
    if self.store.indexes_feed() {
      return self.feed_layout(conversation).len();
    }
    let mut count = 0;
    self.with_feed(conversation, &mut |_, view| count = view.rows.len());
    count
  }

  /// A store that indexes the feed is read from its end, a few rows at a time, up to the first
  /// readable one (issue #1790): its rows are the top-level messages neither hidden nor deleted, in
  /// server order, which is the order they were sent in up to the senders' clocks. The newest time
  /// among the rows read counts, so a clock a little off within them doesn't matter.
  fn last_activity(&self, conversation: ConversationId) -> Option<TimestampMs> {
    if self.store.indexes_feed() {
      let mut end = self.read(self.store.feed_len(conversation).map_err(CoreError::from));
      while end > 0 {
        let start = end.saturating_sub(LAST_ACTIVITY_ROWS);
        let rows = self.read(
          self
            .store
            .feed_rows(conversation, start, end - start)
            .map_err(CoreError::from),
        );
        if rows.is_empty() {
          return None;
        }
        let maybe_newest = rows
          .iter()
          .filter(|message| message.maybe_unreadable.is_none())
          .map(|message| message.sent_at_ms)
          .max();
        if maybe_newest.is_some() {
          return maybe_newest;
        }
        end = start;
      }
      return None;
    }
    self
      .read(
        self
          .store
          .messages(conversation, MessageFilter::TopLevel)
          .map_err(CoreError::from),
      )
      .iter()
      .filter(|message| !is_deleted(message) && message.maybe_unreadable.is_none())
      .map(|message| message.sent_at_ms)
      .max()
  }

  fn messages(&self, conversation: ConversationId, start: usize, len: usize) -> Vec<Message> {
    self.message_page(conversation, start, len).1
  }

  /// One read of the conversation for the count and the page.
  /// The conversation is lent, not copied: the feed asks again on every change of the open
  /// conversation, and a log channel changes all the time (issue #1000).
  fn message_page(&self, conversation: ConversationId, start: usize, len: usize) -> (usize, Vec<Message>) {
    let _step = crate::timing::step("message_page_read");
    if self.store.indexes_feed() {
      return self.indexed_page(conversation, start, len);
    }
    let mut answer = (0, Vec::new());
    let maybe_importer = self.importer();
    self.with_feed(conversation, &mut |all, view| {
      let end = start.saturating_add(len).min(view.rows.len());
      let rows = &view.rows[start.min(end)..end];
      let relations = view.relations(all, rows, maybe_importer);
      let page = rows
        .iter()
        .map(|&at| self.to_message_among(&all[at], &relations))
        .collect();
      answer = (view.rows.len(), page);
    });
    answer
  }

  /// A store that indexes the feed reads the root by its ID, the thread's messages through its
  /// index of them and their reactions and replies through its indexes (issue #1790), not the
  /// whole conversation.
  fn thread(&self, conversation: ConversationId, thread: ThreadId) -> Vec<Message> {
    let root_id = MessageId::from_snowflake(thread.snowflake());
    if self.store.indexes_feed() {
      let maybe_root = self.read(
        self
          .store
          .message_by_server_id(conversation, root_id)
          .map_err(CoreError::from),
      );
      let replies = self.read(
        self
          .store
          .messages(conversation, MessageFilter::Thread(thread))
          .map_err(CoreError::from),
      );
      let rows: Vec<StoredMessage> = maybe_root
        .into_iter()
        .chain(
          replies
            .into_iter()
            .filter(|message| !message.is_hidden() && !is_deleted(message)),
        )
        .collect();
      return self.with_indexed_relations(conversation, &rows, self.importer());
    }
    let mut rows = Vec::new();
    self.with_all_messages(conversation, &mut |all| {
      let root = all
        .iter()
        .filter(|message| message.maybe_server_id == Some(root_id));
      let replies = all.iter().filter(|message| {
        message.maybe_thread_id == Some(thread) && !message.is_hidden() && !is_deleted(message)
      });
      let relations = Relations::of(all, self.importer());
      rows = root
        .chain(replies)
        .map(|message| self.to_message_among(message, &relations))
        .collect();
    });
    rows
  }

  /// The first page of the followed threads, most recently active first (#2647), like the first
  /// page of `GET /threads`: the kept records ([`crate::thread_read`]) with the counts to show,
  /// and each thread's messages from the store. One whose root isn't on this device is left out.
  fn followed_threads(&self) -> Vec<ThreadSummary> {
    let followed = self.read(crate::thread_read::followed(&self.store));
    followed
      .iter()
      .filter_map(|record| {
        let (unread_count, mention_count) = record.shown_counts();
        ThreadSummary::from_thread(
          record.conversation_id,
          ThreadRowCounts {
            reply_count: record.reply_count,
            unread_count,
            mention_count,
          },
          &self.thread(record.conversation_id, record.thread_id),
        )
      })
      .take(FOLLOWED_THREADS_PAGE)
      .collect()
  }

  fn mentionable_groups(&self, conversation: ConversationId) -> Vec<MentionableGroup> {
    let may_mention = self.may_mention_groups_in(conversation);
    self.mentionable_groups_in(conversation, may_mention)
  }

  fn post_message(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, body: &str) {
    let content = self.text_mentioning(conversation, body, MessageMeta::default());
    self.enqueue(conversation, maybe_thread, content);
  }

  fn toggle_reaction(&self, conversation: ConversationId, message: MessageId, emoji: &str) {
    // The message by its ID and its reactions through the store's index (issue #1757), not the
    // whole conversation per tap.
    let Some(target) = self.find_stored(conversation, message) else {
      return;
    };
    let reactions = self.read(
      self
        .store
        .reactions_to(conversation, &[target.client_message_id])
        .map_err(CoreError::from),
    );
    let is_reacted = reactions_of(target.client_message_id, &reactions, self.me)
      .iter()
      .any(|reaction| reaction.emoji == emoji && reaction.reacted_by_me);
    // A custom emoji's `:shortcode:` names its picture too (issue #207).
    let maybe_custom = teamcraft_client_api::custom_emoji::token_shortcode(emoji).and_then(|shortcode| {
      self
        .read(crate::custom_emoji::stored_set(&self.store))
        .by_shortcode(shortcode)
        .map(teamcraft_client_api::custom_emoji::CustomEmoji::reference)
    });
    let content = MessageContent::Reaction {
      target: target.client_message_id,
      emoji: emoji.to_string(),
      is_added: !is_reacted,
      maybe_custom,
    };
    self.enqueue(conversation, None, content);
  }

  fn mark_read(&self, conversation: ConversationId) {
    self.command(CoreCommand::MarkRead { conversation });
  }

  fn mark_read_notified(&self, conversation: ConversationId, message: MessageId) {
    self.command(CoreCommand::MarkReadNotified {
      conversation,
      message,
    });
  }

  fn mark_read_through(&self, conversation: ConversationId, message: MessageId) {
    self.command(CoreCommand::MarkReadThrough {
      conversation,
      message,
    });
  }

  fn mark_thread_read(&self, conversation: ConversationId, thread: ThreadId) {
    // The server takes a reply of the thread, not the root; the newest one stored is the furthest
    // this device has seen. Only the thread is read (issue #1790).
    let maybe_latest = self
      .read(
        self
          .store
          .messages(conversation, MessageFilter::Thread(thread))
          .map_err(CoreError::from),
      )
      .into_iter()
      .filter(|stored| matches!(stored.content, MessageContent::Text { .. }))
      .filter_map(|stored| stored.maybe_server_id)
      .max();
    if let Some(message) = maybe_latest {
      self.command(CoreCommand::MarkThreadRead {
        conversation,
        thread,
        message,
      });
    }
  }

  fn set_favorite(&self, conversation: ConversationId, is_favorite: bool) {
    self.command(CoreCommand::SetFavorite {
      conversation,
      is_favorite,
    });
  }

  fn set_presence(&self, presence: PresenceStatus) {
    self.set_presence_until(presence, None);
  }

  fn set_presence_until(&self, presence: PresenceStatus, maybe_until: Option<TimestampMs>) {
    self.command(CoreCommand::SetPresence {
      presence,
      maybe_until,
    });
  }

  fn presence_policy(&self) -> teamcraft_proto::PresencePolicy {
    self.verified_policy().presence
  }

  fn screen_share_policy(&self) -> teamcraft_proto::ScreenSharePolicy {
    self.verified_policy().screen_share
  }

  fn voice_message_policy(&self) -> teamcraft_proto::VoiceMessagePolicy {
    self.verified_policy().voice_messages
  }

  fn call_recording_policy(&self) -> teamcraft_proto::CallRecordingPolicy {
    self.verified_policy().call_recording
  }

  fn legal_hold(&self, conversation: ConversationId) -> Option<teamcraft_proto::LegalHold> {
    // Its own hold or a held person's (issue #2135), as every app decides it.
    crate::workspace::legal_hold_of_conversation(&self.store, conversation)
  }

  fn set_custom_status(&self, maybe_status: Option<CustomStatus>) {
    self.command(CoreCommand::SetCustomStatus { maybe_status });
  }

  fn set_saved(&self, conversation: ConversationId, message: MessageId, is_saved: bool) {
    self.ui_set_saved(conversation, message, is_saved);
  }

  fn mark_voice_played(&self, conversation: ConversationId, message: MessageId) {
    self.ui_mark_voice_played(conversation, message);
  }

  fn saved_items(&self) -> Vec<SavedItem> {
    self.ui_saved_items()
  }

  fn background_images(&self) -> Vec<BackgroundImageInfo> {
    self
      .read(crate::client::stored_account_data(&self.store))
      .backgrounds()
      .into_iter()
      .map(|(id, entry)| BackgroundImageInfo {
        id,
        name: entry.name.clone(),
        size_bytes: entry.size_bytes,
      })
      .collect()
  }

  fn add_background_image(&self, name: &str, picture: Vec<u8>) {
    self.command(CoreCommand::AddBackground {
      name: name.to_string(),
      picture,
    });
  }

  fn delete_background_image(&self, id: BackgroundId) {
    self.command(CoreCommand::DeleteBackground { id });
  }

  fn org_backgrounds(&self) -> OrgBackgrounds {
    let state: crate::workspace::WorkspaceState = self.read(
      crate::records::get_json(
        &self.store,
        crate::store::Table::Workspace,
        crate::client::WORKSPACE_KEY,
      )
      .map(Option::unwrap_or_default),
    );
    let policy = state.policy.call_backgrounds;
    let is_guest = self.me().is_guest;
    OrgBackgrounds {
      applies_to_me: !(is_guest && policy.guests_exempt),
      mode: policy.mode,
      guests_exempt: policy.guests_exempt,
      images: policy
        .images
        .into_iter()
        .map(|image| OrgBackgroundInfo {
          id: image.id,
          name: image.name,
        })
        .collect(),
      maybe_default: policy.maybe_default,
    }
  }

  fn add_org_background(&self, name: &str, picture: Vec<u8>) {
    self.command(CoreCommand::AddOrgBackground {
      name: name.to_string(),
      picture,
    });
  }

  fn delete_org_background(&self, id: OrgBackgroundId) {
    self.command(CoreCommand::DeleteOrgBackground { id });
  }

  fn set_org_background_rule(&self, rule: OrgBackgroundRule) {
    self.command(CoreCommand::SetOrgBackgroundRule { rule });
  }

  fn org_recovery_overview(&self) -> Option<teamcraft_proto::org_recovery_overview::OrgRecoveryOverview> {
    self.read(crate::client::org_recovery_overview(&self.store))
  }

  fn identity_reset_overview(&self) -> teamcraft_proto::identity_reset_overview::IdentityResetOverview {
    self.read(crate::client::identity_reset_overview(&self.store))
  }

  fn custom_emoji(&self) -> teamcraft_client_api::custom_emoji::CustomEmojiSet {
    self.read(crate::custom_emoji::stored_set(&self.store))
  }

  fn custom_emoji_picture(&self, sha256: teamcraft_proto::CustomEmojiHash) -> Option<Vec<u8>> {
    self.read(crate::custom_emoji::picture(&self.store, sha256))
  }

  fn want_custom_emoji(&self) {
    self.ui_want_custom_emoji();
  }

  fn add_custom_emoji(&self, shortcode: &str, picture: Vec<u8>) {
    self.command(CoreCommand::AddCustomEmoji {
      shortcode: shortcode.to_owned(),
      picture,
    });
  }

  fn rename_custom_emoji(&self, id: teamcraft_proto::CustomEmojiId, shortcode: &str) {
    self.command(CoreCommand::RenameCustomEmoji {
      id,
      shortcode: shortcode.to_owned(),
    });
  }

  fn delete_custom_emoji(&self, id: teamcraft_proto::CustomEmojiId) {
    self.command(CoreCommand::DeleteCustomEmoji { id });
  }

  fn sticker_packs(&self) -> teamcraft_proto::StickerSet {
    self.read(crate::stickers::stored_set(&self.store))
  }

  fn sticker_picture(&self, sha256: teamcraft_proto::CustomEmojiHash) -> Option<Vec<u8>> {
    self.read(crate::stickers::picture(&self.store, sha256))
  }

  fn want_sticker_packs(&self) {
    self.ui_want_sticker_packs();
  }

  fn post_sticker(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    sticker: teamcraft_proto::StickerRef,
    fallback: String,
  ) {
    self.ui_post_sticker(conversation, maybe_thread, sticker, fallback);
  }

  fn create_sticker_pack(&self, name: &str) {
    self.command(CoreCommand::CreateStickerPack {
      name: name.to_owned(),
    });
  }

  fn add_sticker(&self, pack: teamcraft_proto::StickerPackKey, name: &str, alt: &str, picture: Vec<u8>) {
    self.command(CoreCommand::AddSticker {
      pack,
      name: name.to_owned(),
      alt: alt.to_owned(),
      picture,
    });
  }

  fn change_sticker_pack(
    &self,
    pack: teamcraft_proto::StickerPackKey,
    change: teamcraft_proto::StickerPackChange,
  ) {
    self.command(CoreCommand::ChangeStickerPack { pack, change });
  }

  fn delete_sticker_pack(&self, pack: teamcraft_proto::StickerPackKey) {
    self.command(CoreCommand::DeleteStickerPack { pack });
  }

  fn draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) -> Option<String> {
    self.ui_draft(conversation, maybe_thread)
  }

  fn set_draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, body: &str) {
    self.command(CoreCommand::SetDraft {
      conversation,
      maybe_thread,
      body: body.to_string(),
    });
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn update_composer_link(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, body: &str) {
    self.ui_update_composer_link(conversation, maybe_thread, body);
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn composer_link_preview(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
  ) -> teamcraft_client_api::actions::ComposerLinkPreview {
    self.ui_composer_link_preview(conversation, maybe_thread)
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn remove_composer_link_preview(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) {
    self.ui_remove_composer_link_preview(conversation, maybe_thread);
  }

  fn draft_reply(&self, conversation: ConversationId) -> Option<teamcraft_client_api::actions::ReplyPreview> {
    self.ui_draft_reply(conversation)
  }

  fn set_draft_reply(
    &self,
    conversation: ConversationId,
    maybe_reply: Option<teamcraft_client_api::drafts::DraftReply>,
  ) {
    self.ui_set_draft_reply(conversation, maybe_reply);
  }

  fn attach_draft_files(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    files: Vec<teamcraft_client_api::actions::OutgoingFile>,
    travel: teamcraft_client_api::drafts::DraftFileTravel,
  ) {
    self.ui_attach_draft_files(conversation, maybe_thread, files, travel);
  }

  fn draft_files(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
  ) -> Vec<teamcraft_client_api::drafts::DraftFileItem> {
    self.ui_draft_files(conversation, maybe_thread)
  }

  fn remove_draft_file(&self, conversation: ConversationId, _maybe_thread: Option<ThreadId>, id: &str) {
    self.ui_remove_draft_file(conversation, id);
  }

  fn calendar_mark(&self) -> u64 {
    self.read(crate::read_state::marks(&self.store)).calendars
  }

  fn calendar_reminders_mark(&self) -> u64 {
    self
      .read(crate::read_state::marks(&self.store))
      .calendar_reminders
  }

  fn calendars(&self) -> Vec<teamcraft_client_api::calendar::view::CalendarView> {
    let calendars = self.read(crate::calendar_store::calendar_views(&self.store, self.me));
    if !calendars.iter().any(|calendar| calendar.is_default) && !self.has_asked_default_calendar.replace(true)
    {
      // The first look at the calendars makes the default one (docs/calendar.md §4.1); asked once
      // per backend (a failure shows, and the next start asks again).
      self.command(CoreCommand::Calendar(Box::new(
        teamcraft_client_api::calendar::view::CalendarCommand::EnsureDefault,
      )));
    }
    calendars
  }

  fn calendar_range(
    &self,
    query: &teamcraft_client_api::calendar::view::RangeQuery,
  ) -> teamcraft_client_api::calendar::view::CalendarRange {
    self.note_calendar_viewer(query.maybe_zone.as_deref(), query.maybe_language.as_deref());
    let mut range = self.read(crate::calendar_store::range(
      &self.store,
      query,
      self.clock.now_ms(),
    ));
    // The meetings without an entry of the user's (invitations, docs/calendar.md §6.1).
    let meetings = self.read(crate::client::meeting_occurrences(
      &self.store,
      query,
      self.me().id,
    ));
    if !meetings.is_empty() {
      range.occurrences.extend(meetings);
      crate::calendar_store::lay_out(&mut range, query);
    }
    if range.is_loading_older {
      self.command(CoreCommand::Calendar(Box::new(
        teamcraft_client_api::calendar::view::CalendarCommand::LoadOlder {
          from_ms: query.from_ms,
        },
      )));
    }
    range
  }

  fn calendar_tasks(&self) -> Vec<teamcraft_client_api::calendar::view::OccurrenceView> {
    self.read(crate::calendar_store::tasks(&self.store))
  }

  fn calendar_entry(
    &self,
    entry: &teamcraft_client_api::calendar::view::EntryRef,
  ) -> Option<teamcraft_client_api::calendar::view::EntryDetailsView> {
    self.read(crate::calendar_store::entry_details(&self.store, entry))
  }

  fn personal_calendar_settings(&self) -> teamcraft_client_api::calendar::settings::CalendarSettings {
    crate::calendar_store::settings(&self.read(crate::client::stored_account_data(&self.store)))
  }

  fn calendar_conflicts(&self) -> Vec<teamcraft_client_api::calendar::view::ConflictNotice> {
    self.read(crate::calendar_store::conflict_notices(&self.store))
  }

  fn calendar_change_notices(&self) -> Vec<teamcraft_client_api::calendar::view::CalendarChangeNotice> {
    self.read(crate::calendar_store::change_notices(&self.store))
  }

  fn space_pending_removals(&self, space: SpaceId) -> Vec<UserId> {
    self.read(crate::client::pending_space_member_removals_in(
      &self.store,
      space,
    ))
  }

  fn calendar_access_rules(&self) -> teamcraft_client_api::calendar::access::CalendarAccessRules {
    crate::workspace::calendar_access_rules(&self.store).unwrap_or_default()
  }

  fn next_calendar_reminders(
    &self,
    now_ms: TimestampMs,
    maybe_missed_since_ms: Option<TimestampMs>,
    maybe_zone: Option<&str>,
    max: u32,
  ) -> Vec<teamcraft_client_api::calendar::view::ReminderView> {
    self.note_calendar_viewer(maybe_zone, None);
    self.read(crate::calendar_store::next_reminders(
      &self.store,
      self.me,
      now_ms,
      maybe_missed_since_ms,
      maybe_zone,
      usize::try_from(max).unwrap_or(usize::MAX),
    ))
  }

  fn free_busy(
    &self,
    lookup: &teamcraft_client_api::calendar::busy::FreeBusyLookup,
  ) -> teamcraft_client_api::calendar::busy::FreeBusyView {
    let now_ms = self.clock.now_ms();
    let (view, is_due) = match crate::client::free_busy_view(&self.store, lookup, now_ms) {
      Ok(found) => found,
      Err(error) => {
        tracing::warn!(%error, "the free/busy answer couldn't be read");
        return teamcraft_client_api::calendar::busy::FreeBusyView::unavailable();
      },
    };
    if is_due {
      // The engine notes the question before it asks (issue #2643: the read threads never write),
      // and skips one a read queued again meanwhile.
      self.command(CoreCommand::Calendar(Box::new(
        teamcraft_client_api::calendar::view::CalendarCommand::LookUpFreeBusy {
          lookup: lookup.clone(),
        },
      )));
    }
    view
  }

  fn calendar_command(&self, command: teamcraft_client_api::calendar::view::CalendarCommand) {
    self.command(CoreCommand::Calendar(Box::new(command)));
  }

  fn reminder_overview(&self) -> teamcraft_client_api::reminders::ReminderOverview {
    self.ui_reminder_overview()
  }

  fn reminders_mark(&self) -> u64 {
    self.read(crate::read_state::marks(&self.store)).reminders
  }

  fn reminder_command(&self, command: teamcraft_client_api::reminders::ReminderCommand) {
    self.command(CoreCommand::Reminder(command));
  }

  fn scheduled_overview(&self) -> ScheduledOverview {
    self.ui_scheduled_overview()
  }

  fn schedule_message(&self, message: OutgoingMessage, due_at: TimestampMs) {
    self.command(CoreCommand::ScheduleMessage {
      message,
      due_at_ms: due_at,
    });
  }

  fn update_scheduled(&self, id: ScheduledMessageId, body: &str, due_at: TimestampMs) {
    self.command(CoreCommand::UpdateScheduled {
      id,
      body: body.to_owned(),
      due_at_ms: due_at,
    });
  }

  fn cancel_scheduled(&self, id: ScheduledMessageId) {
    self.command(CoreCommand::CancelScheduled { id });
  }

  fn send_scheduled_now(&self, id: ScheduledMessageId) {
    self.command(CoreCommand::SendScheduledNow { id });
  }

  fn send_bug_report(&self, report: teamcraft_client_api::bug_report::BugReport) {
    self.command(CoreCommand::QueueBugReport { report });
  }

  fn bug_report_recipients(&self) -> Vec<UserId> {
    self.read(crate::client::bug_reports::recipients(&self.store, self.me))
  }

  fn drafts(&self, maybe_space: Option<SpaceId>) -> Vec<teamcraft_client_api::drafts::DraftItem> {
    self.ui_drafts(maybe_space)
  }

  fn sent_messages(&self, maybe_space: Option<SpaceId>) -> Vec<teamcraft_client_api::drafts::SentItem> {
    self.ui_sent_messages(maybe_space)
  }

  fn send_message(&self, message: OutgoingMessage) {
    self.ui_send_message(message);
  }

  fn message_extras(&self, conversation: ConversationId, messages: &[MessageId]) -> Vec<MessageExtras> {
    self.ui_message_extras(conversation, messages)
  }

  fn edit_message(&self, conversation: ConversationId, message: MessageId, body: &str) {
    self.ui_edit_message(conversation, message, body);
  }

  fn delete_message(&self, conversation: ConversationId, message: MessageId) {
    self.ui_delete_message(conversation, message);
  }

  fn forward_message(&self, from: ConversationId, message: MessageId, to: ConversationId, comment: &str) {
    self.ui_forward_message(from, message, ForwardScope::Message, to, comment);
  }

  fn forward_attachment(
    &self,
    from: ConversationId,
    message: MessageId,
    attachment: AttachmentId,
    to: ConversationId,
    comment: &str,
  ) {
    self.ui_forward_message(from, message, ForwardScope::Attachment(attachment), to, comment);
  }

  fn set_pinned(&self, conversation: ConversationId, message: MessageId, is_pinned: bool) {
    self.ui_set_pinned(conversation, message, is_pinned);
  }

  fn pinned_messages(&self, conversation: ConversationId) -> Vec<Message> {
    self.ui_pinned_messages(conversation)
  }

  fn post_poll(&self, conversation: ConversationId, poll: teamcraft_client_api::polls::NewPoll) {
    self.ui_post_poll(conversation, poll);
  }

  fn vote_in_poll(&self, conversation: ConversationId, message: MessageId, choices: Vec<u32>) {
    self.ui_vote_in_poll(conversation, message, choices);
  }

  fn close_poll(&self, conversation: ConversationId, message: MessageId) {
    self.ui_close_poll(conversation, message);
  }

  fn permalink(&self, conversation: ConversationId, message: MessageId) -> Option<String> {
    self.ui_permalink(conversation, message)
  }

  fn resolve_permalink(&self, link: &str) -> Option<PermalinkTarget> {
    self.ui_resolve_permalink(link)
  }

  fn linked_message(&self, link: &str) -> Option<LinkedMessage> {
    Some(self.ui_linked_message(link))
  }

  fn activity(&self) -> teamcraft_client_api::activity::ActivityFeed {
    self.ui_activity()
  }

  fn mark_activity_read(&self) {
    self.ui_mark_activity_read();
  }

  fn last_seen(&self, user: UserId) -> Option<teamcraft_client_api::model::TimestampMs> {
    self.ui_last_seen(user)
  }

  fn privacy(&self) -> teamcraft_client_api::privacy::PrivacySettings {
    self.ui_privacy()
  }

  fn set_last_seen_visibility(&self, visibility: teamcraft_client_api::privacy::LastSeenVisibility) {
    self.command(CoreCommand::SetLastSeenVisibility { visibility });
  }

  fn call_history(&self) -> Vec<teamcraft_client_api::calls::CallHistoryItem> {
    self.ui_call_history()
  }

  fn refresh_call_history(&self) {
    self.ui_refresh_call_history();
  }

  fn list_load(
    &self,
    list: &teamcraft_client_api::list_load::LoadingList,
  ) -> teamcraft_client_api::list_load::ListLoad {
    self.ui_list_load(list)
  }

  fn retry_list(&self, list: &teamcraft_client_api::list_load::LoadingList) {
    self.ui_retry_list(list);
  }

  fn own_devices(&self) -> Vec<teamcraft_client_api::admin::DeviceInfo> {
    self.ui_own_devices()
  }

  fn refresh_own_devices(&self) {
    self.ui_refresh_own_devices();
  }

  fn revoke_own_device(&self, device: teamcraft_proto::DeviceId) {
    self.command(CoreCommand::RevokeOwnDevice { device });
  }

  fn rename_own_device(&self, device: teamcraft_proto::DeviceId, name: String) {
    self.command(CoreCommand::RenameOwnDevice { device, name });
  }

  fn test_push_own_device(&self, device: teamcraft_proto::DeviceId) {
    self.command(CoreCommand::TestPushOwnDevice { device });
  }

  fn mark_unread(&self, conversation: ConversationId, from: MessageId) {
    self.command(CoreCommand::MarkUnread { conversation, from });
  }

  fn first_unread(&self, conversation: ConversationId) -> Option<MessageId> {
    self.ui_first_unread(conversation)
  }

  /// An index lookup in a store that indexes the feed; otherwise the kept feed view, which holds
  /// every row already.
  fn feed_position(&self, conversation: ConversationId, message: MessageId) -> FeedPosition {
    let maybe_index = if self.store.indexes_feed() {
      let layout = self.feed_layout(conversation);
      self.row_position(conversation, &layout, message)
    } else {
      let mut maybe_found = None;
      self.with_feed(conversation, &mut |all, view| {
        maybe_found = view
          .rows
          .iter()
          .position(|&at| ui_message_id(&all[at]) == message);
      });
      maybe_found
    };
    maybe_index.map_or(FeedPosition::Absent, FeedPosition::At)
  }

  fn unseen_reactions(&self, conversation: ConversationId) -> UnseenReactions {
    self.read(crate::unseen_reactions::unseen(self.store_ref(), conversation))
  }

  fn mark_reactions_seen(&self, conversation: ConversationId, messages: Vec<MessageId>) {
    // Marked here at once, so the button counts down while the server is told.
    let marked = crate::unseen_reactions::mark_seen(self.store_ref(), conversation, &messages);
    match marked {
      Ok(reactions) if reactions.is_empty() => {},
      Ok(reactions) => self.command(CoreCommand::MarkReactionsSeen {
        conversation,
        reactions,
      }),
      Err(error) => tracing::warn!(conversation_id = %conversation, %error, "could not mark reactions seen"),
    }
  }

  fn newest_message(&self, conversation: ConversationId) -> Option<MessageId> {
    // The same message `CoreCommand::MarkRead` sends as the read position.
    self.read(
      self
        .store
        .edge_server_id(conversation, MessageEdge::Newest)
        .map_err(CoreError::from),
    )
  }

  fn is_waiting_for_device(&self, conversation: ConversationId) -> bool {
    crate::client::is_waiting_for_device(&self.store, conversation).unwrap_or(false)
  }

  fn first_sync(&self) -> Option<teamcraft_client_api::model::FirstSync> {
    self
      .read(crate::client::first_sync_progress(&self.store))
      .map(|progress| teamcraft_client_api::model::FirstSync {
        stage: match progress.stage {
          crate::client::FirstSyncStage::Newest => teamcraft_client_api::model::FirstSyncStage::Newest,
          crate::client::FirstSyncStage::Older => teamcraft_client_api::model::FirstSyncStage::Older,
        },
        done: progress.done,
        total: progress.total,
        maybe_fraction: progress.maybe_fraction,
      })
  }

  fn key_catch_up(&self) -> Option<teamcraft_client_api::model::KeyCatchUp> {
    self
      .read(crate::client::key_catch_up(&self.store))
      .map(|progress| teamcraft_client_api::model::KeyCatchUp {
        caught_up: progress.caught_up,
        total: progress.total,
        waiting: progress.waiting.into_iter().collect(),
      })
  }

  fn membership_issues(&self, conversation: ConversationId) -> Vec<MembershipIssue> {
    let mut issues: Vec<MembershipIssue> = self
      .read(crate::client::pending_removals(&self.store, conversation))
      .into_iter()
      .map(|(user, status)| match status {
        crate::client::RemovalStatus::Pending => MembershipIssue::RemovalPending { user },
        crate::client::RemovalStatus::Failed => MembershipIssue::RemovalFailed { user },
        crate::client::RemovalStatus::Unconfirmed => MembershipIssue::RemovalUnconfirmed { user },
      })
      .collect();
    // Users left in the group are never shown here (#661): the admin console lists them.
    if self.read(crate::client::is_queue_refused(&self.store, conversation)) {
      issues.push(MembershipIssue::GroupRefused);
    }
    if self.read(crate::client::is_anchor_refused(&self.store, conversation)) {
      issues.push(MembershipIssue::AnchorRefused);
    }
    match self.read(crate::client::dm_setup_status(
      &self.store,
      conversation,
      self.now_ms(),
    )) {
      Some(crate::client::DmSetupStatus::WaitingForWelcome { remaining }) => {
        issues.push(MembershipIssue::EncryptionSetup {
          remaining_ms: u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX),
        });
      },
      Some(crate::client::DmSetupStatus::Failed) => issues.push(MembershipIssue::EncryptionSetupFailed),
      None => {},
    }
    if let Some(attempts) = self.read(crate::client::self_add_attempts(&self.store, conversation)) {
      issues.push(MembershipIssue::WaitingForAdmission { attempts });
    }
    issues.extend(self.outsider_issues(conversation));
    issues.extend(
      self
        .read(crate::client::pending_user_additions(&self.store, conversation))
        .into_iter()
        .map(|(user, wait)| match wait {
          crate::client::UserAddWait::NoDevice => MembershipIssue::WaitingForFirstDevice { user },
          crate::client::UserAddWait::NoKeyPackage => MembershipIssue::NoKeyPackage { user },
          crate::client::UserAddWait::Unverifiable => MembershipIssue::DevicesUnverified { user },
          crate::client::UserAddWait::NeverSetUp => MembershipIssue::NeverSetUp { user },
        }),
    );
    issues
  }

  fn retry_removal(&self, conversation: ConversationId, user: UserId) {
    self.command(CoreCommand::RetryRemoval { conversation, user });
  }

  fn discard_removal(&self, conversation: ConversationId, user: UserId) {
    self.command(CoreCommand::DiscardRemoval { conversation, user });
  }

  fn retry_dm_setup(&self, conversation: ConversationId) {
    self.command(CoreCommand::RetryDmSetup { conversation });
  }

  fn set_up_meeting_chat(
    &self,
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    invitees: ChatInvitees,
  ) {
    let invitees = InviteeList::from(invitees);
    // Noted before it is queued: a desktop closed before the queue ran it finishes it on the next
    // sync (#2258).
    if let Err(error) =
      crate::client::note_meeting_setup_owed(self.store_ref(), conversation, meeting, &invitees)
    {
      tracing::warn!(conversation_id = %conversation, %error, "could not note the meeting chat setup");
    }
    self.command(CoreCommand::SetUpMeetingChat {
      conversation,
      meeting,
      invitees,
    });
  }

  fn update_meeting_chat_members(
    &self,
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    invitees: ChatInvitees,
    removed: Vec<UserId>,
  ) {
    self.command(CoreCommand::UpdateMeetingChatMembers {
      conversation,
      meeting,
      invitees: InviteeList::from(invitees),
      removed,
    });
  }

  fn add_people_to_call(
    &self,
    from: ConversationId,
    in_call: Vec<UserId>,
    added: Vec<UserId>,
    maybe_title: Option<String>,
    key: teamcraft_proto::IdempotencyKey,
  ) {
    self.command(CoreCommand::AddPeopleToCall {
      from,
      in_call,
      added,
      maybe_title,
      key,
    });
  }

  fn call_move_offer(
    &self,
    from: ConversationId,
    to: ConversationId,
  ) -> Option<teamcraft_client_api::calls::CallMoveOffer> {
    self
      .read(crate::client::call_move_announcement(&self.store, from, to))
      .map(|record| teamcraft_client_api::calls::CallMoveOffer {
        by: record.by,
        added: record.added,
        is_requested_here: record.is_requested_here,
      })
  }

  fn accept_call_move(&self, from: ConversationId, to: ConversationId) {
    self.command(CoreCommand::AcceptCallMove { from, to });
  }

  fn let_into_meeting_chat(&self, conversation: ConversationId, user: UserId) {
    self.command(CoreCommand::LetIntoMeetingChat { conversation, user });
  }

  fn prepare_guest_link(&self, conversation: ConversationId, meeting: teamcraft_proto::MeetingId) {
    self.command(CoreCommand::PrepareGuestLink {
      conversation,
      meeting,
    });
  }

  fn guest_link_fragment(&self, meeting: teamcraft_proto::MeetingId) -> Option<String> {
    crate::client::guest_link_fragment(self.store_ref(), meeting)
  }

  fn let_guest_into_meeting_chat(
    &self,
    conversation: ConversationId,
    guest: UserId,
    knock_fingerprint: String,
    access_ends_at_ms: i64,
  ) {
    self.command(CoreCommand::LetGuestIntoMeetingChat {
      conversation,
      guest,
      knock_fingerprint,
      access_ends_at_ms,
    });
  }

  fn prepare_guest_key_code(&self, guest: UserId) {
    self.command(CoreCommand::PrepareGuestKeyCode { guest });
  }

  fn guest_key_code(&self, guest: UserId) -> Option<String> {
    crate::client::guest_key_code(self.store_ref(), guest)
  }

  fn is_signed_member(&self, user: UserId) -> bool {
    crate::workspace::signed_membership(self.store_ref(), user)
      == crate::meeting_lobby::SignedMembership::Member
  }

  fn is_meeting_guest(&self, conversation: ConversationId, user: UserId) -> bool {
    crate::client::is_meeting_guest(self.store_ref(), self.me, conversation, user, self.now_ms())
  }

  fn note_meeting_lobby(&self, meeting: teamcraft_proto::MeetingId, has_lobby: bool) {
    self.command(CoreCommand::NoteMeetingLobby { meeting, has_lobby });
  }

  fn is_open_by_own_record(&self, meeting: teamcraft_proto::MeetingId) -> bool {
    crate::client::is_open_by_own_record(self.store_ref(), meeting)
  }

  fn note_meeting_schedule(
    &self,
    meeting: teamcraft_proto::MeetingId,
    note: teamcraft_client_api::meeting_schedule::ScheduleNote,
  ) {
    self.command(CoreCommand::NoteMeetingSchedule { meeting, note });
  }

  fn forget_meeting_records(&self, meeting: teamcraft_proto::MeetingId) {
    self.command(CoreCommand::ForgetMeetingRecords { meeting });
  }

  fn reopen_meeting_records(&self, meeting: teamcraft_proto::MeetingId, organizer: UserId) {
    self.command(CoreCommand::ReopenMeetingRecords { meeting, organizer });
  }

  fn sync_meeting_admitters(
    &self,
    meeting: teamcraft_proto::MeetingId,
    conversation: ConversationId,
    server_times: teamcraft_client_api::meeting_schedule::MeetingTimes,
  ) {
    self.command(CoreCommand::SyncMeetingAdmitters {
      meeting,
      conversation,
      server_times,
    });
  }

  fn check_meeting_admission(&self, conversation: ConversationId) {
    self.command(CoreCommand::CheckMeetingAdmission { conversation });
  }

  fn admits_link_arrivals(&self, conversation: ConversationId, now_ms: i64) -> bool {
    crate::client::admits_link_arrivals(self.store_ref(), conversation, now_ms)
  }

  fn change_meeting_hosts(&self, change: teamcraft_client_api::meeting_hosts::MeetingHostsChange) {
    self.command(CoreCommand::ChangeMeetingHosts {
      meeting: change.meeting,
      conversation: change.conversation,
      co_hosts: change.co_hosts,
      maybe_new_organizer: change.maybe_new_organizer,
    });
  }

  fn meeting_hosts_change(
    &self,
    conversation: ConversationId,
  ) -> Option<teamcraft_client_api::meeting_hosts::HostsChangeState> {
    use teamcraft_client_api::meeting_hosts::HostsChangeState;
    crate::client::meeting_hosts_change(self.store_ref(), conversation).map(|record| match record {
      crate::client::HostsChangeRecord::Saving => HostsChangeState::Saving,
      crate::client::HostsChangeRecord::Saved => HostsChangeState::Saved,
      crate::client::HostsChangeRecord::Failed { reason } => HostsChangeState::Failed { reason },
    })
  }

  fn unconfirmed_removals(&self) -> Vec<(ConversationId, UserId)> {
    self.read(crate::client::unconfirmed_removals(&self.store))
  }

  fn group_leftovers(&self) -> Vec<(ConversationId, UserId)> {
    self.read(crate::client::all_group_leftovers(&self.store))
  }

  fn leavers_held_by_limit(&self) -> usize {
    self.read(crate::client::leavers_held_by_limit(&self.store))
  }

  fn typing_users(&self, conversation: ConversationId) -> Vec<UserId> {
    self.typing.users(conversation, self.me, self.clock.now_ms())
  }

  fn typing_now(&self) -> Vec<TypingNow> {
    self
      .typing
      .everywhere(self.me, self.clock.now_ms())
      .into_iter()
      .map(|((conversation, maybe_thread), users)| TypingNow {
        conversation,
        maybe_thread,
        users,
      })
      .collect()
  }

  fn seen_by(&self, conversation: ConversationId, message: MessageId) -> Vec<UserId> {
    seen_by(&self.read_receipts(conversation), message)
  }

  fn delivered_to_others(&self, conversation: ConversationId) -> Option<MessageId> {
    self.read(crate::read_state::delivered_to_others(&self.store, conversation))
  }

  fn refresh_read_receipts(&self, conversation: ConversationId) {
    // Receipts exist only in DMs and group DMs: a channel's answer would always be empty.
    let has_receipts = self.conversations_raw().iter().any(|response| {
      response.id == conversation
        && matches!(
          response.kind,
          ConversationKindProto::Dm | ConversationKindProto::Group
        )
    });
    if has_receipts {
      self.command(CoreCommand::RefreshReadReceipts { conversation });
    }
  }

  fn live_snapshot(&self) -> Option<LiveSnapshot> {
    // Each part is one record, except the receipts (one per member of each DM).
    Some(LiveSnapshot {
      threads: self.read(crate::thread_read::summaries(&self.store)),
      presence: self.read(crate::read_state::announced_presence(&self.store)),
      receipts: self.read(crate::read_state::all_read_receipts(&self.store)),
      delivered: self.read(crate::read_state::all_delivered_to_others(&self.store)),
      marks: self.read(crate::read_state::marks(&self.store)),
      meeting_notice_dismissals: self.read(crate::read_state::meeting_notice_dismissals(&self.store)),
    })
  }

  fn meetings_revision(&self) -> u64 {
    self.read(crate::read_state::marks(&self.store)).meetings
  }

  fn meeting_notice_dismissals(&self) -> Vec<teamcraft_proto::live::LiveMeetingNoticeDismissal> {
    self.read(crate::read_state::meeting_notice_dismissals(&self.store))
  }

  fn link_request_mark(&self) -> u64 {
    self.read(crate::read_state::marks(&self.store)).link_requests
  }

  fn settings_mark(&self) -> u64 {
    self.read(crate::read_state::marks(&self.store)).settings
  }

  fn key_bag_refused_mark(&self) -> u64 {
    self.read(crate::read_state::marks(&self.store)).key_bag_refused
  }

  fn account_settings(&self) -> SyncedSettings {
    self
      .read(crate::client::stored_account_data(&self.store))
      .settings
      .entries
  }

  fn write_settings(&self, writes: Vec<SettingWrite>) {
    self.command(CoreCommand::WriteSettings { writes });
  }

  fn notify_typing(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) {
    self.command(CoreCommand::Typing {
      conversation,
      maybe_thread,
    });
  }

  fn retry_send(&self, conversation: ConversationId, message: MessageId) {
    self.ui_retry_send(conversation, message);
  }

  fn discard_unsent(&self, conversation: ConversationId, message: MessageId) {
    self.ui_discard_unsent(conversation, message);
  }

  fn cancel_upload(&self, conversation: ConversationId, message: MessageId, file_id: &str) {
    self.ui_cancel_upload(conversation, message, file_id);
  }

  fn cancel_message_upload(&self, conversation: ConversationId, message: MessageId) {
    self.ui_cancel_message_upload(conversation, message);
  }

  fn acknowledge(&self, conversation: ConversationId, message: MessageId) {
    self.command(CoreCommand::Acknowledge {
      conversation,
      message,
    });
  }
  fn conversation_files(&self, conversation: ConversationId) -> Vec<FileInfo> {
    self.ui_conversation_files(conversation)
  }

  fn files_page(&self, query: &FilesQuery<'_>) -> Option<FilesPage> {
    Some(self.ui_files_page(query))
  }

  fn conversation_files_page(&self, conversation: ConversationId, limit: usize) -> Option<FilesPage> {
    Some(self.ui_conversation_files_page(conversation, limit))
  }

  fn conversation_file(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) -> Option<FileInfo> {
    // One keyed read of the message, not the conversation's files.
    let stored = self.find_stored(conversation, message)?;
    self
      .files_of(&stored, self.importer())
      .into_iter()
      .find(|file| file.file_id == file_id)
  }

  fn thumbnails(
    &self,
    keys: &[teamcraft_client_api::thumbnails::ThumbnailKey],
  ) -> Vec<teamcraft_client_api::thumbnails::ThumbnailBytes> {
    crate::thumbnail_shelf::find(keys)
  }

  fn conversation_links(
    &self,
    conversation: ConversationId,
    limit: usize,
  ) -> Option<teamcraft_client_api::links::LinkPage> {
    Some(self.ui_conversation_links(conversation, limit))
  }

  fn conversation_media(
    &self,
    conversation: ConversationId,
    anchor: MediaAnchor,
    max_messages: usize,
  ) -> Option<MediaPage> {
    Some(self.ui_conversation_media(conversation, anchor, max_messages))
  }

  fn download_file(&self, conversation: ConversationId, message: MessageId) {
    self.ui_download_file(conversation, message);
  }

  fn download_attachment(&self, conversation: ConversationId, message: MessageId, file_id: &str) {
    self.ui_download_attachment(conversation, message, file_id);
  }

  fn create_share_link(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
    options: ShareLinkOptions,
  ) {
    self.ui_create_share_link(conversation, message, file_id, options);
  }

  fn share_links(&self, conversation: ConversationId, message: MessageId, file_id: &str) -> Vec<ShareLink> {
    self.ui_share_links(conversation, message, file_id)
  }
  fn revoke_share_link(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
    share_id: &str,
  ) {
    self.ui_revoke_share_link(conversation, message, file_id, share_id);
  }
  fn refresh_share_links(&self, conversation: ConversationId, message: MessageId, file_id: &str) {
    self.ui_refresh_share_links(conversation, message, file_id);
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn downloads(&self) -> Option<Vec<teamcraft_client_api::actions::DownloadEntry>> {
    self.ui_downloads()
  }

  #[cfg(not(target_arch = "wasm32"))]
  fn control_download(&self, file_id: &str, control: teamcraft_client_api::actions::DownloadControl) {
    self.ui_control_download(file_id, control);
  }

  fn max_upload_bytes(&self) -> Option<u64> {
    self.ui_max_upload_bytes()
  }

  fn poll_limits(&self) -> teamcraft_client_api::polls::PollLimits {
    crate::polls::stored_limits(&self.store)
  }

  fn motion_limits(&self) -> teamcraft_proto::MotionLimits {
    crate::client::stored_motion_limits(&self.store)
  }

  fn create_space(&self, space: NewSpace) {
    self.ui_create_space(space);
  }

  fn update_space(&self, space: SpaceId, changes: SpaceChanges) {
    self.ui_update_space(space, changes);
  }

  fn create_channel_with(&self, channel: NewChannel) {
    self.ui_create_channel_with(channel);
  }

  fn update_channel(&self, conversation: ConversationId, changes: ChannelChanges) {
    self.ui_update_channel(conversation, changes);
  }

  fn browse_channels(&self, space: SpaceId) -> Vec<BrowsableChannel> {
    self.ui_browse_channels(space)
  }

  fn request_history_at(&self, conversation: ConversationId, at: i64) {
    self.command(CoreCommand::LoadHistoryAt {
      conversation,
      at_ms: at,
    });
  }

  fn is_history_loaded(&self, conversation: ConversationId, at: i64) -> bool {
    let key = history_jump_key(conversation);
    let answered: Option<i64> = self.read(records::get_json(&self.store, Table::SyncState, &key));
    answered == Some(at)
  }

  fn older_history(&self, conversation: ConversationId) -> OlderHistory {
    let maybe_request = self.older_requests.borrow().get(&conversation).copied();
    self.read(older_history_of(&self.store, conversation, maybe_request))
  }

  fn load_older_history(&self, conversation: ConversationId) {
    if !matches!(
      self.older_history(conversation),
      OlderHistory::Available | OlderHistory::Failed
    ) {
      return;
    }
    let now = u64::try_from(self.clock.now_ms()).unwrap_or(0);
    let request = next_request(&self.older_requests, conversation, now);
    self.command(CoreCommand::LoadOlderHistory {
      conversation,
      request,
    });
  }

  fn history_gaps(&self, conversation: ConversationId) -> Vec<HistoryGap> {
    let maybe_request = self.gap_requests.borrow().get(&conversation).copied();
    let (gaps, status) = self.read(history_gaps_of(&self.store, conversation, maybe_request));
    gaps
      .into_iter()
      .map(|gap| HistoryGap {
        after: gap.after,
        index: self.rows_through(conversation, gap.after),
        status,
      })
      .collect()
  }

  fn fill_history_gap(&self, conversation: ConversationId, gap: HistoryGap, edge: GapEdge) {
    let maybe_request = self.gap_requests.borrow().get(&conversation).copied();
    let (_, status) = self.read(history_gaps_of(&self.store, conversation, maybe_request));
    if status == OlderHistory::Loading {
      return;
    }
    let now = u64::try_from(self.clock.now_ms()).unwrap_or(0);
    let request = next_request(&self.gap_requests, conversation, now);
    self.command(CoreCommand::FillHistoryGap {
      conversation,
      after: gap.after,
      edge,
      request,
    });
  }

  fn join_channel(&self, conversation: ConversationId) {
    self.command(CoreCommand::JoinChannel { conversation });
  }

  fn snooze_channel_inactivity(&self, conversation: ConversationId) {
    self.command(CoreCommand::SnoozeChannelInactivity { conversation });
  }

  fn join_requests(&self) -> Vec<teamcraft_client_api::activity::JoinRequest> {
    self.ui_join_requests()
  }

  fn expiring_guests(&self) -> Vec<teamcraft_proto::ExpiringGuestResponse> {
    // Past its time an entry says nothing any more, also before the server's event gets here.
    let mut guests = self.read(crate::read_state::expiring_guests(&self.store));
    let now = self.clock.now_ms();
    guests.retain(|guest| guest.expires_at.0 > now);
    guests
  }

  fn extend_guest(&self, space: SpaceId, user: UserId, expires_at_ms: i64) {
    self.command(CoreCommand::ExtendGuest {
      space,
      user,
      expires_at_ms,
    });
  }

  fn new_sponsorships(&self) -> Vec<teamcraft_proto::NewSponsorshipResponse> {
    self.read(crate::read_state::new_sponsorships(&self.store))
  }

  fn acknowledge_sponsorships(&self, through_ms: i64) {
    self.command(CoreCommand::AcknowledgeSponsorships { through_ms });
  }

  fn request_admin_join(&self, conversation: ConversationId) {
    self.command(CoreCommand::RequestAdminJoin { conversation });
  }

  fn withdraw_admin_join(&self, conversation: ConversationId) {
    self.command(CoreCommand::WithdrawAdminJoin { conversation });
  }

  fn approve_admin_join(&self, conversation: ConversationId, user: UserId, history: HistoryPolicy) {
    self.command(CoreCommand::ApproveAdminJoin {
      conversation,
      user,
      history,
    });
  }

  fn decline_admin_join(&self, conversation: ConversationId, user: UserId) {
    self.command(CoreCommand::DeclineAdminJoin { conversation, user });
  }

  fn joinable_spaces(&self) -> Vec<JoinableSpace> {
    let spaces: Vec<SpaceResponse> = self.read(records::list_json(&self.store, Table::Spaces));
    let conversations = self.conversations_raw();
    spaces
      .into_iter()
      .filter(|space| {
        space.maybe_my_role.is_none()
          && space.join_policy == JoinPolicy::Open
          && !space.is_archived
          && !has_channel_in(&conversations, space.id)
      })
      .map(|space| JoinableSpace {
        id: space.id,
        hue: space
          .maybe_color
          .as_deref()
          .and_then(hue_from_hex)
          .unwrap_or_else(|| hue(space.id)),
        name: space.name,
        maybe_description: space.maybe_description,
        maybe_image_version: space.maybe_image.map(|image| image.version),
        member_count: space.member_count,
      })
      .collect()
  }

  fn join_space(&self, space: SpaceId) {
    self.command(CoreCommand::JoinSpace { space });
  }

  fn leave_channel(&self, conversation: ConversationId, deletes_if_last: bool) {
    self.command(CoreCommand::LeaveChannel {
      conversation,
      deletes_if_last,
    });
  }

  fn suspect_deletions(&self) -> u32 {
    self
      .read(records::get_json::<
        crate::client::server_deletions::SuspectDeletions,
      >(
        &self.store,
        Table::AppliedChanges,
        crate::client::server_deletions::SUSPECT_DELETIONS_KEY,
      ))
      .map_or(0, |found| found.count)
  }

  fn dismiss_suspect_deletions(&self) {
    self.command(CoreCommand::DismissSuspectDeletions);
  }

  fn delete_channel(&self, conversation: ConversationId) {
    self.command(CoreCommand::DeleteChannel { conversation });
  }

  fn delete_space(&self, space: SpaceId) {
    self.command(CoreCommand::DeleteSpace { space });
  }

  fn prepare_space_deletion(&self, space: SpaceId) {
    self.command(CoreCommand::PrepareSpaceDeletion { space });
  }

  fn space_deletion_preview(
    &self,
    space: SpaceId,
  ) -> Option<teamcraft_client_api::model::SpaceDeletionPreview> {
    use crate::client::RenamerRole as Role;
    use teamcraft_client_api::model as ui;

    let preview = crate::client::space_deletion_preview(self.store_ref(), space)?;
    Some(ui::SpaceDeletionPreview {
      space: preview.space,
      is_signed: preview.is_signed,
      channels: preview
        .channels
        .into_iter()
        .map(|channel| ui::SpaceDeletionPreviewChannel {
          conversation: channel.conversation,
          name: channel.name,
          maybe_renamed_by: channel.maybe_renamed_by.map(|renamer| ui::ChannelRenamer {
            user: renamer.user,
            role: match renamer.role {
              Role::Founder => ui::RenamerRole::Founder,
              Role::ChannelAdmin => ui::RenamerRole::ChannelAdmin,
              Role::WorkspaceAdmin => ui::RenamerRole::WorkspaceAdmin,
              Role::Member => ui::RenamerRole::Member,
            },
          }),
        })
        .collect(),
    })
  }

  fn categories(&self, space: SpaceId) -> Vec<CategoryInfo> {
    self.ui_categories(space)
  }

  fn create_category(&self, space: SpaceId, name: &str) {
    self.command(CoreCommand::CreateCategory {
      space,
      name: name.to_string(),
    });
  }

  fn rename_category(&self, space: SpaceId, category: CategoryId, name: &str) {
    self.command(CoreCommand::RenameCategory {
      space,
      category,
      name: name.to_string(),
    });
  }

  fn delete_category(&self, space: SpaceId, category: CategoryId) {
    self.command(CoreCommand::DeleteCategory { space, category });
  }

  fn add_member_with_history(&self, conversation: ConversationId, user: UserId, history: HistoryPolicy) {
    self.command(CoreCommand::AddMemberWithHistory {
      conversation,
      user,
      history,
    });
  }

  fn set_bookmarks(&self, conversation: ConversationId, bookmarks: Vec<Bookmark>) {
    self.ui_set_bookmarks(conversation, bookmarks);
  }

  fn canvas(
    &self,
    conversation: ConversationId,
    maybe_page: Option<&teamcraft_proto::CanvasPageId>,
  ) -> teamcraft_client_api::canvas::CanvasState {
    self.ui_canvas(conversation, maybe_page)
  }

  fn edit_canvas(
    &self,
    conversation: ConversationId,
    maybe_page: Option<&teamcraft_proto::CanvasPageId>,
    update: Vec<u8>,
    is_snapshot: bool,
    mentions: Vec<UserId>,
  ) {
    self.ui_edit_canvas(conversation, maybe_page, update, is_snapshot, mentions);
  }

  fn canvas_peers(
    &self,
    conversation: ConversationId,
    maybe_page: Option<&teamcraft_proto::CanvasPageId>,
  ) -> Vec<teamcraft_client_api::model::CanvasPeer> {
    self
      .canvas_presence
      .peers(conversation, maybe_page, self.me, self.clock.now_ms())
  }

  fn page_mentions(&self) -> Vec<teamcraft_client_api::model::PageMention> {
    self
      .read(crate::canvas::page_mentions(&self.store))
      .into_iter()
      .map(|mention| teamcraft_client_api::model::PageMention {
        conversation: mention.conversation,
        maybe_page: mention.maybe_page,
        by: mention.by,
        message: mention.message,
        at: mention.at_ms,
      })
      .collect()
  }

  fn announce_canvas(
    &self,
    conversation: ConversationId,
    note: teamcraft_client_api::model::CanvasPresenceNote,
  ) {
    self.command(CoreCommand::AnnounceCanvas { conversation, note });
  }

  fn note_canvas_pages(
    &self,
    conversation: ConversationId,
    listed: &[teamcraft_proto::CanvasPageId],
    deleted: &[teamcraft_proto::CanvasPageId],
  ) {
    if let Err(error) = crate::canvas::note_pages(self.store_ref(), conversation, listed, deleted) {
      tracing::error!(%error, %conversation, "could not note the list of pages");
    }
  }

  fn compact_canvas(
    &self,
    conversation: ConversationId,
    maybe_page: Option<&teamcraft_proto::CanvasPageId>,
    revision: u64,
    merged: Vec<u8>,
    history: Vec<teamcraft_client_api::canvas::CanvasMark>,
  ) {
    self.ui_compact_canvas(conversation, maybe_page, revision, merged, history);
  }

  fn remove_member(&self, conversation: ConversationId, user: UserId) {
    self.command(CoreCommand::RemoveMember { conversation, user });
  }

  fn invite_to_space(&self, invite: SpaceInvite) {
    self.command(CoreCommand::InviteToSpace {
      space: invite.space,
      email: invite.email,
      is_guest: invite.is_guest,
      channels: invite.channels,
      maybe_expires_at: invite.maybe_expires_at,
      maybe_message: invite.maybe_message,
    });
  }

  fn space_members(&self, space: SpaceId) -> SpaceRoster {
    let stored: Option<StoredRoster> = self.read(records::get_json(
      &self.store,
      Table::SpaceRosters,
      &space.to_string(),
    ));
    let roster = match stored {
      None => return SpaceRoster::Loading,
      Some(StoredRoster::Hidden) => return SpaceRoster::Hidden,
      Some(StoredRoster::Visible(roster)) => roster,
    };
    let mut members: Vec<SpaceMember> = roster
      .members
      .into_iter()
      .map(|member| SpaceMember {
        user: member.user.id,
        is_guest: member.user.kind == UserKind::Guest,
        is_bot: member.user.kind == UserKind::Bot,
        display_name: shown_name(&member.user),
        role: member.role,
      })
      .collect();
    members.sort_by_key(|member| member.display_name.to_lowercase());
    SpaceRoster::Loaded(members)
  }

  fn space_invites(&self, space: SpaceId) -> Vec<PendingInvite> {
    let invites: Option<ListInvitesResponse> = self.read(records::get_json(
      &self.store,
      Table::SpaceInvites,
      &space.to_string(),
    ));
    invites
      .map(|list| list.invites)
      .unwrap_or_default()
      .into_iter()
      .map(|invite| PendingInvite {
        id: invite.id,
        email: invite.email,
        role: invite.role,
        mail: match invite.maybe_mail {
          Some(InviteMail::NotSent) => InviteMailState::NotSent,
          Some(InviteMail::NoMailServer) => InviteMailState::NoMailServer,
          _ => InviteMailState::Sent,
        },
      })
      .collect()
  }

  fn add_people_to_channel(
    &self,
    conversation: ConversationId,
    people: Vec<(UserId, bool)>,
    history: HistoryPolicy,
    joins_space: bool,
  ) {
    self.command(CoreCommand::AddPeopleToChannel {
      conversation,
      people,
      history,
      joins_space,
    });
  }

  fn refresh_space_roster(&self, space: SpaceId) {
    self.command(CoreCommand::RefreshSpaceRoster { space });
  }

  fn integration_sources(
    &self,
    conversation: ConversationId,
  ) -> Vec<teamcraft_client_api::model::IntegrationSource> {
    self.ui_integration_sources(conversation)
  }

  fn can_manage_integration_sources(&self) -> bool {
    self.ui_can_manage_integration_sources()
  }

  fn add_integration_source(
    &self,
    conversation: ConversationId,
    source: teamcraft_client_api::model::NewIntegrationSource,
  ) {
    self.ui_add_integration_source(conversation, source);
  }

  fn revoke_integration_source(&self, conversation: ConversationId, source: teamcraft_proto::SourceId) {
    self.ui_revoke_integration_source(conversation, source);
  }

  fn rename_integration_source(
    &self,
    conversation: ConversationId,
    source: teamcraft_proto::SourceId,
    name: String,
  ) {
    self.ui_rename_integration_source(conversation, source, name);
  }

  fn set_integration_source_picture(
    &self,
    conversation: ConversationId,
    source: teamcraft_proto::SourceId,
    maybe_picture: Option<Vec<u8>>,
  ) {
    self.ui_set_integration_source_picture(conversation, source, maybe_picture);
  }

  fn integration_source_picture(
    &self,
    conversation: ConversationId,
    sha256: teamcraft_proto::SourcePictureHash,
  ) -> Option<Vec<u8>> {
    self.ui_integration_source_picture(conversation, sha256)
  }

  fn notetaker_policy(&self) -> Option<teamcraft_proto::NotetakerPolicy> {
    crate::notetaker::notetaker_policy(&self.store)
  }

  fn moved_call(&self, conversation: ConversationId) -> Option<teamcraft_client_api::notetaker::MovedCall> {
    self.ui_moved_call(conversation)
  }

  fn request_notetaker(&self, conversation: ConversationId, request: teamcraft_proto::NotetakerRequest) {
    self.ui_request_notetaker(conversation, request);
  }

  fn channel_roles(&self, conversation: ConversationId) -> Vec<teamcraft_client_api::model::ChannelMember> {
    let stored: Option<teamcraft_proto::ListConversationMembersResponse> = self.read(records::get_json(
      &self.store,
      Table::Members,
      &conversation.to_string(),
    ));
    let signed: crate::channel_roles::ChannelRoleState = self.read(
      records::get_json(
        &self.store,
        Table::Workspace,
        &crate::client::channel_roles_key(conversation),
      )
      .map(Option::unwrap_or_default),
    );
    stored
      .into_iter()
      .flat_map(|list| list.members)
      .map(|member| {
        let is_guest = member.user.kind == teamcraft_proto::UserKind::Guest;
        channel_member_view(&signed, member.user.id, member.role, is_guest)
      })
      .collect()
  }

  fn set_channel_role(&self, conversation: ConversationId, user: UserId, role: teamcraft_proto::ChannelRole) {
    self.command(CoreCommand::SetChannelRole {
      conversation,
      user,
      role,
    });
  }

  fn refresh_channel_roles(&self, conversation: ConversationId) {
    self.command(CoreCommand::RefreshChannelRoles { conversation });
  }

  fn channel_roles_review(
    &self,
    conversation: ConversationId,
  ) -> Option<teamcraft_client_api::model::ChannelRolesReview> {
    self.ui_channel_roles_review(conversation)
  }

  fn channel_role_alarms(&self) -> Vec<ConversationId> {
    self.ui_channel_role_alarms()
  }

  fn channel_anchor_marks(
    &self,
    conversation: ConversationId,
  ) -> Option<teamcraft_client_api::model::ChannelAnchorMarks> {
    use teamcraft_client_api::model::{AnchorFork, AnchorNameRole, AnchorNameSetter, ChannelAnchorMarks};
    let marks = self.read(crate::client::channel_anchor_marks(&self.store, conversation))?;
    Some(ChannelAnchorMarks {
      is_name_stale: marks.is_name_stale,
      maybe_name_set_by: marks.maybe_name_set_by.map(|(user, role)| AnchorNameSetter {
        user,
        role: match role {
          crate::anchoring::NameRole::Founder => AnchorNameRole::Founder,
          crate::anchoring::NameRole::ChannelAdmin => AnchorNameRole::ChannelAdmin,
          crate::anchoring::NameRole::Workspace => AnchorNameRole::Workspace,
          crate::anchoring::NameRole::Member => AnchorNameRole::Member,
        },
      }),
      maybe_fork: marks.maybe_fork.map(|fork| match fork {
        crate::anchoring::AnchorFork::Founding => AnchorFork::Founding,
        crate::anchoring::AnchorFork::Properties => AnchorFork::Properties,
      }),
    })
  }

  fn refresh_channel_anchor(&self, conversation: ConversationId) {
    self.ui_refresh_channel_anchor(conversation);
  }

  fn strict_channel(
    &self,
    conversation: ConversationId,
  ) -> Option<teamcraft_client_api::strict_channel::StrictChannel> {
    let view = self.read(crate::client::stored_strict_view(self.store_ref(), conversation))?;
    Some(crate::ui_strict::strict_channel_of(view))
  }

  fn refresh_strict_channel(&self, conversation: ConversationId) {
    self.ui_refresh_strict_channel(conversation);
  }

  fn ask_strict_ready(&self, conversation: ConversationId) {
    self.strict_step(conversation, crate::client::StrictStep::AskReady);
  }

  fn turn_strict_on(&self, conversation: ConversationId) {
    self.strict_step(conversation, crate::client::StrictStep::TurnOn);
  }

  fn turn_strict_off(&self, conversation: ConversationId) {
    self.strict_step(conversation, crate::client::StrictStep::TurnOff);
  }

  fn remove_strict_blocker(
    &self,
    conversation: ConversationId,
    user: UserId,
    device: teamcraft_proto::DeviceId,
  ) {
    self.strict_step(
      conversation,
      crate::client::StrictStep::RemoveBlocker { user, device },
    );
  }

  fn continue_strict_channel(&self, conversation: ConversationId, maybe_remove: Option<UserId>) {
    self.strict_step(conversation, crate::client::StrictStep::Continue { maybe_remove });
  }

  fn accept_strict_rejoin(&self, conversation: ConversationId) {
    self.strict_step(conversation, crate::client::StrictStep::AcceptRejoin);
  }

  fn sign_reviewed_channel_roles(
    &self,
    conversation: ConversationId,
    roles: Vec<(UserId, teamcraft_proto::ChannelRole)>,
    at_cursor: u64,
  ) {
    self.command(CoreCommand::SignReviewedChannelRoles {
      conversation,
      roles,
      at_cursor,
    });
  }

  fn set_space_role(&self, space: SpaceId, user: UserId, role: SpaceRole) {
    self.command(CoreCommand::SetSpaceRole { space, user, role });
  }

  fn remove_space_member(&self, space: SpaceId, user: UserId) {
    self.command(CoreCommand::RemoveSpaceMember { space, user });
  }

  fn revoke_space_invite(&self, space: SpaceId, invite: InviteId) {
    self.command(CoreCommand::RevokeSpaceInvite { space, invite });
  }

  fn resend_space_invite(&self, space: SpaceId, invite: InviteId) {
    self.command(CoreCommand::ResendSpaceInvite { space, invite });
  }

  fn add_space_members(&self, space: SpaceId, users: Vec<UserId>, is_guest: bool) {
    self.command(CoreCommand::AddSpaceMembers {
      space,
      users,
      is_guest,
    });
  }

  fn has_external_people(&self, conversation: ConversationId) -> bool {
    self
      .conversation_raw(conversation)
      .is_some_and(|response| response.contains_guests)
  }
}

/// How many people a message may name: the server's default caps, the larger one where the user
/// may use group mentions (docs/e2ee.md §4.4).
fn mention_cap(may_mention_groups: bool) -> usize {
  if may_mention_groups {
    DEFAULT_MAX_MENTIONS_PER_MESSAGE
  } else {
    DEFAULT_MAX_MENTIONS_WITHOUT_GROUP_MENTIONS
  }
}

/// Whether the user is in a channel of the space.
pub(crate) fn has_channel_in(conversations: &[ConversationResponse], space: SpaceId) -> bool {
  conversations.iter().any(|conversation| {
    conversation.maybe_space_id == Some(space) && conversation.maybe_my_membership.is_some()
  })
}

pub(crate) fn is_deleted(message: &StoredMessage) -> bool {
  matches!(message.content, MessageContent::Deleted)
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::Snowflake;

  use super::*;
  use crate::clock::ManualClock;
  use crate::notify_rules::MentionPreferences;
  use crate::store::MemoryStore;
  use teamcraft_client_api::model::PENDING_ID_BIT;
  use teamcraft_client_api::model::Reaction;
  use teamcraft_proto::ConversationVisibility;

  #[test]
  fn the_viewer_cap_the_ui_checks_is_the_one_the_core_enforces() {
    assert_eq!(
      teamcraft_client_api::actions::MAX_VIEWER_BYTES,
      crate::MAX_VIEWER_BYTES
    );
  }

  #[test]
  fn a_reaction_is_the_newest_message_though_not_a_row() {
    let store = std::sync::Arc::new(MemoryStore::new());
    let conversation = id::<ConversationId>(10);
    let backend = CoreChatBackend::new(store.clone(), id(1), Box::new(ManualClock::new(1_000)));
    assert_eq!(backend.newest_message(conversation), None);
    let text = ClientMessageId::from_bytes([1; 16]);
    let stored = |client_message_id, server_id, content| StoredMessage {
      conversation_id: conversation,
      client_message_id,
      maybe_server_id: Some(id(server_id)),
      sender_user_id: id(2),
      maybe_thread_id: None,
      sent_at_ms: 1_000,
      content,
      is_edited: false,
      edits: Vec::new(),
      maybe_edit_id: None,
      is_pinned: false,
      maybe_verified_commit: None,
      maybe_server_change: None,
      maybe_unreadable: None,
    };
    let body = MessageContent::Text {
      body: "hello".into(),
      mentions: Vec::new(),
      meta: Default::default(),
    };
    store.upsert_message(&stored(text, 101, body)).unwrap();
    let reaction = MessageContent::Reaction {
      target: text,
      emoji: "+1".into(),
      is_added: true,
      maybe_custom: None,
    };
    store
      .upsert_message(&stored(ClientMessageId::from_bytes([2; 16]), 102, reaction))
      .unwrap();

    // #641: the reaction raises the unread count, so the open conversation must see it to read it.
    assert_eq!(backend.messages(conversation, 0, 10).len(), 1);
    assert_eq!(backend.newest_message(conversation), Some(id(102)));
  }

  pub(super) fn plain(conversation: ConversationId, client: u8, server_id: i64, body: &str) -> StoredMessage {
    StoredMessage {
      conversation_id: conversation,
      client_message_id: ClientMessageId::from_bytes([client; 16]),
      maybe_server_id: Some(id(server_id)),
      sender_user_id: id(2),
      maybe_thread_id: None,
      sent_at_ms: 1_000,
      content: MessageContent::Text {
        body: body.into(),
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

  #[test]
  fn posting_and_reacting_go_through_the_outbox() {
    let store = std::sync::Arc::new(MemoryStore::new());
    let me = id::<UserId>(1);
    let conversation = id::<ConversationId>(10);
    let backend = CoreChatBackend::new(store.clone(), me, Box::new(ManualClock::new(1_000)));

    backend.post_message(conversation, None, "hello");
    assert_eq!(backend.message_count(conversation), 1);
    let posted = backend.messages(conversation, 0, 10).remove(0);
    assert_eq!(posted.body, "hello");
    assert!(posted.id.snowflake().get() & PENDING_ID_BIT != 0);

    backend.toggle_reaction(conversation, posted.id, "+1");
    let reacted = backend.messages(conversation, 0, 10).remove(0);
    assert_eq!(
      reacted.reactions,
      vec![Reaction {
        emoji: "+1".into(),
        count: 1,
        reacted_by_me: true,
        reactors: vec![me],
        maybe_custom: None,
      }]
    );
    backend.toggle_reaction(conversation, posted.id, "+1");
    assert!(backend.messages(conversation, 0, 10)[0].reactions.is_empty());

    assert_eq!(records::outbox(&store).unwrap().len(), 3);
    assert_eq!(
      backend.drain_commands(),
      vec![
        CoreCommand::FlushOutbox,
        CoreCommand::FlushOutbox,
        CoreCommand::FlushOutbox
      ]
    );
    backend.mark_read(conversation);
    assert_eq!(
      backend.drain_commands(),
      vec![CoreCommand::MarkRead { conversation }]
    );
  }

  #[test]
  fn guests_of_a_space_create_no_channels_whatever_an_older_server_says() {
    let store = std::sync::Arc::new(MemoryStore::new());
    let backend = CoreChatBackend::new(store.clone(), id(1), Box::new(ManualClock::new(0)));
    for (raw, role, can_create_channels) in [
      (7, SpaceRole::Member, true),
      (8, SpaceRole::Guest, true),
      (9, SpaceRole::Member, false),
    ] {
      let space = SpaceResponse {
        id: id(raw),
        name: format!("Project {raw}"),
        maybe_icon: None,
        maybe_color: None,
        maybe_description: None,
        maybe_image: None,
        join_policy: JoinPolicy::InviteOnly,
        is_archived: false,
        maybe_brand_id: None,
        maybe_my_role: Some(role),
        maybe_my_notifications: None,
        member_count: 2,
        can_add_members: false,
        can_invite_guests: false,
        can_manage_space: false,
        can_delete_space: false,
        deleted_channel_count: 0,
        // `true` is also what a server that doesn't send it is taken to mean.
        can_create_channels,
      };
      records::put_json(store.as_ref(), Table::Spaces, &space.id.to_string(), &space).unwrap();
    }
    let offered: Vec<(SpaceId, bool)> = backend
      .spaces()
      .into_iter()
      .map(|space| (space.id, space.can_create_channels))
      .collect();
    assert_eq!(offered, [(id(7), true), (id(8), false), (id(9), false)]);
  }

  #[test]
  fn a_roster_admin_adds_and_revokes_sources_and_the_announcements_stay_out_of_the_feed() {
    use teamcraft_client_api::model::NewIntegrationSource;
    use teamcraft_proto::{SourceChange, SourceId, SourceKind, SourceOptions, SourceTokenHash};

    use crate::workspace::{RosterMember, RosterRole, WorkspaceState};

    let store = std::sync::Arc::new(MemoryStore::new());
    let (me, colleague) = (id::<UserId>(1), id::<UserId>(2));
    let conversation = id::<ConversationId>(10);
    let backend = CoreChatBackend::new(store.clone(), me, Box::new(ManualClock::new(1_000)));
    assert!(!backend.can_manage_integration_sources(), "no roster, no sources");
    let mut workspace = WorkspaceState::default();
    workspace.roster.members.push(RosterMember {
      user_id: me,
      role: RosterRole::Admin,
      identity_key: teamcraft_proto::Base64Bytes::new(vec![0; 32]),
    });
    records::put_json(
      &*store,
      Table::Workspace,
      crate::client::WORKSPACE_KEY,
      &workspace,
    )
    .unwrap();
    assert!(backend.can_manage_integration_sources());

    let source = SourceId::random();
    backend.add_integration_source(
      conversation,
      NewIntegrationSource {
        id: source,
        name: "ci".into(),
        kind: SourceKind::Webhook,
        token_sha256: SourceTokenHash::from_bytes([3; 32]),
        options: SourceOptions::default(),
      },
    );
    let listed = backend.integration_sources(conversation);
    assert_eq!(listed.len(), 1);
    assert_eq!(
      (
        listed[0].name.as_str(),
        listed[0].created_by,
        listed[0].created_at_ms
      ),
      ("ci", me, 1_000)
    );
    assert_eq!(backend.message_count(conversation), 0, "hidden from the feed");
    assert_eq!(
      records::outbox(&store).unwrap().len(),
      1,
      "on its way to the members"
    );

    // A member outside the roster announces one and revokes the admin's: neither counts.
    for change in [
      SourceChange::Created {
        source: SourceId::random(),
        name: "sneaky".into(),
        kind: SourceKind::Log,
        token_sha256: SourceTokenHash::from_bytes([4; 32]),
        options: SourceOptions::default(),
      },
      SourceChange::Revoked { source },
    ] {
      crate::integration_sources::apply_source_change(&*store, conversation, colleague, &change, 2_000, None)
        .unwrap();
    }
    assert_eq!(backend.integration_sources(conversation).len(), 1);

    backend.revoke_integration_source(conversation, source);
    assert!(backend.integration_sources(conversation).is_empty());
    assert_eq!(records::outbox(&store).unwrap().len(), 2);
  }

  #[test]
  fn messages_waiting_for_keys_are_counted_per_conversation() {
    let store = MemoryStore::new();
    let conversation: ConversationId = id(7);
    for key in [
      format!("{conversation}/aa"),
      format!("{conversation}/bb"),
      "70/cc".to_string(),
    ] {
      store.put(Table::Undecrypted, &key, b"{}").unwrap();
    }
    let backend = CoreChatBackend::new(store, id(1), Box::new(ManualClock::new(0)));
    assert_eq!(backend.undecrypted_count(conversation), 2);
    assert_eq!(backend.undecrypted_count(id(70)), 1);
    assert_eq!(backend.undecrypted_count(id(8)), 0);
    // Not part of the feed, but the window says they exist (an otherwise empty conversation).
    let window = teamcraft_client_api::remote::MessageWindow::read(&backend, conversation, 0, 50);
    assert_eq!((window.total, window.undecrypted), (0, 2));
  }

  /// A feed opened before the snapshot was read (from a notification, on a cold start) names its
  /// authors and knows the user's own messages from the tail alone.
  #[test]
  fn the_tail_s_authors_are_the_known_ones_and_the_user_comes_first() {
    let store = MemoryStore::new();
    let summary = |raw: i64, name: &str, is_deactivated: bool| UserSummary {
      id: id(raw),
      maybe_username: None,
      display_name: name.into(),
      kind: teamcraft_proto::UserKind::Member,
      maybe_email: None,
      maybe_organization: None,
      maybe_has_devices: None,
      is_awaiting_first_sign_in: false,
      is_deactivated,
      is_deleted: false,
    };
    for user in [
      summary(1, "Alice Example", false),
      summary(2, "Bob Example", false),
      summary(3, "Carol Example", true),
      summary(4, "Dan Example", false),
    ] {
      records::put_json(&store, Table::Users, &user.id.to_string(), &user).unwrap();
    }
    let backend = CoreChatBackend::new(store, id(1), Box::new(ManualClock::new(0)));

    let authors = BTreeSet::from([id(1), id(2), id(3), id(99)]);
    let (me, known) = backend.me_and_known_users(&authors);

    assert_eq!(me.display_name, "Alice Example");
    let names: Vec<_> = known.iter().map(|user| user.display_name.as_str()).collect();
    assert_eq!(
      names,
      ["Bob Example", "Carol Example"],
      "a former account names its old messages; an unknown one and people who wrote nothing are left out"
    );
  }

  #[test]
  fn a_direct_message_is_named_after_its_participants_before_its_members_are_loaded() {
    let backend = CoreChatBackend::new(MemoryStore::new(), id(1), Box::new(ManualClock::new(0)));
    let participant = |raw: i64, name: &str| UserSummary {
      id: id(raw),
      maybe_username: None,
      display_name: name.into(),
      kind: teamcraft_proto::UserKind::Member,
      maybe_email: None,
      maybe_organization: None,
      maybe_has_devices: None,
      is_awaiting_first_sign_in: false,
      is_deactivated: false,
      is_deleted: false,
    };
    let direct = ConversationResponse {
      maybe_strict: None,
      id: id(10),
      maybe_space_id: None,
      kind: ConversationKindProto::Dm,
      maybe_name: None,
      maybe_topic: None,
      maybe_description: None,
      visibility: ConversationVisibility::Private,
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
      maybe_my_membership: None,
      participants: vec![participant(1, "Alice Example"), participant(2, "Bob Example")],
      maybe_image: None,
    };
    let conversation = backend.to_conversation(&direct, &BTreeMap::new(), &MentionPreferences::default());
    assert_eq!(conversation.name, "Bob Example");

    // A deleted account is named in the user's language, not by the server's placeholder (#1066).
    crate::people_names::set_deleted_user_name(crate::people_names::TEST_DELETED_NAME.into());
    let deleted = UserSummary {
      is_deactivated: true,
      is_deleted: true,
      ..participant(3, "Deleted user")
    };
    let with_deleted = ConversationResponse {
      maybe_strict: None,
      id: id(11),
      kind: ConversationKindProto::Group,
      participants: vec![
        participant(1, "Alice Example"),
        participant(2, "Bob Example"),
        deleted.clone(),
      ],
      ..direct
    };
    let conversation =
      backend.to_conversation(&with_deleted, &BTreeMap::new(), &MentionPreferences::default());
    assert_eq!(conversation.name, "Account removed, Bob Example");
    assert_eq!(backend.to_user(&deleted).display_name, "Account removed");
  }

  #[test]
  fn typing_is_read_from_the_shared_state_and_announced_as_a_command() {
    let me = id::<UserId>(1);
    let colleague = id::<UserId>(2);
    let conversation = id::<ConversationId>(10);
    let typing = crate::TypingState::default();
    let backend = CoreChatBackend::new(MemoryStore::new(), me, Box::new(ManualClock::new(10_000)))
      .with_typing(typing.clone());

    // What the client records from the gateway; the backend shares the same state.
    typing.note(conversation, None, colleague, 9_000);
    typing.note(conversation, None, me, 9_000);
    assert_eq!(
      backend.typing_users(conversation),
      vec![colleague],
      "never the user themself"
    );
    assert!(backend.typing_users(id::<ConversationId>(11)).is_empty());
    // A reply in a thread: in the answer for everywhere, under its thread only.
    let thread = id::<ThreadId>(70);
    let reader = id::<UserId>(3);
    typing.note(conversation, Some(thread), reader, 9_500);
    assert_eq!(backend.typing_users(conversation), vec![colleague]);
    assert_eq!(
      backend.typing_now(),
      vec![
        TypingNow {
          conversation,
          maybe_thread: None,
          users: vec![colleague],
        },
        TypingNow {
          conversation,
          maybe_thread: Some(thread),
          users: vec![reader],
        },
      ]
    );
    typing.note(
      conversation,
      None,
      colleague,
      10_000 - crate::typing::TYPING_TIMEOUT_MS,
    );
    assert!(
      backend.typing_users(conversation).is_empty(),
      "indicators run out"
    );

    backend.notify_typing(conversation, None);
    backend.notify_typing(conversation, Some(thread));
    assert_eq!(
      backend.drain_commands(),
      vec![
        CoreCommand::Typing {
          conversation,
          maybe_thread: None,
        },
        CoreCommand::Typing {
          conversation,
          maybe_thread: Some(thread),
        },
      ]
    );
  }

  mod chosen_ids {
    use super::*;
    use teamcraft_client_api::actions::MessagePriority;
    use teamcraft_client_api::model::pending_message_id;

    #[test]
    fn a_message_keeps_the_id_the_ui_showed_its_row_by() {
      let (backend, conversation) = backend();
      let chosen = ClientMessageId::from_bytes([7; 16]);

      backend.send_message(outgoing(conversation, "hello", Some(chosen)));

      let shown = backend.messages(conversation, 0, 10);
      assert_eq!(shown.len(), 1);
      assert_eq!(shown[0].id, pending_message_id(chosen));
      assert_eq!(shown[0].body, "hello");
    }

    #[test]
    fn the_same_id_twice_is_one_message() {
      let (backend, conversation) = backend();
      let chosen = ClientMessageId::from_bytes([7; 16]);

      backend.send_message(outgoing(conversation, "hello", Some(chosen)));
      backend.send_message(outgoing(conversation, "hello", Some(chosen)));

      assert_eq!(backend.message_count(conversation), 1);
      assert_eq!(records::outbox(backend.store_ref()).unwrap().len(), 1);
    }

    #[test]
    fn a_message_already_sent_is_not_queued_again() {
      let (backend, conversation) = backend();
      let chosen = ClientMessageId::from_bytes([7; 16]);
      backend.send_message(outgoing(conversation, "hello", Some(chosen)));
      // What a flush does once the server took it: the outbox entry goes, the message stays.
      let entry = records::outbox(backend.store_ref()).unwrap().remove(0);
      backend
        .store_ref()
        .delete(
          Table::Outbox,
          &records::outbox_key(conversation, entry.client_message_id),
        )
        .unwrap();

      backend.send_message(outgoing(conversation, "hello", Some(chosen)));

      assert!(records::outbox(backend.store_ref()).unwrap().is_empty());
      assert_eq!(backend.message_count(conversation), 1);
    }

    /// #2356: the UI shows a row under its outbox ID until its next read; a reply the user starts
    /// on it meanwhile still quotes it after the server took it.
    #[test]
    fn a_reply_to_a_row_the_server_took_meanwhile_quotes_it() {
      let (backend, conversation) = backend();
      let chosen = ClientMessageId::from_bytes([7; 16]);
      backend.send_message(outgoing(conversation, "the album", Some(chosen)));
      let shown_as = pending_message_id(chosen);
      // What a flush does once the server took it: the outbox entry goes, the message is numbered.
      let store = backend.store_ref();
      let entry = records::outbox(store).unwrap().remove(0);
      store
        .delete(
          Table::Outbox,
          &records::outbox_key(conversation, entry.client_message_id),
        )
        .unwrap();
      let mut sent = store.message(conversation, chosen).unwrap().unwrap();
      sent.maybe_server_id = Some(id::<MessageId>(500));
      store.upsert_message(&sent).unwrap();

      let mut reply = outgoing(conversation, "the door", None);
      reply.maybe_reply_to = Some(shown_as);
      backend.send_message(reply);

      let replies: Vec<_> = store
        .messages(conversation, MessageFilter::All)
        .unwrap()
        .into_iter()
        .filter_map(|stored| match stored.content {
          MessageContent::Text { body, meta, .. } if body == "the door" => Some(meta),
          _ => None,
        })
        .collect();
      assert_eq!(replies.len(), 1);
      let quoted = replies[0]
        .maybe_reply_to
        .as_ref()
        .expect("the reply quotes the row");
      assert_eq!(quoted.target, chosen);
      assert_eq!(quoted.excerpt, "the album");
    }

    /// #2744: a list keys the row by `maybe_pending_id ?: id`, so the swap to the server's ID keeps
    /// the row's key.
    #[test]
    fn a_confirmed_own_message_keeps_the_key_of_its_outbox_row() {
      let (backend, conversation) = backend();
      let chosen = ClientMessageId::from_bytes([7; 16]);
      backend.send_message(outgoing(conversation, "hello", Some(chosen)));
      let before = backend.messages(conversation, 0, 10).remove(0);
      assert_eq!(before.id, pending_message_id(chosen));
      assert_eq!(before.maybe_pending_id, None, "still pending: the ID is the key");

      let store = backend.store_ref();
      let entry = records::outbox(store).unwrap().remove(0);
      store
        .delete(
          Table::Outbox,
          &records::outbox_key(conversation, entry.client_message_id),
        )
        .unwrap();
      let mut sent = store.message(conversation, chosen).unwrap().unwrap();
      sent.maybe_server_id = Some(id::<MessageId>(500));
      store.upsert_message(&sent).unwrap();

      let after = backend.messages(conversation, 0, 10).remove(0);
      assert_eq!(after.id, id::<MessageId>(500));
      assert_eq!(after.maybe_pending_id, Some(before.id));
    }

    #[test]
    fn without_an_id_every_message_gets_its_own() {
      let (backend, conversation) = backend();

      backend.send_message(outgoing(conversation, "one", None));
      backend.send_message(outgoing(conversation, "two", None));

      assert_eq!(backend.message_count(conversation), 2);
    }

    fn backend() -> (CoreChatBackend<std::sync::Arc<MemoryStore>>, ConversationId) {
      let store = std::sync::Arc::new(MemoryStore::new());
      let backend = CoreChatBackend::new(store, id::<UserId>(1), Box::new(ManualClock::new(1_000)));
      (backend, id::<ConversationId>(10))
    }

    fn outgoing(
      conversation: ConversationId,
      body: &str,
      maybe_client_message_id: Option<ClientMessageId>,
    ) -> OutgoingMessage {
      OutgoingMessage {
        conversation,
        maybe_client_message_id,
        maybe_thread: None,
        body: body.to_owned(),
        maybe_reply_to: None,
        maybe_reply_attachment: None,
        priority: MessagePriority::Normal,
        wants_acknowledgement: false,
        is_silent: false,
        also_send_to_channel: false,
        files: Vec::new(),
        link_preview: Default::default(),
      }
    }
  }

  #[test]
  fn a_rejected_message_offers_retry_and_delete() {
    let store = std::sync::Arc::new(MemoryStore::new());
    let conversation = id::<ConversationId>(10);
    let backend = CoreChatBackend::new(store.clone(), id::<UserId>(1), Box::new(ManualClock::new(1_000)));
    backend.post_message(conversation, None, "hello");
    let posted = backend.messages(conversation, 0, 10).remove(0);
    let is_failed = || backend.message_extras(conversation, &[posted.id])[0].is_send_failed;
    assert!(!is_failed(), "a message on its way has not failed");

    // What the flush does when the server rejects the message for good.
    let mut entry = records::outbox(&store).unwrap().remove(0);
    let key = records::outbox_key(conversation, entry.client_message_id);
    entry.maybe_last_error = Some("rejected".into());
    records::put_json(store.as_ref(), Table::Outbox, &key, &entry).unwrap();
    assert!(is_failed());

    backend.drain_commands();
    backend.retry_send(conversation, posted.id);
    assert!(!is_failed());
    assert_eq!(backend.drain_commands(), vec![CoreCommand::FlushOutbox]);

    // Delete only takes back a failed message, never one that may still be on its way.
    backend.discard_unsent(conversation, posted.id);
    assert_eq!(records::outbox(&store).unwrap().len(), 1);
    records::put_json(store.as_ref(), Table::Outbox, &key, &entry).unwrap();
    backend.discard_unsent(conversation, posted.id);
    assert!(records::outbox(&store).unwrap().is_empty());
    assert!(
      backend.messages(conversation, 0, 10).is_empty(),
      "never sent, so nothing of it is left"
    );
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test]
  async fn commands_reach_the_server() {
    use crate::api::ServerApi;
    use crate::api::fake::FakeServer;
    use teamcraft_client_api::model::SidebarCategory;

    let server = FakeServer::new();
    let api = server.add_user("Alice");
    let store = std::sync::Arc::new(MemoryStore::new());
    let options = crate::EnrollmentOptions {
      device_name: "test".into(),
      secret: crate::EnrollmentSecret::Passphrase(teamcraft_crypto::secret::SecretBytes::new(
        b"passphrase".to_vec(),
      )),
      argon2: teamcraft_crypto::backup::Argon2Settings {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
      },
      maybe_attestation: None,
    };
    let mut client = crate::PendingEnrollment::new()
      .complete(
        api.clone(),
        store.clone(),
        Box::new(ManualClock::new(0)),
        Default::default(),
        options,
      )
      .await
      .unwrap();
    let space = api.list_spaces().await.unwrap().spaces[0].id;
    let channel = client.create_channel(space, "general").await.unwrap();
    let backend = CoreChatBackend::new(store.clone(), client.user_id(), Box::new(ManualClock::new(5)));

    backend.post_message(channel, None, "hi");
    backend.set_favorite(channel, true);
    for command in backend.drain_commands() {
      client.run_ui_command(command).await.unwrap();
    }
    backend.mark_read(channel);
    for command in backend.drain_commands() {
      client.run_ui_command(command).await.unwrap();
    }

    let conversation = backend.conversation(channel).unwrap();
    assert!(conversation.is_favorite);
    assert_eq!(conversation.category, SidebarCategory::Favorites);
    assert!(backend.messages(channel, 0, 1)[0].id.snowflake().get() & PENDING_ID_BIT == 0);
  }

  /// The web app runs a command in the split module of its part (#1413): a part's runner refuses
  /// the other parts' commands before anything reaches the server, and `run_ui_command` runs all.
  #[cfg(not(target_arch = "wasm32"))]
  #[tokio::test]
  async fn each_part_runs_only_its_own_commands() {
    use crate::api::ServerApi;
    use crate::api::fake::FakeServer;

    let server = FakeServer::new();
    let api = server.add_user("Alice");
    let options = crate::EnrollmentOptions {
      device_name: "test".into(),
      secret: crate::EnrollmentSecret::Passphrase(teamcraft_crypto::secret::SecretBytes::new(
        b"passphrase".to_vec(),
      )),
      argon2: teamcraft_crypto::backup::Argon2Settings {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
      },
      maybe_attestation: None,
    };
    let store = std::sync::Arc::new(MemoryStore::new());
    let mut client = crate::PendingEnrollment::new()
      .complete(
        api.clone(),
        store.clone(),
        Box::new(ManualClock::new(0)),
        Default::default(),
        options,
      )
      .await
      .unwrap();
    let space = api.list_spaces().await.unwrap().spaces[0].id;
    let channel = client.create_channel(space, "general").await.unwrap();
    let categories = || async { api.list_categories(space).await.unwrap().categories };

    let workspace = CoreCommand::CreateCategory {
      space,
      name: "Projects".into(),
    };
    assert_eq!(workspace.part(), CommandPart::Workspace);
    for refused in [
      client.run_shared_command(workspace.clone()).await,
      client.run_admin_command(workspace.clone()).await,
    ] {
      assert!(
        matches!(refused, Err(CoreError::InvalidRequest(_))),
        "{refused:?}"
      );
    }
    assert!(
      categories().await.is_empty(),
      "a refused command asks nothing of the server"
    );
    client.run_workspace_command(workspace).await.unwrap();
    assert_eq!(categories().await.len(), 1);
    client
      .run_ui_command(CoreCommand::CreateCategory {
        space,
        name: "Later".into(),
      })
      .await
      .unwrap();
    assert_eq!(categories().await.len(), 2);

    let shared = CoreCommand::MarkRead {
      conversation: channel,
    };
    assert_eq!(shared.part(), CommandPart::Shared);
    let refused = client.run_workspace_command(shared.clone()).await;
    assert!(
      matches!(refused, Err(CoreError::InvalidRequest(_))),
      "{refused:?}"
    );
    client.run_shared_command(shared).await.unwrap();
    let member = CoreCommand::SetFavorite {
      conversation: channel,
      is_favorite: true,
    };
    assert_eq!(member.part(), CommandPart::Member);
    let refused = client.run_shared_command(member.clone()).await;
    assert!(
      matches!(refused, Err(CoreError::InvalidRequest(_))),
      "{refused:?}"
    );
    client.run_member_command(member).await.unwrap();
    // The calendars run in their own module of the web app (`calendar_engine`), not the session's.
    let calendar = CoreCommand::Calendar(Box::new(
      teamcraft_client_api::calendar::view::CalendarCommand::EnsureDefault,
    ));
    assert_eq!(calendar.part(), CommandPart::Calendar);
    let refused = client.run_member_command(calendar).await;
    assert!(
      matches!(refused, Err(CoreError::InvalidRequest(_))),
      "{refused:?}"
    );
    assert_eq!(
      CoreCommand::DeleteOrgBackground {
        id: "7".parse().unwrap()
      }
      .part(),
      CommandPart::Admin
    );

    let settings = CoreCommand::RefreshOwnDevices;
    assert_eq!(settings.part(), CommandPart::Settings);
    let refused = client.run_shared_command(settings.clone()).await;
    assert!(
      matches!(refused, Err(CoreError::InvalidRequest(_))),
      "{refused:?}"
    );
    client.run_settings_command(settings).await.unwrap();
    let dialogs = CoreCommand::RefreshShareLinks {
      attachment: AttachmentId::from_snowflake(Snowflake::new(7).unwrap()),
    };
    assert_eq!(dialogs.part(), CommandPart::Dialogs);
    let refused = client.run_settings_command(dialogs.clone()).await;
    assert!(
      matches!(refused, Err(CoreError::InvalidRequest(_))),
      "{refused:?}"
    );
    // A file without links asks nothing of the server.
    client.run_dialogs_command(dialogs).await.unwrap();
  }

  #[test]
  fn out_of_range_pages_are_clipped() {
    let backend = CoreChatBackend::new(MemoryStore::new(), id(1), Box::new(ManualClock::new(0)));
    assert!(backend.messages(id(10), 5, 10).is_empty());
  }

  pub(super) fn id<T: Id>(raw: i64) -> T {
    T::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
