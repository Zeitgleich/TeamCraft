//! iCalendar (RFC 5545) objects of meetings for iMIP (RFC 6047) mail, and the small part of parsing
//! needed for RSVP replies. Content lines, escaping and folding are the calendar engine's
//! (`teamcraft_client_api::calendar::ical`, one implementation for the apps and the server).

use teamcraft_client_api::calendar::ical::{self as engine, Component, IcalError, ParseLimits, Property};
use teamcraft_proto::RsvpStatus;
use time::OffsetDateTime;

const PRODUCT_ID: &str = "-//TeamCraft//Meetings//EN";
/// An iMIP REPLY is short: one event, one attendee (RFC 5546 §3.2.3).
const MAX_REPLY_LINES: usize = 200;
const MAX_REPLY_BYTES: usize = 64 * 1024;

/// The iMIP method (RFC 5546) of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
  Request,
  Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventStatus {
  Confirmed,
  Cancelled,
}

/// One person on the event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPerson {
  pub email: String,
  pub maybe_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventAttendee {
  pub person: EventPerson,
  pub rsvp: RsvpStatus,
}

/// Everything a VEVENT of a meeting carries.
#[derive(Debug, Clone)]
pub struct EventData<'a> {
  pub uid: &'a str,
  pub sequence: i32,
  pub stamp: OffsetDateTime,
  pub summary: &'a str,
  pub maybe_description: Option<&'a str>,
  pub starts_at: OffsetDateTime,
  pub ends_at: OffsetDateTime,
  /// RRULE value without the property name, for example `FREQ=WEEKLY;COUNT=4`.
  pub maybe_recurrence_rule: Option<&'a str>,
  /// Cancelled occurrences of the series (`EXDATE`), by their start in the series.
  pub excluded_starts: Vec<OffsetDateTime>,
  /// This VEVENT is one occurrence of the series, the one starting at this time in it
  /// (`RECURRENCE-ID`); `starts_at` and `ends_at` are then that occurrence's.
  pub maybe_recurrence_id: Option<OffsetDateTime>,
  pub status: EventStatus,
  /// The join link, put into `URL`, `LOCATION` and the description.
  pub join_url: &'a str,
  pub organizer: EventPerson,
  pub attendees: Vec<EventAttendee>,
}

/// Renders a VCALENDAR with one VEVENT, CRLF line endings, folded lines; `None` renders a plain
/// object without `METHOD`.
pub fn render_event(event: &EventData<'_>, maybe_method: Option<Method>) -> String {
  let mut calendar = Component::new("VCALENDAR");
  calendar.properties.push(Property::new("VERSION", "2.0"));
  calendar.properties.push(Property::new("PRODID", PRODUCT_ID));
  calendar.properties.push(Property::new("CALSCALE", "GREGORIAN"));
  if let Some(method) = maybe_method {
    let name = match method {
      Method::Request => "REQUEST",
      Method::Cancel => "CANCEL",
    };
    calendar.properties.push(Property::new("METHOD", name));
  }
  calendar.components.push(vevent(event));
  calendar.to_ical()
}

fn vevent(event: &EventData<'_>) -> Component {
  let mut vevent = Component::new("VEVENT");
  let properties = &mut vevent.properties;
  properties.push(Property::new("UID", plain(event.uid)));
  if let Some(recurrence_id) = event.maybe_recurrence_id {
    properties.push(Property::new("RECURRENCE-ID", format_utc(recurrence_id)));
  }
  properties.push(Property::new("DTSTAMP", format_utc(event.stamp)));
  properties.push(Property::new("DTSTART", format_utc(event.starts_at)));
  properties.push(Property::new("DTEND", format_utc(event.ends_at)));
  properties.push(Property::new("SEQUENCE", event.sequence.to_string()));
  properties.push(Property::new("SUMMARY", engine::escape_text(event.summary)));
  let description = match event.maybe_description {
    Some(text) if !text.is_empty() => format!("{text}\n\nJoin: {}", event.join_url),
    _ => format!("Join: {}", event.join_url),
  };
  properties.push(Property::new("DESCRIPTION", engine::escape_text(&description)));
  properties.push(Property::new("LOCATION", engine::escape_text(event.join_url)));
  properties.push(Property::new("URL", plain(event.join_url)));
  if let Some(rule) = event.maybe_recurrence_rule {
    properties.push(Property::new("RRULE", plain(rule)));
    for excluded in &event.excluded_starts {
      properties.push(Property::new("EXDATE", format_utc(*excluded)));
    }
  }
  let status = match event.status {
    EventStatus::Confirmed => "CONFIRMED",
    EventStatus::Cancelled => "CANCELLED",
  };
  properties.push(Property::new("STATUS", status));
  properties.push(person("ORGANIZER", &event.organizer));
  for attendee in &event.attendees {
    properties.push(
      person("ATTENDEE", &attendee.person)
        .with_parameter("PARTSTAT", partstat(&attendee.rsvp))
        .with_parameter("RSVP", "TRUE"),
    );
  }
  vevent
}

