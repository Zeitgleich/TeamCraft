//! Where call audio comes from and goes to, shared by the native and the browser driver.
//!
//! Device ids are platform strings (cpal's `host:device` on desktop, `MediaDeviceInfo.deviceId` in
//! browsers): opaque to the app, stable enough to store as a setting.

use std::fmt;

use crate::audio_frame::SAMPLE_RATE_HZ;

/// The id of Windows' default communications device (#2708): the device Windows uses for calls,
/// which may differ from its default device. Chrome lists it under the same id.
const COMMUNICATIONS_ID: &str = "communications";

/// What the call sends.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioSource {
  Silence,
  /// A sine tone (automated tests, "can you hear me" checks).
  Tone {
    frequency_hz: f32,
    amplitude: f32,
  },
  Microphone(AudioDeviceChoice),
}

/// Where received audio goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioSink {
  /// Decoded and mixed, then dropped (headless clients); still counted in the call statistics.
  Discard,
  Speakers(AudioDeviceChoice),
  /// Nothing is played: every decrypted Opus frame goes to the app as it arrives, per sender and
  /// unmixed, as a `CallEngineEvent::AudioFrame` (the notetaker, e2ee.md §8.2). Native driver only;
  /// the browser treats it as [`Self::Discard`].
  Frames,
}

impl AudioSink {
  /// Whether received frames go to the app instead of the mixer.
  pub fn is_frames(&self) -> bool {
    matches!(self, Self::Frames)
  }
}

/// Whether a call with this source and sink runs on the platform's own voice processing: on
/// macOS a microphone with speakers opens as one voice-processing I/O unit (#2435), with echo
/// cancellation, noise suppression and gain control tuned for Apple's hardware, and the call
/// doesn't process the voice itself (WebRTC's module isn't built there). Elsewhere, and without
/// speakers (a bot, the notetaker), the devices open plainly.
pub fn uses_platform_voice_processing(source: &AudioSource, sink: &AudioSink) -> bool {
  platform_processes(cfg!(target_os = "macos"), source, sink)
}

fn platform_processes(has_platform_unit: bool, source: &AudioSource, sink: &AudioSink) -> bool {
  has_platform_unit && matches!(source, AudioSource::Microphone(_)) && matches!(sink, AudioSink::Speakers(_))
}

/// Which of a call's audio devices something is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioDirection {
  Microphone,
  Speakers,
}

/// Identifies an audio device on this machine; opaque to callers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioDeviceId(String);

/// A device to show in a picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
  pub id: AudioDeviceId,
  /// Human-readable name from the platform.
  pub name: String,
  pub is_default: bool,
}

/// Which device to open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AudioDeviceChoice {
  /// The system default, following the platform's choice at open time.
  #[default]
  Default,
  Device(AudioDeviceId),
}

impl AudioDeviceId {
  /// Wraps a stored id (from [`AudioDeviceId::as_str`] of an earlier listing).
  pub fn new(id: impl Into<String>) -> Self {
    Self(id.into())
  }

  /// Windows' default communications device, whichever device that is when a stream opens; the
  /// desktop lists it on Windows only (#2708).
  pub fn communications() -> Self {
    Self(COMMUNICATIONS_ID.to_owned())
  }

  /// Whether this is [`Self::communications`]: no device of its own, but a role that follows the
  /// system.
  pub fn is_communications(&self) -> bool {
    self.0 == COMMUNICATIONS_ID
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl fmt::Display for AudioDeviceId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.0)
  }
}

/// A sine tone as mono 48 kHz samples, for test clients.
pub fn sine_tone(frequency_hz: f32, amplitude: f32, start_sample: u64, samples: usize) -> Vec<f32> {
  (0..samples as u64)
    .map(|offset| {
      let t = (start_sample + offset) as f32 / SAMPLE_RATE_HZ as f32;
      amplitude * (2.0 * std::f32::consts::PI * frequency_hz * t).sin()
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_platform_processes_a_microphone_with_speakers() {
    let mic = AudioSource::Microphone(AudioDeviceChoice::Default);
    let chosen = AudioDeviceChoice::Device(AudioDeviceId::new("usb-headset"));
    let speakers = AudioSink::Speakers(chosen.clone());
    assert!(platform_processes(true, &mic, &speakers));
    assert!(platform_processes(
      true,
      &AudioSource::Microphone(chosen),
      &AudioSink::Speakers(AudioDeviceChoice::Default)
    ));
    assert!(
      !platform_processes(false, &mic, &speakers),
      "no unit on this platform"
    );
    assert!(!platform_processes(true, &mic, &AudioSink::Discard));
    assert!(!platform_processes(true, &mic, &AudioSink::Frames));
    assert!(!platform_processes(true, &AudioSource::Silence, &speakers));
  }
}
