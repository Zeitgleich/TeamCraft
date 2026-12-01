//! The search of the file lists (issue #2513): what the user types, matched against each file's
//! name, the day it was sent, who sent it and its kind. Shared by every client, so a word finds the
//! same files everywhere; [`crate::files_query`] runs it over all files of the list.
//!
//! Every word must match something (AND): `pdf november` lists November's PDFs. A word matches
//!
//! - the **name**, fuzzy ([`crate::fuzzy`]): partial words, word starts, extensions, typos;
//! - the **date** the file was sent, in the user's time zone: `2026-11`, `2026-11-30`, `30.11.`,
//!   `11/30`, a year, a month's name (`nov`), or the words for today and yesterday;
//! - the **sender**'s display name;
//! - the **kind**: the words for pictures, videos, audio and documents.
//!
//! Month names and the other words come from the client's translations ([`SearchWords`]), so they
//! follow the user's language. File names and the search text are secret: nothing here logs them.

use serde::{Deserialize, Serialize};

use crate::actions::FileInfo;
use crate::fuzzy::{FuzzyMatch, fuzzy_match, typo_match};
use crate::model::TimestampMs;
use crate::search::civil_from_days;

/// Characters of the search text that count; the rest is ignored (a paste can be anything).
pub const MAX_SEARCH_CHARS: usize = 200;
/// Words of the search text that count.
pub const MAX_SEARCH_WORDS: usize = 8;

const MS_PER_DAY: i64 = 86_400_000;
const MS_PER_MINUTE: i64 = 60_000;
/// The shortest start of a month's name or another word that counts for it (`nov`).
const MIN_WORD_PREFIX_CHARS: usize = 3;
/// A scattered name match may skip this many characters per typed one, so `nov` doesn't find any
/// long name that happens to hold an n, an o and a v.
const MAX_GAPS_PER_CHAR: u32 = 2;
/// Scores of matches that aren't the name: a name match ranks first, then date and kind, then sender.
const DATE_SCORE: u32 = 5;
const KIND_SCORE: u32 = 5;
const SENDER_SCORE: u32 = 10;
const YEARS: std::ops::RangeInclusive<i64> = 1970..=2200;

/// What the user typed into a file list's search field, with what the matching needs to know.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileSearch {
  pub text: String,
  /// Now, for "today" and "yesterday".
  pub now_ms: TimestampMs,
  /// The user's offset from UTC now, east positive: the day a file was sent is the local day.
  /// (A file sent across a daylight saving change can land an hour off; dates are days, so this
  /// matters only around midnight.)
  #[serde(default)]
  pub utc_offset_minutes: i16,
  #[serde(default)]
  pub words: SearchWords,
}

/// The words the search understands besides names, in the user's language: each a list of words
/// separated by spaces or commas (`"picture image photo"`), from the client's translations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchWords {
  pub today: String,
  pub yesterday: String,
  /// January first; each a list (`"november nov"`).
  pub months: Vec<String>,
  pub image: String,
  pub video: String,
  pub audio: String,
  pub document: String,
}

/// A search read into its words, ready to rank files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSearch {
  terms: Vec<Term>,
}

/// How a file matched a search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHit {
  /// Lower is better.
  pub score: u32,
  /// The parts of the name that matched, to highlight them.
  pub name_matches: Vec<CharRange>,
}

/// A part of a name, `start..end` in `char`s (Unicode scalar values, not bytes or UTF-16 units).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CharRange(pub u32, pub u32);

/// One word of the search, with everything it can stand for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Term {
  text: String,
  dates: Vec<DatePattern>,
  kinds: Vec<MediaKind>,
}

/// A day, a month or a year a file's date must fall on; unset parts match any.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DatePattern {
  maybe_year: Option<i64>,
  maybe_month: Option<i64>,
  maybe_day: Option<i64>,
}

/// What a file is, for the kind words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaKind {
  Image,
  Video,
  Audio,
  Document,
}

/// The local date a file was sent on.
type Date = (i64, i64, i64);

