//! Video encoders and decoders for native clients, and the simulcast encoder that feeds the
//! engine.
//!
//! Encoders sit behind [`VideoEncoder`] so a hardware encoder (VA-API, VideoToolbox, MediaCodec)
//! replaces the software one without touching the rest; [`OpenH264Encoder`] is the software
//! fallback every platform has, and H.264 is decodable in every browser. Browsers use WebCodecs
//! instead of this module.

use openh264::Timestamp;
use openh264::decoder::{Decoder, DecoderConfig};
use openh264::encoder::{
  BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode, UsageType,
};
use openh264::formats::YUVSource;
use teamcraft_proto::{VideoCodec, VideoLayerInfo};
use thiserror::Error;
use tracing::{debug, warn};

use crate::datagram::SimulcastLayer;
use crate::openh264_library::{self, OpenH264LibraryError};
use crate::scroll_align::ScrollAlignment;
use crate::share_policy::share_framerate;
use crate::video::{EncodedVideoFrame, VideoError, VideoFrame, VideoResolution};

/// A keyframe at least this often, so receivers recover from losses without asking.
const KEYFRAME_INTERVAL_FRAMES: u32 = 300;
/// The frame rate OpenH264's rate control plans a screen share's pictures with. A screen
/// delivers a picture only when something changes, mostly a few a second; planned for the
/// layer's 30, every picture got a thirtieth of a second's bits: after a keyframe of text the
/// encoder skipped pictures for seconds, and a keyframe asked for later came out blurred and
/// took ten seconds to sharpen (issue #941). The rate control follows the pictures' timestamps,
/// so a screen that does change 30 times a second still stays within the layer's bitrate.
const SCREEN_PLANNED_FRAMERATE: u8 = 5;
/// A hardware encoder that took this many frames in a row without giving a picture...
const STALL_MIN_FRAMES: u32 = 10;
/// ...over at least this much capture time has stalled; software takes over. Short enough that
/// the others barely notice, long enough for an encoder's start-up latency.
const STALL_MIN_SPAN_US: u64 = 1_500_000;
/// A camera's hardware encoder that gives a picture for fewer than one in
/// [`TRICKLE_FRAMES_PER_PICTURE`] frames over [`TRICKLE_SPAN_US`] of capture time (and at least
/// [`TRICKLE_MIN_FRAMES`] frames) has stalled as well, though it never misses [`STALL_MIN_FRAMES`]
/// in a row (#1719). VideoToolbox drops a picture that misses its 50 ms wait and forces the next
/// frame to a keyframe, so an encoder slow under load could give one picture now and then, and the
/// receiver would show a frozen picture with "weak connection". A healthy one gives one for every
/// frame (`examples/vt_latency.rs`: 3 of 5040 frames missed on an M4 Max with 24 sessions, every
/// core busy and every frame a keyframe; docs/performance.md). Cameras only: a 4K screen layer
/// takes VideoToolbox 20 to 41 ms a picture (#990), and OpenH264 far longer.
const TRICKLE_FRAMES_PER_PICTURE: u32 = 4;
/// ...measured over this much capture time, longer than a start-up and shorter than the 3 s after
/// which a receiver says the video paused...
const TRICKLE_SPAN_US: u64 = 2_000_000;
/// ...and at least this many frames: a camera that delivers only a few frames a second (a dark
/// room) is judged over a longer span.
const TRICKLE_MIN_FRAMES: u32 = 30;

/// Encodes raw frames of one fixed resolution.
pub trait VideoEncoder {
  fn codec(&self) -> VideoCodec;
  /// Which encoder this is (`OpenH264`, the GStreamer element, `MediaCodec`), for logs and for
  /// the detail of a track that encodes nothing (#935).
  fn name(&self) -> &'static str;
  /// Encodes one frame; `None` when the encoder dropped it (rate control).
  fn encode(
    &mut self,
    frame: &VideoFrame,
    is_keyframe_forced: bool,
  ) -> Result<Option<EncodedPicture>, VideoCodecError>;

  /// Hands `frame` to an encoder that works on its own (hardware), so that the layers of a frame
  /// encode at once: one after the other they took the sum of their times, 38 ms for a 4K share at
  /// 30 fps (#990). [`Self::finish`] with the same frame gives its picture. Others encode there.
  fn start(&mut self, _frame: &VideoFrame, _is_keyframe_forced: bool) -> Result<(), VideoCodecError> {
    Ok(())
  }

  /// The picture of `frame`, after [`Self::start`] with it, as [`Self::encode`] gives it.
  fn finish(
    &mut self,
    frame: &VideoFrame,
    is_keyframe_forced: bool,
  ) -> Result<Option<EncodedPicture>, VideoCodecError> {
    self.encode(frame, is_keyframe_forced)
  }

  /// Encodes at `bitrate_bps` and `framerate` from the next frame on, in place: no new encoder,
  /// so no keyframe (#1781). `false` where this encoder can't change them while it runs: it is
  /// then built anew at them, and that one starts with a keyframe.
  fn set_rate(&mut self, _bitrate_bps: u32, _framerate: u8) -> Result<bool, VideoCodecError> {
    Ok(false)
  }
}

/// Decodes one stream.
pub trait VideoDecoder {
  /// Decodes one frame; `None` while the decoder waits for more data (e.g. a keyframe).
  fn decode(&mut self, data: &[u8], timestamp_us: u64) -> Result<Option<VideoFrame>, VideoCodecError>;
}

/// One encoded picture of one layer.
#[derive(Clone, PartialEq, Eq)]
pub struct EncodedPicture {
  pub is_keyframe: bool,
  pub data: Vec<u8>,
}

/// What kind of picture an encoder is tuned for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoContent {
  Camera,
  /// Sharp text, few changes: screen shares.
  Screen,
}

/// The name of [`OpenH264Encoder`].
const OPENH264: &str = "OpenH264";
/// The name of the software encoder every platform has; the others are hardware encoders.
pub const SOFTWARE_ENCODER_NAME: &str = OPENH264;

/// Software H.264 (OpenH264).
pub struct OpenH264Encoder {
  encoder: Encoder,
  resolution: VideoResolution,
  content: VideoContent,
  /// OpenH264 sets itself up with the first frame; until then its options can't be set, and a
  /// new encoder costs no keyframe.
  has_encoded: bool,
}

pub struct OpenH264Decoder {
  decoder: Decoder,
}

/// A hardware encoder that hands over to software for good when it fails (a lost GPU, a driver
/// error mid-call) or stalls (takes frames but gives no pictures, issue #683), with a keyframe so
/// receivers recover right away.
pub struct FallbackEncoder {
  maybe_hardware: Option<Box<dyn VideoEncoder>>,
  /// The hardware encoder's name, also once it is gone.
  hardware_name: &'static str,
  /// Why the hardware encoder was given up, for the error when software can't take over either.
  maybe_hardware_failure: Option<String>,
  maybe_software: Option<Box<dyn VideoEncoder>>,
  make_software: SoftwareEncoderFactory,
  layer: VideoLayerInfo,
  content: VideoContent,
  stall: StallWatch,
  /// The hardware encoder was just given up: software's first picture is a keyframe.
  is_switching: bool,
}

/// Builds the software encoder a [`FallbackEncoder`] switches to (OpenH264; a fake in tests).
pub type SoftwareEncoderFactory =
  Box<dyn Fn(&VideoLayerInfo, VideoContent) -> Result<Box<dyn VideoEncoder>, VideoCodecError> + Send>;

/// Tells a stalled encoder from one that drops a frame now and then: no picture for
/// [`STALL_MIN_FRAMES`] frames spanning [`STALL_MIN_SPAN_US`] of capture time, or a picture for
/// fewer than one in [`TRICKLE_FRAMES_PER_PICTURE`] frames over [`TRICKLE_SPAN_US`] (a trickle,
/// #1719). Measured with the frames' own timestamps, so it needs no clock of its own.
#[derive(Debug, Default)]
struct StallWatch {
  maybe_first_unanswered_us: Option<u64>,
  unanswered_frames: u32,
  /// The frames and pictures since the trickle window started (at its first frame).
  maybe_window_start_us: Option<u64>,
  window_frames: u32,
  window_pictures: u32,
}

/// What a [`FallbackEncoder`]'s hardware made of one frame.
enum HardwareAnswer {
  /// A picture, or none for this frame (encoder latency, a dropped frame).
  Encoded(Option<EncodedPicture>),
  /// The hardware is gone (failed or stalled), or was already.
  Gone,
}

/// Encodes every simulcast layer of one track from the full-size frames, skipping layers no
/// receiver needs (the SFU's `LayersNeeded`) and honouring keyframe requests per layer.
pub struct SimulcastEncoder {
  layers: Vec<LayerEncoder>,
  /// A screen share's layers lower their frame rate with their bitrate (#1733); a camera's keep
  /// it.
  content: VideoContent,
}

struct LayerEncoder {
  /// The layer as planned now: its size as encoded, its whole bitrate and frame rate.
  info: VideoLayerInfo,
  /// What the uplink gives it (the engine's last `LayerBitrates` for it, #939); `None` before any.
  maybe_uplink_bps: Option<u32>,
  /// What the encoder encodes at: the layer's bitrate, or the uplink's where less.
  bitrate_bps: u32,
  /// The frames per second it takes: the layer's, or a screen layer's share of it on a limited
  /// uplink ([`share_framerate`]).
  framerate: u8,
  encoder: Box<dyn VideoEncoder>,
  is_needed: bool,
  wants_keyframe: bool,
  /// When it was last given a frame (capture time): a layer at a lower rate than the capture
  /// (a share's 15 fps base under a 30 fps top, #1733) takes only the frames its rate allows.
  maybe_last_frame_us: Option<u64>,
  /// A frame came that this layer left out for its rate: the picture it shows isn't encoded yet.
  /// The sender gives it the last picture again once it is due ([`SimulcastEncoder::is_catch_up_due`]):
  /// a still screen sends no next frame, and a slide that came right after another picture
  /// waited for the idle refresh, a second later, or was never sent.
  has_missed_frame: bool,
  /// A screen layer shrunk from a larger picture is shrunk along the page's scroll, so a scroll
  /// moves it by whole pixels (#2473): OpenH264's screen mode coded a keyframe for most pictures
  /// of a page scrolled by half pixels.
  scroll: ScrollAlignment,
}

