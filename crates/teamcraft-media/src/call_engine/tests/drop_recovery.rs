//! #1889: a voice and camera taken down by a collapse of the uplink come back with the link,
//! also while the own microphone talks without a pause.

use std::collections::VecDeque;

use super::*;
use crate::voice_steps::VoiceStep;

const FAST_BPS: u32 = 5_000_000;
/// Below what the full voice takes on the wire: it is lost on the way.
const COLLAPSED_BPS: u32 = 24_000;

/// An uplink with a deep buffer collapses: the voice waits in its queue for seconds before
/// anything is lost. The camera stops and the SFU hears it within a second, by the voice that
/// goes unreported (#1889), not after the buffer overflowed.
#[test]
fn a_collapse_into_a_deep_buffer_is_seen_within_a_second() {
  let start = Instant::now();
  let (mut alice, _bob) = secured_pair(start);
  alice.maybe_probe_bytes = Some(15_000);
  publish_camera(&mut alice, start);
  alice.apply_uplink_probe(fast_link(), start);
  let mut link = ShapedUplink::new(FAST_BPS, start);
  link.max_queue = Duration::from_secs(3);
  let at = link.run(&mut alice, start, Duration::from_secs(10), &frame());
  assert!(!alice.is_video_held_for_voice);
  assert!(!alice.is_uplink_hurt_told);

  // A third of what the voice takes on the wire: the queue grows by two seconds a second.
  link.rate_bps = 20_000;
  let held_at = link
    .run_until(&mut alice, at, Duration::from_secs(5), &frame(), |engine| {
      engine.is_video_held_for_voice
    })
    .expect("the camera was never held");
  let after = held_at.saturating_duration_since(at);
  assert!(after <= Duration::from_secs(1), "held after {after:?}");
  assert!(alice.is_uplink_hurt_told, "and the SFU heard it");
  // A collapse, not a burst: the camera stops at once, its lowest layer too, and the voice
  // goes to its thinnest step in one go. The queue drains at what the link carries less what
  // is still sent.
  for stream in alice.own_tracks.keys() {
    assert!(
      !alice.uplink_layers.allows(*stream, 0),
      "the camera's lowest layer goes on"
    );
  }
  assert_eq!(alice.voice_steps.step(), VoiceStep::Thinnest);
}

/// A measurement at the join (or in the lobby) said the uplink is fast; it collapses for
/// 20 s and comes back. The voice steps up and the camera returns within seconds of the link,
/// while the own microphone talks on.
#[test]
fn a_collapse_on_a_fast_uplink_recovers_within_seconds() {
  let start = Instant::now();
  let (mut alice, _bob) = secured_pair(start);
  alice.maybe_probe_bytes = Some(15_000);
  publish_camera(&mut alice, start);
  alice.apply_uplink_probe(fast_link(), start);
  let mut link = ShapedUplink::new(FAST_BPS, start);
  let at = link.run(&mut alice, start, Duration::from_secs(10), &frame());
  assert_eq!(alice.voice_steps.step(), VoiceStep::Full);

  link.rate_bps = COLLAPSED_BPS;
  let at = link.run(&mut alice, at, Duration::from_secs(20), &frame());
  assert_ne!(
    alice.voice_steps.step(),
    VoiceStep::Full,
    "the collapse took the voice down"
  );
  assert!(alice.is_video_held_for_voice, "and held the camera");

  // The voice guard holds the voice hurt for 3 s after its last loss (#1871); the probes
  // start after that.
  link.rate_bps = FAST_BPS;
  let back = at;
  let camera = link
    .run_until(&mut alice, at, Duration::from_secs(30), &frame(), |engine| {
      !engine.is_video_held_for_voice
    })
    .expect("the camera came back");
  let after = camera.saturating_duration_since(back);
  assert!(after <= Duration::from_secs(6), "the camera back after {after:?}");
  let voice = link
    .run_until(&mut alice, camera, Duration::from_secs(30), &frame(), |engine| {
      engine.voice_steps.step() == VoiceStep::Full
    })
    .expect("the full voice came back");
  let after = voice.saturating_duration_since(back);
  assert!(
    after <= Duration::from_secs(8),
    "the full voice back after {after:?}"
  );
}

/// The lobby measured the uplink thin; then the link turned fast (a congested link that
/// cleared, Wi-Fi without a reported network change). A microphone that talks without a
/// pause climbs back with the small probes a long talk gets.
#[test]
fn a_link_measured_thin_that_turns_fast_recovers_while_talking() {
  let start = Instant::now();
  let (mut alice, _bob) = secured_pair(start);
  alice.maybe_probe_bytes = Some(15_000);
  publish_camera(&mut alice, start);
  alice.apply_uplink_probe(thin_link(), start);
  assert_eq!(alice.voice_steps.step(), VoiceStep::Thinnest);
  let mut link = ShapedUplink::new(FAST_BPS, start);
  let recovered = link.run_until(&mut alice, start, Duration::from_secs(60), &frame(), |engine| {
    engine.voice_steps.step() == VoiceStep::Full && !engine.is_video_held_for_voice
  });
  // The first small cluster comes after 20 s of talk; each that gets through lets the next
  // follow 2 s later.
  let after = recovered
    .expect("voice and camera came back")
    .saturating_duration_since(start);
  assert!(after <= Duration::from_secs(32), "back after {after:?}");
}

