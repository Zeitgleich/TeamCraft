//! The files the composer holds: picked, dropped, pasted or shared here, and those the draft has from
//! elsewhere. They are read, go up with the draft and are handed to the message that is sent.

use std::rc::Rc;
use std::sync::Arc;

use futures_util::FutureExt;
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen_futures::JsFuture;

use teamcraft_client_api::actions::{FileSource, OutgoingFile};
use teamcraft_client_api::admin::format_bytes;
use teamcraft_client_api::drafts::{DraftFileItem, DraftFileState, DraftFileTravel};

use crate::areas::{Place, lazy_area};
use crate::audio::AudioFormat;
use crate::components::file_views::blob_url;
use crate::components::icons::{Icon, IconName};
use crate::i18n::{I18n, use_i18n};
use crate::large_files::{self, Handover, Handovers, LargeFile};
use crate::media_formats::{displayable_type, essence, media_type_for, needs_app_thumbnail};
use crate::media_layout::{APP_THUMBNAIL_SIDE, thumbnail_type};
use crate::model::{ConversationId, ThreadId};
use crate::raster;
use crate::reactive::SetIfAlive;
use crate::shell_drop::{PageFile, ShellFile};
use crate::state::AppState;
use crate::view_part::view_part;

use super::draft_files::{DraftListing, draft_upload, from_draft, is_sendable, new_draft_id, status_key};

/// Largest picture read whole only for the chip's thumbnail; bigger ones go without.
const MAX_THUMBNAIL_READ_BYTES: u64 = 32 * 1024 * 1024;

thread_local! {
  /// Held while an attached file is read and its thumbnail made: one file at a time, so a drop of
  /// 22 photos doesn't copy 35 MB into the page at once (#2659). The chips show at once anyway.
  static READ_TURN: Rc<futures_util::lock::Mutex<()>> = Rc::new(futures_util::lock::Mutex::new(()));
}

/// The files waiting for the send.
#[derive(Clone, Copy)]
pub(super) struct Attachments {
  state: AppState,
  i18n: I18n,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
  /// The files picked in this composer.
  picked: RwSignal<Vec<PendingFile>>,
  /// The picture being edited before it is sent (#1354), by its draft ID.
  editing: RwSignal<Option<String>>,
  /// Why a file isn't there or a send didn't go out, shown above the input.
  pub(super) upload_error: RwSignal<Option<String>>,
  /// Preview URLs handed to a sent message's row.
  handed_over: StoredValue<Vec<String>>,
  /// Removed here or sent: they don't show again while the core catches up.
  gone_ids: StoredValue<Vec<String>>,
  /// Which picked files the draft has listed: one that left it elsewhere loses its chip (#2821).
  listing: StoredValue<DraftListing>,
  /// A large file is handed over once; a send before that is done joins it (#2364).
  handovers: StoredValue<Handovers, LocalStorage>,
  /// The draft's files as the core has them.
  draft_files: Memo<Vec<DraftFileItem>>,
  /// Those attached on another device, or before this composer opened; they show beside the ones
  /// picked here.
  other_files: Memo<Vec<DraftFileItem>>,
}

/// The files of a message on its way out.
pub(super) struct OutgoingFiles {
  /// The core can read these as they are.
  pub(super) ready: Vec<OutgoingFile>,
  /// Stand-ins for large files, each with the handover that gives its place.
  pub(super) large: Vec<(OutgoingFile, Handover)>,
  /// What comes back if the message is refused.
  pub(super) sent: SentFiles,
}

/// The files that went with a message, until the core has it.
pub(super) struct SentFiles {
  picked: Vec<PendingFile>,
  /// Those of `picked` and the draft's from elsewhere.
  draft_ids: Vec<String>,
}

