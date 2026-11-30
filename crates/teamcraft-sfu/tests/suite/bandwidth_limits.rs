//! A camera call through links of limited bandwidth (issue #939): the picture follows the
//! bandwidth down and back up and never stalls for long.
//!
//! Each client reaches a real SFU through a relay that can shape its uplink or downlink like a
//! bottleneck (`common::relay`): packets leave at the link's rate, wait in a queue of at most
//! 250 ms and are dropped when it is full. The presenter sends a busy 720p camera (moving shapes and
//! sensor noise, so OpenH264 uses its whole bitrate) with the desktop's layers.
//!
//! - Uplink: the presenter's uplink is limited to 500 kbit/s, then 2 Mbit/s, then not at all.
//!   The presenter drops to the middle layer (not the smallest: the top sent layer gives up
//!   bitrate before resolution), the viewer's picture never stalls for long, and the top layer is
//!   back once the uplink carries it.
//! - Downlink: one of two viewers gets 500 kbit/s, then no limit. The SFU gives it a lower layer
//!   and the top one again once the limit is lifted; the other viewer keeps 720p throughout.
//!
//! The first limit is a sudden drop (#1218): the limited viewer's picture, stalled or late, gets
//! no older than [`MAX_PICTURE_AGE_AFTER_DROP`] until the lower layer shows.
//!
//! Each run starts once every viewer has the top layer (seconds on a laptop, about ten on a CI
//! runner). The thresholds leave room for slow CI runners (debug builds, other tests in
//! parallel): the measurements on a laptop (ARCHITECTURE.md §6.5) are well within them. Where a
//! loaded machine delays the viewers' pictures by seconds (QUIC's send buffer and congestion
//! window, the decoder's queue), layers are judged by what the presenter sends and the SFU asks
//! for. Eight copies of the suite in parallel pass.
//!
//! `measure_camera_under_bandwidth_limits` (ignored) prints the timeline per second of both:
//! the link's limit, what the viewers decoded (pictures, size, PSNR, longest gap), what the
//! presenter encoded per layer, the layers it sent and its uplink estimate.

// clippy.toml only relaxes these lints inside #[test] functions; the helpers below are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::net::{Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use teamcraft_media::audio_io::AudioSource;
use teamcraft_media::bwe::BweConfig;
use teamcraft_media::call_engine::{CallEngineConfig, CallEngineEvent};
use teamcraft_media::call_native::{NativeCall, NativeCallConfig};
use teamcraft_media::video::{VideoFrame, VideoResolution, simulcast_layers};
use teamcraft_media::video_codec::{EncodedPicture, VideoCodecError, VideoEncoder};
use teamcraft_media::video_pipeline::{EncoderFactory, VideoSendConfig, software_encoders};
use teamcraft_proto::{AudioCodec, DeviceId, MediaCapabilities, VideoCodec, VideoTrackKind};
use teamcraft_sfu::auth::DevTokenVerifier;
use teamcraft_sfu::config::SfuConfig;
use teamcraft_sfu::server::{CALL_PATH, Sfu};
use wtransport::Identity;

use crate::common::busy_camera::{BusyCamera, FRAMERATE, HD};
use crate::common::relay::Relay;

/// The desktop's camera of a 720p camera: three layers from 1.5 Mbit/s (apps/desktop's
/// `camera_layers`), at the busy camera's size and rate.
const CAMERA_BITRATE_BPS: u32 = 1_500_000;
/// The limits of the uplink test, in order, after the warm-up; `None` lifts the limit. A step
/// lasts its time after the presenter's video, held for its voice, goes again.
const UPLINK_STEPS: [(Option<u64>, Duration); 3] = [
  (Some(500_000), Duration::from_secs(12)),
  (Some(2_000_000), Duration::from_secs(10)),
  (None, Duration::from_secs(14)),
];
/// The limits of the limited viewer's downlink, in order, after the warm-up.
const DOWNLINK_STEPS: [(Option<u64>, Duration); 2] = [
  (Some(500_000), Duration::from_secs(10)),
  (None, Duration::from_secs(14)),
];
/// The warm-up without a limit lasts until every viewer decoded the top layer (a few seconds on
/// a laptop, about nine on a CI runner), and this long after it.
const WARM_UP_AFTER_TOP_LAYER: Duration = Duration::from_secs(2);
/// The top layer has to reach every viewer within this time without a limit.
const WARM_UP_DEADLINE: Duration = Duration::from_secs(60);
/// The longest the picture of a viewer whose link isn't limited may stand still.
const MAX_STALL: Duration = Duration::from_secs(2);
/// The longest the picture behind a limited link may stand still, also when the limit sets in:
/// under 1 s on a laptop (2.2 to 3.4 s before #939), up to 4 s with eight copies of the suite in
/// parallel. There QUIC's congestion window collapses after the loss (and before #1218 its send
/// buffer, 1 MiB of datagrams, delivered seconds of the old layer before the new one). Time the
/// presenter holds its video for its voice doesn't count (`Timeline::held_between`, #2218): since
/// #1871 the sudden drop holds it for seconds, and longer on a loaded runner.
const MAX_STALL_LIMITED: Duration = Duration::from_secs(5);
/// How long after a limit sets in the layers may still be settling.
const SETTLE: Duration = Duration::from_secs(3);
/// How old the limited viewer's picture may get after the sudden drop to the first limit (from
/// about 2.3 Mbit/s of the three layers), until the lower layer shows (#1218): a stall and pictures
/// that come late both count. With eight copies of both tests in parallel on a laptop, 0.9–1.7 s
/// in a debug build (0.8–2.1 s before the send queue of `teamcraft_media::quic_send`), most of it
/// the estimators' reaction (about half a second) and the bottleneck's queue; more than twice that
/// is left for a slow CI runner.
const MAX_PICTURE_AGE_AFTER_DROP: Duration = Duration::from_secs(4);
/// The last stretch of a run, by when the top layer has to be back (judged by what the presenter
/// sends and the SFU asks for: on a loaded machine the viewer's pictures come late out of QUIC's
/// send buffer and its decoder's queue).
const FINAL_STRETCH: Duration = Duration::from_secs(3);
/// Bounds the steps before the camera starts (securing).
const STEP_DEADLINE: Duration = Duration::from_secs(10);
/// How much longer than its duration a step may last while the presenter's video is held for
/// its voice: the hold has to end by then (judged by [`Timeline::is_held_at_the_end`]).
const MAX_HOLD: Duration = Duration::from_secs(30);

