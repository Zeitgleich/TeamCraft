//! The UI's snapshot of the workspace, kept per conversation (issue #246).
//!
//! Building the whole [`ChatSnapshot`] reads every conversation's messages, members and people:
//! work that grows with the workspace. The [`SnapshotCache`] keeps the parts it built, re-reads
//! only what the store's writes touched ([`StoreChanges`]) and answers a reader with the parts that
//! differ from what it read last ([`SnapshotChanges`]). A new message costs one conversation's
//! re-read and an answer with one entry; a presence event one person's entry and the live state.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::live::LiveSnapshot;
use teamcraft_client_api::model::{ConversationId, Space, SpaceId, User, UserId};
use teamcraft_client_api::remote::{ChatSnapshot, SecuritySnapshot};
use teamcraft_client_api::security::{KeyBackupState, RecoveryMethod};
use teamcraft_client_api::snapshot_changes::{
  ConversationChange, ConversationIndex, SnapshotChanges, SnapshotCursor,
};
use teamcraft_crypto::backup::WrapMethod;
use teamcraft_proto::{
  ConversationKind as ConversationKindProto, ConversationResponse, MessageId, UserSummary,
};

use crate::account_data::AccountData;
#[cfg(not(target_arch = "wasm32"))]
use crate::attention::{AttentionInput, AttentionLedger, AttentionTotals, RowAttention};
use crate::client::{WRAPPED_KEYS_KEY, decode_wrapped_keys, stored_account_data};
use crate::error::CoreError;
use crate::notify_rules::MentionPreferences;
use crate::read_state::PresenceIndex;
use crate::records;
use crate::store::{LocalStore, StoreChanges, Table};
use crate::ui_backend::CoreChatBackend;

/// The parts of the snapshot as last built, each with the revision it last changed at.
pub struct SnapshotCache {
  /// Tells readers of an earlier cache (another tab's core, a restarted shell) to start over.
  epoch: u64,
  revision: u64,
  maybe_parts: Option<Parts>,
  /// The presence log by revision, so a reader gets what is newer than its cursor without a pass
  /// over the whole log on every presence change.
  presence: PresenceIndex,
}

struct Parts {
  me: Revised<User>,
  users: BTreeMap<UserId, Revised<User>>,
  /// When somebody last left the list of people.
  user_ids_at: u64,
  spaces: Revised<Vec<Space>>,
  conversations: BTreeMap<ConversationId, Revised<ConversationChange>>,
  /// When each conversation's messages were last written, entry changed or not: a thread reply
  /// or an edit leaves the entry as it was but changes what the reader shows of the feed.
  feeds: BTreeMap<ConversationId, u64>,
  order: Revised<Vec<ConversationId>>,
  security: Revised<SecuritySnapshot>,
  /// When the live state (counts, threads, presence log, receipts) was last written.
  live_at: u64,
  /// When muted conversations' mutes end by themselves: their entries change then without a
  /// write, so they are read again once the time has come.
  mute_ends: BTreeMap<ConversationId, i64>,
  /// The totals of docs/unread-model.md §4.5, taken per entry read again. For the apps (FFI) and
  /// the desktop shell; a browser's page keeps its own (teamcraft-ui `attention_totals`), so the
  /// browser's core, which a meeting guest downloads, doesn't carry it.
  #[cfg(not(target_arch = "wasm32"))]
  attention: AttentionLedger,
}

#[derive(Clone, Debug, PartialEq)]
struct Revised<T> {
  value: T,
  at: u64,
}

/// What every conversation entry reads, read once per refresh.
struct Shared {
  users: BTreeMap<UserId, UserSummary>,
  preferences: MentionPreferences,
  account: AccountData,
}

impl SnapshotCache {
  /// `epoch` must differ between caches a reader could meet in turn (the time of creation will do).
  pub fn new(epoch: u64) -> Self {
    Self {
      epoch,
      revision: 0,
      maybe_parts: None,
      presence: PresenceIndex::default(),
    }
  }