/// `ORGANIZER` or `ATTENDEE` with the address and, if there is one, the name (`CN`).
fn person(name: &str, person: &EventPerson) -> Property {
  let property = Property::new(name, format!("mailto:{}", plain(&person.email)));
  let cleaned: String = person
    .maybe_name
    .as_deref()
    .unwrap_or_default()
    .chars()
    .filter(|c| *c != '"' && !c.is_control())
    .collect();
  if cleaned.is_empty() {
    property
  } else {
    property.with_parameter("CN", cleaned)
  }
}

/// An invitee's answer found in a REPLY.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyEntry {
  pub email: String,
  pub rsvp: RsvpStatus,
}

/// The parts of an iMIP REPLY (RFC 5546 §3.2.3) the server acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
  pub uid: String,
  pub entries: Vec<ReplyEntry>,
}

/// Why a calendar object is not a usable reply.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
  #[error("not a calendar object")]
  NotACalendar,
  #[error("the calendar object is not a REPLY")]
  NotAReply,
  #[error("the event has no UID")]
  MissingUid,
  #[error("the reply names no attendee with a valid answer")]
  NoAnswer,
  #[error("a reply carries the answer of exactly one attendee")]
  TooManyAttendees,
  #[error("the calendar object is too long")]
  TooLong,
}

/// Parses an iMIP REPLY: `METHOD:REPLY`, the event's `UID` and its `ATTENDEE` lines with `PARTSTAT`.
pub fn parse_reply(text: &str) -> Result<Reply, ReplyError> {
  let limits = ParseLimits {
    max_bytes: MAX_REPLY_BYTES,
    max_properties: MAX_REPLY_LINES,
    ..ParseLimits::default()
  };
  let calendar = engine::parse(text, &limits).map_err(|error| match error {
    IcalError::TooLarge { .. } | IcalError::Limit(_) => ReplyError::TooLong,
    _ => ReplyError::NotACalendar,
  })?;
  if calendar.name != "VCALENDAR" {
    return Err(ReplyError::NotACalendar);
  }
  let is_reply = calendar
    .property("METHOD")
    .is_some_and(|method| method.value.trim().eq_ignore_ascii_case("REPLY"));
  if !is_reply {
    return Err(ReplyError::NotAReply);
  }
  let events: Vec<&Component> = calendar
    .components
    .iter()
    .filter(|component| component.name == "VEVENT")
    .collect();
  let uid = events
    .iter()
    .find_map(|event| event.property("UID"))
    .map(|uid| uid.value.trim().to_owned())
    .filter(|uid| !uid.is_empty())
    .ok_or(ReplyError::MissingUid)?;
  let attendees: Vec<&Property> = events
    .iter()
    .flat_map(|event| event.properties_named("ATTENDEE"))
    .collect();
  if attendees.len() > 1 {
    return Err(ReplyError::TooManyAttendees);
  }
  let entries: Vec<ReplyEntry> = attendees
    .into_iter()
    .filter_map(|attendee| {
      let rsvp = attendee.parameter("PARTSTAT").and_then(parse_partstat)?;
      let email = attendee
        .value
        .trim()
        .strip_prefix_ignore_case("mailto:")?
        .to_lowercase();
      Some(ReplyEntry { email, rsvp })
    })
    .collect();
  if entries.is_empty() {
    return Err(ReplyError::NoAnswer);
  }
  Ok(Reply { uid, entries })
}

