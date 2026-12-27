//! Editing a page of the notes on the phones, and its version history (issue #2361, e2ee.md §4.11):
//! the same editor desktop and web run (`teamcraft_client_api::canvas::PageEditor`), so a phone
//! edits a page by the same rules, sends its edits the same way and makes the same versions.
//!
//! The app holds a [`CanvasPageEditor`] while it shows a page and hands it every edit
//! ([`TeamCraft::canvas_edit`]): typing in a block, Enter, Backspace at a block's start, formatting
//! and links, a block's kind or check mark, adding, moving and removing blocks, undo and redo, restoring a version. The
//! edit applies at once and the answer is the page with it. The edits of a burst of typing go out
//! together: the app calls [`TeamCraft::flush_canvas_edits`] once typing paused
//! ([`CanvasEditOutcome::flush_after_ms`]), when it leaves the page and when it goes to the
//! background; an edit that waited longer than the editor allows goes out with the next one.
//!
//! The editors live on the actions' read thread ([`CanvasEditors`]): the document's undo log isn't
//! `Send`, and every edit is an action there anyway. The app's object only names its editor; it
//! says when it is done with it ([`TeamCraft::close_canvas_editor`]), and the thread keeps at most
//! [`MAX_EDITORS`], sending the waiting edits of one it lets go.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use teamcraft_client_api::backend::ChatBackend as _;
use teamcraft_client_api::canvas::{
  Block, BlockKind, COMPACT_ABOVE, CanvasDoc, CanvasState, CanvasVersion, FLUSH_IDLE_MS, Focus, InlineMark,
  Outgoing, PageEditor, Typed, compaction, page_at, page_link, shift_caret, versions,
};
use teamcraft_client_api::model::OlderHistory;
use teamcraft_client_api::remote::ChatAction;
use teamcraft_core::clock::{Clock as _, SystemClock};
use teamcraft_proto::{Base64Bytes, CanvasPageId, ConversationId, UserId};
use tracing::warn;

use crate::TeamCraft;
use crate::canvas::{
  CanvasBlockItem, CanvasBlockKind, CanvasPageItem, CanvasRunItem, block_items, may_edit, page_key,
  read_page_of,
};
use crate::engine::parse_id;
use crate::error::TeamCraftError;
use crate::reads::Reads;

/// Editors the actions' thread keeps at most: the app edits one page at a time and closes it when
/// it leaves; beyond (an app that didn't), the least recently used one goes, its edits sent.
const MAX_EDITORS: usize = 8;

/// The next editor's number.
static NEXT_EDITOR: AtomicU64 = AtomicU64::new(1);

/// A page of the notes the phone shows and edits. One per page shown; the app closes it when it
/// leaves the page ([`TeamCraft::close_canvas_editor`]). The editor itself (the page as it has it,
/// the own edits not sent yet, the undo of its edits) is on the actions' thread.
#[derive(uniffi::Object)]
pub struct CanvasPageEditor {
  id: u64,
  conversation: ConversationId,
  maybe_page: Option<CanvasPageId>,
}

/// The phone's editors on the actions' thread, the most recently used last.
#[derive(Default)]
pub(crate) struct CanvasEditors {
  entries: Vec<(Arc<CanvasPageEditor>, PageEditor)>,
}

/// The member a picked mention names.
#[derive(Debug)]
struct Mentioned {
  id: UserId,
  name: String,
}

/// One edit the app makes on the page.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum CanvasEdit {
  /// Typing in a block: its text was `base` when the app last took it from the page, it is `text`
  /// now. What another member typed in the block meanwhile stays. Deleting a part of a mention takes
  /// all of it. "# ", "- ", "1. ", "> " or "[] "
  /// at the start of a paragraph choose its kind. What was typed gets the formatting in `marks`,
  /// picked at the caret before; without any it goes on in the formatting before it.
  Type {
    block_id: String,
    base: String,
    text: String,
    marks: Vec<CanvasMarkChange>,
  },
  /// Enter at `caret` (UTF-16 units) of `text`, the block's text without the line break: the text
  /// after it becomes a new block of the same list (a paragraph after anything else); in an empty
  /// list item it ends the list. A code block keeps the line break: the app sends it as typing.
  Enter {
    block_id: String,
    base: String,
    text: String,
    caret: u32,
  },
  /// The user picked a member in the mention picker: a mention of `user_id` goes in place of `start`
  /// to `caret` (UTF-16 units) of `text`, the `@` and what was typed after it, and notifies them with
  /// the next edits. Only for another member of the conversation, and not in code; else nothing
  /// changes.
  Mention {
    block_id: String,
    base: String,
    text: String,
    start: u32,
    caret: u32,
    user_id: String,
  },
  /// A formatting button with `start..end` (UTF-16 units) of `text` selected: on where a part lacks
  /// it, else off. With only a caret the app keeps the choice for what is typed next (`marks` of
  /// [`Self::Type`]). Code has no formatting.
  ToggleMark {
    block_id: String,
    base: String,
    text: String,
    start: u32,
    end: u32,
    mark: CanvasInlineMark,
  },
  /// Links `start..end` (UTF-16 units) of `text` to `url` ([`canvas_link_address`]). With only a
  /// caret `label` goes in there as the link's text; without one the link the caret stands in gets
  /// the new address, or the address itself goes in. Nothing changes for another address.
  SetLink {
    block_id: String,
    base: String,
    text: String,
    start: u32,
    end: u32,
    url: String,
    label: String,
  },
  /// Takes the link away from `start..end` (UTF-16 units) of `text`, or all of the link a caret
  /// stands in.
  RemoveLink {
    block_id: String,
    base: String,
    text: String,
    start: u32,
    end: u32,
  },
  /// Backspace at a block's start: a list item or heading becomes a paragraph, a paragraph joins
  /// the block above.
  BackspaceAtStart {
    block_id: String,
  },
  /// A new empty block after `maybe_after_id` (at the top without one), the caret in it.
  AddBlock {
    maybe_after_id: Option<String>,
    kind: CanvasBlockKind,
  },
  SetKind {
    block_id: String,
    kind: CanvasBlockKind,
  },
  SetChecked {
    block_id: String,
    is_checked: bool,
  },
  Remove {
    block_id: String,
  },
  MoveUp {
    block_id: String,
  },
  MoveDown {
    block_id: String,
  },
  /// Takes back this editor's last edit (only its own: others' typing stays).
  Undo,
  Redo,
  /// Makes the page `version` again, as one edit on top: typing elsewhere meanwhile survives.
  Restore {
    version: CanvasVersionKey,
  },
}

