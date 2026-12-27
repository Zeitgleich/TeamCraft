//! Direct media for 1:1 calls (#127) end to end with the real native client: two headless clients
//! with device-bound keys join through this SFU, exchange sealed offers, connect directly with
//! pinned certificates and move their audio there, while the SFU stops forwarding it. A peer the
//! policy places outside the organization never goes direct, and turning the setting off mid-call
//! sends the audio back through the SFU. A camera goes over the direct path as well, on the layer
//! the viewer takes and the direct connection carries, while the SFU forwards none of it.
//!
//! The direct path outlives a lost SFU connection: while the SFU is unreachable the voice goes on
//! over it, and after the rejoin the pair is direct again without a detour through the SFU. A
//! device added to the conversation during the call gets its standing from the roster refresh and
//! goes direct in that very call.
//!
//! The clients offer the addresses of this machine's interfaces (loopback never counts), so the
//! tests need a network interface with a route; without one they say so and pass.

// clippy.toml only relaxes these lints inside #[test] functions; the helpers below are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
  collections::HashMap,
  net::{Ipv6Addr, SocketAddr, UdpSocket},
  sync::{Arc, Mutex},
  time::Duration,
};

use rand_core::OsRng;
use teamcraft_client_api::video_stats::{MediaPath, ReceivedVideoStats, SentVideoStats, VideoTrackStats};
use teamcraft_crypto::{
  identity::{DeviceKeyPair, IdentityKeyPair, VerifiedDevice},
  ids::{DeviceId as CryptoDeviceId, UserId as CryptoUserId},
};
use teamcraft_media::{
  audio_frame::opus_packet_samples,
  audio_io::{AudioSink, AudioSource},
  bwe::BweConfig,
  call_auth::{CallBindingSigner, CallKeyAuthenticator, DeviceCallKeyAuthenticator},
  call_engine::{CallEngineConfig, CallEngineEvent},
  call_native::{
    DirectPathConfig, DirectPathTrust, NativeCall, NativeCallConfig, RefreshedTrust, TrustFuture, TrustSource,
  },
  call_resilience::ResilienceConfig,
  video::{VideoResolution, simulcast_layers},
  video_capture::{CaptureFormat, TestPatternCapture},
  video_pipeline::{VideoSendConfig, software_encoders},
};
use teamcraft_proto::{
  AudioCodec, CallPeerStanding, DeviceId, DirectMediaPolicy, MediaCapabilities, VideoCodec, VideoTrackKind,
};
use teamcraft_sfu::{
  auth::DevTokenVerifier,
  config::SfuConfig,
  server::{CALL_PATH, Sfu, SfuControl},
};
use wtransport::Identity;

use crate::{
  direct_measure::forwarded_bytes,
  sfu_restart::{self, SfuFront, SfuProcess},
};

