//! Attachments dragged out of a conversation into a file manager or another app (#208).
//!
//! The page can't do this itself: a webview drag offers a file only as an address, and the file is
//! encrypted on the server. So when the user starts to drag an attachment, the page asks the shell to
//! make a decrypted copy ([`file_drag_prepare`]) and, while the button is still held, to start the
//! system's own drag with it ([`file_drag_start`]). The system never waits for a decryption: the drag
//! begins once the file is there. A large file may take longer than the user holds it; its copy then
//! waits a moment for a second try.
//!
//! What another app gets is the address of the copy, in a folder of its own inside the app's cache
//! folder (unix: 0700). It has to be a real folder and not `$XDG_RUNTIME_DIR`: a Flatpak's runtime
//! folder doesn't exist for apps outside it, its cache folder does. The other app reads the copy when
//! it likes (a mail program when the mail is sent), so the end of the drag doesn't delete it. It goes
//! after [`KEEP_DROPPED`], when the user signs out or leaves the account, when they quit the app, and at
//! the next start if the app was killed, as a logout of the desktop does.
//!
//! The name comes from the sender of the message, so the core makes it safe before it becomes a file
//! (`sanitize_file_name`); the page names no path and learns none. The system's drag picture is the
//! app's icon, never the sender's picture: no decoder of the desktop sees that inside this process.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use drag::{DragItem, DragMode, DragResult, Image, Options};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use teamcraft_proto::{ConversationId, MessageId};
use tokio::sync::oneshot;

use crate::core::commands::CoreHost;
use crate::dropped_files::DroppedFilesState;
use crate::private_files::create_private_dir;

/// The copies' folder inside the app's cache folder; each copy has a numbered folder in it, so it
/// keeps its name whatever else is dragged.
const COPIES_FOLDER: &str = "dragged-files";
/// How long a copy stays after it was dropped somewhere: apps may read it long after the drop.
const KEEP_DROPPED: Duration = Duration::from_secs(60 * 60);
/// How long a copy stays that wasn't dropped yet: long enough to drag a large file a second time
/// once it is ready.
const KEEP_PREPARED: Duration = Duration::from_secs(2 * 60);
/// What the pointer carries.
const DRAG_PICTURE: &[u8] = include_bytes!("../icons/32x32.png");

/// The copies made for drags in this run.
#[derive(Default)]
pub struct DraggedFiles(Mutex<Copies>);

#[derive(Default)]
struct Copies {
  list: Vec<Copy>,
  next_id: u32,
  /// Counts sign-outs: a copy that was still being made during one is deleted, not kept.
  session: u32,
}

/// One decrypted copy.
struct Copy {
  id: u32,
  source: CopySource,
  folder: PathBuf,
  file: PathBuf,
  expires_at: Instant,
}

/// The attachment a copy is of.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CopySource {
  conversation: ConversationId,
  message: MessageId,
  file_id: String,
}

/// A copy to be made: its number, its folder, and the session it is for.
struct Reservation {
  id: u32,
  folder: PathBuf,
  session: u32,
}

impl DraggedFiles {
  /// The copy of `source` that is still there, kept for another [`KEEP_PREPARED`] at least.
  fn reuse(&self, source: &CopySource, now: Instant) -> Option<u32> {
    let mut copies = self.lock();
    let copy = copies.list.iter_mut().find(|copy| copy.source == *source)?;
    // Another app may have moved the file away instead of copying it.
    if !copy.file.is_file() {
      return None;
    }
    copy.expires_at = copy.expires_at.max(now + KEEP_PREPARED);
    Some(copy.id)
  }

  fn reserve(&self, root: &Path) -> Reservation {
    let mut copies = self.lock();
    let id = copies.next_id;
    copies.next_id = copies.next_id.wrapping_add(1);
    Reservation {
      id,
      folder: root.join(id.to_string()),
      session: copies.session,
    }
  }

