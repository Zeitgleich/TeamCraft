//! The row below the input: attach, format, emoji, mention, commands, voice message and send.

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use teamcraft_client_api::actions::MessagePriority;

use crate::components::composer_commands::CommandButton;
use crate::components::composer_toolbar::{SendOptionsMenu, move_focus_vertical};
use crate::components::emoji_picker::EmojiPicker;
use crate::components::icons::{Icon, IconName};
use crate::components::sheet::MenuSurface;
use crate::components::voice_bar::VoiceButton;
use crate::i18n::use_i18n;
use crate::keys::t_with_shortcuts;
use crate::settings::SendMode;
use crate::state::{Overlay, use_app_state};
use crate::view_part::view_part;
use crate::viewport::is_touch_primary;
use crate::voice_recorder::ComposerKey;

use super::files::Attachments;
use super::send::{SendOptions, Sending};
use super::text::ComposerText;

/// `maybe_voice_max_seconds` is how long a voice message may get, where one can be recorded.
#[component]
pub(super) fn ComposerButtons(
  composer_key: ComposerKey,
  text: ComposerText,
  attachments: Attachments,
  options: SendOptions,
  sending: Sending,
  maybe_voice_max_seconds: Option<u32>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let ComposerKey {
    conversation,
    maybe_thread,
  } = composer_key;
  let file_input = NodeRef::<html::Input>::new();
  let media_input = NodeRef::<html::Input>::new();
  let camera_input = NodeRef::<html::Input>::new();
  let attach_menu = NodeRef::<html::Div>::new();
  let is_attach_menu_open = RwSignal::new(false);
  let pick_files = move |input: NodeRef<html::Input>| {
    is_attach_menu_open.set(false);
    if let Some(element) = input.get_untracked() {
      let element: &web_sys::HtmlElement = element.unchecked_ref();
      element.click();
    }
  };
  let maybe_emoji_anchor = RwSignal::new_local(None::<web_sys::Element>);
  let send_flags = move || {
    let mut flags = Vec::new();
    match options.priority.get() {
      MessagePriority::Important => flags.push(i18n.t("priority-important")),
      MessagePriority::Urgent => flags.push(i18n.t("priority-urgent")),
      _ => {},
    }
    if options.is_silent.get() {
      flags.push(i18n.t("composer-flag-silent"));
    }
    if options.wants_acknowledgement.get() {
      flags.push(i18n.t("composer-flag-ack"));
    }
    flags
  };
  let is_coarse_pointer = web_sys::window()
    .and_then(|window| window.match_media("(pointer: coarse)").ok().flatten())
    .is_some_and(|query| query.matches());

  view_part(move || {
    view! {
      <div class="composer-toolbar">
        <input type="file" multiple hidden node_ref=file_input on:change=move |_| attachments.take_from(file_input) tabindex="-1" />
        <input type="file" multiple hidden accept="image/*,video/*" node_ref=media_input on:change=move |_| attachments.take_from(media_input) tabindex="-1" />
        <input type="file" hidden accept="image/*" capture="environment" node_ref=camera_input on:change=move |_| attachments.take_from(camera_input) tabindex="-1" />
        {view_part(move || view! {
          <div class="composer-menu-wrap">
            <button
              type="button"
              class="icon-btn composer-add"
              aria-label=move || i18n.t("composer-attach")
              title=move || i18n.t("composer-attach")
              aria-haspopup="menu"
              aria-expanded=move || is_attach_menu_open.get().to_string()
              on:click=move |_| {
                is_attach_menu_open.update(|open| *open = !*open);
                request_animation_frame(move || focus_first_item(attach_menu));
              }
            >
              <Icon name=IconName::Plus />
            </button>
            <Show when=move || is_attach_menu_open.get() fallback=|| ()>
              <MenuSurface
                class="composer-attach-menu opens-up align-start"
                label=Signal::derive(move || i18n.t("composer-attach"))
                on_close=Callback::new(move |()| is_attach_menu_open.set(false))
                node_ref=attach_menu
                on_keydown=Callback::new(move |ev: web_sys::KeyboardEvent| match ev.key().as_str() {
                  "Escape" => {
                    ev.prevent_default();
                    is_attach_menu_open.set(false);
                  },
                  "ArrowDown" | "ArrowUp" => {
                    ev.prevent_default();
                    move_focus_vertical(&ev, attach_menu);
                  },
                  _ => {},
                })
              >
                <button type="button" class="menu-item" role="menuitem" on:click=move |_| pick_files(file_input)>
                  <Icon name=IconName::File />
                  <span class="menu-label">{move || i18n.t("composer-attach-file")}</span>
                </button>
                <button type="button" class="menu-item" role="menuitem" on:click=move |_| pick_files(media_input)>
                  <Icon name=IconName::Image />
                  <span class="menu-label">{move || i18n.t("composer-attach-media")}</span>
                </button>
                {is_coarse_pointer.then(|| view! {
                  <button type="button" class="menu-item" role="menuitem" on:click=move |_| pick_files(camera_input)>
                    <Icon name=IconName::Camera />
                    <span class="menu-label">{move || i18n.t("composer-attach-camera")}</span>
                  </button>
                })}
                // A poll goes to the conversation, not into a thread (issue #205).
                {(maybe_thread.is_none() && crate::channel_access::can_create_poll_in(state, conversation)).then(|| view! {
                  <button
                    type="button"
                    class="menu-item"
                    role="menuitem"
                    on:click=move |_| {
                      is_attach_menu_open.set(false);
                      state.overlay.set(Overlay::NewPoll(conversation));
                    }
                  >
                    <Icon name=IconName::Poll />
                    <span class="menu-label">{move || i18n.t("composer-poll")}</span>
                  </button>
                })}
              </MenuSurface>
            </Show>
          </div>
        })}
        <button
          type="button"
          class="icon-btn composer-format-toggle"
          aria-pressed=move || text.show_formatting.get().to_string()
          aria-label=move || i18n.t("composer-format-toggle")
          title=move || i18n.t("composer-format-toggle")
          on:mousedown=|ev| ev.prevent_default()
          on:click=move |_| {
            state.settings.prefs.update(|prefs| prefs.composer.show_formatting = !prefs.composer.show_formatting);
            text.refresh_formats();
          }
        >
          <span aria-hidden="true">"Aa"</span>
        </button>
        <button
          type="button"
          class="icon-btn"
          aria-label=move || i18n.t("composer-emoji")
          title=move || i18n.t("composer-emoji")
          aria-haspopup="dialog"
          aria-expanded=move || maybe_emoji_anchor.with(Option::is_some).to_string()
          on:mousedown=|ev| ev.prevent_default()
          on:click=move |ev| {
            if let Some(element) = text.editor.get_untracked() {
              text.save_selection(&element);
            }
            maybe_emoji_anchor.set(Some(event_target::<web_sys::Element>(&ev)));
          }
        >
          <Icon name=IconName::Smile />
        </button>
        {move || {
          maybe_emoji_anchor
            .get()
            .map(|anchor| {
              view! {
                <EmojiPicker
                  anchor=anchor
                  returns_focus=false
                  maybe_on_sticker=Callback::new(move |sticker: teamcraft_proto::StickerRef| {
                    let fallback = crate::stickers::fallback_text(i18n, &sticker.alt);
                    state.write(|backend| backend.post_sticker(conversation, maybe_thread, sticker, fallback));
                    maybe_emoji_anchor.set(None);
                  })
                  on_pick=Callback::new(move |emoji: String| {
                    maybe_emoji_anchor.set(None);
                    text.insert_emoji(&emoji);
                  })
                  on_close=Callback::new(move |()| {
                    maybe_emoji_anchor.set(None);
                    if let Some(element) = text.editor.get_untracked() {
                      text.restore_selection(&element);
                    }
                  })
                />
              }
            })
        }}
        <button
          type="button"
          class="icon-btn"
          aria-label=move || i18n.t("composer-mention")
          title=move || i18n.t("composer-mention")
          on:mousedown=|ev| ev.prevent_default()
          on:click=move |_| text.start_mention()
        >
          <Icon name=IconName::AtSign />
        </button>
        <button
          type="button"
          class="icon-btn"
          aria-label=move || i18n.t("composer-commands")
          title=move || i18n.t("composer-commands")
          aria-expanded=move || text.suggestions.is_command_list_open().to_string()
          prop:disabled=move || CommandButton::of(text.is_empty.get(), text.suggestions.is_command_list_open()) == CommandButton::Unavailable
          on:mousedown=|ev| ev.prevent_default()
          on:click=move |_| text.start_command()
        >
          <Icon name=IconName::Slash />
        </button>
        // A thread has no room for the hint; "Also send to" sits below the box instead.
        {maybe_thread.is_none().then(|| view! {
          <span class="composer-hint">
            {move || match state.settings.send_mode.get() {
              SendMode::Enter => t_with_shortcuts(i18n, "composer-hint-enter"),
              SendMode::CtrlEnter => t_with_shortcuts(i18n, "composer-hint-ctrl-enter"),
            }}
          </span>
        })}
        {maybe_thread.is_some().then(|| view! { <span class="grow"></span> })}
        <span class="send-flags" aria-live="polite">
          {move || send_flags().into_iter().map(|flag| view! { <span class="send-flag">{flag}</span> }).collect_view()}
        </span>
        {maybe_voice_max_seconds.map(|max_seconds| view! { <VoiceButton key=composer_key max_seconds=max_seconds on_send=Callback::new(move |()| sending.send_voice()) /> })}
        {view_part(move || view! {
          <div class="send-group composer-menu-wrap">
            <button
              class="send-btn"
              disabled=move || text.is_empty.get() && !attachments.has_files()
              aria-label=move || i18n.t("composer-send")
              title=move || i18n.t("composer-send")
              on:click=move |_| {
                sending.send();
                // The click left the focus on the button, which the send disables: the next
                // message goes on typing. Not on touch, where it would pop the keyboard.
                if !is_touch_primary()
                  && !sending.is_asking_untracked()
                  && let Some(element) = text.editor.get_untracked()
                {
                  drop(element.focus());
                }
              }
            >
              <Icon name=IconName::Send />
            </button>
            <button
              type="button"
              class="send-menu-btn"
              aria-label=move || i18n.t("composer-send-options")
              title=move || i18n.t("composer-send-options")
              aria-haspopup="menu"
              aria-expanded=move || sending.is_menu_open.get().to_string()
              on:click=move |_| sending.is_menu_open.update(|open| *open = !*open)
            >
              <Icon name=IconName::ChevronDown />
            </button>
            <Show when=move || sending.is_menu_open.get() fallback=|| ()>
              <SendOptionsMenu
                priority=options.priority
                is_silent=options.is_silent
                wants_acknowledgement=options.wants_acknowledgement
                can_schedule=Signal::derive(move || !text.is_empty.get() && !attachments.has_files())
                maybe_schedule_hint=Signal::derive(move || {
                  if attachments.has_files() {
                    Some(i18n.t("schedule-no-files"))
                  } else if text.is_empty.get() {
                    Some(i18n.t("schedule-write-first"))
                  } else {
                    None
                  }
                })
                on_schedule=Callback::new(move |due_at| sending.schedule(due_at))
                on_close=Callback::new(move |()| {
                  sending.is_menu_open.set(false);
                  if let Some(element) = text.editor.get_untracked() {
                    text.restore_selection(&element);
                  }
                })
              />
            </Show>
          </div>
        })}
      </div>
    }
  })
}

fn focus_first_item(menu: NodeRef<html::Div>) {
  if let Some(item) = menu
    .try_get_untracked()
    .flatten()
    .and_then(|menu| menu.query_selector("[role=menuitem]").ok().flatten())
    .and_then(|item| item.dyn_into::<web_sys::HtmlElement>().ok())
  {
    drop(item.focus());
  }
}