  /// The whole snapshot, after taking `changes`.
  pub fn snapshot<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: StoreChanges,
    security: impl FnOnce() -> Option<SecuritySnapshot>,
  ) -> ChatSnapshot {
    self.refresh(backend, changes, security);
    match &self.maybe_parts {
      Some(parts) => parts.snapshot(backend.live_snapshot()),
      // Invariant: `refresh` always leaves parts; a fresh read is the same thing anyway.
      None => ChatSnapshot::read(backend, SecuritySnapshot::default()),
    }
  }

  /// Takes `changes` and answers a reader at `maybe_since` with what differs: everything when the
  /// reader has nothing of this cache (`None`, or another epoch).
  pub fn changes_since<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: StoreChanges,
    security: impl FnOnce() -> Option<SecuritySnapshot>,
    maybe_since: Option<SnapshotCursor>,
  ) -> SnapshotChanges {
    self.refresh(backend, changes, security);
    self.answer(backend, maybe_since)
  }

  /// [`Self::changes_since`] for a host whose only thread is the UI's (web): a read of every
  /// conversation's entry (the first one, or after a change of everything) hands the thread back
  /// whenever it ran for `slice` ([`crate::platform::yield_now`]). On a large workspace whose
  /// counts must be read again (a rebuilt catalog) that read held the page for seconds (issue
  /// #2397). The caller must not let another refresh of this cache in until it returns; what the
  /// store writes meanwhile is in the next `changes`.
  pub async fn changes_since_sliced<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: StoreChanges,
    security: impl FnOnce() -> Option<SecuritySnapshot>,
    maybe_since: Option<SnapshotCursor>,
    slice: std::time::Duration,
  ) -> SnapshotChanges {
    let mut slices = Slices::new(backend, slice);
    let maybe_fresh = if self.needs_full_read(&changes) {
      let mut read = FullRead::begin(backend, self.revision + 1);
      loop {
        if let Some(response) = read.next() {
          count_ahead(backend, response, &read.shared, &mut slices).await;
        }
        let is_more = read.step(backend);
        slices.pass(backend).await;
        if !is_more {
          break;
        }
      }
      Some(read.finish(backend))
    } else {
      self.count_ahead_of_update(backend, &changes, &mut slices).await;
      None
    };
    self.refresh_with(backend, changes, security, maybe_fresh);
    self.answer(backend, maybe_since)
  }

  /// Counts ahead, a step at a time, the entries [`Parts::update`] reads again whose counts would
  /// read thousands of rows in one go (older history came in, issue #2437).
  async fn count_ahead_of_update<S: LocalStore>(
    &self,
    backend: &CoreChatBackend<S>,
    changes: &StoreChanges,
    slices: &mut Slices,
  ) {
    let Some(parts) = &self.maybe_parts else {
      return;
    };
    let known: Vec<ConversationId> = changes
      .conversations
      .iter()
      .copied()
      .filter(|conversation| parts.conversations.contains_key(conversation))
      .collect();
    if known.is_empty() {
      return;
    }
    let shared = Shared::read(backend, BTreeMap::new()).with_me(backend);
    for conversation in known {
      if let Some(response) = backend.conversation_raw(conversation) {
        count_ahead(backend, &response, &shared, slices).await;
      }
    }
  }

  /// What differs for a reader at `maybe_since`, from the parts as they are.
  fn answer<S: LocalStore>(
    &self,
    backend: &CoreChatBackend<S>,
    maybe_since: Option<SnapshotCursor>,
  ) -> SnapshotChanges {
    let (epoch, revision) = (self.epoch, self.revision);
    let Some(parts) = &self.maybe_parts else {
      return SnapshotChanges::default();
    };
    let Some(since) = maybe_since.filter(|since| since.epoch == epoch) else {
      let live = backend.live_snapshot();
      let presence = live.as_ref().map_or(0, |live| live.presence.revision);
      return SnapshotChanges {
        cursor: SnapshotCursor {
          epoch,
          revision,
          presence,
          // The host adds the screens' numbers it keeps (issue #2533).
          views: 0,
        },
        maybe_full: Some(Box::new(parts.snapshot(live))),
        ..SnapshotChanges::default()
      };
    };
    let mut answer = parts.changed_since(since.revision);
    let mut presence = since.presence;
    if parts.live_at > since.revision {
      let live = live_since(backend, &self.presence, since.presence);
      presence = live.presence.revision;
      answer.maybe_live = Some(live);
    }
    answer.cursor = SnapshotCursor {
      epoch,
      revision,
      presence,
      views: since.views,
    };
    answer
  }

  /// Re-reads what `changes` touched (everything the first time) under the next revision, which
  /// becomes current if anything differs. The security part is asked for only when it may have
  /// changed; `None` (a sync holds the client) keeps what is known.
  fn refresh<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: StoreChanges,
    security: impl FnOnce() -> Option<SecuritySnapshot>,
  ) {
    let maybe_fresh = self
      .needs_full_read(&changes)
      .then(|| Parts::read(backend, self.revision + 1));
    self.refresh_with(backend, changes, security, maybe_fresh);
  }

  #[cfg(not(target_arch = "wasm32"))]
  /// The totals of docs/unread-model.md §4.5 after taking `changes`: O(changed) besides the first
  /// read, which is the snapshot's own.
  pub fn attention_totals<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: StoreChanges,
    security: impl FnOnce() -> Option<SecuritySnapshot>,
  ) -> AttentionTotals {
    self.refresh(backend, changes, security);
    self
      .maybe_parts
      .as_ref()
      .map(|parts| parts.attention.totals())
      .unwrap_or_default()
  }

  #[cfg(not(target_arch = "wasm32"))]
  /// The app badge after taking `changes`, with the messages pushes announced that the store
  /// doesn't hold yet (docs/unread-model.md §4.6, [`crate::notified::pending_counts`]); `None`
  /// while nothing could be read.
  pub fn attention_app_badge_with<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: StoreChanges,
    security: impl FnOnce() -> Option<SecuritySnapshot>,
    pending: Vec<(ConversationId, crate::notified::PendingCounts)>,
  ) -> Option<u32> {
    self.refresh(backend, changes, security);
    self
      .maybe_parts
      .as_ref()
      .map(|parts| parts.attention.app_badge_with(pending))
  }

  #[cfg(not(target_arch = "wasm32"))]
  /// The rows whose attention changed after `revision` (0: all) after taking `changes`, with the
  /// revision to ask from next.
  pub fn attention_since<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: StoreChanges,
    security: impl FnOnce() -> Option<SecuritySnapshot>,
    revision: u64,
  ) -> (u64, Vec<(ConversationId, RowAttention)>) {
    self.refresh(backend, changes, security);
    self.maybe_parts.as_ref().map_or_else(
      || (0, Vec::new()),
      |parts| (parts.attention.revision(), parts.attention.rows_since(revision)),
    )
  }

  #[cfg(not(target_arch = "wasm32"))]
  /// How many rows the totals' ledger decided: what a change cost, for the tests that it is what
  /// the change touched.
  pub fn attention_evaluations(&self) -> u64 {
    self
      .maybe_parts
      .as_ref()
      .map_or(0, |parts| parts.attention.evaluations())
  }

  /// Whether taking `changes` reads every conversation's entry: the first time, or everything
  /// changed.
  fn needs_full_read(&self, changes: &StoreChanges) -> bool {
    self.maybe_parts.is_none() || changes.is_everything
  }

  /// [`Self::refresh`] with the full read it needs (`maybe_fresh`, read at the next revision).
  fn refresh_with<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: StoreChanges,
    security: impl FnOnce() -> Option<SecuritySnapshot>,
    maybe_fresh: Option<Parts>,
  ) {
    let _step = crate::timing::step("snapshot_refresh");
    let next = self.revision + 1;
    if changes.is_foreign {
      // Who another process announced is not noted either: the next update reads the whole log.
      self.presence = PresenceIndex::default();
    }
    backend.read(
      self
        .presence
        .update(backend.store_ref(), changes.announced.iter().copied()),
    );
    let maybe_security = if self.maybe_parts.is_none() || changes.is_security {
      security()
    } else {
      None
    };
    let mut is_changed = match (&mut self.maybe_parts, maybe_fresh) {
      (Some(parts), Some(fresh)) => parts.replace_with(fresh, changes.is_live, next),
      (Some(parts), None) => parts.update(backend, &changes, next),
      (None, maybe_fresh) => {
        self.maybe_parts = Some(maybe_fresh.unwrap_or_else(|| Parts::read(backend, next)));
        true
      },
    };
    if let Some(parts) = &mut self.maybe_parts {
      is_changed |= if changes.is_foreign {
        parts.note_every_feed(next)
      } else {
        parts.note_feeds(&changes.conversations, next)
      };
    }
    if let (Some(parts), Some(security)) = (&mut self.maybe_parts, maybe_security) {
      is_changed |= parts.security.set(security, next);
    }
    backend.flush_entry_tallies();
    if is_changed {
      self.revision = next;
    }
  }
}

