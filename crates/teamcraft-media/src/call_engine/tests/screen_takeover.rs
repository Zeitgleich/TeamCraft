//! One screen share per call: the SFU lets the latest share win and tells the replaced one.

use super::*;

const SHARE: VideoPublicationId = VideoPublicationId(7);
const CAMERA: VideoPublicationId = VideoPublicationId(8);
const NEXT_SHARE: VideoPublicationId = VideoPublicationId(9);

#[test]
fn a_taken_over_share_stops_with_its_sound_without_asking_the_sfu() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice
    .handle_signal(event(4, CallEvent::ScreenShareTakenOver(takeover(52))), now)
    .unwrap();
  assert_eq!(
    drain(&mut alice),
    vec![EngineOutput::Event(CallEngineEvent::ScreenShareTakenOver(
      takeover(52)
    ))]
  );
  assert!(!alice.is_sharing_screen_audio());
  assert_eq!(
    alice.send_video(MediaStreamId(52), &video_frame(), now),
    VideoSendOutcome::NotPublished
  );
  // The SFU's unpublications that follow, and the driver stopping its capture, ask nothing:
  // the SFU ended both already.
  alice
    .handle_signal(
      event(
        5,
        CallEvent::VideoUnpublished {
          stream_id: MediaStreamId(52),
        },
      ),
      now,
    )
    .unwrap();
  alice
    .handle_signal(
      event(
        6,
        CallEvent::ScreenAudioUnpublished {
          stream_id: MediaStreamId(70),
        },
      ),
      now,
    )
    .unwrap();
  alice.withdraw_video(SHARE);
  alice.unpublish_screen_audio();
  assert!(
    !drain(&mut alice)
      .iter()
      .any(|output| matches!(output, EngineOutput::Signal(_)))
  );
}

#[test]
fn a_takeover_of_an_earlier_share_or_a_camera_changes_nothing() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice.publish_video(CAMERA, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
  answer(
    &mut alice,
    4,
    own_track(53, Some(CAMERA), VideoTrackKind::Camera),
    now,
  );
  drain(&mut alice);
  // A share this device replaced itself meanwhile, and its camera, are not its share.
  for (seq, stream) in [(5, 51), (6, 53)] {
    alice
      .handle_signal(event(seq, CallEvent::ScreenShareTakenOver(takeover(stream))), now)
      .unwrap();
  }
  assert_eq!(drain(&mut alice), Vec::new());
  assert!(alice.is_sharing_screen_audio());
  for stream in [52, 53] {
    assert_ne!(
      alice.send_video(MediaStreamId(stream), &video_frame(), now),
      VideoSendOutcome::NotPublished
    );
  }
}

/// Taken over while the connection was lost: the SFU says so in `joined`, and the share is
/// not published again (which would take the share back), while a camera the SFU lost is.
#[test]
fn a_share_taken_over_while_away_is_not_published_again() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice.publish_video(CAMERA, VideoTrackKind::Camera, VideoCodec::H264, layers(1));
  answer(
    &mut alice,
    4,
    own_track(53, Some(CAMERA), VideoTrackKind::Camera),
    now,
  );
  drain(&mut alice);

  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  alice
    .handle_signal(event(1, rejoined_after_takeover(Some(takeover(52)))), now)
    .unwrap();
  let outputs = drain(&mut alice);
  for expected in [
    EngineOutput::Event(CallEngineEvent::ScreenShareTakenOver(takeover(52))),
    EngineOutput::Event(CallEngineEvent::VideoUnpublished(MediaStreamId(52))),
    EngineOutput::Signal(CallClientMessage::PublishVideo {
      kind: VideoTrackKind::Camera,
      codec: VideoCodec::H264,
      layers: layers(1),
      maybe_publication_id: Some(CAMERA),
      maybe_replaces: None,
    }),
  ] {
    assert!(outputs.contains(&expected), "missing {expected:?} in {outputs:?}");
  }
  assert!(
    !outputs.iter().any(|output| matches!(
      output,
      EngineOutput::Signal(
        CallClientMessage::PublishVideo {
          kind: VideoTrackKind::Screen,
          ..
        } | CallClientMessage::PublishScreenAudio
      )
    )),
    "{outputs:?}"
  );
  assert!(!alice.is_sharing_screen_audio());
}

