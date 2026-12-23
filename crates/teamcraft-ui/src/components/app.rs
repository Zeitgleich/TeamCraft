use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use leptos::ev;
use leptos::prelude::*;
use teamcraft_client_api::failure::{ActionFailure, FailureKind};
use teamcraft_client_api::os_notify::{NotificationTag, OsNotification, OsNotificationKind};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::app_links::{AppLinks, OpenInAppButton};
use crate::areas::{self, Place, lazy_area};
use crate::attention::{
  AttentionReporter, AttentionSignals, LockReading, OsIdle, away_after, is_attentive, last_activity_at,
};
use crate::auth::tauri;
use crate::backend::Backend;
use crate::calls::CallPhase;
use crate::calls::{
  AudioDeviceChange, AudioKind, AudioOffer, BackgroundEffect, CallAudioDevice, CallEndReason, CallEvent,
  CallRequest, CallStatusSounds, CameraFallback, MediaDevice, MediaDevices, RingbackTone, VideoQuality,
  audio_device_change, system_default_device,
};
use crate::clock::now_ms;
use crate::components::announcement_banner::AnnouncementBanner;
use crate::components::bottom_nav::BottomNav;
use crate::components::browser_support_banner::BrowserSupportBanner;
use crate::components::bundle_banner::{BundleBanner, ReleaseBanner};
use crate::components::channel_view::ChannelView;
use crate::components::desktop_notify::DesktopNotificationPrompt;
use crate::components::edge_swipe::EdgeSwipeBack;
use crate::components::file_drop;
use crate::components::first_sync_bar::FirstSyncBar;
use crate::components::getting_started::GettingStarted;
use crate::components::home::{HomeSidebar, HomeStart};
use crate::components::icons::{Icon, IconName};
use crate::components::incoming_call::IncomingCallDialog;
use crate::components::link_request_prompt::LinkRequestPrompt;
use crate::components::notification_prompt::NotificationPrompt;
use crate::components::offline_banner::OfflineBanner;
use crate::components::persistence_prompt::PersistencePrompt;
use crate::components::rail::SpaceRail;
use crate::components::roster_banner::RosterBanner;
use crate::components::settings_tabs::apply_call_prefs;
use crate::components::sidebar::Sidebar;
use crate::components::sidebar_resizer::SidebarResizer;
use crate::components::storage_banner::StorageBanner;
use crate::components::thread_panel::ThreadPanel;
use crate::components::top_bar::TopBar;
use crate::components::update_notice::UpdateNotice;
use crate::components::window_controls::provide_window_chrome;
use crate::history::{Travel, travel};
use crate::i18n::{I18n, provide_i18n, use_i18n};
use crate::meetings::parse_guest_link;
use crate::model::TimestampMs;
use crate::model::{ConversationId, ConversationKind, SpaceId, UserId};
use crate::motion::use_leave_ghost;
use crate::navigation::Step;
use crate::notify_sync::NotificationSync;
use crate::prefs::{CallPrefs, Zoom};
use crate::reactive::{OwnerLiveness, use_interval};
use crate::settings::{Settings, Theme};
use crate::share_into::{ShareInbox, ShareNotice};
use crate::state::{AppState, MainView, Overlay, RailEntry, SidePanel, ToastAction, ToastTone};
use crate::tab_handover::PERSIST_DRAFTS_EVENT;
use crate::toast_motion::{Swipe, use_flip_stack};
use crate::toast_timer::Hold;
use crate::viewport::{CompactDepth, CompactPane, PaneStep};

#[component]
pub fn App() -> impl IntoView {
  let settings = Settings::load();
  let i18n = page_basics(settings);
  provide_window_chrome();
  if tauri::is_available() {
    sync_tray_labels(i18n);
  }
  let links = AppLinks::provide();
  let inbox = ShareInbox::provide();
  inbox.listen();
  // Above every screen: sign-in has no top bar, but the window still needs its controls. They and
  // the question about a link from outside are the desktop app's: a module of their own that a
  // browser never loads (#1462), which takes the links from the shell once it is there.
  view! {
    {areas::desktop_only(|| areas::window_controls(()))}
    {screen(settings)}
    {areas::desktop_only(move || areas::app_link_prompt(links))}
    <ShareNotice inbox=inbox />
  }
}

/// A meeting guest's page in the guest build (`src/bin/teamcraft-guest.rs`, #2571): the same
/// lobby and meeting as [`App`] shows for a guest link, with none of the signed-in app around it.
#[component]
pub fn GuestPage(link: crate::meetings::GuestLink) -> impl IntoView {
  page_basics(Settings::load());
  watch_bundle();
  guest_screen(link)
}

/// What every page sets up before its first view: the texts in the saved language, the look the
/// settings ask for and the server's brand. Returns the translator.
fn page_basics(settings: Settings) -> crate::i18n::I18n {
  let i18n = provide_i18n(settings.locale.get_untracked());
  // The settings signal is the source of truth; mirror it into the translator.
  Effect::new(move |_| i18n.set_locale(settings.locale.get()));
  apply_theme(settings.theme);
  apply_density(settings);
  apply_zoom(settings);
  apply_text_size(settings);
  crate::fonts::apply_font(settings);
  apply_language_attribute();
  apply_deleted_user_name(i18n);
  crate::brand::provide_brand(settings);
  let brand = crate::brand::Brand::use_current();
  crate::viewport::sync_theme_color(move || {
    settings.theme.track();
    settings.prefs.with(|prefs| prefs.display.color_theme.to_string());
    brand.0.track();
  });
  i18n
}

/// What the service worker says about the code that is running (docs/e2ee.md §9.3), and newer
/// releases: guests opening a meeting link switch to the newest one like members (#2707).
fn watch_bundle() {
  let bundle = crate::bundle::Bundle(RwSignal::new(crate::bundle::BundleState::Unknown));
  provide_context(bundle);
  let release = crate::bundle::Release(RwSignal::new(crate::bundle::ReleaseUpdate::Current));
  provide_context(release);
  if !tauri::is_available() {
    crate::bundle::watch(bundle.0);
    crate::bundle::watch_releases(release.0);
  }
}

/// The lobby and the meeting behind a guest link.
fn guest_screen(link: crate::meetings::GuestLink) -> AnyView {
  // A chunk of its own with the guest's meeting (`areas::guest_join`): a member's first visit
  // doesn't download the lobby (robustness.md, the signed-in budget).
  view! {
    // Above the lobby and the call: a guest's page too old for the server says so (#2707).
    <div class="guest-release-banner">
      <ReleaseBanner />
    </div>
    {lazy_area(Place::Screen, move || areas::guest_join(link.clone()))}
  }
  .into_any()
}

/// The guest page, the sign-in gate or (development) the demo shell.
fn screen(settings: Settings) -> AnyView {
  watch_bundle();

  // A meeting link gets the guest page before anything else.
  if let Some(link) = guest_link_here() {
    return guest_screen(link);
  }

  // A share link needs no sign-in either: the file's key is in the fragment. Its page is a chunk of
  // its own (#1413).
  #[cfg(target_arch = "wasm32")]
  if let Some((id, fragment)) = share_link_from_location() {
    return lazy_area(Place::Screen, move || {
      areas::share_download(id.clone(), fragment.clone())
    });
  }

  // The link page's code leaves the address before anything else of the signed-in app runs
  // (issue #2783); the link dialog asks about it once the app is up.
  #[cfg(all(target_arch = "wasm32", feature = "member"))]
  crate::device_link_page::take_from_location();

  #[cfg(feature = "demo")]
  if crate::settings::BackendMode::load() == crate::settings::BackendMode::Mock {
    let backend: Rc<dyn Backend> = Rc::new(crate::mock::MockBackend::new(now_ms()));
    // The meetings page talks to the server directly; the demo answers for it.
    let meetings = Rc::new(crate::mock_meetings::MockMeetings::new(now_ms()));
    provide_context(crate::meetings::MeetingsHub::new(
      crate::meetings::MeetingsClient::new(meetings),
    ));
    return view! { <Shell backend=backend settings=settings /> }.into_any();
  }
  // Ends in `SessionGate`, the module's first view (#1465).
  crate::start_timing::start(crate::start_timing::Part::SessionChunk);
  lazy_area(Place::Screen, move || areas::session(settings))
}

