//! [`ChatBackend`] of `teamcraft-client-api` over the local store (feature `ui`).
//!
//! The UI's trait is synchronous and reads the *already decrypted* store (crates/teamcraft-client-api
//! backend.rs), which is exactly what the store holds. Writes don't go to the network here:
//! messages and reactions are put into the outbox, everything else becomes a [`CoreCommand`] the
//! app's sync task drains and runs against the server. After either, the sync task flushes.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
  Bookmark, BookmarkKind, CallTile, CallTileState, Conversation, ConversationId, ConversationKind,
  CustomStatus, DeviceSetup, FeedPosition, GapEdge, HistoryGap, ImportedAuthorView, ImportedFrom,
  ImportedMark, InviteMailState, JoinableSpace, MembershipIssue, MentionableGroup, Message, MessageKind,
  OlderHistory, PENDING_ID_BIT, PendingInvite, Placeholder, PresenceStatus, REACTORS_LIMIT, Reaction,
  SidebarCategory, Space, SpaceId, SpaceMember, SpaceRoster, SystemEvent, ThreadId, ThreadRowCounts,
  ThreadSummary, TimestampMs, TypingNow, UnseenReactions, User, UserId, hue_from_hex, pending_message_id,
};
use teamcraft_proto::synced_settings::{SettingWrite, SyncedSettings};
use teamcraft_proto::{
  AttachmentId, ClientMessageId, ConversationKind as ConversationKindProto, ConversationResponse,
  ConversationVisibility, Id, InviteId, JoinPolicy, ListConversationMembersResponse, ListInvitesResponse,
  MessageId, NotificationLevel, PresenceState, SpaceResponse, SpaceRole, UserKind, UserSummary,
};
use teamcraft_proto::{BackgroundId, InviteMail, OrgBackgroundId, ScheduledMessageId};
use teamcraft_proto::{
  CategoryId, ConversationNotificationSettings, CreateSpaceRequest, EffectiveNotifications, HistoryPolicy,
  MoveChannelRequest, UpdateConversationRequest, UpdateSpaceRequest, effective_notifications,
};

use teamcraft_proto::{DEFAULT_MAX_MENTIONS_PER_MESSAGE, DEFAULT_MAX_MENTIONS_WITHOUT_GROUP_MENTIONS};

use teamcraft_client_api::notify::{MentionRule, expanded_mentions, group_mention_reach};
use teamcraft_client_api::receipts::{ReadIndicator, seen_by};
use teamcraft_client_api::scheduled::ScheduledOverview;

use crate::account_data::AccountData;
use crate::attention::{AttentionInput, AttentionKind, AttentionLevel, LevelChoice, RowAttention};
#[cfg(not(target_arch = "wasm32"))]
use crate::attention::{AttentionPolicy, COUNTS_MUTED_SETTING_KEY, DEFAULT_LEVEL_SETTING_KEY};
use crate::client::history_gaps::{Gap, read_record as read_gaps_record};
use crate::client::older_history::{is_failure_current, older_history_record};
use crate::client::workspace_admin::{ChannelOptions, StoredRoster};
use crate::client::{ForwardScope, bookmarks_key};
use crate::clock::Clock;
pub use crate::entry_tally::EntryNeed;
use crate::entry_tally::{
  self, AheadStep, Counted, EntryPass, EntryTally, HiddenEvents, TallyInputs, UnreadRows, UnreadScan,
  UnreadStep,
};
use crate::error::CoreError;
use crate::group_mentions::{may_mention_groups, mentionable_groups, stored_rosters};
use crate::imported::{Authorship, ImportAdditions, ImportSource, ImportedAuthor, ImportedOrigin};
use crate::meeting_invitees::InviteeList;
use crate::notify_rules::{MentionPreferences, load_mention_preferences, mention_rule};
use crate::people_names::shown_name;
use crate::read_position::ReadState;
use crate::records::{self, Draft};
use crate::row_flags::UnreadRules;
use crate::store::{
  BookmarkItem, CallLine, CallLineState, ConversationEvent, FeedVersion, KeptActivity, LocalStore,
  MessageContent, MessageEdge, MessageFilter, MessageMeta, MessageOrder, MessageSlot, RowClassifier as _,
  StoreError, StoredMessage, Table, UnreadTally, Unreadable, read_together, try_write_group, write_group,
};
use crate::unread_rule::{MentionMemo, RowClass, RowRules, UnreadBoundary};

/// Rows read at a time when a list's anchor is looked for by its time ([`FeedAnchor`]).
const ANCHOR_WALK_ROWS: usize = 64;
/// Rows of the feed read at a time when its newest readable message is looked for from the end
/// ([`ChatBackend::last_activity`]).
const LAST_ACTIVITY_ROWS: usize = 16;
/// How often the tallies of unread counts that follow the journal are handed to the store at most
/// ([`CoreChatBackend::keep_followed_tallies_if_due`]).
const FOLLOWED_KEEP_EVERY_MS: i64 = 5_000;

/// How many followed threads the threads list holds (#2647): the first page of `GET /threads`
/// (the server's default page size), not every thread. Threads whose root isn't on this device
/// yet don't count against it.
const FOLLOWED_THREADS_PAGE: usize = 50;
/// How often a count ahead starts again when what it counted no longer holds
/// ([`CoreChatBackend::count_ahead_step`]); after that the count reads the rest in one go.
const COUNT_AHEAD_STARTS: u32 = 3;
/// How often a stepwise scan of the unread counts begins again when what it read no longer holds
/// ([`CoreChatBackend::advance_unread_scan`]); after that the count reads the rest in one go.
const UNREAD_SCAN_STARTS: u32 = 3;

