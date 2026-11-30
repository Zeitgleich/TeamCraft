//! Call status sounds: short tones that tell the user what the connection does, played locally
//! into the call's own playback (never sent), so they take the call's audio route – earpiece,
//! speaker, headset, car – on every platform.
//!
//! - **Reconnecting:** while this device's connection is lost, a soft falling two-tone "du-dun"
//!   repeats every two seconds until the call is back or over.
//! - **Reconnected:** a short rising two-tone once the call is back.
//! - **Connection lost:** three falling tones when the call ends because rejoining failed.
//! - **Someone else reconnecting:** one quieter "du-dun" when another participant's connection drops.
//! - **Hung up:** three short beeps of the phone's busy tone when a 1:1 call ends for both (issue
//!   #997), on the side that hung up and on the side that was left.
//! - **Recording started:** three rising tones when another participant starts recording the call
//!   (#216). A notice, not a status sound: it plays whatever [`StatusCues`] says (e2ee.md §8.3).
//! - **Presence (#2493):** "answered" (a quick rising fifth) when the first person comes while this
//!   device is alone, "joined" (a light rising third) and a softer "left" (the same, falling) for
//!   people coming and going, and a "knock" for a host when somebody waits in the lobby. When they
//!   play is [`PresenceTracker`]'s decision; [`PresenceCues`] switches them and sets their volume.
//!
//! The tones are synthesized (sine waves with raised-cosine edges, so they don't click); there is
//! no sound file. They stay well below speech level and play regardless of mute or deafen: they
//! are status, not call audio. [`StatusCues`] turns them down to the own connection, or off.
//! Pure: the drivers feed engine events and pull 20 ms frames.

use std::time::Duration;

use teamcraft_proto::DeviceId;

use crate::audio_frame::SAMPLE_RATE_HZ;
use crate::call_engine::CallEngineEvent;
use crate::call_presence::{PresenceCue, PresenceCues, PresenceTracker};

/// Peak level of the own connection's cues: about −18 dBFS, well below speech.
const CUE_AMPLITUDE: f32 = 0.125;
/// Others' reconnecting cue is quieter: it is about someone else.
const OTHERS_CUE_AMPLITUDE: f32 = 0.06;
/// Fade in and out of every note, so the tones don't click.
const EDGE_SECONDS: f32 = 0.012;

/// The "du-dun": a falling fourth (D5 → A4), then silence until the next repetition.
const RECONNECTING: &[Note] = &[
  Note::tone(587.33, 0.14),
  Note::rest(0.07),
  Note::tone(440.0, 0.22),
  Note::rest(1.57),
];
const RECONNECTED: &[Note] = &[
  Note::tone(440.0, 0.11),
  Note::rest(0.04),
  Note::tone(659.25, 0.18),
];
const CONNECTION_LOST: &[Note] = &[
  Note::tone(523.25, 0.15),
  Note::rest(0.05),
  Note::tone(392.0, 0.15),
  Note::rest(0.05),
  Note::tone(329.63, 0.3),
];
const OTHER_RECONNECTING: &[Note] = &[
  Note::tone(587.33, 0.12),
  Note::rest(0.06),
  Note::tone(440.0, 0.18),
];
/// The busy tone of a phone line that was hung up (425 Hz, the European line tone), three times.
const HUNG_UP: &[Note] = &[
  Note::tone(425.0, 0.2),
  Note::rest(0.15),
  Note::tone(425.0, 0.2),
  Note::rest(0.15),
  Note::tone(425.0, 0.2),
];

/// Somebody started recording: a rising C major triad (C5, E5, G5).
const RECORDING_STARTED: &[Note] = &[
  Note::tone(523.25, 0.1),
  Note::rest(0.04),
  Note::tone(659.25, 0.1),
  Note::rest(0.04),
  Note::tone(783.99, 0.18),
];

