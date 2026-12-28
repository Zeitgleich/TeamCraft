//! A file name chosen by someone else, made safe to use on disk: for downloads, save dialogs,
//! copies for other apps and the data export.

/// The limit for a file saved on this device: common file systems allow 255 bytes, and a copy's
/// ` (2)` needs room.
pub const MAX_SAVED_NAME_BYTES: usize = 200;

/// Used when nothing of a name is left.
const FALLBACK_NAME: &str = "file";

/// `name` as one path segment that every file system takes, at most `max_bytes` long (the limit has
/// to fit the fallback `file`).
///
/// Path separators, the characters Windows forbids in names, control characters and the characters
/// that change the direction text is shown in ("invoice\u{202e}fdp.exe" reads as a PDF) become `_`.
/// Dots and spaces go at both ends, so a file can't hide or climb out of its folder, and a name
/// Windows keeps for a device gets a `_` in front. The rules are the same on every system: a file
/// saved on one is often copied to another.
pub fn safe_file_name(name: &str, max_bytes: usize) -> String {
  let replaced: String = name
    .chars()
    .map(|character| if is_forbidden(character) { '_' } else { character })
    .collect();
  let cut = trim_ends(truncate_utf8(trim_ends(&replaced), max_bytes));
  if cut.is_empty() {
    return FALLBACK_NAME.to_owned();
  }
  if is_reserved_windows_name(cut) {
    let marked = format!("_{cut}");
    return trim_ends(truncate_utf8(&marked, max_bytes)).to_owned();
  }
  cut.to_owned()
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
    assert_eq!(safe_file_name("nul.abcdef", 8), "_nul.abc");
  }

  fn assert_safe(name: &str, expected: &str) {
    assert_eq!(safe_file_name(name, MAX_SAVED_NAME_BYTES), expected, "{name:?}");
  }
}
