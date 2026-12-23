//! What a user can do with a message: the actions of the toolbar's "more" menu and of the touch
//! action sheet (quote, forward, pin, save, copy link and text, mark unread, edit, delete), the
//! forward dialog, the saved-items page and the pinned-messages panel.
//! The data and the actions come from the client core through the chat backend (`message_extras`,
//! `pinned_messages`, `saved_items`, ...).

use leptos::prelude::*;
use teamcraft_client_api::actions::{FileInfo, MessageExtras, ReplyAttachmentPreview};
use teamcraft_client_api::space_scope::saved_items_of_space;
use teamcraft_client_api::thumbnails::ThumbnailRef;
use teamcraft_proto::{AttachmentId, ErrorCode};
use wasm_bindgen::JsCast;

use crate::channel_access::{ChannelAccess, MessagePermissions};
use crate::clock::format_date_time;
use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::compact_back::CompactBack;
use crate::components::empty_state::EmptyState;
use crate::components::icons::{Icon, IconName};
use crate::components::modal::Modal;
use crate::components::page::ScopedSpaceName;
use crate::components::reminders_view::ReminderList;
use crate::components::rich_text::RichText;
use crate::components::sliding_indicator::SlidingIndicator;
use crate::components::tab_list::{on_tab_keys, roving_tabindex};
use crate::feedback::{ActionFailure, FailureKind, PendingAction, report_failure};
use crate::i18n::use_i18n;
use crate::lightbox::MediaKey;
use crate::model::{ConversationId, Message, MessageId, User, is_pending};
use crate::state::{AppState, Overlay, ReplyImage, ReplyTarget, SavedTab, SidePanel, use_app_state};

/// How many characters of a quoted message the composer shows.
const EXCERPT_CHARS: usize = 120;

pub fn excerpt(body: &str) -> String {
  let single_line = crate::markdown::readable_tables(body)
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ");
  if single_line.chars().count() <= EXCERPT_CHARS {
    single_line
  } else {
    format!("{}…", single_line.chars().take(EXCERPT_CHARS).collect::<String>())
  }
}

/// Something the user can do with a message: the entries of the toolbar's "more" menu and of the
/// touch action sheet, which [`message_actions`] lists for a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageAction {
  Thread,
  Quote,
  Forward,
  Save,
  Unsave,
  /// Asks when to be reminded of it (docs/reminders.md).
  Remind,
  Pin,
  Unpin,
  BookmarkFile,
  CopyLink,
  CopyText,
  MarkUnread,
  /// Starts selection mode with this message selected (issue #2070).
  Select,
  Edit,
  Delete,
}

/// Where the actions are listed: the "more" menu leaves out the thread, which the toolbar and the
/// T key open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionSurface {
  MoreMenu,
  Sheet,
}

/// What decides which actions a message offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActionContext {
  pub is_mine: bool,
  pub in_thread: bool,
  pub is_pinned: bool,
  pub is_saved: bool,
  pub has_files: bool,
  /// A poll (issue #205): its text is only what older versions show, so it isn't edited.
  pub is_poll: bool,
  /// A reminder can be set (docs/reminders.md); see [`Self::for_message`].
  pub can_remind: bool,
  /// What the conversation lets the user do (issue #691): nothing else is offered.
  pub permissions: MessagePermissions,
}

impl ActionContext {
  pub fn new(
    is_mine: bool,
    in_thread: bool,
    maybe_extras: Option<&MessageExtras>,
    permissions: MessagePermissions,
  ) -> Self {
    Self {
      is_mine,
      permissions,
      in_thread,
      is_pinned: maybe_extras.is_some_and(|extras| extras.is_pinned),
      is_saved: maybe_extras.is_some_and(|extras| extras.is_saved),
      has_files: maybe_extras.is_some_and(|extras| !extras.files.is_empty()),
      is_poll: false,
      can_remind: false,
    }
  }

  /// The same for a message the server has, in a member's app: a reminder names it by its ID, and
  /// lives in the account data, which a meeting guest doesn't have.
  pub fn for_message(self, message: MessageId) -> Self {
    Self {
      can_remind: cfg!(feature = "member") && !is_pending(message),
      ..self
    }
  }

  /// The same for a poll, which offers no edit.
  pub fn for_poll(self, is_poll: bool) -> Self {
    Self { is_poll, ..self }
  }
}

