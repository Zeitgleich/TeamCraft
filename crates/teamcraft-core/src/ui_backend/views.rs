//! Stored conversations and messages turned into what the UI shows.

use std::collections::{BTreeMap, HashMap};

use super::counts::UnreadCounts;
use super::{CoreChatBackend, EntryDetail};
use crate::account_data::AccountData;
use crate::attention::RowAttention;
use crate::client::bookmarks_key;
use crate::entry_tally::EntryNeed;
use crate::error::CoreError;
use crate::imported::{Authorship, ImportSource, ImportedAuthor, ImportedOrigin};
use crate::notify_rules::MentionPreferences;
use crate::people_names::shown_name;
use crate::records::{self};
use crate::store::{
  BookmarkItem, CallLine, CallLineState, ConversationEvent, LocalStore, MessageContent, MessageFilter,
  StoredMessage, Table, Unreadable,
};
use teamcraft_client_api::model::{
  Bookmark, BookmarkKind, CallTile, CallTileState, Conversation, ConversationId, ConversationKind,
  CustomStatus, DeviceSetup, ImportedAuthorView, ImportedFrom, ImportedMark, MembershipIssue, Message,
  MessageKind, Placeholder, PresenceStatus, REACTORS_LIMIT, Reaction, SidebarCategory, SystemEvent, ThreadId,
  User, UserId, pending_message_id,
};
use teamcraft_proto::{
  ClientMessageId, ConversationKind as ConversationKindProto, ConversationResponse, ConversationVisibility,
  Id, MessageId, PresenceState, UserKind, UserSummary,
};

/// How a conversation event shows: the UI's system events where one fits ("X joined" with the added
/// person as author); other changes are [`MessageKind::Change`] without text, whose line the UI
/// reads from `MessageExtras::maybe_workspace_event`. An event of a newer version stays a message.
fn system_view(event: &ConversationEvent, sender: UserId) -> (MessageKind, UserId) {
  match event {
    ConversationEvent::Joined => (MessageKind::System(SystemEvent::Joined), sender),
    ConversationEvent::Left => (MessageKind::System(SystemEvent::Left), sender),
    ConversationEvent::MemberAdded { user, .. } => (MessageKind::System(SystemEvent::Joined), *user),
    ConversationEvent::MemberRemoved { user } => (MessageKind::System(SystemEvent::Left), *user),
    ConversationEvent::Renamed { name } => (
      MessageKind::System(SystemEvent::Renamed { name: name.clone() }),
      sender,
    ),
    ConversationEvent::TopicChanged { topic } => (
      MessageKind::System(SystemEvent::TopicChanged { topic: topic.clone() }),
      sender,
    ),
    // Lines the UI reads from the extras' workspace event; the kind says so before they arrive.
    ConversationEvent::Archived
    | ConversationEvent::Unarchived
    | ConversationEvent::MadePrivate
    | ConversationEvent::MadePublic
    | ConversationEvent::Moved { .. }
    | ConversationEvent::AdminJoined { .. }
    | ConversationEvent::ChangedWhileAway { .. }
    | ConversationEvent::CallMoved { .. } => (MessageKind::Change, sender),
    ConversationEvent::Call(line) => (
      MessageKind::Call(call_tile(line)),
      line.maybe_started_by.unwrap_or(sender),
    ),
    ConversationEvent::Unknown => (MessageKind::User, sender),
  }
}

/// How a call line shows (docs/notifications.md, "Calls in the timeline").
fn call_tile(line: &CallLine) -> CallTile {
  let state = match line.state {
    CallLineState::Ongoing => CallTileState::Ongoing,
    CallLineState::Ended { maybe_ended_at_ms } => CallTileState::Ended {
      maybe_duration_ms: maybe_ended_at_ms
        .and_then(|ended_at| u64::try_from(ended_at.saturating_sub(line.started_at_ms)).ok()),
    },
  };
  CallTile {
    call: line.call,
    state,
    is_missed: line.is_missed,
  }
}

/// The UI's kind of a conversation.
pub(super) fn view_kind(response: &ConversationResponse) -> ConversationKind {
  match (&response.kind, &response.visibility) {
    (ConversationKindProto::Dm, _) => ConversationKind::Direct,
    (ConversationKindProto::Group, _) => ConversationKind::Group,
    (_, _) if response.is_integration => ConversationKind::Integration,
    (_, ConversationVisibility::Public) => ConversationKind::Public,
    _ => ConversationKind::Private,
  }
}

/// What the messages of a conversation say about each other, gathered in one pass: a page of rows
/// would otherwise scan the whole conversation once per row for its reactions and replies.
pub(super) struct Relations<'a> {
  /// Reactions, poll votes and closes by the message they are about, in conversation order (the
  /// latest counts).
  pub(super) reactions: HashMap<ClientMessageId, Vec<&'a StoredMessage>>,
  /// Shown replies per thread.
  pub(super) replies: HashMap<ThreadId, usize>,
  /// The import account of the verified policy, whose imported messages show their origin.
  pub(super) maybe_importer: Option<UserId>,
}

impl<'a> Relations<'a> {
  /// No reactions and no replies.
  fn none(maybe_importer: Option<UserId>) -> Self {
    Self {
      reactions: HashMap::new(),
      replies: HashMap::new(),
      maybe_importer,
    }
  }

  pub(super) fn of(all: &'a [StoredMessage], maybe_importer: Option<UserId>) -> Self {
    let mut reactions: HashMap<ClientMessageId, Vec<&'a StoredMessage>> = HashMap::new();
    let mut replies: HashMap<ThreadId, usize> = HashMap::new();
    for message in all {
      if let Some(target) = message.relation_target() {
        reactions.entry(target).or_default().push(message);
      }
      if message.counts_as_reply()
        && let Some(thread) = message.maybe_thread_id
      {
        *replies.entry(thread).or_default() += 1;
      }
    }
    Self {
      reactions,
      replies,
      maybe_importer,
    }
  }

  /// From what the store's indexes say of a page's rows: `reactions` in display order, and the
  /// replies of each of `threads`.
  pub(super) fn indexed(
    reactions: &'a [StoredMessage],
    threads: &[ThreadId],
    counts: &[usize],
    maybe_importer: Option<UserId>,
  ) -> Self {
    let mut by_target: HashMap<ClientMessageId, Vec<&'a StoredMessage>> = HashMap::new();
    for message in reactions {
      if let Some(target) = message.relation_target() {
        by_target.entry(target).or_default().push(message);
      }
    }
    Self {
      reactions: by_target,
      replies: threads.iter().copied().zip(counts.iter().copied()).collect(),
      maybe_importer,
    }
  }

  fn reactions_to(&self, target: ClientMessageId) -> impl Iterator<Item = &'a StoredMessage> + '_ {
    self.reactions.get(&target).into_iter().flatten().copied()
  }

  fn reply_count(&self, thread: ThreadId) -> usize {
    self.replies.get(&thread).copied().unwrap_or(0)
  }
}

