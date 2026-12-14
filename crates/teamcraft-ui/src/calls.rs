//! Call session state of the UI. The view models (devices, participants, effects) live in
//! `teamcraft-client-api`; this file only adds the reactive state around them.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use leptos::prelude::*;

pub use teamcraft_client_api::calls::*;
use teamcraft_client_api::failure::CallFailure;
use teamcraft_client_api::model::{ConversationId, TimestampMs, UserId};
use teamcraft_client_api::remote::CoreConnection;
use teamcraft_proto::{CallId, MediaStreamId};

/// The DM call this device is in moved into a meeting room, announced by `by` in the DM's
/// encryption group with the people they added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveOffer {
  pub from: ConversationId,
  pub to: ConversationId,
  pub by: UserId,
  pub added: Vec<UserId>,
  /// This device asked for the move: it follows without a tap.
  pub is_requested_here: bool,
}

/// What the user did that the call backend has to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallEvent {
  /// Joins with the microphone and camera as chosen (#453).
  Join {
    request: CallRequest,
    media: JoinMedia,
  },
  Leave,
  /// Stops the ring of `call` here and tells the server (#2500).
  Decline {
    conversation: ConversationId,
    call: CallId,
  },
  Muted(bool),
  Deafened(bool),
  /// Takes the call over from the account's other devices, which leave it.
  MoveHere,
  /// Shows a reaction to everybody else in the call (#2324).
  Reaction(teamcraft_proto::CallReaction),
  /// Raises or lowers the hand for everybody else in the call (#2324).
  Hand(bool),
  /// The microphone to use from now on, also mid-call (an empty id: the system default).
  Microphone(String),
  /// The speakers to use from now on, also mid-call (an empty id: the system default).
  Speakers(String),
  /// Plays the test sound on these speakers (an empty id: the default).
  TestSpeakers(String),
  /// Lists the devices again.
  RefreshDevices,
  /// Measures the link to the SFU before the call (#1959): the pre-join screen opened, or the
  /// lobby of the meeting.
  MeasureLink(Option<teamcraft_proto::MeetingId>),
  /// Starts, changes or ends the pre-join check of the camera and microphone (#442).
  Preview(CallPreview),
  Camera(bool),
  CameraDevice(String),
  Effect(BackgroundEffect),
  StartScreenShare {
    has_sound: bool,
    mode: ScreenContentMode,
    /// What the user picked; the app keeps it within the workspace's limit (#565).
    resolution: ScreenShareResolution,
  },
  StopScreenShare,
  StatusSounds(CallStatusSounds),
  /// The sounds of people answering, joining and leaving (the setting, #2493).
  PresenceSounds(teamcraft_client_api::calls::CallPresenceSounds),
  /// Somebody new waits in the lobby of a meeting this user hosts: the lobby sound (#2493).
  LobbyWaiting,
  /// The caller's ringback tone (the setting, #2492).
  Ringback(RingbackTone),
  /// The user's "Connect directly in calls" (#127).
  DirectConnections(bool),
  /// The highest quality the own camera is sent at (the setting, #967).
  CameraQuality(VideoQuality),
  /// How sharp another device's video comes (its tile's quality menu, #967).
  VideoQuality {
    stream_id: MediaStreamId,
    quality: VideoQuality,
  },
}

type CallHandler = Rc<dyn Fn(CallEvent)>;

/// A kind of audio device the call uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioKind {
  Microphone,
  Speakers,
}

/// A microphone or speakers plugged in during a call, which the user may switch to (#986). A
/// headset is one offer for both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioOffer {
  pub label: String,
  pub maybe_microphone: Option<String>,
  pub maybe_speakers: Option<String>,
}

/// Which microphone or speakers a call uses, from the remembered choice and what is connected
/// now (#2706, ARCHITECTURE.md §6.8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioInUse {
  /// The remembered device, connected: as listed now (its id may have changed, a Bluetooth
  /// headset's on some systems).
  Remembered(MediaDevice),
  /// The system default, as remembered.
  SystemDefault,
  /// The remembered device isn't connected: the system default stands in until it is back.
  StandIn,
  /// The remembered device is listed but didn't work in this session (off, or with another
  /// computer; the call found out): the system default stands in until it leaves the listing
  /// and comes back, or the user picks it again.
  NotResponding(MediaDevice),
  /// The listing doesn't tell yet (not listed, or a browser that names devices only with
  /// permission): the remembered choice goes to the backend, which opens the default when the
  /// device is gone.
  Unknown,
}

/// A remembered microphone or speakers: its id and the name it was listed under (#2706).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RememberedDevice<'a> {
  pub id: &'a str,
  pub label: &'a str,
}

/// What a new listing of the microphones or speakers means for the running call (#986).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioDeviceChange {
  /// The remembered device is connected again while the default stood in for it: the call goes
  /// back to it, as the system does with a headset (#2706).
  Returned(MediaDevice),
  /// The user follows the system default, and the system made another device the default: the
  /// call opens it.
  DefaultMoved(MediaDevice),
  /// The user follows Windows' communications device, and Windows made another device the
  /// communications device (#2708): the call opens it.
  CommunicationsMoved(MediaDevice),
  /// A device came that the call doesn't use: the user may switch to it.
  Appeared(MediaDevice),
  /// The chosen device went away: the call falls back to the system default (`None`: there is
  /// none left).
  Gone {
    gone: MediaDevice,
    maybe_default: Option<MediaDevice>,
  },
}

/// One entry of the call's microphone or speaker menu (#986).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioMenuEntry {
  /// What choosing it sends (an empty id: the system default).
  pub id: String,
  /// The device's name; for the system default and the communications device the name of the
  /// device it is now.
  pub label: String,
  pub role: AudioEntryRole,
  /// The call uses it.
  pub is_checked: bool,
}

/// What an entry of the microphone or speaker menu stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioEntryRole {
  /// The system default (ours, or a browser's own "default" device).
  SystemDefault,
  /// Windows' default communications device (#2708), whichever device that is: listed by the
  /// desktop app on Windows and by Chrome there.
  Communications,
  /// A device of its own.
  Device,
}

/// How long "Call ended" shows before the app is back in the chat (#997).
const CALL_ENDED_SHOWN: Duration = Duration::from_millis(1500);
/// How often [`CallState::elapsed_ms`] moves on during a call.
const CALL_CLOCK_TICK_MS: u64 = 1000;

/// Milliseconds from `joined_at` to `now_ms`; a clock set back counts as no time.
pub fn elapsed_ms(joined_at: TimestampMs, now_ms: TimestampMs) -> u64 {
  u64::try_from(now_ms.saturating_sub(joined_at)).unwrap_or(0)
}

/// The call screen's duration: "04:07" within the first hour, "1:02:03" after it.
pub fn call_clock(elapsed_ms: u64) -> String {
  let seconds = elapsed_ms / 1000;
  let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
  if hours == 0 {
    format!("{minutes:02}:{seconds:02}")
  } else {
    format!("{hours}:{minutes:02}:{seconds:02}")
  }
}

/// Keeps [`CallState::elapsed_ms`] ticking while a call runs, and quiet otherwise. Started once by
/// the app; it ends with the app's scope.
pub fn run_call_clock(call: CallState) {
  crate::reactive::use_interval_while(
    CALL_CLOCK_TICK_MS,
    move || call.phase.get() == CallPhase::Active,
    move || call.tick(crate::clock::now_ms()),
  );
}

/// Chrome's own entry for the system default.
const BROWSER_DEFAULT_ID: &str = "default";
/// Windows' default communications device (#2708), as Chrome and the desktop app list it.
pub const COMMUNICATIONS_ID: &str = "communications";
/// Ids that stand for other devices: Chrome's "default" and Windows' communications device. They
/// are no device of their own: never matched by name, never offered as a new device.
const DEVICE_ALIASES: [&str; 2] = [BROWSER_DEFAULT_ID, COMMUNICATIONS_ID];

impl AudioKind {
  pub const ALL: [Self; 2] = [Self::Microphone, Self::Speakers];

  /// This kind's devices in a listing.
  pub fn of(self, devices: &MediaDevices) -> &[MediaDevice] {
    match self {
      Self::Microphone => &devices.microphones,
      Self::Speakers => &devices.speakers,
    }
  }

  /// The device the user remembered for this kind (an empty id: the system default).
  pub fn remembered(self, prefs: &crate::prefs::CallPrefs) -> RememberedDevice<'_> {
    match self {
      Self::Microphone => RememberedDevice {
        id: &prefs.microphone_id,
        label: &prefs.microphone_label,
      },
      Self::Speakers => RememberedDevice {
        id: &prefs.speaker_id,
        label: &prefs.speaker_label,
      },
    }
  }

  /// Remembers a device for this kind (an empty id: the system default); `label` is its name as
  /// listed, empty until the listing names it.
  pub fn remember(self, prefs: &mut crate::prefs::CallPrefs, id: String, label: String) {
    match self {
      Self::Microphone => (prefs.microphone_id, prefs.microphone_label) = (id, label),
      Self::Speakers => (prefs.speaker_id, prefs.speaker_label) = (id, label),
    }
  }

  fn event(self, id: String) -> CallEvent {
    match self {
      Self::Microphone => CallEvent::Microphone(id),
      Self::Speakers => CallEvent::Speakers(id),
    }
  }
}

/// Whether a chosen id follows the system default: nothing chosen, or a browser's "default".
pub fn follows_system_default(chosen: &str) -> bool {
  chosen.is_empty() || chosen == BROWSER_DEFAULT_ID
}