impl FileSearch {
  /// The search's words, or `None` when nothing is typed (the list keeps its order then).
  pub fn parse(&self) -> Option<ParsedSearch> {
    let text: String = self.text.chars().take(MAX_SEARCH_CHARS).collect();
    let today = self.local_date(self.now_ms);
    let yesterday = self.local_date(self.now_ms - MS_PER_DAY);
    let terms: Vec<Term> = text
      .split_whitespace()
      .take(MAX_SEARCH_WORDS)
      .map(|word| self.term(&word.to_lowercase(), today, yesterday))
      .collect();
    (!terms.is_empty()).then_some(ParsedSearch { terms })
  }

  fn term(&self, text: &str, today: Date, yesterday: Date) -> Term {
    let mut dates = parse_date(text);
    let words = &self.words;
    if names(&words.today, text) {
      dates.push(DatePattern::day(today));
    }
    if names(&words.yesterday, text) {
      dates.push(DatePattern::day(yesterday));
    }
    for (index, month) in words.months.iter().take(12).enumerate() {
      if names(month, text) {
        dates.push(DatePattern {
          maybe_month: Some(index as i64 + 1),
          ..DatePattern::default()
        });
      }
    }
    let kinds = [
      (&words.image, MediaKind::Image),
      (&words.video, MediaKind::Video),
      (&words.audio, MediaKind::Audio),
      (&words.document, MediaKind::Document),
    ]
    .into_iter()
    .filter(|(list, _)| names(list, text))
    .map(|(_, kind)| kind)
    .collect();
    Term {
      text: text.to_owned(),
      dates,
      kinds,
    }
  }

  fn local_date(&self, at: TimestampMs) -> Date {
    let local = at.saturating_add(i64::from(self.utc_offset_minutes) * MS_PER_MINUTE);
    civil_from_days(local.div_euclid(MS_PER_DAY))
  }
}

impl ParsedSearch {
  /// How well `file` matches, or `None` when a word matches nothing of it. `maybe_sender` is the
  /// display name of who sent it, when known.
  pub fn rank(&self, search: &FileSearch, file: &FileInfo, maybe_sender: Option<&str>) -> Option<FileHit> {
    let maybe_date = file.maybe_sent_at.map(|sent_at| search.local_date(sent_at));
    let kind = MediaKind::of(file);
    let mut score = 0_u32;
    let mut positions = Vec::new();
    for term in &self.terms {
      let maybe_name = name_match(&term.text, &file.file_name);
      let mut best = maybe_name.as_ref().map(|found| found.score);
      let mut consider = |candidate: u32| best = Some(best.map_or(candidate, |known| known.min(candidate)));
      if maybe_date.is_some_and(|date| term.dates.iter().any(|pattern| pattern.matches(date))) {
        consider(DATE_SCORE);
      }
      if term.kinds.contains(&kind) {
        consider(KIND_SCORE);
      }
      if let Some(sender) = maybe_sender
        && let Some(found) = fuzzy_match(&term.text, sender)
        && found.score <= 2
      {
        consider(SENDER_SCORE + found.score);
      }
      score = score.saturating_add(best?);
      if let Some(found) = maybe_name {
        positions.extend(found.positions);
      }
    }
    Some(FileHit {
      score,
      name_matches: ranges(positions),
    })
  }
}

impl DatePattern {
  fn day((year, month, day): Date) -> Self {
    Self {
      maybe_year: Some(year),
      maybe_month: Some(month),
      maybe_day: Some(day),
    }
  }

  fn matches(&self, (year, month, day): Date) -> bool {
    self.maybe_year.is_none_or(|wanted| wanted == year)
      && self.maybe_month.is_none_or(|wanted| wanted == month)
      && self.maybe_day.is_none_or(|wanted| wanted == day)
  }
}

impl MediaKind {
  fn of(file: &FileInfo) -> Self {
    let media_type = file.media_type.trim().to_ascii_lowercase();
    match media_type.split('/').next().unwrap_or_default() {
      "image" => Self::Image,
      "video" => Self::Video,
      "audio" => Self::Audio,
      _ => Self::Document,
    }
  }
}

