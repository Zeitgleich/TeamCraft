//! Platform-neutral call client: signaling, DAVE group, audio and video framing and bandwidth
//! feedback.
//!
//! Sans I/O: the engine never touches sockets, clocks or devices. The embedding driver (the native
//! driver in [`crate::call_native`], the browser worker, `teamcraft-core`) feeds it signaling
//! messages, datagrams, encoded audio and video and the current time, and drains [`EngineOutput`]s: messages
//! to send on the signaling stream, datagrams to send, and events for the app. That keeps one
//! implementation for desktop, web and mobile and makes it testable without a network.
//!
//! Trust: DAVE proposals name the participants the SFU wants to add. If the app has a roster it
//! trusts (from `teamcraft-server`, verified like chat membership), it passes it with
//! [`CallEngine::set_trusted_roster`] and proposals for anyone else are rejected; without one the
//! engine falls back to the SFU's list and says so with [`CallEngineEvent::UntrustedRoster`].
//!
//! Lost connections: the driver reports [`CallEngine::connection_lost`] and later
//! [`CallEngine::rejoin`]s on a new connection. The engine keeps what survives a rejoin (RTP
//! numbering, own tracks, subscriptions, mute state), starts DAVE over with a new key package and
//! reconciles everything else with the SFU's fresh `joined` (ARCHITECTURE.md §6.5). Video layers
//! of own tracks follow the uplink estimate, so audio keeps flowing when bandwidth drops.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "call-view")]
use teamcraft_client_api::video_stats::VideoStatsReport;
use teamcraft_crypto::call_recording::ConsentAnswer;
use teamcraft_crypto::call_signal::CallSignalKey;
use teamcraft_crypto::direct_path::DirectPathKey;
use teamcraft_proto::{
  AudioFeature, Base64Bytes, CallClientMessage, CallEvent, CallId, CallParticipant, CallReaction,
  CallServerMessage, DaveKeyBinding, DaveTransitionId, DaveTransitionMode, DeviceId, DirectPathMedia,
  ErrorBody, ErrorCode, LEGACY_SIMULCAST_LAYERS, MAX_NACK_SEQUENCE_NUMBERS, MAX_SIMULCAST_LAYERS,
  MediaCapabilities, MediaStreamId, ScreenAudioTrack, ScreenShareTakeover, TransportFeedback, UserId,
  VideoCodec, VideoFeature, VideoLayerInfo, VideoPublicationId, VideoTrack, VideoTrackKind,
};
use thiserror::Error;
use tracing::{debug, info, trace, warn};
// `std::time::Instant` on native; the browser clock on wasm, where `std` has none.
use web_time::Instant;

use crate::audio_frame::EncodedAudioFrame;
use crate::audio_frame::opus_packet_samples;
use crate::audio_io::AudioDirection;
use crate::bwe::{BweConfig, FeedbackRecorder, SendSideEstimator};
use crate::call_auth::{BindingRole, CallKeyAuthenticator, CallKeyError};
use crate::call_recording_consent::{OwnConsents, RecordingConsents};
use crate::call_recording_notice::{OwnPhase, OwnRecording, Recorder, RecordingNotices};
use crate::call_resilience::CallTransport;
use crate::call_signals::{CallSignals, ReceivedSignal};
use crate::call_video::{IncomingVideo, OutgoingVideo, ReceivedVideoFrame, ReleasedFrame};
use crate::capture_health::StallWindow;
use crate::datagram::{
  DatagramHeader, MediaDatagram, SimulcastLayer, StreamId, TransportSeq, padding_datagram,
};
use crate::dave::{
  DaveCallId, DaveEpoch, DaveError, DaveFrameStats, DaveMemberLeaf, DaveParticipant, DaveParticipantId,
  FrameCodec, MediaKind,
};
use crate::join_probe::{JoinProbe, JoinProbeConfig, LinkMeasurement};
use crate::link_probe::{PriorLink, PriorUplink};
use crate::nack::NackConfig;
use crate::rate_probe::{ProbeOutcome, RateProbeConfig, UplinkProbe};
use crate::retransmit::{RetransmitBudget, RetransmitConfig};
use crate::rtp::{PayloadType, RtpHeader, RtpPacket, RtpTimestamp, SequenceNumber, Ssrc};
use crate::share_policy::UplinkTop;
use crate::uplink_layers::{Adaptation, OwnTrack, UplinkLayers, UplinkPolicy, probe_demand_bps};
use crate::uplink_pacer::UplinkPacer;
use crate::video::EncodedVideoFrame;
use crate::voice_guard::{VoiceGuard, VoiceGuardConfig};
use crate::voice_steps::{VoiceEncoding, VoiceStep, VoiceSteps};

/// How many retired call keys an engine remembers (e2ee.md §8); the oldest goes first. A call with
/// more departures than this is far beyond any meeting size, and an evicted key still needs its
/// binding's time to pass the joiner check.
const MAX_RETIRED_CALL_KEYS: usize = 4096;
/// Direct path offers held for the driver (#127): it takes them after every message; the SFU's rate
/// limit keeps far fewer coming.
const MAX_HELD_DIRECT_OFFERS: usize = 8;
/// RTP timestamp increment per 20 ms Opus frame at 48 kHz: what a packet that isn't valid Opus
/// framing counts as.
const OPUS_FRAME_TICKS: u32 = 960;
/// Voice still lost this long after the own video was held for it steps down too (#1893): what
/// the uplink had queued before the hold has drained by then. A sudden drop from 5 Mbit/s to
/// 500 kbit/s lost voice for a moment only, and stepping it down then kept the camera back for no
/// reason.
const VIDEO_YIELDED_AFTER: Duration = Duration::from_secs(2);
/// How long after a probe's padding the own voice isn't judged by the voice guard: a cluster's
/// trains come a timer tick (~100 ms) apart, and their queue drains within a few hundred ms.
const PADDING_SHADOW: Duration = Duration::from_millis(400);
/// Voice waits unreported this long after an own frame the uplink has to queue, and still arrives
/// (#1889): a slide change's picture of up to a second of its bitrate.
const OWN_BURST_SHADOW: Duration = Duration::from_secs(1);
/// An own frame larger than this share of a second at the estimate is a burst the uplink queues.
const OWN_BURST_SHARE: f64 = 0.25;
/// The own voice counts as speaking until this long after its last frame with voice activity: the
/// gaps between words are shorter, a pause is longer (#1893).
const SPEECH_HANGOVER: Duration = Duration::from_millis(400);
/// A voice below its full step probes for the next one only in a pause of its speech (#1893): a
/// cluster next to the voice on a 64 kbit/s uplink cost it seconds at every turn, and what such a
/// cluster showed was no proof. Someone who talks this long without a pause gets a small one
/// anyway, so a long talk doesn't keep the voice down for good.
const PROBE_IN_SPEECH_AFTER: Duration = Duration::from_secs(20);
/// After a small cluster next to a long talk got through, the next may follow this soon (#1889):
/// a link measured thin that turned fast climbs back step by step within half a minute, not one
/// step every [`PROBE_IN_SPEECH_AFTER`].
const PROBE_IN_SPEECH_AFTER_CARRIED: Duration = Duration::from_secs(2);
/// An estimate below the thin step's bound makes the uplink thin only once it stayed there this
/// long (#1889): a collapse of a fast uplink cuts the estimate at once, and treating it as thin
/// (probes only in pauses and rarely, no demand) kept a presenter's voice and camera down for
/// good after the link came back.
const THIN_ESTIMATE_SUSTAINED: Duration = Duration::from_secs(30);
/// Largest datagram the engine produces; audio frames are far below it.
const MAX_DATAGRAM_BYTES: usize = 1200;
/// Keyframe requests per received track go out at most this often: the SFU's default limit per
/// receiver and track (`KeyframeRequestConfig`), so none is wasted. A keyframe of a big screen
/// takes a while to arrive; asking faster would only produce more of them.
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
/// A prepared DAVE transition whose execution the SFU doesn't announce within this time is
/// executed anyway (#1541): a lost message or a member that never says it's ready must not keep
/// this device on the previous epoch's key. Long enough for every member to process a commit on a
/// slow link; DAVE keeps the previous epoch's decryption keys for 10 s, so receivers that fall
/// behind still decrypt.
const DAVE_TRANSITION_TIMEOUT: Duration = Duration::from_secs(5);
/// A member that left but that a commit carried into a new epoch (#2563) must be out of the DAVE
/// group within this time of its leave, or media stops (e2ee.md §8, "Overlapping departures").
/// What an honest SFU needs: the transition that carried it executes (at most
/// [`DAVE_TRANSITION_TIMEOUT`]), then its removal is proposed and committed, within one commit
/// deadline of the SFU (10 s) if the first committer stalls.
const DEPARTED_MEMBER_REMOVAL_TIMEOUT: Duration = Duration::from_secs(15);
/// With others in the call, a sent DAVE key package that brings no secured media within this time
/// is reported as [`CallEngineEvent::EncryptionFailed`] (#1555): the safety net for an SFU that
/// never says the device was refused (an older one, a lost message). Above the longest wait the
/// SFU allows a joiner whose proposals stalled once: two commit deadlines (10 s each), the members
/// coming back in between (up to 10 s) and the execution (2 s).
const ENCRYPTION_SETUP_TIMEOUT: Duration = Duration::from_secs(60);
/// After a key binding that couldn't be signed elsewhere ([`CallEngine::key_binding_signed`]),
/// joining again may be tried once this passed.
const KEY_BINDING_RETRY: Duration = Duration::from_secs(5);
/// How long after a lost connection this device still asks to carry on in the DAVE group it held
/// (e2ee.md §8, "Short reconnects"). The SFU's grace is shorter; this bounds the window even
/// against an SFU that would stretch it.
const MAX_DAVE_RESUME_AFTER: Duration = Duration::from_secs(30);

/// While the voice goes over the direct path alone during an SFU reconnect (#127), the call's
/// trusted devices are fetched afresh this often: a peer removed from the conversation meanwhile
/// is cut off within it (plus the fetch), not only at the resume.
const BRIDGE_TRUST_INTERVAL: Duration = Duration::from_secs(5);

/// The least time between two re-announcements of the direct path to the SFU after the other
/// device came back (#127): an SFU that keeps saying so can't make this device offer and dial
/// without pause. One that comes sooner is made when the time is up.
const DIRECT_REANNOUNCE_INTERVAL: Duration = Duration::from_secs(2);

/// One call from this device's point of view.
pub struct CallEngine {
  config: CallEngineConfig,
  phase: Phase,
  participants: BTreeMap<DeviceId, CallParticipant>,
  /// Other devices' audio streams: microphones and shared screen sound.
  audio_streams: HashMap<StreamId, (DeviceId, AudioOrigin)>,
  /// This device's shared screen sound.
  screen_audio: ScreenAudioState,
  /// Tracks this device publishes, by the stream id the SFU assigned.
  own_video: HashMap<StreamId, OutgoingVideo>,
  /// The same tracks as announced (kind, codec, layers): to fit them into the uplink and to
  /// publish them again after a rejoin.
  own_tracks: HashMap<StreamId, VideoTrack>,
  /// Publications asked for whose answer hasn't arrived yet, in the order they were asked for.
  pending_publications: VecDeque<PendingPublication>,
  /// Layers of own tracks the SFU asked for; without an entry, all of them.
  sfu_layers: HashMap<StreamId, Vec<u8>>,
  /// Layers of own tracks the driver was last told to send: those for the SFU and the direct
  /// path's.
  sent_layers: HashMap<StreamId, Vec<u8>>,
  /// Layers of own tracks that go to the SFU; without an entry, all that are sent.
  sfu_bound_layers: HashMap<StreamId, Vec<u8>>,
  /// The layer of each own track the direct path of a 1:1 call carries (#127).
  direct_layers: HashMap<StreamId, u8>,
  /// Received tracks whose keyframe this device asked for, for the direct path to ask too (#127).
  direct_keyframe_asks: Vec<MediaStreamId>,
  /// Missing packets of received tracks this device asked for, for the direct path (#127).
  direct_nacks: Vec<DirectNack>,
  uplink_layers: UplinkLayers,
  /// Own tracks whose encoders follow the uplink's bitrate per layer
  /// ([`CallEngine::publish_adaptive_video`]).
  adaptive_tracks: HashMap<StreamId, Adaptation>,
  /// Bitrates per layer the driver was last told to encode adaptive own tracks at (it starts
  /// with the layers' own).
  bitrates_announced: HashMap<StreamId, Vec<(u8, u32)>>,
  /// Layers of own tracks the SFU was last told the uplink carries (it starts with all of them);
  /// without an entry, unknown to it (after a rejoin).
  uplink_announced: HashMap<StreamId, Vec<u8>>,
  /// The highest layer of an own track its encoders keep up with (#1762: a camera on an
  /// overloaded machine leaves its top layers out); without an entry, all of them.
  encoder_top_layers: HashMap<StreamId, u8>,
  uplink_policy: UplinkPolicy,
  /// What this device's connection drains, where the transport measures that itself (the browser's
  /// WebSocket fallback, #1848): the uplink's estimate for the own layers, in place of the one from
  /// feedback, which misreads TCP.
  maybe_uplink_capacity_bps: Option<u32>,
  /// Other devices' tracks this device receives, with the highest layer asked for.
  subscriptions: HashMap<StreamId, u8>,
  /// How long the SFU keeps this device's slot after the connection was lost.
  maybe_reconnect_grace: Option<Duration>,
  /// How missing video packets are asked for again, from the SFU's last `joined`; `None` before,
  /// and from an SFU that resends nothing (#1762).
  maybe_nack: Option<NackConfig>,
  /// How long own video packets are kept to send again when the SFU didn't get them (#2189): the
  /// window from the SFU's last `joined`; `None` before, and from an SFU that resends nothing.
  maybe_retransmit: Option<RetransmitConfig>,
  /// What the uplink may carry of own packets sent again.
  retransmit_budget: RetransmitBudget,
  /// What own video the direct path's receiver may have sent again (#127), apart from the SFU's.
  direct_retransmit_budget: RetransmitBudget,
  /// What moves the current session to another connection without a rejoin (#1309), from the
  /// SFU's last `joined`; `None` from an SFU that sends none, and while away.
  maybe_switch_secret: Option<Base64Bytes>,
  /// The video codecs every other device that receives video decodes, as the SFU last said
  /// (#565); `None` before it said (an older SFU never does): H.264 only.
  maybe_decodable: Option<Vec<VideoCodec>>,
  /// The video codecs at least one other device decodes as a layer in another codec than its
  /// track, as the SFU last said (#1733); empty from an SFU that forwards no such layers.
  decodable_by_some: Vec<VideoCodec>,
  /// The most simulcast layers per track the SFU takes, as its last `joined` said (#978;
  /// [`LEGACY_SIMULCAST_LAYERS`] from an SFU that says nothing); `None` before the first.
  maybe_sfu_layer_limit: Option<u8>,
  /// Tracks other devices publish.
  remote_video: HashMap<StreamId, IncomingVideo>,
  maybe_dave: Option<DaveParticipant>,
  /// The DAVE transition prepared here whose execution is awaited, with the time it is executed
  /// without the SFU (set on the first timer tick after preparing).
  maybe_pending_transition: Option<PendingTransition>,
  /// The current DAVE session sent its key package and waits to be added to the group.
  has_sent_key_package: bool,
  /// The current DAVE session's key package, held back until its binding is signed elsewhere
  /// ([`CallKeyAuthenticator::signs_later`]).
  maybe_unsigned_key_package: Option<UnsignedKeyPackage>,
  /// Since when this device waits for secured media with others in the call
  /// ([`ENCRYPTION_SETUP_TIMEOUT`]); set on the first timer tick of the wait.
  maybe_securing_since: Option<Instant>,
  /// [`CallEngineEvent::EncryptionFailed`] went out for the current DAVE session.
  has_reported_encryption_failure: bool,
  /// Frame failures of the DAVE sessions before the current one (a rejoin starts a new one).
  earlier_dave_stats: DaveFrameStats,
  maybe_trusted_roster: Option<BTreeSet<DeviceId>>,
  maybe_authenticator: Option<Arc<dyn CallKeyAuthenticator>>,
  /// The other device's direct path offers (#127), until the driver takes them.
  direct_offers: Vec<RelayedDirectOffer>,
  /// This device's reactions and raised hand, and the others' it took (#2324).
  signals: CallSignals,
  /// What the driver says its direct path carries; the SFU hears it again after every (re)join.
  maybe_direct_media: Option<DirectPathMedia>,
  /// The own audio stream of the slot the lost connection had: the direct path keeps carrying the
  /// voice on it while the SFU connection is re-established (#127, [`Self::is_direct_bridge_open`]).
  maybe_held_audio_stream: Option<StreamId>,
  /// The driver's direct path offers again (#127): after this device's rejoin carried on in its
  /// DAVE group, or the other device's did, an offer sent while either was away was lost.
  is_direct_offer_due: bool,
  /// The other device of the pair when the SFU connection was lost (#127): the voice goes on over
  /// the direct path only to it, and only while the call's trusted roster still has it.
  maybe_held_peer: Option<DeviceId>,
  /// When the trusted devices were last asked for while the voice goes over the direct path alone.
  maybe_bridge_trust_asked_at: Option<Instant>,
  /// When the direct path was last announced again for the other device's return, and whether a
  /// return that came too soon after waits for [`DIRECT_REANNOUNCE_INTERVAL`].
  maybe_reannounced_at: Option<Instant>,
  is_reannounce_pending: bool,
  /// Counts the DAVE groups this device was in during the call (a rejoin without a resume, the SFU
  /// starting the group over): the direct path's key belongs to one group, whatever its epoch.
  dave_group: u64,
  /// DAVE keys of other members from verified call key bindings (e2ee.md §8).
  verified_keys: HashMap<DeviceId, Vec<u8>>,
  /// DAVE keys of devices that left this call: never accepted again in it, so the SFU can't bring a
  /// departed device back with its old binding and key package (e2ee.md §8). Kept across
  /// reconnects; a device that comes back joins with a fresh key.
  retired_keys: RetiredKeys,
  /// Devices the SFU said left whose leaf may still be in the DAVE group (#2563): each gets one
  /// commit that carries its untouched leaf, and a deadline to be out of the group.
  departures: HashMap<DeviceId, Departure>,
  /// The verified keys from before a reconnect, until the rejoin's participant list says who left
  /// meanwhile; their keys are retired then.
  keys_before_reconnect: HashMap<DeviceId, Vec<u8>>,
  /// The DAVE group held across a lost connection, until the SFU resumed it and the resume passed
  /// the checks: no media is encrypted or decrypted with it meanwhile.
  resume: DaveResume,
  /// When the connection was lost, for [`MAX_DAVE_RESUME_AFTER`].
  maybe_lost_at: Option<Instant>,
  /// The driver can bring the trusted roster up to date during the call
  /// ([`Self::enable_roster_refresh`]).
  refreshes_roster: bool,
  /// DAVE changes held, in order, while the driver brings the trusted roster up to date: they
  /// named a device the roster doesn't have yet (one added to the conversation during the call).
  held_dave: Vec<CallEvent>,
  /// The driver was asked for the roster of the changes held now ([`Self::take_roster_request`]).
  is_roster_requested: bool,
  /// Media was secured since the last `joined`: the first time is a step of the join, in the debug
  /// log (#2419); the rekeys after it are not.
  is_secured_since_joined: bool,
  /// A member failed key verification: media stays off for this call.
  is_compromised: bool,
  /// The call is over for this device whatever happens to the connection: the SFU refused the
  /// join, a host removed the user or ended the call, or the device joined on another connection.
  is_over: bool,
  /// The connection is of no use any more and the driver joins again after this long
  /// ([`Self::take_join_refusal`]): the SFU turned the last join away for now (this device joins
  /// the call too often, #1227), or a resumed DAVE group failed its checks.
  maybe_join_retry_after: Option<Duration>,
  has_reported_unauthenticated_keys: bool,
  uplink: SendSideEstimator,
  /// What becomes of the own voice on the uplink: while it is lost, the own video stops (#1871).
  uplink_voice: VoiceGuard,
  /// Whether the own video is held for the voice: while the voice is hurt, thin, or video waits
  /// for a probe's proof.
  is_video_held_for_voice: bool,
  /// Whether the uplink carries no layer of an own track: the estimate is below the audio-only
  /// floor (#1891, [`UplinkPolicy::audio_reserve_bps`] plus the lowest layer).
  is_video_floored: bool,
  /// What the UI was last told ([`CallEngineEvent::VideoHeldForVoice`]): held or floored.
  is_video_held_told: bool,
  /// What the SFU was last told of the uplink's voice ([`CallClientMessage::UplinkHurt`]).
  is_uplink_hurt_told: bool,
  /// When an own video frame went out that the uplink has to queue (#1889): voice behind it
  /// waits and still arrives.
  maybe_burst_sent_at: Option<Instant>,
  /// The own video's packets for the SFU, paced onto the uplink (#2465): a slide or keyframe
  /// handed to the transport at once lost its tail in a home router's queue. They are numbered
  /// for the estimator when they leave ([`Self::send_paced_video`]).
  uplink_pacer: UplinkPacer,
  maybe_video_held_since: Option<Instant>,
  /// The own video waits for a probe's proof of room next to the voice (#1893).
  is_video_proof_wanted: bool,
  /// When the uplink rate probe last sent padding: voice sent along with it isn't judged.
  maybe_padding_sent_at: Option<Instant>,
  /// The own voice's last frame with voice activity, and since when it speaks without a pause.
  maybe_spoke_at: Option<Instant>,
  maybe_speaking_since: Option<Instant>,
  /// When the last uplink rate probe's cluster started.
  maybe_probe_started_at: Option<Instant>,
  /// Whether the last cluster got through: the next small one next to a long talk may come sooner.
  has_last_probe_carried: bool,
  /// Since when the uplink estimate is below the thin step's bound (#1889).
  maybe_estimate_thin_since: Option<Instant>,
  /// It stayed there for [`THIN_ESTIMATE_SUSTAINED`]: the uplink is thin by its estimate.
  is_estimate_thin_sustained: bool,
  /// How the running cluster stands to the own voice: what it shows counts for the voice's step
  /// only when it ran in a pause, or was the small one a long talk gets.
  probe_voice: ProbeVoice,
  /// The probe at the join showed a thin uplink (#1893): a camera published after it doesn't
  /// start the voice over on its start step, next to the camera.
  is_uplink_measured_thin: bool,
  /// What a measurement before the join showed (#1959), until the join takes it.
  maybe_prior_link: Option<PriorLink>,
  /// The own voice's bitrate and packet length on a thin uplink (#1893).
  voice_steps: VoiceSteps,
  downlink_feedback: FeedbackRecorder,
  /// Base for the SFU's arrival times in uplink feedback (only differences matter).
  uplink_feedback_epoch: Instant,
  /// The padding the SFU takes for probing the uplink at the start, from its last `joined`;
  /// `None` from an SFU that takes none (#1762).
  maybe_probe_bytes: Option<u32>,
  /// The uplink's probe while it runs, and what it showed.
  maybe_uplink_probe: Option<JoinProbe>,
  /// Padding that probes the uplink while own layers are held back for it (#1792).
  uplink_rate_probe: UplinkProbe,
  maybe_uplink_measurement: Option<LinkMeasurement>,
  /// What the SFU's probe of the downlink showed, as it said.
  maybe_downlink_measurement: Option<LinkMeasurement>,
  /// When the engine was made: the base of arrival times for the jitter of received video.
  started_at: Instant,
  microphone_rtp: AudioRtpState,
  /// The own voice's thin copy counts on its own (#1893 step 3).
  thin_voice_rtp: AudioRtpState,
  /// Whether the driver was told to send the thin copy.
  is_thin_voice_sent: bool,
  /// A receiver in the call is on a thin downlink and takes the thin copies (the SFU says so).
  is_thin_voice_wanted: bool,
  screen_rtp: AudioRtpState,
  last_event_seq: u64,
  is_muted: bool,
  /// The mute state the SFU was last told (it starts a slot unmuted).
  is_mute_announced: bool,
  /// This device's recording and the notices it sent (e2ee.md §8.3).
  own_recording: OwnRecording,
  /// Who else records, from their signed notices.
  recording_notices: RecordingNotices,
  /// What the app was last told about the own notice's confirmation.
  is_recording_unconfirmed_reported: bool,
  /// The others' signed answers to recordings that ask for consent (#2115): to this device's own
  /// recording, and to the others' (who is left out of them).
  recording_consents: RecordingConsents,
  /// This device's answers to the others' recordings.
  own_consents: OwnConsents,
  /// The devices this device's own recording that asked for consent may record: those with a
  /// verified "allow" for its take. Kept up to date for the driver's mix, frame by frame.
  own_admitted: Vec<DeviceId>,
  /// What the app was last told about the own recording's consents.
  maybe_own_consent_reported: Option<OwnConsentStatus>,
  /// What the app was last told about the others who record.
  recorders_reported: Vec<Recorder>,
  is_deafened: bool,
  outputs: VecDeque<EngineOutput>,
}

/// The other device's direct path offer as the SFU relayed it (#127).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayedDirectOffer {
  pub from: DeviceId,
  pub sealed: Base64Bytes,
  /// Where the SFU sees the other device's call connection come from: what birthday probing may
  /// aim at.
  pub maybe_observed_ip: Option<std::net::IpAddr>,
}

/// Static settings of a call.
#[derive(Debug, Clone)]
pub struct CallEngineConfig {
  pub user_id: UserId,
  pub device_id: DeviceId,
  pub capabilities: MediaCapabilities,
  pub bwe: BweConfig,
}

/// The most NACKs that wait for the direct path between two of its looks: older ones are dropped
/// (the packets they name are late by then anyway).
const MAX_WAITING_DIRECT_NACKS: usize = 16;

/// Packets of a received track this device misses (#127): `layer` of `stream_id`, by RTP sequence
/// number, for the direct path to ask its sender for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectNack {
  pub stream_id: MediaStreamId,
  pub layer: u8,
  pub sequence_numbers: Vec<u16>,
}

/// Something the driver has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineOutput {
  /// Send on the signaling stream.
  Signal(CallClientMessage),
  /// Send as a QUIC datagram.
  Datagram(Vec<u8>),
  /// Send on the direct path of a 1:1 call only (#127): an own video packet of the layer the direct
  /// path carries, without a transport sequence number (the SFU's uplink estimate never sees it).
  DirectDatagram(Vec<u8>),
  /// Send on the direct path of a 1:1 call only (#127): an own voice packet while the SFU
  /// connection is re-established, without a transport sequence number, past the video's queue.
  DirectAudio(Vec<u8>),
  /// Tell the app.
  Event(CallEngineEvent),
}

