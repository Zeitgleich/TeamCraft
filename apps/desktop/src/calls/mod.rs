//! Calls on the desktop: the server's call roster and ringing (from the core's gateway), and the
//! media of the call this device is in (`teamcraft-media`'s native driver: WebTransport to the SFU,
//! the microphone and speakers, Opus, DAVE).
//!
//! [`CallHost`] keeps what the UI shows as a [`CallSnapshot`] and emits
//! [`CALL_CHANGED_EVENT`] whenever it changes; the UI re-reads with `call_snapshot`. Joining asks the
//! core for a join token, the verified device certificates of the conversation and a signer for the
//! call key binding (e2ee.md §8), so DAVE only admits devices the user's contacts certified.
//!
//! A lost connection (a laptop changing networks) doesn't end the call: the driver migrates or
//! rejoins with a fresh token from the core, and the UI shows "reconnecting" meanwhile.
//!
//! Before a join, the pre-join screen checks the camera and microphone here (`preview`): the
//! camera through the call's effects into the self view, the microphone into a level meter.

mod captions;
mod codec_library;
pub mod commands;
mod preview;
pub(crate) mod push_to_talk;
mod recording;
mod recording_video;
mod self_view;
pub(crate) mod video;

pub use recording::RecordingKeys;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use teamcraft_client_api::call_view::{CallSignal, CallView};
use teamcraft_client_api::calls::{
  ActiveCall, AudioSystem, BackgroundEffect as UiBackgroundEffect, CallCaptions, CallEndReason, CallLayout,
  CallPresenceSounds, CallPreview, CallRequest, CallStatusSounds, CameraFallback, CaptionLanguage,
  CaptionModelState, DevicePresence, MediaDevice, MediaDevices, PreviewCamera, PreviewCameraFailure,
  PushToTalk, RecordingLabel, RingbackTone, ScreenShareSound, VideoQuality,
};
use teamcraft_client_api::crash_reporting::CallRef;
use teamcraft_client_api::failure::{ActionFailure, CallFailure, FailureKind};
use teamcraft_client_api::remote::CallSnapshot;
use teamcraft_client_api::video_stats::VideoStatsReport;
use teamcraft_core::CallKeySigner;
use teamcraft_crypto::call_binding::{CallBindingError, CallId as CryptoCallId, SignedCallKeyBinding};
use teamcraft_media::audio_device::{
  AudioBackend, AudioDeviceError, audio_backend, device_changes, list_input_devices, list_output_devices,
};
use teamcraft_media::audio_io::{AudioDeviceChoice, AudioDeviceId, AudioDeviceInfo, AudioSink, AudioSource};
use teamcraft_media::audio_processing::AudioProcessingConfig;
use teamcraft_media::bwe::BweConfig;
use teamcraft_media::call_auth::{CallBindingSigner, DeviceCallKeyAuthenticator};
use teamcraft_media::call_engine::{CallEngineConfig, CallEngineEvent, OwnVideoEnd, RecordingConsentRule};
use teamcraft_media::call_native::{
  DecodeReporter, DirectPathConfig, DirectPathTrust, JoinTicketSource, NativeCall, NativeCallConfig,
  NativeCallError, RefreshedTrust, TicketFuture, TrustFuture, TrustSource,
};
use teamcraft_media::call_presence::PresenceSetup;
use teamcraft_media::call_recording_video::{OwnSource, VideoRecordingConfig};
use teamcraft_media::call_resilience::{JoinTicket, JoinTicketError, certificate_hash_from_hex};
use teamcraft_media::call_telemetry::{CallTelemetry, STATS_SAMPLE_INTERVAL, TelemetryThresholds};
use teamcraft_media::call_video::ReceivedVideoFrame;
use teamcraft_media::call_view::{CallRoster, CaptionText, farewell_for, presence_cues, status_cues};
use teamcraft_media::camera_choice::CameraReport;
use teamcraft_media::captions::{CaptionTap, CaptionUpdate};
use teamcraft_media::effects::{BackgroundImage, EffectHandle};
use teamcraft_media::ringback::Farewell;
use teamcraft_media::ringtone;
use teamcraft_media::system_audio::SystemAudioCapture;
use teamcraft_media::video::{ScreenProfile, VideoResolution, camera_limit};
use teamcraft_media::video_capture::{CameraInfo, CaptureError};
use teamcraft_media::video_pipeline::{BlackReport, VideoSendConfig, VideoStartError, preferred_encoders};
use teamcraft_proto::{
  AudioCodec, CallReaction, CallRosterEntry, ConversationId, DeviceId, GatewayEvent, MediaCapabilities,
  MediaStreamId, UserId, VideoCodec, VideoTrackKind,
};
use tokio::sync::{mpsc, oneshot};

use self::captions::{CaptionModels, CaptionSession};
use self::codec_library::CodecLibrary;
use self::preview::{CameraCheck, LevelWatch, MicrophoneCheck, Preview};
use self::recording_video::RecordingVideoTap;
use self::self_view::SelfView;
pub(crate) use self::video::BUNDLED_MODEL;
use self::video::OpenedCamera;
use crate::core::{CallPreparation, CoreRuntime};

pub use teamcraft_client_api::remote::CALL_CHANGED_EVENT;

/// Development SFUs use self-signed certificates; this variable pins one by its SHA-256 hash (hex,
/// colons allowed). Production SFUs have certificates the system trusts.
const CERT_HASH_VARIABLE: &str = "TEAMCRAFT_SFU_CERT_HASH";
/// How often a running call lists the microphones and speakers again (#986) where the audio
/// backend has no event for a headset plugged in or out (all but PipeWire), and the UI reacts to
/// the lists.
const AUDIO_DEVICE_POLL: Duration = Duration::from_secs(2);
/// How often the call's microphone level goes to the device menu's meter, while it watches.
const CALL_LEVEL_INTERVAL: Duration = Duration::from_millis(100);

/// The call state of the signed-in user, shared by the Tauri commands and the media task.
pub struct CallHost {
  state: Arc<Mutex<CallState>>,
  notify: Arc<dyn Fn() + Send + Sync>,
  /// Tells the UI about a failure no action waits for (`failure::ActionFailure` wire text).
  report_failure: FailureReporter,
  /// The running media call, if any; a mutex across awaits so joins and leaves don't interleave.
  media: tokio::sync::Mutex<Option<MediaCall>>,
  video_sinks: VideoSinks,
  /// The own camera for the webview's self view.
  self_view: SelfView,
  /// The preview of the own screen share for the webview (#1175).
  screen_view: SelfView,
  codecs: CodecLibrary,
  maybe_segmentation_model: Option<PathBuf>,
  /// The pre-join check (#442); a mutex across awaits, always taken after `media`.
  preview: tokio::sync::Mutex<Preview>,
  /// Where the pre-join check's microphone level goes.
  levels: LevelWatch,
  /// The screen picker a share start waits on, if one is open.
  screen_picker: OpenPicker,
  /// Where call recordings are written.
  recording_folder: recording::RecordingFolder,
  /// Where a recording with video gets its pictures (#2250).
  recording_video: RecordingVideoTap,
  /// The speech model of live captions (#215).
  captions: CaptionModels,
}

/// The system's screen picker while a share start waits for the user's choice in it: stopping
/// the share or leaving the call ends the wait (and closes the picker where the system lets us),
/// and a second share start doesn't open another (issue #683: a picker nobody answered held the
/// call's other actions).
#[derive(Default)]
struct OpenPicker(Mutex<Option<Arc<tokio::sync::Notify>>>);

/// A share start's wait for the picker; marks the picker closed when dropped (the start answered,
/// failed or was given up).
struct PickerWait<'a> {
  picker: &'a OpenPicker,
  cancelled: Arc<tokio::sync::Notify>,
}

/// Files the calls need from the app's directories.
pub struct MediaFiles {
  /// Where Cisco's OpenH264 is cached (the app's data directory).
  pub codec_directory: PathBuf,
  /// The bundled segmentation model for background effects, if the app has its resources.
  pub maybe_segmentation_model: Option<PathBuf>,
  /// The private folder call recordings are written to (e2ee.md §8.3), in the cache folder.
  pub recording_folder: PathBuf,
  /// The recording key of the local secrets, which keeps a recording readable after a crash
  /// (#2116); without it a crash loses the recording.
  pub maybe_recording_keys: Option<Arc<dyn RecordingKeys>>,
  /// Where the speech model of live captions is downloaded to (#215), in the data folder.
  pub caption_model_folder: PathBuf,
}

#[derive(Default)]
struct CallState {
  /// Calls, ringing and the active call as the UI shows them.
  view: CallView,
  devices: MediaDevices,
  microphone: AudioDeviceChoice,
  speakers: AudioDeviceChoice,
  /// The chosen camera (`None`: the default, `camera_choice`'s order). A camera that stood in for
  /// the chosen one replaces it for the rest of the session, so the iPhone isn't asked again.
  maybe_camera: Option<String>,
  /// The camera that delivers, while the call's camera or the pre-join check runs.
  maybe_camera_in_use: Option<String>,
  /// The camera that stood in for the chosen one at the last start (#819).
  maybe_camera_fallback: Option<CameraFallback>,
  background: UiBackgroundEffect,
  /// The picture when `background` is one ([`UiBackgroundEffect::Custom`] or
  /// [`UiBackgroundEffect::Org`]).
  maybe_custom_background: Option<Arc<BackgroundImage>>,
  /// The workspace policy requires an organization background behind the camera image.
  is_background_required: bool,
  /// Changes the effect of the running camera without restarting it.
  maybe_effect_handle: Option<EffectHandle>,
  /// The same for the pre-join check's camera.
  maybe_preview_effect: Option<EffectHandle>,
  preview_camera: PreviewCamera,
  /// Lets the screen picker remember the last choice.
  maybe_screen_token: Option<String>,
  push_to_talk: PushToTalk,
  /// Which call status sounds play (the user's setting).
  status_sounds: CallStatusSounds,
  /// The sounds of people answering, joining and leaving (the user's setting, #2493).
  presence_sounds: CallPresenceSounds,
  /// The caller's ringback tone (the user's setting, #2492).
  ringback: RingbackTone,
  /// What the running call was last told about the ringback tone.
  sent_ringback: Option<u8>,
  /// The user turned "Connect directly in calls" off (#127; on by default, as the setting).
  is_direct_refused: bool,
  /// The highest quality the camera is sent at (the user's setting, #967).
  camera_quality: VideoQuality,
  /// This device's recording of the call and its take (e2ee.md §8.3).
  recordings: recording::Recordings,
  /// The speech model of live captions (#215); set when the host is made.
  maybe_captions_model: Option<CaptionModelState>,
  /// Counts the user's captions changes: a start that finishes after a newer change (off, another
  /// language, a new call) is dropped.
  caption_generation: u64,
}

/// What the running call's ringback tone does from now on (#2492).
struct RingbackChange {
  /// The tone's volume; `None`: silence.
  maybe_volume_percent: Option<u8>,
}

/// Control of the task that owns the [`NativeCall`].
struct MediaCall {
  controls: mpsc::UnboundedSender<Control>,
  task: tokio::task::JoinHandle<()>,
  /// This device in the call: a recording's own tiles are always in it (#2250).
  own_device: DeviceId,
}

enum Control {
  Mute(bool),
  Deafen(bool),
  MoveHere,
  /// A reaction to show the others (#2324).
  Reaction(CallReaction),
  /// The hand raised or lowered (#2324).
  Hand(bool),
  Audio {
    source: AudioSource,
    sink: AudioSink,
    done: oneshot::Sender<Result<(), String>>,
  },
  StartVideo(VideoSendConfig, oneshot::Sender<Result<(), String>>),
  StopVideo(VideoTrackKind),
  /// Sends a screen share's sound from this capture; the answer says whether it started.
  StartScreenAudio(Box<dyn SystemAudioCapture>, oneshot::Sender<Result<(), String>>),
  StopScreenAudio,
  StatusSounds(CallStatusSounds),
  PresenceSounds(CallPresenceSounds),
  /// Somebody new waits in the lobby of a meeting this user hosts (#2493).
  LobbyWaiting,
  /// The ringback tone at this volume, or silence (#2492).
  Ringback(Option<u8>),
  /// "Connect directly in calls" changed (#127).
  DirectConnections(bool),
  NetworkChanged,
  /// Hands the call's audio to a recording, or stops (e2ee.md §8.3).
  Recording(
    Option<(
      teamcraft_media::call_recording::RecordingSink,
      teamcraft_media::call_engine::RecordingConsentRule,
    )>,
  ),
  /// A recording that waits for consent starts without those who haven't answered (#2115).
  StartRecordingNow,
  /// This device's answer to a person's recordings that ask for consent (#2115).
  AnswerRecording {
    recorder: UserId,
    is_allowed: bool,
  },
  /// Starts live captions with this session and tap, or stops them (#215).
  Captions(Option<(CaptionSession, CaptionTap)>),
  Subscribe {
    stream_id: MediaStreamId,
    maybe_max_layer: Option<u8>,
  },
  /// A watched track's tile is shown this large (device pixels).
  VideoShown {
    stream_id: MediaStreamId,
    shown: VideoResolution,
  },
  /// The lines the viewer picked for a watched track (`None`: Auto, #967).
  VideoQuality {
    stream_id: MediaStreamId,
    maybe_max_lines: Option<u16>,
  },
  /// The webview's decoder of a watched track failed.
  RequestKeyframe(MediaStreamId),
  /// Reads what the call's video does (stats for nerds, #938).
  VideoStats(oneshot::Sender<Option<VideoStatsReport>>),
  Leave,
  /// Leaves with the hang-up tone (a 1:1 call that ended for both, #997), or with the tone that
  /// says the ring was declined or busy (#2500).
  HangUp(Farewell),
}

/// The check's camera state after a failed start; `error` is `ActionFailure` wire text.
fn preview_failed(error: &str) -> PreviewCamera {
  PreviewCamera::Failed(PreviewCameraFailure::of(&ActionFailure::from_wire(error)))
}

/// Shows the UI a failure as `failure::ActionFailure` wire text.
pub type FailureReporter = Arc<dyn Fn(String) + Send + Sync>;

