//! A file name chosen by someone else, made safe to use on disk: for downloads, save dialogs,
//! copies for other apps and the data export.

/// The limit for a file saved on this device: common file systems allow 255 bytes, and a copy's
/// ` (2)` needs room.
pub const MAX_SAVED_NAME_BYTES: usize = 200;

/// Used when nothing of a name is left.
const FALLBACK_NAME: &str = "file";

/// The longest extension (without its dot) that a cut to the limit keeps.
const MAX_KEPT_EXTENSION_BYTES: usize = 16;

/// `name` as one path segment that every file system takes, at most `max_bytes` long (the limit has
/// to fit the fallback `file`).
///
/// Path separators, the characters Windows forbids in names, control characters and the characters
/// that change the direction text is shown in ("invoice\u{202e}fdp.exe" reads as a PDF) become `_`.
/// Dots and spaces go at both ends, so a file can't hide or climb out of its folder, and a name
/// Windows keeps for a device gets a `_` in front. The rules are the same on every system: a file
/// saved on one is often copied to another. A name over the limit is cut before its extension, if
/// that is short, so the file still opens with the right program.
pub fn safe_file_name(name: &str, max_bytes: usize) -> String {
  let replaced: String = name
    .chars()
    .map(|character| if is_forbidden(character) { '_' } else { character })
    .collect();
  let trimmed = trim_ends(&replaced);
  if trimmed.is_empty() {
    return FALLBACK_NAME.to_owned();
  }
  // The cut comes first: it can leave a device name ("CONTRACT" cut to "CON").
  let shortened = shorten(trimmed, max_bytes);
  if is_reserved_windows_name(&shortened) {
    return shorten(&format!("_{shortened}"), max_bytes);
  }
  shortened
}

/// `name` cut to `max_bytes`, before its extension where that one is short and leaves room for a
/// stem.
fn shorten(name: &str, max_bytes: usize) -> String {
  if name.len() <= max_bytes {
    return name.to_owned();
  }
  if let Some((stem, extension)) = name.rsplit_once('.')
    && extension.len() <= MAX_KEPT_EXTENSION_BYTES
    && !extension.contains(char::is_whitespace)
    && let Some(room) = max_bytes.checked_sub(extension.len() + 1)
  {
    let stem = trim_ends(truncate_utf8(stem, room));
    if !stem.is_empty() {
      return format!("{stem}.{extension}");
    }
  }
  trim_ends(truncate_utf8(name, max_bytes)).to_owned()
}

