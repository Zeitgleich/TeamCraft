//! Meeting invitations (docs/meetings.md, "Invitations from your own mail"): the iCalendar object
//! (iMIP, RFC 6047 / RFC 5546) and the plain and HTML mail body of one meeting. One implementation
//! for the server's invitation mail and for the invitation an organizer sends from their own mail
//! program through the apps, so both look the same and calendars match them by `UID` and
//! `SEQUENCE`.
//!
//! The wording comes from the caller ([`InvitationTexts`]): the apps take it from their i18n
//! files in the organizer's language, the server from its English defaults. Times are written in
//! the organizer's zone with a generated `VTIMEZONE`, so a series keeps its wall-clock time across a
//! daylight-saving change in every calendar.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use teamcraft_proto::{
  MeetingInvitationResponse, MeetingResponse, MeetingStatus, RsvpStatus, is_brand_hex_color,
};
use thiserror::Error;

use super::ical::{Component, Property, escape_text};
use super::time::{format_date_time, named};
use super::vtimezone::vtimezone;

/// `PRODID` of the invitations TeamCraft writes.
const PRODUCT_ID: &str = "-//TeamCraft//Meetings//EN";
/// The file name of the invitation attached to a mail.
pub const INVITATION_FILE_NAME: &str = "invite.ics";
/// The media type of the attached invitation, without the method.
pub const INVITATION_MEDIA_TYPE: &str = "text/calendar";
/// Links in the HTML body when the brand names no colour of its own.
const DEFAULT_LINK_COLOR: &str = "#005dfc";
/// The separator lines of the plain body.
const SEPARATOR: &str = "________________________________________________________________________________";
/// The reminder an invitation asks the invitee's calendar for.
const REMINDER_MINUTES: i64 = 15;
/// Font stack of the HTML body: the system fonts every mail program has.
const FONT_STACK: &str = "-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif";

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

/// The wording of an invitation in one language; the caller fills in the brand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationTexts {
  /// BCP 47 tag of the language (`LANGUAGE` of the text properties), e.g. `en`.
  pub language: String,
  /// "TeamCraft meeting": the heading of the meeting block and the event's `LOCATION`.
  pub meeting_heading: String,
  /// "Join:" before the join link.
  pub join_label: String,
  /// "Need help?" (links the help page, when there is one).
  pub help_label: String,
  /// "For organizers: Meeting options" (opens the meeting in the app).
  pub options_label: String,
}

/// Everything an invitation says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingInvitation {
  pub method: InvitationMethod,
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
  /// Where the organizer opens the meeting in the app ("Meeting options").
  pub maybe_options_url: Option<String>,
  /// The instance's help page for guests.
  pub maybe_help_url: Option<String>,
  /// `#rrggbb` of the links in the HTML body (the brand's accent); a default without one.
  pub maybe_link_color: Option<String>,
  /// A reminder this long before the start (`VALARM`).
  pub maybe_reminder: Option<SignedDuration>,
  pub organizer: InvitationPerson,
  pub attendees: Vec<InvitationAttendee>,
  pub texts: InvitationTexts,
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

impl InvitationTexts {
  /// The server's wording: English, with the brand's name.
  pub fn english(brand_name: &str) -> Self {
    Self {
      language: "en".to_owned(),
      meeting_heading: format!("{brand_name} meeting"),
      join_label: "Join:".to_owned(),
      help_label: "Need help?".to_owned(),
      options_label: "For organizers: Meeting options".to_owned(),
    }
  }
}

