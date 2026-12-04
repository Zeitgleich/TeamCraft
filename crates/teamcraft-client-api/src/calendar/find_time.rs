//! "Find a time" in the editor (docs/calendar.md §6.3, §10.2): the invitees' busy times of one day
//! laid out on a compact grid next to the time row, the user's working hours shaded, and the starts
//! at which everybody is free. The apps ask [`day_lookup`] of the backend's `free_busy` and draw
//! [`grid`]; the layout is the same on every platform.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use teamcraft_proto::{BusyKind, UserFreeBusy, UserId};

use super::busy::FreeBusyLookup;
use super::screen::{day_start_ms, minute_of_day_at};
use super::settings::CalendarSettings;

/// Free starts are offered on this step, in minutes.
pub const SLOT_STEP_MINUTES: u32 = 30;
/// The grid shows at least this part of the day (08:00 to 18:00), wider when the working hours or
/// a busy time reach beyond.
const MIN_WINDOW: (u32, u32) = (8 * 60, 18 * 60);
const DAY_MINUTES: u32 = 24 * 60;
const HOUR_MINUTES: u32 = 60;

/// The laid-out day.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindTimeGrid {
  /// The part of the day the grid shows, in minutes after midnight (whole hours).
  pub from_minute: u32,
  pub to_minute: u32,
  /// The user's working hours that day, shaded; `None` on a day off.
  #[serde(rename = "working", default, skip_serializing_if = "Option::is_none")]
  pub maybe_working: Option<MinuteSpan>,
  /// One row per person, in the order asked.
  pub rows: Vec<FindTimeRow>,
  /// Starts (minutes after midnight, on [`SLOT_STEP_MINUTES`]) at which everybody is free for the
  /// entry's length: within the working hours, or the whole window on a day off.
  pub free_starts: Vec<u32>,
}

/// A span of the day in minutes after midnight, `end` after `start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinuteSpan {
  pub start: u32,
  pub end: u32,
}

/// One person's busy times that day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindTimeRow {
  pub user_id: UserId,
  pub blocks: Vec<BusyBlock>,
  /// Later busy times may be missing (a long series).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_truncated: bool,
}

/// A busy time on the grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusyBlock {
  pub span: MinuteSpan,
  pub kind: BusyKind,
}

impl MinuteSpan {
  fn overlaps(self, other: Self) -> bool {
    self.start < other.end && other.start < self.end
  }
}

/// The free/busy question for `day` in `zone`: from its first instant to the next day's.
pub fn day_lookup(day: Date, zone: &TimeZone, users: Vec<UserId>) -> FreeBusyLookup {
  let (from_ms, to_ms) = day_bounds_ms(day, zone);
  FreeBusyLookup {
    users,
    from_ms,
    to_ms,
  }
}

/// The grid of `day` in `zone` for the answer `users`, an entry of `length_minutes` and the user's
/// calendar settings (work days, working hours).
pub fn grid(
  day: Date,
  zone: &TimeZone,
  users: &[UserFreeBusy],
  settings: &CalendarSettings,
  length_minutes: u32,
) -> FindTimeGrid {
  let bounds = day_bounds_ms(day, zone);
  let rows: Vec<FindTimeRow> = users
    .iter()
    .map(|user| FindTimeRow {
      user_id: user.user_id,
      blocks: user
        .periods
        .iter()
        .filter_map(|period| {
          let span = clipped_span(period.starts_at.0, period.ends_at.0, bounds, zone)?;
          Some(BusyBlock {
            span,
            kind: period.kind.clone(),
          })
        })
        .collect(),
      is_truncated: user.is_truncated,
    })
    .collect();
  let maybe_working = working_span(day, settings);
  let (from_minute, to_minute) = window(&rows, maybe_working);
  let candidates = maybe_working.unwrap_or(MinuteSpan {
    start: from_minute,
    end: to_minute,
  });
  let free_starts = free_starts(&rows, candidates, length_minutes.max(1));
  FindTimeGrid {
    from_minute,
    to_minute,
    maybe_working,
    rows,
    free_starts,
  }
}