/// Which device a call uses for one kind of audio, with `remembered` the user's choice (an empty
/// id: the system default) and `devices` what is connected now (#2706). A remembered device is
/// used only while it is listed; otherwise the system default stands in for it, and the
/// remembered choice stays for when it is back.
pub fn audio_in_use(
  devices: &[MediaDevice],
  remembered: RememberedDevice<'_>,
  not_responding: &[String],
) -> AudioInUse {
  if follows_system_default(remembered.id) {
    return AudioInUse::SystemDefault;
  }
  if devices.iter().all(|device| device.id.is_empty()) {
    return AudioInUse::Unknown;
  }
  match find_remembered(devices, remembered) {
    Some(device) if not_responding.contains(&device.id) => AudioInUse::NotResponding(device.clone()),
    Some(device) => AudioInUse::Remembered(device.clone()),
    None => AudioInUse::StandIn,
  }
}

/// The remembered device in a listing: by its id, else by its exact name (a Bluetooth headset may
/// come back under another id). Browsers' stand-ins ("Default - …") never count, and a remembered
/// stand-in (the communications device) is found by its id only: its name is another device's.
fn find_remembered<'a>(
  devices: &'a [MediaDevice],
  remembered: RememberedDevice<'_>,
) -> Option<&'a MediaDevice> {
  devices
    .iter()
    .find(|device| device.id == remembered.id)
    .or_else(|| {
      devices.iter().find(|device| {
        !remembered.label.is_empty()
          && !DEVICE_ALIASES.contains(&remembered.id)
          && device.label == remembered.label
          && !DEVICE_ALIASES.contains(&device.id.as_str())
      })
    })
}

impl AudioInUse {
  /// The id the call opens: the remembered device's, or the system default's (empty) standing in.
  pub fn id<'a>(&'a self, remembered: RememberedDevice<'a>) -> &'a str {
    match self {
      Self::Remembered(device) => &device.id,
      Self::StandIn | Self::NotResponding(_) => "",
      Self::SystemDefault | Self::Unknown => remembered.id,
    }
  }
}

/// What changed between two listings of one kind of audio device, for a call that uses `chosen`
/// while the user remembered `remembered` (#986, #2706). The first listing (`previous` empty:
/// browsers name devices only with permission) and an unchanged one mean nothing.
pub fn audio_device_change(
  previous: &[MediaDevice],
  current: &[MediaDevice],
  chosen: &str,
  remembered: RememberedDevice<'_>,
) -> Option<AudioDeviceChange> {
  if previous.is_empty() || previous == current {
    return None;
  }
  if !follows_system_default(remembered.id)
    && find_remembered(previous, remembered).is_none()
    && let Some(device) = find_remembered(current, remembered)
    && device.id != chosen
  {
    return Some(AudioDeviceChange::Returned(device.clone()));
  }
  // A choice that wasn't listed before is one the backend already replaced with the default.
  let follows_default = follows_system_default(chosen) || !is_listed(previous, chosen);
  if !follows_default && !is_listed(current, chosen) {
    let gone = previous.iter().find(|device| device.id == chosen)?.clone();
    return Some(AudioDeviceChange::Gone {
      gone,
      maybe_default: current
        .first()
        .map(|default| real_device(current, default).clone()),
    });
  }
  // Windows' communications device keeps its id and changes its name when the role moves (#2708).
  if chosen == COMMUNICATIONS_ID
    && let Some(before) = previous.iter().find(|device| device.id == chosen)
    && let Some(now) = current.iter().find(|device| device.id == chosen)
    && before.label != now.label
  {
    return Some(AudioDeviceChange::CommunicationsMoved(
      real_device(current, now).clone(),
    ));
  }
  // The system default is listed first (on the desktop and in browsers); Chrome's own "default"
  // entry keeps its id and changes its name.
  if follows_default
    && let Some(default) = current.first()
    && previous.first() != Some(default)
  {
    return Some(AudioDeviceChange::DefaultMoved(
      real_device(current, default).clone(),
    ));
  }
  current
    .iter()
    .find(|device| {
      !DEVICE_ALIASES.contains(&device.id.as_str()) && device.id != chosen && !is_listed(previous, &device.id)
    })
    .map(|device| AudioDeviceChange::Appeared(device.clone()))
}

/// Whether a device the call found silent still counts as not responding (#2706): while it is
/// listed (gone and back, it gets another chance), and unless the system made it its default
/// since (`was_default`: it was then already). A listing that names nothing yet changes nothing.
fn is_still_not_responding(id: &str, was_default: bool, devices: &MediaDevices) -> bool {
  let has_listing = !(devices.microphones.is_empty() && devices.speakers.is_empty());
  if !has_listing {
    return true;
  }
  let is_listed_now = AudioKind::ALL.iter().any(|kind| is_listed(kind.of(devices), id));
  is_listed_now && (was_default || !is_system_default_of(id, devices))
}

/// Whether the system uses this device as its default microphone or speakers now.
fn is_system_default_of(id: &str, devices: &MediaDevices) -> bool {
  AudioKind::ALL
    .iter()
    .any(|kind| system_default_device(kind.of(devices)).is_some_and(|default| default.id == id))
}

/// The device the system uses by default, as itself (not a browser's "Default - …" stand-in):
/// listed first on the desktop and in browsers.
pub fn system_default_device(devices: &[MediaDevice]) -> Option<&MediaDevice> {
  devices.first().map(|first| real_device(devices, first))
}

fn is_listed(devices: &[MediaDevice], id: &str) -> bool {
  devices.iter().any(|device| device.id == id)
}

/// The device a browser's stand-in ("Default - Jabra Evolve") is: the one whose name ends its
/// name, in whatever language the browser words the rest. Any other device is itself.
fn real_device<'a>(devices: &'a [MediaDevice], device: &'a MediaDevice) -> &'a MediaDevice {
  if !DEVICE_ALIASES.contains(&device.id.as_str()) {
    return device;
  }
  devices
    .iter()
    .filter(|candidate| {
      !DEVICE_ALIASES.contains(&candidate.id.as_str())
        && !candidate.label.is_empty()
        && device.label.ends_with(&candidate.label)
    })
    .max_by_key(|candidate| candidate.label.len())
    .unwrap_or(device)
}

/// The entries of the call's microphone or speaker menu (#986): the system default first (a
/// browser's own "default" device, or ours where the list has none), Windows' communications
/// device after it where it is listed (#2708), then every device, the one in use checked. A choice
/// that isn't listed (unplugged, from another computer) is the default, which is what the call
/// uses then.
pub fn audio_menu_entries(devices: &[MediaDevice], chosen: &str) -> Vec<AudioMenuEntry> {
  let has_browser_default = devices.iter().any(|device| device.id == BROWSER_DEFAULT_ID);
  let checked_id = if !follows_system_default(chosen) && devices.iter().any(|device| device.id == chosen) {
    chosen
  } else if has_browser_default {
    BROWSER_DEFAULT_ID
  } else {
    ""
  };
  let ours = (!has_browser_default).then(|| AudioMenuEntry {
    id: String::new(),
    label: devices
      .first()
      .map(|device| device.label.clone())
      .unwrap_or_default(),
    role: AudioEntryRole::SystemDefault,
    is_checked: checked_id.is_empty(),
  });
  let entry = |device: &MediaDevice| {
    let role = match device.id.as_str() {
      BROWSER_DEFAULT_ID => AudioEntryRole::SystemDefault,
      COMMUNICATIONS_ID => AudioEntryRole::Communications,
      _ => AudioEntryRole::Device,
    };
    AudioMenuEntry {
      id: device.id.clone(),
      // Named after the device it is now ("Communications - Jabra Evolve" in Chrome: "Jabra
      // Evolve"), worded by the menu.
      label: if role == AudioEntryRole::Communications {
        real_device(devices, device).label.clone()
      } else {
        device.label.clone()
      },
      role,
      is_checked: device.id == checked_id,
    }
  };
  // The system defaults first: ours or the browser's, then the communications device.
  let (system, own): (Vec<&MediaDevice>, Vec<&MediaDevice>) = devices
    .iter()
    .partition(|device| DEVICE_ALIASES.contains(&device.id.as_str()));
  ours
    .into_iter()
    .chain(system.into_iter().map(entry))
    .chain(own.into_iter().map(entry))
    .collect()
}