/// The presenter's uplink is limited to 500 kbit/s, then 2 Mbit/s, then not at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_camera_follows_a_limited_uplink_down_and_back_up() {
  let timeline = run(Limited::PresenterUplink, &UPLINK_STEPS).await;
  let summary = timeline.summary();
  println!("{summary}");
  let viewer = 0;
  let limited = timeline.steps[1].0;
  let lifted = timeline.steps[2].0;
  assert!(
    timeline.share_of_hd(viewer, Duration::ZERO, limited) > 0.0,
    "the top layer never reached the viewer before the limit:\n{summary}"
  );
  // A hold for the voice is no stall of the layers (`Timeline::held_between`), but it has to end.
  timeline.assert_no_stall(viewer, MAX_STALL_LIMITED, &summary);
  assert!(
    !timeline.is_held_at_the_end(),
    "the presenter's video was still held for its voice at the end:\n{summary}"
  );
  timeline.assert_recovers_from_the_drop(viewer, &summary);
  // Down, but not to the smallest layer: the top sent layer gives up bitrate first. Judged by
  // what the presenter sent: on a laptop the viewer gets the middle layer throughout, but on a
  // loaded machine QUIC's send buffer may deliver the old top layer's pictures for seconds. From
  // when the video goes again after a hold for the voice: the layers come back from the lowest.
  let settled = timeline.video_free_since(limited, lifted) + SETTLE;
  assert!(
    settled < lifted,
    "the presenter's video was held for its voice through the 500 kbit/s step:\n{summary}"
  );
  // Pictures, not bits: a probe of the top layer can outweigh seconds of the middle one in bits
  // on a machine that encodes few pictures.
  let top_pictures = timeline.encoded_pictures(HD.width, settled, lifted);
  let middle_pictures = timeline.encoded_pictures(640, settled, lifted);
  assert!(
    middle_pictures > 0,
    "the middle layer wasn't sent at 500 kbit/s:\n{summary}"
  );
  assert!(
    top_pictures < middle_pictures,
    "the top layer ({top_pictures} pictures) went on at 500 kbit/s:\n{summary}"
  );
  let dropped = timeline.dropped_share(settled, lifted);
  assert!(
    dropped < 0.1,
    "{dropped:.2} of the packets dropped at 500 kbit/s:\n{summary}"
  );
  // Back up: the top layer at 70 % of its bitrate or more by the end (the last step to all of it
  // may still wait for its hold).
  let end = timeline.end();
  let final_top = timeline.encoded_kbit(HD.width, end.saturating_sub(FINAL_STRETCH), end);
  let final_middle = timeline.encoded_kbit(640, end.saturating_sub(FINAL_STRETCH), end);
  assert!(
    final_top > final_middle && timeline.last_top_layer_bitrate() >= CAMERA_BITRATE_BPS * 7 / 10,
    "the top layer isn't back by the end:\n{summary}"
  );
}

/// One of two viewers gets 500 kbit/s, then no limit; the other one is unaffected.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_limited_viewer_gets_a_lower_layer_and_the_other_viewer_keeps_the_top_one() {
  let timeline = run(Limited::ViewerDownlink, &DOWNLINK_STEPS).await;
  let summary = timeline.summary();
  println!("{summary}");
  let (limited_viewer, other_viewer) = (0, 1);
  let limited = timeline.steps[1].0;
  let lifted = timeline.steps[2].0;
  for viewer in [limited_viewer, other_viewer] {
    assert!(
      timeline.share_of_hd(viewer, Duration::ZERO, limited) > 0.0,
      "the top layer never reached viewer {viewer} before the limit:\n{summary}"
    );
  }
  timeline.assert_no_stall(limited_viewer, MAX_STALL_LIMITED, &summary);
  timeline.assert_recovers_from_the_drop(limited_viewer, &summary);
  timeline.assert_no_stall(other_viewer, MAX_STALL, &summary);
  // The SFU moved the limited viewer to a lower layer (judged by what it asked the presenter
  // for: the viewer's pictures may come late out of QUIC's send buffer on a loaded machine).
  assert!(
    timeline.was_lower_layer_needed(limited, lifted),
    "the SFU kept the limited viewer on the top layer:\n{summary}"
  );
  let dropped = timeline.dropped_share(limited + SETTLE, lifted);
  assert!(
    dropped < 0.1,
    "{dropped:.2} of the packets dropped at 500 kbit/s:\n{summary}"
  );
  // Back up: once the limit is lifted, the SFU forwards the top layer to both viewers again.
  assert!(
    timeline.is_only_top_layer_needed_at_the_end(limited),
    "the SFU didn't move the limited viewer back to the top layer:\n{summary}"
  );
  let first_hd = timeline.decoded[other_viewer]
    .iter()
    .find(|picture| picture.resolution == HD)
    .map_or(Duration::MAX, |picture| picture.at);
  let other = timeline.share_of_hd(other_viewer, first_hd, timeline.end());
  assert!(
    other > 0.95,
    "the other viewer got {other:.2} of its pictures at 720p:\n{summary}"
  );
}