/// A formatting a stretch of a block's text has or hasn't.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum CanvasInlineMark {
  Bold,
  Italic,
  Strike,
  Code,
}

/// A formatting picked for the text typed next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CanvasMarkChange {
  pub mark: CanvasInlineMark,
  pub is_on: bool,
}

/// The formatting at a selection: what the buttons show as on.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CanvasFormatItem {
  pub marks: Vec<CanvasInlineMark>,
  /// The address of the link there.
  pub maybe_link: Option<String>,
}

/// The page after an edit, and what the app does next.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CanvasEditOutcome {
  pub page: CanvasPageItem,
  /// Where the caret goes: the block and the place in its text (UTF-16 units); `None` keeps it.
  pub maybe_focus: Option<CanvasFocusItem>,
  pub can_undo: bool,
  pub can_redo: bool,
  /// Edits wait to go out: the app calls [`TeamCraft::flush_canvas_edits`] this long after the
  /// last edit unless another one comes first; `None` when nothing waits.
  pub flush_after_ms: Option<u32>,
}

/// Where the caret goes after an edit.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CanvasFocusItem {
  pub block_id: String,
  pub caret: u32,
}

/// A version of a page in its history: who made it and the stretch of time of its edits.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CanvasVersionItem {
  pub key: CanvasVersionKey,
  /// Empty for a member this device doesn't know: the app shows "Someone".
  pub display_name: String,
}

/// Names a version for [`TeamCraft::canvas_version_page`] and [`CanvasEdit::Restore`]: who made it
/// and when, which stays the same while newer versions are added on top.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CanvasVersionKey {
  pub user_id: String,
  /// The first and last edit of the version, in milliseconds since the epoch (the server's time).
  pub from_ms: i64,
  pub until_ms: i64,
}

#[uniffi::export]
impl CanvasPageEditor {
  /// An editor of a page of the notes of a conversation: the first page (`maybe_page_id` `None`)
  /// or a further one.
  #[uniffi::constructor]
  pub fn new(conversation_id: String, maybe_page_id: Option<String>) -> Result<Arc<Self>, TeamCraftError> {
    let (conversation, maybe_page) = page_key(&conversation_id, maybe_page_id.as_deref())?;
    Ok(Arc::new(Self {
      id: NEXT_EDITOR.fetch_add(1, Ordering::Relaxed),
      conversation,
      maybe_page,
    }))
  }
}

#[uniffi::export]
impl TeamCraft {
  /// The page the editor shows, with its own edits not sent yet: what the app reads on every
  /// change of the conversation while it edits.
  pub async fn canvas_editor_page(
    &self,
    editor: Arc<CanvasPageEditor>,
  ) -> Result<CanvasPageItem, TeamCraftError> {
    self
      .act_locally(move |reads| {
        CanvasPageEditor::with_editor(&editor, reads, |reads, page| editor.page(reads, page))
      })
      .await
  }

  /// Makes `edit` on the editor's page, and sends the waiting edits when the first of them waited
  /// long enough. Where the user may not edit, nothing changes and the page says so (`can_edit`).
  pub async fn canvas_edit(
    &self,
    editor: Arc<CanvasPageEditor>,
    edit: CanvasEdit,
  ) -> Result<CanvasEditOutcome, TeamCraftError> {
    self
      .act_locally(move |reads| {
        CanvasPageEditor::with_editor(&editor, reads, |reads, page| editor.edit(reads, page, edit))
      })
      .await
  }