#[derive(Debug, Error)]
pub enum VideoCodecError {
  #[error("video codec: {0}")]
  Codec(String),
  #[error(transparent)]
  Frame(#[from] VideoError),
  #[error("layer {0} does not exist")]
  UnknownLayer(u8),
  #[error(transparent)]
  Library(#[from] OpenH264LibraryError),
}

impl OpenH264Encoder {
  pub fn new(layer: &VideoLayerInfo, content: VideoContent) -> Result<Self, VideoCodecError> {
    Ok(Self {
      encoder: Self::build(content, layer.max_bitrate_bps, layer.max_framerate)?,
      resolution: VideoResolution {
        width: layer.width,
        height: layer.height,
      },
      content,
      has_encoded: false,
    })
  }

  fn build(content: VideoContent, bitrate_bps: u32, framerate: u8) -> Result<Encoder, VideoCodecError> {
    let (usage, rate_control) = match content {
      VideoContent::Camera => (UsageType::CameraVideoRealTime, RateControlMode::Bitrate),
      VideoContent::Screen => (UsageType::ScreenContentRealTime, RateControlMode::Timestamp),
    };
    let config = EncoderConfig::new()
      .bitrate(BitRate::from_bps(bitrate_bps))
      .max_frame_rate(FrameRate::from_hz(f32::from(Self::planned_framerate(
        content, framerate,
      ))))
      .usage_type(usage)
      .rate_control_mode(rate_control)
      .intra_frame_period(IntraFramePeriod::from_num_frames(KEYFRAME_INTERVAL_FRAMES));
    Encoder::with_api_config(openh264_library::api()?, config).map_err(codec_error)
  }

  /// The frame rate the rate control plans with: a screen's at most
  /// [`SCREEN_PLANNED_FRAMERATE`].
  fn planned_framerate(content: VideoContent, framerate: u8) -> u8 {
    match content {
      VideoContent::Camera => framerate.max(1),
      VideoContent::Screen => framerate.clamp(1, SCREEN_PLANNED_FRAMERATE),
    }
  }
}

impl VideoEncoder for OpenH264Encoder {
  fn codec(&self) -> VideoCodec {
    VideoCodec::H264
  }

  fn name(&self) -> &'static str {
    OPENH264
  }

  fn encode(
    &mut self,
    frame: &VideoFrame,
    is_keyframe_forced: bool,
  ) -> Result<Option<EncodedPicture>, VideoCodecError> {
    let frame = frame.at_size(self.resolution)?;
    if is_keyframe_forced {
      self.encoder.force_intra_frame();
    }
    let timestamp = Timestamp::from_millis(frame.timestamp_us() / 1000);
    let bitstream = self
      .encoder
      .encode_at(&I420(&frame), timestamp)
      .map_err(codec_error)?;
    self.has_encoded = true;
    let is_keyframe = match bitstream.frame_type() {
      FrameType::IDR | FrameType::I => true,
      FrameType::P | FrameType::IPMixed => false,
      FrameType::Skip | FrameType::Invalid => return Ok(None),
    };
    Ok(Some(EncodedPicture {
      is_keyframe,
      data: bitstream.to_vec(),
    }))
  }

  fn set_rate(&mut self, bitrate_bps: u32, framerate: u8) -> Result<bool, VideoCodecError> {
    let planned = Self::planned_framerate(self.content, framerate);
    if !self.has_encoded {
      self.encoder = Self::build(self.content, bitrate_bps, planned)?;
      return Ok(true);
    }
    match teamcraft_desktop_native::set_openh264_rate(&mut self.encoder, bitrate_bps, f32::from(planned)) {
      Ok(()) => Ok(true),
      Err(error) => {
        // Not expected of a running encoder; a new one at the rate does the same with a keyframe.
        warn!(%error, bitrate_bps, framerate, "OpenH264 keeps its rate; a new encoder takes over");
        Ok(false)
      },
    }
  }
}

impl OpenH264Decoder {
  pub fn new() -> Result<Self, VideoCodecError> {
    let decoder =
      Decoder::with_api_config(openh264_library::api()?, DecoderConfig::new()).map_err(codec_error)?;
    Ok(Self { decoder })
  }
}

impl VideoDecoder for OpenH264Decoder {
  fn decode(&mut self, data: &[u8], timestamp_us: u64) -> Result<Option<VideoFrame>, VideoCodecError> {
    let Some(picture) = self.decoder.decode(data).map_err(codec_error)? else {
      return Ok(None);
    };
    let (width, height) = picture.dimensions();
    let resolution = VideoResolution {
      width: u16::try_from(width).map_err(|_| VideoCodecError::Codec("frame too wide".into()))?,
      height: u16::try_from(height).map_err(|_| VideoCodecError::Codec("frame too high".into()))?,
    };
    let (y_stride, u_stride, v_stride) = picture.strides();
    let mut data = Vec::with_capacity(width * height * 3 / 2);
    copy_plane(picture.y(), y_stride, width, height, &mut data);
    copy_plane(picture.u(), u_stride, width / 2, height / 2, &mut data);
    copy_plane(picture.v(), v_stride, width / 2, height / 2, &mut data);
    Ok(Some(VideoFrame::new(resolution, timestamp_us, data)?))
  }
}

impl FallbackEncoder {
  /// Falls back to OpenH264.
  pub fn new(hardware: Box<dyn VideoEncoder>, layer: &VideoLayerInfo, content: VideoContent) -> Self {
    Self::with_software(
      hardware,
      layer,
      content,
      Box::new(|layer, content| Ok(Box::new(OpenH264Encoder::new(layer, content)?) as Box<dyn VideoEncoder>)),
    )
  }

  /// Falls back to what `make_software` builds.
  pub fn with_software(
    hardware: Box<dyn VideoEncoder>,
    layer: &VideoLayerInfo,
    content: VideoContent,
    make_software: SoftwareEncoderFactory,
  ) -> Self {
    Self {
      hardware_name: hardware.name(),
      maybe_hardware: Some(hardware),
      maybe_hardware_failure: None,
      maybe_software: None,
      make_software,
      layer: layer.clone(),
      content,
      stall: StallWatch::default(),
      is_switching: false,
    }
  }

  /// Whether the hardware encoder still does the work.
  pub fn is_hardware(&self) -> bool {
    self.maybe_hardware.is_some()
  }

  /// What the hardware made of `frame` (handed to it with [`VideoEncoder::start`] or not);
  /// [`HardwareAnswer::Gone`] once it failed or stalled (it is then dropped, and software takes
  /// over).
  fn encode_in_hardware(&mut self, frame: &VideoFrame, is_keyframe_forced: bool) -> HardwareAnswer {
    let Some(hardware) = self.maybe_hardware.as_mut() else {
      return HardwareAnswer::Gone;
    };
    let layer = (self.layer.width, self.layer.height);
    match hardware.finish(frame, is_keyframe_forced) {
      Ok(Some(_)) if self.stall.is_trickling_after(frame.timestamp_us(), true) && self.is_camera() => {
        self.give_up_trickling()
      },
      Ok(Some(picture)) => HardwareAnswer::Encoded(Some(picture)),
      Ok(None) if self.stall.is_stalled_after(frame.timestamp_us()) => {
        let encoder = self.hardware_name;
        warn!(
          encoder,
          ?layer,
          "hardware encoder gives no pictures; continuing in software"
        );
        self.give_up_hardware("it gave no pictures".into())
      },
      Ok(None) if self.stall.is_trickling_after(frame.timestamp_us(), false) && self.is_camera() => {
        self.give_up_trickling()
      },
      Ok(None) => HardwareAnswer::Encoded(None),
      Err(error) => self.hardware_failed(&error),
    }
  }

  /// Whether this layer is a camera's: only those hand over when the hardware trickles.
  fn is_camera(&self) -> bool {
    self.content == VideoContent::Camera
  }

  /// The hardware gives a picture for only a few frames (#1719): software takes over.
  fn give_up_trickling(&mut self) -> HardwareAnswer {
    let encoder = self.hardware_name;
    let layer = (self.layer.width, self.layer.height);
    warn!(
      encoder,
      ?layer,
      "hardware encoder gives a picture for fewer than one in {TRICKLE_FRAMES_PER_PICTURE} frames; \
       continuing in software"
    );
    self.give_up_hardware("it gave pictures for few frames".into())
  }

  fn hardware_failed(&mut self, error: &VideoCodecError) -> HardwareAnswer {
    let encoder = self.hardware_name;
    let layer = (self.layer.width, self.layer.height);
    warn!(%error, encoder, ?layer, "hardware encoder failed; continuing in software");
    self.give_up_hardware(error.to_string())
  }

  /// Drops the hardware encoder, which failed for `reason`; software takes over, starting with a
  /// keyframe.
  fn give_up_hardware(&mut self, reason: String) -> HardwareAnswer {
    self.maybe_hardware = None;
    self.maybe_hardware_failure = Some(reason);
    self.is_switching = true;
    HardwareAnswer::Gone
  }

  /// Why neither encoder works: what became of the hardware one, and `error` of the software one
  /// that couldn't be built (#935: the failure the user sees names both).
  fn without_software(&self, error: &VideoCodecError) -> VideoCodecError {
    let hardware = self.hardware_name;
    let why = self.maybe_hardware_failure.as_deref().unwrap_or("it is gone");
    VideoCodecError::Codec(format!(
      "{hardware} failed ({why}), and {OPENH264} could not take over: {error}"
    ))
  }
}

impl VideoEncoder for FallbackEncoder {
  fn codec(&self) -> VideoCodec {
    VideoCodec::H264
  }

  /// The encoder doing the work: the hardware's until it is gone, then the software's.
  fn name(&self) -> &'static str {
    match (&self.maybe_hardware, &self.maybe_software) {
      (Some(hardware), _) => hardware.name(),
      (None, Some(software)) => software.name(),
      (None, None) => OPENH264,
    }
  }

  fn encode(
    &mut self,
    frame: &VideoFrame,
    is_keyframe_forced: bool,
  ) -> Result<Option<EncodedPicture>, VideoCodecError> {
    self.start(frame, is_keyframe_forced)?;
    self.finish(frame, is_keyframe_forced)
  }

  fn start(&mut self, frame: &VideoFrame, is_keyframe_forced: bool) -> Result<(), VideoCodecError> {
    if let Some(hardware) = self.maybe_hardware.as_mut()
      && let Err(error) = hardware.start(frame, is_keyframe_forced)
    {
      self.hardware_failed(&error);
    }
    Ok(())
  }

  fn finish(
    &mut self,
    frame: &VideoFrame,
    is_keyframe_forced: bool,
  ) -> Result<Option<EncodedPicture>, VideoCodecError> {
    if let HardwareAnswer::Encoded(maybe_picture) = self.encode_in_hardware(frame, is_keyframe_forced) {
      return Ok(maybe_picture);
    }
    let software = match self.maybe_software.take() {
      Some(software) => software,
      None => {
        (self.make_software)(&self.layer, self.content).map_err(|error| self.without_software(&error))?
      },
    };
    let is_switching = std::mem::take(&mut self.is_switching);
    let software = self.maybe_software.insert(software);
    software.encode(frame, is_keyframe_forced || is_switching)
  }

  /// The encoder at work changes its rate; software built later starts at it.
  fn set_rate(&mut self, bitrate_bps: u32, framerate: u8) -> Result<bool, VideoCodecError> {
    self.layer.max_bitrate_bps = bitrate_bps;
    self.layer.max_framerate = framerate;
    if let Some(hardware) = self.maybe_hardware.as_mut() {
      match hardware.set_rate(bitrate_bps, framerate) {
        Ok(is_changed) => return Ok(is_changed),
        Err(error) => {
          self.hardware_failed(&error);
        },
      }
    }
    match self.maybe_software.as_mut() {
      Some(software) => software.set_rate(bitrate_bps, framerate),
      // Built at the new rate once it takes over.
      None => Ok(true),
    }
  }
}

