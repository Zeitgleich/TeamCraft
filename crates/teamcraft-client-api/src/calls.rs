//! View models and session state for calls, huddles and the pre-join screen. Media itself lives in
//! `teamcraft-media`; these types only describe what the UI shows and lets the user pick.

use serde::{Deserialize, Serialize};
use teamcraft_proto::{
  BackgroundId, CallBackgroundMode, CallId, CallReaction, CallRosterEntry, OrgBackgroundId,
};
pub use teamcraft_proto::{ScreenContentMode, ScreenShareResolution};

use crate::failure::{ActionFailure, CallFailure, FailureKind};
use crate::model::{ConversationId, TimestampMs, UserId};

/// What kind of call a conversation is joined in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallKind {
  /// Ring-style 1:1 call from a DM.
  Direct,
  /// Group call in a group DM or channel.
  Group,
  /// Drop-in audio room in a channel; the UI stays in the channel while it runs.
  Huddle,
}

/// Arrangement of the tiles in the call screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallLayout {
  Gallery,
  ActiveSpeaker,
}

impl CallLayout {
  pub fn slug(self) -> &'static str {
    match self {
      Self::Gallery => "gallery",
      Self::ActiveSpeaker => "speaker",
    }
  }
}

/// How the desktop page shows call video, as far as its webview can be trusted with it (#824). In
/// order of what is left: each step takes more away after a crash of the web process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebviewVideoMode {
  /// WebCodecs where it decodes the track, JPEG images from the shell where it doesn't.
  Automatic,
  /// JPEG images from the shell for every track: no WebCodecs in the page.
  Images,
  /// No video in the page; the call goes on without its pictures.
  Off,
}

/// Background shown behind the user's camera image (applied on the device, before encoding).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundEffect {
  #[default]
  None,
  BlurLight,
  BlurStrong,
  Preset(BackgroundPreset),
  /// One of the user's own pictures ([`BackgroundImageInfo`]).
  Custom(BackgroundId),
  /// One of the organization's pictures ([`OrgBackgrounds`]).
  Org(OrgBackgroundId),
}

/// The organization's call backgrounds and the rule for them (admin.md §3.5), from the
/// owner-signed policy the client verified.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgBackgrounds {
  pub mode: CallBackgroundMode,
  /// Whether guests are exempt (shown to admins; `applies_to_me` already accounts for it).
  #[serde(default = "is_exempt_by_default")]
  pub guests_exempt: bool,
  /// In the order the picker shows them (before presets and own pictures).
  pub images: Vec<OrgBackgroundInfo>,
  #[serde(default)]
  pub maybe_default: Option<OrgBackgroundId>,
  /// Whether the rule applies to the signed-in user (guests may be exempt).
  pub applies_to_me: bool,
}

/// What an owner sets for the organization's backgrounds (the pictures themselves are added and
/// removed one by one).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgBackgroundRule {
  pub mode: CallBackgroundMode,
  #[serde(default)]
  pub maybe_default: Option<OrgBackgroundId>,
  pub guests_exempt: bool,
  /// The pictures in their new order (all of them, each once).
  pub order: Vec<OrgBackgroundId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgBackgroundInfo {
  pub id: OrgBackgroundId,
  pub name: String,
}

fn is_exempt_by_default() -> bool {
  true
}

impl Default for OrgBackgrounds {
  fn default() -> Self {
    Self {
      mode: CallBackgroundMode::Free,
      guests_exempt: true,
      images: Vec::new(),
      maybe_default: None,
      applies_to_me: false,
    }
  }
}

impl OrgBackgrounds {
  /// The rule that applies to this user; a mode this client doesn't know is treated as
  /// `org_only` (restrictive, but leaves blur and no background).
  pub fn rule(&self) -> CallBackgroundMode {
    match &self.mode {
      _ if !self.applies_to_me => CallBackgroundMode::Free,
      CallBackgroundMode::Unknown(_) => CallBackgroundMode::OrgOnly,
      mode => mode.clone(),
    }
  }

  /// Whether the picker may offer `effect`.
  pub fn allows(&self, effect: BackgroundEffect) -> bool {
    let is_listed = |id: OrgBackgroundId| self.images.iter().any(|image| image.id == id);
    match (self.rule(), effect) {
      (_, BackgroundEffect::Org(id)) => is_listed(id),
      (CallBackgroundMode::Required, _) => false,
      (CallBackgroundMode::OrgOnly, effect) => {
        matches!(
          effect,
          BackgroundEffect::None | BackgroundEffect::BlurLight | BackgroundEffect::BlurStrong
        )
      },
      _ => true,
    }
  }

  /// Whether the camera may only send with an organization background behind the person.
  pub fn is_required(&self) -> bool {
    self.rule() == CallBackgroundMode::Required
  }

  /// What the camera uses when the user asked for `requested`: the request if allowed, else the
  /// default organization background (or the first one if a background is required), else none.
  pub fn effective(&self, requested: BackgroundEffect) -> BackgroundEffect {
    if self.allows(requested) {
      return requested;
    }
    let fallback = self
      .maybe_default
      .filter(|id| self.images.iter().any(|image| image.id == *id))
      .or_else(|| {
        self
          .is_required()
          .then(|| self.images.first().map(|image| image.id))
          .flatten()
      });
    fallback.map_or(BackgroundEffect::None, BackgroundEffect::Org)
  }

  /// How the camera starts when the user asked for `requested`: under a required background only
  /// with one of the organization's pictures applied, else with the allowed effect where this
  /// device can apply it and without one where it can't.
  pub fn camera_background(&self, requested: BackgroundEffect, can_apply_effects: bool) -> CameraBackground {
    match (self.effective(requested), self.is_required()) {
      (BackgroundEffect::Org(id), true) if can_apply_effects => {
        CameraBackground::Effect(BackgroundEffect::Org(id))
      },
      (_, true) => CameraBackground::Refused,
      (BackgroundEffect::None, false) => CameraBackground::Plain,
      (_, false) if !can_apply_effects => CameraBackground::Plain,
      (effect, false) => CameraBackground::Effect(effect),
    }
  }
}

/// How a camera starts under the organization's rule (admin.md §3.5), from the effect the rule
/// leaves of the user's choice ([`OrgBackgrounds::effective`]) and whether this device can apply
/// effects at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraBackground {
  /// The camera image as it is: no effect chosen, or one this device can't apply (the camera goes
  /// on without it).
  Plain,
  /// Through the effects, with this effect.
  Effect(BackgroundEffect),
  /// The organization requires one of its backgrounds, which this device can't put behind the
  /// person (no effects, or the picture is missing): the camera stays off.
  Refused,
}

/// Which background effects the UI offers on this device (#439).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EffectsOffer {
  /// Every effect, in the call and in the pre-join check: the desktop and mobile apps, and a
  /// browser that runs the effects (WebGPU or WebGL2; #1295 brought them to its pre-join check).
  /// There the photos' full pictures are files the browser downloads when one is picked.
  #[default]
  Full,
  /// None: a browser without WebGPU and WebGL2, or without WebAssembly SIMD.
  Unavailable,
}

impl EffectsOffer {
  /// Whether the call screen offers the effects.
  pub fn has_picker(self) -> bool {
    self != Self::Unavailable
  }

  /// Whether the pre-join screen offers them (its self view shows the effect).
  pub fn has_preview(self) -> bool {
    self == Self::Full
  }

  /// Whether `effect` is one of the offered effects: no effect always is, every other one where
  /// effects are offered at all.
  pub fn offers(self, effect: BackgroundEffect) -> bool {
    effect == BackgroundEffect::None || self.has_picker()
  }
}

/// One of the user's own background pictures, as a picker lists it (encrypted on the server,
/// synced to the user's devices).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundImageInfo {
  pub id: BackgroundId,
  pub name: String,
  pub size_bytes: u64,
}

