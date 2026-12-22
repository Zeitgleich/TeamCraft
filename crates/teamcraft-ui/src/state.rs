//! Shared application state, provided through Leptos context.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use leptos::prelude::*;

use crate::activity_place::ActivityFilter;
use crate::admin::AdminSection;
use crate::attention_totals::AttentionCache;
use crate::audio_player::AudioPlayer;
use crate::backend::Backend;
use crate::calls::{CallRequest, CallState};
use crate::lightbox::MediaKey;
use crate::model::{
  Conversation, ConversationId, FeedPosition, MessageId, PresenceStatus, SpaceId, ThreadId, TimestampMs,
  User, UserId, id_from_raw,
};
use crate::navigation::{Step, divider_index, next_unread};
use crate::prefs::{DmSort, ListGrouping, SidebarLayout, SidebarSort};
use crate::reactive::get_if_observed;
use crate::route::{HistoryReach, Route};
use crate::sections::{
  FavoritesOrder, HomeFilter, ListOptions, apply_favorite_order, attention_input, build_direct, build_list,
  build_sections_by, is_listed_in_chats, row_attention,
};
use crate::security::DeviceApproval;
use crate::settings::{LastOpenPlace, Settings, last_open, remember_last_open};
use crate::toast_timer::{Hold, ToastClock};
use crate::unread_divider::{DividerEvent, next_divider};
use crate::viewport::{CompactDepth, CompactPane, Layout, current_layout};
use teamcraft_client_api::actions::{NewChannel, NewSpace, PermalinkTarget};
use teamcraft_client_api::failure::{CallFailure, FailureKind};
use teamcraft_client_api::files_query::{FileKind, FileScope};
use teamcraft_core::attention::{AttentionTotals, ListAttention, RowAttention};
use teamcraft_proto::{CanvasPageId, MeetingId, Role};

/// How many of the newest messages are searched for the first unread one.
const UNREAD_SCAN_LIMIT: usize = 500;

/// How long a message opened from search or a link stays highlighted.
#[cfg(target_arch = "wasm32")]
const HIGHLIGHT_DURATION: Duration = Duration::from_millis(2_500);
/// Toasts shown at once; a new one closes the oldest beyond this.
const MAX_TOASTS: usize = 4;
/// How long a deleted message can be restored before it is deleted for everyone.
const UNDO_WINDOW: Duration = Duration::from_secs(6);
/// How long a confirmation toast ("Link copied") stays.
const BRIEF_TOAST: Duration = Duration::from_secs(4);
/// How long a failure's toast stays when it has nothing the user must do: long enough to read it,
/// paused while the pointer or the focus is on it. A failure with a next step stays until handled.
const ERROR_TOAST: Duration = Duration::from_secs(8);

/// A short message over the app, optionally with an Undo button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
  pub id: u64,
  pub text: String,
  pub maybe_undo: Option<Undo>,
  /// The next step a failure's toast offers.
  pub maybe_action: Option<ToastAction>,
  pub tone: ToastTone,
}

/// A button on a failure's toast that helps with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastAction {
  /// Opens the camera choice of the call or the pre-join screen (#819).
  ChooseCamera,
  /// Opens macOS's Screen Recording settings for a share the system refused (#940).
  OpenScreenSettings,
  /// Switches the call to the microphone or speakers plugged in during it (#986).
  UseAudioDevice,
  /// Goes back to what the call used before the remembered device came back (#2706).
  UndoAudioReturn,
  /// Takes somebody the organizer's device let into a meeting by itself out again (#987 review).
  RemoveFromMeeting {
    conversation: ConversationId,
    user: UserId,
  },
  /// Opens the crash reports switch from the first-start notice (docs/crash-reports.md).
  OpenCrashReportSettings,
  /// Opens the list of reminders from one that came due.
  OpenReminders,
  /// Joins the call again whose join waited for this device's encryption in vain (#1990).
  RetryJoin(CallRequest),
  /// Copies the technical detail of a failure nobody could word, for the admin.
  CopyDetails,
}

impl ToastAction {
  /// The i18n key of the button's label.
  pub fn label_key(self) -> &'static str {
    match self {
      Self::ChooseCamera => "control-camera-choose",
      Self::OpenScreenSettings => "call-screen-settings-open",
      Self::UseAudioDevice => "call-audio-use",
      Self::UndoAudioReturn => "call-audio-undo",
      Self::RemoveFromMeeting { .. } => "meetings-remove-joined",
      Self::OpenCrashReportSettings => "crash-reports-notice-settings",
      Self::OpenReminders => "reminder-show",
      Self::RetryJoin(_) => "call-retry-join",
      Self::CopyDetails => "error-copy-details",
    }
  }

  /// Whether the toast stays after its button: the settings need the toast's steps (#940).
  pub fn keeps_toast(self) -> bool {
    matches!(self, Self::OpenScreenSettings)
  }

  /// Whether a failure's toast with this button waits for the user: a next step to take does, a
  /// copy of the details doesn't.
  pub fn holds_failure(self) -> bool {
    !matches!(self, Self::CopyDetails)
  }
}

/// How a toast is announced. Every toast looks the same: one quiet style for the whole app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastTone {
  Info,
  /// A failed action (issue #322), announced at once; the technical detail goes to the clipboard
  /// with "Copy details" where the message can't say more ([`ToastAction::CopyDetails`]).
  Error {
    detail: String,
  },
}

/// What the Undo button of a toast reverts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undo {
  /// Keep a message whose deletion is still waiting.
  RestoreMessage(MessageId),
  /// Keep the messages of a selection whose deletion is still waiting (`delete_many_with_undo`);
  /// the number names the batch.
  RestoreMessages(u64),
  /// Stay in a channel whose leaving is still waiting.
  StayInChannel(ConversationId),
}

/// A message the user is replying to with a quote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyTarget {
  pub conversation: ConversationId,
  pub message: MessageId,
  pub author_name: String,
  pub excerpt: String,
  /// The one picture of an album the reply answers (issue #241).
  pub maybe_image: Option<ReplyImage>,
}

/// The picture a reply answers, as the composer shows it above the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyImage {
  pub attachment: teamcraft_proto::AttachmentId,
  pub maybe_thumbnail: Option<teamcraft_client_api::thumbnails::ThumbnailRef>,
}

/// A space or channel the user just created; it opens as soon as it shows up (the server answers
/// asynchronously and hands out the ID).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingCreation {
  Space {
    name: String,
    known: Vec<SpaceId>,
  },
  Channel {
    space: SpaceId,
    name: String,
    known: Vec<ConversationId>,
  },
}

/// Where the unread messages began when a conversation was opened: the feed shows a "New messages"
/// divider above this message index and starts there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnreadMarker {
  pub conversation: ConversationId,
  pub index: usize,
}

/// The entry of the space rail that is selected, and so which sidebar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailEntry {
  /// Chats: the DMs and group DMs, which live outside spaces (Element's and Discord's home).
  Chats,
  /// The space in [`AppState::space`] (or all spaces, in the grouped sidebar).
  Space,
  /// Activity (#752): mentions, reactions and followed threads; the sidebar is its list.
  Activity,
  /// Files (#1510): every file the user can see; the sidebar holds its filters and scopes.
  Files,
  /// The calendar (docs/calendar.md §10.1): the sidebar lists the calendars.
  Calendar,
}

impl RailEntry {
  /// A place of its own beside Chats and the spaces (Activity, Files): going there remembers where
  /// the user came from, and going back restores it.
  pub fn is_destination(self) -> bool {
    matches!(self, Self::Activity | Self::Files | Self::Calendar)
  }
}

/// A place in the app: the rail's entry, its space and what the main column showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
  rail: RailEntry,
  space: SpaceId,
  view: MainView,
}

/// What fills the main column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainView {
  Conversation(ConversationId),
  /// The administration console (admins only).
  Admin(AdminSection),
  /// Message search; the query lives in [`AppState::search_query`].
  Search,
  /// Messages the user saved for later.
  Saved,
  /// Messages waiting for their time ("send later").
  Scheduled,
  /// The user's drafts and sent messages (#1220).
  Drafts,
  /// The files the user can see, of the selected space or across conversations.
  Files,
  /// Mentions, reactions to the user's messages and replies in their threads.
  Activity,
  /// The user's calls: missed, incoming and outgoing.
  Calls,
  /// Scheduled and instant meetings (signed-in builds).
  Meetings,
  /// The calendar's views (docs/calendar.md §10.1).
  Calendar,
  /// People and user groups.
  Directory,
  /// First steps for an empty workspace or space: create a space or channel, invite colleagues.
  GettingStarted,
  /// Home with no conversation open.
  Home,
  /// The space in [`AppState::space`] with nothing open: its channel list in the compact layout
  /// (the wider layouts open its first channel instead).
  Space,
}

/// What the right-hand panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidePanel {
  Closed,
  Thread {
    conversation: ConversationId,
    thread: ThreadId,
  },
  Members,
  /// The pinned messages of the open conversation.
  Pins,
}

/// The lists of the Saved view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SavedTab {
  #[default]
  Messages,
  Reminders,
}

/// Modal and popover visibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
  None,
  /// Where to send what another app shared (`share_into`).
  Share,
  QuickSwitcher,
  StatusMenu,
  /// The desktop app's recent downloads under their button in the top bar.
  Downloads,
  CustomStatus,
  /// A manual status with a "Reset after" (#1578).
  StatusDuration,
  Settings,
  Shortcuts,
  /// Another device of the user asks for approval.
  DeviceApproval,
  /// QR code and code of this (new) device while it waits to be linked.
  LinkDevice,
  /// Compare the old and new identity key of someone in a conversation.
  VerifyKey(ConversationId),
  /// Compare the safety number with a contact (Settings > Devices and security).
  VerifyContact(UserId),
  /// The dialog that schedules a meeting.
  ScheduleMeeting,
  /// The same dialog filled with a meeting the user organizes.
  EditMeeting(MeetingId),
  /// Asks what to cancel of a meeting the user organizes: the occurrence starting then (server
  /// time, Unix milliseconds), the following ones too, or the whole series.
  CancelMeeting(MeetingId, i64),
  /// The link of the meeting just scheduled or started (`MeetingsHub::maybe_created`), to copy.
  MeetingCreated,
  /// Pick a conversation to forward a message to, or one file of it.
  Forward(ConversationId, MessageId, Option<teamcraft_proto::AttachmentId>),
  /// Pick a conversation to forward the selected messages of this one to (issue #2070).
  ForwardSelection(ConversationId),
  /// The public links of one file of a message: new ones with options, the live ones with Revoke.
  ShareFile(ConversationId, MessageId, teamcraft_proto::AttachmentId),
  NewSpace,
  /// The quiet hours of one conversation (notifications.md, "Per-conversation filters").
  QuietHours(ConversationId),
  /// Pick one or several people to write to (a DM or a group DM).
  NewMessage,
  /// Open spaces to join and the user's own spaces, and the way to create a new one; a shared
  /// space link puts its space first.
  BrowseSpaces(Option<SpaceId>),
  /// Invite people to a space: from the directory, by e-mail, or with the link of an open space.
  InvitePeople(SpaceId),
  /// Add people to a channel (through its encryption group).
  AddToChannel(ConversationId),
  /// Add people to the DM or group DM call of this conversation: the call moves into a meeting.
  AddToCall(ConversationId),
  NewChannel(SpaceId),
  BrowseChannels(SpaceId),
  ChannelSettings(ConversationId),
  SpaceSettings(SpaceId),
  /// The image lightbox over a conversation, opened on this image.
  Lightbox(ConversationId, MediaKey),
  /// The preview of a Markdown, HTML, PDF or text file of a conversation.
  FilePreview(ConversationId, MediaKey),
  /// The versions of an edited message.
  EditHistory(ConversationId, MessageId),
  /// When to be reminded of a message (docs/reminders.md).
  RemindMe(ConversationId, MessageId),
  /// Edit the bookmarks bar of a conversation.
  Bookmarks(ConversationId),
  /// Make a poll in a conversation (issue #205).
  NewPoll(ConversationId),
  /// Another person's profile card.
  UserProfile(UserId),
  /// Calls aren't available in this client (the browser, for now): where the apps are.
  CallsUnavailable,
  /// The admin console's "Delete account" confirmation for this user; the console renders it.
  DeleteUser(UserId),
  /// "Deactivate" for somebody who sponsors guests (issue #212); the console renders it.
  DeactivateUser(UserId),
  /// The admin console's "Reset encryption" confirmation for this user; the console renders it.
  ResetEncryption(UserId),
  /// "Report a problem" (docs/bug-reports.md).
  ReportProblem,
  /// The accounts on this computer: switch, add, remove (desktop, #214).
  Accounts,
  /// The calendar's event editor; what it edits is the calendar area's (`calendar_view.rs`), which
  /// draws it.
  CalendarEditor,
  /// "Connect a calendar app" for every calendar, or for one ("Use in another app…").
  CalendarConnect(Option<teamcraft_proto::CalendarId>),
  /// "Open a colleague's calendar" (docs/calendar.md §6.3).
  CalendarColleagues,
}

/// The sections of the settings dialog (PLAN.md §4 and §5, issue #327).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
  Account,
  Appearance,
  Notifications,
  Preferences,
  Keyboard,
  AudioVideo,
  Devices,
  Security,
  About,
}

/// What the settings dialog shows: on phones the list of sections is a page of its own
/// (`/settings`); wider layouts always show a section beside the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
  Sections,
  Section(SettingsTab),
}

/// What became of a route the app was asked to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteOutcome {
  Shown,
  /// It names something that hasn't loaded yet; it opens once it does.
  Waiting,
  /// It names something that doesn't exist or the user can't open; Home shows instead.
  Unavailable,
}

#[derive(Clone, Copy)]
pub struct AppState {
  backend: StoredValue<Rc<dyn Backend>, LocalStorage>,
  /// The totals of every listed conversation by the core's attention rule, kept per changed
  /// conversation ([`AppState::attention_totals`]).
  attention: StoredValue<AttentionCache, LocalStorage>,
  /// Bumped after every backend mutation; reading data through [`AppState::read`] subscribes to it.
  revision: RwSignal<u64>,
  pub space: RwSignal<SpaceId>,
  pub rail: RwSignal<RailEntry>,
  pub view: RwSignal<MainView>,
  /// The open conversation that was unread when it was opened: the sidebar keeps it in its
  /// "Unreads" section until the user opens another conversation (#890). Kept by the sidebar.
  pub held_unread: RwSignal<Option<ConversationId>>,
  /// How far the top bar's Back and Forward can go; kept by `history.rs` (#874).
  pub history_reach: RwSignal<HistoryReach>,
  pub panel: RwSignal<SidePanel>,
  pub overlay: RwSignal<Overlay>,
  /// The entry an admin console page opens with, from the console's search; the page takes it.
  pub admin_focus: RwSignal<Option<crate::admin::AdminFocus>>,
  /// The filter of the activity list; "Threads" is one of them (#752).
  pub activity_filter: RwSignal<ActivityFilter>,
  /// Where the user was when they went to Activity or Files, restored when they go back to it.
  before_destination: StoredValue<Option<Place>>,
  /// The filter of the Files view (#1510): its sidebar and, on phones, its header set it.
  pub files_kind: RwSignal<FileKind>,
  /// A calendar entry to open in the calendar's editor (a reminder's "Open"): the calendar area
  /// takes it once it shows.
  pub calendar_focus: RwSignal<Option<teamcraft_client_api::calendar::view::EntryRef>>,
  /// "Schedule a meeting" from elsewhere (the Meetings page): the calendar opens its editor for a
  /// new meeting, the one way meetings are made (docs/calendar.md §6.1).
  pub calendar_new_meeting: RwSignal<bool>,
  /// Which list the Saved view shows.
  pub saved_tab: RwSignal<SavedTab>,
  /// How many of the user's reminders are due now; the reminders' planner keeps it.
  pub due_reminders: RwSignal<u32>,
  /// How far the server's clock is ahead of this device's, as the core last said with the reminders
  /// (docs/reminders.md, "Clocks").
  pub server_offset_ms: StoredValue<i64>,
  /// Whose files the Files view lists: everything, or one space's (#1510).
  pub files_scope: RwSignal<FileScope>,
  /// The video playing inside its message row; one at a time (#483).
  pub active_inline_video: RwSignal<Option<MediaKey>>,
  /// The one audio player of the app; one attachment plays at a time (#802).
  pub audio: AudioPlayer,
  /// The one voice recording of the app and its take (#204).
  pub voice: crate::voice_recorder::VoiceRecorder,
  /// The speed voice messages play at, remembered on this device.
  pub voice_speed: RwSignal<teamcraft_client_api::voice::PlaybackSpeed>,
  /// The layout the window's size calls for (`viewport.rs`).
  pub layout: RwSignal<Layout>,
  /// Text of the search box, kept when leaving and re-entering the search page.
  pub search_query: RwSignal<String>,
  /// What the top bar's search starts with when it opens (Ctrl/Cmd+F: the open conversation).
  pub switcher_query: RwSignal<String>,
  pub call: CallState,
  /// The login waiting for the user's approval, shown while the overlay is `DeviceApproval`.
  pub device_prompt: RwSignal<Option<DeviceApproval>>,
  /// Bumped when the composer sent a message, so the feed scrolls to it.
  /// The message the composer quotes in its next message.
  pub reply_target: RwSignal<Option<ReplyTarget>>,
  /// The people of a DM or group DM that was asked for and is not there yet.
  pub pending_dm: RwSignal<Option<Vec<UserId>>>,
  /// Short messages shown over the app until dismissed (reminders, undo).
  pub toasts: RwSignal<Vec<Toast>>,
  next_toast: StoredValue<u64>,
  /// Countdowns of the toasts that close by themselves; they pause on hover and focus (#367).
  toast_clock: StoredValue<ToastClock, LocalStorage>,
  /// Messages deleted with an undo window: hidden now, deleted when the window ends.
  pub hidden_messages: RwSignal<HashSet<MessageId>>,
  /// The messages picked in selection mode (issue #2070).
  pub selection: RwSignal<crate::selection::MessageSelection>,
  /// The messages of each deletion batch that waits for its undo window, by batch number.
  deletion_batches: StoredValue<HashMap<u64, Vec<MessageId>>>,
  /// Channels left with an undo window: gone from the sidebar now, left when the window ends.
  pub hidden_conversations: RwSignal<HashSet<ConversationId>>,
  /// A conversation to open as soon as it appears in the lists (after joining it).
  pub pending_open: RwSignal<Option<ConversationId>>,
  /// A space or channel to open once it was created.
  pub pending_creation: RwSignal<Option<PendingCreation>>,
  /// Started on the getting-started page because nothing had loaded yet: the first conversation
  /// opens once the data arrives.
  awaits_first_conversation: RwSignal<bool>,
  pub jump_to_latest: RwSignal<u64>,
  /// A request to scroll a conversation's feed to a message index (jump to date).
  pub jump_to_index: RwSignal<Option<(ConversationId, usize)>>,
  /// A jump to a message (search, link, activity, reaction) until the backend told its row
  /// ([`AppState::resolve_message_jump`]): a backend that pages the feed answers asynchronously.
  waiting_jump: RwSignal<Option<(ConversationId, MessageId)>>,
  /// A page of a channel's notes to open, at the user's mention on it (issue #2361): the channel's
  /// header shows its notes, the notes the page, and the page takes the request.
  pub notes_request: RwSignal<Option<NotesRequest>>,
  /// The "New messages" position of the open conversation, taken before it was marked as read.
  pub unread_marker: RwSignal<Option<UnreadMarker>>,
  /// The first visible message of conversations the user left while scrolled up, to return there.
  pub scroll_anchors: StoredValue<HashMap<ConversationId, usize>>,
  /// A message just opened from search, a link or the activity list; its row lights up briefly.
  pub highlighted: RwSignal<Option<MessageId>>,
  /// The composer a draft was just opened for (#1220), until that composer took the focus.
  opened_draft: StoredValue<Option<(ConversationId, Option<ThreadId>)>>,
  /// A message the composer asked to edit (↑ in the empty composer); its row opens the editor.
  pub edit_request: RwSignal<Option<MessageId>>,
  /// The page the settings dialog shows.
  pub settings_page: RwSignal<SettingsPage>,
  /// The message a link or jump opened in the current conversation: the URL names it until the
  /// user goes somewhere else.
  linked_message: RwSignal<Option<PermalinkTarget>>,
  /// A route that names something which hasn't loaded yet.
  pub pending_route: RwSignal<Option<Route>>,
  /// Whether the lists on screen are the server's of this session (its gateway connection caught
  /// up once), not only what a cached start read from the device (#778): until then a route
  /// naming something the device doesn't hold yet is waited for, not refused.
  is_caught_up: StoredValue<bool>,
  /// The route being followed is the place the desktop app reopens (#721): if it is gone, the app
  /// starts as usual without a notice.
  is_restoring: StoredValue<bool>,
  /// The message the user was reading in a conversation when the app closed; its feed starts there
  /// (taken by the message list).
  restored_reading: StoredValue<Option<crate::last_place::ReadingPosition>>,
  /// A meeting link (`/meeting/{token}` or `/meeting/{id}`) the meetings screen has yet to open;
  /// it takes it.
  pub maybe_meeting_link: RwSignal<Option<crate::route::MeetingHandle>>,
  /// A meeting link from outside the app (docs/app-links.md): shown, opened only after a click.
  pub maybe_outside_meeting_link: RwSignal<Option<crate::route::MeetingHandle>>,
  /// Bumped when a route named something that doesn't exist or the user can't open.
  pub unavailable_routes: RwSignal<u64>,
  /// Set while the app follows a URL it was given or redirects on its own (the first conversation
  /// once startup data arrived), so the address bar replaces its entry instead of adding one
  /// (`history.rs` takes it).
  follows_url: StoredValue<bool>,
  pub settings: Settings,
}

