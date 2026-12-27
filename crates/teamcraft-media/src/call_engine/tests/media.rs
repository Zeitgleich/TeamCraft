use super::*;

#[test]
fn two_engines_exchange_encrypted_audio() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  alice.send_audio(&frame(), now);
  let datagram = take_datagram(&mut alice);
  // The payload on the wire is not the Opus frame.
  assert!(
    !datagram
      .windows(frame().opus.len())
      .any(|window| window == frame().opus)
  );
  bob.handle_datagram(&datagram, now);
  let received = drain(&mut bob)
    .into_iter()
    .find_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::AudioFrame { sender, opus, .. }) => Some((sender, opus)),
      _ => None,
    })
    .unwrap();
  assert_eq!(received, (device(1), frame().opus));
  assert_eq!(
    alice.verification_code(device(2)),
    bob.verification_code(device(1))
  );
}

#[test]
fn screen_audio_announcements_cannot_relabel_or_cut_off_audio() {
  let now = Instant::now();
  let (_alice, mut bob) = secured_pair(now);
  for (seq, device_id, stream) in [
    // Alice's microphone stream: taking it over would cut her off.
    (4, device(1), 1),
    // A device that is not in the call.
    (5, device(9), 41),
  ] {
    let track = ScreenAudioTrack {
      device_id,
      stream_id: MediaStreamId(stream),
    };
    bob
      .handle_signal(event(seq, CallEvent::ScreenAudioPublished { track }), now)
      .unwrap();
  }
  let first = ScreenAudioTrack {
    device_id: device(1),
    stream_id: MediaStreamId(40),
  };
  let second = ScreenAudioTrack {
    device_id: device(1),
    stream_id: MediaStreamId(42),
  };
  bob
    .handle_signal(event(6, CallEvent::ScreenAudioPublished { track: first }), now)
    .unwrap();
  bob
    .handle_signal(event(7, CallEvent::ScreenAudioPublished { track: second }), now)
    .unwrap();
  let shared = drain(&mut bob)
    .into_iter()
    .filter(|output| {
      matches!(
        output,
        EngineOutput::Event(CallEngineEvent::ScreenAudioChanged { .. })
      )
    })
    .count();
  assert_eq!(shared, 1, "only the first consistent announcement counts");
  assert_eq!(
    bob.audio_streams.get(&StreamId(1)),
    Some(&(device(1), AudioOrigin::Microphone))
  );
}

#[test]
fn screen_audio_has_its_own_stream_and_ignores_the_microphone_mute() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  alice.publish_screen_audio();
  alice.send_screen_audio(&frame(), now);
  let requested = drain(&mut alice);
  assert!(requested.contains(&EngineOutput::Signal(CallClientMessage::PublishScreenAudio)));
  assert!(
    !requested
      .iter()
      .any(|output| matches!(output, EngineOutput::Datagram(_))),
    "nothing is sent before the SFU assigned a stream"
  );

  let track = ScreenAudioTrack {
    device_id: device(1),
    stream_id: MediaStreamId(40),
  };
  alice
    .handle_signal(event(6, CallEvent::ScreenAudioPublished { track }), now)
    .unwrap();
  bob
    .handle_signal(event(4, CallEvent::ScreenAudioPublished { track }), now)
    .unwrap();
  let shared = CallEngineEvent::ScreenAudioChanged {
    device_id: device(1),
    is_shared: true,
  };
  assert!(drain(&mut alice).contains(&EngineOutput::Event(shared.clone())));
  assert!(drain(&mut bob).contains(&EngineOutput::Event(shared)));

  alice.set_muted(true);
  alice.send_screen_audio(&frame(), now);
  bob.handle_datagram(&take_datagram(&mut alice), now);
  let origin = drain(&mut bob).into_iter().find_map(|output| match output {
    EngineOutput::Event(CallEngineEvent::AudioFrame { sender, origin, .. }) => Some((sender, origin)),
    _ => None,
  });
  assert_eq!(origin, Some((device(1), AudioOrigin::Screen)));

  alice.unpublish_screen_audio();
  assert!(
    drain(&mut alice).contains(&EngineOutput::Signal(CallClientMessage::UnpublishScreenAudio {
      stream_id: MediaStreamId(40)
    }))
  );
  alice.send_screen_audio(&frame(), now);
  assert!(drain(&mut alice).is_empty(), "nothing is sent after unpublishing");
  bob
    .handle_signal(
      event(
        5,
        CallEvent::ScreenAudioUnpublished {
          stream_id: MediaStreamId(40),
        },
      ),
      now,
    )
    .unwrap();
  assert!(
    drain(&mut bob).contains(&EngineOutput::Event(CallEngineEvent::ScreenAudioChanged {
      device_id: device(1),
      is_shared: false,
    }))
  );
}

