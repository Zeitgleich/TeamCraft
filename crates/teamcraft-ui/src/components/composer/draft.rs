//! The stored draft of the text being written: one per conversation and thread, synced across the
//! user's devices.

use leptos::html;
use leptos::prelude::*;

use crate::components::composer_editor;
use crate::model::{ConversationId, ThreadId};
use crate::notifier::group_mention_reach;
use crate::state::AppState;
use crate::tab_handover::PERSIST_DRAFTS_EVENT;

/// How long typing pauses before the draft is stored.
const DRAFT_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(800);

/// The draft of one composer. It is restored once the stored one arrives and stored while the user
/// types. A draft that arrives after the user typed, sent or cleared here is older than the editor
/// (#977).
#[derive(Clone, Copy)]
pub(super) struct Draft {
  state: AppState,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
  editor: NodeRef<html::Div>,
  is_empty: RwSignal<bool>,
  /// People in the mentioned groups the message won't reach because they aren't in the conversation.
  pub(super) outside_members: RwSignal<u32>,
  restore: StoredValue<DraftRestore>,
  save: StoredValue<DraftSave>,
}

/// Whether a stored draft may still fill this composer. The stored draft is restored once, when it
/// arrives; after that, or once the user typed, sent or cleared here, the editor is newer than any
/// draft that arrives later (a slow sync echo, another device), so it never refills (#977).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DraftRestore {
  Waiting,
  Settled,
}

impl DraftRestore {
  /// The draft to put into the editor, if this composer still waits for one.
  fn take(self, maybe_stored: Option<String>) -> Option<String> {
    match self {
      Self::Waiting => maybe_stored.filter(|text| !text.is_empty()),
      Self::Settled => None,
    }
  }
}

/// Whether an edit waits for the typing pause before the draft is stored. Each edit restarts the
/// pause; the timer of an earlier edit then stores nothing. A flush (the composer or the page goes)
/// stores a waiting draft at once and makes its timer a no-op, so one edit is written once (#1220).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DraftSave {
  /// Counts the edits; a timer carries the count of the edit that started it.
  edits: u32,
  is_pending: bool,
}

impl DraftSave {
  /// An edit was made: the draft waits. Returns what the edit's timer hands to [`Self::take_due`].
  fn edit(&mut self) -> u32 {
    self.edits = self.edits.wrapping_add(1);
    self.is_pending = true;
    self.edits
  }

  /// The typing pause after `edit` is over: whether the draft is to be stored now. Not when a later
  /// edit restarted the pause or a flush already stored it.
  fn take_due(&mut self, edit: u32) -> bool {
    let is_due = self.is_pending && self.edits == edit;
    if is_due {
      self.is_pending = false;
    }
    is_due
  }

  /// The composer or the page goes: whether a waiting draft is to be stored now.
  fn take_pending(&mut self) -> bool {
    std::mem::take(&mut self.is_pending)
  }

  /// The editor was cleared and the empty draft stored: nothing waits any more.
  fn settle(&mut self) {
    self.is_pending = false;
  }
}

impl Draft {
  pub(super) fn new(
    state: AppState,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    editor: NodeRef<html::Div>,
    is_empty: RwSignal<bool>,
  ) -> Self {
    let this = Self {
      state,
      conversation,
      maybe_thread,
      editor,
      is_empty,
      outside_members: RwSignal::new(0),
      restore: StoredValue::new(DraftRestore::Waiting),
      save: StoredValue::new(DraftSave::default()),
    };
    this.fill_editor();
    this.store_on_leaving();
    this
  }

  /// The text changed: it is stored once typing pauses.
  pub(super) fn save(self) {
    self.restore.set_value(DraftRestore::Settled);
    let Some(edit) = self.save.try_update_value(DraftSave::edit) else {
      return;
    };
    set_timeout(
      move || {
        // The composer may be gone by then: its cleanup stored the draft, `try_*` skips this.
        if self.save.try_update_value(|save| save.take_due(edit)) == Some(true) {
          self.store_now();
        }
      },
      DRAFT_SAVE_DELAY,
    );
  }

  /// The editor was cleared: the empty draft is stored at once.
  pub(super) fn clear(self) {
    self.outside_members.set(0);
    self.restore.set_value(DraftRestore::Settled);
    self.save.update_value(DraftSave::settle);
    self
      .state
      .write(|backend| backend.set_draft(self.conversation, self.maybe_thread, ""));
  }