/// The actions of a message, in menu order; edit and delete (own messages) come last. Quoting,
/// editing and deleting take posting, pinning and file bookmarks `manage_bookmarks` as well.
pub fn message_actions(context: ActionContext, surface: ActionSurface) -> Vec<MessageAction> {
  let is_sheet = surface == ActionSurface::Sheet;
  let permissions = context.permissions;
  let mut actions = Vec::new();
  if is_sheet && !context.in_thread {
    actions.push(MessageAction::Thread);
  }
  if permissions.can_post {
    actions.push(MessageAction::Quote);
  }
  // Also in the "more" menu, though the toolbar has buttons for them: the menu is the keyboard's
  // way to every action (Shift+F10 on a focused message, #217).
  {
    actions.push(MessageAction::Forward);
    actions.push(if context.is_saved {
      MessageAction::Unsave
    } else {
      MessageAction::Save
    });
    if context.can_remind {
      actions.push(MessageAction::Remind);
    }
  }
  actions.extend([
    MessageAction::CopyLink,
    MessageAction::CopyText,
    MessageAction::MarkUnread,
  ]);
  // Several messages are picked in the conversation's feed, not in a thread's panel.
  if !context.in_thread {
    actions.push(MessageAction::Select);
  }
  if permissions.can_manage_bookmarks {
    actions.push(if context.is_pinned {
      MessageAction::Unpin
    } else {
      MessageAction::Pin
    });
    if context.has_files {
      actions.push(MessageAction::BookmarkFile);
    }
  }
  if context.is_mine && permissions.can_post {
    if !context.is_poll {
      actions.push(MessageAction::Edit);
    }
    actions.push(MessageAction::Delete);
  }
  actions
}

impl MessageAction {
  pub fn label_key(self) -> &'static str {
    match self {
      Self::Thread => "action-reply",
      Self::Quote => "action-quote",
      Self::Forward => "action-forward",
      Self::Save => "action-save",
      Self::Unsave => "action-unsave",
      Self::Remind => "action-remind",
      Self::Pin => "action-pin",
      Self::Unpin => "action-unpin",
      Self::BookmarkFile => "action-bookmark-file",
      Self::CopyLink => "action-copy-link",
      Self::CopyText => "action-copy-text",
      Self::MarkUnread => "action-mark-unread",
      Self::Select => "action-select",
      Self::Edit => "action-edit",
      Self::Delete => "action-delete",
    }
  }

  pub fn icon(self) -> IconName {
    match self {
      Self::Thread => IconName::Threads,
      Self::Quote => IconName::Reply,
      Self::Forward => IconName::Forward,
      Self::Save | Self::Unsave | Self::BookmarkFile => IconName::Bookmark,
      Self::Remind => IconName::Clock,
      Self::Pin | Self::Unpin => IconName::Pin,
      Self::CopyLink => IconName::Link,
      Self::CopyText => IconName::Copy,
      Self::MarkUnread => IconName::EyeOff,
      Self::Select => IconName::Check,
      Self::Edit => IconName::Compose,
      Self::Delete => IconName::Trash,
    }
  }

  /// Whether the action is done in place, opening no dialog, panel or editor that takes the
  /// focus: the focus then returns to the message (#217).
  pub fn leaves_focus_here(self) -> bool {
    matches!(
      self,
      Self::Save
        | Self::Unsave
        | Self::Pin
        | Self::Unpin
        | Self::BookmarkFile
        | Self::CopyLink
        | Self::CopyText
        | Self::MarkUnread
        | Self::Delete
    )
  }

  /// The key that does the same on a focused message, shown in the tooltip.
  pub fn maybe_shortcut(self) -> Option<&'static str> {
    match self {
      Self::Thread => Some("T"),
      Self::Quote => Some("R"),
      Self::Select => Some("X"),
      _ => None,
    }
  }

  /// Edit and delete are set apart from the rest of the menu.
  pub fn starts_group(self) -> bool {
    self == Self::Edit
  }

  pub fn is_danger(self) -> bool {
    self == Self::Delete
  }
}

/// A label with its keyboard shortcut, for tooltips: "Reply in thread (T)".
pub fn with_shortcut(label: String, maybe_shortcut: Option<&str>) -> String {
  let i18n = use_i18n();
  match maybe_shortcut {
    Some(shortcut) => i18n.t_with(
      "action-with-shortcut",
      &[("action", &label), ("shortcut", shortcut)],
    ),
    None => label,
  }
}

/// Starts a reply to one picture of an album, ready to type (issue #241). The composer of the
/// conversation has to be open already: the lightbox goes there first.
pub(crate) fn reply_to_file(state: AppState, file: &FileInfo) {
  let Ok(attachment) = file.file_id.parse::<AttachmentId>() else {
    return;
  };
  let author_name = file
    .maybe_sender
    .and_then(|sender| state.read(|backend| backend.user(sender)))
    .map(|user| user.display_name)
    .unwrap_or_default();
  state.reply_target.set(Some(ReplyTarget {
    conversation: file.conversation,
    message: file.message,
    author_name,
    excerpt: excerpt(&file.file_name),
    maybe_image: Some(ReplyImage {
      attachment,
      maybe_thumbnail: file.maybe_thumbnail.clone(),
    }),
  }));
  request_animation_frame(|| {
    let maybe_editor = web_sys::window()
      .and_then(|window| window.document())
      .and_then(|document| document.query_selector("[data-composer=channel]").ok().flatten())
      .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(editor) = maybe_editor {
      drop(editor.focus());
    }
  });
}