/// The presence sounds at full volume: a little below the status sounds, the "left" one softer.
const PRESENCE_AMPLITUDE: f32 = 0.09;
const LEFT_AMPLITUDE: f32 = 0.055;
/// "Answered": a quick rising fifth (C5 → G5), brighter than the reconnected cue.
const ANSWERED: &[Note] = &[
  Note::tone(523.25, 0.07),
  Note::rest(0.03),
  Note::tone(783.99, 0.14),
];
/// "Joined": a light rising major third (A5 → C#6).
const JOINED: &[Note] = &[
  Note::tone(880.0, 0.07),
  Note::rest(0.02),
  Note::tone(1108.73, 0.11),
];
/// "Left": the same third, falling.
const LEFT: &[Note] = &[
  Note::tone(1108.73, 0.07),
  Note::rest(0.02),
  Note::tone(880.0, 0.11),
];
/// "Waiting in the lobby": a knock, two short equal notes (E5).
const LOBBY_WAITING: &[Note] = &[
  Note::tone(659.25, 0.07),
  Note::rest(0.09),
  Note::tone(659.25, 0.07),
];

/// Which status sounds play.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatusCues {
  /// The own connection's cues and the quieter one for others reconnecting.
  #[default]
  All,
  /// Only the own connection's cues.
  OwnOnly,
  Off,
}

/// One status sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallCue {
  /// Repeats while this device rejoins.
  Reconnecting,
  Reconnected,
  /// The call ended because rejoining failed.
  ConnectionLost,
  OtherReconnecting,
  /// A 1:1 call ended for both: this side hung up, or the other one did. About the own call, so
  /// it plays with "only my connection" too.
  HungUp,
  /// Another device started recording the call; plays even with the status sounds off.
  RecordingStarted,
  /// Who came and went (#2493), as [`PresenceTracker`] decides; [`PresenceCues`] switches them.
  Presence(PresenceCue),
}

/// Plays cues into 20 ms playback frames.
#[derive(Debug)]
pub struct CuePlayer {
  setting: StatusCues,
  maybe_playing: Option<Playing>,
  /// The other devices recording, as last reported: a new one plays the recording cue.
  recorders: Vec<DeviceId>,
  /// Decides the presence sounds; without one (development tools, the bots) there are none.
  maybe_presence: Option<PresenceTracker>,
  /// Playback time since the call started: the presence sounds' clock.
  played: Duration,
}

#[derive(Debug)]
struct Playing {
  cue: CallCue,
  samples: Vec<f32>,
  position: usize,
}

/// A tone (frequency in Hz) or a rest, with its length in seconds.
#[derive(Debug, Clone, Copy)]
struct Note {
  maybe_frequency_hz: Option<f32>,
  seconds: f32,
}

impl CuePlayer {
  pub fn new(setting: StatusCues) -> Self {
    Self {
      setting,
      maybe_playing: None,
      recorders: Vec::new(),
      maybe_presence: None,
      played: Duration::ZERO,
    }
  }

  /// Plays the presence sounds `tracker` decides on.
  pub fn with_presence(mut self, tracker: PresenceTracker) -> Self {
    self.maybe_presence = Some(tracker);
    self
  }

  /// Changes which presence sounds play and how loud.
  pub fn set_presence(&mut self, settings: PresenceCues) {
    if let Some(tracker) = &mut self.maybe_presence {
      tracker.set_settings(settings);
    }
  }

  /// Somebody new waits in the lobby of a meeting this user hosts.
  pub fn lobby_waiting(&mut self) {
    let now = self.played;
    let maybe_cue = self
      .maybe_presence
      .as_mut()
      .and_then(|tracker| tracker.lobby_waiting(now));
    self.play_presence(maybe_cue);
  }

  /// Changes the setting; a cue that is no longer wanted stops at once.
  pub fn set_setting(&mut self, setting: StatusCues) {
    self.setting = setting;
    if let Some(playing) = &self.maybe_playing
      && !self.is_wanted(playing.cue)
    {
      self.maybe_playing = None;
    }
  }

