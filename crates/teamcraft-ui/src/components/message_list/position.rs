//! Where the message list stands and where it goes next: the decisions only, as plain functions
//! over numbers. What reads the page and moves the list asks here.

use super::scroll_input::{STICK_THRESHOLD_PX, ScrollDirection, follow_after_scroll};

/// Space kept above the row a list opens at or jumps to.
pub(super) const ROW_CONTEXT_PX: f64 = 48.0;

/// Where the list stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ListPosition {
  /// At the bottom, and it stays there when messages arrive or rows grow.
  FollowingNewest,
  /// Where the reader is: rows on screen stay in place, whatever changes around them.
  ReadingAtRow,
  /// On its way to the row of a jump (`message_jump.rs`) until it arrived there. A jump whose row
  /// is not known yet leaves the list where it stands.
  GoingToMessage,
}

impl ListPosition {
  /// Before the list took its opening position ([`opening_top`]).
  pub(super) fn before_opening(maybe_marker: Option<usize>, maybe_saved: Option<usize>) -> Self {
    if maybe_marker.is_none() && maybe_saved.is_none() {
      Self::FollowingNewest
    } else {
      Self::ReadingAtRow
    }
  }

  /// Once a jump arrived `bottom_gap` above the end.
  pub(super) fn arrived(bottom_gap: f64) -> Self {
    if bottom_gap <= STICK_THRESHOLD_PX {
      Self::FollowingNewest
    } else {
      Self::ReadingAtRow
    }
  }

  pub(super) fn is_following(self) -> bool {
    self == Self::FollowingNewest
  }

  /// The row of the jump is known, or no longer: the jump ended, or rows are on their way and it
  /// is known again in a moment. Until then the list stays where it is.
  pub(super) fn after_jump_row(self, maybe_row: Option<usize>) -> Self {
    match (maybe_row, self) {
      (Some(_), _) => Self::GoingToMessage,
      (None, Self::GoingToMessage) => Self::ReadingAtRow,
      (None, _) => self,
    }
  }

  /// After a scroll event. On its way to a message the list may touch the bottom; that is not the
  /// reader's doing.
  pub(super) fn after_scroll(self, event: ScrollEvent, has_jump: impl FnOnce() -> bool) -> Self {
    match follow_after_scroll(
      event.bottom_gap,
      event.top,
      event.last_top,
      event.is_user_scrolling,
    ) {
      Some(true) if !has_jump() => Self::FollowingNewest,
      Some(false) => Self::ReadingAtRow,
      Some(true) | None => self,
    }
  }

  /// After the user's wheel or finger, which end a jump: scrolling up leaves the bottom at once,
  /// before the scroll event, unless there is nowhere to go. A row that grows meanwhile must not
  /// pin the list back down against them (#642).
  pub(super) fn after_user_scroll(
    self,
    direction: ScrollDirection,
    can_scroll_up: impl FnOnce() -> bool,
  ) -> Self {
    if self.is_following() && !(direction == ScrollDirection::Up && can_scroll_up()) {
      Self::FollowingNewest
    } else {
      Self::ReadingAtRow
    }
  }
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
  use super::ListPosition::{FollowingNewest, GoingToMessage, ReadingAtRow};
  use super::*;
  use leptos::prelude::*;
  use leptos::reactive::effect::ImmediateEffect;