/// A page of a channel's notes to open ([`AppState::open_notes`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotesRequest {
  pub conversation: ConversationId,
  /// A further page; `None` for the channel's first one.
  pub maybe_page: Option<CanvasPageId>,
}

/// Where the app starts: the first conversation of a space, or Home with the welcome page when
/// there is none yet (there is one Home: the rail's Home entry and its sidebar).
fn start_position(start: Option<(SpaceId, ConversationId)>) -> (SpaceId, RailEntry, MainView) {
  match start {
    Some((space, conversation)) => (space, RailEntry::Space, MainView::Conversation(conversation)),
    None => (id_from_raw(0), RailEntry::Chats, MainView::GettingStarted),
  }
}

/// Home's page without any DM: the welcome page while the workspace is empty (create a space,
/// find people), else Home's own start page.
/// The remembered conversation if it is still among `candidates` (it may have been left or
/// archived since); `None` otherwise, so the caller picks its own default.
fn remembered_conversation(
  candidates: impl IntoIterator<Item = ConversationId>,
  remembered: Option<ConversationId>,
) -> Option<ConversationId> {
  let remembered = remembered?;
  candidates
    .into_iter()
    .any(|id| id == remembered)
    .then_some(remembered)
}

fn home_view_without_dms(has_spaces: bool) -> MainView {
  if has_spaces {
    MainView::Home
  } else {
    MainView::GettingStarted
  }
}

/// Which pane a view fills in the compact layout: the lists of Home and of a space, a side panel
/// over its conversation, and the main column for everything else.
fn compact_depth_for(view: MainView, panel: SidePanel) -> CompactDepth {
  match compact_pane_for(view, panel) {
    CompactPane::Panel => CompactDepth::Panel,
    CompactPane::List => CompactDepth::TopLevel,
    // Files is a tab of the bottom navigation (#1510), its list the page itself.
    CompactPane::Main
      if matches!(
        view,
        MainView::GettingStarted | MainView::Files | MainView::Calendar
      ) =>
    {
      CompactDepth::TopLevel
    },
    CompactPane::Main => CompactDepth::Page,
  }
}

fn compact_pane_for(view: MainView, panel: SidePanel) -> CompactPane {
  match view {
    // Activity's list is its sidebar, as for Home and a space.
    MainView::Home | MainView::Space | MainView::Activity => CompactPane::List,
    MainView::Conversation(_) if panel != SidePanel::Closed => CompactPane::Panel,
    _ => CompactPane::Main,
  }
}

impl AppState {
  /// `start` is the first space and conversation; without one Home opens with the welcome page.
  pub fn new(backend: Rc<dyn Backend>, settings: Settings, start: Option<(SpaceId, ConversationId)>) -> Self {
    let (space, rail, view) = start_position(start);
    Self {
      backend: StoredValue::new_local(backend),
      attention: StoredValue::new_local(AttentionCache::default()),
      revision: RwSignal::new(0),
      space: RwSignal::new(space),
      rail: RwSignal::new(rail),
      view: RwSignal::new(view),
      held_unread: RwSignal::new(None),
      history_reach: RwSignal::new(HistoryReach::default()),
      panel: RwSignal::new(SidePanel::Closed),
      admin_focus: RwSignal::new(None),
      overlay: RwSignal::new(Overlay::None),
      activity_filter: RwSignal::new(ActivityFilter::default()),
      before_destination: StoredValue::new(None),
      files_kind: RwSignal::new(FileKind::All),
      calendar_focus: RwSignal::new(None),
      calendar_new_meeting: RwSignal::new(false),
      saved_tab: RwSignal::new(SavedTab::default()),
      due_reminders: RwSignal::new(0),
      server_offset_ms: StoredValue::new(0),
      files_scope: RwSignal::new(FileScope::Everything),
      active_inline_video: RwSignal::new(None),
      audio: AudioPlayer::new(),
      voice: crate::voice_recorder::VoiceRecorder::new(),
      voice_speed: RwSignal::new(
        crate::settings::load_json(crate::components::voice_card::SPEED_KEY).unwrap_or_default(),
      ),
      layout: RwSignal::new(current_layout()),
      search_query: RwSignal::new(String::new()),
      switcher_query: RwSignal::new(String::new()),
      call: CallState::new(),
      device_prompt: RwSignal::new(None),
      reply_target: RwSignal::new(None),
      pending_dm: RwSignal::new(None),
      toasts: RwSignal::new(Vec::new()),
      next_toast: StoredValue::new(0),
      toast_clock: StoredValue::new_local(ToastClock::default()),
      hidden_messages: RwSignal::new(HashSet::new()),
      selection: RwSignal::new(crate::selection::MessageSelection::default()),
      deletion_batches: StoredValue::new(HashMap::new()),
      hidden_conversations: RwSignal::new(HashSet::new()),
      pending_open: RwSignal::new(None),
      pending_creation: RwSignal::new(None),
      awaits_first_conversation: RwSignal::new(start.is_none()),
      jump_to_latest: RwSignal::new(0),
      jump_to_index: RwSignal::new(None),
      waiting_jump: RwSignal::new(None),
      notes_request: RwSignal::new(None),
      unread_marker: RwSignal::new(None),
      edit_request: RwSignal::new(None),
      highlighted: RwSignal::new(None),
      opened_draft: StoredValue::new(None),
      scroll_anchors: StoredValue::new(HashMap::new()),
      settings_page: RwSignal::new(SettingsPage::Section(SettingsTab::DEFAULT)),
      linked_message: RwSignal::new(None),
      pending_route: RwSignal::new(None),
      // Shells with a core say otherwise at start (`history.rs`), until it caught up.
      is_caught_up: StoredValue::new(true),
      is_restoring: StoredValue::new(false),
      restored_reading: StoredValue::new(None),
      maybe_meeting_link: RwSignal::new(None),
      maybe_outside_meeting_link: RwSignal::new(None),
      unavailable_routes: RwSignal::new(0),
      follows_url: StoredValue::new(false),
      settings,
    }
  }

  /// Tells every reader that the backend changed on its own (data arrived over the network or from
  /// the desktop shell), so views re-read.
  pub fn backend_changed(&self) {
    // Called by the backend from outside the reactive tree, possibly after this shell is gone
    // (sign-out, a new session): then there is nothing to update (issue #322).
    if self.revision.try_update(|revision| *revision += 1).is_none() {
      return;
    }
    self.open_pending_creation();
    if let Some(route) = self.pending_route.get_untracked() {
      self.follow_route(route);
    }
    self.open_first_loaded_conversation();
    if let Some(conversation) = self.pending_open.get_untracked()
      && self.read(|backend| backend.conversation(conversation)).is_some()
    {
      self.pending_open.set(None);
      self.open_conversation(conversation);
    }
    if let Some(users) = self.pending_dm.get_untracked()
      && let Some(conversation) = self.direct_with(&users)
    {
      self.pending_dm.set(None);
      self.open_conversation(conversation);
    }
  }

  /// Forgets that `conversation` opens once it shows up, after its join was refused: a later join
  /// from elsewhere must not jump into it (issue #328). Called when the core answered, possibly
  /// after the shell is gone.
  pub fn forget_pending_open(&self, conversation: ConversationId) {
    let _ = self.pending_open.try_update(|maybe_open| {
      if *maybe_open == Some(conversation) {
        *maybe_open = None;
      }
    });
  }

  /// Creates a space and switches to it once it exists.
  pub fn create_space(&self, space: NewSpace) {
    let known = self.read(|backend| backend.spaces().into_iter().map(|space| space.id).collect());
    self.pending_creation.set(Some(PendingCreation::Space {
      name: space.name.clone(),
      known,
    }));
    self.write(|backend| backend.create_space(space));
    self.open_pending_creation();
  }

  /// Joins an open space and switches to it once the server confirmed.
  pub fn join_space(&self, space: SpaceId, name: String) {
    let known = self.read(|backend| backend.spaces().into_iter().map(|space| space.id).collect());
    self
      .pending_creation
      .set(Some(PendingCreation::Space { name, known }));
    self.write(|backend| backend.join_space(space));
    self.open_pending_creation();
  }

  /// Creates a channel and opens it once it exists.
  pub fn create_channel(&self, channel: NewChannel) {
    let known = self.read(|backend| {
      backend
        .space_conversations(channel.space)
        .into_iter()
        .map(|conversation| conversation.id)
        .collect()
    });
    self.pending_creation.set(Some(PendingCreation::Channel {
      space: channel.space,
      name: channel.name.clone(),
      known,
    }));
    self.write(|backend| backend.create_channel_with(channel));
    self.open_pending_creation();
  }

  fn open_first_loaded_conversation(&self) {
    if !self.awaits_first_conversation.get_untracked()
      || self.view.get_untracked() != MainView::GettingStarted
      || self.pending_route.get_untracked().is_some()
    {
      return;
    }
    let first = self.backend.with_value(|backend| {
      backend
        .spaces()
        .into_iter()
        .find_map(|space| backend.space_conversations(space.id).into_iter().next())
        .or_else(|| backend.direct_conversations().into_iter().next())
    });
    if let Some(conversation) = first {
      // Phones start on Home's list, like the mobile apps.
      if self.is_compact() {
        self.awaits_first_conversation.set(false);
        self.open_chats();
      } else {
        self.open_conversation(conversation.id);
      }
      // It stands in for the start page the URL already shows, so Back doesn't return to a `/`
      // that would just open it again.
      self.follows_url.set_value(true);
    }
  }

  fn open_pending_creation(&self) {
    let Some(pending) = self.pending_creation.get_untracked() else {
      return;
    };
    match pending {
      PendingCreation::Space { name, known } => {
        let found = self.backend.with_value(|backend| {
          backend
            .spaces()
            .into_iter()
            .find(|space| space.name == name && !known.contains(&space.id))
        });
        if let Some(space) = found {
          self.pending_creation.set(None);
          self.space.set(space.id);
          self.open_first_conversation_of(space.id);
        }
      },
      PendingCreation::Channel { space, name, known } => {
        let found = self.backend.with_value(|backend| {
          backend
            .space_conversations(space)
            .into_iter()
            .find(|conversation| conversation.name == name && !known.contains(&conversation.id))
        });
        if let Some(conversation) = found {
          self.pending_creation.set(None);
          self.open_conversation(conversation.id);
        }
      },
    }
  }

  /// Opens the first channel of a space, or shows its getting-started page when it has none.
  /// Opens the channel the space had open last (#498), else its first channel.
  pub fn open_first_conversation_of(&self, space: SpaceId) {
    let remembered = self
      .reopen_setting()
      .then(|| last_open(self.me().id).spaces.get(&space).copied())
      .flatten();
    let first = self.backend.with_value(|backend| {
      let channels = backend.space_conversations(space);
      remembered_conversation(channels.iter().map(|channel| channel.id), remembered)
        .or_else(|| channels.first().map(|channel| channel.id))
    });
    match first {
      Some(id) => self.open_conversation(id),
      None => {
        self.view.set(MainView::GettingStarted);
        self.panel.set(SidePanel::Closed);
      },
    }
  }

  /// Opens the direct conversation with a person, creating it first if there is none yet.
  pub fn open_direct(&self, user: UserId) {
    self.open_direct_with(vec![user]);
  }

  /// Opens the DM (one person) or group DM (several) with exactly these people, creating it first
  /// if there is none yet. The user themself may be in `users`.
  pub fn open_direct_with(&self, mut users: Vec<UserId>) {
    let me = self.me().id;
    users.retain(|user| *user != me);
    users.sort();
    users.dedup();
    if users.is_empty() {
      return;
    }
    if let Some(conversation) = self.direct_with(&users) {
      self.open_conversation(conversation);
      return;
    }
    // The surfaces don't offer this to a guest who may not start it; this catches the ones that
    // take a typed name (`/msg`) or a picker.
    if !crate::channel_access::can_start_direct(*self, &users) {
      crate::feedback::report_failure(crate::feedback::ActionFailure::new(
        crate::feedback::FailureKind::Server(teamcraft_proto::ErrorCode::GuestDmNotAllowed),
        "guests may not start this conversation",
      ));
      return;
    }
    self.pending_dm.set(Some(users.clone()));
    match users.as_slice() {
      [user] => {
        let user = *user;
        self.write(|backend| backend.open_dm(user));
      },
      _ => self.write(|backend| backend.open_group_dm(users)),
    }
  }

  pub(crate) fn direct_with(&self, users: &[UserId]) -> Option<ConversationId> {
    let me = self.me().id;
    let kind = if users.len() == 1 {
      crate::model::ConversationKind::Direct
    } else {
      crate::model::ConversationKind::Group
    };
    self.read(|backend| {
      backend
        .direct_conversations()
        .into_iter()
        .find(|conversation| conversation.kind == kind && has_exactly(&conversation.member_ids, users, me))
        .map(|conversation| conversation.id)
    })
  }

  /// Switches the sidebar to a space (all spaces in the grouped sidebar). Lands in its first channel
  /// unless the open page isn't tied to a space (threads, search, …) or already belongs to it.
  pub fn open_space(&self, space: SpaceId) {
    if self.return_from_destination(RailEntry::Space, Some(space)) {
      return;
    }
    self.space.set(space);
    self.rail.set(RailEntry::Space);
    let is_grouped = self.settings.prefs.with_untracked(|prefs| {
      prefs.sidebar.is_grouped_by_space || prefs.sidebar.layout == SidebarLayout::List
    });
    let belongs = match self.view.get_untracked() {
      MainView::Conversation(current) => {
        self
          .read(|backend| backend.conversation(current))
          .is_some_and(|conversation| {
            conversation.maybe_space.is_some() && (is_grouped || conversation.maybe_space == Some(space))
          })
      },
      MainView::Search
      | MainView::Meetings
      | MainView::Saved
      | MainView::Scheduled
      | MainView::Drafts
      | MainView::Files
      | MainView::Calls
      | MainView::Directory => true,
      // The calendar's sidebar is its own; the space's channel comes back.
      MainView::Calendar => false,
      // Activity's main column is its own; the space's channel comes back.
      MainView::Activity => false,
      MainView::Admin(_) | MainView::GettingStarted | MainView::Home | MainView::Space => false,
    };
    if self.is_compact() {
      self.show_space_list();
    } else if !belongs {
      self.open_first_conversation_of(space);
    }
  }

  /// Shows Chats: the DM it had open last (#498), or the page's start when there is none.
  pub fn open_chats(&self) {
    if self.return_from_destination(RailEntry::Chats, None) {
      return;
    }
    self.rail.set(RailEntry::Chats);
    // Phones show the chat list (the welcome page while the workspace is empty); a conversation
    // opens from there.
    if self.is_compact() {
      let is_empty =
        self.read(|backend| backend.spaces().is_empty() && backend.direct_conversations().is_empty());
      self.view.set(if is_empty {
        MainView::GettingStarted
      } else {
        MainView::Home
      });
      self.panel.set(SidePanel::Closed);
      return;
    }
    // In the list layout Chats is the list of every conversation: a channel open is in it too.
    let is_list = untrack(|| self.is_list_layout());
    let is_direct_open = self
      .current_conversation_id()
      .and_then(|id| self.read(|backend| backend.conversation(id)))
      .is_some_and(|conversation| is_list || conversation.kind.is_direct_like());
    if is_direct_open {
      return;
    }
    let direct = self.direct_list();
    let remembered = self
      .reopen_setting()
      .then(|| last_open(self.me().id).home)
      .flatten();
    match remembered_conversation(direct.iter().map(|conversation| conversation.id), remembered) {
      Some(id) => self.open_conversation(id),
      None => {
        let has_spaces = self.read(|backend| !backend.spaces().is_empty());
        self.view.set(home_view_without_dms(has_spaces));
        self.panel.set(SidePanel::Closed);
      },
    }
  }

