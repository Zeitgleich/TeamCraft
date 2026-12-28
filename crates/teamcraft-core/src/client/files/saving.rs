//! Saving a file under a name that is safe and free.

use crate::error::CoreError;
#[cfg(not(target_arch = "wasm32"))]
use crate::file_name::{MAX_SAVED_NAME_BYTES, safe_file_name};

/// Numbered names tried for a saved file whose name is taken (`name (2)` … `name (N)`).
#[cfg(not(target_arch = "wasm32"))]
const MAX_NAME_ATTEMPTS: usize = 10_000;

/// How long the browser gets to start reading a download before its object URL is revoked.
#[cfg(target_arch = "wasm32")]
const REVOKE_DELAY_MS: i32 = 1000;

/// Offers `bytes` to the browser as a download: Blob, object URL, a clicked `<a download>`, and the
/// URL is revoked right after.
#[cfg(target_arch = "wasm32")]
pub(super) fn save_in_browser(bytes: &[u8], file_name: &str) -> Result<(), CoreError> {
  use wasm_bindgen::JsCast;

  let browser = |what: &str| CoreError::Browser(what.to_string());
  let document = web_sys::window()
    .and_then(|window| window.document())
    .ok_or_else(|| browser("no document"))?;
  let options = web_sys::BlobPropertyBag::new();
  options.set_type("application/octet-stream");
  let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
  let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)
    .map_err(|_| browser("could not build the file"))?;
  let url =
    web_sys::Url::create_object_url_with_blob(&blob).map_err(|_| browser("could not build the file"))?;
  let anchor = document
    .create_element("a")
    .ok()
    .and_then(|element| element.dyn_into::<web_sys::HtmlAnchorElement>().ok());
  let result = match anchor {
    Some(anchor) => {
      anchor.set_href(&url);
      anchor.set_download(file_name);
      anchor.set_hidden(true);
      // Some browsers only honour clicks on attached elements.
      let attached = document
        .body()
        .is_some_and(|body| body.append_child(&anchor).is_ok());
      anchor.click();
      if attached {
        anchor.remove();
      }
      Ok(())
    },
    None => Err(browser("could not create a download link")),
  };
  // Revoking right after click() makes Firefox and Safari drop the download, so give them time.
  // Memory peaks at about three copies of the file (ciphertext, plaintext, Blob) until then.
  revoke_later(url);
  result
}

/// Revokes an object URL after [`REVOKE_DELAY_MS`].
#[cfg(target_arch = "wasm32")]
fn revoke_later(url: String) {
  use wasm_bindgen::JsCast;
  use wasm_bindgen::closure::Closure;

  let revoke = Closure::once_into_js(move || {
    if let Err(error) = web_sys::Url::revoke_object_url(&url) {
      tracing::debug!(?error, "the download URL could not be revoked");
    }
  });
  let scheduled = web_sys::window().and_then(|window| {
    window
      .set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), REVOKE_DELAY_MS)
      .ok()
  });
  if scheduled.is_none() {
    tracing::debug!("the download URL could not be scheduled for revoking");
  }
}

/// Creates `name`, or `name (2)`, `name (3)`, ... if taken, in `directory`. The name is sanitized
/// first. Each name is claimed by creating the file exclusively, so several downloads of files with
/// the same name into one folder ("Download all" of six `image.jpg`, #1014) never write over each
/// other or a file that was there before.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn create_unique(
  directory: &std::path::Path,
  file_name: &str,
) -> Result<(std::fs::File, std::path::PathBuf), CoreError> {
  let safe = safe_file_name(file_name, MAX_SAVED_NAME_BYTES);
  let (stem, extension) = match safe.rsplit_once('.') {
    Some((stem, extension)) => (stem.to_string(), format!(".{extension}")),
    None => (safe.clone(), String::new()),
  };
  let candidates =
    std::iter::once(safe.clone()).chain((2..).map(|number| format!("{stem} ({number}){extension}")));
  for name in candidates.take(MAX_NAME_ATTEMPTS) {
    let path = directory.join(name);
    match std::fs::File::create_new(&path) {
      Ok(file) => return Ok((file, path)),
      Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
      Err(error) => return Err(CoreError::LocalFile(error)),
    }
  }
  Err(CoreError::LocalFile(std::io::Error::new(
    std::io::ErrorKind::AlreadyExists,
    "every numbered name is taken",
  )))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;
  use rand_core::OsRng;

  #[test]
  fn downloaded_names_stay_in_the_directory_and_do_not_overwrite() {
    let directory = std::env::temp_dir().join(format!(
      "teamcraft-files-{}",
      rand_core::RngCore::next_u64(&mut OsRng)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let created = |name: &str| create_unique(&directory, name).unwrap().1;
    let escaped = created("../../etc/passwd");
    assert_eq!(escaped.parent(), Some(directory.as_path()));
    assert_eq!(created("...").file_name().unwrap(), "file");
    std::fs::write(directory.join("a.txt"), b"x").unwrap();
    assert_eq!(created("a.txt").file_name().unwrap(), "a (2).txt");
    // Several files of the same name into one folder each get their own (#1014).
    assert_eq!(created("a.txt").file_name().unwrap(), "a (3).txt");
    assert_eq!(created("b").file_name().unwrap(), "b");
    assert_eq!(created("b").file_name().unwrap(), "b (2)");
    assert_eq!(std::fs::read(directory.join("a.txt")).unwrap(), b"x");
    std::fs::remove_dir_all(&directory).unwrap();
  }
}
