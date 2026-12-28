//! A camera through the SFU: the presenter captures a test pattern, encodes three simulcast layers
//! (H.264) and publishes them; the viewer watches the track and decodes frames. Also a camera
//! turned off and on again before the SFU confirmed it (#929).

// clippy.toml only relaxes these lints inside #[test] functions; the helpers below are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use teamcraft_media::call_engine::CallEngineEvent;
use teamcraft_media::video::VideoFrame;
use teamcraft_proto::{DeviceId, MediaStreamId, VideoCodec, VideoTrackKind};

use crate::common::client::{id_of, join, test_pattern_camera};
use crate::common::sfu::{RunningSfu, start_sfu};

/// A camera that brings no picture for this long has stopped.
const STALLED_AFTER: Duration = Duration::from_secs(8);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn camera_simulcast_reaches_a_viewer_and_decodes() {
  camera_reaches_the_viewer(Start::WhenSecured).await;
}

/// The desktop turns the camera on right after joining, before the call is end-to-end encrypted:
/// the pictures until then are dropped, the first keyframe among them, and the viewer still gets
/// a picture at once (issue #683), not after the next periodic keyframe (300 frames).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_camera_started_before_the_call_is_secured_reaches_the_viewer() {
  camera_reaches_the_viewer(Start::AtOnce).await;
}

/// Issue #929: the camera goes off and on again within one round trip, before the SFU confirmed
/// the first one. The viewer ends up with one camera tile of the presenter, and it shows
/// pictures: the answer to the stopped camera is unpublished, and the new camera sends on the
/// stream of its own request, not on the other one's (which left a black tile behind).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_camera_restarted_before_the_sfu_confirmed_it_leaves_one_tile_with_pictures() {
  let RunningSfu {
    address: sfu,
    certificate_hash,
    ..
  } = start_sfu();
  let presenter = join(sfu, certificate_hash, 1, &[2]).await;
  let mut viewer = join(sfu, certificate_hash, 2, &[1]).await;

  // Start, stop and start queued back to back: the call task takes them before the SFU's answer
  // to the first start can be back.
  {
    let mut first = pin!(presenter.start_video(test_pattern_camera()));
    let maybe_first = poll_once(first.as_mut()).await;
    presenter.stop_video(VideoTrackKind::Camera);
    presenter.start_video(test_pattern_camera()).await.unwrap();
    match maybe_first {
      Some(result) => result.unwrap(),
      None => first.await.unwrap(),
    }
  }

  let presenter_device: DeviceId = id_of(1);
  let decoded: Arc<Mutex<HashMap<MediaStreamId, usize>>> = Arc::default();
  let mut live: Vec<MediaStreamId> = Vec::new();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
  let has_one_tile_with_pictures = |live: &[MediaStreamId]| {
    live.len() == 1
      && decoded
        .lock()
        .unwrap()
        .get(&live[0])
        .is_some_and(|frames| *frames >= 10)
  };
  while tokio::time::Instant::now() < deadline && !has_one_tile_with_pictures(&live) {
    let Ok(Some(event)) = tokio::time::timeout(Duration::from_millis(10), viewer.next_event()).await else {
      continue;
    };
    match event {
      CallEngineEvent::VideoPublished(track) if track.device_id == presenter_device => {
        live.push(track.stream_id);
        let sink = Arc::clone(&decoded);
        let stream_id = track.stream_id;
        viewer.watch_video(
          stream_id,
          None,
          Box::new(move |_frame| *sink.lock().unwrap().entry(stream_id).or_default() += 1),
        );
      },
      CallEngineEvent::VideoUnpublished(stream_id) => live.retain(|stream| *stream != stream_id),
      _ => {},
    }
  }
  presenter.stop_video(VideoTrackKind::Camera);
  presenter.leave().await.unwrap();
  viewer.leave().await.unwrap();
  let is_done = has_one_tile_with_pictures(&live);
  let frames = decoded.lock().unwrap().clone();
  assert_eq!(
    live.len(),
    1,
    "camera tiles of the presenter: {live:?}, frames: {frames:?}"
  );
  assert!(is_done, "frames: {frames:?}");
}

/// When the presenter starts its camera.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
  WhenSecured,
  AtOnce,
}

async fn camera_reaches_the_viewer(start: Start) {
  let RunningSfu {
    address: sfu,
    certificate_hash,
    ..
  } = start_sfu();
  let mut presenter = join(sfu, certificate_hash, 1, &[2]).await;
  let mut viewer = join(sfu, certificate_hash, 2, &[1]).await;

  let decoded: Arc<Mutex<Vec<VideoFrame>>> = Arc::default();
  let mut is_presenter_secured = false;
  let mut has_started = false;
  // How fast pictures come is the encoder's doing (#2817): only a camera that brings none for a
  // while failed.
  let mut seen = 0;
  let mut stalled_at = tokio::time::Instant::now() + STALLED_AFTER;
  while tokio::time::Instant::now() < stalled_at && seen < 20 {
    if let Ok(Some(event)) = tokio::time::timeout(Duration::from_millis(10), presenter.next_event()).await
      && matches!(event, CallEngineEvent::Secured { .. })
    {
      is_presenter_secured = true;
    }
    if (is_presenter_secured || start == Start::AtOnce) && !has_started {
      presenter.start_video(test_pattern_camera()).await.unwrap();
      has_started = true;
    }
    if let Ok(Some(CallEngineEvent::VideoPublished(track))) =
      tokio::time::timeout(Duration::from_millis(10), viewer.next_event()).await
    {
      assert_eq!(
        (track.kind.clone(), track.codec.clone()),
        (VideoTrackKind::Camera, VideoCodec::H264)
      );
      assert_eq!(track.layers.len(), 3);
      let sink = Arc::clone(&decoded);
      viewer.watch_video(
        track.stream_id,
        None,
        Box::new(move |frame| sink.lock().unwrap().push(frame)),
      );
    }
    let now_decoded = decoded.lock().unwrap().len();
    if now_decoded > seen {
      seen = now_decoded;
      stalled_at = tokio::time::Instant::now() + STALLED_AFTER;
    }
  }
  presenter.stop_video(VideoTrackKind::Camera);
  presenter.leave().await.unwrap();
  viewer.leave().await.unwrap();
  let decoded = decoded.lock().unwrap();
  assert!(decoded.len() >= 20, "{} frames decoded", decoded.len());
  // The SFU starts a receiver on a layer its (initial) estimate allows; any of the three is fine.
  let resolution = decoded.last().unwrap().resolution();
  assert!([320, 640, 1280].contains(&resolution.width), "{resolution:?}");
}

/// Polls `future` once, which sends the command it starts with; its output if that was all.
async fn poll_once<F: Future>(mut future: Pin<&mut F>) -> Option<F::Output> {
  std::future::poll_fn(|context| match future.as_mut().poll(context) {
    Poll::Ready(output) => Poll::Ready(Some(output)),
    Poll::Pending => Poll::Ready(None),
  })
  .await
}