impl SentFiles {
  /// The picked files to show again: the draft shows those it still has (`in_draft`) itself. Their
  /// chips' pictures went to the message's row, and what was handed over for the message is spent.
  fn returning(self, in_draft: &[String]) -> Vec<PendingFile> {
    self
      .picked
      .into_iter()
      .filter(|file| !in_draft.contains(&file.draft_id))
      .map(|file| PendingFile {
        maybe_preview_url: file.maybe_thumbnail.as_deref().and_then(chip_preview_url),
        maybe_staged: None,
        ..file
      })
      .collect()
  }
}

/// A file chosen, dropped, pasted or shared that waits for the send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingFile {
  pub(super) name: String,
  pub(super) media_type: String,
  pub(super) content: FileContent,
  /// Object URL of an image for the thumbnail in the chip; revoked when the file leaves the list.
  pub(super) maybe_preview_url: Option<String>,
  /// A thumbnail the browser drew for a format the core can't decode (`OutgoingFile`).
  pub(super) maybe_thumbnail: Option<Vec<u8>>,
  /// How long a video plays, read by the browser along with its poster frame.
  pub(super) maybe_duration_ms: Option<u64>,
  /// The file's ID in the draft (#1220): it goes up as it is attached and follows the draft to the
  /// user's other devices.
  pub(super) draft_id: String,
  /// Where the core reads a large file from, once it was handed over for the draft.
  pub(super) maybe_staged: Option<FileSource>,
  /// The desktop shell's file this one was read from (a drop or a share on Linux), while the content
  /// is still that file's: the shell stages it from disk (`shell_drop::PageFile`, #2659).
  pub(super) maybe_in_shell: Option<ShellFile>,
}