/// Carries out an action on `message`. `maybe_extras` is what the message's row shows.
pub fn run_message_action(action: MessageAction, message: &Message, maybe_extras: Option<&MessageExtras>) {
  let state = use_app_state();
  let i18n = use_i18n();
  let (conversation, id) = (message.conversation, message.id);
  match action {
    MessageAction::Thread => {
      let thread = message
        .maybe_thread
        .unwrap_or_else(|| crate::model::thread_id_of(id));
      state.open_thread(conversation, thread);
    },
    MessageAction::Quote => {
      let author_name = state
        .read(|backend| backend.user(message.author))
        .map(|user| user.display_name)
        .unwrap_or_default();
      state.reply_target.set(Some(ReplyTarget {
        conversation,
        message: id,
        author_name,
        excerpt: excerpt(&message.body),
        maybe_image: None,
      }));
    },
    MessageAction::Forward => state.overlay.set(Overlay::Forward(conversation, id, None)),
    MessageAction::Save | MessageAction::Unsave => {
      let save = action == MessageAction::Save;
      state.write(|backend| backend.set_saved(conversation, id, save));
    },
    MessageAction::Remind => state.overlay.set(Overlay::RemindMe(conversation, id)),
    MessageAction::Pin | MessageAction::Unpin => {
      let pin = action == MessageAction::Pin;
      state.write(|backend| backend.set_pinned(conversation, id, pin));
    },
    MessageAction::BookmarkFile => {
      let Some(file) = maybe_extras.and_then(|extras| extras.files.first().cloned()) else {
        return;
      };
      let mut bookmarks = state
        .read(|backend| backend.conversation(conversation))
        .map(|conv| conv.bookmarks)
        .unwrap_or_default();
      bookmarks.push(crate::model::Bookmark {
        emoji: String::new(),
        title: file.file_name,
        kind: crate::model::BookmarkKind::File,
        url: String::new(),
        maybe_message: Some(id),
      });
      state.write(|backend| backend.set_bookmarks(conversation, bookmarks));
    },
    MessageAction::CopyLink => {
      // The toolbar asked for the link when it appeared, so a backend that loads it has it by now.
      match state.read(|backend| backend.permalink(conversation, id)) {
        Some(link) => copy_and_confirm(link),
        // Still loading, or the message isn't on the server yet (no ID to link to).
        None => state.show_error(i18n.t("action-copy-link-unready"), String::new()),
      }
    },
    MessageAction::CopyText => copy_and_confirm(message.body.clone()),
    MessageAction::MarkUnread => state.write(|backend| backend.mark_unread(conversation, id)),
    MessageAction::Select => state
      .selection
      .set(crate::selection::MessageSelection::start(conversation, id)),
    MessageAction::Edit => state.edit_request.set(Some(id)),
    MessageAction::Delete => state.delete_with_undo(conversation, id, i18n.t("message-deleted-toast")),
  }
}

/// Copies `text` and says whether it worked: "Copied", or an error when nothing took it.
pub(crate) fn copy_and_confirm(text: String) {
  let state = use_app_state();
  let i18n = use_i18n();
  let (copied, failed) = (i18n.t("action-copied"), i18n.t("action-copy-failed"));
  let copying = copy_text(&text);
  leptos::task::spawn_local(async move {
    // `show_error` does nothing once the shell is gone (issue #322); the toast checks first.
    match copying.await {
      true if state.is_alive() => state.show_brief_toast(copied),
      true => {},
      false => state.show_error(failed, String::new()),
    }
  });
}

/// Copies `text` without a confirmation of its own (the caller's button shows it); a failure still
/// reaches the user.
pub(crate) fn copy_to_clipboard(text: &str) {
  let state = use_app_state();
  let failed = use_i18n().t("action-copy-failed");
  let copying = copy_text(text);
  leptos::task::spawn_local(async move {
    if !copying.await {
      state.show_error(failed, String::new());
    }
  });
}