impl Parts {
  /// Everything but the security part (the host's), read at `revision`.
  fn read<S: LocalStore>(backend: &CoreChatBackend<S>, revision: u64) -> Self {
    let mut read = FullRead::begin(backend, revision);
    while read.step(backend) {}
    read.finish(backend)
  }

  /// Takes a full re-read, keeping the revision of every part that came out the same. The security
  /// part stays (the caller's).
  fn replace_with(&mut self, fresh: Self, is_live: bool, revision: u64) -> bool {
    let mut is_changed = self.me.set(fresh.me.value, revision);
    let has_left = self.users.keys().any(|user| !fresh.users.contains_key(user));
    if has_left {
      self.user_ids_at = revision;
      is_changed = true;
    }
    let mut users = BTreeMap::new();
    for (id, user) in fresh.users {
      let mut part = self
        .users
        .remove(&id)
        .unwrap_or_else(|| Revised::new(user.value.clone(), revision));
      is_changed |= part.set(user.value, revision) || part.at == revision;
      users.insert(id, part);
    }
    self.users = users;
    is_changed |= self.spaces.set(fresh.spaces.value, revision);
    let mut conversations = BTreeMap::new();
    for (id, conversation) in fresh.conversations {
      let mut part = self
        .conversations
        .remove(&id)
        .unwrap_or_else(|| Revised::new(conversation.value.clone(), revision));
      is_changed |= part.set(conversation.value, revision) || part.at == revision;
      conversations.insert(id, part);
    }
    self.conversations = conversations;
    self.feeds.retain(|id, _| self.conversations.contains_key(id));
    is_changed |= self.order.set(fresh.order.value, revision);
    self.mute_ends = fresh.mute_ends;
    // Kept, not replaced: a reader of its rows goes on from its revision.
    #[cfg(not(target_arch = "wasm32"))]
    {
      self.attention.set_policy(fresh.attention.policy());
      self.attention.replace_all(fresh.attention.inputs());
    }
    if is_live {
      self.live_at = revision;
      is_changed = true;
    }
    is_changed
  }