/// An uplink of `rate_bps` behind a FIFO queue that holds at most 200 ms, 20 ms away: what
/// the engine sends arrives or is lost as on such a link, and the SFU's feedback reports it
/// every 100 ms.
struct ShapedUplink {
  rate_bps: u32,
  origin: Instant,
  free_at: Instant,
  /// Sent and not yet reported: the arrival, `None` when lost.
  in_flight: VecDeque<(u16, Option<Instant>)>,
  signal_seq: u64,
  /// What the link's buffer holds before it drops, in time at its rate.
  max_queue: Duration,
}

impl ShapedUplink {
  const BASE_DELAY: Duration = Duration::from_millis(20);
  const MAX_QUEUE: Duration = Duration::from_millis(200);

  fn new(rate_bps: u32, origin: Instant) -> Self {
    Self {
      rate_bps,
      origin,
      free_at: origin,
      in_flight: VecDeque::new(),
      signal_seq: 7,
      max_queue: Self::MAX_QUEUE,
    }
  }

  /// Talks with `frame` every 20 ms for `length` from `from`; returns when it ended.
  fn run(
    &mut self,
    engine: &mut CallEngine,
    from: Instant,
    length: Duration,
    frame: &EncodedAudioFrame,
  ) -> Instant {
    self.run_until(engine, from, length, frame, |_| false);
    from + length
  }

  /// As [`Self::run`], until `is_done`: when it was.
  fn run_until(
    &mut self,
    engine: &mut CallEngine,
    from: Instant,
    length: Duration,
    frame: &EncodedAudioFrame,
    is_done: impl Fn(&CallEngine) -> bool,
  ) -> Option<Instant> {
    let mut at = from;
    let mut tick = 0u32;
    while at < from + length {
      engine.send_audio(frame, at);
      if tick.is_multiple_of(5) {
        engine.on_timer(at);
        if let Some(feedback) = self.feedback(at) {
          engine
            .handle_signal(
              event(self.signal_seq, CallEvent::TransportFeedback { feedback }),
              at,
            )
            .unwrap();
          self.signal_seq += 1;
        }
      }
      self.send(&drain(engine), at);
      if is_done(engine) {
        return Some(at);
      }
      at += Duration::from_millis(20);
      tick += 1;
    }
    None
  }

  fn send(&mut self, outputs: &[EngineOutput], now: Instant) {
    for output in outputs {
      let EngineOutput::Datagram(bytes) = output else {
        continue;
      };
      let Some(seq) = MediaDatagram::parse(bytes)
        .ok()
        .and_then(|datagram| datagram.header.maybe_transport_seq)
      else {
        continue;
      };
      let start = self.free_at.max(now);
      let maybe_arrival = (start.saturating_duration_since(now) <= self.max_queue).then(|| {
        // Wire size with IPv6, UDP and QUIC.
        let wire_bits = (bytes.len() as u64 + 60) * 8;
        self.free_at = start + Duration::from_micros(wire_bits * 1_000_000 / u64::from(self.rate_bps));
        self.free_at + Self::BASE_DELAY
      });
      self.in_flight.push_back((seq.0, maybe_arrival));
    }
  }

  /// The SFU's feedback at `now`: every datagram up to the first still on the way.
  fn feedback(&mut self, now: Instant) -> Option<TransportFeedback> {
    let base_seq = self.in_flight.front()?.0;
    let mut arrivals_us = Vec::new();
    while let Some((_, maybe_arrival)) = self.in_flight.front() {
      if maybe_arrival.is_some_and(|arrival| arrival > now) {
        break;
      }
      let arrival_us = maybe_arrival
        .map(|arrival| u64::try_from(arrival.saturating_duration_since(self.origin).as_micros()).unwrap());
      arrivals_us.push(arrival_us);
      self.in_flight.pop_front();
    }
    (!arrivals_us.is_empty()).then_some(TransportFeedback {
      base_seq,
      arrivals_us,
    })
  }
}

fn publish_camera(engine: &mut CallEngine, now: Instant) {
  ask_for(engine, &video_track(50, 1, 3));
  engine
    .handle_signal(
      event(
        6,
        CallEvent::VideoPublished {
          track: video_track(50, 1, 3),
        },
      ),
      now,
    )
    .unwrap();
  drain(engine);
}

fn fast_link() -> LinkMeasurement {
  LinkMeasurement {
    capacity_bps: FAST_BPS,
    after_burst_bps: FAST_BPS,
    loss_percent: 0,
  }
}
