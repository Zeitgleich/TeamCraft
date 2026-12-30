use leptos::prelude::*;
use teamcraft_client_api::call_window::{CallWindow, CallWindowTheme};
use teamcraft_client_api::os_notify::NotificationAction;

use crate::auth::tauri;
use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::icons::{Icon, IconName};
use crate::i18n::use_i18n;
use crate::keys::{ANSWER_CALL_AUDIO, ANSWER_CALL_VIDEO, DECLINE_CALL, Platform, shortcut_text};
use crate::state::use_app_state;

/// Ringing card for an incoming call. It does not take focus from what the user is typing; screen
/// readers hear it through the assertive live region, which also names the keyboard shortcuts
/// that answer it (W-6): there is no tray or OS notification to reach in the web app.
#[component]
pub fn IncomingCallDialog() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let call = state.call;
  let can_video = !tauri::is_available();

  let on_key = window_event_listener(leptos::ev::keydown, move |ev| {
    let Some(incoming) = call.incoming.get_untracked() else {
      return;
    };
    let platform = Platform::current();
    if ANSWER_CALL_AUDIO.matches(&ev, platform) {
      ev.prevent_default();
      state.accept_call(incoming, false);
    } else if can_video && ANSWER_CALL_VIDEO.matches(&ev, platform) {
      ev.prevent_default();
      state.accept_call(incoming, true);
    } else if DECLINE_CALL.matches(&ev, platform) {
      ev.prevent_default();
      call.decline_incoming();
    }
  });
  on_cleanup(move || on_key.remove());

  move || {
    let incoming = call.incoming.get()?;
    let caller = state.read(|backend| backend.user(incoming.caller))?;
    let caller_name = caller.display_name.clone();
    let text = if incoming.with_video {
      i18n.t_with("incoming-video", &[("name", &caller_name)])
    } else {
      i18n.t_with("incoming-audio", &[("name", &caller_name)])
    };
    let locale = i18n.locale();
    let accept_keys = shortcut_text(&ANSWER_CALL_AUDIO, locale);
    let video_keys = shortcut_text(&ANSWER_CALL_VIDEO, locale);
    let decline_keys = shortcut_text(&DECLINE_CALL, locale);
    let hint = if can_video {
      i18n.t_with(
        "incoming-shortcuts-video",
        &[
          ("accept", &accept_keys),
          ("video", &video_keys),
          ("decline", &decline_keys),
        ],
      )
    } else {
      i18n.t_with(
        "incoming-shortcuts",
        &[("accept", &accept_keys), ("decline", &decline_keys)],
      )
    };
    let platform = Platform::current();
    let accept_aria = ANSWER_CALL_AUDIO.aria(platform);
    let video_aria = ANSWER_CALL_VIDEO.aria(platform);
    let decline_aria = DECLINE_CALL.aria(platform);
    let accept = move |with_video: bool| state.accept_call(incoming, with_video);

    Some(view! {
      <div class="incoming" role="alertdialog" aria-labelledby="incoming-title" aria-describedby="incoming-text">
        <div class="incoming-ring" aria-hidden="true">
          <Avatar user=caller size=AvatarSize::Large />
        </div>
        <div class="incoming-body">
          <h2 id="incoming-title" class="visually-hidden">{move || i18n.t("incoming-title")}</h2>
          <p id="incoming-text" aria-live="assertive" translate="no">
            {text}<span class="visually-hidden">" "{hint}</span>
          </p>
        </div>
        <div class="incoming-actions">
          <button class="round-btn decline" aria-keyshortcuts=decline_aria aria-label=move || i18n.t("incoming-decline") title=move || i18n.t("incoming-decline") on:click=move |_| call.decline_incoming()>
            <Icon name=IconName::Phone class="hangup" />
          </button>
          <button class="round-btn accept" data-accept aria-keyshortcuts=accept_aria aria-label=move || i18n.t("incoming-accept-audio") title=move || i18n.t("incoming-accept-audio") on:click=move |_| accept(false)>
            <Icon name=IconName::Phone />
          </button>
          <Show when=|| !tauri::is_available() fallback=|| ()>
          <button class="round-btn accept" aria-keyshortcuts=video_aria.clone() aria-label=move || i18n.t("incoming-accept-video") title=move || i18n.t("incoming-accept-video") on:click=move |_| accept(true)>
            <Icon name=IconName::Video />
          </button>
          </Show>
        </div>
      </div>
    })
  }
}

