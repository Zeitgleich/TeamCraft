mod buttons;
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

use teamcraft_client_api::voice::RecordingStop;

use crate::areas::{Place, lazy_area};
use crate::components::composer_toolbar::FormatToolbar;
use crate::components::icons::{Icon, IconName};
use crate::components::message_actions::QuoteThumbnail;
use crate::composer_focus::{self, FocusSituation};
use crate::i18n::use_i18n;
use crate::model::{ConversationId, ThreadId};
use crate::state::{Overlay, SidePanel, use_app_state};
use crate::view_part::view_part;
use crate::voice_recorder::{ComposerKey, VoiceRecorder};

use self::buttons::ComposerButtons;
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
  let is_empty = RwSignal::new(true);
  let notice = ComposerNotice::new();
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
  let maybe_voice_max_seconds =
    (voice_policy.enabled && VoiceRecorder::is_supported()).then(|| voice_policy.max_seconds());
  // A thread panel that closes takes its recording's microphone along; the take stays.
  on_cleanup(move || state.voice.interrupt_for(composer_key, RecordingStop::Left));
  let link_dialog = LinkDialog::new(text);
  let input = InputHandlers::new(composer_key, text, attachments, sending, link_dialog, notice);
  input.attach_drops();
  let composer_root = NodeRef::<html::Div>::new();
  notice.close_on_outside_press(composer_root);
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
        {maybe_voice_max_seconds.map(|voice_max_seconds| {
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
        {view_part(move || view! {
          <div class="composer-box">
            <Show when=move || text.show_formatting.get() fallback=|| ()>
              <FormatToolbar active=text.active_formats on_action=Callback::new(move |action| input.run_format(action)) />
            </Show>
            <LinkDialogForm dialog=link_dialog error_id=format!("{}-link-error", editor_id.get_value()) />
            {view_part(move || view! {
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
            })}
            <ComposerButtons composer_key=composer_key text=text attachments=attachments options=options sending=sending maybe_voice_max_seconds=maybe_voice_max_seconds />
          </div>
        })}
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