#[test]
fn screen_audio_stopped_before_the_answer_is_withdrawn() {
  let now = Instant::now();
  let (mut alice, _) = secured_pair(now);
  alice.publish_screen_audio();
  alice.unpublish_screen_audio();
  drain(&mut alice);
  let track = ScreenAudioTrack {
    device_id: device(1),
    stream_id: MediaStreamId(40),
  };
  alice
    .handle_signal(event(6, CallEvent::ScreenAudioPublished { track }), now)
    .unwrap();
  assert_eq!(
    drain(&mut alice),
    vec![EngineOutput::Signal(CallClientMessage::UnpublishScreenAudio {
      stream_id: MediaStreamId(40)
    })]
  );
  alice.send_screen_audio(&frame(), now);
  assert!(drain(&mut alice).is_empty());
}

#[test]
fn muted_engine_sends_nothing_and_deafened_engine_drops_audio() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  alice.set_muted(true);
  alice.send_audio(&frame(), now);
  assert!(
    drain(&mut alice)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Datagram(_)))
  );
  alice.set_muted(false);
  alice.send_audio(&frame(), now);
  let datagram = take_datagram(&mut alice);
  bob.set_deafened(true);
  drain(&mut bob);
  bob.handle_datagram(&datagram, now);
  assert!(drain(&mut bob).is_empty());
}

#[test]
fn audio_before_the_group_is_ready_is_dropped() {
  let now = Instant::now();
  let mut engine = engine(1, now);
  engine.join("t".into());
  engine.handle_signal(event(1, joined(1, &[])), now).unwrap();
  engine.send_audio(&frame(), now);
  assert!(
    drain(&mut engine)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Datagram(_)))
  );
}

/// The SFU starts the group over (#1555): the external sender again drops the established
/// session, keys included, and a fresh one with a new signature key answers.
#[test]
fn the_external_sender_again_starts_a_fresh_session() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  let old_key = alice.maybe_dave.as_ref().unwrap().signature_public_key().to_vec();
  let gateway = DaveExternalSender::new().unwrap();
  let package = Base64Bytes::new(gateway.package().unwrap());

  alice
    .handle_signal(event(6, CallEvent::DaveExternalSender { package }), now)
    .unwrap();

  assert!(!alice.is_secured());
  let (key_package, maybe_binding) = key_package_of(&mut alice);
  assert!(!key_package.is_empty() && maybe_binding.is_some());
  let new_key = alice.maybe_dave.as_ref().unwrap().signature_public_key();
  assert_ne!(new_key, old_key.as_slice());
  alice.send_audio(&frame(), now);
  assert!(
    drain(&mut alice)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Datagram(_))),
    "nothing leaves with the old key"
  );
}

/// The SFU refuses this device (#1555): the UI hears it once, with the time to wait.
#[test]
fn a_refusal_is_reported_once() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[2], &gateway, None, now);
  drain(&mut alice);

  for seq in 3..=4 {
    alice
      .handle_signal(
        event(
          seq,
          CallEvent::DaveRefused {
            retry_after_secs: 300,
          },
        ),
        now,
      )
      .unwrap();
  }

  assert_eq!(encryption_failures(&mut alice), vec![Duration::from_secs(300)]);
  alice.on_timer(now + Duration::from_secs(120));
  assert!(encryption_failures(&mut alice).is_empty());
}