const CALL_ID: u64 = 127;
const DEVICES: [u64; 2] = [1, 2];
/// Offers, dialing and a second of answered pings take far less; a slow runner gets room.
const DIRECT_WITHIN: Duration = Duration::from_secs(20);
/// A lost SFU connection is noticed within the clients' stall and idle timeouts (below).
const LOSS_NOTICED_WITHIN: Duration = Duration::from_secs(10);
/// The pictures the camera test follows from the sender's encoder to the viewer's decoder.
const PICTURES: usize = 30;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_members_move_their_audio_to_a_direct_path_and_still_hear_each_other() {
  if !has_routed_interface() {
    eprintln!("no network interface with a route: nothing to connect directly over");
    return;
  }
  let (port, certificate_hash) = start_sfu().await;
  let mut calls = join_both(port, certificate_hash, |_| CallPeerStanding::Member, audio_only()).await;

  let rtt = wait_for_path(&calls[0], true).await;
  wait_for_path(&calls[1], true).await;
  assert!(rtt.is_some(), "the direct connection measures its round trip");

  // Both reported their direct path: the SFU forwards no audio between them, so whatever the
  // listener hears from now on came the direct way.
  let heard = count_audio_frames(&mut calls[1], Duration::from_secs(2)).await;
  assert!(
    heard > 50,
    "two seconds of audio on the direct path, heard {heard}"
  );

  for call in calls {
    call.leave().await.unwrap();
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_outsider_never_goes_direct_and_the_setting_off_goes_back_through_the_sfu() {
  if !has_routed_interface() {
    eprintln!("no network interface with a route: nothing to connect directly over");
    return;
  }
  // Device 2 is a guest to device 1: the default policy keeps the pair on the SFU.
  let (port, certificate_hash) = start_sfu().await;
  let calls = join_both(
    port,
    certificate_hash,
    |device| {
      if device == 2 {
        CallPeerStanding::Outsider
      } else {
        CallPeerStanding::Member
      }
    },
    audio_only(),
  )
  .await;
  tokio::time::sleep(Duration::from_secs(4)).await;
  for call in &calls {
    assert_eq!(path(call).await, Some(MediaPath::Relay));
  }
  for call in calls {
    call.leave().await.unwrap();
  }

  let (port, certificate_hash) = start_sfu().await;
  let mut calls = join_both(port, certificate_hash, |_| CallPeerStanding::Member, audio_only()).await;
  wait_for_path(&calls[0], true).await;
  calls[0].set_direct_connections(false);
  wait_for_path(&calls[0], false).await;
  wait_for_path(&calls[1], false).await;
  let heard = count_audio_frames(&mut calls[1], Duration::from_secs(2)).await;
  assert!(heard > 50, "the SFU forwards the audio again, heard {heard}");
  for call in calls {
    call.leave().await.unwrap();
  }
}

/// #127 part 4: once both report their direct path, the SFU forwards no video between them, so
/// every picture the viewer decodes from then on came the direct way, and the sender encodes only
/// the layer it sends there.
///
/// How many pictures a second there are is the encoder's doing: a busy machine encodes 720p in
/// software at a few a second (#2817). So the test takes a number of pictures, however long they
/// take, and judges that none of them was lost on the way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_camera_goes_over_the_direct_path_and_the_viewer_decodes_it() {
  if !has_routed_interface() {
    eprintln!("no network interface with a route: nothing to connect directly over");
    return;
  }
  let (port, certificate_hash, sfu) = start_sfu_with_control().await;
  let mut calls = join_both(port, certificate_hash, |_| CallPeerStanding::Member, with_video()).await;
  wait_for_path(&calls[0], true).await;
  wait_for_path(&calls[1], true).await;
  calls[0].start_video(camera_config()).await.unwrap();

  let decoded = watch_camera_of(&mut calls[1], id_of(1)).await;
  // Pictures start once the direct layer's keyframe arrives; then they keep coming.
  wait_for_pictures(&mut calls[1], &decoded, 1).await;
  let forwarded_before = forwarded_bytes(&sfu);
  let received_before = received_camera(&calls[1]).await;
  let decoded_before = *decoded.lock().unwrap();
  wait_for_pictures(&mut calls[1], &decoded, decoded_before + PICTURES).await;
  let received = received_camera(&calls[1]).await;
  let sent = sent_camera(&calls[0]).await;

  assert_eq!(received.packets_lost, 0, "{received:?}");
  assert_eq!(
    received.frames_discarded, received_before.frames_discarded,
    "every picture can be used: {received:?}"
  );
  assert_eq!(sent.pictures_dropped, 0, "{sent:?}");
  // Which layer that is may change: the path's budget grows with time.
  let encoded_layers = sent.layers.iter().filter(|layer| layer.is_target).count();
  assert_eq!(encoded_layers, 1, "only the direct layer is encoded: {sent:?}");
  assert_eq!(
    forwarded_bytes(&sfu),
    forwarded_before,
    "the SFU forwards nothing between the two"
  );
  assert!(matches!(path(&calls[1]).await, Some(MediaPath::Direct { .. })));

  calls[0].stop_video(VideoTrackKind::Camera);
  for call in calls {
    call.leave().await.unwrap();
  }
}

/// #127 item 5: the SFU becomes unreachable while the audio goes direct. Both notice the lost
/// connection and rejoin, and meanwhile the listener keeps hearing the other device over the direct
/// path; once the SFU answers again, both carry on in their DAVE group and are direct again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_voice_goes_on_over_the_direct_path_while_the_sfu_is_away() {
  if !has_routed_interface() {
    eprintln!("no network interface with a route: nothing to connect directly over");
    return;
  }
  let identity = sfu_restart::identity();
  let sfu = SfuProcess::start(&identity, &sfu_restart::Reports::default());
  let front = SfuFront::start(sfu.port).await;
  let mut calls = join_both_with(
    front.port(),
    sfu_restart::certificate_hash(&identity),
    |_| CallPeerStanding::Member,
    audio_only(),
    |_, config, _| config.resilience = quick_loss_detection(),
  )
  .await;
  wait_for_path(&calls[0], true).await;
  wait_for_path(&calls[1], true).await;

  front.go_dark();
  for call in calls.iter_mut() {
    wait_for_event(call, LOSS_NOTICED_WITHIN, |event| {
      *event == CallEngineEvent::Reconnecting
    })
    .await;
  }
  // Both are away from the SFU now: whatever the listener hears came the direct way. The voice may
  // go in 60 ms packets meanwhile (an uplink that hears nothing from the SFU counts as thin), so
  // what counts is how much of the two seconds arrived.
  let heard_ms = count_audio_ms(&mut calls[1], Duration::from_secs(2)).await;
  assert!(
    heard_ms > 1_500,
    "two seconds of audio over the direct path while the SFU is away, heard {heard_ms} ms"
  );
  assert!(matches!(path(&calls[0]).await, Some(MediaPath::Direct { .. })));

  // The SFU answers again: both resume their group, and the path stays direct.
  front.switch_to(sfu.port);
  for call in calls.iter_mut() {
    wait_for_event(call, DIRECT_WITHIN, |event| {
      *event == CallEngineEvent::Reconnected
    })
    .await;
  }
  wait_for_path(&calls[0], true).await;
  wait_for_path(&calls[1], true).await;
  let heard_ms = count_audio_ms(&mut calls[1], Duration::from_secs(2)).await;
  assert!(
    heard_ms > 1_500,
    "the audio goes on after the rejoin, heard {heard_ms} ms"
  );
  for call in calls {
    call.leave().await.unwrap();
  }
  sfu.kill();
}