/// Everything after sign-in: the chat shell on top of a backend.
#[component]
pub fn Shell(backend: Rc<dyn Backend>, settings: Settings) -> impl IntoView {
  let i18n = use_i18n();
  let start = initial_location(backend.as_ref());
  let change_source = backend.clone();
  let state = AppState::new(backend, settings, start);
  state.provide();
  if let Some(inbox) = use_context::<ShareInbox>() {
    inbox.connect_app(state);
  }
  crate::components::typing_indicator::provide_typing_now(state);
  // Performance data of a signed-in start: only when nothing (a sign-in page) came first.
  let is_signed_in_start = !crate::startup::is_first_view_shown();
  crate::startup::first_view();
  if is_signed_in_start {
    // After the first view's effect: the channel list is on screen.
    Effect::new(|_| crate::perf::finish_start());
  }
  crate::viewport::watch_layout(state.layout);
  crate::viewport::track_visual_viewport();
  Effect::new(move |previous: Option<()>| {
    let layout = state.layout.get();
    if previous.is_some() {
      untrack(|| state.layout_changed(layout));
    }
  });
  focus_new_compact_pane(state);
  hold_toasts_while_hidden(state);
  persist_drafts_when_leaving();
  // Backends that load in the background (the desktop core) say so through this hook.
  change_source.set_change_notifier(Rc::new(move || state.backend_changed()));
  // A failed action is never silent (issue #322).
  crate::feedback::set_failure_sink(move |failure| state.show_failure(i18n, &failure));
  // The server being away is one quiet line above the composer, not a toast per request.
  provide_context(crate::components::connection_note::ConnectionNoteSlot::new());
  provide_context(crate::calendar_nav::CalendarNavSlot::new());
  Effect::new(move |_| state.tell_suspect_deletions(i18n));
  follow_crash_reports(state, settings, i18n);
  // Preferences the server enforces (push, do not disturb, mutes) follow the account on the server.
  if let Some(sync) = use_context::<StoredValue<NotificationSync, LocalStorage>>() {
    sync.get_value().start(settings);
  }
  // The rest of the settings follows the account in its encrypted data (issue #945).
  crate::settings_sync::start(state, settings);
  let link_menu = RwSignal::new(None::<crate::external_links::LinkMenuTarget>);
  provide_context(link_menu);
  crate::external_links::start(link_menu);
  provide_context(RwSignal::new(
    None::<crate::components::attachment_menu::AttachmentMenuTarget>,
  ));
  provide_context(RwSignal::new(
    None::<crate::components::entry_menu::EntryMenuTarget>,
  ));
  if tauri::is_available() {
    report_webview_downloads(state, i18n);
  }
  if tauri::has_core() {
    crate::os_alerts::start(state, i18n);
  }
  crate::calls::run_call_clock(state.call);
  crate::share_quality::run(state);
  sync_title(state);
  if tauri::is_available() {
    sync_tray(state, i18n);
    crate::tray_menu::start(state, i18n);
    crate::call_mini::start(state, i18n);
    crate::mute_shortcut::start(state);
  } else {
    sync_favicon(state);
  }
  crate::audio_player::stop_when_leaving(state);
  crate::voice_recorder::interrupt_when_needed(state);
  if let Some((_, conversation)) = start {
    state.open_conversation(conversation);
  }
  // The URL's place wins over the start; a notification click (below) wins over the URL.
  crate::history::start(state, i18n);
  // An app on this device opened the link page (issue #2783): the link dialog asks about it.
  if crate::device_link_page::is_pending() {
    state.overlay.set(Overlay::LinkDevice);
  }
  if !tauri::is_available() {
    open_conversations_from_notifications(state);
  }
  // `/remind` reminders come due while the app is open.
  let brand = crate::brand::Brand::use_current();
  crate::reactive::use_interval(REMINDER_CHECK_MS, move || {
    for reminder in crate::components::composer_commands::due_reminders(now_ms()) {
      let message = i18n.t_with("reminder-due", &[("text", &reminder.text)]);
      state.show_toast(message.clone());
      let shown = OsNotification {
        tag: NotificationTag::reminder(reminder.due_at),
        kind: OsNotificationKind::Reminder,
        title: brand.0.with_untracked(|brand| brand.display_name.clone()),
        maybe_body: Some(message),
        actions: Vec::new(),
        maybe_reply: None,
        maybe_picture: None,
        sound: Default::default(),
      };
      leptos::task::spawn_local(async move { tauri::show_notification(&shown).await });
    }
  });
  // Real calls (desktop shell or the page's call module); the demo's simulated ones need no wiring.
  // Untracked: the shell must not render again on every backend change.
  if untrack(|| state.read(|backend| backend.has_calls() && !backend.has_simulated_calls())) {
    connect_calls(state);
  }
  watch_activity(state);
  // Call defaults follow the settings (and set the initial state of the call session).
  let call_prefs = Memo::new(move |_| settings.prefs.get().calls);
  Effect::new(move |previous: Option<CallPrefs>| {
    let calls = call_prefs.get();
    state.call.phase.track();
    apply_call_prefs(state.call, previous.as_ref(), &calls)
  });

  let listener = window_event_listener(ev::keydown, move |ev| handle_global_shortcut(&ev, state));
  // Removed with the component: a late event must not reach its disposed signals.
  on_cleanup(move || listener.remove());
  file_drop::block_stray_file_drops();
  let banners = NodeRef::<leptos::html::Div>::new();
  track_banner_height(banners);
  let toast_stack = NodeRef::<leptos::html::Div>::new();
  use_flip_stack(toast_stack);
  let app_body = NodeRef::<leptos::html::Div>::new();
  let is_call_screen_up =
    move || state.call.phase.get() == CallPhase::Active && !state.call.is_minimized.get();
  let has_guest_notice = Memo::new(move |_| {
    state.read(|backend| !backend.expiring_guests().is_empty() || !backend.new_sponsorships().is_empty())
  });
  let edge_swipe = EdgeSwipeBack::new(state, app_body);
  // Which way the phone layout moved last, for the direction the panes slide in (#368). After an
  // edge swipe the parent is on screen already. Through memos, so a navigation that sets the view
  // and then the panel counts once; a rerun without a move keeps the step.
  let depth = Memo::new(move |_| state.compact_depth());
  let pane = Memo::new(move |_| state.compact_pane());
  let pane_step = Memo::new(move |previous: Option<&(CompactDepth, CompactPane, PaneStep)>| {
    let (depth, pane) = (depth.get(), pane.get());
    let step = match previous {
      None => PaneStep::Lateral,
      Some(_) if edge_swipe.is_committed() => PaneStep::Lateral,
      Some(&(before, before_pane, step)) if before == depth && before_pane == pane => step,
      Some(&(before, _, _)) => PaneStep::between(before, depth),
    };
    (depth, pane, step)
  });

  // The main column and the side panel mount their view again only when it changes: a navigation
  // that sets the same view again (the router after a click, a notification of the open
  // conversation) would otherwise mount it anew and play its entrance from the start.
  let main_view = Memo::new(move |_| state.view.get());
  // The sidebar mounts again only when the place changes, not on every conversation opened.
  let rail = Memo::new(move |_| state.rail.get());
  // Opening a channel moves the rail to its space. In the list layout that is no other list: the
  // sidebar stays, with its scroll position and filter (#1151).
  let sidebar_place = Memo::new(move |_| match (rail.get(), state.is_list_layout()) {
    (RailEntry::Activity, _) => SidebarPlace::Activity,
    (RailEntry::Files, _) => SidebarPlace::Files,
    (RailEntry::Calendar, _) => SidebarPlace::Calendar,
    (_, true) => SidebarPlace::List,
    (RailEntry::Chats, false) => SidebarPlace::Chats,
    (RailEntry::Space, false) => SidebarPlace::Space,
  });
  let side_panel = Memo::new(move |_| state.panel.get());
  let open_conversation = Memo::new(move |_| match main_view.get() {
    MainView::Conversation(id) => Some(id),
    _ => None,
  });

  view! {
    <a class="skip-link" href="#main-content">
      {move || i18n.t("skip-to-content")}
    </a>
    <div
      class="app"
      data-pane=move || state.compact_pane().slug()
      data-nav=move || pane_step.get().2.slug()
      data-rail=move || match state.rail.get() {
        RailEntry::Chats => "home",
        RailEntry::Space => "space",
        RailEntry::Activity => "activity",
        RailEntry::Files => "files",
        RailEntry::Calendar => "calendar",
      }
      class:has-bottom-nav=move || has_bottom_nav(state)
    >
      // One grid row for all banners, so the top bar and the body keep their own rows.
      // #217: the full call screen covers the app; what is under it takes no focus and isn't read.
      <div class="app-banners" node_ref=banners inert=is_call_screen_up>
        // A minimized call stays in reach in every view (#1141).
        <crate::components::huddle_bar::MinimizedCallBar />
        <OpenInAppButton />
        <BundleBanner />
        <ReleaseBanner />
        <OfflineBanner />
        <StorageBanner />
        <BrowserSupportBanner />
        <RosterBanner />
        <NotificationPrompt />
        <PersistencePrompt />
        <DesktopNotificationPrompt />
        <AnnouncementBanner />
        // In a module of its own: few people ever have a guest whose access runs out or changed hands (#1699).
        {move || has_guest_notice.get().then(|| lazy_area(Place::Inline, || areas::guest_notice(())))}
        <UpdateNotice />
      </div>
      <TopBar />
      <FirstSyncBar />
      <div
        class="app-body"
        node_ref=app_body
        inert=is_call_screen_up
        on:pointerdown=move |ev| edge_swipe.pointer_down(&ev)
        on:pointermove=move |ev| edge_swipe.pointer_move(&ev)
        on:pointerup=move |ev| edge_swipe.pointer_up(&ev)
        on:pointercancel=move |_| edge_swipe.pointer_cancel()
      >
        // The administration console takes the whole window, like a system console.
        <Show when=move || !matches!(state.view.get(), MainView::Admin(_)) fallback=|| ()>
          <SpaceRail />
          // The sidebar is the selected place's list: Chats, a space or Activity (#752).
          {move || match sidebar_place.get() {
            SidebarPlace::Chats => view! { <HomeSidebar /> }.into_any(),
            SidebarPlace::List => view! { <HomeSidebar is_list=true /> }.into_any(),
            SidebarPlace::Space => view! { <Sidebar /> }.into_any(),
            SidebarPlace::Activity => lazy_area(Place::Sidebar, || areas::activity_list(())),
            SidebarPlace::Files => lazy_area(Place::Sidebar, || areas::files_sidebar(())),
            SidebarPlace::Calendar => areas::calendar_area(Place::Sidebar, || areas::calendar_sidebar(())),
          }}
          // Drag the sidebar's edge to resize it (#842); the phone layout has its own panes.
          <Show when=move || !state.is_compact() fallback=|| ()>
            <SidebarResizer />
          </Show>
        </Show>
        <main id="main-content" class="main" tabindex="-1">
          {move || match main_view.get() {
            MainView::Conversation(id) => view! { <ChannelView conversation=id /> }.into_any(),
            MainView::Admin(section) => areas::admin_console_area(section),
            MainView::Search => lazy_area(Place::Pane, || areas::search(())),
            MainView::Meetings => lazy_area(Place::Pane, || areas::meetings(())),
            MainView::Calendar => areas::calendar_area(Place::Pane, || areas::calendar(())),
            MainView::Saved => lazy_area(Place::Pane, || areas::saved(())),
            MainView::Scheduled => lazy_area(Place::Pane, || areas::scheduled(())),
            MainView::Drafts => lazy_area(Place::Pane, || areas::drafts(())),
            MainView::Files => lazy_area(Place::Pane, || areas::files(())),
            MainView::Activity => lazy_area(Place::Pane, || areas::activity_home(())),
            MainView::Calls => lazy_area(Place::Pane, || areas::call_history(())),
            MainView::Directory => lazy_area(Place::Pane, || areas::directory(())),
            MainView::GettingStarted => view! { <GettingStarted /> }.into_any(),
            MainView::Home => view! { <HomeStart /> }.into_any(),
            // Only the compact layout shows a space without a channel; its list is the sidebar.
            MainView::Space => ().into_any(),
          }}
        </main>
        <Show when=move || matches!(state.view.get(), MainView::Conversation(_)) fallback=|| ()>
          {move || match side_panel.get() {
            SidePanel::Closed => ().into_any(),
            SidePanel::Thread { conversation, thread } => {
              view! { <ThreadPanel conversation=conversation thread=thread /> }.into_any()
            },
            SidePanel::Pins => match open_conversation.get() {
              Some(id) => lazy_area(Place::Panel, move || areas::pins(id)),
              None => ().into_any(),
            },
            SidePanel::Members => match open_conversation.get() {
              Some(id) => lazy_area(Place::Panel, move || areas::members(id)),
              None => ().into_any(),
            },
          }}
        </Show>
      </div>
      <Show when=move || has_bottom_nav(state) fallback=|| ()>
        <BottomNav />
      </Show>
      // On phones the account menu is a sheet over the bottom navigation's "You".
      <Show when=move || state.is_compact() && state.overlay.get() == Overlay::StatusMenu fallback=|| ()>
        {lazy_area(Place::Overlay, || areas::status_menu(()))}
      </Show>
      <crate::components::link_menu::LinkMenu />
      <crate::components::attachment_menu::AttachmentMenu />
      <crate::components::entry_menu::EntryMenu />
      {move || match state.call.phase.get() {
        CallPhase::PreJoin => {
          state.call.maybe_request.get().map(|request| lazy_area(Place::Screen, move || areas::call_prejoin(request)))
        },
        CallPhase::Active if !state.call.is_minimized.get() => {
          state.call.maybe_request.get().map(|request| lazy_area(Place::Screen, move || areas::call_screen(request)))
        },
        _ => None,
      }}
      <IncomingCallDialog />
      // A call recording this device made, until it is posted or deleted (desktop, #216).
      {move || {
        state
          .read(|backend| backend.call_recording_take().is_some())
          .then(|| lazy_area(Place::Inline, || areas::call_recording_take(())))
      }}
      <LinkRequestPrompt />
      <crate::components::connection_note::WindowConnectionNote />
      // Always in the page: screen readers only announce changes in a live region that already
      // existed when the toast arrived.
      <div
        class="toasts"
        role="status"
        node_ref=toast_stack
        on:pointerenter=move |_| state.hold_toasts(Hold::Pointer, true)
        on:pointerleave=move |_| state.hold_toasts(Hold::Pointer, false)
        on:focusin=move |_| state.hold_toasts(Hold::Focus, true)
        on:focusout=move |ev: ev::FocusEvent| {
          if !focus_stays_inside(&ev) {
            state.hold_toasts(Hold::Focus, false);
          }
        }
      >
        <For each=move || state.toasts.get() key=|toast| toast.id let:toast>
          {
            let id = toast.id;
            let node = NodeRef::<leptos::html::Div>::new();
            use_leave_ghost(node);
            let swipe = Swipe::new();
            let is_error = matches!(toast.tone, ToastTone::Error { .. });
            view! {
              // One look for every toast; `toast-error` only names it (tests).
              <div
                class=if is_error { "toast toast-error" } else { "toast" }
                role=is_error.then_some("alert")
                node_ref=node
                on:pointerdown=move |ev| swipe.start(&ev)
                on:pointermove=move |ev| swipe.track(&ev)
                on:pointerup=move |ev| swipe.end(&ev, move || state.dismiss_toast(id))
                on:pointercancel=move |ev| swipe.cancel(&ev)
              >
                <div class="toast-body">
                  <span>{toast.text}</span>
                  {toast.maybe_undo.is_some().then(|| view! {
                    <span class="toast-hint">
                      {move || i18n.t_with("undo-shortcut-hint", &[("shortcut", &crate::keys::shortcut_text(&crate::keys::UNDO, i18n.locale()))])}
                    </span>
                  })}
                </div>
                {toast.maybe_undo.map(|undo| view! {
                  <button class="btn btn-small" on:click=move |_| state.undo(id, undo)>
                    {move || i18n.t("undo")}
                  </button>
                })}
                {toast.maybe_action.map(|action| view! {
                  <button class="btn btn-small" on:click=move |_| state.run_toast_action(id, action)>
                    {move || i18n.t(action.label_key())}
                  </button>
                })}
                <button class="icon-btn icon-btn-small" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.dismiss_toast(id)>
                  <Icon name=IconName::Close />
                </button>
              </div>
            }
          }
        </For>
      </div>
      {move || match state.overlay.get() {
        Overlay::QuickSwitcher => lazy_area(Place::Overlay, || areas::quick_switcher(())),
        Overlay::CustomStatus => lazy_area(Place::Overlay, || areas::custom_status(())),
        Overlay::StatusDuration => lazy_area(Place::Overlay, || areas::status_duration(())),
        Overlay::Settings => lazy_area(Place::Overlay, || areas::settings(())),
        Overlay::Shortcuts => lazy_area(Place::Overlay, || areas::shortcuts(())),
        Overlay::DeviceApproval => lazy_area(Place::Overlay, || areas::device_approval(())),
        Overlay::LinkDevice => lazy_area(Place::Overlay, || areas::link_device(())),
        Overlay::VerifyContact(user) => lazy_area(Place::Overlay, move || areas::verify_contact(user)),
        Overlay::VerifyKey(conversation) => lazy_area(Place::Overlay, move || areas::verify_key(conversation)),
        Overlay::ScheduleMeeting => lazy_area(Place::Overlay, || areas::schedule_meeting(())),
        Overlay::EditMeeting(meeting) => lazy_area(Place::Overlay, move || areas::edit_meeting(meeting)),
        Overlay::MeetingCreated => lazy_area(Place::Overlay, || areas::meeting_created(())),
        Overlay::CancelMeeting(meeting, occurrence) => {
          lazy_area(Place::Overlay, move || areas::cancel_meeting(meeting, occurrence))
        },
        Overlay::ShareFile(conversation, message, file) => {
          lazy_area(Place::Overlay, move || areas::share_file(conversation, message, file))
        },
        Overlay::Share => lazy_area(Place::Overlay, || areas::share_into(())),
        Overlay::Forward(from, message, maybe_attachment) => {
          lazy_area(Place::Overlay, move || areas::forward(from, message, maybe_attachment))
        },
        Overlay::ForwardSelection(from) => lazy_area(Place::Overlay, move || areas::forward_selection(from)),
        Overlay::Lightbox(conversation, start) => lazy_area(Place::Overlay, move || areas::lightbox(conversation, start)),
        Overlay::FilePreview(conversation, key) => lazy_area(Place::Overlay, move || areas::file_preview(conversation, key)),
        Overlay::NewSpace => lazy_area(Place::Overlay, || areas::new_space(())),
        Overlay::NewMessage => lazy_area(Place::Overlay, || areas::new_message(())),
        Overlay::BrowseSpaces(maybe_highlight) => lazy_area(Place::Overlay, move || areas::browse_spaces(maybe_highlight)),
        Overlay::InvitePeople(space) => lazy_area(Place::Overlay, move || areas::invite_people(space)),
        Overlay::AddToChannel(conversation) => lazy_area(Place::Overlay, move || areas::add_to_channel(conversation)),
        Overlay::AddToCall(conversation) => lazy_area(Place::Overlay, move || areas::add_to_call(conversation)),
        Overlay::NewChannel(space) => lazy_area(Place::Overlay, move || areas::new_channel(space)),
        Overlay::BrowseChannels(space) => lazy_area(Place::Overlay, move || areas::browse_channels(space)),
        Overlay::ChannelSettings(id) => lazy_area(Place::Overlay, move || areas::channel_settings(id)),
        Overlay::SpaceSettings(space) => lazy_area(Place::Overlay, move || areas::space_settings(space)),
        Overlay::EditHistory(conversation, message) => {
          lazy_area(Place::Overlay, move || areas::edit_history(conversation, message))
        },
        Overlay::Bookmarks(conversation) => lazy_area(Place::Overlay, move || areas::bookmarks(conversation)),
        Overlay::NewPoll(conversation) => lazy_area(Place::Overlay, move || areas::new_poll(conversation)),
        Overlay::QuietHours(conversation) => lazy_area(Place::Overlay, move || areas::quiet_hours(conversation)),
        Overlay::UserProfile(user) => lazy_area(Place::Overlay, move || areas::user_profile(user)),
        Overlay::CallsUnavailable => lazy_area(Place::Overlay, || areas::calls_unavailable(())),
        Overlay::ReportProblem => lazy_area(Place::Overlay, || areas::report_problem(())),
        Overlay::Accounts => lazy_area(Place::Overlay, || areas::accounts(())),
        // The calendar area draws its editor itself: what it edits is the area's.
        Overlay::CalendarEditor => ().into_any(),
        Overlay::CalendarConnect(maybe_calendar) => {
          areas::calendar_area(Place::Overlay, move || areas::calendar_connect(maybe_calendar))
        },
        Overlay::CalendarColleagues => lazy_area(Place::Overlay, || areas::calendar_colleagues(())),
        // The admin console renders its own dialog, in its part of the app.
        // The downloads list hangs under its button in the top bar.
        Overlay::None | Overlay::StatusMenu | Overlay::Downloads | Overlay::DeleteUser(_) | Overlay::DeactivateUser(_) | Overlay::ResetEncryption(_) => ().into_any(),
      }}
    </div>
  }
}

