//! Applies the media engine's events to the UI's [`CallView`]: who is in the call, speaking,
//! sharing, sending video or reconnecting. The engine reports devices; the UI shows people.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use teamcraft_client_api::call_view::CallView;
use teamcraft_client_api::calls::{
  ActiveCall, CallAudioDevice, CallEndReason, CallPresenceSounds, CallRecorder, CallStatusSounds,
  CaptionLine, EncryptionFailure, MAX_CAPTION_LINES, MAX_KEPT_REACTIONS, OwnRecordingConsent, Participant,
  RecordingConsentState, RemoteVideoTrack, RingbackTone, ScreenShareSound, ShownReaction,
};
use teamcraft_crypto::call_recording::ConsentAnswer;
use teamcraft_proto::{DeviceId, MediaStreamId, UserId, VideoCodec, VideoTrackKind};

use crate::audio_io::AudioDirection;
use crate::call_cues::StatusCues;
use crate::call_engine::{CallEngineEvent, OwnConsentStatus, OwnVideoEnd};
use crate::call_presence::PresenceCues;
use crate::call_recording_notice::Recorder;
use crate::call_resilience::CallTransport;
use crate::ringback::{Farewell, RingEndTone};

/// The UI's name of one of the call's audio devices.
fn call_audio_device(direction: AudioDirection) -> CallAudioDevice {
  match direction {
    AudioDirection::Microphone => CallAudioDevice::Microphone,
    AudioDirection::Speakers => CallAudioDevice::Speakers,
  }
}

/// How this device leaves a call that ended for it by itself (#997, #2500): after a declined or
/// busy ring the tone that says so, at the ringback's volume; with the ringback off, and for every
/// other end, the hang-up tone (which follows the status sounds setting).
pub fn farewell_for(maybe_reason: Option<CallEndReason>, ringback: RingbackTone) -> Farewell {
  let tone = match maybe_reason {
    Some(CallEndReason::Declined) => RingEndTone::Declined,
    Some(CallEndReason::Busy) => RingEndTone::Busy,
    _ => return Farewell::HangUp,
  };
  match ringback.volume_while(true) {
    Some(volume_percent) => Farewell::RingEnd { tone, volume_percent },
    None => Farewell::HangUp,
  }
}

/// Who is who in the active call: the engine reports devices, the UI shows people.
#[derive(Debug, Default)]
pub struct CallRoster {
  own_device: Option<DeviceId>,
  users_by_device: HashMap<DeviceId, UserId>,
  sharing_screen: BTreeSet<DeviceId>,
  /// Others' video tracks: who sends each and what it shows.
  video_devices: HashMap<MediaStreamId, (DeviceId, VideoTrackKind)>,
  /// This device's published screen track.
  maybe_own_screen: Option<MediaStreamId>,
  /// Others' devices whose connection was lost and who are rejoining.
  reconnecting: BTreeSet<DeviceId>,
  /// Others' devices whose microphone is muted (their own report).
  muted: BTreeSet<DeviceId>,
  /// Others' devices with a raised hand (their sealed signal, #2324).
  raised_hands: BTreeSet<DeviceId>,
  /// The id of the next reaction shown (#2324).
  next_reaction_id: u64,
  /// Others' devices that record the call (e2ee.md §8.3), as the engine reports them.
  recording: Vec<Recorder>,
  /// Others' devices whose call key didn't verify: kept out of the encryption.
  refused: BTreeSet<DeviceId>,
  /// Others' tracks whose capture stalled, as their frames say (#1805).
  stalled_captures: Vec<(DeviceId, VideoTrackKind)>,
  /// Own tracks whose capture stalled (#1805): the hint stays while any of them is.
  own_stalled: Vec<VideoTrackKind>,
  /// The video codecs this device decodes; empty: not said, every track counts as decodable.
  video_decoders: Vec<VideoCodec>,
}

impl CallRoster {
  pub fn new(own_device: DeviceId) -> Self {
    Self {
      own_device: Some(own_device),
      ..Self::default()
    }
  }

  /// The other devices in the call and whose each is.
  pub fn devices(&self) -> &HashMap<DeviceId, UserId> {
    &self.users_by_device
  }

  /// How many other devices lost their connection and are rejoining.
  pub fn reconnecting_device_count(&self) -> usize {
    self.reconnecting.len()
  }

  /// Others' devices that record the call or ask to, as the engine reports them:
  /// [`ActiveCall::recorders`] has them by person.
  pub fn recording_devices(&self) -> &[Recorder] {
    &self.recording
  }

  /// What another device's video track shows, while it is published.
  pub fn video_kind(&self, stream: MediaStreamId) -> Option<&VideoTrackKind> {
    self.video_devices.get(&stream).map(|(_, kind)| kind)
  }

  /// The video codecs this device decodes (`MediaCapabilities::video_decoders`): others' tracks in
  /// another codec are marked [`RemoteVideoTrack::is_undecodable`] (#1793).
  pub fn set_video_decoders(&mut self, decoders: Vec<VideoCodec>) {
    self.video_decoders = decoders;
  }

