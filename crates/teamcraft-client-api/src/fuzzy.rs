//! Fuzzy matching of a typed word against a name: the quick switcher's people, channels and spaces
//! (#1536) and the Files search (#2513) rank with the same rule, so every list finds alike.
//!
//! [`fuzzy_match`] finds the needle's characters in order (`egr` finds "engineering");
//! [`typo_match`] forgives a slip of the keyboard in a word (`rehcnung` finds "Rechnung").

/// Needles longer than this are cut: a typo match compares every word of the name with it.
const MAX_NEEDLE_CHARS: usize = 64;
/// The shortest needle a typo match is tried for: shorter words match too much with one slip.
const MIN_TYPO_CHARS: usize = 4;
/// From this length on, two slips are forgiven instead of one.
const TWO_TYPOS_CHARS: usize = 8;
/// A typo match ranks after every in-order match.
const TYPO_SCORE: u32 = 1_000;

/// How well a needle matched a name, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
  /// Lower is better: 0 a prefix, 1 a substring, 2 word starts, more a scattered or mistyped match.
  pub score: u32,
  /// The matched characters of the name, as indices of its `char`s, ascending.
  pub positions: Vec<usize>,
}

/// How well `needle` matches `name`; lower is better, `None` is no match.
///
/// Every character of the needle must appear in order (`egr` finds "engineering"). A prefix beats a
/// substring, a substring beats a match at word starts, which beats a scattered match.
pub fn fuzzy_score(needle: &str, name: &str) -> Option<u32> {
  fuzzy_match(needle, name).map(|found| found.score)
}

/// [`fuzzy_score`] with the matched characters, to highlight them.
pub fn fuzzy_match(needle: &str, name: &str) -> Option<FuzzyMatch> {
  let needle = lower_chars(needle.trim());
  let name = name_chars(name);
  if needle.is_empty() {
    return Some(FuzzyMatch {
      score: 0,
      positions: Vec::new(),
    });
  }
  if name.starts_with(&needle) {
    return Some(run(0, 0, needle.len()));
  }
  if let Some(start) = name
    .windows(needle.len())
    .position(|window| window == needle.as_slice())
  {
    return Some(run(1, start, needle.len()));
  }
  let mut positions = Vec::with_capacity(needle.len());
  let mut position = 0;
  let mut gaps = 0_u32;
  let mut all_at_word_starts = true;
  for wanted in needle {
    let found = name.get(position..)?.iter().position(|c| *c == wanted)? + position;
    gaps = gaps.saturating_add(u32::try_from(found - position).unwrap_or(u32::MAX));
    all_at_word_starts &= is_word_start(&name, found);
    positions.push(found);
    position = found + 1;
  }
  let score = if all_at_word_starts {
    2
  } else {
    gaps.saturating_add(3)
  };
  Some(FuzzyMatch { score, positions })
}

/// A word of `name` (or its start) that `needle` hits with a slip: one wrong, missing, extra or
/// swapped character, two for long needles. Ranks after every [`fuzzy_match`].
pub fn typo_match(needle: &str, name: &str) -> Option<FuzzyMatch> {
  let needle = lower_chars(needle.trim());
  if needle.len() < MIN_TYPO_CHARS {
    return None;
  }
  let max_typos = if needle.len() >= TWO_TYPOS_CHARS { 2 } else { 1 };
  let name = name_chars(name);
  let mut best: Option<(usize, usize, usize)> = None;
  for (start, end) in words(&name) {
    let word = &name[start..end];
    let shortest = needle.len().saturating_sub(max_typos).max(1);
    let longest = (needle.len() + max_typos).min(word.len());
    for length in shortest..=longest {
      let distance = typo_distance(&needle, &word[..length]);
      if distance <= max_typos && best.is_none_or(|(least, _, _)| distance < least) {
        best = Some((distance, start, length));
      }
    }
  }
  let (distance, start, length) = best?;
  Some(run(TYPO_SCORE + distance as u32, start, length))
}

/// The edit distance of `left` and `right`, counting a swap of neighbours as one edit (optimal
/// string alignment). Both are short: needles are cut at [`MAX_NEEDLE_CHARS`].
fn typo_distance(left: &[char], right: &[char]) -> usize {
  let width = right.len() + 1;
  let mut rows = vec![0_usize; (left.len() + 1) * width];
  let at = |row: usize, column: usize| row * width + column;
  for row in 0..=left.len() {
    rows[at(row, 0)] = row;
  }
  for column in 0..=right.len() {
    rows[at(0, column)] = column;
  }
  for row in 1..=left.len() {
    for column in 1..=right.len() {
      let cost = usize::from(left[row - 1] != right[column - 1]);
      let mut best = (rows[at(row - 1, column)] + 1)
        .min(rows[at(row, column - 1)] + 1)
        .min(rows[at(row - 1, column - 1)] + cost);
      if row > 1 && column > 1 && left[row - 1] == right[column - 2] && left[row - 2] == right[column - 1] {
        best = best.min(rows[at(row - 2, column - 2)] + 1);
      }
      rows[at(row, column)] = best;
    }
  }
  rows[at(left.len(), right.len())]
}

