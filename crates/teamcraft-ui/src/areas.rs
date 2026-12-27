//! Areas of the app in wasm chunks of their own (#334): the code an area alone uses (the
//! administration console, …) is split off the app and loads the first time the area opens, so the
//! first visit downloads less (robustness.md, "Download size"; docs/performance.md, "Web bundle
//! size"). Code several areas share goes into shared chunks; what the first screen needs stays in
//! the app.
//!
//! The signed-in app itself is one (`session`): a guest who opens a meeting link loads only the
//! guest pages, and `init.js` fetches the session's chunks (one file, their pack, #1465) next to
//! the app for every other page, so signed-in users don't wait for them one after the other.
//! A guest's meeting link starts the guest build instead (#2571, `member` off), which has only the
//! split points its page uses (`split!`).
//!
//! Each split point is a `wasm_split` function that builds the area's view; [`lazy_area`] calls it,
//! shows a placeholder while the chunk loads and, when it can't load (offline, a deploy in between),
//! says so with a retry instead of an empty view. The split itself is done by
//! `teamcraft-web-bundle` after the build; on other targets (tests, desktop shell tools) the
//! functions are called directly.

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local_scoped_with_cancellation;
use leptos::wasm_split::{SplitLoaderError, wasm_split};

use crate::admin::AdminSection;
use crate::admin_live::{AdminLive, AdminTask};
use crate::app_links::{AppLinkPrompt, AppLinks};
use crate::calls::CallRequest;
use crate::components::account_switcher::AccountsDialog;
use crate::components::activity_view::{ActivityHome, ActivitySidebar};
use crate::components::add_to_call::AddToCallDialog;
use crate::components::admin_console::AdminConsole;
use crate::components::bookmarks::BookmarksDialog;
use crate::components::calendar_colleagues::OpenColleaguesDialog;
use crate::components::calendar_connect::CalendarConnectDialog;
use crate::components::calendar_offers::CalendarOffersDialog;
use crate::components::calendar_share::CalendarShareDialog;
use crate::components::calendar_sidebar::CalendarSidebar;
use crate::components::calendar_view::CalendarArea;
use crate::components::call_prejoin::PreJoinScreen;
use crate::components::call_recording::CallRecordingTakeCard;
use crate::components::call_screen::CallScreen;
use crate::components::call_tile::CallTileRow;
use crate::components::calls_unavailable::CallsUnavailableDialog;
use crate::components::calls_view::CallsView;
use crate::components::canvas_view::CanvasView;
use crate::components::channel_view::ChannelTab;
use crate::components::composer_link_preview::ComposerLinkPreviewCard;
use crate::components::composer_toolbar::{ActiveFormats, FormatAction, FormatToolbarPanel};
use crate::components::conversation_notify::QuietHoursDialog;
use crate::components::date_jump::{DateJumpMenu, DateJumpPanel};
use crate::components::directory_view::DirectoryView;
use crate::components::downloads_menu::DownloadsButton;
use crate::components::drafts_view::DraftsView;
use crate::components::emoji_picker::EmojiPickerPanel;
use crate::components::file_preview::FilePreview;
use crate::components::file_views::ChannelFiles;
use crate::components::files_sidebar::FilesSidebar;
use crate::components::files_view::FilesView;
use crate::components::guest_devices::{GuestDeviceSetup, GuestDevices, GuestForm, GuestWaitingDevices};
use crate::components::guest_join::GuestJoinPage;
use crate::components::guest_meeting::{GuestMeeting, GuestSession};
use crate::components::guest_notice::GuestNotice;
use crate::components::home::NewMessageDialog;
use crate::components::huddle_bar::{CallBar, HuddleBarContent};
use crate::components::lightbox::Lightbox;
use crate::components::link_request_prompt::{LinkRequestCards, Step as LinkStep};
use crate::components::log_view::IntegrationFeed;
use crate::components::login::{SessionGate, StoreProblemActions};
use crate::components::meetings_view::{
  CancelMeetingDialog, MeetingCreatedDialog, MeetingsView, ScheduleMeetingDialog,
};
use crate::components::members_panel::MembersPanel;
use crate::components::message_actions::{
  EditHistoryDialog, ForwardDialog, ForwardSelectionDialog, PinsPanel, SavedView,
};
use crate::components::onboarding::EnrollScreen;
use crate::components::picture_editor::PictureEditor;
use crate::components::poll_dialog::PollDialog;
use crate::components::profile_views::UserProfileDialog;
use crate::components::quick_switcher::QuickSwitcher;
use crate::components::reminders_view::RemindMeDialog;
use crate::components::report_problem::ReportProblemDialog;
use crate::components::scheduled_view::ScheduledView;
use crate::components::search_view::SearchView;
use crate::components::security_ui::{
  DeviceApprovalDialog, LinkDeviceDialog, VerifyContactDialog, VerifyKeyDialog,
};
use crate::components::selection_bar::SelectionBar;
use crate::components::settings_modal::{SettingsModal, ShortcutsModal};
#[cfg(target_arch = "wasm32")]
use crate::components::share_download::ShareDownloadPage;
use crate::components::share_link_dialog::ShareLinkDialog;
use crate::components::space_deletion_list::SpaceDeletionList;
use crate::components::space_invites::{AddToChannelDialog, BrowseSpacesDialog, InvitePeopleDialog};
use crate::components::status_menu::{CustomStatusDialog, StatusDurationDialog, StatusMenu};
use crate::components::tab_elsewhere::TabElsewhere;
use crate::components::update_notice::UpdateNoticeBanner;
use crate::components::video_player::VideoPlayer;
use crate::components::voice_bar::VoiceBar;
use crate::components::voice_card::VoiceCard;
use crate::components::window_controls::WindowControls;
use crate::components::workspace_dialogs::{
  BrowseChannelsDialog, ChannelSettingsDialog, NewChannelDialog, NewSpaceDialog, SpaceSettingsDialog,
};
use crate::i18n::{I18n, TextPart, use_i18n};
use crate::lightbox::MediaKey;
use crate::meetings::GuestLink;
use crate::model::{CallTile, ConversationId, Message, MessageId, SpaceId, ThreadId, UserId};
use crate::reactive::SetIfAlive;
use crate::session::SessionControl;
use crate::settings::Settings;
use crate::share_into::ShareDialog;
use crate::state::AppState;
use crate::tab_handover::TabState;
use crate::voice_recorder::ComposerKey;
use teamcraft_client_api::actions::FileInfo;
use teamcraft_client_api::app_link::{AppLink, AppLinkStep, next_step};
use teamcraft_client_api::remote::{LinkRequestView, StoreProblem};
use teamcraft_client_api::server_entry::ServerOrigin;
use teamcraft_proto::{AttachmentId, MeetingId};