  /// Notes that the messages of `conversations` were written at `revision`; returns whether any of
  /// them is a known conversation (a reader then has feeds to re-read).
  fn note_feeds(&mut self, conversations: &BTreeSet<ConversationId>, revision: u64) -> bool {
    let mut is_noted = false;
    for conversation in conversations {
      if self.conversations.contains_key(conversation) {
        self.feeds.insert(*conversation, revision);
        is_noted = true;
      }
    }
    is_noted
  }

  /// [`Self::note_feeds`] for all conversations: another process committed, and which feeds it
  /// wrote is unknown. A reader re-reads the window it shows, nothing more.
  fn note_every_feed(&mut self, revision: u64) -> bool {
    let conversations: BTreeSet<ConversationId> = self.conversations.keys().copied().collect();
    self.note_feeds(&conversations, revision)
  }

  /// Re-reads only the conversations and people `changes` name.
  fn update<S: LocalStore>(
    &mut self,
    backend: &CoreChatBackend<S>,
    changes: &StoreChanges,
    revision: u64,
  ) -> bool {
    let _step = crate::timing::step("snapshot_update");
    let mut is_changed = false;
    for user in &changes.users {
      let maybe_summary: Option<UserSummary> = backend.read(records::get_json(
        backend.store_ref(),
        Table::Users,
        &user.to_string(),
      ));
      let Some(summary) = maybe_summary else {
        continue;
      };
      let view = backend.to_user(&summary);
      if *user == backend.me_id() {
        is_changed |= self.me.set(view.clone(), revision);
      }
      match self.users.get_mut(user) {
        Some(part) => is_changed |= part.set(view, revision),
        None => {
          self.users.insert(*user, Revised::new(view, revision));
          is_changed = true;
        },
      }
    }
    let now = backend.now_ms();
    let unmuted = self
      .mute_ends
      .iter()
      .filter(|(_, end)| **end <= now)
      .map(|(conversation, _)| *conversation);
    let known: BTreeSet<ConversationId> = changes
      .conversations
      .iter()
      .copied()
      .chain(unmuted)
      .filter(|conversation| self.conversations.contains_key(conversation))
      .collect();
    if !known.is_empty() {
      let shared = Shared::read(backend, BTreeMap::new());
      for conversation in known {
        let maybe_response: Option<ConversationResponse> = backend.read(records::get_json(
          backend.store_ref(),
          Table::Conversations,
          &conversation.to_string(),
        ));
        let (Some(response), Some(part)) = (maybe_response, self.conversations.get_mut(&conversation)) else {
          continue;
        };
        let shared = shared.with_people_of(backend, &response);
        is_changed |= part.set(part_of(backend, &response, &shared), revision);
        #[cfg(not(target_arch = "wasm32"))]
        match attention_input(backend, &response, &part.value, &self.spaces.value) {
          Some(input) => self.attention.update(input),
          None => self.attention.remove(conversation),
        }
        match backend.mute_end(&response) {
          Some(end) => self.mute_ends.insert(conversation, end),
          None => self.mute_ends.remove(&conversation),
        };
      }
    }
    if changes.is_live {
      self.live_at = revision;
      is_changed = true;
    }
    is_changed
  }

  fn snapshot(&self, maybe_live: Option<LiveSnapshot>) -> ChatSnapshot {
    let entries: Vec<&ConversationChange> = self
      .order
      .value
      .iter()
      .filter_map(|id| self.conversations.get(id))
      .map(|part| &part.value)
      .collect();
    ChatSnapshot {
      me: self.me.value.clone(),
      users: self.users.values().map(|part| part.value.clone()).collect(),
      spaces: self.spaces.value.clone(),
      conversations: entries.iter().map(|entry| entry.conversation.clone()).collect(),
      message_counts: entries
        .iter()
        .map(|entry| (entry.conversation.id, entry.message_count))
        .collect(),
      last_activity: entries
        .iter()
        .filter_map(|entry| entry.maybe_last_activity.map(|at| (entry.conversation.id, at)))
        .collect(),
      security: self.security.value.clone(),
      maybe_live,
      index: ConversationIndex::default(),
    }
  }