  /// Going from Activity or Files back to the place the user came from (#752, #1510) shows what
  /// was open there. `true` when that is where `rail` (and `maybe_space`) lead and it was
  /// restored. Phones open their lists instead, as from any tab.
  fn return_from_destination(&self, rail: RailEntry, maybe_space: Option<SpaceId>) -> bool {
    if !self.rail.get_untracked().is_destination() || self.is_compact() {
      return false;
    }
    let Some(place) = self.before_destination.get_value() else {
      return false;
    };
    let is_same_place = place.rail == rail && maybe_space.is_none_or(|space| space == place.space);
    if !is_same_place {
      return false;
    }
    self.before_destination.set_value(None);
    self.space.set(place.space);
    self.rail.set(place.rail);
    match place.view {
      MainView::Conversation(id) if self.read(|backend| backend.conversation(id)).is_some() => {
        self.open_conversation(id)
      },
      // A conversation that is gone meanwhile: the place opens as it would anyway.
      MainView::Conversation(_) | MainView::Activity | MainView::Files | MainView::Calendar => return false,
      view => {
        self.view.set(view);
        self.panel.set(SidePanel::Closed);
      },
    }
    true
  }

  /// The space the People, Calls, Meetings and Saved views are scoped to (#954): the one the
  /// sidebar is showing. `None` where no single space is selected, so they show everything: on
  /// Home, in Activity, in the grouped sidebar, which lists all spaces together, and in the list
  /// layout, where opening a channel moves the rail but the sidebar stays the one list (#1151).
  pub fn maybe_scoped_space(&self) -> Option<SpaceId> {
    let is_one_list = self
      .settings
      .prefs
      .with(|prefs| prefs.sidebar.is_grouped_by_space || prefs.sidebar.layout == SidebarLayout::List);
    (self.rail.get() == RailEntry::Space && !is_one_list).then(|| self.space.get())
  }

  /// The name of the space the views are scoped to, for their headers.
  pub fn scoped_space_name(&self) -> Option<String> {
    let space = self.maybe_scoped_space()?;
    self
      .read(|backend| backend.spaces())
      .into_iter()
      .find(|candidate| candidate.id == space)
      .map(|found| found.name)
  }

  /// Whether switching to Home or a space reopens what was open there (the sidebar setting).
  fn reopen_setting(&self) -> bool {
    self
      .settings
      .prefs
      .with_untracked(|prefs| prefs.sidebar.reopen_last_conversation)
  }

  /// Keeps the conversation of Home or a space for the next visit to it.
  fn remember_place(&self, conversation: &Conversation, id: ConversationId) {
    let place = match conversation.maybe_space {
      Some(space) => LastOpenPlace::Space(space, id),
      None if conversation.kind.is_direct_like() => LastOpenPlace::Home(id),
      None => return,
    };
    remember_last_open(self.me().id, place);
  }

  /// How the Favorites section of a space's sidebar is sorted (the user's choice).
  pub fn favorites_sort(&self) -> DmSort {
    self.settings.prefs.with(|prefs| prefs.sidebar.favorites_sort)
  }

  /// Runs `with` on the favorites' ordering for `sort`, reading each favorite's newest message time
  /// from the backend (an `O(1)` lookup, and tracked, so a new message re-sorts the section).
  pub fn with_favorites_order<R>(&self, sort: DmSort, with: impl FnOnce(&FavoritesOrder) -> R) -> R {
    self.read(|backend| {
      with(&FavoritesOrder {
        sort,
        recency: &|conversation| backend.last_activity(conversation),
      })
    })
  }

  /// DMs and group DMs as Home lists them (favorites first, then by recency
  /// or name), without the display limit.
  pub fn direct_list(&self) -> Vec<Conversation> {
    let sort = self.settings.prefs.with(|prefs| prefs.sidebar.dm_sort);
    let list = self.settings.prefs.with(|prefs| {
      build_direct(
        self.direct_entries(),
        sort,
        0,
        "",
        HomeFilter::All,
        &prefs.notifications,
      )
    });
    list
      .sections
      .into_iter()
      .flat_map(|section| section.conversations)
      .collect()
  }

  /// DMs and group DMs (without the ones being left), each with the time of its newest message.
  pub fn direct_entries(&self) -> Vec<(Conversation, Option<TimestampMs>)> {
    let list = self.sidebar_list(self.read(|backend| backend.direct_conversations()));
    self.read(|backend| {
      list
        .into_iter()
        .map(|conversation| {
          let at = backend.last_activity(conversation.id);
          (conversation, at)
        })
        .collect()
    })
  }

  /// What a space's sidebar lists: its channels, then, while the setting is on, the DMs and group
  /// DMs with its people (#701), newest activity first. Those stay Chats' conversations: only a
  /// space's own counts take them in, never a total that adds up Chats and the spaces.
  pub fn space_list(&self, space: SpaceId) -> Vec<Conversation> {
    let shows_dms = self.settings.prefs.with(|prefs| prefs.sidebar.shows_space_dms);
    self.read(|backend| {
      let mut list = backend.space_conversations(space);
      if shows_dms {
        list.extend(by_recent_activity(
          backend,
          backend.space_direct_conversations(space),
        ));
      }
      list
    })
  }

  /// Whether the sidebar of `space` lists the DM or group DM `conversation` (#701).
  fn is_listed_in_space(&self, space: SpaceId, conversation: ConversationId) -> bool {
    let has_no_dms = self
      .settings
      .prefs
      .with_untracked(|prefs| !prefs.sidebar.shows_space_dms || prefs.sidebar.is_grouped_by_space);
    !has_no_dms
      && self.read(|backend| {
        backend
          .spaces()
          .into_iter()
          .find(|candidate| candidate.id == space)
          .is_some_and(|space| space.direct_conversations.contains(&conversation))
      })
  }

  /// What Chats lists: [`Self::direct_entries`] and the channels the user starred in their spaces
  /// (#1152), each with the time of its newest message. Opening one of those switches to its
  /// space, as opening it from the space does ([`Self::open_conversation`]).
  pub fn chats_entries(&self) -> Vec<(Conversation, Option<TimestampMs>)> {
    let channels = self.sidebar_list(self.read(|backend| backend.favorite_channels()));
    let mut entries = self.direct_entries();
    self.read(|backend| {
      entries.extend(channels.into_iter().map(|conversation| {
        let at = backend.last_activity(conversation.id);
        (conversation, at)
      }));
    });
    entries
  }

  /// Whether the sidebar is the one list of all conversations (#1151).
  pub fn is_list_layout(&self) -> bool {
    self
      .settings
      .prefs
      .with(|prefs| prefs.sidebar.layout == SidebarLayout::List)
  }

  /// What the list layout lists, each with the time of its newest message. Opening a channel still
  /// moves the rail to its space; the shell shows the same list for Chats and a space.
  pub fn list_entries(&self) -> Vec<(Conversation, Option<TimestampMs>)> {
    let list = self.sidebar_list(self.read(|backend| backend.listed_conversations()));
    self.read(|backend| {
      list
        .into_iter()
        .map(|conversation| {
          let at = backend.last_activity(conversation.id);
          (conversation, at)
        })
        .collect()
    })
  }

  /// The spaces in the order of the list layout's groups, the rail's, while the list keeps the
  /// channels of a space together (#1345); `None` while it mixes them.
  pub fn list_space_order(&self) -> Option<Vec<SpaceId>> {
    let grouping = self.settings.prefs.with(|prefs| prefs.sidebar.list_grouping);
    (grouping == ListGrouping::BySpace)
      .then(|| self.read(|backend| backend.spaces().into_iter().map(|space| space.id).collect()))
  }

  /// [`Self::list_entries`] as the list layout shows them, unfiltered and whole.
  fn list_order(&self) -> Vec<Conversation> {
    let (sort, show_unreads_group) = self
      .settings
      .prefs
      .with(|prefs| (prefs.sidebar.dm_sort, prefs.sidebar.shows_unreads_section));
    let maybe_space_order = self.list_space_order();
    let entries = self.list_entries();
    let list = self.settings.prefs.with(|prefs| {
      let options = ListOptions {
        sort,
        show_unreads_group,
        maybe_held_open: self.held_unread.get_untracked(),
        filter: "",
        chip: HomeFilter::All,
        max_rows: 0,
        maybe_space_order: maybe_space_order.as_deref(),
        notifications: &prefs.notifications,
      };
      build_list(entries, &options)
    });
    list
      .sections
      .into_iter()
      .flat_map(|section| section.conversations)
      .collect()
  }

  /// Reads from the backend and re-runs the calling reactive scope after any mutation.
  pub fn read<R>(&self, read: impl FnOnce(&dyn Backend) -> R) -> R {
    get_if_observed(self.revision);
    self.backend.with_value(|backend| read(backend.as_ref()))
  }

  /// Like [`AppState::read`] without tracking, for cleanups: `None` once the backend is gone
  /// (the app torn down).
  pub fn try_read<R>(&self, read: impl FnOnce(&dyn Backend) -> R) -> Option<R> {
    self.backend.try_with_value(|backend| read(backend.as_ref()))
  }

  /// Applies a mutation and notifies every reader.
  pub fn write<R>(&self, write: impl FnOnce(&dyn Backend) -> R) -> R {
    let result = self.backend.with_value(|backend| write(backend.as_ref()));
    self.revision.update(|revision| *revision += 1);
    result
  }

  /// Whether the shell that owns this state is still mounted. Timers and tasks that call several
  /// methods check it once instead of guarding each (issue #322).
  pub fn is_alive(&self) -> bool {
    !self.revision.is_disposed()
  }

  /// [`Self::write`] for async tasks: nothing happens once the shell is gone (issue #322).
  pub fn try_write<R>(&self, write: impl FnOnce(&dyn Backend) -> R) -> Option<R> {
    let result = self.backend.try_with_value(|backend| write(backend.as_ref()))?;
    let _ = self.revision.try_update(|revision| *revision += 1);
    Some(result)
  }

  /// The same app state with `call` as its call state: a meeting guest's device check carries its
  /// choices into the call (#1928).
  #[must_use]
  pub fn with_call(mut self, call: CallState) -> Self {
    self.call = call;
    self
  }

  pub fn me(&self) -> User {
    self.read(|backend| backend.me())
  }

  /// Whether the guest and "external people" markers show for the person looking: members, admins
  /// and owners see them (somebody external reads along), a guest sees none, also none on other
  /// guests. Every place that renders such a marker asks this (issue #911,
  /// `scripts/check-guest-markers.py`).
  pub fn shows_guest_markers(&self) -> bool {
    !self.me().is_guest
  }

  pub fn current_conversation_id(&self) -> Option<ConversationId> {
    match self.view.get() {
      MainView::Conversation(id) => Some(id),
      MainView::Admin(_)
      | MainView::Search
      | MainView::Meetings
      | MainView::Calendar
      | MainView::Saved
      | MainView::Scheduled
      | MainView::Drafts
      | MainView::Files
      | MainView::Activity
      | MainView::Calls
      | MainView::Directory
      | MainView::GettingStarted
      | MainView::Home
      | MainView::Space => None,
    }
  }

  /// Follows an announced move of the call of `from` into the meeting room `to`: the core checks it
  /// (announced in `from`'s group, nobody unexpected in `to`'s), then this device joins the room's
  /// call with its microphone and camera as they were. A failed check stays in this call and says
  /// why (a toast and `pending`).
  pub fn follow_call_move(
    &self,
    from: ConversationId,
    to: ConversationId,
    pending: crate::feedback::PendingAction,
  ) {
    let state = *self;
    pending.run_and_then(
      || state.write(|backend| backend.accept_call_move(from, to)),
      move || {
        let call = state.call;
        let is_still_in_it = call
          .maybe_request
          .try_get_untracked()
          .flatten()
          .is_some_and(|request| request.conversation == from);
        if !is_still_in_it {
          return;
        }
        let _ = call.move_offer.try_set(None);
        if state.view.try_get_untracked() == Some(MainView::Conversation(from)) {
          state.open_conversation(to);
        }
        // Joining leaves the DM's call first.
        call.join(crate::calls::CallRequest {
          conversation: to,
          kind: crate::calls::CallKind::Group,
        });
      },
    );
  }

  /// Sets the presence, with the time a do-not-disturb ends (also kept in the notification
  /// settings, which the notifier follows). The status menu and the tray menu share this.
  pub fn set_presence_until(&self, presence: PresenceStatus, maybe_until: Option<TimestampMs>) {
    self.write(|backend| backend.set_presence_until(presence, maybe_until));
    let maybe_dnd_until = maybe_until.filter(|_| presence == PresenceStatus::DoNotDisturb);
    // Available is automatic: nothing to end.
    let maybe_status_end = maybe_until
      .filter(|_| presence != PresenceStatus::Online)
      .map(|until| crate::prefs::StatusEnd {
        status: presence,
        until,
      });
    self.settings.prefs.update(|prefs| {
      prefs.notifications.maybe_dnd_until = maybe_dnd_until;
      prefs.privacy.maybe_status_end = maybe_status_end;
    });
  }

  /// Answers a ringing call on this device: opens its conversation and joins. The in-app card and
  /// the system notification's Accept share this.
  pub fn accept_call(&self, incoming: crate::calls::IncomingCall, with_video: bool) {
    let kind = match self
      .read(|backend| backend.conversation(incoming.conversation))
      .map(|conversation| conversation.kind)
    {
      Some(crate::model::ConversationKind::Direct) | None => crate::calls::CallKind::Direct,
      Some(_) => crate::calls::CallKind::Group,
    };
    self.call.incoming.set(None);
    self.call.is_camera_on.set(with_video);
    self.open_conversation(incoming.conversation);
    self.call.join(crate::calls::CallRequest {
      conversation: incoming.conversation,
      kind,
    });
  }

  pub fn open_conversation(&self, id: ConversationId) {
    self.awaits_first_conversation.set(false);
    let Some(conversation) = self.read(|backend| backend.conversation(id)) else {
      return;
    };
    // A starred channel opened from Chats stays there, highlighted in Favorites: the sidebar, the
    // scoped views (#954) and the selected space don't change (#1346). The same for every way in
    // (click, switcher, notification, link, keys): where Chats lists the conversation, it stays.
    let stays_in_chats = self.rail.get_untracked() == RailEntry::Chats && is_listed_in_chats(&conversation);
    // Likewise a DM the open space lists (#701) stays in the space.
    let stays_in_space = self.rail.get_untracked() == RailEntry::Space
      && conversation.kind.is_direct_like()
      && self.is_listed_in_space(self.space.get_untracked(), id);
    if !stays_in_chats && !stays_in_space {
      if let Some(space) = conversation.maybe_space {
        self.space.set(space);
        self.rail.set(RailEntry::Space);
      } else if conversation.kind.is_direct_like() {
        self.rail.set(RailEntry::Chats);
      }
    }
    if let SidePanel::Thread {
      conversation: open, ..
    } = self.panel.get_untracked()
      && open != id
    {
      self.panel.set(SidePanel::Closed);
    }
    if self.view.get_untracked() != MainView::Conversation(id) {
      // Performance data: until the new conversation's rows show (message_list.rs).
      let key = id.to_string();
      crate::perf::begin_switch(&key, conversation.is_catching_up);
      // Leaving a conversation removes its divider; the new one is placed from its read marker.
      if let MainView::Conversation(previous) = self.view.get_untracked() {
        self.divider_event(previous, DividerEvent::Left);
      }
      self.unread_marker.set(self.unread_marker_for(&conversation));
      self.settings.remember_conversation(id);
      self.remember_place(&conversation, id);
      self.linked_message.set(None);
      // A jump still looking for its row elsewhere is not for this conversation.
      self.waiting_jump.set(None);
    }
    self.view.set(MainView::Conversation(id));
    self.overlay.set(Overlay::None);
    if conversation.is_catching_up {
      // Only a catch-up has a use for it; settled switches cost no extra request.
      self.read(|backend| backend.focus_conversation(id));
    }
    if conversation.has_unread() {
      self.write(|backend| backend.mark_read(id));
    }
  }

  /// Opens a channel's notes on a page, scrolled to the user's mention on it (a notification of a
  /// mention in the notes, issue #2361).
  pub fn open_notes(&self, conversation: ConversationId, maybe_page: Option<CanvasPageId>) {
    self.open_conversation(conversation);
    self.notes_request.set(Some(NotesRequest {
      conversation,
      maybe_page,
    }));
  }

  /// Sending in a conversation reads everything before the sent message: the user answers what they
  /// saw. The read marker goes to the newest message already in the store, before the send is
  /// confirmed, so the sent message itself plays no part. Nothing to send when nothing is unread.
  pub fn mark_read_on_send(&self, conversation: ConversationId) {
    let has_unread = self
      .read(|backend| backend.conversation(conversation))
      .is_some_and(|conversation| conversation.has_unread());
    if has_unread {
      self.write(|backend| backend.mark_read(conversation));
    }
  }

  /// Moves or removes the "New messages" divider after something happened in `conversation`.
  pub fn divider_event(&self, conversation: ConversationId, event: DividerEvent) {
    let Some(current) = self.unread_marker.try_get_untracked() else {
      return;
    };
    let next = next_divider(current, conversation, event);
    if next != current {
      self.unread_marker.try_set(next);
    }
  }

  /// Esc in a conversation: everything is read and the divider goes (#321). The read marker only
  /// moves forward (the core's queue, #159).
  pub fn mark_conversation_read(&self, conversation: ConversationId) {
    self.write(|backend| backend.mark_read(conversation));
    self.divider_event(conversation, DividerEvent::MarkedRead);
  }

  /// Where the "New messages" divider of a conversation goes, before opening marks it as read.
  fn unread_marker_for(&self, conversation: &Conversation) -> Option<UnreadMarker> {
    let unread = conversation.unread_count as usize;
    if unread == 0 {
      return None;
    }
    let id = conversation.id;
    let (count, maybe_first, tail_start, tail_ids) = self.backend.with_value(|backend| {
      let count = backend.message_count(id);
      let tail_len = unread.saturating_mul(2).clamp(1, UNREAD_SCAN_LIMIT).min(count);
      let tail_start = count - tail_len;
      let tail_ids: Vec<MessageId> = backend
        .messages(id, tail_start, tail_len)
        .into_iter()
        .map(|message| message.id)
        .collect();
      (count, backend.first_unread(id), tail_start, tail_ids)
    });
    divider_index(count, unread, tail_start, &tail_ids, maybe_first).map(|index| UnreadMarker {
      conversation: id,
      index,
    })
  }

  /// Opens the previous or next conversation with unread messages in the sidebar (wrapping).
  pub fn step_unread(&self, step: Step) {
    let list: Vec<(ConversationId, bool)> = self
      .navigable_conversations()
      .into_iter()
      .map(|conversation| (conversation.id, self.row_attention(&conversation).is_unread))
      .collect();
    if let Some(target) = next_unread(&list, self.current_conversation_id(), step) {
      self.open_conversation(target);
    }
  }

  /// Marks every conversation of the current list (the space's channels, or the DMs) as read.
  pub fn mark_all_read(&self) {
    let unread: Vec<ConversationId> = self
      .navigable_conversations()
      .into_iter()
      .filter(|conversation| conversation.unread_count > 0 || conversation.mention_count > 0)
      .map(|conversation| conversation.id)
      .collect();
    if unread.is_empty() {
      return;
    }
    self.write(|backend| {
      for conversation in unread {
        backend.mark_read(conversation);
      }
    });
  }

  /// Shows a toast until the user closes it: for what needs attention (a reminder, a refusal). A
  /// confirmation of something the user just did ("Link copied") is a [`Self::show_brief_toast`].
  pub fn show_toast(&self, text: String) {
    self.push_toast(text, None);
  }