/// A hidden tab or minimized window doesn't eat the countdown of a toast (#367).
fn hold_toasts_while_hidden(state: AppState) {
  let is_visible = crate::reactive::use_page_visible();
  Effect::new(move |_| state.hold_toasts(Hold::Hidden, !is_visible.get()));
  end_timed_toasts_when_the_page_goes(state);
}

/// Text typed during the composers' typing pause is stored when the page is hidden, closed, frozen
/// or discarded, and when the desktop window goes to the background or closes (#1220). Capturing on
/// the window runs this before the browser core writes its store on the same events
/// (`web_core.rs`), so the draft is in it. The page listens once; every shell follows the desktop.
fn persist_drafts_when_leaving() {
  thread_local! {
    static IS_LISTENING: Cell<bool> = const { Cell::new(false) };
  }
  if tauri::is_available() {
    tauri::listen(
      teamcraft_client_api::remote::PERSIST_DRAFTS_SHELL_EVENT,
      ask_composers_for_drafts,
    );
  }
  if IS_LISTENING.with(|is_listening| is_listening.replace(true)) {
    return;
  }
  let Some(window) = web_sys::window() else {
    return;
  };
  let listener = Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
    let is_shown = event.type_() == "visibilitychange"
      && web_sys::window()
        .and_then(|window| window.document())
        .is_some_and(|document| document.visibility_state() == web_sys::VisibilityState::Visible);
    if !is_shown {
      ask_composers_for_drafts();
    }
  });
  for kind in ["visibilitychange", "pagehide", "freeze"] {
    if window
      .add_event_listener_with_callback_and_bool(kind, listener.as_ref().unchecked_ref(), true)
      .is_err()
    {
      tracing::debug!(kind, "could not watch the page lifecycle");
    }
  }
  // Lives as long as the page.
  listener.forget();
}

/// The composers store their pending drafts while this runs (the event is dispatched synchronously).
fn ask_composers_for_drafts() {
  if let Some(window) = web_sys::window()
    && let Ok(event) = web_sys::Event::new(PERSIST_DRAFTS_EVENT)
    && window.dispatch_event(&event).is_err()
  {
    tracing::debug!("could not ask the composers for their drafts");
  }
}

