//! Saving a file under a name that is safe and free.

use crate::error::CoreError;

/// Longest saved file name in bytes; common file systems allow 255 and the copy suffix needs room.
const MAX_FILE_NAME_BYTES: usize = 200;

/// Numbered names tried for a saved file whose name is taken (`name (2)` … `name (N)`).
#[cfg(not(target_arch = "wasm32"))]
const MAX_NAME_ATTEMPTS: usize = 10_000;

/// How long the browser gets to start reading a download before its object URL is revoked.
#[cfg(target_arch = "wasm32")]
const REVOKE_DELAY_MS: i32 = 1000;

/// Makes a sender-chosen file name safe to save: path separators and control characters become `_`
/// and leading dots are dropped, so a file can't land outside the download folder or hide. So do
/// the characters that reverse text ("invoice\u{202e}fdp.exe" reads as a PDF) and on Windows those
/// a name can't have (`a.txt:b` would write a hidden stream of `a.txt`).
pub(super) fn sanitize_file_name(file_name: &str) -> String {
  let safe: String = file_name
    .chars()
    .map(|character| {
      if matches!(character, '/' | '\\')
        || character.is_control()
        || is_text_direction_control(character)
        || (cfg!(windows) && matches!(character, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
      {
        '_'
      } else {
        character
      }
    })
    .collect();
  let trimmed = safe.trim_start_matches('.').trim();
  let limited = truncate_utf8(trimmed, MAX_FILE_NAME_BYTES);
  if limited.is_empty() {
    return "file".to_string();
  }
  if is_reserved_windows_name(limited) {
    return format!("_{limited}");
  }
  limited.to_string()
}

/// Unicode's embeddings, overrides and isolates, which change the order the text around them is
/// shown in.
fn is_text_direction_control(character: char) -> bool {
  matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Longest part of `text` that fits `max_bytes` without splitting a character.
fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
  let mut end = max_bytes.min(text.len());
  while !text.is_char_boundary(end) {
    end -= 1;
  }
  &text[..end]
}

/// `CON`, `NUL`, `COM1`, ... (with or without an extension) can't be created on Windows.
fn is_reserved_windows_name(file_name: &str) -> bool {
  let stem = file_name
    .split('.')
    .next()
    .unwrap_or_default()
    .trim_end()
    .to_ascii_uppercase();
  matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
    || (stem.len() == 4
      && (stem.starts_with("COM") || stem.starts_with("LPT"))
      && stem.ends_with(|digit: char| ('1'..='9').contains(&digit)))
}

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
  let safe = sanitize_file_name(file_name);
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
  fn sanitized_names_have_no_separators_or_control_characters() {
    assert_eq!(sanitize_file_name("../../etc/passwd"), "_.._etc_passwd");
    assert_eq!(sanitize_file_name("a\\b/c.txt"), "a_b_c.txt");
    assert_eq!(sanitize_file_name("tab\there\u{7}\0.txt"), "tab_here__.txt");
    assert_eq!(sanitize_file_name("invoice\u{202e}fdp.exe"), "invoice_fdp.exe");
    assert_eq!(sanitize_file_name("...hidden"), "hidden");
    assert_eq!(sanitize_file_name(".."), "file");
    assert_eq!(sanitize_file_name(""), "file");
    assert_eq!(sanitize_file_name("CON"), "_CON");
    assert_eq!(sanitize_file_name("nul.txt"), "_nul.txt");
    assert_eq!(sanitize_file_name("com1.tar.gz"), "_com1.tar.gz");
    assert_eq!(sanitize_file_name("LPT9"), "_LPT9");
    assert_eq!(sanitize_file_name("console.txt"), "console.txt");
    assert_eq!(sanitize_file_name("COM0"), "COM0");
    assert_eq!(sanitize_file_name(&"a".repeat(500)).len(), MAX_FILE_NAME_BYTES);
    // 200 is not a boundary of the 3-byte characters: the cut stays valid UTF-8.
    assert_eq!(sanitize_file_name(&"€".repeat(100)).len(), 198);
    assert_eq!(sanitize_file_name("report (final).pdf"), "report (final).pdf");
  }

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