/// A built-in background: a stock photo (`assets/backgrounds/SOURCES.md` lists where each comes
/// from) or one of the drawn illustrations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundPreset {
  // Photos.
  MeetingRoom,
  OpenPlanOffice,
  HomeOffice,
  MinimalOffice,
  LivingRoom,
  BrightRoom,
  LibraryShelves,
  Loft,
  SofaBeige,
  WhitePanels,
  Lounge,
  GreyLounge,
  OrangeWall,
  LibraryAisle,
  EmptyRoom,
  LakeMorning,
  // Illustrations, drawn by code (teamcraft-media).
  Office,
  Bookshelf,
  Sunrise,
  Forest,
}

/// Where the picker puts an effect: the groups are separated by a heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EffectGroup {
  Basic,
  Photos,
  Illustrations,
  Own,
}

impl BackgroundPreset {
  pub const PHOTOS: [BackgroundPreset; 16] = [
    Self::MeetingRoom,
    Self::OpenPlanOffice,
    Self::HomeOffice,
    Self::MinimalOffice,
    Self::LivingRoom,
    Self::BrightRoom,
    Self::LibraryShelves,
    Self::Loft,
    Self::SofaBeige,
    Self::WhitePanels,
    Self::Lounge,
    Self::GreyLounge,
    Self::OrangeWall,
    Self::LibraryAisle,
    Self::EmptyRoom,
    Self::LakeMorning,
  ];
  pub const ILLUSTRATIONS: [BackgroundPreset; 4] =
    [Self::Office, Self::Bookshelf, Self::Sunrise, Self::Forest];

  /// Stable identifier, also the file name of a photo's picture and thumbnail
  /// (`assets/backgrounds/<slug>.jpg`) and part of its i18n key.
  pub fn slug(self) -> &'static str {
    match self {
      Self::MeetingRoom => "meeting-room",
      Self::OpenPlanOffice => "open-plan-office",
      Self::HomeOffice => "home-office",
      Self::MinimalOffice => "minimal-office",
      Self::LivingRoom => "living-room",
      Self::BrightRoom => "bright-room",
      Self::LibraryShelves => "library-shelves",
      Self::Loft => "loft",
      Self::SofaBeige => "sofa-beige",
      Self::WhitePanels => "white-panels",
      Self::Lounge => "lounge",
      Self::GreyLounge => "grey-lounge",
      Self::OrangeWall => "orange-wall",
      Self::LibraryAisle => "library-aisle",
      Self::EmptyRoom => "empty-room",
      Self::LakeMorning => "lake-morning",
      Self::Office => "office",
      Self::Bookshelf => "bookshelf",
      Self::Sunrise => "sunrise",
      Self::Forest => "forest",
    }
  }

  pub fn is_photo(self) -> bool {
    Self::PHOTOS.contains(&self)
  }
}

impl BackgroundEffect {
  /// Every shipped effect in the picker's order: none, blur, photos, illustrations.
  pub const ALL: [BackgroundEffect;
    3 + BackgroundPreset::PHOTOS.len() + BackgroundPreset::ILLUSTRATIONS.len()] = {
    let mut all = [Self::None; 3 + BackgroundPreset::PHOTOS.len() + BackgroundPreset::ILLUSTRATIONS.len()];
    all[1] = Self::BlurLight;
    all[2] = Self::BlurStrong;
    let mut index = 0;
    while index < BackgroundPreset::PHOTOS.len() {
      all[3 + index] = Self::Preset(BackgroundPreset::PHOTOS[index]);
      index += 1;
    }
    let mut index = 0;
    while index < BackgroundPreset::ILLUSTRATIONS.len() {
      all[3 + BackgroundPreset::PHOTOS.len() + index] = Self::Preset(BackgroundPreset::ILLUSTRATIONS[index]);
      index += 1;
    }
    all
  };

  /// Stable identifier, also used in CSS class names and i18n keys.
  pub fn slug(self) -> &'static str {
    match self {
      Self::None => "none",
      Self::BlurLight => "blur-light",
      Self::BlurStrong => "blur-strong",
      Self::Preset(preset) => preset.slug(),
      Self::Custom(_) => "custom",
      Self::Org(_) => "org",
    }
  }

  pub fn group(self) -> EffectGroup {
    match self {
      Self::None | Self::BlurLight | Self::BlurStrong => EffectGroup::Basic,
      Self::Preset(preset) if preset.is_photo() => EffectGroup::Photos,
      Self::Preset(_) => EffectGroup::Illustrations,
      Self::Custom(_) | Self::Org(_) => EffectGroup::Own,
    }
  }
}

/// One selectable input or output device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaDevice {
  pub id: String,
  pub label: String,
}

/// A camera this device opened in place of the chosen (or default) one, which didn't open: declined
/// on the iPhone, in use by another app, or no mode it could be set to (#819). The choice itself
/// stays; the next start tries it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraFallback {
  /// The camera that delivers now.
  pub used: MediaDevice,
  /// The camera that didn't open.
  pub failed: MediaDevice,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaDevices {
  pub cameras: Vec<MediaDevice>,
  pub microphones: Vec<MediaDevice>,
  pub speakers: Vec<MediaDevice>,
  /// Whether there is a camera at all, beyond the named ones (browsers name devices only once
  /// the page may use them). Older shells send nothing: [`DevicePresence::Unknown`].
  #[serde(default)]
  pub camera_presence: DevicePresence,
  #[serde(default)]
  pub microphone_presence: DevicePresence,
  /// The sound system the desktop app plays and records through (#1072), for the audio settings.
  /// Browsers and older shells send nothing: [`AudioSystem::Unknown`].
  #[serde(default)]
  pub audio_system: AudioSystem,
}

/// Which sound system a desktop app's call audio goes through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioSystem {
  PipeWire,
  PulseAudio,
  Alsa,
  CoreAudio,
  Wasapi,
  /// The browser's, another one, or not said (also what a newer value reads as).
  #[default]
  #[serde(other)]
  Unknown,
}

/// What listing the devices found for one kind of input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePresence {
  /// At least one device, named in the list.
  Present,
  /// At least one device, unnamed until the user allows the page to use it.
  Hidden,
  /// There is a device, but the user or a site setting refused access to it.
  Blocked,
  /// No device of this kind.
  Missing,
  /// Not listed yet, or a platform that doesn't say (also what a newer value reads as).
  #[default]
  #[serde(other)]
  Unknown,
}

/// A browser's permission for the camera or the microphone (`navigator.permissions.query`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserPermission {
  Granted,
  Denied,
  /// The user hasn't been asked yet (or dismissed the question).
  Prompt,
  /// The browser can't say (no Permissions API, or it doesn't know the name).
  Unknown,
}

impl BrowserPermission {
  /// From `PermissionStatus.state`.
  pub fn from_state(state: &str) -> Self {
    match state {
      "granted" => Self::Granted,
      "denied" => Self::Denied,
      "prompt" => Self::Prompt,
      _ => Self::Unknown,
    }
  }
}

impl AudioSystem {
  /// The sound system's own name (not translated); `None` when unknown.
  pub fn name(self) -> Option<&'static str> {
    match self {
      Self::PipeWire => Some("PipeWire"),
      Self::PulseAudio => Some("PulseAudio"),
      Self::Alsa => Some("ALSA"),
      Self::CoreAudio => Some("Core Audio"),
      Self::Wasapi => Some("WASAPI"),
      Self::Unknown => None,
    }
  }
}

impl MediaDevices {
  /// Devices from a platform that names every device it lists (the desktop app).
  pub fn listed(
    cameras: Vec<MediaDevice>,
    microphones: Vec<MediaDevice>,
    speakers: Vec<MediaDevice>,
  ) -> Self {
    Self {
      camera_presence: DevicePresence::of_named(&cameras),
      microphone_presence: DevicePresence::of_named(&microphones),
      audio_system: AudioSystem::Unknown,
      cameras,
      microphones,
      speakers,
    }
  }
}

