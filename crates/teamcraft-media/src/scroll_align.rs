//! Shrinks a scrolling screen so its lower layers move by whole pixels (#2473).
//!
//! A screen share's lower simulcast layers are shrunk from the captured picture. A page that
//! scrolls one row at the source moves half a row in a half-size layer: every block of text then
//! looks different (the rows are averaged in other pairs), and OpenH264's screen mode, which can't
//! turn its scene-change detection off (`ParamValidation` turns it back on), codes the picture as a
//! keyframe whenever most blocks changed. A 360p layer of a 720p page scrolled one row per frame
//! gave 3 keyframes in 7 pictures; scrolled two rows (a whole pixel at 360p), 1 in 124 (#2473).
//!
//! So the source is shifted before it is shrunk: by the rows that put the page back on the same
//! grid of the shrink every time. [`ScrollAlignment`] follows how far the page scrolled
//! (vertically, the usual way) from one frame to the next by matching the rows of the two, adds it
//! up, and shifts the frame by that sum modulo the rows the shrink maps onto whole rows (`period`:
//! 2 for half size, 3 for a third, 9 for 1080 to 480 lines). The layer then shows the page up to
//! `period - 1` source rows higher than it is, and its encoder sees whole-row moves, which its
//! scroll detection follows. A part of the screen that doesn't scroll (a toolbar) moves by those
//! rows instead, which costs a few blocks, never the whole picture.
//!
//! Pure: the frames are passed in. Only luma is matched; chroma is shifted along with it.

use std::collections::HashMap;

use crate::video::{VideoError, VideoFrame, VideoResolution};

/// The fewest rows of a frame that must have moved by the same amount for it to count as a
/// scroll: fewer is a change of content, not a scroll.
const MIN_MATCHING_ROWS: usize = 8;
/// ...and at least this share of the rows that tell anything (not of one colour) must have.
const MIN_MATCHING_SHARE: f64 = 0.25;

/// Follows a screen's scrolling to shrink it along whole rows (see the module docs). One per
/// shrunk layer: it learns from the frames that layer is shrunk from.
#[derive(Debug, Default)]
pub struct ScrollAlignment {
  /// Row hashes of the last frame, with its size; `None` before the first.
  maybe_last: Option<(VideoResolution, Vec<RowHash>)>,
  /// Rows the content scrolled up since the first frame.
  scrolled_rows: i64,
}

/// A luma row's hash, or `None` for a row of one colour, which matches every other such row.
type RowHash = Option<u64>;

impl ScrollAlignment {
  /// `frame` shifted up by the rows that align its content with the earlier frames' for a shrink
  /// to `target` (itself when no shift is needed). The rows shifted in at the bottom repeat the
  /// last row.
  pub fn align<'a>(
    &mut self,
    frame: &'a VideoFrame,
    target: VideoResolution,
  ) -> Result<std::borrow::Cow<'a, VideoFrame>, VideoError> {
    let resolution = frame.resolution();
    let hashes = row_hashes(frame);
    if let Some((last_resolution, last)) = &self.maybe_last
      && *last_resolution == resolution
    {
      self.scrolled_rows += scroll_between(last, &hashes);
    } else {
      self.scrolled_rows = 0;
    }
    self.maybe_last = Some((resolution, hashes));
    let period = i64::from(shrink_period(resolution.height, target.height));
    let shift = usize::try_from((-self.scrolled_rows).rem_euclid(period)).unwrap_or(0);
    if shift == 0 {
      return Ok(std::borrow::Cow::Borrowed(frame));
    }
    shifted_up(frame, shift).map(std::borrow::Cow::Owned)
  }

  /// Rows the content scrolled up since the first frame (down: negative).
  pub fn scrolled_rows(&self) -> i64 {
    self.scrolled_rows
  }
}

/// Source rows that a shrink from `height` to `target_height` lines maps onto whole target rows:
/// a move by that many rows moves the shrunk picture by whole rows.
pub fn shrink_period(height: u16, target_height: u16) -> u16 {
  if target_height == 0 || target_height >= height {
    return 1;
  }
  height / gcd(height, target_height)
}

