//! The iMIP method of a mail and the small part of iCalendar parsing needed for RSVP replies (RFC
//! 6047). The invitations themselves are written by the apps' and the server's one invitation
//! builder (`teamcraft_client_api::calendar::invitation`); content lines are the calendar engine's.

use teamcraft_client_api::calendar::ical::{self as engine, Component, IcalError, ParseLimits, Property};
use teamcraft_client_api::calendar::invitation::InvitationMethod;
use teamcraft_proto::RsvpStatus;

/// An iMIP REPLY is short: one event, one attendee (RFC 5546 §3.2.3).
const MAX_REPLY_LINES: usize = 200;
const MAX_REPLY_BYTES: usize = 64 * 1024;

/// The iMIP method (RFC 5546) of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
  Request,
  Cancel,
}

impl From<Method> for InvitationMethod {
  fn from(method: Method) -> Self {
    match method {
      Method::Request => Self::Request,
      Method::Cancel => Self::Cancel,
    }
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
  use super::*;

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
    fn a_request_is_not_a_reply() {
      assert_eq!(
        parse_reply(&REPLY.replace("METHOD:REPLY", "METHOD:REQUEST")),
        Err(ReplyError::NotAReply)
      );
    }
  }
}