/// Session state of the user's own call. Device choices survive between calls.
#[derive(Clone, Copy)]
pub struct CallState {
  pub phase: RwSignal<CallPhase>,
  /// The other side of the 1:1 call left, so it ended for both (#997): the call screen, or the
  /// call pill, says "Call ended" for a moment before the app is back in the chat.
  pub has_ended: RwSignal<bool>,
  pub maybe_request: RwSignal<Option<CallRequest>>,
  pub incoming: RwSignal<Option<IncomingCall>>,
  pub camera_id: RwSignal<String>,
  pub microphone_id: RwSignal<String>,
  pub speaker_id: RwSignal<String>,
  /// Microphones and speakers that are listed but didn't work in a call of this session (#2706).
  pub not_responding_audio: RwSignal<Vec<String>>,
  /// Of those, the ones that were the system default when the call found them silent: only a
  /// device the system makes its default afterwards counts as working again.
  defaults_when_not_responding: StoredValue<Vec<String>>,
  /// The note "Using AirPods again" can be undone: the call goes back to what it used before.
  pub maybe_audio_undo: RwSignal<Option<AudioOffer>>,
  pub is_mic_on: RwSignal<bool>,
  pub is_camera_on: RwSignal<bool>,
  pub effect: RwSignal<BackgroundEffect>,
  pub mirror_self_view: RwSignal<bool>,
  pub hide_self_view: RwSignal<bool>,
  pub layout: RwSignal<CallLayout>,
  /// The call keeps running while the user browses channels; a bar in the channel stays visible.
  pub is_minimized: RwSignal<bool>,
  pub is_sharing_screen: RwSignal<bool>,
  /// Screen shares include the computer's sound (the user's choice, remembered in the settings).
  pub share_sound: RwSignal<bool>,
  /// What a screen share keeps under pressure: resolution (detail) or frame rate (motion).
  pub screen_mode: RwSignal<ScreenContentMode>,
  /// How large a screen share may be: up to 1440p, or 4K where the workspace allows it (#565).
  pub screen_resolution: RwSignal<ScreenShareResolution>,
  pub has_hand_raised: RwSignal<bool>,
  /// The user's latest reaction, with a count of all they sent (#2324): the stage floats each one.
  pub own_reaction: RwSignal<(u64, Option<teamcraft_proto::CallReaction>)>,
  pub is_deafened: RwSignal<bool>,
  /// The pre-join screen's "Don't use audio" (#1928): the call starts muted and deafened.
  pub uses_no_audio: RwSignal<bool>,
  /// An announced move of this call into a meeting room the user hasn't followed yet.
  pub move_offer: RwSignal<Option<MoveOffer>>,
  /// The meeting room this device's DM call moved into to have the notetaker in it (e2ee.md
  /// §8.2, "In every call"): its call screen says the notetaker joins in a moment.
  pub notetaker_asked_in: RwSignal<Option<ConversationId>>,
  /// Asks for the camera choice: the call screen's camera menu, or the pre-join screen's camera
  /// field (the "Choose camera" of a camera error, #819).
  pub is_camera_menu_open: RwSignal<bool>,
  /// The call screen's menu of microphones and speakers (#986).
  pub is_audio_menu_open: RwSignal<bool>,
  /// A microphone or speakers plugged in during the call, offered on a toast (#986).
  pub maybe_audio_offer: RwSignal<Option<AudioOffer>>,
  /// "Stats for nerds" (#938) over every video of the call.
  pub shows_video_stats: RwSignal<bool>,
  /// The chat panel next to the call's video (#936); it stays open while the call is minimized.
  pub is_chat_open: RwSignal<bool>,
  /// The quality picked for others' videos in this call (#967); Auto where none is listed.
  pub video_qualities: RwSignal<HashMap<MediaStreamId, VideoQuality>>,
  /// How long this device has been in the call, in milliseconds; `None` outside one. Ticks once a
  /// second while [`run_call_clock`] runs (the app starts it), so anything showing the duration
  /// reads it from here: the call screen's header, and the tray's call header the whole minutes
  /// (#1293). A reloaded page counts on from the device's join (#1329).
  pub elapsed_ms: RwSignal<Option<u64>>,
  /// The tray's "End for everyone…" (#1293): the host controls of the call screen open with the
  /// ending waiting to be confirmed; they reset it.
  pub is_end_for_everyone_asked: RwSignal<bool>,
  /// The tray's "Leave call" of an organizer who would leave people stuck in the lobby (#1720):
  /// the call screen asks whom to hand the meeting to, as its own button does; it resets it.
  pub is_leave_asked: RwSignal<bool>,
  /// When this device entered the call (wall clock), the start of [`CallState::elapsed_ms`]: when
  /// this page joined, or for a call it resumed, when the media layer says the device joined.
  joined_at: StoredValue<Option<TimestampMs>>,
  /// The video whose quality menu is open.
  pub maybe_quality_menu: RwSignal<Option<MediaStreamId>>,
  /// The camera the backend was told about or uses on its own ([`CallState::send_camera_choice`]).
  sent_camera: StoredValue<String>,
  /// The microphone and speakers the backend was told about ([`CallState::send_audio_choices`]);
  /// it starts on the system default.
  sent_microphone: StoredValue<String>,
  sent_speakers: StoredValue<String>,
  /// Carries the user's actions to the call backend; set once by the shell.
  handler: StoredValue<Option<CallHandler>, LocalStorage>,
}

impl CallState {
  pub fn new() -> Self {
    Self {
      phase: RwSignal::new(CallPhase::Idle),
      has_ended: RwSignal::new(false),
      maybe_request: RwSignal::new(None),
      incoming: RwSignal::new(None),
      camera_id: RwSignal::new(String::new()),
      microphone_id: RwSignal::new(String::new()),
      speaker_id: RwSignal::new(String::new()),
      not_responding_audio: RwSignal::new(Vec::new()),
      defaults_when_not_responding: StoredValue::new(Vec::new()),
      maybe_audio_undo: RwSignal::new(None),
      is_mic_on: RwSignal::new(true),
      is_camera_on: RwSignal::new(true),
      effect: RwSignal::new(BackgroundEffect::None),
      mirror_self_view: RwSignal::new(true),
      hide_self_view: RwSignal::new(false),
      layout: RwSignal::new(CallLayout::Gallery),
      is_minimized: RwSignal::new(false),
      is_sharing_screen: RwSignal::new(false),
      share_sound: RwSignal::new(false),
      screen_mode: RwSignal::new(ScreenContentMode::default()),
      screen_resolution: RwSignal::new(ScreenShareResolution::default()),
      has_hand_raised: RwSignal::new(false),
      own_reaction: RwSignal::new((0, None)),
      is_deafened: RwSignal::new(false),
      uses_no_audio: RwSignal::new(false),
      move_offer: RwSignal::new(None),
      notetaker_asked_in: RwSignal::new(None),
      is_camera_menu_open: RwSignal::new(false),
      is_audio_menu_open: RwSignal::new(false),
      maybe_audio_offer: RwSignal::new(None),
      shows_video_stats: RwSignal::new(false),
      is_chat_open: RwSignal::new(false),
      video_qualities: RwSignal::new(HashMap::new()),
      maybe_quality_menu: RwSignal::new(None),
      elapsed_ms: RwSignal::new(None),
      is_end_for_everyone_asked: RwSignal::new(false),
      is_leave_asked: RwSignal::new(false),
      joined_at: StoredValue::new(None),
      sent_camera: StoredValue::new(String::new()),
      sent_microphone: StoredValue::new(String::new()),
      sent_speakers: StoredValue::new(String::new()),
      handler: StoredValue::new_local(None),
    }
  }

  pub fn set_handler(&self, handler: impl Fn(CallEvent) + 'static) {
    self.handler.set_value(Some(Rc::new(handler)));
  }

  /// Hands the event to the backend. The handler runs untracked: an effect that emits (the effect
  /// picker, the status sounds setting) must not subscribe to what the handler reads. Otherwise
  /// the backend's change notification after the action re-runs the effect, which emits again: a
  /// loop of call actions and refreshes that kept the desktop app busy while idle (issue #399).
  pub fn emit(&self, event: CallEvent) {
    // Gone only while the app itself is torn down (signing out): nothing left to tell.
    if let Some(handler) = self.handler.try_get_value().flatten() {
      untrack(|| handler(event));
    }
  }

  /// Microphone on or off, in the UI and in the call. Before joining (the pre-join screen) it is
  /// only the choice the call starts with.
  pub fn set_muted(&self, is_muted: bool) {
    self.is_mic_on.set(!is_muted);
    self.emit_in_call(CallEvent::Muted(is_muted));
  }

  pub fn set_deafened(&self, is_deafened: bool) {
    self.is_deafened.set(is_deafened);
    self.emit_in_call(CallEvent::Deafened(is_deafened));
  }

  /// Raises or lowers the hand, in the UI and for everybody else in the call (#2324).
  pub fn set_hand_raised(&self, is_raised: bool) {
    self.has_hand_raised.set(is_raised);
    self.emit_in_call(CallEvent::Hand(is_raised));
  }

  /// Shows a reaction over the stage and to everybody else in the call (#2324).
  pub fn send_reaction(&self, reaction: teamcraft_proto::CallReaction) {
    self.own_reaction.update(|(count, latest)| {
      *count += 1;
      *latest = Some(reaction.clone());
    });
    self.emit_in_call(CallEvent::Reaction(reaction));
  }

  /// Camera on or off, in the UI and in the call (or the choice the call starts with).
  pub fn set_camera(&self, is_on: bool) {
    self.is_camera_on.set(is_on);
    self.emit_in_call(CallEvent::Camera(is_on));
  }

  /// Switches to the next camera of `cameras` (front and back on a phone), wrapping around; the
  /// running camera restarts on it. Nothing to switch to with fewer than two.
  pub fn flip_camera(&self, cameras: &[MediaDevice]) {
    if let Some(next) = next_camera(cameras, &self.camera_id.get_untracked()) {
      self.choose_camera(next.id.clone());
    }
  }

  /// The user picked this camera: the running camera (or the pre-join check's) restarts on it.
  /// Remembering it is the caller's part (the preferences).
  pub fn choose_camera(&self, id: String) {
    self.camera_id.set(id);
    self.send_camera_choice();
  }

  /// Shows `id` as the camera without telling the backend, which uses it already: its default
  /// (the first one listed) or a camera that stood in for the chosen one (#819).
  pub fn show_camera_in_use(&self, id: String) {
    self.sent_camera.set_value(id.clone());
    self.camera_id.set(id);
  }

  /// Tells the backend the chosen camera unless it knows it already, so a choice reaches it once:
  /// the remembered one at start, a pick, a change in the settings.
  pub fn send_camera_choice(&self) {
    let Some(id) = self.camera_id.try_get_untracked() else {
      return;
    };
    if id.is_empty() || self.sent_camera.try_with_value(|sent| *sent == id) != Some(false) {
      return;
    }
    self.sent_camera.set_value(id.clone());
    self.emit(CallEvent::CameraDevice(id));
  }

  /// The chosen microphone or speakers (an empty id: the system default).
  pub fn audio_id(&self, kind: AudioKind) -> RwSignal<String> {
    match kind {
      AudioKind::Microphone => self.microphone_id,
      AudioKind::Speakers => self.speaker_id,
    }
  }

