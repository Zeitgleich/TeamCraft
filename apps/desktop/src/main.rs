//! Desktop shell. It hosts the webview and owns sign-in: the OIDC flow, the keyring and the
//! authenticated API calls live here, so the UI never holds a token. The UI itself is
//! `teamcraft-ui`; client logic will move into `teamcraft-core`.

// Hides the console window on Windows release builds; harmless on macOS and Linux.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod allocator_trim;
#[cfg(target_os = "macos")]
mod app_menu;
mod attention;
mod auth;
mod autostart;
mod call_mini;
mod call_window;
mod calls;
mod clipboard;
mod clipboard_paste;
mod core;
mod crash_reports;
mod deep_links;
#[cfg(target_os = "linux")]
mod desktop_entry;
mod draft_flush;
mod drag_out;
mod dropped_files;
mod external_links;
mod file_manager_entries;
#[cfg(target_os = "linux")]
mod freedesktop;
mod global_keys;
mod message_sound;
mod mute_shortcut;
mod notifications;
mod private_files;
mod reconnect;
mod ringtone;
mod shared_files;
mod shell_prefs;
mod shortcut_portal;
mod single_instance;
#[cfg(target_os = "linux")]
mod startup_env;
mod title_bar_action;
mod tray;
mod updates;
mod video_playback;
mod voice;
#[cfg(target_os = "linux")]
mod wayland_idle;
mod webview_downloads;
#[cfg(target_os = "linux")]
mod webview_materials;
#[cfg(target_os = "linux")]
mod webview_memory;
mod webview_menu;
#[cfg(target_os = "linux")]
mod webview_motion;
mod webview_recovery;
#[cfg(target_os = "linux")]
mod webview_renderer;
#[cfg(target_os = "linux")]
mod webview_scrolling;
mod webview_spellcheck;
#[cfg(target_os = "linux")]
mod webview_watchdog;
mod window_chrome;
#[cfg(target_os = "linux")]
mod window_menu;
#[cfg(windows)]
mod windows_shell;

use std::sync::Arc;

use anyhow::Context;
use tauri::path::BaseDirectory;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};
use teamcraft_client_api::remote::CORE_FAILED_EVENT;
use teamcraft_core::store::{OsKeystore, SecretVault};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::Directive;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::auth::background::BackgroundAccounts;
use crate::auth::servers::{ManagedServer, ServerDirectory, ServerState};
use crate::auth::{AuthService, DesktopConfig, VaultStore};
use crate::calls::{BUNDLED_MODEL, CALL_CHANGED_EVENT, CallHost, FailureReporter, MediaFiles};
use crate::core::TokenCache;
use crate::core::commands::CoreHost;
use crate::dropped_files::DroppedFilesState;
use crate::shell_prefs::ShellPrefsState;
use crate::updates::UpdateHost;
use crate::webview_recovery::WebviewRecovery;
use crate::window_chrome::WindowChromeState;

