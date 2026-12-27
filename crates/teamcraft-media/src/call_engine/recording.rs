//! Recording in a call (e2ee.md §8.3): the own notice and its confirmation by the SFU, the others'
//! recorders, and who consents (#2115).

use std::collections::{HashMap, HashSet};

use teamcraft_crypto::call_recording::ConsentAnswer;
use teamcraft_proto::{Base64Bytes, CallClientMessage, DeviceId, UserId};
use tracing::{info, warn};
use web_time::Instant;

use super::{
  CallEngine, CallEngineEvent, OwnConsentStatus, Phase, RecordingAdmission, RecordingConsentRule,
  wall_clock_ms,
};
use crate::call_recording_notice::{OwnPhase, Recorder};
use crate::dave::DaveParticipantId;

impl CallEngine {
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
  pub(super) fn announce_recording_if_needed(&mut self) {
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
  pub(super) fn update_own_consent(&mut self) {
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
  pub(super) fn report_recorders(&mut self) {
    let recorders = self.recorders();
    if recorders != self.recorders_reported {
      self.recorders_reported = recorders.clone();
      self.event(CallEngineEvent::RecordersChanged(recorders));
    }
  }

  /// The DAVE key a device's recording notices verify with: the key its verified call key
  /// binding names, or, in apps without device keys (development tools), its DAVE leaf key.
  pub(super) fn recording_key(&self, device_id: DeviceId) -> Option<Vec<u8>> {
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
  pub(super) fn recheck_recording_notices(&mut self) {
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
  pub(super) fn follow_recording_confirmation(&mut self, now: Instant) {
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

  pub(super) fn report_recording_confirmation(&mut self, is_unconfirmed: bool) {
    if self.is_recording_unconfirmed_reported != is_unconfirmed {
      self.is_recording_unconfirmed_reported = is_unconfirmed;
      if is_unconfirmed {
        warn!("the SFU doesn't confirm the recording notice");
      }
      self.event(CallEngineEvent::OwnRecordingUnconfirmed(is_unconfirmed));
    }
  }
}