impl MeetingInvitation {
  /// The invitation the organizer sends from their own mail program (docs/meetings.md,
  /// "Invitations from your own mail") to `recipients`, addresses of the meeting's e-mail invitees
  /// (all of them when empty): a cancellation of a cancelled meeting, else a request with the
  /// meeting's current `SEQUENCE`, so a calendar takes it as the newest word. `join_url` is the
  /// meeting's shared guest link as this device verified it.
  pub fn for_own_mail(
    meeting: &MeetingResponse,
    parts: &MeetingInvitationResponse,
    join_url: &str,
    recipients: &[String],
    texts: InvitationTexts,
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
      maybe_options_url: options_url(join_url, &meeting.id.to_string()),
      maybe_help_url: parts.maybe_help_url.clone(),
      maybe_link_color: parts.maybe_link_color.clone(),
      maybe_reminder: Some(SignedDuration::from_mins(REMINDER_MINUTES)),
      organizer: InvitationPerson {
        email: parts.organizer_email.clone(),
        maybe_name: parts.maybe_organizer_name.clone(),
      },
      attendees,
      texts,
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

  /// The plain mail body, which is also the event's `DESCRIPTION`: the meeting's description,
  /// then the meeting block between two separator lines. `maybe_intro` (the server's configured
  /// mail text) goes before it.
  pub fn plain_body(&self, maybe_intro: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(intro) = maybe_intro.map(str::trim_end).filter(|text| !text.is_empty()) {
      out.push_str(intro);
      out.push_str("\n\n");
    }
    if let Some(description) = self.description() {
      out.push_str(description);
      out.push_str("\n\n\n");
    }
    out.push_str(SEPARATOR);
    out.push('\n');
    out.push_str(&self.texts.meeting_heading);
    out.push('\n');
    out.push_str(&format!("{} {}\n", self.texts.join_label, self.join_url));
    if self.maybe_help_url.is_some() || self.maybe_options_url.is_some() {
      out.push('\n');
    }
    if let Some(url) = &self.maybe_help_url {
      out.push_str(&format!("{} {url}\n", self.texts.help_label));
    }
    if let Some(url) = &self.maybe_options_url {
      out.push_str(&format!("{} {url}\n", self.texts.options_label));
    }
    out.push_str(SEPARATOR);
    out.push('\n');
    out
  }

  /// The HTML mail body with the same content as [`Self::plain_body`]: simple inline styles that
  /// Outlook, Gmail and Apple Mail show alike, in light and dark; no images, nothing loaded from
  /// elsewhere, no tracking. Every text from people is escaped.
  pub fn html_body(&self, maybe_intro: Option<&str>) -> String {
    let link_color = self
      .maybe_link_color
      .as_deref()
      .filter(|color| is_brand_hex_color(color))
      .unwrap_or(DEFAULT_LINK_COLOR);
    let mut out = format!(
      "<!DOCTYPE html>\n<html lang=\"{}\"><head><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\"></head>\n<body style=\"font-family:{FONT_STACK};font-size:14px;line-height:1.45\">\n",
      escape_html(&self.texts.language)
    );
    if let Some(intro) = maybe_intro.map(str::trim_end).filter(|text| !text.is_empty()) {
      out.push_str(&format!("<p>{}</p>\n", paragraph(intro)));
    }
    if let Some(description) = self.description() {
      out.push_str(&format!("<p>{}</p>\n", paragraph(description)));
    }
    out.push_str("<br><br>\n<div style=\"width:100%\">\n");
    out.push_str(&format!("<div style=\"color:#8a8a8a\">{SEPARATOR}</div>\n"));
    out.push_str(&format!(
      "<div style=\"margin-top:20px;margin-bottom:16px\"><b style=\"font-size:20px\">{}</b></div>\n",
      escape_html(&self.texts.meeting_heading)
    ));
    out.push_str(&format!(
      "<div style=\"margin-bottom:16px\"><b style=\"font-size:16px\">{}</b> {}</div>\n",
      escape_html(&self.texts.join_label),
      link(
        &self.join_url,
        &self.join_url,
        link_color,
        "font-size:16px;font-weight:600"
      )
    ));
    let mut footer = Vec::new();
    if let Some(url) = &self.maybe_help_url {
      footer.push(link(url, &self.texts.help_label, link_color, ""));
    }
    if let Some(url) = &self.maybe_options_url {
      footer.push(link(url, &self.texts.options_label, link_color, ""));
    }
    if !footer.is_empty() {
      out.push_str("<hr style=\"border:0;border-top:1px solid #d0d0d0;margin:16px 0\">\n");
      out.push_str(&format!(
        "<div style=\"color:#6b6b6b;font-size:13px\">{}</div>\n",
        footer.join(" | ")
      ));
    }
    out.push_str(&format!(
      "<div style=\"color:#8a8a8a;margin-top:16px\">{SEPARATOR}</div>\n</div>\n</body></html>\n"
    ));
    out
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
    let language = self.texts.language.as_str();
    let plain = self.plain_body(None);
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
      Property::new("LOCATION", escape_text(&self.texts.meeting_heading))
        .with_parameter("LANGUAGE", language),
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
    properties.push(
      Property::new("X-ALT-DESC", escape_text(&self.html_body(None))).with_parameter("FMTTYPE", "text/html"),
    );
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

/// A link for the HTML body; a value that isn't an http(s) URL stays text.
fn link(url: &str, text: &str, color: &str, style: &str) -> String {
  let is_web = url.starts_with("https://") || url.starts_with("http://");
  if !is_web {
    return escape_html(text);
  }
  format!(
    "<a href=\"{}\" style=\"color:{color};text-decoration:underline;{style}\">{}</a>",
    escape_html(url),
    escape_html(text)
  )
}

/// Text as an HTML paragraph's content: escaped, line breaks kept.
fn paragraph(text: &str) -> String {
  escape_html(text).replace("\r\n", "\n").replace('\n', "<br>\n")
}

fn escape_html(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for character in text.chars() {
    match character {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      other => out.push(other),
    }
  }
  out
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
      assert!(ics.contains("Join: https://chat.example.com/meeting/abc#v=12\\n"));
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
    fn the_plain_body_has_description_block_and_links() {
      let body = invitation().plain_body(None);
      assert_eq!(
        body,
        format!(
          "Agenda\nitem\n\n\n{SEPARATOR}\nTeamCraft meeting\nJoin: https://chat.example.com/meeting/abc#v=12\n\n\
           Need help? https://help.example.com/guests\n\
           For organizers: Meeting options https://chat.example.com/meeting/42\n{SEPARATOR}\n"
        )
      );
    }

    #[test]
    fn an_intro_comes_first_and_missing_parts_are_left_out() {
      let mut data = invitation();
      data.maybe_description = Some("   ".into());
      data.maybe_help_url = None;
      data.maybe_options_url = None;
      let body = data.plain_body(Some("Olive invites you.\n"));
      assert_eq!(
        body,
        format!(
          "Olive invites you.\n\n{SEPARATOR}\nTeamCraft meeting\nJoin: https://chat.example.com/meeting/abc#v=12\n{SEPARATOR}\n"
        )
      );
    }

    #[test]
    fn the_html_body_escapes_what_people_wrote() {
      let mut data = invitation();
      data.maybe_description = Some("<script>alert(1)</script> & \"x\"\nnext".into());
      data.texts.meeting_heading = "<b>Brand</b> meeting".into();
      let html = data.html_body(Some("Hi <you>"));
      assert!(!html.contains("<script>"));
      assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;x&quot;<br>\nnext"));
      assert!(html.contains("&lt;b&gt;Brand&lt;/b&gt; meeting"));
      assert!(html.contains("<p>Hi &lt;you&gt;</p>"));
    }

    #[test]
    fn the_html_body_links_only_web_addresses_and_loads_nothing() {
      let mut data = invitation();
      data.maybe_help_url = Some("javascript:alert(1)".into());
      data.join_url = "https://chat.example.com/meeting/a\"b".into();
      let html = data.html_body(None);
      assert!(!html.contains("href=\"javascript:"));
      assert!(html.contains("href=\"https://chat.example.com/meeting/a&quot;b\""));
      assert!(!html.contains("<img") && !html.contains("<link") && !html.contains("src="));
      assert!(html.contains("color:#005dfc"));
    }

    #[test]
    fn the_brand_colour_colours_the_links_when_it_is_one() {
      let mut data = invitation();
      data.maybe_link_color = Some("#0b7f78".into());
      assert!(data.html_body(None).contains("color:#0b7f78"));
      data.maybe_link_color = Some("red;background:url(x)".into());
      let html = data.html_body(None);
      assert!(html.contains("color:#005dfc") && !html.contains("url(x)"));
    }

    #[test]
    fn the_wording_is_the_callers() {
      let mut data = invitation();
      data.texts = InvitationTexts {
        language: "de".into(),
        meeting_heading: "TeamCraft-Besprechung".into(),
        join_label: "Teilnehmen:".into(),
        help_label: "Hilfe?".into(),
        options_label: "Für Organisatoren: Besprechungsoptionen".into(),
      };
      let body = data.plain_body(None);
      assert!(body.contains("TeamCraft-Besprechung\nTeilnehmen: https://"));
      let ics = unfold(&data.to_ics());
      assert!(ics.contains("LOCATION;LANGUAGE=de:TeamCraft-Besprechung"));
      assert!(data.html_body(None).contains("<html lang=\"de\">"));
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
        InvitationTexts::english("Brand A"),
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
        InvitationTexts::english("TeamCraft"),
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
        InvitationTexts::english("TeamCraft"),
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
DESCRIPTION;LANGUAGE=en:________________________________________________________________________________\\nTeamCraft meeting\\nJoin: https://chat.example.com/meeting/abc#v=12\\n________________________________________________________________________________\\n\r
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
      texts: InvitationTexts::english("TeamCraft"),
    }
  }

  fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
  }

  fn unfold(ics: &str) -> String {
    ics.replace("\r\n ", "")
  }
}
