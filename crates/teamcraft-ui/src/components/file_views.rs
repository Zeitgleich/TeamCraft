//! Files and link previews: inline pictures, picture grids and compact file cards under a message,
//! and the channel's files tab.
//!
//! - A picture shows inline at up to 360 px, in its aspect ratio: its thumbnail at once, the full
//!   file once it is downloaded and decrypted ([`crate::media_cache`], shared with the lightbox).
//!   Several pictures form a grid. A click opens the lightbox (`components::lightbox`).
//! - Actions float over a picture's top right on hover, focus or long-press; nothing is shown
//!   permanently. Other files are a compact card: icon, name, size, a download button and "…".
//! - Audio is a card that plays it in the conversation (`components::audio_card`, #802).
//!
//! Downloads to disk run in the client core, which reports progress and the local path
//! (`FileInfo::transfer`).

use std::cell::Cell;
use std::rc::Rc;

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use teamcraft_client_api::actions::{FileFailure, FileInfo, FileTransfer, LinkPreview, PixelSize};
use teamcraft_client_api::admin::format_bytes;
use teamcraft_client_api::file_search::CharRange;
use teamcraft_client_api::files_query::{
  FILES_PAGE_SIZE, FileKind, FileScope, FileSort, FilesPage, FilesQuery, MAX_STARRED_FILES,
};
use teamcraft_client_api::links::{LINKS_PER_PAGE, LinkInfo};
use teamcraft_client_api::media_viewer::{AlbumGrid, MAX_ALBUM_TILES};
use teamcraft_client_api::thumbnails::ThumbnailRef;
use teamcraft_client_api::upload_pill::UploadPill;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::animated_images::{PlayChoice, PlayState, toggled};
use crate::areas::{self, Place, lazy_area};
use crate::channel_access::can_share_files;
use crate::clock::format_date_time;
use crate::components::attachment_menu;
use crate::components::audio_card::{AudioCard, is_audio_card};
use crate::components::empty_state::EmptyState;
use crate::components::file_search::{
  FileSearchEmpty, FileSearchField, FileSearchStatus, highlighted_name, use_file_search,
};
use crate::components::icons::{Icon, IconName};
use crate::components::lightbox::prefers_reduced_motion;
use crate::components::lightbox_controls::small_still_frame;
use crate::components::live_photo::{LiveBadge, LiveMotion, LiveVideo};
use crate::components::menu_placement::use_menu_placement;
use crate::components::message_actions::{copy_to_clipboard, reply_to_file};
use crate::components::message_toolbar::{ToolbarHost, move_in_menu, use_first_item_focus};
use crate::components::progress_ring::{LoadPhase, LoadRing, ProgressRing};
use crate::components::sheet::{PopoverBackdrop, Sheet};
use crate::components::sliding_indicator::SlidingIndicator;
use crate::components::video_player::has_network_error;
use crate::drag_out::FileDrag;
use crate::i18n::{I18n, use_i18n};
use crate::lightbox::{MediaKey, MediaKind, VideoFailure};
use crate::local_previews;
use crate::media_cache::{self, INLINE_RENDITION_SIDE, Rendition};
use crate::media_formats::animation_label;
use crate::media_layout::{
  EmbedImage, MAX_INLINE_VIDEO_BYTES, fit_picture, format_duration, inline_size, loads_inline,
};
use crate::media_stream::{self, VideoSource};
use crate::model::{ConversationId, MessageId};
use crate::object_url::{FetchError, ObjectUrl};
use crate::picture_retries::{PictureRetries, use_picture_retries};
use crate::prefs::ImageSize;
use crate::preview::PreviewKind;
use crate::state::{AppState, Overlay, use_app_state};
use crate::thumbnail_cache;

/// From this size on, a transfer's progress is told in bytes ("12 MB / 48 MB"), below in percent.
const LARGE_TRANSFER_BYTES: u64 = 1024 * 1024;

/// The files attached to one message: pictures and videos inline (one large, several in a grid),
/// everything else as cards. Pictures still going up show where they will be, from their local
/// thumbnail. While they go up, one control for all of them (`upload`): a pill in the pictures'
/// corner, or a row under documents.
#[component]
pub fn MessageFiles(files: Vec<FileInfo>, upload: Signal<Option<UploadPill>>) -> impl IntoView {
  let maybe_upload = files
    .first()
    .map(|file| MessageUpload::new(file.conversation, file.message));
  // Files that finished uploading and are not transferring right now can be saved together.
  let downloadable: Vec<FileInfo> = files
    .iter()
    .filter(|file| {
      file.file_id.parse::<u64>().is_ok()
        && !matches!(
          file.transfer,
          FileTransfer::Uploading { .. }
            | FileTransfer::UploadStalled { .. }
            | FileTransfer::Downloading { .. }
        )
    })
    .cloned()
    .collect();
  let download_all = (downloadable.len() > 1).then(|| view! { <DownloadAll files=downloadable /> });
  // Each file with its place among the message's files, which names its local picture while it
  // goes up (`local_previews`).
  let (media, cards): (Vec<PlacedFile>, Vec<PlacedFile>) = files
    .into_iter()
    .enumerate()
    .partition(|(_, file)| MediaKey::of(file).is_some() || is_media_upload(file));
  let has_media = !media.is_empty();
  let media = match media.len() {
    0 => ().into_any(),
    1 => media
      .into_iter()
      .map(|(place, file)| tile(file, place, TileLayout::Single))
      .collect_view()
      .into_any(),
    _ => view! { <MediaGrid files=media /> }.into_any(),
  };
  let control = move |place: UploadPlace| {
    maybe_upload.map(|actions| view! { <UploadControl upload=upload actions=actions place=place /> })
  };
  let media = has_media.then(|| {
    view! {
      <div class="msg-media">
        {media}
        {control(UploadPlace::Corner)}
      </div>
    }
  });
  view! {
    <div class="msg-files">
      {media}
      {cards.into_iter().map(|(_, file)| match is_audio_card(&file) {
        true => view! { <AudioCard file=file /> }.into_any(),
        false => view! { <FileCard file=file /> }.into_any(),
      }).collect_view()}
      {(!has_media).then(|| control(UploadPlace::Row))}
      {download_all}
    </div>
  }
}

/// The same files with the bytes of uploads left out, so a view built from them changes when a
/// transfer changes state, not on every chunk (the [`UploadControl`] follows the bytes).
pub fn without_upload_bytes(files: &[FileInfo]) -> Vec<FileInfo> {
  files
    .iter()
    .cloned()
    .map(|mut file| {
      if let FileTransfer::Uploading { .. } = file.transfer {
        file.transfer = FileTransfer::Uploading {
          done_bytes: 0,
          total_bytes: 0,
          failed_attempts: 0,
        };
      }
      file
    })
    .collect()
}

/// A file with its place among its message's files.
type PlacedFile = (usize, FileInfo);

/// Where a message's one upload control sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UploadPlace {
  /// A translucent pill in the top-start corner of the picture or album.
  Corner,
  /// A compact row in the bubble, under documents.
  Row,
}

/// The one control of a message's upload (Signal-style): a ring for all its files with a stop
/// square that cancels them, and "Processing…" or "3.2 MB / 70 MB" next to it; "Try again" once
/// it stopped. Gone when the files are up. The ring follows `upload` without being built again, so
/// it fills smoothly.
#[component]
fn UploadControl(
  upload: Signal<Option<UploadPill>>,
  actions: MessageUpload,
  place: UploadPlace,
) -> impl IntoView {
  let i18n = use_i18n();
  let is_failed = move || matches!(upload.get(), Some(UploadPill::Failed { .. }));
  let label = move || match upload.get() {
    Some(UploadPill::Processing) | None => i18n.t("file-upload-processing"),
    Some(UploadPill::Retrying) => i18n.t("file-upload-retrying"),
    Some(UploadPill::Sending {
      done_bytes,
      total_bytes,
    }) => i18n.t_with(
      "file-progress-bytes",
      &[
        ("done", &format_bytes(done_bytes)),
        ("total", &format_bytes(total_bytes)),
      ],
    ),
    Some(UploadPill::Failed { reason }) => i18n.t(stall_key(reason)),
  };
  let maybe_fraction = Signal::derive(move || upload.get().and_then(UploadPill::fraction));
  let going_up = move || {
    view! {
      <button
        type="button"
        class="upload-stop"
        aria-label=move || i18n.t("file-cancel-upload")
        title=move || i18n.t("file-cancel-upload")
        on:click=move |ev| {
          ev.stop_propagation();
          actions.cancel();
        }
      >
        <ProgressRing maybe_fraction=maybe_fraction />
        <span class="upload-stop-square" aria-hidden="true"></span>
      </button>
      <span class="upload-pill-text" role="status">{label}</span>
    }
  };
  let failed = move || {
    view! {
      <button
        type="button"
        class="upload-retry"
        title=label
        on:click=move |ev| {
          ev.stop_propagation();
          actions.retry();
        }
      >
        <Icon name=IconName::ArrowUp />
        <span>{move || i18n.t("file-retry")}</span>
      </button>
      <span class="visually-hidden" role="alert">{label}</span>
      <button
        type="button"
        class="upload-dismiss"
        aria-label=move || i18n.t("file-cancel-upload")
        title=move || i18n.t("file-cancel-upload")
        on:click=move |ev| {
          ev.stop_propagation();
          actions.cancel();
        }
      >
        <Icon name=IconName::Close />
      </button>
    }
  };
  view! {
    <Show when=move || upload.get().is_some() fallback=|| ()>
      <div
        class="upload-pill"
        class:is-corner=place == UploadPlace::Corner
        class:is-row=place == UploadPlace::Row
        class:is-failed=is_failed
      >
        <Show when=is_failed fallback=going_up>
          {failed}
        </Show>
      </div>
    </Show>
  }
}

/// What a message's upload control does: cancel all its files, or try again at once.
#[derive(Clone, Copy)]
struct MessageUpload {
  state: AppState,
  conversation: ConversationId,
  message: MessageId,
}