/// How many rows the content moved up from `last` to `current` (down: negative): the move most
/// rows agree on, once enough of them do; 0 otherwise (no scroll, or new content).
fn scroll_between(last: &[RowHash], current: &[RowHash]) -> i64 {
  // Rows that occur once in the last frame: a row repeated (a ruled line) tells no position.
  let mut positions: HashMap<u64, Option<usize>> = HashMap::with_capacity(last.len());
  for (row, maybe_hash) in last.iter().enumerate() {
    if let Some(hash) = maybe_hash {
      positions
        .entry(*hash)
        .and_modify(|position| *position = None)
        .or_insert(Some(row));
    }
  }
  let mut votes: HashMap<i64, usize> = HashMap::new();
  let mut telling_rows = 0usize;
  for (row, maybe_hash) in current.iter().enumerate() {
    let Some(hash) = maybe_hash else {
      continue;
    };
    telling_rows += 1;
    if let Some(Some(last_row)) = positions.get(hash) {
      // Row counts fit an i64 (a frame has at most 65535 rows).
      let moved = *last_row as i64 - row as i64;
      *votes.entry(moved).or_default() += 1;
    }
  }
  let needed = MIN_MATCHING_ROWS.max((telling_rows as f64 * MIN_MATCHING_SHARE).ceil() as usize);
  votes
    .into_iter()
    .filter(|(_, count)| *count >= needed)
    // The most votes; a tie goes to the smaller move.
    .max_by_key(|(moved, count)| (*count, std::cmp::Reverse(moved.unsigned_abs())))
    .map_or(0, |(moved, _)| moved)
}

/// The hash of every luma row of `frame`; `None` for a row of one colour.
fn row_hashes(frame: &VideoFrame) -> Vec<RowHash> {
  let width = usize::from(frame.resolution().width);
  let (luma, _, _) = frame.planes();
  luma.chunks_exact(width.max(1)).map(row_hash).collect()
}

fn row_hash(row: &[u8]) -> RowHash {
  let first = *row.first()?;
  if row.iter().all(|value| *value == first) {
    return None;
  }
  // FNV-1a over 8 bytes at a time: fast, and collisions only cost a vote.
  const PRIME: u64 = 0x0000_0100_0000_01b3;
  let mut hash = 0xcbf2_9ce4_8422_2325u64;
  let (chunks, rest) = row.as_chunks::<8>();
  for chunk in chunks {
    hash = (hash ^ u64::from_le_bytes(*chunk)).wrapping_mul(PRIME);
  }
  for value in rest {
    hash = (hash ^ u64::from(*value)).wrapping_mul(PRIME);
  }
  Some(hash)
}

/// `frame` moved up by `rows` luma rows (chroma by half as many), the last row repeated below.
fn shifted_up(frame: &VideoFrame, rows: usize) -> Result<VideoFrame, VideoError> {
  let resolution = frame.resolution();
  let (width, height) = (usize::from(resolution.width), usize::from(resolution.height));
  let (luma, blue, red) = frame.planes();
  let mut data = Vec::with_capacity(frame.data().len());
  shift_plane(luma, width, height, rows, &mut data);
  for chroma in [blue, red] {
    shift_plane(chroma, width / 2, height / 2, rows / 2, &mut data);
  }
  VideoFrame::new(resolution, frame.timestamp_us(), data)
}

fn shift_plane(plane: &[u8], width: usize, height: usize, rows: usize, out: &mut Vec<u8>) {
  let rows = rows.min(height.saturating_sub(1));
  out.extend_from_slice(&plane[rows * width..height * width]);
  let last = &plane[(height - 1) * width..height * width];
  for _ in 0..rows {
    out.extend_from_slice(last);
  }
}

fn gcd(mut a: u16, mut b: u16) -> u16 {
  while b != 0 {
    (a, b) = (b, a % b);
  }
  a
}

#[cfg(test)]
mod tests {
  use super::*;

  const SIZE: VideoResolution = VideoResolution {
    width: 64,
    height: 48,
  };
  const HALF: VideoResolution = VideoResolution {
    width: 32,
    height: 24,
  };

  #[test]
  fn periods_of_the_share_ladders_shrinks() {
    assert_eq!(shrink_period(720, 360), 2);
    assert_eq!(shrink_period(1440, 720), 2);
    assert_eq!(shrink_period(1440, 480), 3);
    assert_eq!(shrink_period(1080, 480), 9);
    assert_eq!(shrink_period(720, 720), 1);
    assert_eq!(shrink_period(360, 720), 1);
  }

  /// One row of scroll at a time: the shrunk picture moves by whole rows, so its rows are the
  /// earlier frame's rows exactly.
  #[test]
  fn a_page_scrolled_by_odd_rows_shrinks_to_whole_row_moves() {
    let page = page(SIZE.width, 200);
    let mut alignment = ScrollAlignment::default();
    let first = shrunk(&mut alignment, &page, 0);
    for top in 1..12usize {
      let next = shrunk(&mut alignment, &page, top);
      assert_eq!(alignment.scrolled_rows(), i64::try_from(top).unwrap());
      assert!(
        is_moved_copy(&first, &next),
        "after {top} rows the half-size picture is the first one moved by whole rows"
      );
    }
  }

