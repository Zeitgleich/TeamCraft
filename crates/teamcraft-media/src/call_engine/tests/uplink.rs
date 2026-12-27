use super::*;

/// #1891: the instance's floor from `joined` replaces the defaults; an SFU from before
/// leaves them.
#[test]
fn the_sfus_uplink_floor_is_applied_at_the_join() {
  let now = Instant::now();
  let older = engine_joined(1, now);
  assert_eq!(older.uplink_policy, UplinkPolicy::default());
  let mut alice = engine(1, now);
  alice.join("t".into());
  let CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    ..
  } = joined(1, &[])
  else {
    unreachable!()
  };
  let floor = UplinkFloor {
    audio_reserve_bps: 64_000,
    camera_pause_hold_ms: 2_000,
  };
  let with_floor = CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    maybe_switch_secret: None,
    maybe_screen_share_taken_over: None,
    maybe_retransmit_window_ms: None,
    maybe_probe_bytes: None,
    maybe_uplink_floor: Some(floor),
  };
  alice.handle_signal(event(1, with_floor), now).unwrap();
  assert_eq!(alice.uplink_policy.audio_reserve_bps, 64_000);
  assert_eq!(alice.uplink_policy.camera_pause_hold, Duration::from_secs(2));
  assert_eq!(alice.uplink_policy.floor(), floor);
}

/// #1891: an estimate below the voice's reserve plus the camera's lowest layer stops the
/// camera, and the UI says the video waits for the voice, as when the voice is
/// lost; once the camera goes out again, it doesn't. The voice itself isn't hurt.
#[test]
fn a_camera_below_the_floor_shows_the_voice_note() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  let own = video_track(50, 1, 3);
  ask_for(&mut alice, &own);
  alice
    .handle_signal(event(6, CallEvent::VideoPublished { track: own }), now)
    .unwrap();
  drain(&mut alice);
  let policy = alice.uplink_policy;
  let lowest_bps = layers(1)[0].max_bitrate_bps;
  // Below the lowest layer at its least share next to the voice.
  let thin_bps = policy.audio_reserve_bps + lowest_bps / 4;
  // A camera that adapts its bitrate rides out the cut for the hold (`uplink_layers`' tests);
  // this one is sent whole or not at all.
  alice.apply_uplink_layers(thin_bps, now);
  let later = now + policy.camera_pause_hold + Duration::from_millis(100);
  alice.apply_uplink_layers(thin_bps, later);
  assert!(alice.uplink_layers.is_paused(StreamId(50)));
  assert!(!alice.is_video_held_for_voice, "the voice isn't hurt");
  assert!(
    drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::VideoHeldForVoice(true))),
    "the note shows"
  );
  let mut is_back = false;
  for step in 1..=600u32 {
    alice.apply_uplink_layers(10_000_000, later + Duration::from_millis(100) * step);
    if drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::VideoHeldForVoice(false))) {
      is_back = true;
      break;
    }
  }
  assert!(is_back, "the note goes once the camera is back");
  assert!(!alice.uplink_layers.is_paused(StreamId(50)));
}

