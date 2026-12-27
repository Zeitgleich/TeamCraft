//! The probe of the links at the start (#1762).

use super::*;

#[test]
fn the_uplink_is_probed_where_the_sfu_takes_it_and_the_estimate_starts_there() {
  let start = Instant::now();
  let mut engine = engine(1, start);
  engine.join("t".into());
  let mut probing = joined(1, &[]);
  if let CallEvent::Joined {
    maybe_probe_bytes, ..
  } = &mut probing
  {
    *maybe_probe_bytes = Some(15_000);
  }
  engine.handle_signal(event(1, probing), start).unwrap();
  let mut at = start;
  for train in 0..3u64 {
    if train > 0 {
      engine.on_timer(at);
    }
    let seqs = padding_seqs(&drain(&mut engine));
    assert_eq!(seqs.len(), 5, "train {train}");
    // The SFU reports them 4 ms apart: a 2 Mbit/s uplink.
    let feedback = TransportFeedback {
      base_seq: seqs[0],
      arrivals_us: (0..5).map(|index| Some(index * 4000)).collect(),
    };
    engine
      .handle_signal(event(2 + train, CallEvent::TransportFeedback { feedback }), at)
      .unwrap();
    at += Duration::from_millis(150);
  }
  let probe = engine.uplink_measurement().expect("the probe ended");
  assert_eq!(probe.capacity_bps, 2_000_000);
  engine.on_timer(at + Duration::from_secs(1));
  assert!(padding_seqs(&drain(&mut engine)).is_empty(), "no more trains");
  let estimate = engine.uplink_estimate_bps();
  assert!((1_700_000..=2_000_000).contains(&estimate), "{estimate}");
}

/// #1959: a fresh measurement from the lobby starts the call: no probe at the join, the voice
/// on the step it showed, the downlink known. Stale, or from an SFU that takes no padding, it
/// is dropped and the join probes as before.
#[test]
fn a_fresh_measurement_from_before_the_join_replaces_its_probe() {
  let start = Instant::now();
  let measured = |uplink| crate::link_probe::PriorLink {
    uplink,
    maybe_downlink: Some(LinkMeasurement {
      capacity_bps: 3_000_000,
      after_burst_bps: 3_000_000,
      loss_percent: 0,
    }),
    measured_at: start,
    max_age: crate::link_probe::PRIOR_LINK_MAX_AGE,
  };
  let good = crate::link_probe::PriorUplink::Measured(LinkMeasurement {
    capacity_bps: 2_000_000,
    after_burst_bps: 2_000_000,
    loss_percent: 0,
  });

  let mut fresh = probing_engine(start, Some(measured(good)), start + Duration::from_secs(30));
  assert!(
    padding_seqs(&drain(&mut fresh)).is_empty(),
    "no probe at the join"
  );
  assert_eq!(fresh.voice_steps.step(), crate::voice_steps::VoiceStep::Full);
  assert_eq!(fresh.downlink_measurement().unwrap().capacity_bps, 3_000_000);

  let lost = measured(crate::link_probe::PriorUplink::Lost);
  let mut thin = probing_engine(start, Some(lost), start + Duration::from_secs(30));
  assert!(padding_seqs(&drain(&mut thin)).is_empty());
  assert_eq!(thin.voice_steps.step(), crate::voice_steps::VoiceStep::Thinnest);
  assert!(thin.is_uplink_thin());

  let stale_at = start + crate::link_probe::PRIOR_LINK_MAX_AGE + Duration::from_secs(1);
  let mut stale = probing_engine(start, Some(measured(good)), stale_at);
  assert_eq!(padding_seqs(&drain(&mut stale)).len(), 5, "the join probes");
  assert_eq!(stale.voice_steps.step(), crate::voice_steps::VoiceStep::Thin);
}

/// An engine that joins at `at` an SFU taking padding, with `maybe_prior` set before.
fn probing_engine(
  start: Instant,
  maybe_prior: Option<crate::link_probe::PriorLink>,
  at: Instant,
) -> CallEngine {
  let mut engine = engine(1, start);
  if let Some(prior) = maybe_prior {
    engine.set_prior_link(prior);
  }
  engine.join("t".into());
  let mut probing = joined(1, &[]);
  if let CallEvent::Joined {
    maybe_probe_bytes, ..
  } = &mut probing
  {
    *maybe_probe_bytes = Some(15_000);
  }
  engine.handle_signal(event(1, probing), at).unwrap();
  engine
}

#[test]
fn an_sfu_that_takes_no_padding_gets_none() {
  let now = Instant::now();
  let mut engine = engine_joined(1, now);
  engine.on_timer(now + Duration::from_millis(500));
  assert!(padding_seqs(&drain(&mut engine)).is_empty());
  assert_eq!(engine.uplink_measurement(), None);
}

#[test]
fn the_sfus_measurement_of_the_downlink_shows_in_the_stats() {
  let now = Instant::now();
  let mut engine = engine_joined(1, now);
  let measured = CallEvent::DownlinkMeasured {
    capacity_bps: 12_000_000,
    loss_percent: 3,
  };
  engine.handle_signal(event(2, measured), now).unwrap();
  let probe = engine.downlink_measurement().unwrap();
  assert_eq!((probe.capacity_bps, probe.loss_percent), (12_000_000, 3));
}

fn padding_seqs(outputs: &[EngineOutput]) -> Vec<u16> {
  outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Datagram(bytes) => MediaDatagram::parse(bytes).ok(),
      _ => None,
    })
    .filter(|datagram| datagram.header.stream_id == crate::datagram::PADDING_STREAM)
    .filter_map(|datagram| datagram.header.maybe_transport_seq.map(|seq| seq.0))
    .collect()
}
