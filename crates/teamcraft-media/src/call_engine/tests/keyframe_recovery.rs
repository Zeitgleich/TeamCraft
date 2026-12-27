//! Received video that can't be decoded until the next keyframe asks for one (issue #683).

use super::*;

const STREAM: MediaStreamId = MediaStreamId(50);

#[test]
fn a_lost_keyframe_fragment_drops_the_deltas_and_asks_once() {
  let now = Instant::now();
  let (mut alice, mut bob) = watching_pair(now);
  let mut keyframe = datagrams_of(&mut alice, true, now);
  assert!(keyframe.len() >= 3);
  keyframe.remove(1);
  deliver(&mut bob, &keyframe, now);
  deliver(&mut bob, &datagrams_of(&mut alice, false, now), now);
  let outputs = drain(&mut bob);
  assert!(frames(&outputs).is_empty(), "nothing decodable yet");
  assert_eq!(requests(&outputs), vec![STREAM]);
  // More deltas before the interval passed: still dropped, no second request.
  let soon = now + Duration::from_millis(300);
  deliver(&mut bob, &datagrams_of(&mut alice, false, soon), soon);
  let outputs = drain(&mut bob);
  assert!(frames(&outputs).is_empty());
  assert!(requests(&outputs).is_empty());
  // The keyframe that answers the request, and the deltas after it, go to the decoder.
  deliver(&mut bob, &datagrams_of(&mut alice, true, soon), soon);
  deliver(&mut bob, &datagrams_of(&mut alice, false, soon), soon);
  let decoded = frames(&drain(&mut bob));
  assert_eq!(decoded, vec![true, false]);
}

#[test]
fn a_wholly_lost_delta_is_noticed_from_the_sequence_numbers() {
  let now = Instant::now();
  let (mut alice, mut bob) = watching_pair(now);
  deliver(&mut bob, &datagrams_of(&mut alice, true, now), now);
  drain(&mut bob);
  // One delta never arrives at all; the next one can't follow it.
  datagrams_of(&mut alice, false, now);
  deliver(&mut bob, &datagrams_of(&mut alice, false, now), now);
  let outputs = drain(&mut bob);
  assert!(frames(&outputs).is_empty());
  assert_eq!(requests(&outputs), vec![STREAM]);
}

#[test]
fn reordered_fragments_of_a_frame_are_no_loss() {
  let now = Instant::now();
  let (mut alice, mut bob) = watching_pair(now);
  let mut keyframe = datagrams_of(&mut alice, true, now);
  keyframe.swap(1, 2);
  deliver(&mut bob, &keyframe, now);
  deliver(&mut bob, &datagrams_of(&mut alice, false, now), now);
  let outputs = drain(&mut bob);
  assert_eq!(frames(&outputs), vec![true, false]);
  assert!(requests(&outputs).is_empty());
}

#[test]
fn an_app_whose_decoder_failed_asks_at_most_once_per_interval() {
  let now = Instant::now();
  let (mut alice, mut bob) = watching_pair(now);
  deliver(&mut bob, &datagrams_of(&mut alice, true, now), now);
  drain(&mut bob);
  bob.request_keyframe(STREAM, now);
  bob.request_keyframe(STREAM, now + Duration::from_millis(500));
  assert_eq!(requests(&drain(&mut bob)), vec![STREAM]);
  // Its deltas wait for the keyframe too.
  deliver(&mut bob, &datagrams_of(&mut alice, false, now), now);
  assert!(frames(&drain(&mut bob)).is_empty());
  bob.request_keyframe(STREAM, now + KEYFRAME_REQUEST_INTERVAL);
  assert_eq!(requests(&drain(&mut bob)), vec![STREAM]);
}

#[test]
fn subscribing_again_waits_for_the_keyframe_the_sfu_asks_for() {
  let now = Instant::now();
  let (mut alice, mut bob) = watching_pair(now);
  deliver(&mut bob, &datagrams_of(&mut alice, true, now), now);
  drain(&mut bob);
  bob.subscribe_video(STREAM, Some(0));
  deliver(&mut bob, &datagrams_of(&mut alice, false, now), now);
  let outputs = drain(&mut bob);
  assert!(frames(&outputs).is_empty(), "a new decoder starts at a keyframe");
  // The SFU asked the publisher on the subscribe already and merges this one with it.
  assert_eq!(requests(&outputs), vec![STREAM]);
  deliver(&mut bob, &datagrams_of(&mut alice, true, now), now);
  assert_eq!(frames(&drain(&mut bob)), vec![true]);
}

/// #1762: an SFU that resends lost packets gets asked for them, and the picture goes on
/// without a keyframe.
mod retransmission {
  use super::*;