  /// Sends the edits waiting in the editor: typing paused, or the app leaves the page or goes to
  /// the background. Hands the core the merge of a long list as well.
  pub async fn flush_canvas_edits(&self, editor: Arc<CanvasPageEditor>) -> Result<(), TeamCraftError> {
    self
      .act_locally(move |reads| {
        CanvasPageEditor::with_editor(&editor, reads, |reads, page| editor.flush(reads, page))
      })
      .await
  }

  /// The app is done with the editor (left the page): its waiting edits go out and it is let go.
  pub async fn close_canvas_editor(&self, editor: Arc<CanvasPageEditor>) -> Result<(), TeamCraftError> {
    self
      .act_locally(move |reads| match reads.canvas_editors.take(&editor) {
        Some(mut page) => editor.flush(reads, &mut page),
        None => Ok(()),
      })
      .await
  }

  /// The versions of a page as this device holds them, newest first (e2ee.md §4.11, "Version
  /// history"): one per author and stretch of editing.
  pub async fn canvas_versions(
    &self,
    conversation_id: String,
    maybe_page_id: Option<String>,
  ) -> Result<Vec<CanvasVersionItem>, TeamCraftError> {
    self
      .read(move |reads| {
        let (conversation, maybe_page) = page_key(&conversation_id, maybe_page_id.as_deref())?;
        let backend = reads.backend()?;
        let stored = backend.canvas(conversation, maybe_page.as_ref());
        let found = versions(&stored).map_err(|error| TeamCraftError::Core(error.to_string()))?;
        Ok(
          found
            .iter()
            .map(|version| CanvasVersionItem {
              key: CanvasVersionKey::of(version),
              display_name: backend
                .user(version.by)
                .map(|user| user.display_name)
                .unwrap_or_default(),
            })
            .collect(),
        )
      })
      .await
  }

  /// The page as it was at `version`, read-only; `None` when this device no longer has that
  /// version (folded into a later one).
  pub async fn canvas_version_page(
    &self,
    conversation_id: String,
    maybe_page_id: Option<String>,
    version: CanvasVersionKey,
  ) -> Result<Option<Vec<CanvasBlockItem>>, TeamCraftError> {
    self
      .read(move |reads| {
        let (conversation, maybe_page) = page_key(&conversation_id, maybe_page_id.as_deref())?;
        let stored = reads.backend()?.canvas(conversation, maybe_page.as_ref());
        let Some(found) = version.find(&stored)? else {
          return Ok(None);
        };
        let blocks = page_at(&stored, &found).map_err(|error| TeamCraftError::Core(error.to_string()))?;
        Ok(Some(block_items(&blocks)))
      })
      .await
  }
}

/// Where a caret at `caret` (UTF-16 units) stands once a block's text changed from `old` to `new`
/// under it (another member typed): it moves with the text before it. A cheap, pure calculation.
#[uniffi::export]
pub fn canvas_caret_after(old: String, new: String, caret: u32) -> u32 {
  shift_caret(&old, &new, caret)
}

/// The formatting `start..end` (UTF-16 units) of `text` has throughout, or that typing at a caret
/// would get, and the link there. `runs` is the block's text as the page has it, which follows the
/// field's `text` a moment later. A cheap, pure calculation.
#[uniffi::export]
pub fn canvas_format_at(runs: Vec<CanvasRunItem>, text: String, start: u32, end: u32) -> CanvasFormatItem {
  let block = CanvasRunItem::block_of(&runs);
  let start = shift_caret(&text, &block.text, start);
  let end = shift_caret(&text, &block.text, end).max(start);
  CanvasFormatItem {
    marks: InlineMark::ALL
      .into_iter()
      .filter(|mark| block.has_mark(start, end, *mark))
      .map(CanvasInlineMark::from)
      .collect(),
    maybe_link: block.link_in(start, end).map(|link| link.url.to_owned()),
  }
}

/// The address a user typed for a link as the page stores it (`example.com` means
/// `https://example.com`); `None` when a page may not link there. A cheap, pure calculation.
#[uniffi::export]
pub fn canvas_link_address(typed: String) -> Option<String> {
  page_link(&typed)
}

impl CanvasPageEditor {
  /// Runs `job` with this editor, made when the thread has none (first use, or let go).
  fn with_editor<R>(
    self: &Arc<Self>,
    reads: &mut Reads,
    job: impl FnOnce(&mut Reads, &mut PageEditor) -> Result<R, TeamCraftError>,
  ) -> Result<R, TeamCraftError> {
    let mut page = reads
      .canvas_editors
      .take(self)
      .unwrap_or_else(|| new_editor(self.maybe_page.as_ref()));
    let result = job(reads, &mut page);
    if let Some((evicted, mut its_page)) = reads.canvas_editors.put(Arc::clone(self), page) {
      warn!(conversation_id = %evicted.conversation, "a page editor the app didn't close was let go");
      evicted.flush(reads, &mut its_page)?;
    }
    result
  }

