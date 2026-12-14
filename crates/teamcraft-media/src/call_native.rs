//! Native driver for [`CallEngine`]: WebTransport to the SFU (wtransport), audio devices or test
//! signals, Opus, jitter buffers and mixing, on a tokio runtime.
//!
//! The desktop app and the headless `teamcraft-call` client use it. Device streams (cpal) are not
//! `Send` everywhere, so they live on a dedicated audio thread that exchanges samples with the call
//! task over channels.
//!
//! Network changes (ARCHITECTURE.md §6.5): mobile apps report them with
//! [`NativeCall::network_changed`], on desktops the driver notices a new route to the SFU itself.
//! The driver then moves the QUIC connection to a fresh wildcard socket (`rebind`): quinn switches
//! to a new connection ID and probes, the SFU validates the new path, and the call continues;
//! nothing else changes. If the path then stays silent, or it breaks in any other way, or the SFU
//! goes away (a restart, a deploy), the driver gets a fresh join ticket and rejoins on a new
//! connection within the SFU's grace period; devices, mute state and tracks carry over.
//!
//! The own audio takes a QUIC connection of its own once the SFU offers one (#2141, `voice`): that
//! connection is marked DSCP Expedited Forwarding for the first hop's voice queue, which the
//! session's connection can't be, as it carries video.
//!
//! A call that had to take the WebSocket fallback tries QUIC again now and then (#1309,
//! [`QuicRetrySchedule`]). When a QUIC connection opens, it asks the SFU to move the session over
//! (`switch`, with the secret of the session's `joined`). Once the SFU says `switched`, everything
//! goes out on QUIC, and the fallback is read up to its close: the events queued for it come
//! first, so the engine sees one sequence without a gap. The call never leaves its slot or its DAVE
//! group, and the others notice nothing.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::ops::RangeInclusive;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle as ThreadHandle;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use teamcraft_net::traffic::TrafficClass;
use teamcraft_net::{ATTEMPT_DELAY, RaceError, interleave, race};
use teamcraft_proto::{
  Base64Bytes, CallClientMessage, CallReaction, CallServerMessage, DeviceId, ErrorCode, MediaStreamId,
  SFU_GOING_AWAY_CLOSE_CODE, SFU_SWITCHED_CLOSE_CODE, ScreenShareTakeover, UserId, VideoCodec,
  VideoLayerInfo, VideoPublicationId, VideoTrackKind, fallback_protocols,
};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use tokio_tungstenite::tungstenite::Bytes;
use tracing::{debug, info, warn};
use wtransport::config::ClientConfigBuilder;
use wtransport::config::states::{WantsRootStore, WantsTransportConfigClient};
use wtransport::endpoint::endpoint_side::Client;
use wtransport::error::{ConnectionError, StreamReadExactError};
use wtransport::quinn::{IdleTimeout, TransportConfig};
use wtransport::tls::Sha256Digest;
use wtransport::{ClientConfig, Connection, Endpoint, RecvStream, SendStream};

use crate::audio_codec::{FRAME_SAMPLES_PER_CHANNEL, OpusEncoderConfig};
use crate::audio_device::{
  AudioDeviceError, AudioInput, AudioOutput, PlaybackBuffer, RatePreference, StreamWatch, device_changes,
  list_output_devices, open_or_default,
};
use crate::audio_diagnostics::{AudioReport, AudioReportClock, PlaybackQueue};
use crate::audio_io::{
  AudioDeviceChoice, AudioDeviceId, AudioDirection, AudioSink, AudioSource, sine_tone,
  uses_platform_voice_processing,
};
use crate::audio_level::{CallMeter, SharedLevel};
use crate::audio_pipeline::{AudioPipelineError, CapturePipeline, PlaybackMixer};
use crate::audio_supervisor::{AudioStreamEvent, OpenTarget, StandInDevices, Supervise, SupervisedStream};
use crate::call_auth::{CallKeyAuthenticator, DeviceCallKeyAuthenticator};
use crate::call_cues::{CallCue, CuePlayer, StatusCues};
use crate::call_engine::{
  AudioOrigin, CallEngine, CallEngineConfig, CallEngineError, CallEngineEvent, CallStats, EngineOutput,
  OwnPublication, OwnVideoEnd, RecordingAdmission, RecordingConsentRule, VideoSendOutcome, VideoStats,
};
use crate::call_presence::{PresenceCues, PresenceSetup};
use crate::call_recording::RecordingSink;
use crate::call_resilience::{
  CallTransport, JoinTicket, JoinTicketError, MAX_EARLY_DATAGRAMS, PathMonitor, PathState, QuicRetrySchedule,
  ReconnectSchedule, RejoinPacer, ResilienceConfig, SWITCH_DRAIN_TIMEOUT, connect_preferring_quic,
  fallback_delay, rejoin_attempt,
};
use crate::capture_health::{CaptureSample, CaptureStallWatch, StallChange};
use crate::echo_reference::{
  EchoReference, MonitorReference, SpeakerMonitor, has_speaker_monitor, monitor_target,
};
use crate::fallback_link::{
  AudioLink, FallbackOpener, LoopbackOpener, SignalFrames, SocketEnd, SocketInput, is_allowed_url,
  is_going_away, read_socket,
};
use crate::fallback_queue::{MediaQueueConfig, is_audio};
use crate::fallback_socket::{FallbackSender, WriterConfig, run_writer};
use crate::jitter::JitterBufferConfig;
use crate::link_probe::{
  LINK_PROBE_TIMEOUT, LinkProbeClient, LinkProbeTarget, NATIVE_PRIOR_LINK_MAX_AGE, PriorLink, PriorUplink,
};
use crate::quic_send::{QuicSender, set_datagram_send_buffer};
use crate::ringback::{self, Farewell, RingbackPlayer};
use crate::rtp::RtpTimestamp;
use crate::send_queue::SendQueueConfig;
use crate::sfu_address::{PinnedResolver, sfu_addresses};
use crate::system_audio::{SystemAudioCapture, SystemAudioError, SystemAudioReceiver, system_audio_queue};
use crate::uplink_layers::Adaptation;
use crate::video::{EncodedVideoFrame, TOP_LAYER, VideoResolution};
use crate::video_capture::CaptureError;
use crate::video_pipeline::{
  FirstPicture, FrameSink, KeyframeNeeded, RepeatedWarning, SendProgress, StoppingSender, VideoReceiver,
  VideoSendConfig, VideoSender, VideoStartError,
};
use crate::voice_congestion::set_voice_congestion;

mod direct;
mod receive;
mod voice;

use self::direct::{DirectInput, DirectPath, DirectSender, ReflectTarget};
pub use self::direct::{DirectPathConfig, DirectPathTrust};
pub use self::receive::DecodeReporter;
use self::receive::{Asks, RemoteVideo};
use self::voice::{VoiceLink, voice_socket};

/// Audio frame period.
const FRAME_INTERVAL: Duration = Duration::from_millis(20);
/// Feedback and allocation period.
const TIMER_INTERVAL: Duration = Duration::from_millis(100);
/// A link probe before the call looks at its trains and feedback this often (#1969).
const LINK_PROBE_TICK: Duration = Duration::from_millis(50);
/// Upper bound of one signaling message.
const MAX_SIGNALING_BYTES: usize = 1024 * 1024;
/// At most this much audio waits for the speakers (latency bound).
const MAX_PLAYBACK_BUFFER_SAMPLES: usize = 48_000 / 5;
/// QUIC application close code of a deliberate leave.
/// The call socket's receive buffer: some of the keyframes a viewer may get at once.
const RECEIVE_BUFFER_BYTES: usize = 2 * 1024 * 1024;
const LEAVE: u32 = 0;
/// HTTP/3's and QPACK's error codes (RFC 9114, section 8.1; RFC 9204, section 6), without
/// H3_NO_ERROR.
const H3_ERROR_CODES: RangeInclusive<u64> = 0x101..=0x3ff;
/// How long a broken signaling stream waits for its connection's close reason.
const STREAM_CLOSE_WAIT: Duration = Duration::from_millis(200);
/// How often the route toward the SFU is looked up (see [`RouteWatch`]).
const ROUTE_CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// A write on the call socket may take this long before the path counts as lost.
const FALLBACK_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the video counters are logged (debug) while own or others' video flows.
const VIDEO_LOG_INTERVAL: Duration = Duration::from_secs(10);

/// A running call.
pub struct NativeCall {
  commands: mpsc::UnboundedSender<Command>,
  events: mpsc::UnboundedReceiver<CallEngineEvent>,
  task: JoinHandle<Result<CallStats, NativeCallError>>,
  /// The id of the next video publication: every one of the call takes it from here, the
  /// handle's and the call task's (a share published anew for its step, #1777).
  next_publication: Arc<AtomicU32>,
  /// The microphone's newest meter reading (#986).
  microphone_level: SharedLevel,
  video_decoders: Vec<VideoCodec>,
}

/// How to reach the SFU and what to send and play.
#[derive(Debug, Clone)]
pub struct NativeCallConfig {
  /// WebTransport URL from the join token response, e.g. `https://sfu.example.com:4433/call`.
  pub sfu_url: String,
  /// WebSocket URL of the SFU's fallback for networks that block UDP, from the join token response;
  /// used only when QUIC doesn't connect (ARCHITECTURE.md §6.6).
  pub maybe_fallback_url: Option<String>,
  /// Opens that socket. Without one only plain sockets to this machine work (development tools).
  pub maybe_fallback_opener: Option<Arc<dyn FallbackOpener>>,
  /// SHA-256s of the SFU's self-signed certificates, from the join token response; every rejoin
  /// uses its own fresh ticket's instead ([`JoinTicket::certificate_hashes`]).
  pub certificate_hashes: Vec<[u8; 32]>,
  /// A self-signed SFU certificate accepted on every connection besides the ticket's (development
  /// tools, tests). With neither, the system's trusted roots apply.
  pub maybe_certificate_hash: Option<[u8; 32]>,
  pub token: String,
  pub engine: CallEngineConfig,
  pub source: AudioSource,
  pub sink: AudioSink,
  pub maybe_trusted_roster: Option<Vec<DeviceId>>,
  /// Binds DAVE keys to device identities (e2ee.md §8); `None` only for development tools.
  pub maybe_authenticator: Option<Arc<dyn CallKeyAuthenticator>>,
  pub opus: OpusEncoderConfig,
  pub jitter: JitterBufferConfig,
  /// Echo cancellation, noise suppression and gain control for the microphone.
  pub maybe_processing: Option<crate::audio_processing::AudioProcessingConfig>,
  /// Keep-alives, loss detection and rejoin timing.
  pub resilience: ResilienceConfig,
  /// Fresh join tickets for rejoining after a lost connection. Without one the first ticket is
  /// used again, which works only while it is valid (development tools).
  pub maybe_ticket_source: Option<Arc<dyn JoinTicketSource>>,
  /// The conversation's verified devices as the client core knows them now, when a device joins
  /// that the trusted roster doesn't have yet (one added to the conversation during the call,
  /// e2ee.md §8.2). Without one such a device ends the call as an untrusted member.
  pub maybe_trust_source: Option<Arc<dyn TrustSource>>,
  /// Which call status sounds (reconnecting, reconnected, connection lost) play.
  pub status_cues: StatusCues,
  /// The sounds of people answering, joining and leaving (#2493); `None` plays none (development
  /// tools, the bots).
  pub maybe_presence: Option<PresenceSetup>,
  /// The microphone is muted from the first frame (the user's choice before joining, or a call
  /// that moves on while muted): nothing of it is sent before a later unmute.
  pub is_muted_at_start: bool,
  /// What a measurement before the call showed ([`measure_link`], #1969): the join starts from it
  /// while it is fresh. The caller drops one taken on another network.
  pub maybe_prior_link: Option<PriorLink>,
  /// What a direct path of a 1:1 call goes by (#127, ARCHITECTURE.md §6.7); `None` keeps every
  /// call on the SFU (development tools, apps that don't pass the policy yet).
  pub maybe_direct: Option<DirectPathConfig>,
}

/// Gets a fresh join ticket from `teamcraft-server` (a new token, possibly another SFU URL).
pub trait JoinTicketSource: Send + Sync {
  fn fetch(&self) -> TicketFuture;
}

/// A join ticket on its way.
pub type TicketFuture = Pin<Box<dyn Future<Output = Result<JoinTicket, JoinTicketError>> + Send>>;

impl std::fmt::Debug for dyn JoinTicketSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("JoinTicketSource")
  }
}

/// Gets the call's trusted devices afresh from the client core: the authenticator over the
/// conversation's verified devices now (this one's signer kept), whose devices become the roster,
/// and the direct path's standings of those devices (#127).
pub trait TrustSource: Send + Sync {
  fn fetch(&self) -> TrustFuture;
}

/// A refreshed authenticator on its way; the error says why there is none.
pub type TrustFuture = Pin<Box<dyn Future<Output = Result<RefreshedTrust, String>> + Send>>;

/// What a [`TrustSource`] brings: the authenticator over the conversation's verified devices now,
/// and the direct path's policy and standings for them from the same verified view (#127); `None`
/// before the core verified a workspace, which leaves the standings the call started with.
pub struct RefreshedTrust {
  pub authenticator: DeviceCallKeyAuthenticator,
  pub maybe_direct: Option<DirectPathTrust>,
}

impl std::fmt::Debug for dyn TrustSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("TrustSource")
  }
}