impl StallWatch {
  /// Counts a frame of `timestamp_us` in the trickle window, with a picture or not; `true` once
  /// the window is full and gave too few pictures. A full window starts again.
  /// A picture also ends a run of frames without one ([`Self::is_stalled_after`]).
  fn is_trickling_after(&mut self, timestamp_us: u64, has_picture: bool) -> bool {
    if has_picture {
      self.maybe_first_unanswered_us = None;
      self.unanswered_frames = 0;
    }
    let start_us = *self.maybe_window_start_us.get_or_insert(timestamp_us);
    self.window_frames = self.window_frames.saturating_add(1);
    self.window_pictures = self.window_pictures.saturating_add(u32::from(has_picture));
    let is_full =
      self.window_frames >= TRICKLE_MIN_FRAMES && timestamp_us.saturating_sub(start_us) >= TRICKLE_SPAN_US;
    if !is_full {
      return false;
    }
    let is_trickling = self.window_pictures.saturating_mul(TRICKLE_FRAMES_PER_PICTURE) < self.window_frames;
    self.maybe_window_start_us = None;
    self.window_frames = 0;
    self.window_pictures = 0;
    is_trickling
  }

  /// Counts a frame that gave no picture; `true` once that makes a stall.
  fn is_stalled_after(&mut self, timestamp_us: u64) -> bool {
    let first_us = *self.maybe_first_unanswered_us.get_or_insert(timestamp_us);
    self.unanswered_frames = self.unanswered_frames.saturating_add(1);
    self.unanswered_frames >= STALL_MIN_FRAMES && timestamp_us.saturating_sub(first_us) >= STALL_MIN_SPAN_US
  }
}

impl SimulcastEncoder {
  /// One encoder per layer from `make_encoder` (a hardware one where available).
  pub fn new(
    layers: &[VideoLayerInfo],
    mut make_encoder: impl FnMut(&VideoLayerInfo) -> Result<Box<dyn VideoEncoder>, VideoCodecError>,
  ) -> Result<Self, VideoCodecError> {
    let layers = layers
      .iter()
      .map(|info| {
        Ok(LayerEncoder {
          info: info.clone(),
          maybe_uplink_bps: None,
          bitrate_bps: info.max_bitrate_bps,
          framerate: info.max_framerate,
          encoder: make_encoder(info)?,
          is_needed: true,
          wants_keyframe: true,
          maybe_last_frame_us: None,
          has_missed_frame: false,
          scroll: ScrollAlignment::default(),
        })
      })
      .collect::<Result<_, VideoCodecError>>()?;
    Ok(Self {
      layers,
      content: VideoContent::Camera,
    })
  }

  /// The layers carry `content`: a screen share's lower their frame rate with their bitrate.
  pub fn with_content(mut self, content: VideoContent) -> Self {
    self.content = content;
    self
  }

  /// The layers as encoded now: their sizes, and their bitrates and frame rates as planned.
  pub fn infos(&self) -> Vec<VideoLayerInfo> {
    self.layers.iter().map(|layer| layer.info.clone()).collect()
  }

  /// Only `layers` are encoded from now on (the SFU's `LayersNeeded`); a layer coming back starts
  /// with a keyframe.
  pub fn set_needed_layers(&mut self, layers: &[u8]) {
    for layer in &mut self.layers {
      let is_needed = layers.contains(&layer.info.layer);
      if is_needed && !layer.is_needed {
        layer.wants_keyframe = true;
      }
      layer.is_needed = is_needed;
    }
  }

  /// Whether a needed layer waits for a keyframe (asked for, not yet encoded).
  pub fn wants_keyframe(&self) -> bool {
    self
      .layers
      .iter()
      .any(|layer| layer.is_needed && layer.wants_keyframe)
  }

  /// Whether anybody receives a layer; with none, encoding is wasted.
  pub fn has_needed_layers(&self) -> bool {
    self.layers.iter().any(|layer| layer.is_needed)
  }

  /// Whether a needed layer left out the last frame for its rate and would take one stamped
  /// `timestamp_us`: the sender gives it the last picture again then, so a picture that came
  /// too early for a layer reaches it within the layer's frame interval.
  pub fn is_catch_up_due(&self, timestamp_us: u64) -> bool {
    self
      .layers
      .iter()
      .any(|layer| layer.is_needed && layer.has_missed_frame && layer.would_be_due(timestamp_us))
  }

  /// Encodes `frame` on the lowest layer although no layer is needed, only to learn whether the
  /// encoders work: a started track's first picture says so, also while nobody takes a layer yet
  /// or the uplink holds them all back (#935: such a track was taken for one whose encoder
  /// failed). The picture is dropped; `true` if one came out. The layer starts with a keyframe
  /// once it is needed.
  pub fn encode_unsent(&mut self, frame: &VideoFrame) -> Result<bool, VideoCodecError> {
    let Some(layer) = self.layers.first_mut() else {
      return Ok(false);
    };
    layer.wants_keyframe = true;
    Ok(layer.encoder.encode(frame, false)?.is_some())
  }

  /// The encoders at work, e.g. `vtenc_h264`, or `vtenc_h264, OpenH264` once a layer fell back.
  pub fn encoder_names(&self) -> String {
    let mut names: Vec<&'static str> = Vec::new();
    for layer in &self.layers {
      let name = layer.encoder.name();
      if !names.contains(&name) {
        names.push(name);
      }
    }
    names.join(", ")
  }

  pub fn request_keyframe(&mut self, layer: u8) -> Result<(), VideoCodecError> {
    let encoder = self
      .layers
      .iter_mut()
      .find(|encoder| encoder.info.layer == layer)
      .ok_or(VideoCodecError::UnknownLayer(layer))?;
    encoder.wants_keyframe = true;
    Ok(())
  }

  /// The same layers at a new size (the source changed size, #931): every layer gets a new
  /// encoder from `make_encoder`, which starts with a keyframe. On an error the old encoders stay.
  pub fn resize(
    &mut self,
    layers: &[VideoLayerInfo],
    mut make_encoder: impl FnMut(&VideoLayerInfo) -> Result<Box<dyn VideoEncoder>, VideoCodecError>,
  ) -> Result<(), VideoCodecError> {
    let mut rebuilt = Vec::with_capacity(self.layers.len());
    for layer in &self.layers {
      let info = layers
        .iter()
        .find(|info| info.layer == layer.info.layer)
        .ok_or(VideoCodecError::UnknownLayer(layer.info.layer))?;
      // A bitrate lowered for the uplink stays lowered, and the rates stepped for the share
      // policy stay stepped: only the size is new.
      let info = VideoLayerInfo {
        width: info.width,
        height: info.height,
        ..layer.info.clone()
      };
      let (bitrate_bps, framerate) = self.content.encoded_rate(&info, layer.maybe_uplink_bps);
      let built = VideoLayerInfo {
        max_bitrate_bps: bitrate_bps,
        max_framerate: framerate,
        ..info.clone()
      };
      rebuilt.push((info, bitrate_bps, framerate, make_encoder(&built)?));
    }
    for (layer, (info, bitrate_bps, framerate, encoder)) in self.layers.iter_mut().zip(rebuilt) {
      layer.info = info;
      layer.bitrate_bps = bitrate_bps;
      layer.framerate = framerate;
      layer.encoder = encoder;
      layer.wants_keyframe = true;
    }
    Ok(())
  }

  /// Encodes the layers at `bitrates` (layer, bit/s) from the uplink from now on (#939: the top
  /// layer of a camera at less than its bitrate on a limited uplink; a screen layer then also at
  /// a lower frame rate, #1733). A layer whose rate changes keeps its encoder where that changes
  /// in place, without a keyframe (#1781); else it gets a new encoder from `make_encoder`, which
  /// starts with a keyframe. On an error that layer keeps its encoder and rate. A bitrate of 0 or
  /// of an unknown layer is ignored.
  pub fn set_bitrates(
    &mut self,
    bitrates: &[(u8, u32)],
    mut make_encoder: impl FnMut(&VideoLayerInfo) -> Result<Box<dyn VideoEncoder>, VideoCodecError>,
  ) -> Result<(), VideoCodecError> {
    let content = self.content;
    for layer in &mut self.layers {
      let Some(&(_, bitrate_bps)) = bitrates.iter().find(|(id, _)| *id == layer.info.layer) else {
        continue;
      };
      if bitrate_bps == 0 {
        continue;
      }
      if layer.maybe_uplink_bps == Some(bitrate_bps) {
        continue;
      }
      layer.retune(content, layer.info.clone(), Some(bitrate_bps), &mut make_encoder)?;
    }
    Ok(())
  }

  /// The layers take the bitrates and frame rates of `infos` (a screen share's rate stepped for
  /// its encoders' load, #1777), matched by layer, keeping their sizes; in place where the
  /// encoders can (#1781), else rebuilt. The uplink's bitrate still caps them. Layers `infos`
  /// doesn't name keep theirs.
  pub fn set_rates(
    &mut self,
    infos: &[VideoLayerInfo],
    mut make_encoder: impl FnMut(&VideoLayerInfo) -> Result<Box<dyn VideoEncoder>, VideoCodecError>,
  ) -> Result<(), VideoCodecError> {
    let content = self.content;
    for layer in &mut self.layers {
      let Some(planned) = infos.iter().find(|info| info.layer == layer.info.layer) else {
        continue;
      };
      let info = VideoLayerInfo {
        max_bitrate_bps: planned.max_bitrate_bps,
        max_framerate: planned.max_framerate,
        ..layer.info.clone()
      };
      if info == layer.info {
        continue;
      }
      let maybe_uplink_bps = layer.maybe_uplink_bps;
      layer.retune(content, info, maybe_uplink_bps, &mut make_encoder)?;
    }
    Ok(())
  }

  /// Encodes `frame` for every needed layer, lowest layer first. A layer half the size of a
  /// larger one is shrunk from that one's picture (2x2 averages): a 1080p camera's 360p layer
  /// from its 720p one rather than by three from 1080p, which is sharper and cheaper (#967). Every
  /// layer gets its frame before the first picture is taken, so hardware encoders work on them at
  /// once (#990).
  pub fn encode(&mut self, frame: &VideoFrame) -> Result<Vec<EncodedVideoFrame>, VideoCodecError> {
    let timestamp = EncodedVideoFrame::rtp_timestamp(frame.timestamp_us());
    let mut encoded = Vec::new();
    let mut started = Vec::new();
    let maybe_failure = self.start_layers(frame, &mut started).err();
    let mut layers_left = started.into_iter();
    if let Some(error) = maybe_failure {
      self.ask_keyframes_again(layers_left);
      return Err(error);
    }
    while let Some(StartedLayer {
      index,
      maybe_shrunk,
      wants_keyframe,
    }) = layers_left.next()
    {
      let layer = &mut self.layers[index];
      let maybe_picture = match layer
        .encoder
        .finish(maybe_shrunk.as_ref().unwrap_or(frame), wants_keyframe)
      {
        Ok(maybe_picture) => maybe_picture,
        Err(error) => {
          layer.wants_keyframe = wants_keyframe;
          self.ask_keyframes_again(layers_left);
          return Err(error);
        },
      };
      let Some(picture) = maybe_picture else {
        // A dropped frame doesn't satisfy a keyframe request: the next frame asks again.
        layer.wants_keyframe = wants_keyframe;
        // A screen's encoder that drops a picture (OpenH264's rate control, after a keyframe that
        // took more than its share of the bitrate) gets it again once due, like a picture left
        // out for the rate: a still screen sends no next frame, and a slide that came right
        // after a keyframe never reached the layer until the next slide, seconds later (#2218).
        // A camera's next frame comes anyway.
        layer.has_missed_frame |= self.content == VideoContent::Screen;
        continue;
      };
      encoded.push(EncodedVideoFrame {
        codec: layer.encoder.codec(),
        layer: SimulcastLayer::new(layer.info.layer)
          .map_err(|_| VideoCodecError::UnknownLayer(layer.info.layer))?,
        timestamp,
        is_keyframe: picture.is_keyframe,
        data: picture.data,
      });
    }
    encoded.reverse();
    Ok(encoded)
  }