/// #127 item 6: device 2 isn't in device 1's roster or standings when the call starts (added to
/// the conversation since). Its join makes device 1 refresh the call's devices, and the refresh
/// places it a member: the two go direct in this call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_added_mid_call_goes_direct_once_the_refresh_places_it() {
  if !has_routed_interface() {
    eprintln!("no network interface with a route: nothing to connect directly over");
    return;
  }
  let (port, certificate_hash) = start_sfu().await;
  let calls = join_both_with(
    port,
    certificate_hash,
    |_| CallPeerStanding::Member,
    audio_only(),
    |device, config, parts| {
      if device != 1 {
        return;
      }
      config.maybe_trusted_roster = Some(Vec::new());
      if let Some(direct) = config.maybe_direct.as_mut() {
        direct.standings.retain(|(id, _)| *id == id_of::<DeviceId>(1));
      }
      let (signer, verified) = parts[&1].clone();
      config.maybe_trust_source = Some(Arc::new(RefreshedDevices { signer, verified }));
    },
  )
  .await;
  wait_for_path(&calls[0], true).await;
  wait_for_path(&calls[1], true).await;
  for call in calls {
    call.leave().await.unwrap();
  }
}

/// The client core's answer to a roster refresh: both devices, both members.
struct RefreshedDevices {
  signer: Arc<dyn CallBindingSigner>,
  verified: HashMap<DeviceId, VerifiedDevice>,
}