  /// Starts, changes or stops cues for what the engine reported.
  pub fn on_event(&mut self, event: &CallEngineEvent) {
    match event {
      CallEngineEvent::Reconnecting => self.play(CallCue::Reconnecting),
      CallEngineEvent::Reconnected => self.play(CallCue::Reconnected),
      // The own reconnecting loop is the more important news.
      CallEngineEvent::ParticipantReconnecting(_) if !self.is_playing(CallCue::Reconnecting) => {
        self.play(CallCue::OtherReconnecting);
      },
      // A recording that only asks for consent (#2115) records nothing yet: the cue plays once it
      // records.
      CallEngineEvent::RecordersChanged(recorders) => {
        let now: Vec<DeviceId> = recorders
          .iter()
          .filter(|recorder| !recorder.is_requesting)
          .map(|recorder| recorder.device_id)
          .collect();
        if now.iter().any(|device| !self.recorders.contains(device)) {
          self.play(CallCue::RecordingStarted);
        }
        self.recorders = now;
      },
      _ => {},
    }
    let now = self.played;
    let maybe_cue = self
      .maybe_presence
      .as_mut()
      .and_then(|tracker| tracker.on_event(event, now));
    self.play_presence(maybe_cue);
  }

  /// Starts `cue`, replacing the one playing.
  pub fn play(&mut self, cue: CallCue) {
    if !self.is_wanted(cue) {
      return;
    }
    self.maybe_playing = Some(Playing {
      cue,
      samples: synthesize(cue),
      position: 0,
    });
  }

  pub fn is_playing(&self, cue: CallCue) -> bool {
    self
      .maybe_playing
      .as_ref()
      .is_some_and(|playing| playing.cue == cue)
  }

  /// The cue's next samples (mono, 48 kHz) for one playback frame of `len` samples; silence when
  /// nothing plays. The reconnecting cue repeats until something else replaces it.
  pub fn next_samples(&mut self, len: usize) -> Vec<f32> {
    self.played += Duration::from_nanos(len as u64 * 1_000_000_000 / u64::from(SAMPLE_RATE_HZ));
    let now = self.played;
    let maybe_cue = self.maybe_presence.as_mut().and_then(|tracker| tracker.tick(now));
    self.play_presence(maybe_cue);
    let mut out = vec![0.0; len];
    let Some(playing) = &mut self.maybe_playing else {
      return out;
    };
    let mut filled = 0;
    let mut is_done = false;
    while filled < len {
      if playing.position == playing.samples.len() {
        if playing.cue != CallCue::Reconnecting {
          is_done = true;
          break;
        }
        playing.position = 0;
      }
      let count = (len - filled).min(playing.samples.len() - playing.position);
      out[filled..filled + count]
        .copy_from_slice(&playing.samples[playing.position..playing.position + count]);
      playing.position += count;
      filled += count;
    }
    if is_done {
      self.maybe_playing = None;
    }
    out
  }

  /// A presence sound plays at its volume, unless a status sound plays: that one matters more.
  fn play_presence(&mut self, maybe_cue: Option<PresenceCue>) {
    let (Some(cue), Some(tracker)) = (maybe_cue, &self.maybe_presence) else {
      return;
    };
    let volume = tracker.settings().volume.clamp(0.0, 1.0);
    let is_status_playing = self
      .maybe_playing
      .as_ref()
      .is_some_and(|playing| !matches!(playing.cue, CallCue::Presence(_)));
    if volume <= 0.0 || is_status_playing {
      return;
    }
    let cue = CallCue::Presence(cue);
    let mut samples = synthesize(cue);
    for sample in &mut samples {
      *sample *= volume;
    }
    self.maybe_playing = Some(Playing {
      cue,
      samples,
      position: 0,
    });
  }

  fn is_wanted(&self, cue: CallCue) -> bool {
    match self.setting {
      _ if matches!(cue, CallCue::Presence(_)) => true,
      StatusCues::All => true,
      _ if cue == CallCue::RecordingStarted => true,
      StatusCues::OwnOnly => cue != CallCue::OtherReconnecting,
      StatusCues::Off => false,
    }
  }
}