/// Whether everybody on the grid is free from `start_minute` for `length_minutes`.
pub fn is_free(rows: &[FindTimeRow], start_minute: u32, length_minutes: u32) -> bool {
  let wanted = MinuteSpan {
    start: start_minute,
    end: start_minute + length_minutes.max(1),
  };
  rows
    .iter()
    .flat_map(|row| &row.blocks)
    .all(|block| !block.span.overlaps(wanted))
}

/// The start on the step nearest to `minute` (a click on the grid), within the day.
pub fn snapped_start(minute: u32) -> u32 {
  let snapped = (minute + SLOT_STEP_MINUTES / 2) / SLOT_STEP_MINUTES * SLOT_STEP_MINUTES;
  snapped.min(DAY_MINUTES - SLOT_STEP_MINUTES)
}

pub(crate) fn day_bounds_ms(day: Date, zone: &TimeZone) -> (i64, i64) {
  let from_ms = day_start_ms(day, zone);
  let to_ms = day
    .tomorrow()
    .map(|next| day_start_ms(next, zone))
    .unwrap_or(from_ms + i64::from(DAY_MINUTES) * 60_000);
  (from_ms, to_ms)
}

/// A period as wall-clock minutes of the day, cut to the day; `None` when it isn't in the day.
pub(crate) fn clipped_span(
  starts_ms: i64,
  ends_ms: i64,
  (day_from, day_to): (i64, i64),
  zone: &TimeZone,
) -> Option<MinuteSpan> {
  let (start, end) = (starts_ms.max(day_from), ends_ms.min(day_to));
  if start >= end {
    return None;
  }
  let start_minute = minute_of_day_at(start, zone);
  let end_minute = if end >= day_to {
    DAY_MINUTES
  } else {
    // A period that ends within a minute still covers it.
    let minute = minute_of_day_at(end, zone);
    let has_seconds = Timestamp::from_millisecond(end).is_ok_and(|at| at.as_second() % 60 != 0);
    minute + u32::from(has_seconds)
  };
  (end_minute > start_minute).then_some(MinuteSpan {
    start: start_minute,
    end: end_minute.min(DAY_MINUTES),
  })
}

fn working_span(day: Date, settings: &CalendarSettings) -> Option<MinuteSpan> {
  let weekday = day.weekday();
  if !settings.work_days().contains(&weekday) {
    return None;
  }
  let hours = &settings.working_hours;
  let (start, end) = (u32::from(hours.start_minute), u32::from(hours.end_minute));
  (end > start && end <= DAY_MINUTES).then_some(MinuteSpan { start, end })
}

/// The shown part of the day: at least [`MIN_WINDOW`], widened to the working hours and every busy
/// time, on whole hours.
fn window(rows: &[FindTimeRow], maybe_working: Option<MinuteSpan>) -> (u32, u32) {
  let spans = rows
    .iter()
    .flat_map(|row| row.blocks.iter().map(|block| block.span))
    .chain(maybe_working);
  let (from, to) = spans.fold(MIN_WINDOW, |(from, to), span| {
    (from.min(span.start), to.max(span.end))
  });
  let from = from / HOUR_MINUTES * HOUR_MINUTES;
  let to = to.div_ceil(HOUR_MINUTES) * HOUR_MINUTES;
  (from, to.min(DAY_MINUTES))
}

fn free_starts(rows: &[FindTimeRow], within: MinuteSpan, length_minutes: u32) -> Vec<u32> {
  let first = within.start.div_ceil(SLOT_STEP_MINUTES) * SLOT_STEP_MINUTES;
  (first..within.end)
    .step_by(SLOT_STEP_MINUTES as usize)
    .filter(|start| start + length_minutes <= within.end)
    .filter(|start| is_free(rows, *start, length_minutes))
    .collect()
}

#[cfg(test)]
mod tests {
  use jiff::civil::date;
  use teamcraft_proto::{BusyPeriod, UnixMillis};

  use super::*;

  const BERLIN: &str = "Europe/Berlin";

  mod lookup {
    use super::*;

    #[test]
    fn a_day_is_asked_from_midnight_to_midnight_in_the_zone() {
      let zone = zone();
      let lookup = day_lookup(date(2026, 12, 7), &zone, vec![uid(1)]);
      assert_eq!(lookup.to_ms - lookup.from_ms, 24 * 3_600_000);
      assert_eq!(minute_of_day_at(lookup.from_ms, &zone), 0);
    }

