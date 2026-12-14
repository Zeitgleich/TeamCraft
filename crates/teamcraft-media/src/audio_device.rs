//! Microphone capture and speaker playback with cpal, as mono 48 kHz f32.
//!
//! The backend is chosen once per process ([`audio_backend`]): on Linux PipeWire, else
//! PulseAudio (its native protocol), else raw ALSA (#1072); CoreAudio on macOS, WASAPI on Windows.
//! With PipeWire the device lists come from its registry (`audio_devices_pipewire`), named as in
//! the desktop's sound settings and identified by node name.
//!
//! Devices are opened at their own rate and format, nearest to 48 kHz, and converted here: any
//! rate is resampled, multi-channel devices are downmixed on capture and get the mono signal on
//! every channel on playback. The capture callback hands samples to the caller; playback pulls from a shared
//! [`PlaybackBuffer`] and plays silence when it runs dry.
//!
//! Devices are chosen by [`AudioDeviceId`] (from [`list_input_devices`] / [`list_output_devices`]),
//! which stays stable across restarts where the platform allows, so it can be stored as a setting.
//!
//! cpal streams are not `Send` on every platform: keep [`AudioInput`] and [`AudioOutput`] on the
//! thread that opened them and drop them to stop.
//!
//! A stream's [`StreamWatch`] says whether its callbacks still run and whether it broke (a device
//! that went away, changed its rate or profile underneath, #2690): a call reopens such a stream
//! (`audio_supervisor`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
  Device, ErrorKind, FromSample, Host, Sample, SampleFormat, SizedSample, StreamConfig,
  SupportedStreamConfig, SupportedStreamConfigRange,
};
use thiserror::Error;
use tracing::{debug, info, warn};

use crate::audio_frame::SAMPLE_RATE_HZ;
use crate::audio_io::{AudioDeviceChoice, AudioDeviceId, AudioDeviceInfo, AudioDirection};
use crate::system_audio::MonoResampler;

/// How PulseAudio names a sink's monitor source.
const PULSE_MONITOR_SUFFIX: &str = ".monitor";

/// Which sound system call audio goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioBackend {
  PipeWire,
  PulseAudio,
  Alsa,
  CoreAudio,
  Wasapi,
  /// Another cpal host (JACK, Android's AAudio).
  Other,
}

/// A running capture stream.
pub struct AudioInput {
  stream: OpenStream,
}

/// A running playback stream.
pub struct AudioOutput {
  stream: OpenStream,
}

/// Which rate a stream asks its device for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RatePreference {
  /// What calls run at (48 kHz), else the rate nearest to it.
  Call,
  /// The rate the device runs at now, else the rate nearest to 48 kHz. Opening a stream doesn't
  /// change the device's rate then: on CoreAudio cpal sets the device to the stream's rate, so
  /// speakers opened at 48 kHz on a Bluetooth headset that the microphone just switched to its
  /// hands-free profile (16 or 24 kHz) would switch it back and stop the microphone (#2690).
  Current,
}

/// What a running stream's callbacks tell the thread that keeps it: whether they still come, and
/// whether the stream broke and must be opened again.
#[derive(Debug, Default)]
pub struct StreamWatch {
  callbacks: AtomicU64,
  is_broken: AtomicBool,
  /// We are stopping the stream: cpal's PipeWire host reports its own stop as "Device
  /// disconnected", which is no failure worth a warning.
  is_closing: AtomicBool,
}

/// A cpal stream and its watch.
struct OpenStream {
  _stream: cpal::Stream,
  watch: Arc<StreamWatch>,
}

/// Samples waiting for the speakers, filled by the call engine and drained by the output callback.
#[derive(Debug)]
pub struct PlaybackBuffer {
  state: Mutex<PlaybackState>,
  max_samples: usize,
}

#[derive(Debug, Default)]
struct PlaybackState {
  samples: VecDeque<f32>,
  underruns: u64,
}