  fn page(&self, reads: &Reads, editor: &mut PageEditor) -> Result<CanvasPageItem, TeamCraftError> {
    let maybe_page_id = self.maybe_page.as_ref().map(ToString::to_string);
    let mut item = read_page_of(reads, self.conversation, maybe_page_id.as_deref(), Some(editor))?;
    // A page that fell back to the first one isn't this editor's: the app opens an editor for it.
    item.can_edit =
      !item.is_unreadable && item.maybe_page_id == maybe_page_id && may_edit(reads, self.conversation)?;
    Ok(item)
  }

  fn edit(
    &self,
    reads: &mut Reads,
    editor: &mut PageEditor,
    edit: CanvasEdit,
  ) -> Result<CanvasEditOutcome, TeamCraftError> {
    let page = self.page(reads, editor)?;
    if !page.can_edit {
      return Ok(outcome(editor, page, None));
    }
    let maybe_target = match &edit {
      CanvasEdit::Restore { version } => {
        let stored = reads
          .backend()?
          .canvas(self.conversation, self.maybe_page.as_ref());
        match version.find(&stored)? {
          Some(found) => {
            Some(page_at(&stored, &found).map_err(|error| TeamCraftError::Core(error.to_string()))?)
          },
          None => return Ok(outcome(editor, page, None)),
        }
      },
      _ => None,
    };
    let maybe_mentioned = match &edit {
      CanvasEdit::Mention {
        block_id, user_id, ..
      } => {
        let Some(user) = self.mentionable(reads, &page, block_id, user_id)? else {
          return Ok(outcome(editor, page, None));
        };
        editor.pick_mention(user.id, block_id);
        Some(user)
      },
      _ => None,
    };
    let now_ms = SystemClock.now_ms();
    let mut maybe_focus = None;
    editor.edit(now_ms, |doc| {
      let typed = apply(doc, edit, maybe_target.as_deref(), maybe_mentioned.as_ref());
      maybe_focus = typed.maybe_focus;
      typed.updates
    });
    if editor.has_waited_enough(now_ms) {
      self.flush(reads, editor)?;
    }
    let page = self.page(reads, editor)?;
    Ok(outcome(editor, page, maybe_focus))
  }

  /// The member the app may mention in a block: another member of the conversation, whatever the app
  /// asked for, and only where text is formatted.
  fn mentionable(
    &self,
    reads: &Reads,
    page: &CanvasPageItem,
    block_id: &str,
    user_id: &str,
  ) -> Result<Option<Mentioned>, TeamCraftError> {
    let user: UserId = parse_id(user_id)?;
    let takes_mentions = page.blocks.iter().any(|block| {
      block.id == block_id && !matches!(block.kind, CanvasBlockKind::Code | CanvasBlockKind::File)
    });
    let backend = reads.backend()?;
    let is_other_member = user != backend.me().id
      && backend
        .conversation(self.conversation)
        .is_some_and(|found| found.member_ids.contains(&user));
    if !takes_mentions || !is_other_member {
      return Ok(None);
    }
    Ok(
      backend
        .user(user)
        .filter(|found| !found.is_deactivated)
        .map(|found| Mentioned {
          id: user,
          name: found.display_name,
        }),
    )
  }

  /// Hands the waiting edits to the core, and the merge of a long list with the history of what
  /// it merged.
  fn flush(&self, reads: &mut Reads, editor: &mut PageEditor) -> Result<(), TeamCraftError> {
    let backend = reads.backend()?;
    let stored = backend.canvas(self.conversation, self.maybe_page.as_ref());
    let holds_history = backend.older_history(self.conversation) == OlderHistory::Complete;
    editor.sync_if_changed(&stored);
    if let Some(Outgoing {
      update,
      is_snapshot,
      mentions,
    }) = editor.outgoing(&stored, holds_history)
    {
      reads.apply_action(ChatAction::EditCanvas {
        conversation: self.conversation,
        maybe_page: self.maybe_page.clone(),
        update: Base64Bytes::new(update),
        is_snapshot,
        mentions,
      })?;
    }
    self.compact_if_long(reads)
  }

  fn compact_if_long(&self, reads: &mut Reads) -> Result<(), TeamCraftError> {
    let stored = reads
      .backend()?
      .canvas(self.conversation, self.maybe_page.as_ref());
    if stored.updates.len() <= COMPACT_ABOVE {
      return Ok(());
    }
    let (merged, history) = match compaction(&stored) {
      Ok(compacted) => compacted,
      Err(error) => {
        warn!(%error, "the page's updates could not be merged");
        return Ok(());
      },
    };
    reads.apply_action(ChatAction::CompactCanvas {
      conversation: self.conversation,
      maybe_page: stored.maybe_page,
      revision: stored.revision,
      merged: Base64Bytes::new(merged),
      history,
    })
  }
}

impl CanvasEditors {
  /// Takes the app's editor out while it is used.
  fn take(&mut self, editor: &CanvasPageEditor) -> Option<PageEditor> {
    let index = self.entries.iter().position(|(entry, _)| entry.id == editor.id)?;
    Some(self.entries.remove(index).1)
  }

