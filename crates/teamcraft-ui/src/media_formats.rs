//! Image formats beyond the four every client core decodes (issue #337): what a file is when the
//! browser doesn't say, which ones need the browser to draw their thumbnail, and whether a picture
//! moves.

/// Formats the browser draws the sender's thumbnail for: the client core in the page has no decoder
/// for them (SVG is drawn by `resvg` on native platforms only, AVIF and HEIC need C libraries).
const APP_THUMBNAIL_TYPES: [&str; 7] = [
  "image/svg+xml",
  "image/avif",
  "image/heic",
  "image/heif",
  "image/jxl",
  "image/tiff",
  "image/x-icon",
];

/// Extensions of pictures and videos, for files whose type nobody gave: browsers often hand over
/// HEIC (Windows, Linux), AVIF and JPEG XL without one, and the desktop shell names dropped and
/// shared files only by their name (#2526). Audio and documents are told by their name where they
/// are shown (`AudioFormat`, `PreviewKind`).
const TYPES_BY_EXTENSION: [(&str, &str); 20] = [
  ("jpg", "image/jpeg"),
  ("jpeg", "image/jpeg"),
  ("jfif", "image/jpeg"),
  ("png", "image/png"),
  ("gif", "image/gif"),
  ("tif", "image/tiff"),
  ("tiff", "image/tiff"),
  ("mp4", "video/mp4"),
  ("m4v", "video/mp4"),
  ("mov", "video/quicktime"),
  ("webm", "video/webm"),
  ("svg", "image/svg+xml"),
  ("avif", "image/avif"),
  ("heic", "image/heic"),
  ("heif", "image/heif"),
  ("jxl", "image/jxl"),
  ("webp", "image/webp"),
  ("apng", "image/apng"),
  ("bmp", "image/bmp"),
  ("ico", "image/x-icon"),
];

/// The media type of a picked file: the browser's, or one from the extension when it gave none.
pub fn media_type_for(file_name: &str, browser_type: &str) -> String {
  if !browser_type.trim().is_empty() && browser_type != "application/octet-stream" {
    return browser_type.to_owned();
  }
  let extension = file_name
    .rsplit_once('.')
    .map(|(_, extension)| extension.to_ascii_lowercase())
    .unwrap_or_default();
  TYPES_BY_EXTENSION
    .iter()
    .find(|(known, _)| *known == extension)
    .map_or("application/octet-stream", |(_, media_type)| media_type)
    .to_owned()
}

/// Media types the page hands the browser as themselves (in `<img>`, `<video>` and the audio
/// player): pictures, videos and audio that can't carry scripts. Everything else, SVG and HTML
/// included, stays opaque bytes.
const DISPLAYABLE_TYPES: [&str; 25] = [
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/apng",
  "image/avif",
  "image/heic",
  "image/heif",
  "image/jxl",
  "image/bmp",
  "image/tiff",
  "image/x-icon",
  "image/vnd.microsoft.icon",
  "video/mp4",
  "video/webm",
  "video/ogg",
  "video/quicktime",
  "video/x-matroska",
  // The blob types of `audio::AudioFormat` (#802).
  "audio/mpeg",
  "audio/mp4",
  "audio/aac",
  "audio/ogg",
  "audio/wav",
  "audio/flac",
  "audio/webm",
];

/// The essence of a media type: without parameters, trimmed, lowercase
/// (`" Image/SVG+XML; charset=utf-8"` is `"image/svg+xml"`). Senders write whatever they like.
pub fn essence(media_type: &str) -> String {
  media_type
    .split(';')
    .next()
    .unwrap_or_default()
    .trim()
    .to_ascii_lowercase()
}

/// The type a blob of this media type may have, if the page may show it as itself.
pub fn displayable_type(media_type: &str) -> Option<&'static str> {
  let essence = essence(media_type);
  DISPLAYABLE_TYPES.into_iter().find(|known| *known == essence)
}

/// Whether the sender's app draws the thumbnail with the browser's decoder.
pub fn needs_app_thumbnail(media_type: &str) -> bool {
  APP_THUMBNAIL_TYPES.contains(&essence(media_type).as_str())
}

pub fn is_svg(media_type: &str) -> bool {
  essence(media_type) == "image/svg+xml"
}

/// HEIC and HEIF pictures (iPhone photos) that the composer turns into JPEG where the webview can
/// decode them, as Safari and the macOS app can (#1588): the client core can't make their
/// thumbnail or read their size, and many receivers can't show them.
const HEIF_TYPES: [&str; 2] = ["image/heic", "image/heif"];
/// A picked HEIC larger than this goes as it is: decoding it would take too much memory.
pub const MAX_HEIF_CONVERT_BYTES: u64 = 64 * 1024 * 1024;

/// Whether a picked file of this media type is a picture to send as JPEG instead.
pub fn is_heif(media_type: &str) -> bool {
  HEIF_TYPES.contains(&essence(media_type).as_str())
}