fn parse_partstat(value: &str) -> Option<RsvpStatus> {
  match value.trim().to_ascii_uppercase().as_str() {
    "ACCEPTED" => Some(RsvpStatus::Accepted),
    "DECLINED" => Some(RsvpStatus::Declined),
    "TENTATIVE" => Some(RsvpStatus::Tentative),
    "NEEDS-ACTION" => Some(RsvpStatus::NeedsAction),
    _ => None,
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

/// A value that is not TEXT (URI, UID, mailto address): it cannot be escaped, so control characters
/// that would end the line are dropped. The values come from the server and the identity provider,
/// not from invitees, but a content line must never be breakable by its values.
fn plain(value: &str) -> String {
  value.chars().filter(|c| !c.is_control()).collect()
}

/// `YYYYMMDDTHHMMSSZ`.
fn format_utc(time: OffsetDateTime) -> String {
  let utc = time.to_offset(time::UtcOffset::UTC);
  format!(
    "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
    utc.year(),
    u8::from(utc.month()),
    utc.day(),
    utc.hour(),
    utc.minute(),
    utc.second()
  )
}

trait StripPrefixIgnoreCase {
  fn strip_prefix_ignore_case(&self, prefix: &str) -> Option<&str>;
}

impl StripPrefixIgnoreCase for str {
  fn strip_prefix_ignore_case(&self, prefix: &str) -> Option<&str> {
    let head = self.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &self[prefix.len()..])
  }
}

#[cfg(test)]
mod tests {
  use time::macros::datetime;

  use super::*;

  mod rendering {
    use super::*;

    #[test]
    fn a_request_has_method_times_organizer_and_attendees() {
      let ics = render_event(&event(), Some(Method::Request));

      assert!(ics.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
      assert!(ics.contains("\r\nMETHOD:REQUEST\r\n"));
      assert!(ics.contains("\r\nUID:42@chat.example.com\r\n"));
      assert!(ics.contains("\r\nDTSTART:20261105T093000Z\r\n"));
      assert!(ics.contains("\r\nDTEND:20261105T103000Z\r\n"));
      assert!(ics.contains("\r\nSEQUENCE:2\r\n"));
      assert!(ics.contains("\r\nORGANIZER;CN=Olive Organizer:mailto:olive@example.com\r\n"));
      assert!(
        unfolded(&ics)
          .contains("\r\nATTENDEE;CN=Gus Guest;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:gus@example.org\r\n")
      );
      assert!(ics.contains("\r\nURL:https://chat.example.com/meeting/42\r\n"));
      assert!(ics.ends_with("END:VEVENT\r\nEND:VCALENDAR\r\n"));
    }

    #[test]
    fn plain_objects_have_no_method_and_cancellations_say_so() {
      assert!(!render_event(&event(), None).contains("METHOD"));
      let mut cancelled = event();
      cancelled.status = EventStatus::Cancelled;
      let ics = render_event(&cancelled, Some(Method::Cancel));
      assert!(ics.contains("\r\nMETHOD:CANCEL\r\n") && ics.contains("\r\nSTATUS:CANCELLED\r\n"));
    }

    #[test]
    fn text_is_escaped_and_the_join_link_is_part_of_the_description() {
      let mut data = event();
      data.summary = "Plan; budget, \\ next\nline";
      data.maybe_description = Some("Agenda\nitem");
      let ics = unfolded(&render_event(&data, None));
      assert!(
        ics.contains("SUMMARY:Plan\\; budget\\, \\\\ next\\nline"),
        "{ics}"
      );
      assert!(ics.contains("DESCRIPTION:Agenda\\nitem\\n\\nJoin: https://chat.example.com/meeting/42"));
    }

    #[test]
    fn long_lines_fold_at_75_octets_without_splitting_characters() {
      let mut data = event();
      let title = "Überlänge ".repeat(30);
      data.summary = &title;
      let ics = render_event(&data, None);
      for line in ics.split("\r\n") {
        assert!(line.len() <= 75, "{} octets: {line}", line.len());
      }
      assert!(unfolded(&ics).contains(&format!("SUMMARY:{title}")));
    }

    #[test]
    fn values_that_are_not_text_cannot_break_their_line() {
      // Found by fuzzing: a line break in the join URL ended the URL line.
      let mut data = event();
      data.join_url = "https://x.example/\r\nEND:VEVENT";
      data.uid = "1@x\nSUMMARY:evil";
      data.organizer.email = "o@x.example\r\nATTENDEE:mailto:evil@x.example".into();
      let ics = render_event(&data, None);
      for line in ics.strip_suffix("\r\n").unwrap().split("\r\n") {
        assert!(!line.contains(['\r', '\n']), "{line:?}");
      }
      assert_eq!(
        unfolded(&ics)
          .split("\r\n")
          .filter(|line| *line == "END:VEVENT")
          .count(),
        1
      );
      assert!(!unfolded(&ics).contains("\r\nSUMMARY:evil"));
    }

    #[test]
    fn recurrence_and_odd_names_are_handled() {
      let mut data = event();
      data.maybe_recurrence_rule = Some("FREQ=WEEKLY;COUNT=4");
      data.organizer.maybe_name = Some("Quo\"te\r\nd".into());
      let ics = render_event(&data, None);
      assert!(ics.contains("\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\n"));
      assert!(ics.contains("ORGANIZER;CN=Quoted:mailto:olive@example.com"));
    }

    #[test]
    fn cancelled_occurrences_are_excluded_from_the_series() {
      let mut data = event();
      data.maybe_recurrence_rule = Some("FREQ=DAILY;INTERVAL=1;BYDAY=MO,TU,WE,TH,FR");
      data.excluded_starts = vec![OffsetDateTime::from_unix_timestamp(1_893_830_400).unwrap()];
      let ics = render_event(&data, None);
      assert!(ics.contains("\r\nEXDATE:20300105T080000Z\r\n"));
      assert!(!ics.contains("RECURRENCE-ID"));
    }

    #[test]
    fn one_cancelled_occurrence_names_its_start_in_the_series() {
      let mut data = event();
      data.maybe_recurrence_id = Some(OffsetDateTime::from_unix_timestamp(1_893_830_400).unwrap());
      data.status = EventStatus::Cancelled;
      let ics = render_event(&data, Some(Method::Cancel));
      assert!(ics.contains("\r\nRECURRENCE-ID:20300105T080000Z\r\n"));
      assert!(ics.contains("\r\nSTATUS:CANCELLED\r\n"));
      assert!(!ics.contains("RRULE"));
    }
  }

  mod replies {
    use super::*;

    const REPLY: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:42@chat.example.com\r\n\
      ATTENDEE;PARTSTAT=ACCEPTED;CN=\"Gus Guest\":mailto:Gus@Example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn an_accepting_reply_names_uid_and_lowercased_attendee() {
      assert_eq!(
        parse_reply(REPLY).unwrap(),
        Reply {
          uid: "42@chat.example.com".into(),
          entries: vec![ReplyEntry {
            email: "gus@example.org".into(),
            rsvp: RsvpStatus::Accepted
          }]
        }
      );
    }

    #[test]
    fn folded_lines_and_other_answers_are_understood() {
      let tentative = REPLY.replace("ACCEPTED", "tentative");
      assert_eq!(
        parse_reply(&tentative).unwrap().entries[0].rsvp,
        RsvpStatus::Tentative
      );
      let folded = REPLY.replace("PARTSTAT=ACCEPTED", "PARTSTAT=DECL\r\n INED");
      assert_eq!(
        parse_reply(&folded).unwrap().entries[0].rsvp,
        RsvpStatus::Declined
      );
    }

    #[test]
    fn a_reply_answers_for_one_attendee_and_is_short() {
      let two = REPLY.replace(
        "END:VEVENT",
        "ATTENDEE;PARTSTAT=DECLINED:mailto:bob@example.org\r\nEND:VEVENT",
      );
      assert_eq!(parse_reply(&two), Err(ReplyError::TooManyAttendees));
      let flood = REPLY.replace(
        "END:VEVENT",
        &"ATTENDEE;PARTSTAT=DECLINED:mailto:x@example.org\r\n".repeat(5000),
      );
      assert_eq!(parse_reply(&flood), Err(ReplyError::TooLong));
    }

    #[test]
    fn malformed_input_is_rejected() {
      assert_eq!(parse_reply(""), Err(ReplyError::NotACalendar));
      assert_eq!(parse_reply("hello"), Err(ReplyError::NotACalendar));
      assert_eq!(
        parse_reply(&REPLY.replace("REPLY", "REQUEST")),
        Err(ReplyError::NotAReply)
      );
      assert_eq!(
        parse_reply(&REPLY.replace("UID:42@chat.example.com\r\n", "")),
        Err(ReplyError::MissingUid)
      );
      assert_eq!(
        parse_reply(&REPLY.replace("mailto:", "tel:")),
        Err(ReplyError::NoAnswer)
      );
      assert_eq!(
        parse_reply(&REPLY.replace("ACCEPTED", "MAYBE")),
        Err(ReplyError::NoAnswer)
      );
    }

    #[test]
    fn what_we_render_for_attendees_is_not_a_reply() {
      assert_eq!(
        parse_reply(&render_event(&event(), Some(Method::Request))),
        Err(ReplyError::NotAReply)
      );
    }
  }

  fn event() -> EventData<'static> {
    EventData {
      uid: "42@chat.example.com",
      sequence: 2,
      stamp: datetime!(2026-11-01 08:00 UTC),
      summary: "Sprint review",
      maybe_description: None,
      starts_at: datetime!(2026-11-05 09:30 UTC),
      ends_at: datetime!(2026-11-05 10:30 UTC),
      maybe_recurrence_rule: None,
      excluded_starts: Vec::new(),
      maybe_recurrence_id: None,
      status: EventStatus::Confirmed,
      join_url: "https://chat.example.com/meeting/42",
      organizer: EventPerson {
        email: "olive@example.com".into(),
        maybe_name: Some("Olive Organizer".into()),
      },
      attendees: vec![EventAttendee {
        person: EventPerson {
          email: "gus@example.org".into(),
          maybe_name: Some("Gus Guest".into()),
        },
        rsvp: RsvpStatus::NeedsAction,
      }],
    }
  }

  fn unfolded(ics: &str) -> String {
    ics.replace("\r\n ", "")
  }
}
