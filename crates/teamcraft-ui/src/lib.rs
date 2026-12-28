//! TeamCraft UI: the Leptos application shared by the desktop (Tauri) and web builds.
//!
//! The UI talks to the rest of the client only through [`backend::ChatBackend`]. Demo data for
//! development (`mock::MockBackend`) only exists with the `demo` feature and in tests; shipped builds
//! always talk to a server.

// The guest build (#2571, `member` off) exists only for the browser; natively it is only checked,
// and code the browser's paths use shows as unused there.
#![cfg_attr(
  not(any(feature = "member", target_arch = "wasm32")),
  allow(dead_code, unused_imports)
)]

// Demo data must never reach a user: an optimized build with it fails here.
#[cfg(all(feature = "demo", not(debug_assertions)))]
compile_error!(
  "the `demo` feature is for development builds only; release builds must not contain demo data"
);

use tracing_subscriber::Layer;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

// The backend traits and view models live in `teamcraft-client-api`; the old paths keep working.
pub use teamcraft_client_api::{admin, backend, model, search, security};

pub mod activity_place;
pub mod admin_live;
pub mod admission;
pub mod anchor_marks;
pub mod app_links;
pub mod areas;
pub mod attention;
pub mod attention_totals;
pub mod audio;
pub mod audio_player;
pub(crate) mod audit_detail;
pub(crate) mod audit_export;
pub mod auth;
pub mod brand;
pub mod bundle;
pub mod calendar_access;
pub mod calendar_nav;
pub mod calendar_offers;
pub mod calendar_reminders;
pub mod call_alerts;
pub mod call_mini;
pub mod calls;
pub mod channel_access;
pub mod channel_policy;
pub mod channel_sort;
pub mod churn_watch;
pub mod clock;
pub mod components;
pub mod composer_focus;
pub mod copy_image;
pub mod delivery;
pub mod device_link_page;
pub mod diff;
pub mod download_speed;
pub mod editor_doc;
pub mod editor_lines;
pub mod emoji_support;
#[cfg(target_arch = "wasm32")]
mod engine_parts;
pub mod entry_actions;
pub mod feed_motion;
pub mod feedback;
pub mod fonts;
pub mod form_errors;
#[cfg(test)]
mod forwarded_calls;
pub mod gestures;
// Shared with the mobile apps (through the FFI), so they live in the client API.
pub use teamcraft_client_api::{emoji, emoji_catalog};
pub mod external_links;
pub mod highlight;
pub mod history;
pub mod hybrid;
pub mod i18n;
pub mod image_crop;
pub mod integrations;
/// Which admin join requests to notify about; shared with the mobile apps through
/// teamcraft-client-api.
pub use teamcraft_client_api::join_request_alerts;
pub mod keys;
pub mod large_files;
pub mod last_place;
pub mod lightbox;
pub mod live;
pub mod local_previews;
/// The message Markdown subset; shared with the mobile apps through teamcraft-client-api.
pub use teamcraft_client_api::markdown;
pub mod animated_images;
pub mod guest_resume;
pub mod limited_notification;
pub mod media_cache;
pub mod media_formats;
pub mod media_layout;
pub mod media_source;
pub mod media_stream;
pub mod meeting_list;
pub mod meeting_reminders;
pub mod meetings;
pub mod mention;
pub mod message_jump;
pub mod message_links;
pub mod message_sounds;
#[cfg(any(test, feature = "demo"))]
pub mod mock;
#[cfg(feature = "demo")]
pub mod mock_meetings;
pub mod motion;
pub mod mute_shortcut;
pub mod navigation;
pub use teamcraft_client_api::notetaker;
#[cfg(target_arch = "wasm32")]
pub mod core_worker;
#[cfg(any(test, target_arch = "wasm32"))]
mod core_worker_messages;
#[cfg(target_arch = "wasm32")]
pub mod crash_reports;
pub mod custom_emoji;
pub mod drag_out;
#[cfg(any(test, target_arch = "wasm32"))]
mod main_thread_cause;
#[cfg(target_arch = "wasm32")]
mod main_thread_watch;
pub mod notification_pictures;
pub mod notifier;
pub mod notify_sync;
pub mod object_url;
pub mod os_alerts;
pub mod panic_overlay;
pub mod passkey;
pub mod paste;
pub mod perf;
pub mod persisted_media;
pub mod picture_retries;
pub mod picture_worker;
pub mod prefs;
pub mod preview;
pub mod profiles;
pub mod raster;
pub mod reactive;
pub mod recovery_kit;
pub mod reminders;
pub mod remote_backend;
pub mod remote_calls;
pub mod rest;
pub mod route;
pub mod scroll_perf;
pub mod search_scope;
pub mod sections;
pub mod selection;
pub mod server_backend;
pub mod service_worker;
pub mod session;
pub mod settings;
pub mod settings_sync;
pub mod share_into;
pub mod share_link;
pub mod share_quality;
pub mod shell_drop;
#[cfg(target_arch = "wasm32")]
pub mod shell_level;
#[cfg(any(target_arch = "wasm32", test))]
pub mod shell_video;
pub mod sign_in_page;
pub mod slash;
pub mod source_pictures;
pub mod space_images;
#[cfg(target_arch = "wasm32")]
pub mod speaker_test;
pub mod start_timing;
pub mod startup;
pub mod state;
pub mod stickers;
pub mod store_opening;
pub mod sync_reads;
pub mod tab_handover;
pub mod text_preview;
pub mod thumbnail_cache;
pub mod toast_motion;
pub mod toast_timer;
pub mod tray_menu;
pub mod unread_divider;
pub mod video_controls;
pub mod video_quality;
pub mod video_stats;
pub mod view_part;
pub mod viewport;
pub mod voice_recorder;
#[cfg(target_arch = "wasm32")]
pub mod web_calls;
#[cfg(target_arch = "wasm32")]
pub mod web_core;
// The guest build (#2571) never exports: the core keeps its (empty) slot, the steps aren't there.
#[cfg(target_arch = "wasm32")]
#[cfg_attr(not(feature = "member"), allow(dead_code))]
mod web_export;
#[cfg(target_arch = "wasm32")]
mod web_tabs;
#[cfg(any(test, target_arch = "wasm32"))]
mod worker_call_signer;