/// Without a word from the SFU, a key package that brings no secured media while others are
/// in the call is a failure after the safety net's time; alone in a call it is not.
#[test]
fn no_secured_media_in_time_is_a_failure() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[2], &gateway, None, now);
  let mut lonely = joined_engine(3, &[], &gateway, None, now);
  drain(&mut alice);
  drain(&mut lonely);

  for engine in [&mut alice, &mut lonely] {
    engine.on_timer(now);
    engine.on_timer(now + ENCRYPTION_SETUP_TIMEOUT - Duration::from_millis(1));
  }
  assert!(encryption_failures(&mut alice).is_empty());
  for engine in [&mut alice, &mut lonely] {
    engine.on_timer(now + ENCRYPTION_SETUP_TIMEOUT);
    engine.on_timer(now + ENCRYPTION_SETUP_TIMEOUT * 2);
  }

  assert_eq!(encryption_failures(&mut alice), vec![Duration::ZERO]);
  assert!(encryption_failures(&mut lonely).is_empty());
}

/// A secured call never reports a failure.
#[test]
fn a_secured_call_reports_no_failure() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.on_timer(now);
  alice.on_timer(now + ENCRYPTION_SETUP_TIMEOUT * 2);
  assert!(encryption_failures(&mut alice).is_empty());
}

fn encryption_failures(engine: &mut CallEngine) -> Vec<Duration> {
  drain(engine)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::EncryptionFailed { retry_after }) => Some(retry_after),
      _ => None,
    })
    .collect()
}

/// #1733: a web client's share goes out in AV1 where every viewer decodes it. Its frames
/// reach the viewer whole, with the sequence header the decoder starts from.
#[test]
fn an_av1_share_reaches_the_viewer_whole() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  let track = av1_share(&mut alice, &mut bob, now);
  // A temporal delimiter, a sequence header and a frame OBU, as WebCodecs' encoder gives it.
  let mut unit = vec![0x12, 0x00, 0x0a, 0x04, 0, 1, 2, 3, 0x32, 0xac, 0x02];
  unit.extend((0..300u32).map(|value| (value % 251) as u8));
  let frame = EncodedVideoFrame {
    codec: VideoCodec::Av1,
    layer: SimulcastLayer::BASE,
    timestamp: RtpTimestamp(3000),
    is_keyframe: true,
    data: unit.clone(),
  };
  assert_eq!(
    alice.send_video(track.stream_id, &frame, now),
    VideoSendOutcome::Sent
  );
  let frames = deliver_video(&mut alice, &mut bob, now);
  assert_eq!(frames.len(), 1);
  assert_eq!(frames[0].codec, VideoCodec::Av1);
  assert_eq!(frames[0].data, unit);
}

/// #1733: the web client said H.264 for every frame, also its AV1 share's. DAVE then kept
/// nothing of them, and viewers decoded empty frames. A frame that isn't in its track's codec
/// never leaves.
#[test]
fn a_frame_in_another_codec_than_its_track_is_not_sent() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  let track = av1_share(&mut alice, &mut bob, now);
  let frame = EncodedVideoFrame {
    codec: VideoCodec::H264,
    data: vec![0x12, 0x00, 0x32, 0x03, 1, 2, 3],
    ..video_frame()
  };
  assert_eq!(
    alice.send_video(track.stream_id, &frame, now),
    VideoSendOutcome::WrongCodec
  );
  assert!(deliver_video(&mut alice, &mut bob, now).is_empty());
}