/// #1871: an uplink that collapsed loses the own voice; the camera stops with the first
/// feedback that shows it, not once the estimate came down, and stays off for the hold.
#[test]
fn lost_own_voice_stops_the_camera_at_once() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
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
  drain(&mut alice);
  // Half a second of voice, a third of it lost on the way.
  for _ in 0..25 {
    alice.send_audio(&frame(), now);
  }
  drain(&mut alice);
  let feedback = TransportFeedback {
    base_seq: 0,
    arrivals_us: (0..25u64).map(|i| (i % 3 != 0).then_some(i * 20_000)).collect(),
  };
  let at = now + Duration::from_millis(500);
  alice
    .handle_signal(event(7, CallEvent::TransportFeedback { feedback }), at)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::LayersNeeded {
      stream_id: MediaStreamId(50),
      layers: Vec::new(),
    })),
    "{outputs:?}"
  );
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::UplinkEstimate {
      bps: 0,
      loss_percent: loss_percent(alice.uplink.loss_ratio()),
    })),
    "{outputs:?}"
  );
  // The UI is told why the camera stopped (#1891), once.
  let held = outputs
    .iter()
    .filter(|output| {
      matches!(
        output,
        EngineOutput::Event(CallEngineEvent::VideoHeldForVoice(true))
      )
    })
    .count();
  assert_eq!(held, 1, "{outputs:?}");
  // And when the hold is over and the voice is full again (#1893: after a collapse a probe
  // shows the room for it), with the next feedback that shows no loss.
  let later = at + Duration::from_secs(6);
  // What a probe that carried does: the estimate rises to it, and the voice follows.
  alice.uplink.raise_to(5_000_000);
  alice.voice_steps.on_carried(5_000_000, later);
  for index in 0..25u32 {
    alice.send_audio(&frame(), at + Duration::from_millis(20) * index);
  }
  drain(&mut alice);
  let feedback = TransportFeedback {
    base_seq: 25,
    arrivals_us: (0..25u64).map(|i| Some(600_000 + i * 20_000)).collect(),
  };
  alice
    .handle_signal(event(8, CallEvent::TransportFeedback { feedback }), later)
    .unwrap();
  assert!(drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::VideoHeldForVoice(false))));
}

/// #1893: a voice below its full step lets the uplink estimate grow by no demand, own camera
/// or not: the camera's demand let a 64 kbit/s uplink's estimate grow past its lowest layer,
/// and the camera went on next to the voice.
#[test]
fn a_thin_voice_caps_the_uplink_demand() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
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
  let camera_demand = alice.uplink.demand_bps().unwrap();
  assert!(camera_demand > 1_000_000, "{camera_demand}");
  // A voice stepped down on an uplink that isn't thin (a drop to 500 kbit/s) keeps the demand:
  // the camera's layers come back with the estimate.
  alice.maybe_probe_bytes = Some(16_000);
  alice.voice_steps.on_estimate(40_000, true, now);
  alice
    .voice_steps
    .on_estimate(40_000, true, now + Duration::from_secs(2));
  alice.update_uplink_demand();
  assert!(alice.uplink.demand_bps().is_some());
  // Where the SFU takes padding, on an uplink the join showed thin: the voice's probes show
  // when there is room.
  alice.apply_uplink_probe(thin_link(), now + Duration::from_secs(3));
  alice.update_uplink_demand();
  assert_eq!(alice.uplink.demand_bps(), None);
}

/// #1893: a thin voice keeps the own camera back, and the UI hears why: on a 64 kbit/s uplink
/// the camera came back on an estimate grown from the voice alone, at every turn.
#[test]
fn a_thin_voice_holds_the_camera() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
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
  drain(&mut alice);
  alice.voice_steps.on_estimate(40_000, false, now);
  alice
    .voice_steps
    .on_estimate(40_000, false, now + Duration::from_secs(2));
  let feedback = TransportFeedback {
    base_seq: 0,
    arrivals_us: Vec::new(),
  };
  alice
    .handle_signal(event(7, CallEvent::TransportFeedback { feedback }), now)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::VideoHeldForVoice(true))),
    "{outputs:?}"
  );
  assert!(outputs.iter().any(|output| matches!(
    output,
    EngineOutput::Event(CallEngineEvent::UplinkEstimate { bps: 0, .. })
  )));
}

