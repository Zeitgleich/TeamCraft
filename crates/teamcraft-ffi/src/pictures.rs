//! Pictures the phone can't decode itself, decoded by the core (#2588): AVIF before Android 12.
//! The tiles and the image viewer fall back to [`redraw_picture_file`] when the platform's decoder
//! gives up, and draw the JPEG or PNG it returns.

use std::fs::File;
use std::io::Read;

use crate::blocking::off_thread;

/// Files larger than this aren't read: pictures within the core's pixel limit are far smaller.
const MAX_PICTURE_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// The picture file at `path` decoded by the core, upright, at most `max_side_px` on its longer
/// side, as a JPEG (opaque) or PNG (transparent) the platform draws; `None` when the core can't read
/// it either. Reads and decodes off the UI thread.
#[uniffi::export]
pub async fn redraw_picture_file(path: String, max_side_px: u32) -> Option<Vec<u8>> {
  off_thread("picture-redraw", move || {
    let mut bytes = Vec::new();
    File::open(&path)
      .ok()?
      .take(MAX_PICTURE_FILE_BYTES + 1)
      .read_to_end(&mut bytes)
      .ok()?;
    if bytes.len() as u64 > MAX_PICTURE_FILE_BYTES {
      return None;
    }
    teamcraft_core::thumbnail::redrawn(&bytes, max_side_px)
  })
  .await
}