impl MessageUpload {
  fn new(conversation: ConversationId, message: MessageId) -> Self {
    Self {
      state: use_app_state(),
      conversation,
      message,
    }
  }

  fn cancel(self) {
    self
      .state
      .write(|backend| backend.cancel_message_upload(self.conversation, self.message));
  }

  fn retry(self) {
    self
      .state
      .write(|backend| backend.retry_send(self.conversation, self.message));
  }
}

/// "3 files · Download all" under several attachments, once more than one is on the server.
#[component]
fn DownloadAll(files: Vec<FileInfo>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let count = files.len();
  let download = move |_| save_attachments(state, i18n, &files);
  view! {
    <div class="files-bar">
      <span class="files-count">{move || i18n.t_count("files-count", count)}</span>
      <button type="button" class="link-btn" on:click=download>
        <Icon name=IconName::Download />
        {move || i18n.t("files-download-all")}
      </button>
    </div>
  }
}

/// How a picture is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileLayout {
  /// Alone: its own aspect ratio within the inline box.
  Single,
  /// In a grid: a square crop; the last tile may count the hidden ones.
  Grid { maybe_hidden: Option<usize> },
}

/// Several pictures of a message as a grid, each with its place among the message's files; each
/// tile has its own actions.
#[component]
fn MediaGrid(files: Vec<PlacedFile>) -> impl IntoView {
  // The same album on every platform: two to four tiles, "+N" on the last (#240).
  let grid = AlbumGrid::of(files.len()).unwrap_or(AlbumGrid {
    tiles: files.len().min(MAX_ALBUM_TILES),
    hidden: 0,
  });
  let tiles = files
    .into_iter()
    .take(grid.tiles)
    .enumerate()
    .map(|(index, (place, file))| {
      let layout = TileLayout::Grid {
        maybe_hidden: grid.hidden_at(index),
      };
      tile(file, place, layout)
    })
    .collect_view();
  view! {
    <div class="media-grid" data-tiles=grid.tiles.to_string()>
      {tiles}
    </div>
  }
}

/// A sent picture or video, or one still going up; `place` is its place among the message's files.
fn tile(file: FileInfo, place: usize, layout: TileLayout) -> AnyView {
  match MediaKey::of(&file) {
    Some(_) => view! { <MediaTile file=file place=place layout=layout /> }.into_any(),
    None => view! { <UploadTile file=file place=place layout=layout /> }.into_any(),
  }
}

/// A picture or video of the user's own message that is going up, or failed to.
fn is_media_upload(file: &FileInfo) -> bool {
  MediaKind::of(&file.media_type).is_some()
    && matches!(
      file.transfer,
      FileTransfer::Uploading { .. } | FileTransfer::UploadStalled { .. } | FileTransfer::UploadFailed { .. }
    )
}

/// A picture of a message that is still going up where the sent picture will be, at the same size,
/// so nothing moves when it is sent: the picture the user picked while this app has it
/// ([`local_previews`], #2269), shown as it is, else its thumbnail. Only a file that failed for good
/// says so on its tile; the progress is the message's one [`UploadControl`].
#[component]
fn UploadTile(file: FileInfo, place: usize, layout: TileLayout) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let kind = MediaKind::of(&file.media_type).unwrap_or(MediaKind::Image);
  let maybe_local = local_preview(&file, place, kind);
  let is_local = maybe_local.is_some();
  let thumbnail = match is_local {
    true => None,
    false => thumbnail_cache::maybe_url(file.maybe_thumbnail.as_ref()),
  };
  let maybe_src = maybe_local.or_else(|| thumbnail.as_ref().map(|url| url.as_str().to_owned()));
  // Revoked when the row leaves the screen.
  StoredValue::new_local(thumbnail);
  let maybe_thumbnail_size = file.maybe_thumbnail.as_ref().and_then(ThumbnailRef::size);
  let maybe_dimensions = file.maybe_dimensions;
  let maybe_size = move || {
    (layout == TileLayout::Single)
      .then(|| {
        let image_size = state.settings.prefs.with(|prefs| prefs.display.image_size);
        tile_size(maybe_dimensions, maybe_thumbnail_size, image_size)
      })
      .flatten()
  };
  let media_width = move || {
    maybe_size()
      .map(|(width, _)| format!("{width}px"))
      .unwrap_or_default()
  };
  let media_height = move || {
    maybe_size()
      .map(|(_, height)| format!("{height}px"))
      .unwrap_or_default()
  };
  let name = file.file_name.clone();
  let picture = match maybe_src {
    Some(src) => view! { <img src=src alt=name class:is-preview=!is_local draggable="false" /> }.into_any(),
    None => view! { <span class="media-placeholder"><Icon name=file_icon(Some(kind)) /></span> }.into_any(),
  };
  // Going up or stalled: the message's one control over the pictures says so, not each tile.
  let status = match file.transfer {
    FileTransfer::UploadFailed {
      reason,
      maybe_limit_bytes,
    } => view! {
      <span class="upload-state is-failed" role="alert">
        <span>{move || upload_failure_text(i18n, reason, maybe_limit_bytes)}</span>
      </span>
    }
    .into_any(),
    _ => ().into_any(),
  };
  let has_size = maybe_dimensions.is_some() || maybe_thumbnail_size.is_some();
  view! {
    <div
      class="media-tile is-uploading"
      class:media-single=layout == TileLayout::Single
      class:has-size=has_size
      style:--media-w=media_width
      style:--media-h=media_height
    >
      <span class="media-open">{picture}</span>
      {status}
    </div>
  }
}

/// The picture the user picked for their own file at `place` while this app has it
/// ([`local_previews`]). Not for animations, which play only as the user chose.
fn local_preview(file: &FileInfo, place: usize, kind: MediaKind) -> Option<String> {
  (kind != MediaKind::Animated)
    .then(|| local_previews::url_of(file.message, place, &file.file_name))
    .flatten()
}

/// How far a transfer got, as a ring; a turning one before the first bytes moved.
#[component]
pub(crate) fn TransferRing(done_bytes: u64, total_bytes: u64) -> impl IntoView {
  let percent = percent_of(done_bytes, total_bytes);
  match done_bytes {
    0 => view! { <span class="spinner" aria-hidden="true"></span> }.into_any(),
    _ => view! {
      <span class="transfer-ring" style:--media-progress=percent.to_string() aria-hidden="true"></span>
    }
    .into_any(),
  }
}

/// A transfer's progress in words: bytes of large files ("12 MB / 48 MB"), percent of small ones.
fn transfer_label(i18n: I18n, done_bytes: u64, total_bytes: u64) -> String {
  if total_bytes >= LARGE_TRANSFER_BYTES {
    return i18n.t_with(
      "file-progress-bytes",
      &[
        ("done", &format_bytes(done_bytes)),
        ("total", &format_bytes(total_bytes)),
      ],
    );
  }
  i18n.t_with(
    "file-progress-percent",
    &[("percent", &percent_of(done_bytes, total_bytes).to_string())],
  )
}

fn percent_of(done_bytes: u64, total_bytes: u64) -> u64 {
  match total_bytes {
    0 => 0,
    total => u64::try_from(u128::from(done_bytes.min(total)) * 100 / u128::from(total)).unwrap_or(100),
  }
}

/// The inline size of a single picture: the sender's exact size, else its thumbnail's.
fn tile_size(
  maybe_dimensions: Option<PixelSize>,
  maybe_thumbnail_size: Option<(u32, u32)>,
  image_size: ImageSize,
) -> Option<(u32, u32)> {
  match (maybe_dimensions, maybe_thumbnail_size) {
    (Some(picture), _) => Some(fit_picture(picture.width, picture.height, image_size)),
    (None, Some((width, height))) => Some(inline_size(width, height, image_size)),
    (None, None) => None,
  }
}