fn main() -> anyhow::Result<()> {
  // Before GTK starts: file pickers through xdg-desktop-portal, WebKitGTK's renderer for this
  // GPU and desktop (startup_env.rs, webview_renderer.rs).
  #[cfg(target_os = "linux")]
  startup_env::ensure_startup_environment();
  let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
  // The `drag` crate logs the dragged file's address, and with it its name, at debug.
  let env_filter = env_filter.add_directive(quiet_drag_logs()?);
  tracing_subscriber::registry()
    .with(tracing_subscriber::fmt::layer().with_filter(env_filter))
    // The recent log for "Report a problem" (docs/bug-reports.md), redacted, in memory only.
    .with(teamcraft_client_api::debug_log::layer())
    // The shell's spans for the page's performance data and crash breadcrumbs (docs/tracing.md);
    // off until the page passes the crash report settings on (`perf_configure`).
    .with(teamcraft_client_api::crash_reporting::trace::layer())
    .init();
  // Panics of the shell are kept for the page to report (docs/crash-reports.md).
  crash_reports::install_hook();
  // Which path the painted page takes to the compositor: the first question about flicker (#2416).
  #[cfg(target_os = "linux")]
  webview_renderer::log_renderer();

  // No server yet: the account's server is set in `setup`, once the data directory is known.
  // The one read of the OS keychain per start happens when something first asks it for a secret
  // (e2ee.md §9); the file's folder is set in `setup`.
  let vault = Arc::new(SecretVault::new(Arc::new(OsKeystore)));
  let service =
    Arc::new(AuthService::new(None, VaultStore::new(vault.clone())).context("could not set up sign-in")?);
  // The core reads the session's current token on every request; the loop below refreshes it.
  let tokens = TokenCache::live(service.clone());
  let refresh_now = reconnect::RefreshNow::default();
  reconnect::keep_tokens_fresh(service.clone(), refresh_now.clone());

  // Registered first: the single-instance plugin must see a second launch before anything else.
  let builder = tauri::Builder::default()
    .plugin(single_instance::plugin())
    .plugin(tauri_plugin_deep_link::init());
  #[cfg(windows)]
  let builder = windows_shell::plugins(builder);
  #[cfg(target_os = "macos")]
  let builder = builder.on_web_content_process_terminate(webview_recovery::on_process_terminated);
  // "Start at login" as a LaunchAgent that starts the app in the tray (autostart.rs).
  #[cfg(target_os = "macos")]
  let builder = builder.plugin(tauri_plugin_autostart::init(
    tauri_plugin_autostart::MacosLauncher::LaunchAgent,
    Some(vec![autostart::AUTOSTART_ARG]),
  ));
  // The menu bar, in the UI's language once it sends its texts (app_menu.rs, #712).
  #[cfg(target_os = "macos")]
  let builder = builder.menu(app_menu::initial);
  // Pictures pasted from the clipboard when the webview's paste event carries none (#761).
  #[cfg(any(target_os = "macos", windows))]
  let builder = builder.plugin(tauri_plugin_clipboard_manager::init());
  builder
    .plugin(tauri_plugin_opener::init())
    // The save and folder dialogs of "Save…" and "Download all" (core_save_attachment[s]); the webview gets no dialog permission.
    .plugin(tauri_plugin_dialog::init())
    // The global-shortcut plugin is added when a shortcut is first set (global_keys.rs).
    .plugin(tauri_plugin_notification::init())
    // The shell drives it (updates.rs); the webview gets no updater permission.
    .plugin(tauri_plugin_updater::Builder::new().build())
    // Size, position and maximized state; visibility is ours (start minimized to the tray), and so
    // are the decorations (the title bar setting, window_chrome.rs).
    .plugin(
      tauri_plugin_window_state::Builder::default()
        .with_state_flags(window_state_flags())
        .build(),
    )
    .manage(service.clone())
    // Videos that play while they stream (#200): the loopback server starts with the first one.
    .manage(core::media_stream::MediaServer::default())
    .manage(refresh_now)
    .manage(attention::OsProbe::default())
    .manage(notifications::ShownNotifications::default())
    .manage(notifications::pictures::NotificationPictures::default())
    .manage(call_window::CallWindowState::default())
    .manage(call_mini::CallMiniState::default())
    .manage(ringtone::RingtoneState::default())
    .manage(message_sound::MessageSoundState::default())
    .manage(calls::push_to_talk::PushToTalkState::default())
    .manage(mute_shortcut::MuteShortcutState::default())
    .manage(voice::VoiceState::default())
    .manage(CoreHost::new(tokens))
    .manage(Arc::new(DroppedFilesState::default()))
    .manage(drag_out::DraggedFiles::default())
    .setup(move |app| {
      app.manage(Arc::new(WebviewRecovery::for_this_system(app.handle())));
      vault.set_directory(&core::commands::base_dir(app.handle())?);
      app.manage(Arc::clone(&vault));
      let servers = Arc::new(ServerState::new(
        ServerDirectory::load(&core::commands::base_dir(app.handle())?),
        ManagedServer::load(),
      ));
      let startup = servers.startup_accounts();
      for forbidden in &startup.forbidden {
        let config = DesktopConfig::from_profile(forbidden);
        if let Err(error) = tauri::async_runtime::block_on(service.forget_tokens(&config)) {
          tracing::warn!(%error, "could not delete the token of a forbidden server");
        }
      }
      if let Some(profile) = &startup.maybe_active {
        let config = DesktopConfig::from_profile(profile);
        if let Err(error) = tauri::async_runtime::block_on(service.forget_origin_only_token(&config)) {
          tracing::warn!(%error, "could not delete an outdated token entry");
        }
        tauri::async_runtime::block_on(service.set_server(Some(config)));
      }
      // Accounts someone removed while their data was still in use are deleted now (#214).
      auth::accounts::finish_pending_removals(&core::commands::core_dir(app.handle())?);
      let background = Arc::new(BackgroundAccounts::new(vault.clone(), app.handle().clone()));
      background.watch_all(&servers);
      app.manage(background);
      app.manage(servers);
      let emitter = app.handle().clone();
      let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Err(error) = emitter.emit(CALL_CHANGED_EVENT, ()) {
          tracing::debug!(%error, "could not notify the webview");
        }
      });
      crash_reports::set_data_dir(&app.path().app_data_dir()?);
      let files = MediaFiles {
        codec_directory: app.path().app_data_dir()?.join("codecs"),
        maybe_segmentation_model: app.path().resolve(BUNDLED_MODEL, BaseDirectory::Resource).ok(),
        recording_folder: app.path().app_cache_dir()?.join("call-recordings"),
        maybe_recording_keys: Some(Arc::clone(&vault) as Arc<dyn calls::RecordingKeys>),
        caption_model_folder: app.path().app_data_dir()?.join("speech-models"),
      };
      let emitter = app.handle().clone();
      let report_failure: FailureReporter = Arc::new(move |failure| {
        if let Err(error) = emitter.emit(CORE_FAILED_EVENT, failure) {
          tracing::debug!(%error, "could not tell the webview about a failure");
        }
      });
      let call_host = Arc::new(CallHost::new(notify, report_failure, files));
      // A call recording the last run left (a crash, a kill, a quit before posting, #2116) is
      // offered again; reading it doesn't hold up the start.
      let recovering = Arc::clone(&call_host);
      tauri::async_runtime::spawn(async move { recovering.recover_recordings().await });
      app.manage(call_host);
      app.manage(ShellPrefsState::load(app.handle()));
      app.manage(Arc::new(UpdateHost::load(app.handle())));
      UpdateHost::spawn(app.handle().clone());
      // Without a tray (some Linux desktops) the window must never be hidden.
      if let Err(error) = tray::install(app) {
        tracing::warn!(%error, "no tray icon");
      }
      create_main_window(app.handle(), None)?;
      video_playback::clear_opened_videos(app.handle());
      voice::clear_voice_folders(app.handle());
      drag_out::clear_leftovers(app.handle());
      // Logs once whether GStreamer can play phone videos (#804), off the start-up path.
      tauri::async_runtime::spawn(video_playback::video_playback());
      match app.path().app_cache_dir() {
        Ok(dir) => app
          .state::<notifications::pictures::NotificationPictures>()
          .use_dir(dir.join(notifications::pictures::PICTURES_DIR)),
        Err(error) => tracing::info!(%error, "no cache folder: notifications show no pictures on Windows and macOS"),
      }
      notifications::prepare(app.handle());
      #[cfg(target_os = "linux")]
      notifications::watch_notifications(app.handle());
      #[cfg(target_os = "linux")]
      watch_wake(app.handle());
      #[cfg(target_os = "linux")]
      watch_network(app.handle());
      #[cfg(any(target_os = "macos", windows))]
      watch_native_wake(app.handle());
      #[cfg(any(target_os = "macos", windows))]
      watch_native_network(app.handle());
      deep_links::collect(app.handle());
      shared_files::collect(app.handle());
      file_manager_entries::repair(app.handle());
      Ok(())
    })
    .on_page_load(|webview, payload| {
      if payload.event() == PageLoadEvent::Started {
        // What the old page recorded or decoded is unreachable now (#204).
        voice::page_started(webview.app_handle(), webview.label());
      }
      if webview.label() == tray::MAIN_WINDOW && payload.event() == PageLoadEvent::Started {
        webview_recovery::page_started(webview.app_handle());
        call_mini::main_page_started(webview.app_handle());
      }
    })
    .on_window_event(|window, event| {
      if let WindowEvent::Resized(_) = event
        && window.label() == tray::MAIN_WINDOW
      {
        window_chrome::on_resized(window);
      }
      // The plugin writes the window's size, place and maximized state only when the app exits;
      // a session that ends with a logout (SIGTERM) never gets there. Written also when the window
      // goes to the background or is closed, while it is still shown (#721).
      if matches!(event, WindowEvent::Focused(false) | WindowEvent::CloseRequested { .. })
        && window.label() == tray::MAIN_WINDOW
        && window.is_visible().unwrap_or(false)
        && let Err(error) = window.app_handle().save_window_state(window_state_flags())
      {
        tracing::debug!(%error, "could not save the window's size and place");
      }
      if matches!(event, WindowEvent::Focused(false)) && window.label() == tray::MAIN_WINDOW {
        draft_flush::persist(window);
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        allocator_trim::trim_in_background();
      }
      // The small call window shows while the main window is away during a call (#2077).
      if let WindowEvent::Focused(is_focused) = event
        && window.label() == tray::MAIN_WINDOW
      {
        call_mini::main_focus_changed(window.app_handle(), *is_focused);
      }
      if let WindowEvent::Moved(position) = event {
        call_mini::moved(window, *position);
      }
      // Closing keeps the app running in the tray (notifications keep coming) when the user wants it.
      // Without a tray icon it closes as usual, which quits the app, once the drafts are stored.
      if let WindowEvent::CloseRequested { api, .. } = event
        && window.label() == tray::MAIN_WINDOW
      {
        if window.state::<ShellPrefsState>().get().is_close_to_tray && tray::has_tray(window.app_handle()) {
          api.prevent_close();
          draft_flush::persist(window);
          if let Err(error) = window.hide() {
            tracing::debug!(%error, "could not hide the window");
          }
          #[cfg(all(target_os = "linux", target_env = "gnu"))]
          allocator_trim::trim_in_background();
        } else if draft_flush::hold_close(window) {
          api.prevent_close();
        }
      }
    })
    .invoke_handler(tauri::generate_handler![
      auth::commands::auth_restore,
      auth::commands::auth_cached_account,
      auth::commands::auth_remember_account,
      auth::commands::auth_forget_account,
      auth::commands::auth_login,
      auth::commands::auth_login_local,
      auth::commands::auth_cancel,
      auth::commands::auth_logout,
      auth::commands::api_get,
      auth::commands::api_request,
      auth::commands::api_request_bytes,
      auth::commands::public_get,
      auth::commands::crash_report_post,
      crash_reports::crash_reports_take_native,
      crash_reports::perf_spans,
      crash_reports::perf_traces,
      crash_reports::perf_configure,
      auth::commands::public_asset,
      auth::commands::avatar_download,
      auth::commands::server_state,
      auth::commands::server_check,
      auth::commands::server_suggest,
      auth::commands::server_confirm,
      auth::commands::server_forget,
      auth::accounts::accounts_list,
      auth::accounts::account_switch,
      auth::accounts::account_add,
      auth::accounts::account_remove,
      deep_links::deep_link_take,
      core::commands::core_start,
      core::commands::core_retry_keychain,
      core::commands::core_status,
      core::commands::core_connection,
      core::commands::core_caught_up,
      core::commands::core_recent_log,
      core::commands::core_network_changed,
      core::commands::core_focus,
      core::commands::core_enroll,
      core::commands::core_snapshot,
      core::commands::core_snapshot_changes,
      core::commands::core_link_start,
      core::commands::core_link_status,
      core::commands::core_link_cancel,
      core::commands::core_approval_start,
      core::commands::core_phone_link_start,
      core::commands::core_phone_link_status,
      core::commands::core_approval_confirm,
      core::commands::core_approval_cancel,
      core::commands::core_link_announce,
      core::commands::core_org_recovery_start,
      core::commands::core_org_recovery_status,
      core::commands::core_org_recovery_cancel,
      core::commands::core_link_requests,
      core::commands::core_link_request_review,
      core::commands::core_link_request_reject,
      core::commands::core_messages,
      core::commands::core_thread,
      core::commands::core_action,
      core::commands::core_query,
      core::commands::core_attachment,
      core::media_stream::core_open_media_stream,
      core::media_stream::core_close_media_stream,
      core::commands::core_save_attachment,
      core::commands::core_save_attachments,
      core::commands::core_data_export,
      core::commands::core_stage_file,
      core::commands::core_stage_dropped_file,
      core::commands::core_stop,
      core::media::core_media_get,
      core::media::core_media_put,
      core::media::core_media_remove,
      core::media::core_media_clear,
      core::commands::core_reset_store,
      dropped_files::dropped_files_take,
      dropped_files::dropped_file_read,
      drag_out::file_drag_prepare,
      drag_out::file_drag_start,
      shared_files::shared_files_list,
      shared_files::shared_files_finish,
      clipboard_paste::clipboard_paste_files,
      clipboard_paste::clipboard_read_image,
      clipboard_paste::clipboard_read_text,
      calls::commands::call_snapshot,
      calls::commands::call_media_devices,
      calls::commands::call_action,
      calls::commands::call_recording_stage,
      calls::commands::call_recording_save,
      calls::commands::call_watch_video,
      calls::commands::call_background_preview,
      calls::commands::call_unwatch_video,
      calls::commands::call_request_keyframe,
      calls::commands::call_video_decode_queue,
      calls::commands::call_video_stats,
      calls::commands::call_watch_camera,
      calls::commands::call_unwatch_camera,
      calls::commands::call_watch_screen,
      calls::commands::call_unwatch_screen,
      calls::commands::call_size_camera,
      calls::commands::call_size_video,
      calls::commands::call_watch_level,
      calls::commands::call_unwatch_level,
      external_links::open_external,
      external_links::open_screen_recording_settings,
      clipboard::clipboard_write_image,
      clipboard::clipboard_write_text,
      notifications::notify_user,
      notifications::withdraw_notifications,
      notifications::request_attention,
      notifications::permission::notification_state,
      notifications::permission::notification_allow,
      call_window::call_window_show,
      call_window::call_window_close,
      call_window::call_window_info,
      call_window::call_window_ready,
      call_window::call_window_action,
      call_mini::call_mini_set,
      call_mini::call_mini_info,
      call_mini::call_mini_ready,
      call_mini::call_mini_action,
      ringtone::set_ringtone,
      message_sound::message_sound_play,
      message_sound::message_sound_pick,
      message_sound::message_sound_status,
      message_sound::message_sound_remove,
      attention::os_attention,
      autostart::autostart_get,
      autostart::autostart_set,
      file_manager_entries::file_manager_entries_get,
      file_manager_entries::file_manager_entries_set,
      shell_prefs::shell_prefs_get,
      shell_prefs::shell_prefs_set,
      tray::tray_update,
      tray::tray_menu_set,
      mute_shortcut::mute_shortcut_set,
      tray::set_zoom,
      updates::update_status,
      updates::update_check,
      updates::update_set_preference,
      updates::update_set_check_interval,
      updates::update_download,
      updates::update_restart,
      updates::update_with_package_manager,
      updates::update_dismiss,
      video_playback::video_playback,
      video_playback::open_video_externally,
      voice::voice_record_start,
      voice::voice_record_status,
      voice::voice_record_finish,
      voice::voice_record_cancel,
      voice::voice_take_stage,
      voice::voice_take_discard,
      voice::voice_take_prepare,
      voice::voice_playback_prepare,
      voice::voice_playback_read,
      voice::voice_playback_release,
      webview_recovery::webview_video_mode,
      webview_recovery::webview_codec_probe_begin,
      webview_recovery::webview_codec_probe_end,
      window_chrome::window_chrome,
      window_chrome::window_action,
      window_chrome::show_window_menu,
      window_chrome::set_maximize_button,
    ])
    .build(tauri::generate_context!())
    .context("failed to build the TeamCraft desktop shell")?
    .run(|app, event| match event {
      // A downloaded update is installed when the app quits (docs/updates.md §4.3).
      tauri::RunEvent::Exit => {
        drag_out::end_session(app);
        app.state::<Arc<UpdateHost>>().install_on_exit(app);
      },
      // The last window closing is not the end while the main window is made anew (#1401).
      tauri::RunEvent::ExitRequested { api, code: None, .. } if webview_recovery::is_replacing_window(app) => {
        api.prevent_exit();
      },
      // macOS: clicking the dock icon brings back a window that was closed to the tray.
      #[cfg(target_os = "macos")]
      tauri::RunEvent::Reopen { .. } => tray::show_main_window(app),
      // macOS: "Open With" in the Finder and files dropped on the dock icon (shared_files.rs).
      #[cfg(target_os = "macos")]
      tauri::RunEvent::Opened { urls } => shared_files::receive_opened(app, &urls),
      _ => {},
    });
  Ok(())
}