pub use components::app::App;

/// Highest level the page writes to the browser console. Dependencies log key material and message
/// metadata at DEBUG/TRACE (DAVE does, see #443), and the console is readable by anyone at the
/// screen and by extensions, so release builds stop at INFO (security.md: never log keys).
const PAGE_LEVEL: LevelFilter = if cfg!(debug_assertions) {
  LevelFilter::DEBUG
} else {
  LevelFilter::INFO
};
/// Set by the guest build for one start when its page turned out not to be a guest's: `init.js`
/// starts the signed-in app instead (#2571).
pub const MEMBER_APP_KEY: &str = "teamcraft.member_app";

/// Sets up the page's log: the browser console, the recent log for "Report a problem" and the
/// spans for crash reports. Called first by both entry points.
pub fn install_logging() {
  let console_layer = tracing_web::MakeWebConsoleWriter::new();
  let fmt_layer = tracing_subscriber::fmt::layer()
    .with_ansi(false)
    .without_time()
    .with_writer(console_layer)
    .with_filter(PAGE_LEVEL);
  tracing_subscriber::registry()
    .with(fmt_layer)
    // The recent log for "Report a problem" (docs/bug-reports.md), redacted, in memory only.
    .with(teamcraft_client_api::debug_log::layer())
    // Spans of the core and the page for performance data and crash breadcrumbs (docs/tracing.md);
    // off until the crash report settings turn it on.
    .with(teamcraft_client_api::crash_reporting::trace::layer())
    .init();
}

