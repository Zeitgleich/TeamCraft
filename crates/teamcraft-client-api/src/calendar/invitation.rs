//! Meeting invitations (docs/meetings.md, "Invitations from your own mail"): the iCalendar object
//! (iMIP, RFC 6047 / RFC 5546), the subject and the plain and HTML mail body of one meeting. One
//! implementation for the server's invitation mail and for the invitation an organizer sends from
//! their own mail program through the apps, so both look the same and calendars match them by
//! `UID` and `SEQUENCE`.
//!
//! The wording is the organizer's language ([`MailTexts`]), the same files for the server and the
//! apps. Times are written in the organizer's zone: in the mail as "Friday, 4 December 2026,
//! 03:00–03:30 (Europe/Berlin)", in the calendar object with a generated `VTIMEZONE`, so a series
//! keeps its wall-clock time across a daylight-saving change in every calendar.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use teamcraft_proto::{MailLanguage, MeetingInvitationResponse, MeetingResponse, MeetingStatus, RsvpStatus};
use thiserror::Error;

use super::ical::{Component, Property, escape_text};
use super::mail_html::{
  DOCUMENT_END, MeetingBlock, SEPARATOR, document_start, heading, labelled_line, line, meeting_block, status,
  text_block,
};
use super::mail_texts::MailTexts;
use super::mail_when::MailSpan;
use super::time::{format_date_time, named};
use super::vtimezone::vtimezone;

/// `PRODID` of the invitations TeamCraft writes.
const PRODUCT_ID: &str = "-//TeamCraft//Meetings//EN";
/// The file name of the invitation attached to a mail.
pub const INVITATION_FILE_NAME: &str = "invite.ics";
/// The media type of the attached invitation, without the method.
pub const INVITATION_MEDIA_TYPE: &str = "text/calendar";
/// The reminder an invitation asks the invitee's calendar for.
const REMINDER_MINUTES: i64 = 15;

/// The iMIP method (RFC 5546) of an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationMethod {
  /// A new or changed meeting (a change has a higher `SEQUENCE`).
  Request,
  /// The meeting, or one occurrence of it, is cancelled.
  Cancel,
}

/// One person on the invitation: an address and, if known, a name (`CN`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationPerson {
  pub email: String,
  pub maybe_name: Option<String>,
}

/// An invitee and their answer so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationAttendee {
  pub person: InvitationPerson,
  pub rsvp: RsvpStatus,
}

/// Everything an invitation says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingInvitation {
  pub method: InvitationMethod,
  /// A request about a meeting the invitee heard of before: "Updated invitation", "This meeting
  /// has been changed."
  pub is_update: bool,
  /// The meeting's `UID`, the same in every mail about it.
  pub uid: String,
  /// Grows with every change; a calendar keeps the highest it saw.
  pub sequence: i64,
  /// When this invitation was made (`DTSTAMP`); also the "now" of the generated zone.
  pub stamp: Timestamp,
  pub title: String,
  pub maybe_description: Option<String>,
  pub starts_at: Timestamp,
  pub ends_at: Timestamp,
  /// The organizer's IANA zone the times are written in; UTC when it isn't one.
  pub zone: String,
  /// RRULE value in the zone's wall clock, without the property name (`FREQ=WEEKLY;BYDAY=MO`).
  pub maybe_recurrence_rule: Option<String>,
  /// Starts of the series it leaves out (cancelled occurrences, skipped holidays).
  pub excluded_starts: Vec<Timestamp>,
  /// The invitation is about one occurrence: its start in the series (`RECURRENCE-ID`);
  /// `starts_at` and `ends_at` are then that occurrence's.
  pub maybe_recurrence_id: Option<Timestamp>,
  /// The meeting's shared guest link: one link for everybody, the lobby decides who comes in.
  pub join_url: String,
  /// A code guests type to join, where the meeting has one (TeamCraft meetings have none yet).
  pub maybe_meeting_code: Option<String>,
  /// Where the organizer opens the meeting in the app ("Meeting options").
  pub maybe_options_url: Option<String>,
  /// The instance's help page for guests.
  pub maybe_help_url: Option<String>,
  /// `#rrggbb` of the join button and the links (the brand's accent); a default without one.
  pub maybe_link_color: Option<String>,
  /// A reminder this long before the start (`VALARM`).
  pub maybe_reminder: Option<SignedDuration>,
  pub organizer: InvitationPerson,
  pub attendees: Vec<InvitationAttendee>,
  /// The organizer's language: the wording of the mail and the calendar object.
  pub language: MailLanguage,
  /// The brand's name ("<Brand> meeting").
  pub brand_name: String,
}

/// Why the organizer's app can't write an invitation for their own mail.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OwnInvitationError {
  /// None of the addresses is an e-mail invitee of the meeting (or it has none).
  #[error("the meeting has no such e-mail invitee")]
  NoRecipients,
  #[error("a time of the meeting is out of range")]
  TimeOutOfRange,
}