impl DevicePresence {
  /// From a browser's listing of one kind of input (`enumerateDevices`), its permission for that
  /// kind, and whether the listing had any device at all.
  ///
  /// Browsers name devices only once the page may use them; until then they list one unnamed
  /// device per kind that exists. A browser that lists nothing at all before permission tells
  /// nothing, so an empty kind counts as missing only when the permission is granted or the
  /// browser listed other devices.
  pub fn in_browser<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    permission: BrowserPermission,
    has_listed_any: bool,
  ) -> Self {
    match (Self::from_ids(ids), permission) {
      (Self::Present, _) => Self::Present,
      (_, BrowserPermission::Denied) => Self::Blocked,
      (Self::Missing, BrowserPermission::Granted) => Self::Missing,
      (Self::Missing, _) if has_listed_any => Self::Missing,
      (Self::Missing, _) => Self::Unknown,
      (other, _) => other,
    }
  }

  /// From a listing's device ids. Browsers list a device with an empty id (one per kind) until
  /// the page may use that kind.
  pub fn from_ids<'a>(ids: impl IntoIterator<Item = &'a str>) -> Self {
    let mut presence = Self::Missing;
    for id in ids {
      if !id.is_empty() {
        return Self::Present;
      }
      presence = Self::Hidden;
    }
    presence
  }

  /// Whether the device can't be used at all: none there, or access refused.
  pub fn is_unavailable(self) -> bool {
    matches!(self, Self::Missing | Self::Blocked)
  }

  fn of_named(devices: &[MediaDevice]) -> Self {
    if devices.is_empty() {
      Self::Missing
    } else {
      Self::Present
    }
  }
}

/// A remote participant as the media layer reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
  pub user: UserId,
  pub is_muted: bool,
  pub is_camera_on: bool,
  pub has_hand_raised: bool,
  pub is_sharing_screen: bool,
  /// A device of the person records the call (e2ee.md §8.3): the tile carries the mark.
  #[serde(default)]
  pub is_recording: bool,
  /// A recording that asked for consent runs and the person's devices aren't in it: they declined
  /// or haven't allowed it (#2115). The tile says "Not recorded".
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_left_out_of_recording: bool,
}

/// A running drop-in huddle in a channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HuddleInfo {
  pub participants: Vec<UserId>,
  /// Whether the user is in the call with a device other than this one.
  #[serde(default)]
  pub own_devices: OwnCallDevices,
}

/// The user's own devices in a call this device is not in (issue #976). The roster is kept per
/// device; which of its entries is this device is known once this device joined a call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnCallDevices {
  /// This device doesn't know its own entry (it hasn't joined a call yet, or the roster names no
  /// devices): the user being listed is all there is to go by.
  #[default]
  Unknown,
  /// No device of the user but this one is listed: this device left, and the roster still says
  /// so for a moment (or a leave of this device got lost).
  NoneElsewhere,
  /// Another device of the user is in the call.
  Elsewhere,
}

impl HuddleInfo {
  /// Whether `me` is in this call on another device: what "You are in this call on another
  /// device" and its "Leave on all devices / Join here too / Bring the call here" stand for.
  pub fn is_on_other_device(&self, me: UserId) -> bool {
    match self.own_devices {
      OwnCallDevices::Unknown => self.participants.contains(&me),
      OwnCallDevices::NoneElsewhere => false,
      OwnCallDevices::Elsewhere => true,
    }
  }
}

impl OwnCallDevices {
  /// Where the user of `this_device` is in a call with the roster `devices`.
  pub fn of(maybe_this_device: Option<CallRosterEntry>, devices: &[CallRosterEntry]) -> Self {
    let Some(this_device) = maybe_this_device else {
      return Self::Unknown;
    };
    if devices.is_empty() {
      return Self::Unknown;
    }
    let is_elsewhere = devices
      .iter()
      .any(|entry| entry.user_id == this_device.user_id && entry.device_id != this_device.device_id);
    if is_elsewhere {
      Self::Elsewhere
    } else {
      Self::NoneElsewhere
    }
  }
}

/// A move of the user's DM call into a meeting room, as a member of the DM's encryption group
/// announced it (docs/meetings.md, "A call becomes a meeting"): who moved it and whom they added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallMoveOffer {
  pub by: UserId,
  pub added: Vec<UserId>,
  /// This device asked for the move ("Add people" here): it follows without the user's tap.
  #[serde(default)]
  pub is_requested_here: bool,
}

/// A call someone started that the user can accept or decline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingCall {
  pub caller: UserId,
  pub conversation: ConversationId,
  /// The ringing call: declining names it, so a decline can't end a newer call (#2500).
  pub call: CallId,
  pub with_video: bool,
}

/// Why this app can't take part in calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallsUnavailableReason {
  /// This app has no call support at all.
  NotInThisApp,
  /// The browser lacks what calls need (WebCodecs audio, AudioWorklet), or has no WebTransport on
  /// an instance without the WebSocket fallback.
  BrowserUnsupported,
  /// TeamCraft is open in another tab of this browser, which runs the account; calls run there.
  OtherTab,
}

/// What the user is about to join.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRequest {
  pub conversation: ConversationId,
  pub kind: CallKind,
}

/// How this device's media starts when it joins: the pre-join screen's choice (#453). It travels
/// with the join, so the media layer starts in it: a muted microphone sends nothing before an
/// unmute, and the camera needs no action of its own after the join.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JoinMedia {
  /// The microphone stays muted from the first frame.
  pub is_muted: bool,
  /// The camera starts with the call. One that can't start leaves the call running without it.
  pub is_camera_on: bool,
}

/// The pre-join screen's check of this device's camera and microphone (#442). Nothing of it
/// leaves the device: the camera only reaches the self view, the microphone only the level meter.
/// Both off releases them; so does a join, which opens them for the call itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallPreview {
  /// Show the camera as the call would send it, with the background effect.
  #[serde(default)]
  pub is_camera_on: bool,
  /// Measure the microphone for the level meter.
  #[serde(default)]
  pub is_mic_on: bool,
}

/// How far the pre-join check got with the camera ([`CallPreview`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewCamera {
  /// Not asked for, or released.
  #[default]
  Off,
  /// Opening; no picture yet.
  Starting,
  /// Pictures arrive: the self view shows them.
  Live,
  /// It didn't open or sent no picture; the self view says why.
  Failed(PreviewCameraFailure),
  #[serde(other)]
  Unknown,
}

/// Why the pre-join check's camera failed, so the self view names the cause (a camera another
/// app holds reads differently from one that is gone).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewCameraFailure {
  /// A reason the system doesn't tell.
  #[default]
  Unavailable,
  /// Another app holds the camera.
  InUse,
  /// The chosen camera is gone, or there is none.
  Missing,
  /// The user, the system or the browser blocked the camera.
  Denied,
  /// The camera offers no picture format this app can use.
  Unsupported,
  /// It opened but sent no picture in time.
  NoPicture,
  #[serde(other)]
  Unknown,
}

impl PreviewCameraFailure {
  /// The cause of a failed camera start, from the action's failure.
  pub fn of(failure: &ActionFailure) -> Self {
    match failure.kind {
      FailureKind::Call(CallFailure::CameraInUse) => Self::InUse,
      FailureKind::Call(CallFailure::CameraMissing) => Self::Missing,
      FailureKind::Call(CallFailure::CameraDenied) => Self::Denied,
      FailureKind::Call(CallFailure::CameraUnsupported) => Self::Unsupported,
      FailureKind::Call(CallFailure::CameraNoPicture) => Self::NoPicture,
      _ => Self::Unavailable,
    }
  }
}