  /// Updates the view's active call from one engine event; `true` if the UI should read again. Audio and
  /// video frames are not for this (the media drivers handle them) and return `false`.
  pub fn apply(&mut self, view: &mut CallView, event: CallEngineEvent) -> bool {
    let roster = self;
    if view.maybe_active.is_none() {
      return false;
    }
    roster.update_video_tracks(&mut view.video_tracks, &event);
    let Some(active) = view.maybe_active.as_mut() else {
      return false;
    };
    match event {
      CallEngineEvent::Joined { participants, .. } => {
        for participant in participants {
          roster
            .users_by_device
            .insert(participant.device_id, participant.user_id);
        }
      },
      CallEngineEvent::ParticipantJoined(participant) => {
        roster
          .users_by_device
          .insert(participant.device_id, participant.user_id);
      },
      CallEngineEvent::ParticipantLeft(device_id) => {
        roster.stalled_captures.retain(|(device, _)| *device != device_id);
        active.stalled_videos = roster.stalled_users();
        roster.users_by_device.remove(&device_id);
        roster.sharing_screen.remove(&device_id);
        roster.reconnecting.remove(&device_id);
        roster.muted.remove(&device_id);
        roster.raised_hands.remove(&device_id);
        active.reconnecting = roster.reconnecting_users();
        if roster.refused.remove(&device_id) {
          active.unverified = roster.refused_users();
        }
      },
      CallEngineEvent::RemoteCaptureStalled {
        device,
        kind,
        is_stalled,
      } => {
        roster
          .stalled_captures
          .retain(|(stalled, stalled_kind)| (*stalled, stalled_kind) != (device, &kind));
        if is_stalled {
          roster.stalled_captures.push((device, kind));
        }
        let users = roster.stalled_users();
        let has_changed = active.stalled_videos != users;
        active.stalled_videos = users;
        return has_changed;
      },
      CallEngineEvent::MemberRefused(device_id) => {
        roster.refused.insert(device_id);
        active.unverified = roster.refused_users();
        return true;
      },
      CallEngineEvent::RecordersChanged(recorders) => {
        roster.recording = recorders;
        active.recorders = roster.recorders();
      },
      CallEngineEvent::OwnRecordingConsent(maybe_status) => {
        if let Some(own) = active.maybe_own_recording.as_mut() {
          own.maybe_consent = maybe_status.map(|status| roster.own_consent(&status));
        }
        return true;
      },
      CallEngineEvent::OwnRecordingUnconfirmed(is_unconfirmed) => {
        if let Some(own) = active.maybe_own_recording.as_mut() {
          own.is_unconfirmed = is_unconfirmed;
        }
        return true;
      },
      CallEngineEvent::ParticipantMuted { device_id, is_muted } => {
        if is_muted {
          roster.muted.insert(device_id);
        } else {
          roster.muted.remove(&device_id);
        }
      },
      CallEngineEvent::HandRaised { device_id, is_raised } => {
        if is_raised {
          roster.raised_hands.insert(device_id);
        } else {
          roster.raised_hands.remove(&device_id);
        }
      },
      CallEngineEvent::Reaction { device_id, reaction } => {
        let Some(user) = roster.users_by_device.get(&device_id).copied() else {
          return false;
        };
        roster.next_reaction_id += 1;
        if active.reactions.len() >= MAX_KEPT_REACTIONS {
          active.reactions.remove(0);
        }
        active.reactions.push(ShownReaction {
          id: roster.next_reaction_id,
          user,
          reaction,
          at: now_ms(),
        });
        return true;
      },
      CallEngineEvent::Reconnecting => {
        active.is_reconnecting = true;
        // The SFU says again after the rejoin what is paused (#1891).
        active.is_video_yielded_for_voice = false;
        for track in view.video_tracks.values_mut() {
          track.is_paused_by_publisher = false;
        }
        // The SFU's answer to the rejoin names the muted devices again, and the others tell their
        // raised hands again once they see this device back (#2324).
        roster.muted.clear();
        roster.raised_hands.clear();
        // Who else is away comes again with the SFU's answer to the rejoin.
        roster.reconnecting.clear();
        active.reconnecting.clear();
        return true;
      },
      CallEngineEvent::Reconnected => {
        active.is_reconnecting = false;
        return true;
      },
      CallEngineEvent::TransportChanged(transport) => {
        active.is_on_limited_network = transport == CallTransport::Fallback;
        return true;
      },
      CallEngineEvent::VideoHeldForVoice(is_held) => {
        let has_changed = active.is_video_held_for_voice != is_held;
        active.is_video_held_for_voice = is_held;
        return has_changed;
      },
      CallEngineEvent::VideoYieldedForVoice(is_yielded) => {
        let has_changed = active.is_video_yielded_for_voice != is_yielded;
        active.is_video_yielded_for_voice = is_yielded;
        return has_changed;
      },
      // The track's flag changed above.
      CallEngineEvent::RemoteVideoPaused { .. } => return true,
      CallEngineEvent::DecodeLimited(is_limited) => {
        let has_changed = active.is_video_limited_by_device != is_limited;
        active.is_video_limited_by_device = is_limited;
        return has_changed;
      },
      CallEngineEvent::CaptureStalled { kind, .. } => {
        if !roster.own_stalled.contains(&kind) {
          roster.own_stalled.push(kind);
        }
        let has_changed = !active.is_own_capture_stalled;
        active.is_own_capture_stalled = true;
        return has_changed;
      },
      CallEngineEvent::CaptureRecovered(kind) => {
        roster.own_stalled.retain(|stalled| *stalled != kind);
        let is_stalled = !roster.own_stalled.is_empty();
        let has_changed = active.is_own_capture_stalled != is_stalled;
        active.is_own_capture_stalled = is_stalled;
        return has_changed;
      },
      CallEngineEvent::AudioDeviceFailed(direction) => {
        let device = call_audio_device(direction);
        if active.failed_audio_devices.contains(&device) {
          return false;
        }
        active.failed_audio_devices.push(device);
        return true;
      },
      CallEngineEvent::AudioDeviceStandIn {
        is_microphone,
        is_speakers,
      } => {
        let count = active.audio_stand_ins.len();
        for (is_standing_in, device) in [
          (is_microphone, CallAudioDevice::Microphone),
          (is_speakers, CallAudioDevice::Speakers),
        ] {
          if is_standing_in && !active.audio_stand_ins.contains(&device) {
            active.audio_stand_ins.push(device);
          }
        }
        return active.audio_stand_ins.len() != count;
      },
      CallEngineEvent::AudioDevicesSwitched => {
        let has_changed = !(active.audio_stand_ins.is_empty() && active.failed_audio_devices.is_empty());
        active.audio_stand_ins.clear();
        active.failed_audio_devices.clear();
        return has_changed;
      },
      CallEngineEvent::AudioDeviceRestored(direction) => {
        let device = call_audio_device(direction);
        let count = active.failed_audio_devices.len();
        active.failed_audio_devices.retain(|failed| *failed != device);
        return active.failed_audio_devices.len() != count;
      },
      CallEngineEvent::ParticipantReconnecting(device_id) => {
        roster.reconnecting.insert(device_id);
        active.reconnecting = roster.reconnecting_users();
        return true;
      },
      CallEngineEvent::ParticipantReconnected(device_id) => {
        roster.reconnecting.remove(&device_id);
        active.reconnecting = roster.reconnecting_users();
        return true;
      },
      CallEngineEvent::ActiveSpeakers(devices) => {
        let mut speakers = Vec::new();
        for user in devices
          .iter()
          .filter_map(|device| roster.users_by_device.get(device))
        {
          if !speakers.contains(user) {
            speakers.push(*user);
          }
        }
        active.active_speakers = speakers;
      },
      CallEngineEvent::Secured { privacy_code, .. } => {
        active.is_secured = true;
        active.maybe_privacy_code = Some(privacy_code);
        active.maybe_encryption_failure = None;
      },
      CallEngineEvent::EncryptionFailed { retry_after } => {
        active.is_secured = false;
        active.maybe_encryption_failure = Some(EncryptionFailure {
          retry_after_secs: u32::try_from(retry_after.as_secs()).unwrap_or(u32::MAX),
        });
      },
      CallEngineEvent::MuteChanged(is_muted) => {
        active.is_muted = is_muted;
        if !is_muted {
          active.maybe_muted_by_host = None;
        }
      },
      CallEngineEvent::MutedByHost { by_user_id } => active.maybe_muted_by_host = Some(by_user_id),
      // Our shared sound stopped without us (a host's "mute all"): the share goes on without it.
      CallEngineEvent::ScreenAudioChanged {
        device_id,
        is_shared: false,
      } if Some(device_id) == roster.own_device => active.screen_sound = ScreenShareSound::Off,
      CallEngineEvent::RemovedByHost { by_user_id } => {
        view.maybe_end_reason = Some(CallEndReason::RemovedByHost { by: by_user_id });
        return true;
      },
      CallEngineEvent::EndedByHost { by_user_id } => {
        view.maybe_end_reason = Some(CallEndReason::EndedByHost { by: by_user_id });
        return true;
      },
      CallEngineEvent::DeafenChanged(is_deafened) => active.is_deafened = is_deafened,
      CallEngineEvent::VideoPublished(track) if track.kind == VideoTrackKind::Screen => {
        roster.sharing_screen.insert(track.device_id);
        if Some(track.device_id) == roster.own_device {
          roster.maybe_own_screen = Some(track.stream_id);
          active.maybe_screen_share_taken_over_by = None;
        }
      },
      // The SFU lost our share with the slot (a rejoin after its restart): the engine publishes it
      // again and the driver keeps capturing it, so it still shows as shared (with its sound, which
      // the engine asks for again too). Showing it stopped would hide a running share. Not marked
      // shared on the new publication instead: a share stopped meanwhile may still be confirmed.
      CallEngineEvent::VideoUnpublished(stream_id)
        if roster.maybe_own_screen == Some(stream_id) && active.is_reconnecting =>
      {
        roster.maybe_own_screen = None;
        return false;
      },
      // Our share ended without the stop button (from the system's indicator, or the SFU dropped
      // it): its sound stopped with it, and the UI must not show a share that isn't there.
      CallEngineEvent::VideoUnpublished(stream_id) if roster.maybe_own_screen == Some(stream_id) => {
        roster.maybe_own_screen = None;
        roster.end_own_screen(active);
      },
      // Another device's share replaced ours (one screen share per call): the UI says who.
      CallEngineEvent::OwnVideoEnded {
        kind: VideoTrackKind::Screen,
        end: OwnVideoEnd::TakenOver { by_user_id, .. },
      } => {
        roster.end_own_screen(active);
        active.maybe_screen_share_taken_over_by = Some(by_user_id);
      },
      // The driver stopped an own track whose camera or share went away by itself.
      CallEngineEvent::OwnVideoEnded { kind, .. } => match kind {
        VideoTrackKind::Camera => active.is_camera_on = false,
        VideoTrackKind::Screen => roster.end_own_screen(active),
        _ => return false,
      },
      // Remote tracks changed (see update_video_tracks); the snapshot lists them.
      CallEngineEvent::VideoPublished(_)
      | CallEngineEvent::VideoTrackChanged(_)
      | CallEngineEvent::VideoUnpublished(_) => {},
      CallEngineEvent::Error(error) => {
        // The SFU's message names the request's subject ("unknown video track …"): the error
        // carries no request id (issue #976).
        tracing::warn!(error_code = ?error.error_code, message = %error.message, "the SFU rejected a call request");
        return false;
      },
      CallEngineEvent::UntrustedRoster | CallEngineEvent::UnauthenticatedKeys => {
        // The apps always pass a roster and an authenticator; seeing these is a bug.
        tracing::warn!(?event, "call runs without full verification");
        return false;
      },
      _ => return false,
    }
    active.participants = roster.participants();
    true
  }

