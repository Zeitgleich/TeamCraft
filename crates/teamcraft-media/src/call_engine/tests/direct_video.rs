//! #127 part 4: the own video on the direct path of a 1:1 call.

use super::*;

const STREAM: MediaStreamId = MediaStreamId(50);

/// The SFU needs nothing of the track (the pair's video goes directly): the direct layer alone
/// is encoded, and goes out as the direct path's own output, unstamped; the SFU gets nothing.
#[test]
fn the_direct_layer_is_encoded_and_goes_to_the_direct_path_alone() {
  let now = Instant::now();
  let (mut alice, _bob) = publishing_pair(now);
  let needed = CallEvent::LayersNeeded {
    stream_id: STREAM,
    layers: Vec::new(),
  };
  alice.handle_signal(event(7, needed), now).unwrap();
  drain(&mut alice);
  alice.set_direct_video_layer(STREAM, Some(1));
  let outputs = drain(&mut alice);
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::LayersNeeded {
      stream_id: STREAM,
      layers: vec![1],
    })),
    "{outputs:?}"
  );
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::KeyframeRequested {
      stream_id: STREAM,
      layer: 1,
    })),
    "its first picture is a keyframe"
  );

  assert_eq!(
    alice.send_video(STREAM, &frame_on(1), now),
    VideoSendOutcome::Sent
  );
  let outputs = drain(&mut alice);
  assert!(
    !outputs
      .iter()
      .any(|output| matches!(output, EngineOutput::Datagram(_)))
  );
  let direct: Vec<MediaDatagram<'_>> = outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::DirectDatagram(bytes) => MediaDatagram::parse(bytes).ok(),
      _ => None,
    })
    .collect();
  assert!(!direct.is_empty());
  assert!(
    direct
      .iter()
      .all(|datagram| datagram.header.maybe_transport_seq.is_none() && datagram.header.layer.value() == 1)
  );
  assert_eq!(
    alice.send_video(STREAM, &frame_on(0), now),
    VideoSendOutcome::LayerPaused,
    "nobody takes layer 0"
  );
}

/// A layer both take goes to each once; the direct path's ends with its own output.
#[test]
fn a_layer_the_sfu_needs_too_goes_both_ways() {
  let now = Instant::now();
  let (mut alice, _bob) = publishing_pair(now);
  alice.set_direct_video_layer(STREAM, Some(0));
  drain(&mut alice);
  assert_eq!(
    alice.send_video(STREAM, &frame_on(0), now),
    VideoSendOutcome::Sent
  );
  let outputs = drain(&mut alice);
  let stamped = outputs
    .iter()
    .filter(|output| matches!(output, EngineOutput::Datagram(_)))
    .count();
  let direct = outputs
    .iter()
    .filter(|output| matches!(output, EngineOutput::DirectDatagram(_)))
    .count();
  assert!(stamped > 0 && stamped == direct, "{stamped} {direct}");

  alice.set_direct_video_layer(STREAM, None);
  drain(&mut alice);
  assert_eq!(
    alice.send_video(STREAM, &frame_on(0), now),
    VideoSendOutcome::Sent
  );
  assert!(
    !drain(&mut alice)
      .iter()
      .any(|output| matches!(output, EngineOutput::DirectDatagram(_)))
  );
}

#[test]
fn a_layer_the_track_lacks_or_an_unknown_track_is_ignored() {
  let now = Instant::now();
  let (mut alice, _bob) = publishing_pair(now);
  alice.set_direct_video_layer(STREAM, Some(7));
  alice.set_direct_video_layer(MediaStreamId(99), Some(0));
  assert!(drain(&mut alice).is_empty());
  alice.request_direct_keyframe(STREAM);
  assert!(drain(&mut alice).is_empty(), "no direct layer: no keyframe");
  alice.set_direct_video_layer(STREAM, Some(0));
  drain(&mut alice);
  alice.request_direct_keyframe(STREAM);
  assert_eq!(
    drain(&mut alice),
    vec![EngineOutput::Event(CallEngineEvent::KeyframeRequested {
      stream_id: STREAM,
      layer: 0,
    })]
  );
}

