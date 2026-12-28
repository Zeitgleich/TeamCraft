//! Composes the chat backend with the server's live state, the admin API and the calls.
//!
//! The chat (spaces, conversations, messages, search, own devices, keys) comes from `C`: the client
//! core over the desktop bridge or in the page, or the REST reader without a core. Live state
//! (unread counts, threads, presence, receipts, announcements) comes from the server, the
//! administration console from the admin API (admins and owners only), calls from the desktop shell
//! or, in the browser, from the page (`web_calls`).
//! Whatever is missing answers empty: there is no demo data here (it only exists in development
//! builds with the `demo` feature).

// The guest build (#2571) leaves the console's side of `AdminBackend` out; its wire types stay
// imported for the app's.
#![cfg_attr(not(feature = "member"), allow(unused_imports))]

use std::rc::Rc;
use teamcraft_client_api::calls::{
  CallEndReason, CallMoveOffer, CallStatusSounds, CallsUnavailableReason, OrgBackgroundRule, OrgBackgrounds,
  RemoteVideoTrack, RingbackTone, ScreenContentMode, ScreenShareResolution, VideoQuality,
};
use teamcraft_proto::OrgBackgroundId;
use teamcraft_proto::identity_reset_overview::{IdentityResetOverview, IdentityResetStep};
use teamcraft_proto::org_recovery_overview::{OrgRecoveryOverview, OrgRecoveryStep};

use teamcraft_proto::{
  AdminBrandsResponse, AdminHealthResponse, AdminInstanceResponse, AdminMailSettingsResponse,
  AdminOidcSyncPreviewResponse, AdminOidcSyncResponse, AnnouncementResponse, AttachmentId, BrandAssetSlot,
  ChannelModeration, CreateBrandRequest, PermissionSchemeResponse, Role, RuntimeSettingsKey,
  RuntimeSettingsResponse, RuntimeSettingsSection, SchemeChange, SendTestMailRequest, SetAnnouncementRequest,
  SettingsTestResponse, UpdateBrandRequest, UpdateMailSettingsRequest, WorkspacePolicy,
};

use teamcraft_client_api::actions::{
  BrowsableChannel, CategoryInfo, ChannelChanges, FileInfo, LinkedMessage, MediaAnchor, MediaPage,
  MessageExtras, NewChannel, NewSpace, OutgoingMessage, PermalinkTarget, SavedItem, ShareLink,
  ShareLinkOptions, SpaceChanges, SpaceInvite,
};
use teamcraft_proto::{BackgroundId, CategoryId, HistoryPolicy, PresencePolicy, ScheduledMessageId};

use crate::admin::{
  AdminChannel, AdminLoad, AdminSection, AdminSpace, AdminSpaceChanges, AdminUser, AuditEntry, AuditFilter,
  DeviceInfo, PolicyBlocker, RetentionOverride, SelfJoinOutcome, SettingsTestKind,
};
#[cfg(feature = "member")]
use crate::admin_live::AdminLive;
use crate::auth::Authenticator;
use crate::backend::{AdminBackend, CallBackend, ChatBackend, SearchBackend, SecurityBackend};
use crate::calls::{
  ActiveCall, BackgroundEffect, BackgroundImageInfo, CallPreview, CallRequest, CameraFallback, EffectsOffer,
  HuddleInfo, IncomingCall, JoinMedia, MediaDevices, Participant, PreviewCamera,
};
use crate::clock::now_ms;
use crate::i18n::translate_current;
use crate::live::{LiveScope, LiveServer, thread_summary, with_local_expiry};
use crate::model::{
  Conversation, ConversationId, ConversationKind, CustomStatus, DeviceId, Message, MessageId, PresenceStatus,
  Space, SpaceId, ThreadId, ThreadSummary, TimestampMs, UnseenReactions, User, UserId, as_log_line,
};
use crate::remote_calls::RemoteCalls;
use crate::search::{ParsedQuery, SavedSearch, SearchHit, SearchResults};
use crate::security::KeyChange;
use crate::settings::{load_string, store_string};
use teamcraft_client_api::conversation_changes::ConversationChanges;
use teamcraft_client_api::custom_status::shown_status;
use teamcraft_client_api::receipts::{ReadIndicator, is_delivered, is_read_by_all};
use teamcraft_client_api::remote::CallAction;
use teamcraft_client_api::scheduled::ScheduledOverview;
use teamcraft_client_api::send_state::{SendFacts, SendState};
use teamcraft_client_api::video_stats::VideoStatsJson;

pub struct Hybrid<C> {
  chat: Rc<C>,
  role: Role,
  maybe_live: Option<LiveServer>,
  /// The administration console on the admin API; only for admins and owners.
  maybe_admin: Option<AdminSlot>,
  /// Calls (media in the desktop shell or in the page); without them the app offers no calls.
  maybe_calls: Option<RemoteCalls>,
  /// Why there are no calls, when there are none.
  calls_unavailable: CallsUnavailableReason,
}

/// What holds the administration console's data: the console's live data in the app, nothing in
/// the guest build (#2571), which has no console and isn't a member's, let alone an admin's.
#[cfg(feature = "member")]
type AdminSlot = AdminLive;
#[cfg(not(feature = "member"))]
type AdminSlot = NoAdmin;

/// The guest build's [`AdminSlot`]: there is none, so none of the console's code is in the build.
#[cfg(not(feature = "member"))]
#[derive(Clone)]
enum NoAdmin {}

#[cfg(not(feature = "member"))]
impl NoAdmin {
  fn set_change_notifier(&self, _notify: Rc<dyn Fn()>) {
    match *self {}
  }

  fn queue_health_count(&self) {
    match *self {}
  }

  fn health_changed(&self) {
    match *self {}
  }
}

impl<C: ChatBackend + 'static> Hybrid<C> {
  /// Over `chat` alone: no live server, admin console or calls.
  #[cfg(test)]
  pub(crate) fn over_chat(chat: Rc<C>) -> Self {
    Self {
      chat,
      role: Role::Member,
      maybe_live: None,
      maybe_admin: None,
      maybe_calls: None,
      calls_unavailable: CallsUnavailableReason::NotInThisApp,
    }
  }

  /// Calls, with the media in the desktop shell or in the page.
  #[must_use]
  pub fn with_calls(mut self, calls: RemoteCalls) -> Self {
    self.maybe_calls = Some(calls);
    self
  }

  /// No calls, for this reason.
  #[must_use]
  pub fn without_calls(mut self, reason: CallsUnavailableReason) -> Self {
    self.maybe_calls = None;
    self.calls_unavailable = reason;
    self
  }

  /// Chat plus the server's live state (unread counts, threads, presence, receipts).
  pub fn with_live(chat: C, role: Role, auth: Rc<dyn Authenticator>) -> Self {
    let chat = Rc::new(chat);
    let scope_chat = chat.clone();
    let scope = Rc::new(move || LiveScope {
      users: scope_chat.users().into_iter().map(|user| user.id).collect(),
    });
    #[cfg(feature = "member")]
    let maybe_admin = (role >= Role::Admin).then(|| AdminLive::new(auth.clone()));
    #[cfg(not(feature = "member"))]
    let maybe_admin = None;
    Self {
      chat,
      role,
      maybe_live: Some(LiveServer::new(auth, scope)),
      maybe_admin,
      maybe_calls: None,
      calls_unavailable: CallsUnavailableReason::NotInThisApp,
    }
  }
}

/// A deleted account (issue #630) is shown as "Deleted user" in the UI's language wherever its
/// name appears (profile, members, messages); it has no username to show either.
fn named_if_deleted(mut user: User) -> User {
  if user.is_deleted {
    user.display_name = translate_current("user-deleted-name");
    user.username.clear();
  }
  user
}

impl<C: ChatBackend> Hybrid<C> {
  /// The server knows who is online and what status they set; the chat only knows the roster. A
  /// status shows only while the workspace allows statuses and until it ended.
  /// The ticks of the user's messages from the server's live receipts, which this UI follows as
  /// they arrive (#568, #598), decided by the one function every app uses (#2536). Messages in
  /// the outbox or refused keep the core's state.
  fn with_live_receipts(
    &self,
    live: &LiveServer,
    conversation: ConversationId,
    extras: &mut [MessageExtras],
  ) {
    let is_on_server = |extras: &MessageExtras| {
      extras
        .maybe_send_state
        .is_some_and(|state| !matches!(state, SendState::Queued | SendState::Failed))
    };
    if !extras.iter().any(is_on_server) {
      return;
    }
    let me = self.chat.me().id;
    // Double ticks for reads in DMs only; group DMs say who read it in "Seen by" (#635).
    let maybe_ticks_members = self
      .chat
      .conversation(conversation)
      .filter(|conv| ReadIndicator::of(conv.kind) == ReadIndicator::Ticks)
      .map(|conv| conv.member_ids);
    let maybe_delivered = live.delivered_to_others(conversation);
    for extras in extras.iter_mut().filter(|extras| is_on_server(extras)) {
      extras.is_delivered = is_delivered(maybe_delivered, extras.message);
      extras.is_read = maybe_ticks_members
        .as_ref()
        .is_some_and(|members| is_read_by_all(&live.seen_by(conversation, extras.message), members, me));
      extras.maybe_send_state = Some(SendState::of(SendFacts {
        is_pending: false,
        is_send_failed: false,
        is_delivered: extras.is_delivered,
        is_read: extras.is_read,
      }));
    }
  }

  fn with_live_presence(&self, mut user: User, policy: &PresencePolicy, now: TimestampMs) -> User {
    if let Some((presence, maybe_status)) = self
      .maybe_live
      .as_ref()
      .and_then(|live| live.presence_of(user.id))
    {
      user.presence = presence;
      user.maybe_custom_status = maybe_status;
    }
    user.maybe_custom_status = shown_status(policy, user.maybe_custom_status.take(), now);
    user
  }

  /// [`Self::with_live_presence`] for many people: the policy is read once.
  fn with_live_presences(&self, users: Vec<User>) -> Vec<User> {
    let policy = self.chat.presence_policy();
    let now = now_ms();
    users
      .into_iter()
      .map(|user| self.with_live_presence(user, &policy, now))
      .collect()
  }

  /// Integration channels are fed by bridges that write `[LEVEL] text`; their rows show as log
  /// lines.
  fn as_shown(&self, conversation: ConversationId, messages: Vec<Message>) -> Vec<Message> {
    let is_log = self
      .chat
      .conversation(conversation)
      .is_some_and(|conversation| conversation.kind == ConversationKind::Integration);
    if is_log {
      messages.into_iter().map(as_log_line).collect()
    } else {
      messages
    }
  }
}