  /// Keeps the app's editor as the most recently used; the one let go beyond [`MAX_EDITORS`].
  fn put(
    &mut self,
    editor: Arc<CanvasPageEditor>,
    page: PageEditor,
  ) -> Option<(Arc<CanvasPageEditor>, PageEditor)> {
    self.entries.push((editor, page));
    (self.entries.len() > MAX_EDITORS).then(|| self.entries.remove(0))
  }
}

fn new_editor(maybe_page: Option<&CanvasPageId>) -> PageEditor {
  let mut editor = PageEditor::new(maybe_page);
  editor
    .page
    .enable_undo(|| u64::try_from(SystemClock.now_ms()).unwrap_or_default());
  editor
}

fn outcome(editor: &PageEditor, page: CanvasPageItem, maybe_focus: Option<Focus>) -> CanvasEditOutcome {
  CanvasEditOutcome {
    page,
    maybe_focus: maybe_focus.map(|focus| CanvasFocusItem {
      block_id: focus.block,
      caret: focus.caret,
    }),
    can_undo: editor.page.can_undo(),
    can_redo: editor.page.can_redo(),
    flush_after_ms: editor.unsent_since_ms().map(|_| FLUSH_IDLE_MS),
  }
}

/// Makes `edit` on the page; `maybe_target`, the blocks of the version a restore names;
/// `maybe_mentioned`, the member a mention names.
fn apply(
  doc: &mut CanvasDoc,
  edit: CanvasEdit,
  maybe_target: Option<&[Block]>,
  maybe_mentioned: Option<&Mentioned>,
) -> Typed {
  let only = |maybe_update: Option<Vec<u8>>| Typed {
    updates: maybe_update.into_iter().collect(),
    maybe_focus: None,
  };
  match edit {
    CanvasEdit::Type {
      block_id,
      base,
      text,
      marks,
    } => match doc.apply_prefix(&block_id, &text) {
      Some(updates) => Typed {
        updates,
        maybe_focus: Some(Focus {
          block: block_id,
          caret: 0,
        }),
      },
      None => {
        let old = text_of(doc, &block_id);
        let typed = doc.type_onto(&block_id, &base, &text);
        let marks: Vec<_> = marks
          .iter()
          .map(|change| (change.mark.into(), change.is_on))
          .collect();
        let updates = doc.mark_typed(&block_id, &old, &marks);
        after(
          typed,
          Typed {
            updates,
            maybe_focus: None,
          },
        )
      },
    },
    CanvasEdit::Enter {
      block_id,
      base,
      text,
      caret,
    } => {
      let typed = doc.type_onto(&block_id, &base, &text);
      let caret = place_in(doc, &block_id, &text, caret);
      after(typed, doc.enter(&block_id, caret, caret))
    },
    CanvasEdit::Mention {
      block_id,
      base,
      text,
      start,
      caret,
      user_id: _,
    } => {
      let Some(user) = maybe_mentioned else {
        return Typed::default();
      };
      let typed = doc.type_onto(&block_id, &base, &text);
      let start = place_in(doc, &block_id, &text, start);
      let end = place_in(doc, &block_id, &text, caret);
      after(typed, doc.mention(&block_id, start, end, user.id, &user.name))
    },
    CanvasEdit::ToggleMark {
      block_id,
      base,
      text,
      start,
      end,
      mark,
    } => {
      let typed = doc.type_onto(&block_id, &base, &text);
      let start = place_in(doc, &block_id, &text, start);
      let end = place_in(doc, &block_id, &text, end);
      let maybe_update = has_formatting(doc, &block_id)
        .then(|| doc.toggle_mark(&block_id, start, end, mark.into()))
        .flatten();
      after(typed, only(maybe_update))
    },
    CanvasEdit::SetLink {
      block_id,
      base,
      text,
      start,
      end,
      url,
      label,
    } => {
      let typed = doc.type_onto(&block_id, &base, &text);
      let start = place_in(doc, &block_id, &text, start);
      let end = place_in(doc, &block_id, &text, end);
      after(typed, doc.apply_link(&block_id, start, end, &url, &label))
    },
    CanvasEdit::RemoveLink {
      block_id,
      base,
      text,
      start,
      end,
    } => {
      let typed = doc.type_onto(&block_id, &base, &text);
      let start = place_in(doc, &block_id, &text, start);
      let end = place_in(doc, &block_id, &text, end);
      after(typed, only(doc.remove_link(&block_id, start, end)))
    },
    CanvasEdit::BackspaceAtStart { block_id } => doc.backspace_at_start(&block_id).unwrap_or_default(),
    CanvasEdit::AddBlock { maybe_after_id, kind } => {
      let kind = typed_kind(kind);
      let (id, update) = doc.insert_block(maybe_after_id.as_deref(), kind, "");
      Typed {
        updates: vec![update],
        maybe_focus: Some(Focus { block: id, caret: 0 }),
      }
    },
    CanvasEdit::SetKind { block_id, kind } => only(doc.set_kind(&block_id, typed_kind(kind))),
    CanvasEdit::SetChecked { block_id, is_checked } => only(doc.set_checked(&block_id, is_checked)),
    CanvasEdit::Remove { block_id } => only(doc.remove_block(&block_id)),
    CanvasEdit::MoveUp { block_id } => only(move_by(doc, &block_id, -1)),
    CanvasEdit::MoveDown { block_id } => only(move_by(doc, &block_id, 1)),
    CanvasEdit::Undo => only(doc.undo()),
    CanvasEdit::Redo => only(doc.redo()),
    CanvasEdit::Restore { .. } => only(maybe_target.and_then(|target| doc.restore(target))),
  }
}

