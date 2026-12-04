//! The text of an e-mail reminder (docs/calendar.md §8.2): subject, plain body and HTML body in the
//! user's language, from what the device registered. Dates and times are shown in the registration's
//! time zone with the mail texts' pattern (`teamcraft_client_api::calendar::mail_when`, which
//! meeting invitations use too); the HTML has the invitations' look (`mail_html`). The reminder's
//! own words come from `i18n/*.ftl`.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use teamcraft_client_api::calendar::mail_html::{
  DOCUMENT_END, MeetingBlock, document_start, footer, heading, labelled_line, line, link, link_color,
  meeting_block,
};
use teamcraft_client_api::calendar::mail_texts::MailTexts;
use teamcraft_client_api::calendar::mail_when::{MailSpan, date, time};
use teamcraft_ops::texts::{TextArg, TextSources, Texts};
use teamcraft_proto::{EmailReminderContent, MailLanguage};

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
  /// Where the calendar opens in the brand's app ("Open in <Brand>"), if the brand has a host.
  pub maybe_calendar_url: Option<&'a str>,
}

/// The lines of the mail's entry block below the time, label and value.
struct Line {
  label: String,
  value: String,
}

/// Writes the mail for `content`.
pub fn compose(content: &EmailReminderContent, brand: MailBrand<'_>) -> ReminderMail {
  let texts = Texts::for_language(language_code(&content.language), &SOURCES);
  let mail_texts = MailTexts::new(&content.language);
  let zone = named(&content.time_zone).unwrap_or(TimeZone::UTC);
  let title = if content.title.trim().is_empty() {
    texts.get("reminder-untitled")
  } else {
    content.title.trim().to_owned()
  };
  let span = span(content, &zone);
  let when = span.when(&mail_texts);
  let subject = subject(&texts, &mail_texts, &title, &span);
  let lines = lines(&texts, content);
  let footer_text = texts.get("reminder-footer");
  let open_label = texts.format("reminder-open", &[("brand", TextArg::Text(brand.name))]);
  let body = Body {
    title: &title,
    when: &when,
    lines: &lines,
    maybe_join_url: content.maybe_join_url.as_deref(),
    footer: &footer_text,
    open_label: &open_label,
  };
  ReminderMail {
    subject,
    text: plain_body(&texts, &body, brand),
    html: html_body(&mail_texts, &body, brand),
  }
}

/// What both bodies say.
struct Body<'a> {
  title: &'a str,
  when: &'a str,
  lines: &'a [Line],
  maybe_join_url: Option<&'a str>,
  footer: &'a str,
  open_label: &'a str,
}

fn language_code(language: &MailLanguage) -> &'static str {
  match language {
    MailLanguage::De => "de",
    _ => "en",
  }
}

fn span(content: &EmailReminderContent, zone: &TimeZone) -> MailSpan {
  let (start, end) = (instant(content.starts_at.0), instant(content.ends_at.0));
  if content.is_all_day {
    MailSpan::all_day(start, end, zone)
  } else {
    MailSpan::timed(start, end, zone)
  }
}

