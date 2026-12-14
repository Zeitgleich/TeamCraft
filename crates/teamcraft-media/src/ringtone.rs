//! The ringtone of an incoming call (notifications.md, "Calls"): a warm electric-piano arpeggio
//! (F4, A4, C5, E5, then C5 and E5 again) with a soft echo, then a pause; one pass lasts three
//! seconds and repeats while the call rings. Synthesized (two-operator FM, the classic electric
//! piano recipe), so there is no sound file and nothing to license. [`RingtonePlayer`] plays it on
//! an output device until it is dropped.

use crate::audio_frame::SAMPLE_RATE_HZ;

/// Peak level of the whole pass: about −8 dBFS, noticeable across a room without being harsh.
const PEAK: f32 = 0.4;
/// One pass, echo included, then silence.
const PASS_SECONDS: f32 = 3.0;
/// The arpeggio: (frequency, start in seconds). Each note sounds a little softer than the last.
const NOTES: &[(f32, f32)] = &[
  (349.23, 0.0),
  (440.0, 0.11),
  (523.25, 0.22),
  (659.25, 0.33),
  (523.25, 0.55),
  (659.25, 0.66),
];
const NOTE_SECONDS: f32 = 0.9;
/// How much softer each further note is.
const VELOCITY_STEP: f32 = 0.06;
/// FM modulation depth at the attack (brightness); it fades fast, so notes start bright and mellow.
const MODULATION_INDEX: f32 = 1.6;
const MODULATION_DECAY_PER_SECOND: f32 = 6.0;
const DECAY_PER_SECOND: f32 = 3.2;
/// Attack time constant and release ramp: no clicks.
const ATTACK_SECONDS: f32 = 0.003;
const RELEASE_SECONDS: f32 = 0.05;
/// The second harmonic's share: a little body under the FM tone.
const OVERTONE: f32 = 0.15;
/// The echo: delay, feedback and wet share.
const ECHO_SECONDS: f32 = 0.22;
const ECHO_FEEDBACK: f32 = 0.35;
const ECHO_MIX: f32 = 0.4;
/// The speaker test: all notes and most of their echo, then a fade.
pub const TEST_SOUND_SECONDS: f32 = 1.4;
const TEST_FADE_SECONDS: f32 = 0.25;

/// The samples of one pass (mono, 48 kHz); play it in a loop.
pub fn synthesize() -> Vec<f32> {
  let length = seconds_to_samples(PASS_SECONDS);
  let mut dry = vec![0.0f32; length];
  for (index, (frequency_hz, start)) in NOTES.iter().enumerate() {
    let velocity = 1.0 - VELOCITY_STEP * index as f32;
    let offset = seconds_to_samples(*start);
    for (position, sample) in electric_piano(*frequency_hz, velocity).into_iter().enumerate() {
      if let Some(slot) = dry.get_mut(offset + position) {
        *slot += sample;
      }
    }
  }
  let mut samples = with_echo(&dry);
  let peak = samples.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
  if peak > 0.0 {
    samples.iter_mut().for_each(|sample| *sample *= PEAK / peak);
  }
  samples
}

/// The speaker test of the pre-join screen: the ringtone's arpeggio once, faded out, so it sounds
/// like the app and ends well before the button's "playing" state does.
pub fn test_sound() -> Vec<f32> {
  let mut samples = synthesize();
  samples.truncate(seconds_to_samples(TEST_SOUND_SECONDS));
  let fade = seconds_to_samples(TEST_FADE_SECONDS).min(samples.len());
  let start = samples.len() - fade;
  for (index, sample) in samples[start..].iter_mut().enumerate() {
    *sample *= 1.0 - (index + 1) as f32 / fade as f32;
  }
  samples
}

/// The ringtone's loudness setting at full volume.
pub const FULL_VOLUME_PERCENT: u8 = 100;