  #[test]
  fn a_lost_fragment_is_asked_for_and_the_frames_go_on_once_it_comes() {
    let now = Instant::now();
    let (mut alice, mut bob) = watching_pair(now);
    bob.set_retransmit_window(Some(1000));
    let mut keyframe = datagrams_of(&mut alice, true, now);
    let lost = keyframe.remove(1);
    deliver(&mut bob, &keyframe, now);
    deliver(&mut bob, &datagrams_of(&mut alice, false, now), now);
    let outputs = drain(&mut bob);
    assert!(frames(&outputs).is_empty(), "both wait for the lost fragment");
    assert!(requests(&outputs).is_empty(), "no keyframe needed yet");
    assert_eq!(
      nacks(&outputs),
      vec![(STREAM, 0, vec![rtp_sequence_number(&lost)])]
    );
    let resent_at = now + Duration::from_millis(80);
    deliver(&mut bob, &[lost], resent_at);
    let outputs = drain(&mut bob);
    assert_eq!(frames(&outputs), vec![true, false]);
    assert!(requests(&outputs).is_empty());
    bob.on_timer(resent_at + Duration::from_secs(2));
    assert!(nacks(&drain(&mut bob)).is_empty(), "nothing missing any more");
  }

  #[test]
  fn a_fragment_that_never_comes_is_given_up_for_a_keyframe() {
    let now = Instant::now();
    let (mut alice, mut bob) = watching_pair(now);
    bob.set_retransmit_window(Some(1000));
    let mut keyframe = datagrams_of(&mut alice, true, now);
    keyframe.remove(1);
    deliver(&mut bob, &keyframe, now);
    let mut outputs = drain(&mut bob);
    let mut at = now;
    while requests(&outputs).is_empty() && at < now + Duration::from_secs(2) {
      at += Duration::from_millis(100);
      bob.on_timer(at);
      outputs.extend(drain(&mut bob));
    }
    assert_eq!(requests(&outputs), vec![STREAM]);
    assert_eq!(nacks(&outputs).len(), 3, "asked for three times");
    assert!(at <= now + Duration::from_secs(1), "within the SFU's window");
  }

  #[test]
  fn an_sfu_that_resends_nothing_is_asked_for_nothing() {
    let now = Instant::now();
    let (mut alice, mut bob) = watching_pair(now);
    bob.set_retransmit_window(None);
    let mut keyframe = datagrams_of(&mut alice, true, now);
    keyframe.remove(1);
    deliver(&mut bob, &keyframe, now);
    deliver(&mut bob, &datagrams_of(&mut alice, false, now), now);
    let outputs = drain(&mut bob);
    assert!(nacks(&outputs).is_empty());
    assert_eq!(requests(&outputs), vec![STREAM], "a keyframe at once, as before");
  }

  /// #2189: the SFU names packets of Alice's track its uplink lost; Alice sends them once
  /// more, exactly as they went out, and Bob's picture goes on.
  #[test]
  fn the_publisher_sends_what_the_sfu_missed_once_more() {
    let now = Instant::now();
    let (mut alice, mut bob) = watching_pair(now);
    alice.set_retransmit_window(Some(1000));
    bob.set_retransmit_window(Some(1000));
    let mut keyframe = datagrams_of(&mut alice, true, now);
    let lost = keyframe.remove(1);
    deliver(&mut bob, &keyframe, now);
    drain(&mut bob);
    let asked_at = now + Duration::from_millis(30);
    let resent = retransmit(&mut alice, &[rtp_sequence_number(&lost), 999], asked_at);
    assert_eq!(resent.len(), 1, "the unknown number is skipped");
    let rtp = |datagram: &[u8]| MediaDatagram::parse(datagram).unwrap().rtp.to_vec();
    assert_eq!(rtp(&resent[0]), rtp(&lost), "the same encrypted packet");
    assert_ne!(
      MediaDatagram::parse(&resent[0])
        .unwrap()
        .header
        .maybe_transport_seq,
      MediaDatagram::parse(&lost).unwrap().header.maybe_transport_seq,
      "numbered anew for the uplink's estimation"
    );
    deliver(&mut bob, &resent, asked_at);
    assert_eq!(frames(&drain(&mut bob)), vec![true]);
  }

  #[test]
  fn nothing_older_than_the_window_or_beyond_the_budget_is_sent_again() {
    let now = Instant::now();
    let (mut alice, _) = watching_pair(now);
    alice.set_retransmit_window(Some(1000));
    let keyframe = datagrams_of(&mut alice, true, now);
    let numbers: Vec<u16> = keyframe
      .iter()
      .map(|datagram| rtp_sequence_number(datagram))
      .collect();
    let late = now + Duration::from_millis(1001);
    assert!(retransmit(&mut alice, &numbers, late).is_empty());
    // A burst of 64 KiB, then 30 % of the uplink estimate: a flood of requests gets no flood.
    let mut sent = 0;
    let mut at = late;
    for _ in 0..40 {
      let keyframe = datagrams_of(&mut alice, true, at);
      let numbers: Vec<u16> = keyframe
        .iter()
        .map(|datagram| rtp_sequence_number(datagram))
        .collect();
      sent += retransmit(&mut alice, &numbers, at)
        .iter()
        .map(Vec::len)
        .sum::<usize>();
      at += Duration::from_millis(1);
    }
    assert!(sent <= 70_000, "{sent} bytes sent again within 40 ms");
  }