  /// A line of this device's live captions (#215): the speaker's sentence so far replaces its
  /// earlier text, a new sentence adds a line, the oldest go beyond [`MAX_CAPTION_LINES`]. A final
  /// sentence with no words takes its line away. `false` (nothing to show) while captions are off
  /// or the speaker's device isn't in the roster.
  pub fn apply_caption(&self, view: &mut CallView, caption: CaptionText) -> bool {
    let Some(captions) = view
      .maybe_active
      .as_mut()
      .and_then(|active| active.maybe_captions.as_mut())
    else {
      return false;
    };
    let Some(user) = self.users_by_device.get(&caption.speaker).copied() else {
      return false;
    };
    apply_caption_line(&mut captions.lines, user, caption)
  }

  fn end_own_screen(&mut self, active: &mut ActiveCall) {
    if let Some(device) = self.own_device {
      self.sharing_screen.remove(&device);
    }
    active.is_sharing_screen = false;
    active.screen_sound = ScreenShareSound::Off;
  }

  /// Keeps the list of others' video tracks (and which device sends each) current.
  fn update_video_tracks(
    &mut self,
    tracks: &mut BTreeMap<MediaStreamId, RemoteVideoTrack>,
    event: &CallEngineEvent,
  ) {
    match event {
      CallEngineEvent::VideoPublished(track) if Some(track.device_id) != self.own_device => {
        self
          .video_devices
          .insert(track.stream_id, (track.device_id, track.kind.clone()));
        if let Some(user) = self.users_by_device.get(&track.device_id) {
          tracks.insert(
            track.stream_id,
            RemoteVideoTrack {
              stream_id: track.stream_id,
              user: *user,
              kind: track.kind.clone(),
              layers: track
                .layers
                .iter()
                .map(|layer| (layer.width, layer.height))
                .collect(),
              // The base layer is in the track's codec; every viewer must decode that one.
              is_undecodable: !self.video_decoders.is_empty() && !self.video_decoders.contains(&track.codec),
              is_paused_by_publisher: false,
            },
          );
        }
      },
      // Same stream, same tile (#2417): only the sizes it comes in changed.
      CallEngineEvent::VideoTrackChanged(track) => {
        if let Some(known) = tracks.get_mut(&track.stream_id) {
          known.layers = track
            .layers
            .iter()
            .map(|layer| (layer.width, layer.height))
            .collect();
        }
      },
      CallEngineEvent::RemoteVideoPaused { stream_id, is_paused } => {
        if let Some(track) = tracks.get_mut(stream_id) {
          track.is_paused_by_publisher = *is_paused;
        }
      },
      CallEngineEvent::VideoUnpublished(stream_id) => {
        tracks.remove(stream_id);
        if let Some((device, VideoTrackKind::Screen)) = self.video_devices.remove(stream_id) {
          self.sharing_screen.remove(&device);
        }
      },
      CallEngineEvent::ParticipantLeft(device_id) => {
        self.video_devices.retain(|stream_id, (device, _)| {
          let keeps = device != device_id;
          if !keeps {
            tracks.remove(stream_id);
          }
          keeps
        });
      },
      _ => {},
    }
  }

  /// People with a device refused: a person whose phone is fine but whose laptop's key is forged
  /// is shown as not verified all the same.
  pub fn refused_users(&self) -> Vec<UserId> {
    let users: BTreeSet<UserId> = self
      .refused
      .iter()
      .filter_map(|device| self.users_by_device.get(device).copied())
      .collect();
    users.into_iter().collect()
  }