/// #1893: while the microphone is muted the voice's step stays: nothing is sent, and what
/// the estimate does then shows nothing about the voice.
#[test]
fn a_muted_voice_keeps_its_step() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  // On the fallback, where the pacer's rate steps the voice down.
  alice.set_uplink_capacity(Some(40_000));
  alice.set_muted(true);
  drain(&mut alice);
  alice.follow_voice_steps(40_000, None, now);
  // The step a call starts on.
  assert_eq!(alice.voice_steps.step(), crate::voice_steps::VoiceStep::Thin);
  assert!(drain(&mut alice).is_empty());
  alice.set_muted(false);
  alice.follow_voice_steps(40_000, None, now);
  alice.follow_voice_steps(40_000, None, now + Duration::from_secs(2));
  assert_eq!(alice.voice_steps.step(), crate::voice_steps::VoiceStep::Thinnest);
}

/// #1893: the call's voice starts thin; the measurement at the join puts it on the step the
/// uplink carries at once, full on a good link and thinnest on 64 kbit/s, and the UI hears.
#[test]
fn the_join_measurement_sets_the_voice_step() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  drain(&mut alice);
  let good = LinkMeasurement {
    capacity_bps: 2_000_000,
    after_burst_bps: 2_000_000,
    loss_percent: 0,
  };
  alice.apply_uplink_probe(good, now);
  assert_eq!(alice.voice_steps.step(), crate::voice_steps::VoiceStep::Full);
  let full = UplinkPolicy::default().voice.full;
  assert!(drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::VoiceEncoding(full))));
  let thin = LinkMeasurement {
    // A train's head went through a token bucket at the line rate.
    capacity_bps: 130_000,
    after_burst_bps: 64_000,
    loss_percent: 0,
  };
  alice.apply_uplink_probe(thin, now + Duration::from_secs(1));
  assert_eq!(alice.voice_steps.step(), crate::voice_steps::VoiceStep::Thinnest);
}

/// #1893: a camera published after the join's probe showed a thin uplink leaves the voice on
/// its thinnest step (and so holds the camera); on a link not measured thin it starts over.
#[test]
fn a_camera_after_a_thin_measurement_keeps_the_voice_thinnest() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  let thin = LinkMeasurement {
    capacity_bps: 130_000,
    after_burst_bps: 56_000,
    loss_percent: 50,
  };
  alice.apply_uplink_probe(thin, now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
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
  assert_eq!(alice.voice_steps.step(), crate::voice_steps::VoiceStep::Thinnest);

  let (mut carol, _dave) = secured_pair(now);
  carol.voice_steps.on_estimate(40_000, true, now);
  ask_for(&mut carol, &video_track(50, 1, 3));
  carol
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
  assert_eq!(
    carol.voice_steps.step(),
    crate::voice_steps::VoiceStep::Thin,
    "starts over"
  );
}

/// #1893: on an uplink that isn't thin a voice below its full step probes next to its speech
/// as before: a presenter who talked on after a drop to 500 kbit/s kept voice and camera down.
#[test]
fn a_voice_on_a_fast_uplink_probes_next_to_its_speech() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.maybe_probe_bytes = Some(15_000);
  alice.voice_steps.on_estimate(500_000, true, now);
  drain(&mut alice);
  assert!(!alice.is_uplink_thin());
  let (padding, _) = talk(&mut alice, now, Duration::from_secs(3), &frame());
  assert!(padding > 0);
}

/// #1893: a voice below its full step probes for the next one in a pause of its speech, not
/// next to it: on a 64 kbit/s uplink every cluster next to the voice cost it a second.
#[test]
fn a_thin_voice_probes_in_a_pause_of_its_speech() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.maybe_probe_bytes = Some(15_000);
  alice.apply_uplink_probe(thin_link(), now);
  drain(&mut alice);
  let (padding, at) = talk(&mut alice, now, Duration::from_secs(3), &frame());
  assert_eq!(padding, 0, "none while speaking");
  let (padding, _) = talk(&mut alice, at, Duration::from_secs(2), &silence());
  assert!(padding > 0, "in the pause");
}