/// File names are never logged (security.md), whatever `RUST_LOG` asks for.
fn quiet_drag_logs() -> anyhow::Result<Directive> {
  "drag=error".parse().context("invalid log directive")
}

/// What the window-state plugin keeps of the main window: size, position, maximized and full
/// screen. Visibility is ours (start minimized to the tray), and so are the decorations (the title
/// bar setting, window_chrome.rs).
fn window_state_flags() -> StateFlags {
  StateFlags::all() - StateFlags::VISIBLE - StateFlags::DECORATIONS
}

/// The window is created here, not in `tauri.conf.json`, so it can start hidden in the tray. Debug
/// builds take `TEAMCRAFT_BACKEND=server|mock` to pick the data source of a UI built with the `demo`
/// feature (the UI reads it from `localStorage`); release builds never offer demo data.
///
/// Also called again when the webview's browser process died and the window has to be made anew
/// (`webview_recovery`), then with `maybe_was_visible` set to whether the old one was shown.
fn create_main_window(app: &tauri::AppHandle, maybe_was_visible: Option<bool>) -> tauri::Result<()> {
  let prefs = app.state::<ShellPrefsState>().get();
  // A window made anew keeps the title bar the first one started with: the chrome state says so.
  let title_bar = app
    .try_state::<WindowChromeState>()
    .map_or(prefs.title_bar, |chrome| chrome.title_bar());
  // Without a tray icon a hidden window couldn't come back: start minimized to the taskbar instead.
  // Linux asks D-Bus for the icon's host in the background; a window hidden before the answer is
  // brought back by `tray::reveal_without_host` if there is none.
  let has_tray = tray::may_have_tray(app);
  // Started at login (autostart.rs): in the tray, like "start minimized".
  let is_start_minimized = prefs.is_start_minimized || autostart::is_login_launch();
  // A window made anew comes back as it was, not as the start-up setting says.
  let is_hidden = maybe_was_visible.map_or(is_start_minimized && has_tray, |was_visible| !was_visible);
  // The title stays set without a title bar: the taskbar, Alt+Tab and the dock show it.
  let window = WebviewWindowBuilder::new(app, tray::MAIN_WINDOW, WebviewUrl::default())
    .title("TeamCraft")
    .visible(!is_hidden)
    .inner_size(1360.0, 860.0)
    .min_inner_size(720.0, 520.0)
    // Files dragged onto the window reach the page as HTML5 drag and drop (#484), the same path as
    // in the browser: the UI gets `File` objects and attaches them like the + button. Tauri's own
    // handler would swallow the drop on every platform and only report file paths. WebKitGTK hands
    // the page no files, so on Linux the shell reads them for it (dropped_files.rs, #651).
    .disable_drag_drop_handler()
    // A download the page starts itself lands in the downloads folder and is reported (#719).
    .on_download(webview_downloads::on_download)
    .on_new_window({
      let app = app.clone();
      move |url, _features| {
        if is_allowed_new_window(&url) {
          return NewWindowResponse::Allow;
        }
        // Clicks on links reach `open_external` from the page; this is the fallback for whatever
        // still asks for a new window (`window.open`, a link the page did not route).
        if let Err(error) = external_links::open(&app, url.as_str()) {
          tracing::warn!(%error, "could not open a link in the browser");
        }
        NewWindowResponse::Deny
      }
    })
    // The app never leaves its own pages (#651): a file dropped beside the drop zones, or a link the
    // page did not route, would replace the whole app. Web links go to the browser instead.
    .on_navigation({
      let app = app.clone();
      let maybe_dev_url = cfg!(debug_assertions)
        .then(|| app.config().build.dev_url.clone())
        .flatten();
      move |url| {
        if is_app_navigation(url, maybe_dev_url.as_ref()) {
          return true;
        }
        // The scheme only: a dropped file's address names the file.
        tracing::warn!(scheme = url.scheme(), "refused to navigate away from the app");
        if matches!(url.scheme(), "http" | "https")
          && let Err(error) = external_links::open(&app, url.as_str())
        {
          tracing::warn!(%error, "could not open a link in the browser");
        }
        false
      }
    });
  let window = window_chrome::configure(window, title_bar);
  // Managed once: a second call (the window made anew) finds it there.
  if app.try_state::<WindowChromeState>().is_none() {
    app.manage(WindowChromeState::new(title_bar));
  }
  #[cfg(debug_assertions)]
  let window = match std::env::var("TEAMCRAFT_BACKEND") {
    Ok(mode) if matches!(mode.as_str(), "server" | "mock") => window.initialization_script(format!(
      "try {{ localStorage.setItem('teamcraft.backend', '{mode}'); }} catch (_) {{}}"
    )),
    _ => window,
  };
  // `TEAMCRAFT_DEVTOOLS=1`: the webview's own context menu everywhere (webview_menu.rs).
  let window = match webview_menu::is_devtools_requested() {
    true => window.initialization_script(webview_menu::NATIVE_MENU_SCRIPT),
    false => window,
  };
  // Linux: a simpler page motion where WebKitGTK shows a wrong frame at the end of an animation.
  #[cfg(target_os = "linux")]
  let window = match webview_motion::init_script() {
    Some(script) => window.initialization_script(script),
    None => window,
  };
  // Linux: opaque materials where WebKit composites on the CPU (software OpenGL).
  #[cfg(target_os = "linux")]
  let window = match webview_materials::init_script() {
    Some(script) => window.initialization_script(script),
    None => window,
  };
  // WebKit reads its memory limits only when the web context is created, with the first window.
  #[cfg(target_os = "linux")]
  webview_memory::set_memory_pressure();
  let window = window.build()?;
  #[cfg(target_os = "linux")]
  {
    let dropped = app.state::<Arc<DroppedFilesState>>().inner().clone();
    let handle = app.clone();
    let spell_check_language = app.state::<ShellPrefsState>().get().spell_check_language;
    let configured = window.with_webview(move |webview| {
      let webview = webview.inner();
      webview_memory::configure(&webview);
      webview_scrolling::configure(&webview);
      webview_spellcheck::configure(&webview, &spell_check_language);
      webview_menu::filter_menus(&webview);
      window_menu::watch(&webview);
      webview_recovery::watch(&webview, handle.clone());
      webview_watchdog::watch(&webview);
      dropped_files::watch(&webview, dropped, handle);
    });
    if let Err(error) = configured {
      tracing::warn!(%error, "could not set up the webview's memory caches, scrolling, menus and file drops");
    }
  }
  // Windows 11's snap layouts need the window procedure to answer for the maximize button (#173).
  #[cfg(windows)]
  window_chrome::install_snap_layouts(&window);
  // WebView2 reports a dead page with `ProcessFailed`, which neither wry nor Tauri hand on (#1214).
  #[cfg(windows)]
  {
    let page = window.clone();
    let configured = window.with_webview(move |webview| {
      let watched = teamcraft_desktop_native::watch_process_failed(&webview.controller(), move |failure| {
        webview_recovery::on_process_failed(&page, failure);
      });
      if let Err(error) = watched {
        tracing::warn!(%error, "a dead page will not load again by itself");
      }
    });
    if let Err(error) = configured {
      tracing::warn!(%error, "a dead page will not load again by itself");
    }
  }
  tray::reveal_without_host(app);
  if maybe_was_visible.is_none()
    && is_start_minimized
    && !has_tray
    && let Err(error) = window.minimize()
  {
    tracing::debug!(%error, "could not minimize the window");
  }
  Ok(())
}