  /// Shows a toast with a button for the next step until the user closes it; a newer toast with
  /// the same action replaces it (the action carries out the newest offer).
  pub fn show_toast_with_action(&self, text: String, action: ToastAction) {
    self.push_action_toast(text, action);
  }

  /// Shows an information toast that closes by itself after `duration` of countdown, which pauses
  /// while the pointer is over it or it has focus (#367). With an `action`, like
  /// [`Self::show_toast_with_action`].
  pub fn show_toast_for(&self, text: String, maybe_action: Option<ToastAction>, duration: Duration) {
    let id = match maybe_action {
      Some(action) => self.push_action_toast(text, action),
      None => self.push_toast(text, None),
    };
    self.close_toast_after(id, duration, || {});
  }

  fn push_action_toast(&self, text: String, action: ToastAction) -> u64 {
    let id = self.next_toast.get_value();
    self.next_toast.set_value(id + 1);
    self.toasts.update(|list| {
      list.retain(|shown| shown.maybe_action != Some(action));
      push_capped(
        list,
        Toast {
          id,
          text,
          maybe_undo: None,
          maybe_action: Some(action),
          tone: ToastTone::Info,
        },
      );
    });
    id
  }

  /// The user picked a microphone or speakers (an empty id: the system default), in the call or
  /// before it: a running call switches at once (#986), and the choice is remembered like the
  /// setting.
  pub fn choose_audio_device(&self, kind: crate::calls::AudioKind, id: String) {
    self.call.choose_audio_device(kind, id, self.settings.prefs);
  }

  /// Shows a failed action for a few seconds ([`ERROR_TOAST`]), or until handled when it offers a
  /// next step. Called from outside the reactive tree (the core answered), so it does nothing once
  /// the shell is gone. A repeat of any error still shown
  /// adds no second toast; background failures are rate-limited before they get here (#344).
  pub fn show_error(&self, text: String, detail: String) {
    self.show_error_with(text, detail, None);
  }

  /// Shows a failed action with what to do about it (its message) and, where one helps, a button
  /// for the next step: "Choose camera" for a camera that didn't open while a call or its
  /// pre-join screen is up (#819).
  pub fn show_failure(&self, i18n: crate::i18n::I18n, failure: &crate::feedback::ActionFailure) {
    self.show_failure_worded(crate::feedback::failure_message(i18n, failure), failure);
  }

  /// [`Self::show_failure`] with the page's own words for it (a meeting guest's, #1990).
  pub fn show_failure_worded(&self, text: String, failure: &crate::feedback::ActionFailure) {
    let is_in_call = self
      .call
      .phase
      .try_get_untracked()
      .is_some_and(|phase| phase != crate::calls::CallPhase::Idle);
    let maybe_action = if failure.kind == FailureKind::Call(CallFailure::EncryptionPending) {
      // The join waited for this device's encryption in vain (#1990): it can be tried again,
      // also once the failed join closed the call screen.
      self
        .call
        .maybe_request
        .try_get_untracked()
        .flatten()
        .map(ToastAction::RetryJoin)
    } else {
      crate::feedback::failure_action(failure)
        .filter(|_| is_in_call)
        .or_else(|| crate::feedback::is_unworded(failure).then_some(ToastAction::CopyDetails))
    };
    self.show_error_with(text, failure.detail.clone(), maybe_action);
  }

  /// Carries out a toast's action and closes the toast, unless its steps stay needed.
  pub fn run_toast_action(&self, toast: u64, action: ToastAction) {
    // Read before the toast closes.
    let maybe_detail = self.toasts.with_untracked(|list| {
      list
        .iter()
        .find(|shown| shown.id == toast)
        .and_then(|shown| match &shown.tone {
          ToastTone::Error { detail } => Some(detail.clone()),
          ToastTone::Info => None,
        })
    });
    if !action.keeps_toast() {
      self.dismiss_toast(toast);
    }
    match action {
      ToastAction::ChooseCamera => self.call.is_camera_menu_open.set(true),
      ToastAction::OpenScreenSettings => crate::external_links::open_screen_recording_settings(),
      ToastAction::OpenCrashReportSettings => self.open_settings_at(SettingsTab::Security),
      ToastAction::OpenReminders => self.open_reminders(),
      ToastAction::RetryJoin(request) => self.call.join(request),
      ToastAction::CopyDetails => {
        if let Some(detail) = maybe_detail {
          crate::components::message_actions::copy_to_clipboard(&detail);
        }
      },
      ToastAction::RemoveFromMeeting { conversation, user } => {
        self.write(|backend| backend.remove_member(conversation, user));
      },
      ToastAction::UseAudioDevice | ToastAction::UndoAudioReturn => {
        let offers = match action {
          ToastAction::UseAudioDevice => self.call.maybe_audio_offer,
          _ => self.call.maybe_audio_undo,
        };
        let Some(offer) = offers.get_untracked() else {
          return;
        };
        offers.set(None);
        let picks = [
          (crate::calls::AudioKind::Microphone, offer.maybe_microphone),
          (crate::calls::AudioKind::Speakers, offer.maybe_speakers),
        ];
        for (kind, maybe_id) in picks {
          if let Some(id) = maybe_id {
            self.choose_audio_device(kind, id);
          }
        }
      },
    }
  }

  fn show_error_with(&self, text: String, detail: String, maybe_action: Option<ToastAction>) {
    let Some(id) = self.next_toast.try_get_value() else {
      return;
    };
    let is_added = self.toasts.try_update(|list| {
      let is_shown = list.iter().any(|shown| {
        shown.text == text && matches!(&shown.tone, ToastTone::Error { detail: shown } if *shown == detail)
      });
      if !is_shown {
        self.next_toast.set_value(id + 1);
        push_capped(
          list,
          Toast {
            id,
            text,
            maybe_undo: None,
            maybe_action,
            tone: ToastTone::Error { detail },
          },
        );
      }
      !is_shown
    });
    if is_added == Some(true) && maybe_action.is_none_or(|action| !action.holds_failure()) {
      self.close_toast_after(id, ERROR_TOAST, || {});
    }
  }

  /// Shows a confirmation that goes away by itself ("Link copied").
  pub fn show_brief_toast(&self, text: String) {
    let toast = self.push_toast(text, None);
    self.close_toast_after(toast, BRIEF_TOAST, || {});
  }

  /// Closes a toast and runs what its end does (an Undo toast commits now). Also called by the
  /// toast timer, which may fire after the shell is gone.
  pub fn dismiss_toast(&self, id: u64) {
    let _ = self.toasts.try_update(|list| list.retain(|toast| toast.id != id));
    // A hold from a toast that went away must not stall the others: nothing is left to point at,
    // and a removed toast takes the focus with it without a `focusout`.
    if self.toasts.try_with_untracked(Vec::is_empty) == Some(true) {
      self.hold_toasts(Hold::Pointer, false);
    }
    if !is_focus_in_toasts() {
      self.hold_toasts(Hold::Focus, false);
    }
    let maybe_end = self.toast_clock.try_update_value(|clock| clock.end(id)).flatten();
    if let Some(end) = maybe_end {
      end();
    }
  }

  /// The page goes away (closed, navigated, frozen or discarded): what the Undo toasts hold back is
  /// done now rather than never.
  pub fn end_timed_toasts(&self) {
    let pending: Vec<u64> = self
      .toast_clock
      .try_with_value(|clock| clock.on_end.keys().copied().collect())
      .unwrap_or_default();
    for toast in pending {
      self.dismiss_toast(toast);
    }
  }

  /// The pointer or focus is on the toasts, or the page is hidden: countdowns stand still (#367).
  pub fn hold_toasts(&self, hold: Hold, is_on: bool) {
    let now = crate::clock::now_ms();
    if self
      .toast_clock
      .try_update_value(|clock| clock.timers.set_hold(hold, is_on, now))
      .is_some()
    {
      self.schedule_toast_wake();
    }
  }

  /// Hides an own message at once and deletes it after the undo window, unless Undo was pressed.
  pub fn delete_with_undo(&self, conversation: ConversationId, message: MessageId, text: String) {
    let state = *self;
    self.hidden_messages.update(|hidden| {
      hidden.insert(message);
    });
    let toast = self.push_toast(text, Some(Undo::RestoreMessage(message)));
    self.close_toast_after(toast, UNDO_WINDOW, move || {
      let is_still_deleted = state
        .hidden_messages
        .try_update(|hidden| hidden.remove(&message))
        .unwrap_or(false);
      if is_still_deleted {
        state.try_write(|backend| backend.delete_message(conversation, message));
      }
    });
  }

  /// Deletes the selected messages of selection mode (issue #2070) as one step: hidden now, one
  /// Undo for all of them, deleted one by one (the single-message path) when the window ends.
  pub fn delete_many_with_undo(&self, conversation: ConversationId, messages: Vec<MessageId>, text: String) {
    if messages.is_empty() {
      return;
    }
    let state = *self;
    // The toast pushed below gets this number: it names the batch.
    let Some(batch) = self.next_toast.try_get_value() else {
      return;
    };
    self
      .hidden_messages
      .update(|hidden| hidden.extend(messages.iter().copied()));
    self.deletion_batches.update_value(|batches| {
      batches.insert(batch, messages);
    });
    let toast = self.push_toast(text, Some(Undo::RestoreMessages(batch)));
    self.close_toast_after(toast, UNDO_WINDOW, move || {
      let maybe_messages = state
        .deletion_batches
        .try_update_value(|batches| batches.remove(&batch))
        .flatten();
      // Taken by the Undo: nothing to delete.
      let Some(messages) = maybe_messages else { return };
      for message in messages {
        let is_still_deleted = state
          .hidden_messages
          .try_update(|hidden| hidden.remove(&message))
          .unwrap_or(false);
        if is_still_deleted {
          state.try_write(|backend| backend.delete_message(conversation, message));
        }
      }
    });
  }

  /// Leaves selection mode if it is in `conversation` (the user left it).
  pub fn end_selection_in(&self, conversation: ConversationId) {
    if self
      .selection
      .try_with_untracked(|selection| selection.is_active_in(conversation))
      .unwrap_or(false)
    {
      self.selection.try_update(|selection| selection.clear());
    }
  }

  /// Undoes the newest toast that offers it (the keyboard way to the Undo button, WCAG 2.2.1).
  /// Returns whether there was one.
  pub fn undo_newest(&self) -> bool {
    let maybe_newest = self
      .toasts
      .try_with_untracked(|list| {
        list
          .iter()
          .rev()
          .find_map(|toast| toast.maybe_undo.map(|undo| (toast.id, undo)))
      })
      .flatten();
    match maybe_newest {
      Some((toast, undo)) => {
        self.undo(toast, undo);
        true
      },
      None => false,
    }
  }

  /// Runs the Undo of a toast and closes it.
  pub fn undo(&self, toast: u64, undo: Undo) {
    match undo {
      Undo::RestoreMessages(batch) => {
        let messages = self
          .deletion_batches
          .try_update_value(|batches| batches.remove(&batch))
          .flatten()
          .unwrap_or_default();
        self.hidden_messages.update(|hidden| {
          for message in &messages {
            hidden.remove(message);
          }
        });
      },
      Undo::RestoreMessage(message) => self.hidden_messages.update(|hidden| {
        hidden.remove(&message);
      }),
      Undo::StayInChannel(conversation) => {
        self.hidden_conversations.update(|hidden| {
          hidden.remove(&conversation);
        });
        self.open_conversation(conversation);
      },
    }
    self.dismiss_toast(toast);
  }

  /// Many conversations went at once (e2ee.md §4.6): told once. Those without a signature that held
  /// stay on this device for now.
  pub fn tell_suspect_deletions(&self, i18n: crate::i18n::I18n) {
    let count = self.read(|backend| backend.suspect_deletions());
    if count > 0 {
      let text = i18n.t_with("deletions-suspect", &[("count", &count.to_string())]);
      self.push_toast(text, None);
      self.try_write(|backend| backend.dismiss_suspect_deletions());
    }
  }

  /// Leaves a channel after the undo window; it disappears from the sidebar at once.
  pub fn leave_with_undo(&self, conversation: ConversationId, text: String, deletes_if_last: bool) {
    let state = *self;
    if self.current_conversation_id() == Some(conversation) {
      let next = self
        .navigable_conversations()
        .into_iter()
        .find(|candidate| candidate.id != conversation);
      match next {
        Some(next) => self.open_conversation(next.id),
        None => self.open_threads(),
      }
    }
    self.hidden_conversations.update(|hidden| {
      hidden.insert(conversation);
    });
    let toast = self.push_toast(text, Some(Undo::StayInChannel(conversation)));
    self.close_toast_after(toast, UNDO_WINDOW, move || {
      let is_still_leaving = state
        .hidden_conversations
        .try_update(|hidden| hidden.remove(&conversation))
        .unwrap_or(false);
      if is_still_leaving {
        state.try_write(|backend| backend.leave_channel(conversation, deletes_if_last));
      }
    });
  }

  /// Conversations as the sidebar shows them: without the ones being left, favorites in the user's
  /// order.
  pub fn sidebar_list(&self, mut list: Vec<Conversation>) -> Vec<Conversation> {
    self
      .hidden_conversations
      .with(|hidden| list.retain(|conversation| !hidden.contains(&conversation.id)));
    if self.settings.prefs.with(|prefs| prefs.sidebar.sort) == SidebarSort::Default {
      self
        .settings
        .favorite_order
        .with(|order| apply_favorite_order(&mut list, order));
    }
    list
  }

  /// What `conversation`'s row shows, by the core's rule and the user's notification choices
  /// (docs/unread-model.md §4.5). Tracks the preferences.
  pub fn row_attention(&self, conversation: &Conversation) -> RowAttention {
    self
      .settings
      .prefs
      .with(|prefs| row_attention(conversation, &prefs.notifications))
  }

  /// The loud and quiet numbers of a list (a collapsed sidebar section), by the core's rule.
  pub fn list_attention(&self, list: &[Conversation]) -> ListAttention {
    self.settings.prefs.with(|prefs| {
      let inputs: Vec<_> = list
        .iter()
        .map(|conversation| attention_input(conversation, &prefs.notifications))
        .collect();
      ListAttention::of(&inputs, &prefs.notifications.attention_policy())
    })
  }

  /// The totals of the rail, the bottom bar, the app badge and the tab title, kept per changed
  /// conversation: a change reads only the conversations it touched (the backend tells which,
  /// [`crate::backend::ChatBackend::conversation_changes`]); a changed notification choice decides every row
  /// again from what is held. Tracks the backend and the preferences.
  pub fn attention_totals(&self) -> AttentionTotals {
    self.settings.prefs.with(|prefs| {
      self.read(|backend| {
        self
          .attention
          .try_update_value(|cache| cache.refresh(backend, &prefs.notifications))
          .unwrap_or_default()
      })
    })
  }

  /// Closes `toast` after `duration` of countdown, which pauses while held; `on_end` runs when it
  /// closes, by the countdown or earlier.
  fn close_toast_after(&self, toast: u64, duration: Duration, on_end: impl FnOnce() + 'static) {
    let now = crate::clock::now_ms();
    let is_alive = self
      .toast_clock
      .try_update_value(|clock| {
        clock.timers.start(toast, duration, now);
        clock.on_end.insert(toast, Box::new(on_end));
      })
      .is_some();
    if is_alive {
      self.schedule_toast_wake();
    }
  }

  /// One browser timer for the nearest deadline; none while the countdowns are held. Native builds
  /// (tests) have no browser timer and drive the countdowns themselves.
  fn schedule_toast_wake(&self) {
    let state = *self;
    let now = crate::clock::now_ms();
    let _ = self.toast_clock.try_update_value(|clock| {
      if let Some(wake) = clock.maybe_wake.take() {
        wake.clear();
      }
      let Some(deadline) = clock.timers.next_deadline() else {
        return;
      };
      let wait = Duration::from_millis(u64::try_from(deadline - now).unwrap_or(0));
      #[cfg(target_arch = "wasm32")]
      match leptos::leptos_dom::helpers::set_timeout_with_handle(move || state.wake_toasts(), wait) {
        Ok(handle) => clock.maybe_wake = Some(handle),
        // Without a timer the toast stays until closed: worse, but nothing is lost.
        Err(_) => tracing::debug!("could not start the toast timer"),
      }
      #[cfg(not(target_arch = "wasm32"))]
      let _ = (state, wait);
    });
  }

  /// The toast timer fired: closes the toasts whose time ran out and waits for the next one.
  #[cfg(target_arch = "wasm32")]
  fn wake_toasts(&self) {
    self.wake_toasts_at(crate::clock::now_ms());
  }

  /// Native builds have no toast timer; tests call this with their own clock.
  #[cfg(any(target_arch = "wasm32", test))]
  fn wake_toasts_at(&self, now: TimestampMs) {
    let expired = self
      .toast_clock
      .try_update_value(|clock| {
        clock.maybe_wake = None;
        clock.timers.take_expired(now)
      })
      .unwrap_or_default();
    for toast in expired {
      self.dismiss_toast(toast);
    }
    self.schedule_toast_wake();
  }

  fn push_toast(&self, text: String, maybe_undo: Option<Undo>) -> u64 {
    let id = self.next_toast.get_value();
    self.next_toast.set_value(id + 1);
    self.toasts.update(|list| {
      push_capped(
        list,
        Toast {
          id,
          text,
          maybe_undo,
          maybe_action: None,
          tone: ToastTone::Info,
        },
      )
    });
    id
  }