/// Mounts the application into `<body>`. Called from the wasm entry point.
pub fn mount() {
  // First, so it hears the page lifecycle before everything else: the core's worker ends when the
  // page goes into the back/forward cache (#2407).
  #[cfg(target_arch = "wasm32")]
  core_worker::watch_page_lifecycle();
  watch_page();
  with_texts(mount_with_texts);
}

/// Mounts a meeting guest's page: the entry point of the guest build (`src/bin/teamcraft-guest.rs`,
/// #2571), which `init.js` starts for a guest's meeting link. It holds the lobby, the meeting and
/// the core a guest runs, none of the signed-in app. A page that isn't a guest's after all (the
/// rules of `guest_link_here` decide, `init.js` only guesses) starts the signed-in app instead.
pub fn mount_guest() {
  watch_page();
  with_texts(|| match components::app::guest_link_here() {
    Some(link) => {
      register_service_worker();
      leptos::mount::mount_to_body(move || leptos::view! { <components::app::GuestPage link=link /> });
    },
    None => start_member_app(),
  });
}

/// Crash reports, the main thread's watch and the panic overlay, before anything else of the page.
fn watch_page() {
  // Before the panic hook: a panic during start is reported too (docs/crash-reports.md).
  #[cfg(target_arch = "wasm32")]
  crash_reports::install();
  #[cfg(target_arch = "wasm32")]
  main_thread_watch::install();
  panic_overlay::install();
}

/// Runs `mount` once the UI's texts are there (`init.js` fetched them next to the app, i18n.rs): no
/// view ever shows a message's key. Without them nothing mounts, and `init.js` shows the loading
/// screen's failure.
fn with_texts(mount: impl FnOnce() + 'static) {
  wasm_bindgen_futures::spawn_local(async {
    match i18n::load_start_language().await {
      Ok(()) => mount(),
      Err(error) => tracing::error!(%error, "the UI's texts did not load"),
    }
  });
}

/// Reloads the page into the signed-in app: `init.js` reads the mark once and removes it, so a
/// page can't go back and forth.
fn start_member_app() {
  tracing::info!("not a guest's page; starting the signed-in app");
  let Some(window) = web_sys::window() else {
    return;
  };
  // Without session storage the page stays empty: init.js would start the guest build again.
  if let Ok(Some(storage)) = window.session_storage()
    && storage.set_item(MEMBER_APP_KEY, "1").is_ok()
  {
    drop(window.location().reload());
  } else {
    tracing::error!("can't start the signed-in app: no session storage");
  }
}

fn mount_with_texts() {
  // The desktop shell's incoming-call window shows only the call's card (#650), the small call
  // window only the call's controls (#2077). Both pages are in the desktop app's module.
  let maybe_window = match auth::tauri::window_label().as_deref() {
    Some(teamcraft_client_api::call_window::CALL_WINDOW_LABEL) => Some(areas::ShellWindow::IncomingCall),
    Some(teamcraft_client_api::call_mini::CALL_MINI_LABEL) => Some(areas::ShellWindow::CallMini),
    _ => None,
  };
  if let Some(window) = maybe_window {
    wasm_bindgen_futures::spawn_local(async move {
      // The shell serves the module from the disk; without it the window stays on its loading
      // screen, and the main window still has the call.
      if let Err(error) = areas::mount_shell_window(window).await {
        tracing::error!(%error, ?window, "the window's module did not load");
      }
    });
    return;
  }
  #[cfg(feature = "demo")]
  panic_overlay::panic_on_request();
  register_service_worker();
  leptos::mount::mount_to_body(App);
}

/// Browser only: the service worker makes the app installable and wakes it for pushes. The desktop
/// shell has no service worker (and no use for one).
fn register_service_worker() {
  if auth::tauri::is_available() {
    return;
  }
  let Some(container) = service_worker::container() else {
    tracing::info!("this browser offers no service worker; the app runs without one");
    return;
  };
  let promise = container.register("/sw.js");
  wasm_bindgen_futures::spawn_local(async move {
    if let Err(error) = wasm_bindgen_futures::JsFuture::from(promise).await {
      // Plain http outside localhost has no service workers; the app works without.
      tracing::debug!(?error, "no service worker");
    }
  });
}