/// Gets a watched track's decrypted frames (see `video::h264_sink` and `video::jpeg_sink`), and
/// knows how many wait in its decoder (#1775).
#[derive(Clone)]
pub struct VideoSink {
  deliver: Arc<dyn Fn(&ReceivedVideoFrame) + Send + Sync>,
  /// Frames waiting in the decoder: the webview tells it for its own (`call_video_decode_queue`),
  /// the JPEG transcoder counts them.
  queued: Arc<AtomicU32>,
}
type VideoSinks = Arc<Mutex<HashMap<MediaStreamId, WatchedVideo>>>;

/// The webview channel a watch sends through (`tauri::ipc::Channel::id`). An unwatch names it,
/// so a late unwatch of a replaced channel leaves the newer watch of the same track alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelId(pub u32);

/// One watched track: where its frames go.
#[derive(Clone)]
struct WatchedVideo {
  channel: ChannelId,
  sink: VideoSink,
}

impl VideoSink {
  pub fn new(deliver: impl Fn(&ReceivedVideoFrame) + Send + Sync + 'static, queued: Arc<AtomicU32>) -> Self {
    Self {
      deliver: Arc::new(deliver),
      queued,
    }
  }

  /// Hands a frame to the decoder.
  fn deliver(&self, frame: &ReceivedVideoFrame) {
    (self.deliver)(frame);
  }

  /// Frames waiting in the decoder, as last known.
  fn queued(&self) -> u32 {
    self.queued.load(Ordering::Relaxed)
  }
}

/// Lets the media layer sign with the core's signer (the device key stays in the core).
struct CoreSigner(CallKeySigner);

/// Fresh join tokens from the core, for rejoining after a lost connection.
pub struct CoreJoinTickets {
  runtime: Arc<CoreRuntime>,
  conversation: ConversationId,
}

/// The call's verified devices afresh from the core, when a device added to the conversation
/// during the call joins it (e2ee.md §8.2); this device keeps signing with its key.
struct CoreTrust {
  runtime: Arc<CoreRuntime>,
  conversation: ConversationId,
  signer: Arc<dyn CallBindingSigner>,
}

impl CallHost {
  /// `notify` tells the UI that the call state changed; `report_failure` shows a failure that
  /// comes after the action that caused it returned (a camera that never sends a picture).
  pub fn new(
    notify: Arc<dyn Fn() + Send + Sync>,
    report_failure: FailureReporter,
    files: MediaFiles,
  ) -> Self {
    let captions = CaptionModels::new(files.caption_model_folder);
    let recording_video = RecordingVideoTap::default();
    let state = CallState {
      maybe_captions_model: Some(captions.initial_state()),
      ..CallState::default()
    };
    Self {
      state: Arc::new(Mutex::new(state)),
      notify,
      report_failure,
      media: tokio::sync::Mutex::new(None),
      video_sinks: Arc::default(),
      self_view: SelfView::default().recorded_by(recording_video.clone(), OwnSource::Camera),
      screen_view: SelfView::for_screen().recorded_by(recording_video.clone(), OwnSource::Screen),
      codecs: CodecLibrary::new(files.codec_directory),
      maybe_segmentation_model: files.maybe_segmentation_model,
      preview: tokio::sync::Mutex::default(),
      levels: LevelWatch::default(),
      screen_picker: OpenPicker::default(),
      recording_folder: recording::RecordingFolder::new(files.recording_folder, files.maybe_recording_keys),
      recording_video,
      captions,
    }
  }

  /// Makes sure video can be encoded and decoded (downloads Cisco's OpenH264 on first use).
  pub async fn ensure_video_codec(&self) -> Result<(), String> {
    self.codecs.ensure().await
  }

  /// For the core runtime: applies the gateway's call events on whatever thread they arrive. A
  /// 1:1 call this device is in that ended for both is left with the hang-up tone (#997); one whose
  /// ring was declined, with the declined or busy tone (#2500).
  pub fn gateway_handler(self: &Arc<Self>) -> Arc<dyn Fn(GatewayEvent) + Send + Sync> {
    let host = Arc::clone(self);
    Arc::new(move |event| {
      let is_end_of_active = host.on_gateway_event(event);
      let maybe_ringback = host.ringback_change();
      if is_end_of_active || maybe_ringback.is_some() {
        let host = Arc::clone(&host);
        tauri::async_runtime::spawn(async move {
          if let Some(change) = maybe_ringback {
            host.control(Control::Ringback(change.maybe_volume_percent)).await;
          }
          if is_end_of_active {
            let farewell = host.farewell();
            host.control(Control::HangUp(farewell)).await;
          }
        });
      }
    })
  }

  /// The call state, without the problem reports ([`Self::page_snapshot`] hands those over).
  pub fn snapshot(&self) -> CallSnapshot {
    let state = lock(&self.state);
    CallSnapshot {
      maybe_active: state.view.maybe_active.clone(),
      incoming: state.view.incoming.values().copied().collect(),
      running: state.view.running.values().cloned().collect(),
      devices: state.devices.clone(),
      video_tracks: state.view.video_tracks.values().cloned().collect(),
      push_to_talk: state.push_to_talk.clone(),
      maybe_end_reason: state.view.maybe_end_reason,
      preview_camera: state.preview_camera,
      maybe_camera_fallback: state.maybe_camera_fallback.clone(),
      maybe_this_device: state.view.maybe_this_device,
      call_reports: Vec::new(),
      can_record: true,
      maybe_recording_take: state.recordings.take(),
      maybe_captions_model: state.maybe_captions_model,
    }
  }

  /// The call state for the page, with the problem reports since the last read, which leave the
  /// view (docs/crash-reports.md, "Call problems"): each goes to the page once, and the snapshot
  /// doesn't grow with them.
  pub fn page_snapshot(&self) -> CallSnapshot {
    let reports = std::mem::take(&mut lock(&self.state).view.call_reports);
    CallSnapshot {
      call_reports: reports,
      ..self.snapshot()
    }
  }

  /// Lists microphones and speakers again (devices come and go).
  pub async fn refresh_devices(&self) -> Result<MediaDevices, String> {
    let (inputs, outputs) = tokio::task::spawn_blocking(|| (list_input_devices(), list_output_devices()))
      .await
      .map_err(|error| error.to_string())?;
    let cameras = tokio::task::spawn_blocking(video::list_cameras)
      .await
      .map_err(|error| error.to_string())?;
    let mut devices = MediaDevices::listed(
      cameras.iter().map(camera_device).collect(),
      inputs
        .map_err(|error| error.to_string())?
        .iter()
        .map(media_device)
        .collect(),
      outputs
        .map_err(|error| error.to_string())?
        .iter()
        .map(media_device)
        .collect(),
    );
    // A sandbox (Flatpak) may hide the V4L2 devices while the camera portal still offers a
    // camera, so an empty list doesn't mean there is none.
    if cfg!(target_os = "linux") && devices.cameras.is_empty() {
      devices.camera_presence = DevicePresence::Unknown;
    }
    devices.audio_system = audio_system();
    lock(&self.state).devices = devices.clone();
    self.changed();
    Ok(devices)
  }

  /// Plays the test sound on the speakers (`None` or empty: the default). When the chosen ones
  /// can't be opened it plays on the default and still fails, so the user learns why; the error is
  /// `ActionFailure` wire text.
  pub async fn test_speakers(&self, maybe_device: Option<String>) -> Result<(), String> {
    let choice = device_choice(maybe_device.filter(|id| !id.is_empty()));
    tokio::task::spawn_blocking(move || play_test_sound(&choice))
      .await
      .map_err(|error| error.to_string())?
      .map_err(|failure| failure.to_wire())
  }

  /// Joins the conversation's call with what the core prepared, leaving any other call first.
  /// `is_muted`: the microphone stays muted from the first frame.
  /// `page_decoders`: what the page decodes of the call's video (#565).
  pub async fn join(
    &self,
    request: CallRequest,
    is_muted: bool,
    page_decoders: &[VideoCodec],
    preparation: CallPreparation,
    tickets: Arc<CoreJoinTickets>,
  ) -> Result<(), String> {
    let mut media = self.media.lock().await;
    // Read before leaving: a call that moved into this one keeps its start (#1329).
    let joined_at = lock(&self.state).view.start_for(
      request.conversation,
      teamcraft_core::clock::Clock::now_ms(&teamcraft_core::clock::SystemClock),
    );
    // The call opens the camera and microphone itself.
    self.end_preview().await;
    if let Some(previous) = media.take() {
      previous.leave().await;
    }
    let (microphone, speakers) = {
      let state = lock(&self.state);
      (state.microphone.clone(), state.speakers.clone())
    };
    let own_device = preparation.device_id;
    let this_device = CallRosterEntry {
      user_id: preparation.user_id,
      device_id: own_device,
    };
    let ends_when_one_side_leaves = preparation.join.ends_when_one_side_leaves;
    let maybe_direct_media = preparation.maybe_direct_media.clone();
    let quiet_users = preparation.bot_users.clone();
    let mut config = native_config(preparation, microphone, speakers, page_decoders, &tickets)?;
    config.maybe_ticket_source = Some(tickets);
    config.status_cues = status_cues(lock(&self.state).status_sounds);
    config.maybe_presence = Some(PresenceSetup {
      cues: presence_cues(lock(&self.state).presence_sounds),
      quiet_users,
    });
    let does_user_allow = !lock(&self.state).is_direct_refused;
    config.maybe_direct = maybe_direct_media.map(|inputs| DirectPathConfig {
      policy: inputs.policy,
      does_user_allow,
      own: inputs.own,
      standings: inputs.standings,
    });
    // Push-to-talk: the microphone opens only while the key is held.
    let is_muted_at_start = is_muted || self.push_to_talk().is_enabled;
    config.is_muted_at_start = is_muted_at_start;
    let mut telemetry = CallTelemetry::new(
      random_call_ref(),
      telemetry_now_ms(),
      unix_ms(),
      TelemetryThresholds::default(),
    );
    let call = match NativeCall::join(config).await {
      Ok(call) => call,
      Err(error) => {
        report_telemetry_failure(&mut telemetry, &error);
        if lock(&self.state).view.add_call_reports(telemetry.take_reports()) {
          self.changed();
        }
        return Err(call_failure_wire(&error));
      },
    };
    {
      let mut state = lock(&self.state);
      let background = state.background;
      state.view.set_this_device(this_device);
      state.view.start_active(request, background, joined_at);
      state
        .view
        .set_ends_when_one_side_leaves(ends_when_one_side_leaves);
      if let Some(active) = state.view.maybe_active.as_mut() {
        active.is_muted = is_muted_at_start;
      }
    }
    let (controls, control_rx) = mpsc::unbounded_channel();
    lock(&self.video_sinks).clear();
    let decode_reporter = call.decode_reporter();
    let task = tokio::spawn(run_media(
      call,
      telemetry,
      control_rx,
      MediaShared {
        own_device,
        state: Arc::clone(&self.state),
        notify: Arc::clone(&self.notify),
        report_failure: Arc::clone(&self.report_failure),
        video_sinks: Arc::clone(&self.video_sinks),
        decode_reporter,
        levels: self.levels.clone(),
        recording_video: self.recording_video.clone(),
      },
    ));
    // A new call starts silent; it may ring the other side already.
    lock(&self.state).sent_ringback = None;
    if let Some(change) = self.ringback_change() {
      // The task just started; it reads its controls in order.
      let _ = controls.send(Control::Ringback(change.maybe_volume_percent));
    }
    *media = Some(MediaCall {
      controls,
      task,
      own_device,
    });
    self.changed();
    Ok(())
  }

  /// Leaves the call; leaving a 1:1 call that then ends for both plays the hang-up tone (#997).
  pub async fn leave(&self) {
    self.screen_picker.cancel();
    let is_hang_up = lock(&self.state).view.is_leave_a_hang_up();
    if let Some(call) = self.media.lock().await.take() {
      if is_hang_up {
        call.hang_up().await;
      } else {
        call.leave().await;
      }
    }
    lock(&self.state).view.end_active();
    lock(&self.video_sinks).clear();
    self.changed();
  }

  /// Push-to-talk on or off (the command layer registers the shortcut); with it on, the call is
  /// muted except while the key is held.
  pub async fn set_push_to_talk(&self, is_enabled: bool, shortcut: String, is_global: bool) {
    {
      let mut state = lock(&self.state);
      state.push_to_talk = PushToTalk {
        is_enabled,
        shortcut,
        is_global,
        is_talking: false,
      };
    }
    self.control(Control::Mute(is_enabled)).await;
    self.changed();
  }

  /// The push-to-talk key went down or up; ignored while push-to-talk is off.
  pub async fn set_talking(&self, is_talking: bool) {
    {
      let mut state = lock(&self.state);
      if !state.push_to_talk.is_enabled || state.push_to_talk.is_talking == is_talking {
        return;
      }
      state.push_to_talk.is_talking = is_talking;
    }
    self.control(Control::Mute(!is_talking)).await;
    self.changed();
  }

  fn push_to_talk(&self) -> PushToTalk {
    lock(&self.state).push_to_talk.clone()
  }

  /// Receives another device's track and hands each frame to `sink` (the webview decodes it),
  /// replacing an earlier watch of the track.
  pub async fn watch_video(
    &self,
    stream_id: MediaStreamId,
    channel: ChannelId,
    maybe_max_layer: Option<u8>,
    sink: VideoSink,
  ) {
    lock(&self.video_sinks).insert(stream_id, WatchedVideo { channel, sink });
    self
      .control(Control::Subscribe {
        stream_id,
        maybe_max_layer: Some(maybe_max_layer.unwrap_or(u8::MAX)),
      })
      .await;
  }

  /// Sends the own camera's capture (with effects) to `send` as JPEG images (see `self_view`);
  /// `send` answers whether the image was delivered.
  pub fn watch_camera(&self, channel: ChannelId, send: impl Fn(Vec<u8>) -> bool + Send + 'static) {
    self.self_view.watch(channel, send);
  }

  /// Stops the self view, if `channel` is the one it sends through.
  pub fn unwatch_camera(&self, channel: ChannelId) {
    self.self_view.unwatch(channel);
  }

