//! Runs the background effects offline over a recorded camera clip (#2701): segmentation with the
//! real model, then the compositor, frame by frame as the sender would. It measures how much the
//! person's cutout changes between frames (the flicker) and writes pictures to compare.
//!
//! The clip is raw I420 frames back to back, e.g. from a camera:
//!
//! ```sh
//! ffmpeg -f v4l2 -input_format mjpeg -video_size 1920x1080 -framerate 30 -i /dev/video0 \
//!   -t 10 -pix_fmt yuv420p -f rawvideo clip.i420
//! crates/teamcraft-media/models/fetch.sh
//! TEAMCRAFT_SEGMENTATION_MODEL=crates/teamcraft-media/models/selfie_segmentation_landscape.onnx \
//!   cargo run --release -p teamcraft-media --example effects_clip --features native,segmentation \
//!   -- clip.i420 1920 1080 out/
//! ```
//!
//! The cutout (alpha) comes from two runs with a black and a white background: their difference
//! is what the background contributes. `out/` gets, every `EVERY`th frame, the frame on a preset
//! photo (`composite_NNNN.ppm`) and the alpha (`alpha_NNNN.pgm`), and `report.txt`.
//!
//! With `EFFECTS_VIDEO=<path>`, every composited frame (on the photo) goes to that file as raw I420,
//! to watch the flicker (`ffplay -f rawvideo -pixel_format yuv420p -video_size 1920x1080 <path>`).
//!
//! With a fifth argument, the masks come from that file instead of the model: 256x144 `f32` (little
//! endian) per frame, back to back. That runs a synthetic scene with a known person and a
//! segmenter's jitter (no camera, nobody's picture).
//!
//! To tune the mask, `EFFECTS_EDGE_RADIUS_PX`, `EFFECTS_EDGE_EPSILON`, `EFFECTS_STILL_WEIGHT`,
//! `EFFECTS_MOTION_LOW`, `EFFECTS_MOTION_HIGH`, `EFFECTS_EDGE_LOW`, `EFFECTS_EDGE_HIGH` and
//! `EFFECTS_LIGHT_WRAP` override the defaults of `EffectsConfig`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use teamcraft_media::effects::{
  BackgroundEffect, BackgroundImage, Compositor, EffectsConfig, MODEL_INPUT_HEIGHT, MODEL_INPUT_WIDTH,
  PersonSegmenter, PresetBackground, SegmentationMask, SegmentationModel, TractSegmenter,
};
use teamcraft_media::video::{VideoFrame, VideoResolution};

/// Pictures are written for every this many frames.
const EVERY: usize = 30;
/// Luma of black and white in BT.601 limited range: their distance is the full alpha.
const LUMA_BLACK: f64 = 16.0;
const LUMA_WHITE: f64 = 235.0;
/// A pixel whose alpha moves more than this between two frames counts as flickering.
const FLICKER_STEP: f64 = 0.1;

