mod draft;
mod draft_files;
mod files;
mod input;
mod link_dialog;
mod notice;
mod send;
mod suggestions;
mod text;

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use teamcraft_client_api::actions::MessagePriority;
use teamcraft_client_api::voice::RecordingStop;

use crate::areas::{Place, lazy_area};
use crate::components::composer_commands::CommandButton;
use crate::components::composer_toolbar::{FormatToolbar, SendOptionsMenu, move_focus_vertical};
use crate::components::emoji_picker::EmojiPicker;
use crate::components::icons::{Icon, IconName};
use crate::components::message_actions::QuoteThumbnail;
use crate::components::sheet::MenuSurface;
use crate::components::voice_bar::VoiceButton;
use crate::composer_focus::{self, FocusSituation};
use crate::i18n::use_i18n;
use crate::keys::t_with_shortcuts;
use crate::model::{ConversationId, ThreadId};
use crate::settings::SendMode;
use crate::state::{Overlay, SidePanel, use_app_state};
use crate::viewport::is_touch_primary;
use crate::voice_recorder::{ComposerKey, VoiceRecorder};

use self::draft::Draft;
use self::files::{AttachedPictureEditor, AttachmentChips, Attachments};
use self::input::InputHandlers;
use self::link_dialog::{LinkDialog, LinkDialogForm};
use self::notice::{ComposerNotice, NoticeText};
use self::send::{LargeMentionQuestion, SendOptions, Sending};
use self::suggestions::{SuggestionList, Suggestions};
use self::text::ComposerText;

