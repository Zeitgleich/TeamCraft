//! macOS's voice-processing I/O unit for calls (#2435): one duplex unit for the call's microphone
//! and speakers, the way FaceTime and most call apps on the Mac open them. On macOS it is the
//! call's only voice processing: WebRTC's module isn't built there (`audio_processing`).
//!
//! Compared with two plain HAL streams (cpal) it brings what Apple tunes for its own hardware:
//! echo cancellation that knows the built-in speakers' processing, noise suppression and gain
//! control for the quiet built-in microphones. And it opens the microphone and speakers together,
//! so a Bluetooth headset that switches to its hands-free profile when its microphone opens
//! doesn't break a speaker stream opened before or after (#2690): the unit converts between the
//! device's rate, whatever the profile, and ours.
//!
//! A side on the system default follows it as it was when the unit opened; when that default
//! changes, the stream counts as moved and the call opens a new unit (`audio_supervisor`). A chosen
//! device is set on the unit by its name (`kAudioOutputUnitProperty_CurrentDevice`); a chosen
//! device that is gone gives way to the default.
//!
//! Through `coreaudio-rs`'s safe API (the bindings cpal uses), so this needs no `unsafe` here.
//! Written without a Mac at hand: see the pull request of #2435 for what was tested where.

use std::sync::Arc;

use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::macos_helpers::{
  get_audio_device_ids_for_scope, get_default_device_id, get_device_name,
};
use coreaudio::audio_unit::render_callback::{self, data};
use coreaudio::audio_unit::{AudioUnit, Element, IOType, SampleFormat, Scope, StreamFormat};
use tracing::{info, warn};

use crate::audio_device::{AudioDeviceError, PlaybackBuffer, StreamWatch};
use crate::audio_frame::SAMPLE_RATE_HZ;
use crate::audio_supervisor::RunningStream;

/// `kAudioOutputUnitProperty_CurrentDevice` (AudioToolbox's AudioUnitProperties.h).
const PROPERTY_CURRENT_DEVICE: u32 = 2000;
/// `kAudioOutputUnitProperty_EnableIO`.
const PROPERTY_ENABLE_IO: u32 = 2003;
/// `kAUVoiceIOProperty_OtherAudioDuckingConfiguration` (macOS 14+).
const PROPERTY_OTHER_AUDIO_DUCKING: u32 = 2108;
/// `kAUVoiceIOOtherAudioDuckingLevelMin`.
const DUCKING_LEVEL_MIN: u32 = 10;

/// The format on our side of the unit, both ways: mono f32 at the call's rate. The unit converts
/// to and from whatever the devices run at.
const CALL_FORMAT: StreamFormat = StreamFormat {
  sample_rate: SAMPLE_RATE_HZ as f64,
  sample_format: SampleFormat::F32,
  flags: LinearPcmFlags::IS_FLOAT.union(LinearPcmFlags::IS_PACKED),
  channels: 1,
};

/// A running voice-processing unit; dropping it stops the unit.
pub struct VoiceProcessingIo {
  _unit: AudioUnit,
  watch: Arc<StreamWatch>,
  /// The sides that follow the system default, and the default each had when the unit opened.
  followed: DefaultDevices,
}

/// Which devices a unit opens on: a chosen device by name, `None` for the system default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoiceDevices {
  pub maybe_microphone: Option<String>,
  pub maybe_speakers: Option<String>,
}

/// `AUVoiceIOOtherAudioDuckingConfiguration`: a `Boolean` (one byte) and the level (`UInt32`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct DuckingConfiguration {
  enable_advanced_ducking: u8,
  ducking_level: u32,
}

/// The system default of each side that follows it (`None` for a side on a chosen device, or
/// without a default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DefaultDevices {
  maybe_input: Option<u32>,
  maybe_output: Option<u32>,
}

/// CoreAudio device ids of the chosen devices a unit opens on (`None`: the default).
#[derive(Debug, Clone, Copy)]
struct ResolvedDevices {
  maybe_input: Option<u32>,
  maybe_output: Option<u32>,
}

impl VoiceProcessingIo {
  /// Opens the unit on `devices`: `on_samples` gets the processed microphone as mono 48 kHz
  /// samples on the audio thread, the speakers play `buffer`.
  pub fn open(
    devices: &VoiceDevices,
    on_samples: impl FnMut(&[f32]) + Send + 'static,
    buffer: Arc<PlaybackBuffer>,
  ) -> Result<Self, AudioDeviceError> {
    let resolved = ResolvedDevices::of(devices);
    let followed = DefaultDevices::followed_by(&resolved);
    let watch = Arc::new(StreamWatch::default());
    let unit = open_unit(resolved, on_samples, buffer, Arc::clone(&watch)).map_err(|error| {
      warn!(%error, "the voice-processing unit could not be opened");
      AudioDeviceError::Open {
        direction: "duplex",
        device: "voice processing".to_owned(),
        reason: error.to_string(),
      }
    })?;
    info!(?resolved, ?followed, "voice-processing unit running");
    Ok(Self {
      _unit: unit,
      watch,
      followed,
    })
  }

