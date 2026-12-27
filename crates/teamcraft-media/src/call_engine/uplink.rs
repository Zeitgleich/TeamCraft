//! What the uplink carries: its estimate and the probes that measure it, and holding the own video
//! back for the voice.

use std::time::Duration;

use teamcraft_proto::{CallClientMessage, TransportFeedback};
use tracing::{debug, info};
use web_time::Instant;

use super::{
  CallEngine, CallEngineEvent, EngineOutput, PROBE_IN_SPEECH_AFTER, ProbeVoice, ScreenAudioState,
  THIN_ESTIMATE_SUSTAINED, loss_percent, own_track_views,
};
use crate::datagram::padding_datagram;
use crate::join_probe::{JoinProbe, JoinProbeConfig, LinkMeasurement};
use crate::link_probe::PriorUplink;
use crate::rate_probe::{ProbeOutcome, RateProbeConfig};
use crate::uplink_layers::probe_demand_bps;
use crate::voice_steps::VoiceStep;

/// Voice still lost this long after the own video was held for it steps down too (#1893): what
/// the uplink had queued before the hold has drained by then. A sudden drop from 5 Mbit/s to
/// 500 kbit/s lost voice for a moment only, and stepping it down then kept the camera back for no
/// reason.
const VIDEO_YIELDED_AFTER: Duration = Duration::from_secs(2);

/// Voice waits unreported this long after an own frame the uplink has to queue, and still arrives
/// (#1889): a slide change's picture of up to a second of its bitrate.
const OWN_BURST_SHADOW: Duration = Duration::from_secs(1);

/// The own voice counts as speaking until this long after its last frame with voice activity: the
/// gaps between words are shorter, a pause is longer (#1893).
const SPEECH_HANGOVER: Duration = Duration::from_millis(400);

/// After a small cluster next to a long talk got through, the next may follow this soon (#1889):
/// a link measured thin that turned fast climbs back step by step within half a minute, not one
/// step every [`PROBE_IN_SPEECH_AFTER`].
const PROBE_IN_SPEECH_AFTER_CARRIED: Duration = Duration::from_secs(2);

impl CallEngine {
  /// New uplink feedback: the estimate decides which own video layers fit next to the audio, the
  /// loss how much forward error correction the audio carries.
  pub(super) fn on_uplink_feedback(&mut self, feedback: &TransportFeedback, now: Instant) {
    let was_over = self.is_uplink_probe_over();
    if let Some(measurement) = self
      .maybe_uplink_probe
      .as_mut()
      .and_then(|probe| probe.on_feedback(feedback))
    {
      self.apply_uplink_probe(measurement, now);
    }
    self.note_uplink_probe_lost(was_over, now);
    let mut bps = self.uplink.on_feedback(feedback, now, self.uplink_feedback_epoch);
    let mut maybe_carried_bps = None;
    // A cluster next to the own speech is no proof for the voice's step (#1893): on a 64 kbit/s
    // link one at the start of a turn showed 80 kbit/s carried. It is for held video, whose
    // proof is room next to the voice.
    let mut is_voice_proof = true;
    if let Some(outcome) =
      self
        .uplink_rate_probe
        .on_feedback(&self.cluster_config(), feedback, &mut self.uplink, now)
    {
      bps = self.uplink.estimate_bps();
      self.has_last_probe_carried = matches!(outcome, ProbeOutcome::Carried { .. });
      if let ProbeOutcome::Carried { target_bps } = outcome {
        maybe_carried_bps = Some(target_bps);
        is_voice_proof = self.probe_voice != ProbeVoice::NextToSpeech;
      }
      debug!(
        ?outcome,
        probe_voice = ?self.probe_voice,
        estimate_bps = bps,
        "uplink probed while layers are held back"
      );
    }
    if let Some(capacity_bps) = self.maybe_uplink_capacity_bps {
      bps = capacity_bps;
      // The fallback's pacer measures what the upload drains: as good as a probe.
      maybe_carried_bps = Some(capacity_bps);
    } else if self.maybe_probe_bytes.is_none() {
      // An SFU that takes no padding: nothing probes, the estimate is all there is.
      maybe_carried_bps = Some(bps);
    }
    self.note_estimate(now);
    self.uplink_voice.on_feedback(feedback, now);
    self.follow_voice_steps(bps, maybe_carried_bps.filter(|_| is_voice_proof), now);
    let is_hurt = self.is_uplink_voice_hurt(now);
    self.follow_video_proof(is_hurt, maybe_carried_bps);
    if self.follow_uplink_hold(is_hurt, now) {
      // The own voice is being lost (an uplink that collapsed), or thin: the video stops at once,
      // before the estimate came down, and comes back as after any cut (#1871). A transport that
      // measures its uplink (the WebSocket fallback's pacer) loses nothing on the way.
      bps = 0;
    }
    self.apply_uplink_layers(bps, now);
    let loss_percent = loss_percent(self.uplink.loss_ratio());
    self.event(CallEngineEvent::UplinkEstimate { bps, loss_percent });
  }

