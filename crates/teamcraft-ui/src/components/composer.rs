use std::rc::Rc;
use std::sync::Arc;

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use futures_util::FutureExt;
use teamcraft_client_api::actions::{
  FileSource, MessagePriority, OutgoingFile, OutgoingLinkPreview, OutgoingMessage,
};
use teamcraft_client_api::admin::format_bytes;
use teamcraft_client_api::custom_emoji::CustomEmojiSet;
use teamcraft_client_api::drafts::{DraftFileItem, DraftFileState, DraftFileTravel};
use teamcraft_client_api::model::{MentionableGroup, MentionableGroupKind};
use teamcraft_client_api::scheduled::ScheduleCheck;
use teamcraft_client_api::voice::RecordingStop;
use teamcraft_proto::{ClientMessageId, DEFAULT_MAX_MENTIONS_PER_MESSAGE};
use wasm_bindgen_futures::JsFuture;

use crate::areas::{Place, lazy_area};
use crate::audio::AudioFormat;
use crate::clock::{format_date_time, now_ms};
use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::composer_commands::{self, CommandButton, Notice, NoticeEvent, Outcome};
use crate::components::composer_editor;
use crate::components::composer_toolbar::{
  ActiveFormats, FormatAction, FormatToolbar, SendOptionsMenu, format_action_for, move_focus_vertical,
};
use crate::components::emoji_picker::EmojiPicker;
use crate::components::file_drop::{DropContent, DroppedFiles, take_drop, transfer_files};
use crate::components::file_views::blob_url;
use crate::components::icons::{Icon, IconName};
use crate::components::message_actions::QuoteThumbnail;
use crate::components::scheduled_view::refusal_text;
use crate::components::sheet::MenuSurface;
use crate::components::typing_indicator::should_notify_typing;
use crate::components::voice_bar::VoiceButton;
use crate::composer_focus::{self, FocusSituation};
use crate::custom_emoji::CustomEmojiGlyph;
use crate::editor_doc::{BlockFormat, InlineStyle};
use crate::emoji_catalog::{self, SkinTone};
use crate::emoji_support;
use crate::feedback::PendingAction;
use crate::i18n::use_i18n;
use crate::keys::{PASTE_PLAIN, Platform, is_enter, t_with_shortcuts};
use crate::large_files::{self, Handover, Handovers, LargeFile};
use crate::markdown;
use crate::media_formats::{displayable_type, essence, media_type_for, needs_app_thumbnail};
use crate::media_layout::{APP_THUMBNAIL_SIDE, thumbnail_type};
use crate::mention::{self, TriggerKind};
use crate::model::{Conversation, ConversationId, ConversationKind, ThreadId};
use crate::model::{MessageKind, User};
use crate::notifier::{
  GroupMentionReach, group_mention_reach, needs_channel_confirmation, needs_group_confirmation,
};
use crate::paste::{
  PasteKind, needs_shell_for_plain_paste, paste_from_shell, paste_plain_from_shell, plain_paste_text,
};
use crate::raster;
use crate::reactive::SetIfAlive;
use crate::settings::SendMode;
use crate::share_into::ShareInbox;
use crate::shell_drop::{PageFile, ShellFile};
use crate::slash::{self, Parsed};
use crate::state::{AppState, Overlay, SidePanel, use_app_state};
use crate::tab_handover::PERSIST_DRAFTS_EVENT;
use crate::unread_divider::DividerEvent;
use crate::viewport::is_touch_primary;
use crate::voice_recorder::{ComposerKey, VoiceRecorder};

/// How long typing pauses before the draft is stored.
const DRAFT_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(800);

/// How many of the newest messages ↑ searches for the user's last one.
const EDIT_LAST_SCAN: usize = 50;
/// The newest messages that are certainly rendered while the feed follows the bottom.
const ON_SCREEN_ROWS: usize = 3;

/// `keyCode` of a key press the input method handles (all browsers report it while composing).
const IME_KEY_CODE: u32 = 229;

/// Inline styles the toolbar shows a pressed state for.
const INLINE_STYLES: [InlineStyle; 5] = [
  InlineStyle::Bold,
  InlineStyle::Italic,
  InlineStyle::Underline,
  InlineStyle::Strike,
  InlineStyle::Code,
];

/// A file chosen, dropped, pasted or shared that waits for the send.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingFile {
  name: String,
  media_type: String,
  content: FileContent,
  /// Object URL of an image for the thumbnail in the chip; revoked when the file leaves the list.
  maybe_preview_url: Option<String>,
  /// A thumbnail the browser drew for a format the core can't decode (`OutgoingFile`).
  maybe_thumbnail: Option<Vec<u8>>,
  /// How long a video plays, read by the browser along with its poster frame.
  maybe_duration_ms: Option<u64>,
  /// The file's ID in the draft (#1220): it goes up as it is attached and follows the draft to the
  /// user's other devices.
  draft_id: String,
  /// Where the core reads a large file from, once it was handed over for the draft.
  maybe_staged: Option<FileSource>,
  /// The desktop shell's file this one was read from (a drop or a share on Linux), while the content
  /// is still that file's: the shell stages it from disk (`shell_drop::PageFile`, #2659).
  maybe_in_shell: Option<ShellFile>,
}

impl PendingFile {
  /// The file as the core is handed it when its bytes don't go along ([`FileContent::large_file`]),
  /// the shell's own copy where it has one.
  fn large_file(&self) -> Option<LargeFile> {
    match &self.maybe_in_shell {
      Some(file) if large_files::stages_every_file() => Some(LargeFile::InShell(file.clone())),
      _ => self.content.large_file(),
    }
  }
}

/// A small file is read into memory at once; a large one stays the browser's `File` until it is sent
/// (`large_files`), so it never sits in memory whole. In the desktop app a file read into memory
/// still reaches the core as a staged copy, never as bytes in a message to the shell (#2526).
#[derive(Clone, Debug, PartialEq, Eq)]
enum FileContent {
  /// Shared: the composer's list of files is cloned on every change, and 22 dropped photos held
  /// 35 MB that every chip's thumbnail copied again (#2659).
  Read(Arc<[u8]>),
  Large(LargeFile),
  /// Still being read (its thumbnail, a HEIC photo as JPEG): the chip shows at once, so a send
  /// right away takes the file, as a large one (#2387).
  Reading(web_sys::File),
}

impl FileContent {
  /// The file as the core is handed it when its bytes don't go along: one not read into memory, or
  /// any file in the desktop app, which stages it (`large_files::stages_every_file`).
  fn large_file(&self) -> Option<LargeFile> {
    match self {
      Self::Read(bytes) if large_files::stages_every_file() => {
        large_files::in_memory(bytes).map(LargeFile::Picked)
      },
      Self::Read(_) => None,
      Self::Large(file) => Some(file.clone()),
      Self::Reading(file) => Some(LargeFile::Picked(file.clone())),
    }
  }
}

/// Largest picture read whole only for the chip's thumbnail; bigger ones go without.
const MAX_THUMBNAIL_READ_BYTES: u64 = 32 * 1024 * 1024;

thread_local! {
  /// Held while an attached file is read and its thumbnail made: one file at a time, so a drop of
  /// 22 photos doesn't copy 35 MB into the page at once (#2659). The chips show at once anyway.
  static READ_TURN: Rc<futures_util::lock::Mutex<()>> = Rc::new(futures_util::lock::Mutex::new(()));
}

/// One line in the picker under the input.
#[derive(Clone, Debug, PartialEq)]
struct Suggestion {
  /// What replaces the typed word: after the `@` or `/`, or the whole `:word` for an emoji.
  insert: String,
  label: String,
  detail: String,
  person: Option<User>,
  /// A workspace emoji (issue #207): its picture leads the line.
  maybe_custom: Option<teamcraft_proto::CustomEmojiRef>,
  /// The typed word already is this suggestion (`/shrug`): Enter sends instead of completing.
  is_exact: bool,
}

const MAX_SUGGESTIONS: usize = 8;

/// Whether `list` shows the same entries as `shown`, so the selected one stays selected.
fn is_same_list(shown: &[Suggestion], list: &[Suggestion]) -> bool {
  shown.len() == list.len() && shown.iter().zip(list).all(|(a, b)| a.label == b.label)
}

/// The workspace's emoji whose shortcode contains what was typed after `:` (issue #207), prefix
/// matches first; they come before the built-in ones. Picking one types its `:shortcode:`.
fn custom_emoji_suggestions(query: &str, set: &CustomEmojiSet) -> Vec<Suggestion> {
  set
    .search(query)
    .into_iter()
    .take(MAX_SUGGESTIONS)
    .map(|emoji| Suggestion {
      insert: emoji.text(),
      label: emoji.text(),
      detail: String::new(),
      person: None,
      maybe_custom: Some(emoji.reference()),
      is_exact: false,
    })
    .collect()
}

/// Emoji whose shortcode or name starts with what was typed after `:`, in the user's skin tone;
/// only those the device's font draws. The ones used recently (`recent`, newest first, as the
/// pickers keep them) come first, then the catalog's order (#2063).
fn emoji_suggestions(query: &str, tone: SkinTone, recent: &[String]) -> Vec<Suggestion> {
  let maybe_newest = emoji_support::newest_drawable();
  let mut drawn: Vec<(&emoji_catalog::CatalogEmoji, &'static str)> = emoji_catalog::search(query)
    .into_iter()
    .filter(|entry| emoji_support::can_draw(entry, maybe_newest))
    .map(|entry| {
      let emoji = if emoji_support::can_draw_skin_tones(entry, maybe_newest) {
        entry.with_skin_tone(tone)
      } else {
        entry.emoji
      };
      (entry, emoji)
    })
    .collect();
  // Stable: what was not used recently keeps the catalog's relevance order.
  drawn.sort_by_key(|(entry, emoji)| {
    recent
      .iter()
      .position(|used| used == emoji || used == entry.emoji)
      .unwrap_or(usize::MAX)
  });
  drawn
    .into_iter()
    .take(MAX_SUGGESTIONS)
    .map(|(entry, emoji)| Suggestion {
      insert: emoji.to_owned(),
      label: entry
        .shortcode()
        .map_or_else(|| emoji.to_owned(), |code| format!("{emoji} :{code}:")),
      detail: String::new(),
      person: None,
      maybe_custom: None,
      is_exact: false,
    })
    .collect()
}

/// What the picker shows for the built-in mentions, translated.
struct BuiltInLabels {
  channel: String,
  admins: String,
}

/// People and groups whose name starts with, or contains, what was typed after `@`.
fn mention_suggestions(
  query: &str,
  people: &[User],
  groups: &[MentionableGroup],
  labels: &BuiltInLabels,
) -> Vec<Suggestion> {
  let needle = query.to_lowercase();
  let rank = |names: &[&str]| -> Option<u8> {
    names
      .iter()
      .map(|name| name.to_lowercase())
      .filter_map(|name| {
        if name.starts_with(&needle) {
          Some(0)
        } else if name.contains(&needle) {
          Some(1)
        } else {
          None
        }
      })
      .min()
  };
  let mut ranked: Vec<(u8, Suggestion)> = Vec::new();
  if "channel".starts_with(&needle) {
    ranked.push((
      0,
      Suggestion {
        insert: "channel".to_owned(),
        label: "@channel".to_owned(),
        detail: labels.channel.clone(),
        person: None,
        maybe_custom: None,
        is_exact: false,
      },
    ));
  }
  for user in people.iter().filter(|user| !user.is_bot) {
    if let Some(score) = rank(&[&user.username, &user.display_name]) {
      ranked.push((
        score,
        Suggestion {
          insert: user.username.clone(),
          label: user.display_name.clone(),
          detail: match &user.maybe_organization {
            Some(organization) => format!("@{} · {organization}", user.username),
            None => format!("@{}", user.username),
          },
          person: Some(user.clone()),
          maybe_custom: None,
          is_exact: false,
        },
      ));
    }
  }
  for group in groups {
    let name = match group.kind {
      MentionableGroupKind::Custom => &group.name,
      MentionableGroupKind::Admins => &labels.admins,
    };
    if let Some(score) = rank(&[&group.handle, name]) {
      ranked.push((
        score,
        Suggestion {
          insert: group.handle.clone(),
          label: name.clone(),
          detail: format!("@{}", group.handle),
          person: None,
          maybe_custom: None,
          is_exact: false,
        },
      ));
    }
  }
  ranked.sort_by_key(|(score, suggestion)| (*score, suggestion.label.to_lowercase()));
  ranked
    .into_iter()
    .map(|(_, suggestion)| suggestion)
    .take(MAX_SUGGESTIONS)
    .collect()
}

/// Channels the user can see whose name starts with, or else contains, what was typed after `#`.
/// Picking one inserts a link to it ([`teamcraft_client_api::markdown::PERMALINK_PREFIX`]).
fn channel_suggestions(query: &str, channels: &[Conversation]) -> Vec<Suggestion> {
  let needle = query.to_lowercase();
  let mut ranked: Vec<(u8, &Conversation)> = channels
    .iter()
    .filter(|channel| {
      matches!(channel.kind, ConversationKind::Public | ConversationKind::Private) && !channel.is_archived
    })
    .filter_map(|channel| {
      let name = channel.name.to_lowercase();
      if name.starts_with(&needle) {
        Some((0, channel))
      } else {
        name.contains(&needle).then_some((1, channel))
      }
    })
    .collect();
  ranked.sort_by_key(|(score, channel)| (*score, channel.name.to_lowercase()));
  ranked
    .into_iter()
    .take(MAX_SUGGESTIONS)
    .map(|(_, channel)| Suggestion {
      insert: format!("{}{}", markdown::PERMALINK_PREFIX, channel.id),
      label: format!("#{}", channel.name),
      detail: String::new(),
      person: None,
      maybe_custom: None,
      is_exact: false,
    })
    .collect()
}

/// A send that would notify many people and waits for a confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LargeMention {
  /// `@channel` and friends: how many people are in the conversation.
  Channel(usize),
  /// Group mentions: how many people they notify.
  Groups(usize),
}

