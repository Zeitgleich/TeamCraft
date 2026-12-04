//! What a CalDAV tool `PUT`s (docs/calendar.md §7.1): checking and splitting into stored objects,
//! and putting them back together for a `GET`. Nothing may panic; what was accepted splits again
//! the same way after assembling.
#![no_main]

use jiff::Timestamp;
use libfuzzer_sys::fuzz_target;
use teamcraft_server::dav::ical::{assemble, put_limits, split_resource};

fuzz_target!(|data: &[u8]| {
  let Ok(text) = std::str::from_utf8(data) else {
    return;
  };
  let limits = put_limits(64 * 1024);
  let Ok(resource) = split_resource(text, &limits) else {
    return;
  };
  let parts: Vec<&str> = resource.parts.iter().map(|part| part.ical.as_str()).collect();
  let assembled = assemble(&parts, Timestamp::UNIX_EPOCH);
  let again = split_resource(&assembled, &put_limits(1024 * 1024)).expect("an assembled object splits again");
  assert_eq!(again.uid, resource.uid);
  assert_eq!(again.parts.len(), resource.parts.len());
});
