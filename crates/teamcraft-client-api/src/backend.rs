//! The data boundary of the UI. Components only talk to [`ChatBackend`];
//! `teamcraft-core`'s `CoreChatBackend` implements them over the encrypted local store; the UI crate
//! has a mock for development (feature `demo`, never in a shipped build).
//!
//! The trait is synchronous on purpose: it models the *local, already decrypted* store of the client
//! core. Network and decryption happen below it and arrive as store updates, which the UI picks up by
//! re-reading after a revision bump (`AppState::revision` in `teamcraft-ui`).

use std::collections::HashSet;

use teamcraft_proto::identity_reset_overview::{IdentityResetOverview, IdentityResetStep};
use teamcraft_proto::org_recovery_overview::{OrgRecoveryOverview, OrgRecoveryStep};
use teamcraft_proto::synced_settings::{SettingWrite, SyncedSettings};
use teamcraft_proto::{
  AdminBrandsResponse, AdminHealthResponse, AdminInstanceResponse, AdminMailSettingsResponse,
  AdminOidcSyncPreviewResponse, AdminOidcSyncResponse, AnnouncementResponse, AttachmentId, BackgroundId,
  BrandAssetSlot, CategoryId, ChannelModeration, CreateBrandRequest, HistoryPolicy, OrgBackgroundId,
  PermissionSchemeResponse, Role, RuntimeSettingsKey, RuntimeSettingsResponse, RuntimeSettingsSection,
  ScheduledMessageId, SchemeChange, SendTestMailRequest, SetAnnouncementRequest, SettingsTestResponse,
  UpdateBrandMailServerRequest, UpdateBrandRequest, UpdateMailSettingsRequest, WorkspacePolicy,
};

use crate::actions::{
  BrowsableChannel, CategoryInfo, ChannelChanges, FileInfo, LinkedMessage, MediaAnchor, MediaPage,
  MessageExtras, NewChannel, NewSpace, OutgoingFile, OutgoingMessage, PermalinkTarget, ReplyPreview,
  SavedItem, ShareLink, ShareLinkOptions, SpaceChanges, SpaceInvite,
};
use crate::activity::ActivityFeed;
use crate::admin::{
  AdminChannel, AdminLoad, AdminSpace, AdminSpaceChanges, AdminUser, AuditEntry, AuditFilter,
  RetentionOverride, SelfJoinOutcome, SettingsTestKind,
};
use crate::calls::{
  ActiveCall, BackgroundEffect, BackgroundImageInfo, CallEndReason, CallHistoryItem, CallMoveOffer,
  CallRequest, CallStatusSounds, CallsUnavailableReason, HuddleInfo, IncomingCall, MediaDevices, Participant,
  RemoteVideoTrack, ScreenContentMode, ScreenShareResolution,
};
use crate::calls::{
  CallPreview, CameraFallback, JoinMedia, OrgBackgroundRule, OrgBackgrounds, PreviewCamera,
};
use crate::drafts::{DraftFileItem, DraftFileTravel, DraftItem, DraftReply, SentItem};
use crate::files_query::{FilesPage, FilesQuery};
use crate::list_load::{ListLoad, LoadingList};
use crate::model::{
  Conversation, ConversationId, CustomStatus, DeviceId, FirstSync, KeyCatchUp, MembershipIssue,
  MentionableGroup, Message, MessageId, PresenceStatus, Space, SpaceId, ThreadId, ThreadSummary, TimestampMs,
  User, UserId,
};
use crate::privacy::{LastSeenVisibility, PrivacySettings};
use crate::scheduled::ScheduledOverview;
use crate::search::{ParsedQuery, SavedSearch, SearchHit, SearchResults};
use crate::thumbnails::{ThumbnailBytes, ThumbnailKey};
use crate::video_stats::VideoStatsJson;

pub trait ChatBackend {
  /// Gives backends that load data in the background (over IPC or the network) a way to tell the UI
  /// that something changed and views should re-read. Backends whose reads are instant ignore it.
  fn set_change_notifier(&self, _notify: std::rc::Rc<dyn Fn()>) {}

  /// Which conversations' entries may differ since `since`, a mark an earlier answer gave (0:
  /// nothing read yet), so the UI's totals follow a change at its own cost. Backends that don't
  /// keep track say every conversation may have.
  fn conversation_changes(&self, _since: u64) -> crate::conversation_changes::ConversationChanges {
    crate::conversation_changes::ConversationChanges::everything(0)
  }

  /// The announcement banner to show above the app, unless this user dismissed it.
  fn current_announcement(&self) -> Option<AnnouncementResponse> {
    None
  }

  fn dismiss_announcement(&self, _id: teamcraft_proto::AnnouncementId) {}

  /// The signed-in user, including the presence and custom status they chose.
  fn me(&self) -> User;
  /// Anyone known, deactivated accounts included (the authors of old messages).
  fn user(&self, id: UserId) -> Option<User>;
  /// The people to offer in lists, pickers and mentions: deactivated accounts are left out
  /// (issue #654).
  fn users(&self) -> Vec<User>;
  /// The user groups this user may mention in the conversation, with who a mention would reach:
  /// empty without `use_group_mentions` there (and in a backend without a copy of the groups).
  fn mentionable_groups(&self, _conversation: ConversationId) -> Vec<MentionableGroup> {
    Vec::new()
  }
  /// People whose name or username contains `query` (any case): the people the backend knows and,
  /// for a backend that reads the server, the server's directory, so colleagues who share nothing
  /// with the user yet are found too. Such a backend asks the server at most once per query in a
  /// while and answers with what it knows until the answer arrives (a change notification). The
  /// UI debounces typing before it asks. An empty query lists the first people alphabetically.
  fn search_people(&self, query: &str) -> Vec<User> {
    filter_people(self.users(), query)
  }

  fn spaces(&self) -> Vec<Space>;
  /// Channels of a space the user is a member of.
  fn space_conversations(&self, space: SpaceId) -> Vec<Conversation>;
  /// DMs and group DMs; they live outside spaces.
  fn direct_conversations(&self) -> Vec<Conversation>;
  /// The DMs and group DMs a space shows besides Chats (#701): those whose other people all
  /// belong to it ([`Space::direct_conversations`]), in the order of [`Self::direct_conversations`].
  fn space_direct_conversations(&self, space: SpaceId) -> Vec<Conversation> {
    let Some(ids) = self
      .spaces()
      .into_iter()
      .find(|candidate| candidate.id == space)
      .map(|space| space.direct_conversations)
      .filter(|ids| !ids.is_empty())
    else {
      return Vec::new();
    };
    let ids: HashSet<ConversationId> = ids.into_iter().collect();
    let mut list = self.direct_conversations();
    list.retain(|conversation| ids.contains(&conversation.id));
    list
  }
  /// The channels the user starred, from every space they are a member of: Chats lists them next
  /// to the favorite DMs (#1152). A left space or channel is not in it. The default asks each
  /// space; a backend that holds all conversations in one list should override it with one pass.
  fn favorite_channels(&self) -> Vec<Conversation> {
    self
      .spaces()
      .into_iter()
      .flat_map(|space| self.space_conversations(space.id))
      .filter(|conversation| conversation.is_favorite && !conversation.kind.is_direct_like())
      .collect()
  }
  /// What the list layout lists (#1151): DMs and group DMs, and the channels of every space the
  /// user is a member of. The default asks each space; a backend that holds all conversations in
  /// one list should override it with one pass.
  fn listed_conversations(&self) -> Vec<Conversation> {
    let mut list = self.direct_conversations();
    list.extend(
      self
        .spaces()
        .into_iter()
        .flat_map(|space| self.space_conversations(space.id)),
    );
    list
  }
  /// Meeting chats the user is in (docs/meetings.md): outside spaces and the sidebar's lists, but
  /// reachable by ID for the meeting's call and its chat (#1141). Backends without meetings have
  /// none.
  fn meeting_conversations(&self) -> Vec<Conversation> {
    Vec::new()
  }
  fn conversation(&self, id: ConversationId) -> Option<Conversation>;

  /// Number of rows of the feed, as [`Self::messages`] pages them: top-level messages and replies
  /// also sent to the conversation.
  fn message_count(&self, conversation: ConversationId) -> usize;

  /// How many rows arrived before the ones this backend held, since it first read the feed:
  /// older history (#1132). A row that was at `index` is then at `index + rows_prepended`, so a
  /// list can keep what it shows in place. Backends that never move rows have none.
  fn rows_prepended(&self, _conversation: ConversationId) -> usize {
    0
  }

  /// Messages of the conversation received but not readable on this device yet (their keys have
  /// not arrived). Backends without end-to-end encryption have none.
  fn undecrypted_count(&self, _conversation: ConversationId) -> usize {
    0
  }
  /// When the newest top-level message was sent, for ordering conversations by recency.
  fn last_activity(&self, _conversation: ConversationId) -> Option<TimestampMs> {
    None
  }
  /// Feed rows `start..start + len`, oldest first, counted as [`Self::message_count`] counts
  /// them. Out-of-range parts are clipped.
  fn messages(&self, conversation: ConversationId, start: usize, len: usize) -> Vec<Message>;
  /// The newest `len` feed rows this backend already holds, oldest first (#2078: the sidebar's
  /// preview of a conversation). A look at the store and nothing else: it loads nothing, doesn't
  /// say the feed is wanted and marks nothing read. Fewer rows (or none) when less is held; only
  /// rows that are contiguous up to the newest one are returned.
  fn held_recent_messages(&self, _conversation: ConversationId, _len: usize) -> Vec<Message> {
    Vec::new()
  }
  /// The newest `len` feed rows, oldest first, for a watcher that looks at every conversation
  /// (the notifier): like [`Self::messages`] of the last `len` rows, all or nothing, but a backend
  /// that loads asynchronously may keep these few rows apart from the feeds the UI reads, so a look
  /// at every conversation doesn't load and hold a page of each (#2362).
  fn newest_rows(&self, conversation: ConversationId, len: usize) -> Vec<Message> {
    let count = self.message_count(conversation);
    self.messages(conversation, count.saturating_sub(len), len)
  }
  /// Messages `start..start + len` will be read soon (the rows just beyond what the feed shows):
  /// a backend that loads them asynchronously starts now, so they are there when scrolled to
  /// (issue #1050). Like a read, it says the rows are wanted: asked again after every change, so
  /// a backend may drop what neither was asked for. Backends that hold every message have
  /// nothing to do.
  fn prefetch_messages(&self, _conversation: ConversationId, _start: usize, _len: usize) {}
  /// [`Self::message_count`] and [`Self::messages`] together, for a feed window: a backend that
  /// reads the whole conversation for each of them reads it once here.
  fn message_page(&self, conversation: ConversationId, start: usize, len: usize) -> (usize, Vec<Message>) {
    (
      self.message_count(conversation),
      self.messages(conversation, start, len),
    )
  }
  /// Where `message` is in the feed, for a jump to it: an index lookup, independent of the rows
  /// a paging backend holds. Backends that hold every message find it among them.
  fn feed_position(&self, conversation: ConversationId, message: MessageId) -> crate::model::FeedPosition {
    let count = self.message_count(conversation);
    self
      .messages(conversation, 0, count)
      .iter()
      .position(|candidate| candidate.id == message)
      .map_or(crate::model::FeedPosition::Absent, crate::model::FeedPosition::At)
  }
  /// The thread root followed by its replies, oldest first.
  fn thread(&self, conversation: ConversationId, thread: ThreadId) -> Vec<Message>;
  fn followed_threads(&self) -> Vec<ThreadSummary>;

  /// Posts a message, as a thread reply when `maybe_thread` is set.
  fn post_message(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, body: &str);
  fn toggle_reaction(&self, conversation: ConversationId, message: MessageId, emoji: &str);
  fn mark_read(&self, conversation: ConversationId);
  /// Marks the conversation read from a notification that showed messages up to `message`, which
  /// the local store may not hold yet: the read position is at least that message (#2079).
  fn mark_read_notified(&self, conversation: ConversationId, _message: MessageId) {
    self.mark_read(conversation);
  }
  /// The user looked at `message` (an opened activity entry): the conversation's read position
  /// moves up to it, not to the end. Never moves back.
  fn mark_read_through(&self, _conversation: ConversationId, _message: MessageId) {}
  fn set_favorite(&self, conversation: ConversationId, is_favorite: bool);

  fn set_presence(&self, presence: PresenceStatus);
  /// Sets the presence with an end time, for a quick do-not-disturb ("for 1 hour"). Backends without
  /// timed presence keep it until changed.
  fn set_presence_until(&self, presence: PresenceStatus, _maybe_until: Option<TimestampMs>) {
    self.set_presence(presence);
  }
  fn set_custom_status(&self, maybe_status: Option<CustomStatus>);
  /// Which statuses the workspace allows (PLAN.md §4): whether there are any, whether people may
  /// write their own, and the presets. The server enforces it; the UI only offers what it allows.
  fn presence_policy(&self) -> teamcraft_proto::PresencePolicy {
    teamcraft_proto::PresencePolicy::default()
  }
  /// How large screen shares may be (#565): the share options offer 4K only where the workspace
  /// allows it, and a share asked for larger is sent at the allowed size.
  fn screen_share_policy(&self) -> teamcraft_proto::ScreenSharePolicy {
    teamcraft_proto::ScreenSharePolicy::default()
  }
  /// Whether voice messages may be recorded and how long (#204): the record button is there only
  /// when they are on.
  fn voice_message_policy(&self) -> teamcraft_proto::VoiceMessagePolicy {
    teamcraft_proto::VoiceMessagePolicy::default()
  }
  /// Who may record calls and for how long (e2ee.md §8.3): the call screen offers "Record" only
  /// to those allowed, and says so when somebody records whom it doesn't allow. Off by default.
  fn call_recording_policy(&self) -> teamcraft_proto::CallRecordingPolicy {
    teamcraft_proto::CallRecordingPolicy::default()
  }
  /// The legal hold on `conversation` under the verified policy (data-export.md §4.2): every member
  /// of a held conversation sees it. `None` when nothing verified holds it.
  fn legal_hold(&self, _conversation: ConversationId) -> Option<teamcraft_proto::LegalHold> {
    None
  }