impl MeetingInvitation {
  /// The invitation the organizer sends from their own mail program (docs/meetings.md,
  /// "Invitations from your own mail") to `recipients`, addresses of the meeting's e-mail invitees
  /// (all of them when empty): a cancellation of a cancelled meeting, else a request with the
  /// meeting's current `SEQUENCE`, so a calendar takes it as the newest word. `join_url` is the
  /// meeting's shared guest link as this device verified it; `language` the app's.
  pub fn for_own_mail(
    meeting: &MeetingResponse,
    parts: &MeetingInvitationResponse,
    join_url: &str,
    recipients: &[String],
    language: MailLanguage,
    now_ms: i64,
  ) -> Result<Self, OwnInvitationError> {
    let attendees: Vec<InvitationAttendee> = meeting
      .attendees
      .iter()
      .filter(|attendee| attendee.maybe_user_id.is_none())
      .filter_map(|attendee| {
        let email = attendee.maybe_email.clone()?;
        let is_chosen = recipients.is_empty()
          || recipients
            .iter()
            .any(|recipient| recipient.trim().eq_ignore_ascii_case(&email));
        is_chosen.then(|| InvitationAttendee {
          person: InvitationPerson {
            email,
            maybe_name: attendee.maybe_name.clone(),
          },
          rsvp: attendee.rsvp.clone(),
        })
      })
      .collect();
    if attendees.is_empty() {
      return Err(OwnInvitationError::NoRecipients);
    }
    let instant =
      |millis: i64| Timestamp::from_millisecond(millis).map_err(|_| OwnInvitationError::TimeOutOfRange);
    let method = if meeting.status == MeetingStatus::Cancelled {
      InvitationMethod::Cancel
    } else {
      InvitationMethod::Request
    };
    Ok(Self {
      method,
      is_update: method == InvitationMethod::Request && parts.sequence > 0,
      uid: parts.uid.clone(),
      sequence: parts.sequence,
      stamp: instant(now_ms)?,
      title: meeting.title.clone(),
      maybe_description: meeting.maybe_description.clone(),
      starts_at: instant(meeting.starts_at.0)?,
      ends_at: instant(meeting.ends_at.0)?,
      zone: parts.time_zone.clone(),
      maybe_recurrence_rule: parts.maybe_recurrence_rule.clone(),
      excluded_starts: parts
        .excluded_starts
        .iter()
        .map(|start| instant(start.0))
        .collect::<Result<_, _>>()?,
      maybe_recurrence_id: None,
      join_url: join_url.to_owned(),
      maybe_meeting_code: None,
      maybe_options_url: options_url(join_url, &meeting.id.to_string()),
      maybe_help_url: parts.maybe_help_url.clone(),
      maybe_link_color: parts.maybe_link_color.clone(),
      maybe_reminder: Some(SignedDuration::from_mins(REMINDER_MINUTES)),
      organizer: InvitationPerson {
        email: parts.organizer_email.clone(),
        maybe_name: parts.maybe_organizer_name.clone(),
      },
      attendees,
      language,
      brand_name: parts.brand_name.clone(),
    })
  }

  /// The addresses the invitation goes to.
  pub fn recipients(&self) -> Vec<String> {
    self
      .attendees
      .iter()
      .map(|attendee| attendee.person.email.clone())
      .collect()
  }

  /// "Invitation: <title>", "Updated invitation: <title>" or "Cancelled: <title>".
  pub fn subject(&self) -> String {
    let key = match (self.method, self.is_update) {
      (InvitationMethod::Cancel, _) => "invitation-subject-cancelled",
      (InvitationMethod::Request, true) => "invitation-subject-updated",
      (InvitationMethod::Request, false) => "invitation-subject",
    };
    self.texts().format(key, &[("title", self.title.trim())])
  }

  /// When the meeting is, as the mail says it: "Friday, 4 December 2026, 03:00–03:30
  /// (Europe/Berlin)" in the organizer's zone.
  pub fn when(&self) -> String {
    self.when_with(&self.texts())
  }

  /// One instant in the organizer's zone, "Friday, 4 December 2026, 03:00 (Europe/Berlin)" (the
  /// `{start}` and `{end}` of the server's configured mail texts).
  pub fn instant(&self, at: Timestamp) -> String {
    let zone = self.time_zone().map_or(TimeZone::UTC, |(_, zone)| zone);
    super::mail_when::instant_in_zone(&self.texts(), at, &zone)
  }

  /// The plain mail body: the status line (or the server's configured `intro`), the title, when,
  /// the organizer, the description, then the meeting block between two separator lines.
  /// `maybe_intro` `None` is the built-in status line of an update or a cancellation.
  pub fn plain_body(&self, maybe_intro: Option<&str>) -> String {
    let texts = self.texts();
    let mut out = String::new();
    if let Some(intro) = self.intro(&texts, maybe_intro) {
      out.push_str(&intro);
      out.push_str("\n\n");
    }
    out.push_str(self.title.trim());
    out.push('\n');
    out.push_str(&self.when_with(&texts));
    out.push('\n');
    out.push_str(&format!(
      "{}: {}\n",
      texts.get("invitation-organizer"),
      self.organizer_shown()
    ));
    out.push('\n');
    out.push_str(&self.plain_calendar_text(&texts));
    out
  }

  /// The HTML mail body with the same content as [`Self::plain_body`] (see `mail_html` for the
  /// look). Every text from people is escaped.
  pub fn html_body(&self, maybe_intro: Option<&str>) -> String {
    let texts = self.texts();
    let mut out = document_start(texts.tag());
    if let Some(intro) = self.intro(&texts, maybe_intro) {
      out.push_str(&status(&intro));
    }
    out.push_str(&heading(self.title.trim()));
    out.push_str(&line(&self.when_with(&texts)));
    out.push_str(&labelled_line(
      &texts.get("invitation-organizer"),
      &self.organizer_shown(),
    ));
    out.push_str(&self.html_calendar_part(&texts));
    out.push_str(DOCUMENT_END);
    out
  }

  /// The VCALENDAR object with one VEVENT and the zone it names, CRLF line endings, folded lines.
  pub fn to_ics(&self) -> String {
    let zone = self.time_zone();
    let mut calendar = Component::new("VCALENDAR");
    let properties = &mut calendar.properties;
    properties.push(Property::new("METHOD", self.method_name()));
    properties.push(Property::new("PRODID", PRODUCT_ID));
    properties.push(Property::new("VERSION", "2.0"));
    properties.push(Property::new("CALSCALE", "GREGORIAN"));
    if let Some((tzid, _)) = &zone {
      let first_year = TimeZone::UTC.to_datetime(self.starts_at).year();
      if let Some(component) = vtimezone(tzid, Some(first_year), self.stamp) {
        calendar.components.push(component);
      }
    }
    calendar.components.push(self.vevent(zone.as_ref()));
    calendar.to_ical()
  }