/// The one clipboard write of the UI. Starts at once (inside the click, where browsers keep the
/// user activation; prepare the text before any `.await` and call this first) and resolves to
/// whether something took the text. A refusal of the page's Clipboard API (WebKitGTK without fresh
/// activation, a window without focus) falls back to the desktop shell's clipboard, which needs no
/// activation.
pub(crate) fn copy_text(text: &str) -> impl std::future::Future<Output = bool> + 'static {
  let maybe_promise = clipboard_write(text);
  let text = text.to_owned();
  async move {
    let is_web_written = match maybe_promise {
      Some(promise) => wasm_bindgen_futures::JsFuture::from(promise).await.is_ok(),
      None => false,
    };
    if is_web_written {
      return true;
    }
    match crate::auth::tauri::clipboard_write_text(&text).await {
      Ok(()) => true,
      Err(error) => {
        // Never the text itself.
        tracing::warn!(%error, "could not write to the clipboard");
        false
      },
    }
  }
}

/// Starts a clipboard write; `None` where the page has no clipboard API.
fn clipboard_write(text: &str) -> Option<js_sys::Promise> {
  let window = web_sys::window()?;
  let navigator = window.navigator();
  let clipboard = js_sys::Reflect::get(&navigator, &"clipboard".into()).ok()?;
  let write_text = js_sys::Reflect::get(&clipboard, &"writeText".into())
    .ok()?
    .dyn_into::<js_sys::Function>()
    .ok()?;
  write_text.call1(&clipboard, &text.into()).ok()?.dyn_into().ok()
}

/// All versions of an edited message, newest first, with the changed words marked.
#[component]
pub fn EditHistoryDialog(conversation: ConversationId, message: MessageId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let locale = i18n.locale().tag();
  let current = state
    .read(|backend| backend.thread(conversation, crate::model::thread_id_of(message)))
    .into_iter()
    .find(|candidate| candidate.id == message)
    .map(|found| found.body)
    .or_else(|| {
      state
        .read(|backend| backend.messages(conversation, 0, usize::MAX))
        .into_iter()
        .find(|candidate| candidate.id == message)
        .map(|found| found.body)
    })
    .unwrap_or_default();
  let edits = state
    .read(|backend| backend.message_extras(conversation, &[message]))
    .into_iter()
    .find(|extras| extras.message == message)
    .map(|extras| extras.edits)
    .unwrap_or_default();
  // Versions oldest to newest: every earlier body, then the current one.
  let mut versions: Vec<(Option<i64>, String)> = edits
    .iter()
    .map(|edit| (Some(edit.replaced_at), edit.body.clone()))
    .collect();
  versions.push((None, current));
  let rows: Vec<_> = versions
    .iter()
    .enumerate()
    .map(|(index, (replaced_at, body))| {
      let before = if index == 0 {
        ""
      } else {
        versions[index - 1].1.as_str()
      };
      (*replaced_at, crate::diff::word_diff(before, body), index == 0)
    })
    .rev()
    .collect();
  view! {
    <Modal labelled_by="history-title">
      <header class="modal-head">
        <h2 id="history-title">{move || i18n.t("history-title")}</h2>
        <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
          <Icon name=IconName::Close />
        </button>
      </header>
      <ol class="modal-body history-versions">
        {rows
          .into_iter()
          .map(|(replaced_at, diff, is_first)| {
            let label = match replaced_at {
              None => i18n.t("history-current"),
              Some(at) => i18n.t_with("history-replaced", &[("time", &format_date_time(at, locale))]),
            };
            view! {
              <li>
                <h3>{label}</h3>
                <p translate="no">
                  {diff
                    .into_iter()
                    .filter(|(change, _)| *change != crate::diff::Change::Removed || !is_first)
                    .map(|(change, word)| {
                      let class = match change {
                        crate::diff::Change::Same => "",
                        crate::diff::Change::Added => "diff-added",
                        crate::diff::Change::Removed => "diff-removed",
                      };
                      view! { <span class=class>{word}</span>" " }
                    })
                    .collect_view()}
                </p>
              </li>
            }
          })
          .collect_view()}
      </ol>
    </Modal>
  }
}

