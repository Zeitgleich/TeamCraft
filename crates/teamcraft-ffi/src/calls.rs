//! Calls for the mobile apps: the engine thread prepares a join (token, device signer, verified
//! devices; e2ee.md §8) and the media runs in `teamcraft-media`'s native driver on a call thread of
//! its own. The app integrates the call with the platform (Android Telecom) and drives it through
//! [`CallSession`]; [`CallListener`] tells it about rings and the call's state.
//!
//! Network changes: the call listens to the same signal as the gateway (`TeamCraft::network_changed`,
//! fed by Android's `NetworkCallback` and iOS's `NWPathMonitor`). The connection migrates to the
//! new network, or the call rejoins with a fresh token from the engine thread; meanwhile the state
//! is [`CallPhase::Reconnecting`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::StreamExt;
use teamcraft_client_api::calls::{MAX_KEPT_REACTIONS, RingbackTone};
use teamcraft_core::client::{CallKeySigner, DirectMediaInputs, RefreshedCallDevices};
use teamcraft_core::connection::{ConnectionState as CoreConnectionState, ConnectionStatus, NetworkChanges};
use teamcraft_crypto::call_binding::{CallBindingError, CallId as CryptoCallId, SignedCallKeyBinding};
use teamcraft_crypto::call_recording::ConsentAnswer;
use teamcraft_crypto::identity::VerifiedDevice;
use teamcraft_media::audio_io::{AudioDeviceChoice, AudioDirection, AudioSink, AudioSource};
use teamcraft_media::audio_processing::AudioProcessingConfig;
use teamcraft_media::bwe::BweConfig;
use teamcraft_media::call_auth::{CallBindingSigner, DeviceCallKeyAuthenticator};
use teamcraft_media::call_cues::StatusCues;
use teamcraft_media::call_engine::{CallEngineConfig, CallEngineEvent, OwnPublication, OwnVideoEnd};
use teamcraft_media::call_native::{
  DirectPathConfig, DirectPathTrust, JoinTicketSource, NativeCall, NativeCallConfig, NativeCallError,
  RefreshedTrust, TicketFuture, TrustFuture, TrustSource, measure_link,
};
use teamcraft_media::call_presence::{PresenceCues, PresenceSetup};
use teamcraft_media::call_recording_notice::Recorder;
use teamcraft_media::call_resilience::{CallTransport, JoinTicket, JoinTicketError, ResilienceConfig};
use teamcraft_media::captions::CaptionUpdate;
use teamcraft_media::datagram::SimulcastLayer;
use teamcraft_media::fallback_link::{FallbackSocket, fallback_opener};
use teamcraft_media::link_probe::{LinkProbeTarget, PriorLink};
use teamcraft_media::openh264_library;
use teamcraft_media::ringback::{Farewell, RingEndTone};
use teamcraft_media::rtp::RtpTimestamp;
use teamcraft_media::video::{
  EncodedVideoFrame, ScreenProfile, VideoResolution, simulcast_layers, within_layer_limit,
};
use teamcraft_media::video_capture::CaptureFormat;
use teamcraft_media::video_pipeline::{VideoSendConfig, preferred_encoders};
use teamcraft_proto::{
  AudioCodec, CallJoinTokenResponse, CallReaction, ConversationId, DeviceId, ErrorCode, GatewayEvent,
  MediaCapabilities, MediaStreamId, RingEndCause, ScreenContentMode, ScreenSharePolicy,
  ScreenShareResolution, UserId, VideoCodec, VideoLayerInfo, VideoTrack, VideoTrackKind,
};
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{debug, info, warn};

use crate::call_captions::{self, CaptionLineInfo, CaptionRecognizer, CaptionRun, CaptionsStop};
use crate::engine::{Job, posted_job};

use crate::error::TeamCraftError;
use crate::screen_audio::{AppScreenAudio, ScreenAudioSlot};
use crate::video::{AppCapture, CameraFrame, FrameSlot, ScreenFrame, VideoFrameRgba, i420_to_rgba};

/// The app's network changes, as the core hands them out.
type NetworkChangeStream = futures_channel::mpsc::UnboundedReceiver<()>;

/// Worker threads of a call's runtime: network and engine; audio has its own thread.
const CALL_WORKER_THREADS: usize = 2;
/// Simulcast layers a phone sends: its uplink and encoder are small.
const CAMERA_LAYERS: u8 = 2;
const CAMERA_BITRATE_BPS: u32 = 800_000;
/// Simulcast layers a phone sends of its screen: the picture and a half-size one for weak links.
const SCREEN_LAYERS: u8 = 2;
/// Frames per second a phone shares its screen at: screen content, where text stays sharp and
/// the encoder and battery rest. A still screen sends no new frames at all (the call repeats the
/// last picture now and then).
const SCREEN_FRAMERATE: u8 = 15;
/// The highest layer a phone receives of other devices' tracks (0 is the smallest).
const RECEIVE_MAX_LAYER: u8 = 1;
/// What an app that decodes video itself ([`EncodedVideoListener`]) is handed: H.264 access units
/// only (iOS: VideoToolbox).
const ENCODED_VIDEO_DECODERS: [VideoCodec; 1] = [VideoCodec::H264];

/// Told about rings and about the call this device is in. Called from the engine and call
/// threads; implementations hand over to their UI thread.
#[uniffi::export(with_foreign)]
pub trait CallListener: Send + Sync {
  fn on_call_state(&self, state: CallStateInfo);
  /// Someone calls this user in a conversation (ring it, e.g. as an incoming Telecom call).
  fn on_incoming_call(&self, call: IncomingCallInfo);
  /// The conversation's call stopped ringing (answered elsewhere, declined or ended).
  fn on_ring_ended(&self, conversation_id: String);
  /// The server says the call this device is in moved into the meeting chat `to_conversation_id`
  /// because somebody added people (docs/meetings.md, "A call becomes a meeting"). Nothing moves
  /// on this alone: ask `call_move_offer` (again on later changes, until the announcement from
  /// the DM's encryption group is in), show who moved it and whom they added, and on the user's
  /// tap `accept_call_move`, then join the room's call.
  fn on_call_moved(&self, from_conversation_id: String, to_conversation_id: String);
  /// Somebody knocked at the lobby of `meeting_id`, or their device is now set up (#1859). Sent
  /// to its hosts only: a host in the meeting's call reads the lobby again (`meeting_lobby`).
  fn on_lobby_knock(&self, meeting_id: String);
}

/// An announced move of a DM call into a meeting room: who moved it and whom they added.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CallMoveInfo {
  pub by_user_id: String,
  pub added_user_ids: Vec<String>,
  /// This device asked for the move (`add_people_to_call` here): follow it without a tap. Any
  /// other move, the user's own from another device included, waits for the user's tap.
  pub is_requested_here: bool,
}

/// The notetaker in a call as the call screen shows it (e2ee.md §8.2): who it is comes from the
/// verified policy, whether it is in the call from the call's participants, never from what the
/// server or the notetaker say about themselves.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotetakerCallInfo {
  /// The notetaker's account: its tile reads "Notetaker".
  pub bot_user_id: String,
  /// Where the audio goes, for the notice.
  pub transcription_model: String,
  /// It is in the call now: the notice shows for everybody.
  pub is_present: bool,
  /// It is a member of the call's conversation: "Add notetaker" asks it in there. Otherwise
  /// `bring_in_notetaker` adds it first where the user can (a channel whose members the user
  /// manages, a meeting the user organizes), or the call moves into a room with it.
  pub is_member: bool,
  /// "Add notetaker": the policy lets the user ask it in and it isn't in the call yet.
  pub can_invite: bool,
  /// "Remove notetaker" (`send_notetaker_away`).
  pub can_stop: bool,
  /// Why "Add notetaker" shows, but disabled (issue #1290): the policy doesn't let the user ask it
  /// in. `None` while the button is offered and where it doesn't show at all.
  pub maybe_refusal: Option<NotetakerRefusal>,
}

/// Why the policy doesn't let the user ask the notetaker in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NotetakerRefusal {
  /// Guests never ask it in.
  Guest,
  /// Only workspace admins may (`inviters: admins`).
  AdminsOnly,
}

impl From<teamcraft_client_api::notetaker::NotetakerInCall> for NotetakerCallInfo {
  fn from(notetaker: teamcraft_client_api::notetaker::NotetakerInCall) -> Self {
    Self {
      bot_user_id: notetaker.bot.to_string(),
      transcription_model: notetaker.transcription_model,
      is_present: notetaker.is_present,
      is_member: notetaker.is_member,
      can_invite: notetaker.can_invite,
      can_stop: notetaker.can_stop,
      maybe_refusal: notetaker.maybe_refusal.map(|refusal| match refusal {
        teamcraft_client_api::notetaker::NotetakerRefusal::Guest => NotetakerRefusal::Guest,
        teamcraft_client_api::notetaker::NotetakerRefusal::AdminsOnly => NotetakerRefusal::AdminsOnly,
      }),
    }
  }
}

/// Told about other devices' video in the call and their decoded frames (on decoder threads).
#[uniffi::export(with_foreign)]
pub trait VideoListener: Send + Sync {
  /// The other devices' video tracks now in the call; each is received and decoded.
  fn on_video_tracks(&self, tracks: Vec<VideoTrackInfo>);
  fn on_video_frame(&self, frame: VideoFrameRgba);
}

/// Video for apps that do the codec work themselves (iOS: VideoToolbox; OpenH264 can't be
/// downloaded into an iOS app). The engine encrypts, packetizes and forwards H.264 access units in
/// Annex B form and hands received ones over undecoded. Used instead of [`VideoListener`] and
/// `start_camera`: while a listener is set, the core neither decodes nor encodes video itself.
/// Called from the call thread; implementations hand over to their own queues.
#[uniffi::export(with_foreign)]
pub trait EncodedVideoListener: Send + Sync {
  /// Another device published a camera or screen track; call `watch_encoded_video` to receive it.
  fn on_remote_video_track(&self, track: RemoteVideoTrack);
  /// A track was unpublished or its device left.
  fn on_remote_video_ended(&self, stream_id: String);
  /// One encoded frame of a watched track.
  fn on_remote_video_frame(&self, frame: RemoteVideoFrame);
  /// Encode a keyframe (with SPS and PPS) of the camera soon: a receiver joined or lost a frame.
  fn on_keyframe_requested(&self);
  /// Encode the camera at this bitrate from now on (#1989): what the uplink has room for next to
  /// the voice, down to a quarter of the published bitrate before the camera stops. 0: nothing of
  /// it goes out now (no receiver, or the uplink holds it back for the voice); encode nothing until
  /// a rate comes again, then start with a keyframe.
  fn on_camera_bitrate(&self, bitrate_bps: u32);
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteVideoTrack {
  pub stream_id: String,
  /// The publishing device.
  pub device_id: String,
  pub is_screen: bool,
  /// The track's codec is among the phone's decoders (H.264). Otherwise (#1838: a browser that
  /// can't encode H.264 sends AV1 or VP9) the app doesn't watch it and its tile says why it shows
  /// no video; the mirror of `RemoteVideoTrack::is_undecodable` in teamcraft-client-api.
  #[uniffi(default = true)]
  pub is_playable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteVideoFrame {
  pub stream_id: String,
  pub is_keyframe: bool,
  /// 90 kHz RTP clock.
  pub timestamp: u32,
  /// An H.264 access unit in Annex B form; keyframes carry SPS and PPS.
  pub data: Vec<u8>,
}

/// The app's handle on the call this device is in.
#[derive(uniffi::Object)]
pub struct CallSession {
  controls: mpsc::UnboundedSender<Control>,
  /// Keeps the ringback setting for this and later calls.
  hub: CallHub,
  camera: FrameSlot,
  screen: FrameSlot,
  screen_audio: ScreenAudioSlot,
  /// The verified workspace policy's limit on shares, as it was when the call was joined.
  screen_policy: ScreenSharePolicy,
}

/// The picture a phone captures its screen at for a share ([`CallSession::start_screen_share`]):
/// the screen's size within the workspace's limit, upright as the screen is. The app sizes its
/// capture (a virtual display) to it, so the system scales and nothing is converted twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ScreenCaptureSize {
  pub width: u16,
  pub height: u16,
  /// At most this many pictures a second; a still screen delivers fewer.
  pub max_framerate: u8,
}

/// Another device's video track.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VideoTrackInfo {
  pub stream_id: u32,
  pub device_id: String,
  pub is_screen: bool,
}

/// Somebody else's recording that asks this device for consent (#2115), and this device's
/// answer. Only verified asks are listed: nobody is asked on the server's word.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RecordingConsentInfo {
  pub recorder_user_id: String,
  /// It waits for answers and records nothing yet.
  pub is_asking: bool,
  pub answer: RecordingConsentAnswer,
}

/// This device's answer to a recording that asks for consent (#2115).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RecordingConsentAnswer {
  /// Not answered yet: the voice stays out until it allows it. The app asks.
  Unanswered,
  Allowed,
  Declined,
}

/// Somebody else's reaction in the call (#2324).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CallReactionInfo {
  /// Counts up within the call.
  pub id: u64,
  pub user_id: String,
  /// The reaction's stable name (`thumbs_up`, `applause`, …), for its spoken name.
  pub reaction: String,
  /// The emoji it shows as (user content, not an icon).
  pub emoji: String,
}

/// A reaction the call's picker offers (#2324).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CallReactionChoice {
  /// The stable name to send ([`CallSession::send_reaction`]) and to name it by.
  pub reaction: String,
  pub emoji: String,
}

/// The reactions a call offers, in the picker's order (#2324): the same set on every platform.
#[uniffi::export]
pub fn call_reactions() -> Vec<CallReactionChoice> {
  CallReaction::ALL
    .iter()
    .filter_map(|reaction| {
      reaction.emoji().map(|emoji| CallReactionChoice {
        reaction: reaction.as_str().to_owned(),
        emoji: emoji.to_owned(),
      })
    })
    .collect()
}