  /// People with a track whose capture stalled (#1805).
  fn stalled_users(&self) -> Vec<UserId> {
    let users: BTreeSet<UserId> = self
      .stalled_captures
      .iter()
      .filter_map(|(device, _)| self.users_by_device.get(device).copied())
      .collect();
    users.into_iter().collect()
  }

  /// People all of whose devices in the call are reconnecting.
  pub fn reconnecting_users(&self) -> Vec<UserId> {
    let mut users: BTreeSet<UserId> = self
      .reconnecting
      .iter()
      .filter_map(|device| self.users_by_device.get(device).copied())
      .collect();
    users.retain(|user| {
      self
        .users_by_device
        .iter()
        .filter(|(_, owner)| *owner == user)
        .all(|(device, _)| self.reconnecting.contains(device))
    });
    users.into_iter().collect()
  }

  /// Who records (or asks to), one entry per person: verified when every recording device of
  /// theirs is, left when every one of them left, asking while any of them asks, and this
  /// device's answer as the least it gave any of them (#2115).
  fn recorders(&self) -> Vec<CallRecorder> {
    let mut by_user: Vec<CallRecorder> = Vec::new();
    for recorder in &self.recording {
      let Some(user) = recorder
        .maybe_user_id
        .or_else(|| self.users_by_device.get(&recorder.device_id).copied())
      else {
        continue;
      };
      let consent = consent_state(recorder);
      match by_user.iter_mut().find(|known| known.user == user) {
        Some(known) => {
          known.is_verified &= recorder.is_verified;
          known.has_left &= recorder.has_left;
          known.is_asking |= recorder.is_requesting;
          known.consent = least_consent(known.consent, consent);
        },
        None => by_user.push(CallRecorder {
          user,
          is_verified: recorder.is_verified,
          has_left: recorder.has_left,
          consent,
          is_asking: recorder.is_requesting,
        }),
      }
    }
    by_user
  }

  /// The answers to this device's own recording, by person (#2115): a person is waited for while
  /// any device of theirs is, declined where any declined, else allowed.
  fn own_consent(&self, status: &OwnConsentStatus) -> OwnRecordingConsent {
    let user_of = |device: &DeviceId| self.users_by_device.get(device).copied();
    let unanswered: BTreeSet<UserId> = status.unanswered.iter().filter_map(user_of).collect();
    let declined: BTreeSet<UserId> = status
      .declined
      .iter()
      .filter_map(user_of)
      .filter(|user| !unanswered.contains(user))
      .collect();
    let allowed: BTreeSet<UserId> = status
      .allowed
      .iter()
      .filter_map(user_of)
      .filter(|user| !unanswered.contains(user) && !declined.contains(user))
      .collect();
    OwnRecordingConsent {
      is_waiting: status.is_waiting,
      allowed: allowed.into_iter().collect(),
      declined: declined.into_iter().collect(),
      unanswered: unanswered.into_iter().collect(),
    }
  }

  /// Whether `device` is left out of a running recording that asked for consent (#2115): one by
  /// another device that doesn't have its verified "allow".
  fn is_left_out(&self, device: &DeviceId) -> bool {
    self.recording.iter().any(|recorder| {
      recorder.asks_consent
        && !recorder.is_requesting
        && recorder.device_id != *device
        && !recorder.allowed.contains(device)
    })
  }

  /// The other people in the call, each once, by user id.
  pub fn participants(&self) -> Vec<Participant> {
    let mut by_user: BTreeMap<UserId, Participant> = BTreeMap::new();
    for (device, user) in &self.users_by_device {
      let participant = by_user.entry(*user).or_insert(Participant {
        user: *user,
        // Muted when every device of the person in the call is.
        is_muted: true,
        is_camera_on: false,
        has_hand_raised: false,
        is_sharing_screen: false,
        is_recording: false,
        is_left_out_of_recording: false,
      });
      participant.is_muted &= self.muted.contains(device);
      participant.is_left_out_of_recording |= self.is_left_out(device);
      participant.has_hand_raised |= self.raised_hands.contains(device);
      participant.is_recording |= self
        .recording
        .iter()
        .any(|recorder| recorder.device_id == *device);
      participant.is_sharing_screen |= self.sharing_screen.contains(device);
      participant.is_camera_on |= self
        .video_devices
        .values()
        .any(|(sender, kind)| sender == device && *kind == VideoTrackKind::Camera);
    }
    by_user.into_values().collect()
  }
}

/// This device's part in a recording, from what the engine says (#2115).
fn consent_state(recorder: &Recorder) -> RecordingConsentState {
  match (recorder.asks_consent, recorder.maybe_own_answer) {
    (false, _) => RecordingConsentState::NotAsked,
    (true, None) => RecordingConsentState::Unanswered,
    (true, Some(ConsentAnswer::Allow)) => RecordingConsentState::Allowed,
    (true, Some(ConsentAnswer::Decline)) => RecordingConsentState::Declined,
  }
}

/// Of two devices' states of one person, what the person sees: the one that still needs them.
fn least_consent(a: RecordingConsentState, b: RecordingConsentState) -> RecordingConsentState {
  use RecordingConsentState::{Allowed, Declined, NotAsked, Unanswered, Unknown};
  match (a, b) {
    (Unanswered | Unknown, _) | (_, Unanswered | Unknown) => Unanswered,
    (Declined, _) | (_, Declined) => Declined,
    (Allowed, _) | (_, Allowed) => Allowed,
    (NotAsked, NotAsked) => NotAsked,
  }
}

/// Puts one recognized sentence of `user` into the captions' `lines` (#215): the sentence so far
/// replaces its earlier text, a new sentence adds a line, the oldest go beyond
/// [`MAX_CAPTION_LINES`], and a final sentence with no words takes its line away. `false` when
/// nothing changed. Shared by the desktop's call view and the mobile apps' call state.
pub fn apply_caption_line(lines: &mut Vec<CaptionLine>, user: UserId, caption: CaptionText) -> bool {
  let maybe_line = lines.iter().position(|line| line.id == caption.sentence);
  match (maybe_line, caption.text.is_empty()) {
    (Some(index), true) => {
      lines.remove(index);
    },
    (Some(index), false) => {
      let line = &mut lines[index];
      line.text = caption.text;
      line.is_final = caption.is_final;
    },
    (None, true) => return false,
    (None, false) => {
      if lines.len() >= MAX_CAPTION_LINES {
        lines.remove(0);
      }
      lines.push(CaptionLine {
        id: caption.sentence,
        user,
        text: caption.text,
        is_final: caption.is_final,
        at: now_ms(),
      });
    },
  }
  true
}

/// One recognized sentence (or its part so far) of this device's live captions, by device: the
/// roster names the person ([`CallRoster::apply_caption`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionText {
  pub speaker: DeviceId,
  /// Counts up while captions run; the part so far and the final text share it.
  pub sentence: u64,
  pub text: String,
  pub is_final: bool,
}