impl LargeMention {
  fn text(self, i18n: crate::i18n::I18n) -> String {
    match self {
      Self::Channel(members) => i18n.t_with("composer-confirm-channel", &[("count", &members.to_string())]),
      Self::Groups(notified) if notified > DEFAULT_MAX_MENTIONS_PER_MESSAGE => i18n.t_with(
        "composer-confirm-group-capped",
        &[
          ("count", &notified.to_string()),
          ("cap", &DEFAULT_MAX_MENTIONS_PER_MESSAGE.to_string()),
        ],
      ),
      Self::Groups(notified) => i18n.t_with("composer-confirm-group", &[("count", &notified.to_string())]),
    }
  }
}

/// Who a text's group mentions reach in the conversation.
fn mention_reach(state: AppState, conversation: ConversationId, text: &str) -> GroupMentionReach {
  if !text.contains('@') {
    return GroupMentionReach::default();
  }
  group_mention_reach(
    text,
    &state.read(|backend| backend.mentionable_groups(conversation)),
  )
}

/// Whether sending `text` notifies more people than the user wants to without being asked.
fn large_mention(state: AppState, conversation: ConversationId, text: &str) -> Option<LargeMention> {
  let threshold = state
    .settings
    .prefs
    .get_untracked()
    .notifications
    .confirm_channel_over;
  let members = state
    .read(|backend| backend.conversation(conversation))
    .map_or(0, |conv| conv.member_ids.len());
  if needs_channel_confirmation(text, members, threshold) {
    return Some(LargeMention::Channel(members));
  }
  let reach = mention_reach(state, conversation, text);
  needs_group_confirmation(&reach, threshold).then_some(LargeMention::Groups(reach.notified.len()))
}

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
  // Thread replies can also be posted to the conversation itself.
  let also_send_to_channel = RwSignal::new(false);
  // Only a channel's thread reply can also go to the channel: in a direct or group conversation
  // everybody already sees the thread, so the choice would mean nothing.
  let maybe_channel_name = move || {
    state
      .read(|backend| backend.conversation(conversation))
      .filter(|conv| conv.has_channel_settings())
      .map(|conv| format!("#{}", conv.name))
  };
  let editor = NodeRef::<html::Div>::new();
  let file_input = NodeRef::<html::Input>::new();
  let media_input = NodeRef::<html::Input>::new();
  let camera_input = NodeRef::<html::Input>::new();
  let is_empty = RwSignal::new(true);
  let attachments = RwSignal::new(Vec::<PendingFile>::new());
  let upload_error = RwSignal::new(None::<String>);
  let notice = RwSignal::new(None::<Notice>);
  let close_notice = move |event: NoticeEvent| {
    if notice.with_untracked(|shown| shown.as_ref().is_some_and(|shown| shown.closes_on(event))) {
      notice.set(None);
    }
  };
  // People in the mentioned groups the message won't reach because they aren't in the conversation.
  let outside_members = RwSignal::new(0_u32);
  let suggestions = RwSignal::new(Vec::<Suggestion>::new());
  let selected_suggestion = RwSignal::new(0_usize);
  let indexed_suggestions = Memo::new(move |_| {
    suggestions
      .get()
      .into_iter()
      .enumerate()
      .collect::<Vec<(usize, Suggestion)>>()
  });
  let has_just_composed = StoredValue::new(false);
  let on_composition_end = move |_| {
    has_just_composed.set_value(true);
    // Cleared once the task that ended the composition is over.
    set_timeout(
      move || {
        has_just_composed.try_set_value(false);
      },
      std::time::Duration::ZERO,
    );
  };
  let show_formatting = Memo::new(move |_| state.settings.prefs.get().composer.show_formatting);
  let active_formats = RwSignal::new(ActiveFormats::default());
  // The editor's selection while a dialog, menu or picker has the focus.
  let saved_selection = StoredValue::new_local(None::<web_sys::Range>);
  // The link dialog: what was selected when it opened, and its fields.
  let is_link_open = RwSignal::new(false);
  let link_original = StoredValue::new(String::new());
  let link_label = RwSignal::new(String::new());
  let link_url = RwSignal::new(String::new());
  let is_link_invalid = RwSignal::new(false);
  let link_url_input = NodeRef::<html::Input>::new();
  let attach_menu = NodeRef::<html::Div>::new();
  let is_attach_menu_open = RwSignal::new(false);
  let is_send_menu_open = RwSignal::new(false);
  let priority = RwSignal::new(MessagePriority::Normal);
  let is_silent = RwSignal::new(false);
  let wants_acknowledgement = RwSignal::new(false);
  let editor_id = format!(
    "composer-{conversation}-{}",
    maybe_thread.map_or_else(String::new, |thread| thread.to_string())
  );
  let suggestions_id = StoredValue::new(format!("{editor_id}-suggestions"));
  let editor_id = StoredValue::new(editor_id);

  // The picture being edited before it is sent (#1354), by its place in the list.
  let editing = RwSignal::new(None::<usize>);
  let attachment_list = move || {
    attachments
      .get()
      .into_iter()
      .enumerate()
      .map(|(index, file)| {
        let is_editable = is_editable_picture(&file);
        let is_picture = essence(&file.media_type).starts_with("image/");
        (index, file.name, file.maybe_preview_url, is_editable, is_picture)
      })
      .collect::<Vec<(usize, String, Option<String>, bool, bool)>>()
  };
  // Thumbnails of files that were removed free their object URL. Those of sent files were handed
  // to their message's row (`local_previews`), which frees them.
  let handed_over = StoredValue::new(Vec::<String>::new());
  Effect::new(move |previous: Option<Vec<String>>| {
    let current: Vec<String> = attachments.with(|list| {
      list
        .iter()
        .filter_map(|file| file.maybe_preview_url.clone())
        .collect()
    });
    let gone = previous
      .unwrap_or_default()
      .into_iter()
      .filter(|url| !current.contains(url));
    for url in gone {
      let was_handed_over = handed_over
        .try_update_value(|handed| {
          let before = handed.len();
          handed.retain(|kept| *kept != url);
          handed.len() != before
        })
        .unwrap_or(false);
      if !was_handed_over {
        drop(web_sys::Url::revoke_object_url(&url));
      }
    }
    current
  });

  // Files go up with the draft as they are attached (#1220): the draft keeps them after this
  // composer closes and on the user's other devices. One removed here leaves the draft; one sent
  // was taken by its message. `gone_ids` keeps both from showing again while the core catches up.
  let gone_ids = StoredValue::new(Vec::<String>::new());
  // A large file is handed over once; a send before that is done joins it (#2364).
  let handovers = StoredValue::new_local(Handovers::default());
  let attach_to_draft = move |file: PendingFile| {
    if let Some(upload) = draft_upload(&file) {
      state.write(|backend| {
        backend.attach_draft_files(
          conversation,
          maybe_thread,
          vec![upload],
          DraftFileTravel::WithDraft,
        )
      });
      return;
    }
    let Some(picked) = file.large_file() else {
      return;
    };
    let Some(handover) =
      handovers.try_update_value(|running| running.join(&file.draft_id, || large_files::hand_over(picked)))
    else {
      return;
    };
    leptos::task::spawn_local(async move {
      let source = match handover.await {
        Ok(source) => source,
        // Sent as before then: the send hands the file over itself.
        Err(error) => return tracing::warn!(%error, "a large file could not be handed over for the draft"),
      };
      let mut staged = file;
      staged.maybe_staged = Some(source);
      // Removed or sent meanwhile: the draft doesn't take it.
      let is_waiting = attachments.try_update(|list| {
        let found = list
          .iter_mut()
          .find(|waiting| waiting.draft_id == staged.draft_id);
        found
          .map(|waiting| waiting.maybe_staged.clone_from(&staged.maybe_staged))
          .is_some()
      });
      if is_waiting == Some(true)
        && let Some(upload) = draft_upload(&staged)
      {
        state.try_write(|backend| {
          backend.attach_draft_files(
            conversation,
            maybe_thread,
            vec![upload],
            DraftFileTravel::WithDraft,
          )
        });
      }
    });
  };
  Effect::new(move |previous: Option<Vec<String>>| {
    let current: Vec<PendingFile> = attachments.get();
    let known = previous.unwrap_or_default();
    for id in known
      .iter()
      .filter(|id| !current.iter().any(|file| &file.draft_id == *id))
    {
      handovers.update_value(|running| running.forget(id));
      if !gone_ids.with_value(|gone| gone.contains(id)) {
        gone_ids.update_value(|gone| gone.push(id.clone()));
        state.write(|backend| backend.remove_draft_file(conversation, maybe_thread, id));
      }
    }
    for file in current.iter().filter(|file| !known.contains(&file.draft_id)) {
      untrack(|| attach_to_draft(file.clone()));
    }
    current.into_iter().map(|file| file.draft_id).collect()
  });
  // The draft's files as the core has them: those attached on another device, or before this
  // composer opened, show beside the ones picked here.
  let draft_files = Memo::new(move |_| state.read(|backend| backend.draft_files(conversation, maybe_thread)));
  let other_files = Memo::new(move |_| {
    draft_files
      .get()
      .into_iter()
      .filter(|item| !attachments.with(|list| list.iter().any(|file| file.draft_id == item.id)))
      .filter(|item| !gone_ids.with_value(|gone| gone.contains(&item.id)))
      .collect::<Vec<DraftFileItem>>()
  });
  let has_files =
    move || !attachments.with(Vec::is_empty) || other_files.with(|files| files.iter().any(is_sendable));
  let has_files_untracked = move || untrack(has_files);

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

  // Drafts sync across devices: restore once the stored one arrives, store while typing. A draft
  // that arrives after the user typed, sent or cleared here is older than the editor (#977).
  let draft_restore = StoredValue::new(DraftRestore::Waiting);
  let draft_save = StoredValue::new(DraftSave::default());
  // Once per editor: the editing commands make the browser lay out the page, so not on every change
  // of the backend (#1050, each page of messages scrolled to was one).
  Effect::new(move |_| {
    if editor.get().is_some() {
      composer_editor::prepare();
    }
  });
  Effect::new(move |_| {
    let stored = state.read(|backend| backend.draft(conversation, maybe_thread));
    if draft_restore.get_value() == DraftRestore::Settled {
      return;
    }
    let Some(element) = editor.get() else { return };
    if let Some(text) = draft_restore.get_value().take(stored) {
      draft_restore.set_value(DraftRestore::Settled);
      if composer_editor::is_blank(&element) {
        composer_editor::set_markdown(&element, &text);
        is_empty.set(composer_editor::is_blank(&element));
        // A preview lost to a restart, or of a draft from another device, is made now.
        untrack(|| state.write(|backend| backend.update_composer_link(conversation, maybe_thread, &text)));
      }
    }
  });
  // Reads the whole draft, so only after typing pauses.
  let store_draft_now = move || {
    let text = editor
      .try_get_untracked()
      .flatten()
      .map(|element| composer_editor::markdown(&element))
      .unwrap_or_default();
    state.try_write(|backend| {
      backend.set_draft(conversation, maybe_thread, &text);
      // The pause in typing is the preview's debounce too (#2073).
      backend.update_composer_link(conversation, maybe_thread, &text);
    });
    if text.contains('@') {
      if let Some(groups) = state.try_read(|backend| backend.mentionable_groups(conversation)) {
        outside_members.try_set(group_mention_reach(&text, &groups).outside_count);
      }
    } else {
      outside_members.try_set(0);
    }
  };
  let save_draft = move || {
    draft_restore.set_value(DraftRestore::Settled);
    let Some(edit) = draft_save.try_update_value(DraftSave::edit) else {
      return;
    };
    set_timeout(
      move || {
        // The composer may be gone by then: its cleanup stored the draft, `try_*` skips this.
        if draft_save.try_update_value(|save| save.take_due(edit)) == Some(true) {
          store_draft_now();
        }
      },
      DRAFT_SAVE_DELAY,
    );
  };
  // A draft still waiting for the typing pause is stored now when the page goes (hidden, closed,
  // another tab takes over, #744) or this composer does (another conversation, the thread closes),
  // or the last words typed would be lost (#1220). Nothing is written when nothing waits.
  let flush_draft = move || {
    if draft_save.try_update_value(DraftSave::take_pending) == Some(true) {
      store_draft_now();
    }
  };
  let on_persist = window_event_listener_untyped(PERSIST_DRAFTS_EVENT, move |_| flush_draft());
  on_cleanup(move || {
    on_persist.remove();
    flush_draft();
  });
  let refresh_formats = move || {
    if !show_formatting.get_untracked() {
      return;
    }
    let Some(element) = editor.get_untracked() else {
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
    active_formats.set(formats);
  };

  let clear_editor = move || {
    if let Some(element) = editor.get_untracked() {
      composer_editor::clear(&element);
    }
    suggestions.set(Vec::new());
    outside_members.set(0);
    is_empty.set(true);
    active_formats.set(ActiveFormats::default());
    draft_restore.set_value(DraftRestore::Settled);
    draft_save.update_value(DraftSave::settle);
    state.write(|backend| backend.set_draft(conversation, maybe_thread, ""));
  };

  // A message with @channel or a group mention notifying many people waits here until the user
  // confirms.
  let pending_confirm = RwSignal::new(None::<LargeMention>);
  let send_checked = move |is_confirmed: bool| {
    let Some(element) = editor.get_untracked() else {
      return;
    };
    let mut text = composer_editor::markdown(&element);
    if text.trim().is_empty() && !has_files_untracked() {
      return;
    }
    // A file the server held too long is gone: the user decides, nothing goes out without it unsaid.
    if other_files.with_untracked(|files| files.iter().any(|item| item.state == DraftFileState::Expired)) {
      upload_error.set(Some(i18n.t("composer-draft-files-expired")));
      return;
    }
    // Slash commands run on the client; a command that sends something falls through to the send.
    if !has_files_untracked() {
      match slash::parse(&text) {
        Parsed::Invalid(error) => {
          notice.set(Some(Notice::Text(composer_commands::explain_error(i18n, &error))));
          return;
        },
        Parsed::Command(command) => {
          let outcome = composer_commands::run(state, i18n, conversation, command);
          let sends = match outcome {
            Outcome::Send(body) => {
              text = body;
              notice.set(None);
              true
            },
            Outcome::Refused(reason) => {
              notice.set(Some(Notice::Text(reason)));
              return;
            },
            Outcome::Notice(shown) => {
              notice.set(Some(shown));
              false
            },
            Outcome::Done => {
              notice.set(None);
              false
            },
          };
          if !sends {
            clear_editor();
            state.write(|backend| backend.update_composer_link(conversation, maybe_thread, ""));
            return;
          }
        },
        Parsed::Message(message) => text = message,
      }
    }
    if state.settings.prefs.get_untracked().composer.convert_emoticons {
      text = crate::emoji::convert(&text);
    }
    if !is_confirmed && let Some(large) = large_mention(state, conversation, &text) {
      pending_confirm.set(Some(large));
      return;
    }
    pending_confirm.set(None);
    let mut files = Vec::new();
    let mut large = Vec::new();
    let local = attachments.get_untracked();
    let others: Vec<DraftFileItem> = other_files
      .get_untracked()
      .into_iter()
      .filter(is_sendable)
      .collect();
    gone_ids.update_value(|gone| {
      gone.extend(local.iter().map(|file| file.draft_id.clone()));
      gone.extend(others.iter().map(|item| item.id.clone()));
    });
    // The row of the message shows the chips' pictures until its own are there (#2269).
    for file in &local {
      if let Some(url) = &file.maybe_preview_url {
        crate::local_previews::offer(&file.draft_id, url.clone());
        handed_over.update_value(|handed| handed.push(url.clone()));
      }
    }
    // The core takes the draft's upload where it has one, and reads the file named here otherwise.
    for file in local {
      if let Some(upload) = draft_upload(&file) {
        files.push(upload);
      } else if let Some(picked) = file.large_file() {
        let start = || large_files::hand_over(picked.clone());
        let handover = match handovers.try_update_value(|running| running.take(&file.draft_id, start)) {
          Some(handover) => handover,
          None => large_files::hand_over(picked.clone()).shared(),
        };
        large.push((
          OutgoingFile {
            file_name: file.name,
            media_type: file.media_type,
            source: large_files::stand_in(&picked),
            maybe_thumbnail: file.maybe_thumbnail,
            maybe_duration_ms: file.maybe_duration_ms,
            maybe_waveform: None,
            maybe_draft_id: Some(file.draft_id),
            maybe_motion: None,
          },
          handover,
        ));
      }
    }
    files.extend(others.iter().map(from_draft));
    let body = text;
    // The core compares the text sent with the one its preview is for: a link changed in the last
    // pause goes out without a preview, never with one nobody saw (#2073).
    state.write(|backend| backend.update_composer_link(conversation, maybe_thread, &body));
    let maybe_reply = state
      .reply_target
      .get_untracked()
      .filter(|target| target.conversation == conversation);
    let maybe_reply_attachment = maybe_reply
      .as_ref()
      .and_then(|target| target.maybe_image.as_ref())
      .map(|image| image.attachment);
    let maybe_reply_to = maybe_reply.map(|target| target.message);
    state.reply_target.set(None);
    let mut message = OutgoingMessage {
      maybe_client_message_id: None,
      conversation,
      maybe_thread,
      body,
      maybe_reply_to,
      maybe_reply_attachment,
      priority: priority.get_untracked(),
      wants_acknowledgement: wants_acknowledgement.get_untracked(),
      is_silent: is_silent.get_untracked(),
      also_send_to_channel: maybe_thread.is_some()
        && maybe_channel_name().is_some()
        && also_send_to_channel.get_untracked(),
      files,
      link_preview: OutgoingLinkPreview::AsShown,
    };
    if large.is_empty() {
      state.write(|backend| backend.send_message(message));
    } else {
      // Large files are handed to the core first (staged or registered), joining the draft's
      // handover where one runs (#2364). The row shows now, with stand-ins for them; the message
      // follows once they are handed over.
      let (stand_ins, handovers): (Vec<OutgoingFile>, Vec<Handover>) = large.into_iter().unzip();
      message.files.extend(stand_ins);
      state.write(|backend| backend.show_before_send(&mut message));
      leptos::task::spawn_local(async move {
        send_after_handover(state, message, handovers, |file_name| {
          let text = i18n.t_with("composer-file-unstaged", &[("name", file_name)]);
          upload_error.set_if_alive(Some(text));
        })
        .await;
      });
    }
    clear_editor();
    close_notice(NoticeEvent::Sent);
    also_send_to_channel.set(false);
    priority.set(MessagePriority::Normal);
    is_silent.set(false);
    wants_acknowledgement.set(false);
    attachments.set(Vec::new());
    if maybe_thread.is_none() {
      state.jump_to_latest.update(|value| *value += 1);
      // A thread reply reads the thread (thread_panel.rs), not the conversation's feed.
      state.mark_read_on_send(conversation);
    }
    state.divider_event(conversation, DividerEvent::Sent);
  };
  let send = move || send_checked(false);

  // "Send later": the same way out of the composer, to the server to hold instead of the outbox
  // (docs/scheduled-messages.md). `pending_schedule` holds the time while @channel waits for its
  // confirmation. `schedule_attempt` is this text's message ID until the server took it, so a retry
  // after a lost answer holds one message (forms.md).
  let pending_schedule = RwSignal::new(None::<i64>);
  let schedule_attempt = StoredValue::new(None::<(String, ClientMessageId)>);
  let scheduling = PendingAction::new();
  let schedule_checked = move |due_at: i64, is_confirmed: bool| {
    let Some(element) = editor.get_untracked() else {
      return;
    };
    is_send_menu_open.set(false);
    let mut text = match slash::parse(&composer_editor::markdown(&element)) {
      Parsed::Invalid(error) => {
        notice.set(Some(Notice::Text(composer_commands::explain_error(i18n, &error))));
        return;
      },
      Parsed::Command(_) => {
        notice.set(Some(Notice::Text(i18n.t("schedule-no-command"))));
        return;
      },
      Parsed::Message(message) => message,
    };
    if state.settings.prefs.get_untracked().composer.convert_emoticons {
      text = crate::emoji::convert(&text);
    }
    let overview = state.read(|backend| backend.scheduled_overview());
    let refusals = ScheduleCheck {
      body: &text,
      due_at,
      server_now: overview.server_now,
      waiting: overview.messages.len(),
      is_new: true,
    }
    .refusals(&overview.policy);
    if let Some(refusal) = refusals.first() {
      notice.set(Some(Notice::Text(refusal_text(i18n, *refusal, &overview.policy))));
      return;
    }
    if !is_confirmed && let Some(large) = large_mention(state, conversation, &text) {
      pending_schedule.set(Some(due_at));
      pending_confirm.set(Some(large));
      return;
    }
    pending_confirm.set(None);
    pending_schedule.set(None);
    let maybe_reply = state
      .reply_target
      .get_untracked()
      .filter(|target| target.conversation == conversation);
    let maybe_reply_attachment = maybe_reply
      .as_ref()
      .and_then(|target| target.maybe_image.as_ref())
      .map(|image| image.attachment);
    let maybe_reply_to = maybe_reply.map(|target| target.message);
    let id = schedule_attempt
      .get_value()
      .filter(|(attempted, _)| *attempted == text)
      .map_or_else(ClientMessageId::random, |(_, id)| id);
    schedule_attempt.set_value(Some((text.clone(), id)));
    state.write(|backend| backend.update_composer_link(conversation, maybe_thread, &text));
    let message = OutgoingMessage {
      maybe_client_message_id: Some(id),
      conversation,
      maybe_thread,
      body: text,
      maybe_reply_to,
      maybe_reply_attachment,
      priority: priority.get_untracked(),
      wants_acknowledgement: wants_acknowledgement.get_untracked(),
      is_silent: is_silent.get_untracked(),
      also_send_to_channel: maybe_thread.is_some()
        && maybe_channel_name().is_some()
        && also_send_to_channel.get_untracked(),
      files: Vec::new(),
      link_preview: OutgoingLinkPreview::AsShown,
    };
    // The server takes it or refuses it: the text stays here until it did.
    scheduling.run_and_then(
      || state.write(|backend| backend.schedule_message(message, due_at)),
      move || {
        schedule_attempt.set_value(None);
        state.reply_target.set(None);
        clear_editor();
        also_send_to_channel.set(false);
        priority.set(MessagePriority::Normal);
        is_silent.set(false);
        wants_acknowledgement.set(false);
        let time = format_date_time(due_at, i18n.locale().tag());
        notice.set(Some(Notice::Text(
          i18n.t_with("schedule-done", &[("time", &time)]),
        )));
      },
    );
  };

  // Voice messages (#204): the take goes out as a message of its own, with the reply and the
  // send options the composer holds; the text in the input stays.
  let voice_key = ComposerKey {
    conversation,
    maybe_thread,
  };
  let voice_policy = state.read(|backend| backend.voice_message_policy());
  let can_record = voice_policy.enabled && VoiceRecorder::is_supported();
  let voice_max_seconds = voice_policy.max_seconds();
  // A thread panel that closes takes its recording's microphone along; the take stays.
  on_cleanup(move || state.voice.interrupt_for(voice_key, RecordingStop::Left));
  let send_voice = move || {
    let maybe_reply = state
      .reply_target
      .get_untracked()
      .filter(|target| target.conversation == conversation);
    let maybe_reply_attachment = maybe_reply
      .as_ref()
      .and_then(|target| target.maybe_image.as_ref())
      .map(|image| image.attachment);
    let mut message = OutgoingMessage {
      maybe_client_message_id: None,
      conversation,
      maybe_thread,
      body: String::new(),
      maybe_reply_to: maybe_reply.map(|target| target.message),
      maybe_reply_attachment,
      priority: priority.get_untracked(),
      wants_acknowledgement: wants_acknowledgement.get_untracked(),
      is_silent: is_silent.get_untracked(),
      also_send_to_channel: maybe_thread.is_some()
        && maybe_channel_name().is_some()
        && also_send_to_channel.get_untracked(),
      files: Vec::new(),
      // A voice message has no text, and the draft's preview stays with the draft.
      link_preview: OutgoingLinkPreview::MadeOnSend,
    };
    leptos::task::spawn_local(async move {
      match state.voice.take_file().await {
        Ok(None) => {},
        Ok(Some(file)) => {
          message.files.push(file);
          state.reply_target.try_set(None);
          priority.try_set(MessagePriority::Normal);
          is_silent.try_set(false);
          wants_acknowledgement.try_set(false);
          state.try_write(|backend| backend.send_message(message));
          if maybe_thread.is_none() {
            state.jump_to_latest.try_update(|value| *value += 1);
            state.mark_read_on_send(conversation);
          }
          state.divider_event(conversation, DividerEvent::Sent);
        },
        Err(error) => {
          tracing::warn!(%error, "a voice message was not handed to the core");
          upload_error.set_if_alive(Some(i18n.t("voice-send-failed")));
        },
      }
    });
  };

  // The picker under the input: people and user groups after `@`, commands after a leading `/`. It
  // looks at the text node at the caret only.
  let refresh_suggestions = move || {
    let Some(element) = editor.get_untracked() else {
      return;
    };
    let Some(caret) = composer_editor::caret_text(&element) else {
      suggestions.set(Vec::new());
      return;
    };
    // A command only at the very start of the message.
    let found = mention::trigger(&caret.before, caret.before.encode_utf16().count()).filter(|found| {
      found.kind != TriggerKind::Command
        || (caret.window_start == 0 && composer_editor::is_first_text(&element, &caret.node))
    });
    let Some(found) = found else {
      suggestions.set(Vec::new());
      return;
    };
    let list = match found.kind {
      TriggerKind::Command => {
        slash::matching_commands(&found.query, composer_commands::context(state, conversation))
          .into_iter()
          .map(|(name, usage)| Suggestion {
            insert: name.to_owned(),
            label: format!("/{name} {usage}").trim_end().to_owned(),
            detail: String::new(),
            person: None,
            maybe_custom: None,
            is_exact: name == found.query.to_lowercase(),
          })
          .collect()
      },
      TriggerKind::Mention => {
        let people = state.read(|backend| backend.users());
        let groups = state.read(|backend| backend.mentionable_groups(conversation));
        let labels = BuiltInLabels {
          channel: i18n.t("mention-channel"),
          admins: i18n.t("mention-admins"),
        };
        mention_suggestions(&found.query, &people, &groups, &labels)
      },
      TriggerKind::Channel => {
        let channels = state.read(|backend| {
          backend
            .spaces()
            .into_iter()
            .flat_map(|space| backend.space_conversations(space.id))
            .collect::<Vec<_>>()
        });
        channel_suggestions(&found.query, &channels)
      },
      TriggerKind::Emoji => {
        crate::custom_emoji::want_set(state);
        let set = state.read(|backend| backend.custom_emoji());
        let mut list = custom_emoji_suggestions(&found.query, &set);
        list.extend(emoji_suggestions(
          &found.query,
          state.settings.emoji_skin_tone.get_untracked(),
          &state.settings.recent_emoji.get_untracked(),
        ));
        list.truncate(MAX_SUGGESTIONS);
        list
      },
    };
    // The caret moving inside the same query (arrow keys, a click) keeps the selection (#690); a
    // new list starts at its first entry.
    if !suggestions.with_untracked(|shown| is_same_list(shown, &list)) {
      selected_suggestion.set(0);
    }
    suggestions.set(list);
  };
  // The others see that the user writes (#733), unless they turned that off (Settings > Privacy);
  // not in the notes to self, where nobody else is.
  let is_notes_to_self = untrack(|| {
    state
      .read(|backend| backend.conversation(conversation))
      .is_some_and(|conv| conv.is_notes_to_self)
  });
  let last_typing_ms = StoredValue::new(None::<i64>);
  let announce_typing = move || {
    if is_notes_to_self
      || !state
        .settings
        .prefs
        .with_untracked(|prefs| prefs.privacy.share_typing)
    {
      return;
    }
    let now = now_ms();
    if !should_notify_typing(is_empty.get_untracked(), now, last_typing_ms.get_value()) {
      return;
    }
    last_typing_ms.set_value(Some(now));
    // Changes nothing to read: no revision bump, as for the activity reports.
    state.read(|backend| backend.notify_typing(conversation, maybe_thread));
  };
  let after_edit = move || {
    if let Some(element) = editor.get_untracked() {
      is_empty.set(composer_editor::is_blank(&element));
    }
    announce_typing();
    save_draft();
    refresh_formats();
  };
  // Text that goes in exactly as it is (a plain paste, dropped text). `insertText` fires `input` for
  // each line, which must not run the typed-Markdown shortcuts on it.
  let is_inserting_literal = StoredValue::new(false);
  let insert_literal = move |text: &str| {
    is_inserting_literal.set_value(true);
    composer_editor::insert_text(text);
    is_inserting_literal.set_value(false);
    after_edit();
    refresh_suggestions();
  };
  // The key press being handled is "paste without formatting"; its `paste` event follows at once.
  let is_plain_paste = StoredValue::new(false);
  let accept_suggestion = move |index: usize| {
    let Some(chosen) = suggestions.with_untracked(|list| list.get(index).cloned()) else {
      return;
    };
    let Some(element) = editor.get_untracked() else {
      return;
    };
    drop(element.focus());
    if let Some(caret) = composer_editor::caret_text(&element)
      && let Some(found) = mention::trigger(&caret.before, caret.before.encode_utf16().count())
    {
      if found.kind == TriggerKind::Channel {
        let start = caret.window_start + found.start;
        composer_editor::replace_in_text_with_link(
          &caret.node,
          start,
          caret.offset,
          &chosen.insert,
          &chosen.label,
        );
        composer_editor::insert_text(" ");
        after_edit();
        suggestions.set(Vec::new());
        return;
      }
      let replacement = match found.kind {
        TriggerKind::Mention => format!("@{} ", chosen.insert),
        TriggerKind::Command => format!("/{} ", chosen.insert),
        TriggerKind::Channel => return,
        TriggerKind::Emoji => {
          state.settings.remember_emoji(&chosen.insert);
          format!("{} ", chosen.insert)
        },
      };
      let start = caret.window_start + found.start;
      composer_editor::replace_in_text(&caret.node, start, caret.offset, &replacement);
      after_edit();
    }
    suggestions.set(Vec::new());
  };

  // Toolbar buttons and shortcuts. A button that took the focus gives it back with the selection.
  let focus_editor = move || {
    let element = editor.get_untracked()?;
    let is_focused = web_sys::window()
      .and_then(|window| window.document())
      .and_then(|document| document.active_element())
      .is_some_and(|active| active == **element);
    if !is_focused {
      saved_selection.with_value(|range| composer_editor::restore_selection(&element, range.as_ref()));
    }
    Some(element)
  };
  let open_link_dialog = move || {
    let Some(element) = focus_editor() else {
      return;
    };
    saved_selection.set_value(composer_editor::save_selection(&element));
    let selected = composer_editor::selected_text();
    let maybe_url = markdown::is_allowed_link(selected.trim()).then(|| selected.trim().to_owned());
    link_original.set_value(selected.clone());
    link_label.set(if maybe_url.is_some() {
      String::new()
    } else {
      selected
    });
    link_url.set(maybe_url.unwrap_or_default());
    is_link_invalid.set(false);
    is_link_open.set(true);
    request_animation_frame(move || {
      if let Some(input) = link_url_input.try_get_untracked().flatten() {
        drop(input.focus());
      }
    });
  };
  let run_format = move |action: FormatAction| {
    let Some(element) = focus_editor() else {
      return;
    };
    match action {
      FormatAction::Inline(style) => composer_editor::toggle_inline(&element, style),
      FormatAction::Block(format) => composer_editor::set_block_format(&element, format),
      FormatAction::Link => {
        open_link_dialog();
        return;
      },
      FormatAction::Table => composer_editor::insert_table(&element),
    }
    after_edit();
  };
  let save_link = move || {
    let url = with_scheme(link_url.get_untracked().trim());
    if !markdown::is_allowed_link(&url) {
      is_link_invalid.set(true);
      return;
    }
    is_link_open.set(false);
    let Some(element) = editor.get_untracked() else {
      return;
    };
    saved_selection.with_value(|range| composer_editor::restore_selection(&element, range.as_ref()));
    // An unchanged label keeps the selection's own formatting.
    let label = link_label.get_untracked();
    let keeps_selection = link_original.with_value(|original| !original.is_empty() && label == *original);
    composer_editor::insert_link(&url, if keeps_selection { "" } else { &label });
    after_edit();
  };
  let close_link_dialog = move || {
    is_link_open.set(false);
    if let Some(element) = editor.get_untracked() {
      saved_selection.with_value(|range| composer_editor::restore_selection(&element, range.as_ref()));
    }
  };

  // ↑ in the empty composer edits the user's newest message here (Slack, Teams, Mattermost).
  let edit_last_message = move || -> bool {
    let me = state.me().id;
    let found = state.read(|backend| match maybe_thread {
      Some(thread) => backend
        .thread(conversation, thread)
        .into_iter()
        .rev()
        .find(|message| {
          message.author == me && message.kind == MessageKind::User && message.maybe_thread.is_some()
        })
        .map(|message| (message.id, None)),
      None => {
        let count = backend.message_count(conversation);
        let start = count.saturating_sub(EDIT_LAST_SCAN);
        backend
          .messages(conversation, start, count - start)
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
      && state
        .read(|backend| backend.message_count(conversation))
        .saturating_sub(index)
        > ON_SCREEN_ROWS
    {
      state.jump_to_index.set(Some((conversation, index)));
    }
    state.edit_request.set(Some(message));
    true
  };

  let drop_zone = use_context::<DroppedFiles>().unwrap_or_default();
  let on_keydown = move |ev: web_sys::KeyboardEvent| {
    let is_plain = PASTE_PLAIN.matches(&ev, Platform::current());
    is_plain_paste.set_value(is_plain);
    if is_plain && needs_shell_for_plain_paste() {
      ev.prevent_default();
      paste_plain_from_shell(state, i18n, move |maybe_text| match maybe_text {
        // Without text the clipboard's picture attaches, as with a normal paste.
        None => paste_from_shell(PasteKind::Picture, drop_zone, state, i18n),
        Some(text) if editor.try_get_untracked().flatten().is_some() => insert_literal(&text),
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
    if has_just_composed.get_value() {
      if key == "Enter" {
        ev.prevent_default();
      }
      return;
    }
    let listed = suggestions.with_untracked(Vec::len);
    if listed > 0 {
      match key.as_str() {
        "ArrowDown" => {
          ev.prevent_default();
          selected_suggestion.update(|at| *at = (*at + 1) % listed);
          return;
        },
        "ArrowUp" => {
          ev.prevent_default();
          selected_suggestion.update(|at| *at = (*at + listed - 1) % listed);
          return;
        },
        "Enter" | "Tab" => {
          let is_exact = suggestions.with_untracked(|list| {
            list
              .get(selected_suggestion.get_untracked())
              .is_some_and(|item| item.is_exact)
          });
          // A fully typed command is sent, not completed.
          if !(is_exact && key == "Enter") {
            ev.prevent_default();
            accept_suggestion(selected_suggestion.get_untracked());
            return;
          }
        },
        "Escape" => {
          ev.prevent_default();
          suggestions.set(Vec::new());
          return;
        },
        _ => {},
      }
    }
    if let Some(action) = format_action_for(&ev) {
      ev.prevent_default();
      run_format(action);
      return;
    }
    let has_modifier = ev.shift_key() || ev.alt_key() || ev.ctrl_key() || ev.meta_key();
    if key == "ArrowUp"
      && !has_modifier
      && is_empty.get_untracked()
      && !has_files_untracked()
      && edit_last_message()
    {
      ev.prevent_default();
      return;
    }
    // Esc closes a notice first.
    if key == "Escape" && !has_modifier && notice.with_untracked(Option::is_some) {
      close_notice(NoticeEvent::Escape);
      return;
    }
    // Esc in the empty composer of a conversation marks it read, as in the feed (#321); a reply
    // being quoted is cancelled first.
    if key == "Escape" && !has_modifier && maybe_thread.is_none() && is_empty.get_untracked() {
      if state.reply_target.get_untracked().is_some() {
        state.reply_target.set(None);
        return;
      }
      state.mark_conversation_read(conversation);
      return;
    }
    if key == "ArrowDown"
      && !has_modifier
      && let Some(element) = editor.get_untracked()
      && composer_editor::leave_last_block(&element)
    {
      ev.prevent_default();
      after_edit();
      return;
    }
    if key == "Backspace"
      && !has_modifier
      && let Some(element) = editor.get_untracked()
      && composer_editor::leave_block_at_start(&element)
    {
      ev.prevent_default();
      after_edit();
      return;
    }
    if key == "Tab"
      && !(ev.alt_key() || ev.ctrl_key() || ev.meta_key())
      && let Some(element) = editor.get_untracked()
      && composer_editor::move_between_cells(&element, ev.shift_key())
    {
      ev.prevent_default();
      after_edit();
      return;
    }
    if key != "Enter" {
      return;
    }
    ev.prevent_default();
    let modifier = ev.ctrl_key() || ev.meta_key();
    // On touch screens Enter is a newline and the send button sends, as in the phones' messengers.
    let should_send = match state.settings.send_mode.get_untracked() {
      _ if is_touch_primary() => modifier,
      SendMode::Enter => !ev.shift_key() && !modifier,
      SendMode::CtrlEnter => modifier,
    };
    // Ctrl/Cmd+Enter in Enter-sends mode would otherwise do nothing; treat it as send as well.
    if should_send || modifier {
      send();
    } else if let Some(element) = editor.get_untracked() {
      composer_editor::new_line(&element);
      after_edit();
    }
  };

  let on_input = move |ev: web_sys::Event| {
    if is_inserting_literal.get_value() {
      return;
    }
    let Some(element) = editor.get_untracked() else {
      return;
    };
    // Another text is another message, also if the same words come back later.
    schedule_attempt.set_value(None);
    let editor_element = element.clone();
    let settle = move || {
      is_empty.set(composer_editor::is_blank(&element));
      if notice.with_untracked(|shown| matches!(shown, Some(Notice::Help))) {
        close_notice(NoticeEvent::Edited(&composer_editor::markdown(&element)));
      }
      announce_typing();
      save_draft();
      refresh_suggestions();
      refresh_formats();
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
  };

  // Reads small files into memory; large ones stay `File`s until the send (`large_files`).
  let add_files = move |files: Vec<PageFile>| {
    let limit = state.read(|backend| backend.max_upload_bytes());
    for PageFile { file, maybe_in_shell } in files {
      let size = file.size() as u64;
      if limit.is_some_and(|limit| size > limit) {
        upload_error.set(Some(i18n.t_with(
          "composer-file-too-large",
          &[
            ("name", &file.name()),
            ("limit", &format_bytes(limit.unwrap_or_default())),
          ],
        )));
        continue;
      }
      upload_error.set(None);
      // The chip shows at once, so a send right away takes the file along (#2387); what is read
      // below (thumbnail, poster, a HEIC photo as JPEG) replaces it when it is ready.
      let draft_id = new_draft_id();
      let media_type = media_type_for(&file.name(), &file.type_());
      attachments.update(|list| {
        list.push(PendingFile {
          name: file.name(),
          // The thumbnail made below shows once it is there.
          maybe_preview_url: None,
          media_type,
          content: FileContent::Reading(file.clone()),
          maybe_thumbnail: None,
          maybe_duration_ms: None,
          draft_id: draft_id.clone(),
          maybe_staged: None,
          maybe_in_shell: maybe_in_shell.clone(),
        });
      });
      leptos::task::spawn_local(async move {
        // A HEIC photo goes as JPEG where the webview decodes it (#1588), unless the JPEG is over
        // the limit; otherwise as it is. The JPEG is no longer the shell's file.
        let (file, maybe_in_shell) = match raster::heif_as_jpeg(&file).await {
          Some(jpeg) if limit.is_none_or(|limit| jpeg.size() as u64 <= limit) => (jpeg, None),
          _ => (file, maybe_in_shell),
        };
        let size = file.size() as u64;
        let media_type = media_type_for(&file.name(), &file.type_());
        // SVG, AVIF, HEIC: the browser draws the thumbnail the core in the page can't make.
        // Other pictures get one too: the message shows it while the picture goes up (the
        // core makes the one the message carries).
        let wants_thumbnail = needs_app_thumbnail(&media_type)
          || displayable_type(&media_type).is_some_and(|shown| shown.starts_with("image/"));
        let is_large = size > large_files::READ_WHOLE_MAX_BYTES;
        let is_read = !is_large || (wants_thumbnail && size <= MAX_THUMBNAIL_READ_BYTES);
        // async-ok: a thread-local mutex of this module, not a signal.
        let turn = READ_TURN.with(Rc::clone);
        let _turn = turn.lock().await;
        // Sent or removed while it waited: it goes (or went) as the file it is.
        let is_attached = attachments
          .try_with_untracked(|list| list.iter().any(|waiting| waiting.draft_id == draft_id))
          .unwrap_or(false);
        if !is_attached {
          return;
        }
        let read = match is_read {
          true => JsFuture::from(file.array_buffer())
            .await
            .map(|buffer| Some(js_sys::Uint8Array::new(&buffer).to_vec())),
          false => Ok(None),
        };
        match read {
          Ok(maybe_bytes) => {
            // A video's poster frame and length, read by the browser from the file itself (never
            // read into memory whole): the message shows them before the video is played.
            let maybe_poster = match media_type.starts_with("video/") {
              true => raster::video_poster(&file, APP_THUMBNAIL_SIDE).await,
              false => None,
            };
            // An audio file's length, likewise, for its card (#802).
            let maybe_duration_ms = match AudioFormat::of(&media_type, &file.name()) {
              Some(_) => raster::audio_duration_ms(&file).await,
              None => maybe_poster.as_ref().and_then(|poster| poster.maybe_duration_ms),
            };
            // Only while its chip is in the composer: a photo sent meanwhile goes without it.
            let thumbnail_id = draft_id.clone();
            let is_wanted = move || {
              attachments
                .try_with_untracked(|list| list.iter().any(|file| file.draft_id == thumbnail_id))
                .unwrap_or(false)
            };
            let maybe_thumbnail = match (&maybe_bytes, wants_thumbnail) {
              _ if maybe_poster.is_some() => maybe_poster.map(|poster| poster.jpeg),
              (Some(bytes), true) => {
                raster::app_thumbnail(bytes, &media_type, APP_THUMBNAIL_SIDE, is_wanted).await
              },
              _ => None,
            };
            let maybe_preview_url = maybe_thumbnail.as_deref().and_then(chip_preview_url);
            let content = match (is_large, maybe_bytes) {
              (false, Some(bytes)) => FileContent::Read(bytes.into()),
              _ => FileContent::Large(LargeFile::Picked(file.clone())),
            };
            let read_id = draft_id.clone();
            let read = PendingFile {
              name: file.name(),
              media_type,
              content,
              maybe_preview_url,
              maybe_thumbnail,
              maybe_duration_ms,
              draft_id,
              maybe_staged: None,
              maybe_in_shell,
            };
            match replace_read_file(attachments, read) {
              // Now it goes up with the draft (#1220), or is handed over for it.
              None => {
                let maybe_read = attachments
                  .try_with_untracked(|list| list.iter().find(|file| file.draft_id == read_id).cloned())
                  .flatten();
                if let Some(read) = maybe_read {
                  attach_to_draft(read);
                }
              },
              Some(PendingFile {
                maybe_preview_url: Some(url),
                ..
              }) => drop(web_sys::Url::revoke_object_url(&url)),
              Some(_) => {},
            }
          },
          Err(_) => {
            attachments.try_update(|list| list.retain(|waiting| waiting.draft_id != draft_id));
            let text = i18n.t_with("composer-file-unreadable", &[("name", &file.name())]);
            // The composer may be gone by now; see `add_read_file`.
            upload_error.set_if_alive(Some(text));
          },
        }
      });
    }
  };

  let take_files = move |input: NodeRef<html::Input>| {
    let Some(element) = input.get_untracked() else {
      return;
    };
    if let Some(files) = element.files() {
      add_files(
        (0..files.length())
          .filter_map(|i| files.item(i))
          .map(PageFile::from)
          .collect(),
      );
    }
    element.set_value("");
  };
  let pick_files = move |input: NodeRef<html::Input>| {
    is_attach_menu_open.set(false);
    if let Some(element) = input.get_untracked() {
      let element: &web_sys::HtmlElement = element.unchecked_ref();
      element.click();
    }
  };
  // Drops anywhere on the conversation or thread arrive through its drop zone (`FileDrop`). A
  // composer outside one has its own, for the files the desktop shell reads after a drop.
  let DroppedFiles(dropped, dropped_in_shell) = drop_zone;
  // A drop leaves the focus where it was (the feed, the sidebar): the composer takes it, so Enter
  // sends what was just dropped (#2387).
  let focus_after_drop = move || {
    if composer_focus::is_fine_pointer()
      && let Some(element) = editor.get_untracked()
    {
      drop(element.focus());
    }
  };
  Effect::new(move |_| {
    let files = dropped.get();
    if !files.is_empty() {
      dropped.set(Vec::new());
      add_files(files);
      focus_after_drop();
    }
  });
  Effect::new(move |_| {
    let files = dropped_in_shell.get();
    if !files.is_empty() {
      dropped_in_shell.set(Vec::new());
      attachments.update(|list| list.extend(files.into_iter().map(pending_file_in_shell)));
      focus_after_drop();
    }
  });
  // What another app shared and the user sent here (`share_into`): it waits in the composer, like
  // anything attached; nothing goes out without the send.
  if maybe_thread.is_none()
    && let Some(inbox) = use_context::<ShareInbox>()
  {
    Effect::new(move |_| {
      let Some(element) = editor.get() else { return };
      let Some(share) = inbox.take_picked_for(conversation) else {
        return;
      };
      if !share.text.is_empty() {
        drop(element.focus());
        composer_editor::insert_text(&share.text);
        after_edit();
      }
      add_files(share.files);
      attachments.update(|list| list.extend(share.in_shell.into_iter().map(pending_file_in_shell)));
    });
  }
  // Files are attached; dropped text goes in as plain text, never as the HTML that came with it.
  let on_drop = move |ev: web_sys::DragEvent| {
    // Marks the drop as handled, so the conversation around doesn't attach the files a second time.
    ev.prevent_default();
    let Some(transfer) = ev.data_transfer() else {
      return;
    };
    // Files the webview handed over as addresses only come from the desktop shell, or an error says
    // why not; they are never pasted in as text.
    match take_drop(&transfer, Some(drop_zone), state, i18n) {
      DropContent::Files(files) => {
        add_files(files.into_iter().map(PageFile::from).collect());
        focus_after_drop();
      },
      DropContent::FromShell | DropContent::Unreadable => {},
      DropContent::NoFiles => {
        if let (Ok(text), Some(element)) = (transfer.get_data("text/plain"), editor.get_untracked())
          && !text.is_empty()
        {
          drop(element.focus());
          insert_literal(&text);
        }
      },
    }
  };
  // Pasted images are attached. Rich text is reduced to the subset; a URL pasted over selected text
  // links it; in a code block everything is plain text.
  let on_paste = move |ev: web_sys::ClipboardEvent| {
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
    let maybe_html = data.get_data("text/html").ok().filter(|html| !html.is_empty());
    // What the event didn't carry (a screenshot, copied files) the desktop shell reads (#761).
    let kind = PasteKind::classify(
      !files.is_empty(),
      crate::auth::tauri::is_available(),
      maybe_uri_list.as_deref(),
      &plain,
      maybe_html.as_deref(),
    );
    if is_plain_paste.get_value()
      && let Some(text) = plain_paste_text(kind, &plain)
    {
      insert_literal(&text);
      return;
    }
    match kind {
      PasteKind::Files => {
        add_files(files.into_iter().map(PageFile::from).collect());
        return;
      },
      kind @ (PasteKind::CopiedFiles | PasteKind::Picture) => {
        paste_from_shell(kind, drop_zone, state, i18n);
        return;
      },
      PasteKind::Text => {},
    }
    let Some(element) = editor.get_untracked() else {
      return;
    };
    let url = plain.trim();
    let has_selection = !composer_editor::selected_text().is_empty();
    if composer_editor::block_format(&element) == BlockFormat::CodeBlock {
      insert_literal(&plain);
      return;
    } else if has_selection && markdown::is_allowed_link(url) {
      composer_editor::insert_link(url, "");
    } else {
      composer_editor::insert_blocks(&composer_editor::pasted_blocks(maybe_html.as_deref(), &plain));
    }
    after_edit();
    refresh_suggestions();
  };

  let maybe_emoji_anchor = RwSignal::new_local(None::<web_sys::Element>);
  // The picker takes the focus; the saved selection puts the emoji where the caret was.
  let insert_emoji = move |emoji: String| {
    maybe_emoji_anchor.set(None);
    let Some(element) = editor.get_untracked() else {
      return;
    };
    saved_selection.with_value(|range| composer_editor::restore_selection(&element, range.as_ref()));
    composer_editor::insert_text(&emoji);
    after_edit();
  };
  let is_command_list_open =
    move || suggestions.with(|list| list.first().is_some_and(|item| item.label.starts_with('/')));
  // `@` and `/` buttons type the marker and open the picker, as typing it would.
  let start_mention = move || {
    let Some(element) = focus_editor() else {
      return;
    };
    composer_editor::collapse_to_end();
    let needs_space = composer_editor::caret_text(&element)
      .is_some_and(|caret| caret.before.chars().last().is_some_and(|ch| !ch.is_whitespace()));
    composer_editor::insert_text(if needs_space { " @" } else { "@" });
    after_edit();
    refresh_suggestions();
  };
  // The `/` button types the slash, and the suggestion list that opens is the help; pressed
  // again it closes the list (and takes back its slash).
  // A press outside the composer closes its notice. Removed with the composer: a late event must
  // not reach its disposed signals.
  let composer_root = NodeRef::<html::Div>::new();
  let outside_listener = window_event_listener(leptos::ev::pointerdown, move |ev| {
    let is_inside = composer_root.try_get_untracked().flatten().is_some_and(|root| {
      ev.target()
        .and_then(|target| target.dyn_into::<web_sys::Node>().ok())
        .is_some_and(|node| root.contains(Some(&node)))
    });
    if !is_inside && notice.try_with_untracked(Option::is_some).unwrap_or(false) {
      close_notice(NoticeEvent::PointerOutside);
    }
  });
  on_cleanup(move || outside_listener.remove());
  let start_command = move || {
    let Some(element) = focus_editor() else {
      return;
    };
    match CommandButton::of(composer_editor::is_blank(&element), is_command_list_open()) {
      CommandButton::Open => {
        composer_editor::insert_text("/");
        after_edit();
        refresh_suggestions();
      },
      CommandButton::Close => {
        suggestions.set(Vec::new());
        if composer_editor::markdown(&element).trim() == "/" {
          composer_editor::clear(&element);
          after_edit();
        }
      },
      CommandButton::Unavailable => {},
    }
  };
  let send_flags = move || {
    let mut flags = Vec::new();
    match priority.get() {
      MessagePriority::Important => flags.push(i18n.t("priority-important")),
      MessagePriority::Urgent => flags.push(i18n.t("priority-urgent")),
      _ => {},
    }
    if is_silent.get() {
      flags.push(i18n.t("composer-flag-silent"));
    }
    if wants_acknowledgement.get() {
      flags.push(i18n.t("composer-flag-ack"));
    }
    flags
  };
  let is_coarse_pointer = web_sys::window()
    .and_then(|window| window.match_media("(pointer: coarse)").ok().flatten())
    .is_some_and(|query| query.matches());

  // The link dialog's error, unique per composer (a thread's and the channel's can both be open).
  let link_error_id = move || format!("{}-link-error", editor_id.get_value());
  view! {
    <div
      class="composer"
      node_ref=composer_root
      class:composer-disabled=!can_post
      // The drop zone around (`FileDrop`) shows where files go; this only accepts the drop.
      on:dragover=move |ev: web_sys::DragEvent| ev.prevent_default()
      on:drop=on_drop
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
        <Show when=move || !attachments.with(Vec::is_empty) || !other_files.with(Vec::is_empty) fallback=|| ()>
          <ul class="attachment-chips" aria-label=move || i18n.t("composer-attachments")>
            <For each=attachment_list key=|(i, name, url, ..)| (*i, name.clone(), url.clone()) let:item>
              {
                let (index, name, maybe_preview_url, is_editable, is_picture) = item;
                let edit_label = name.clone();
                let leading = match (maybe_preview_url, is_editable) {
                  // A picture opens the editor (crop and rotate) from its thumbnail.
                  (Some(url), true) => view! {
                    <button
                      type="button"
                      class="chip-thumb-button"
                      aria-label=move || i18n.t_with("picture-edit", &[("name", &edit_label)])
                      title=move || i18n.t("picture-edit-title")
                      on:click=move |_| editing.set(Some(index))
                    >
                      <img class="chip-thumb" src=url alt="" />
                    </button>
                  }.into_any(),
                  (Some(url), false) => view! { <img class="chip-thumb" src=url alt="" /> }.into_any(),
                  // A picture's thumbnail is still being made.
                  (None, _) if is_picture => view! { <Icon name=IconName::Image /> }.into_any(),
                  (None, _) => view! { <Icon name=IconName::File /> }.into_any(),
                };
                view! {
                  <li class="chip">
                    {leading}
                    <span class="chip-name">{name}</span>
                    <button
                      class="icon-btn icon-btn-small"
                      aria-label=move || i18n.t("composer-remove-attachment") title=move || i18n.t("composer-remove-attachment")
                      on:click=move |_| attachments.update(|list| { if index < list.len() { list.remove(index); } })
                    >
                      <Icon name=IconName::Close />
                    </button>
                  </li>
                }
              }
            </For>
            <For
              each=move || other_files.get()
              key=|item| (item.id.clone(), status_key(&item.state), item.maybe_thumbnail.is_some())
              let:item
            >
              {
                let id = item.id.clone();
                let maybe_status = status_key(&item.state);
                let is_failed = maybe_status.is_some();
                let thumbnail = crate::thumbnail_cache::maybe_url(item.maybe_thumbnail.as_ref());
                let leading = match &thumbnail {
                  Some(url) => view! { <img class="chip-thumb" src=url.as_str().to_owned() alt="" /> }.into_any(),
                  None => view! { <Icon name=IconName::File /> }.into_any(),
                };
                // Revoked when the chip goes.
                StoredValue::new_local(thumbnail);
                view! {
                  <li class="chip" class:chip-failed=is_failed>
                    {leading}
                    <span class="chip-name">{item.file_name.clone()}</span>
                    {maybe_status.map(|key| view! { <span class="chip-status">{move || i18n.t(key)}</span> })}
                    <button
                      class="icon-btn icon-btn-small"
                      aria-label=move || i18n.t("composer-remove-attachment") title=move || i18n.t("composer-remove-attachment")
                      on:click=move |_| {
                        gone_ids.update_value(|gone| gone.push(id.clone()));
                        state.write(|backend| backend.remove_draft_file(conversation, maybe_thread, &id));
                      }
                    >
                      <Icon name=IconName::Close />
                    </button>
                  </li>
                }
              }
            </For>
          </ul>
        </Show>
        {move || {
          let index = editing.get()?;
          let file = attachments.with_untracked(|list| list.get(index).cloned())?;
          let FileContent::Read(bytes) = file.content else { return None };
          let on_done = Callback::new(move |(edited, media_type): (Vec<u8>, String)| {
            let maybe_url = object_url_of(&edited, &media_type);
            attachments.update(|list| {
              if let Some(target) = list.get_mut(index) {
                target.name = edited_name(&target.name, &media_type);
                target.media_type = media_type.clone();
                target.content = FileContent::Read(edited.into());
                target.maybe_preview_url = maybe_url;
                target.maybe_thumbnail = None;
                // The edited picture replaces the one in the draft.
                target.draft_id = new_draft_id();
                target.maybe_staged = None;
                target.maybe_in_shell = None;
              }
            });
            editing.set(None);
          });
          let on_cancel = Callback::new(move |()| editing.set(None));
          let media_type = file.media_type;
          Some(lazy_area(Place::Overlay, move || {
            crate::areas::picture_editor(bytes.to_vec(), media_type.clone(), on_done, on_cancel)
          }))
        }}
        {move || {
          upload_error.get().map(|message| view! { <p class="composer-error" role="alert">{message}</p> })
        }}
        {move || {
          (outside_members.get() > 0).then(|| view! {
            <p class="composer-group-outside" role="status">{i18n.t_count("composer-group-outside", outside_members.get() as usize)}</p>
          })
        }}
        {move || {
          pending_confirm.get().map(|large| {
            view! {
              <div class="composer-confirm" role="alertdialog" aria-live="assertive">
                <span>{large.text(i18n)}</span>
                <button class="btn btn-small btn-primary" on:click=move |_| match pending_schedule.get_untracked() {
                  Some(due_at) => schedule_checked(due_at, true),
                  None => send_checked(true),
                }>
                  {move || i18n.t("composer-confirm-send")}
                </button>
                <button class="btn btn-small" on:click=move |_| {
                  pending_schedule.set(None);
                  pending_confirm.set(None);
                }>
                  {move || i18n.t("cancel")}
                </button>
              </div>
            }
          })
        }}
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
          let on_send = Callback::new(move |()| send_voice());
          let is_voice_shown = Memo::new(move |_| state.voice.phase_for(voice_key).is_some());
          move || {
            is_voice_shown.get().then(|| {
              lazy_area(Place::Inline, move || crate::areas::voice_bar(voice_key, voice_max_seconds, on_send))
            })
          }
        })}
        {move || {
          notice.get().map(|shown| match shown {
            Notice::Text(message) => view! { <p class="composer-notice" role="status">{message}</p> }.into_any(),
            Notice::Help => view! {
              <div class="composer-notice composer-help" role="status">
                <div class="composer-help-head">
                  <p>{move || i18n.t("slash-help-title")}</p>
                  <button
                    type="button"
                    class="icon-btn icon-btn-small"
                    aria-label=move || i18n.t("close") title=move || i18n.t("close")
                    on:mousedown=|ev| ev.prevent_default()
                    on:click=move |_| close_notice(NoticeEvent::CloseButton)
                  >
                    <Icon name=IconName::Close />
                  </button>
                </div>
                <ul>
                  {slash::commands(composer_commands::context(state, conversation))
                    .map(|(name, usage)| view! { <li><code>{format!("/{name} {usage}").trim_end().to_owned()}</code></li> })
                    .collect_view()}
                </ul>
              </div>
            }
            .into_any(),
          })
        }}
        // Said once when the list opens or its length changes, not on every arrow key.
        <div class="visually-hidden" role="status">
          {move || match suggestions.with(Vec::len) {
            0 => String::new(),
            count => i18n.t_count("composer-suggestion-count", count),
          }}
        </div>
        <Show when=move || !suggestions.with(Vec::is_empty) fallback=|| ()>
          <ul class="suggestions" role="listbox" id=suggestions_id.get_value() aria-label=move || i18n.t("composer-suggestions")>
            <For each=move || indexed_suggestions.get() key=|(index, item)| (*index, item.label.clone()) let:entry>
              {
                let (index, item) = entry;
                view! {
                  // #217: the editor keeps the focus and points at the current option
                  // (`aria-activedescendant`); an option holds no button of its own.
                  <li
                    role="option"
                    id=suggestion_option_id(&suggestions_id.get_value(), index)
                    aria-selected=move || (selected_suggestion.get() == index).to_string()
                    on:mousedown=move |ev| { ev.prevent_default(); accept_suggestion(index); }
                  >
                    <div
                      class="suggestion"
                      class:current=move || selected_suggestion.get() == index
                    >
                      {item.person.clone().map(|user| view! { <Avatar user=user size=AvatarSize::Small /> })}
                      {item.maybe_custom.clone().map(|reference| view! { <span class="suggestion-emoji" aria-hidden="true"><CustomEmojiGlyph reference=reference /></span> })}
                      <span translate="no">{item.label.clone()}</span>
                      <span class="suggestion-detail" translate="no">{item.detail.clone()}</span>
                    </div>
                  </li>
                }
              }
            </For>
          </ul>
        </Show>
        <div class="composer-box">
          <Show when=move || show_formatting.get() fallback=|| ()>
            <FormatToolbar active=active_formats on_action=Callback::new(run_format) />
          </Show>
          {move || {
            is_link_open.get().then(|| {
              view! {
                <form
                  class="link-dialog"
                  novalidate
                  role="dialog"
                  aria-label=move || i18n.t("format-link")
                  on:submit=move |ev| {
                    ev.prevent_default();
                    save_link();
                  }
                  on:keydown=move |ev: web_sys::KeyboardEvent| {
                    if ev.key() == "Escape" {
                      ev.prevent_default();
                      close_link_dialog();
                    }
                  }
                >
                  <label>
                    <span>{move || i18n.t("composer-link-text")}</span>
                    <input
                      type="text"
                      class="input"
                      prop:value=move || link_label.get()
                      on:input=move |ev| link_label.set(event_target_value(&ev))
                    />
                  </label>
                  <label>
                    <span>{move || i18n.t("composer-link-url")}</span>
                    <input
                      type="text"
                      class="input"
                      autocomplete="url"
                      inputmode="url"
                      placeholder="https://"
                      node_ref=link_url_input
                      prop:value=move || link_url.get()
                      aria-invalid=move || is_link_invalid.get().then_some("true")
                      aria-describedby=move || is_link_invalid.get().then(link_error_id)
                      on:input=move |ev| {
                        link_url.set(event_target_value(&ev));
                        is_link_invalid.set(false);
                      }
                    />
                  </label>
                  {move || is_link_invalid.get().then(|| view! { <p id=link_error_id() class="composer-error small" role="alert">{move || i18n.t("composer-link-invalid")}</p> })}
                  <div class="link-dialog-actions">
                    <button type="button" class="btn btn-small" on:click=move |_| close_link_dialog()>{move || i18n.t("cancel")}</button>
                    <button type="submit" class="btn btn-small btn-primary">{move || i18n.t("save")}</button>
                  </div>
                </form>
              }
            })
          }}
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
            aria-controls=move || (!suggestions.with(Vec::is_empty)).then(|| suggestions_id.get_value())
            aria-activedescendant=move || {
              (!suggestions.with(Vec::is_empty))
                .then(|| suggestion_option_id(&suggestions_id.get_value(), selected_suggestion.get()))
            }
            spellcheck="true"
            translate="no"
            data-placeholder=placeholder_text
            node_ref=editor
            on:keydown=on_keydown
            on:keyup:capture=move |_| is_plain_paste.set_value(false)
            on:compositionend=on_composition_end
            on:input=on_input
            on:click=move |_| {
              refresh_suggestions();
              refresh_formats();
            }
            on:keyup=move |ev| {
              if matches!(ev.key().as_str(), "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End") {
                refresh_suggestions();
                refresh_formats();
              }
            }
            on:focus=move |_| refresh_formats()
            on:blur=move |_| {
              // Also runs when the focused editor is removed with its view (#378): the composer may
              // already be disposed.
              if let Some(element) = editor.try_get_untracked().flatten() {
                saved_selection.try_set_value(composer_editor::save_selection(&element));
              }
            }
            on:paste=on_paste
            data-composer=if maybe_thread.is_some() { "thread" } else { "channel" }
          ></div>
          <div class="composer-toolbar">
            <input type="file" multiple hidden node_ref=file_input on:change=move |_| take_files(file_input) tabindex="-1" />
            <input type="file" multiple hidden accept="image/*,video/*" node_ref=media_input on:change=move |_| take_files(media_input) tabindex="-1" />
            <input type="file" hidden accept="image/*" capture="environment" node_ref=camera_input on:change=move |_| take_files(camera_input) tabindex="-1" />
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
              aria-pressed=move || show_formatting.get().to_string()
              aria-label=move || i18n.t("composer-format-toggle")
              title=move || i18n.t("composer-format-toggle")
              on:mousedown=|ev| ev.prevent_default()
              on:click=move |_| {
                state.settings.prefs.update(|prefs| prefs.composer.show_formatting = !prefs.composer.show_formatting);
                refresh_formats();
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
                  saved_selection.set_value(composer_editor::save_selection(&element));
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
                      on_pick=Callback::new(insert_emoji)
                      on_close=Callback::new(move |()| {
                        maybe_emoji_anchor.set(None);
                        if let Some(element) = editor.get_untracked() {
                          saved_selection.with_value(|range| composer_editor::restore_selection(&element, range.as_ref()));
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
              on:click=move |_| start_mention()
            >
              <Icon name=IconName::AtSign />
            </button>
            <button
              type="button"
              class="icon-btn"
              aria-label=move || i18n.t("composer-commands")
              title=move || i18n.t("composer-commands")
              aria-expanded=move || is_command_list_open().to_string()
              prop:disabled=move || CommandButton::of(is_empty.get(), is_command_list_open()) == CommandButton::Unavailable
              on:mousedown=|ev| ev.prevent_default()
              on:click=move |_| start_command()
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
            {can_record.then(|| view! { <VoiceButton key=voice_key max_seconds=voice_max_seconds on_send=Callback::new(move |()| send_voice()) /> })}
            <div class="send-group composer-menu-wrap">
              <button
                class="send-btn"
                disabled=move || is_empty.get() && !has_files()
                aria-label=move || i18n.t("composer-send")
                title=move || i18n.t("composer-send")
                on:click=move |_| {
                  send();
                  // The click left the focus on the button, which the send disables: the next
                  // message goes on typing. Not on touch, where it would pop the keyboard.
                  if !is_touch_primary()
                    && pending_confirm.with_untracked(Option::is_none)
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
                aria-expanded=move || is_send_menu_open.get().to_string()
                on:click=move |_| is_send_menu_open.update(|open| *open = !*open)
              >
                <Icon name=IconName::ChevronDown />
              </button>
              <Show when=move || is_send_menu_open.get() fallback=|| ()>
                <SendOptionsMenu
                  priority=priority
                  is_silent=is_silent
                  wants_acknowledgement=wants_acknowledgement
                  can_schedule=Signal::derive(move || !is_empty.get() && !has_files())
                  maybe_schedule_hint=Signal::derive(move || {
                    if has_files() {
                      Some(i18n.t("schedule-no-files"))
                    } else if is_empty.get() {
                      Some(i18n.t("schedule-write-first"))
                    } else {
                      None
                    }
                  })
                  on_schedule=Callback::new(move |due_at| schedule_checked(due_at, false))
                  on_close=Callback::new(move |()| {
                    is_send_menu_open.set(false);
                    if let Some(element) = editor.get_untracked() {
                      saved_selection.with_value(|range| composer_editor::restore_selection(&element, range.as_ref()));
                    }
                  })
                />
              </Show>
            </div>
          </div>
        </div>
        // Slack and Mattermost: a thread reply can also go to the conversation.
        {move || maybe_thread.and_then(|_| maybe_channel_name()).map(|name| view! {
          <label class="also-send">
            <input
              type="checkbox"
              prop:checked=move || also_send_to_channel.get()
              on:change=move |ev| also_send_to_channel.set(event_target_checked(&ev))
            />
            <span>{move || i18n.t_with("composer-also-send", &[("name", &name)])}</span>
          </label>
        })}
      </Show>
    </div>
  }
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

/// The chip's picture of a picked file: its thumbnail (`raster::app_thumbnail`, made off the page's
/// thread), never the file itself. WebKit decodes an `<img>` of a 12-megapixel photo on the page's
/// thread as it paints it: 22 dropped photos held the window for seconds as their chips appeared,
/// and again in the album when they were sent, which shows the chips' pictures (`local_previews`,
/// #2659). An SVG's thumbnail is drawn too: a `blob:` URL of an SVG would run its scripts if opened
/// in a tab (see `crate::raster`).
fn chip_preview_url(thumbnail: &[u8]) -> Option<String> {
  blob_url(thumbnail, thumbnail_type(thumbnail))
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

/// `example.com` means `https://example.com`.
pub fn with_scheme(url: &str) -> String {
  if url.contains("://") || url.starts_with(markdown::PERMALINK_PREFIX) {
    url.to_owned()
  } else {
    format!("https://{url}")
  }
}

/// Pictures the editor can open (#1354): read into memory, in a format the browser decodes, and no
/// animation (cropping a GIF would keep only its first frame).
fn is_editable_picture(file: &PendingFile) -> bool {
  matches!(file.content, FileContent::Read(_))
    && matches!(
      file.media_type.as_str(),
      "image/jpeg" | "image/png" | "image/webp"
    )
}

/// A JPEG keeps the name with the `.jpg` ending; a PNG keeps its name.
fn edited_name(name: &str, media_type: &str) -> String {
  if media_type == "image/png" {
    return name.to_owned();
  }
  let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
  format!("{}.jpg", if stem.is_empty() { "picture" } else { stem })
}

/// An object URL of the bytes for the chip's thumbnail; the list revokes it when it goes.
fn object_url_of(bytes: &[u8], media_type: &str) -> Option<String> {
  let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
  let options = web_sys::BlobPropertyBag::new();
  options.set_type(media_type);
  let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options).ok()?;
  web_sys::Url::create_object_url_with_blob(&blob).ok()
}

/// Puts a file that was read in the background in place of its chip. The composer may be gone by
/// then (another conversation was opened while a big file was read): its signals are disposed, and
/// writing them would panic and abort the whole wasm app (issue #316). Returns the file when its
/// chip is gone: removed, sent meanwhile, or the composer closed.
fn replace_read_file(attachments: RwSignal<Vec<PendingFile>>, file: PendingFile) -> Option<PendingFile> {
  let mut maybe_file = Some(file);
  attachments.try_update(|list| {
    let Some(file) = maybe_file.take() else { return };
    match list.iter_mut().find(|waiting| waiting.draft_id == file.draft_id) {
      Some(waiting) => *waiting = file,
      None => maybe_file = Some(file),
    }
  });
  maybe_file
}

/// A large file the desktop shell keeps: no thumbnail, since that would mean reading it here; the
/// core makes the one the message carries.
fn pending_file_in_shell(file: ShellFile) -> PendingFile {
  PendingFile {
    media_type: media_type_for(&file.name, ""),
    name: file.name.clone(),
    content: FileContent::Large(LargeFile::InShell(file)),
    maybe_preview_url: None,
    maybe_thumbnail: None,
    maybe_duration_ms: None,
    draft_id: new_draft_id(),
    maybe_staged: None,
    maybe_in_shell: None,
  }
}

/// Whether a draft's file goes out with the message: not one that failed or expired.
fn is_sendable(item: &DraftFileItem) -> bool {
  matches!(
    item.state,
    DraftFileState::Ready | DraftFileState::Uploading | DraftFileState::OnThisDevice
  )
}

/// What a draft's file's chip says about it, for one that won't go out.
fn status_key(state: &DraftFileState) -> Option<&'static str> {
  match state {
    DraftFileState::Failed | DraftFileState::Unknown => Some("composer-draft-file-failed"),
    DraftFileState::Expired => Some("composer-draft-file-expired"),
    DraftFileState::Ready | DraftFileState::Uploading | DraftFileState::OnThisDevice => None,
  }
}

/// A fresh ID for a file attached to the draft (the core's draft file IDs are of this form).
fn new_draft_id() -> String {
  ClientMessageId::random().to_hex()
}

/// Sends `message` once its large files are handed over: `handovers` belong to the last of its
/// files, in order, which are stand-ins until then. A file that can't be handed over is left out
/// and `report`ed by name; a message left with nothing to send is taken back from the feed.
async fn send_after_handover(
  state: AppState,
  mut message: OutgoingMessage,
  handovers: Vec<Handover>,
  report: impl Fn(&str),
) {
  let first = message.files.len().saturating_sub(handovers.len());
  let mut failed = Vec::new();
  for ((index, file), handover) in message.files.iter_mut().enumerate().skip(first).zip(handovers) {
    match handover.await {
      Ok(source) => file.source = source,
      Err(error) => {
        tracing::warn!(%error, "a large file could not be handed to the core");
        report(&file.file_name);
        failed.push(index);
      },
    }
  }
  let mut index = 0;
  message.files.retain(|_| {
    let is_kept = !failed.contains(&index);
    index += 1;
    is_kept
  });
  if message.files.is_empty() && message.body.trim().is_empty() {
    state.try_write(|backend| backend.withdraw_before_send(&message));
  } else {
    state.try_write(|backend| backend.send_message(message));
  }
}

/// What the core reads a file of the draft from, as it is attached (`None`: a large file that is
/// handed over first).
fn draft_upload(file: &PendingFile) -> Option<OutgoingFile> {
  let source = match (&file.content, &file.maybe_staged) {
    (FileContent::Read(_) | FileContent::Large(_), Some(staged)) => staged.clone(),
    (FileContent::Read(bytes), None) if !large_files::stages_every_file() => FileSource::Bytes {
      bytes: bytes.to_vec(),
    },
    (FileContent::Read(_) | FileContent::Large(_), None) | (FileContent::Reading(_), _) => return None,
  };
  Some(OutgoingFile {
    file_name: file.name.clone(),
    media_type: file.media_type.clone(),
    source,
    maybe_thumbnail: file.maybe_thumbnail.clone(),
    maybe_duration_ms: file.maybe_duration_ms,
    maybe_waveform: None,
    maybe_draft_id: Some(file.draft_id.clone()),
    maybe_motion: None,
  })
}

/// A file attached on another device (or before this composer opened), sent from the draft.
fn from_draft(item: &DraftFileItem) -> OutgoingFile {
  OutgoingFile {
    file_name: item.file_name.clone(),
    media_type: item.media_type.clone(),
    source: FileSource::Draft { id: item.id.clone() },
    maybe_thumbnail: None,
    maybe_duration_ms: None,
    maybe_waveform: None,
    maybe_draft_id: None,
    maybe_motion: None,
  }
}

/// The id of the composer's suggestion option at `index`, for `aria-activedescendant`.
fn suggestion_option_id(list_id: &str, index: usize) -> String {
  format!("{list_id}-{index}")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_edited_picture_is_named_for_its_new_format() {
    assert_eq!(edited_name("holiday.heic.png", "image/jpeg"), "holiday.heic.jpg");
    assert_eq!(edited_name("scan.png", "image/png"), "scan.png");
    assert_eq!(edited_name("photo", "image/jpeg"), "photo.jpg");
    assert_eq!(edited_name(".jpeg", "image/jpeg"), "picture.jpg");
  }

  #[test]
  fn emoji_suggestions_insert_the_emoji_in_the_skin_tone() {
    let found = emoji_suggestions("poo", SkinTone::Default, &[]);
    assert_eq!(found.first().map(|item| item.insert.as_str()), Some("💩"));
    assert_eq!(found.first().map(|item| item.label.as_str()), Some("💩 :hankey:"));
    assert!(found.len() <= MAX_SUGGESTIONS);
    let waves = emoji_suggestions("wave", SkinTone::Medium, &[]);
    assert_eq!(waves.first().map(|item| item.insert.as_str()), Some("👋🏽"));
    assert!(emoji_suggestions("nothing_like_this", SkinTone::Default, &[]).is_empty());
  }

  #[test]
  fn recently_used_emoji_come_first_newest_first_and_the_rest_keep_their_order() {
    let plain = emoji_suggestions("smile", SkinTone::Default, &[]);
    assert!(plain.len() >= 3, "the catalog has several smile emoji");
    let last = plain.last().map(|item| item.insert.clone()).unwrap_or_default();
    let middle = plain[1].insert.clone();
    let recent = vec![last.clone(), middle.clone()];
    let ranked = emoji_suggestions("smile", SkinTone::Default, &recent);
    let inserts: Vec<&str> = ranked.iter().map(|item| item.insert.as_str()).collect();
    assert_eq!(&inserts[..2], [last.as_str(), middle.as_str()]);
    // Everything else stays in the catalog's order.
    let rest: Vec<&str> = inserts[2..].to_vec();
    let expected: Vec<&str> = plain
      .iter()
      .map(|item| item.insert.as_str())
      .filter(|insert| *insert != last && *insert != middle)
      .collect();
    assert_eq!(rest, expected[..rest.len()]);
  }

  #[test]
  fn a_file_read_after_the_composer_closed_is_handed_back_without_a_panic() {
    let owner = Owner::new();
    let attachments = owner.with(|| RwSignal::new(vec![reading("open.txt"), reading("late.txt")]));
    assert_eq!(replace_read_file(attachments, file("open.txt")), None);
    assert_eq!(
      attachments.get_untracked()[0],
      file("open.txt"),
      "the read file takes its chip's place"
    );
    assert_eq!(attachments.get_untracked().len(), 2);

    owner.cleanup();
    assert_eq!(
      replace_read_file(attachments, file("late.txt")),
      Some(file("late.txt")),
      "a disposed list is not written"
    );
  }

  #[test]
  fn a_file_read_after_its_chip_went_is_handed_back() {
    let owner = Owner::new();
    let attachments = owner.with(|| RwSignal::new(vec![reading("kept.txt")]));
    // Sent or removed while it was read: no chip comes back.
    assert_eq!(
      replace_read_file(attachments, file("sent.txt")),
      Some(file("sent.txt"))
    );
    assert_eq!(attachments.get_untracked(), vec![reading("kept.txt")]);
  }

  #[test]
  fn the_selection_stays_while_the_list_is_unchanged() {
    let shown = vec![suggestion("/shrug [text]"), suggestion("/shortcuts")];
    assert!(
      is_same_list(&shown, &shown.clone()),
      "arrow keys refresh the same list"
    );
    assert!(
      !is_same_list(&shown, &shown[..1]),
      "a narrower query starts at the top"
    );
    assert!(!is_same_list(
      &shown,
      &[suggestion("/settings"), suggestion("/shortcuts")]
    ));
    assert!(!is_same_list(&[], &shown));
  }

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

  fn suggestion(label: &str) -> Suggestion {
    Suggestion {
      insert: label.trim_start_matches('/').into(),
      label: label.into(),
      detail: String::new(),
      person: None,
      maybe_custom: None,
      is_exact: false,
    }
  }

  fn file(name: &str) -> PendingFile {
    PendingFile {
      name: name.into(),
      media_type: "text/plain".into(),
      content: FileContent::Read(Arc::from(&b"x"[..])),
      maybe_preview_url: None,
      maybe_thumbnail: None,
      maybe_duration_ms: None,
      draft_id: name.into(),
      maybe_staged: None,
      maybe_in_shell: None,
    }
  }

  /// `name` as its chip shows it while it is read: the browser's file stays out of native tests,
  /// so only the ID and name matter.
  fn reading(name: &str) -> PendingFile {
    PendingFile {
      content: FileContent::Large(LargeFile::InShell(ShellFile {
        id: 0,
        name: name.into(),
        size_bytes: 1,
      })),
      ..file(name)
    }
  }
}