fn main() -> anyhow::Result<()> {
  tracing_subscriber::fmt().with_target(false).init();
  let args: Vec<String> = std::env::args().collect();
  let (clip, width, height, out, maybe_masks) = match args.as_slice() {
    [_, clip, width, height, out] => (clip, width, height, out, None),
    [_, clip, width, height, out, masks] => (clip, width, height, out, Some(masks)),
    _ => bail!("usage: effects_clip <clip.i420> <width> <height> <out dir> [masks.f32]"),
  };
  let resolution = VideoResolution {
    width: width.parse().context("width")?,
    height: height.parse().context("height")?,
  };
  let out = PathBuf::from(out);
  std::fs::create_dir_all(&out)?;
  let mut masks = match maybe_masks {
    Some(path) => Masks::File(std::fs::read(path)?),
    None => {
      let model_path =
        std::env::var("TEAMCRAFT_SEGMENTATION_MODEL").context("TEAMCRAFT_SEGMENTATION_MODEL")?;
      Masks::Model(TractSegmenter::from_onnx(
        &std::fs::read(model_path)?,
        SegmentationModel::MEDIAPIPE_LANDSCAPE,
      )?)
    },
  };

  let (frame_width, frame_height) = (u32::from(resolution.width), u32::from(resolution.height));
  let solid = |value: u8| BackgroundImage::new(4, 4, [value, value, value, 255].repeat(16));
  let backgrounds = [
    BackgroundEffect::Image(Arc::new(solid(0)?)),
    BackgroundEffect::Image(Arc::new(solid(255)?)),
    BackgroundEffect::Image(Arc::new(
      PresetBackground::Office.render(frame_width, frame_height)?,
    )),
  ];
  let mut compositors = Vec::new();
  for _ in &backgrounds {
    compositors.push(pollster::block_on(Compositor::new(config()?))?);
  }

  let bytes = std::fs::read(clip)?;
  let frame_bytes = usize::from(resolution.width) * usize::from(resolution.height) * 3 / 2;
  let mut maybe_video = match std::env::var_os("EFFECTS_VIDEO") {
    Some(path) => Some(std::io::BufWriter::new(std::fs::File::create(path)?)),
    None => None,
  };
  let mut stats = Stats::default();
  let mut maybe_previous: Option<Vec<f64>> = None;
  for (index, data) in bytes.chunks_exact(frame_bytes).enumerate() {
    let frame = VideoFrame::new(resolution, index as u64 * 33_333, data.to_vec())?;
    let started = Instant::now();
    let mask = masks.next(index, &frame)?;
    stats.segmentation += started.elapsed();
    let mut outputs = Vec::new();
    for (compositor, effect) in compositors.iter_mut().zip(&backgrounds) {
      let started = Instant::now();
      outputs.push(pollster::block_on(compositor.apply(&frame, &mask, effect))?);
      stats.compositing += started.elapsed();
    }
    let alpha = alpha_of(&outputs[0], &outputs[1]);
    if let Some(previous) = &maybe_previous {
      stats.add_change(previous, &alpha);
    }
    if index % EVERY == 0 {
      write_ppm(&out.join(format!("composite_{index:04}.ppm")), &outputs[2])?;
      write_pgm(&out.join(format!("alpha_{index:04}.pgm")), resolution, &alpha)?;
    }
    if let Some(video) = &mut maybe_video {
      std::io::Write::write_all(video, outputs[2].data())?;
    }
    maybe_previous = Some(alpha);
    stats.frames += 1;
  }
  let report = stats.report(compositors.len());
  tracing::info!("{report}");
  std::fs::write(out.join("report.txt"), report)?;
  Ok(())
}

/// `EffectsConfig::default()` with the overrides from the environment.
fn config() -> anyhow::Result<EffectsConfig> {
  let mut config = EffectsConfig::default();
  let floats = [
    ("EFFECTS_EDGE_EPSILON", &mut config.edge_epsilon),
    ("EFFECTS_STILL_WEIGHT", &mut config.still_weight),
    ("EFFECTS_MOTION_LOW", &mut config.motion_low),
    ("EFFECTS_MOTION_HIGH", &mut config.motion_high),
    ("EFFECTS_EDGE_LOW", &mut config.edge_low),
    ("EFFECTS_EDGE_HIGH", &mut config.edge_high),
    ("EFFECTS_LIGHT_WRAP", &mut config.light_wrap),
  ];
  for (name, value) in floats {
    if let Ok(text) = std::env::var(name) {
      *value = text.parse().context(name)?;
    }
  }
  if let Ok(text) = std::env::var("EFFECTS_EDGE_RADIUS_PX") {
    config.edge_radius_px = text.parse().context("EFFECTS_EDGE_RADIUS_PX")?;
  }
  Ok(config)
}

/// Where the masks come from.
enum Masks {
  Model(TractSegmenter),
  /// 256x144 `f32` per frame.
  File(Vec<u8>),
}