/// #1733: a share with an H.264 base and AV1 above it. Each layer's frames go out in the
/// layer's codec, are told apart by it at the viewer, and a frame in another codec than its
/// layer never leaves.
#[test]
fn each_layer_of_a_mixed_share_goes_out_in_its_codec() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  let mut layers = layers(2);
  layers[1].maybe_codec = Some(VideoCodec::Av1);
  let track = VideoTrack {
    stream_id: MediaStreamId(50),
    device_id: device(1),
    kind: VideoTrackKind::Screen,
    codec: VideoCodec::H264,
    layers: layers.clone(),
    maybe_publication_id: None,
  };
  alice.publish_video(
    VideoPublicationId(0),
    VideoTrackKind::Screen,
    VideoCodec::H264,
    layers,
  );
  let published = CallEvent::VideoPublished { track: track.clone() };
  alice.handle_signal(event(6, published.clone()), now).unwrap();
  bob.handle_signal(event(4, published), now).unwrap();
  drain(&mut alice);
  drain(&mut bob);
  let av1_top = EncodedVideoFrame {
    codec: VideoCodec::Av1,
    layer: SimulcastLayer::new(1).unwrap(),
    timestamp: RtpTimestamp(3000),
    is_keyframe: true,
    data: vec![0x12, 0x00, 0x32, 0x03, 1, 2, 3],
  };
  assert_eq!(
    alice.send_video(track.stream_id, &av1_top, now),
    VideoSendOutcome::Sent
  );
  let frames = deliver_video(&mut alice, &mut bob, now);
  assert_eq!(frames.len(), 1);
  assert_eq!(frames[0].codec, VideoCodec::Av1);
  let h264_top = EncodedVideoFrame {
    codec: VideoCodec::H264,
    ..av1_top.clone()
  };
  assert_eq!(
    alice.send_video(track.stream_id, &h264_top, now),
    VideoSendOutcome::WrongCodec
  );
  let h264_base = EncodedVideoFrame {
    layer: SimulcastLayer::BASE,
    ..h264_top
  };
  assert_eq!(
    alice.send_video(track.stream_id, &h264_base, now),
    VideoSendOutcome::Sent
  );
  let frames = deliver_video(&mut alice, &mut bob, now);
  assert_eq!(frames.len(), 1);
  assert_eq!(frames[0].codec, VideoCodec::H264);
}

/// Alice publishes a screen share in AV1 on stream 50, and Bob sees it.
fn av1_share(alice: &mut CallEngine, bob: &mut CallEngine, now: Instant) -> VideoTrack {
  let track = VideoTrack {
    stream_id: MediaStreamId(50),
    device_id: device(1),
    kind: VideoTrackKind::Screen,
    codec: VideoCodec::Av1,
    layers: Vec::new(),
    maybe_publication_id: None,
  };
  alice.publish_video(
    VideoPublicationId(0),
    VideoTrackKind::Screen,
    VideoCodec::Av1,
    Vec::new(),
  );
  let published = CallEvent::VideoPublished { track: track.clone() };
  alice.handle_signal(event(6, published.clone()), now).unwrap();
  bob.handle_signal(event(4, published), now).unwrap();
  drain(alice);
  drain(bob);
  track
}

/// Hands Alice's datagrams to Bob; the video frames he received.
fn deliver_video(alice: &mut CallEngine, bob: &mut CallEngine, now: Instant) -> Vec<ReceivedVideoFrame> {
  for output in drain(alice) {
    if let EngineOutput::Datagram(bytes) = output {
      bob.handle_datagram(&bytes, now);
    }
  }
  drain(bob)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::VideoFrame(frame)) => Some(frame),
      _ => None,
    })
    .collect()
}

