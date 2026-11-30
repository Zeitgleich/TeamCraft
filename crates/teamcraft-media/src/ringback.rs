//! The ringback tone (notifications.md, "Calls", #2492): what the caller hears while the other side
//! rings, so they can tell a ringing call from one still connecting. A soft 425 Hz tone (the
//! European line tone) for one second, then three seconds of silence, repeating until somebody
//! answers or the ring ends; the phone's own convention, so it needs no explanation.
//!
//! When the other side declines, or declines while in another call, the caller hears a tone that
//! says so instead (#2500): three falling notes for "declined", the line's busy tone (425 Hz, half a
//! second on and off, three times) for "busy". A ring that times out keeps the hang-up tone. The
//! end tones follow the ringback's own switch and volume: they answer the same question, "what
//! happens to my call".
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
/// The busy tone: on and off for this long each, [`BUSY_REPEATS`] times.
const BUSY_HALF_PERIOD_SECONDS: f32 = 0.48;
const BUSY_REPEATS: usize = 3;
/// The declined tone: three falling notes (an E, a C sharp, an A), short gaps between them.
const DECLINED_NOTES_HZ: [f32; 3] = [659.3, 554.4, 440.0];
const DECLINED_NOTE_SECONDS: f32 = 0.16;
const DECLINED_GAP_SECONDS: f32 = 0.06;
/// Silence after an end tone, so the speakers don't close on its last note.
const END_TAIL_SECONDS: f32 = 0.2;

/// Why the ring ended, as the caller hears it (#2500). A ring that timed out has none: it keeps
/// the hang-up tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingEndTone {
  Declined,
  Busy,
}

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

/// What a device hears as it leaves a call by itself, before its speakers close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Farewell {
  /// The hang-up tone (issue #997), as the status sounds setting allows.
  HangUp,
  /// The tone that says why the ring ended (#2500), at the ringback's volume.
  RingEnd { tone: RingEndTone, volume_percent: u8 },
}

/// The samples of an end tone (mono, 48 kHz) at full volume; played once.
pub fn synthesize_end(tone: RingEndTone) -> Vec<f32> {
  let mut samples = Vec::new();
  match tone {
    RingEndTone::Busy => {
      for _ in 0..BUSY_REPEATS {
        push_note(&mut samples, FREQUENCY_HZ, BUSY_HALF_PERIOD_SECONDS);
        push_silence(&mut samples, BUSY_HALF_PERIOD_SECONDS);
      }
    },
    RingEndTone::Declined => {
      for frequency in DECLINED_NOTES_HZ {
        push_note(&mut samples, frequency, DECLINED_NOTE_SECONDS);
        push_silence(&mut samples, DECLINED_GAP_SECONDS);
      }
    },
  }
  push_silence(&mut samples, END_TAIL_SECONDS);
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
  /// An end tone, played once (#2500).
  Ending {
    samples: Vec<f32>,
    position: usize,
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
      // The ring ended: the end tone that tells why plays out.
      (None, State::Ending { .. }) => {},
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

  /// The ring ended: `tone` plays once at `volume_percent`, in place of the ringback (#2500).
  pub fn play_end(&mut self, tone: RingEndTone, volume_percent: u8) {
    let gain = volume_gain(volume_percent);
    let mut samples = synthesize_end(tone);
    samples.iter_mut().for_each(|sample| *sample *= gain);
    self.state = State::Ending { samples, position: 0 };
  }

  pub fn is_ringing(&self) -> bool {
    matches!(self.state, State::Ringing { .. })
  }

  /// An end tone is still playing.
  pub fn is_ending(&self) -> bool {
    matches!(self.state, State::Ending { .. })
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
      State::Ending { samples, position } => {
        let mut out = vec![0.0; len];
        let count = len.min(samples.len() - *position);
        out[..count].copy_from_slice(&samples[*position..*position + count]);
        *position += count;
        if *position >= samples.len() {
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

/// Appends a note of `frequency_hz` with soft edges.
fn push_note(samples: &mut Vec<f32>, frequency_hz: f32, seconds: f32) {
  let count = seconds_to_samples(seconds);
  samples.extend((0..count).map(|index| {
    let time = index as f32 / SAMPLE_RATE_HZ as f32;
    let envelope = edge(time).min(edge(seconds - time));
    PEAK * envelope * (std::f32::consts::TAU * frequency_hz * time).sin()
  }));
}

fn push_silence(samples: &mut Vec<f32>, seconds: f32) {
  samples.extend(std::iter::repeat_n(0.0, seconds_to_samples(seconds)));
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

  mod end_tones {
    use super::*;

    #[test]
    fn they_are_distinct_short_and_without_clicks() {
      let declined = synthesize_end(RingEndTone::Declined);
      let busy = synthesize_end(RingEndTone::Busy);
      assert_ne!(declined, busy);
      for samples in [&declined, &busy] {
        let seconds = samples.len() as f32 / SAMPLE_RATE_HZ as f32;
        assert!((0.5..=3.5).contains(&seconds), "{seconds} s");
        let peak = samples.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!((peak - PEAK).abs() < 1e-3, "peaks at {peak}");
        let largest_step = samples
          .windows(2)
          .map(|pair| (pair[1] - pair[0]).abs())
          .fold(0.0f32, f32::max);
        assert!(largest_step < 0.02, "jumps by {largest_step}");
        let tail = seconds_to_samples(END_TAIL_SECONDS);
        assert!(
          samples[samples.len() - tail..]
            .iter()
            .all(|sample| *sample == 0.0)
        );
      }
      let first_busy_gap = seconds_to_samples(BUSY_HALF_PERIOD_SECONDS);
      assert!(
        busy[first_busy_gap..first_busy_gap * 2]
          .iter()
          .all(|sample| *sample == 0.0),
        "the busy tone pauses"
      );
    }

    #[test]
    fn an_end_tone_replaces_the_ringback_plays_once_and_survives_the_ring_ending() {
      let mut player = RingbackPlayer::default();
      player.set(Some(100));
      let _ = player.next_samples(FRAME * 10);
      player.play_end(RingEndTone::Declined, 100);
      // The host stops the ringback when the ring ends: the end tone plays on.
      player.set(None);
      assert!(player.is_ending() && !player.is_ringing());
      let length = synthesize_end(RingEndTone::Declined).len();
      let played: Vec<f32> = (0..length.div_ceil(FRAME))
        .flat_map(|_| player.next_samples(FRAME).unwrap())
        .collect();
      assert_eq!(
        &played[..length],
        synthesize_end(RingEndTone::Declined).as_slice()
      );
      assert!(!player.is_ending());
      assert_eq!(player.next_samples(FRAME), None, "once");
    }

    #[test]
    fn the_volume_scales_it() {
      let mut player = RingbackPlayer::default();
      player.play_end(RingEndTone::Busy, 50);
      let peak = player
        .next_samples(FRAME * 25)
        .unwrap()
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
      assert!((peak - PEAK * 0.25).abs() < 1e-3, "peaks at {peak}");
    }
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