  pub fn open_admin(&self, section: AdminSection) {
    self.view.set(MainView::Admin(section));
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  /// Opens the console page of a search hit with that entry selected.
  pub fn open_admin_focus(&self, focus: crate::admin::AdminFocus) {
    let section = match focus {
      crate::admin::AdminFocus::Person { .. } | crate::admin::AdminFocus::GuestsWithoutSponsor => {
        AdminSection::Users
      },
      crate::admin::AdminFocus::Channel { .. } => AdminSection::Channels,
    };
    self.admin_focus.set(Some(focus));
    self.open_admin(section);
  }

  /// Leaves the administration console and returns to the first conversation of the current space.
  pub fn exit_admin(&self) {
    let space = self.space.get_untracked();
    let first = self.read(|backend| {
      backend
        .space_conversations(space)
        .into_iter()
        .next()
        .map(|conv| conv.id)
    });
    match first {
      Some(id) => self.open_conversation(id),
      None => self.open_threads(),
    }
  }

  /// Opens the search page, optionally with a query already filled in.
  /// Opens the top bar's search, the one search for people, threads, channels, spaces and
  /// messages, starting with `query`.
  pub fn open_switcher(&self, query: &str) {
    self.switcher_query.set(query.to_owned());
    self.overlay.set(Overlay::QuickSwitcher);
  }

  /// The `in:` token of the open conversation (`in:#channel`, `in:@person`); `None` when no
  /// conversation is open. The search is scoped to it by default (issue #579).
  pub fn conversation_scope(&self) -> Option<String> {
    let id = self.current_conversation_id()?;
    let conversation = self.read(|backend| backend.conversation(id))?;
    Some(crate::search_scope::scope_token(
      conversation.kind,
      &conversation.name,
    ))
  }

  /// Opens the search limited to the open conversation (a removable chip), or the plain search
  /// when no conversation is open.
  pub fn open_scoped_switcher(&self) {
    let query = self
      .conversation_scope()
      .map(|token| format!("{token} "))
      .unwrap_or_default();
    self.open_switcher(&query);
  }

  pub fn open_search(&self, maybe_query: Option<&str>) {
    if let Some(query) = maybe_query {
      self.search_query.set(query.to_owned());
    }
    self.view.set(MainView::Search);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  pub fn open_directory(&self) {
    self.view.set(MainView::Directory);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  pub fn open_saved(&self) {
    self.view.set(MainView::Saved);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  /// The Saved view on its list of reminders (docs/reminders.md).
  pub fn open_reminders(&self) {
    self.saved_tab.set(SavedTab::Reminders);
    self.open_saved();
  }

  pub fn open_scheduled(&self) {
    self.view.set(MainView::Scheduled);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  pub fn open_drafts(&self) {
    self.view.set(MainView::Drafts);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  /// Opens the conversation or thread a draft belongs to, and its composer takes the focus even
  /// where one otherwise waits for a tap (a phone's keyboard): the user came here to write.
  pub fn open_draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) {
    self.opened_draft.set_value(Some((conversation, maybe_thread)));
    self.open_conversation(conversation);
    if let Some(thread) = maybe_thread {
      self.open_thread(conversation, thread);
    }
  }

  /// Whether this composer is the one [`Self::open_draft`] asked for; asks only once.
  pub fn take_opened_draft(&self, conversation: ConversationId, maybe_thread: Option<ThreadId>) -> bool {
    let is_it = self.opened_draft.get_value() == Some((conversation, maybe_thread));
    if is_it {
      self.opened_draft.set_value(None);
    }
    is_it
  }

  /// Files as a place (#1510): its filters and scopes take the sidebar's place, the list fills the
  /// main column. The place the user came from stays as it was for going back.
  pub fn open_files(&self) {
    self.remember_place_before_destination();
    self.rail.set(RailEntry::Files);
    self.view.set(MainView::Files);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  /// The calendar as a place (docs/calendar.md §10.1): its calendar list takes the sidebar's
  /// place, its views the main column. The place the user came from stays for going back.
  /// Opens the calendar with its editor for a new meeting (docs/calendar.md §6.1).
  pub fn schedule_meeting(&self) {
    self.open_calendar();
    self.calendar_new_meeting.set(true);
  }

  pub fn open_calendar(&self) {
    self.remember_place_before_destination();
    self.rail.set(RailEntry::Calendar);
    self.view.set(MainView::Calendar);
    self.panel.set(SidePanel::Closed);
    if self.overlay.get_untracked() != Overlay::CalendarEditor {
      self.overlay.set(Overlay::None);
    }
  }

  /// Activity as a place (#752): its list takes the sidebar's place, like Chats or a space; the
  /// main column waits for an entry. The place the user came from stays as it was for going back.
  pub fn open_activity(&self) {
    self.remember_place_before_destination();
    self.rail.set(RailEntry::Activity);
    self.view.set(MainView::Activity);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  /// Notes where the user is before Activity or Files, unless they come from the other one: going
  /// back from either returns to the place they left Chats or a space from.
  fn remember_place_before_destination(&self) {
    let rail = self.rail.get_untracked();
    if !rail.is_destination() {
      self.before_destination.set_value(Some(Place {
        rail,
        space: self.space.get_untracked(),
        view: self.view.get_untracked(),
      }));
    }
  }

  /// Opens what an activity entry points at beside the activity list, which stays: the rail keeps
  /// Activity selected and the space the user came from stays the one to go back to.
  pub fn open_from_activity(
    &self,
    conversation: ConversationId,
    message: MessageId,
    maybe_thread: Option<ThreadId>,
  ) {
    self.keeping_activity(|| self.open_message(conversation, message, maybe_thread));
  }

  /// Runs `open` (which may switch the rail to the conversation's place) and stays in Activity.
  fn keeping_activity(&self, open: impl FnOnce()) {
    let space = self.space.get_untracked();
    open();
    self.rail.set(RailEntry::Activity);
    self.space.set(space);
  }

  pub fn open_calls(&self) {
    self.view.set(MainView::Calls);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
    self.write(|backend| backend.refresh_call_history());
  }

  /// Shows a message: in its thread if it is a reply, else in the conversation, scrolled to it.
  pub fn open_message(
    &self,
    conversation: ConversationId,
    message: MessageId,
    maybe_thread: Option<ThreadId>,
  ) {
    self.open_conversation(conversation);
    self.highlight(message);
    if let Some(thread) = maybe_thread {
      self.open_thread(conversation, thread);
    }
    self.linked_message.set(Some(PermalinkTarget {
      conversation,
      message,
      maybe_thread,
    }));
    if maybe_thread.is_some() {
      self.waiting_jump.set(None);
      return;
    }
    self.waiting_jump.set(Some((conversation, message)));
    self.resolve_message_jump(conversation);
  }

  /// Scrolls the conversation's feed to `message` and lights it up (the jump to a reaction).
  pub fn jump_to_message(&self, conversation: ConversationId, message: MessageId) {
    self.highlight(message);
    self.waiting_jump.set(Some((conversation, message)));
    self.resolve_message_jump(conversation);
  }

  /// Turns the waiting jump to a message of `conversation` into a jump to its row once the
  /// backend knows where the row is: an index lookup, never a read of the conversation, and
  /// independent of the rows the feed has loaded. The feed asks again on every backend change
  /// while the answer is on its way; a message that is no feed row asks no jump.
  pub fn resolve_message_jump(&self, conversation: ConversationId) {
    let Some((target, message)) = self.waiting_jump.get() else {
      return;
    };
    if target != conversation {
      return;
    }
    match self.read(|backend| backend.feed_position(conversation, message)) {
      FeedPosition::Pending => {},
      FeedPosition::At(index) => {
        self.waiting_jump.set(None);
        self.jump_to_index.set(Some((conversation, index)));
      },
      FeedPosition::Absent => self.waiting_jump.set(None),
    }
  }

  /// Lights up a message for a moment so the eye finds it after a jump.
  pub fn highlight(&self, message: MessageId) {
    self.highlighted.set(Some(message));
    fade_highlight(*self, message);
  }

  pub fn open_meetings(&self) {
    self.view.set(MainView::Meetings);
    self.panel.set(SidePanel::Closed);
    self.overlay.set(Overlay::None);
  }

  /// The threads the user follows: Activity with its Threads filter (#752).
  pub fn open_threads(&self) {
    self.activity_filter.set(ActivityFilter::Threads);
    self.open_activity();
  }

  pub fn open_thread(&self, conversation: ConversationId, thread: ThreadId) {
    if self
      .linked_message
      .with_untracked(|linked| linked.is_some_and(|linked| linked.maybe_thread != Some(thread)))
    {
      self.linked_message.set(None);
    }
    self.panel.set(SidePanel::Thread { conversation, thread });
  }

  /// Whether one pane shows at a time (phones).
  pub fn is_compact(&self) -> bool {
    get_if_observed(self.layout).is_compact()
  }

  /// How deep the page is in the compact layout (#368); the bottom navigation shows on top-level
  /// pages only.
  pub fn compact_depth(&self) -> CompactDepth {
    compact_depth_for(self.view.get(), self.panel.get())
  }

  /// The pane that fills the window in the compact layout.
  pub fn compact_pane(&self) -> CompactPane {
    compact_pane_for(self.view.get(), self.panel.get())
  }

  /// One level up in the compact layout, where there is no history entry to go back to: from a
  /// side panel to its conversation, from a conversation to the list it is in, from anything else
  /// to Home.
  pub fn go_up(&self) {
    if self.panel.get_untracked() != SidePanel::Closed {
      self.panel.set(SidePanel::Closed);
      return;
    }
    // An entry opened from Activity goes back to its list.
    if self.rail.get_untracked() == RailEntry::Activity {
      self.open_activity();
      return;
    }
    let maybe_space = match self.view.get_untracked() {
      MainView::Conversation(id) => self
        .read(|backend| backend.conversation(id))
        .and_then(|conversation| conversation.maybe_space),
      _ => None,
    };
    match maybe_space {
      Some(space) => self.open_space(space),
      None => self.open_chats(),
    }
  }

  /// Follows a layout change: a space's list has no page of its own in the wider layouts.
  pub fn layout_changed(&self, layout: Layout) {
    if !layout.is_compact() && self.view.get_untracked() == MainView::Space {
      self.open_first_conversation_of(self.space.get_untracked());
    }
  }

  fn show_space_list(&self) {
    self.view.set(MainView::Space);
    self.panel.set(SidePanel::Closed);
  }

  /// Opens the settings dialog: on phones its list of sections, otherwise the first section.
  pub fn open_settings(&self) {
    self.show_settings(SettingsPage::Sections);
  }

  /// Opens the settings dialog on one section.
  pub fn open_settings_at(&self, tab: SettingsTab) {
    self.show_settings(SettingsPage::Section(tab));
  }

  /// The list of sections is a page of its own only on phones; elsewhere it stands beside the
  /// first section.
  fn show_settings(&self, page: SettingsPage) {
    let page = match page {
      SettingsPage::Sections if !self.layout.get_untracked().is_compact() => {
        SettingsPage::Section(SettingsTab::DEFAULT)
      },
      other => other,
    };
    self.settings_page.set(page);
    self.overlay.set(Overlay::Settings);
  }

  pub fn close_overlay(&self) {
    self.overlay.set(Overlay::None);
  }

  /// All conversations of the current sidebar in its order: the DMs on Home,
  /// otherwise the channels of the current space (of every space in the grouped sidebar).
  pub fn navigable_conversations(&self) -> Vec<Conversation> {
    if self.is_list_layout() && self.rail.get() != RailEntry::Activity {
      return self.list_order();
    }
    if self.rail.get() == RailEntry::Chats {
      return self.direct_list();
    }
    let space = self.space.get();
    let is_grouped = self
      .settings
      .prefs
      .with(|prefs| prefs.sidebar.is_grouped_by_space);
    let all = self.sidebar_list(if is_grouped {
      self.read(|backend| {
        backend
          .spaces()
          .into_iter()
          .flat_map(|space| backend.space_conversations(space.id))
          .collect()
      })
    } else {
      self.space_list(space)
    });
    let sort = self.favorites_sort();
    let held = self.held_unread.get_untracked();
    let sections = self.settings.prefs.with(|prefs| {
      let options = self.settings.sidebar_options(held, prefs);
      self.with_favorites_order(sort, |favorites| build_sections_by(&all, &options, favorites))
    });
    sections
      .into_iter()
      .flat_map(|section| section.conversations)
      .collect()
  }

  /// Moves to the previous (-1) or next (+1) conversation in the sidebar.
  pub fn step_conversation(&self, direction: i32) {
    let list = self.navigable_conversations();
    let Some(current) = self.current_conversation_id() else {
      return;
    };
    let Some(position) = list.iter().position(|conversation| conversation.id == current) else {
      return;
    };
    let target = position as i32 + direction;
    if let Some(next) = usize::try_from(target).ok().and_then(|index| list.get(index)) {
      self.open_conversation(next.id);
    }
  }

  /// The route of what the app shows now; the address bar follows it (`history.rs`).
  pub fn route(&self) -> Route {
    if self.overlay.get() == Overlay::Settings {
      return Route::Settings(self.settings_page.get());
    }
    match self.view.get() {
      MainView::Conversation(id) => self.conversation_route(id),
      MainView::Admin(section) => Route::Admin(section),
      MainView::Search => Route::Search,
      MainView::Saved => Route::Saved,
      MainView::Scheduled => Route::Scheduled,
      MainView::Drafts => Route::Drafts,
      MainView::Files => Route::Files,
      MainView::Activity if self.activity_filter.get() == ActivityFilter::Threads => Route::Threads,
      MainView::Activity => Route::Activity,
      MainView::Calls => Route::Calls,
      MainView::Meetings => Route::Meetings,
      MainView::Calendar => Route::Calendar,
      MainView::Directory => Route::People,
      MainView::Home => Route::Home,
      MainView::Space => Route::Space(self.space.get()),
      MainView::GettingStarted => {
        let space = self.space.get();
        let is_known_space = self.rail.get() == RailEntry::Space
          && self.read(|backend| backend.spaces().iter().any(|candidate| candidate.id == space));
        if is_known_space {
          Route::Space(space)
        } else {
          Route::Start
        }
      },
    }
  }

  fn conversation_route(&self, id: ConversationId) -> Route {
    let panel = self.panel.get();
    if let Some(linked) = self.linked_message.get()
      && linked.conversation == id
      && linked.maybe_thread.is_none_or(|thread| {
        panel
          == SidePanel::Thread {
            conversation: id,
            thread,
          }
      })
    {
      return Route::Message {
        conversation: id,
        message: linked.message,
        maybe_thread: linked.maybe_thread,
      };
    }
    if let SidePanel::Thread { conversation, thread } = panel
      && conversation == id
    {
      return Route::Thread { conversation, thread };
    }
    match self.read(|backend| backend.conversation(id)) {
      Some(conversation) => match conversation.maybe_space {
        Some(space) => Route::Channel { space, channel: id },
        None if conversation.kind.is_direct_like() => Route::Direct(id),
        None => Route::Conversation(id),
      },
      None => Route::Conversation(id),
    }
  }

  /// Shows the place a URL names. Something that hasn't loaded yet is waited for while nothing has
  /// loaded at all; anything else that can't be opened falls back to Home with a notice.
  pub fn follow_route(&self, route: Route) -> RouteOutcome {
    // Called from outside reactive scopes (start, popstate, data arriving), like event handlers.
    let outcome = untrack(|| self.follow_route_now(route));
    if outcome != RouteOutcome::Waiting {
      self.is_restoring.set_value(false);
    }
    outcome
  }

  /// Reopens the place the desktop app was closed in (#721), and the message the user was reading
  /// there. Like [`Self::follow_route`], except that a place that is gone or no longer allowed
  /// falls back to the start without a notice.
  pub fn restore_route(
    &self,
    route: Route,
    maybe_reading: Option<crate::last_place::ReadingPosition>,
  ) -> RouteOutcome {
    self.is_restoring.set_value(true);
    self.restored_reading.set_value(maybe_reading);
    self.follow_route(route)
  }

  /// The index of the message the user was reading in `conversation` when the app closed, once:
  /// its feed starts there. `None` if there was none or it isn't loaded.
  pub fn take_restored_reading(&self, conversation: ConversationId) -> Option<usize> {
    let reading = self
      .restored_reading
      .try_get_value()
      .flatten()
      .filter(|reading| reading.conversation == conversation)?;
    self.restored_reading.set_value(None);
    self.read(|backend| {
      let count = backend.message_count(conversation);
      backend
        .messages(conversation, 0, count)
        .iter()
        .position(|message| message.id == reading.message)
    })
  }

  fn follow_route_now(&self, route: Route) -> RouteOutcome {
    let before = self.route_untracked();
    let outcome = match self.open_route(route) {
      RouteOutcome::Shown => RouteOutcome::Shown,
      RouteOutcome::Waiting | RouteOutcome::Unavailable if self.has_loaded_data() => {
        self.show_unavailable_route();
        RouteOutcome::Unavailable
      },
      RouteOutcome::Waiting | RouteOutcome::Unavailable => RouteOutcome::Waiting,
    };
    let maybe_pending = (outcome == RouteOutcome::Waiting).then_some(route);
    if self.pending_route.get_untracked() != maybe_pending {
      self.pending_route.set(maybe_pending);
    }
    if self.route_untracked() != before {
      self.follows_url.set_value(true);
    }
    outcome
  }

  /// Stops waiting for `route` if it never loaded: Home with a notice.
  pub fn give_up_route(&self, route: Route) {
    // Called by a timer, which may fire after the shell is gone.
    if self.pending_route.try_get_untracked() != Some(Some(route)) {
      return;
    }
    self.pending_route.set(None);
    self.reject_route();
  }

  /// A URL that is no route at all, or one that can't be shown: Home with a notice.
  pub fn reject_route(&self) {
    self.show_unavailable_route();
    self.follows_url.set_value(true);
  }

  /// Forgets a route that was still waiting, because the user went somewhere else meanwhile.
  pub fn cancel_pending_route(&self) {
    self.is_restoring.set_value(false);
    if self.pending_route.get_untracked().is_some() {
      self.pending_route.set(None);
    }
  }

  /// Whether the last changes came from following a URL; reading it resets it.
  pub fn take_follows_url(&self) -> bool {
    let follows = self.follows_url.get_value();
    self.follows_url.set_value(false);
    follows
  }

  /// [`AppState::route`] without subscribing the caller.
  pub fn route_untracked(&self) -> Route {
    untrack(|| self.route())
  }

  /// Opens the place of a route. `Waiting` means it names something this device doesn't know (yet).
  fn open_route(&self, route: Route) -> RouteOutcome {
    if !matches!(route, Route::Settings(_)) && self.overlay.get_untracked() == Overlay::Settings {
      self.overlay.set(Overlay::None);
    }
    match route {
      Route::Start => self.open_start(),
      Route::Home => self.open_chats(),
      Route::Space(space) => {
        if !self.read(|backend| backend.spaces().iter().any(|candidate| candidate.id == space)) {
          // The link of an open space the user isn't in yet: offer to join it.
          if self.read(|backend| {
            backend
              .joinable_spaces()
              .iter()
              .any(|candidate| candidate.id == space)
          }) {
            self.open_start();
            self.overlay.set(Overlay::BrowseSpaces(Some(space)));
            return RouteOutcome::Shown;
          }
          return RouteOutcome::Waiting;
        }
        self.space.set(space);
        self.rail.set(RailEntry::Space);
        if self.is_compact() {
          self.show_space_list();
        } else {
          self.open_first_conversation_of(space);
        }
      },
      Route::Channel { channel: id, .. } | Route::Conversation(id) | Route::Direct(id) => {
        if !self.is_known_conversation(id) {
          return RouteOutcome::Waiting;
        }
        self.open_conversation(id);
        self.panel.set(SidePanel::Closed);
      },
      Route::Thread { conversation, thread } => {
        if !self.is_known_conversation(conversation) {
          return RouteOutcome::Waiting;
        }
        self.open_conversation(conversation);
        self.open_thread(conversation, thread);
      },
      Route::Message {
        conversation,
        message,
        maybe_thread,
      } => {
        if !self.is_known_conversation(conversation) {
          return RouteOutcome::Waiting;
        }
        if maybe_thread.is_none() {
          self.panel.set(SidePanel::Closed);
        }
        self.open_message(conversation, message, maybe_thread);
      },
      Route::Threads => self.open_threads(),
      Route::Activity => {
        // The address of Activity is the one of every filter but Threads, which has its own.
        if self.activity_filter.get_untracked() == ActivityFilter::Threads {
          self.activity_filter.set(ActivityFilter::All);
        }
        self.open_activity();
      },
      Route::Calls => self.open_calls(),
      Route::Meetings => self.open_meetings(),
      Route::Meeting(meeting) => {
        self.open_meetings();
        self.maybe_meeting_link.set(Some(meeting));
      },
      Route::People => self.open_directory(),
      Route::Saved => self.open_saved(),
      Route::Scheduled => self.open_scheduled(),
      Route::Drafts => self.open_drafts(),
      Route::Files => self.open_files(),
      Route::Calendar => self.open_calendar(),
      Route::Search => self.open_search(None),
      Route::Settings(page) => self.show_settings(page),
      Route::Admin(section) => {
        if !self.read(|backend| backend.my_role()).includes(&Role::Admin) {
          return RouteOutcome::Unavailable;
        }
        self.open_admin(section);
      },
    }
    RouteOutcome::Shown
  }

  /// Where the app starts: the first channel, else Home with the welcome page (as
  /// [`start_position`] does on startup).
  fn open_start(&self) {
    if self.is_compact() {
      self.open_chats();
      return;
    }
    let first = self.read(|backend| {
      let space = backend.spaces().into_iter().next()?;
      let conversation = backend.space_conversations(space.id).into_iter().next()?;
      Some(conversation.id)
    });
    match first {
      Some(conversation) => self.open_conversation(conversation),
      None => {
        let (_, rail, view) = start_position(None);
        self.rail.set(rail);
        self.view.set(view);
        self.panel.set(SidePanel::Closed);
      },
    }
  }

  fn show_unavailable_route(&self) {
    // A reopened place that is gone (left, deleted, no longer allowed): the usual start, quietly.
    if self.is_restoring.get_value() {
      self.is_restoring.set_value(false);
      self.restored_reading.set_value(None);
      self.open_start();
      return;
    }
    self.open_chats();
    self.unavailable_routes.update(|count| *count += 1);
  }

  fn is_known_conversation(&self, id: ConversationId) -> bool {
    self.read(|backend| backend.conversation(id)).is_some()
  }

  /// Whether any spaces or DMs have arrived from the server: from then on, a missing ID is not just
  /// late. Stored lists of a cached start don't count: a conversation the user was added to while
  /// the app was closed arrives with the catch-up.
  fn has_loaded_data(&self) -> bool {
    self.is_caught_up.get_value()
      && self.read(|backend| !backend.spaces().is_empty() || !backend.direct_conversations().is_empty())
  }

  /// The app runs on a core whose gateway connection hasn't caught up yet (`history.rs`).
  pub fn await_catch_up(&self) {
    self.is_caught_up.set_value(false);
  }

  /// Whether a route waits for the core's catch-up ([`Self::await_catch_up`]); `false` once the
  /// shell is gone.
  pub fn is_awaiting_catch_up(&self) -> bool {
    self.is_caught_up.try_get_value() == Some(false)
  }

  /// The core's gateway connection caught up: a route still waiting is
  /// followed again, now against the server's lists.
  pub fn caught_up(&self) {
    // Called from a core event, possibly after the shell is gone.
    if !self.is_awaiting_catch_up() {
      return;
    }
    self.is_caught_up.set_value(true);
    if let Some(route) = self.pending_route.get_untracked() {
      self.follow_route(route);
    }
  }
}

thread_local! {
  /// The page's app state, for [`use_app_state`] outside the components (see there).
  static PROVIDED: Cell<Option<AppState>> = const { Cell::new(None) };
}

impl AppState {
  /// Provides the state to the components below and keeps it as the page's app state.
  pub fn provide(self) {
    provide_context(self);
    PROVIDED.with(|provided| provided.set(Some(self)));
  }
}

/// The app state of the component this runs in. Code that runs later (a task, a timer, a listener)
/// takes the state along instead: there is no component around it. Should one still look it up
/// there, it gets the page's state (while it lives) and the log names the caller, where an
/// `expect_context` killed the page (#2226).
#[track_caller]
pub fn use_app_state() -> AppState {
  if let Some(state) = use_context::<AppState>() {
    return state;
  }
  let caller = std::panic::Location::caller();
  match PROVIDED.with(Cell::get).filter(AppState::is_alive) {
    Some(state) => {
      tracing::warn!(%caller, "the app state was looked up outside a component");
      state
    },
    // Invariant: the app and the guest meeting provide a state before any component runs; nothing
    // else can be done without one.
    None => panic!("no app state for {caller}: neither a component's nor the page's"),
  }
}

impl SettingsTab {
  /// In the order of the section list.
  pub const ALL: [SettingsTab; 9] = [
    Self::Account,
    Self::Appearance,
    Self::Notifications,
    Self::Preferences,
    Self::Keyboard,
    Self::AudioVideo,
    Self::Devices,
    Self::Security,
    Self::About,
  ];
  /// The section the dialog opens with beside the list.
  pub const DEFAULT: SettingsTab = Self::Account;

  pub fn slug(self) -> &'static str {
    match self {
      Self::Account => "account",
      Self::Appearance => "appearance",
      Self::Notifications => "notifications",
      Self::Preferences => "preferences",
      Self::Keyboard => "keyboard",
      Self::AudioVideo => "audio-video",
      Self::Devices => "devices",
      Self::Security => "security",
      Self::About => "about",
    }
  }

  /// The section of a path segment, including the tabs before #327, so old links keep working.
  pub fn from_slug(slug: &str) -> Option<Self> {
    let legacy = match slug {
      "display" => Some(Self::Appearance),
      "sidebar" | "language" => Some(Self::Preferences),
      "privacy" => Some(Self::Security),
      "calls" => Some(Self::AudioVideo),
      "advanced" => Some(Self::About),
      _ => None,
    };
    legacy.or_else(|| Self::ALL.into_iter().find(|tab| tab.slug() == slug))
  }
}

/// `list` with the newest activity first; conversations without any keep their order after them.
fn by_recent_activity(backend: &dyn Backend, list: Vec<Conversation>) -> Vec<Conversation> {
  let mut timed: Vec<(Option<TimestampMs>, Conversation)> = list
    .into_iter()
    .map(|conversation| (backend.last_activity(conversation.id), conversation))
    .collect();
  timed.sort_by(|(a, _), (b, _)| b.cmp(a));
  timed.into_iter().map(|(_, conversation)| conversation).collect()
}

/// Whether `members` are exactly `users` plus (optionally) `me`.
fn has_exactly(members: &[UserId], users: &[UserId], me: UserId) -> bool {
  users.iter().all(|user| members.contains(user))
    && members
      .iter()
      .all(|member| *member == me || users.contains(member))
}

/// Whether the keyboard focus is on a toast (native builds have no focus).
fn is_focus_in_toasts() -> bool {
  #[cfg(target_arch = "wasm32")]
  {
    web_sys::window()
      .and_then(|window| window.document())
      .and_then(|document| document.active_element())
      .and_then(|element| element.closest(".toasts").ok().flatten())
      .is_some()
  }
  #[cfg(not(target_arch = "wasm32"))]
  {
    false
  }
}

/// Adds a toast and closes the oldest beyond [`MAX_TOASTS`]. Toasts with an Undo stay: closing
/// one would take away the only way back.
fn push_capped(list: &mut Vec<Toast>, toast: Toast) {
  list.push(toast);
  while list.len() > MAX_TOASTS {
    let Some(oldest) = list.iter().position(|toast| toast.maybe_undo.is_none()) else {
      break;
    };
    list.remove(oldest);
  }
}

/// Takes the highlight of `message` away after [`HIGHLIGHT_DURATION`], unless another message
/// took it meanwhile.
#[cfg(target_arch = "wasm32")]
fn fade_highlight(state: AppState, message: MessageId) {
  use crate::reactive::SetIfAlive;
  set_timeout(
    move || {
      if state.highlighted.try_get_untracked() == Some(Some(message)) {
        state.highlighted.set_if_alive(None);
      }
    },
    HIGHLIGHT_DURATION,
  );
}

/// Timers run in the page only: host tests keep the highlight.
#[cfg(not(target_arch = "wasm32"))]
fn fade_highlight(_state: AppState, _message: MessageId) {}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mock::MockBackend;
  use crate::model::thread_id_of;
  use crate::route::HistoryStep;

  const NOW: TimestampMs = 1_792_584_000_000;

  #[test]
  fn without_a_channel_the_app_starts_on_home_with_the_welcome_page() {
    let (_, rail, view) = start_position(None);
    assert_eq!(rail, RailEntry::Chats);
    assert_eq!(view, MainView::GettingStarted);
  }

  #[test]
  fn with_a_channel_the_app_starts_in_its_space() {
    let space: SpaceId = id_from_raw(7);
    let conversation: ConversationId = id_from_raw(9);
    assert_eq!(
      start_position(Some((space, conversation))),
      (space, RailEntry::Space, MainView::Conversation(conversation))
    );
  }

  #[test]
  fn home_without_dms_welcomes_an_empty_workspace() {
    assert_eq!(home_view_without_dms(false), MainView::GettingStarted);
    assert_eq!(home_view_without_dms(true), MainView::Home);
  }

  #[test]
  fn the_remembered_conversation_reopens_only_while_it_exists() {
    let (kept, gone): (ConversationId, ConversationId) = (id_from_raw(1), id_from_raw(2));
    assert_eq!(
      remembered_conversation([kept, id_from_raw(3)], Some(kept)),
      Some(kept)
    );
    assert_eq!(remembered_conversation([kept], Some(gone)), None);
    assert_eq!(remembered_conversation([kept], None), None);
  }

  /// #701: a space lists the DMs with its people too, and no total counts them twice.
  mod space_direct_messages {
    use super::*;

    #[test]
    fn the_space_lists_its_channels_then_the_dms_with_its_people() {
      let state = test_state();
      let (space, _) = first_channel(&state);
      let channels = state.read(|backend| backend.space_conversations(space));
      let list = state.space_list(space);
      assert_eq!(&list[..channels.len()], &channels[..]);
      let dms = &list[channels.len()..];
      assert!(!dms.is_empty());
      assert!(dms.iter().all(|conversation| conversation.kind.is_direct_like()));
      // The notes to self belong to no space.
      assert!(dms.iter().all(|conversation| !conversation.is_notes_to_self));
    }

    #[test]
    fn a_dm_opened_in_the_space_stays_there() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      state.open_conversation(channel);
      let dm = state
        .space_list(space)
        .last()
        .map(|conversation| conversation.id)
        .unwrap();
      state.open_conversation(dm);
      assert_eq!(state.rail.get_untracked(), RailEntry::Space);
      assert_eq!(state.space.get_untracked(), space);
      assert_eq!(state.view.get_untracked(), MainView::Conversation(dm));
    }

    #[test]
    fn the_setting_takes_them_out() {
      let state = test_state();
      let (space, _) = first_channel(&state);
      state
        .settings
        .prefs
        .update(|prefs| prefs.sidebar.shows_space_dms = false);
      assert_eq!(
        state.space_list(space),
        state.read(|backend| backend.space_conversations(space))
      );
    }

    #[test]
    fn the_space_lists_unread_dms_and_the_totals_count_them_once() {
      let state = test_state();
      let (space, _) = first_channel(&state);
      let channels = state.read(|backend| backend.space_conversations(space));
      let listed = state.space_list(space);
      assert!(state.list_attention(&listed).loud > state.list_attention(&channels).loud);
      let totals = state.attention_totals();
      let direct = state.read(|backend| backend.direct_conversations());
      // Each DM once in the totals, however many spaces show it.
      assert_eq!(totals.chats, state.list_attention(&direct).loud);
      assert!(totals.everywhere() >= totals.chats);
    }
  }

  mod state_to_route {
    use super::*;

    #[test]
    fn a_channel_is_named_with_its_space() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      state.open_conversation(channel);
      assert_eq!(state.route(), Route::Channel { space, channel });
    }

    #[test]
    fn a_dm_has_its_own_path() {
      let state = test_state();
      let dm = first_dm(&state);
      state.open_conversation(dm);
      assert_eq!(state.route(), Route::Direct(dm));
    }

    #[test]
    fn an_open_thread_is_part_of_the_route() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      let thread = thread_id_of(id_from_raw(42));
      state.open_conversation(channel);
      state.open_thread(channel, thread);
      assert_eq!(
        state.route(),
        Route::Thread {
          conversation: channel,
          thread
        }
      );
      state.panel.set(SidePanel::Closed);
      assert!(matches!(state.route(), Route::Channel { .. }));
    }

    #[test]
    fn pages_and_the_settings_dialog_have_routes() {
      let state = test_state();
      state.open_directory();
      assert_eq!(state.route(), Route::People);
      state.open_admin(AdminSection::Audit);
      assert_eq!(state.route(), Route::Admin(AdminSection::Audit));
      state.open_settings();
      assert_eq!(
        state.route(),
        Route::Settings(SettingsPage::Section(SettingsTab::DEFAULT))
      );
      state
        .settings_page
        .set(SettingsPage::Section(SettingsTab::AudioVideo));
      assert_eq!(
        state.route(),
        Route::Settings(SettingsPage::Section(SettingsTab::AudioVideo))
      );
      state.close_overlay();
      assert_eq!(state.route(), Route::Admin(AdminSection::Audit));
    }

    #[test]
    fn the_search_route_never_carries_the_query() {
      let state = test_state();
      state.open_search(Some("in:#general secret plans"));
      assert_eq!(state.route(), Route::Search);
      assert_eq!(state.route().path(), "/search");
    }
  }

  mod route_to_state {
    use super::*;

    #[test]
    fn every_page_route_opens_its_page_and_reads_back() {
      let state = test_state();
      for route in [
        Route::Threads,
        Route::Activity,
        Route::Calls,
        Route::Meetings,
        Route::People,
        Route::Saved,
        Route::Scheduled,
        Route::Drafts,
        Route::Files,
        Route::Calendar,
        Route::Search,
        Route::Settings(SettingsPage::Section(SettingsTab::Security)),
        Route::Admin(AdminSection::Users),
      ] {
        assert_eq!(state.follow_route(route), RouteOutcome::Shown, "{route:?}");
        assert_eq!(state.route(), route);
      }
    }

    #[test]
    fn a_meeting_link_opens_the_meetings_screen_and_hands_the_meeting_over() {
      let state = test_state();
      let meeting: MeetingId = crate::model::id_from_raw(5_000_005);
      let handle = crate::route::MeetingHandle::Id(meeting);
      assert_eq!(state.follow_route(Route::Meeting(handle)), RouteOutcome::Shown);
      assert_eq!(state.route(), Route::Meetings);
      assert_eq!(state.maybe_meeting_link.get_untracked(), Some(handle));
    }

    #[test]
    fn a_conversation_route_opens_it_in_its_canonical_spelling() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      state.open_threads();
      assert_eq!(
        state.follow_route(Route::Conversation(channel)),
        RouteOutcome::Shown
      );
      assert_eq!(state.route(), Route::Channel { space, channel });
      assert!(state.take_follows_url(), "the URL is replaced, not pushed");
      assert!(!state.take_follows_url(), "taking it resets it");
    }

    #[test]
    fn a_thread_route_opens_the_thread() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      let route = Route::Thread {
        conversation: channel,
        thread: thread_id_of(id_from_raw(42)),
      };
      assert_eq!(state.follow_route(route), RouteOutcome::Shown);
      assert_eq!(state.route(), route);
    }

    #[test]
    fn leaving_settings_by_route_closes_the_dialog() {
      let state = test_state();
      let dm = first_dm(&state);
      state.follow_route(Route::Settings(SettingsPage::Section(SettingsTab::Appearance)));
      assert_eq!(state.overlay.get(), Overlay::Settings);
      state.follow_route(Route::Direct(dm));
      assert_eq!(state.overlay.get(), Overlay::None);
      assert_eq!(state.route(), Route::Direct(dm));
    }

    #[test]
    fn the_link_of_an_open_space_offers_to_join_it() {
      let state = test_state();
      let open = state
        .read(|backend| backend.joinable_spaces())
        .first()
        .map(|space| space.id)
        .expect("demo data has an open space to join");
      assert_eq!(state.follow_route(Route::Space(open)), RouteOutcome::Shown);
      assert_eq!(state.overlay.get_untracked(), Overlay::BrowseSpaces(Some(open)));
    }

    #[test]
    fn a_space_route_lands_in_its_first_channel() {
      let state = test_state();
      let spaces = state.read(|backend| backend.spaces());
      let second = spaces
        .get(1)
        .map(|space| space.id)
        .expect("demo data has two spaces");
      let first_channel = state.read(|backend| backend.space_conversations(second))[0].id;
      state.open_threads();
      assert_eq!(state.follow_route(Route::Space(second)), RouteOutcome::Shown);
      assert_eq!(
        state.route(),
        Route::Channel {
          space: second,
          channel: first_channel
        }
      );
    }

    #[test]
    fn an_unknown_id_falls_back_to_home_with_a_notice() {
      let state = test_state();
      let unknown: ConversationId = id_from_raw(999_999_999);
      for route in [
        Route::Conversation(unknown),
        Route::Direct(unknown),
        Route::Space(id_from_raw(999_999_999)),
        Route::Thread {
          conversation: unknown,
          thread: thread_id_of(id_from_raw(1)),
        },
      ] {
        let before = state.unavailable_routes.get();
        state.open_threads();
        assert_eq!(state.follow_route(route), RouteOutcome::Unavailable, "{route:?}");
        assert_eq!(state.unavailable_routes.get(), before + 1, "{route:?}");
        assert_eq!(state.rail.get(), RailEntry::Chats, "{route:?}");
        assert_eq!(
          state.pending_route.get(),
          None,
          "loaded data: nothing to wait for"
        );
      }
    }

    /// A cached start (#778) shows the stored lists before the core caught up: a conversation
    /// they lack may be one the user was added to meanwhile, so it is waited for until then.
    #[test]
    fn an_unknown_id_waits_for_the_catch_up_of_a_cached_start() {
      let state = test_state();
      let unknown: ConversationId = id_from_raw(999_999_999);
      let route = Route::Conversation(unknown);
      state.await_catch_up();
      assert_eq!(state.follow_route(route), RouteOutcome::Waiting);
      assert_eq!(state.pending_route.get(), Some(route));
      assert_eq!(state.unavailable_routes.get(), 0);
      state.caught_up();
      assert_eq!(
        state.pending_route.get(),
        None,
        "followed again after the catch-up"
      );
      assert_eq!(state.unavailable_routes.get(), 1, "still unknown: the notice");
      assert!(!state.is_awaiting_catch_up());
    }

    #[test]
    fn a_rejected_url_shows_home_with_a_notice() {
      let state = test_state();
      state.reject_route();
      assert_eq!(state.unavailable_routes.get(), 1);
      assert_eq!(state.rail.get(), RailEntry::Chats);
      assert!(state.take_follows_url());
    }

    #[test]
    fn giving_up_only_drops_the_route_still_waited_for() {
      let state = test_state();
      let waited: Route = Route::Direct(id_from_raw(5));
      state.give_up_route(waited);
      assert_eq!(state.unavailable_routes.get(), 0, "nothing was waiting");
      state.pending_route.set(Some(waited));
      state.give_up_route(Route::Threads);
      assert_eq!(state.pending_route.get(), Some(waited));
      state.give_up_route(waited);
      assert_eq!(state.pending_route.get(), None);
      assert_eq!(state.unavailable_routes.get(), 1);
    }

    #[test]
    fn a_reopened_place_that_is_gone_starts_quietly() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      let unknown: ConversationId = id_from_raw(999_999_999);
      state.open_threads();
      assert_eq!(
        state.restore_route(Route::Conversation(unknown), None),
        RouteOutcome::Unavailable
      );
      assert_eq!(
        state.unavailable_routes.get(),
        0,
        "no notice for a place that went"
      );
      assert_eq!(
        state.route(),
        Route::Channel { space, channel },
        "the usual start"
      );
      // Only the reopened place is quiet: a link to something gone still says so.
      state.follow_route(Route::Conversation(unknown));
      assert_eq!(state.unavailable_routes.get(), 1);
    }