/// Prints the timelines of the uplink and the downlink test.
/// `cargo test --release -p teamcraft-sfu --test suite measure_camera_under_bandwidth_limits --
/// --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement: prints timelines, takes about a minute and a half"]
async fn measure_camera_under_bandwidth_limits() {
  let uplink = run(Limited::PresenterUplink, &UPLINK_STEPS).await;
  println!("== presenter uplink limited\n{}", uplink.summary());
  let downlink = run(Limited::ViewerDownlink, &DOWNLINK_STEPS).await;
  println!("== first viewer's downlink limited\n{}", downlink.summary());
}

/// Which link the steps limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Limited {
  PresenterUplink,
  /// The first of two viewers' downlink.
  ViewerDownlink,
}

/// What happened, timed from the start of the run.
#[derive(Debug, Default)]
struct Timeline {
  /// When each step's limit took effect.
  steps: Vec<(Duration, Option<u64>)>,
  /// When the last step ended.
  maybe_end: Option<Duration>,
  /// Per viewer, what it decoded.
  decoded: Vec<Vec<Decoded>>,
  encoded: Vec<Encoded>,
  /// What the presenter heard: the layers it encodes, its uplink estimate.
  heard: Vec<(Duration, Heard)>,
  /// The limited link: (when, bytes, whether dropped).
  link: Vec<(Duration, usize, bool)>,
  /// Per viewer, when the SFU said it holds the viewer's video back for its voice or lets it go
  /// (`CallEngineEvent::VideoYieldedForVoice`, #1891).
  yielded: Vec<Vec<(Duration, bool)>>,
}

#[derive(Debug, Clone)]
enum Heard {
  LayersNeeded(Vec<u8>),
  LayerBitrates(Vec<(u8, u32)>),
  UplinkEstimate(u32),
  /// The presenter held its video for its voice (#1871), or let it go.
  HeldForVoice(bool),
}

#[derive(Debug, Clone, Copy)]
struct Decoded {
  at: Duration,
  /// When the camera delivered the picture.
  captured: Duration,
  resolution: VideoResolution,
  /// Luma PSNR against the camera's picture at its size (a lower layer scaled up), for every
  /// fifth picture.
  maybe_psnr_db: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
struct Encoded {
  at: Duration,
  width: u16,
  bytes: usize,
  is_keyframe: bool,
}

/// Runs a camera call with `limited` following `steps`.
async fn run(limited: Limited, steps: &[(Option<u64>, Duration)]) -> Timeline {
  let (port, certificate_hash) = start_sfu().await;
  let sfu = SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port);
  let start = Instant::now();
  let relay = Relay::start(sfu, start);
  let (presenter_address, first_viewer_address) = match limited {
    Limited::PresenterUplink => (relay.address, sfu),
    Limited::ViewerDownlink => (sfu, relay.address),
  };
  let link = match limited {
    Limited::PresenterUplink => relay.to_sfu.clone(),
    Limited::ViewerDownlink => relay.to_client.clone(),
  };
  let viewer_count = match limited {
    Limited::PresenterUplink => 1,
    Limited::ViewerDownlink => 2,
  };
  let others: Vec<i64> = (2..2 + viewer_count).collect();
  let mut presenter = join(presenter_address, certificate_hash, 1, &others).await;
  let mut viewers = Vec::new();
  for (index, device) in others.iter().enumerate() {
    let address = if index == 0 { first_viewer_address } else { sfu };
    let mut roster: Vec<i64> = others.iter().copied().filter(|other| other != device).collect();
    roster.push(1);
    viewers.push(join(address, certificate_hash, *device, &roster).await);
  }
  wait_until_secured(&mut presenter).await;
  for viewer in &mut viewers {
    wait_until_secured(viewer).await;
  }

  let camera = BusyCamera::new(start);
  let pictures = camera.pictures();
  let shown = camera.shown();
  let encoded: Arc<Mutex<Vec<Encoded>>> = Arc::default();
  let config = VideoSendConfig {
    maybe_layer_plan: None,
    kind: VideoTrackKind::Camera,
    capture: Box::new(camera),
    layers: simulcast_layers(HD, FRAMERATE, CAMERA_BITRATE_BPS, 3),
    // OpenH264 on every platform: VideoToolbox keeps this picture far below its bitrate (720p at
    // about 140 kbit/s), so no limit here would limit it.
    encoders: counting(software_encoders(), start, Arc::clone(&encoded)),
    maybe_filter: None,
    maybe_picture_tap: None,
    maybe_idle_refresh: None,
    maybe_screen_profile: None,
  };
  presenter.start_video(config).await.unwrap();