  /// Whether the user follows the thread (followed threads feed the threads inbox).
  fn is_thread_followed(&self, _conversation: ConversationId, _thread: ThreadId) -> bool {
    true
  }
  fn set_thread_followed(&self, _conversation: ConversationId, _thread: ThreadId, _is_followed: bool) {}
  /// The user looked at the thread: its unread counters reset.
  fn mark_thread_read(&self, _conversation: ConversationId, _thread: ThreadId) {}
  /// Members who have read up to (or past) the message in a DM or group DM. Empty elsewhere and
  /// when receipts are off.
  fn seen_by(&self, _conversation: ConversationId, _message: MessageId) -> Vec<UserId> {
    Vec::new()
  }
  /// The newest message every other member of a DM or group DM has on a device (delivered ticks,
  /// #598). `None` elsewhere, when delivery is off on either side and while unknown.
  fn delivered_to_others(&self, _conversation: ConversationId) -> Option<MessageId> {
    None
  }
  /// The conversation is shown: read its members' receipts again, since those sent while this
  /// device was offline never arrive as events. Backends whose UI reads receipts itself ignore it.
  fn refresh_read_receipts(&self, _conversation: ConversationId) {}
  /// Unread counts, threads, presence and receipts the backend keeps current from gateway events.
  /// `None` when it has no gateway (the UI then asks the server itself).
  fn live_snapshot(&self) -> Option<crate::live::LiveSnapshot> {
    None
  }
  /// Counts the changes to the user's meetings the backend heard of (and reconnects, which may
  /// have lost some); a change means the meetings are to be read again. 0 without a gateway.
  fn meetings_revision(&self) -> u64 {
    0
  }
  /// Meeting notices the user joined or swiped away on another device, newest last and bounded
  /// (#1473): the UI takes this device's notice of each down. Empty without a gateway.
  fn meeting_notice_dismissals(&self) -> Vec<crate::live::LiveMeetingNoticeDismissal> {
    Vec::new()
  }
  /// Moves when the open device link requests changed (e2ee.md §5); the UI then reads them. 0
  /// without a core.
  fn link_request_mark(&self) -> u64 {
    0
  }
  /// Other people typing in a conversation itself right now, not in its threads (the indicator
  /// lasts a few seconds).
  fn typing_users(&self, _conversation: ConversationId) -> Vec<UserId> {
    Vec::new()
  }
  /// Everywhere other people type right now, in every conversation and thread (#882): the chat
  /// list, the headers and the typing lines all read this one answer.
  fn typing_now(&self) -> Vec<crate::model::TypingNow> {
    Vec::new()
  }
  /// The user types in a conversation, or with `maybe_thread` a reply in that thread: tell the
  /// other members (the core throttles).
  fn notify_typing(&self, _conversation: ConversationId, _maybe_thread: Option<crate::model::ThreadId>) {}

  /// Whether this backend holds the keys to sign workspace policy and add the admin to channels
  /// (the client core on the desktop; the browser build has none).
  fn can_sign_workspace(&self) -> bool {
    false
  }
  /// Signs and publishes a policy version. When the workspace has no signed roster yet, `owners`
  /// and `admins` become the first one. Needs [`Self::can_sign_workspace`].
  fn publish_policy(
    &self,
    _base: teamcraft_proto::WorkspacePolicy,
    _policy: teamcraft_proto::WorkspacePolicy,
    _owners: Vec<UserId>,
    _admins: Vec<UserId>,
  ) {
  }
  /// Signs and publishes this roster as the next version (owners only, admin.md §2.3). Needs
  /// [`Self::can_sign_workspace`].
  fn publish_roster(&self, _base_version: u64, _members: Vec<crate::admin::RosterEntry>) {}
  /// Adds the signed-in admin to a conversation through the encryption group (admin.md §2.2).
  fn admin_add_self(&self, _conversation: ConversationId) {}
  /// The signed-in admin asks the owners of a private channel to let them in (admin.md §2.4,
  /// `admin_self_join = owner_approval`).
  fn request_admin_join(&self, _conversation: ConversationId) {}
  /// Takes the signed-in admin's request back.
  fn withdraw_admin_join(&self, _conversation: ConversationId) {}
  /// A channel owner lets the admin in: the server membership, this device's MLS add and the
  /// visible "joined as a workspace admin" message. `history` is what the owner chose to share:
  /// `from_join` (what a self-join gets) unless they explicitly chose `full`.
  fn approve_admin_join(&self, _conversation: ConversationId, _user: UserId, _history: HistoryPolicy) {}
  fn decline_admin_join(&self, _conversation: ConversationId, _user: UserId) {}
  /// Removes a deactivated user from all chats with signed removals (admin.md §3.2.1). Needs
  /// [`Self::can_sign_workspace`].
  fn admin_remove_from_all_chats(&self, _user: UserId) {}
  /// Deletes an account (admin.md §3.2.1): the signed removals of
  /// [`Self::admin_remove_from_all_chats`], then the server's deletion; before them what the admin
  /// chose for the channels where the user is the only channel admin (issue #2784). Needs
  /// [`Self::can_sign_workspace`].
  fn admin_delete_user(&self, _user: UserId, _decisions: Vec<teamcraft_proto::LastAdminDecision>) {}
  /// See [`AdminBackend::admin_org_recovery`].
  fn org_recovery_overview(&self) -> Option<OrgRecoveryOverview> {
    None
  }
  /// See [`AdminBackend::admin_org_recovery_step`]. Needs a device with the admin's keys.
  fn org_recovery_step(&self, _step: OrgRecoveryStep) {}
  /// Encryption resets as this device's core verified them (e2ee.md §6.7): an admin's open ones, and
  /// the code of the user's own new key while no admin confirmed it.
  fn identity_reset_overview(&self) -> IdentityResetOverview {
    IdentityResetOverview::default()
  }
  /// See [`AdminBackend::admin_identity_reset_step`]. Needs a device with the admin's keys.
  fn identity_reset_step(&self, _step: IdentityResetStep) {}
  /// Removes a leftover of [`Self::group_leftovers`] from the encryption group with a removal this
  /// device signs and commits (issue #734). Needs [`Self::can_sign_workspace`].
  fn admin_remove_group_leftover(&self, _conversation: ConversationId, _user: UserId) {}
  /// Forgets the identity provider account noted for `user` (owners only, e2ee.md §3.1.4): for a
  /// member whose app signs in with another account than the noted one. Needs
  /// [`Self::can_sign_workspace`].
  fn forget_provider_account(&self, _user: UserId) {}
  /// What desktop and browser notifications may show (the verified workspace policy); `None` while
  /// the backend doesn't know it.
  fn maybe_push_content_mode(&self) -> Option<teamcraft_proto::PushContentMode> {
    None
  }
  /// [`Self::maybe_push_content_mode`], the strictest mode while it isn't known.
  fn push_content_mode(&self) -> teamcraft_proto::PushContentMode {
    self
      .maybe_push_content_mode()
      .unwrap_or(teamcraft_proto::PushContentMode::Generic)
  }
  /// The owners of the roster this device verified (admin.md §2.3); `None` when the backend has
  /// verified none.
  fn owner_roster(&self) -> Option<crate::admin::OwnerRosterStatus> {
    None
  }
  /// Identity keys this device knows (empty when the backend has no encryption keys).
  fn security_keys(&self) -> crate::remote::SecuritySnapshot {
    crate::remote::SecuritySnapshot::default()
  }
  /// Trusts the contact's new identity key after the user compared it: only the one with the
  /// fingerprint they were shown.
  fn accept_key_change(&self, _user: UserId, _shown_fingerprint: String) {}
  /// The user opened this conversation: a catch-up still running takes it next (issue #247). Only a
  /// hint; a conversation with nothing stored yet asks the core for no messages, so this is the
  /// only way the core learns it.
  fn focus_conversation(&self, _conversation: ConversationId) {}
  /// The device became idle or active; the server derives "away" from it.
  fn set_activity(&self, _is_idle: bool) {}
  /// Whether the user is looking at this desktop or web session right now (notifications.md,
  /// "Attention"); the server holds phone pushes back while a session is attentive.
  fn set_attention(&self, _is_attentive: bool) {}
  /// Whether the person is in a call right now (server roster), shown next to their name.
  fn is_in_call(&self, _user: UserId) -> bool {
    false
  }
  /// The backend's own search, saved searches and mentions, when it has them (the client core); the
  /// UI answers those screens with demo data otherwise.
  fn search_backend(&self) -> Option<&dyn SearchBackend> {
    None
  }
  /// The newest failure of an action sent to the core, in words for the user.
  fn last_action_error(&self) -> Option<String> {
    None
  }

  // Message actions (crate::actions). Defaults suit backends without them.