/// Aggregates reaction messages: the latest add/remove per (user, emoji) wins.
pub(super) fn reactions_of<'a>(
  target: ClientMessageId,
  messages: impl IntoIterator<Item = &'a StoredMessage>,
  me: UserId,
) -> Vec<Reaction> {
  // The latest state per (user, emoji) with its position, so the reactors come out in time order.
  let mut latest: HashMap<(UserId, String), (bool, usize)> = HashMap::new();
  // A custom emoji's picture, from the first reaction that names one for its `:shortcode:`.
  let mut pictures: HashMap<String, teamcraft_proto::CustomEmojiRef> = HashMap::new();
  for (position, message) in messages.into_iter().enumerate() {
    if let MessageContent::Reaction {
      target: reacted,
      emoji,
      is_added,
      maybe_custom,
    } = &message.content
      && *reacted == target
    {
      latest.insert((message.sender_user_id, emoji.clone()), (*is_added, position));
      if let Some(custom) = maybe_custom
        && custom.text() == *emoji
      {
        pictures.entry(emoji.clone()).or_insert_with(|| custom.clone());
      }
    }
  }
  let mut added: Vec<(usize, UserId, String)> = latest
    .into_iter()
    .filter(|(_, (is_added, _))| *is_added)
    .map(|((user, emoji), (_, position))| (position, user, emoji))
    .collect();
  added.sort_unstable();
  let mut by_emoji: BTreeMap<String, Reaction> = BTreeMap::new();
  for (_, user, emoji) in added {
    let maybe_custom = pictures.get(&emoji).cloned();
    let entry = by_emoji.entry(emoji.clone()).or_insert(Reaction {
      emoji,
      count: 0,
      reacted_by_me: false,
      reactors: Vec::new(),
      maybe_custom,
    });
    entry.count += 1;
    entry.reacted_by_me |= user == me;
    if entry.reactors.len() < REACTORS_LIMIT {
      entry.reactors.push(user);
    } else if user == me {
      // The viewer always shows, also past the cap; the oldest of the others makes room.
      entry.reactors.pop();
      entry.reactors.push(user);
    }
  }
  let mut reactions: Vec<Reaction> = by_emoji.into_values().collect();
  for reaction in &mut reactions {
    viewer_first(&mut reaction.reactors, me);
  }
  reactions
}

/// Moves the viewer to the front of `reactors`, keeping the order of the rest.
fn viewer_first(reactors: &mut [UserId], me: UserId) {
  if let Some(index) = reactors.iter().position(|user| *user == me) {
    reactors[..=index].rotate_right(1);
  }
}

/// The custom emoji a text message names (issue #207); those of its `:shortcode:` words only.
fn shown_custom_emoji(content: &MessageContent) -> Vec<teamcraft_proto::CustomEmojiRef> {
  match content {
    MessageContent::Text { meta, .. } => meta.custom_emoji.to_vec(),
    _ => Vec::new(),
  }
}

/// A sent sticker (issue #2132); the UI shows it while this device holds its picture.
fn shown_sticker(content: &MessageContent) -> Option<Box<teamcraft_proto::StickerRef>> {
  match content {
    MessageContent::Text { meta, .. } => meta.maybe_sticker.clone(),
    _ => None,
  }
}

/// How the list shows where an imported message came from; `importer` is its sender.
fn imported_mark(origin: &ImportedOrigin, importer: UserId) -> ImportedMark {
  ImportedMark {
    source: match origin.source {
      ImportSource::Synology => ImportedFrom::SynologyChat,
      ImportSource::Unknown => ImportedFrom::Other,
    },
    author: imported_author_view(&origin.author),
    importer,
  }
}

/// Who wrote an imported message, as the views show it.
pub(crate) fn imported_author_view(author: &ImportedAuthor) -> ImportedAuthorView {
  match author {
    ImportedAuthor::User { .. } => ImportedAuthorView::Person,
    ImportedAuthor::Named { name } => ImportedAuthorView::Named { name: name.clone() },
    ImportedAuthor::Deleted | ImportedAuthor::Unknown => ImportedAuthorView::Deleted,
  }
}

/// Adds the reactions an imported message brought (e2ee.md §4.10) to the live ones: each author
/// counts once per emoji, also one who reacted again here.
fn with_imported_reactions(
  mut reactions: Vec<Reaction>,
  maybe_origin: Option<&ImportedOrigin>,
  me: UserId,
) -> Vec<Reaction> {
  let Some(origin) = maybe_origin else {
    return reactions;
  };
  for imported in &origin.reactions {
    let mine = ImportedAuthor::User { user_id: me };
    let has_mine = imported.authors.contains(&mine);
    let imported_users: Vec<UserId> = imported
      .authors
      .iter()
      .filter_map(|author| match author {
        ImportedAuthor::User { user_id } => Some(*user_id),
        _ => None,
      })
      .collect();
    let count = u32::try_from(imported.authors.len()).unwrap_or(u32::MAX);
    match reactions
      .iter_mut()
      .find(|reaction| reaction.emoji == imported.emoji)
    {
      Some(live) => {
        // My live reaction and my imported one are the same person.
        let overlap = u32::from(has_mine && live.reacted_by_me);
        live.count = live.count.saturating_add(count).saturating_sub(overlap);
        live.reacted_by_me |= has_mine;
        for user in imported_users {
          if live.reactors.len() < REACTORS_LIMIT && !live.reactors.contains(&user) {
            live.reactors.push(user);
          }
        }
        viewer_first(&mut live.reactors, me);
      },
      None if count > 0 => reactions.push(Reaction {
        emoji: imported.emoji.clone(),
        count,
        reacted_by_me: has_mine,
        reactors: {
          let mut users = imported_users;
          users.truncate(REACTORS_LIMIT);
          viewer_first(&mut users, me);
          users
        },
        maybe_custom: None,
      }),
      None => {},
    }
  }
  reactions.sort_by(|left, right| left.emoji.cmp(&right.emoji));
  reactions
}

/// The ID the UI uses: the server's, for a line this device derived its place (a commit's ID, or
/// where a line about a change the server reports sits; time-ordered like the messages', and no
/// outbox message's), or a stable stand-in for outbox messages.
pub(crate) fn ui_message_id(message: &StoredMessage) -> MessageId {
  if let Some(id) = message.maybe_server_id {
    return id;
  }
  if let Some(at) = message.line_position() {
    return at;
  }
  pending_message_id(message.client_message_id)
}

/// What the apps show for a message this device can't read (issue #888).
fn placeholder_view(unreadable: Unreadable) -> Placeholder {
  match unreadable {
    Unreadable::Waiting { .. } => Placeholder::Waiting,
    Unreadable::Failed => Placeholder::Failed,
    // A state of a newer version: not shown as a wait without end.
    Unreadable::NotAvailable | Unreadable::Unknown => Placeholder::NotAvailable,
  }
}