#[derive(Debug, Error)]
pub enum NativeCallError {
  #[error("connecting to the SFU failed: {0}")]
  Connect(String),
  #[error("signaling stream: {0}")]
  Signaling(String),
  #[error(transparent)]
  Engine(#[from] CallEngineError),
  #[error(transparent)]
  Audio(#[from] AudioPipelineError),
  #[error(transparent)]
  Device(#[from] AudioDeviceError),
  #[error(transparent)]
  Capture(#[from] CaptureError),
  #[error(transparent)]
  VideoStart(#[from] VideoStartError),
  #[error(transparent)]
  SystemAudio(#[from] SystemAudioError),
  #[error(transparent)]
  Ticket(#[from] JoinTicketError),
  #[error("the connection to the call was lost and could not be restored in time")]
  ConnectionLost,
  #[error("the call task ended unexpectedly")]
  TaskEnded,
}

enum Command {
  Mute(bool),
  Deafen(bool),
  MoveHere,
  /// A reaction to show the others (#2324).
  Reaction(CallReaction),
  /// The hand raised or lowered (#2324).
  Hand(bool),
  SwitchAudio {
    source: AudioSource,
    sink: AudioSink,
    done: oneshot::Sender<Result<(), AudioDeviceError>>,
  },
  Video(VideoCommand),
  /// Starts sending a shared screen's sound from `capture`, replacing a running one.
  StartScreenAudio(
    Box<dyn SystemAudioCapture>,
    oneshot::Sender<Result<(), SystemAudioError>>,
  ),
  StopScreenAudio,
  NetworkChanged,
  SetStatusCues(StatusCues),
  SetPresenceCues(PresenceCues),
  /// Somebody new waits in the lobby of a meeting this user hosts (#2493).
  LobbyWaiting,
  /// The user's "Connect directly in calls" changed during the call (#127).
  DirectConnections(bool),
  /// Starts handing the call's audio to a recording, or stops (e2ee.md §8.3); the engine sends
  /// the signed notice, and asks for consent first where the rule says so (#2115).
  Recording(Option<(RecordingSink, RecordingConsentRule)>),
  /// A recording that waits for consent starts without those who haven't answered (#2115).
  StartRecordingNow,
  /// This device's answer to a person's recordings that ask for consent (#2115).
  AnswerRecording {
    recorder: UserId,
    is_allowed: bool,
  },
  /// Hands the others' voices to live captions on this device, or stops (#215). Nothing is sent
  /// to anybody: captions are this device's own.
  #[cfg(feature = "captions")]
  Captions(Option<crate::captions::CaptionTap>),
  /// Reads what the call's video does (stats for nerds, #938).
  #[cfg(feature = "call-view")]
  VideoStats(oneshot::Sender<teamcraft_client_api::video_stats::VideoStatsReport>),
  /// The ringback tone at this volume while the call rings the other side, or silence (#2492).
  Ringback(Option<u8>),
  Leave,
  /// Leaves with the hang-up tone, or the tone that says why the ring ended (#2500).
  HangUp(Farewell),
}

/// The shared screen's sound being captured and encoded.
struct ScreenAudio {
  capture: Box<dyn SystemAudioCapture>,
  samples: SystemAudioReceiver,
  pipeline: CapturePipeline,
}

/// Video requests the app makes; frames come from the app's encoder (capture and codecs are
/// platform specific).
enum VideoCommand {
  Publish {
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
    adaptation: Adaptation,
  },
  Withdraw(VideoPublicationId),
  Unpublish(MediaStreamId),
  Subscribe {
    stream_id: MediaStreamId,
    maybe_max_layer: Option<u8>,
  },
  Send {
    stream_id: MediaStreamId,
    frame: EncodedVideoFrame,
  },
  /// Capture, encode and publish a track (camera or screen) under the id; the answer brings the
  /// wait for its first picture.
  Start(VideoSendConfig, VideoPublicationId, StartAnswer),
  Stop(VideoTrackKind),
  Watch {
    stream_id: MediaStreamId,
    maybe_max_layer: Option<u8>,
    sink: FrameSink,
  },
  Unwatch(MediaStreamId),
  /// A received track's decoder failed: ask for a keyframe (rate-limited by the engine).
  RequestKeyframe(MediaStreamId),
  /// A received track's tile is shown this large now (device pixels).
  Shown {
    stream_id: MediaStreamId,
    shown: VideoResolution,
  },
  /// The viewer picked at most these lines for a received track (`None`: Auto, #967).
  Quality {
    stream_id: MediaStreamId,
    maybe_max_lines: Option<u16>,
  },
  /// The app handed a frame of a subscribed track to its decoder ([`DecodeReporter`]).
  Decoding {
    stream_id: MediaStreamId,
    timestamp: RtpTimestamp,
    queued: u32,
    late_by: Duration,
  },
}

/// Where the answer to a [`VideoCommand::Start`] goes.
type StartAnswer = oneshot::Sender<Result<FirstPicture, CaptureError>>;

/// What starting an own track's capture and encoder thread gave.
type StartResult = Result<(VideoSender, FirstPicture), CaptureError>;

/// The driver's video: own tracks being captured and received tracks being decoded.
#[derive(Default)]
struct VideoState {
  /// Own tracks and their publications; the stream id arrives with `VideoPublished`.
  senders: Vec<(VideoSender, OwnPublication)>,
  /// The handle's publication ids ([`NativeCall`]'s), for a share published anew.
  next_publication: Arc<AtomicU32>,
  /// Own tracks being stopped: their threads end on blocking tasks (up to a second and a half for
  /// a camera), and their counters join [`VideoState::counts`] once they did (#922).
  stopping: Vec<StoppingSender>,
  /// The own track whose capture is opening on a blocking task: a camera takes up to seconds,
  /// during which the call's audio and signaling go on (#922).
  maybe_starting: Option<StartingVideo>,
  /// Starts and stops of own tracks asked for while one opens. They follow it in the order asked,
  /// so a camera turned off while it opened ends up off, and of two camera switches the last wins.
  waiting: VecDeque<OwnVideoRequest>,
  receivers: HashMap<MediaStreamId, VideoReceiver>,
  /// The call task's own command queue, for the decoder threads' keyframe requests. Weak: it
  /// must not keep the call running once the app dropped its handle.
  maybe_commands: Option<mpsc::WeakUnboundedSender<Command>>,
  /// Others' tracks: what they show, how the app shows them, and what this device's decoders
  /// keep up with (#1775).
  remote: RemoteVideo,
  counts: VideoCounts,
  send_warning: RepeatedWarning,
  /// When the counters were last looked at, and what they were.
  maybe_last_log: Option<(Instant, VideoCounts)>,
  /// Own captures that count their buffers, by publication: whether they still give pictures
  /// (#1805).
  capture_watches: Vec<(VideoPublicationId, VideoTrackKind, CaptureStallWatch)>,
}

/// An own track whose capture and encoder thread start on a blocking task.
struct StartingVideo {
  kind: VideoTrackKind,
  /// The id it is published under once the capture opened.
  publication: VideoPublicationId,
  task: JoinHandle<StartResult>,
  done: StartAnswer,
}

/// A start or stop of an own track.
enum OwnVideoRequest {
  Start(VideoSendConfig, VideoPublicationId, StartAnswer),
  Stop(VideoTrackKind),
}

/// Where an own track's pictures stopped during one [`VIDEO_LOG_INTERVAL`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoStall {
  /// The camera delivered no frame (a screen only delivers when something changes).
  Capture,
  /// Frames came, but no encoder gave a picture.
  Encoder,
  /// Pictures were encoded but none left: the track not confirmed, the call not secured, or
  /// sending failed.
  Sending,
}

/// Video counters of the call: what the stopped own tracks captured and encoded, and what was
/// sent and received.
#[derive(Debug, Clone, Copy, Default)]
struct VideoCounts {
  camera: VideoStats,
  screen: VideoStats,
}

/// The audio thread's handles: samples from the microphone and the speakers' buffer. The thread
/// keeps its streams running, reopening one that stopped (#2690); both survive a reopen.
struct AudioDevices {
  /// What they were opened for.
  source: AudioSource,
  sink: AudioSink,
  /// The platform processes the voice (macOS's voice-processing unit, #2435): the call's own
  /// processing steps back.
  is_platform_processed: bool,
  maybe_capture: Option<mpsc::UnboundedReceiver<Vec<f32>>>,
  maybe_playback: Option<Arc<PlaybackBuffer>>,
  /// A device that keeps failing, or works again.
  stream_events: mpsc::UnboundedReceiver<AudioStreamEvent>,
  stop: std_mpsc::Sender<()>,
  thread: ThreadHandle<()>,
}

impl NativeCallConfig {
  /// A call that sends silence and discards what it receives; set the fields as needed.
  pub fn new(sfu_url: String, token: String, engine: CallEngineConfig) -> Self {
    Self {
      sfu_url,
      maybe_fallback_url: None,
      maybe_fallback_opener: None,
      certificate_hashes: Vec::new(),
      maybe_certificate_hash: None,
      token,
      engine,
      source: AudioSource::Silence,
      sink: AudioSink::Discard,
      maybe_trusted_roster: None,
      maybe_authenticator: None,
      opus: OpusEncoderConfig::default(),
      jitter: JitterBufferConfig::default(),
      maybe_processing: None,
      resilience: ResilienceConfig::default(),
      maybe_ticket_source: None,
      maybe_trust_source: None,
      status_cues: StatusCues::default(),
      maybe_presence: None,
      is_muted_at_start: false,
      maybe_prior_link: None,
      maybe_direct: None,
    }
  }

  /// A call whose DAVE keys are bound to device identities (e2ee.md §8): only the
  /// authenticator's devices are trusted, and this device signs its own key.
  pub fn device_bound(
    sfu_url: String,
    token: String,
    engine: CallEngineConfig,
    authenticator: DeviceCallKeyAuthenticator,
  ) -> Self {
    let own_device = engine.device_id;
    let roster = authenticator
      .device_ids()
      .filter(|device| *device != own_device)
      .collect();
    let mut config = Self::new(sfu_url, token, engine);
    config.maybe_trusted_roster = Some(roster);
    config.maybe_authenticator = Some(Arc::new(authenticator));
    config
  }
}

impl NativeCall {
  /// Connects, joins and starts sending and playing in the background.
  ///
  /// Returns once the call runs: connected, its audio devices open and the join sent. A call that
  /// can't get that far (a microphone or speakers that don't open, an audio pipeline that can't
  /// start) fails the join with its error, so the user hears why instead of seeing a call that
  /// never starts (#2419).
  pub async fn join(config: NativeCallConfig) -> Result<Self, NativeCallError> {
    let join_started = Instant::now();
    let target = LinkTarget {
      maybe_pinned_hash: config.maybe_certificate_hash,
      resilience: config.resilience,
      maybe_opener: config.maybe_fallback_opener.clone(),
      current: CallTransport::Quic,
    };
    let link = target
      .connect(JoinTicket {
        sfu_url: config.sfu_url.clone(),
        token: config.token.clone(),
        certificate_hashes: config.certificate_hashes.clone(),
        maybe_fallback_url: config.maybe_fallback_url.clone(),
      })
      .await
      .inspect_err(
        |error| warn!(%error, after_ms = elapsed_ms(join_started), "call join: no connection to the SFU"),
      )?;
    info!(
      transport = ?link.transport(),
      after_ms = elapsed_ms(join_started),
      "call join: connected to the SFU"
    );
    let (commands, command_rx) = mpsc::unbounded_channel();
    let (event_tx, events) = mpsc::unbounded_channel();
    let microphone_level = SharedLevel::default();
    let next_publication = Arc::new(AtomicU32::new(0));
    let video_decoders = config.engine.capabilities.video_decoders.clone();
    let (started, started_rx) = oneshot::channel();
    let mut task = tokio::spawn(run_call(
      config,
      link,
      (commands.downgrade(), command_rx),
      event_tx,
      CallMeter::new(microphone_level.clone()),
      Arc::clone(&next_publication),
      started,
    ));
    // The task drops `started` unsent when it ends before the join went out: its error is the
    // join's.
    if started_rx.await.is_err() {
      let error = match (&mut task).await {
        Ok(Err(error)) => error,
        Ok(Ok(_)) | Err(_) => NativeCallError::TaskEnded,
      };
      warn!(%error, after_ms = elapsed_ms(join_started), "call join: the call didn't start");
      return Err(error);
    }
    Ok(Self {
      commands,
      events,
      task,
      next_publication,
      microphone_level,
      video_decoders,
    })
  }

  /// Whether the call has ended by itself.
  pub fn is_finished(&self) -> bool {
    self.task.is_finished()
  }

  /// The video codecs this device decodes, as the call announced them: others' tracks in another
  /// codec can't be shown here (#1793).
  pub fn video_decoders(&self) -> &[VideoCodec] {
    &self.video_decoders
  }

  /// The microphone's level (0.0 to 1.0) as the call captures it, also while muted, about ten
  /// readings a second; silence while no microphone delivers. For the call's device menu (#986).
  pub fn microphone_level(&self) -> SharedLevel {
    self.microphone_level.clone()
  }

  pub fn set_muted(&self, is_muted: bool) {
    // A closed channel means the call already ended; nothing to mute.
    let _ = self.commands.send(Command::Mute(is_muted));
  }

  pub fn set_deafened(&self, is_deafened: bool) {
    let _ = self.commands.send(Command::Deafen(is_deafened));
  }

  /// Hands the call's audio to `sink` (a [`crate::call_recording::CallRecorder`] the app owns), or
  /// stops with `None`; everybody in the call is told by a signed notice (e2ee.md §8.3). A
  /// recording that reaches its maximum stops itself here too.
  ///
  /// With [`RecordingConsentRule::AskEverybody`] (#2115) the recording first asks everybody and
  /// records nothing until they answered; then it takes in only who allowed it.
  pub fn set_recording(&self, maybe_recording: Option<(RecordingSink, RecordingConsentRule)>) {
    // A closed channel means the call already ended; nothing records any more.
    let _ = self.commands.send(Command::Recording(maybe_recording));
  }

  /// Starts a recording that waits for answers without those who haven't answered yet (#2115).
  pub fn start_recording_now(&self) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::StartRecordingNow);
  }

  /// Answers `recorder`'s recordings that ask for consent (#2115): this device's voice in them,
  /// or not.
  pub fn answer_recording(&self, recorder: UserId, is_allowed: bool) {
    // A closed channel means the call already ended; there is nothing to answer.
    let _ = self
      .commands
      .send(Command::AnswerRecording { recorder, is_allowed });
  }

  /// Hands the others' voices to live captions on this device (`tap`), or stops with `None`
  /// (#215, e2ee.md §8.6). Unlike a recording, nobody is told: nothing leaves the device.
  #[cfg(feature = "captions")]
  pub fn set_captions(&self, maybe_tap: Option<crate::captions::CaptionTap>) {
    // A closed channel means the call already ended; nothing to caption.
    let _ = self.commands.send(Command::Captions(maybe_tap));
  }

  /// Takes the call over from the account's other devices.
  pub fn move_here(&self) {
    let _ = self.commands.send(Command::MoveHere);
  }

  /// Shows a reaction to everybody else in the call (#2324).
  pub fn send_reaction(&self, reaction: CallReaction) {
    // A closed channel means the call already ended; nobody to show it to.
    let _ = self.commands.send(Command::Reaction(reaction));
  }

  /// Raises or lowers the hand for everybody else in the call (#2324).
  pub fn set_hand_raised(&self, is_raised: bool) {
    let _ = self.commands.send(Command::Hand(is_raised));
  }

  /// Publishes a video track whose frames the app encodes itself; [`CallEngineEvent::VideoPublished`]
  /// for this device with the returned id in its `maybe_publication_id` brings the stream id for
  /// [`NativeCall::send_video`] ([`OwnPublication`] follows it). Screen shares use a single layer.
  pub fn publish_video(
    &self,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) -> VideoPublicationId {
    let publication = self.next_publication_id();
    self.video(VideoCommand::Publish {
      publication,
      kind,
      codec,
      layers,
      adaptation: Adaptation::Whole,
    });
    publication
  }

  /// [`NativeCall::publish_video`] for a track whose encoder the app runs and sets to the bitrate of
  /// each [`CallEngineEvent::LayerBitrates`] in place (#1989: the iOS camera): on a limited uplink
  /// it is sent at less than its bitrate before it stops.
  pub fn publish_video_adapting_in_place(
    &self,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) -> VideoPublicationId {
    let publication = self.next_publication_id();
    self.video(VideoCommand::Publish {
      publication,
      kind,
      codec,
      layers,
      adaptation: Adaptation::InPlace,
    });
    publication
  }

  /// Stops a track of [`NativeCall::publish_video`], also before the SFU confirmed it: its answer
  /// is then unpublished as soon as it arrives (#929).
  pub fn withdraw_video(&self, publication: VideoPublicationId) {
    self.video(VideoCommand::Withdraw(publication));
  }

  pub fn unpublish_video(&self, stream_id: MediaStreamId) {
    self.video(VideoCommand::Unpublish(stream_id));
  }

  /// Receives another device's track up to `max_layer` (`None` stops); frames arrive as
  /// [`CallEngineEvent::VideoFrame`].
  pub fn subscribe_video(&self, stream_id: MediaStreamId, maybe_max_layer: Option<u8>) {
    self.video(VideoCommand::Subscribe {
      stream_id,
      maybe_max_layer,
    });
  }

  /// Captures, encodes (simulcast per `config.layers`) and publishes a track; replaces a running
  /// track of the same kind. Frames flow once the SFU confirmed the track. Returns once the
  /// capture started; see [`NativeCall::start_video_checked`] to learn whether pictures come. The
  /// capture opens off the call's task (a camera takes up to seconds): audio and signaling go on,
  /// and starts and stops asked for meanwhile follow in order.
  pub async fn start_video(&self, config: VideoSendConfig) -> Result<(), NativeCallError> {
    self.start_video_checked(config).await.map(drop)
  }

  /// [`NativeCall::start_video`], with the wait for the track's first encoded picture: awaiting
  /// it tells a camera or screen capture that delivers nothing, or pictures no encoder takes,
  /// from a working one; the track then ends by itself after
  /// [`crate::video_pipeline::FIRST_PICTURE_TIMEOUT`]. Dropping it lets the track wait as long as
  /// it needs (an app that pushes the frames itself).
  pub async fn start_video_checked(&self, config: VideoSendConfig) -> Result<FirstPicture, NativeCallError> {
    let (done, done_rx) = oneshot::channel();
    self.video(VideoCommand::Start(config, self.next_publication_id(), done));
    Ok(done_rx.await.map_err(|_| NativeCallError::TaskEnded)??)
  }

  /// Stops and unpublishes the own track of `kind`; its capture is let go off the call's task.
  pub fn stop_video(&self, kind: VideoTrackKind) {
    self.video(VideoCommand::Stop(kind));
  }

  /// Receives and decodes another device's track; decoded frames go to `sink` on a decoder
  /// thread.
  pub fn watch_video(&self, stream_id: MediaStreamId, maybe_max_layer: Option<u8>, sink: FrameSink) {
    self.video(VideoCommand::Watch {
      stream_id,
      maybe_max_layer,
      sink,
    });
  }

  pub fn unwatch_video(&self, stream_id: MediaStreamId) {
    self.video(VideoCommand::Unwatch(stream_id));
  }

  /// A received track's tile is shown `shown` large (device pixels): while the viewer leaves the
  /// quality to the call, it receives the smallest layer that covers the tile (#967), as in the
  /// browser. Before the first size it receives the top layer.
  pub fn set_video_shown(&self, stream_id: MediaStreamId, shown: VideoResolution) {
    self.video(VideoCommand::Shown { stream_id, shown });
  }

  /// The viewer picked at most `maybe_max_lines` for a received track (`None`: Auto, by its
  /// tile; #967). The SFU still caps it by what is sent and by the downlink.
  pub fn set_video_quality(&self, stream_id: MediaStreamId, maybe_max_lines: Option<u16>) {
    self.video(VideoCommand::Quality {
      stream_id,
      maybe_max_lines,
    });
  }

  /// The app's own decoder of a subscribed track failed: its deltas are dropped until the next
  /// keyframe, which is asked for (at most once a second). Tracks decoded with
  /// [`NativeCall::watch_video`] do this by themselves.
  pub fn request_keyframe(&self, stream_id: MediaStreamId) {
    self.video(VideoCommand::RequestKeyframe(stream_id));
  }

  /// Sends one encoded frame of an own track.
  pub fn send_video(&self, stream_id: MediaStreamId, frame: EncodedVideoFrame) {
    self.video(VideoCommand::Send { stream_id, frame });
  }

  /// Sends the shared screen's sound from `capture` as a second audio stream (not affected by
  /// muting the microphone); replaces a running one.
  pub async fn start_screen_audio(
    &self,
    capture: Box<dyn SystemAudioCapture>,
  ) -> Result<(), NativeCallError> {
    let (done, done_rx) = oneshot::channel();
    self
      .commands
      .send(Command::StartScreenAudio(capture, done))
      .map_err(|_| NativeCallError::TaskEnded)?;
    Ok(done_rx.await.map_err(|_| NativeCallError::TaskEnded)??)
  }

  pub fn stop_screen_audio(&self) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::StopScreenAudio);
  }

  /// Switches microphone and speakers (or test signals) mid-call. On error the previous devices
  /// keep running.
  pub async fn set_audio(&self, source: AudioSource, sink: AudioSink) -> Result<(), NativeCallError> {
    let (done, done_rx) = oneshot::channel();
    self
      .commands
      .send(Command::SwitchAudio { source, sink, done })
      .map_err(|_| NativeCallError::TaskEnded)?;
    Ok(done_rx.await.map_err(|_| NativeCallError::TaskEnded)??)
  }

  /// The system reported a network change (Android `ConnectivityManager`, iOS `NWPathMonitor`, an
  /// interface or route change on desktops). The connection then has to show it migrated to the
  /// new path quickly, or the call rejoins on a new connection; while rejoining, the next attempt
  /// starts at once.
  pub fn network_changed(&self) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::NetworkChanged);
  }

  /// Which call status sounds play from now on.
  pub fn set_status_cues(&self, status_cues: StatusCues) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::SetStatusCues(status_cues));
  }

  /// Which presence sounds play from now on, and how loud (#2493).
  pub fn set_presence_cues(&self, cues: PresenceCues) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::SetPresenceCues(cues));
  }

  /// Plays the lobby sound for a host, if the settings let it (#2493).
  pub fn lobby_waiting(&self) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::LobbyWaiting);
  }

  /// Plays the ringback tone at `Some(volume_percent)` while the call rings the other side, or
  /// stops it (`None`). Somebody joining stops it at once without waiting for this (#2492).
  pub fn set_ringback(&self, maybe_volume_percent: Option<u8>) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::Ringback(maybe_volume_percent));
  }

  /// The user's "Connect directly in calls" (#127): off ends a direct path at once. A call started
  /// without a [`DirectPathConfig`] stays on the SFU either way.
  pub fn set_direct_connections(&self, does_allow: bool) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::DirectConnections(does_allow));
  }

  /// What the call's video does now: every own and received track's counters, the encoders and
  /// the round trip to the SFU (stats for nerds, #938). `None` once the call ended.
  #[cfg(feature = "call-view")]
  pub async fn video_stats(&self) -> Option<teamcraft_client_api::video_stats::VideoStatsReport> {
    let (done, done_rx) = oneshot::channel();
    self.commands.send(Command::VideoStats(done)).ok()?;
    done_rx.await.ok()
  }

  /// Where the app tells how its decoders take the frames of the tracks it subscribed to: with
  /// it, the call asks for less where they fall behind (#1775).
  pub fn decode_reporter(&self) -> DecodeReporter {
    DecodeReporter::new(self.commands.downgrade())
  }

  fn video(&self, command: VideoCommand) {
    // A closed channel means the call already ended.
    let _ = self.commands.send(Command::Video(command));
  }

  fn next_publication_id(&self) -> VideoPublicationId {
    VideoPublicationId(self.next_publication.fetch_add(1, Ordering::Relaxed))
  }

  /// The next event, or `None` once the call ended.
  pub async fn next_event(&mut self) -> Option<CallEngineEvent> {
    self.events.recv().await
  }

  /// An event that is already there, without waiting. Events the call sent before it answered a
  /// command are there once the answer is: [`OwnVideoEnded`](CallEngineEvent::OwnVideoEnded) of
  /// the track a [`NativeCall::start_video`] replaced comes before the new track's answer.
  pub fn try_next_event(&mut self) -> Option<CallEngineEvent> {
    self.events.try_recv().ok()
  }

  /// Leaves the call and returns its statistics.
  pub async fn leave(self) -> Result<CallStats, NativeCallError> {
    let _ = self.commands.send(Command::Leave);
    self.task.await.map_err(|_| NativeCallError::TaskEnded)?
  }

  /// Leaves a 1:1 call that ends for both (issue #997): the SFU hears of the leave at once, then
  /// the hang-up tone plays out (as the status sounds setting allows) before the speakers close.
  pub async fn hang_up(self) -> Result<CallStats, NativeCallError> {
    self.leave_with(Farewell::HangUp).await
  }

  /// Leaves the call, then lets `farewell` play out before the speakers close: the hang-up tone,
  /// or after an unanswered ring the tone that says it was declined or busy (#2500).
  pub async fn leave_with(self, farewell: Farewell) -> Result<CallStats, NativeCallError> {
    let _ = self.commands.send(Command::HangUp(farewell));
    self.task.await.map_err(|_| NativeCallError::TaskEnded)?
  }
}