/// Requests from the UI that need the server; the sync task drains and runs them.
#[derive(Clone, Debug, PartialEq)]
pub enum CoreCommand {
  /// New messages or reactions are in the outbox.
  FlushOutbox,
  /// The user types in a conversation, or with `maybe_thread` a reply in that thread (sent on the
  /// gateway by the sync loop, throttled).
  Typing {
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
  },
  /// This device has a page of the conversation's notes open or left it (e2ee.md §4.11, "Who has
  /// the page open"): sealed and sent on the gateway by the sync loop, dropped while offline.
  AnnounceCanvas {
    conversation: ConversationId,
    note: teamcraft_client_api::model::CanvasPresenceNote,
  },
  MarkRead {
    conversation: ConversationId,
  },
  /// The conversation was read from a notification (#2079): like [`Self::MarkRead`], but the read
  /// position is at least `message`, the newest one the notification showed. It may not be in the
  /// local store yet (the notification comes from the push, the sync later); a position at an older
  /// message would bring the unread count back.
  MarkReadNotified {
    conversation: ConversationId,
    message: MessageId,
  },
  SetFavorite {
    conversation: ConversationId,
    is_favorite: bool,
  },
  SetPresence {
    presence: PresenceStatus,
    /// When a quick do-not-disturb ends.
    maybe_until: Option<TimestampMs>,
  },
  SetCustomStatus {
    maybe_status: Option<CustomStatus>,
  },
  /// Messages a search found only in shared index segments: fetch and decrypt them.
  #[cfg(not(target_arch = "wasm32"))]
  FetchSearchHits {
    hits: Vec<crate::search::SearchMatch>,
  },
  /// Account data (e2ee.md §6.4): applied to the key bag and synced to the user's devices.
  SetSaved {
    conversation: ConversationId,
    client_message_id: ClientMessageId,
    is_saved: bool,
  },
  /// The user played another person's voice message (issue #204): account data too.
  MarkVoicePlayed {
    message: MessageId,
  },
  SetDraft {
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    body: String,
  },
  /// A message took these uploaded files out of their drafts (#1220).
  TakeDraftFiles {
    ids: Vec<String>,
  },
  /// The user removed an uploaded file from its draft (#1220).
  RemoveDraftFile {
    id: String,
  },
  /// The user's own reminders (docs/reminders.md): applied to the account data.
  Reminder(teamcraft_client_api::reminders::ReminderCommand),
  /// "Send later" (docs/scheduled-messages.md): sealed here, held by the server.
  ScheduleMessage {
    message: OutgoingMessage,
    due_at_ms: i64,
  },
  UpdateScheduled {
    id: ScheduledMessageId,
    body: String,
    due_at_ms: i64,
  },
  CancelScheduled {
    id: ScheduledMessageId,
  },
  SendScheduledNow {
    id: ScheduledMessageId,
  },
  /// "Report a problem" (docs/bug-reports.md): queued, then delivered to the recipients.
  QueueBugReport {
    report: teamcraft_client_api::bug_report::BugReport,
  },
  SaveSearch {
    id: u64,
    name: String,
    query: String,
  },
  DeleteSavedSearch {
    id: u64,
  },
  /// Settings that follow the account, into the encrypted account data (e2ee.md §6.4).
  WriteSettings {
    writes: Vec<SettingWrite>,
  },
  /// One of the user's own call backgrounds: encrypted, uploaded and recorded in the key bag.
  AddBackground {
    name: String,
    picture: Vec<u8>,
  },
  DeleteBackground {
    id: BackgroundId,
  },
  /// Organization backgrounds (owners; each change is a new signed policy version).
  AddOrgBackground {
    name: String,
    picture: Vec<u8>,
  },
  DeleteOrgBackground {
    id: OrgBackgroundId,
  },
  SetOrgBackgroundRule {
    rule: OrgBackgroundRule,
  },
  /// Reads the workspace's custom emoji and fetches pictures this device lacks (issue #207).
  RefreshCustomEmoji,
  /// Custom emoji (admins; each is signed on this device, issue #207).
  AddCustomEmoji {
    shortcode: String,
    picture: Vec<u8>,
  },
  RenameCustomEmoji {
    id: teamcraft_proto::CustomEmojiId,
    shortcode: String,
  },
  DeleteCustomEmoji {
    id: teamcraft_proto::CustomEmojiId,
  },
  /// Reads the workspace's sticker packs and fetches pictures this device lacks (issue #2132).
  RefreshStickerPacks,
  /// Sticker packs (admins; each version is signed on this device, issue #2132).
  CreateStickerPack {
    name: String,
  },
  AddSticker {
    pack: teamcraft_proto::StickerPackKey,
    name: String,
    alt: String,
    picture: Vec<u8>,
  },
  ChangeStickerPack {
    pack: teamcraft_proto::StickerPackKey,
    change: teamcraft_proto::StickerPackChange,
  },
  DeleteStickerPack {
    pack: teamcraft_proto::StickerPackKey,
  },
  /// Opening, voting in, closing or reading an anonymous poll's ballot box (e2ee.md §4.12.1).
  Ballot(crate::client::BallotCommand),
  /// A calendar command (docs/calendar.md; `client::calendars`, `client::calendar_writes`).
  /// Boxed: a command is held in every future that runs one, and this one is large.
  Calendar(Box<teamcraft_client_api::calendar::view::CalendarCommand>),
  /// The server's pin flag (the encrypted pin message is already in the outbox).
  SetServerPin {
    conversation: ConversationId,
    target: ClientMessageId,
    is_pinned: bool,
  },
  Acknowledge {
    conversation: ConversationId,
    message: MessageId,
  },
  MarkUnread {
    conversation: ConversationId,
    from: MessageId,
  },
  /// The conversation was read up to this message (an activity entry that was opened), not to its
  /// end. The server keeps the position monotonic.
  MarkReadThrough {
    conversation: ConversationId,
    message: MessageId,
  },
  /// The user saw these reactions to their own messages (already marked in the store).
  MarkReactionsSeen {
    conversation: ConversationId,
    reactions: Vec<MessageId>,
  },
  /// The thread was read up to this reply.
  MarkThreadRead {
    conversation: ConversationId,
    thread: ThreadId,
    message: MessageId,
  },
  /// Presence and last seen of these people.
  RefreshPresence {
    users: Vec<UserId>,
  },
  /// How far the other members of a DM or group DM read.
  RefreshReadReceipts {
    conversation: ConversationId,
  },
  /// Ask the server's directory for people matching the query (people page, quick switcher).
  SearchDirectory {
    query: String,
  },
  RefreshPrivacy,
  SetLastSeenVisibility {
    visibility: teamcraft_proto::LastSeenVisibility,
  },
  RefreshCallHistory,
  /// This user's own device list (the devices settings).
  RefreshOwnDevices,
  /// Signs out one of this user's other devices.
  RevokeOwnDevice {
    device: teamcraft_proto::DeviceId,
  },
  /// Renames one of this user's devices.
  RenameOwnDevice {
    device: teamcraft_proto::DeviceId,
    name: String,
  },
  /// A test push to one of this user's devices.
  TestPushOwnDevice {
    device: teamcraft_proto::DeviceId,
  },
  /// Files of outbox messages are waiting for upload.
  UploadFiles,
  /// Outbox messages wait for their link previews.
  GeneratePreviews,
  /// The link a composer's draft previews changed, or the preview was removed (#2073): the host
  /// starts or cancels its fetch ([`crate::composer_preview::ComposerFetches`]), beside its loop.
  ComposerLinkChanged {
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
  },
  DownloadFile {
    conversation: ConversationId,
    attachment: AttachmentId,
  },
  /// The user paused, continued, cancelled, cleared, opened or showed a download in the list.
  ControlDownload {
    attachment: AttachmentId,
    control: crate::downloads::DownloadControl,
  },
  CreateShareLink {
    conversation: ConversationId,
    attachment: AttachmentId,
    maybe_expires_in_seconds: Option<u64>,
    maybe_max_downloads: Option<u32>,
    maybe_password: Option<RedactedText>,
  },
  RevokeShareLink {
    conversation: ConversationId,
    attachment: AttachmentId,
    share_id: String,
  },
  RefreshShareLinks {
    attachment: AttachmentId,
  },
  CreateSpace {
    request: Box<CreateSpaceRequest>,
  },
  UpdateSpace {
    space: SpaceId,
    request: Box<UpdateSpaceRequest>,
  },
  CreateChannelWith {
    space: SpaceId,
    options: Box<ChannelOptions>,
  },
  UpdateChannel {
    conversation: ConversationId,
    request: Box<UpdateConversationRequest>,
  },
  MoveChannel {
    conversation: ConversationId,
    request: MoveChannelRequest,
  },
  SnoozeChannelInactivity {
    conversation: ConversationId,
  },
  RefreshChannelBrowser {
    space: SpaceId,
  },
  JoinChannel {
    conversation: ConversationId,
  },
  /// A sponsor or admin extends a guest's membership of a space (issue #212).
  ExtendGuest {
    space: SpaceId,
    user: UserId,
    expires_at_ms: i64,
  },
  /// Closes the notice that this user became the sponsor of guests (admin.md §3.2.2).
  AcknowledgeSponsorships {
    through_ms: i64,
  },
  /// An admin asks the owners of a private channel to let them in (admin.md §2.4).
  RequestAdminJoin {
    conversation: ConversationId,
  },
  WithdrawAdminJoin {
    conversation: ConversationId,
  },
  /// A channel owner lets an admin in who asked: the server membership and the own MLS add, with
  /// the history the owner chose.
  ApproveAdminJoin {
    conversation: ConversationId,
    user: UserId,
    history: HistoryPolicy,
  },
  DeclineAdminJoin {
    conversation: ConversationId,
    user: UserId,
  },
  JoinSpace {
    space: SpaceId,
  },
  LeaveChannel {
    conversation: ConversationId,
    deletes_if_last: bool,
  },
  DismissSuspectDeletions,
  /// Deletes a channel for everybody, after the user confirmed it.
  DeleteChannel {
    conversation: ConversationId,
  },
  /// Deletes a space with its channels for everybody, after the user confirmed it.
  DeleteSpace {
    space: SpaceId,
  },
  /// Lists what deleting a space takes for its confirmation (`space_deletion_preview`).
  PrepareSpaceDeletion {
    space: SpaceId,
  },
  RefreshCategories {
    space: SpaceId,
  },
  CreateCategory {
    space: SpaceId,
    name: String,
  },
  RenameCategory {
    space: SpaceId,
    category: CategoryId,
    name: String,
  },
  DeleteCategory {
    space: SpaceId,
    category: CategoryId,
  },
  AddMemberWithHistory {
    conversation: ConversationId,
    user: UserId,
    history: HistoryPolicy,
  },
  RemoveMember {
    conversation: ConversationId,
    user: UserId,
  },
  /// "Retry" on a failed removal or leave, or "remove" on somebody left in the group.
  RetryRemoval {
    conversation: ConversationId,
    user: UserId,
  },
  /// "Keep" on an unconfirmed or failed removal.
  DiscardRemoval {
    conversation: ConversationId,
    user: UserId,
  },
  /// "Retry" on a DM whose encryption setup waits for a welcome or failed (#278).
  RetryDmSetup {
    conversation: ConversationId,
  },
  /// A meeting chat the user scheduled or started, with the users they invited, or joins as its
  /// organizer, with the server's attendees.
  SetUpMeetingChat {
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    invitees: InviteeList,
  },
  /// The organizer saved a changed invitee list of a meeting.
  UpdateMeetingChatMembers {
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    invitees: InviteeList,
    removed: Vec<UserId>,
  },
  /// The user added people to their DM call: it moves into the meeting chat they just started.
  AddPeopleToCall {
    from: ConversationId,
    in_call: Vec<UserId>,
    added: Vec<UserId>,
    maybe_title: Option<String>,
    key: teamcraft_proto::IdempotencyKey,
  },
  /// The user follows an announced move of their call into a meeting room.
  AcceptCallMove {
    from: ConversationId,
    to: ConversationId,
  },
  /// A host admitted a user from a meeting's lobby.
  LetIntoMeetingChat {
    conversation: ConversationId,
    user: UserId,
  },
  /// The app is about to hand out a meeting link: make its fragment (`guest_link_fragment`).
  PrepareGuestLink {
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
  },
  /// An organizer's or admitter's device lets an admitted guest's device into the chat's group.
  LetGuestIntoMeetingChat {
    conversation: ConversationId,
    guest: UserId,
    knock_fingerprint: String,
    access_ends_at_ms: i64,
  },
  /// Pin a waiting guest's key and make its key code (`guest_key_code`).
  PrepareGuestKeyCode {
    guest: UserId,
  },
  /// The lobby setting the organizer chose for a meeting on this device.
  NoteMeetingLobby {
    meeting: teamcraft_proto::MeetingId,
    has_lobby: bool,
  },
  /// The schedule the organizer set for a meeting on this device (#1919).
  NoteMeetingSchedule {
    meeting: teamcraft_proto::MeetingId,
    note: teamcraft_client_api::meeting_schedule::ScheduleNote,
  },
  /// Close a meeting cancelled or ended here: its records go, a mark caps it (#1939).
  ForgetMeetingRecords {
    meeting: teamcraft_proto::MeetingId,
  },
  /// Lift the close mark of a meeting its organizer restored here (#1983).
  ReopenMeetingRecords {
    meeting: teamcraft_proto::MeetingId,
    organizer: UserId,
  },
  /// The organizer's device publishes who may let guests in, if that changed (#1103), valid until
  /// the meeting's end by its own record (#1919).
  SyncMeetingAdmitters {
    meeting: teamcraft_proto::MeetingId,
    conversation: ConversationId,
    server_times: teamcraft_client_api::meeting_schedule::MeetingTimes,
  },
  /// A member's device checks the organizer-signed admitters (`admits_link_arrivals`).
  CheckMeetingAdmission {
    conversation: ConversationId,
  },
  /// The organizer's device signs who hosts a meeting, or hands it over (#1720).
  ChangeMeetingHosts {
    meeting: teamcraft_proto::MeetingId,
    conversation: ConversationId,
    co_hosts: Vec<UserId>,
    maybe_new_organizer: Option<UserId>,
  },
  InviteToSpace {
    space: SpaceId,
    email: String,
    is_guest: bool,
    channels: Vec<ConversationId>,
    maybe_expires_at: Option<i64>,
    maybe_message: Option<String>,
  },
  /// People join a channel, first its space when asked (the add-people dialog).
  AddPeopleToChannel {
    conversation: ConversationId,
    people: Vec<(UserId, bool)>,
    history: HistoryPolicy,
    joins_space: bool,
  },
  /// The members and pending invitations of a space, for its settings.
  RefreshSpaceRoster {
    space: SpaceId,
  },
  SetSpaceRole {
    space: SpaceId,
    user: UserId,
    role: SpaceRole,
  },
  SetChannelRole {
    conversation: ConversationId,
    user: UserId,
    role: teamcraft_proto::ChannelRole,
  },
  /// Signs the role the server lists for a member (e2ee.md §4.6.1).
  /// Signs exactly the roles a workspace admin looked at (e2ee.md §4.6.1).
  SignReviewedChannelRoles {
    conversation: ConversationId,
    roles: Vec<(UserId, teamcraft_proto::ChannelRole)>,
    at_cursor: u64,
  },
  /// A conversation's members, for a member list that has none yet.
  RefreshMembers {
    conversation: ConversationId,
  },
  /// The channel's members and signed roles, for its settings.
  RefreshChannelRoles {
    conversation: ConversationId,
  },
  /// The channel's anchor verified again, for the marks its header and settings show.
  RefreshChannelAnchor {
    conversation: ConversationId,
  },
  /// A step of a private channel's strict mode (e2ee.md §4.6.2), or its view read afresh.
  Strict {
    conversation: ConversationId,
    step: crate::client::StrictStep,
  },
  RemoveSpaceMember {
    space: SpaceId,
    user: UserId,
  },
  RevokeSpaceInvite {
    space: SpaceId,
    invite: InviteId,
  },
  ResendSpaceInvite {
    space: SpaceId,
    invite: InviteId,
  },
  /// People picked from the directory join a space (those already in it are skipped).
  AddSpaceMembers {
    space: SpaceId,
    users: Vec<UserId>,
    is_guest: bool,
  },
  /// "Jump to date": load the history from `at_ms` on and note that the request is answered.
  LoadHistoryAt {
    conversation: ConversationId,
    at_ms: i64,
  },
  /// The reader came near the oldest row held: one more page from the server. `request` tells the
  /// answer in the store from those of earlier requests and earlier runs of the app.
  LoadOlderHistory {
    conversation: ConversationId,
    request: u64,
  },
  /// The reader came near a hole a jump to a date left: one page of it, from `edge`. `request` as
  /// for [`Self::LoadOlderHistory`].
  FillHistoryGap {
    conversation: ConversationId,
    after: MessageId,
    edge: GapEdge,
    request: u64,
  },
}