  fn texts(&self) -> MailTexts {
    MailTexts::new(&self.language)
  }

  fn when_with(&self, texts: &MailTexts) -> String {
    let zone = self.time_zone().map_or(TimeZone::UTC, |(_, zone)| zone);
    MailSpan::timed(self.starts_at, self.ends_at, &zone).when(texts)
  }

  /// The configured intro, else the built-in status line; nothing when that is empty.
  fn intro(&self, texts: &MailTexts, maybe_intro: Option<&str>) -> Option<String> {
    let intro = match maybe_intro {
      Some(intro) => intro.trim().to_owned(),
      None => match (self.method, self.is_update) {
        (InvitationMethod::Cancel, _) => texts.get("invitation-status-cancelled"),
        (InvitationMethod::Request, true) => texts.get("invitation-status-updated"),
        (InvitationMethod::Request, false) => String::new(),
      },
    };
    (!intro.is_empty()).then_some(intro)
  }

  /// The organizer's name, else their address.
  fn organizer_shown(&self) -> String {
    self
      .organizer
      .maybe_name
      .as_deref()
      .map(str::trim)
      .filter(|name| !name.is_empty())
      .unwrap_or(&self.organizer.email)
      .to_owned()
  }

  /// The description and the meeting block as plain text: the end of the mail and the event's
  /// `DESCRIPTION`.
  fn plain_calendar_text(&self, texts: &MailTexts) -> String {
    let mut out = String::new();
    if let Some(description) = self.description() {
      out.push_str(description);
      out.push_str("\n\n");
    }
    out.push_str(SEPARATOR);
    out.push('\n');
    out.push_str(&self.location(texts));
    out.push('\n');
    out.push_str(&format!("{}: {}\n", texts.get("invitation-join"), self.join_url));
    if let Some(code) = &self.maybe_meeting_code {
      out.push_str(&format!("{}: {code}\n", texts.get("invitation-meeting-code")));
    }
    if self.maybe_help_url.is_some() || self.maybe_options_url.is_some() {
      out.push('\n');
    }
    if let Some(url) = &self.maybe_help_url {
      out.push_str(&format!("{}: {url}\n", texts.get("invitation-help")));
    }
    if let Some(url) = &self.maybe_options_url {
      out.push_str(&format!("{}: {url}\n", texts.get("invitation-options")));
    }
    out.push_str(SEPARATOR);
    out.push('\n');
    out
  }

  /// The description and the meeting block as HTML: the end of the mail and the event's
  /// `X-ALT-DESC`.
  fn html_calendar_part(&self, texts: &MailTexts) -> String {
    let mut out = String::new();
    if let Some(description) = self.description() {
      out.push_str(&text_block(description));
    }
    let (heading, join_label) = (self.location(texts), texts.get("invitation-join"));
    let (help_label, options_label, code_label) = (
      texts.get("invitation-help"),
      texts.get("invitation-options"),
      texts.get("invitation-meeting-code"),
    );
    let mut block = MeetingBlock {
      heading: &heading,
      join_url: &self.join_url,
      join_label: &join_label,
      maybe_color: self.maybe_link_color.as_deref(),
      details: Vec::new(),
      links: Vec::new(),
    };
    if let Some(code) = &self.maybe_meeting_code {
      block.details.push((&code_label, code));
    }
    if let Some(url) = &self.maybe_help_url {
      block.links.push((&help_label, url));
    }
    if let Some(url) = &self.maybe_options_url {
      block.links.push((&options_label, url));
    }
    out.push_str(&meeting_block(&block));
    out
  }

  /// "<Brand> meeting": the heading of the meeting block and the event's `LOCATION`.
  fn location(&self, texts: &MailTexts) -> String {
    texts.format("invitation-location", &[("brand", &self.brand_name)])
  }