#[test]
fn screen_share_frames_arrive_encrypted_and_whole() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  let track = VideoTrack {
    stream_id: MediaStreamId(50),
    device_id: device(1),
    kind: VideoTrackKind::Screen,
    codec: VideoCodec::Vp9,
    layers: Vec::new(),
    maybe_publication_id: None,
  };
  alice.publish_video(
    VideoPublicationId(0),
    VideoTrackKind::Screen,
    VideoCodec::Vp9,
    Vec::new(),
  );
  assert!(matches!(
    alice.poll_output(),
    Some(EngineOutput::Signal(CallClientMessage::PublishVideo { .. }))
  ));
  let published = CallEvent::VideoPublished { track: track.clone() };
  alice.handle_signal(event(6, published.clone()), now).unwrap();
  bob.handle_signal(event(4, published), now).unwrap();
  drain(&mut alice);
  assert_eq!(
    drain(&mut bob),
    vec![EngineOutput::Event(CallEngineEvent::VideoPublished(track))]
  );

  let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
  let frame = EncodedVideoFrame {
    codec: VideoCodec::Vp9,
    layer: SimulcastLayer::BASE,
    timestamp: RtpTimestamp(3000),
    is_keyframe: true,
    data: data.clone(),
  };
  alice.send_video(MediaStreamId(50), &frame, now);
  let datagrams: Vec<Vec<u8>> = drain(&mut alice)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Datagram(bytes) => Some(bytes),
      _ => None,
    })
    .collect();
  assert!(datagrams.len() >= 5, "5000 bytes need several datagrams");
  assert!(
    datagrams
      .iter()
      .all(|datagram| datagram.len() <= MAX_DATAGRAM_BYTES)
  );
  for datagram in datagrams.iter().rev() {
    bob.handle_datagram(datagram, now);
  }
  let frames: Vec<ReceivedVideoFrame> = drain(&mut bob)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::VideoFrame(frame)) => Some(frame),
      _ => None,
    })
    .collect();
  assert_eq!(frames.len(), 1);
  assert_eq!(frames[0].data, data);
  assert!(frames[0].is_keyframe);
  assert_eq!(frames[0].sender, device(1));
}

/// #1805 review: the sender's word on its capture counts only from frames that decrypted and
/// went to the decoder in order, once per change. A frame that doesn't decrypt, or an old
/// packet sent again, changes nothing.
#[test]
fn a_stalled_capture_is_taken_only_from_decrypted_frames_in_order() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  let track = VideoTrack {
    stream_id: MediaStreamId(50),
    device_id: device(1),
    kind: VideoTrackKind::Screen,
    codec: VideoCodec::Vp9,
    layers: Vec::new(),
    maybe_publication_id: None,
  };
  alice.publish_video(
    VideoPublicationId(0),
    VideoTrackKind::Screen,
    VideoCodec::Vp9,
    Vec::new(),
  );
  let published = CallEvent::VideoPublished { track };
  alice.handle_signal(event(6, published.clone()), now).unwrap();
  bob.handle_signal(event(4, published), now).unwrap();
  drain(&mut alice);
  drain(&mut bob);
  let mut timestamp = 0;
  let mut send = |alice: &mut CallEngine, is_keyframe: bool| {
    timestamp += 3000;
    let frame = EncodedVideoFrame {
      codec: VideoCodec::Vp9,
      layer: SimulcastLayer::BASE,
      timestamp: RtpTimestamp(timestamp),
      is_keyframe,
      data: (0..300u32).map(|value| (value % 251) as u8).collect(),
    };
    assert_eq!(
      alice.send_video(MediaStreamId(50), &frame, now),
      VideoSendOutcome::Sent
    );
    drain(alice)
      .into_iter()
      .filter_map(|output| match output {
        EngineOutput::Datagram(bytes) => Some(bytes),
        _ => None,
      })
      .collect::<Vec<_>>()
  };
  let stalls = |bob: &mut CallEngine, datagrams: &[Vec<u8>]| -> Vec<bool> {
    for datagram in datagrams {
      bob.handle_datagram(datagram, now);
    }
    drain(bob)
      .into_iter()
      .filter_map(|output| match output {
        EngineOutput::Event(CallEngineEvent::RemoteCaptureStalled { is_stalled, .. }) => Some(is_stalled),
        _ => None,
      })
      .collect()
  };

  alice.set_own_capture_stalled(&VideoTrackKind::Screen, true);
  let first = send(&mut alice, true);
  assert_eq!(stalls(&mut bob, &first), vec![true]);
  let repeat = send(&mut alice, false);
  assert_eq!(
    stalls(&mut bob, &repeat),
    Vec::<bool>::new(),
    "no change, no event"
  );

  alice.set_own_capture_stalled(&VideoTrackKind::Screen, false);
  let mut forged = send(&mut alice, false);
  let datagram = forged.last_mut().unwrap();
  let middle = datagram.len() - 40;
  datagram[middle] ^= 0xFF;
  assert_eq!(stalls(&mut bob, &forged), Vec::<bool>::new(), "didn't decrypt");

  let recovered = send(&mut alice, true);
  assert_eq!(stalls(&mut bob, &recovered), vec![false]);
  assert_eq!(stalls(&mut bob, &first), Vec::<bool>::new(), "sent again");
  assert_eq!(stalls(&mut bob, &repeat), Vec::<bool>::new(), "sent again");
}

