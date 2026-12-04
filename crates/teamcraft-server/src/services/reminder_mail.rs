//! The text of an e-mail reminder (docs/calendar.md §8.2): subject, plain body and HTML body in the
//! user's language, from what the device registered. Dates and times are shown in the registration's
//! time zone with one fixed pattern per language; the words come from `i18n/*.ftl`.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::TimeZone;
use teamcraft_client_api::calendar::mail_html::{
  DOCUMENT_END, document_start, escape_html, link, link_color,
};
use teamcraft_ops::texts::{TextArg, TextSources, Texts};
use teamcraft_proto::{EmailReminderContent, ReminderMailLanguage};

use crate::time_zone::named;

/// The server's own mail texts.
pub const SOURCES: TextSources = TextSources {
  en: include_str!("../../i18n/en.ftl"),
  de: include_str!("../../i18n/de.ftl"),
};

/// One reminder mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderMail {
  pub subject: String,
  pub text: String,
  pub html: String,
}

/// Where a mail is from: the recipient's brand.
#[derive(Debug, Clone, Copy)]
pub struct MailBrand<'a> {
  pub name: &'a str,
  pub maybe_link_color: Option<&'a str>,
}

/// The lines of the mail's entry block, label and value.
struct Line {
  label: String,
  value: String,
  is_link: bool,
}

/// Writes the mail for `content`.
pub fn compose(content: &EmailReminderContent, brand: MailBrand<'_>) -> ReminderMail {
  let language = language_code(&content.language);
  let texts = Texts::for_language(language, &SOURCES);
  let zone = named(&content.time_zone).unwrap_or(TimeZone::UTC);
  let title = if content.title.trim().is_empty() {
    texts.get("reminder-untitled")
  } else {
    content.title.clone()
  };
  let span = Span::of(content, &zone);
  let subject = subject(&texts, &title, &span);
  let lines = lines(&texts, content, &span);
  let footer = texts.format("reminder-footer", &[("brand", TextArg::Text(brand.name))]);
  ReminderMail {
    subject,
    text: plain_body(&title, &lines, &footer),
    html: html_body(language, &title, &lines, &footer, brand),
  }
}

fn language_code(language: &ReminderMailLanguage) -> &'static str {
  match language {
    ReminderMailLanguage::De => "de",
    _ => "en",
  }
}

/// When the entry is, in the zone it is shown in.
enum Span {
  /// Whole days, the last one included.
  AllDay { first: Date, last: Date },
  Timed {
    start: DateTime,
    end: DateTime,
    zone_name: String,
  },
}

impl Span {
  fn of(content: &EmailReminderContent, zone: &TimeZone) -> Self {
    let start = zone.to_datetime(instant(content.starts_at.0));
    let end = zone.to_datetime(instant(content.ends_at.0.max(content.starts_at.0)));
    if content.is_all_day {
      // The end is the start of the day after the last one.
      let last_millis = (content.ends_at.0 - 1).max(content.starts_at.0);
      let last = zone.to_datetime(instant(last_millis)).date();
      return Self::AllDay {
        first: start.date(),
        last,
      };
    }
    Self::Timed {
      start,
      end,
      zone_name: zone.iana_name().unwrap_or("UTC").to_owned(),
    }
  }
}