/// Milliseconds since `since`, for the join's steps in the debug log (#2419).
fn elapsed_ms(since: Instant) -> u64 {
  u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The system's trusted roots. Android keeps them where rustls-native-certs doesn't look, so it
/// uses the Mozilla roots (webpki-roots), like the client core's HTTPS on Android.
#[cfg(not(target_os = "android"))]
fn with_trusted_roots(
  builder: ClientConfigBuilder<WantsRootStore>,
) -> ClientConfigBuilder<WantsTransportConfigClient> {
  builder.with_native_certs()
}

#[cfg(target_os = "android")]
fn with_trusted_roots(
  builder: ClientConfigBuilder<WantsRootStore>,
) -> ClientConfigBuilder<WantsTransportConfigClient> {
  let roots = wtransport::tls::rustls::RootCertStore {
    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
  };
  builder.with_custom_tls(wtransport::tls::client::build_default_tls_config(
    Arc::new(roots),
    None,
  ))
}

/// The call task: drives the engine from the network, the audio thread and timers, and gets the
/// call back onto a new connection when the current one is lost.
async fn run_call(
  config: NativeCallConfig,
  link: Link,
  (own_commands, mut commands): (
    mpsc::WeakUnboundedSender<Command>,
    mpsc::UnboundedReceiver<Command>,
  ),
  events: mpsc::UnboundedSender<CallEngineEvent>,
  mut meter: CallMeter,
  next_publication: Arc<AtomicU32>,
  started: oneshot::Sender<()>,
) -> Result<CallStats, NativeCallError> {
  let start = Instant::now();
  let mut engine = CallEngine::new(config.engine.clone(), start);
  if let Some(roster) = &config.maybe_trusted_roster {
    engine.set_trusted_roster(roster.iter().copied());
  }
  if let Some(authenticator) = &config.maybe_authenticator {
    engine.set_authenticator(Arc::clone(authenticator));
  }
  if config.maybe_trust_source.is_some() {
    engine.enable_roster_refresh();
  }
  let mut maybe_trust_fetch: Option<TrustFuture> = None;
  let maybe_processor = config
    .maybe_processing
    .map(crate::audio_processing::AudioProcessor::new)
    .transpose()
    .map_err(AudioPipelineError::from)?
    .map(Arc::new);
  let mut capture = CapturePipeline::new(config.opus)?;
  let mut mixer = PlaybackMixer::new(config.jitter);
  if let Some(processor) = &maybe_processor {
    capture = capture.with_processor(Arc::clone(processor));
    mixer = mixer.with_processor(Arc::clone(processor));
  }
  let maybe_monitor = monitor_reference(maybe_processor.as_ref(), config.maybe_processing);
  if let Some(monitor) = &maybe_monitor {
    mixer = mixer.with_echo_reference(monitor.reference.mixer_gate());
  }
  if config.is_muted_at_start {
    engine.set_muted(true);
    capture.set_muted(true);
  }
  let mut source = config.source.clone();
  // A remembered device unplugged since gives way to the default: the call still starts (#986).
  let opening = Instant::now();
  let mut devices = AudioDevices::open(
    &source,
    &config.sink,
    GoneDevice::UseDefault,
    maybe_monitor.clone(),
  )
  .inspect_err(
    |error| warn!(%error, after_ms = elapsed_ms(opening), "call join: the audio devices didn't open"),
  )?;
  info!(
    after_ms = elapsed_ms(opening),
    is_platform_processed = devices.is_platform_processed,
    "call join: audio devices open"
  );
  if let Some(processor) = &maybe_processor {
    processor.set_platform_processed(devices.is_platform_processed);
  }
  let mut sinks = Sinks {
    events,
    mixer,
    is_forwarding_audio: config.sink.is_frames(),
    stats: CallStats::default(),
    video: VideoState {
      maybe_commands: Some(own_commands),
      next_publication,
      ..VideoState::default()
    },
    cues: cue_player(&config),
    ringback: RingbackPlayer::default(),
    direct: DirectSender::default(),
  };
  let mut maybe_direct = config.maybe_direct.clone().map(DirectPath::new);
  if let Some(direct) = &maybe_direct {
    sinks.direct = direct.sender();
  }
  let quic_jitter = config.jitter;
  sinks.use_transport(link.transport(), quic_jitter);
  let mut connection = CallConnection::new(&config, link, start);

  let mut tone_position = 0u64;
  let mut frame_tick = tokio::time::interval(FRAME_INTERVAL);
  let mut timer_tick = tokio::time::interval(TIMER_INTERVAL);
  let mut audio_report = AudioReportClock::new(start);
  if let Some(prior) = config.maybe_prior_link {
    engine.set_prior_link(prior);
  }
  engine.join(config.token.clone());
  let mut maybe_screen_audio: Option<ScreenAudio> = None;
  let mut maybe_recording: Option<RecordingSink> = None;
  let (encoded_tx, mut encoded_rx) = mpsc::unbounded_channel::<(VideoTrackKind, EncodedVideoFrame)>();
  sinks.flush(&mut engine, &mut capture, connection.sending_link())?;
  // The join went out: the caller's `join` returns. It may have stopped waiting.
  let _ = started.send(());

  // The sound the call ends with when it is left by choice (the hang-up tone).
  let mut maybe_farewell = None;
  let result = loop {
    tokio::select! {
      event = connection.next_event() => match event {
        ConnectionEvent::Input(LinkInput::Signal(message)) => {
          if let Err(error) = engine.handle_signal(message, Instant::now()) {
            break Err(error.into());
          }
        },
        ConnectionEvent::Input(LinkInput::Datagram(datagram)) => {
          // The other device's audio the direct path brings now isn't taken twice (#127).
          if maybe_direct
            .as_ref()
            .is_none_or(|direct| direct.admits_relay(&datagram.bytes, datagram.read_at))
          {
            engine.handle_datagram(&datagram.bytes, datagram.read_at);
          }
        },
        ConnectionEvent::Input(LinkInput::SessionSecret {
          secret,
          maybe_reflect_port,
        }) => {
          if let Some(direct) = maybe_direct.as_mut() {
            direct.on_session_secret(secret, connection.reflect_target(maybe_reflect_port));
          }
        },
        ConnectionEvent::Input(LinkInput::Ended(LinkEnd::Closed)) => break Ok(()),
        ConnectionEvent::Input(LinkInput::Ended(LinkEnd::Lost)) => connection.lose(&mut engine, Instant::now()),
        ConnectionEvent::Input(LinkInput::Ended(LinkEnd::GoingAway)) => {
          connection.lose_to_going_away(&mut engine, Instant::now());
        },
        // The fallback brought everything queued for it: the call goes on on QUIC (#1309).
        ConnectionEvent::Input(LinkInput::Ended(LinkEnd::Switched)) => {
          let now = Instant::now();
          match connection.finish_switch(&mut engine, now).await {
            Some(early) => {
              sinks.use_transport(CallTransport::Quic, quic_jitter);
              for datagram in early {
                engine.handle_datagram(&datagram.bytes, datagram.read_at);
              }
            },
            None => connection.lose(&mut engine, now),
          }
        },
        ConnectionEvent::SwitchDue => connection.start_switch(&engine),
        ConnectionEvent::SwitchTried(Ok(SwitchedLink { link, early })) => {
          connection.begin_switch(link, Instant::now());
          for datagram in early {
            engine.handle_datagram(&datagram.bytes, datagram.read_at);
          }
        },
        ConnectionEvent::SwitchTried(Err(error)) => connection.on_failed_switch(error, Instant::now()),
        ConnectionEvent::AttemptDue => connection.start_attempt(),
        ConnectionEvent::AttemptFinished(Ok((link, ticket))) => {
          sinks.use_transport(link.transport(), quic_jitter);
          connection.resume(&mut engine, link, ticket, Instant::now());
        },
        ConnectionEvent::AttemptFinished(Err(error)) => connection.on_failed_attempt(&error, Instant::now()),
      },
      maybe_input = next_direct(&mut maybe_direct) => {
        let now = Instant::now();
        if let Some(direct) = maybe_direct.as_mut() {
          match maybe_input {
            Some(input) => {
              if let Some((bytes, read_at)) = direct.on_input(input, &mut engine, now) {
                engine.handle_direct_datagram(&bytes, read_at);
              }
            },
            None => direct.on_timer(&mut engine, now),
          }
        }
      },
      Some(event) = devices.stream_events.recv() => {
        // The app may have stopped listening; the call goes on.
        let _ = sinks.events.send(match event {
          AudioStreamEvent::Failed(direction) => CallEngineEvent::AudioDeviceFailed(direction),
          AudioStreamEvent::Restored(direction) => CallEngineEvent::AudioDeviceRestored(direction),
          AudioStreamEvent::StandIn(devices) => CallEngineEvent::AudioDeviceStandIn {
            is_microphone: devices.is_microphone,
            is_speakers: devices.is_speakers,
          },
        });
      },
      maybe_samples = recv_capture(&mut devices.maybe_capture) => {
        if let Some(samples) = maybe_samples {
          meter.push(&samples, Instant::now());
          for frame in capture.push(&samples)? {
            engine.send_audio(&frame, Instant::now());
            sinks.stats.frames_sent += 1;
            // The own voice is in every recording this device makes, once it records.
            if let Some(recording) = maybe_recording
              .as_ref()
              .filter(|_| engine.recording_admission() != RecordingAdmission::Nobody)
            {
              recording.push_own(&frame.opus);
            }
          }
          for frame in capture.take_thin_frames()? {
            engine.send_thin_audio(&frame, Instant::now());
          }
        }
      },
      _ = frame_tick.tick() => {
        // The own video the uplink's pacer lets out by now (#2465).
        engine.send_paced_video(Instant::now());
        if let AudioSource::Tone { frequency_hz, amplitude } = source {
          let samples = sine_tone(frequency_hz, amplitude, tone_position, FRAME_SAMPLES_PER_CHANNEL);
          tone_position += FRAME_SAMPLES_PER_CHANNEL as u64;
          for frame in capture.push(&samples)? {
            engine.send_audio(&frame, Instant::now());
            sinks.stats.frames_sent += 1;
          }
          for frame in capture.take_thin_frames()? {
            engine.send_thin_audio(&frame, Instant::now());
          }
        }
        let admission = if maybe_recording.is_some() {
          engine.recording_admission()
        } else {
          RecordingAdmission::Nobody
        };
        let is_recording_all = admission == RecordingAdmission::Everybody;
        // The picture follows the sound's rule (#2250): a tile of anybody left out is blanked.
        if let Some(recording) = &maybe_recording {
          recording.set_admission(&admission);
        }
        let (mix, maybe_admitted) = sinks.next_playback_frame(admission)?;
        if let Some(buffer) = &devices.maybe_playback {
          buffer.push(&mix);
        }
        // While the recording asks for consent nothing is taken in; then, where it asked, only
        // who allowed it (#2115).
        let maybe_recorded = if is_recording_all { Some(&mix) } else { maybe_admitted.as_ref() };
        if let (Some(recording), Some(recorded)) = (&maybe_recording, maybe_recorded) {
          recording.push_playback(recorded);
          // At its maximum length (or after a failed write) the recording takes nothing more:
          // the others are told it stopped; the app finishes the file.
          if recording.is_ended() {
            maybe_recording = None;
            engine.set_recording(None);
          }
        }
      },
      maybe_samples = recv_screen_audio(&mut maybe_screen_audio) => {
        match (maybe_samples, maybe_screen_audio.as_mut()) {
          (Some(samples), Some(screen_audio)) => {
            sinks.mixer.push_echo_reference(&samples);
            for frame in screen_audio.pipeline.push(&samples)? {
              engine.send_screen_audio(&frame, Instant::now());
            }
          },
          // The sound capture ended on its own (the audio device or portal went away).
          _ => stop_screen_audio(&mut engine, &mut maybe_screen_audio),
        }
      },
      _ = timer_tick.tick() => {
        let now = Instant::now();
        meter.tick(now);
        if audio_report.is_due(now) {
          audio_report_of(&mut capture, &mut sinks.mixer, &devices, maybe_processor.as_deref()).log();
        }
        engine.on_timer(now);
        if connection.is_out_of_time(now) {
          break Err(NativeCallError::ConnectionLost);
        }
        connection.watch_path(&mut engine, now);
        if let Some(direct) = maybe_direct.as_mut() {
          direct.on_timer(&mut engine, now);
        }
        // A capture the system ended (the share stopped from the OS indicator or menu bar, a
        // camera unplugged) ends its track, and a screen share takes the computer's sound with
        // it: nothing keeps sending after the user saw the share end. The app hears about it, so
        // the UI doesn't show the camera or share on any more.
        for (kind, end) in sinks.video.ended_kinds() {
          sinks.video.stop(&mut engine, &kind);
          if kind == VideoTrackKind::Screen {
            stop_screen_audio(&mut engine, &mut maybe_screen_audio);
          }
          // The app may have stopped listening; the call goes on.
          let _ = sinks.events.send(CallEngineEvent::OwnVideoEnded { kind, end });
        }
        // The SFU stopped our screen sound (a host's "mute all"): stop capturing it too.
        if maybe_screen_audio.is_some() && !engine.is_sharing_screen_audio() {
          stop_screen_audio(&mut engine, &mut maybe_screen_audio);
        }
        sinks.video.collect_stopped();
        sinks.video.govern_shares(&mut engine, now);
        sinks.video.log_counts(now);
        sinks.judge_receive_load(&mut engine, now);
        for event in sinks.video.judge_captures(now) {
          // The viewers learn it from the track's frames (#1805).
          match &event {
            CallEngineEvent::CaptureStalled { kind, .. } => engine.set_own_capture_stalled(kind, true),
            CallEngineEvent::CaptureRecovered(kind) => engine.set_own_capture_stalled(kind, false),
            _ => {},
          }
          // The app may have stopped listening; the call goes on.
          let _ = sinks.events.send(event);
        }
      },
      Some((kind, frame)) = encoded_rx.recv() => sinks.video.send(&mut engine, &kind, &frame, Instant::now()),
      fetched = fetched_trust(&mut maybe_trust_fetch) => {
        maybe_trust_fetch = None;
        if let Err(error) = apply_trust(&mut engine, maybe_direct.as_mut(), fetched) {
          break Err(error.into());
        }
      },
      started = started_video(&mut sinks.video.maybe_starting) => {
        if let Some(starting) = sinks.video.maybe_starting.take() {
          sinks.video.on_started(&mut engine, &encoded_tx, starting, started);
        }
      },
      maybe_command = commands.recv() => {
        match maybe_command {
          Some(Command::Mute(is_muted)) => {
            engine.set_muted(is_muted);
            capture.set_muted(is_muted);
          },
          Some(Command::MoveHere) => engine.move_here(),
          Some(Command::Reaction(reaction)) => engine.send_reaction(reaction, Instant::now()),
          Some(Command::Hand(is_raised)) => engine.set_hand_raised(is_raised),
          Some(Command::Deafen(is_deafened)) => {
            engine.set_deafened(is_deafened);
            sinks.mixer.set_deafened(is_deafened);
          },
          Some(Command::SwitchAudio { source: new_source, sink, done }) => {
            // Open the new devices before closing the old ones, so a failure changes nothing.
            // The mute stays: it lives in the engine and the capture pipeline, not the device.
            // A device picked just as it went away fails, and the call keeps the old one.
            let (kept, result) = switch_devices(devices, &new_source, &sink, maybe_monitor.clone());
            devices = kept;
            let result = result.map(|()| {
                source = new_source;
                meter.restart();
                // The app may have stopped listening; the call goes on.
                let _ = sinks.events.send(CallEngineEvent::AudioDevicesSwitched);
                sinks.is_forwarding_audio = sink.is_frames();
                if let Some(processor) = &maybe_processor {
                  processor.set_platform_processed(devices.is_platform_processed);
                }
              });
            if let Err(error) = &result {
              warn!(%error, "switching audio devices failed");
            }
            // The caller may have given up waiting.
            let _ = done.send(result);
          },
          Some(Command::Video(command)) => handle_video(&mut engine, &mut sinks.video, &encoded_tx, command),
          Some(Command::StartScreenAudio(capture, done)) => {
            stop_screen_audio(&mut engine, &mut maybe_screen_audio);
            let result = start_screen_audio(capture).map(|screen_audio| {
              maybe_screen_audio = Some(screen_audio);
              engine.publish_screen_audio();
            });
            if let Err(error) = &result {
              warn!(%error, "sharing the computer's sound failed");
            }
            // The caller may have given up waiting.
            let _ = done.send(result);
          },
          Some(Command::StopScreenAudio) => stop_screen_audio(&mut engine, &mut maybe_screen_audio),
          Some(Command::NetworkChanged) => {
            let now = Instant::now();
            connection.on_network_changed(now);
            if let Some(direct) = maybe_direct.as_mut() {
              direct.on_network_changed(&mut engine, now);
            }
          },
          Some(Command::SetStatusCues(status_cues)) => sinks.cues.set_setting(status_cues),
          Some(Command::SetPresenceCues(cues)) => sinks.cues.set_presence(cues),
          Some(Command::LobbyWaiting) => sinks.cues.lobby_waiting(),
          Some(Command::Ringback(maybe_volume_percent)) => sinks.ringback.set(maybe_volume_percent),
          Some(Command::DirectConnections(does_allow)) => {
            if let Some(direct) = maybe_direct.as_mut() {
              direct.set_user_allows(does_allow, &mut engine, Instant::now());
            }
          },
          #[cfg(feature = "captions")]
          Some(Command::Captions(maybe_tap)) => sinks.mixer.set_caption_tap(maybe_tap),
          Some(Command::Recording(maybe_new)) => {
            engine.set_recording(maybe_new.as_ref().map(|(_, rule)| *rule));
            maybe_recording = maybe_new.map(|(sink, _)| sink);
          },
          Some(Command::StartRecordingNow) => engine.start_recording_now(),
          Some(Command::AnswerRecording { recorder, is_allowed }) => {
            engine.answer_recordings_of(recorder, is_allowed);
          },
          #[cfg(feature = "call-view")]
          Some(Command::VideoStats(done)) => {
            let at_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
            let mut report = engine.video_stats(at_ms);
            report.maybe_rtt_ms = connection
              .maybe_link
              .as_ref()
              .and_then(Link::rtt)
              .map(|rtt| u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX));
            report.maybe_media_path = Some(media_path(maybe_direct.as_ref()));
            sinks.video.add_sender_stats(&mut report);
            sinks.video.remote.add_decoding_stats(&mut report);
            // The caller may have given up waiting.
            let _ = done.send(report);
          },
          Some(Command::HangUp(farewell)) => {
            maybe_farewell = Some(farewell);
            break Ok(());
          },
          Some(Command::Leave) | None => break Ok(()),
        }
      },
    }
    if let Some(direct) = maybe_direct.as_mut() {
      direct.sync(&mut engine, Instant::now());
    }
    if let Err(error) = sinks.flush(&mut engine, &mut capture, connection.sending_link()) {
      break Err(error);
    }
    if engine.take_roster_request()
      && let Some(source) = &config.maybe_trust_source
    {
      info!("a device the call's roster doesn't have yet: asking the client core");
      maybe_trust_fetch = Some(source.fetch());
    }
    // While the voice goes over the direct path alone (#127), a peer removed from the
    // conversation meanwhile must leave the roster: the trusted devices are fetched again.
    if maybe_trust_fetch.is_none()
      && let Some(source) = &config.maybe_trust_source
      && engine.take_bridge_trust_request(Instant::now())
    {
      debug!("checking the call's devices while away from the SFU");
      maybe_trust_fetch = Some(source.fetch());
    }
    // Refused (locked call, removed user), ended by the host, or taken over by another
    // connection of this device: nothing to rejoin.
    if engine.is_over() {
      break Ok(());
    }
    if let Some(retry_after) = engine.take_join_refusal() {
      connection.refused(&mut engine, retry_after, Instant::now());
    }
    connection.settle(&engine, Instant::now());
    connection.plan_switch(&engine, Instant::now());
  };

  if let Some(mut screen_audio) = maybe_screen_audio {
    screen_audio.capture.stop();
  }
  if let Some(mut direct) = maybe_direct.take() {
    direct.close();
  }
  // Left before a last sound plays: the SFU frees the slot, and the other side of a 1:1 call hears
  // of the end without waiting for it.
  connection.close();
  match (&result, maybe_farewell) {
    (Err(NativeCallError::ConnectionLost), _) => sinks.play_to_end(CallCue::ConnectionLost, &devices).await,
    (Ok(()), Some(Farewell::HangUp)) => sinks.play_to_end(CallCue::HungUp, &devices).await,
    (Ok(()), Some(Farewell::RingEnd { tone, volume_percent })) => {
      sinks.ringback.play_end(tone, volume_percent);
      sinks.play_ring_end(&devices).await;
    },
    _ => {},
  }
  devices.close();
  sinks.video.finish_stopping().await;
  let mut stats = sinks.stats;
  let video = sinks.video.totals();
  (stats.camera, stats.screen) = (video.camera, video.screen);
  stats.maybe_privacy_code = engine.privacy_code();
  stats.encryption = engine.encryption_stats();
  info!(?stats, "call ended");
  result.map(|()| stats)
}

/// The call's connection to the SFU: the current link, and the way back after losing it.
struct CallConnection {
  maybe_link: Option<Link>,
  /// Lost links, kept open until the call is back: dropping one closes it, which the SFU would
  /// take for a deliberate leave and free the slot (it keeps it only for lost connections).
  lost_links: Vec<Link>,
  /// Tries to move the call to QUIC that were still running when the link was lost, kept like the
  /// lost links (#1338).
  lost_tries: Vec<LostTry>,
  monitor: PathMonitor,
  route: RouteWatch,
  maybe_schedule: Option<ReconnectSchedule>,
  /// Pauses rejoins when the call keeps dropping right after each one.
  pacer: RejoinPacer,
  maybe_attempt: Option<JoinHandle<Result<(Link, JoinTicket), NativeCallError>>>,
  /// The ticket of the current (or last) connection.
  ticket: JoinTicket,
  /// Accepted on every connection besides the ticket's certificates.
  maybe_pinned_hash: Option<[u8; 32]>,
  resilience: ResilienceConfig,
  maybe_ticket_source: Option<Arc<dyn JoinTicketSource>>,
  maybe_fallback_opener: Option<Arc<dyn FallbackOpener>>,
  /// What the current (or last) link went over: a rejoin needn't wait for QUIC if that was the
  /// fallback.
  transport: CallTransport,
  /// Back to QUIC without a rejoin while on the fallback (#1309).
  switch: SwitchBack,
}

/// Moving a call on the fallback back to QUIC without a rejoin (#1309).
#[derive(Default)]
struct SwitchBack {
  /// When to try next; `None` while the call isn't on the fallback, or can't move.
  maybe_schedule: Option<QuicRetrySchedule>,
  maybe_try: Option<JoinHandle<SwitchTry>>,
  /// The QUIC link the SFU moved the session to, while the fallback still brings what was queued
  /// for it; and since when.
  maybe_moving: Option<(Link, Instant)>,
  /// The last try's link whose answer didn't come in time: the SFU may have moved the session to it
  /// all the same, which the fallback's close would tell. Kept open until the next try, or until a
  /// rejoin is back in the call.
  maybe_unanswered: Option<Link>,
  /// The SFU doesn't know `switch` (it is from before #1309): no more tries in this call.
  is_unsupported: bool,
}

/// What a try to move the call to QUIC came to.
type SwitchTry = Result<SwitchedLink, SwitchError>;

/// A try to move the call to QUIC that was still running when the link was lost (#1338). The SFU
/// may have moved the session to it in that moment: dropping its connection would read as a leave,
/// and the rejoin would be a fresh join (the others would see a leave and a join, and DAVE would
/// re-key). So it runs on, and the link it brings is kept open like the lost ones until the rejoin
/// is back in the call. Dropping this ends the try and closes that link.
struct LostTry {
  running: AbortHandle,
  /// Holds the link the try brought, if it brought one (not read any more).
  kept: JoinHandle<Option<Link>>,
}

/// A QUIC connection the SFU moved the session to.
struct SwitchedLink {
  link: Link,
  /// The datagrams that came before the SFU's answer, for the engine.
  early: Vec<ReadDatagram>,
}

/// Why a try to move the call to QUIC didn't.
#[derive(Debug, Error)]
enum SwitchError {
  #[error("QUIC didn't connect: {0}")]
  Connect(NativeCallError),
  /// It doesn't know `switch`.
  #[error("the SFU can't move a session")]
  Unsupported,
  #[error("the SFU refused the switch: {0:?}")]
  Refused(ErrorCode),
  /// Nothing came in time. The SFU may have moved the session all the same: the link stays open
  /// until the call is sure (it reads the fallback up to its close, or rejoins).
  #[error("no answer to the switch")]
  NoAnswer(Box<Link>),
}