/// `window.open` from the UI: only the blank window the image viewer fills from memory ("open in a
/// new window") may open; it never loads anything, so decrypted files stay in the app. Links go
/// through the system browser instead.
fn is_allowed_new_window(url: &tauri::Url) -> bool {
  url.as_str() == "about:blank"
}

/// Navigation the webview may do: within the app's own pages (`tauri://localhost` on Linux and macOS,
/// `http(s)://tauri.localhost` on Windows, the dev server in debug builds) and the in-page documents
/// frames load (`about:`, `blob:`, `data:`). Never a `file:` or another site.
fn is_app_navigation(url: &tauri::Url, maybe_dev_url: Option<&tauri::Url>) -> bool {
  match url.scheme() {
    "tauri" => url.host_str() == Some("localhost"),
    "http" | "https" => {
      url.host_str() == Some("tauri.localhost")
        || maybe_dev_url.is_some_and(|dev| dev.origin() == url.origin())
    },
    "about" | "blob" | "data" => true,
    _ => false,
  }
}

/// The client core reads its access token synchronously; this keeps a copy current (the login code
/// refreshes it before it expires) and clears it on sign-out.
/// Resuming from suspend reconnects the gateway at once (logind). macOS and Windows use
/// `watch_native_wake`; should that hook fail, the core notices the wall-clock jump at its next
/// check (within seconds) and the webview reports the network coming back.
#[cfg(target_os = "linux")]
fn watch_wake(app: &tauri::AppHandle) {
  let app = app.clone();
  tauri::async_runtime::spawn(async move {
    let buses = app.state::<attention::OsProbe>().buses();
    let handle = app.clone();
    buses
      .watch_wake(move || {
        tracing::info!("resumed from suspend");
        reconnect::network_back(&handle);
      })
      .await;
  });
}

