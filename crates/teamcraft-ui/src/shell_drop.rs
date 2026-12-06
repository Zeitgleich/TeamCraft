//! Files the desktop shell saw dropped on the window (#651). WebKitGTK hands the page a drop from a
//! file manager without its files; the shell keeps the dropped paths and the page reads the files
//! from it chunk by chunk, so they attach like picked ones; large ones the shell stages itself when
//! the message is sent, without the webview holding them (`large_files`). The page names no path: it
//! can only read what was just dropped or shared (apps/desktop/src/dropped_files.rs).

use serde::Deserialize;
use wasm_bindgen::JsCast;

use crate::auth::tauri;
use crate::large_files::READ_WHOLE_MAX_BYTES;
use crate::media_formats::media_type_for;

/// The shell's event when files were dropped but the page got no `drop` for them.
pub const FILES_DROPPED_EVENT: &str = "files-dropped";

/// A drop the shell read for the page.
#[derive(Default)]
pub struct ShellDrop {
  /// Files read into the page, which the shell still has on disk.
  pub files: Vec<PageFile>,
  /// Files too large to read, which stay with the shell.
  pub in_shell: Vec<ShellFile>,
  /// Names of files above the limit, left out.
  pub too_large: Vec<String>,
  /// Files beyond the shell's limit of one drop, left out (`MAX_FILES_PER_DROP` there: 100).
  pub left_out: usize,
  /// Whether the shell knew of a drop at all.
  pub was_dropped: bool,
}

/// The shell's answer to `dropped_files_take`.
#[derive(Default, Deserialize)]
struct TakenDrop {
  files: Vec<ShellFile>,
  #[serde(default)]
  left_out: usize,
}

/// A file the shell knows by path, as the page knows it: an ID, never the path.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ShellFile {
  pub id: u32,
  pub name: String,
  pub size_bytes: u64,
}

/// A file to attach that the page holds, and the shell's file it was read from, if any (a drop or a
/// share on Linux): the shell stages that one from disk when the message is sent, so its bytes don't
/// go back through the bridge. 22 dropped photos sent back as 35 MB of raw requests held the window
/// for over a second (#2659).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageFile {
  pub file: web_sys::File,
  pub maybe_in_shell: Option<ShellFile>,
}

impl From<web_sys::File> for PageFile {
  fn from(file: web_sys::File) -> Self {
    Self {
      file,
      maybe_in_shell: None,
    }
  }
}

impl ShellFile {
  /// Small enough to read into memory, for the composer's thumbnails.
  pub fn is_read_whole(&self) -> bool {
    self.size_bytes <= READ_WHOLE_MAX_BYTES
  }
}

/// Reads the small files of the drop that just happened; files above `maybe_max_size_bytes` are
/// only named.
pub async fn take(maybe_max_size_bytes: Option<u64>) -> Result<ShellDrop, String> {
  let listed: TakenDrop =
    tauri::call("dropped_files_take", &serde_json::json!({ "is_handled": false })).await?;
  let mut taken = ShellDrop {
    was_dropped: !listed.files.is_empty(),
    left_out: listed.left_out,
    ..ShellDrop::default()
  };
  for file in listed.files {
    if maybe_max_size_bytes.is_some_and(|limit| file.size_bytes > limit) {
      taken.too_large.push(file.name);
    } else if file.is_read_whole() {
      let read = read(&file).await?;
      taken.files.push(PageFile {
        file: read,
        maybe_in_shell: Some(file),
      });
    } else {
      taken.in_shell.push(file);
    }
  }
  Ok(taken)
}

/// The page attached the dropped files itself: the shell forgets them and sends no fallback event.
pub fn forget() {
  leptos::task::spawn_local(async {
    let args = serde_json::json!({ "is_handled": true });
    if let Err(error) = tauri::call::<serde_json::Value>("dropped_files_take", &args).await {
      tracing::debug!(%error, "could not tell the shell the drop was handled");
    }
  });
}

/// One dropped or shared file, read chunk by chunk into a `File`.
pub async fn read(file: &ShellFile) -> Result<web_sys::File, String> {
  let parts = js_sys::Array::new();
  let mut offset = 0_u64;
  while offset < file.size_bytes {
    let chunk = read_chunk(file.id, offset).await?;
    if chunk.length() == 0 {
      // The file got shorter while it was read.
      break;
    }
    offset += u64::from(chunk.length());
    parts.push(&chunk);
  }
  let options = web_sys::FilePropertyBag::new();
  options.set_type(&media_type_for(&file.name, ""));
  web_sys::File::new_with_u8_array_sequence_and_options(&parts, &file.name, &options)
    .map_err(|_| "could not make a file of the dropped bytes".to_owned())
}

/// The shell answers with the raw bytes as an `ArrayBuffer` (an array of bytes where the bridge
/// falls back to JSON).
async fn read_chunk(id: u32, offset: u64) -> Result<js_sys::Uint8Array, String> {
  let args = serde_json::json!({ "id": id, "offset": offset });
  let js_args =
    js_sys::JSON::parse(&args.to_string()).map_err(|_| "could not encode the arguments".to_owned())?;
  let answer = tauri::invoke("dropped_file_read", js_args)
    .await
    .map_err(|error| error.to_string())?;
  if !answer.is_instance_of::<js_sys::ArrayBuffer>() && !js_sys::Array::is_array(&answer) {
    return Err("unreadable answer of dropped_file_read".to_owned());
  }
  Ok(js_sys::Uint8Array::new(&answer))
}
