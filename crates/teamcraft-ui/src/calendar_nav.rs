//! Where the calendar stands: its view and the day it shows. Shared by the calendar area and its
//! list in the sidebar's place (the small month there moves the area), which are separate views.

use jiff::civil::Date;
use leptos::prelude::*;
use teamcraft_client_api::calendar::screen::{CalendarViewKind, day_at, zone_or_utc};

use crate::clock::{local_time_zone, now_ms};

/// The calendar's view and a day of the range it shows; provided once for the signed-in app.
#[derive(Clone, Copy)]
pub struct CalendarNav {
  pub kind: RwSignal<CalendarViewKind>,
  /// A day of the range shown; the view decides the range around it.
  pub anchor: RwSignal<Date>,
}

impl CalendarNav {
  pub fn new() -> Self {
    Self {
      kind: RwSignal::new(CalendarViewKind::WorkWeek),
      anchor: RwSignal::new(today()),
    }
  }
}

impl Default for CalendarNav {
  fn default() -> Self {
    Self::new()
  }
}

/// Today in the device's time zone.
pub fn today() -> Date {
  day_at(now_ms(), &zone_or_utc(local_time_zone().as_deref()))
}