/// NetworkManager reports the network back up (it often is only seconds after a wake-up): the
/// gateway reconnects at once (issue #883). Without NetworkManager a probe stands in for it.
#[cfg(target_os = "linux")]
fn watch_network(app: &tauri::AppHandle) {
  let app = app.clone();
  tauri::async_runtime::spawn(async move {
    let buses = app.state::<attention::OsProbe>().buses();
    let handle = app.clone();
    let has_network_manager = buses
      .watch_network_up(move || {
        tracing::info!("the network is up");
        reconnect::network_back(&handle);
      })
      .await;
    if !has_network_manager {
      reconnect::probe_while_offline(app);
    }
  });
}

/// macOS (`NSWorkspaceDidWakeNotification`) and Windows (`PBT_APMRESUMEAUTOMATIC`) resume hook.
#[cfg(any(target_os = "macos", windows))]
fn watch_native_wake(app: &tauri::AppHandle) {
  let handle = app.clone();
  let result = teamcraft_desktop_native::watch_resume(move || {
    tracing::info!("resumed from suspend");
    reconnect::network_back(&handle);
  });
  if let Err(error) = result {
    tracing::warn!(%error, "no resume notification; reconnecting at the next check");
  }
}

/// macOS (Network.framework's path monitor) and Windows (connectivity hint) report the network back
/// up: the gateway reconnects at once (issue #883). Should the hook fail, a probe stands in for it.
#[cfg(any(target_os = "macos", windows))]
fn watch_native_network(app: &tauri::AppHandle) {
  let handle = app.clone();
  let result = teamcraft_desktop_native::watch_network_up(move || {
    tracing::info!("the network is up");
    reconnect::network_back(&handle);
  });
  if let Err(error) = result {
    tracing::warn!(%error, "no network notification; probing for the network instead");
    reconnect::probe_while_offline(app.clone());
  }
}