/// Where an area shows: how its placeholder and its error sit in the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
  /// The main pane: the placeholder fills it.
  Pane,
  /// A dialog or a screen above the app: the placeholder floats, the error is a dialog that closes
  /// the overlay.
  Overlay,
  /// The whole window (the signed-in app, the call screens).
  Screen,
  /// The sidebar's place: the placeholder takes its box.
  Sidebar,
  /// A conversation's side panel: the placeholder takes its box.
  Panel,
  /// A part of a view (a bar, a toolbar, a prompt): the placeholder is a line in its place.
  Inline,
  /// A popover (a picker, a menu): the placeholder floats; the error leaves the app usable, and
  /// what opened the popover closes it.
  Popover,
}

/// Where an area stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
  Loading,
  Ready,
  Failed,
}

/// An area's view on its way: its chunk loading, then the view built.
type AreaLoad = Pin<Box<dyn Future<Output = Result<AnyView, SplitLoaderError>>>>;
/// What an area needs before its view is built, when that is more than its chunk.
type AreaFirst = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), String>>>>>;

/// A split point (#334) of the app, `both`, `member` or `app`. The guest build (#2571, `member` off)
/// keeps only the `both` ones: every split point is an export, which keeps its code and everything
/// it reaches in the build, and code it shares with the guest's modules would go where they load it.
/// In the guest build a `member` split point is a plain function instead, which is left out unless
/// the guest's page reaches it (its code then loads with the part of the page that calls it); an
/// `app` one isn't there at all (the engine's parts of a member's places, which `web_core` refuses on
/// a guest's page).
macro_rules! split {
  (app $module:ident, $(#[$attr:meta])* $vis:vis fn $name:ident($($args:tt)*) -> $ret:ty $body:block) => {
    $(#[$attr])*
    #[cfg(feature = "member")]
    #[wasm_split($module, wasm_split_path = ::leptos::wasm_split, fallible)]
    $vis fn $name($($args)*) -> $ret $body
  };
  (both $module:ident, $(#[$attr:meta])* $vis:vis fn $name:ident($($args:tt)*) -> $ret:ty $body:block) => {
    $(#[$attr])*
    #[wasm_split($module, wasm_split_path = ::leptos::wasm_split, fallible)]
    $vis fn $name($($args)*) -> $ret $body
  };
  (member $module:ident, $(#[$attr:meta])* $vis:vis fn $name:ident($($args:tt)*) -> $ret:ty $body:block) => {
    $(#[$attr])*
    #[cfg(feature = "member")]
    #[wasm_split($module, wasm_split_path = ::leptos::wasm_split, fallible)]
    $vis fn $name($($args)*) -> $ret $body

    $(#[$attr])*
    #[cfg(not(feature = "member"))]
    $vis async fn $name($($args)*) -> $ret $body
  };
}

/// Declares split points: `scope name(args) => module: view` builds `view` in chunk `module`;
/// `scope` is `both` or `member` (see [`split!`]).
macro_rules! areas {
  ($( $(#[$doc:meta])* $scope:ident $name:ident($($arg:ident: $ty:ty),*) => $module:ident: $view:expr; )*) => {
    $(
      split! { $scope $module,
        $(#[$doc])*
        pub fn $name($($arg: $ty),*) -> Result<AnyView, SplitLoaderError> {
          Ok($view.into_any())
        }
      }
    )*
  };
}

areas! {
  /// Sign-in and the signed-in app: everything but the guest pages.
  member session(settings: Settings) => session: view! { <SessionGate settings=settings /> };
  /// Setting up this device: saving the recovery kit at first sign-in, or unlocking the keys
  /// (e2ee.md §6.5). A device sees it once, so it loads when needed.
  member enroll_screen(
    name: String,
    has_existing_identity: bool,
    was_data_lost: bool,
    can_restore_on_device: bool,
    control: SessionControl
  ) => setup: view! {
    <EnrollScreen
      name=name
      has_existing_identity=has_existing_identity
      was_data_lost=was_data_lost
      can_restore_on_device=can_restore_on_device
      control=control
    />
  };
  /// What to do about a local database this version can't read (#160), with the device setup.
  member store_problem_actions(problem: StoreProblem, control: SessionControl) => setup: view! {
    <StoreProblemActions problem=problem control=control />
  };
  /// The administration console: the largest part of the app, for admins only.
  member admin_console(section: AdminSection) => admin: view! { <AdminConsole section=section /> };
  member settings(_unit: ()) => settings: view! { <SettingsModal /> };
  /// The keyboard shortcuts, next to their settings (#695).
  member shortcuts(_unit: ()) => settings: view! { <ShortcutsModal /> };
  member lightbox(conversation: ConversationId, start: MediaKey) => lightbox: view! { <Lightbox conversation=conversation start=start /> };
  /// The app's own video player in a message row, once play is pressed (#638): a first visit
  /// doesn't need it (#695). The lightbox's chunk uses it as well.
  both inline_video_player(src: String, is_streamed: bool, video: NodeRef<html::Video>, label: String, on_unplayable: Callback<()>) => video: view! {
    <VideoPlayer src=src is_streamed=is_streamed video=video label=label class="media-video-player" is_autoplay=true on_unplayable=on_unplayable />
  };
  /// The preview of Markdown, HTML, PDF and text files (#557), with the text and log viewer (#821).
  member file_preview(conversation: ConversationId, key: MediaKey) => preview: view! { <FilePreview conversation=conversation key=key /> };
  /// Creating and configuring spaces and channels, and inviting people.
  member new_space(_unit: ()) => workspace: view! { <NewSpaceDialog /> };
  member new_channel(space: SpaceId) => workspace: view! { <NewChannelDialog space=space /> };
  member browse_channels(space: SpaceId) => workspace: view! { <BrowseChannelsDialog space=space /> };
  member channel_settings(conversation: ConversationId) => workspace: view! { <ChannelSettingsDialog conversation=conversation /> };
  member space_settings(space: SpaceId) => workspace: view! { <SpaceSettingsDialog space=space /> };
  member browse_spaces(maybe_highlight: Option<SpaceId>) => workspace: view! { <BrowseSpacesDialog maybe_highlight=maybe_highlight /> };
  member invite_people(space: SpaceId) => workspace: view! { <InvitePeopleDialog space=space /> };
  member add_to_channel(conversation: ConversationId) => workspace: view! { <AddToChannelDialog conversation=conversation /> };
  /// What deleting a space takes with it, in the space menu's confirmation (#1699).
  member space_deletion_list(space: SpaceId) => workspace: view! { <SpaceDeletionList space=space /> };
  /// The call screens (the incoming call card stays in the app, so a call rings at once).
  both call_prejoin(request: CallRequest) => calls: view! { <PreJoinScreen request=request /> };
  both call_screen(request: CallRequest) => calls: view! { <CallScreen request=request /> };
  /// "Add to call" is a member's: in `dialogs`, not in the call screens' module a guest loads (#1413).
  member add_to_call(conversation: ConversationId) => dialogs: view! { <AddToCallDialog conversation=conversation /> };
  /// A call's tile in the timeline (docs/notifications.md, "Calls in the timeline"), with the first
  /// one shown. Not in `calls`, which a guest's meeting loads.
  both call_tile(message: Message, tile: CallTile) => call_tiles: view! { <CallTileRow message=message tile=tile /> };
  /// The bar of a call going on in a conversation, once there is one: it leads to the call screens.
  both huddle_bar(conversation: ConversationId) => calls: view! { <HuddleBarContent conversation=conversation /> };
  /// The bar of a minimized call above the app (#1141).
  member call_bar(_unit: ()) => calls: view! { <CallBar /> };
  /// A finished call recording waiting to be posted or deleted (e2ee.md §8.3); it outlives the call.
  member call_recording_take(_unit: ()) => calls: view! { <CallRecordingTakeCard /> };
  member meetings(_unit: ()) => meetings: view! { <MeetingsView /> };
  /// The calendar (docs/calendar.md §10): its views and editor, and its calendar list in the
  /// sidebar's place. Neither a guest's page nor a first visit loads it.
  member calendar(_unit: ()) => calendar: view! { <CalendarArea /> };
  member calendar_sidebar(_unit: ()) => calendar: view! { <CalendarSidebar /> };
  /// "Connect a calendar app" (docs/calendar.md §7.2), for every calendar or one.
  member calendar_connect(maybe_calendar: Option<teamcraft_proto::CalendarId>) => calendar: view! { <CalendarConnectDialog maybe_calendar=maybe_calendar /> };
  /// "Share calendar" with people (docs/calendar.md §5.4).
  member calendar_share(calendar: teamcraft_proto::CalendarId) => calendar: view! { <CalendarShareDialog calendar=calendar /> };
  /// "Add shared calendar": what colleagues offer to everyone in the team (docs/calendar.md §5.4).
  member calendar_offers(_unit: ()) => calendar: view! { <CalendarOffersDialog /> };
  /// "Open a colleague's calendar" (docs/calendar.md §6.3).
  member calendar_colleagues(_unit: ()) => calendar: view! { <OpenColleaguesDialog /> };
  member schedule_meeting(_unit: ()) => meetings: view! { <ScheduleMeetingDialog /> };
  member edit_meeting(meeting: MeetingId) => meetings: view! { <ScheduleMeetingDialog maybe_edit=meeting /> };
  member cancel_meeting(meeting: MeetingId, occurrence: i64) => meetings: view! { <CancelMeetingDialog meeting=meeting occurrence=occurrence /> };
  member meeting_created(_unit: ()) => meetings: view! { <MeetingCreatedDialog /> };
  /// What a guest sees after a host let them in: the meeting chat and its call. A module of its
  /// own, not the signed-in app's: somebody from outside who joins once loads only what the
  /// meeting needs (docs/performance.md, "Web bundle size").
  both guest_meeting(session: GuestSession) => guest: view! { <GuestMeeting session=session /> };
  /// A meeting guest's pre-join screen with their name (#1928), and the small preview while they
  /// wait: in the call screens' module, which the meeting loads next anyway.
  both guest_device_setup(form: GuestForm) => calls: view! { <GuestDeviceSetup form=form /> };
  both guest_waiting_devices(devices: GuestDevices, name: RwSignal<String>) => calls: view! { <GuestWaitingDevices devices=devices name=name /> };
  /// The page behind a meeting link: name, lobby, admission. With the meeting in the guest's
  /// module, not in the app every member's first visit downloads.
  both guest_join(link: GuestLink) => guest: view! { <GuestJoinPage link=link /> };
  member directory(_unit: ()) => directory: view! { <DirectoryView /> };
  member search(_unit: ()) => search: view! { <SearchView /> };
  /// The top bar's search (Ctrl/Cmd+K), in the chunk of the search results it leads to (#695).
  member quick_switcher(_unit: ()) => search: view! { <QuickSwitcher /> };
  /// Where to send what another app shared (#208).
  member share_into(_unit: ()) => dialogs: view! { <ShareDialog /> };
  /// Dialogs a first visit doesn't open: on a message, a file or a contact's keys (#695).
  member forward(from: ConversationId, message: MessageId, maybe_attachment: Option<AttachmentId>) => dialogs: view! { <ForwardDialog from=from message=message maybe_attachment=maybe_attachment /> };
  /// The bar of selection mode (issue #2070), loaded when the user starts selecting.
  both selection_bar(conversation: ConversationId) => dialogs: view! { <SelectionBar conversation=conversation /> };
  member forward_selection(from: ConversationId) => dialogs: view! { <ForwardSelectionDialog from=from /> };
  member edit_history(conversation: ConversationId, message: MessageId) => dialogs: view! { <EditHistoryDialog conversation=conversation message=message /> };
  /// "Remind me" on a message (docs/reminders.md).
  member remind_me(conversation: ConversationId, message: MessageId) => dialogs: view! { <RemindMeDialog conversation=conversation message=message /> };
  member bookmarks(conversation: ConversationId) => dialogs: view! { <BookmarksDialog conversation=conversation /> };
  /// Turning and cropping a picture before it is sent, once its edit button is pressed (#1699).
  both picture_editor(
    bytes: Vec<u8>,
    media_type: String,
    on_done: Callback<(Vec<u8>, String)>,
    on_cancel: Callback<()>
  ) => dialogs: view! {
    <PictureEditor bytes=bytes media_type=media_type on_done=on_done on_cancel=on_cancel />
  };
  /// A new poll (issue #205).
  member new_poll(conversation: ConversationId) => dialogs: view! { <PollDialog conversation=conversation /> };
  member quiet_hours(conversation: ConversationId) => dialogs: view! { <QuietHoursDialog conversation=conversation /> };
  member share_file(conversation: ConversationId, message: MessageId, file: AttachmentId) => dialogs: view! { <ShareLinkDialog conversation=conversation message=message file=file /> };
  member verify_key(conversation: ConversationId) => dialogs: view! { <VerifyKeyDialog conversation=conversation /> };
  member verify_contact(user: UserId) => dialogs: view! { <VerifyContactDialog user=user /> };
  /// More dialogs a first visit doesn't open: a person's profile, a new direct message, linking or
  /// approving a device, why calls are unavailable.
  member user_profile(user: UserId) => dialogs: view! { <UserProfileDialog user=user /> };
  member new_message(_unit: ()) => dialogs: view! { <NewMessageDialog /> };
  member link_device(_unit: ()) => dialogs: view! { <LinkDeviceDialog /> };
  /// "Report a problem" (docs/bug-reports.md).
  member report_problem(_unit: ()) => dialogs: view! { <ReportProblemDialog /> };
  /// The accounts on this computer (desktop, #214).
  member accounts(_unit: ()) => dialogs: view! { <AccountsDialog /> };
  member device_approval(_unit: ()) => dialogs: view! { <DeviceApprovalDialog /> };
  member calls_unavailable(_unit: ()) => dialogs: view! { <CallsUnavailableDialog /> };
  /// Another device asking to be linked to this account, once one asks.
  member link_requests(
    requests: RwSignal<Vec<LinkRequestView>>,
    active: RwSignal<Option<(LinkRequestView, LinkStep)>>
  ) => dialogs: view! {
    <LinkRequestCards requests=requests active=active />
  };
  /// The formatting toolbar above the message input: off until it is turned on.
  both format_toolbar(active: Signal<ActiveFormats>, on_action: Callback<FormatAction>) => dialogs: view! {
    <FormatToolbarPanel active=active on_action=on_action />
  };
  /// The desktop app's update banner; the browser has no updates to show and never loads it.
  member update_notice(_unit: ()) => dialogs: view! { <UpdateNoticeBanner /> };
  /// The desktop app's downloads button and list; the browser has its own and never loads them.
  member downloads(_unit: ()) => dialogs: view! { <DownloadsButton /> };
  /// The emoji picker and the date pills' menu, the first time they open.
  both emoji_picker(anchor: web_sys::Element, on_pick: Callback<String>, on_close: Callback<()>, returns_focus: bool, maybe_on_sticker: Option<Callback<teamcraft_proto::StickerRef>>) => dialogs: view! {
    <EmojiPickerPanel anchor=anchor on_pick=on_pick on_close=on_close returns_focus=returns_focus maybe_on_sticker=maybe_on_sticker />
  };
  both date_jump(conversation: ConversationId, menu: DateJumpMenu) => dialogs: view! { <DateJumpPanel conversation=conversation menu=menu /> };
  /// What a browser tab shows while another tab of the account runs the app (#744).
  member tab_elsewhere(tab: Signal<TabState>) => dialogs: view! { <TabElsewhere tab=tab /> };
  /// The bar of a voice message while it is explained, recorded and sent (#1699). The recording
  /// runs in the app (`VoiceRecorder`), so a held button records while the bar loads.
  both voice_bar(key: ComposerKey, max_seconds: u32, on_send: Callback<()>) => voice_note: view! {
    <VoiceBar key=key max_seconds=max_seconds on_send=on_send />
  };
  /// A voice message's card, the first time one is on screen (#204).
  both voice_card(file: FileInfo) => voice_note: view! { <VoiceCard file=file /> };
  /// The notice before guests lose their access (#212), once a guest's access runs out soon: few
  /// pages ever show it (#1699).
  member guest_notice(_unit: ()) => notices: view! { <GuestNotice /> };
  /// The account menu behind the user's picture and the custom status it opens.
  member status_menu(_unit: ()) => account: view! { <StatusMenu /> };
  member custom_status(_unit: ()) => account: view! { <CustomStatusDialog /> };
  member status_duration(_unit: ()) => account: view! { <StatusDurationDialog /> };
  /// Home pages a first visit doesn't open (Meetings and People have their own chunks), and a
  /// conversation's side panels except the thread.
  member saved(_unit: ()) => places: view! { <SavedView /> };
  member scheduled(_unit: ()) => places: view! { <ScheduledView /> };
  member drafts(_unit: ()) => places: view! { <DraftsView /> };
  member files(_unit: ()) => places: view! { <FilesView /> };
  /// A conversation's Files tab (#1699).
  both channel_files(conversation: ConversationId, on_show_message: Callback<MessageId>) => places: view! {
    <ChannelFiles
      conversation=conversation
      panel_id=ChannelTab::Files.panel_id()
      labelled_by=ChannelTab::Files.tab_id()
      on_show_message=on_show_message
    />
  };
  /// The Files place's sidebar: its filters and scopes (#1510).
  member files_sidebar(_unit: ()) => places: view! { <FilesSidebar /> };
  member call_history(_unit: ()) => places: view! { <CallsView /> };
  member pins(conversation: ConversationId) => places: view! { <PinsPanel conversation=conversation /> };
  member members(conversation: ConversationId) => places: view! { <MembersPanel conversation=conversation /> };
  /// Activity (#752): its list in the sidebar's place and its main column.
  member activity_list(_unit: ()) => activity: view! { <ActivitySidebar /> };
  member activity_home(_unit: ()) => activity: view! { <ActivityHome /> };
  /// A channel's shared page (#1221) with the CRDT it is edited with: loads when its tab opens.
  both canvas(conversation: ConversationId) => canvas: view! { <CanvasView conversation=conversation /> };
  /// The log view of an integration channel: its toolbar and the filtered log.
  both integration_feed(conversation: ConversationId) => log: view! { <IntegrationFeed conversation=conversation /> };
  /// The desktop app's window controls (`desktop_only`): a browser never loads them (#1462).
  member window_controls(_unit: ()) => desktop: view! { <WindowControls /> };
  /// The composer's link preview (#2073): only the desktop app's core can read other sites.
  member composer_link_card(conversation: ConversationId, maybe_thread: Option<ThreadId>) => desktop: view! {
    <ComposerLinkPreviewCard conversation=conversation maybe_thread=maybe_thread />
  };
  /// The desktop app's question about a link from outside, and taking those links from the shell.
  member app_link_prompt(links: AppLinks) => desktop: {
    links.listen();
    view! { <AppLinkPrompt links=links /> }
  };
  /// The public page of a share link (`/f/<id>`, e2ee.md §4.5.1), a page of its own: neither a
  /// member nor a guest needs it (#1413).
  #[cfg(target_arch = "wasm32")]
  member share_download(id: String, fragment: String) => share: view! { <ShareDownloadPage id=id fragment=fragment /> };
}

split! { both calls,
  /// The page's call module for a meeting guest's device check (#1928), before the guest has an
  /// account; `None` in a browser without calls. With the call screens' module.
  pub fn guest_devices(_unit: ()) -> Result<Option<GuestDevices>, SplitLoaderError> {
    Ok(GuestDevices::for_page())
  }
}

split! { both calls,
  /// The page's callbacks for the call module (`web_calls::Callbacks`), with the JSON readers of
  /// what the module reports: in the call screens' module, which a call's screens load first (#1699).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn call_callbacks(
    host: std::rc::Weak<crate::web_calls::WebCallHost>,
  ) -> Result<Result<crate::web_calls::Callbacks, String>, SplitLoaderError> {
    Ok(crate::web_calls::Callbacks::new(host))
  }
}

split! { member calls,
  /// A media report for the screen shares' meter (`share_quality`, #1733): the report's readers and
  /// the meter only run while a screen is shared in a call, so they are in the call screens' module,
  /// not in the signed-in app.
  pub fn share_report(
    maybe_json: Option<teamcraft_client_api::video_stats::VideoStatsJson>,
  ) -> Result<(), SplitLoaderError> {
    crate::share_quality::observe(maybe_json);
    Ok(())
  }
}

split! { member desktop,
  /// An attachment dragged out of the desktop app (`drag_out.rs`, #208), loaded with the first drag.
  pub fn drag_file_out(
    state: AppState,
    i18n: I18n,
    file: crate::drag_out::DraggedFile,
  ) -> Result<(), SplitLoaderError> {
    crate::drag_out::drag(state, i18n, file);
    Ok(())
  }
}

split! { member calendar_reminders,
  /// A turn of the calendar reminders' planner (`calendar_reminders.rs`, docs/calendar.md §8.1): the
  /// planner and the notifications' wording, in a module of their own that a member's page loads
  /// with the first turn after its start, a meeting guest's never. Not with the calendar's views:
  /// reminders fire while the calendar was never opened.
  pub fn calendar_reminders(
    state: AppState,
    i18n: I18n,
    turn: crate::calendar_reminders::Turn,
  ) -> Result<(), SplitLoaderError> {
    crate::calendar_reminders::run_turn(state, i18n, turn);
    Ok(())
  }
}

split! { member own_reminders,
  /// A turn of the planner of the user's own reminders (`reminders.rs`, docs/reminders.md), loaded
  /// like the calendar's: with the first turn after a member's start.
  pub fn own_reminders(
    state: AppState,
    i18n: I18n,
    turn: crate::reminders::Turn,
  ) -> Result<(), SplitLoaderError> {
    crate::reminders::run_turn(state, i18n, turn);
    Ok(())
  }
}

split! { member sounds,
  /// The app's own message sounds (#800), synthesized by teamcraft-media in the page: a first visit
  /// doesn't need them, so they load with the first sound (the page keeps each one once made).
  #[cfg(target_arch = "wasm32")]
  pub fn message_sound(
    sound: teamcraft_client_api::message_sound::BuiltInSound,
  ) -> Result<Vec<f32>, SplitLoaderError> {
    Ok(teamcraft_media::message_sounds::synthesize(sound))
  }
}

split! { member links,
  /// What to do with a link from outside the app (`app_link::next_step`), which names who owns a
  /// host from the Public Suffix List (`psl`: about 0.9 MB before wasm-opt, 0.26 MB gzip after).
  /// Only the desktop app receives such links, so the list loads with the first one instead of with
  /// every page (#1148). A module of its own: in `dialogs` every member's first emoji picker or
  /// profile would load it too, and it shares almost nothing with the other modules.
  pub fn app_link_step(
    link: &AppLink,
    maybe_active: Option<&ServerOrigin>,
    is_server_locked: bool,
  ) -> Result<AppLinkStep, SplitLoaderError> {
    Ok(next_step(link, maybe_active, is_server_locked))
  }
}

/// A small window of the desktop app's own (#650, #2077): a page the shell opens under its label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellWindow {
  /// The incoming call's card.
  IncomingCall,
  /// The controls of a call going on in the main window.
  CallMini,
}

split! { member desktop,
  /// Mounts one of the desktop app's small windows. A browser never opens them, so their pages are
  /// in the desktop app's module, which the shell serves from the disk (#1699).
  pub fn mount_shell_window(window: ShellWindow) -> Result<(), SplitLoaderError> {
    match window {
      ShellWindow::IncomingCall => crate::components::incoming_call::mount_call_window(),
      ShellWindow::CallMini => crate::components::call_mini_window::mount(),
    }
    Ok(())
  }
}

split! { member admin,
  /// Reading the administration console's data (`admin_live.rs`): the lists, their details and the
  /// wire types they arrive in, which only an admin's console needs. They load with the console's
  /// chunk.
  pub fn admin_refresh(live: AdminLive) -> Result<Pin<Box<dyn Future<Output = ()>>>, SplitLoaderError> {
    Ok(Box::pin(async move { live.refresh_once().await }))
  }
}

split! { member admin,
  /// The console's other requests (changes, on-demand data, connection tests), in its chunk as well.
  pub fn admin_task(
    live: AdminLive,
    task: AdminTask,
  ) -> Result<Pin<Box<dyn Future<Output = ()>>>, SplitLoaderError> {
    Ok(Box::pin(async move { live.perform(task).await }))
  }
}

/// An engine request a split module runs, on its way (#1413).
#[cfg(target_arch = "wasm32")]
#[cfg(feature = "member")]
pub(crate) type EngineRun<'a> = Pin<Box<dyn Future<Output = Result<(), teamcraft_core::CoreError>> + 'a>>;

/// The member-only rounds of the upkeep on their way: whether the store may have changed.
#[cfg(target_arch = "wasm32")]
#[cfg(feature = "member")]
pub(crate) type MemberRoundsRun<'a> = Pin<Box<dyn Future<Output = bool> + 'a>>;

/// A step of the data export on its way.
#[cfg(target_arch = "wasm32")]
#[cfg(feature = "member")]
pub(crate) type ExportRun<'a> = Pin<
  Box<
    dyn Future<Output = Result<teamcraft_core::export::ExportStep, teamcraft_core::export::ExportError>> + 'a,
  >,
>;

/// A chat request in JSON, between two tabs of an account (`tabs`) or to the desktop shell
/// (`shell`), on its way.
pub(crate) type ChatRun<T> = Pin<Box<dyn Future<Output = Result<T, String>>>>;

split! { app workspace_engine,
  /// The engine's side of the workspace dialogs, a channel's settings and members, and the console's
  /// changes to spaces and channels (`CommandPart::Workspace`, #1413): a guest's page and a member's
  /// first screen never run it, so a browser loads it with the first command that needs it. Like the
  /// other `…_engine` modules it is apart from the dialogs that ask (#2412): the desktop app's page
  /// opens those as well, but its core runs in the shell.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn workspace_command(
    client: &mut crate::web_core::WebClient,
    command: teamcraft_core::ui_backend::CoreCommand,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(client.run_workspace_command(command)))
  }
}

split! { app workspace_engine,
  /// A new channel or member through the engine (`engine_parts::EnginePart::Workspace`), with the
  /// commands of the workspace dialogs.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn workspace_action(
    client: &mut crate::web_core::WebClient,
    action: teamcraft_client_api::remote::ChatAction,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(crate::engine_parts::workspace_action(client, action)))
  }
}

split! { app settings_engine,
  /// A new recovery passphrase or key (`engine_parts::EnginePart::Settings`), which the security settings
  /// ask for.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn settings_action(
    client: &mut crate::web_core::WebClient,
    action: teamcraft_client_api::remote::ChatAction,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(crate::engine_parts::settings_action(client, action)))
  }
}

split! { both engine,
  /// The browser's core itself (`web_core::run_core`: the client, its store, sync and MLS), in a
  /// module of its own (#2384). A browser's page, or its core's worker, loads it when it starts its
  /// core; the desktop app's page talks to the core in the shell and never does, so its WebKit
  /// doesn't compile the engine (JavaScriptCore keeps about four times a module's bytes for it).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn run_core(
    start: crate::web_core::CoreStart,
  ) -> Result<Pin<Box<dyn Future<Output = ()>>>, SplitLoaderError> {
    Ok(Box::pin(crate::web_core::run_core(start)))
  }
}

split! { both sql_store,
  /// The encrypted SQLite store (docs/unread-model.md §9): in the core's worker on OPFS (store plan
  /// S6) or in the page on its IndexedDB mirror (S7: a member's core by default, a meeting guest's
  /// always), moved from the sealed records on the first start (and a worker's from the page's
  /// mirror): `on_progress` hears the move and may stop it. Everything that opens SQLite is in this
  /// module of its own, so the app's main module never reaches SQLite: a guest loads it only after
  /// the lobby shows ([`prefetch_sql_store`]), the desktop page never.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn open_sql_store(
    place: teamcraft_core::store::SqlPlace,
    name: String,
    key: teamcraft_crypto::secret::SymmetricKey,
    on_progress: Box<dyn FnMut(u8) -> std::ops::ControlFlow<()>>,
  ) -> Result<SqlStoreOpen, SplitLoaderError> {
    use teamcraft_core::store::{SqlCipherLimits, SqlOpening, SqlPlace, WebStore, open_moved_sql_store};
    Ok(Box::pin(async move {
      let started_ms = js_sys::Date::now();
      let (store, opening) =
        open_moved_sql_store(place, &name, &key, SqlCipherLimits::default(), on_progress).await?;
      match opening {
        SqlOpening::Opened => {
          tracing::info!(
            ?place,
            open_ms = js_sys::Date::now() - started_ms,
            "opened the SQL store"
          )
        },
        SqlOpening::Moved(report) => tracing::info!(
          ?place,
          open_ms = js_sys::Date::now() - started_ms,
          messages = report.messages,
          "moved the local store to the SQL store"
        ),
      }
      Ok(match place {
        SqlPlace::Worker => WebStore::sql(store),
        SqlPlace::Page => WebStore::sql_in_page(store, &name),
      })
    }))
  }
}