  /// The copy is made; `None` if the user signed out meanwhile (the caller deletes it).
  fn keep(&self, reservation: &Reservation, source: CopySource, file: PathBuf, now: Instant) -> Option<u32> {
    let mut copies = self.lock();
    if copies.session != reservation.session {
      return None;
    }
    copies.list.push(Copy {
      id: reservation.id,
      source,
      folder: reservation.folder.clone(),
      file,
      expires_at: now + KEEP_PREPARED,
    });
    Some(reservation.id)
  }

  /// The file of a copy, for the drag that starts now.
  fn file(&self, id: u32) -> Option<PathBuf> {
    let copies = self.lock();
    let copy = copies.list.iter().find(|copy| copy.id == id)?;
    Some(copy.file.clone())
  }

  /// The copy was dropped somewhere.
  fn dropped(&self, id: u32, now: Instant) {
    if let Some(copy) = self.lock().list.iter_mut().find(|copy| copy.id == id) {
      copy.expires_at = now + KEEP_DROPPED;
    }
  }

  /// Takes out the copies whose time is up. One the composer still attaches (`is_attached`: it was
  /// dropped back into the app) stays until it isn't any more.
  fn take_expired(&self, now: Instant, is_attached: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    self
      .lock()
      .list
      .extract_if(.., |copy| copy.expires_at <= now && !is_attached(&copy.file))
      .map(|copy| copy.folder)
      .collect()
  }

  /// Whether a copy is left whose time is up.
  fn has_expired(&self, now: Instant) -> bool {
    self.lock().list.iter().any(|copy| copy.expires_at <= now)
  }

  /// Forgets every copy, also those still being made.
  fn end_session(&self) {
    let mut copies = self.lock();
    copies.session = copies.session.wrapping_add(1);
    copies.list.clear();
  }

