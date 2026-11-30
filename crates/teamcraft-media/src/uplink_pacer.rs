//! Paces a sender's own video onto its uplink (#2465).
//!
//! An encoder hands over a picture at once, and the transport sends it as fast as its window
//! allows: after a quiet moment, far faster than the path. A still screen's slide or a keyframe of
//! its sharp layer (100–180 kB) then reached a home router's queue in one burst and lost its tail
//! there, on an uplink with room for the share (a 3.3 Mbit/s link with a 250 ms queue holds
//! 104 kB). The repair asked for the tail again, the keyframes asked for after it went into the
//! same full queue, and the voice next to it was lost there too, so the video was held for it
//! (#1871).
//!
//! So the call engine hands its video packets to the transport through this pacer: a token
//! bucket at [`PACING_FACTOR`] times the uplink's estimate, which lets out at most
//! [`MAX_BURST`] of that rate at once (at least [`MIN_BURST_BYTES`]). A slide of 140 kB at an
//! estimate of 3 Mbit/s then leaves over about 190 ms, and the bottleneck's queue grows by less
//! than half of it. A picture that fits the burst (a camera's, a share's typing) goes out at once.
//! Nothing waits longer than [`MAX_PACING_DELAY`]: with more waiting the pacer speeds up so the
//! oldest packet leaves by then, so an estimate that is too low (a share's start) doesn't hold a
//! keyframe back for seconds.
//!
//! The engine numbers a packet for the estimator ([`crate::bwe`]) when it leaves the pacer, not
//! when it was encoded: the estimator measures the path's delay from then, and a packet still
//! waiting here is no gap in the numbers. Voice, the probes' padding and the direct path go
//! unpaced. Pure state: time is passed in.

use std::collections::VecDeque;
use std::time::Duration;

// `std::time` on native; the browser clock on wasm, where `std` has none.
use web_time::Instant;

use crate::datagram::{SimulcastLayer, StreamId};

/// The pacing rate as a multiple of the uplink's estimate: room above it for the estimate's growth
/// and a picture's burst, little enough that a slide of three quarters of a 250 ms queue's worth
/// stays within it (libwebrtc paces at 2.5). Measured in #2465: at 2 the bottleneck dropped
/// nothing in 15 of 16 runs, against 8 of 16 dropping up to 6.4 % unpaced.
pub const PACING_FACTOR: f64 = 2.0;
/// The longest a packet waits here: with more waiting the pacer sends faster. Below the send
/// queue's wait for a frame's start (`SendQueueConfig::max_wait`, 250 ms), so pacing alone never
/// makes a frame stale.
pub const MAX_PACING_DELAY: Duration = Duration::from_millis(200);
/// What goes out at once after a pause, as time at the pacing rate: about one tick of the drivers
/// (20 ms) and some, so a tick lets out a tick's worth.
pub const MAX_BURST: Duration = Duration::from_millis(25);
/// ...but at least this (eight full datagrams): a camera's picture at the estimate a call starts
/// with (300 kbit/s) goes out at once, as unpaced, and it is a tenth of the queue a slide
/// overflowed.
pub const MIN_BURST_BYTES: usize = 10_000;
/// Once the oldest packet waited nearly [`MAX_PACING_DELAY`], what waits goes out over at least
/// this long: within a tick or two.
const MIN_TIME_LEFT: Duration = Duration::from_millis(10);

/// The own video waiting for the uplink (see the module docs).
#[derive(Debug, Default)]
pub struct UplinkPacer {
  queue: VecDeque<PacedPacket>,
  queued_bytes: usize,
  /// Bytes that may go out now; below zero by the packet that took the last of it.
  budget: f64,
  /// When the budget was last filled up; `None` until the first packet.
  maybe_refilled_at: Option<Instant>,
}

/// One RTP packet of an own video track, for the SFU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacedPacket {
  pub stream: StreamId,
  pub layer: SimulcastLayer,
  pub rtp: Vec<u8>,
  queued_at: Instant,
}

impl UplinkPacer {
  /// Queues a packet of `stream`'s `layer` at `now`.
  pub fn push(&mut self, stream: StreamId, layer: SimulcastLayer, rtp: Vec<u8>, now: Instant) {
    self.queued_bytes += rtp.len();
    self.queue.push_back(PacedPacket {
      stream,
      layer,
      rtp,
      queued_at: now,
    });
  }