/// Message composer for a channel or, with `maybe_thread`, for a thread reply.
///
/// The input is a rich-text editor ([`composer_editor`]): formatting shows as it will in the message
/// and is stored as the Markdown subset. Toolbar, shortcuts and typed Markdown all format the same way.
#[component]
pub fn Composer(
  conversation: ConversationId,
  #[prop(optional)] maybe_thread: Option<ThreadId>,
  /// i18n key of the placeholder text.
  #[prop(default = "composer-placeholder")]
  placeholder_key: &'static str,
  #[prop(default = true)] can_post: bool,
  #[prop(into, default = String::new())] conversation_name: String,
) -> impl IntoView {
  let conversation_name = StoredValue::new(conversation_name);
  let i18n = use_i18n();
  let placeholder_text = move || {
    let name = conversation_name.get_value();
    // Always with the argument: Fluent shows a missing one as "{$name}" (#699).
    if name.is_empty() && placeholder_key == "composer-placeholder" {
      i18n.t("composer-placeholder-untitled")
    } else {
      i18n.t_with(placeholder_key, &[("name", &name)])
    }
  };
  let state = use_app_state();
  let is_archived = state
    .read(|backend| backend.conversation(conversation))
    .is_some_and(|found| found.is_archived);
  let options = SendOptions::new(state, conversation, maybe_thread);
  let editor = NodeRef::<html::Div>::new();
  let file_input = NodeRef::<html::Input>::new();
  let media_input = NodeRef::<html::Input>::new();
  let camera_input = NodeRef::<html::Input>::new();
  let is_empty = RwSignal::new(true);
  let notice = ComposerNotice::new();
  let attach_menu = NodeRef::<html::Div>::new();
  let is_attach_menu_open = RwSignal::new(false);
  let editor_id = format!(
    "composer-{conversation}-{}",
    maybe_thread.map_or_else(String::new, |thread| thread.to_string())
  );
  let suggestions = Suggestions::new(state, i18n, conversation, editor, &editor_id);
  let editor_id = StoredValue::new(editor_id);

  let attachments = Attachments::new(state, i18n, conversation, maybe_thread);

  // Opening a conversation (or a thread) lets the user type at once, with mouse and keyboard only
  // (#722). Once, when the editor is in the page; nothing reactive is tracked.
  let has_tried_focus = StoredValue::new(false);
  Effect::new(move |_| {
    let Some(element) = editor.get() else { return };
    if has_tried_focus.get_value() {
      return;
    }
    has_tried_focus.set_value(true);
    let situation = untrack(|| FocusSituation {
      is_fine_pointer: composer_focus::is_fine_pointer(),
      can_post,
      is_overlay_open: state.overlay.get_untracked() != Overlay::None,
      is_focus_taken: composer_focus::is_focus_taken(),
      is_thread_composer: maybe_thread.is_some(),
      is_thread_open: matches!(state.panel.get_untracked(), SidePanel::Thread { .. }),
    });
    if state.take_opened_draft(conversation, maybe_thread) || composer_focus::should_focus(situation) {
      drop(element.focus());
    }
  });

  let draft = Draft::new(state, conversation, maybe_thread, editor, is_empty);
  let text = ComposerText::new(
    state,
    conversation,
    maybe_thread,
    editor,
    is_empty,
    draft,
    suggestions,
  );

  let composer_key = ComposerKey {
    conversation,
    maybe_thread,
  };
  let sending = Sending::new(state, i18n, composer_key, text, attachments, options, notice);
  // Voice messages (#204).
  let voice_policy = state.read(|backend| backend.voice_message_policy());
  let can_record = voice_policy.enabled && VoiceRecorder::is_supported();
  let voice_max_seconds = voice_policy.max_seconds();
  // A thread panel that closes takes its recording's microphone along; the take stays.
  on_cleanup(move || state.voice.interrupt_for(composer_key, RecordingStop::Left));
  let link_dialog = LinkDialog::new(text);
  let pick_files = move |input: NodeRef<html::Input>| {
    is_attach_menu_open.set(false);
    if let Some(element) = input.get_untracked() {
      let element: &web_sys::HtmlElement = element.unchecked_ref();
      element.click();
    }
  };
  let input = InputHandlers::new(composer_key, text, attachments, sending, link_dialog, notice);
  input.attach_drops();
  let maybe_emoji_anchor = RwSignal::new_local(None::<web_sys::Element>);
  let composer_root = NodeRef::<html::Div>::new();
  notice.close_on_outside_press(composer_root);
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

  view! {
    <div
      class="composer"
      node_ref=composer_root
      class:composer-disabled=!can_post
      // The drop zone around (`FileDrop`) shows where files go; this only accepts the drop.
      on:dragover=move |ev: web_sys::DragEvent| ev.prevent_default()
      on:drop=move |ev| input.on_drop(&ev)
    >
      // The conversation's composer says when the server is away; a thread's beside it doesn't
      // repeat it.
      {maybe_thread.is_none().then(|| view! { <crate::components::connection_note::ComposerConnectionNote /> })}
      <Show
        when=move || can_post
        fallback=move || {
          view! { <p class="composer-readonly">{move || i18n.t(if is_archived { "composer-archived" } else { "composer-readonly" })}</p> }
        }
      >
        <AttachmentChips attachments=attachments />
        <AttachedPictureEditor attachments=attachments />
        {move || {
          attachments.upload_error.get().map(|message| view! { <p class="composer-error" role="alert">{message}</p> })
        }}
        {move || {
          (draft.outside_members.get() > 0).then(|| view! {
            <p class="composer-group-outside" role="status">{i18n.t_count("composer-group-outside", draft.outside_members.get() as usize)}</p>
          })
        }}
        <LargeMentionQuestion sending=sending />
        {move || {
          state
            .reply_target
            .get()
            .filter(|target| target.conversation == conversation)
            .map(|target| {
              view! {
                <div class="reply-banner">
                  {target.maybe_image.and_then(|image| image.maybe_thumbnail).map(|thumbnail| view! { <QuoteThumbnail thumbnail=thumbnail /> })}
                  <span class="grow" translate="no">
                    {i18n.t_with("quote-replying-to", &[("name", &target.author_name)])} " — " {target.excerpt}
                  </span>
                  <button class="icon-btn icon-btn-small" aria-label=move || i18n.t("quote-cancel") title=move || i18n.t("quote-cancel") on:click=move |_| state.reply_target.set(None)>
                    <Icon name=IconName::Close />
                  </button>
                </div>
              }
            })
        }}
        // In the desktop app's own chunk: a browser can't read other sites, so it never shows one.
        {crate::areas::desktop_only(move || crate::areas::composer_link_card(conversation, maybe_thread))}
        {can_record.then(|| {
          let on_send = Callback::new(move |()| sending.send_voice());
          let is_voice_shown = Memo::new(move |_| state.voice.phase_for(composer_key).is_some());
          move || {
            is_voice_shown.get().then(|| {
              lazy_area(Place::Inline, move || crate::areas::voice_bar(composer_key, voice_max_seconds, on_send))
            })
          }
        })}
        <NoticeText notice=notice conversation=conversation />
        <SuggestionList suggestions=suggestions on_accept=Callback::new(move |index| suggestions.accept(index, move || text.after_edit())) />
        <div class="composer-box">
          <Show when=move || text.show_formatting.get() fallback=|| ()>
            <FormatToolbar active=text.active_formats on_action=Callback::new(move |action| input.run_format(action)) />
          </Show>
          <LinkDialogForm dialog=link_dialog error_id=format!("{}-link-error", editor_id.get_value()) />
          <div
            id=editor_id.get_value()
            class="composer-input composer-editor"
            class:is-empty=move || is_empty.get()
            contenteditable="true"
            role="textbox"
            aria-multiline="true"
            // The conversation switch focuses this field: its name says where the user landed (W-13).
            aria-label=move || {
              if conversation_name.with_value(|name| name.is_empty()) {
                i18n.t("composer-label")
              } else {
                placeholder_text()
              }
            }
            aria-autocomplete="list"
            // Only while the list is there: an id that names nothing is invalid ARIA.
            aria-controls=move || suggestions.maybe_list_id()
            aria-activedescendant=move || suggestions.maybe_option_id()
            spellcheck="true"
            translate="no"
            data-placeholder=placeholder_text
            node_ref=editor
            on:keydown=move |ev| input.on_keydown(&ev)
            on:keyup:capture=move |_| input.on_key_released()
            on:compositionend=move |_| input.on_composition_end()
            on:input=move |ev| input.on_input(&ev)
            on:click=move |_| {
              suggestions.refresh();
              text.refresh_formats();
            }
            on:keyup=move |ev| {
              if matches!(ev.key().as_str(), "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End") {
                suggestions.refresh();
                text.refresh_formats();
              }
            }
            on:focus=move |_| text.refresh_formats()
            on:blur=move |_| {
              // Also runs when the focused editor is removed with its view (#378): the composer may
              // already be disposed.
              if let Some(element) = editor.try_get_untracked().flatten() {
                text.save_selection(&element);
              }
            }
            on:paste=move |ev| input.on_paste(&ev)
            data-composer=if maybe_thread.is_some() { "thread" } else { "channel" }
          ></div>
          <div class="composer-toolbar">
            <input type="file" multiple hidden node_ref=file_input on:change=move |_| attachments.take_from(file_input) tabindex="-1" />
            <input type="file" multiple hidden accept="image/*,video/*" node_ref=media_input on:change=move |_| attachments.take_from(media_input) tabindex="-1" />
            <input type="file" hidden accept="image/*" capture="environment" node_ref=camera_input on:change=move |_| attachments.take_from(camera_input) tabindex="-1" />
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
                if let Some(element) = editor.get_untracked() {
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
                        if let Some(element) = editor.get_untracked() {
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
              aria-expanded=move || suggestions.is_command_list_open().to_string()
              prop:disabled=move || CommandButton::of(is_empty.get(), suggestions.is_command_list_open()) == CommandButton::Unavailable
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
            {can_record.then(|| view! { <VoiceButton key=composer_key max_seconds=voice_max_seconds on_send=Callback::new(move |()| sending.send_voice()) /> })}
            <div class="send-group composer-menu-wrap">
              <button
                class="send-btn"
                disabled=move || is_empty.get() && !attachments.has_files()
                aria-label=move || i18n.t("composer-send")
                title=move || i18n.t("composer-send")
                on:click=move |_| {
                  sending.send();
                  // The click left the focus on the button, which the send disables: the next
                  // message goes on typing. Not on touch, where it would pop the keyboard.
                  if !is_touch_primary()
                    && !sending.is_asking_untracked()
                    && let Some(element) = editor.get_untracked()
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
                  can_schedule=Signal::derive(move || !is_empty.get() && !attachments.has_files())
                  maybe_schedule_hint=Signal::derive(move || {
                    if attachments.has_files() {
                      Some(i18n.t("schedule-no-files"))
                    } else if is_empty.get() {
                      Some(i18n.t("schedule-write-first"))
                    } else {
                      None
                    }
                  })
                  on_schedule=Callback::new(move |due_at| sending.schedule(due_at))
                  on_close=Callback::new(move |()| {
                    sending.is_menu_open.set(false);
                    if let Some(element) = editor.get_untracked() {
                      text.restore_selection(&element);
                    }
                  })
                />
              </Show>
            </div>
          </div>
        </div>
        // Slack and Mattermost: a thread reply can also go to the conversation.
        {move || maybe_thread.and_then(|_| options.maybe_channel_name()).map(|name| view! {
          <label class="also-send">
            <input
              type="checkbox"
              prop:checked=move || options.also_send_to_channel.get()
              on:change=move |ev| options.also_send_to_channel.set(event_target_checked(&ev))
            />
            <span>{move || i18n.t_with("composer-also-send", &[("name", &name)])}</span>
          </label>
        })}
      </Show>
    </div>
  }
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