split! { both sql_store,
  /// Loads the `sql_store` module ahead of the guest's knock, once the lobby shows and its device
  /// check loaded: the knock opens the store, and doesn't wait for the download then.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn prefetch_sql_store() -> Result<(), SplitLoaderError> {
    Ok(())
  }
}

split! { both sql_store,
  /// Deletes the account's SQL store (its pool on OPFS), in the `sql_store` split: unregistering the
  /// pool's VFS calls into SQLite, which the app's main module must not reach (#2633).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn delete_sql_store(name: String) -> Result<SqlStoreDelete, SplitLoaderError> {
    Ok(Box::pin(async move {
      teamcraft_core::store::delete_sql_store(&name).await
    }))
  }
}

/// What [`delete_sql_store`] answers.
#[cfg(target_arch = "wasm32")]
pub(crate) type SqlStoreDelete = Pin<Box<dyn Future<Output = Result<(), teamcraft_core::store::StoreError>>>>;

/// What [`open_sql_store`] answers: the store, or why it didn't open.
#[cfg(target_arch = "wasm32")]
pub(crate) type SqlStoreOpen =
  Pin<Box<dyn Future<Output = Result<teamcraft_core::store::WebStore, teamcraft_core::store::StoreError>>>>;

split! { app engine,
  /// The member-only rounds of the core's upkeep (`Upkeep::run_member_rounds`: signing roles, the
  /// roster and channels' role logs, removing leavers), with the core that runs them: the guest build
  /// has none of it, and the desktop app's page never loads it (#2412).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn member_rounds(
    turn: crate::engine_parts::MemberRoundsTurn<'_>,
  ) -> Result<MemberRoundsRun<'_>, SplitLoaderError> {
    Ok(Box::pin(turn.upkeep.run_member_rounds(turn.client)))
  }
}