/// The samples of one pass of `cue` (mono, 48 kHz).
pub fn synthesize(cue: CallCue) -> Vec<f32> {
  let (notes, amplitude) = match cue {
    CallCue::Reconnecting => (RECONNECTING, CUE_AMPLITUDE),
    CallCue::Reconnected => (RECONNECTED, CUE_AMPLITUDE),
    CallCue::ConnectionLost => (CONNECTION_LOST, CUE_AMPLITUDE),
    CallCue::OtherReconnecting => (OTHER_RECONNECTING, OTHERS_CUE_AMPLITUDE),
    CallCue::HungUp => (HUNG_UP, CUE_AMPLITUDE),
    CallCue::RecordingStarted => (RECORDING_STARTED, CUE_AMPLITUDE),
    CallCue::Presence(PresenceCue::Answered) => (ANSWERED, PRESENCE_AMPLITUDE),
    CallCue::Presence(PresenceCue::Joined) => (JOINED, PRESENCE_AMPLITUDE),
    CallCue::Presence(PresenceCue::Left) => (LEFT, LEFT_AMPLITUDE),
    CallCue::Presence(PresenceCue::LobbyWaiting) => (LOBBY_WAITING, PRESENCE_AMPLITUDE),
  };
  let mut samples = Vec::new();
  for note in notes {
    let count = (note.seconds * SAMPLE_RATE_HZ as f32).round() as usize;
    match note.maybe_frequency_hz {
      Some(frequency_hz) => samples.extend((0..count).map(|index| {
        let time = index as f32 / SAMPLE_RATE_HZ as f32;
        let envelope = edge(time).min(edge(note.seconds - time));
        amplitude * envelope * (std::f32::consts::TAU * frequency_hz * time).sin()
      })),
      None => samples.extend(std::iter::repeat_n(0.0, count)),
    }
  }
  samples
}

impl Note {
  const fn tone(frequency_hz: f32, seconds: f32) -> Self {
    Self {
      maybe_frequency_hz: Some(frequency_hz),
      seconds,
    }
  }

  const fn rest(seconds: f32) -> Self {
    Self {
      maybe_frequency_hz: None,
      seconds,
    }
  }
}