  /// Sends what the own screen share sends to `send` as small JPEG images (see `self_view`), also
  /// of a share started later; `send` answers whether the image was delivered.
  pub fn watch_screen(&self, channel: ChannelId, send: impl Fn(Vec<u8>) -> bool + Send + 'static) {
    self.screen_view.watch(channel, send);
  }

  /// Stops the share's preview, if `channel` is the one it sends through.
  pub fn unwatch_screen(&self, channel: ChannelId) {
    self.screen_view.unwatch(channel);
  }

  /// The webview draws the self view in `width` x `height` device pixels: its images are made to
  /// cover that (#937).
  pub fn size_camera(&self, width: u32, height: u32) {
    self.self_view.set_drawn_size(width, height);
  }

  /// Sends the pre-join check's microphone level (0.0 to 1.0) to `send` about ten times a second
  /// while the check measures; `send` answers whether the reading was delivered.
  pub fn watch_level(&self, channel: ChannelId, send: impl Fn(f32) -> bool + Send + 'static) {
    self.levels.watch(channel, send);
  }

  /// Stops sending the level, if `channel` is the one it goes through.
  pub fn unwatch_level(&self, channel: ChannelId) {
    self.levels.unwatch(channel);
  }

  /// Runs the pre-join check as asked (#442). An input starts when it is asked for and stops when
  /// it no longer is. A running call has the camera and microphone; then there is nothing to
  /// check. A failure is `ActionFailure` wire text; the other input still runs.
  pub async fn set_preview(&self, wanted: CallPreview) -> Result<(), String> {
    // The same order as a join: the call's lock, then the check's.
    let media = self.media.lock().await;
    if media.is_some() {
      return Ok(());
    }
    let mut preview = self.preview.lock().await;
    let previous = std::mem::replace(&mut preview.wanted, wanted);
    let camera = if wanted.is_camera_on == previous.is_camera_on {
      Ok(())
    } else if wanted.is_camera_on {
      self.start_preview_camera(&mut preview).await
    } else {
      self.stop_preview_camera(&mut preview).await;
      Ok(())
    };
    let microphone = if wanted.is_mic_on == previous.is_mic_on {
      Ok(())
    } else if wanted.is_mic_on {
      self.start_preview_microphone(&mut preview).await
    } else {
      preview.stop_microphone().await;
      Ok(())
    };
    camera.and(microphone)
  }

  /// Asks for a keyframe of a watched track whose decoder in the webview failed.
  pub async fn request_keyframe(&self, stream_id: MediaStreamId) {
    self.control(Control::RequestKeyframe(stream_id)).await;
  }

  /// The webview's decoder of a watched track has `queued` frames waiting (#1775); `channel`
  /// names the watch, so a late report of a replaced one changes nothing.
  pub fn set_video_decode_queue(&self, stream_id: MediaStreamId, channel: ChannelId, queued: u32) {
    if let Some(watched) = lock(&self.video_sinks).get(&stream_id)
      && watched.channel == channel
    {
      watched.sink.queued.store(queued, Ordering::Relaxed);
    }
  }

  /// What the active call's video does (stats for nerds, #938); `None` outside a call.
  pub async fn video_stats(&self) -> Option<VideoStatsReport> {
    let (done, done_rx) = oneshot::channel();
    self.control(Control::VideoStats(done)).await;
    done_rx.await.ok().flatten()
  }

  /// Stops receiving a track, if `channel` is the one it is sent through.
  pub async fn unwatch_video(&self, stream_id: MediaStreamId, channel: ChannelId) {
    let is_removed = {
      let mut sinks = lock(&self.video_sinks);
      let is_current = sinks
        .get(&stream_id)
        .is_some_and(|watched| watched.channel == channel);
      is_current && sinks.remove(&stream_id).is_some()
    };
    if is_removed {
      self.recording_video.forget(stream_id);
      self
        .control(Control::Subscribe {
          stream_id,
          maybe_max_layer: None,
        })
        .await;
    }
  }

  /// The page that watched is gone (reloaded, or its web process died): nothing reads its channels
  /// any more, and frames sent to them would pile up in the shell. Its next page watches again.
  /// Everything else of the call goes on (#824).
  pub fn forget_page_watchers(self: &Arc<Self>) {
    let streams: Vec<MediaStreamId> = lock(&self.video_sinks)
      .drain()
      .map(|(stream_id, _)| stream_id)
      .collect();
    self.self_view.unwatch_any();
    self.screen_view.unwatch_any();
    self.levels.unwatch_any();
    if streams.is_empty() {
      return;
    }
    let host = Arc::clone(self);
    tauri::async_runtime::spawn(async move {
      for stream_id in streams {
        // The next page may have asked for this track already.
        if lock(&host.video_sinks).contains_key(&stream_id) {
          continue;
        }
        host
          .control(Control::Subscribe {
            stream_id,
            maybe_max_layer: None,
          })
          .await;
      }
    });
  }

  /// Stops ringing on this device; the call goes on for the others.
  pub fn decline(&self, conversation: ConversationId) {
    lock(&self.state).view.decline(conversation);
    self.changed();
  }

  pub async fn set_muted(&self, is_muted: bool) {
    self.control(Control::Mute(is_muted)).await;
  }

  pub async fn set_deafened(&self, is_deafened: bool) {
    self.control(Control::Deafen(is_deafened)).await;
  }

  /// Starts recording the call on this device (e2ee.md §8.3); the call tells everybody in it.
  /// With `requires_consent` (the verified policy's `all_consent`, #2115) it asks everybody first
  /// and records only who allowed it.
  pub async fn start_recording(
    &self,
    max_secs: u32,
    requires_consent: bool,
    records_video: bool,
  ) -> Result<(), String> {
    let Some(own_device) = self.media.lock().await.as_ref().map(|media| media.own_device) else {
      return Err("no call to record".to_owned());
    };
    // The picture needs the H.264 codec (downloaded on first use); without it, the sound only.
    let maybe_video = if records_video {
      match self.ensure_video_codec().await {
        Ok(()) => Some((VideoRecordingConfig::default(), own_device)),
        Err(error) => {
          tracing::warn!(%error, "no video codec: the call recording keeps the sound only");
          None
        },
      }
    } else {
      None
    };
    let (sink, maybe_video_sink) = self
      .recording_folder
      .start(&self.state, max_secs, unix_ms(), maybe_video)
      .await?;
    if let Some(video_sink) = maybe_video_sink {
      self.recording_video.start(video_sink);
    }
    let rule = if requires_consent {
      RecordingConsentRule::AskEverybody
    } else {
      RecordingConsentRule::TellOnly
    };
    self.control(Control::Recording(Some((sink, rule)))).await;
    self.changed();
    Ok(())
  }

  /// What the call screen shows, for a recording with video (#2250): its layout and the label of a
  /// tile left out, drawn by the page.
  pub fn set_recording_view(&self, layout: CallLayout, maybe_label: Option<&RecordingLabel>) {
    self.recording_video.set_view(layout, maybe_label);
  }

  /// Starts a recording that waits for consent without those who haven't answered (#2115): they
  /// stay out of it until they allow it.
  pub async fn start_recording_now(&self) {
    self.control(Control::StartRecordingNow).await;
  }

  /// Answers `recorder`'s recordings of this call that ask for consent (#2115).
  pub async fn answer_recording(&self, recorder: UserId, is_allowed: bool) {
    self
      .control(Control::AnswerRecording { recorder, is_allowed })
      .await;
  }

  /// Stops the recording; its take waits for the user to post or delete it. Fails when writing
  /// the file failed (the error is `ActionFailure` wire text).
  pub async fn stop_recording(&self) -> Result<(), String> {
    self.control(Control::Recording(None)).await;
    self.recording_video.stop();
    let finished = recording::finish(&self.state).await;
    self.changed();
    finished
  }

  /// Turns live captions on this device on (downloading the speech model first where it is
  /// missing; the UI asked the user) or off, or changes their language (#215, e2ee.md §8.6).
  /// Nobody else in the call is told: nothing leaves the device. The error is `ActionFailure` wire
  /// text.
  pub async fn set_captions(&self, is_on: bool, language: CaptionLanguage) -> Result<(), String> {
    let generation = {
      let mut state = lock(&self.state);
      state.caption_generation += 1;
      state.caption_generation
    };
    if !is_on {
      self.control(Control::Captions(None)).await;
      self.clear_captions();
      return Ok(());
    }
    if self.media.lock().await.is_none() {
      return Err(ActionFailure::other("no call to caption").to_wire());
    }
    {
      let mut state = lock(&self.state);
      let Some(active) = state.view.maybe_active.as_mut() else {
        return Err(ActionFailure::other("no call to caption").to_wire());
      };
      // The sentences count from one again in the new session: earlier lines go.
      active.maybe_captions = Some(CallCaptions {
        language,
        lines: Vec::new(),
        is_starting: true,
      });
    }
    self.changed();
    let started = match self.captions.ensure(&self.state, &*self.notify).await {
      Ok(()) => self.captions.start(language).await,
      Err(failure) => Err(failure),
    };
    // Turned off, changed again or the call ended meanwhile: this start is moot (dropping the
    // session stops its worker).
    if lock(&self.state).caption_generation != generation {
      return Ok(());
    }
    let session = match started {
      Ok(session) => session,
      Err(failure) => {
        self.clear_captions();
        return Err(failure);
      },
    };
    self.control(Control::Captions(Some(session))).await;
    if let Some(captions) = lock(&self.state)
      .view
      .maybe_active
      .as_mut()
      .and_then(|active| active.maybe_captions.as_mut())
    {
      captions.is_starting = false;
    }
    self.changed();
    Ok(())
  }

  /// Deletes the downloaded speech model (#215); captions that run go off.
  pub async fn delete_caption_model(&self) -> Result<(), String> {
    self.set_captions(false, CaptionLanguage::Auto).await?;
    self.captions.delete().await?;
    let mut state = lock(&self.state);
    if state.maybe_captions_model != Some(CaptionModelState::Unsupported) {
      state.maybe_captions_model = Some(CaptionModelState::Missing {
        size_bytes: teamcraft_media::caption_model::CAPTION_MODEL.size_bytes,
      });
    }
    drop(state);
    self.changed();
    Ok(())
  }

  fn clear_captions(&self) {
    if let Some(active) = lock(&self.state).view.maybe_active.as_mut() {
      active.maybe_captions = None;
    }
    self.changed();
  }

  /// Deletes the take the user didn't want.
  pub fn discard_recording(&self) {
    self.recording_folder.discard(&self.state);
    self.changed();
  }

  /// Offers what the app's last run left (#2116): a crash, a kill or a quit before posting.
  pub async fn recover_recordings(&self) {
    if self.recording_folder.recover(&self.state).await {
      self.changed();
    }
  }

  /// Saves an unencrypted copy of the take to `target`, which the user picked (#2116); the take
  /// stays offered.
  pub async fn save_recording(&self, target: PathBuf) -> Result<(), String> {
    let saved = recording::save(&self.state, target).await;
    self.changed();
    saved
  }

  /// Decrypts the take into the core's upload `staging` folder; returns the path to post.
  pub async fn stage_recording(&self, staging: &std::path::Path) -> Result<PathBuf, String> {
    let path = recording::stage(&self.state, staging).await?;
    self.changed();
    Ok(path)
  }

  /// Sign-out: a running recording is cancelled and every take deleted.
  pub async fn sign_out_recordings(&self) {
    self.control(Control::Recording(None)).await;
    self.recording_folder.sign_out(&self.state).await;
    self.changed();
  }

  /// Takes the call over from the account's other devices (#505).
  pub async fn move_here(&self) {
    self.control(Control::MoveHere).await;
  }

  /// Shows a reaction to everybody else in the call (#2324).
  pub async fn send_reaction(&self, reaction: CallReaction) {
    self.control(Control::Reaction(reaction)).await;
  }

  /// Raises or lowers the hand for everybody else in the call (#2324).
  pub async fn set_hand_raised(&self, is_raised: bool) {
    self.control(Control::Hand(is_raised)).await;
    // A reloaded page shows the hand as the call has it.
    if let Some(active) = lock(&self.state).view.maybe_active.as_mut() {
      active.is_hand_raised = is_raised;
    }
    self.changed();
  }

  /// The network changed or the computer woke up (the same signal the gateway reconnects on): a
  /// running call checks that its connection followed, and rejoins otherwise.
  pub fn network_changed(self: &Arc<Self>) {
    let host = Arc::clone(self);
    tauri::async_runtime::spawn(async move { host.control(Control::NetworkChanged).await });
  }

  /// Remembers the ringback tone setting for later calls and applies it to the running one.
  pub async fn set_ringback(&self, tone: RingbackTone) {
    lock(&self.state).ringback = tone;
    if let Some(change) = self.ringback_change() {
      self.control(Control::Ringback(change.maybe_volume_percent)).await;
    }
  }

  /// Remembers the status sounds setting for later calls and applies it to the running one.
  pub async fn set_status_sounds(&self, sounds: CallStatusSounds) {
    lock(&self.state).status_sounds = sounds;
    self.control(Control::StatusSounds(sounds)).await;
  }

  /// Remembers the presence sounds setting for later calls and applies it to the running one
  /// (#2493).
  pub async fn set_presence_sounds(&self, sounds: CallPresenceSounds) {
    lock(&self.state).presence_sounds = sounds;
    self.control(Control::PresenceSounds(sounds)).await;
  }

  /// Somebody new waits in the lobby of a meeting this user hosts: the running call plays the
  /// lobby sound, if the setting lets it (#2493).
  pub async fn lobby_waiting(&self) {
    self.control(Control::LobbyWaiting).await;
  }

  /// Remembers "Connect directly in calls" for later calls and applies it to the running one (#127).
  pub async fn set_direct_connections(&self, is_allowed: bool) {
    lock(&self.state).is_direct_refused = !is_allowed;
    self.control(Control::DirectConnections(is_allowed)).await;
  }

  /// Remembers the camera's quality setting (#967); a running camera, or the pre-join check's,
  /// opens again at the new size.
  pub async fn set_camera_quality(&self, quality: VideoQuality) -> Result<(), String> {
    let previous = std::mem::replace(&mut lock(&self.state).camera_quality, quality);
    if previous.max_lines() == quality.max_lines() {
      return Ok(());
    }
    if self.is_camera_on() {
      self.set_camera(true).await?;
    }
    self.restart_preview_camera().await
  }