/// One picture or video: the thumbnail at once, the full picture when it is loaded, a click opens
/// the lightbox, and the actions float over it.
#[component]
fn MediaTile(file: FileInfo, place: usize, layout: TileLayout) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // `MessageFiles` only puts files with a key here.
  let Some(key) = MediaKey::of(&file) else {
    return ().into_any();
  };
  let kind = MediaKind::of(&file.media_type).unwrap_or(MediaKind::Image);
  let conversation = file.conversation;
  let thumbnail = thumbnail_cache::maybe_url(file.maybe_thumbnail.as_ref());
  let maybe_thumbnail_size = file.maybe_thumbnail.as_ref().and_then(ThumbnailRef::size);
  // The sender's size of the picture is exact; older messages only have the thumbnail's.
  let maybe_dimensions = file.maybe_dimensions;
  // The user's own picture just sent stays as it was while it goes up (#2269), until the
  // picture from the core is there: no blurred thumbnail in between.
  let maybe_local = local_preview(&file, place, kind);
  let is_local = maybe_local.is_some();
  let thumbnail_src = maybe_local.or_else(|| thumbnail.as_ref().map(|url| url.as_str().to_owned()));
  let has_thumbnail = thumbnail_src.is_some();
  // Revoked when the row leaves the screen.
  StoredValue::new_local(thumbnail);
  // The lightbox opened from here knows the file while its own list doesn't have it yet; held as
  // long as the tile is.
  let shown = Rc::new(file.clone());
  media_cache::remember_shown(key, &shown);
  StoredValue::new_local(shown);
  let loads = loads_inline(kind, file.size_bytes);
  // Nothing to show and nothing to load (a format this platform may not decode, too large to fetch
  // by itself): a file card instead of a grey box (issue #337). Videos keep their tile and play in
  // the lightbox.
  if !has_thumbnail && !loads && kind != MediaKind::Video {
    return view! { <FileCard file=file /> }.into_any();
  }
  let inline = InlineLoad {
    conversation,
    key,
    media_type: StoredValue::new(file.media_type.clone()),
    maybe_content_sha256: file
      .maybe_content_sha256
      .as_deref()
      .and_then(teamcraft_client_api::media::sha256_from_hex),
    full: RwSignal::new_local(media_cache::cached(key, Rendition::Inline)),
    is_broken: RwSignal::new(false),
    is_unavailable: RwSignal::new(false),
    is_loading: RwSignal::new(false),
    has_failed: RwSignal::new(false),
    has_thumbnail,
    maybe_retries: use_picture_retries(),
  };
  let InlineLoad {
    full,
    is_broken,
    is_unavailable,
    is_loading,
    has_failed,
    ..
  } = inline;
  // An animated file only comes down once it is to move (below).
  if full.get_untracked().is_none() && loads && kind == MediaKind::Image {
    inline.start();
  }
  // A WebP, APNG or AVIF only says that it moves once it is here.
  let is_animation =
    move || kind == MediaKind::Animated || full.with(|url| url.as_ref().is_some_and(|url| url.is_animated()));
  let tile_node = NodeRef::<html::Div>::new();
  let is_on_screen = RwSignal::new(false);
  watch_on_screen(tile_node, is_on_screen, Signal::derive(is_animation));
  let is_hovered = RwSignal::new(false);
  let choice = RwSignal::new(PlayChoice::Unset);
  let is_motion_reduced = prefers_reduced_motion();
  let play_state = Memo::new(move |_| PlayState {
    mode: state
      .settings
      .prefs
      .with(|prefs| prefs.display.animated_images)
      .effective(is_motion_reduced),
    choice: choice.get(),
    is_hovered: is_hovered.get(),
    is_visible: is_on_screen.get() && !matches!(state.overlay.get(), Overlay::Lightbox(..)),
  });
  let plays = move || is_animation() && play_state.get().plays();
  // A Live Photo or Motion Photo (#2181): its motion plays over it on hover, or on the badge's
  // request; with reduced motion only on request.
  let maybe_live = (kind == MediaKind::Image)
    .then(|| LiveMotion::of(&file))
    .flatten();
  if let Some(live) = maybe_live {
    let is_lightbox_open = move || matches!(state.overlay.get(), Overlay::Lightbox(..));
    live.play_while(move || {
      !is_lightbox_open() && (live.is_requested.get() || (is_hovered.get() && !is_motion_reduced))
    });
  }
  // Its first frame stands in while it doesn't move; only without a thumbnail is one made from it.
  let still = RwSignal::new_local(None::<Rc<ObjectUrl>>);
  if kind != MediaKind::Video {
    Effect::new(move |_| {
      let is_wanted = plays() && kind == MediaKind::Animated && loads;
      if is_wanted && !is_loading.get() && !has_failed.get() && full.with_untracked(Option::is_none) {
        inline.start();
      }
    });
  }
  // A picture that doesn't move shows itself; one that does stays still under its moving copy.
  let shown_full = move || {
    full.with(|maybe_url| {
      maybe_url
        .as_ref()
        .filter(|url| !url.is_animated())
        .map(|url| url.as_str().to_owned())
    })
  };
  let is_full = move || shown_full().is_some();
  let src = move || {
    shown_full()
      .or_else(|| still.with(|still| still.as_ref().map(|still| still.as_str().to_owned())))
      .or_else(|| thumbnail_src.clone())
  };
  // Only in the DOM while it moves: a removed image costs no decoding and no timers.
  let moving_src = move || {
    plays()
      .then(|| {
        full.with(|maybe_url| {
          maybe_url
            .as_ref()
            .filter(|url| url.is_animated())
            .map(|url| url.as_str().to_owned())
        })
      })
      .flatten()
  };
  // Pictures with transparency: the still frame must not show through once the moving one paints.
  let is_moving_painted = RwSignal::new(false);
  Effect::new(move |_| {
    if moving_src().is_none() {
      is_moving_painted.set(false);
    }
  });
  let is_moving = move || moving_src().is_some();
  // Only once it stops, and at the size the conversation shows: a sender can leave out the thumbnail.
  let is_still_asked = StoredValue::new(false);
  Effect::new(move |_| {
    let maybe_animation = full.with(|url| url.clone().filter(|url| url.is_animated()));
    let Some(url) = maybe_animation.filter(|_| !has_thumbnail && !is_moving()) else {
      return;
    };
    if is_still_asked.get_value() {
      return;
    }
    is_still_asked.set_value(true);
    spawn_local(async move {
      if let Some(frame) = small_still_frame(url.as_str(), INLINE_RENDITION_SIDE).await {
        still.try_set(Some(Rc::new(frame)));
      }
    });
  });
  let is_coming = move || plays() && is_loading.get();
  // The full picture coming down behind the thumbnail: the upload's ring over it, filling once the
  // core says how far it got; a retry once it failed. Animations say it on their play button.
  let maybe_progress = match file.transfer {
    FileTransfer::Downloading {
      done_bytes,
      total_bytes,
    } => Some((done_bytes, total_bytes)),
    _ => None,
  };
  let load_ring = Memo::new(move |_| {
    let phase = match (full.with(Option::is_some), is_loading.get(), is_unavailable.get()) {
      (true, ..) => LoadPhase::Ready,
      (false, true, _) => LoadPhase::Loading,
      (false, false, true) => LoadPhase::Failed,
      (false, false, false) => LoadPhase::Idle,
    };
    match kind {
      MediaKind::Image => LoadRing::of(phase, maybe_progress),
      MediaKind::Animated | MediaKind::Video => LoadRing::Hidden,
    }
  });
  // Not loaded (the storage is down, the network gone) and nothing else to show: asked for again
  // with the app's other pictures, without waiting for a click. The button is a shortcut.
  if let Some(retries) = inline.maybe_retries {
    Effect::new(move |maybe_round: Option<u32>| {
      let round = retries.round();
      if maybe_round.is_some_and(|before| before != round)
        && is_unavailable.get_untracked()
        && !is_loading.get_untracked()
      {
        inline.start();
      }
      round
    });
  }
  // The file couldn't come down for an image the user asked to see move: say so and offer a retry.
  Effect::new(move |_| {
    if has_failed.get() && choice.get_untracked() == PlayChoice::Playing {
      is_unavailable.set(true);
    }
  });
  let on_moving_error = move |_| {
    full.set(None);
    has_failed.set(true);
    is_broken.set(!has_thumbnail);
  };
  let toggle_motion = move |_| {
    choice.set(toggled(is_moving() || is_coming()));
    has_failed.set(false);
    is_unavailable.set(false);
  };
  // The browser couldn't decode what it was given: the picture, or the thumbnail before the picture
  // was there. Either way this platform shows it as a file.
  let on_error = move |_| {
    if is_full() {
      // Back to the thumbnail if there is one; the lightbox explains the rest.
      full.set(None);
      is_broken.set(!has_thumbnail);
    } else if full.with_untracked(Option::is_none) {
      is_broken.set(true);
    }
  };
  // Long-press on touch screens opens the context menu event: it shows the actions instead.
  let is_pinned = RwSignal::new(false);
  let is_touch = StoredValue::new(false);
  let maybe_menu = attachment_menu::use_attachment_menu();
  let tile_actions = FileActions::new(state, &file);
  let drag = FileDrag::new(state, i18n, &file);
  let file = StoredValue::new(file);
  let name = file.with_value(|file| file.file_name.clone());
  let label = name.clone();
  // Follows the "Image size" setting. Set as CSSOM properties, not a `style` attribute: the CSP
  // (`style-src 'self'`) blocks those.
  let maybe_size = move || {
    if layout != TileLayout::Single {
      return None;
    }
    let image_size = state.settings.prefs.with(|prefs| prefs.display.image_size);
    tile_size(maybe_dimensions, maybe_thumbnail_size, image_size)
  };
  let media_width = move || {
    maybe_size()
      .map(|(width, _)| format!("{width}px"))
      .unwrap_or_default()
  };
  let media_height = move || {
    maybe_size()
      .map(|(_, height)| format!("{height}px"))
      .unwrap_or_default()
  };
  let maybe_hidden = match layout {
    TileLayout::Grid { maybe_hidden } => maybe_hidden,
    TileLayout::Single => None,
  };
  let is_single = layout == TileLayout::Single;
  // A large picture or video on its way down shows how far it got.
  let downloading = file.with_value(|file| match file.transfer {
    FileTransfer::Downloading {
      done_bytes,
      total_bytes,
    } if total_bytes >= LARGE_TRANSFER_BYTES => Some((done_bytes, total_bytes)),
    _ => None,
  });
  let has_size = maybe_dimensions.is_some() || maybe_thumbnail_size.is_some();
  let badge = file.with_value(|file| animation_label(&file.media_type));
  let size_bytes = file.with_value(|file| file.size_bytes);
  // Says there is motion behind a still frame.
  let has_badge = move || is_animation() && !is_moving();
  // Too large to load by itself: it moves in the lightbox.
  let can_toggle = move || is_animation() && loads;
  let maybe_duration = file
    .with_value(|file| file.maybe_duration_ms)
    .map(format_duration);
  let playback = InlinePlayback::new(
    state,
    conversation,
    key,
    file.with_value(|file| file.media_type.clone()),
    // Videos play in the row only as a single tile (not in a grid) and when the player can hold
    // the whole file.
    kind == MediaKind::Video && is_single && size_bytes <= MAX_INLINE_VIDEO_BYTES,
  );
  let open_lightbox = move || {
    playback.stop();
    state.overlay.set(Overlay::Lightbox(conversation, key));
  };
  let tile = move || {
    let (name, label, badge) = (name.clone(), label.clone(), badge.clone());
    let player_label = label.clone();
    let open_label = label.clone();
    let maybe_duration = maybe_duration.clone();
    let src = src.clone();
    view! {
      <div
        node_ref=tile_node
        class="media-tile"
        class:media-single=is_single
        class:has-size=has_size
        class:actions-pinned=move || is_pinned.get()
        style:--media-w=media_width
        style:--media-h=media_height
        on:pointerdown=move |ev: web_sys::PointerEvent| is_touch.set_value(ev.pointer_type() == "touch")
        // A touch has no hover (the browser still sends these around a tap).
        on:pointerenter=move |ev: web_sys::PointerEvent| is_hovered.set(ev.pointer_type() != "touch")
        on:pointerleave=move |_| is_hovered.set(false)
        // The keyboard's equivalent; a focus left by a click isn't one.
        on:focusin=move |ev: web_sys::FocusEvent| {
          let is_keyboard = event_target::<web_sys::Element>(&ev).matches(":focus-visible").unwrap_or(false);
          if is_keyboard {
            is_hovered.set(true);
          }
        }
        on:focusout=move |_| {
          is_hovered.try_set(false);
        }
        on:contextmenu=move |ev: web_sys::MouseEvent| {
          // A long-press shows the actions. A right click opens the app's menu in the desktop app
          // (#719) and on a picture of an album (#241); otherwise the browser keeps its own ("Save
          // image as", "Copy image").
          if is_touch.get_value() {
            ev.prevent_default();
            is_pinned.update(|pinned| *pinned = !*pinned);
          } else {
            file.with_value(|file| {
              attachment_menu::open_on_right_click(maybe_menu, &ev, file, false, tile_actions.is_in_album())
            });
          }
        }
      >
        <button
          class="media-open"
          data-media-key=key.dom_key()
          draggable=drag.draggable()
          on:dragstart=move |ev| drag.start(&ev)
          aria-label=move || match (playback.is_inline, is_animation(), is_moving()) {
            (true, ..) => i18n.t_with("video-play", &[("name", &open_label)]),
            (_, true, true) => i18n.t_with("media-open-animated-playing", &[("name", &open_label)]),
            (_, true, false) => i18n.t_with("media-open-animated-paused", &[("name", &open_label)]),
            _ => i18n.t_with("media-open", &[("name", &open_label)]),
          }
          on:click=move |_| match playback.is_inline {
            true => playback.start(),
            false => open_lightbox(),
          }
        >
          {move || match src() {
            Some(src) => view! {
              <img
                src=src
                alt=name.clone()
                class:is-preview=move || !is_local && !is_full() && !is_animation()
                class:is-under-moving=move || is_moving_painted.get()
                decoding="async"
                draggable="false"
                on:error=on_error
              />
            }
            .into_any(),
            None => view! { <span class="media-placeholder"><Icon name=file_icon(Some(kind)) /></span> }.into_any(),

          }}
          {move || moving_src().map(|src| view! {
            <img
              class="media-moving"
              src=src
              alt=""
              decoding="async"
              draggable="false"
              on:load=move |_| is_moving_painted.set(true)
              on:error=on_moving_error
            />
          })}
          {maybe_live.map(|live| view! { <LiveVideo motion=live /> })}
          {(kind == MediaKind::Video).then(|| view! { <span class="media-play-badge" aria-hidden="true"><Icon name=IconName::Play /></span> })}
          {move || has_badge().then(|| view! { <span class="media-gif-badge" aria-hidden="true">{badge.clone()}</span> })}
          {maybe_duration.map(|duration| view! { <span class="media-duration" aria-hidden="true">{duration}</span> })}
          {maybe_hidden.map(|hidden| view! { <span class="media-more" aria-hidden="true">{format!("+{hidden}")}</span> })}
        </button>
        {maybe_live.map(|live| view! { <LiveBadge motion=live /> })}
        {move || can_toggle().then(|| view! {
          <button
            class="media-motion"
            class:is-needed=move || !is_moving() && play_state.get().needs_button()
            aria-label=move || match is_moving() || is_coming() {
              true => i18n.t("media-animation-pause"),
              false => i18n.t("media-animation-play"),
            }
            on:click=toggle_motion
          >
            {move || match (is_coming() && !is_moving(), is_moving()) {
              (true, _) => view! { <span class="spinner" aria-hidden="true"></span> }.into_any(),
              (_, true) => view! { <Icon name=IconName::Pause /> }.into_any(),
              _ => view! { <Icon name=IconName::Play /> }.into_any(),
            }}
          </button>
        })}
        {move || load_ring.get().is_shown().then(|| view! {
          <span class="media-loading" aria-hidden="true">
            <ProgressRing maybe_fraction=Signal::derive(move || load_ring.get().maybe_fraction()) />
          </span>
        })}
        // Not loaded (offline, server trouble): try again on demand.
        {move || is_unavailable.get().then(|| view! {
          <button
            class="btn btn-small media-retry"
            on:click=move |_| {
              is_unavailable.set(false);
              has_failed.set(false);
              inline.start();
            }
          >
            <Icon name=IconName::Rotate />
            <span>{move || i18n.t("file-retry")}</span>
          </button>
        })}
        {downloading.map(|(done, total)| view! {
          <span class="upload-state" class:is-hidden=move || load_ring.get().is_shown()>
            <TransferRing done_bytes=done total_bytes=total />
            <span class="upload-label" role="status">{transfer_label(i18n, done, total)}</span>
          </span>
        })}
        {move || playback.is_playing.get().then(|| view! { <InlineVideo playback=playback label=player_label.clone() on_expand=Callback::new(move |()| open_lightbox()) /> })}
        {match playback.is_inline {
          true => view! { <MediaToolbar file=file.get_value() on_expand=Callback::new(move |()| open_lightbox()) /> }.into_any(),
          false => view! { <MediaToolbar file=file.get_value() /> }.into_any(),
        }}
      </div>
    }
  };
  view! {
    <Show when=move || !is_broken.get() fallback=move || view! { <FileCard file=file.get_value() /> }>
      {tile()}
    </Show>
  }
  .into_any()
}