  /// The next packet that may go out at `now` for an uplink estimated at `estimate_bps`, oldest
  /// first; `None` when nothing waits or the rest has to wait.
  pub fn pop(&mut self, estimate_bps: u32, now: Instant) -> Option<PacedPacket> {
    let oldest = self.queue.front()?;
    let rate = self.rate_bytes_per_second(estimate_bps, oldest.queued_at, now);
    self.refill(rate, now);
    if self.budget <= 0.0 {
      return None;
    }
    let packet = self.queue.pop_front()?;
    self.queued_bytes -= packet.rtp.len();
    self.budget -= packet.rtp.len() as f64;
    Some(packet)
  }

  /// Whether nothing waits.
  pub fn is_empty(&self) -> bool {
    self.queue.is_empty()
  }

  /// Bytes waiting.
  pub fn queued_bytes(&self) -> usize {
    self.queued_bytes
  }

  /// Drops everything waiting (the video held for the voice, a lost connection).
  pub fn clear(&mut self) {
    self.queue.clear();
    self.queued_bytes = 0;
  }

  /// Drops what waits of `stream` (unpublished).
  pub fn drop_stream(&mut self, stream: StreamId) {
    self.queue.retain(|packet| packet.stream != stream);
    self.queued_bytes = self.queue.iter().map(|packet| packet.rtp.len()).sum();
  }

  /// The rate now: [`PACING_FACTOR`] times the estimate, or faster where that is needed for the
  /// oldest packet to leave within [`MAX_PACING_DELAY`].
  fn rate_bytes_per_second(&self, estimate_bps: u32, oldest_at: Instant, now: Instant) -> f64 {
    let paced = f64::from(estimate_bps) / 8.0 * PACING_FACTOR;
    let waited = now.saturating_duration_since(oldest_at);
    let left = MAX_PACING_DELAY.saturating_sub(waited).max(MIN_TIME_LEFT);
    paced.max(self.queued_bytes as f64 / left.as_secs_f64())
  }