    #[test]
    fn a_daylight_saving_day_is_shorter() {
      let lookup = day_lookup(date(2026, 3, 29), &zone(), vec![uid(1)]);
      assert_eq!(lookup.to_ms - lookup.from_ms, 23 * 3_600_000);
    }
  }

  mod layout {
    use super::*;

    #[test]
    fn busy_times_are_cut_to_the_day_and_free_starts_avoid_them() {
      let zone = zone();
      let day = date(2026, 12, 7); // A Monday.
      let users = [
        user(1, &[(day, 9 * 60, 10 * 60, BusyKind::Busy)]),
        user(2, &[(day, 11 * 60 + 15, 12 * 60, BusyKind::Tentative)]),
        // From the evening before until 08:30.
        user(
          3,
          &[(
            date(2026, 12, 6),
            20 * 60,
            (24 + 8) * 60 + 30,
            BusyKind::OutOfOffice,
          )],
        ),
      ];
      let grid = grid(day, &zone, &users, &CalendarSettings::default(), 60);
      assert_eq!((grid.from_minute, grid.to_minute), (0, 18 * 60));
      assert_eq!(
        grid.rows[2].blocks[0].span,
        MinuteSpan {
          start: 0,
          end: 8 * 60 + 30
        }
      );
      // The default working hours, 08:00 to 18:00.
      assert_eq!(
        grid.maybe_working,
        Some(MinuteSpan {
          start: 8 * 60,
          end: 18 * 60
        })
      );
      // An hour long: not before 08:30 (out of office), not over 09:00 to 10:00 (busy), not over
      // 11:15 to 12:00 (tentative).
      let mut expected = vec![10 * 60];
      expected.extend((12 * 60..=17 * 60).step_by(30));
      assert_eq!(grid.free_starts, expected);
      assert!(!is_free(&grid.rows, 11 * 60, 30));
      assert!(is_free(&grid.rows, 10 * 60, 60));
    }

    #[test]
    fn on_a_day_off_the_whole_window_is_offered() {
      let day = date(2026, 12, 6); // A Sunday.
      let grid = grid(day, &zone(), &[user(1, &[])], &CalendarSettings::default(), 30);
      assert_eq!(grid.maybe_working, None);
      assert_eq!((grid.from_minute, grid.to_minute), MIN_WINDOW);
      assert_eq!(grid.free_starts.first(), Some(&(8 * 60)));
      assert_eq!(grid.free_starts.last(), Some(&(17 * 60 + 30)));
    }

    #[test]
    fn an_evening_meeting_widens_the_window_to_whole_hours() {
      let day = date(2026, 12, 7);
      let users = [user(1, &[(day, 19 * 60 + 10, 20 * 60 + 5, BusyKind::Busy)])];
      let grid = grid(day, &zone(), &users, &CalendarSettings::default(), 30);
      assert_eq!(grid.to_minute, 21 * 60);
    }

    #[test]
    fn clicks_snap_to_the_step() {
      assert_eq!(snapped_start(9 * 60 + 14), 9 * 60);
      assert_eq!(snapped_start(9 * 60 + 15), 9 * 60 + 30);
      assert_eq!(snapped_start(DAY_MINUTES - 1), DAY_MINUTES - SLOT_STEP_MINUTES);
    }
  }

  fn zone() -> TimeZone {
    TimeZone::get(BERLIN).expect("zone")
  }

  fn uid(id: u64) -> UserId {
    id.to_string().parse().expect("id")
  }

  /// `minutes` count from midnight of `day` in Berlin (beyond 24 h into the next day).
  fn user(id: u64, periods: &[(Date, u32, u32, BusyKind)]) -> UserFreeBusy {
    let zone = zone();
    UserFreeBusy {
      user_id: uid(id),
      periods: periods
        .iter()
        .map(|(day, start, end, kind)| {
          let midnight = day_start_ms(*day, &zone);
          BusyPeriod {
            starts_at: UnixMillis(midnight + i64::from(*start) * 60_000),
            ends_at: UnixMillis(midnight + i64::from(*end) * 60_000),
            kind: kind.clone(),
          }
        })
        .collect(),
      is_truncated: false,
    }
  }
}
