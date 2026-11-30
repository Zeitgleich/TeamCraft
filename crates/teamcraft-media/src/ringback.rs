//! The ringback tone (notifications.md, "Calls", #2492): what the caller hears while the other side
//! rings, so they can tell a ringing call from one still connecting. A soft 425 Hz tone (the
//! European line tone) for one second, then three seconds of silence, repeating until somebody
//! answers or the ring ends; the phone's own convention, so it needs no explanation.
//!
//! Synthesized (a sine with raised-cosine edges, like the call status sounds), so there is no sound
//! file. [`RingbackPlayer`] is pure: the call engines mix its 20 ms frames into the call's own
//! playback, so the tone takes the call's audio route (headset, earpiece, speaker) and nothing of it
//! is sent. It stops within one frame, with a short fade instead of a click.

use crate::audio_frame::SAMPLE_RATE_HZ;
use crate::ringtone::volume_gain;

/// Peak level at full volume: about −18 dBFS, the level of the call status sounds.
const PEAK: f32 = 0.125;
/// The line tone.
const FREQUENCY_HZ: f32 = 425.0;
const TONE_SECONDS: f32 = 1.0;
/// One pass: the tone, then silence.
const PASS_SECONDS: f32 = 4.0;
/// Fade in and out of the tone.
const EDGE_SECONDS: f32 = 0.03;
/// A tone stopped halfway fades out over this long.
const STOP_FADE_SECONDS: f32 = 0.01;

/// The samples of one pass (mono, 48 kHz) at full volume; play it in a loop.
pub fn synthesize() -> Vec<f32> {
  let tone = seconds_to_samples(TONE_SECONDS);
  let mut samples = vec![0.0f32; seconds_to_samples(PASS_SECONDS)];
  for (index, sample) in samples.iter_mut().take(tone).enumerate() {
    let time = index as f32 / SAMPLE_RATE_HZ as f32;
    let envelope = edge(time).min(edge(TONE_SECONDS - time));
    *sample = PEAK * envelope * (std::f32::consts::TAU * FREQUENCY_HZ * time).sin();
  }
  samples
}

/// Plays the ringback tone into playback frames while the call rings the other side.
#[derive(Debug, Default)]
pub struct RingbackPlayer {
  state: State,
}

#[derive(Debug, Default)]
enum State {
  #[default]
  Silent,
  Ringing {
    pass: Vec<f32>,
    position: usize,
  },
  /// Stopped mid-tone: what is left of the fade.
  Fading {
    pass: Vec<f32>,
    position: usize,
    remaining: usize,
  },
}

impl RingbackPlayer {
  /// Rings at `volume_percent` (`Some`, from the first tone on when it starts now) or stops
  /// (`None`). The same volume again changes nothing, so callers may repeat it on every update.
  pub fn set(&mut self, maybe_volume_percent: Option<u8>) {
    match (maybe_volume_percent, &mut self.state) {
      (Some(volume_percent), State::Ringing { pass, .. }) => {
        let wanted = scaled(volume_percent);
        if pass.iter().zip(&wanted).any(|(have, want)| have != want) {
          *pass = wanted;
        }
      },
      (Some(volume_percent), _) => {
        self.state = State::Ringing {
          pass: scaled(volume_percent),
          position: 0,
        };
      },
      (None, State::Ringing { .. }) => {
        let State::Ringing { pass, position } = std::mem::take(&mut self.state) else {
          return;
        };
        self.state = State::Fading {
          pass,
          position,
          remaining: seconds_to_samples(STOP_FADE_SECONDS),
        };
      },
      (None, _) => {},
    }
  }

  /// Somebody else came into the call: the ring is answered, the tone stops at once.
  pub fn answered(&mut self) {
    self.set(None);
  }

  pub fn is_ringing(&self) -> bool {
    matches!(self.state, State::Ringing { .. })
  }

  /// The next `len` samples, or `None` while silent (nothing to mix).
  pub fn next_samples(&mut self, len: usize) -> Option<Vec<f32>> {
    match &mut self.state {
      State::Silent => None,
      State::Ringing { pass, position } => {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
          let count = (len - out.len()).min(pass.len() - *position);
          out.extend_from_slice(&pass[*position..*position + count]);
          *position = (*position + count) % pass.len();
        }
        Some(out)
      },
      State::Fading {
        pass,
        position,
        remaining,
      } => {
        let total = seconds_to_samples(STOP_FADE_SECONDS) as f32;
        let mut out = vec![0.0; len];
        for slot in out.iter_mut() {
          if *remaining == 0 || *position >= pass.len() {
            break;
          }
          *slot = pass[*position] * (*remaining as f32 / total);
          *position += 1;
          *remaining -= 1;
        }
        if *remaining == 0 || *position >= pass.len() {
          self.state = State::Silent;
        }
        Some(out)
      },
    }
  }
}