  /// Sends a message with everything the composer can set. The default sends the plain text.
  fn send_message(&self, message: OutgoingMessage) {
    self.post_message(message.conversation, message.maybe_thread, &message.body);
  }
  /// Shows `message` as sent while its files are still being handed over (#2364): the composer
  /// calls this in the frame of the send and [`Self::send_message`] with the same message (its
  /// client ID set here) once the files are ready, or [`Self::withdraw_before_send`] if it can't
  /// go out. Its files' sources may still be stand-ins here. The default shows nothing early.
  fn show_before_send(&self, _message: &mut OutgoingMessage) {}
  /// Takes back a message [`Self::show_before_send`] showed that doesn't go out after all.
  fn withdraw_before_send(&self, _message: &OutgoingMessage) {}
  /// Replies, pins, files, previews, edits and the rest for messages on screen.
  fn message_extras(&self, _conversation: ConversationId, _messages: &[MessageId]) -> Vec<MessageExtras> {
    Vec::new()
  }
  /// Replaces the text of one of the user's own messages; earlier versions stay visible as history.
  fn edit_message(&self, _conversation: ConversationId, _message: MessageId, _body: &str) {}
  /// Deletes one of the user's own messages for everyone.
  fn delete_message(&self, _conversation: ConversationId, _message: MessageId) {}
  /// Sends a copy of a message (re-encrypted for the target) with an optional comment.
  fn forward_message(&self, _from: ConversationId, _message: MessageId, _to: ConversationId, _comment: &str) {
  }
  /// Sends a copy of one file of a message, without the rest of an album (issue #241). A message with
  /// only this file goes whole, as with [`Self::forward_message`].
  fn forward_attachment(
    &self,
    _from: ConversationId,
    _message: MessageId,
    _attachment: AttachmentId,
    _to: ConversationId,
    _comment: &str,
  ) {
  }
  fn set_pinned(&self, _conversation: ConversationId, _message: MessageId, _is_pinned: bool) {}
  /// Sends a poll (issue #205): an encrypted message like any other.
  fn post_poll(&self, _conversation: ConversationId, _poll: crate::polls::NewPoll) {}
  /// Votes in the poll `message` for the options at `choices` (replacing the user's earlier vote;
  /// none withdraws it).
  fn vote_in_poll(&self, _conversation: ConversationId, _message: MessageId, _choices: Vec<u32>) {}
  /// Closes one of the user's own polls: no more votes count.
  fn close_poll(&self, _conversation: ConversationId, _message: MessageId) {}
  fn pinned_messages(&self, _conversation: ConversationId) -> Vec<Message> {
    Vec::new()
  }
  /// Saves a message for later (personal, synced to the user's devices, encrypted).
  fn set_saved(&self, _conversation: ConversationId, _message: MessageId, _is_saved: bool) {}
  /// The user started to play a voice message (#204): no longer unplayed on any of their devices
  /// ([`MessageExtras::is_voice_unplayed`]).
  fn mark_voice_played(&self, _conversation: ConversationId, _message: MessageId) {}
  fn saved_items(&self) -> Vec<SavedItem> {
    Vec::new()
  }
  /// The user's own call background pictures.
  fn background_images(&self) -> Vec<BackgroundImageInfo> {
    Vec::new()
  }
  /// Adds a picture (the host normalizes it to a JPEG without metadata first); it is encrypted,
  /// uploaded and synced to the user's devices.
  fn add_background_image(&self, _name: &str, _picture: Vec<u8>) {}
  fn delete_background_image(&self, _id: BackgroundId) {}
  /// The organization's call backgrounds and their rule, from the verified workspace policy.
  fn org_backgrounds(&self) -> OrgBackgrounds {
    OrgBackgrounds::default()
  }
  /// Owners: uploads a picture (the host normalizes it to a JPEG first) and adds it to the signed
  /// policy.
  fn add_org_background(&self, _name: &str, _picture: Vec<u8>) {}
  /// Owners: removes a picture from the signed policy and deletes it.
  fn delete_org_background(&self, _id: OrgBackgroundId) {}
  /// Owners: the rule, the default and the order of the organization's backgrounds.
  fn set_org_background_rule(&self, _rule: OrgBackgroundRule) {}
  /// The workspace's custom emoji this device verified (issue #207), and the limits for new ones.
  fn custom_emoji(&self) -> crate::custom_emoji::CustomEmojiSet {
    crate::custom_emoji::CustomEmojiSet::default()
  }
  /// A custom emoji's picture when this device holds it, checked against its hash: of the set, or
  /// of an emoji deleted since that earlier messages still show.
  fn custom_emoji_picture(&self, _sha256: teamcraft_proto::CustomEmojiHash) -> Option<Vec<u8>> {
    None
  }
  /// The UI needs the custom emoji (the picker, the `:` suggestions, a picture it lacks): a backend
  /// that reads them from the server does so now unless it did lately and nothing changed.
  fn want_custom_emoji(&self) {}
  /// Admins: signs and adds an emoji (a still PNG or WebP picture within the limits).
  fn add_custom_emoji(&self, _shortcode: &str, _picture: Vec<u8>) {}
  /// Admins: a new name for an emoji, signed again.
  fn rename_custom_emoji(&self, _id: teamcraft_proto::CustomEmojiId, _shortcode: &str) {}
  /// Admins: deletes an emoji; messages that use it stay as they are.
  fn delete_custom_emoji(&self, _id: teamcraft_proto::CustomEmojiId) {}
  /// The workspace's sticker packs this device verified (issue #2132), and the limits for new ones.
  fn sticker_packs(&self) -> teamcraft_proto::StickerSet {
    teamcraft_proto::StickerSet::default()
  }
  /// A sticker's picture when this device holds it, checked against its hash: of the set, or of a
  /// sticker removed since that earlier messages still show.
  fn sticker_picture(&self, _sha256: teamcraft_proto::CustomEmojiHash) -> Option<Vec<u8>> {
    None
  }
  /// The UI needs the sticker packs (the sticker picker, a picture it lacks): a backend that reads
  /// them from the server does so now unless it did lately and nothing changed.
  fn want_sticker_packs(&self) {}
  /// Sends a sticker: an encrypted message whose text `fallback` older apps and push previews show.
  fn post_sticker(
    &self,
    _conversation: ConversationId,
    _maybe_thread: Option<ThreadId>,
    _sticker: teamcraft_proto::StickerRef,
    _fallback: String,
  ) {
  }
  /// Admins: creates an empty pack, signed by this device.
  fn create_sticker_pack(&self, _name: &str) {}
  /// Admins: uploads a picture (a still PNG or WebP within the limits) and appends it to a pack.
  fn add_sticker(&self, _pack: teamcraft_proto::StickerPackKey, _name: &str, _alt: &str, _picture: Vec<u8>) {}
  /// Admins: renames the pack, or renames, removes or moves one of its stickers.
  fn change_sticker_pack(
    &self,
    _pack: teamcraft_proto::StickerPackKey,
    _change: teamcraft_proto::StickerPackChange,
  ) {
  }
  /// Admins: deletes a pack; messages that sent its stickers stay as they are.
  fn delete_sticker_pack(&self, _pack: teamcraft_proto::StickerPackKey) {}
  /// A link to the message that only members of the conversation can open.
  fn permalink(&self, _conversation: ConversationId, _message: MessageId) -> Option<String> {
    None
  }
  /// Where a permalink points, if the user is a member there.
  fn resolve_permalink(&self, _link: &str) -> Option<PermalinkTarget> {
    None
  }
  /// The message a permalink points to, for its embedded preview, read from this device's store
  /// and only if the user is a member of its conversation. `None` while a backend that loads in the
  /// background is still looking, and from backends that can't read messages.
  fn linked_message(&self, _link: &str) -> Option<LinkedMessage> {
    None
  }
  /// Marks the conversation unread from this message on.
  fn mark_unread(&self, _conversation: ConversationId, _from: MessageId) {}
  /// The first message the user hasn't read, to jump to.
  /// This device is not in the conversation's encryption group yet and waits for another device of
  /// the user or a colleague to let it in; history the key bag holds is readable meanwhile.
  fn is_waiting_for_device(&self, _conversation: ConversationId) -> bool {
    false
  }
  /// How far the conversations with messages waiting for keys have caught up (a newly linked
  /// device, issue #888); `None` while nothing waits. Backends without end-to-end encryption have
  /// none.
  fn key_catch_up(&self) -> Option<KeyCatchUp> {
    None
  }
  /// How far the first sync of a newly set up device is; `None` when none runs. Backends that keep
  /// no local history have none.
  fn first_sync(&self) -> Option<FirstSync> {
    None
  }
  /// Removals and leaves on their way or failed, people left in the encryption group (for admins)
  /// and a server refusing the group, for the conversation's banners.
  fn membership_issues(&self, _conversation: ConversationId) -> Vec<MembershipIssue> {
    Vec::new()
  }
  /// Tries a failed removal or leave again, or signs the removal of somebody left in the group.
  fn retry_removal(&self, _conversation: ConversationId, _user: UserId) {}
  /// "Keep": drops an unconfirmed (or failed) removal without doing anything more.
  fn discard_removal(&self, _conversation: ConversationId, _user: UserId) {}
  /// "Retry" on a DM whose encryption setup waits for a welcome or failed.
  fn retry_dm_setup(&self, _conversation: ConversationId) {}
  /// Sets up the encryption of a meeting chat this user just scheduled or started, with the users
  /// they invited (the organizer's own request), or of a meeting they join as its organizer (the
  /// server's attendees, of which only users the organizer's signed list names go in, #1726).
  /// `meeting` goes into the group's anchor when this device founds it (D10, #1747).
  fn set_up_meeting_chat(
    &self,
    _conversation: ConversationId,
    _meeting: teamcraft_proto::MeetingId,
    _invitees: crate::meeting_invitees::ChatInvitees,
  ) {
  }
  /// The organizer saved a changed invitee list of a meeting: `invitees` is the whole list, `removed`
  /// the users taken off it. The new ones go into the chat's encryption group (users carried over
  /// from the server's list only where the signed list names them) and the removed ones out of it,
  /// signed by this device.
  fn update_meeting_chat_members(
    &self,
    _conversation: ConversationId,
    _meeting: teamcraft_proto::MeetingId,
    _invitees: crate::meeting_invitees::ChatInvitees,
    _removed: Vec<UserId>,
  ) {
  }
  /// "Add people" in a DM or group DM call (docs/meetings.md, "A call becomes a meeting"): a meeting
  /// room with the people in the call (`in_call`, as the call shows them) and `added`, whose
  /// encryption group gets exactly them, and the call moves there. The same `key` again (a retry)
  /// gets the same room.
  fn add_people_to_call(
    &self,
    _from: ConversationId,
    _in_call: Vec<UserId>,
    _added: Vec<UserId>,
    _maybe_title: Option<String>,
    _key: teamcraft_proto::IdempotencyKey,
  ) {
  }
  /// The announced move of the call of `from` into `to`, if a member of `from`'s encryption group
  /// announced one; the server's `call_move` alone shows nothing.
  fn call_move_offer(&self, _from: ConversationId, _to: ConversationId) -> Option<CallMoveOffer> {
    None
  }
  /// Checks a move before this device follows it: announced in `from`'s group, and `to`'s group
  /// holds nobody but `from`'s members and the people the announcement named. Fails otherwise.
  fn accept_call_move(&self, _from: ConversationId, _to: ConversationId) {}
  /// A host admitted `user` from a meeting's lobby: lets them into the chat's encryption, on this
  /// host's own decision (never because the server made them a member).
  fn let_into_meeting_chat(&self, _conversation: ConversationId, _user: UserId) {}
  /// The app is about to hand out the link of `meeting`: makes its fragment, which
  /// [`Self::guest_link_fragment`] returns once it is there.
  fn prepare_guest_link(&self, _conversation: ConversationId, _meeting: teamcraft_proto::MeetingId) {}
  /// What goes into the meeting link's `#fragment` (`v=<organizer fingerprint>`, as this device
  /// has the organizer's key pinned), once [`Self::prepare_guest_link`] made it.
  fn guest_link_fragment(&self, _meeting: teamcraft_proto::MeetingId) -> Option<String> {
    None
  }
  /// An organizer's device, or an admitter's the organizer signed for the meeting (#1103), lets an
  /// admitted guest's device into the chat's group, until `access_ends_at_ms`, if the key it pins
  /// has the fingerprint the guest's page reported (e2ee.md §4.6, "Meeting guests").
  fn let_guest_into_meeting_chat(
    &self,
    _conversation: ConversationId,
    _guest: UserId,
    _knock_fingerprint: String,
    _access_ends_at_ms: i64,
  ) {
  }
  /// Pins a waiting guest's key and makes its key code, which [`Self::guest_key_code`] returns.
  fn prepare_guest_key_code(&self, _guest: UserId) {}
  /// The key code of a waiting guest's key as this device pinned it, for the lobby entry.
  fn guest_key_code(&self, _guest: UserId) -> Option<String> {
    None
  }
  /// Whether the owners' signed roster vouches for `user` as a workspace member: only then does a
  /// meeting's lobby let them in as a member, never by the server's user kind (#1873).
  fn is_signed_member(&self, _user: UserId) -> bool {
    false
  }
  /// Whether this device treats `user` as a guest in the meeting chat `conversation`: anybody the
  /// owners' signed roster doesn't vouch for, but its hosts and the organizer's admitters, whatever
  /// the server's user kind says (#1926). For the "Guest" marks; `false` in other conversations.
  fn is_meeting_guest(&self, _conversation: ConversationId, _user: UserId) -> bool {
    false
  }
  /// Keeps the lobby setting the organizer chose for a meeting on this device.
  fn note_meeting_lobby(&self, _meeting: teamcraft_proto::MeetingId, _has_lobby: bool) {}
  /// Whether the organizer chose "no lobby" for the meeting on this device: only then does it let
  /// guests of the link in by itself.
  fn is_open_by_own_record(&self, _meeting: teamcraft_proto::MeetingId) -> bool {
    false
  }
  /// Keeps the schedule the organizer set for a meeting on this device: the admitters' signed
  /// validity follows it, not a later end the server reports (#1919).
  fn note_meeting_schedule(
    &self,
    _meeting: teamcraft_proto::MeetingId,
    _note: crate::meeting_schedule::ScheduleNote,
  ) {
  }
  /// Closes a meeting the organizer cancelled or ended for good here (#1939): its lobby and
  /// schedule records go, and a mark caps any later signed validity at this moment. Called after
  /// this device's own cancel or end, never on the server's word about a meeting's status.
  fn forget_meeting_records(&self, _meeting: teamcraft_proto::MeetingId) {}
  /// Lifts the close mark of a meeting the organizer restored here (#1983): called after this
  /// device's own restore of the whole meeting was taken, with the restored meeting's organizer.
  /// Only that organizer's device lifts it; the records kept at the close come back.
  fn reopen_meeting_records(&self, _meeting: teamcraft_proto::MeetingId, _organizer: UserId) {}
  /// The organizer's device signs and publishes who may let guests into the meeting, if that
  /// changed or the list ends before the meeting does (#1103). `server_times` is the meeting (or
  /// occurrence) as the server lists it; the end signed is capped by this device's own record
  /// (`meeting_schedule::admitters_until`, #1919).
  fn sync_meeting_admitters(
    &self,
    _meeting: teamcraft_proto::MeetingId,
    _conversation: ConversationId,
    _server_times: crate::meeting_schedule::MeetingTimes,
  ) {
  }
  /// A member's device checks the organizer-signed admitters of the meeting whose chat is
  /// `conversation`, which [`Self::admits_link_arrivals`] then answers from.
  fn check_meeting_admission(&self, _conversation: ConversationId) {}
  /// The organizer's device signs and publishes who hosts the meeting, or hands it over (#1720);
  /// [`Self::meeting_hosts_change`] tells how it went.
  fn change_meeting_hosts(&self, _change: crate::meeting_hosts::MeetingHostsChange) {}
  /// How the last change of the hosts of the meeting whose chat is `conversation` went on this
  /// device; `None` before one.
  fn meeting_hosts_change(
    &self,
    _conversation: ConversationId,
  ) -> Option<crate::meeting_hosts::HostsChangeState> {
    None
  }
  /// Whether this member's device lets people of the meeting link in by itself: the
  /// organizer-signed admitters of the meeting chat name this user and say "no lobby", and are in
  /// force at `now_ms`.
  fn admits_link_arrivals(&self, _conversation: ConversationId, _now_ms: i64) -> bool {
    false
  }
  /// Unconfirmed removals in every conversation, for the admin console: an admin outside the
  /// group doesn't see the conversation.
  fn unconfirmed_removals(&self) -> Vec<(ConversationId, UserId)> {
    Vec::new()
  }
  /// Users still in an encryption group of this device whom the server no longer lists, confirmed
  /// by fresh member lists and with no signed removal on its way: for the admin console only,
  /// never shown to members (#661).
  fn group_leftovers(&self) -> Vec<(ConversationId, UserId)> {
    Vec::new()
  }
  /// Leavers this device's app left for an admin because it reached its daily limit of automatic
  /// removals (docs/provisioning.md §3.2): for the admin console.
  fn leavers_held_by_limit(&self) -> usize {
    0
  }