  /// Every part that changed after `revision` (the live state is the caller's).
  fn changed_since(&self, revision: u64) -> SnapshotChanges {
    let is_newer = |at: u64| at > revision;
    SnapshotChanges {
      maybe_me: is_newer(self.me.at).then(|| self.me.value.clone()),
      users: self
        .users
        .values()
        .filter(|part| is_newer(part.at))
        .map(|part| part.value.clone())
        .collect(),
      maybe_user_ids: is_newer(self.user_ids_at).then(|| self.users.keys().copied().collect()),
      maybe_spaces: is_newer(self.spaces.at).then(|| self.spaces.value.clone()),
      conversations: self
        .order
        .value
        .iter()
        .filter_map(|id| self.conversations.get(id))
        .filter(|part| is_newer(part.at))
        .map(|part| part.value.clone())
        .collect(),
      // Those whose entry is sent anyway are re-read for it.
      feeds: self
        .feeds
        .iter()
        .filter(|(id, at)| {
          is_newer(**at) && self.conversations.get(*id).is_none_or(|part| !is_newer(part.at))
        })
        .map(|(id, _)| *id)
        .collect(),
      maybe_order: is_newer(self.order.at).then(|| self.order.value.clone()),
      maybe_security: is_newer(self.security.at).then(|| self.security.value.clone()),
      ..SnapshotChanges::default()
    }
  }
}

/// A read of every conversation's entry ([`Parts::read`]), one conversation per [`Self::step`], so
/// a host can hand its thread back in between ([`SnapshotCache::changes_since_sliced`]).
struct FullRead {
  _step: Option<crate::timing::Step>,
  revision: u64,
  shared: Shared,
  spaces: Vec<Space>,
  order: Vec<ConversationId>,
  /// The conversations still to read, in the order they are listed.
  remaining: VecDeque<ConversationResponse>,
  conversations: BTreeMap<ConversationId, Revised<ConversationChange>>,
  mute_ends: BTreeMap<ConversationId, i64>,
  me: User,
  /// The server's counts of every conversation, read once for the whole read (a conversation's
  /// hint changed meanwhile reaches the cache as a change of it).
  maybe_hints: Option<std::rc::Rc<crate::count_hint::KnownHints>>,
  #[cfg(not(target_arch = "wasm32"))]
  attention: AttentionLedger,
}

impl FullRead {
  fn begin<S: LocalStore>(backend: &CoreChatBackend<S>, revision: u64) -> Self {
    let step = crate::timing::step("snapshot_read_full");
    let shared = Shared::read(backend, backend.summaries());
    let spaces = backend.spaces();
    let responses = backend.conversations_raw();
    let order = order_of(&spaces, &responses);
    let mut by_id: BTreeMap<ConversationId, ConversationResponse> = responses
      .into_iter()
      .map(|response| (response.id, response))
      .collect();
    let remaining = order.iter().filter_map(|id| by_id.remove(id)).collect();
    Self {
      _step: step,
      revision,
      shared,
      spaces,
      order,
      remaining,
      conversations: BTreeMap::new(),
      mute_ends: BTreeMap::new(),
      me: backend.me(),
      maybe_hints: backend.read_count_hints(),
      #[cfg(not(target_arch = "wasm32"))]
      attention: AttentionLedger::new(backend.attention_policy()),
    }
  }

  /// The conversation the next [`Self::step`] reads.
  fn next(&self) -> Option<&ConversationResponse> {
    self.remaining.front()
  }

  /// Reads the next conversation's entry; false once none is left.
  fn step<S: LocalStore>(&mut self, backend: &CoreChatBackend<S>) -> bool {
    let Some(response) = self.remaining.pop_front() else {
      return false;
    };
    if let Some(end) = backend.mute_end(&response) {
      self.mute_ends.insert(response.id, end);
    }
    let part = backend.with_count_hints(self.maybe_hints.clone(), || {
      part_of(backend, &response, &self.shared)
    });
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(input) = attention_input(backend, &response, &part, &self.spaces) {
      self.attention.update(input);
    }
    self
      .conversations
      .insert(response.id, Revised::new(part, self.revision));
    !self.remaining.is_empty()
  }

  fn finish<S: LocalStore>(self, backend: &CoreChatBackend<S>) -> Parts {
    let revision = self.revision;
    let users = self
      .shared
      .users
      .values()
      .map(|summary| (summary.id, Revised::new(backend.to_user(summary), revision)))
      .collect();
    Parts {
      me: Revised::new(self.me, revision),
      users,
      user_ids_at: revision,
      spaces: Revised::new(self.spaces, revision),
      conversations: self.conversations,
      feeds: BTreeMap::new(),
      order: Revised::new(self.order, revision),
      security: Revised::new(SecuritySnapshot::default(), revision),
      live_at: revision,
      mute_ends: self.mute_ends,
      #[cfg(not(target_arch = "wasm32"))]
      attention: self.attention,
    }
  }
}

impl<T: PartialEq> Revised<T> {
  fn new(value: T, at: u64) -> Self {
    Self { value, at }
  }