/// Adds the ringback's next samples onto `frame` (the call's playback or a cue frame).
pub fn mix_into(player: &mut RingbackPlayer, frame: &mut [f32]) -> bool {
  let Some(samples) = player.next_samples(frame.len()) else {
    return false;
  };
  for (sample, tone) in frame.iter_mut().zip(samples) {
    *sample = (*sample + tone).clamp(-1.0, 1.0);
  }
  true
}

fn scaled(volume_percent: u8) -> Vec<f32> {
  let gain = volume_gain(volume_percent);
  let mut pass = synthesize();
  pass.iter_mut().for_each(|sample| *sample *= gain);
  pass
}

/// Raised-cosine edge: 0 at the start, 1 after [`EDGE_SECONDS`].
fn edge(time: f32) -> f32 {
  if time >= EDGE_SECONDS {
    return 1.0;
  }
  let progress = (time / EDGE_SECONDS).max(0.0);
  0.5 - 0.5 * (std::f32::consts::PI * progress).cos()
}

fn seconds_to_samples(seconds: f32) -> usize {
  (seconds * SAMPLE_RATE_HZ as f32).round() as usize
}

#[cfg(test)]
mod tests {
  use super::*;

  /// 20 ms at 48 kHz.
  const FRAME: usize = 960;

  #[test]
  fn one_pass_is_a_second_of_tone_then_silence_without_clicks() {
    let samples = synthesize();
    assert_eq!(samples.len(), seconds_to_samples(PASS_SECONDS));
    let peak = samples.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!((peak - PEAK).abs() < 1e-3, "peaks at {peak}");
    assert!(samples[0].abs() < 1e-4);
    let tone_end = seconds_to_samples(TONE_SECONDS);
    assert!(samples[tone_end..].iter().all(|sample| *sample == 0.0));
    let largest_step = samples
      .windows(2)
      .map(|pair| (pair[1] - pair[0]).abs())
      .fold(0.0f32, f32::max);
    assert!(largest_step < 0.01, "jumps by {largest_step}");
  }

  #[test]
  fn it_is_silent_until_the_call_rings_and_starts_with_the_tone() {
    let mut player = RingbackPlayer::default();
    assert_eq!(player.next_samples(FRAME), None);
    player.set(Some(100));
    let first: Vec<f32> = (0..5).flat_map(|_| player.next_samples(FRAME).unwrap()).collect();
    assert!(first.iter().any(|sample| sample.abs() > 0.1));
  }

  #[test]
  fn repeating_the_setting_does_not_restart_the_tone() {
    let mut player = RingbackPlayer::default();
    player.set(Some(100));
    let _ = player.next_samples(FRAME * 60);
    player.set(Some(100));
    // 1.2 s in: the silence after the first tone, not a new tone.
    let next = player.next_samples(FRAME).unwrap();
    assert!(next.iter().all(|sample| *sample == 0.0));
  }

  #[test]
  fn an_answer_stops_it_within_a_frame_with_a_fade() {
    let mut player = RingbackPlayer::default();
    player.set(Some(100));
    let _ = player.next_samples(FRAME * 10);
    player.answered();
    assert!(!player.is_ringing());
    let fade = player.next_samples(FRAME).unwrap();
    assert!(fade[0].abs() > 0.0 || fade[1].abs() > 0.0);
    assert!(
      fade[seconds_to_samples(STOP_FADE_SECONDS)..]
        .iter()
        .all(|sample| *sample == 0.0)
    );
    let largest_step = fade
      .windows(2)
      .map(|pair| (pair[1] - pair[0]).abs())
      .fold(0.0f32, f32::max);
    assert!(largest_step < 0.02, "jumps by {largest_step}");
    assert_eq!(player.next_samples(FRAME), None);
  }

  #[test]
  fn the_volume_scales_it_and_zero_is_silent() {
    let mut quiet = RingbackPlayer::default();
    quiet.set(Some(50));
    let mut loud = RingbackPlayer::default();
    loud.set(Some(100));
    let peak = |player: &mut RingbackPlayer| {
      player
        .next_samples(FRAME * 25)
        .unwrap()
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
    };
    let quiet_peak = peak(&mut quiet);
    let loud_peak = peak(&mut loud);
    assert!((quiet_peak - loud_peak * 0.25).abs() < 1e-3);
    let mut off = RingbackPlayer::default();
    off.set(Some(0));
    assert!(
      off
        .next_samples(FRAME)
        .unwrap()
        .iter()
        .all(|sample| *sample == 0.0)
    );
  }

  #[test]
  fn mixing_adds_onto_the_frame_and_reports_silence() {
    let mut player = RingbackPlayer::default();
    let mut frame = vec![0.5; FRAME];
    assert!(!mix_into(&mut player, &mut frame));
    assert!(frame.iter().all(|sample| *sample == 0.5));
    player.set(Some(100));
    let _ = player.next_samples(FRAME * 10);
    assert!(mix_into(&mut player, &mut frame));
    assert!(frame.iter().any(|sample| *sample != 0.5));
  }
}