/// One other device in the call and whose it is (to name a video tile by its device).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CallPeer {
  pub device_id: String,
  pub user_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CallStateInfo {
  pub conversation_id: String,
  pub phase: CallPhase,
  pub is_muted: bool,
  /// Nothing of the call is played.
  pub is_deafened: bool,
  /// This device sends its camera.
  pub is_camera_on: bool,
  /// This device shares its screen. Turns off by itself when the share's track ended (its
  /// encoder kept failing), so the app stops capturing then.
  #[uniffi(default = false)]
  pub is_sharing_screen: bool,
  /// The share's sound (what other apps play) is sent too.
  #[uniffi(default = false)]
  pub is_sharing_screen_sound: bool,
  /// The user whose screen share replaced this device's (a call has one at a time): the share
  /// turned off, and the app says who took over. Cleared when this device shares again.
  #[uniffi(default = None)]
  pub maybe_screen_share_taken_over_by: Option<String>,
  /// End-to-end encrypted with every participant's device verified.
  pub is_secured: bool,
  /// Other devices in the call.
  pub participant_count: u32,
  /// The people of those devices, each once (verified against the conversation's group): who is
  /// in the call, e.g. for "Add people" (`add_people_to_call`).
  pub participant_user_ids: Vec<String>,
  /// The other devices in the call, with their users.
  pub peers: Vec<CallPeer>,
  /// The users whose audio is forwarded right now, loudest first (the speaking ring).
  pub speaking_user_ids: Vec<String>,
  /// The users who muted their microphone (all of their devices in the call have).
  pub muted_user_ids: Vec<String>,
  /// Of those, the ones whose connection was lost and who are rejoining.
  pub reconnecting_count: u32,
  /// The users all of whose devices are rejoining.
  pub reconnecting_user_ids: Vec<String>,
  /// The users with a device whose call key binding did not verify: that device is kept out of the
  /// call's encryption group and gets no audio or video. Marked "not verified" on their tile.
  #[uniffi(default = [])]
  pub unverified_user_ids: Vec<String>,
  /// The people who record the call, from their signed notices (e2ee.md §8.3, #216): the call
  /// screen shows who records for as long as they do; nothing hides it.
  #[uniffi(default = [])]
  pub recording_user_ids: Vec<String>,
  /// The others' recordings that ask this device for consent, and its answers (#2115): an
  /// unanswered one is asked about ("Allow" / "Don't allow"), an answered one can be changed.
  #[uniffi(default = [])]
  pub recording_consents: Vec<RecordingConsentInfo>,
  /// The people left out of a running recording that asked for consent (they declined or haven't
  /// allowed it, #2115): their tile says "Not recorded".
  #[uniffi(default = [])]
  pub left_out_of_recording_user_ids: Vec<String>,
  /// The call runs on the fallback for networks that block UDP (ARCHITECTURE.md §6.6): the app says
  /// quality may be lower.
  #[uniffi(default = false)]
  pub is_on_limited_network: bool,
  /// The own video is held back while the own voice is lost on the uplink (#1871, #1891): the app
  /// says so, so nobody wonders why the camera froze.
  #[uniffi(default = false)]
  pub is_video_held_for_voice: bool,
  /// The SFU holds the others' video back while this device's voice is lost on the way (#1891):
  /// the app says the voice goes first.
  #[uniffi(default = false)]
  pub is_video_yielded_for_voice: bool,
  /// The microphone stopped and couldn't be opened again for a while (#2692); the call keeps
  /// trying, and the app says so until it works again or the devices change.
  #[uniffi(default = false)]
  pub is_microphone_failed: bool,
  /// The speakers stopped and couldn't be opened again for a while (#2692), as above.
  #[uniffi(default = false)]
  pub is_speakers_failed: bool,
  /// Others' video tracks ([`RemoteVideoTrack::stream_id`]) whose publisher holds them back now,
  /// typically for its voice (#1891): their tiles say so instead of a frozen picture.
  #[uniffi(default)]
  pub paused_video_stream_ids: Vec<String>,
  /// The users with a raised hand (#2324): their tiles show it. Lowered when they leave.
  #[uniffi(default = [])]
  pub raised_hand_user_ids: Vec<String>,
  /// This device's hand is raised (#2324), as the call has it.
  #[uniffi(default = false)]
  pub is_hand_raised: bool,
  /// The others' latest reactions (#2324), oldest first, at most [`MAX_KEPT_REACTIONS`]: the app
  /// floats each one whose id is above the last it showed, and says it to screen readers.
  #[uniffi(default = [])]
  pub reactions: Vec<CallReactionInfo>,
  /// Live captions on this device are on (#215): the captions panel shows.
  #[uniffi(default = false)]
  pub is_captions_on: bool,
  /// Their latest lines, oldest first, at most a dozen; a line not final yet is replaced by the same
  /// `id` as the speaker goes on. Only on this device: nothing of it is sent anywhere.
  #[uniffi(default = [])]
  pub captions: Vec<CaptionLineInfo>,
  /// Captions went off by themselves, and why: the app says so once. Cleared when they start again.
  #[uniffi(default = None)]
  pub maybe_captions_stop: Option<CaptionsStop>,
  /// The code participants compare to rule out a man in the middle (once secured).
  pub maybe_privacy_code: Option<String>,
  /// Why the call ended (with [`CallPhase::Ended`]).
  pub maybe_end_reason: Option<CallEndReason>,
  /// This device couldn't be added to the call's end-to-end encryption (#1555): no media flows.
  /// The app offers to leave, or to join again once this many seconds after the failure passed
  /// (0: at once).
  #[uniffi(default = None)]
  pub maybe_encryption_retry_after_secs: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CallPhase {
  Connecting,
  Connected,
  /// The connection was lost; the call is rejoining (media paused). Show "reconnecting", not
  /// "ended": the others keep this device's place for a while.
  Reconnecting,
  Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CallEndReason {
  Left,
  RemovedByHost,
  EndedByHost,
  /// The connection to the call broke (and rejoining failed within the grace period).
  Failed,
  /// The call broke off and couldn't be resumed while the chat server stayed connected: the call
  /// server went away (restarted or crashed) and didn't come back in time (issue #427).
  ServerLost,
  /// The SFU refused the join: the account is already in the call on as many devices as it
  /// allows (`call_device_limit`; the join token request reports the same as an error).
  DeviceLimit,
}

/// Which call status sounds play: a soft repeating tone while this device reconnects, short
/// tones when it is back or the call is lost, and a quieter one when someone else drops. They are
/// mixed into the call's own playback, so they follow its route (earpiece, speaker, Bluetooth).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CallStatusSounds {
  All,
  /// Only the sounds about this device's own connection.
  OwnOnly,
  Off,
}

/// The sounds of people answering, joining and leaving a call, and of somebody waiting in the
/// lobby of a meeting this user hosts (#2493). Mixed into the call's own playback like the status
/// sounds, so they follow its route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CallPresenceSounds {
  pub answered: bool,
  pub joined: bool,
  pub left: bool,
  pub lobby: bool,
  /// 0 to 100.
  pub volume_percent: u8,
  /// Above this many people in the call, joins and leaves make no sound.
  pub max_participants: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IncomingCallInfo {
  pub conversation_id: String,
  pub caller_user_id: String,
  /// The ringing call, which `TeamCraft::decline_call` names (#2500).
  pub call_id: String,
}

/// Why the ring of this device's 1:1 call ended with nobody else in it (#2500): what the app says
/// ("No answer", "Declined", "Busy") as the device leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UnansweredReason {
  /// The ring timed out (or the server gave a cause this version doesn't know).
  NoAnswer,
  Declined,
  Busy,
}

/// Everything joining a conversation's call needs from the core (e2ee.md §8).
pub(crate) struct CallPreparation {
  pub(crate) conversation: ConversationId,
  pub(crate) join: CallJoinTokenResponse,
  pub(crate) user_id: UserId,
  pub(crate) device_id: DeviceId,
  /// Signs this device's per-call DAVE key; the device key itself stays in the core.
  pub(crate) signer: CallKeySigner,
  /// The conversation's devices (this one included) whose certificates verified.
  pub(crate) devices: Vec<VerifiedDevice>,
  /// How large screen shares may be under the verified workspace policy (#565).
  pub(crate) screen_policy: ScreenSharePolicy,
  /// What a direct path of a 1:1 call goes by (#127); `None` keeps the call on the SFU.
  pub(crate) maybe_direct_media: Option<DirectMediaInputs>,
  /// The recorder and notetaker bots: they come and go silently (#2493).
  pub(crate) bot_users: Vec<UserId>,
}

/// Where call events meet the app's listener: the engine feeds it gateway events, call threads
/// feed it the call's state.
#[derive(Clone, Default)]
pub(crate) struct CallHub {
  inner: Arc<Mutex<HubState>>,
  running: RunningCalls,
}

/// The calls running in the user's conversations, as the gateway reports them, with the people in
/// each: the lists and the conversation show them (issue #1352). Shared with the app's handle, so
/// reading it never waits for the engine.
#[derive(Clone, Default)]
pub(crate) struct RunningCalls(Arc<Mutex<BTreeMap<ConversationId, Vec<UserId>>>>);

#[derive(Default)]
struct HubState {
  maybe_listener: Option<Arc<dyn CallListener>>,
  maybe_active: Option<ConversationId>,
  ringback: Ringback,
}

/// The ringback tone of the call this device is in (#2492): the hub sees the gateway's ringing and
/// tells the call when the caller hears it.
#[derive(Default)]
struct Ringback {
  /// The active call's controls and this device's user, while there is one.
  maybe_call: Option<(mpsc::UnboundedSender<Control>, UserId)>,
  /// The app's setting; on at full volume until it sets one.
  tone: RingbackTone,
  /// The active call rings the other side with nobody else in it.
  is_ringing_out: bool,
  /// What the active call was last told.
  sent: Option<u8>,
  /// Why the active call's ring ended, once it did (#2500).
  maybe_ring_end: Option<RingEndCause>,
}

enum Control {
  SetMuted(bool),
  SetDeafened(bool),
  MoveHere,
  /// A reaction to show the others (#2324).
  SendReaction(CallReaction),
  /// The hand raised or lowered (#2324).
  SetHandRaised(bool),
  /// This device's answer to a person's recordings that ask for consent (#2115).
  AnswerRecording {
    recorder: UserId,
    is_allowed: bool,
  },
  StartCamera {
    format: CaptureFormat,
    done: oneshot::Sender<Result<(), TeamCraftError>>,
  },
  StopCamera,
  StartScreenShare {
    format: CaptureFormat,
    layers: Vec<VideoLayerInfo>,
    done: oneshot::Sender<Result<(), TeamCraftError>>,
  },
  StopScreenShare,
  StartScreenAudio(oneshot::Sender<Result<(), TeamCraftError>>),
  StopScreenAudio,
  SetVideoListener(Arc<dyn VideoListener>),
  /// Hold: nothing is sent and nothing is played until released.
  SetHeld(bool),
  SetEncodedVideoListener(Arc<dyn EncodedVideoListener>),
  PublishEncodedCamera(VideoLayerInfo),
  SendEncodedCameraFrame(EncodedVideoFrame),
  StopEncodedCamera,
  WatchEncodedVideo(MediaStreamId),
  UnwatchEncodedVideo(MediaStreamId),
  SetStatusSounds(CallStatusSounds),
  SetPresenceSounds(CallPresenceSounds),
  LobbyWaiting,
  /// The ringback tone at this volume, or silence (#2492); the hub decides when.
  SetRingback(Option<u8>),
  /// Live captions on this device with the app's on-device recognizer (#215), or off.
  StartCaptions(Arc<dyn CaptionRecognizer>),
  StopCaptions,
  Leave,
  /// Leaves, then plays the declined or busy tone (#2500).
  LeaveWith(Farewell),
}

/// Other devices' tracks being watched, and who hears about them.
#[derive(Default)]
struct RemoteVideo {
  tracks: BTreeMap<MediaStreamId, VideoTrackInfo>,
  listener: SharedVideoListener,
}

/// The decoder threads' sinks read the listener when a frame arrives, so it may come later.
type SharedVideoListener = Arc<Mutex<Option<Arc<dyn VideoListener>>>>;

/// Lets the media layer sign with the core's signer.
struct CoreSigner(CallKeySigner);

/// Fresh join tokens from the engine thread, for rejoining after a lost connection.
struct EngineJoinTickets {
  jobs: mpsc::UnboundedSender<Job>,
  conversation: ConversationId,
}

/// The call's verified devices afresh from the engine thread, when a device added to the
/// conversation during the call joins it (e2ee.md §8.2); this device keeps signing with its key.
struct EngineTrust {
  jobs: mpsc::UnboundedSender<Job>,
  conversation: ConversationId,
  signer: Arc<dyn CallBindingSigner>,
}

#[uniffi::export]
impl CallSession {
  pub fn set_muted(&self, is_muted: bool) {
    self.send(Control::SetMuted(is_muted));
  }

  /// Stops playing the call (and mutes, as on desktop).
  pub fn set_deafened(&self, is_deafened: bool) {
    self.send(Control::SetDeafened(is_deafened));
  }

  /// Takes the call over from the account's other devices, which leave it.
  pub fn move_here(&self) {
    self.send(Control::MoveHere);
  }

  /// Shows a reaction to everybody else in the call (#2324), end-to-end encrypted. `reaction` is
  /// a name from [`call_reactions`]; an unknown one is ignored. Ephemeral: dropped while the call
  /// isn't secured, and when this device sent too many just now.
  pub fn send_reaction(&self, reaction: String) {
    let reaction = CallReaction::from(reaction);
    if reaction.emoji().is_some() {
      self.send(Control::SendReaction(reaction));
    }
  }

  /// Raises or lowers this device's hand for everybody else in the call (#2324).
  pub fn set_hand_raised(&self, is_raised: bool) {
    self.send(Control::SetHandRaised(is_raised));
  }

  /// Answers `recorder_user_id`'s recordings of this call that ask for consent (#2115): this
  /// device's voice in them, or left out. A new answer replaces the last; an id that isn't one is
  /// ignored.
  pub fn answer_recording(&self, recorder_user_id: String, is_allowed: bool) {
    match recorder_user_id.parse::<UserId>() {
      Ok(recorder) => self.send(Control::AnswerRecording { recorder, is_allowed }),
      Err(_) => warn!("answer to a recording with an invalid user id ignored"),
    }
  }

  /// Other devices' video and frames go to `listener` from now on.
  pub fn set_video_listener(&self, listener: Arc<dyn VideoListener>) {
    self.send(Control::SetVideoListener(listener));
  }

  /// Publishes the camera: the app pushes frames of this size and rate with
  /// [`CallSession::push_camera_frame`] (upright after the frame's rotation). Encoded in hardware
  /// (MediaCodec) where the phone can.
  pub async fn start_camera(&self, width: u16, height: u16, framerate: u8) -> Result<(), TeamCraftError> {
    let (done, done_rx) = oneshot::channel();
    let format = CaptureFormat {
      resolution: upright(width, height),
      framerate,
    };
    self.send(Control::StartCamera { format, done });
    done_rx.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// One camera image; `false` while the camera isn't published (or the image is malformed).
  /// Called from the camera's thread; doesn't wait for the call.
  pub fn push_camera_frame(&self, frame: CameraFrame) -> bool {
    self.camera.push_camera(&frame)
  }

  pub fn stop_camera(&self) {
    self.camera.clear();
    self.send(Control::StopCamera);
  }

  /// Shares the screen: the app captures it at the returned size and pushes the pictures with
  /// [`CallSession::push_screen_frame`]. `screen_width × screen_height` is the screen as it is
  /// turned now; when it turns, the app calls this again with the new size, which replaces the
  /// running share. Sent as screen content (sharp text, a low frame rate) within the workspace's
  /// screen share policy.
  pub async fn start_screen_share(
    &self,
    screen_width: u32,
    screen_height: u32,
  ) -> Result<ScreenCaptureSize, TeamCraftError> {
    let plan = screen_share_plan(screen_width, screen_height, &self.screen_policy)?;
    let (done, done_rx) = oneshot::channel();
    self.send(Control::StartScreenShare {
      format: plan.format,
      layers: plan.layers,
      done,
    });
    done_rx.await.map_err(|_| TeamCraftError::EngineStopped)??;
    Ok(ScreenCaptureSize {
      width: plan.format.resolution.width,
      height: plan.format.resolution.height,
      max_framerate: plan.format.framerate,
    })
  }

  /// One picture of the shared screen; `false` while no share runs (or the picture is
  /// malformed). Called from the capture's thread; doesn't wait for the call.
  pub fn push_screen_frame(&self, frame: ScreenFrame) -> bool {
    self.screen.push_screen(&frame)
  }

  /// Ends the share and its sound.
  pub fn stop_screen_share(&self) {
    self.screen.clear();
    self.screen_audio.clear();
    self.send(Control::StopScreenShare);
  }

  /// Sends the share's sound as a second audio stream (not muted with the microphone); the app
  /// pushes it with [`CallSession::push_screen_audio`]. Only while sharing the screen.
  pub async fn start_screen_audio(&self) -> Result<(), TeamCraftError> {
    let (done, done_rx) = oneshot::channel();
    self.send(Control::StartScreenAudio(done));
    done_rx.await.map_err(|_| TeamCraftError::EngineStopped)?
  }

  /// Sound of the share: 16-bit little-endian mono PCM at 48 kHz, in chunks of 10 to 20 ms;
  /// `false` while it isn't sent. Called from the capture's thread; doesn't wait for the call.
  pub fn push_screen_audio(&self, pcm16: Vec<u8>) -> bool {
    self.screen_audio.push(&pcm16)
  }

  pub fn stop_screen_audio(&self) {
    self.screen_audio.clear();
    self.send(Control::StopScreenAudio);
  }

  /// Puts the call on hold (or takes it off): the microphone is silenced and the others aren't
  /// played. The call stays joined, so resuming is instant.
  pub fn set_held(&self, is_held: bool) {
    self.send(Control::SetHeld(is_held));
  }

  /// Which call status sounds play (the app's setting); call it after joining.
  pub fn set_status_sounds(&self, sounds: CallStatusSounds) {
    self.send(Control::SetStatusSounds(sounds));
  }

  /// Which presence sounds play and how loud (the app's setting, #2493); call it after joining.
  pub fn set_presence_sounds(&self, sounds: CallPresenceSounds) {
    self.send(Control::SetPresenceSounds(sounds));
  }

  /// Somebody new waits in the lobby of a meeting this user hosts: the lobby sound plays, if the
  /// presence sounds let it (#2493).
  pub fn lobby_waiting(&self) {
    self.send(Control::LobbyWaiting);
  }

  /// The caller's ringback tone (the app's setting, #2492), for this and later calls: whether it
  /// plays while the other side rings, and how loud (percent). Call it after joining; the call
  /// plays and stops it by itself as the ring goes.
  pub fn set_ringback(&self, is_on: bool, volume_percent: u8) {
    self.hub.set_ringback_tone(RingbackTone {
      is_on,
      volume_percent: volume_percent.min(100),
    });
  }

  /// Leaves the call; the listener gets the ended state.
  /// Turns live captions on (#215): the others' voices, as this device plays them, go to
  /// `recognizer` (the system's, in on-device mode only) on a thread of their own, and the text
  /// shows in [`CallStateInfo::captions`]. Nothing is sent anywhere, and nobody is told. Off at
  /// the start of every call; a second start replaces the recognizer.
  pub fn start_captions(&self, recognizer: Arc<dyn CaptionRecognizer>) {
    self.send(Control::StartCaptions(recognizer));
  }

  /// Turns live captions off; their lines are gone.
  pub fn stop_captions(&self) {
    self.send(Control::StopCaptions);
  }

  pub fn leave(&self) {
    self.send(Control::Leave);
  }

  /// Leaves the 1:1 call whose ring ended with nobody else in it (#2500) and says why: after a
  /// declined or busy ring the device plays the tone that says so (at the ringback's volume, unless
  /// the user turned the ringback off) as it leaves; after no answer it just leaves. Show the
  /// returned reason ("Declined", "Busy", "No answer").
  pub fn leave_unanswered(&self) -> UnansweredReason {
    let (reason, maybe_farewell) = self.hub.unanswered();
    self.send(maybe_farewell.map_or(Control::Leave, Control::LeaveWith));
    reason
  }

  /// Remote video and keyframe requests go to `listener` from now on, as encoded frames (see
  /// [`EncodedVideoListener`]); the core stops decoding remote video itself.
  pub fn set_encoded_video_listener(&self, listener: Arc<dyn EncodedVideoListener>) {
    self.send(Control::SetEncodedVideoListener(listener));
  }

  /// Publishes the camera as one H.264 layer; frames follow with `send_encoded_camera_frame`.
  pub fn publish_encoded_camera(&self, width: u16, height: u16, max_framerate: u8, max_bitrate_bps: u32) {
    self.send(Control::PublishEncodedCamera(VideoLayerInfo {
      layer: 0,
      width,
      height,
      max_framerate,
      max_bitrate_bps,
      maybe_codec: None,
    }));
  }

  /// One encoded camera frame (H.264, Annex B, SPS and PPS before every keyframe). Dropped until
  /// the call is secured and the SFU confirmed the track.
  pub fn send_encoded_camera_frame(&self, data: Vec<u8>, timestamp: u32, is_keyframe: bool) {
    self.send(Control::SendEncodedCameraFrame(EncodedVideoFrame {
      codec: VideoCodec::H264,
      layer: SimulcastLayer::BASE,
      timestamp: RtpTimestamp(timestamp),
      is_keyframe,
      data,
    }));
  }

  pub fn stop_encoded_camera(&self) {
    self.send(Control::StopEncodedCamera);
  }

  /// Receives the track `stream_id` (from `on_remote_video_track`).
  pub fn watch_encoded_video(&self, stream_id: String) {
    if let Some(stream) = parse_stream(&stream_id) {
      self.send(Control::WatchEncodedVideo(stream));
    }
  }

  pub fn unwatch_encoded_video(&self, stream_id: String) {
    if let Some(stream) = parse_stream(&stream_id) {
      self.send(Control::UnwatchEncodedVideo(stream));
    }
  }
}

impl CallSession {
  fn send(&self, control: Control) {
    // The call already ended if its thread is gone; the listener was told then.
    let _ = self.controls.send(control);
  }
}

impl CallHub {
  pub(crate) fn set_listener(&self, listener: Arc<dyn CallListener>) {
    lock(&self.inner).maybe_listener = Some(listener);
  }

