//! CalDAV request bodies (docs/calendar.md §7.1): the hardened XML parser and the PROPFIND,
//! PROPPATCH and REPORT readers on top of it. Nothing may panic, loop or grow past the limits.
#![no_main]

use libfuzzer_sys::fuzz_target;
use teamcraft_server::dav::request::{Propfind, Report, proppatch_names};
use teamcraft_server::dav::xml::{XmlLimits, parse};

fuzz_target!(|data: &[u8]| {
  let limits = XmlLimits::default();
  if let Ok(root) = parse(data, &limits) {
    assert!(root.name.len() <= 256);
  }
  let _ = Propfind::parse(data);
  let _ = proppatch_names(data);
  if let Ok(Report::CalendarQuery { filter, .. }) = Report::parse(data)
    && let Some(range) = filter.maybe_range
  {
    let _ = range.overlaps(range.start_or_min(), range.end_or_max());
  }
});