/// Pick a conversation, add a comment, forward: the message, or with `maybe_attachment` that file.
#[component]
pub fn ForwardDialog(
  from: ConversationId,
  message: MessageId,
  maybe_attachment: Option<AttachmentId>,
  /// The messages of a selection (issue #2070), oldest first; empty for a single message.
  #[prop(optional)]
  batch: Vec<MessageId>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let pending = PendingAction::new();
  let batch_size = batch.len();
  let title_key = match maybe_attachment.is_some() && files_of(state, from, message).len() > 1 {
    true => "image-forward",
    false => "forward-title",
  };
  let title = move || match batch_size {
    0 | 1 => i18n.t(title_key),
    count => i18n.t_count("forward-many-title", count),
  };
  let filter = RwSignal::new(String::new());
  let comment = RwSignal::new(String::new());
  let chosen = RwSignal::new(None::<ConversationId>);
  let targets = Memo::new(move |_| {
    let needle = filter.get().trim().to_lowercase();
    state.read(|backend| {
      let mut all = Vec::new();
      for space in backend.spaces() {
        all.extend(backend.space_conversations(space.id));
      }
      all.extend(backend.direct_conversations());
      all.retain(|conversation| {
        conversation.can_post && (needle.is_empty() || conversation.name.to_lowercase().contains(&needle))
      });
      all
    })
  });
  let send = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    let Some(to) = chosen.get_untracked() else { return };
    let note = comment.get_untracked();
    if batch_size > 1 {
      // One single-message forward after the other, in the order given; the note goes with the first.
      let batch = batch.clone();
      pending.run_and_then(
        move || {
          state.write(|backend| {
            for (index, id) in batch.iter().enumerate() {
              backend.forward_message(from, *id, to, if index == 0 { &note } else { "" });
            }
          })
        },
        move || {
          close_forward_dialog(state);
          state.end_selection_in(from);
        },
      );
      return;
    }
    let Some(attachment) = maybe_attachment else {
      pending.run_and_then(
        || state.write(|backend| backend.forward_message(from, message, to, &note)),
        move || {
          close_forward_dialog(state);
          state.end_selection_in(from);
        },
      );
      return;
    };
    // The core sends nothing for a file that went meanwhile (never the whole album instead).
    let is_gone = !files_of(state, from, message)
      .iter()
      .any(|file| file.file_id == attachment.to_string());
    if is_gone {
      report_failure(ActionFailure::new(
        FailureKind::Server(ErrorCode::AttachmentNotFound),
        "the file to forward is no longer in its message",
      ));
      return;
    }
    pending.run_and_then(
      || state.write(|backend| backend.forward_attachment(from, message, attachment, to, &note)),
      move || close_forward_dialog(state),
    );
  };
  view! {
    <Modal labelled_by="forward-title" class="modal-small">
      <form on:submit=send>
        <header class="modal-head">
          <h2 id="forward-title">{title}</h2>
          <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
            <Icon name=IconName::Close />
          </button>
        </header>
        <div class="modal-body">
          <label class="visually-hidden" for="forward-filter">{move || i18n.t("forward-filter")}</label>
          <input
            id="forward-filter"
            class="input"
            data-autofocus
            placeholder=move || i18n.t("forward-filter")
            prop:value=move || filter.get()
            on:input=move |ev| filter.set(event_target_value(&ev))
          />
          <ul class="forward-list" role="listbox" aria-label=title>
            <For each=move || targets.get() key=|conversation| conversation.id let:conversation>
              {
                let id = conversation.id;
                view! {
                  <li role="option" aria-selected=move || (chosen.get() == Some(id)).to_string()>
                    <button
                      type="button"
                      class="forward-item"
                      class:current=move || chosen.get() == Some(id)
                      on:click=move |_| chosen.set(Some(id))
                    >
                      <span translate="no">{conversation.name.clone()}</span>
                    </button>
                  </li>
                }
              }
            </For>
          </ul>
          <label for="forward-comment">{move || i18n.t("forward-comment")}</label>
          <textarea
            id="forward-comment"
            class="input"
            rows="2"
            prop:value=move || comment.get()
            on:input=move |ev| comment.set(event_target_value(&ev))
          ></textarea>
        </div>
        <footer class="modal-foot">
          <span class="grow"></span>
          <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
          <button
            type="submit"
            class="btn btn-primary"
            prop:disabled=move || chosen.get().is_none() || pending.is_pending()
            aria-busy=move || pending.is_pending().then_some("true")
          >
            <Show when=move || pending.is_pending() fallback=|| ()>
              <span class="spinner" role="status" aria-label=move || i18n.t("action-running")></span>
            </Show>
            {move || i18n.t("forward-send")}
          </button>
        </footer>
      </form>
    </Modal>
  }
}

/// Forwards the messages selected in `from` (issue #2070), oldest first, as the single-message
/// forward does each of them. Selection mode ends when they are sent.
#[component]
pub fn ForwardSelectionDialog(from: ConversationId) -> impl IntoView {
  let state = use_app_state();
  let batch: Vec<MessageId> = state.selection.with_untracked(|selection| {
    if !selection.is_active_in(from) {
      return Vec::new();
    }
    let feed = state
      .try_read(|backend| backend.messages(from, 0, usize::MAX))
      .unwrap_or_default();
    selection
      .in_order(&feed)
      .iter()
      .map(|message| message.id)
      .collect()
  });
  match batch.first().copied() {
    Some(first) => {
      view! { <ForwardDialog from=from message=first maybe_attachment=None batch=batch /> }.into_any()
    },
    // The selection went (the conversation was left) before the dialog loaded.
    None => {
      state.close_overlay();
      ().into_any()
    },
  }
}

