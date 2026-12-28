//! The native client most video tests join with, and what it sends.

// clippy.toml only relaxes these lints inside #[test] functions; the helpers below are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::{Debug, Display};
use std::net::SocketAddr;
use std::str::FromStr;

use teamcraft_media::audio_io::AudioSource;
use teamcraft_media::bwe::BweConfig;
use teamcraft_media::call_engine::CallEngineConfig;
use teamcraft_media::call_native::{NativeCall, NativeCallConfig};

use teamcraft_media::video::simulcast_layers;
use teamcraft_media::video_capture::{CaptureFormat, TestPatternCapture};
use teamcraft_media::video_pipeline::{VideoSendConfig, software_encoders};
use teamcraft_proto::{AudioCodec, MAX_VIDEO_FRAME_FRAGMENTS, MediaCapabilities, VideoCodec, VideoTrackKind};

use super::busy_camera::HD;
use super::sfu::call_url;

/// The call [`join`] joins.
const CALL_ID: u64 = 14;

/// An ID of any kind from its number.
pub fn id_of<T: FromStr<Err: Debug>>(raw: impl Display) -> T {
  raw.to_string().parse().unwrap()
}

/// Opus, and H.264 both ways in up to three layers.
pub fn h264_capabilities() -> MediaCapabilities {
  MediaCapabilities {
    audio_codecs: vec![AudioCodec::Opus],
    video_encoders: vec![VideoCodec::H264],
    video_decoders: vec![VideoCodec::H264],
    max_simulcast_layers: 3,
    max_frame_fragments: MAX_VIDEO_FRAME_FRAGMENTS,
    video_features: Vec::new(),
    audio_features: Vec::new(),
  }
}

/// How `device` (of the user with the same number) joins the call at `sfu` with
/// [`h264_capabilities`], trusting the devices `others`.
pub fn h264_client(
  sfu: SocketAddr,
  certificate_hash: [u8; 32],
  device: i64,
  others: &[i64],
) -> NativeCallConfig {
  let engine = CallEngineConfig {
    user_id: id_of(device),
    device_id: id_of(device),
    capabilities: h264_capabilities(),
    bwe: BweConfig::default(),
  };
  let mut config = NativeCallConfig::new(call_url(sfu), format!("dev:{CALL_ID}:{device}:{device}"), engine);
  config.maybe_certificate_hash = Some(certificate_hash);
  config.maybe_trusted_roster = Some(others.iter().map(id_of).collect());
  config
}

/// Joins as [`h264_client`] says.
pub async fn join(sfu: SocketAddr, certificate_hash: [u8; 32], device: i64, others: &[i64]) -> NativeCall {
  NativeCall::join(h264_client(sfu, certificate_hash, device, others))
    .await
    .unwrap()
}

/// Like [`join`], with a tone as the voice: what the bandwidth estimates measure before any video.
pub async fn join_with_voice(
  sfu: SocketAddr,
  certificate_hash: [u8; 32],
  device: i64,
  others: &[i64],
) -> NativeCall {
  let mut config = h264_client(sfu, certificate_hash, device, others);
  config.source = AudioSource::Tone {
    frequency_hz: 440.0,
    amplitude: 0.3,
  };
  NativeCall::join(config).await.unwrap()
}

/// A camera that shows a 720p test pattern at 30 fps, sent in three layers.
pub fn test_pattern_camera() -> VideoSendConfig {
  VideoSendConfig {
    maybe_layer_plan: None,
    kind: VideoTrackKind::Camera,
    capture: Box::new(TestPatternCapture::new(CaptureFormat {
      resolution: HD,
      framerate: 30,
    })),
    layers: simulcast_layers(HD, 30, 1_500_000, 3),
    encoders: software_encoders(),
    maybe_filter: None,
    maybe_picture_tap: None,
    maybe_idle_refresh: None,
    maybe_screen_profile: None,
  }
}