/// A channel member as the UI shows them: the server's role, with who appointed it only where the
/// verified log says so (#877).
pub(super) fn channel_member_view(
  signed: &crate::channel_roles::ChannelRoleState,
  user: UserId,
  server_role: teamcraft_proto::ChannelRole,
  is_guest: bool,
) -> teamcraft_client_api::model::ChannelMember {
  // The line says how the role shown came about: only the role the verified log gives, on a member
  // who isn't a guest (a guest is a member whatever is signed).
  let is_shown_role_verified = !is_guest && signed.role_of(user) == server_role;
  teamcraft_client_api::model::ChannelMember {
    user,
    maybe_appointer: if is_shown_role_verified {
      role_appointer(signed, user)
    } else {
      None
    },
    role: server_role,
  }
}

/// The signer of the entry that gave `user` their verified role, with the authority it held.
fn role_appointer(
  signed: &crate::channel_roles::ChannelRoleState,
  user: UserId,
) -> Option<teamcraft_client_api::model::RoleAppointer> {
  use crate::channel_roles::AppointmentAuthority;
  use teamcraft_client_api::model::{AppointerAuthority, RoleAppointer};
  let appointment = signed.appointment_of(user)?;
  let authority = match appointment.authority {
    AppointmentAuthority::WorkspaceOwner => AppointerAuthority::WorkspaceOwner,
    AppointmentAuthority::WorkspaceAdmin => AppointerAuthority::WorkspaceAdmin,
    AppointmentAuthority::ChannelAdmin => AppointerAuthority::ChannelAdmin,
    // A founder's claim is trust on first use, and an authority a newer build wrote is unknown:
    // neither is somebody's appointment this build can vouch for.
    AppointmentAuthority::Founder | AppointmentAuthority::Unknown => return None,
  };
  Some(RoleAppointer {
    user: appointment.by,
    authority,
  })
}

fn presence_status(state: PresenceState) -> PresenceStatus {
  PresenceStatus::from(&state)
}

/// Avatar colour derived from the ID, stable across devices.
pub(super) fn hue(id: impl Id) -> u16 {
  u16::try_from(id.snowflake().get().rem_euclid(360)).unwrap_or(0)
}

impl<S: LocalStore> CoreChatBackend<S> {
  /// A message as a list shows it but without its reactions and replies: what search filters on
  /// (author, text, time, thread), without reading anything else of the conversation.
  pub(crate) fn bare_message_view(&self, stored: &StoredMessage, maybe_importer: Option<UserId>) -> Message {
    self.to_message_among(stored, &Relations::none(maybe_importer))
  }

  /// Messages of any conversations as a list shows them, in the order given (search hits, issue
  /// #154): their reactions and replies come from the store's indexes where it keeps them, so a hit
  /// in a big channel doesn't read the channel whole.
  pub(crate) fn scattered_message_views(&self, stored: &[&StoredMessage]) -> Vec<Message> {
    let maybe_importer = self.importer();
    let mut by_conversation: BTreeMap<ConversationId, Vec<usize>> = BTreeMap::new();
    for (at, message) in stored.iter().enumerate() {
      by_conversation
        .entry(message.conversation_id)
        .or_default()
        .push(at);
    }
    let mut views: Vec<Option<Message>> = vec![None; stored.len()];
    for (conversation, positions) in by_conversation {
      let rows: Vec<&StoredMessage> = positions.iter().map(|&at| stored[at]).collect();
      if self.store.indexes_feed() {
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
        for (&at, row) in positions.iter().zip(&rows) {
          views[at] = Some(self.to_message_among(row, &relations));
        }
      } else {
        let all = self.read(
          self
            .store
            .messages(conversation, MessageFilter::All)
            .map_err(CoreError::from),
        );
        let relations = Relations::of(&all, maybe_importer);
        for (&at, row) in positions.iter().zip(&rows) {
          views[at] = Some(self.to_message_among(row, &relations));
        }
      }
    }
    views.into_iter().flatten().collect()
  }

  pub(crate) fn to_user(&self, summary: &UserSummary) -> User {
    let maybe_presence: Option<PresenceState> = self.read(records::get_json(
      &self.store,
      Table::Presence,
      &summary.id.to_string(),
    ));
    User {
      id: summary.id,
      username: summary.maybe_username.clone().unwrap_or_default(),
      display_name: shown_name(summary),
      presence: maybe_presence.map_or(PresenceStatus::Offline, presence_status),
      maybe_custom_status: self.custom_status_of(summary.id),
      avatar_hue: hue(summary.id),
      is_guest: summary.kind == UserKind::Guest,
      is_bot: summary.kind == UserKind::Bot,
      maybe_organization: summary.maybe_organization.clone(),
      is_deactivated: summary.is_deactivated,
      is_deleted: summary.is_deleted,
      device_setup: DeviceSetup::from_directory(summary.maybe_has_devices, summary.is_awaiting_first_sign_in),
      maybe_email: summary.maybe_email.clone(),
    }
  }

  /// The person's custom status from the presence log (what the server last announced, or the
  /// user's own change while it waits for the server). It keeps its end: the UI stops showing it
  /// once that passed, before the server's announcement that it ended arrives.
  pub(super) fn custom_status_of(&self, user: UserId) -> Option<CustomStatus> {
    let maybe_entry: Option<teamcraft_proto::live::RevisedPresence> = self.read(records::get_json(
      &self.store,
      Table::AnnouncedPresence,
      &user.to_string(),
    ));
    maybe_entry
      .and_then(|entry| entry.presence.maybe_status)
      .and_then(|status| CustomStatus::from_wire(&status))
  }

  /// One conversation's entry, on its own: for a list, [`Self::conversations_where`] reads what
  /// all entries share once.
  pub(crate) fn to_conversation(
    &self,
    response: &ConversationResponse,
    users: &BTreeMap<UserId, UserSummary>,
    preferences: &MentionPreferences,
  ) -> Conversation {
    let _step = crate::timing::step("to_conversation");
    let conversation = self.listed_conversation(
      response,
      users,
      preferences,
      &self.account_data(),
      EntryDetail::Full,
    );
    self.flush_entry_tallies();
    conversation
  }

  /// A conversation's entry from what a pass read once. Callers [`Self::flush_entry_tallies`]
  /// when done.
  pub(crate) fn listed_conversation(
    &self,
    response: &ConversationResponse,
    users: &BTreeMap<UserId, UserSummary>,
    preferences: &MentionPreferences,
    account: &AccountData,
    detail: EntryDetail,
  ) -> Conversation {
    // An entry shows the unread counts alone.
    let counts = self.entry_counts(
      response,
      account.unread_mark(response.id),
      users.get(&self.me),
      preferences,
      EntryNeed::Unread,
    );
    Conversation {
      maybe_draft_preview: account.draft_preview(response.id),
      ..self.conversation_view_of(response, users, counts.unread, detail)
    }
  }

  /// A conversation's entry with its unread messages already picked.
  pub(crate) fn conversation_view(
    &self,
    response: &ConversationResponse,
    users: &BTreeMap<UserId, UserSummary>,
    unread: UnreadCounts,
  ) -> Conversation {
    self.conversation_view_of(response, users, unread, EntryDetail::Full)
  }