impl PendingFile {
  /// The file as the core is handed it when its bytes don't go along ([`FileContent::large_file`]),
  /// the shell's own copy where it has one.
  pub(super) fn large_file(&self) -> Option<LargeFile> {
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
pub(super) enum FileContent {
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
  pub(super) fn large_file(&self) -> Option<LargeFile> {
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

impl Attachments {
  pub(super) fn new(
    state: AppState,
    i18n: I18n,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
  ) -> Self {
    let picked = RwSignal::new(Vec::<PendingFile>::new());
    let gone_ids = StoredValue::new(Vec::<String>::new());
    let draft_files =
      Memo::new(move |_| state.read(|backend| backend.draft_files(conversation, maybe_thread)));
    let this = Self {
      state,
      i18n,
      conversation,
      maybe_thread,
      picked,
      editing: RwSignal::new(None),
      upload_error: RwSignal::new(None),
      handed_over: StoredValue::new(Vec::new()),
      gone_ids,
      listing: StoredValue::new(DraftListing::default()),
      handovers: StoredValue::new_local(Handovers::default()),
      draft_files,
      other_files: Memo::new(move |_| {
        draft_files
          .get()
          .into_iter()
          .filter(|item| !picked.with(|list| list.iter().any(|file| file.draft_id == item.id)))
          .filter(|item| !gone_ids.with_value(|gone| gone.contains(&item.id)))
          .collect::<Vec<DraftFileItem>>()
      }),
    };
    this.free_previews();
    this.keep_in_draft();
    this.follow_draft();
    this
  }

  /// Reactive: whether there is a file to send.
  pub(super) fn has_files(self) -> bool {
    !self.picked.with(Vec::is_empty) || self.other_files.with(|files| files.iter().any(is_sendable))
  }

  pub(super) fn has_files_untracked(self) -> bool {
    untrack(|| self.has_files())
  }

  /// Whether the server held one of the draft's files too long and dropped it.
  pub(super) fn has_expired_untracked(self) -> bool {
    self
      .other_files
      .with_untracked(|files| files.iter().any(|item| item.state == DraftFileState::Expired))
  }

  /// Reads small files into memory; large ones stay `File`s until the send (`large_files`).
  pub(super) fn add(self, files: Vec<PageFile>) {
    let limit = self.state.read(|backend| backend.max_upload_bytes());
    for PageFile { file, maybe_in_shell } in files {
      let size = file.size() as u64;
      if limit.is_some_and(|limit| size > limit) {
        self.upload_error.set(Some(self.i18n.t_with(
          "composer-file-too-large",
          &[
            ("name", &file.name()),
            ("limit", &format_bytes(limit.unwrap_or_default())),
          ],
        )));
        continue;
      }
      self.upload_error.set(None);
      // The chip shows at once, so a send right away takes the file along (#2387); what is read
      // below (thumbnail, poster, a HEIC photo as JPEG) replaces it when it is ready.
      let draft_id = new_draft_id();
      let media_type = media_type_for(&file.name(), &file.type_());
      self.picked.update(|list| {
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
        let is_attached = self
          .picked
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
              self
                .picked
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
            match replace_read_file(self.picked, read) {
              // Now it goes up with the draft (#1220), or is handed over for it.
              None => {
                let maybe_read = self
                  .picked
                  .try_with_untracked(|list| list.iter().find(|file| file.draft_id == read_id).cloned())
                  .flatten();
                if let Some(read) = maybe_read {
                  self.attach_to_draft(read);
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
            self
              .picked
              .try_update(|list| list.retain(|waiting| waiting.draft_id != draft_id));
            let text = self
              .i18n
              .t_with("composer-file-unreadable", &[("name", &file.name())]);
            // The composer may be gone by now; see `add_read_file`.
            self.upload_error.set_if_alive(Some(text));
          },
        }
      });
    }
  }

  /// Large files the desktop shell keeps.
  pub(super) fn add_from_shell(self, files: Vec<ShellFile>) {
    self
      .picked
      .update(|list| list.extend(files.into_iter().map(pending_file_in_shell)));
  }

  /// The files chosen in a file input, which is empty again afterwards.
  pub(super) fn take_from(self, input: NodeRef<html::Input>) {
    let Some(element) = input.get_untracked() else {
      return;
    };
    if let Some(files) = element.files() {
      self.add(
        (0..files.length())
          .filter_map(|i| files.item(i))
          .map(PageFile::from)
          .collect(),
      );
    }
    element.set_value("");
  }

  /// The files for the message being sent. They count as gone from the draft from now on.
  pub(super) fn take_for_send(self) -> OutgoingFiles {
    let mut ready = Vec::new();
    let mut large = Vec::new();
    let local = self.picked.get_untracked();
    let others: Vec<DraftFileItem> = self
      .other_files
      .get_untracked()
      .into_iter()
      .filter(is_sendable)
      .collect();
    let sent = SentFiles {
      picked: local.clone(),
      draft_ids: local
        .iter()
        .map(|file| file.draft_id.clone())
        .chain(others.iter().map(|item| item.id.clone()))
        .collect(),
    };
    self
      .gone_ids
      .update_value(|gone| gone.extend(sent.draft_ids.iter().cloned()));
    // The row of the message shows the chips' pictures until its own are there (#2269).
    for file in &local {
      if let Some(url) = &file.maybe_preview_url {
        crate::local_previews::offer(&file.draft_id, url.clone());
        self.handed_over.update_value(|handed| handed.push(url.clone()));
      }
    }
    // The core takes the draft's upload where it has one, and reads the file named here otherwise.
    for file in local {
      if let Some(upload) = draft_upload(&file) {
        ready.push(upload);
      } else if let Some(picked) = file.large_file() {
        let start = || large_files::hand_over(picked.clone());
        let handover = match self
          .handovers
          .try_update_value(|running| running.take(&file.draft_id, start))
        {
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
    ready.extend(others.iter().map(from_draft));
    OutgoingFiles { ready, large, sent }
  }

  /// Takes the picked files' chips away once their message is on its way.
  pub(super) fn clear(self) {
    self.picked.set(Vec::new());
  }

  /// The message was refused: its files wait here again, before any picked since. Nothing to do once
  /// the composer is gone: the draft still has what it had.
  pub(super) fn give_back(self, sent: SentFiles) {
    let is_alive = self
      .gone_ids
      .try_update_value(|gone| gone.retain(|id| !sent.draft_ids.contains(id)))
      .is_some();
    if !is_alive {
      return;
    }
    let in_draft: Vec<String> = self
      .draft_files
      .with_untracked(|files| files.iter().map(|item| item.id.clone()).collect());
    // Notifies also when nothing is added, so `other_files` looks at `gone_ids` again.
    self.picked.try_update(|list| {
      list.splice(0..0, sent.returning(&in_draft));
    });
  }

  fn remove_from_draft(self, id: &str) {
    self.gone_ids.update_value(|gone| gone.push(id.to_owned()));
    self
      .state
      .write(|backend| backend.remove_draft_file(self.conversation, self.maybe_thread, id));
  }

  /// What each picked file's chip shows: ID, name, preview, whether it can be edited and whether it
  /// is a picture.
  fn chips(self) -> Vec<(String, String, Option<String>, bool, bool)> {
    self
      .picked
      .get()
      .into_iter()
      .map(|file| {
        let is_editable = is_editable_picture(&file);
        let is_picture = essence(&file.media_type).starts_with("image/");
        (
          file.draft_id,
          file.name,
          file.maybe_preview_url,
          is_editable,
          is_picture,
        )
      })
      .collect::<Vec<(String, String, Option<String>, bool, bool)>>()
  }

  fn free_previews(self) {
    // Thumbnails of files that were removed free their object URL. Those of sent files were handed
    // to their message's row (`local_previews`), which frees them.
    Effect::new(move |previous: Option<Vec<String>>| {
      let current: Vec<String> = self.picked.with(|list| {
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
        let was_handed_over = self
          .handed_over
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
  }

  /// Files go up with the draft as they are attached (#1220): the draft keeps them after this
  /// composer closes and on the user's other devices. One removed here leaves the draft; one sent
  /// was taken by its message.
  fn keep_in_draft(self) {
    Effect::new(move |previous: Option<Vec<String>>| {
      let current: Vec<PendingFile> = self.picked.get();
      let known = previous.unwrap_or_default();
      for id in known
        .iter()
        .filter(|id| !current.iter().any(|file| &file.draft_id == *id))
      {
        self.handovers.update_value(|running| running.forget(id));
        if !self.listing.with_value(|listing| listing.has_left(id))
          && !self.gone_ids.with_value(|gone| gone.contains(id))
        {
          self.gone_ids.update_value(|gone| gone.push(id.clone()));
          self
            .state
            .write(|backend| backend.remove_draft_file(self.conversation, self.maybe_thread, id));
        }
      }
      for file in current.iter().filter(|file| !known.contains(&file.draft_id)) {
        untrack(|| self.attach_to_draft(file.clone()));
      }
      current.into_iter().map(|file| file.draft_id).collect()
    });
  }

  fn attach_to_draft(self, file: PendingFile) {
    if let Some(upload) = draft_upload(&file) {
      self.state.write(|backend| {
        backend.attach_draft_files(
          self.conversation,
          self.maybe_thread,
          vec![upload],
          DraftFileTravel::WithDraft,
        )
      });
      return;
    }
    let Some(picked) = file.large_file() else {
      return;
    };
    let Some(handover) = self
      .handovers
      .try_update_value(|running| running.join(&file.draft_id, || large_files::hand_over(picked)))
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
      let is_waiting = self.picked.try_update(|list| {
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
        self.state.try_write(|backend| {
          backend.attach_draft_files(
            self.conversation,
            self.maybe_thread,
            vec![upload],
            DraftFileTravel::WithDraft,
          )
        });
      }
    });
  }

  /// A file picked here and removed or sent on another device goes; the text stays as typed, and a
  /// file the draft doesn't list yet stays.
  fn follow_draft(self) {
    Effect::new(move |_| {
      let draft = self.draft_files.get();
      let held = self.editing.get();
      let picked: Vec<String> = self
        .picked
        .with(|list| list.iter().map(|file| file.draft_id.clone()).collect());
      let left = self
        .listing
        .try_update_value(|listing| listing.take_left(&picked, &draft, held.as_deref()))
        .unwrap_or_default();
      if !left.is_empty() {
        self
          .picked
          .update(|list| list.retain(|file| !left.contains(&file.draft_id)));
      }
    });
  }
}

/// The picked files and the draft's files from elsewhere, each with a button that removes it.
#[component]
pub(super) fn AttachmentChips(attachments: Attachments) -> impl IntoView {
  let i18n = use_i18n();
  view_part(move || {
    view! {
      <Show when=move || !attachments.picked.with(Vec::is_empty) || !attachments.other_files.with(Vec::is_empty) fallback=|| ()>
        <ul class="attachment-chips" aria-label=move || i18n.t("composer-attachments")>
          <For each=move || attachments.chips() key=|(id, name, url, ..)| (id.clone(), name.clone(), url.clone()) let:item>
            {
              let (id, name, maybe_preview_url, is_editable, is_picture) = item;
              let edit_id = id.clone();
              let edit_label = name.clone();
              let leading = match (maybe_preview_url, is_editable) {
                // A picture opens the editor (crop and rotate) from its thumbnail.
                (Some(url), true) => view! {
                  <button
                    type="button"
                    class="chip-thumb-button"
                    aria-label=move || i18n.t_with("picture-edit", &[("name", &edit_label)])
                    title=move || i18n.t("picture-edit-title")
                    on:click=move |_| attachments.editing.set(Some(edit_id.clone()))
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
                    on:click=move |_| attachments.picked.update(|list| list.retain(|file| file.draft_id != id))
                  >
                    <Icon name=IconName::Close />
                  </button>
                </li>
              }
            }
          </For>
          <For
            each=move || attachments.other_files.get()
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
                    on:click=move |_| attachments.remove_from_draft(&id)
                  >
                    <Icon name=IconName::Close />
                  </button>
                </li>
              }
            }
          </For>
        </ul>
      </Show>
    }
  })
}

/// The editor of the picture whose chip was pressed.
#[component]
pub(super) fn AttachedPictureEditor(attachments: Attachments) -> impl IntoView {
  view_part(move || {
    view! {
      {move || {
        let id = attachments.editing.get()?;
        let file = attachments.picked.with_untracked(|list| list.iter().find(|file| file.draft_id == id).cloned())?;
        let FileContent::Read(bytes) = file.content else { return None };
        let on_done = Callback::new(move |(edited, media_type): (Vec<u8>, String)| {
          let maybe_url = object_url_of(&edited, &media_type);
          attachments.picked.update(|list| {
            if let Some(target) = list.iter_mut().find(|file| file.draft_id == id) {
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
          attachments.editing.set(None);
        });
        let on_cancel = Callback::new(move |()| attachments.editing.set(None));
        let media_type = file.media_type;
        Some(lazy_area(Place::Overlay, move || {
          crate::areas::picture_editor(bytes.to_vec(), media_type.clone(), on_done, on_cancel)
        }))
      }}
    }
  })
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
  fn a_refused_message_gives_back_the_files_the_draft_does_not_have() {
    let sent = SentFiles {
      picked: vec![
        file("listed.txt"),
        PendingFile {
          maybe_preview_url: Some("blob:given-to-the-row".into()),
          maybe_staged: Some(FileSource::Draft { id: "spent".into() }),
          ..file("not listed yet.txt")
        },
      ],
      draft_ids: vec!["listed.txt".into(), "not listed yet.txt".into()],
    };
    assert_eq!(
      sent.returning(&["listed.txt".into()]),
      vec![file("not listed yet.txt")]
    );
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
