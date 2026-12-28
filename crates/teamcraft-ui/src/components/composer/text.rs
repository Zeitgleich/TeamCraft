//! The text being written: the editor, what the toolbar shows of it, and what follows each change.

use leptos::html;
use leptos::prelude::*;

use crate::clock::now_ms;
use crate::components::composer_commands::CommandButton;
use crate::components::composer_editor;
use crate::components::composer_toolbar::ActiveFormats;
use crate::components::typing_indicator::should_notify_typing;
use crate::editor_doc::InlineStyle;
use crate::model::{ConversationId, ThreadId};
use crate::state::AppState;

use super::draft::Draft;
use super::suggestions::Suggestions;

/// Inline styles the toolbar shows a pressed state for.
const INLINE_STYLES: [InlineStyle; 5] = [
  InlineStyle::Bold,
  InlineStyle::Italic,
  InlineStyle::Underline,
  InlineStyle::Strike,
  InlineStyle::Code,
];

/// The composer's editor and what depends on its text.
#[derive(Clone, Copy)]
pub(super) struct ComposerText {
  state: AppState,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
  pub(super) editor: NodeRef<html::Div>,
  pub(super) is_empty: RwSignal<bool>,
  pub(super) draft: Draft,
  pub(super) suggestions: Suggestions,
  pub(super) show_formatting: Memo<bool>,
  pub(super) active_formats: RwSignal<ActiveFormats>,
  /// The editor's selection while a dialog, menu or picker has the focus.
  saved_selection: StoredValue<Option<web_sys::Range>, LocalStorage>,
  is_notes_to_self: bool,
  last_typing_ms: StoredValue<Option<i64>>,
  is_inserting_literal: StoredValue<bool>,
}

impl ComposerText {
  pub(super) fn new(
    state: AppState,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    editor: NodeRef<html::Div>,
    is_empty: RwSignal<bool>,
    draft: Draft,
    suggestions: Suggestions,
  ) -> Self {
    Self {
      state,
      conversation,
      maybe_thread,
      editor,
      is_empty,
      draft,
      suggestions,
      show_formatting: Memo::new(move |_| state.settings.prefs.get().composer.show_formatting),
      active_formats: RwSignal::new(ActiveFormats::default()),
      saved_selection: StoredValue::new_local(None),
      is_notes_to_self: untrack(|| {
        state
          .read(|backend| backend.conversation(conversation))
          .is_some_and(|conv| conv.is_notes_to_self)
      }),
      last_typing_ms: StoredValue::new(None),
      is_inserting_literal: StoredValue::new(false),
    }
  }

  /// What every change of the text by the app does; typing does the same through `on_input`.
  pub(super) fn after_edit(self) {
    if let Some(element) = self.editor.get_untracked() {
      self.is_empty.set(composer_editor::is_blank(&element));
    }
    self.announce_typing();
    self.draft.save();
    self.refresh_formats();
  }

  pub(super) fn clear(self) {
    if let Some(element) = self.editor.get_untracked() {
      composer_editor::clear(&element);
    }
    self.suggestions.close();
    self.is_empty.set(true);
    self.active_formats.set(ActiveFormats::default());
    self.draft.clear();
  }

  /// Whether the editor still holds `body`, as Markdown; `None` once the composer is gone.
  pub(super) fn maybe_holds(self, body: &str) -> Option<bool> {
    let element = self.editor.try_get_untracked().flatten()?;
    Some(composer_editor::markdown(&element) == body)
  }

  /// Puts back the text of a message that was refused.
  pub(super) fn put_back(self, body: &str) {
    let Some(element) = self.editor.try_get_untracked().flatten() else {
      return;
    };
    composer_editor::set_markdown(&element, body);
    if is_focused(&element) {
      composer_editor::place_caret_at_end(&element);
    }
    self.is_empty.set(composer_editor::is_blank(&element));
    self.draft.save();
    self.refresh_formats();
  }