fn is_forbidden(character: char) -> bool {
  matches!(character, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    || character.is_control()
    || is_text_direction_control(character)
}

/// Unicode's marks, embeddings, overrides and isolates.
fn is_text_direction_control(character: char) -> bool {
  matches!(
    character,
    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
  )
}

fn trim_ends(name: &str) -> &str {
  name.trim_matches(|character: char| character == '.' || character.is_whitespace())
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
  let is_port = stem
    .strip_prefix("COM")
    .or_else(|| stem.strip_prefix("LPT"))
    .is_some_and(|number| {
      matches!(
        number,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
      )
    });
  is_port
    || matches!(
      stem.as_str(),
      "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn separators_of_both_kinds_and_drive_letters_become_part_of_the_name() {
    assert_safe("../../etc/passwd", "_.._etc_passwd");
    assert_safe("a\\b/c.txt", "a_b_c.txt");
    assert_safe("C:\\Users\\a.txt", "C__Users_a.txt");
    assert_safe("C:a.txt", "C_a.txt");
    assert_safe("\\\\server\\share", "__server_share");
    assert_safe("/", "_");
  }

  #[test]
  fn dots_and_spaces_go_at_both_ends() {
    assert_safe("..", "file");
    assert_safe(".", "file");
    assert_safe("...hidden", "hidden");
    assert_safe(" .bashrc", "bashrc");
    assert_safe(". . profile", "profile");
    assert_safe("report.pdf. . ", "report.pdf");
    assert_safe("a .. b", "a .. b");
  }

  #[test]
  fn reserved_windows_names_are_marked() {
    for name in [
      "CON",
      "nul.txt",
      "com1.tar.gz",
      "LPT9",
      "COM¹",
      "lpt³.log",
      "Aux .x",
      "conin$",
      "CONOUT$",
    ] {
      assert_safe(name, &format!("_{name}"));
    }
    assert_safe("CON. ", "_CON");
    for name in ["console.txt", "COM0", "COM10", "LPT", "nully"] {
      assert_safe(name, name);
    }
  }

  #[test]
  fn control_direction_and_reserved_characters_are_replaced() {
    assert_safe("tab\there\u{7}\0.txt", "tab_here__.txt");
    assert_safe("line\r\nbreak", "line__break");
    assert_safe("invoice\u{202e}fdp.exe", "invoice_fdp.exe");
    assert_safe(
      "a\u{200e}b\u{200f}c\u{61c}d\u{2066}e\u{2069}f\u{202a}",
      "a_b_c_d_e_f_",
    );
    assert_safe("a:b*c?d\"e<f>g|.txt", "a_b_c_d_e_f_g_.txt");
    assert_safe("report (final) Grüße.pdf", "report (final) Grüße.pdf");
  }

  #[test]
  fn empty_and_long_names_fit_the_limit() {
    assert_safe("", "file");
    assert_safe("   ", "file");
    assert_eq!(safe_file_name(&"a".repeat(500), 200).len(), 200);
    // 200 is not a boundary of the 3-byte characters: the cut stays valid UTF-8.
    assert_eq!(safe_file_name(&"€".repeat(100), 200).len(), 198);
    // The cut must not leave a dot or a space at the end.
    assert_eq!(safe_file_name("abc . def", 5), "abc");
    // The mark of a reserved name counts too.
    assert_eq!(safe_file_name("nul.abcdefghijklmnopq", 8), "_nu.abcd");
  }

  #[test]
  fn a_cut_keeps_a_short_extension() {
    let long = format!("{}.pdf", "a".repeat(500));
    assert_eq!(safe_file_name(&long, 200), format!("{}.pdf", "a".repeat(196)));
    // Multi-byte characters at the cut: 196 bytes hold 65 of 3 bytes.
    let euros = format!("{}.pdf", "€".repeat(100));
    assert_eq!(safe_file_name(&euros, 200), format!("{}.pdf", "€".repeat(65)));
    assert_eq!(safe_file_name("report .. draft.pdf", 12), "report.pdf");
    // Only the last part is the extension.
    assert_eq!(safe_file_name("backup.tar.gz", 8), "backu.gz");
  }

  #[test]
  fn what_is_no_short_extension_is_cut_like_the_rest() {
    // Longer than the limit of an extension, and than the whole name's.
    let extension = format!("a.{}", "x".repeat(300));
    assert_eq!(safe_file_name(&extension, 200), extension[..200]);
    assert_eq!(safe_file_name("name.abcdefgh", 6), "name.a");
    // No room for a stem beside it.
    assert_eq!(safe_file_name("name.pdf", 4), "name");
    assert_eq!(safe_file_name("aaaaaa.b c", 6), "aaaaaa");
    // A name that is only a long extension has lost its dot, so it is a stem.
    let only = format!(".{}", "x".repeat(300));
    assert_eq!(safe_file_name(&only, 200), "x".repeat(200));
  }

  #[test]
  fn a_cut_and_a_device_name_stay_within_the_limit() {
    // Cut to a harmless stem, it needs no mark.
    assert_eq!(safe_file_name("nul.abcdef", 8), "n.abcdef");
    assert_eq!(safe_file_name("con.txt", 7), "_co.txt");
    // The cut itself can leave a device name.
    assert_eq!(safe_file_name("contract.pdf", 7), "_co.pdf");
    for name in ["CON", "nul.txt", "contract.pdf", "aux. .x", "a.b"] {
      for limit in 4..=12 {
        let safe = safe_file_name(name, limit);
        assert!(safe.len() <= limit, "{name:?} {limit}: {safe:?}");
        assert!(!is_reserved_windows_name(&safe), "{name:?} {limit}: {safe:?}");
      }
    }
  }

  fn assert_safe(name: &str, expected: &str) {
    assert_eq!(safe_file_name(name, MAX_SAVED_NAME_BYTES), expected, "{name:?}");
  }
}