  fn fill_editor(self) {
    // Once per editor: the editing commands make the browser lay out the page, so not on every change
    // of the backend (#1050, each page of messages scrolled to was one).
    Effect::new(move |_| {
      if self.editor.get().is_some() {
        composer_editor::prepare();
      }
    });
    Effect::new(move |_| {
      let stored = self
        .state
        .read(|backend| backend.draft(self.conversation, self.maybe_thread));
      if self.restore.get_value() == DraftRestore::Settled {
        return;
      }
      let Some(element) = self.editor.get() else { return };
      if let Some(text) = self.restore.get_value().take(stored) {
        self.restore.set_value(DraftRestore::Settled);
        if composer_editor::is_blank(&element) {
          composer_editor::set_markdown(&element, &text);
          self.is_empty.set(composer_editor::is_blank(&element));
          // A preview lost to a restart, or of a draft from another device, is made now.
          untrack(|| {
            self
              .state
              .write(|backend| backend.update_composer_link(self.conversation, self.maybe_thread, &text))
          });
        }
      }
    });
  }

  /// A draft still waiting for the typing pause is stored now when the page goes (hidden, closed,
  /// another tab takes over, #744) or this composer does (another conversation, the thread closes),
  /// or the last words typed would be lost (#1220). Nothing is written when nothing waits.
  fn store_on_leaving(self) {
    let on_persist = window_event_listener_untyped(PERSIST_DRAFTS_EVENT, move |_| self.flush());
    on_cleanup(move || {
      on_persist.remove();
      self.flush();
    });
  }

  fn flush(self) {
    if self.save.try_update_value(DraftSave::take_pending) == Some(true) {
      self.store_now();
    }
  }

  /// Reads the whole draft, so only after typing pauses.
  fn store_now(self) {
    let text = self
      .editor
      .try_get_untracked()
      .flatten()
      .map(|element| composer_editor::markdown(&element))
      .unwrap_or_default();
    self.state.try_write(|backend| {
      backend.set_draft(self.conversation, self.maybe_thread, &text);
      // The pause in typing is the preview's debounce too (#2073).
      backend.update_composer_link(self.conversation, self.maybe_thread, &text);
    });
    if text.contains('@') {
      if let Some(groups) = self
        .state
        .try_read(|backend| backend.mentionable_groups(self.conversation))
      {
        self
          .outside_members
          .try_set(group_mention_reach(&text, &groups).outside_count);
      }
    } else {
      self.outside_members.try_set(0);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  mod draft_restore {
    use super::*;

    #[test]
    fn the_stored_draft_fills_a_fresh_composer_once_it_arrives() {
      assert_eq!(DraftRestore::Waiting.take(None), None, "not synced yet");
      assert_eq!(DraftRestore::Waiting.take(Some(String::new())), None);
      assert_eq!(
        DraftRestore::Waiting.take(Some("half a thought".into())),
        Some("half a thought".into())
      );
    }

    #[test]
    fn a_late_draft_never_refills_a_settled_composer() {
      // #977: the user typed (the draft was stored), then sent or deleted the text, and only then
      // the slow echo of the stored draft arrives. Typing, clearing and a restore all settle the
      // composer; a draft from another device does not overwrite the editor either.
      assert_eq!(DraftRestore::Settled.take(Some("sent already".into())), None);
      assert_eq!(DraftRestore::Settled.take(None), None);
    }
  }

  mod draft_save {
    use super::*;

    #[test]
    fn leaving_within_the_typing_pause_stores_the_text() {
      // #1220: typed, then another conversation opened before the pause was over.
      let mut save = DraftSave::default();
      let edit = save.edit();
      assert!(save.take_pending(), "the flush stores the waiting draft");
      assert!(
        !save.take_due(edit),
        "its timer, if it still fires, writes nothing more"
      );
    }

    #[test]
    fn nothing_is_written_when_nothing_waits() {
      let mut save = DraftSave::default();
      assert!(!save.take_pending(), "never typed");
      let edit = save.edit();
      assert!(save.take_due(edit), "the pause stores the draft");
      assert!(!save.take_pending(), "already stored: leaving writes nothing");
      save.edit();
      save.settle();
      assert!(!save.take_pending(), "cleared and stored empty");
    }

    #[test]
    fn only_the_last_edit_s_pause_stores() {
      let mut save = DraftSave::default();
      let first = save.edit();
      let second = save.edit();
      assert!(!save.take_due(first), "a later edit restarted the pause");
      assert!(save.take_due(second));
      assert!(!save.take_due(second), "stored once");
    }
  }
}