impl Masks {
  fn next(&mut self, index: usize, frame: &VideoFrame) -> anyhow::Result<SegmentationMask> {
    match self {
      Self::Model(segmenter) => Ok(segmenter.segment(frame)?),
      Self::File(bytes) => {
        let values = (MODEL_INPUT_WIDTH * MODEL_INPUT_HEIGHT) as usize;
        let chunk = bytes
          .chunks_exact(values * 4)
          .nth(index)
          .context("fewer masks than frames")?;
        let values = chunk
          .as_chunks::<4>()
          .0
          .iter()
          .map(|bytes| f32::from_le_bytes(*bytes))
          .collect();
        Ok(SegmentationMask::new(
          MODEL_INPUT_WIDTH,
          MODEL_INPUT_HEIGHT,
          values,
        )?)
      },
    }
  }
}

#[derive(Default)]
struct Stats {
  frames: u32,
  segmentation: Duration,
  compositing: Duration,
  /// Over all pairs of consecutive frames: the summed mean absolute alpha change, and the summed
  /// share of pixels changing by more than `FLICKER_STEP`.
  change_sum: f64,
  flicker_share_sum: f64,
  pairs: u32,
}

impl Stats {
  fn add_change(&mut self, previous: &[f64], alpha: &[f64]) {
    let count = alpha.len() as f64;
    let (mut sum, mut flickering) = (0.0, 0u64);
    for (a, b) in previous.iter().zip(alpha) {
      let change = (a - b).abs();
      sum += change;
      flickering += u64::from(change > FLICKER_STEP);
    }
    self.change_sum += sum / count;
    self.flicker_share_sum += flickering as f64 / count;
    self.pairs += 1;
  }

  fn report(&self, compositors: usize) -> String {
    let frames = f64::from(self.frames.max(1));
    let pairs = f64::from(self.pairs.max(1));
    format!(
      "frames: {}\nsegmentation: {:.2} ms per frame\ncompositor: {:.2} ms per frame (one effect)\n\
       alpha change between frames: {:.5} mean, {:.3} % of pixels by more than {FLICKER_STEP}\n",
      self.frames,
      self.segmentation.as_secs_f64() * 1000.0 / frames,
      self.compositing.as_secs_f64() * 1000.0 / frames / compositors as f64,
      self.change_sum / pairs,
      self.flicker_share_sum / pairs * 100.0,
    )
  }
}

/// The person's share in each pixel: 1 where the black and white backgrounds didn't show.
fn alpha_of(on_black: &VideoFrame, on_white: &VideoFrame) -> Vec<f64> {
  on_black
    .planes()
    .0
    .iter()
    .zip(on_white.planes().0)
    .map(|(&black, &white)| {
      (1.0 - (f64::from(white) - f64::from(black)) / (LUMA_WHITE - LUMA_BLACK)).clamp(0.0, 1.0)
    })
    .collect()
}

fn write_pgm(path: &Path, resolution: VideoResolution, alpha: &[f64]) -> anyhow::Result<()> {
  let mut data = format!("P5\n{} {}\n255\n", resolution.width, resolution.height).into_bytes();
  data.extend(alpha.iter().map(|value| (value * 255.0).round() as u8));
  Ok(std::fs::write(path, data)?)
}

/// The I420 frame as RGB (BT.601 limited range).
fn write_ppm(path: &Path, frame: &VideoFrame) -> anyhow::Result<()> {
  let resolution = frame.resolution();
  let (width, height) = (usize::from(resolution.width), usize::from(resolution.height));
  let (luma, u_plane, v_plane) = frame.planes();
  let mut data = format!("P6\n{width} {height}\n255\n").into_bytes();
  for y in 0..height {
    for x in 0..width {
      let chroma = (y / 2) * (width / 2) + x / 2;
      let l = 1.164 * (f64::from(luma[y * width + x]) - 16.0);
      let u = f64::from(u_plane[chroma]) - 128.0;
      let v = f64::from(v_plane[chroma]) - 128.0;
      for value in [l + 1.596 * v, l - 0.392 * u - 0.813 * v, l + 2.017 * u] {
        data.push(value.round().clamp(0.0, 255.0) as u8);
      }
    }
  }
  Ok(std::fs::write(path, data)?)
}