  /// The webview shows a watched track `width` x `height` device pixels large: while the viewer
  /// leaves the quality to the call, it receives the smallest layer that covers that (#967).
  pub async fn size_video(&self, stream_id: MediaStreamId, width: u32, height: u32) {
    let side = |pixels: u32| u16::try_from(pixels).unwrap_or(u16::MAX);
    let shown = VideoResolution {
      width: side(width),
      height: side(height),
    };
    self.control(Control::VideoShown { stream_id, shown }).await;
  }

  /// The viewer picked how sharp a watched track comes (#967).
  pub async fn set_video_quality(&self, stream_id: MediaStreamId, quality: VideoQuality) {
    self
      .control(Control::VideoQuality {
        stream_id,
        maybe_max_lines: quality.max_lines(),
      })
      .await;
  }

  /// Remembers the microphone for the next call and switches the running one; `None` follows
  /// the system default.
  pub async fn select_microphone(&self, maybe_device: Option<String>) -> Result<(), String> {
    lock(&self.state).microphone = device_choice(maybe_device);
    self.switch_audio().await?;
    self.restart_preview_microphone().await
  }

  pub async fn select_speakers(&self, maybe_device: Option<String>) -> Result<(), String> {
    lock(&self.state).speakers = device_choice(maybe_device);
    self.switch_audio().await
  }

  async fn switch_audio(&self) -> Result<(), String> {
    let (source, sink) = {
      let state = lock(&self.state);
      (
        AudioSource::Microphone(state.microphone.clone()),
        AudioSink::Speakers(state.speakers.clone()),
      )
    };
    let media = self.media.lock().await;
    let Some(call) = media.as_ref() else {
      return Ok(());
    };
    let (done, done_rx) = oneshot::channel();
    if call.controls.send(Control::Audio { source, sink, done }).is_err() {
      return Ok(());
    }
    // No answer means the call ended meanwhile; the choice still applies to the next one.
    done_rx.await.unwrap_or(Ok(()))
  }

  /// Starts (opening the camera; the portal may ask the user) or stops the camera.
  pub async fn set_camera(&self, is_on: bool) -> Result<(), String> {
    if !is_on {
      self.control(Control::StopVideo(VideoTrackKind::Camera)).await;
      self.recording_video.forget_own(OwnSource::Camera);
      self.update_active(|active| active.is_camera_on = false);
      let mut state = lock(&self.state);
      state.maybe_effect_handle = None;
      state.maybe_camera_in_use = None;
      return Ok(());
    }
    self.ensure_video_codec().await?;
    let OpenedCamera {
      capture,
      report,
      maybe_filter,
      maybe_handle,
    } = self.open_camera().await?;
    let limit = self.camera_limit();
    let config = VideoSendConfig {
      // Planned for what the camera delivers (#967): 1080p where it can, else less.
      maybe_layer_plan: Some(Box::new(move |source| video::camera_layers(source, limit))),
      kind: VideoTrackKind::Camera,
      layers: video::camera_layers(capture.format().resolution, limit),
      capture,
      encoders: preferred_encoders(),
      maybe_filter: Some(self.self_view.filter(maybe_filter)),
      maybe_picture_tap: None,
      maybe_idle_refresh: None,
      maybe_screen_profile: None,
    };
    // Answers once the capture runs; the media task turns the camera on in the call state, and
    // off again (with an error for the user) if no picture comes.
    self.start_video(config).await?;
    if self.is_camera_on() {
      lock(&self.state).maybe_effect_handle = maybe_handle;
    }
    self.note_camera_in_use(&report);
    self.changed();
    Ok(())
  }

  /// The background behind the camera, as last applied under the organization's rule.
  pub fn background(&self) -> UiBackgroundEffect {
    lock(&self.state).background
  }

  /// Remembers the camera and restarts a running one (or the pre-join check's) with it. The same
  /// choice again, or the camera that already delivers (the default the UI names, a camera that
  /// stood in), restarts nothing.
  pub async fn select_camera(&self, maybe_device: Option<String>) -> Result<(), String> {
    let maybe_device = maybe_device.filter(|id| !id.is_empty());
    let previous = {
      let mut state = lock(&self.state);
      if state.maybe_camera == maybe_device {
        return Ok(());
      }
      let is_in_use = maybe_device.is_some() && state.maybe_camera_in_use == maybe_device;
      let previous = (
        std::mem::replace(&mut state.maybe_camera, maybe_device),
        state.maybe_camera_in_use.clone(),
      );
      if is_in_use {
        return Ok(());
      }
      previous
    };
    if self.is_camera_on()
      && let Err(error) = self.set_camera(true).await
    {
      // The call keeps the running camera when the new one doesn't start (issue #920): the
      // choice shows the camera that still sends, and the error says why the switch failed.
      if self.is_camera_on() {
        let mut state = lock(&self.state);
        (state.maybe_camera, state.maybe_camera_in_use) = previous;
      }
      return Err(error);
    }
    self.restart_preview_camera().await
  }

  /// `maybe_custom`: the decoded picture for [`UiBackgroundEffect::Custom`] or
  /// [`UiBackgroundEffect::Org`] ([`video::decode_background`]). `effect` already follows the
  /// workspace rule ([`teamcraft_client_api::calls::OrgBackgrounds::effective`]); `is_required`
  /// makes the camera refuse to send without an organization background.
  pub fn set_background_effect(
    &self,
    effect: UiBackgroundEffect,
    maybe_custom: Option<Arc<BackgroundImage>>,
    is_required: bool,
  ) {
    let (maybe_handle, maybe_preview_handle) = {
      let mut state = lock(&self.state);
      state.background = effect;
      state.is_background_required = is_required;
      state.maybe_custom_background = maybe_custom.clone();
      (
        state.maybe_effect_handle.clone(),
        state.maybe_preview_effect.clone(),
      )
    };
    match maybe_handle {
      Some(handle) => handle.set(video::media_effect(effect, maybe_custom.as_ref())),
      None if effect != UiBackgroundEffect::None && self.is_camera_on() => {
        tracing::warn!("background effects are unavailable (no segmentation model or GPU)");
      },
      None => {},
    }
    // The pre-join check shows the choice at once, as the call will send it.
    if let Some(handle) = maybe_preview_handle {
      handle.set(video::media_effect(effect, maybe_custom.as_ref()));
    }
    self.update_active(|active| active.background = effect);
  }

  /// The organization requires a background but its picture can't be used: switches to strong
  /// blur, which still hides the room, and turns the camera off where there are no effects to
  /// apply it. The camera can't be turned on again until an organization picture loads.
  pub async fn fail_closed_background(&self) {
    tracing::warn!("required organization background unavailable; hiding the camera image");
    self.set_background_effect(UiBackgroundEffect::BlurStrong, None, true);
    let has_effects = lock(&self.state).maybe_effect_handle.is_some();
    if self.is_camera_on() && !has_effects {
      // Stopping only fails if the call is gone, and then nothing is sent anyway.
      let _ = self.set_camera(false).await;
    }
  }

  /// Shows the system's screen/window picker and shares the choice as its own stream, with the
  /// computer's sound when `has_sound`. Sound that can't be captured here doesn't stop the share;
  /// the call state says so.
  pub async fn start_screen_share(&self, has_sound: bool, profile: ScreenProfile) -> Result<(), String> {
    self.ensure_video_codec().await?;
    let Some(wait) = self.screen_picker.open() else {
      tracing::info!("a screen picker is open already");
      return Ok(());
    };
    let maybe_token = lock(&self.state).maybe_screen_token.clone();
    let picking = tokio::task::spawn_blocking({
      let profile = profile.clone();
      move || video::open_screen(maybe_token.as_deref(), &profile, has_sound)
    });
    let opened = tokio::select! {
      opened = picking => opened.map_err(|error| error.to_string())?,
      () = wait.cancelled.notified() => {
        // The picker's thread ends with the user's answer, which nobody takes any more.
        tracing::info!("screen share stopped while its picker was open");
        video::close_screen_picker();
        return Ok(());
      },
    };
    drop(wait);
    let video::OpenedScreen {
      capture,
      maybe_token: maybe_new_token,
      maybe_sound,
    } = match opened {
      Ok(opened) => opened,
      // Closing the picker is a choice, not a failure: nothing is shared, nothing to report.
      Err(CaptureError::Cancelled(_)) => {
        tracing::info!("screen picker closed without a choice");
        return Ok(());
      },
      Err(error) => {
        tracing::warn!(%error, "screen share not started");
        return Err(video::screen_failure_wire(&error));
      },
    };
    let config = VideoSendConfig {
      maybe_layer_plan: None,
      kind: VideoTrackKind::Screen,
      layers: video::screen_layers(capture.format(), &profile),
      capture,
      encoders: preferred_encoders(),
      maybe_filter: None,
      maybe_picture_tap: Some(self.screen_view.picture_tap()),
      maybe_idle_refresh: VideoSendConfig::default_idle_refresh(&VideoTrackKind::Screen),
      // The share policy's ladder for the encoders' load and the uplink, like the browser's
      // (#1777); rates change in place (#1781).
      maybe_screen_profile: Some(profile),
    };
    self.start_video(config).await?;
    if maybe_new_token.is_some() {
      lock(&self.state).maybe_screen_token = maybe_new_token;
    }
    self.changed();
    let is_sharing = lock(&self.state)
      .view
      .maybe_active
      .as_ref()
      .is_some_and(|active| active.is_sharing_screen);
    // The share may already have ended (no picture): its sound stays off then.
    let screen_sound = match maybe_sound {
      Some(sound) if is_sharing => self.start_screen_audio(sound).await,
      _ => ScreenShareSound::Off,
    };
    // A share that ended meanwhile keeps its sound shown as off.
    self.update_active(|active| {
      if active.is_sharing_screen {
        active.screen_sound = screen_sound;
      }
    });
    Ok(())
  }

  pub async fn stop_screen_share(&self) {
    self.screen_picker.cancel();
    self.control(Control::StopScreenAudio).await;
    self.control(Control::StopVideo(VideoTrackKind::Screen)).await;
    self.recording_video.forget_own(OwnSource::Screen);
    self.update_active(|active| {
      active.is_sharing_screen = false;
      active.screen_sound = ScreenShareSound::Off;
    });
  }

  /// Starts sending the share's sound.
  async fn start_screen_audio(&self, sound: Box<dyn SystemAudioCapture>) -> ScreenShareSound {
    let (done, done_rx) = oneshot::channel();
    {
      let media = self.media.lock().await;
      let Some(call) = media.as_ref() else {
        return ScreenShareSound::Off;
      };
      if call
        .controls
        .send(Control::StartScreenAudio(sound, done))
        .is_err()
      {
        return ScreenShareSound::Off;
      }
    }
    match done_rx.await {
      Ok(Ok(())) => ScreenShareSound::Shared,
      Ok(Err(error)) => {
        tracing::warn!(%error, "the computer's sound can't be shared");
        ScreenShareSound::Unavailable
      },
      // The call ended meanwhile.
      Err(_) => ScreenShareSound::Off,
    }
  }

  /// The box the camera is sent within, by the user's quality setting (#967).
  fn camera_limit(&self) -> VideoResolution {
    camera_limit(lock(&self.state).camera_quality.max_lines())
  }

  /// Opens the chosen camera with the background effects in front of it, as the call sends it
  /// and the pre-join check shows it (blocking work on a blocking thread; the portal may ask).
  async fn open_camera(&self) -> Result<OpenedCamera, String> {
    // Which camera delivers is known again once this one started.
    lock(&self.state).maybe_camera_in_use = None;
    let is_required = lock(&self.state).is_background_required;
    if is_required && !matches!(lock(&self.state).background, UiBackgroundEffect::Org(_)) {
      return Err("the organization requires one of its backgrounds for the camera".into());
    }
    let (maybe_camera, background, maybe_custom) = {
      let state = lock(&self.state);
      (
        state.maybe_camera.clone(),
        state.background,
        state.maybe_custom_background.clone(),
      )
    };
    let maybe_model = self.maybe_segmentation_model.clone();
    let limit = self.camera_limit();
    let ((capture, report), maybe_effects) = tokio::task::spawn_blocking(move || {
      let opened = video::open_camera(maybe_camera.as_deref(), limit)?;
      Ok::<_, String>((
        opened,
        video::effects_filter(background, maybe_custom.as_ref(), maybe_model.as_deref()),
      ))
    })
    .await
    .map_err(|error| error.to_string())??;
    let (maybe_filter, maybe_handle) = match maybe_effects {
      Some((filter, handle)) => (Some(filter), Some(handle)),
      // Showing or sending the room behind the person would break the organization's rule.
      None if is_required => {
        return Err(
          "the organization requires a background, but background effects aren't available on this device"
            .into(),
        );
      },
      None => (None, None),
    };
    Ok(OpenedCamera {
      capture,
      report,
      maybe_filter,
      maybe_handle,
    })
  }

  /// Opens the camera for the pre-join check: effects, then the self view; nothing is encoded.
  async fn start_preview_camera(&self, preview: &mut Preview) -> Result<(), String> {
    self.set_preview_camera(PreviewCamera::Starting);
    let opened = match self.open_camera().await {
      Ok(opened) => opened,
      Err(error) => {
        self.set_preview_camera(preview_failed(&error));
        return Err(error);
      },
    };
    let filter = self.self_view.filter(opened.maybe_filter);
    let (state, notify) = (Arc::clone(&self.state), Arc::clone(&self.notify));
    let on_state = move |camera| {
      lock(&state).preview_camera = camera;
      notify();
    };
    let report = opened.report.clone();
    let started = tokio::task::spawn_blocking(move || CameraCheck::start(opened.capture, filter, on_state))
      .await
      .map_err(|error| error.to_string())?;
    match started {
      Ok(check) => {
        preview.maybe_camera = Some(check);
        lock(&self.state).maybe_preview_effect = opened.maybe_handle;
        self.note_camera_in_use(&report);
        self.changed();
        Ok(())
      },
      // Already the UI's wire text.
      Err(error) => {
        self.set_preview_camera(preview_failed(&error));
        Err(error)
      },
    }
  }