/// A page that is closed, navigated away, frozen or about to be discarded does what its Undo toasts
/// hold back now, or a deletion would never be sent. Capturing on the window runs this before the
/// browser core writes its store on the same events (`web_core.rs`), so the action is in it. The
/// page listens once; a new shell (after signing in again) takes it over.
fn end_timed_toasts_when_the_page_goes(state: AppState) {
  thread_local! {
    static SHELL: Cell<Option<AppState>> = const { Cell::new(None) };
    static IS_LISTENING: Cell<bool> = const { Cell::new(false) };
  }
  SHELL.with(|shell| shell.set(Some(state)));
  if IS_LISTENING.with(|is_listening| is_listening.replace(true)) {
    return;
  }
  let Some(window) = web_sys::window() else {
    return;
  };
  let listener = Closure::<dyn FnMut(web_sys::Event)>::new(|_: web_sys::Event| {
    // async-ok: a thread-local, not a signal; a gone shell's state does nothing (`try_*`).
    if let Some(state) = SHELL.with(Cell::get) {
      state.end_timed_toasts();
    }
  });
  for kind in ["pagehide", "freeze"] {
    if window
      .add_event_listener_with_callback_and_bool(kind, listener.as_ref().unchecked_ref(), true)
      .is_err()
    {
      tracing::debug!(kind, "could not watch the page lifecycle");
    }
  }
  // Lives as long as the page.
  listener.forget();
}

/// Whether focus moves to another element of the same container (from Undo to the close button).
fn focus_stays_inside(ev: &ev::FocusEvent) -> bool {
  let maybe_container = ev
    .current_target()
    .and_then(|target| target.dyn_into::<web_sys::Node>().ok());
  let maybe_next = ev
    .related_target()
    .and_then(|target| target.dyn_into::<web_sys::Node>().ok());
  match (maybe_container, maybe_next) {
    (Some(container), Some(next)) => container.contains(Some(&next)),
    _ => false,
  }
}

/// Phones show one pane at a time: when another one comes up, focus moves to its heading, so
/// screen readers announce it and the keyboard starts there (the old pane's focus is gone).
fn focus_new_compact_pane(state: AppState) {
  Effect::new(move |previous: Option<Option<CompactPane>>| {
    let maybe_pane = state.is_compact().then(|| state.compact_pane());
    let has_changed = previous.is_some_and(|before| before.is_some() && before != maybe_pane);
    if let Some(pane) = maybe_pane
      && has_changed
      && untrack(|| state.overlay.get()) == Overlay::None
    {
      request_animation_frame(move || focus_pane_heading(pane));
    }
    maybe_pane
  });
}

fn focus_pane_heading(pane: CompactPane) {
  let selectors = match pane {
    CompactPane::List => ".app-body > .sidebar .space-name",
    CompactPane::Main => "#main-content h1, #main-content .header-title, #main-content",
    CompactPane::Panel => ".app-body > .side-panel h2, .app-body > .side-panel h1, .app-body > .side-panel",
  };
  let Some(document) = web_sys::window().and_then(|window| window.document()) else {
    return;
  };
  let Some(target) = document
    .query_selector(selectors)
    .ok()
    .flatten()
    .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
  else {
    return;
  };
  // Headings aren't focusable by themselves; -1 keeps them out of the Tab order.
  if !target.has_attribute("tabindex") && target.set_attribute("tabindex", "-1").is_err() {
    return;
  }
  if target.focus().is_err() {
    tracing::debug!("could not focus the new pane");
  }
}

/// The compact layout's bottom navigation shows on the top-level pages: the lists, Activity and
/// the welcome page. Deeper pages have a back button instead.
fn has_bottom_nav(state: AppState) -> bool {
  state.is_compact() && state.compact_depth() == CompactDepth::TopLevel
}

fn handle_global_shortcut(ev: &web_sys::KeyboardEvent, state: AppState) {
  let modifier = ev.ctrl_key() || ev.meta_key();
  let key = ev.key().to_lowercase();

  if modifier && !ev.alt_key() && !ev.shift_key() {
    if key == "k" {
      ev.prevent_default();
      if state.overlay.get_untracked() == Overlay::QuickSwitcher {
        state.overlay.set(Overlay::None);
      } else {
        state.open_scoped_switcher();
      }
      return;
    }
    let overlay = match key.as_str() {
      "," => Some(Overlay::Settings),
      "/" => Some(Overlay::Shortcuts),
      _ => None,
    };
    if let Some(overlay) = overlay {
      ev.prevent_default();
      if overlay == Overlay::Settings && state.overlay.get_untracked() != Overlay::Settings {
        state.open_settings();
        return;
      }
      state.overlay.update(|current| {
        *current = if *current == overlay {
          Overlay::None
        } else {
          overlay
        }
      });
      return;
    }
  }
  // Ctrl/Cmd+Z takes back the newest delete or leave while its Undo toast shows. In a text field it
  // stays the editor's own undo.
  if crate::keys::UNDO.matches(ev, crate::keys::Platform::current())
    && !is_text_input_focused()
    && state.undo_newest()
  {
    ev.prevent_default();
    return;
  }
  // Cmd+[ and Cmd+] go back and forward on the Mac, as in Safari and Finder; the desktop webview
  // does not map them itself. In a text field they stay the editor's.
  if ev.meta_key()
    && !ev.ctrl_key()
    && !ev.alt_key()
    && !ev.shift_key()
    && tauri::is_available()
    && !is_text_input_focused()
    && matches!(key.as_str(), "[" | "]")
  {
    ev.prevent_default();
    travel(if key == "[" { Travel::Back } else { Travel::Forward });
    return;
  }
  // In a browser, Ctrl/Cmd + +/-/0 stays the browser's own zoom (it reflows the layout properly).
  if modifier
    && !ev.alt_key()
    && tauri::is_available()
    && let Some(change) = zoom_change(&key)
  {
    ev.prevent_default();
    state
      .settings
      .prefs
      .update(|prefs| prefs.display.zoom = change(prefs.display.zoom));
    return;
  }
  // Everything opens the one search of the top bar: Ctrl/Cmd+F scoped to the open conversation
  // (as in Slack and Teams), Ctrl/Cmd+Shift+F unscoped.
  if modifier && !ev.shift_key() && !ev.alt_key() && key == "f" {
    ev.prevent_default();
    state.open_scoped_switcher();
    return;
  }
  if modifier && ev.shift_key() && !ev.alt_key() && key == "f" {
    ev.prevent_default();
    state.open_switcher("");
    return;
  }
  if ev.alt_key() && ev.shift_key() && !modifier {
    let maybe_step = match ev.code().as_str() {
      "ArrowUp" => Some(Step::Previous),
      "ArrowDown" => Some(Step::Next),
      _ => None,
    };
    if let Some(step) = maybe_step {
      ev.prevent_default();
      state.step_unread(step);
    }
    return;
  }
  if ev.alt_key() && !modifier {
    match ev.code().as_str() {
      "ArrowUp" => {
        ev.prevent_default();
        state.step_conversation(-1);
      },
      "ArrowDown" => {
        ev.prevent_default();
        state.step_conversation(1);
      },
      "KeyT" => {
        ev.prevent_default();
        state.open_threads();
      },
      // Browsers do this themselves; the desktop webviews don't. In a text field Alt+←/→ moves
      // the cursor (by word on macOS).
      "ArrowLeft" | "ArrowRight" if tauri::is_available() && !is_text_input_focused() => {
        ev.prevent_default();
        travel(if ev.code() == "ArrowLeft" {
          Travel::Back
        } else {
          Travel::Forward
        });
      },
      _ => {},
    }
    return;
  }
  if key == "escape"
    && state.overlay.get_untracked() == Overlay::None
    && !is_text_input_focused()
    && state.panel.get_untracked() != SidePanel::Closed
  {
    state.panel.set(SidePanel::Closed);
  }
}

/// Ctrl/Cmd with `+` / `=` zooms in, `-` zooms out, `0` resets (as in browsers).
fn zoom_change(key: &str) -> Option<fn(Zoom) -> Zoom> {
  match key {
    "+" | "=" => Some(Zoom::larger),
    "-" | "_" => Some(Zoom::smaller),
    "0" => Some(|_| Zoom::DEFAULT),
    _ => None,
  }
}

