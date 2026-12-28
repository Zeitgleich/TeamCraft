//! What typing, pasting and dropping do in the composer.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::composer_commands::NoticeEvent;
use crate::components::composer_editor;
use crate::components::composer_toolbar::{FormatAction, format_action_for};
use crate::components::file_drop::{DropContent, DroppedFiles, take_drop, transfer_files};
use crate::composer_focus;
use crate::editor_doc::BlockFormat;
use crate::i18n::{I18n, use_i18n};
use crate::keys::{PASTE_PLAIN, Platform, is_enter};
use crate::markdown;
use crate::model::{ConversationId, MessageKind, ThreadId};
use crate::paste::{
  PasteKind, needs_shell_for_plain_paste, paste_from_shell, paste_plain_from_shell, plain_paste_text,
};
use crate::settings::SendMode;
use crate::share_into::ShareInbox;
use crate::shell_drop::PageFile;
use crate::state::{AppState, use_app_state};
use crate::viewport::is_touch_primary;
use crate::voice_recorder::ComposerKey;

use super::files::Attachments;
use super::link_dialog::LinkDialog;
use super::notice::ComposerNotice;
use super::send::Sending;
use super::text::ComposerText;

/// How many of the newest messages ↑ searches for the user's last one.
const EDIT_LAST_SCAN: usize = 50;
/// The newest messages that are certainly rendered while the feed follows the bottom.
const ON_SCREEN_ROWS: usize = 3;

/// `keyCode` of a key press the input method handles (all browsers report it while composing).
const IME_KEY_CODE: u32 = 229;

/// The handlers of the editor's events.
#[derive(Clone, Copy)]
pub(super) struct InputHandlers {
  state: AppState,
  i18n: I18n,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
  text: ComposerText,
  attachments: Attachments,
  sending: Sending,
  link_dialog: LinkDialog,
  notice: ComposerNotice,
  /// Drops anywhere on the conversation or thread arrive through its drop zone (`FileDrop`). A
  /// composer outside one has its own, for the files the desktop shell reads after a drop.
  drop_zone: DroppedFiles,
  has_just_composed: StoredValue<bool>,
  /// The key press being handled is "paste without formatting"; its `paste` event follows at once.
  is_plain_paste: StoredValue<bool>,
}

impl InputHandlers {
  pub(super) fn new(
    key: ComposerKey,
    text: ComposerText,
    attachments: Attachments,
    sending: Sending,
    link_dialog: LinkDialog,
    notice: ComposerNotice,
  ) -> Self {
    Self {
      state: use_app_state(),
      i18n: use_i18n(),
      conversation: key.conversation,
      maybe_thread: key.maybe_thread,
      text,
      attachments,
      sending,
      link_dialog,
      notice,
      drop_zone: use_context::<DroppedFiles>().unwrap_or_default(),
      has_just_composed: StoredValue::new(false),
      is_plain_paste: StoredValue::new(false),
    }
  }

  /// Takes what is dropped on the conversation around or shared from another app.
  pub(super) fn attach_drops(self) {
    let DroppedFiles(dropped, dropped_in_shell) = self.drop_zone;
    Effect::new(move |_| {
      let files = dropped.get();
      if !files.is_empty() {
        dropped.set(Vec::new());
        self.attachments.add(files);
        self.focus_after_drop();
      }
    });
    Effect::new(move |_| {
      let files = dropped_in_shell.get();
      if !files.is_empty() {
        dropped_in_shell.set(Vec::new());
        self.attachments.add_from_shell(files);
        self.focus_after_drop();
      }
    });
    // What another app shared and the user sent here (`share_into`): it waits in the composer, like
    // anything attached; nothing goes out without the send.
    if self.maybe_thread.is_none()
      && let Some(inbox) = use_context::<ShareInbox>()
    {
      Effect::new(move |_| {
        let Some(element) = self.text.editor.get() else {
          return;
        };
        let Some(share) = inbox.take_picked_for(self.conversation) else {
          return;
        };
        if !share.text.is_empty() {
          drop(element.focus());
          composer_editor::insert_text(&share.text);
          self.text.after_edit();
        }
        self.attachments.add(share.files);
        self.attachments.add_from_shell(share.in_shell);
      });
    }
  }