impl<C: ChatBackend + 'static> ChatBackend for Hybrid<C> {
  /// The chat's own: the counts are the core's (docs/unread-model.md §4.6), so a change of the
  /// server's counts reaches the UI as a change of the conversations whose hint moved.
  fn conversation_changes(&self, since: u64) -> ConversationChanges {
    self.chat.conversation_changes(since)
  }

  fn set_change_notifier(&self, notify: Rc<dyn Fn()>) {
    if let Some(calls) = &self.maybe_calls {
      calls.set_change_notifier(notify.clone());
    }
    // A join waiting for the call's encryption group tries again when the core saw a change: a
    // welcome on the gateway joins the group there (#1990).
    let notify: Rc<dyn Fn()> = match &self.maybe_calls {
      Some(calls) => {
        let calls = calls.clone();
        Rc::new(move || {
          calls.core_changed();
          notify();
        })
      },
      None => notify,
    };
    let Some(live) = &self.maybe_live else {
      self.chat.set_change_notifier(notify);
      return;
    };
    live.set_change_notifier(notify.clone());
    if let Some(admin) = &self.maybe_admin {
      admin.set_change_notifier(notify.clone());
    }
    // The core's snapshot carries what it keeps from gateway events; it says when the rest must be
    // read again (after a reconnect). Applied before the UI re-reads. The unread counts are the
    // core's own (docs/unread-model.md §4.6): nothing is polled for them.
    live.observe(self.chat.live_snapshot());
    if let Some(admin) = &self.maybe_admin {
      // Once at the start: an alert raised while the admin was away shows in the badges.
      admin.queue_health_count();
    }
    let observer = live.clone();
    // Weak: the chat keeps this notifier, which must not keep the chat alive after sign-out.
    let chat = Rc::downgrade(&self.chat);
    let maybe_admin = self.maybe_admin.clone();
    self.chat.set_change_notifier(Rc::new(move || {
      if let Some(chat) = chat.upgrade() {
        let follow_up = observer.observe(chat.live_snapshot());
        // Pushed by the server (and after a reconnect, which may have missed it): no polling.
        if follow_up.needs_health
          && let Some(admin) = &maybe_admin
        {
          admin.health_changed();
        }
      }
      notify();
    }));
    live.queue_refresh();
  }

  fn meetings_revision(&self) -> u64 {
    self.chat.meetings_revision()
  }

  fn meeting_notice_dismissals(&self) -> Vec<teamcraft_client_api::live::LiveMeetingNoticeDismissal> {
    self.chat.meeting_notice_dismissals()
  }

  fn me(&self) -> User {
    self.with_live_presence(self.chat.me(), &self.chat.presence_policy(), now_ms())
  }

  fn user(&self, id: UserId) -> Option<User> {
    self
      .chat
      .user(id)
      .map(|user| self.with_live_presence(named_if_deleted(user), &self.chat.presence_policy(), now_ms()))
  }

  fn users(&self) -> Vec<User> {
    self.with_live_presences(self.chat.users())
  }

  fn mentionable_groups(
    &self,
    conversation: ConversationId,
  ) -> Vec<teamcraft_client_api::model::MentionableGroup> {
    self.chat.mentionable_groups(conversation)
  }

  fn search_people(&self, query: &str) -> Vec<User> {
    self.with_live_presences(self.chat.search_people(query))
  }

  fn spaces(&self) -> Vec<Space> {
    self.chat.spaces()
  }

  fn space_conversations(&self, space: SpaceId) -> Vec<Conversation> {
    self.chat.space_conversations(space)
  }

  fn favorite_channels(&self) -> Vec<Conversation> {
    self.chat.favorite_channels()
  }

  fn listed_conversations(&self) -> Vec<Conversation> {
    self.chat.listed_conversations()
  }

  fn direct_conversations(&self) -> Vec<Conversation> {
    self.chat.direct_conversations()
  }

  fn conversation(&self, id: ConversationId) -> Option<Conversation> {
    self.chat.conversation(id)
  }

  fn message_count(&self, conversation: ConversationId) -> usize {
    self.chat.message_count(conversation)
  }

  fn last_activity(&self, conversation: ConversationId) -> Option<TimestampMs> {
    self.chat.last_activity(conversation)
  }

  fn rows_prepended(&self, conversation: ConversationId) -> usize {
    self.chat.rows_prepended(conversation)
  }

  fn older_history(&self, conversation: ConversationId) -> teamcraft_client_api::model::OlderHistory {
    self.chat.older_history(conversation)
  }

  fn load_older_history(&self, conversation: ConversationId) {
    self.chat.load_older_history(conversation);
  }

  fn request_history_at(&self, conversation: ConversationId, at: i64) {
    self.chat.request_history_at(conversation, at);
  }

  fn is_history_loaded(&self, conversation: ConversationId, at: i64) -> bool {
    self.chat.is_history_loaded(conversation, at)
  }

  fn history_gaps(&self, conversation: ConversationId) -> Vec<teamcraft_client_api::model::HistoryGap> {
    self.chat.history_gaps(conversation)
  }

  fn fill_history_gap(
    &self,
    conversation: ConversationId,
    gap: teamcraft_client_api::model::HistoryGap,
    edge: teamcraft_client_api::model::GapEdge,
  ) {
    self.chat.fill_history_gap(conversation, gap, edge);
  }

  fn prefetch_messages(&self, conversation: ConversationId, start: usize, len: usize) {
    self.chat.prefetch_messages(conversation, start, len);
  }

  fn held_recent_messages(&self, conversation: ConversationId, len: usize) -> Vec<Message> {
    self.chat.held_recent_messages(conversation, len)
  }

  fn messages(&self, conversation: ConversationId, start: usize, len: usize) -> Vec<Message> {
    self.as_shown(conversation, self.chat.messages(conversation, start, len))
  }

  fn newest_rows(&self, conversation: ConversationId, len: usize) -> Vec<Message> {
    self.as_shown(conversation, self.chat.newest_rows(conversation, len))
  }

  fn feed_position(
    &self,
    conversation: ConversationId,
    message: MessageId,
  ) -> teamcraft_client_api::model::FeedPosition {
    self.chat.feed_position(conversation, message)
  }

  fn thread(&self, conversation: ConversationId, thread: ThreadId) -> Vec<Message> {
    self.chat.thread(conversation, thread)
  }

  fn followed_threads(&self) -> Vec<ThreadSummary> {
    let Some(live) = &self.maybe_live else {
      return self.chat.followed_threads();
    };
    let mut summaries: Vec<ThreadSummary> = live
      .thread_entries()
      .iter()
      .filter_map(|entry| thread_summary(entry, &self.chat.thread(entry.conversation_id, entry.thread_id)))
      .collect();
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary.last_reply_at));
    summaries
  }

  fn post_message(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, body: &str) {
    self.chat.post_message(conversation, maybe_thread, body);
  }

  fn toggle_reaction(&self, conversation: ConversationId, message: MessageId, emoji: &str) {
    self.chat.toggle_reaction(conversation, message, emoji);
  }

  fn mark_read(&self, conversation: ConversationId) {
    self.chat.mark_read(conversation);
  }

  fn mark_read_through(&self, conversation: ConversationId, message: MessageId) {
    self.chat.mark_read_through(conversation, message);
  }

  fn set_bookmarks(
    &self,
    conversation: ConversationId,
    bookmarks: Vec<teamcraft_client_api::model::Bookmark>,
  ) {
    self.chat.set_bookmarks(conversation, bookmarks);
  }

  fn canvas(
    &self,
    conversation: ConversationId,
    maybe_page: Option<&teamcraft_proto::CanvasPageId>,
  ) -> teamcraft_client_api::canvas::CanvasState {
    self.chat.canvas(conversation, maybe_page)
  }

  fn edit_canvas(
    &self,
    conversation: ConversationId,
    maybe_page: Option<&teamcraft_proto::CanvasPageId>,
    update: Vec<u8>,
    is_snapshot: bool,
    mentions: Vec<teamcraft_proto::UserId>,
  ) {
    self
      .chat
      .edit_canvas(conversation, maybe_page, update, is_snapshot, mentions);
  }

  fn note_canvas_pages(
    &self,
    conversation: ConversationId,
    listed: &[teamcraft_proto::CanvasPageId],
    deleted: &[teamcraft_proto::CanvasPageId],
  ) {
    self.chat.note_canvas_pages(conversation, listed, deleted);
  }

  fn canvas_peers(
    &self,
    conversation: ConversationId,
    maybe_page: Option<&teamcraft_proto::CanvasPageId>,
  ) -> Vec<teamcraft_client_api::model::CanvasPeer> {
    self.chat.canvas_peers(conversation, maybe_page)
  }

  fn page_mentions(&self) -> Vec<teamcraft_client_api::model::PageMention> {
    self.chat.page_mentions()
  }

  fn announce_canvas(
    &self,
    conversation: ConversationId,
    note: teamcraft_client_api::model::CanvasPresenceNote,
  ) {
    self.chat.announce_canvas(conversation, note);
  }

  fn compact_canvas(
    &self,
    conversation: ConversationId,
    maybe_page: Option<&teamcraft_proto::CanvasPageId>,
    revision: u64,
    merged: Vec<u8>,
    history: Vec<teamcraft_client_api::canvas::CanvasMark>,
  ) {
    self
      .chat
      .compact_canvas(conversation, maybe_page, revision, merged, history);
  }

  fn conversation_file(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) -> Option<FileInfo> {
    self.chat.conversation_file(conversation, message, file_id)
  }

  fn remove_member(&self, conversation: ConversationId, user: UserId) {
    self.chat.remove_member(conversation, user);
  }

  fn open_dm(&self, user: UserId) {
    self.chat.open_dm(user);
  }

  fn open_group_dm(&self, users: Vec<UserId>) {
    self.chat.open_group_dm(users);
  }

  fn set_favorite(&self, conversation: ConversationId, is_favorite: bool) {
    self.chat.set_favorite(conversation, is_favorite);
  }

  fn set_presence(&self, presence: PresenceStatus) {
    self.chat.set_presence(presence);
  }

  fn set_presence_until(&self, presence: PresenceStatus, maybe_until: Option<TimestampMs>) {
    self.chat.set_presence_until(presence, maybe_until);
  }

  /// The end is resolved here, where the user's time zone is known. With a client core the core
  /// queues the change (offline, retries); without one it goes over REST.
  fn set_custom_status(&self, maybe_status: Option<CustomStatus>) {
    let now = now_ms();
    let maybe_status = maybe_status.map(|status| with_local_expiry(status, now));
    match &self.maybe_live {
      Some(live) if live.is_core_fed() => {
        let me = self.chat.me().id;
        live.show_own_status(me, maybe_status.as_ref().and_then(|status| status.to_wire(now)));
        self.chat.set_custom_status(maybe_status);
      },
      Some(live) => live.set_custom_status(self.chat.me().id, maybe_status.as_ref(), now),
      None => self.chat.set_custom_status(maybe_status),
    }
  }

  fn presence_policy(&self) -> PresencePolicy {
    self.chat.presence_policy()
  }

  fn screen_share_policy(&self) -> teamcraft_proto::ScreenSharePolicy {
    self.chat.screen_share_policy()
  }

  fn voice_message_policy(&self) -> teamcraft_proto::VoiceMessagePolicy {
    self.chat.voice_message_policy()
  }

  fn call_recording_policy(&self) -> teamcraft_proto::CallRecordingPolicy {
    self.chat.call_recording_policy()
  }

  fn legal_hold(&self, conversation: ConversationId) -> Option<teamcraft_proto::LegalHold> {
    self.chat.legal_hold(conversation)
  }

  fn set_activity(&self, is_idle: bool) {
    self.chat.set_activity(is_idle);
  }

  fn focus_conversation(&self, conversation: ConversationId) {
    self.chat.focus_conversation(conversation);
  }

  fn set_attention(&self, is_attentive: bool) {
    self.chat.set_attention(is_attentive);
  }

  fn search_backend(&self) -> Option<&dyn SearchBackend> {
    self.chat.search_backend()
  }

  fn send_message(&self, message: OutgoingMessage) {
    self.chat.send_message(message);
  }

  fn show_before_send(&self, message: &mut OutgoingMessage) {
    self.chat.show_before_send(message);
  }

  fn withdraw_before_send(&self, message: &OutgoingMessage) {
    self.chat.withdraw_before_send(message);
  }

  fn message_extras(&self, conversation: ConversationId, messages: &[MessageId]) -> Vec<MessageExtras> {
    let mut extras = self.chat.message_extras(conversation, messages);
    if let Some(live) = self.maybe_live.as_ref() {
      self.with_live_receipts(live, conversation, &mut extras);
    }
    extras
  }

  fn edit_message(&self, conversation: ConversationId, message: MessageId, body: &str) {
    self.chat.edit_message(conversation, message, body);
  }

  fn delete_message(&self, conversation: ConversationId, message: MessageId) {
    self.chat.delete_message(conversation, message);
  }

  fn forward_message(&self, from: ConversationId, message: MessageId, to: ConversationId, comment: &str) {
    self.chat.forward_message(from, message, to, comment);
  }

  fn forward_attachment(
    &self,
    from: ConversationId,
    message: MessageId,
    attachment: AttachmentId,
    to: ConversationId,
    comment: &str,
  ) {
    self
      .chat
      .forward_attachment(from, message, attachment, to, comment);
  }

  fn set_pinned(&self, conversation: ConversationId, message: MessageId, is_pinned: bool) {
    self.chat.set_pinned(conversation, message, is_pinned);
  }

  fn post_poll(&self, conversation: ConversationId, poll: teamcraft_client_api::polls::NewPoll) {
    self.chat.post_poll(conversation, poll);
  }

  fn vote_in_poll(&self, conversation: ConversationId, message: MessageId, choices: Vec<u32>) {
    self.chat.vote_in_poll(conversation, message, choices);
  }

  fn close_poll(&self, conversation: ConversationId, message: MessageId) {
    self.chat.close_poll(conversation, message);
  }

  fn pinned_messages(&self, conversation: ConversationId) -> Vec<Message> {
    self.chat.pinned_messages(conversation)
  }

  fn set_saved(&self, conversation: ConversationId, message: MessageId, is_saved: bool) {
    self.chat.set_saved(conversation, message, is_saved);
  }

  fn mark_voice_played(&self, conversation: ConversationId, message: MessageId) {
    self.chat.mark_voice_played(conversation, message);
  }

  fn saved_items(&self) -> Vec<SavedItem> {
    self.chat.saved_items()
  }

  fn background_images(&self) -> Vec<BackgroundImageInfo> {
    self.chat.background_images()
  }

  fn add_background_image(&self, name: &str, picture: Vec<u8>) {
    self.chat.add_background_image(name, picture);
  }

  fn delete_background_image(&self, id: BackgroundId) {
    self.chat.delete_background_image(id);
  }

  fn org_backgrounds(&self) -> OrgBackgrounds {
    self.chat.org_backgrounds()
  }

  fn add_org_background(&self, name: &str, picture: Vec<u8>) {
    self.chat.add_org_background(name, picture);
  }

  fn delete_org_background(&self, id: OrgBackgroundId) {
    self.chat.delete_org_background(id);
  }

  fn set_org_background_rule(&self, rule: OrgBackgroundRule) {
    self.chat.set_org_background_rule(rule);
  }

  fn custom_emoji(&self) -> teamcraft_client_api::custom_emoji::CustomEmojiSet {
    self.chat.custom_emoji()
  }

  fn custom_emoji_picture(&self, sha256: teamcraft_proto::CustomEmojiHash) -> Option<Vec<u8>> {
    self.chat.custom_emoji_picture(sha256)
  }

  fn want_custom_emoji(&self) {
    self.chat.want_custom_emoji();
  }

  fn add_custom_emoji(&self, shortcode: &str, picture: Vec<u8>) {
    self.chat.add_custom_emoji(shortcode, picture);
  }

  fn rename_custom_emoji(&self, id: teamcraft_proto::CustomEmojiId, shortcode: &str) {
    self.chat.rename_custom_emoji(id, shortcode);
  }

  fn delete_custom_emoji(&self, id: teamcraft_proto::CustomEmojiId) {
    self.chat.delete_custom_emoji(id);
  }

  fn sticker_packs(&self) -> teamcraft_proto::StickerSet {
    self.chat.sticker_packs()
  }

  fn sticker_picture(&self, sha256: teamcraft_proto::CustomEmojiHash) -> Option<Vec<u8>> {
    self.chat.sticker_picture(sha256)
  }

  fn want_sticker_packs(&self) {
    self.chat.want_sticker_packs();
  }

  fn post_sticker(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    sticker: teamcraft_proto::StickerRef,
    fallback: String,
  ) {
    self
      .chat
      .post_sticker(conversation, maybe_thread, sticker, fallback);
  }

  fn create_sticker_pack(&self, name: &str) {
    self.chat.create_sticker_pack(name);
  }

  fn add_sticker(&self, pack: teamcraft_proto::StickerPackKey, name: &str, alt: &str, picture: Vec<u8>) {
    self.chat.add_sticker(pack, name, alt, picture);
  }

  fn change_sticker_pack(
    &self,
    pack: teamcraft_proto::StickerPackKey,
    change: teamcraft_proto::StickerPackChange,
  ) {
    self.chat.change_sticker_pack(pack, change);
  }

  fn delete_sticker_pack(&self, pack: teamcraft_proto::StickerPackKey) {
    self.chat.delete_sticker_pack(pack);
  }

  fn permalink(&self, conversation: ConversationId, message: MessageId) -> Option<String> {
    self.chat.permalink(conversation, message)
  }

  fn resolve_permalink(&self, link: &str) -> Option<PermalinkTarget> {
    self.chat.resolve_permalink(link)
  }

  fn linked_message(&self, link: &str) -> Option<LinkedMessage> {
    self.chat.linked_message(link)
  }

  fn mark_unread(&self, conversation: ConversationId, from: MessageId) {
    self.chat.mark_unread(conversation, from);
  }

  fn first_unread(&self, conversation: ConversationId) -> Option<MessageId> {
    self.chat.first_unread(conversation)
  }

  fn unseen_reactions(&self, conversation: ConversationId) -> UnseenReactions {
    self.chat.unseen_reactions(conversation)
  }

  fn mark_reactions_seen(&self, conversation: ConversationId, messages: Vec<MessageId>) {
    self.chat.mark_reactions_seen(conversation, messages);
  }

  fn newest_message(&self, conversation: ConversationId) -> Option<MessageId> {
    self.chat.newest_message(conversation)
  }

  fn is_waiting_for_device(&self, conversation: ConversationId) -> bool {
    self.chat.is_waiting_for_device(conversation)
  }

  fn first_sync(&self) -> Option<teamcraft_client_api::model::FirstSync> {
    self.chat.first_sync()
  }

  fn key_catch_up(&self) -> Option<teamcraft_client_api::model::KeyCatchUp> {
    self.chat.key_catch_up()
  }

  fn membership_issues(
    &self,
    conversation: ConversationId,
  ) -> Vec<teamcraft_client_api::model::MembershipIssue> {
    self.chat.membership_issues(conversation)
  }

  fn retry_removal(&self, conversation: ConversationId, user: UserId) {
    self.chat.retry_removal(conversation, user);
  }

  fn retry_dm_setup(&self, conversation: ConversationId) {
    self.chat.retry_dm_setup(conversation);
  }

  fn set_up_meeting_chat(
    &self,
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    invitees: teamcraft_client_api::meeting_invitees::ChatInvitees,
  ) {
    self.chat.set_up_meeting_chat(conversation, meeting, invitees);
  }

  fn update_meeting_chat_members(
    &self,
    conversation: ConversationId,
    meeting: teamcraft_proto::MeetingId,
    invitees: teamcraft_client_api::meeting_invitees::ChatInvitees,
    removed: Vec<UserId>,
  ) {
    self
      .chat
      .update_meeting_chat_members(conversation, meeting, invitees, removed);
  }

  fn add_people_to_call(
    &self,
    from: ConversationId,
    in_call: Vec<UserId>,
    added: Vec<UserId>,
    maybe_title: Option<String>,
    key: teamcraft_proto::IdempotencyKey,
  ) {
    self
      .chat
      .add_people_to_call(from, in_call, added, maybe_title, key);
  }

  fn let_into_meeting_chat(&self, conversation: ConversationId, user: UserId) {
    self.chat.let_into_meeting_chat(conversation, user);
  }

  fn prepare_guest_link(&self, conversation: ConversationId, meeting: teamcraft_proto::MeetingId) {
    self.chat.prepare_guest_link(conversation, meeting);
  }

  fn guest_link_fragment(&self, meeting: teamcraft_proto::MeetingId) -> Option<String> {
    self.chat.guest_link_fragment(meeting)
  }

  fn let_guest_into_meeting_chat(
    &self,
    conversation: ConversationId,
    guest: UserId,
    knock_fingerprint: String,
    access_ends_at_ms: i64,
  ) {
    self
      .chat
      .let_guest_into_meeting_chat(conversation, guest, knock_fingerprint, access_ends_at_ms);
  }

  fn prepare_guest_key_code(&self, guest: UserId) {
    self.chat.prepare_guest_key_code(guest);
  }

  fn guest_key_code(&self, guest: UserId) -> Option<String> {
    self.chat.guest_key_code(guest)
  }

  fn is_signed_member(&self, user: UserId) -> bool {
    self.chat.is_signed_member(user)
  }

  fn is_meeting_guest(&self, conversation: ConversationId, user: UserId) -> bool {
    self.chat.is_meeting_guest(conversation, user)
  }

  fn note_meeting_lobby(&self, meeting: teamcraft_proto::MeetingId, has_lobby: bool) {
    self.chat.note_meeting_lobby(meeting, has_lobby);
  }

  fn is_open_by_own_record(&self, meeting: teamcraft_proto::MeetingId) -> bool {
    self.chat.is_open_by_own_record(meeting)
  }

  fn note_meeting_schedule(
    &self,
    meeting: teamcraft_proto::MeetingId,
    note: teamcraft_client_api::meeting_schedule::ScheduleNote,
  ) {
    self.chat.note_meeting_schedule(meeting, note);
  }

  fn forget_meeting_records(&self, meeting: teamcraft_proto::MeetingId) {
    self.chat.forget_meeting_records(meeting);
  }

  fn reopen_meeting_records(&self, meeting: teamcraft_proto::MeetingId, organizer: UserId) {
    self.chat.reopen_meeting_records(meeting, organizer);
  }

  fn sync_meeting_admitters(
    &self,
    meeting: teamcraft_proto::MeetingId,
    conversation: ConversationId,
    server_times: teamcraft_client_api::meeting_schedule::MeetingTimes,
  ) {
    self
      .chat
      .sync_meeting_admitters(meeting, conversation, server_times);
  }

  fn check_meeting_admission(&self, conversation: ConversationId) {
    self.chat.check_meeting_admission(conversation);
  }

  fn admits_link_arrivals(&self, conversation: ConversationId, now_ms: i64) -> bool {
    self.chat.admits_link_arrivals(conversation, now_ms)
  }

  fn change_meeting_hosts(&self, change: teamcraft_client_api::meeting_hosts::MeetingHostsChange) {
    self.chat.change_meeting_hosts(change);
  }

  fn meeting_hosts_change(
    &self,
    conversation: ConversationId,
  ) -> Option<teamcraft_client_api::meeting_hosts::HostsChangeState> {
    self.chat.meeting_hosts_change(conversation)
  }

  fn discard_removal(&self, conversation: ConversationId, user: UserId) {
    self.chat.discard_removal(conversation, user);
  }

  fn unconfirmed_removals(&self) -> Vec<(ConversationId, UserId)> {
    self.chat.unconfirmed_removals()
  }

  fn group_leftovers(&self) -> Vec<(ConversationId, UserId)> {
    self.chat.group_leftovers()
  }

  fn leavers_held_by_limit(&self) -> usize {
    self.chat.leavers_held_by_limit()
  }

  fn draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) -> Option<String> {
    self.chat.draft(conversation, maybe_thread)
  }

  fn set_draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, body: &str) {
    self.chat.set_draft(conversation, maybe_thread, body);
  }

  fn update_composer_link(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, body: &str) {
    self.chat.update_composer_link(conversation, maybe_thread, body);
  }

  fn composer_link_preview(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
  ) -> teamcraft_client_api::actions::ComposerLinkPreview {
    self.chat.composer_link_preview(conversation, maybe_thread)
  }

  fn remove_composer_link_preview(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) {
    self.chat.remove_composer_link_preview(conversation, maybe_thread);
  }

  fn attach_draft_files(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    files: Vec<teamcraft_client_api::actions::OutgoingFile>,
    travel: teamcraft_client_api::drafts::DraftFileTravel,
  ) {
    self
      .chat
      .attach_draft_files(conversation, maybe_thread, files, travel);
  }

  fn draft_files(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
  ) -> Vec<teamcraft_client_api::drafts::DraftFileItem> {
    self.chat.draft_files(conversation, maybe_thread)
  }

  fn remove_draft_file(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>, id: &str) {
    self.chat.remove_draft_file(conversation, maybe_thread, id);
  }

  fn discard_draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) {
    self.chat.discard_draft(conversation, maybe_thread);
  }

  fn calendar_mark(&self) -> u64 {
    self.chat.calendar_mark()
  }

  fn calendar_reminders_mark(&self) -> u64 {
    self.chat.calendar_reminders_mark()
  }

  fn calendars(&self) -> Vec<teamcraft_client_api::calendar::view::CalendarView> {
    self.chat.calendars()
  }

  fn calendar_range(
    &self,
    query: &teamcraft_client_api::calendar::view::RangeQuery,
  ) -> teamcraft_client_api::calendar::view::CalendarRange {
    self.chat.calendar_range(query)
  }

  fn calendar_tasks(&self) -> Vec<teamcraft_client_api::calendar::view::OccurrenceView> {
    self.chat.calendar_tasks()
  }

  fn calendar_entry(
    &self,
    entry: &teamcraft_client_api::calendar::view::EntryRef,
  ) -> Option<teamcraft_client_api::calendar::view::EntryDetailsView> {
    self.chat.calendar_entry(entry)
  }

  fn personal_calendar_settings(&self) -> teamcraft_client_api::calendar::settings::CalendarSettings {
    self.chat.personal_calendar_settings()
  }

  fn calendar_change_notices(&self) -> Vec<teamcraft_client_api::calendar::view::CalendarChangeNotice> {
    self.chat.calendar_change_notices()
  }

  fn free_busy(
    &self,
    lookup: &teamcraft_client_api::calendar::busy::FreeBusyLookup,
  ) -> teamcraft_client_api::calendar::busy::FreeBusyView {
    self.chat.free_busy(lookup)
  }

  fn space_pending_removals(&self, space: SpaceId) -> Vec<UserId> {
    self.chat.space_pending_removals(space)
  }

  fn calendar_access_rules(&self) -> teamcraft_client_api::calendar::access::CalendarAccessRules {
    self.chat.calendar_access_rules()
  }

  fn calendar_conflicts(&self) -> Vec<teamcraft_client_api::calendar::view::ConflictNotice> {
    self.chat.calendar_conflicts()
  }

  fn next_calendar_reminders(
    &self,
    now_ms: TimestampMs,
    maybe_missed_since_ms: Option<TimestampMs>,
    maybe_zone: Option<&str>,
    max: u32,
  ) -> Vec<teamcraft_client_api::calendar::view::ReminderView> {
    self
      .chat
      .next_calendar_reminders(now_ms, maybe_missed_since_ms, maybe_zone, max)
  }

  fn calendar_command(&self, command: teamcraft_client_api::calendar::view::CalendarCommand) {
    self.chat.calendar_command(command);
  }

  fn reminder_overview(&self) -> teamcraft_client_api::reminders::ReminderOverview {
    self.chat.reminder_overview()
  }

  fn reminders_mark(&self) -> u64 {
    self.chat.reminders_mark()
  }

  fn reminder_command(&self, command: teamcraft_client_api::reminders::ReminderCommand) {
    self.chat.reminder_command(command);
  }

  fn scheduled_overview(&self) -> ScheduledOverview {
    self.chat.scheduled_overview()
  }

  fn schedule_message(&self, message: OutgoingMessage, due_at: TimestampMs) {
    self.chat.schedule_message(message, due_at);
  }

  fn update_scheduled(&self, id: ScheduledMessageId, body: &str, due_at: TimestampMs) {
    self.chat.update_scheduled(id, body, due_at);
  }

  fn cancel_scheduled(&self, id: ScheduledMessageId) {
    self.chat.cancel_scheduled(id);
  }

  fn send_scheduled_now(&self, id: ScheduledMessageId) {
    self.chat.send_scheduled_now(id);
  }

  fn send_bug_report(&self, report: teamcraft_client_api::bug_report::BugReport) {
    self.chat.send_bug_report(report);
  }

  fn bug_report_recipients(&self) -> Vec<UserId> {
    self.chat.bug_report_recipients()
  }

  fn drafts(&self, maybe_space: Option<SpaceId>) -> Vec<teamcraft_client_api::drafts::DraftItem> {
    self.chat.drafts(maybe_space)
  }

  fn sent_messages(&self, maybe_space: Option<SpaceId>) -> Vec<teamcraft_client_api::drafts::SentItem> {
    self.chat.sent_messages(maybe_space)
  }

  fn retry_send(&self, conversation: ConversationId, message: MessageId) {
    self.chat.retry_send(conversation, message);
  }

  fn discard_unsent(&self, conversation: ConversationId, message: MessageId) {
    self.chat.discard_unsent(conversation, message);
  }

  fn cancel_upload(&self, conversation: ConversationId, message: MessageId, file_id: &str) {
    self.chat.cancel_upload(conversation, message, file_id);
  }

  fn cancel_message_upload(&self, conversation: ConversationId, message: MessageId) {
    self.chat.cancel_message_upload(conversation, message);
  }

  fn acknowledge(&self, conversation: ConversationId, message: MessageId) {
    self.chat.acknowledge(conversation, message);
  }

  fn conversation_files(&self, conversation: ConversationId) -> Vec<FileInfo> {
    self.chat.conversation_files(conversation)
  }

  fn files_page(
    &self,
    query: &teamcraft_client_api::files_query::FilesQuery<'_>,
  ) -> Option<teamcraft_client_api::files_query::FilesPage> {
    self.chat.files_page(query)
  }

  fn conversation_files_page(
    &self,
    conversation: ConversationId,
    limit: usize,
  ) -> Option<teamcraft_client_api::files_query::FilesPage> {
    self.chat.conversation_files_page(conversation, limit)
  }

  fn conversation_media(
    &self,
    conversation: ConversationId,
    anchor: MediaAnchor,
    max_messages: usize,
  ) -> Option<MediaPage> {
    self.chat.conversation_media(conversation, anchor, max_messages)
  }

  fn conversation_links(
    &self,
    conversation: ConversationId,
    limit: usize,
  ) -> Option<teamcraft_client_api::links::LinkPage> {
    self.chat.conversation_links(conversation, limit)
  }

  fn download_file(&self, conversation: ConversationId, message: MessageId) {
    self.chat.download_file(conversation, message);
  }

  fn download_attachment(&self, conversation: ConversationId, message: MessageId, file_id: &str) {
    self.chat.download_attachment(conversation, message, file_id);
  }

  fn create_share_link(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
    options: ShareLinkOptions,
  ) {
    self
      .chat
      .create_share_link(conversation, message, file_id, options);
  }

  fn share_links(&self, conversation: ConversationId, message: MessageId, file_id: &str) -> Vec<ShareLink> {
    self.chat.share_links(conversation, message, file_id)
  }
  fn revoke_share_link(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
    share_id: &str,
  ) {
    self
      .chat
      .revoke_share_link(conversation, message, file_id, share_id);
  }
  fn refresh_share_links(&self, conversation: ConversationId, message: MessageId, file_id: &str) {
    self.chat.refresh_share_links(conversation, message, file_id);
  }

  fn max_upload_bytes(&self) -> Option<u64> {
    self.chat.max_upload_bytes()
  }

  fn poll_limits(&self) -> teamcraft_client_api::polls::PollLimits {
    self.chat.poll_limits()
  }

  fn downloads(&self) -> Option<Vec<teamcraft_client_api::actions::DownloadEntry>> {
    self.chat.downloads()
  }

  fn control_download(&self, file_id: &str, control: teamcraft_client_api::actions::DownloadControl) {
    self.chat.control_download(file_id, control);
  }

  fn create_space(&self, space: NewSpace) {
    self.chat.create_space(space);
  }

  fn update_space(&self, space: SpaceId, changes: SpaceChanges) {
    self.chat.update_space(space, changes);
  }

  fn create_channel_with(&self, channel: NewChannel) {
    self.chat.create_channel_with(channel);
  }

  fn update_channel(&self, conversation: ConversationId, changes: ChannelChanges) {
    self.chat.update_channel(conversation, changes);
  }

  fn browse_channels(&self, space: SpaceId) -> Vec<BrowsableChannel> {
    self.chat.browse_channels(space)
  }

  fn expiring_guests(&self) -> Vec<teamcraft_proto::ExpiringGuestResponse> {
    self.chat.expiring_guests()
  }

  fn extend_guest(&self, space: SpaceId, user: UserId, expires_at_ms: i64) {
    self.chat.extend_guest(space, user, expires_at_ms);
  }

  fn new_sponsorships(&self) -> Vec<teamcraft_proto::NewSponsorshipResponse> {
    self.chat.new_sponsorships()
  }

  fn acknowledge_sponsorships(&self, through_ms: i64) {
    self.chat.acknowledge_sponsorships(through_ms);
  }

  fn join_channel(&self, conversation: ConversationId) {
    self.chat.join_channel(conversation);
  }

  fn snooze_channel_inactivity(&self, conversation: ConversationId) {
    self.chat.snooze_channel_inactivity(conversation);
  }

  fn joinable_spaces(&self) -> Vec<teamcraft_client_api::model::JoinableSpace> {
    self.chat.joinable_spaces()
  }

  fn join_space(&self, space: SpaceId) {
    self.chat.join_space(space);
  }

  fn leave_channel(&self, conversation: ConversationId, deletes_if_last: bool) {
    self.chat.leave_channel(conversation, deletes_if_last);
  }

  fn suspect_deletions(&self) -> u32 {
    self.chat.suspect_deletions()
  }

  fn dismiss_suspect_deletions(&self) {
    self.chat.dismiss_suspect_deletions();
  }

  fn delete_channel(&self, conversation: ConversationId) {
    self.chat.delete_channel(conversation);
  }

  fn delete_space(&self, space: SpaceId) {
    self.chat.delete_space(space);
  }

  fn prepare_space_deletion(&self, space: SpaceId) {
    self.chat.prepare_space_deletion(space);
  }

  fn space_deletion_preview(
    &self,
    space: SpaceId,
  ) -> Option<teamcraft_client_api::model::SpaceDeletionPreview> {
    self.chat.space_deletion_preview(space)
  }

  fn categories(&self, space: SpaceId) -> Vec<CategoryInfo> {
    self.chat.categories(space)
  }

  fn create_category(&self, space: SpaceId, name: &str) {
    self.chat.create_category(space, name);
  }

  fn rename_category(&self, space: SpaceId, category: CategoryId, name: &str) {
    self.chat.rename_category(space, category, name);
  }

  fn delete_category(&self, space: SpaceId, category: CategoryId) {
    self.chat.delete_category(space, category);
  }

  fn add_member_with_history(&self, conversation: ConversationId, user: UserId, history: HistoryPolicy) {
    self.chat.add_member_with_history(conversation, user, history);
  }

  fn invite_to_space(&self, invite: SpaceInvite) {
    self.chat.invite_to_space(invite);
  }

  fn space_members(&self, space: SpaceId) -> teamcraft_client_api::model::SpaceRoster {
    self.chat.space_members(space)
  }

  fn integration_sources(
    &self,
    conversation: ConversationId,
  ) -> Vec<teamcraft_client_api::model::IntegrationSource> {
    self.chat.integration_sources(conversation)
  }

  fn can_manage_integration_sources(&self) -> bool {
    self.chat.can_manage_integration_sources()
  }

  fn bridge_public_url(&self, conversation: ConversationId) -> Option<String> {
    self
      .maybe_live
      .as_ref()
      .and_then(|live| live.bridge_public_url(conversation))
  }

  fn add_integration_source(
    &self,
    conversation: ConversationId,
    source: teamcraft_client_api::model::NewIntegrationSource,
  ) {
    self.chat.add_integration_source(conversation, source);
  }

  fn revoke_integration_source(&self, conversation: ConversationId, source: teamcraft_proto::SourceId) {
    self.chat.revoke_integration_source(conversation, source);
  }

  fn rename_integration_source(
    &self,
    conversation: ConversationId,
    source: teamcraft_proto::SourceId,
    name: String,
  ) {
    self.chat.rename_integration_source(conversation, source, name);
  }

  fn set_integration_source_picture(
    &self,
    conversation: ConversationId,
    source: teamcraft_proto::SourceId,
    maybe_picture: Option<Vec<u8>>,
  ) {
    self
      .chat
      .set_integration_source_picture(conversation, source, maybe_picture);
  }

  fn integration_source_picture(
    &self,
    conversation: ConversationId,
    sha256: teamcraft_proto::SourcePictureHash,
  ) -> Option<Vec<u8>> {
    self.chat.integration_source_picture(conversation, sha256)
  }

  fn notetaker_policy(&self) -> Option<teamcraft_proto::NotetakerPolicy> {
    self.chat.notetaker_policy()
  }

  fn request_notetaker(&self, conversation: ConversationId, request: teamcraft_proto::NotetakerRequest) {
    self.chat.request_notetaker(conversation, request);
  }

  fn channel_roles(&self, conversation: ConversationId) -> Vec<teamcraft_client_api::model::ChannelMember> {
    self.chat.channel_roles(conversation)
  }

  fn channel_roles_review(
    &self,
    conversation: ConversationId,
  ) -> Option<teamcraft_client_api::model::ChannelRolesReview> {
    self.chat.channel_roles_review(conversation)
  }

  fn channel_role_alarms(&self) -> Vec<ConversationId> {
    self.chat.channel_role_alarms()
  }

  fn sign_reviewed_channel_roles(
    &self,
    conversation: ConversationId,
    roles: Vec<(UserId, teamcraft_client_api::model::ChannelRole)>,
    at_cursor: u64,
  ) {
    self
      .chat
      .sign_reviewed_channel_roles(conversation, roles, at_cursor);
  }

  fn refresh_channel_roles(&self, conversation: ConversationId) {
    self.chat.refresh_channel_roles(conversation);
  }

  fn channel_anchor_marks(
    &self,
    conversation: ConversationId,
  ) -> Option<teamcraft_client_api::model::ChannelAnchorMarks> {
    self.chat.channel_anchor_marks(conversation)
  }

  fn refresh_channel_anchor(&self, conversation: ConversationId) {
    self.chat.refresh_channel_anchor(conversation);
  }

  fn set_channel_role(
    &self,
    conversation: ConversationId,
    user: UserId,
    role: teamcraft_client_api::model::ChannelRole,
  ) {
    self.chat.set_channel_role(conversation, user, role);
  }

  fn space_invites(&self, space: SpaceId) -> Vec<teamcraft_client_api::model::PendingInvite> {
    self.chat.space_invites(space)
  }

  fn add_people_to_channel(
    &self,
    conversation: ConversationId,
    people: Vec<(UserId, bool)>,
    history: HistoryPolicy,
    joins_space: bool,
  ) {
    self
      .chat
      .add_people_to_channel(conversation, people, history, joins_space);
  }

  fn refresh_space_roster(&self, space: SpaceId) {
    self.chat.refresh_space_roster(space);
  }

  fn set_space_role(&self, space: SpaceId, user: UserId, role: teamcraft_client_api::model::SpaceRole) {
    self.chat.set_space_role(space, user, role);
  }

  fn remove_space_member(&self, space: SpaceId, user: UserId) {
    self.chat.remove_space_member(space, user);
  }

  fn revoke_space_invite(&self, space: SpaceId, invite: teamcraft_client_api::model::InviteId) {
    self.chat.revoke_space_invite(space, invite);
  }

  fn resend_space_invite(&self, space: SpaceId, invite: teamcraft_client_api::model::InviteId) {
    self.chat.resend_space_invite(space, invite);
  }

  fn add_space_members(&self, space: SpaceId, users: Vec<UserId>, is_guest: bool) {
    self.chat.add_space_members(space, users, is_guest);
  }

  fn call_move_offer(&self, from: ConversationId, to: ConversationId) -> Option<CallMoveOffer> {
    self.chat.call_move_offer(from, to)
  }

  fn moved_call(&self, conversation: ConversationId) -> Option<teamcraft_client_api::notetaker::MovedCall> {
    self.chat.moved_call(conversation)
  }

  fn accept_call_move(&self, from: ConversationId, to: ConversationId) {
    self.chat.accept_call_move(from, to);
  }

  fn has_external_people(&self, conversation: ConversationId) -> bool {
    self.chat.has_external_people(conversation)
  }

  fn activity(&self) -> teamcraft_client_api::activity::ActivityFeed {
    self.chat.activity()
  }

  fn join_requests(&self) -> Vec<teamcraft_client_api::activity::JoinRequest> {
    self.chat.join_requests()
  }

  fn mark_activity_read(&self) {
    self.chat.mark_activity_read();
  }

  fn last_seen(&self, user: UserId) -> Option<TimestampMs> {
    self.chat.last_seen(user)
  }

  fn privacy(&self) -> teamcraft_client_api::privacy::PrivacySettings {
    self.chat.privacy()
  }

  fn set_last_seen_visibility(&self, visibility: teamcraft_client_api::privacy::LastSeenVisibility) {
    self.chat.set_last_seen_visibility(visibility);
  }

  fn call_history(&self) -> Vec<teamcraft_client_api::calls::CallHistoryItem> {
    self.chat.call_history()
  }

  fn refresh_call_history(&self) {
    self.chat.refresh_call_history();
  }

  fn list_load(
    &self,
    list: &teamcraft_client_api::list_load::LoadingList,
  ) -> teamcraft_client_api::list_load::ListLoad {
    self.chat.list_load(list)
  }

  fn retry_list(&self, list: &teamcraft_client_api::list_load::LoadingList) {
    self.chat.retry_list(list);
  }

  fn is_in_call(&self, user: UserId) -> bool {
    self
      .maybe_calls
      .as_ref()
      .is_some_and(|calls| calls.is_in_call(user))
  }

  fn is_thread_followed(&self, conversation: ConversationId, thread: ThreadId) -> bool {
    self.maybe_live.as_ref().is_none_or(|live| {
      live
        .thread_entries()
        .iter()
        .any(|entry| entry.conversation_id == conversation && entry.thread_id == thread)
    })
  }

  fn set_thread_followed(&self, conversation: ConversationId, thread: ThreadId, is_followed: bool) {
    if let Some(live) = &self.maybe_live {
      live.set_thread_followed(conversation, thread, is_followed);
    }
  }

  fn mark_thread_read(&self, conversation: ConversationId, thread: ThreadId) {
    // With a core the read goes through it: its thread record clears at once and the position
    // is queued (also offline), as for conversations (docs/unread-model.md §5 step 9).
    if self.maybe_live.as_ref().is_none_or(LiveServer::is_core_fed) {
      self.chat.mark_thread_read(conversation, thread);
      return;
    }
    let (Some(live), Some(latest)) = (
      &self.maybe_live,
      self
        .chat
        .thread(conversation, thread)
        .iter()
        // The root opens the list but isn't a reply; the server only accepts replies.
        .rfind(|message| message.maybe_thread == Some(thread))
        .map(|message| message.id),
    ) else {
      return;
    };
    live.mark_thread_read(conversation, thread, latest);
  }

  fn maybe_push_content_mode(&self) -> Option<teamcraft_proto::PushContentMode> {
    self.chat.maybe_push_content_mode()
  }

  fn owner_roster(&self) -> Option<teamcraft_client_api::admin::OwnerRosterStatus> {
    self.chat.owner_roster()
  }

  fn can_sign_workspace(&self) -> bool {
    self.chat.can_sign_workspace()
  }

  fn admin_add_self(&self, conversation: ConversationId) {
    self.chat.admin_add_self(conversation);
  }

  fn request_admin_join(&self, conversation: ConversationId) {
    self.chat.request_admin_join(conversation);
  }

  fn withdraw_admin_join(&self, conversation: ConversationId) {
    self.chat.withdraw_admin_join(conversation);
  }

  fn approve_admin_join(&self, conversation: ConversationId, user: UserId, history: HistoryPolicy) {
    self.chat.approve_admin_join(conversation, user, history);
  }

  fn decline_admin_join(&self, conversation: ConversationId, user: UserId) {
    self.chat.decline_admin_join(conversation, user);
  }

  fn current_announcement(&self) -> Option<AnnouncementResponse> {
    self.maybe_live.as_ref().and_then(LiveServer::announcement)
  }

  fn dismiss_announcement(&self, id: teamcraft_proto::AnnouncementId) {
    if let Some(live) = &self.maybe_live {
      live.dismiss_announcement(id);
    }
  }

  fn link_request_mark(&self) -> u64 {
    self.chat.link_request_mark()
  }

  fn settings_mark(&self) -> u64 {
    self.chat.settings_mark()
  }

  fn key_bag_refused_mark(&self) -> u64 {
    self.chat.key_bag_refused_mark()
  }

  fn account_settings(&self) -> teamcraft_proto::synced_settings::SyncedSettings {
    self.chat.account_settings()
  }

  fn write_settings(&self, writes: Vec<teamcraft_proto::synced_settings::SettingWrite>) {
    self.chat.write_settings(writes);
  }

  fn seen_by(&self, conversation: ConversationId, message: MessageId) -> Vec<UserId> {
    self
      .maybe_live
      .as_ref()
      .map_or_else(Vec::new, |live| live.seen_by(conversation, message))
  }

  fn delivered_to_others(&self, conversation: ConversationId) -> Option<MessageId> {
    self
      .maybe_live
      .as_ref()
      .and_then(|live| live.delivered_to_others(conversation))
  }

  fn typing_users(&self, conversation: ConversationId) -> Vec<UserId> {
    self.chat.typing_users(conversation)
  }

  fn typing_now(&self) -> Vec<crate::model::TypingNow> {
    self.chat.typing_now()
  }

  fn notify_typing(&self, conversation: ConversationId, maybe_thread: Option<crate::model::ThreadId>) {
    self.chat.notify_typing(conversation, maybe_thread);
  }
}