  fn sent_audio(&self, kind: AudioKind) -> StoredValue<String> {
    match kind {
      AudioKind::Microphone => self.sent_microphone,
      AudioKind::Speakers => self.sent_speakers,
    }
  }

  /// The user picked this microphone or speakers (an empty id: the system default): a running
  /// call switches at once, muted or not (#986), and the pre-join check measures it. Remembering
  /// it is the caller's part (the preferences).
  pub fn choose_audio(&self, kind: AudioKind, id: String) {
    self.audio_id(kind).set(id);
    self.send_audio_choices();
  }

  /// The user picked a microphone or speakers (an empty id: the system default), in the call or
  /// before it: the call switches at once (#986) and the choice is remembered. A device picked
  /// again is tried again, also one that didn't respond before (#2706).
  pub fn choose_audio_device(&self, kind: AudioKind, id: String, prefs: RwSignal<crate::prefs::Preferences>) {
    if self.not_responding_audio.with_untracked(|ids| ids.contains(&id)) {
      self
        .not_responding_audio
        .update(|ids| ids.retain(|known| *known != id));
    }
    self.choose_audio(kind, id.clone());
    // The name comes with the next look at the listing.
    prefs.update(|prefs| kind.remember(&mut prefs.calls, id, String::new()));
  }

  /// Puts the call on the microphone and speakers it uses now (#2706, ARCHITECTURE.md §6.8): the
  /// remembered ones while they are connected and work, else the system default; a remembered
  /// device that comes back is used again. The remembered choice stays, kept up to date with the
  /// device's id and name as listed. Untracked: callers run it on a listing or a preference
  /// change.
  pub fn follow_audio_devices(&self, prefs: RwSignal<crate::prefs::Preferences>, devices: &MediaDevices) {
    let defaults_then = self
      .defaults_when_not_responding
      .try_get_value()
      .unwrap_or_default();
    let is_still_silent = |id: &String| is_still_not_responding(id, defaults_then.contains(id), devices);
    if self
      .not_responding_audio
      .try_with_untracked(|ids| !ids.iter().all(is_still_silent))
      == Some(true)
    {
      self
        .not_responding_audio
        .update(|ids| ids.retain(is_still_silent));
    }
    for kind in AudioKind::ALL {
      let Some(calls) = prefs.try_with_untracked(|prefs| prefs.calls.clone()) else {
        return;
      };
      let remembered = kind.remembered(&calls);
      let not_responding = self.not_responding_audio.try_get_untracked().unwrap_or_default();
      let in_use = audio_in_use(kind.of(devices), remembered, &not_responding);
      if let AudioInUse::Remembered(device) = &in_use
        && (device.id != remembered.id || device.label != remembered.label)
      {
        let (id, label) = (device.id.clone(), device.label.clone());
        prefs.update(|prefs| kind.remember(&mut prefs.calls, id, label));
      }
      let id = in_use.id(remembered);
      if self.audio_id(kind).try_with_untracked(|chosen| chosen != id) == Some(true) {
        self.choose_audio(kind, id.to_owned());
      }
    }
  }

  /// The chosen microphone or speakers in use (`id`) didn't work although listed: the call ran
  /// on the system default instead (#2706). It isn't used until it leaves the listing and comes
  /// back, the system makes it its default (macOS does when AirPods switch over to this Mac), or
  /// the user picks it again.
  pub fn mark_audio_not_responding(&self, id: &str, devices: &MediaDevices) {
    // A role that follows the system (the default, Windows' communications device) gets the
    // device the system names next time.
    if follows_system_default(id) || id == COMMUNICATIONS_ID {
      return;
    }
    let is_default = is_system_default_of(id, devices);
    self.defaults_when_not_responding.update_value(|ids| {
      ids.retain(|known| known != id);
      if is_default {
        ids.push(id.to_owned());
      }
    });
    self.not_responding_audio.update(|ids| {
      if !ids.iter().any(|known| known == id) {
        ids.push(id.to_owned());
      }
    });
  }

  /// Tells the backend the chosen microphone and speakers unless it knows them already, so a
  /// choice reaches it once: the remembered one at start, a pick, a change in the settings.
  pub fn send_audio_choices(&self) {
    for kind in AudioKind::ALL {
      let (Some(id), sent) = (self.audio_id(kind).try_get_untracked(), self.sent_audio(kind)) else {
        return;
      };
      if sent.try_with_value(|sent| *sent == id) != Some(false) {
        continue;
      }
      sent.set_value(id.clone());
      self.emit(kind.event(id));
    }
  }

  /// The system made another device its default while the call follows it: the call opens the
  /// default again, which is that device now.
  pub fn reopen_audio(&self, kind: AudioKind) {
    if let Some(id) = self.audio_id(kind).try_get_untracked() {
      self.emit(kind.event(id));
    }
  }

  fn emit_in_call(&self, event: CallEvent) {
    if self.phase.get_untracked() == CallPhase::Active {
      self.emit(event);
    }
  }

  /// Starts sharing (with the sound if the user chose so) or stops.
  pub fn set_screen_share(&self, is_sharing: bool) {
    self.is_sharing_screen.set(is_sharing);
    if is_sharing {
      self.emit(CallEvent::StartScreenShare {
        has_sound: self.share_sound.get_untracked(),
        mode: self.screen_mode.get_untracked(),
        resolution: self.screen_resolution.get_untracked(),
      });
    } else {
      self.emit(CallEvent::StopScreenShare);
    }
  }

  /// The quality picked for another device's video in this call; Auto unless one was picked.
  pub fn video_quality(&self, stream_id: MediaStreamId) -> VideoQuality {
    self
      .video_qualities
      .with(|qualities| qualities.get(&stream_id).copied())
      .unwrap_or_default()
  }

  /// The user picked how sharp another device's video comes (#967); kept for this call.
  pub fn set_video_quality(&self, stream_id: MediaStreamId, quality: VideoQuality) {
    self.video_qualities.update(|qualities| {
      match quality.max_lines() {
        Some(_) => qualities.insert(stream_id, quality),
        None => qualities.remove(&stream_id),
      };
    });
    self.emit_in_call(CallEvent::VideoQuality { stream_id, quality });
  }

  /// Stops ringing for an incoming call on this device.
  pub fn decline_incoming(&self) {
    if let Some(incoming) = self.incoming.get_untracked() {
      self.incoming.set(None);
      self.emit(CallEvent::Decline {
        conversation: incoming.conversation,
        call: incoming.call,
      });
    }
  }

  /// Opens the pre-join screen for a conversation.
  pub fn prepare(&self, request: CallRequest, with_video: bool) {
    self.is_camera_on.set(with_video);
    self.maybe_request.set(Some(request));
    self.phase.set(CallPhase::PreJoin);
  }

  /// Joins without a pre-join screen (huddles, accepted incoming calls).
  pub fn join(&self, request: CallRequest) {
    self.maybe_request.set(Some(request));
    self.enter();
  }

  /// The account is in this call on another device: joins next to it with the microphone muted,
  /// so the two don't echo each other.
  pub fn join_alongside(&self, request: CallRequest) {
    self.is_mic_on.set(false);
    self.join(request);
  }

  /// The account is in this call on another device: joins and takes the call over, so the other
  /// device leaves.
  pub fn join_and_take_over(&self, request: CallRequest) {
    self.join(request);
    self.emit(CallEvent::MoveHere);
  }

  /// Shows a call the media layer is already in: this page is new (the desktop shell keeps the call
  /// when the page reloads, or when its web process died, #824). Nothing goes to the media layer: it
  /// keeps the call as it is, and this state follows it.
  pub fn resume(&self, active: &ActiveCall) {
    self.maybe_request.set(Some(CallRequest {
      conversation: active.conversation,
      kind: active.kind,
    }));
    self.is_minimized.set(active.kind == CallKind::Huddle);
    self.is_mic_on.set(!active.is_muted);
    self.is_deafened.set(active.is_deafened);
    self.is_camera_on.set(active.is_camera_on);
    self.has_hand_raised.set(active.is_hand_raised);
    self.is_sharing_screen.set(active.is_sharing_screen);
    self.effect.set(active.background);
    self.has_ended.set(false);
    self.incoming.set(None);
    self.resume_clock(active.maybe_joined_at, crate::clock::now_ms());
    self.phase.set(CallPhase::Active);
  }

  /// Leaves the pre-join screen and enters the call.
  pub fn enter(&self) {
    let is_huddle = self
      .maybe_request
      .get_untracked()
      .is_some_and(|request| request.kind == CallKind::Huddle);
    self.is_minimized.set(is_huddle);
    self.is_sharing_screen.set(false);
    self.has_hand_raised.set(false);
    self.is_deafened.set(false);
    self.has_ended.set(false);
    self.start_clock();
    self.phase.set(CallPhase::Active);
    if let Some(request) = self.maybe_request.get_untracked() {
      // Until the media is secured (call_screen.rs).
      crate::perf::begin_pending(crate::perf::PerfOperation::CallSetup, "");
      // The media layer starts as chosen, in one action (#453): a muted microphone stays muted
      // from the first frame (also when a call moves on into a meeting room), and the camera
      // starts with the call. The phone button joins with the camera off and never asks for it.
      self.emit(CallEvent::Join {
        request,
        media: JoinMedia {
          is_muted: !self.is_mic_on.get_untracked(),
          is_camera_on: self.is_camera_on.get_untracked(),
        },
      });
      // Without audio: nothing from the others plays either, from the start of the call.
      if self.uses_no_audio.get_untracked() {
        self.set_deafened(true);
      }
    }
  }