  fn first_unread(&self, _conversation: ConversationId) -> Option<MessageId> {
    None
  }
  /// Reactions of others to the user's own messages here that the user hasn't seen yet
  /// (notifications.md, "Reactions to my messages"). Read from an index, not the messages.
  fn unseen_reactions(&self, _conversation: ConversationId) -> crate::model::UnseenReactions {
    crate::model::UnseenReactions::default()
  }
  /// The user saw the reactions to these messages (they were in view, or the user jumped to
  /// them). Synced to the user's devices; never taken back.
  fn mark_reactions_seen(&self, _conversation: ConversationId, _messages: Vec<MessageId>) {}
  /// The newest message the server stored in the conversation, reactions, edits and deletions
  /// included: where `mark_read` moves the read marker. Unlike the newest row it changes when a
  /// reaction arrives, which raises the unread count too (#641).
  fn newest_message(&self, _conversation: ConversationId) -> Option<MessageId> {
    None
  }
  /// Moves when the account's synced settings changed; the UI then reads them. 0 until the device
  /// merged the account once, and without a core: settings don't follow the account then.
  fn settings_mark(&self) -> u64 {
    0
  }
  /// Moves when the server refused this device's key bag as too large; the UI says so.
  fn key_bag_refused_mark(&self) -> u64 {
    0
  }
  /// The settings that follow the account (encrypted, e2ee.md §6.4), with keys of newer clients.
  fn account_settings(&self) -> SyncedSettings {
    SyncedSettings::new()
  }
  /// Hands this device's setting changes to the account. Call debounced: each goes into the key
  /// bag, which is encrypted and uploaded as a whole.
  fn write_settings(&self, _writes: Vec<SettingWrite>) {}
  /// The unsent text of a conversation or thread (synced to the user's devices, encrypted).
  fn draft(&self, _conversation: ConversationId, _maybe_thread: Option<ThreadId>) -> Option<String> {
    None
  }
  /// Stores the draft; an empty body removes it. Call debounced while typing.
  fn set_draft(&self, _conversation: ConversationId, _maybe_thread: Option<ThreadId>, _body: &str) {}
  /// Stores `body` as the draft if the stored one still is `expected` (empty: there is none); a draft
  /// written since stays. For what settles after the user left the composer.
  fn replace_draft(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    expected: &str,
    body: &str,
  ) {
    if self.draft(conversation, maybe_thread).unwrap_or_default() == expected {
      self.set_draft(conversation, maybe_thread, body);
    }
  }
  /// Tells the core what the composer's draft says now, so it previews the draft's first link
  /// (#2073). Call debounced while typing, and once more right before sending. A new or vanished
  /// link cancels the fetch of the old one; the same link again does nothing.
  fn update_composer_link(
    &self,
    _conversation: ConversationId,
    _maybe_thread: Option<ThreadId>,
    _body: &str,
  ) {
  }
  /// The link preview the composer shows under its draft; read again on each change notification.
  fn composer_link_preview(
    &self,
    _conversation: ConversationId,
    _maybe_thread: Option<ThreadId>,
  ) -> crate::actions::ComposerLinkPreview {
    crate::actions::ComposerLinkPreview::None
  }
  /// The remove button of the composer's preview: this link of the draft gets none, also after a
  /// restart, until the draft links somewhere else.
  fn remove_composer_link_preview(&self, _conversation: ConversationId, _maybe_thread: Option<ThreadId>) {}
  /// What the conversation's composer replies to, as a quote (#1115); `None` once the message is
  /// gone. Kept on this device only.
  fn draft_reply(&self, _conversation: ConversationId) -> Option<ReplyPreview> {
    None
  }
  /// Keeps what the conversation's composer replies to, so it survives the app being killed
  /// (#1115); `None` forgets it. Stays on this device, unlike the draft's text.
  fn set_draft_reply(&self, _conversation: ConversationId, _maybe_reply: Option<DraftReply>) {}
  /// Attaches files to the draft (#1220). With [`DraftFileTravel::WithDraft`] they go up at once,
  /// so they travel with the draft to the user's other devices; with [`DraftFileTravel::OnSend`]
  /// they wait on this device and go up with their message (#1585). Sending them names them with
  /// [`crate::actions::FileSource::Draft`].
  fn attach_draft_files(
    &self,
    _conversation: ConversationId,
    _maybe_thread: Option<ThreadId>,
    _files: Vec<OutgoingFile>,
    _travel: DraftFileTravel,
  ) {
  }
  /// The files attached to the draft, in the order they were attached.
  fn draft_files(
    &self,
    _conversation: ConversationId,
    _maybe_thread: Option<ThreadId>,
  ) -> Vec<DraftFileItem> {
    Vec::new()
  }
  /// Takes a file out of the draft on every device of the user; the server deletes it.
  fn remove_draft_file(&self, _conversation: ConversationId, _maybe_thread: Option<ThreadId>, _id: &str) {}
  /// Deletes the draft with its files, on every device of the user.
  fn discard_draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) {
    self.set_draft(conversation, maybe_thread, "");
    for file in self.draft_files(conversation, maybe_thread) {
      self.remove_draft_file(conversation, maybe_thread, &file.id);
    }
  }
  /// Moves whenever the calendars or their entries on this device changed (docs/calendar.md §11):
  /// the calendar screens read again. 0 in backends without calendars.
  fn calendar_mark(&self) -> u64 {
    0
  }
  /// Moves whenever the reminders to schedule may have changed (§8): the shells read
  /// [`Self::next_calendar_reminders`] and reschedule.
  fn calendar_reminders_mark(&self) -> u64 {
    0
  }
  /// The calendars, the default one first.
  fn calendars(&self) -> Vec<crate::calendar::view::CalendarView> {
    Vec::new()
  }
  /// A range of the calendars, expanded and laid out (local store only, no request).
  fn calendar_range(
    &self,
    _query: &crate::calendar::view::RangeQuery,
  ) -> crate::calendar::view::CalendarRange {
    crate::calendar::view::CalendarRange::default()
  }
  /// Every task of the calendars shown, for the Tasks panel.
  fn calendar_tasks(&self) -> Vec<crate::calendar::view::OccurrenceView> {
    Vec::new()
  }
  /// The editor's view of an entry or occurrence.
  fn calendar_entry(
    &self,
    _entry: &crate::calendar::view::EntryRef,
  ) -> Option<crate::calendar::view::EntryDetailsView> {
    None
  }
  /// The user's calendar settings (synced, §10.4).
  fn personal_calendar_settings(&self) -> crate::calendar::settings::CalendarSettings {
    crate::calendar::settings::CalendarSettings::default()
  }
  /// Merge notices not dismissed yet ("Changed by someone else while you edited").
  fn calendar_conflicts(&self) -> Vec<crate::calendar::view::ConflictNotice> {
    Vec::new()
  }
  /// The next reminders, soonest first, at most `max` (§8.1): what the shells hand to the OS.
  fn next_calendar_reminders(
    &self,
    _now_ms: TimestampMs,
    _maybe_missed_since_ms: Option<TimestampMs>,
    _maybe_zone: Option<&str>,
    _max: u32,
  ) -> Vec<crate::calendar::view::ReminderView> {
    Vec::new()
  }
  /// Queues a calendar command for the core.
  fn calendar_command(&self, _command: crate::calendar::view::CalendarCommand) {}
  /// Changes others made to team calendars the user asked to hear about (docs/calendar.md §8),
  /// oldest first, until dismissed (`DismissChangeNotice`). Read again when the calendar mark moves.
  fn calendar_change_notices(&self) -> Vec<crate::calendar::view::CalendarChangeNotice> {
    Vec::new()
  }
  /// "Find a time" (docs/calendar.md §6.3): the answer to `lookup` as far as it is in, asked of the
  /// server when it isn't or is older than a minute (`Loading` until then; the calendar mark moves
  /// when it arrives). Never waits on the network.
  fn free_busy(
    &self,
    _lookup: &crate::calendar::busy::FreeBusyLookup,
  ) -> crate::calendar::busy::FreeBusyView {
    crate::calendar::busy::FreeBusyView::unavailable()
  }
  /// People removed from the space (or made guests) whom its team calendars' group still holds
  /// until a workspace owner's or admin's device removes them: "removal pending" in the space's
  /// member list (e2ee.md §4.15).
  fn space_pending_removals(&self, _space: SpaceId) -> Vec<UserId> {
    Vec::new()
  }
  /// The verified policy's rules for calendar apps (docs/calendar.md §7.2): which calendars an app
  /// password may reach and whether subscribe links are offered. The defaults before a policy was
  /// verified; the server checks either way.
  fn calendar_access_rules(&self) -> crate::calendar::access::CalendarAccessRules {
    crate::calendar::access::CalendarAccessRules::default()
  }

  /// The user's open reminders, soonest first (docs/reminders.md).
  fn reminder_overview(&self) -> crate::reminders::ReminderOverview {
    crate::reminders::ReminderOverview::default()
  }
  /// Moves whenever the reminders changed or this device's clock turned out to be off: the shells
  /// set their alarms again.
  fn reminders_mark(&self) -> u64 {
    0
  }
  fn reminder_command(&self, _command: crate::reminders::ReminderCommand) {}
  /// The messages waiting for their time, and the rule that applies (docs/scheduled-messages.md).
  /// A backend that can't keep them answers with scheduling off, so nothing offers it.
  fn scheduled_overview(&self) -> ScheduledOverview {
    ScheduledOverview::default()
  }
  /// Keeps a message for `due_at` (server time). The caller checked [`crate::scheduled::ScheduleCheck`].
  fn schedule_message(&self, _message: OutgoingMessage, _due_at: TimestampMs) {}
  /// Changes the text and time of a waiting message.
  fn update_scheduled(&self, _id: ScheduledMessageId, _body: &str, _due_at: TimestampMs) {}
  fn cancel_scheduled(&self, _id: ScheduledMessageId) {}
  /// Sends a waiting message now, whatever its time and status: the user decided.
  fn send_scheduled_now(&self, _id: ScheduledMessageId) {}
  /// "Report a problem" (docs/bug-reports.md): queued on the device, then sent encrypted to the
  /// recipients the verified policy names.
  fn send_bug_report(&self, _report: crate::bug_report::BugReport) {}
  /// Who this user's problem reports go to under the verified policy.
  fn bug_report_recipients(&self) -> Vec<UserId> {
    Vec::new()
  }
  /// Every draft of the user, of one space or (`None`) of all conversations, last edited first.
  fn drafts(&self, _maybe_space: Option<SpaceId>) -> Vec<DraftItem> {
    Vec::new()
  }
  /// The user's newest sent messages, of one space or (`None`) of all conversations, newest first,
  /// as far as this device holds them.
  fn sent_messages(&self, _maybe_space: Option<SpaceId>) -> Vec<SentItem> {
    Vec::new()
  }
  /// Starts (or finds) the direct conversation with a person; it shows up in the lists when ready.
  fn open_dm(&self, _user: UserId) {}
  /// Starts (or finds) the group DM with exactly these people and the user.
  fn open_group_dm(&self, _users: Vec<UserId>) {}
  /// Confirms having read a message that asked for acknowledgement.
  fn acknowledge(&self, _conversation: ConversationId, _message: MessageId) {}
  /// Sends an own message again that the server rejected.
  fn retry_send(&self, _conversation: ConversationId, _message: MessageId) {}
  /// Drops an own message the server rejected, instead of sending it again.
  fn discard_unsent(&self, _conversation: ConversationId, _message: MessageId) {}
  /// Stops uploading one file of an own message that is still going up (`file_id` from its
  /// [`crate::actions::FileInfo`]): the message goes out without it, or not at all when nothing is
  /// left of it.
  fn cancel_upload(&self, _conversation: ConversationId, _message: MessageId, _file_id: &str) {}
  /// Stops all files of an own message that is still going up (its one upload control): the
  /// message goes out with its text only, or not at all when it has none.
  fn cancel_message_upload(&self, _conversation: ConversationId, _message: MessageId) {}

  // Files.

  /// Files of a conversation, newest first.
  fn conversation_files(&self, _conversation: ConversationId) -> Vec<FileInfo> {
    Vec::new()
  }
  /// A page of the Files view ([`crate::files_query`]). A core reads only what the page shows,
  /// through its index of the messages with files (issue #1509); the default reads each
  /// conversation's files. `None` while a backend that asks the core waits for its answer (a change
  /// notification follows), so the view never mistakes a page not read yet for an empty one.
  fn files_page(&self, query: &FilesQuery<'_>) -> Option<FilesPage> {
    Some(crate::files_query::files_page(self, query))
  }
  /// The newest `limit` files of a conversation, newest first, and whether older ones exist: the
  /// Files & links tab pages through them (issue #1814). A core reads only the messages of the
  /// page through its index of the messages with files; the default reads all of them. `None`
  /// while a backend that asks the core waits for its answer (a change notification follows).
  fn conversation_files_page(&self, conversation: ConversationId, limit: usize) -> Option<FilesPage> {
    Some(FilesPage::of_found(self.conversation_files(conversation), limit))
  }
  /// The newest `limit` links shared in a conversation, newest first. A core reads them through
  /// its index of the messages with links (issue #609); the default reads the messages newest
  /// first and stops once `limit` links are found. `None` while a backend that asks the core waits
  /// for its answer (a change notification follows), so the tab never mistakes a page not read
  /// yet for an empty one.
  fn conversation_links(&self, conversation: ConversationId, limit: usize) -> Option<crate::links::LinkPage> {
    Some(crate::links::links_page(self, conversation, limit))
  }
  /// A page of at most `max_messages` messages with pictures or videos at `anchor`, newest first
  /// (the image viewer pages through a conversation with it, #274). Bounded work: a core reads
  /// only what the page holds. The default pages the whole list. `None` while a backend that asks
  /// the core waits for its answer (a change notification follows), so the viewer never mistakes
  /// a page not read yet for an empty one (#637).
  fn conversation_media(
    &self,
    conversation: ConversationId,
    anchor: MediaAnchor,
    max_messages: usize,
  ) -> Option<MediaPage> {
    Some(MediaPage::from_files(
      self.conversation_files(conversation),
      anchor,
      max_messages,
    ))
  }
  /// One file of a message of the conversation (`file_id` of [`FileInfo`]), if this device holds
  /// the message and it still has the file: what a page of notes shows for a file it names. A core
  /// reads the one message; the default looks through the conversation's files.
  fn conversation_file(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) -> Option<FileInfo> {
    self
      .conversation_files(conversation)
      .into_iter()
      .find(|file| file.message == message && file.file_id == file_id)
  }
  /// The thumbnails of `keys` that answers named lately (#2674), in the order asked; a missing one
  /// has no bytes. A backend without a core names none.
  fn thumbnails(&self, keys: &[ThumbnailKey]) -> Vec<ThumbnailBytes> {
    keys
      .iter()
      .map(|key| ThumbnailBytes {
        key: key.clone(),
        maybe_bytes: None,
      })
      .collect()
  }
  /// Fetches and decrypts a file; its [`FileInfo::transfer`] reports progress and the local path.
  fn download_file(&self, _conversation: ConversationId, _message: MessageId) {}
  /// Like [`Self::download_file`], for one file of the message (`file_id` of [`FileInfo`]).
  fn download_attachment(&self, conversation: ConversationId, message: MessageId, _file_id: &str) {
    self.download_file(conversation, message);
  }
  /// Creates a public download link for one file of a message (`file_id` of [`FileInfo`],
  /// e2ee.md §4.5.1); it appears in [`Self::share_links`].
  fn create_share_link(
    &self,
    _conversation: ConversationId,
    _message: MessageId,
    _file_id: &str,
    _options: ShareLinkOptions,
  ) {
  }
  /// The share links of one file of a message.
  fn share_links(
    &self,
    _conversation: ConversationId,
    _message: MessageId,
    _file_id: &str,
  ) -> Vec<ShareLink> {
    Vec::new()
  }
  /// Stops the share link `share_id` of one file from working.
  fn revoke_share_link(
    &self,
    _conversation: ConversationId,
    _message: MessageId,
    _file_id: &str,
    _share_id: &str,
  ) {
  }
  /// Asks the server for the current download counts of the file's links (they show in
  /// [`Self::share_links`] once the answer is in); links revoked elsewhere or expired drop out.
  fn refresh_share_links(&self, _conversation: ConversationId, _message: MessageId, _file_id: &str) {}
  /// Largest file the server accepts, if known.
  fn max_upload_bytes(&self) -> Option<u64> {
    None
  }
  /// How large a poll the user may send (issue #2120): what the server published, else the
  /// built-in limits.
  fn poll_limits(&self) -> crate::polls::PollLimits {
    crate::polls::PollLimits::default()
  }
  /// Whether and how large a motion part of a Live Photo or Motion Photo the user may send (issue
  /// #2181): what the server published, else the built-in limits. The phones check it before
  /// they take the clip out of the picture.
  fn motion_limits(&self) -> teamcraft_proto::MotionLimits {
    teamcraft_proto::MotionLimits::default()
  }
  /// Files saved to disk, newest first: the app's downloads list. `None` where there is no list
  /// (the browser keeps its own) and while a backend that asks the core waits for the answer.
  fn downloads(&self) -> Option<Vec<crate::actions::DownloadEntry>> {
    None
  }
  /// Pauses, continues, cancels, clears, opens or shows a download of [`Self::downloads`].
  fn control_download(&self, _file_id: &str, _control: crate::actions::DownloadControl) {}

  // Spaces and channels.

  fn create_space(&self, _space: NewSpace) {}
  fn update_space(&self, _space: SpaceId, _changes: SpaceChanges) {}
  /// Founds a channel with the options of the "new channel" dialog.
  fn create_channel_with(&self, _channel: NewChannel) {}
  fn update_channel(&self, _conversation: ConversationId, _changes: ChannelChanges) {}
  /// Public channels of a space, joined or not (the channel browser).
  fn browse_channels(&self, _space: SpaceId) -> Vec<BrowsableChannel> {
    Vec::new()
  }
  fn join_channel(&self, _conversation: ConversationId) {}
  /// Keeps a quiet channel open (or postpones the deletion of one the inactivity policy archived)
  /// for the policy's snooze period, for the channel's owners (issue #212). A server record; the
  /// channel's notice follows with the refresh.
  fn snooze_channel_inactivity(&self, _conversation: ConversationId) {}
  /// Guest memberships ending soon that concern the user: their own, sponsored, or in a space they
  /// administer (issue #212).
  fn expiring_guests(&self) -> Vec<teamcraft_proto::ExpiringGuestResponse> {
    Vec::new()
  }
  /// Extends a guest's membership to `expires_at_ms` (server time). Offer it only where
  /// [`teamcraft_proto::ExpiringGuestResponse`] allows it; the server checks again.
  fn extend_guest(&self, _space: SpaceId, _user: UserId, _expires_at_ms: i64) {}
  /// Guests the user became the sponsor of, per space, until they close the notice.
  fn new_sponsorships(&self) -> Vec<teamcraft_proto::NewSponsorshipResponse> {
    Vec::new()
  }
  /// Closes that notice for what was handed over up to `through_ms`, on all devices.
  fn acknowledge_sponsorships(&self, _through_ms: i64) {}
  /// Open spaces of the workspace the user is not in (members only; guests are invited).
  fn joinable_spaces(&self) -> Vec<crate::model::JoinableSpace> {
    Vec::new()
  }
  fn join_space(&self, _space: SpaceId) {}
  /// `_deletes_if_last`: the user confirmed that this deletes the channel if nobody else is in it.
  fn leave_channel(&self, _conversation: ConversationId, _deletes_if_last: bool) {}
  /// How many conversations the server claimed deleted at once, if that looks suspect (e2ee.md
  /// §4.6): told to the user once, then [`Self::dismiss_suspect_deletions`].
  fn suspect_deletions(&self) -> u32 {
    0
  }
  fn dismiss_suspect_deletions(&self) {}
  /// Deletes a channel for everybody (`delete_channel`), after the user confirmed it.
  fn delete_channel(&self, _conversation: ConversationId) {}
  /// Deletes a space with its channels for everybody (`delete_space`), after the user confirmed it.
  fn delete_space(&self, _space: SpaceId) {}
  /// The user is about to confirm deleting a space: list its channels with who last named each
  /// ([`Self::space_deletion_preview`] once it is there). The deletion then signs those.
  fn prepare_space_deletion(&self, _space: SpaceId) {}
  /// What [`Self::prepare_space_deletion`] found, if it is done.
  fn space_deletion_preview(&self, _space: SpaceId) -> Option<crate::model::SpaceDeletionPreview> {
    None
  }
  fn categories(&self, _space: SpaceId) -> Vec<CategoryInfo> {
    Vec::new()
  }
  fn create_category(&self, _space: SpaceId, _name: &str) {}
  fn rename_category(&self, _space: SpaceId, _category: CategoryId, _name: &str) {}
  fn delete_category(&self, _space: SpaceId, _category: CategoryId) {}
  /// Adds a person with an explicit history choice ("share history" toggle, e2ee.md §4.3).
  fn add_member_with_history(&self, _conversation: ConversationId, _user: UserId, _history: HistoryPolicy) {}
  /// Replaces the conversation's bookmarks bar (links and files shown under the header).
  fn set_bookmarks(&self, _conversation: ConversationId, _bookmarks: Vec<crate::model::Bookmark>) {}
  /// A page of the channel's shared notes as the updates this device holds (e2ee.md §4.11): the
  /// first page (`None`) or a further one; the page's editor reads them with
  /// [`crate::canvas::CanvasDoc`].
  fn canvas(
    &self,
    _conversation: ConversationId,
    _maybe_page: Option<&teamcraft_proto::CanvasPageId>,
  ) -> crate::canvas::CanvasState {
    crate::canvas::CanvasState::default()
  }
  /// Sends an edit of a page of the channel (a Yjs update; `is_snapshot`: the whole page) as an
  /// encrypted, hidden message and keeps it at once. Refused where the user may not post.
  /// `mentions`: the members the editor mentioned since its last edit and still on the page
  /// (issue #2361), notified unless it is a snapshot.
  fn edit_canvas(
    &self,
    _conversation: ConversationId,
    _maybe_page: Option<&teamcraft_proto::CanvasPageId>,
    _update: Vec<u8>,
    _is_snapshot: bool,
    _mentions: Vec<UserId>,
  ) {
  }
  /// The editor's reading of the first page's list of pages: the pages it names (`listed`) and
  /// those it names as deleted. The core can't read the list; it keeps the updates of listed pages
  /// and drops those of deleted ones (e2ee.md §4.11).
  fn note_canvas_pages(
    &self,
    _conversation: ConversationId,
    _listed: &[teamcraft_proto::CanvasPageId],
    _deleted: &[teamcraft_proto::CanvasPageId],
  ) {
  }
  /// Replaces the page's updates with `merged` (all of them as one) and its version history with
  /// `history` (the old one with the merged updates' marks added, [`crate::canvas::compaction`]),
  /// if the list is still the one of `revision`: the editor compacts what the core can't read.
  fn compact_canvas(
    &self,
    _conversation: ConversationId,
    _maybe_page: Option<&teamcraft_proto::CanvasPageId>,
    _revision: u64,
    _merged: Vec<u8>,
    _history: Vec<crate::canvas::CanvasMark>,
  ) {
  }
  /// The other members' devices that have this page of the channel's notes open now, by user and
  /// device (e2ee.md §4.11, "Who has the page open"). Asked again when the core changes and on the
  /// editor's own tick, since an entry runs out without an event.
  fn canvas_peers(
    &self,
    _conversation: ConversationId,
    _maybe_page: Option<&teamcraft_proto::CanvasPageId>,
  ) -> Vec<crate::model::CanvasPeer> {
    Vec::new()
  }
  /// The edits of a channel's notes that mentioned the user, oldest first (issue #2361); this
  /// device keeps the newest few.
  fn page_mentions(&self) -> Vec<crate::model::PageMention> {
    Vec::new()
  }
  /// Tells the other members connected now that this device has a page of the channel's notes
  /// open, where its caret is, or that it closed the page: sealed with the channel's content key,
  /// dropped while offline (a late word would be wrong). The editor paces it.
  fn announce_canvas(&self, _conversation: ConversationId, _note: crate::model::CanvasPresenceNote) {}
  /// Removes a person from a conversation (and rotates its keys).
  fn remove_member(&self, _conversation: ConversationId, _user: UserId) {}
  /// Invites someone by email to a space, as member or guest.
  fn invite_to_space(&self, _invite: SpaceInvite) {}
  /// Adds people from the directory to a space as members or guests; people already in it are
  /// skipped.
  fn add_space_members(&self, _space: SpaceId, _users: Vec<UserId>, _is_guest: bool) {}
  /// Adds people to a channel (`(user, is_guest_account)`), first to its space when `joins_space`;
  /// someone whose space add failed is not added to the channel.
  fn add_people_to_channel(
    &self,
    _conversation: ConversationId,
    _people: Vec<(UserId, bool)>,
    _history: HistoryPolicy,
    _joins_space: bool,
  ) {
  }
  /// The channel's integration-bridge sources in force, oldest first (docs/bridge.md, "Sources").
  fn integration_sources(&self, _conversation: ConversationId) -> Vec<crate::model::IntegrationSource> {
    Vec::new()
  }
  /// Whether sources the user adds would be in force: they need an admin of the verified
  /// workspace roster (signed channel roles don't count for sources yet, e2ee.md §13.1).
  fn can_manage_integration_sources(&self) -> bool {
    false
  }
  /// The "bridge public URL" the instance's admins set: where producers reach a bridge on its own
  /// host, offered in the channel's "Connect a source" section. Only people who manage the channel
  /// get it from the server; `None` for anybody else, while it is being read, and when none is
  /// set. Without one the section offers the instance's host name and the loopback default.
  fn bridge_public_url(&self, _conversation: ConversationId) -> Option<String> {
    None
  }
  /// Announces a new source in the channel: an encrypted, hidden control message the bridge reads.
  fn add_integration_source(
    &self,
    _conversation: ConversationId,
    _source: crate::model::NewIntegrationSource,
  ) {
  }
  /// Revokes a source for good: its token stops working once the bridge reads the revocation.
  fn revoke_integration_source(&self, _conversation: ConversationId, _source: teamcraft_proto::SourceId) {}
  /// Renames a source: messages sent from now on show the new name.
  fn rename_integration_source(
    &self,
    _conversation: ConversationId,
    _source: teamcraft_proto::SourceId,
    _name: String,
  ) {
  }
  /// Sets a source's picture (a small PNG, [`teamcraft_proto::check_source_picture`]) or takes it away.
  fn set_integration_source_picture(
    &self,
    _conversation: ConversationId,
    _source: teamcraft_proto::SourceId,
    _maybe_picture: Option<Vec<u8>>,
  ) {
  }
  /// A source's picture, when this device holds it; `None` shows the bot's picture.
  fn integration_source_picture(
    &self,
    _conversation: ConversationId,
    _sha256: teamcraft_proto::SourcePictureHash,
  ) -> Option<Vec<u8>> {
    None
  }
  /// The notetaker group of the verified workspace policy (e2ee.md §8.2); `None` before a policy
  /// was verified. The call screen shows the notetaker from this, never from the server's word.
  fn notetaker_policy(&self) -> Option<teamcraft_proto::NotetakerPolicy> {
    None
  }
  /// The newest move of the conversation's call into a meeting room that was announced in it (a
  /// `CallMoved` event), with the room's name set only when the user is in the room (issue #1321).
  /// The latecomers' hint is made from it ([`crate::notetaker::moved_call_hint`]).
  fn moved_call(&self, _conversation: ConversationId) -> Option<crate::notetaker::MovedCall> {
    None
  }
  /// Asks the notetaker into the conversation's call or sends it away: an encrypted, hidden
  /// control message the notetaker reads (and decides on from the verified policy).
  fn request_notetaker(&self, _conversation: ConversationId, _request: teamcraft_proto::NotetakerRequest) {}
  /// The channel's members with their roles; empty until the member list is loaded.
  fn channel_roles(&self, _conversation: ConversationId) -> Vec<crate::model::ChannelMember> {
    Vec::new()
  }
  /// Gives a channel member another role. The UI offers only what [`crate::role_rules`] allows;
  /// the server enforces the permission and its invariants, and a refusal shows as a failed
  /// action. The core then signs the channel's new roles where the user can (issue #380).
  fn set_channel_role(&self, _conversation: ConversationId, _user: UserId, _role: crate::model::ChannelRole) {
  }
  /// Reads the channel's members and signed roles afresh (the members section opened).
  fn refresh_channel_roles(&self, _conversation: ConversationId) {}
  /// For a workspace admin: what they look at in the channel's members. `None` for anybody else.
  fn channel_roles_review(&self, _conversation: ConversationId) -> Option<crate::model::ChannelRolesReview> {
    None
  }
  /// The channels where this device and a member's disagree about the signed roles.
  fn channel_role_alarms(&self) -> Vec<ConversationId> {
    Vec::new()
  }
  /// What this device holds of a channel's anchor (e2ee.md §4.6.5): a listed name the anchor
  /// doesn't hold, who last named the channel, a fork. `None` for a channel that isn't anchored
  /// here. [`Self::refresh_channel_anchor`] reads it afresh.
  fn channel_anchor_marks(&self, _conversation: ConversationId) -> Option<crate::model::ChannelAnchorMarks> {
    None
  }
  /// Verifies the channel's anchor again (the channel or its settings opened), at most every few
  /// minutes per channel.
  fn refresh_channel_anchor(&self, _conversation: ConversationId) {}
  /// What this device knows of a private channel's strict mode (e2ee.md §4.6.2). `None` while this
  /// app doesn't implement strict channels, for anything but a private channel, and before the
  /// core looked ([`Self::refresh_strict_channel`]): then nothing about strict channels is shown.
  fn strict_channel(&self, _conversation: ConversationId) -> Option<crate::strict_channel::StrictChannel> {
    None
  }
  /// Reads the channel's strict mode afresh from its group (the channel or its settings opened),
  /// at most every few seconds per channel.
  fn refresh_strict_channel(&self, _conversation: ConversationId) {}
  /// Asks the channel's devices whether they are ready for strict (step 2): a workspace owner or
  /// admin in the group (D3). Nothing changes yet.
  fn ask_strict_ready(&self, _conversation: ConversationId) {}
  /// Turns the channel strict with the roles [`crate::strict_channel::StrictChannel::roles`]
  /// shows, once every device is ready (step 4).
  fn turn_strict_on(&self, _conversation: ConversationId) {}
  /// Turns strict off: a signed change with no roles.
  fn turn_strict_off(&self, _conversation: ConversationId) {}
  /// Removes a device that blocks turning strict on (D6); the person's other devices stay.
  fn remove_strict_blocker(&self, _conversation: ConversationId, _user: UserId, _device: DeviceId) {}
  /// Continues the channel from where this device stopped (D4): "Remove {name} and continue" with
  /// `maybe_remove`, otherwise "Continue".
  fn continue_strict_channel(&self, _conversation: ConversationId, _maybe_remove: Option<UserId>) {}
  /// Takes a member's welcome back into the strict channel, after the user saw who is in it.
  fn accept_strict_rejoin(&self, _conversation: ConversationId) {}
  /// Signs exactly `roles`, as the workspace admin looked at them with the log at `at_cursor`
  /// ([`crate::model::ChannelRolesReview::log_cursor`]); nothing changes on the server. Refused if
  /// the log moved since.
  fn sign_reviewed_channel_roles(
    &self,
    _conversation: ConversationId,
    _roles: Vec<(UserId, crate::model::ChannelRole)>,
    _at_cursor: u64,
  ) {
  }
  /// The members of a space with their roles, as far as the user may see them.
  fn space_members(&self, _space: SpaceId) -> crate::model::SpaceRoster {
    crate::model::SpaceRoster::Loading
  }
  /// The space's pending e-mail invitations (empty for people who may not manage members).
  fn space_invites(&self, _space: SpaceId) -> Vec<crate::model::PendingInvite> {
    Vec::new()
  }
  /// Loads the members and pending invitations of a space afresh (the space settings opened).
  fn refresh_space_roster(&self, _space: SpaceId) {}
  fn set_space_role(&self, _space: SpaceId, _user: UserId, _role: crate::model::SpaceRole) {}
  /// Removes someone from the space and, on the server, from its channels.
  fn remove_space_member(&self, _space: SpaceId, _user: UserId) {}
  fn revoke_space_invite(&self, _space: SpaceId, _invite: crate::model::InviteId) {}
  /// Sends a pending invitation's e-mail again. A refusal (the mail server, a limit) is the failure.
  fn resend_space_invite(&self, _space: SpaceId, _invite: crate::model::InviteId) {}
  /// "Jump to date": asks for the history around `at` (Unix milliseconds) to be loaded. It arrives
  /// like any store update; [`Self::is_history_loaded`] tells when the request is answered.
  fn request_history_at(&self, _conversation: ConversationId, _at: i64) {}
  /// Whether the request for `at` was answered (also when it failed or found nothing). Backends
  /// that hold the whole history always say yes.
  fn is_history_loaded(&self, _conversation: ConversationId, _at: i64) -> bool {
    true
  }
  /// How far the history reaches beyond what this device holds. Backends that hold the whole
  /// history are always complete.
  fn older_history(&self, _conversation: ConversationId) -> crate::model::OlderHistory {
    crate::model::OlderHistory::Complete
  }
  /// The reader came near the oldest row: one more page from the server, unless one is on its way
  /// or there is no more. It arrives like any store update, before the rows held
  /// ([`Self::rows_prepended`]); [`Self::older_history`] tells how the request stands.
  fn load_older_history(&self, _conversation: ConversationId) {}
  /// The holes between the rows held that a jump to a date left (#1156), oldest first. Backends
  /// that hold the whole history have none.
  fn history_gaps(&self, _conversation: ConversationId) -> Vec<crate::model::HistoryGap> {
    Vec::new()
  }
  /// The reader came near a hole: one page of it from the server, from the reader's side, unless a
  /// request is on its way. It arrives like any store update, among the rows held; a page read from
  /// the newer side lands before the reader and counts in [`Self::rows_prepended`].
  fn fill_history_gap(
    &self,
    _conversation: ConversationId,
    _gap: crate::model::HistoryGap,
    _edge: crate::model::GapEdge,
  ) {
  }
  /// The conversation includes people from outside the organization (the "external" badge).
  fn has_external_people(&self, _conversation: ConversationId) -> bool {
    false
  }

  // Activity feed, last seen and call history.

  /// Mentions, reactions to the user's messages and replies in their threads, newest first, built
  /// from the decrypted local data.
  fn activity(&self) -> ActivityFeed {
    ActivityFeed::default()
  }
  /// The user looked at the feed: everything in it so far counts as read (synced to their devices).
  fn mark_activity_read(&self) {}
  /// The admins' requests waiting for the user's decision, as in [`Self::activity`]; backends that
  /// build the feed locally answer without building it (the notifications ask on every change).
  fn join_requests(&self) -> Vec<crate::activity::JoinRequest> {
    self.activity().join_requests
  }
  /// When the person was last active, if they are offline and let others see it. Backends that
  /// read the server ask for it on first look and answer `None` until it arrives.
  fn last_seen(&self, _user: UserId) -> Option<TimestampMs> {
    None
  }
  /// The user's own privacy choices.
  fn privacy(&self) -> PrivacySettings {
    PrivacySettings::default()
  }
  fn set_last_seen_visibility(&self, _visibility: LastSeenVisibility) {}
  /// The user's calls, newest first. Backends that read the server fetch them on first look.
  fn call_history(&self) -> Vec<CallHistoryItem> {
    Vec::new()
  }
  /// Asks for the newest calls again (the call list opened).
  fn refresh_call_history(&self) {}
  /// How far the list is. Until its first answer the UI shows placeholders, not the empty state; a
  /// backend that reads everything locally is always ready.
  fn list_load(&self, _list: &LoadingList) -> ListLoad {
    ListLoad::Ready
  }
  /// The user asks for a list that could not be read once more.
  fn retry_list(&self, _list: &LoadingList) {}

  /// This user's devices as the server last listed them; empty until the first answer.
  fn own_devices(&self) -> Vec<crate::admin::DeviceInfo> {
    Vec::new()
  }

  /// The device list was opened: fetch it again.
  fn refresh_own_devices(&self) {}

  /// Signs out one of the user's other devices (e2ee.md §3: the signed device list drops it).
  fn revoke_own_device(&self, _device: DeviceId) {}

  /// Renames one of the user's devices; the list shows the new name after the next answer.
  fn rename_own_device(&self, _device: DeviceId, _name: String) {}

  /// Sends a test push to one of the user's devices; the outcome shows in the device list.
  fn test_push_own_device(&self, _device: DeviceId) {}
}