/// #1893: someone who talks on without a pause doesn't keep the voice down for good: after a
/// while a small cluster runs next to the speech.
#[test]
fn a_long_talk_gets_a_small_probe() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.maybe_probe_bytes = Some(15_000);
  alice.apply_uplink_probe(thin_link(), now);
  drain(&mut alice);
  let (padding, at) = talk(
    &mut alice,
    now,
    PROBE_IN_SPEECH_AFTER - Duration::from_secs(1),
    &frame(),
  );
  assert_eq!(padding, 0);
  let (padding, _) = talk(&mut alice, at, Duration::from_secs(2), &frame());
  assert!(padding > 0, "after {PROBE_IN_SPEECH_AFTER:?}");
  assert_eq!(alice.probe_voice, ProbeVoice::LongSpeech);
}

/// #1893: a cluster that started in a pause and ran into speech is no proof for the voice.
#[test]
fn a_probe_that_runs_into_speech_is_no_proof_for_the_voice() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.maybe_probe_bytes = Some(15_000);
  alice.apply_uplink_probe(thin_link(), now);
  drain(&mut alice);
  let mut at = now;
  while !alice.uplink_rate_probe.is_running() && at < now + Duration::from_secs(5) {
    let (_, next) = talk(&mut alice, at, Duration::from_millis(100), &silence());
    at = next;
  }
  assert!(alice.uplink_rate_probe.is_running());
  assert_eq!(alice.probe_voice, ProbeVoice::InPause);
  talk(&mut alice, at, Duration::from_millis(100), &frame());
  assert_eq!(alice.probe_voice, ProbeVoice::NextToSpeech);
}

/// #1893: with every other participant playing long packets, a voice lost on the way while
/// there is no own video to stop first steps down to fewer, longer packets at once, and its
/// RTP timestamps move on by each packet's length.
#[test]
fn lost_voice_without_video_steps_down_to_longer_packets() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  // A voice on its full step, as on a good link.
  alice.voice_steps = VoiceSteps::new(crate::voice_steps::VoiceStepConfig {
    start: VoiceStep::Full,
    ..UplinkPolicy::default().voice
  });
  let features = CallEvent::AudioFeatures {
    features: vec![AudioFeature::LongFrames],
  };
  alice.handle_signal(event(6, features), now).unwrap();
  let is_voice_step =
    |output: &EngineOutput| matches!(output, EngineOutput::Event(CallEngineEvent::VoiceEncoding(_)));
  assert!(
    !drain(&mut alice).iter().any(is_voice_step),
    "the full voice is sent in 20 ms packets either way"
  );
  for _ in 0..25 {
    alice.send_audio(&frame(), now);
  }
  drain(&mut alice);
  let feedback = TransportFeedback {
    base_seq: 0,
    arrivals_us: (0..25u64).map(|i| (i % 3 != 0).then_some(i * 20_000)).collect(),
  };
  let at = now + Duration::from_millis(500);
  alice
    .handle_signal(event(7, CallEvent::TransportFeedback { feedback }), at)
    .unwrap();
  let encodings: Vec<VoiceEncoding> = drain(&mut alice)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::VoiceEncoding(encoding)) => Some(encoding),
      _ => None,
    })
    .collect();
  assert_eq!(encodings.len(), 1, "{encodings:?}");
  assert!(
    encodings[0].frame > crate::voice_steps::VoiceFrame::Ms20,
    "{encodings:?}"
  );
  assert!(encodings[0].bitrate_bps < 32_000);

  let before = alice.microphone_rtp.timestamp.0;
  // SILK wideband 40 ms (configuration 10), then a 20 ms packet.
  let long = EncodedAudioFrame {
    opus: vec![10 << 3, 1, 2, 3],
    level: AudioLevel::new(20, true).unwrap(),
  };
  alice.send_audio(&long, at);
  alice.send_audio(&frame(), at);
  assert_eq!(alice.microphone_rtp.timestamp.0.wrapping_sub(before), 1920 + 960);
}