/// Playing a video inside its message row (#483): one at a time, paused when scrolled out of view.
#[derive(Clone, Copy)]
struct InlinePlayback {
  state: AppState,
  conversation: ConversationId,
  key: MediaKey,
  media_type: StoredValue<String>,
  /// The video is small enough to play in the row (else a click opens the lightbox).
  is_inline: bool,
  /// The player is on screen, loading or playing.
  is_playing: RwSignal<bool>,
  /// What it plays from. A file stays for the next play (the media cache holds it anyway); a
  /// stream closes when the player goes.
  source: RwSignal<Option<VideoSource>, LocalStorage>,
}

impl InlinePlayback {
  fn new(
    state: AppState,
    conversation: ConversationId,
    key: MediaKey,
    media_type: String,
    is_inline: bool,
  ) -> Self {
    let playback = Self {
      state,
      conversation,
      key,
      media_type: StoredValue::new(media_type),
      is_inline,
      is_playing: RwSignal::new(false),
      source: RwSignal::new_local(None),
    };
    // Another video started, or the lightbox opened: this one makes room.
    Effect::new(move |_| {
      if state.active_inline_video.get() != Some(key) {
        playback.leave();
      }
    });
    playback
  }

  /// Opens the video (a stream, or the decrypted file the lightbox shares) and plays it in the
  /// row. One that already failed to play here opens the lightbox, which says so, instead.
  fn start(self) {
    let Self {
      state,
      conversation,
      key,
      is_playing,
      source,
      ..
    } = self;
    if media_cache::is_unplayable(key) {
      self.stop();
      state.overlay.set(Overlay::Lightbox(conversation, key));
      return;
    }
    // One thing plays at a time: an audio attachment pauses for the video.
    state.audio.pause();
    state.active_inline_video.set(Some(key));
    is_playing.set(true);
    if source.with_untracked(Option::is_some) {
      return;
    }
    let media_type = self.media_type.get_value();
    spawn_local(async move {
      let is_wanted = move || is_playing.try_get_untracked().unwrap_or(false);
      match media_stream::open_video(conversation, key, &media_type, is_wanted).await {
        // Gone or stopped while it opened: a stream closes again at once.
        Ok(Some(_)) if !is_wanted() => {},
        Ok(Some(opened)) => drop(source.try_set(Some(opened))),
        Ok(None) => {},
        Err(error) => {
          tracing::debug!(%error, conversation_id = %conversation, "inline video not loaded");
          // The lightbox says what went wrong and offers a retry.
          if is_playing.try_set(false).is_none() {
            state.overlay.try_set(Overlay::Lightbox(conversation, key));
          }
        },
      }
    });
  }

  fn stop(self) {
    self.leave();
    if self.state.active_inline_video.get_untracked() == Some(self.key) {
      self.state.active_inline_video.set(None);
    }
  }

  /// The player goes; a stream closes with it.
  fn leave(self) {
    self.is_playing.set(false);
    if self
      .source
      .with_untracked(|source| source.as_ref().is_some_and(VideoSource::is_streamed))
    {
      self.source.set(None);
    }
  }
}

/// The player over a video tile; "expand" opens the lightbox.
#[component]
fn InlineVideo(playback: InlinePlayback, label: String, on_expand: Callback<()>) -> impl IntoView {
  let i18n = use_i18n();
  let video = NodeRef::<html::Video>::new();
  pause_when_hidden(video);
  // The webview can't play it (a codec it lacks, a file it stops on, #804): the lightbox explains
  // at once, and nothing tries again. A stream that lost the network isn't given up on: the
  // lightbox offers to try again.
  let on_unplayable = Callback::new(move |()| {
    let is_streamed = playback
      .source
      .with_untracked(|source| source.as_ref().is_some_and(VideoSource::is_streamed));
    if VideoFailure::of(is_streamed, has_network_error(video)) == VideoFailure::Unplayable {
      media_cache::mark_unplayable(playback.key);
    }
    on_expand.run(());
  });
  view! {
    <div class="media-video">
      {move || match playback.source.get() {
        Some(source) => {
          // The player's code loads with its first use (areas.rs).
          let src = source.as_str().to_owned();
          let is_streamed = source.is_streamed();
          let label = label.clone();
          lazy_area(Place::Pane, move || {
            areas::inline_video_player(src.clone(), is_streamed, video, label.clone(), on_unplayable)
          })
        },
        None => view! { <span class="spinner" role="status" aria-label=move || i18n.t("loader-loading")></span> }.into_any(),
      }}
    </div>
  }
}

/// The observer and the callback it needs kept alive.
type VisibilityWatch = (web_sys::IntersectionObserver, Closure<dyn Fn(js_sys::Array)>);

