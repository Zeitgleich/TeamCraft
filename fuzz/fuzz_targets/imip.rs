//! iCalendar handling of meetings: parsing a received iMIP REPLY (untrusted mail), and rendering
//! invitations from user-controlled strings with the shared invitation builder. Rendering must never
//! let a field break out of its line (CR/LF injection) or produce lines over the fold limit.
#![no_main]

use arbitrary::Arbitrary;
use jiff::Timestamp;
use libfuzzer_sys::fuzz_target;
use teamcraft_client_api::calendar::invitation::{
  InvitationAttendee, InvitationMethod, InvitationPerson, MeetingInvitation,
};
use teamcraft_proto::{MailLanguage, RsvpStatus};
use teamcraft_server::meetings::ical::parse_reply;

#[derive(Debug, Arbitrary)]
struct Input<'a> {
  reply: &'a str,
  uid: &'a str,
  summary: &'a str,
  description: &'a str,
  join_url: &'a str,
  organizer_email: &'a str,
  organizer_name: &'a str,
  attendee_email: &'a str,
  attendee_name: &'a str,
  brand: &'a str,
  zone: &'a str,
  starts: i32,
  length: u16,
  excluded: Vec<i32>,
  maybe_recurrence_id: Option<i32>,
  is_cancel: bool,
}

fuzz_target!(|input: Input<'_>| {
  let _ = parse_reply(input.reply);

  let at = |minutes: i32| Timestamp::from_second(i64::from(minutes) * 60).unwrap();
  let start = at(input.starts);
  let person = |email: &str, name: &str| InvitationPerson {
    email: email.to_owned(),
    maybe_name: Some(name.to_owned()),
  };
  let invitation = MeetingInvitation {
    method: if input.is_cancel {
      InvitationMethod::Cancel
    } else {
      InvitationMethod::Request
    },
    is_update: false,
    uid: input.uid.to_owned(),
    sequence: 1,
    stamp: start,
    title: input.summary.to_owned(),
    maybe_description: Some(input.description.to_owned()),
    starts_at: start,
    ends_at: Timestamp::from_second(start.as_second() + (i64::from(input.length) + 1) * 60).unwrap(),
    zone: input.zone.to_owned(),
    maybe_recurrence_rule: None,
    excluded_starts: input.excluded.iter().copied().map(at).collect(),
    maybe_recurrence_id: input.maybe_recurrence_id.map(at),
    join_url: input.join_url.to_owned(),
    maybe_meeting_code: None,
    maybe_options_url: None,
    maybe_help_url: None,
    maybe_link_color: None,
    maybe_reminder: None,
    organizer: person(input.organizer_email, input.organizer_name),
    attendees: vec![InvitationAttendee {
      person: person(input.attendee_email, input.attendee_name),
      rsvp: RsvpStatus::NeedsAction,
    }],
    language: MailLanguage::En,
    brand_name: input.brand.to_owned(),
  };
  let ics = invitation.to_ics();
  // Every physical line ends in CRLF, none is longer than 75 octets, and no bare CR or LF exists.
  assert!(ics.ends_with("\r\n"));
  for line in ics.strip_suffix("\r\n").unwrap().split("\r\n") {
    assert!(line.len() <= 75, "{} octets: {line:?}", line.len());
    assert!(!line.contains(['\r', '\n']), "{line:?}");
  }
  // And a rendered invitation is never mistaken for a reply (METHOD is REQUEST or CANCEL).
  assert!(parse_reply(&ics).is_err());
  // The mail bodies render whatever the strings are.
  let _ = invitation.plain_body(Some(input.description));
  let _ = invitation.html_body(Some(input.description));
});