/// What a new link needs besides its ticket.
#[derive(Clone)]
struct LinkTarget {
  maybe_pinned_hash: Option<[u8; 32]>,
  resilience: ResilienceConfig,
  maybe_opener: Option<Arc<dyn FallbackOpener>>,
  current: CallTransport,
}

/// Notices when the local address the system would send from toward the SFU changes (another
/// interface, a new network), for platforms that don't tell the app (desktops). Mobile apps report
/// changes themselves, earlier.
#[derive(Debug)]
struct RouteWatch {
  maybe_local_ip: Option<IpAddr>,
  maybe_checked_at: Option<Instant>,
}

/// One connection with its signaling; reader tasks feed [`LinkInput`]s.
struct Link {
  path: LinkPath,
  signal_out: mpsc::UnboundedSender<CallClientMessage>,
  inputs: mpsc::UnboundedReceiver<LinkInput>,
  tasks: Vec<JoinHandle<()>>,
}

/// What a link runs over.
enum LinkPath {
  Quic {
    /// The connection's own endpoint, for moving it to a new socket.
    endpoint: Endpoint<Client>,
    connection: Connection,
    /// Media goes through its queue, which drops what a narrow uplink would deliver too late.
    sender: QuicSender,
    /// The own audio's connection, once the SFU offered one (#2141).
    voice: Arc<VoiceLink>,
  },
  /// The WebSocket fallback. Its writer task isn't among the link's tasks: it stays to send the
  /// close, and ends with the socket.
  Fallback {
    sender: FallbackSender,
    /// Frames read so far: the path's sign of life.
    received: Arc<AtomicU64>,
    /// The own audio's connection, once the SFU offered one (#1979).
    audio: Arc<AudioLink>,
  },
}

/// What happened to the call's connection.
enum ConnectionEvent {
  Input(LinkInput),
  /// Time for the next rejoin attempt.
  AttemptDue,
  AttemptFinished(Result<(Link, JoinTicket), NativeCallError>),
  /// Time to try QUIC again from the fallback (#1309).
  SwitchDue,
  /// A QUIC connection the SFU moved the session to, or why not.
  SwitchTried(SwitchTry),
}

/// What arrives on a link.
enum LinkInput {
  Signal(CallServerMessage),
  Datagram(ReadDatagram),
  /// The session's secret for a second connection (`audio_socket`): the direct path's `reflect`
  /// names it too (#127).
  SessionSecret {
    secret: Base64Bytes,
    /// The SFU's second port that only reflects, if it has one: hard NATs show there.
    maybe_reflect_port: Option<u16>,
  },
  Ended(LinkEnd),
}

/// A datagram as the connection's reader got it.
struct ReadDatagram {
  bytes: Bytes,
  /// When it was read, before it waited for the call task: the engine weighs its arrival by this,
  /// so a busy call loop isn't taken for a congested downlink (#1775).
  read_at: Instant,
}

/// How a link ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkEnd {
  /// The SFU closed it on purpose (host control, rejected join): the call is over.
  Closed,
  /// It broke (timeout, reset, silent path): rejoin.
  Lost,
  /// The SFU is shutting down (a restart, a deploy): rejoin, after a random part of a short
  /// spread so the restarted SFU doesn't get every client at once.
  GoingAway,
  /// The SFU moved the session to another connection (#1309): everything queued for this one came
  /// before the close.
  Switched,
}

impl CallConnection {
  fn new(config: &NativeCallConfig, link: Link, now: Instant) -> Self {
    let transport = link.transport();
    Self {
      maybe_link: Some(link),
      lost_links: Vec::new(),
      lost_tries: Vec::new(),
      monitor: PathMonitor::new(now),
      route: RouteWatch::new(),
      maybe_schedule: None,
      pacer: RejoinPacer::default(),
      maybe_attempt: None,
      ticket: JoinTicket {
        sfu_url: config.sfu_url.clone(),
        token: config.token.clone(),
        certificate_hashes: config.certificate_hashes.clone(),
        maybe_fallback_url: config.maybe_fallback_url.clone(),
      },
      maybe_pinned_hash: config.maybe_certificate_hash,
      resilience: config.resilience,
      maybe_ticket_source: config.maybe_ticket_source.clone(),
      maybe_fallback_opener: config.maybe_fallback_opener.clone(),
      transport,
      switch: SwitchBack::default(),
    }
  }

  /// The next input of the current link (or the next step of moving it to QUIC), or else the next
  /// step of rejoining; pending while there is nothing to wait for.
  async fn next_event(&mut self) -> ConnectionEvent {
    if let Some(link) = &mut self.maybe_link {
      tokio::select! {
        maybe_input = link.inputs.recv() => {
          return ConnectionEvent::Input(maybe_input.unwrap_or(LinkInput::Ended(LinkEnd::Lost)));
        },
        event = self.switch.next_event() => return event,
      }
    }
    if let Some(attempt) = &mut self.maybe_attempt {
      let result = attempt.await.unwrap_or(Err(NativeCallError::TaskEnded));
      self.maybe_attempt = None;
      return ConnectionEvent::AttemptFinished(result);
    }
    match &self.maybe_schedule {
      Some(schedule) => {
        tokio::time::sleep_until(tokio::time::Instant::from_std(schedule.next_attempt_at())).await;
        ConnectionEvent::AttemptDue
      },
      None => std::future::pending().await,
    }
  }

  /// The link broke: media pauses and rejoining starts.
  fn lose(&mut self, engine: &mut CallEngine, now: Instant) {
    let Some(link) = self.maybe_link.take() else {
      return;
    };
    warn!("lost the connection to the call, rejoining");
    link.stop_reading();
    self.lost_links.push(link);
    // So may be the one a try still running brings: it runs on instead of being aborted.
    if let Some(running) = self.switch.maybe_try.take() {
      self.lost_tries.push(LostTry::keep(running));
    }
    // A link the session may have moved to is the SFU's slot as well: kept open, as lost ones are.
    for moving in self.switch.stop() {
      moving.stop_reading();
      self.lost_links.push(moving);
    }
    let was_in_call = engine.is_in_call();
    engine.connection_lost(now);
    let resilience = self.resilience;
    let pacer = &mut self.pacer;
    let schedule = self.maybe_schedule.get_or_insert_with(|| {
      let grace = engine
        .maybe_reconnect_grace()
        .unwrap_or(resilience.default_reconnect_grace);
      let mut schedule = ReconnectSchedule::new(now, grace);
      schedule.pause_first_attempt(now, pacer.on_lost(now, &resilience));
      schedule
    });
    if !was_in_call {
      schedule.count_lost_before_joining(1, now, &resilience);
    }
  }

  /// The SFU turned the join away for now (#1227), or a resumed DAVE group failed its checks: the
  /// link is of no use any more, and the next attempt waits as long as asked (not at all after a
  /// failed resume). The call goes on.
  fn refused(&mut self, engine: &mut CallEngine, retry_after: Duration, now: Instant) {
    info!(?retry_after, "joining the call again on a new connection");
    self.lose(engine, now);
    if let Some(schedule) = &mut self.maybe_schedule {
      schedule.on_join_refused(now, retry_after, &self.resilience);
    }
  }

  /// The SFU is going away: rejoin like after a loss, the first attempt spread a little.
  fn lose_to_going_away(&mut self, engine: &mut CallEngine, now: Instant) {
    info!("the SFU is going away, rejoining");
    self.lose(engine, now);
    if let Some(schedule) = &mut self.maybe_schedule {
      schedule.spread_first_attempt(now, &self.resilience);
    }
  }

  /// Reads the path's packet count; a path silent for too long (or after a network change) is
  /// lost.
  fn watch_path(&mut self, engine: &mut CallEngine, now: Instant) {
    let Some(link) = &self.maybe_link else {
      return;
    };
    if self
      .switch
      .maybe_moving
      .as_ref()
      .is_some_and(|(_, since)| now.saturating_duration_since(*since) >= SWITCH_DRAIN_TIMEOUT)
    {
      warn!("the fallback didn't bring what was queued for it after the move to QUIC");
      self.lose(engine, now);
      return;
    }
    self.monitor.on_received_packets(link.received_packets(), now);
    // A TCP connection can't move: on another route it goes silent, and the check below sees that.
    if let Some(remote) = link.maybe_quic_remote()
      && self.route.is_due(now)
    {
      let maybe_local_ip = local_route_to(remote);
      if self.route.on_route(maybe_local_ip, now) {
        debug!("the route to the SFU changed");
        self.migrate(now);
      }
    }
    if self.monitor.check(now, &self.resilience) == PathState::Dead {
      self.lose(engine, now);
    }
  }

  fn on_network_changed(&mut self, now: Instant) {
    debug!("network changed");
    if self.maybe_link.is_some() {
      self.migrate(now);
    } else if let Some(schedule) = &mut self.maybe_schedule {
      // A network is back: an attempt still waiting on the old one starts over on it, without
      // waiting for the back-off.
      if let Some(attempt) = self.maybe_attempt.take() {
        attempt.abort();
      }
      schedule.hurry(now);
    }
  }

  /// Moves the connection to a fresh socket for the new network; the path then has to show it
  /// works within the handover timeout. A socket that can't be bound (no network at all right
  /// now) leaves the old one in place: the handover check decides.
  fn migrate(&mut self, now: Instant) {
    if let Some(link) = &self.maybe_link {
      match link.rebind() {
        Ok(Some(local_addr)) => debug!(%local_addr, "moved the call connection to a new socket"),
        Ok(None) => {},
        Err(error) => warn!(%error, "could not move the call connection to a new socket"),
      }
    }
    self.monitor.on_network_changed(now, &self.resilience);
  }

  fn start_attempt(&mut self) {
    let maybe_fetch = self.maybe_ticket_source.as_ref().map(|source| source.fetch());
    let fallback = self.ticket.clone();
    let target = LinkTarget {
      maybe_pinned_hash: self.maybe_pinned_hash,
      resilience: self.resilience,
      maybe_opener: self.maybe_fallback_opener.clone(),
      current: self.transport,
    };
    self.maybe_attempt = Some(tokio::spawn(rejoin_attempt(
      maybe_fetch,
      fallback,
      move |ticket: JoinTicket| async move { target.connect(ticket).await },
    )));
  }

  /// A new connection is up: rejoin on it.
  fn resume(&mut self, engine: &mut CallEngine, link: Link, ticket: JoinTicket, now: Instant) {
    info!(attempts = self.attempts(), "connected again, rejoining the call");
    self.transport = link.transport();
    self.maybe_link = Some(link);
    self.monitor = PathMonitor::new(now);
    self.route = RouteWatch::new();
    engine.rejoin(ticket.token.clone(), now);
    self.ticket = ticket;
  }

  fn on_failed_attempt(&mut self, error: &NativeCallError, now: Instant) {
    debug!(%error, "rejoin attempt failed");
    if let Some(schedule) = &mut self.maybe_schedule {
      schedule.on_failed_attempt(now, &self.resilience);
    }
  }

  /// Once the engine is back in the call, the rejoin is over.
  fn settle(&mut self, engine: &CallEngine, now: Instant) {
    if self.maybe_schedule.is_some() && self.maybe_link.is_some() && engine.is_in_call() {
      self.maybe_schedule = None;
      self.pacer.on_back(now);
      // The slot is on the new connection now; the SFU no longer cares about the old ones.
      self.lost_links.clear();
      self.lost_tries.clear();
      info!("back in the call");
    }
  }

  /// Rejoining took longer than the SFU keeps the slot.
  fn is_out_of_time(&self, now: Instant) -> bool {
    self
      .maybe_schedule
      .as_ref()
      .is_some_and(|schedule| schedule.has_expired(now))
  }

  fn attempts(&self) -> u32 {
    self
      .maybe_schedule
      .as_ref()
      .map_or(0, ReconnectSchedule::attempts)
  }

  /// Where the engine's output goes: the link the session moved to as soon as the SFU said so
  /// (#1309), while the fallback is still read up to its close.
  fn sending_link(&self) -> Option<&Link> {
    match &self.switch.maybe_moving {
      Some((link, _)) => Some(link),
      None => self.maybe_link.as_ref(),
    }
  }

  /// Keeps QUIC tries planned while the call is on the fallback and in it, and the SFU gave a
  /// secret to move it with; none otherwise.
  fn plan_switch(&mut self, engine: &CallEngine, now: Instant) {
    let may_try = self.transport == CallTransport::Fallback
      && self.maybe_link.is_some()
      && self.maybe_schedule.is_none()
      && engine.maybe_switch_secret().is_some()
      && !self.switch.is_unsupported;
    if !may_try {
      if self.switch.maybe_try.is_none() && self.switch.maybe_moving.is_none() {
        self.switch.maybe_schedule = None;
      }
      return;
    }
    if self.switch.maybe_schedule.is_none() {
      debug!("on the fallback: QUIC is tried again later");
      self.switch.maybe_schedule = Some(QuicRetrySchedule::new(now, &self.resilience));
    }
  }

  /// Time for a QUIC try (#1309): a connection to the ticket's SFU that asks to take the session
  /// over.
  fn start_switch(&mut self, engine: &CallEngine) {
    let maybe_secret = engine.maybe_switch_secret().cloned();
    let is_due = self.transport == CallTransport::Fallback
      && self.maybe_link.is_some()
      && self.switch.maybe_try.is_none()
      && self.switch.maybe_moving.is_none();
    let (Some(secret), true) = (maybe_secret, is_due) else {
      // Planned again once it may try.
      self.switch.maybe_schedule = None;
      return;
    };
    debug!("trying QUIC again");
    // A minute or more ago: had the SFU moved the session to it, the fallback would have closed.
    self.switch.maybe_unanswered = None;
    let hashes = accepted_hashes(self.maybe_pinned_hash, &self.ticket.certificate_hashes);
    let sfu_url = self.ticket.sfu_url.clone();
    let resilience = self.resilience;
    // Not due again while it runs: its end plans the next one.
    self.switch.maybe_try = Some(tokio::spawn(async move {
      try_switch(&sfu_url, &hashes, &resilience, secret).await
    }));
  }

  /// The SFU moved the session to `link` (#1309): the engine's output goes there from now on, and
  /// the fallback is read up to its close.
  fn begin_switch(&mut self, link: Link, now: Instant) {
    if self.maybe_link.is_none() {
      // Lost meanwhile: kept open like the lost link, for the rejoin.
      link.stop_reading();
      self.lost_links.push(link);
      return;
    }
    info!("QUIC gets through again: the call moves to it");
    self.switch.maybe_moving = Some((link, now));
  }

  /// The fallback closed after everything queued for it: the call goes on on QUIC. Returns the
  /// datagrams that came on QUIC before the SFU's answer, if they haven't gone to the engine yet.
  /// `None` if no move was under way (the SFU moved the session to a link this client gave up on):
  /// that is a loss.
  async fn finish_switch(&mut self, engine: &mut CallEngine, now: Instant) -> Option<Vec<ReadDatagram>> {
    let mut early = Vec::new();
    if self.switch.maybe_moving.is_none() {
      // The fallback's close can overtake the try's end, which is due by now: the SFU answered
      // on QUIC before it closed the fallback.
      let maybe_tried = match self.switch.maybe_try.take() {
        Some(running) => Some(
          running
            .await
            .unwrap_or(Err(SwitchError::Connect(NativeCallError::TaskEnded))),
        ),
        None => None,
      };
      match maybe_tried {
        Some(Ok(switched)) => {
          self.begin_switch(switched.link, now);
          early = switched.early;
        },
        Some(Err(error)) => {
          self.on_failed_switch(error, now);
          warn!("the SFU moved the call to a connection whose answer didn't come");
          return None;
        },
        None => {
          warn!("the SFU moved the call to a connection this client gave up on");
          return None;
        },
      }
    }
    let (link, _) = self.switch.maybe_moving.take()?;
    if let Some(old) = self.maybe_link.replace(link) {
      old.stop_reading();
      // The SFU reads it until this, for what was sent before the move.
      old.close_as_leave();
    }
    self.transport = CallTransport::Quic;
    self.monitor = PathMonitor::new(now);
    self.route = RouteWatch::new();
    self.switch.maybe_schedule = None;
    if let Some(unanswered) = self.switch.maybe_unanswered.take() {
      unanswered.close_as_leave();
    }
    engine.moved_to_another_path(now);
    info!("the call moved to QUIC");
    Some(early)
  }

  /// A QUIC try that didn't move the call.
  fn on_failed_switch(&mut self, error: SwitchError, now: Instant) {
    match error {
      SwitchError::Unsupported => {
        info!("the SFU can't move the call back to QUIC: it stays on the fallback");
        self.switch.is_unsupported = true;
        self.switch.maybe_schedule = None;
        return;
      },
      SwitchError::NoAnswer(link) => {
        debug!("no answer to the switch in time");
        // If the SFU moved the session after all, it is its slot: kept open, as lost links are.
        link.stop_reading();
        self.switch.maybe_unanswered = Some(*link);
      },
      error @ (SwitchError::Connect(_) | SwitchError::Refused(_)) => debug!(%error, "QUIC try failed"),
    }
    if let Some(schedule) = &mut self.switch.maybe_schedule {
      schedule.on_failed_try(now, &self.resilience);
    }
  }

  /// Leaves: the SFU frees the slot at once.
  /// Where the direct path asks for its reflexive address: the SFU of the current QUIC link (#127).
  fn reflect_target(&self, maybe_second_port: Option<u16>) -> Option<ReflectTarget> {
    let address = self.maybe_link.as_ref()?.maybe_quic_remote()?;
    Some(ReflectTarget {
      sfu_url: self.ticket.sfu_url.clone(),
      address,
      maybe_second: maybe_second_port.map(|port| SocketAddr::new(address.ip(), port)),
      certificate_hashes: accepted_hashes(self.maybe_pinned_hash, &self.ticket.certificate_hashes),
    })
  }

  fn close(mut self) {
    if let Some(attempt) = self.maybe_attempt {
      attempt.abort();
    }
    let moving = self.switch.stop();
    for link in self.maybe_link.into_iter().chain(moving).chain(self.lost_links) {
      link.stop_reading();
      link.close_as_leave();
    }
  }
}

impl LostTry {
  fn keep(running: JoinHandle<SwitchTry>) -> Self {
    let abort = running.abort_handle();
    let kept = tokio::spawn(async move {
      let link = match running.await {
        Ok(Ok(SwitchedLink { link, .. })) => link,
        Ok(Err(SwitchError::NoAnswer(link))) => *link,
        // Nothing the SFU could have moved the session to.
        Ok(Err(_)) | Err(_) => return None,
      };
      link.stop_reading();
      Some(link)
    });
    Self { running: abort, kept }
  }
}

impl Drop for LostTry {
  fn drop(&mut self) {
    self.running.abort();
    // A finished holder's link goes with its handle, right after this.
    self.kept.abort();
  }
}

impl SwitchBack {
  /// The end of the running try, or the time for the next; pending while the session moves, or
  /// while there is nothing to try.
  async fn next_event(&mut self) -> ConnectionEvent {
    if let Some(running) = &mut self.maybe_try {
      let result = running
        .await
        .unwrap_or(Err(SwitchError::Connect(NativeCallError::TaskEnded)));
      self.maybe_try = None;
      return ConnectionEvent::SwitchTried(result);
    }
    match (&self.maybe_moving, &self.maybe_schedule) {
      (None, Some(schedule)) => {
        tokio::time::sleep_until(tokio::time::Instant::from_std(schedule.next_try_at())).await;
        ConnectionEvent::SwitchDue
      },
      _ => std::future::pending().await,
    }
  }

  /// Stops trying (the link is gone, or the call ends); returns the links the session may have
  /// moved to. Whether the SFU can move sessions at all stays known.
  fn stop(&mut self) -> Vec<Link> {
    if let Some(running) = self.maybe_try.take() {
      running.abort();
    }
    self.maybe_schedule = None;
    let maybe_moving = self.maybe_moving.take().map(|(link, _)| link);
    maybe_moving
      .into_iter()
      .chain(self.maybe_unanswered.take())
      .collect()
  }
}

/// One try to move the call to QUIC (#1309): a connection to the SFU whose first message is
/// `switch` with `secret`. The SFU's `switched` makes it the call's; a refusal, or no answer within
/// [`ResilienceConfig::switch_answer_timeout`], keeps the call where it is. Media may come before the
/// answer (the SFU sends it on the new link at once): it goes back with the link.
/// The call's sound player: the status sounds, and the presence sounds where the app set them up.
fn cue_player(config: &NativeCallConfig) -> CuePlayer {
  let player = CuePlayer::new(config.status_cues);
  match &config.maybe_presence {
    Some(setup) => player.with_presence(setup.tracker(config.engine.user_id)),
    None => player,
  }
}