fn instant(millis: i64) -> Timestamp {
  Timestamp::from_millisecond(millis).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn subject(texts: &Texts, mail_texts: &MailTexts, title: &str, span: &MailSpan) -> String {
  match span {
    MailSpan::AllDay { first, .. } => texts.format(
      "reminder-subject-all-day",
      &[
        ("title", TextArg::Text(title)),
        ("date", TextArg::Text(&date(mail_texts, *first))),
      ],
    ),
    MailSpan::Timed { start, .. } => texts.format(
      "reminder-subject-timed",
      &[
        ("title", TextArg::Text(title)),
        ("time", TextArg::Text(&time(start))),
        ("date", TextArg::Text(&date(mail_texts, start.date()))),
      ],
    ),
  }
}

fn lines(texts: &Texts, content: &EmailReminderContent) -> Vec<Line> {
  let mut lines = Vec::new();
  if let Some(location) = content
    .maybe_location
    .as_deref()
    .map(str::trim)
    .filter(|text| !text.is_empty())
  {
    lines.push(Line {
      label: texts.get("reminder-label-where"),
      value: location.to_owned(),
    });
  }
  if !content.calendar_name.trim().is_empty() {
    lines.push(Line {
      label: texts.get("reminder-label-calendar"),
      value: content.calendar_name.trim().to_owned(),
    });
  }
  lines
}

fn plain_body(texts: &Texts, body: &Body<'_>, brand: MailBrand<'_>) -> String {
  let mut out = format!("{}\n\n", body.title);
  out.push_str(&format!("{}: {}\n", texts.get("reminder-label-when"), body.when));
  for line in body.lines {
    out.push_str(&format!("{}: {}\n", line.label, line.value));
  }
  if let Some(url) = body.maybe_join_url {
    out.push_str(&format!("{}: {url}\n", texts.get("reminder-label-join")));
  }
  if let Some(url) = brand.maybe_calendar_url {
    out.push_str(&format!("\n{}: {url}\n", body.open_label));
  }
  out.push_str(&format!("\n-- \n{}\n", body.footer));
  out
}

fn html_body(mail_texts: &MailTexts, body: &Body<'_>, brand: MailBrand<'_>) -> String {
  let color = link_color(brand.maybe_link_color);
  let mut out = document_start(mail_texts.tag());
  out.push_str(&heading(body.title));
  out.push_str(&line(body.when));
  for item in body.lines {
    out.push_str(&labelled_line(&item.label, &item.value));
  }
  if let Some(url) = body.maybe_join_url {
    let join_label = mail_texts.get("invitation-join");
    let location = mail_texts.format("invitation-location", &[("brand", brand.name)]);
    out.push_str(&meeting_block(&MeetingBlock {
      heading: &location,
      join_url: url,
      join_label: &join_label,
      maybe_color: Some(color),
      details: Vec::new(),
      links: Vec::new(),
    }));
  }
  if let Some(url) = brand.maybe_calendar_url {
    out.push_str(&format!(
      "<p style=\"margin:16px 0 0\">{}</p>\n",
      link(url, body.open_label, color, "font-weight:600")
    ));
  }
  out.push_str(&footer(body.footer));
  out.push_str(DOCUMENT_END);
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
    maybe_calendar_url: Some("https://chat.example.com/calendar"),
  };

  #[test]
  fn both_languages_have_the_same_messages_and_parse() {
    assert!(parses(SOURCES.en) && parses(SOURCES.de));
    assert_eq!(message_ids(SOURCES.en), message_ids(SOURCES.de));
    assert!(message_ids(SOURCES.en).len() > 8);
  }

  #[test]
  fn english_names_date_time_and_zone() {
    let mail = compose(&content(MailLanguage::En), BRAND);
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
        .contains("\nOpen in Example Chat: https://chat.example.com/calendar\n")
    );
    assert!(
      mail
        .text
        .ends_with("You're receiving this e-mail because an e-mail reminder is set for this event.\n")
    );
  }

  #[test]
  fn german_uses_its_own_pattern_and_names() {
    let mail = compose(&content(MailLanguage::De), BRAND);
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
    assert!(
      mail
        .text
        .contains("Du erhältst diese E-Mail, weil für diesen Termin")
    );
    assert!(mail.html.contains(">Jetzt teilnehmen</a>") && mail.html.contains(">In Example Chat öffnen</a>"));
  }

  #[test]
  fn all_day_entries_name_their_days() {
    let mut one_day = content(MailLanguage::En);
    one_day.is_all_day = true;
    // Midnight to midnight in Berlin.
    one_day.starts_at = UnixMillis(START_MS - 10 * HOUR_MS);
    one_day.ends_at = UnixMillis(START_MS + 14 * HOUR_MS);
    let mail = compose(&one_day, BRAND);
    assert_eq!(mail.subject, "Reminder: Planning on Thursday, 3 December 2026");
    assert!(mail.text.contains("When: Thursday, 3 December 2026, all day\n"));
    let mut three_days = one_day.clone();
    three_days.ends_at = UnixMillis(START_MS + 62 * HOUR_MS);
    three_days.language = MailLanguage::De;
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
    let mut late = content(MailLanguage::En);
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
    let mut hostile = content(MailLanguage::En);
    hostile.title = "<script>alert(1)</script>".into();
    hostile.maybe_location = Some("\"><img src=x>".into());
    hostile.maybe_join_url = Some("javascript:alert(1)".into());
    let mail = compose(&hostile, BRAND);
    assert!(!mail.html.contains("<script>") && !mail.html.contains("<img"));
    assert!(mail.html.contains("&lt;script&gt;"));
    assert!(!mail.html.contains("href=\"javascript"));
    let mail = compose(&content(MailLanguage::En), BRAND);
    assert!(mail.html.contains("<html lang=\"en\">"));
    assert!(
      mail
        .html
        .contains("href=\"https://chat.example.com/meeting/abc\" style=\"display:inline-block;")
    );
    assert!(mail.html.contains("background-color:#123456") && mail.html.contains(">Join meeting</a>"));
    assert!(mail.html.contains("Calendar:</span> Team"));
  }

  #[test]
  fn without_a_join_link_or_host_there_is_no_button_or_open_link() {
    let mut plain = content(MailLanguage::En);
    plain.maybe_join_url = None;
    let brand = MailBrand {
      maybe_calendar_url: None,
      ..BRAND
    };
    let mail = compose(&plain, brand);
    assert!(!mail.html.contains("Join meeting") && !mail.html.contains("Open in"));
    assert!(!mail.text.contains("Open in"));
  }

  #[test]
  fn an_unknown_zone_or_language_falls_back_to_utc_and_english() {
    let mut odd = content(MailLanguage::Unknown("fr".into()));
    odd.time_zone = "Mars/Olympus".into();
    let mail = compose(&odd, BRAND);
    assert!(
      mail
        .text
        .contains("When: Thursday, 3 December 2026, 09:00–10:00 (UTC)\n")
    );
  }

  fn content(language: MailLanguage) -> EmailReminderContent {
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