/// The name's match of a word: in order, not scattered too thin, or with a typo.
fn name_match(term: &str, name: &str) -> Option<FuzzyMatch> {
  let max_score = 3 + MAX_GAPS_PER_CHAR * term.chars().count() as u32;
  fuzzy_match(term, name)
    .filter(|found| found.score <= max_score)
    .or_else(|| typo_match(term, name))
}

/// Whether `text` is one of the words of `list`, or the start of one (at least
/// [`MIN_WORD_PREFIX_CHARS`] long).
fn names(list: &str, text: &str) -> bool {
  list
    .split([' ', ','])
    .filter(|word| !word.is_empty())
    .map(str::to_lowercase)
    .any(|word| word == text || text.chars().count() >= MIN_WORD_PREFIX_CHARS && word.starts_with(text))
}

/// The dates a word can name: `2026`, `2026-11`, `2026-11-30`, `30.11.`, `30.11.2026`, `11.2026`,
/// `11/30` and `30/11` (either order that is a date), `11/30/2026`.
fn parse_date(text: &str) -> Vec<DatePattern> {
  let numbers = |separator: char| -> Option<Vec<i64>> {
    let parts: Vec<&str> = text.trim_end_matches(separator).split(separator).collect();
    let all_digits = parts
      .iter()
      .all(|part| !part.is_empty() && part.len() <= 4 && part.bytes().all(|byte| byte.is_ascii_digit()));
    all_digits.then(|| parts.iter().filter_map(|part| part.parse().ok()).collect())
  };
  let mut patterns = Vec::new();
  if text.contains('-')
    && let Some(parts) = numbers('-')
  {
    patterns.extend(match parts[..] {
      [year, month] => pattern(Some(year), month, None),
      [year, month, day] => pattern(Some(year), month, Some(day)),
      _ => None,
    });
  } else if text.contains('.')
    && let Some(parts) = numbers('.')
  {
    patterns.extend(match parts[..] {
      [month, year] if year >= 1000 => pattern(Some(year), month, None),
      [day, month] => pattern(None, month, Some(day)),
      [day, month, year] => pattern(Some(full_year(year)), month, Some(day)),
      _ => None,
    });
  } else if text.contains('/')
    && let Some(parts) = numbers('/')
  {
    let (first, second, maybe_year) = match parts[..] {
      [first, second] => (first, second, None),
      [first, second, year] => (first, second, Some(full_year(year))),
      _ => return patterns,
    };
    patterns.extend(pattern(maybe_year, first, Some(second)));
    patterns.extend(pattern(maybe_year, second, Some(first)));
  } else if text.len() == 4
    && let Ok(year) = text.parse::<i64>()
    && YEARS.contains(&year)
  {
    patterns.push(DatePattern {
      maybe_year: Some(year),
      ..DatePattern::default()
    });
  }
  patterns
}

/// A date pattern when its parts can be a date.
fn pattern(maybe_year: Option<i64>, month: i64, maybe_day: Option<i64>) -> Option<DatePattern> {
  let is_date = (1..=12).contains(&month)
    && maybe_day.is_none_or(|day| (1..=31).contains(&day))
    && maybe_year.is_none_or(|year| YEARS.contains(&year));
  is_date.then_some(DatePattern {
    maybe_year,
    maybe_month: Some(month),
    maybe_day,
  })
}

/// `26` as 2026; a four-digit year as it is.
fn full_year(year: i64) -> i64 {
  if year < 100 { 2000 + year } else { year }
}