fn is_text_input_focused() -> bool {
  web_sys::window()
    .and_then(|window| window.document())
    .and_then(|document| document.active_element())
    .is_some_and(|element| {
      matches!(element.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT")
        || element
          .dyn_ref::<web_sys::HtmlElement>()
          .is_some_and(web_sys::HtmlElement::is_content_editable)
    })
}

/// Mirrors the theme setting into `data-theme` on `<html>`; "system" removes it so CSS media queries apply.
fn apply_theme(theme: RwSignal<Theme>) {
  Effect::new(move |_| {
    let Some(root) = web_sys::window()
      .and_then(|window| window.document())
      .and_then(|doc| doc.document_element())
    else {
      return;
    };
    let theme = theme.get();
    let result = match theme {
      Theme::System => root.remove_attribute("data-theme"),
      Theme::Light | Theme::Dark => root.set_attribute("data-theme", theme.slug()),
    };
    if result.is_err() {
      tracing::debug!("could not apply theme attribute");
    }
  });
}

/// Mirrors the message density and the image size into `data-density` and `data-image-size` on
/// `<html>` for the CSS.
fn apply_density(settings: Settings) {
  Effect::new(move |_| {
    let display = settings.prefs.get().display;
    let Some(root) = web_sys::window()
      .and_then(|window| window.document())
      .and_then(|doc| doc.document_element())
    else {
      return;
    };
    if root
      .set_attribute("data-density", display.density.slug())
      .is_err()
      || root
        .set_attribute("data-image-size", display.image_size.slug())
        .is_err()
    {
      tracing::debug!("could not apply density attributes");
    }
  });
}

/// Desktop app: scales the webview natively, like browser zoom, so the layout reflows (narrow
/// layouts apply at large sizes). Browsers have their own zoom, which the app leaves alone.
fn apply_zoom(settings: Settings) {
  if !tauri::is_available() {
    return;
  }
  Effect::new(move |_| {
    let percent = settings.prefs.get().display.zoom.percent();
    leptos::task::spawn_local(async move { tauri::set_zoom(percent).await });
  });
}

/// Every platform: the text size setting sets `--text-scale` on the root (CSSOM, the CSP blocks
/// style attributes); the stylesheet's rem type scale follows it.
fn apply_text_size(settings: Settings) {
  // Only a change of the text size touches the root, not every other preference change.
  let text_size = Memo::new(move |_| settings.prefs.with(|prefs| prefs.display.text_size));
  Effect::new(move |_| {
    let scale = text_size.get().css_scale();
    let Some(root) = web_sys::window()
      .and_then(|window| window.document())
      .and_then(|doc| doc.document_element())
      .and_then(|root| root.dyn_into::<web_sys::HtmlElement>().ok())
    else {
      return;
    };
    if root.style().set_property("--text-scale", &scale).is_err() {
      tracing::debug!("could not apply the text size");
    }
  });
}

fn apply_language_attribute() {
  let i18n = use_i18n();
  Effect::new(move |_| {
    let tag = i18n.locale().tag();
    if let Some(root) = web_sys::window()
      .and_then(|window| window.document())
      .and_then(|doc| doc.document_element())
    {
      drop(root.set_attribute("lang", tag));
      let _ = root.dyn_ref::<web_sys::HtmlElement>();
    }
  });
}

/// The core in the page (web) names deleted accounts in the UI's language: DM titles, members,
/// notifications (issue #1066). The desktop shell's core gets it with the tray texts.
fn apply_deleted_user_name(i18n: crate::i18n::I18n) {
  #[cfg(target_arch = "wasm32")]
  Effect::new(move |_| teamcraft_core::people_names::set_deleted_user_name(i18n.t("user-deleted-name")));
  #[cfg(not(target_arch = "wasm32"))]
  let _ = i18n;
}

/// First space and conversation to show, if the backend has any.
fn initial_location(backend: &dyn Backend) -> Option<(SpaceId, ConversationId)> {
  let space = backend.spaces().into_iter().next()?;
  let conversation = backend.space_conversations(space.id).into_iter().next()?;
  Some((space.id, conversation.id))
}

/// Keeps the tray icon's badge, tooltip and menu texts in step with the unread messages and the
/// language (desktop app).
/// The tray texts in the UI language from the start, also on the sign-in screen where `sync_tray`
/// is not running yet. The badge is left alone.
fn sync_tray_labels(i18n: crate::i18n::I18n) {
  let brand = crate::brand::Brand::use_current();
  Effect::new(move |_| {
    let name = brand.0.with(|brand| brand.display_name.clone());
    let (show, quit) = (i18n.t("tray-show"), i18n.t("tray-quit"));
    let menu = menu_bar_labels(i18n, &name);
    let deleted = i18n.t("user-deleted-name");
    leptos::task::spawn_local(async move {
      tauri::tray_update(None, &name, &show, &quit, Some(menu), Some(&deleted)).await
    });
  });
}

/// The macOS menu bar's texts in the UI language (#712), as the desktop shell's `AppMenuLabels`.
fn menu_bar_labels(i18n: crate::i18n::I18n, name: &str) -> serde_json::Value {
  let plain = |key: &str| i18n.t(key);
  let named = |key: &str| i18n.t_with(key, &[("name", name)]);
  serde_json::json!({
    "about": named("menubar-about"),
    "services": plain("menubar-services"),
    "hide": named("menubar-hide"),
    "hide_others": plain("menubar-hide-others"),
    "show_all": plain("menubar-show-all"),
    "quit": named("menubar-quit"),
    "file": plain("menubar-file"),
    "close_window": plain("menubar-close-window"),
    "edit": plain("menubar-edit"),
    "undo": plain("menubar-undo"),
    "redo": plain("menubar-redo"),
    "cut": plain("menubar-cut"),
    "copy": plain("menubar-copy"),
    "paste": plain("menubar-paste"),
    "select_all": plain("menubar-select-all"),
    "view": plain("menubar-view"),
    "fullscreen": plain("menubar-fullscreen"),
    "window": plain("menubar-window"),
    "minimize": plain("menubar-minimize"),
    "zoom": plain("menubar-zoom"),
    "help": plain("menubar-help"),
  })
}

/// The tab's title carries the unread count (the app badge's) and the open conversation.
fn sync_title(state: AppState) {
  Effect::new(move |_| {
    let unread = state.attention_totals().tab_title;
    let maybe_name = state.current_conversation_id().and_then(|id| {
      state
        .read(|backend| backend.conversation(id))
        .map(|conversation| match conversation.kind {
          ConversationKind::Public | ConversationKind::Private => format!("#{}", conversation.name),
          _ => conversation.name,
        })
    });
    crate::brand::show_state_in_title(unread, maybe_name);
  });
}

/// The browser tab's icon gets a red dot while the tray would show a count.
fn sync_favicon(state: AppState) {
  Effect::new(move |previous: Option<bool>| {
    let has_unread = state.attention_totals().tab_title > 0;
    if previous != Some(has_unread) {
      crate::brand::show_unread_in_favicon(has_unread);
    }
    has_unread
  });
}

/// The app's badge (tray, dock, taskbar): the core's one rule, in messages (docs/unread-model.md
/// §4.5). Tracked, so new messages, reads and a changed setting update it.
fn app_badge(state: AppState) -> u32 {
  state.attention_totals().app_badge
}

/// A download the webview started by itself (the shell saves it in the downloads folder, #719)
/// says where it went, or that it failed, instead of vanishing.
fn report_webview_downloads(state: AppState, i18n: crate::i18n::I18n) {
  #[derive(serde::Deserialize)]
  struct Outcome {
    is_saved: bool,
    maybe_name: Option<String>,
  }
  tauri::listen_text("webview-download-finished", move |text| {
    let Ok(outcome) = serde_json::from_str::<Outcome>(&text) else {
      return;
    };
    match (outcome.is_saved, outcome.maybe_name) {
      (true, Some(name)) => state.show_brief_toast(i18n.t_with("webview-download-saved", &[("name", &name)])),
      (true, None) => state.show_brief_toast(i18n.t("webview-download-saved-unnamed")),
      (false, _) => state.show_error(
        i18n.t("webview-download-failed"),
        "the webview's download did not finish".to_owned(),
      ),
    }
  });
}

fn sync_tray(state: AppState, i18n: crate::i18n::I18n) {
  let brand = crate::brand::Brand::use_current();
  Effect::new(move |previous: Option<(u32, String, String)>| {
    let unread = app_badge(state);
    let current = (
      unread,
      i18n.locale().tag().to_owned(),
      brand.0.with(|brand| brand.display_name.clone()),
    );
    if previous.as_ref() != Some(&current) {
      let name = current.2.clone();
      let tooltip = match unread {
        0 => name,
        count => i18n.t_with(
          "tray-tooltip-unread",
          &[("name", &name), ("count", &count.to_string())],
        ),
      };
      let (show, quit) = (i18n.t("tray-show"), i18n.t("tray-quit"));
      leptos::task::spawn_local(async move {
        tauri::tray_update(Some(unread), &tooltip, &show, &quit, None, None).await
      });
    }
    current
  });
}

/// Browser: a click on a push notification names a conversation, either as a message from the service
/// worker (a page is open) or as `?conversation_id=` of the page it opened. A mention in the notes
/// names the page too (`notes_page`, empty for the first page): the notes open there (issue #2361).
fn open_conversations_from_notifications(state: AppState) {
  const FIELD: &str = "conversation_id";
  const NOTES_FIELD: &str = "notes_page";
  let Some(window) = web_sys::window() else { return };
  let open = move |text: &str, maybe_notes_page: Option<String>| {
    let Ok(conversation) = text.parse::<ConversationId>() else {
      return;
    };
    match maybe_notes_page {
      Some(page) => state.open_notes(conversation, teamcraft_proto::CanvasPageId::parse(&page)),
      None => state.open_conversation(conversation),
    }
  };
  if let Ok(search) = window.location().search()
    && let Ok(params) = web_sys::UrlSearchParams::new_with_str(&search)
    && let Some(value) = params.get(FIELD)
  {
    open(&value, params.get(NOTES_FIELD));
  }
  let liveness = OwnerLiveness::of_current_owner();
  let listener = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
    if !liveness.is_alive() {
      return;
    }
    let data = event.data();
    let text = |key: &str| {
      js_sys::Reflect::get(&data, &key.into())
        .ok()
        .and_then(|value| value.as_string())
    };
    let maybe_notes_page = match text("type").as_deref() {
      Some("open_conversation") => None,
      Some("open_notes") => Some(text(NOTES_FIELD).unwrap_or_default()),
      _ => return,
    };
    if let Some(value) = text(FIELD) {
      open(&value, maybe_notes_page);
    }
  });
  if crate::service_worker::container().is_some_and(|container| {
    container
      .add_event_listener_with_callback("message", listener.as_ref().unchecked_ref())
      .is_ok()
  }) {
    // Lives as long as the page.
    listener.forget();
  }
}

fn window_has_focus() -> bool {
  web_sys::window()
    .and_then(|window| window.document())
    .is_some_and(|document| document.has_focus().unwrap_or(false))
}

/// Whether the page belongs to a member: the desktop app, a browser with a member signed in, or a
/// member who chose "sign in" on the guest page.
fn is_member_here() -> bool {
  let asks_sign_in = web_sys::window()
    .and_then(|window| window.location().search().ok())
    .is_some_and(|search| search.contains(crate::components::guest_join::SIGN_IN_QUERY));
  tauri::is_available() || asks_sign_in || crate::auth::browser::is_signed_in_here()
}

/// The guest link of this page when it is a guest's: a meeting link needs no sign-in, unless a
/// member is signed in here or asked to sign in (`?sign-in`). A personal one-time link is always a
/// guest's. `init.js` starts the guest build for the same pages (#2571).
pub fn guest_link_here() -> Option<crate::meetings::GuestLink> {
  guest_link_from_location().filter(|link| link.maybe_invite_token.is_some() || !is_member_here())
}

/// The guest link when the page was opened from a meeting link.
fn guest_link_from_location() -> Option<crate::meetings::GuestLink> {
  let location = web_sys::window()?.location();
  parse_guest_link(&location.pathname().ok()?, &location.hash().ok()?)
}

#[cfg(target_arch = "wasm32")]
/// The share ID and fragment when the page was opened from a share link (`/f/<id>#<fragment>`).
fn share_link_from_location() -> Option<(String, String)> {
  let location = web_sys::window()?.location();
  crate::share_link::parse_share_link(&location.pathname().ok()?, &location.hash().ok()?)
}

/// Keeps `--banners-h` on the root element at the height of the banner row: overlays that are fixed
/// below the top bar (call screens, side panels on narrow windows) start below the banners too.
fn track_banner_height(banners: NodeRef<leptos::html::Div>) {
  let update = move || {
    let Some(element) = banners.get_untracked() else {
      return;
    };
    let height = element.get_bounding_client_rect().height();
    let root = web_sys::window()
      .and_then(|window| window.document())
      .and_then(|document| document.document_element())
      .and_then(|root| root.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(root) = root
      && root
        .style()
        .set_property("--banners-h", &format!("{height}px"))
        .is_err()
    {
      tracing::debug!("could not set the banner height");
    }
  };
  let callback = Closure::<dyn FnMut()>::new(update);
  let Ok(observer) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) else {
    tracing::debug!("ResizeObserver unavailable");
    return;
  };
  let handle = StoredValue::new_local((observer, callback));
  Effect::new(move |_| {
    if let Some(element) = banners.get() {
      handle.with_value(|(observer, _)| observer.observe(&element));
    }
  });
  on_cleanup(move || {
    handle.try_with_value(|(observer, _)| observer.disconnect());
  });
}