/// The page of the desktop shell's incoming-call window (#650): only the card above, with what the
/// main window put into it, in a window of its own above all others. Its buttons go back to the
/// shell, which hands them to the main window like the call notification's.
pub fn mount_call_window() {
  if let Some(document) = web_sys::window().and_then(|window| window.document()) {
    // The window stays hidden until the card is drawn; the loading screen has nothing to do here.
    if let Some(loader) = document.get_element_by_id("tc-loader") {
      loader.remove();
    }
    if let Some(root) = document.document_element() {
      let _ = root.class_list().add_1("call-window");
    }
  }
  leptos::mount::mount_to_body(IncomingCallWindow);
}

#[component]
fn IncomingCallWindow() -> impl IntoView {
  let shown = RwSignal::new(None::<CallWindow>);
  leptos::task::spawn_local(async move {
    let maybe_window =
      match tauri::call::<Option<CallWindow>>("call_window_info", &serde_json::json!({})).await {
        Ok(maybe_window) => maybe_window,
        Err(error) => {
          tracing::warn!(%error, "the incoming-call window could not read its call");
          None
        },
      };
    if let Some(window) = &maybe_window {
      apply_window_theme(window.theme);
    }
    if shown.try_set(maybe_window).is_some() {
      return;
    }
    // Shown once the card is laid out, so the window never appears empty.
    request_animation_frame(|| {
      leptos::task::spawn_local(async {
        if let Err(error) = tauri::call::<()>("call_window_ready", &serde_json::json!({})).await {
          tracing::warn!(%error, "the incoming-call window could not appear");
        }
      });
    });
  });

  move || {
    let window = shown.get()?;
    let act = move |action: NotificationAction| {
      leptos::task::spawn_local(async move {
        let args = serde_json::json!({ "action": action });
        if let Err(error) = tauri::call::<()>("call_window_action", &args).await {
          tracing::warn!(%error, "the incoming-call window could not answer");
        }
      });
    };
    let decline_label = window.decline_label.clone();
    let accept_label = window.accept_label.clone();
    Some(view! {
      <div class="incoming is-window" data-tauri-drag-region role="alertdialog" aria-labelledby="incoming-title" aria-describedby="incoming-text">
        <div class="incoming-ring" aria-hidden="true">
          <span class="avatar avatar-lg" style:--hue=window.avatar_hue.to_string()>
            // No initials: the workspace policy hides who calls.
            {if window.initials.is_empty() {
              view! { <Icon name=IconName::Phone /> }.into_any()
            } else {
              view! { <span class="avatar-initials">{window.initials}</span> }.into_any()
            }}
          </span>
        </div>
        <div class="incoming-body" data-tauri-drag-region>
          <h2 id="incoming-title" data-tauri-drag-region>{window.title}</h2>
          <p id="incoming-text" data-tauri-drag-region aria-live="assertive" translate="no">
            {window.text}
          </p>
        </div>
        <div class="incoming-actions">
          <button class="round-btn decline" aria-label=decline_label.clone() title=decline_label on:click=move |_| act(NotificationAction::Decline)>
            <Icon name=IconName::Phone class="hangup" />
          </button>
          <button class="round-btn accept" aria-label=accept_label.clone() title=accept_label on:click=move |_| act(NotificationAction::AcceptAudio)>
            <Icon name=IconName::Phone />
          </button>
        </div>
      </div>
    })
  }
}

/// The main window's theme in a call window: "system" leaves `data-theme` unset, so the CSS media
/// queries apply.
pub(crate) fn apply_window_theme(theme: CallWindowTheme) {
  let Some(root) = web_sys::window()
    .and_then(|window| window.document())
    .and_then(|document| document.document_element())
  else {
    return;
  };
  let maybe_slug = match theme {
    CallWindowTheme::System => None,
    CallWindowTheme::Light => Some("light"),
    CallWindowTheme::Dark => Some("dark"),
  };
  // A window that stays open (the small call window) may go back to the system's theme.
  let applied = match maybe_slug {
    Some(slug) => root.set_attribute("data-theme", slug),
    None => root.remove_attribute("data-theme"),
  };
  if applied.is_err() {
    tracing::debug!("could not apply the theme to the call window");
  }
}
