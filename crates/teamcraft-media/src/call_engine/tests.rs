use teamcraft_proto::{Id, MediaStreamId, Snowflake, UplinkFloor};

use super::*;
use crate::call_auth::DeviceCallKeyAuthenticator;
use crate::dave::{DaveEpoch, DaveExternalSender, DaveLeafIndex};
use crate::rtp::AudioLevel;
use crate::video::EncodedVideoFrame;
use teamcraft_proto::DaveKeyBinding;
use teamcraft_proto::TransportFeedback;

mod dave_transitions;
mod direct_bridge;
mod direct_video;
mod drop_recovery;
mod join_probe;
mod join_steps;
mod key_binding_signed_later;
mod keyframe_recovery;
mod layer_limit;
mod media;
mod own_publications;
mod reconnect;
#[cfg(feature = "native")]
mod recording;
mod replaced_publications;
mod screen_takeover;
mod signaling;
mod switch;
mod thin_voice;
mod trust;
mod uplink;

const CALL: i64 = 99;

/// Two seconds of an uplink that loses every other datagram, with feedback events from `seq`
/// on; returns everything the engine put out meanwhile.
fn degrade_uplink(engine: &mut CallEngine, seq: &mut u64, now: Instant) -> Vec<EngineOutput> {
  let mut outputs = Vec::new();
  for round in 0..20u16 {
    let at = now + Duration::from_millis(100 * u64::from(round));
    for _ in 0..10 {
      engine.send_audio(&frame(), at);
    }
    drain(engine);
    let arrivals_us = (0..10u64)
      .map(|i| (i % 2 == 0).then_some(u64::from(round) * 100_000 + i * 2_000))
      .collect();
    let feedback = TransportFeedback {
      base_seq: round * 10,
      arrivals_us,
    };
    engine
      .handle_signal(event(*seq, CallEvent::TransportFeedback { feedback }), at)
      .unwrap();
    *seq += 1;
    outputs.extend(drain(engine));
  }
  outputs
}

/// Feedback of an uplink that delivers everything, after [`degrade_uplink`] (which sent 200
/// datagrams), from `from` on, until it carries the top layer again (at most a minute).
fn recover_uplink(engine: &mut CallEngine, seq: &mut u64, from: Instant) -> Vec<EngineOutput> {
  let mut outputs = Vec::new();
  for round in 0..600u16 {
    let at = from + Duration::from_millis(100 * u64::from(round));
    for _ in 0..10 {
      engine.send_audio(&frame(), at);
    }
    drain(engine);
    let arrivals_us = (0..10u64)
      .map(|i| Some(2_000_000 + u64::from(round) * 100_000 + i * 2_000))
      .collect();
    let feedback = TransportFeedback {
      base_seq: 200u16.wrapping_add(round.wrapping_mul(10)),
      arrivals_us,
    };
    engine
      .handle_signal(event(*seq, CallEvent::TransportFeedback { feedback }), at)
      .unwrap();
    *seq += 1;
    let round_outputs = drain(engine);
    let is_whole = round_outputs.iter().any(|output| {
      matches!(
        output,
        EngineOutput::Signal(CallClientMessage::UplinkLayers { layers, .. }) if layers.contains(&2)
      )
    });
    outputs.extend(round_outputs);
    if is_whole {
      break;
    }
  }
  outputs
}

fn is_uplink_layers(output: &EngineOutput) -> bool {
  matches!(
    output,
    EngineOutput::Signal(CallClientMessage::UplinkLayers { .. })
  )
}

/// The datagrams `engine` sent for the SFU since the last drain.
fn sent_datagrams(engine: &mut CallEngine) -> Vec<Vec<u8>> {
  drain(engine)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Datagram(bytes) => Some(bytes),
      _ => None,
    })
    .collect()
}

fn video_frame() -> EncodedVideoFrame {
  EncodedVideoFrame {
    codec: VideoCodec::H264,
    layer: SimulcastLayer::BASE,
    timestamp: RtpTimestamp(0),
    is_keyframe: true,
    data: vec![1; 100],
  }
}

/// Alice (device 1) and Bob (device 2) in one secured DAVE group, both authenticated.
pub(crate) fn secured_pair(now: Instant) -> (CallEngine, CallEngine) {
  let (mut alice, mut bob) = paired(now, None);
  assert!(alice.is_secured() && bob.is_secured());
  drain(&mut alice);
  drain(&mut bob);
  (alice, bob)
}