impl<C: ChatBackend> SearchBackend for Hybrid<C> {
  /// Search needs decrypted messages: the client core answers from its local index. Without a core
  /// (the REST reader) there is nothing to search.
  fn search(&self, query: &ParsedQuery) -> SearchResults {
    self
      .chat
      .search_backend()
      .map_or_else(SearchResults::default, |real| real.search(query))
  }

  fn recent_mentions(&self) -> Vec<SearchHit> {
    self
      .chat
      .search_backend()
      .map_or_else(Vec::new, SearchBackend::recent_mentions)
  }

  fn saved_searches(&self) -> Vec<SavedSearch> {
    self
      .chat
      .search_backend()
      .map_or_else(Vec::new, SearchBackend::saved_searches)
  }

  fn save_search(&self, name: &str, query: &str) {
    if let Some(real) = self.chat.search_backend() {
      real.save_search(name, query);
    }
  }

  fn delete_saved_search(&self, id: u64) {
    if let Some(real) = self.chat.search_backend() {
      real.delete_saved_search(id);
    }
  }
}

impl<C: ChatBackend> CallBackend for Hybrid<C> {
  fn media_devices(&self) -> MediaDevices {
    self
      .maybe_calls
      .as_ref()
      .map_or_else(MediaDevices::default, RemoteCalls::devices)
  }