/// The call this device is in, as the media layer reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCall {
  pub conversation: ConversationId,
  pub kind: CallKind,
  pub is_muted: bool,
  pub is_deafened: bool,
  /// End-to-end encryption is set up; media flows only then.
  pub is_secured: bool,
  /// Group code to compare out of band (DAVE privacy code), once secured.
  pub maybe_privacy_code: Option<String>,
  pub participants: Vec<Participant>,
  /// Whose audio is forwarded right now, loudest first.
  pub active_speakers: Vec<UserId>,
  #[serde(default)]
  pub is_camera_on: bool,
  #[serde(default)]
  pub is_sharing_screen: bool,
  /// The effect behind this device's camera image.
  #[serde(default)]
  pub background: BackgroundEffect,
  /// The meeting host who last muted everyone (cleared when the user unmutes).
  #[serde(default)]
  pub maybe_muted_by_host: Option<UserId>,
  /// Who started the screen share that replaced this device's (a call has one at a time; cleared
  /// when this device shares again). The UI tells the user their share ended and why.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_screen_share_taken_over_by: Option<UserId>,
  /// Whether this device's screen share carries the computer's sound.
  #[serde(default)]
  pub screen_sound: ScreenShareSound,
  /// This device lost its connection and is rejoining; media pauses meanwhile.
  #[serde(default)]
  pub is_reconnecting: bool,
  /// Others whose connection was lost and who are rejoining.
  #[serde(default)]
  pub reconnecting: Vec<UserId>,
  /// Others with a device whose call key didn't verify: it is kept out of the call's encryption,
  /// and the UI marks them (e2ee.md §8).
  #[serde(default)]
  pub unverified: Vec<UserId>,
  /// The call runs on the fallback for networks that block UDP (ARCHITECTURE.md §6.6): the UI says
  /// quality may be lower.
  #[serde(default)]
  pub is_on_limited_network: bool,
  /// This device can't decode all the video it receives (#1762): it asks for lower layers, and
  /// the UI says the computer is busy. A calm hint, not an error.
  #[serde(default)]
  pub is_video_limited_by_device: bool,
  /// This device's own video is held back while its voice is lost on the way to the SFU (#1871,
  /// #1891): the UI says the voice goes first. A calm hint, not an error.
  #[serde(default)]
  pub is_video_held_for_voice: bool,
  /// The SFU holds the video it sends this device back while this device's voice is lost on the
  /// way (#1891): the UI says the voice goes first, so nobody wonders why the others froze.
  #[serde(default)]
  pub is_video_yielded_for_voice: bool,
  /// This device's own camera or screen capture gets buffers it can't turn into pictures
  /// (#1805): the others see a still picture, and the UI tells the sharer to share again.
  #[serde(default)]
  pub is_own_capture_stalled: bool,
  /// Others whose camera or screen capture stalled, as their video says (#1805): the UI says
  /// whose video isn't updating.
  #[serde(default)]
  pub stalled_videos: Vec<UserId>,
  /// This device's microphone or speakers that stopped and couldn't be opened again for a while
  /// (#2690); the call keeps trying, and the UI says which doesn't work. Absent from older shells.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub failed_audio_devices: Vec<CallAudioDevice>,
  /// This device's chosen microphone or speakers that kept failing although listed (off, or with
  /// another computer), so the system default stands in for them for the rest of the call
  /// (#2706). Absent from older shells.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub audio_stand_ins: Vec<CallAudioDevice>,
  /// Somebody added people to this DM call: it moved into this meeting chat, and the UI switches
  /// over to its call (docs/meetings.md, "A call becomes a meeting").
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_moved_to: Option<ConversationId>,
  /// When this device joined the call (wall clock), as the media layer keeps it: a page showing a
  /// call it didn't join itself (the desktop shell kept the call over a reload, #824) counts the
  /// call's duration from here. A call that moved into a meeting room keeps the start of the call it
  /// came from. Absent from older shells.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_joined_at: Option<TimestampMs>,
  /// This device couldn't be added to the call's end-to-end encryption (#1555): no media flows,
  /// and the UI says so with a way out. Absent from older shells.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_encryption_failure: Option<EncryptionFailure>,
  /// The others who record the call, one per person, from their signed notices (e2ee.md §8.3).
  /// Every app shows them for as long as they record; nothing hides it.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub recorders: Vec<CallRecorder>,
  /// This device records the call (the desktop app). Absent from older shells and the browser.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_own_recording: Option<OwnCallRecording>,
  /// The others' latest reactions (#2324), oldest first, at most [`MAX_KEPT_REACTIONS`]: the UI
  /// floats each new one over the stage once. Absent from older shells.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub reactions: Vec<ShownReaction>,
  /// This device's hand is raised (#2324): a page that opens while the call runs (the desktop
  /// shell keeps the call over a reload) shows it so. Absent from older shells.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_hand_raised: bool,
  /// Live captions on this device (#215, e2ee.md §8.6): present while they are on. Only this
  /// device sees them; nothing about them leaves it. Absent from older shells and the browser.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_captions: Option<CallCaptions>,
}

/// How many of the others' latest reactions [`ActiveCall::reactions`] keeps.
pub const MAX_KEPT_REACTIONS: usize = 16;

/// How many caption lines [`CallCaptions::lines`] keeps: the overlay shows the last few, the
/// rest is gone (a transcript to keep is a later step of #215).
pub const MAX_CAPTION_LINES: usize = 12;

/// Live captions of the call, recognized on this device from the audio it plays (#215, e2ee.md
/// §8.6): neither the audio nor the text leaves the device, and the others aren't told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallCaptions {
  /// The language spoken, as picked (or recognized per sentence with [`CaptionLanguage::Auto`]).
  pub language: CaptionLanguage,
  /// The latest lines, oldest first, at most [`MAX_CAPTION_LINES`]. A line that isn't final yet
  /// is replaced by the same `id` as the speaker goes on.
  #[serde(default)]
  pub lines: Vec<CaptionLine>,
  /// The speech model is still loading: the overlay says captions are starting.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_starting: bool,
}

/// One person's sentence in the captions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptionLine {
  /// Counts up within the call; a partial line and its final text share it.
  pub id: u64,
  pub user: UserId,
  pub text: String,
  /// The sentence ended (a pause, or its longest length): the text no longer changes.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_final: bool,
  /// When the sentence started (wall clock).
  pub at: TimestampMs,
}

/// The language captions recognize. Whisper's multilingual model covers many more; these are
/// the ones offered so far. A value from a newer UI that this shell doesn't know reads as `Auto`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptionLanguage {
  #[serde(rename = "en")]
  English,
  #[serde(rename = "de")]
  German,
  #[serde(rename = "fr")]
  French,
  #[serde(rename = "es")]
  Spanish,
  #[serde(rename = "it")]
  Italian,
  #[serde(rename = "nl")]
  Dutch,
  #[serde(rename = "pl")]
  Polish,
  #[serde(rename = "pt")]
  Portuguese,
  /// Recognized per sentence.
  #[default]
  #[serde(rename = "auto", other)]
  Auto,
}

/// Where this device stands with the speech model captions need (#215): it is downloaded on
/// first use, not shipped with the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CaptionModelState {
  /// Not downloaded yet: turning captions on downloads it, after the user agreed to its size.
  Missing {
    size_bytes: u64,
  },
  Downloading {
    received_bytes: u64,
    size_bytes: u64,
  },
  /// Downloaded and checked: captions start without the network.
  Ready {
    size_bytes: u64,
  },
  /// This computer can't run the speech model (an x86-64 processor without AVX2).
  Unsupported,
  #[serde(other)]
  Unknown,
}

impl CaptionLanguage {
  pub const ALL: [Self; 9] = [
    Self::Auto,
    Self::English,
    Self::German,
    Self::French,
    Self::Spanish,
    Self::Italian,
    Self::Dutch,
    Self::Polish,
    Self::Portuguese,
  ];