  /// A hub that records running calls in `running`.
  pub(crate) fn with_running(running: RunningCalls) -> Self {
    Self {
      inner: Arc::default(),
      running,
    }
  }

  /// The conversation of the call this device is in, if any.
  pub(crate) fn active_conversation(&self) -> Option<ConversationId> {
    lock(&self.inner).maybe_active
  }

  /// Rings from the gateway, for the core's call event sink; `true` when the running calls changed.
  pub(crate) fn on_gateway_event(&self, event: &GatewayEvent) -> bool {
    let has_changed = self.running.follow(event);
    self.ring(event);
    self.follow_ringing_out(event);
    has_changed
  }

  /// The call this device joins now; its ringback tone starts silent.
  fn activate(
    &self,
    conversation: ConversationId,
    own_user: UserId,
    controls: mpsc::UnboundedSender<Control>,
  ) {
    let mut hub = lock(&self.inner);
    hub.maybe_active = Some(conversation);
    hub.ringback = Ringback {
      maybe_call: Some((controls, own_user)),
      tone: hub.ringback.tone,
      is_ringing_out: false,
      sent: None,
      maybe_ring_end: None,
    };
  }

  /// No call on this device any more.
  fn deactivate(hub: &mut HubState) {
    hub.maybe_active = None;
    hub.ringback.maybe_call = None;
    hub.ringback.is_ringing_out = false;
    hub.ringback.maybe_ring_end = None;
  }

  /// Why the active call's ring ended, and the tone to leave with (#2500).
  fn unanswered(&self) -> (UnansweredReason, Option<Farewell>) {
    let hub = lock(&self.inner);
    let (reason, maybe_tone) = match hub.ringback.maybe_ring_end {
      Some(RingEndCause::Declined) => (UnansweredReason::Declined, Some(RingEndTone::Declined)),
      Some(RingEndCause::Busy) => (UnansweredReason::Busy, Some(RingEndTone::Busy)),
      _ => (UnansweredReason::NoAnswer, None),
    };
    let maybe_farewell = maybe_tone.and_then(|tone| {
      let volume_percent = hub.ringback.tone.volume_while(true)?;
      Some(Farewell::RingEnd { tone, volume_percent })
    });
    (reason, maybe_farewell)
  }

  fn set_ringback_tone(&self, tone: RingbackTone) {
    let mut hub = lock(&self.inner);
    hub.ringback.tone = tone;
    hub.ringback.sync();
  }

  /// Whether the active call rings the other side with only this user in it (#2492).
  fn follow_ringing_out(&self, event: &GatewayEvent) {
    let mut hub = lock(&self.inner);
    let Some(active) = hub.maybe_active else {
      return;
    };
    let Some(own_user) = hub.ringback.maybe_call.as_ref().map(|(_, user)| *user) else {
      return;
    };
    match event {
      GatewayEvent::CallStart {
        conversation_id,
        is_ringing,
        participants,
        ..
      } if *conversation_id == active => {
        hub.ringback.is_ringing_out =
          *is_ringing && participants.iter().all(|entry| entry.user_id == own_user);
      },
      GatewayEvent::CallUpdate {
        conversation_id,
        is_ringing,
        participants,
        maybe_ring_end,
        ..
      } if *conversation_id == active => {
        hub.ringback.is_ringing_out =
          *is_ringing && participants.iter().all(|entry| entry.user_id == own_user);
        if maybe_ring_end.is_some() {
          hub.ringback.maybe_ring_end = *maybe_ring_end;
        }
      },
      GatewayEvent::CallEnd { conversation_id, .. } if *conversation_id == active => {
        hub.ringback.is_ringing_out = false;
      },
      _ => return,
    }
    hub.ringback.sync();
  }

  fn ring(&self, event: &GatewayEvent) {
    let (maybe_listener, maybe_active) = {
      let state = lock(&self.inner);
      (state.maybe_listener.clone(), state.maybe_active)
    };
    let Some(listener) = maybe_listener else {
      return;
    };
    match event {
      GatewayEvent::CallRing {
        conversation_id,
        call_id,
        from_user_id,
      } if maybe_active != Some(*conversation_id) => listener.on_incoming_call(IncomingCallInfo {
        conversation_id: conversation_id.to_string(),
        caller_user_id: from_user_id.to_string(),
        call_id: call_id.to_string(),
      }),
      GatewayEvent::CallUpdate {
        conversation_id,
        is_ringing: false,
        ..
      }
      | GatewayEvent::CallRingEnd { conversation_id, .. }
      | GatewayEvent::CallEnd { conversation_id, .. } => listener.on_ring_ended(conversation_id.to_string()),
      GatewayEvent::CallMove {
        conversation_id,
        to_conversation_id,
        ..
      } if maybe_active == Some(*conversation_id) => {
        listener.on_call_moved(conversation_id.to_string(), to_conversation_id.to_string());
      },
      GatewayEvent::LobbyJoin { meeting_id, .. } => listener.on_lobby_knock(meeting_id.to_string()),
      _ => {},
    }
  }

  fn report(&self, state: CallStateInfo) {
    let maybe_listener = {
      let mut hub = lock(&self.inner);
      // Only the end of the call this device is in: switching calls (a call moving into a
      // meeting room) ends the previous one after the next one was set.
      let is_active = hub
        .maybe_active
        .is_some_and(|active| active.to_string() == state.conversation_id);
      if state.phase == CallPhase::Ended && is_active {
        Self::deactivate(&mut hub);
      }
      hub.maybe_listener.clone()
    };
    if let Some(listener) = maybe_listener {
      listener.on_call_state(state);
    }
  }
}

impl Ringback {
  /// Tells the active call when what the caller should hear changed.
  fn sync(&mut self) {
    let wanted = self.tone.volume_while(self.is_ringing_out);
    let Some((controls, _)) = &self.maybe_call else {
      return;
    };
    if self.sent != wanted {
      // A closed channel means the call just ended.
      let _ = controls.send(Control::SetRingback(wanted));
      self.sent = wanted;
    }
  }
}

/// How this device joins a call, besides what the core prepared.
pub(crate) struct JoinChoices {
  /// The microphone stays muted from the first frame.
  pub(crate) is_muted: bool,
  /// What the app measured of its link before the call.
  pub(crate) maybe_prior_link: Option<PriorLink>,
  /// "Connect directly in calls" (#127), followed while the call runs.
  pub(crate) direct_connections: watch::Receiver<bool>,
}

/// Joins the prepared call on a new call thread; returns once connected.
pub(crate) async fn join(
  preparation: CallPreparation,
  choices: JoinChoices,
  hub: CallHub,
  jobs: mpsc::UnboundedSender<Job>,
  network: &NetworkChanges,
  connection: ConnectionStatus,
) -> Result<Arc<CallSession>, TeamCraftError> {
  let network_rx = network.subscribe();
  let conversation = preparation.conversation;
  let own_device = preparation.device_id;
  let own_user = preparation.user_id;
  let screen_policy = preparation.screen_policy.clone();
  let JoinChoices {
    is_muted,
    maybe_prior_link,
    direct_connections,
  } = choices;
  let does_user_allow_direct = *direct_connections.borrow();
  let mut config = native_config(preparation, does_user_allow_direct, &jobs)?;
  config.is_muted_at_start = is_muted;
  config.maybe_prior_link = maybe_prior_link;
  config.maybe_ticket_source = Some(Arc::new(EngineJoinTickets { jobs, conversation }));
  let camera = FrameSlot::default();
  let screen = FrameSlot::default();
  let screen_audio = ScreenAudioSlot::default();
  let slots = AppSlots {
    camera: camera.clone(),
    screen: screen.clone(),
    screen_audio: screen_audio.clone(),
  };
  let (controls, control_rx) = mpsc::unbounded_channel();
  let (joined, joined_rx) = oneshot::channel();
  hub.activate(conversation, own_user, controls.clone());
  let mut state = CallStateInfo {
    conversation_id: conversation.to_string(),
    phase: CallPhase::Connecting,
    is_muted,
    is_deafened: false,
    is_camera_on: false,
    is_sharing_screen: false,
    is_sharing_screen_sound: false,
    maybe_screen_share_taken_over_by: None,
    is_secured: false,
    participant_count: 0,
    participant_user_ids: Vec::new(),
    peers: Vec::new(),
    speaking_user_ids: Vec::new(),
    muted_user_ids: Vec::new(),
    reconnecting_count: 0,
    reconnecting_user_ids: Vec::new(),
    unverified_user_ids: Vec::new(),
    recording_user_ids: Vec::new(),
    recording_consents: Vec::new(),
    left_out_of_recording_user_ids: Vec::new(),
    is_on_limited_network: false,
    is_video_held_for_voice: false,
    is_video_yielded_for_voice: false,
    is_microphone_failed: false,
    is_speakers_failed: false,
    paused_video_stream_ids: Vec::new(),
    raised_hand_user_ids: Vec::new(),
    is_hand_raised: false,
    reactions: Vec::new(),
    is_captions_on: false,
    captions: Vec::new(),
    maybe_captions_stop: None,
    maybe_privacy_code: None,
    maybe_end_reason: None,
    maybe_encryption_retry_after_secs: None,
  };
  hub.report(state.clone());
  let thread_hub = hub.clone();
  let spawned = std::thread::Builder::new()
    .name("teamcraft-call".into())
    .spawn(move || {
      let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(CALL_WORKER_THREADS)
        .enable_all()
        .build()
      {
        Ok(runtime) => runtime,
        Err(error) => {
          // The joining caller waits for this; if it has gone, nobody needs the answer.
          let _ = joined.send(Err(TeamCraftError::Call(error.to_string())));
          return;
        },
      };
      runtime.block_on(async move {
        let call = match NativeCall::join(config).await {
          Ok(call) => call,
          Err(error) => {
            let _ = joined.send(Err(TeamCraftError::Call(error.to_string())));
            return;
          },
        };
        let _ = joined.send(Ok(()));
        let context = CallContext {
          own_device,
          slots,
          hub: thread_hub,
          connection,
        };
        run_call(
          call,
          control_rx,
          network_rx,
          direct_connections,
          &context,
          &mut state,
        )
        .await;
      });
    });
  if let Err(error) = spawned {
    CallHub::deactivate(&mut lock(&hub.inner));
    return Err(TeamCraftError::Call(error.to_string()));
  }
  let result = joined_rx.await.unwrap_or(Err(TeamCraftError::EngineStopped));
  if let Err(error) = &result {
    warn!(%error, "joining the call failed");
    hub.report(ended(conversation, CallEndReason::Failed));
  }
  result.map(|()| {
    Arc::new(CallSession {
      controls,
      hub,
      camera,
      screen,
      screen_audio,
      screen_policy,
    })
  })
}

/// What the call thread needs besides the call.
struct CallContext {
  own_device: DeviceId,
  slots: AppSlots,
  hub: CallHub,
  /// The chat server's (gateway's) connection: tells a call server that went away from this
  /// device's own network.
  connection: ConnectionStatus,
}

/// Where the app's pushed camera and screen pictures and screen sound go.
struct AppSlots {
  camera: FrameSlot,
  screen: FrameSlot,
  screen_audio: ScreenAudioSlot,
}

/// How a phone's screen of some size is shared: what it captures at and the layers it sends.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScreenSharePlan {
  format: CaptureFormat,
  layers: Vec<VideoLayerInfo>,
}

/// Applies the app's controls and reports the engine's events until the call ends.
async fn run_call(
  mut call: NativeCall,
  mut controls: mpsc::UnboundedReceiver<Control>,
  mut network: NetworkChangeStream,
  mut direct_connections: watch::Receiver<bool>,
  context: &CallContext,
  state: &mut CallStateInfo,
) {
  let mut reason = CallEndReason::Left;
  let mut reconnecting = BTreeSet::new();
  let mut roster = BTreeMap::new();
  let mut muted = BTreeSet::new();
  let mut refused = BTreeSet::new();
  let mut signals = SignalState::default();
  let mut recordings = RecordingState::default();
  let mut video = RemoteVideo::default();
  let mut encoded = EncodedVideoBridge::default();
  let mut audio = AudioControls::default();
  // Live captions while they are on (#215); dropping the run stops its worker.
  let mut maybe_captions: Option<CaptionRun> = None;
  // The tone the call is left with after a declined or busy ring (#2500).
  let mut maybe_farewell = None;
  loop {
    tokio::select! {
      maybe_control = controls.recv() => match maybe_control {
        // Leave asked for, or the app dropped the session.
        Some(Control::Leave) | None => break,
        Some(Control::LeaveWith(farewell)) => {
          maybe_farewell = Some(farewell);
          break;
        },
        Some(Control::SetMuted(is_muted)) => {
          audio.is_muted = is_muted;
          call.set_muted(audio.is_silent());
        },
        Some(Control::SetStatusSounds(sounds)) => call.set_status_cues(status_cues(sounds)),
        Some(Control::SetPresenceSounds(sounds)) => call.set_presence_cues(presence_cues(sounds)),
        Some(Control::LobbyWaiting) => call.lobby_waiting(),
        Some(Control::SetRingback(maybe_volume_percent)) => call.set_ringback(maybe_volume_percent),
        Some(Control::StartCaptions(recognizer)) => {
          start_captions(&call, recognizer, &mut maybe_captions, state);
          context.hub.report(state.clone());
        },
        Some(Control::StopCaptions) => {
          stop_captions(&call, &mut maybe_captions, state, None);
          context.hub.report(state.clone());
        },
        Some(Control::SetHeld(is_held)) => {
          audio.is_held = is_held;
          call.set_muted(audio.is_silent());
          call.set_deafened(is_held);
          state.is_deafened = is_held;
          context.hub.report(state.clone());
        },
        Some(control) => {
          apply_encoded_control(&call, &mut video, &mut encoded, state, &control);
          apply_control(&call, control, context, state, &video).await;
          context.hub.report(state.clone());
        },
      },
      maybe_update = call_captions::next_update(&mut maybe_captions) => {
        if on_caption(&call, &roster, maybe_update, &mut maybe_captions, state) {
          context.hub.report(state.clone());
        }
      },
      // The same signal the gateway reconnects on: the call checks its path or rejoins at once.
      Some(()) = network.next() => call.network_changed(),
      // The handle lives as long as the app's client; a call outliving it keeps the last value.
      Ok(()) = direct_connections.changed() => {
        call.set_direct_connections(*direct_connections.borrow_and_update());
      },
      maybe_event = call.next_event() => match maybe_event {
        Some(event) => {
          if is_own_screen_end(&event) {
            // The share's sound goes with its picture, as on desktop.
            call.stop_screen_audio();
            context.slots.screen.clear();
            context.slots.screen_audio.clear();
          }
          encoded.report(context.own_device, &event);
          if !encoded.is_active() {
            watch_video(&call, &event, context.own_device, &mut video);
          }
          let has_signal = signals.apply(&roster, &event);
          let has_recording_news = recordings.apply(&event);
          if let Some(end) = apply_event(state, &mut reconnecting, &mut roster, &mut muted, &mut refused, event) {
            reason = end;
            break;
          }
          if has_signal {
            signals.report(state, &roster);
          }
          if has_recording_news {
            recordings.report(state, &roster);
          }
          context.hub.report(state.clone());
        },
        None => {
          reason = CallEndReason::Failed;
          break;
        },
      },
    }
  }
  context.slots.camera.clear();
  context.slots.screen.clear();
  context.slots.screen_audio.clear();
  let left = match maybe_farewell {
    Some(farewell) => call.leave_with(farewell).await,
    None => call.leave().await,
  };
  match left {
    Ok(_) => {},
    Err(NativeCallError::ConnectionLost) => {
      warn!("the connection to the call was lost");
      reason = CallEndReason::Failed;
    },
    Err(error) => info!(%error, "the call ended with an error"),
  }
  if reason == CallEndReason::Failed {
    reason = lost_call_reason(context.connection.get());
  }
  state.phase = CallPhase::Ended;
  state.maybe_end_reason = Some(reason);
  context.hub.report(state.clone());
}