  /// The toolbar's buttons show what applies at the caret, only while the toolbar shows.
  pub(super) fn refresh_formats(self) {
    if !self.show_formatting.get_untracked() {
      return;
    }
    let Some(element) = self.editor.get_untracked() else {
      return;
    };
    let mut formats = ActiveFormats {
      block: composer_editor::block_format(&element),
      is_bold_fixed: composer_editor::is_bold_fixed(&element),
      ..ActiveFormats::default()
    };
    for style in INLINE_STYLES {
      formats.set(style, composer_editor::is_inline_active(&element, style));
    }
    self.active_formats.set(formats);
  }

  /// The others see that the user writes (#733), unless they turned that off (Settings > Privacy);
  /// not in the notes to self, where nobody else is.
  pub(super) fn announce_typing(self) {
    if self.is_notes_to_self
      || !self
        .state
        .settings
        .prefs
        .with_untracked(|prefs| prefs.privacy.share_typing)
    {
      return;
    }
    let now = now_ms();
    if !should_notify_typing(
      self.is_empty.get_untracked(),
      now,
      self.last_typing_ms.get_value(),
    ) {
      return;
    }
    self.last_typing_ms.set_value(Some(now));
    // Changes nothing to read: no revision bump, as for the activity reports.
    self
      .state
      .read(|backend| backend.notify_typing(self.conversation, self.maybe_thread));
  }

  /// Text that goes in exactly as it is (a plain paste, dropped text). `insertText` fires `input` for
  /// each line, which must not run the typed-Markdown shortcuts on it.
  pub(super) fn insert_literal(self, text: &str) {
    self.is_inserting_literal.set_value(true);
    composer_editor::insert_text(text);
    self.is_inserting_literal.set_value(false);
    self.after_edit();
    self.suggestions.refresh();
  }

  pub(super) fn is_inserting_literal(self) -> bool {
    self.is_inserting_literal.get_value()
  }

  /// For toolbar buttons and shortcuts. A button that took the focus gives it back with the
  /// selection.
  pub(super) fn focus(self) -> Option<web_sys::HtmlDivElement> {
    let element = self.editor.get_untracked()?;
    if !is_focused(&element) {
      self.restore_selection(&element);
    }
    Some(element)
  }

  /// `try_*`: also runs when the focused editor is removed with its view (#378).
  pub(super) fn save_selection(self, element: &web_sys::HtmlDivElement) {
    self
      .saved_selection
      .try_set_value(composer_editor::save_selection(element));
  }

  pub(super) fn restore_selection(self, element: &web_sys::HtmlDivElement) {
    self
      .saved_selection
      .with_value(|range| composer_editor::restore_selection(element, range.as_ref()));
  }

  /// The picker takes the focus; the saved selection puts the emoji where the caret was.
  pub(super) fn insert_emoji(self, emoji: &str) {
    let Some(element) = self.editor.get_untracked() else {
      return;
    };
    self.restore_selection(&element);
    composer_editor::insert_text(emoji);
    self.after_edit();
  }

  /// The `@` button types the marker and opens the picker, as typing it would.
  pub(super) fn start_mention(self) {
    let Some(element) = self.focus() else {
      return;
    };
    composer_editor::collapse_to_end();
    let needs_space = composer_editor::caret_text(&element)
      .is_some_and(|caret| caret.before.chars().last().is_some_and(|ch| !ch.is_whitespace()));
    composer_editor::insert_text(if needs_space { " @" } else { "@" });
    self.after_edit();
    self.suggestions.refresh();
  }

  /// The `/` button types the slash, and the suggestion list that opens is the help; pressed again it
  /// closes the list (and takes back its slash).
  pub(super) fn start_command(self) {
    let Some(element) = self.focus() else {
      return;
    };
    match CommandButton::of(
      composer_editor::is_blank(&element),
      self.suggestions.is_command_list_open(),
    ) {
      CommandButton::Open => {
        composer_editor::insert_text("/");
        self.after_edit();
        self.suggestions.refresh();
      },
      CommandButton::Close => {
        self.suggestions.close();
        if composer_editor::markdown(&element).trim() == "/" {
          composer_editor::clear(&element);
          self.after_edit();
        }
      },
      CommandButton::Unavailable => {},
    }
  }
}

fn is_focused(element: &web_sys::HtmlDivElement) -> bool {
  web_sys::window()
    .and_then(|window| window.document())
    .and_then(|document| document.active_element())
    .is_some_and(|active| active == ***element)
}