  /// Hands `frame` to each needed layer's encoder, from the top down, into `started`. A layer
  /// half the size of a larger one is shrunk from that one's picture.
  fn start_layers(
    &mut self,
    frame: &VideoFrame,
    started: &mut Vec<StartedLayer>,
  ) -> Result<(), VideoCodecError> {
    for (index, layer) in self.layers.iter_mut().enumerate().rev() {
      if !layer.is_needed {
        continue;
      }
      if !layer.is_due(frame.timestamp_us()) {
        layer.has_missed_frame = true;
        continue;
      }
      layer.has_missed_frame = false;
      let size = VideoResolution {
        width: layer.info.width,
        height: layer.info.height,
      };
      let source = started
        .iter()
        .filter_map(|layer| layer.maybe_shrunk.as_ref())
        .find(|picture| {
          let larger = picture.resolution();
          larger.width == size.width * 2 && larger.height == size.height * 2
        })
        .unwrap_or(frame);
      let maybe_shrunk = if source.resolution() == size {
        None
      } else if self.content == VideoContent::Screen {
        Some(layer.scroll.align(source, size)?.scaled(size)?)
      } else {
        Some(source.scaled(size)?)
      };
      let wants_keyframe = layer.wants_keyframe;
      layer
        .encoder
        .start(maybe_shrunk.as_ref().unwrap_or(source), wants_keyframe)?;
      layer.wants_keyframe = false;
      started.push(StartedLayer {
        index,
        maybe_shrunk,
        wants_keyframe,
      });
    }
    Ok(())
  }

  /// The layers of `unfinished` gave no picture: their keyframe requests stand.
  fn ask_keyframes_again(&mut self, unfinished: impl Iterator<Item = StartedLayer>) {
    for layer in unfinished {
      self.layers[layer.index].wants_keyframe |= layer.wants_keyframe;
    }
  }
}

impl LayerEncoder {
  /// Whether a frame captured at `timestamp_us` is due for this layer at its frame rate, and if
  /// so, notes it. A little early counts (three quarters of the interval): captures jitter.
  fn is_due(&mut self, timestamp_us: u64) -> bool {
    let is_due = self.would_be_due(timestamp_us);
    if is_due {
      self.maybe_last_frame_us = Some(timestamp_us);
    }
    is_due
  }

  fn would_be_due(&self, timestamp_us: u64) -> bool {
    let interval_us = 1_000_000 / u64::from(self.framerate.max(1));
    self
      .maybe_last_frame_us
      // A timestamp not after the last one (a restarted or synthetic clock) is never held back.
      .is_none_or(|last| timestamp_us <= last || timestamp_us - last >= interval_us * 3 / 4)
  }
}

impl LayerEncoder {
  /// Encodes as `info` plans it within `maybe_uplink_bps`: the running encoder changes its rate
  /// in place where it can, else a new one from `make_encoder` takes over with a keyframe. On an
  /// error nothing changes.
  fn retune(
    &mut self,
    content: VideoContent,
    info: VideoLayerInfo,
    maybe_uplink_bps: Option<u32>,
    make_encoder: &mut impl FnMut(&VideoLayerInfo) -> Result<Box<dyn VideoEncoder>, VideoCodecError>,
  ) -> Result<(), VideoCodecError> {
    let (bitrate_bps, framerate) = content.encoded_rate(&info, maybe_uplink_bps);
    if (bitrate_bps, framerate) != (self.bitrate_bps, self.framerate) {
      if self.encoder.set_rate(bitrate_bps, framerate)? {
        debug!(
          layer = info.layer,
          bitrate_bps, framerate, "layer rate changed in place"
        );
      } else {
        let built = VideoLayerInfo {
          max_bitrate_bps: bitrate_bps,
          max_framerate: framerate,
          ..info.clone()
        };
        self.encoder = make_encoder(&built)?;
        self.wants_keyframe = true;
      }
    }
    self.info = info;
    self.maybe_uplink_bps = maybe_uplink_bps;
    self.bitrate_bps = bitrate_bps;
    self.framerate = framerate;
    Ok(())
  }
}

impl VideoContent {
  /// The bitrate and frame rate a layer planned as `info` is encoded at within
  /// `maybe_uplink_bps`: a screen layer keeps its pictures' quality and lowers its frame rate with
  /// its bitrate (#1733, [`share_framerate`]); a camera layer keeps its frame rate.
  fn encoded_rate(self, info: &VideoLayerInfo, maybe_uplink_bps: Option<u32>) -> (u32, u8) {
    let bitrate_bps = maybe_uplink_bps.map_or(info.max_bitrate_bps, |uplink_bps| {
      uplink_bps.min(info.max_bitrate_bps)
    });
    let framerate = match self {
      Self::Camera => info.max_framerate,
      Self::Screen => share_framerate(info, bitrate_bps),
    };
    (bitrate_bps, framerate.max(1))
  }
}

/// A layer handed its frame ([`VideoEncoder::start`]) whose picture is still to be taken.
struct StartedLayer {
  /// Its place in [`SimulcastEncoder`]'s layers.
  index: usize,
  /// Its picture, where the frame is shrunk for it.
  maybe_shrunk: Option<VideoFrame>,
  wants_keyframe: bool,
}

/// [`VideoFrame`] as OpenH264's input (contiguous I420, no padding).
struct I420<'a>(&'a VideoFrame);

impl YUVSource for I420<'_> {
  fn dimensions(&self) -> (usize, usize) {
    let resolution = self.0.resolution();
    (usize::from(resolution.width), usize::from(resolution.height))
  }

  fn strides(&self) -> (usize, usize, usize) {
    let width = usize::from(self.0.resolution().width);
    (width, width / 2, width / 2)
  }

  fn y(&self) -> &[u8] {
    self.0.planes().0
  }

  fn u(&self) -> &[u8] {
    self.0.planes().1
  }

  fn v(&self) -> &[u8] {
    self.0.planes().2
  }
}

/// Copies a plane with row padding (`stride`) into a tight buffer.
fn copy_plane(plane: &[u8], stride: usize, width: usize, height: usize, out: &mut Vec<u8>) {
  for row in plane.chunks(stride).take(height) {
    out.extend_from_slice(&row[..width.min(row.len())]);
  }
}

fn codec_error(error: impl std::fmt::Display) -> VideoCodecError {
  VideoCodecError::Codec(error.to_string())
}

// Encoded bytes don't belong in logs.
impl std::fmt::Debug for EncodedPicture {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EncodedPicture")
      .field("is_keyframe", &self.is_keyframe)
      .field("bytes", &self.data.len())
      .finish()
  }
}

/// An I420 frame as NV12 with the encoder's stride and slice height (rows padded with zeros).
// Used by the hardware encoders (MediaCodec, GStreamer); tested on every platform.
#[cfg_attr(not(any(target_os = "android", feature = "gstreamer")), allow(dead_code))]
pub(crate) fn nv12_bytes(frame: &VideoFrame, stride: usize, slice_height: usize) -> Vec<u8> {
  let width = usize::from(frame.resolution().width);
  let height = usize::from(frame.resolution().height);
  let chroma_width = width.div_ceil(2);
  let chroma_height = height.div_ceil(2);
  let mut nv12 = vec![0; stride * slice_height + stride * chroma_height];
  let (luma, cb, cr) = frame.planes();
  for row in 0..height {
    nv12[row * stride..row * stride + width].copy_from_slice(&luma[row * width..(row + 1) * width]);
  }
  let chroma_start = stride * slice_height;
  for row in 0..chroma_height {
    let line = &mut nv12[chroma_start + row * stride..chroma_start + row * stride + 2 * chroma_width];
    for column in 0..chroma_width {
      line[2 * column] = cb[row * chroma_width + column];
      line[2 * column + 1] = cr[row * chroma_width + column];
    }
  }
  nv12
}