  /// The ISO 639-1 code the recognizer takes; `None` for [`Self::Auto`].
  pub fn code(self) -> Option<&'static str> {
    match self {
      Self::Auto => None,
      Self::English => Some("en"),
      Self::German => Some("de"),
      Self::French => Some("fr"),
      Self::Spanish => Some("es"),
      Self::Italian => Some("it"),
      Self::Dutch => Some("nl"),
      Self::Polish => Some("pl"),
      Self::Portuguese => Some("pt"),
    }
  }

  /// The wire value ("auto", "en", ...), for a select's option values.
  pub fn as_str(self) -> &'static str {
    self.code().unwrap_or("auto")
  }

  /// Reads [`Self::as_str`] back; anything else is `Auto`.
  pub fn from_str_or_auto(value: &str) -> Self {
    Self::ALL
      .into_iter()
      .find(|language| language.as_str() == value)
      .unwrap_or_default()
  }
}

/// Somebody else's reaction in the call (#2324).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownReaction {
  /// Counts up within the call: the UI floats the ones above the last it showed.
  pub id: u64,
  pub user: UserId,
  pub reaction: CallReaction,
  /// When it arrived (wall clock): a page that opens later (a reload) doesn't float old ones.
  pub at: TimestampMs,
}

/// Somebody else recording the call (e2ee.md §8.3), or asking to (#2115).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRecorder {
  pub user: UserId,
  /// Their notice verified against their call key; `false` until this device has the key (a
  /// moment after joining). The UI shows the recording either way.
  pub is_verified: bool,
  /// The server says they left the call, but their device is still in the call's encryption
  /// group, so it may still hear the call: the recording shows until it is out.
  #[serde(default)]
  pub has_left: bool,
  /// What the recording needs from this device (#2115): nothing (it only tells), or this
  /// device's answer.
  #[serde(default)]
  pub consent: RecordingConsentState,
  /// It asks for consent and records nothing yet.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_asking: bool,
}

/// This device's part in another person's recording (#2115).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingConsentState {
  /// The recording only tells (`notice_only`): everybody it hears is in it.
  #[default]
  NotAsked,
  /// It asks, and this device hasn't answered (or can't yet: the recorder's key isn't verified
  /// here). Its voice stays out until it allows it.
  Unanswered,
  /// This device allowed its voice in it.
  Allowed,
  /// This device declined: its voice stays out.
  Declined,
  /// From a newer shell: shown as unanswered.
  #[serde(other)]
  Unknown,
}

/// This device's recording of the call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnCallRecording {
  /// When it started (wall clock), for the elapsed time the UI shows.
  pub started_at: TimestampMs,
  /// It stops by itself after this long (the policy's `max_minutes`).
  pub max_secs: u32,
  /// The SFU doesn't confirm the notice that tells the others: they may not see the recording.
  #[serde(default)]
  pub is_unconfirmed: bool,
  /// It asked everybody for consent (#2115): who answered how. Absent where it only tells.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_consent: Option<OwnRecordingConsent>,
}

/// The answers to this device's recording that asks for consent (#2115), by person.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnRecordingConsent {
  /// It waits for answers and records nothing yet; "Start now" starts it without those who
  /// haven't answered.
  pub is_waiting: bool,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub allowed: Vec<UserId>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub declined: Vec<UserId>,
  /// In the call without an answer yet: left out until they allow it.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub unanswered: Vec<UserId>,
}

/// A finished recording on this device, waiting for the user to post it into the call's
/// conversation (encrypted, e2ee.md §8.3), save it as a file (#2116) or delete it. It outlives the
/// call, and on the desktop also a crash or a quit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRecordingTake {
  /// The call's conversation: where posting puts it.
  pub conversation: ConversationId,
  pub duration_ms: u64,
  pub size_bytes: u64,
  /// It stopped at the policy's maximum length, not by the user.
  #[serde(default)]
  pub is_at_limit: bool,
  /// It stopped at the longest recording a browser without a writable private file system keeps
  /// in memory (#2114), before the policy's maximum.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_at_memory_limit: bool,
  /// Left by the app's last run (a crash, a kill or a quit before it was posted, #2116); the
  /// desktop app offers it again at its next start.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub maybe_left_over: Option<LeftOverRecording>,
  /// A recording with a picture of the call (#2250): an MP4 video, not an Ogg audio file.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub has_video: bool,
}

/// The label of a tile left out of a recording with video (#2250), as the page drew it in the
/// user's language and font: one coverage byte per pixel (0 transparent, 255 the text), base64.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingLabel {
  pub width: u16,
  pub height: u16,
  pub coverage_base64: String,
}

impl RecordingLabel {
  /// The largest label the shell takes (a line of text at twice the call screen's size).
  pub const MAX_PIXELS: usize = 1024 * 128;

  /// The coverage bytes, when they are what the size says and within [`Self::MAX_PIXELS`].
  pub fn coverage(&self) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let pixels = usize::from(self.width) * usize::from(self.height);
    if pixels == 0 || pixels > Self::MAX_PIXELS {
      return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
      .decode(&self.coverage_base64)
      .ok()?;
    (bytes.len() == pixels).then_some(bytes)
  }
}

/// A recording the app's last run left behind (#2116).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOverRecording {
  /// When it started (wall clock).
  pub started_at: TimestampMs,
  /// A crash or kill cut it: what was written before is kept, the last seconds may be missing.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_unfinished: bool,
}

/// Why this device has no media keys in its call, and when joining again may help.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptionFailure {
  /// How long after the failure a new join may be taken (the SFU's refusal window); 0: at once.
  pub retry_after_secs: u32,
}

/// The sound of a screen share (the computer's playback without the call itself).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenShareSound {
  #[default]
  Off,
  Shared,
  /// Asked for, but this system can't capture it (no permission, an older system, or the
  /// Flatpak without PipeWire access); the picture is shared without it.
  Unavailable,
  #[serde(other)]
  Unknown,
}

/// Where the ringtone of an incoming call plays on the desktop (#2492).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RingtoneOutput {
  /// The speakers chosen for calls; the default output when none is chosen or the chosen one is
  /// gone (a Bluetooth headset switched off).
  #[default]
  CallSpeakers,
  /// The system's default output, whatever the call speakers are.
  SystemDefault,
  /// Both at once, so a headset nobody wears doesn't swallow the ring.
  Both,
  #[serde(other)]
  Unknown,
}

impl RingtoneOutput {
  pub const CHOICES: [Self; 3] = [Self::CallSpeakers, Self::SystemDefault, Self::Both];

  pub fn slug(self) -> &'static str {
    match self {
      Self::CallSpeakers | Self::Unknown => "call_speakers",
      Self::SystemDefault => "system_default",
      Self::Both => "both",
    }
  }

  pub fn from_slug(slug: &str) -> Self {
    Self::CHOICES
      .into_iter()
      .find(|choice| choice.slug() == slug)
      .unwrap_or_default()
  }

  /// Rings on the call speakers (`Some` chosen device id, `None`: the default output).
  pub fn plays_on_call_speakers(self) -> bool {
    self != Self::SystemDefault
  }

  /// Rings on the system's default output as well (or instead).
  pub fn plays_on_default(self) -> bool {
    matches!(self, Self::SystemDefault | Self::Both)
  }
}

/// The caller's ringback tone (#2492): whether it plays while the other side rings, and how loud
/// (percent of the tone's full level, squared like the ringtone's volume).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RingbackTone {
  pub is_on: bool,
  pub volume_percent: u8,
}

impl Default for RingbackTone {
  fn default() -> Self {
    Self {
      is_on: true,
      volume_percent: 100,
    }
  }
}

impl RingbackTone {
  /// The volume to play at while the call `is_ringing_out`; `None`: silence.
  pub fn volume_while(self, is_ringing_out: bool) -> Option<u8> {
    (self.is_on && is_ringing_out && self.volume_percent > 0).then_some(self.volume_percent)
  }
}

/// Which call status sounds play: the soft repeating tone while this device reconnects, the cues
/// when it is back or the call is lost, and the quieter one when someone else drops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatusSounds {
  #[default]
  All,
  /// Only the sounds about this device's own connection.
  OwnOnly,
  Off,
  #[serde(other)]
  Unknown,
}