/// Where a place (UTF-16 units) of the app's `text` is in the block as it is: another member may have
/// typed in it meanwhile.
fn place_in(doc: &CanvasDoc, id: &str, text: &str, place: u32) -> u32 {
  doc
    .blocks()
    .iter()
    .find(|block| block.id == id)
    .map_or(place, |block| shift_caret(text, &block.text, place))
}

fn text_of(doc: &CanvasDoc, id: &str) -> String {
  doc
    .blocks()
    .into_iter()
    .find(|block| block.id == id)
    .map(|block| block.text)
    .unwrap_or_default()
}

/// Whether a block's text takes formatting: code doesn't.
fn has_formatting(doc: &CanvasDoc, id: &str) -> bool {
  doc
    .blocks()
    .iter()
    .any(|block| block.id == id && !block.kind.is_code())
}

/// A typing rule's edit with the typing before it.
fn after(maybe_typing: Option<Vec<u8>>, rule: Typed) -> Typed {
  Typed {
    updates: maybe_typing.into_iter().chain(rule.updates).collect(),
    maybe_focus: rule.maybe_focus,
  }
}

/// A kind the app may give a block it types into: a file block is made from a file, never chosen.
fn typed_kind(kind: CanvasBlockKind) -> BlockKind {
  match kind {
    CanvasBlockKind::File => BlockKind::Paragraph,
    other => BlockKind::from(other),
  }
}

/// Moves a block one place up (`-1`) or down (`1`), as the desktop editor's Ctrl+Shift+arrows do.
fn move_by(doc: &mut CanvasDoc, id: &str, step: isize) -> Option<Vec<u8>> {
  let blocks = doc.blocks();
  let index = blocks.iter().position(|block| block.id == id)?;
  let maybe_after = if step < 0 {
    // Up: after the block two above, or to the top.
    match index.checked_sub(2) {
      Some(above) => Some(blocks[above].id.clone()),
      None if index == 1 => None,
      None => return None,
    }
  } else {
    Some(blocks.get(index + 1)?.id.clone())
  };
  doc.move_block(id, maybe_after.as_deref())
}

impl CanvasVersionKey {
  fn of(version: &CanvasVersion) -> Self {
    Self {
      user_id: version.by.to_string(),
      from_ms: version.from_ms,
      until_ms: version.until_ms,
    }
  }

  /// The version of `stored` this names, if this device still has it.
  fn find(&self, stored: &CanvasState) -> Result<Option<CanvasVersion>, TeamCraftError> {
    let by: UserId = parse_id(&self.user_id)?;
    let found = versions(stored).map_err(|error| TeamCraftError::Core(error.to_string()))?;
    Ok(found.into_iter().find(|version| {
      version.by == by && version.from_ms == self.from_ms && version.until_ms == self.until_ms
    }))
  }
}

impl From<CanvasInlineMark> for InlineMark {
  fn from(mark: CanvasInlineMark) -> Self {
    match mark {
      CanvasInlineMark::Bold => Self::Bold,
      CanvasInlineMark::Italic => Self::Italic,
      CanvasInlineMark::Strike => Self::Strike,
      CanvasInlineMark::Code => Self::Code,
    }
  }
}

impl From<InlineMark> for CanvasInlineMark {
  fn from(mark: InlineMark) -> Self {
    match mark {
      InlineMark::Bold => Self::Bold,
      InlineMark::Italic => Self::Italic,
      InlineMark::Strike => Self::Strike,
      InlineMark::Code => Self::Code,
    }
  }
}