/// The factor the ringtone's samples are multiplied by for a volume setting in percent (0 to 100,
/// larger values count as 100). Squared, so the steps sound about even instead of bunching up at
/// the loud end.
pub fn volume_gain(volume_percent: u8) -> f32 {
  let level = f32::from(volume_percent.min(FULL_VOLUME_PERCENT)) / f32::from(FULL_VOLUME_PERCENT);
  level * level
}

/// One note: a sine carrier phase-modulated by a sine at the same frequency, with a fading index.
/// The message sound "Keys" plays the same voice.
pub(crate) fn electric_piano(frequency_hz: f32, velocity: f32) -> Vec<f32> {
  let count = seconds_to_samples(NOTE_SECONDS);
  (0..count)
    .map(|index| {
      let time = index as f32 / SAMPLE_RATE_HZ as f32;
      let phase = std::f32::consts::TAU * frequency_hz * time;
      let modulation = MODULATION_INDEX * velocity * (-MODULATION_DECAY_PER_SECOND * time).exp();
      let envelope = (1.0 - (-time / ATTACK_SECONDS).exp())
        * (-DECAY_PER_SECOND * time).exp()
        * ((NOTE_SECONDS - time) / RELEASE_SECONDS).min(1.0);
      envelope * ((phase + modulation * phase.sin()).sin() + OVERTONE * (2.0 * phase).sin())
    })
    .collect()
}

/// A feedback echo mixed under the dry signal; the pass is long enough for it to die away.
fn with_echo(dry: &[f32]) -> Vec<f32> {
  let delay = seconds_to_samples(ECHO_SECONDS);
  let mut wet = dry.to_vec();
  for index in delay..wet.len() {
    wet[index] += ECHO_FEEDBACK * wet[index - delay];
  }
  dry
    .iter()
    .zip(&wet)
    .map(|(dry, wet)| (1.0 - ECHO_MIX) * dry + ECHO_MIX * wet)
    .collect()
}

fn seconds_to_samples(seconds: f32) -> usize {
  (seconds * SAMPLE_RATE_HZ as f32).round() as usize
}

#[cfg(feature = "native")]
pub use player::{RingtonePlayer, play_once};

