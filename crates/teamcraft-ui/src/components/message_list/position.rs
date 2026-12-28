//! Where the message list stands and where it goes next: the decisions only, as plain functions
//! over numbers. What reads the page and moves the list asks here.

use super::super::scroll_input::{STICK_THRESHOLD_PX, ScrollDirection, follow_after_scroll};

/// Space kept above the row a list opens at or jumps to.
pub(super) const ROW_CONTEXT_PX: f64 = 48.0;

/// Whether a list follows the newest message before it took its opening position.
pub(super) fn opens_following(maybe_marker: Option<usize>, maybe_saved: Option<usize>) -> bool {
  maybe_marker.is_none() && maybe_saved.is_none()
}

/// Where a list opens: at the unread divider when the unread messages don't fit, else where the
/// reader was when they left, else (`None`) at the newest message.
pub(super) fn opening_top(
  heights: &[f32],
  viewport: f64,
  maybe_marker: Option<usize>,
  maybe_saved: Option<usize>,
) -> Option<f64> {
  let maybe_divider = maybe_marker
    .map(|index| row_start(heights, index))
    .filter(|top| row_start(heights, heights.len()) - top > viewport)
    .map(|top| (top - ROW_CONTEXT_PX).max(0.0));
  // The row itself was at the top then: no context above it.
  maybe_divider.or_else(|| maybe_saved.map(|index| row_start(heights, index)))
}

/// The scroll position that shows row `index` with a little context above.
pub(super) fn top_showing(heights: &[f32], index: usize) -> f64 {
  (row_start(heights, index) - ROW_CONTEXT_PX).max(0.0)
}

/// Whether the list follows the newest message after a scroll event. On its way to a message it
/// may touch the bottom; that is not the reader's doing.
pub(super) fn follows_after_scroll(
  is_following: bool,
  event: ScrollEvent,
  has_jump: impl FnOnce() -> bool,
) -> bool {
  match follow_after_scroll(
    event.bottom_gap,
    event.top,
    event.last_top,
    event.is_user_scrolling,
  ) {
    Some(true) if has_jump() => is_following,
    Some(follows) => follows,
    None => is_following,
  }
}

/// Whether the list follows the newest message after the user's wheel or finger: scrolling up
/// leaves the bottom at once, before the scroll event, unless there is nowhere to go. A row that
/// grows meanwhile must not pin the list back down against them (#642).
pub(super) fn follows_after_user_scroll(
  is_following: bool,
  direction: ScrollDirection,
  can_scroll_up: impl FnOnce() -> bool,
) -> bool {
  is_following && !(direction == ScrollDirection::Up && can_scroll_up())
}

/// Whether the list follows the newest message once a jump arrived `bottom_gap` above the end.
pub(super) fn follows_after_arrival(bottom_gap: f64) -> bool {
  bottom_gap <= STICK_THRESHOLD_PX
}

/// What a scroll event says.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScrollEvent {
  pub(super) top: f64,
  /// The position the list knew before.
  pub(super) last_top: f64,
  pub(super) bottom_gap: f64,
  /// By scrollbar or keys; wheel and touch say so themselves.
  pub(super) is_user_scrolling: bool,
}

/// How a jump goes on after a step towards its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JumpProgress {
  /// Something moved: look again on the next frame.
  Again,
  /// The rows on screen come with a backend change, which takes the next step.
  WaitForRows,
  Arrived,
}

/// A jump arrived once nothing moves any more and the rows on screen are loaded.
pub(super) fn jump_progress(
  has_moved: bool,
  has_height_changed: bool,
  are_rows_loaded: impl FnOnce() -> bool,
) -> JumpProgress {
  if has_moved || has_height_changed {
    JumpProgress::Again
  } else if are_rows_loaded() {
    JumpProgress::Arrived
  } else {
    JumpProgress::WaitForRows
  }
}

/// How far the feed's position (from the row heights) is ahead of the element's scroll position.
/// While the reader scrolls, rows above them that arrive or change height are made up for in the
/// top spacer, not in the scroll position: setting that ends the smooth scrolling of a mouse wheel
/// in WebKit, so scrolling up stuttered and jumped wherever rows were new (#1595).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Drift(f64);

impl Drift {
  pub(super) fn px(self) -> f64 {
    self.0
  }

  /// The drift with rows above grown by `shift` as well, or `None` when the spacer, `pad_top`
  /// without drift, is too short to make up for it.
  pub(super) fn with(self, shift: f64, pad_top: f64) -> Option<Self> {
    let drift = self.0 + shift;
    (pad_top - drift >= 0.0).then_some(Self(drift))
  }

  /// The height of the top spacer.
  pub(super) fn spacer_height(self, pad_top: f64) -> f64 {
    (pad_top - self.0).max(0.0)
  }

  /// Whether the drift can't wait for scrolling to rest: near the top the spacer runs out, or the
  /// feed starts, before the element's top.
  pub(super) fn is_due(self, top: f64, viewport: f64, pad_top: f64) -> bool {
    (self.0 > 0.0 && pad_top - self.0 < viewport) || (self.0 < 0.0 && top + self.0 < viewport)
  }
}

fn row_start(heights: &[f32], index: usize) -> f64 {
  f64::from(heights.iter().take(index).sum::<f32>())
}

#[cfg(test)]
mod tests {
  use super::*;

  mod opening {
    use super::*;

