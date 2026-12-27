//! #978: how many layers a track goes out with depends on what the SFU takes.

use super::*;

const PUBLICATION: VideoPublicationId = VideoPublicationId(7);

#[test]
fn the_limit_is_the_sfus_and_three_from_an_sfu_that_says_none() {
  let now = Instant::now();
  let mut alice = engine(1, now);
  // Before the SFU's answer: the most there are.
  assert_eq!(alice.simulcast_layer_limit(), MAX_SIMULCAST_LAYERS);
  alice.join("t".into());
  alice.handle_signal(event(1, joined_by(1, None)), now).unwrap();
  assert_eq!(alice.simulcast_layer_limit(), LEGACY_SIMULCAST_LAYERS);
  let mut bob = engine(2, now);
  bob.join("t".into());
  bob.handle_signal(event(1, joined_by(2, Some(4))), now).unwrap();
  assert_eq!(bob.simulcast_layer_limit(), 4);
  // A newer SFU that takes more: no more than this version plans.
  let mut carol = engine(3, now);
  carol.join("t".into());
  carol.handle_signal(event(1, joined_by(3, Some(9))), now).unwrap();
  assert_eq!(carol.simulcast_layer_limit(), MAX_SIMULCAST_LAYERS);
}

/// A camera started while joining is published once the SFU said how many layers it takes.
#[test]
fn a_publication_asked_for_while_joining_goes_out_with_joined() {
  let now = Instant::now();
  let mut alice = engine(1, now);
  alice.join("t".into());
  drain(&mut alice);
  alice.publish_video(PUBLICATION, VideoTrackKind::Camera, VideoCodec::H264, layers(4));
  // Withdrawn before the answer: never asked for.
  alice.publish_video(
    VideoPublicationId(8),
    VideoTrackKind::Screen,
    VideoCodec::H264,
    layers(1),
  );
  alice.withdraw_video(VideoPublicationId(8));
  assert!(published_layers(&drain(&mut alice)).is_empty());
  alice.handle_signal(event(1, joined_by(1, Some(4))), now).unwrap();
  assert_eq!(published_layers(&drain(&mut alice)), vec![4]);
}

/// An SFU from before #978 takes three layers: a four-layer track goes out with its lowest
/// three, and the driver pauses its top one (a camera planned before the SFU answered).
#[test]
fn an_sfu_from_before_gets_three_layers_and_the_top_one_pauses() {
  let now = Instant::now();
  let mut alice = engine(1, now);
  alice.join("t".into());
  alice.handle_signal(event(1, joined_by(1, None)), now).unwrap();
  drain(&mut alice);
  alice.publish_adaptive_video(PUBLICATION, VideoTrackKind::Camera, VideoCodec::H264, layers(4));
  assert_eq!(published_layers(&drain(&mut alice)), vec![3]);
  let track = VideoTrack {
    maybe_publication_id: Some(PUBLICATION),
    ..video_track(50, 1, 3)
  };
  alice
    .handle_signal(event(2, CallEvent::VideoPublished { track }), now)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::LayersNeeded {
      stream_id: MediaStreamId(50),
      layers: vec![0, 1, 2],
    })),
    "{outputs:?}"
  );
  let top = EncodedVideoFrame {
    layer: SimulcastLayer::new(3).unwrap(),
    ..video_frame()
  };
  assert_eq!(
    alice.send_video(MediaStreamId(50), &top, now),
    VideoSendOutcome::LayerPaused
  );
}

/// An SFU that takes four gets all four.
#[test]
fn a_current_sfu_gets_all_four_layers() {
  let now = Instant::now();
  let mut alice = engine_joined(1, now);
  drain(&mut alice);
  alice.publish_adaptive_video(PUBLICATION, VideoTrackKind::Camera, VideoCodec::H264, layers(4));
  assert_eq!(published_layers(&drain(&mut alice)), vec![4]);
  let track = VideoTrack {
    maybe_publication_id: Some(PUBLICATION),
    ..video_track(50, 1, 4)
  };
  alice
    .handle_signal(event(2, CallEvent::VideoPublished { track }), now)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(
    !outputs
      .iter()
      .any(|output| matches!(output, EngineOutput::Event(CallEngineEvent::LayersNeeded { .. }))),
    "{outputs:?}"
  );
}

/// The number of layers of each publication asked for in `outputs`.
fn published_layers(outputs: &[EngineOutput]) -> Vec<usize> {
  outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::PublishVideo { layers, .. }) => Some(layers.len()),
      _ => None,
    })
    .collect()
}

fn joined_by(id: i64, maybe_max_simulcast_layers: Option<u8>) -> CallEvent {
  let CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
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
