//! RTP packetization, jitter buffer, DAVE frame encryption and simulcast logic.
//!
//! Wire layout of one media datagram (ARCHITECTURE.md §6.1):
//!
//! ```text
//! QUIC datagram = TeamCraft datagram header | RTP header (+ audio-level extension) | DAVE frame
//! ```
//!
//! The SFU reads the first two parts and never touches the DAVE-encrypted payload.

pub mod audio_frame;
pub mod audio_io;
pub mod audio_level;
#[cfg(test)]
mod bursty_loss;
pub mod bwe;
pub mod call_resilience;
pub mod capture_health;
pub mod datagram;
#[cfg(feature = "native")]
pub mod fallback_link;
pub mod fallback_pacer;
pub mod fallback_queue;
#[cfg(feature = "fallback-socket")]
pub mod fallback_socket;
pub mod fmp4;
pub mod fragment;
pub mod jitter;
pub mod join_probe;
pub mod link_probe;
#[cfg(all(feature = "native", unix))]
mod marked_udp_socket;
#[cfg(feature = "message-sounds")]
pub mod message_sounds;
pub mod nack;
pub mod ogg_opus;
#[cfg(feature = "native")]
pub mod openh264_library;
pub mod picture_check;
#[cfg(all(feature = "gstreamer", not(target_os = "android")))]
pub mod playback_gstreamer;
#[cfg(feature = "quic-send")]
pub mod quic_send;
pub mod rate_probe;
pub mod receive_load;
pub mod recording_composite;
pub mod resample;
pub mod retransmit;
pub mod ringback;
pub mod ringtone;
pub mod rtp;
pub mod scroll_align;
pub mod send_queue;
pub mod share_policy;
pub mod share_steps;
#[cfg(feature = "sound-files")]
pub mod sound_file;
pub mod uplink_layers;
pub mod uplink_pacer;
pub mod video;
#[cfg(any(feature = "native", feature = "web"))]
pub mod video_capture;
#[cfg(feature = "native")]
pub mod video_codec;
#[cfg(all(feature = "gstreamer", not(target_os = "android")))]
pub mod video_gstreamer;
#[cfg(feature = "native")]
pub mod video_jpeg;
#[cfg(all(feature = "native", target_os = "android"))]
pub mod video_mediacodec;
#[cfg(feature = "native")]
pub mod video_pipeline;
pub mod voice_fec;
#[cfg(feature = "native")]
mod worker_thread;

#[cfg(feature = "native")]
pub mod audio_codec;
#[cfg(feature = "native")]
pub mod audio_device;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
pub mod audio_devices_pipewire;
#[cfg(feature = "native")]
pub mod audio_diagnostics;
#[cfg(feature = "native")]
pub mod audio_pipeline;
#[cfg(feature = "native")]
pub mod audio_processing;
#[cfg(feature = "native")]
pub mod audio_supervisor;
#[cfg(feature = "call-auth")]
pub mod call_auth;
#[cfg(feature = "dave")]
pub mod call_cues;
#[cfg(feature = "dave")]
pub mod call_engine;
#[cfg(feature = "native")]
pub mod call_native;
#[cfg(feature = "dave")]
pub mod call_presence;
#[cfg(feature = "native")]
pub mod call_recording;
#[cfg(feature = "dave")]
pub mod call_recording_consent;
#[cfg(feature = "dave")]
pub mod call_recording_notice;
pub mod call_recording_parts;
#[cfg(feature = "native")]
pub mod call_recording_video;
#[cfg(feature = "dave")]
pub mod call_signals;
#[cfg(feature = "call-view")]
pub mod call_telemetry;
#[cfg(feature = "dave")]
pub mod call_video;
#[cfg(feature = "call-view")]
pub mod call_view;
#[cfg(feature = "web")]
pub mod call_web;
#[cfg(feature = "native")]
pub mod camera_choice;
pub mod camera_governor;
#[cfg(feature = "captions")]
pub mod caption_model;
#[cfg(feature = "captions")]
pub mod captions;
#[cfg(all(feature = "captions-whisper", not(all(windows, target_arch = "aarch64"))))]
pub mod captions_whisper;
#[cfg(feature = "native")]
pub mod echo_reference;
#[cfg(all(feature = "native", target_os = "macos"))]
pub mod voice_processing_io;
// whisper.cpp doesn't build with MSVC for ARM (it wants clang there): Windows on ARM has no
// captions yet, and says so through the same API.
#[cfg(all(feature = "captions-whisper", windows, target_arch = "aarch64"))]
#[path = "captions_whisper_unavailable.rs"]
pub mod captions_whisper;
// Used by the nokhwa cameras (macOS, Windows); tested on every platform.
#[cfg(feature = "native")]
#[cfg_attr(
  not(any(
    all(feature = "avfoundation", target_os = "macos"),
    all(feature = "mediafoundation", target_os = "windows")
  )),
  allow(dead_code)
)]
mod camera_thread;
#[cfg(any(feature = "native", feature = "web"))]
pub mod capture_convert;
#[cfg(feature = "native")]
pub mod capture_fallback;
#[cfg(any(feature = "native", feature = "web"))]
pub mod capture_negotiate;
#[cfg(any(
  all(feature = "avfoundation", target_os = "macos"),
  all(feature = "mediafoundation", target_os = "windows")
))]
pub mod capture_nokhwa;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
pub mod capture_portal;
#[cfg(all(feature = "screencapturekit", target_os = "macos"))]
pub mod capture_screencapturekit;
#[cfg(all(feature = "v4l2", target_os = "linux"))]
pub mod capture_v4l2;
#[cfg(all(feature = "graphics-capture", target_os = "windows"))]
pub mod capture_windows;
#[cfg(feature = "dave")]
pub mod dave;
#[cfg(feature = "native")]
pub mod direct_path;
#[cfg(feature = "effects")]
pub mod effects;
#[cfg(feature = "port-mapping")]
pub mod port_mapping;
pub mod port_mapping_wire;
#[cfg(feature = "native")]
mod sfu_address;
#[cfg(feature = "native")]
pub mod system_audio;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
pub mod system_audio_pipewire;
#[cfg(all(feature = "wasapi-loopback", target_os = "windows"))]
pub mod system_audio_wasapi;
#[cfg(feature = "native")]
mod voice_congestion;
#[cfg(feature = "voice-decode")]
pub mod voice_decode;
pub mod voice_guard;
#[cfg(feature = "voice")]
pub mod voice_recording;
pub mod voice_steps;
#[cfg(feature = "web-api")]
pub mod web_api;