  /// The call ended for both (the other side of a 1:1 call left, #997): "Call ended" shows for a
  /// moment, then the call screen closes as on leaving. A new call started meanwhile stays.
  pub fn show_ended(&self) {
    self.has_ended.set(true);
    let call = *self;
    set_timeout(
      move || {
        if call.has_ended.try_get_untracked().unwrap_or(false) {
          call.leave();
        }
      },
      CALL_ENDED_SHOWN,
    );
  }

  pub fn leave(&self) {
    let was_active = self.phase.get_untracked() == CallPhase::Active;
    self.has_ended.set(false);
    self.phase.set(CallPhase::Idle);
    self.maybe_request.set(None);
    self.is_sharing_screen.set(false);
    self.has_hand_raised.set(false);
    self.is_chat_open.set(false);
    self.video_qualities.set(HashMap::new());
    self.maybe_quality_menu.set(None);
    self.is_audio_menu_open.set(false);
    self.maybe_audio_offer.set(None);
    self.joined_at.set_value(None);
    self.elapsed_ms.set(None);
    self.is_end_for_everyone_asked.set(false);
    self.is_leave_asked.set(false);
    if was_active {
      self.emit(CallEvent::Leave);
    }
  }

  /// When this device entered the call (wall clock), the start of [`CallState::elapsed_ms`];
  /// `None` outside a call. Not reactive: read it where `elapsed_ms` is tracked.
  pub fn joined_at(&self) -> Option<TimestampMs> {
    self.joined_at.try_get_value().flatten()
  }

  /// Starts counting the call's duration; a call that is already running (it moves on into a
  /// meeting room) keeps its count.
  fn start_clock(&self) {
    if self.phase.get_untracked() == CallPhase::Active && self.joined_at.get_value().is_some() {
      return;
    }
    let now = crate::clock::now_ms();
    self.joined_at.set_value(Some(now));
    self.elapsed_ms.set(Some(0));
  }

  /// Counts the duration of a call this page shows but didn't join (#824): from when the media
  /// layer says this device joined (#1329), so a reloaded page goes on where the last one was.
  /// A shell that doesn't say starts the count at `now_ms`.
  fn resume_clock(&self, maybe_joined_at: Option<TimestampMs>, now_ms: TimestampMs) {
    let joined_at = maybe_joined_at.unwrap_or(now_ms);
    self.joined_at.set_value(Some(joined_at));
    self.elapsed_ms.set(Some(elapsed_ms(joined_at, now_ms)));
  }

  /// Brings [`CallState::elapsed_ms`] up to `now_ms`.
  fn tick(&self, now_ms: TimestampMs) {
    if let Some(joined_at) = self.joined_at.try_get_value().flatten() {
      self.elapsed_ms.try_set(Some(elapsed_ms(joined_at, now_ms)));
    }
  }

  /// Whether a call screen (the pre-join screen or the call itself) covers the app: what the app
  /// shows below it is out of sight, so its messages don't count as read (#936).
  pub fn covers_app(&self) -> bool {
    match self.phase.get() {
      CallPhase::PreJoin => true,
      CallPhase::Active => !self.is_minimized.get(),
      CallPhase::Idle => false,
    }
  }

  pub fn is_in_call_for(&self, conversation: ConversationId) -> bool {
    self.phase.get() == CallPhase::Active
      && self
        .maybe_request
        .get()
        .is_some_and(|request| request.conversation == conversation)
  }
}

impl Default for CallState {
  fn default() -> Self {
    Self::new()
  }
}

/// The camera after `current_id` in the list, wrapping around. A `current_id` that isn't listed
/// (nothing chosen yet: the system default) counts as the first, so the flip lands on the second.
pub fn next_camera<'a>(cameras: &'a [MediaDevice], current_id: &str) -> Option<&'a MediaDevice> {
  if cameras.len() < 2 {
    return None;
  }
  let current = cameras
    .iter()
    .position(|camera| camera.id == current_id)
    .unwrap_or(0);
  cameras.get((current + 1) % cameras.len())
}

/// Whether a camera faces away from the user, judged by its label (browsers give no facing
/// without opening it): "Back Camera" (iOS), "camera2 0, facing back" (Android), "environment".
/// Such a camera is shown unmirrored; only the front camera is mirrored like a mirror.
pub fn is_rear_camera(label: &str) -> bool {
  let label = label.to_lowercase();
  ["back", "rear", "environment", "hinten", "rück"]
    .iter()
    .any(|word| label.contains(word))
}

/// Whether the camera chosen for the call faces away from the user; the system default (nothing
/// chosen) counts as the first one listed.
pub fn selected_camera_is_rear(cameras: &[MediaDevice], selected_id: &str) -> bool {
  cameras
    .iter()
    .find(|camera| camera.id == selected_id)
    .or(cameras.first())
    .is_some_and(|camera| is_rear_camera(&camera.label))
}

/// Why a call that broke off couldn't be resumed (issue #427): with the chat server still
/// connected, the call server went away (restarted or crashed, and not back within the reconnect
/// grace period); otherwise this device's own connection broke.
pub fn lost_call_failure(maybe_connection: Option<CoreConnection>) -> CallFailure {
  match maybe_connection {
    Some(CoreConnection::Connected | CoreConnection::Slow) => CallFailure::ServerLost,
    _ => CallFailure::ConnectionLost,
  }
}

#[cfg(test)]
mod tests {
  use std::cell::RefCell;
  use std::sync::Arc;
  use std::sync::atomic::{AtomicU32, Ordering};

  use teamcraft_client_api::model::id_from_raw;

  use super::*;

  #[test]
  fn flipping_cycles_through_the_cameras() {
    let cameras = [
      camera("a", "Front Camera"),
      camera("b", "Back Camera"),
      camera("c", "USB"),
    ];
    assert_eq!(next_camera(&cameras, "a").map(|c| c.id.as_str()), Some("b"));
    assert_eq!(next_camera(&cameras, "c").map(|c| c.id.as_str()), Some("a"));
    assert_eq!(next_camera(&cameras, "").map(|c| c.id.as_str()), Some("b"));
    assert_eq!(next_camera(&cameras[..1], "a"), None);
    assert_eq!(next_camera(&[], ""), None);
  }

  #[test]
  fn rear_cameras_are_recognised_by_label() {
    assert!(is_rear_camera("Back Camera"));
    assert!(is_rear_camera("camera2 0, facing back"));
    assert!(is_rear_camera("Rückkamera"));
    assert!(!is_rear_camera("Front Camera"));
    assert!(!is_rear_camera("camera2 1, facing front"));
    assert!(!is_rear_camera(""));
  }

  #[test]
  fn a_lost_call_blames_the_call_server_only_while_the_chat_server_is_connected() {
    let offline = CoreConnection::Offline {
      retry_at_ms: 0,
      maybe_interception: None,
    };

    assert_eq!(
      lost_call_failure(Some(CoreConnection::Connected)),
      CallFailure::ServerLost
    );
    assert_eq!(lost_call_failure(Some(offline)), CallFailure::ConnectionLost);
    assert_eq!(
      lost_call_failure(Some(CoreConnection::Connecting)),
      CallFailure::ConnectionLost
    );
    assert_eq!(lost_call_failure(None), CallFailure::ConnectionLost);
  }

