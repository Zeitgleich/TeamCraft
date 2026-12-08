//! Background effects on the sending device, before encoding (PLAN.md §8): blur (light or strong)
//! or a background image behind the person a segmentation model finds.
//!
//! The shared part, [`Compositor`], is WGSL on wgpu, so desktop and browser (WebGPU) look the
//! same: the mask is smoothed over time where the picture stands still (no flicker) and follows
//! where it moves, its edge is fitted to the picture's own edges (a guided filter on the luma, so
//! it is sharper than the segmenter's coarse mask), and the background is blurred at a quarter of
//! the resolution (leaving the person out) or replaced by an image scaled to cover the frame, its
//! light wrapping a little over the person's edge.
//! Segmentation is a [`PersonSegmenter`]; platforms with their own (Apple Vision, ML Kit) plug in
//! there. The browser runs it in a worker of its own ([`worker_protocol`]) and composites with
//! WebGPU or, where reading a frame back from WebGPU is too slow (Firefox), WebGL2
//! (`call_web`'s camera effects).

mod cadence;
#[cfg(feature = "call-view")]
mod chosen;
mod compositor;
mod image_file;
#[cfg(feature = "segmentation-nnef")]
mod model_file;
#[cfg(feature = "call-view")]
mod photo_file;
#[cfg(feature = "photo-backgrounds")]
mod photos;
mod presets;
mod segmentation;
pub mod worker_protocol;

use std::sync::Arc;

pub use cadence::MaskCadence;
#[cfg(feature = "call-view")]
pub use chosen::{chosen_background, is_photo, needs_picture};

pub use compositor::Compositor;
pub use image_file::{
  BACKGROUND_MAX_HEIGHT, BACKGROUND_MAX_WIDTH, MAX_BACKGROUND_FILE_BYTES, MAX_DECODED_DIMENSION,
  MAX_DECODED_PIXELS, fitted_size, normalize_background_file,
};
#[cfg(feature = "segmentation-nnef")]
pub use model_file::{ModelCache, SEGMENTATION_MODEL_FILE, check_segmentation_model};
#[cfg(feature = "call-view")]
pub use photo_file::{check_photo_file, photo_path};
#[cfg(feature = "photo-backgrounds")]
pub use photos::PhotoBackground;
pub use presets::{PRESET_HEIGHT, PRESET_WIDTH, PresetBackground};
#[cfg(feature = "segmentation")]
pub use segmentation::onnx_to_nnef;
pub use segmentation::{
  EllipseSegmenter, MODEL_INPUT_HEIGHT, MODEL_INPUT_WIDTH, PersonSegmenter, SegmentationMask,
};
#[cfg(feature = "segmentation-nnef")]
pub use segmentation::{SegmentationModel, TensorLayout, TractSegmenter};
use thiserror::Error;
pub use worker_protocol::{model_url, worker_url};

use crate::video::{VideoError, VideoFrame};