#[derive(Debug, Error)]
pub enum AudioDeviceError {
  #[error("no {0} device available")]
  NoDevice(&'static str),
  #[error("the {0} device is not available (unplugged?)")]
  DeviceGone(&'static str),
  #[error("the {0} device supports no usable sample format")]
  UnsupportedFormat(&'static str),
  /// The device is there but didn't start (busy, refused by the sound server, a format it
  /// rejected); `device` is its name as listed.
  #[error("the {direction} device \"{device}\" could not be opened: {reason}")]
  Open {
    direction: &'static str,
    device: String,
    reason: String,
  },
  #[error("the audio thread stopped while opening devices")]
  AudioThread,
  #[error("audio device: {0}")]
  Device(#[from] cpal::Error),
}

/// The sound system of this process, chosen on first use and logged once.
pub fn audio_backend() -> AudioBackend {
  backend_host_id().1
}

/// Ticks whenever a microphone or speaker comes, goes or becomes the default, where the backend
/// tells (PipeWire); `None` elsewhere: callers list the devices again from time to time.
pub fn device_changes() -> Option<tokio::sync::watch::Receiver<u64>> {
  #[cfg(all(feature = "pipewire", target_os = "linux"))]
  if audio_backend() == AudioBackend::PipeWire {
    return crate::audio_devices_pipewire::PipeWireDevices::shared().map(|devices| devices.subscribe());
  }
  None
}

/// Microphones, the default first.
pub fn list_input_devices() -> Result<Vec<AudioDeviceInfo>, AudioDeviceError> {
  #[cfg(all(feature = "pipewire", target_os = "linux"))]
  if let Some(devices) = pipewire_devices() {
    return Ok(devices.inputs());
  }
  let host = backend_host();
  let maybe_default = host.default_input_device();
  // PulseAudio lists every sink's monitor as a source: what the speakers play, no microphone.
  let is_pulse = audio_backend() == AudioBackend::PulseAudio;
  let devices = host.input_devices()?.filter(|device| {
    !(is_pulse
      && device
        .id()
        .is_ok_and(|id| id.id().ends_with(PULSE_MONITOR_SUFFIX)))
  });
  let infos = list_devices(devices, maybe_default, |device| {
    device
      .supported_input_configs()
      .is_ok_and(|ranges| pick_config(ranges, SAMPLE_RATE_HZ, "input").is_ok())
  })?;
  Ok(with_communications(infos, &host, AudioDirection::Microphone))
}

/// Speakers and headsets, the default first.
pub fn list_output_devices() -> Result<Vec<AudioDeviceInfo>, AudioDeviceError> {
  #[cfg(all(feature = "pipewire", target_os = "linux"))]
  if let Some(devices) = pipewire_devices() {
    return Ok(devices.outputs());
  }
  let host = backend_host();
  let maybe_default = host.default_output_device();
  let infos = list_devices(host.output_devices()?, maybe_default, |device| {
    device
      .supported_output_configs()
      .is_ok_and(|ranges| pick_config(ranges, SAMPLE_RATE_HZ, "output").is_ok())
  })?;
  Ok(with_communications(infos, &host, AudioDirection::Speakers))
}

/// The device a choice names right now: Windows' communications device (#2708) as the device it
/// is now (`None`: there is none), any other choice as itself. A choice that must keep naming the
/// same device while it plays (the ringtone's speakers, told apart from the default) pins it.
pub fn pinned_output(choice: AudioDeviceChoice) -> Option<AudioDeviceChoice> {
  match &choice {
    AudioDeviceChoice::Device(id) if id.is_communications() => {
      let device = communications_device(&backend_host(), AudioDirection::Speakers)?;
      let id = device.id().ok()?;
      Some(AudioDeviceChoice::Device(AudioDeviceId::new(id.to_string())))
    },
    _ => Some(choice),
  }
}

/// Opens the chosen device with `open`; a chosen device that is gone (unplugged since it was
/// picked, or stored on another computer) gives way to the system default, so a call doesn't
/// fail to start over a stale choice (#986).
pub fn open_or_default<T>(
  choice: &AudioDeviceChoice,
  mut open: impl FnMut(&AudioDeviceChoice) -> Result<T, AudioDeviceError>,
) -> Result<T, AudioDeviceError> {
  match open(choice) {
    Err(AudioDeviceError::DeviceGone(direction)) => {
      warn!(
        direction,
        "the chosen audio device is gone; using the system default"
      );
      open(&AudioDeviceChoice::Default)
    },
    other => other,
  }
}

impl AudioInput {
  /// Opens a microphone at its own rate ([`RatePreference::initial`]); `on_samples` gets mono
  /// 48 kHz samples on the audio thread.
  pub fn open(
    choice: &AudioDeviceChoice,
    on_samples: impl FnMut(&[f32]) + Send + 'static,
  ) -> Result<Self, AudioDeviceError> {
    Self::open_at(choice, RatePreference::initial(), on_samples)
  }

  /// [`Self::open`] at the rate `preference` asks for (a reopen keeps the device's current one).
  pub fn open_at(
    choice: &AudioDeviceChoice,
    preference: RatePreference,
    on_samples: impl FnMut(&[f32]) + Send + 'static,
  ) -> Result<Self, AudioDeviceError> {
    let host = backend_host();
    let device = match choice {
      AudioDeviceChoice::Default => host.default_input_device(),
      AudioDeviceChoice::Device(id) => find_device(&host, id, AudioDirection::Microphone),
    }
    .ok_or(no_device(choice, "input"))?;
    let failed = |error: cpal::Error| open_failure(&device, "input", &error);
    let watch = Arc::new(StreamWatch::default());
    let target_rate_hz = preference.target_rate_hz(|| device.default_input_config());
    let (config, format) = pick_config(
      device.supported_input_configs().map_err(failed)?,
      target_rate_hz,
      "input",
    )?;
    info!(
      device = %device_name(&device),
      channels = config.channels,
      rate_hz = config.sample_rate,
      ?format,
      "opening the microphone"
    );
    let stream = match format {
      SampleFormat::I16 => build_input::<i16>(&device, config, on_samples, Arc::clone(&watch)),
      SampleFormat::I32 => build_input::<i32>(&device, config, on_samples, Arc::clone(&watch)),
      SampleFormat::U16 => build_input::<u16>(&device, config, on_samples, Arc::clone(&watch)),
      SampleFormat::F64 => build_input::<f64>(&device, config, on_samples, Arc::clone(&watch)),
      _ => build_input::<f32>(&device, config, on_samples, Arc::clone(&watch)),
    }
    .map_err(failed)?;
    stream.play().map_err(failed)?;
    Ok(Self {
      stream: OpenStream {
        _stream: stream,
        watch,
      },
    })
  }

  pub fn watch(&self) -> &Arc<StreamWatch> {
    &self.stream.watch
  }
}

impl AudioOutput {
  /// Opens speakers ([`RatePreference::initial`]), playing what is pushed into `buffer`.
  pub fn open(choice: &AudioDeviceChoice, buffer: Arc<PlaybackBuffer>) -> Result<Self, AudioDeviceError> {
    Self::open_at(choice, RatePreference::initial(), buffer)
  }

  /// [`Self::open`] at the rate `preference` asks for (a reopen keeps the device's current one).
  pub fn open_at(
    choice: &AudioDeviceChoice,
    preference: RatePreference,
    buffer: Arc<PlaybackBuffer>,
  ) -> Result<Self, AudioDeviceError> {
    let host = backend_host();
    let device = match choice {
      AudioDeviceChoice::Default => host.default_output_device(),
      AudioDeviceChoice::Device(id) => find_device(&host, id, AudioDirection::Speakers),
    }
    .ok_or(no_device(choice, "output"))?;
    let failed = |error: cpal::Error| open_failure(&device, "output", &error);
    let watch = Arc::new(StreamWatch::default());
    let target_rate_hz = preference.target_rate_hz(|| device.default_output_config());
    let (config, format) = pick_config(
      device.supported_output_configs().map_err(failed)?,
      target_rate_hz,
      "output",
    )?;
    info!(
      device = %device_name(&device),
      channels = config.channels,
      rate_hz = config.sample_rate,
      ?format,
      "opening the speakers"
    );
    let stream = match format {
      SampleFormat::I16 => build_output::<i16>(&device, config, buffer, Arc::clone(&watch)),
      SampleFormat::I32 => build_output::<i32>(&device, config, buffer, Arc::clone(&watch)),
      SampleFormat::U16 => build_output::<u16>(&device, config, buffer, Arc::clone(&watch)),
      SampleFormat::F64 => build_output::<f64>(&device, config, buffer, Arc::clone(&watch)),
      _ => build_output::<f32>(&device, config, buffer, Arc::clone(&watch)),
    }
    .map_err(failed)?;
    stream.play().map_err(failed)?;
    Ok(Self {
      stream: OpenStream {
        _stream: stream,
        watch,
      },
    })
  }

  pub fn watch(&self) -> &Arc<StreamWatch> {
    &self.stream.watch
  }
}

impl crate::audio_supervisor::RunningStream for AudioInput {}

impl crate::audio_supervisor::RunningStream for AudioOutput {}

impl RatePreference {
  /// How a stream first opens on this backend: on CoreAudio, where opening sets the device's rate,
  /// at the device's current rate; elsewhere at the call's.
  pub fn initial() -> Self {
    match audio_backend() {
      AudioBackend::CoreAudio => Self::Current,
      _ => Self::Call,
    }
  }

  /// The rate to ask for; `current` asks the device for its own (a device that can't say gets
  /// the call's rate).
  fn target_rate_hz(self, current: impl FnOnce() -> Result<SupportedStreamConfig, cpal::Error>) -> u32 {
    match self {
      Self::Call => SAMPLE_RATE_HZ,
      Self::Current => current().map_or(SAMPLE_RATE_HZ, |config| config.sample_rate()),
    }
  }
}

impl StreamWatch {
  /// How many callbacks the stream ran so far.
  pub fn callbacks(&self) -> u64 {
    self.callbacks.load(Ordering::Relaxed)
  }

  /// The stream reported an error it doesn't recover from by itself.
  pub fn is_broken(&self) -> bool {
    self.is_broken.load(Ordering::Relaxed)
  }

  pub(crate) fn on_callback(&self) {
    self.callbacks.fetch_add(1, Ordering::Relaxed);
  }

  pub(crate) fn mark_broken(&self) {
    self.is_broken.store(true, Ordering::Relaxed);
  }

  fn is_closing(&self) -> bool {
    self.is_closing.load(Ordering::Relaxed)
  }
}

impl PlaybackBuffer {
  /// `max_samples` bounds the latency: older samples are dropped when the engine runs ahead.
  pub fn new(max_samples: usize) -> Self {
    Self {
      state: Mutex::new(PlaybackState::default()),
      max_samples,
    }
  }

  pub fn push(&self, samples: &[f32]) {
    let mut state = self.lock();
    state.samples.extend(samples);
    let excess = state.samples.len().saturating_sub(self.max_samples);
    state.samples.drain(..excess);
  }

  /// Fills `out`; missing samples are silence and count as an underrun.
  pub fn pull(&self, out: &mut [f32]) {
    let mut state = self.lock();
    let available = state.samples.len().min(out.len());
    for (slot, sample) in out.iter_mut().zip(state.samples.drain(..available)) {
      *slot = sample;
    }
    if available < out.len() {
      out[available..].fill(0.0);
      state.underruns += 1;
    }
  }

  pub fn len(&self) -> usize {
    self.lock().samples.len()
  }

  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }

  pub fn underruns(&self) -> u64 {
    self.lock().underruns
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, PlaybackState> {
    // Poisoning only means a callback panicked mid-update of a plain sample queue.
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

/// The devices a call can open, each name once. On Linux the ALSA host lists every PCM of a card
/// (`hw:`, `plughw:`, `front:`, `surround51:`, ...): most can't be opened in a usable format and the
/// rest repeat the card's name, so unusable ones are left out and a name is listed once (the
/// default, or the first that works).
fn list_devices(
  devices: impl Iterator<Item = Device>,
  maybe_default: Option<Device>,
  is_usable: impl Fn(&Device) -> bool,
) -> Result<Vec<AudioDeviceInfo>, AudioDeviceError> {
  let maybe_default_id = maybe_default.and_then(|device| device.id().ok());
  let mut infos: Vec<AudioDeviceInfo> = devices
    .filter_map(|device| {
      // Devices can vanish between listing and asking; skip those.
      let id = device.id().ok()?;
      let is_default = maybe_default_id.as_ref() == Some(&id);
      if !is_default && !is_usable(&device) {
        return None;
      }
      let name = device_name(&device);
      Some(AudioDeviceInfo {
        is_default,
        id: AudioDeviceId::new(id.to_string()),
        name,
      })
    })
    .collect();
  infos.sort_by_key(|info| !info.is_default);
  Ok(dedup_by_name(infos))
}

/// The host of [`audio_backend`]; a host that can't be created any more (the daemon went away
/// since) gives way to whatever cpal finds now.
fn backend_host() -> Host {
  cpal::host_from_id(backend_host_id().0).unwrap_or_else(|error| {
    warn!(%error, "the audio backend is gone; using another one");
    cpal::default_host()
  })
}

/// cpal's choice, in its order on Linux: PipeWire, PulseAudio, ALSA.
fn backend_host_id() -> (cpal::HostId, AudioBackend) {
  static BACKEND: OnceLock<(cpal::HostId, AudioBackend)> = OnceLock::new();
  *BACKEND.get_or_init(|| {
    let id = cpal::default_host().id();
    let backend = backend_of(id);
    info!(?backend, "audio backend");
    (id, backend)
  })
}

/// By cpal's id string (`pipewire`, `alsa`, ...): its variants depend on cpal's features, which
/// other crates in the build may turn on as well.
fn backend_of(id: cpal::HostId) -> AudioBackend {
  match id.to_string().as_str() {
    "pipewire" => AudioBackend::PipeWire,
    "pulseaudio" => AudioBackend::PulseAudio,
    "alsa" => AudioBackend::Alsa,
    "coreaudio" => AudioBackend::CoreAudio,
    "wasapi" => AudioBackend::Wasapi,
    _ => AudioBackend::Other,
  }
}

/// PipeWire's registry watcher when PipeWire is the backend.
#[cfg(all(feature = "pipewire", target_os = "linux"))]
fn pipewire_devices() -> Option<&'static crate::audio_devices_pipewire::PipeWireDevices> {
  (audio_backend() == AudioBackend::PipeWire)
    .then(crate::audio_devices_pipewire::PipeWireDevices::shared)
    .flatten()
}

/// A device that is there but didn't start, logged with why.
fn open_failure(device: &Device, direction: &'static str, error: &cpal::Error) -> AudioDeviceError {
  let device = device_name(device);
  warn!(direction, %device, %error, "the audio device could not be opened");
  AudioDeviceError::Open {
    direction,
    device,
    reason: error.to_string(),
  }
}

fn device_name(device: &Device) -> String {
  device
    .description()
    .map(|description| description.name().to_owned())
    .unwrap_or_else(|_| device.to_string())
}

/// The name of the chosen device, as the platform's own APIs know it (macOS's voice-processing
/// unit finds a device by it, #2435); `None` for the default, and for a chosen device that is gone
/// unless `does_fail_when_gone` (a switch to it fails instead).
pub fn chosen_device_name(
  choice: &AudioDeviceChoice,
  direction: AudioDirection,
  does_fail_when_gone: bool,
) -> Result<Option<String>, AudioDeviceError> {
  let AudioDeviceChoice::Device(id) = choice else {
    return Ok(None);
  };
  match find_device(&backend_host(), id, direction) {
    Some(device) => Ok(Some(device_name(&device))),
    None if does_fail_when_gone => Err(AudioDeviceError::DeviceGone(match direction {
      AudioDirection::Microphone => "input",
      AudioDirection::Speakers => "output",
    })),
    None => {
      warn!(
        ?direction,
        "the chosen audio device is gone; using the system default"
      );
      Ok(None)
    },
  }
}

/// `None` for ids of devices that are gone or come from another platform. Windows'
/// communications device is the device it is now (#2708).
fn find_device(host: &Host, id: &AudioDeviceId, direction: AudioDirection) -> Option<Device> {
  if id.is_communications() {
    return communications_device(host, direction);
  }
  let cpal_id = id.as_str().parse::<cpal::DeviceId>().ok()?;
  host.device_by_id(&cpal_id)
}

/// `infos` with Windows' communications device (#2708) after the default, named as the device it
/// is now, so the call's menu can offer it next to the system default. Elsewhere, and on Windows
/// without one, `infos` as they are.
fn with_communications(
  mut infos: Vec<AudioDeviceInfo>,
  host: &Host,
  direction: AudioDirection,
) -> Vec<AudioDeviceInfo> {
  if let Some(device) = communications_device(host, direction) {
    let entry = AudioDeviceInfo {
      id: AudioDeviceId::communications(),
      name: device_name(&device),
      is_default: false,
    };
    infos.insert(infos.len().min(1), entry);
  }
  infos
}

/// Windows' default communications device for `direction`, as cpal's device: asked from Windows
/// each time, as the role moves when a headset comes or the user changes it. `None` on other
/// platforms and other sound systems.
#[cfg(windows)]
fn communications_device(host: &Host, direction: AudioDirection) -> Option<Device> {
  use teamcraft_desktop_native::{AudioDirection as Flow, communications_endpoint_id};

  if audio_backend() != AudioBackend::Wasapi {
    return None;
  }
  let (flow, devices) = match direction {
    AudioDirection::Microphone => (Flow::Capture, host.input_devices()),
    AudioDirection::Speakers => (Flow::Render, host.output_devices()),
  };
  let endpoint_id = match communications_endpoint_id(flow) {
    Ok(maybe_id) => maybe_id?,
    Err(error) => {
      warn!(%error, ?direction, "the communications device is unknown");
      return None;
    },
  };
  devices
    .ok()?
    .find(|device| device.id().is_ok_and(|id| id.id() == endpoint_id))
}

#[cfg(not(windows))]
fn communications_device(_host: &Host, _direction: AudioDirection) -> Option<Device> {
  None
}

fn no_device(choice: &AudioDeviceChoice, direction: &'static str) -> AudioDeviceError {
  match choice {
    AudioDeviceChoice::Default => AudioDeviceError::NoDevice(direction),
    AudioDeviceChoice::Device(_) => AudioDeviceError::DeviceGone(direction),
  }
}

/// Sample formats a device may offer, in order of preference; everything is converted to and from
/// f32 internally. Many Linux devices (PipeWire, ALSA) offer only 16 or 32 bit integers.
const SAMPLE_FORMATS: [SampleFormat; 5] = [
  SampleFormat::F32,
  SampleFormat::I32,
  SampleFormat::I16,
  SampleFormat::U16,
  SampleFormat::F64,
];

/// The device's configuration closest to `target_rate_hz` (what calls run at, or the device's
/// current rate): that rate if it can, else the rate nearest to it (44.1 kHz, 96 kHz, ...;
/// resampled to and from 48 kHz), then the preferred sample format, then fewer channels.
fn pick_config(
  ranges: impl Iterator<Item = SupportedStreamConfigRange>,
  target_rate_hz: u32,
  direction: &'static str,
) -> Result<(StreamConfig, SampleFormat), AudioDeviceError> {
  let mut candidates: Vec<(u32, SupportedStreamConfigRange)> = ranges
    .filter(|range| SAMPLE_FORMATS.contains(&range.sample_format()))
    .filter(|range| range.max_sample_rate() > 0)
    .map(|range| {
      (
        target_rate_hz.clamp(range.min_sample_rate(), range.max_sample_rate()),
        range,
      )
    })
    .collect();
  candidates.sort_by_key(|(rate_hz, range)| {
    (
      rate_hz.abs_diff(target_rate_hz),
      format_rank(range.sample_format()),
      range.channels(),
    )
  });
  let (rate_hz, range) = candidates
    .into_iter()
    .next()
    .ok_or(AudioDeviceError::UnsupportedFormat(direction))?;
  let config = StreamConfig {
    channels: range.channels(),
    sample_rate: rate_hz,
    buffer_size: cpal::BufferSize::Default,
  };
  Ok((config, range.sample_format()))
}

fn format_rank(format: SampleFormat) -> usize {
  SAMPLE_FORMATS
    .iter()
    .position(|candidate| *candidate == format)
    .unwrap_or(usize::MAX)
}

/// A capture stream in the device's sample format, handing mono f32 samples to `on_samples`.
fn build_input<T>(
  device: &Device,
  config: StreamConfig,
  mut on_samples: impl FnMut(&[f32]) + Send + 'static,
  watch: Arc<StreamWatch>,
) -> Result<cpal::Stream, cpal::Error>
where
  T: SizedSample,
  f32: FromSample<T>,
{
  let channels = usize::from(config.channels).max(1);
  let mut resampler = MonoResampler::new(channels, config.sample_rate);
  let mut interleaved = Vec::new();
  let mut has_reported = false;
  let callback_watch = Arc::clone(&watch);
  let stream = device.build_input_stream(
    config,
    move |data: &[T], info: &cpal::InputCallbackInfo| {
      callback_watch.on_callback();
      if !has_reported {
        has_reported = true;
        let timestamp = info.timestamp();
        report_first_callback(
          "microphone",
          data.len() / channels,
          timestamp.callback.duration_since(timestamp.capture),
        );
      }
      interleaved.clear();
      interleaved.extend(data.iter().map(|sample| sample.to_sample::<f32>()));
      on_samples(&resampler.process(&interleaved));
    },
    move |error| stream_error("capture", &watch, &error),
    None,
  )?;
  Ok(stream)
}

/// A playback stream in the device's sample format, playing the mono f32 samples of `buffer`.
fn build_output<T>(
  device: &Device,
  config: StreamConfig,
  buffer: Arc<PlaybackBuffer>,
  watch: Arc<StreamWatch>,
) -> Result<cpal::Stream, cpal::Error>
where
  T: SizedSample + FromSample<f32>,
{
  let channels = usize::from(config.channels);
  let mut playback = DeviceRatePlayback::new(buffer, config.sample_rate);
  let mut mono = Vec::new();
  let mut has_reported = false;
  let callback_watch = Arc::clone(&watch);
  let stream = device.build_output_stream(
    config,
    move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
      callback_watch.on_callback();
      if !has_reported {
        has_reported = true;
        let timestamp = info.timestamp();
        report_first_callback(
          "speakers",
          data.len() / channels,
          timestamp.playback.duration_since(timestamp.callback),
        );
      }
      mono.resize(data.len() / channels, 0.0);
      playback.fill(&mut mono);
      for (frame, sample) in data.chunks_mut(channels).zip(&mono) {
        frame.fill(sample.to_sample::<T>());
      }
    },
    move |error| stream_error("playback", &watch, &error),
    None,
  )?;
  Ok(stream)
}

/// Once per stream, from its first callback: how much the device hands over at a time and how
/// long it takes from the microphone to us or from us to the speakers, as the system reports it.
/// Together with the echo canceller's delay this tells whether the echo stays in its range
/// (#2418).
fn report_first_callback(
  kind: &'static str,
  frames_per_callback: usize,
  device_latency: std::time::Duration,
) {
  info!(
    kind,
    frames_per_callback,
    device_latency_ms = device_latency.as_millis() as u64,
    "audio device running"
  );
}

impl Drop for OpenStream {
  fn drop(&mut self) {
    // Before the stream itself is dropped (fields drop after this).
    self.watch.is_closing.store(true, Ordering::Relaxed);
  }
}

/// A stream error cpal reported. One the stream doesn't recover from by itself (a device gone,
/// its rate changed underneath: cpal's CoreAudio host pauses the stream then) marks it broken,
/// and whoever keeps the stream opens it again.
fn stream_error(kind: &'static str, watch: &StreamWatch, error: &cpal::Error) {
  if watch.is_closing() {
    debug!(kind, %error, "audio stream error while stopping");
    return;
  }
  if is_recoverable(error.kind()) {
    debug!(kind, %error, "audio stream notice");
  } else {
    warn!(kind, %error, "audio stream error");
    watch.mark_broken();
  }
}

/// Errors after which the stream goes on by itself: a glitch, a default device that cpal
/// followed, no real-time priority.
fn is_recoverable(kind: ErrorKind) -> bool {
  matches!(
    kind,
    ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
  )
}

/// The playback buffer's 48 kHz samples at the device's rate.
struct DeviceRatePlayback {
  buffer: Arc<PlaybackBuffer>,
  /// `None` at 48 kHz: samples go through untouched.
  maybe_resampler: Option<MonoResampler>,
  /// Converted samples not played yet (less than one chunk).
  pending: VecDeque<f32>,
  chunk: Vec<f32>,
}

impl DeviceRatePlayback {
  /// 10 ms at 48 kHz: what is pulled from the buffer per conversion.
  const CHUNK_SAMPLES: usize = SAMPLE_RATE_HZ as usize / 100;

  fn new(buffer: Arc<PlaybackBuffer>, device_rate_hz: u32) -> Self {
    let maybe_resampler =
      (device_rate_hz != SAMPLE_RATE_HZ).then(|| MonoResampler::between(1, SAMPLE_RATE_HZ, device_rate_hz));
    Self {
      buffer,
      maybe_resampler,
      pending: VecDeque::new(),
      chunk: vec![0.0; Self::CHUNK_SAMPLES],
    }
  }

  fn fill(&mut self, out: &mut [f32]) {
    let Some(resampler) = self.maybe_resampler.as_mut() else {
      self.buffer.pull(out);
      return;
    };
    while self.pending.len() < out.len() {
      self.buffer.pull(&mut self.chunk);
      self.pending.extend(resampler.process(&self.chunk));
    }
    let needed = out.len();
    for (slot, sample) in out.iter_mut().zip(self.pending.drain(..needed)) {
      *slot = sample;
    }
  }
}

/// Keeps the first device of each name (the list is sorted default first).
fn dedup_by_name(infos: Vec<AudioDeviceInfo>) -> Vec<AudioDeviceInfo> {
  let mut seen = std::collections::HashSet::new();
  infos
    .into_iter()
    .filter(|info| seen.insert(info.name.clone()))
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn playback_buffer_pads_underruns_and_bounds_latency() {
    let buffer = PlaybackBuffer::new(4);
    buffer.push(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
    assert_eq!(buffer.len(), 4, "oldest samples dropped");
    let mut out = [9.0; 6];
    buffer.pull(&mut out);
    assert_eq!(out, [0.3, 0.4, 0.5, 0.6, 0.0, 0.0]);
    assert_eq!(buffer.underruns(), 1);
    assert!(buffer.is_empty());
  }

  mod formats {
    use super::*;

    #[test]
    fn integer_only_devices_are_usable() {
      let (config, format) =
        pick_config([range(2, SampleFormat::I16)].into_iter(), SAMPLE_RATE_HZ, "input").unwrap();
      assert_eq!((config.channels, format), (2, SampleFormat::I16));
    }

    #[test]
    fn f32_is_preferred_then_fewer_channels() {
      let ranges = [
        range(1, SampleFormat::I16),
        range(2, SampleFormat::F32),
        range(1, SampleFormat::F32),
      ];
      let (config, format) = pick_config(ranges.into_iter(), SAMPLE_RATE_HZ, "input").unwrap();
      assert_eq!((config.channels, format), (1, SampleFormat::F32));
    }

    #[test]
    fn devices_in_an_unknown_format_are_unusable() {
      assert!(pick_config([range(2, SampleFormat::U8)].into_iter(), SAMPLE_RATE_HZ, "output").is_err());
    }

    #[test]
    fn a_device_without_48_khz_opens_at_its_nearest_rate() {
      let (config, _) = pick_config(
        [fixed(44_100), fixed(96_000)].into_iter(),
        SAMPLE_RATE_HZ,
        "input",
      )
      .unwrap();
      assert_eq!(config.sample_rate, 44_100);
      let (config, _) = pick_config(
        [fixed(96_000), fixed(192_000)].into_iter(),
        SAMPLE_RATE_HZ,
        "input",
      )
      .unwrap();
      assert_eq!(config.sample_rate, 96_000);
    }

    #[test]
    fn exact_48_khz_wins_over_a_better_format_at_another_rate() {
      let i16_48k = SupportedStreamConfigRange::new(
        2,
        48_000,
        48_000,
        cpal::SupportedBufferSize::Unknown,
        SampleFormat::I16,
      );
      let (config, format) =
        pick_config([fixed(96_000), i16_48k].into_iter(), SAMPLE_RATE_HZ, "input").unwrap();
      assert_eq!((config.sample_rate, format), (48_000, SampleFormat::I16));
    }

    #[test]
    fn the_current_rate_wins_when_asked_for() {
      // A headset in its hands-free profile offers 16 and 24 kHz; reopened at its current 24 kHz,
      // it isn't switched to another rate.
      let headset = [fixed(16_000), fixed(24_000)];
      let (config, _) = pick_config(headset.into_iter(), 24_000, "output").unwrap();
      assert_eq!(config.sample_rate, 24_000);
      // A device that offers both keeps its current rate instead of 48 kHz.
      let (config, _) = pick_config([fixed(48_000), fixed(44_100)].into_iter(), 44_100, "output").unwrap();
      assert_eq!(config.sample_rate, 44_100);
    }

    #[test]
    fn the_current_rate_falls_back_to_the_call_rate() {
      let current = RatePreference::Current
        .target_rate_hz(|| Err(cpal::Error::with_message(ErrorKind::DeviceNotAvailable, "gone")));
      assert_eq!(current, SAMPLE_RATE_HZ);
      assert_eq!(
        RatePreference::Call.target_rate_hz(|| unreachable!()),
        SAMPLE_RATE_HZ
      );
    }

    #[test]
    fn only_errors_a_stream_does_not_recover_from_break_it() {
      let watch = StreamWatch::default();
      for kind in [
        ErrorKind::Xrun,
        ErrorKind::DeviceChanged,
        ErrorKind::RealtimeDenied,
      ] {
        stream_error("capture", &watch, &cpal::Error::from(kind));
      }
      assert!(!watch.is_broken());
      stream_error(
        "capture",
        &watch,
        &cpal::Error::from(ErrorKind::StreamInvalidated),
      );
      assert!(watch.is_broken());
    }

    #[test]
    fn errors_while_stopping_do_not_break_the_stream() {
      let watch = StreamWatch::default();
      watch.is_closing.store(true, Ordering::Relaxed);
      stream_error(
        "playback",
        &watch,
        &cpal::Error::from(ErrorKind::DeviceNotAvailable),
      );
      assert!(!watch.is_broken());
    }

    #[test]
    fn playback_on_a_44_1_khz_device_plays_at_the_right_pace() {
      let buffer = Arc::new(PlaybackBuffer::new(48_000));
      buffer.push(&vec![0.25; 4_800]);
      let mut playback = DeviceRatePlayback::new(buffer.clone(), 44_100);
      let mut out = vec![0.0; 4_410];
      playback.fill(&mut out);
      // 100 ms at the device's rate take 100 ms (4800 samples) of the 48 kHz buffer, give or
      // take one 10 ms chunk.
      let pulled = 4_800 - buffer.len();
      assert!(
        pulled.abs_diff(4_800) <= DeviceRatePlayback::CHUNK_SAMPLES,
        "pulled {pulled}"
      );
      assert!(out.iter().skip(1).all(|sample| (sample - 0.25).abs() < 1e-6));
    }

    #[test]
    fn a_gone_device_gives_way_to_the_default() {
      let chosen = AudioDeviceChoice::Device(AudioDeviceId::new("usb-headset"));
      let mut tried = Vec::new();
      let opened = open_or_default(&chosen, |choice| {
        tried.push(choice.clone());
        match choice {
          AudioDeviceChoice::Device(_) => Err(AudioDeviceError::DeviceGone("input")),
          AudioDeviceChoice::Default => Ok("default"),
        }
      });
      assert_eq!(opened.unwrap(), "default");
      assert_eq!(tried, vec![chosen, AudioDeviceChoice::Default]);
    }

    #[test]
    fn other_failures_and_the_default_are_not_retried() {
      let chosen = AudioDeviceChoice::Device(AudioDeviceId::new("busy"));
      let mut attempts = 0;
      let result: Result<(), _> = open_or_default(&chosen, |_| {
        attempts += 1;
        Err(AudioDeviceError::UnsupportedFormat("input"))
      });
      assert!(matches!(result, Err(AudioDeviceError::UnsupportedFormat(_))));
      assert_eq!(attempts, 1);
      let mut attempts = 0;
      let result: Result<(), _> = open_or_default(&AudioDeviceChoice::Default, |_| {
        attempts += 1;
        Err(AudioDeviceError::NoDevice("output"))
      });
      assert!(matches!(result, Err(AudioDeviceError::NoDevice(_))));
      assert_eq!(attempts, 1);
    }

    #[test]
    fn a_name_is_listed_once_default_first() {
      let infos = vec![
        info("a", "Headset", true),
        info("b", "Headset", false),
        info("c", "Speakers", false),
      ];
      let names: Vec<_> = dedup_by_name(infos)
        .into_iter()
        .map(|info| info.id.to_string())
        .collect();
      assert_eq!(names, ["a", "c"]);
    }

    fn fixed(rate_hz: u32) -> SupportedStreamConfigRange {
      SupportedStreamConfigRange::new(
        2,
        rate_hz,
        rate_hz,
        cpal::SupportedBufferSize::Unknown,
        SampleFormat::F32,
      )
    }

    fn range(channels: u16, format: SampleFormat) -> SupportedStreamConfigRange {
      SupportedStreamConfigRange::new(
        channels,
        8_000,
        192_000,
        cpal::SupportedBufferSize::Unknown,
        format,
      )
    }

    fn info(id: &str, name: &str, is_default: bool) -> AudioDeviceInfo {
      AudioDeviceInfo {
        id: AudioDeviceId::new(id.to_owned()),
        name: name.to_owned(),
        is_default,
      }
    }
  }
}