  /// Takes `value`; returns whether it differs (then it changed at `revision`).
  fn set(&mut self, value: T, revision: u64) -> bool {
    if self.value == value {
      return false;
    }
    self.value = value;
    self.at = revision;
    true
  }
}

impl Shared {
  fn read<S: LocalStore>(backend: &CoreChatBackend<S>, users: BTreeMap<UserId, UserSummary>) -> Self {
    Self {
      users,
      preferences: backend.mention_preferences(),
      account: backend.read(crate::client::stored_account_data(backend.store_ref())),
    }
  }

  /// With the user alone: what an entry's counts read of the people (mentions).
  fn with_me<S: LocalStore>(mut self, backend: &CoreChatBackend<S>) -> Self {
    let me = backend.me_id();
    let maybe_summary: Option<UserSummary> = backend.read(records::get_json(
      backend.store_ref(),
      Table::Users,
      &me.to_string(),
    ));
    if let Some(summary) = maybe_summary {
      self.users.insert(me, summary);
    }
    self
  }

  /// With the people one conversation's entry names: its members and the user (mentions).
  fn with_people_of<S: LocalStore>(
    &self,
    backend: &CoreChatBackend<S>,
    response: &ConversationResponse,
  ) -> Self {
    let mut users = BTreeMap::new();
    for user in backend.members(response.id).into_iter().chain([backend.me_id()]) {
      let maybe_summary: Option<UserSummary> = backend.read(records::get_json(
        backend.store_ref(),
        Table::Users,
        &user.to_string(),
      ));
      if let Some(summary) = maybe_summary {
        users.insert(user, summary);
      }
    }
    Self {
      users,
      preferences: self.preferences.clone(),
      account: self.account.clone(),
    }
  }
}

#[cfg(not(target_arch = "wasm32"))]
/// What the totals read of a conversation's entry; `None` for one they don't count (a meeting
/// chat, a channel of a space the user left): as the UI's lists, DMs and the spaces' channels.
fn attention_input<S: LocalStore>(
  backend: &CoreChatBackend<S>,
  response: &ConversationResponse,
  part: &ConversationChange,
  spaces: &[Space],
) -> Option<AttentionInput> {
  let conversation = &part.conversation;
  let is_counted = conversation.kind.is_direct_like()
    || conversation
      .maybe_space
      .is_some_and(|space| spaces.iter().any(|known| known.id == space));
  is_counted.then(|| {
    backend.attention_input(
      response,
      crate::ui_backend::UnreadCounts {
        messages: conversation.unread_count,
        mentions: conversation.mention_count,
      },
    )
  })
}

/// One conversation's entry, count and newest message, from one read of its messages.
fn part_of<S: LocalStore>(
  backend: &CoreChatBackend<S>,
  response: &ConversationResponse,
  shared: &Shared,
) -> ConversationChange {
  let maybe_mark: Option<MessageId> = shared.account.unread_mark(response.id);
  let counts = backend.entry_counts(
    response,
    maybe_mark,
    shared.users.get(&backend.me_id()),
    &shared.preferences,
    backend.entry_need(),
  );
  ConversationChange {
    conversation: teamcraft_client_api::model::Conversation {
      maybe_draft_preview: shared.account.draft_preview(response.id),
      ..backend.conversation_view(response, &shared.users, counts.unread)
    },
    message_count: counts.messages,
    maybe_last_activity: counts.maybe_last_activity,
  }
}

/// Counts `response`'s entry ahead of [`part_of`] where that would read thousands of rows in one
/// go ([`CoreChatBackend::count_ahead`]), handing the thread back between the steps.
async fn count_ahead<S: LocalStore>(
  backend: &CoreChatBackend<S>,
  response: &ConversationResponse,
  shared: &Shared,
  slices: &mut Slices,
) {
  let maybe_mark = shared.account.unread_mark(response.id);
  let maybe_me = shared.users.get(&backend.me_id());
  let Some(mut ahead) = backend.count_ahead(response, maybe_mark, maybe_me, &shared.preferences) else {
    return;
  };
  while backend.count_ahead_step(&mut ahead, response, maybe_mark, maybe_me, &shared.preferences) {
    slices.pass(backend).await;
  }
}

/// Hands the thread back whenever the work since the last time ran for a slice
/// ([`crate::platform::yield_now`]).
struct Slices {
  slice_ms: i64,
  began_ms: i64,
}

impl Slices {
  fn new<S: LocalStore>(backend: &CoreChatBackend<S>, slice: std::time::Duration) -> Self {
    Self {
      slice_ms: i64::try_from(slice.as_millis()).unwrap_or(i64::MAX),
      began_ms: backend.now_ms(),
    }
  }