impl CallStatusSounds {
  pub fn slug(self) -> &'static str {
    match self {
      Self::All | Self::Unknown => "all",
      Self::OwnOnly => "own_only",
      Self::Off => "off",
    }
  }

  pub fn from_slug(slug: &str) -> Self {
    match slug {
      "own_only" => Self::OwnOnly,
      "off" => Self::Off,
      _ => Self::All,
    }
  }
}

/// The sounds of people answering, joining and leaving a call, and of a guest waiting in a
/// meeting's lobby (#2493): each on or off, their volume, and up to how many people joins and
/// leaves sound. A setting the stored value lacks takes its default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallPresenceSounds {
  /// The caller hears it when the other side picks up.
  pub answered: bool,
  pub joined: bool,
  pub left: bool,
  /// A host hears it when somebody waits in the meeting's lobby.
  pub lobby: bool,
  /// 0 to 100.
  pub volume_percent: u8,
  /// Above this many people in the call, joins and leaves make no sound.
  pub max_participants: u16,
}

impl CallPresenceSounds {
  pub const MIN_PARTICIPANTS: u16 = 2;
  pub const MAX_PARTICIPANTS: u16 = 500;

  /// The same settings with the numbers in their ranges: a stored or synced value from elsewhere
  /// can't make the sounds louder than full or the threshold meaningless.
  pub fn clamped(self) -> Self {
    Self {
      volume_percent: self.volume_percent.min(100),
      max_participants: self
        .max_participants
        .clamp(Self::MIN_PARTICIPANTS, Self::MAX_PARTICIPANTS),
      ..self
    }
  }
}

impl Default for CallPresenceSounds {
  fn default() -> Self {
    Self {
      answered: true,
      joined: true,
      left: true,
      lobby: true,
      volume_percent: 80,
      max_participants: 15,
    }
  }
}

/// How sharp a video may be (#967), like a video player's quality menu: `Auto` leaves it to the
/// call, `Lines` caps it at that many lines (the picture's short side: 720 for "720p"). The own
/// camera's setting caps what this device sends; a choice on another device's tile asks for at
/// most that layer of its video (still capped by what it sends and by the connection).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoQuality {
  #[default]
  Auto,
  Lines(u16),
  /// A choice of a newer app: taken as `Auto`.
  #[serde(other)]
  Unknown,
}

impl VideoQuality {
  /// The own camera's choices, best first.
  pub const CAMERA_CHOICES: [VideoQuality; 4] =
    [Self::Auto, Self::Lines(1080), Self::Lines(720), Self::Lines(360)];

  /// At most how many lines; `None` for Auto.
  pub fn max_lines(self) -> Option<u16> {
    match self {
      Self::Lines(lines) => Some(lines),
      Self::Auto | Self::Unknown => None,
    }
  }

  /// For a choice in a `<select>`: `auto` or the lines.
  pub fn slug(self) -> String {
    match self.max_lines() {
      Some(lines) => lines.to_string(),
      None => "auto".to_owned(),
    }
  }

  /// [`VideoQuality::slug`] read back; anything else is Auto.
  pub fn from_slug(slug: &str) -> Self {
    slug.parse().map_or(Self::Auto, Self::Lines)
  }
}

/// Why the last call ended other than by leaving.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum CallEndReason {
  RemovedByHost {
    by: UserId,
  },
  EndedByHost {
    by: UserId,
  },
  /// The connection broke and rejoining didn't succeed within the grace period.
  ConnectionLost,
  /// The other side of a 1:1 call left, so the call ended for both (issue #997).
  OtherSideLeft,
  /// Nobody answered: the ring of this device's 1:1 call timed out with nobody else in the call, so
  /// the caller left instead of waiting in an empty call.
  NoAnswer,
  /// The other side declined the ring of this device's 1:1 call (#2500).
  Declined,
  /// The other side declined while in another call (#2500).
  Busy,
}

/// Push-to-talk: the microphone is open only while the shortcut is held.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushToTalk {
  pub is_enabled: bool,
  /// Accelerator string, e.g. `CommandOrControl+Shift+Space`.
  pub shortcut: String,
  /// The shortcut works while another app has focus. `false` where the desktop doesn't allow
  /// global shortcuts (e.g. Wayland): the UI then handles the key inside its window, like the
  /// browser does.
  pub is_global: bool,
  /// The shortcut is held right now.
  pub is_talking: bool,
}

impl Default for PushToTalk {
  fn default() -> Self {
    Self {
      is_enabled: false,
      shortcut: "CommandOrControl+Shift+Space".into(),
      is_global: false,
      is_talking: false,
    }
  }
}

/// Another device's video track in the active call, to watch (desktop: `call_watch_video`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteVideoTrack {
  pub stream_id: teamcraft_proto::MediaStreamId,
  pub user: UserId,
  pub kind: teamcraft_proto::VideoTrackKind,
  /// (width, height) of each simulcast layer, lowest first; pick `max_layer` by tile size.
  pub layers: Vec<(u16, u16)>,
  /// It goes out in a codec this device doesn't decode (#1793: a browser that can't encode H.264
  /// sends AV1 or VP9): the tile says why it shows no video.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_undecodable: bool,
  /// Its publisher's uplink holds its video back now, typically for its voice (#1891): the tile
  /// says so instead of showing a frozen picture.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_paused_by_publisher: bool,
}

/// A call running in a conversation (server roster), whether or not this device is in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningCall {
  pub conversation: ConversationId,
  /// Each person once.
  pub participants: Vec<UserId>,
  /// Each device in the call (a person may be in it with several).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub devices: Vec<CallRosterEntry>,
  /// DMs ring until someone else joins.
  pub is_ringing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallPhase {
  Idle,
  /// Pre-join screen: pick devices and effects, then join.
  PreJoin,
  Active,
}

/// One of this device's audio devices in a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallAudioDevice {
  Microphone,
  Speakers,
  /// A device a newer shell names.
  #[serde(other)]
  Unknown,
}

#[cfg(test)]
mod tests {

  mod presence_sounds {
    use serde_json::json;

    use super::super::*;

    /// #2493: the synced value's names are fixed; a value without some settings (an older or a
    /// newer client) takes their defaults.
    #[test]
    fn travels_by_name_and_fills_in_what_is_missing() {
      let value = serde_json::to_value(CallPresenceSounds::default()).unwrap();
      assert_eq!(
        value,
        json!({
          "answered": true,
          "joined": true,
          "left": true,
          "lobby": true,
          "volume_percent": 80,
          "max_participants": 15,
        })
      );
      let partial: CallPresenceSounds = serde_json::from_value(json!({ "left": false })).unwrap();
      assert_eq!(
        partial,
        CallPresenceSounds {
          left: false,
          ..CallPresenceSounds::default()
        }
      );
    }

    #[test]
    fn numbers_out_of_range_are_clamped() {
      let wild = CallPresenceSounds {
        volume_percent: 250,
        max_participants: 0,
        ..CallPresenceSounds::default()
      }
      .clamped();
      assert_eq!(wild.volume_percent, 100);
      assert_eq!(wild.max_participants, CallPresenceSounds::MIN_PARTICIPANTS);
    }
  }

  mod video_quality {
    use super::super::*;