  #[test]
  fn nothing_is_kept_for_an_sfu_that_asks_for_nothing() {
    let now = Instant::now();
    let (mut alice, _) = watching_pair(now);
    alice.set_retransmit_window(None);
    let keyframe = datagrams_of(&mut alice, true, now);
    let numbers: Vec<u16> = keyframe
      .iter()
      .map(|datagram| rtp_sequence_number(datagram))
      .collect();
    assert!(retransmit(&mut alice, &numbers, now).is_empty());
  }

  /// What Alice sends when the SFU asks for `sequence_numbers` of her track's base layer.
  fn retransmit(alice: &mut CallEngine, sequence_numbers: &[u16], now: Instant) -> Vec<Vec<u8>> {
    let request = CallEvent::RetransmitRequested {
      stream_id: STREAM,
      layer: 0,
      sequence_numbers: sequence_numbers.to_vec(),
    };
    alice.handle_event(request, now).unwrap();
    drain(alice)
      .into_iter()
      .filter_map(|output| match output {
        EngineOutput::Datagram(bytes) => Some(bytes),
        _ => None,
      })
      .collect()
  }

  fn nacks(outputs: &[EngineOutput]) -> Vec<(MediaStreamId, u8, Vec<u16>)> {
    outputs
      .iter()
      .filter_map(|output| match output {
        EngineOutput::Signal(CallClientMessage::Nack {
          stream_id,
          layer,
          sequence_numbers,
        }) => Some((*stream_id, *layer, sequence_numbers.clone())),
        _ => None,
      })
      .collect()
  }

  fn rtp_sequence_number(datagram: &[u8]) -> u16 {
    let datagram = MediaDatagram::parse(datagram).unwrap();
    RtpPacket::parse(datagram.rtp).unwrap().header.sequence_number.0
  }
}

/// Alice publishes a screen track (one layer) that Bob receives.
fn watching_pair(now: Instant) -> (CallEngine, CallEngine) {
  let (mut alice, mut bob) = secured_pair(now);
  let track = VideoTrack {
    stream_id: STREAM,
    device_id: device(1),
    kind: VideoTrackKind::Screen,
    codec: VideoCodec::H264,
    layers: Vec::new(),
    maybe_publication_id: None,
  };
  alice.publish_video(
    VideoPublicationId(0),
    VideoTrackKind::Screen,
    VideoCodec::H264,
    Vec::new(),
  );
  let published = CallEvent::VideoPublished { track };
  alice.handle_signal(event(6, published.clone()), now).unwrap();
  bob.handle_signal(event(4, published), now).unwrap();
  drain(&mut alice);
  drain(&mut bob);
  (alice, bob)
}

/// The datagrams of one frame Alice sends: keyframes in several fragments, deltas in one.
fn datagrams_of(alice: &mut CallEngine, is_keyframe: bool, now: Instant) -> Vec<Vec<u8>> {
  let size = if is_keyframe { 4000 } else { 300 };
  let frame = EncodedVideoFrame {
    codec: VideoCodec::H264,
    layer: SimulcastLayer::BASE,
    timestamp: RtpTimestamp(0),
    is_keyframe,
    data: [
      &[0, 0, 0, 1, if is_keyframe { 0x65 } else { 0x41 }][..],
      &vec![0x88; size],
    ]
    .concat(),
  };
  assert_eq!(alice.send_video(STREAM, &frame, now), VideoSendOutcome::Sent);
  drain(alice)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Datagram(bytes) => Some(bytes),
      _ => None,
    })
    .collect()
}

fn deliver(bob: &mut CallEngine, datagrams: &[Vec<u8>], now: Instant) {
  for datagram in datagrams {
    bob.handle_datagram(datagram, now);
  }
}

/// Whether each frame given to the app was a keyframe.
fn frames(outputs: &[EngineOutput]) -> Vec<bool> {
  outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::VideoFrame(frame)) => Some(frame.is_keyframe),
      _ => None,
    })
    .collect()
}

fn requests(outputs: &[EngineOutput]) -> Vec<MediaStreamId> {
  outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::RequestKeyframe { stream_id }) => Some(*stream_id),
      _ => None,
    })
    .collect()
}