/// What microphones or speakers plugged in or out mean for the running call (#986), and what the
/// user hears about it.
fn react_to_audio_devices(
  state: AppState,
  previous: &MediaDevices,
  current: &MediaDevices,
  prefs: &CallPrefs,
) {
  let i18n = use_i18n();
  let call = state.call;
  let mut appeared = Vec::new();
  let mut moved = Vec::new();
  let mut returned: Vec<(AudioKind, MediaDevice)> = Vec::new();
  for kind in AudioKind::ALL {
    // A browser that can't route sound plays on the system's output whatever is listed.
    if kind == AudioKind::Speakers && !crate::components::call_video::can_choose_speakers() {
      continue;
    }
    let chosen = call.audio_id(kind).get_untracked();
    match audio_device_change(
      kind.of(previous),
      kind.of(current),
      &chosen,
      kind.remembered(prefs),
    ) {
      Some(AudioDeviceChange::DefaultMoved(device)) => moved.push((kind, device.label, &DEFAULT_MOVED)),
      Some(AudioDeviceChange::CommunicationsMoved(device)) => {
        moved.push((kind, device.label, &COMMUNICATIONS_MOVED))
      },
      // The caller switches back to it; a headset is one note for both, which can be undone.
      Some(AudioDeviceChange::Returned(device)) => returned.push((kind, device)),
      Some(AudioDeviceChange::Gone { gone, maybe_default }) => {
        // The caller puts the call on the default; the remembered choice stays for when the
        // device is back.
        let text = match maybe_default {
          Some(default) => i18n.t_with(
            "call-audio-gone",
            &[("gone", gone.label.as_str()), ("used", default.label.as_str())],
          ),
          None => i18n.t_with("call-audio-gone-none", &[("gone", gone.label.as_str())]),
        };
        state.show_toast(text);
      },
      Some(AudioDeviceChange::Appeared(device)) => appeared.push((kind, device)),
      None => {},
    }
  }
  if let Some((_, first)) = returned.first() {
    let undo_of = |wanted: AudioKind| {
      returned
        .iter()
        .any(|(kind, _)| *kind == wanted)
        .then(|| call.audio_id(wanted).get_untracked())
    };
    call.maybe_audio_undo.set(Some(AudioOffer {
      maybe_microphone: undo_of(AudioKind::Microphone),
      maybe_speakers: undo_of(AudioKind::Speakers),
      label: first.label.clone(),
    }));
    state.show_toast_with_action(
      i18n.t_with("call-audio-returned", &[("device", first.label.as_str())]),
      ToastAction::UndoAudioReturn,
    );
  }
  // Either choice opens the microphone and the speakers again (both backends switch them
  // together), so a headset that became the default for both is one switch and one note.
  if let Some((kind, _, _)) = moved.first() {
    call.reopen_audio(*kind);
  }
  match moved.as_slice() {
    [(_, microphone, keys), (_, speakers, other_keys)] if microphone == speakers && keys == other_keys => {
      state.show_brief_toast(i18n.t_with(keys.both, &[("device", microphone.as_str())]))
    },
    _ => {
      for (kind, label, keys) in &moved {
        let key = audio_key(*kind, keys.microphone, keys.speakers);
        state.show_brief_toast(i18n.t_with(key, &[("device", label.as_str())]));
      }
    },
  }
  // A headset comes as a microphone and speakers of one name: one offer for both. Two devices of
  // different names at once are rare; the microphone is offered then.
  let Some((_, first)) = appeared.first() else {
    return;
  };
  let label = first.label.clone();
  let id_of = |wanted: AudioKind| {
    appeared
      .iter()
      .find(|(kind, device)| *kind == wanted && device.label == label)
      .map(|(_, device)| device.id.clone())
  };
  call.maybe_audio_offer.set(Some(AudioOffer {
    maybe_microphone: id_of(AudioKind::Microphone),
    maybe_speakers: id_of(AudioKind::Speakers),
    label: label.clone(),
  }));
  state.show_toast_with_action(
    i18n.t_with("call-audio-offer", &[("device", label.as_str())]),
    ToastAction::UseAudioDevice,
  );
}

/// The notes that a role the call follows moved to another device: for the microphone and
/// speakers together (a headset), and for each alone.
#[derive(Debug, PartialEq, Eq)]
struct MovedNotes {
  both: &'static str,
  microphone: &'static str,
  speakers: &'static str,
}

/// The system made another device its default (#986).
const DEFAULT_MOVED: MovedNotes = MovedNotes {
  both: "call-audio-default-moved",
  microphone: "call-microphone-default-moved",
  speakers: "call-speakers-default-moved",
};
/// Windows made another device its communications device (#2708).
const COMMUNICATIONS_MOVED: MovedNotes = MovedNotes {
  both: "call-audio-communications-moved",
  microphone: "call-microphone-communications-moved",
  speakers: "call-speakers-communications-moved",
};

fn audio_key(kind: AudioKind, microphone: &'static str, speakers: &'static str) -> &'static str {
  match kind {
    AudioKind::Microphone => microphone,
    AudioKind::Speakers => speakers,
  }
}