/// Calls and huddles. Media runs in `teamcraft-media`; this is the roster and device view of it,
/// and what the user does in a call. Actions return at once; the result shows up in the reads
/// after a change notification. The defaults suit backends without calls.
pub trait CallBackend {
  /// Cameras, microphones and speakers the OS reports.
  fn media_devices(&self) -> MediaDevices;
  /// The other people in the call of a conversation, as seen by the media layer.
  fn call_participants(&self, conversation: ConversationId) -> Vec<Participant>;
  /// The drop-in huddle running in a channel, if any.
  fn huddle(&self, conversation: ConversationId) -> Option<HuddleInfo>;

  /// Whether this client can take part in calls at all. Without call support the UI offers no call
  /// buttons instead of a call screen that connects nowhere.
  fn has_calls(&self) -> bool {
    false
  }

  /// Why [`CallBackend::has_calls`] is `false`, for the dialog the call buttons open then.
  fn calls_unavailable_reason(&self) -> CallsUnavailableReason {
    CallsUnavailableReason::NotInThisApp
  }

  /// Calls are a simulation (the development demo): speaking, levels and codes are made up.
  fn has_simulated_calls(&self) -> bool {
    false
  }

  /// Which background effects the camera image can get here (#439). Without any, the UI offers
  /// none.
  fn effects_offer(&self) -> crate::calls::EffectsOffer {
    crate::calls::EffectsOffer::Full
  }