/// Stats for nerds (#938): both sides count what went out and came in, per track and layer.
#[cfg(feature = "call-view")]
#[test]
fn video_stats_count_what_each_side_sent_and_received() {
  use teamcraft_client_api::video_stats::VideoTrackStats;

  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  let track = video_track(60, 1, 2);
  ask_for(&mut alice, &track);
  let published = CallEvent::VideoPublished { track: track.clone() };
  alice.handle_signal(event(6, published.clone()), now).unwrap();
  bob.handle_signal(event(4, published), now).unwrap();
  bob.subscribe_video(track.stream_id, Some(1));
  drain(&mut alice);
  drain(&mut bob);

  for timestamp in [0, 3000] {
    let frame = EncodedVideoFrame {
      timestamp: RtpTimestamp(timestamp),
      ..video_frame()
    };
    alice.send_video(track.stream_id, &frame, now);
  }
  let datagrams: Vec<Vec<u8>> = drain(&mut alice)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Datagram(bytes) => Some(bytes),
      _ => None,
    })
    .collect();
  for datagram in &datagrams {
    bob.handle_datagram(datagram, now + Duration::from_millis(5));
  }

  let sent_report = alice.video_stats(1_000);
  assert_eq!(sent_report.at_ms, 1_000);
  assert!(sent_report.maybe_uplink.is_some());
  let sent = sent_report.sent(&VideoTrackKind::Camera).expect("the own camera");
  assert_eq!(sent.stream_id, track.stream_id);
  assert_eq!(sent.packets, 2);
  let layers: Vec<(u8, u64, bool)> = sent
    .layers
    .iter()
    .map(|layer| (layer.layer, layer.pictures, layer.is_target))
    .collect();
  assert_eq!(layers, [(0, 2, true), (1, 0, true)]);
  assert_eq!(sent.layers[1].size.width, 640);
  assert!(matches!(
    sent_report.tracks.as_slice(),
    [VideoTrackStats::Sent(_)]
  ));

  let received_report = bob.video_stats(1_000);
  let received = received_report.received(track.stream_id).expect("alice's camera");
  assert_eq!(
    (received.packets, received.frames, received.packets_lost),
    (2, 2, 0)
  );
  assert_eq!(received.bytes, sent.bytes);
  assert_eq!(received.maybe_layer, Some(0));
  assert_eq!(received.maybe_max_layer, Some(1));
  assert_eq!(received.layers.len(), 2);
  assert!(received.maybe_jitter_ms.is_some());
}