/// Starts live captions with the app's recognizer (#215); a thread that can't start says so as a
/// failure, like a recognizer that fails.
fn start_captions(
  call: &NativeCall,
  recognizer: Arc<dyn CaptionRecognizer>,
  maybe_captions: &mut Option<CaptionRun>,
  state: &mut CallStateInfo,
) {
  // The running worker (if any) stops before the new one takes the tap.
  *maybe_captions = None;
  match CaptionRun::start(recognizer) {
    Ok((run, tap)) => {
      *maybe_captions = Some(run);
      call.set_captions(Some(tap));
      state.is_captions_on = true;
      state.captions.clear();
      state.maybe_captions_stop = None;
    },
    Err(error) => {
      warn!(%error, "captions didn't start");
      stop_captions(call, maybe_captions, state, Some(CaptionsStop::Failed));
    },
  }
}

/// Captions off: asked for (`maybe_stop` `None`), or by themselves and why.
fn stop_captions(
  call: &NativeCall,
  maybe_captions: &mut Option<CaptionRun>,
  state: &mut CallStateInfo,
  maybe_stop: Option<CaptionsStop>,
) {
  *maybe_captions = None;
  call.set_captions(None);
  state.is_captions_on = false;
  state.captions.clear();
  state.maybe_captions_stop = maybe_stop;
}

/// A caption update: new text goes into the lines, an end of the worker turns captions off and
/// says why. `true` when the state changed.
fn on_caption(
  call: &NativeCall,
  roster: &BTreeMap<DeviceId, UserId>,
  maybe_update: Option<CaptionUpdate>,
  maybe_captions: &mut Option<CaptionRun>,
  state: &mut CallStateInfo,
) -> bool {
  match (maybe_update, maybe_captions.as_mut()) {
    (Some(update @ CaptionUpdate::Text { .. }), Some(run)) => {
      let has_changed = run.apply(roster, update);
      if has_changed {
        state.captions = run.lines();
      }
      has_changed
    },
    (maybe_update, _) => {
      let stop = call_captions::stop_reason(maybe_update.as_ref());
      stop_captions(call, maybe_captions, state, Some(stop));
      true
    },
  }
}

/// Why a call that broke off couldn't be resumed (issue #427): with the chat server still
/// connected, the call server went away; otherwise this device's own connection broke.
fn lost_call_reason(chat: CoreConnectionState) -> CallEndReason {
  match chat {
    CoreConnectionState::Connected | CoreConnectionState::Slow => CallEndReason::ServerLost,
    _ => CallEndReason::Failed,
  }
}

async fn apply_control(
  call: &NativeCall,
  control: Control,
  context: &CallContext,
  state: &mut CallStateInfo,
  video: &RemoteVideo,
) {
  match control {
    Control::SetMuted(is_muted) => call.set_muted(is_muted),
    Control::MoveHere => call.move_here(),
    Control::SendReaction(reaction) => call.send_reaction(reaction),
    Control::SetHandRaised(is_raised) => {
      call.set_hand_raised(is_raised);
      state.is_hand_raised = is_raised;
    },
    Control::AnswerRecording { recorder, is_allowed } => call.answer_recording(recorder, is_allowed),
    Control::SetDeafened(is_deafened) => {
      call.set_deafened(is_deafened);
      state.is_deafened = is_deafened;
    },
    Control::StartCamera { format, done } => {
      let result = start_camera(call, format, context.slots.camera.clone()).await;
      state.is_camera_on = result.is_ok();
      // The app may have stopped waiting; the state report tells it anyway.
      let _ = done.send(result);
    },
    Control::StopCamera => {
      call.stop_video(VideoTrackKind::Camera);
      state.is_camera_on = false;
    },
    Control::StartScreenShare { format, layers, done } => {
      let result = start_screen_share(call, format, layers, context.slots.screen.clone()).await;
      // A failed restart (the screen turned) leaves no share running.
      state.is_sharing_screen = result.is_ok();
      if result.is_ok() {
        state.maybe_screen_share_taken_over_by = None;
      }
      if result.is_err() {
        call.stop_screen_audio();
        state.is_sharing_screen_sound = false;
      }
      let _ = done.send(result);
    },
    Control::StopScreenShare => {
      call.stop_screen_audio();
      call.stop_video(VideoTrackKind::Screen);
      state.is_sharing_screen = false;
      state.is_sharing_screen_sound = false;
    },
    Control::StartScreenAudio(done) => {
      let result = if state.is_sharing_screen {
        call
          .start_screen_audio(Box::new(AppScreenAudio::new(context.slots.screen_audio.clone())))
          .await
          .map_err(|error| TeamCraftError::Call(error.to_string()))
      } else {
        Err(TeamCraftError::Call("no screen share runs".into()))
      };
      state.is_sharing_screen_sound = result.is_ok();
      let _ = done.send(result);
    },
    Control::StopScreenAudio => {
      call.stop_screen_audio();
      state.is_sharing_screen_sound = false;
    },
    Control::SetVideoListener(listener) => {
      listener.on_video_tracks(video.tracks.values().cloned().collect());
      *lock_listener(&video.listener) = Some(listener);
    },
    // Handled by the loop and `apply_encoded_control`.
    Control::SetHeld(_)
    | Control::SetEncodedVideoListener(_)
    | Control::PublishEncodedCamera(_)
    | Control::SendEncodedCameraFrame(_)
    | Control::StopEncodedCamera
    | Control::WatchEncodedVideo(_)
    | Control::UnwatchEncodedVideo(_)
    | Control::SetStatusSounds(_)
    | Control::SetPresenceSounds(_)
    | Control::LobbyWaiting
    | Control::SetRingback(_)
    | Control::StartCaptions(_)
    | Control::StopCaptions
    | Control::Leave
    | Control::LeaveWith(_) => {},
  }
}

async fn start_camera(
  call: &NativeCall,
  format: CaptureFormat,
  camera: FrameSlot,
) -> Result<(), TeamCraftError> {
  let config = VideoSendConfig {
    maybe_layer_plan: None,
    kind: VideoTrackKind::Camera,
    capture: Box::new(AppCapture::new(format, camera)),
    layers: simulcast_layers(
      format.resolution,
      format.framerate,
      CAMERA_BITRATE_BPS,
      CAMERA_LAYERS,
    ),
    encoders: preferred_encoders(),
    maybe_filter: None,
    maybe_picture_tap: None,
    maybe_idle_refresh: None,
    maybe_screen_profile: None,
  };
  call
    .start_video(config)
    .await
    .map_err(|error| TeamCraftError::Call(error.to_string()))
}

/// Receives other devices' tracks as they come and go, and tells the app.
fn watch_video(call: &NativeCall, event: &CallEngineEvent, own_device: DeviceId, video: &mut RemoteVideo) {
  match event {
    CallEngineEvent::VideoPublished(track) if track.device_id != own_device => {
      let stream_id = track.stream_id;
      let listener = video.listener.clone();
      call.watch_video(
        stream_id,
        Some(RECEIVE_MAX_LAYER),
        Box::new(move |frame| {
          let maybe_listener = lock_listener(&listener).clone();
          if let Some(listener) = maybe_listener {
            let resolution = frame.resolution();
            listener.on_video_frame(VideoFrameRgba {
              stream_id: stream_id.0,
              width: u32::from(resolution.width),
              height: u32::from(resolution.height),
              rgba: i420_to_rgba(&frame),
            });
          }
        }),
      );
      video.tracks.insert(stream_id, track_info(track));
    },
    CallEngineEvent::VideoUnpublished(stream_id) => {
      if video.tracks.remove(stream_id).is_none() {
        return;
      }
      call.unwatch_video(*stream_id);
    },
    _ => return,
  }
  let maybe_listener = lock_listener(&video.listener).clone();
  if let Some(listener) = maybe_listener {
    listener.on_video_tracks(video.tracks.values().cloned().collect());
  }
}

/// Mute by the app and hold, which silence the microphone together.
#[derive(Default)]
struct AudioControls {
  is_muted: bool,
  is_held: bool,
}

impl AudioControls {
  fn is_silent(&self) -> bool {
    self.is_muted || self.is_held
  }
}

/// What the call thread keeps for an app that encodes and decodes video itself.
#[derive(Default)]
struct EncodedVideoBridge {
  maybe_listener: Option<Arc<dyn EncodedVideoListener>>,
  /// This device's camera while it is asked for: its publication, with the stream id once the
  /// SFU confirmed it.
  maybe_camera: Option<OwnPublication>,
  /// Tracks of other devices that are published now; a listener that registers late (the app sets
  /// it after the join returned) learns about them when it registers.
  remote_tracks: Vec<RemoteVideoTrack>,
  /// What the engine asks of the camera's encoder.
  camera_rate: CameraRate,
}

/// The engine's word on the app's camera encoder (#1989): whether its layer goes out, and at what
/// bitrate.
#[derive(Debug, Default)]
struct CameraRate {
  /// The bitrate the camera was published with: its rate until the engine names one.
  published_bps: u32,
  /// Whether no layer of it is sent now; before the engine says anything, it is sent.
  is_paused: bool,
  /// The layer's bitrate of the last `LayerBitrates`; `None` before one (the published bitrate).
  maybe_bitrate_bps: Option<u32>,
  /// What the app was told last.
  maybe_told_bps: Option<u32>,
}

impl EncodedVideoBridge {
  fn is_active(&self) -> bool {
    self.maybe_listener.is_some()
  }

  fn set_listener(&mut self, listener: Arc<dyn EncodedVideoListener>) {
    for track in &self.remote_tracks {
      listener.on_remote_video_track(track.clone());
    }
    self.maybe_listener = Some(listener);
  }

  fn camera_stream(&self) -> Option<MediaStreamId> {
    self.maybe_camera.and_then(|camera| camera.maybe_stream_id)
  }

  /// Tells the app's listener what the engine reported, and notes the camera's stream.
  fn report(&mut self, own_device: DeviceId, event: &CallEngineEvent) {
    match event {
      // Only the answer to the camera's own request (#929).
      CallEngineEvent::VideoPublished(track) if track.device_id == own_device => {
        if let Some(camera) = &mut self.maybe_camera {
          camera.follow(own_device, event);
        }
      },
      CallEngineEvent::VideoPublished(track) => {
        let remote = RemoteVideoTrack {
          stream_id: track.stream_id.0.to_string(),
          device_id: track.device_id.to_string(),
          is_screen: track.kind == VideoTrackKind::Screen,
          // The base layer is in the track's codec; every viewer must decode that one.
          is_playable: ENCODED_VIDEO_DECODERS.contains(&track.codec),
        };
        self.remote_tracks.push(remote.clone());
        if let Some(listener) = &self.maybe_listener {
          listener.on_remote_video_track(remote);
        }
      },
      CallEngineEvent::VideoUnpublished(stream_id) => {
        if self.camera_stream() == Some(*stream_id) {
          if let Some(camera) = &mut self.maybe_camera {
            camera.follow(own_device, event);
          }
        } else {
          let id = stream_id.0.to_string();
          self.remote_tracks.retain(|track| track.stream_id != id);
          if let Some(listener) = &self.maybe_listener {
            listener.on_remote_video_ended(id);
          }
        }
      },
      CallEngineEvent::VideoFrame(frame) => {
        if let Some(listener) = &self.maybe_listener {
          listener.on_remote_video_frame(RemoteVideoFrame {
            stream_id: frame.stream_id.0.to_string(),
            is_keyframe: frame.is_keyframe,
            timestamp: frame.timestamp.0,
            data: frame.data.clone(),
          });
        }
      },
      CallEngineEvent::KeyframeRequested { stream_id, .. } if self.camera_stream() == Some(*stream_id) => {
        if let Some(listener) = &self.maybe_listener {
          listener.on_keyframe_requested();
        }
      },
      CallEngineEvent::LayersNeeded { stream_id, layers } if self.camera_stream() == Some(*stream_id) => {
        self.camera_rate.is_paused = layers.is_empty();
        self.tell_camera_rate();
      },
      CallEngineEvent::LayerBitrates { stream_id, bitrates } if self.camera_stream() == Some(*stream_id) => {
        // One layer: the camera is published as one.
        self.camera_rate.maybe_bitrate_bps = bitrates.first().map(|(_, bps)| *bps);
        self.tell_camera_rate();
      },
      _ => {},
    }
  }

  /// A new camera publication at `published_bps`: its encoder starts there.
  fn restart_camera_rate(&mut self, published_bps: u32) {
    self.camera_rate = CameraRate {
      published_bps,
      ..CameraRate::default()
    };
  }

  /// Tells the app's encoder the rate the engine asks for, where it changed.
  fn tell_camera_rate(&mut self) {
    let rate = &mut self.camera_rate;
    let bitrate_bps = if rate.is_paused {
      0
    } else {
      rate.maybe_bitrate_bps.unwrap_or(rate.published_bps)
    };
    if rate.maybe_told_bps == Some(bitrate_bps) {
      return;
    }
    rate.maybe_told_bps = Some(bitrate_bps);
    if let Some(listener) = &self.maybe_listener {
      listener.on_camera_bitrate(bitrate_bps);
    }
  }
}

/// Camera and watch requests of an app that does the codec work itself.
fn apply_encoded_control(
  call: &NativeCall,
  video: &mut RemoteVideo,
  encoded: &mut EncodedVideoBridge,
  state: &mut CallStateInfo,
  control: &Control,
) {
  match control {
    Control::SetEncodedVideoListener(listener) => {
      // Tracks the core already decodes itself are handed over to the app.
      for stream_id in std::mem::take(&mut video.tracks).into_keys() {
        call.unwatch_video(stream_id);
      }
      encoded.set_listener(listener.clone());
    },
    Control::PublishEncodedCamera(layer) => {
      if encoded.maybe_camera.is_none() {
        state.is_camera_on = true;
        // The app's encoder follows the uplink in place (#1989): lower before it stops.
        let publication =
          call.publish_video_adapting_in_place(VideoTrackKind::Camera, VideoCodec::H264, vec![layer.clone()]);
        encoded.maybe_camera = Some(OwnPublication::new(publication));
        encoded.restart_camera_rate(layer.max_bitrate_bps);
      }
    },
    Control::SendEncodedCameraFrame(frame) => {
      if let Some(stream) = encoded.camera_stream() {
        call.send_video(stream, frame.clone());
      }
    },
    Control::StopEncodedCamera => {
      state.is_camera_on = false;
      // Also before the SFU confirmed it: its answer is unpublished when it comes (#929).
      if let Some(camera) = encoded.maybe_camera.take() {
        call.withdraw_video(camera.id);
      }
    },
    Control::WatchEncodedVideo(stream) => call.subscribe_video(*stream, Some(0)),
    Control::UnwatchEncodedVideo(stream) => call.subscribe_video(*stream, None),
    _ => {},
  }
}

fn parse_stream(text: &str) -> Option<MediaStreamId> {
  text.parse().ok().map(MediaStreamId)
}

fn track_info(track: &VideoTrack) -> VideoTrackInfo {
  VideoTrackInfo {
    stream_id: track.stream_id.0,
    device_id: track.device_id.to_string(),
    is_screen: track.kind == VideoTrackKind::Screen,
  }
}