fn run(score: u32, start: usize, length: usize) -> FuzzyMatch {
  FuzzyMatch {
    score,
    positions: (start..start + length).collect(),
  }
}

/// The needle in lower case, cut at [`MAX_NEEDLE_CHARS`].
fn lower_chars(text: &str) -> Vec<char> {
  text
    .chars()
    .flat_map(char::to_lowercase)
    .take(MAX_NEEDLE_CHARS)
    .collect()
}

/// The name in lower case, one `char` per `char` of the name, so positions point into the name.
fn name_chars(name: &str) -> Vec<char> {
  name
    .chars()
    .map(|c| c.to_lowercase().next().unwrap_or(c))
    .collect()
}

/// The runs of letters and digits of `name`, as `start..end` char indices.
fn words(name: &[char]) -> Vec<(usize, usize)> {
  let mut words = Vec::new();
  let mut maybe_start = None;
  for (index, c) in name.iter().enumerate() {
    match (c.is_alphanumeric(), maybe_start) {
      (true, None) => maybe_start = Some(index),
      (false, Some(start)) => {
        words.push((start, index));
        maybe_start = None;
      },
      _ => {},
    }
  }
  if let Some(start) = maybe_start {
    words.push((start, name.len()));
  }
  words
}

fn is_word_start(name: &[char], index: usize) -> bool {
  index == 0 || !name[index - 1].is_alphanumeric()
}

#[cfg(test)]
mod tests {
  use super::*;

  mod in_order {
    use super::*;

    #[test]
    fn prefix_beats_substring_beats_word_starts_beats_scattered() {
      assert_eq!(fuzzy_score("eng", "engineering"), Some(0));
      assert_eq!(fuzzy_score("neer", "engineering"), Some(1));
      assert_eq!(fuzzy_score("tb", "Taylor Brooks"), Some(2));
      let scattered = fuzzy_score("egr", "engineering").unwrap_or(0);
      assert!(scattered > 2, "{scattered}");
    }

    #[test]
    fn closer_letters_score_better() {
      let close = fuzzy_score("gnl", "general");
      let far = fuzzy_score("gnl", "gxnxxxxxxxl");
      assert!(close < far, "{close:?} {far:?}");
    }

    #[test]
    fn missing_letters_do_not_match() {
      assert_eq!(fuzzy_score("xyz", "engineering"), None);
      assert_eq!(fuzzy_score("gne", "eng"), None);
    }

    #[test]
    fn positions_point_at_the_matched_characters() {
      assert_eq!(
        fuzzy_match("NUNG", "Rechnung.pdf").unwrap().positions,
        [4, 5, 6, 7]
      );
      assert_eq!(fuzzy_match("tb", "Taylor Brooks").unwrap().positions, [0, 7]);
      // Characters before the match that change length in lower case don't shift the positions.
      assert_eq!(fuzzy_match("x", "İx").unwrap().positions, [1]);
    }

    #[test]
    fn an_empty_needle_matches_everything() {
      assert_eq!(fuzzy_score("  ", "anything"), Some(0));
      assert_eq!(fuzzy_score("ENG", "engineering"), Some(0));
    }
  }

  mod typos {
    use super::*;

    #[test]
    fn one_slip_in_a_word_is_forgiven() {
      // Swapped, wrong, missing and extra letters.
      for needle in ["rehcnung", "rechmung", "rechnng", "rechnuung"] {
        let found = typo_match(needle, "Rechnung_2026-11.pdf").unwrap_or_else(|| panic!("{needle}"));
        assert_eq!(found.score, TYPO_SCORE + 1, "{needle}");
        assert_eq!(found.positions.first(), Some(&0));
      }
    }

    #[test]
    fn the_start_of_a_word_counts() {
      assert!(typo_match("angbot", "Angebot Kunde.docx").is_some());
      assert!(typo_match("protokol", "Meeting-Protokoll final.pdf").is_some());
    }

    #[test]
    fn short_needles_and_far_words_do_not_match() {
      assert_eq!(typo_match("pfd", "a.pdf"), None);
      assert_eq!(typo_match("budget", "Rechnung.pdf"), None);
    }

    #[test]
    fn long_needles_forgive_two_slips() {
      assert!(typo_match("praesentaiton", "Praesentation.key").is_some());
      assert!(typo_match("prasentaiton", "Praesentation.key").is_some());
      assert_eq!(typo_match("prsntaiton", "Praesentation.key"), None);
    }

    #[test]
    fn huge_input_stays_bounded() {
      let needle = "a".repeat(10_000);
      let name = "a".repeat(10_000);
      assert!(typo_match(&needle, &name).is_some());
      assert!(fuzzy_match(&needle, &name).is_some());
    }
  }
}