/// What the app hears about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallEngineEvent {
  Joined {
    call_id: CallId,
    participants: Vec<CallParticipant>,
  },
  ParticipantJoined(CallParticipant),
  ParticipantLeft(DeviceId),
  /// This device's connection was lost; the driver is getting it back into the call. Media is
  /// paused meanwhile.
  Reconnecting,
  /// Back in the call on a new connection; changes while away came as the usual events.
  Reconnected,
  /// Not from the engine but from the media driver: what carries the call to the SFU, at the start
  /// and after a rejoin. The UI says when it is the fallback (ARCHITECTURE.md §6.6).
  TransportChanged(CallTransport),
  /// Not from the engine but from the media driver: this device can't decode all the video it
  /// receives and asks for lower layers than its tiles want (#1762); `false` once it is back to
  /// what they want. The UI says the computer is busy.
  DecodeLimited(bool),
  /// The own video is held back for the own voice (#1871, #1891): while the voice is lost on the
  /// uplink, or the estimate is below the audio-only floor and the uplink carries none of an own
  /// track's layers. The UI says so, so nobody wonders why the camera froze. `false` once it goes
  /// out again.
  VideoHeldForVoice(bool),
  /// A publisher's uplink carries none of the layers of `stream_id` now, or does again (#1891):
  /// its tile says why the picture stopped.
  RemoteVideoPaused {
    stream_id: MediaStreamId,
    is_paused: bool,
  },
  /// The SFU holds the video it sends this device back while this device's voice is being lost
  /// (#1891): the call screen says so.
  VideoYieldedForVoice(bool),
  /// How the own voice is to be encoded from now on (#1893): a lower bitrate in longer packets
  /// while the uplink is thin, the full voice again once it has room.
  VoiceEncoding(VoiceEncoding),
  /// Whether the own voice is to be sent a second time, at the thinnest step, for receivers on
  /// thin downlinks (#1893 step 3): the driver runs a second encoder while it is, and hands its
  /// frames to [`CallEngine::send_thin_audio`]. Only while the own voice is on its full step and
  /// the uplink has room for both.
  ThinVoice(bool),
  /// Not from the engine but from the media driver: an own track's capture gets buffers from its
  /// source it can't turn into pictures (#1805), so the others see a still picture. What came over
  /// the judged window. The UI tells the sharer, and the call's crash reports hear of it.
  CaptureStalled {
    kind: VideoTrackKind,
    window: StallWindow,
  },
  /// Not from the engine but from the media driver: that capture gives pictures again.
  CaptureRecovered(VideoTrackKind),
  /// Not from the engine but from the media driver: WebCodecs closed an audio codec after an
  /// error and the driver built a new one (#2460), so the call went on with a short gap in that
  /// audio. The call's crash reports hear of it.
  AudioCodecRebuilt(AudioCodecRole),
  /// Not from the engine but from the media driver: this device's microphone or speakers stopped
  /// and reopening them keeps failing (#2690); the driver goes on trying. The UI says so.
  AudioDeviceFailed(AudioDirection),
  /// Not from the engine but from the media driver: that device works again.
  AudioDeviceRestored(AudioDirection),
  /// Not from the engine but from the media driver: the chosen microphone or speakers kept
  /// failing (listed, but off or with another computer), so the system default stands in for
  /// them (#2706). The UI says so and uses the default for the rest of the call.
  AudioDeviceStandIn {
    is_microphone: bool,
    is_speakers: bool,
  },
  /// Not from the engine but from the media driver: the call switched to newly chosen audio
  /// devices; earlier failures and stand-ins are over.
  AudioDevicesSwitched,
  /// Another device's capture of a track this device receives stalled (`is_stalled`) or gives
  /// pictures again (#1805), as its frames say: the UI tells whose video isn't updating.
  RemoteCaptureStalled {
    device: DeviceId,
    kind: VideoTrackKind,
    is_stalled: bool,
  },
  /// Another device's connection was lost; it keeps its place while it reconnects.
  ParticipantReconnecting(DeviceId),
  ParticipantReconnected(DeviceId),
  /// Another device's call key binding didn't verify (forged, another device's, or one that left
  /// the call): it isn't let into the DAVE group and gets no media key (e2ee.md §8, #1753).
  MemberRefused(DeviceId),
  /// The DAVE group held across a lost connection couldn't be resumed: the device joins the group
  /// afresh (a short gap in media). For the crash reports' call problems.
  DaveResumeFailed(DaveResumeFailure),
  ActiveSpeakers(Vec<DeviceId>),
  /// Another device reacted (#2324): the reaction floats over the stage for a moment.
  Reaction {
    device_id: DeviceId,
    reaction: CallReaction,
  },
  /// Another device raised or lowered its hand (#2324). A device that leaves lowers it; after this
  /// device's own reconnect, the others tell their raised hands again.
  HandRaised {
    device_id: DeviceId,
    is_raised: bool,
  },
  /// Another device muted or unmuted its microphone.
  ParticipantMuted {
    device_id: DeviceId,
    is_muted: bool,
  },
  /// The other devices that record the call (or ask to) changed (e2ee.md §8.3): all of them, by
  /// device, with this device's answers and who allowed which recording (#2115).
  RecordersChanged(Vec<Recorder>),
  /// The consents to this device's own recording that asks for them changed (#2115), or it
  /// stopped asking (`None`).
  OwnRecordingConsent(Option<OwnConsentStatus>),
  /// This device records, and the SFU hasn't confirmed keeping its notice for a while (or has
  /// again): the others may not see the recording.
  OwnRecordingUnconfirmed(bool),
  /// The DAVE group (re)keyed; media is end-to-end encrypted. Compare `privacy_code` out of band.
  Secured {
    epoch: u64,
    privacy_code: String,
  },
  /// This device couldn't be added to the call's end-to-end encryption (#1555): the SFU refused
  /// it after its joins stalled the group, or nothing secured the media in time. No media flows;
  /// the user can leave, or join again once `retry_after` passed (zero: at once).
  EncryptionFailed {
    retry_after: Duration,
  },
  /// A step of this device's way into the call's encryption after `joined` (#2419): the drivers'
  /// telemetry tells from the last one where a join that doesn't secure its media got stuck.
  /// Nothing for the UI.
  JoinStep(JoinStep),
  /// This device's DAVE key needs its binding to the device, which is signed elsewhere
  /// ([`CallKeyAuthenticator::signs_later`]): the host signs it and hands it in with
  /// [`CallEngine::key_binding_signed`]; the key package waits for it.
  KeyBindingWanted {
    call_id: CallId,
    dave_public_key: Vec<u8>,
  },
  /// A decrypted audio frame for the jitter buffer (one per sender and origin).
  AudioFrame {
    sender: DeviceId,
    origin: AudioOrigin,
    sequence_number: SequenceNumber,
    opus: Vec<u8>,
  },
  /// A video track was published; for this device's own tracks it carries the stream id to send
  /// on. Subscribe to other devices' tracks with [`CallEngine::subscribe_video`].
  VideoPublished(VideoTrack),
  /// Another device's track goes on with other layers (#2417: a screen share stepped its size or
  /// codec): same stream, subscription and tile; the picture shown stays until the new layers'
  /// keyframes.
  VideoTrackChanged(VideoTrack),
  VideoUnpublished(MediaStreamId),
  /// Not from the engine but from the media driver: an own track ended by itself (a camera
  /// unplugged or taken away by the system, a share ended from the system's indicator or the
  /// browser's bar, an encoder that kept failing). The driver already stopped and unpublished it;
  /// the UI shows it off. A track the user stopped or replaced is not reported.
  OwnVideoEnded {
    kind: VideoTrackKind,
    end: OwnVideoEnd,
  },
  /// Not from the engine but from the media driver, once per call (#1793): an own track goes out in
  /// a codec not every other device decodes, because this browser can't encode H.264. Those
  /// devices get no video from this one; the UI says so.
  OwnVideoNotDecodableByAll,
  /// This device's screen share ended because another device started one (a call has one screen
  /// share at a time; the SFU lets the latest win). The engine no longer sends it, nor its sound;
  /// the driver stops capturing it and reports [`CallEngineEvent::OwnVideoEnded`] with
  /// [`OwnVideoEnd::TakenOver`]. Also after a rejoin, when it happened while away.
  ScreenShareTakenOver(ScreenShareTakeover),
  /// A device (this one included) started or stopped sending its shared screen's sound.
  ScreenAudioChanged {
    device_id: DeviceId,
    is_shared: bool,
  },
  /// A decrypted, complete video frame for the decoder.
  VideoFrame(ReceivedVideoFrame),
  /// Encode a keyframe on this layer of an own track soon (a receiver switched to it).
  KeyframeRequested {
    stream_id: MediaStreamId,
    layer: u8,
  },
  /// The layers of an own track someone receives; the others may be paused.
  LayersNeeded {
    stream_id: MediaStreamId,
    layers: Vec<u8>,
  },
  /// Encode the layers of an own track of [`CallEngine::publish_adaptive_video`] at these
  /// bitrates, (layer, bit/s) for every layer: a camera's top sent layer at less than its own
  /// while the uplink can't carry all of it (#939), each layer at its own again once it can.
  LayerBitrates {
    stream_id: MediaStreamId,
    bitrates: Vec<(u8, u32)>,
  },
  MuteChanged(bool),
  DeafenChanged(bool),
  /// The meeting host muted everyone (the engine muted itself; `MuteChanged` follows).
  MutedByHost {
    by_user_id: UserId,
  },
  /// The meeting host removed this user; the SFU closes the connection.
  RemovedByHost {
    by_user_id: UserId,
  },
  /// The meeting host ended the call for everyone; the SFU closes the connection.
  EndedByHost {
    by_user_id: UserId,
  },
  /// This device joined the call on another connection (another window); this one ends.
  ConnectionReplaced,
  /// Estimated uplink bandwidth and loss after new feedback. Audio encoders plan their forward
  /// error correction for `loss_percent`.
  UplinkEstimate {
    bps: u32,
    loss_percent: u8,
  },
  /// The SFU proposed members without a trusted roster to check them against.
  UntrustedRoster,
  /// No authenticator: DAVE members are not bound to device identities (development only).
  UnauthenticatedKeys,
  /// The video codecs every other device that receives video decodes changed (#565): a driver
  /// checks its own tracks against [`CallEngine::video_codec_for`] and publishes a track anew in
  /// another codec where the answer changed.
  DecodableVideoCodecs(Vec<VideoCodec>),
  /// The SFU rejected a request.
  Error(ErrorBody),
}

/// How far this device got into the call's encryption since `joined`, in order
/// ([`CallEngineEvent::JoinStep`], #2419). `joined` itself and [`CallEngineEvent::Secured`] are
/// events of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinStep {
  /// The SFU's external sender came and this device's key package went out: the members (or the
  /// founder) have to commit its proposal next.
  KeyPackageSent,
  /// A DAVE change waits until the driver brought the call's roster up to date: it named a device
  /// the roster doesn't have yet.
  AwaitingRoster,
  /// This device committed proposals before its media was first secured: the group's founder
  /// commits the second device's proposal.
  CommitSent,
  /// The welcome into the group was processed: the switch to the new epoch's key comes next.
  WelcomeProcessed,
}

/// Why a held DAVE group wasn't resumed after a rejoin ([`CallEngineEvent::DaveResumeFailed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaveResumeFailure {
  /// The SFU didn't resume it (it restarted, or started the group over).
  NotResumed,
  /// It held a member the call's roster no longer has, or one that left while this device was away.
  MemberOffRoster,
}

/// Which audio codec the driver rebuilt ([`CallEngineEvent::AudioCodecRebuilt`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodecRole {
  /// An own encoder: the microphone, its thin copy or a shared screen's sound.
  Encoder,
  /// A remote stream's decoder.
  Decoder,
}

/// When an own track that ended by itself ([`CallEngineEvent::OwnVideoEnded`]) ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnVideoEnd {
  /// Before its first encoded picture: a start that failed. A native caller waiting for the
  /// first picture (`FirstPicture`) hears about it there too, with the cause.
  BeforeFirstPicture,
  /// After it sent pictures: the camera or share went away mid-call.
  WhileSending,
  /// A screen share another device's share replaced ([`CallEngineEvent::ScreenShareTakenOver`]).
  TakenOver {
    by_user_id: UserId,
    by_device_id: DeviceId,
  },
  /// Its encoder kept failing: the browser can't encode it in a codec the call uses. The camera or
  /// share itself was fine.
  EncodingFailed,
}

/// A driver's view of the publication of one of its own tracks (#929): the id it published the
/// track under ([`CallEngine::publish_video`]) and the stream the SFU confirmed for it. Following
/// the engine's events, it takes exactly the answer to its own request, never one meant for an
/// earlier or later track of the same kind. Stopping the track, confirmed or not, goes through
/// [`CallEngine::withdraw_video`] with the id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnPublication {
  pub id: VideoPublicationId,
  /// `None` until the SFU confirmed the publication, and again once it dropped the stream (a
  /// rejoin without the slot) until the engine's renewed request under the same id is confirmed.
  pub maybe_stream_id: Option<MediaStreamId>,
}

/// What a driver counts during a call, for tests and diagnostics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallStats {
  /// Audio frames (20 ms) sent and received; video is counted per kind below.
  pub frames_sent: u64,
  pub frames_received: u64,
  /// 20 ms mix frames with audible content.
  pub audible_frames_played: u64,
  pub camera: VideoStats,
  pub screen: VideoStats,
  pub maybe_privacy_code: Option<String>,
  /// Frames DAVE couldn't encrypt or decrypt over the whole call, by cause.
  pub encryption: DaveFrameStats,
}

/// One kind of video (camera or screen) during a call. Encoded pictures count per layer: a
/// captured frame becomes up to four pictures with simulcast.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VideoStats {
  /// Frames the own capture delivered.
  pub frames_captured: u64,
  /// Of those, frames that showed nothing but black (`picture_check`).
  pub frames_black: u64,
  /// Pictures the own encoders produced.
  pub pictures_encoded: u64,
  /// Own pictures sent to the SFU.
  pub pictures_sent: u64,
  /// Own pictures not sent: the track not (yet) confirmed, the call not yet secured, or
  /// encryption or packetization failed.
  pub pictures_dropped: u64,
  /// Own pictures of layers nobody receives or the uplink can't carry (not a failure).
  pub pictures_paused: u64,
  /// Pictures of others' tracks of this kind that arrived (decrypted).
  pub pictures_received: u64,
}

/// What became of an own video picture handed to [`CallEngine::send_video`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoSendOutcome {
  Sent,
  /// The SFU hasn't confirmed the track (yet), or it was unpublished.
  NotPublished,
  /// Nobody receives this layer, or the uplink can't carry it.
  LayerPaused,
  /// DAVE isn't ready yet: nothing leaves unencrypted.
  NotSecured,
  /// The frame isn't in the codec the track is published in (an encoder's late output after
  /// the track switched codec, #565): viewers couldn't decode it, and DAVE would cut it up as
  /// the wrong codec's format (#1733).
  WrongCodec,
  /// Encryption or packetization failed (logged by the engine).
  Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
  Idle,
  Joining,
  Joined {
    call_id: CallId,
    audio_stream: StreamId,
  },
  /// The connection was lost; waiting for a new one.
  Reconnecting {
    call_id: CallId,
  },
  /// Sent `join` on a new connection; the SFU's `joined` resumes the call.
  Rejoining {
    call_id: CallId,
  },
}

/// A DAVE group held across a lost connection (e2ee.md §8, "Short reconnects").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DaveResume {
  /// Nothing held: media runs on the current group as usual.
  None,
  /// Kept while away, for the rejoin to ask the SFU to carry on in it.
  Held,
  /// Back in the call; the SFU's next word must be `dave_resumed`. Anything else drops the group.
  AwaitingResumed,
}

/// Where a media datagram came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DatagramSource {
  Sfu,
  /// The direct path of a 1:1 call (#127).
  Direct,
}

/// Which of a device's audio streams a frame belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioOrigin {
  Microphone,
  /// The sound of a shared screen or window (system audio).
  Screen,
}

/// This device's screen sound: requested from the SFU, then sent on the stream it assigned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenAudioState {
  Off,
  Requested,
  Publishing(StreamId),
}

/// How an uplink rate probe's cluster stands to the own speech (#1893).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeVoice {
  /// It ran in a pause: what it showed counts.
  InPause,
  /// The own voice spoke while it ran: what it showed is no proof for the voice's step.
  NextToSpeech,
  /// The small cluster a long talk without a pause gets: it counts.
  LongSpeech,
}

/// A video publication asked for whose answer (the SFU's `video_published`) hasn't arrived yet.
struct PendingPublication {
  id: VideoPublicationId,
  kind: VideoTrackKind,
  codec: VideoCodec,
  layers: Vec<VideoLayerInfo>,
  /// The driver stopped the track before the answer came: the track the answer brings has no
  /// sender and is unpublished at once (#929).
  is_withdrawn: bool,
  /// The driver's encoders follow [`CallEngineEvent::LayerBitrates`].
  adaptation: Adaptation,
  /// The own track this publication goes on from (#2417, [`CallEngine::replace_video`]).
  maybe_replaces: Option<StreamId>,
}

/// A prepared DAVE transition waiting for [`CallEvent::DaveExecuteTransition`].
#[derive(Debug, Clone, Copy)]
struct PendingTransition {
  id: DaveTransitionId,
  /// When it is executed without the SFU; `None` until the first timer tick sets it.
  maybe_deadline: Option<Instant>,
}

/// A DAVE key package waiting for the binding of its key ([`CallEngine::key_binding_signed`]).
struct UnsignedKeyPackage {
  key_package: Vec<u8>,
  dave_public_key: Vec<u8>,
}

/// What the SFU's `joined` says about the call when this device comes back.
struct RejoinedState {
  participants: Vec<CallParticipant>,
  video_tracks: Vec<VideoTrack>,
  screen_audio_tracks: Vec<ScreenAudioTrack>,
  maybe_screen_share_taken_over: Option<ScreenShareTakeover>,
}

/// RTP numbering of one outgoing audio stream.
/// Which of the own audio a packet is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioCopy {
  /// The microphone's voice, as its voice step says.
  Voice,
  /// The voice's thin copy for receivers on thin downlinks (#1893 step 3).
  ThinVoice,
  /// The shared screen's sound.
  Screen,
}

#[derive(Debug, Clone, Copy)]
struct AudioRtpState {
  sequence: SequenceNumber,
  timestamp: RtpTimestamp,
}

#[derive(Debug, Error)]
pub enum CallEngineError {
  #[error("event sequence jumped from {last} to {received}")]
  SequenceGap { last: u64, received: u64 },
  #[error("protocol violation: {0}")]
  Protocol(&'static str),
  #[error("DAVE: {0}")]
  Dave(#[from] DaveError),
  #[error("call key: {0}")]
  CallKey(#[from] CallKeyError),
  #[error("device {0} is in the DAVE group without a verified call key")]
  UnverifiedMember(DeviceId),
  #[error("device {0} came with the call key it had before it left the call")]
  RetiredKey(DeviceId),
}

/// Call keys of devices that left, bounded by [`MAX_RETIRED_CALL_KEYS`] (oldest evicted first).
#[derive(Debug, Default)]
struct RetiredKeys {
  keys: HashSet<(DeviceId, Vec<u8>)>,
  order: VecDeque<(DeviceId, Vec<u8>)>,
}

impl RetiredKeys {
  fn retire(&mut self, device: DeviceId, key: Vec<u8>) {
    if !self.keys.insert((device, key.clone())) {
      return;
    }
    self.order.push_back((device, key));
    while self.order.len() > MAX_RETIRED_CALL_KEYS {
      if let Some(oldest) = self.order.pop_front() {
        self.keys.remove(&oldest);
      }
    }
  }

  fn contains(&self, device: DeviceId, key: &[u8]) -> bool {
    self.keys.contains(&(device, key.to_vec()))
  }
}

/// A device that left the call while its leaf may still be in the DAVE group (#2563).
#[derive(Debug)]
struct Departure {
  /// The verified key it had, retired when it left.
  key: Vec<u8>,
  /// Set on the first timer tick after the leave: [`DEPARTED_MEMBER_REMOVAL_TIMEOUT`] from then.
  maybe_deadline: Option<Instant>,
  grace: DepartureGrace,
}

/// Whether a commit may still carry a departed member's untouched leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepartureGrace {
  /// No commit since it left: the first one may still carry it.
  Open,
  /// A commit carried it: the next one must take it out, and the deadline must not pass.
  Used,
  /// The deadline passed before any commit carried it.
  Expired,
}

/// How this device's recording treats the others (#2115, the signed policy's `consent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingConsentRule {
  /// Everybody is told; it records everybody it hears.
  TellOnly,
  /// Everybody is asked; it records only who allowed it.
  AskEverybody,
}

/// What this device's recording may take in right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingAdmission<'a> {
  /// Nothing: no recording, or one that still waits for the others' answers.
  Nobody,
  /// Everybody it hears (a recording that only tells).
  Everybody,
  /// Only these devices' voices, and its own (a recording that asked for consent).
  Only(&'a [DeviceId]),
}

/// The answers to this device's recording that asks for consent (#2115).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnConsentStatus {
  /// It waits for answers and records nothing yet.
  pub is_waiting: bool,
  pub allowed: Vec<DeviceId>,
  pub declined: Vec<DeviceId>,
  /// In the call, and no verified answer yet: left out until they allow it.
  pub unanswered: Vec<DeviceId>,
}

impl CallEngine {
  pub fn new(config: CallEngineConfig, now: Instant) -> Self {
    let uplink = SendSideEstimator::new(config.bwe);
    let uplink_layers = UplinkLayers::new(config.bwe.start_bps);
    Self {
      config,
      phase: Phase::Idle,
      participants: BTreeMap::new(),
      audio_streams: HashMap::new(),
      screen_audio: ScreenAudioState::Off,
      own_video: HashMap::new(),
      own_tracks: HashMap::new(),
      pending_publications: VecDeque::new(),
      sfu_layers: HashMap::new(),
      sent_layers: HashMap::new(),
      sfu_bound_layers: HashMap::new(),
      direct_layers: HashMap::new(),
      direct_keyframe_asks: Vec::new(),
      direct_nacks: Vec::new(),
      uplink_layers,
      adaptive_tracks: HashMap::new(),
      bitrates_announced: HashMap::new(),
      uplink_announced: HashMap::new(),
      encoder_top_layers: HashMap::new(),
      uplink_policy: UplinkPolicy::default(),
      maybe_uplink_capacity_bps: None,
      subscriptions: HashMap::new(),
      maybe_reconnect_grace: None,
      maybe_nack: None,
      maybe_retransmit: None,
      retransmit_budget: RetransmitBudget::default(),
      direct_retransmit_budget: RetransmitBudget::default(),
      maybe_switch_secret: None,
      maybe_decodable: None,
      decodable_by_some: Vec::new(),
      maybe_sfu_layer_limit: None,
      remote_video: HashMap::new(),
      maybe_dave: None,
      maybe_pending_transition: None,
      has_sent_key_package: false,
      maybe_unsigned_key_package: None,
      maybe_securing_since: None,
      has_reported_encryption_failure: false,
      earlier_dave_stats: DaveFrameStats::default(),
      maybe_trusted_roster: None,
      maybe_authenticator: None,
      direct_offers: Vec::new(),
      signals: CallSignals::default(),
      maybe_direct_media: None,
      maybe_held_audio_stream: None,
      is_direct_offer_due: false,
      maybe_held_peer: None,
      maybe_bridge_trust_asked_at: None,
      maybe_reannounced_at: None,
      is_reannounce_pending: false,
      dave_group: 0,
      verified_keys: HashMap::new(),
      retired_keys: RetiredKeys::default(),
      departures: HashMap::new(),
      keys_before_reconnect: HashMap::new(),
      resume: DaveResume::None,
      maybe_lost_at: None,
      refreshes_roster: false,
      held_dave: Vec::new(),
      is_secured_since_joined: false,
      is_roster_requested: false,
      is_compromised: false,
      is_over: false,
      maybe_join_retry_after: None,
      has_reported_unauthenticated_keys: false,
      uplink,
      uplink_voice: VoiceGuard::new(VoiceGuardConfig::own_uplink()),
      is_video_held_for_voice: false,
      is_video_floored: false,
      is_video_held_told: false,
      is_uplink_hurt_told: false,
      maybe_burst_sent_at: None,
      uplink_pacer: UplinkPacer::default(),
      maybe_video_held_since: None,
      is_video_proof_wanted: false,
      maybe_padding_sent_at: None,
      maybe_spoke_at: None,
      maybe_speaking_since: None,
      maybe_probe_started_at: None,
      has_last_probe_carried: false,
      maybe_estimate_thin_since: None,
      is_estimate_thin_sustained: false,
      probe_voice: ProbeVoice::InPause,
      is_uplink_measured_thin: false,
      maybe_prior_link: None,
      voice_steps: VoiceSteps::new(UplinkPolicy::default().voice),
      downlink_feedback: FeedbackRecorder::new(now),
      uplink_feedback_epoch: now,
      maybe_probe_bytes: None,
      maybe_uplink_probe: None,
      uplink_rate_probe: UplinkProbe::new(),
      maybe_uplink_measurement: None,
      maybe_downlink_measurement: None,
      started_at: now,
      microphone_rtp: AudioRtpState::new(),
      thin_voice_rtp: AudioRtpState::new(),
      is_thin_voice_sent: false,
      is_thin_voice_wanted: false,
      screen_rtp: AudioRtpState::new(),
      last_event_seq: 0,
      is_muted: false,
      is_mute_announced: false,
      own_recording: OwnRecording::default(),
      recording_notices: RecordingNotices::default(),
      is_recording_unconfirmed_reported: false,
      recording_consents: RecordingConsents::default(),
      own_consents: OwnConsents::default(),
      own_admitted: Vec::new(),
      maybe_own_consent_reported: None,
      recorders_reported: Vec::new(),
      is_deafened: false,
      outputs: VecDeque::new(),
    }
  }

  /// Starts joining with a join token from `teamcraft-server`.
  pub fn join(&mut self, token: String) {
    self.phase = Phase::Joining;
    self.signal(CallClientMessage::Join {
      maybe_dave_resume_epoch: None,
      token,
      capabilities: self.join_capabilities(),
      dave_transition_mode: DaveTransitionMode::Coordinated,
    });
  }

  /// The connection to the SFU is gone. Media pauses until [`Self::rejoin`] brings the device
  /// back into its slot. The device keeps its DAVE group, so a rejoin soon enough carries on in it
  /// and nobody re-keys (e2ee.md §8); one in the middle of a transition starts over. Also call it
  /// when a rejoin attempt's connection fails.
  pub fn connection_lost(&mut self, now: Instant) {
    // The session it moves is gone with the connection; the rejoin's `joined` brings a new one.
    self.maybe_switch_secret = None;
    // Video that waited for the old connection is stale by the time a new one is up; a rejoin
    // asks for keyframes anyway.
    self.uplink_pacer.clear();
    // A failed rejoin attempt doesn't restart the clock: the group was held since the first loss.
    if !matches!(self.phase, Phase::Rejoining { .. }) {
      self.maybe_lost_at = Some(now);
    }
    match self.phase {
      Phase::Joined {
        call_id,
        audio_stream,
      } => {
        self.phase = Phase::Reconnecting { call_id };
        self.maybe_held_audio_stream = Some(audio_stream);
        let mut others = self.participants.keys();
        self.maybe_held_peer = match (others.next(), others.next()) {
          (Some(peer), None) => Some(*peer),
          _ => None,
        };
        self.maybe_bridge_trust_asked_at = None;
        self.keep_dave_for_resume();
        self.event(CallEngineEvent::Reconnecting);
      },
      Phase::Rejoining { call_id } => {
        self.phase = Phase::Reconnecting { call_id };
        self.keep_dave_for_resume();
      },
      Phase::Idle | Phase::Joining | Phase::Reconnecting { .. } => {},
    }
  }