#[test]
fn lossy_uplink_stops_video_before_audio_and_raises_the_loss_for_fec() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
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
  drain(&mut alice);
  // Two seconds of a link that loses every other datagram.
  let mut outputs = Vec::new();
  for round in 0..20u16 {
    let at = now + Duration::from_millis(100 * u64::from(round));
    for _ in 0..10 {
      alice.send_audio(&frame(), at);
    }
    drain(&mut alice);
    let arrivals_us = (0..10u64)
      .map(|i| (i % 2 == 0).then_some(u64::from(round) * 100_000 + i * 2_000))
      .collect();
    let feedback = TransportFeedback {
      base_seq: round * 10,
      arrivals_us,
    };
    alice
      .handle_signal(
        event(7 + u64::from(round), CallEvent::TransportFeedback { feedback }),
        at,
      )
      .unwrap();
    outputs.extend(drain(&mut alice));
  }
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::LayersNeeded {
      stream_id: MediaStreamId(50),
      layers: Vec::new(),
    }))
  );
  let max_loss = outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::UplinkEstimate { loss_percent, .. }) => Some(*loss_percent),
      _ => None,
    })
    .max();
  assert_eq!(max_loss, Some(50));
  // Video is held back, audio still goes out.
  let later = now + Duration::from_secs(3);
  let video = EncodedVideoFrame {
    codec: VideoCodec::H264,
    layer: SimulcastLayer::BASE,
    timestamp: RtpTimestamp(0),
    is_keyframe: true,
    data: vec![1; 100],
  };
  alice.send_video(MediaStreamId(50), &video, later);
  assert!(drain(&mut alice).is_empty());
  alice.send_audio(&frame(), later);
  take_datagram(&mut alice);
}

#[test]
fn the_sfu_hears_which_layers_the_uplink_carries_when_that_changes() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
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
  // A new track is taken as carried whole: nothing to say yet.
  assert!(!drain(&mut alice).iter().any(is_uplink_layers));
  let mut seq = 7;
  let outputs = degrade_uplink(&mut alice, &mut seq, now);
  let announced: Vec<Vec<u8>> = outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::UplinkLayers { stream_id, layers }) => {
        assert_eq!(*stream_id, MediaStreamId(50));
        Some(layers.clone())
      },
      _ => None,
    })
    .collect();
  // Told once per change, down to nothing on this link.
  assert_eq!(announced.last(), Some(&Vec::new()), "{announced:?}");
  let mut deduped = announced.clone();
  deduped.dedup();
  assert_eq!(deduped, announced);
}

/// Issue #939: the SFU forwards the top layer, which the uplink doesn't carry. Its receivers
/// move to the highest layer the uplink carries, so that layer is encoded at once rather than
/// after the SFU asked for it, with nothing sent meanwhile.
#[test]
fn the_highest_layer_carried_stands_in_for_the_one_the_sfu_forwards() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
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
  let needed = CallEvent::LayersNeeded {
    stream_id: MediaStreamId(50),
    layers: vec![2],
  };
  alice.handle_signal(event(7, needed), now).unwrap();
  drain(&mut alice);
  let mut seq = 8;
  let mut outputs = degrade_uplink(&mut alice, &mut seq, now);
  // The uplink recovers: layers come back from the lowest.
  outputs.extend(recover_uplink(&mut alice, &mut seq, now + Duration::from_secs(2)));
  let carried: Vec<Vec<u8>> = outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::UplinkLayers { layers, .. }) => Some(layers.clone()),
      _ => None,
    })
    .collect();
  let encoded: Vec<Vec<u8>> = outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::LayersNeeded { layers, .. }) => Some(layers.clone()),
      _ => None,
    })
    .collect();
  assert!(
    carried
      .iter()
      .any(|layers| layers.contains(&0) && !layers.contains(&2)),
    "{carried:?}"
  );
  // Whatever the uplink carries, its highest layer is encoded; nothing only while it carries
  // nothing.
  let tops: Vec<Vec<u8>> = carried
    .iter()
    .map(|layers| layers.iter().max().map(|top| vec![*top]).unwrap_or_default())
    .collect();
  assert_eq!(encoded, tops, "carried: {carried:?}");
}