/// What happens behind the person.
#[derive(Clone, Debug, PartialEq)]
pub enum BackgroundEffect {
  None,
  Blur(BlurStrength),
  /// Replaces the background with this image, scaled to cover the frame.
  Image(Arc<BackgroundImage>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlurStrength {
  Light,
  Strong,
}

/// An RGBA8 image (a preset or the user's own, decoded by the app).
#[derive(Clone, PartialEq, Eq)]
pub struct BackgroundImage {
  width: u32,
  height: u32,
  rgba: Vec<u8>,
}

/// Tuning of the mask; the defaults suit a 256x144 segmentation of a 720p or 1080p camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectsConfig {
  /// Weight of the newest mask against the smoothed history where the picture stands still: low,
  /// so the segmenter's jitter from frame to frame averages out (1: no smoothing).
  pub still_weight: f32,
  /// The same where the picture moves: high, so the mask keeps up with the person.
  pub moving_weight: f32,
  /// Luma change between two frames (0..1, the largest around a mask pixel) from which the
  /// picture there counts as moving: partly from `motion_low`, fully from `motion_high`. Below
  /// `motion_low` is the camera's noise.
  pub motion_low: f32,
  pub motion_high: f32,
  /// Radius of the window in which the mask's edge is fitted to the picture (guided filter), in
  /// frame pixels: it should cover the mask's error (a 256x144 mask pixel is 7.5 frame pixels at
  /// 1080p), and is also how soft the edge gets where the picture has no edge to follow.
  pub edge_radius_px: u32,
  /// Luma variance (0..1 scale) in a window below which the picture counts as flat there, and the
  /// mask is only smoothed, not fitted to it: higher follows fewer, stronger edges.
  pub edge_epsilon: f32,
  /// Mask values mapped to 0 and 1 (`smoothstep`), which sharpens or softens the edge.
  pub edge_low: f32,
  pub edge_high: f32,
  /// How much of the background shows through the person's edge (light wrapping, 0..1): the
  /// background's light spills a little over the person, so the edge doesn't look cut out.
  pub light_wrap: f32,
}

/// Segmentation plus compositing, for the encoder thread's frame filter.
pub struct EffectsPipeline {
  segmenter: Box<dyn PersonSegmenter>,
  compositor: Compositor,
  effect: BackgroundEffect,
  /// How often the segmenter runs; the last mask serves the frames in between.
  cadence: MaskCadence,
  maybe_mask: Option<SegmentationMask>,
}

#[derive(Debug, Error)]
pub enum EffectsError {
  #[error("no GPU adapter for effects")]
  NoAdapter,
  #[error("GPU: {0}")]
  Gpu(String),
  #[error("frame width {0} is not a multiple of 8")]
  UnsupportedWidth(u16),
  #[error("background image is {width}x{height} with {bytes} bytes, expected RGBA8")]
  InvalidImage { width: u32, height: u32, bytes: usize },
  /// A camera picture for [`Compositor::apply_rgba`] that isn't RGBA8 of its size, or whose height
  /// is odd (I420 needs it even).
  #[error("camera picture is {width}x{height} with {bytes} bytes, expected RGBA8 and an even height")]
  InvalidPicture { width: u32, height: u32, bytes: usize },
  #[error("segmentation: {0}")]
  Segmentation(String),
  /// A picture file that isn't a JPEG or PNG, is broken or too large.
  #[error("unsupported picture: {0}")]
  UnsupportedImage(String),
  #[error(transparent)]
  Frame(#[from] VideoError),
}

impl BackgroundImage {
  pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, EffectsError> {
    if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
      return Err(EffectsError::InvalidImage {
        width,
        height,
        bytes: rgba.len(),
      });
    }
    Ok(Self { width, height, rgba })
  }

  pub fn width(&self) -> u32 {
    self.width
  }

  pub fn height(&self) -> u32 {
    self.height
  }

  pub fn rgba(&self) -> &[u8] {
    &self.rgba
  }
}

impl Default for EffectsConfig {
  fn default() -> Self {
    Self {
      still_weight: 0.15,
      moving_weight: 0.85,
      motion_low: 0.01,
      motion_high: 0.04,
      edge_radius_px: 12,
      edge_epsilon: 0.002,
      edge_low: 0.25,
      edge_high: 0.75,
      light_wrap: 0.3,
    }
  }
}

impl EffectsPipeline {
  /// Segments every frame; [`EffectsPipeline::with_cadence`] changes that.
  pub fn new(segmenter: Box<dyn PersonSegmenter>, compositor: Compositor, effect: BackgroundEffect) -> Self {
    Self {
      segmenter,
      compositor,
      effect,
      cadence: MaskCadence::EVERY_FRAME,
      maybe_mask: None,
    }
  }

  /// Runs the segmenter as often as `cadence` says (the browser: within a share of the frame time).
  pub fn with_cadence(mut self, cadence: MaskCadence) -> Self {
    self.cadence = cadence;
    self
  }