  /// Counts joins that failed since the app started (a refused microphone, an unreachable call
  /// server), so the UI can leave the call screen it opened for them.
  fn call_join_failures(&self) -> u64 {
    0
  }

  /// Whether a join waits for this device's way into the call's encryption group (#1990): a
  /// meeting guest just let in, or a member just added, whose welcome is still on its way. The
  /// call screen says "Getting the call ready" meanwhile instead of failing.
  fn is_call_awaiting_encryption(&self) -> bool {
    false
  }

  /// Whether call actions the user took are still being carried out. Until they are, the UI keeps
  /// its own idea of the camera and screen share instead of the media layer's.
  fn has_pending_call_actions(&self) -> bool {
    false
  }

  /// Others' video in the active call.
  fn call_video_tracks(&self) -> Vec<RemoteVideoTrack> {
    Vec::new()
  }

  /// Reads what the active call's video does (stats for nerds, #938) and hands it to `done`
  /// once the media layer answered; `None` outside a call or where the media layer can't tell.
  fn fetch_call_video_stats(&self, done: Box<dyn FnOnce(Option<VideoStatsJson>)>) {
    done(None);
  }

  /// The call this device is in.
  fn active_call(&self) -> Option<ActiveCall> {
    None
  }
  /// Why the last call ended other than by leaving (the other side of a 1:1 call left, #997).
  fn call_end_reason(&self) -> Option<CallEndReason> {
    None
  }
  /// Whether this app records calls (e2ee.md §8.3): the desktop app does, the browser not yet.
  fn can_record_calls(&self) -> bool {
    false
  }
  /// A finished recording on this device waiting for the user to post or delete it.
  fn call_recording_take(&self) -> Option<crate::calls::CallRecordingTake> {
    None
  }
  /// Starts recording the active call on this device, for at most `max_secs`; everybody in the
  /// call is told by a signed notice. Offer it only where the verified policy allows the user.
  /// `requires_consent` (the policy's `all_consent`, #2115) asks everybody first and records only
  /// who allowed it; the desktop shell reads the policy itself.
  fn start_call_recording(&self, _max_secs: u32, _requires_consent: bool) {}
  /// What the call screen shows, for a recording with video (#2250): its layout, and the label of
  /// a tile left out of the recording as the page drew it. Only the desktop shell records video.
  fn set_call_recording_view(
    &self,
    _layout: crate::calls::CallLayout,
    _maybe_label: Option<crate::calls::RecordingLabel>,
  ) {
  }
  fn stop_call_recording(&self) {}
  /// Starts the own recording that waits for consent without those who haven't answered (#2115).
  fn start_call_recording_now(&self) {}
  /// This device's answer to `recorder`'s recordings of the active call that ask for consent
  /// (#2115): its voice in them, or left out.
  fn answer_call_recording(&self, _recorder: UserId, _is_allowed: bool) {}
  /// Deletes the finished recording.
  fn discard_call_recording(&self) {}
  /// The speech model of live captions (#215), where this app captions calls (the desktop app);
  /// `None` where it doesn't (the browser): no captions button there.
  fn caption_model(&self) -> Option<crate::calls::CaptionModelState> {
    None
  }
  /// Turns live captions of the active call on this device on or off, or changes their
  /// language (e2ee.md §8.6); on downloads the speech model first where it is missing, which the
  /// UI asks the user before.
  fn set_call_captions(&self, _is_on: bool, _language: crate::calls::CaptionLanguage) {}
  /// Deletes the downloaded speech model.
  fn delete_caption_model(&self) {}
  /// Calls ringing for the user that they haven't answered or declined.
  fn incoming_calls(&self) -> Vec<IncomingCall> {
    Vec::new()
  }
  /// Joins (or starts) the conversation's call, leaving any other call first. The media starts as
  /// `media` says: a muted microphone sends nothing before an unmute, a chosen camera starts with
  /// the call.
  fn join_call(&self, _request: CallRequest, _media: JoinMedia) {}
  fn leave_call(&self) {}
  /// Declines the ringing call `call`: it stops ringing here at once, and the server ends the ring
  /// for the caller and the user's other devices (#2500). The call goes on for the others.
  fn decline_call(&self, _conversation: ConversationId, _call: teamcraft_proto::CallId) {}
  fn set_call_muted(&self, _is_muted: bool) {}
  fn set_call_deafened(&self, _is_deafened: bool) {}
  /// Takes the active call over from the account's other devices, which leave it (#505).
  fn move_call_here(&self) {}
  /// Shows a reaction to everybody else in the active call (#2324), end-to-end encrypted.
  fn send_call_reaction(&self, _reaction: teamcraft_proto::CallReaction) {}
  /// Raises or lowers this device's hand in the active call (#2324).
  fn set_call_hand_raised(&self, _is_raised: bool) {}
  /// Takes all of the user's devices out of the conversation's call ("Leave on all devices"),
  /// also one only the server still lists (#684).
  fn leave_call_everywhere(&self, _conversation: ConversationId) {}
  /// Which call status sounds play on this device, for this and later calls.
  fn set_call_status_sounds(&self, _sounds: CallStatusSounds) {}
  /// Which sounds play on this device when people answer, join or leave a call, or wait in a
  /// meeting's lobby, and how loud (#2493), for this and later calls.
  fn set_call_presence_sounds(&self, _sounds: crate::calls::CallPresenceSounds) {}
  /// Somebody new waits in the lobby of a meeting this user hosts: the running call plays the
  /// lobby sound, if the presence sounds let it (#2493).
  fn call_lobby_waiting(&self) {}
  /// The caller's ringback tone on this device (#2492), for this and later calls.
  fn set_call_ringback(&self, _tone: crate::calls::RingbackTone) {}
  /// Whether calls of this device may connect directly to the other device of a 1:1 call (#127,
  /// the setting "Connect directly in calls"), for this and later calls. Apps whose calls always go
  /// through the SFU (the browser) ignore it.
  fn set_call_direct_connections(&self, _is_allowed: bool) {}
  /// The highest quality the own camera is sent at, for this and later calls (#967); a running
  /// camera restarts with it.
  fn set_camera_quality(&self, _quality: crate::calls::VideoQuality) {}
  /// How sharp another device's track comes in the active call (#967): Auto by its tile, else at
  /// most the lines picked.
  fn set_video_quality(
    &self,
    _stream_id: teamcraft_proto::MediaStreamId,
    _quality: crate::calls::VideoQuality,
  ) {
  }
  /// A [`crate::calls::MediaDevice::id`]; `None` follows the system default.
  fn select_microphone(&self, _maybe_device: Option<String>) {}
  fn select_speakers(&self, _maybe_device: Option<String>) {}
  /// Lists the devices again; [`CallBackend::media_devices`] changes after a notification.
  fn refresh_media_devices(&self) {}
  /// Measures the link to the SFU before the call (#1959): the pre-join screen opened, or the
  /// lobby of `maybe_meeting`. Backends without a call module measure nothing.
  fn measure_link(&self, maybe_meeting: Option<teamcraft_proto::MeetingId>) {
    let _ = maybe_meeting;
  }
  /// Plays a short test sound on the speakers; a failure reaches the user.
  fn test_speakers(&self, _maybe_device: Option<String>) {}
  fn set_call_camera(&self, _is_on: bool) {}
  fn select_camera(&self, _maybe_device: Option<String>) {}
  /// The camera that stood in for the chosen one at the last camera start, if one did (#819).
  fn camera_fallback(&self) -> Option<CameraFallback> {
    None
  }
  fn set_background_effect(&self, _effect: BackgroundEffect) {}
  /// Opens the system's video effects panel (macOS); nothing elsewhere.
  fn open_system_video_effects(&self) {}
  /// `has_sound`: share the computer's sound too (without the call's own).
  fn start_screen_share(
    &self,
    _has_sound: bool,
    _mode: ScreenContentMode,
    _resolution: ScreenShareResolution,
  ) {
  }
  fn set_push_to_talk(&self, _is_enabled: bool, _maybe_shortcut: Option<String>) {}
  /// The push-to-talk key inside the window went down (`true`) or up.
  fn set_talking(&self, _is_talking: bool) {}
  fn stop_screen_share(&self) {}
  /// Starts, changes or ends the pre-join check (#442): the camera for the self view, the
  /// microphone for [`CallBackend::call_preview_level`]. Nothing of it leaves the device.
  fn set_call_preview(&self, _preview: CallPreview) {}
  /// How far the pre-join check got with the camera.
  fn call_preview_camera(&self) -> PreviewCamera {
    PreviewCamera::Off
  }
  /// The microphone's level in the pre-join check, or in the running call while
  /// [`CallBackend::watch_call_level`] is on, from 0.0 (silence) to 1.0 (full scale); the meter
  /// reads it a few times a second.
  fn call_preview_level(&self) -> f32 {
    0.0
  }
  /// The call's device menu shows its meter (#986): the running call's microphone level comes
  /// through [`CallBackend::call_preview_level`] until it is turned off again.
  fn watch_call_level(&self, _is_watching: bool) {}
}