fn instant(millis: i64) -> Timestamp {
  Timestamp::from_millisecond(millis).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn subject(texts: &Texts, title: &str, span: &Span) -> String {
  match span {
    Span::AllDay { first, .. } => texts.format(
      "reminder-subject-all-day",
      &[
        ("title", TextArg::Text(title)),
        ("date", TextArg::Text(&date(texts, *first))),
      ],
    ),
    Span::Timed { start, .. } => texts.format(
      "reminder-subject-timed",
      &[
        ("title", TextArg::Text(title)),
        ("time", TextArg::Text(&time(start))),
        ("date", TextArg::Text(&date(texts, start.date()))),
      ],
    ),
  }
}

fn lines(texts: &Texts, content: &EmailReminderContent, span: &Span) -> Vec<Line> {
  let mut lines = vec![Line {
    label: texts.get("reminder-label-when"),
    value: when(texts, span),
    is_link: false,
  }];
  if let Some(location) = content
    .maybe_location
    .as_deref()
    .filter(|text| !text.trim().is_empty())
  {
    lines.push(Line {
      label: texts.get("reminder-label-where"),
      value: location.to_owned(),
      is_link: false,
    });
  }
  if !content.calendar_name.trim().is_empty() {
    lines.push(Line {
      label: texts.get("reminder-label-calendar"),
      value: content.calendar_name.clone(),
      is_link: false,
    });
  }
  if let Some(url) = content.maybe_join_url.as_deref() {
    lines.push(Line {
      label: texts.get("reminder-label-join"),
      value: url.to_owned(),
      is_link: true,
    });
  }
  lines
}

/// "Thursday, 3 December 2026, 10:00–11:00 (Europe/Berlin)" and its forms.
fn when(texts: &Texts, span: &Span) -> String {
  match span {
    Span::AllDay { first, last } if first == last => texts.format(
      "reminder-when-all-day",
      &[("date", TextArg::Text(&date(texts, *first)))],
    ),
    Span::AllDay { first, last } => texts.format(
      "reminder-when-all-days",
      &[
        ("from", TextArg::Text(&date(texts, *first))),
        ("until", TextArg::Text(&date(texts, *last))),
      ],
    ),
    Span::Timed {
      start,
      end,
      zone_name,
    } => {
      let when = if start.date() == end.date() {
        texts.format(
          "reminder-when-same-day",
          &[
            ("date", TextArg::Text(&date(texts, start.date()))),
            ("from", TextArg::Text(&time(start))),
            ("until", TextArg::Text(&time(end))),
          ],
        )
      } else {
        texts.format(
          "reminder-when-days",
          &[
            ("from", TextArg::Text(&date_time(texts, start))),
            ("until", TextArg::Text(&date_time(texts, end))),
          ],
        )
      };
      texts.format(
        "reminder-when-zone",
        &[("when", TextArg::Text(&when)), ("zone", TextArg::Text(zone_name))],
      )
    },
  }
}

fn date_time(texts: &Texts, at: &DateTime) -> String {
  texts.format(
    "reminder-date-time",
    &[
      ("date", TextArg::Text(&date(texts, at.date()))),
      ("time", TextArg::Text(&time(at))),
    ],
  )
}

/// "Thursday, 3 December 2026": the names from the texts, the pattern too.
fn date(texts: &Texts, date: Date) -> String {
  texts.format(
    "reminder-date",
    &[
      ("weekday", TextArg::Text(&texts.get(weekday_key(date.weekday())))),
      ("day", TextArg::Text(&date.day().to_string())),
      ("month", TextArg::Text(&texts.get(month_key(date.month())))),
      ("year", TextArg::Text(&date.year().to_string())),
    ],
  )
}

/// 24-hour time, "09:05".
fn time(at: &DateTime) -> String {
  format!("{:02}:{:02}", at.hour(), at.minute())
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

fn plain_body(title: &str, lines: &[Line], footer: &str) -> String {
  let mut out = format!("{title}\n\n");
  for line in lines {
    out.push_str(&format!("{}: {}\n", line.label, line.value));
  }
  out.push_str(&format!("\n-- \n{footer}\n"));
  out
}

fn html_body(language: &str, title: &str, lines: &[Line], footer: &str, brand: MailBrand<'_>) -> String {
  let color = link_color(brand.maybe_link_color);
  let mut out = document_start(language);
  out.push_str(&format!(
    "<div style=\"margin-bottom:16px\"><b style=\"font-size:20px\">{}</b></div>\n<table role=\"presentation\" style=\"border-collapse:collapse\">\n",
    escape_html(title)
  ));
  for line in lines {
    let value = if line.is_link {
      link(&line.value, &line.value, color, "font-weight:600")
    } else {
      escape_html(&line.value)
    };
    out.push_str(&format!(
      "<tr><td style=\"padding:2px 16px 2px 0;color:#6b6b6b;vertical-align:top\">{}</td><td style=\"padding:2px 0\">{value}</td></tr>\n",
      escape_html(&line.label)
    ));
  }
  out.push_str("</table>\n<hr style=\"border:0;border-top:1px solid #d0d0d0;margin:16px 0\">\n");
  out.push_str(&format!(
    "<div style=\"color:#6b6b6b;font-size:13px\">{}</div>\n{DOCUMENT_END}",
    escape_html(footer)
  ));
  out
}

#[cfg(test)]
mod tests {
  use teamcraft_ops::texts::{message_ids, parses};
  use teamcraft_proto::UnixMillis;

  use super::*;

  /// Thursday, 3 December 2026, 10:00 in Berlin (09:00 UTC).
  const START_MS: i64 = 1_796_288_400_000;
  const HOUR_MS: i64 = 3_600_000;
  const BRAND: MailBrand<'static> = MailBrand {
    name: "Example Chat",
    maybe_link_color: Some("#123456"),
  };

  #[test]
  fn both_languages_have_the_same_messages_and_parse() {
    assert!(parses(SOURCES.en) && parses(SOURCES.de));
    assert_eq!(message_ids(SOURCES.en), message_ids(SOURCES.de));
    assert!(message_ids(SOURCES.en).len() > 30);
  }

  #[test]
  fn english_names_date_time_and_zone() {
    let mail = compose(&content(ReminderMailLanguage::En), BRAND);
    assert_eq!(
      mail.subject,
      "Reminder: Planning at 10:00 on Thursday, 3 December 2026"
    );
    assert!(
      mail
        .text
        .contains("When: Thursday, 3 December 2026, 10:00–11:00 (Europe/Berlin)\n"),
      "{}",
      mail.text
    );
    assert!(mail.text.contains("Where: Room 4\n"));
    assert!(mail.text.contains("Calendar: Team\n"));
    assert!(mail.text.contains("Join: https://chat.example.com/meeting/abc\n"));
    assert!(
      mail
        .text
        .ends_with("You get this e-mail because you set an e-mail reminder in Example Chat.\n")
    );
  }

  #[test]
  fn german_uses_its_own_pattern_and_names() {
    let mail = compose(&content(ReminderMailLanguage::De), BRAND);
    assert_eq!(
      mail.subject,
      "Erinnerung: Planning um 10:00 am Donnerstag, 3. Dezember 2026"
    );
    assert!(
      mail
        .text
        .contains("Wann: Donnerstag, 3. Dezember 2026, 10:00–11:00 (Europe/Berlin)\n")
    );
    assert!(mail.text.contains("Wo: Room 4\n"));
    assert!(mail.text.contains("Du bekommst diese E-Mail"));
  }

  #[test]
  fn all_day_entries_name_their_days() {
    let mut one_day = content(ReminderMailLanguage::En);
    one_day.is_all_day = true;
    // Midnight to midnight in Berlin.
    one_day.starts_at = UnixMillis(START_MS - 10 * HOUR_MS);
    one_day.ends_at = UnixMillis(START_MS + 14 * HOUR_MS);
    let mail = compose(&one_day, BRAND);
    assert_eq!(mail.subject, "Reminder: Planning on Thursday, 3 December 2026");
    assert!(mail.text.contains("When: Thursday, 3 December 2026, all day\n"));
    let mut three_days = one_day.clone();
    three_days.ends_at = UnixMillis(START_MS + 62 * HOUR_MS);
    three_days.language = ReminderMailLanguage::De;
    let mail = compose(&three_days, BRAND);
    assert!(
      mail
        .text
        .contains("Wann: Donnerstag, 3. Dezember 2026 – Samstag, 5. Dezember 2026, ganztägig\n"),
      "{}",
      mail.text
    );
  }

  #[test]
  fn an_entry_over_midnight_names_both_days_and_missing_parts_are_left_out() {
    let mut late = content(ReminderMailLanguage::En);
    late.ends_at = UnixMillis(START_MS + 15 * HOUR_MS);
    late.maybe_location = None;
    late.calendar_name = String::new();
    late.maybe_join_url = None;
    late.title = "  ".into();
    let mail = compose(&late, BRAND);
    assert!(mail.subject.starts_with("Reminder: (No title) at 10:00"));
    assert!(
      mail.text.contains(
        "When: Thursday, 3 December 2026, 10:00 – Friday, 4 December 2026, 01:00 (Europe/Berlin)\n"
      )
    );
    assert!(
      !mail.text.contains("Where:") && !mail.text.contains("Calendar:") && !mail.text.contains("Join:")
    );
  }

  #[test]
  fn the_html_body_escapes_what_people_wrote_and_links_only_web_addresses() {
    let mut hostile = content(ReminderMailLanguage::En);
    hostile.title = "<script>alert(1)</script>".into();
    hostile.maybe_location = Some("\"><img src=x>".into());
    hostile.maybe_join_url = Some("javascript:alert(1)".into());
    let mail = compose(&hostile, BRAND);
    assert!(!mail.html.contains("<script>") && !mail.html.contains("<img"));
    assert!(mail.html.contains("&lt;script&gt;"));
    assert!(!mail.html.contains("href=\"javascript"));
    let mail = compose(&content(ReminderMailLanguage::En), BRAND);
    assert!(mail.html.contains("<html lang=\"en\">"));
    assert!(
      mail
        .html
        .contains("href=\"https://chat.example.com/meeting/abc\" style=\"color:#123456;")
    );
  }

  #[test]
  fn an_unknown_zone_or_language_falls_back_to_utc_and_english() {
    let mut odd = content(ReminderMailLanguage::Unknown("fr".into()));
    odd.time_zone = "Mars/Olympus".into();
    let mail = compose(&odd, BRAND);
    assert!(
      mail
        .text
        .contains("When: Thursday, 3 December 2026, 09:00–10:00 (UTC)\n")
    );
  }

  fn content(language: ReminderMailLanguage) -> EmailReminderContent {
    EmailReminderContent {
      title: "Planning".into(),
      starts_at: UnixMillis(START_MS),
      ends_at: UnixMillis(START_MS + HOUR_MS),
      is_all_day: false,
      time_zone: "Europe/Berlin".into(),
      maybe_location: Some("Room 4".into()),
      calendar_name: "Team".into(),
      maybe_join_url: Some("https://chat.example.com/meeting/abc".into()),
      language,
    }
  }
}