  fn lock(&self) -> MutexGuard<'_, Copies> {
    // A panic while holding the lock leaves plain data behind; it stays usable.
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

/// Makes the decrypted copy a drag needs and answers its number for [`file_drag_start`]. Called once
/// the user moves an attachment with the button held, never before.
#[tauri::command(rename_all = "snake_case")]
pub async fn file_drag_prepare(
  app: AppHandle,
  host: State<'_, CoreHost>,
  copies: State<'_, DraggedFiles>,
  conversation: ConversationId,
  message: MessageId,
  file_id: String,
) -> Result<u32, String> {
  let source = CopySource {
    conversation,
    message,
    file_id: file_id.clone(),
  };
  if let Some(id) = copies.reuse(&source, Instant::now()) {
    delete_expired_after(&app, KEEP_PREPARED);
    return Ok(id);
  }
  let runtime = host.current()?;
  let reservation = copies.reserve(&copies_folder(&app)?);
  create_private_dir(&reservation.folder)
    .map_err(|error| format!("no folder for the dragged file: {error}"))?;
  let copied = runtime
    .copy_attachment(conversation, message, file_id, reservation.folder.clone())
    .await;
  let kept = copied.and_then(|file| {
    copies
      .keep(&reservation, source, file, Instant::now())
      .ok_or_else(|| "the user signed out while the file was prepared".to_owned())
  });
  match kept {
    Ok(id) => {
      // Never the name.
      tracing::info!(conversation_id = %conversation, message_id = %message, "a file is ready to be dragged");
      delete_expired_after(&app, KEEP_PREPARED);
      Ok(id)
    },
    Err(error) => {
      delete_folder(&reservation.folder);
      Err(error)
    },
  }
}

/// Starts the system's drag with a prepared copy. `false` when the user let go of the button already.
#[tauri::command(rename_all = "snake_case")]
pub async fn file_drag_start(
  window: WebviewWindow,
  copies: State<'_, DraggedFiles>,
  id: u32,
) -> Result<bool, String> {
  let file = copies
    .file(id)
    .ok_or_else(|| "the dragged file is no longer there".to_owned())?;
  let (sender, receiver) = oneshot::channel();
  let dragged = window.clone();
  window
    .run_on_main_thread(move || drop(sender.send(start_drag(&dragged, id, file))))
    .map_err(|error| error.to_string())?;
  receiver
    .await
    .map_err(|_| "the drag did not start: the app is closing".to_owned())?
}

/// Deletes the copies of an earlier run that was killed. Runs at every start, before a drag can.
pub fn clear_leftovers(app: &AppHandle) {
  match copies_folder(app) {
    Ok(folder) => delete_folder(&folder),
    Err(error) => tracing::debug!(%error, "no dragged files to delete"),
  }
}

/// The session or the app ends: no copy outlives it.
pub fn end_session(app: &AppHandle) {
  app.state::<DraggedFiles>().end_session();
  clear_leftovers(app);
}

/// Hands the copy to the system's drag; on the main thread.
fn start_drag(window: &WebviewWindow, id: u32, file: PathBuf) -> Result<bool, String> {
  #[cfg(target_os = "linux")]
  let source = window.gtk_window().map_err(|error| error.to_string())?;
  #[cfg(target_os = "linux")]
  let is_held = is_button_held(&source);
  #[cfg(not(target_os = "linux"))]
  let (source, is_held) = (window, teamcraft_desktop_native::is_primary_button_held());
  // The page asked while the button was held, but it may be up by now. A drag begun then would drop the
  // file at once into the window under the pointer (Windows) or stick to the pointer until the next
  // click (Linux).
  if !is_held {
    return Ok(false);
  }
  let app = window.app_handle().clone();
  drag::start_drag(
    &source,
    DragItem::Files(vec![file]),
    Image::Raw(DRAG_PICTURE.to_vec()),
    move |result, _| {
      if matches!(result, DragResult::Dropped) {
        app.state::<DraggedFiles>().dropped(id, Instant::now());
        delete_expired_after(&app, KEEP_DROPPED);
      }
    },
    Options {
      // Never a move: the copy is the app's to delete.
      mode: DragMode::Copy,
      ..Options::default()
    },
  )
  .map(|()| true)
  .map_err(|error| error.to_string())
}

/// Whether the first mouse button is down over the window.
#[cfg(target_os = "linux")]
fn is_button_held(window: &gtk::ApplicationWindow) -> bool {
  use gtk::gdk::ModifierType;
  use gtk::prelude::{SeatExt, WidgetExt};

  let maybe_pointer = window.display().default_seat().and_then(|seat| seat.pointer());
  match (window.window(), maybe_pointer) {
    (Some(surface), Some(pointer)) => surface
      .device_position(&pointer)
      .3
      .contains(ModifierType::BUTTON1_MASK),
    _ => false,
  }
}

/// Deletes what expired once `delay` has passed. Each drag asks for its own look, so nothing runs
/// while nothing is dragged.
fn delete_expired_after(app: &AppHandle, delay: Duration) {
  let app = app.clone();
  tauri::async_runtime::spawn(async move {
    let mut delay = delay;
    loop {
      tokio::time::sleep(delay).await;
      let dropped_files = app.state::<Arc<DroppedFilesState>>();
      let copies = app.state::<DraggedFiles>();
      let now = Instant::now();
      for folder in copies.take_expired(now, |file| dropped_files.is_stageable(file)) {
        delete_folder(&folder);
      }
      if !copies.has_expired(now) {
        return;
      }
      // The composer still attaches one: it goes once it was sent or taken out.
      delay = KEEP_DROPPED;
    }
  });
}

fn copies_folder(app: &AppHandle) -> Result<PathBuf, String> {
  let cache = app.path().app_cache_dir().map_err(|error| error.to_string())?;
  Ok(cache.join(COPIES_FOLDER))
}

/// An app that still reads a file keeps it readable (Unix unlinks it); on Windows such a file stays
/// until the next start.
fn delete_folder(folder: &Path) {
  if let Err(error) = std::fs::remove_dir_all(folder)
    && error.kind() != std::io::ErrorKind::NotFound
  {
    tracing::warn!(%error, "a copy of a dragged file could not be deleted yet");
  }
}

#[cfg(test)]
mod tests {
  // Test-only module: a failing step should abort the test with a clear message.
  #![allow(clippy::expect_used, clippy::unwrap_used)]