  let is_done = Arc::new(AtomicBool::new(false));
  let heard: Arc<Mutex<Vec<(Duration, Heard)>>> = Arc::default();
  let presenter_task = tokio::spawn(listen_as_presenter(
    presenter,
    start,
    Arc::clone(&heard),
    Arc::clone(&is_done),
  ));
  let mut viewer_tasks = Vec::new();
  let mut decoded = Vec::new();
  let mut yielded = Vec::new();
  for viewer in viewers {
    let sink: Arc<Mutex<Vec<Decoded>>> = Arc::default();
    decoded.push(Arc::clone(&sink));
    let yielded_sink: Arc<Mutex<Vec<(Duration, bool)>>> = Arc::default();
    yielded.push(Arc::clone(&yielded_sink));
    viewer_tasks.push(tokio::spawn(watch_as_viewer(
      viewer,
      start,
      Watching {
        sink,
        pictures: Arc::clone(&pictures),
        shown: Arc::clone(&shown),
        yielded: yielded_sink,
      },
      Arc::clone(&is_done),
    )));
  }

  // Without a limit until every viewer has the top layer: how long that takes depends on the
  // machine far more than on the network.
  let mut timeline_steps = vec![(start.elapsed(), None)];
  let warm_up_deadline = tokio::time::Instant::now() + WARM_UP_DEADLINE;
  while tokio::time::Instant::now() < warm_up_deadline
    && !decoded.iter().all(|sink| {
      sink
        .lock()
        .unwrap()
        .iter()
        .any(|picture| picture.resolution == HD)
    })
  {
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  tokio::time::sleep(WARM_UP_AFTER_TOP_LAYER).await;
  for (maybe_limit, duration) in steps {
    link.set_limit(*maybe_limit);
    let step_start = start.elapsed();
    timeline_steps.push((step_start, *maybe_limit));
    // The layers get the step's time once the presenter's video goes again: a hold for its voice
    // (#1871) takes seconds, and how many depends on the machine (`Timeline::held_between`).
    let deadline = tokio::time::Instant::now() + *duration + MAX_HOLD;
    loop {
      let now = start.elapsed();
      let free_since = video_free_since(&heard.lock().unwrap(), step_start, now);
      if now >= free_since + *duration || tokio::time::Instant::now() >= deadline {
        break;
      }
      tokio::time::sleep(Duration::from_millis(100)).await;
    }
  }
  let end = start.elapsed();
  is_done.store(true, Ordering::Relaxed);
  let presenter = presenter_task.await.unwrap();
  presenter.stop_video(VideoTrackKind::Camera);
  presenter.leave().await.unwrap();
  for task in viewer_tasks {
    task.await.unwrap().leave().await.unwrap();
  }
  let decoded = decoded.iter().map(|sink| sink.lock().unwrap().clone()).collect();
  let yielded = yielded.iter().map(|sink| sink.lock().unwrap().clone()).collect();
  let encoded = encoded.lock().unwrap().clone();
  let heard = heard.lock().unwrap().clone();
  let link = link.log.lock().unwrap().clone();
  Timeline {
    steps: timeline_steps,
    maybe_end: Some(end),
    decoded,
    encoded,
    heard,
    link,
    yielded,
  }
}

/// Records the presenter's layers and estimates until `is_done`.
async fn listen_as_presenter(
  mut presenter: NativeCall,
  start: Instant,
  heard: Arc<Mutex<Vec<(Duration, Heard)>>>,
  is_done: Arc<AtomicBool>,
) -> NativeCall {
  while !is_done.load(Ordering::Relaxed) {
    let maybe_heard = match tokio::time::timeout(Duration::from_millis(20), presenter.next_event()).await {
      Ok(Some(CallEngineEvent::LayersNeeded { layers, .. })) => Some(Heard::LayersNeeded(layers)),
      Ok(Some(CallEngineEvent::LayerBitrates { bitrates, .. })) => Some(Heard::LayerBitrates(bitrates)),
      Ok(Some(CallEngineEvent::UplinkEstimate { bps, .. })) => Some(Heard::UplinkEstimate(bps)),
      Ok(Some(CallEngineEvent::VideoHeldForVoice(is_held))) => Some(Heard::HeldForVoice(is_held)),
      _ => None,
    };
    if let Some(event) = maybe_heard {
      heard.lock().unwrap().push((start.elapsed(), event));
    }
  }
  presenter
}

/// What a viewer needs to judge its pictures.
struct Watching {
  sink: Arc<Mutex<Vec<Decoded>>>,
  pictures: Arc<Vec<VideoFrame>>,
  shown: Arc<Mutex<BTreeMap<u64, usize>>>,
  /// When the SFU told the viewer its video yields to its voice, or stops doing so.
  yielded: Arc<Mutex<Vec<(Duration, bool)>>>,
}

/// Watches the presenter's camera (top layer asked for, as the desktop's large tile) until
/// `is_done`.
async fn watch_as_viewer(
  mut viewer: NativeCall,
  start: Instant,
  watching: Watching,
  is_done: Arc<AtomicBool>,
) -> NativeCall {
  let Watching {
    sink,
    pictures,
    shown,
    yielded,
  } = watching;
  let mut watching = Some((sink, pictures, shown));
  while !is_done.load(Ordering::Relaxed) {
    let maybe_event = tokio::time::timeout(Duration::from_millis(20), viewer.next_event())
      .await
      .ok()
      .flatten();
    if let Some(CallEngineEvent::VideoYieldedForVoice(is_yielded)) = maybe_event {
      yielded.lock().unwrap().push((start.elapsed(), is_yielded));
    }
    if let Some(CallEngineEvent::VideoPublished(track)) = maybe_event
      && track.kind == VideoTrackKind::Camera
      && let Some((sink, pictures, shown)) = watching.take()
    {
      let mut count = 0usize;
      viewer.watch_video(
        track.stream_id,
        None,
        Box::new(move |frame| {
          let at = start.elapsed();
          count += 1;
          let resolution = frame.resolution();
          let maybe_psnr_db = count.is_multiple_of(5).then(|| {
            let index = shown_at(&shown.lock().unwrap(), frame.timestamp_us());
            // As a large tile shows it: a lower layer scaled up.
            luma_psnr(&pictures[index], &frame.scaled(HD).unwrap())
          });
          sink.lock().unwrap().push(Decoded {
            at,
            captured: Duration::from_micros(frame.timestamp_us()),
            resolution,
            maybe_psnr_db,
          });
        }),
      );
    }
  }
  viewer
}

impl Timeline {
  /// When the last step ended.
  fn end(&self) -> Duration {
    self.maybe_end.unwrap_or_default()
  }