  /// Without the alignment, a scroll by one row gives a half-size picture no row of which is in
  /// the earlier one: what made OpenH264 code keyframes (#2473).
  #[test]
  fn without_it_an_odd_scroll_changes_every_row() {
    let page = page(SIZE.width, 200);
    let first = frame_at(&page, 0).scaled(HALF).unwrap();
    let next = frame_at(&page, 1).scaled(HALF).unwrap();
    assert!(!is_moved_copy(&first, &next));
  }

  #[test]
  fn a_scroll_back_down_is_followed() {
    let page = page(SIZE.width, 200);
    let mut alignment = ScrollAlignment::default();
    for top in [40usize, 37, 31, 32] {
      shrunk(&mut alignment, &page, top);
    }
    // The first frame is the reference: 37 - 40 = -3, then -9, then -8.
    assert_eq!(alignment.scrolled_rows(), -8);
  }

  #[test]
  fn new_content_is_no_scroll() {
    let mut alignment = ScrollAlignment::default();
    let first = page(SIZE.width, 200);
    let other = page_with_seed(SIZE.width, 200, 99);
    shrunk(&mut alignment, &first, 0);
    shrunk(&mut alignment, &other, 0);
    assert_eq!(alignment.scrolled_rows(), 0);
  }

  #[test]
  fn a_blank_screen_is_no_scroll() {
    let mut alignment = ScrollAlignment::default();
    let blank = VideoFrame::new(SIZE, 0, vec![200; SIZE.i420_bytes().unwrap()]).unwrap();
    for _ in 0..3 {
      let aligned = alignment.align(&blank, HALF).unwrap();
      assert!(matches!(aligned, std::borrow::Cow::Borrowed(_)));
    }
    assert_eq!(alignment.scrolled_rows(), 0);
  }

  /// A new size (the capture resized) starts over.
  #[test]
  fn a_new_size_starts_over() {
    let page = page(SIZE.width, 200);
    let mut alignment = ScrollAlignment::default();
    shrunk(&mut alignment, &page, 0);
    shrunk(&mut alignment, &page, 3);
    let wider = page_with_seed(SIZE.width * 2, 200, 7);
    let frame = frame_of(&wider, SIZE.width * 2, 5);
    alignment
      .align(
        &frame,
        VideoResolution {
          width: SIZE.width,
          height: SIZE.height / 2,
        },
      )
      .unwrap();
    assert_eq!(alignment.scrolled_rows(), 0);
  }

  // Helpers.

  fn shrunk(alignment: &mut ScrollAlignment, page: &[u8], top: usize) -> VideoFrame {
    let frame = frame_at(page, top);
    alignment.align(&frame, HALF).unwrap().scaled(HALF).unwrap()
  }

  /// Whether `next`'s luma rows are `first`'s moved up by some whole number of rows (at least
  /// half the picture compared).
  fn is_moved_copy(first: &VideoFrame, next: &VideoFrame) -> bool {
    let width = usize::from(first.resolution().width);
    let height = usize::from(first.resolution().height);
    let (a, _, _) = first.planes();
    let (b, _, _) = next.planes();
    (0..height / 2).any(|moved| {
      // The bottom rows may repeat the last one (the shift): compare above them.
      (0..height - moved - 2).all(|row| a[(row + moved) * width..][..width] == b[row * width..][..width])
    })
  }

  fn frame_at(page: &[u8], top: usize) -> VideoFrame {
    frame_of(page, SIZE.width, top)
  }

  fn frame_of(page: &[u8], width: u16, top: usize) -> VideoFrame {
    let width = usize::from(width);
    let height = usize::from(SIZE.height);
    let mut data = page[top * width..(top + height) * width].to_vec();
    data.resize(width * height * 3 / 2, 128);
    VideoFrame::new(
      VideoResolution {
        width: u16::try_from(width).unwrap(),
        height: SIZE.height,
      },
      0,
      data,
    )
    .unwrap()
  }

  fn page(width: u16, rows: usize) -> Vec<u8> {
    page_with_seed(width, rows, 1)
  }

  /// Rows of random grey values: every row differs from every other.
  fn page_with_seed(width: u16, rows: usize, seed: u64) -> Vec<u8> {
    let mut random = 0x2545_f491_4f6c_dd1du64 ^ seed;
    (0..usize::from(width) * rows)
      .map(|_| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % 200) as u8 + 20
      })
      .collect()
  }
}