/// The user's call actions go to the call backend (the desktop shell or the page's call module), and
/// calls that ring there show the dialog.
pub(crate) fn connect_calls(state: AppState) {
  let call = state.call;
  let maybe_alerts = use_context::<crate::os_alerts::CallAlertsCell>();
  call.set_handler(move |event| {
    // Answered or declined here: the ring that ends now was not missed.
    if let (
      Some(alerts),
      CallEvent::Join {
        request: CallRequest { conversation, .. },
        ..
      }
      | CallEvent::Decline { conversation, .. },
    ) = (maybe_alerts, &event)
    {
      alerts.handled_here(*conversation);
    }
    state.read(|backend| match event {
      CallEvent::Join { request, media } => backend.join_call(request, media),
      CallEvent::Leave => backend.leave_call(),
      CallEvent::Decline { conversation, call } => backend.decline_call(conversation, call),
      CallEvent::Muted(is_muted) => backend.set_call_muted(is_muted),
      CallEvent::Deafened(is_deafened) => backend.set_call_deafened(is_deafened),
      CallEvent::MoveHere => backend.move_call_here(),
      CallEvent::Reaction(reaction) => backend.send_call_reaction(reaction),
      CallEvent::Hand(is_raised) => backend.set_call_hand_raised(is_raised),
      // An empty id is the system default.
      CallEvent::Microphone(device) => backend.select_microphone(Some(device).filter(|id| !id.is_empty())),
      CallEvent::Speakers(device) => backend.select_speakers(Some(device).filter(|id| !id.is_empty())),
      CallEvent::TestSpeakers(device) => backend.test_speakers(Some(device)),
      CallEvent::RefreshDevices => backend.refresh_media_devices(),
      CallEvent::MeasureLink(maybe_meeting) => backend.measure_link(maybe_meeting),
      CallEvent::Preview(preview) => backend.set_call_preview(preview),
      CallEvent::Camera(is_on) => backend.set_call_camera(is_on),
      CallEvent::CameraDevice(device) => backend.select_camera(Some(device)),
      CallEvent::Effect(effect) => backend.set_background_effect(effect),
      CallEvent::StartScreenShare {
        has_sound,
        mode,
        resolution,
      } => {
        // 4K only where the workspace allows it (#565); the UI offers it only then, but the
        // policy may have changed since the choice was made.
        let allowed = resolution.within(&backend.screen_share_policy().max_resolution);
        backend.start_screen_share(has_sound, mode, allowed);
      },
      CallEvent::StopScreenShare => backend.stop_screen_share(),
      CallEvent::StatusSounds(sounds) => backend.set_call_status_sounds(sounds),
      CallEvent::PresenceSounds(sounds) => backend.set_call_presence_sounds(sounds),
      CallEvent::LobbyWaiting => backend.call_lobby_waiting(),
      CallEvent::Ringback(tone) => backend.set_call_ringback(tone),
      CallEvent::DirectConnections(is_allowed) => backend.set_call_direct_connections(is_allowed),
      CallEvent::CameraQuality(quality) => backend.set_camera_quality(quality),
      CallEvent::VideoQuality { stream_id, quality } => backend.set_video_quality(stream_id, quality),
    });
  });
  // The status sounds setting reaches the call backend at start and on every change (not on
  // every settings write: the same value again is no change).
  Effect::new(move |previous: Option<CallStatusSounds>| {
    let sounds = state.settings.prefs.with(|prefs| prefs.calls.status_sounds);
    if previous != Some(sounds) {
      call.emit(CallEvent::StatusSounds(sounds));
    }
    sounds
  });
  // The presence sounds likewise (#2493).
  Effect::new(
    move |previous: Option<teamcraft_client_api::calls::CallPresenceSounds>| {
      let sounds = state.settings.prefs.with(|prefs| prefs.calls.presence_sounds);
      if previous != Some(sounds) {
        call.emit(CallEvent::PresenceSounds(sounds));
      }
      sounds
    },
  );
  // The ringback tone likewise (#2492): at start and on every change.
  Effect::new(move |previous: Option<RingbackTone>| {
    let tone = state.settings.prefs.with(|prefs| prefs.calls.ringback_tone());
    if previous != Some(tone) {
      call.emit(CallEvent::Ringback(tone));
    }
    tone
  });
  // "Connect directly in calls" likewise (#127): at start and on every change.
  Effect::new(move |previous: Option<bool>| {
    let is_allowed = state.settings.prefs.with(|prefs| prefs.calls.direct_connections);
    if previous != Some(is_allowed) {
      call.emit(CallEvent::DirectConnections(is_allowed));
    }
    is_allowed
  });
  // The camera's quality setting likewise (#967): at start and on every change.
  Effect::new(move |previous: Option<VideoQuality>| {
    let quality = state.settings.prefs.with(|prefs| prefs.calls.camera_quality);
    if previous != Some(quality) {
      call.emit(CallEvent::CameraQuality(quality));
    }
    quality
  });
  // The effect picker writes the signal; the media layer applies it to the camera image.
  Effect::new(move |previous: Option<BackgroundEffect>| {
    let effect = call.effect.get();
    if previous.is_some_and(|previous| previous != effect) {
      call.emit(CallEvent::Effect(effect));
    }
    effect
  });
  // The camera choice reaches the call backend: the remembered one at start, then every change
  // (a pick, the settings), once each (#819).
  Effect::new(move |_| {
    call.camera_id.track();
    call.send_camera_choice();
  });
  // The microphone and speakers likewise (#986): the remembered ones at start, then every change
  // (a pick in the call or before it, the settings), once each; a running call switches at once.
  Effect::new(move |_| {
    call.microphone_id.track();
    call.speaker_id.track();
    call.send_audio_choices();
  });
  // Microphones and speakers plugged in or out during a call (#986): a call on the system
  // default follows it, the device in use unplugged gives way to the default, the remembered one
  // back is used again (#2706), and a new one is offered. The desktop lists them every few
  // seconds during a call, browsers on `devicechange`. In and out of a call, the call uses the
  // remembered device only while it is connected (ARCHITECTURE.md §6.8).
  Effect::new(move |previous: Option<MediaDevices>| {
    let devices = state.read(|backend| backend.media_devices());
    let prefs = state.settings.prefs.with(|prefs| prefs.calls.clone());
    let is_in_call = call.phase.get() == CallPhase::Active;
    untrack(|| {
      if is_in_call && let Some(previous) = &previous {
        react_to_audio_devices(state, previous, &devices, &prefs);
      }
      call.follow_audio_devices(state.settings.prefs, &devices);
    });
    devices
  });
  let audio_i18n = use_i18n();
  // The chosen microphone or speakers kept failing although listed (off, or with another
  // computer), so the call runs on the system default (#2706): the user learns which, and the
  // device isn't used again until it comes back or is picked again.
  Effect::new(move |previous: Option<Vec<CallAudioDevice>>| {
    let stand_ins = state.read(|backend| {
      backend
        .active_call()
        .map(|active| active.audio_stand_ins)
        .unwrap_or_default()
    });
    let is_new = |device: &CallAudioDevice| {
      previous
        .as_ref()
        .is_none_or(|previous| !previous.contains(device))
    };
    untrack(|| {
      let devices = state.read(|backend| backend.media_devices());
      let mut told: Vec<String> = Vec::new();
      for device in stand_ins.iter().filter(|device| is_new(device)) {
        let kind = match device {
          CallAudioDevice::Microphone => AudioKind::Microphone,
          CallAudioDevice::Speakers => AudioKind::Speakers,
          CallAudioDevice::Unknown => continue,
        };
        let id = call.audio_id(kind).get_untracked();
        call.mark_audio_not_responding(&id, &devices);
        let label = kind
          .of(&devices)
          .iter()
          .find(|listed| listed.id == id)
          .map(|listed| listed.label.clone())
          .filter(|label| !label.is_empty())
          .unwrap_or_else(|| {
            audio_i18n.t(match kind {
              AudioKind::Microphone => "call-audio-chosen-microphone",
              AudioKind::Speakers => "call-audio-chosen-speaker",
            })
          });
        if told.contains(&label) {
          continue;
        }
        let used = system_default_device(kind.of(&devices))
          .map(|default| default.label.clone())
          .unwrap_or_else(|| audio_i18n.t("calls-system-default"));
        state.show_toast(audio_i18n.t_with(
          "call-audio-not-responding",
          &[("device", label.as_str()), ("used", used.as_str())],
        ));
        told.push(label);
      }
      call.follow_audio_devices(state.settings.prefs, &devices);
    });
    stand_ins
  });
  // Another camera stood in for the chosen one (declined on the iPhone, in use): the user learns
  // which one is used, and the pickers show it.
  let i18n = use_i18n();
  Effect::new(move |previous: Option<Option<CameraFallback>>| {
    let maybe_fallback = state.read(|backend| backend.camera_fallback());
    if let Some(fallback) = &maybe_fallback
      && previous.as_ref() != Some(&maybe_fallback)
    {
      state.show_toast(i18n.t_with(
        "call-camera-fallback",
        &[
          ("failed", fallback.failed.label.as_str()),
          ("used", fallback.used.label.as_str()),
        ],
      ));
      call.show_camera_in_use(fallback.used.id.clone());
    }
    maybe_fallback
  });
  // Somebody else started sharing their screen, which ended ours (a call has one share at a
  // time): the user learns who took over. The share button already shows it off.
  Effect::new(move |previous: Option<Option<UserId>>| {
    let maybe_by = state.read(|backend| {
      backend
        .active_call()
        .and_then(|active| active.maybe_screen_share_taken_over_by)
    });
    if let Some(by) = maybe_by
      && previous.is_some_and(|previous| previous != maybe_by)
    {
      let maybe_name = untrack(|| state.read(|backend| backend.user(by)))
        .map(|user| user.display_name)
        .filter(|name| !name.is_empty());
      state.show_toast(match maybe_name {
        Some(name) => i18n.t_with("share-taken-over", &[("name", &name)]),
        None => i18n.t("share-taken-over-unnamed"),
      });
    }
    maybe_by
  });
  // The shell ended the call (the other side hung up, the connection dropped): leave the screen.
  // A call that broke off for good says why (issue #427).
  // Only the end of the call the screen is for: switching to another one (a call that moved into a
  // meeting) ends the previous call first. A 1:1 call that ended for both says so for a moment
  // first (#997).
  let was_connected_to = Cell::new(None);
  Effect::new(move |_| {
    let maybe_connected_to = state.read(|backend| backend.active_call().map(|active| active.conversation));
    let maybe_was_connected_to = was_connected_to.replace(maybe_connected_to);
    let is_requested = |conversation| {
      call
        .maybe_request
        .get_untracked()
        .is_some_and(|request| request.conversation == conversation)
    };
    if maybe_connected_to.is_none()
      && maybe_was_connected_to.is_some_and(is_requested)
      && call.phase.get_untracked() == CallPhase::Active
    {
      let maybe_reason = untrack(|| state.read(|backend| backend.call_end_reason()));
      match maybe_reason {
        Some(
          CallEndReason::OtherSideLeft
          | CallEndReason::NoAnswer
          | CallEndReason::Declined
          | CallEndReason::Busy,
        ) => call.show_ended(),
        Some(CallEndReason::ConnectionLost) => {
          call.leave();
          report_lost_call();
        },
        _ => call.leave(),
      }
    }
  });
  // A join that failed (a refused microphone, an unreachable call server) already told the user
  // why: the call screen it opened closes. Once the user's actions are carried out, the camera and
  // screen share buttons show what the media layer did (a camera the browser refused, a share
  // ended from the system's indicator).
  let seen_join_failures = Cell::new(untrack(|| state.read(|backend| backend.call_join_failures())));
  Effect::new(move |_| {
    let (failures, maybe_media) = state.read(|backend| {
      let maybe_media = (!backend.has_pending_call_actions())
        .then(|| backend.active_call())
        .flatten()
        .map(|active| (active.is_camera_on, active.is_sharing_screen));
      (backend.call_join_failures(), maybe_media)
    });
    if call.phase.get_untracked() != CallPhase::Active {
      seen_join_failures.set(failures);
      return;
    }
    if seen_join_failures.replace(failures) < failures {
      call.leave();
    } else if let Some((is_camera_on, is_sharing_screen)) = maybe_media {
      if call.is_camera_on.get_untracked() != is_camera_on {
        call.is_camera_on.set(is_camera_on);
      }
      if call.is_sharing_screen.get_untracked() != is_sharing_screen {
        call.is_sharing_screen.set(is_sharing_screen);
      }
    }
  });
  follow_moved_calls(state);
  resume_running_call(state);
  Effect::new(move |_| {
    let ringing = state.read(|backend| backend.incoming_calls().first().copied());
    if call.phase.get_untracked() == CallPhase::Idle && call.incoming.get_untracked() != ringing {
      call.incoming.set(ringing);
    }
  });
}

/// A new page finds the call the shell kept running (#824) and shows it again. Only a new page: once
/// this page has had a call screen, an active call without one is a call being left, which its
/// next snapshot ends.
fn resume_running_call(state: AppState) {
  let call = state.call;
  let is_new_page = Cell::new(true);
  Effect::new(move |_| {
    if !is_new_page.get() {
      return;
    }
    if call.phase.get() != CallPhase::Idle {
      is_new_page.set(false);
      return;
    }
    if let Some(active) = state.read(|backend| backend.active_call()) {
      is_new_page.set(false);
      call.resume(&active);
    }
  });
}

/// Tells the user why the call broke off for good (issue #427): the call server went away while
/// the chat server stayed connected, or this device's own connection broke.
fn report_lost_call() {
  leptos::task::spawn_local(async {
    let maybe_connection = crate::remote_backend::connection_state().await.ok();
    let failure = crate::calls::lost_call_failure(maybe_connection);
    crate::feedback::report_failure(ActionFailure::new(
      FailureKind::Call(failure),
      "the call broke off and couldn't be resumed",
    ));
  });
}

/// Somebody added people to the DM call this device is in, and the server says the call moved into
/// a meeting room (docs/meetings.md, "A call becomes a meeting"). The server's word alone moves
/// nothing: the move shows only once a member of the DM's encryption group announced it, with who
/// moved it and whom they added. Every device in the call follows at once, after the core's check,
/// so the whole call moves together (nobody has to tap); a follow that fails stays in this call and
/// leaves the banner with its button for another try.
fn follow_moved_calls(state: AppState) {
  let call = state.call;
  let pending = crate::feedback::PendingAction::new();
  Effect::new(move |_| {
    let maybe_offer = state.read(|backend| {
      let active = backend.active_call()?;
      let to = active.maybe_moved_to?;
      let offer = backend.call_move_offer(active.conversation, to)?;
      Some(crate::calls::MoveOffer {
        from: active.conversation,
        to,
        by: offer.by,
        added: offer.added,
        is_requested_here: offer.is_requested_here,
      })
    });
    let is_in_that_call = maybe_offer.as_ref().is_some_and(|offer| {
      call.phase.get_untracked() == CallPhase::Active
        && call
          .maybe_request
          .get_untracked()
          .is_some_and(|request| request.conversation == offer.from)
    });
    let maybe_offer = maybe_offer.filter(|_| is_in_that_call);
    if call.move_offer.get_untracked() == maybe_offer {
      return;
    }
    call.move_offer.set(maybe_offer.clone());
    if let Some(offer) = maybe_offer {
      // "Add notetaker" moved the call from here: the core asked the notetaker into the room.
      let maybe_bot = state.read(|backend| backend.notetaker_policy().and_then(|policy| policy.maybe_bot));
      if offer.is_requested_here && maybe_bot.is_some_and(|bot| offer.added.contains(&bot)) {
        call.notetaker_asked_in.set(Some(offer.to));
      }
      state.follow_call_move(offer.from, offer.to, pending);
    }
  });
}