/// Alice founds the group with Bob; the commit and the welcome carry `maybe_transition_id`.
fn paired(now: Instant, maybe_transition_id: Option<DaveTransitionId>) -> (CallEngine, CallEngine) {
  paired_with(&authenticators(&[1, 2]), now, maybe_transition_id)
}

/// [`paired`] with the given authenticators of devices 1 (Alice) and 2 (Bob).
fn paired_with(
  authenticators: &HashMap<i64, Arc<dyn CallKeyAuthenticator>>,
  now: Instant,
  maybe_transition_id: Option<DaveTransitionId>,
) -> (CallEngine, CallEngine) {
  let gateway = DaveExternalSender::new().unwrap();
  paired_in(&gateway, authenticators, now, maybe_transition_id, Vec::new())
}

/// Alice and Bob in one DAVE group, as the SFU's coordinator would set it up, with call key
/// bindings verified on both sides.
/// [`paired_with`] under `gateway`, with `extra_welcome_bindings` slipped into Bob's welcome.
/// Alice has seen events 1 to 5, Bob 1 to 3.
fn paired_in(
  gateway: &DaveExternalSender,
  authenticators: &HashMap<i64, Arc<dyn CallKeyAuthenticator>>,
  now: Instant,
  maybe_transition_id: Option<DaveTransitionId>,
  extra_welcome_bindings: Vec<DaveKeyBinding>,
) -> (CallEngine, CallEngine) {
  let mut alice = joined_engine(1, &[], gateway, Some(&authenticators[&1]), now);
  let mut bob = joined_engine(2, &[1], gateway, Some(&authenticators[&2]), now);
  let (_, alice_binding) = key_package_of(&mut alice);
  alice
    .handle_signal(
      event(
        3,
        CallEvent::ParticipantJoined {
          participant: participant(2),
        },
      ),
      now,
    )
    .unwrap();
  alice.set_trusted_roster([device(2)]);
  bob.set_trusted_roster([device(1)]);
  let (key_package, bob_binding) = key_package_of(&mut bob);
  let proposals = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(0),
      &[(DaveParticipantId(2), &key_package)],
      &[],
    )
    .unwrap();
  let bindings = vec![binding(2, bob_binding.unwrap())];
  alice
    .handle_signal(event(4, dave_proposals(0, proposals, &[1, 2], bindings)), now)
    .unwrap();
  let (commit, welcome) = take_commit(&mut alice);
  alice
    .handle_signal(
      event(
        5,
        CallEvent::DaveAnnounceCommit {
          epoch: 0,
          commit,
          maybe_transition_id,
        },
      ),
      now,
    )
    .unwrap();
  let mut key_bindings = vec![binding(1, alice_binding.unwrap())];
  key_bindings.extend(extra_welcome_bindings);
  let welcome = CallEvent::DaveWelcome {
    welcome,
    key_bindings,
    maybe_transition_id,
  };
  bob.handle_signal(event(3, welcome), now).unwrap();
  (alice, bob)
}

/// An engine that joined (events 1 and 2: joined, external sender) with `others` present.
fn joined_engine(
  id: i64,
  others: &[i64],
  gateway: &DaveExternalSender,
  maybe_authenticator: Option<&Arc<dyn CallKeyAuthenticator>>,
  now: Instant,
) -> CallEngine {
  let mut engine = engine(id, now);
  if let Some(authenticator) = maybe_authenticator {
    engine.set_authenticator(Arc::clone(authenticator));
  }
  engine.join("t".into());
  engine.handle_signal(event(1, joined(id, others)), now).unwrap();
  let package = Base64Bytes::new(gateway.package().unwrap());
  engine
    .handle_signal(event(2, CallEvent::DaveExternalSender { package }), now)
    .unwrap();
  engine
}

/// Device identities (one user each) whose certificates every authenticator trusts.
fn authenticators(ids: &[i64]) -> HashMap<i64, Arc<dyn CallKeyAuthenticator>> {
  let clocks: Vec<(i64, i64)> = ids.iter().map(|&id| (id, 0)).collect();
  authenticators_with_clocks(&clocks)
}