  const ALL: [ListPosition; 3] = [FollowingNewest, ReadingAtRow, GoingToMessage];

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
      assert_eq!(ListPosition::before_opening(Some(5), None), ReadingAtRow);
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
      assert_eq!(ListPosition::before_opening(None, Some(3)), ReadingAtRow);
    }

    #[test]
    fn at_the_newest_message_otherwise() {
      assert_eq!(opening_top(&rows(20), 500.0, None, None), None);
      assert_eq!(opening_top(&[], 500.0, None, None), None);
      assert_eq!(ListPosition::before_opening(None, None), FollowingNewest);
    }
  }

  mod following {
    use super::*;

    #[test]
    fn a_scroll_event_at_the_bottom_follows_unless_a_jump_passes_it() {
      let event = scroll(900.0, 800.0, 0.0, false);
      for position in ALL {
        assert_eq!(position.after_scroll(event, || false), FollowingNewest);
        assert_eq!(position.after_scroll(event, || true), position);
      }
    }

    /// #640: late scroll events and rows that settle move the list too.
    #[test]
    fn only_the_user_scrolling_up_stops_following() {
      let late = scroll(700.0, 800.0, 200.0, false);
      let up = scroll(700.0, 800.0, 200.0, true);
      let down = scroll(800.0, 700.0, 200.0, true);
      for has_jump in [false, true] {
        for position in ALL {
          assert_eq!(position.after_scroll(late, || has_jump), position);
          assert_eq!(position.after_scroll(up, || has_jump), ReadingAtRow);
          assert_eq!(position.after_scroll(down, || has_jump), position);
        }
      }
    }

    /// #642
    #[test]
    fn wheel_and_finger_leave_the_bottom_at_once() {
      use ScrollDirection::{Down, Up};
      assert_eq!(FollowingNewest.after_user_scroll(Up, || true), ReadingAtRow);
      assert_eq!(
        FollowingNewest.after_user_scroll(Up, || false),
        FollowingNewest,
        "a list that doesn't scroll stays"
      );
      assert_eq!(FollowingNewest.after_user_scroll(Down, || true), FollowingNewest);
      for position in [ReadingAtRow, GoingToMessage] {
        for direction in [Up, Down] {
          assert_eq!(position.after_user_scroll(direction, || true), ReadingAtRow);
        }
      }
    }

    /// A browser that scrolls smoothly sends one event per frame, the first a few pixels up. The
    /// wheel itself is over by then: only the events tell.
    #[test]
    fn a_smooth_scroll_up_from_the_newest_message_stays_with_the_reader() {
      let mut position = FollowingNewest.after_user_scroll(ScrollDirection::Up, || true);
      let mut last_top = 1_000.0;
      for top in [997.0, 990.0, 950.0, 880.0] {
        position = position.after_scroll(step(top, last_top), || false);
        assert_eq!(position, ReadingAtRow, "at {top}");
        last_top = top;
      }
      for top in [960.0, 991.0] {
        position = position.after_scroll(step(top, last_top), || false);
        assert_eq!(position, ReadingAtRow, "at {top}");
        last_top = top;
      }
      assert_eq!(
        position.after_scroll(step(993.0, last_top), || false),
        FollowingNewest
      );
    }

    /// The opposite: whoever is at the bottom keeps following, whatever moves the list there.
    #[test]
    fn a_list_at_the_bottom_keeps_following() {
      for (top, last_top) in [
        (1_000.0, 1_000.0),
        (1_000.0, 900.0),
        (1_000.0, 1_040.0),
        (996.0, 1_000.0),
      ] {
        assert_eq!(
          FollowingNewest.after_scroll(step(top, last_top), || false),
          FollowingNewest
        );
      }
    }

    #[test]
    fn a_jump_that_ends_at_the_bottom_follows() {
      assert_eq!(ListPosition::arrived(STICK_THRESHOLD_PX), FollowingNewest);
      assert_eq!(ListPosition::arrived(STICK_THRESHOLD_PX + 0.1), ReadingAtRow);
    }

    /// A scroll event of a list that ends at 1,000 px, not by scrollbar or keys.
    fn step(top: f64, last_top: f64) -> ScrollEvent {
      scroll(top, last_top, 1_000.0 - top, false)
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

    /// #2829: rows that arrive can hide the row's place for a moment. The list must not follow the
    /// newest message meanwhile.
    #[test]
    fn a_row_unknown_for_a_moment_does_not_bring_the_bottom_back() {
      let going = FollowingNewest.after_jump_row(Some(7));
      assert_eq!(going, GoingToMessage);
      assert_eq!(going.after_jump_row(None), ReadingAtRow);
      assert_eq!(going.after_jump_row(None).after_jump_row(Some(8)), GoingToMessage);
      assert_eq!(FollowingNewest.after_jump_row(None), FollowingNewest);
      assert_eq!(ReadingAtRow.after_jump_row(None), ReadingAtRow);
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

  /// The list sets its position at every step of a jump and at every "Jump to latest", changed or
  /// not, and what reads it runs again each time: the size of the feed is read again there.
  #[test]
  fn a_position_set_again_is_told_again() {
    Owner::new().with(|| {
      let position = RwSignal::new(GoingToMessage);
      let runs = StoredValue::new(0);
      let _reader = ImmediateEffect::new_isomorphic(move || {
        position.track();
        runs.update_value(|runs| *runs += 1);
      });
      position.set(GoingToMessage);
      assert_eq!(runs.get_value(), 2);
    });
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