  fn method_name(&self) -> &'static str {
    match self.method {
      InvitationMethod::Request => "REQUEST",
      InvitationMethod::Cancel => "CANCEL",
    }
  }

  fn description(&self) -> Option<&str> {
    self
      .maybe_description
      .as_deref()
      .map(str::trim)
      .filter(|text| !text.is_empty())
  }

  /// The zone the times are written in, with its name; `None` writes UTC.
  fn time_zone(&self) -> Option<(String, TimeZone)> {
    let tzid = self.zone.trim();
    if tzid.is_empty() || tzid.eq_ignore_ascii_case("UTC") {
      return None;
    }
    named(tzid).map(|zone| (tzid.to_owned(), zone))
  }

  fn vevent(&self, maybe_zone: Option<&(String, TimeZone)>) -> Component {
    let is_cancel = self.method == InvitationMethod::Cancel;
    let texts = self.texts();
    let language = texts.tag();
    let plain = self.plain_calendar_text(&texts);
    let mut html = document_start(language);
    html.push_str(&self.html_calendar_part(&texts));
    html.push_str(DOCUMENT_END);
    let mut vevent = Component::new("VEVENT");
    let properties = &mut vevent.properties;
    properties.push(person("ORGANIZER", &self.organizer));
    for attendee in &self.attendees {
      properties.push(
        person("ATTENDEE", &attendee.person)
          .with_parameter("ROLE", "REQ-PARTICIPANT")
          .with_parameter("PARTSTAT", partstat(&attendee.rsvp))
          .with_parameter("RSVP", "TRUE"),
      );
    }
    properties.push(Property::new("DESCRIPTION", escape_text(&plain)).with_parameter("LANGUAGE", language));
    properties.push(Property::new("UID", plain_value(&self.uid)));
    if let Some(recurrence_id) = self.maybe_recurrence_id {
      properties.push(timed("RECURRENCE-ID", recurrence_id, maybe_zone));
    }
    properties.push(Property::new("SUMMARY", escape_text(&self.title)).with_parameter("LANGUAGE", language));
    properties.push(timed("DTSTART", self.starts_at, maybe_zone));
    properties.push(timed("DTEND", self.ends_at, maybe_zone));
    if self.maybe_recurrence_id.is_none()
      && let Some(rule) = &self.maybe_recurrence_rule
    {
      properties.push(Property::new("RRULE", plain_value(rule)));
      for excluded in &self.excluded_starts {
        properties.push(timed("EXDATE", *excluded, maybe_zone));
      }
    }
    properties.push(Property::new("CLASS", "PUBLIC"));
    properties.push(Property::new("PRIORITY", "5"));
    properties.push(Property::new("DTSTAMP", utc_text(self.stamp)));
    properties.push(Property::new("TRANSP", "OPAQUE"));
    properties.push(Property::new(
      "STATUS",
      if is_cancel { "CANCELLED" } else { "CONFIRMED" },
    ));
    properties.push(Property::new("SEQUENCE", self.sequence.to_string()));
    properties.push(
      Property::new("LOCATION", escape_text(&self.location(&texts))).with_parameter("LANGUAGE", language),
    );
    properties.push(Property::new("URL", plain_value(&self.join_url)));
    properties.push(Property::new(
      "X-MICROSOFT-CDO-APPT-SEQUENCE",
      self.sequence.to_string(),
    ));
    // Outlook shows a request as tentative until it is answered, a cancellation as free.
    properties.push(Property::new(
      "X-MICROSOFT-CDO-BUSYSTATUS",
      if is_cancel { "FREE" } else { "TENTATIVE" },
    ));
    properties.push(Property::new(
      "X-MICROSOFT-CDO-INTENDEDSTATUS",
      if is_cancel { "FREE" } else { "BUSY" },
    ));
    properties.push(Property::new("X-MICROSOFT-CDO-ALLDAYEVENT", "FALSE"));
    properties.push(Property::new("X-MICROSOFT-CDO-IMPORTANCE", "1"));
    properties.push(Property::new("X-MICROSOFT-CDO-INSTTYPE", "0"));
    properties.push(Property::new("X-MICROSOFT-DONOTFORWARDMEETING", "FALSE"));
    properties.push(Property::new("X-MICROSOFT-DISALLOW-COUNTER", "FALSE"));
    properties.push(Property::new(
      "X-MICROSOFT-ISRESPONSEREQUESTED",
      if is_cancel { "FALSE" } else { "TRUE" },
    ));
    properties.push(Property::new("X-ALT-DESC", escape_text(&html)).with_parameter("FMTTYPE", "text/html"));
    properties.push(Property::new(
      "X-TEAMCRAFT-MEETING-URL",
      plain_value(&self.join_url),
    ));
    if !is_cancel && let Some(before) = self.maybe_reminder {
      vevent.components.push(alarm(before, &self.title));
    }
    vevent
  }
}

/// A `mailto:` link (RFC 6068) with the recipients, subject and plain body, for platforms whose
/// mail hand-off can't attach the `.ics` file.
pub fn mailto_url(recipients: &[String], subject: &str, body: &str) -> String {
  let to: Vec<String> = recipients.iter().map(|address| percent_encode(address)).collect();
  format!(
    "mailto:{}?subject={}&body={}",
    to.join(","),
    percent_encode(subject),
    percent_encode(&body.replace("\r\n", "\n").replace('\n', "\r\n"))
  )
}

/// The e-mail invitees of a meeting: the recipients of an invitation from the organizer's own mail.
pub fn e_mail_invitees(meeting: &MeetingResponse) -> Vec<String> {
  meeting
    .attendees
    .iter()
    .filter(|attendee| attendee.maybe_user_id.is_none())
    .filter_map(|attendee| attendee.maybe_email.clone())
    .collect()
}

/// The meeting's own address next to its link (`<origin>/meeting/<id>`): it opens the meeting in
/// the app for its members ("Meeting options").
fn options_url(join_url: &str, meeting: &str) -> Option<String> {
  let origin = &join_url[..join_url.find("/meeting/")?];
  let is_web = origin.starts_with("https://") || origin.starts_with("http://");
  is_web.then(|| format!("{origin}/meeting/{meeting}"))
}

/// Every byte outside the unreserved characters percent-encoded (RFC 3986 §2.3).
fn percent_encode(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for byte in text.bytes() {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'@') {
      out.push(char::from(byte));
    } else {
      out.push_str(&format!("%{byte:02X}"));
    }
  }
  out
}

/// `ORGANIZER` or `ATTENDEE` with the address and, if there is one, the name (`CN`). Quotes and
/// control characters in the name are dropped by the writer.
fn person(name: &str, person: &InvitationPerson) -> Property {
  let property = Property::new(name, format!("mailto:{}", plain_value(&person.email)));
  match person
    .maybe_name
    .as_deref()
    .map(str::trim)
    .filter(|name| !name.is_empty())
  {
    Some(cn) => property.with_parameter("CN", cn),
    None => property,
  }
}

fn partstat(status: &RsvpStatus) -> &'static str {
  match status {
    RsvpStatus::Accepted => "ACCEPTED",
    RsvpStatus::Declined => "DECLINED",
    RsvpStatus::Tentative => "TENTATIVE",
    RsvpStatus::NeedsAction | RsvpStatus::Unknown(_) => "NEEDS-ACTION",
  }
}

/// A `DISPLAY` reminder `before` the start.
fn alarm(before: SignedDuration, title: &str) -> Component {
  let mut alarm = Component::new("VALARM");
  let minutes = before.as_secs().max(0) / 60;
  alarm
    .properties
    .push(Property::new("TRIGGER", format!("-PT{minutes}M")).with_parameter("RELATED", "START"));
  alarm.properties.push(Property::new("ACTION", "DISPLAY"));
  alarm
    .properties
    .push(Property::new("DESCRIPTION", escape_text(title)));
  alarm
}