/// The wall clock in milliseconds, for when a reaction arrived.
fn now_ms() -> i64 {
  web_time::SystemTime::now()
    .duration_since(web_time::UNIX_EPOCH)
    .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

/// The media's presence sound settings from the app's (#2493).
pub fn presence_cues(sounds: CallPresenceSounds) -> PresenceCues {
  let sounds = sounds.clamped();
  PresenceCues {
    answered: sounds.answered,
    joined: sounds.joined,
    left: sounds.left,
    lobby: sounds.lobby,
    volume: f32::from(sounds.volume_percent) / 100.0,
    max_participants: usize::from(sounds.max_participants),
  }
}

/// The status sounds the user's setting asks for.
pub fn status_cues(sounds: CallStatusSounds) -> StatusCues {
  match sounds {
    CallStatusSounds::All | CallStatusSounds::Unknown => StatusCues::All,
    CallStatusSounds::OwnOnly => StatusCues::OwnOnly,
    CallStatusSounds::Off => StatusCues::Off,
  }
}

/// What a screen share that just started shows of its sound: off when the user didn't ask for it,
/// shared when it is sent, and unavailable when it was asked for but the system or browser gave
/// none (Safari, Firefox, "share audio" unticked in Chromium's picker) or it couldn't be sent.
pub fn started_screen_sound(is_asked: bool, is_sent: bool) -> ScreenShareSound {
  match (is_asked, is_sent) {
    (false, _) => ScreenShareSound::Off,
    (true, true) => ScreenShareSound::Shared,
    (true, false) => ScreenShareSound::Unavailable,
  }
}

#[cfg(test)]
mod transport_tests {
  use teamcraft_client_api::call_view::CallView;
  use teamcraft_client_api::calls::{BackgroundEffect, CallKind, CallRequest};
  use teamcraft_proto::{ConversationId, Id, Snowflake};

  use super::*;

  #[test]
  fn the_fallback_shows_as_a_limited_network_until_a_rejoin_gets_quic_back() {
    let device = DeviceId::from_snowflake(Snowflake::new(1).unwrap());
    let mut roster = CallRoster::new(device);
    let mut view = CallView::default();
    view.start_active(
      CallRequest {
        conversation: ConversationId::from_snowflake(Snowflake::new(2).unwrap()),
        kind: CallKind::Group,
      },
      BackgroundEffect::default(),
      0,
    );
    let is_limited = |view: &CallView| view.maybe_active.as_ref().unwrap().is_on_limited_network;
    assert!(!is_limited(&view));
    assert!(roster.apply(
      &mut view,
      CallEngineEvent::TransportChanged(CallTransport::Fallback)
    ));
    assert!(is_limited(&view));
    assert!(roster.apply(&mut view, CallEngineEvent::TransportChanged(CallTransport::Quic)));
    assert!(!is_limited(&view));
  }

  /// #1762: a device that can't decode all it receives says so, calmly, until it can again; the
  /// same state again doesn't make the UI read.
  #[test]
  fn a_busy_device_shows_until_it_decodes_what_its_tiles_want() {
    let device = DeviceId::from_snowflake(Snowflake::new(1).unwrap());
    let mut roster = CallRoster::new(device);
    let mut view = CallView::default();
    view.start_active(
      CallRequest {
        conversation: ConversationId::from_snowflake(Snowflake::new(2).unwrap()),
        kind: CallKind::Group,
      },
      BackgroundEffect::default(),
      0,
    );
    let is_busy = |view: &CallView| view.maybe_active.as_ref().unwrap().is_video_limited_by_device;
    assert!(!is_busy(&view));
    assert!(roster.apply(&mut view, CallEngineEvent::DecodeLimited(true)));
    assert!(is_busy(&view));
    assert!(!roster.apply(&mut view, CallEngineEvent::DecodeLimited(true)));
    assert!(roster.apply(&mut view, CallEngineEvent::DecodeLimited(false)));
    assert!(!is_busy(&view));
    // #1805: an own capture that gives the others a still picture shows until it gives pictures
    // again (or its track goes, which the driver reports the same way).
    let is_stalled = |view: &CallView| view.maybe_active.as_ref().unwrap().is_own_capture_stalled;
    let stalled = CallEngineEvent::CaptureStalled {
      kind: VideoTrackKind::Screen,
      window: crate::capture_health::StallWindow {
        buffers: crate::capture_health::BufferCounts {
          unmapped: 150,
          ..Default::default()
        },
        ..Default::default()
      },
    };
    assert!(roster.apply(&mut view, stalled.clone()));
    assert!(is_stalled(&view));
    assert!(!roster.apply(&mut view, stalled));
    assert!(roster.apply(
      &mut view,
      CallEngineEvent::CaptureRecovered(VideoTrackKind::Screen)
    ));
    assert!(!is_stalled(&view));
    // Camera and screen stalled: the hint stays until both give pictures again.
    let camera = CallEngineEvent::CaptureStalled {
      kind: VideoTrackKind::Camera,
      window: crate::capture_health::StallWindow::default(),
    };
    let screen = CallEngineEvent::CaptureStalled {
      kind: VideoTrackKind::Screen,
      window: crate::capture_health::StallWindow::default(),
    };
    assert!(roster.apply(&mut view, camera));
    assert!(!roster.apply(&mut view, screen));
    assert!(!roster.apply(
      &mut view,
      CallEngineEvent::CaptureRecovered(VideoTrackKind::Camera)
    ));
    assert!(is_stalled(&view));
    assert!(roster.apply(
      &mut view,
      CallEngineEvent::CaptureRecovered(VideoTrackKind::Screen)
    ));
    assert!(!is_stalled(&view));
  }

  /// A refusal shows until the call is secured (#1555).
  #[test]
  fn an_encryption_failure_shows_until_secured() {
    let device = DeviceId::from_snowflake(Snowflake::new(1).unwrap());
    let mut roster = CallRoster::new(device);
    let mut view = CallView::default();
    view.start_active(
      CallRequest {
        conversation: ConversationId::from_snowflake(Snowflake::new(2).unwrap()),
        kind: CallKind::Group,
      },
      BackgroundEffect::default(),
      0,
    );
    let failure = |view: &CallView| view.maybe_active.as_ref().unwrap().maybe_encryption_failure;

    assert!(roster.apply(
      &mut view,
      CallEngineEvent::EncryptionFailed {
        retry_after: std::time::Duration::from_secs(300),
      }
    ));
    assert_eq!(
      failure(&view),
      Some(EncryptionFailure {
        retry_after_secs: 300
      })
    );
    assert!(roster.apply(
      &mut view,
      CallEngineEvent::Secured {
        epoch: 1,
        privacy_code: "1".to_owned(),
      }
    ));
    assert_eq!(failure(&view), None);
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_client_api::calls::{BackgroundEffect, CallKind, CallRequest};
  use teamcraft_proto::{
    CallId, CallParticipant, ConversationId, Id, MediaStreamId, Snowflake, VideoCodec, VideoTrack,
  };

  use super::*;
  use crate::call_engine::OwnVideoEnd;

  mod started_screen_sound {
    use super::*;

    #[test]
    fn sound_not_asked_for_is_off() {
      assert_eq!(started_screen_sound(false, false), ScreenShareSound::Off);
    }

    #[test]
    fn sound_asked_for_and_sent_is_shared() {
      assert_eq!(started_screen_sound(true, true), ScreenShareSound::Shared);
    }

    /// Safari and Firefox capture no sound, and Chromium's picker lets the user untick it: the
    /// picture goes alone, and the user sees why there is no sound.
    #[test]
    fn sound_asked_for_but_not_given_is_unavailable() {
      assert_eq!(started_screen_sound(true, false), ScreenShareSound::Unavailable);
    }
  }

  mod media_events {
    use super::*;

    #[test]
    fn devices_become_people_and_speakers() {
      let mut view = active_view();
      let mut roster = CallRoster::default();
      roster.apply(
        &mut view,
        CallEngineEvent::Joined {
          call_id: call(),
          participants: vec![participant(1, 10), participant(1, 11)],
        },
      );
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(2, 20)));
      roster.apply(
        &mut view,
        CallEngineEvent::ActiveSpeakers(vec![device(11), device(10), device(20)]),
      );
      roster.apply(
        &mut view,
        CallEngineEvent::VideoPublished(VideoTrack {
          stream_id: MediaStreamId(9),
          device_id: device(20),
          kind: VideoTrackKind::Screen,
          codec: VideoCodec::Vp9,
          layers: Vec::new(),
          maybe_publication_id: None,
        }),
      );
      assert!(roster.apply(
        &mut view,
        CallEngineEvent::Secured {
          epoch: 1,
          privacy_code: "123".into(),
        },
      ));
      let active = view.maybe_active.clone().unwrap();
      assert_eq!(active.active_speakers, vec![user(1), user(2)]);
      assert_eq!(active.participants.len(), 2, "one entry per person");
      assert!(
        active
          .participants
          .iter()
          .any(|p| p.user == user(2) && p.is_sharing_screen)
      );
      assert!(active.is_secured);
      assert_eq!(active.maybe_privacy_code.as_deref(), Some("123"));
    }

    #[test]
    fn a_person_shows_muted_when_every_device_of_them_in_the_call_is() {
      let mut view = active_view();
      let mut roster = CallRoster::new(device(10));
      for event in [
        CallEngineEvent::ParticipantJoined(participant(2, 20)),
        CallEngineEvent::ParticipantJoined(participant(2, 21)),
        CallEngineEvent::ParticipantMuted {
          device_id: device(20),
          is_muted: true,
        },
      ] {
        roster.apply(&mut view, event);
      }
      let is_muted = |view: &CallView| view.maybe_active.as_ref().unwrap().participants[0].is_muted;
      assert!(!is_muted(&view), "the second device is not muted");
      roster.apply(
        &mut view,
        CallEngineEvent::ParticipantMuted {
          device_id: device(21),
          is_muted: true,
        },
      );
      assert!(is_muted(&view));
      roster.apply(&mut view, CallEngineEvent::Reconnecting);
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(2, 20)));
      assert!(!is_muted(&view), "forgotten until the SFU says it again");
    }

    #[test]
    fn a_raised_hand_shows_on_its_person_until_lowered_left_or_reconnected() {
      let mut view = active_view();
      let mut roster = CallRoster::new(device(10));
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(2, 20)));
      let has_hand = |view: &CallView| view.maybe_active.as_ref().unwrap().participants[0].has_hand_raised;
      assert!(!has_hand(&view));
      let raise = CallEngineEvent::HandRaised {
        device_id: device(20),
        is_raised: true,
      };
      roster.apply(&mut view, raise.clone());
      assert!(has_hand(&view));
      roster.apply(
        &mut view,
        CallEngineEvent::HandRaised {
          device_id: device(20),
          is_raised: false,
        },
      );
      assert!(!has_hand(&view));
      roster.apply(&mut view, raise.clone());
      roster.apply(&mut view, CallEngineEvent::Reconnecting);
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(2, 20)));
      assert!(
        !has_hand(&view),
        "told again once the others see this device back"
      );
      roster.apply(&mut view, raise);
      roster.apply(&mut view, CallEngineEvent::ParticipantLeft(device(20)));
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(2, 20)));
      assert!(!has_hand(&view), "leaving lowers it");
    }

    #[test]
    fn reactions_are_kept_by_person_with_rising_ids_and_bounded() {
      use teamcraft_proto::CallReaction;

      let mut view = active_view();
      let mut roster = CallRoster::new(device(10));
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(2, 20)));
      // Of a device the roster doesn't know: nobody to show it for.
      assert!(!roster.apply(
        &mut view,
        CallEngineEvent::Reaction {
          device_id: device(99),
          reaction: CallReaction::Heart,
        },
      ));
      for _ in 0..MAX_KEPT_REACTIONS + 3 {
        assert!(roster.apply(
          &mut view,
          CallEngineEvent::Reaction {
            device_id: device(20),
            reaction: CallReaction::Applause,
          },
        ));
      }
      let reactions = &view.maybe_active.as_ref().unwrap().reactions;
      assert_eq!(reactions.len(), MAX_KEPT_REACTIONS);
      assert!(reactions.iter().all(|shown| shown.user == user(2)));
      assert_eq!(reactions.last().unwrap().id, (MAX_KEPT_REACTIONS + 3) as u64);
      assert!(reactions.windows(2).all(|pair| pair[0].id < pair[1].id));
    }

    #[test]
    fn captions_replace_a_sentence_so_far_and_stay_bounded() {
      use teamcraft_client_api::calls::{CallCaptions, CaptionLanguage};

      let mut view = active_view();
      let mut roster = CallRoster::new(device(10));
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(2, 20)));
      let text = |sentence: u64, text: &str, is_final: bool| CaptionText {
        speaker: device(20),
        sentence,
        text: text.to_owned(),
        is_final,
      };
      assert!(
        !roster.apply_caption(&mut view, text(1, "off", false)),
        "captions are off"
      );
      view.maybe_active.as_mut().unwrap().maybe_captions = Some(CallCaptions {
        language: CaptionLanguage::German,
        lines: Vec::new(),
        is_starting: false,
      });
      let lines = |view: &CallView| {
        view
          .maybe_active
          .as_ref()
          .unwrap()
          .maybe_captions
          .clone()
          .unwrap()
          .lines
      };
      assert!(roster.apply_caption(&mut view, text(1, "good", false)));
      assert!(roster.apply_caption(&mut view, text(1, "good morning", true)));
      let shown = lines(&view);
      assert_eq!(shown.len(), 1);
      assert_eq!(
        (shown[0].user, shown[0].text.as_str(), shown[0].is_final),
        (user(2), "good morning", true)
      );
      // Of a device the roster doesn't know: nobody to name.
      assert!(!roster.apply_caption(
        &mut view,
        CaptionText {
          speaker: device(99),
          ..text(2, "who", true)
        }
      ));
      // A sentence that turned out to have no words leaves no line.
      assert!(roster.apply_caption(&mut view, text(3, "uh", false)));
      assert!(roster.apply_caption(&mut view, text(3, "", true)));
      assert_eq!(lines(&view).len(), 1);
      for sentence in 10..10 + MAX_CAPTION_LINES as u64 + 2 {
        roster.apply_caption(&mut view, text(sentence, "more", true));
      }
      let shown = lines(&view);
      assert_eq!(shown.len(), MAX_CAPTION_LINES);
      assert_eq!(shown.last().unwrap().id, 10 + MAX_CAPTION_LINES as u64 + 1);
    }

    #[test]
    fn others_video_tracks_are_listed_until_unpublished() {
      let mut view = active_view();
      let mut roster = CallRoster::new(device(10));
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(2, 20)));
      for (owner, stream) in [(20, 7), (10, 8)] {
        roster.apply(
          &mut view,
          CallEngineEvent::VideoPublished(VideoTrack {
            stream_id: MediaStreamId(stream),
            device_id: device(owner),
            kind: VideoTrackKind::Camera,
            codec: VideoCodec::H264,
            layers: Vec::new(),
            maybe_publication_id: None,
          }),
        );
      }
      let tracks: Vec<MediaStreamId> = view.video_tracks.keys().copied().collect();
      assert_eq!(tracks, vec![MediaStreamId(7)], "own track not listed");
      assert_eq!(view.video_tracks[&MediaStreamId(7)].user, user(2));
      let others = &view.maybe_active.as_ref().unwrap().participants;
      assert!(others.iter().any(|p| p.user == user(2) && p.is_camera_on));
      roster.apply(&mut view, CallEngineEvent::VideoUnpublished(MediaStreamId(7)));
      assert!(view.video_tracks.is_empty());
      // Participants are recomputed with the next roster change.
      roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(3, 30)));
      let others = &view.maybe_active.as_ref().unwrap().participants;
      assert!(others.iter().all(|p| !p.is_camera_on));
    }

    #[test]
    fn a_share_ended_from_the_system_ends_in_the_ui_with_its_sound() {
      let mut view = sharing_view();
      let mut roster = CallRoster::new(device(10));
      roster.apply(&mut view, own_screen(8));
      // The capture ended without the stop button; the media driver unpublished the track.
      roster.apply(&mut view, CallEngineEvent::VideoUnpublished(MediaStreamId(8)));
      let active = view.maybe_active.as_ref().unwrap();
      assert!(!active.is_sharing_screen);
      assert_eq!(active.screen_sound, ScreenShareSound::Off);
    }

    /// Issue #920: after an SFU restart the engine publishes the share again on a new stream; the
    /// UI must not show it stopped while it is sent.
    #[test]
    fn a_share_lost_with_the_slot_stays_shown_while_it_is_sent_again() {
      let mut view = sharing_view();
      let mut roster = CallRoster::new(device(10));
      roster.apply(&mut view, own_screen(8));
      // The engine's rejoin without the slot: the old stream goes, the track is published again.
      roster.apply(&mut view, CallEngineEvent::Reconnecting);
      roster.apply(&mut view, CallEngineEvent::VideoUnpublished(MediaStreamId(8)));
      roster.apply(&mut view, CallEngineEvent::Reconnected);
      let is_shown = |view: &CallView| {
        let active = view.maybe_active.as_ref().unwrap();
        (active.is_sharing_screen, active.screen_sound)
      };
      assert_eq!(is_shown(&view), (true, ScreenShareSound::Shared));
      roster.apply(&mut view, own_screen(9));
      assert_eq!(is_shown(&view), (true, ScreenShareSound::Shared));
      // The new stream is the share now: ending it from the system ends it in the UI.
      roster.apply(&mut view, CallEngineEvent::VideoUnpublished(MediaStreamId(8)));
      assert_eq!(
        is_shown(&view),
        (true, ScreenShareSound::Shared),
        "the old stream is gone"
      );
      roster.apply(&mut view, CallEngineEvent::VideoUnpublished(MediaStreamId(9)));
      assert_eq!(is_shown(&view), (false, ScreenShareSound::Off));
    }

    #[test]
    fn an_own_camera_that_ended_by_itself_shows_off() {
      let mut view = active_view();
      if let Some(active) = view.maybe_active.as_mut() {
        active.is_camera_on = true;
        active.is_sharing_screen = true;
      }
      let mut roster = CallRoster::new(device(10));
      let ended = CallEngineEvent::OwnVideoEnded {
        kind: VideoTrackKind::Camera,
        end: OwnVideoEnd::WhileSending,
      };
      assert!(roster.apply(&mut view, ended));
      let active = view.maybe_active.as_ref().unwrap();
      assert!(!active.is_camera_on);
      assert!(active.is_sharing_screen, "the share goes on");
    }

    #[test]
    fn an_own_share_that_ended_by_itself_shows_off_with_its_sound() {
      let mut view = sharing_view();
      if let Some(active) = view.maybe_active.as_mut() {
        active.is_camera_on = true;
      }
      let mut roster = CallRoster::new(device(10));
      let ended = CallEngineEvent::OwnVideoEnded {
        kind: VideoTrackKind::Screen,
        end: OwnVideoEnd::BeforeFirstPicture,
      };
      assert!(roster.apply(&mut view, ended));
      let active = view.maybe_active.as_ref().unwrap();
      assert!(!active.is_sharing_screen);
      assert_eq!(active.screen_sound, ScreenShareSound::Off);
      assert!(active.is_camera_on, "the camera goes on");
    }

    /// One screen share per call: a share another device's replaced shows off and names who took
    /// over, until this device shares again.
    #[test]
    fn an_own_share_taken_over_says_by_whom_until_sharing_again() {
      let mut view = sharing_view();
      let mut roster = CallRoster::new(device(10));
      let taken_over = CallEngineEvent::OwnVideoEnded {
        kind: VideoTrackKind::Screen,
        end: OwnVideoEnd::TakenOver {
          by_user_id: user(3),
          by_device_id: device(30),
        },
      };
      assert!(roster.apply(&mut view, taken_over));
      let active = view.maybe_active.as_ref().unwrap();
      assert!(!active.is_sharing_screen);
      assert_eq!(active.screen_sound, ScreenShareSound::Off);
      assert_eq!(active.maybe_screen_share_taken_over_by, Some(user(3)));
      roster.apply(&mut view, own_screen(12));
      let active = view.maybe_active.as_ref().unwrap();
      assert_eq!(active.maybe_screen_share_taken_over_by, None);
    }

    #[test]
    fn reconnecting_shows_for_this_device_and_for_people_whose_devices_are_all_away() {
      let mut view = active_view();
      let mut roster = CallRoster::default();
      let joined = CallEngineEvent::Joined {
        call_id: call(),
        participants: vec![participant(2, 20), participant(2, 21), participant(3, 30)],
      };
      roster.apply(&mut view, joined);
      let reconnecting = |view: &mut CallView, roster: &mut CallRoster, device_id: i64| {
        roster.apply(view, CallEngineEvent::ParticipantReconnecting(device(device_id)));
        view.maybe_active.as_ref().unwrap().reconnecting.clone()
      };
      assert_eq!(reconnecting(&mut view, &mut roster, 30), vec![user(3)]);
      // One of two devices away: the person is still there.
      assert_eq!(reconnecting(&mut view, &mut roster, 20), vec![user(3)]);
      roster.apply(&mut view, CallEngineEvent::ParticipantReconnected(device(30)));
      assert!(view.maybe_active.as_ref().unwrap().reconnecting.is_empty());

      assert!(roster.apply(&mut view, CallEngineEvent::Reconnecting));
      assert!(view.maybe_active.as_ref().unwrap().is_reconnecting);
      roster.apply(&mut view, CallEngineEvent::Reconnected);
      assert!(!view.maybe_active.as_ref().unwrap().is_reconnecting);
    }

    #[test]
    fn audio_frames_do_not_wake_the_ui() {
      let mut view = active_view();
      let event = CallEngineEvent::UplinkEstimate {
        bps: 1,
        loss_percent: 0,
      };
      assert!(!CallRoster::default().apply(&mut view, event));
    }

    #[test]
    fn events_after_leaving_are_ignored() {
      let mut view = active_view();
      view.end_active();
      let event = CallEngineEvent::ParticipantJoined(participant(2, 20));
      assert!(!CallRoster::default().apply(&mut view, event));
      assert!(view.maybe_active.is_none());
    }
  }

  /// #1805: another device's stalled capture names its person until its frames say otherwise,
  /// or the device leaves.
  /// #2500: the end tones follow the ringback's switch and volume.
  #[test]
  fn a_declined_or_busy_ring_leaves_with_its_tone_at_the_ringback_volume() {
    let tone = RingbackTone {
      is_on: true,
      volume_percent: 60,
    };
    assert_eq!(
      farewell_for(Some(CallEndReason::Declined), tone),
      Farewell::RingEnd {
        tone: RingEndTone::Declined,
        volume_percent: 60
      }
    );
    assert_eq!(
      farewell_for(Some(CallEndReason::Busy), tone),
      Farewell::RingEnd {
        tone: RingEndTone::Busy,
        volume_percent: 60
      }
    );
    for other in [
      Some(CallEndReason::NoAnswer),
      Some(CallEndReason::OtherSideLeft),
      None,
    ] {
      assert_eq!(farewell_for(other, tone), Farewell::HangUp, "{other:?}");
    }
    let off = RingbackTone { is_on: false, ..tone };
    assert_eq!(farewell_for(Some(CallEndReason::Busy), off), Farewell::HangUp);
  }

  #[test]
  fn whose_video_isnt_updating_shows_until_it_is_again() {
    let mut view = active_view();
    let mut roster = CallRoster::new(device(1));
    roster.apply(&mut view, CallEngineEvent::ParticipantJoined(participant(4, 3)));
    let stalled = |is_stalled| CallEngineEvent::RemoteCaptureStalled {
      device: device(3),
      kind: VideoTrackKind::Screen,
      is_stalled,
    };
    let stalled_videos = |view: &CallView| view.maybe_active.as_ref().unwrap().stalled_videos.clone();
    assert!(roster.apply(&mut view, stalled(true)));
    assert_eq!(stalled_videos(&view), [user(4)]);
    assert!(!roster.apply(&mut view, stalled(true)));
    assert!(roster.apply(&mut view, stalled(false)));
    assert!(stalled_videos(&view).is_empty());
    roster.apply(&mut view, stalled(true));
    roster.apply(&mut view, CallEngineEvent::ParticipantLeft(device(3)));
    assert!(stalled_videos(&view).is_empty());
  }

  #[test]
  fn a_failing_audio_device_shows_until_it_works_again() {
    let mut view = active_view();
    let mut roster = CallRoster::new(device(1));
    let failed = |view: &CallView| view.maybe_active.as_ref().unwrap().failed_audio_devices.clone();
    let microphone = AudioDirection::Microphone;
    assert!(roster.apply(&mut view, CallEngineEvent::AudioDeviceFailed(microphone)));
    assert!(!roster.apply(&mut view, CallEngineEvent::AudioDeviceFailed(microphone)));
    assert!(roster.apply(
      &mut view,
      CallEngineEvent::AudioDeviceFailed(AudioDirection::Speakers)
    ));
    assert_eq!(
      failed(&view),
      [CallAudioDevice::Microphone, CallAudioDevice::Speakers]
    );
    assert!(roster.apply(&mut view, CallEngineEvent::AudioDeviceRestored(microphone)));
    assert!(!roster.apply(&mut view, CallEngineEvent::AudioDeviceRestored(microphone)));
    assert_eq!(failed(&view), [CallAudioDevice::Speakers]);
  }

  fn active_view() -> CallView {
    let mut view = CallView::default();
    view.start_active(request(), BackgroundEffect::None, 0);
    view
  }

  /// An active call in which this device shares its screen with sound.
  fn sharing_view() -> CallView {
    let mut view = active_view();
    if let Some(active) = view.maybe_active.as_mut() {
      active.is_sharing_screen = true;
      active.screen_sound = ScreenShareSound::Shared;
    }
    view
  }

  /// This device's (device 10's) screen track, published on `stream`.
  fn own_screen(stream: u32) -> CallEngineEvent {
    CallEngineEvent::VideoPublished(VideoTrack {
      stream_id: MediaStreamId(stream),
      device_id: device(10),
      kind: VideoTrackKind::Screen,
      codec: VideoCodec::H264,
      layers: Vec::new(),
      maybe_publication_id: None,
    })
  }

  fn request() -> CallRequest {
    CallRequest {
      conversation: conversation(5),
      kind: CallKind::Group,
    }
  }

  fn participant(user_id: i64, device_id: i64) -> CallParticipant {
    CallParticipant {
      user_id: user(user_id),
      device_id: device(device_id),
      audio_stream_id: MediaStreamId(1),
    }
  }

  fn call() -> CallId {
    CallId::from_snowflake(Snowflake::new(99).unwrap())
  }

  fn conversation(raw: i64) -> ConversationId {
    ConversationId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  fn user(raw: i64) -> UserId {
    UserId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  fn device(raw: i64) -> DeviceId {
    DeviceId::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