/// The receiver tells the direct path what it takes of the other device, and its keyframe asks
/// go there too.
#[test]
fn the_receiver_s_wants_and_keyframe_asks() {
  let now = Instant::now();
  let (_alice, mut bob) = publishing_pair(now);
  assert!(bob.video_wants_of(device(1)).is_empty());
  bob.subscribe_video(STREAM, Some(1));
  assert_eq!(bob.video_wants_of(device(1)), vec![(STREAM, 1)]);
  assert!(bob.video_wants_of(device(2)).is_empty());
  bob.request_keyframe(STREAM, now);
  bob.request_keyframe(STREAM, now);
  assert_eq!(bob.take_direct_keyframe_asks(), vec![STREAM]);
  assert!(bob.take_direct_keyframe_asks().is_empty());
}

#[test]
fn the_sfu_hears_what_the_direct_path_carries_and_again_after_a_rejoin() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.report_direct_path(Some(DirectPathMedia::AudioAndVideo));
  alice.report_direct_path(Some(DirectPathMedia::AudioAndVideo));
  let reports: Vec<EngineOutput> = drain(&mut alice)
    .into_iter()
    .filter(|output| matches!(output, EngineOutput::Signal(CallClientMessage::DirectPath { .. })))
    .collect();
  assert_eq!(
    reports,
    vec![EngineOutput::Signal(CallClientMessage::DirectPath {
      is_active: true,
      media: DirectPathMedia::AudioAndVideo,
    })]
  );
  alice.report_direct_path(None);
  assert!(
    drain(&mut alice).contains(&EngineOutput::Signal(CallClientMessage::DirectPath {
      is_active: false,
      media: DirectPathMedia::Audio,
    }))
  );
}

/// What the direct path's receiver missed goes out again there, of the direct layer only, and
/// the receiver's own asks wait for the direct path to take them.
#[test]
fn missing_packets_are_sent_again_on_the_direct_path() {
  let now = Instant::now();
  let (mut alice, mut bob) = publishing_pair(now);
  alice.set_retransmit_window(Some(500));
  alice.set_direct_video_layer(STREAM, Some(1));
  drain(&mut alice);
  alice.send_video(STREAM, &frame_on(1), now);
  let first = drain(&mut alice)
    .iter()
    .find_map(|output| match output {
      EngineOutput::DirectDatagram(bytes) => Some(bytes.clone()),
      _ => None,
    })
    .unwrap();
  let parsed = MediaDatagram::parse(&first).unwrap();
  let (rtp, _) = RtpHeader::parse(parsed.rtp).unwrap();
  let number = rtp.sequence_number.0;

  alice.resend_direct_video(STREAM, 0, &[number], 1_000_000, now);
  assert!(drain(&mut alice).is_empty(), "not the direct layer");
  alice.resend_direct_video(STREAM, 1, &[number], 1_000_000, now);
  assert_eq!(drain(&mut alice), vec![EngineOutput::DirectDatagram(first)]);

  bob.set_retransmit_window(Some(500));
  assert!(bob.take_direct_nacks().is_empty());
}

/// Alice publishes a camera of three layers; Bob knows it.
fn publishing_pair(now: Instant) -> (CallEngine, CallEngine) {
  let (mut alice, mut bob) = secured_pair(now);
  let track = video_track(STREAM.0, 1, 3);
  ask_for(&mut alice, &track);
  let published = CallEvent::VideoPublished { track };
  alice.handle_signal(event(6, published.clone()), now).unwrap();
  bob.handle_signal(event(4, published), now).unwrap();
  drain(&mut alice);
  drain(&mut bob);
  (alice, bob)
}

fn frame_on(layer: u8) -> EncodedVideoFrame {
  EncodedVideoFrame {
    layer: SimulcastLayer::new(layer).unwrap(),
    data: [&[0, 0, 0, 1, 0x65][..], &[0x88; 64]].concat(),
    ..video_frame()
  }
}