  pub fn watch(&self) -> &Arc<StreamWatch> {
    &self.watch
  }
}

impl RunningStream for VoiceProcessingIo {
  /// The unit stays on the devices it opened with; a side that follows the system default should
  /// move with it.
  fn has_moved(&self) -> bool {
    let now = DefaultDevices {
      maybe_input: self
        .followed
        .maybe_input
        .and_then(|_| get_default_device_id(true)),
      maybe_output: self
        .followed
        .maybe_output
        .and_then(|_| get_default_device_id(false)),
    };
    now != self.followed
  }
}

impl ResolvedDevices {
  /// A chosen device by its name, else (no choice, or the chosen one is gone) the default.
  fn of(devices: &VoiceDevices) -> Self {
    Self {
      maybe_input: devices
        .maybe_microphone
        .as_deref()
        .and_then(|name| device_by_name(name, Scope::Input)),
      maybe_output: devices
        .maybe_speakers
        .as_deref()
        .and_then(|name| device_by_name(name, Scope::Output)),
    }
  }
}

impl DefaultDevices {
  /// The current defaults of the sides that aren't on a chosen device.
  fn followed_by(resolved: &ResolvedDevices) -> Self {
    Self {
      maybe_input: resolved
        .maybe_input
        .is_none()
        .then(|| get_default_device_id(true))
        .flatten(),
      maybe_output: resolved
        .maybe_output
        .is_none()
        .then(|| get_default_device_id(false))
        .flatten(),
    }
  }
}

/// The CoreAudio device of that name that has the scope (`Input`: a microphone); `None`, logged,
/// when there is none (unplugged since it was chosen).
fn device_by_name(name: &str, scope: Scope) -> Option<u32> {
  let maybe_device = get_audio_device_ids_for_scope(scope)
    .ok()?
    .into_iter()
    .find(|id| get_device_name(*id).is_ok_and(|device_name| device_name == name));
  if maybe_device.is_none() {
    warn!(
      ?scope,
      "the chosen audio device is gone; using the system default"
    );
  }
  maybe_device
}

/// Sets the unit up for a call: both directions on, the chosen devices, our format on our side,
/// little ducking of other apps' sound, then the callbacks, then starts it.
fn open_unit(
  devices: ResolvedDevices,
  mut on_samples: impl FnMut(&[f32]) + Send + 'static,
  buffer: Arc<PlaybackBuffer>,
  watch: Arc<StreamWatch>,
) -> Result<AudioUnit, coreaudio::Error> {
  let mut unit = AudioUnit::new_uninitialized(IOType::VoiceProcessingIO)?;
  let enabled: u32 = 1;
  // Input (the microphone, element 1) is off on an I/O unit until enabled; output is on.
  unit.set_property(PROPERTY_ENABLE_IO, Scope::Input, Element::Input, Some(&enabled))?;
  unit.set_property(PROPERTY_ENABLE_IO, Scope::Output, Element::Output, Some(&enabled))?;
  if let Some(device) = devices.maybe_input {
    unit.set_property(
      PROPERTY_CURRENT_DEVICE,
      Scope::Global,
      Element::Input,
      Some(&device),
    )?;
  }
  if let Some(device) = devices.maybe_output {
    unit.set_property(
      PROPERTY_CURRENT_DEVICE,
      Scope::Global,
      Element::Output,
      Some(&device),
    )?;
  }
  // What we read from the microphone (the input element's output side) and what we hand the
  // speakers (the output element's input side).
  unit.set_stream_format(CALL_FORMAT, Scope::Output, Element::Input)?;
  unit.set_stream_format(CALL_FORMAT, Scope::Input, Element::Output)?;
  set_minimal_ducking(&mut unit);
  unit.initialize()?;

  type Args = render_callback::Args<data::Interleaved<f32>>;
  unit.set_input_callback(move |args: Args| {
    watch.on_callback();
    on_samples(args.data.buffer);
    Ok(())
  })?;
  unit.set_render_callback(move |args: Args| {
    // Mono on our side: one sample per frame.
    buffer.pull(args.data.buffer);
    Ok(())
  })?;
  unit.start()?;
  Ok(unit)
}

/// The unit ducks other apps' sound by default for as long as it runs; a call shouldn't make
/// everything else quiet. macOS 14 and later; older systems keep their default ducking.
fn set_minimal_ducking(unit: &mut AudioUnit) {
  let ducking = DuckingConfiguration {
    enable_advanced_ducking: 0,
    ducking_level: DUCKING_LEVEL_MIN,
  };
  if let Err(error) = unit.set_property(
    PROPERTY_OTHER_AUDIO_DUCKING,
    Scope::Global,
    Element::Output,
    Some(&ducking),
  ) {
    // Not fatal: the call works, other sound is just quieter during it.
    info!(%error, "the voice-processing unit keeps its default ducking");
  }
}