  /// Pictures `viewer` decoded from `from` to `to`.
  fn decoded_between(&self, viewer: usize, from: Duration, to: Duration) -> impl Iterator<Item = &Decoded> {
    self.decoded[viewer]
      .iter()
      .filter(move |picture| picture.at >= from && picture.at < to)
  }

  /// The share of `viewer`'s pictures from `from` to `to` that are 720p.
  fn share_of_hd(&self, viewer: usize, from: Duration, to: Duration) -> f64 {
    self.share_where(viewer, from, to, |picture| picture.resolution == HD)
  }

  fn share_where(
    &self,
    viewer: usize,
    from: Duration,
    to: Duration,
    is_counted: impl Fn(&Decoded) -> bool,
  ) -> f64 {
    let (counted, all) = self
      .decoded_between(viewer, from, to)
      .fold((0usize, 0usize), |(counted, all), picture| {
        (counted + usize::from(is_counted(picture)), all + 1)
      });
    if all == 0 {
      return 0.0;
    }
    counted as f64 / all as f64
  }

  /// The share of the packets on the limited link from `from` to `to` that its queue dropped.
  fn dropped_share(&self, from: Duration, to: Duration) -> f64 {
    let (dropped, all) = self
      .link
      .iter()
      .filter(|(at, _, _)| *at >= from && *at < to)
      .fold((0usize, 0usize), |(dropped, all), (_, _, is_dropped)| {
        (dropped + usize::from(*is_dropped), all + 1)
      });
    if all == 0 {
      return 0.0;
    }
    dropped as f64 / all as f64
  }

  /// Whether the presenter was asked for a layer below the top one from `from` to `to`.
  fn was_lower_layer_needed(&self, from: Duration, to: Duration) -> bool {
    self.heard.iter().any(|(at, heard)| {
      *at >= from
        && *at < to
        && matches!(heard, Heard::LayersNeeded(layers) if layers.iter().any(|layer| *layer < 2))
    })
  }

  /// How many pictures the presenter encoded on the layer `width` wide from `from` to `to`.
  fn encoded_pictures(&self, width: u16, from: Duration, to: Duration) -> usize {
    self
      .encoded
      .iter()
      .filter(|picture| picture.width == width && picture.at >= from && picture.at < to)
      .count()
  }

  /// What the presenter encoded on the layer `width` wide from `from` to `to`, in kbit.
  fn encoded_kbit(&self, width: u16, from: Duration, to: Duration) -> usize {
    self
      .encoded
      .iter()
      .filter(|picture| picture.width == width && picture.at >= from && picture.at < to)
      .map(|picture| picture.bytes * 8 / 1000)
      .sum()
  }

  /// `viewer`'s picture never stood still for longer than `max_stall` from the end of the
  /// warm-up to the end, besides the time the presenter held its video for its voice
  /// ([`Self::held_between`]).
  fn assert_no_stall(&self, viewer: usize, max_stall: Duration, summary: &str) {
    let warmed_up = self.steps.get(1).map_or(Duration::ZERO, |(at, _)| *at);
    let decoded: Vec<&Decoded> = self.decoded[viewer]
      .iter()
      .skip_while(|picture| picture.at < warmed_up)
      .collect();
    assert!(!decoded.is_empty(), "viewer {viewer} decoded nothing:\n{summary}");
    let longest = decoded
      .windows(2)
      .map(|pair| (pair[0].at, pair[1].at))
      .chain(decoded.last().map(|last| (last.at, self.end())))
      .map(|(from, to)| {
        let stall = to
          .saturating_sub(from)
          .saturating_sub(self.held_between(from, to))
          .saturating_sub(self.yielded_between(viewer, from, to));
        (stall, to)
      })
      .max_by_key(|(stall, _)| *stall)
      .unwrap_or_default();
    assert!(
      longest.0 <= max_stall,
      "viewer {viewer}'s picture stood still for {:?} besides holds for the voice, until {:?}:\n{summary}",
      longest.0,
      longest.1
    );
  }

