//! When an entry is, as mails write it: "Friday, 4 December 2026, 03:00–03:30 (Europe/Berlin)",
//! "Freitag, 4. Dezember 2026, ganztägig" and their forms over several days. One fixed pattern per
//! language from the mail texts, in the zone the entry is shown in; 24-hour times. Meeting
//! invitations and e-mail reminders use it alike.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::TimeZone;

use super::mail_texts::MailTexts;

/// When an entry is, in the zone it is shown in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailSpan {
  /// Whole days, the last one included.
  AllDay { first: Date, last: Date },
  Timed {
    start: DateTime,
    end: DateTime,
    zone_name: String,
  },
}

impl MailSpan {
  /// A timed entry from `starts_at` to `ends_at` (never before the start) in `zone`.
  pub fn timed(starts_at: Timestamp, ends_at: Timestamp, zone: &TimeZone) -> Self {
    Self::Timed {
      start: zone.to_datetime(starts_at),
      end: zone.to_datetime(ends_at.max(starts_at)),
      zone_name: zone_name(zone),
    }
  }

  /// Whole days from the day of `starts_at` up to the day before `ends_at` (the start of the day
  /// after the last one), at least one day.
  pub fn all_day(starts_at: Timestamp, ends_at: Timestamp, zone: &TimeZone) -> Self {
    let first = zone.to_datetime(starts_at).date();
    let last_instant = ends_at
      .checked_sub(jiff::SignedDuration::from_millis(1))
      .unwrap_or(ends_at)
      .max(starts_at);
    Self::AllDay {
      first,
      last: zone.to_datetime(last_instant).date(),
    }
  }

  /// "Friday, 4 December 2026, 03:00–03:30 (Europe/Berlin)" and its forms.
  pub fn when(&self, texts: &MailTexts) -> String {
    match self {
      Self::AllDay { first, last } if first == last => {
        texts.format("mail-when-all-day", &[("date", &date(texts, *first))])
      },
      Self::AllDay { first, last } => texts.format(
        "mail-when-all-days",
        &[("from", &date(texts, *first)), ("until", &date(texts, *last))],
      ),
      Self::Timed {
        start,
        end,
        zone_name,
      } => {
        let when = if start.date() == end.date() {
          texts.format(
            "mail-when-same-day",
            &[
              ("date", &date(texts, start.date())),
              ("from", &time(start)),
              ("until", &time(end)),
            ],
          )
        } else {
          texts.format(
            "mail-when-days",
            &[
              ("from", &date_time(texts, start)),
              ("until", &date_time(texts, end)),
            ],
          )
        };
        texts.format("mail-when-zone", &[("when", &when), ("zone", zone_name)])
      },
    }
  }
}

/// One instant with its zone: "Friday, 4 December 2026, 03:00 (Europe/Berlin)".
pub fn instant_in_zone(texts: &MailTexts, at: Timestamp, zone: &TimeZone) -> String {
  texts.format(
    "mail-when-zone",
    &[
      ("when", &date_time(texts, &zone.to_datetime(at))),
      ("zone", &zone_name(zone)),
    ],
  )
}

/// "Friday, 4 December 2026, 03:00".
pub fn date_time(texts: &MailTexts, at: &DateTime) -> String {
  texts.format(
    "mail-date-time",
    &[("date", &date(texts, at.date())), ("time", &time(at))],
  )
}

/// "Friday, 4 December 2026": the names from the texts, the pattern too.
pub fn date(texts: &MailTexts, date: Date) -> String {
  texts.format(
    "mail-date",
    &[
      ("weekday", &texts.get(weekday_key(date.weekday()))),
      ("day", &date.day().to_string()),
      ("month", &texts.get(month_key(date.month()))),
      ("year", &date.year().to_string()),
    ],
  )
}

/// 24-hour time, "09:05".
pub fn time(at: &DateTime) -> String {
  format!("{:02}:{:02}", at.hour(), at.minute())
}

fn zone_name(zone: &TimeZone) -> String {
  zone.iana_name().unwrap_or("UTC").to_owned()
}

fn weekday_key(weekday: Weekday) -> &'static str {
  match weekday {
    Weekday::Monday => "weekday-monday",
    Weekday::Tuesday => "weekday-tuesday",
    Weekday::Wednesday => "weekday-wednesday",
    Weekday::Thursday => "weekday-thursday",
    Weekday::Friday => "weekday-friday",
    Weekday::Saturday => "weekday-saturday",
    Weekday::Sunday => "weekday-sunday",
  }
}

fn month_key(month: i8) -> &'static str {
  match month {
    1 => "month-january",
    2 => "month-february",
    3 => "month-march",
    4 => "month-april",
    5 => "month-may",
    6 => "month-june",
    7 => "month-july",
    8 => "month-august",
    9 => "month-september",
    10 => "month-october",
    11 => "month-november",
    _ => "month-december",
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::MailLanguage;

  use super::*;
  use crate::calendar::time::named;

  #[test]
  fn a_timed_entry_names_day_times_and_zone_in_each_language() {
    let berlin = named("Europe/Berlin").unwrap();
    let span = MailSpan::timed(at("2026-12-04T02:00:00Z"), at("2026-12-04T02:30:00Z"), &berlin);
    assert_eq!(
      span.when(&MailTexts::new(&MailLanguage::De)),
      "Freitag, 4. Dezember 2026, 03:00–03:30 (Europe/Berlin)"
    );
    assert_eq!(
      span.when(&MailTexts::new(&MailLanguage::En)),
      "Friday, 4 December 2026, 03:00–03:30 (Europe/Berlin)"
    );
  }

  #[test]
  fn an_entry_over_midnight_names_both_days() {
    let span = MailSpan::timed(
      at("2026-12-03T22:00:00Z"),
      at("2026-12-04T01:00:00Z"),
      &TimeZone::UTC,
    );
    assert_eq!(
      span.when(&MailTexts::new(&MailLanguage::En)),
      "Thursday, 3 December 2026, 22:00 – Friday, 4 December 2026, 01:00 (UTC)"
    );
  }

  #[test]
  fn all_day_entries_name_their_days() {
    let berlin = named("Europe/Berlin").unwrap();
    // Midnight to midnight in Berlin.
    let one = MailSpan::all_day(at("2026-12-02T23:00:00Z"), at("2026-12-03T23:00:00Z"), &berlin);
    assert_eq!(
      one.when(&MailTexts::new(&MailLanguage::En)),
      "Thursday, 3 December 2026, all day"
    );
    let three = MailSpan::all_day(at("2026-12-02T23:00:00Z"), at("2026-12-05T23:00:00Z"), &berlin);
    assert_eq!(
      three.when(&MailTexts::new(&MailLanguage::De)),
      "Donnerstag, 3. Dezember 2026 – Samstag, 5. Dezember 2026, ganztägig"
    );
  }

  #[test]
  fn one_instant_carries_its_zone() {
    let tokyo = named("Asia/Tokyo").unwrap();
    assert_eq!(
      instant_in_zone(
        &MailTexts::new(&MailLanguage::En),
        at("2026-12-04T00:05:00Z"),
        &tokyo
      ),
      "Friday, 4 December 2026, 09:05 (Asia/Tokyo)"
    );
  }

  fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
  }
}