#[cfg(test)]
mod tests {
  /// An unclosed block swallows every rule after it without any error from the build, in the joined
  /// stylesheet also those of the next files: every area file closes its own blocks.
  #[test]
  fn stylesheet_blocks_are_balanced() {
    for (name, css) in stylesheet_files() {
      let mut depth = 0_i32;
      let mut line = 1;
      let mut in_comment = false;
      let mut chars = css.chars().peekable();
      while let Some(character) = chars.next() {
        match character {
          '\n' => line += 1,
          '/' if !in_comment && chars.peek() == Some(&'*') => in_comment = true,
          '*' if in_comment && chars.peek() == Some(&'/') => in_comment = false,
          '{' if !in_comment => depth += 1,
          '}' if !in_comment => depth -= 1,
          _ => {},
        }
        // More closing than opening braces so far: a stray `}`.
        assert!(depth >= 0, "unexpected `}}` at {name}:{line}");
      }
      assert_eq!(depth, 0, "unclosed block in {name}");
    }
  }

  /// The shell is a grid of three rows: banners, top bar, body. A banner placed directly in the grid
  /// takes the top bar's row and pushes the top bar over the channel header.
  #[test]
  fn shell_grid_has_a_row_for_banners_top_bar_and_body() {
    let css: String = stylesheet_files().into_iter().map(|(_, css)| css).collect();
    let app_rule = css
      .split("\n.app {")
      .nth(1)
      .and_then(|rest| rest.split('}').next())
      .expect("the stylesheet has an .app rule");
    let rows = app_rule
      .lines()
      .find_map(|line| line.trim().strip_prefix("grid-template-rows:"))
      .expect(".app sets grid-template-rows");
    assert_eq!(
      rows.trim().trim_end_matches(';'),
      "auto var(--topbar-h) auto minmax(0, 1fr)"
    );

    let shell = include_str!("components/app.rs");
    // The opening tag spans several lines (its data attributes); the children follow its `>`.
    let grid = shell
      .split("class=\"app\"")
      .nth(1)
      .and_then(|rest| rest.split_once("\n    >\n"))
      .and_then(|(_, rest)| rest.split("      <div\n        class=\"app-body\"").next())
      .expect("the shell has the .app grid with its body");
    // Direct children of the grid sit one indentation level below `<div class="app">`.
    let children: Vec<&str> = grid
      .lines()
      .filter(|line| line.starts_with("      <") && !line.starts_with("      </"))
      .map(str::trim)
      .collect();
    assert_eq!(
      children,
      [
        "<div class=\"app-banners\" node_ref=banners inert=is_call_screen_up>",
        "<TopBar />",
        "<FirstSyncBar />"
      ]
    );
    for banner in [
      "<BundleBanner />",
      "<OfflineBanner />",
      "<AnnouncementBanner />",
      "<UpdateNotice />",
    ] {
      assert!(
        grid.contains(&format!("        {banner}")),
        "{banner} is inside .app-banners"
      );
    }
  }

  /// The stylesheet's area files (`style/main/*.css`) in the order the build joins them
  /// (scripts/bundle-css.sh): by name.
  fn stylesheet_files() -> Vec<(String, String)> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("style/main");
    let mut files: Vec<(String, String)> = std::fs::read_dir(&directory)
      .expect("style/main is there")
      .map(|entry| entry.expect("a readable entry").path())
      .filter(|path| path.extension().is_some_and(|extension| extension == "css"))
      .map(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let css = std::fs::read_to_string(&path).expect("a readable stylesheet");
        (format!("style/main/{name}"), css)
      })
      .collect();
    files.sort();
    assert!(
      files.len() > 10,
      "found the area files in {}",
      directory.display()
    );
    files
  }
}
