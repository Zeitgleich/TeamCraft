//! Which rows are rendered: plain functions over the row heights.

use std::ops::Range;

/// Extra pixels rendered above and below the viewport.
const OVERSCAN_PX: f64 = 700.0;
/// How far beyond the rendered rows messages are loaded ahead, in viewport heights. A page is
/// asked for when its first rows are this far away instead of when they come into view, so at a
/// brisk wheel speed it has arrived before it is reached (issue #1050).
const PREFETCH_VIEWPORTS: f64 = 4.0;

/// The slice of rows to render plus the spacer sizes around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
  pub first: usize,
  pub end: usize,
  pub pad_top: f64,
  pub pad_bottom: f64,
  pub total: f64,
  /// First row that intersects the viewport (not the overscan); anchors scroll corrections.
  pub first_visible: usize,
}

/// Computes the visible window from row heights. Linear in the row count, which stays well below a
/// millisecond for the 50,000-line demo channel.
pub fn compute_window(heights: &[f32], scroll_top: f64, viewport: f64) -> Window {
  let from = (scroll_top - OVERSCAN_PX).max(0.0);
  let to = scroll_top + viewport + OVERSCAN_PX;
  let mut offset = 0.0_f64;
  let (mut first, mut first_visible, mut pad_top) = (None, None, 0.0);
  let mut end = heights.len();
  let mut end_offset = None;
  for (index, height) in heights.iter().enumerate() {
    let bottom = offset + f64::from(*height);
    if first.is_none() && bottom > from {
      first = Some(index);
      pad_top = offset;
    }
    if first_visible.is_none() && bottom > scroll_top {
      first_visible = Some(index);
    }
    if end_offset.is_none() && offset >= to {
      end = index;
      end_offset = Some(offset);
    }
    offset = bottom;
  }
  let total = offset;
  let first = first.unwrap_or(heights.len());
  Window {
    first,
    end: end.max(first),
    pad_top,
    pad_bottom: (total - end_offset.unwrap_or(total)).max(0.0),
    total,
    first_visible: first_visible.unwrap_or(heights.len().saturating_sub(1)),
  }
}

/// The rows that intersect the viewport (not the overscan around it). Walks only the window.
pub fn visible_rows(heights: &[f32], window: &Window, scroll_top: f64, viewport: f64) -> Range<usize> {
  let bottom_edge = scroll_top + viewport;
  let mut offset = window.pad_top;
  let mut maybe_start = None;
  let end = window.end.min(heights.len());
  for (index, height) in heights.iter().enumerate().take(end).skip(window.first) {
    if offset >= bottom_edge {
      return maybe_start.map_or(index..index, |start| start..index);
    }
    let bottom = offset + f64::from(*height);
    if maybe_start.is_none() && bottom > scroll_top {
      maybe_start = Some(index);
    }
    offset = bottom;
  }
  maybe_start.map_or(end..end, |start| start..end)
}

/// The rows to have loaded around `window`: [`PREFETCH_VIEWPORTS`] viewport heights above its first
/// and below its last rendered row. Walks only those rows.
pub fn prefetch_range(heights: &[f32], window: &Window, viewport: f64) -> Range<usize> {
  let distance = viewport.max(1.0) * PREFETCH_VIEWPORTS;
  let first = window.first.min(heights.len());
  let end = window.end.clamp(first, heights.len());
  let mut start = first;
  let mut above = 0.0_f64;
  while start > 0 && above < distance {
    start -= 1;
    above += f64::from(heights[start]);
  }
  let mut stop = end;
  let mut below = 0.0_f64;
  while stop < heights.len() && below < distance {
    below += f64::from(heights[stop]);
    stop += 1;
  }
  start..stop
}

#[cfg(test)]
mod tests {
  use super::super::ESTIMATED_LOG_HEIGHT;
  use super::*;

  #[test]
  fn window_covers_viewport_plus_overscan() {
    let heights = vec![50.0_f32; 1000];
    let window = compute_window(&heights, 10_000.0, 600.0);
    assert_eq!(window.first_visible, 200);
    assert_eq!(window.first, 200 - 14);
    assert!(window.end > 200 + 12 && window.end < 260);
    assert_eq!(window.total, 50_000.0);
    assert_eq!(window.pad_top, window.first as f64 * 50.0);
    assert_eq!(window.pad_bottom, (1000 - window.end) as f64 * 50.0);
  }

  #[test]
  fn window_at_the_end_and_when_empty() {
    let heights = vec![20.0_f32; 100];
    let window = compute_window(&heights, 1400.0, 600.0);
    assert_eq!(window.end, 100);
    assert_eq!(window.pad_bottom, 0.0);
    let empty = compute_window(&[], 0.0, 600.0);
    assert_eq!((empty.first, empty.end, empty.total), (0, 0, 0.0));
  }

  #[test]
  fn visible_rows_are_those_in_the_viewport_without_the_overscan() {
    let heights = vec![50.0_f32; 1000];
    let window = compute_window(&heights, 10_025.0, 600.0);
    // Row 200 is partly in view at the top, row 212 partly at the bottom.
    assert_eq!(visible_rows(&heights, &window, 10_025.0, 600.0), 200..213);
    let window = compute_window(&heights, 49_400.0, 600.0);
    assert_eq!(visible_rows(&heights, &window, 49_400.0, 600.0), 988..1000);
    let empty = compute_window(&[], 0.0, 600.0);
    assert!(visible_rows(&[], &empty, 0.0, 600.0).is_empty());
  }

  mod prefetch {
    use super::*;

    #[test]
    fn reaches_a_few_viewports_beyond_the_rendered_rows() {
      let heights = vec![50.0_f32; 1000];
      let window = compute_window(&heights, 25_000.0, 600.0);
      let range = prefetch_range(&heights, &window, 600.0);
      let rows = (600.0 * PREFETCH_VIEWPORTS / 50.0) as usize;
      assert_eq!(range, window.first - rows..window.end + rows);
    }

    #[test]
    fn stops_at_both_ends() {
      let heights = vec![50.0_f32; 100];
      let window = compute_window(&heights, 0.0, 600.0);
      assert_eq!(prefetch_range(&heights, &window, 600.0).start, 0);
      let window = compute_window(&heights, 4_400.0, 600.0);
      assert_eq!(prefetch_range(&heights, &window, 600.0).end, 100);
      let empty = compute_window(&[], 0.0, 600.0);
      assert_eq!(prefetch_range(&[], &empty, 600.0), 0..0);
    }

    #[test]
    fn log_lines_reach_further_in_rows() {
      // Short rows: the distance is in pixels, so a log channel asks for more rows ahead.
      let heights = vec![ESTIMATED_LOG_HEIGHT; 10_000];
      let window = compute_window(&heights, 100_000.0, 800.0);
      let range = prefetch_range(&heights, &window, 800.0);
      assert!(window.first - range.start > 140, "{range:?} for {window:?}");
    }
  }

  #[test]
  fn huge_list_renders_few_rows() {
    let heights = vec![22.0_f32; 50_000];
    let window = compute_window(&heights, 500_000.0, 800.0);
    assert!(window.end - window.first < 150);
  }
}