/// Keeps `is_on_screen` true while the element is in view; pictures that don't move (`is_needed`
/// false) get no observer.
fn watch_on_screen(node: NodeRef<html::Div>, is_on_screen: RwSignal<bool>, is_needed: Signal<bool>) {
  let observer: StoredValue<Option<VisibilityWatch>, LocalStorage> = StoredValue::new_local(None);
  Effect::new(move |_| {
    let Some(element) = node.get().filter(|_| is_needed.get()) else {
      return;
    };
    if observer.with_value(Option::is_some) {
      return;
    }
    let callback = Closure::<dyn Fn(js_sys::Array)>::new(move |entries: js_sys::Array| {
      // The newest entry is the last one.
      let maybe_latest = entries
        .iter()
        .filter_map(|entry| entry.dyn_into::<web_sys::IntersectionObserverEntry>().ok())
        .next_back();
      if let Some(entry) = maybe_latest {
        is_on_screen.try_set(entry.is_intersecting());
      }
    });
    match web_sys::IntersectionObserver::new(callback.as_ref().unchecked_ref()) {
      Ok(created) => {
        created.observe(&element);
        observer.set_value(Some((created, callback)));
      },
      // Without an observer nothing can tell: rather moving than stuck.
      Err(_) => is_on_screen.set(true),
    }
  });
  on_cleanup(move || {
    observer.update_value(|maybe_observer| {
      if let Some((created, _)) = maybe_observer.take() {
        created.disconnect();
      }
    });
  });
}

/// Pauses the video when it scrolls out of view: a message row's video must not play on, unheard of,
/// behind the list.
fn pause_when_hidden(video: NodeRef<html::Video>) {
  let observer: StoredValue<Option<VisibilityWatch>, LocalStorage> = StoredValue::new_local(None);
  Effect::new(move |_| {
    let Some(element) = video.get() else {
      return;
    };
    let target = element.clone();
    let has_been_seen = Cell::new(false);
    let callback = Closure::<dyn Fn(js_sys::Array)>::new(move |entries: js_sys::Array| {
      // The newest entry is the last one.
      let maybe_latest = entries
        .iter()
        .filter_map(|entry| entry.dyn_into::<web_sys::IntersectionObserverEntry>().ok())
        .next_back();
      let Some(entry) = maybe_latest else {
        return;
      };
      let (seen, should_pause) = visibility_step(has_been_seen.get(), entry.is_intersecting()); // async-ok: a plain Cell, not a signal
      has_been_seen.set(seen); // async-ok: a plain Cell, not a signal
      if should_pause {
        drop(target.pause());
      }
    });
    if let Ok(created) = web_sys::IntersectionObserver::new(callback.as_ref().unchecked_ref()) {
      created.observe(&element);
      observer.set_value(Some((created, callback)));
    }
  });
  on_cleanup(move || {
    observer.update_value(|maybe_observer| {
      if let Some((created, _)) = maybe_observer.take() {
        created.disconnect();
      }
    });
  });
}

/// One observer report for [`pause_when_hidden`]: returns whether the video has been seen and
/// whether to pause it. The first report of a video that has no size yet (a portrait video before
/// its metadata) says "not intersecting"; pausing on that cancelled the autoplay for good, so only
/// leaving the screen after having been on it pauses.
fn visibility_step(has_been_seen: bool, is_intersecting: bool) -> (bool, bool) {
  (
    has_been_seen || is_intersecting,
    has_been_seen && !is_intersecting,
  )
}

/// The inline rendition of one picture and what became of loading it.
#[derive(Clone, Copy)]
struct InlineLoad {
  conversation: ConversationId,
  key: MediaKey,
  media_type: StoredValue<String>,
  /// What the message names as the file's ciphertext hash: keys the persisted rendition (#749).
  maybe_content_sha256: Option<[u8; 32]>,
  full: RwSignal<Option<Rc<ObjectUrl>>, LocalStorage>,
  /// This platform can't decode it: shown as a file card from then on.
  is_broken: RwSignal<bool>,
  /// Not loaded (offline, server trouble): the tile offers "Try again".
  is_unavailable: RwSignal<bool>,
  is_loading: RwSignal<bool>,
  /// The last load failed; an animation doesn't try again until the user asks.
  has_failed: RwSignal<bool>,
  has_thumbnail: bool,
  /// When a picture that isn't there is asked for again; absent where no app runs it (tests).
  maybe_retries: Option<PictureRetries>,
}

impl InlineLoad {
  /// Loads the rendition in the background and shows it once it is there; a row that left the
  /// screen in the meantime doesn't download it. Without a thumbnail, a file this platform can't
  /// decode becomes a file card, and one that didn't arrive (offline, server trouble) can be tried
  /// again.
  fn start(self) {
    let Self {
      conversation,
      key,
      maybe_content_sha256,
      full,
      is_broken,
      is_unavailable,
      is_loading,
      has_failed,
      has_thumbnail,
      maybe_retries,
      ..
    } = self;
    let media_type = self.media_type.get_value();
    is_loading.set(true);
    spawn_local(async move {
      let is_wanted = move || full.try_with_untracked(|_| ()).is_some();
      let loaded = media_cache::load(
        conversation,
        key,
        &media_type,
        Rendition::Inline,
        maybe_content_sha256,
        is_wanted,
      )
      .await;
      is_loading.try_set(false);
      has_failed.try_set(loaded.is_err());
      match loaded {
        // The row may be gone by now: `try_set` drops the URL then.
        Ok(Some(url)) => {
          is_unavailable.try_set(false);
          if let Some(retries) = maybe_retries {
            retries.succeeded();
          }
          drop(full.try_set(Some(url)));
        },
        Ok(None) => {},
        // Not decodable with a thumbnail: the thumbnail stays and the lightbox explains. Not loaded:
        // the tile offers a retry over whatever it shows, so the ring never just stops.
        Err(error) => {
          tracing::debug!(%error, conversation_id = %conversation, "inline picture not loaded");
          match error {
            FetchError::Undecodable(_) if has_thumbnail => {},
            FetchError::Undecodable(_) => {
              is_broken.try_set(true);
            },
            FetchError::Unavailable(_) => {
              is_unavailable.try_set(true);
              if let Some(retries) = maybe_retries {
                retries.failed(None);
              }
            },
          }
        },
      }
    });
  }
}

/// The floating actions over a picture: download, share link, forward, save, and "…".
#[component]
fn MediaToolbar(file: FileInfo, #[prop(optional, into)] on_expand: Option<Callback<()>>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let actions = FileActions::new(state, &file);
  let is_saved = actions.is_saved();
  let can_reply = actions.can_reply();
  view! {
    <div class="media-toolbar" role="group" aria-label=move || i18n.t("lightbox-toolbar")>
      {on_expand.map(|expand| view! {
        <ToolbarButton label="video-expand" icon=IconName::Maximize on_click=move || expand.run(()) />
      })}
      <ToolbarButton label="file-download" icon=IconName::Download on_click=move || actions.download() />
      {actions.can_share.then(|| view! { <ToolbarButton label="file-share" icon=IconName::Link on_click=move || actions.share() /> })}
      {can_reply.then(|| view! { <ToolbarButton label=actions.reply_label() icon=IconName::Reply on_click=move || actions.reply() /> })}
      <ToolbarButton label=actions.forward_label() icon=IconName::Forward on_click=move || actions.forward() />
      <button
        class="icon-btn media-tool"
        class:is-active=move || is_saved.get()
        aria-pressed=move || is_saved.get().to_string()
        aria-label=move || if is_saved.get() { i18n.t("action-unsave") } else { i18n.t("action-save") }
        title=move || if is_saved.get() { i18n.t("action-unsave") } else { i18n.t("action-save") }
        on:click=move |_| actions.toggle_saved()
      >
        <Icon name=IconName::Bookmark />
      </button>
      <FileMenu actions=actions />
    </div>
  }
}

#[component]
fn ToolbarButton(label: &'static str, icon: IconName, on_click: impl Fn() + 'static) -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <button
      class="icon-btn media-tool"
      aria-label=move || i18n.t(label)
      title=move || i18n.t(label)
      on:click=move |_| on_click()
    >
      <Icon name=icon />
    </button>
  }
}

/// The star of a [`FileCard`] in the Files view (issue #301).
#[derive(Clone, Copy)]
pub struct FileStar {
  pub is_starred: Signal<bool>,
  /// False once the account starred as many files as it can; unstarring still works.
  pub can_star: Signal<bool>,
  pub on_toggle: Callback<()>,
}