  pub fn effect(&self) -> &BackgroundEffect {
    &self.effect
  }

  pub fn set_effect(&mut self, effect: BackgroundEffect) {
    if effect != self.effect {
      // A mask from before a pause would show where the person was then.
      self.maybe_mask = None;
    }
    self.effect = effect;
  }

  /// The frame with the effect applied; unchanged when the effect is `None`.
  pub async fn apply(&mut self, frame: VideoFrame) -> Result<VideoFrame, EffectsError> {
    if self.effect == BackgroundEffect::None {
      return Ok(frame);
    }
    let mask = match self.maybe_mask.take() {
      Some(mask) if !self.cadence.is_due() => mask,
      _ => {
        let started = web_time::Instant::now();
        let mask = self.segmenter.segment(&frame)?;
        self.cadence.observe(started.elapsed());
        mask
      },
    };
    let result = self.compositor.apply(&frame, &mask, &self.effect).await;
    self.maybe_mask = Some(mask);
    result
  }

  /// [`EffectsPipeline::apply`] for synchronous callers (the native encoder thread).
  #[cfg(not(target_arch = "wasm32"))]
  pub fn apply_blocking(&mut self, frame: VideoFrame) -> Result<VideoFrame, EffectsError> {
    pollster::block_on(self.apply(frame))
  }
}

/// Changes the effect of a running [`EffectsPipeline::into_frame_filter`] (e.g. from the UI).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct EffectHandle(Arc<std::sync::Mutex<BackgroundEffect>>);

#[cfg(not(target_arch = "wasm32"))]
impl EffectHandle {
  pub fn set(&self, effect: BackgroundEffect) {
    *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = effect;
  }

  fn get(&self) -> BackgroundEffect {
    self
      .0
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone()
  }
}

#[cfg(not(target_arch = "wasm32"))]
impl EffectsPipeline {
  /// A frame filter for the encoder thread (`VideoSendConfig::maybe_filter`) and a handle to
  /// change its effect. Frames the effects fail on are sent unchanged (and logged once a second at
  /// most), so a GPU hiccup never stops the video.
  pub fn into_frame_filter(mut self) -> (Box<dyn FnMut(VideoFrame) -> VideoFrame + Send>, EffectHandle) {
    let handle = EffectHandle(Arc::new(std::sync::Mutex::new(self.effect.clone())));
    let filter_handle = handle.clone();
    let mut maybe_last_warning: Option<std::time::Instant> = None;
    let filter = move |frame: VideoFrame| {
      let effect = filter_handle.get();
      if effect != self.effect {
        self.set_effect(effect);
      }
      match self.apply_blocking(frame.clone()) {
        Ok(output) => output,
        Err(error) => {
          if maybe_last_warning.is_none_or(|last| last.elapsed() > std::time::Duration::from_secs(1)) {
            tracing::warn!(%error, "background effect skipped");
            maybe_last_warning = Some(std::time::Instant::now());
          }
          frame
        },
      }
    };
    (Box::new(filter), handle)
  }
}

impl std::fmt::Debug for BackgroundImage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("BackgroundImage")
      .field("width", &self.width)
      .field("height", &self.height)
      .finish_non_exhaustive()
  }
}

#[cfg(test)]
mod tests {
  use std::path::PathBuf;

  use super::*;
  use crate::video::VideoResolution;

  /// Small enough for committed golden files, width a multiple of 8.
  const SIZE: VideoResolution = VideoResolution {
    width: 160,
    height: 96,
  };
  const MASK: EllipseSegmenter = EllipseSegmenter {
    width: 64,
    height: 36,
  };
  /// Set to regenerate the golden images after an intended change.
  const UPDATE_VARIABLE: &str = "TEAMCRAFT_UPDATE_GOLDEN";

  mod golden {
    use super::*;

    #[test]
    fn light_blur() {
      check_golden("blur_light", &BackgroundEffect::Blur(BlurStrength::Light));
    }