async fn try_switch(
  sfu_url: &str,
  certificate_hashes: &[[u8; 32]],
  resilience: &ResilienceConfig,
  secret: Base64Bytes,
) -> SwitchTry {
  let mut link = Link::open(sfu_url, certificate_hashes, resilience)
    .await
    .map_err(SwitchError::Connect)?;
  if link
    .signal_out
    .send(CallClientMessage::Switch { secret })
    .is_err()
  {
    return Err(SwitchError::Connect(NativeCallError::TaskEnded));
  }
  let mut early = Vec::new();
  let answer = async {
    loop {
      match link.inputs.recv().await {
        Some(LinkInput::Datagram(datagram)) => {
          if early.len() < MAX_EARLY_DATAGRAMS {
            early.push(datagram);
          }
        },
        // The direct path reflects with the secret the SFU sends after the switch.
        Some(LinkInput::SessionSecret { .. }) => {},
        other => return other,
      }
    }
  };
  let answer = tokio::time::timeout(resilience.switch_answer_timeout, answer).await;
  match answer {
    Ok(Some(LinkInput::Signal(CallServerMessage::Switched))) => Ok(SwitchedLink { link, early }),
    // What an SFU from before says to anything but `join`.
    Ok(Some(LinkInput::Signal(CallServerMessage::Error { error })))
      if error.error_code == ErrorCode::ProtocolViolation =>
    {
      Err(SwitchError::Unsupported)
    },
    Ok(Some(LinkInput::Signal(CallServerMessage::Error { error }))) => {
      Err(SwitchError::Refused(error.error_code))
    },
    Ok(_) => Err(SwitchError::Connect(NativeCallError::Connect(
      "the SFU closed the connection without an answer".into(),
    ))),
    Err(_) => Err(SwitchError::NoAnswer(Box::new(link))),
  }
}

impl RouteWatch {
  fn new() -> Self {
    Self {
      maybe_local_ip: None,
      maybe_checked_at: None,
    }
  }

  fn is_due(&self, now: Instant) -> bool {
    self
      .maybe_checked_at
      .is_none_or(|checked_at| now.saturating_duration_since(checked_at) >= ROUTE_CHECK_INTERVAL)
  }

  /// Records the local address of the current route; returns whether it changed from a known one
  /// (no route at all counts as a change too: the network went away).
  fn on_route(&mut self, maybe_local_ip: Option<IpAddr>, now: Instant) -> bool {
    let is_first = self.maybe_checked_at.is_none();
    self.maybe_checked_at = Some(now);
    let has_changed = !is_first && maybe_local_ip != self.maybe_local_ip;
    self.maybe_local_ip = maybe_local_ip;
    has_changed
  }
}

/// The local address the system would send from toward `remote`: connecting a UDP socket picks
/// the route without sending anything.
fn local_route_to(remote: SocketAddr) -> Option<IpAddr> {
  // Dual-stack sockets show IPv4 peers as IPv4-mapped; look the route up in their own family.
  let remote = SocketAddr::new(remote.ip().to_canonical(), remote.port());
  let unspecified: IpAddr = match remote {
    SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
    SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
  };
  let socket = UdpSocket::bind(SocketAddr::new(unspecified, 0)).ok()?;
  socket.connect(remote).ok()?;
  Some(socket.local_addr().ok()?.ip())
}

impl std::fmt::Debug for Link {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Link")
      .field("transport", &self.transport())
      .finish_non_exhaustive()
  }
}

impl Drop for Link {
  /// A QUIC connection goes with its last handle. A socket's writer runs on by itself, so a link
  /// that lost the race for the connection, or isn't needed any more, says so; a close frame the
  /// peer never reads is no harm.
  fn drop(&mut self) {
    match &self.path {
      LinkPath::Fallback { sender, .. } => {
        sender.close(LEAVE, b"leave");
        self.stop_reading();
      },
      // Its reader holds no strong handle: the voice connection ends with the link.
      LinkPath::Quic { voice, .. } => voice.close(),
    }
  }
}

impl LinkTarget {
  /// A link to the ticket's SFU: QUIC, and the fallback next to it if the ticket offers one and QUIC
  /// is late or fails. Without one, exactly what QUIC does.
  async fn connect(&self, ticket: JoinTicket) -> Result<Link, NativeCallError> {
    let hashes = accepted_hashes(self.maybe_pinned_hash, &ticket.certificate_hashes);
    let quic = Link::open(&ticket.sfu_url, &hashes, &self.resilience);
    let Some(fallback_url) = &ticket.maybe_fallback_url else {
      return quic.await;
    };
    let starts = tokio::time::sleep(fallback_delay(self.current, &self.resilience));
    let fallback = Link::open_fallback(
      fallback_url,
      &ticket.token,
      self.maybe_opener.as_ref(),
      &self.resilience,
    );
    let (link, transport) = connect_preferring_quic(quic, starts, fallback).await?;
    if transport == CallTransport::Fallback {
      info!("QUIC didn't connect, the call runs on the fallback");
    }
    Ok(link)
  }
}

impl Link {
  /// Opens the WebSocket fallback, with the join token in the upgrade for the SFU to check before it
  /// (#1297). Nothing goes over it before the call joins, as on QUIC.
  async fn open_fallback(
    url: &str,
    token: &str,
    maybe_opener: Option<&Arc<dyn FallbackOpener>>,
    resilience: &ResilienceConfig,
  ) -> Result<Self, NativeCallError> {
    if !is_allowed_url(url) {
      return Err(NativeCallError::Connect(
        "the call socket's address must use TLS".into(),
      ));
    }
    let protocols = fallback_protocols(token);
    let opening = match maybe_opener {
      // The session's socket carries video too: unmarked.
      Some(opener) => opener.open(url, &protocols, TrafficClass::BestEffort),
      None => LoopbackOpener.open(url, &protocols, TrafficClass::BestEffort),
    };
    let socket = opening.await.map_err(NativeCallError::Connect)?;
    let sender = FallbackSender::new(MediaQueueConfig::default());
    let received = Arc::new(AtomicU64::new(0));
    let (signal_out, signal_out_rx) = mpsc::unbounded_channel::<CallClientMessage>();
    let (input_tx, inputs) = mpsc::unbounded_channel();
    let writer_config = WriterConfig {
      ping_interval: resilience.echo_interval,
      write_timeout: FALLBACK_WRITE_TIMEOUT,
    };
    let audio = Arc::new(AudioLink::new(
      url,
      protocols.to_vec(),
      maybe_opener.cloned(),
      writer_config,
    ));
    tokio::spawn(run_writer(
      socket.sink,
      SignalFrames(signal_out_rx),
      sender.clone(),
      writer_config,
    ));
    let reader = tokio::spawn(read_fallback(
      socket.stream,
      Arc::clone(&received),
      sender.clone(),
      Arc::clone(&audio),
      input_tx,
    ));
    Ok(Self {
      path: LinkPath::Fallback {
        sender,
        received,
        audio,
      },
      signal_out,
      inputs,
      tasks: vec![reader],
    })
  }

  /// Connects to the SFU and opens the signaling stream.
  async fn open(
    sfu_url: &str,
    certificate_hashes: &[[u8; 32]],
    resilience: &ResilienceConfig,
  ) -> Result<Self, NativeCallError> {
    let (endpoint, connection) = connect(sfu_url, certificate_hashes, resilience).await?;
    let voice = Arc::new(VoiceLink::new(
      sfu_url,
      connection.remote_address(),
      certificate_hashes,
      *resilience,
    ));
    let (send, recv) = connection
      .open_bi()
      .await
      .map_err(|error| NativeCallError::Connect(error.to_string()))?
      .await
      .map_err(|error| NativeCallError::Connect(error.to_string()))?;
    let (signal_out, signal_out_rx) = mpsc::unbounded_channel::<CallClientMessage>();
    let (input_tx, inputs) = mpsc::unbounded_channel();
    let tasks = vec![
      tokio::spawn(write_signaling(send, signal_out_rx)),
      tokio::spawn(read_signaling(
        recv,
        connection.clone(),
        Arc::downgrade(&voice),
        input_tx.clone(),
      )),
      tokio::spawn(read_datagrams(connection.clone(), input_tx)),
    ];
    let sender = QuicSender::spawn(connection.clone(), SendQueueConfig::uplink());
    Ok(Self {
      path: LinkPath::Quic {
        endpoint,
        connection,
        sender,
        voice,
      },
      signal_out,
      inputs,
      tasks,
    })
  }

  /// Switches the connection to a fresh wildcard socket of the current one's family (dual-stack
  /// for IPv6, as the first one); returns its local address.
  ///
  /// `None` on the fallback, whose TCP connection can't move.
  fn rebind(&self) -> std::io::Result<Option<SocketAddr>> {
    let LinkPath::Quic { endpoint, voice, .. } = &self.path else {
      return Ok(None);
    };
    voice.rebind();
    let current = endpoint.local_addr()?;
    let socket = bind_wildcard(current.is_ipv6())?;
    let local_addr = socket.local_addr()?;
    endpoint.rebind(socket)?;
    Ok(Some(local_addr))
  }

  fn transport(&self) -> CallTransport {
    match &self.path {
      LinkPath::Quic { .. } => CallTransport::Quic,
      LinkPath::Fallback { .. } => CallTransport::Fallback,
    }
  }

  /// Packets (QUIC) or frames (the fallback) received so far.
  fn received_packets(&self) -> u64 {
    match &self.path {
      LinkPath::Quic { connection, .. } => connection.quic_connection().stats().udp_rx.datagrams,
      LinkPath::Fallback { received, .. } => received.load(Ordering::Relaxed),
    }
  }

  fn maybe_quic_remote(&self) -> Option<SocketAddr> {
    match &self.path {
      LinkPath::Quic { connection, .. } => Some(connection.remote_address()),
      LinkPath::Fallback { .. } => None,
    }
  }

  /// QUIC measures it; on the fallback, the SFU's answers to the client's pings time it.
  #[cfg(feature = "call-view")]
  fn rtt(&self) -> Option<Duration> {
    match &self.path {
      LinkPath::Quic { connection, .. } => Some(connection.rtt()),
      LinkPath::Fallback { sender, .. } => sender.round_trip(),
    }
  }

  /// Unreliable by design: a queue drops the datagram when it waited too long or didn't fit. The own
  /// audio takes its own connection where there is one (#1979, #2141).
  fn send_datagram(&self, bytes: &[u8]) {
    match &self.path {
      LinkPath::Quic { sender, voice, .. } => {
        if !(is_audio(bytes) && voice.try_send(bytes)) {
          sender.send_datagram(bytes);
        }
      },
      LinkPath::Fallback { sender, audio, .. } => {
        if !(is_audio(bytes) && audio.try_send(bytes)) {
          sender.send_datagram(bytes);
        }
      },
    }
  }

  /// Drops the video waiting in the session connection's queue: the own video stopped for the
  /// voice (#1889). The fallback's pacer measures its uplink and holds nothing back for long.
  fn drop_queued_video(&self) {
    if let LinkPath::Quic { sender, .. } = &self.path {
      sender.drop_queued_video();
    }
  }

  fn close_as_leave(&self) {
    match &self.path {
      LinkPath::Quic {
        connection, voice, ..
      } => {
        voice.close();
        connection.close(LEAVE.into(), b"leave");
      },
      LinkPath::Fallback { sender, audio, .. } => {
        audio.close();
        sender.close(LEAVE, b"leave");
      },
    }
  }

  fn stop_reading(&self) {
    for task in &self.tasks {
      task.abort();
    }
  }
}

/// Measures the link to the SFU before the call (#1969) over QUIC, as the browser does
/// (`call_web::measure_link`): `None` when nothing came of it (no connection, an SFU that takes no
/// tickets, a refused ticket). It ends within [`LINK_PROBE_TIMEOUT`] of connecting; dropping the
/// future cancels it (the app went to the background, the network changed). The measurement's
/// lifetime is the apps' ([`NATIVE_PRIOR_LINK_MAX_AGE`]): they drop it when the network changes.
pub async fn measure_link(target: LinkProbeTarget, resilience: &ResilienceConfig) -> Option<PriorLink> {
  let (_endpoint, connection) = match connect(&target.sfu_url, &target.certificate_hashes, resilience).await {
    Ok(connected) => connected,
    Err(error) => {
      debug!(%error, "the link probe didn't connect");
      return None;
    },
  };
  let measured = tokio::time::timeout(
    LINK_PROBE_TIMEOUT + LINK_PROBE_TICK,
    run_link_probe(&connection, target.ticket),
  )
  .await
  .ok()
  .flatten();
  connection.close(0u32.into(), b"measured");
  measured.map(|prior| PriorLink {
    max_age: NATIVE_PRIOR_LINK_MAX_AGE,
    ..prior
  })
}

/// The client's side of a link probe session on an open connection.
async fn run_link_probe(connection: &Connection, ticket: String) -> Option<PriorLink> {
  let (mut send, mut recv) = connection.open_bi().await.ok()?.await.ok()?;
  write_framed(&mut send, &CallClientMessage::Probe { ticket }).await?;
  let mut client = LinkProbeClient::new(Instant::now());
  let mut interval = tokio::time::interval(LINK_PROBE_TICK);
  loop {
    tokio::select! {
      message = read_framed(&mut recv) => match message? {
        CallServerMessage::Event { event, .. } => client.on_event(&event),
        CallServerMessage::Error { error } => {
          debug!(error_code = ?error.error_code, "the SFU refused the link probe");
          break;
        },
        _ => {},
      },
      datagram = connection.receive_datagram() => client.on_datagram(&datagram.ok()?.payload(), Instant::now()),
      _ = interval.tick() => {
        let now = Instant::now();
        for datagram in client.due_padding(now) {
          // A datagram the connection can't take now is padding lost: the probe counts it so.
          let _ = connection.send_datagram(datagram);
        }
        if let Some(feedback) = client.take_feedback(now) {
          write_framed(&mut send, &CallClientMessage::TransportFeedback { feedback }).await?;
        }
        if client.is_done(now) {
          break;
        }
      },
    }
  }
  let result = client.result(Instant::now());
  let has_shown_anything = result.uplink != PriorUplink::Unknown || result.maybe_downlink.is_some();
  has_shown_anything.then_some(result)
}

/// Writes one framed signaling message; `None` when the stream is gone.
async fn write_framed(send: &mut SendStream, message: &CallClientMessage) -> Option<()> {
  let body = serde_json::to_vec(message).ok()?;
  let mut framed = u32::try_from(body.len()).ok()?.to_be_bytes().to_vec();
  framed.extend_from_slice(&body);
  send.write_all(&framed).await.ok()
}

/// Reads one framed signaling message; `None` when the stream ended or sent something too large.
async fn read_framed(recv: &mut RecvStream) -> Option<CallServerMessage> {
  let mut length = [0u8; 4];
  recv.read_exact(&mut length).await.ok()?;
  let length = u32::from_be_bytes(length) as usize;
  if length > MAX_SIGNALING_BYTES {
    return None;
  }
  let mut body = vec![0u8; length];
  recv.read_exact(&mut body).await.ok()?;
  serde_json::from_slice(&body).ok()
}

/// Races the QUIC handshake over the SFU's addresses (Happy Eyeballs, issue #420): a broken IPv6
/// route costs one attempt delay before IPv4 is tried.
async fn connect(
  sfu_url: &str,
  certificate_hashes: &[[u8; 32]],
  resilience: &ResilienceConfig,
) -> Result<(Endpoint<Client>, Connection), NativeCallError> {
  let addresses = sfu_addresses(sfu_url)
    .await
    .map_err(|error| NativeCallError::Connect(error.to_string()))?;
  race(interleave(addresses), ATTEMPT_DELAY, |address| {
    connect_to(
      sfu_url,
      address,
      certificate_hashes,
      resilience,
      TrafficClass::BestEffort,
    )
  })
  .await
  .map_err(|error| match error {
    RaceError::NoAddress => NativeCallError::Connect("the SFU's host has no address".into()),
    RaceError::Failed(error) => error,
  })
}

/// One attempt at `address`. A socket bound to the wildcard address (it follows route changes,
/// which lets QUIC migrate), with keep-alives for carrier NATs. Self-signed certificates are
/// accepted by their hashes; without any, the trusted roots decide. A voice connection's socket
/// marks its datagrams ([`voice_socket`]); every other one sends unmarked, as quinn does.
async fn connect_to(
  sfu_url: &str,
  address: SocketAddr,
  certificate_hashes: &[[u8; 32]],
  resilience: &ResilienceConfig,
  class: TrafficClass,
) -> Result<(Endpoint<Client>, Connection), NativeCallError> {
  let connect_error = |error: std::io::Error| NativeCallError::Connect(error.to_string());
  let socket = bind_wildcard(true).map_err(connect_error)?;
  let (builder, maybe_voice_socket) = match class {
    TrafficClass::BestEffort => (ClientConfig::builder().with_bind_socket(socket), None),
    // The endpoint gets the socket itself; the configuration's address is never bound.
    TrafficClass::Voice => (
      ClientConfig::builder().with_bind_default(),
      Some(voice_socket(socket).map_err(connect_error)?),
    ),
  };
  let builder = if certificate_hashes.is_empty() {
    with_trusted_roots(builder)
  } else {
    builder.with_server_certificate_hashes(certificate_hashes.iter().copied().map(Sha256Digest::new))
  };
  let mut client_config = builder.dns_resolver(PinnedResolver(address)).build();
  let mut transport = transport_config(resilience)?;
  if class == TrafficClass::Voice {
    set_voice_congestion(&mut transport);
  }
  client_config
    .quic_config_mut()
    .transport_config(Arc::new(transport));
  let endpoint = match maybe_voice_socket {
    Some(socket) => Endpoint::client_with_socket(client_config, socket),
    None => Endpoint::client(client_config),
  }
  .map_err(connect_error)?;
  let connection = endpoint
    .connect(sfu_url)
    .await
    .map_err(|error| NativeCallError::Connect(error.to_string()))?;
  Ok((endpoint, connection))
}

/// QUIC's settings of a call connection: keep-alives for carrier NATs, the idle timeout, and the
/// datagram buffer the uplink's queue fills while QUIC keeps up (`crate::quic_send`).
fn transport_config(resilience: &ResilienceConfig) -> Result<TransportConfig, NativeCallError> {
  let idle_timeout = IdleTimeout::try_from(resilience.idle_timeout)
    .map_err(|error| NativeCallError::Connect(error.to_string()))?;
  let mut transport = TransportConfig::default();
  transport
    .keep_alive_interval(Some(resilience.keep_alive_interval))
    .max_idle_timeout(Some(idle_timeout));
  set_datagram_send_buffer(&mut transport);
  Ok(transport)
}

/// The certificates a connection accepts: the pinned one (development tools) and the ticket's,
/// each once.
fn accepted_hashes(maybe_pinned: Option<[u8; 32]>, ticket_hashes: &[[u8; 32]]) -> Vec<[u8; 32]> {
  let mut hashes: Vec<[u8; 32]> = maybe_pinned.into_iter().collect();
  for hash in ticket_hashes {
    if !hashes.contains(hash) {
      hashes.push(*hash);
    }
  }
  hashes
}

/// An unspecified-address UDP socket on a free port, like wtransport's default client binding:
/// IPv6 with dual-stack on (Windows defaults to IPv6-only), or IPv4.
fn bind_wildcard(is_ipv6: bool) -> std::io::Result<UdpSocket> {
  let (domain, address) = if is_ipv6 {
    (Domain::IPV6, SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0))
  } else {
    (Domain::IPV4, SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0))
  };
  let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
  if is_ipv6 {
    socket.set_only_v6(false)?;
  }
  // Room for a keyframe's burst while the call's threads are busy. The system caps the size without
  // an error; a socket with less only loses a picture more often, which the call recovers from.
  if let Err(error) = socket.set_recv_buffer_size(RECEIVE_BUFFER_BYTES) {
    debug!(%error, "could not size the call socket's receive buffer");
  }
  socket.bind(&address.into())?;
  Ok(socket.into())
}

/// A deliberate close by the SFU ends the call, unless the SFU is going away; anything else is a
/// loss to recover from, also an HTTP/3 error on our side: this connection is broken, not the call.
fn link_end(error: &ConnectionError) -> LinkEnd {
  match error {
    ConnectionError::ApplicationClosed(close) => application_close_end(close.code().into_inner()),
    ConnectionError::LocallyClosed => LinkEnd::Closed,
    ConnectionError::LocalH3Error(_)
    | ConnectionError::ConnectionClosed(_)
    | ConnectionError::TimedOut
    | ConnectionError::QuicProto(_)
    | ConnectionError::CidsExhausted => LinkEnd::Lost,
  }
}

/// How a close by the SFU with this application code ends the link. HTTP/3's errors are no
/// decision by the SFU: its HTTP/3 layer gave up on this connection (a rejoin gets a new one).
fn application_close_end(code: u64) -> LinkEnd {
  if code == u64::from(SFU_GOING_AWAY_CLOSE_CODE) {
    LinkEnd::GoingAway
  } else if code == u64::from(SFU_SWITCHED_CLOSE_CODE) {
    LinkEnd::Switched
  } else if H3_ERROR_CODES.contains(&code) {
    LinkEnd::Lost
  } else {
    LinkEnd::Closed
  }
}

fn start_screen_audio(mut capture: Box<dyn SystemAudioCapture>) -> Result<ScreenAudio, SystemAudioError> {
  let pipeline = CapturePipeline::new(OpusEncoderConfig::screen_audio())
    .map_err(|error| SystemAudioError::Device(error.to_string()))?;
  let (sender, samples) = system_audio_queue();
  capture.start(sender)?;
  Ok(ScreenAudio {
    capture,
    samples,
    pipeline,
  })
}

fn stop_screen_audio(engine: &mut CallEngine, maybe_screen_audio: &mut Option<ScreenAudio>) {
  if let Some(mut screen_audio) = maybe_screen_audio.take() {
    screen_audio.capture.stop();
    engine.unpublish_screen_audio();
  }
}