  /// Joins the call again on a new connection after [`Self::connection_lost`], with a fresh
  /// join token. The RTP numbering continues and own tracks and subscriptions are kept or
  /// renewed; DAVE carries on in the group the device held, if the SFU says so, or starts over
  /// with a new key package. [`CallEngineEvent::Reconnected`] follows the SFU's answer.
  pub fn rejoin(&mut self, token: String, now: Instant) {
    match self.phase {
      Phase::Reconnecting { call_id } => self.phase = Phase::Rejoining { call_id },
      // Lost before the first `joined`: join again from scratch.
      Phase::Joining => {},
      Phase::Idle | Phase::Joined { .. } | Phase::Rejoining { .. } => return,
    }
    self.last_event_seq = 0;
    // Who left while this device was away shows only in the rejoin's participant list.
    let away = std::mem::take(&mut self.verified_keys);
    self.keys_before_reconnect.extend(away);
    // DAVE starts over on the new connection: what was held belongs to the old group.
    self.held_dave.clear();
    self.is_roster_requested = false;
    // Another network: its capacity is unknown, measure afresh.
    self.uplink = SendSideEstimator::new(self.config.bwe);
    self.uplink_rate_probe = UplinkProbe::new();
    self.uplink_layers = UplinkLayers::new(self.config.bwe.start_bps);
    // Voice sent while the connection was gone says nothing about the new one's room.
    self.uplink_voice.forget();
    // The SFU of the new connection knows nothing of it either.
    self.is_uplink_hurt_told = false;
    self.is_video_proof_wanted = false;
    // The SFU of the new connection says anew what the others play, and the voice starts full
    // on the new network.
    let long_off = self.voice_steps.set_long_frames(false);
    if let Some(encoding) = self.voice_steps.start_afresh().or(long_off) {
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    self.update_uplink_demand();
    self.downlink_feedback = FeedbackRecorder::new(now);
    self.uplink_feedback_epoch = now;
    let is_resume_too_late = self
      .maybe_lost_at
      .is_some_and(|lost_at| now.saturating_duration_since(lost_at) > MAX_DAVE_RESUME_AFTER);
    if self.resume == DaveResume::Held && is_resume_too_late {
      debug!("away too long to carry on in the DAVE group: joining it afresh");
      self.drop_held_dave();
    }
    let maybe_dave_resume_epoch = match self.resume {
      DaveResume::Held => self
        .maybe_dave
        .as_ref()
        .and_then(DaveParticipant::maybe_epoch)
        .map(|epoch| epoch.0),
      DaveResume::None | DaveResume::AwaitingResumed => None,
    };
    self.signal(CallClientMessage::Join {
      maybe_dave_resume_epoch,
      token,
      capabilities: self.join_capabilities(),
      dave_transition_mode: DaveTransitionMode::Coordinated,
    });
  }

  /// The driver's capabilities as announced: every engine takes a frame's codec from its layer
  /// ([`IncomingVideo::layer_codec`]), and the decoders of every driver open anew for another
  /// codec at a keyframe (#1733).
  fn join_capabilities(&self) -> MediaCapabilities {
    let mut capabilities = self.config.capabilities.clone();
    if !capabilities.video_decoders.is_empty() && !capabilities.has_layer_codecs() {
      capabilities.video_features.push(VideoFeature::LayerCodecs);
    }
    // Every driver's playout takes Opus packets of any length (#1893).
    if !capabilities.has_long_audio_frames() {
      capabilities.audio_features.push(AudioFeature::LongFrames);
    }
    capabilities
  }

  /// The SFU turned the join away for now and asked to wait this long: the connection is of no use
  /// any more, and the driver tries again after the wait, as after any failed attempt. Taken once.
  pub fn take_join_refusal(&mut self) -> Option<Duration> {
    self.maybe_join_retry_after.take()
  }

  /// Over for good (refused, removed, ended, or replaced by another connection of this device):
  /// a lost connection is not to be answered with a rejoin.
  pub fn is_over(&self) -> bool {
    self.is_over
  }

  /// Joined, and not reconnecting.
  pub fn is_in_call(&self) -> bool {
    matches!(self.phase, Phase::Joined { .. })
  }

  /// Between losing the connection and being back in the call.
  pub fn is_reconnecting(&self) -> bool {
    matches!(self.phase, Phase::Reconnecting { .. } | Phase::Rejoining { .. })
  }

  /// How long the SFU keeps this device's slot after a lost connection, as it announced.
  pub fn maybe_reconnect_grace(&self) -> Option<Duration> {
    self.maybe_reconnect_grace
  }

  /// What a new connection names to take the current session over without a rejoin
  /// ([`CallClientMessage::Switch`], #1309): while in the call, if the SFU gave one.
  pub fn maybe_switch_secret(&self) -> Option<&Base64Bytes> {
    self.maybe_switch_secret.as_ref().filter(|_| self.is_in_call())
  }

  /// The session moved to another connection (#1309): the call goes on as it was, over another
  /// path. What the uplink estimate learned belongs to the old path (the fallback's TCP has
  /// another delay, and its own queue), so it is measured afresh, as at the start; own tracks
  /// that were held back come back, with keyframes. The secret was used up.
  pub fn moved_to_another_path(&mut self, now: Instant) {
    self.maybe_switch_secret = None;
    // What waits goes out on the new path, at its pace: nothing of it is stale yet.
    self.send_paced_video(now);
    if self.is_in_call() {
      self.uplink.forget_sent();
      // What the old path showed says nothing about this one.
      self.uplink.forget_probe();
      self.uplink_rate_probe = UplinkProbe::new();
      self.measure_uplink_afresh();
      if let Some(encoding) = self.voice_steps.start_afresh() {
        self.event(CallEngineEvent::VoiceEncoding(encoding));
      }
      self.update_uplink_demand();
      self.start_uplink_probe(now);
    }
  }

  /// What a measurement on the pre-join screen or in the lobby showed (#1959): the join starts
  /// from it instead of probing, while it is fresh ([`PriorLink::is_fresh`]). Set before `join`.
  pub fn set_prior_link(&mut self, prior: PriorLink) {
    self.maybe_prior_link = Some(prior);
  }

  /// What the probe of this device's uplink at the start showed (#1762); `None` before it ended
  /// and where the SFU takes no probe.
  pub fn uplink_measurement(&self) -> Option<LinkMeasurement> {
    self.maybe_uplink_measurement
  }

  /// What the SFU's probe of this device's downlink showed, as it said.
  pub fn downlink_measurement(&self) -> Option<LinkMeasurement> {
    self.maybe_downlink_measurement
  }

  /// The uplink's current bandwidth estimate.
  pub fn uplink_estimate_bps(&self) -> u32 {
    self.uplink.estimate_bps()
  }

  /// What this device's connection drains, where its transport measures that (the WebSocket
  /// fallback's pacer, #1848); `None` where it doesn't (QUIC). The own layers follow it from the
  /// next feedback on, in place of the estimate from feedback.
  pub fn set_uplink_capacity(&mut self, maybe_capacity_bps: Option<u32>) {
    self.maybe_uplink_capacity_bps = maybe_capacity_bps;
  }

  /// Bandwidth kept for audio when the uplink limits video layers.
  pub fn set_uplink_policy(&mut self, policy: UplinkPolicy) {
    self.voice_steps.set_config(policy.voice);
    self.uplink_policy = policy;
  }

  /// The participants the app trusts to be in this call (devices). Proposals for others are
  /// rejected.
  pub fn set_trusted_roster(&mut self, devices: impl IntoIterator<Item = DeviceId>) {
    self.maybe_trusted_roster = Some(devices.into_iter().collect());
  }

  /// The driver can bring the trusted roster up to date during the call (e2ee.md §8.2: the
  /// notetaker added to the conversation while the call runs). A DAVE change that names a device
  /// outside the roster is then held, and [`Self::take_roster_request`] asks the driver for the
  /// conversation's devices as the client core knows them now; [`Self::resume_after_roster`]
  /// applies what was held, with whatever roster and authenticator the driver set meanwhile.
  /// Without it such a change fails as before.
  pub fn enable_roster_refresh(&mut self) {
    self.refreshes_roster = true;
  }

  /// Whether DAVE changes wait for a newer trusted roster that the driver hasn't been asked for
  /// yet; `true` once per wait.
  pub fn take_roster_request(&mut self) -> bool {
    let is_due = !self.held_dave.is_empty() && !self.is_roster_requested;
    if is_due {
      self.is_roster_requested = true;
    }
    is_due
  }

  /// Applies the DAVE changes held for a newer roster, after the driver set the roster (and the
  /// authenticator) it got, or kept the old ones when it got none. A device still unknown fails
  /// now as it would have without the wait.
  pub fn resume_after_roster(&mut self) -> Result<(), CallEngineError> {
    self.is_roster_requested = false;
    for event in std::mem::take(&mut self.held_dave) {
      self.apply_dave_change(event)?;
    }
    Ok(())
  }

  /// Signs this device's DAVE key and verifies other members' keys (e2ee.md §8). Without one,
  /// members are not bound to device identities and [`CallEngineEvent::UnauthenticatedKeys`] says so.
  pub fn set_authenticator(&mut self, authenticator: Arc<dyn CallKeyAuthenticator>) {
    self.maybe_authenticator = Some(authenticator);
  }

  pub fn set_muted(&mut self, is_muted: bool) {
    if self.is_muted != is_muted {
      self.is_muted = is_muted;
      self.event(CallEngineEvent::MuteChanged(is_muted));
      self.announce_mute();
    }
  }

  /// Tells the SFU (and through it the others) whether this device is muted, once in the call.
  fn announce_mute(&mut self) {
    if matches!(self.phase, Phase::Joined { .. }) && self.is_muted != self.is_mute_announced {
      self.is_mute_announced = self.is_muted;
      self.signal(CallClientMessage::SetMuted {
        is_muted: self.is_muted,
      });
    }
  }

  /// Starts or stops this device's recording notice (e2ee.md §8.3): the others are told, signed
  /// with this call's DAVE key, now and after every (re)join. A recording that asks for consent
  /// (#2115) first asks, and records once everybody answered ([`Self::recording_admission`]).
  /// Recording itself is the driver's.
  pub fn set_recording(&mut self, maybe_rule: Option<RecordingConsentRule>) {
    let maybe_asks = maybe_rule.map(|rule| rule == RecordingConsentRule::AskEverybody);
    if self.own_recording.set(maybe_asks) {
      self.announce_recording();
    }
    if maybe_rule.is_none() {
      self.report_recording_confirmation(false);
    }
    self.update_own_consent();
  }

  /// Recording or asking to.
  pub fn is_recording(&self) -> bool {
    self.own_recording.is_recording()
  }

  /// Starts a recording that waits for answers without those who haven't answered yet (#2115):
  /// they are left out until they allow it.
  pub fn start_recording_now(&mut self) {
    if self.own_recording.begin() {
      info!("recording started without every answer");
      self.announce_recording();
      self.update_own_consent();
    }
  }

  /// What the driver may record this frame (#2115): nothing while the recording asks, everybody
  /// where it only tells, else only who allowed it.
  pub fn recording_admission(&self) -> RecordingAdmission<'_> {
    match self.own_recording.phase() {
      OwnPhase::Off | OwnPhase::Requesting => RecordingAdmission::Nobody,
      OwnPhase::Recording { asks_consent: false } => RecordingAdmission::Everybody,
      OwnPhase::Recording { asks_consent: true } => RecordingAdmission::Only(&self.own_admitted),
    }
  }

  /// Answers the recordings of `recorder` (each of their devices that asks, verified) for this
  /// device (#2115): allow its voice in them, or leave it out. A new answer replaces the last.
  pub fn answer_recordings_of(&mut self, recorder: UserId, is_allowed: bool) {
    let asks: Vec<(DeviceId, u64)> = self
      .recording_notices
      .recorders()
      .into_iter()
      .filter(|shown| shown.maybe_user_id == Some(recorder) && shown.device_id != self.config.device_id)
      .filter_map(|shown| {
        let (take, _) = self.recording_notices.verified_ask(shown.device_id)?;
        Some((shown.device_id, take))
      })
      .collect();
    let answer = if is_allowed {
      ConsentAnswer::Allow
    } else {
      ConsentAnswer::Decline
    };
    for (device_id, take) in asks {
      self.give_consent(device_id, take, answer);
    }
    self.report_recorders();
  }

  /// Signs and sends this device's answer to `recorder`'s take, once in the call with a DAVE
  /// session (it waits for none: a recording asks only devices in it).
  fn give_consent(&mut self, recorder: DeviceId, take: u64, answer: ConsentAnswer) {
    let (Some(call_id), Some(dave)) = (self.call_id(), self.maybe_dave.as_ref()) else {
      return;
    };
    match self.own_consents.give(
      dave.notice_signer(),
      call_id,
      self.config.device_id,
      recorder,
      take,
      answer,
      wall_clock_ms(),
      Instant::now(),
    ) {
      Ok(consent) => self.signal(CallClientMessage::SetRecordingConsent {
        consent: Base64Bytes::new(consent),
      }),
      Err(error) => warn!(%error, "signing the recording consent failed"),
    }
  }

  /// Sends this device's signed recording notice, once in the call with a DAVE session.
  fn announce_recording(&mut self) {
    if !matches!(self.phase, Phase::Joined { .. }) {
      return;
    }
    let (Some(call_id), Some(dave)) = (self.call_id(), self.maybe_dave.as_ref()) else {
      return;
    };
    match self.own_recording.next_notice(
      dave.notice_signer(),
      call_id,
      self.config.device_id,
      wall_clock_ms(),
      Instant::now(),
    ) {
      Ok(notice) => self.signal(CallClientMessage::SetRecording {
        notice: Base64Bytes::new(notice),
      }),
      Err(error) => warn!(%error, "signing the recording notice failed"),
    }
  }

  /// After a (re)join or a new DAVE session: the others need a notice signed with this
  /// session's key while recording, or the stop that couldn't be sent while away; and this
  /// device's answers to their recordings, signed anew (the SFU forgot them, #2115).
  fn announce_recording_if_needed(&mut self) {
    if self.own_recording.needs_announcing() {
      self.announce_recording();
    }
    if !matches!(self.phase, Phase::Joined { .. }) {
      return;
    }
    let (Some(call_id), Some(dave)) = (self.call_id(), self.maybe_dave.as_ref()) else {
      return;
    };
    let consents = self.own_consents.resign_all(
      dave.notice_signer(),
      call_id,
      self.config.device_id,
      wall_clock_ms(),
      Instant::now(),
    );
    for consent in consents {
      self.signal(CallClientMessage::SetRecordingConsent {
        consent: Base64Bytes::new(consent),
      });
    }
  }

  /// Follows the answers to this device's recording that asks for consent (#2115): who may be in
  /// it, and, while it asks, whether everybody in the call answered, which starts it. Tells the
  /// app when that changed.
  fn update_own_consent(&mut self) {
    let maybe_status = match (self.own_recording.phase(), self.own_recording.take()) {
      (OwnPhase::Requesting | OwnPhase::Recording { asks_consent: true }, Some(take)) => {
        let me = self.config.device_id;
        let mut status = OwnConsentStatus {
          is_waiting: self.own_recording.phase() == OwnPhase::Requesting,
          ..OwnConsentStatus::default()
        };
        let mut others: Vec<DeviceId> = self
          .participants
          .keys()
          .copied()
          .filter(|device| *device != me)
          .collect();
        others.sort();
        for device in others {
          match self.recording_consents.answer(device, me, take) {
            Some(ConsentAnswer::Allow) => status.allowed.push(device),
            Some(ConsentAnswer::Decline) => status.declined.push(device),
            None => status.unanswered.push(device),
          }
        }
        Some(status)
      },
      (OwnPhase::Requesting, None) => Some(OwnConsentStatus {
        is_waiting: true,
        ..OwnConsentStatus::default()
      }),
      _ => None,
    };
    // Everybody answered: it starts, without those who declined.
    if let Some(status) = maybe_status.as_ref()
      && status.is_waiting
      && status.unanswered.is_empty()
      && self.own_recording.take().is_some()
      && self.own_recording.begin()
    {
      info!(
        allowed = status.allowed.len(),
        declined = status.declined.len(),
        "recording started after every answer"
      );
      self.announce_recording();
      return self.update_own_consent();
    }
    self.own_admitted = maybe_status
      .as_ref()
      .map(|status| status.allowed.clone())
      .unwrap_or_default();
    if self.maybe_own_consent_reported != maybe_status {
      self.maybe_own_consent_reported = maybe_status.clone();
      self.event(CallEngineEvent::OwnRecordingConsent(maybe_status));
    }
  }

  /// The others who record, with this device's answers and who allowed their recordings.
  fn recorders(&self) -> Vec<Recorder> {
    let mut recorders = self.recording_notices.recorders();
    for recorder in &mut recorders {
      if recorder.asks_consent {
        recorder.maybe_own_answer = self.own_consents.answer(recorder.device_id, recorder.take);
        recorder.allowed = self.recording_consents.allowed(recorder.device_id, recorder.take);
      }
    }
    recorders
  }

  /// Tells the app who records, when that changed.
  fn report_recorders(&mut self) {
    let recorders = self.recorders();
    if recorders != self.recorders_reported {
      self.recorders_reported = recorders.clone();
      self.event(CallEngineEvent::RecordersChanged(recorders));
    }
  }

  /// The DAVE key a device's recording notices verify with: the key its verified call key
  /// binding names, or, in apps without device keys (development tools), its DAVE leaf key.
  fn recording_key(&self, device_id: DeviceId) -> Option<Vec<u8>> {
    if let Some(key) = self.verified_keys.get(&device_id) {
      return Some(key.clone());
    }
    if self.maybe_authenticator.is_some() {
      return None;
    }
    let participant = DaveParticipantId::from_device(device_id);
    self
      .maybe_dave
      .as_ref()?
      .member_signature_keys()
      .into_iter()
      .find_map(|(id, key)| (id == participant).then_some(key))
  }

  /// Checks the notices held for want of a key (a binding verified, the group changed), and
  /// forgets recordings of devices that left and are out of the DAVE group now.
  fn recheck_recording_notices(&mut self) {
    let Some(call_id) = self.call_id() else {
      return;
    };
    let keys: HashMap<DeviceId, Vec<u8>> = self
      .participants
      .keys()
      .filter_map(|device| Some((*device, self.recording_key(*device)?)))
      .collect();
    let mut has_changed = self
      .recording_notices
      .recheck(call_id, |device| keys.get(&device).cloned());
    if self
      .recording_consents
      .recheck(call_id, |device| keys.get(&device).cloned())
    {
      has_changed = true;
      self.update_own_consent();
    }
    // Only the members' own commits take a device out of the group: the SFU alone can't hide a
    // recording by calling its device gone (e2ee.md §8.3).
    let members: HashSet<DeviceId> = self
      .maybe_dave
      .as_ref()
      .map(|dave| {
        dave
          .member_signature_keys()
          .into_iter()
          .filter_map(|(member, _)| member.to_device().ok())
          .collect()
      })
      .unwrap_or_default();
    if !members.is_empty() {
      has_changed |= self
        .recording_notices
        .prune_left(|device| members.contains(&device));
    }
    if has_changed {
      self.report_recorders();
    }
  }

  /// Sends the own notice again while the SFU doesn't confirm it, and tells the app when the
  /// recording runs unconfirmed (an SFU from before the notices never confirms).
  fn follow_recording_confirmation(&mut self, now: Instant) {
    if !matches!(self.phase, Phase::Joined { .. }) {
      return;
    }
    if let Some(notice) = self.own_recording.due_resend(now) {
      self.signal(CallClientMessage::SetRecording {
        notice: Base64Bytes::new(notice),
      });
    }
    for consent in self.own_consents.due_resends(now) {
      self.signal(CallClientMessage::SetRecordingConsent {
        consent: Base64Bytes::new(consent),
      });
    }
    let is_unconfirmed = self.own_recording.is_unconfirmed(now);
    self.report_recording_confirmation(is_unconfirmed);
  }

  fn report_recording_confirmation(&mut self, is_unconfirmed: bool) {
    if self.is_recording_unconfirmed_reported != is_unconfirmed {
      self.is_recording_unconfirmed_reported = is_unconfirmed;
      if is_unconfirmed {
        warn!("the SFU doesn't confirm the recording notice");
      }
      self.event(CallEngineEvent::OwnRecordingUnconfirmed(is_unconfirmed));
    }
  }

  /// Takes the call over from the account's other devices: the SFU closes them (#505).
  pub fn move_here(&mut self) {
    self.signal(CallClientMessage::MoveHere);
  }

  pub fn set_deafened(&mut self, is_deafened: bool) {
    if self.is_deafened != is_deafened {
      self.is_deafened = is_deafened;
      self.event(CallEngineEvent::DeafenChanged(is_deafened));
    }
  }

  pub fn device_id(&self) -> DeviceId {
    self.config.device_id
  }

  /// The codec to publish a track in that the driver can encode as any of `candidates`, best
  /// first (#565): the first one this device announced as an encoder and every other device that
  /// receives video decodes ([`CallEngineEvent::DecodableVideoCodecs`]). When none of them is,
  /// and before the SFU said (an older SFU never does), [`Self::fallback_video_codec`].
  pub fn video_codec_for(&self, candidates: &[VideoCodec]) -> VideoCodec {
    let Some(decodable) = &self.maybe_decodable else {
      return self.fallback_video_codec(candidates);
    };
    candidates
      .iter()
      .find(|codec| decodable.contains(codec) && self.encodes(codec))
      .cloned()
      .unwrap_or_else(|| self.fallback_video_codec(candidates))
  }

  /// The codecs of `candidates`, in their order, this device encodes and every other device that
  /// receives video decodes (#565, #1733); before the SFU said (an older SFU never does), or when
  /// there are none, [`Self::fallback_video_codec`] alone. [`Self::video_codec_for`] is the first
  /// of them.
  pub fn video_codecs_for(&self, candidates: &[VideoCodec]) -> Vec<VideoCodec> {
    let Some(decodable) = &self.maybe_decodable else {
      return vec![self.fallback_video_codec(candidates)];
    };
    let codecs = self.encodable(candidates, decodable);
    if codecs.is_empty() {
      vec![self.fallback_video_codec(candidates)]
    } else {
      codecs
    }
  }

  /// What a track goes out in when no codec of `candidates` is both encoded here and decoded by
  /// everyone: H.264, which every device decodes, where this device encodes it (or encodes none
  /// of `candidates`, so the failure says why). A browser whose H.264 encoder refuses to work
  /// (#1793: Firefox on Linux) sends the first candidate it encodes that some other device
  /// decodes, else the first it encodes: those who can't decode it get no video from it and
  /// are told so ([`Self::is_decodable_by_all`]).
  pub fn fallback_video_codec(&self, candidates: &[VideoCodec]) -> VideoCodec {
    if self.encodes(&VideoCodec::H264) {
      return VideoCodec::H264;
    }
    let is_decoded_by_some = |codec: &&VideoCodec| {
      self
        .maybe_decodable
        .iter()
        .flatten()
        .chain(&self.decodable_by_some)
        .any(|decoded| decoded == *codec)
    };
    let encodable = || candidates.iter().filter(|codec| self.encodes(codec));
    encodable()
      .find(is_decoded_by_some)
      .or_else(|| encodable().next())
      .cloned()
      .unwrap_or(VideoCodec::H264)
  }

  /// Whether every other device that receives video decodes `codec`, as far as the SFU said
  /// (#1793); `true` before it said.
  pub fn is_decodable_by_all(&self, codec: &VideoCodec) -> bool {
    self
      .maybe_decodable
      .as_ref()
      .is_none_or(|decodable| decodable.contains(codec))
  }

  /// The codecs of `candidates`, in their order, a track's larger layers may go out in above a
  /// base layer every viewer decodes (#1733): those this device encodes and at least one other
  /// device decodes as such a layer. Empty from an SFU that forwards no layers in another codec
  /// than their track's.
  pub fn layer_codecs_for(&self, candidates: &[VideoCodec]) -> Vec<VideoCodec> {
    self.encodable(candidates, &self.decodable_by_some)
  }

  /// `candidates` this device encodes and that are in `decodable`.
  fn encodable(&self, candidates: &[VideoCodec], decodable: &[VideoCodec]) -> Vec<VideoCodec> {
    candidates
      .iter()
      .filter(|codec| decodable.contains(codec) && self.encodes(codec))
      .cloned()
      .collect()
  }

  /// Whether this device announced `codec` as one it encodes.
  fn encodes(&self, codec: &VideoCodec) -> bool {
    self.config.capabilities.video_encoders.contains(codec)
  }

  /// The most simulcast layers a track may be planned with (#978): what the SFU said it takes,
  /// three from an SFU from before that says nothing. Before the SFU's first answer, the most
  /// there are: publications wait for that answer, and one planned with more layers than the
  /// SFU takes then goes out with its lowest ones only (a 1080p camera's 180p to 720p), which
  /// [`crate::video::within_layer_limit`] avoids for plans made once it is known.
  pub fn simulcast_layer_limit(&self) -> u8 {
    self.maybe_sfu_layer_limit.unwrap_or(MAX_SIMULCAST_LAYERS)
  }

  pub fn is_muted(&self) -> bool {
    self.is_muted
  }

  pub fn is_deafened(&self) -> bool {
    self.is_deafened
  }

  /// Whether media is end-to-end encrypted and can flow.
  /// Media is end-to-end encrypted and flowing: in the call (a group held across a lost connection
  /// counts again once the SFU resumes it), with DAVE keys, and not compromised.
  pub fn is_secured(&self) -> bool {
    matches!(self.phase, Phase::Joined { .. })
      && self.resume == DaveResume::None
      && !self.is_compromised
      && self.maybe_dave.as_ref().is_some_and(DaveParticipant::is_ready)
  }

  /// Code to compare with `other` out of band (DAVE verification code).
  pub fn verification_code(&self, other: DeviceId) -> Option<String> {
    self
      .maybe_dave
      .as_ref()?
      .verification_code(DaveParticipantId::from_device(other))
      .ok()
  }

  /// The call and the other device while this device is joined to a call of exactly two devices
  /// (#127): the pair a direct path may connect. `None` otherwise. While the SFU connection is
  /// re-established, the pair stays as long as the DAVE group held across the loss may still be
  /// resumed ([`Self::is_direct_bridge_window`]): the direct path between the two outlives the
  /// SFU's connection (ARCHITECTURE.md §6.7, "Across an SFU reconnect").
  pub fn direct_pair(&self, now: Instant) -> Option<(CallId, DeviceId)> {
    let call_id = match self.phase {
      Phase::Joined { call_id, .. } if self.resume == DaveResume::None => call_id,
      // Away, or back but not resumed yet: only the pair the held group had.
      Phase::Joined { call_id, .. } | Phase::Reconnecting { call_id } | Phase::Rejoining { call_id }
        if self.is_direct_bridge_window(now) =>
      {
        call_id
      },
      Phase::Idle
      | Phase::Joining
      | Phase::Joined { .. }
      | Phase::Reconnecting { .. }
      | Phase::Rejoining { .. } => {
        return None;
      },
    };
    let mut others = self.participants.keys();
    match (others.next(), others.next()) {
      (Some(peer), None) => Some((call_id, *peer)),
      _ => None,
    }
  }

  /// Devices in the call, this one included.
  pub fn devices_in_call(&self) -> usize {
    self.participants.len() + 1
  }

  /// The current DAVE epoch while the group's members are authenticated: when it changes, so does
  /// the direct path's key. Cheap, unlike deriving the key.
  pub fn direct_path_epoch(&self) -> Option<u64> {
    self.maybe_authenticator.as_ref()?;
    self.maybe_dave.as_ref()?.maybe_epoch().map(|epoch| epoch.0)
  }

  /// The key that seals direct path offers in the current DAVE epoch (e2ee.md §8.4), while the
  /// group's members are authenticated: an engine without an authenticator (development tools)
  /// lets anybody into the group and gets none.
  pub fn direct_path_key(&self) -> Option<DirectPathKey> {
    self.maybe_authenticator.as_ref()?;
    self.maybe_dave.as_ref()?.maybe_direct_path_key()
  }

  /// The other device's offers that arrived since the last call (#127).
  pub fn take_direct_offers(&mut self) -> Vec<RelayedDirectOffer> {
    std::mem::take(&mut self.direct_offers)
  }

  /// Which DAVE group the call is in (#127): it changes when the group is replaced, not with its
  /// epochs. A new group's epochs may repeat an old one's numbers, so the direct path follows this
  /// as well: a path of an earlier group ends with it.
  pub fn dave_group(&self) -> u64 {
    self.dave_group
  }

  /// Whether the direct path should offer again now (#127): this device's rejoin carried on in its
  /// DAVE group, or the other device came back; offers either sent meanwhile went nowhere. Taken
  /// once.
  pub fn take_direct_offer_due(&mut self) -> bool {
    self.is_back_for_offers() && std::mem::take(&mut self.is_direct_offer_due)
  }

  /// In the call on a connection, and not waiting for a held group's resume: offers reach the SFU.
  fn is_back_for_offers(&self) -> bool {
    matches!(self.phase, Phase::Joined { .. }) && self.resume == DaveResume::None
  }

  /// Whether the DAVE group held across a lost SFU connection still may be resumed (#127): one is
  /// held, it is ready, and the loss is no longer ago than [`MAX_DAVE_RESUME_AFTER`]. Only then may
  /// a direct path of the call outlive the SFU connection.
  fn is_direct_bridge_window(&self, now: Instant) -> bool {
    // Only the other device the held group was shared with, while it is still the only one in
    // the call and the trusted roster (refreshed meanwhile) still has it.
    let Some(peer) = self.maybe_held_peer else {
      return false;
    };
    let mut others = self.participants.keys();
    let is_still_the_pair = matches!((others.next(), others.next()), (Some(other), None) if *other == peer);
    let is_trusted = self
      .maybe_trusted_roster
      .as_ref()
      .is_none_or(|roster| roster.contains(&peer));
    is_still_the_pair
      && is_trusted
      && self.resume != DaveResume::None
      && !self.is_compromised
      && self.maybe_dave.as_ref().is_some_and(DaveParticipant::is_ready)
      && self
        .maybe_lost_at
        .is_some_and(|lost_at| now.saturating_duration_since(lost_at) <= MAX_DAVE_RESUME_AFTER)
  }

  /// Whether the driver should fetch the call's trusted devices afresh now (#127): every
  /// [`BRIDGE_TRUST_INTERVAL`] while the voice goes over the direct path alone, so a peer removed
  /// from the conversation meanwhile leaves the roster and is cut off. Only with roster refresh
  /// ([`Self::enable_roster_refresh`]); `true` once per interval.
  pub fn take_bridge_trust_request(&mut self, now: Instant) -> bool {
    if !self.refreshes_roster || !self.is_direct_bridge_open(now) {
      return false;
    }
    let is_due = self
      .maybe_bridge_trust_asked_at
      .is_none_or(|asked_at| now.saturating_duration_since(asked_at) >= BRIDGE_TRUST_INTERVAL);
    if is_due {
      self.maybe_bridge_trust_asked_at = Some(now);
    }
    is_due
  }

  /// Whether the voice goes on over the direct path alone while the SFU connection is
  /// re-established (#127, e2ee.md §8.4, "Across an SFU reconnect"): the driver says the direct
  /// path carries the media, and the held group's window is open. Media of the held group goes to
  /// and comes from the direct path only, never the SFU, until the resume passed its checks.
  pub fn is_direct_bridge_open(&self, now: Instant) -> bool {
    self.maybe_direct_media.is_some() && self.is_direct_bridge_window(now)
  }

  /// Shows a reaction to everybody else in the call (#2324), sealed for the current DAVE epoch.
  /// Ephemeral: dropped while the call isn't secured, and when this device sent too many just now.
  pub fn send_reaction(&mut self, reaction: CallReaction, now: Instant) {
    if !matches!(self.phase, Phase::Joined { .. }) {
      return;
    }
    let (Some(call_id), Some(key)) = (self.call_id(), self.call_signal_key()) else {
      debug!("reaction dropped: the call isn't secured");
      return;
    };
    let own = self.config.device_id;
    if let Some(sealed) = self.signals.seal_reaction(&key, call_id, own, reaction, now) {
      self.signal(CallClientMessage::SealedSignal { sealed });
    }
  }

  /// Raises or lowers this device's hand for everybody else in the call (#2324). Kept while the
  /// call isn't secured yet, and told again with every new epoch while it is raised, so devices that
  /// join later see it.
  pub fn set_hand_raised(&mut self, is_raised: bool) {
    if self.signals.set_hand_raised(is_raised) {
      self.announce_hand();
    }
  }

  pub fn is_hand_raised(&self) -> bool {
    self.signals.is_hand_raised()
  }

  /// Sends this device's sealed offer to the other device, through the SFU. While the SFU
  /// connection is re-established (#127) it goes nowhere: the driver offers again once the call is
  /// back ([`Self::take_direct_offer_due`]).
  pub fn send_direct_offer(&mut self, to_device_id: DeviceId, sealed: Base64Bytes) {
    if !self.is_back_for_offers() {
      self.is_direct_offer_due = true;
      return;
    }
    self.signal(CallClientMessage::DirectOffer { to_device_id, sealed });
  }

  /// Tells the SFU whether the direct path carries this device's media now, and whether its video
  /// too (`None`: nothing); it hears it again after every rejoin while it does (ARCHITECTURE.md
  /// §6.7, "Switching paths").
  pub fn report_direct_path(&mut self, maybe_media: Option<DirectPathMedia>) {
    if self.maybe_direct_media == maybe_media {
      return;
    }
    self.maybe_direct_media = maybe_media;
    if matches!(self.phase, Phase::Joined { .. }) {
      self.signal(CallClientMessage::DirectPath {
        is_active: maybe_media.is_some(),
        media: maybe_media.unwrap_or_default(),
      });
    }
  }

  /// The layer of an own track the direct path carries from now on (#127), `None` for none: the
  /// driver encodes it besides the layers the SFU needs, and its first picture is a keyframe.
  pub fn set_direct_video_layer(&mut self, stream_id: MediaStreamId, maybe_layer: Option<u8>) {
    let stream = StreamId(stream_id.0);
    let maybe_layer = maybe_layer.filter(|layer| {
      self
        .own_tracks
        .get(&stream)
        .is_some_and(|track| track.layers.iter().any(|info| info.layer == *layer))
    });
    let previous = match maybe_layer {
      Some(layer) => self.direct_layers.insert(stream, layer),
      None => self.direct_layers.remove(&stream),
    };
    if previous == maybe_layer {
      return;
    }
    self.announce_layers(false);
    if let Some(layer) = maybe_layer {
      self.request_own_keyframes(stream_id, &[layer]);
    }
  }