  /// The own voice is being lost on the way (#1871), or waits unreported in a queue the uplink
  /// no longer drains (#1889). Not on a transport that measures its uplink (the WebSocket
  /// fallback's pacer): nothing is lost there.
  fn is_uplink_voice_hurt(&self, now: Instant) -> bool {
    self.maybe_uplink_capacity_bps.is_none() && self.uplink_voice.is_hurt(now)
  }

  /// Holds the own video for the voice, or lets it go: while the voice is hurt, thin, or video
  /// waits for a probe's proof. Tells the SFU when the uplink's voice became hurt or recovered,
  /// so it pauses the video to this device meanwhile: the acknowledgements of what it receives
  /// share the collapsed upload (#1889). Returns whether the video is held.
  fn follow_uplink_hold(&mut self, is_hurt: bool, now: Instant) -> bool {
    if is_hurt != self.is_uplink_hurt_told {
      self.is_uplink_hurt_told = is_hurt;
      self.signal(CallClientMessage::UplinkHurt { is_hurt });
    }
    // A voice on its thinnest step: the uplink has no room for video next to it (#1893). And
    // video that took the voice down waits for a probe's proof of room for both: on a 64 kbit/s
    // uplink the camera's lowest layer fits alone, its demand let the estimate grow to megabits
    // while the microphone was muted, and the camera came back at the start of every turn and
    // took the voice with it again.
    let is_held = is_hurt || self.is_voice_starved() || self.is_video_proof_wanted;
    // Voice lost for long or stuck in a queue is a collapsed uplink, not a burst of loss (#1889):
    // the camera stops at once, its lowest layer too, and the voice goes to its thinnest step.
    let is_collapsed = is_hurt && self.uplink_voice.is_lasting();
    self.uplink_layers.set_collapsed(is_collapsed);
    if is_collapsed {
      self.follow_collapse(now);
    }
    if is_held != self.is_video_held_for_voice && (!is_held || !self.own_tracks.is_empty()) {
      self.is_video_held_for_voice = is_held;
      if is_held {
        // What waits of the video would only take the voice's room (#1889), as in the send
        // queue behind it.
        self.uplink_pacer.clear();
      }
      self.maybe_video_held_since = is_held.then_some(now);
      info!(
        is_held,
        is_hurt,
        estimate_bps = self.uplink.estimate_bps(),
        voice_step = ?self.voice_steps.step(),
        "the own video waits for the voice"
      );
      self.tell_video_held();
    }
    is_held
  }

  /// Tells the UI whether the own video waits for the voice: held, or below the floor.
  fn tell_video_held(&mut self) {
    let is_held = self.is_video_held_for_voice || self.is_video_floored;
    if is_held != self.is_video_held_told {
      self.is_video_held_told = is_held;
      self.event(CallEngineEvent::VideoHeldForVoice(is_held));
    }
  }