  pub(super) fn on_keydown(self, ev: &web_sys::KeyboardEvent) {
    let is_plain = PASTE_PLAIN.matches(ev, Platform::current());
    self.is_plain_paste.set_value(is_plain);
    if is_plain && needs_shell_for_plain_paste() {
      ev.prevent_default();
      paste_plain_from_shell(self.state, self.i18n, move |maybe_text| match maybe_text {
        // Without text its files or picture attach, as with a normal paste.
        None => paste_from_shell(self.drop_zone, self.state, self.i18n),
        Some(plain) if self.text.editor.try_get_untracked().flatten().is_some() => {
          self.text.insert_literal(&plain)
        },
        Some(_) => {},
      });
      return;
    }
    // An input method owns the key while composing. WebKit (Safari, the macOS app, iOS) ends the
    // composition before the Enter that confirms it arrives, with `isComposing` already false: that
    // Enter has key code 229, or comes in the same task as `compositionend`. It must not send.
    if ev.is_composing() || ev.key_code() == IME_KEY_CODE {
      return;
    }
    // The keypad's Enter is Enter, with the same modifiers (#2387).
    let key = match is_enter(&ev.key(), &ev.code()) {
      true => "Enter".to_owned(),
      false => ev.key(),
    };
    if self.has_just_composed.get_value() {
      if key == "Enter" {
        ev.prevent_default();
      }
      return;
    }
    if self
      .text
      .suggestions
      .handle_key(ev, &key, move || self.text.after_edit())
    {
      return;
    }
    if let Some(action) = format_action_for(ev) {
      ev.prevent_default();
      self.run_format(action);
      return;
    }
    let has_modifier = ev.shift_key() || ev.alt_key() || ev.ctrl_key() || ev.meta_key();
    if key == "ArrowUp"
      && !has_modifier
      && self.text.is_empty.get_untracked()
      && !self.attachments.has_files_untracked()
      && self.edit_last_message()
    {
      ev.prevent_default();
      return;
    }
    // Esc closes a notice first.
    if key == "Escape" && !has_modifier && self.notice.is_shown_untracked() {
      self.notice.close(NoticeEvent::Escape);
      return;
    }
    // Esc in the empty composer of a conversation marks it read, as in the feed (#321); a reply
    // being quoted is cancelled first.
    if key == "Escape" && !has_modifier && self.maybe_thread.is_none() && self.text.is_empty.get_untracked() {
      if self.state.reply_target.get_untracked().is_some() {
        self.state.reply_target.set(None);
        return;
      }
      self.state.mark_conversation_read(self.conversation);
      return;
    }
    if key == "ArrowDown"
      && !has_modifier
      && let Some(element) = self.text.editor.get_untracked()
      && composer_editor::leave_last_block(&element)
    {
      ev.prevent_default();
      self.text.after_edit();
      return;
    }
    if key == "Backspace"
      && !has_modifier
      && let Some(element) = self.text.editor.get_untracked()
      && composer_editor::leave_block_at_start(&element)
    {
      ev.prevent_default();
      self.text.after_edit();
      return;
    }
    if key == "Tab"
      && !(ev.alt_key() || ev.ctrl_key() || ev.meta_key())
      && let Some(element) = self.text.editor.get_untracked()
      && composer_editor::move_between_cells(&element, ev.shift_key())
    {
      ev.prevent_default();
      self.text.after_edit();
      return;
    }
    if key != "Enter" {
      return;
    }
    ev.prevent_default();
    let modifier = ev.ctrl_key() || ev.meta_key();
    // On touch screens Enter is a newline and the send button sends, as in the phones' messengers.
    let should_send = match self.state.settings.send_mode.get_untracked() {
      _ if is_touch_primary() => modifier,
      SendMode::Enter => !ev.shift_key() && !modifier,
      SendMode::CtrlEnter => modifier,
    };
    // Ctrl/Cmd+Enter in Enter-sends mode would otherwise do nothing; treat it as send as well.
    if should_send || modifier {
      self.sending.send();
    } else if let Some(element) = self.text.editor.get_untracked() {
      composer_editor::new_line(&element);
      self.text.after_edit();
    }
  }