  /// The direct path's receiver asks for a keyframe of an own track (#127): on the layer it
  /// carries, if it carries one. The caller limits how often.
  pub fn request_direct_keyframe(&mut self, stream_id: MediaStreamId) {
    if let Some(layer) = self.direct_layers.get(&StreamId(stream_id.0)).copied() {
      self.request_own_keyframes(stream_id, &[layer]);
    }
  }

  /// The own video tracks that have layers, for the direct path's choice of layer (#127).
  pub fn own_video_tracks(&self) -> Vec<&VideoTrack> {
    let mut tracks: Vec<&VideoTrack> = self
      .own_tracks
      .values()
      .filter(|track| !track.layers.is_empty())
      .collect();
    tracks.sort_unstable_by_key(|track| track.stream_id.0);
    tracks
  }

  /// The tracks of `sender` this device receives, with the highest layer it takes of each: what
  /// the direct path tells that device (#127).
  pub fn video_wants_of(&self, sender: DeviceId) -> Vec<(MediaStreamId, u8)> {
    let mut wants: Vec<(MediaStreamId, u8)> = self
      .subscriptions
      .iter()
      .filter(|(stream, _)| {
        self
          .remote_video
          .get(stream)
          .is_some_and(|track| track.sender == sender)
      })
      .map(|(stream, max_layer)| (MediaStreamId(stream.0), *max_layer))
      .collect();
    wants.sort_unstable_by_key(|(stream_id, _)| stream_id.0);
    wants
  }

  /// The received tracks whose keyframe was asked for since the last call (#127).
  pub fn take_direct_keyframe_asks(&mut self) -> Vec<MediaStreamId> {
    std::mem::take(&mut self.direct_keyframe_asks)
  }

  /// The missing packets asked for since the last call (#127).
  pub fn take_direct_nacks(&mut self) -> Vec<DirectNack> {
    std::mem::take(&mut self.direct_nacks)
  }

  /// The direct path's receiver misses packets of an own track (#127): those still kept go out
  /// again on the direct path, if `layer` is the one it carries, within a budget of `budget_bps`.
  pub fn resend_direct_video(
    &mut self,
    stream_id: MediaStreamId,
    layer: u8,
    sequence_numbers: &[u16],
    budget_bps: u32,
    now: Instant,
  ) {
    let stream = StreamId(stream_id.0);
    if self.direct_layers.get(&stream) != Some(&layer) {
      return;
    }
    let (Some(config), Some(track), Ok(simulcast_layer)) = (
      self.maybe_retransmit,
      self.own_video.get(&stream),
      SimulcastLayer::new(layer),
    ) else {
      return;
    };
    let mut packets = Vec::new();
    for &sequence_number in sequence_numbers.iter().take(MAX_NACK_SEQUENCE_NUMBERS) {
      let Some(packet) = track.sent_packet(layer, sequence_number, now, config.window) else {
        continue;
      };
      if !self
        .direct_retransmit_budget
        .try_spend(packet.len(), budget_bps, now, &config)
      {
        break;
      }
      packets.push(packet.to_vec());
    }
    for packet in packets {
      self.send_direct_media(stream, simulcast_layer, &packet);
    }
  }

  /// Group-wide code for the current epoch, to compare out of band.
  pub fn privacy_code(&self) -> Option<String> {
    self.maybe_dave.as_ref()?.maybe_privacy_code().map(str::to_owned)
  }

  pub fn participants(&self) -> impl Iterator<Item = &CallParticipant> {
    self.participants.values()
  }

  /// Handles one message from the signaling stream.
  pub fn handle_signal(&mut self, message: CallServerMessage, now: Instant) -> Result<(), CallEngineError> {
    match message {
      CallServerMessage::Event { seq, event } => {
        if seq != self.last_event_seq + 1 {
          return Err(CallEngineError::SequenceGap {
            last: self.last_event_seq,
            received: seq,
          });
        }
        self.last_event_seq = seq;
        self.handle_event(event, now)
      },
      CallServerMessage::Error { error } => {
        // An error in answer to `join` means the SFU refused it and closes the connection. Only a
        // join that came too soon is worth another try: the driver makes it after the wait asked
        // for, the call goes on meanwhile.
        if matches!(self.phase, Phase::Joining | Phase::Rejoining { .. }) {
          if error.error_code == ErrorCode::RateLimited {
            let secs = error.maybe_retry_after_secs.unwrap_or(1).max(1);
            self.maybe_join_retry_after = Some(Duration::from_secs(secs));
            debug!(secs, "the SFU asks to join again later");
            return Ok(());
          }
          self.is_over = true;
        }
        self.event(CallEngineEvent::Error(error));
        Ok(())
      },
      // Answers to the driver's pings (browsers watch their session's path with them); the
      // browser driver takes them before they get here.
      CallServerMessage::Pong { .. } => Ok(()),
      // The answer to a driver's `switch` (#1309), which the driver takes on the new connection.
      CallServerMessage::Switched => {
        debug!("ignoring a switch confirmation outside a switch");
        Ok(())
      },
      // The secret of a fallback session's audio connection (#1979): the fallback driver takes it
      // before it gets here.
      CallServerMessage::AudioSocket { .. } => Ok(()),
      // Only the answer on a direct path socket's own connection to the SFU (#127).
      CallServerMessage::Reflected { .. } => Ok(()),
      CallServerMessage::Unknown => {
        debug!("ignoring unknown signaling frame");
        Ok(())
      },
    }
  }

  /// Handles one received datagram (decrypts audio for [`CallEngineEvent::AudioFrame`]). `now`
  /// is when it arrived: a driver whose loop runs behind passes the time it read the datagram,
  /// so the transport feedback reports the network's delay and not this device's (#1762).
  pub fn handle_datagram(&mut self, bytes: &[u8], now: Instant) {
    if let Err(error) = self.receive_datagram(bytes, DatagramSource::Sfu, now) {
      debug!(%error, "dropping datagram");
    }
  }

  /// A media datagram that came over the direct path of a 1:1 call (#127). Like
  /// [`Self::handle_datagram`], and while the SFU connection is re-established, its voice is played
  /// from the DAVE group held across the loss ([`Self::is_direct_bridge_open`]).
  pub fn handle_direct_datagram(&mut self, bytes: &[u8], now: Instant) {
    if let Err(error) = self.receive_datagram(bytes, DatagramSource::Direct, now) {
      debug!(%error, "dropping direct datagram");
    }
  }

  /// Encrypts and sends one 20 ms audio frame. Dropped while muted or before DAVE is ready
  /// (there is no unencrypted fallback, ARCHITECTURE.md §6.2).
  pub fn send_audio(&mut self, frame: &EncodedAudioFrame, now: Instant) {
    if self.is_muted {
      return;
    }
    if self.resume != DaveResume::None {
      // Away from the SFU, or back but not resumed yet: the direct path alone (#127).
      self.send_bridged_audio(frame, now);
      return;
    }
    let Phase::Joined { audio_stream, .. } = self.phase else {
      return;
    };
    self.note_speech(frame.level.has_voice_activity, now);
    self.send_audio_frame(audio_stream, AudioCopy::Voice, frame, now);
  }

  /// Encrypts and sends one packet of the own voice's thin copy (#1893 step 3), while
  /// [`CallEngineEvent::ThinVoice`] said to send it.
  pub fn send_thin_audio(&mut self, frame: &EncodedAudioFrame, now: Instant) {
    let Phase::Joined { audio_stream, .. } = self.phase else {
      return;
    };
    if self.is_muted || !self.is_thin_voice_sent {
      return;
    }
    self.send_audio_frame(audio_stream, AudioCopy::ThinVoice, frame, now);
  }

  /// Asks the SFU for a stream for the shared screen's sound; frames flow after
  /// [`CallEngineEvent::ScreenAudioChanged`] for this device. Not affected by muting the microphone.
  pub fn publish_screen_audio(&mut self) {
    if self.screen_audio == ScreenAudioState::Off {
      self.screen_audio = ScreenAudioState::Requested;
      self.signal(CallClientMessage::PublishScreenAudio);
    }
  }

  /// Screen sound is asked for or being sent (not after the SFU stopped it, e.g. a host's
  /// "mute all").
  pub fn is_sharing_screen_audio(&self) -> bool {
    self.screen_audio != ScreenAudioState::Off
  }

  pub fn unpublish_screen_audio(&mut self) {
    if let ScreenAudioState::Publishing(stream) = self.screen_audio {
      self.signal(CallClientMessage::UnpublishScreenAudio {
        stream_id: MediaStreamId(stream.0),
      });
    }
    // A request still in flight is unpublished when its answer arrives.
    self.screen_audio = ScreenAudioState::Off;
  }

  /// Encrypts and sends one 20 ms frame of the shared screen's sound.
  pub fn send_screen_audio(&mut self, frame: &EncodedAudioFrame, now: Instant) {
    if let ScreenAudioState::Publishing(stream) = self.screen_audio {
      self.send_audio_frame(stream, AudioCopy::Screen, frame, now);
    }
  }

  /// Starts publishing a video track under the driver's `publication` id, which must be unused in
  /// this call (a counter does); a reused one is logged and ignored.
  /// [`CallEngineEvent::VideoPublished`] brings the stream id, with `publication` in the track's
  /// `maybe_publication_id` ([`OwnPublication`] follows it). Screen shares use one layer (no
  /// simulcast).
  pub fn publish_video(
    &mut self,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) {
    self.publish(publication, kind, codec, layers, Adaptation::Whole);
  }

  /// [`Self::publish_video`] for a track whose encoders are rebuilt at the bitrates of
  /// [`CallEngineEvent::LayerBitrates`] (the desktop's): a camera's top sent layer is then encoded
  /// at less than its bitrate on a limited uplink, before it stops and the picture drops to the
  /// next lower layer (#939). Other kinds are sent as by [`Self::publish_video`].
  pub fn publish_adaptive_video(
    &mut self,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) {
    self.publish(publication, kind, codec, layers, Adaptation::Rebuilt);
  }

  /// [`Self::publish_adaptive_video`] for a track whose encoders change their rate in place (the
  /// browser's WebCodecs, the desktop's share on the share policy, #1781): a screen share's top
  /// layer then also steps through shares of its bitrate, at a lower frame rate, before it stops
  /// (#1733).
  pub fn publish_video_adapting_in_place(
    &mut self,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) {
    self.publish(publication, kind, codec, layers, Adaptation::InPlace);
  }

  fn publish(
    &mut self,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
    adaptation: Adaptation,
  ) {
    let is_in_use = self
      .pending_publications
      .iter()
      .any(|pending| pending.id == publication)
      || self.own_stream_of(publication).is_some();
    if is_in_use {
      warn!(?publication, "video publication id used twice; ignored");
      return;
    }
    self.request_publication(PendingPublication {
      id: publication,
      kind,
      codec,
      layers,
      is_withdrawn: false,
      adaptation,
      maybe_replaces: None,
    });
  }

  /// Publishes `layers` under `publication` as the own track of `replaced` going on (#2417): a
  /// screen share whose layers changed (a size or codec step of the share policy) keeps its
  /// stream, so viewers keep their tile and its picture until the new layers' keyframes, and the
  /// uplink's estimate and allocation go on rather than starting over. Frames go out under
  /// `publication` once [`CallEngineEvent::VideoPublished`] confirms it, with the same stream id.
  /// `replaced` may itself be a replacement still waiting for its answer (two steps in a row): it
  /// is withdrawn, and the stream goes on under `publication`. Where `replaced` is no track of
  /// `kind` in `codec` (a first publication not confirmed yet, or the codec changed), the old
  /// track is withdrawn and a new one published, as before. Encoders change their rate in place
  /// ([`Self::publish_video_adapting_in_place`]).
  pub fn replace_video(
    &mut self,
    replaced: VideoPublicationId,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) {
    let maybe_pending_stream = self
      .pending_publications
      .iter()
      .find(|pending| pending.id == replaced && !pending.is_withdrawn)
      .and_then(|pending| pending.maybe_replaces);
    let maybe_stream = self
      .own_stream_of(replaced)
      .or(maybe_pending_stream)
      .filter(|stream| {
        self
          .own_tracks
          .get(stream)
          .is_some_and(|track| track.kind == kind && track.codec == codec)
      });
    let Some(stream) = maybe_stream else {
      self.withdraw_video(replaced);
      self.publish_video_adapting_in_place(publication, kind, codec, layers);
      return;
    };
    // A replacement not answered yet gives way to this one: its answer then changes nothing.
    if maybe_pending_stream.is_some() {
      self.withdraw_video(replaced);
    }
    let is_in_use = self
      .pending_publications
      .iter()
      .any(|pending| pending.id == publication)
      || self.own_stream_of(publication).is_some();
    if is_in_use {
      warn!(?publication, "video publication id used twice; ignored");
      return;
    }
    self.request_publication(PendingPublication {
      id: publication,
      kind,
      codec,
      layers,
      is_withdrawn: false,
      adaptation: Adaptation::InPlace,
      maybe_replaces: Some(stream),
    });
  }

  /// Stops the own track published under `publication`, whether the SFU confirmed it or not
  /// (#929): a confirmed track is unpublished, and the answer to one still on its way is
  /// unpublished as soon as it arrives, without a [`CallEngineEvent::VideoPublished`]. An unknown
  /// id (stopped already) changes nothing.
  pub fn withdraw_video(&mut self, publication: VideoPublicationId) {
    if let Some(pending) = self
      .pending_publications
      .iter_mut()
      .find(|pending| pending.id == publication)
    {
      pending.is_withdrawn = true;
    } else if let Some(stream) = self.own_stream_of(publication) {
      self.unpublish_video(MediaStreamId(stream.0));
    }
  }

  /// Unpublishes a confirmed own track by its stream id ([`Self::withdraw_video`] also stops one
  /// that isn't confirmed yet).
  pub fn unpublish_video(&mut self, stream_id: MediaStreamId) {
    if self.forget_own_track(StreamId(stream_id.0)) {
      self.signal(CallClientMessage::UnpublishVideo { stream_id });
    }
  }

  /// Sends an own track's layers only up to `maybe_top_layer` (`None`: all of them), whatever
  /// the uplink carries: the device's encoders don't keep up with the others (#1762). Receivers
  /// of a layer left out move to the highest one sent, and the SFU is told, as when the uplink
  /// pauses a layer (#921); a layer that comes back starts with a keyframe. An unknown stream
  /// changes nothing.
  pub fn limit_own_layers(&mut self, stream_id: MediaStreamId, maybe_top_layer: Option<u8>) {
    let stream = StreamId(stream_id.0);
    if !self.own_tracks.contains_key(&stream) {
      return;
    }
    let previous = match maybe_top_layer {
      Some(top) => self.encoder_top_layers.insert(stream, top),
      None => self.encoder_top_layers.remove(&stream),
    };
    if previous == maybe_top_layer {
      return;
    }
    self.announce_layers(true);
    self.announce_uplink_layers();
  }

  /// Receives another device's track up to `max_layer`; `None` stops receiving it. Stopping a
  /// track not received (it was unpublished meanwhile, which ends its subscription) asks the SFU
  /// nothing (#2442).
  pub fn subscribe_video(&mut self, stream_id: MediaStreamId, maybe_max_layer: Option<u8>) {
    let stream = StreamId(stream_id.0);
    let was_subscribed = match maybe_max_layer {
      Some(max_layer) => self.subscriptions.insert(stream, max_layer).is_some(),
      None => self.subscriptions.remove(&stream).is_some(),
    };
    if maybe_max_layer.is_none() && !was_subscribed {
      debug!(stream_id = stream.0, "not receiving the track; nothing to stop");
      return;
    }
    // A new subscription feeds a new decoder: deltas wait for the keyframe the SFU asks for.
    if maybe_max_layer.is_some()
      && let Some(track) = self.remote_video.get_mut(&stream)
    {
      track.wait_for_keyframe();
      track.restart_gaps();
      track.restart();
    }
    self.signal(CallClientMessage::Subscribe {
      stream_id,
      maybe_max_layer,
    });
  }

  /// Changes how sharp a received track may come (its tile was resized): unlike
  /// [`CallEngine::subscribe_video`] the decoder stays, so deltas keep flowing until the SFU
  /// switches layers on a keyframe. Nothing happens for a track not received or already capped
  /// there.
  pub fn set_video_max_layer(&mut self, stream_id: MediaStreamId, max_layer: u8) {
    let Some(current) = self.subscriptions.get_mut(&StreamId(stream_id.0)) else {
      return;
    };
    if *current == max_layer {
      return;
    }
    *current = max_layer;
    self.signal(CallClientMessage::Subscribe {
      stream_id,
      maybe_max_layer: Some(max_layer),
    });
  }

  /// The app's decoder of a received track failed or was replaced: deltas are dropped until the
  /// next keyframe, which is asked for (rate-limited).
  pub fn request_keyframe(&mut self, stream_id: MediaStreamId, now: Instant) {
    let stream = StreamId(stream_id.0);
    let Some(track) = self.remote_video.get_mut(&stream) else {
      return;
    };
    track.wait_for_keyframe();
    self.ask_for_keyframe(stream, now);
  }

  /// Whether the capture of the own track of `kind` is stalled (#1805): its frames tell the
  /// viewers from now on.
  pub fn set_own_capture_stalled(&mut self, kind: &VideoTrackKind, is_stalled: bool) {
    for track in self.own_video.values_mut().filter(|track| track.kind == *kind) {
      track.set_capture_stalled(is_stalled);
    }
  }

  /// Encrypts, splits and sends one encoded frame of an own track. Dropped before DAVE is ready,
  /// like audio, and on layers nobody receives or the uplink can't carry.
  pub fn send_video(
    &mut self,
    stream_id: MediaStreamId,
    frame: &EncodedVideoFrame,
    now: Instant,
  ) -> VideoSendOutcome {
    let stream = StreamId(stream_id.0);
    if self.is_compromised {
      return VideoSendOutcome::NotSecured;
    }
    let Some(track) = self.own_video.get(&stream) else {
      return VideoSendOutcome::NotPublished;
    };
    // #1733: DAVE leaves a codec's headers in the clear by parsing the frame as that codec. An
    // AV1 frame parsed as H.264 has no start code, so nothing of it was kept: viewers got empty
    // frames and never drew the share. Each layer has its codec (a share's AV1 layers above an
    // H.264 one).
    let layer_codec = track.layer_codec(frame.layer.value());
    if layer_codec != &frame.codec {
      debug!(stream_id = stream.0, codec = %frame.codec, layer_codec = %layer_codec, "video frame in another codec than its layer, dropped");
      self.count_dropped_video(stream);
      return VideoSendOutcome::WrongCodec;
    }
    let layer = frame.layer.value();
    let is_layer_sent = self
      .sent_layers
      .get(&stream)
      .is_none_or(|layers| layers.contains(&layer));
    if !is_layer_sent {
      return VideoSendOutcome::LayerPaused;
    }
    let is_sfu_bound = self
      .sfu_bound_layers
      .get(&stream)
      .is_none_or(|layers| layers.contains(&layer));
    let is_direct = self.direct_layers.get(&stream) == Some(&layer);
    let Some(dave) = self.media_dave() else {
      self.count_dropped_video(stream);
      return VideoSendOutcome::NotSecured;
    };
    let encrypted = match dave.encrypt_frame(MediaKind::Video, frame_codec(&frame.codec), &frame.data) {
      Ok(encrypted) => encrypted.into_owned(),
      Err(error) => {
        warn!(%error, "video frame not encrypted, dropped");
        self.count_dropped_video(stream);
        return VideoSendOutcome::Failed;
      },
    };
    let Some(track) = self.own_video.get_mut(&stream) else {
      return VideoSendOutcome::NotPublished;
    };
    let packets = match track.packetize(
      stream,
      frame.layer,
      frame.timestamp,
      frame.is_keyframe,
      &encrypted,
    ) {
      Ok(packets) => packets,
      Err(error) => {
        warn!(%error, "video frame dropped");
        track.count_dropped();
        return VideoSendOutcome::Failed;
      },
    };
    track.count_sent(frame.layer, frame.is_keyframe, &packets);
    if let Some(config) = &self.maybe_retransmit {
      track.keep_sent(frame.layer, &packets, now, config);
    }
    // Saturating float-to-int conversion is intended.
    let burst_bytes = (f64::from(self.uplink.estimate_bps()) / 8.0 * OWN_BURST_SHARE) as usize;
    if encrypted.len() > burst_bytes {
      self.maybe_burst_sent_at = Some(now);
    }
    for rtp in packets {
      if is_direct {
        self.send_direct_media(stream, frame.layer, &rtp);
      }
      if is_sfu_bound {
        self.uplink_pacer.push(stream, frame.layer, rtp, now);
      }
    }
    self.send_paced_video(now);
    VideoSendOutcome::Sent
  }

  /// Sends what the uplink's pacer lets out of the own video by `now` (#2465,
  /// [`crate::uplink_pacer`]): call it every frame tick (20 ms); sending a frame does too. Each
  /// packet gets its transport sequence number as it leaves, so the estimator measures from then.
  pub fn send_paced_video(&mut self, now: Instant) {
    let estimate_bps = self.uplink.estimate_bps();
    while let Some(packet) = self.uplink_pacer.pop(estimate_bps, now) {
      self.send_media(packet.stream, packet.layer, &packet.rtp, now);
    }
  }

  /// What the call's video does (stats for nerds, #938): the counters of every own and received
  /// track, read at `at_ms`. What only the driver knows (encoders, capture, round trip) it adds.
  #[cfg(feature = "call-view")]
  pub fn video_stats(&self, at_ms: u64) -> VideoStatsReport {
    use teamcraft_client_api::video_stats::{
      OfferedLayer, ReceivedVideoStats, SentLayerStats, SentVideoStats, UplinkStats, VideoSize,
      VideoTrackStats,
    };

    let size = |info: &VideoLayerInfo| VideoSize {
      width: info.width,
      height: info.height,
    };
    let mut own: Vec<(&StreamId, &OutgoingVideo)> = self.own_video.iter().collect();
    own.sort_unstable_by_key(|(stream, _)| **stream);
    let sent = own.into_iter().map(|(stream, track)| {
      let infos = self
        .own_tracks
        .get(stream)
        .map(|announced| announced.layers.as_slice())
        .unwrap_or_default();
      let maybe_target = self.sent_layers.get(stream);
      let layers = infos
        .iter()
        .map(|info| {
          let counted = track
            .counters
            .layers
            .iter()
            .find(|counted| counted.layer == info.layer)
            .copied()
            .unwrap_or_default();
          SentLayerStats {
            layer: info.layer,
            size: size(info),
            is_target: maybe_target.is_none_or(|target| target.contains(&info.layer)),
            pictures: counted.pictures,
            bytes: counted.bytes,
            keyframes: counted.keyframes,
          }
        })
        .collect();
      VideoTrackStats::Sent(SentVideoStats {
        stream_id: MediaStreamId(stream.0),
        kind: track.kind.clone(),
        codec: track.codec.clone(),
        maybe_encoder: None,
        maybe_capture: None,
        layers,
        packets: track.counters.packets,
        bytes: track.counters.bytes,
        maybe_frames_captured: None,
        pictures_dropped: track.counters.pictures_dropped,
        maybe_frames_black: None,
        maybe_frames_given: None,
        maybe_frames_skipped: None,
        maybe_held_back_ms: Some(u64::try_from(track.counters.held_back.as_millis()).unwrap_or(u64::MAX)),
        maybe_camera_limits: None,
        maybe_share_limits: None,
        maybe_capture_buffers: None,
      })
    });
    let mut remote: Vec<(&StreamId, &IncomingVideo)> = self.remote_video.iter().collect();
    remote.sort_unstable_by_key(|(stream, _)| **stream);
    let received = remote.into_iter().map(|(stream, track)| {
      let counters = &track.counters;
      VideoTrackStats::Received(ReceivedVideoStats {
        stream_id: MediaStreamId(stream.0),
        kind: track.kind.clone(),
        codec: track.codec.clone(),
        layers: track
          .layers
          .iter()
          .map(|info| OfferedLayer {
            layer: info.layer,
            size: size(info),
          })
          .collect(),
        maybe_layer: track.layer().map(|layer| layer.value()),
        maybe_max_layer: self.subscriptions.get(stream).copied(),
        packets: counters.packets,
        bytes: counters.bytes,
        packets_lost: counters.packets_lost,
        packets_recovered: counters.packets_recovered,
        frames: counters.frames,
        frames_discarded: counters.frames_discarded,
        // Milliseconds don't need more than f32.
        maybe_jitter_ms: counters.jitter_ms().map(|jitter| jitter as f32),
        keyframe_requests: counters.keyframe_requests,
        maybe_longest_gap_ms: Some(u64::try_from(counters.longest_gap.as_millis()).unwrap_or(u64::MAX)),
        maybe_max_framerate: track.layer().and_then(|layer| {
          track
            .layers
            .iter()
            .find(|info| info.layer == layer.value())
            .map(|info| info.max_framerate)
        }),
        is_sender_capture_stalled: track.is_sender_capture_stalled(),
        // The driver's decoders: it adds what it knows of them.
        maybe_decode_queue: None,
        maybe_device_limit: None,
      })
    });
    VideoStatsReport {
      at_ms,
      maybe_rtt_ms: None,
      maybe_uplink: Some(UplinkStats {
        estimate_bps: self.uplink.estimate_bps(),
        loss_percent: loss_percent(self.uplink.loss_ratio()),
      }),
      maybe_uplink_probe: self.uplink_measurement().map(probe_stats),
      maybe_downlink_probe: self.downlink_measurement().map(probe_stats),
      tracks: sent.chain(received).collect(),
      maybe_media_path: None,
    }
  }

  /// Periodic work (every ~100 ms): reports arrival times of received datagrams to the SFU, and
  /// asks for missing video packets again or gives up on them, and sends the uplink probes'
  /// trains.
  pub fn on_timer(&mut self, now: Instant) {
    self.send_paced_video(now);
    self.reannounce_direct_path(now);
    if let Some(feedback) = self.downlink_feedback.take_feedback(now) {
      self.signal(CallClientMessage::TransportFeedback { feedback });
    }
    self.on_video_timer(now);
    self.run_uplink_probe(now);
    self.run_uplink_rate_probe(now);
    self.execute_overdue_transition(now);
    self.enforce_departures(now);
    self.check_encryption_setup(now);
    self.follow_thin_voice(now);
    self.watch_unreported_voice(now);
    self.follow_recording_confirmation(now);
  }

  /// Tells the driver whether to encode the own voice's thin copy (#1893 step 3): while a receiver
  /// on a thin downlink takes it (the SFU says so), the voice is on its full step, the others play
  /// long packets, and the uplink has room (not thin, no voice lost). A thin own voice is cheap
  /// already; a thin uplink has no room for a copy. Muting sends nothing of either copy
  /// ([`Self::send_thin_audio`]) but keeps the copy's encoder.
  fn follow_thin_voice(&mut self, now: Instant) {
    // Not stopped while muted: a turn that starts sends both copies from its first packet, and a
    // thin receiver doesn't get the full voice meanwhile (#1893 step 3).
    let is_wanted = self.is_thin_voice_wanted
      && self.is_in_call()
      && self.voice_steps.step() == VoiceStep::Full
      && self.voice_steps.has_long_frames()
      && !self.is_uplink_thin()
      && !self.uplink_voice.is_hurt(now);
    if is_wanted != self.is_thin_voice_sent {
      self.is_thin_voice_sent = is_wanted;
      // A rare change of what goes out: worth a line in a bug report's log.
      info!(
        is_wanted,
        "the own voice's thin copy for receivers on thin downlinks"
      );
      self.event(CallEngineEvent::ThinVoice(is_wanted));
    }
  }

  /// Frames DAVE couldn't encrypt or decrypt during this call, by cause (all its DAVE sessions).
  pub fn encryption_stats(&self) -> DaveFrameStats {
    let mut stats = self.earlier_dave_stats;
    if let Some(dave) = &self.maybe_dave {
      stats += dave.frame_stats();
    }
    stats
  }

  /// A transition the SFU didn't execute in time is executed here (`DAVE_TRANSITION_TIMEOUT`).
  fn execute_overdue_transition(&mut self, now: Instant) {
    let Some(pending) = &mut self.maybe_pending_transition else {
      return;
    };
    match pending.maybe_deadline {
      None => pending.maybe_deadline = Some(now + DAVE_TRANSITION_TIMEOUT),
      Some(deadline) if now >= deadline => {
        let id = pending.id;
        warn!(
          transition_id = id.0.get(),
          "the SFU didn't execute a DAVE transition in time"
        );
        if let Err(error) = self.execute_transition(id) {
          warn!(%error, "executing an overdue DAVE transition failed");
        }
      },
      Some(_) => {},
    }
  }

  /// A departed member a commit carried (#2563) that is still in the DAVE group after
  /// [`DEPARTED_MEMBER_REMOVAL_TIMEOUT`] holds the group's new epochs: media stops for this call,
  /// as for any member without a verified key. One not carried by then gets no grace any more.
  fn enforce_departures(&mut self, now: Instant) {
    let mut maybe_overdue = None;
    for (device, departure) in &mut self.departures {
      match departure.maybe_deadline {
        None => departure.maybe_deadline = Some(now + DEPARTED_MEMBER_REMOVAL_TIMEOUT),
        Some(deadline) if now >= deadline => match departure.grace {
          DepartureGrace::Open => departure.grace = DepartureGrace::Expired,
          DepartureGrace::Used => maybe_overdue = Some(*device),
          DepartureGrace::Expired => {},
        },
        Some(_) => {},
      }
    }
    if let Some(device) = maybe_overdue
      && !self.is_compromised
    {
      warn!(%device, "a member that left is still in the call's DAVE group: media stops");
      self.is_compromised = true;
      self.report_encryption_failure(Duration::ZERO);
    }
  }

  /// The next thing to do, in order.
  pub fn poll_output(&mut self) -> Option<EngineOutput> {
    self.outputs.pop_front()
  }