/// The files of a message on this device.
fn files_of(state: AppState, conversation: ConversationId, message: MessageId) -> Vec<FileInfo> {
  state
    .read(|backend| backend.message_extras(conversation, &[message]))
    .into_iter()
    .next()
    .map(|extras| extras.files)
    .unwrap_or_default()
}

/// Closes the forward dialog once the core has the forward; it may have gone by itself by then.
fn close_forward_dialog(state: AppState) {
  if matches!(
    state.overlay.try_get_untracked(),
    Some(Overlay::Forward(..) | Overlay::ForwardSelection(..))
  ) {
    state.close_overlay();
  }
}

/// The quote of a reply to one picture: its thumbnail, which outlives the picture, and a way to the
/// picture while it is there (issue #241).
#[component]
pub fn QuotedImage(
  conversation: ConversationId,
  maybe_message: Option<MessageId>,
  name: String,
  excerpt: String,
  image: ReplyAttachmentPreview,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let maybe_key = maybe_message
    .filter(|_| image.can_open)
    .zip(image.file_id.parse::<AttachmentId>().ok())
    .map(|(message, attachment)| MediaKey { message, attachment });
  let file_name = image.file_name;
  let inner = view! {
    {match image.maybe_thumbnail {
      Some(thumbnail) => view! { <QuoteThumbnail thumbnail=thumbnail /> }.into_any(),
      None => view! { <span class="quote-thumb" aria-hidden="true"><Icon name=IconName::Image /></span> }.into_any(),
    }}
    <span class="quote-lines">
      <span class="quote-author" translate="no">{name}</span>
      <span class="quote-text" translate="no">{excerpt}</span>
    </span>
  };
  match maybe_key {
    Some(key) => view! {
      <button
        type="button"
        class="msg-quote msg-quote-image"
        aria-label=move || i18n.t_with("media-open", &[("name", &file_name)])
        on:click=move |_| state.overlay.set(Overlay::Lightbox(conversation, key))
      >
        {inner}
      </button>
    }
    .into_any(),
    None => view! { <blockquote class="msg-quote msg-quote-image">{inner}</blockquote> }.into_any(),
  }
}

/// The small picture of a quote, in a message and above the composer.
#[component]
pub fn QuoteThumbnail(thumbnail: ThumbnailRef) -> impl IntoView {
  let maybe_url = crate::thumbnail_cache::url(&thumbnail);
  let maybe_src = maybe_url.as_ref().map(|url| url.as_str().to_owned());
  // Revoked when the quote leaves the screen.
  StoredValue::new_local(maybe_url);
  maybe_src.map(|src| view! { <img class="quote-thumb" src=src alt="" decoding="async" draggable="false" /> })
}

const SAVED_PANEL_ID: &str = "saved-panel";

impl SavedTab {
  const ALL: [Self; 2] = [Self::Messages, Self::Reminders];

  fn label_key(self) -> &'static str {
    match self {
      Self::Messages => "saved-tab-messages",
      Self::Reminders => "saved-tab-reminders",
    }
  }

  fn tab_id(self) -> String {
    format!("{}-tab", self.label_key())
  }
}

/// What the user set aside: the saved messages and the reminders.
#[component]
pub fn SavedView() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let tab = state.saved_tab;
  let on_keydown = move |ev: web_sys::KeyboardEvent| on_tab_keys(&ev, &SavedTab::ALL, tab, SavedTab::tab_id);
  view! {
    <section class="saved-view page-view" aria-label=move || i18n.t("saved-title")>
      <header class="panel-header">
        <CompactBack />
        <div class="panel-title">
          <h1>{move || i18n.t("saved-title")}</h1>
          // Reminders are the user's, in every space.
          <Show when=move || tab.get() == SavedTab::Messages fallback=|| ()>
            <ScopedSpaceName />
          </Show>
        </div>
        <div class="segmented" role="tablist" aria-label=move || i18n.t("saved-title") on:keydown=on_keydown>
          <SlidingIndicator />
          {SavedTab::ALL
            .into_iter()
            .map(|value| {
              view! {
                <button
                  id=value.tab_id()
                  role="tab"
                  aria-selected=move || (tab.get() == value).to_string()
                  aria-controls=SAVED_PANEL_ID
                  tabindex=move || roving_tabindex(tab.get() == value)
                  on:click=move |_| tab.set(value)
                >
                  {move || i18n.t(value.label_key())}
                </button>
              }
            })
            .collect_view()}
        </div>
      </header>
      <div class="saved-list panel-scroll" role="tabpanel" id=SAVED_PANEL_ID aria-labelledby=move || tab.get().tab_id()>
        {move || match tab.get() {
          SavedTab::Messages => view! { <SavedMessages /> }.into_any(),
          SavedTab::Reminders => view! { <ReminderList /> }.into_any(),
        }}
      </div>
    </section>
  }
}