/// The name of a picture converted to JPEG: its extension becomes `.jpg` (`IMG_0001.HEIC` is
/// `IMG_0001.jpg`); a name without one gets it added.
pub fn jpeg_name(file_name: &str) -> String {
  let stem = match file_name.rsplit_once('.') {
    Some((stem, extension)) if !stem.is_empty() && !extension.contains(['/', '\\']) => stem,
    _ => file_name,
  };
  match stem.trim() {
    "" => "photo.jpg".to_owned(),
    _ => format!("{stem}.jpg"),
  }
}

/// Whether picture bytes are an animation: a GIF, an animated WebP (`ANIM` flag), an APNG (`acTL`
/// before the image data) or an AVIF image sequence (`avis` brand). Only the header is read.
pub fn is_animated(bytes: &[u8]) -> bool {
  if bytes.starts_with(b"GIF8") {
    return true;
  }
  if bytes.get(..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
    // VP8X: the second bit of its flags byte says "animation".
    return bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|flags| flags & 0b10 != 0);
  }
  is_apng(bytes) || is_avif_sequence(bytes)
}

/// An ISO media file's `ftyp` box (size, type, major brand, minor version, compatible brands) that
/// names the image sequence brand.
fn is_avif_sequence(bytes: &[u8]) -> bool {
  const SEQUENCE_BRAND: &[u8; 4] = b"avis";
  if bytes.get(4..8) != Some(b"ftyp") {
    return false;
  }
  let Some(size) = bytes.get(..4).and_then(|size| <[u8; 4]>::try_from(size).ok()) else {
    return false;
  };
  let end = (u32::from_be_bytes(size) as usize).min(bytes.len());
  bytes.get(8..12) == Some(SEQUENCE_BRAND.as_slice())
    || bytes
      .get(16..end)
      .is_some_and(|brands| brands.as_chunks::<4>().0.contains(SEQUENCE_BRAND))
}

/// Walks the PNG chunks up to the first `IDAT`; an `acTL` before it makes it animated.
fn is_apng(bytes: &[u8]) -> bool {
  const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
  if !bytes.starts_with(&SIGNATURE) {
    return false;
  }
  let mut at = SIGNATURE.len();
  while let (Some(length), Some(kind)) = (bytes.get(at..at + 4), bytes.get(at + 4..at + 8)) {
    match kind {
      b"acTL" => return true,
      b"IDAT" | b"IEND" => return false,
      _ => {},
    }
    let Ok(length) = <[u8; 4]>::try_from(length).map(u32::from_be_bytes) else {
      return false;
    };
    // Length, type, data and CRC.
    at = at.saturating_add(12).saturating_add(length as usize);
  }
  false
}