  /// #936: the app is out of sight below the pre-join screen and the call, not below a minimized
  /// call; leaving the call closes its chat panel.
  #[test]
  fn call_screens_cover_the_app_and_leaving_closes_the_chat() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      let covers = || untrack(|| call.covers_app());
      assert!(!covers());
      call.phase.set(CallPhase::PreJoin);
      assert!(covers());
      call.phase.set(CallPhase::Active);
      assert!(covers());
      call.is_minimized.set(true);
      assert!(!covers());
      call.is_chat_open.set(true);
      call.leave();
      assert!(!covers());
      assert!(!call.is_chat_open.get_untracked());
    });
  }

  /// #967: a quality picked for another person's video goes to the backend and holds for the
  /// call; Auto is no entry, and leaving forgets the picks and closes the menu.
  #[test]
  fn a_picked_video_quality_reaches_the_backend_and_holds_for_the_call() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      let events = Rc::new(RefCell::new(Vec::new()));
      let seen = events.clone();
      call.set_handler(move |event| seen.borrow_mut().push(event));
      call.phase.set(CallPhase::Active);
      let stream_id = MediaStreamId(9);
      assert_eq!(untrack(|| call.video_quality(stream_id)), VideoQuality::Auto);
      call.set_video_quality(stream_id, VideoQuality::Lines(360));
      assert_eq!(
        untrack(|| call.video_quality(stream_id)),
        VideoQuality::Lines(360)
      );
      call.set_video_quality(stream_id, VideoQuality::Auto);
      assert!(
        call
          .video_qualities
          .with_untracked(|qualities| qualities.is_empty())
      );
      assert_eq!(
        *events.borrow(),
        vec![
          CallEvent::VideoQuality {
            stream_id,
            quality: VideoQuality::Lines(360)
          },
          CallEvent::VideoQuality {
            stream_id,
            quality: VideoQuality::Auto
          }
        ]
      );
      call.set_video_quality(stream_id, VideoQuality::Lines(720));
      call.maybe_quality_menu.set(Some(stream_id));
      call.leave();
      assert!(
        call
          .video_qualities
          .with_untracked(|qualities| qualities.is_empty())
      );
      assert_eq!(call.maybe_quality_menu.get_untracked(), None);
    });
  }

  /// #824: a new page shows the call the shell kept: as it is, and without joining it again.
  #[test]
  fn resuming_shows_the_running_call_without_asking_the_media_layer() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      let events = Rc::new(RefCell::new(Vec::new()));
      let seen = events.clone();
      call.set_handler(move |event| seen.borrow_mut().push(event));
      let active = ActiveCall {
        conversation: id_from_raw(7),
        kind: CallKind::Direct,
        is_muted: true,
        is_deafened: true,
        is_secured: true,
        maybe_privacy_code: None,
        participants: Vec::new(),
        active_speakers: Vec::new(),
        is_camera_on: false,
        is_sharing_screen: true,
        background: BackgroundEffect::BlurLight,
        maybe_muted_by_host: None,
        maybe_screen_share_taken_over_by: None,
        screen_sound: ScreenShareSound::Off,
        is_reconnecting: false,
        reconnecting: Vec::new(),
        unverified: Vec::new(),
        is_on_limited_network: false,
        is_video_limited_by_device: false,
        is_video_held_for_voice: false,
        is_video_yielded_for_voice: false,
        is_own_capture_stalled: false,
        failed_audio_devices: Vec::new(),
        audio_stand_ins: Vec::new(),
        stalled_videos: Vec::new(),
        maybe_moved_to: None,
        maybe_joined_at: None,
        maybe_encryption_failure: None,
        recorders: Vec::new(),
        maybe_own_recording: None,
        reactions: Vec::new(),
        is_hand_raised: false,
        maybe_captions: None,
      };
      call.resume(&active);
      assert_eq!(call.phase.get_untracked(), CallPhase::Active);
      assert_eq!(
        call.maybe_request.get_untracked(),
        Some(CallRequest {
          conversation: id_from_raw(7),
          kind: CallKind::Direct,
        })
      );
      assert!(!call.is_mic_on.get_untracked());
      assert!(call.is_deafened.get_untracked());
      assert!(!call.is_camera_on.get_untracked());
      assert!(call.is_sharing_screen.get_untracked());
      assert_eq!(call.effect.get_untracked(), BackgroundEffect::BlurLight);
      assert!(!call.is_minimized.get_untracked());
      assert!(events.borrow().is_empty());
      // A shell that doesn't say when it joined: the count starts with this page.
      assert_eq!(call.elapsed_ms.get_untracked(), Some(0));
    });
  }

  #[test]
  fn the_call_clock_shows_minutes_and_seconds_then_hours() {
    assert_eq!(call_clock(0), "00:00");
    assert_eq!(call_clock(999), "00:00");
    assert_eq!(call_clock(247_000), "04:07");
    assert_eq!(call_clock(3_599_999), "59:59");
    assert_eq!(call_clock(3_723_000), "1:02:03");
    assert_eq!(call_clock(36_000_000), "10:00:00");
  }

  /// #1329: a reloaded page counts the call's duration from when this device joined it, as the
  /// shell kept it, not from the reload; the tray's call header reads the same count.
  #[test]
  fn resuming_counts_from_when_the_device_joined() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      call.set_handler(|_| {});
      let now = crate::clock::now_ms();
      let joined_at = now - 95_000;
      let active = ActiveCall {
        maybe_joined_at: Some(joined_at),
        ..resumable_call()
      };
      call.resume(&active);
      assert_eq!(call.elapsed_ms.get_untracked(), Some(95_000));
      call.tick(now + 5_000);
      assert_eq!(call.elapsed_ms.get_untracked(), Some(100_000));
      // The next snapshot's resume (the same call) keeps the start.
      call.resume(&active);
      call.tick(now + 6_000);
      assert_eq!(call.elapsed_ms.get_untracked(), Some(101_000));
      // A start ahead of this computer's clock counts as no time.
      call.resume(&ActiveCall {
        maybe_joined_at: Some(now + 60_000),
        ..resumable_call()
      });
      assert_eq!(call.elapsed_ms.get_untracked(), Some(0));
      call.leave();
      assert_eq!(call.elapsed_ms.get_untracked(), None);
    });
  }

  fn resumable_call() -> ActiveCall {
    ActiveCall {
      conversation: id_from_raw(7),
      kind: CallKind::Group,
      is_muted: false,
      is_deafened: false,
      is_secured: true,
      maybe_privacy_code: None,
      participants: Vec::new(),
      active_speakers: Vec::new(),
      is_camera_on: false,
      is_sharing_screen: false,
      background: BackgroundEffect::None,
      maybe_muted_by_host: None,
      maybe_screen_share_taken_over_by: None,
      screen_sound: ScreenShareSound::Off,
      is_reconnecting: false,
      reconnecting: Vec::new(),
      unverified: Vec::new(),
      is_on_limited_network: false,
      is_video_limited_by_device: false,
      is_video_held_for_voice: false,
      is_video_yielded_for_voice: false,
      is_own_capture_stalled: false,
      failed_audio_devices: Vec::new(),
      audio_stand_ins: Vec::new(),
      stalled_videos: Vec::new(),
      maybe_moved_to: None,
      maybe_joined_at: None,
      maybe_encryption_failure: None,
      recorders: Vec::new(),
      maybe_own_recording: None,
      reactions: Vec::new(),
      is_hand_raised: false,
      maybe_captions: None,
    }
  }

  /// #453: the pre-join choice goes with the join, in one event; no camera action follows it.
  #[test]
  fn entering_joins_with_the_chosen_microphone_and_camera() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      let events = Rc::new(RefCell::new(Vec::new()));
      let seen = events.clone();
      call.set_handler(move |event| seen.borrow_mut().push(event));
      let request = CallRequest {
        conversation: id_from_raw(7),
        kind: CallKind::Group,
      };
      call.prepare(request, true);
      // Before joining, a toggle is only the choice the call starts with.
      call.set_muted(true);
      assert!(events.borrow().is_empty());
      call.enter();
      let joined = CallEvent::Join {
        request,
        media: JoinMedia {
          is_muted: true,
          is_camera_on: true,
        },
      };
      assert_eq!(*events.borrow(), vec![joined]);

      // The phone button: camera off, never asked for.
      call.leave();
      events.borrow_mut().clear();
      call.set_muted(false);
      call.prepare(request, false);
      call.enter();
      let joined = CallEvent::Join {
        request,
        media: JoinMedia::default(),
      };
      assert_eq!(*events.borrow(), vec![joined]);
    });
  }

  /// #819: a camera choice reaches the backend once, also when a setting and a pick both carry it,
  /// and a camera the backend already uses (its default, a stand-in) isn't sent back to it.
  #[test]
  fn a_camera_choice_reaches_the_backend_once() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      let events = Rc::new(RefCell::new(Vec::new()));
      let seen = events.clone();
      call.set_handler(move |event| seen.borrow_mut().push(event));

      // The remembered choice at start (the preferences set the signal).
      call.camera_id.set("iphone".into());
      call.send_camera_choice();
      call.send_camera_choice();
      assert_eq!(*events.borrow(), vec![CallEvent::CameraDevice("iphone".into())]);

      // The iPhone declined, the built-in camera stood in: shown, not sent back.
      events.borrow_mut().clear();
      call.show_camera_in_use("built-in".into());
      call.send_camera_choice();
      assert!(events.borrow().is_empty());
      assert_eq!(call.camera_id.get_untracked(), "built-in");

      // Picking the iPhone again tries it again.
      call.choose_camera("iphone".into());
      call.send_camera_choice();
      assert_eq!(*events.borrow(), vec![CallEvent::CameraDevice("iphone".into())]);

      // Nothing chosen: nothing to send.
      events.borrow_mut().clear();
      call.camera_id.set(String::new());
      call.send_camera_choice();
      assert!(events.borrow().is_empty());
    });
  }

  /// #986: a microphone or speakers choice reaches the backend once (an empty one is the system
  /// default, which the backend starts on), and a default that moved is opened again.
  #[test]
  fn an_audio_choice_reaches_the_backend_once() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      let events = Rc::new(RefCell::new(Vec::new()));
      let seen = events.clone();
      call.set_handler(move |event| seen.borrow_mut().push(event));

      // Nothing remembered: the backend is on the default already.
      call.send_audio_choices();
      assert!(events.borrow().is_empty());

      // The remembered microphone at start, then a pick in the call's menu: each once.
      call.microphone_id.set("usb".into());
      call.send_audio_choices();
      call.send_audio_choices();
      call.choose_audio(AudioKind::Speakers, "headset".into());
      assert_eq!(
        *events.borrow(),
        vec![
          CallEvent::Microphone("usb".into()),
          CallEvent::Speakers("headset".into())
        ]
      );

      // Back to the system default is a choice too.
      events.borrow_mut().clear();
      call.choose_audio(AudioKind::Microphone, String::new());
      assert_eq!(*events.borrow(), vec![CallEvent::Microphone(String::new())]);

      // The default moved: opened again although the choice is the same.
      events.borrow_mut().clear();
      call.reopen_audio(AudioKind::Microphone);
      assert_eq!(*events.borrow(), vec![CallEvent::Microphone(String::new())]);
    });
  }

  /// #986: a switch mid-call keeps the microphone muted: choosing a device sends no unmute.
  #[test]
  fn switching_the_microphone_keeps_it_muted() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      let events = Rc::new(RefCell::new(Vec::new()));
      let seen = events.clone();
      call.set_handler(move |event| seen.borrow_mut().push(event));
      call.phase.set(CallPhase::Active);
      call.set_muted(true);
      call.choose_audio(AudioKind::Microphone, "headset".into());
      assert!(!call.is_mic_on.get_untracked());
      assert_eq!(
        *events.borrow(),
        vec![CallEvent::Muted(true), CallEvent::Microphone("headset".into())]
      );
    });
  }

  mod audio_devices {
    use super::*;

    #[test]
    fn nothing_changes_on_the_first_or_an_unchanged_listing() {
      let listed = [camera("mic", "Built-in")];
      assert_eq!(audio_device_change(&[], &listed, "", remembered("")), None);
      assert_eq!(
        audio_device_change(&listed, &listed, "mic", remembered("mic")),
        None
      );
    }

    #[test]
    fn a_plugged_in_headset_is_offered_to_a_call_on_a_chosen_device() {
      let before = [camera("built-in", "MacBook Microphone")];
      let after = [
        camera("built-in", "MacBook Microphone"),
        camera("jabra", "Jabra Evolve"),
      ];
      assert_eq!(
        audio_device_change(&before, &after, "built-in", remembered("built-in")),
        Some(AudioDeviceChange::Appeared(camera("jabra", "Jabra Evolve")))
      );
    }

    /// #2708: a call on Windows' communications device follows it when Windows moves the role,
    /// and is named as the device it is now; a call on another device is not moved.
    #[test]
    fn a_call_on_the_communications_device_follows_it() {
      // The desktop: the default first, then the communications device named as the device.
      let before = [
        camera("speakers", "Speakers"),
        camera("communications", "Speakers"),
        camera("jabra", "Jabra Evolve"),
      ];
      let after = [
        camera("speakers", "Speakers"),
        camera("communications", "Jabra Evolve"),
        camera("jabra", "Jabra Evolve"),
      ];
      let comms = RememberedDevice {
        id: COMMUNICATIONS_ID,
        label: "Speakers",
      };
      assert_eq!(
        audio_device_change(&before, &after, COMMUNICATIONS_ID, comms),
        Some(AudioDeviceChange::CommunicationsMoved(camera(
          "jabra",
          "Jabra Evolve"
        )))
      );
      assert_eq!(
        audio_device_change(&before, &after, "", remembered("")),
        None,
        "the default stayed"
      );
      assert_eq!(
        audio_device_change(&before, &after, "jabra", remembered("jabra")),
        None
      );
      // Chrome renames its entry: the device is named as itself.
      let before = [
        camera("default", "Default - Speakers"),
        camera("communications", "Communications - Speakers"),
        camera("speakers", "Speakers"),
        camera("jabra", "Jabra Evolve"),
      ];
      let after = [
        camera("default", "Default - Speakers"),
        camera("communications", "Communications - Jabra Evolve"),
        camera("speakers", "Speakers"),
        camera("jabra", "Jabra Evolve"),
      ];
      assert_eq!(
        audio_device_change(&before, &after, COMMUNICATIONS_ID, comms),
        Some(AudioDeviceChange::CommunicationsMoved(camera(
          "jabra",
          "Jabra Evolve"
        )))
      );
    }

    /// #2708: the remembered communications device is found by its id only; its name is the
    /// device behind it, which isn't the choice.
    #[test]
    fn the_communications_device_is_never_matched_by_name() {
      let comms = RememberedDevice {
        id: COMMUNICATIONS_ID,
        label: "Jabra Evolve",
      };
      // A Mac (or a browser elsewhere) lists no communications device: the default stands in.
      let elsewhere = [
        camera("built-in", "MacBook Microphone"),
        camera("jabra", "Jabra Evolve"),
      ];
      assert_eq!(audio_in_use(&elsewhere, comms, &[]), AudioInUse::StandIn);
      let windows = [
        camera("built-in", "Microphone"),
        camera("communications", "Jabra Evolve"),
        camera("jabra", "Jabra Evolve"),
      ];
      assert_eq!(
        audio_in_use(&windows, comms, &[]),
        AudioInUse::Remembered(camera("communications", "Jabra Evolve"))
      );
    }

    #[test]
    fn a_call_on_the_system_default_follows_it() {
      // The desktop lists the default first; macOS made the headset the default.
      let before = [camera("built-in", "MacBook Microphone")];
      let after = [
        camera("jabra", "Jabra Evolve"),
        camera("built-in", "MacBook Microphone"),
      ];
      assert_eq!(
        audio_device_change(&before, &after, "", remembered("")),
        Some(AudioDeviceChange::DefaultMoved(camera("jabra", "Jabra Evolve")))
      );
      // Chrome keeps its "default" entry and renames it.
      let before = [
        camera("default", "Default - MacBook Microphone"),
        camera("built-in", "MacBook Microphone"),
      ];
      let after = [
        camera("default", "Default - Jabra Evolve"),
        camera("built-in", "MacBook Microphone"),
        camera("jabra", "Jabra Evolve"),
      ];
      // The device is named as itself, not as Chrome's stand-in.
      for chosen in ["", "default"] {
        assert_eq!(
          audio_device_change(&before, &after, chosen, remembered(chosen)),
          Some(AudioDeviceChange::DefaultMoved(camera("jabra", "Jabra Evolve"))),
          "{chosen:?}"
        );
      }
      // The default stayed: the new device is offered instead.
      let after = [
        camera("default", "Default - MacBook Microphone"),
        camera("built-in", "MacBook Microphone"),
        camera("jabra", "Jabra Evolve"),
      ];
      assert_eq!(
        audio_device_change(&before, &after, "", remembered("")),
        Some(AudioDeviceChange::Appeared(camera("jabra", "Jabra Evolve")))
      );
    }

    #[test]
    fn the_device_in_use_unplugged_gives_way_to_the_default() {
      let before = [
        camera("built-in", "MacBook Microphone"),
        camera("jabra", "Jabra Evolve"),
      ];
      let after = [camera("built-in", "MacBook Microphone")];
      assert_eq!(
        audio_device_change(&before, &after, "jabra", remembered("jabra")),
        Some(AudioDeviceChange::Gone {
          gone: camera("jabra", "Jabra Evolve"),
          maybe_default: Some(camera("built-in", "MacBook Microphone")),
        })
      );
      // The last one gone: no default left.
      assert_eq!(
        audio_device_change(&after, &[], "built-in", remembered("built-in")),
        Some(AudioDeviceChange::Gone {
          gone: camera("built-in", "MacBook Microphone"),
          maybe_default: None,
        })
      );
      // Another device unplugged changes nothing for the call.
      assert_eq!(
        audio_device_change(&before, &after, "built-in", remembered("built-in")),
        None
      );
    }

    #[test]
    fn a_choice_that_was_not_listed_counts_as_the_default() {
      // Remembered from another computer: the backend opened the default instead.
      let before = [camera("built-in", "MacBook Microphone")];
      let after = [
        camera("jabra", "Jabra Evolve"),
        camera("built-in", "MacBook Microphone"),
      ];
      assert_eq!(
        audio_device_change(&before, &after, "elsewhere", remembered("elsewhere")),
        Some(AudioDeviceChange::DefaultMoved(camera("jabra", "Jabra Evolve")))
      );
    }

    #[test]
    fn a_remembered_device_is_used_only_while_it_is_connected() {
      let airpods = camera("airpods", "AirPods");
      let devices = [camera("built-in", "MacBook Microphone"), airpods.clone()];
      let in_use = audio_in_use(&devices, remembered("airpods"), &[]);
      assert_eq!(in_use, AudioInUse::Remembered(airpods));
      assert_eq!(in_use.id(remembered("airpods")), "airpods");
      // Turned off or out of range: the system default stands in, nothing fails.
      let without = [camera("built-in", "MacBook Microphone")];
      let in_use = audio_in_use(&without, remembered("airpods"), &[]);
      assert_eq!(in_use, AudioInUse::StandIn);
      assert_eq!(in_use.id(remembered("airpods")), "");
      // The system default, ours or a browser's, is always there.
      assert_eq!(
        audio_in_use(&without, remembered(""), &[]),
        AudioInUse::SystemDefault
      );
      let in_use = audio_in_use(&without, remembered("default"), &[]);
      assert_eq!(in_use, AudioInUse::SystemDefault);
      assert_eq!(in_use.id(remembered("default")), "default");
    }

    #[test]
    fn a_remembered_device_back_under_another_id_is_found_by_its_name() {
      let named = RememberedDevice {
        id: "bluez-old",
        label: "AirPods",
      };
      let devices = [
        camera("built-in", "MacBook Microphone"),
        camera("bluez-new", "AirPods"),
      ];
      let in_use = audio_in_use(&devices, named, &[]);
      assert_eq!(in_use, AudioInUse::Remembered(camera("bluez-new", "AirPods")));
      assert_eq!(in_use.id(named), "bluez-new");
      // A browser's stand-in of the same name is no match.
      let browser = [
        camera("default", "AirPods"),
        camera("built-in", "MacBook Microphone"),
      ];
      assert_eq!(audio_in_use(&browser, named, &[]), AudioInUse::StandIn);
      // Without a name only the id counts.
      assert_eq!(
        audio_in_use(&devices, remembered("bluez-old"), &[]),
        AudioInUse::StandIn
      );
    }

    #[test]
    fn a_listed_device_that_did_not_respond_is_not_used() {
      // macOS still lists the AirPods while they are with the phone; the call found it out.
      let airpods = camera("airpods", "AirPods");
      let devices = [camera("built-in", "MacBook Microphone"), airpods.clone()];
      let in_use = audio_in_use(&devices, remembered("airpods"), &["airpods".to_owned()]);
      assert_eq!(in_use, AudioInUse::NotResponding(airpods));
      assert_eq!(in_use.id(remembered("airpods")), "");
    }

    #[test]
    fn an_unknown_listing_keeps_the_remembered_device() {
      // Not listed yet, or a browser that names devices only with permission.
      assert_eq!(audio_in_use(&[], remembered("airpods"), &[]), AudioInUse::Unknown);
      let unnamed = [camera("", ""), camera("", "")];
      let in_use = audio_in_use(&unnamed, remembered("airpods"), &[]);
      assert_eq!(in_use, AudioInUse::Unknown);
      assert_eq!(in_use.id(remembered("airpods")), "airpods");
    }

    #[test]
    fn the_remembered_device_back_is_used_again() {
      let before = [camera("built-in", "MacBook Microphone")];
      let after = [
        camera("airpods", "AirPods"),
        camera("built-in", "MacBook Microphone"),
      ];
      // The default stood in for the AirPods; macOS makes them the default again as they come.
      assert_eq!(
        audio_device_change(&before, &after, "", remembered("airpods")),
        Some(AudioDeviceChange::Returned(camera("airpods", "AirPods")))
      );
      // Also when the system keeps its default.
      let after = [
        camera("built-in", "MacBook Microphone"),
        camera("airpods", "AirPods"),
      ];
      assert_eq!(
        audio_device_change(&before, &after, "", remembered("airpods")),
        Some(AudioDeviceChange::Returned(camera("airpods", "AirPods")))
      );
      // Another device that comes is only offered.
      assert_eq!(
        audio_device_change(&before, &after, "", remembered("jabra")),
        Some(AudioDeviceChange::Appeared(camera("airpods", "AirPods")))
      );
    }

    #[test]
    fn a_device_lost_mid_call_and_back_follows_the_remembered_choice() {
      let with = [
        camera("built-in", "MacBook Microphone"),
        camera("airpods", "AirPods"),
      ];
      let without = [camera("built-in", "MacBook Microphone")];
      // Lost: the call learns it, and the default stands in.
      assert_eq!(
        audio_device_change(&with, &without, "airpods", remembered("airpods")),
        Some(AudioDeviceChange::Gone {
          gone: camera("airpods", "AirPods"),
          maybe_default: Some(camera("built-in", "MacBook Microphone")),
        })
      );
      assert_eq!(
        audio_in_use(&without, remembered("airpods"), &[]).id(remembered("airpods")),
        ""
      );
      // Back: the call goes back to it.
      assert_eq!(
        audio_device_change(&without, &with, "", remembered("airpods")),
        Some(AudioDeviceChange::Returned(camera("airpods", "AirPods")))
      );
      assert_eq!(
        audio_in_use(&with, remembered("airpods"), &[]).id(remembered("airpods")),
        "airpods"
      );
    }

    #[test]
    fn the_default_changing_while_it_stands_in_is_followed() {
      // The remembered device stays away; the system switched its default meanwhile.
      let before = [camera("built-in", "MacBook Microphone")];
      let after = [
        camera("usb", "USB Microphone"),
        camera("built-in", "MacBook Microphone"),
      ];
      assert_eq!(
        audio_device_change(&before, &after, "", remembered("airpods")),
        Some(AudioDeviceChange::DefaultMoved(camera("usb", "USB Microphone")))
      );
      assert_eq!(
        audio_in_use(&after, remembered("airpods"), &[]),
        AudioInUse::StandIn
      );
    }

    #[test]
    fn following_the_devices_sends_the_device_in_use_once_and_keeps_the_choice() {
      let owner = Owner::new();
      owner.with(|| {
        let call = CallState::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&events);
        call.set_handler(move |event| seen.borrow_mut().push(event));
        let prefs = RwSignal::new(crate::prefs::Preferences::default());
        prefs
          .update(|prefs| AudioKind::Microphone.remember(&mut prefs.calls, "airpods".into(), String::new()));
        // The remembered choice at start, as the app sends it.
        call.microphone_id.set("airpods".into());
        call.send_audio_choices();
        let listing = |microphones: Vec<MediaDevice>| MediaDevices {
          microphones,
          ..MediaDevices::default()
        };
        let without = listing(vec![camera("built-in", "MacBook Microphone")]);
        let with = listing(vec![
          camera("built-in", "MacBook Microphone"),
          camera("airpods", "AirPods"),
        ]);
        call.follow_audio_devices(prefs, &without);
        call.follow_audio_devices(prefs, &without);
        assert_eq!(call.microphone_id.get_untracked(), "");
        assert_eq!(
          prefs.get_untracked().calls.microphone_id,
          "airpods",
          "the choice stays"
        );
        call.follow_audio_devices(prefs, &with);
        assert_eq!(call.microphone_id.get_untracked(), "airpods");
        assert_eq!(
          prefs.get_untracked().calls.microphone_label,
          "AirPods",
          "named once listed"
        );
        // Listed but not responding: the default until it is picked again.
        call.mark_audio_not_responding("airpods", &with);
        call.follow_audio_devices(prefs, &with);
        assert_eq!(call.microphone_id.get_untracked(), "");
        call.choose_audio_device(AudioKind::Microphone, "airpods".into(), prefs);
        call.follow_audio_devices(prefs, &with);
        assert_eq!(call.microphone_id.get_untracked(), "airpods");
        // Silent again; then macOS switches the AirPods over to this Mac and makes them its
        // default: they are used again, without a pick.
        call.mark_audio_not_responding("airpods", &with);
        call.follow_audio_devices(prefs, &with);
        assert_eq!(call.microphone_id.get_untracked(), "");
        let switched_over = listing(vec![
          camera("airpods", "AirPods"),
          camera("built-in", "MacBook Microphone"),
        ]);
        call.follow_audio_devices(prefs, &switched_over);
        assert_eq!(call.microphone_id.get_untracked(), "airpods");
        assert_eq!(
          *events.borrow(),
          vec![
            CallEvent::Microphone("airpods".into()),
            CallEvent::Microphone(String::new()),
            CallEvent::Microphone("airpods".into()),
            CallEvent::Microphone(String::new()),
            CallEvent::Microphone("airpods".into()),
            CallEvent::Microphone(String::new()),
            CallEvent::Microphone("airpods".into()),
          ]
        );
      });
    }

    #[test]
    fn the_menu_starts_with_the_system_default_and_checks_the_device_in_use() {
      let devices = [
        camera("built-in", "MacBook Microphone"),
        camera("jabra", "Jabra Evolve"),
      ];
      let checked = |entries: Vec<AudioMenuEntry>| {
        entries
          .into_iter()
          .filter(|entry| entry.is_checked)
          .map(|entry| entry.id)
          .collect::<Vec<_>>()
      };
      let entries = audio_menu_entries(&devices, "");
      assert_eq!(entries.len(), 3);
      assert!(entries[0].role == AudioEntryRole::SystemDefault && entries[0].id.is_empty());
      assert_eq!(entries[0].label, "MacBook Microphone");
      assert_eq!(checked(entries), vec![String::new()]);
      assert_eq!(
        checked(audio_menu_entries(&devices, "jabra")),
        vec!["jabra".to_owned()]
      );
      // Unplugged: the call is on the default.
      assert_eq!(checked(audio_menu_entries(&devices, "gone")), vec![String::new()]);
      // Chrome's own default entry stands for the system default; nothing is added.
      let browser = [
        camera("default", "Default - MacBook Microphone"),
        camera("communications", "Communications - MacBook Microphone"),
        camera("built-in", "MacBook Microphone"),
      ];
      let entries = audio_menu_entries(&browser, "");
      assert_eq!(
        entries.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(),
        vec!["default", "communications", "built-in"]
      );
      assert_eq!(entries[0].role, AudioEntryRole::SystemDefault);
      // Chrome's communications entry, named after the device it is (#2708).
      assert_eq!(entries[1].role, AudioEntryRole::Communications);
      assert_eq!(entries[1].label, "MacBook Microphone");
      assert_eq!(checked(entries), vec!["default".to_owned()]);
      assert_eq!(
        checked(audio_menu_entries(&browser, "built-in")),
        vec!["built-in".to_owned()]
      );
      // No device at all: only the default.
      assert_eq!(audio_menu_entries(&[], "").len(), 1);
      // The desktop on Windows (#2708): the communications device follows the system default.
      let windows = [
        camera("speakers", "Speakers"),
        camera("jabra", "Jabra Evolve"),
        camera("communications", "Jabra Evolve"),
      ];
      let entries = audio_menu_entries(&windows, COMMUNICATIONS_ID);
      assert_eq!(
        entries
          .iter()
          .map(|entry| (entry.id.as_str(), entry.role))
          .collect::<Vec<_>>(),
        vec![
          ("", AudioEntryRole::SystemDefault),
          ("communications", AudioEntryRole::Communications),
          ("speakers", AudioEntryRole::Device),
          ("jabra", AudioEntryRole::Device),
        ]
      );
      assert_eq!(entries[1].label, "Jabra Evolve");
      assert_eq!(checked(entries), vec!["communications".to_owned()]);
    }
  }

  fn remembered(id: &str) -> RememberedDevice<'_> {
    RememberedDevice { id, label: "" }
  }

  fn camera(id: &str, label: &str) -> MediaDevice {
    MediaDevice {
      id: id.into(),
      label: label.into(),
    }
  }

  /// Issue #399: the effect picker's effect emitted, the handler read the backend, and the
  /// backend's change notification re-ran the effect, which emitted again, forever.
  #[test]
  fn a_computation_that_emits_does_not_track_what_the_handler_reads() {
    let owner = Owner::new();
    owner.with(|| {
      let call = CallState::new();
      let backend_revision = RwSignal::new(0_u32);
      call.set_handler(move |_| {
        backend_revision.get();
      });
      let runs = Arc::new(AtomicU32::new(0));
      let counted = runs.clone();
      let emitting = Memo::new(move |_| {
        counted.fetch_add(1, Ordering::Relaxed);
        call.emit(CallEvent::Effect(call.effect.get()));
      });
      emitting.get();
      backend_revision.set(1);
      emitting.get();
      assert_eq!(
        runs.load(Ordering::Relaxed),
        1,
        "a backend change re-ran the emitting computation"
      );
      call.effect.set(BackgroundEffect::BlurLight);
      emitting.get();
      assert_eq!(
        runs.load(Ordering::Relaxed),
        2,
        "the computation's own input still re-runs it"
      );
    });
  }
}
