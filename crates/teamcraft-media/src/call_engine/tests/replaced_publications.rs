//! #2417: a screen share whose layers change goes on as the same stream.

use super::*;

const FIRST: VideoPublicationId = VideoPublicationId(1);
const SECOND: VideoPublicationId = VideoPublicationId(2);
const THIRD: VideoPublicationId = VideoPublicationId(3);
const SHARE: u32 = 50;

/// The new layers go out under the new publication on the old stream: nothing is unpublished,
/// the uplink isn't measured afresh, and every new layer starts with a keyframe.
#[test]
fn a_share_with_new_layers_goes_on_as_the_same_stream() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice.replace_video(FIRST, SECOND, VideoTrackKind::Screen, VideoCodec::H264, layers(2));
  let outputs = drain(&mut alice);
  assert_eq!(
    outputs,
    vec![EngineOutput::Signal(CallClientMessage::PublishVideo {
      kind: VideoTrackKind::Screen,
      codec: VideoCodec::H264,
      layers: layers(2),
      maybe_publication_id: Some(SECOND),
      maybe_replaces: Some(MediaStreamId(SHARE)),
    })]
  );
  answer(&mut alice, 3, screen(SHARE, SECOND, 2), now);
  let outputs = drain(&mut alice);
  assert!(!outputs.iter().any(is_unpublish), "{outputs:?}");
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::VideoPublished(screen(
      SHARE, SECOND, 2
    )))),
    "{outputs:?}"
  );
  let keyframes: Vec<u8> = outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::KeyframeRequested { layer, .. }) => Some(*layer),
      _ => None,
    })
    .collect();
  assert_eq!(keyframes, vec![0, 1]);
  assert_ne!(
    alice.send_video(MediaStreamId(SHARE), &video_frame(), now),
    VideoSendOutcome::NotPublished
  );
}

/// An SFU that published a new track instead (the old one ended meanwhile, or an SFU from
/// before the field): the old track ends, the new one is sent.
#[test]
fn a_replacement_published_as_a_new_track_ends_the_old_one() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice.replace_video(FIRST, SECOND, VideoTrackKind::Screen, VideoCodec::H264, layers(2));
  drain(&mut alice);
  answer(&mut alice, 3, screen(51, SECOND, 2), now);
  let outputs = drain(&mut alice);
  assert!(outputs.contains(&unpublish(SHARE)), "{outputs:?}");
  assert!(!outputs.contains(&unpublish(51)), "{outputs:?}");
  assert_ne!(
    alice.send_video(MediaStreamId(51), &video_frame(), now),
    VideoSendOutcome::NotPublished
  );
}

/// The share stopped while its replacement waited for the answer: the stream ends.
#[test]
fn a_share_stopped_before_its_replacement_is_answered_ends() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice.replace_video(FIRST, SECOND, VideoTrackKind::Screen, VideoCodec::H264, layers(2));
  alice.withdraw_video(SECOND);
  drain(&mut alice);
  answer(&mut alice, 3, screen(SHARE, SECOND, 2), now);
  let outputs = drain(&mut alice);
  assert_eq!(outputs, vec![unpublish(SHARE)]);
}

/// Two steps before the first is answered: the stream goes on under the last one, and the
/// first's answer ends nothing.
#[test]
fn two_steps_in_a_row_keep_the_stream() {
  let now = Instant::now();
  let mut alice = sharing(now);
  alice.replace_video(FIRST, SECOND, VideoTrackKind::Screen, VideoCodec::H264, layers(2));
  alice.replace_video(SECOND, THIRD, VideoTrackKind::Screen, VideoCodec::H264, layers(1));
  let outputs = drain(&mut alice);
  assert!(!outputs.iter().any(is_unpublish), "{outputs:?}");
  assert!(
    outputs.iter().any(|output| matches!(
      output,
      EngineOutput::Signal(CallClientMessage::PublishVideo {
        maybe_publication_id: Some(THIRD),
        maybe_replaces: Some(MediaStreamId(SHARE)),
        ..
      })
    )),
    "{outputs:?}"
  );
  answer(&mut alice, 3, screen(SHARE, SECOND, 2), now);
  answer(&mut alice, 4, screen(SHARE, THIRD, 1), now);
  let outputs = drain(&mut alice);
  assert!(!outputs.iter().any(is_unpublish), "{outputs:?}");
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::VideoPublished(screen(
      SHARE, THIRD, 1
    )))),
    "{outputs:?}"
  );
}

/// A viewer keeps the track and its subscription: it hears the new layers, nothing ends or
/// starts, and nothing is asked of the SFU.
#[test]
fn a_viewer_keeps_a_track_that_goes_on_with_other_layers() {
  let now = Instant::now();
  let mut bob = engine_joined(2, now);
  let shared = VideoTrack {
    kind: VideoTrackKind::Screen,
    ..video_track(SHARE, 1, 3)
  };
  answer(&mut bob, 2, shared.clone(), now);
  bob.subscribe_video(MediaStreamId(SHARE), Some(2));
  drain(&mut bob);
  let stepped = VideoTrack {
    layers: layers(2),
    ..shared
  };
  answer(&mut bob, 3, stepped.clone(), now);
  assert_eq!(
    drain(&mut bob),
    vec![EngineOutput::Event(CallEngineEvent::VideoTrackChanged(
      stepped.clone()
    ))]
  );
  // Told again as it is (a rejoin lists it): nothing changes.
  answer(&mut bob, 4, stepped, now);
  assert!(drain(&mut bob).is_empty());
}

/// Alice shares her screen in three layers under [`FIRST`], confirmed as stream [`SHARE`].
fn sharing(now: Instant) -> CallEngine {
  let mut alice = engine_joined(1, now);
  alice.publish_video_adapting_in_place(FIRST, VideoTrackKind::Screen, VideoCodec::H264, layers(3));
  answer(&mut alice, 2, screen(SHARE, FIRST, 3), now);
  drain(&mut alice);
  alice
}

fn screen(stream: u32, publication: VideoPublicationId, layer_count: u8) -> VideoTrack {
  VideoTrack {
    kind: VideoTrackKind::Screen,
    maybe_publication_id: Some(publication),
    ..video_track(stream, 1, layer_count)
  }
}

fn answer(engine: &mut CallEngine, seq: u64, track: VideoTrack, now: Instant) {
  engine
    .handle_signal(event(seq, CallEvent::VideoPublished { track }), now)
    .unwrap();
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