  fn handle_event(&mut self, event: CallEvent, now: Instant) -> Result<(), CallEngineError> {
    if self.resume == DaveResume::AwaitingResumed && !matches!(event, CallEvent::DaveResumed { .. }) {
      self.give_up_resume(&event);
    }
    match event {
      CallEvent::Joined {
        call_id,
        participant,
        participants,
        video_tracks,
        screen_audio_tracks,
        maybe_reconnect_grace_ms,
        maybe_max_simulcast_layers,
        maybe_switch_secret,
        maybe_screen_share_taken_over,
        maybe_retransmit_window_ms,
        maybe_probe_bytes,
        maybe_uplink_floor,
      } => {
        self.maybe_reconnect_grace = maybe_reconnect_grace_ms.map(Duration::from_millis);
        if let Some(floor) = maybe_uplink_floor {
          self.set_uplink_policy(self.uplink_policy.with_floor(floor));
        }
        self.set_retransmit_window(maybe_retransmit_window_ms);
        self.maybe_probe_bytes = maybe_probe_bytes;
        self.maybe_downlink_measurement = None;
        // The SFU says again after the join whether a thin receiver takes the thin copies.
        self.is_thin_voice_wanted = false;
        if !self.take_prior_link(now) {
          self.start_uplink_probe(now);
        }
        self.maybe_switch_secret = maybe_switch_secret;
        // An SFU from before #978 says nothing and takes three; more than this version plans
        // would be no use.
        let limit = maybe_max_simulcast_layers.unwrap_or(LEGACY_SIMULCAST_LAYERS);
        self.maybe_sfu_layer_limit = Some(limit.clamp(1, MAX_SIMULCAST_LAYERS));
        if let Phase::Rejoining { call_id: previous } = self.phase {
          let state = RejoinedState {
            participants,
            video_tracks,
            screen_audio_tracks,
            maybe_screen_share_taken_over,
          };
          return self.on_rejoined(previous, call_id, participant, state);
        }
        self.on_joined(call_id, participant, participants)?;
        for track in video_tracks {
          self.add_video_track(track);
        }
        for track in screen_audio_tracks {
          self.on_screen_audio_published(track);
        }
        Ok(())
      },
      CallEvent::ParticipantJoined { participant } => {
        self.add_participant(participant);
        self.event(CallEngineEvent::ParticipantJoined(participant));
        Ok(())
      },
      CallEvent::ParticipantLeft { device_id } => {
        self.remove_participant(device_id);
        Ok(())
      },
      CallEvent::ParticipantReconnecting { device_id } => {
        self.event(CallEngineEvent::ParticipantReconnecting(device_id));
        Ok(())
      },
      CallEvent::ParticipantReconnected { device_id } => {
        self.event(CallEngineEvent::ParticipantReconnected(device_id));
        // The SFU forgot both reports of the pair with the suspension (#127): this device's is
        // told again, and its offer, in case one went out while the other one was away.
        if self.participants.contains_key(&device_id) && self.participants.len() == 1 {
          self.is_reannounce_pending = true;
          self.reannounce_direct_path(now);
        }
        // It forgot the others' hands while away (#2324): a raised one is told again.
        if self.signals.is_hand_raised() {
          self.announce_hand();
        }
        Ok(())
      },
      CallEvent::ParticipantMuted { device_id, is_muted } => {
        self.event(CallEngineEvent::ParticipantMuted { device_id, is_muted });
        Ok(())
      },
      CallEvent::RecordingNotice { device_id, notice } => {
        if let Some(call_id) = self.call_id()
          && device_id != self.config.device_id
        {
          let maybe_key = self.recording_key(device_id);
          let maybe_user_id = self
            .participants
            .get(&device_id)
            .map(|participant| participant.user_id);
          if self.recording_notices.receive(
            call_id,
            device_id,
            maybe_user_id,
            notice.as_slice(),
            maybe_key.as_deref(),
          ) {
            self.report_recorders();
          }
        }
        Ok(())
      },
      CallEvent::RecordingNoticeKept { notice } => {
        if self.own_recording.confirm(notice.as_slice()) {
          self.report_recording_confirmation(false);
        }
        Ok(())
      },
      CallEvent::RecordingConsent { device_id, consent } => {
        if let Some(call_id) = self.call_id()
          && device_id != self.config.device_id
        {
          let maybe_key = self.recording_key(device_id);
          if self
            .recording_consents
            .receive(call_id, device_id, consent.as_slice(), maybe_key.as_deref())
          {
            self.update_own_consent();
            self.report_recorders();
          }
        }
        Ok(())
      },
      CallEvent::RecordingConsentKept { consent } => {
        self.own_consents.confirm(consent.as_slice());
        Ok(())
      },
      CallEvent::ActiveSpeakers { device_ids } => {
        self.event(CallEngineEvent::ActiveSpeakers(device_ids));
        Ok(())
      },
      CallEvent::ThinVoiceWanted { is_wanted } => {
        debug!(
          is_wanted,
          "a receiver on a thin downlink takes the voices' thin copies"
        );
        self.is_thin_voice_wanted = is_wanted;
        Ok(())
      },
      CallEvent::VideoPausedByPublisher { stream_id, is_paused } => {
        self.event(CallEngineEvent::RemoteVideoPaused { stream_id, is_paused });
        Ok(())
      },
      CallEvent::VideoYieldedForVoice { is_yielded } => {
        self.event(CallEngineEvent::VideoYieldedForVoice(is_yielded));
        Ok(())
      },
      CallEvent::DaveExternalSender { package } => self.on_external_sender(package.as_slice()),
      CallEvent::DaveResumed { epoch } => self.on_dave_resumed(DaveEpoch(epoch)),
      CallEvent::DaveRefused { retry_after_secs } => {
        self.report_encryption_failure(Duration::from_secs(u64::from(retry_after_secs)));
        Ok(())
      },
      change @ (CallEvent::DaveProposals { .. }
      | CallEvent::DaveAnnounceCommit { .. }
      | CallEvent::DaveWelcome { .. }
      | CallEvent::DaveExecuteTransition { .. }) => self.on_dave_change(change),
      CallEvent::TransportFeedback { feedback } => {
        self.on_uplink_feedback(&feedback, now);
        Ok(())
      },
      CallEvent::VideoPublished { track } => {
        self.add_video_track(track);
        Ok(())
      },
      CallEvent::VideoUnpublished { stream_id } => {
        let stream = StreamId(stream_id.0);
        self.forget_remote_video(stream);
        self.subscriptions.remove(&stream);
        self.forget_own_track(stream);
        self.event(CallEngineEvent::VideoUnpublished(stream_id));
        Ok(())
      },
      CallEvent::ScreenAudioPublished { track } => {
        self.on_screen_audio_published(track);
        Ok(())
      },
      CallEvent::ScreenShareTakenOver(takeover) => {
        self.on_screen_share_taken_over(takeover);
        Ok(())
      },
      CallEvent::ScreenAudioUnpublished { stream_id } => {
        self.on_screen_audio_unpublished(stream_id);
        Ok(())
      },
      CallEvent::KeyframeRequested { stream_id, layer } => {
        self.event(CallEngineEvent::KeyframeRequested { stream_id, layer });
        Ok(())
      },
      CallEvent::RetransmitRequested {
        stream_id,
        layer,
        sequence_numbers,
      } => {
        self.resend_own_video(StreamId(stream_id.0), layer, &sequence_numbers, now);
        Ok(())
      },
      CallEvent::DownlinkMeasured {
        capacity_bps,
        loss_percent,
      } => {
        self.maybe_downlink_measurement = Some(LinkMeasurement {
          after_burst_bps: capacity_bps,
          capacity_bps,
          loss_percent,
        });
        Ok(())
      },
      CallEvent::LayersNeeded { stream_id, layers } => {
        let stream = StreamId(stream_id.0);
        if self.own_tracks.contains_key(&stream) {
          self.sfu_layers.insert(stream, layers);
          // The SFU asks for keyframes itself where receivers switch.
          self.announce_layers(false);
        } else {
          self.event(CallEngineEvent::LayersNeeded { stream_id, layers });
        }
        Ok(())
      },
      CallEvent::MutedByHost { by_user_id } => {
        // The host can ask; the user can unmute again afterwards. The reason comes first.
        self.event(CallEngineEvent::MutedByHost { by_user_id });
        self.set_muted(true);
        Ok(())
      },
      CallEvent::RemovedByHost { by_user_id } => {
        self.is_over = true;
        self.event(CallEngineEvent::RemovedByHost { by_user_id });
        Ok(())
      },
      CallEvent::EndedByHost { by_user_id } => {
        self.is_over = true;
        self.event(CallEngineEvent::EndedByHost { by_user_id });
        Ok(())
      },
      CallEvent::ConnectionReplaced => {
        self.is_over = true;
        self.event(CallEngineEvent::ConnectionReplaced);
        Ok(())
      },
      CallEvent::AudioFeatures { features } => {
        let has_long_frames = features.contains(&AudioFeature::LongFrames);
        if let Some(encoding) = self.voice_steps.set_long_frames(has_long_frames) {
          self.event(CallEngineEvent::VoiceEncoding(encoding));
        }
        Ok(())
      },
      CallEvent::DecodableVideoCodecs {
        codecs,
        decodable_by_some,
      } => {
        if self.maybe_decodable.as_ref() != Some(&codecs) || self.decodable_by_some != decodable_by_some {
          self.maybe_decodable = Some(codecs.clone());
          self.decodable_by_some = decodable_by_some;
          self.event(CallEngineEvent::DecodableVideoCodecs(codecs));
        }
        Ok(())
      },
      // The driver's direct path takes it (#127, ARCHITECTURE.md §6.7); one that has none (the
      // browser, a call without the setting) never asks, and the call stays on the SFU.
      CallEvent::DirectOffer {
        from_device_id,
        sealed,
        maybe_observed_ip,
      } => {
        if self.direct_offers.len() < MAX_HELD_DIRECT_OFFERS {
          self.direct_offers.push(RelayedDirectOffer {
            from: from_device_id,
            sealed,
            maybe_observed_ip,
          });
        }
        Ok(())
      },
      CallEvent::SealedSignal {
        from_device_id,
        sealed,
      } => {
        self.receive_signal(from_device_id, sealed);
        Ok(())
      },
      CallEvent::Unknown => Ok(()),
    }
  }

  /// Opens another device's reaction or hand (#2324) and tells the app.
  fn receive_signal(&mut self, from: DeviceId, sealed: Base64Bytes) {
    let Some(call_id) = self.call_id() else {
      return;
    };
    if from == self.config.device_id || !self.participants.contains_key(&from) {
      return;
    }
    let maybe_key = self.call_signal_key();
    match self.signals.receive(maybe_key.as_ref(), call_id, from, sealed) {
      Some(ReceivedSignal::Reaction { device_id, reaction }) => {
        self.event(CallEngineEvent::Reaction { device_id, reaction });
      },
      Some(ReceivedSignal::Hand { device_id, is_raised }) => {
        self.event(CallEngineEvent::HandRaised { device_id, is_raised });
      },
      None => {},
    }
  }

  /// Sends the state of this device's hand, once in the call with a secured epoch; otherwise it is
  /// sent when the epoch is secured.
  fn announce_hand(&mut self) {
    if !matches!(self.phase, Phase::Joined { .. }) {
      return;
    }
    let (Some(call_id), Some(key)) = (self.call_id(), self.call_signal_key()) else {
      return;
    };
    let own = self.config.device_id;
    if let Some(sealed) = self.signals.seal_hand(&key, call_id, own) {
      self.signal(CallClientMessage::SealedSignal { sealed });
    }
  }

  /// The key that seals in-call signals in the current DAVE epoch (e2ee.md §8.5).
  fn call_signal_key(&self) -> Option<CallSignalKey> {
    self.maybe_dave.as_ref()?.maybe_call_signal_key()
  }

  fn on_joined(
    &mut self,
    call_id: CallId,
    participant: CallParticipant,
    participants: Vec<CallParticipant>,
  ) -> Result<(), CallEngineError> {
    if self.phase != Phase::Joining {
      return Err(CallEngineError::Protocol("unexpected joined"));
    }
    if participant.device_id != self.config.device_id {
      return Err(CallEngineError::Protocol("joined as another device"));
    }
    self.phase = Phase::Joined {
      call_id,
      audio_stream: StreamId(participant.audio_stream_id.0),
    };
    // Muted from the start: the others see it from the first moment.
    self.announce_mute();
    self.replace_dave(Some(DaveParticipant::new(
      DaveParticipantId::from_device(self.config.device_id),
      DaveCallId::from_call(call_id),
    )?));
    for other in &participants {
      self.add_participant(*other);
    }
    self.is_secured_since_joined = false;
    info!(others = participants.len(), "call join: joined");
    self.event(CallEngineEvent::Joined {
      call_id,
      participants,
    });
    self.announce_direct_path();
    // Publications asked for while joining go out now that the SFU said how many layers it takes.
    for pending in std::mem::take(&mut self.pending_publications) {
      if !pending.is_withdrawn {
        self.request_publication(pending);
      }
    }
    Ok(())
  }

  /// Back in the call after a rejoin: everything that changed while away is reconciled with the
  /// SFU's view, and own tracks and subscriptions are renewed where the SFU no longer has them.
  fn on_rejoined(
    &mut self,
    previous: CallId,
    call_id: CallId,
    participant: CallParticipant,
    state: RejoinedState,
  ) -> Result<(), CallEngineError> {
    if call_id != previous {
      return Err(CallEngineError::Protocol("rejoined another call"));
    }
    if participant.device_id != self.config.device_id {
      return Err(CallEngineError::Protocol("joined as another device"));
    }
    self.phase = Phase::Joined {
      call_id,
      audio_stream: StreamId(participant.audio_stream_id.0),
    };
    // The slot is the SFU's last state of this device, or a fresh unmuted one after an SFU
    // restart: say the current state whenever either could differ from it.
    if self.is_muted || self.is_mute_announced {
      self.is_mute_announced = !self.is_muted;
      self.announce_mute();
    }
    // A group held across the loss waits for the SFU's word, which comes right after `joined`:
    // `dave_resumed` keeps it, anything else drops it.
    if self.resume == DaveResume::Held {
      self.resume = DaveResume::AwaitingResumed;
    }
    if self.maybe_dave.is_none() {
      self.replace_dave(Some(DaveParticipant::new(
        DaveParticipantId::from_device(self.config.device_id),
        DaveCallId::from_call(call_id),
      )?));
    } else {
      // The slot may be a fresh one (an SFU restart): it holds no notice of this device.
      self.announce_recording_if_needed();
    }
    self.reconcile_participants(state.participants);
    self.reconcile_remote_video(&state.video_tracks);
    // A share replaced while away is not one the SFU lost: it is not published again, and neither
    // is its sound (ARCHITECTURE.md §6.3).
    if let Some(takeover) = state.maybe_screen_share_taken_over
      && self.on_screen_share_taken_over(takeover)
    {
      self.event(CallEngineEvent::VideoUnpublished(takeover.stream_id));
    }
    self.reconcile_screen_audio(&state.screen_audio_tracks);
    // What the SFU needed and what the uplink carried belong to the old connection (#921): the
    // tracks the SFU kept send every layer the new uplink carries until the SFU says which it
    // needs (it does so right after `joined`), and the SFU hears what the uplink carries.
    self.sfu_layers.clear();
    self.sent_layers.clear();
    self.sfu_bound_layers.clear();
    self.uplink_announced.clear();
    self.reconcile_own_video(&state.video_tracks);
    // No keyframes yet: nothing goes out before the call is secured, which asks for them.
    self.announce_layers(false);
    self.announce_uplink_layers();
    // Subscriptions to tracks that are still there; the SFU may have kept them, which is fine.
    let mut subscriptions: Vec<(StreamId, u8)> = self.subscriptions.iter().map(|(s, l)| (*s, *l)).collect();
    subscriptions.sort_unstable();
    for (stream, max_layer) in subscriptions {
      self.signal(CallClientMessage::Subscribe {
        stream_id: MediaStreamId(stream.0),
        maybe_max_layer: Some(max_layer),
      });
    }
    // A new slot counts the direct path again only once it hears of it (#127).
    self.announce_direct_path();
    self.event(CallEngineEvent::Reconnected);
    Ok(())
  }

  fn reconcile_participants(&mut self, participants: Vec<CallParticipant>) {
    let current: BTreeMap<DeviceId, CallParticipant> = participants
      .into_iter()
      .map(|participant| (participant.device_id, participant))
      .collect();
    let known: Vec<DeviceId> = self.participants.keys().copied().collect();
    for device_id in known {
      // Gone, or back with another audio stream (it rejoined without a slot): left, then joined.
      if current.get(&device_id) != self.participants.get(&device_id) {
        if let Some(key) = self.keys_before_reconnect.remove(&device_id) {
          self.retired_keys.retire(device_id, key);
        }
        self.remove_participant(device_id);
      }
    }
    for participant in current.into_values() {
      if !self.participants.contains_key(&participant.device_id) {
        self.add_participant(participant);
        self.event(CallEngineEvent::ParticipantJoined(participant));
      }
    }
  }

  fn reconcile_remote_video(&mut self, tracks: &[VideoTrack]) {
    let own = self.config.device_id;
    let current: BTreeMap<StreamId, &VideoTrack> = tracks
      .iter()
      .filter(|track| track.device_id != own)
      .map(|track| (StreamId(track.stream_id.0), track))
      .collect();
    let gone: Vec<StreamId> = self
      .remote_video
      .keys()
      .filter(|stream| !current.contains_key(stream))
      .copied()
      .collect();
    for stream in gone {
      self.forget_remote_video(stream);
      self.subscriptions.remove(&stream);
      self.event(CallEngineEvent::VideoUnpublished(MediaStreamId(stream.0)));
    }
    for track in current.into_values() {
      // New tracks, and known ones that went on with other layers while away (#2417).
      self.add_video_track(track.clone());
    }
  }

  fn reconcile_screen_audio(&mut self, tracks: &[ScreenAudioTrack]) {
    let own = self.config.device_id;
    let others: BTreeMap<StreamId, ScreenAudioTrack> = tracks
      .iter()
      .filter(|track| track.device_id != own)
      .map(|track| (StreamId(track.stream_id.0), *track))
      .collect();
    let gone: Vec<(StreamId, DeviceId)> = self
      .audio_streams
      .iter()
      .filter(|(stream, (_, origin))| *origin == AudioOrigin::Screen && !others.contains_key(stream))
      .map(|(stream, (device_id, _))| (*stream, *device_id))
      .collect();
    for (stream, device_id) in gone {
      self.audio_streams.remove(&stream);
      self.event(CallEngineEvent::ScreenAudioChanged {
        device_id,
        is_shared: false,
      });
    }
    for (stream, track) in others {
      if !self.audio_streams.contains_key(&stream) {
        self.on_screen_audio_published(track);
      }
    }
    let maybe_own = tracks
      .iter()
      .find(|track| track.device_id == own)
      .map(|track| StreamId(track.stream_id.0));
    match (self.screen_audio, maybe_own) {
      (ScreenAudioState::Publishing(_), Some(stream)) => {
        self.screen_audio = ScreenAudioState::Publishing(stream)
      },
      (ScreenAudioState::Requested, Some(stream)) => {
        self.screen_audio = ScreenAudioState::Publishing(stream);
        self.event(CallEngineEvent::ScreenAudioChanged {
          device_id: own,
          is_shared: true,
        });
      },
      // Stopped while away: the SFU still forwards it.
      (ScreenAudioState::Off, Some(stream)) => self.signal(CallClientMessage::UnpublishScreenAudio {
        stream_id: MediaStreamId(stream.0),
      }),
      // The SFU dropped it with the slot (or never got the request): ask again.
      (ScreenAudioState::Publishing(_) | ScreenAudioState::Requested, None) => {
        self.screen_audio = ScreenAudioState::Requested;
        self.signal(CallClientMessage::PublishScreenAudio);
      },
      (ScreenAudioState::Off, None) => {},
    }
  }

  fn reconcile_own_video(&mut self, tracks: &[VideoTrack]) {
    let own = self.config.device_id;
    let mut announced: Vec<&VideoTrack> = tracks.iter().filter(|track| track.device_id == own).collect();
    // Stream ids grow with every publication: in this order an SFU that echoes no publication ids
    // answered the requests (`take_answered_publication`).
    announced.sort_by_key(|track| track.stream_id);
    for track in &announced {
      // Kept tracks stay. Others answer a request whose answer got lost with the connection, or
      // have no sender any more (withdrawn or unpublished while away) and are unpublished.
      self.on_own_track_published((*track).clone());
    }
    let mut unanswered = std::mem::take(&mut self.pending_publications);
    // Tracks the SFU dropped with the slot: asked for again under their id; the driver learns
    // the new stream id.
    let mut lost: Vec<(VideoPublicationId, VideoTrack)> = self
      .own_tracks
      .values()
      .filter(|track| !announced.iter().any(|kept| kept.stream_id == track.stream_id))
      // Always set for own tracks (`add_own_track`).
      .filter_map(|track| Some((track.maybe_publication_id?, track.clone())))
      .collect();
    lost.sort_by_key(|(id, _)| *id);
    for (id, track) in lost {
      let stream = StreamId(track.stream_id.0);
      let adaptation = self
        .adaptive_tracks
        .get(&stream)
        .copied()
        .unwrap_or(Adaptation::Whole);
      self.forget_own_track(stream);
      self.event(CallEngineEvent::VideoUnpublished(track.stream_id));
      // A replacement of it that waits for its answer (#2417) is the track's publication now: it
      // goes out as a new track, the old layers don't.
      let mut is_replaced = false;
      for pending in &mut unanswered {
        if pending.maybe_replaces == Some(stream) {
          pending.maybe_replaces = None;
          is_replaced = true;
        }
      }
      if is_replaced {
        continue;
      }
      self.request_publication(PendingPublication {
        id,
        kind: track.kind,
        codec: track.codec,
        layers: track.layers,
        is_withdrawn: false,
        adaptation,
        maybe_replaces: None,
      });
    }
    // Requests the SFU never answered (lost with the connection, or dropped with the slot): asked
    // for again, unless the track was stopped meanwhile.
    for pending in unanswered {
      if !pending.is_withdrawn {
        self.request_publication(pending);
      }
    }
  }

  fn remove_participant(&mut self, device_id: DeviceId) {
    self.participants.remove(&device_id);
    self.signals.forget(device_id);
    if let Some(key) = self.verified_keys.remove(&device_id) {
      self.departures.insert(
        device_id,
        Departure {
          key: key.clone(),
          maybe_deadline: None,
          grace: DepartureGrace::Open,
        },
      );
      self.retired_keys.retire(device_id, key);
    }
    self.audio_streams.retain(|_, (owner, _)| *owner != device_id);
    // The SFU's word alone: a verified recording stays, marked, until the device is out of the
    // DAVE group (e2ee.md §8.3).
    let has_left_recording = self.recording_notices.mark_left(device_id);
    // Its answers go with it: leaving only ever takes a voice out of a recording (#2115).
    let had_answers = self.recording_consents.forget(device_id);
    self.update_own_consent();
    if has_left_recording || had_answers {
      self.report_recorders();
    }
    let streams: Vec<StreamId> = self
      .remote_video
      .iter()
      .filter(|(_, track)| track.sender == device_id)
      .map(|(stream, _)| *stream)
      .collect();
    for stream in streams {
      self.forget_remote_video(stream);
      self.subscriptions.remove(&stream);
    }
    self.event(CallEngineEvent::ParticipantLeft(device_id));
  }

  /// Drops an own track's state; returns whether it was published.
  fn forget_own_track(&mut self, stream: StreamId) -> bool {
    let was_published = self.own_video.remove(&stream).is_some();
    self.uplink_pacer.drop_stream(stream);
    self.own_tracks.remove(&stream);
    self.sfu_layers.remove(&stream);
    self.sent_layers.remove(&stream);
    self.sfu_bound_layers.remove(&stream);
    self.direct_layers.remove(&stream);
    self.uplink_announced.remove(&stream);
    self.encoder_top_layers.remove(&stream);
    self.uplink_layers.remove(stream);
    self.adaptive_tracks.remove(&stream);
    self.bitrates_announced.remove(&stream);
    self.update_uplink_demand();
    self.follow_video_floor();
    was_published
  }

  /// New uplink feedback: the estimate decides which own video layers fit next to the audio, the
  /// loss how much forward error correction the audio carries.
  fn on_uplink_feedback(&mut self, feedback: &TransportFeedback, now: Instant) {
    let was_over = self.is_uplink_probe_over();
    if let Some(measurement) = self
      .maybe_uplink_probe
      .as_mut()
      .and_then(|probe| probe.on_feedback(feedback))
    {
      self.apply_uplink_probe(measurement, now);
    }
    self.note_uplink_probe_lost(was_over, now);
    let mut bps = self.uplink.on_feedback(feedback, now, self.uplink_feedback_epoch);
    let mut maybe_carried_bps = None;
    // A cluster next to the own speech is no proof for the voice's step (#1893): on a 64 kbit/s
    // link one at the start of a turn showed 80 kbit/s carried. It is for held video, whose
    // proof is room next to the voice.
    let mut is_voice_proof = true;
    if let Some(outcome) =
      self
        .uplink_rate_probe
        .on_feedback(&self.cluster_config(), feedback, &mut self.uplink, now)
    {
      bps = self.uplink.estimate_bps();
      self.has_last_probe_carried = matches!(outcome, ProbeOutcome::Carried { .. });
      if let ProbeOutcome::Carried { target_bps } = outcome {
        maybe_carried_bps = Some(target_bps);
        is_voice_proof = self.probe_voice != ProbeVoice::NextToSpeech;
      }
      debug!(
        ?outcome,
        probe_voice = ?self.probe_voice,
        estimate_bps = bps,
        "uplink probed while layers are held back"
      );
    }
    if let Some(capacity_bps) = self.maybe_uplink_capacity_bps {
      bps = capacity_bps;
      // The fallback's pacer measures what the upload drains: as good as a probe.
      maybe_carried_bps = Some(capacity_bps);
    } else if self.maybe_probe_bytes.is_none() {
      // An SFU that takes no padding: nothing probes, the estimate is all there is.
      maybe_carried_bps = Some(bps);
    }
    self.note_estimate(now);
    self.uplink_voice.on_feedback(feedback, now);
    self.follow_voice_steps(bps, maybe_carried_bps.filter(|_| is_voice_proof), now);
    let is_hurt = self.is_uplink_voice_hurt(now);
    self.follow_video_proof(is_hurt, maybe_carried_bps);
    if self.follow_uplink_hold(is_hurt, now) {
      // The own voice is being lost (an uplink that collapsed), or thin: the video stops at once,
      // before the estimate came down, and comes back as after any cut (#1871). A transport that
      // measures its uplink (the WebSocket fallback's pacer) loses nothing on the way.
      bps = 0;
    }
    self.apply_uplink_layers(bps, now);
    let loss_percent = loss_percent(self.uplink.loss_ratio());
    self.event(CallEngineEvent::UplinkEstimate { bps, loss_percent });
  }

  /// The own voice is being lost on the way (#1871), or waits unreported in a queue the uplink
  /// no longer drains (#1889). Not on a transport that measures its uplink (the WebSocket
  /// fallback's pacer): nothing is lost there.
  fn is_uplink_voice_hurt(&self, now: Instant) -> bool {
    self.maybe_uplink_capacity_bps.is_none() && self.uplink_voice.is_hurt(now)
  }

  /// Holds the own video for the voice, or lets it go: while the voice is hurt, thin, or video
  /// waits for a probe's proof. Tells the SFU when the uplink's voice became hurt or recovered,
  /// so it pauses the video to this device meanwhile: the acknowledgements of what it receives
  /// share the collapsed upload (#1889). Returns whether the video is held.
  fn follow_uplink_hold(&mut self, is_hurt: bool, now: Instant) -> bool {
    if is_hurt != self.is_uplink_hurt_told {
      self.is_uplink_hurt_told = is_hurt;
      self.signal(CallClientMessage::UplinkHurt { is_hurt });
    }
    // A voice on its thinnest step: the uplink has no room for video next to it (#1893). And
    // video that took the voice down waits for a probe's proof of room for both: on a 64 kbit/s
    // uplink the camera's lowest layer fits alone, its demand let the estimate grow to megabits
    // while the microphone was muted, and the camera came back at the start of every turn and
    // took the voice with it again.
    let is_held = is_hurt || self.is_voice_starved() || self.is_video_proof_wanted;
    // Voice lost for long or stuck in a queue is a collapsed uplink, not a burst of loss (#1889):
    // the camera stops at once, its lowest layer too, and the voice goes to its thinnest step.
    let is_collapsed = is_hurt && self.uplink_voice.is_lasting();
    self.uplink_layers.set_collapsed(is_collapsed);
    if is_collapsed {
      self.follow_collapse(now);
    }
    if is_held != self.is_video_held_for_voice && (!is_held || !self.own_tracks.is_empty()) {
      self.is_video_held_for_voice = is_held;
      if is_held {
        // What waits of the video would only take the voice's room (#1889), as in the send
        // queue behind it.
        self.uplink_pacer.clear();
      }
      self.maybe_video_held_since = is_held.then_some(now);
      info!(
        is_held,
        is_hurt,
        estimate_bps = self.uplink.estimate_bps(),
        voice_step = ?self.voice_steps.step(),
        "the own video waits for the voice"
      );
      self.tell_video_held();
    }
    is_held
  }

  /// Tells the UI whether the own video waits for the voice: held, or below the floor.
  fn tell_video_held(&mut self) {
    let is_held = self.is_video_held_for_voice || self.is_video_floored;
    if is_held != self.is_video_held_told {
      self.is_video_held_told = is_held;
      self.event(CallEngineEvent::VideoHeldForVoice(is_held));
    }
  }