  /// The uplink collapsed (#1889): the own voice goes to its thinnest step at once. Its
  /// bottleneck's queue drains at what the link carries less what is still sent, and the full
  /// voice's 50 packets a second were half of a collapsed link's 120 kbit/s. Not while muted:
  /// nothing is sent, and the voice comes back as it went.
  fn follow_collapse(&mut self, now: Instant) {
    if self.is_muted {
      return;
    }
    let was_wanted = self.voice_steps.wanted_bps();
    if let Some(encoding) = self.voice_steps.on_collapse(now) {
      info!(
        bitrate_bps = encoding.bitrate_bps,
        frame = ?encoding.frame,
        "the own voice goes to its thinnest step: the uplink collapsed"
      );
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    if self.voice_steps.wanted_bps() != was_wanted {
      self.update_uplink_demand();
    }
  }

  /// Lets the own tracks' layers follow `bps` (zero: none while the video is held).
  pub(super) fn apply_uplink_layers(&mut self, bps: u32, now: Instant) {
    let is_sending_screen_audio = self.screen_audio != ScreenAudioState::Off;
    let tracks = own_track_views(&self.own_tracks, &self.adaptive_tracks);
    let has_changed =
      self
        .uplink_layers
        .on_estimate(bps, &tracks, is_sending_screen_audio, &self.uplink_policy, now);
    if has_changed {
      self.announce_layers(true);
      self.announce_uplink_layers();
    }
    self.note_held_back_layers(now);
    self.follow_video_floor();
  }

  /// Whether the uplink carries none of an own track's layers (#1891): the estimate is below the
  /// audio-only floor, or the video is held. The UI hears it with the hold.
  pub(super) fn follow_video_floor(&mut self) {
    let is_floored = self
      .own_tracks
      .keys()
      .any(|stream| self.uplink_layers.is_paused(*stream));
    if is_floored != self.is_video_floored {
      self.is_video_floored = is_floored;
      info!(
        is_floored,
        estimate_bps = self.uplink.estimate_bps(),
        "the uplink carries no layer of an own track"
      );
    }
    self.tell_video_held();
  }

  /// Voice that waits unreported in the uplink's queue (#1889): checked every tick, not only when
  /// a feedback comes, since a collapsed uplink delivers little to report on. The video stops at
  /// once and the SFU hears it; the feedback that follows takes it on from there. Voice behind
  /// an own burst (a slide change, a keyframe) still arrives and doesn't count.
  pub(super) fn watch_unreported_voice(&mut self, now: Instant) {
    if !self.is_in_call() || self.is_muted {
      return;
    }
    let has_sent_burst = self
      .maybe_burst_sent_at
      .is_some_and(|at| now.saturating_duration_since(at) < OWN_BURST_SHADOW);
    self.uplink_voice.on_timer(has_sent_burst, now);
    let is_hurt = self.is_uplink_voice_hurt(now);
    if !is_hurt || self.is_uplink_hurt_told {
      return;
    }
    self.follow_video_proof(true, None);
    if self.follow_uplink_hold(true, now) {
      self.apply_uplink_layers(0, now);
    }
  }

  /// Steps the own voice down on a thin uplink and back up once it has room (#1893). Lost voice
  /// steps it down by itself only while there is no own video: otherwise the video stops first
  /// (#1871), and the estimate tells whether the voice has to give way too.
  ///
  /// A step up needs proof: a probe that carried the next step's bound (`maybe_carried_bps`).
  /// Nothing moves while the microphone is muted: nothing is sent, the estimate grows without
  /// showing anything, and the voice comes back as it went.
  pub(super) fn follow_voice_steps(
    &mut self,
    estimate_bps: u32,
    maybe_carried_bps: Option<u32>,
    now: Instant,
  ) {
    if self.is_muted {
      return;
    }
    // With own video, it yields first; voice still lost once the video has been held for a
    // while (what was queued before has drained) steps down too. Not on a transport that
    // measures its uplink (the fallback's pacer): nothing is lost there.
    // Lost after the video yielded: found lost later than that, not still within the guard's
    // hold of what was lost while the uplink drained what it had queued.
    let is_lost_since_yield = match (self.maybe_video_held_since, self.uplink_voice.last_hurt_at()) {
      (Some(since), Some(hurt_at)) => hurt_at >= since + VIDEO_YIELDED_AFTER,
      _ => false,
    };
    let is_voice_hurt = self.maybe_uplink_capacity_bps.is_none()
      && (self.own_tracks.is_empty() || is_lost_since_yield)
      && self.uplink_voice.is_hurt(now);
    let was_wanted = self.voice_steps.wanted_bps();
    // On QUIC the estimate is no reason to step down by itself: after a sudden drop it stays cut
    // while only the voice flows (an application-limited sender's estimate grows slowly), and a
    // link of 500 kbit/s lost its camera to a voice stepped down for nothing. Voice lost on the
    // way is the reason there. The fallback's pacer measures what the upload drains: its rate is.
    let down_by_bps = if self.maybe_uplink_capacity_bps.is_some() {
      estimate_bps
    } else {
      u32::MAX
    };
    let maybe_down = self.voice_steps.on_estimate(down_by_bps, is_voice_hurt, now);
    let maybe_up = maybe_carried_bps
      .filter(|_| !self.uplink_voice.is_hurt(now))
      .and_then(|carried_bps| self.voice_steps.on_carried(carried_bps, now));
    if maybe_up.is_some() && self.voice_steps.step() == VoiceStep::Full {
      // A cluster proved room for the full voice: what the measurement before showed is past
      // (#1889), and the uplink probes as any other again.
      self.is_uplink_measured_thin = false;
    }
    if let Some(encoding) = maybe_up.or(maybe_down) {
      // A rare change of what the call sounds like: worth a line in a bug report's log.
      info!(
        estimate_bps,
        ?maybe_carried_bps,
        is_voice_hurt,
        bitrate_bps = encoding.bitrate_bps,
        frame = ?encoding.frame,
        "the own voice changes its encoding"
      );
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    if self.voice_steps.wanted_bps() != was_wanted {
      self.update_uplink_demand();
    }
  }

  /// Starts probing the uplink (#1762, `crate::join_probe`) where the SFU takes the padding: at
  /// the join, after a rejoin and on another path. The first train goes out at once; nothing
  /// waits for the result.
  pub(super) fn start_uplink_probe(&mut self, now: Instant) {
    self.maybe_uplink_measurement = None;
    self.is_uplink_measured_thin = false;
    self.forget_thin_estimate();
    self.maybe_uplink_probe = self
      .maybe_probe_bytes
      .and_then(|bytes| JoinProbeConfig::default().within_bytes(usize::try_from(bytes).unwrap_or(usize::MAX)))
      .map(|config| JoinProbe::new(config, now));
    self.run_uplink_probe(now);
  }

  /// Sends the uplink probe's train that is due, and gives up trains whose feedback didn't come.
  pub(super) fn run_uplink_probe(&mut self, now: Instant) {
    let was_over = self.is_uplink_probe_over();
    let Some(probe) = self.maybe_uplink_probe.as_mut() else {
      return;
    };
    if let Some(measurement) = probe.on_timer(now) {
      self.apply_uplink_probe(measurement, now);
      return;
    }
    self.note_uplink_probe_lost(was_over, now);
    let Some(probe) = self.maybe_uplink_probe.as_mut() else {
      return;
    };
    let Some(sizes) = probe.due_train(now) else {
      return;
    };
    let mut maybe_first = None;
    for bytes in &sizes {
      let seq = self.uplink.on_send_probe(*bytes, now);
      maybe_first.get_or_insert(seq);
      self
        .outputs
        .push_back(EngineOutput::Datagram(padding_datagram(*bytes, seq)));
    }
    if let (Some(first), Some(probe)) = (maybe_first, self.maybe_uplink_probe.as_mut()) {
      probe.sent(first, &sizes, now);
    }
  }

  /// Pads the uplink while own layers are held back for it (#1792, `crate::rate_probe`): a cluster
  /// that gets through lifts the estimate, and the layers follow with the next feedback. Only
  /// where the SFU takes padding, and not while the probe at the start runs.
  pub(super) fn run_uplink_rate_probe(&mut self, now: Instant) {
    let is_join_probe_running = self
      .maybe_uplink_probe
      .as_ref()
      .is_some_and(|probe| !probe.is_over());
    if self.maybe_probe_bytes.is_none() || is_join_probe_running || !self.is_in_call() {
      return;
    }
    // While the own voice is being lost (#1871), padding would only take more of the link the
    // voice is short of: the layers it holds back for the voice don't come back that way. A
    // camera on a limited link otherwise stayed held for as long as the probes lost the voice.
    if self.uplink_voice.is_hurt(now) {
      return;
    }
    let is_sending_screen_audio = self.screen_audio != ScreenAudioState::Off;
    let tracks = own_track_views(&self.own_tracks, &self.adaptive_tracks);
    let maybe_video_bps = self
      .uplink_layers
      .is_holding_back(&tracks)
      .then(|| probe_demand_bps(&tracks, is_sending_screen_audio, &self.uplink_policy));
    // A voice on its thinnest step probes for its next step only (#1893): padding for held-back
    // video kept a 64 kbit/s uplink full. Above it, held-back video probes as well.
    let maybe_wanted_bps = if self.is_voice_starved() && self.is_uplink_thin() {
      self.voice_steps.wanted_bps()
    } else if self.is_video_proof_wanted {
      Some(self.video_proof_bps()).max(self.voice_steps.wanted_bps())
    } else {
      maybe_video_bps.max(self.voice_steps.wanted_bps())
    };
    // A thin voice wants a cluster's proof before it steps up, whatever the estimate says.
    self.uplink_rate_probe.set_proof_wanted(
      (self.voice_steps.wanted_bps().is_some() || self.is_video_proof_wanted)
        && self.maybe_probe_bytes.is_some(),
    );
    // Held video on an uplink of more than the thin voice's room proves the rate it needs in one
    // cluster (#2417), not stepped up from the voice alone.
    self
      .uplink_rate_probe
      .set_estimate_trusted(self.is_video_proof_wanted && !self.is_uplink_thin());
    let was_running = self.uplink_rate_probe.is_running();
    // Only on a thin uplink: on 500 kbit/s a cluster next to the voice costs it nothing, and a
    // presenter who talked on kept voice and camera down after a drop.
    let is_speaking = self.is_speaking(now) && self.is_uplink_thin();
    if was_running {
      if is_speaking && self.probe_voice == ProbeVoice::InPause {
        self.probe_voice = ProbeVoice::NextToSpeech;
      }
    } else if is_speaking {
      // Held-back video probes next to speech, as it always did; a voice below its full step
      // waits for a pause.
      self.probe_voice = if self.voice_steps.wanted_bps().is_none() {
        ProbeVoice::NextToSpeech
      } else if self.is_long_speech_probe_due(now) {
        ProbeVoice::LongSpeech
      } else {
        return;
      };
    } else {
      self.probe_voice = ProbeVoice::InPause;
    }
    let config = self.cluster_config();
    let datagrams = self
      .uplink_rate_probe
      .on_timer(&config, &mut self.uplink, maybe_wanted_bps, now);
    if !was_running && self.uplink_rate_probe.is_running() {
      self.maybe_probe_started_at = Some(now);
    }
    if !datagrams.is_empty() {
      self.maybe_padding_sent_at = Some(now);
    }
    self
      .outputs
      .extend(datagrams.into_iter().map(EngineOutput::Datagram));
  }

  /// How the running (or next) cluster probes: the small one next to a long talk, or as
  /// [`Self::uplink_probe_config`] says. Its feedback is judged with the same: a small cluster has
  /// two trains, and judged as one of three it never finished, nor lifted the estimate (#1889).
  fn cluster_config(&self) -> RateProbeConfig {
    if self.probe_voice == ProbeVoice::LongSpeech {
      RateProbeConfig::small(self.uplink_probe_config())
    } else {
      self.uplink_probe_config()
    }
  }

  /// How the uplink is probed: rarely while the voice is on its thinnest step or video waits for
  /// proof (#1893), on a thin uplink. On a faster one a voice stepped down by a drop probes as
  /// often as ever: a presenter whose uplink fell to 500 kbit/s otherwise waited 5 s and more for
  /// the camera to come back.
  fn uplink_probe_config(&self) -> RateProbeConfig {
    if (self.is_voice_starved() || self.is_video_proof_wanted) && self.is_uplink_thin() {
      RateProbeConfig::for_voice()
    } else {
      RateProbeConfig::default()
    }
  }

  /// Video held because the voice was lost comes back only on a probe that carried the voice and
  /// the lowest layers of the own tracks (#1893), where something probes: an SFU that takes
  /// padding, not the fallback (its pacer measures what the upload drains). Not after a burst of
  /// loss that didn't last (#2191): a link that loses at random has the room, and its losses made
  /// the probe fall short again and again.
  fn follow_video_proof(&mut self, is_hurt: bool, maybe_carried_bps: Option<u32>) {
    let can_probe = self.maybe_probe_bytes.is_some() && self.maybe_uplink_capacity_bps.is_none();
    let is_proof_due = is_hurt && self.uplink_voice.is_lasting();
    if is_proof_due && can_probe && !self.own_tracks.is_empty() && !self.is_video_proof_wanted {
      self.is_video_proof_wanted = true;
      self.update_uplink_demand();
    }
    if !self.is_video_proof_wanted {
      return;
    }
    let is_proven = maybe_carried_bps.is_some_and(|carried_bps| carried_bps >= self.video_proof_bps());
    if is_proven || !can_probe || self.own_tracks.is_empty() {
      self.is_video_proof_wanted = false;
      self.update_uplink_demand();
    }
  }

  /// What the uplink has to carry for held video to come back: the voice's reserve and the least
  /// the lowest layer of each own track is sent at, with the margin a layer needs to come back.
  fn video_proof_bps(&self) -> u32 {
    let lowest: f64 = self
      .own_tracks
      .values()
      .filter_map(|track| track.layers.iter().min_by_key(|info| info.layer))
      .map(|info| f64::from(info.max_bitrate_bps) * self.uplink_policy.camera_bitrate_shares[0])
      .sum();
    // Saturating float-to-int conversion is intended.
    ((f64::from(self.uplink_policy.audio_reserve_bps) + lowest) * self.uplink_policy.upgrade_margin) as u32
  }

  /// Whether the own voice is on its thinnest step (#1893): the uplink is too thin for even the
  /// lowest video layer next to it, and the voice keeps it to itself.
  pub(super) fn is_voice_starved(&self) -> bool {
    self.voice_steps.step() == VoiceStep::Thinnest
  }

  /// The uplink probe's result: the estimate starts from it, and the layers follow with the next
  /// feedback.
  pub(super) fn apply_uplink_probe(&mut self, measurement: LinkMeasurement, now: Instant) {
    let bps = self.uplink.apply_probe(measurement.capacity_bps);
    debug!(
      capacity_bps = measurement.capacity_bps,
      loss_percent = measurement.loss_percent,
      estimate_bps = bps,
      "uplink probed"
    );
    self.maybe_uplink_measurement = Some(measurement);
    // The voice starts on its thin step; the measurement puts it where the link carries it
    // (#1893): full a second or so into a call on a good link, thinnest on 64 kbit/s. What the
    // link carries after a token bucket's burst: the voice flows for minutes, not a burst.
    let was_wanted = self.voice_steps.wanted_bps();
    let maybe_encoding = self.voice_steps.on_measured(measurement.after_burst_bps, now);
    self.is_uplink_measured_thin = self.voice_steps.step() == VoiceStep::Thinnest;
    // Once a call: worth a line in a bug report's log.
    info!(
      capacity_bps = measurement.capacity_bps,
      after_burst_bps = measurement.after_burst_bps,
      loss_percent = measurement.loss_percent,
      voice_step = ?self.voice_steps.step(),
      "the uplink was measured at the join"
    );
    if let Some(encoding) = maybe_encoding {
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    if self.voice_steps.wanted_bps() != was_wanted {
      self.update_uplink_demand();
    }
  }

  fn is_uplink_probe_over(&self) -> bool {
    self.maybe_uplink_probe.as_ref().is_some_and(JoinProbe::is_over)
  }

  /// The probe at the join just ended without a result because the link lost its padding: the
  /// uplink is thin (#1893), and the voice goes to its thinnest step (which holds the camera)
  /// before the first words, instead of losing them on the thin step next to the camera.
  fn note_uplink_probe_lost(&mut self, was_over: bool, now: Instant) {
    let is_lost = self
      .maybe_uplink_probe
      .as_ref()
      .is_some_and(JoinProbe::is_lost_on_the_way);
    let is_unmeasured = self
      .maybe_uplink_probe
      .as_ref()
      .is_some_and(|probe| probe.is_over() && probe.result().is_none());
    if was_over || !is_unmeasured {
      return;
    }
    // Once a call: worth a line in a bug report's log.
    info!(is_lost, "the uplink's probe at the join measured nothing");
    if is_lost {
      self.apply_uplink_lost(now);
    }
  }

  /// The uplink lost the probe's padding: it is thin, and the voice goes to its thinnest step.
  fn apply_uplink_lost(&mut self, now: Instant) {
    let was_wanted = self.voice_steps.wanted_bps();
    self.is_uplink_measured_thin = true;
    if let Some(encoding) = self.voice_steps.on_measured(0, now) {
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    if self.voice_steps.wanted_bps() != was_wanted {
      self.update_uplink_demand();
    }
  }

  /// The first join takes a fresh measurement from before it (#1959) instead of probing: the voice,
  /// the estimate and the downlink start where the link is from the first word. `false` without
  /// one, where the SFU takes no padding (the fallback measures on its own), or when it said
  /// nothing of the uplink: the join probes as before. A rejoin or another path probes afresh.
  pub(super) fn take_prior_link(&mut self, now: Instant) -> bool {
    let Some(prior) = self.maybe_prior_link.take() else {
      return false;
    };
    let is_usable = self.maybe_probe_bytes.is_some()
      && self.maybe_uplink_capacity_bps.is_none()
      && prior.is_fresh(now)
      && prior.uplink != PriorUplink::Unknown;
    if !is_usable {
      return false;
    }
    self.maybe_uplink_probe = None;
    self.is_uplink_measured_thin = false;
    self.forget_thin_estimate();
    info!(
      age_ms =
        u64::try_from(now.saturating_duration_since(prior.measured_at).as_millis()).unwrap_or(u64::MAX),
      "the call starts from the link's measurement before the join"
    );
    match prior.uplink {
      PriorUplink::Measured(measurement) => self.apply_uplink_probe(measurement, now),
      PriorUplink::Lost => self.apply_uplink_lost(now),
      PriorUplink::Unknown => {},
    }
    self.maybe_downlink_measurement = prior.maybe_downlink;
    true
  }

  /// Notes whether a frame of the own microphone carried speech (#1893).
  pub(super) fn note_speech(&mut self, has_voice_activity: bool, now: Instant) {
    if !has_voice_activity {
      return;
    }
    if !self.is_speaking(now) {
      self.maybe_speaking_since = Some(now);
    }
    self.maybe_spoke_at = Some(now);
  }

  /// Whether the own microphone speaks now: unmuted, with voice activity within the hangover.
  fn is_speaking(&self, now: Instant) -> bool {
    !self.is_muted
      && self
        .maybe_spoke_at
        .is_some_and(|spoke_at| now.saturating_duration_since(spoke_at) < SPEECH_HANGOVER)
  }

  /// Whether the uplink is too thin for the full voice: the join's probe showed it, or the estimate
  /// is below the thin step's bound. There a cluster next to the own speech costs it (#1893).
  pub(super) fn is_uplink_thin(&self) -> bool {
    self.is_uplink_measured_thin || self.is_estimate_thin_sustained
  }

  /// Follows how long the estimate stays below the thin step's bound (#1889).
  fn note_estimate(&mut self, now: Instant) {
    if self.uplink.estimate_bps() < self.uplink_policy.voice.thin_below_bps {
      let since = *self.maybe_estimate_thin_since.get_or_insert(now);
      self.is_estimate_thin_sustained = now.saturating_duration_since(since) >= THIN_ESTIMATE_SUSTAINED;
    } else {
      self.forget_thin_estimate();
    }
  }

  fn forget_thin_estimate(&mut self) {
    self.maybe_estimate_thin_since = None;
    self.is_estimate_thin_sustained = false;
  }

  /// Whether a talk without a pause has gone on so long that a small cluster may run next to it:
  /// it began [`PROBE_IN_SPEECH_AFTER`] ago, and so did the last cluster, or
  /// [`PROBE_IN_SPEECH_AFTER_CARRIED`] when that one got through (#1889).
  fn is_long_speech_probe_due(&self, now: Instant) -> bool {
    let is_ago = |maybe_at: Option<Instant>, wait: Duration| {
      maybe_at.is_none_or(|at| now.saturating_duration_since(at) >= wait)
    };
    let probe_wait = if self.has_last_probe_carried {
      PROBE_IN_SPEECH_AFTER_CARRIED
    } else {
      PROBE_IN_SPEECH_AFTER
    };
    self.maybe_speaking_since.is_some()
      && is_ago(self.maybe_speaking_since, PROBE_IN_SPEECH_AFTER)
      && is_ago(self.maybe_probe_started_at, probe_wait)
  }
}