/// The part of the web app that runs a [`CoreCommand`] (#1413). The app every page loads, a guest's
/// meeting included, runs the shared commands. The others only come from places of a member's app,
/// and they run in split modules of their own (teamcraft-ui `areas.rs`), so their engine code loads
/// when one is first asked for instead of with every page. Other targets are one program:
/// [`Client::run_ui_command`] runs every part.
///
/// [`Client::run_ui_command`]: crate::Client::run_ui_command
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandPart {
  /// What a guest's meeting or a member's first screen may ask for.
  Shared,
  /// Spaces and channels, their members, roles and invitations: the workspace dialogs, a channel's
  /// settings and the administration console (`workspace_engine`).
  Workspace,
  /// The organization's call backgrounds, which only the administration console changes (`admin_engine`).
  Admin,
  /// This user's devices and who sees when they were last online: the security settings
  /// (`settings_engine`, #1462).
  Settings,
  /// A file's share links: the share link dialog (`dialogs_engine`, #1462).
  Dialogs,
  /// What only a member's page asks for: the status, favorites, scheduled messages, saved searches,
  /// the directory and call history, and a host's side of meetings (their chats, the lobby, the
  /// hosts). It runs in the browser core's module (`engine`) of the signed-in app's build; the guest
  /// build has none of it (#1462).
  Member,
  /// The calendars (docs/calendar.md): their reads, writes and sync run in a module of their own
  /// (`calendar_engine`), which a member's page loads after its start and a meeting guest's never
  /// does, so neither first visit downloads them.
  Calendar,
}

impl CoreCommand {
  /// Where this command runs in the web app.
  pub fn part(&self) -> CommandPart {
    match self {
      Self::CreateSpace { .. }
      | Self::UpdateSpace { .. }
      | Self::CreateChannelWith { .. }
      | Self::UpdateChannel { .. }
      | Self::MoveChannel { .. }
      | Self::SnoozeChannelInactivity { .. }
      | Self::RefreshChannelBrowser { .. }
      | Self::JoinChannel { .. }
      | Self::ExtendGuest { .. }
      | Self::AcknowledgeSponsorships { .. }
      | Self::RequestAdminJoin { .. }
      | Self::WithdrawAdminJoin { .. }
      | Self::ApproveAdminJoin { .. }
      | Self::DeclineAdminJoin { .. }
      | Self::JoinSpace { .. }
      | Self::LeaveChannel { .. }
      | Self::DeleteChannel { .. }
      | Self::DeleteSpace { .. }
      | Self::PrepareSpaceDeletion { .. }
      | Self::RefreshCategories { .. }
      | Self::CreateCategory { .. }
      | Self::RenameCategory { .. }
      | Self::DeleteCategory { .. }
      | Self::AddMemberWithHistory { .. }
      | Self::RemoveMember { .. }
      | Self::RetryRemoval { .. }
      | Self::DiscardRemoval { .. }
      | Self::InviteToSpace { .. }
      | Self::AddPeopleToChannel { .. }
      | Self::RefreshSpaceRoster { .. }
      | Self::SetSpaceRole { .. }
      | Self::SetChannelRole { .. }
      | Self::SignReviewedChannelRoles { .. }
      | Self::RefreshChannelRoles { .. }
      | Self::Strict { .. }
      | Self::RemoveSpaceMember { .. }
      | Self::RevokeSpaceInvite { .. }
      | Self::ResendSpaceInvite { .. }
      | Self::AddSpaceMembers { .. }
      | Self::RefreshCustomEmoji
      | Self::RefreshStickerPacks => CommandPart::Workspace,
      Self::AddOrgBackground { .. }
      | Self::DeleteOrgBackground { .. }
      | Self::SetOrgBackgroundRule { .. }
      | Self::AddCustomEmoji { .. }
      | Self::RenameCustomEmoji { .. }
      | Self::DeleteCustomEmoji { .. }
      | Self::CreateStickerPack { .. }
      | Self::AddSticker { .. }
      | Self::ChangeStickerPack { .. }
      | Self::DeleteStickerPack { .. } => CommandPart::Admin,
      Self::RefreshOwnDevices
      | Self::RevokeOwnDevice { .. }
      | Self::RenameOwnDevice { .. }
      | Self::TestPushOwnDevice { .. }
      | Self::SetLastSeenVisibility { .. } => CommandPart::Settings,
      Self::CreateShareLink { .. } | Self::RevokeShareLink { .. } | Self::RefreshShareLinks { .. } => {
        CommandPart::Dialogs
      },
      Self::SetFavorite { .. }
      | Self::SetPresence { .. }
      | Self::SetCustomStatus { .. }
      | Self::Reminder(_)
      | Self::ScheduleMessage { .. }
      | Self::UpdateScheduled { .. }
      | Self::CancelScheduled { .. }
      | Self::SendScheduledNow { .. }
      | Self::SaveSearch { .. }
      | Self::DeleteSavedSearch { .. }
      | Self::SearchDirectory { .. }
      | Self::RefreshPrivacy
      | Self::RefreshCallHistory
      | Self::DismissSuspectDeletions
      | Self::RetryDmSetup { .. }
      | Self::SetUpMeetingChat { .. }
      | Self::UpdateMeetingChatMembers { .. }
      | Self::AddPeopleToCall { .. }
      | Self::AcceptCallMove { .. }
      | Self::LetIntoMeetingChat { .. }
      | Self::PrepareGuestLink { .. }
      | Self::LetGuestIntoMeetingChat { .. }
      | Self::PrepareGuestKeyCode { .. }
      | Self::NoteMeetingLobby { .. }
      | Self::NoteMeetingSchedule { .. }
      | Self::ForgetMeetingRecords { .. }
      | Self::ReopenMeetingRecords { .. }
      | Self::SyncMeetingAdmitters { .. }
      | Self::CheckMeetingAdmission { .. }
      | Self::ChangeMeetingHosts { .. } => CommandPart::Member,
      Self::Calendar(_) => CommandPart::Calendar,
      Self::FlushOutbox
      | Self::Typing { .. }
      | Self::AnnounceCanvas { .. }
      | Self::MarkRead { .. }
      | Self::MarkReadNotified { .. }
      | Self::SetSaved { .. }
      | Self::MarkVoicePlayed { .. }
      | Self::SetDraft { .. }
      | Self::TakeDraftFiles { .. }
      | Self::RemoveDraftFile { .. }
      | Self::QueueBugReport { .. }
      | Self::WriteSettings { .. }
      | Self::AddBackground { .. }
      | Self::DeleteBackground { .. }
      | Self::SetServerPin { .. }
      | Self::Ballot(_)
      | Self::Acknowledge { .. }
      | Self::MarkUnread { .. }
      | Self::MarkReadThrough { .. }
      | Self::MarkReactionsSeen { .. }
      | Self::MarkThreadRead { .. }
      | Self::RefreshPresence { .. }
      | Self::RefreshReadReceipts { .. }
      | Self::UploadFiles
      | Self::GeneratePreviews
      | Self::ComposerLinkChanged { .. }
      | Self::DownloadFile { .. }
      | Self::ControlDownload { .. }
      | Self::RefreshMembers { .. }
      | Self::RefreshChannelAnchor { .. }
      | Self::LoadHistoryAt { .. }
      | Self::LoadOlderHistory { .. }
      | Self::FillHistoryGap { .. } => CommandPart::Shared,
      #[cfg(not(target_arch = "wasm32"))]
      Self::FetchSearchHits { .. } => CommandPart::Shared,
    }
  }
}