    #[test]
    fn qualities_travel_as_auto_or_lines_and_unknown_ones_count_as_auto() {
      let wire = |quality: VideoQuality| serde_json::to_string(&quality).unwrap();
      assert_eq!(wire(VideoQuality::Auto), r#""auto""#);
      assert_eq!(wire(VideoQuality::Lines(720)), r#"{"lines":720}"#);
      let read = |json: &str| serde_json::from_str::<VideoQuality>(json).unwrap();
      assert_eq!(read(r#"{"lines":1080}"#), VideoQuality::Lines(1080));
      assert_eq!(read(r#""best_effort""#), VideoQuality::Unknown);
      assert_eq!(VideoQuality::Unknown.max_lines(), None);
      for quality in VideoQuality::CAMERA_CHOICES {
        assert_eq!(VideoQuality::from_slug(&quality.slug()), quality);
      }
      assert_eq!(VideoQuality::from_slug("sharp"), VideoQuality::Auto);
    }
  }

  mod org_backgrounds {
    use super::*;

    fn org(mode: CallBackgroundMode, maybe_default: Option<&str>, applies_to_me: bool) -> OrgBackgrounds {
      OrgBackgrounds {
        mode,
        guests_exempt: true,
        images: ["1", "2"]
          .iter()
          .map(|id| OrgBackgroundInfo {
            id: id.parse().unwrap(),
            name: format!("Picture {id}"),
          })
          .collect(),
        maybe_default: maybe_default.map(|id| id.parse().unwrap()),
        applies_to_me,
      }
    }

    fn picture(id: &str) -> BackgroundEffect {
      BackgroundEffect::Org(id.parse().unwrap())
    }

    #[test]
    fn free_allows_everything_listed() {
      let policy = org(CallBackgroundMode::Free, None, true);
      for effect in BackgroundEffect::ALL {
        assert!(policy.allows(effect), "{effect:?}");
      }
      assert!(policy.allows(BackgroundEffect::Custom("9".parse().unwrap())));
      assert!(policy.allows(picture("2")));
      assert!(
        !policy.allows(picture("3")),
        "an organization picture that was removed"
      );
      assert_eq!(policy.effective(picture("3")), BackgroundEffect::None);
    }

    #[test]
    fn org_only_leaves_blur_and_none() {
      let policy = org(CallBackgroundMode::OrgOnly, Some("2"), true);
      assert!(policy.allows(BackgroundEffect::BlurStrong) && policy.allows(BackgroundEffect::None));
      assert!(!policy.allows(BackgroundEffect::Preset(BackgroundPreset::Forest)));
      assert!(!policy.allows(BackgroundEffect::Custom("9".parse().unwrap())));
      assert_eq!(
        policy.effective(BackgroundEffect::Custom("9".parse().unwrap())),
        picture("2")
      );
      assert!(!policy.is_required());
      assert_eq!(
        org(CallBackgroundMode::OrgOnly, None, true)
          .effective(BackgroundEffect::Preset(BackgroundPreset::Office)),
        BackgroundEffect::None
      );
    }

    #[test]
    fn required_always_ends_with_an_org_picture() {
      let policy = org(CallBackgroundMode::Required, None, true);
      assert!(policy.is_required());
      assert!(!policy.allows(BackgroundEffect::None) && !policy.allows(BackgroundEffect::BlurLight));
      assert_eq!(policy.effective(BackgroundEffect::None), picture("1"));
      assert_eq!(policy.effective(picture("2")), picture("2"));
      let with_default = org(CallBackgroundMode::Required, Some("2"), true);
      assert_eq!(with_default.effective(BackgroundEffect::BlurLight), picture("2"));
    }

    /// #439: a browser that can't apply effects keeps the camera off only where a background is
    /// required; elsewhere the camera goes on without the effect.
    #[test]
    fn the_camera_starts_with_a_required_background_or_not_at_all() {
      let required = org(CallBackgroundMode::Required, Some("2"), true);
      assert_eq!(
        required.camera_background(BackgroundEffect::None, true),
        CameraBackground::Effect(picture("2"))
      );
      assert_eq!(
        required.camera_background(BackgroundEffect::BlurLight, false),
        CameraBackground::Refused
      );
      let without_pictures = OrgBackgrounds {
        images: Vec::new(),
        ..org(CallBackgroundMode::Required, None, true)
      };
      assert_eq!(
        without_pictures.camera_background(BackgroundEffect::None, true),
        CameraBackground::Refused,
        "required, but nothing to put behind the person"
      );
      let free = org(CallBackgroundMode::Free, None, true);
      assert_eq!(
        free.camera_background(BackgroundEffect::None, true),
        CameraBackground::Plain
      );
      assert_eq!(
        free.camera_background(BackgroundEffect::BlurStrong, true),
        CameraBackground::Effect(BackgroundEffect::BlurStrong)
      );
      assert_eq!(
        free.camera_background(BackgroundEffect::BlurStrong, false),
        CameraBackground::Plain
      );
      assert_eq!(
        OrgBackgrounds::default().camera_background(BackgroundEffect::BlurLight, true),
        CameraBackground::Effect(BackgroundEffect::BlurLight),
        "an unknown rule restricts nothing"
      );
    }

    #[test]
    fn exempt_users_and_unknown_modes() {
      let guest = org(CallBackgroundMode::Required, None, false);
      assert!(!guest.is_required() && guest.allows(BackgroundEffect::None));
      let newer = org(CallBackgroundMode::Unknown("by_team".into()), None, true);
      assert_eq!(newer.rule(), CallBackgroundMode::OrgOnly);
      assert!(newer.allows(BackgroundEffect::BlurLight));
    }
  }

  /// #1295: a browser that runs the effects offers them before the call too, like the apps.
  #[test]
  fn browsers_offer_every_effect_in_the_call_and_before_it() {
    let photo = BackgroundEffect::Preset(BackgroundPreset::LivingRoom);
    let illustration = BackgroundEffect::Preset(BackgroundPreset::Forest);
    let own = BackgroundEffect::Custom("4".parse().unwrap());
    let full = EffectsOffer::Full;
    assert!(full.has_picker() && full.has_preview());
    assert!(
      [photo, illustration, own]
        .iter()
        .all(|effect| full.offers(*effect))
    );
    let none = EffectsOffer::Unavailable;
    assert!(!none.has_picker() && !none.has_preview());
    assert!(!none.offers(BackgroundEffect::BlurLight) && !none.offers(photo));
    assert!(none.offers(BackgroundEffect::None));
  }

  #[test]
  fn own_backgrounds_have_a_stable_wire_format() {
    let effect = BackgroundEffect::Custom("7".parse().unwrap());
    assert_eq!(
      serde_json::to_value(effect).unwrap(),
      serde_json::json!({"custom": "7"})
    );
    assert_eq!(effect.slug(), "custom");
    let preset: BackgroundEffect = serde_json::from_value(serde_json::json!({"preset": "forest"})).unwrap();
    assert_eq!(preset, BackgroundEffect::Preset(BackgroundPreset::Forest));
  }

  use super::*;

  #[test]
  fn effect_slugs_are_unique() {
    let mut slugs: Vec<&str> = BackgroundEffect::ALL.iter().map(|effect| effect.slug()).collect();
    slugs.sort_unstable();
    slugs.dedup();
    assert_eq!(slugs.len(), BackgroundEffect::ALL.len());
  }
}

/// How a call in the history relates to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallDirection {
  /// The call rang the user and they never joined.
  Missed,
  /// Somebody else started it and the user joined.
  Incoming,
  /// The user started it.
  Outgoing,
}

/// One call of the history list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallHistoryItem {
  /// The call's ID as text (the server's ID, used to page and as the list key).
  pub id: String,
  pub conversation: ConversationId,
  pub direction: CallDirection,
  pub started_at: TimestampMs,
  /// Absent while the call goes on.
  #[serde(default)]
  pub maybe_ended_at: Option<TimestampMs>,
  /// Who started it, if known.
  #[serde(default)]
  pub maybe_started_by: Option<UserId>,
  /// Everybody who joined at some point.
  pub participants: Vec<UserId>,
}

impl CallHistoryItem {
  /// How long the call lasted; `None` while it goes on.
  pub fn duration_ms(&self) -> Option<i64> {
    self.maybe_ended_at.map(|ended| (ended - self.started_at).max(0))
  }

  pub fn is_ongoing(&self) -> bool {
    self.maybe_ended_at.is_none()
  }
}

#[cfg(test)]
mod device_tests {
  use super::*;

  #[test]
  fn browser_listings_tell_hidden_devices_from_missing_ones() {
    assert_eq!(DevicePresence::from_ids([]), DevicePresence::Missing);
    assert_eq!(DevicePresence::from_ids([""]), DevicePresence::Hidden);
    assert_eq!(DevicePresence::from_ids(["", "cam-1"]), DevicePresence::Present);
    assert_eq!(
      DevicePresence::from_ids(["default", "mic-1"]),
      DevicePresence::Present
    );
  }

  #[test]
  fn an_empty_kind_is_missing_only_when_the_browser_would_have_listed_it() {
    use BrowserPermission::{Granted, Prompt, Unknown};
    // Allowed, or the browser listed other devices (unnamed ones per kind before permission).
    assert_eq!(
      DevicePresence::in_browser([], Granted, false),
      DevicePresence::Missing
    );
    assert_eq!(
      DevicePresence::in_browser([], Prompt, true),
      DevicePresence::Missing
    );
    // A browser that lists nothing before permission tells nothing.
    assert_eq!(
      DevicePresence::in_browser([], Prompt, false),
      DevicePresence::Unknown
    );
    assert_eq!(
      DevicePresence::in_browser([], Unknown, false),
      DevicePresence::Unknown
    );
  }

  #[test]
  fn a_refused_permission_blocks_unless_devices_are_named() {
    use BrowserPermission::{Denied, Prompt};
    assert_eq!(
      DevicePresence::in_browser([""], Denied, true),
      DevicePresence::Blocked
    );
    assert_eq!(
      DevicePresence::in_browser([], Denied, false),
      DevicePresence::Blocked
    );
    assert_eq!(
      DevicePresence::in_browser([""], Prompt, true),
      DevicePresence::Hidden
    );
    assert_eq!(
      DevicePresence::in_browser(["cam-1"], Denied, true),
      DevicePresence::Present
    );
    assert_eq!(BrowserPermission::from_state("denied"), Denied);
    assert_eq!(BrowserPermission::from_state("later"), BrowserPermission::Unknown);
  }

  #[test]
  fn named_listings_are_present_or_missing() {
    let camera = MediaDevice {
      id: "cam-1".into(),
      label: "Camera".into(),
    };
    let devices = MediaDevices::listed(vec![camera], Vec::new(), Vec::new());
    assert_eq!(devices.camera_presence, DevicePresence::Present);
    assert_eq!(devices.microphone_presence, DevicePresence::Missing);
  }

  #[test]
  fn presence_is_forward_compatible_on_the_wire() {
    let old: MediaDevices = serde_json::from_str(r#"{"cameras":[],"microphones":[],"speakers":[]}"#).unwrap();
    assert_eq!(old.camera_presence, DevicePresence::Unknown);
    let newer: MediaDevices = serde_json::from_str(
      r#"{"cameras":[],"microphones":[],"speakers":[],"camera_presence":"on_mars","microphone_presence":"blocked"}"#,
    )
    .unwrap();
    assert_eq!(newer.camera_presence, DevicePresence::Unknown);
    assert_eq!(newer.microphone_presence, DevicePresence::Blocked);
    assert_eq!(
      serde_json::to_value(DevicePresence::Missing).unwrap(),
      serde_json::json!("missing")
    );
  }
}

#[cfg(test)]
mod history_tests {
  use super::*;
  use crate::model::id_from_raw;

  #[test]
  fn duration_is_known_once_the_call_ended() {
    let mut call = CallHistoryItem {
      id: "1".into(),
      conversation: id_from_raw(1),
      direction: CallDirection::Outgoing,
      started_at: 1_000,
      maybe_ended_at: None,
      maybe_started_by: None,
      participants: Vec::new(),
    };
    assert!(call.is_ongoing());
    assert_eq!(call.duration_ms(), None);
    call.maybe_ended_at = Some(61_000);
    assert_eq!(call.duration_ms(), Some(60_000));
    call.maybe_ended_at = Some(0);
    assert_eq!(call.duration_ms(), Some(0));
  }
}

#[cfg(test)]
mod preset_tests {
  use std::collections::HashSet;
  use std::path::Path;

  use super::*;

  #[test]
  fn effects_list_each_preset_once_in_picker_order() {
    let slugs: Vec<&str> = BackgroundEffect::ALL.iter().map(|effect| effect.slug()).collect();
    assert_eq!(slugs.iter().collect::<HashSet<_>>().len(), slugs.len());
    assert_eq!(&slugs[..3], ["none", "blur-light", "blur-strong"]);
    let groups: Vec<EffectGroup> = BackgroundEffect::ALL
      .iter()
      .map(|effect| effect.group())
      .collect();
    assert!(groups.is_sorted_by_key(|group| *group as u8));
    assert_eq!(
      groups
        .iter()
        .filter(|group| **group == EffectGroup::Photos)
        .count(),
      BackgroundPreset::PHOTOS.len()
    );
    assert!(BackgroundEffect::ALL.contains(&BackgroundEffect::Preset(BackgroundPreset::Forest)));
  }

  #[test]
  fn every_photo_has_a_picture_and_a_thumbnail() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/backgrounds");
    for preset in BackgroundPreset::PHOTOS {
      let name = format!("{}.jpg", preset.slug());
      assert!(assets.join(&name).is_file(), "missing {name}");
      assert!(
        assets.join("thumbs").join(&name).is_file(),
        "missing thumbs/{name}"
      );
    }
  }

  #[test]
  fn presets_keep_their_wire_names() {
    // Stored preferences and policies contain these; never rename without a migration.
    for (preset, wire) in [
      (BackgroundPreset::Office, "\"office\""),
      (BackgroundPreset::Forest, "\"forest\""),
      (BackgroundPreset::LivingRoom, "\"living_room\""),
      (BackgroundPreset::LakeMorning, "\"lake_morning\""),
    ] {
      assert_eq!(serde_json::to_string(&preset).unwrap(), wire);
    }
  }
}

#[cfg(test)]
mod huddle_tests {
  use super::*;
  use crate::model::id_from_raw;

  #[test]
  fn another_device_counts_only_when_the_roster_lists_one() {
    let (me, other) = (id_from_raw(1), id_from_raw(2));
    let this_device = entry(me, 10);
    let mine_elsewhere = [entry(me, 10), entry(me, 11), entry(other, 20)];
    let only_this_one = [entry(me, 10), entry(other, 20)];
    assert_eq!(
      OwnCallDevices::of(Some(this_device), &mine_elsewhere),
      OwnCallDevices::Elsewhere
    );
    assert_eq!(
      OwnCallDevices::of(Some(this_device), &only_this_one),
      OwnCallDevices::NoneElsewhere
    );
    assert_eq!(
      OwnCallDevices::of(Some(this_device), &[entry(other, 20)]),
      OwnCallDevices::NoneElsewhere
    );
    assert_eq!(OwnCallDevices::of(None, &mine_elsewhere), OwnCallDevices::Unknown);
    assert_eq!(
      OwnCallDevices::of(Some(this_device), &[]),
      OwnCallDevices::Unknown
    );
  }

  /// Issue #976: the bar says "on another device" only for a device other than this one; without
  /// knowing its own entry, the user being listed counts as before.
  #[test]
  fn the_bar_offers_the_other_device_choices_only_for_another_device() {
    let (me, other) = (id_from_raw(1), id_from_raw(2));
    let huddle = |own_devices| HuddleInfo {
      participants: vec![me, other],
      own_devices,
    };
    assert!(huddle(OwnCallDevices::Elsewhere).is_on_other_device(me));
    assert!(!huddle(OwnCallDevices::NoneElsewhere).is_on_other_device(me));
    assert!(huddle(OwnCallDevices::Unknown).is_on_other_device(me));
    assert!(!huddle(OwnCallDevices::Unknown).is_on_other_device(id_from_raw(3)));
  }

  fn entry(user: UserId, device: u64) -> CallRosterEntry {
    CallRosterEntry {
      user_id: user,
      device_id: id_from_raw(device),
    }
  }
}