  /// [`Self::conversation_view`] with as much as `detail` asks for.
  fn conversation_view_of(
    &self,
    response: &ConversationResponse,
    users: &BTreeMap<UserId, UserSummary>,
    unread: UnreadCounts,
    detail: EntryDetail,
  ) -> Conversation {
    let _step = crate::timing::step("conversation_view");
    let is_listed_only = detail == EntryDetail::List
      && !matches!(
        response.kind,
        ConversationKindProto::Dm | ConversationKindProto::Group
      );
    let mut member_ids = if is_listed_only {
      Vec::new()
    } else {
      self.members(response.id)
    };
    let is_notes_to_self = response.is_notes_to_self(self.me);
    // The import account is no person of a DM or the notes: the banner tells about it instead
    // (e2ee.md §4.10).
    if let Some(importer) = self.dm_importer(response, &member_ids) {
      member_ids.retain(|user| *user != importer);
    }
    // Notes to self (a DM of one): known from the conversation itself before any member list.
    if member_ids.is_empty() && is_notes_to_self {
      member_ids = vec![self.me];
    }
    let kind = view_kind(response);
    // docs/unread-model.md §4.5: the integration rule and the mute, by the one rule.
    let attention = RowAttention::of(&self.attention_input(response, unread));
    let is_favorite = response
      .maybe_my_membership
      .as_ref()
      .is_some_and(|membership| membership.is_favorite);
    let category = if is_favorite {
      SidebarCategory::Favorites
    } else if kind.is_direct_like() {
      SidebarCategory::DirectMessages
    } else {
      SidebarCategory::Channels
    };
    let name = response.maybe_name.clone().unwrap_or_else(|| {
      // DMs and group DMs are named after the other people.
      let mut others: Vec<String> = member_ids
        .iter()
        .filter(|user| **user != self.me)
        .filter_map(|user| users.get(user).map(shown_name))
        .collect();
      if others.is_empty() {
        // The member list is not loaded yet (a sync catching up, issue #247): the conversation
        // list names the other people too.
        others = response
          .participants
          .iter()
          .filter(|user| user.id != self.me)
          .map(shown_name)
          .collect();
      }
      others.sort();
      others.join(", ")
    });
    Conversation {
      id: response.id,
      maybe_space: response.maybe_space_id,
      kind,
      category,
      name,
      topic: response.maybe_topic.clone().unwrap_or_default(),
      member_ids,
      unread_count: attention.unread,
      mention_count: unread.mentions,
      is_favorite,
      is_muted: attention.is_muted,
      can_post: response.may_post(),
      bookmarks: if detail == EntryDetail::List {
        Vec::new()
      } else {
        self.bookmarks_of(response.id)
      },
      is_catching_up: self.is_catching_up(response.id),
      is_notes_to_self,
      is_archived: response.is_archived,
      is_imported: response.maybe_imported_through.is_some(),
      maybe_permissions: response.maybe_my_permissions.clone(),
      has_only_deactivated_others: response.has_only_deactivated_others(self.me, |participant| {
        users
          .get(&participant.id)
          .map_or(participant.is_deactivated, |user| user.is_deactivated)
      }),
      maybe_image_version: response.maybe_image.as_ref().map(|image| image.version.clone()),
      maybe_draft_preview: None,
      maybe_inactivity: response.maybe_inactivity.clone(),
    }
  }

  /// The policy's import account when it is a member of this DM, group DM or notes without being a
  /// participant (e2ee.md §4.10).
  fn dm_importer(&self, response: &ConversationResponse, members: &[UserId]) -> Option<UserId> {
    if !matches!(
      response.kind,
      ConversationKindProto::Dm | ConversationKindProto::Group
    ) {
      return None;
    }
    let importer = self.importer()?;
    let is_participant = response.participants.iter().any(|user| user.id == importer);
    let is_member = response.maybe_importer_user_id == Some(importer) || members.contains(&importer);
    (is_member && !is_participant).then_some(importer)
  }

  /// Members of a DM, group DM or the notes who are no participants: the import account while it
  /// imports, anybody else as a warning (e2ee.md §4.10).
  pub(super) fn outsider_issues(&self, conversation: ConversationId) -> Vec<MembershipIssue> {
    let maybe_response: Option<ConversationResponse> = self.read(records::get_json(
      &self.store,
      Table::Conversations,
      &conversation.to_string(),
    ));
    let Some(response) = maybe_response else {
      return Vec::new();
    };
    if !matches!(
      response.kind,
      ConversationKindProto::Dm | ConversationKindProto::Group
    ) || response.participants.is_empty()
    {
      return Vec::new();
    }
    let maybe_importer = self.importer();
    let mut outsiders: Vec<UserId> = self.members(conversation);
    if let Some(importer) = response.maybe_importer_user_id
      && !outsiders.contains(&importer)
    {
      outsiders.push(importer);
    }
    outsiders
      .into_iter()
      .filter(|user| {
        !response
          .participants
          .iter()
          .any(|participant| participant.id == *user)
      })
      .map(|user| {
        if Some(user) == maybe_importer {
          MembershipIssue::ImportInProgress { importer: user }
        } else {
          MembershipIssue::ReadByOutsider { user }
        }
      })
      .collect()
  }

  /// The bookmarks bar of a conversation, as the newest applied `Bookmarks` message set it.
  fn bookmarks_of(&self, conversation: ConversationId) -> Vec<Bookmark> {
    let items: Vec<BookmarkItem> =
      records::get_json(&self.store, Table::Account, &bookmarks_key(conversation))
        .ok()
        .flatten()
        .unwrap_or_default();
    items
      .into_iter()
      .map(|item| {
        let maybe_message = item.maybe_message.and_then(|client_id| {
          self
            .store
            .message(conversation, client_id)
            .ok()
            .flatten()
            .map(|stored| ui_message_id(&stored))
        });
        Bookmark {
          emoji: item.emoji,
          title: item.title,
          kind: if maybe_message.is_some() {
            BookmarkKind::File
          } else {
            BookmarkKind::Link
          },
          url: item.url,
          maybe_message,
        }
      })
      .collect()
  }

  /// The source a message shows (docs/bridge.md, "Source identity"), checked to come from a bot.
  fn source_of(&self, stored: &StoredMessage) -> Option<Box<teamcraft_client_api::model::MessageSource>> {
    let MessageContent::Text { meta, .. } = &stored.content else {
      return None;
    };
    let identity = meta.maybe_source.as_deref()?;
    let is_bot = self.read(crate::integration_sources::is_known_bot(
      &self.store,
      stored.sender_user_id,
    ));
    let shown = crate::integration_sources::shown_source(identity, is_bot)?;
    Some(Box::new(teamcraft_client_api::model::MessageSource {
      name: shown.name,
      maybe_picture_sha256: shown.maybe_picture_sha256,
    }))
  }