/// Issue #1762: a camera whose encoders don't keep up leaves its top layer out. Its receivers
/// move to the next lower one, the SFU hears it as from a limited uplink, and the layer comes
/// back with a keyframe once the encoders keep up again.
#[test]
fn layers_the_encoders_dont_keep_up_with_are_left_out_like_paused_ones() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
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
  let needed = CallEvent::LayersNeeded {
    stream_id: MediaStreamId(50),
    layers: vec![2],
  };
  alice.handle_signal(event(7, needed), now).unwrap();
  drain(&mut alice);
  alice.limit_own_layers(MediaStreamId(50), Some(1));
  let outputs = drain(&mut alice);
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::LayersNeeded {
      stream_id: MediaStreamId(50),
      layers: vec![1],
    }))
  );
  assert!(
    outputs.contains(&EngineOutput::Signal(CallClientMessage::UplinkLayers {
      stream_id: MediaStreamId(50),
      layers: vec![0, 1],
    }))
  );
  // The same limit again says nothing.
  alice.limit_own_layers(MediaStreamId(50), Some(1));
  assert!(drain(&mut alice).is_empty());
  alice.limit_own_layers(MediaStreamId(50), None);
  let outputs = drain(&mut alice);
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::LayersNeeded {
      stream_id: MediaStreamId(50),
      layers: vec![2],
    }))
  );
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::KeyframeRequested {
      stream_id: MediaStreamId(50),
      layer: 2,
    }))
  );
  assert!(
    outputs.contains(&EngineOutput::Signal(CallClientMessage::UplinkLayers {
      stream_id: MediaStreamId(50),
      layers: vec![0, 1, 2],
    }))
  );
}

/// Issue #939: the driver of an adaptive camera hears the bitrate per layer whenever it
/// changes: on the way back up, the top sent layer at a share of its own, the ones below
/// whole. A camera the app encodes itself hears none.
#[test]
fn an_adaptive_camera_hears_its_layer_bitrates() {
  let bitrates_heard = |is_adaptive: bool| {
    let now = Instant::now();
    let (mut alice, _bob) = secured_pair(now);
    let track = video_track(50, 1, 3);
    let publish = if is_adaptive {
      CallEngine::publish_adaptive_video
    } else {
      CallEngine::publish_video
    };
    publish(
      &mut alice,
      VideoPublicationId(50),
      track.kind.clone(),
      track.codec.clone(),
      track.layers.clone(),
    );
    alice
      .handle_signal(event(6, CallEvent::VideoPublished { track }), now)
      .unwrap();
    drain(&mut alice);
    let mut seq = 7;
    let mut outputs = degrade_uplink(&mut alice, &mut seq, now);
    outputs.extend(recover_uplink(&mut alice, &mut seq, now + Duration::from_secs(2)));
    outputs
      .into_iter()
      .filter_map(|output| match output {
        EngineOutput::Event(CallEngineEvent::LayerBitrates { bitrates, .. }) => Some(bitrates),
        _ => None,
      })
      .collect::<Vec<_>>()
  };
  let heard = bitrates_heard(true);
  assert!(
    heard
      .iter()
      .any(|bitrates| bitrates.iter().any(|(layer, bps)| *layer == 1 && *bps < 500_000)),
    "{heard:?}"
  );
  // The top layer is back, at half its bitrate.
  assert_eq!(
    heard.last(),
    Some(&vec![(0, 150_000), (1, 500_000), (2, 750_000)]),
    "{heard:?}"
  );
  assert!(bitrates_heard(false).is_empty());
}