/// The short label on a still animation (reduced motion): "GIF", "WEBP", "APNG".
pub fn animation_label(media_type: &str) -> String {
  let subtype = media_type
    .trim()
    .rsplit_once('/')
    .map_or(media_type, |(_, subtype)| subtype);
  match subtype.to_ascii_lowercase().as_str() {
    "png" | "apng" => "APNG".to_owned(),
    other => other.to_ascii_uppercase(),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_missing_browser_type_comes_from_the_extension() {
    assert_eq!(media_type_for("IMG_0001.HEIC", ""), "image/heic");
    assert_eq!(
      media_type_for("logo.svg", "application/octet-stream"),
      "image/svg+xml"
    );
    assert_eq!(media_type_for("photo.avif", "image/avif"), "image/avif");
    assert_eq!(media_type_for("notes.txt", "text/plain"), "text/plain");
    assert_eq!(media_type_for("archive", ""), "application/octet-stream");
    // The desktop shell names dropped files only by their name (#2526).
    assert_eq!(media_type_for("PXL_20261202_150616121.jpg", ""), "image/jpeg");
    assert_eq!(media_type_for("SCAN.JPEG", ""), "image/jpeg");
    assert_eq!(media_type_for("screen.png", ""), "image/png");
    assert_eq!(media_type_for("clip.MOV", ""), "video/quicktime");
    assert_eq!(media_type_for("report.pdf", ""), "application/octet-stream");
    assert_eq!(media_type_for("weird.", ""), "application/octet-stream");
  }

  #[test]
  fn only_formats_the_core_cannot_decode_in_the_page_need_the_browser() {
    assert!(needs_app_thumbnail("image/svg+xml"));
    assert!(needs_app_thumbnail(" IMAGE/HEIC "));
    assert!(needs_app_thumbnail("image/avif"));
    assert!(!needs_app_thumbnail("image/jpeg"));
    assert!(!needs_app_thumbnail("image/webp"));
    assert!(!needs_app_thumbnail("application/pdf"));
  }

  #[test]
  fn heic_and_heif_pictures_are_sent_as_jpeg() {
    assert!(is_heif("image/heic"));
    assert!(is_heif(" Image/HEIF "));
    assert!(is_heif(&media_type_for("IMG_0001.HEIC", "")));
    assert!(!is_heif("image/jpeg"));
    assert!(!is_heif("image/heic-sequence"));
    assert!(!is_heif("video/quicktime"));
  }

  #[test]
  fn a_converted_picture_is_named_jpg() {
    assert_eq!(jpeg_name("IMG_0001.HEIC"), "IMG_0001.jpg");
    assert_eq!(jpeg_name("holiday.photo.heif"), "holiday.photo.jpg");
    assert_eq!(jpeg_name("photo"), "photo.jpg");
    assert_eq!(jpeg_name(".heic"), ".heic.jpg");
    assert_eq!(jpeg_name(""), "photo.jpg");
    assert_eq!(jpeg_name("dir.d/picture"), "dir.d/picture.jpg");
    // Converting a name twice doesn't double the extension.
    assert_eq!(jpeg_name(&jpeg_name("IMG_0002.heic")), "IMG_0002.jpg");
  }

  #[test]
  fn media_types_are_compared_by_their_essence() {
    assert_eq!(essence(" Image/SVG+XML; charset=utf-8"), "image/svg+xml");
    assert!(is_svg("image/svg+xml;charset=utf-8"));
    assert!(is_svg("IMAGE/SVG+XML"));
    assert!(needs_app_thumbnail("image/heic; foo=bar"));
  }

  #[test]
  fn only_allowlisted_pictures_and_videos_are_displayable() {
    assert_eq!(displayable_type("image/jpeg"), Some("image/jpeg"));
    assert_eq!(
      displayable_type("Image/PNG; q=1"),
      Some("image/png"),
      "normalized"
    );
    assert_eq!(displayable_type("video/mp4"), Some("video/mp4"));
    for hostile in [
      "image/svg+xml",
      "image/svg+xml;charset=utf-8",
      "IMAGE/SVG+XML",
      "text/html",
      "text/html; charset=utf-8",
      "application/xhtml+xml",
      "text/xml",
      "application/xml",
      "image/x-unknown",
      "video/x-unknown",
      "",
    ] {
      assert_eq!(displayable_type(hostile), None, "{hostile}");
    }
  }

  #[test]
  fn animations_are_told_apart_by_their_header() {
    assert!(is_animated(b"GIF89a...."));
    let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
    webp.push(0b10);
    assert!(is_animated(&webp), "animated WebP");
    let mut still = webp.clone();
    still[20] = 0b1000;
    assert!(!is_animated(&still), "WebP with alpha only");
    assert!(!is_animated(b"RIFF\0\0\0\0WEBPVP8 "), "simple WebP");

    let png = |chunks: &[&[u8; 4]]| {
      let mut bytes = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
      for kind in chunks {
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(*kind);
        bytes.extend_from_slice(&[0, 0, 0, 0]);
      }
      bytes
    };
    assert!(is_animated(&png(&[b"IHDR", b"acTL", b"IDAT"])));
    assert!(
      !is_animated(&png(&[b"IHDR", b"IDAT", b"acTL"])),
      "after the image data it's not APNG"
    );
    assert!(!is_animated(&png(&[b"IHDR"])[..12]), "truncated");
    assert!(!is_animated(b""));
  }

  #[test]
  fn avif_sequences_are_told_apart_by_their_brands() {
    let ftyp = |major: &[u8; 4], compatible: &[&[u8; 4]]| {
      let size = 16 + compatible.len() * 4;
      let mut bytes = (size as u32).to_be_bytes().to_vec();
      bytes.extend_from_slice(b"ftyp");
      bytes.extend_from_slice(major);
      bytes.extend_from_slice(&[0; 4]);
      for brand in compatible {
        bytes.extend_from_slice(*brand);
      }
      bytes
    };
    assert!(is_animated(&ftyp(b"avis", &[])));
    assert!(is_animated(&ftyp(b"avif", &[b"mif1", b"avis"])));
    assert!(!is_animated(&ftyp(b"avif", &[b"mif1", b"miaf"])), "still AVIF");
    let mut beyond = ftyp(b"avif", &[]);
    beyond.extend_from_slice(b"avis");
    assert!(!is_animated(&beyond), "past the box");
    assert!(!is_animated(&ftyp(b"avif", &[b"avis"])[..18]), "truncated");
    let mut lying = ftyp(b"avif", &[b"avis"]);
    lying[..4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(
      is_animated(&lying),
      "a size past the end is cut to the bytes there are"
    );
    lying[..4].copy_from_slice(&[0, 0, 0, 2]);
    assert!(!is_animated(&lying), "a size inside the header holds no brands");
  }

  #[test]
  fn still_animations_are_labelled_by_format() {
    assert_eq!(animation_label("image/gif"), "GIF");
    assert_eq!(animation_label("image/webp"), "WEBP");
    assert_eq!(animation_label("image/png"), "APNG");
  }
}