fn handle_video(
  engine: &mut CallEngine,
  video: &mut VideoState,
  encoded: &mpsc::UnboundedSender<(VideoTrackKind, EncodedVideoFrame)>,
  command: VideoCommand,
) {
  match command {
    VideoCommand::Start(config, publication, done) => {
      video.request(engine, encoded, OwnVideoRequest::Start(config, publication, done))
    },
    VideoCommand::Stop(kind) => video.request(engine, encoded, OwnVideoRequest::Stop(kind)),
    VideoCommand::Watch {
      stream_id,
      maybe_max_layer,
      sink,
    } => match VideoReceiver::start(sink, video.keyframe_requester(stream_id)) {
      Ok(receiver) => {
        video.receivers.insert(stream_id, receiver);
        let max_layer = video
          .remote
          .receive(stream_id, maybe_max_layer.unwrap_or(TOP_LAYER));
        engine.subscribe_video(stream_id, Some(max_layer));
      },
      Err(error) => warn!(%error, "cannot decode video"),
    },
    VideoCommand::Unwatch(stream_id) => {
      if video.receivers.remove(&stream_id).is_some() {
        engine.subscribe_video(stream_id, None);
        let asks = video.remote.stop_receiving(stream_id);
        apply_asks(engine, asks);
      }
    },
    VideoCommand::RequestKeyframe(stream_id) => engine.request_keyframe(stream_id, Instant::now()),
    VideoCommand::Publish {
      publication,
      kind,
      codec,
      layers,
      adaptation,
    } => match adaptation {
      Adaptation::Whole => engine.publish_video(publication, kind, codec, layers),
      Adaptation::Rebuilt => engine.publish_adaptive_video(publication, kind, codec, layers),
      Adaptation::InPlace => engine.publish_video_adapting_in_place(publication, kind, codec, layers),
    },
    VideoCommand::Withdraw(publication) => engine.withdraw_video(publication),
    VideoCommand::Unpublish(stream_id) => engine.unpublish_video(stream_id),
    VideoCommand::Subscribe {
      stream_id,
      maybe_max_layer,
    } => match maybe_max_layer {
      Some(max_layer) => {
        let max_layer = video.remote.receive(stream_id, max_layer);
        engine.subscribe_video(stream_id, Some(max_layer));
      },
      None => {
        engine.subscribe_video(stream_id, None);
        let asks = video.remote.stop_receiving(stream_id);
        apply_asks(engine, asks);
      },
    },
    VideoCommand::Shown { stream_id, shown } => {
      let asks = video.remote.set_shown(stream_id, shown);
      apply_asks(engine, asks);
    },
    VideoCommand::Quality {
      stream_id,
      maybe_max_lines,
    } => {
      let asks = video.remote.set_quality(stream_id, maybe_max_lines);
      apply_asks(engine, asks);
    },
    VideoCommand::Decoding {
      stream_id,
      timestamp,
      queued,
      late_by,
    } => video
      .remote
      .on_decoding(stream_id, timestamp, queued, late_by, Instant::now()),
    VideoCommand::Send { stream_id, frame } => {
      // Frames the app encodes itself; what becomes of each is its own business.
      let _ = engine.send_video(stream_id, &frame, Instant::now());
    },
  }
}

/// Asks the SFU for the layers a change of the received tracks calls for, and for the keyframe of
/// a track shown again after its frames were dropped.
fn apply_asks(engine: &mut CallEngine, asks: Asks) {
  for (stream_id, layer) in asks.layers {
    engine.set_video_max_layer(stream_id, layer);
  }
  if let Some(stream_id) = asks.maybe_keyframe {
    engine.request_keyframe(stream_id, Instant::now());
  }
}

/// The result of the own track that is starting, once its start is done; never while none is.
/// The refreshed authenticator, once its fetch is done; pending without one.
async fn fetched_trust(maybe_fetch: &mut Option<TrustFuture>) -> Result<RefreshedTrust, String> {
  match maybe_fetch {
    Some(fetch) => fetch.as_mut().await,
    None => std::future::pending().await,
  }
}

/// Takes the refreshed devices as the roster and goes on with the DAVE changes that waited for
/// them; without them the old roster decides. The direct path places the devices by the refreshed
/// standings from then on (#127): a device added to the conversation mid-call may go direct in it.
fn apply_trust(
  engine: &mut CallEngine,
  maybe_direct: Option<&mut DirectPath>,
  fetched: Result<RefreshedTrust, String>,
) -> Result<(), CallEngineError> {
  match fetched {
    Ok(RefreshedTrust {
      authenticator,
      maybe_direct: maybe_trust,
    }) => {
      let own_device = engine.device_id();
      engine.set_trusted_roster(authenticator.device_ids().filter(|device| *device != own_device));
      engine.set_authenticator(Arc::new(authenticator));
      // Before the held DAVE changes add the device: the next sync finds it placed.
      if let (Some(direct), Some(trust)) = (maybe_direct, maybe_trust) {
        direct.refresh_trust(trust, engine, Instant::now());
      }
    },
    Err(reason) => warn!(%reason, "the call's devices could not be refreshed"),
  }
  engine.resume_after_roster()
}

async fn started_video(
  maybe_starting: &mut Option<StartingVideo>,
) -> Result<StartResult, tokio::task::JoinError> {
  match maybe_starting {
    // Awaiting the handle by reference: when another branch of the call loop wins, the start
    // goes on and is awaited again next time.
    Some(starting) => (&mut starting.task).await,
    None => std::future::pending().await,
  }
}

/// Where engine outputs go besides the network.
struct Sinks {
  events: mpsc::UnboundedSender<CallEngineEvent>,
  mixer: PlaybackMixer,
  /// [`AudioSink::Frames`]: received audio frames go to the app as events, not into the mixer.
  is_forwarding_audio: bool,
  stats: CallStats,
  video: VideoState,
  /// Status sounds, mixed into the playback (never sent).
  cues: CuePlayer,
  /// The ringback tone while the call rings the other side, mixed in like the status sounds.
  ringback: RingbackPlayer,
  /// The own audio's copies on a direct path of a 1:1 call (#127).
  direct: DirectSender,
}

impl Sinks {
  /// The call runs over this now: the UI hears of it, and the jitter buffers suit its timing.
  fn use_transport(&mut self, transport: CallTransport, quic_jitter: JitterBufferConfig) {
    self.mixer.set_jitter_config(match transport {
      CallTransport::Quic => quic_jitter,
      CallTransport::Fallback => JitterBufferConfig::for_fallback(),
    });
    // The app went away when the receiver is gone; the call ends with it.
    let _ = self.events.send(CallEngineEvent::TransportChanged(transport));
  }

  /// The next 20 ms for the speakers: the call's mix with the status sounds on top. The sounds
  /// play even when deafened (they are status, not call audio) and reach the echo canceller as
  /// far-end signal, so the microphone doesn't send them.
  /// The next frame to play, and where a recording takes in only some devices (#2115), its mix
  /// of them. The status sounds are in both, as a recording that takes everybody has them too.
  fn next_playback_frame(
    &mut self,
    admission: RecordingAdmission<'_>,
  ) -> Result<(Vec<f32>, Option<Vec<f32>>), NativeCallError> {
    let mut cue = self.cues.next_samples(FRAME_SAMPLES_PER_CHANNEL);
    ringback::mix_into(&mut self.ringback, &mut cue);
    let has_cue = cue.iter().any(|sample| *sample != 0.0);
    if has_cue {
      self.mixer.push_echo_reference(&cue);
    }
    let maybe_admitted = match admission {
      RecordingAdmission::Only(devices) => Some(devices),
      RecordingAdmission::Nobody | RecordingAdmission::Everybody => None,
    };
    let (mut mix, mut maybe_recorded) = self.mixer.next_frames(maybe_admitted)?;
    if mix.iter().any(|sample| sample.abs() > 0.01) {
      self.stats.audible_frames_played += 1;
    }
    if has_cue {
      for frame in std::iter::once(&mut mix).chain(maybe_recorded.as_mut()) {
        for (sample, cue_sample) in frame.iter_mut().zip(&cue) {
          *sample = (*sample + cue_sample).clamp(-1.0, 1.0);
        }
      }
    }
    Ok((mix, maybe_recorded))
  }

  /// Plays `cue` out (in real time) before the devices close.
  async fn play_to_end(&mut self, cue: CallCue, devices: &AudioDevices) {
    self.cues.play(cue);
    let mut frame_tick = tokio::time::interval(FRAME_INTERVAL);
    while self.cues.is_playing(cue) {
      frame_tick.tick().await;
      let samples = self.cues.next_samples(FRAME_SAMPLES_PER_CHANNEL);
      if let Some(buffer) = &devices.maybe_playback {
        buffer.push(&samples);
      }
    }
    // What is still buffered for the speakers.
    tokio::time::sleep(FRAME_INTERVAL * 5).await;
  }

  /// Plays the ring's end tone to its end after leaving (#2500), like [`Self::play_to_end`].
  async fn play_ring_end(&mut self, devices: &AudioDevices) {
    let mut frame_tick = tokio::time::interval(FRAME_INTERVAL);
    while self.ringback.is_ending() {
      frame_tick.tick().await;
      let Some(samples) = self.ringback.next_samples(FRAME_SAMPLES_PER_CHANNEL) else {
        break;
      };
      if let Some(buffer) = &devices.maybe_playback {
        buffer.push(&samples);
      }
    }
    tokio::time::sleep(FRAME_INTERVAL * 5).await;
  }

  /// Judges whether this device decodes the video it receives (#1775): a step asks the SFU for
  /// other layers, and the app hears when the device starts or stops holding video back.
  fn judge_receive_load(&mut self, engine: &mut CallEngine, now: Instant) {
    let mut asks = self.video.remote.judge(now);
    if let Some(is_limited) = asks.maybe_is_limited.take() {
      // The app may have stopped listening; the call goes on.
      let _ = self.events.send(CallEngineEvent::DecodeLimited(is_limited));
    }
    apply_asks(engine, asks);
  }

  /// Sends what the engine produced. Without a link (rejoining), signaling and media are
  /// dropped: the engine renews what matters when it is back.
  fn flush(
    &mut self,
    engine: &mut CallEngine,
    capture: &mut CapturePipeline,
    maybe_link: Option<&Link>,
  ) -> Result<(), NativeCallError> {
    while let Some(output) = engine.poll_output() {
      match output {
        EngineOutput::Signal(message) => {
          if let Some(link) = maybe_link
            && link.signal_out.send(message).is_err()
          {
            // The writer stopped with the connection; the reader reports the loss.
            debug!("signaling writer stopped");
          }
        },
        EngineOutput::Datagram(bytes) => {
          // Unreliable by design: the send queue drops what waits too long.
          if let Some(link) = maybe_link {
            link.send_datagram(&bytes);
          }
          self.direct.send(&bytes);
        },
        EngineOutput::DirectDatagram(bytes) => self.direct.send_video(&bytes),
        EngineOutput::DirectAudio(bytes) => self.direct.send(&bytes),
        EngineOutput::Event(CallEngineEvent::AudioFrame {
          sender,
          origin,
          sequence_number,
          opus,
        }) => {
          self.stats.frames_received += 1;
          if self.is_forwarding_audio {
            // The app went away when the receiver is gone; the call ends with it.
            let _ = self.events.send(CallEngineEvent::AudioFrame {
              sender,
              origin,
              sequence_number,
              opus,
            });
          } else {
            self.mixer.push(sender, origin, sequence_number, opus)?;
          }
        },
        EngineOutput::Event(CallEngineEvent::VideoFrame(frame)) => {
          self.video.count_received(frame.stream_id);
          // No work for a picture nobody sees (#1775).
          if !self.video.remote.admits(&frame) {
            continue;
          }
          // Watched tracks are decoded for the app's sink; tracks the app subscribed to itself
          // (subscribe_video) arrive encoded as events, and the app reports their decoding.
          match self.video.receivers.get(&frame.stream_id) {
            Some(receiver) => {
              let (stream_id, timestamp) = (frame.stream_id, frame.timestamp);
              let queued = receiver.queued();
              let late_by = Instant::now().saturating_duration_since(frame.arrived_at);
              receiver.push(frame);
              self
                .video
                .remote
                .on_decoding(stream_id, timestamp, queued, late_by, Instant::now());
            },
            None => {
              let _ = self.events.send(CallEngineEvent::VideoFrame(frame));
            },
          }
        },
        EngineOutput::Event(event) => {
          match &event {
            CallEngineEvent::ParticipantLeft(device_id) => self.mixer.remove(*device_id),
            CallEngineEvent::VideoHeldForVoice(true) => {
              // What waits of the video would only hold the voice back (#1889).
              if let Some(link) = maybe_link {
                link.drop_queued_video();
              }
            },
            CallEngineEvent::ScreenAudioChanged {
              device_id,
              is_shared: false,
            } => self.mixer.remove_stream(*device_id, AudioOrigin::Screen),
            CallEngineEvent::VideoPublished(track) if track.device_id == engine.device_id() => {
              self.video.follow_publications(engine.device_id(), &event);
            },
            CallEngineEvent::ScreenShareTakenOver(takeover) => {
              // The app hears it as the share's end.
              self.video.end_taken_over_share(engine, *takeover, &self.events);
              continue;
            },
            // A track that goes on with other layers (#2417) keeps its receiver and decoder.
            CallEngineEvent::VideoPublished(track) | CallEngineEvent::VideoTrackChanged(track) => {
              let asks =
                self
                  .video
                  .remote
                  .on_published(track.stream_id, track.kind.clone(), track.layers.clone());
              apply_asks(engine, asks);
            },
            CallEngineEvent::VideoUnpublished(stream_id) => {
              self.video.receivers.remove(stream_id);
              // The steps a gone track held go to the others.
              let asks = self.video.remote.on_unpublished(*stream_id);
              apply_asks(engine, asks);
              // An own track the SFU dropped (rejoin without the slot) is published again.
              self.video.follow_publications(engine.device_id(), &event);
            },
            CallEngineEvent::KeyframeRequested { stream_id, layer } => {
              if let Some(sender) = self.video.sender_of(*stream_id) {
                sender.request_keyframe(*layer);
              }
            },
            CallEngineEvent::LayersNeeded { stream_id, layers } => {
              if let Some(sender) = self.video.sender_of(*stream_id) {
                sender.set_needed_layers(layers.clone());
              }
            },
            CallEngineEvent::LayerBitrates { stream_id, bitrates } => {
              if let Some(sender) = self.video.sender_of(*stream_id) {
                sender.set_layer_bitrates(bitrates.clone());
              }
            },
            CallEngineEvent::UplinkEstimate { loss_percent, .. } => {
              capture.set_measured_loss_percent(*loss_percent)?;
            },
            CallEngineEvent::VoiceEncoding(encoding) => capture.set_voice_encoding(*encoding)?,
            CallEngineEvent::ThinVoice(is_sent) => capture.set_thin_voice(*is_sent)?,
            _ => {},
          }
          if matches!(event, CallEngineEvent::ParticipantJoined(_)) {
            self.ringback.answered();
          }
          self.cues.on_event(&event);
          // The app may have stopped listening; the call goes on.
          let _ = self.events.send(event);
        },
      }
    }
    Ok(())
  }
}

impl VideoState {
  /// Starts or stops an own track: at once, or after the start that is opening its capture.
  fn request(
    &mut self,
    engine: &mut CallEngine,
    encoded: &mpsc::UnboundedSender<(VideoTrackKind, EncodedVideoFrame)>,
    request: OwnVideoRequest,
  ) {
    if self.maybe_starting.is_some() {
      self.waiting.push_back(request);
    } else {
      self.apply(engine, encoded, request);
    }
  }

  /// A start opens its capture on a blocking task ([`VideoState::on_started`] goes on from
  /// there); a stop doesn't wait for the threads either ([`VideoState::stop`]).
  fn apply(
    &mut self,
    engine: &mut CallEngine,
    encoded: &mpsc::UnboundedSender<(VideoTrackKind, EncodedVideoFrame)>,
    request: OwnVideoRequest,
  ) {
    match request {
      OwnVideoRequest::Start(config, publication, done) => {
        // Within the layers the SFU takes (#978): a 1080p camera's 180p only where it takes four.
        let config = config.within_layer_limit(engine.simulcast_layer_limit());
        let kind = config.kind.clone();
        let encoded = encoded.clone();
        let task = tokio::task::spawn_blocking(move || VideoSender::start(config, encoded));
        self.maybe_starting = Some(StartingVideo {
          kind,
          publication,
          task,
          done,
        });
      },
      OwnVideoRequest::Stop(kind) => self.stop(engine, &kind),
    }
  }

  /// The capture of `starting` opened, or didn't. The running track of the kind stops only once
  /// its successor started: a camera that can't be opened (busy, refused) leaves the running one
  /// sending, as the UI shows it. Then the requests that waited go on.
  fn on_started(
    &mut self,
    engine: &mut CallEngine,
    encoded: &mpsc::UnboundedSender<(VideoTrackKind, EncodedVideoFrame)>,
    starting: StartingVideo,
    started: Result<StartResult, tokio::task::JoinError>,
  ) {
    let StartingVideo {
      kind,
      publication,
      done,
      ..
    } = starting;
    let result = started
      .unwrap_or_else(|error| Err(CaptureError::Device(format!("the capture start failed: {error}"))))
      .map(|(sender, first_picture)| {
        self.stop(engine, &kind);
        // The encoders are ours: a camera follows the uplink with its layers' bitrates (#939); a
        // share on the share policy changes its rates in place and steps like the browser's
        // (#1781).
        if sender.is_governed_share() {
          engine.publish_video_adapting_in_place(
            publication,
            sender.kind.clone(),
            VideoCodec::H264,
            sender.layers.clone(),
          );
        } else {
          engine.publish_adaptive_video(
            publication,
            sender.kind.clone(),
            VideoCodec::H264,
            sender.layers.clone(),
          );
        }
        self.senders.push((sender, OwnPublication::new(publication)));
        first_picture
      })
      .inspect_err(|error| warn!(%error, ?kind, "video capture not started; the running one goes on"));
    // The caller may have given up waiting.
    let _ = done.send(result);
    while self.maybe_starting.is_none()
      && let Some(request) = self.waiting.pop_front()
    {
      self.apply(engine, encoded, request);
    }
  }

  /// What a decoder thread of `stream_id` calls when it needs a keyframe: a command to the call
  /// task (nothing once the call ended).
  fn keyframe_requester(&self, stream_id: MediaStreamId) -> KeyframeNeeded {
    let maybe_commands = self.maybe_commands.clone();
    Box::new(move || {
      if let Some(commands) = maybe_commands
        .as_ref()
        .and_then(mpsc::WeakUnboundedSender::upgrade)
      {
        // A closed queue means the call ended meanwhile.
        let _ = commands.send(Command::Video(VideoCommand::RequestKeyframe(stream_id)));
      }
    })
  }

  /// Hands an own picture to the engine and counts what became of it.
  fn send(
    &mut self,
    engine: &mut CallEngine,
    kind: &VideoTrackKind,
    frame: &EncodedVideoFrame,
    now: Instant,
  ) {
    let outcome = match self.stream_of(kind) {
      Some(stream_id) => engine.send_video(stream_id, frame, now),
      None => VideoSendOutcome::NotPublished,
    };
    let Some(stats) = self.counts.of_mut(kind) else {
      return;
    };
    match outcome {
      VideoSendOutcome::Sent => stats.pictures_sent += 1,
      VideoSendOutcome::LayerPaused => stats.pictures_paused += 1,
      // Expected for a moment at the start; `log_counts` warns when it lasts.
      VideoSendOutcome::NotPublished | VideoSendOutcome::NotSecured => {
        stats.pictures_dropped += 1;
        debug!(?kind, ?outcome, "video picture not sent");
      },
      VideoSendOutcome::Failed | VideoSendOutcome::WrongCodec => {
        stats.pictures_dropped += 1;
        self
          .send_warning
          .warn(|suppressed| warn!(?kind, suppressed, "video picture not sent"));
      },
    }
  }

  fn count_received(&mut self, stream_id: MediaStreamId) {
    if let Some(kind) = self.remote.kind_of(stream_id)
      && let Some(stats) = self.counts.of_mut(kind)
    {
      stats.pictures_received += 1;
    }
  }

  /// The counters so far: stopped tracks, running ones and what was sent and received.
  fn totals(&self) -> VideoCounts {
    let mut totals = VideoCounts {
      camera: self.counts.camera,
      screen: self.counts.screen,
    };
    let running = self
      .senders
      .iter()
      .map(|(sender, _)| (&sender.kind, sender.progress()));
    let stopping = self
      .stopping
      .iter()
      .map(|stopping| (&stopping.kind, stopping.progress()));
    for (kind, progress) in running.chain(stopping) {
      totals.add(kind, progress);
    }
    totals
  }

  /// Moves the counters of tracks whose threads ended into the call's.
  fn collect_stopped(&mut self) {
    let (stopped, stopping): (Vec<_>, Vec<_>) = std::mem::take(&mut self.stopping)
      .into_iter()
      .partition(StoppingSender::is_stopped);
    self.stopping = stopping;
    for stopped in stopped {
      self.counts.add(&stopped.kind, stopped.progress());
    }
  }