  fn call_participants(&self, conversation: ConversationId) -> Vec<Participant> {
    let Some(calls) = &self.maybe_calls else {
      return Vec::new();
    };
    let me = self.chat.me().id;
    calls
      .participants(conversation)
      .into_iter()
      .filter(|participant| participant.user != me)
      .collect()
  }

  fn has_calls(&self) -> bool {
    self.maybe_calls.is_some()
  }

  fn calls_unavailable_reason(&self) -> CallsUnavailableReason {
    self.calls_unavailable
  }

  fn effects_offer(&self) -> EffectsOffer {
    self
      .maybe_calls
      .as_ref()
      .map_or(EffectsOffer::Full, RemoteCalls::effects_offer)
  }

  fn call_join_failures(&self) -> u64 {
    self.maybe_calls.as_ref().map_or(0, RemoteCalls::join_failures)
  }

  fn is_call_awaiting_encryption(&self) -> bool {
    self
      .maybe_calls
      .as_ref()
      .is_some_and(RemoteCalls::is_awaiting_encryption)
  }

  fn has_pending_call_actions(&self) -> bool {
    self
      .maybe_calls
      .as_ref()
      .is_some_and(RemoteCalls::has_pending_actions)
  }

  fn call_video_tracks(&self) -> Vec<RemoteVideoTrack> {
    self
      .maybe_calls
      .as_ref()
      .map_or_else(Vec::new, RemoteCalls::video_tracks)
  }