/// One file as a compact card: icon (or a small preview), name, size, transfer state, a download
/// button and "…". Pictures use it in the files panel; inline they are [`MediaTile`]s. The Files
/// view adds a star (`maybe_star`); a search marks the matched parts of the name (`name_matches`).
#[component]
pub fn FileCard(
  file: FileInfo,
  #[prop(optional)] maybe_star: Option<FileStar>,
  #[prop(optional)] name_matches: Vec<CharRange>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let conversation = file.conversation;
  let maybe_kind = MediaKind::of(&file.media_type);
  let maybe_key = MediaKey::of(&file);
  let thumbnail = thumbnail_cache::maybe_url(file.maybe_thumbnail.as_ref());
  let maybe_src = thumbnail.as_ref().map(|url| url.as_str().to_owned());
  // Revoked when the card leaves the screen.
  StoredValue::new_local(thumbnail);
  // Files still uploading, or that failed to, aren't on the server: no download, no menu.
  let is_on_server = file.file_id.parse::<u64>().is_ok();
  let actions = FileActions::new(state, &file);
  let drag = FileDrag::new(state, i18n, &file);
  let preview = match (maybe_src, maybe_key) {
    (Some(src), Some(key)) => view! {
      <button
        class="file-thumb"
        data-media-key=key.dom_key()
        aria-label=move || i18n.t("file-preview")
        on:click=move |_| state.overlay.set(Overlay::Lightbox(conversation, key))
      >
        <img src=src alt="" loading="lazy" />
      </button>
    }
    .into_any(),
    (Some(src), None) => {
      view! { <span class="file-thumb is-static"><img src=src alt="" loading="lazy" /></span> }.into_any()
    },
    (None, _) => {
      view! { <span class="file-icon" aria-hidden="true"><Icon name=file_icon(maybe_kind) /></span> }
        .into_any()
    },
  };
  let status = transfer_status(&file.transfer, actions);
  let maybe_menu = attachment_menu::use_attachment_menu();
  let menu_file = StoredValue::new(file.clone());
  let on_context_menu = move |ev: web_sys::MouseEvent| {
    let is_touch = crate::viewport::is_touch_primary();
    menu_file.with_value(|file| attachment_menu::open_on_right_click(maybe_menu, &ev, file, is_touch, false));
  };
  // Markdown, HTML, PDF and text files open in the app (#557, #821); one above the preview limit
  // says so there and offers the download.
  let maybe_document_key = MediaKey::for_file(&file)
    .filter(|_| is_on_server && PreviewKind::of(&file.media_type, &file.file_name).is_some());
  let show_download = is_on_server
    && !matches!(
      file.transfer,
      FileTransfer::Uploading { .. } | FileTransfer::Downloading { .. }
    );
  view! {
    <div
      class="file-card"
      draggable=drag.draggable()
      on:dragstart=move |ev| drag.start(&ev)
      on:contextmenu=on_context_menu
    >
      {preview}
      <div class="file-meta">
        <span class="file-name" translate="no" title=file.file_name.clone()>
          {highlighted_name(&file.file_name, &name_matches)}
        </span>
        <span class="file-size">{format_bytes(file.size_bytes)}</span>
        {status}
      </div>
      {maybe_star.map(|star| view! { <StarButton star=star /> })}
      {maybe_document_key.map(|key| view! {
        <button
          class="icon-btn file-action"
          aria-label=move || i18n.t("file-preview")
          title=move || i18n.t("file-preview")
          on:click=move |_| state.overlay.set(Overlay::FilePreview(conversation, key))
        >
          <Icon name=IconName::Eye />
        </button>
      })}
      {show_download.then(|| view! {
        <button
          class="icon-btn file-action file-download"
          aria-label=move || i18n.t("file-download")
          title=move || i18n.t("file-download")
          on:click=move |_| actions.download()
        >
          <Icon name=IconName::Download />
        </button>
      })}
      {is_on_server.then(|| view! { <FileMenu actions=actions /> })}
    </div>
  }
}

/// Stars or unstars a file. At the limit an unstarred file's star is disabled and says why, rather
/// than failing after the click.
#[component]
fn StarButton(star: FileStar) -> impl IntoView {
  let i18n = use_i18n();
  let label = move || {
    let key = match (star.is_starred.get(), star.can_star.get()) {
      (true, _) => "files-unstar",
      (false, true) => "files-star",
      (false, false) => "files-star-limit",
    };
    i18n.t_with(key, &[("max", &MAX_STARRED_FILES.to_string())])
  };
  view! {
    <button
      class="icon-btn file-action file-star"
      aria-pressed=move || star.is_starred.get().to_string()
      prop:disabled=move || !star.is_starred.get() && !star.can_star.get()
      aria-label=label
      title=label
      on:click=move |_| star.on_toggle.run(())
    >
      <Icon name=IconName::Star />
    </button>
  }
}

/// The transfer state under a card's name; failures say why and offer a retry where one helps.
pub(crate) fn transfer_status(transfer: &FileTransfer, actions: FileActions) -> AnyView {
  let i18n = use_i18n();
  match transfer {
    FileTransfer::Remote => ().into_any(),
    // The message's one upload control (a row under the cards) tells how far they got.
    FileTransfer::Uploading { .. } | FileTransfer::UploadStalled { .. } => ().into_any(),
    FileTransfer::Downloading {
      done_bytes,
      total_bytes,
    } => {
      let (done, total) = (*done_bytes, *total_bytes);
      view! {
        <span class="file-transfer">
          <progress class="file-progress" max=total.max(1) value=done aria-label=move || i18n.t("file-progress")></progress>
          <span class="file-state">{transfer_label(i18n, done, total)}</span>
        </span>
      }
      .into_any()
    },
    FileTransfer::Local { path } => view! {
      <span class="file-state" translate="no" title=path.clone()>{move || i18n.t("file-saved")}</span>
    }
    .into_any(),
    FileTransfer::Failed { reason } => {
      let key = failure_key(*reason);
      view! {
        <span class="file-error" role="alert">{move || i18n.t(key)}</span>
        <button class="link-btn" on:click=move |_| actions.download()>{move || i18n.t("file-retry")}</button>
      }
      .into_any()
    },
    FileTransfer::UploadFailed {
      reason,
      maybe_limit_bytes,
    } => {
      let (reason, maybe_limit_bytes) = (*reason, *maybe_limit_bytes);
      view! {
        <span class="file-error" role="alert">
          {move || upload_failure_text(i18n, reason, maybe_limit_bytes)}
        </span>
      }
      .into_any()
    },
  }
}

/// The "…" menu of a file: share link, forward, save, the link to the message.
#[component]
pub(crate) fn FileMenu(actions: FileActions) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let is_open = RwSignal::new(false);
  let trigger = NodeRef::<html::Button>::new();
  let menu = NodeRef::<html::Div>::new();
  let is_saved = actions.is_saved();
  let close = move || {
    is_open.set(false);
    if let Some(trigger) = trigger.get_untracked() {
      drop(trigger.focus());
    }
  };
  let toggle = move |_| {
    let is_opening = !is_open.get_untracked();
    is_open.set(is_opening);
    if is_opening {
      // Starts fetching the permalink so "Copy link to message" has it when it is clicked.
      actions.prefetch_permalink();
    }
  };
  let on_keydown = move |ev: web_sys::KeyboardEvent| {
    if ev.key() == "Escape" {
      ev.stop_propagation();
      close();
    } else {
      move_in_menu(&ev, menu);
    }
  };
  let item = move |run: fn(FileActions)| {
    move |_| {
      run(actions);
      close();
    }
  };
  let label = Signal::derive(move || i18n.t("lightbox-more"));
  let on_close = Callback::new(move |()| is_open.set(false));
  let maybe_list = use_context::<ToolbarHost>().map(|host| host.container());
  let placement = use_menu_placement(is_open.into(), trigger, menu, maybe_list);
  let items = move || {
    view! {
      <button class="menu-item" role="menuitem" on:click=item(FileActions::download)>
        <Icon name=IconName::Download />
        <span class="menu-label">{move || i18n.t("file-download")}</span>
      </button>
      {actions.can_share.then(|| view! {
        <button class="menu-item" role="menuitem" on:click=item(FileActions::share)>
          <Icon name=IconName::Link />
          <span class="menu-label">{move || i18n.t("file-share")}</span>
        </button>
      })}
      <button class="menu-item" role="menuitem" on:click=item(FileActions::forward)>
        <Icon name=IconName::Forward />
        <span class="menu-label">{move || i18n.t(actions.forward_label())}</span>
      </button>
      <button class="menu-item" role="menuitem" on:click=item(FileActions::toggle_saved)>
        <Icon name=IconName::Bookmark />
        <span class="menu-label">
          {move || if is_saved.get() { i18n.t("action-unsave") } else { i18n.t("action-save") }}
        </span>
      </button>
      <div class="menu-sep" role="separator"></div>
      <button class="menu-item" role="menuitem" on:click=item(FileActions::copy_message_link)>
        <Icon name=IconName::Link />
        <span class="menu-label">{move || i18n.t("lightbox-copy-link")}</span>
      </button>
    }
  };
  view! {
    <div class="file-menu-wrap">
      <button
        class="icon-btn media-tool"
        node_ref=trigger
        aria-haspopup="menu"
        aria-expanded=move || is_open.get().to_string()
        aria-label=move || i18n.t("lightbox-more")
        title=move || i18n.t("lightbox-more")
        on:click=toggle
      >
        <Icon name=IconName::More />
      </button>
      <Show when=move || is_open.get() fallback=|| ()>
        {if state.layout.get_untracked().is_compact() {
          view! {
            <Sheet role="menu" label=label on_close=on_close node_ref=menu on_keydown=Callback::new(on_keydown)>
              {items()}
            </Sheet>
          }
          .into_any()
        } else {
          // On a phone the sheet takes the focus itself.
          use_first_item_focus(menu);
          view! {
            <PopoverBackdrop on_close=on_close popover=menu />
            <div
              class=move || format!("popover file-menu {}", placement.with(|placement| placement.side.class()))
              style:position="fixed"
              style:right=move || placement.with(|placement| placement.right.clone())
              style:top=move || placement.with(|placement| placement.top.clone())
              style:bottom=move || placement.with(|placement| placement.bottom.clone())
              style:max-height=move || placement.with(|placement| placement.max_height.clone())
              role="menu"
              node_ref=menu
              aria-label=label
              on:keydown=on_keydown
            >
              {items()}
            </div>
          }
          .into_any()
        }}
      </Show>
    </div>
  }
}

/// Saves one file of a message. In the desktop app the system's save dialog asks where, and the
/// core decrypts the file to exactly that place (#719); the file's card shows the progress. In the
/// browser the core hands the decrypted file to the browser's download. A failure says so.
pub(crate) fn save_attachment(
  state: AppState,
  i18n: I18n,
  conversation: ConversationId,
  message: MessageId,
  file_id: String,
  file_name: String,
) {
  if !crate::auth::tauri::is_available() {
    state.write(|backend| backend.download_attachment(conversation, message, &file_id));
    return;
  }
  spawn_local(async move {
    let args = serde_json::json!({
      "conversation": conversation,
      "message": message,
      "file_id": file_id,
      "file_name": file_name,
    });
    match crate::auth::tauri::call::<bool>("core_save_attachment", &args).await {
      Ok(true) => state.show_brief_toast(i18n.t("lightbox-saving")),
      // The user closed the dialog.
      Ok(false) => {},
      Err(error) => state.show_error(i18n.t("file-save-failed"), error),
    }
  });
}