  /// Ends the check's camera and waits until it is released: a join may open it next.
  async fn stop_preview_camera(&self, preview: &mut Preview) {
    preview.stop_camera().await;
    {
      let mut state = lock(&self.state);
      state.maybe_preview_effect = None;
      state.maybe_camera_in_use = None;
    }
    self.set_preview_camera(PreviewCamera::Off);
  }

  /// Notes which camera delivers. One that stood in for the chosen camera (#819) becomes the
  /// choice for the rest of the session, so turning the camera off and on doesn't ask the iPhone
  /// again; the UI learns about the switch from the snapshot.
  fn note_camera_in_use(&self, report: &CameraReport) {
    let Some(used) = report.get() else {
      return;
    };
    let mut state = lock(&self.state);
    state.maybe_camera_in_use = Some(used.camera.id.clone());
    state.maybe_camera_fallback = None;
    if let Some(failed) = used.maybe_replaced {
      state.maybe_camera = Some(used.camera.id.clone());
      state.maybe_camera_fallback = Some(CameraFallback {
        used: camera_device(&used.camera),
        failed: camera_device(&failed),
      });
    }
  }

  async fn start_preview_microphone(&self, preview: &mut Preview) -> Result<(), String> {
    let (choice, levels) = (lock(&self.state).microphone.clone(), self.levels.clone());
    let check = tokio::task::spawn_blocking(move || MicrophoneCheck::start(choice, levels))
      .await
      .map_err(|error| error.to_string())??;
    preview.maybe_microphone = Some(check);
    Ok(())
  }

  /// Another camera was chosen: a running check shows it instead.
  async fn restart_preview_camera(&self) -> Result<(), String> {
    let media = self.media.lock().await;
    let mut preview = self.preview.lock().await;
    if media.is_some() || !preview.wanted.is_camera_on {
      return Ok(());
    }
    self.stop_preview_camera(&mut preview).await;
    self.start_preview_camera(&mut preview).await
  }

  /// Another microphone was chosen: a running check measures it instead.
  async fn restart_preview_microphone(&self) -> Result<(), String> {
    let media = self.media.lock().await;
    let mut preview = self.preview.lock().await;
    if media.is_some() || !preview.wanted.is_mic_on {
      return Ok(());
    }
    preview.stop_microphone().await;
    self.start_preview_microphone(&mut preview).await
  }

  /// Ends the pre-join check and waits until the camera and microphone are released.
  async fn end_preview(&self) {
    let mut preview = self.preview.lock().await;
    preview.wanted = CallPreview::default();
    self.stop_preview_camera(&mut preview).await;
    preview.stop_microphone().await;
  }

  fn set_preview_camera(&self, camera: PreviewCamera) {
    lock(&self.state).preview_camera = camera;
    self.changed();
  }

  async fn start_video(&self, config: VideoSendConfig) -> Result<(), String> {
    let (done, done_rx) = oneshot::channel();
    {
      let media = self.media.lock().await;
      let call = media.as_ref().ok_or("not in a call")?;
      call
        .controls
        .send(Control::StartVideo(config, done))
        .map_err(|_| "the call ended".to_owned())?;
    }
    done_rx.await.map_err(|_| "the call ended".to_owned())?
  }

  fn is_camera_on(&self) -> bool {
    lock(&self.state).view.is_camera_on()
  }

  fn update_active(&self, change: impl FnOnce(&mut ActiveCall)) {
    if let Some(active) = lock(&self.state).view.maybe_active.as_mut() {
      change(active);
    }
    self.changed();
  }

  async fn control(&self, control: Control) {
    if let Some(call) = self.media.lock().await.as_ref() {
      // A closed channel means the call just ended; nothing left to change.
      let _ = call.controls.send(control);
    }
  }

  /// Applies a call event; `true` when it ended the 1:1 call this device is in for both, which
  /// the caller then leaves.
  fn on_gateway_event(&self, event: GatewayEvent) -> bool {
    let (is_end_of_active, is_changed) = {
      let mut state = lock(&self.state);
      let is_end_of_active =
        CallSignal::from_gateway(&event).is_some_and(|signal| state.view.is_end_of_active(&signal));
      (is_end_of_active, state.view.apply_gateway_event(&event))
    };
    if is_changed {
      self.changed();
    }
    is_end_of_active
  }

  /// How the call that just ended for this device is left: the hang-up tone, or the declined or
  /// busy tone at the ringback's volume (#2500).
  fn farewell(&self) -> Farewell {
    let state = lock(&self.state);
    farewell_for(state.view.maybe_end_reason, state.ringback)
  }

  /// The ringback tone the running call should play now (#2492), when that changed since it was
  /// last sent: while it rings the other side with nobody else in it yet.
  fn ringback_change(&self) -> Option<RingbackChange> {
    let mut state = lock(&self.state);
    let wanted = state.ringback.volume_while(state.view.is_ringing_out());
    if state.sent_ringback == wanted {
      return None;
    }
    state.sent_ringback = wanted;
    Some(RingbackChange {
      maybe_volume_percent: wanted,
    })
  }

  fn changed(&self) {
    (self.notify)();
  }
}

impl OpenPicker {
  /// Marks a picker open until the wait is dropped; `None` while another one is open.
  fn open(&self) -> Option<PickerWait<'_>> {
    let mut maybe_open = lock(&self.0);
    if maybe_open.is_some() {
      return None;
    }
    let cancelled = Arc::new(tokio::sync::Notify::new());
    *maybe_open = Some(Arc::clone(&cancelled));
    Some(PickerWait {
      picker: self,
      cancelled,
    })
  }

  /// Ends the wait of the open picker, if there is one. A permit is kept: a wait that starts
  /// right after still ends.
  fn cancel(&self) {
    if let Some(cancelled) = lock(&self.0).take() {
      cancelled.notify_one();
    }
  }
}

impl Drop for PickerWait<'_> {
  fn drop(&mut self) {
    let mut maybe_open = lock(&self.picker.0);
    // Only this wait's own mark: a cancel took it already, and another may have opened since.
    if maybe_open
      .as_ref()
      .is_some_and(|open| Arc::ptr_eq(open, &self.cancelled))
    {
      *maybe_open = None;
    }
  }
}

impl MediaCall {
  async fn leave(self) {
    self.end(Control::Leave).await;
  }

  async fn hang_up(self) {
    self.end(Control::HangUp(Farewell::HangUp)).await;
  }

  async fn end(self, control: Control) {
    let _ = self.controls.send(control);
    if let Err(error) = self.task.await {
      tracing::warn!(%error, "call task failed");
    }
  }
}

impl CoreJoinTickets {
  pub fn new(runtime: Arc<CoreRuntime>, conversation: ConversationId) -> Self {
    Self {
      runtime,
      conversation,
    }
  }
}

impl JoinTicketSource for CoreJoinTickets {
  fn fetch(&self) -> TicketFuture {
    let (runtime, conversation) = (Arc::clone(&self.runtime), self.conversation);
    Box::pin(async move {
      let join = runtime
        .call_join_token(conversation)
        .await
        .map_err(|reason| JoinTicketError { reason })?;
      // With this token's certificate hashes: a restarted SFU may have a new self-signed one.
      Ok(JoinTicket::from(join))
    })
  }
}