  /// Waits for the tracks being stopped (each at most a second and a half), so the call's
  /// counters are final.
  async fn finish_stopping(&mut self) {
    for stopping in std::mem::take(&mut self.stopping) {
      let kind = stopping.kind.clone();
      let progress = stopping.stopped().await;
      self.counts.add(&kind, progress);
    }
  }

  /// Logs the counters every [`VIDEO_LOG_INTERVAL`] while there is video, and warns when an own
  /// track's pictures stopped somewhere during it (capture, encoder, sending), so a log shows
  /// where they stop.
  fn log_counts(&mut self, now: Instant) {
    if self.senders.is_empty() && self.remote.is_empty() {
      self.maybe_last_log = None;
      return;
    }
    let Some((last, previous)) = self.maybe_last_log else {
      self.maybe_last_log = Some((now, self.totals()));
      return;
    };
    if now.saturating_duration_since(last) < VIDEO_LOG_INTERVAL {
      return;
    }
    let totals = self.totals();
    debug!(camera = ?totals.camera, screen = ?totals.screen, "video counters");
    for (sender, _) in &self.senders {
      let (Some(before), Some(after)) = (previous.of(&sender.kind), totals.of(&sender.kind)) else {
        continue;
      };
      if let Some(stall) = video_stall(&sender.kind, before, after) {
        warn!(kind = ?sender.kind, ?stall, interval = ?VIDEO_LOG_INTERVAL, stats = ?after, "own video stalled");
      }
    }
    self.maybe_last_log = Some((now, totals));
  }

  /// Adds what only the encoder threads know to the engine's report: the encoders, the capture
  /// size, frames captured and black.
  #[cfg(feature = "call-view")]
  fn add_sender_stats(&self, report: &mut teamcraft_client_api::video_stats::VideoStatsReport) {
    use teamcraft_client_api::video_stats::{VideoSize, VideoTrackStats};

    for track in &mut report.tracks {
      let VideoTrackStats::Sent(sent) = track else {
        continue;
      };
      let Some(sender) = self.sender_of(sent.stream_id) else {
        continue;
      };
      let (details, progress) = (sender.details(), sender.progress());
      sent.maybe_encoder = encoder_info(&details.encoder_names);
      sent.maybe_capture = details.maybe_capture.map(|capture| VideoSize {
        width: capture.width,
        height: capture.height,
      });
      sent.maybe_frames_captured = Some(progress.frames_captured);
      sent.maybe_frames_black = Some(progress.frames_black);
      sent.maybe_share_limits = sender.share_limits().map(crate::share_policy::ShareLimits::stats);
      sent.maybe_capture_buffers = progress.maybe_capture_buffers.map(Into::into);
    }
  }

  fn stream_of(&self, kind: &VideoTrackKind) -> Option<MediaStreamId> {
    self
      .senders
      .iter()
      .find(|(sender, _)| sender.kind == *kind)
      .and_then(|(_, publication)| publication.maybe_stream_id)
  }

  fn sender_of(&self, stream_id: MediaStreamId) -> Option<&VideoSender> {
    self
      .senders
      .iter()
      .find(|(_, publication)| publication.maybe_stream_id == Some(stream_id))
      .map(|(sender, _)| sender)
  }

  /// Own tracks take the stream the SFU confirmed for their own publication, and give it up when
  /// the SFU dropped it; an answer to a stopped track never reaches another one (#929).
  fn follow_publications(&mut self, own_device: DeviceId, event: &CallEngineEvent) {
    for (_, publication) in &mut self.senders {
      publication.follow(own_device, event);
    }
  }

  /// Takes each governed share a step along the share policy for its encoders' load and its
  /// uplink (#1777); a share whose layers changed goes on under a new publication of the same
  /// stream, as the browser's does (#2417). The capture goes on; viewers keep the share's tile and
  /// picture until the new layers' keyframes.
  fn govern_shares(&mut self, engine: &mut CallEngine, now: Instant) {
    for (sender, publication) in &mut self.senders {
      let maybe_top = publication
        .maybe_stream_id
        .and_then(|stream_id| engine.uplink_top(stream_id));
      let Some(layers) = sender.govern_share(maybe_top, now) else {
        continue;
      };
      let republished = VideoPublicationId(self.next_publication.fetch_add(1, Ordering::Relaxed));
      debug!(kind = ?sender.kind, layers = layers.len(), "video track goes on with other layers");
      // The same stream goes on (#2417): viewers keep the share's tile and picture.
      engine.replace_video(
        publication.id,
        republished,
        sender.kind.clone(),
        VideoCodec::H264,
        layers,
      );
      *publication = OwnPublication::new(republished);
    }
  }

  /// Judges the own captures that count their buffers ([`CaptureStallWatch`], #1805): an event
  /// for each that stalled or recovered.
  fn judge_captures(&mut self, now: Instant) -> Vec<CallEngineEvent> {
    let mut events = Vec::new();
    let senders = &self.senders;
    // A stalled track that went away (stopped, ended) takes its hint with it.
    self.capture_watches.retain(|(id, kind, watch)| {
      let is_kept = senders.iter().any(|(_, publication)| publication.id == *id);
      if !is_kept && watch.is_stalled() {
        events.push(CallEngineEvent::CaptureRecovered(kind.clone()));
      }
      is_kept
    });
    for (sender, publication) in &self.senders {
      let progress = sender.progress();
      let Some(buffers) = progress.maybe_capture_buffers else {
        continue;
      };
      let sample = CaptureSample {
        buffers,
        frames_encoded: progress.pictures_encoded,
      };
      let index = match self
        .capture_watches
        .iter()
        .position(|(id, ..)| *id == publication.id)
      {
        Some(index) => index,
        None => {
          self
            .capture_watches
            .push((publication.id, sender.kind.clone(), CaptureStallWatch::new()));
          self.capture_watches.len() - 1
        },
      };
      let Some(change) = self.capture_watches[index].2.observe(sample, now) else {
        continue;
      };
      let kind = sender.kind.clone();
      events.push(match change {
        StallChange::Stalled(window) => {
          warn!(
            ?kind,
            ?window,
            "own capture gets buffers it can't turn into pictures"
          );
          CallEngineEvent::CaptureStalled { kind, window }
        },
        StallChange::Recovered => {
          info!(?kind, "own capture gives pictures again");
          CallEngineEvent::CaptureRecovered(kind)
        },
      });
    }
    events
  }

  /// Kinds of own tracks whose capture ended by itself, and whether they sent pictures before.
  fn ended_kinds(&self) -> Vec<(VideoTrackKind, OwnVideoEnd)> {
    self
      .senders
      .iter()
      .filter(|(sender, _)| sender.has_ended())
      .map(|(sender, _)| {
        // Read after the thread ended: final. A picture encoded is a first picture reported.
        let end = if sender.progress().pictures_encoded > 0 {
          OwnVideoEnd::WhileSending
        } else {
          OwnVideoEnd::BeforeFirstPicture
        };
        (sender.kind.clone(), end)
      })
      .collect()
  }

  /// Another device's share replaced ours (a call has one screen share at a time): the capture
  /// stops as if the system had ended it, its sound with it (the engine no longer sends any; the
  /// timer stops its capture), and the app hears who took over.
  fn end_taken_over_share(
    &mut self,
    engine: &mut CallEngine,
    takeover: ScreenShareTakeover,
    events: &mpsc::UnboundedSender<CallEngineEvent>,
  ) {
    let kind = VideoTrackKind::Screen;
    if !self.senders.iter().any(|(sender, _)| sender.kind == kind) {
      return;
    }
    self.stop(engine, &kind);
    // The app may have stopped listening; the call goes on.
    let _ = events.send(CallEngineEvent::OwnVideoEnded {
      kind,
      end: OwnVideoEnd::TakenOver {
        by_user_id: takeover.by_user_id,
        by_device_id: takeover.by_device_id,
      },
    });
  }

  /// Stops capturing a track of `kind` and unpublishes it, also when the SFU hasn't confirmed it
  /// yet (#929). Its threads end on a blocking task: a camera may take up to a second and a half
  /// to let go, and the call goes on meanwhile.
  fn stop(&mut self, engine: &mut CallEngine, kind: &VideoTrackKind) {
    let (stopped, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.senders)
      .into_iter()
      .partition(|(sender, _)| sender.kind == *kind);
    self.senders = kept;
    for (sender, publication) in stopped {
      engine.withdraw_video(publication.id);
      self.stopping.push(sender.stop_in_background());
    }
  }
}

/// The encoders an own track names ([`crate::video_codec::SimulcastEncoder::encoder_names`]):
/// hardware unless one of them is the software encoder (OpenH264, also the fallback of a layer
/// whose hardware encoder gave up). `None` before the first picture named them.
#[cfg(feature = "call-view")]
fn encoder_info(names: &str) -> Option<teamcraft_client_api::video_stats::VideoEncoderInfo> {
  use teamcraft_client_api::video_stats::{EncoderImplementation, VideoEncoderInfo};

  if names.is_empty() {
    return None;
  }
  let is_software = names
    .split(", ")
    .any(|name| name == crate::video_codec::SOFTWARE_ENCODER_NAME);
  Some(VideoEncoderInfo {
    name: names.to_owned(),
    implementation: if is_software {
      EncoderImplementation::Software
    } else {
      EncoderImplementation::Hardware
    },
  })
}

/// Whether an own track of `kind` stalled between two readings of its counters.
fn video_stall(kind: &VideoTrackKind, before: &VideoStats, after: &VideoStats) -> Option<VideoStall> {
  let captured = after.frames_captured.saturating_sub(before.frames_captured);
  let encoded = after.pictures_encoded.saturating_sub(before.pictures_encoded);
  let sent = after.pictures_sent.saturating_sub(before.pictures_sent);
  let dropped = after.pictures_dropped.saturating_sub(before.pictures_dropped);
  if captured == 0 {
    return (*kind == VideoTrackKind::Camera).then_some(VideoStall::Capture);
  }
  if encoded == 0 {
    return Some(VideoStall::Encoder);
  }
  (sent == 0 && dropped > 0).then_some(VideoStall::Sending)
}

impl VideoCounts {
  /// Adds what a track of `kind` captured and encoded.
  fn add(&mut self, kind: &VideoTrackKind, progress: SendProgress) {
    if let Some(stats) = self.of_mut(kind) {
      stats.frames_captured += progress.frames_captured;
      stats.pictures_encoded += progress.pictures_encoded;
      stats.frames_black += progress.frames_black;
    }
  }

  fn of(&self, kind: &VideoTrackKind) -> Option<&VideoStats> {
    match kind {
      VideoTrackKind::Camera => Some(&self.camera),
      VideoTrackKind::Screen => Some(&self.screen),
      _ => None,
    }
  }

  fn of_mut(&mut self, kind: &VideoTrackKind) -> Option<&mut VideoStats> {
    match kind {
      VideoTrackKind::Camera => Some(&mut self.camera),
      VideoTrackKind::Screen => Some(&mut self.screen),
      _ => None,
    }
  }
}

/// What opening a chosen audio device that is gone does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoneDevice {
  /// Opens the system default instead (a call starting with a stale remembered choice).
  UseDefault,
  /// Fails with [`AudioDeviceError::DeviceGone`] (a switch: the running devices stay).
  Fail,
}

impl AudioDevices {
  /// Starts the audio thread with the devices the source and sink need. The microphone opens
  /// first: on a Bluetooth headset it switches the profile, and the speakers then open at the
  /// rate the headset runs at now (where opening sets the device's rate, [`RatePreference`]).
  ///
  /// A microphone with speakers on macOS opens as one voice-processing unit (#2435); a unit that
  /// doesn't open gives way to the plain devices (then without any voice processing there).
  ///
  /// With `maybe_monitor` the speakers' monitor feeds the echo canceller as a third stream, where
  /// the platform has one (#2697); without it, or when it fails, the mixer does.
  fn open(
    source: &AudioSource,
    sink: &AudioSink,
    gone: GoneDevice,
    maybe_monitor: Option<MonitorReference>,
  ) -> Result<Self, AudioDeviceError> {
    let wants_platform_processing = uses_platform_voice_processing(source, sink);
    let (capture_tx, capture_rx) = mpsc::unbounded_channel();
    let (events_tx, stream_events) = mpsc::unbounded_channel();
    let maybe_output_choice = match sink {
      AudioSink::Speakers(choice) => Some(choice.clone()),
      AudioSink::Discard | AudioSink::Frames => None,
    };
    let maybe_input_choice = match source {
      AudioSource::Microphone(choice) => Some(choice.clone()),
      AudioSource::Silence | AudioSource::Tone { .. } => None,
    };
    let maybe_monitor_speakers = maybe_monitor
      .is_some()
      .then(|| maybe_output_choice.clone())
      .flatten();
    let maybe_playback = maybe_output_choice
      .is_some()
      .then(|| Arc::new(PlaybackBuffer::new(MAX_PLAYBACK_BUFFER_SAMPLES)));
    let playback_for_thread = maybe_playback.clone();
    let wants_microphone = maybe_input_choice.is_some();
    let (stop, stop_rx) = std_mpsc::channel::<()>();
    let (ready_tx, ready_rx) = std_mpsc::channel::<Result<bool, AudioDeviceError>>();
    let thread = std::thread::spawn(move || {
      let opened = (|| -> Result<(Vec<Box<dyn Supervise>>, bool), AudioDeviceError> {
        if wants_platform_processing
          && let (Some(input), Some(output), Some(buffer)) =
            (&maybe_input_choice, &maybe_output_choice, &playback_for_thread)
          && let Some(stream) = open_platform_processed(input, output, gone, &capture_tx, buffer)?
        {
          return Ok((vec![stream], true));
        }
        let mut streams: Vec<Box<dyn Supervise>> = Vec::new();
        if let Some(choice) = maybe_input_choice {
          let stand_in_for = StandInDevices {
            is_microphone: is_chosen(&choice),
            is_speakers: false,
          };
          let mut open = input_opener(choice, capture_tx);
          let (input, watch) = open(RatePreference::initial(), OpenTarget::Chosen, gone)?;
          streams.push(Box::new(
            SupervisedStream::running(
              AudioDirection::Microphone,
              input,
              watch,
              move |preference, target| open(preference, target, GoneDevice::UseDefault),
              Instant::now(),
            )
            .standing_in_for(stand_in_for),
          ));
        }
        if let (Some(choice), Some(buffer)) = (maybe_output_choice, playback_for_thread) {
          let stand_in_for = StandInDevices {
            is_microphone: false,
            is_speakers: is_chosen(&choice),
          };
          let mut open = output_opener(choice, buffer);
          let (output, watch) = open(RatePreference::initial(), OpenTarget::Chosen, gone)?;
          streams.push(Box::new(
            SupervisedStream::running(
              AudioDirection::Speakers,
              output,
              watch,
              move |preference, target| open(preference, target, GoneDevice::UseDefault),
              Instant::now(),
            )
            .standing_in_for(stand_in_for),
          ));
        }
        Ok((streams, false))
      })();
      match opened {
        Ok((mut streams, is_platform_processed)) => {
          let _ = ready_tx.send(Ok(is_platform_processed));
          // After the join's devices are open: the monitor never delays a join, and until it
          // delivers the mixer feeds the canceller.
          if let (Some(monitor), Some(speakers)) = (maybe_monitor, maybe_monitor_speakers) {
            streams.push(speaker_monitor(speakers, monitor));
          }
          // Keep the streams running until the call ends; the call may be gone already.
          crate::audio_supervisor::supervise(&mut streams, &stop_rx, device_changes(), |event| {
            let _ = events_tx.send(event);
          });
          drop(streams);
        },
        Err(error) => {
          let _ = ready_tx.send(Err(error));
        },
      }
    });
    let is_platform_processed = ready_rx.recv().map_err(|_| AudioDeviceError::AudioThread)??;
    Ok(Self {
      source: source.clone(),
      sink: sink.clone(),
      is_platform_processed,
      maybe_capture: wants_microphone.then_some(capture_rx),
      maybe_playback,
      stream_events,
      stop,
      thread,
    })
  }

  /// No devices: what a call keeps when neither the new nor the old devices of a switch open.
  fn silent(source: &AudioSource, sink: &AudioSink) -> Self {
    let (stop, _) = std_mpsc::channel();
    let (_, stream_events) = mpsc::unbounded_channel();
    Self {
      source: source.clone(),
      sink: sink.clone(),
      is_platform_processed: false,
      maybe_capture: None,
      maybe_playback: None,
      stream_events,
      stop,
      thread: std::thread::spawn(|| {}),
    }
  }

  fn close(self) {
    let _ = self.stop.send(());
    if self.thread.join().is_err() {
      warn!("audio thread panicked");
    }
  }
}

/// Switches a running call to `source` and `sink`; returns the devices the call goes on with.
/// The new devices open before the old ones close, so a failure changes nothing. Two
/// voice-processing units don't run side by side in one process, so from one to another the old
/// one closes first, and comes back if the new one doesn't open.
fn switch_devices(
  devices: AudioDevices,
  source: &AudioSource,
  sink: &AudioSink,
  maybe_monitor: Option<MonitorReference>,
) -> (AudioDevices, Result<(), AudioDeviceError>) {
  if !(devices.is_platform_processed && uses_platform_voice_processing(source, sink)) {
    return match AudioDevices::open(source, sink, GoneDevice::Fail, maybe_monitor) {
      Ok(new_devices) => {
        devices.close();
        (new_devices, Ok(()))
      },
      Err(error) => (devices, Err(error)),
    };
  }
  let (old_source, old_sink) = (devices.source.clone(), devices.sink.clone());
  devices.close();
  match AudioDevices::open(source, sink, GoneDevice::Fail, maybe_monitor.clone()) {
    Ok(new_devices) => (new_devices, Ok(())),
    Err(error) => match AudioDevices::open(&old_source, &old_sink, GoneDevice::UseDefault, maybe_monitor) {
      Ok(old_devices) => (old_devices, Err(error)),
      // Neither opens: the call goes on without sound rather than ending; the supervisor of an
      // empty set has nothing to do, and the user sees the switch fail.
      Err(reopen_error) => {
        warn!(%reopen_error, "the previous audio devices didn't open again");
        (AudioDevices::silent(source, sink), Err(error))
      },
    },
  }
}

/// The voice-processing unit for the call's microphone and speakers (macOS, #2435), supervised
/// like the plain streams. `Ok(None)` where there is none or it didn't open (logged): the call
/// opens the plain devices instead. A chosen device that is gone fails with `gone` as
/// [`GoneDevice::Fail`] (a switch), and gives way to the default otherwise.
#[cfg(target_os = "macos")]
fn open_platform_processed(
  input: &AudioDeviceChoice,
  output: &AudioDeviceChoice,
  gone: GoneDevice,
  capture_tx: &mpsc::UnboundedSender<Vec<f32>>,
  buffer: &Arc<PlaybackBuffer>,
) -> Result<Option<Box<dyn Supervise>>, AudioDeviceError> {
  use crate::audio_device::chosen_device_name;
  use crate::voice_processing_io::{VoiceDevices, VoiceProcessingIo};
  let devices = VoiceDevices {
    maybe_microphone: chosen_device_name(input, AudioDirection::Microphone, gone == GoneDevice::Fail)?,
    maybe_speakers: chosen_device_name(output, AudioDirection::Speakers, gone == GoneDevice::Fail)?,
  };
  let stand_in_for = StandInDevices {
    is_microphone: devices.maybe_microphone.is_some(),
    is_speakers: devices.maybe_speakers.is_some(),
  };
  let defaults = VoiceDevices {
    maybe_microphone: None,
    maybe_speakers: None,
  };
  let capture_tx = capture_tx.clone();
  let buffer = Arc::clone(buffer);
  let open = move |_: RatePreference, target: OpenTarget| {
    let capture_tx = capture_tx.clone();
    let unit = VoiceProcessingIo::open(
      match target {
        OpenTarget::Chosen => &devices,
        OpenTarget::SystemDefault => &defaults,
      },
      move |samples| {
        // The call task may be gone; the device thread stops right after.
        let _ = capture_tx.send(samples.to_vec());
      },
      Arc::clone(&buffer),
    )?;
    let watch = Arc::clone(unit.watch());
    Ok((unit, watch))
  };
  Ok(match open(RatePreference::Current, OpenTarget::Chosen) {
    // One unit for both directions; a failure of it says the microphone, the side that matters
    // most to the others.
    Ok((unit, watch)) => Some(Box::new(
      SupervisedStream::running(AudioDirection::Microphone, unit, watch, open, Instant::now())
        .standing_in_for(stand_in_for),
    )),
    Err(error) => {
      warn!(%error, "the voice-processing unit didn't open; using the plain devices");
      None
    },
  })
}

#[cfg(not(target_os = "macos"))]
fn open_platform_processed(
  _input: &AudioDeviceChoice,
  _output: &AudioDeviceChoice,
  _gone: GoneDevice,
  _capture_tx: &mpsc::UnboundedSender<Vec<f32>>,
  _buffer: &Arc<PlaybackBuffer>,
) -> Result<Option<Box<dyn Supervise>>, AudioDeviceError> {
  Ok(None)
}

/// Whether a choice names a device (the system default can stand in for it, #2706).
fn is_chosen(choice: &AudioDeviceChoice) -> bool {
  matches!(choice, AudioDeviceChoice::Device(_))
}