#[cfg(test)]
mod tests {
  use super::{is_allowed_new_window, is_app_navigation};

  #[test]
  fn the_window_stays_on_the_app() {
    let dev: tauri::Url = "http://127.0.0.1:8082".parse().expect("valid URL");
    let allowed = |url: &str, maybe_dev: Option<&tauri::Url>| {
      url.parse().is_ok_and(|url| is_app_navigation(&url, maybe_dev))
    };
    for app in [
      "tauri://localhost/",
      "tauri://localhost/s/1/c/13",
      "http://tauri.localhost/",
      "https://tauri.localhost/settings",
      "about:blank",
      "blob:tauri://localhost/1b4c",
    ] {
      assert!(allowed(app, None), "{app}");
    }
    assert!(allowed("http://127.0.0.1:8082/c/1", Some(&dev)));
    for refused in [
      "file:///home/user/Pictures/beach.jpg",
      "https://example.com/",
      "tauri://example.com/",
      "http://127.0.0.1:8082/",
      "http://127.0.0.1:9000/",
    ] {
      let maybe_dev = refused.contains("9000").then_some(&dev);
      assert!(!allowed(refused, maybe_dev), "{refused}");
    }
  }

  #[test]
  fn only_the_blank_viewer_window_may_open() {
    let allowed = |url: &str| url.parse().is_ok_and(|url| is_allowed_new_window(&url));
    assert!(allowed("about:blank"));
    for refused in [
      "https://example.com/",
      "about:blank#x",
      "file:///etc/passwd",
      "tauri://localhost/",
    ] {
      assert!(!allowed(refused), "{refused}");
    }
  }