/// #2465: a slide of 120 kB leaves over the pacer's time, a tick's worth at a time, not as
/// one burst; each datagram is numbered for the estimator as it leaves (no gap, in order),
/// and the voice sent meanwhile goes out at once.
#[test]
fn a_slide_leaves_paced_and_numbered_as_it_leaves() {
  use crate::uplink_pacer::MAX_PACING_DELAY;

  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  let track = VideoTrack {
    stream_id: MediaStreamId(50),
    device_id: device(1),
    kind: VideoTrackKind::Screen,
    codec: VideoCodec::Vp9,
    layers: Vec::new(),
    maybe_publication_id: None,
  };
  alice.publish_video(
    VideoPublicationId(0),
    VideoTrackKind::Screen,
    VideoCodec::Vp9,
    Vec::new(),
  );
  let published = CallEvent::VideoPublished { track: track.clone() };
  alice.handle_signal(event(6, published), now).unwrap();
  // The voice first: whatever it decides about the video (held for it or not) is decided
  // before the slide.
  alice.send_audio(&frame(), now);
  drain(&mut alice);
  let slide = EncodedVideoFrame {
    codec: VideoCodec::Vp9,
    layer: SimulcastLayer::BASE,
    timestamp: RtpTimestamp(3000),
    is_keyframe: true,
    data: (0..120_000u32).map(|i| (i % 251) as u8).collect(),
  };
  assert_eq!(
    alice.send_video(track.stream_id, &slide, now),
    VideoSendOutcome::Sent
  );
  let tick = Duration::from_millis(20);
  let mut per_tick = vec![sent_datagrams(&mut alice)];
  alice.send_audio(&frame(), now + Duration::from_millis(5));
  let voice = drain(&mut alice);
  assert!(
    voice
      .iter()
      .any(|output| matches!(output, EngineOutput::Datagram(_))),
    "the voice goes out while the slide waits"
  );
  for step in 1..=12u32 {
    alice.send_paced_video(now + tick * step);
    per_tick.push(sent_datagrams(&mut alice));
  }
  let counts: Vec<usize> = per_tick.iter().map(Vec::len).collect();
  let total: usize = counts.iter().sum();
  assert!(total >= 100, "the whole slide went out: {counts:?}");
  assert!(
    counts[0] * 4 < total,
    "not as one burst: {counts:?} datagrams per tick"
  );
  let last_tick = counts.iter().rposition(|count| *count > 0).unwrap();
  assert!(
    tick * u32::try_from(last_tick).unwrap() <= MAX_PACING_DELAY,
    "within the longest delay: {counts:?}"
  );
  let sequence: Vec<u16> = per_tick
    .iter()
    .flatten()
    .map(|bytes| {
      MediaDatagram::parse(bytes)
        .unwrap()
        .header
        .maybe_transport_seq
        .unwrap()
        .0
    })
    .collect();
  // The voice took one number between the first tick's datagrams and the rest.
  let gaps = sequence
    .windows(2)
    .filter(|pair| pair[1] != pair[0].wrapping_add(1))
    .count();
  assert!(gaps <= 1, "numbered as they leave: {sequence:?}");
}

#[test]
fn video_of_an_unpublished_track_is_not_sent() {
  let now = Instant::now();
  let (mut alice, _) = secured_pair(now);
  let frame = EncodedVideoFrame {
    codec: VideoCodec::Vp9,
    layer: SimulcastLayer::BASE,
    timestamp: RtpTimestamp(0),
    is_keyframe: true,
    data: vec![1; 100],
  };
  assert_eq!(
    alice.send_video(MediaStreamId(50), &frame, now),
    VideoSendOutcome::NotPublished
  );
  assert!(drain(&mut alice).is_empty());
}

#[test]
fn a_confirmed_own_track_asks_for_a_keyframe_on_every_layer() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  let track = own_camera(layers(2));
  alice.publish_video(
    VideoPublicationId(0),
    VideoTrackKind::Camera,
    VideoCodec::H264,
    layers(2),
  );
  drain(&mut alice);
  let published = CallEvent::VideoPublished { track: track.clone() };
  alice.handle_signal(event(6, published), now).unwrap();
  // Pictures encoded before the confirmation were dropped, the first keyframe among them.
  assert_eq!(
    keyframe_requests(&mut alice),
    vec![(MediaStreamId(50), 0), (MediaStreamId(50), 1)]
  );

  let mut frame = EncodedVideoFrame {
    codec: VideoCodec::H264,
    layer: SimulcastLayer::BASE,
    timestamp: RtpTimestamp(0),
    is_keyframe: true,
    // An IDR slice header (first macroblock 0, slice type, picture parameter set 0) and data.
    data: [&[0, 0, 0, 1, 0x65][..], &[0x88; 64]].concat(),
  };
  assert_eq!(
    alice.send_video(MediaStreamId(50), &frame, now),
    VideoSendOutcome::Sent
  );
  frame.layer = SimulcastLayer::new(2).unwrap();
  assert_eq!(
    alice.send_video(MediaStreamId(50), &frame, now),
    VideoSendOutcome::LayerPaused
  );
}