/// [`authenticators`] for `(device, clock offset in seconds)`: each device signs its binding as if
/// its clock were that far off (a binding signed hours ago, a PC an hour ahead).
fn authenticators_with_clocks(clocks: &[(i64, i64)]) -> HashMap<i64, Arc<dyn CallKeyAuthenticator>> {
  use rand_core::OsRng;
  use teamcraft_crypto::identity::{DeviceKeyPair, IdentityKeyPair};
  use teamcraft_crypto::ids::{DeviceId as CryptoDeviceId, UserId as CryptoUserId};

  let mut key_pairs = Vec::new();
  let mut verified = HashMap::new();
  for &(id, offset_secs) in clocks {
    let identity = IdentityKeyPair::generate(&mut OsRng);
    let user = CryptoUserId::new(u64::try_from(1000 + id).unwrap());
    let key_pair = DeviceKeyPair::generate(user, CryptoDeviceId::new(u64::try_from(id).unwrap()), &mut OsRng);
    let certificate = identity.certify_device(user, &key_pair.public_keys()).unwrap();
    verified.insert(device(id), certificate.verify(&identity.public_key()).unwrap());
    key_pairs.push((
      id,
      SkewedSigner {
        key_pair,
        offset_secs,
      },
    ));
  }
  key_pairs
    .into_iter()
    .map(|(id, signer)| {
      let authenticator: Arc<dyn CallKeyAuthenticator> = Arc::new(DeviceCallKeyAuthenticator::new(
        Arc::new(signer),
        verified.clone(),
      ));
      (id, authenticator)
    })
    .collect()
}

/// Signs with a device key as if the device's clock were `offset_secs` off.
struct SkewedSigner {
  key_pair: teamcraft_crypto::identity::DeviceKeyPair,
  offset_secs: i64,
}

impl crate::call_auth::CallBindingSigner for SkewedSigner {
  fn sign_call_key_binding(
    &self,
    call_id: teamcraft_crypto::call_binding::CallId,
    dave_public_key: &[u8],
    not_after: u64,
  ) -> Result<
    teamcraft_crypto::call_binding::SignedCallKeyBinding,
    teamcraft_crypto::call_binding::CallBindingError,
  > {
    let not_after = not_after.saturating_add_signed(self.offset_secs);
    self
      .key_pair
      .sign_call_key_binding(call_id, dave_public_key, not_after)
  }
}

fn key_package_of(engine: &mut CallEngine) -> (Vec<u8>, Option<Vec<u8>>) {
  drain(engine)
    .into_iter()
    .find_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::DaveKeyPackage {
        key_package,
        maybe_key_binding,
      }) => Some((
        key_package.into_vec(),
        maybe_key_binding.map(Base64Bytes::into_vec),
      )),
      _ => None,
    })
    .unwrap()
}

fn assert_no_commit(engine: &mut CallEngine) {
  assert!(
    drain(engine)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Signal(CallClientMessage::DaveCommit { .. }))),
    "no commit for a joiner whose binding doesn't verify"
  );
}

/// The commit of proposals that only remove members: nobody to welcome.
fn take_removal_commit(engine: &mut CallEngine) -> Base64Bytes {
  drain(engine)
    .into_iter()
    .find_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::DaveCommit { commit, .. }) => Some(commit),
      _ => None,
    })
    .unwrap()
}

fn take_commit(engine: &mut CallEngine) -> (Base64Bytes, Base64Bytes) {
  drain(engine)
    .into_iter()
    .find_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::DaveCommit {
        commit,
        maybe_welcome,
        ..
      }) => Some((commit, maybe_welcome.unwrap())),
      _ => None,
    })
    .unwrap()
}

fn binding(id: i64, bytes: Vec<u8>) -> DaveKeyBinding {
  DaveKeyBinding {
    device_id: device(id),
    binding: Base64Bytes::new(bytes),
  }
}

fn take_datagram(engine: &mut CallEngine) -> Vec<u8> {
  drain(engine)
    .into_iter()
    .find_map(|output| match output {
      EngineOutput::Datagram(bytes) => Some(bytes),
      _ => None,
    })
    .unwrap()
}

fn drain(engine: &mut CallEngine) -> Vec<EngineOutput> {
  std::iter::from_fn(|| engine.poll_output()).collect()
}

fn engine(id: i64, now: Instant) -> CallEngine {
  CallEngine::new(
    CallEngineConfig {
      user_id: UserId::from_snowflake(Snowflake::new(1000 + id).unwrap()),
      device_id: device(id),
      capabilities: MediaCapabilities::default(),
      bwe: BweConfig::default(),
    },
    now,
  )
}

fn engine_joined(id: i64, now: Instant) -> CallEngine {
  let mut engine = engine(id, now);
  engine.join("t".into());
  engine.handle_signal(event(1, joined(id, &[])), now).unwrap();
  engine
}