  fn fetch_call_video_stats(&self, done: Box<dyn FnOnce(Option<VideoStatsJson>)>) {
    match &self.maybe_calls {
      Some(calls) => calls.fetch_video_stats(done),
      None => done(None),
    }
  }

  fn huddle(&self, conversation: ConversationId) -> Option<HuddleInfo> {
    self
      .maybe_calls
      .as_ref()
      .and_then(|calls| calls.huddle(conversation))
  }

  fn active_call(&self) -> Option<ActiveCall> {
    self.maybe_calls.as_ref().and_then(RemoteCalls::active)
  }

  fn call_end_reason(&self) -> Option<CallEndReason> {
    self.maybe_calls.as_ref().and_then(RemoteCalls::end_reason)
  }

  fn can_record_calls(&self) -> bool {
    self.maybe_calls.as_ref().is_some_and(RemoteCalls::can_record)
  }

  fn call_recording_take(&self) -> Option<teamcraft_client_api::calls::CallRecordingTake> {
    self.maybe_calls.as_ref().and_then(RemoteCalls::recording_take)
  }

  fn start_call_recording(&self, max_secs: u32, requires_consent: bool) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::StartRecording {
        max_secs,
        requires_consent,
      });
    }
  }

  fn set_call_recording_view(
    &self,
    layout: teamcraft_client_api::calls::CallLayout,
    maybe_label: Option<teamcraft_client_api::calls::RecordingLabel>,
  ) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetRecordingView { layout, maybe_label });
    }
  }

  fn start_call_recording_now(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::StartRecordingNow);
    }
  }

  fn answer_call_recording(&self, recorder: UserId, is_allowed: bool) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::AnswerRecording { recorder, is_allowed });
    }
  }

  fn stop_call_recording(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::StopRecording);
    }
  }

  fn discard_call_recording(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::DiscardRecording);
    }
  }

  fn caption_model(&self) -> Option<teamcraft_client_api::calls::CaptionModelState> {
    self.maybe_calls.as_ref().and_then(RemoteCalls::caption_model)
  }

  fn set_call_captions(&self, is_on: bool, language: teamcraft_client_api::calls::CaptionLanguage) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetCaptions { is_on, language });
    }
  }

  fn delete_caption_model(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::DeleteCaptionModel);
    }
  }

  fn incoming_calls(&self) -> Vec<IncomingCall> {
    self
      .maybe_calls
      .as_ref()
      .map_or_else(Vec::new, RemoteCalls::incoming)
  }

  fn join_call(&self, request: CallRequest, media: JoinMedia) {
    if let Some(calls) = &self.maybe_calls {
      calls.join(request, media);
    }
  }

  fn leave_call(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::Leave);
    }
  }

  fn decline_call(&self, conversation: ConversationId, call: teamcraft_proto::CallId) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::Decline { conversation });
    }
    if let Some(live) = &self.maybe_live {
      live.decline_call(conversation, call);
    }
  }

  fn set_call_muted(&self, is_muted: bool) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetMuted { is_muted });
    }
  }

  fn set_call_deafened(&self, is_deafened: bool) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetDeafened { is_deafened });
    }
  }

  fn move_call_here(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::MoveHere);
    }
  }

  fn send_call_reaction(&self, reaction: teamcraft_proto::CallReaction) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SendReaction { reaction });
    }
  }

  fn set_call_hand_raised(&self, is_raised: bool) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetHandRaised { is_raised });
    }
  }

  fn leave_call_everywhere(&self, conversation: ConversationId) {
    if let Some(live) = &self.maybe_live {
      live.leave_call_everywhere(conversation);
    }
  }

  fn select_microphone(&self, maybe_device: Option<String>) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SelectMicrophone { maybe_device });
    }
  }

  fn select_speakers(&self, maybe_device: Option<String>) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SelectSpeakers { maybe_device });
    }
  }

  fn refresh_media_devices(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::RefreshDevices);
    }
  }

  fn measure_link(&self, maybe_meeting: Option<teamcraft_proto::MeetingId>) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::MeasureLink { maybe_meeting });
    }
  }

  fn test_speakers(&self, maybe_device: Option<String>) {
    if let Some(calls) = &self.maybe_calls {
      calls.test_speakers(maybe_device);
    }
  }

  fn set_call_camera(&self, is_on: bool) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetCamera { is_on });
    }
  }

  fn select_camera(&self, maybe_device: Option<String>) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SelectCamera { maybe_device });
    }
  }

  fn camera_fallback(&self) -> Option<CameraFallback> {
    self.maybe_calls.as_ref().and_then(RemoteCalls::camera_fallback)
  }

  fn set_background_effect(&self, effect: BackgroundEffect) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetBackgroundEffect { effect });
    }
  }

  fn start_screen_share(
    &self,
    has_sound: bool,
    content_mode: ScreenContentMode,
    resolution: ScreenShareResolution,
  ) {
    if let Some(calls) = &self.maybe_calls {
      calls.start_screen_share(has_sound, content_mode, resolution);
    }
  }

  fn stop_screen_share(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::StopScreenShare);
    }
  }

  fn open_system_video_effects(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::OpenSystemVideoEffects);
    }
  }

  fn set_call_status_sounds(&self, sounds: CallStatusSounds) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetStatusSounds { sounds });
    }
  }

  fn set_call_presence_sounds(&self, sounds: teamcraft_client_api::calls::CallPresenceSounds) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetPresenceSounds { sounds });
    }
  }

  fn call_lobby_waiting(&self) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::LobbyWaiting);
    }
  }

  fn set_call_ringback(&self, tone: RingbackTone) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetRingback { tone });
    }
  }

  fn set_call_direct_connections(&self, is_allowed: bool) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetDirectConnections { is_allowed });
    }
  }

  fn set_camera_quality(&self, quality: VideoQuality) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetCameraQuality { quality });
    }
  }

  fn set_video_quality(&self, stream_id: teamcraft_proto::MediaStreamId, quality: VideoQuality) {
    if let Some(calls) = &self.maybe_calls {
      calls.act(CallAction::SetVideoQuality { stream_id, quality });
    }
  }

  fn set_call_preview(&self, preview: CallPreview) {
    if let Some(calls) = &self.maybe_calls {
      calls.set_preview(preview);
    }
  }

  fn call_preview_camera(&self) -> PreviewCamera {
    self
      .maybe_calls
      .as_ref()
      .map_or(PreviewCamera::Off, RemoteCalls::preview_camera)
  }

  fn call_preview_level(&self) -> f32 {
    self.maybe_calls.as_ref().map_or(0.0, RemoteCalls::preview_level)
  }

  fn watch_call_level(&self, is_watching: bool) {
    if let Some(calls) = &self.maybe_calls {
      calls.watch_call_level(is_watching);
    }
  }
}