/// Where the engine notes (in the sync state) which "jump to date" request it answered last.
pub(crate) fn history_jump_key(conversation: ConversationId) -> String {
  format!("history-jump/{conversation}")
}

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

/// Text that must not show up in logs (a share link password); `Debug` prints `[redacted]`.
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedText(pub String);

impl Drop for RedactedText {
  fn drop(&mut self) {
    zeroize::Zeroize::zeroize(&mut self.0);
  }
}

impl std::fmt::Debug for RedactedText {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("[redacted]")
  }
}

/// Where a backend hands the tallies it counted instead of writing them itself
/// ([`CoreChatBackend::with_tally_keeper`]).
pub type TallyKeeper = Box<dyn Fn(CountedTallies)>;

/// Unread tallies a backend counted and didn't write (issue #1962): a read thread hands them to the
/// thread that writes, which keeps them with [`Self::write`]. They are a cache: one that never gets
/// written is counted again.
#[derive(Default)]
pub struct CountedTallies {
  tallies: BTreeMap<ConversationId, EntryTally>,
}

impl CountedTallies {
  pub fn is_empty(&self) -> bool {
    self.tallies.is_empty()
  }

  /// How many conversations' tallies these are.
  pub fn len(&self) -> usize {
    self.tallies.len()
  }

  /// Adds tallies counted after these: for a conversation in both, the newer one wins.
  pub fn add_newer(&mut self, newer: Self) {
    self.tallies.extend(newer.tallies);
  }