/// The device an opener opens for `target`: the choice, or the system default standing in.
fn target_choice(choice: &AudioDeviceChoice, target: OpenTarget) -> AudioDeviceChoice {
  match target {
    OpenTarget::Chosen => choice.clone(),
    OpenTarget::SystemDefault => AudioDeviceChoice::Default,
  }
}

/// Opens the call's microphone, sending its samples to `capture_tx`: at the start and again after
/// it stopped.
fn input_opener(
  choice: AudioDeviceChoice,
  capture_tx: mpsc::UnboundedSender<Vec<f32>>,
) -> impl FnMut(RatePreference, OpenTarget, GoneDevice) -> Result<(AudioInput, Arc<StreamWatch>), AudioDeviceError>
{
  move |preference, target, gone| {
    let choice = target_choice(&choice, target);
    let open = |choice: &AudioDeviceChoice| {
      let capture_tx = capture_tx.clone();
      AudioInput::open_at(choice, preference, move |samples| {
        // The call task may be gone; the device thread stops right after.
        let _ = capture_tx.send(samples.to_vec());
      })
    };
    let input = match gone {
      GoneDevice::UseDefault => open_or_default(&choice, open)?,
      GoneDevice::Fail => open(&choice)?,
    };
    let watch = Arc::clone(input.watch());
    Ok((input, watch))
  }
}

/// Opens the call's speakers, playing `buffer`: at the start and again after they stopped.
fn output_opener(
  choice: AudioDeviceChoice,
  buffer: Arc<PlaybackBuffer>,
) -> impl FnMut(RatePreference, OpenTarget, GoneDevice) -> Result<(AudioOutput, Arc<StreamWatch>), AudioDeviceError>
{
  move |preference, target, gone| {
    let choice = target_choice(&choice, target);
    let open = |choice: &AudioDeviceChoice| AudioOutput::open_at(choice, preference, Arc::clone(&buffer));
    let output = match gone {
      GoneDevice::UseDefault => open_or_default(&choice, open)?,
      GoneDevice::Fail => open(&choice)?,
    };
    let watch = Arc::clone(output.watch());
    Ok((output, watch))
  }
}

/// The echo canceller's reference from the speakers' monitor (#2697): where the platform has one
/// and the call cancels echo.
fn monitor_reference(
  maybe_processor: Option<&Arc<crate::audio_processing::AudioProcessor>>,
  maybe_processing: Option<crate::audio_processing::AudioProcessingConfig>,
) -> Option<MonitorReference> {
  let processor = maybe_processor?;
  let cancels_echo = maybe_processing.is_some_and(|processing| processing.has_echo_cancellation);
  (cancels_echo && crate::audio_processing::AudioProcessor::IS_AVAILABLE && has_speaker_monitor()).then(
    || MonitorReference {
      processor: Arc::clone(processor),
      reference: EchoReference::new(),
    },
  )
}

/// The monitor of the sink the speakers play on, following the default sink for default speakers.
fn speaker_monitor(speakers: AudioDeviceChoice, monitor: MonitorReference) -> Box<dyn Supervise> {
  Box::new(SpeakerMonitor::start(
    move || {
      list_output_devices()
        .ok()
        .and_then(|outputs| monitor_target(&speakers, &outputs))
    },
    move |sink: &AudioDeviceId| {
      info!("opening the speakers' monitor for the echo canceller");
      let mut feed = monitor.feed();
      let choice = AudioDeviceChoice::Device(sink.clone());
      let input = AudioInput::open_at(&choice, RatePreference::Call, move |samples| feed.push(samples))?;
      let watch = Arc::clone(input.watch());
      Ok((input, watch))
    },
    Instant::now(),
  ))
}

/// The call's sound since the last report, for the debug log (#2418).
fn audio_report_of(
  capture: &mut CapturePipeline,
  mixer: &mut PlaybackMixer,
  devices: &AudioDevices,
  maybe_processor: Option<&crate::audio_processing::AudioProcessor>,
) -> AudioReport {
  let (microphone, sent) = capture.take_levels();
  AudioReport {
    microphone,
    sent,
    played: mixer.take_played_level(),
    maybe_playback: devices.maybe_playback.as_ref().map(|buffer| PlaybackQueue {
      queued_samples: buffer.len(),
      underruns: buffer.underruns(),
    }),
    echo: maybe_processor
      .map(|processor| processor.echo_stats())
      .unwrap_or_default(),
  }
}

/// Next microphone chunk, or pending forever without a microphone.
async fn recv_capture(maybe_capture: &mut Option<mpsc::UnboundedReceiver<Vec<f32>>>) -> Option<Vec<f32>> {
  match maybe_capture {
    Some(receiver) => receiver.recv().await,
    None => std::future::pending().await,
  }
}

async fn recv_screen_audio(maybe_screen_audio: &mut Option<ScreenAudio>) -> Option<Vec<f32>> {
  match maybe_screen_audio {
    Some(screen_audio) => screen_audio.samples.recv().await,
    None => std::future::pending().await,
  }
}

async fn write_signaling(mut send: SendStream, mut messages: mpsc::UnboundedReceiver<CallClientMessage>) {
  while let Some(message) = messages.recv().await {
    let Ok(body) = serde_json::to_vec(&message) else {
      warn!("could not encode a signaling message");
      continue;
    };
    let Ok(length) = u32::try_from(body.len()) else {
      continue;
    };
    let mut framed = length.to_be_bytes().to_vec();
    framed.extend_from_slice(&body);
    if let Err(error) = send.write_all(&framed).await {
      debug!(%error, "signaling write failed");
      return;
    }
  }
}

/// Reads framed signaling messages; reports how the link ended when the stream does.
async fn read_signaling(
  mut recv: RecvStream,
  connection: Connection,
  voice: std::sync::Weak<VoiceLink>,
  inputs: mpsc::UnboundedSender<LinkInput>,
) {
  let end = loop {
    let mut length = [0u8; 4];
    if let Err(error) = recv.read_exact(&mut length).await {
      break stream_end(&error, &connection).await;
    }
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_SIGNALING_BYTES {
      warn!(length, "signaling message too large");
      break LinkEnd::Lost;
    }
    let mut body = vec![0u8; length];
    if let Err(error) = recv.read_exact(&mut body).await {
      break stream_end(&error, &connection).await;
    }
    match serde_json::from_slice::<CallServerMessage>(&body) {
      // The SFU offers the own audio a connection of its own (#2141): the session's, not the call's.
      Ok(CallServerMessage::AudioSocket {
        secret,
        maybe_reflect_port,
      }) => {
        let input = LinkInput::SessionSecret {
          secret: secret.clone(),
          maybe_reflect_port,
        };
        if inputs.send(input).is_err() {
          return;
        }
        if let Some(voice) = voice.upgrade() {
          voice.attach(secret);
        }
      },
      Ok(message) => {
        if inputs.send(LinkInput::Signal(message)).is_err() {
          return;
        }
      },
      Err(error) => warn!(%error, "invalid signaling message"),
    }
  };
  // The call task may be gone.
  let _ = inputs.send(LinkInput::Ended(end));
}

/// The SFU finishes the signaling stream only on purpose (a refused join); a broken stream goes
/// with its connection, whose close reason tells a loss from a deliberate close.
async fn stream_end(error: &StreamReadExactError, connection: &Connection) -> LinkEnd {
  if matches!(error, StreamReadExactError::FinishedEarly(_)) {
    return LinkEnd::Closed;
  }
  match tokio::time::timeout(STREAM_CLOSE_WAIT, connection.closed()).await {
    Ok(error) => link_end(&error),
    // A connection without its signaling stream is of no use either.
    Err(_) => LinkEnd::Lost,
  }
}

/// Reads the WebSocket fallback; closes end the link as on QUIC.
async fn read_fallback(
  stream: std::pin::Pin<
    Box<
      dyn futures_util::Stream<
          Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>,
        > + Send,
    >,
  >,
  received: Arc<AtomicU64>,
  sender: FallbackSender,
  audio: Arc<AudioLink>,
  inputs: mpsc::UnboundedSender<LinkInput>,
) {
  let delivering = inputs.clone();
  let end = read_socket(stream, received, sender, move |input| {
    let input = match input {
      // The SFU offers the own audio a connection of its own (#1979): the session's, not the call's.
      SocketInput::Signal(CallServerMessage::AudioSocket { secret, .. }) => {
        audio.attach(secret);
        return true;
      },
      SocketInput::Signal(message) => LinkInput::Signal(message),
      SocketInput::Datagram(bytes) => LinkInput::Datagram(ReadDatagram {
        bytes,
        read_at: Instant::now(),
      }),
    };
    delivering.send(input).is_ok()
  })
  .await;
  let end = match end {
    SocketEnd::Closed(code) if is_going_away(code) => LinkEnd::GoingAway,
    SocketEnd::Closed(code) => application_close_end(u64::from(code)),
    SocketEnd::Lost => LinkEnd::Lost,
  };
  // The call task may be gone.
  let _ = inputs.send(LinkInput::Ended(end));
}

/// What happened on the call's direct path, or `None` when one of its deadlines passed; never
/// without a direct path. A deadline already past waits for the call's timer, which polls it too.
async fn next_direct(maybe_direct: &mut Option<DirectPath>) -> Option<DirectInput> {
  let Some(direct) = maybe_direct else {
    return std::future::pending().await;
  };
  let maybe_deadline = direct
    .next_deadline()
    .filter(|deadline| *deadline > Instant::now());
  tokio::select! {
    input = direct.next_input() => Some(input),
    () = sleep_until(maybe_deadline) => None,
  }
}

async fn sleep_until(maybe_deadline: Option<Instant>) {
  match maybe_deadline {
    Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
    None => std::future::pending().await,
  }
}

/// What the connection details say of the media's path (#127).
#[cfg(feature = "call-view")]
fn media_path(maybe_direct: Option<&DirectPath>) -> teamcraft_client_api::video_stats::MediaPath {
  use teamcraft_client_api::video_stats::MediaPath;
  match maybe_direct {
    Some(direct) if direct.state() == crate::direct_path::PathState::Direct => MediaPath::Direct {
      maybe_rtt_ms: direct
        .rtt()
        .map(|rtt| u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX)),
    },
    _ => MediaPath::Relay,
  }
}

async fn read_datagrams(connection: Connection, inputs: mpsc::UnboundedSender<LinkInput>) {
  loop {
    match connection.receive_datagram().await {
      Ok(datagram) => {
        let read = ReadDatagram {
          bytes: datagram.payload(),
          read_at: Instant::now(),
        };
        if inputs.send(LinkInput::Datagram(read)).is_err() {
          return;
        }
      },
      Err(error) => {
        // The call task may be gone.
        let _ = inputs.send(LinkInput::Ended(link_end(&error)));
        return;
      },
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  mod video_stalls {
    use super::*;

    #[test]
    fn flowing_video_is_no_stall() {
      let before = stats(100, 300, 290, 10);
      let after = stats(400, 1200, 1190, 10);
      assert_eq!(video_stall(&VideoTrackKind::Camera, &before, &after), None);
    }

    #[test]
    fn a_camera_without_frames_stalls_but_a_still_screen_does_not() {
      let before = stats(100, 300, 300, 0);
      assert_eq!(
        video_stall(&VideoTrackKind::Camera, &before, &before),
        Some(VideoStall::Capture)
      );
      // Screen captures deliver frames only when something on the screen changes.
      assert_eq!(video_stall(&VideoTrackKind::Screen, &before, &before), None);
    }

    #[test]
    fn frames_without_pictures_are_an_encoder_stall() {
      let before = stats(100, 300, 300, 0);
      let after = stats(400, 300, 300, 0);
      assert_eq!(
        video_stall(&VideoTrackKind::Screen, &before, &after),
        Some(VideoStall::Encoder)
      );
    }

    #[test]
    fn pictures_that_never_leave_are_a_send_stall_but_paused_layers_are_not() {
      let before = stats(100, 300, 0, 300);
      let after = stats(400, 1200, 0, 1200);
      assert_eq!(
        video_stall(&VideoTrackKind::Camera, &before, &after),
        Some(VideoStall::Sending)
      );
      // Nobody watches: every picture is paused, which is no failure.
      let mut paused = stats(400, 1200, 0, 300);
      paused.pictures_paused = 900;
      assert_eq!(video_stall(&VideoTrackKind::Camera, &before, &paused), None);
    }

    fn stats(captured: u64, encoded: u64, sent: u64, dropped: u64) -> VideoStats {
      VideoStats {
        frames_captured: captured,
        pictures_encoded: encoded,
        pictures_sent: sent,
        pictures_dropped: dropped,
        ..VideoStats::default()
      }
    }
  }

  /// Issue #420 for calls: nothing answers QUIC on the SFU's IPv6 address (the handshake is
  /// swallowed, as on a broken route), IPv4 works. The call connects over IPv4.
  #[tokio::test]
  async fn the_sfu_handshake_falls_back_to_ipv4() {
    let identity = wtransport::Identity::self_signed(["localhost"]).unwrap();
    let hash: [u8; 32] = *identity.certificate_chain().as_slice()[0].hash().as_ref();
    let config = wtransport::ServerConfig::builder()
      .with_bind_address(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
      .with_identity(identity)
      .build();
    let server = Endpoint::server(config).unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
      let mut sessions = Vec::new();
      loop {
        if let Ok(request) = server.accept().await.await
          && let Ok(connection) = request.accept().await
        {
          sessions.push(connection);
        }
      }
    });
    // Nothing listens for UDP on [::1] at this port. The kernel answers with ICMP "port
    // unreachable", but the client's socket is unconnected and quinn doesn't act on ICMP errors,
    // so the handshake just waits, like on a route that swallows packets. Should a platform report
    // the error and fail the attempt at once, IPv4 starts right away and the elapsed-time check
    // below would fail: that would be a change in the test's assumption, not in the racing.
    let silent_v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let url = format!("https://localhost:{port}/call");
    let resilience = ResilienceConfig::default();
    let hashes = [hash];
    let started = Instant::now();
    let racing = race(vec![silent_v6, v4], ATTEMPT_DELAY, |address| {
      connect_to(&url, address, &hashes, &resilience, TrafficClass::BestEffort)
    });
    let (_endpoint, connection) = tokio::time::timeout(Duration::from_secs(5), racing)
      .await
      .expect("fell back to IPv4 within the timeout")
      .unwrap();
    assert_eq!(connection.remote_address().ip().to_canonical(), v4.ip());
    assert!(started.elapsed() >= ATTEMPT_DELAY, "IPv6 was not tried first");
  }

  #[test]
  fn a_new_local_address_toward_the_sfu_is_a_network_change() {
    let start = Instant::now();
    let mut route = RouteWatch::new();
    let wifi: IpAddr = "192.0.2.10".parse().unwrap();
    let mobile: IpAddr = "2001:db8::7".parse().unwrap();
    assert!(route.is_due(start));
    assert!(
      !route.on_route(Some(wifi), start),
      "the first lookup is the baseline"
    );
    assert!(!route.is_due(start + Duration::from_millis(500)));
    assert!(!route.on_route(Some(wifi), start + ROUTE_CHECK_INTERVAL));
    assert!(route.on_route(Some(mobile), start + 2 * ROUTE_CHECK_INTERVAL));
    assert!(
      route.on_route(None, start + 3 * ROUTE_CHECK_INTERVAL),
      "no route at all"
    );
  }

  /// Stats for nerds (#938): a layer that fell back to software makes the track's encoding
  /// software; none named yet is unknown.
  #[cfg(feature = "call-view")]
  #[test]
  fn encoders_are_told_hardware_or_software_by_their_names() {
    use teamcraft_client_api::video_stats::EncoderImplementation;

    let implementation = |names: &str| encoder_info(names).map(|info| info.implementation);
    assert_eq!(
      implementation("vtenc_h264"),
      Some(EncoderImplementation::Hardware)
    );
    assert_eq!(implementation("OpenH264"), Some(EncoderImplementation::Software));
    assert_eq!(
      implementation("vtenc_h264, OpenH264"),
      Some(EncoderImplementation::Software)
    );
    assert_eq!(implementation(""), None);
    assert_eq!(
      encoder_info("mfh264enc").map(|info| info.name).as_deref(),
      Some("mfh264enc")
    );
  }

  #[test]
  fn only_the_sfu_going_away_is_a_close_to_rejoin_after() {
    assert_eq!(
      application_close_end(u64::from(SFU_GOING_AWAY_CLOSE_CODE)),
      LinkEnd::GoingAway
    );
    // A leave, a host's removal or end, a replaced connection: final.
    for code in [0, 0x4801, 0x4802, 0x4804] {
      assert_eq!(application_close_end(code), LinkEnd::Closed, "{code:#x}");
    }
  }

  /// The SFU moved the session to another connection (#1309): neither the end of the call nor a
  /// loss, on QUIC and on the fallback alike (whose close frame carries the same code).
  #[test]
  fn a_moved_session_closes_its_old_connection_with_its_own_code() {
    assert_eq!(
      application_close_end(u64::from(SFU_SWITCHED_CLOSE_CODE)),
      LinkEnd::Switched
    );
  }

  /// A try still running when the fallback broke (#1338): the SFU may move the session to it in
  /// that moment, so its link stays open until the rejoin is back in the call.
  mod lost_tries {
    use super::*;

    #[tokio::test]
    async fn a_link_the_try_brings_after_the_loss_is_kept_until_the_rejoin_settles() {
      let (link, probe) = probe_link();
      let (answer, answered) = oneshot::channel::<()>();
      let running = tokio::spawn(async move {
        // The SFU's `switched` comes after the fallback broke.
        let _ = answered.await;
        Ok(SwitchedLink {
          link,
          early: Vec::new(),
        })
      });
      let lost = LostTry::keep(running);
      answer.send(()).unwrap();
      for _ in 0..10 {
        tokio::task::yield_now().await;
      }
      assert!(lost.kept.is_finished());
      assert!(!probe.is_closed(), "kept open for the rejoin");
      drop(lost);
      assert!(probe.is_closed(), "closed once the rejoin settled");
    }

    #[tokio::test]
    async fn a_try_still_running_runs_on_until_the_rejoin_settles() {
      let (link, probe) = probe_link();
      let running = tokio::spawn(async move {
        std::future::pending::<()>().await;
        Ok(SwitchedLink {
          link,
          early: Vec::new(),
        })
      });
      let lost = LostTry::keep(running);
      for _ in 0..10 {
        tokio::task::yield_now().await;
      }
      assert!(!probe.is_closed(), "not aborted");
      drop(lost);
      for _ in 0..10 {
        tokio::task::yield_now().await;
      }
      assert!(probe.is_closed(), "aborted with the rest");
    }

    /// A link whose drop shows in the returned sender.
    fn probe_link() -> (Link, mpsc::UnboundedSender<LinkInput>) {
      let (signal_out, _) = mpsc::unbounded_channel();
      let (probe, inputs) = mpsc::unbounded_channel();
      let link = Link {
        path: LinkPath::Fallback {
          sender: FallbackSender::new(MediaQueueConfig::default()),
          received: Arc::new(AtomicU64::new(0)),
          audio: Arc::new(AudioLink::new(
            "ws://127.0.0.1:1/call",
            Vec::new(),
            None,
            WriterConfig {
              ping_interval: Duration::from_secs(1),
              write_timeout: Duration::from_secs(1),
            },
          )),
        },
        signal_out,
        inputs,
        tasks: Vec::new(),
      };
      (link, probe)
    }
  }

  #[test]
  fn an_http3_error_is_a_loss_to_rejoin_after() {
    // H3_FRAME_UNEXPECTED and QPACK's last error from the SFU's HTTP/3 layer.
    for code in [0x105, 0x202] {
      assert_eq!(application_close_end(code), LinkEnd::Lost, "{code:#x}");
    }
    // H3_NO_ERROR: how the session close (the capsule) ends the QUIC connection.
    assert_eq!(application_close_end(0x100), LinkEnd::Closed);
    assert_eq!(
      link_end(&ConnectionError::LocallyClosed),
      LinkEnd::Closed,
      "our own leave"
    );
  }

  #[test]
  fn a_connection_accepts_the_pinned_and_the_tickets_certificates() {
    assert!(accepted_hashes(None, &[]).is_empty(), "trusted roots");
    assert_eq!(accepted_hashes(None, &[[1; 32], [2; 32]]), vec![[1; 32], [2; 32]]);
    assert_eq!(
      accepted_hashes(Some([1; 32]), &[[1; 32], [3; 32]]),
      vec![[1; 32], [3; 32]]
    );
  }

  #[test]
  fn fresh_sockets_keep_the_family_and_ipv6_is_dual_stack() {
    let v6 = bind_wildcard(true).unwrap();
    assert!(v6.local_addr().unwrap().is_ipv6());
    assert!(!Socket::from(v6).only_v6().unwrap());
    let v4 = bind_wildcard(false).unwrap();
    assert!(v4.local_addr().unwrap().is_ipv4());
  }

  #[test]
  fn loopback_peers_are_reached_from_loopback() {
    let v6 = local_route_to(SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 4433));
    assert_eq!(v6, Some(Ipv6Addr::LOCALHOST.into()));
    // An IPv4 peer as a dual-stack socket reports it: looked up as IPv4.
    let mapped = SocketAddr::new(Ipv4Addr::LOCALHOST.to_ipv6_mapped().into(), 4433);
    assert_eq!(local_route_to(mapped), Some(Ipv4Addr::LOCALHOST.into()));
  }
}