/// Whether an Annex B picture already carries its SPS (NAL type 7) up front.
// Used by the Android MediaCodec encoder; tested on every platform.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn starts_with_sps(data: &[u8]) -> bool {
  let header = match data {
    [0, 0, 0, 1, header, ..] | [0, 0, 1, header, ..] => *header,
    _ => return false,
  };
  header & 0x1f == 7
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;
  use std::sync::{Arc, Mutex};

  use teamcraft_proto::ScreenContentMode;

  use super::*;
  use crate::video::{screen_layers, simulcast_layers};

  const HD: VideoResolution = VideoResolution {
    width: 1280,
    height: 720,
  };

  #[test]
  #[cfg_attr(
    not(feature = "openh264-source"),
    ignore = "needs OpenH264: --features openh264-source"
  )]
  fn h264_round_trip_keeps_the_picture() {
    let layer = simulcast_layers(HD, 30, 2_000_000, 1).remove(0);
    let mut encoder = OpenH264Encoder::new(&layer, VideoContent::Camera).unwrap();
    let mut decoder = OpenH264Decoder::new().unwrap();
    let mut last = None;
    for index in 0..10 {
      let frame = test_pattern(HD, index);
      let picture = encoder.encode(&frame, false).unwrap().unwrap();
      assert_eq!(
        picture.is_keyframe,
        index == 0,
        "only the first frame is a keyframe"
      );
      if let Some(decoded) = decoder.decode(&picture.data, frame.timestamp_us()).unwrap() {
        last = Some((frame, decoded));
      }
    }
    let (original, decoded) = last.unwrap();
    assert_eq!(decoded.resolution(), HD);
    let psnr = luma_psnr(&original, &decoded);
    assert!(psnr > 30.0, "PSNR {psnr:.1} dB");
  }

  /// Issues #939 and #1781: a layer whose bitrate changes keeps its encoder, which OpenH264
  /// changes in place: no new encoder and no keyframe on any layer. A resize rebuilds every layer,
  /// the lowered one at its lowered bitrate.
  #[test]
  #[cfg_attr(
    not(feature = "openh264-source"),
    ignore = "needs OpenH264: --features openh264-source"
  )]
  fn a_layer_bitrate_change_keeps_the_encoder_and_sends_no_keyframe() {
    let layers = simulcast_layers(HD, 30, 1_600_000, 3);
    let built: Arc<Mutex<Vec<(u8, u32)>>> = Arc::default();
    let make = |built: Arc<Mutex<Vec<(u8, u32)>>>| {
      move |info: &VideoLayerInfo| {
        built.lock().unwrap().push((info.layer, info.max_bitrate_bps));
        Ok(Box::new(OpenH264Encoder::new(info, VideoContent::Camera)?) as Box<dyn VideoEncoder>)
      }
    };
    let mut simulcast = SimulcastEncoder::new(&layers, make(Arc::clone(&built))).unwrap();
    let mut index = 0;
    encode_frames(&mut simulcast, &mut index, 30);
    built.lock().unwrap().clear();
    let lowered = [
      (0, layers[0].max_bitrate_bps),
      (1, layers[1].max_bitrate_bps),
      (2, 560_000),
    ];
    simulcast
      .set_bitrates(&lowered, make(Arc::clone(&built)))
      .unwrap();
    assert!(
      built.lock().unwrap().is_empty(),
      "in place: {:?}",
      built.lock().unwrap()
    );
    let next = encode_frames(&mut simulcast, &mut index, 5);
    assert!(next.iter().all(|frame| !frame.is_keyframe), "no keyframe");
    // A source of another size rebuilds every layer, the lowered one at its lowered bitrate.
    simulcast.resize(&layers, make(Arc::clone(&built))).unwrap();
    assert_eq!(
      *built.lock().unwrap(),
      vec![
        (0, layers[0].max_bitrate_bps),
        (1, layers[1].max_bitrate_bps),
        (2, 560_000)
      ]
    );
  }

  /// #1781: OpenH264 holds a bitrate set while it runs, down and up again, without a keyframe.
  #[test]
  #[cfg_attr(
    not(feature = "openh264-source"),
    ignore = "needs OpenH264: --features openh264-source"
  )]
  fn openh264_holds_a_rate_changed_in_place() {
    const SMALL: VideoResolution = VideoResolution {
      width: 320,
      height: 180,
    };
    let layer = simulcast_layers(SMALL, 30, 1_200_000, 1).remove(0);
    let mut screen = OpenH264Encoder::new(&layer, VideoContent::Screen).unwrap();
    screen.encode(&noise(SMALL, 0), false).unwrap();
    assert!(
      teamcraft_desktop_native::set_openh264_rate(&mut screen.encoder, 300_000, 5.0).is_ok(),
      "a screen encoder takes its rate in place"
    );
    let mut encoder = OpenH264Encoder::new(&layer, VideoContent::Camera).unwrap();
    let mut index = 0;
    // Bits and keyframes of the next `frames` frames.
    let mut encode = |encoder: &mut OpenH264Encoder, frames: u32| {
      let (mut bytes, mut keyframes) = (0, 0);
      for _ in 0..frames {
        if let Some(picture) = encoder.encode(&noise(SMALL, index), false).unwrap() {
          bytes += picture.data.len();
          keyframes += usize::from(picture.is_keyframe);
        }
        index += 1;
      }
      (bytes * 8, keyframes)
    };
    encode(&mut encoder, 30);
    let (high_bps, high_keyframes) = encode(&mut encoder, 30);
    assert!(encoder.set_rate(150_000, 30).unwrap());
    assert_eq!(
      encode(&mut encoder, 1).1,
      0,
      "the picture after the change refers to the last"
    );
    encode(&mut encoder, 29);
    let (low_bps, low_keyframes) = encode(&mut encoder, 30);
    assert!(encoder.set_rate(1_200_000, 30).unwrap());
    assert_eq!(
      encode(&mut encoder, 1).1,
      0,
      "the picture after the change refers to the last"
    );
    encode(&mut encoder, 29);
    let (raised_bps, raised_keyframes) = encode(&mut encoder, 30);
    // The moving pattern makes OpenH264 send an I picture now and then on its own (scene changes);
    // a change of rate adds none.
    assert!(
      low_keyframes.max(raised_keyframes) <= high_keyframes,
      "keyframes per second: {high_keyframes} before, {low_keyframes} lowered, {raised_keyframes} raised"
    );
    assert!(
      low_bps < 200_000,
      "{low_bps} bit/s at 150 kbit/s (before: {high_bps})"
    );
    assert!(
      raised_bps > low_bps * 3,
      "{raised_bps} bit/s raised again, {low_bps} lowered"
    );
  }

  /// An encoder that can't change its rate while it runs is built anew at the rate, starting with
  /// a keyframe; a screen layer lowers its frame rate with its bitrate (#1733), a camera's keeps it.
  #[test]
  fn a_rate_an_encoder_cant_take_in_place_rebuilds_it_and_a_screen_lowers_its_frame_rate() {
    let layers = simulcast_layers(
      VideoResolution {
        width: 64,
        height: 64,
      },
      30,
      1_000_000,
      1,
    );
    for (content, expected_framerate) in [(VideoContent::Screen, 15), (VideoContent::Camera, 30)] {
      let built: Arc<Mutex<Vec<(u32, u8)>>> = Arc::default();
      let log = Arc::clone(&built);
      let mut simulcast = SimulcastEncoder::new(&layers, |info| {
        log
          .lock()
          .unwrap()
          .push((info.max_bitrate_bps, info.max_framerate));
        Ok(Box::new(Refusing) as Box<dyn VideoEncoder>)
      })
      .unwrap()
      .with_content(content);
      let first = simulcast.encode(&gray(0)).unwrap();
      assert!(first[0].is_keyframe);
      simulcast
        .set_bitrates(&[(0, 500_000)], |info| {
          built
            .lock()
            .unwrap()
            .push((info.max_bitrate_bps, info.max_framerate));
          Ok(Box::new(Refusing) as Box<dyn VideoEncoder>)
        })
        .unwrap();
      assert_eq!(
        built.lock().unwrap().last(),
        Some(&(500_000, expected_framerate)),
        "{content:?}"
      );
      let next = simulcast.encode(&gray(100_000)).unwrap();
      assert!(next[0].is_keyframe, "a new encoder starts with a keyframe");
    }

    /// Takes no rate in place; pictures are keyframes when forced.
    struct Refusing;

    impl VideoEncoder for Refusing {
      fn codec(&self) -> VideoCodec {
        VideoCodec::H264
      }

      fn name(&self) -> &'static str {
        "refusing"
      }

      fn encode(
        &mut self,
        _frame: &VideoFrame,
        is_keyframe_forced: bool,
      ) -> Result<Option<EncodedPicture>, VideoCodecError> {
        Ok(Some(EncodedPicture {
          is_keyframe: is_keyframe_forced,
          data: vec![0; 10],
        }))
      }
    }

    fn gray(timestamp_us: u64) -> VideoFrame {
      let resolution = VideoResolution {
        width: 64,
        height: 64,
      };
      VideoFrame::new(resolution, timestamp_us, vec![128; 64 * 64 * 3 / 2]).unwrap()
    }
  }

  #[test]
  #[cfg_attr(
    not(feature = "openh264-source"),
    ignore = "needs OpenH264: --features openh264-source"
  )]
  fn simulcast_encodes_needed_layers_and_keyframes_on_request() {
    let layers = simulcast_layers(HD, 30, 1_600_000, 3);
    let mut simulcast = SimulcastEncoder::new(&layers, |info| {
      Ok(Box::new(OpenH264Encoder::new(info, VideoContent::Camera)?) as Box<dyn VideoEncoder>)
    })
    .unwrap();
    let mut index = 0;
    let first = encode_frames(&mut simulcast, &mut index, 1);
    assert_eq!(layers_of(&first), vec![0, 1, 2]);
    assert!(first.iter().all(|frame| frame.is_keyframe));
    assert!(
      first[0].data.len() < first[2].data.len(),
      "lower layers are smaller"
    );

    simulcast.set_needed_layers(&[0, 1]);
    let paused = encode_frames(&mut simulcast, &mut index, 30);
    assert!(
      layers_of(&paused).iter().all(|layer| *layer < 2),
      "layer 2 is paused"
    );
    assert!(paused.iter().all(|frame| !frame.is_keyframe));
    assert!(!paused.is_empty());

    simulcast.request_keyframe(1).unwrap();
    simulcast.set_needed_layers(&[0, 1, 2]);
    let resumed = encode_frames(&mut simulcast, &mut index, 1);
    for frame in &resumed {
      let expected = frame.layer.value() != 0;
      assert_eq!(frame.is_keyframe, expected, "layer {}", frame.layer.value());
    }
    assert!(layers_of(&resumed).contains(&2));
    assert!(matches!(
      simulcast.request_keyframe(7),
      Err(VideoCodecError::UnknownLayer(7))
    ));
  }

  /// #967: a 1080p camera's 360p layer is shrunk from its 720p picture (2x2 averages), not by
  /// three from 1080p, and (#978) its 180p layer from the 360p one; each encoder gets its layer's
  /// size, and a layer on its own the frame.
  #[test]
  fn lower_layers_are_shrunk_from_a_layer_twice_their_size() {
    let full_hd = VideoResolution {
      width: 1920,
      height: 1080,
    };
    let layers = crate::video::camera_layers(full_hd, 30, crate::video::camera_limit(None));
    let seen: Arc<Mutex<Vec<(u8, VideoFrame)>>> = Arc::default();
    let mut simulcast = SimulcastEncoder::new(&layers, |info| {
      Ok(Box::new(Seeing {
        layer: info.layer,
        seen: Arc::clone(&seen),
      }) as Box<dyn VideoEncoder>)
    })
    .unwrap();
    let frame = crate::video_capture::test_pattern(full_hd, 3, 0).unwrap();
    let encoded = simulcast.encode(&frame).unwrap();
    assert_eq!(layers_of(&encoded), vec![0, 1, 2, 3], "lowest first, as before");
    let first = std::mem::take(&mut *seen.lock().unwrap());
    let input = |layer: u8| &first.iter().find(|(id, _)| *id == layer).unwrap().1;
    let hd = frame.scaled(input(2).resolution()).unwrap();
    assert_eq!(input(3), &frame);
    assert_eq!(input(2), &hd);
    let quarter = hd.scaled(input(1).resolution()).unwrap();
    assert_eq!(input(1), &quarter);
    assert_eq!(input(0), &quarter.scaled(input(0).resolution()).unwrap());
    let sides = |layer: u8| (input(layer).resolution().width, input(layer).resolution().height);
    assert_eq!((sides(1), sides(0)), ((640, 360), (320, 180)));

    // Only the 360p layer needed: shrunk from the frame itself.
    simulcast.set_needed_layers(&[1]);
    simulcast.encode(&frame).unwrap();
    let alone = std::mem::take(&mut *seen.lock().unwrap());
    let small = VideoResolution {
      width: 640,
      height: 360,
    };
    assert_eq!(alone, vec![(1, frame.scaled(small).unwrap())]);
  }

  /// #990: every layer gets its frame before the first picture is taken (hardware encoders then
  /// work on them at once rather than one after the other), and takes back the same frame; a
  /// layer that gives nothing keeps its keyframe request.
  #[test]
  fn simulcast_hands_every_layer_its_frame_before_taking_pictures() {
    let layers = simulcast_layers(HD, 30, 2_000_000, 3);
    let log: StageLog = Arc::default();
    let mut simulcast = SimulcastEncoder::new(&layers, |info| {
      Ok(Box::new(Staged {
        layer: info.layer,
        log: Arc::clone(&log),
      }) as Box<dyn VideoEncoder>)
    })
    .unwrap();
    let encoded = simulcast.encode(&test_pattern(HD, 0)).unwrap();
    // Layer 1 gave no picture (`Staged`).
    assert_eq!(layers_of(&encoded), vec![0, 2]);
    let log = std::mem::take(&mut *log.lock().unwrap());
    let steps: Vec<_> = log.iter().map(|(step, layer, _)| (*step, *layer)).collect();
    assert_eq!(
      steps,
      vec![
        ("start", 2),
        ("start", 1),
        ("start", 0),
        ("finish", 2),
        ("finish", 1),
        ("finish", 0)
      ]
    );
    for (_, layer, size) in &log {
      assert_eq!(*size, sizes_of(&layers)[usize::from(*layer)], "layer {layer}");
    }
    assert!(simulcast.wants_keyframe(), "layer 1 still waits for its keyframe");
  }

  /// Gives a picture of every frame.
  struct Counting;

  impl VideoEncoder for Counting {
    fn codec(&self) -> VideoCodec {
      VideoCodec::H264
    }

    fn name(&self) -> &'static str {
      "counting"
    }

    fn encode(
      &mut self,
      _frame: &VideoFrame,
      is_keyframe_forced: bool,
    ) -> Result<Option<EncodedPicture>, VideoCodecError> {
      Ok(Some(EncodedPicture {
        is_keyframe: is_keyframe_forced,
        data: vec![0, 0, 0, 1, 0x65],
      }))
    }
  }

  /// Gives no picture for its second frame, as OpenH264's rate control drops one after a large
  /// keyframe.
  struct DropsSecond {
    calls: usize,
  }

  impl VideoEncoder for DropsSecond {
    fn codec(&self) -> VideoCodec {
      VideoCodec::H264
    }

    fn name(&self) -> &'static str {
      "drops-second"
    }

    fn encode(
      &mut self,
      _frame: &VideoFrame,
      is_keyframe_forced: bool,
    ) -> Result<Option<EncodedPicture>, VideoCodecError> {
      self.calls += 1;
      Ok((self.calls != 2).then(|| EncodedPicture {
        is_keyframe: is_keyframe_forced,
        data: vec![0, 0, 0, 1, 0x65],
      }))
    }
  }

  /// Logs `start` and `finish` with the size of the frame; layer 1 gives no picture.
  struct Staged {
    layer: u8,
    log: StageLog,
  }

  /// `start` or `finish`, the layer, the size of its frame.
  type StageLog = Arc<Mutex<Vec<(&'static str, u8, VideoResolution)>>>;

  impl VideoEncoder for Staged {
    fn codec(&self) -> VideoCodec {
      VideoCodec::H264
    }

    fn name(&self) -> &'static str {
      "staged"
    }

    fn encode(
      &mut self,
      _frame: &VideoFrame,
      _is_keyframe_forced: bool,
    ) -> Result<Option<EncodedPicture>, VideoCodecError> {
      unreachable!("a simulcast frame starts and finishes")
    }

    fn start(&mut self, frame: &VideoFrame, _is_keyframe_forced: bool) -> Result<(), VideoCodecError> {
      self
        .log
        .lock()
        .unwrap()
        .push(("start", self.layer, frame.resolution()));
      Ok(())
    }

    fn finish(
      &mut self,
      frame: &VideoFrame,
      is_keyframe_forced: bool,
    ) -> Result<Option<EncodedPicture>, VideoCodecError> {
      self
        .log
        .lock()
        .unwrap()
        .push(("finish", self.layer, frame.resolution()));
      Ok((self.layer != 1).then(|| EncodedPicture {
        is_keyframe: is_keyframe_forced,
        data: vec![0, 0, 0, 1, 0x65],
      }))
    }
  }

  /// Records the frames it is given.
  struct Seeing {
    layer: u8,
    seen: Arc<Mutex<Vec<(u8, VideoFrame)>>>,
  }

  impl VideoEncoder for Seeing {
    fn codec(&self) -> VideoCodec {
      VideoCodec::H264
    }

    fn name(&self) -> &'static str {
      "seeing"
    }

    fn encode(
      &mut self,
      frame: &VideoFrame,
      is_keyframe_forced: bool,
    ) -> Result<Option<EncodedPicture>, VideoCodecError> {
      self.seen.lock().unwrap().push((self.layer, frame.clone()));
      Ok(Some(EncodedPicture {
        is_keyframe: is_keyframe_forced,
        data: vec![0, 0, 0, 1, 0x65],
      }))
    }
  }

  #[test]
  #[cfg_attr(
    not(feature = "openh264-source"),
    ignore = "needs OpenH264: --features openh264-source"
  )]
  fn a_resized_source_is_encoded_and_decoded_at_its_new_shape() {
    let layers = simulcast_layers(HD, 30, 2_000_000, 2);
    let open = |info: &VideoLayerInfo| {
      Ok(Box::new(OpenH264Encoder::new(info, VideoContent::Screen)?) as Box<dyn VideoEncoder>)
    };
    let mut simulcast = SimulcastEncoder::new(&layers, open).unwrap();
    let mut decoders = [OpenH264Decoder::new().unwrap(), OpenH264Decoder::new().unwrap()];
    for index in 0..5 {
      for decoded in decode_layers(&mut simulcast, &mut decoders, &test_pattern(HD, index)) {
        assert_eq!(decoded.0.resolution(), sizes_of(&layers)[usize::from(decoded.1)]);
      }
    }
    // The shared window turns portrait: the same layers at its shape, starting with keyframes.
    let portrait = VideoResolution {
      width: 360,
      height: 640,
    };
    let resized = crate::video::resized_layers(&layers, portrait);
    simulcast.resize(&resized, open).unwrap();
    assert!(simulcast.wants_keyframe());
    let mut last = None;
    for index in 5..10 {
      let frame = test_pattern(portrait, index);
      let encoded = simulcast.encode(&frame).unwrap();
      assert_eq!(layers_of(&encoded), vec![0, 1]);
      assert!(encoded.iter().all(|picture| picture.is_keyframe == (index == 5)));
      for picture in encoded {
        let layer = usize::from(picture.layer.value());
        let decoded = decoders[layer]
          .decode(&picture.data, frame.timestamp_us())
          .unwrap()
          .unwrap();
        assert_eq!(decoded.resolution(), sizes_of(&resized)[layer]);
        if layer == 1 {
          last = Some((frame.clone(), decoded));
        }
      }
    }
    // Not stretched: the decoded picture matches what was captured.
    let (original, decoded) = last.unwrap();
    let psnr = luma_psnr(&original, &decoded);
    assert!(psnr > 30.0, "PSNR {psnr:.1} dB");
  }

  /// Issue #941: a still screen delivers a picture only when something changes, here twice a
  /// second. Planned for 30 pictures a second, OpenH264 skipped the pictures after a keyframe of
  /// text for seconds, and a keyframe asked for later came out blurred.
  #[test]
  #[cfg_attr(
    not(feature = "openh264-source"),
    ignore = "needs OpenH264: --features openh264-source"
  )]
  fn a_still_screen_of_text_stays_sharp_through_keyframes() {
    let layer = screen_layers(
      HD,
      30,
      ScreenContentMode::Detail,
      &teamcraft_proto::ScreenShareResolution::Standard,
    )
    .pop()
    .unwrap();
    let mut encoder = OpenH264Encoder::new(&layer, VideoContent::Screen).unwrap();
    let mut decoder = OpenH264Decoder::new().unwrap();
    let mut skipped = Vec::new();
    for index in 0..12u32 {
      let frame = text_page(HD, index % 2 == 0).with_timestamp_us(u64::from(index) * 500_000);
      let is_keyframe_forced = index == 0 || index == 6;
      let Some(picture) = encoder.encode(&frame, is_keyframe_forced).unwrap() else {
        skipped.push(index);
        continue;
      };
      assert_eq!(picture.is_keyframe, is_keyframe_forced, "picture {index}");
      if let Some(decoded) = decoder.decode(&picture.data, frame.timestamp_us()).unwrap() {
        let psnr = luma_psnr(&frame, &decoded);
        // Dense 1 pixel strokes are the hardest case for H.264; 32 dB keeps them readable.
        assert!(psnr > 32.0, "picture {index}: PSNR {psnr:.1} dB");
      }
    }
    // At most the picture right after the first keyframe gives way to it (before: every
    // picture but the keyframes was skipped, and the second keyframe came out at 31 dB).
    assert!(skipped.iter().all(|index| *index == 1), "skipped {skipped:?}");
  }

  /// #2473: a page of text scrolled one row per frame moves half a pixel in a half-size layer,
  /// and OpenH264's screen mode coded most such pictures as keyframes (3 of 7 at 360p, the rest
  /// skipped). Shrunk along the scroll, every shrunk layer starts with its one keyframe and has
  /// none after it, and keeps coding pictures while the page scrolls.
  #[test]
  #[cfg_attr(
    not(feature = "openh264-source"),
    ignore = "needs OpenH264: --features openh264-source"
  )]
  fn a_page_scrolled_by_one_row_gives_lower_layers_no_keyframes_unasked() {
    let layers = screen_layers(
      HD,
      30,
      ScreenContentMode::Detail,
      &teamcraft_proto::ScreenShareResolution::Standard,
    );
    assert!(layers.len() > 1, "a 720p share has a shrunk layer: {layers:?}");
    let mut simulcast = SimulcastEncoder::new(&layers, |info| {
      Ok(Box::new(OpenH264Encoder::new(info, VideoContent::Screen)?) as Box<dyn VideoEncoder>)
    })
    .unwrap()
    .with_content(VideoContent::Screen);
    // At the base layer's 15 fps, so it gets every frame and every one-row step (at 30 fps it
    // takes every other frame: two rows, a whole pixel).
    const FRAME_US: u64 = 66_667;
    let page = tall_text_page(HD, 3);
    let mut pictures = HashMap::<u8, (u32, u32)>::new();
    for index in 0..150u32 {
      let frame = page_at(&page, HD, index as usize).with_timestamp_us(u64::from(index) * FRAME_US);
      for picture in simulcast.encode(&frame).unwrap() {
        let (count, keyframes) = pictures.entry(picture.layer.value()).or_default();
        *count += 1;
        *keyframes += u32::from(picture.is_keyframe);
      }
    }
    let top = layers.last().unwrap().layer;
    for info in layers.iter().filter(|info| info.layer != top) {
      let (count, keyframes) = pictures.get(&info.layer).copied().unwrap_or_default();
      assert_eq!(
        keyframes, 1,
        "layer {} ({}x{}): {keyframes} keyframes in {count} pictures",
        info.layer, info.width, info.height
      );
      assert!(
        count >= 20,
        "layer {} follows the scroll: {count} pictures of 150 frames",
        info.layer
      );
    }
  }

  #[test]
  fn i420_frames_become_nv12_with_the_encoders_stride() {
    // 4x2 frame: luma 0..8, one chroma row of two samples each.
    let mut data: Vec<u8> = (0..8).collect();
    data.extend([100, 101, 200, 201]);
    let frame = VideoFrame::new(VideoResolution { width: 4, height: 2 }, 0, data).unwrap();
    let nv12 = nv12_bytes(&frame, 6, 2);
    assert_eq!(nv12.len(), 18);
    assert_eq!(&nv12[0..6], &[0, 1, 2, 3, 0, 0]);
    assert_eq!(&nv12[6..12], &[4, 5, 6, 7, 0, 0]);
    assert_eq!(&nv12[12..16], &[100, 200, 101, 201]);
  }

  #[test]
  fn sps_is_found_at_the_start_of_a_picture() {
    assert!(starts_with_sps(&[0, 0, 0, 1, 0x67, 1]));
    assert!(starts_with_sps(&[0, 0, 1, 0x27]));
    assert!(!starts_with_sps(&[0, 0, 0, 1, 0x65]));
    assert!(!starts_with_sps(&[]));
  }

  mod fallback {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// 30 fps.
    const FRAME_INTERVAL_US: u64 = 33_334;

    #[test]
    fn a_stalled_hardware_encoder_hands_over_to_software_with_a_keyframe() {
      let (mut encoder, software_log) = fallback_encoder(FakeEncoder::Stalled);
      let outputs = encode_many(&mut encoder, 60);
      // 10 frames are not enough on their own: the stall also has to last 1.5 s of capture time.
      let first = outputs.iter().position(Option::is_some).unwrap();
      assert_eq!(first, 45, "1.5 s at 30 fps");
      assert!(!encoder.is_hardware());
      assert!(
        outputs[first].as_ref().unwrap().is_keyframe,
        "receivers recover at once"
      );
      assert!(outputs[first..].iter().all(Option::is_some));
      assert_eq!(software_log.lock().unwrap().first(), Some(&true));
    }

    #[test]
    fn a_hardware_encoder_that_drops_some_frames_keeps_the_work() {
      let (mut encoder, software_log) = fallback_encoder(FakeEncoder::EveryOther(0));
      let outputs = encode_many(&mut encoder, 300);
      assert!(encoder.is_hardware());
      assert_eq!(outputs.iter().filter(|output| output.is_some()).count(), 150);
      assert!(software_log.lock().unwrap().is_empty());
    }

    /// #1719: hardware that gives a picture for one frame in nine (VideoToolbox dropping late
    /// pictures under load, each next one a keyframe) never misses 10 frames in a row, so it
    /// passed for working while receivers froze. Software takes over after 2 s.
    #[test]
    fn a_hardware_encoder_that_gives_a_picture_now_and_then_hands_over() {
      let (mut encoder, software_log) = fallback_encoder(FakeEncoder::OneIn { every: 9, count: 0 });
      let outputs = encode_many(&mut encoder, 120);
      assert!(!encoder.is_hardware());
      let first_software = software_log.lock().unwrap().len();
      let handed_over = outputs.len() - first_software;
      assert_eq!(handed_over, 60, "2 s at 30 fps");
      assert!(
        outputs[handed_over].as_ref().unwrap().is_keyframe,
        "receivers recover at once"
      );
      assert!(outputs[handed_over..].iter().all(Option::is_some));
      assert_eq!(software_log.lock().unwrap().first(), Some(&true));
    }

    /// A screen layer keeps a trickling hardware encoder: a 4K one is slow in hardware already,
    /// and slower in software.
    #[test]
    fn a_screen_layer_keeps_a_hardware_encoder_that_gives_a_picture_now_and_then() {
      let (mut encoder, software_log) =
        fallback_encoder_for(FakeEncoder::OneIn { every: 9, count: 0 }, VideoContent::Screen);
      encode_many(&mut encoder, 120);
      assert!(encoder.is_hardware());
      assert!(software_log.lock().unwrap().is_empty());
    }

    /// A hardware encoder that gives a picture for every third frame keeps the work: a quarter is
    /// the line.
    #[test]
    fn a_hardware_encoder_that_gives_a_third_of_the_pictures_keeps_the_work() {
      let (mut encoder, software_log) = fallback_encoder(FakeEncoder::OneIn { every: 3, count: 0 });
      let outputs = encode_many(&mut encoder, 300);
      assert!(encoder.is_hardware());
      assert_eq!(outputs.iter().filter(|output| output.is_some()).count(), 100);
      assert!(software_log.lock().unwrap().is_empty());
    }

    #[test]
    fn a_slow_starting_hardware_encoder_keeps_the_work() {
      // No picture for the first second (start-up latency), then one per frame.
      let (mut encoder, _) = fallback_encoder(FakeEncoder::StartsAfter(30));
      let outputs = encode_many(&mut encoder, 90);
      assert!(encoder.is_hardware());
      assert!(outputs[30..].iter().all(Option::is_some));
    }

    #[test]
    fn a_failing_hardware_encoder_hands_over_at_once() {
      let (mut encoder, software_log) = fallback_encoder(FakeEncoder::Failing);
      let outputs = encode_many(&mut encoder, 3);
      assert!(!encoder.is_hardware());
      assert!(outputs.iter().all(Option::is_some));
      assert_eq!(*software_log.lock().unwrap(), vec![true, false, false]);
      assert_eq!(encoder.name(), "fake software");
    }

    /// #990: hardware that fails as it is handed a frame (`VideoEncoder::start`, as a simulcast
    /// frame does) hands over as well; the frame is encoded in software, as a keyframe.
    #[test]
    fn hardware_failing_to_take_a_frame_hands_over() {
      let (mut encoder, software_log) = fallback_encoder(FakeEncoder::FailsToStart);
      encoder.start(&frame(0), false).unwrap();
      assert!(!encoder.is_hardware());
      assert!(encoder.finish(&frame(0), false).unwrap().is_some());
      assert!(encoder.encode(&frame(1), false).unwrap().is_some());
      assert_eq!(*software_log.lock().unwrap(), vec![true, false]);
    }

    /// Issue #935: when software can't take over either, the error names both encoders and why
    /// each one failed.
    #[test]
    fn a_failure_without_software_names_both_encoders() {
      let layer = simulcast_layers(
        VideoResolution {
          width: 32,
          height: 32,
        },
        30,
        100_000,
        1,
      )
      .remove(0);
      let mut encoder = FallbackEncoder::with_software(
        Box::new(FakeEncoder::Failing),
        &layer,
        VideoContent::Camera,
        Box::new(|_, _| Err(VideoCodecError::Library(OpenH264LibraryError::NotInstalled))),
      );
      assert_eq!(encoder.name(), "fake hardware");
      let error = encoder.encode(&frame(0), true).unwrap_err();
      assert_eq!(
        error.to_string(),
        "video codec: fake hardware failed (video codec: device lost), and OpenH264 could not \
         take over: OpenH264 is not installed; video needs Cisco's OpenH264 library"
      );
    }

    /// Issue #935: with no layer needed, the lowest one is still encoded to learn whether the
    /// encoder works; it starts with a keyframe once it is needed.
    #[test]
    fn an_unsent_picture_proves_the_encoder_and_the_layer_starts_with_a_keyframe() {
      let layers = simulcast_layers(
        VideoResolution {
          width: 320,
          height: 180,
        },
        30,
        100_000,
        2,
      );
      assert_eq!(layers.len(), 2);
      let encoded: Arc<Mutex<Vec<bool>>> = Arc::default();
      let log = Arc::clone(&encoded);
      let mut simulcast = SimulcastEncoder::new(&layers, |_| {
        Ok(Box::new(RecordingEncoder(Arc::clone(&log))) as Box<dyn VideoEncoder>)
      })
      .unwrap();
      assert_eq!(simulcast.encoder_names(), "fake software");
      simulcast.set_needed_layers(&[]);
      assert!(simulcast.encode(&frame(0)).unwrap().is_empty());
      assert!(simulcast.encode_unsent(&frame(1)).unwrap());
      assert_eq!(*encoded.lock().unwrap(), vec![false], "the lowest layer only");
      simulcast.set_needed_layers(&[0]);
      let pictures = simulcast.encode(&frame(2)).unwrap();
      assert_eq!(pictures.len(), 1);
      assert!(pictures[0].is_keyframe);
    }

    #[test]
    fn a_dropped_frame_keeps_a_keyframe_request_for_the_next() {
      let layers = simulcast_layers(
        VideoResolution {
          width: 32,
          height: 32,
        },
        30,
        100_000,
        1,
      );
      let mut simulcast = SimulcastEncoder::new(&layers, |_| {
        Ok(Box::new(FakeEncoder::StartsAfter(2)) as Box<dyn VideoEncoder>)
      })
      .unwrap();
      let mut keyframes = Vec::new();
      for index in 0..4 {
        for picture in simulcast.encode(&frame(index)).unwrap() {
          keyframes.push(picture.is_keyframe);
        }
      }
      // The start's keyframe request survives the two frames the encoder gave nothing for.
      assert_eq!(keyframes, vec![true, false]);
    }

    /// Hardware stand-ins; pictures are keyframes when forced.
    enum FakeEncoder {
      Stalled,
      Failing,
      /// A picture for every other frame (the counter is the frame number).
      EveryOther(u32),
      /// A picture for one frame in `every` (the counter is the frame number).
      OneIn {
        every: u32,
        count: u32,
      },
      /// No picture for this many frames, then one per frame.
      StartsAfter(u32),
      /// Fails as it is handed a frame.
      FailsToStart,
    }

    impl VideoEncoder for FakeEncoder {
      fn codec(&self) -> VideoCodec {
        VideoCodec::H264
      }

      fn name(&self) -> &'static str {
        "fake hardware"
      }

      fn encode(
        &mut self,
        _frame: &VideoFrame,
        is_keyframe_forced: bool,
      ) -> Result<Option<EncodedPicture>, VideoCodecError> {
        let picture = Some(EncodedPicture {
          is_keyframe: is_keyframe_forced,
          data: vec![0, 0, 0, 1, 0x65],
        });
        match self {
          Self::Stalled => Ok(None),
          Self::Failing | Self::FailsToStart => Err(VideoCodecError::Codec("device lost".into())),
          Self::EveryOther(count) => {
            *count += 1;
            Ok(if *count % 2 == 0 { picture } else { None })
          },
          Self::OneIn { every, count } => {
            *count += 1;
            Ok(if *count % *every == 0 { picture } else { None })
          },
          Self::StartsAfter(remaining) => {
            if *remaining == 0 {
              return Ok(picture);
            }
            *remaining -= 1;
            Ok(None)
          },
        }
      }

      fn start(&mut self, _frame: &VideoFrame, _is_keyframe_forced: bool) -> Result<(), VideoCodecError> {
        match self {
          Self::FailsToStart => Err(VideoCodecError::Codec("device lost".into())),
          _ => Ok(()),
        }
      }
    }

    /// A fallback encoder over `hardware` whose software side records its keyframe flags.
    fn fallback_encoder(hardware: FakeEncoder) -> (FallbackEncoder, Arc<Mutex<Vec<bool>>>) {
      fallback_encoder_for(hardware, VideoContent::Camera)
    }

    /// [`fallback_encoder`] for a layer of `content`.
    fn fallback_encoder_for(
      hardware: FakeEncoder,
      content: VideoContent,
    ) -> (FallbackEncoder, Arc<Mutex<Vec<bool>>>) {
      let log: Arc<Mutex<Vec<bool>>> = Arc::default();
      let software_log = Arc::clone(&log);
      let layer = simulcast_layers(
        VideoResolution {
          width: 32,
          height: 32,
        },
        30,
        100_000,
        1,
      )
      .remove(0);
      let encoder = FallbackEncoder::with_software(
        Box::new(hardware),
        &layer,
        content,
        Box::new(move |_, _| {
          Ok(Box::new(RecordingEncoder(Arc::clone(&software_log))) as Box<dyn VideoEncoder>)
        }),
      );
      (encoder, log)
    }

    /// Software stand-in: a picture per frame, recording whether a keyframe was forced.
    struct RecordingEncoder(Arc<Mutex<Vec<bool>>>);

    impl VideoEncoder for RecordingEncoder {
      fn codec(&self) -> VideoCodec {
        VideoCodec::H264
      }

      fn name(&self) -> &'static str {
        "fake software"
      }

      fn encode(
        &mut self,
        _frame: &VideoFrame,
        is_keyframe_forced: bool,
      ) -> Result<Option<EncodedPicture>, VideoCodecError> {
        self.0.lock().unwrap().push(is_keyframe_forced);
        Ok(Some(EncodedPicture {
          is_keyframe: is_keyframe_forced,
          data: vec![0, 0, 0, 1, 0x65],
        }))
      }
    }

    fn encode_many(encoder: &mut FallbackEncoder, count: u64) -> Vec<Option<EncodedPicture>> {
      (0..count)
        .map(|index| encoder.encode(&frame(index), index == 0).unwrap())
        .collect()
    }

    fn frame(index: u64) -> VideoFrame {
      let resolution = VideoResolution {
        width: 32,
        height: 32,
      };
      VideoFrame::new(resolution, index * FRAME_INTERVAL_US, vec![128; 32 * 32 * 3 / 2]).unwrap()
    }
  }

  fn encode_frames(simulcast: &mut SimulcastEncoder, index: &mut u32, count: u32) -> Vec<EncodedVideoFrame> {
    let mut frames = Vec::new();
    for _ in 0..count {
      frames.extend(simulcast.encode(&test_pattern(HD, *index)).unwrap());
      *index += 1;
    }
    frames
  }

  /// Encodes `frame` and decodes every layer's picture with that layer's decoder.
  fn decode_layers(
    simulcast: &mut SimulcastEncoder,
    decoders: &mut [OpenH264Decoder],
    frame: &VideoFrame,
  ) -> Vec<(VideoFrame, u8)> {
    let mut decoded = Vec::new();
    for picture in simulcast.encode(frame).unwrap() {
      let layer = picture.layer.value();
      if let Some(picture) = decoders[usize::from(layer)]
        .decode(&picture.data, frame.timestamp_us())
        .unwrap()
      {
        decoded.push((picture, layer));
      }
    }
    decoded
  }

  fn sizes_of(layers: &[VideoLayerInfo]) -> Vec<VideoResolution> {
    layers
      .iter()
      .map(|layer| VideoResolution {
        width: layer.width,
        height: layer.height,
      })
      .collect()
  }

  /// #1733: a share's 15 fps base layer under its 30 fps top gets every second frame; the top
  /// gets them all.
  #[test]
  #[cfg_attr(
    not(feature = "openh264-source"),
    ignore = "needs OpenH264: --features openh264-source"
  )]
  fn a_slower_layer_gets_only_the_frames_its_rate_allows() {
    let mut layers = simulcast_layers(HD, 30, 2_000_000, 2);
    layers[0].max_framerate = 15;
    let mut simulcast = SimulcastEncoder::new(&layers, |layer| {
      Ok(Box::new(OpenH264Encoder::new(layer, VideoContent::Camera)?) as Box<dyn VideoEncoder>)
    })
    .unwrap();
    let mut counts = [0usize; 2];
    for index in 0..30u32 {
      let frame = text_page(HD, index % 2 == 0).with_timestamp_us(u64::from(index) * 33_333);
      for picture in simulcast.encode(&frame).unwrap() {
        counts[usize::from(picture.layer.value())] += 1;
      }
    }
    assert!(counts[0] <= 15, "{counts:?}");
    assert!(counts[1] > counts[0], "{counts:?}");
  }

  /// A frame that came too early for a layer's rate leaves the layer due for a catch-up once its
  /// interval passed, and only then.
  #[test]
  fn a_frame_left_out_for_the_rate_is_caught_up_once_due() {
    let layers = simulcast_layers(
      VideoResolution {
        width: 32,
        height: 32,
      },
      30,
      100_000,
      1,
    );
    let mut simulcast =
      SimulcastEncoder::new(&layers, |_| Ok(Box::new(Counting) as Box<dyn VideoEncoder>)).unwrap();
    let frame = |timestamp_us| {
      VideoFrame::new(
        VideoResolution {
          width: 32,
          height: 32,
        },
        timestamp_us,
        vec![128; 32 * 32 * 3 / 2],
      )
      .unwrap()
    };
    assert_eq!(simulcast.encode(&frame(1_000_000)).unwrap().len(), 1);
    assert!(!simulcast.is_catch_up_due(1_100_000), "nothing left out");
    // A slide 1 ms later (a refresh ran ahead of the capture's clock): too early at 30 fps.
    assert!(simulcast.encode(&frame(1_001_000)).unwrap().is_empty());
    assert!(!simulcast.is_catch_up_due(1_010_000));
    assert!(simulcast.is_catch_up_due(1_026_000));
    assert_eq!(simulcast.encode(&frame(1_026_000)).unwrap().len(), 1);
    assert!(!simulcast.is_catch_up_due(1_100_000), "caught up");
  }

  /// #2218: a screen's encoder that drops a picture (rate control after a large keyframe) gets it
  /// again once due: a still screen sends no next frame, and the slide never reached the layer
  /// until the next one. A camera's next frame comes anyway.
  #[test]
  fn a_screen_picture_the_encoder_dropped_is_caught_up_once_due() {
    let layers = simulcast_layers(
      VideoResolution {
        width: 32,
        height: 32,
      },
      30,
      100_000,
      1,
    );
    let frame = |timestamp_us| {
      VideoFrame::new(
        VideoResolution {
          width: 32,
          height: 32,
        },
        timestamp_us,
        vec![128; 32 * 32 * 3 / 2],
      )
      .unwrap()
    };
    for (content, should_catch_up) in [(VideoContent::Screen, true), (VideoContent::Camera, false)] {
      let mut simulcast = SimulcastEncoder::new(&layers, |_| {
        Ok(Box::new(DropsSecond { calls: 0 }) as Box<dyn VideoEncoder>)
      })
      .unwrap()
      .with_content(content);
      assert_eq!(simulcast.encode(&frame(1_000_000)).unwrap().len(), 1);
      // The slide: the encoder drops it.
      assert!(simulcast.encode(&frame(1_500_000)).unwrap().is_empty());
      assert!(
        !simulcast.is_catch_up_due(1_510_000),
        "{content:?}: not before the interval"
      );
      assert_eq!(
        simulcast.is_catch_up_due(1_526_000),
        should_catch_up,
        "{content:?}"
      );
      if should_catch_up {
        assert_eq!(simulcast.encode(&frame(1_526_000)).unwrap().len(), 1);
        assert!(!simulcast.is_catch_up_due(1_600_000), "caught up");
      }
    }
  }

  fn layers_of(frames: &[EncodedVideoFrame]) -> Vec<u8> {
    frames.iter().map(|frame| frame.layer.value()).collect()
  }

  /// A moving gradient: compressible, but not trivially.
  fn test_pattern(resolution: VideoResolution, index: u32) -> VideoFrame {
    let (width, height) = (usize::from(resolution.width), usize::from(resolution.height));
    let mut data = Vec::with_capacity(width * height * 3 / 2);
    for y in 0..height {
      for x in 0..width {
        data.push(((x + y + index as usize * 4) % 256) as u8);
      }
    }
    data.extend(std::iter::repeat_n(110, width * height / 4));
    data.extend(std::iter::repeat_n(150, width * height / 4));
    VideoFrame::new(resolution, u64::from(index) * 33_333, data).unwrap()
  }

  /// [`test_pattern`] with pseudo-random grain, another for every frame: more detail than the
  /// lower bitrates here carry, and no scene change (full-range noise made OpenH264 send keyframes
  /// for scene changes, or fail its keyframe outright).
  fn noise(resolution: VideoResolution, index: u32) -> VideoFrame {
    let pattern = test_pattern(resolution, index);
    let mut state = 0x9e37_79b9_7f4a_7c15u64 ^ u64::from(index);
    let data = pattern
      .data()
      .iter()
      .map(|value| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        value.saturating_add((state >> 60) as u8)
      })
      .collect();
    VideoFrame::new(resolution, pattern.timestamp_us(), data).unwrap()
  }

  /// Lines of small print on white: pseudo-random 5×7 glyphs with 1 pixel strokes and gaps
  /// between words; a cursor blinks.
  fn text_page(resolution: VideoResolution, has_cursor: bool) -> VideoFrame {
    let (width, height) = (usize::from(resolution.width), usize::from(resolution.height));
    let mut luma = vec![235u8; width * height];
    let mut random = 0x9E37_79B9_7F4A_7C15u64;
    for top in (24..height - 24).step_by(18) {
      for left in (40..width - 40).step_by(6) {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        if random.is_multiple_of(5) {
          continue;
        }
        for row in 0..7 {
          for column in 0..5 {
            if column == 0 || (random >> (row * 5 + column)) & 1 == 1 {
              luma[(top + row) * width + left + column] = 30;
            }
          }
        }
      }
    }
    if has_cursor {
      for row in 10..20 {
        luma[row * width + 40] = 16;
      }
    }
    let mut data = luma;
    data.extend(std::iter::repeat_n(128, width * height / 2));
    VideoFrame::new(resolution, 0, data).unwrap()
  }

  /// Luma of a page of small dense text (strokes a pixel wide, 5 by 9, like a Retina display's)
  /// `screens` times as tall as `resolution`, for scrolling through.
  fn tall_text_page(resolution: VideoResolution, screens: usize) -> Vec<u8> {
    const LINE: usize = 19;
    let (width, height) = (
      usize::from(resolution.width),
      usize::from(resolution.height) * screens,
    );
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

  /// The screen of `page` (luma, [`tall_text_page`]) that starts `top` rows down, wrapping.
  fn page_at(page: &[u8], resolution: VideoResolution, top: usize) -> VideoFrame {
    let (width, height) = (usize::from(resolution.width), usize::from(resolution.height));
    let rows = page.len() / width;
    let top = top % (rows - height);
    let mut data = page[top * width..(top + height) * width].to_vec();
    data.resize(width * height * 3 / 2, 128);
    VideoFrame::new(resolution, 0, data).unwrap()
  }

  fn luma_psnr(a: &VideoFrame, b: &VideoFrame) -> f64 {
    let (ya, yb) = (a.planes().0, b.planes().0);
    let mse: f64 = ya
      .iter()
      .zip(yb)
      .map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2))
      .sum::<f64>()
      / ya.len() as f64;
    10.0 * (255.0f64.powi(2) / mse.max(1e-9)).log10()
  }
}