  use teamcraft_proto::{Id, Snowflake};

  use super::*;

  #[test]
  fn a_copy_is_deleted_soon_unless_it_was_dropped() {
    let copies = DraggedFiles::default();
    let root = scratch("expiry");
    let start = Instant::now();
    let left = make(&copies, &root, "1", start);
    let dropped = make(&copies, &root, "2", start);
    copies.dropped(dropped, start);

    let soon = start + KEEP_PREPARED;
    assert_eq!(
      copies.take_expired(soon, |_| false),
      [root.join(left.to_string())]
    );
    assert!(copies.file(left).is_none());
    assert!(copies.file(dropped).is_some(), "the other app may still read it");
    assert_eq!(
      copies.take_expired(start + KEEP_DROPPED, |_| false),
      [root.join(dropped.to_string())]
    );
    delete_folder(&root);
  }

  #[test]
  fn a_copy_dropped_back_into_the_composer_stays_while_it_is_attached() {
    let copies = DraggedFiles::default();
    let root = scratch("attached");
    let start = Instant::now();
    let id = make(&copies, &root, "1", start);
    let later = start + KEEP_DROPPED;
    assert!(copies.take_expired(later, |_| true).is_empty());
    assert!(copies.file(id).is_some());
    assert!(copies.has_expired(later), "it is looked at again");
    assert_eq!(copies.take_expired(later, |_| false).len(), 1);
    assert!(!copies.has_expired(later));
    delete_folder(&root);
  }

  #[test]
  fn a_second_drag_takes_the_copy_that_is_there() {
    let copies = DraggedFiles::default();
    let root = scratch("reuse");
    let start = Instant::now();
    let id = make(&copies, &root, "1", start);
    let again = start + KEEP_PREPARED / 2;
    assert_eq!(copies.reuse(&source("1"), again), Some(id));
    assert!(copies.take_expired(start + KEEP_PREPARED, |_| false).is_empty());
    assert_eq!(copies.reuse(&source("2"), again), None);

    // Moved away by the app it was dropped on.
    std::fs::remove_file(copies.file(id).unwrap()).unwrap();
    assert_eq!(copies.reuse(&source("1"), again), None);
    delete_folder(&root);
  }

  #[test]
  fn a_copy_finished_after_the_sign_out_is_not_kept() {
    let copies = DraggedFiles::default();
    let root = scratch("sign-out");
    let now = Instant::now();
    let id = make(&copies, &root, "1", now);
    let late = copies.reserve(&root);
    copies.end_session();
    assert!(copies.file(id).is_none());
    assert_eq!(
      copies.keep(&late, source("2"), late.folder.join("late.pdf"), now),
      None
    );
    delete_folder(&root);
  }

  #[cfg(unix)]
  #[test]
  fn only_the_user_may_look_into_a_copys_folder_and_it_goes_whole() {
    use std::os::unix::fs::PermissionsExt;

    let copies = DraggedFiles::default();
    let root = scratch("private");
    let id = make(&copies, &root, "1", Instant::now());
    let folder = root.join(id.to_string());
    let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    delete_folder(&folder);
    assert!(!folder.exists());
    // Nothing there is nothing to complain about.
    delete_folder(&folder);
    delete_folder(&root);
  }

  fn make(copies: &DraggedFiles, root: &Path, file_id: &str, now: Instant) -> u32 {
    let reservation = copies.reserve(root);
    create_private_dir(&reservation.folder).unwrap();
    let file = reservation.folder.join("report.pdf");
    std::fs::write(&file, b"contents").unwrap();
    copies.keep(&reservation, source(file_id), file, now).unwrap()
  }

  fn source(file_id: &str) -> CopySource {
    CopySource {
      conversation: ConversationId::from_snowflake(Snowflake::new(1).unwrap()),
      message: MessageId::from_snowflake(Snowflake::new(2).unwrap()),
      file_id: file_id.to_owned(),
    }
  }

  fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("teamcraft-dragged-{}-{name}", std::process::id()));
    delete_folder(&root);
    root
  }
}
