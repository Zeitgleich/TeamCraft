//! Pasting what the page's `paste` event didn't carry (#761). Depending on the app that copied it,
//! WebKitGTK hands the page a picture or copied files without their contents (or nothing at all),
//! so the composer asks the shell, which reads the system clipboard itself:
//!
//! - copied files (Dolphin, GNOME Files: `text/uri-list`) become a drop the page reads like dropped
//!   files (dropped_files.rs), so the page never names a path;
//! - a picture (a screenshot tool, "Copy image" in a browser, GIMP) comes back as PNG;
//! - text, for "paste without formatting" where the webview fires no `paste` event for it.
//!
//! Linux reads the GTK clipboard (X11 and Wayland); macOS and Windows have no copied-files list
//! here and read pictures through the clipboard plugin.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;
use tauri::State;
use tauri::ipc::Response;

use crate::dropped_files::DroppedFilesState;

/// Largest picture the shell hands over; a bigger one is refused with a message.
pub const MAX_PASTED_IMAGE_BYTES: usize = 64 * 1024 * 1024;

/// What [`clipboard_paste_files`] found.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct CopiedFiles {
  /// Files the clipboard names.
  pub listed: usize,
  /// Those the shell can read, waiting like a drop.
  pub readable: usize,
}

/// Copied files on the system clipboard become readable like a drop. A file can be listed and not
/// readable: a folder, a network share without a local path, or one outside the Flatpak's sandbox.
#[tauri::command(rename_all = "snake_case")]
pub async fn clipboard_paste_files(
  app: tauri::AppHandle,
  store: State<'_, Arc<DroppedFilesState>>,
) -> Result<CopiedFiles, String> {
  let uris = copied_uris(&app).await?;
  // Asking about a file on a network mount can be slow; not on the main thread.
  let (listed, paths) = tauri::async_runtime::spawn_blocking(move || readable_files(&uris))
    .await
    .map_err(|error| error.to_string())?;
  let readable = paths.len();
  if readable > 0 {
    store.dropped(paths, Instant::now());
  }
  Ok(CopiedFiles { listed, readable })
}

/// How many files `uris` name (a web address is a link, not a file), and the paths of those there
/// are to read.
fn readable_files(uris: &[String]) -> (usize, Vec<PathBuf>) {
  let files: Vec<&str> = uris
    .iter()
    .map(String::as_str)
    .filter(|uri| {
      tauri::Url::parse(uri.trim()).is_ok_and(|url| !matches!(url.scheme(), "http" | "https" | "data"))
    })
    .collect();
  let mut paths = crate::dropped_files::local_paths(files.iter().copied());
  paths
    .retain(|path| std::fs::File::open(path).is_ok_and(|file| file.metadata().is_ok_and(|it| it.is_file())));
  (files.len(), paths)
}

/// The picture on the system clipboard as PNG; empty when there is none.
#[tauri::command(rename_all = "snake_case")]
pub async fn clipboard_read_image(app: tauri::AppHandle) -> Result<Response, String> {
  let png = clipboard_png(&app).await?;
  if png.len() > MAX_PASTED_IMAGE_BYTES {
    return Err("the picture on the clipboard is too large to paste".to_owned());
  }
  Ok(Response::new(png))
}

/// The text on the system clipboard, for "paste without formatting" where the webview fires no
/// `paste` event for it; empty when there is none.
#[tauri::command(rename_all = "snake_case")]
pub async fn clipboard_read_text(app: tauri::AppHandle) -> Result<String, String> {
  clipboard_text(&app).await
}

#[cfg(target_os = "linux")]
async fn clipboard_text(app: &tauri::AppHandle) -> Result<String, String> {
  ask_gtk_clipboard(app, |clipboard, answer| {
    clipboard.request_text(move |_, maybe_text| {
      drop(answer.send(maybe_text.map(str::to_owned).unwrap_or_default()));
    });
  })
  .await
}