impl TrustSource for RefreshedDevices {
  fn fetch(&self) -> TrustFuture {
    let authenticator = DeviceCallKeyAuthenticator::new(Arc::clone(&self.signer), self.verified.clone());
    let maybe_direct = Some(DirectPathTrust {
      policy: DirectMediaPolicy::default(),
      own: CallPeerStanding::Member,
      standings: DEVICES
        .iter()
        .map(|device| (id_of(*device), CallPeerStanding::Member))
        .collect(),
    });
    Box::pin(async move {
      Ok(RefreshedTrust {
        authenticator,
        maybe_direct,
      })
    })
  }
}

/// Both devices join with tone sources; device 2 hands its received audio to the test as events.
/// `standing` is how every device places device `n`.
async fn join_both(
  port: u16,
  certificate_hash: [u8; 32],
  standing: impl Fn(u64) -> CallPeerStanding,
  capabilities: MediaCapabilities,
) -> Vec<NativeCall> {
  join_both_with(port, certificate_hash, standing, capabilities, |_, _, _| {}).await
}

/// [`join_both`], with `tweak` changing each device's configuration before it joins.
async fn join_both_with(
  port: u16,
  certificate_hash: [u8; 32],
  standing: impl Fn(u64) -> CallPeerStanding,
  capabilities: MediaCapabilities,
  tweak: impl Fn(u64, &mut NativeCallConfig, &HashMap<u64, AuthenticatorParts>),
) -> Vec<NativeCall> {
  let parts = authenticator_parts();
  let mut calls = Vec::new();
  for (index, device) in DEVICES.into_iter().enumerate() {
    let engine = CallEngineConfig {
      user_id: id_of(device),
      device_id: id_of(device),
      capabilities: capabilities.clone(),
      bwe: BweConfig::default(),
    };
    let sfu_url = format!(
      "https://{}{CALL_PATH}",
      SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port)
    );
    let mut config = NativeCallConfig::new(sfu_url, format!("dev:{CALL_ID}:{device}:{device}"), engine);
    config.maybe_certificate_hash = Some(certificate_hash);
    config.source = AudioSource::Tone {
      frequency_hz: 300.0 + 200.0 * index as f32,
      amplitude: 0.3,
    };
    config.sink = if device == 2 {
      AudioSink::Frames
    } else {
      AudioSink::Discard
    };
    config.maybe_trusted_roster = Some(
      DEVICES
        .iter()
        .filter(|other| **other != device)
        .map(|id| id_of(*id))
        .collect(),
    );
    let (signer, verified) = parts[&device].clone();
    let authenticator: Arc<dyn CallKeyAuthenticator> =
      Arc::new(DeviceCallKeyAuthenticator::new(signer, verified));
    config.maybe_authenticator = Some(authenticator);
    config.maybe_direct = Some(DirectPathConfig {
      policy: DirectMediaPolicy::default(),
      does_user_allow: true,
      own: standing(device),
      standings: DEVICES.iter().map(|n| (id_of(*n), standing(*n))).collect(),
    });
    tweak(device, &mut config, &parts);
    calls.push(NativeCall::join(config).await.unwrap());
  }
  calls
}

/// Waits until the call reports its audio direct (`true`) or through the SFU; returns the direct
/// connection's round trip.
async fn wait_for_path(call: &NativeCall, is_direct: bool) -> Option<u32> {
  tokio::time::timeout(DIRECT_WITHIN, async {
    loop {
      match path(call).await {
        Some(MediaPath::Direct { maybe_rtt_ms }) if is_direct => return maybe_rtt_ms,
        Some(MediaPath::Relay) if !is_direct => return None,
        _ => tokio::time::sleep(Duration::from_millis(100)).await,
      }
    }
  })
  .await
  .unwrap_or_else(|_| {
    panic!(
      "the path did not become {}",
      if is_direct { "direct" } else { "relayed" }
    )
  })
}

async fn path(call: &NativeCall) -> Option<MediaPath> {
  call
    .video_stats()
    .await
    .and_then(|report| report.maybe_media_path)
}