/// How often idle time, OS state and attention are checked (events re-check at once).
const ACTIVITY_CHECK_MS: u64 = 5_000;
/// How often `/remind` reminders are checked.
const REMINDER_CHECK_MS: u64 = 15_000;
/// Rounding noise in the OS idle time that is not new input.
const OS_ACTIVITY_TOLERANCE_MS: TimestampMs = 1_000;
/// Input repeats "active" at most this often: half the shortest away timeout the workspace policy
/// allows (a minute), so a user who only scrolls or reads with the mouse never times out, and the
/// next input after an automatic away ends it at once.
const ACTIVE_REPEAT_MS: TimestampMs = 30_000;

/// What the activity watcher keeps between events.
struct ActivityWatch {
  state: AppState,
  last_input_at: Cell<TimestampMs>,
  /// The newest input anywhere on the computer the OS reported.
  last_os_activity_at: Cell<TimestampMs>,
  /// When this device last told the server it is active.
  last_active_report_at: Cell<TimestampMs>,
  is_idle: Cell<bool>,
  maybe_os: Cell<Option<tauri::OsAttention>>,
  /// The fallback without OS idle time was logged once (#2796).
  has_logged_missing_os_idle: Cell<bool>,
  lock: Cell<LockReading>,
  reporter: RefCell<AttentionReporter>,
}

/// Which list the sidebar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarPlace {
  Chats,
  /// The list layout's one list, whatever the rail stands on but Activity (#1151).
  List,
  Space,
  Activity,
  /// The Files view's filters and scopes (#1510).
  Files,
  /// The calendar list (docs/calendar.md §10.1).
  Calendar,
}

/// Two reports from the same input: no input for "Away after" marks this device idle (the server
/// shows the user as away), and attention (focused, visible, recent input, OS not idle, screen not
/// locked) tells the server to hold phone pushes back (notifications.md, "Attention").
fn watch_activity(state: AppState) {
  let watch = Rc::new(ActivityWatch {
    state,
    last_input_at: Cell::new(now_ms()),
    last_os_activity_at: Cell::new(0),
    // The gateway's identify says active.
    last_active_report_at: Cell::new(now_ms()),
    is_idle: Cell::new(false),
    maybe_os: Cell::new(None),
    has_logged_missing_os_idle: Cell::new(false),
    lock: Cell::new(LockReading::default()),
    reporter: RefCell::new(AttentionReporter::default()),
  });
  for event in ["pointermove", "pointerdown", "keydown", "touchstart", "wheel"] {
    let watch = watch.clone();
    on_window(event, move || watch.on_input());
  }
  for event in ["focus", "pageshow"] {
    let watch = watch.clone();
    on_window(event, move || watch.on_shown());
  }
  {
    let watch = watch.clone();
    on_window("blur", move || watch.check());
  }
  {
    let watch = watch.clone();
    on_document("visibilitychange", move || watch.on_shown());
  }
  // The window goes away: the server should not wait for the lease to run out.
  {
    let watch = watch.clone();
    on_window("pagehide", move || watch.leave());
  }
  watch.check();
  use_interval(ACTIVITY_CHECK_MS, move || {
    watch.check_idle();
    watch.check();
    let watch = watch.clone();
    leptos::task::spawn_local(async move {
      if let Some(os) = tauri::os_attention().await {
        // async-ok: a Cell the task shares, not a signal.
        watch.maybe_os.set(Some(os));
        watch.update_lock(|lock| lock.observe(os.is_locked));
        watch.on_os_state();
        watch.check();
      }
    });
  });
}

impl ActivityWatch {
  /// Pointer, key, wheel or touch input. Ends this device's idle at once and repeats "active" now
  /// and then, which keeps the server's away timeout from striking. The repeat doesn't wait for
  /// the window to count as in front: input that reaches it means the user is there, and a focus
  /// state the webview reports wrongly made users away while they chatted (issue #720).
  fn on_input(&self) {
    let now = now_ms();
    self.last_input_at.set(now);
    self.update_lock(LockReading::on_app_input);
    let is_repeat_due = now.saturating_sub(self.last_active_report_at.get()) >= ACTIVE_REPEAT_MS;
    if self.is_idle.replace(false) || is_repeat_due {
      self.report_active(now);
    }
    self.check();
  }

  fn update_lock(&self, change: impl FnOnce(&mut LockReading)) {
    let mut lock = self.lock.get();
    change(&mut lock);
    self.lock.set(lock);
  }

  /// The window was focused or became visible: the user turned to the app, which counts as input.
  fn on_shown(&self) {
    if is_in_front() {
      self.on_input();
    } else {
      self.check();
    }
  }

  fn report_active(&self, now: TimestampMs) {
    self.last_active_report_at.set(now);
    self.state.read(|backend| backend.set_activity(false));
  }

  /// System-wide activity (input anywhere on the computer, screen lock) feeds presence like input
  /// in the window does, so a user working elsewhere stays online and a locked screen is away.
  fn on_os_state(&self) {
    let now = now_ms();
    let maybe_os = self.maybe_os.get();
    let idle = maybe_os
      .and_then(|os| os.maybe_idle_ms)
      .map(Duration::from_millis);
    let is_locked = self.lock.get().is_locked();
    let Some(active_at) = last_activity_at(now, self.last_input_at.get(), idle, is_locked) else {
      // Away at once, unless the user turned automatic away off.
      if self
        .state
        .settings
        .prefs
        .get_untracked()
        .privacy
        .away_after_minutes
        .is_some()
        && !self.is_idle.replace(true)
      {
        self.state.read(|backend| backend.set_activity(true));
      }
      return;
    };
    // The reported idle time wobbles by a few milliseconds; only a clear step forward is input.
    let previous_at = self.last_os_activity_at.get();
    if active_at <= previous_at + OS_ACTIVITY_TOLERANCE_MS {
      return;
    }
    self.last_os_activity_at.set(active_at);
    let is_repeat_due = now.saturating_sub(self.last_active_report_at.get()) >= ACTIVE_REPEAT_MS;
    if self.is_idle.replace(false) || is_repeat_due {
      self.report_active(now);
    }
  }

  fn check_idle(&self) {
    let Some(minutes) = self
      .state
      .settings
      .prefs
      .get_untracked()
      .privacy
      .away_after_minutes
    else {
      return;
    };
    let os_idle = match self.maybe_os.get() {
      None => OsIdle::NotAsked,
      Some(os) if os.maybe_idle_ms.is_some() => OsIdle::Reported,
      Some(_) => OsIdle::Missing,
    };
    if os_idle == OsIdle::Missing && !self.has_logged_missing_os_idle.replace(true) {
      tracing::debug!("no OS idle time: away waits longer while the window is not in front");
    }
    let setting = Duration::from_secs(u64::from(minutes) * 60);
    let away_ms = away_after(setting, os_idle, is_in_front()).as_secs_f64() * 1000.0;
    let last_activity_at = self.last_input_at.get().max(self.last_os_activity_at.get());
    let idle_for = (now_ms() - last_activity_at) as f64;
    if idle_for >= away_ms && !self.is_idle.replace(true) {
      self.state.read(|backend| backend.set_activity(true));
    }
  }

  fn check(&self) {
    let notes = self.state.settings.prefs.get_untracked().notifications;
    // The user (or the instance) doesn't want attention used: tell the server once, then nothing.
    if !notes.uses_desktop_attention {
      self.leave();
      return;
    }
    let maybe_os = self.maybe_os.get();
    let signals = AttentionSignals {
      is_focused: window_has_focus(),
      is_visible: is_document_visible(),
      last_input_at: self.last_input_at.get(),
      maybe_os_idle: maybe_os
        .and_then(|os| os.maybe_idle_ms)
        .map(Duration::from_millis),
      is_screen_locked: self.lock.get().is_locked(),
    };
    let window = Duration::from_secs(u64::from(notes.attention_input_secs));
    self.report(is_attentive(&signals, now_ms(), window));
  }

  fn report(&self, is_attentive: bool) {
    let maybe_due = self.reporter.borrow_mut().next(is_attentive, now_ms());
    self.send(maybe_due);
  }

  fn leave(&self) {
    let maybe_due = self.reporter.borrow_mut().leave();
    self.send(maybe_due);
  }

  fn send(&self, maybe_due: Option<bool>) {
    if let Some(is_attentive) = maybe_due {
      self.state.read(|backend| backend.set_attention(is_attentive));
    }
  }
}

pub(crate) fn on_window(event: &str, callback: impl Fn() + 'static) {
  let Some(window) = web_sys::window() else { return };
  listen_on(&window, event, callback);
}

pub(crate) fn on_document(event: &str, callback: impl Fn() + 'static) {
  let Some(document) = web_sys::window().and_then(|window| window.document()) else {
    return;
  };
  listen_on(&document, event, callback);
}

/// Calls `callback` on `event` while the current reactive owner lives (see [`OwnerLiveness`]).
pub(crate) fn listen_on(target: &web_sys::EventTarget, event: &str, callback: impl Fn() + 'static) {
  let liveness = OwnerLiveness::of_current_owner();
  let listener = Closure::<dyn Fn()>::new(move || {
    if liveness.is_alive() {
      callback();
    }
  });
  if target
    .add_event_listener_with_callback(event, listener.as_ref().unchecked_ref())
    .is_ok()
  {
    // Lives as long as the page; it does nothing once its owner is gone.
    listener.forget();
  }
}

/// The window is visible and has the focus: input there is the user working in the app.
fn is_in_front() -> bool {
  is_document_visible() && window_has_focus()
}

fn is_document_visible() -> bool {
  web_sys::window()
    .and_then(|window| window.document())
    .is_some_and(|document| !document.hidden())
}
/// Crash reports (docs/crash-reports.md): the user's switch reaches the reporter, and the first
/// start with reports on says so once, unless the instance turned the notice off.
fn follow_crash_reports(state: AppState, settings: Settings, i18n: I18n) {
  #[cfg(target_arch = "wasm32")]
  {
    Effect::new(move |_| {
      let is_allowed = settings.prefs.with(|prefs| prefs.privacy.send_crash_reports);
      crate::crash_reports::set_consent(is_allowed);
    });
    Effect::new(move |_| {
      if crate::crash_reports::is_notice_due() {
        crate::crash_reports::mark_notice_seen();
        // Only an instance that lets people opt out has a switch to point to. The notice goes away
        // by itself and counts as seen (#367 pauses it while held).
        let maybe_notice = crate::crash_reports::status().map(|status| status.notice);
        untrack(|| {
          if let Some(notice) = maybe_notice {
            let maybe_action = notice
              .offers_settings()
              .then_some(ToastAction::OpenCrashReportSettings);
            state.show_toast_for(
              i18n.t(crate::crash_reports::notice_key(notice)),
              maybe_action,
              teamcraft_client_api::crash_reporting::NOTICE_TIMEOUT,
            );
          }
        });
      }
    });
  }
  #[cfg(not(target_arch = "wasm32"))]
  let _ = (state, settings, i18n);
}
