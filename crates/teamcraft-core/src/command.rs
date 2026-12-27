//! What the engine can be asked to do: the UI adapter queues these, the engine runs them.

use crate::client::workspace_admin::ChannelOptions;
use crate::meeting_invitees::InviteeList;
use teamcraft_client_api::actions::OutgoingMessage;
use teamcraft_client_api::calls::OrgBackgroundRule;
use teamcraft_client_api::model::{
  ConversationId, CustomStatus, GapEdge, PresenceStatus, SpaceId, ThreadId, TimestampMs, UserId,
};
use teamcraft_proto::synced_settings::SettingWrite;
use teamcraft_proto::{AttachmentId, ClientMessageId, InviteId, MessageId, SpaceRole};
use teamcraft_proto::{BackgroundId, OrgBackgroundId, ScheduledMessageId};
use teamcraft_proto::{
  CategoryId, CreateSpaceRequest, HistoryPolicy, MoveChannelRequest, UpdateConversationRequest,
  UpdateSpaceRequest,
};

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