/// Everything the user saved, newest first.
#[component]
fn SavedMessages() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let locale = i18n.locale().tag();
  let scope = Memo::new(move |_| state.maybe_scoped_space());
  let items = Memo::new(move |_| {
    // Filtered on this device: which messages are saved stays between the user's devices.
    let maybe_space = scope.get();
    let mut items = state.read(|backend| match maybe_space {
      Some(space) => saved_items_of_space(backend, space),
      None => backend.saved_items(),
    });
    items.sort_by_key(|item| std::cmp::Reverse(item.saved_at));
    items
  });
  view! {
        <ul class="page-cards">
          <For each=move || items.get() key=|item| (item.message.id, item.saved_at) let:item>
            {
              let message = item.message.clone();
              let (conversation, id, maybe_thread) = (message.conversation, message.id, message.maybe_thread);
              let author: Option<User> = state.read(|backend| backend.user(message.author));
              let author_name = author.as_ref().map(|user| user.display_name.clone()).unwrap_or_default();
              view! {
                <li class="page-card saved-card">
                  <div class="saved-meta">
                    {author.map(|user| view! { <Avatar user=user size=AvatarSize::Small /> })}
                    <span class="saved-author" translate="no">{author_name}</span>
                    <span class="saved-where" translate="no">{item.conversation_name.clone()}</span>
                    <time class="saved-time">{format_date_time(message.sent_at, locale)}</time>
                  </div>
                  <div class="saved-body"><RichText body=message.body.clone() me=state.me().username /></div>
                  <div class="saved-actions">
                    <button class="btn btn-small" on:click=move |_| state.open_message(conversation, id, maybe_thread)>
                      {move || i18n.t("saved-open")}
                    </button>
                    <button class="btn btn-small btn-quiet" on:click=move |_| state.write(|backend| backend.set_saved(conversation, id, false))>
                      {move || i18n.t("action-unsave")}
                    </button>
                  </div>
                </li>
              }
            }
          </For>
        </ul>
        <Show when=move || items.get().is_empty() fallback=|| ()>
          {move || {
            let body_key = if scope.get().is_some() { "saved-space-empty" } else { "saved-empty" };
            view! { <EmptyState icon=IconName::Bookmark title_key="saved-empty-title" body_key=body_key /> }
          }}
        </Show>
  }
}