  pub(crate) fn to_message(&self, stored: &StoredMessage, all: &[StoredMessage]) -> Message {
    self.to_message_among(stored, &Relations::of(all, self.importer()))
  }

  /// [`Self::to_message`] for one of many rows of the same conversation, with its reactions and
  /// replies gathered once for all of them.
  pub(super) fn to_message_among(&self, stored: &StoredMessage, relations: &Relations<'_>) -> Message {
    let id = ui_message_id(stored);
    let body = match &stored.content {
      // Text sent with files names them when it has no text of its own (search: `has:file`).
      MessageContent::Text { body, meta, .. } if body.is_empty() && !meta.attachments.is_empty() => meta
        .attachments
        .iter()
        .map(|attachment| attachment.file_name.clone())
        .collect::<Vec<_>>()
        .join(" "),
      // Its files are still going up, or failed: only the sender's device knows them.
      content @ MessageContent::Text { body, .. }
        if content.is_blank() && stored.sender_user_id == self.me =>
      {
        self.own_upload_names(stored).unwrap_or_else(|| body.clone())
      },
      MessageContent::Text { body, .. } => body.clone(),
      // The UI recognizes files by their name in the body (search filter `has:file`).
      MessageContent::File { attachment } => attachment.file_name.clone(),
      MessageContent::Reaction { .. }
      | MessageContent::PollVote { .. }
      | MessageContent::PollClose { .. }
      | MessageContent::Edit { .. }
      | MessageContent::Delete { .. }
      | MessageContent::Pin { .. }
      | MessageContent::Bookmarks { .. }
      | MessageContent::Canvas { .. }
      | MessageContent::Event { .. }
      | MessageContent::Deleted
      | MessageContent::IndexSegment { .. }
      | MessageContent::IntegrationSource { .. }
      | MessageContent::Notetaker { .. }
      | MessageContent::ChannelRolesEntry { .. }
      | MessageContent::Unknown => String::new(),
    };
    // Shown with its original author and time only from the import account (e2ee.md §4.10).
    let authorship = Authorship::of(stored, relations.maybe_importer);
    let (kind, author) = match &stored.content {
      MessageContent::Event {
        event: ConversationEvent::Call(line),
      } => (
        MessageKind::Call(call_tile(line)),
        line.maybe_started_by.unwrap_or(stored.sender_user_id),
      ),
      MessageContent::Event { event } => system_view(event, stored.sender_user_id),
      _ => (MessageKind::User, authorship.author),
    };
    let maybe_origin = authorship.maybe_origin;
    let maybe_imported = maybe_origin.map(|origin| imported_mark(origin, stored.sender_user_id));
    let maybe_source = self.source_of(stored).filter(|_| maybe_origin.is_none());
    let reply_count = stored.maybe_server_id.map_or(0, |server_id| {
      relations.reply_count(ThreadId::from_snowflake(server_id.snowflake()))
    });
    // Sent without its files by an older version (#2820): neither deleted nor a change.
    let is_empty = stored.content.is_blank() && stored.maybe_server_id.is_some() && body.trim().is_empty();
    let maybe_placeholder = stored
      .maybe_unreadable
      .map(placeholder_view)
      .or(is_empty.then_some(Placeholder::Empty));
    Message {
      id,
      conversation: stored.conversation_id,
      author,
      kind,
      sent_at: authorship.sent_at_ms,
      body,
      is_edited: stored.is_edited || maybe_origin.is_some_and(|origin| origin.maybe_edited_at_ms.is_some()),
      reactions: with_imported_reactions(
        reactions_of(
          stored.client_message_id,
          relations.reactions_to(stored.client_message_id),
          self.me,
        ),
        maybe_origin,
        self.me,
      ),
      reply_count: u32::try_from(reply_count).unwrap_or(u32::MAX),
      maybe_thread: stored.maybe_thread_id,
      maybe_imported,
      maybe_source,
      maybe_placeholder,
      group_mentions: crate::group_mentions::shown_group_mentions(&stored.content),
      custom_emoji: shown_custom_emoji(&stored.content),
      mentions_me: matches!(&stored.content, MessageContent::Text { mentions, .. } if mentions.contains(&self.me)),
      maybe_poll: crate::polls::poll_of(stored).map(|spec| Box::new(self.poll_view(stored, spec, relations))),
      maybe_sticker: shown_sticker(&stored.content),
      maybe_pending_id: (stored.maybe_server_id.is_some() && stored.sender_user_id == self.me)
        .then(|| pending_message_id(stored.client_message_id)),
    }
  }