impl From<CanvasBlockKind> for BlockKind {
  fn from(kind: CanvasBlockKind) -> Self {
    match kind {
      CanvasBlockKind::Paragraph => Self::Paragraph,
      CanvasBlockKind::Heading => Self::Heading,
      CanvasBlockKind::Heading2 => Self::Heading2,
      CanvasBlockKind::Heading3 => Self::Heading3,
      CanvasBlockKind::Bullet => Self::Bullet,
      CanvasBlockKind::Numbered => Self::Numbered,
      CanvasBlockKind::Check => Self::Check,
      CanvasBlockKind::Quote => Self::Quote,
      CanvasBlockKind::Code => Self::Code,
      CanvasBlockKind::File => Self::File,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn typing_a_prefix_makes_a_list_item() {
    let mut doc = CanvasDoc::new();
    let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "");

    let typed = apply(
      &mut doc,
      CanvasEdit::Type {
        block_id: id.clone(),
        base: String::new(),
        text: "- milk".to_owned(),
        marks: Vec::new(),
      },
      None,
      None,
    );

    assert!(!typed.updates.is_empty());
    assert_eq!(doc.blocks()[0].kind, BlockKind::Bullet);
    assert_eq!(doc.blocks()[0].text, "milk");
    assert_eq!(typed.maybe_focus, Some(Focus { block: id, caret: 0 }));
  }

  #[test]
  fn enter_takes_the_typing_with_it() {
    let mut doc = CanvasDoc::new();
    let (id, _) = doc.insert_block(None, BlockKind::Bullet, "one");

    let typed = apply(
      &mut doc,
      CanvasEdit::Enter {
        block_id: id,
        base: "one".to_owned(),
        text: "onetwo".to_owned(),
        caret: 3,
      },
      None,
      None,
    );

    let blocks = doc.blocks();
    assert_eq!(
      blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>(),
      ["one", "two"]
    );
    assert_eq!(typed.maybe_focus.unwrap().block, blocks[1].id);
  }

  #[test]
  fn enter_splits_where_the_caret_moved_to() {
    let mut doc = CanvasDoc::new();
    let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "onetwo");
    // Another member typed before it meanwhile.
    doc.set_text(&id, "so, onetwo").unwrap();

    apply(
      &mut doc,
      CanvasEdit::Enter {
        block_id: id,
        base: "onetwo".to_owned(),
        text: "onetwo".to_owned(),
        caret: 3,
      },
      None,
      None,
    );

    assert_eq!(texts(&doc), ["so, one", "two"]);
  }

  mod mentions {
    use super::*;

    #[test]
    fn a_picked_member_replaces_what_was_typed_while_another_typed_before_it() {
      let mut doc = CanvasDoc::new();
      let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "ask @b");
      doc.set_text(&id, "Please ask @b").unwrap();
      let bob = Mentioned {
        id: "2".parse().unwrap(),
        name: "Bob Example".to_owned(),
      };

      let typed = apply(&mut doc, mention(&id, "2"), None, Some(&bob));

      assert_eq!(texts(&doc), ["Please ask @Bob Example "]);
      assert_eq!(doc.mentioned_users().into_iter().collect::<Vec<_>>(), [bob.id]);
      assert_eq!(typed.maybe_focus, Some(Focus { block: id, caret: 24 }));
    }

    #[test]
    fn nobody_is_mentioned_without_a_member() {
      let mut doc = CanvasDoc::new();
      let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "ask @b");

      let typed = apply(&mut doc, mention(&id, "2"), None, None);