split! { member session,
  /// Where a member's store lives (`store::store_home`), in the signed-in app's module: only a member's
  /// page asks (whether the page or its worker runs the core), so a meeting guest's lobby doesn't
  /// download the IndexedDB probe it takes.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn store_home(
    name: String,
  ) -> Result<StoreProbe<teamcraft_core::store::StoreHome>, SplitLoaderError> {
    Ok(Box::pin(
      async move { teamcraft_core::store::store_home(&name).await },
    ))
  }
}

split! { member session,
  /// Whether the page's IndexedDB mirror holds a member's store (`store::has_page_sql_store`), in the
  /// signed-in app's module like [`store_home`]: the page asks the service worker to fetch its push
  /// code with SQLite then.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn has_page_sql_store(name: String) -> Result<StoreProbe<bool>, SplitLoaderError> {
    Ok(Box::pin(async move {
      teamcraft_core::store::has_page_sql_store(&name).await
    }))
  }
}

/// What [`store_home`] and [`has_page_sql_store`] answer.
#[cfg(target_arch = "wasm32")]
pub(crate) type StoreProbe<T> = Pin<Box<dyn Future<Output = Result<T, teamcraft_core::store::StoreError>>>>;

split! { app calendar_engine,
  /// The upkeep's calendar round (`Upkeep::run_calendar_round`, docs/calendar.md §11), in the
  /// calendars' engine module: a member's page loads it after its start, a meeting guest's never.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn calendar_round(
    turn: crate::engine_parts::MemberRoundsTurn<'_>,
  ) -> Result<MemberRoundsRun<'_>, SplitLoaderError> {
    Ok(Box::pin(turn.upkeep.run_calendar_round(turn.client)))
  }
}