/// Saves all `files` of one message. In the desktop app the system's folder dialog asks once where
/// to, and the core saves every file into that folder (#1014): a save dialog per file competed for
/// the window and only the first file was saved. Each file's card shows its progress and result.
/// In the browser each file goes to the browser's downloads.
fn save_attachments(state: AppState, i18n: I18n, files: &[FileInfo]) {
  let Some(first) = files.first() else {
    return;
  };
  if !crate::auth::tauri::is_available() {
    for file in files {
      state.write(|backend| backend.download_attachment(file.conversation, file.message, &file.file_id));
    }
    return;
  }
  let args = serde_json::json!({
    "conversation": first.conversation,
    "message": first.message,
    "file_ids": files.iter().map(|file| file.file_id.as_str()).collect::<Vec<_>>(),
  });
  spawn_local(async move {
    match crate::auth::tauri::call::<usize>("core_save_attachments", &args).await {
      // The user closed the dialog.
      Ok(0) => {},
      Ok(count) => state.show_brief_toast(i18n.t_count("files-saving", count)),
      Err(error) => state.show_error(i18n.t("files-save-failed"), error),
    }
  });
}

/// What the toolbar, the card, the "…" menu and the right-click menu do with one file.
#[derive(Clone, Copy)]
pub struct FileActions {
  state: AppState,
  i18n: I18n,
  conversation: ConversationId,
  message: MessageId,
  file_id: StoredValue<String>,
  file_name: StoredValue<String>,
  media_type: StoredValue<String>,
  /// Share links are offered only to people who may make them (issue #691).
  can_share: bool,
}

impl FileActions {
  pub(crate) fn new(state: AppState, file: &FileInfo) -> Self {
    Self {
      state,
      i18n: use_i18n(),
      conversation: file.conversation,
      message: file.message,
      file_id: StoredValue::new(file.file_id.clone()),
      file_name: StoredValue::new(file.file_name.clone()),
      media_type: StoredValue::new(file.media_type.clone()),
      can_share: can_share_files(state, file.conversation),
    }
  }

  fn is_saved(self) -> Memo<bool> {
    Memo::new(move |_| {
      self
        .state
        .read(|backend| backend.message_extras(self.conversation, &[self.message]))
        .into_iter()
        .next()
        .is_some_and(|extras| extras.is_saved)
    })
  }

  /// Saves the file: in the desktop app where the user picks in the save dialog, in the browser as
  /// its download (see [`save_attachment`]).
  pub(crate) fn download(self) {
    save_attachment(
      self.state,
      self.i18n,
      self.conversation,
      self.message,
      self.file_id.get_value(),
      self.file_name.get_value(),
    );
  }

  /// Whether "Copy image" applies: a picture the webview can draw.
  pub(crate) fn can_copy_image(self) -> bool {
    self
      .media_type
      .with_value(|media_type| crate::copy_image::can_copy(media_type))
  }

  /// Puts the picture on the clipboard (see [`crate::copy_image`]) and says how it went. Starts
  /// within the click: the web Clipboard API allows it only then.
  pub(crate) fn copy_image(self) {
    let picture = crate::copy_image::CopiedPicture {
      conversation: self.conversation,
      message: self.message,
      file_id: self.file_id.get_value(),
      media_type: self.media_type.get_value(),
    };
    let copying = crate::copy_image::copy(picture);
    let (state, i18n) = (self.state, self.i18n);
    spawn_local(async move {
      match copying.await {
        true => state.show_brief_toast(i18n.t("lightbox-image-copied")),
        false => state.show_error(
          i18n.t("lightbox-copy-failed"),
          "the picture could not be put on the clipboard".to_owned(),
        ),
      }
    });
  }

  /// Opens the options and the list of the file's share links.
  fn share(self) {
    let maybe_file = self
      .file_id
      .with_value(|file_id| file_id.parse::<teamcraft_proto::AttachmentId>().ok());
    if let Some(file) = maybe_file {
      self
        .state
        .overlay
        .set(Overlay::ShareFile(self.conversation, self.message, file));
    }
  }

  /// Forwards this file: of an album only this one, with the core deciding (`ForwardScope`).
  pub(crate) fn forward(self) {
    let maybe_attachment = self
      .file_id
      .with_value(|file_id| file_id.parse::<teamcraft_proto::AttachmentId>().ok());
    self.state.overlay.set(Overlay::Forward(
      self.conversation,
      self.message,
      maybe_attachment,
    ));
  }

  /// Whether the message has other files: then this file's actions are its own, not the message's.
  pub(crate) fn is_in_album(self) -> bool {
    self
      .state
      .read(|backend| backend.message_extras(self.conversation, &[self.message]))
      .into_iter()
      .next()
      .is_some_and(|extras| extras.files.len() > 1)
  }

  /// Whether "Reply to this image" applies: a picture of an album, for people who may post.
  pub(crate) fn can_reply(self) -> bool {
    self.is_in_album()
      && self
        .state
        .read(|backend| backend.conversation(self.conversation))
        .is_some_and(|conversation| conversation.can_post)
  }

  /// The label of the reply, in the file's own word.
  pub(crate) fn reply_label(self) -> &'static str {
    match self
      .media_type
      .with_value(|media_type| media_type.starts_with("video/"))
    {
      true => "video-reply",
      false => "image-reply",
    }
  }

  /// The label of the forward: the file's own word in an album, the message otherwise.
  pub(crate) fn forward_label(self) -> &'static str {
    let is_video = self
      .media_type
      .with_value(|media_type| media_type.starts_with("video/"));
    match (self.is_in_album(), is_video) {
      (true, true) => "video-forward",
      (true, false) => "image-forward",
      (false, _) => "lightbox-forward",
    }
  }

  /// Starts a reply to this picture in the composer.
  pub(crate) fn reply(self) {
    let file_id = self.file_id.get_value();
    let maybe_file = self
      .state
      .read(|backend| backend.message_extras(self.conversation, &[self.message]))
      .into_iter()
      .next()
      .and_then(|extras| extras.files.into_iter().find(|file| file.file_id == file_id));
    if let Some(file) = maybe_file {
      reply_to_file(self.state, &file);
    }
  }

  fn toggle_saved(self) {
    let is_saved = self
      .state
      .read(|backend| backend.message_extras(self.conversation, &[self.message]))
      .into_iter()
      .next()
      .is_some_and(|extras| extras.is_saved);
    self
      .state
      .write(|backend| backend.set_saved(self.conversation, self.message, !is_saved));
    let key = match is_saved {
      true => "lightbox-saved-removed",
      false => "lightbox-saved-added",
    };
    self.state.show_brief_toast(self.i18n.t(key));
  }

  pub(crate) fn prefetch_permalink(self) {
    self
      .state
      .read(|backend| drop(backend.permalink(self.conversation, self.message)));
  }

  pub(crate) fn copy_message_link(self) {
    let key = match self
      .state
      .read(|backend| backend.permalink(self.conversation, self.message))
    {
      Some(link) => {
        copy_to_clipboard(&link);
        "lightbox-link-copied"
      },
      None => "lightbox-link-unavailable",
    };
    self.state.show_brief_toast(self.i18n.t(key));
  }
}

/// The card under a message that contains a link.
#[component]
pub fn LinkPreviewCard(preview: LinkPreview) -> impl IntoView {
  let i18n = use_i18n();
  let layout = EmbedImage::of(preview.maybe_image.as_ref().and_then(ThumbnailRef::size));
  let picture = thumbnail_cache::maybe_url(preview.maybe_image.as_ref());
  let image = picture.as_ref().map(|url| url.as_str().to_owned());
  // Revoked when the card leaves the screen; every render of a row made a new one (issue #399).
  StoredValue::new_local(picture);
  let title = preview.maybe_title.clone().unwrap_or_else(|| preview.url.clone());
  // Only web links open from here; anything else would be a way to run a script.
  let is_web_link = preview.url.starts_with("https://") || preview.url.starts_with("http://");
  // The box is reserved from the header's ratio, so the card doesn't move when the picture loads.
  let wide_image = image.clone().zip(match layout {
    EmbedImage::Wide { aspect_ratio } => Some(aspect_ratio),
    EmbedImage::Thumbnail => None,
  });
  let has_wide_image = wide_image.is_some();
  let thumbnail = match layout {
    EmbedImage::Thumbnail => image,
    EmbedImage::Wide { .. } => None,
  };
  view! {
    <div class="embed-card" class:has-wide-image=has_wide_image>
      <div class="embed-text">
        {preview.maybe_site_name.map(|site| view! { <span class="embed-site" translate="no">{site}</span> })}
        {if is_web_link {
          view! {
            <a class="embed-title" href=preview.url.clone() target="_blank" rel="noopener noreferrer nofollow" translate="no" aria-label=move || i18n.t("link-open-new")>
              {title}
            </a>
          }
          .into_any()
        } else {
          view! { <span class="embed-title" translate="no">{title}</span> }.into_any()
        }}
        {preview.maybe_description.map(|text| view! { <span class="embed-description" translate="no">{text}</span> })}
      </div>
      {thumbnail.map(|url| view! { <img class="embed-thumb" src=url alt="" loading="lazy" /> })}
      {wide_image
        .map(|(url, ratio)| {
          view! {
            <img class="embed-wide" src=url alt="" loading="lazy" style:aspect-ratio=ratio.to_string() />
          }
        })}
    </div>
  }
}

/// What the "Files & links" tab lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SharedKind {
  Files,
  Links,
}

impl SharedKind {
  const ALL: [Self; 2] = [Self::Files, Self::Links];

  fn label_key(self) -> &'static str {
    match self {
      Self::Files => "shared-kind-files",
      Self::Links => "shared-kind-links",
    }
  }
}