    #[test]
    fn at_the_divider_when_the_unread_messages_do_not_fit() {
      assert_eq!(opening_top(&rows(20), 500.0, Some(5), None), Some(452.0));
      assert_eq!(
        opening_top(&rows(20), 500.0, Some(0), None),
        Some(0.0),
        "no context above the first row"
      );
      assert!(!opens_following(Some(5), None));
    }

    #[test]
    fn at_the_newest_message_when_they_fit() {
      assert_eq!(opening_top(&rows(20), 500.0, Some(15), None), None);
      assert_eq!(opening_top(&rows(20), 500.0, Some(14), None), Some(1_352.0));
    }

    #[test]
    fn at_the_row_the_reader_left() {
      assert_eq!(opening_top(&rows(20), 500.0, None, Some(3)), Some(300.0));
      assert_eq!(
        opening_top(&rows(20), 500.0, None, Some(19)),
        Some(1_900.0),
        "also near the end"
      );
      assert!(!opens_following(None, Some(3)));
    }

    #[test]
    fn at_the_newest_message_otherwise() {
      assert_eq!(opening_top(&rows(20), 500.0, None, None), None);
      assert_eq!(opening_top(&[], 500.0, None, None), None);
      assert!(opens_following(None, None));
    }
  }

  mod following {
    use super::*;

    #[test]
    fn a_scroll_event_at_the_bottom_follows_unless_a_jump_passes_it() {
      let event = scroll(900.0, 800.0, 0.0, false);
      assert!(follows_after_scroll(false, event, || false));
      assert!(!follows_after_scroll(false, event, || true));
      assert!(follows_after_scroll(true, event, || true), "nothing changes");
    }

    /// #640: late scroll events and rows that settle move the list too.
    #[test]
    fn only_the_user_scrolling_up_stops_following() {
      assert!(follows_after_scroll(
        true,
        scroll(700.0, 800.0, 200.0, false),
        || false
      ));
      assert!(!follows_after_scroll(
        true,
        scroll(700.0, 800.0, 200.0, true),
        || false
      ));
      assert!(!follows_after_scroll(
        true,
        scroll(700.0, 800.0, 200.0, true),
        || true
      ));
      assert!(follows_after_scroll(
        true,
        scroll(800.0, 700.0, 200.0, true),
        || false
      ));
      assert!(!follows_after_scroll(
        false,
        scroll(800.0, 700.0, 200.0, true),
        || false
      ));
    }

    /// #642
    #[test]
    fn wheel_and_finger_leave_the_bottom_at_once() {
      assert!(!follows_after_user_scroll(true, ScrollDirection::Up, || true));
      assert!(
        follows_after_user_scroll(true, ScrollDirection::Up, || false),
        "a list that doesn't scroll stays"
      );
      assert!(follows_after_user_scroll(true, ScrollDirection::Down, || true));
      assert!(!follows_after_user_scroll(false, ScrollDirection::Down, || true));
      assert!(!follows_after_user_scroll(false, ScrollDirection::Up, || true));
    }

    #[test]
    fn a_jump_that_ends_at_the_bottom_follows() {
      assert!(follows_after_arrival(STICK_THRESHOLD_PX));
      assert!(!follows_after_arrival(STICK_THRESHOLD_PX + 0.1));
    }
  }

  mod jumping {
    use super::*;

    #[test]
    fn a_row_has_context_above() {
      assert_eq!(top_showing(&rows(20), 5), 452.0);
      assert_eq!(top_showing(&rows(20), 0), 0.0);
      assert_eq!(top_showing(&rows(20), 99), 1_952.0, "past the end: the end");
    }

    #[test]
    fn it_arrives_once_nothing_moves_and_the_rows_are_there() {
      assert_eq!(jump_progress(true, false, || true), JumpProgress::Again);
      assert_eq!(jump_progress(false, true, || true), JumpProgress::Again);
      assert_eq!(jump_progress(false, false, || false), JumpProgress::WaitForRows);
      assert_eq!(jump_progress(false, false, || true), JumpProgress::Arrived);
    }
  }

  mod drift {
    use super::*;

    #[test]
    fn the_spacer_makes_up_for_rows_above_as_long_as_it_can() {
      let drift = Drift::default().with(300.0, 1_000.0).unwrap();
      assert_eq!(drift.px(), 300.0);
      assert_eq!(drift.spacer_height(1_000.0), 700.0);
      assert_eq!(drift.with(700.0, 1_000.0), Some(Drift(1_000.0)));
      assert_eq!(drift.with(700.1, 1_000.0), None);
      assert_eq!(drift.with(-500.0, 1_000.0), Some(Drift(-200.0)));
      assert_eq!(drift.spacer_height(200.0), 0.0, "never negative");
    }

    #[test]
    fn it_is_settled_near_the_top() {
      assert!(!Drift(300.0).is_due(5_000.0, 800.0, 1_100.0));
      assert!(
        Drift(300.0).is_due(5_000.0, 800.0, 1_099.0),
        "the spacer runs out"
      );
      assert!(!Drift(-300.0).is_due(1_100.0, 800.0, 0.0));
      assert!(Drift(-300.0).is_due(1_099.0, 800.0, 0.0), "the feed starts");
      assert!(!Drift(0.0).is_due(0.0, 800.0, 0.0));
    }
  }

  fn rows(count: usize) -> Vec<f32> {
    vec![100.0; count]
  }

  fn scroll(top: f64, last_top: f64, bottom_gap: f64, is_user_scrolling: bool) -> ScrollEvent {
    ScrollEvent {
      top,
      last_top,
      bottom_gap,
      is_user_scrolling,
    }
  }
}