/// Publishes the screen share, replacing a running one (the screen turned). Like the desktop's
/// share it repeats its last picture while the screen is still, so a viewer who joins late sees it.
async fn start_screen_share(
  call: &NativeCall,
  format: CaptureFormat,
  layers: Vec<VideoLayerInfo>,
  screen: FrameSlot,
) -> Result<(), TeamCraftError> {
  let config = VideoSendConfig {
    maybe_layer_plan: None,
    kind: VideoTrackKind::Screen,
    capture: Box::new(AppCapture::new(format, screen)),
    layers,
    encoders: preferred_encoders(),
    maybe_filter: None,
    maybe_picture_tap: None,
    maybe_idle_refresh: VideoSendConfig::default_idle_refresh(&VideoTrackKind::Screen),
    maybe_screen_profile: None,
  };
  call
    .start_video(config)
    .await
    .map_err(|error| TeamCraftError::Call(error.to_string()))
}

/// A phone's screen share: detail content (text stays sharp) at the screen's size, turned as it
/// is, within the standard share size, which every workspace policy allows; a policy below it
/// would lower it ([`ScreenShareResolution::within`]). A phone never asks for 4K: its screen is
/// small, and its encoder and uplink are what limit it.
fn screen_share_plan(
  screen_width: u32,
  screen_height: u32,
  policy: &ScreenSharePolicy,
) -> Result<ScreenSharePlan, TeamCraftError> {
  let profile = ScreenProfile {
    mode: ScreenContentMode::Detail,
    size: ScreenShareResolution::Standard.within(&policy.max_resolution),
  };
  let side = |value: u32| u16::try_from(value & !1).unwrap_or(u16::MAX - 1);
  let source = VideoResolution {
    width: side(screen_width),
    height: side(screen_height),
  };
  let layers = within_layer_limit(&profile.layers(source, SCREEN_FRAMERATE), SCREEN_LAYERS);
  let maybe_top = layers
    .iter()
    .max_by_key(|layer| u32::from(layer.width) * u32::from(layer.height))
    .filter(|top| top.width >= 2 && top.height >= 2);
  let Some(top) = maybe_top else {
    return Err(TeamCraftError::Call(format!(
      "a screen of {screen_width}x{screen_height} can't be shared"
    )));
  };
  Ok(ScreenSharePlan {
    format: CaptureFormat {
      resolution: VideoResolution {
        width: top.width,
        height: top.height,
      },
      framerate: top.max_framerate,
    },
    layers,
  })
}

/// The own screen share's track ended by itself (its encoder kept failing).
fn is_own_screen_end(event: &CallEngineEvent) -> bool {
  matches!(
    event,
    CallEngineEvent::OwnVideoEnded {
      kind: VideoTrackKind::Screen,
      ..
    }
  )
}

/// Camera frames arrive upright, so a portrait phone sends portrait video; I420 needs even sides.
fn upright(width: u16, height: u16) -> VideoResolution {
  VideoResolution {
    width: width & !1,
    height: height & !1,
  }
}

/// The others' raised hands and latest reactions (#2324).
#[derive(Default)]
struct SignalState {
  raised: BTreeSet<DeviceId>,
  reactions: Vec<CallReactionInfo>,
  next_reaction_id: u64,
}

impl SignalState {
  /// Follows an engine event; `true` when what the app shows of hands or reactions may change.
  fn apply(&mut self, roster: &BTreeMap<DeviceId, UserId>, event: &CallEngineEvent) -> bool {
    match event {
      CallEngineEvent::HandRaised { device_id, is_raised } => {
        if *is_raised {
          self.raised.insert(*device_id)
        } else {
          self.raised.remove(device_id)
        }
      },
      CallEngineEvent::Reaction { device_id, reaction } => {
        let (Some(user), Some(emoji)) = (roster.get(device_id), reaction.emoji()) else {
          return false;
        };
        self.next_reaction_id += 1;
        if self.reactions.len() >= MAX_KEPT_REACTIONS {
          self.reactions.remove(0);
        }
        self.reactions.push(CallReactionInfo {
          id: self.next_reaction_id,
          user_id: user.to_string(),
          reaction: reaction.as_str().to_owned(),
          emoji: emoji.to_owned(),
        });
        true
      },
      CallEngineEvent::ParticipantLeft(device_id) => self.raised.remove(device_id),
      // The others tell their raised hands again once they see this device back.
      CallEngineEvent::Reconnecting => {
        let had_any = !self.raised.is_empty();
        self.raised.clear();
        had_any
      },
      _ => false,
    }
  }

  fn report(&self, state: &mut CallStateInfo, roster: &BTreeMap<DeviceId, UserId>) {
    let users: BTreeSet<UserId> = roster.values().copied().collect();
    state.raised_hand_user_ids = users_with_any_device(&users, roster, &self.raised);
    state.reactions = self.reactions.clone();
  }
}

/// The others' recordings as the engine reports them, for the asks and the "Not recorded" marks
/// (#2115).
#[derive(Default)]
struct RecordingState {
  recorders: Vec<Recorder>,
}

impl RecordingState {
  /// Follows an engine event; `true` when the asks or the marks may change (a recorder, or who is
  /// in the call).
  fn apply(&mut self, event: &CallEngineEvent) -> bool {
    match event {
      CallEngineEvent::RecordersChanged(recorders) => {
        self.recorders = recorders.clone();
        true
      },
      CallEngineEvent::Joined { .. }
      | CallEngineEvent::ParticipantJoined(_)
      | CallEngineEvent::ParticipantLeft(_) => true,
      _ => false,
    }
  }

  fn report(&self, state: &mut CallStateInfo, roster: &BTreeMap<DeviceId, UserId>) {
    let user_of = |recorder: &Recorder| {
      recorder
        .maybe_user_id
        .or_else(|| roster.get(&recorder.device_id).copied())
    };
    let mut consents: Vec<RecordingConsentInfo> = Vec::new();
    for recorder in self
      .recorders
      .iter()
      .filter(|recorder| recorder.asks_consent && recorder.is_verified)
    {
      let Some(user) = user_of(recorder) else {
        continue;
      };
      let answer = match recorder.maybe_own_answer {
        None => RecordingConsentAnswer::Unanswered,
        Some(ConsentAnswer::Allow) => RecordingConsentAnswer::Allowed,
        Some(ConsentAnswer::Decline) => RecordingConsentAnswer::Declined,
      };
      let user_id = user.to_string();
      match consents
        .iter_mut()
        .find(|known| known.recorder_user_id == user_id)
      {
        // Of a person's several recording devices, the one that still needs an answer shows.
        Some(known) => {
          known.is_asking |= recorder.is_requesting;
          if answer == RecordingConsentAnswer::Unanswered {
            known.answer = answer;
          }
        },
        None => consents.push(RecordingConsentInfo {
          recorder_user_id: user_id,
          is_asking: recorder.is_requesting,
          answer,
        }),
      }
    }
    state.recording_consents = consents;
    let left_out: BTreeSet<UserId> = roster
      .iter()
      .filter(|(device, _)| {
        self.recorders.iter().any(|recorder| {
          recorder.asks_consent
            && !recorder.is_requesting
            && recorder.device_id != **device
            && !recorder.allowed.contains(device)
        })
      })
      .map(|(_, user)| *user)
      .collect();
    state.left_out_of_recording_user_ids = left_out.iter().map(ToString::to_string).collect();
  }
}

/// Marks the microphone or the speakers as failed or working again (#2692).
fn set_audio_device_failed(state: &mut CallStateInfo, direction: AudioDirection, is_failed: bool) {
  match direction {
    AudioDirection::Microphone => state.is_microphone_failed = is_failed,
    AudioDirection::Speakers => state.is_speakers_failed = is_failed,
  }
}

/// Updates the call's state; returns why the call ends if the event ends it. `reconnecting`:
/// other devices that are rejoining; `roster`: other devices in the call and their users;
/// `refused`: devices whose call key binding did not verify (kept out of the media group).
fn apply_event(
  state: &mut CallStateInfo,
  reconnecting: &mut BTreeSet<DeviceId>,
  roster: &mut BTreeMap<DeviceId, UserId>,
  muted: &mut BTreeSet<DeviceId>,
  refused: &mut BTreeSet<DeviceId>,
  event: CallEngineEvent,
) -> Option<CallEndReason> {
  match event {
    CallEngineEvent::Joined { participants, .. } => {
      state.phase = CallPhase::Connected;
      roster.clear();
      roster.extend(participants.iter().map(|entry| (entry.device_id, entry.user_id)));
    },
    CallEngineEvent::ParticipantJoined(participant) => {
      roster.insert(participant.device_id, participant.user_id);
    },
    CallEngineEvent::ParticipantMuted { device_id, is_muted } => {
      if is_muted {
        muted.insert(device_id);
      } else {
        muted.remove(&device_id);
      }
    },
    CallEngineEvent::ParticipantLeft(device_id) => {
      muted.remove(&device_id);
      roster.remove(&device_id);
      reconnecting.remove(&device_id);
      refused.remove(&device_id);
    },
    CallEngineEvent::MemberRefused(device_id) => {
      refused.insert(device_id);
    },
    // The engine says it again whenever a recorder starts, stops or leaves.
    CallEngineEvent::RecordersChanged(recorders) => {
      // One that only asks for consent records nothing yet (#2115): `recording_consents` has it.
      let users: BTreeSet<UserId> = recorders
        .iter()
        .filter(|recorder| !recorder.is_requesting)
        .filter_map(|recorder| {
          recorder
            .maybe_user_id
            .or_else(|| roster.get(&recorder.device_id).copied())
        })
        .collect();
      state.recording_user_ids = users.iter().map(ToString::to_string).collect();
    },
    CallEngineEvent::Reconnecting => {
      state.phase = CallPhase::Reconnecting;
      // Who else is away, and who is muted, comes again with the SFU's answer to the rejoin.
      reconnecting.clear();
      muted.clear();
      // As do the pauses (#1891).
      state.is_video_yielded_for_voice = false;
      state.paused_video_stream_ids.clear();
    },
    CallEngineEvent::Reconnected => state.phase = CallPhase::Connected,
    CallEngineEvent::TransportChanged(transport) => {
      state.is_on_limited_network = transport == CallTransport::Fallback;
    },
    CallEngineEvent::AudioDeviceFailed(direction) => set_audio_device_failed(state, direction, true),
    CallEngineEvent::AudioDeviceRestored(direction) => set_audio_device_failed(state, direction, false),
    CallEngineEvent::AudioDevicesSwitched => {
      state.is_microphone_failed = false;
      state.is_speakers_failed = false;
    },
    CallEngineEvent::VideoHeldForVoice(is_held) => state.is_video_held_for_voice = is_held,
    CallEngineEvent::VideoYieldedForVoice(is_yielded) => state.is_video_yielded_for_voice = is_yielded,
    CallEngineEvent::VideoUnpublished(stream_id) => {
      let id = stream_id.0.to_string();
      state.paused_video_stream_ids.retain(|paused| *paused != id);
    },
    CallEngineEvent::RemoteVideoPaused { stream_id, is_paused } => {
      let id = stream_id.0.to_string();
      state.paused_video_stream_ids.retain(|paused| *paused != id);
      if is_paused {
        state.paused_video_stream_ids.push(id);
      }
    },
    CallEngineEvent::ParticipantReconnecting(device_id) => {
      reconnecting.insert(device_id);
    },
    CallEngineEvent::ParticipantReconnected(device_id) => {
      reconnecting.remove(&device_id);
    },
    CallEngineEvent::Secured { privacy_code, .. } => {
      state.is_secured = true;
      state.maybe_privacy_code = Some(privacy_code);
      state.maybe_encryption_retry_after_secs = None;
    },
    CallEngineEvent::EncryptionFailed { retry_after } => {
      state.is_secured = false;
      state.maybe_encryption_retry_after_secs =
        Some(u32::try_from(retry_after.as_secs()).unwrap_or(u32::MAX));
    },
    CallEngineEvent::ActiveSpeakers(devices) => {
      let mut speaking: Vec<String> = Vec::new();
      for user in devices.iter().filter_map(|device| roster.get(device)) {
        let user = user.to_string();
        if !speaking.contains(&user) {
          speaking.push(user);
        }
      }
      state.speaking_user_ids = speaking;
    },
    CallEngineEvent::MuteChanged(is_muted) => state.is_muted = is_muted,
    CallEngineEvent::OwnVideoEnded {
      kind: VideoTrackKind::Screen,
      end,
    } => {
      state.is_sharing_screen = false;
      state.is_sharing_screen_sound = false;
      if let OwnVideoEnd::TakenOver { by_user_id, .. } = end {
        state.maybe_screen_share_taken_over_by = Some(by_user_id.to_string());
      }
    },
    CallEngineEvent::DeafenChanged(is_deafened) => state.is_deafened = is_deafened,
    CallEngineEvent::RemovedByHost { .. } => return Some(CallEndReason::RemovedByHost),
    CallEngineEvent::EndedByHost { .. } => return Some(CallEndReason::EndedByHost),
    // Joined from somewhere else as this device: this side just leaves.
    CallEngineEvent::ConnectionReplaced => return Some(CallEndReason::Left),
    CallEngineEvent::Error(error) => {
      warn!(
        error_code = ?error.error_code,
        message = %error.message,
        "the SFU rejected a call request"
      );
      // The engine is over after a refused join: say why instead of "interrupted".
      if error.error_code == ErrorCode::CallDeviceLimit {
        return Some(CallEndReason::DeviceLimit);
      }
    },
    _ => {},
  }
  state.reconnecting_count = count(reconnecting.len());
  state.participant_count = count(roster.len());
  let users: BTreeSet<UserId> = roster.values().copied().collect();
  state.participant_user_ids = users.iter().map(ToString::to_string).collect();
  state.peers = roster
    .iter()
    .map(|(device, user)| CallPeer {
      device_id: device.to_string(),
      user_id: user.to_string(),
    })
    .collect();
  // Someone who left is not speaking any more.
  state
    .speaking_user_ids
    .retain(|speaking| users.iter().any(|user| user.to_string() == *speaking));
  state.reconnecting_user_ids = users_whose_devices_all(&users, roster, reconnecting);
  state.muted_user_ids = users_whose_devices_all(&users, roster, muted);
  state.unverified_user_ids = users_with_any_device(&users, roster, refused);
  None
}

/// The users with at least one device in `devices`, each once.
fn users_with_any_device(
  users: &BTreeSet<UserId>,
  roster: &BTreeMap<DeviceId, UserId>,
  devices: &BTreeSet<DeviceId>,
) -> Vec<String> {
  users
    .iter()
    .filter(|user| {
      roster
        .iter()
        .any(|(device, owner)| owner == *user && devices.contains(device))
    })
    .map(ToString::to_string)
    .collect()
}

/// The users all of whose devices in the call are in `devices`, each once.
fn users_whose_devices_all(
  users: &BTreeSet<UserId>,
  roster: &BTreeMap<DeviceId, UserId>,
  devices: &BTreeSet<DeviceId>,
) -> Vec<String> {
  users
    .iter()
    .filter(|user| {
      roster
        .iter()
        .filter(|(_, owner)| owner == user)
        .all(|(device, _)| devices.contains(device))
    })
    .map(ToString::to_string)
    .collect()
}

fn ended(conversation: ConversationId, reason: CallEndReason) -> CallStateInfo {
  CallStateInfo {
    conversation_id: conversation.to_string(),
    phase: CallPhase::Ended,
    is_muted: false,
    is_deafened: false,
    is_camera_on: false,
    is_sharing_screen: false,
    is_sharing_screen_sound: false,
    maybe_screen_share_taken_over_by: None,
    is_secured: false,
    participant_count: 0,
    participant_user_ids: Vec::new(),
    peers: Vec::new(),
    speaking_user_ids: Vec::new(),
    muted_user_ids: Vec::new(),
    reconnecting_count: 0,
    reconnecting_user_ids: Vec::new(),
    unverified_user_ids: Vec::new(),
    recording_user_ids: Vec::new(),
    recording_consents: Vec::new(),
    left_out_of_recording_user_ids: Vec::new(),
    is_on_limited_network: false,
    is_video_held_for_voice: false,
    is_video_yielded_for_voice: false,
    is_microphone_failed: false,
    is_speakers_failed: false,
    paused_video_stream_ids: Vec::new(),
    raised_hand_user_ids: Vec::new(),
    is_hand_raised: false,
    reactions: Vec::new(),
    is_captions_on: false,
    captions: Vec::new(),
    maybe_captions_stop: None,
    maybe_privacy_code: None,
    maybe_end_reason: Some(reason),
    maybe_encryption_retry_after_secs: None,
  }
}

/// The video codecs the phone decodes, as the call announces them (the SFU sends a device no track
/// it doesn't decode): iOS decodes H.264 itself (VideoToolbox, [`EncodedVideoListener`]); Android
/// once Cisco's OpenH264 is installed.
fn phone_video_decoders(is_ios: bool, has_openh264: bool) -> Vec<VideoCodec> {
  if is_ios || has_openh264 {
    ENCODED_VIDEO_DECODERS.to_vec()
  } else {
    Vec::new()
  }
}