fn audio_only() -> MediaCapabilities {
  MediaCapabilities::default()
}

fn with_video() -> MediaCapabilities {
  MediaCapabilities {
    audio_codecs: vec![AudioCodec::Opus],
    video_encoders: vec![VideoCodec::H264],
    video_decoders: vec![VideoCodec::H264],
    max_simulcast_layers: 3,
    max_frame_fragments: teamcraft_proto::MAX_VIDEO_FRAME_FRAGMENTS,
    video_features: Vec::new(),
    audio_features: Vec::new(),
  }
}

/// A 720p test pattern in three simulcast layers.
fn camera_config() -> VideoSendConfig {
  let resolution = VideoResolution {
    width: 1280,
    height: 720,
  };
  VideoSendConfig {
    maybe_layer_plan: None,
    kind: VideoTrackKind::Camera,
    capture: Box::new(TestPatternCapture::new(CaptureFormat {
      resolution,
      framerate: 30,
    })),
    layers: simulcast_layers(resolution, 30, 1_500_000, 3),
    encoders: software_encoders(),
    maybe_filter: None,
    maybe_picture_tap: None,
    maybe_idle_refresh: None,
    maybe_screen_profile: None,
  }
}

/// Watches the camera of `presenter` once it is announced; returns the count of decoded pictures.
async fn watch_camera_of(viewer: &mut NativeCall, presenter: DeviceId) -> Arc<Mutex<usize>> {
  let track = tokio::time::timeout(DIRECT_WITHIN, async {
    loop {
      match viewer.next_event().await.expect("call ended before the camera") {
        CallEngineEvent::VideoPublished(track) if track.device_id == presenter => return track,
        _ => {},
      }
    }
  })
  .await
  .expect("the camera was not announced");
  let decoded: Arc<Mutex<usize>> = Arc::default();
  let sink = Arc::clone(&decoded);
  viewer.watch_video(
    track.stream_id,
    None,
    Box::new(move |_frame| *sink.lock().unwrap() += 1),
  );
  decoded
}

/// Takes the viewer's events until `count` pictures are decoded, however slowly they come; fails
/// when none comes for [`DIRECT_WITHIN`].
async fn wait_for_pictures(viewer: &mut NativeCall, decoded: &Mutex<usize>, count: usize) {
  let mut seen = *decoded.lock().unwrap();
  let mut stalled_at = tokio::time::Instant::now() + DIRECT_WITHIN;
  while seen < count {
    let _ = tokio::time::timeout(Duration::from_millis(50), viewer.next_event()).await;
    let now_decoded = *decoded.lock().unwrap();
    if now_decoded > seen {
      seen = now_decoded;
      stalled_at = tokio::time::Instant::now() + DIRECT_WITHIN;
    }
    assert!(
      tokio::time::Instant::now() < stalled_at,
      "the camera stopped after {seen} of {count} pictures"
    );
  }
}

/// The sender's own camera, as its stats count it.
async fn sent_camera(call: &NativeCall) -> SentVideoStats {
  let report = call.video_stats().await.expect("the call answers");
  report
    .sent(&VideoTrackKind::Camera)
    .expect("a camera is sent")
    .clone()
}

/// The other device's camera, as the viewer's stats count it.
async fn received_camera(call: &NativeCall) -> ReceivedVideoStats {
  let report = call.video_stats().await.expect("the call answers");
  report
    .tracks
    .into_iter()
    .find_map(|track| match track {
      VideoTrackStats::Received(received) => Some(received),
      VideoTrackStats::Sent(_) => None,
    })
    .expect("a camera is received")
}

/// Audio frames that reach the listener within `window`.
async fn count_audio_frames(call: &mut NativeCall, window: Duration) -> usize {
  let mut heard = 0;
  let end = tokio::time::Instant::now() + window;
  while let Ok(Some(event)) = tokio::time::timeout_at(end, call.next_event()).await {
    if matches!(event, CallEngineEvent::AudioFrame { .. }) {
      heard += 1;
    }
  }
  heard
}