split! { app calendar_engine,
  /// The engine's side of the calendars' commands (`CommandPart::Calendar`): writes, sync and
  /// protection, with the round above.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn calendar_command(
    client: &mut crate::web_core::WebClient,
    command: teamcraft_core::ui_backend::CoreCommand,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(client.run_calendar_part_command(command)))
  }
}

split! { app calendar_engine,
  /// The calendars' reads (`ChatQuery::answer_calendar`: ranges expanded from the stored iCalendar,
  /// reminders, settings), with the rest of the calendars' engine.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn calendar_query(
    backend: &teamcraft_core::ui_backend::CoreChatBackend<crate::web_core::Store>,
    query: teamcraft_client_api::remote::ChatQuery,
  ) -> Result<teamcraft_client_api::remote::ChatAnswer, SplitLoaderError> {
    Ok(query.answer_calendar(backend))
  }
}

split! { app settings_engine,
  /// The engine's side of the security settings' devices and last-seen choice
  /// (`CommandPart::Settings`, #1462).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn settings_command(
    client: &mut crate::web_core::WebClient,
    command: teamcraft_core::ui_backend::CoreCommand,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(client.run_settings_command(command)))
  }
}

split! { app dialogs_engine,
  /// The engine's side of the share link dialog (`CommandPart::Dialogs`, #1462): making a link (with
  /// its password's key derivation), listing and revoking them.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn dialogs_command(
    client: &mut crate::web_core::WebClient,
    command: teamcraft_core::ui_backend::CoreCommand,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(client.run_dialogs_command(command)))
  }
}

