//! When the list asks for history it does not hold, and what it says meanwhile.

use super::window::Window;
use crate::model::{GapEdge, HistoryGap, OlderHistory};

/// Rows above the first one on screen at which the list asks for older history: a few screens
/// ahead, so a reader scrolling back doesn't meet the end of what is here.
pub(super) const OLDER_AHEAD_ROWS: usize = 40;
/// Rows above the first one on screen at which the state of that request shows.
const OLDER_STATUS_ROWS: usize = 2;

/// Whether the list asks for older history with `first_visible` as the first row on screen.
pub(super) fn asks_for_older(first_visible: usize, is_following: bool, fits_on_screen: bool) -> bool {
  first_visible < OLDER_AHEAD_ROWS && (!is_following || fits_on_screen)
}

/// What the top of the list says about older history, if anything. At the top with more to read, a
/// page is on its way when the list asks for one ([`asks_for_older`]), so "available" there means
/// "loading". A list a little taller than the screen, read at its bottom, asks for nothing until
/// the reader scrolls: a spinner there would turn forever and keep the page painting (#1022).
pub(super) fn shown_older_status(
  first_visible: usize,
  is_following: bool,
  fits_on_screen: bool,
  history: OlderHistory,
) -> Option<OlderHistory> {
  if first_visible >= OLDER_STATUS_ROWS {
    return None;
  }
  match history {
    OlderHistory::Available => {
      asks_for_older(first_visible, is_following, fits_on_screen).then_some(OlderHistory::Loading)
    },
    status => Some(status),
  }
}

/// The first hole in the history within `ahead` rows of the rendered ones, and the side the reader
/// comes from: a hole below the first row on screen is read from its older side, so its rows arrive
/// below the reader; one above it from its newer side.
pub(super) fn gap_near(gaps: &[HistoryGap], window: &Window, ahead: usize) -> Option<(HistoryGap, GapEdge)> {
  let gap = gaps
    .iter()
    .find(|gap| gap.index + ahead >= window.first && gap.index <= window.end + ahead)?;
  let edge = if gap.index > window.first_visible {
    GapEdge::Older
  } else {
    GapEdge::Newer
  };
  Some((*gap, edge))
}

/// Whether `gap` lies among the rows on screen: below the first one the viewport shows and not
/// past the rendered ones.
pub(super) fn is_on_screen(gap: &HistoryGap, window: &Window) -> bool {
  gap.index >= window.first_visible && gap.index <= window.end
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn older_history_is_asked_for_near_the_oldest_row_once_the_reader_left_the_bottom() {
    assert!(asks_for_older(OLDER_AHEAD_ROWS - 1, false, false));
    assert!(!asks_for_older(OLDER_AHEAD_ROWS, false, false));
    assert!(
      !asks_for_older(10, true, false),
      "opening a conversation at its bottom costs no request"
    );
    assert!(
      asks_for_older(0, true, true),
      "a list too short to scroll can't get any nearer"
    );
  }

  /// #1022: a list a little taller than the screen, opened at its bottom, showed "Loading older
  /// messages" for good while nothing was asked, and its spinner kept the app painting.
  #[test]
  fn the_top_shows_loading_only_while_a_page_is_asked_for() {
    let available = OlderHistory::Available;
    assert_eq!(shown_older_status(0, true, false, available), None);
    assert_eq!(
      shown_older_status(0, false, false, available),
      Some(OlderHistory::Loading),
      "scrolled up to the top: the page is asked for"
    );
    assert_eq!(
      shown_older_status(0, true, true, available),
      Some(OlderHistory::Loading),
      "a list too short to scroll asks at once"
    );
    assert_eq!(
      shown_older_status(OLDER_STATUS_ROWS, false, false, available),
      None
    );
    assert_eq!(
      shown_older_status(0, true, false, OlderHistory::Failed),
      Some(OlderHistory::Failed)
    );
    assert_eq!(
      shown_older_status(0, true, false, OlderHistory::Loading),
      Some(OlderHistory::Loading)
    );
  }

  #[test]
  fn a_hole_is_read_from_the_side_the_reader_comes_from() {
    let gap = HistoryGap {
      after: crate::model::id_from_raw(5),
      index: 120,
      status: OlderHistory::Available,
    };
    let window = |first: usize, first_visible: usize, end: usize| Window {
      first,
      end,
      pad_top: 0.0,
      pad_bottom: 0.0,
      total: 0.0,
      first_visible,
    };
    assert_eq!(
      gap_near(&[gap], &window(60, 70, 90), OLDER_AHEAD_ROWS),
      Some((gap, GapEdge::Older)),
      "reading down towards it"
    );
    assert_eq!(
      gap_near(&[gap], &window(150, 160, 180), OLDER_AHEAD_ROWS),
      Some((gap, GapEdge::Newer)),
      "reading up towards it"
    );
    assert_eq!(
      gap_near(&[gap], &window(100, 110, 130), 0),
      Some((gap, GapEdge::Older)),
      "on screen, below the first row"
    );
    assert_eq!(gap_near(&[gap], &window(0, 10, 30), OLDER_AHEAD_ROWS), None);
    assert_eq!(gap_near(&[gap], &window(200, 210, 230), OLDER_AHEAD_ROWS), None);
    assert_eq!(
      gap_near(&[gap], &window(60, 70, 90), 0),
      None,
      "no status that far"
    );
  }

  /// Issue #1951: a backlog right above the newest page is on screen at the bottom of the list,
  /// where no scroll asks for it: it is read at once. One above the viewport waits for the reader.
  #[test]
  fn a_hole_the_reader_sees_is_on_screen() {
    let gap = HistoryGap {
      after: crate::model::id_from_raw(5),
      index: 120,
      status: OlderHistory::Available,
    };
    let window = |first: usize, first_visible: usize, end: usize| Window {
      first,
      end,
      pad_top: 0.0,
      pad_bottom: 0.0,
      total: 0.0,
      first_visible,
    };
    assert!(is_on_screen(&gap, &window(100, 110, 140)));
    assert!(
      is_on_screen(&gap, &window(100, 120, 140)),
      "right above the first row shown"
    );
    assert!(!is_on_screen(&gap, &window(110, 125, 140)), "above the viewport");
    assert!(
      !is_on_screen(&gap, &window(60, 70, 100)),
      "below the rendered rows"
    );
  }
}