  pub(super) fn on_key_released(self) {
    self.is_plain_paste.set_value(false);
  }

  pub(super) fn on_composition_end(self) {
    self.has_just_composed.set_value(true);
    // Cleared once the task that ended the composition is over.
    set_timeout(
      move || {
        self.has_just_composed.try_set_value(false);
      },
      std::time::Duration::ZERO,
    );
  }

  pub(super) fn on_input(self, ev: &web_sys::Event) {
    if self.text.is_inserting_literal() {
      return;
    }
    let Some(element) = self.text.editor.get_untracked() else {
      return;
    };
    // Another text is another message, also if the same words come back later.
    self.sending.forget_schedule_attempt();
    let editor_element = element.clone();
    let settle = move || {
      self.text.is_empty.set(composer_editor::is_blank(&element));
      if self.notice.is_help_untracked() {
        self
          .notice
          .close(NoticeEvent::Edited(&composer_editor::markdown(&element)));
      }
      self.text.announce_typing();
      self.text.draft.save();
      self.text.suggestions.refresh();
      self.text.refresh_formats();
    };
    // Typed Markdown formats as it's typed; pastes and autocorrect insert text as it is.
    if let Some(input) = ev.dyn_ref::<web_sys::InputEvent>()
      && input.input_type() == "insertText"
      && let Some(typed) = input.data().and_then(|data| data.chars().last())
    {
      // The shortcut runs `execCommand`, which fires `input` synchronously: inside this handler that
      // would enter its own closure again ("closure invoked recursively", #2145). A microtask runs
      // right after the handler returned and before any other event, so no keystroke comes between
      // the typed character and its shortcut, and the nested events reach this handler normally.
      // Scoped to the composer: `settle` looks up context (the `:` suggestions read the app
      // state), which a bare task has none of, and it must not run once the composer is gone
      // (#2226: "expected context of type AppState" while typing as a message arrived).
      leptos::task::spawn_local_scoped_with_cancellation(async move {
        let mut buffer = [0; 4];
        composer_editor::apply_typing_shortcut(&editor_element, typed.encode_utf8(&mut buffer));
        settle();
      });
      return;
    }
    settle();
  }

  /// Pasted images are attached. Rich text is reduced to the subset; a URL pasted over selected text
  /// links it; in a code block everything is plain text.
  pub(super) fn on_paste(self, ev: &web_sys::ClipboardEvent) {
    let Some(data) = ev.clipboard_data() else {
      return;
    };
    ev.prevent_default();
    let files = transfer_files(&data);
    let plain = data.get_data("text/plain").unwrap_or_default();
    let maybe_uri_list = data
      .get_data("text/uri-list")
      .ok()
      .filter(|list| !list.is_empty());
    let maybe_html = data
      .get_data("text/html")
      .ok()
      .filter(|html| !html.is_empty());
    // What the event didn't carry (a screenshot, copied files) the desktop shell reads (#761).
    let kind = PasteKind::classify(
      !files.is_empty(),
      crate::auth::tauri::is_available(),
      maybe_uri_list.as_deref(),
      &plain,
      maybe_html.as_deref(),
    );
    if self.is_plain_paste.get_value()
      && let Some(plain) = plain_paste_text(kind, &plain)
    {
      self.text.insert_literal(&plain);
      return;
    }
    match kind {
      PasteKind::Files => {
        self
          .attachments
          .add(files.into_iter().map(PageFile::from).collect());
        return;
      },
      PasteKind::FromShell => {
        paste_from_shell(self.drop_zone, self.state, self.i18n);
        return;
      },
      PasteKind::Text => {},
    }
    let Some(element) = self.text.editor.get_untracked() else {
      return;
    };
    let url = plain.trim();
    let has_selection = !composer_editor::selected_text().is_empty();
    if composer_editor::block_format(&element) == BlockFormat::CodeBlock {
      self.text.insert_literal(&plain);
      return;
    } else if has_selection && markdown::is_allowed_link(url) {
      composer_editor::insert_link(url, "");
    } else {
      composer_editor::insert_blocks(&composer_editor::pasted_blocks(maybe_html.as_deref(), &plain));
    }
    self.text.after_edit();
    self.text.suggestions.refresh();
  }