  /// How long the presenter held its video for its voice (#1871) from `from` to `to`. The sudden
  /// drop loses the voice in the bottleneck's queue, and the video waits until a probe proved room
  /// for both (#1893). How long that takes depends on the machine: on a loaded runner the voice
  /// guard's probes go out in bunches that the queue drops, and each failed one holds the video
  /// again (9 to 15 s instead of about 5). The voice guard's own tests judge the hold
  /// (`thin_uplink`, `teamcraft_media::voice_guard`); this one judges the picture around it.
  fn held_between(&self, from: Duration, to: Duration) -> Duration {
    let overlap = |since: Duration, until: Duration| until.min(to).saturating_sub(since.max(from));
    let mut held = Duration::ZERO;
    let mut maybe_since: Option<Duration> = None;
    for (at, heard) in &self.heard {
      let Heard::HeldForVoice(is_held) = heard else {
        continue;
      };
      match (maybe_since, *is_held) {
        (None, true) => maybe_since = Some(*at),
        (Some(since), false) => {
          held += overlap(since, *at);
          maybe_since = None;
        },
        _ => {},
      }
    }
    held + maybe_since.map_or(Duration::ZERO, |since| overlap(since, self.end()))
  }

  /// How long the SFU held `viewer`'s video back for its voice from `from` to `to`
  /// (`CallEngineEvent::VideoYieldedForVoice`). A link that drops suddenly loses the voice in the
  /// bottleneck's queue; the SFU then yields the video until it knows the link carries both
  /// (#1871), and how long that takes depends on the machine: 4.3 s on a laptop under load and up
  /// to 5.05 s on a CI runner, against a limit of 5 s (#2487). The SFU said why the picture stood
  /// still, so that time is no stall of the layers; the voice guard's own tests judge the hold.
  fn yielded_between(&self, viewer: usize, from: Duration, to: Duration) -> Duration {
    let overlap = |since: Duration, until: Duration| until.min(to).saturating_sub(since.max(from));
    let mut yielded = Duration::ZERO;
    let mut maybe_since: Option<Duration> = None;
    for (at, is_yielded) in &self.yielded[viewer] {
      match (maybe_since, *is_yielded) {
        (None, true) => maybe_since = Some(*at),
        (Some(since), false) => {
          yielded += overlap(since, *at);
          maybe_since = None;
        },
        _ => {},
      }
    }
    yielded + maybe_since.map_or(Duration::ZERO, |since| overlap(since, self.end()))
  }

  /// From when the presenter's video went from `from` to `to`: `from`, or when the last hold for
  /// its voice that reached into that time ended.
  fn video_free_since(&self, from: Duration, to: Duration) -> Duration {
    video_free_since(&self.heard, from, to)
  }

  /// Whether the presenter's video was still held for its voice when the run ended.
  fn is_held_at_the_end(&self) -> bool {
    self
      .heard
      .iter()
      .rev()
      .find_map(|(_, heard)| match heard {
        Heard::HeldForVoice(is_held) => Some(*is_held),
        _ => None,
      })
      .unwrap_or(false)
  }

  /// How old the picture on `viewer`'s screen got from `from` to `to` at most (now less when the
  /// camera delivered it), and when: a stall and pictures that come late both count. It is
  /// oldest just before the next picture is decoded, or at `to`.
  fn oldest_picture(&self, viewer: usize, from: Duration, to: Duration) -> (Duration, Duration) {
    let decoded = &self.decoded[viewer];
    let mut oldest = (Duration::ZERO, from);
    let mut maybe_shown: Option<&Decoded> = decoded.iter().take_while(|picture| picture.at <= from).last();
    for picture in decoded
      .iter()
      .filter(|picture| picture.at > from && picture.at <= to)
    {
      if let Some(shown) = maybe_shown {
        let age = picture.at.saturating_sub(shown.captured);
        if age > oldest.0 {
          oldest = (age, picture.at);
        }
      }
      maybe_shown = Some(picture);
    }
    if let Some(shown) = maybe_shown {
      let age = to.saturating_sub(shown.captured);
      if age > oldest.0 {
        oldest = (age, to);
      }
    }
    oldest
  }

  /// `viewer`'s picture got no older than [`MAX_PICTURE_AGE_AFTER_DROP`] after the sudden drop
  /// to the first limit, while the layers settle.
  fn assert_recovers_from_the_drop(&self, viewer: usize, summary: &str) {
    let dropped = self.steps.get(1).map_or(Duration::ZERO, |(at, _)| *at);
    let (oldest, at) = self.oldest_picture(viewer, dropped, dropped + SETTLE);
    assert!(
      oldest <= MAX_PICTURE_AGE_AFTER_DROP,
      "viewer {viewer}'s picture got {oldest:?} old until {at:?} after the drop at {dropped:?}:\n{summary}"
    );
  }

  /// Whether the presenter was last asked for the top layer only, after `from`: every viewer
  /// gets it.
  fn is_only_top_layer_needed_at_the_end(&self, from: Duration) -> bool {
    self
      .heard
      .iter()
      .rev()
      .find_map(|(at, heard)| match heard {
        Heard::LayersNeeded(layers) => Some(*at >= from && layers.as_slice() == [2]),
        _ => None,
      })
      .unwrap_or(false)
  }

  /// The bitrate the presenter's top layer was last told to encode at (its whole one if never).
  fn last_top_layer_bitrate(&self) -> u32 {
    self
      .heard
      .iter()
      .rev()
      .find_map(|(_, heard)| match heard {
        Heard::LayerBitrates(bitrates) => bitrates.iter().map(|(_, bps)| *bps).max(),
        _ => None,
      })
      .unwrap_or(CAMERA_BITRATE_BPS)
  }