/// The guest build (#2571): no console, as the app's is without one (a guest is never an admin).
#[cfg(not(feature = "member"))]
impl<C: ChatBackend> AdminBackend for Hybrid<C> {
  fn my_role(&self) -> Role {
    self.role.clone()
  }

  fn admin_channels(&self) -> Vec<AdminChannel> {
    Vec::new()
  }

  fn admin_users(&self) -> Vec<AdminUser> {
    Vec::new()
  }

  fn workspace_policy(&self) -> (u64, WorkspacePolicy) {
    (0, WorkspacePolicy::default())
  }

  fn set_workspace_policy(&self, _policy: WorkspacePolicy) {}

  fn set_channel_retention(&self, _channel: ConversationId, _own: RetentionOverride) {}

  fn remove_device(&self, _user: UserId, _device: DeviceId) {}

  fn set_user_active(&self, _user: UserId, _is_active: bool) {}

  fn remove_user_from_chats(&self, _user: UserId) {}

  fn admin_join_channel(&self, _channel: ConversationId) -> SelfJoinOutcome {
    SelfJoinOutcome::Disabled
  }

  fn audit_log(&self) -> Vec<AuditEntry> {
    Vec::new()
  }
}

#[cfg(feature = "member")]
impl<C: ChatBackend> AdminBackend for Hybrid<C> {
  fn my_role(&self) -> Role {
    self.role.clone()
  }

  fn admin_channels(&self) -> Vec<AdminChannel> {
    match &self.maybe_admin {
      Some(admin) => admin.channels(),
      None => Vec::new(),
    }
  }

  fn admin_users(&self) -> Vec<AdminUser> {
    match &self.maybe_admin {
      Some(admin) => admin.users(),
      None => Vec::new(),
    }
  }

  fn workspace_policy(&self) -> (u64, WorkspacePolicy) {
    match &self.maybe_admin {
      Some(admin) => (admin.policy_version(), admin.policy()),
      None => (0, WorkspacePolicy::default()),
    }
  }

  fn set_workspace_policy(&self, policy: WorkspacePolicy) {
    let Some(admin) = &self.maybe_admin else {
      return;
    };
    // The editor started from what the server showed; the core signs only if that is also what it
    // verified itself (a compromised server could show altered fields).
    self
      .chat
      .publish_policy(admin.policy(), policy, Vec::new(), Vec::new());
    admin.queue_refresh_after_publish();
  }

  fn admin_spaces(&self) -> Vec<AdminSpace> {
    match &self.maybe_admin {
      Some(admin) => admin.spaces(),
      None => Vec::new(),
    }
  }

  fn admin_load(&self) -> AdminLoad {
    self
      .maybe_admin
      .as_ref()
      .map_or(AdminLoad::Loaded, AdminLive::list_load)
  }

  fn change_admin_space(&self, space: SpaceId, changes: AdminSpaceChanges) {
    if let Some(admin) = &self.maybe_admin {
      admin.change_space(space, changes);
    }
  }

  fn permission_scheme(&self, maybe_space: Option<SpaceId>) -> PermissionSchemeResponse {
    match &self.maybe_admin {
      Some(admin) => admin.permission_scheme(maybe_space),
      None => PermissionSchemeResponse { roles: Vec::new() },
    }
  }

  fn change_permissions(&self, maybe_space: Option<SpaceId>, changes: Vec<SchemeChange>) {
    if let Some(admin) = &self.maybe_admin {
      admin.change_permissions(maybe_space, changes);
    }
  }

  fn channel_moderation(&self, channel: ConversationId) -> ChannelModeration {
    match &self.maybe_admin {
      Some(admin) => admin.channel_moderation(channel),
      None => ChannelModeration::default(),
    }
  }