  /// Writes them, in one group: a start counts many at once, and each on its own would wait for the
  /// disk.
  pub fn write<S: LocalStore + ?Sized>(&self, store: &S) -> Result<(), CoreError> {
    if self.tallies.is_empty() {
      return Ok(());
    }
    write_group(store, || {
      for (conversation, tally) in &self.tallies {
        store.put(Table::EntryTallies, &conversation.to_string(), &tally.to_bytes())?;
      }
      Ok(())
    })
  }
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
  fn custom_status_of(&self, user: UserId) -> Option<CustomStatus> {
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

  /// The account data as stored (marks, drafts); the default when it doesn't read.
  pub(crate) fn account_data(&self) -> AccountData {
    self.read(crate::client::stored_account_data(&self.store))
  }

  /// What a conversation's sidebar entry counts, from the kept tally and only the rows it doesn't
  /// cover ([`crate::entry_tally`]). Run on every change of the conversation, so it neither copies
  /// messages nor decides a message's mention twice (a log channel can hold thousands unread, issue
  /// #1000). Callers [`Self::flush_entry_tallies`] when done.
  ///
  /// Where the device doesn't hold the conversation up to its head, the server's count stands in
  /// for the rows it lacks ([`crate::count_hint`], docs/unread-model.md §4.6).
  pub(crate) fn entry_counts(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    need: EntryNeed,
  ) -> EntryCounts {
    let _step = crate::timing::step("entry_counts");
    let mut counts = self.local_entry_counts(response, maybe_mark, maybe_me, preferences, need);
    counts.unread = self.hinted_unread(response.id, maybe_mark, maybe_me, preferences, counts.unread);
    counts
  }

  /// `local`, the device's own counts of `conversation`, or the server's hint for what it doesn't
  /// hold ([`crate::count_hint::shown_tally`]).
  fn hinted_unread(
    &self,
    conversation: ConversationId,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    local: UnreadCounts,
  ) -> UnreadCounts {
    // A "mark unread" is the device's own boundary, which the server doesn't know.
    if maybe_mark.is_some() {
      return local;
    }
    let to_usize = |count: u32| usize::try_from(count).unwrap_or(usize::MAX);
    let local_tally = UnreadTally {
      rows: to_usize(local.messages),
      mentions: to_usize(local.mentions),
    };
    let count_after = |through: MessageId| {
      let rules = UnreadRules::new(mention_rule(self.me, maybe_me, preferences), self.importer());
      rules.unread_tally(
        &self.store,
        conversation,
        UnreadBoundary::new(None, Some(through)),
      )
    };
    // The sealed store counts a range only by decoding the whole conversation (until S8 deletes it).
    let maybe_count_after: Option<&dyn Fn(MessageId) -> Result<UnreadTally, CoreError>> =
      self.store.keeps_summary().then_some(&count_after);
    let maybe_known = self.count_hints.borrow().clone();
    let shown = crate::count_hint::shown_tally(
      &self.store,
      maybe_known.as_deref(),
      conversation,
      || UnreadBoundary::new(None, self.read_state(conversation).effective()).start(),
      local_tally,
      maybe_count_after,
    );
    match shown {
      Ok(tally) => UnreadCounts {
        messages: u32::try_from(tally.rows).unwrap_or(u32::MAX),
        mentions: u32::try_from(tally.mentions).unwrap_or(u32::MAX),
      },
      Err(error) => {
        tracing::error!(%error, "local store read failed");
        local
      },
    }
  }

  /// [`Self::entry_counts`] of what the device holds alone.
  fn local_entry_counts(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    need: EntryNeed,
  ) -> EntryCounts {
    if self.store.keeps_summary() {
      return self.kept_entry_counts(response, maybe_mark, maybe_me, preferences, need);
    }
    let conversation = response.id;
    let result = self.with_entry_pass(
      response,
      maybe_mark,
      maybe_me,
      preferences,
      |mut pass, maybe_inputs| {
        let Some(inputs) = maybe_inputs else {
          return entry_tally::counted_unkept(&self.store, conversation, pass);
        };
        if need == EntryNeed::Unread
          && let Some(unread) = self.followed_unread(conversation, &inputs, &mut pass)
        {
          return Ok(EntryCounts {
            unread,
            ..EntryCounts::default()
          });
        }
        // Taken before the scan: what is written meanwhile is decided again on the next read.
        let maybe_cursor = self.store.written_cursor();
        let mut rows = UnreadRows::new();
        let maybe_kept = entry_tally::kept_tally(&self.store, conversation);
        entry_tally::counted(
          &self.store,
          conversation,
          &inputs,
          maybe_kept.clone(),
          need,
          pass,
          maybe_cursor.is_some().then_some(&mut rows),
        )
        .map(|counted| match counted {
          Counted::Kept(counts, tally) => {
            if maybe_kept.as_ref() != Some(&tally) {
              self.entry_tallies.borrow_mut().insert(conversation, tally);
            }
            counts
          },
          Counted::Scanned(unread, maybe_tally) => {
            if let Some(tally) = maybe_tally {
              self.entry_tallies.borrow_mut().insert(conversation, tally);
            }
            if let Some(cursor) = maybe_cursor {
              self.live_unread.borrow_mut().insert(
                conversation,
                LiveUnread {
                  unread_key: inputs.unread_key,
                  cursor,
                  rows,
                  maybe_unkept: None,
                },
              );
            }
            EntryCounts {
              unread,
              ..EntryCounts::default()
            }
          },
        })
      },
    );
    result.unwrap_or_else(|error| {
      tracing::error!(%error, "local store read failed");
      EntryCounts::default()
    })
  }

  /// [`Self::entry_counts`] of a store that keeps each conversation's summary on write
  /// ([`LocalStore::keeps_summary`], docs/unread-model.md §4.3): O(1) where it holds under the
  /// user's rules and read position; else (a mark, rules or a summary the store's job hasn't
  /// decided yet) counted from the counting rows' index, decoding only rows the flags don't cover
  /// yet, with the same rules. Nothing is kept: the store keeps it.
  fn kept_entry_counts(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    need: EntryNeed,
  ) -> EntryCounts {
    let conversation = response.id;
    let rules = UnreadRules::new(mention_rule(self.me, maybe_me, preferences), self.importer());
    let boundary = UnreadBoundary::new(maybe_mark, self.read_state(conversation).effective());
    let summary = self
      .read(self.store.unread_summary(conversation).map_err(CoreError::from))
      .unwrap_or_default();
    let maybe_kept = summary
      .maybe_counted
      .filter(|counted| maybe_mark.is_none() && counted.holds(rules.revision(), boundary.start()));
    let tally = match maybe_kept {
      Some(counted) => counted.tally,
      None => self.read(rules.unread_tally(&self.store, conversation, boundary)),
    };
    let mut counts = EntryCounts {
      unread: UnreadCounts {
        messages: u32::try_from(tally.rows).unwrap_or(u32::MAX),
        mentions: u32::try_from(tally.mentions).unwrap_or(u32::MAX),
      },
      ..EntryCounts::default()
    };
    if need == EntryNeed::Everything {
      counts.messages = self.message_count(conversation);
      counts.maybe_last_activity = match summary.activity {
        KeptActivity::At(at) => Some(at),
        KeptActivity::None => None,
        KeptActivity::Unknown => self.last_activity(conversation),
      };
    }
    counts
  }

  /// Reads the next few rows of `response`'s unread counts where [`Self::entry_counts`] would read
  /// hundreds or thousands of them in one go ([`EntryNeed::Unread`], issue #2477): older history
  /// came into a busy channel, and its kept tally no longer holds. True once the counts read few
  /// rows: then [`Self::entry_counts`] answers from the tally or the unread rows this scan found.
  /// The chat list calls it between entries and lets other reads in while it returns false. A scan
  /// that no longer holds begins again a few times, then leaves the rest to the count in one go.
  pub(crate) fn advance_unread_scan(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> bool {
    // A store that keeps the summary counts no rows to step through.
    if self.store.keeps_summary() {
      return true;
    }
    let conversation = response.id;
    let maybe_stepped = self.unread_scans.borrow_mut().remove(&conversation);
    let mut stepped = match maybe_stepped {
      Some(stepped) => stepped,
      None => match self.begin_unread_scan(response, maybe_mark, maybe_me, preferences) {
        Some(scan) => SteppedScan { scan, starts: 1 },
        None => return true,
      },
    };
    let _step = crate::timing::step("entry_unread_step");
    let step = self.with_entry_pass(
      response,
      maybe_mark,
      maybe_me,
      preferences,
      |pass, maybe_inputs| {
        let inputs = maybe_inputs?;
        Some(
          stepped
            .scan
            .step(&self.store, conversation, &inputs, pass)
            .map(|(step, maybe_scan)| (step, maybe_scan, inputs.unread_key)),
        )
      },
    );
    match step {
      Some(Ok((UnreadStep::More, Some(scan), _))) => {
        stepped.scan = scan;
        self.unread_scans.borrow_mut().insert(conversation, stepped);
        false
      },
      Some(Ok((
        UnreadStep::Done {
          maybe_tally,
          rows,
          cursor,
          ..
        },
        _,
        unread_key,
      ))) => {
        if let Some(tally) = maybe_tally {
          self.entry_tallies.borrow_mut().insert(conversation, tally);
        }
        self.live_unread.borrow_mut().insert(
          conversation,
          LiveUnread {
            unread_key,
            cursor,
            rows,
            maybe_unkept: None,
          },
        );
        true
      },
      Some(Ok((UnreadStep::Lost, _, _))) if stepped.starts < UNREAD_SCAN_STARTS => {
        match self.begin_unread_scan(response, maybe_mark, maybe_me, preferences) {
          Some(scan) => {
            let starts = stepped.starts + 1;
            self
              .unread_scans
              .borrow_mut()
              .insert(conversation, SteppedScan { scan, starts });
            false
          },
          None => true,
        }
      },
      Some(Ok(_)) | None => true,
      Some(Err(error)) => {
        // The count after reads the store again and says so if it fails.
        tracing::debug!(%error, "local store read failed, counting in one go");
        true
      },
    }
  }

  /// A stepwise scan of `response`'s unread counts, where [`Self::entry_counts`] would scan many
  /// rows: neither the journal nor a kept tally answers them.
  fn begin_unread_scan(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> Option<UnreadScan> {
    let conversation = response.id;
    self.with_entry_pass(response, maybe_mark, maybe_me, preferences, |_, maybe_inputs| {
      let inputs = maybe_inputs?;
      if self.is_followed(conversation, &inputs) {
        return None;
      }
      let begun = entry_tally::kept_tally(&self.store, conversation)
        .map(|kept| entry_tally::kept_holds_unread(&self.store, conversation, &inputs, &kept))
        .transpose()
        .and_then(|maybe_holds| match maybe_holds {
          Some(true) => Ok(None),
          _ => UnreadScan::begin(&self.store, conversation, &inputs),
        });
      begun.unwrap_or_else(|error| {
        // The count after reads the store again and says so if it fails.
        tracing::debug!(%error, "local store read failed, counting in one go");
        None
      })
    })
  }

  /// Whether `conversation`'s unread counts follow the store's journal under `inputs`
  /// ([`Self::followed_unread`]), without following it yet.
  fn is_followed(&self, conversation: ConversationId, inputs: &TallyInputs) -> bool {
    self.live_unread.borrow().get(&conversation).is_some_and(|live| {
      live.unread_key == inputs.unread_key && self.store.written_since(conversation, live.cursor).is_some()
    })
  }

  /// Starts counting `response`'s entry ahead of [`Self::entry_counts`], for a host whose only
  /// thread is the UI's (web, issue #2437): where [`Self::entry_counts`] would read thousands of
  /// rows in one go (older history came in, a rebuilt index, a long absence),
  /// [`Self::count_ahead_step`] reads them a few hundred at a time and keeps the tally, so the
  /// count after reads only what came in meanwhile. `None` when it would read few rows anyway, or
  /// the counts need no full read ([`EntryNeed::Unread`]).
  pub(crate) fn count_ahead(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> Option<CountAhead> {
    let maybe_tally = self.ahead_start(response, maybe_mark, maybe_me, preferences);
    maybe_tally.map(|tally| CountAhead {
      maybe_tally: Some(tally),
      starts: 1,
    })
  }

  /// Counts the next rows of `ahead` ([`Self::count_ahead`]); false once it is done, its tally
  /// kept. A count that no longer holds (older rows came in meanwhile) starts again a few times,
  /// then leaves the rest to [`Self::entry_counts`]. The same arguments as the start, each step.
  pub(crate) fn count_ahead_step(
    &self,
    ahead: &mut CountAhead,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> bool {
    let _step = crate::timing::step("entry_count_ahead");
    let Some(tally) = ahead.maybe_tally.take() else {
      return false;
    };
    let step = self.with_entry_pass(
      response,
      maybe_mark,
      maybe_me,
      preferences,
      |pass, maybe_inputs| {
        maybe_inputs.map(|inputs| entry_tally::ahead_step(&self.store, response.id, &inputs, tally, pass))
      },
    );
    match step {
      Some(Ok(AheadStep::More(next))) => {
        ahead.maybe_tally = Some(next);
        true
      },
      Some(Ok(AheadStep::Done(done))) => {
        self.entry_tallies.borrow_mut().insert(response.id, done);
        self.flush_entry_tallies();
        false
      },
      Some(Ok(AheadStep::Lost)) if ahead.starts < COUNT_AHEAD_STARTS => {
        ahead.starts += 1;
        ahead.maybe_tally = self.ahead_start(response, maybe_mark, maybe_me, preferences);
        ahead.maybe_tally.is_some()
      },
      Some(Ok(AheadStep::Lost)) | None => false,
      Some(Err(error)) => {
        // The count after reads the store again and says so if it fails.
        tracing::debug!(%error, "local store read failed, counting in one go");
        false
      },
    }
  }

  fn ahead_start(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> Option<EntryTally> {
    if self.entry_need != EntryNeed::Everything || self.store.keeps_summary() {
      return None;
    }
    self.with_entry_pass(response, maybe_mark, maybe_me, preferences, |_, maybe_inputs| {
      let inputs = maybe_inputs?;
      let maybe_kept = entry_tally::kept_tally(&self.store, response.id);
      entry_tally::ahead_start(&self.store, response.id, &inputs, maybe_kept).unwrap_or_else(|error| {
        // The count after reads the store again and says so if it fails.
        tracing::debug!(%error, "local store read failed, counting in one go");
        None
      })
    })
  }

  /// Runs `run` with a pass that counts `response`'s rows the way [`Self::entry_counts`] does, and
  /// what a kept tally must have been counted under (`None` when the store keeps none).
  fn with_entry_pass<T>(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    run: impl FnOnce(EntryPass<'_>, Option<TallyInputs>) -> T,
  ) -> T {
    let maybe_last_read = self.read_state(response.id).effective();
    let maybe_importer = self.importer();
    let mention = mention_rule(self.me, maybe_me, preferences);
    let rules = RowRules {
      mention: &mention,
      maybe_importer,
    };
    let mut memo = self.mentions.borrow_mut();
    // The import's additions among the rows come from the feed's layout, kept while the
    // conversation doesn't change: the message count reads no event of it again (issue #2518).
    // The unread counts never need them: no event counts.
    let hidden_events = || self.hidden_rows(response.id);
    let maybe_hidden_events: Option<HiddenEvents<'_>> =
      maybe_importer.map(|_| HiddenEvents::new(&hidden_events));
    let pass = EntryPass::new(
      &rules,
      &mut memo,
      UnreadBoundary::new(maybe_mark, maybe_last_read),
      maybe_hidden_events,
    );
    let maybe_inputs = self.kept_feed_version(response.id).map(|version| TallyInputs {
      version,
      maybe_importer,
      unread_key: entry_tally::unread_key(maybe_mark, maybe_last_read, maybe_importer, &mention),
      maybe_boundary: entry_tally::read_boundary(maybe_mark, maybe_last_read),
    });
    run(pass, maybe_inputs)
  }

  /// The unread counts of a conversation a scan counted before, after what the store's journal says
  /// was written to it since; a tally of them is kept when they changed. `None` when the journal
  /// can't tell or what decides them changed (a read position, a mark, the rules): scan again.
  fn followed_unread(
    &self,
    conversation: ConversationId,
    inputs: &TallyInputs,
    pass: &mut EntryPass<'_>,
  ) -> Option<UnreadCounts> {
    let mut lives = self.live_unread.borrow_mut();
    let live = lives.get_mut(&conversation)?;
    let maybe_followed = (live.unread_key == inputs.unread_key)
      .then(|| self.store.written_cursor())
      .flatten()
      .and_then(|cursor| {
        let written = self.store.written_since(conversation, live.cursor)?;
        let result = entry_tally::followed_unread(&self.store, conversation, &mut live.rows, &written, pass);
        let unread = result.unwrap_or_else(|error| {
          tracing::debug!(%error, "local store read failed, counting again");
          None
        })?;
        live.cursor = cursor;
        Some((unread, !written.is_empty()))
      });
    let Some((unread, has_changed)) = maybe_followed else {
      lives.remove(&conversation);
      return None;
    };
    let live = lives.get_mut(&conversation)?;
    if has_changed {
      match entry_tally::unread_kept_now(&self.store, conversation, inputs, unread) {
        Ok(maybe_tally) => live.maybe_unkept = maybe_tally,
        // The tally is a cache: the next start counts again.
        Err(error) => tracing::debug!(%error, "could not keep the unread counts"),
      }
    }
    self.keep_followed_tallies_if_due(&mut lives);
    Some(unread)
  }

  /// Hands the tallies of followed counts to [`Self::flush_entry_tallies`] at most every
  /// [`FOLLOWED_KEEP_EVERY_MS`]: they are only what the next start begins from, and a write group
  /// on every pass of a catch-up waits for the disk and for the catch-up's own writes.
  fn keep_followed_tallies_if_due(&self, lives: &mut HashMap<ConversationId, LiveUnread>) {
    let now = self.clock.now_ms();
    if self
      .followed_kept_at
      .get()
      .is_some_and(|at| now.saturating_sub(at) < FOLLOWED_KEEP_EVERY_MS)
    {
      return;
    }
    let mut tallies = self.entry_tallies.borrow_mut();
    for (conversation, live) in lives.iter_mut() {
      if let Some(tally) = live.maybe_unkept.take() {
        tallies.insert(*conversation, tally);
      }
    }
    self.followed_kept_at.set(Some(now));
  }

  /// The feed's version, where reads can use the store's feed index and a tally can be kept.
  fn kept_feed_version(&self, conversation: ConversationId) -> Option<FeedVersion> {
    if !self.store.indexes_feed() {
      return None;
    }
    // One that doesn't read means counting every row, which reads what is damaged anyway.
    self.store.feed_version(conversation).ok().flatten()
  }

  /// Keeps the tallies counted since the last call, in one group: a start counts many at once, and
  /// each on its own would wait for the disk. They are a cache: one not kept is counted again.
  /// While another thread holds the store's group they stay for the next call: a read pass that
  /// waited for the write lock here held up every read behind it (issue #1756). With a
  /// [`Self::with_tally_keeper`] they go to the keeper, and this backend writes nothing.
  pub(crate) fn flush_entry_tallies(&self) {
    let _step = crate::timing::step("flush_entry_tallies");
    let tallies = std::mem::take(&mut *self.entry_tallies.borrow_mut());
    if tallies.is_empty() {
      return;
    }
    if let Some(keeper) = &self.maybe_tally_keeper {
      keeper(CountedTallies { tallies });
      return;
    }
    let result: Result<Option<()>, CoreError> = try_write_group(&self.store, || {
      for (conversation, tally) in &tallies {
        self
          .store
          .put(Table::EntryTallies, &conversation.to_string(), &tally.to_bytes())?;
      }
      Ok(())
    });
    match result {
      Ok(Some(())) => {},
      Ok(None) => self.keep_for_next_flush(tallies),
      Err(error) => tracing::debug!(%error, "could not keep the sidebar counts"),
    }
  }

  /// Tallies a flush couldn't write now: the next flush tries again, and a tally counted since
  /// is newer than the one put back.
  fn keep_for_next_flush(&self, tallies: BTreeMap<ConversationId, EntryTally>) {
    let mut kept = self.entry_tallies.borrow_mut();
    for (conversation, tally) in tallies {
      kept.entry(conversation).or_insert(tally);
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
  fn outsider_issues(&self, conversation: ConversationId) -> Vec<MembershipIssue> {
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

  /// What the attention rule (docs/unread-model.md §4.5) reads of a conversation: its counts and
  /// the server's word on its mute and its own and its space's notification choices.
  pub(crate) fn attention_input(
    &self,
    response: &ConversationResponse,
    unread: UnreadCounts,
  ) -> AttentionInput {
    let now = self.now_ms();
    let is_running =
      |maybe_until: Option<teamcraft_proto::UnixMillis>| maybe_until.is_some_and(|until| until.0 > now);
    let own = response
      .maybe_my_membership
      .as_ref()
      .map(|membership| LevelChoice {
        maybe_level: (!membership.is_notification_inherited)
          .then(|| attention_level(&membership.notification_level))
          .flatten(),
        is_muted: is_running(membership.maybe_muted_until),
      })
      .unwrap_or_default();
    let space = response
      .maybe_space_id
      .and_then(|space| self.space_record(space))
      .and_then(|space| space.maybe_my_notifications)
      .map(|settings| LevelChoice {
        maybe_level: settings.maybe_level.as_ref().and_then(attention_level),
        is_muted: is_running(settings.maybe_muted_until),
      })
      .unwrap_or_default();
    AttentionInput {
      id: response.id,
      maybe_space: response.maybe_space_id,
      kind: attention_kind(view_kind(response)),
      unread: unread.messages,
      mentions: unread.mentions,
      is_archived: response.is_archived,
      is_muted_by_server: self.is_muted(response),
      own,
      space,
    }
  }

  /// What applies to every conversation's attention: the synced default level and "Count muted
  /// conversations" (docs/unread-model.md §4.5). Only the apps' and the shell's ledger read it
  /// (`ui_snapshot`); a browser's page reads its own preferences.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn attention_policy(&self) -> AttentionPolicy {
    let settings = self
      .read(crate::client::stored_account_data(&self.store))
      .settings
      .entries;
    let value = |key: &str| settings.get(key).map(|entry| entry.value.clone());
    AttentionPolicy {
      default_level: value(DEFAULT_LEVEL_SETTING_KEY)
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default(),
      counts_muted_conversations: value(COUNTS_MUTED_SETTING_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false),
    }
  }

  /// Whether notifications of the conversation are off now: its level is none or a mute time has
  /// not passed yet, with the space's setting standing in for a conversation the member never
  /// configured.
  fn is_muted(&self, response: &ConversationResponse) -> bool {
    let Some(effective) = self.effective_notifications(response) else {
      return false;
    };
    effective.level == NotificationLevel::None
      || effective
        .maybe_muted_until
        .is_some_and(|until| until.0 > self.now_ms())
  }

  /// When a mute that is on now ends by itself (Unix milliseconds): the conversation's entry
  /// changes then without any write (issue #246, the snapshot cache reads it again).
  pub(crate) fn mute_end(&self, response: &ConversationResponse) -> Option<i64> {
    let until = self.effective_notifications(response)?.maybe_muted_until?.0;
    (until > self.now_ms()).then_some(until)
  }

  fn effective_notifications(&self, response: &ConversationResponse) -> Option<EffectiveNotifications> {
    let membership = response.maybe_my_membership.as_ref()?;
    let own = ConversationNotificationSettings {
      level: membership.notification_level.clone(),
      maybe_muted_until: membership.maybe_muted_until,
      is_inherited: membership.is_notification_inherited,
      maybe_channel_mentions: None,
      maybe_quiet_hours: None,
    };
    let maybe_space = response.maybe_space_id.and_then(|space| self.space_record(space));
    Some(effective_notifications(
      &own,
      maybe_space
        .as_ref()
        .and_then(|space| space.maybe_my_notifications.as_ref()),
    ))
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

  /// The saved mention preferences, read once per list of conversations.
  pub(crate) fn mention_preferences(&self) -> MentionPreferences {
    load_mention_preferences(&self.store).unwrap_or_else(|error| {
      tracing::warn!(%error, "mention preferences unreadable, using defaults");
      MentionPreferences::default()
    })
  }

  /// The oldest row the user hasn't read ([`crate::unread_rule`]): where the "new messages" line
  /// goes. A store with a feed index reads only the rows after the read position
  /// ([`entry_tally::first_unread_row`]), not the whole conversation (TEAMCRAFT-1D).
  pub(crate) fn first_unread_message(&self, response: &ConversationResponse) -> Option<StoredMessage> {
    let maybe_mark = self
      .read(crate::client::stored_account_data(&self.store))
      .unread_mark(response.id);
    if self.store.keeps_summary() {
      return self.kept_first_unread(response.id, maybe_mark);
    }
    let is_unread = self.unread_check(response, maybe_mark);
    if !self.store.indexes_feed() {
      return self
        .top_level(response.id)
        .into_iter()
        .find(|message| is_unread(message));
    }
    let maybe_last_read = self.read_state(response.id).effective();
    self.read(
      entry_tally::first_unread_row(
        &self.store,
        response.id,
        entry_tally::read_boundary(maybe_mark, maybe_last_read),
        &is_unread,
      )
      .map_err(CoreError::from),
    )
  }

  /// [`Self::first_unread_message`] of a store that keeps the summary: its first unread row where
  /// it holds, else one seek in the counting rows' index (the marked row when it is the user's own).
  fn kept_first_unread(
    &self,
    conversation: ConversationId,
    maybe_mark: Option<MessageId>,
  ) -> Option<StoredMessage> {
    let rules = UnreadRules::new(self.mention_rule(), self.importer());
    let boundary = UnreadBoundary::new(maybe_mark, self.read_state(conversation).effective());
    let maybe_kept = self
      .read(self.store.unread_summary(conversation).map_err(CoreError::from))
      .and_then(|summary| summary.maybe_counted)
      .filter(|counted| maybe_mark.is_none() && counted.holds(rules.revision(), boundary.start()));
    let maybe_order = match maybe_kept {
      Some(counted) => counted.maybe_first,
      None => self.read(rules.first_unread(&self.store, conversation, boundary)),
    };
    let order = maybe_order?;
    self.read(
      self
        .store
        .message(conversation, ClientMessageId::from_bytes(order.client_message_id))
        .map_err(CoreError::from),
    )
  }

  /// A conversation's top-level messages, deleted ones included.
  pub(crate) fn top_level(&self, conversation: ConversationId) -> Vec<StoredMessage> {
    self.read(
      self
        .store
        .messages(conversation, MessageFilter::TopLevel)
        .map_err(CoreError::from),
    )
  }

  /// Whether a row of `response`'s conversation is unread, given the user's "mark unread": the one
  /// row rule ([`crate::unread_rule`]) against the read position.
  pub(crate) fn unread_check(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
  ) -> impl Fn(&StoredMessage) -> bool + use<S> {
    let boundary = UnreadBoundary::new(maybe_mark, self.read_state(response.id).effective());
    let mention = self.mention_rule();
    let maybe_importer = self.importer();
    move |message: &StoredMessage| {
      let rules = RowRules {
        mention: &mention,
        maybe_importer,
      };
      boundary.is_unread(message, RowClass::of(message, &rules))
    }
  }

  /// The one mention rule ([`crate::notify_rules::mention_rule`]) for the user as the store knows
  /// them.
  pub(crate) fn mention_rule(&self) -> MentionRule {
    mention_rule(
      self.me,
      self.summary_of(self.me).as_ref(),
      &self.mention_preferences(),
    )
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
  fn to_message_among(&self, stored: &StoredMessage, relations: &Relations<'_>) -> Message {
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
  fn indexed_page(&self, conversation: ConversationId, start: usize, len: usize) -> (usize, Vec<Message>) {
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
  fn with_indexed_relations(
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
  fn row_position(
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
  fn feed_layout(&self, conversation: ConversationId) -> Rc<FeedLayout> {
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
  fn hidden_rows(&self, conversation: ConversationId) -> Rc<HashSet<ClientMessageId>> {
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
  fn rows_through(&self, conversation: ConversationId, after: MessageId) -> usize {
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
  fn with_feed(&self, conversation: ConversationId, read: &mut dyn FnMut(&[StoredMessage], &FeedView)) {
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
fn view_kind(response: &ConversationResponse) -> ConversationKind {
  match (&response.kind, &response.visibility) {
    (ConversationKindProto::Dm, _) => ConversationKind::Direct,
    (ConversationKindProto::Group, _) => ConversationKind::Group,
    (_, _) if response.is_integration => ConversationKind::Integration,
    (_, ConversationVisibility::Public) => ConversationKind::Public,
    _ => ConversationKind::Private,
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

/// A level as the attention rule reads it; one this build doesn't know is no choice.
fn attention_level(level: &NotificationLevel) -> Option<AttentionLevel> {
  match level {
    NotificationLevel::All => Some(AttentionLevel::All),
    NotificationLevel::Mentions => Some(AttentionLevel::Mentions),
    NotificationLevel::None => Some(AttentionLevel::Nothing),
    NotificationLevel::Unknown(_) => None,
  }
}

/// A conversation kind as the attention rule tells them apart.
fn attention_kind(kind: ConversationKind) -> AttentionKind {
  match kind {
    ConversationKind::Direct | ConversationKind::Group => AttentionKind::Direct,
    ConversationKind::Integration => AttentionKind::Integration,
    ConversationKind::Public | ConversationKind::Private => AttentionKind::Channel,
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

/// A count of one conversation's entry ahead of [`CoreChatBackend::entry_counts`], a step at a
/// time ([`CoreChatBackend::count_ahead`]).
pub(crate) struct CountAhead {
  /// Where the next step goes on; `None` once done.
  maybe_tally: Option<EntryTally>,
  /// The counts started so far, the first one included.
  starts: u32,
}

/// The unread rows of one conversation, counted by a scan and followed since through the store's
/// journal of writes ([`CoreChatBackend::followed_unread`]).
struct LiveUnread {
  /// What decided them: another read position, mark or rule set scans again.
  unread_key: u64,
  /// Where the journal stood when they were last brought up to date.
  cursor: u64,
  rows: UnreadRows,
  /// A tally of them not handed to the store yet ([`CoreChatBackend::keep_followed_tallies_if_due`]).
  maybe_unkept: Option<EntryTally>,
}

/// A scan of unread counts under way, and how often it began ([`CoreChatBackend::advance_unread_scan`]).
struct SteppedScan {
  scan: UnreadScan,
  starts: u32,
}

/// What a sidebar entry counts of a conversation ([`CoreChatBackend::entry_counts`]).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EntryCounts {
  /// Top-level messages, deleted ones not counted.
  pub(crate) messages: usize,
  pub(crate) maybe_last_activity: Option<TimestampMs>,
  pub(crate) unread: UnreadCounts,
}

/// The unread top-level messages of a conversation, and how many of them mention the user: an
/// explicit mention, or, decided on the decrypted text, `@username`, `@channel`/`@here`/`@all`,
/// the first name or a keyword (docs/notifications.md). Derived from the unread set, so a read
/// marker resets it and a replayed event can't raise it twice. Muted conversations count too.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct UnreadCounts {
  pub(crate) messages: u32,
  pub(crate) mentions: u32,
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

/// What the messages of a conversation say about each other, gathered in one pass: a page of rows
/// would otherwise scan the whole conversation once per row for its reactions and replies.
struct Relations<'a> {
  /// Reactions, poll votes and closes by the message they are about, in conversation order (the
  /// latest counts).
  reactions: HashMap<ClientMessageId, Vec<&'a StoredMessage>>,
  /// Shown replies per thread.
  replies: HashMap<ThreadId, usize>,
  /// The import account of the verified policy, whose imported messages show their origin.
  maybe_importer: Option<UserId>,
}

/// A conversation's feed as the lists page it (issue #155): which messages are rows, and where
/// each one's reactions and replies are. Derived once per change of the conversation's messages:
/// a list asks for its rows a few at a time (a row for its neighbour, a window per scroll), and
/// each ask walked the whole conversation.
struct FeedView {
  /// The store's revision of the messages it was derived from; `None` (a store without revisions)
  /// is never kept.
  maybe_revision: Option<u64>,
  maybe_importer: Option<UserId>,
  /// How many messages the conversation had, a check that positions still point where they did.
  messages: usize,
  /// Positions of the rows among the conversation's messages, in display order.
  rows: Vec<usize>,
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
struct FeedLayout {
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
  fn len(&self) -> usize {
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

  fn of(all: &[StoredMessage], maybe_revision: Option<u64>, maybe_importer: Option<UserId>) -> Self {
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
  fn relations<'a>(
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

impl<'a> Relations<'a> {
  /// No reactions and no replies.
  fn none(maybe_importer: Option<UserId>) -> Self {
    Self {
      reactions: HashMap::new(),
      replies: HashMap::new(),
      maybe_importer,
    }
  }

  fn of(all: &'a [StoredMessage], maybe_importer: Option<UserId>) -> Self {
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
  fn indexed(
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
fn reactions_of<'a>(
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
fn channel_member_view(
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
fn hue(id: impl Id) -> u16 {
  u16::try_from(id.snowflake().get().rem_euclid(360)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::Snowflake;

  use super::*;
  use crate::clock::ManualClock;
  use crate::store::MemoryStore;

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

  #[test]
  fn the_viewer_cap_the_ui_checks_is_the_one_the_core_enforces() {
    assert_eq!(
      teamcraft_client_api::actions::MAX_VIEWER_BYTES,
      crate::MAX_VIEWER_BYTES
    );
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

  fn plain(conversation: ConversationId, client: u8, server_id: i64, body: &str) -> StoredMessage {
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

  /// Issue #155: a store's feed index shows what a whole read of the conversation shows.
  #[cfg(all(
    any(feature = "sqlcipher", feature = "sealed-sqlite"),
    not(target_arch = "wasm32")
  ))]
  mod indexed_feed {
    use rand_core::OsRng;
    use teamcraft_crypto::secret::SymmetricKey;

    use super::*;
    use crate::store::StaticKeySource;
    use crate::workspace::WorkspaceState;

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

  mod mention_counts {
    use super::*;

    #[test]
    fn counts_explicit_mentions_channel_words_and_keywords_but_not_own_or_plain_messages() {
      let (backend, conversation, users) = mention_fixture(&[
        (2, "hello everyone", &[]),
        (2, "ping @alice", &[]),
        (2, "@here standup", &[]),
        (2, "no text match", &[1]),
        (1, "@alice my own message", &[1]),
      ]);
      let counted = backend.to_conversation(&conversation, &users, &backend.mention_preferences());
      assert_eq!(counted.unread_count, 4);
      assert_eq!(counted.mention_count, 3);
    }

    #[test]
    fn keywords_count_and_replayed_messages_do_not_raise_the_count() {
      let (backend, conversation, users) = mention_fixture(&[(2, "deploy failed", &[])]);
      let preferences = MentionPreferences {
        keywords: vec!["deploy".into()],
        ..MentionPreferences::default()
      };
      crate::notify_rules::save_mention_preferences(&backend.store, &preferences).unwrap();
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        1
      );
      // The same event arriving again is the same stored message.
      store_message(&backend, &conversation, 0, 2, "deploy failed", &[]);
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        1
      );
    }

    #[test]
    fn messages_at_or_before_the_read_position_do_not_count() {
      let (backend, mut conversation, users) =
        mention_fixture(&[(2, "@alice one", &[]), (2, "@alice two", &[])]);
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        2
      );
      conversation.maybe_my_membership = Some(test_membership());
      set_server_read(&backend, &conversation, id(101));
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        1
      );
      set_server_read(&backend, &conversation, id(102));
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        0
      );
    }

    /// Decisions are kept per message (issue #1000), but new rules and an edited text decide again.
    #[test]
    fn new_rules_and_an_edit_decide_again() {
      let (backend, conversation, users) = mention_fixture(&[(2, "deploy failed", &[])]);
      let count = || {
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count
      };
      assert_eq!(count(), 0);
      let preferences = MentionPreferences {
        keywords: vec!["deploy".into()],
        ..MentionPreferences::default()
      };
      crate::notify_rules::save_mention_preferences(&backend.store, &preferences).unwrap();
      assert_eq!(count(), 1, "a new keyword");

      let mut edited = backend
        .store
        .message(conversation.id, ClientMessageId::from_bytes([1; 16]))
        .unwrap()
        .unwrap();
      edited.edits.push(crate::store::EditRecord {
        body: "deploy failed".into(),
        replaced_at_ms: 5_000,
      });
      edited.content = MessageContent::Text {
        body: "all green".into(),
        mentions: Vec::new(),
        meta: Default::default(),
      };
      backend.store.upsert_message(&edited).unwrap();
      assert_eq!(count(), 0, "the edited text");
    }

    #[test]
    fn muted_conversations_still_show_mentions() {
      let (backend, mut conversation, users) = mention_fixture(&[(2, "@alice look", &[])]);
      let mut membership = test_membership();
      membership.notification_level = teamcraft_proto::NotificationLevel::None;
      conversation.maybe_my_membership = Some(membership);
      let counted = backend.to_conversation(&conversation, &users, &backend.mention_preferences());
      assert!(counted.is_muted);
      assert_eq!(counted.mention_count, 1);
    }

    #[test]
    fn log_channels_are_quiet_unless_the_level_is_set_to_all() {
      let (backend, mut conversation, users) = mention_fixture(&[
        (2, "line one", &[]),
        (2, "line two", &[]),
        (2, "ping @alice", &[]),
      ]);
      conversation.is_integration = true;
      let counted = |conversation: &ConversationResponse| {
        backend.to_conversation(conversation, &users, &backend.mention_preferences())
      };
      // Never configured (follows the space or the default): quiet, the mention still counts.
      let mut membership = test_membership();
      membership.is_notification_inherited = true;
      conversation.maybe_my_membership = Some(membership);
      let quiet = counted(&conversation);
      assert_eq!(quiet.kind, ConversationKind::Integration);
      assert_eq!(quiet.unread_count, 0);
      assert_eq!(quiet.mention_count, 1);
      // Set to mentions on purpose: still quiet.
      let mut membership = test_membership();
      membership.notification_level = teamcraft_proto::NotificationLevel::Mentions;
      conversation.maybe_my_membership = Some(membership);
      assert_eq!(counted(&conversation).unread_count, 0);
      // Explicitly "all": counts like any channel.
      conversation.maybe_my_membership = Some(test_membership());
      assert_eq!(counted(&conversation).unread_count, 3);
      // A normal channel is unaffected.
      conversation.is_integration = false;
      let mut membership = test_membership();
      membership.is_notification_inherited = true;
      conversation.maybe_my_membership = Some(membership);
      assert_eq!(counted(&conversation).unread_count, 3);
    }

    fn test_membership() -> teamcraft_proto::MyMembership {
      teamcraft_proto::MyMembership {
        role: teamcraft_proto::ChannelRole::Member,
        notification_level: teamcraft_proto::NotificationLevel::All,
        is_favorite: false,
        maybe_last_read_message_id: None,
        maybe_muted_until: None,
        is_notification_inherited: false,
        channel_mentions: Default::default(),
        maybe_quiet_hours: None,
        reactions_seen: Default::default(),
      }
    }

    /// Alice (1) is the user; messages are `(sender, body, explicit mentions)` with server IDs 101...
    /// The server's record of `conversation` says it was read through `message`.
    fn set_server_read(
      backend: &CoreChatBackend<MemoryStore>,
      conversation: &ConversationResponse,
      message: MessageId,
    ) {
      let mut response = conversation.clone();
      response
        .maybe_my_membership
        .get_or_insert_with(test_membership)
        .maybe_last_read_message_id = Some(message);
      crate::read_position::merge_server(&backend.store, &response).unwrap();
    }

    fn mention_fixture(
      messages: &[(i64, &str, &[i64])],
    ) -> (
      CoreChatBackend<MemoryStore>,
      ConversationResponse,
      BTreeMap<UserId, UserSummary>,
    ) {
      let backend = CoreChatBackend::new(MemoryStore::new(), id(1), Box::new(ManualClock::new(0)));
      let channel = id::<ConversationId>(10);
      let conversation = ConversationResponse {
        maybe_strict: None,
        id: channel,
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
      for (index, (sender, body, mentions)) in messages.iter().enumerate() {
        store_message(&backend, &conversation, index, *sender, body, mentions);
      }
      let me = UserSummary {
        id: id(1),
        maybe_username: Some("alice".into()),
        display_name: "Alice Example".into(),
        kind: teamcraft_proto::UserKind::Member,
        maybe_email: None,
        maybe_organization: None,
        maybe_has_devices: None,
        is_awaiting_first_sign_in: false,
        is_deactivated: false,
        is_deleted: false,
      };
      (backend, conversation, BTreeMap::from([(me.id, me)]))
    }

    fn store_message(
      backend: &CoreChatBackend<MemoryStore>,
      conversation: &ConversationResponse,
      index: usize,
      sender: i64,
      body: &str,
      mentions: &[i64],
    ) {
      let number = u8::try_from(index).unwrap() + 1;
      backend
        .store
        .upsert_message(&StoredMessage {
          conversation_id: conversation.id,
          client_message_id: ClientMessageId::from_bytes([number; 16]),
          maybe_server_id: Some(id(100 + i64::from(number))),
          sender_user_id: id(sender),
          maybe_thread_id: None,
          sent_at_ms: 1_000 * i64::from(number),
          content: MessageContent::Text {
            body: body.into(),
            mentions: mentions.iter().map(|raw| id(*raw)).collect(),
            meta: Default::default(),
          },
          is_edited: false,
          edits: Vec::new(),
          maybe_edit_id: None,
          is_pinned: false,
          maybe_verified_commit: None,
          maybe_server_change: None,
          maybe_unreadable: None,
        })
        .unwrap();
    }

    /// Issue #811: a line derived from a commit is a change row at the commit's place. Like every
    /// event it is never unread (docs/unread-model.md §4.2).
    mod admin_lines {
      use super::*;

      #[test]
      fn a_line_is_a_change_row_with_the_commits_id() {
        let (backend, conversation, _) = mention_fixture(&[]);
        store_line(&backend, &conversation, 150, 2);
        let all = backend.all_messages(conversation.id);
        let row = backend.to_message(&all[0], &all);
        assert_eq!(row.kind, MessageKind::Change);
        assert_eq!(row.id, id::<MessageId>(150), "not shown as sending");
      }

      #[test]
      fn a_line_after_the_read_position_is_never_unread() {
        let (backend, mut conversation, users) = mention_fixture(&[(2, "before", &[])]);
        conversation.maybe_my_membership = Some(test_membership());
        set_server_read(&backend, &conversation, id(101));
        let unread = |backend: &CoreChatBackend<MemoryStore>| {
          backend
            .to_conversation(&conversation, &users, &backend.mention_preferences())
            .unread_count
        };
        store_line(&backend, &conversation, 150, 2);
        assert_eq!(unread(&backend), 0, "newer than everything read");
        records::put_json(
          &backend.store,
          Table::Conversations,
          &conversation.id.to_string(),
          &conversation,
        )
        .unwrap();
        assert_eq!(
          backend.ui_first_unread(conversation.id),
          None,
          "no new messages line"
        );
      }

      #[test]
      fn the_users_own_approval_is_not_unread() {
        let (backend, conversation, users) = mention_fixture(&[]);
        store_line(&backend, &conversation, 150, 1);
        assert_eq!(
          backend
            .to_conversation(&conversation, &users, &backend.mention_preferences())
            .unread_count,
          0
        );
      }

      /// The line of commit `commit` about user 3, written as `sender`'s.
      fn store_line(
        backend: &CoreChatBackend<MemoryStore>,
        conversation: &ConversationResponse,
        commit: i64,
        sender: i64,
      ) {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&commit.to_be_bytes());
        backend
          .store
          .upsert_message(&StoredMessage {
            conversation_id: conversation.id,
            client_message_id: ClientMessageId::from_bytes(bytes),
            maybe_server_id: None,
            sender_user_id: id(sender),
            maybe_thread_id: None,
            sent_at_ms: 0,
            content: MessageContent::Event {
              event: ConversationEvent::AdminJoined {
                user: id(3),
                is_approved: true,
              },
            },
            is_edited: false,
            edits: Vec::new(),
            maybe_edit_id: None,
            is_pinned: false,
            maybe_verified_commit: Some(id(commit)),
            maybe_server_change: None,
            maybe_unreadable: None,
          })
          .unwrap();
      }
    }

    /// Issue #818: a line about a change the server reports is a change row at its place, counts
    /// as unread like a message there unless it names the user, and names nobody unless an
    /// announcement matched it.
    mod server_change_lines {
      use teamcraft_client_api::actions::WorkspaceEvent;

      use crate::store::{ChangeActor, ServerChange, nobody};

      use super::*;

      #[test]
      fn a_line_is_a_change_row_at_its_place_naming_whom_it_names() {
        let (backend, conversation, _) = mention_fixture(&[]);
        store_line(&backend, &conversation, 150, ChangeActor::Nobody, nobody());
        let all = backend.all_messages(conversation.id);
        let row = backend.to_message(&all[0], &all);
        assert_eq!(row.kind, MessageKind::Change);
        assert_eq!(row.id, id::<MessageId>(150), "not shown as sending");
        let extras = backend.ui_message_extras(conversation.id, &[row.id]);
        assert_eq!(
          extras[0].maybe_workspace_event,
          Some(WorkspaceEvent::Archived { maybe_by: None })
        );

        let announcement = ClientMessageId::from_bytes([9; 16]);
        store_line(
          &backend,
          &conversation,
          150,
          ChangeActor::Announced { announcement },
          id(2),
        );
        let extras = backend.ui_message_extras(conversation.id, &[row.id]);
        assert_eq!(
          extras[0].maybe_workspace_event,
          Some(WorkspaceEvent::Archived {
            maybe_by: Some(id(2))
          })
        );
      }

      #[test]
      fn a_line_after_the_read_position_is_never_unread() {
        let (backend, mut conversation, users) = mention_fixture(&[(2, "before", &[])]);
        conversation.maybe_my_membership = Some(test_membership());
        set_server_read(&backend, &conversation, id(101));
        store_line(&backend, &conversation, 150, ChangeActor::Nobody, nobody());
        let unread = backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .unread_count;
        assert_eq!(unread, 0, "newer than everything read, by nobody named");
      }

      #[test]
      fn the_users_own_change_is_not_unread() {
        let (backend, conversation, users) = mention_fixture(&[]);
        store_line(&backend, &conversation, 150, ChangeActor::ThisDevice, id(1));
        assert_eq!(
          backend
            .to_conversation(&conversation, &users, &backend.mention_preferences())
            .unread_count,
          0
        );
      }

      /// The line "This channel was archived" at `at`, naming `actor` (sent as `sender`).
      fn store_line(
        backend: &CoreChatBackend<MemoryStore>,
        conversation: &ConversationResponse,
        at: i64,
        actor: ChangeActor,
        sender: UserId,
      ) {
        let mut bytes = [0xff_u8; 16];
        bytes[..8].copy_from_slice(&at.to_be_bytes());
        backend
          .store
          .upsert_message(&StoredMessage {
            conversation_id: conversation.id,
            client_message_id: ClientMessageId::from_bytes(bytes),
            maybe_server_id: None,
            sender_user_id: sender,
            maybe_thread_id: None,
            sent_at_ms: 0,
            content: MessageContent::Event {
              event: ConversationEvent::Archived,
            },
            is_edited: false,
            edits: Vec::new(),
            maybe_edit_id: None,
            is_pinned: false,
            maybe_verified_commit: None,
            maybe_server_change: Some(ServerChange {
              at: id(at),
              seen_after: id(at - 1),
              seen_until: id(at - 1),
              actor,
            }),
            maybe_unreadable: None,
          })
          .unwrap();
      }
    }
  }

  fn id<T: Id>(raw: i64) -> T {
    T::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