split! { app settings_engine,
  /// One step of "Export my data" (`web_export.rs`), whose card is in the security settings.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn export_step(
    turn: crate::web_export::ExportTurn<'_>,
  ) -> Result<ExportRun<'_>, SplitLoaderError> {
    Ok(Box::pin(turn.step()))
  }
}

split! { app settings,
  /// "Export my data" asked of the page's core in JSON (`core_data_export`): the request's readers
  /// and the status's writers are in the settings' module, with the card that asks (#1699).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn data_export_command(
    args: serde_json::Value,
  ) -> Result<ChatRun<serde_json::Value>, SplitLoaderError> {
    Ok(Box::pin(crate::web_core::data_export_json(args)))
  }
}

split! { app admin_engine,
  /// The console's engine operations (`engine_parts::EnginePart::Admin`): the workspace's policy and
  /// roster, and its operations on users and their chats.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn admin_action(
    client: &mut crate::web_core::WebClient,
    action: teamcraft_client_api::remote::ChatAction,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(crate::engine_parts::admin_action(client, action)))
  }
}

split! { app admin_engine,
  /// The engine's side of the console's own changes (`CommandPart::Admin`).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn admin_command(
    client: &mut crate::web_core::WebClient,
    command: teamcraft_core::ui_backend::CoreCommand,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(client.run_admin_command(command)))
  }
}