/// #1848: on the browser's WebSocket fallback the uplink is what its pacer measured, whatever
/// the feedback's estimate made of a lossy moment; back on QUIC the feedback decides again.
#[test]
fn a_transport_that_measures_its_uplink_overrides_the_feedback() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.set_uplink_capacity(Some(2_500_000));
  let mut seq = 6;
  let heard = |outputs: Vec<EngineOutput>| {
    outputs
      .iter()
      .rev()
      .find_map(|output| match output {
        EngineOutput::Event(CallEngineEvent::UplinkEstimate { bps, .. }) => Some(*bps),
        _ => None,
      })
      .unwrap()
  };
  assert_eq!(heard(degrade_uplink(&mut alice, &mut seq, now)), 2_500_000);
  alice.set_uplink_capacity(None);
  let later = now + Duration::from_secs(1);
  assert!(heard(degrade_uplink(&mut alice, &mut seq, later)) < 2_500_000);
}

/// Issue #935: a call that sent only sound through a lossy moment left an estimate cut below
/// every camera layer. A camera turned on then starts with every layer and sends, instead of
/// having them all held back (nothing was encoded, and the camera was turned off).
#[test]
fn a_camera_after_a_lossy_moment_of_sound_starts_with_every_layer() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  let mut seq = 6;
  let cut_to = degrade_uplink(&mut alice, &mut seq, now)
    .iter()
    .rev()
    .find_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::UplinkEstimate { bps, .. }) => Some(*bps),
      _ => None,
    })
    .unwrap();
  assert!(cut_to < UplinkPolicy::default().audio_reserve_bps, "{cut_to}");

  let later = now + Duration::from_secs(3);
  ask_for(&mut alice, &video_track(50, 1, 3));
  let published = CallEvent::VideoPublished {
    track: video_track(50, 1, 3),
  };
  alice.handle_signal(event(seq, published), later).unwrap();
  seq += 1;
  drain(&mut alice);
  // The next feedback, without loss, reports sound sent before the camera.
  for _ in 0..10 {
    alice.send_audio(&frame(), later);
  }
  drain(&mut alice);
  let feedback = TransportFeedback {
    base_seq: 200,
    arrivals_us: (0..10u64).map(|i| Some(3_000_000 + i * 2_000)).collect(),
  };
  let at = later + Duration::from_millis(100);
  alice
    .handle_signal(event(seq, CallEvent::TransportFeedback { feedback }), at)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(
    !outputs
      .iter()
      .any(|output| matches!(output, EngineOutput::Event(CallEngineEvent::LayersNeeded { .. }))),
    "{outputs:?}"
  );
  let top_layer = EncodedVideoFrame {
    layer: SimulcastLayer::new(2).unwrap(),
    ..video_frame()
  };
  assert_eq!(
    alice.send_video(MediaStreamId(50), &top_layer, at),
    VideoSendOutcome::Sent
  );
}

#[test]
fn layers_the_sfu_needs_are_narrowed_to_what_the_uplink_carries() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, None, now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  alice
    .handle_signal(
      event(
        3,
        CallEvent::VideoPublished {
          track: video_track(50, 1, 3),
        },
      ),
      now,
    )
    .unwrap();
  drain(&mut alice);
  let needed = CallEvent::LayersNeeded {
    stream_id: MediaStreamId(50),
    layers: vec![0, 1],
  };
  alice.handle_signal(event(4, needed), now).unwrap();
  assert_eq!(
    drain(&mut alice),
    vec![EngineOutput::Event(CallEngineEvent::LayersNeeded {
      stream_id: MediaStreamId(50),
      layers: vec![0, 1],
    })]
  );
  // The same again changes nothing for the driver.
  let needed = CallEvent::LayersNeeded {
    stream_id: MediaStreamId(50),
    layers: vec![0, 1],
  };
  alice.handle_signal(event(5, needed), now).unwrap();
  assert!(drain(&mut alice).is_empty());
}
