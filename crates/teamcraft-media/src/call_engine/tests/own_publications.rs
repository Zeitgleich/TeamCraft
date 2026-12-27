use super::*;

const PUBLICATION: VideoPublicationId = VideoPublicationId(7);

#[test]
fn a_track_stopped_before_its_answer_is_unpublished_when_it_comes() {
  let now = Instant::now();
  let mut alice = engine_joined(1, now);
  alice.publish_video(PUBLICATION, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
  alice.withdraw_video(PUBLICATION);
  drain(&mut alice);
  answer(&mut alice, 2, own_track(50, Some(PUBLICATION)), now);
  // No sender, no event: the SFU drops the track before anyone sees a black tile.
  assert_eq!(drain(&mut alice), vec![unpublish(50)]);
  assert_eq!(
    alice.send_video(MediaStreamId(50), &video_frame(), now),
    VideoSendOutcome::NotPublished
  );
  // Its announcement to everyone comes back like any other.
  let gone = CallEvent::VideoUnpublished {
    stream_id: MediaStreamId(50),
  };
  alice.handle_signal(event(3, gone), now).unwrap();
  assert!(
    !drain(&mut alice)
      .iter()
      .any(|output| matches!(output, EngineOutput::Signal(_)))
  );
}

#[test]
fn a_camera_stopped_and_started_again_gets_the_answer_to_its_own_request() {
  for is_echoed in [true, false] {
    let now = Instant::now();
    let mut alice = engine_joined(1, now);
    let (first, second) = (VideoPublicationId(1), VideoPublicationId(2));
    alice.publish_video(first, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
    alice.withdraw_video(first);
    alice.publish_video(second, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
    // A screen share asked for in between takes no camera's answer.
    let share = VideoPublicationId(3);
    alice.publish_video(share, VideoTrackKind::Screen, VideoCodec::H264, layers(1));
    drain(&mut alice);
    // An SFU that echoes no ids answers in order: the first camera answer is the first's.
    let echo = |publication: VideoPublicationId| is_echoed.then_some(publication);
    let screen = VideoTrack {
      kind: VideoTrackKind::Screen,
      ..own_track(52, echo(share))
    };
    answer(&mut alice, 2, screen, now);
    answer(&mut alice, 3, own_track(50, echo(first)), now);
    answer(&mut alice, 4, own_track(51, echo(second)), now);
    let outputs = drain(&mut alice);
    assert!(outputs.contains(&unpublish(50)), "{outputs:?}");
    let confirmed: Vec<(u32, Option<VideoPublicationId>)> = outputs
      .iter()
      .filter_map(|output| match output {
        EngineOutput::Event(CallEngineEvent::VideoPublished(track)) => {
          Some((track.stream_id.0, track.maybe_publication_id))
        },
        _ => None,
      })
      .collect();
    // The driver finds its track by the id also when the SFU didn't echo it.
    assert_eq!(
      confirmed,
      vec![(52, Some(share)), (51, Some(second))],
      "echoed: {is_echoed}"
    );
    assert_eq!(outputs.iter().filter(|output| is_unpublish(output)).count(), 1);
  }
}

#[test]
fn an_echoed_id_decides_even_when_answers_come_out_of_order() {
  let now = Instant::now();
  let mut alice = engine_joined(1, now);
  let (first, second) = (VideoPublicationId(1), VideoPublicationId(2));
  alice.publish_video(first, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
  alice.publish_video(second, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
  alice.withdraw_video(first);
  drain(&mut alice);
  answer(&mut alice, 2, own_track(51, Some(second)), now);
  answer(&mut alice, 3, own_track(50, Some(first)), now);
  let outputs = drain(&mut alice);
  assert!(outputs.contains(&unpublish(50)), "{outputs:?}");
  assert!(!outputs.contains(&unpublish(51)), "{outputs:?}");
  assert_ne!(
    alice.send_video(MediaStreamId(51), &video_frame(), now),
    VideoSendOutcome::NotPublished
  );
}

#[test]
fn own_tracks_nobody_asked_for_are_unpublished() {
  let now = Instant::now();
  let mut alice = engine_joined(1, now);
  drain(&mut alice);
  answer(&mut alice, 2, own_track(50, None), now);
  answer(&mut alice, 3, own_track(51, Some(PUBLICATION)), now);
  assert_eq!(drain(&mut alice), vec![unpublish(50), unpublish(51)]);
  // An id the SFU echoes for another kind than asked for answers nothing either.
  alice.publish_video(PUBLICATION, VideoTrackKind::Screen, VideoCodec::H264, layers(1));
  drain(&mut alice);
  answer(&mut alice, 4, own_track(52, Some(PUBLICATION)), now);
  assert_eq!(drain(&mut alice), vec![unpublish(52)]);
}

#[test]
fn a_confirmed_track_is_withdrawn_by_its_publication_once() {
  let now = Instant::now();
  let mut alice = engine_joined(1, now);
  alice.publish_video(PUBLICATION, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
  answer(&mut alice, 2, own_track(50, Some(PUBLICATION)), now);
  drain(&mut alice);
  alice.withdraw_video(PUBLICATION);
  alice.withdraw_video(PUBLICATION);
  assert_eq!(drain(&mut alice), vec![unpublish(50)]);
  // An id in use is not taken twice: its answers would be ambiguous.
  alice.publish_video(PUBLICATION, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
  alice.publish_video(PUBLICATION, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
  assert_eq!(drain(&mut alice).len(), 1);
}

/// The issue's long window: the camera toggled while the connection is gone. Only the request
/// still wanted goes out again, and a stopped track the SFU kept with the slot (its answer was
/// lost with the connection) is unpublished, with or without the SFU echoing ids.
#[test]
fn two_toggles_while_reconnecting_leave_one_camera() {
  for is_echoed in [true, false] {
    let now = Instant::now();
    let mut alice = engine_joined(1, now);
    let (first, second, third) = (
      VideoPublicationId(1),
      VideoPublicationId(2),
      VideoPublicationId(3),
    );
    // Asked for just before the loss; the SFU answered, but the answer was lost.
    alice.publish_video(first, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
    alice.connection_lost(now);
    // Off and on, twice, while away.
    alice.withdraw_video(first);
    alice.publish_video(second, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
    alice.withdraw_video(second);
    alice.publish_video(third, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
    alice.rejoin("fresh".into(), now);
    drain(&mut alice);

    let kept = own_track(50, is_echoed.then_some(first));
    alice
      .handle_signal(event(1, joined_with(1, vec![kept])), now)
      .unwrap();
    let outputs = drain(&mut alice);
    let requests: Vec<Option<VideoPublicationId>> = outputs
      .iter()
      .filter_map(|output| match output {
        EngineOutput::Signal(CallClientMessage::PublishVideo {
          maybe_publication_id, ..
        }) => Some(*maybe_publication_id),
        _ => None,
      })
      .collect();
    assert_eq!(requests, vec![Some(third)], "echoed: {is_echoed}");
    assert!(outputs.contains(&unpublish(50)), "{outputs:?}");
    assert!(
      !outputs
        .iter()
        .any(|output| matches!(output, EngineOutput::Event(CallEngineEvent::VideoPublished(_)))),
      "{outputs:?}"
    );

    answer(&mut alice, 2, own_track(51, is_echoed.then_some(third)), now);
    let outputs = drain(&mut alice);
    assert!(
      outputs.iter().any(|output| matches!(
        output,
        EngineOutput::Event(CallEngineEvent::VideoPublished(track))
          if track.stream_id == MediaStreamId(51) && track.maybe_publication_id == Some(third)
      )),
      "{outputs:?}"
    );
  }
}

#[test]
fn a_driver_follows_only_its_own_publication() {
  let own = device(1);
  let mut camera = OwnPublication::new(PUBLICATION);
  let mut other = own_track(60, Some(PUBLICATION));
  other.device_id = device(2);
  // Another device's track with the same number is not ours.
  assert!(!camera.follow(own, &CallEngineEvent::VideoPublished(other)));
  assert!(!camera.follow(
    own,
    &CallEngineEvent::VideoPublished(own_track(49, Some(VideoPublicationId(8))))
  ));
  assert_eq!(camera.maybe_stream_id, None);
  assert!(camera.follow(
    own,
    &CallEngineEvent::VideoPublished(own_track(50, Some(PUBLICATION)))
  ));
  assert_eq!(camera.maybe_stream_id, Some(MediaStreamId(50)));
  assert!(!camera.follow(own, &CallEngineEvent::VideoUnpublished(MediaStreamId(60))));
  assert_eq!(camera.maybe_stream_id, Some(MediaStreamId(50)));
  // Dropped by the SFU (a rejoin without the slot): the engine's renewed request is followed.
  assert!(!camera.follow(own, &CallEngineEvent::VideoUnpublished(MediaStreamId(50))));
  assert_eq!(camera.maybe_stream_id, None);
  assert!(camera.follow(
    own,
    &CallEngineEvent::VideoPublished(own_track(51, Some(PUBLICATION)))
  ));
  assert_eq!(camera.maybe_stream_id, Some(MediaStreamId(51)));
}

fn answer(engine: &mut CallEngine, seq: u64, track: VideoTrack, now: Instant) {
  engine
    .handle_signal(event(seq, CallEvent::VideoPublished { track }), now)
    .unwrap();
}

fn own_track(stream: u32, maybe_publication_id: Option<VideoPublicationId>) -> VideoTrack {
  VideoTrack {
    maybe_publication_id,
    ..video_track(stream, 1, 1)
  }
}

fn joined_with(id: i64, video_tracks: Vec<VideoTrack>) -> CallEvent {
  let CallEvent::Joined {
    call_id,
    participant,
    participants,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    ..
  } = joined(id, &[])
  else {
    unreachable!()
  };
  CallEvent::Joined {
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
    maybe_uplink_floor: None,
  }
}

fn unpublish(stream: u32) -> EngineOutput {
  EngineOutput::Signal(CallClientMessage::UnpublishVideo {
    stream_id: MediaStreamId(stream),
  })
}

fn is_unpublish(output: &EngineOutput) -> bool {
  matches!(
    output,
    EngineOutput::Signal(CallClientMessage::UnpublishVideo { .. })
  )
}