split! { app engine,
  /// The engine's side of what only a member's page asks for (`CommandPart::Member`: the status,
  /// favorites, scheduled messages, a host's side of meetings, …), with the core like the upkeep's
  /// member rounds: the guest build has none of it (#1462), and the desktop app's page never loads it.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn member_command(
    client: &mut crate::web_core::WebClient,
    command: teamcraft_core::ui_backend::CoreCommand,
  ) -> Result<EngineRun<'_>, SplitLoaderError> {
    Ok(Box::pin(client.run_member_command(command)))
  }
}

split! { both tabs,
  /// The page's UI hands chat actions and queries to the core typed (`web_core::act`, `query`); in
  /// JSON they only travel between two tabs of an account (#744). The JSON code of `ChatAction`,
  /// `ChatQuery` and `ChatAnswer` (about 0.65 MB of the app before wasm-opt) is in this module of its
  /// own (#1413), which loads when another tab of the account asks something of this one.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn chat_request_from_json(
    command: String,
    args: serde_json::Value,
  ) -> Result<ChatRun<serde_json::Value>, SplitLoaderError> {
    Ok(Box::pin(crate::web_core::serve_chat_json(command, args)))
  }
}

split! { member tabs,
  /// What the page of the core's worker asks of it for its calls and streams (#2397): only a page
  /// whose core runs in the worker asks, so this is in `tabs`, which such a page loads anyway.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn serve_worker_page_command(
    command: String,
    args: serde_json::Value,
  ) -> Result<ChatRun<serde_json::Value>, SplitLoaderError> {
    Ok(Box::pin(crate::web_core::serve_worker_page_command(
      command, args,
    )))
  }
}

split! { both tabs,
  /// Starts this page's core in its worker (#2363): only a member's page runs one, so the link's start,
  /// what it hears from the worker and what it does on the page lifecycle (#2407) are in `tabs`, not
  /// in a guest's download.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn start_core_worker(
    start: crate::core_worker::WorkerStart,
    on_event: Box<dyn Fn(crate::core_worker::WorkerEvent)>,
  ) -> Result<WorkerStartRun, SplitLoaderError> {
    Ok(Box::pin(crate::core_worker::WorkerLink::start(start, on_event)))
  }
}

/// A started worker's link, or why it didn't start.
#[cfg(target_arch = "wasm32")]
pub(crate) type WorkerStartRun =
  Pin<Box<dyn Future<Output = Result<Rc<crate::core_worker::WorkerLink>, crate::core_worker::StartFailure>>>>;

split! { both tabs,
  /// A follower tab's chat action, as JSON for the tab that runs the core (or this tab's core worker).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn act_in_owner_tab(
    link: crate::web_core::CoreLink,
    action: teamcraft_client_api::remote::ChatAction,
  ) -> Result<ChatRun<()>, SplitLoaderError> {
    Ok(Box::pin(crate::web_core::act_in_owner_tab(link, action)))
  }
}

split! { both tabs,
  /// A follower tab's chat query, as JSON for the tab that runs the core.
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn query_owner_tab(
    link: crate::web_core::CoreLink,
    query: teamcraft_client_api::remote::ChatQuery,
  ) -> Result<ChatRun<teamcraft_client_api::remote::ChatAnswer>, SplitLoaderError> {
    Ok(Box::pin(crate::web_core::query_owner_tab(link, query)))
  }
}

split! { both tabs,
  /// A follower tab's read of the snapshot or a feed, as JSON for the tab that runs the core (#1699).
  #[cfg(target_arch = "wasm32")]
  pub(crate) fn read_in_owner_tab(
    link: crate::web_core::CoreLink,
    read: crate::remote_backend::CoreRead,
  ) -> Result<ChatRun<crate::remote_backend::CoreReadAnswer>, SplitLoaderError> {
    Ok(Box::pin(crate::web_core::read_in_owner_tab(link, read)))
  }
}

split! { app shell,
  /// The desktop shell takes chat actions and queries in JSON (`core_action`, `core_query`); a browser
  /// hands them to the page's core typed. So the JSON code of `ChatAction` and `ChatAnswer` (about
  /// 0.65 MB before wasm-opt, shared with `tabs`) is in a module only the desktop app loads (#1413).
  pub(crate) fn shell_action(
    action: teamcraft_client_api::remote::ChatAction,
  ) -> Result<ChatRun<()>, SplitLoaderError> {
    Ok(Box::pin(crate::remote_backend::shell_action(action)))
  }
}

split! { app shell,
  /// A chat query for the desktop shell, as JSON.
  pub(crate) fn shell_query(
    query: teamcraft_client_api::remote::ChatQuery,
  ) -> Result<ChatRun<teamcraft_client_api::remote::ChatAnswer>, SplitLoaderError> {
    Ok(Box::pin(crate::remote_backend::shell_query(query)))
  }
}