      assert!(typed.updates.is_empty());
      assert_eq!(texts(&doc), ["ask @b"]);
    }

    fn mention(id: &str, user_id: &str) -> CanvasEdit {
      CanvasEdit::Mention {
        block_id: id.to_owned(),
        base: "ask @b".to_owned(),
        text: "ask @bo".to_owned(),
        start: 4,
        caret: 7,
        user_id: user_id.to_owned(),
      }
    }
  }

  mod formatting {
    use super::*;

    const URL: &str = "https://example.com";

    #[test]
    fn typed_text_gets_the_picked_formatting_while_another_types_before_it() {
      let mut doc = CanvasDoc::new();
      let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "one ");
      doc.set_text(&id, "so, one ").unwrap();

      let edit = CanvasEdit::Type {
        block_id: id,
        base: "one ".to_owned(),
        text: "one two".to_owned(),
        marks: vec![CanvasMarkChange {
          mark: CanvasInlineMark::Bold,
          is_on: true,
        }],
      };
      apply(&mut doc, edit, None, None);

      let block = &doc.blocks()[0];
      assert_eq!(block.text, "so, one two");
      assert!(block.has_mark(8, 11, InlineMark::Bold));
      assert!(!block.has_mark(7, 8, InlineMark::Bold));
    }

    #[test]
    fn a_button_formats_the_selection_with_the_typing_before_it() {
      let mut doc = CanvasDoc::new();
      let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "one");

      apply(&mut doc, toggle(&id), None, None);
      let block = doc.blocks().remove(0);
      assert_eq!(block.text, "one two");
      assert!(block.has_mark(4, 7, InlineMark::Strike));
      assert!(!block.has_mark(0, 4, InlineMark::Strike));

      let again = CanvasEdit::ToggleMark {
        block_id: id,
        base: "one two".to_owned(),
        text: "one two".to_owned(),
        start: 4,
        end: 7,
        mark: CanvasInlineMark::Strike,
      };
      apply(&mut doc, again, None, None);
      assert!(!doc.blocks()[0].has_mark(4, 7, InlineMark::Strike));
    }

    #[test]
    fn code_blocks_take_no_formatting_and_no_link() {
      let mut doc = CanvasDoc::new();
      let (id, _) = doc.insert_block(None, BlockKind::Code, "one");

      apply(&mut doc, toggle(&id), None, None);
      apply(&mut doc, link(&id, URL), None, None);

      assert_eq!(texts(&doc), ["one two"]);
      assert!(doc.blocks()[0].spans.is_empty());
    }

    #[test]
    fn a_link_goes_in_at_the_caret_and_away_whole() {
      let mut doc = CanvasDoc::new();
      let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "see ");
      // Another member typed before it meanwhile.
      doc.set_text(&id, "so, see ").unwrap();

      let typed = apply(&mut doc, link(&id, URL), None, None);

      assert_eq!(texts(&doc), ["so, see docs"]);
      assert_eq!(doc.blocks()[0].link_in(8, 12).unwrap().url, URL);
      assert_eq!(
        typed.maybe_focus,
        Some(Focus {
          block: id.clone(),
          caret: 12
        })
      );

      let remove = CanvasEdit::RemoveLink {
        block_id: id,
        base: "so, see docs".to_owned(),
        text: "so, see docs".to_owned(),
        start: 10,
        end: 10,
      };
      apply(&mut doc, remove, None, None);
      assert_eq!(texts(&doc), ["so, see docs"]);
      assert!(doc.blocks()[0].spans.is_empty());
    }

    #[test]
    fn a_link_to_another_scheme_changes_nothing() {
      let mut doc = CanvasDoc::new();
      let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "see ");
      let typed = apply(&mut doc, link(&id, "javascript:alert(1)"), None, None);
      assert!(typed.updates.is_empty());
      assert_eq!(canvas_link_address("javascript:alert(1)".to_owned()), None);
      assert_eq!(
        canvas_link_address("example.com".to_owned()).as_deref(),
        Some(URL)
      );
    }

    #[test]
    fn the_buttons_follow_the_selection_while_the_page_lags_behind_the_typing() {
      let mut doc = CanvasDoc::new();
      let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "see docs");
      doc.set_mark(&id, 4, 8, InlineMark::Bold, true).unwrap();
      doc.set_link(&id, 4, 8, Some(URL)).unwrap();
      let runs = block_items(&doc.blocks()).remove(0).runs;

      let at = |start, end| canvas_format_at(runs.clone(), "I see docs".to_owned(), start, end);

      assert_eq!(at(7, 9).marks, [CanvasInlineMark::Bold]);
      assert_eq!(at(7, 9).maybe_link.as_deref(), Some(URL));
      assert!(at(4, 9).marks.is_empty(), "not throughout");
      assert_eq!(at(10, 10).marks, [CanvasInlineMark::Bold]);
      assert_eq!(at(3, 3).maybe_link, None);
    }

    fn toggle(id: &str) -> CanvasEdit {
      CanvasEdit::ToggleMark {
        block_id: id.to_owned(),
        base: "one".to_owned(),
        text: "one two".to_owned(),
        start: 4,
        end: 7,
        mark: CanvasInlineMark::Strike,
      }
    }

    fn link(id: &str, url: &str) -> CanvasEdit {
      CanvasEdit::SetLink {
        block_id: id.to_owned(),
        base: "see ".to_owned(),
        text: "see ".to_owned(),
        start: 4,
        end: 4,
        url: url.to_owned(),
        label: "docs".to_owned(),
      }
    }
  }

  #[test]
  fn blocks_move_one_place_and_stop_at_the_ends() {
    let mut doc = CanvasDoc::new();
    let (a, _) = doc.insert_block(None, BlockKind::Paragraph, "a");
    let (b, _) = doc.insert_block(Some(&a), BlockKind::Paragraph, "b");
    let (c, _) = doc.insert_block(Some(&b), BlockKind::Paragraph, "c");

    assert!(move_by(&mut doc, &a, -1).is_none());
    assert!(move_by(&mut doc, &c, 1).is_none());
    move_by(&mut doc, &c, -1).unwrap();
    assert_eq!(texts(&doc), ["a", "c", "b"]);
    move_by(&mut doc, &c, -1).unwrap();
    assert_eq!(texts(&doc), ["c", "a", "b"]);
    move_by(&mut doc, &c, 1).unwrap();
    assert_eq!(texts(&doc), ["a", "c", "b"]);
  }

  #[test]
  fn a_file_block_is_never_chosen() {
    let mut doc = CanvasDoc::new();
    let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "x");

    apply(
      &mut doc,
      CanvasEdit::SetKind {
        block_id: id,
        kind: CanvasBlockKind::File,
      },
      None,
      None,
    );

    assert_eq!(doc.blocks()[0].kind, BlockKind::Paragraph);
  }

  #[test]
  fn undo_takes_back_the_own_edit() {
    let mut doc = CanvasDoc::new();
    doc.enable_undo(|| 0);
    let (id, _) = doc.insert_block(None, BlockKind::Paragraph, "");
    apply(
      &mut doc,
      CanvasEdit::SetChecked {
        block_id: id,
        is_checked: true,
      },
      None,
      None,
    );

    let undone = apply(&mut doc, CanvasEdit::Undo, None, None);

    assert!(!undone.updates.is_empty());
  }

  #[test]
  fn an_editor_refuses_a_page_id_beyond_the_rules() {
    assert!(CanvasPageEditor::new("7".to_owned(), Some("../x".to_owned())).is_err());
    assert!(CanvasPageEditor::new("7".to_owned(), None).is_ok());
  }

  fn texts(doc: &CanvasDoc) -> Vec<String> {
    doc.blocks().into_iter().map(|block| block.text).collect()
  }
}