impl TrustSource for CoreTrust {
  fn fetch(&self) -> TrustFuture {
    let (runtime, conversation) = (Arc::clone(&self.runtime), self.conversation);
    let signer = Arc::clone(&self.signer);
    Box::pin(async move {
      let refreshed = runtime.call_devices(conversation).await?;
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

/// Owns the call: applies controls and turns engine events into the UI's view of the call.
/// What the media task shares with the host.
struct MediaShared {
  own_device: DeviceId,
  state: Arc<Mutex<CallState>>,
  notify: Arc<dyn Fn() + Send + Sync>,
  report_failure: FailureReporter,
  video_sinks: VideoSinks,
  /// Tells the call how the watched tracks' decoders keep up (#1775).
  decode_reporter: DecodeReporter,
  /// Where the call's microphone level goes while the device menu watches it (#986).
  levels: LevelWatch,
  /// A recording with video gets the watched tracks' frames too (#2250).
  recording_video: RecordingVideoTap,
}

async fn run_media(
  mut call: NativeCall,
  mut telemetry: CallTelemetry,
  mut controls: mpsc::UnboundedReceiver<Control>,
  shared: MediaShared,
) {
  let mut roster = CallRoster::new(shared.own_device);
  roster.set_video_decoders(call.video_decoders().to_vec());
  let mut video_starts = VideoStarts::default();
  let MediaShared {
    state,
    notify,
    report_failure,
    ..
  } = &shared;
  let (failed, mut failed_rx) = mpsc::unbounded_channel::<VideoStartFailure>();
  let (black, mut black_rx) = mpsc::unbounded_channel::<VideoBlack>();
  let device_watch = tokio::spawn(watch_audio_devices(Arc::clone(state), Arc::clone(notify)));
  let microphone_level = call.microphone_level();
  let mut level_tick = tokio::time::interval(CALL_LEVEL_INTERVAL);
  level_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  // The call's telemetry samples the video stats (docs/crash-reports.md, "Call problems").
  let mut sample_tick = tokio::time::interval(STATS_SAMPLE_INTERVAL);
  sample_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  let mut maybe_farewell = None;
  // Live captions while they are on (#215); dropping the session stops its worker.
  let mut maybe_captions: Option<CaptionSession> = None;
  loop {
    tokio::select! {
      maybe_update = next_caption(&mut maybe_captions) => {
        on_caption(maybe_update, &mut maybe_captions, &call, &roster, &shared);
      },
      _ = level_tick.tick() => {
        shared.levels.publish(microphone_level.get());
        // At its maximum (or after a failed write) the call stopped handing the recording audio
        // and told the others.
        if lock(state).recordings.is_ended() {
          if let Err(failure) = recording::finish(state).await {
            report_failure(failure);
          }
          notify();
        }
      },
      _ = sample_tick.tick() => {
        if let Some(report) = call.video_stats().await {
          telemetry.observe_stats(&report, telemetry_now_ms());
          add_call_reports(&mut telemetry, &shared);
        }
      },
      maybe_control = controls.recv() => match maybe_control {
        Some(Control::Mute(is_muted)) => call.set_muted(is_muted),
        Some(Control::Deafen(is_deafened)) => call.set_deafened(is_deafened),
        Some(Control::MoveHere) => call.move_here(),
        Some(Control::Reaction(reaction)) => call.send_reaction(reaction),
        Some(Control::Hand(is_raised)) => call.set_hand_raised(is_raised),
        Some(Control::Audio { source, sink, done }) => {
          let result = call.set_audio(source, sink).await.map_err(|error| call_failure_wire(&error));
          let _ = done.send(result);
        },
        Some(Control::StartVideo(config, done)) => {
          let kind = config.kind.clone();
          let started = call.start_video_checked(config).await;
          // What the call said before its answer comes first: the end of a track it replaced
          // must not end its successor.
          while let Some(event) = call.try_next_event() {
            on_event(event, &mut roster, &mut video_starts, &mut telemetry, &shared);
          }
          let result = match started {
            Ok(mut first_picture) => {
              // The answer doesn't wait for the first picture (up to seconds): other call actions
              // queue behind this one. The check reports later (`failed_rx`), and so does a track
              // that then shows nothing but black (`black_rx`, issue #683).
              let start = video_starts.started(&kind);
              set_video_flag(state, &kind, true);
              let (failed, black) = (failed.clone(), black.clone());
              let maybe_black_pictures = first_picture.take_black_pictures();
              tokio::spawn(async move {
                if let Err(error) = first_picture.wait().await {
                  // The call ended meanwhile: nobody to tell.
                  let _ = failed.send(VideoStartFailure { start, error });
                  return;
                }
                let Some(black_pictures) = maybe_black_pictures else {
                  return;
                };
                if let Some(report) = black_pictures.wait().await {
                  let _ = black.send(VideoBlack { start, report });
                }
              });
              Ok(())
            },
            Err(error) => {
              tracing::warn!(%error, ?kind, "own video not started");
              Err(video::start_failure_wire(&kind, &error))
            },
          };
          // The caller may have given up waiting.
          let _ = done.send(result);
        },
        Some(Control::StopVideo(kind)) => {
          video_starts.stopped(&kind);
          call.stop_video(kind);
        },
        Some(Control::StartScreenAudio(capture, done)) => {
          // The share may have ended between its start and this (no picture came): its sound
          // must not go out on its own.
          let result = if video_starts.is_running(&VideoTrackKind::Screen) {
            call.start_screen_audio(capture).await.map_err(|error| error.to_string())
          } else {
            tracing::info!("screen share ended before its sound started; the sound stays off");
            Err("no screen is shared".to_owned())
          };
          let _ = done.send(result);
        },
        Some(Control::StopScreenAudio) => call.stop_screen_audio(),
        Some(Control::Subscribe { stream_id, maybe_max_layer }) => call.subscribe_video(stream_id, maybe_max_layer),
        Some(Control::VideoShown { stream_id, shown }) => call.set_video_shown(stream_id, shown),
        Some(Control::VideoQuality { stream_id, maybe_max_lines }) => {
          call.set_video_quality(stream_id, maybe_max_lines);
        },
        Some(Control::RequestKeyframe(stream_id)) => call.request_keyframe(stream_id),
        // The asker may have given up waiting.
        Some(Control::VideoStats(done)) => drop(done.send(call.video_stats().await)),
        Some(Control::StatusSounds(sounds)) => call.set_status_cues(status_cues(sounds)),
        Some(Control::PresenceSounds(sounds)) => call.set_presence_cues(presence_cues(sounds)),
        Some(Control::LobbyWaiting) => call.lobby_waiting(),
        Some(Control::Ringback(maybe_volume_percent)) => call.set_ringback(maybe_volume_percent),
        Some(Control::DirectConnections(is_allowed)) => call.set_direct_connections(is_allowed),
        Some(Control::NetworkChanged) => call.network_changed(),
        Some(Control::Recording(maybe_recording)) => call.set_recording(maybe_recording),
        Some(Control::StartRecordingNow) => call.start_recording_now(),
        Some(Control::AnswerRecording { recorder, is_allowed }) => call.answer_recording(recorder, is_allowed),
        Some(Control::Captions(maybe_start)) => {
          let maybe_tap = maybe_start.map(|(session, tap)| {
            maybe_captions = Some(session);
            tap
          });
          if maybe_tap.is_none() {
            maybe_captions = None;
          }
          call.set_captions(maybe_tap);
        },
        Some(Control::HangUp(farewell)) => {
          maybe_farewell = Some(farewell);
          break;
        },
        Some(Control::Leave) | None => break,
      },
      Some(failure) = failed_rx.recv() => {
        // A track stopped or replaced since ends without a picture too; that's no failure.
        if !video_starts.is_current(&failure.start) {
          continue;
        }
        let kind = failure.start.kind.clone();
        tracing::warn!(error = %failure.error, ?kind, "own video sends no picture; turning it off");
        video_starts.stopped(&kind);
        call.stop_video(kind.clone());
        if kind == VideoTrackKind::Screen {
          call.stop_screen_audio();
        }
        set_video_flag(state, &kind, false);
        report_failure(video::start_failure_wire(&kind, &NativeCallError::from(failure.error)));
        notify();
      },
      Some(black) = black_rx.recv() => {
        // The track goes on (black may be what is shared); the user hears why it may be black.
        if video_starts.is_current(&black.start) {
          let kind = &black.start.kind;
          tracing::warn!(?kind, frames = black.report.frames, "own video shows nothing but black");
          report_failure(video::black_pictures_wire(kind, black.report));
        }
      },
      maybe_event = call.next_event() => match maybe_event {
        Some(event) => on_event(event, &mut roster, &mut video_starts, &mut telemetry, &shared),
        // The call ended on its own (the SFU closed it or the network failed).
        None => break,
      },
    }
  }
  let left = match maybe_farewell {
    Some(farewell) => call.leave_with(farewell).await,
    None => call.leave().await,
  };
  if let Err(error) = &left {
    report_telemetry_failure(&mut telemetry, error);
  }
  telemetry.finish(telemetry_now_ms());
  add_call_reports(&mut telemetry, &shared);
  match left {
    Ok(stats) => tracing::info!(
      frames_sent = stats.frames_sent,
      frames_received = stats.frames_received,
      camera = ?stats.camera,
      screen = ?stats.screen,
      encryption = ?stats.encryption,
      "left the call"
    ),
    Err(NativeCallError::ConnectionLost) => {
      tracing::warn!("the connection to the call was lost");
      lock(state).view.maybe_end_reason = Some(CallEndReason::ConnectionLost);
    },
    Err(error) => tracing::warn!(%error, "call ended with an error"),
  }
  device_watch.abort();
  shared.levels.publish(0.0);
  // The recording ends with the call; its take stays for the user (e2ee.md §8.3).
  if let Err(failure) = recording::finish(state).await {
    report_failure(failure);
  }
  lock(state).view.end_active();
  lock(&shared.video_sinks).clear();
  notify();
}

/// One event of the call: video frames go to their sinks, the rest to the UI's view. An own track
/// that ended by itself was stopped by the call already; it no longer counts as running, and a
/// camera that went away mid-call tells the user why it is off (issue #920).
fn on_event(
  event: CallEngineEvent,
  roster: &mut CallRoster,
  video_starts: &mut VideoStarts,
  telemetry: &mut CallTelemetry,
  shared: &MediaShared,
) {
  // Frames are the media path's; the telemetry wants the call's events only.
  if !matches!(
    event,
    CallEngineEvent::AudioFrame { .. } | CallEngineEvent::VideoFrame(_)
  ) {
    telemetry.on_event(&event, telemetry_now_ms());
    add_call_reports(telemetry, shared);
  }
  match &event {
    CallEngineEvent::VideoFrame(frame) => {
      let maybe_sink = lock(&shared.video_sinks)
        .get(&frame.stream_id)
        .map(|watched| watched.sink.clone());
      if let Some(sink) = maybe_sink {
        // How late the frame reaches the decoder and how many wait there: the call steps the
        // received video down when this device falls behind (#1775).
        shared.decode_reporter.frame_decoding(frame, sink.queued());
        sink.deliver(frame);
        // A recording with video shows the tiles the page shows (#2250).
        if let Some(kind) = roster.video_kind(frame.stream_id) {
          shared.recording_video.received(frame, kind);
        }
      }
      return;
    },
    CallEngineEvent::ActiveSpeakers(devices) => {
      shared.recording_video.set_focus(devices.first().copied());
    },
    // Before its first picture: the start's own check says why (`failed_rx`).
    CallEngineEvent::OwnVideoEnded {
      end: OwnVideoEnd::BeforeFirstPicture,
      ..
    } => {},
    CallEngineEvent::OwnVideoEnded { kind, .. } if video_starts.is_running(kind) => {
      tracing::warn!(?kind, "own video ended by itself; turning it off");
      video_starts.stopped(kind);
      set_video_flag(&shared.state, kind, false);
      // A share ended from the system's indicator was the user's choice; a camera wasn't.
      if *kind == VideoTrackKind::Camera {
        (shared.report_failure)(video::camera_stopped_wire());
      }
    },
    _ => {},
  }
  if roster.apply(&mut lock(&shared.state).view, event) {
    (shared.notify)();
  }
}

/// The next update of the running captions; never, while they are off.
async fn next_caption(maybe_captions: &mut Option<CaptionSession>) -> Option<CaptionUpdate> {
  match maybe_captions {
    Some(session) => session.next_update().await,
    None => std::future::pending().await,
  }
}

/// A caption goes to the view under its speaker's name; captions that stopped by themselves (too
/// slow for the speech, a failed recognizer) go off, and the user hears why.
fn on_caption(
  maybe_update: Option<CaptionUpdate>,
  maybe_captions: &mut Option<CaptionSession>,
  call: &NativeCall,
  roster: &CallRoster,
  shared: &MediaShared,
) {
  if let Some(CaptionUpdate::Text {
    speaker,
    sentence,
    text,
    is_final,
  }) = maybe_update
  {
    let caption = CaptionText {
      speaker,
      sentence,
      text,
      is_final,
    };
    if roster.apply_caption(&mut lock(&shared.state).view, caption) {
      (shared.notify)();
    }
    return;
  }
  *maybe_captions = None;
  call.set_captions(None);
  if let Some(active) = lock(&shared.state).view.maybe_active.as_mut() {
    active.maybe_captions = None;
  }
  if let Some(failure) = maybe_update.as_ref().and_then(captions::stopped_failure) {
    (shared.report_failure)(failure);
  }
  (shared.notify)();
}

/// The telemetry's new problem reports go to the page with the next snapshot.
fn add_call_reports(telemetry: &mut CallTelemetry, shared: &MediaShared) {
  if lock(&shared.state)
    .view
    .add_call_reports(telemetry.take_reports())
  {
    (shared.notify)();
  }
}

/// A join that failed or a call that ended with an error, for the telemetry: engine errors by
/// their kind, the others by their variant (never their text). A microphone that can't be opened
/// is the device's, not worth a report.
fn report_telemetry_failure(telemetry: &mut CallTelemetry, error: &NativeCallError) {
  let code = match error {
    NativeCallError::Engine(engine) => {
      telemetry.engine_failed(engine, telemetry_now_ms());
      return;
    },
    NativeCallError::Device(_) => return,
    NativeCallError::Connect(_) => "connect",
    NativeCallError::Signaling(_) => "signaling",
    NativeCallError::Audio(_) => "audio_pipeline",
    NativeCallError::Capture(_) => "capture",
    NativeCallError::VideoStart(_) => "video_start",
    NativeCallError::SystemAudio(_) => "system_audio",
    NativeCallError::Ticket(_) => "join_ticket",
    NativeCallError::ConnectionLost => "connection_lost",
    NativeCallError::TaskEnded => "task_ended",
  };
  telemetry.call_failed(code, telemetry_now_ms());
}

/// The telemetry's clock: milliseconds since its first use, never backwards.
fn telemetry_now_ms() -> u64 {
  static ORIGIN: OnceLock<Instant> = OnceLock::new();
  u64::try_from(ORIGIN.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn unix_ms() -> i64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

/// A random name for the call's reports: the standard library's randomly seeded hasher (the OS's
/// random source) over the time. No secret, it only groups one call's reports.
fn random_call_ref() -> CallRef {
  use std::hash::BuildHasher;
  let seed = std::collections::hash_map::RandomState::new().hash_one(unix_ms());
  CallRef::from_random_bytes(seed.to_le_bytes())
}

/// Which start of each own track kind is the current one, so that the first-picture check of a
/// track stopped or replaced meanwhile doesn't turn its successor off.
#[derive(Debug, Default)]
struct VideoStarts {
  next: u64,
  current: HashMap<VideoTrackKind, u64>,
}

/// One start of an own track.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VideoStart {
  kind: VideoTrackKind,
  number: u64,
}

/// A started track whose first picture never came.
struct VideoStartFailure {
  start: VideoStart,
  error: VideoStartError,
}

/// A running track that showed nothing but black for a while.
struct VideoBlack {
  start: VideoStart,
  report: BlackReport,
}

impl VideoStarts {
  fn started(&mut self, kind: &VideoTrackKind) -> VideoStart {
    self.next += 1;
    self.current.insert(kind.clone(), self.next);
    VideoStart {
      kind: kind.clone(),
      number: self.next,
    }
  }

  fn stopped(&mut self, kind: &VideoTrackKind) {
    self.current.remove(kind);
  }

  fn is_current(&self, start: &VideoStart) -> bool {
    self.current.get(&start.kind) == Some(&start.number)
  }

  /// Whether a track of `kind` was started and is neither stopped nor failed.
  fn is_running(&self, kind: &VideoTrackKind) -> bool {
    self.current.contains_key(kind)
  }
}

/// Sets whether the own camera or screen share is on, as the UI shows it.
fn set_video_flag(state: &Mutex<CallState>, kind: &VideoTrackKind, is_on: bool) {
  let mut state = lock(state);
  if *kind == VideoTrackKind::Camera && !is_on {
    state.maybe_effect_handle = None;
    state.maybe_camera_in_use = None;
  }
  if let Some(active) = state.view.maybe_active.as_mut() {
    match kind {
      VideoTrackKind::Camera => active.is_camera_on = is_on,
      VideoTrackKind::Screen => {
        active.is_sharing_screen = is_on;
        if !is_on {
          active.screen_sound = ScreenShareSound::Off;
        }
      },
      _ => {},
    }
  }
}

/// The native call for a prepared join: device-bound DAVE keys, and only the conversation's
/// verified devices as the trusted roster, refreshed from the core of `tickets` when a device
/// added during the call joins.
fn native_config(
  preparation: CallPreparation,
  microphone: AudioDeviceChoice,
  speakers: AudioDeviceChoice,
  page_decoders: &[VideoCodec],
  tickets: &CoreJoinTickets,
) -> Result<NativeCallConfig, String> {
  let engine = CallEngineConfig {
    user_id: preparation.user_id,
    device_id: preparation.device_id,
    capabilities: MediaCapabilities {
      audio_codecs: vec![AudioCodec::Opus],
      // The desktop's encoders are H.264 (VideoToolbox, VA-API, OpenH264); AV1 is decoded where its
      // page does (#565).
      video_encoders: vec![VideoCodec::H264],
      video_decoders: video::decodable_codecs(page_decoders),
      max_simulcast_layers: teamcraft_proto::MAX_SIMULCAST_LAYERS,
      max_frame_fragments: teamcraft_proto::MAX_VIDEO_FRAME_FRAGMENTS,
      video_features: Vec::new(),
      audio_features: Vec::new(),
    },
    bwe: BweConfig::default(),
  };
  let signer: Arc<dyn CallBindingSigner> = Arc::new(CoreSigner(preparation.signer));
  let authenticator = DeviceCallKeyAuthenticator::from_verified(Arc::clone(&signer), preparation.devices)
    .map_err(|error| error.to_string())?;
  let ticket = JoinTicket::from(preparation.join);
  let mut config = NativeCallConfig::device_bound(ticket.sfu_url, ticket.token, engine, authenticator);
  config.maybe_trust_source = Some(Arc::new(CoreTrust {
    runtime: Arc::clone(&tickets.runtime),
    conversation: tickets.conversation,
    signer,
  }));
  // A development SFU's certificate: announced by the server with each token (rejoins use the
  // fresh token's), and one pinned here for every connection.
  config.certificate_hashes = ticket.certificate_hashes;
  config.maybe_certificate_hash = certificate_hash_from_env()?;
  config.maybe_fallback_url = ticket.maybe_fallback_url;
  config.maybe_fallback_opener = Some(teamcraft_media::fallback_link::fallback_opener(
    |url, protocols, class| async move {
      let socket = teamcraft_core::api::open_call_socket(&url, &protocols, class)
        .await
        .map_err(|error| error.to_string())?;
      Ok(teamcraft_media::fallback_link::FallbackSocket::new(socket))
    },
  ));
  config.source = AudioSource::Microphone(microphone);
  config.sink = AudioSink::Speakers(speakers);
  config.maybe_processing = Some(AudioProcessingConfig::default());
  Ok(config)
}

fn certificate_hash_from_env() -> Result<Option<[u8; 32]>, String> {
  let Ok(value) = std::env::var(CERT_HASH_VARIABLE) else {
    return Ok(None);
  };
  certificate_hash_from_hex(&value)
    .map(Some)
    .ok_or_else(|| format!("{CERT_HASH_VARIABLE} needs 32 bytes as hex"))
}

/// Lists the microphones and speakers again whenever they may have changed while the call runs; a
/// change reaches the UI, which reacts to it (#986): a headset plugged in is offered or followed
/// as the system default, the device in use unplugged gives way to the default. PipeWire says
/// when (#1072); other backends are asked every [`AUDIO_DEVICE_POLL`].
async fn watch_audio_devices(state: Arc<Mutex<CallState>>, notify: Arc<dyn Fn() + Send + Sync>) {
  let mut changes = AudioDeviceChanges::new();
  loop {
    if !changes.next().await {
      return;
    }
    let listed = tokio::task::spawn_blocking(|| {
      Ok::<_, AudioDeviceError>((list_input_devices()?, list_output_devices()?))
    })
    .await;
    let (inputs, outputs) = match listed {
      Ok(Ok(lists)) => lists,
      Ok(Err(error)) => {
        tracing::debug!(%error, "could not list the audio devices");
        continue;
      },
      // The runtime is shutting down.
      Err(_) => return,
    };
    let is_changed = update_audio_devices(
      &mut lock(&state).devices,
      inputs.iter().map(media_device).collect(),
      outputs.iter().map(media_device).collect(),
    );
    if is_changed {
      notify();
    }
  }
}

/// When the audio devices may have changed: on the backend's word, or on a timer.
enum AudioDeviceChanges {
  Told(tokio::sync::watch::Receiver<u64>),
  Polled(tokio::time::Interval),
}

impl AudioDeviceChanges {
  fn new() -> Self {
    if let Some(mut changes) = device_changes() {
      // What is known now is what the join listed.
      changes.mark_unchanged();
      return Self::Told(changes);
    }
    let mut tick = tokio::time::interval(AUDIO_DEVICE_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick would be immediate: the lists of the join are fresh enough.
    tick.reset();
    Self::Polled(tick)
  }

  /// Waits for the next possible change; `false` once none can come.
  async fn next(&mut self) -> bool {
    match self {
      Self::Told(changes) => changes.changed().await.is_ok(),
      Self::Polled(tick) => {
        tick.tick().await;
        true
      },
    }
  }
}

/// Puts newly listed microphones and speakers into `devices`, keeping the cameras; whether
/// anything changed.
fn update_audio_devices(
  devices: &mut MediaDevices,
  microphones: Vec<MediaDevice>,
  speakers: Vec<MediaDevice>,
) -> bool {
  if devices.microphones == microphones && devices.speakers == speakers {
    return false;
  }
  let (camera_presence, audio_system) = (devices.camera_presence, devices.audio_system);
  *devices = MediaDevices {
    camera_presence,
    audio_system,
    ..MediaDevices::listed(std::mem::take(&mut devices.cameras), microphones, speakers)
  };
  true
}

/// A call that didn't start or switch devices, as the UI reads it.
fn call_failure_wire(error: &NativeCallError) -> String {
  match error {
    NativeCallError::Device(device) => preview::microphone_failure_wire(device),
    other => other.to_string(),
  }
}

fn audio_system() -> AudioSystem {
  match audio_backend() {
    AudioBackend::PipeWire => AudioSystem::PipeWire,
    AudioBackend::PulseAudio => AudioSystem::PulseAudio,
    AudioBackend::Alsa => AudioSystem::Alsa,
    AudioBackend::CoreAudio => AudioSystem::CoreAudio,
    AudioBackend::Wasapi => AudioSystem::Wasapi,
    AudioBackend::Other => AudioSystem::Unknown,
  }
}

fn media_device(info: &AudioDeviceInfo) -> MediaDevice {
  MediaDevice {
    id: info.id.to_string(),
    label: info.name.clone(),
  }
}

fn camera_device(camera: &CameraInfo) -> MediaDevice {
  MediaDevice {
    id: camera.id.clone(),
    label: camera.name.clone(),
  }
}

fn play_test_sound(choice: &AudioDeviceChoice) -> Result<(), ActionFailure> {
  let samples = ringtone::test_sound();
  let missing = |error: AudioDeviceError| {
    ActionFailure::new(FailureKind::Call(CallFailure::SpeakersMissing), error.to_string())
  };
  match ringtone::play_once(choice, &samples) {
    Ok(()) => Ok(()),
    Err(error) if *choice != AudioDeviceChoice::Default => {
      tracing::warn!(%error, "the chosen speakers can't be opened; testing the default");
      ringtone::play_once(&AudioDeviceChoice::Default, &samples).map_err(missing)?;
      Err(ActionFailure::new(
        FailureKind::Call(CallFailure::SpeakersUnavailable),
        error.to_string(),
      ))
    },
    Err(error) => Err(missing(error)),
  }
}

pub(crate) fn device_choice(maybe_id: Option<String>) -> AudioDeviceChoice {
  match maybe_id {
    Some(id) => AudioDeviceChoice::Device(AudioDeviceId::new(id)),
    None => AudioDeviceChoice::Default,
  }
}

fn lock<T>(state: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  // Poisoning only means a panic mid-update of plain view data; keep going with it.
  state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{CallEndCause, CallId, Id, Snowflake, UserId};

  use super::*;

  #[test]
  fn a_listing_that_changed_replaces_the_audio_devices_and_keeps_the_cameras() {
    let device = |id: &str| MediaDevice {
      id: id.into(),
      label: format!("{id} label"),
    };
    let mut devices = MediaDevices::listed(vec![device("cam")], vec![device("mic")], vec![device("spk")]);
    // A sandbox's unknown camera presence stays as it was.
    devices.camera_presence = DevicePresence::Unknown;
    assert!(!update_audio_devices(
      &mut devices,
      vec![device("mic")],
      vec![device("spk")]
    ));
    assert!(update_audio_devices(
      &mut devices,
      vec![device("headset"), device("mic")],
      vec![device("headset"), device("spk")]
    ));
    assert_eq!(devices.cameras, vec![device("cam")]);
    assert_eq!(devices.camera_presence, DevicePresence::Unknown);
    assert_eq!(devices.microphones[0].id, "headset");
    assert_eq!(devices.speakers[0].id, "headset");
    // The last microphone unplugged: there is none.
    assert!(update_audio_devices(
      &mut devices,
      Vec::new(),
      vec![device("spk")]
    ));
    assert_eq!(devices.microphone_presence, DevicePresence::Missing);
  }

  #[test]
  fn gateway_ring_reaches_the_snapshot_until_declined() {
    let host = host();
    host.on_gateway_event(GatewayEvent::CallRing {
      conversation_id: conversation(5),
      call_id: CallId::from_snowflake(Snowflake::new(99).unwrap()),
      from_user_id: UserId::from_snowflake(Snowflake::new(1).unwrap()),
    });
    assert_eq!(host.snapshot().incoming.len(), 1);
    host.decline(conversation(5));
    assert!(host.snapshot().incoming.is_empty());
  }

  /// Issue #997: the other side of a 1:1 call left, so it ended for both; the host leaves it.
  #[test]
  fn a_call_that_ended_for_both_is_left_with_its_reason() {
    let host = host();
    lock(&host.state).view.start_active(
      CallRequest {
        conversation: conversation(5),
        kind: teamcraft_client_api::calls::CallKind::Direct,
      },
      UiBackgroundEffect::None,
      0,
    );
    let ended = |conversation_id, cause| GatewayEvent::CallEnd {
      conversation_id,
      call_id: CallId::from_snowflake(Snowflake::new(99).unwrap()),
      cause,
      maybe_ring_end: None,
    };

    assert!(!host.on_gateway_event(ended(conversation(6), CallEndCause::OneSideLeft)));
    assert!(!host.on_gateway_event(ended(conversation(5), CallEndCause::LastLeft)));
    assert!(host.on_gateway_event(ended(conversation(5), CallEndCause::OneSideLeft)));
    assert_eq!(
      host.snapshot().maybe_end_reason,
      Some(CallEndReason::OtherSideLeft)
    );
  }

  #[tokio::test]
  async fn push_to_talk_tracks_the_key_only_when_enabled() {
    let host = host();
    host.set_talking(true).await;
    assert!(!host.snapshot().push_to_talk.is_talking, "ignored while off");
    host.set_push_to_talk(true, "F8".into(), false).await;
    host.set_talking(true).await;
    let push_to_talk = host.snapshot().push_to_talk;
    assert!(push_to_talk.is_enabled && push_to_talk.is_talking);
    assert_eq!(push_to_talk.shortcut, "F8");
    host.set_talking(false).await;
    assert!(!host.snapshot().push_to_talk.is_talking);
  }

  #[tokio::test]
  async fn an_unusable_required_picture_fails_closed() {
    let host = host();
    host.set_background_effect(UiBackgroundEffect::None, None, false);
    host.fail_closed_background().await;
    let snapshot_background = lock(&host.state).background;
    assert_eq!(snapshot_background, UiBackgroundEffect::BlurStrong);
    assert!(lock(&host.state).is_background_required);
    // Blur alone doesn't satisfy the rule, so the camera stays off until a picture loads.
    assert!(host.set_camera(true).await.is_err());
  }

  #[tokio::test]
  async fn a_required_org_background_keeps_the_camera_off_without_one() {
    let host = host();
    host.set_background_effect(UiBackgroundEffect::BlurLight, None, true);
    let error = host.set_camera(true).await.unwrap_err();
    assert!(error.contains("requires one of its backgrounds"), "{error}");
    assert!(!host.is_camera_on());
  }

  /// Issue #683: a share start waiting in the picker must not hold the call.
  mod screen_picker {
    use std::time::Duration;

    use super::*;

    #[test]
    fn one_picker_at_a_time_until_its_wait_ends() {
      let picker = OpenPicker::default();
      let wait = picker.open().unwrap();
      assert!(
        picker.open().is_none(),
        "a second share start opens no second picker"
      );
      drop(wait);
      assert!(picker.open().is_some(), "the answered picker is closed");
    }

    #[tokio::test]
    async fn stopping_the_share_ends_the_wait_and_a_new_picker_may_open() {
      let picker = OpenPicker::default();
      let first = picker.open().unwrap();
      picker.cancel();
      // The permit is kept: the wait ends even though it starts after the cancel.
      tokio::time::timeout(Duration::from_secs(1), first.cancelled.notified())
        .await
        .unwrap();
      let second = picker.open().unwrap();
      // The cancelled wait going away leaves the new picker's mark alone.
      drop(first);
      assert!(picker.open().is_none());
      drop(second);
      picker.cancel();
      assert!(
        picker.open().is_some(),
        "cancelling without a picker changes nothing"
      );
    }
  }

  mod video_starts {
    use super::*;

    #[test]
    fn only_the_current_start_of_a_kind_counts() {
      let mut starts = VideoStarts::default();
      let first = starts.started(&VideoTrackKind::Camera);
      assert!(starts.is_current(&first));
      // Restarted (another camera): the first start's check no longer applies.
      let second = starts.started(&VideoTrackKind::Camera);
      assert!(!starts.is_current(&first));
      assert!(starts.is_current(&second));
      let screen = starts.started(&VideoTrackKind::Screen);
      assert!(
        starts.is_current(&second) && starts.is_current(&screen),
        "kinds are separate"
      );
      // Turned off: its check ending without a picture is no failure.
      starts.stopped(&VideoTrackKind::Camera);
      assert!(!starts.is_current(&second));
      assert!(starts.is_current(&screen));
      assert!(!starts.is_running(&VideoTrackKind::Camera));
      assert!(starts.is_running(&VideoTrackKind::Screen));
    }
  }

  /// The media task in a real call against a local SFU: what the UI's action queue waits for.
  mod media_task {
    use std::net::{Ipv6Addr, SocketAddr};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use teamcraft_client_api::calls::{CallKind, CallRequest};
    use teamcraft_media::video::{VideoResolution, simulcast_layers};
    use teamcraft_media::video_capture::{CaptureFormat, FrameSender, ManualCapture, VideoCapture};
    use teamcraft_media::video_pipeline::software_encoders;
    use teamcraft_sfu::auth::DevTokenVerifier;
    use teamcraft_sfu::config::SfuConfig;
    use teamcraft_sfu::server::{CALL_PATH, Sfu};

    use super::*;

    const FORMAT: CaptureFormat = CaptureFormat {
      resolution: VideoResolution {
        width: 320,
        height: 180,
      },
      framerate: 30,
    };
    /// Far below the first-picture check (10 s): an answer this fast didn't wait for it.
    const PROMPT: Duration = Duration::from_secs(3);

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn call_actions_do_not_wait_for_a_cameras_first_picture() {
      let mut media = start_media().await;
      // A camera that opens but never delivers: its check would take 10 s to fail.
      let answer = start_video(
        &media,
        VideoTrackKind::Camera,
        Box::new(ManualCapture::new(FORMAT)),
      );
      assert_eq!(
        tokio::time::timeout(PROMPT, answer).await.unwrap().unwrap(),
        Ok(())
      );
      assert!(media.flags().0, "the camera shows as on while its check runs");
      // Mute, a screen share and leaving go through at once.
      media.controls.send(Control::Mute(true)).unwrap();
      let screen = start_video(
        &media,
        VideoTrackKind::Screen,
        Box::new(ManualCapture::new(FORMAT)),
      );
      assert_eq!(
        tokio::time::timeout(PROMPT, screen).await.unwrap().unwrap(),
        Ok(())
      );
      media.controls.send(Control::Leave).unwrap();
      tokio::time::timeout(PROMPT, media.task).await.unwrap().unwrap();
      assert!(media.reported.try_recv().is_err(), "nothing failed");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_camera_without_pictures_turns_off_and_says_so() {
      let mut media = start_media().await;
      let answer = start_video(&media, VideoTrackKind::Camera, Box::new(EndingCapture));
      assert_eq!(
        tokio::time::timeout(PROMPT, answer).await.unwrap().unwrap(),
        Ok(())
      );
      // The capture ends before its first picture: the check fails at once, after the answer.
      let reported = tokio::time::timeout(PROMPT, media.reported.recv())
        .await
        .unwrap()
        .unwrap();
      assert_eq!(
        ActionFailure::from_wire(&reported).kind,
        FailureKind::Call(CallFailure::CameraNoPicture)
      );
      assert!(!media.flags().0, "the camera is off again");
      media.controls.send(Control::Leave).unwrap();
      tokio::time::timeout(PROMPT, media.task).await.unwrap().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_failed_screen_share_does_not_send_its_sound_alone() {
      let mut media = start_media().await;
      let answer = start_video(&media, VideoTrackKind::Screen, Box::new(EndingCapture));
      assert_eq!(
        tokio::time::timeout(PROMPT, answer).await.unwrap().unwrap(),
        Ok(())
      );
      // The share fails before its sound is asked for (the UI asks right after the answer).
      tokio::time::timeout(PROMPT, media.reported.recv())
        .await
        .unwrap()
        .unwrap();
      let (done, sound) = oneshot::channel();
      let capture = Box::new(teamcraft_media::system_audio::ManualSystemAudio::default());
      media
        .controls
        .send(Control::StartScreenAudio(capture, done))
        .unwrap();
      let result = tokio::time::timeout(PROMPT, sound).await.unwrap().unwrap();
      assert!(result.is_err(), "the computer's sound went out without a share");
      media.controls.send(Control::Leave).unwrap();
      tokio::time::timeout(PROMPT, media.task).await.unwrap().unwrap();
    }

    /// Issue #683: a share that macOS blanks (the permission not applied yet) tells the user why,
    /// and stays on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_black_screen_share_says_why_and_stays_on() {
      let mut media = start_media().await;
      let answer = start_video(&media, VideoTrackKind::Screen, Box::new(BlackCapture::default()));
      assert_eq!(
        tokio::time::timeout(PROMPT, answer).await.unwrap().unwrap(),
        Ok(())
      );
      let wait = teamcraft_media::video_pipeline::BLACK_PICTURES_REPORT_AFTER + PROMPT;
      let reported = tokio::time::timeout(wait, media.reported.recv())
        .await
        .unwrap()
        .unwrap();
      assert_eq!(
        ActionFailure::from_wire(&reported).kind,
        FailureKind::Call(CallFailure::ScreenBlack)
      );
      assert!(media.flags().1, "the share stays on");
      media.controls.send(Control::Leave).unwrap();
      tokio::time::timeout(PROMPT, media.task).await.unwrap().unwrap();
    }

    /// Issue #920: a camera that goes away mid-call (unplugged, taken by the system) shows as off
    /// and says why.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_camera_that_stops_while_sending_turns_off_and_says_so() {
      let mut media = start_media().await;
      let (camera, _) = GreyCapture::new(Keeps::OneFrame);
      let answer = start_video(&media, VideoTrackKind::Camera, Box::new(camera));
      assert_eq!(
        tokio::time::timeout(PROMPT, answer).await.unwrap().unwrap(),
        Ok(())
      );
      let reported = tokio::time::timeout(PROMPT, media.reported.recv())
        .await
        .unwrap()
        .unwrap();
      assert_eq!(
        ActionFailure::from_wire(&reported).kind,
        FailureKind::Call(CallFailure::CameraStopped)
      );
      assert!(!media.flags().0, "the camera shows as off");
      media.controls.send(Control::Leave).unwrap();
      tokio::time::timeout(PROMPT, media.task).await.unwrap().unwrap();
      assert!(media.reported.try_recv().is_err(), "said once");
    }

    /// Issue #922: a camera that stops delivering without ending (unplugged on macOS, where
    /// nokhwa's read just waits) turns off after its stall limit and says so, like one that ends.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_camera_that_goes_silent_turns_off_and_says_so() {
      let mut media = start_media().await;
      let (camera, stopped) = GreyCapture::new(Keeps::Silent);
      let answer = start_video(&media, VideoTrackKind::Camera, Box::new(camera));
      assert_eq!(
        tokio::time::timeout(PROMPT, answer).await.unwrap().unwrap(),
        Ok(())
      );
      let reported = tokio::time::timeout(PROMPT, media.reported.recv())
        .await
        .unwrap()
        .unwrap();
      assert_eq!(
        ActionFailure::from_wire(&reported).kind,
        FailureKind::Call(CallFailure::CameraStopped)
      );
      assert!(!media.flags().0, "the camera shows as off");
      assert!(stopped.load(Ordering::SeqCst), "and is let go");
      media.controls.send(Control::Leave).unwrap();
      tokio::time::timeout(PROMPT, media.task).await.unwrap().unwrap();
      assert!(media.reported.try_recv().is_err(), "said once");
    }

    /// Issue #920: a camera switch whose new camera doesn't open keeps the running camera, as the
    /// UI still shows it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_failed_camera_switch_keeps_the_running_camera() {
      let mut media = start_media().await;
      let (camera, stopped) = GreyCapture::new(Keeps::Running);
      let answer = start_video(&media, VideoTrackKind::Camera, Box::new(camera));
      assert_eq!(
        tokio::time::timeout(PROMPT, answer).await.unwrap().unwrap(),
        Ok(())
      );
      let switch = start_video(&media, VideoTrackKind::Camera, Box::new(BusyCapture));
      let error = tokio::time::timeout(PROMPT, switch)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
      assert_eq!(
        ActionFailure::from_wire(&error).kind,
        FailureKind::Call(CallFailure::CameraInUse)
      );
      assert!(!stopped.load(Ordering::SeqCst), "the running camera goes on");
      assert!(media.flags().0, "and shows as on");
      media.controls.send(Control::Leave).unwrap();
      tokio::time::timeout(PROMPT, media.task).await.unwrap().unwrap();
      assert!(media.reported.try_recv().is_err(), "nothing else failed");
      assert!(stopped.load(Ordering::SeqCst), "leaving stops it");
    }

    /// A running media task and what it shares.
    struct Media {
      controls: mpsc::UnboundedSender<Control>,
      task: tokio::task::JoinHandle<()>,
      state: Arc<Mutex<CallState>>,
      reported: mpsc::UnboundedReceiver<String>,
    }

    impl Media {
      /// Whether the camera and the screen share show as on.
      fn flags(&self) -> (bool, bool) {
        lock(&self.state)
          .view
          .maybe_active
          .as_ref()
          .map_or((false, false), |active| {
            (active.is_camera_on, active.is_sharing_screen)
          })
      }
    }

    /// A capture whose queue closes at once, like a camera that disappears.
    struct EndingCapture;

    impl VideoCapture for EndingCapture {
      fn format(&self) -> CaptureFormat {
        FORMAT
      }

      fn start(&mut self, frames: FrameSender) -> Result<(), CaptureError> {
        drop(frames);
        Ok(())
      }

      fn stop(&mut self) {}
    }

    /// What a [`GreyCapture`] does after its first picture.
    #[derive(Clone, Copy)]
    enum Keeps {
      /// The capture ends after it, like a camera that is unplugged.
      OneFrame,
      /// It stands still and stays open until stopped.
      Running,
      /// It delivers nothing more but stays open, with [`SILENT_LIMIT`] as its stall limit.
      Silent,
    }

    /// The stall limit of a [`Keeps::Silent`] camera: well within [`PROMPT`].
    const SILENT_LIMIT: Duration = Duration::from_millis(300);

    /// A camera that shows one grey picture.
    struct GreyCapture {
      keeps: Keeps,
      maybe_frames: Option<FrameSender>,
      stopped: Arc<AtomicBool>,
    }

    impl GreyCapture {
      /// The capture and whether it was stopped.
      fn new(keeps: Keeps) -> (Self, Arc<AtomicBool>) {
        let stopped = Arc::new(AtomicBool::new(false));
        let capture = Self {
          keeps,
          maybe_frames: None,
          stopped: Arc::clone(&stopped),
        };
        (capture, stopped)
      }
    }

    impl VideoCapture for GreyCapture {
      fn format(&self) -> CaptureFormat {
        FORMAT
      }

      fn start(&mut self, frames: FrameSender) -> Result<(), CaptureError> {
        let resolution = FORMAT.resolution;
        let pixels = usize::from(resolution.width) * usize::from(resolution.height);
        let data = vec![128; pixels * 3 / 2];
        frames.send(teamcraft_media::video::VideoFrame::new(resolution, 0, data).unwrap());
        // Ending drops the queue: the encoder takes the queued picture, then ends the track.
        if matches!(self.keeps, Keeps::Running | Keeps::Silent) {
          self.maybe_frames = Some(frames);
        }
        Ok(())
      }

      fn stop(&mut self) {
        self.maybe_frames = None;
        self.stopped.store(true, Ordering::SeqCst);
      }

      fn stall_limit(&self) -> Option<Duration> {
        matches!(self.keeps, Keeps::Silent).then_some(SILENT_LIMIT)
      }
    }

    /// A camera another app holds.
    struct BusyCapture;

    impl VideoCapture for BusyCapture {
      fn format(&self) -> CaptureFormat {
        FORMAT
      }

      fn start(&mut self, _frames: FrameSender) -> Result<(), CaptureError> {
        Err(CaptureError::InUse("held by another app".into()))
      }

      fn stop(&mut self) {}
    }

    /// A screen that shows one black picture and then stands still.
    #[derive(Default)]
    struct BlackCapture {
      maybe_frames: Option<FrameSender>,
    }

    impl VideoCapture for BlackCapture {
      fn format(&self) -> CaptureFormat {
        FORMAT
      }

      fn start(&mut self, frames: FrameSender) -> Result<(), CaptureError> {
        let resolution = FORMAT.resolution;
        let pixels = usize::from(resolution.width) * usize::from(resolution.height);
        let mut data = vec![16; pixels];
        data.resize(pixels * 3 / 2, 128);
        frames.send(teamcraft_media::video::VideoFrame::new(resolution, 0, data).unwrap());
        self.maybe_frames = Some(frames);
        Ok(())
      }

      fn stop(&mut self) {
        self.maybe_frames = None;
      }
    }

    async fn start_media() -> Media {
      let (port, certificate_hash) = start_sfu().await;
      let call = join(port, certificate_hash).await;
      let state = Arc::new(Mutex::new(CallState::default()));
      let request = CallRequest {
        conversation: conversation(5),
        kind: CallKind::Group,
      };
      lock(&state)
        .view
        .start_active(request, UiBackgroundEffect::None, 0);
      let (sink, reported) = mpsc::unbounded_channel();
      let (controls, control_rx) = mpsc::unbounded_channel();
      let shared = MediaShared {
        own_device: id(1),
        state: Arc::clone(&state),
        notify: Arc::new(|| {}),
        report_failure: Arc::new(move |failure| {
          // The test may be done already.
          let _ = sink.send(failure);
        }),
        video_sinks: Arc::default(),
        decode_reporter: call.decode_reporter(),
        levels: LevelWatch::default(),
        recording_video: RecordingVideoTap::default(),
      };
      let telemetry = CallTelemetry::new(
        random_call_ref(),
        telemetry_now_ms(),
        unix_ms(),
        TelemetryThresholds::default(),
      );
      let task = tokio::spawn(run_media(call, telemetry, control_rx, shared));
      Media {
        controls,
        task,
        state,
        reported,
      }
    }

    fn start_video(
      media: &Media,
      kind: VideoTrackKind,
      capture: Box<dyn VideoCapture>,
    ) -> oneshot::Receiver<Result<(), String>> {
      let config = VideoSendConfig {
        maybe_layer_plan: None,
        maybe_picture_tap: None,
        maybe_idle_refresh: VideoSendConfig::default_idle_refresh(&kind),
        maybe_screen_profile: None,
        kind,
        capture,
        layers: simulcast_layers(FORMAT.resolution, 30, 300_000, 1),
        encoders: software_encoders(),
        maybe_filter: None,
      };
      let (done, answer) = oneshot::channel();
      media.controls.send(Control::StartVideo(config, done)).unwrap();
      answer
    }

    async fn join(port: u16, certificate_hash: [u8; 32]) -> NativeCall {
      let engine = CallEngineConfig {
        user_id: id(1),
        device_id: id(1),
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
      let sfu_url = format!(
        "https://{}{CALL_PATH}",
        SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port)
      );
      let mut config = NativeCallConfig::new(sfu_url, "dev:14:1:1".to_owned(), engine);
      config.maybe_certificate_hash = Some(certificate_hash);
      NativeCall::join(config).await.unwrap()
    }

    async fn start_sfu() -> (u16, [u8; 32]) {
      let config = SfuConfig {
        bind_addr: SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
        ..SfuConfig::default()
      };
      let identity = wtransport::Identity::self_signed(["localhost", "127.0.0.1", "::1"]).unwrap();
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
  }

  /// #824: what a page watched goes with the page; the call isn't touched, and the next page's
  /// watch isn't forgotten.
  #[tokio::test]
  async fn a_new_page_starts_without_the_watchers_of_the_last_one() {
    let host = Arc::new(host());
    let (stream, sink) = (MediaStreamId(3), VideoSink::new(|_| {}, Arc::default()));
    host.watch_video(stream, ChannelId(1), None, sink.clone()).await;
    let levels = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&levels);
    host.watch_level(ChannelId(2), move |_| {
      counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
      true
    });

    host.forget_page_watchers();

    assert!(lock(&host.video_sinks).is_empty());
    host.levels.publish(0.5);
    assert_eq!(levels.load(std::sync::atomic::Ordering::Relaxed), 0);
    host.watch_video(stream, ChannelId(3), None, sink).await;
    assert!(lock(&host.video_sinks).contains_key(&stream));
  }

  /// #1775: the webview's decoder queue reaches the watch it belongs to, and a report of a watch
  /// replaced since changes nothing.
  #[tokio::test]
  async fn the_webviews_decoder_queue_reaches_its_watch_only() {
    let host = Arc::new(host());
    let stream = MediaStreamId(3);
    let sink = VideoSink::new(|_| {}, Arc::default());
    host.watch_video(stream, ChannelId(1), None, sink.clone()).await;

    host.set_video_decode_queue(stream, ChannelId(1), 4);
    assert_eq!(sink.queued(), 4);
    host.set_video_decode_queue(stream, ChannelId(2), 9);
    assert_eq!(sink.queued(), 4);
    host.set_video_decode_queue(MediaStreamId(4), ChannelId(1), 9);
    assert_eq!(sink.queued(), 4);
  }

  fn host() -> CallHost {
    CallHost::new(
      Arc::new(|| {}),
      Arc::new(|_| {}),
      MediaFiles {
        codec_directory: std::env::temp_dir(),
        maybe_segmentation_model: None,
        recording_folder: std::env::temp_dir()
          .join(format!("teamcraft-call-recordings-test-{}", std::process::id())),
        maybe_recording_keys: None,
        caption_model_folder: std::env::temp_dir()
          .join(format!("teamcraft-caption-models-test-{}", std::process::id())),
      },
    )
  }

  fn conversation(raw: i64) -> ConversationId {
    ConversationId::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