/// Milliseconds of audio that reach the listener within `window`, whatever the packets' length.
async fn count_audio_ms(call: &mut NativeCall, window: Duration) -> usize {
  let mut heard_ms = 0;
  let end = tokio::time::Instant::now() + window;
  while let Ok(Some(event)) = tokio::time::timeout_at(end, call.next_event()).await {
    if let CallEngineEvent::AudioFrame { opus, .. } = event {
      heard_ms += opus_packet_samples(&opus).unwrap_or(960) / 48;
    }
  }
  heard_ms
}

/// Whether this machine sends anywhere but loopback: the clients' host candidates come from it.
fn has_routed_interface() -> bool {
  let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
    return false;
  };
  socket.connect("192.0.2.1:9").is_ok()
    && socket
      .local_addr()
      .is_ok_and(|local| !local.ip().is_loopback() && !local.ip().is_unspecified())
}

/// The next event matching `predicate` within `within`.
async fn wait_for_event(
  call: &mut NativeCall,
  within: Duration,
  predicate: impl Fn(&CallEngineEvent) -> bool,
) {
  tokio::time::timeout(within, async {
    loop {
      let event = call.next_event().await.expect("call ended before the event");
      if predicate(&event) {
        return;
      }
    }
  })
  .await
  .expect("event did not arrive");
}

/// Notices a dead SFU within about a second, as the SFU restart tests do.
fn quick_loss_detection() -> ResilienceConfig {
  ResilienceConfig {
    keep_alive_interval: Duration::from_millis(200),
    idle_timeout: Duration::from_secs(3),
    stall_timeout: Duration::from_millis(800),
    handover_timeout: Duration::from_millis(400),
    going_away_spread: Duration::from_millis(200),
    ..ResilienceConfig::default()
  }
}

/// A device's signer and the verified certificates it trusts.
type AuthenticatorParts = (Arc<dyn CallBindingSigner>, HashMap<DeviceId, VerifiedDevice>);

/// One identity per device; every client trusts both device certificates.
fn authenticator_parts() -> HashMap<u64, AuthenticatorParts> {
  let mut key_pairs = Vec::new();
  let mut verified = HashMap::new();
  for device in DEVICES {
    let identity = IdentityKeyPair::generate(&mut OsRng);
    let user = CryptoUserId::new(1000 + device);
    let key_pair = DeviceKeyPair::generate(user, CryptoDeviceId::new(device), &mut OsRng);
    let certificate = identity.certify_device(user, &key_pair.public_keys()).unwrap();
    verified.insert(
      id_of::<DeviceId>(device),
      certificate.verify(&identity.public_key()).unwrap(),
    );
    key_pairs.push((device, key_pair));
  }
  key_pairs
    .into_iter()
    .map(|(device, key_pair)| {
      let signer: Arc<dyn CallBindingSigner> = Arc::new(key_pair);
      (device, (signer, verified.clone()))
    })
    .collect()
}

async fn start_sfu() -> (u16, [u8; 32]) {
  let (port, certificate_hash, _) = start_sfu_with_control().await;
  (port, certificate_hash)
}

async fn start_sfu_with_control() -> (u16, [u8; 32], SfuControl) {
  let config = SfuConfig {
    bind_addr: SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    ..SfuConfig::default()
  };
  let identity = Identity::self_signed(["localhost", "127.0.0.1", "::1"]).unwrap();
  let sfu = Sfu::bind(config, identity, Arc::new(DevTokenVerifier)).unwrap();
  let port = sfu.local_addr().unwrap().port();
  let certificate_hash = *sfu.certificate_hash().as_ref();
  let control = sfu.control();
  tokio::spawn(sfu.run());
  (port, certificate_hash, control)
}

fn id_of<T: std::str::FromStr>(raw: u64) -> T
where
  T::Err: std::fmt::Debug,
{
  raw.to_string().parse().unwrap()
}