/// Raised-cosine ramp over [`EDGE_SECONDS`]: 0 at the note's edge, 1 inside.
fn edge(seconds_from_edge: f32) -> f32 {
  if seconds_from_edge >= EDGE_SECONDS {
    return 1.0;
  }
  let progress = seconds_from_edge.max(0.0) / EDGE_SECONDS;
  0.5 - 0.5 * (std::f32::consts::PI * progress).cos()
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{DeviceId, Id, Snowflake};

  use super::*;

  const FRAME: usize = 960;

  #[test]
  fn cues_stay_below_speech_and_start_and_end_silently() {
    for cue in [
      CallCue::Reconnecting,
      CallCue::Reconnected,
      CallCue::ConnectionLost,
      CallCue::OtherReconnecting,
      CallCue::HungUp,
      CallCue::RecordingStarted,
      CallCue::Presence(PresenceCue::Answered),
      CallCue::Presence(PresenceCue::Joined),
      CallCue::Presence(PresenceCue::Left),
      CallCue::Presence(PresenceCue::LobbyWaiting),
    ] {
      let samples = synthesize(cue);
      let peak = samples.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
      assert!(peak > 0.03 && peak <= CUE_AMPLITUDE, "{cue:?} peaks at {peak}");
      // No clicks: every note fades in and out.
      assert!(
        samples[0].abs() < 1e-3 && samples[samples.len() - 1].abs() < 1e-3,
        "{cue:?}"
      );
      let largest_step = samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0f32, f32::max);
      assert!(largest_step < 0.02, "{cue:?} jumps by {largest_step}");
    }
    let others = synthesize(CallCue::OtherReconnecting);
    assert!(others.iter().all(|sample| sample.abs() <= OTHERS_CUE_AMPLITUDE));
    let left = synthesize(CallCue::Presence(PresenceCue::Left));
    assert!(left.iter().all(|sample| sample.abs() <= LEFT_AMPLITUDE), "softer");
  }

  mod presence {
    use teamcraft_proto::{CallId, CallParticipant, MediaStreamId, UserId};

    use super::*;
    use crate::call_presence::{REJOIN_GRACE, SETTLE};

    /// #2493: the tracker's decisions play, on the playback clock, at the chosen volume.
    #[test]
    fn a_join_plays_at_the_set_volume_and_a_leave_after_its_grace() {
      let mut player = player(PresenceCues {
        volume: 0.5,
        ..PresenceCues::default()
      });
      player.on_event(&joined_call(&[(2, 20)]));
      play_for(&mut player, SETTLE);
      player.on_event(&CallEngineEvent::ParticipantJoined(participant(3, 30)));
      assert!(player.is_playing(CallCue::Presence(PresenceCue::Joined)));
      let played = play_for(&mut player, Duration::from_millis(400));
      let peak = played.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
      assert!(
        peak > 0.3 * PRESENCE_AMPLITUDE && peak <= 0.5 * PRESENCE_AMPLITUDE,
        "{peak}"
      );
      player.on_event(&CallEngineEvent::ParticipantLeft(device(30)));
      play_for(&mut player, REJOIN_GRACE - Duration::from_millis(100));
      assert!(!player.is_playing(CallCue::Presence(PresenceCue::Left)));
      play_for(&mut player, Duration::from_millis(200));
      assert!(player.is_playing(CallCue::Presence(PresenceCue::Left)));
    }

    #[test]
    fn a_presence_sound_never_cuts_a_status_sound() {
      let mut player = player(PresenceCues::default());
      player.on_event(&joined_call(&[(2, 20)]));
      play_for(&mut player, SETTLE);
      player.play(CallCue::HungUp);
      player.on_event(&CallEngineEvent::ParticipantJoined(participant(3, 30)));
      assert!(player.is_playing(CallCue::HungUp));
      // The status sounds being off doesn't silence the presence ones.
      player.set_setting(StatusCues::Off);
      player.lobby_waiting();
      assert!(player.is_playing(CallCue::Presence(PresenceCue::LobbyWaiting)));
    }

    #[test]
    fn at_zero_volume_nothing_plays() {
      let mut player = player(PresenceCues::default());
      player.set_presence(PresenceCues {
        volume: 0.0,
        ..PresenceCues::default()
      });
      player.lobby_waiting();
      assert!(player.next_samples(FRAME).iter().all(|sample| *sample == 0.0));
    }

    fn player(settings: PresenceCues) -> CuePlayer {
      CuePlayer::new(StatusCues::All).with_presence(PresenceTracker::new(settings, user(1), []))
    }

    fn play_for(player: &mut CuePlayer, duration: Duration) -> Vec<f32> {
      let frames = (duration.as_secs_f64() * 50.0).ceil() as usize;
      (0..frames).flat_map(|_| player.next_samples(FRAME)).collect()
    }

    fn joined_call(people: &[(i64, i64)]) -> CallEngineEvent {
      CallEngineEvent::Joined {
        call_id: CallId::from_snowflake(Snowflake::new(7).unwrap()),
        participants: people
          .iter()
          .map(|(user, device)| participant(*user, *device))
          .collect(),
      }
    }

    fn participant(user_raw: i64, device_raw: i64) -> CallParticipant {
      CallParticipant {
        user_id: user(user_raw),
        device_id: device(device_raw),
        audio_stream_id: MediaStreamId(device_raw as u32),
      }
    }

    fn user(raw: i64) -> UserId {
      UserId::from_snowflake(Snowflake::new(raw).unwrap())
    }
  }

  #[test]
  fn reconnecting_repeats_until_the_call_is_back() {
    let mut player = CuePlayer::new(StatusCues::All);
    player.on_event(&CallEngineEvent::Reconnecting);
    let period = synthesize(CallCue::Reconnecting).len();
    // Three periods' worth of frames: still playing, and the second pass sounds like the first.
    let frames: Vec<Vec<f32>> = (0..3 * period / FRAME)
      .map(|_| player.next_samples(FRAME))
      .collect();
    assert!(player.is_playing(CallCue::Reconnecting));
    let flat: Vec<f32> = frames.concat();
    assert_eq!(flat[..FRAME], flat[period..period + FRAME]);
    assert!(flat[..FRAME].iter().any(|sample| sample.abs() > 0.01));
    // Back: the rising cue plays once, then silence.
    player.on_event(&CallEngineEvent::Reconnected);
    assert!(player.is_playing(CallCue::Reconnected));
    let played: Vec<f32> = (0..20).flat_map(|_| player.next_samples(FRAME)).collect();
    assert!(played.iter().any(|sample| sample.abs() > 0.01));
    assert!(!player.is_playing(CallCue::Reconnected));
    assert!(player.next_samples(FRAME).iter().all(|sample| *sample == 0.0));
  }

  #[test]
  fn someone_else_reconnecting_plays_once_and_never_over_the_own_loop() {
    let mut player = CuePlayer::new(StatusCues::All);
    player.on_event(&CallEngineEvent::ParticipantReconnecting(device(2)));
    assert!(player.is_playing(CallCue::OtherReconnecting));
    for _ in 0..30 {
      player.next_samples(FRAME);
    }
    assert!(!player.is_playing(CallCue::OtherReconnecting));
    player.on_event(&CallEngineEvent::Reconnecting);
    player.on_event(&CallEngineEvent::ParticipantReconnecting(device(3)));
    assert!(player.is_playing(CallCue::Reconnecting));
  }

  #[test]
  fn setting_limits_or_silences_the_cues() {
    let mut own_only = CuePlayer::new(StatusCues::OwnOnly);
    own_only.on_event(&CallEngineEvent::ParticipantReconnecting(device(2)));
    assert!(!own_only.is_playing(CallCue::OtherReconnecting));
    own_only.on_event(&CallEngineEvent::Reconnecting);
    assert!(own_only.is_playing(CallCue::Reconnecting));
    // Turned off mid-loop: silent at once.
    own_only.set_setting(StatusCues::Off);
    assert!(own_only.next_samples(FRAME).iter().all(|sample| *sample == 0.0));
    own_only.play(CallCue::ConnectionLost);
    assert!(!own_only.is_playing(CallCue::ConnectionLost));
  }

  /// Issue #216: a new recorder plays the cue once, even with the status sounds off; one that
  /// was already recording doesn't play it again.
  #[test]
  fn a_new_recorder_plays_the_recording_cue_whatever_the_setting() {
    let mut player = CuePlayer::new(StatusCues::Off);
    let recorders = |ids: &[i64]| {
      CallEngineEvent::RecordersChanged(
        ids
          .iter()
          .map(|id| crate::call_recording_notice::Recorder {
            device_id: device(*id),
            maybe_user_id: None,
            is_verified: true,
            has_left: false,
            take: 1,
            asks_consent: false,
            is_requesting: false,
            maybe_own_answer: None,
            allowed: Vec::new(),
          })
          .collect(),
      )
    };
    player.on_event(&recorders(&[2]));
    assert!(player.is_playing(CallCue::RecordingStarted));
    for _ in 0..30 {
      player.next_samples(FRAME);
    }
    assert!(!player.is_playing(CallCue::RecordingStarted));
    player.on_event(&recorders(&[2]));
    assert!(
      !player.is_playing(CallCue::RecordingStarted),
      "still the same recorder"
    );
    player.on_event(&recorders(&[]));
    player.on_event(&recorders(&[2, 3]));
    assert!(player.is_playing(CallCue::RecordingStarted));
  }

  /// Issue #997: the hang-up tone plays once (no loop) and follows the status sounds setting.
  #[test]
  fn the_hang_up_tone_plays_once_unless_the_sounds_are_off() {
    let mut player = CuePlayer::new(StatusCues::OwnOnly);
    player.play(CallCue::HungUp);
    assert!(player.is_playing(CallCue::HungUp));
    let length = synthesize(CallCue::HungUp).len();
    // One frame past the end: the player notices the end when asked for more.
    let played: Vec<f32> = (0..=length.div_ceil(FRAME))
      .flat_map(|_| player.next_samples(FRAME))
      .collect();
    assert!(played.iter().any(|sample| sample.abs() > 0.01));
    assert!(!player.is_playing(CallCue::HungUp));
    assert!(player.next_samples(FRAME).iter().all(|sample| *sample == 0.0));

    let mut off = CuePlayer::new(StatusCues::Off);
    off.play(CallCue::HungUp);
    assert!(!off.is_playing(CallCue::HungUp));
  }

  fn device(raw: i64) -> DeviceId {
    DeviceId::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