    #[test]
    fn a_reopened_place_opens_with_its_reading_position() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      let messages = state.read(|backend| backend.messages(channel, 0, backend.message_count(channel)));
      let reading = crate::last_place::ReadingPosition {
        conversation: channel,
        message: messages[0].id,
      };
      state.open_threads();
      assert_eq!(
        state.restore_route(Route::Channel { space, channel }, Some(reading)),
        RouteOutcome::Shown
      );
      assert_eq!(state.route(), Route::Channel { space, channel });
      assert_eq!(
        state.take_restored_reading(id_from_raw(999_999_999)),
        None,
        "another feed"
      );
      assert_eq!(state.take_restored_reading(channel), Some(0));
      assert_eq!(state.take_restored_reading(channel), None, "taken once");
    }

    #[test]
    fn the_start_route_opens_the_first_channel() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      state.open_threads();
      assert_eq!(state.follow_route(Route::Start), RouteOutcome::Shown);
      assert_eq!(state.route(), Route::Channel { space, channel });
    }

    #[test]
    fn the_start_route_without_a_channel_opens_home_with_the_welcome_page() {
      let backend: Rc<dyn Backend> = Rc::new(MockBackend::empty_workspace(NOW));
      let state = AppState::new(backend, Settings::for_tests(), None);
      state.open_threads();
      state.rail.set(RailEntry::Space);
      assert_eq!(state.follow_route(Route::Start), RouteOutcome::Shown);
      assert_eq!(state.rail.get(), RailEntry::Chats);
      assert_eq!(state.view.get(), MainView::GettingStarted);
      assert_eq!(state.route(), Route::Start);
    }

    #[test]
    fn the_first_conversation_after_startup_data_replaces_the_start_entry() {
      let backend: Rc<dyn Backend> = Rc::new(MockBackend::new(NOW));
      // Started before any data had arrived: the getting-started page under `/`.
      let state = AppState::new(backend, Settings::for_tests(), None);
      assert_eq!(state.route(), Route::Start);
      assert!(!state.take_follows_url());
      state.backend_changed();
      let (space, channel) = first_channel(&state);
      let next = state.route();
      assert_eq!(next, Route::Channel { space, channel });
      let is_redirect = state.take_follows_url();
      assert!(is_redirect, "the URL is replaced, not pushed");
      assert_eq!(
        HistoryStep::between(&Route::Start, &next, is_redirect),
        HistoryStep::Replace
      );
    }

    #[test]
    fn data_arriving_later_leaves_the_history_alone() {
      let state = test_state();
      state.open_threads();
      assert!(!state.take_follows_url());
      state.backend_changed();
      assert_eq!(state.route(), Route::Threads);
      assert!(!state.take_follows_url(), "nothing was redirected");
    }
  }

  /// #954: what the five views are scoped to follows the sidebar.
  mod view_scope {
    use teamcraft_client_api::space_scope::{
      calls_of_space, files_of_everything, files_of_space, saved_items_of_space,
    };

    use super::*;

    #[test]
    fn a_selected_space_scopes_the_views_and_switching_keeps_the_view() {
      let state = test_state();
      let spaces = state.read(|backend| backend.spaces());
      let (first, second) = (spaces[0].id, spaces[1].id);
      state.open_space(first);
      state.open_saved();
      assert_eq!(state.maybe_scoped_space(), Some(first));
      state.open_space(second);
      assert_eq!(state.maybe_scoped_space(), Some(second));
      assert_eq!(state.view.get(), MainView::Saved);
      assert_eq!(state.scoped_space_name(), Some(spaces[1].name.clone()));
    }

    #[test]
    fn a_draft_opens_its_place_and_its_composer_takes_the_focus_once() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      let thread = teamcraft_client_api::model::id_from_raw::<ThreadId>(5);
      state.open_drafts();
      assert_eq!(state.view.get(), MainView::Drafts);
      state.open_draft(channel, Some(thread));
      assert_eq!(state.view.get(), MainView::Conversation(channel));
      assert_eq!(
        state.panel.get(),
        SidePanel::Thread {
          conversation: channel,
          thread
        }
      );
      assert!(
        !state.take_opened_draft(channel, None),
        "the conversation's composer stays out"
      );
      assert!(state.take_opened_draft(channel, Some(thread)));
      assert!(!state.take_opened_draft(channel, Some(thread)), "only once");
    }

    #[test]
    fn a_conversations_row_is_marked_until_its_draft_is_gone() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      let preview = |state: &AppState| {
        state
          .read(|backend| backend.conversation(channel))
          .and_then(|conv| conv.maybe_draft_preview)
      };
      assert_eq!(preview(&state), None);
      state.write(|backend| backend.set_draft(channel, None, "half a thought"));
      assert_eq!(preview(&state).as_deref(), Some("half a thought"));
      assert_eq!(state.read(|backend| backend.drafts(None)).len(), 1);
      state.write(|backend| backend.set_draft(channel, None, ""));
      assert_eq!(preview(&state), None);
      assert!(state.read(|backend| backend.drafts(None)).is_empty());
    }

    #[test]
    fn home_activity_and_the_grouped_sidebar_show_everything() {
      let state = test_state();
      let (space, _) = first_channel(&state);
      state.open_space(space);
      state.open_chats();
      assert_eq!(state.maybe_scoped_space(), None);
      state.open_space(space);
      state.open_activity();
      assert_eq!(state.maybe_scoped_space(), None);
      state.open_space(space);
      state
        .settings
        .prefs
        .update(|prefs| prefs.sidebar.is_grouped_by_space = true);
      assert_eq!(state.maybe_scoped_space(), None);
    }

    #[test]
    fn the_list_layout_has_no_selected_space_even_with_a_channel_open() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      state
        .settings
        .prefs
        .update(|prefs| prefs.sidebar.layout = SidebarLayout::List);
      state.open_conversation(channel);
      assert_eq!(state.rail.get(), RailEntry::Space);
      assert_eq!(state.maybe_scoped_space(), None);
    }

    #[test]
    fn files_and_calls_of_a_space_are_those_of_its_conversations() {
      let state = test_state();
      state.read(|backend| {
        let spaces = backend.spaces();
        let with_files = spaces
          .iter()
          .find(|space| !files_of_space(backend, space.id).is_empty())
          .expect("the mock has files in a channel");
        let other = spaces
          .iter()
          .find(|space| space.id != with_files.id)
          .expect("several spaces");
        assert!(files_of_space(backend, other.id).is_empty());
        assert_eq!(
          files_of_space(backend, with_files.id).len(),
          files_of_everything(backend).len()
        );
        // The mock's calls are all in a direct message, which is in no space.
        assert!(!backend.call_history().is_empty());
        assert!(
          spaces
            .iter()
            .all(|space| calls_of_space(backend, space.id).is_empty())
        );
      });
    }

    #[test]
    fn saved_messages_of_a_space_are_those_of_its_conversations() {
      let state = test_state();
      let spaces = state.read(|backend| backend.spaces());
      let (space, other) = (spaces[0].id, spaces[1].id);
      let (conversation, message) = state.read(|backend| {
        backend
          .space_conversations(space)
          .into_iter()
          .find_map(|conversation| {
            let found = backend.messages(conversation.id, 0, 1).into_iter().next()?;
            Some((conversation.id, found.id))
          })
          .expect("the mock's first space has messages")
      });
      state.write(|backend| backend.set_saved(conversation, message, true));
      state.read(|backend| {
        let ids = |space| -> Vec<MessageId> {
          saved_items_of_space(backend, space)
            .into_iter()
            .map(|item| item.message.id)
            .collect()
        };
        assert!(ids(space).contains(&message));
        assert!(!ids(other).contains(&message));
      });
    }
  }

  /// Issue #322: the core answers, a timer fires or the backend reports a change after the shell
  /// was unmounted (sign-out, a new session). Nothing may panic then.
  /// #1151: the list layout keeps the rail's moves, and its list and navigation take everything.
  mod list_layout {
    use super::*;
    use crate::prefs::SidebarLayout;

    fn in_list_layout() -> AppState {
      let state = test_state();
      state
        .settings
        .prefs
        .update(|prefs| prefs.sidebar.layout = SidebarLayout::List);
      state
    }

    #[test]
    fn chats_stays_on_the_channel_that_is_open() {
      let state = in_list_layout();
      let (_, channel) = first_channel(&state);
      state.open_conversation(channel);
      state.open_chats();
      assert_eq!(state.rail.get(), RailEntry::Chats);
      assert_eq!(state.view.get(), MainView::Conversation(channel));
    }

    #[test]
    fn in_the_spaces_layout_chats_leaves_a_channel_as_before() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      state.open_conversation(channel);
      state.open_chats();
      assert_ne!(state.view.get(), MainView::Conversation(channel));
    }

    #[test]
    fn moving_through_conversations_goes_over_dms_and_all_spaces() {
      let state = in_list_layout();
      let order: HashSet<ConversationId> = state
        .navigable_conversations()
        .into_iter()
        .map(|conversation| conversation.id)
        .collect();
      assert!(order.contains(&first_dm(&state)));
      let spaces = state.read(|backend| backend.spaces());
      assert!(spaces.len() >= 2, "the mock has several spaces");
      for space in spaces {
        for channel in state.read(|backend| backend.space_conversations(space.id)) {
          assert!(order.contains(&channel.id), "{}", channel.name);
        }
      }
    }

    #[test]
    fn the_one_pass_lists_what_the_spaces_list() {
      let state = in_list_layout();
      let mut asked: Vec<ConversationId> = state.read(|backend| {
        let mut list = backend.direct_conversations();
        list.extend(
          backend
            .spaces()
            .into_iter()
            .flat_map(|space| backend.space_conversations(space.id)),
        );
        list.into_iter().map(|conversation| conversation.id).collect()
      });
      let mut listed: Vec<ConversationId> = state
        .list_entries()
        .into_iter()
        .map(|(conversation, _)| conversation.id)
        .collect();
      asked.sort_by_key(|id| crate::model::raw_id(*id));
      listed.sort_by_key(|id| crate::model::raw_id(*id));
      assert_eq!(asked, listed);
    }
  }

  mod activity_place {
    use super::*;

    #[test]
    fn activity_is_a_place_of_its_own_in_the_rail() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      state.open_conversation(channel);
      state.open_activity();
      assert_eq!(state.rail.get(), RailEntry::Activity);
      assert_eq!(state.view.get(), MainView::Activity);
      assert_eq!(state.route(), Route::Activity);
    }

    #[test]
    fn threads_are_activity_with_its_threads_filter() {
      let state = test_state();
      state.open_threads();
      assert_eq!(state.rail.get(), RailEntry::Activity);
      assert_eq!(state.activity_filter.get(), ActivityFilter::Threads);
      assert_eq!(state.route(), Route::Threads);
      state.activity_filter.set(ActivityFilter::Mentions);
      assert_eq!(state.route(), Route::Activity);
    }

    #[test]
    fn an_entry_opens_beside_the_list_without_leaving_activity() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      let other_space = state
        .read(|backend| backend.spaces())
        .into_iter()
        .map(|candidate| candidate.id)
        .find(|candidate| *candidate != space)
        .expect("demo data has two spaces");
      let elsewhere = state
        .read(|backend| backend.space_conversations(other_space))
        .first()
        .map(|conversation| conversation.id)
        .expect("the second space has a channel");
      state.open_conversation(channel);
      state.open_activity();
      state.keeping_activity(|| state.open_conversation(elsewhere));
      assert_eq!(state.rail.get(), RailEntry::Activity);
      assert_eq!(state.view.get(), MainView::Conversation(elsewhere));
      assert_eq!(state.space.get(), space, "the place to go back to stays");
    }

    #[test]
    fn going_back_restores_what_was_open_before() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      let dm = first_dm(&state);
      state.open_conversation(channel);
      state.open_activity();
      state.keeping_activity(|| state.open_conversation(dm));
      state.open_space(space);
      assert_eq!(state.rail.get(), RailEntry::Space);
      assert_eq!(state.view.get(), MainView::Conversation(channel));
    }

    #[test]
    fn another_place_than_the_previous_one_opens_as_usual() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      state.open_conversation(channel);
      state.open_activity();
      state.open_chats();
      assert_eq!(state.rail.get(), RailEntry::Chats);
      assert_ne!(state.view.get(), MainView::Conversation(channel));
    }

    #[test]
    fn up_from_an_entry_goes_back_to_the_activity_list() {
      let state = test_state();
      let dm = first_dm(&state);
      state.open_activity();
      state.keeping_activity(|| state.open_conversation(dm));
      state.go_up();
      assert_eq!(state.view.get(), MainView::Activity);
      assert_eq!(state.rail.get(), RailEntry::Activity);
    }
  }

  mod after_the_shell_is_gone {
    use super::*;

    #[test]
    fn callbacks_from_outside_the_reactive_tree_do_nothing() {
      let owner = Owner::new();
      let state = owner.with(test_state);
      owner.cleanup();
      state.backend_changed();
      state.show_error("refused".into(), "detail".into());
      state.dismiss_toast(0);
      assert!(state.try_write(|backend| backend.spaces()).is_none());
    }

    /// A task or timer that looks the state up after its component is gone (#2226).
    #[test]
    fn a_lookup_outside_the_components_gets_the_page_state_while_it_lives() {
      let owner = Owner::new();
      let state = owner.with(|| {
        let state = test_state();
        state.provide();
        state
      });
      let found = use_app_state();
      assert!(found.is_alive());
      found.activity_filter.set(ActivityFilter::Threads);
      assert_eq!(state.activity_filter.get_untracked(), ActivityFilter::Threads);
      owner.cleanup();
      let after = std::panic::catch_unwind(|| use_app_state());
      assert!(after.is_err(), "a disposed state is never handed out");
    }

    #[test]
    fn while_the_shell_lives_try_write_writes() {
      let owner = Owner::new();
      owner.with(|| {
        let state = test_state();
        assert!(state.try_write(|backend| backend.spaces()).is_some());
      });
    }
  }

  mod error_toasts {
    use super::*;

    #[test]
    fn an_error_shows_with_its_detail_and_a_repeat_shows_once() {
      let state = test_state();
      state.show_error("refused".into(), "detail".into());
      state.show_error("refused".into(), "detail".into());
      let toasts = state.toasts.get_untracked();
      assert_eq!(toasts.len(), 1);
      assert_eq!(
        toasts[0].tone,
        ToastTone::Error {
          detail: "detail".into()
        }
      );
      state.show_error("refused".into(), "other detail".into());
      assert_eq!(state.toasts.get_untracked().len(), 2);
    }

    #[test]
    fn an_error_goes_by_itself_but_waits_under_the_pointer() {
      let state = test_state();
      let now = crate::clock::now_ms();
      state.show_error("refused".into(), "detail".into());
      state.hold_toasts(Hold::Pointer, true);
      state.wake_toasts_at(now + 60_000);
      assert_eq!(state.toasts.get_untracked().len(), 1, "held under the pointer");
      state.hold_toasts(Hold::Pointer, false);
      state.wake_toasts_at(now + ERROR_TOAST.as_millis() as i64 - 1);
      assert_eq!(state.toasts.get_untracked().len(), 1);
      state.wake_toasts_at(now + ERROR_TOAST.as_millis() as i64);
      assert!(state.toasts.get_untracked().is_empty());
    }

    #[test]
    fn an_error_with_a_next_step_stays_until_handled() {
      let state = test_state();
      let now = crate::clock::now_ms();
      state.show_error_with(
        "no camera".into(),
        "detail".into(),
        Some(ToastAction::ChooseCamera),
      );
      state.wake_toasts_at(now + 10 * ERROR_TOAST.as_millis() as i64);
      assert_eq!(state.toasts.get_untracked().len(), 1);
    }

    #[test]
    fn an_unworded_error_offers_its_details_and_still_goes_by_itself() {
      let state = test_state();
      let now = crate::clock::now_ms();
      let failure = crate::feedback::ActionFailure::other("store: disk full");
      state.show_failure_worded("That didn't work".into(), &failure);
      let toasts = state.toasts.get_untracked();
      assert_eq!(toasts[0].maybe_action, Some(ToastAction::CopyDetails));
      state.wake_toasts_at(now + ERROR_TOAST.as_millis() as i64);
      assert!(state.toasts.get_untracked().is_empty());
      // A worded refusal has nothing to copy.
      let refused = crate::feedback::ActionFailure::new(
        FailureKind::Server(teamcraft_proto::ErrorCode::Forbidden),
        "forbidden",
      );
      state.show_failure_worded("Not allowed".into(), &refused);
      assert_eq!(state.toasts.get_untracked()[0].maybe_action, None);
    }

    #[test]
    fn a_repeat_of_any_shown_error_shows_once() {
      let state = test_state();
      state.show_error("one".into(), "a".into());
      state.show_error("two".into(), "b".into());
      state.show_error("one".into(), "a".into());
      assert_eq!(state.toasts.get_untracked().len(), 2);
    }

    /// #367: an Undo toast closed before its countdown ran out commits at once (the message leaves
    /// the hidden set because its deletion went out).
    #[test]
    fn closing_an_undo_toast_commits_at_once() {
      let state = test_state();
      let (_, conversation) = first_channel(&state);
      let message = id_from_raw(1);
      state.delete_with_undo(conversation, message, "deleted".into());
      assert!(state.hidden_messages.get_untracked().contains(&message));
      state.dismiss_toast(state.toasts.get_untracked()[0].id);
      assert!(state.toasts.get_untracked().is_empty());
      assert!(!state.hidden_messages.get_untracked().contains(&message));
    }

    #[test]
    fn toasts_close_when_their_countdown_ran_out_but_not_while_held() {
      let state = test_state();
      let (_, conversation) = first_channel(&state);
      let message = id_from_raw(1);
      let now = crate::clock::now_ms();
      state.show_brief_toast("Link copied".into());
      state.delete_with_undo(conversation, message, "deleted".into());
      state.hold_toasts(Hold::Pointer, true);
      state.wake_toasts_at(now + 60_000);
      assert_eq!(state.toasts.get_untracked().len(), 2, "held under the pointer");
      state.hold_toasts(Hold::Pointer, false);
      state.wake_toasts_at(now + BRIEF_TOAST.as_millis() as i64);
      assert_eq!(state.toasts.get_untracked().len(), 1, "the brief toast closed");
      state.wake_toasts_at(now + UNDO_WINDOW.as_millis() as i64);
      assert!(state.toasts.get_untracked().is_empty());
      assert!(
        !state.hidden_messages.get_untracked().contains(&message),
        "the deletion went out"
      );
    }

    /// Review of #387: closing the focused toast moves the focus away without a `focusout`; the
    /// other toast's countdown must go on.
    #[test]
    fn closing_the_focused_toast_releases_the_focus_hold() {
      let state = test_state();
      let now = crate::clock::now_ms();
      state.show_brief_toast("one".into());
      state.show_brief_toast("two".into());
      let first = state.toasts.get_untracked()[0].id;
      state.hold_toasts(Hold::Focus, true);
      state.dismiss_toast(first);
      state.wake_toasts_at(now + BRIEF_TOAST.as_millis() as i64);
      assert!(
        state.toasts.get_untracked().is_empty(),
        "the second toast closed on time"
      );
    }

    /// Issue #2038: "Link copied" and the like stayed until closed, because they used
    /// `show_toast`. A confirmation of what the user just did is a brief toast.
    #[test]
    fn confirmations_are_brief_toasts() {
      const CONFIRMATIONS: [&str; 5] = [
        "show_toast(copied)",
        "show_toast(renewed)",
        "show_toast(done)",
        "show_toast(i18n.t(\"stats-copied\"))",
        "show_toast(i18n.t(\"report-queued\"))",
      ];
      let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
      let mut pending = vec![root];
      while let Some(path) = pending.pop() {
        if path.is_dir() {
          pending.extend(
            std::fs::read_dir(&path)
              .expect("a readable source directory")
              .map(|entry| entry.expect("an entry").path()),
          );
        } else if path.extension().is_some_and(|extension| extension == "rs") {
          let text = std::fs::read_to_string(&path).expect("a readable source file");
          for confirmation in CONFIRMATIONS {
            assert!(
              !text.contains(&format!(".{confirmation}")),
              "{}: `{confirmation}` is a confirmation, use show_brief_toast",
              path.display()
            );
          }
        }
      }
    }

    #[test]
    fn leaving_the_page_commits_what_undo_toasts_hold_back() {
      let state = test_state();
      let (_, conversation) = first_channel(&state);
      let message = id_from_raw(1);
      state.delete_with_undo(conversation, message, "deleted".into());
      state.show_brief_toast("Link copied".into());
      state.end_timed_toasts();
      assert!(state.toasts.get_untracked().is_empty());
      assert!(
        !state.hidden_messages.get_untracked().contains(&message),
        "the deletion went out"
      );
    }

    #[test]
    fn the_oldest_toast_closes_beyond_the_cap_but_undo_toasts_stay() {
      let state = test_state();
      state.push_toast("deleted".into(), Some(Undo::RestoreMessage(id_from_raw(1))));
      for index in 0..10 {
        state.show_error(format!("error {index}"), String::new());
      }
      let toasts = state.toasts.get_untracked();
      assert_eq!(toasts.len(), MAX_TOASTS);
      assert!(toasts[0].maybe_undo.is_some(), "the undo toast stays");
      assert_eq!(toasts.last().map(|toast| toast.text.as_str()), Some("error 9"));
    }
  }

  mod files_place {
    use super::*;

    /// #1510: Files is a place on the rail; going back restores what was open before.
    #[test]
    fn files_is_a_place_and_going_back_restores_the_channel() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      state.open_conversation(channel);
      state.open_files();
      assert_eq!(state.rail.get(), RailEntry::Files);
      assert_eq!(state.view.get(), MainView::Files);
      assert_eq!(state.route(), Route::Files);
      state.open_space(space);
      assert_eq!(state.rail.get(), RailEntry::Space);
      assert_eq!(state.view.get(), MainView::Conversation(channel));
    }

    #[test]
    fn activity_and_files_keep_the_place_left_first() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      state.open_conversation(channel);
      state.open_activity();
      state.open_files();
      state.open_activity();
      state.open_space(space);
      assert_eq!(state.view.get(), MainView::Conversation(channel));
    }
  }

  mod compact {
    use super::*;

    /// #368: what slides which way depends on how deep the page is.
    #[test]
    fn lists_and_activity_are_top_level_a_conversation_a_page_a_thread_a_panel() {
      let state = compact_state();
      let (space, conversation) = first_channel(&state);
      state.open_space(space);
      assert_eq!(state.compact_depth(), CompactDepth::TopLevel);
      state.open_activity();
      assert_eq!(state.compact_depth(), CompactDepth::TopLevel);
      assert_eq!(
        state.compact_pane(),
        CompactPane::List,
        "Activity's list is its sidebar"
      );
      state.open_files();
      assert_eq!(
        state.compact_depth(),
        CompactDepth::TopLevel,
        "Files is a tab (#1510)"
      );
      state.open_conversation(conversation);
      assert_eq!(state.compact_depth(), CompactDepth::Page);
      state.panel.set(SidePanel::Pins);
      assert_eq!(state.compact_depth(), CompactDepth::Panel);
    }

    #[test]
    fn home_and_a_space_show_their_list_instead_of_a_conversation() {
      let state = compact_state();
      let (space, _) = first_channel(&state);
      state.open_chats();
      assert_eq!(state.view.get(), MainView::Home);
      assert_eq!(state.compact_pane(), CompactPane::List);
      assert_eq!(state.route(), Route::Home);
      state.open_space(space);
      assert_eq!(state.view.get(), MainView::Space);
      assert_eq!(state.compact_pane(), CompactPane::List);
      assert_eq!(state.route(), Route::Space(space));
    }

    #[test]
    fn the_space_route_reads_back_as_the_spaces_list() {
      let state = compact_state();
      let (space, channel) = first_channel(&state);
      state.open_conversation(channel);
      assert_eq!(state.follow_route(Route::Space(space)), RouteOutcome::Shown);
      assert_eq!(state.view.get(), MainView::Space);
      assert_eq!(state.route(), Route::Space(space));
    }

    #[test]
    fn the_start_route_opens_homes_list() {
      let state = compact_state();
      assert_eq!(state.follow_route(Route::Start), RouteOutcome::Shown);
      assert_eq!(state.route(), Route::Home);
    }

    #[test]
    fn a_thread_fills_the_window_over_its_conversation() {
      let state = compact_state();
      let (_, channel) = first_channel(&state);
      state.open_conversation(channel);
      assert_eq!(state.compact_pane(), CompactPane::Main);
      state.open_thread(channel, thread_id_of(id_from_raw(42)));
      assert_eq!(state.compact_pane(), CompactPane::Panel);
    }

    #[test]
    fn up_goes_from_the_thread_to_the_conversation_to_its_list() {
      let state = compact_state();
      let (space, channel) = first_channel(&state);
      state.open_conversation(channel);
      state.open_thread(channel, thread_id_of(id_from_raw(42)));
      state.go_up();
      assert_eq!(state.view.get(), MainView::Conversation(channel));
      assert_eq!(state.panel.get(), SidePanel::Closed);
      state.go_up();
      assert_eq!(state.route(), Route::Space(space));
      let dm = first_dm(&state);
      state.open_conversation(dm);
      state.go_up();
      assert_eq!(state.route(), Route::Home);
    }

    #[test]
    fn a_wider_window_opens_the_first_channel_of_the_listed_space() {
      let state = compact_state();
      let (space, channel) = first_channel(&state);
      state.open_space(space);
      state.layout.set(Layout::Medium);
      state.layout_changed(Layout::Medium);
      assert_eq!(state.route(), Route::Channel { space, channel });
    }

    #[test]
    fn startup_data_lands_on_homes_list() {
      let backend: Rc<dyn Backend> = Rc::new(MockBackend::new(NOW));
      let state = AppState::new(backend, Settings::for_tests(), None);
      state.layout.set(Layout::Compact);
      state.backend_changed();
      assert_eq!(state.route(), Route::Home);
    }

    #[test]
    fn settings_open_on_their_section_list_on_phones_only() {
      let state = compact_state();
      state.open_settings();
      assert_eq!(state.route(), Route::Settings(SettingsPage::Sections));
      state.close_overlay();
      state.layout.set(Layout::Medium);
      state.open_settings();
      assert_eq!(
        state.route(),
        Route::Settings(SettingsPage::Section(SettingsTab::DEFAULT))
      );
      state.follow_route(Route::Settings(SettingsPage::Sections));
      assert_eq!(
        state.settings_page.get(),
        SettingsPage::Section(SettingsTab::DEFAULT)
      );
    }

    fn compact_state() -> AppState {
      let state = test_state();
      state.layout.set(Layout::Compact);
      state
    }
  }

  mod unread_divider {
    use super::*;

    #[test]
    fn sending_removes_the_divider() {
      let state = test_state();
      let unread = unread_conversation(&state);
      state.open_conversation(unread);
      place_divider(&state, unread);
      state.divider_event(unread, DividerEvent::Sent);
      assert_eq!(state.unread_marker.get_untracked(), None);
    }

    #[test]
    fn sending_reads_what_came_before() {
      let state = test_state();
      let unread = unread_conversation(&state);
      // Unread although open: a message that arrived while the user read along.
      state.mark_read_on_send(unread);
      let after = state
        .read(|backend| backend.conversation(unread))
        .expect("still there");
      assert!(!after.has_unread());
    }

    #[test]
    fn coming_back_with_nothing_new_shows_no_divider() {
      let state = test_state();
      let unread = unread_conversation(&state);
      state.open_conversation(unread);
      place_divider(&state, unread);
      state.open_conversation(first_dm(&state));
      assert!(
        state
          .unread_marker
          .get_untracked()
          .is_none_or(|marker| marker.conversation != unread)
      );
      // Opening marked it read: nothing is new now.
      state.open_conversation(unread);
      assert_eq!(state.unread_marker.get_untracked(), None);
    }

    #[test]
    fn esc_marks_read_and_removes_the_divider() {
      let state = test_state();
      let unread = unread_conversation(&state);
      place_divider(&state, unread);
      state.mark_conversation_read(unread);
      assert_eq!(state.unread_marker.get_untracked(), None);
      let after = state
        .read(|backend| backend.conversation(unread))
        .expect("still there");
      assert_eq!(after.unread_count, 0);
    }

    #[test]
    fn only_a_real_conversation_change_counts_as_leaving() {
      let state = test_state();
      let unread = unread_conversation(&state);
      state.open_conversation(unread);
      place_divider(&state, unread);
      // Opening the same conversation again (a remount, a route written another way) keeps it.
      state.open_conversation(unread);
      assert_eq!(
        state
          .unread_marker
          .get_untracked()
          .map(|marker| marker.conversation),
        Some(unread)
      );
      state.open_conversation(first_dm(&state));
      assert!(
        state
          .unread_marker
          .get_untracked()
          .is_none_or(|marker| marker.conversation != unread)
      );
    }

    #[test]
    fn the_divider_never_moves_the_read_marker_back() {
      let state = test_state();
      let unread = unread_conversation(&state);
      state.mark_conversation_read(unread);
      // News while away places a divider; that is view state only, nothing becomes unread again.
      state.divider_event(
        unread,
        DividerEvent::ArrivedWhileAway {
          first_new: 2,
          is_own: false,
          has_seen_divider: true,
        },
      );
      assert_eq!(
        state.unread_marker.get_untracked().map(|marker| marker.index),
        Some(2)
      );
      let after = state
        .read(|backend| backend.conversation(unread))
        .expect("still there");
      assert_eq!(after.unread_count, 0);
      state.divider_event(unread, DividerEvent::DwelledAtBottom);
      assert_eq!(state.unread_marker.get_untracked(), None);
    }

    fn place_divider(state: &AppState, conversation: ConversationId) {
      state.unread_marker.set(Some(UnreadMarker {
        conversation,
        index: 3,
      }));
    }

    fn unread_conversation(state: &AppState) -> ConversationId {
      state
        .read(|backend| {
          let mut all: Vec<Conversation> = backend
            .spaces()
            .into_iter()
            .flat_map(|space| backend.space_conversations(space.id))
            .collect();
          all.extend(backend.direct_conversations());
          all
        })
        .into_iter()
        .find(|conversation| conversation.unread_count > 0)
        .map(|conversation| conversation.id)
        .expect("demo data has unread messages")
    }
  }

  mod favorite_in_chats {
    use super::*;

    #[test]
    fn a_starred_channel_opened_from_chats_leaves_rail_and_space_alone() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      state.write(|backend| backend.set_favorite(channel, true));
      state.open_chats();
      state.open_conversation(channel);
      assert_eq!(state.view.get(), MainView::Conversation(channel));
      assert_eq!(state.rail.get(), RailEntry::Chats);
      assert_eq!(state.maybe_scoped_space(), None);
      assert_eq!(state.space.get(), space);
    }

    #[test]
    fn a_channel_that_is_not_starred_still_opens_its_space() {
      let state = test_state();
      let (space, channel) = first_channel(&state);
      state.write(|backend| backend.set_favorite(channel, false));
      state.open_chats();
      state.open_conversation(channel);
      assert_eq!(state.rail.get(), RailEntry::Space);
      assert_eq!(state.space.get(), space);
    }
  }

  mod message_jump {
    use std::cell::{Cell, RefCell};

    use teamcraft_client_api::backend::ChatBackend;
    use teamcraft_client_api::model::{CustomStatus, Message, Space, ThreadSummary, User as UserModel};

    use super::*;
    use crate::hybrid::Hybrid;

    /// Opened from search before the conversation's feed was loaded (web and desktop page it
    /// from the core): the list opens at the message once the core told its row, without reading
    /// the conversation.
    #[test]
    fn a_message_far_back_opens_at_its_row_on_the_first_open() {
      let chat = Rc::new(Paging::default());
      let backend: Rc<dyn Backend> = Rc::new(Hybrid::over_chat(Rc::clone(&chat)));
      let state = AppState::new(backend, Settings::for_tests(), None);
      let (_, channel) = first_channel(&state);
      let (index, message) = oldest_row(&chat, channel);

      state.open_message(channel, message, None);
      assert_eq!(state.view.get(), MainView::Conversation(channel));
      assert_eq!(state.jump_to_index.get(), None, "the row is not known yet");

      chat.is_answered.set(true);
      state.resolve_message_jump(channel);
      assert_eq!(state.jump_to_index.get(), Some((channel, index)));
      assert_eq!(state.highlighted.get(), Some(message));
      let count = chat.inner.message_count(channel);
      assert!(
        chat.reads.borrow().iter().all(|(_, len)| *len < count),
        "no read of the whole conversation: {:?}",
        chat.reads.borrow()
      );
    }

    #[test]
    fn a_backend_that_holds_the_feed_jumps_at_once() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      let message = state.read(|backend| backend.messages(channel, 0, 1))[0].id;
      state.open_message(channel, message, None);
      assert_eq!(state.jump_to_index.get(), Some((channel, 0)));
    }

    #[test]
    fn a_message_in_a_thread_opens_its_thread_without_a_feed_jump() {
      let state = test_state();
      let (_, channel) = first_channel(&state);
      let root = state.read(|backend| backend.messages(channel, 0, 1))[0].id;
      let thread = thread_id_of(root);
      state.open_message(channel, root, Some(thread));
      assert_eq!(
        state.panel.get(),
        SidePanel::Thread {
          conversation: channel,
          thread
        }
      );
      assert_eq!(state.jump_to_index.get(), None);
      state.resolve_message_jump(channel);
      assert_eq!(state.jump_to_index.get(), None);
    }

    #[test]
    fn a_message_that_is_no_feed_row_asks_no_jump() {
      let chat = Rc::new(Paging::default());
      let backend: Rc<dyn Backend> = Rc::new(Hybrid::over_chat(Rc::clone(&chat)));
      let state = AppState::new(backend, Settings::for_tests(), None);
      let (_, channel) = first_channel(&state);
      chat.is_answered.set(true);
      state.open_message(channel, id_from_raw(999_999_999), None);
      assert_eq!(state.jump_to_index.get(), None);
      // Nothing waits: a later row of the same ID would not jump.
      assert_eq!(state.waiting_jump.get(), None);
    }

    #[test]
    fn a_waiting_jump_is_dropped_when_another_conversation_opens() {
      let chat = Rc::new(Paging::default());
      let backend: Rc<dyn Backend> = Rc::new(Hybrid::over_chat(Rc::clone(&chat)));
      let state = AppState::new(backend, Settings::for_tests(), None);
      let (space, channel) = first_channel(&state);
      let other = state
        .read(|backend| backend.space_conversations(space))
        .into_iter()
        .map(|conversation| conversation.id)
        .find(|id| *id != channel)
        .expect("demo data has two channels");
      let (_, message) = oldest_row(&chat, channel);

      state.open_message(channel, message, None);
      state.open_conversation(other);
      chat.is_answered.set(true);
      state.open_conversation(channel);
      state.resolve_message_jump(channel);
      assert_eq!(
        state.jump_to_index.get(),
        None,
        "the user went elsewhere meanwhile"
      );
    }

    /// The first row of `conversation`, read from the demo data behind the paging chat.
    fn oldest_row(chat: &Paging, conversation: ConversationId) -> (usize, MessageId) {
      (0, chat.inner.messages(conversation, 0, 1)[0].id)
    }

    /// A chat like the web and desktop core client: the feed's rows arrive page by page (none
    /// here), and the row of a message is answered asynchronously (once `is_answered`).
    struct Paging {
      inner: MockBackend,
      is_answered: Cell<bool>,
      reads: RefCell<Vec<(usize, usize)>>,
    }

    impl Default for Paging {
      fn default() -> Self {
        Self {
          inner: MockBackend::new(NOW),
          is_answered: Cell::new(false),
          reads: RefCell::default(),
        }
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
        Vec::new()
      }

      fn message_count(&self, conversation: ConversationId) -> usize {
        self.inner.message_count(conversation)
      }

      fn me(&self) -> UserModel {
        self.inner.me()
      }

      fn user(&self, id: UserId) -> Option<UserModel> {
        self.inner.user(id)
      }

      fn users(&self) -> Vec<UserModel> {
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

  fn test_state() -> AppState {
    let backend: Rc<dyn Backend> = Rc::new(MockBackend::new(NOW));
    let start = first_of(backend.as_ref());
    AppState::new(backend, Settings::for_tests(), start)
  }

  fn first_of(backend: &dyn Backend) -> Option<(SpaceId, ConversationId)> {
    let space = backend.spaces().into_iter().next()?;
    let conversation = backend.space_conversations(space.id).into_iter().next()?;
    Some((space.id, conversation.id))
  }

  fn first_channel(state: &AppState) -> (SpaceId, ConversationId) {
    state
      .read(|backend| first_of(backend))
      .expect("demo data has a channel")
  }

  fn first_dm(state: &AppState) -> ConversationId {
    state
      .read(|backend| backend.direct_conversations())
      .into_iter()
      .find(|conversation| conversation.kind == crate::model::ConversationKind::Direct)
      .map(|conversation| conversation.id)
      .expect("demo data has a DM")
  }
}