  /// Fills the budget for the time since the last refill, up to the burst.
  fn refill(&mut self, rate: f64, now: Instant) {
    let burst = (rate * MAX_BURST.as_secs_f64()).max(MIN_BURST_BYTES as f64);
    let refill = match self.maybe_refilled_at {
      Some(at) => rate * now.saturating_duration_since(at).as_secs_f64(),
      None => burst,
    };
    self.budget = (self.budget + refill).min(burst);
    self.maybe_refilled_at = Some(now);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const PACKET_BYTES: usize = 1_200;
  /// How often the tests let the pacer send: the drivers' frame tick.
  const TICK: Duration = Duration::from_millis(20);

  /// #2465: a slide of 120 packets (144 kB) at an estimate of 3 Mbit/s leaves over about 190 ms
  /// at twice the estimate, never more than a burst in one tick, not all at once.
  #[test]
  fn a_frame_of_many_packets_leaves_over_its_pacing_time() {
    let start = Instant::now();
    let mut pacer = UplinkPacer::default();
    push_frame(&mut pacer, 120, start);
    let sent = run(&mut pacer, 3_000_000, start, 40);
    let per_tick = bytes_per_tick(&sent, start);
    let burst = 3_000_000.0 / 8.0 * PACING_FACTOR * MAX_BURST.as_secs_f64();
    assert!(
      per_tick
        .iter()
        .all(|bytes| (*bytes as f64) <= burst + PACKET_BYTES as f64),
      "bytes per tick {per_tick:?}, a burst is {burst}"
    );
    let took = sent.last().unwrap().0.duration_since(start);
    // 144 kB at 750 kB/s: 192 ms, less the first burst; within the longest delay.
    assert!(
      (Duration::from_millis(140)..=MAX_PACING_DELAY).contains(&took),
      "took {took:?}"
    );
    assert_eq!(sent.len(), 120);
  }

  /// A camera's picture (10 kB) fits the burst: it goes out at once, no later than unpaced.
  #[test]
  fn a_small_frame_goes_out_at_once() {
    let start = Instant::now();
    let mut pacer = UplinkPacer::default();
    push_frame(&mut pacer, 8, start);
    let sent = drain_at(&mut pacer, 3_000_000, start);
    assert_eq!(sent, 8);
    assert!(pacer.is_empty());
  }

  /// A keyframe of 180 kB at the 300 kbit/s a share may start with leaves within the longest
  /// delay, not over the 2.4 s its pace would take.
  #[test]
  fn a_backlog_leaves_within_the_longest_delay() {
    let start = Instant::now();
    let mut pacer = UplinkPacer::default();
    push_frame(&mut pacer, 150, start);
    let sent = run(&mut pacer, 300_000, start, 30);
    assert_eq!(sent.len(), 150);
    let took = sent.last().unwrap().0.duration_since(start);
    assert!(took <= MAX_PACING_DELAY + TICK, "took {took:?}");
  }

  /// Frames that keep coming at the pace's rate leave at it: what waits doesn't grow.
  #[test]
  fn a_steady_stream_at_the_rate_keeps_up() {
    let start = Instant::now();
    let mut pacer = UplinkPacer::default();
    // 30 fps of 25 kB: 6 Mbit/s, the pace of an estimate of 3.
    for frame in 0..60u32 {
      let at = start + Duration::from_micros(33_333) * frame;
      push_frame(&mut pacer, 21, at);
      drain_at(&mut pacer, 3_000_000, at);
      drain_at(&mut pacer, 3_000_000, at + TICK);
    }
    assert!(
      pacer.queued_bytes() <= 30 * PACKET_BYTES,
      "{} bytes wait",
      pacer.queued_bytes()
    );
  }

  /// After a pause the pacer lets out one burst, not the whole pause's worth.
  #[test]
  fn a_pause_saves_up_no_more_than_a_burst() {
    let start = Instant::now();
    let mut pacer = UplinkPacer::default();
    push_frame(&mut pacer, 1, start);
    drain_at(&mut pacer, 3_000_000, start);
    let later = start + Duration::from_secs(5);
    push_frame(&mut pacer, 120, later);
    let at_once = drain_at(&mut pacer, 3_000_000, later);
    let burst = 3_000_000.0 / 8.0 * PACING_FACTOR * MAX_BURST.as_secs_f64();
    assert!(
      (at_once * PACKET_BYTES) as f64 <= burst + PACKET_BYTES as f64,
      "{at_once} packets at once"
    );
  }

  #[test]
  fn clearing_and_dropping_a_stream() {
    let start = Instant::now();
    let mut pacer = UplinkPacer::default();
    let layer = SimulcastLayer::new(0).unwrap();
    pacer.push(StreamId(1), layer, vec![0; 100], start);
    pacer.push(StreamId(2), layer, vec![0; 50], start);
    pacer.drop_stream(StreamId(1));
    assert_eq!(pacer.queued_bytes(), 50);
    pacer.clear();
    assert!(pacer.is_empty());
    assert_eq!(pacer.queued_bytes(), 0);
    assert_eq!(pacer.pop(3_000_000, start), None);
  }

  // Helpers.

  fn push_frame(pacer: &mut UplinkPacer, packets: usize, at: Instant) {
    let layer = SimulcastLayer::new(1).unwrap();
    for _ in 0..packets {
      pacer.push(StreamId(7), layer, vec![0; PACKET_BYTES], at);
    }
  }

  /// Lets out what the pacer allows at `at`; how many packets.
  fn drain_at(pacer: &mut UplinkPacer, estimate_bps: u32, at: Instant) -> usize {
    std::iter::from_fn(|| pacer.pop(estimate_bps, at)).count()
  }

  /// Ticks every [`TICK`] from `start`, `ticks` times: when each packet left.
  fn run(pacer: &mut UplinkPacer, estimate_bps: u32, start: Instant, ticks: u32) -> Vec<(Instant, usize)> {
    let mut sent = Vec::new();
    for tick in 0..ticks {
      let at = start + TICK * tick;
      while let Some(packet) = pacer.pop(estimate_bps, at) {
        sent.push((at, packet.rtp.len()));
      }
    }
    sent
  }

  fn bytes_per_tick(sent: &[(Instant, usize)], start: Instant) -> Vec<usize> {
    let mut per_tick = Vec::new();
    for (at, bytes) in sent {
      let tick = usize::try_from(at.duration_since(start).as_millis() / TICK.as_millis()).unwrap();
      if per_tick.len() <= tick {
        per_tick.resize(tick + 1, 0);
      }
      per_tick[tick] += bytes;
    }
    per_tick
  }
}