fn joined(id: i64, others: &[i64]) -> CallEvent {
  CallEvent::Joined {
    call_id: call(),
    participant: participant(id),
    participants: others.iter().map(|other| participant(*other)).collect(),
    video_tracks: Vec::new(),
    screen_audio_tracks: Vec::new(),
    maybe_reconnect_grace_ms: Some(30_000),
    maybe_max_simulcast_layers: Some(MAX_SIMULCAST_LAYERS),
    maybe_switch_secret: None,
    maybe_screen_share_taken_over: None,
    maybe_retransmit_window_ms: None,
    maybe_probe_bytes: None,
    maybe_uplink_floor: None,
  }
}

/// A track of `owner` with `layer_count` layers on `stream`.
fn video_track(stream: u32, owner: i64, layer_count: u8) -> VideoTrack {
  VideoTrack {
    stream_id: MediaStreamId(stream),
    device_id: device(owner),
    kind: VideoTrackKind::Camera,
    codec: VideoCodec::H264,
    layers: layers(layer_count),
    maybe_publication_id: None,
  }
}

/// The driver asks for an own track like `track`, under its stream id as publication id; the
/// request's signal is left in the outputs.
fn ask_for(engine: &mut CallEngine, track: &VideoTrack) {
  engine.publish_video(
    VideoPublicationId(track.stream_id.0),
    track.kind.clone(),
    track.codec.clone(),
    track.layers.clone(),
  );
}

fn layers(count: u8) -> Vec<VideoLayerInfo> {
  [
    (320, 180, 150_000),
    (640, 360, 500_000),
    (1280, 720, 1_500_000),
    (1920, 1080, 3_000_000),
  ]
  .into_iter()
  .zip(0..count)
  .map(|((width, height, max_bitrate_bps), layer)| VideoLayerInfo {
    layer,
    width,
    height,
    max_framerate: 30,
    max_bitrate_bps,
    maybe_codec: None,
  })
  .collect()
}

fn dave_proposals(
  epoch: u64,
  proposals: Vec<u8>,
  expected: &[i64],
  key_bindings: Vec<DaveKeyBinding>,
) -> CallEvent {
  CallEvent::DaveProposals {
    epoch,
    proposals: Base64Bytes::new(proposals),
    expected_participants: expected.iter().map(|id| device(*id)).collect(),
    key_bindings,
  }
}

fn event(seq: u64, event: CallEvent) -> CallServerMessage {
  CallServerMessage::Event { seq, event }
}

fn participant(id: i64) -> CallParticipant {
  CallParticipant {
    user_id: UserId::from_snowflake(Snowflake::new(1000 + id).unwrap()),
    device_id: device(id),
    // Stream ids mirror device ids in these tests.
    audio_stream_id: MediaStreamId(u32::try_from(id).unwrap()),
  }
}

fn frame() -> EncodedAudioFrame {
  EncodedAudioFrame {
    opus: vec![0x78, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    level: AudioLevel::new(20, true).unwrap(),
  }
}

/// What the join's probe shows of a 64 kbit/s uplink behind a small token bucket (#1893).
fn thin_link() -> LinkMeasurement {
  LinkMeasurement {
    capacity_bps: 130_000,
    after_burst_bps: 56_000,
    loss_percent: 0,
  }
}

/// A frame of a pause: no voice activity.
fn silence() -> EncodedAudioFrame {
  EncodedAudioFrame {
    opus: vec![0x78, 1, 2],
    level: AudioLevel::new(127, false).unwrap(),
  }
}

/// Sends `frame` every 20 ms for `length` from `from`, with the timer every 100 ms: the padding
/// datagrams sent meanwhile, and when it ended.
fn talk(
  engine: &mut CallEngine,
  from: Instant,
  length: Duration,
  frame: &EncodedAudioFrame,
) -> (usize, Instant) {
  let mut padding = 0;
  let mut at = from;
  let mut tick = 0u32;
  while at < from + length {
    engine.send_audio(frame, at);
    if tick.is_multiple_of(5) {
      engine.on_timer(at);
    }
    padding += drain(engine)
      .iter()
      .filter_map(|output| match output {
        EngineOutput::Datagram(bytes) => MediaDatagram::parse(bytes).ok(),
        _ => None,
      })
      .filter(|datagram| datagram.header.stream_id == crate::datagram::PADDING_STREAM)
      .count();
    at += Duration::from_millis(20);
    tick += 1;
  }
  (padding, at)
}

fn call() -> CallId {
  CallId::from_snowflake(Snowflake::new(CALL).unwrap())
}

fn device(id: i64) -> DeviceId {
  DeviceId::from_snowflake(Snowflake::new(id).unwrap())
}