/// Administration without content access: every read returns metadata only.
pub trait AdminBackend {
  fn my_role(&self) -> Role;
  fn admin_channels(&self) -> Vec<AdminChannel>;
  fn admin_users(&self) -> Vec<AdminUser>;
  /// The signed workspace policy in force and its version (0: none was signed yet).
  fn workspace_policy(&self) -> (u64, WorkspacePolicy);
  /// Signs and stores a new policy version. Only owners with signing keys can. While the workspace
  /// has no signed roster the signer goes on the first one, alone.
  fn set_workspace_policy(&self, policy: WorkspacePolicy);
  /// Sets the channel's own retention setting; an empty one follows the space and the instance
  /// default again.
  fn set_channel_retention(&self, channel: ConversationId, own: RetentionOverride);
  fn remove_device(&self, user: UserId, device: DeviceId);
  /// Suspends (`false`) or reactivates (`true`) an account; memberships and devices stay.
  fn set_user_active(&self, user: UserId, is_active: bool);
  /// Removes a deactivated user from all chats: this admin's client signs the removal from every
  /// channel (members commit it, keys rotate), then devices, direct messages and spaces go. Not
  /// undone by a reactivation. Does nothing without [`AdminBackend::can_remove_from_chats`].
  fn remove_user_from_chats(&self, user: UserId);
  /// Whether this client can sign the removals of "Remove from all chats" (it holds the device
  /// keys of an admin); without, the console explains instead of offering a server-only removal.
  fn can_remove_from_chats(&self) -> bool {
    false
  }
  /// Deletes an account (admin.md §3.2.1): this admin's client signs the removal from every
  /// channel first, then the server deletes devices, key material, memberships and direct
  /// messages; a "Deleted user" tombstone stays on old messages. Needs
  /// [`AdminBackend::can_remove_from_chats`]. `decisions`: what the admin chose for each channel of
  /// [`AdminBackend::last_admin_channels`] (issue #2784).
  fn delete_user(&self, _user: UserId, _decisions: Vec<teamcraft_proto::LastAdminDecision>) {}
  /// The channels where `user` is the only channel admin while others are in them, with who could
  /// take over (`GET /admin/users/{id}/last-admin-channels`, issue #2784). `None` while loading.
  /// A failed read is its refusal's detail.
  fn last_admin_channels(
    &self,
    _user: UserId,
  ) -> Option<Result<Vec<teamcraft_proto::LastAdminChannel>, String>> {
    Some(Ok(Vec::new()))
  }
  /// Reads [`AdminBackend::last_admin_channels`] again on the next look.
  fn forget_last_admin_channels(&self, _user: UserId) {}
  /// Removes a user left over in the encryption group of a conversation (issue #734), signed and
  /// committed by this admin's client. Needs [`AdminBackend::can_remove_from_chats`].
  fn remove_group_leftover(&self, _conversation: ConversationId, _user: UserId) {}
  /// Organization recovery as this device's core verified it (e2ee.md §6.3.1): the setup and the
  /// open requests. `None` until it was read, and for anybody but an admin of the signed roster.
  fn admin_org_recovery(&self) -> Option<OrgRecoveryOverview> {
    None
  }
  /// Sets recovery up, approves or denies a request, or reads both again.
  fn admin_org_recovery_step(&self, _step: OrgRecoveryStep) {}
  /// The encryption resets an admin still has something to do for (e2ee.md §6.7).
  fn admin_identity_resets(&self) -> IdentityResetOverview {
    IdentityResetOverview::default()
  }
  /// Resets a person's encryption, carries a reset on, calls it off or confirms the new key.
  fn admin_identity_reset_step(&self, _step: IdentityResetStep) {}
  /// Adds the admin to a private channel according to the `admin_self_join` policy.
  fn admin_join_channel(&self, channel: ConversationId) -> SelfJoinOutcome;
  fn audit_log(&self) -> Vec<AuditEntry>;

  /// Called when the console opens: backends that read the server fetch fresh data now.
  fn admin_refresh(&self) {}
  /// The console's timer: reads only what the open section shows, not everything (issue #1217:
  /// the whole console on a timer used up the address's rate limit). Backends without the
  /// distinction read everything.
  fn admin_refresh_section(&self, _section: crate::admin::AdminSection) {
    self.admin_refresh();
  }
  /// Loads the devices of a user, once the console shows them; they arrive with the next change
  /// notification and stay current with the console's refreshes.
  fn admin_load_devices(&self, _user: UserId) {}
  /// What the Channels and Retention pages list. The lists load page by page and the server
  /// searches (issue #1241); a backend that has everything locally applies the query itself.
  fn admin_channel_query(&self) -> crate::admin::AdminChannelQuery {
    crate::admin::AdminChannelQuery::default()
  }
  /// Lists the channels that match `query` from the first page on. The same query is a no-op.
  fn admin_set_channel_query(&self, _query: crate::admin::AdminChannelQuery) {}
  /// Whether the instance has more channels than [`AdminBackend::admin_channels`] holds.
  fn admin_channels_have_more(&self) -> bool {
    false
  }
  /// Reads the next page of channels; they arrive with the next change notification.
  fn admin_load_more_channels(&self) {}
  /// A next page of channels or users is being read.
  fn admin_is_loading_more(&self) -> bool {
    false
  }
  /// What the Users page lists (see [`AdminBackend::admin_channel_query`]).
  fn admin_user_query(&self) -> crate::admin::AdminUserQuery {
    crate::admin::AdminUserQuery::default()
  }
  fn admin_set_user_query(&self, _query: crate::admin::AdminUserQuery) {}
  /// Whether the instance has more accounts than [`AdminBackend::admin_users`] holds.
  /// Asks the server for people and channels whose name holds `text` (the console's search);
  /// they arrive with the next change notification. An empty text forgets the last answer.
  fn admin_find(&self, _text: String) {}
  /// What [`Self::admin_find`] found so far.
  fn admin_found(&self) -> crate::admin::AdminFound {
    crate::admin::AdminFound::default()
  }
  fn admin_users_have_more(&self) -> bool {
    false
  }
  fn admin_load_more_users(&self) {}
  /// Accounts the console knows by name and role, beyond the page of the Users list: the owners
  /// and admins, and the first page. For names in the audit log and on the security pages, the
  /// roster proposals and the import account's choices; never a list to page through.
  fn admin_known_users(&self) -> Vec<AdminUser> {
    self.admin_users()
  }

  /// Reads the channels and accounts that notices refer to (unconfirmed removals, people left in
  /// a group) by ID, those the loaded pages don't hold, so their names resolve whatever page
  /// they are on (issue #1433). They arrive with the next change notification, through
  /// [`AdminBackend::admin_referenced_channels`] and [`AdminBackend::admin_known_users`].
  fn admin_resolve_references(&self, _channels: Vec<ConversationId>, _users: Vec<UserId>) {}
  /// The channels read by [`AdminBackend::admin_resolve_references`] that
  /// [`AdminBackend::admin_channels`] doesn't hold.
  fn admin_referenced_channels(&self) -> Vec<AdminChannel> {
    Vec::new()
  }

