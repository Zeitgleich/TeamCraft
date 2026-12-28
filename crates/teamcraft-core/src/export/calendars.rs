//! Calendars in the personal export (docs/data-export.md §1.1, docs/calendar.md §9.2): one
//! iCalendar file per personal calendar and per team calendar the user reads, written from what
//! this device opened (never from the server's ciphertext), with the A2b iCalendar writer.

use std::collections::HashSet;

use teamcraft_client_api::calendar::ical::{Component, ParseLimits, Property, escape_text};
use teamcraft_client_api::calendar::mapping::{CalendarObject, entry_to_component};
use teamcraft_proto::{CalendarId, CalendarKind};

use super::format::{MAX_NAME_BYTES, ROOT};
use crate::calendar_store::{StoredCalendar, StoredObject};
use crate::file_name::safe_file_name;

/// Where the calendar goes: `calendars/<id>-<name>.ics`, the ID first so two calendars of one
/// name stay apart.
pub fn calendar_path(calendar: CalendarId, name: &str) -> String {
  if name.trim().is_empty() {
    return format!("{ROOT}/calendars/{calendar}.ics");
  }
  format!(
    "{ROOT}/calendars/{calendar}-{}.ics",
    safe_file_name(name, MAX_NAME_BYTES)
  )
}

/// Whether the export takes the calendar: every personal calendar of the user, and team calendars
/// and calendars shared with the user that this device can open (not those still waiting for
/// access).
pub fn is_exported(calendar: &StoredCalendar) -> bool {
  match calendar.server.kind {
    CalendarKind::Personal => calendar.is_own_personal() || !calendar.is_waiting_for_access,
    CalendarKind::Team | CalendarKind::Workspace => !calendar.is_waiting_for_access,
    _ => false,
  }
}

/// The calendar's name in the file; the default calendar's (empty on the server) is the account's
/// display name, else the UI's word.
pub fn calendar_name(calendar: &StoredCalendar, account_name: &str, default_name: &str) -> String {
  let name = calendar.shown_name(account_name);
  if name.is_empty() {
    default_name.to_owned()
  } else {
    name
  }
}

/// The whole `VCALENDAR` of one calendar: its live entries with the time zones they name, each
/// zone once. Tombstones and objects this device couldn't open are left out.
pub fn calendar_file(name: &str, objects: &[StoredObject]) -> String {
  let mut root = Component::new("VCALENDAR");
  root.properties.push(Property::new("VERSION", "2.0"));
  root
    .properties
    .push(Property::new("PRODID", "-//TeamCraft//Data export//EN"));
  root.properties.push(Property::new("CALSCALE", "GREGORIAN"));
  if !name.is_empty() {
    root
      .properties
      .push(Property::new("X-WR-CALNAME", escape_text(name)));
  }
  let mut zones = HashSet::new();
  for object in objects {
    if object.is_deleted || object.maybe_parked.is_some() {
      continue;
    }
    let Some(text) = object.maybe_ical.as_deref() else {
      continue;
    };
    let Ok(parsed) = CalendarObject::parse(text, &ParseLimits::default()) else {
      tracing::debug!(calendar_id = %object.calendar_id, "an object left out of the export doesn't parse");
      continue;
    };
    for zone in parsed.time_zones {
      let maybe_id = zone.property("TZID").map(Property::text);
      if maybe_id.is_none_or(|id| zones.insert(id)) {
        root.components.push(zone);
      }
    }
    root
      .components
      .extend(parsed.entries.iter().map(entry_to_component));
  }
  root.to_ical()
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::Id;

  use super::*;

  #[test]
  fn paths_name_the_calendar_and_stay_in_one_folder() {
    let id = CalendarId::from_snowflake(teamcraft_proto::Snowflake::new(42).unwrap());
    assert_eq!(
      calendar_path(id, "Team / Sales"),
      "teamcraft-export/calendars/42-Team _ Sales.ics"
    );
    assert_eq!(calendar_path(id, " "), "teamcraft-export/calendars/42.ics");
  }

  #[test]
  fn an_empty_calendar_is_still_a_calendar() {
    let text = calendar_file("Private", &[]);
    assert!(text.starts_with("BEGIN:VCALENDAR\r\n"));
    assert!(text.contains("X-WR-CALNAME:Private\r\n"));
    assert!(text.ends_with("END:VCALENDAR\r\n"));
  }
}