    #[test]
    fn strong_blur() {
      check_golden("blur_strong", &BackgroundEffect::Blur(BlurStrength::Strong));
    }

    #[test]
    fn background_image() {
      check_golden("image", &BackgroundEffect::Image(Arc::new(gradient_image())));
    }
  }

  mod behaviour {
    use super::*;

    #[test]
    fn person_stays_and_background_is_replaced() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let frame = input_frame();
      let mask = MASK.clone().segment(&frame).unwrap();
      let effect = BackgroundEffect::Image(Arc::new(solid_image([0, 0, 255])));
      let output = pollster::block_on(compositor.apply(&frame, &mask, &effect)).unwrap();
      let centre = luma(&output, 80, 60);
      assert!(
        (i32::from(centre) - i32::from(luma(&frame, 80, 60))).abs() <= 2,
        "person unchanged"
      );
      // Pure blue in BT.601 limited range has a luma of 41.
      assert!(
        (i32::from(luma(&output, 2, 2)) - 41).abs() <= 2,
        "{}",
        luma(&output, 2, 2)
      );
    }

    #[test]
    fn widths_that_are_not_a_multiple_of_8_are_rejected() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let frame = VideoFrame::new(
        VideoResolution {
          width: 162,
          height: 96,
        },
        0,
        vec![128; 162 * 96 * 3 / 2],
      )
      .unwrap();
      let mask = SegmentationMask::new(4, 4, vec![1.0; 16]).unwrap();
      let effect = BackgroundEffect::Blur(BlurStrength::Light);
      assert!(matches!(
        pollster::block_on(compositor.apply(&frame, &mask, &effect)),
        Err(EffectsError::UnsupportedWidth(162))
      ));
    }

    #[test]
    fn no_effect_passes_the_frame_through() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let frame = input_frame();
      let mask = MASK.clone().segment(&frame).unwrap();
      let output = pollster::block_on(compositor.apply(&frame, &mask, &BackgroundEffect::None)).unwrap();
      assert_eq!(output, frame);
    }

    #[test]
    fn frame_filter_follows_its_handle() {
      let Some(compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let pipeline = EffectsPipeline::new(Box::new(MASK), compositor, BackgroundEffect::None);
      let (mut filter, handle) = pipeline.into_frame_filter();
      let frame = input_frame();
      assert_eq!(filter(frame.clone()), frame, "no effect yet");
      handle.set(BackgroundEffect::Blur(BlurStrength::Strong));
      assert_ne!(filter(frame.clone()), frame);
      handle.set(BackgroundEffect::None);
      assert_eq!(filter(frame.clone()), frame);
    }

    #[test]
    fn invalid_inputs_are_rejected() {
      assert!(BackgroundImage::new(2, 2, vec![0; 15]).is_err());
      assert!(SegmentationMask::new(2, 2, vec![0.0; 3]).is_err());
    }
  }

  /// The mask over time (#2701): smoothed while the picture stands still, taken at once where it
  /// moves.
  mod temporal {
    use super::*;

    #[test]
    fn a_still_picture_smooths_mask_changes() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let frame = input_frame();
      let effect = BackgroundEffect::Image(Arc::new(solid_image([0, 0, 0])));
      pollster::block_on(compositor.apply(&frame, &everywhere(), &effect)).unwrap();
      let original = i32::from(luma(&frame, 80, 48));
      let mut values = Vec::new();
      for _ in 0..30 {
        let output = pollster::block_on(compositor.apply(&frame, &nowhere(), &effect)).unwrap();
        values.push(i32::from(luma(&output, 80, 48)));
      }
      // The history keeps 85 % a frame: one frame of a wrong mask changes nothing visible, a mask
      // that stays takes over within a few frames. Black background: luma 16.
      assert!((values[0] - original).abs() <= 2, "one frame: {values:?}");
      assert!(values.windows(2).all(|pair| pair[1] <= pair[0]), "{values:?}");
      assert!(values[29] <= 18, "background in the end: {values:?}");
    }

    #[test]
    fn a_still_picture_averages_a_jittering_mask() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let frame = input_frame();
      let effect = BackgroundEffect::Image(Arc::new(solid_image([0, 0, 0])));
      // The segmenter's answer flips between frames, the picture doesn't: the output settles.
      let mut values = Vec::new();
      for index in 0..40 {
        let mask = if index % 2 == 0 { everywhere() } else { half() };
        let output = pollster::block_on(compositor.apply(&frame, &mask, &effect)).unwrap();
        values.push(i32::from(luma(&output, 80, 48)));
      }
      let late = &values[20..];
      let spread = late.iter().max().unwrap() - late.iter().min().unwrap();
      assert!(spread <= 4, "settled: {values:?}");
    }

    #[test]
    fn a_moving_picture_takes_the_new_mask_at_once() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let effect = BackgroundEffect::Image(Arc::new(solid_image([0, 0, 0])));
      pollster::block_on(compositor.apply(&input_frame(), &everywhere(), &effect)).unwrap();
      // The stripes shift: the whole picture moves.
      let moved = shifted_frame(6);
      let output = pollster::block_on(compositor.apply(&moved, &nowhere(), &effect)).unwrap();
      assert!(luma(&output, 80, 48) <= 18, "{}", luma(&output, 80, 48));
    }

    fn everywhere() -> SegmentationMask {
      SegmentationMask::new(8, 6, vec![1.0; 48]).unwrap()
    }

    fn nowhere() -> SegmentationMask {
      SegmentationMask::new(8, 6, vec![0.0; 48]).unwrap()
    }

    fn half() -> SegmentationMask {
      SegmentationMask::new(8, 6, vec![0.5; 48]).unwrap()
    }

    /// The test frame with its stripes moved `by` pixels.
    fn shifted_frame(by: usize) -> VideoFrame {
      let frame = input_frame();
      let width = usize::from(SIZE.width);
      let mut data = frame.data().to_vec();
      for y in 0..usize::from(SIZE.height) {
        for x in 0..width {
          data[y * width + x] = if ((x + by + y) / 6).is_multiple_of(2) {
            200
          } else {
            50
          };
        }
      }
      VideoFrame::new(SIZE, 33_333, data).unwrap()
    }
  }

  /// The mask's edge placed with the picture's luma (#2701): where the picture has an edge near the
  /// coarse mask's, the cutout follows the picture.
  mod edge {
    use super::*;

    /// Where the picture's dark "person" ends.
    const PICTURE_EDGE: usize = 76;
    /// Where the coarse mask's person ends: half a mask pixel off (a mask pixel is 8 frame pixels).
    const MASK_EDGE: usize = 80;

    #[test]
    fn the_cutout_follows_an_edge_in_the_picture() {
      let alpha = alpha_row(&edge_frame(40, 210));
      let flat = alpha_row(&edge_frame(120, 120));
      if alpha.is_empty() || flat.is_empty() {
        return;
      }
      let crossing = crossing(&alpha);
      assert!(
        crossing.abs_diff(PICTURE_EDGE) <= 1,
        "crossing at {crossing}: {alpha:?}"
      );
      // Sharper than the mask alone: fewer pixels between person and background.
      assert!(
        transition_width(&alpha) + 4 <= transition_width(&flat),
        "{alpha:?} against {flat:?}"
      );
    }

    #[test]
    fn without_an_edge_in_the_picture_the_mask_decides() {
      let alpha = alpha_row(&edge_frame(120, 120));
      if alpha.is_empty() {
        return;
      }
      let crossing = crossing(&alpha);
      assert!(
        crossing.abs_diff(MASK_EDGE) <= 2,
        "crossing at {crossing}: {alpha:?}"
      );
    }

    /// The person's share along the middle row: composited on black and on white, the difference
    /// is the background's part.
    fn alpha_row(frame: &VideoFrame) -> Vec<f64> {
      let columns = usize::from(SIZE.width) / 8;
      let mask = SegmentationMask::new(
        columns as u32,
        12,
        (0..12)
          .flat_map(|_| (0..columns).map(|x| if x * 8 < MASK_EDGE { 1.0 } else { 0.0 }))
          .collect(),
      )
      .unwrap();
      let [on_black, on_white] = [[0, 0, 0], [255, 255, 255]].map(|rgb| {
        let mut compositor = compositor(EffectsConfig::default())?;
        let effect = BackgroundEffect::Image(Arc::new(solid_image(rgb)));
        Some(pollster::block_on(compositor.apply(frame, &mask, &effect)).unwrap())
      });
      let (Some(on_black), Some(on_white)) = (on_black, on_white) else {
        return vec![];
      };
      let y = usize::from(SIZE.height) / 2;
      (0..usize::from(SIZE.width))
        .map(|x| {
          let difference = f64::from(luma(&on_white, x, y)) - f64::from(luma(&on_black, x, y));
          (1.0 - difference / 219.0).clamp(0.0, 1.0)
        })
        .collect()
    }

    /// How many columns go from mostly person (0.9) to mostly background (0.1).
    fn transition_width(alpha: &[f64]) -> usize {
      let start = alpha.iter().position(|value| *value < 0.9).unwrap_or(0);
      let end = alpha.iter().position(|value| *value < 0.1).unwrap_or(alpha.len());
      end.saturating_sub(start)
    }

    /// The first column where the person's share drops below a half.
    fn crossing(alpha: &[f64]) -> usize {
      alpha
        .iter()
        .position(|value| *value < 0.5)
        .unwrap_or(PICTURE_EDGE)
    }

    /// Luma `person` left of [`PICTURE_EDGE`], `background` right of it; grey chroma.
    fn edge_frame(person: u8, background: u8) -> VideoFrame {
      let (width, height) = (usize::from(SIZE.width), usize::from(SIZE.height));
      let mut data = Vec::with_capacity(width * height * 3 / 2);
      for _ in 0..height {
        data.extend((0..width).map(|x| if x < PICTURE_EDGE { person } else { background }));
      }
      data.resize(width * height * 3 / 2, 128);
      VideoFrame::new(SIZE, 0, data).unwrap()
    }
  }

  /// The blurred background leaves the person out (#2701): no glow of the person around them.
  mod blurred_background {
    use super::*;

    #[test]
    fn the_person_does_not_bleed_into_the_blurred_background() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      // A bright person left of x = 80 on a dark wall, the mask agreeing.
      let (width, height) = (usize::from(SIZE.width), usize::from(SIZE.height));
      let mut data = Vec::with_capacity(width * height * 3 / 2);
      for _ in 0..height {
        data.extend((0..width).map(|x| if x < 80 { 220 } else { 30 }));
      }
      data.resize(width * height * 3 / 2, 128);
      let frame = VideoFrame::new(SIZE, 0, data).unwrap();
      let mask = SegmentationMask::new(
        20,
        12,
        (0..12)
          .flat_map(|_| (0..20).map(|x| if x < 10 { 1.0 } else { 0.0 }))
          .collect(),
      )
      .unwrap();
      let effect = BackgroundEffect::Blur(BlurStrength::Strong);
      let output = pollster::block_on(compositor.apply(&frame, &mask, &effect)).unwrap();
      // A strong blur reaches 40 pixels: unweighted, the wall next to the person would glow.
      for x in [92, 100, 110] {
        let value = luma(&output, x, height / 2);
        assert!(value <= 36, "x {x}: {value}");
      }
    }
  }

  /// The browser's camera picture goes in as RGBA and comes out as I420 (#1295): the GPU converts
  /// it as the CPU did before (`rgbx_to_i420`), composited or not.
  #[cfg(any(feature = "native", feature = "web"))]
  mod rgba {
    use super::*;
    use crate::capture_convert::rgbx_to_i420;

    #[test]
    fn without_a_background_the_gpu_converts_like_the_cpu() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let picture = rgba_picture();
      let (width, height) = (u32::from(SIZE.width), u32::from(SIZE.height));
      let mask = SegmentationMask::new(4, 4, vec![0.0; 16]).unwrap();
      let output = pollster::block_on(compositor.apply_rgba(
        width,
        height,
        &picture,
        77,
        &mask,
        &BackgroundEffect::None,
      ))
      .unwrap();
      let expected = rgbx_to_i420(&picture, width, height, 77).unwrap();
      assert_eq!(output.resolution(), expected.resolution());
      assert_eq!(output.timestamp_us(), 77);
      let difference = max_difference(&output, &expected);
      assert!(difference <= 2, "rounding only, not {difference}");
    }

    #[test]
    fn a_picture_composites_like_its_i420_conversion() {
      let picture = rgba_picture();
      let (width, height) = (u32::from(SIZE.width), u32::from(SIZE.height));
      let frame = rgbx_to_i420(&picture, width, height, 0).unwrap();
      let mask = MASK.clone().segment(&frame).unwrap();
      for effect in [
        BackgroundEffect::Blur(BlurStrength::Strong),
        BackgroundEffect::Image(Arc::new(gradient_image())),
      ] {
        // Fresh ones, so neither has a mask history.
        let (Some(mut from_rgba), Some(mut from_i420)) = (
          compositor(EffectsConfig::default()),
          compositor(EffectsConfig::default()),
        ) else {
          return;
        };
        let expected = pollster::block_on(from_i420.apply(&frame, &mask, &effect)).unwrap();
        let output =
          pollster::block_on(from_rgba.apply_rgba(width, height, &picture, 0, &mask, &effect)).unwrap();
        // The RGBA picture keeps its full chroma until the end, the I420 frame had it halved
        // before: the stripes' edges differ a little, nothing else.
        let differences: Vec<u32> = output
          .data()
          .iter()
          .zip(expected.data())
          .map(|(a, b)| u32::from(a.abs_diff(*b)))
          .collect();
        let mean = differences.iter().sum::<u32>() as f64 / differences.len() as f64;
        assert!(mean <= 1.5, "{effect:?}: mean {mean:.2}");
        assert_ne!(
          output.data(),
          rgbx_to_i420(&picture, width, height, 0).unwrap().data()
        );
      }
    }

    #[test]
    fn pictures_of_the_wrong_size_are_refused() {
      let Some(mut compositor) = compositor(EffectsConfig::default()) else {
        return;
      };
      let mask = SegmentationMask::new(4, 4, vec![1.0; 16]).unwrap();
      let effect = BackgroundEffect::Blur(BlurStrength::Light);
      let mut apply = |width: u32, height: u32, bytes: usize| {
        pollster::block_on(compositor.apply_rgba(width, height, &vec![0; bytes], 0, &mask, &effect))
      };
      assert!(matches!(
        apply(16, 8, 16 * 8 * 4 - 1),
        Err(EffectsError::InvalidPicture { .. })
      ));
      assert!(matches!(
        apply(16, 7, 16 * 7 * 4),
        Err(EffectsError::InvalidPicture { .. })
      ));
      assert!(matches!(
        apply(70_000, 2, 0),
        Err(EffectsError::InvalidPicture { .. })
      ));
      assert!(matches!(
        apply(18, 8, 18 * 8 * 4),
        Err(EffectsError::UnsupportedWidth(18))
      ));
      assert!(apply(16, 8, 16 * 8 * 4).is_ok());
      assert!(compositor.takes_rgba(3840, 2160), "4K");
      assert!(!compositor.takes_rgba(65_535, 65_535));
    }

    /// The test frame's stripes and colours as RGBA (a canvas' `getImageData`).
    fn rgba_picture() -> Vec<u8> {
      let (width, height) = (usize::from(SIZE.width), usize::from(SIZE.height));
      let mut rgba = Vec::with_capacity(width * height * 4);
      for y in 0..height {
        for x in 0..width {
          let stripe = if (x + y) / 6 % 2 == 0 { 220 } else { 40 };
          rgba.extend_from_slice(&[stripe, (x * 255 / width) as u8, (y * 255 / height) as u8, 255]);
        }
      }
      rgba
    }

    /// The largest difference between two frames' bytes.
    fn max_difference(a: &VideoFrame, b: &VideoFrame) -> u8 {
      a.data()
        .iter()
        .zip(b.data())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
    }
  }

  /// Runs `effect` on the test frame and compares with `golden/{name}.i420` (mean absolute
  /// difference ≤ 1.5, no pixel off by more than 24: GPUs round differently).
  fn check_golden(name: &str, effect: &BackgroundEffect) {
    let Some(mut compositor) = compositor(EffectsConfig::default()) else {
      return;
    };
    let frame = input_frame();
    let mask = MASK.clone().segment(&frame).unwrap();
    let output = pollster::block_on(compositor.apply(&frame, &mask, effect)).unwrap();
    let path = golden_path(name);
    if std::env::var_os(UPDATE_VARIABLE).is_some() {
      std::fs::write(&path, output.data()).unwrap();
      return;
    }
    let golden = std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    assert_eq!(golden.len(), output.data().len());
    let differences: Vec<u32> = golden
      .iter()
      .zip(output.data())
      .map(|(a, b)| u32::from(a.abs_diff(*b)))
      .collect();
    let mean = differences.iter().sum::<u32>() as f64 / differences.len() as f64;
    let max = differences.iter().copied().max().unwrap_or(0);
    assert!(mean <= 1.5 && max <= 24, "{name}: mean {mean:.2}, max {max}");
    assert_ne!(output.data(), frame.data(), "{name} changed nothing");
  }

  /// `None` (test skipped) when the machine has no GPU adapter at all. One at a time: the Vulkan
  /// loader crashes when test threads create instances and name their objects (debug builds) at
  /// once (`SetDebugUtilsObjectNameEXT`).
  fn compositor(config: EffectsConfig) -> Option<Compositor> {
    static CREATING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _creating = CREATING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match pollster::block_on(Compositor::new(config)) {
      Ok(compositor) => Some(compositor),
      Err(EffectsError::NoAdapter) => {
        eprintln!("skipping: no GPU adapter");
        None
      },
      Err(error) => panic!("{error}"),
    }
  }

  fn input_frame() -> VideoFrame {
    // Diagonal stripes in luma, a horizontal chroma ramp: blur and replacement both show.
    let (width, height) = (usize::from(SIZE.width), usize::from(SIZE.height));
    let mut data = Vec::with_capacity(width * height * 3 / 2);
    for y in 0..height {
      for x in 0..width {
        data.push(if (x + y) / 6 % 2 == 0 { 200 } else { 50 });
      }
    }
    for plane in [0u8, 1] {
      for _ in 0..height / 2 {
        for x in 0..width / 2 {
          let ramp = (x * 255 / (width / 2)) as u8;
          data.push(if plane == 0 { ramp } else { 255 - ramp });
        }
      }
    }
    VideoFrame::new(SIZE, 0, data).unwrap()
  }

  fn gradient_image() -> BackgroundImage {
    let (width, height) = (40u32, 30u32);
    let rgba = (0..height)
      .flat_map(|y| (0..width).flat_map(move |x| [(x * 6) as u8, (y * 8) as u8, 120, 255]))
      .collect();
    BackgroundImage::new(width, height, rgba).unwrap()
  }

  fn solid_image(rgb: [u8; 3]) -> BackgroundImage {
    BackgroundImage::new(4, 4, [rgb[0], rgb[1], rgb[2], 255].repeat(16)).unwrap()
  }

  fn luma(frame: &VideoFrame, x: usize, y: usize) -> u8 {
    frame.planes().0[y * usize::from(frame.resolution().width) + x]
  }

  fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
      .join("tests/golden")
      .join(format!("{name}.i420"))
  }
}
