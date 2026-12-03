//! `VTIMEZONE` components generated from the bundled zone database (RFC 5545 §3.6.5), for the IANA
//! zones TeamCraft writes: CalDAV objects for tools (docs/calendar.md §7.1) and meeting invitations
//! (docs/meetings.md, "Invitations from your own mail"). Most tools resolve IANA names themselves,
//! some (Outlook) only read the zone the object carries.

use jiff::Timestamp;
use jiff::tz::{Dst, TimeZone};

use super::ical::{self, Component, Property};
use super::time::{format_date_time, named};

/// Zone transitions written into one generated `VTIMEZONE`.
pub const MAX_TRANSITIONS: usize = 64;
/// Years of transitions a generated `VTIMEZONE` covers past the later of the object's last start
/// and now.
const ZONE_YEARS_AHEAD: i16 = 3;

/// A `VTIMEZONE` for an IANA zone: its transitions from the year before `first_year` (or now) until
/// a few years past the later of that and now, at most [`MAX_TRANSITIONS`]; a zone without
/// transitions there gets one observance. `None` for a name that isn't an IANA zone.
pub fn vtimezone(tzid: &str, maybe_first_year: Option<i16>, now: Timestamp) -> Option<Component> {
  let zone = named(tzid)?;
  let this_year = TimeZone::UTC.to_datetime(now).year();
  let first_year = maybe_first_year.unwrap_or(this_year).clamp(1900, 2400);
  let from = year_start(first_year.saturating_sub(1))?;
  let until = year_start(first_year.max(this_year).saturating_add(ZONE_YEARS_AHEAD))?;
  let mut component = Component::new("VTIMEZONE");
  component.properties.push(Property::new("TZID", tzid));
  let initial = zone.to_offset_info(from);
  let mut offset_before = initial.offset();
  component.components.push(observance(
    initial.dst(),
    TimeZone::fixed(offset_before).to_datetime(from),
    offset_before.seconds(),
    offset_before.seconds(),
    initial.abbreviation(),
  ));
  for transition in zone
    .following(from)
    .take_while(|transition| transition.timestamp() < until)
    .take(MAX_TRANSITIONS)
  {
    let local = TimeZone::fixed(offset_before).to_datetime(transition.timestamp());
    component.components.push(observance(
      transition.dst(),
      local,
      offset_before.seconds(),
      transition.offset().seconds(),
      transition.abbreviation(),
    ));
    offset_before = transition.offset();
  }
  Some(component)
}

fn observance(
  dst: Dst,
  local: jiff::civil::DateTime,
  from_seconds: i32,
  to_seconds: i32,
  name: &str,
) -> Component {
  let mut block = Component::new(if dst.is_dst() { "DAYLIGHT" } else { "STANDARD" });
  block
    .properties
    .push(Property::new("DTSTART", format_date_time(local, false)));
  block
    .properties
    .push(Property::new("TZOFFSETFROM", utc_offset(from_seconds)));
  block
    .properties
    .push(Property::new("TZOFFSETTO", utc_offset(to_seconds)));
  if !name.is_empty() {
    block
      .properties
      .push(Property::new("TZNAME", ical::escape_text(name)));
  }
  block
}

/// `+0100`, `-0430`, `+053028` (RFC 5545 `utc-offset`).
fn utc_offset(seconds: i32) -> String {
  let sign = if seconds < 0 { '-' } else { '+' };
  let magnitude = seconds.unsigned_abs();
  let (hours, minutes, rest) = (magnitude / 3600, magnitude / 60 % 60, magnitude % 60);
  if rest == 0 {
    format!("{sign}{hours:02}{minutes:02}")
  } else {
    format!("{sign}{hours:02}{minutes:02}{rest:02}")
  }
}

fn year_start(year: i16) -> Option<Timestamp> {
  TimeZone::UTC
    .to_timestamp(jiff::civil::date(year, 1, 1).to_datetime(jiff::civil::Time::midnight()))
    .ok()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn generated_zones_list_their_transitions() {
    let zone = vtimezone("Europe/Berlin", Some(2026), now()).unwrap();
    let blocks = &zone.components;
    assert!(blocks.len() > 4 && blocks.len() <= MAX_TRANSITIONS + 1);
    let first_daylight = blocks.iter().find(|block| block.name == "DAYLIGHT").unwrap();
    assert_eq!(
      first_daylight.property("DTSTART").unwrap().value,
      "20250330T020000"
    );
    assert_eq!(first_daylight.property("TZOFFSETFROM").unwrap().value, "+0100");
    assert_eq!(first_daylight.property("TZOFFSETTO").unwrap().value, "+0200");
    let tokyo = vtimezone("Asia/Tokyo", None, now()).unwrap();
    assert_eq!(tokyo.components.len(), 1);
    assert!(vtimezone("Not/AZone", None, now()).is_none());
    assert_eq!(utc_offset(-16_200), "-0430");
    assert_eq!(utc_offset(19_800 + 28), "+053028");
  }

  fn now() -> Timestamp {
    "2026-11-01T00:00:00Z".parse().unwrap()
  }
}