/// The pinned messages of the open conversation.
#[component]
pub fn PinsPanel(conversation: ConversationId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let locale = i18n.locale().tag();
  let pinned = Memo::new(move |_| state.read(|backend| backend.pinned_messages(conversation)));
  let access = ChannelAccess::new(state, conversation);
  let can_unpin = move || access.message_permissions().can_manage_bookmarks;
  view! {
    <aside class="side-panel" aria-label=move || i18n.t("pins-title")>
      <header class="panel-header">
        <div class="panel-title"><h2>{move || i18n.t("pins-title")}</h2></div>
        <button class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.panel.set(SidePanel::Closed)>
          <Icon name=IconName::Close />
        </button>
      </header>
      <ul class="panel-scroll saved-list">
        <For each=move || pinned.get() key=|message| message.id let:message>
          {
            let id = message.id;
            let author = state.read(|backend| backend.user(message.author)).map(|user| user.display_name).unwrap_or_default();
            view! {
              <li class="saved-item">
                <div class="saved-meta">
                  <span translate="no">{author}</span>
                  <time>{format_date_time(message.sent_at, locale)}</time>
                </div>
                <div class="saved-body"><RichText body=message.body.clone() me=state.me().username /></div>
                <div class="saved-actions">
                  <button class="btn btn-small" on:click=move |_| state.open_message(conversation, id, None)>
                    {move || i18n.t("pins-jump")}
                  </button>
                  <Show when=can_unpin fallback=|| ()>
                    <button class="btn btn-small" on:click=move |_| state.write(|backend| backend.set_pinned(conversation, id, false))>
                      {move || i18n.t("action-unpin")}
                    </button>
                  </Show>
                </div>
              </li>
            }
          }
        </For>
        <Show when=move || pinned.get().is_empty() fallback=|| ()>
          <EmptyState icon=IconName::Pin title_key="pins-empty-title" body_key="pins-empty" as_item=true />
        </Show>
      </ul>
    </aside>
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_more_menu_reaches_every_action_but_the_thread() {
    let actions = message_actions(allowed(), ActionSurface::MoreMenu);
    assert_eq!(
      actions,
      [
        MessageAction::Quote,
        MessageAction::Forward,
        MessageAction::Save,
        MessageAction::Remind,
        MessageAction::CopyLink,
        MessageAction::CopyText,
        MessageAction::MarkUnread,
        MessageAction::Select,
        MessageAction::Pin,
      ]
    );
  }

  #[test]
  fn selecting_is_offered_in_the_feed_but_not_inside_a_thread() {
    let in_feed = message_actions(allowed(), ActionSurface::Sheet);
    assert!(in_feed.contains(&MessageAction::Select));
    let in_thread = message_actions(
      ActionContext {
        in_thread: true,
        ..allowed()
      },
      ActionSurface::Sheet,
    );
    assert!(!in_thread.contains(&MessageAction::Select));
  }

  #[test]
  fn an_own_poll_is_deleted_but_never_edited() {
    let context = ActionContext {
      is_mine: true,
      ..allowed()
    }
    .for_poll(true);
    let actions = message_actions(context, ActionSurface::Sheet);
    assert!(!actions.contains(&MessageAction::Edit));
    assert_eq!(actions.last(), Some(&MessageAction::Delete));
  }

  #[test]
  fn own_messages_end_with_edit_and_delete() {
    let context = ActionContext {
      is_mine: true,
      is_pinned: true,
      has_files: true,
      ..allowed()
    };
    let actions = message_actions(context, ActionSurface::MoreMenu);
    assert!(actions.contains(&MessageAction::Unpin) && actions.contains(&MessageAction::BookmarkFile));
    assert_eq!(
      actions[actions.len() - 2..],
      [MessageAction::Edit, MessageAction::Delete]
    );
    let others = message_actions(allowed(), ActionSurface::Sheet);
    assert!(!others.contains(&MessageAction::Edit) && !others.contains(&MessageAction::Delete));
  }

  #[test]
  fn the_sheet_has_everything_but_threads_inside_a_thread() {
    let saved = ActionContext {
      is_saved: true,
      ..allowed()
    };
    let sheet = message_actions(saved, ActionSurface::Sheet);
    assert_eq!(
      sheet[..4],
      [
        MessageAction::Thread,
        MessageAction::Quote,
        MessageAction::Forward,
        MessageAction::Unsave
      ]
    );
    let in_thread = ActionContext {
      in_thread: true,
      ..allowed()
    };
    assert!(!message_actions(in_thread, ActionSurface::Sheet).contains(&MessageAction::Thread));
  }

  #[test]
  fn excerpts_are_one_line_and_bounded() {
    assert_eq!(excerpt("a\n\n b"), "a b");
    assert_eq!(excerpt(&"x".repeat(500)).chars().count(), EXCERPT_CHARS + 1);
  }

  mod permissions {
    use super::*;

    #[test]
    fn without_posting_nothing_that_posts_is_offered() {
      // An announcement channel for its members, an archived channel for everybody.
      let context = ActionContext {
        is_mine: true,
        has_files: true,
        permissions: MessagePermissions {
          can_post: false,
          can_react: true,
          can_manage_bookmarks: false,
        },
        ..allowed()
      };
      for surface in [ActionSurface::MoreMenu, ActionSurface::Sheet] {
        let actions = message_actions(context, surface);
        for refused in [
          MessageAction::Quote,
          MessageAction::Pin,
          MessageAction::BookmarkFile,
          MessageAction::Edit,
          MessageAction::Delete,
        ] {
          assert!(!actions.contains(&refused), "{refused:?} on {surface:?}");
        }
        // Reading actions stay.
        assert!(actions.contains(&MessageAction::CopyLink) && actions.contains(&MessageAction::MarkUnread));
      }
    }

    #[test]
    fn guests_post_but_pin_nothing() {
      // The built-in scheme gives guests no `manage_bookmarks`.
      let guest = ActionContext {
        is_mine: true,
        is_pinned: true,
        has_files: true,
        permissions: MessagePermissions {
          can_post: true,
          can_react: true,
          can_manage_bookmarks: false,
        },
        ..allowed()
      };
      let actions = message_actions(guest, ActionSurface::MoreMenu);
      assert!(!actions.contains(&MessageAction::Unpin) && !actions.contains(&MessageAction::BookmarkFile));
      assert!(actions.contains(&MessageAction::Quote) && actions.contains(&MessageAction::Edit));
    }
  }

  fn allowed() -> ActionContext {
    ActionContext {
      can_remind: true,
      permissions: MessagePermissions::ALL,
      ..ActionContext::default()
    }
  }
}