/// A replacement of the share (#2417) that crossed the takeover ends with the share (#2447):
/// the SFU publishes nothing for it, and it is not asked for again after a rejoin.
#[test]
fn a_replacement_crossing_a_takeover_is_not_asked_for_again() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice.replace_video(
    SHARE,
    NEXT_SHARE,
    VideoTrackKind::Screen,
    VideoCodec::H264,
    layers(2),
  );
  drain(&mut alice);
  alice
    .handle_signal(event(4, CallEvent::ScreenShareTakenOver(takeover(52))), now)
    .unwrap();
  drain(&mut alice);

  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  alice
    .handle_signal(event(1, rejoined_after_takeover(Some(takeover(52)))), now)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(
    !outputs.iter().any(|output| matches!(
      output,
      EngineOutput::Signal(CallClientMessage::PublishVideo {
        kind: VideoTrackKind::Screen,
        ..
      })
    )),
    "{outputs:?}"
  );
}

/// Without a takeover (an SFU restart lost the share), the share is published again.
#[test]
fn a_share_the_sfu_lost_is_published_again() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  alice
    .handle_signal(event(1, rejoined_after_takeover(None)), now)
    .unwrap();
  let outputs = drain(&mut alice);
  for expected in [
    EngineOutput::Signal(CallClientMessage::PublishVideo {
      kind: VideoTrackKind::Screen,
      codec: VideoCodec::H264,
      layers: layers(1),
      maybe_publication_id: Some(SHARE),
      maybe_replaces: None,
    }),
    EngineOutput::Signal(CallClientMessage::PublishScreenAudio),
  ] {
    assert!(outputs.contains(&expected), "missing {expected:?} in {outputs:?}");
  }
  assert!(!outputs.iter().any(|output| matches!(
    output,
    EngineOutput::Event(CallEngineEvent::ScreenShareTakenOver(_))
  )));
}

/// Alice (device 1) shares her screen on stream 52 with its sound on stream 70.
fn sharing(now: Instant) -> CallEngine {
  let mut alice = engine_joined(1, now);
  alice.publish_video(SHARE, VideoTrackKind::Screen, VideoCodec::H264, layers(1));
  answer(
    &mut alice,
    2,
    own_track(52, Some(SHARE), VideoTrackKind::Screen),
    now,
  );
  alice.publish_screen_audio();
  let sound = ScreenAudioTrack {
    device_id: device(1),
    stream_id: MediaStreamId(70),
  };
  alice
    .handle_signal(event(3, CallEvent::ScreenAudioPublished { track: sound }), now)
    .unwrap();
  drain(&mut alice);
  alice
}

/// Bob (device 2) took over.
fn takeover(stream: u32) -> ScreenShareTakeover {
  ScreenShareTakeover {
    stream_id: MediaStreamId(stream),
    by_user_id: participant(2).user_id,
    by_device_id: device(2),
  }
}

fn answer(engine: &mut CallEngine, seq: u64, track: VideoTrack, now: Instant) {
  engine
    .handle_signal(event(seq, CallEvent::VideoPublished { track }), now)
    .unwrap();
}

fn own_track(
  stream: u32,
  maybe_publication_id: Option<VideoPublicationId>,
  kind: VideoTrackKind,
) -> VideoTrack {
  VideoTrack {
    kind,
    maybe_publication_id,
    ..video_track(stream, 1, 1)
  }
}

/// The SFU kept nothing of this device's (a lost slot): no tracks, no sound.
fn rejoined_after_takeover(maybe_takeover: Option<ScreenShareTakeover>) -> CallEvent {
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
  CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    maybe_switch_secret: None,
    maybe_screen_share_taken_over: maybe_takeover,
    maybe_retransmit_window_ms: None,
    maybe_probe_bytes: None,
    maybe_uplink_floor: None,
  }
}