  /// The uplink collapsed (#1889): the own voice goes to its thinnest step at once. Its
  /// bottleneck's queue drains at what the link carries less what is still sent, and the full
  /// voice's 50 packets a second were half of a collapsed link's 120 kbit/s. Not while muted:
  /// nothing is sent, and the voice comes back as it went.
  fn follow_collapse(&mut self, now: Instant) {
    if self.is_muted {
      return;
    }
    let was_wanted = self.voice_steps.wanted_bps();
    if let Some(encoding) = self.voice_steps.on_collapse(now) {
      info!(
        bitrate_bps = encoding.bitrate_bps,
        frame = ?encoding.frame,
        "the own voice goes to its thinnest step: the uplink collapsed"
      );
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    if self.voice_steps.wanted_bps() != was_wanted {
      self.update_uplink_demand();
    }
  }

  /// Lets the own tracks' layers follow `bps` (zero: none while the video is held).
  fn apply_uplink_layers(&mut self, bps: u32, now: Instant) {
    let is_sending_screen_audio = self.screen_audio != ScreenAudioState::Off;
    let tracks = own_track_views(&self.own_tracks, &self.adaptive_tracks);
    let has_changed =
      self
        .uplink_layers
        .on_estimate(bps, &tracks, is_sending_screen_audio, &self.uplink_policy, now);
    if has_changed {
      self.announce_layers(true);
      self.announce_uplink_layers();
    }
    self.note_held_back_layers(now);
    self.follow_video_floor();
  }

  /// Whether the uplink carries none of an own track's layers (#1891): the estimate is below the
  /// audio-only floor, or the video is held. The UI hears it with the hold.
  fn follow_video_floor(&mut self) {
    let is_floored = self
      .own_tracks
      .keys()
      .any(|stream| self.uplink_layers.is_paused(*stream));
    if is_floored != self.is_video_floored {
      self.is_video_floored = is_floored;
      info!(
        is_floored,
        estimate_bps = self.uplink.estimate_bps(),
        "the uplink carries no layer of an own track"
      );
    }
    self.tell_video_held();
  }

  /// Voice that waits unreported in the uplink's queue (#1889): checked every tick, not only when
  /// a feedback comes, since a collapsed uplink delivers little to report on. The video stops at
  /// once and the SFU hears it; the feedback that follows takes it on from there. Voice behind
  /// an own burst (a slide change, a keyframe) still arrives and doesn't count.
  fn watch_unreported_voice(&mut self, now: Instant) {
    if !self.is_in_call() || self.is_muted {
      return;
    }
    let has_sent_burst = self
      .maybe_burst_sent_at
      .is_some_and(|at| now.saturating_duration_since(at) < OWN_BURST_SHADOW);
    self.uplink_voice.on_timer(has_sent_burst, now);
    let is_hurt = self.is_uplink_voice_hurt(now);
    if !is_hurt || self.is_uplink_hurt_told {
      return;
    }
    self.follow_video_proof(true, None);
    if self.follow_uplink_hold(true, now) {
      self.apply_uplink_layers(0, now);
    }
  }

  /// Steps the own voice down on a thin uplink and back up once it has room (#1893). Lost voice
  /// steps it down by itself only while there is no own video: otherwise the video stops first
  /// (#1871), and the estimate tells whether the voice has to give way too.
  ///
  /// A step up needs proof: a probe that carried the next step's bound (`maybe_carried_bps`).
  /// Nothing moves while the microphone is muted: nothing is sent, the estimate grows without
  /// showing anything, and the voice comes back as it went.
  fn follow_voice_steps(&mut self, estimate_bps: u32, maybe_carried_bps: Option<u32>, now: Instant) {
    if self.is_muted {
      return;
    }
    // With own video, it yields first; voice still lost once the video has been held for a
    // while (what was queued before has drained) steps down too. Not on a transport that
    // measures its uplink (the fallback's pacer): nothing is lost there.
    // Lost after the video yielded: found lost later than that, not still within the guard's
    // hold of what was lost while the uplink drained what it had queued.
    let is_lost_since_yield = match (self.maybe_video_held_since, self.uplink_voice.last_hurt_at()) {
      (Some(since), Some(hurt_at)) => hurt_at >= since + VIDEO_YIELDED_AFTER,
      _ => false,
    };
    let is_voice_hurt = self.maybe_uplink_capacity_bps.is_none()
      && (self.own_tracks.is_empty() || is_lost_since_yield)
      && self.uplink_voice.is_hurt(now);
    let was_wanted = self.voice_steps.wanted_bps();
    // On QUIC the estimate is no reason to step down by itself: after a sudden drop it stays cut
    // while only the voice flows (an application-limited sender's estimate grows slowly), and a
    // link of 500 kbit/s lost its camera to a voice stepped down for nothing. Voice lost on the
    // way is the reason there. The fallback's pacer measures what the upload drains: its rate is.
    let down_by_bps = if self.maybe_uplink_capacity_bps.is_some() {
      estimate_bps
    } else {
      u32::MAX
    };
    let maybe_down = self.voice_steps.on_estimate(down_by_bps, is_voice_hurt, now);
    let maybe_up = maybe_carried_bps
      .filter(|_| !self.uplink_voice.is_hurt(now))
      .and_then(|carried_bps| self.voice_steps.on_carried(carried_bps, now));
    if maybe_up.is_some() && self.voice_steps.step() == VoiceStep::Full {
      // A cluster proved room for the full voice: what the measurement before showed is past
      // (#1889), and the uplink probes as any other again.
      self.is_uplink_measured_thin = false;
    }
    if let Some(encoding) = maybe_up.or(maybe_down) {
      // A rare change of what the call sounds like: worth a line in a bug report's log.
      info!(
        estimate_bps,
        ?maybe_carried_bps,
        is_voice_hurt,
        bitrate_bps = encoding.bitrate_bps,
        frame = ?encoding.frame,
        "the own voice changes its encoding"
      );
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    if self.voice_steps.wanted_bps() != was_wanted {
      self.update_uplink_demand();
    }
  }

  /// Starts probing the uplink (#1762, `crate::join_probe`) where the SFU takes the padding: at
  /// the join, after a rejoin and on another path. The first train goes out at once; nothing
  /// waits for the result.
  fn start_uplink_probe(&mut self, now: Instant) {
    self.maybe_uplink_measurement = None;
    self.is_uplink_measured_thin = false;
    self.forget_thin_estimate();
    self.maybe_uplink_probe = self
      .maybe_probe_bytes
      .and_then(|bytes| JoinProbeConfig::default().within_bytes(usize::try_from(bytes).unwrap_or(usize::MAX)))
      .map(|config| JoinProbe::new(config, now));
    self.run_uplink_probe(now);
  }

  /// Sends the uplink probe's train that is due, and gives up trains whose feedback didn't come.
  fn run_uplink_probe(&mut self, now: Instant) {
    let was_over = self.is_uplink_probe_over();
    let Some(probe) = self.maybe_uplink_probe.as_mut() else {
      return;
    };
    if let Some(measurement) = probe.on_timer(now) {
      self.apply_uplink_probe(measurement, now);
      return;
    }
    self.note_uplink_probe_lost(was_over, now);
    let Some(probe) = self.maybe_uplink_probe.as_mut() else {
      return;
    };
    let Some(sizes) = probe.due_train(now) else {
      return;
    };
    let mut maybe_first = None;
    for bytes in &sizes {
      let seq = self.uplink.on_send_probe(*bytes, now);
      maybe_first.get_or_insert(seq);
      self
        .outputs
        .push_back(EngineOutput::Datagram(padding_datagram(*bytes, seq)));
    }
    if let (Some(first), Some(probe)) = (maybe_first, self.maybe_uplink_probe.as_mut()) {
      probe.sent(first, &sizes, now);
    }
  }

  /// Pads the uplink while own layers are held back for it (#1792, `crate::rate_probe`): a cluster
  /// that gets through lifts the estimate, and the layers follow with the next feedback. Only
  /// where the SFU takes padding, and not while the probe at the start runs.
  fn run_uplink_rate_probe(&mut self, now: Instant) {
    let is_join_probe_running = self
      .maybe_uplink_probe
      .as_ref()
      .is_some_and(|probe| !probe.is_over());
    if self.maybe_probe_bytes.is_none() || is_join_probe_running || !self.is_in_call() {
      return;
    }
    // While the own voice is being lost (#1871), padding would only take more of the link the
    // voice is short of: the layers it holds back for the voice don't come back that way. A
    // camera on a limited link otherwise stayed held for as long as the probes lost the voice.
    if self.uplink_voice.is_hurt(now) {
      return;
    }
    let is_sending_screen_audio = self.screen_audio != ScreenAudioState::Off;
    let tracks = own_track_views(&self.own_tracks, &self.adaptive_tracks);
    let maybe_video_bps = self
      .uplink_layers
      .is_holding_back(&tracks)
      .then(|| probe_demand_bps(&tracks, is_sending_screen_audio, &self.uplink_policy));
    // A voice on its thinnest step probes for its next step only (#1893): padding for held-back
    // video kept a 64 kbit/s uplink full. Above it, held-back video probes as well.
    let maybe_wanted_bps = if self.is_voice_starved() && self.is_uplink_thin() {
      self.voice_steps.wanted_bps()
    } else if self.is_video_proof_wanted {
      Some(self.video_proof_bps()).max(self.voice_steps.wanted_bps())
    } else {
      maybe_video_bps.max(self.voice_steps.wanted_bps())
    };
    // A thin voice wants a cluster's proof before it steps up, whatever the estimate says.
    self.uplink_rate_probe.set_proof_wanted(
      (self.voice_steps.wanted_bps().is_some() || self.is_video_proof_wanted)
        && self.maybe_probe_bytes.is_some(),
    );
    // Held video on an uplink of more than the thin voice's room proves the rate it needs in one
    // cluster (#2417), not stepped up from the voice alone.
    self
      .uplink_rate_probe
      .set_estimate_trusted(self.is_video_proof_wanted && !self.is_uplink_thin());
    let was_running = self.uplink_rate_probe.is_running();
    // Only on a thin uplink: on 500 kbit/s a cluster next to the voice costs it nothing, and a
    // presenter who talked on kept voice and camera down after a drop.
    let is_speaking = self.is_speaking(now) && self.is_uplink_thin();
    if was_running {
      if is_speaking && self.probe_voice == ProbeVoice::InPause {
        self.probe_voice = ProbeVoice::NextToSpeech;
      }
    } else if is_speaking {
      // Held-back video probes next to speech, as it always did; a voice below its full step
      // waits for a pause.
      self.probe_voice = if self.voice_steps.wanted_bps().is_none() {
        ProbeVoice::NextToSpeech
      } else if self.is_long_speech_probe_due(now) {
        ProbeVoice::LongSpeech
      } else {
        return;
      };
    } else {
      self.probe_voice = ProbeVoice::InPause;
    }
    let config = self.cluster_config();
    let datagrams = self
      .uplink_rate_probe
      .on_timer(&config, &mut self.uplink, maybe_wanted_bps, now);
    if !was_running && self.uplink_rate_probe.is_running() {
      self.maybe_probe_started_at = Some(now);
    }
    if !datagrams.is_empty() {
      self.maybe_padding_sent_at = Some(now);
    }
    self
      .outputs
      .extend(datagrams.into_iter().map(EngineOutput::Datagram));
  }

  /// How the running (or next) cluster probes: the small one next to a long talk, or as
  /// [`Self::uplink_probe_config`] says. Its feedback is judged with the same: a small cluster has
  /// two trains, and judged as one of three it never finished, nor lifted the estimate (#1889).
  fn cluster_config(&self) -> RateProbeConfig {
    if self.probe_voice == ProbeVoice::LongSpeech {
      RateProbeConfig::small(self.uplink_probe_config())
    } else {
      self.uplink_probe_config()
    }
  }

  /// How the uplink is probed: rarely while the voice is on its thinnest step or video waits for
  /// proof (#1893), on a thin uplink. On a faster one a voice stepped down by a drop probes as
  /// often as ever: a presenter whose uplink fell to 500 kbit/s otherwise waited 5 s and more for
  /// the camera to come back.
  fn uplink_probe_config(&self) -> RateProbeConfig {
    if (self.is_voice_starved() || self.is_video_proof_wanted) && self.is_uplink_thin() {
      RateProbeConfig::for_voice()
    } else {
      RateProbeConfig::default()
    }
  }

  /// Video held because the voice was lost comes back only on a probe that carried the voice and
  /// the lowest layers of the own tracks (#1893), where something probes: an SFU that takes
  /// padding, not the fallback (its pacer measures what the upload drains). Not after a burst of
  /// loss that didn't last (#2191): a link that loses at random has the room, and its losses made
  /// the probe fall short again and again.
  fn follow_video_proof(&mut self, is_hurt: bool, maybe_carried_bps: Option<u32>) {
    let can_probe = self.maybe_probe_bytes.is_some() && self.maybe_uplink_capacity_bps.is_none();
    let is_proof_due = is_hurt && self.uplink_voice.is_lasting();
    if is_proof_due && can_probe && !self.own_tracks.is_empty() && !self.is_video_proof_wanted {
      self.is_video_proof_wanted = true;
      self.update_uplink_demand();
    }
    if !self.is_video_proof_wanted {
      return;
    }
    let is_proven = maybe_carried_bps.is_some_and(|carried_bps| carried_bps >= self.video_proof_bps());
    if is_proven || !can_probe || self.own_tracks.is_empty() {
      self.is_video_proof_wanted = false;
      self.update_uplink_demand();
    }
  }

  /// What the uplink has to carry for held video to come back: the voice's reserve and the least
  /// the lowest layer of each own track is sent at, with the margin a layer needs to come back.
  fn video_proof_bps(&self) -> u32 {
    let lowest: f64 = self
      .own_tracks
      .values()
      .filter_map(|track| track.layers.iter().min_by_key(|info| info.layer))
      .map(|info| f64::from(info.max_bitrate_bps) * self.uplink_policy.camera_bitrate_shares[0])
      .sum();
    // Saturating float-to-int conversion is intended.
    ((f64::from(self.uplink_policy.audio_reserve_bps) + lowest) * self.uplink_policy.upgrade_margin) as u32
  }

  /// Whether the own voice is on its thinnest step (#1893): the uplink is too thin for even the
  /// lowest video layer next to it, and the voice keeps it to itself.
  fn is_voice_starved(&self) -> bool {
    self.voice_steps.step() == VoiceStep::Thinnest
  }

  /// The uplink probe's result: the estimate starts from it, and the layers follow with the next
  /// feedback.
  fn apply_uplink_probe(&mut self, measurement: LinkMeasurement, now: Instant) {
    let bps = self.uplink.apply_probe(measurement.capacity_bps);
    debug!(
      capacity_bps = measurement.capacity_bps,
      loss_percent = measurement.loss_percent,
      estimate_bps = bps,
      "uplink probed"
    );
    self.maybe_uplink_measurement = Some(measurement);
    // The voice starts on its thin step; the measurement puts it where the link carries it
    // (#1893): full a second or so into a call on a good link, thinnest on 64 kbit/s. What the
    // link carries after a token bucket's burst: the voice flows for minutes, not a burst.
    let was_wanted = self.voice_steps.wanted_bps();
    let maybe_encoding = self.voice_steps.on_measured(measurement.after_burst_bps, now);
    self.is_uplink_measured_thin = self.voice_steps.step() == VoiceStep::Thinnest;
    // Once a call: worth a line in a bug report's log.
    info!(
      capacity_bps = measurement.capacity_bps,
      after_burst_bps = measurement.after_burst_bps,
      loss_percent = measurement.loss_percent,
      voice_step = ?self.voice_steps.step(),
      "the uplink was measured at the join"
    );
    if let Some(encoding) = maybe_encoding {
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    if self.voice_steps.wanted_bps() != was_wanted {
      self.update_uplink_demand();
    }
  }

  fn is_uplink_probe_over(&self) -> bool {
    self.maybe_uplink_probe.as_ref().is_some_and(JoinProbe::is_over)
  }

  /// The probe at the join just ended without a result because the link lost its padding: the
  /// uplink is thin (#1893), and the voice goes to its thinnest step (which holds the camera)
  /// before the first words, instead of losing them on the thin step next to the camera.
  fn note_uplink_probe_lost(&mut self, was_over: bool, now: Instant) {
    let is_lost = self
      .maybe_uplink_probe
      .as_ref()
      .is_some_and(JoinProbe::is_lost_on_the_way);
    let is_unmeasured = self
      .maybe_uplink_probe
      .as_ref()
      .is_some_and(|probe| probe.is_over() && probe.result().is_none());
    if was_over || !is_unmeasured {
      return;
    }
    // Once a call: worth a line in a bug report's log.
    info!(is_lost, "the uplink's probe at the join measured nothing");
    if is_lost {
      self.apply_uplink_lost(now);
    }
  }

  /// The uplink lost the probe's padding: it is thin, and the voice goes to its thinnest step.
  fn apply_uplink_lost(&mut self, now: Instant) {
    let was_wanted = self.voice_steps.wanted_bps();
    self.is_uplink_measured_thin = true;
    if let Some(encoding) = self.voice_steps.on_measured(0, now) {
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    if self.voice_steps.wanted_bps() != was_wanted {
      self.update_uplink_demand();
    }
  }

  /// The first join takes a fresh measurement from before it (#1959) instead of probing: the voice,
  /// the estimate and the downlink start where the link is from the first word. `false` without
  /// one, where the SFU takes no padding (the fallback measures on its own), or when it said
  /// nothing of the uplink: the join probes as before. A rejoin or another path probes afresh.
  fn take_prior_link(&mut self, now: Instant) -> bool {
    let Some(prior) = self.maybe_prior_link.take() else {
      return false;
    };
    let is_usable = self.maybe_probe_bytes.is_some()
      && self.maybe_uplink_capacity_bps.is_none()
      && prior.is_fresh(now)
      && prior.uplink != PriorUplink::Unknown;
    if !is_usable {
      return false;
    }
    self.maybe_uplink_probe = None;
    self.is_uplink_measured_thin = false;
    self.forget_thin_estimate();
    info!(
      age_ms =
        u64::try_from(now.saturating_duration_since(prior.measured_at).as_millis()).unwrap_or(u64::MAX),
      "the call starts from the link's measurement before the join"
    );
    match prior.uplink {
      PriorUplink::Measured(measurement) => self.apply_uplink_probe(measurement, now),
      PriorUplink::Lost => self.apply_uplink_lost(now),
      PriorUplink::Unknown => {},
    }
    self.maybe_downlink_measurement = prior.maybe_downlink;
    true
  }

  /// Notes whether a frame of the own microphone carried speech (#1893).
  fn note_speech(&mut self, has_voice_activity: bool, now: Instant) {
    if !has_voice_activity {
      return;
    }
    if !self.is_speaking(now) {
      self.maybe_speaking_since = Some(now);
    }
    self.maybe_spoke_at = Some(now);
  }

  /// Whether the own microphone speaks now: unmuted, with voice activity within the hangover.
  fn is_speaking(&self, now: Instant) -> bool {
    !self.is_muted
      && self
        .maybe_spoke_at
        .is_some_and(|spoke_at| now.saturating_duration_since(spoke_at) < SPEECH_HANGOVER)
  }

  /// Whether the uplink is too thin for the full voice: the join's probe showed it, or the estimate
  /// is below the thin step's bound. There a cluster next to the own speech costs it (#1893).
  fn is_uplink_thin(&self) -> bool {
    self.is_uplink_measured_thin || self.is_estimate_thin_sustained
  }

  /// Follows how long the estimate stays below the thin step's bound (#1889).
  fn note_estimate(&mut self, now: Instant) {
    if self.uplink.estimate_bps() < self.uplink_policy.voice.thin_below_bps {
      let since = *self.maybe_estimate_thin_since.get_or_insert(now);
      self.is_estimate_thin_sustained = now.saturating_duration_since(since) >= THIN_ESTIMATE_SUSTAINED;
    } else {
      self.forget_thin_estimate();
    }
  }

  fn forget_thin_estimate(&mut self) {
    self.maybe_estimate_thin_since = None;
    self.is_estimate_thin_sustained = false;
  }

  /// Whether a talk without a pause has gone on so long that a small cluster may run next to it:
  /// it began [`PROBE_IN_SPEECH_AFTER`] ago, and so did the last cluster, or
  /// [`PROBE_IN_SPEECH_AFTER_CARRIED`] when that one got through (#1889).
  fn is_long_speech_probe_due(&self, now: Instant) -> bool {
    let is_ago = |maybe_at: Option<Instant>, wait: Duration| {
      maybe_at.is_none_or(|at| now.saturating_duration_since(at) >= wait)
    };
    let probe_wait = if self.has_last_probe_carried {
      PROBE_IN_SPEECH_AFTER_CARRIED
    } else {
      PROBE_IN_SPEECH_AFTER
    };
    self.maybe_speaking_since.is_some()
      && is_ago(self.maybe_speaking_since, PROBE_IN_SPEECH_AFTER)
      && is_ago(self.maybe_probe_started_at, probe_wait)
  }

  /// How the uplink treats the top layer of the own track on `stream_id` now (#1733): a share's
  /// governor steps its top layer's size down where the uplink can't carry it even at its least
  /// frame rate. `None` for a track this device doesn't publish.
  pub fn uplink_top(&self, stream_id: MediaStreamId) -> Option<UplinkTop> {
    let stream = StreamId(stream_id.0);
    let track = self.own_tracks.get(&stream)?;
    let top = track.layers.iter().max_by_key(|info| info.layer)?;
    Some(if !self.uplink_layers.allows(stream, top.layer) {
      UplinkTop::Held
    } else if self.uplink_layers.bitrate_bps(stream, top) < top.max_bitrate_bps {
      UplinkTop::Reduced
    } else {
      UplinkTop::Whole
    })
  }

  /// Counts the time the uplink holds each own track's top layer back (screen-share quality,
  /// #1733): looked at with every feedback, a few times a second.
  fn note_held_back_layers(&mut self, now: Instant) {
    for (stream, video) in &mut self.own_video {
      let maybe_top = self
        .own_tracks
        .get(stream)
        .and_then(|track| track.layers.iter().map(|info| info.layer).max());
      let is_top_held = maybe_top.is_some_and(|top| !self.uplink_layers.allows(*stream, top));
      video.note_uplink(is_top_held, now);
    }
  }

  /// Tells the driver which layers of each own track to encode: those the SFU needs and the uplink
  /// carries, and the one the direct path carries (#127). Layers the uplink takes back get a
  /// keyframe, so receivers can decode them at once.
  fn announce_layers(&mut self, with_keyframes: bool) {
    let mut streams: Vec<StreamId> = self.own_tracks.keys().copied().collect();
    streams.sort_unstable();
    for stream in streams {
      let Some(track) = self
        .own_tracks
        .get(&stream)
        .filter(|track| !track.layers.is_empty())
      else {
        continue;
      };
      let wanted: Vec<u8> = match self.sfu_layers.get(&stream) {
        Some(layers) => layers.clone(),
        None => track.layers.iter().map(|info| info.layer).collect(),
      };
      let mut layers: Vec<u8> = wanted
        .iter()
        .copied()
        .filter(|layer| self.is_layer_sent(stream, *layer))
        .collect();
      // Receivers of a layer the uplink stopped move to the highest one it carries (#921): sent
      // at once, it doesn't wait for the SFU to ask for it while their picture stands still (#939).
      let maybe_carried_top = track
        .layers
        .iter()
        .map(|info| info.layer)
        .filter(|layer| self.is_layer_sent(stream, *layer))
        .max();
      if let Some(top) = maybe_carried_top
        && layers.len() < wanted.len()
        && !layers.contains(&top)
      {
        layers.push(top);
        layers.sort_unstable();
      }
      // The direct path's layer is encoded as well, but goes to the other device alone (#127).
      self.sfu_bound_layers.insert(stream, layers.clone());
      if let Some(direct) = self.direct_layers.get(&stream).copied()
        && !layers.contains(&direct)
      {
        layers.push(direct);
        layers.sort_unstable();
      }
      let previous = self.sent_layers.get(&stream).cloned().unwrap_or_default();
      if layers == previous {
        continue;
      }
      self.sent_layers.insert(stream, layers.clone());
      let stream_id = MediaStreamId(stream.0);
      let resumed: Vec<u8> = layers
        .iter()
        .copied()
        .filter(|layer| !previous.contains(layer))
        .collect();
      self.event(CallEngineEvent::LayersNeeded { stream_id, layers });
      if with_keyframes {
        for layer in resumed {
          self.event(CallEngineEvent::KeyframeRequested { stream_id, layer });
        }
      }
    }
    self.announce_bitrates();
  }

  /// Whether an own track's layer goes out: the uplink carries it and the encoders keep up.
  fn is_layer_sent(&self, stream: StreamId, layer: u8) -> bool {
    self.uplink_layers.allows(stream, layer)
      && self
        .encoder_top_layers
        .get(&stream)
        .is_none_or(|top| layer <= *top)
  }

  /// Tells the driver the bitrate per layer of each adaptive own track, where that changed.
  fn announce_bitrates(&mut self) {
    let mut streams: Vec<StreamId> = self.adaptive_tracks.keys().copied().collect();
    streams.sort_unstable();
    for stream in streams {
      let Some(track) = self.own_tracks.get(&stream) else {
        continue;
      };
      let bitrates: Vec<(u8, u32)> = track
        .layers
        .iter()
        .map(|info| (info.layer, self.uplink_layers.bitrate_bps(stream, info)))
        .collect();
      if self.bitrates_announced.get(&stream) == Some(&bitrates) {
        continue;
      }
      self.bitrates_announced.insert(stream, bitrates.clone());
      self.event(CallEngineEvent::LayerBitrates {
        stream_id: MediaStreamId(stream.0),
        bitrates,
      });
    }
  }

  /// Tells the SFU which layers of each own track the uplink carries, where that changed: it then
  /// keeps receivers off the paused ones, which would freeze their picture (#921). Only while in
  /// the call; a rejoin tells it about every track.
  fn announce_uplink_layers(&mut self) {
    if !self.is_in_call() {
      return;
    }
    let mut streams: Vec<StreamId> = self.own_tracks.keys().copied().collect();
    streams.sort_unstable();
    for stream in streams {
      let Some(track) = self
        .own_tracks
        .get(&stream)
        .filter(|track| !track.layers.is_empty())
      else {
        continue;
      };
      let layers: Vec<u8> = track
        .layers
        .iter()
        .map(|info| info.layer)
        .filter(|layer| self.is_layer_sent(stream, *layer))
        .collect();
      if self.uplink_announced.get(&stream) == Some(&layers) {
        continue;
      }
      self.uplink_announced.insert(stream, layers.clone());
      self.signal(CallClientMessage::UplinkLayers {
        stream_id: MediaStreamId(stream.0),
        layers,
      });
    }
  }

  /// Lets the uplink estimate grow to what all own layers need, even while some are held back.
  fn update_uplink_demand(&mut self) {
    let is_sending_screen_audio = self.screen_audio != ScreenAudioState::Off;
    let tracks = own_track_views(&self.own_tracks, &self.adaptive_tracks);
    let maybe_video_demand =
      (!tracks.is_empty()).then(|| probe_demand_bps(&tracks, is_sending_screen_audio, &self.uplink_policy));
    // A voice on its thinnest step lets the estimate grow by no demand (#1893): the video's
    // demand let the estimate of a 64 kbit/s uplink grow past the camera's lowest layer, and the
    // camera went on sending next to the voice. The voice's probes show when there is room. Only
    // on a thin uplink: on 500 kbit/s the camera stayed on its lowest layer after a drop.
    let is_proving = (self.is_voice_starved() || self.is_video_proof_wanted) && self.is_uplink_thin();
    let maybe_demand = if is_proving && self.maybe_probe_bytes.is_some() {
      None
    } else {
      maybe_video_demand.max(self.voice_steps.wanted_bps())
    };
    self.uplink.set_demand_bps(maybe_demand);
  }

  /// Installs the call's external sender and answers with a key package. Heard again, the SFU
  /// starts the group over (#1555): the session goes, with its keys and the changes held for it,
  /// and a fresh one (with a fresh signature key) answers.
  fn on_external_sender(&mut self, package: &[u8]) -> Result<(), CallEngineError> {
    let Some(call_id) = self.call_id() else {
      return Err(CallEngineError::Protocol("DAVE message before joined"));
    };
    // Joining with a new key package: what was verified for the group held before goes.
    self.keys_before_reconnect.clear();
    if self.dave()?.has_external_sender() {
      debug!("the SFU starts the DAVE group over");
      self.held_dave.clear();
      self.replace_dave(Some(DaveParticipant::new(
        DaveParticipantId::from_device(self.config.device_id),
        DaveCallId::from_call(call_id),
      )?));
    }
    let dave = self.dave()?;
    dave.set_external_sender(package)?;
    let key_package = dave.create_key_package()?;
    let dave_public_key = dave.signature_public_key().to_vec();
    let maybe_key_binding = match (self.maybe_authenticator.clone(), self.call_id()) {
      (Some(authenticator), Some(call_id)) if authenticator.signs_later() => {
        self.maybe_unsigned_key_package = Some(UnsignedKeyPackage {
          key_package,
          dave_public_key: dave_public_key.clone(),
        });
        self.event(CallEngineEvent::KeyBindingWanted {
          call_id,
          dave_public_key,
        });
        return Ok(());
      },
      (Some(authenticator), Some(call_id)) => {
        Some(Base64Bytes::new(authenticator.sign(call_id, &dave_public_key)?))
      },
      _ => None,
    };
    self.send_key_package(key_package, maybe_key_binding);
    Ok(())
  }

  /// Hands in the binding [`CallEngineEvent::KeyBindingWanted`] asked for: the key package that
  /// waits for it goes out. A binding of a key the current DAVE session doesn't have (the SFU
  /// started the group over meanwhile, which asked for another one) is dropped. A binding that
  /// couldn't be signed leaves this device out of the call's encryption, as when the SFU refuses it.
  pub fn key_binding_signed(&mut self, dave_public_key: &[u8], signed: Result<Vec<u8>, CallKeyError>) {
    let Some(waiting) = self
      .maybe_unsigned_key_package
      .take_if(|waiting| waiting.dave_public_key == dave_public_key)
    else {
      return;
    };
    match signed {
      Ok(binding) => self.send_key_package(waiting.key_package, Some(Base64Bytes::new(binding))),
      Err(error) => {
        warn!(%error, "this device's call key couldn't be bound to it");
        self.report_encryption_failure(KEY_BINDING_RETRY);
      },
    }
  }

  fn send_key_package(&mut self, key_package: Vec<u8>, maybe_key_binding: Option<Base64Bytes>) {
    self.signal(CallClientMessage::DaveKeyPackage {
      key_package: Base64Bytes::new(key_package),
      maybe_key_binding,
    });
    self.has_sent_key_package = true;
    info!("call join: DAVE key package sent");
    self.event(CallEngineEvent::JoinStep(JoinStep::KeyPackageSent));
  }

  /// Tells the UI once per DAVE session that this device can't get media keys.
  fn report_encryption_failure(&mut self, retry_after: Duration) {
    if self.has_reported_encryption_failure {
      return;
    }
    self.has_reported_encryption_failure = true;
    warn!(
      retry_after_secs = retry_after.as_secs(),
      "this device couldn't be added to the call's encryption"
    );
    self.event(CallEngineEvent::EncryptionFailed { retry_after });
  }

  /// The safety net behind [`CallEvent::DaveRefused`]: with others in the call, a key package that
  /// brings no secured media within [`ENCRYPTION_SETUP_TIMEOUT`] is a failure too. Alone in the
  /// call nobody can add this device, so nothing counts then.
  fn check_encryption_setup(&mut self, now: Instant) {
    let is_waiting = self.has_sent_key_package
      && !self.has_reported_encryption_failure
      && !self.is_compromised
      && !self.participants.is_empty()
      && !self.maybe_dave.as_ref().is_some_and(DaveParticipant::is_ready);
    if !is_waiting {
      self.maybe_securing_since = None;
      return;
    }
    let since = *self.maybe_securing_since.get_or_insert(now);
    if now.saturating_duration_since(since) >= ENCRYPTION_SETUP_TIMEOUT {
      self.report_encryption_failure(Duration::ZERO);
    }
  }

  /// A DAVE membership change: applied now, or held while the trusted roster is brought up to
  /// date (a device added to the conversation during the call).
  fn on_dave_change(&mut self, change: CallEvent) -> Result<(), CallEngineError> {
    if !self.held_dave.is_empty() || self.names_unknown_device(&change) {
      if self.held_dave.is_empty() {
        info!("call join: a DAVE change waits for the call's roster");
        self.event(CallEngineEvent::JoinStep(JoinStep::AwaitingRoster));
      }
      self.held_dave.push(change);
      return Ok(());
    }
    self.apply_dave_change(change)
  }

  /// Whether `change` brings bindings of a device outside the trusted roster, which a driver that
  /// refreshes the roster gets the chance to know first.
  fn names_unknown_device(&self, change: &CallEvent) -> bool {
    let (true, Some(roster)) = (self.refreshes_roster, &self.maybe_trusted_roster) else {
      return false;
    };
    let bindings = match change {
      CallEvent::DaveProposals { key_bindings, .. } | CallEvent::DaveWelcome { key_bindings, .. } => {
        key_bindings
      },
      _ => return false,
    };
    bindings
      .iter()
      .any(|binding| binding.device_id != self.config.device_id && !roster.contains(&binding.device_id))
  }

  /// The joiners of refused proposals: devices they bind that aren't members verified already.
  /// Several joiners in one round are all left out, so all are named.
  fn report_refused_joiners(&mut self, bindings: &[DaveKeyBinding]) {
    let refused: BTreeSet<DeviceId> = bindings
      .iter()
      .map(|binding| binding.device_id)
      .filter(|device| *device != self.config.device_id && !self.verified_keys.contains_key(device))
      .collect();
    for device in refused {
      self.event(CallEngineEvent::MemberRefused(device));
    }
  }

  fn apply_dave_change(&mut self, change: CallEvent) -> Result<(), CallEngineError> {
    match change {
      CallEvent::DaveProposals {
        epoch,
        proposals,
        expected_participants,
        key_bindings,
      } => {
        // A joiner whose binding doesn't verify (forged, another device's, replayed after it left)
        // is refused by not committing: nobody honest commits it, the SFU starts the group over
        // without it after its commit deadline and strikes it (#1555), and this member stays in
        // the call (#1753). Its proposals aren't queued, so nothing of them reaches this group.
        let joiner_keys = match self.verify_bindings(&key_bindings, BindingRole::Joiner) {
          Ok(keys) => keys,
          Err(error @ (CallEngineError::CallKey(_) | CallEngineError::RetiredKey(_))) => {
            warn!(%error, epoch, "not committing proposals whose joiner doesn't verify");
            self.report_refused_joiners(&key_bindings);
            return Ok(());
          },
          Err(error) => return Err(error),
        };
        self.on_proposals(epoch, proposals.as_slice(), &expected_participants, &joiner_keys)
      },
      CallEvent::DaveAnnounceCommit {
        commit,
        maybe_transition_id,
        ..
      } => {
        let before = self.dave()?.member_leaves();
        if !self.dave()?.process_commit(commit.as_slice())? {
          debug!("ignoring a DAVE commit without a group to apply it to");
          return Ok(());
        }
        self.verify_members_after_commit(&before)?;
        self.keep_member_keys_only()?;
        self.prepare_transition(maybe_transition_id)
      },
      CallEvent::DaveWelcome {
        welcome,
        key_bindings,
        maybe_transition_id,
      } => {
        // The welcome carries the bindings of everyone already in the group, signed when each of
        // them joined: a late joiner can't expect them to be fresh (e2ee.md §8).
        self.verify_bindings(&key_bindings, BindingRole::Member)?;
        let recognized = self.recognized_participants();
        self.dave()?.process_welcome(welcome.as_slice(), &recognized)?;
        self.verify_members()?;
        // A binding for a device that isn't in the group must not vouch for it later.
        self.keep_member_keys_only()?;
        info!(
          has_transition = maybe_transition_id.is_some(),
          "call join: DAVE welcome processed"
        );
        self.event(CallEngineEvent::JoinStep(JoinStep::WelcomeProcessed));
        self.prepare_transition(maybe_transition_id)
      },
      CallEvent::DaveExecuteTransition { transition_id } => self.execute_transition(transition_id),
      _ => Ok(()),
    }
  }

  /// Installs the new epoch's decryption keys. Without a transition id the encryption key
  /// switches too; with one, the SFU hears that this device is ready and executes the transition
  /// once every member is (DAVE opcodes 23 and 22).
  fn prepare_transition(
    &mut self,
    maybe_transition_id: Option<DaveTransitionId>,
  ) -> Result<(), CallEngineError> {
    self.dave()?.prepare_transition(maybe_transition_id)?;
    match maybe_transition_id {
      None => self.report_secured(),
      Some(transition_id) => {
        // A transition prepared while another waits keeps the earlier one's deadline: otherwise an
        // SFU that withholds executions and keeps forcing commits could keep this device on an
        // epoch key a removed member still holds. When it runs out, the newest one is executed.
        let maybe_deadline = self
          .maybe_pending_transition
          .and_then(|pending| pending.maybe_deadline);
        self.maybe_pending_transition = Some(PendingTransition {
          id: transition_id,
          maybe_deadline,
        });
        self.signal(CallClientMessage::DaveTransitionReady { transition_id });
      },
    }
    Ok(())
  }

  /// Switches the encryption key to the epoch prepared for `transition_id`. An unknown or
  /// already executed transition changes nothing.
  fn execute_transition(&mut self, transition_id: DaveTransitionId) -> Result<(), CallEngineError> {
    if self
      .maybe_pending_transition
      .is_some_and(|pending| pending.id == transition_id)
    {
      self.maybe_pending_transition = None;
    }
    if self.dave()?.execute_transition(transition_id)? {
      self.report_secured();
    }
    Ok(())
  }

  /// The participants a welcome may name: the trusted roster and this device, or without one the
  /// SFU's participants (said with [`CallEngineEvent::UntrustedRoster`], as for proposals).
  fn recognized_participants(&mut self) -> Vec<DaveParticipantId> {
    let devices: Vec<DeviceId> = match &self.maybe_trusted_roster {
      Some(roster) => roster.iter().copied().collect(),
      None => {
        self.event(CallEngineEvent::UntrustedRoster);
        self.participants.keys().copied().collect()
      },
    };
    devices
      .into_iter()
      .chain(std::iter::once(self.config.device_id))
      .map(DaveParticipantId::from_device)
      .collect()
  }

  /// After a lost connection: keeps the DAVE group for a resume unless a transition is under way
  /// (its keys may be half switched) or there is no group yet; then the rejoin starts over.
  fn keep_dave_for_resume(&mut self) {
    let is_resumable = self.maybe_pending_transition.is_none()
      && self
        .maybe_dave
        .as_ref()
        .is_some_and(|dave| dave.maybe_epoch().is_some());
    if is_resumable {
      self.resume = DaveResume::Held;
    } else {
      self.drop_held_dave();
    }
  }

  /// No group is carried across the loss: the rejoin joins the call's group with a new key
  /// package, and what was verified for the old one goes with it.
  fn drop_held_dave(&mut self) {
    self.resume = DaveResume::None;
    self.keys_before_reconnect.clear();
    self.replace_dave(None);
  }

  /// `joined` after a rejoin wasn't followed by `dave_resumed`: the held group is dropped. The
  /// external sender (the SFU starts over) is answered with a fresh session; anything else from
  /// an SFU that took the resume means it doesn't keep the group, so this connection is dropped
  /// and the device joins again without one.
  fn give_up_resume(&mut self, event: &CallEvent) {
    debug!("the SFU didn't resume the DAVE group held: joining it afresh");
    self.event(CallEngineEvent::DaveResumeFailed(DaveResumeFailure::NotResumed));
    let call_id = self.call_id();
    self.drop_held_dave();
    match (event, call_id) {
      (CallEvent::DaveExternalSender { .. }, Some(call_id)) => {
        match DaveParticipant::new(
          DaveParticipantId::from_device(self.config.device_id),
          DaveCallId::from_call(call_id),
        ) {
          Ok(dave) => self.replace_dave(Some(dave)),
          Err(error) => warn!(%error, "no DAVE session for the call"),
        }
      },
      _ => self.maybe_join_retry_after = Some(Duration::ZERO),
    }
  }

  /// The SFU says this device carries on in its DAVE group at `epoch` after a rejoin: the keys
  /// verified for its members before the loss are verified again against the group's leaves.
  fn on_dave_resumed(&mut self, epoch: DaveEpoch) -> Result<(), CallEngineError> {
    let held = self.maybe_dave.as_ref().and_then(DaveParticipant::maybe_epoch);
    if self.resume != DaveResume::AwaitingResumed || held != Some(epoch) {
      return Err(CallEngineError::Protocol(
        "resumed a DAVE group this device doesn't hold",
      ));
    }
    if let Some(device) = self.member_off_the_roster()? {
      // The SFU's participant list said the device is still here; the signed roster decides.
      warn!(%device, "a resumed DAVE group has a member off the call's roster: joining afresh");
      self.event(CallEngineEvent::DaveResumeFailed(
        DaveResumeFailure::MemberOffRoster,
      ));
      self.drop_held_dave();
      self.maybe_join_retry_after = Some(Duration::ZERO);
      return Ok(());
    }
    debug!(epoch = epoch.0, "carrying on in the DAVE group after the rejoin");
    self.resume = DaveResume::None;
    // Offers sent while away went nowhere: the direct path offers again (#127).
    self.is_direct_offer_due = true;
    let before = std::mem::take(&mut self.keys_before_reconnect);
    self.verified_keys.extend(before);
    self.verify_members()?;
    self.keep_member_keys_only()?;
    // Secured again: the app hears it, and own tracks start their receivers with keyframes.
    self.report_secured();
    Ok(())
  }

  /// A member of the group held that has no business in it any more: one the trusted roster (if
  /// any) doesn't have, or one that left the call while this device was away.
  fn member_off_the_roster(&mut self) -> Result<Option<DeviceId>, CallEngineError> {
    let maybe_roster = self.maybe_trusted_roster.clone();
    let own = DaveParticipantId::from_device(self.config.device_id);
    for (member, _) in self.dave()?.member_signature_keys() {
      if member == own {
        continue;
      }
      let device = member
        .to_device()
        .map_err(|_| CallEngineError::Protocol("member id"))?;
      // Without call key bindings nothing was verified to know who left by.
      let has_left = self.maybe_authenticator.is_some() && !self.keys_before_reconnect.contains_key(&device);
      let is_off_roster = maybe_roster
        .as_ref()
        .is_some_and(|roster| !roster.contains(&device));
      if is_off_roster || has_left {
        return Ok(Some(device));
      }
    }
    Ok(None)
  }

  /// A new DAVE session (or none while away): what the old one counted is kept for the call's
  /// stats, and a transition prepared in it is void.
  fn replace_dave(&mut self, maybe_dave: Option<DaveParticipant>) {
    self.dave_group += 1;
    if let Some(old) = std::mem::replace(&mut self.maybe_dave, maybe_dave) {
      self.earlier_dave_stats += old.frame_stats();
    }
    self.maybe_pending_transition = None;
    // What the old group still held of departed members is gone with it.
    self.departures.clear();
    self.has_sent_key_package = false;
    self.maybe_unsigned_key_package = None;
    self.maybe_securing_since = None;
    self.has_reported_encryption_failure = false;
    if self.maybe_dave.is_some() {
      self.announce_recording_if_needed();
    }
  }

  /// Verifies relayed call key bindings and remembers the bound keys; returns the keys these
  /// bindings vouch for. A key of a device that left the call is refused (e2ee.md §8).
  fn verify_bindings(
    &mut self,
    bindings: &[DaveKeyBinding],
    role: BindingRole,
  ) -> Result<HashMap<DeviceId, Vec<u8>>, CallEngineError> {
    let (Some(authenticator), Some(call_id)) = (self.maybe_authenticator.clone(), self.call_id()) else {
      return Ok(HashMap::new());
    };
    let mut keys = HashMap::new();
    for DaveKeyBinding { device_id, binding } in bindings {
      if *device_id == self.config.device_id {
        continue;
      }
      let key = authenticator.verify(call_id, *device_id, binding.as_slice(), role)?;
      if self.retired_keys.contains(*device_id, &key) {
        return Err(CallEngineError::RetiredKey(*device_id));
      }
      keys.insert(*device_id, key);
    }
    self
      .verified_keys
      .extend(keys.iter().map(|(device, key)| (*device, key.clone())));
    // Notices that waited for these devices' keys can be checked now.
    if !keys.is_empty() {
      self.recheck_recording_notices();
    }
    Ok(keys)
  }

  /// Forgets the keys of devices that aren't in the group (after a welcome or a commit), so only a
  /// joiner's own binding in a later proposal can vouch for adding it.
  fn keep_member_keys_only(&mut self) -> Result<(), CallEngineError> {
    if self.maybe_authenticator.is_none() {
      return Ok(());
    }
    let members: HashMap<DeviceId, Vec<u8>> = self
      .dave()?
      .member_signature_keys()
      .into_iter()
      .filter_map(|(member, key)| Some((member.to_device().ok()?, key)))
      .collect();
    self
      .verified_keys
      .retain(|device, _| members.contains_key(device));
    // A departure stays only while the device's leaf is still the one it left with: back with a
    // new leaf (a quick reconnect), it is a verified member again, not a leftover.
    self
      .departures
      .retain(|device, departure| members.get(device) == Some(&departure.key));
    Ok(())
  }

  /// Every other member's leaf key must be the key from its verified binding; otherwise media
  /// stops for this call (e2ee.md §8).
  fn verify_members(&mut self) -> Result<(), CallEngineError> {
    self.verify_members_after_commit(&HashSet::new())
  }

  /// [`Self::verify_members`] after a commit, which may leave behind a member that left the call
  /// meanwhile (#2563). Departures overlap: the SFU batches a second leave into the next commit,
  /// so the commit for the first one still has the second leaver, whose verified key this device
  /// retired when the SFU said it left. Such a leftover passes only if its whole leaf is the one
  /// it had in the group `before` the commit (same position, same keys: the commit didn't touch
  /// it, and the leaf was verified when it came in), its key is the one it left with, and this is
  /// the first commit since it left, within [`DEPARTED_MEMBER_REMOVAL_TIMEOUT`]. The grace is used
  /// up then: a later commit that still has it, or the deadline passing, stops media. Anything
  /// new, changed or never verified stops media at once.
  fn verify_members_after_commit(&mut self, before: &HashSet<DaveMemberLeaf>) -> Result<(), CallEngineError> {
    if self.maybe_authenticator.is_none() {
      self.report_unauthenticated_keys();
      return Ok(());
    }
    let own = DaveParticipantId::from_device(self.config.device_id);
    let members = self.dave()?.member_leaves();
    for leaf in members.iter().filter(|leaf| leaf.participant != own) {
      let device = leaf
        .participant
        .to_device()
        .map_err(|_| CallEngineError::Protocol("member id"))?;
      if self.verified_keys.get(&device) == Some(&leaf.signature_key) {
        continue;
      }
      if before.contains(leaf) && self.take_departure_grace(device, &leaf.signature_key) {
        debug!(%device, "a member that left is still in the group until the next commit");
        continue;
      }
      self.is_compromised = true;
      return Err(CallEngineError::UnverifiedMember(device));
    }
    Ok(())
  }

  /// Uses up the one commit a departed member's untouched leaf may stay for; `false` if it left
  /// with another key, a commit carried it already, or its deadline passed.
  fn take_departure_grace(&mut self, device: DeviceId, leaf_key: &[u8]) -> bool {
    let Some(departure) = self.departures.get_mut(&device) else {
      return false;
    };
    if departure.key != leaf_key || departure.grace != DepartureGrace::Open {
      return false;
    }
    departure.grace = DepartureGrace::Used;
    true
  }

  /// Members the pending commit would add must come with their own verified binding in these
  /// proposals (`joiner_keys`); otherwise don't commit.
  fn verify_pending_additions(
    &self,
    joiner_keys: &HashMap<DeviceId, Vec<u8>>,
  ) -> Result<(), CallEngineError> {
    if self.maybe_authenticator.is_none() {
      return Ok(());
    }
    let Some(dave) = &self.maybe_dave else {
      return Ok(());
    };
    for (member, leaf_key) in dave.pending_additions() {
      let device = member
        .to_device()
        .map_err(|_| CallEngineError::Protocol("member id"))?;
      if joiner_keys.get(&device) != Some(&leaf_key) {
        return Err(CallEngineError::UnverifiedMember(device));
      }
    }
    Ok(())
  }

  fn report_unauthenticated_keys(&mut self) {
    if !self.has_reported_unauthenticated_keys {
      self.has_reported_unauthenticated_keys = true;
      self.event(CallEngineEvent::UnauthenticatedKeys);
    }
  }

  /// After the other device's return (#127): the direct path is told the SFU again and offered
  /// again, at most once per [`DIRECT_REANNOUNCE_INTERVAL`]; a return sooner waits for it.
  fn reannounce_direct_path(&mut self, now: Instant) {
    let is_due = self
      .maybe_reannounced_at
      .is_none_or(|at| now.saturating_duration_since(at) >= DIRECT_REANNOUNCE_INTERVAL);
    if !self.is_reannounce_pending || !is_due {
      return;
    }
    self.is_reannounce_pending = false;
    self.maybe_reannounced_at = Some(now);
    self.announce_direct_path();
    self.is_direct_offer_due = true;
  }

  /// Tells the SFU what the direct path does, if it carries the media (a new slot starts without).
  fn announce_direct_path(&mut self) {
    if let Some(media) = self.maybe_direct_media {
      self.signal(CallClientMessage::DirectPath {
        is_active: true,
        media,
      });
    }
  }

  fn call_id(&self) -> Option<CallId> {
    match self.phase {
      Phase::Joined { call_id, .. } | Phase::Reconnecting { call_id } | Phase::Rejoining { call_id } => {
        Some(call_id)
      },
      Phase::Idle | Phase::Joining => None,
    }
  }

  fn on_proposals(
    &mut self,
    epoch: u64,
    proposals: &[u8],
    sfu_expected: &[DeviceId],
    joiner_keys: &HashMap<DeviceId, Vec<u8>>,
  ) -> Result<(), CallEngineError> {
    let expected: Vec<DaveParticipantId> = match &self.maybe_trusted_roster {
      Some(roster) => roster
        .iter()
        .chain(std::iter::once(&self.config.device_id))
        .map(|device| DaveParticipantId::from_device(*device))
        .collect(),
      None => {
        self.event(CallEngineEvent::UntrustedRoster);
        sfu_expected
          .iter()
          .map(|device| DaveParticipantId::from_device(*device))
          .collect()
      },
    };
    if let Some(commit) = self.dave()?.process_proposals(proposals, &expected)? {
      // The commit stays unsent if it would add a device with an unverified key.
      self.verify_pending_additions(joiner_keys)?;
      self.signal(CallClientMessage::DaveCommit {
        epoch,
        commit: Base64Bytes::new(commit.commit),
        maybe_welcome: commit.maybe_welcome.map(Base64Bytes::new),
      });
      if !self.is_secured_since_joined {
        info!(
          epoch,
          "call join: DAVE proposals committed before the first secured epoch"
        );
        self.event(CallEngineEvent::JoinStep(JoinStep::CommitSent));
      }
    }
    Ok(())
  }

  fn receive_datagram(
    &mut self,
    bytes: &[u8],
    source: DatagramSource,
    now: Instant,
  ) -> Result<(), CallEngineError> {
    let datagram = MediaDatagram::parse(bytes).map_err(|_| CallEngineError::Protocol("bad datagram"))?;
    if let Some(seq) = datagram.header.maybe_transport_seq {
      self.downlink_feedback.on_arrival(seq, now);
    }
    if self.is_compromised {
      return Ok(());
    }
    if self.remote_video.contains_key(&datagram.header.stream_id) {
      return self.receive_video(
        datagram.header.stream_id,
        datagram.header.layer,
        datagram.rtp,
        now,
      );
    }
    let Some(&(sender, origin)) = self.audio_streams.get(&datagram.header.stream_id) else {
      return Ok(());
    };
    if self.is_deafened || self.is_own_other_device(sender, origin) {
      return Ok(());
    }
    let packet = RtpPacket::parse(datagram.rtp).map_err(|_| CallEngineError::Protocol("bad RTP"))?;
    // A held group waits for the resume's checks; until then nothing it decrypts is played, but
    // the voice of the direct path's other device, verified in this very epoch (#127).
    let is_bridged = source == DatagramSource::Direct && self.is_direct_bridge_open(now);
    if self.resume != DaveResume::None && !is_bridged {
      return Ok(());
    }
    let opus = self.dave()?.decrypt_frame(
      DaveParticipantId::from_device(sender),
      MediaKind::Audio,
      packet.payload,
    )?;
    self.event(CallEngineEvent::AudioFrame {
      sender,
      origin,
      sequence_number: packet.header.sequence_number,
      opus,
    });
    Ok(())
  }

  /// The microphone of another device of this account: the user is in the room with it already,
  /// so playing it here would only echo the room back (#505).
  fn is_own_other_device(&self, sender: DeviceId, origin: AudioOrigin) -> bool {
    origin == AudioOrigin::Microphone
      && self
        .participants
        .get(&sender)
        .is_some_and(|participant| participant.user_id == self.config.user_id)
  }

  /// Drops a received track; one whose sender said its capture stalled takes the hint with it
  /// (#1805).
  fn forget_remote_video(&mut self, stream: StreamId) {
    let Some(track) = self.remote_video.remove(&stream) else {
      return;
    };
    if track.is_sender_capture_stalled() {
      self.event(CallEngineEvent::RemoteCaptureStalled {
        device: track.sender,
        kind: track.kind,
        is_stalled: false,
      });
    }
  }

  /// Reassembles and decrypts a received track's frames. Missing packets are asked for again
  /// where the SFU resends them (#1762); after a packet given up on or a frame that didn't
  /// decrypt, its deltas are dropped until the next keyframe, which is asked for.
  fn receive_video(
    &mut self,
    stream: StreamId,
    layer: SimulcastLayer,
    rtp: &[u8],
    now: Instant,
  ) -> Result<(), CallEngineError> {
    let packet = RtpPacket::parse(rtp).map_err(|_| CallEngineError::Protocol("bad RTP"))?;
    let Some(track) = self.remote_video.get_mut(&stream) else {
      return Ok(());
    };
    let reception = track
      .push(layer, &packet, now)
      .map_err(|_| CallEngineError::Protocol("bad video fragment"))?;
    if reception.is_late {
      track.count_late_arrival(rtp.len());
    } else {
      track.count_arrival(
        rtp.len(),
        packet.header.timestamp,
        now.saturating_duration_since(self.started_at),
      );
    }
    self.send_nack(stream, now);
    self.deliver_video(stream, reception.frames, now)
  }

  /// Periodic work of the received tracks: missing packets asked for again or given up on, and
  /// the frames that waited for them.
  fn on_video_timer(&mut self, now: Instant) {
    if self.is_compromised {
      return;
    }
    let streams: Vec<StreamId> = self.remote_video.keys().copied().collect();
    for stream in streams {
      let Some(track) = self.remote_video.get_mut(&stream) else {
        continue;
      };
      let frames = track.on_timer(now);
      self.send_nack(stream, now);
      if let Err(error) = self.deliver_video(stream, frames, now) {
        debug!(%error, stream_id = stream.0, "dropping video frame");
      }
    }
  }

  /// Asks the SFU for a received track's missing packets that are due.
  fn send_nack(&mut self, stream: StreamId, now: Instant) {
    let Some(request) = self
      .remote_video
      .get_mut(&stream)
      .and_then(|track| track.take_nack(now))
    else {
      return;
    };
    trace!(
      stream_id = stream.0,
      packets = request.sequence_numbers.len(),
      "asking for missing video packets"
    );
    let stream_id = MediaStreamId(stream.0);
    let layer = request.layer.value();
    if self.direct_nacks.len() >= MAX_WAITING_DIRECT_NACKS {
      self.direct_nacks.remove(0);
    }
    self.direct_nacks.push(DirectNack {
      stream_id,
      layer,
      sequence_numbers: request.sequence_numbers.clone(),
    });
    self.signal(CallClientMessage::Nack {
      stream_id,
      layer,
      sequence_numbers: request.sequence_numbers,
    });
  }

  /// Decrypts the frames whose turn came and hands them to the app's decoder; asks for a keyframe
  /// when the picture broke.
  fn deliver_video(
    &mut self,
    stream: StreamId,
    frames: Vec<ReleasedFrame>,
    now: Instant,
  ) -> Result<(), CallEngineError> {
    let Some(track) = self.remote_video.get_mut(&stream) else {
      return Ok(());
    };
    let needs_keyframe = track.take_loss();
    let (sender, maybe_layer) = (track.sender, track.layer());
    // #1733: each layer has its codec (a share's AV1 layers above an H.264 one).
    let codec = maybe_layer.map_or_else(|| track.codec.clone(), |layer| track.layer_codec(layer));
    if needs_keyframe {
      self.ask_for_keyframe(stream, now);
    }
    let Some(layer) = maybe_layer else {
      return Ok(());
    };
    if self.resume != DaveResume::None {
      return Ok(());
    }
    let mut result = Ok(());
    // After a frame that didn't decrypt, the deltas behind it can't be decoded either.
    let mut is_broken = false;
    for released in frames.into_iter().filter(|released| released.is_usable) {
      if is_broken && !released.frame.is_keyframe {
        if let Some(track) = self.remote_video.get_mut(&stream) {
          track.count_frame(false);
        }
        continue;
      }
      match self.decrypt_video(stream, sender, codec.clone(), layer, released, now) {
        Ok(()) => is_broken = false,
        Err(error) => {
          is_broken = true;
          result = Err(error);
        },
      }
    }
    result
  }

  /// Decrypts one complete frame of a received track for [`CallEngineEvent::VideoFrame`].
  fn decrypt_video(
    &mut self,
    stream: StreamId,
    sender: DeviceId,
    codec: VideoCodec,
    layer: SimulcastLayer,
    released: ReleasedFrame,
    now: Instant,
  ) -> Result<(), CallEngineError> {
    let complete = released.frame;
    let decrypted = self.dave()?.decrypt_frame(
      DaveParticipantId::from_device(sender),
      MediaKind::Video,
      &complete.data,
    );
    let is_decrypted = decrypted.is_ok();
    let mut maybe_capture_change = None;
    if let Some(track) = self.remote_video.get_mut(&stream) {
      track.count_frame(is_decrypted);
      if is_decrypted {
        track.note_used(now);
        // #1805: only a frame that decrypted and went in order speaks for the sender's capture;
        // the event goes once per change, so at most at the frame rate.
        if track.note_sender_capture(complete.is_capture_stalled) {
          maybe_capture_change = Some(CallEngineEvent::RemoteCaptureStalled {
            device: track.sender,
            kind: track.kind.clone(),
            is_stalled: complete.is_capture_stalled,
          });
        }
      } else {
        track.wait_for_keyframe();
      }
    }
    if let Some(event) = maybe_capture_change {
      self.event(event);
    }
    let data = match decrypted {
      // DAVE sends AV1 without its temporal delimiters and last OBU sizes (#565).
      Ok(data) if codec == VideoCodec::Av1 => crate::video::av1_temporal_unit(&data),
      Ok(data) => data,
      Err(error) => {
        self.ask_for_keyframe(stream, now);
        return Err(error.into());
      },
    };
    self.event(CallEngineEvent::VideoFrame(ReceivedVideoFrame {
      sender,
      stream_id: MediaStreamId(stream.0),
      codec,
      layer,
      timestamp: released.timestamp,
      is_keyframe: complete.is_keyframe,
      data,
      arrived_at: now,
    }));
    Ok(())
  }

  /// Counts an own picture that was meant to go out but didn't (stats).
  fn count_dropped_video(&mut self, stream: StreamId) {
    if let Some(track) = self.own_video.get_mut(&stream) {
      track.count_dropped();
    }
  }

  /// The SFU keeps forwarded video packets for `maybe_window_ms` (`joined`, #1762): missing ones
  /// are asked for and waited for within it, and own ones are kept as long for the SFU to ask for
  /// (#2189). `None` (an older SFU) or zero: a gap is a loss at once, as before.
  fn set_retransmit_window(&mut self, maybe_window_ms: Option<u32>) {
    let maybe_window = maybe_window_ms
      .filter(|window_ms| *window_ms > 0)
      .map(|window_ms| Duration::from_millis(u64::from(window_ms)));
    self.maybe_nack = maybe_window.map(NackConfig::for_window);
    self.maybe_retransmit = maybe_window.map(|window| RetransmitConfig {
      window,
      ..RetransmitConfig::default()
    });
    for track in self.remote_video.values_mut() {
      track.set_nack(self.maybe_nack);
    }
  }

  /// Sends the packets of an own track the SFU names once more, as they went out (#2189): those
  /// still kept, as far as the uplink's budget for resent packets goes. Numbers beyond
  /// [`MAX_NACK_SEQUENCE_NUMBERS`] are ignored; a request for a track no longer published is no
  /// error (it crossed the unpublish).
  fn resend_own_video(&mut self, stream: StreamId, layer: u8, sequence_numbers: &[u16], now: Instant) {
    // While the video waits for the voice, resent video would take the room the voice is short of
    // (#1889): what was lost on a collapsed uplink kept the voice silent for seconds after the
    // camera had stopped. The video comes back with a keyframe anyway.
    if self.is_video_held_for_voice {
      return;
    }
    let (Some(config), Some(track)) = (self.maybe_retransmit, self.own_video.get(&stream)) else {
      return;
    };
    let Ok(simulcast_layer) = SimulcastLayer::new(layer) else {
      return;
    };
    let estimate_bps = self.uplink.estimate_bps();
    let mut packets = Vec::new();
    for &sequence_number in sequence_numbers.iter().take(MAX_NACK_SEQUENCE_NUMBERS) {
      let Some(packet) = track.sent_packet(layer, sequence_number, now, config.window) else {
        continue;
      };
      if !self
        .retransmit_budget
        .try_spend(packet.len(), estimate_bps, now, &config)
      {
        break;
      }
      packets.push(packet.to_vec());
    }
    if !packets.is_empty() {
      debug!(
        stream_id = stream.0,
        layer,
        packets = packets.len(),
        "resending video packets the SFU missed"
      );
    }
    for packet in packets {
      self.uplink_pacer.push(stream, simulcast_layer, packet, now);
    }
    self.send_paced_video(now);
  }

  /// Asks the SFU for a keyframe of a received track, at most once per
  /// [`KEYFRAME_REQUEST_INTERVAL`].
  fn ask_for_keyframe(&mut self, stream: StreamId, now: Instant) {
    let Some(track) = self.remote_video.get_mut(&stream) else {
      return;
    };
    if !track.is_keyframe_request_due(now, KEYFRAME_REQUEST_INTERVAL) {
      return;
    }
    debug!(stream_id = stream.0, "asking for a keyframe");
    let stream_id = MediaStreamId(stream.0);
    self.signal(CallClientMessage::RequestKeyframe { stream_id });
    // At most one per track: the asks are rate-limited above, and the driver takes them often.
    if !self.direct_keyframe_asks.contains(&stream_id) {
      self.direct_keyframe_asks.push(stream_id);
    }
  }

  fn add_video_track(&mut self, track: VideoTrack) {
    if track.device_id == self.config.device_id {
      self.on_own_track_published(track);
      return;
    }
    let stream = StreamId(track.stream_id.0);
    // The sender's track goes on with other layers (#2417): the subscription and the picture
    // shown stay; reception starts over at the new layers' keyframes.
    if let Some(known) = self
      .remote_video
      .get_mut(&stream)
      .filter(|known| known.sender == track.device_id && known.kind == track.kind)
    {
      if known.layers != track.layers {
        known.replace_layers(&track.layers);
        self.event(CallEngineEvent::VideoTrackChanged(track));
      }
      return;
    }
    self.remote_video.insert(
      StreamId(track.stream_id.0),
      IncomingVideo::new(&track, self.maybe_nack),
    );
    self.event(CallEngineEvent::VideoPublished(track));
  }

  /// The SFU announced a track of this device. One that answers a publication still wanted is
  /// sent from now on; one that answers a withdrawn publication, or none at all, has no sender and
  /// is unpublished at once, rather than staying a black tile with the camera shown on for the
  /// others (#929). A track known already (kept over a rejoin) stays as it is.
  fn on_own_track_published(&mut self, track: VideoTrack) {
    let stream = StreamId(track.stream_id.0);
    if self.own_tracks.contains_key(&stream) {
      // A known track answers only a replacement of itself (#2417); else it was kept over a
      // rejoin.
      if let Some(pending) = self.take_replacement_of(&track) {
        self.on_replaced(pending, track);
      }
      return;
    }
    let maybe_pending = self.take_answered_publication(&track);
    // An SFU that didn't take the new layers in place (the old track ended meanwhile, or an SFU
    // from before #2417) published a new track: the old one ends, and later replacements of it
    // go on from the new one.
    if let Some(replaced) = maybe_pending.as_ref().and_then(|pending| pending.maybe_replaces) {
      for later in &mut self.pending_publications {
        if later.maybe_replaces == Some(replaced) {
          later.maybe_replaces = Some(stream);
        }
      }
      self.unpublish_video(MediaStreamId(replaced.0));
    }
    match maybe_pending {
      Some(pending) if !pending.is_withdrawn => {
        if pending.adaptation != Adaptation::Whole {
          let stream = StreamId(track.stream_id.0);
          self.adaptive_tracks.insert(stream, pending.adaptation);
          // Drivers start with the layers' own bitrates.
          let own: Vec<(u8, u32)> = track
            .layers
            .iter()
            .map(|info| (info.layer, info.max_bitrate_bps))
            .collect();
          self.bitrates_announced.insert(stream, own);
        }
        let asked: Vec<u8> = pending.layers.iter().map(|info| info.layer).collect();
        self.add_own_track(pending.id, track, asked);
      },
      maybe_withdrawn => {
        debug!(
          stream_id = track.stream_id.0,
          kind = ?track.kind,
          is_withdrawn = maybe_withdrawn.is_some(),
          "own video track without a sender; unpublishing it"
        );
        self.signal(CallClientMessage::UnpublishVideo {
          stream_id: track.stream_id,
        });
      },
    }
  }

  /// Takes the pending replacement (#2417) that the known own track `track` answers: the one whose
  /// id the SFU echoed, of the same stream.
  fn take_replacement_of(&mut self, track: &VideoTrack) -> Option<PendingPublication> {
    let stream = StreamId(track.stream_id.0);
    let position = self.pending_publications.iter().position(|pending| {
      pending.maybe_replaces == Some(stream) && track.maybe_publication_id == Some(pending.id)
    })?;
    self.pending_publications.remove(position)
  }

  /// The SFU took the new layers of `pending` in place for the own track `track` (#2417): frames go
  /// out under the new publication on the same stream. The uplink is measured afresh as for a new
  /// track (`add_own_track`): its voice steps and video holds start over too. Keeping them was
  /// measured to hold a share's video for its voice 6 to 11 s after an uplink dip (5 s at most
  /// with the reset, #2417), as the voice's recovery after a collapse is slow. A replacement
  /// stopped before its answer ends the track, unless a later one goes on from it.
  fn on_replaced(&mut self, pending: PendingPublication, mut track: VideoTrack) {
    let stream = StreamId(track.stream_id.0);
    if pending.is_withdrawn {
      let is_replaced_again = self
        .pending_publications
        .iter()
        .any(|later| later.maybe_replaces == Some(stream));
      if !is_replaced_again {
        self.unpublish_video(track.stream_id);
      }
      return;
    }
    track.maybe_publication_id = Some(pending.id);
    if let Some(outgoing) = self.own_video.get_mut(&stream) {
      outgoing.replace_layers(&track.layers);
    }
    let own_layers: Vec<u8> = track.layers.iter().map(|info| info.layer).collect();
    let asked: Vec<u8> = pending.layers.iter().map(|info| info.layer).collect();
    // As for a new track (`add_own_track`): every layer is sent until told otherwise.
    self.sfu_layers.remove(&stream);
    self.sfu_bound_layers.remove(&stream);
    self.encoder_top_layers.remove(&stream);
    self.sent_layers.insert(
      stream,
      if asked.len() > own_layers.len() {
        asked
      } else {
        own_layers.clone()
      },
    );
    self.uplink_announced.insert(stream, own_layers.clone());
    if pending.adaptation == Adaptation::Whole {
      self.adaptive_tracks.remove(&stream);
      self.bitrates_announced.remove(&stream);
    } else {
      self.adaptive_tracks.insert(stream, pending.adaptation);
      let own: Vec<(u8, u32)> = track
        .layers
        .iter()
        .map(|info| (info.layer, info.max_bitrate_bps))
        .collect();
      self.bitrates_announced.insert(stream, own);
    }
    self.own_tracks.insert(stream, track.clone());
    self.update_uplink_demand();
    let stream_id = track.stream_id;
    self.event(CallEngineEvent::VideoPublished(track));
    self.request_own_keyframes(stream_id, &own_layers);
  }

  /// Takes the pending publication an announced own track answers: the one whose id the SFU
  /// echoed (of the same kind), or, from an SFU that echoes none, the oldest one of its kind, as
  /// such an SFU answers requests in the order they came.
  fn take_answered_publication(&mut self, track: &VideoTrack) -> Option<PendingPublication> {
    let position = self.pending_publications.iter().position(|pending| {
      pending.kind == track.kind
        && track
          .maybe_publication_id
          .is_none_or(|publication| publication == pending.id)
    })?;
    self.pending_publications.remove(position)
  }

  /// An own track the SFU confirmed for the driver's `publication`: frames go out on it. `asked`
  /// are the layers the driver encodes; those the SFU didn't take (#978: more than it takes)
  /// are paused at once.
  fn add_own_track(&mut self, publication: VideoPublicationId, mut track: VideoTrack, asked: Vec<u8>) {
    let stream = StreamId(track.stream_id.0);
    // Drivers find their track by it, also with an SFU that doesn't echo it.
    track.maybe_publication_id = Some(publication);
    self.own_video.insert(
      stream,
      OutgoingVideo::new(track.kind.clone(), track.codec.clone()).with_layers(&track.layers),
    );
    // Drivers start with every layer, and the SFU takes every layer as carried. A track without
    // layer list isn't limited.
    let own_layers: Vec<u8> = track.layers.iter().map(|info| info.layer).collect();
    if !own_layers.is_empty() {
      // Layers the driver encodes beyond the track's are announced as paused below.
      let encoded = if asked.len() > own_layers.len() {
        asked
      } else {
        own_layers.clone()
      };
      self.sent_layers.insert(stream, encoded);
      self.uplink_announced.insert(stream, own_layers.clone());
    }
    self.own_tracks.insert(stream, track.clone());
    self.update_uplink_demand();
    self.measure_uplink_afresh();
    let stream_id = track.stream_id;
    self.event(CallEngineEvent::VideoPublished(track));
    // The driver dropped the pictures encoded before this confirmation, the first keyframe
    // among them: receivers would see nothing until the next one (issue #683).
    self.request_own_keyframes(stream_id, &own_layers);
  }

  /// A new own track sends far more than the call did so far: the uplink is measured afresh, as
  /// at the start of the call, and nothing is held back until the estimator cuts the rate with the
  /// track sending. A call that had sent only sound left an estimate behind that one lossy moment
  /// had cut below every camera layer: the camera started with all of them held back, nothing was
  /// sent, the others saw black and the camera was turned off ("none could be encoded"); only a
  /// rejoin, with a fresh estimate, helped (#935).
  fn measure_uplink_afresh(&mut self) {
    self.uplink.measure_afresh();
    self.uplink_layers.measure_afresh(self.uplink.estimate_bps());
    self.uplink_voice.forget();
    // The voice starts over as well (#1893): it measures the uplink with the rest. Not on an
    // uplink the join's probe showed thin: the camera published after it took the voice back
    // to its thin step next to the camera, and the first turn was lost.
    if !self.is_uplink_measured_thin
      && let Some(encoding) = self.voice_steps.start_afresh()
    {
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    // Tracks that were held back come back as well, with keyframes.
    self.announce_layers(true);
    self.announce_uplink_layers();
  }

  /// Asks the SFU for a publication and waits for its answer. Only while in the call: a
  /// publication asked for before the SFU's `joined` goes out with it, within the layers the SFU
  /// takes (#978), and one asked for while away goes out on the rejoin. Layers beyond what the
  /// SFU takes are left out, the top ones: their numbers stay those the driver encodes.
  fn request_publication(&mut self, pending: PendingPublication) {
    if self.is_in_call() {
      let limit = usize::from(self.simulcast_layer_limit());
      if pending.layers.len() > limit {
        debug!(
          layers = pending.layers.len(),
          limit, "the SFU takes fewer layers than the track has; the top ones are left out"
        );
      }
      self.signal(CallClientMessage::PublishVideo {
        kind: pending.kind.clone(),
        codec: pending.codec.clone(),
        layers: pending.layers.iter().take(limit).cloned().collect(),
        maybe_publication_id: Some(pending.id),
        maybe_replaces: pending.maybe_replaces.map(|stream| MediaStreamId(stream.0)),
      });
    }
    self.pending_publications.push_back(pending);
  }

  /// The stream of the confirmed own track published under `publication`.
  fn own_stream_of(&self, publication: VideoPublicationId) -> Option<StreamId> {
    self
      .own_tracks
      .iter()
      .find(|(_, track)| track.maybe_publication_id == Some(publication))
      .map(|(stream, _)| *stream)
  }

  /// Asks the driver for a keyframe on each of `layers` of the own track `stream_id` (every
  /// layer when the track has no layer list).
  fn request_own_keyframes(&mut self, stream_id: MediaStreamId, layers: &[u8]) {
    let layers = if layers.is_empty() { &[0][..] } else { layers };
    for layer in layers {
      self.event(CallEngineEvent::KeyframeRequested {
        stream_id,
        layer: *layer,
      });
    }
  }

  /// Encrypts one audio frame and sends it on `stream`. Dropped before DAVE is ready (there is no
  /// unencrypted fallback, ARCHITECTURE.md §6.2). Both of a device's audio streams share its DAVE
  /// audio encryptor, so their nonces never repeat.
  fn send_audio_frame(&mut self, stream: StreamId, copy: AudioCopy, frame: &EncodedAudioFrame, now: Instant) {
    if self.is_compromised {
      return;
    }
    let Some(dave) = self.media_dave() else {
      return;
    };
    let encrypted = match dave.encrypt_frame(MediaKind::Audio, FrameCodec::Opus, &frame.opus) {
      Ok(encrypted) => encrypted.into_owned(),
      Err(error) => {
        warn!(%error, "audio frame not encrypted, dropped");
        return;
      },
    };
    let Some(rtp) = self.audio_rtp(stream, copy, frame, &encrypted) else {
      return;
    };
    let layer = if copy == AudioCopy::ThinVoice {
      SimulcastLayer::THIN_VOICE
    } else {
      SimulcastLayer::BASE
    };
    let seq = self.send_media(stream, layer, &rtp, now);
    // The thin copy tells nothing the voice doesn't: the voice guard watches the voice.
    if copy == AudioCopy::ThinVoice {
      return;
    }
    // Voice that goes out along with a probe's padding is lost or held up by the padding when the
    // link doesn't carry the probed rate: the probe's own outcome lowers the estimate then, and
    // holding the video for it as well kept a camera on a limited link from ever settling.
    let is_along_padding = self
      .maybe_padding_sent_at
      .is_some_and(|sent_at| now.saturating_duration_since(sent_at) < PADDING_SHADOW);
    if !is_along_padding {
      self.uplink_voice.on_send(seq, now);
    }
  }

  /// The own voice while the SFU connection is re-established (#127): encrypted in the DAVE group
  /// held across the loss, on the slot's audio stream, and sent on the direct path alone. The SFU
  /// gets none of it: the held group's members are checked again only when it is resumed, and the
  /// other device of the pair was verified in this very epoch.
  fn send_bridged_audio(&mut self, frame: &EncodedAudioFrame, now: Instant) {
    let Some(stream) = self.maybe_held_audio_stream else {
      return;
    };
    if !self.is_direct_bridge_open(now) {
      return;
    }
    let Some(dave) = self.maybe_dave.as_mut() else {
      return;
    };
    let encrypted = match dave.encrypt_frame(MediaKind::Audio, FrameCodec::Opus, &frame.opus) {
      Ok(encrypted) => encrypted.into_owned(),
      Err(error) => {
        warn!(%error, "audio frame not encrypted, dropped");
        return;
      },
    };
    let Some(rtp) = self.audio_rtp(stream, AudioCopy::Voice, frame, &encrypted) else {
      return;
    };
    let datagram = MediaDatagram {
      header: DatagramHeader {
        stream_id: stream,
        layer: SimulcastLayer::BASE,
        maybe_transport_seq: None,
      },
      rtp: &rtp,
    };
    match datagram.to_bytes(MAX_DATAGRAM_BYTES) {
      Ok(bytes) => self.outputs.push_back(EngineOutput::DirectAudio(bytes)),
      Err(error) => warn!(%error, "direct audio datagram too large"),
    }
  }

  /// One RTP packet of an own audio copy around its encrypted frame; the copy's numbering moves on.
  fn audio_rtp(
    &mut self,
    stream: StreamId,
    copy: AudioCopy,
    frame: &EncodedAudioFrame,
    encrypted: &[u8],
  ) -> Option<Vec<u8>> {
    let rtp_state = match copy {
      AudioCopy::Voice => &mut self.microphone_rtp,
      AudioCopy::ThinVoice => &mut self.thin_voice_rtp,
      AudioCopy::Screen => &mut self.screen_rtp,
    };
    let mut header = RtpHeader::new(
      PayloadType::OPUS,
      rtp_state.sequence,
      rtp_state.timestamp,
      Ssrc(stream.0),
    );
    header.set_audio_level(frame.level);
    // The next packet starts where this one ends: 20 ms, or 40 or 60 ms on a thin uplink (#1893).
    let ticks = opus_packet_samples(&frame.opus)
      .and_then(|samples| u32::try_from(samples).ok())
      .unwrap_or(OPUS_FRAME_TICKS);
    rtp_state.advance(ticks);
    (RtpPacket {
      header,
      payload: encrypted,
    })
    .to_bytes()
    .ok()
  }

  /// Another device's screen share replaced ours on `takeover.stream_id`: the track and its sound
  /// stop here without asking the SFU, which ended both already. Returns whether it was ours; an
  /// older share of this device (one it published anew meanwhile, or stopped) changes nothing.
  fn on_screen_share_taken_over(&mut self, takeover: ScreenShareTakeover) -> bool {
    let stream = StreamId(takeover.stream_id.0);
    let is_own_screen = self
      .own_tracks
      .get(&stream)
      .is_some_and(|track| track.kind == VideoTrackKind::Screen);
    if !is_own_screen {
      debug!(
        stream_id = stream.0,
        "takeover of a share that isn't ours (any more)"
      );
      return false;
    }
    self.forget_own_track(stream);
    // Replacements of it still waiting for their answer (#2417) end with it (#2447): the SFU
    // publishes none of them, and none is asked for again on a rejoin.
    self
      .pending_publications
      .retain(|pending| pending.maybe_replaces != Some(stream));
    // Its sound went with it at the SFU; an answer to a request still on its way is withdrawn
    // when it comes (`on_screen_audio_published`).
    self.screen_audio = ScreenAudioState::Off;
    self.event(CallEngineEvent::ScreenShareTakenOver(takeover));
    true
  }

  /// The SFU announced screen sound; ours starts sending (or is withdrawn if no longer wanted).
  fn on_screen_audio_published(&mut self, track: ScreenAudioTrack) {
    let stream = StreamId(track.stream_id.0);
    if track.device_id == self.config.device_id {
      if self.screen_audio == ScreenAudioState::Requested {
        self.screen_audio = ScreenAudioState::Publishing(stream);
        self.event(CallEngineEvent::ScreenAudioChanged {
          device_id: track.device_id,
          is_shared: true,
        });
      } else {
        self.signal(CallClientMessage::UnpublishScreenAudio {
          stream_id: track.stream_id,
        });
      }
      return;
    }
    // The SFU's word is checked where it can be: a stream id already in use (someone's
    // microphone) or a device that isn't in the call, or a second screen sound of one device,
    // would let it relabel or cut off audio.
    let is_taken = self.audio_streams.contains_key(&stream) || self.remote_video.contains_key(&stream);
    let has_screen_audio = self
      .audio_streams
      .values()
      .any(|(owner, origin)| *owner == track.device_id && *origin == AudioOrigin::Screen);
    if is_taken || has_screen_audio || !self.participants.contains_key(&track.device_id) {
      tracing::warn!(
        stream_id = stream.0,
        "ignored an inconsistent screen sound announcement"
      );
      return;
    }
    self
      .audio_streams
      .insert(stream, (track.device_id, AudioOrigin::Screen));
    self.event(CallEngineEvent::ScreenAudioChanged {
      device_id: track.device_id,
      is_shared: true,
    });
  }

  fn on_screen_audio_unpublished(&mut self, stream_id: MediaStreamId) {
    let stream = StreamId(stream_id.0);
    let maybe_device = if self.screen_audio == ScreenAudioState::Publishing(stream) {
      self.screen_audio = ScreenAudioState::Off;
      Some(self.config.device_id)
    } else {
      self.audio_streams.remove(&stream).map(|(device_id, _)| device_id)
    };
    if let Some(device_id) = maybe_device {
      self.event(CallEngineEvent::ScreenAudioChanged {
        device_id,
        is_shared: false,
      });
    }
  }

  /// Wraps one RTP packet of an own track for the direct path alone (#127): no transport sequence
  /// number, since the SFU never sees it.
  fn send_direct_media(&mut self, stream: StreamId, layer: SimulcastLayer, rtp: &[u8]) {
    let datagram = MediaDatagram {
      header: DatagramHeader {
        stream_id: stream,
        layer,
        maybe_transport_seq: None,
      },
      rtp,
    };
    match datagram.to_bytes(MAX_DATAGRAM_BYTES) {
      Ok(bytes) => self.outputs.push_back(EngineOutput::DirectDatagram(bytes)),
      Err(error) => warn!(%error, "direct media datagram too large"),
    }
  }

  /// Wraps one RTP packet in a datagram with a transport sequence number for uplink estimation;
  /// returns that number.
  fn send_media(
    &mut self,
    stream: StreamId,
    layer: SimulcastLayer,
    rtp: &[u8],
    now: Instant,
  ) -> TransportSeq {
    let datagram_len = rtp.len() + crate::datagram::DATAGRAM_HEADER_BYTES + 2;
    let transport_seq = self.uplink.on_send(datagram_len, now);
    let datagram = MediaDatagram {
      header: DatagramHeader {
        stream_id: stream,
        layer,
        maybe_transport_seq: Some(transport_seq),
      },
      rtp,
    };
    match datagram.to_bytes(MAX_DATAGRAM_BYTES) {
      Ok(bytes) => self.outputs.push_back(EngineOutput::Datagram(bytes)),
      Err(error) => warn!(%error, "media datagram too large"),
    }
    transport_seq
  }

  fn add_participant(&mut self, participant: CallParticipant) {
    self.audio_streams.insert(
      StreamId(participant.audio_stream_id.0),
      (participant.device_id, AudioOrigin::Microphone),
    );
    self.participants.insert(participant.device_id, participant);
    if self
      .recording_notices
      .mark_present(participant.device_id, participant.user_id)
    {
      self.report_recorders();
    }
    // A late joiner is asked: until it answers, the own recording leaves it out (#2115).
    self.update_own_consent();
  }

  fn report_secured(&mut self) {
    let Some(dave) = &self.maybe_dave else {
      return;
    };
    if let (Some(epoch), Some(code)) = (dave.maybe_epoch(), dave.maybe_privacy_code()) {
      let event = CallEngineEvent::Secured {
        epoch: epoch.0,
        privacy_code: code.to_owned(),
      };
      if !self.is_secured_since_joined {
        self.is_secured_since_joined = true;
        info!(epoch = epoch.0, "call join: media secured");
      }
      self.event(event);
      // The group changed: notices that waited for their sender's key can be checked now.
      self.recheck_recording_notices();
      // Signals sealed for this epoch that came before its key (#2324), and devices that joined
      // see a raised hand.
      for (from, sealed) in self.signals.take_pending() {
        self.receive_signal(from, sealed);
      }
      if self.signals.is_hand_raised() {
        self.announce_hand();
      }
      // Pictures before this were dropped (nothing leaves unencrypted), and receivers that just
      // got the new epoch's keys start with a keyframe.
      let own: Vec<(MediaStreamId, Vec<u8>)> = self
        .own_tracks
        .values()
        .map(|track| {
          (
            track.stream_id,
            track.layers.iter().map(|info| info.layer).collect(),
          )
        })
        .collect();
      for (stream_id, layers) in own {
        self.request_own_keyframes(stream_id, &layers);
      }
    }
  }

  /// The DAVE session media is encrypted with: ready, and not a group held across a lost
  /// connection that the SFU hasn't resumed yet.
  fn media_dave(&mut self) -> Option<&mut DaveParticipant> {
    if self.resume != DaveResume::None {
      return None;
    }
    self.maybe_dave.as_mut().filter(|dave| dave.is_ready())
  }

  fn dave(&mut self) -> Result<&mut DaveParticipant, CallEngineError> {
    self
      .maybe_dave
      .as_mut()
      .ok_or(CallEngineError::Protocol("DAVE message before joined"))
  }

  fn signal(&mut self, message: CallClientMessage) {
    self.outputs.push_back(EngineOutput::Signal(message));
  }

  fn event(&mut self, event: CallEngineEvent) {
    self.outputs.push_back(EngineOutput::Event(event));
  }
}

impl OwnPublication {
  /// A publication just asked for: no stream yet.
  pub fn new(id: VideoPublicationId) -> Self {
    Self {
      id,
      maybe_stream_id: None,
    }
  }

  /// Follows one of the engine's events: the confirmation of this publication brings its stream,
  /// and the stream's end (the SFU dropped it) takes it away again. Returns whether the event
  /// brought the stream (receivers then start with a keyframe).
  pub fn follow(&mut self, own_device: DeviceId, event: &CallEngineEvent) -> bool {
    match event {
      CallEngineEvent::VideoPublished(track)
        if track.device_id == own_device && track.maybe_publication_id == Some(self.id) =>
      {
        self.maybe_stream_id = Some(track.stream_id);
        true
      },
      CallEngineEvent::VideoUnpublished(stream_id) if self.maybe_stream_id == Some(*stream_id) => {
        self.maybe_stream_id = None;
        false
      },
      _ => false,
    }
  }
}

impl AudioRtpState {
  fn new() -> Self {
    Self {
      sequence: SequenceNumber(0),
      timestamp: RtpTimestamp(0),
    }
  }

  /// Moves on by one packet of `ticks` 48 kHz samples.
  fn advance(&mut self, ticks: u32) {
    self.sequence = self.sequence.next();
    self.timestamp = RtpTimestamp(self.timestamp.0.wrapping_add(ticks));
  }
}

/// The own tracks as the uplink allocation sees them.
fn own_track_views<'a>(
  own_tracks: &'a HashMap<StreamId, VideoTrack>,
  adaptive_tracks: &HashMap<StreamId, Adaptation>,
) -> Vec<OwnTrack<'a>> {
  own_tracks
    .iter()
    .map(|(stream, track)| OwnTrack {
      stream: *stream,
      kind: &track.kind,
      layers: &track.layers,
      adaptation: adaptive_tracks.get(stream).copied().unwrap_or(Adaptation::Whole),
    })
    .collect()
}

/// What a probe showed of a link, for the stats.
#[cfg(feature = "call-view")]
fn probe_stats(measurement: LinkMeasurement) -> teamcraft_client_api::video_stats::LinkProbeStats {
  teamcraft_client_api::video_stats::LinkProbeStats {
    capacity_bps: measurement.capacity_bps,
    loss_percent: measurement.loss_percent,
  }
}

/// Measured loss as a whole percentage.
fn loss_percent(ratio: f64) -> u8 {
  // Invariant: clamped to 0..=100 first, so the cast is lossless.
  (ratio * 100.0).round().clamp(0.0, 100.0) as u8
}

/// DAVE's codec for a video codec (it leaves codec headers such as AV1 OBU headers readable).
fn frame_codec(codec: &VideoCodec) -> FrameCodec {
  match codec {
    VideoCodec::Av1 => FrameCodec::Av1,
    VideoCodec::Vp9 => FrameCodec::Vp9,
    VideoCodec::H264 => FrameCodec::H264,
    // Unknown codecs are never negotiated (choose_video_codec skips them); encrypt the whole frame.
    VideoCodec::Unknown(_) => FrameCodec::Vp9,
  }
}

/// Wall-clock milliseconds: where the numbering of an app that restarted mid-call goes on.
fn wall_clock_ms() -> u64 {
  web_time::SystemTime::now()
    .duration_since(web_time::UNIX_EPOCH)
    .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
pub(crate) mod tests;