/// The phone's default microphone and output (Telecom routes them); H.264 video, sent from the
/// app's camera frames and received once Cisco's OpenH264 is installed for decoding. The trusted
/// roster is refreshed through `jobs` when a device added during the call joins.
fn native_config(
  preparation: CallPreparation,
  does_user_allow_direct: bool,
  jobs: &mpsc::UnboundedSender<Job>,
) -> Result<NativeCallConfig, TeamCraftError> {
  let video_decoders = phone_video_decoders(cfg!(target_os = "ios"), openh264_library::is_available());
  let engine = CallEngineConfig {
    user_id: preparation.user_id,
    device_id: preparation.device_id,
    capabilities: MediaCapabilities {
      audio_codecs: vec![AudioCodec::Opus],
      video_encoders: vec![VideoCodec::H264],
      video_decoders,
      max_simulcast_layers: CAMERA_LAYERS,
      max_frame_fragments: teamcraft_proto::MAX_VIDEO_FRAME_FRAGMENTS,
      video_features: Vec::new(),
      audio_features: Vec::new(),
    },
    bwe: BweConfig::default(),
  };
  let signer: Arc<dyn CallBindingSigner> = Arc::new(CoreSigner(preparation.signer));
  let authenticator = DeviceCallKeyAuthenticator::from_verified(Arc::clone(&signer), preparation.devices)
    .map_err(|error| TeamCraftError::Call(error.to_string()))?;
  let ticket = JoinTicket::from(preparation.join);
  let mut config = NativeCallConfig::device_bound(ticket.sfu_url, ticket.token, engine, authenticator);
  // #127: a 1:1 call's media may go straight to the other device, as on desktop.
  config.maybe_direct = preparation.maybe_direct_media.map(|inputs| DirectPathConfig {
    policy: inputs.policy,
    does_user_allow: does_user_allow_direct,
    own: inputs.own,
    standings: inputs.standings,
  });
  config.maybe_trust_source = Some(Arc::new(EngineTrust {
    jobs: jobs.clone(),
    conversation: preparation.conversation,
    signer,
  }));
  // A development SFU's self-signed certificates; rejoins use their fresh token's.
  config.certificate_hashes = ticket.certificate_hashes;
  config.maybe_fallback_url = ticket.maybe_fallback_url;
  config.maybe_fallback_opener = Some(fallback_opener(|url, protocols, class| async move {
    let socket = teamcraft_core::api::open_call_socket(&url, &protocols, class)
      .await
      .map_err(|error| error.to_string())?;
    Ok(FallbackSocket::new(socket))
  }));
  config.source = AudioSource::Microphone(AudioDeviceChoice::Default);
  config.sink = AudioSink::Speakers(AudioDeviceChoice::Default);
  config.maybe_processing = Some(AudioProcessingConfig::default());
  // The app sets its own settings right after joining.
  config.maybe_presence = Some(PresenceSetup {
    cues: PresenceCues::default(),
    quiet_users: preparation.bot_users,
  });
  Ok(config)
}

fn presence_cues(sounds: CallPresenceSounds) -> PresenceCues {
  teamcraft_media::call_view::presence_cues(teamcraft_client_api::calls::CallPresenceSounds {
    answered: sounds.answered,
    joined: sounds.joined,
    left: sounds.left,
    lobby: sounds.lobby,
    volume_percent: sounds.volume_percent,
    max_participants: sounds.max_participants,
  })
}

fn status_cues(sounds: CallStatusSounds) -> StatusCues {
  match sounds {
    CallStatusSounds::All => StatusCues::All,
    CallStatusSounds::OwnOnly => StatusCues::OwnOnly,
    CallStatusSounds::Off => StatusCues::Off,
  }
}

fn count(len: usize) -> u32 {
  u32::try_from(len).unwrap_or(u32::MAX)
}

impl JoinTicketSource for EngineJoinTickets {
  fn fetch(&self) -> TicketFuture {
    let (reply, answer) = oneshot::channel();
    let conversation = self.conversation;
    let job = posted_job("call_join_token", move |engine| {
      Box::pin(async move {
        // The call thread may have given up waiting.
        let _ = reply.send(engine.call_join_token(conversation).await);
      })
    });
    let is_sent = self.jobs.send(job).is_ok();
    Box::pin(async move {
      let stopped = || JoinTicketError {
        reason: TeamCraftError::EngineStopped.to_string(),
      };
      if !is_sent {
        return Err(stopped());
      }
      let answered: Result<CallJoinTokenResponse, TeamCraftError> = answer.await.map_err(|_| stopped())?;
      let join = answered.map_err(|error| JoinTicketError {
        reason: error.to_string(),
      })?;
      // With this token's certificate hashes: a restarted SFU may have a new self-signed one.
      Ok(JoinTicket::from(join))
    })
  }
}

impl TrustSource for EngineTrust {
  fn fetch(&self) -> TrustFuture {
    let (reply, answer) = oneshot::channel();
    let conversation = self.conversation;
    let job = posted_job("call_devices", move |engine| {
      Box::pin(async move {
        // The call thread may have given up waiting.
        let _ = reply.send(engine.call_devices(conversation).await);
      })
    });
    let is_sent = self.jobs.send(job).is_ok();
    let signer = Arc::clone(&self.signer);
    Box::pin(async move {
      let stopped = || TeamCraftError::EngineStopped.to_string();
      if !is_sent {
        return Err(stopped());
      }
      let answered: Result<RefreshedCallDevices, TeamCraftError> = answer.await.map_err(|_| stopped())?;
      let refreshed = answered.map_err(|error| error.to_string())?;
      let authenticator = DeviceCallKeyAuthenticator::from_verified(signer, refreshed.devices)
        .map_err(|error| error.to_string())?;
      // #127: the direct path places a device added mid-call by the same verified view.
      let maybe_direct = refreshed.maybe_direct_media.map(|inputs| DirectPathTrust {
        policy: inputs.policy,
        own: inputs.own,
        standings: inputs.standings,
      });
      Ok(RefreshedTrust {
        authenticator,
        maybe_direct,
      })
    })
  }
}

impl CallBindingSigner for CoreSigner {
  fn sign_call_key_binding(
    &self,
    call_id: CryptoCallId,
    dave_public_key: &[u8],
    not_after: u64,
  ) -> Result<SignedCallKeyBinding, CallBindingError> {
    self.0.sign_call_key_binding(call_id, dave_public_key, not_after)
  }
}

fn lock_listener(listener: &SharedVideoListener) -> MutexGuard<'_, Option<Arc<dyn VideoListener>>> {
  // A single assignment per update; a poisoned lock holds a consistent value.
  listener.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl RunningCalls {
  /// Follows a call event; `true` when what it holds changed.
  pub(crate) fn follow(&self, event: &GatewayEvent) -> bool {
    let mut running = self.0.lock().unwrap_or_else(PoisonError::into_inner);
    match event {
      GatewayEvent::CallStart {
        conversation_id,
        participants,
        ..
      }
      | GatewayEvent::CallUpdate {
        conversation_id,
        participants,
        ..
      } => {
        let mut people: Vec<UserId> = participants
          .iter()
          .map(|participant| participant.user_id)
          .collect();
        people.sort_unstable();
        people.dedup();
        if people.is_empty() {
          return running.remove(conversation_id).is_some();
        }
        running.insert(*conversation_id, people.clone()) != Some(people)
      },
      GatewayEvent::CallEnd { conversation_id, .. } => running.remove(conversation_id).is_some(),
      _ => false,
    }
  }

  /// The running calls, by conversation.
  pub(crate) fn list(&self) -> Vec<RunningCallItem> {
    let running = self.0.lock().unwrap_or_else(PoisonError::into_inner);
    running
      .iter()
      .map(|(conversation, people)| RunningCallItem {
        conversation_id: conversation.to_string(),
        participant_user_ids: people.iter().map(ToString::to_string).collect(),
      })
      .collect()
  }
}

/// A call running in one of the user's conversations ([`crate::TeamCraft::running_calls`]).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RunningCallItem {
  pub conversation_id: String,
  /// The people in it, each once.
  pub participant_user_ids: Vec<String>,
}