  fn set_channel_moderation(&self, channel: ConversationId, moderation: ChannelModeration) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_channel_moderation(channel, moderation);
    }
  }

  fn channel_member_candidates(&self, channel: ConversationId) -> Vec<UserId> {
    match &self.maybe_admin {
      Some(admin) => admin.channel_member_candidates(channel),
      None => Vec::new(),
    }
  }

  fn assign_channel_owner(&self, channel: ConversationId, user: UserId) {
    if let Some(admin) = &self.maybe_admin {
      admin.assign_channel_owner(channel, user);
    }
  }

  fn announcement(&self) -> Option<AnnouncementResponse> {
    match &self.maybe_admin {
      Some(admin) => admin.announcement(),
      None => None,
    }
  }

  fn set_announcement(&self, announcement: SetAnnouncementRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_announcement(announcement);
    }
  }

  fn clear_announcement(&self) {
    if let Some(admin) = &self.maybe_admin {
      admin.clear_announcement();
    }
  }

  fn health_status(&self) -> Option<AdminHealthResponse> {
    self.maybe_admin.as_ref().and_then(AdminLive::health)
  }

  fn health_alert_count(&self) -> usize {
    self.maybe_admin.as_ref().map_or(0, AdminLive::open_alert_count)
  }

  fn oidc_sync_status(&self) -> Option<AdminOidcSyncResponse> {
    self.maybe_admin.as_ref().and_then(AdminLive::oidc_sync)
  }

  fn oidc_sync_preview(&self) -> Option<AdminOidcSyncPreviewResponse> {
    self.maybe_admin.as_ref().and_then(AdminLive::oidc_sync_preview)
  }

  fn run_oidc_sync_preview(&self) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.run_oidc_sync_preview();
    }
  }

  fn confirm_oidc_sync_brake(&self, revision: i64) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.confirm_oidc_sync_brake(revision);
    }
  }

  fn provider_event_hook(&self) -> Option<teamcraft_proto::ProviderEventHookResponse> {
    self.maybe_admin.as_ref().and_then(AdminLive::provider_event_hook)
  }

  fn create_provider_event_secret(&self) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.create_provider_event_secret();
    }
  }

  fn delete_provider_event_hook(&self) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.delete_provider_event_hook();
    }
  }

  fn revealed_provider_event_secret(&self) -> Option<teamcraft_proto::WebhookSecretText> {
    self
      .maybe_admin
      .as_ref()
      .and_then(AdminLive::revealed_provider_event_secret)
  }

  fn dismiss_provider_event_secret(&self) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.dismiss_provider_event_secret();
    }
  }

  fn scim_clients(&self) -> Option<teamcraft_proto::ScimClientsResponse> {
    self.maybe_admin.as_ref().and_then(AdminLive::scim_clients)
  }

  fn create_scim_client(&self, request: teamcraft_proto::CreateScimClientRequest) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.create_scim_client(request);
    }
  }

  fn rotate_scim_client_token(&self, id: teamcraft_proto::ScimClientId) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.rotate_scim_client_token(id);
    }
  }

  fn delete_scim_client(&self, id: teamcraft_proto::ScimClientId) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.delete_scim_client(id);
    }
  }

  fn admin_team_calendars(&self, space: SpaceId) -> Option<teamcraft_proto::TeamCalendarsResponse> {
    self
      .maybe_admin
      .as_ref()
      .and_then(|admin| admin.team_calendars(space))
  }

  fn admin_set_team_calendar_archived(
    &self,
    calendar: teamcraft_proto::CalendarId,
    expected_version: u64,
    is_archived: bool,
  ) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_team_calendar_archived(calendar, expected_version, is_archived);
    }
  }

  fn admin_delete_team_calendar(&self, calendar: teamcraft_proto::CalendarId) {
    if let Some(admin) = &self.maybe_admin {
      admin.delete_team_calendar(calendar);
    }
  }

  fn admin_user_calendar_access(&self, user: UserId) -> Option<teamcraft_proto::ListCalendarAccessResponse> {
    self
      .maybe_admin
      .as_ref()
      .and_then(|admin| admin.user_calendar_access(user))
  }

  fn admin_revoke_user_calendar_access(&self, user: UserId, access: teamcraft_proto::CalendarAccessId) {
    if let Some(admin) = &self.maybe_admin {
      admin.revoke_user_calendar_access(user, access);
    }
  }

  fn admin_left_behind_meetings(&self) -> Option<teamcraft_proto::LeaverMeetingsResponse> {
    self
      .maybe_admin
      .as_ref()
      .and_then(AdminLive::left_behind_meetings)
  }

  fn admin_cancel_left_behind_meeting(&self, meeting: teamcraft_proto::MeetingId) {
    if let Some(admin) = &self.maybe_admin {
      admin.cancel_left_behind_meeting(meeting);
    }
  }

  fn revealed_scim_token(
    &self,
  ) -> Option<(teamcraft_proto::ScimClientId, teamcraft_proto::WebhookSecretText)> {
    self.maybe_admin.as_ref().and_then(AdminLive::revealed_scim_token)
  }

  fn dismiss_scim_token(&self) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.dismiss_scim_token();
    }
  }

  fn instance_status(&self) -> Option<AdminInstanceResponse> {
    match &self.maybe_admin {
      Some(admin) => admin.instance(),
      None => None,
    }
  }

  fn audit_filter(&self) -> AuditFilter {
    match &self.maybe_admin {
      Some(admin) => admin.audit_filter(),
      None => AuditFilter::default(),
    }
  }

  fn admin_guests(&self) -> teamcraft_proto::ListAdminGuestsResponse {
    match &self.maybe_admin {
      Some(admin) => admin.guests(),
      None => teamcraft_proto::ListAdminGuestsResponse::default(),
    }
  }

  fn set_admin_guest_query(&self, query: teamcraft_proto::ListAdminGuestsQuery) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_guest_query(query);
    }
  }

  fn guest_sponsorships(
    &self,
    maybe_sponsor: Option<UserId>,
  ) -> Option<Result<teamcraft_proto::ListGuestSponsorshipsResponse, String>> {
    match &self.maybe_admin {
      Some(admin) => admin.guest_sponsorships(maybe_sponsor),
      None => Some(Ok(teamcraft_proto::ListGuestSponsorshipsResponse::default())),
    }
  }

  fn sponsor_candidates(
    &self,
    space: SpaceId,
  ) -> Option<Result<teamcraft_proto::ListSponsorCandidatesResponse, String>> {
    match &self.maybe_admin {
      Some(admin) => admin.sponsor_candidates(space),
      None => Some(Ok(teamcraft_proto::ListSponsorCandidatesResponse::default())),
    }
  }

  fn forget_guest_sponsorships(&self, maybe_sponsor: Option<UserId>) {
    if let Some(admin) = &self.maybe_admin {
      admin.forget_guest_sponsorships(maybe_sponsor);
    }
  }

  fn hand_over_guests(
    &self,
    handovers: Vec<(SpaceId, teamcraft_proto::HandOverGuestsRequest)>,
    maybe_deactivate: Option<UserId>,
  ) {
    if let Some(admin) = &self.maybe_admin {
      admin.hand_over_guests(handovers, maybe_deactivate);
    }
  }

  fn admin_extend_guests(&self, guests: Vec<(SpaceId, UserId, i64)>) {
    if let Some(admin) = &self.maybe_admin {
      admin.extend_guests(guests);
    }
  }

  fn admin_remove_guests(&self, guests: Vec<(SpaceId, UserId)>) {
    if let Some(admin) = &self.maybe_admin {
      admin.remove_guests(guests);
    }
  }

  fn admin_set_channel_archived(&self, channel: ConversationId, is_archived: bool) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_channel_archived(channel, is_archived);
    }
  }

  fn admin_snooze_channel(&self, channel: ConversationId) {
    if let Some(admin) = &self.maybe_admin {
      admin.snooze_channel(channel);
    }
  }

  fn set_audit_filter(&self, filter: AuditFilter) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_audit_filter(filter);
    }
  }

  fn set_channel_retention(&self, channel: ConversationId, own: RetentionOverride) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_channel_retention(channel, own);
    }
  }

  fn remove_device(&self, user: UserId, device: DeviceId) {
    if let Some(admin) = &self.maybe_admin {
      admin.remove_device(user, device);
    }
  }

  fn set_user_active(&self, user: UserId, is_active: bool) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_user_active(user, is_active);
    }
  }

  fn remove_user_from_chats(&self, user: UserId) {
    // Signed by this client, never the server's removal alone (security review A8).
    if self.can_remove_from_chats() {
      self.chat.admin_remove_from_all_chats(user);
      if let Some(admin) = &self.maybe_admin {
        admin.queue_refresh_after_publish();
      }
    }
  }

  fn can_remove_from_chats(&self) -> bool {
    self.chat.can_sign_workspace()
  }

  fn delete_user(&self, user: UserId, decisions: Vec<teamcraft_proto::LastAdminDecision>) {
    // The signed removals come first, in the client (security review A8).
    if self.can_remove_from_chats() {
      self.chat.admin_delete_user(user, decisions);
      if let Some(admin) = &self.maybe_admin {
        admin.queue_refresh_after_publish();
      }
    }
  }

  fn last_admin_channels(
    &self,
    user: UserId,
  ) -> Option<Result<Vec<teamcraft_proto::LastAdminChannel>, String>> {
    match &self.maybe_admin {
      Some(admin) => admin.last_admin_channels(user),
      None => Some(Ok(Vec::new())),
    }
  }

  fn forget_last_admin_channels(&self, user: UserId) {
    if let Some(admin) = &self.maybe_admin {
      admin.forget_last_admin_channels(user);
    }
  }

  fn remove_group_leftover(&self, conversation: ConversationId, user: UserId) {
    if self.can_remove_from_chats() {
      self.chat.admin_remove_group_leftover(conversation, user);
    }
  }

  fn admin_org_recovery(&self) -> Option<OrgRecoveryOverview> {
    self.chat.org_recovery_overview()
  }

  fn admin_org_recovery_step(&self, step: OrgRecoveryStep) {
    self.chat.org_recovery_step(step);
  }

  fn admin_identity_resets(&self) -> IdentityResetOverview {
    self.chat.identity_reset_overview()
  }

  fn admin_identity_reset_step(&self, step: IdentityResetStep) {
    self.chat.identity_reset_step(step);
  }

  fn admin_join_channel(&self, channel: ConversationId) -> SelfJoinOutcome {
    let Some(admin) = &self.maybe_admin else {
      return SelfJoinOutcome::Disabled;
    };
    match admin.policy().admin_self_join {
      teamcraft_proto::AdminSelfJoin::Visible => {
        self.chat.admin_add_self(channel);
        SelfJoinOutcome::Adding
      },
      // The channel's owners decide (admin.md §2.4).
      teamcraft_proto::AdminSelfJoin::OwnerApproval => {
        self.chat.request_admin_join(channel);
        SelfJoinOutcome::ApprovalRequested
      },
      teamcraft_proto::AdminSelfJoin::Disabled | teamcraft_proto::AdminSelfJoin::Unknown(_) => {
        SelfJoinOutcome::Disabled
      },
    }
  }

  fn audit_log(&self) -> Vec<AuditEntry> {
    match &self.maybe_admin {
      Some(admin) => admin.audit(),
      None => Vec::new(),
    }
  }

  fn admin_refresh(&self) {
    if let Some(admin) = &self.maybe_admin {
      admin.queue_refresh();
    }
  }

  fn admin_refresh_section(&self, section: AdminSection) {
    if let Some(admin) = &self.maybe_admin {
      admin.queue_refresh_section(section);
    }
  }

  fn admin_load_devices(&self, user: UserId) {
    if let Some(admin) = &self.maybe_admin {
      admin.load_devices(user);
    }
  }

  fn admin_channel_query(&self) -> teamcraft_client_api::admin::AdminChannelQuery {
    self
      .maybe_admin
      .as_ref()
      .map(AdminLive::channel_query)
      .unwrap_or_default()
  }

  fn admin_set_channel_query(&self, query: teamcraft_client_api::admin::AdminChannelQuery) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_channel_query(query);
    }
  }

  fn admin_channels_have_more(&self) -> bool {
    self
      .maybe_admin
      .as_ref()
      .is_some_and(AdminLive::channels_have_more)
  }

  fn admin_load_more_channels(&self) {
    if let Some(admin) = &self.maybe_admin {
      admin.load_more_channels();
    }
  }

  fn admin_is_loading_more(&self) -> bool {
    self.maybe_admin.as_ref().is_some_and(AdminLive::is_loading_more)
  }

  fn admin_user_query(&self) -> teamcraft_client_api::admin::AdminUserQuery {
    self
      .maybe_admin
      .as_ref()
      .map(AdminLive::user_query)
      .unwrap_or_default()
  }

  fn admin_set_user_query(&self, query: teamcraft_client_api::admin::AdminUserQuery) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_user_query(query);
    }
  }

  fn admin_users_have_more(&self) -> bool {
    self.maybe_admin.as_ref().is_some_and(AdminLive::users_have_more)
  }

  fn admin_find(&self, text: String) {
    if let Some(admin) = &self.maybe_admin {
      admin.find(text);
    }
  }

  fn admin_found(&self) -> teamcraft_client_api::admin::AdminFound {
    self
      .maybe_admin
      .as_ref()
      .map(AdminLive::found)
      .unwrap_or_default()
  }

  fn admin_load_more_users(&self) {
    if let Some(admin) = &self.maybe_admin {
      admin.load_more_users();
    }
  }

  fn admin_known_users(&self) -> Vec<AdminUser> {
    match &self.maybe_admin {
      Some(admin) => admin.known_users(),
      None => Vec::new(),
    }
  }

  fn admin_resolve_references(&self, channels: Vec<ConversationId>, users: Vec<UserId>) {
    if let Some(admin) = &self.maybe_admin {
      admin.resolve_references(channels, users);
    }
  }

  fn admin_referenced_channels(&self) -> Vec<AdminChannel> {
    match &self.maybe_admin {
      Some(admin) => admin.referenced_channels(),
      None => Vec::new(),
    }
  }

  fn policy_edit_blocker(&self) -> Option<PolicyBlocker> {
    self.maybe_admin.as_ref()?;
    if self.role != Role::Owner {
      return Some(PolicyBlocker::NotOwner);
    }
    (!self.chat.can_sign_workspace()).then_some(PolicyBlocker::NoSigningKeys)
  }

  fn admin_owner_roster(&self) -> Option<teamcraft_client_api::admin::OwnerRosterStatus> {
    self.maybe_admin.as_ref()?;
    self.chat.owner_roster()
  }

  fn admin_role_holders(&self) -> (Vec<UserId>, Vec<UserId>) {
    match &self.maybe_admin {
      Some(admin) => admin.roster_candidates(),
      None => (Vec::new(), Vec::new()),
    }
  }

  fn admin_identity_keys(&self) -> teamcraft_client_api::remote::SecuritySnapshot {
    self.chat.security_keys()
  }

  fn admin_publish_roster(&self, base_version: u64, members: Vec<teamcraft_client_api::admin::RosterEntry>) {
    // The form is read-only otherwise; the core refuses a non-owner as well.
    if self.policy_edit_blocker().is_some() {
      return;
    }
    let Some(admin) = &self.maybe_admin else {
      return;
    };
    self.chat.publish_roster(base_version, members);
    admin.queue_refresh_after_publish();
  }

  fn admin_forget_provider_account(&self, user: UserId) {
    // Like the roster editor: an owner's action, refused by the core for anybody else as well.
    if self.policy_edit_blocker().is_some() {
      return;
    }
    let Some(admin) = &self.maybe_admin else {
      return;
    };
    self.chat.forget_provider_account(user);
    admin.queue_refresh_after_publish();
  }

  fn admin_brands(&self) -> Option<AdminBrandsResponse> {
    self.maybe_admin.as_ref().and_then(|admin| admin.brands())
  }

  fn create_brand(&self, request: CreateBrandRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.create_brand(request);
    }
  }

  fn update_brand(&self, id: String, request: UpdateBrandRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.update_brand(&id, request);
    }
  }

  fn delete_brand(&self, id: String) {
    if let Some(admin) = &self.maybe_admin {
      admin.delete_brand(&id);
    }
  }

  fn take_over_brand(&self, id: String) {
    if let Some(admin) = &self.maybe_admin {
      admin.take_over_brand(&id);
    }
  }

  fn brand_asset_preview(&self, id: &str, slot: &BrandAssetSlot) -> Option<String> {
    self
      .maybe_admin
      .as_ref()
      .and_then(|admin| admin.brand_asset_preview(id, slot))
  }

  fn upload_brand_asset(&self, id: String, slot: BrandAssetSlot, bytes: Vec<u8>, content_type: String) {
    if let Some(admin) = &self.maybe_admin {
      admin.upload_brand_asset(&id, &slot, bytes, content_type);
    }
  }

  fn delete_brand_asset(&self, id: String, slot: BrandAssetSlot) {
    if let Some(admin) = &self.maybe_admin {
      admin.delete_brand_asset(&id, &slot);
    }
  }

  fn save_brand_mail_server(&self, id: String, request: teamcraft_proto::UpdateBrandMailServerRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.save_brand_mail_server(&id, &request);
    }
  }

  fn remove_brand_mail_server(&self, id: String) {
    if let Some(admin) = &self.maybe_admin {
      admin.remove_brand_mail_server(&id);
    }
  }

  fn send_brand_test_mail(&self, id: String, request: SendTestMailRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.send_brand_test_mail(&id, request);
    }
  }

  fn mail_settings(&self) -> Option<AdminMailSettingsResponse> {
    self.maybe_admin.as_ref().and_then(|admin| admin.mail_settings())
  }

  fn notetaker_settings(&self) -> Option<teamcraft_proto::AdminNotetakerResponse> {
    self
      .maybe_admin
      .as_ref()
      .and_then(|admin| admin.notetaker_settings())
  }

  fn set_notetaker_key(&self, key: teamcraft_proto::SecretUpdate) {
    if let Some(admin) = &self.maybe_admin {
      admin.set_notetaker_key(key);
    }
  }

  fn save_mail_settings(&self, request: UpdateMailSettingsRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.save_mail_settings(request);
    }
  }

  fn reset_mail_settings(&self) {
    if let Some(admin) = &self.maybe_admin {
      admin.reset_mail_settings();
    }
  }

  fn send_test_mail(&self, request: SendTestMailRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.send_test_mail(request);
    }
  }

  fn admin_webhooks(&self) -> Option<teamcraft_proto::AdminWebhooksResponse> {
    self.maybe_admin.as_ref().and_then(|admin| admin.admin_webhooks())
  }

  fn create_webhook(&self, request: teamcraft_proto::CreateWebhookRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.create_webhook(request);
    }
  }

  fn update_webhook(&self, id: teamcraft_proto::WebhookId, request: teamcraft_proto::UpdateWebhookRequest) {
    if let Some(admin) = &self.maybe_admin {
      admin.update_webhook(id, request);
    }
  }

  fn delete_webhook(&self, id: teamcraft_proto::WebhookId) {
    if let Some(admin) = &self.maybe_admin {
      admin.delete_webhook(id);
    }
  }

  fn rotate_webhook_secret(&self, id: teamcraft_proto::WebhookId) {
    if let Some(admin) = &self.maybe_admin {
      admin.rotate_webhook_secret(id);
    }
  }

  fn test_webhook(&self, id: teamcraft_proto::WebhookId) {
    if let Some(admin) = &self.maybe_admin {
      admin.test_webhook(id);
    }
  }

  fn webhook_deliveries(
    &self,
    id: teamcraft_proto::WebhookId,
  ) -> Option<teamcraft_proto::WebhookDeliveriesResponse> {
    self
      .maybe_admin
      .as_ref()
      .and_then(|admin| admin.webhook_deliveries(id))
  }

  fn revealed_webhook_secret(
    &self,
  ) -> Option<(teamcraft_proto::WebhookId, teamcraft_proto::WebhookSecretText)> {
    self
      .maybe_admin
      .as_ref()
      .and_then(|admin| admin.revealed_webhook_secret())
  }

  fn dismiss_webhook_secret(&self) {
    if let Some(admin) = &self.maybe_admin {
      admin.dismiss_webhook_secret();
    }
  }

  fn last_settings_test(&self) -> Option<(SettingsTestKind, SettingsTestResponse)> {
    self
      .maybe_admin
      .as_ref()
      .and_then(|admin| admin.last_settings_test())
  }

  fn runtime_settings(&self) -> Option<RuntimeSettingsResponse> {
    self
      .maybe_admin
      .as_ref()
      .and_then(|admin| admin.runtime_settings())
  }

  fn save_runtime_settings(&self, section: RuntimeSettingsSection) {
    if let Some(admin) = &self.maybe_admin {
      admin.save_runtime_settings(section);
    }
  }
  fn group_mappings(&self) -> Option<teamcraft_proto::GroupMappingsResponse> {
    self.maybe_admin.as_ref().and_then(AdminLive::group_mappings)
  }

  fn save_group_mappings(&self, rules: Vec<teamcraft_proto::GroupMappingRule>) {
    if let Some(admin) = self.maybe_admin.as_ref() {
      admin.save_group_mappings(rules);
    }
  }

  fn reset_runtime_settings(&self, key: RuntimeSettingsKey) {
    if let Some(admin) = &self.maybe_admin {
      admin.reset_runtime_settings(key);
    }
  }

  fn admin_error(&self) -> Option<String> {
    self
      .maybe_admin
      .as_ref()
      .and_then(AdminLive::maybe_error)
      .or_else(|| self.chat.last_action_error())
  }

  fn admin_writes_done(&self) -> u64 {
    self.maybe_admin.as_ref().map_or(0, AdminLive::writes_done)
  }
}