  /// Files are attached; dropped text goes in as plain text, never as the HTML that came with it.
  pub(super) fn on_drop(self, ev: &web_sys::DragEvent) {
    // Marks the drop as handled, so the conversation around doesn't attach the files a second time.
    ev.prevent_default();
    let Some(transfer) = ev.data_transfer() else {
      return;
    };
    // Files the webview handed over as addresses only come from the desktop shell, or an error says
    // why not; they are never pasted in as text.
    match take_drop(&transfer, Some(self.drop_zone), self.state, self.i18n) {
      DropContent::Files(files) => {
        self
          .attachments
          .add(files.into_iter().map(PageFile::from).collect());
        self.focus_after_drop();
      },
      DropContent::FromShell | DropContent::Unreadable => {},
      DropContent::NoFiles => {
        if let (Ok(dropped), Some(element)) = (
          transfer.get_data("text/plain"),
          self.text.editor.get_untracked(),
        ) && !dropped.is_empty()
        {
          drop(element.focus());
          self.text.insert_literal(&dropped);
        }
      },
    }
  }

  pub(super) fn run_format(self, action: FormatAction) {
    let Some(element) = self.text.focus() else {
      return;
    };
    match action {
      FormatAction::Inline(style) => composer_editor::toggle_inline(&element, style),
      FormatAction::Block(format) => composer_editor::set_block_format(&element, format),
      FormatAction::Link => {
        self.link_dialog.open();
        return;
      },
      FormatAction::Table => composer_editor::insert_table(&element),
    }
    self.text.after_edit();
  }

  /// ↑ in the empty composer edits the user's newest message here (Slack, Teams, Mattermost).
  fn edit_last_message(self) -> bool {
    let me = self.state.me().id;
    let found = self.state.read(|backend| match self.maybe_thread {
      Some(thread) => backend
        .thread(self.conversation, thread)
        .into_iter()
        .rev()
        .find(|message| {
          message.author == me && message.kind == MessageKind::User && message.maybe_thread.is_some()
        })
        .map(|message| (message.id, None)),
      None => {
        let count = backend.message_count(self.conversation);
        let start = count.saturating_sub(EDIT_LAST_SCAN);
        backend
          .messages(self.conversation, start, count - start)
          .into_iter()
          .enumerate()
          .rev()
          .find(|(_, message)| message.author == me && message.kind == MessageKind::User)
          .map(|(offset, message)| (message.id, Some(start + offset)))
      },
    });
    let Some((message, maybe_index)) = found else {
      return false;
    };
    // The newest rows are on screen while following; older ones are scrolled to so their row exists.
    if let Some(index) = maybe_index
      && self
        .state
        .read(|backend| backend.message_count(self.conversation))
        .saturating_sub(index)
        > ON_SCREEN_ROWS
    {
      self.state.scroll_to_message(self.conversation, message);
    }
    self.state.edit_request.set(Some(message));
    true
  }

  /// A drop leaves the focus where it was (the feed, the sidebar): the composer takes it, so Enter
  /// sends what was just dropped (#2387).
  fn focus_after_drop(self) {
    if composer_focus::is_fine_pointer()
      && let Some(element) = self.text.editor.get_untracked()
    {
      drop(element.focus());
    }
  }
}