  async fn pass<S: LocalStore>(&mut self, backend: &CoreChatBackend<S>) {
    if backend.now_ms().saturating_sub(self.began_ms) >= self.slice_ms {
      crate::platform::yield_now().await;
      self.began_ms = backend.now_ms();
    }
  }
}

/// The conversations in the order the snapshot lists them: each space's channels, then direct and
/// group messages, then meeting chats (like [`ChatSnapshot::read`]). Without the meeting chats a
/// shell's UI could not show the chat of a meeting's call (#1141).
fn order_of(spaces: &[Space], responses: &[ConversationResponse]) -> Vec<ConversationId> {
  let in_space = |space: SpaceId| {
    responses
      .iter()
      .filter(move |response| response.maybe_space_id == Some(space))
  };
  let direct = responses.iter().filter(|response| {
    matches!(
      response.kind,
      ConversationKindProto::Dm | ConversationKindProto::Group
    )
  });
  let meetings = responses
    .iter()
    .filter(|response| response.kind == ConversationKindProto::Meeting);
  spaces
    .iter()
    .flat_map(|space| in_space(space.id))
    .chain(direct)
    .chain(meetings)
    .map(|response| response.id)
    .collect()
}

/// The live state with only the presence announcements newer than `presence`.
fn live_since<S: LocalStore>(
  backend: &CoreChatBackend<S>,
  index: &PresenceIndex,
  presence: u64,
) -> LiveSnapshot {
  let store = backend.store_ref();
  LiveSnapshot {
    threads: backend.read(crate::thread_read::summaries(store)),
    presence: backend.read(index.since(store, presence)),
    receipts: backend.read(crate::read_state::all_read_receipts(store)),
    delivered: backend.read(crate::read_state::all_delivered_to_others(store)),
    marks: backend.read(crate::read_state::marks(store)),
    meeting_notice_dismissals: backend.read(crate::read_state::meeting_notice_dismissals(store)),
  }
}

/// The key backup as the engine last stored it (e2ee.md §6, issue #410), for the security part of
/// the snapshot. `None` while this device doesn't know the wraps yet (before its first key bag
/// sync).
pub fn key_backup_state(store: &impl LocalStore) -> Result<Option<KeyBackupState>, CoreError> {
  let Some(blob) =
    records::get_json::<teamcraft_proto::Base64Bytes>(store, Table::SyncState, WRAPPED_KEYS_KEY)?
  else {
    return Ok(None);
  };
  let sync = records::load_sync_state(store)?;
  let mut recovery = Vec::new();
  let wraps = decode_wrapped_keys(blob.as_slice())?;
  let passkeys = teamcraft_crypto::backup::passkey_credentials(&wraps)
    .iter()
    .map(crate::passkey_wire::to_wire)
    .collect();
  for wrapped in wraps {
    let maybe_method = match wrapped.method() {
      WrapMethod::Passphrase => Some(RecoveryMethod::Passphrase),
      WrapMethod::RecoveryKey => Some(RecoveryMethod::RecoveryKey),
      WrapMethod::PasskeyPrf => Some(RecoveryMethod::Passkey),
      WrapMethod::OrgRecovery => Some(RecoveryMethod::Organization),
      // The device's own wrap restores nothing on another device, nor does a rotation's
      // hand-off to one of the user's devices (e2ee.md §6.6).
      WrapMethod::DeviceKeystore | WrapMethod::DeviceHandoff => None,
    };
    if let Some(method) = maybe_method
      && !recovery.contains(&method)
    {
      recovery.push(method);
    }
  }
  let account_data = stored_account_data(store)?;
  let maybe_passphrase_set_at = account_data
    .maybe_recovery_passphrase_set_at
    .filter(|_| recovery.contains(&RecoveryMethod::Passphrase));
  let maybe_recovery_key_set_at = account_data
    .maybe_recovery_key_set_at
    .filter(|_| recovery.contains(&RecoveryMethod::RecoveryKey));
  Ok(Some(KeyBackupState {
    is_stored: sync.key_bag_version > 0,
    has_pending_upload: sync.is_key_bag_dirty,
    recovery,
    maybe_passphrase_set_at,
    maybe_recovery_key_set_at,
    is_passphrase_allowed: crate::workspace::is_passphrase_allowed(store),
    passkeys,
  }))
}

/// Issue #1115: the iOS notification extension writes the shared store while the app stays alive.
#[cfg(test)]
#[cfg(all(feature = "sealed-sqlite", not(target_arch = "wasm32")))]
mod other_process {
  use std::sync::Arc;

  use teamcraft_client_api::snapshot_changes::SnapshotCursor;
  use teamcraft_crypto::secret::SymmetricKey;
  use teamcraft_proto::{
    ClientMessageId, ConversationResponse, ConversationVisibility, HistoryPolicy, Id, Snowflake,
  };

  use super::*;
  use crate::clock::ManualClock;
  use crate::store::{MessageContent, SealedSqliteStore, StaticKeySource, StoredMessage, TrackedStore};