/// A date-time property in the zone (`;TZID=…:YYYYMMDDTHHMMSS`), or in UTC without one.
fn timed(name: &str, instant: Timestamp, maybe_zone: Option<&(String, TimeZone)>) -> Property {
  match maybe_zone {
    Some((tzid, zone)) => Property::new(name, format_date_time(zone.to_datetime(instant), false))
      .with_parameter("TZID", tzid.clone()),
    None => Property::new(name, utc_text(instant)),
  }
}

fn utc_text(instant: Timestamp) -> String {
  format_date_time(TimeZone::UTC.to_datetime(instant), true)
}

/// A value that is not TEXT (URI, UID, mailto address): it cannot be escaped, so control characters
/// that would end the line are dropped.
fn plain_value(value: &str) -> String {
  value.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calendar::ical::{ParseLimits, parse};

  mod calendar_object {
    use super::*;

    #[test]
    fn a_request_matches_the_golden_object() {
      let mut invitation = invitation();
      invitation.maybe_description = None;
      invitation.maybe_help_url = None;
      invitation.maybe_options_url = None;
      invitation.zone = "Asia/Tokyo".into();
      invitation.maybe_reminder = Some(SignedDuration::from_mins(15));
      let ics = invitation.to_ics();
      let unfolded = ics.replace("\r\n ", "");
      let without_html: Vec<&str> = unfolded
        .split("\r\n")
        .filter(|line| !line.starts_with("X-ALT-DESC"))
        .collect();
      assert_eq!(without_html.join("\r\n"), GOLDEN_REQUEST, "{unfolded}");
    }

    #[test]
    fn times_are_in_the_organizers_zone_with_its_timezone() {
      let ics = unfold(&invitation().to_ics());
      assert!(
        ics.contains("\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\n"),
        "{ics}"
      );
      assert!(ics.contains("BEGIN:DAYLIGHT") && ics.contains("TZOFFSETTO:+0200"));
      assert!(ics.contains("\r\nDTSTART;TZID=Europe/Berlin:20261105T103000\r\n"));
      assert!(ics.contains("\r\nDTEND;TZID=Europe/Berlin:20261105T113000\r\n"));
      assert!(ics.contains("\r\nDTSTAMP:20261101T080000Z\r\n"));
    }

    #[test]
    fn a_zone_that_isnt_iana_falls_back_to_utc() {
      let mut data = invitation();
      data.zone = "Mars/Olympus".into();
      let ics = data.to_ics();
      assert!(!ics.contains("VTIMEZONE"));
      assert!(ics.contains("\r\nDTSTART:20261105T093000Z\r\n"));
    }

    #[test]
    fn people_carry_role_answer_and_reply_request() {
      let ics = unfold(&invitation().to_ics());
      assert!(ics.contains("\r\nORGANIZER;CN=Olive Organizer:mailto:olive@example.com\r\n"));
      assert!(ics.contains(
        "\r\nATTENDEE;CN=\"Guest, Gus\";ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:gus@example.org\r\n"
      ), "{ics}");
    }

    #[test]
    fn the_join_link_is_url_location_text_and_own_property() {
      let ics = unfold(&invitation().to_ics());
      assert!(ics.contains("\r\nURL:https://chat.example.com/meeting/abc#v=12\r\n"));
      assert!(ics.contains("\r\nX-TEAMCRAFT-MEETING-URL:https://chat.example.com/meeting/abc#v=12\r\n"));
      assert!(ics.contains("\r\nLOCATION;LANGUAGE=en:TeamCraft meeting\r\n"));
      assert!(ics.contains("Join meeting: https://chat.example.com/meeting/abc#v=12\\n"));
      assert!(ics.contains("\r\nX-ALT-DESC;FMTTYPE=text/html:<!DOCTYPE html>"));
    }

    #[test]
    fn text_is_escaped_and_lines_fold_at_75_octets() {
      let mut data = invitation();
      data.title = "Plan; budget, \\ next\nline ".to_owned() + &"Überlänge ".repeat(20);
      let ics = data.to_ics();
      for line in ics.split("\r\n") {
        assert!(line.len() <= 75, "{} octets: {line}", line.len());
      }
      assert!(unfold(&ics).contains("SUMMARY;LANGUAGE=en:Plan\\; budget\\, \\\\ next\\nline Überlänge"));
      // What the parser reads back is what was written.
      let parsed = parse(&ics, &ParseLimits::default()).unwrap();
      let event = parsed.components.iter().find(|c| c.name == "VEVENT").unwrap();
      assert_eq!(event.property("SUMMARY").unwrap().text(), data.title);
    }

    #[test]
    fn values_that_are_not_text_cannot_break_their_line() {
      let mut data = invitation();
      data.join_url = "https://x.example/\r\nEND:VEVENT".into();
      data.uid = "1@x\nSUMMARY:evil".into();
      data.organizer.email = "o@x.example\r\nATTENDEE:mailto:evil@x.example".into();
      let ics = unfold(&data.to_ics());
      assert_eq!(ics.split("\r\n").filter(|line| *line == "END:VEVENT").count(), 1);
      assert!(!ics.contains("\r\nSUMMARY:evil"));
      assert!(!ics.contains("\r\nATTENDEE:mailto:evil"));
    }

    #[test]
    fn a_series_names_its_rule_and_left_out_starts_in_the_zone() {
      let mut data = invitation();
      data.maybe_recurrence_rule = Some("FREQ=WEEKLY;BYDAY=TH".into());
      data.excluded_starts = vec![at("2026-11-12T09:30:00Z")];
      let ics = data.to_ics();
      assert!(ics.contains("\r\nRRULE:FREQ=WEEKLY;BYDAY=TH\r\n"));
      assert!(ics.contains("\r\nEXDATE;TZID=Europe/Berlin:20261112T103000\r\n"));
    }

    #[test]
    fn an_update_has_the_higher_sequence_everywhere() {
      let mut data = invitation();
      data.sequence = 3;
      let ics = data.to_ics();
      assert!(ics.contains("\r\nSEQUENCE:3\r\n"));
      assert!(ics.contains("\r\nX-MICROSOFT-CDO-APPT-SEQUENCE:3\r\n"));
      assert!(ics.contains("\r\nMETHOD:REQUEST\r\n"));
    }

    #[test]
    fn a_cancellation_says_so_and_has_no_reminder() {
      let mut data = invitation();
      data.method = InvitationMethod::Cancel;
      data.maybe_reminder = Some(SignedDuration::from_mins(15));
      let ics = data.to_ics();
      assert!(ics.contains("\r\nMETHOD:CANCEL\r\n"));
      assert!(ics.contains("\r\nSTATUS:CANCELLED\r\n"));
      assert!(ics.contains("\r\nX-MICROSOFT-CDO-BUSYSTATUS:FREE\r\n"));
      assert!(!ics.contains("VALARM"));
    }

    #[test]
    fn one_occurrence_names_its_start_in_the_series_and_no_rule() {
      let mut data = invitation();
      data.method = InvitationMethod::Cancel;
      data.maybe_recurrence_rule = Some("FREQ=DAILY".into());
      data.maybe_recurrence_id = Some(at("2026-11-06T09:30:00Z"));
      let ics = data.to_ics();
      assert!(ics.contains("\r\nRECURRENCE-ID;TZID=Europe/Berlin:20261106T103000\r\n"));
      assert!(!ics.contains("RRULE"));
    }
  }

  mod bodies {
    use super::*;

    #[test]
    fn the_plain_body_has_title_when_organizer_description_and_block() {
      let body = invitation().plain_body(None);
      assert_eq!(
        body,
        format!(
          "Sprint review\nThursday, 5 November 2026, 10:30–11:30 (Europe/Berlin)\nOrganizer: Olive Organizer\n\n\
           Agenda\nitem\n\n{SEPARATOR}\nTeamCraft meeting\nJoin meeting: https://chat.example.com/meeting/abc#v=12\n\n\
           Help: https://help.example.com/guests\n\
           Meeting options: https://chat.example.com/meeting/42\n{SEPARATOR}\n"
        )
      );
    }

    #[test]
    fn german_names_everything_in_german() {
      let mut data = invitation();
      data.language = MailLanguage::De;
      data.method = InvitationMethod::Cancel;
      let body = data.plain_body(None);
      assert!(body.starts_with(
        "Diese Besprechung wurde abgesagt.\n\nSprint review\nDonnerstag, 5. November 2026, 10:30–11:30 (Europe/Berlin)\nOrganisator: Olive Organizer\n"
      ), "{body}");
      assert!(body.contains("TeamCraft-Besprechung\nJetzt teilnehmen: https://"));
      assert!(body.contains("Besprechungsoptionen: https://chat.example.com/meeting/42"));
      assert_eq!(data.subject(), "Abgesagt: Sprint review");
      let html = data.html_body(None);
      assert!(html.contains("<html lang=\"de\">") && html.contains(">Jetzt teilnehmen</a>"));
      let ics = unfold(&data.to_ics());
      assert!(ics.contains("LOCATION;LANGUAGE=de:TeamCraft-Besprechung"));
    }

    #[test]
    fn subjects_and_status_lines_follow_the_kind() {
      let mut data = invitation();
      assert_eq!(data.subject(), "Invitation: Sprint review");
      assert!(data.plain_body(None).starts_with("Sprint review\n"));
      data.is_update = true;
      assert_eq!(data.subject(), "Updated invitation: Sprint review");
      assert!(
        data
          .plain_body(None)
          .starts_with("This meeting has been changed.\n\nSprint review\n")
      );
      data.method = InvitationMethod::Cancel;
      assert_eq!(data.subject(), "Cancelled: Sprint review");
      assert!(
        data
          .html_body(None)
          .contains(">This meeting has been cancelled.</p>")
      );
    }

    #[test]
    fn a_configured_intro_replaces_the_status_line_and_missing_parts_are_left_out() {
      let mut data = invitation();
      data.maybe_description = Some("   ".into());
      data.maybe_help_url = None;
      data.maybe_options_url = None;
      data.organizer.maybe_name = None;
      data.is_update = true;
      let body = data.plain_body(Some("Olive changed it.\n"));
      assert_eq!(
        body,
        format!(
          "Olive changed it.\n\nSprint review\nThursday, 5 November 2026, 10:30–11:30 (Europe/Berlin)\n\
           Organizer: olive@example.com\n\n{SEPARATOR}\nTeamCraft meeting\n\
           Join meeting: https://chat.example.com/meeting/abc#v=12\n{SEPARATOR}\n"
        )
      );
      assert!(data.plain_body(Some("")).starts_with("Sprint review\n"));
    }

    #[test]
    fn a_meeting_code_shows_where_there_is_one() {
      let mut data = invitation();
      data.maybe_meeting_code = Some("123 456".into());
      assert!(data.plain_body(None).contains("Meeting code: 123 456\n"));
      assert!(data.html_body(None).contains("Meeting code:</span> 123 456"));
    }

    #[test]
    fn an_instant_and_a_meeting_over_midnight_carry_the_zone() {
      let mut data = invitation();
      data.ends_at = at("2026-11-05T23:30:00Z");
      assert_eq!(
        data.when(),
        "Thursday, 5 November 2026, 10:30 – Friday, 6 November 2026, 00:30 (Europe/Berlin)"
      );
      assert_eq!(
        data.instant(data.starts_at),
        "Thursday, 5 November 2026, 10:30 (Europe/Berlin)"
      );
      data.zone = "Mars/Olympus".into();
      assert_eq!(
        data.instant(data.starts_at),
        "Thursday, 5 November 2026, 09:30 (UTC)"
      );
    }

    #[test]
    fn the_html_body_escapes_what_people_wrote() {
      let mut data = invitation();
      data.title = "<b>Plan</b>".into();
      data.maybe_description = Some("<script>alert(1)</script> & \"x\"\nnext".into());
      data.brand_name = "<i>Brand</i>".into();
      data.organizer.maybe_name = Some("<img src=x>".into());
      let html = data.html_body(Some("Hi <you>"));
      assert!(!html.contains("<script>") && !html.contains("<img") && !html.contains("<i>"));
      assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;x&quot;<br>\nnext"));
      assert!(html.contains("&lt;b&gt;Plan&lt;/b&gt;"));
      assert!(html.contains("&lt;i&gt;Brand&lt;/i&gt; meeting"));
      assert!(html.contains("Hi &lt;you&gt;"));
    }

    #[test]
    fn the_html_body_has_a_join_button_and_loads_nothing() {
      let mut data = invitation();
      data.maybe_help_url = Some("javascript:alert(1)".into());
      data.join_url = "https://chat.example.com/meeting/a\"b".into();
      let html = data.html_body(None);
      assert!(!html.contains("href=\"javascript:"));
      assert!(html.contains("href=\"https://chat.example.com/meeting/a&quot;b\""));
      assert!(html.contains(">Join meeting</a>") && html.contains("background-color:#005dfc"));
      // The long link itself is not shown.
      assert!(!html.contains(">https://chat.example.com/meeting/a"));
      assert!(!html.contains("<img") && !html.contains("<link") && !html.contains("src="));
    }

    #[test]
    fn the_brand_colour_colours_the_button_when_it_is_one() {
      let mut data = invitation();
      data.maybe_link_color = Some("#0b7f78".into());
      assert!(data.html_body(None).contains("background-color:#0b7f78"));
      data.maybe_link_color = Some("red;background:url(x)".into());
      let html = data.html_body(None);
      assert!(html.contains("background-color:#005dfc") && !html.contains("url(x)"));
    }
  }

  mod own_mail {
    use teamcraft_proto::{
      ConversationId, Id, MeetingAttendeeResponse, MeetingId, MeetingKind, Snowflake, UnixMillis, UserId,
    };

    use super::*;

    #[test]
    fn the_organizers_invitation_goes_to_the_chosen_e_mail_invitees_with_the_servers_parts() {
      let invitation = MeetingInvitation::for_own_mail(
        &meeting(MeetingStatus::Scheduled),
        &parts(),
        "https://chat.example.com/meeting/tok#v=ab",
        &["GUS@example.org".to_owned()],
        MailLanguage::En,
        at("2026-11-01T08:00:00Z").as_millisecond(),
      )
      .unwrap();
      assert_eq!(invitation.recipients(), vec!["gus@example.org".to_owned()]);
      assert_eq!(invitation.method, InvitationMethod::Request);
      assert_eq!(
        (invitation.uid.as_str(), invitation.sequence),
        ("7@chat.example.com", 4)
      );
      assert_eq!(
        invitation.maybe_options_url.as_deref(),
        Some("https://chat.example.com/meeting/7")
      );
      let ics = unfold(&invitation.to_ics());
      assert!(ics.contains("\r\nSEQUENCE:4\r\n") && ics.contains("TZID:Europe/Berlin"));
      assert!(ics.contains("LOCATION;LANGUAGE=en:Brand A meeting"));
      assert!(!ics.contains("member@example.com") && !ics.contains("ann@example.org"));
    }

    #[test]
    fn everyone_by_e_mail_when_nobody_is_chosen_and_a_cancellation_when_cancelled() {
      let invitation = MeetingInvitation::for_own_mail(
        &meeting(MeetingStatus::Cancelled),
        &parts(),
        "https://chat.example.com/meeting/tok",
        &[],
        MailLanguage::En,
        at("2026-11-01T08:00:00Z").as_millisecond(),
      )
      .unwrap();
      assert_eq!(invitation.recipients().len(), 2);
      assert_eq!(invitation.method, InvitationMethod::Cancel);
      let refused = MeetingInvitation::for_own_mail(
        &meeting(MeetingStatus::Scheduled),
        &parts(),
        "https://chat.example.com/meeting/tok",
        &["stranger@example.org".to_owned()],
        MailLanguage::En,
        at("2026-11-01T08:00:00Z").as_millisecond(),
      );
      assert_eq!(refused, Err(OwnInvitationError::NoRecipients));
      assert_eq!(
        e_mail_invitees(&meeting(MeetingStatus::Scheduled)),
        vec!["gus@example.org".to_owned(), "ann@example.org".to_owned()]
      );
    }

    #[test]
    fn a_mailto_link_encodes_subject_and_body() {
      let url = mailto_url(
        &["gus@example.org".to_owned(), "a+b@example.org".to_owned()],
        "Invitation: Plan & review",
        "Line one\nJoin: https://x.example/meeting/a#v=1",
      );
      assert_eq!(
        url,
        "mailto:gus@example.org,a%2Bb@example.org?subject=Invitation%3A%20Plan%20%26%20review\
         &body=Line%20one%0D%0AJoin%3A%20https%3A%2F%2Fx.example%2Fmeeting%2Fa%23v%3D1"
      );
    }

    fn meeting(status: MeetingStatus) -> MeetingResponse {
      let attendee = |maybe_user_id: Option<UserId>, email: &str| MeetingAttendeeResponse {
        maybe_user_id,
        maybe_email: Some(email.to_owned()),
        maybe_name: None,
        rsvp: RsvpStatus::NeedsAction,
        is_sent_by_organizer: false,
      };
      MeetingResponse {
        id: MeetingId::from_snowflake(Snowflake::new(7).unwrap()),
        title: "Review".into(),
        maybe_description: None,
        starts_at: UnixMillis(1_793_867_400_000),
        ends_at: UnixMillis(1_793_871_000_000),
        kind: MeetingKind::Scheduled,
        status,
        has_lobby: true,
        organizer_user_id: UserId::from_snowflake(Snowflake::new(1).unwrap()),
        conversation_id: ConversationId::from_snowflake(Snowflake::new(9).unwrap()),
        maybe_space: None,
        join_url: "https://chat.example.com/meeting/tok".into(),
        maybe_recurrence: None,
        is_occurrence_cancelled: false,
        is_occurrence_holiday: false,
        can_host_lobby: false,
        maybe_invited_space: None,
        maybe_space_answers: None,
        maybe_occurrence_of: None,
        co_host_user_ids: Vec::new(),
        attendees: vec![
          attendee(None, "gus@example.org"),
          attendee(
            Some(UserId::from_snowflake(Snowflake::new(2).unwrap())),
            "member@example.com",
          ),
          attendee(None, "ann@example.org"),
        ],
        undelivered_invitations: Vec::new(),
      }
    }

    fn parts() -> MeetingInvitationResponse {
      MeetingInvitationResponse {
        uid: "7@chat.example.com".into(),
        sequence: 4,
        organizer_email: "olive@example.com".into(),
        maybe_organizer_name: Some("Olive".into()),
        time_zone: "Europe/Berlin".into(),
        maybe_recurrence_rule: None,
        excluded_starts: Vec::new(),
        brand_name: "Brand A".into(),
        maybe_help_url: None,
        maybe_link_color: None,
      }
    }
  }

  const GOLDEN_REQUEST: &str = "BEGIN:VCALENDAR\r
METHOD:REQUEST\r
PRODID:-//TeamCraft//Meetings//EN\r
VERSION:2.0\r
CALSCALE:GREGORIAN\r
BEGIN:VTIMEZONE\r
TZID:Asia/Tokyo\r
BEGIN:STANDARD\r
DTSTART:20250101T090000\r
TZOFFSETFROM:+0900\r
TZOFFSETTO:+0900\r
TZNAME:JST\r
END:STANDARD\r
END:VTIMEZONE\r
BEGIN:VEVENT\r
ORGANIZER;CN=Olive Organizer:mailto:olive@example.com\r
ATTENDEE;CN=\"Guest, Gus\";ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:gus@example.org\r
DESCRIPTION;LANGUAGE=en:________________________________________________________________________________\\nTeamCraft meeting\\nJoin meeting: https://chat.example.com/meeting/abc#v=12\\n________________________________________________________________________________\\n\r
UID:42@chat.example.com\r
SUMMARY;LANGUAGE=en:Sprint review\r
DTSTART;TZID=Asia/Tokyo:20261105T183000\r
DTEND;TZID=Asia/Tokyo:20261105T193000\r
CLASS:PUBLIC\r
PRIORITY:5\r
DTSTAMP:20261101T080000Z\r
TRANSP:OPAQUE\r
STATUS:CONFIRMED\r
SEQUENCE:2\r
LOCATION;LANGUAGE=en:TeamCraft meeting\r
URL:https://chat.example.com/meeting/abc#v=12\r
X-MICROSOFT-CDO-APPT-SEQUENCE:2\r
X-MICROSOFT-CDO-BUSYSTATUS:TENTATIVE\r
X-MICROSOFT-CDO-INTENDEDSTATUS:BUSY\r
X-MICROSOFT-CDO-ALLDAYEVENT:FALSE\r
X-MICROSOFT-CDO-IMPORTANCE:1\r
X-MICROSOFT-CDO-INSTTYPE:0\r
X-MICROSOFT-DONOTFORWARDMEETING:FALSE\r
X-MICROSOFT-DISALLOW-COUNTER:FALSE\r
X-MICROSOFT-ISRESPONSEREQUESTED:TRUE\r
X-TEAMCRAFT-MEETING-URL:https://chat.example.com/meeting/abc#v=12\r
BEGIN:VALARM\r
TRIGGER;RELATED=START:-PT15M\r
ACTION:DISPLAY\r
DESCRIPTION:Sprint review\r
END:VALARM\r
END:VEVENT\r
END:VCALENDAR\r
";

  fn invitation() -> MeetingInvitation {
    MeetingInvitation {
      method: InvitationMethod::Request,
      is_update: false,
      uid: "42@chat.example.com".into(),
      sequence: 2,
      stamp: at("2026-11-01T08:00:00Z"),
      title: "Sprint review".into(),
      maybe_description: Some("Agenda\nitem".into()),
      starts_at: at("2026-11-05T09:30:00Z"),
      ends_at: at("2026-11-05T10:30:00Z"),
      zone: "Europe/Berlin".into(),
      maybe_recurrence_rule: None,
      excluded_starts: Vec::new(),
      maybe_recurrence_id: None,
      join_url: "https://chat.example.com/meeting/abc#v=12".into(),
      maybe_meeting_code: None,
      maybe_options_url: Some("https://chat.example.com/meeting/42".into()),
      maybe_help_url: Some("https://help.example.com/guests".into()),
      maybe_link_color: None,
      maybe_reminder: None,
      organizer: InvitationPerson {
        email: "olive@example.com".into(),
        maybe_name: Some("Olive Organizer".into()),
      },
      attendees: vec![InvitationAttendee {
        person: InvitationPerson {
          email: "gus@example.org".into(),
          maybe_name: Some("Guest, Gus".into()),
        },
        rsvp: RsvpStatus::NeedsAction,
      }],
      language: MailLanguage::En,
      brand_name: "TeamCraft".into(),
    }
  }

  fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
  }

  fn unfold(ics: &str) -> String {
    ics.replace("\r\n ", "")
  }
}