#[test]
fn securing_the_call_asks_for_keyframes_of_own_tracks() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.publish_video(
    VideoPublicationId(0),
    VideoTrackKind::Camera,
    VideoCodec::H264,
    layers(1),
  );
  let published = CallEvent::VideoPublished {
    track: own_camera(layers(1)),
  };
  alice.handle_signal(event(6, published), now).unwrap();
  drain(&mut alice);
  // A new epoch (someone joined, or the group just became ready): pictures before it were
  // dropped or can't be decrypted by the newcomers.
  alice.report_secured();
  assert_eq!(keyframe_requests(&mut alice), vec![(MediaStreamId(50), 0)]);
}

fn own_camera(layers: Vec<VideoLayerInfo>) -> VideoTrack {
  VideoTrack {
    stream_id: MediaStreamId(50),
    device_id: device(1),
    kind: VideoTrackKind::Camera,
    codec: VideoCodec::H264,
    layers,
    maybe_publication_id: None,
  }
}

fn keyframe_requests(engine: &mut CallEngine) -> Vec<(MediaStreamId, u8)> {
  drain(engine)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::KeyframeRequested { stream_id, layer }) => {
        Some((stream_id, layer))
      },
      _ => None,
    })
    .collect()
}

#[test]
fn received_datagrams_produce_transport_feedback() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  alice.send_audio(&frame(), now);
  bob.handle_datagram(&take_datagram(&mut alice), now);
  drain(&mut bob);
  bob.on_timer(now);
  assert!(matches!(
    bob.poll_output(),
    Some(EngineOutput::Signal(CallClientMessage::TransportFeedback { .. }))
  ));
}

/// #1762: a busy receiver's loop gets to its datagrams late and in a bunch. The feedback
/// reports them as they arrived (the time the driver passes), so the SFU's estimate of the
/// downlink doesn't read this device's load as a congested link.
#[test]
fn transport_feedback_reports_arrival_not_when_the_loop_got_to_it() {
  let start = Instant::now();
  let (mut alice, mut bob) = secured_pair(start);
  let mut datagrams = Vec::new();
  for _ in 0..3 {
    alice.send_audio(&frame(), start);
    datagrams.push(take_datagram(&mut alice));
  }
  // Read 20 ms apart, handled together 300 ms later.
  for (index, datagram) in datagrams.iter().enumerate() {
    bob.handle_datagram(datagram, start + Duration::from_millis(20 * index as u64));
  }
  drain(&mut bob);
  bob.on_timer(start + Duration::from_millis(300));
  let arrivals: Vec<u64> = std::iter::from_fn(|| bob.poll_output())
    .find_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::TransportFeedback { feedback }) => Some(feedback),
      _ => None,
    })
    .expect("transport feedback")
    .arrivals_us
    .into_iter()
    .flatten()
    .collect();
  let gaps: Vec<u64> = arrivals.windows(2).map(|pair| pair[1] - pair[0]).collect();
  assert_eq!(gaps, vec![20_000, 20_000]);
}

/// #994: the SFU probes a receiver's downlink with padding on a stream it never assigns; the
/// receiver reports its arrival like any datagram's and otherwise drops it.
#[test]
fn padding_is_reported_and_dropped() {
  let now = Instant::now();
  let (_alice, mut bob) = secured_pair(now);
  drain(&mut bob);
  for seq in 0..4 {
    let padding = MediaDatagram {
      header: DatagramHeader {
        stream_id: crate::datagram::PADDING_STREAM,
        layer: SimulcastLayer::BASE,
        maybe_transport_seq: Some(crate::datagram::TransportSeq(seq)),
      },
      rtp: &[0; 993],
    }
    .to_bytes(MAX_DATAGRAM_BYTES)
    .unwrap();
    bob.handle_datagram(&padding, now + Duration::from_millis(u64::from(seq) * 32));
  }
  assert!(drain(&mut bob).is_empty(), "padding is no media");
  bob.on_timer(now);
  let Some(EngineOutput::Signal(CallClientMessage::TransportFeedback { feedback })) = bob.poll_output()
  else {
    panic!("no feedback for the padding");
  };
  assert_eq!(feedback.base_seq, 0);
  assert_eq!(
    feedback
      .arrivals_us
      .iter()
      .filter(|arrival| arrival.is_some())
      .count(),
    4
  );
}