impl<C: ChatBackend> SecurityBackend for Hybrid<C> {
  fn my_devices(&self) -> Vec<DeviceInfo> {
    self.chat.own_devices()
  }

  fn remove_my_device(&self, device: DeviceId) {
    self.chat.revoke_own_device(device);
  }

  fn refresh_my_devices(&self) {
    self.chat.refresh_own_devices();
  }

  fn rename_my_device(&self, device: DeviceId, name: String) {
    self.chat.rename_own_device(device, name);
  }

  fn test_push_my_device(&self, device: DeviceId) {
    self.chat.test_push_own_device(device);
  }

  /// `None` while the core has not reported it (or there is no core).
  fn key_backup(&self) -> Option<teamcraft_client_api::security::KeyBackupState> {
    self.chat.security_keys().maybe_backup
  }

  fn key_change(&self, conversation: ConversationId) -> Option<KeyChange> {
    let keys = self.chat.security_keys();
    let members = self.chat.conversation(conversation)?.member_ids;
    keys.contacts.into_iter().find_map(|contact| {
      let new_fingerprint = contact.maybe_new_fingerprint?;
      members.contains(&contact.user).then_some(KeyChange {
        user: contact.user,
        conversation,
        old_fingerprint: contact.fingerprint,
        new_fingerprint,
        // The core does not record when the server first showed the new key.
        changed_at: 0,
      })
    })
  }

  fn acknowledge_key_change(&self, shown: &KeyChange) {
    self
      .chat
      .accept_key_change(shown.user, shown.new_fingerprint.clone());
  }

  /// Empty while the core has not reported its keys (or there is no core).
  fn my_identity_fingerprint(&self) -> String {
    self.chat.security_keys().my_fingerprint
  }

  fn contact_verification(&self, user: UserId) -> crate::security::ContactVerification {
    let keys = self.chat.security_keys();
    // No pinned key for this person yet: nothing to compare.
    let Some(contact) = keys.contacts.iter().find(|contact| contact.user == user) else {
      return crate::security::ContactVerification::default();
    };
    crate::security::ContactVerification {
      safety_number: crate::security::safety_number(&keys.my_fingerprint, &contact.fingerprint),
      is_verified: load_string(&verified_key(user)).as_deref() == Some(contact.fingerprint.as_str()),
      is_attested: contact.is_attested,
    }
  }

  fn set_contact_verified(&self, user: UserId, is_verified: bool) {
    let keys = self.chat.security_keys();
    // Without a pinned key there is nothing the mark could name.
    if let Some(contact) = keys.contacts.iter().find(|contact| contact.user == user) {
      // The mark names the fingerprint it was made for, so a changed key is never shown as verified.
      store_string(
        &verified_key(user),
        if is_verified { &contact.fingerprint } else { "" },
      );
    }
  }
}

fn verified_key(user: UserId) -> String {
  format!("teamcraft.verified.{user}")
}

#[cfg(test)]
mod tests {
  use std::cell::RefCell;

  use teamcraft_client_api::calls::OrgBackgroundInfo;
  use teamcraft_client_api::model::{GapEdge, HistoryGap, OlderHistory, id_from_raw};

  use super::*;
  use crate::mock::MockBackend;

  /// Jump to date and the holes it leaves reach the chat backend: web and desktop only find what
  /// the core reads from the server through them (#1156).
  #[test]
  fn history_requests_reach_the_chat() {
    let hybrid = Hybrid {
      chat: Rc::new(Recorder::default()),
      role: Role::Member,
      maybe_live: None,
      maybe_admin: None,
      maybe_calls: None,
      calls_unavailable: CallsUnavailableReason::NotInThisApp,
    };
    let conversation = id_from_raw(7);

    hybrid.request_history_at(conversation, 1_000);
    assert!(hybrid.is_history_loaded(conversation, 1_000));
    assert!(!hybrid.is_history_loaded(conversation, 2_000));
    let gaps = hybrid.history_gaps(conversation);
    assert_eq!(gaps, vec![Recorder::gap()]);
    hybrid.fill_history_gap(conversation, gaps[0], GapEdge::Newer);

    assert_eq!(
      *hybrid.chat.calls.borrow(),
      ["history at 1000", "fill after 5 from Newer"]
    );
  }

  /// The newest message's time orders Home's direct messages and tells the notifier which
  /// conversations to look at (#1708); the default of the trait knew none.
  #[test]
  fn the_newest_message_time_comes_from_the_chat() {
    let hybrid = Hybrid {
      chat: Rc::new(Recorder::default()),
      role: Role::Member,
      maybe_live: None,
      maybe_admin: None,
      maybe_calls: None,
      calls_unavailable: CallsUnavailableReason::NotInThisApp,
    };

    assert_eq!(hybrid.last_activity(id_from_raw(7)), Some(1_234));
    assert_eq!(hybrid.last_activity(id_from_raw(8)), None);
  }

  /// The default fetched every file of the message (#2832).
  #[test]
  fn saving_one_file_of_an_album_asks_for_that_file_only() {
    let hybrid = Hybrid::over_chat(Rc::new(Recorder::default()));

    hybrid.download_attachment(id_from_raw(7), id_from_raw(70), "2");

    assert_eq!(*hybrid.chat.calls.borrow(), ["download file 2 of 70"]);
  }

  /// The console's page showed no pictures and saved the rule with an empty order (#2832).
  #[test]
  fn the_organizations_backgrounds_come_from_the_chat() {
    let hybrid = Hybrid::over_chat(Rc::new(Recorder::default()));

    assert_eq!(hybrid.org_backgrounds(), Recorder::backgrounds());
  }

  /// The chat reads both lists in one pass; the trait's defaults go through every space (#2832).
  #[test]
  fn the_lists_over_all_spaces_are_the_chats_own() {
    let hybrid = Hybrid::over_chat(Rc::new(Recorder::default()));

    hybrid.favorite_channels();
    hybrid.listed_conversations();

    assert_eq!(
      *hybrid.chat.calls.borrow(),
      ["favorite channels", "listed conversations"]
    );
  }

  /// A chat that notes some requests and answers the rest from the mock.
  struct Recorder {
    inner: MockBackend,
    calls: RefCell<Vec<String>>,
  }

  impl Recorder {
    fn gap() -> HistoryGap {
      HistoryGap {
        after: id_from_raw(5),
        index: 3,
        status: OlderHistory::Available,
      }
    }

    fn backgrounds() -> OrgBackgrounds {
      OrgBackgrounds {
        images: vec![OrgBackgroundInfo {
          id: id_from_raw(3),
          name: "Office".to_owned(),
        }],
        ..OrgBackgrounds::default()
      }
    }
  }

  impl Default for Recorder {
    fn default() -> Self {
      Self {
        inner: MockBackend::new(0),
        calls: RefCell::default(),
      }
    }
  }

  impl ChatBackend for Recorder {
    fn favorite_channels(&self) -> Vec<Conversation> {
      self.calls.borrow_mut().push("favorite channels".to_owned());
      Vec::new()
    }

    fn listed_conversations(&self) -> Vec<Conversation> {
      self.calls.borrow_mut().push("listed conversations".to_owned());
      Vec::new()
    }

    fn org_backgrounds(&self) -> OrgBackgrounds {
      Self::backgrounds()
    }

    fn download_attachment(&self, _conversation: ConversationId, message: MessageId, file_id: &str) {
      self
        .calls
        .borrow_mut()
        .push(format!("download file {file_id} of {message}"));
    }

    fn request_history_at(&self, _conversation: ConversationId, at: i64) {
      self.calls.borrow_mut().push(format!("history at {at}"));
    }

    fn is_history_loaded(&self, _conversation: ConversationId, at: i64) -> bool {
      at == 1_000
    }

    fn last_activity(&self, conversation: ConversationId) -> Option<TimestampMs> {
      (conversation == id_from_raw(7)).then_some(1_234)
    }

    fn history_gaps(&self, _conversation: ConversationId) -> Vec<HistoryGap> {
      vec![Self::gap()]
    }

    fn fill_history_gap(&self, _conversation: ConversationId, gap: HistoryGap, edge: GapEdge) {
      self
        .calls
        .borrow_mut()
        .push(format!("fill after {} from {edge:?}", gap.after));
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

    fn message_count(&self, conversation: ConversationId) -> usize {
      self.inner.message_count(conversation)
    }

    fn messages(&self, conversation: ConversationId, start: usize, len: usize) -> Vec<Message> {
      self.inner.messages(conversation, start, len)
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