split! { app shell,
  /// A read of the snapshot or a feed from the desktop shell, in JSON: the readers of the snapshot's
  /// JSON were in every first visit (#1699).
  pub(crate) fn shell_read(
    read: crate::remote_backend::CoreRead,
  ) -> Result<ChatRun<crate::remote_backend::CoreReadAnswer>, SplitLoaderError> {
    Ok(Box::pin(crate::remote_backend::shell_read(read)))
  }
}

/// Shows the view `load` builds once its chunk is there: a placeholder until then, and a message
/// with a retry when the chunk can't be loaded.
pub fn lazy_area<F, Fut>(place: Place, load: F) -> AnyView
where
  F: Fn() -> Fut + 'static,
  Fut: Future<Output = Result<AnyView, SplitLoaderError>> + 'static,
{
  // Only this boxing is per caller: the views below are built once for every area. Generic, they
  // were copied for each caller's closure types, a few kB of the first visit each.
  area_view(place, None, Rc::new(move || Box::pin(load())))
}

/// A part only the desktop app shows (`desktop`): nothing in a browser, and in the desktop app the
/// view once its module is there, without a placeholder, as the shell serves it from the disk. A
/// module that doesn't load leaves the part out.
pub fn desktop_only<F, Fut>(load: F) -> AnyView
where
  F: FnOnce() -> Fut + 'static,
  Fut: Future<Output = Result<AnyView, SplitLoaderError>> + 'static,
{
  if !crate::auth::tauri::is_available() {
    return ().into_any();
  }
  let is_ready = RwSignal::new(false);
  let ready: StoredValue<Option<AnyView>, LocalStorage> = StoredValue::new_local(None);
  spawn_local_scoped_with_cancellation(async move {
    match load().await {
      Ok(view) => {
        // Fails only when the part is gone; the view then goes with this task.
        let _ = ready.try_update_value(|slot| *slot = Some(view));
        is_ready.set_if_alive(true);
      },
      Err(error) => tracing::warn!(%error, "a part of the desktop app did not load"),
    }
  });
  view! {
    {move || is_ready.get().then(|| ready.try_update_value(Option::take).flatten())}
  }
  .into_any()
}

/// The administration console. Its texts are a file of their own on the web, fetched here before
/// its view is built (`I18n::load_texts`, #1462): a text read before they arrive would show its
/// key, and nothing would render it again when they came.
pub fn admin_console_area(section: AdminSection) -> AnyView {
  let i18n = use_i18n();
  area_view(
    Place::Pane,
    Some(Rc::new(move || Box::pin(i18n.load_texts(TextPart::Admin)))),
    Rc::new(move || Box::pin(admin_console(section))),
  )
}

/// [`lazy_area`] for a part of the calendar (`calendar`, `calendar_sidebar`, `calendar_connect`):
/// its texts are a file of their own on the web, fetched with its chunk, as the console's.
pub fn calendar_area<F, Fut>(place: Place, load: F) -> AnyView
where
  F: Fn() -> Fut + 'static,
  Fut: Future<Output = Result<AnyView, SplitLoaderError>> + 'static,
{
  let i18n = use_i18n();
  area_view(
    place,
    Some(Rc::new(move || Box::pin(i18n.load_texts(TextPart::Calendar)))),
    Rc::new(move || Box::pin(load())),
  )
}

/// [`lazy_area`] for any loader.
fn area_view(place: Place, maybe_first: Option<AreaFirst>, load: Rc<dyn Fn() -> AreaLoad>) -> AnyView {
  let i18n = use_i18n();
  let phase = RwSignal::new(Phase::Loading);
  let ready: StoredValue<Option<AnyView>, LocalStorage> = StoredValue::new_local(None);
  // The area's owner, also for a retry from the error view (whose own owner goes as soon as the
  // phase changes): the view is built under it, and loading stops when the area goes, so a view
  // never comes up under a disposed owner (whose cleanups, like a call screen releasing the
  // camera, would never run).
  let owner = Owner::current();
  let start: Rc<dyn Fn()> = Rc::new(move || {
    let run = || {
      phase.set(Phase::Loading);
      let maybe_first = maybe_first.as_ref().map(|first| first());
      let loading = load();
      spawn_local_scoped_with_cancellation(async move {
        if let Some(first) = maybe_first
          && let Err(error) = first.await
        {
          tracing::warn!(%error, "what a part of the app needs did not load");
          phase.set_if_alive(Phase::Failed);
          return;
        }
        match loading.await {
          Ok(view) => {
            // Fails only when the area is gone; the view then goes with this task.
            let _ = ready.try_update_value(|slot| *slot = Some(view));
            phase.set_if_alive(Phase::Ready);
          },
          Err(error) => {
            tracing::warn!(%error, "a part of the app did not load");
            phase.set_if_alive(Phase::Failed);
          },
        }
      });
    };
    match &owner {
      Some(owner) => owner.with(run),
      None => run(),
    }
  });
  start();
  // Views are `Send`; the loader stays on this thread.
  let start = StoredValue::new_local(start);
  let class = place.class();
  view! {
    {move || match phase.get() {
      Phase::Loading => {
        view! {
          <div class=format!("lazy-area {class}") role="status" aria-busy="true">
            <span class="spinner" aria-hidden="true"></span>
          </div>
        }
        .into_any()
      },
      Phase::Ready => ready
        .try_update_value(Option::take)
        .flatten()
        .unwrap_or_else(|| ().into_any()),
      Phase::Failed => {
        // A part of the start that failed to load is the first view: the loading screen must go.
        crate::startup::first_view();
        let retry = move |_| start.with_value(|start| start());
        let maybe_close = (place == Place::Overlay).then(|| {
          let maybe_state = use_context::<AppState>();
          view! {
            <button class="btn" on:click=move |_| maybe_state.iter().for_each(AppState::close_overlay)>
              {move || i18n.t("close")}
            </button>
          }
        });
        view! {
          <div class=format!("lazy-area lazy-area-failed {class}") role="alert">
            <div class="lazy-area-card">
              <p>{move || i18n.t("area-load-failed")}</p>
              <div class="lazy-area-actions">
                {maybe_close}
                // After a deploy the chunk is gone and only a reload (into the new release) helps.
                <button class="btn" on:click=move |_| crate::bundle::reload()>{move || i18n.t("area-reload")}</button>
                <button class="btn btn-primary" on:click=retry>{move || i18n.t("loader-retry")}</button>
              </div>
            </div>
          </div>
        }
        .into_any()
      },
    }}
  }
  .into_any()
}

impl Place {
  fn class(self) -> &'static str {
    match self {
      Self::Pane => "lazy-area-pane",
      Self::Overlay => "lazy-area-overlay",
      Self::Screen => "lazy-area-screen",
      Self::Sidebar => "sidebar",
      Self::Panel => "side-panel",
      Self::Inline => "lazy-area-inline",
      Self::Popover => "lazy-area-popover",
    }
  }
}