  /// One line per second: the link's limit and what crossed it, each viewer's pictures, the
  /// presenter's output per layer, the layers it sent and its uplink estimate.
  fn summary(&self) -> String {
    let seconds = self
      .steps
      .iter()
      .map(|(at, _)| at.as_secs() + 10)
      .max()
      .unwrap_or(0)
      .max(
        self
          .encoded
          .iter()
          .map(|picture| picture.at.as_secs())
          .max()
          .unwrap_or(0),
      );
    let mut out = String::from(
      "  s  limit  link kbit/s (dropped) | viewers: pictures size PSNR, longest gap ms, oldest picture ms | encoded kbit/s per layer width (keyframes) | layers sent, uplink estimate kbit/s\n",
    );
    for second in 0..=seconds {
      let maybe_limit = self
        .steps
        .iter()
        .rev()
        .find(|(at, _)| at.as_secs() <= second)
        .and_then(|(_, maybe_limit)| *maybe_limit);
      let limit = maybe_limit.map_or("-".to_string(), |bps| format!("{}k", bps / 1000));
      let (sent, dropped) = self.link.iter().filter(|(at, _, _)| at.as_secs() == second).fold(
        (0, 0),
        |(sent, dropped), (_, bytes, is_dropped)| {
          if *is_dropped {
            (sent, dropped + 1)
          } else {
            (sent + bytes, dropped)
          }
        },
      );
      let viewers: Vec<String> = self
        .decoded
        .iter()
        .map(|decoded| viewer_second(decoded, second))
        .collect();
      let mut by_layer: BTreeMap<u16, (usize, usize)> = BTreeMap::new();
      for picture in self
        .encoded
        .iter()
        .filter(|picture| picture.at.as_secs() == second)
      {
        let entry = by_layer.entry(picture.width).or_default();
        entry.0 += picture.bytes;
        entry.1 += usize::from(picture.is_keyframe);
      }
      let encoded: Vec<String> = by_layer
        .iter()
        .map(|(width, (bytes, keyframes))| format!("{width}: {} ({keyframes})", bytes * 8 / 1000))
        .collect();
      let mut presenter = Vec::new();
      let mut maybe_range: Option<(u32, u32)> = None;
      let close = |presenter: &mut Vec<String>, maybe_range: &mut Option<(u32, u32)>| match maybe_range.take()
      {
        Some((low, high)) if low / 1000 == high / 1000 => presenter.push(format!("{}", low / 1000)),
        Some((low, high)) => presenter.push(format!("{}-{}", low / 1000, high / 1000)),
        None => {},
      };
      for (_, heard) in self.heard.iter().filter(|(at, _)| at.as_secs() == second) {
        match heard {
          Heard::LayersNeeded(layers) => {
            close(&mut presenter, &mut maybe_range);
            presenter.push(format!("{layers:?}"));
          },
          Heard::LayerBitrates(bitrates) => {
            close(&mut presenter, &mut maybe_range);
            let kbps: Vec<u32> = bitrates.iter().map(|(_, bps)| bps / 1000).collect();
            presenter.push(format!("kbit/s {kbps:?}"));
          },
          Heard::UplinkEstimate(bps) => {
            let (low, high) = maybe_range.unwrap_or((*bps, *bps));
            maybe_range = Some((low.min(*bps), high.max(*bps)));
          },
          Heard::HeldForVoice(is_held) => {
            close(&mut presenter, &mut maybe_range);
            presenter.push(if *is_held {
              "held".to_owned()
            } else {
              "let go".to_owned()
            });
          },
        }
      }
      close(&mut presenter, &mut maybe_range);
      let _ = writeln!(
        out,
        "{second:3}  {limit:>5}  {:>5} ({dropped:>3}) | {} | {:<40} | {}",
        sent * 8 / 1000,
        viewers.join(" | "),
        encoded.join(", "),
        presenter.join(" ")
      );
    }
    out
  }
}

/// From when the presenter's video went from `from` up to `now`, by what it `heard`: `from`, or
/// when its last hold for its voice ended, or `now` while it is held.
fn video_free_since(heard: &[(Duration, Heard)], from: Duration, now: Duration) -> Duration {
  let maybe_last = heard
    .iter()
    .filter(|(at, _)| *at <= now)
    .rev()
    .find_map(|(at, heard)| match heard {
      Heard::HeldForVoice(is_held) => Some((*at, *is_held)),
      _ => None,
    });
  match maybe_last {
    Some((_, true)) => now,
    Some((at, false)) => at.max(from),
    None => from,
  }
}

/// One viewer's pictures in `second`: count, size(s), mean PSNR and the longest gap before a
/// picture.
fn viewer_second(decoded: &[Decoded], second: u64) -> String {
  let in_second: Vec<(usize, &Decoded)> = decoded
    .iter()
    .enumerate()
    .filter(|(_, picture)| picture.at.as_secs() == second)
    .collect();
  if in_second.is_empty() {
    return format!("{:<36}", "none");
  }
  let mut sizes: Vec<String> = Vec::new();
  for (_, picture) in &in_second {
    let size = format!("{}x{}", picture.resolution.width, picture.resolution.height);
    if !sizes.contains(&size) {
      sizes.push(size);
    }
  }
  let psnrs: Vec<f64> = in_second
    .iter()
    .filter_map(|(_, picture)| picture.maybe_psnr_db)
    .collect();
  let psnr = if psnrs.is_empty() {
    "-".to_string()
  } else {
    format!("{:.1}", psnrs.iter().sum::<f64>() / psnrs.len() as f64)
  };
  let longest_gap = in_second
    .iter()
    .filter(|(index, _)| *index > 0)
    .map(|(index, picture)| picture.at.saturating_sub(decoded[index - 1].at))
    .max()
    .unwrap_or_default();
  // The oldest the picture on screen got before each of these pictures replaced it.
  let oldest = in_second
    .iter()
    .filter(|(index, _)| *index > 0)
    .map(|(index, picture)| picture.at.saturating_sub(decoded[index - 1].captured))
    .max()
    .unwrap_or_default();
  format!(
    "{:<36}",
    format!(
      "{:2} {} {psnr} {} a{}",
      in_second.len(),
      sizes.join("+"),
      longest_gap.as_millis(),
      oldest.as_millis()
    )
  )
}

/// `encoders`, recording every picture's size per layer.
fn counting(encoders: EncoderFactory, start: Instant, log: Arc<Mutex<Vec<Encoded>>>) -> EncoderFactory {
  Arc::new(move |layer, content| {
    Ok(Box::new(CountingEncoder {
      inner: encoders(layer, content)?,
      width: layer.width,
      start,
      log: Arc::clone(&log),
    }) as Box<dyn VideoEncoder>)
  })
}

struct CountingEncoder {
  inner: Box<dyn VideoEncoder>,
  width: u16,
  start: Instant,
  log: Arc<Mutex<Vec<Encoded>>>,
}

impl VideoEncoder for CountingEncoder {
  fn codec(&self) -> VideoCodec {
    self.inner.codec()
  }