/// Everything shared in the conversation: the "Files & links" tab of the channel header.
#[component]
pub fn ChannelFiles(
  conversation: ConversationId,
  /// The panel's element ID, which its tab controls.
  panel_id: String,
  /// The element ID of the tab that labels the panel.
  labelled_by: String,
  /// Shows a message in the conversation (leaves this tab).
  on_show_message: Callback<MessageId>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let kind = RwSignal::new(SharedKind::Files);
  // A page more at a time (issue #1814): a channel with thousands of files reads only those shown.
  let limit = RwSignal::new(FILES_PAGE_SIZE);
  let search_text = RwSignal::new(String::new());
  let maybe_search = use_file_search(search_text);
  // Another search starts at the first page again.
  Effect::new(move |_| {
    maybe_search.track();
    if limit.get_untracked() != FILES_PAGE_SIZE {
      limit.set(FILES_PAGE_SIZE);
    }
  });
  // A search goes over every file of the conversation, best match first (issue #2513).
  let page = Memo::new(move |_| {
    let limit = limit.get();
    maybe_search.with(|maybe_search| match maybe_search {
      Some(search) => state.read(|backend| {
        backend.files_page(&FilesQuery {
          scope: FileScope::Conversation(conversation),
          kind: FileKind::All,
          sort: FileSort::Newest,
          starred: &[],
          max_files: limit,
          maybe_search: Some(search),
        })
      }),
      None => state.read(|backend| backend.conversation_files_page(conversation, limit)),
    })
  });
  let shown = Signal::derive(move || page.with(|page| page.as_ref().map_or(0, |page| page.files.len())));
  let has_more = Signal::derive(move || page.with(|page| page.as_ref().is_some_and(|page| page.has_more)));
  view! {
    <div class="channel-files panel-scroll" role="tabpanel" id=panel_id aria-labelledby=labelled_by>
      <div class="segmented shared-kind" role="group" aria-label=move || i18n.t("shared-kind-label")>
        <SlidingIndicator />
        {SharedKind::ALL
          .into_iter()
          .map(|option| {
            view! {
              <button aria-pressed=move || (kind.get() == option).to_string() on:click=move |_| kind.set(option)>
                {move || i18n.t(option.label_key())}
              </button>
            }
          })
          .collect_view()}
      </div>
      {move || match kind.get() {
        SharedKind::Files => view! {
          <FileSearchField text=search_text id="channel-files-search" />
          <FileSearchStatus maybe_search=maybe_search shown=shown has_more=has_more />
          <div class="files-list">
            // Keyed with the matches too: a row marks what the current search found.
            <For each=move || page.get().map(searched_files).unwrap_or_default() key=|(file, matches)| (file.message, file.file_id.clone(), matches.clone()) let:found>
              <FileCard file=found.0 name_matches=found.1 />
            </For>
          </div>
          // Not read yet is no empty list: the answer and a change notification follow.
          <Show when=move || page.with(|page| page.as_ref().is_some_and(|page| page.files.is_empty())) fallback=|| ()>
            {move || match maybe_search.with(Option::is_some) {
              true => view! { <FileSearchEmpty text=search_text /> }.into_any(),
              false => view! { <EmptyState icon=IconName::Paperclip title_key="files-empty-title" body_key="files-empty" /> }.into_any(),
            }}
          </Show>
          <Show when=move || page.with(|page| page.as_ref().is_some_and(|page| page.has_more)) fallback=|| ()>
            <div class="files-more">
              <button type="button" class="btn" on:click=move |_| limit.update(|limit| *limit += FILES_PAGE_SIZE)>
                {move || i18n.t("files-more")}
              </button>
            </div>
          </Show>
        }
          .into_any(),
        SharedKind::Links => view! { <ChannelLinks conversation=conversation on_show_message=on_show_message /> }
          .into_any(),
      }}
    </div>
  }
}

/// The files of a page, each with the parts of its name a search matched.
pub fn searched_files(page: FilesPage) -> Vec<(FileInfo, Vec<CharRange>)> {
  let mut matches = page.name_matches.into_iter();
  page
    .files
    .into_iter()
    .map(|file| (file, matches.next().unwrap_or_default()))
    .collect()
}

/// The links shared in the conversation, newest first, a page more at a time.
#[component]
fn ChannelLinks(conversation: ConversationId, on_show_message: Callback<MessageId>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let limit = RwSignal::new(LINKS_PER_PAGE);
  let page = Memo::new(move |_| state.read(|backend| backend.conversation_links(conversation, limit.get())));
  view! {
    <ul class="links-list" aria-label=move || i18n.t("shared-kind-links")>
      <For each=move || page.get().map(|page| page.links).unwrap_or_default() key=|link| (link.message, link.url.clone()) let:link>
        <LinkRow link=link on_show_message=on_show_message />
      </For>
    </ul>
    // Not read yet is no empty list: the answer and a change notification follow.
    <Show when=move || page.with(|page| page.as_ref().is_some_and(|page| page.links.is_empty())) fallback=|| ()>
      <EmptyState icon=IconName::Link title_key="links-empty-title" body_key="links-empty" />
    </Show>
    <Show when=move || page.with(|page| page.as_ref().is_some_and(|page| page.has_more)) fallback=|| ()>
      <div class="links-more">
        <button type="button" class="btn" on:click=move |_| limit.update(|limit| *limit += LINKS_PER_PAGE)>
          {move || i18n.t("links-more")}
        </button>
      </div>
    </Show>
  }
}

#[component]
fn LinkRow(link: LinkInfo, on_show_message: Callback<MessageId>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let sender = state
    .read(|backend| backend.user(link.sender))
    .map(|user| user.display_name)
    .unwrap_or_default();
  let when = format_date_time(link.sent_at, i18n.locale().tag());
  let title = link
    .maybe_preview
    .as_ref()
    .and_then(|preview| preview.maybe_title.clone())
    .unwrap_or_else(|| link.url.clone());
  let message = link.message;
  view! {
    <li class="link-row">
      <span class="link-row-icon" aria-hidden="true"><Icon name=IconName::Link /></span>
      <div class="link-row-text">
        <a
          class="link-row-title"
          href=link.url.clone()
          target="_blank"
          rel="noopener noreferrer nofollow"
          translate="no"
          aria-label=move || i18n.t("link-open-new")
        >
          {title}
        </a>
        <span class="link-row-url" translate="no">{link.url.clone()}</span>
        <span class="link-row-meta"><span translate="no">{sender}</span>" · "<time>{when}</time></span>
      </div>
      <button
        type="button"
        class="btn btn-small"
        on:click=move |_| on_show_message.run(message)
      >
        {move || i18n.t("links-show-message")}
      </button>
    </li>
  }
}

fn file_icon(maybe_kind: Option<MediaKind>) -> IconName {
  match maybe_kind {
    Some(MediaKind::Video) => IconName::Video,
    Some(MediaKind::Image | MediaKind::Animated) => IconName::Image,
    None => IconName::File,
  }
}

/// Why an upload stopped retrying by itself, in words (#742).
fn stall_key(reason: FileFailure) -> &'static str {
  match reason {
    FileFailure::StorageUnavailable => "file-upload-storage-unavailable",
    _ => "file-upload-stalled",
  }
}

/// Why an own file did not go up, in words; one over the limit names it.
fn upload_failure_text(i18n: I18n, reason: FileFailure, maybe_limit_bytes: Option<u64>) -> String {
  match (reason, maybe_limit_bytes) {
    (FileFailure::TooLarge, Some(limit)) => {
      i18n.t_with("file-too-large-limit", &[("limit", &format_bytes(limit))])
    },
    (FileFailure::TooLarge, None) => i18n.t("file-too-large"),
    // The browser no longer has the picked file (a reload without a kept copy), or it changed.
    (FileFailure::LocalFile, _) => i18n.t("file-upload-unreadable"),
    (FileFailure::Missing, _) => i18n.t("file-download-missing"),
    _ => i18n.t("file-upload-failed"),
  }
}

/// Why a download or save failed, in words: where it broke and what helps, never only "failed"
/// (issue #807).
fn failure_key(reason: FileFailure) -> &'static str {
  match reason {
    FileFailure::TooLarge => "file-too-large",
    FileFailure::Network => "file-download-network",
    FileFailure::StorageUnavailable => "file-download-storage-unavailable",
    FileFailure::Missing => "file-download-missing",
    FileFailure::Intercepted => "file-download-intercepted",
    FileFailure::Corrupted => "file-download-corrupted",
    FileFailure::LocalFile => "file-save-unwritable",
  }
}

/// A `blob:` URL for small image bytes; `None` where the browser refuses.
pub(crate) fn blob_url(bytes: &[u8], media_type: &str) -> Option<String> {
  let array = js_sys::Uint8Array::from(bytes);
  let parts = js_sys::Array::of1(&array);
  let options = web_sys::BlobPropertyBag::new();
  options.set_type(media_type);
  let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options).ok()?;
  web_sys::Url::create_object_url_with_blob(&blob).ok()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::{Locale, translate};

  /// A video that starts off "not intersecting" (no size yet) isn't paused; one that was on screen
  /// and left is.
  #[test]
  fn inline_video_pauses_only_after_leaving_the_screen() {
    assert_eq!(visibility_step(false, false), (false, false));
    assert_eq!(visibility_step(false, true), (true, false));
    assert_eq!(visibility_step(true, true), (true, false));
    assert_eq!(visibility_step(true, false), (true, true));
  }

  /// A failed download names where it broke, in every language, instead of one "Transfer failed"
  /// for everything (issue #807).
  #[test]
  fn each_download_failure_has_its_own_words() {
    let reasons = [
      FileFailure::TooLarge,
      FileFailure::Network,
      FileFailure::Corrupted,
      FileFailure::LocalFile,
      FileFailure::StorageUnavailable,
      FileFailure::Missing,
      FileFailure::Intercepted,
    ];
    let keys: Vec<&str> = reasons.into_iter().map(failure_key).collect();
    let mut distinct = keys.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), keys.len(), "{keys:?}");
    for key in keys {
      for locale in [Locale::En, Locale::De] {
        assert_ne!(translate(locale, key, None), key, "{locale:?} lacks {key}");
      }
    }
  }

  #[test]
  fn a_stalled_upload_says_when_the_storage_is_down() {
    assert_eq!(
      stall_key(FileFailure::StorageUnavailable),
      "file-upload-storage-unavailable"
    );
    assert_eq!(stall_key(FileFailure::Network), "file-upload-stalled");
  }
}