#[cfg(feature = "native")]
mod player {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicBool, Ordering};
  use std::thread::JoinHandle;
  use std::time::{Duration, Instant};

  use tracing::{info, warn};

  use crate::audio_device::{
    AudioDeviceError, AudioOutput, PlaybackBuffer, list_output_devices, pinned_output,
  };
  use crate::audio_frame::SAMPLE_RATE_HZ;
  use crate::audio_io::{AudioDeviceChoice, AudioDeviceId};

  /// How much is queued ahead of the speakers; also how late stopping can be heard.
  const AHEAD_SECONDS: f32 = 0.2;
  /// How often the feeding thread tops the queue up.
  const FEED_INTERVAL: Duration = Duration::from_millis(40);
  /// How long [`play_once`] keeps the stream open after the samples: the device's buffer.
  const PLAY_ONCE_TAIL: Duration = Duration::from_millis(150);
  /// A stream that took nothing for this long lost its device (a Bluetooth headset switched off
  /// mid-ring): the ringtone moves to the system default output.
  const STALL: Duration = Duration::from_secs(1);

  /// Plays the ringtone in a loop, one thread per output (the audio stream may not move between
  /// threads on every platform), until dropped.
  pub struct RingtonePlayer {
    is_stopped: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
  }

  impl RingtonePlayer {
    /// Starts ringing on `device` at `volume_percent` (see [`super::volume_gain`]). A missing or
    /// failing device is logged and the default output tried instead; the call still shows.
    pub fn start(device: AudioDeviceChoice, volume_percent: u8) -> Self {
      Self::start_on(vec![device], volume_percent)
    }

    /// Rings on each of `devices` at once (the call speakers and the default output, #2492). The
    /// same device named twice (the call speakers are the default output) rings once; Windows'
    /// communications device counts as the device it is now (#2708), none as the default.
    pub fn start_on(devices: Vec<AudioDeviceChoice>, volume_percent: u8) -> Self {
      let devices: Vec<AudioDeviceChoice> = devices
        .into_iter()
        .map(|device| pinned_output(device).unwrap_or_default())
        .collect();
      let is_stopped = Arc::new(AtomicBool::new(false));
      let maybe_default_id = devices
        .contains(&AudioDeviceChoice::Default)
        .then(default_output_id)
        .flatten();
      let threads = distinct_outputs(devices, maybe_default_id.as_ref())
        .into_iter()
        .filter_map(|device| {
          let stop = is_stopped.clone();
          std::thread::Builder::new()
            .name("ringtone".to_owned())
            .spawn(move || ring(device, volume_percent, &stop))
            .inspect_err(|error| warn!(%error, "could not start the ringtone"))
            .ok()
        })
        .collect();
      Self { is_stopped, threads }
    }
  }

  impl Drop for RingtonePlayer {
    fn drop(&mut self) {
      self.is_stopped.store(true, Ordering::Relaxed);
      for thread in self.threads.drain(..) {
        if thread.join().is_err() {
          warn!("the ringtone thread panicked");
        }
      }
    }
  }

  /// Plays `samples` once on `device` and returns when they have played. Blocking: run it on a
  /// thread of its own (the audio stream may not move between threads).
  pub fn play_once(device: &AudioDeviceChoice, samples: &[f32]) -> Result<(), AudioDeviceError> {
    let buffer = Arc::new(PlaybackBuffer::new(samples.len()));
    buffer.push(samples);
    let _output = AudioOutput::open(device, buffer.clone())?;
    // The stream drains the buffer; a little more for the device's own latency.
    let length = Duration::from_secs_f32(samples.len() as f32 / SAMPLE_RATE_HZ as f32);
    std::thread::sleep(length + PLAY_ONCE_TAIL);
    Ok(())
  }

  /// `devices` without repeats, where the default output counts as the device it is now.
  pub(super) fn distinct_outputs(
    devices: Vec<AudioDeviceChoice>,
    maybe_default_id: Option<&AudioDeviceId>,
  ) -> Vec<AudioDeviceChoice> {
    let resolved = |choice: &AudioDeviceChoice| match choice {
      AudioDeviceChoice::Default => maybe_default_id.cloned(),
      AudioDeviceChoice::Device(id) => Some(id.clone()),
    };
    let mut distinct: Vec<AudioDeviceChoice> = Vec::new();
    for device in devices {
      let is_repeat = distinct
        .iter()
        .any(|known| *known == device || (resolved(known).is_some() && resolved(known) == resolved(&device)));
      if !is_repeat {
        distinct.push(device);
      }
    }
    distinct
  }

  fn default_output_id() -> Option<AudioDeviceId> {
    list_output_devices()
      .ok()?
      .into_iter()
      .find(|device| device.is_default)
      .map(|device| device.id)
  }

  fn ring(device: AudioDeviceChoice, volume_percent: u8, is_stopped: &AtomicBool) {
    let ahead = (AHEAD_SECONDS * SAMPLE_RATE_HZ as f32) as usize;
    let gain = super::volume_gain(volume_percent);
    let mut pass = super::synthesize();
    pass.iter_mut().for_each(|sample| *sample *= gain);
    let mut position = 0;
    let mut device = device;
    while !is_stopped.load(Ordering::Relaxed) {
      let buffer = Arc::new(PlaybackBuffer::new(ahead * 2));
      let Some(_output) = open(&device, &buffer) else {
        return;
      };
      let mut last_progress = Instant::now();
      while !is_stopped.load(Ordering::Relaxed) {
        if buffer.len() < ahead {
          last_progress = Instant::now();
        }
        while buffer.len() < ahead {
          let count = (ahead - buffer.len()).min(pass.len() - position);
          buffer.push(&pass[position..position + count]);
          position = (position + count) % pass.len();
        }
        if last_progress.elapsed() > STALL {
          warn!("the ringtone's speakers stopped playing; ringing on the default output");
          break;
        }
        std::thread::sleep(FEED_INTERVAL);
      }
      // The default output now: the system picks what is still there.
      device = AudioDeviceChoice::Default;
    }
  }

  /// The ringtone's stream on `device`, or on the default output when that can't open.
  fn open(device: &AudioDeviceChoice, buffer: &Arc<PlaybackBuffer>) -> Option<AudioOutput> {
    let opened = AudioOutput::open(device, buffer.clone()).or_else(|error| {
      if *device == AudioDeviceChoice::Default {
        return Err(error);
      }
      warn!(%error, "the chosen speakers can't be opened for the ringtone; using the default");
      AudioOutput::open(&AudioDeviceChoice::Default, buffer.clone())
    });
    match opened {
      Ok(output) => {
        info!("the ringtone plays");
        Some(output)
      },
      Err(error) => {
        warn!(%error, "no speakers for the ringtone");
        None
      },
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_ringtone_is_audible_but_not_harsh_and_never_clicks() {
    let samples = synthesize();
    let peak = samples.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!((peak - PEAK).abs() < 1e-4, "peaks at {peak}");
    assert!(samples[0].abs() < 1e-3 && samples[samples.len() - 1].abs() < 1e-3);
    let largest_step = samples
      .windows(2)
      .map(|pair| (pair[1] - pair[0]).abs())
      .fold(0.0f32, f32::max);
    assert!(largest_step < 0.1, "jumps by {largest_step}");
  }

  #[test]
  fn the_speaker_test_is_short_audible_and_ends_silent() {
    let samples = test_sound();
    assert_eq!(samples.len(), seconds_to_samples(TEST_SOUND_SECONDS));
    let peak = samples.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak > 0.3, "peaks at {peak}");
    assert!(samples[samples.len() - 1].abs() < 1e-6);
  }

  #[test]
  fn the_volume_setting_scales_the_ringtone_from_silent_to_unchanged() {
    assert_eq!(volume_gain(0), 0.0);
    assert_eq!(volume_gain(100), 1.0);
    assert_eq!(volume_gain(200), 1.0);
    assert!((volume_gain(50) - 0.25).abs() < 1e-6);
    assert!(volume_gain(25) < volume_gain(50) && volume_gain(50) < volume_gain(75));
  }

  #[test]
  fn one_pass_lasts_three_seconds_and_ends_quietly_before_the_next() {
    let samples = synthesize();
    assert_eq!(samples.len(), seconds_to_samples(PASS_SECONDS));
    let last_half_second = &samples[samples.len() - seconds_to_samples(0.5)..];
    assert!(last_half_second.iter().all(|sample| sample.abs() < 0.01));
  }

  #[cfg(feature = "native")]
  mod outputs {
    use crate::audio_io::{AudioDeviceChoice, AudioDeviceId};

    use super::super::player::distinct_outputs;

    #[test]
    fn the_call_speakers_and_the_default_both_ring_when_they_differ() {
      let headset = AudioDeviceChoice::Device(AudioDeviceId::new("headset"));
      let speakers = AudioDeviceId::new("speakers");
      assert_eq!(
        distinct_outputs(vec![headset.clone(), AudioDeviceChoice::Default], Some(&speakers)),
        vec![headset, AudioDeviceChoice::Default]
      );
    }

    #[test]
    fn a_device_that_is_also_the_default_rings_once() {
      let speakers = AudioDeviceChoice::Device(AudioDeviceId::new("speakers"));
      let id = AudioDeviceId::new("speakers");
      assert_eq!(
        distinct_outputs(vec![speakers.clone(), AudioDeviceChoice::Default], Some(&id)),
        vec![speakers]
      );
      assert_eq!(
        distinct_outputs(vec![AudioDeviceChoice::Default, AudioDeviceChoice::Default], None),
        vec![AudioDeviceChoice::Default]
      );
    }
  }
}
