//! Which keyframes OpenH264's screen mode codes on its own in a scrolled half-size layer (#2473).
//!
//! ```sh
//! cargo run --release -p teamcraft-media --features openh264-source \
//!   --example screen_keyframe_probe -- [--rows 1] [--seconds 5] [--bitrate 300000] [--aligned]
//! ```
//!
//! A page of small dense text, three screens tall, scrolls `--rows` rows per frame at 720p and
//! 30 fps; its 360p layer is encoded the way a share's is (`OpenH264Encoder` with
//! `VideoContent::Screen`). An odd number of rows moves the half-size picture by half pixels, and
//! OpenH264 codes most of its pictures as keyframes; `--aligned` shrinks it along the scroll
//! (`scroll_align`), as the simulcast encoder does. The report counts the pictures coded, the
//! keyframes among them, and the bitrate, and shows the first 100 frames (`K` keyframe, `p` other
//! picture, `.` skipped by the rate control).

use anyhow::{Context, bail};
use teamcraft_media::scroll_align::ScrollAlignment;
use teamcraft_media::video::{VideoFrame, VideoResolution};
use teamcraft_media::video_codec::{OpenH264Encoder, VideoContent, VideoEncoder};
use teamcraft_proto::VideoLayerInfo;
use tracing::info;

const SOURCE: VideoResolution = VideoResolution {
  width: 1280,
  height: 720,
};
const LAYER: VideoResolution = VideoResolution {
  width: 640,
  height: 360,
};
const FRAMERATE: u64 = 30;
/// Rows of a line of text.
const LINE: usize = 19;

fn main() -> anyhow::Result<()> {
  tracing_subscriber::fmt().with_target(false).init();
  let mut arguments = std::env::args().skip(1);
  let (mut rows, mut seconds, mut bitrate_bps, mut is_aligned) = (1usize, 5u64, 300_000u32, false);
  while let Some(argument) = arguments.next() {
    match argument.as_str() {
      "--rows" => rows = arguments.next().context("--rows needs a number")?.parse()?,
      "--seconds" => seconds = arguments.next().context("--seconds needs a number")?.parse()?,
      "--bitrate" => bitrate_bps = arguments.next().context("--bitrate needs a number")?.parse()?,
      "--aligned" => is_aligned = true,
      other => bail!("unknown argument {other}"),
    }
  }
  let layer = VideoLayerInfo {
    layer: 0,
    width: LAYER.width,
    height: LAYER.height,
    max_framerate: 30,
    max_bitrate_bps: bitrate_bps,
    maybe_codec: None,
  };
  let mut encoder = OpenH264Encoder::new(&layer, VideoContent::Screen)?;
  let mut alignment = ScrollAlignment::default();
  let page = page();
  let width = usize::from(SOURCE.width);
  let height = usize::from(SOURCE.height);
  let scroll_rows = page.len() / width - height;
  let frames = seconds * FRAMERATE;
  let (mut pictures, mut keyframes, mut bytes) = (0u64, 0u64, 0u64);
  let mut shown = String::new();
  for index in 0..frames {
    let top = usize::try_from(index)? * rows % scroll_rows * width;
    let mut data = page[top..top + width * height].to_vec();
    data.resize(width * height * 3 / 2, 128);
    let frame = VideoFrame::new(SOURCE, index * 1_000_000 / FRAMERATE, data)?;
    let shrunk = if is_aligned {
      alignment.align(&frame, LAYER)?.scaled(LAYER)?
    } else {
      frame.scaled(LAYER)?
    };
    let mark = match encoder.encode(&shrunk, index == 0)? {
      Some(picture) => {
        pictures += 1;
        bytes += u64::try_from(picture.data.len())?;
        keyframes += u64::from(picture.is_keyframe);
        if picture.is_keyframe { 'K' } else { 'p' }
      },
      None => '.',
    };
    if shown.len() < 100 {
      shown.push(mark);
    }
  }
  let seconds = seconds.max(1);
  info!(
    rows,
    is_aligned,
    frames,
    pictures,
    keyframes,
    keyframes_per_minute = keyframes * 60 / seconds,
    bitrate_kbps = bytes * 8 / seconds / 1000,
    first_frames = %shown,
    "360p layer of a scrolled 720p page"
  );
  Ok(())
}

/// Luma rows of a page of text three screens tall: glyphs of strokes a pixel wide, 5 by 9, like
/// a Retina display's small text.
fn page() -> Vec<u8> {
  let (width, height) = (usize::from(SOURCE.width), usize::from(SOURCE.height) * 3);
  let mut page = vec![235u8; width * height];
  let mut random = 0x2545_f491_4f6c_dd1du64;
  for top in (0..height - LINE).step_by(LINE) {
    for left in (width / 16..width - width / 16).step_by(7) {
      random ^= random << 13;
      random ^= random >> 7;
      random ^= random << 17;
      if random.is_multiple_of(7) {
        continue;
      }
      for row in 0..9 {
        for column in 0..5 {
          if (random >> (row * 5 + column)) & 1 == 1 {
            page[(top + 5 + row) * width + left + column] = 40;
          }
        }
      }
    }
  }
  page
}