  /// Tauri refuses an app command that has no permission once the app has an ACL manifest, and
  /// nothing fails at build time: every registered command must be in `build.rs` and allowed in
  /// the capability.
  #[test]
  fn every_registered_command_is_listed_and_allowed() {
    let main = include_str!("main.rs");
    let build = include_str!("../build.rs");
    let capability: serde_json::Value =
      serde_json::from_str(include_str!("../capabilities/default.json")).unwrap_or_default();
    let allowed: Vec<String> = capability["permissions"]
      .as_array()
      .map(|list| {
        list
          .iter()
          .filter_map(|value| value.as_str())
          .map(str::to_owned)
          .collect()
      })
      .unwrap_or_default();

    let handler_start = main.find("generate_handler![").unwrap_or(0);
    let handler = &main[handler_start..];
    let handler = &handler[..handler.find(']').unwrap_or(handler.len())];
    let registered: Vec<&str> = handler
      .trim_start_matches("generate_handler![")
      .split(',')
      .filter_map(|path| path.trim().rsplit("::").next())
      .filter(|name| !name.is_empty())
      .collect();
    assert!(registered.len() > 10, "could not read the handler list");

    for command in registered {
      assert!(
        build.contains(&format!("\"{command}\"")),
        "{command} is missing from build.rs"
      );
      let permission = format!("allow-{}", command.replace('_', "-"));
      assert!(
        allowed.contains(&permission),
        "{permission} is missing from capabilities/default.json"
      );
    }
  }
}