  /// The poll `stored` (whose spec is `spec`) as the user sees it: a named poll counted from the
  /// votes this device holds, an anonymous one from what it last read of its ballot box (asked for
  /// once when it read nothing yet, e2ee.md §4.12.1).
  fn poll_view(
    &self,
    stored: &StoredMessage,
    spec: &teamcraft_proto::PollSpec,
    relations: &Relations<'_>,
  ) -> teamcraft_client_api::polls::PollView {
    let moderators = self.poll_moderators(stored.conversation_id);
    if crate::polls::anonymous_poll_of(stored).is_none() {
      return crate::polls::tally(
        stored,
        spec,
        relations.reactions_to(stored.client_message_id),
        self.me,
        &moderators,
        self.now_ms(),
      );
    }
    let maybe_box = self
      .read(
        crate::polls::stored_ballot_box(&self.store, stored.conversation_id, stored.client_message_id)
          .map(Some),
      )
      .flatten();
    // Read once when nothing was read yet, and when the closing time passed but this device
    // hasn't seen the box closed: the ballots come with the close.
    let is_close_unseen = spec
      .maybe_closes_at_ms
      .is_some_and(|closes_at| closes_at <= self.now_ms())
      && maybe_box.as_ref().is_some_and(|record| !record.is_closed);
    if (maybe_box.is_none() || is_close_unseen) && stored.maybe_server_id.is_some() {
      self.request_ballot_box(stored.conversation_id, stored.client_message_id);
    }
    crate::polls::anonymous_tally(
      stored,
      spec,
      maybe_box.as_ref(),
      self.me,
      &moderators,
      self.now_ms(),
    )
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::Snowflake;

  use super::*;
  use crate::client::ForwardScope;
  use crate::clock::ManualClock;
  use crate::store::MemoryStore;
  use crate::ui_backend::tests::{id, plain};
  use teamcraft_client_api::backend::ChatBackend;

  mod channel_member_views {
    use teamcraft_client_api::model::{AppointerAuthority, RoleAppointer};
    use teamcraft_proto::{Base64Bytes, ChannelRole, ChannelRoleAssignment};

    use super::*;
    use crate::channel_roles::{AppointmentAuthority, ChannelRoleState, RoleAppointment};

    #[test]
    fn a_verified_role_names_who_appointed_it() {
      let state = state_with(AppointmentAuthority::WorkspaceAdmin, true);
      let view = channel_member_view(&state, id(2), ChannelRole::Admin, false);
      assert_eq!(
        view.maybe_appointer,
        Some(RoleAppointer {
          user: id(9),
          authority: AppointerAuthority::WorkspaceAdmin,
        })
      );
    }

    #[test]
    fn the_authority_tells_owners_workspace_admins_and_channel_admins_apart() {
      for (authority, expected) in [
        (
          AppointmentAuthority::WorkspaceOwner,
          AppointerAuthority::WorkspaceOwner,
        ),
        (
          AppointmentAuthority::ChannelAdmin,
          AppointerAuthority::ChannelAdmin,
        ),
      ] {
        let view = channel_member_view(&state_with(authority, true), id(2), ChannelRole::Admin, false);
        assert_eq!(view.maybe_appointer.map(|found| found.authority), Some(expected));
      }
    }

    #[test]
    fn a_role_only_the_server_lists_names_nobody() {
      // The server says Bob is an admin, the verified log says he isn't: unverified, so no claim.
      let view = channel_member_view(&ChannelRoleState::default(), id(2), ChannelRole::Admin, false);
      assert_eq!(view.maybe_appointer, None);
      // Not even when a stale appointment of the same user is around.
      let mut state = state_with(AppointmentAuthority::ChannelAdmin, true);
      state.assignments.clear();
      let view = channel_member_view(&state, id(2), ChannelRole::Admin, false);
      assert_eq!(view.maybe_appointer, None);
    }

    #[test]
    fn a_claim_an_unanchored_appointment_and_an_unknown_authority_name_nobody() {
      for (authority, is_anchored) in [
        (AppointmentAuthority::Founder, true),
        (AppointmentAuthority::Unknown, true),
        // Backdated against a roster too old now, a founder's second entry, a roster with no time.
        (AppointmentAuthority::WorkspaceAdmin, false),
        (AppointmentAuthority::ChannelAdmin, false),
      ] {
        let state = state_with(authority, is_anchored);
        assert_eq!(
          channel_member_view(&state, id(2), ChannelRole::Admin, false).maybe_appointer,
          None,
          "{authority:?} anchored: {is_anchored}"
        );
      }
    }

    #[test]
    fn the_line_never_contradicts_the_role_shown() {
      let signed = state_with(AppointmentAuthority::WorkspaceAdmin, true);
      // The server lists a signed admin as a member (a space admin's unsigned demotion).
      assert_eq!(
        channel_member_view(&signed, id(2), ChannelRole::Member, false).maybe_appointer,
        None
      );
      // ... or as a moderator.
      assert_eq!(
        channel_member_view(&signed, id(2), ChannelRole::Moderator, false).maybe_appointer,
        None
      );
      // A guest is a member whatever is signed, also when the server lists them as one.
      for server_role in [ChannelRole::Member, ChannelRole::Admin] {
        assert_eq!(
          channel_member_view(&signed, id(2), server_role, true).maybe_appointer,
          None
        );
      }
    }

    /// The log has a stretch this device can't verify: the role shows as the server lists it, with
    /// nobody named.
    #[test]
    fn an_unverified_stretch_shows_the_role_and_names_nobody() {
      let mut state = state_with(AppointmentAuthority::WorkspaceAdmin, true);
      state.maybe_unverified_from = Some(2);
      state.is_workspace_anchored = false;
      let view = channel_member_view(&state, id(2), ChannelRole::Admin, false);
      assert_eq!(view.role, ChannelRole::Admin);
      assert_eq!(view.maybe_appointer, None);
    }

    /// Bob (2) is a signed admin, appointed by user 9 on `authority`.
    fn state_with(authority: AppointmentAuthority, is_anchored: bool) -> ChannelRoleState {
      let identity_key = Base64Bytes::new(vec![1; 32]);
      ChannelRoleState {
        version: 1,
        is_workspace_anchored: is_anchored,
        assignments: vec![ChannelRoleAssignment {
          user_id: id(2),
          role: ChannelRole::Admin,
          identity_key: identity_key.clone(),
        }],
        appointments: vec![RoleAppointment {
          user_id: id(2),
          by: id(9),
          authority,
          identity_key,
          is_anchored,
        }],
        ..ChannelRoleState::default()
      }
    }
  }

  mod reactors {
    use super::*;

    const TARGET: [u8; 16] = [1; 16];

    #[test]
    fn the_viewer_comes_first_then_the_oldest_reaction() {
      let rows = [
        react(2, 10, "+1", true),
        react(1, 11, "+1", true),
        react(3, 12, "+1", true),
      ];
      let reactions = reactions_of(target(), &rows, id(1));
      assert_eq!(reactions[0].count, 3);
      assert!(reactions[0].reacted_by_me);
      assert_eq!(reactions[0].reactors, [id(1), id(2), id(3)]);
    }

    #[test]
    fn a_removed_reaction_leaves_the_list_and_a_new_one_goes_last() {
      let rows = [
        react(2, 10, "+1", true),
        react(3, 11, "+1", true),
        react(2, 12, "+1", false),
        react(2, 13, "+1", true),
      ];
      let reactions = reactions_of(target(), &rows, id(9));
      assert_eq!(reactions[0].reactors, [id(3), id(2)]);
      assert!(!reactions[0].reacted_by_me);
      let rows = [react(2, 10, "+1", true), react(2, 11, "+1", false)];
      assert!(reactions_of(target(), &rows, id(9)).is_empty());
    }

    #[test]
    fn the_list_is_capped_but_the_count_and_the_viewer_stay() {
      let total = REACTORS_LIMIT as i64 + 5;
      let rows: Vec<StoredMessage> = (0..total).map(|n| react(100 + n, 10 + n, "+1", true)).collect();
      let reactions = reactions_of(target(), &rows, id(100 + total - 1));
      assert_eq!(i64::from(reactions[0].count), total);
      assert_eq!(reactions[0].reactors.len(), REACTORS_LIMIT);
      assert_eq!(reactions[0].reactors[0], id(100 + total - 1));
      assert_eq!(reactions[0].reactors[1], id(100));
      let others = reactions_of(target(), &rows, id(1));
      assert_eq!(others[0].reactors.len(), REACTORS_LIMIT);
      assert!(!others[0].reacted_by_me);
    }

    #[test]
    fn each_emoji_has_its_own_people() {
      let rows = [react(2, 10, "+1", true), react(3, 11, "tada", true)];
      let reactions = reactions_of(target(), &rows, id(9));
      let people: Vec<_> = reactions
        .iter()
        .map(|reaction| reaction.reactors.clone())
        .collect();
      assert_eq!(people, [vec![id(2)], vec![id(3)]]);
    }

    fn target() -> ClientMessageId {
      ClientMessageId::from_bytes(TARGET)
    }

    fn react(user: i64, server_id: i64, emoji: &str, is_added: bool) -> StoredMessage {
      let mut message = plain(id(10), (server_id % 250) as u8 + 2, server_id, "");
      message.sender_user_id = id(user);
      message.content = MessageContent::Reaction {
        target: target(),
        emoji: emoji.into(),
        is_added,
        maybe_custom: None,
      };
      message
    }
  }

  mod source_identity {
    use teamcraft_proto::SourceIdentity;

    use super::*;
    use crate::store::MessageMeta;

    #[test]
    fn a_bots_message_shows_the_source_and_a_persons_doesnt() {
      let store = MemoryStore::new();
      let backend = CoreChatBackend::new(store, id(1), Box::new(ManualClock::new(0)));
      for (user, kind) in [(5, UserKind::Bot), (6, UserKind::Member)] {
        let summary = UserSummary {
          id: id(user),
          maybe_username: None,
          display_name: "account".into(),
          kind,
          maybe_email: None,
          maybe_organization: None,
          maybe_has_devices: None,
          is_awaiting_first_sign_in: false,
          is_deactivated: false,
          is_deleted: false,
        };
        records::put_json(
          &backend.store,
          Table::Users,
          &id::<UserId>(user).to_string(),
          &summary,
        )
        .unwrap();
      }
      let from_bot = message_from(5);
      let row = backend.to_message(&from_bot, std::slice::from_ref(&from_bot));
      assert_eq!(
        row.author,
        id(5),
        "the account stays: its profile and badge tell who it is"
      );
      assert_eq!(row.maybe_source.unwrap().name, "Hotline");

      let from_person = message_from(6);
      let row = backend.to_message(&from_person, std::slice::from_ref(&from_person));
      assert_eq!(row.maybe_source, None);

      let from_unknown = message_from(7);
      let row = backend.to_message(&from_unknown, std::slice::from_ref(&from_unknown));
      assert_eq!(row.maybe_source, None, "only a known bot");
    }

    fn message_from(sender: i64) -> StoredMessage {
      StoredMessage {
        conversation_id: id(70),
        client_message_id: ClientMessageId::from_bytes([1; 16]),
        maybe_server_id: Some(id(100)),
        sender_user_id: id(sender),
        maybe_thread_id: None,
        sent_at_ms: 1,
        content: MessageContent::Text {
          body: "down".into(),
          mentions: Vec::new(),
          meta: MessageMeta {
            maybe_source: Some(Box::new(SourceIdentity {
              maybe_id: None,
              name: "Hotline".into(),
              maybe_picture_sha256: None,
              maybe_picture: None,
            })),
            ..MessageMeta::default()
          },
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

  mod imported {
    use super::*;
    use crate::imported::{ImportSource, ImportedReaction};
    use crate::store::MessageMeta;
    use crate::workspace::WorkspaceState;

    const IMPORTER: i64 = 9;

    #[test]
    fn the_import_accounts_message_shows_its_original_author_and_time() {
      let backend = backend_with_importer(Some(IMPORTER));
      let stored = imported_message(IMPORTER, ImportedAuthor::User { user_id: id(2) }, Vec::new());
      let row = backend.to_message(&stored, std::slice::from_ref(&stored));
      assert_eq!(row.author, id(2));
      assert_eq!(row.sent_at, 1_600_000_000_000);
      let mark = row.maybe_imported.unwrap();
      assert_eq!(mark.author, ImportedAuthorView::Person);
      assert_eq!(mark.importer, id(IMPORTER));
      assert_eq!(mark.source, ImportedFrom::SynologyChat);
    }

    #[test]
    fn anybody_elses_claimed_origin_is_ignored() {
      let backend = backend_with_importer(Some(IMPORTER));
      let forged = imported_message(3, ImportedAuthor::User { user_id: id(2) }, Vec::new());
      let row = backend.to_message(&forged, std::slice::from_ref(&forged));
      assert_eq!(row.author, id(3));
      assert!(row.maybe_imported.is_none());
      let without_policy = backend_with_importer(None);
      let stored = imported_message(IMPORTER, ImportedAuthor::Deleted, Vec::new());
      assert!(
        without_policy
          .to_message(&stored, std::slice::from_ref(&stored))
          .maybe_imported
          .is_none()
      );
    }

    #[test]
    fn people_without_an_account_and_bots_keep_their_kind() {
      let backend = backend_with_importer(Some(IMPORTER));
      let deleted = imported_message(IMPORTER, ImportedAuthor::Deleted, Vec::new());
      let row = backend.to_message(&deleted, std::slice::from_ref(&deleted));
      assert_eq!(row.maybe_imported.unwrap().author, ImportedAuthorView::Deleted);
      let bot = imported_message(
        IMPORTER,
        ImportedAuthor::Named {
          name: "Monitor".into(),
        },
        Vec::new(),
      );
      let row = backend.to_message(&bot, std::slice::from_ref(&bot));
      assert_eq!(
        row.maybe_imported.unwrap().author,
        ImportedAuthorView::Named {
          name: "Monitor".into()
        }
      );
    }

    #[test]
    fn imported_reactions_join_the_live_ones_once_per_person() {
      let backend = backend_with_importer(Some(IMPORTER));
      let stored = imported_message(
        IMPORTER,
        ImportedAuthor::Deleted,
        vec![
          ImportedReaction {
            emoji: "\u{1f44d}".into(),
            authors: vec![ImportedAuthor::User { user_id: id(1) }, ImportedAuthor::Deleted],
          },
          ImportedReaction {
            emoji: "\u{1f389}".into(),
            authors: vec![ImportedAuthor::Named {
              name: "Monitor".into(),
            }],
          },
        ],
      );
      // Alice (the user) also reacted with the thumb here.
      let live = StoredMessage {
        client_message_id: ClientMessageId::from_bytes([2; 16]),
        sender_user_id: id(1),
        content: MessageContent::Reaction {
          target: stored.client_message_id,
          emoji: "\u{1f44d}".into(),
          is_added: true,
          maybe_custom: None,
        },
        ..stored.clone()
      };
      let all = [stored.clone(), live];
      let row = backend.to_message(&stored, &all);
      let thumb = row.reactions.iter().find(|r| r.emoji == "\u{1f44d}").unwrap();
      assert_eq!(thumb.count, 2);
      assert!(thumb.reacted_by_me);
      let party = row.reactions.iter().find(|r| r.emoji == "\u{1f389}").unwrap();
      assert_eq!(party.count, 1);
      assert!(!party.reacted_by_me);
    }

    #[test]
    fn imported_history_is_never_unread() {
      let backend = backend_with_importer(Some(IMPORTER));
      let stored = imported_message(IMPORTER, ImportedAuthor::Deleted, Vec::new());
      let conversation = ConversationResponse {
        maybe_strict: None,
        id: id(10),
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
        maybe_my_membership: None,
        participants: Vec::new(),
        maybe_image: None,
      };
      assert!(!backend.unread_check(&conversation, None)(&stored));
      let live = StoredMessage {
        content: MessageContent::Text {
          body: "live".into(),
          mentions: Vec::new(),
          meta: MessageMeta::default(),
        },
        sender_user_id: id(3),
        ..stored
      };
      assert!(backend.unread_check(&conversation, None)(&live));
      // The import account adding somebody, as an event and as a line: part of the import.
      let import_event = StoredMessage {
        sender_user_id: id(IMPORTER),
        content: MessageContent::Event {
          event: ConversationEvent::MemberAdded {
            user: id(3),
            history: teamcraft_proto::HistoryPolicy::Full,
          },
        },
        ..live.clone()
      };
      assert!(!backend.unread_check(&conversation, None)(&import_event));
      let import_line = StoredMessage {
        sender_user_id: id(IMPORTER),
        maybe_verified_commit: Some(id(9)),
        ..live
      };
      assert!(!backend.unread_check(&conversation, None)(&import_line));
    }

    /// Issue #1079: the feed (desktop, web and the mobile apps alike) shows no line of the import
    /// account adding a workspace admin or leaving, only its own joining and the history.
    #[test]
    fn the_feed_leaves_out_the_import_account_s_lines_but_its_own_joining() {
      let backend = backend_with_importer(Some(IMPORTER));
      let history = imported_message(IMPORTER, ImportedAuthor::Deleted, Vec::new());
      let line = |n: u8, user: i64| StoredMessage {
        client_message_id: ClientMessageId::from_bytes([n; 16]),
        maybe_server_id: None,
        content: MessageContent::Event {
          event: ConversationEvent::AdminJoined {
            user: id(user),
            is_approved: false,
          },
        },
        maybe_verified_commit: Some(id(100 + i64::from(n))),
        ..history.clone()
      };
      let left = StoredMessage {
        client_message_id: ClientMessageId::from_bytes([5; 16]),
        maybe_server_id: Some(id(105)),
        content: MessageContent::Event {
          event: ConversationEvent::Left,
        },
        ..history.clone()
      };
      for message in [&history, &line(2, IMPORTER), &line(3, 3), &left] {
        backend.store.upsert_message(message).unwrap();
      }
      let rows = backend.messages(id(10), 0, 10);
      assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![id::<MessageId>(101), id(102)],
        "the history and the import account's own joining"
      );
      assert_eq!(backend.message_count(id(10)), 2);
    }

    mod outside_the_list {
      use teamcraft_client_api::model::ImportedAuthorView;
      use teamcraft_proto::{AttachmentId, Base64Bytes};

      use super::*;
      use crate::client::{forward_content, imported_author_name, reply_ref};
      use crate::imported::Authorship;
      use crate::store::AttachmentRef;

      #[test]
      fn the_lightbox_and_files_show_the_original_author_and_time() {
        let backend = backend_with_importer(Some(IMPORTER));
        let stored = with_picture(imported_message(
          IMPORTER,
          ImportedAuthor::User { user_id: id(2) },
          Vec::new(),
        ));
        let files = backend.files_of(&stored, backend.importer());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].maybe_sender, Some(id(2)));
        assert_eq!(files[0].maybe_sent_at, Some(1_600_000_000_000));
        assert_eq!(files[0].maybe_imported_author, Some(ImportedAuthorView::Person));
      }

      #[test]
      fn a_bots_file_names_no_account() {
        let backend = backend_with_importer(Some(IMPORTER));
        let stored = with_picture(imported_message(
          IMPORTER,
          ImportedAuthor::Named {
            name: "Monitor".into(),
          },
          Vec::new(),
        ));
        let file = backend.files_of(&stored, backend.importer()).remove(0);
        assert_eq!(file.maybe_sender, None);
        assert_eq!(
          file.maybe_imported_author,
          Some(ImportedAuthorView::Named {
            name: "Monitor".into()
          })
        );
      }

      #[test]
      fn a_forged_origin_keeps_the_sender_and_its_time() {
        let backend = backend_with_importer(Some(IMPORTER));
        let forged = with_picture(imported_message(
          3,
          ImportedAuthor::User { user_id: id(2) },
          Vec::new(),
        ));
        let file = backend.files_of(&forged, backend.importer()).remove(0);
        assert_eq!(
          (file.maybe_sender, file.maybe_sent_at),
          (Some(id(3)), Some(5_000))
        );
        assert_eq!(file.maybe_imported_author, None);
      }

      #[test]
      fn replies_and_forwards_quote_the_original_author_and_time() {
        let stored = imported_message(IMPORTER, ImportedAuthor::User { user_id: id(2) }, Vec::new());
        assert_eq!(reply_ref(&stored, Some(id(IMPORTER)), None).author, id(2));
        let authorship = Authorship::of(&stored, Some(id(IMPORTER)));
        let Some(MessageContent::Text { meta, .. }) = forward_content(
          &authorship,
          &stored,
          ForwardScope::Message,
          "Original".into(),
          None,
          "",
        ) else {
          panic!("a forward");
        };
        assert_eq!(meta.maybe_forwarded.unwrap().sent_at_ms, 1_600_000_000_000);
        let bot = imported_message(
          IMPORTER,
          ImportedAuthor::Named {
            name: "Monitor".into(),
          },
          Vec::new(),
        );
        assert_eq!(
          imported_author_name(&Authorship::of(&bot, Some(id(IMPORTER)))),
          "Monitor"
        );
      }

      fn with_picture(mut stored: StoredMessage) -> StoredMessage {
        if let MessageContent::Text { meta, .. } = &mut stored.content {
          meta.attachments.push(AttachmentRef {
            attachment_id: AttachmentId::from_snowflake(Snowflake::new(7).unwrap()),
            key: Base64Bytes::new(Vec::new()),
            ciphertext_sha256: Base64Bytes::new(Vec::new()),
            file_name: "screenshot.png".into(),
            media_type: "image/png".into(),
            size_bytes: 1,
            maybe_thumbnail: None,
            maybe_dimensions: None,
            maybe_duration_ms: None,
            maybe_waveform: None,
            maybe_motion: None,
          });
        }
        stored
      }
    }

    fn backend_with_importer(maybe_importer: Option<i64>) -> CoreChatBackend<MemoryStore> {
      let backend = CoreChatBackend::new(MemoryStore::new(), id(1), Box::new(ManualClock::new(0)));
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

    fn imported_message(
      sender: i64,
      author: ImportedAuthor,
      reactions: Vec<ImportedReaction>,
    ) -> StoredMessage {
      StoredMessage {
        conversation_id: id(10),
        client_message_id: ClientMessageId::from_bytes([1; 16]),
        maybe_server_id: Some(id(101)),
        sender_user_id: id(sender),
        maybe_thread_id: None,
        sent_at_ms: 5_000,
        content: MessageContent::Text {
          body: "old news".into(),
          mentions: Vec::new(),
          meta: crate::store::MessageMeta {
            maybe_imported: Some(Box::new(ImportedOrigin {
              source: ImportSource::Synology,
              source_id: "1".into(),
              author,
              sent_at_ms: 1_600_000_000_000,
              maybe_edited_at_ms: None,
              reactions,
              missing_files: Vec::new(),
            })),
            ..MessageMeta::default()
          },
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