  fn name(&self) -> &'static str {
    self.inner.name()
  }

  fn encode(
    &mut self,
    frame: &VideoFrame,
    is_keyframe_forced: bool,
  ) -> Result<Option<EncodedPicture>, VideoCodecError> {
    let maybe_picture = self.inner.encode(frame, is_keyframe_forced)?;
    if let Some(picture) = &maybe_picture {
      self.log.lock().unwrap().push(Encoded {
        at: self.start.elapsed(),
        width: self.width,
        bytes: picture.data.len(),
        is_keyframe: picture.is_keyframe,
      });
    }
    Ok(maybe_picture)
  }
}

/// The picture shown at `timestamp_us`: the last one delivered up to then (RTP's 90 kHz clock
/// rounds).
fn shown_at(shown: &BTreeMap<u64, usize>, timestamp_us: u64) -> usize {
  shown
    .range(..=timestamp_us + 100)
    .next_back()
    .map(|(_, picture)| *picture)
    .unwrap_or_else(|| panic!("nothing shown up to {timestamp_us} µs"))
}

/// Luma PSNR of two pictures of the same size.
fn luma_psnr(source: &VideoFrame, decoded: &VideoFrame) -> f64 {
  let (a, b) = (source.planes().0, decoded.planes().0);
  let squared_error: u64 = a
    .iter()
    .zip(b)
    .map(|(x, y)| u64::from(x.abs_diff(*y)).pow(2))
    .sum();
  let mse = squared_error as f64 / a.len() as f64;
  10.0 * (255.0f64.powi(2) / mse.max(1e-9)).log10()
}

pub(crate) async fn wait_until_secured(call: &mut NativeCall) {
  let deadline = tokio::time::Instant::now() + STEP_DEADLINE;
  loop {
    assert!(
      tokio::time::Instant::now() < deadline,
      "the call was never secured"
    );
    if let Ok(Some(CallEngineEvent::Secured { .. })) =
      tokio::time::timeout(Duration::from_millis(50), call.next_event()).await
    {
      return;
    }
  }
}

pub(crate) async fn join(
  sfu: SocketAddr,
  certificate_hash: [u8; 32],
  device: i64,
  others: &[i64],
) -> NativeCall {
  let engine = CallEngineConfig {
    user_id: id(device),
    device_id: id(device),
    capabilities: MediaCapabilities {
      audio_codecs: vec![AudioCodec::Opus],
      video_encoders: vec![VideoCodec::H264],
      video_decoders: vec![VideoCodec::H264],
      max_simulcast_layers: 3,
      max_frame_fragments: teamcraft_proto::MAX_VIDEO_FRAME_FRAGMENTS,
      video_features: Vec::new(),
      audio_features: Vec::new(),
    },
    bwe: BweConfig::default(),
  };
  let sfu_url = format!("https://{sfu}{CALL_PATH}");
  let mut config = NativeCallConfig::new(sfu_url, format!("dev:14:{device}:{device}"), engine);
  config.maybe_certificate_hash = Some(certificate_hash);
  config.maybe_trusted_roster = Some(others.iter().map(|other| id::<DeviceId>(*other)).collect());
  config.source = AudioSource::Tone {
    frequency_hz: 440.0,
    amplitude: 0.3,
  };
  NativeCall::join(config).await.unwrap()
}

pub(crate) async fn start_sfu() -> (u16, [u8; 32]) {
  let config = SfuConfig {
    bind_addr: SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    ..SfuConfig::default()
  };
  let identity = Identity::self_signed(["localhost", "127.0.0.1", "::1"]).unwrap();
  let sfu = Sfu::bind(config, identity, Arc::new(DevTokenVerifier)).unwrap();
  let port = sfu.local_addr().unwrap().port();
  let certificate_hash = *sfu.certificate_hash().as_ref();
  tokio::spawn(sfu.run());
  (port, certificate_hash)
}

fn id<T: std::str::FromStr>(raw: i64) -> T
where
  T::Err: std::fmt::Debug,
{
  raw.to_string().parse().unwrap()
}