  type Store = TrackedStore<Arc<SealedSqliteStore>>;

  /// The app's store, backend and cache, and the extension's connection to the same file.
  struct Fixture {
    directory: std::path::PathBuf,
    store: Store,
    backend: CoreChatBackend<Store>,
    cache: SnapshotCache,
    extension: SealedSqliteStore,
  }

  #[test]
  fn what_another_process_stored_shows_in_the_next_snapshot() {
    let mut fixture = Fixture::open();
    store_conversation(fixture.store.inner().as_ref(), "general");
    fixture.store.upsert_message(&message(1)).unwrap();
    let before = fixture.snapshot();
    assert_eq!(before.conversations[0].name, "general");
    assert_eq!(before.message_counts, [(conversation(), 1)]);

    store_conversation(&fixture.extension, "planning");
    fixture.extension.upsert_message(&message(2)).unwrap();

    let after = fixture.snapshot();
    assert_eq!(after.conversations[0].name, "planning");
    assert_eq!(after.message_counts, [(conversation(), 2)]);
  }

  #[test]
  fn a_reader_re_reads_the_feeds_after_another_process_committed() {
    let mut fixture = Fixture::open();
    store_conversation(fixture.store.inner().as_ref(), "general");
    let cursor = fixture.cursor();

    // The extension's push bookkeeping: nothing of the conversation's entry changes.
    fixture.extension.put(Table::Account, "shown", b"[]").unwrap();

    let answer = fixture.cache.changes_since(
      &fixture.backend,
      fixture.store.take_changes(),
      || None,
      Some(cursor),
    );
    assert!(answer.conversations.is_empty());
    assert_eq!(answer.feeds, [conversation()]);
    assert_ne!(answer.cursor.revision, cursor.revision);
  }

  #[test]
  fn no_other_process_means_nothing_to_re_read() {
    let mut fixture = Fixture::open();
    store_conversation(fixture.store.inner().as_ref(), "general");
    let cursor = fixture.cursor();

    let answer = fixture.cache.changes_since(
      &fixture.backend,
      fixture.store.take_changes(),
      || None,
      Some(cursor),
    );

    assert_eq!(answer.cursor.revision, cursor.revision);
    assert!(answer.feeds.is_empty());
  }

  impl Fixture {
    fn open() -> Self {
      let directory = std::env::temp_dir().join(format!(
        "teamcraft-snapshot-{}",
        rand_core::RngCore::next_u64(&mut rand_core::OsRng)
      ));
      std::fs::create_dir_all(&directory).unwrap();
      let path = directory.join("store.db");
      let key = SymmetricKey::generate(&mut rand_core::OsRng);
      let app = SealedSqliteStore::open(&path, &StaticKeySource::new(key.duplicate())).unwrap();
      let extension = SealedSqliteStore::open(&path, &StaticKeySource::new(key)).unwrap();
      let store = TrackedStore::with_message_cache(Arc::new(app), 1 << 20);
      let backend = CoreChatBackend::new(store.clone(), id(1), Box::new(ManualClock::new(0)));
      Self {
        directory,
        store,
        backend,
        cache: SnapshotCache::new(1),
        extension,
      }
    }

    fn snapshot(&mut self) -> ChatSnapshot {
      self
        .cache
        .snapshot(&self.backend, self.store.take_changes(), || None)
    }

    /// Has the cache built its parts and answers where a reader stands.
    fn cursor(&mut self) -> SnapshotCursor {
      self
        .cache
        .changes_since(&self.backend, self.store.take_changes(), || None, None)
        .cursor
    }
  }

  impl Drop for Fixture {
    fn drop(&mut self) {
      // Left behind in the system's temporary folder at worst.
      let _ = std::fs::remove_dir_all(&self.directory);
    }
  }

  fn store_conversation(store: &impl LocalStore, name: &str) {
    let response = ConversationResponse {
      maybe_strict: None,
      id: conversation(),
      maybe_space_id: None,
      kind: ConversationKindProto::Group,
      maybe_name: Some(name.into()),
      maybe_topic: None,
      maybe_description: None,
      visibility: ConversationVisibility::Public,
      history_policy: HistoryPolicy::Full,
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
      participants: Vec::new(),
      maybe_image: None,
    };
    records::put_json(
      store,
      Table::Conversations,
      &conversation().to_string(),
      &response,
    )
    .unwrap();
  }

  fn message(n: u8) -> StoredMessage {
    StoredMessage {
      conversation_id: conversation(),
      client_message_id: ClientMessageId::from_bytes([n; 16]),
      maybe_server_id: Some(id(i64::from(n))),
      sender_user_id: id(2),
      maybe_thread_id: None,
      sent_at_ms: i64::from(n),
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

  fn conversation() -> ConversationId {
    id(7)
  }

  fn id<T: Id>(raw: i64) -> T {
    T::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