#[cfg(not(target_os = "linux"))]
async fn clipboard_text(app: &tauri::AppHandle) -> Result<String, String> {
  use tauri_plugin_clipboard_manager::ClipboardExt;

  // No text on the clipboard reads as an error of the plugin: nothing to paste.
  Ok(app.clipboard().read_text().unwrap_or_default())
}

#[cfg(target_os = "linux")]
async fn copied_uris(app: &tauri::AppHandle) -> Result<Vec<String>, String> {
  ask_gtk_clipboard(app, |clipboard, answer| {
    clipboard.request_uris(move |_, uris| {
      drop(answer.send(uris.iter().map(ToString::to_string).collect()));
    });
  })
  .await
}

#[cfg(not(target_os = "linux"))]
async fn copied_uris(_app: &tauri::AppHandle) -> Result<Vec<String>, String> {
  Ok(Vec::new())
}

#[cfg(target_os = "linux")]
async fn clipboard_png(app: &tauri::AppHandle) -> Result<Vec<u8>, String> {
  ask_gtk_clipboard(app, |clipboard, answer| {
    clipboard.request_image(move |_, maybe_image| {
      let png = match maybe_image {
        Some(image) => image
          .save_to_bufferv("png", &[])
          .map_err(|error| error.to_string()),
        None => Ok(Vec::new()),
      };
      drop(answer.send(png));
    });
  })
  .await?
}

#[cfg(not(target_os = "linux"))]
async fn clipboard_png(app: &tauri::AppHandle) -> Result<Vec<u8>, String> {
  use tauri_plugin_clipboard_manager::ClipboardExt;

  // No picture on the clipboard reads as an error of the plugin: nothing to paste.
  let Ok(image) = app.clipboard().read_image() else {
    return Ok(Vec::new());
  };
  encode_png(image.rgba(), image.width(), image.height())
}

/// Asks the GTK clipboard: GTK lives on the main thread, and the clipboard answers in a callback.
#[cfg(target_os = "linux")]
async fn ask_gtk_clipboard<T: Send + 'static>(
  app: &tauri::AppHandle,
  request: impl FnOnce(&gtk::Clipboard, tokio::sync::oneshot::Sender<T>) + Send + 'static,
) -> Result<T, String> {
  let (answer, answered) = tokio::sync::oneshot::channel();
  app
    .run_on_main_thread(move || request(&gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD), answer))
    .map_err(|error| error.to_string())?;
  answered
    .await
    .map_err(|_| "the clipboard did not answer".to_owned())
}

/// RGBA pixels as a PNG.
#[cfg(any(not(target_os = "linux"), test))]
fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
  let picture = image::RgbaImage::from_raw(width, height, rgba.to_vec())
    .ok_or_else(|| "the clipboard's picture has the wrong size".to_owned())?;
  let mut png = std::io::Cursor::new(Vec::new());
  picture
    .write_to(&mut png, image::ImageFormat::Png)
    .map_err(|error| error.to_string())?;
  Ok(png.into_inner())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn copied_files_that_cannot_be_read_still_count() {
    let dir = std::env::temp_dir().join(format!("teamcraft-clipboard-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("beach day.png");
    std::fs::write(&file, b"x").unwrap();
    let uri = |path: &std::path::Path| tauri::Url::from_file_path(path).unwrap().to_string();
    let uris = [
      uri(&file),
      uri(&dir),
      uri(&dir.join("gone.txt")),
      "sftp://example.com/a.txt".to_owned(),
      "https://example.com/a.png".to_owned(),
    ];
    assert_eq!(readable_files(&uris), (4, vec![file]));
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn clipboard_pixels_become_a_png() {
    let rgba = [255_u8, 0, 0, 255].repeat(4);
    let png = encode_png(&rgba, 2, 2).expect("encodes");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(encode_png(&rgba, 3, 3).is_err(), "too few pixels for the size");
  }
}
