//! The day pinned over the feed while the reader looks at older messages (#1046).

use super::window::Window;
use crate::clock::local_day;
use crate::model::{Message, TimestampMs};

/// Where the pinned day's pill sits below the top of the feed (`.floating-day`, top padding).
const PINNED_DAY_TOP_PX: f64 = 8.0;
/// Where a day divider's pill sits in its row (`.date-divider`, top padding).
const DIVIDER_PILL_TOP_PX: f64 = 14.0;

/// A day that begins among the rows around the viewport: the top of its row in the feed and the
/// time of its first message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayStart {
  pub top: f64,
  pub sent_at: TimestampMs,
}

/// The day pinned over the feed at `scroll_top` and how far up the next day's divider pushes it
/// (#1046), like the section headers of iOS. A day becomes the pinned one once its divider's pill
/// has reached the pinned pill's place, so the two never show side by side; the divider below it
/// keeps a gap of [`PINNED_DAY_TOP_PX`] while it pushes the old one out. `None` above the first
/// day, whose own divider is still in view. `days` are in feed order and start with the day of
/// the row above the viewport.
pub fn pinned_day(days: &[DayStart], scroll_top: f64, pill_height: f64) -> Option<(TimestampMs, f64)> {
  // A divider row starting above this line has its pill at or above the pinned one.
  let slot = scroll_top + PINNED_DAY_TOP_PX - DIVIDER_PILL_TOP_PX;
  let current = days.iter().take_while(|day| day.top <= slot).last()?;
  let push = days.iter().find(|day| day.top > slot).map_or(0.0, |next| {
    let divider_pill = next.top + DIVIDER_PILL_TOP_PX - scroll_top;
    (divider_pill - 2.0 * PINNED_DAY_TOP_PX - pill_height).min(0.0)
  });
  Some((current.sent_at, push))
}

/// The days that begin among `messages` (rows from `start` on), each with the top of its row, for
/// [`pinned_day`]. The first message always opens one: the day carried in from above.
pub(super) fn day_starts(
  messages: &[Message],
  start: usize,
  heights: &[f32],
  window: &Window,
) -> Vec<DayStart> {
  let mut days = Vec::new();
  let mut maybe_prev_day = None;
  for (offset, message) in messages.iter().enumerate() {
    let day = local_day(message.sent_at);
    if maybe_prev_day != Some(day) {
      days.push(DayStart {
        top: row_top(heights, window, start + offset),
        sent_at: message.sent_at,
      });
    }
    maybe_prev_day = Some(day);
  }
  days
}

/// The top of row `index` in the feed, counted from the window's first row; the rows around the
/// viewport are few, so this walks only a handful of heights.
fn row_top(heights: &[f32], window: &Window, index: usize) -> f64 {
  let first = window.first.min(heights.len());
  let index = index.min(heights.len());
  if index >= first {
    window.pad_top
      + heights[first..index]
        .iter()
        .map(|height| f64::from(*height))
        .sum::<f64>()
  } else {
    window.pad_top
      - heights[index..first]
        .iter()
        .map(|height| f64::from(*height))
        .sum::<f64>()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::components::message_list::window::compute_window;

  mod pinned {
    use super::*;

    const PILL: f64 = 22.0;
    const FIRST: DayStart = DayStart { top: 0.0, sent_at: 1 };
    const SECOND: DayStart = DayStart {
      top: 1_000.0,
      sent_at: 2,
    };

    #[test]
    fn the_day_at_the_top_stays_in_place() {
      assert_eq!(pinned_day(&[FIRST, SECOND], 500.0, PILL), Some((1, 0.0)));
    }

    #[test]
    fn the_next_divider_pushes_it_up() {
      // The divider's pill is 34 px below the top: 4 px into the pinned pill's place and gap.
      assert_eq!(pinned_day(&[FIRST, SECOND], 980.0, PILL), Some((1, -4.0)));
    }

    #[test]
    fn it_is_out_of_sight_when_the_next_day_takes_over() {
      let swap = SECOND.top + DIVIDER_PILL_TOP_PX - PINNED_DAY_TOP_PX;
      let (day, push) = pinned_day(&[FIRST, SECOND], swap - 0.1, PILL).expect("a day");
      assert_eq!(day, 1);
      assert!(PINNED_DAY_TOP_PX + push + PILL < 0.2, "still shows {push}");
      assert_eq!(pinned_day(&[FIRST, SECOND], swap, PILL), Some((2, 0.0)));
    }

    #[test]
    fn nothing_is_pinned_above_the_first_day() {
      assert_eq!(pinned_day(&[FIRST], 0.0, PILL), None);
      assert_eq!(pinned_day(&[], 300.0, PILL), None);
    }

    #[test]
    fn row_tops_count_from_the_window_both_ways() {
      let heights = vec![50.0_f32; 100];
      let window = compute_window(&heights, 2_000.0, 600.0);
      for index in [
        0,
        window.first.saturating_sub(1),
        window.first,
        window.first_visible + 3,
      ] {
        assert_eq!(row_top(&heights, &window, index), index as f64 * 50.0);
      }
    }
  }
}
