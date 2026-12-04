//! Where the calendar stands: its view and the day it shows. Shared by the calendar area and its
//! list in the sidebar's place (the small month there moves the area), which are separate views.
//!
//! The app provides only a slot ([`CalendarNavSlot`]); the calendar's own code fills it the first
//! time it opens. Today's date needs the time zone database, which a page that never shows the
//! calendar (a guest's meeting, a signed-in first visit) doesn't download (docs/performance.md,
//! "Web bundle size").

use jiff::civil::Date;
use leptos::prelude::*;
use teamcraft_client_api::calendar::screen::{CalendarViewKind, day_at, zone_or_utc};

use crate::clock::{local_time_zone, now_ms};

/// The calendar's view and a day of the range it shows; one for the signed-in app.
#[derive(Clone, Copy)]
pub struct CalendarNav {
  pub kind: RwSignal<CalendarViewKind>,
  /// A day of the range shown; the view decides the range around it.
  pub anchor: RwSignal<Date>,
}

/// Where the signed-in app keeps its [`CalendarNav`] once the calendar first opened, with the
/// app's owner, so the view and day outlive the calendar's views (they are the app's, not theirs).
#[derive(Clone)]
pub struct CalendarNavSlot {
  owner: Owner,
  maybe_nav: StoredValue<Option<CalendarNav>>,
}

impl CalendarNav {
  pub fn new() -> Self {
    Self {
      kind: RwSignal::new(CalendarViewKind::WorkWeek),
      anchor: RwSignal::new(today()),
    }
  }

  /// The signed-in app's calendar position, made on first use; a fresh one without the app's slot
  /// (tests, a view on its own).
  pub fn current() -> Self {
    match use_context::<CalendarNavSlot>() {
      Some(slot) => slot.nav(),
      None => Self::new(),
    }
  }
}

impl Default for CalendarNav {
  fn default() -> Self {
    Self::new()
  }
}

impl CalendarNavSlot {
  /// An empty slot owned by the current (the app's) owner.
  pub fn new() -> Self {
    Self {
      owner: Owner::current().unwrap_or_else(Owner::new),
      maybe_nav: StoredValue::new(None),
    }
  }

  fn nav(&self) -> CalendarNav {
    if let Some(nav) = self.maybe_nav.get_value() {
      return nav;
    }
    let nav = self.owner.with(CalendarNav::new);
    self.maybe_nav.set_value(Some(nav));
    nav
  }
}

impl Default for CalendarNavSlot {
  fn default() -> Self {
    Self::new()
  }
}

/// Today in the device's time zone.
pub fn today() -> Date {
  day_at(now_ms(), &zone_or_utc(local_time_zone().as_deref()))
}