  /// Spaces by name, for the permission scheme scopes.
  fn admin_spaces(&self) -> Vec<AdminSpace> {
    Vec::new()
  }
  /// Whether the space and channel lists arrived (`admin_refresh` retries a failed load).
  fn admin_load(&self) -> AdminLoad {
    AdminLoad::Loaded
  }
  /// Renames, archives or restores a space, or changes how people join it. The server decides who
  /// may; the admin needs no membership and sees no content.
  fn change_admin_space(&self, _space: SpaceId, _changes: AdminSpaceChanges) {}
  /// What each role may do at the scope (`None`: the whole instance) and the changes made there.
  fn permission_scheme(&self, _maybe_space: Option<SpaceId>) -> PermissionSchemeResponse {
    PermissionSchemeResponse { roles: Vec::new() }
  }
  fn change_permissions(&self, _maybe_space: Option<SpaceId>, _changes: Vec<SchemeChange>) {}
  /// The permissions a channel takes away from its members and guests.
  fn channel_moderation(&self, _channel: ConversationId) -> ChannelModeration {
    ChannelModeration::default()
  }
  fn set_channel_moderation(&self, _channel: ConversationId, _moderation: ChannelModeration) {}
  /// People who can become the owner of the channel (its members).
  fn channel_member_candidates(&self, _channel: ConversationId) -> Vec<UserId> {
    Vec::new()
  }
  fn assign_channel_owner(&self, _channel: ConversationId, _user: UserId) {}
  /// The announcement banner in force, if any.
  fn announcement(&self) -> Option<AnnouncementResponse> {
    None
  }
  fn set_announcement(&self, _announcement: SetAnnouncementRequest) {}
  fn clear_announcement(&self) {}
  /// Media server, push providers and storage; `None` while unknown.
  fn instance_status(&self) -> Option<AdminInstanceResponse> {
    None
  }
  /// How the server's health checks stand, as of the last read; `None` while unknown. Admins only.
  fn health_status(&self) -> Option<AdminHealthResponse> {
    None
  }
  /// How the sync with the identity provider stands, as of the last read; `None` while unknown.
  fn oidc_sync_status(&self) -> Option<AdminOidcSyncResponse> {
    None
  }
  /// What the last preview of the sync found.
  fn oidc_sync_preview(&self) -> Option<AdminOidcSyncPreviewResponse> {
    None
  }
  /// Asks what the sync would change now, without changing anything.
  fn run_oidc_sync_preview(&self) {}
  /// Confirms the deactivations the safety brake holds back; `revision` names the list looked at.
  fn confirm_oidc_sync_brake(&self, _revision: i64) {}
  /// The identity provider's event hook (docs/provisioning.md §4), as of the last read.
  fn provider_event_hook(&self) -> Option<teamcraft_proto::ProviderEventHookResponse> {
    None
  }
  /// Makes a new secret for the provider's events; the old one stops working.
  fn create_provider_event_secret(&self) {}
  /// Turns the provider's events off.
  fn delete_provider_event_hook(&self) {}
  /// The secret just made, shown once until dismissed.
  fn revealed_provider_event_secret(&self) -> Option<teamcraft_proto::WebhookSecretText> {
    None
  }
  fn dismiss_provider_event_secret(&self) {}
  /// The SCIM clients (docs/provisioning.md §7); loaded on the first ask, `None` until then.
  fn scim_clients(&self) -> Option<teamcraft_proto::ScimClientsResponse> {
    None
  }
  /// Adds a SCIM client; its token shows as [`Self::revealed_scim_token`].
  fn create_scim_client(&self, _request: teamcraft_proto::CreateScimClientRequest) {}
  /// Makes a new token for a SCIM client; the old one stops working at once.
  fn rotate_scim_client_token(&self, _id: teamcraft_proto::ScimClientId) {}
  /// Revokes a SCIM client: its token stops, its groups go, the accounts it made stay.
  fn delete_scim_client(&self, _id: teamcraft_proto::ScimClientId) {}
  /// The token of the SCIM client just added or rotated: shown once, until dismissed.
  fn revealed_scim_token(
    &self,
  ) -> Option<(teamcraft_proto::ScimClientId, teamcraft_proto::WebhookSecretText)> {
    None
  }
  fn dismiss_scim_token(&self) {}
  /// A space's team calendars with their counts, without contents (docs/calendar.md §9.1); `None`
  /// while loading.
  fn admin_team_calendars(&self, _space: SpaceId) -> Option<teamcraft_proto::TeamCalendarsResponse> {
    None
  }
  /// Archives or restores a team calendar; `expected_version` is the listed one.
  fn admin_set_team_calendar_archived(
    &self,
    _calendar: teamcraft_proto::CalendarId,
    _expected_version: u64,
    _is_archived: bool,
  ) {
  }
  fn admin_delete_team_calendar(&self, _calendar: teamcraft_proto::CalendarId) {}
  /// A person's CalDAV app passwords and subscribe links, without secrets.
  fn admin_user_calendar_access(&self, _user: UserId) -> Option<teamcraft_proto::ListCalendarAccessResponse> {
    None
  }
  fn admin_revoke_user_calendar_access(&self, _user: UserId, _access: teamcraft_proto::CalendarAccessId) {}
  /// Meetings whose organizer left and that are still ahead (docs/calendar.md §9.3).
  fn admin_left_behind_meetings(&self) -> Option<teamcraft_proto::LeaverMeetingsResponse> {
    None
  }
  fn admin_cancel_left_behind_meeting(&self, _meeting: teamcraft_proto::MeetingId) {}
  /// How many health checks are alerting (the badges of the admin console); 0 for non-admins.
  fn health_alert_count(&self) -> usize {
    0
  }
  fn audit_filter(&self) -> AuditFilter {
    AuditFilter::default()
  }
  /// Narrows the audit log; backends that read the server reload it.
  fn set_audit_filter(&self, _filter: AuditFilter) {}
  /// The guest overview under the query set last (issue #212).
  fn admin_guests(&self) -> teamcraft_proto::ListAdminGuestsResponse {
    teamcraft_proto::ListAdminGuestsResponse::default()
  }
  fn set_admin_guest_query(&self, _query: teamcraft_proto::ListAdminGuestsQuery) {}
  /// The guests and open guest invitations `sponsor` is responsible for, by space, or for `None`
  /// those nobody is any more (admin.md §3.2.2). `None` while they load; a failed read is its
  /// refusal.
  fn guest_sponsorships(
    &self,
    _maybe_sponsor: Option<UserId>,
  ) -> Option<Result<teamcraft_proto::ListGuestSponsorshipsResponse, String>> {
    Some(Ok(teamcraft_proto::ListGuestSponsorshipsResponse::default()))
  }
  /// Who can be the sponsor of guests in a space; `None` while it loads.
  fn sponsor_candidates(
    &self,
    _space: SpaceId,
  ) -> Option<Result<teamcraft_proto::ListSponsorCandidatesResponse, String>> {
    Some(Ok(teamcraft_proto::ListSponsorCandidatesResponse::default()))
  }
  /// Reads these sponsorships and the candidates again on the next look.
  fn forget_guest_sponsorships(&self, _maybe_sponsor: Option<UserId>) {}
  /// Gives guests a new sponsor, then deactivates `maybe_deactivate`; nothing more happens after
  /// the first refusal.
  fn hand_over_guests(
    &self,
    _handovers: Vec<(SpaceId, teamcraft_proto::HandOverGuestsRequest)>,
    _maybe_deactivate: Option<UserId>,
  ) {
  }
  /// Extends these guest memberships, one after the other; the list follows with the refresh.
  fn admin_extend_guests(&self, _guests: Vec<(SpaceId, UserId, i64)>) {}
  /// Removes these guest memberships from their spaces and channels, one after the other.
  fn admin_remove_guests(&self, _guests: Vec<(SpaceId, UserId)>) {}
  /// Archives or restores a channel the admin may not be in; a server record (e2ee.md §4.10), so
  /// no group state is involved.
  fn admin_set_channel_archived(&self, _channel: ConversationId, _is_archived: bool) {}
  /// Keeps a channel open for the policy's snooze period: the inactivity policy leaves it alone
  /// (issue #212). A server record, like archiving.
  fn admin_snooze_channel(&self, _channel: ConversationId) {}
  /// Why the signed policy cannot be changed here (not an owner, no encryption keys on this device).
  fn policy_edit_blocker(&self) -> Option<crate::admin::PolicyBlocker> {
    None
  }
  /// The owners of the verified roster and when each last signed, for the owner warnings.
  fn admin_owner_roster(&self) -> Option<crate::admin::OwnerRosterStatus> {
    None
  }
  /// The identity provider's role holders as the server reports them: (owners, admins).
  fn admin_role_holders(&self) -> (Vec<UserId>, Vec<UserId>) {
    (Vec::new(), Vec::new())
  }
  /// Signs `members` as the next roster on this device (owners only), unless the verified roster
  /// is no longer version `base_version`.
  fn admin_publish_roster(&self, _base_version: u64, _members: Vec<crate::admin::RosterEntry>) {}
  /// Forgets the identity provider account noted for a member whose app signs in with another one
  /// (owners only, issue #1880), signed on this device.
  fn admin_forget_provider_account(&self, _user: UserId) {}
  /// The identity keys this device pinned, to show what an owner is about to vouch for.
  fn admin_identity_keys(&self) -> crate::remote::SecuritySnapshot {
    crate::remote::SecuritySnapshot::default()
  }

  // ---- Runtime settings (admin.md §6): brands, mail, calendar, instance settings ----

  /// Every brand and the host names the server is deployed for; `None` while unknown.
  fn admin_brands(&self) -> Option<AdminBrandsResponse> {
    None
  }
  fn create_brand(&self, _request: CreateBrandRequest) {}
  fn update_brand(&self, _id: String, _request: UpdateBrandRequest) {}
  fn delete_brand(&self, _id: String) {}
  /// Copies a brand of the configuration file into the database, where it can be edited.
  fn take_over_brand(&self, _id: String) {}
  /// A `data:` URL of the brand image once it is loaded (the request starts on the first call).
  fn brand_asset_preview(&self, _id: &str, _slot: &BrandAssetSlot) -> Option<String> {
    None
  }
  fn upload_brand_asset(&self, _id: String, _slot: BrandAssetSlot, _bytes: Vec<u8>, _content_type: String) {}
  fn delete_brand_asset(&self, _id: String, _slot: BrandAssetSlot) {}
  /// Sets a brand's own mail server; an empty host removes it.
  fn save_brand_mail_server(&self, _id: String, _request: UpdateBrandMailServerRequest) {}
  /// Back to the instance's mail server.
  fn remove_brand_mail_server(&self, _id: String) {}
  fn send_brand_test_mail(&self, _id: String, _request: SendTestMailRequest) {}
  fn mail_settings(&self) -> Option<AdminMailSettingsResponse> {
    None
  }
  fn save_mail_settings(&self, _request: UpdateMailSettingsRequest) {}
  /// Back to the values of the configuration file.
  fn reset_mail_settings(&self) {}
  fn send_test_mail(&self, _request: SendTestMailRequest) {}
  /// The outgoing webhooks; loaded once the console shows their page, `None` until then.
  fn admin_webhooks(&self) -> Option<teamcraft_proto::AdminWebhooksResponse> {
    None
  }
  fn create_webhook(&self, _request: teamcraft_proto::CreateWebhookRequest) {}
  fn update_webhook(&self, _id: teamcraft_proto::WebhookId, _request: teamcraft_proto::UpdateWebhookRequest) {
  }
  fn delete_webhook(&self, _id: teamcraft_proto::WebhookId) {}
  fn rotate_webhook_secret(&self, _id: teamcraft_proto::WebhookId) {}
  /// Sends the test event; the answer shows as [`Self::last_settings_test`].
  fn test_webhook(&self, _id: teamcraft_proto::WebhookId) {}
  /// The latest delivery attempts of a webhook; loaded on the first ask.
  fn webhook_deliveries(
    &self,
    _id: teamcraft_proto::WebhookId,
  ) -> Option<teamcraft_proto::WebhookDeliveriesResponse> {
    None
  }
  /// The secret of the webhook just created or rotated: shown once, until dismissed.
  fn revealed_webhook_secret(
    &self,
  ) -> Option<(teamcraft_proto::WebhookId, teamcraft_proto::WebhookSecretText)> {
    None
  }
  fn dismiss_webhook_secret(&self) {}
  /// The answer of the last mail or calendar test of this console session.
  fn last_settings_test(&self) -> Option<(SettingsTestKind, SettingsTestResponse)> {
    None
  }
  /// Whether the notetaker's OpenRouter key is stored (admin.md §3.7); `None` until loaded.
  fn notetaker_settings(&self) -> Option<teamcraft_proto::AdminNotetakerResponse> {
    None
  }
  /// Stores, replaces or removes the notetaker's key at the server (write-only).
  fn set_notetaker_key(&self, _key: teamcraft_proto::SecretUpdate) {}
  fn runtime_settings(&self) -> Option<RuntimeSettingsResponse> {
    None
  }
  fn save_runtime_settings(&self, _section: RuntimeSettingsSection) {}
  /// Identity provider groups mapped to spaces and channels (docs/provisioning.md §5); loaded when
  /// asked for the first time, `None` until then.
  fn group_mappings(&self) -> Option<teamcraft_proto::GroupMappingsResponse> {
    None
  }
  /// Replaces the group mapping.
  fn save_group_mappings(&self, _rules: Vec<teamcraft_proto::GroupMappingRule>) {}
  fn reset_runtime_settings(&self, _key: RuntimeSettingsKey) {}

  /// The last administrative action that the server or the core refused, in words for the user.
  fn admin_error(&self) -> Option<String> {
    None
  }

  /// How many administrative changes have had their answer, refused or not. The console's save bar
  /// compares it before and after a save to tell "saving" from "saved" (issue #958). Backends that
  /// apply changes at once keep it at zero: their stored values change in the same step.
  fn admin_writes_done(&self) -> u64 {
    0
  }
}

/// The user's own devices and identity-key warnings.
pub trait SecurityBackend {
  fn my_devices(&self) -> Vec<crate::admin::DeviceInfo>;
  fn remove_my_device(&self, device: DeviceId);
  /// A changed identity key of someone in this conversation that the user has not acknowledged.
  fn key_change(&self, conversation: ConversationId) -> Option<crate::security::KeyChange>;
  /// The user accepts the change as it was shown to them.
  fn acknowledge_key_change(&self, shown: &crate::security::KeyChange);
  /// Fingerprint of the user's own identity key.
  fn my_identity_fingerprint(&self) -> String;
  /// Safety number and trust state of a contact.
  fn contact_verification(&self, user: UserId) -> crate::security::ContactVerification;
  fn set_contact_verified(&self, user: UserId, is_verified: bool);
  /// The device list was opened: ask the server again.
  fn refresh_my_devices(&self) {}
  fn rename_my_device(&self, _device: DeviceId, _name: String) {}
  fn test_push_my_device(&self, _device: DeviceId) {}
  /// The key backup as this device knows it; `None` without encryption keys (or before the core
  /// reported it).
  fn key_backup(&self) -> Option<crate::security::KeyBackupState> {
    None
  }
}

/// Full-text search over everything the user can read. `teamcraft-core` will answer from encrypted
/// index segments on the device; the UI only sees this interface.
pub trait SearchBackend {
  /// Messages matching the query, newest first. An empty query returns nothing.
  fn search(&self, query: &ParsedQuery) -> SearchResults;
  /// Messages that mention the user, newest first.
  fn recent_mentions(&self) -> Vec<SearchHit>;
  fn saved_searches(&self) -> Vec<SavedSearch>;
  fn save_search(&self, name: &str, query: &str);
  fn delete_saved_search(&self, id: u64);
}

/// Everything the UI needs from the client core.
pub trait Backend: ChatBackend + CallBackend + AdminBackend + SecurityBackend + SearchBackend {}

impl<T: ChatBackend + CallBackend + AdminBackend + SecurityBackend + SearchBackend> Backend for T {}

/// The people whose display name or username contains `query` (any case), sorted by name.
pub fn filter_people(mut people: Vec<User>, query: &str) -> Vec<User> {
  let needle = query.trim().to_lowercase();
  people.retain(|user| {
    // Nobody picks a deactivated account (issue #654).
    !user.is_deactivated
      && (needle.is_empty()
        || user.display_name.to_lowercase().contains(&needle)
        || user.username.to_lowercase().contains(&needle))
  });
  people.sort_by_key(|user| (user.display_name.to_lowercase(), user.id));
  people
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::model::{DeviceSetup, PresenceStatus, id_from_raw};

  #[test]
  fn deactivated_accounts_are_never_offered() {
    let people = vec![
      person(1, "Alice", "alice", false),
      person(2, "Alice (old)", "alice-old", true),
    ];
    let found = filter_people(people.clone(), "alice");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].username, "alice");
    assert_eq!(filter_people(people, "").len(), 1);
  }

  fn person(id: u64, display_name: &str, username: &str, is_deactivated: bool) -> User {
    User {
      id: id_from_raw(id),
      username: username.into(),
      display_name: display_name.into(),
      presence: PresenceStatus::Offline,
      maybe_custom_status: None,
      avatar_hue: 0,
      is_guest: false,
      is_bot: false,
      maybe_organization: None,
      is_deactivated,
      is_deleted: false,
      device_setup: DeviceSetup::Unknown,
      maybe_email: None,
    }
  }
}