fn lock(state: &Mutex<HubState>) -> MutexGuard<'_, HubState> {
  // A panicking listener can't leave the hub inconsistent: each update is a single assignment.
  state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the app measured of its link before a call (#1969), per network: the next join starts
/// from it while it is fresh ([`teamcraft_media::link_probe::NATIVE_PRIOR_LINK_MAX_AGE`]) and the
/// network is still the one it was measured on. Only one measurement runs at a time; going to the
/// background or a network change cancels it, and one that ends after a change is dropped.
#[derive(Default)]
pub(crate) struct LinkMeasures {
  state: Mutex<LinkState>,
}

#[derive(Default)]
enum LinkState {
  #[default]
  None,
  Running {
    generation: u64,
    cancel: tokio::sync::oneshot::Sender<()>,
  },
  Done {
    generation: u64,
    prior: PriorLink,
  },
}

impl LinkMeasures {
  /// Whether a measurement is due on the network `generation`: none runs, and none is fresh.
  pub(crate) fn is_due(&self, generation: u64) -> bool {
    match &*self.lock() {
      LinkState::None => true,
      LinkState::Running { .. } => false,
      LinkState::Done {
        generation: measured_on,
        prior,
      } => *measured_on != generation || !prior.is_fresh_now(),
    }
  }

  /// Measures towards `target` on a thread of its own, for the network `generation`.
  pub(crate) fn start(self: &Arc<Self>, target: LinkProbeTarget, generation: u64, network: NetworkChanges) {
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    *self.lock() = LinkState::Running { generation, cancel };
    let measures = Arc::clone(self);
    let spawned = std::thread::Builder::new()
      .name("teamcraft-link-probe".into())
      .spawn(move || {
        let maybe_prior = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
          Ok(runtime) => runtime.block_on(async {
            let resilience = ResilienceConfig::default();
            tokio::select! {
              measured = measure_link(target, &resilience) => measured,
              _ = cancelled => None,
            }
          }),
          Err(error) => {
            debug!(%error, "no runtime for the link probe");
            None
          },
        };
        measures.finish(generation, maybe_prior, network.generation());
      });
    if let Err(error) = spawned {
      debug!(%error, "no thread for the link probe");
      *self.lock() = LinkState::None;
    }
  }

  /// Cancels a running measurement and forgets a finished one (the network changed).
  pub(crate) fn reset(&self) {
    // A cancelled measurement's thread ends on its own; nobody waits for the answer.
    *self.lock() = LinkState::None;
  }

  /// Cancels a running measurement and keeps a finished one (the app went to the background).
  pub(crate) fn cancel(&self) {
    let mut state = self.lock();
    if matches!(*state, LinkState::Running { .. }) {
      *state = LinkState::None;
    }
  }

  /// The measurement for a join on the network `generation`, once, when it is fresh.
  pub(crate) fn take_fresh(&self, generation: u64) -> Option<PriorLink> {
    let mut state = self.lock();
    match std::mem::take(&mut *state) {
      LinkState::Done {
        generation: measured_on,
        prior,
      } if measured_on == generation && prior.is_fresh_now() => Some(prior),
      LinkState::Running { generation, cancel } => {
        // Still measuring: the join doesn't wait; the result counts for a later one.
        *state = LinkState::Running { generation, cancel };
        None
      },
      LinkState::None | LinkState::Done { .. } => None,
    }
  }

  /// A measurement ended: kept only when it is still the one running and the network is the one
  /// it was measured on.
  fn finish(&self, generation: u64, maybe_prior: Option<PriorLink>, current_generation: u64) {
    let mut state = self.lock();
    let is_current =
      matches!(*state, LinkState::Running { generation: running, .. } if running == generation);
    if !is_current {
      return;
    }
    *state = match maybe_prior {
      Some(prior) if current_generation == generation => LinkState::Done { generation, prior },
      _ => LinkState::None,
    };
  }

  fn lock(&self) -> MutexGuard<'_, LinkState> {
    // Plain data: a panic while it was held leaves nothing half-changed.
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use teamcraft_proto::{CallId, Id, Snowflake, VideoPublicationId, VideoTrack};

  use super::*;

  mod running_calls {
    use teamcraft_proto::{CallEndCause, CallRosterEntry, DeviceId, UserId};

    use super::*;

    #[test]
    fn a_call_is_listed_with_its_people_until_it_ends() {
      let running = RunningCalls::default();
      assert!(running.follow(&update(&[3, 4, 3])));
      assert_eq!(
        running.list(),
        vec![RunningCallItem {
          conversation_id: "5".into(),
          participant_user_ids: vec!["3".into(), "4".into()],
        }]
      );
      // The same people again changes nothing (no extra change notification).
      assert!(!running.follow(&update(&[4, 3])));
      assert!(running.follow(&GatewayEvent::CallEnd {
        conversation_id: id(5),
        call_id: id(9),
        cause: CallEndCause::default(),
        maybe_ring_end: None,
      }));
      assert!(running.list().is_empty());
    }

    #[test]
    fn an_update_without_people_ends_the_listing() {
      let running = RunningCalls::default();
      running.follow(&update(&[3]));
      assert!(running.follow(&update(&[])));
      assert!(running.list().is_empty());
    }

    fn update(users: &[i64]) -> GatewayEvent {
      GatewayEvent::CallUpdate {
        conversation_id: id(5),
        call_id: id(9),
        is_ringing: false,
        participants: users
          .iter()
          .map(|user| CallRosterEntry {
            user_id: id::<UserId>(*user),
            device_id: id::<DeviceId>(user + 100),
          })
          .collect(),
        maybe_ring_end: None,
      }
    }

    fn id<T: Id>(raw: i64) -> T {
      T::from_snowflake(Snowflake::new(raw).unwrap())
    }
  }

  #[test]
  fn a_lost_call_blames_the_call_server_only_while_the_chat_server_is_connected() {
    let offline = CoreConnectionState::Offline {
      retry_at_ms: 0,
      maybe_interception: None,
    };

    assert_eq!(
      lost_call_reason(CoreConnectionState::Connected),
      CallEndReason::ServerLost
    );
    assert_eq!(lost_call_reason(offline), CallEndReason::Failed);
    assert_eq!(
      lost_call_reason(CoreConnectionState::Connecting),
      CallEndReason::Failed
    );
  }

  #[test]
  fn a_move_reaches_the_listener_only_for_the_call_this_device_is_in() {
    let hub = CallHub::default();
    let listener = Arc::new(RecordingListener::default());
    hub.set_listener(listener.clone());
    let moved = |from: i64| GatewayEvent::CallMove {
      conversation_id: conversation(from),
      call_id: call(1),
      to_conversation_id: conversation(9),
      moved_by: UserId::from_snowflake(Snowflake::new(2).unwrap()),
    };

    hub.on_gateway_event(&moved(5));
    lock(&hub.inner).maybe_active = Some(conversation(5));
    hub.on_gateway_event(&moved(5));
    hub.on_gateway_event(&moved(6));

    assert_eq!(
      *listener.moved.lock().unwrap(),
      vec![("5".to_owned(), "9".to_owned())]
    );
  }

  #[test]
  fn the_caller_hears_ringback_until_someone_answers() {
    let hub = CallHub::default();
    let (controls, mut sent) = mpsc::unbounded_channel();
    hub.activate(conversation(5), user(1), controls);
    let update = |is_ringing: bool, users: &[i64]| GatewayEvent::CallUpdate {
      conversation_id: conversation(5),
      call_id: call(1),
      is_ringing,
      participants: users
        .iter()
        .enumerate()
        .map(|(index, raw)| teamcraft_proto::CallRosterEntry {
          user_id: user(*raw),
          device_id: DeviceId::from_snowflake(Snowflake::new(10 + index as i64).unwrap()),
        })
        .collect(),
      maybe_ring_end: None,
    };
    let ringback = |sent: &mut mpsc::UnboundedReceiver<Control>| match sent.try_recv() {
      Ok(Control::SetRingback(volume)) => Some(volume),
      _ => None,
    };

    hub.on_gateway_event(&update(true, &[1]));
    assert_eq!(ringback(&mut sent), Some(Some(100)));
    hub.on_gateway_event(&update(true, &[1]));
    assert_eq!(ringback(&mut sent), None, "no change, nothing sent");
    hub.set_ringback_tone(RingbackTone {
      is_on: true,
      volume_percent: 40,
    });
    assert_eq!(ringback(&mut sent), Some(Some(40)));
    hub.on_gateway_event(&update(false, &[1, 2]));
    assert_eq!(ringback(&mut sent), Some(None), "answered");
  }

  #[test]
  fn ringback_stays_off_when_turned_off_or_for_another_call() {
    let hub = CallHub::default();
    let (controls, mut sent) = mpsc::unbounded_channel();
    hub.set_ringback_tone(RingbackTone {
      is_on: false,
      volume_percent: 100,
    });
    hub.activate(conversation(5), user(1), controls);
    hub.on_gateway_event(&GatewayEvent::CallStart {
      conversation_id: conversation(5),
      call_id: call(1),
      started_by: user(1),
      started_at: teamcraft_proto::UnixMillis(0),
      is_ringing: true,
      participants: Vec::new(),
    });
    assert!(sent.try_recv().is_err(), "off: nothing sent");
    hub.set_ringback_tone(RingbackTone::default());
    assert!(matches!(sent.try_recv(), Ok(Control::SetRingback(Some(100)))));
    hub.on_gateway_event(&GatewayEvent::CallEnd {
      conversation_id: conversation(6),
      call_id: call(2),
      cause: teamcraft_proto::CallEndCause::LastLeft,
      maybe_ring_end: None,
    });
    assert!(sent.try_recv().is_err(), "another conversation's call");
  }

  #[test]
  fn a_knock_at_a_lobby_reaches_the_listener() {
    let hub = CallHub::default();
    let listener = Arc::new(RecordingListener::default());
    hub.set_listener(listener.clone());

    let user: teamcraft_proto::UserSummary = serde_json::from_value(serde_json::json!({
      "id": "77", "display_name": "Gus", "kind": "guest"
    }))
    .unwrap();
    hub.on_gateway_event(&GatewayEvent::LobbyJoin {
      meeting_id: teamcraft_proto::MeetingId::from_snowflake(Snowflake::new(7).unwrap()),
      user,
    });

    assert_eq!(*listener.knocks.lock().unwrap(), vec!["7".to_owned()]);
  }

  #[test]
  fn rings_reach_the_listener_unless_in_that_call() {
    let hub = CallHub::default();
    let listener = Arc::new(RecordingListener::default());
    hub.set_listener(listener.clone());

    hub.on_gateway_event(&ring(5));
    lock(&hub.inner).maybe_active = Some(conversation(6));
    hub.on_gateway_event(&ring(6));
    hub.on_gateway_event(&GatewayEvent::CallEnd {
      conversation_id: conversation(5),
      call_id: call(1),
      cause: teamcraft_proto::CallEndCause::LastLeft,
      maybe_ring_end: None,
    });

    assert_eq!(*listener.incoming.lock().unwrap(), vec!["5".to_string()]);
    assert_eq!(*listener.ring_ended.lock().unwrap(), vec!["5".to_string()]);
  }

  #[test]
  fn engine_events_update_the_state() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let mut reconnecting = BTreeSet::new();
    let mut roster = BTreeMap::new();
    let mut muted = BTreeSet::new();
    let mut refused = BTreeSet::new();
    state.phase = CallPhase::Connecting;
    assert_eq!(
      apply_event(
        &mut state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        CallEngineEvent::MuteChanged(true)
      ),
      None
    );
    assert!(state.is_muted);
    assert_eq!(
      apply_event(
        &mut state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        CallEngineEvent::EndedByHost { by_user_id: user(1) }
      ),
      Some(CallEndReason::EndedByHost)
    );
  }

  #[test]
  fn an_encryption_failure_sets_the_retry_wait_until_the_call_is_secured() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    state.phase = CallPhase::Connected;
    apply_to(
      &mut state,
      CallEngineEvent::EncryptionFailed {
        retry_after: Duration::from_secs(300),
      },
    );
    assert_eq!(state.maybe_encryption_retry_after_secs, Some(300));
    assert!(!state.is_secured);
    // A zero wait is "try again at once", still a failure.
    apply_to(
      &mut state,
      CallEngineEvent::EncryptionFailed {
        retry_after: Duration::ZERO,
      },
    );
    assert_eq!(state.maybe_encryption_retry_after_secs, Some(0));
    // Waits beyond u32 saturate instead of wrapping.
    apply_to(
      &mut state,
      CallEngineEvent::EncryptionFailed {
        retry_after: Duration::from_secs(u64::MAX),
      },
    );
    assert_eq!(state.maybe_encryption_retry_after_secs, Some(u32::MAX));
    apply_to(
      &mut state,
      CallEngineEvent::Secured {
        epoch: 1,
        privacy_code: "123".into(),
      },
    );
    assert_eq!(state.maybe_encryption_retry_after_secs, None);
    assert!(state.is_secured);
  }

  fn apply_to(state: &mut CallStateInfo, event: CallEngineEvent) {
    apply_event(
      state,
      &mut BTreeSet::new(),
      &mut BTreeMap::new(),
      &mut BTreeSet::new(),
      &mut BTreeSet::new(),
      event,
    );
  }

  #[test]
  fn the_sfus_device_limit_refusal_ends_the_call_with_its_reason() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let (mut reconnecting, mut roster, mut muted, mut refused) =
      (BTreeSet::new(), BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
    let mut apply = |code| {
      apply_event(
        &mut state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        CallEngineEvent::Error(teamcraft_proto::ErrorBody::new(code, "refused")),
      )
    };
    assert_eq!(
      apply(ErrorCode::CallDeviceLimit),
      Some(CallEndReason::DeviceLimit)
    );
    assert_eq!(apply(ErrorCode::CallLocked), None);
  }

  #[test]
  fn the_state_names_who_speaks_and_who_is_rejoining() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let (mut reconnecting, mut roster, mut muted, mut refused) =
      (BTreeSet::new(), BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
    let participant = |user_raw: i64, device_raw: i64| teamcraft_proto::CallParticipant {
      user_id: user(user_raw),
      device_id: device(device_raw),
      audio_stream_id: MediaStreamId(1),
    };
    for event in [
      CallEngineEvent::ParticipantJoined(participant(2, 20)),
      CallEngineEvent::ParticipantJoined(participant(2, 21)),
      CallEngineEvent::ParticipantJoined(participant(3, 30)),
      CallEngineEvent::ActiveSpeakers(vec![device(21), device(30), device(20)]),
      CallEngineEvent::ParticipantReconnecting(device(30)),
    ] {
      apply_event(
        &mut state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        event,
      );
    }
    // Loudest first, a person once however many devices they have in the call.
    assert_eq!(state.speaking_user_ids, vec!["2".to_string(), "3".to_string()]);
    assert_eq!(state.reconnecting_user_ids, vec!["3".to_string()]);
    assert_eq!(state.peers.len(), 3);
    apply_event(
      &mut state,
      &mut reconnecting,
      &mut roster,
      &mut muted,
      &mut refused,
      CallEngineEvent::ParticipantLeft(device(30)),
    );
    assert_eq!(state.speaking_user_ids, vec!["2".to_string()]);
  }

  /// #2115: a verified ask shows with this device's answer, and who isn't allowed into a
  /// running recording that asked is marked.
  #[test]
  fn consent_asks_and_left_out_marks_follow_the_recorders() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let roster = BTreeMap::from([
      (device(20), user(2)),
      (device(30), user(3)),
      (device(40), user(4)),
    ]);
    let mut recordings = RecordingState::default();
    let recorder = |is_requesting: bool, maybe_own_answer: Option<ConsentAnswer>| Recorder {
      device_id: device(20),
      maybe_user_id: Some(user(2)),
      is_verified: true,
      has_left: false,
      take: 7,
      asks_consent: true,
      is_requesting,
      maybe_own_answer,
      allowed: vec![device(30)],
    };
    assert!(recordings.apply(&CallEngineEvent::RecordersChanged(vec![recorder(true, None)])));
    recordings.report(&mut state, &roster);
    assert_eq!(
      state.recording_consents,
      vec![RecordingConsentInfo {
        recorder_user_id: "2".into(),
        is_asking: true,
        answer: RecordingConsentAnswer::Unanswered,
      }]
    );
    assert!(
      state.left_out_of_recording_user_ids.is_empty(),
      "nothing recorded yet"
    );

    recordings.apply(&CallEngineEvent::RecordersChanged(vec![recorder(
      false,
      Some(ConsentAnswer::Decline),
    )]));
    recordings.report(&mut state, &roster);
    assert_eq!(
      state.recording_consents[0].answer,
      RecordingConsentAnswer::Declined
    );
    // The recorder itself is in its recording; the one who allowed it too; the other isn't.
    assert_eq!(state.left_out_of_recording_user_ids, vec!["4".to_string()]);

    let unverified = Recorder {
      is_verified: false,
      ..recorder(true, None)
    };
    recordings.apply(&CallEngineEvent::RecordersChanged(vec![unverified]));
    recordings.report(&mut state, &roster);
    assert!(
      state.recording_consents.is_empty(),
      "nobody is asked on the server's word"
    );
  }

  #[test]
  fn raised_hands_and_reactions_follow_the_signals() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let mut roster = BTreeMap::from([(device(20), user(2)), (device(30), user(3))]);
    let mut signals = SignalState::default();
    let raise = CallEngineEvent::HandRaised {
      device_id: device(20),
      is_raised: true,
    };
    assert!(signals.apply(&roster, &raise));
    assert!(signals.apply(
      &roster,
      &CallEngineEvent::Reaction {
        device_id: device(30),
        reaction: CallReaction::Applause,
      },
    ));
    assert!(!signals.apply(
      &roster,
      &CallEngineEvent::Reaction {
        device_id: device(99),
        reaction: CallReaction::Heart,
      },
    ));
    signals.report(&mut state, &roster);
    assert_eq!(state.raised_hand_user_ids, vec!["2".to_string()]);
    assert_eq!(state.reactions.len(), 1);
    assert_eq!(state.reactions[0].user_id, "3");
    assert_eq!(state.reactions[0].reaction, "applause");
    // Leaving lowers it; so does this device's own reconnect, until the others say it again.
    assert!(signals.apply(&roster, &CallEngineEvent::ParticipantLeft(device(20))));
    roster.remove(&device(20));
    signals.report(&mut state, &roster);
    assert!(state.raised_hand_user_ids.is_empty());
    signals.apply(&roster, &raise);
    assert!(signals.apply(&roster, &CallEngineEvent::Reconnecting));
    for _ in 0..MAX_KEPT_REACTIONS + 2 {
      signals.apply(
        &roster,
        &CallEngineEvent::Reaction {
          device_id: device(30),
          reaction: CallReaction::Heart,
        },
      );
    }
    signals.report(&mut state, &roster);
    assert_eq!(state.reactions.len(), MAX_KEPT_REACTIONS);
    assert_eq!(
      state.reactions.last().map(|shown| shown.id),
      Some(MAX_KEPT_REACTIONS as u64 + 3)
    );
  }

  #[test]
  fn the_picker_offers_every_known_reaction() {
    let offered = call_reactions();
    assert_eq!(offered.len(), CallReaction::ALL.len());
    assert_eq!(offered[0].reaction, "thumbs_up");
  }

  #[test]
  fn a_refused_device_marks_its_user_until_it_leaves() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let (mut reconnecting, mut roster, mut muted, mut refused) =
      (BTreeSet::new(), BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
    let participant = |user_raw: i64, device_raw: i64| teamcraft_proto::CallParticipant {
      user_id: user(user_raw),
      device_id: device(device_raw),
      audio_stream_id: MediaStreamId(1),
    };
    let mut apply = |state: &mut CallStateInfo, event| {
      apply_event(
        state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        event,
      );
    };
    apply(&mut state, CallEngineEvent::ParticipantJoined(participant(2, 20)));
    apply(&mut state, CallEngineEvent::ParticipantJoined(participant(2, 21)));
    apply(&mut state, CallEngineEvent::ParticipantJoined(participant(3, 30)));
    assert!(state.unverified_user_ids.is_empty());
    apply(&mut state, CallEngineEvent::MemberRefused(device(21)));
    // A person once, however many devices; others are not marked.
    assert_eq!(state.unverified_user_ids, vec!["2".to_string()]);
    apply(&mut state, CallEngineEvent::ParticipantLeft(device(20)));
    assert_eq!(state.unverified_user_ids, vec!["2".to_string()]);
    apply(&mut state, CallEngineEvent::ParticipantLeft(device(21)));
    assert!(state.unverified_user_ids.is_empty());
  }

  #[test]
  fn a_person_counts_as_muted_when_all_their_devices_are() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let (mut reconnecting, mut roster, mut muted, mut refused) =
      (BTreeSet::new(), BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
    let participant = |user_raw: i64, device_raw: i64| teamcraft_proto::CallParticipant {
      user_id: user(user_raw),
      device_id: device(device_raw),
      audio_stream_id: MediaStreamId(1),
    };
    let mut apply = |state: &mut CallStateInfo, event| {
      apply_event(
        state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        event,
      );
    };
    apply(&mut state, CallEngineEvent::ParticipantJoined(participant(2, 20)));
    apply(&mut state, CallEngineEvent::ParticipantJoined(participant(2, 21)));
    apply(&mut state, CallEngineEvent::ParticipantJoined(participant(3, 30)));
    for device_raw in [20, 30] {
      apply(
        &mut state,
        CallEngineEvent::ParticipantMuted {
          device_id: device(device_raw),
          is_muted: true,
        },
      );
    }
    // User 2 has an unmuted second device.
    assert_eq!(state.muted_user_ids, vec!["3".to_string()]);
    apply(
      &mut state,
      CallEngineEvent::ParticipantMuted {
        device_id: device(21),
        is_muted: true,
      },
    );
    assert_eq!(state.muted_user_ids, vec!["2".to_string(), "3".to_string()]);
    apply(&mut state, CallEngineEvent::Reconnecting);
    assert!(state.muted_user_ids.is_empty());
  }

  #[test]
  fn the_state_names_the_people_in_the_call_once_each() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let (mut reconnecting, mut roster, mut muted, mut refused) =
      (BTreeSet::new(), BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
    let participant = |user_raw: i64, device_raw: i64| teamcraft_proto::CallParticipant {
      user_id: user(user_raw),
      device_id: device(device_raw),
      audio_stream_id: MediaStreamId(1),
    };
    let events = [
      CallEngineEvent::ParticipantJoined(participant(2, 20)),
      CallEngineEvent::ParticipantJoined(participant(2, 21)),
      CallEngineEvent::ParticipantJoined(participant(3, 30)),
      CallEngineEvent::ParticipantLeft(device(30)),
    ];
    for event in events {
      apply_event(
        &mut state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        event,
      );
    }
    assert_eq!(state.participant_count, 2);
    assert_eq!(state.participant_user_ids, vec!["2".to_owned()]);
  }

  #[test]
  fn the_end_of_another_call_leaves_the_active_one() {
    let hub = CallHub::default();
    lock(&hub.inner).maybe_active = Some(conversation(6));
    hub.report(ended(conversation(5), CallEndReason::Left));
    assert_eq!(lock(&hub.inner).maybe_active, Some(conversation(6)));
    hub.report(ended(conversation(6), CallEndReason::Left));
    assert_eq!(lock(&hub.inner).maybe_active, None);
  }

  #[test]
  fn reconnecting_is_a_phase_not_an_end() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let mut reconnecting = BTreeSet::new();
    let mut roster = BTreeMap::new();
    let mut muted = BTreeSet::new();
    let mut refused = BTreeSet::new();
    state.phase = CallPhase::Connected;
    for event in [
      CallEngineEvent::ParticipantReconnecting(device(2)),
      CallEngineEvent::ParticipantReconnecting(device(3)),
      CallEngineEvent::ParticipantReconnected(device(2)),
    ] {
      assert_eq!(
        apply_event(
          &mut state,
          &mut reconnecting,
          &mut roster,
          &mut muted,
          &mut refused,
          event
        ),
        None
      );
    }
    assert_eq!(state.reconnecting_count, 1);
    assert_eq!(
      apply_event(
        &mut state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        CallEngineEvent::Reconnecting
      ),
      None
    );
    assert_eq!(state.phase, CallPhase::Reconnecting);
    assert_eq!(state.reconnecting_count, 0);
    apply_event(
      &mut state,
      &mut reconnecting,
      &mut roster,
      &mut muted,
      &mut refused,
      CallEngineEvent::Reconnected,
    );
    assert_eq!(state.phase, CallPhase::Connected);
  }

  /// The apps show their "limited network" notice from this flag (issue #1225): it follows the
  /// transport, also when the call moves back to QUIC without a rejoin.
  #[test]
  fn the_fallback_transport_marks_a_limited_network_until_quic_is_back() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let mut reconnecting = BTreeSet::new();
    let mut roster = BTreeMap::new();
    let mut muted = BTreeSet::new();
    let mut refused = BTreeSet::new();
    state.phase = CallPhase::Connected;
    assert!(!state.is_on_limited_network);
    for (transport, is_limited) in [
      (CallTransport::Fallback, true),
      (CallTransport::Quic, false),
      (CallTransport::Fallback, true),
    ] {
      assert_eq!(
        apply_event(
          &mut state,
          &mut reconnecting,
          &mut roster,
          &mut muted,
          &mut refused,
          CallEngineEvent::TransportChanged(transport)
        ),
        None
      );
      assert_eq!(state.is_on_limited_network, is_limited);
      assert_eq!(state.phase, CallPhase::Connected);
    }
  }

  /// The apps' voice-first note follows the engine's hold (#1902): on with the hold, off with its
  /// end.
  #[test]
  fn the_held_own_video_shows_until_the_hold_ends() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    let mut reconnecting = BTreeSet::new();
    let mut roster = BTreeMap::new();
    let mut muted = BTreeSet::new();
    let mut refused = BTreeSet::new();
    state.phase = CallPhase::Connected;
    assert!(!state.is_video_held_for_voice);
    for is_held in [true, false] {
      assert_eq!(
        apply_event(
          &mut state,
          &mut reconnecting,
          &mut roster,
          &mut muted,
          &mut refused,
          CallEngineEvent::VideoHeldForVoice(is_held)
        ),
        None
      );
      assert_eq!(state.is_video_held_for_voice, is_held);
      assert_eq!(state.phase, CallPhase::Connected);
    }
    // #1891: why the others' pictures stopped.
    let mut apply = |state: &mut CallStateInfo, event| {
      apply_event(
        state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        event,
      )
    };
    apply(&mut state, CallEngineEvent::VideoYieldedForVoice(true));
    assert!(state.is_video_yielded_for_voice);
    let paused = |is_paused| CallEngineEvent::RemoteVideoPaused {
      stream_id: MediaStreamId(7),
      is_paused,
    };
    apply(&mut state, paused(true));
    apply(&mut state, paused(true));
    assert_eq!(state.paused_video_stream_ids, ["7"]);
    apply(&mut state, paused(false));
    assert!(state.paused_video_stream_ids.is_empty());
  }

  #[test]
  fn a_failing_audio_device_shows_until_it_works_again_or_the_devices_change() {
    let mut state = ended(conversation(5), CallEndReason::Left);
    state.phase = CallPhase::Connected;
    let mut reconnecting = BTreeSet::new();
    let mut roster = BTreeMap::new();
    let mut muted = BTreeSet::new();
    let mut refused = BTreeSet::new();
    let mut apply = |state: &mut CallStateInfo, event| {
      apply_event(
        state,
        &mut reconnecting,
        &mut roster,
        &mut muted,
        &mut refused,
        event,
      )
    };
    apply(
      &mut state,
      CallEngineEvent::AudioDeviceFailed(AudioDirection::Microphone),
    );
    apply(
      &mut state,
      CallEngineEvent::AudioDeviceFailed(AudioDirection::Speakers),
    );
    assert!(state.is_microphone_failed && state.is_speakers_failed);
    apply(
      &mut state,
      CallEngineEvent::AudioDeviceRestored(AudioDirection::Microphone),
    );
    assert!(!state.is_microphone_failed && state.is_speakers_failed);
    apply(&mut state, CallEngineEvent::AudioDevicesSwitched);
    assert!(!state.is_speakers_failed);
  }

  #[test]
  fn a_late_encoded_video_listener_learns_about_published_tracks() {
    let mut video = EncodedVideoBridge::default();
    let own = device(1);
    let track = |stream: u32, device_raw: i64| VideoTrack {
      stream_id: MediaStreamId(stream),
      device_id: device(device_raw),
      kind: VideoTrackKind::Camera,
      codec: VideoCodec::H264,
      layers: Vec::new(),
      maybe_publication_id: Some(VideoPublicationId(0)),
    };
    video.report(own, &CallEngineEvent::VideoPublished(track(7, 2)));
    video.report(own, &CallEngineEvent::VideoPublished(track(8, 3)));
    video.report(own, &CallEngineEvent::VideoUnpublished(MediaStreamId(7)));
    // Own camera: remembered for sending, not shown as a remote track.
    video.maybe_camera = Some(OwnPublication::new(VideoPublicationId(0)));
    video.report(own, &CallEngineEvent::VideoPublished(track(9, 1)));
    assert_eq!(video.camera_stream(), Some(MediaStreamId(9)));

    let listener = Arc::new(VideoRecorder::default());
    video.set_listener(listener.clone());
    assert_eq!(*listener.tracks.lock().unwrap(), vec!["8".to_string()]);
    assert!(video.is_active());
  }

  /// #1989: the app's camera encoder hears the uplink's rate for it, and that it stops (0) while
  /// none of it goes out; other streams' layers don't reach it.
  #[test]
  fn the_camera_encoder_follows_the_uplink() {
    let mut video = EncodedVideoBridge::default();
    let own = device(1);
    let listener = Arc::new(VideoRecorder::default());
    video.set_listener(listener.clone());
    video.maybe_camera = Some(OwnPublication::new(VideoPublicationId(0)));
    video.restart_camera_rate(1_200_000);
    video.report(
      own,
      &CallEngineEvent::VideoPublished(VideoTrack {
        stream_id: MediaStreamId(9),
        device_id: own,
        kind: VideoTrackKind::Camera,
        codec: VideoCodec::H264,
        layers: Vec::new(),
        maybe_publication_id: Some(VideoPublicationId(0)),
      }),
    );
    let camera = MediaStreamId(9);
    let bitrates = |stream_id, bps| CallEngineEvent::LayerBitrates {
      stream_id,
      bitrates: vec![(0, bps)],
    };
    let needed = |stream_id, layers: Vec<u8>| CallEngineEvent::LayersNeeded { stream_id, layers };
    video.report(own, &needed(camera, vec![0]));
    video.report(own, &bitrates(camera, 600_000));
    video.report(own, &bitrates(camera, 600_000));
    video.report(own, &bitrates(MediaStreamId(4), 100_000));
    video.report(own, &needed(camera, Vec::new()));
    video.report(own, &needed(camera, vec![0]));
    assert_eq!(
      *listener.camera_rates.lock().unwrap(),
      vec![1_200_000, 600_000, 0, 600_000]
    );
  }

  #[test]
  fn a_track_in_a_codec_the_phone_does_not_decode_is_not_playable() {
    let mut video = EncodedVideoBridge::default();
    let track = |stream: u32, codec: VideoCodec| VideoTrack {
      stream_id: MediaStreamId(stream),
      device_id: device(2),
      kind: VideoTrackKind::Camera,
      codec,
      layers: Vec::new(),
      maybe_publication_id: None,
    };
    video.report(
      device(1),
      &CallEngineEvent::VideoPublished(track(7, VideoCodec::H264)),
    );
    video.report(
      device(1),
      &CallEngineEvent::VideoPublished(track(8, VideoCodec::Av1)),
    );
    video.report(
      device(1),
      &CallEngineEvent::VideoPublished(track(9, VideoCodec::Vp9)),
    );
    let playable: Vec<_> = video
      .remote_tracks
      .iter()
      .map(|track| (track.stream_id.as_str(), track.is_playable))
      .collect();
    assert_eq!(playable, vec![("7", true), ("8", false), ("9", false)]);
  }

  #[test]
  fn the_phone_announces_the_h264_decoder_it_has() {
    // iOS decodes with VideoToolbox; without an announced decoder the SFU refuses every track.
    assert_eq!(phone_video_decoders(true, false), vec![VideoCodec::H264]);
    assert_eq!(phone_video_decoders(false, true), vec![VideoCodec::H264]);
    assert!(phone_video_decoders(false, false).is_empty());
  }

  #[test]
  fn hold_and_mute_silence_the_microphone_together() {
    let mut audio = AudioControls::default();
    assert!(!audio.is_silent());
    audio.is_held = true;
    assert!(audio.is_silent());
    audio.is_held = false;
    audio.is_muted = true;
    assert!(audio.is_silent());
  }

  mod screen_share {
    use teamcraft_media::call_engine::OwnVideoEnd;

    use super::*;

    /// A phone shares its screen as it is turned, sharp (its own size where it fits 1440p turned
    /// upright) and at a low frame rate, in two layers.
    #[test]
    fn a_phone_screen_is_shared_upright_at_its_size() {
      let plan = screen_share_plan(1080, 2400, &ScreenSharePolicy::default()).unwrap();
      assert_eq!(
        plan.format.resolution,
        VideoResolution {
          width: 1080,
          height: 2400
        }
      );
      assert_eq!(plan.format.framerate, SCREEN_FRAMERATE);
      assert_eq!(plan.layers.len(), usize::from(SCREEN_LAYERS));
      let turned = screen_share_plan(2400, 1080, &ScreenSharePolicy::default()).unwrap();
      assert_eq!(
        turned.format.resolution,
        VideoResolution {
          width: 2400,
          height: 1080
        }
      );
    }

    /// A large tablet or a QHD+ phone is shrunk to the standard share size, also where the
    /// workspace would allow 4K: a phone never asks for it.
    #[test]
    fn large_screens_stay_within_the_standard_size_under_every_policy() {
      for max_resolution in [
        ScreenShareResolution::Uhd,
        ScreenShareResolution::Standard,
        ScreenShareResolution::Unknown("8k".into()),
      ] {
        let policy = ScreenSharePolicy { max_resolution };
        let plan = screen_share_plan(1440, 3200, &policy).unwrap();
        assert_eq!(
          plan.format.resolution,
          VideoResolution {
            width: 1152,
            height: 2560
          }
        );
      }
    }

    #[test]
    fn odd_screen_sizes_are_made_even() {
      let plan = screen_share_plan(1081, 2401, &ScreenSharePolicy::default()).unwrap();
      assert_eq!(
        plan.format.resolution,
        VideoResolution {
          width: 1080,
          height: 2400
        }
      );
    }

    #[test]
    fn a_screen_without_a_size_is_refused() {
      assert!(screen_share_plan(0, 0, &ScreenSharePolicy::default()).is_err());
    }

    /// A share whose track ended by itself (the encoder kept failing) shows off, sound included,
    /// so the app stops capturing; the camera's end doesn't touch it.
    #[test]
    fn a_share_that_ended_by_itself_shows_off() {
      let mut state = ended(conversation(5), CallEndReason::Left);
      state.is_sharing_screen = true;
      state.is_sharing_screen_sound = true;
      let camera_end = CallEngineEvent::OwnVideoEnded {
        kind: VideoTrackKind::Camera,
        end: OwnVideoEnd::WhileSending,
      };
      assert!(!is_own_screen_end(&camera_end));
      apply_to(&mut state, camera_end);
      assert!(state.is_sharing_screen);
      let screen_end = CallEngineEvent::OwnVideoEnded {
        kind: VideoTrackKind::Screen,
        end: OwnVideoEnd::WhileSending,
      };
      assert!(is_own_screen_end(&screen_end));
      apply_to(&mut state, screen_end);
      assert!(!state.is_sharing_screen);
      assert!(!state.is_sharing_screen_sound);
      assert_eq!(state.maybe_screen_share_taken_over_by, None);
    }

    /// Another device's share replaced ours: it shows off, and the app learns who took over.
    #[test]
    fn a_share_taken_over_says_by_whom() {
      let mut state = ended(conversation(5), CallEndReason::Left);
      state.is_sharing_screen = true;
      state.is_sharing_screen_sound = true;
      let taken_over = CallEngineEvent::OwnVideoEnded {
        kind: VideoTrackKind::Screen,
        end: OwnVideoEnd::TakenOver {
          by_user_id: UserId::from_snowflake(Snowflake::new(8).unwrap()),
          by_device_id: DeviceId::from_snowflake(Snowflake::new(9).unwrap()),
        },
      };
      assert!(is_own_screen_end(&taken_over));
      apply_to(&mut state, taken_over);
      assert!(!state.is_sharing_screen);
      assert!(!state.is_sharing_screen_sound);
      assert_eq!(state.maybe_screen_share_taken_over_by.as_deref(), Some("8"));
    }
  }

  #[derive(Default)]
  struct VideoRecorder {
    tracks: Mutex<Vec<String>>,
    camera_rates: Mutex<Vec<u32>>,
  }

  impl EncodedVideoListener for VideoRecorder {
    fn on_remote_video_track(&self, track: RemoteVideoTrack) {
      self.tracks.lock().unwrap().push(track.stream_id);
    }

    fn on_remote_video_ended(&self, _stream_id: String) {}

    fn on_remote_video_frame(&self, _frame: RemoteVideoFrame) {}

    fn on_keyframe_requested(&self) {}

    fn on_camera_bitrate(&self, bitrate_bps: u32) {
      self.camera_rates.lock().unwrap().push(bitrate_bps);
    }
  }

  fn device(raw: i64) -> DeviceId {
    DeviceId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  #[derive(Default)]
  struct RecordingListener {
    incoming: Mutex<Vec<String>>,
    ring_ended: Mutex<Vec<String>>,
    moved: Mutex<Vec<(String, String)>>,
    knocks: Mutex<Vec<String>>,
  }

  impl CallListener for RecordingListener {
    fn on_call_state(&self, _state: CallStateInfo) {}

    fn on_incoming_call(&self, call: IncomingCallInfo) {
      self.incoming.lock().unwrap().push(call.conversation_id);
    }

    fn on_ring_ended(&self, conversation_id: String) {
      self.ring_ended.lock().unwrap().push(conversation_id);
    }

    fn on_call_moved(&self, from_conversation_id: String, to_conversation_id: String) {
      self
        .moved
        .lock()
        .unwrap()
        .push((from_conversation_id, to_conversation_id));
    }

    fn on_lobby_knock(&self, meeting_id: String) {
      self.knocks.lock().unwrap().push(meeting_id);
    }
  }

  fn ring(conversation_id: i64) -> GatewayEvent {
    GatewayEvent::CallRing {
      conversation_id: conversation(conversation_id),
      call_id: call(1),
      from_user_id: user(2),
    }
  }

  fn conversation(raw: i64) -> ConversationId {
    ConversationId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  fn call(raw: i64) -> CallId {
    CallId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  /// #1274: the apps read the notetaker as desktop and web do; where it is no member they can
  /// still bring it in (the call moves into a room with it), for whoever the policy allows.
  #[test]
  fn the_apps_offer_the_notetaker_in_every_call_the_policy_allows() {
    let (me, bob, bot) = (user(1), user(2), user(9));
    let policy = teamcraft_proto::NotetakerPolicy {
      is_enabled: true,
      maybe_bot: Some(bot),
      ..teamcraft_proto::NotetakerPolicy::default()
    };
    let offered: NotetakerCallInfo =
      teamcraft_client_api::notetaker::notetaker_in_call(&policy, true, false, &[me, bob], &[bob], true)
        .unwrap()
        .into();
    assert_eq!(offered.bot_user_id, bot.to_string());
    assert!(offered.can_invite && !offered.is_member && !offered.is_present);

    let admins_only = teamcraft_proto::NotetakerPolicy {
      inviters: teamcraft_proto::NotetakerInviters::Admins,
      ..policy
    };
    let refused: NotetakerCallInfo =
      teamcraft_client_api::notetaker::notetaker_in_call(&admins_only, true, false, &[me, bob], &[bob], true)
        .unwrap()
        .into();
    assert!(!refused.can_invite);
    // #1290: the apps show the button disabled, with the reason.
    assert_eq!(refused.maybe_refusal, Some(NotetakerRefusal::AdminsOnly));
    assert_eq!(offered.maybe_refusal, None);
  }

  fn user(raw: i64) -> UserId {
    UserId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  /// #1969: a link measured on one network counts for the next join there, once, and not on
  /// another; one that ends after a change, or that was cancelled, counts for nothing.
  mod link_measures {
    use super::*;

    #[test]
    fn a_measurement_counts_on_its_network_once() {
      let measures = LinkMeasures::default();
      assert!(measures.is_due(1));
      running(&measures, 1);
      assert!(!measures.is_due(1), "one at a time");
      measures.finish(1, Some(prior()), 1);
      assert!(!measures.is_due(1), "fresh");
      assert!(measures.is_due(2), "another network");
      assert_eq!(measures.take_fresh(2), None);
      running(&measures, 1);
      measures.finish(1, Some(prior()), 1);
      assert!(measures.take_fresh(1).is_some());
      assert_eq!(measures.take_fresh(1), None, "used once");
    }

    #[test]
    fn a_measurement_that_ends_after_a_change_or_was_cancelled_is_dropped() {
      let measures = LinkMeasures::default();
      running(&measures, 1);
      measures.finish(1, Some(prior()), 2);
      assert!(measures.is_due(1), "measured across a change: dropped");
      running(&measures, 1);
      measures.cancel();
      measures.finish(1, Some(prior()), 1);
      assert!(measures.is_due(1), "the background cancelled it");
      running(&measures, 1);
      measures.reset();
      measures.finish(1, Some(prior()), 1);
      assert_eq!(measures.take_fresh(1), None, "the network changed meanwhile");
    }

    fn running(measures: &LinkMeasures, generation: u64) {
      let (cancel, _cancelled) = tokio::sync::oneshot::channel();
      *measures.lock() = LinkState::Running { generation, cancel };
    }

    fn prior() -> PriorLink {
      PriorLink {
        uplink: teamcraft_media::link_probe::PriorUplink::Lost,
        maybe_downlink: None,
        measured_at: std::time::Instant::now(),
        max_age: teamcraft_media::link_probe::NATIVE_PRIOR_LINK_MAX_AGE,
      }
    }
  }
}