/// Sorted, merged runs of the matched positions.
fn ranges(mut positions: Vec<usize>) -> Vec<CharRange> {
  positions.sort_unstable();
  positions.dedup();
  let mut ranges: Vec<CharRange> = Vec::new();
  for position in positions {
    let Ok(position) = u32::try_from(position) else {
      break;
    };
    match ranges.last_mut() {
      Some(last) if last.1 == position => last.1 += 1,
      _ => ranges.push(CharRange(position, position + 1)),
    }
  }
  ranges
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::actions::FileTransfer;
  use crate::model::id_from_raw;
  use crate::search::parse_date as iso_day;

  const PDF: &str = "application/pdf";
  const PNG: &str = "image/png";
  /// 2026-12-01 12:00 UTC.
  const NOW: TimestampMs = 1_796_126_400_000;

  mod names {
    use super::*;

    #[test]
    fn partial_words_typos_and_extensions_find_the_file() {
      let file = file("Rechnung_2026-11.pdf", PDF, "2026-11-30");
      for text in [
        "rechnug", "rehcnung", "rech", "pdf", ".pdf", "2026-11", "RECHNUNG",
      ] {
        assert!(rank(text, &file, None).is_some(), "{text}");
      }
      assert!(rank("angebot", &file, None).is_none());
    }

    #[test]
    fn the_matched_part_is_highlighted() {
      let file = file("Rechnung_2026-11.pdf", PDF, "2026-11-30");
      let hit = rank("rech pdf", &file, None).unwrap();
      assert_eq!(hit.name_matches, [CharRange(0, 4), CharRange(17, 20)]);
    }

    #[test]
    fn closer_matches_rank_first() {
      let exact = rank("budget", &file("budget.xlsx", PDF, "2026-11-30"), None).unwrap();
      let inside = rank("budget", &file("q4-budget.xlsx", PDF, "2026-11-30"), None).unwrap();
      let typo = rank("budegt", &file("budget.xlsx", PDF, "2026-11-30"), None).unwrap();
      assert!(exact.score < inside.score && inside.score < typo.score);
    }

    #[test]
    fn thinly_scattered_letters_do_not_match() {
      let file = file("naming-convention-overview.pdf", PDF, "2020-01-02");
      assert!(rank("nov", &file, None).is_none());
    }
  }

  mod dates {
    use super::*;

    #[test]
    fn iso_local_and_us_forms_find_the_day() {
      let file = file("scan.pdf", PDF, "2026-11-30");
      for text in [
        "2026",
        "2026-11",
        "2026-11-30",
        "30.11.",
        "30.11",
        "30.11.2026",
        "30.11.26",
        "11.2026",
        "11/30",
        "11/30/2026",
        "30/11",
      ] {
        assert!(rank(text, &file, None).is_some(), "{text}");
      }
      for text in ["2025", "2026-10", "29.11.", "11/29", "13.13."] {
        assert!(rank(text, &file, None).is_none(), "{text}");
      }
    }

    #[test]
    fn month_names_and_their_starts_find_the_month() {
      let file = file("scan.pdf", PDF, "2026-11-30");
      for text in ["november", "nov", "Nov"] {
        assert!(rank(text, &file, None).is_some(), "{text}");
      }
      assert!(rank("no", &file, None).is_none());
      assert!(rank("oct", &file, None).is_none());
    }

    #[test]
    fn today_and_yesterday_follow_the_clock_and_the_time_zone() {
      let today = file("a.pdf", PDF, "2026-12-01");
      let yesterday = file("b.pdf", PDF, "2026-11-30");
      assert!(rank("today", &today, None).is_some());
      assert!(rank("today", &yesterday, None).is_none());
      assert!(rank("yesterday", &yesterday, None).is_some());
      // 23:30 UTC on Nov 30 is already Dec 1 in Berlin.
      let mut late = file("c.pdf", PDF, "2026-11-30");
      late.maybe_sent_at = iso_day("2026-11-30").map(|midnight| midnight + 23 * 3_600_000 + 30 * 60_000);
      let berlin = FileSearch {
        utc_offset_minutes: 60,
        ..search("today")
      };
      let parsed = berlin.parse().unwrap();
      assert!(parsed.rank(&berlin, &late, None).is_some());
      assert!(rank("today", &late, None).is_none());
    }

    #[test]
    fn a_file_without_a_date_matches_no_date() {
      let mut file = file("scan.pdf", PDF, "2026-11-30");
      file.maybe_sent_at = None;
      assert!(rank("2026-11", &file, None).is_none());
    }
  }

  mod senders_and_kinds {
    use super::*;

    #[test]
    fn the_sender_name_finds_their_files() {
      let file = file("scan.pdf", PDF, "2026-11-30");
      assert!(rank("ada", &file, Some("Ada Lovelace")).is_some());
      assert!(rank("lovelace", &file, Some("Ada Lovelace")).is_some());
      assert!(rank("ada", &file, None).is_none());
    }

    #[test]
    fn kind_words_find_the_kind() {
      let picture = file("IMG_0001.png", PNG, "2026-11-30");
      let document = file("scan.pdf", PDF, "2026-11-30");
      assert!(rank("photo", &picture, None).is_some());
      assert!(rank("photo", &document, None).is_none());
      assert!(rank("doc", &document, None).is_some());
    }
  }

  mod combined {
    use super::*;

    #[test]
    fn every_word_must_match() {
      let november_pdf = file("scan.pdf", PDF, "2026-11-30");
      let october_pdf = file("scan.pdf", PDF, "2026-10-30");
      let november_png = file("scan.png", PNG, "2026-11-30");
      assert!(rank("pdf november", &november_pdf, None).is_some());
      assert!(rank("pdf november", &october_pdf, None).is_none());
      assert!(rank("pdf november", &november_png, None).is_none());
      assert!(rank("nov 2026 ada", &november_pdf, Some("Ada")).is_some());
    }

    #[test]
    fn empty_and_blank_text_is_no_search() {
      assert_eq!(search("").parse(), None);
      assert_eq!(search(" \t\n ").parse(), None);
    }

    #[test]
    fn huge_text_is_cut_and_stays_cheap() {
      let text = "x".repeat(1_000_000);
      let parsed = search(&text).parse().unwrap();
      assert_eq!(parsed.terms.len(), 1);
      assert_eq!(parsed.terms[0].text.len(), MAX_SEARCH_CHARS);
      let many = "a ".repeat(10_000);
      assert_eq!(search(&many).parse().unwrap().terms.len(), MAX_SEARCH_WORDS);
      let file = file(&"y".repeat(5_000), PDF, "2026-11-30");
      assert!(rank(&text, &file, None).is_none());
    }
  }

  fn rank(text: &str, file: &FileInfo, maybe_sender: Option<&str>) -> Option<FileHit> {
    let search = search(text);
    search.parse()?.rank(&search, file, maybe_sender)
  }

  fn search(text: &str) -> FileSearch {
    let months = [
      "january jan",
      "february feb",
      "march mar",
      "april apr",
      "may",
      "june jun",
      "july jul",
      "august aug",
      "september sep sept",
      "october oct",
      "november nov",
      "december dec",
    ];
    FileSearch {
      text: text.to_owned(),
      now_ms: NOW,
      utc_offset_minutes: 0,
      words: SearchWords {
        today: "today".into(),
        yesterday: "yesterday".into(),
        months: months.into_iter().map(str::to_owned).collect(),
        image: "image picture photo".into(),
        video: "video movie".into(),
        audio: "audio voice".into(),
        document: "document".into(),
      },
    }
  }

  fn file(name: &str, media_type: &str, day: &str) -> FileInfo {
    FileInfo {
      conversation: id_from_raw(7),
      message: id_from_raw(1),
      file_id: "1".into(),
      file_name: name.into(),
      media_type: media_type.into(),
      size_bytes: 1,
      maybe_thumbnail_png: None,
      transfer: FileTransfer::Remote,
      maybe_sender: None,
      maybe_sent_at: iso_day(day).map(|midnight| midnight + 10 * 3_600_000),
      maybe_imported_author: None,
      maybe_dimensions: None,
      maybe_duration_ms: None,
      maybe_waveform: None,
      maybe_content_sha256: None,
      maybe_motion: None,
    }
  }
}
