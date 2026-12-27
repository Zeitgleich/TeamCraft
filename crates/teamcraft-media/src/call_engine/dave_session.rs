//! The call's DAVE group (e2ee.md §8): the external sender and this device's key package, commits and
//! transitions, whose keys are verified, and resuming the group after a lost connection.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use teamcraft_proto::{
  Base64Bytes, CallClientMessage, CallEvent, DaveKeyBinding, DaveTransitionId, DeviceId,
};
use tracing::{debug, info, warn};
use web_time::Instant;

use super::{
  CallEngine, CallEngineError, CallEngineEvent, DAVE_TRANSITION_TIMEOUT, DEPARTED_MEMBER_REMOVAL_TIMEOUT,
  DaveResume, DaveResumeFailure, DepartureGrace, ENCRYPTION_SETUP_TIMEOUT, JoinStep, PendingTransition,
  UnsignedKeyPackage,
};
use crate::call_auth::{BindingRole, CallKeyError};
use crate::dave::{DaveCallId, DaveEpoch, DaveMemberLeaf, DaveParticipant, DaveParticipantId};

/// After a key binding that couldn't be signed elsewhere ([`CallEngine::key_binding_signed`]),
/// joining again may be tried once this passed.
const KEY_BINDING_RETRY: Duration = Duration::from_secs(5);

impl CallEngine {
  /// A transition the SFU didn't execute in time is executed here (`DAVE_TRANSITION_TIMEOUT`).
  pub(super) fn execute_overdue_transition(&mut self, now: Instant) {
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
  pub(super) fn enforce_departures(&mut self, now: Instant) {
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

  /// Installs the call's external sender and answers with a key package. Heard again, the SFU
  /// starts the group over (#1555): the session goes, with its keys and the changes held for it,
  /// and a fresh one (with a fresh signature key) answers.
  pub(super) fn on_external_sender(&mut self, package: &[u8]) -> Result<(), CallEngineError> {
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
  pub(super) fn report_encryption_failure(&mut self, retry_after: Duration) {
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
  pub(super) fn check_encryption_setup(&mut self, now: Instant) {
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
  pub(super) fn on_dave_change(&mut self, change: CallEvent) -> Result<(), CallEngineError> {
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

  pub(super) fn apply_dave_change(&mut self, change: CallEvent) -> Result<(), CallEngineError> {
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
  pub(super) fn prepare_transition(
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
  pub(super) fn keep_dave_for_resume(&mut self) {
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
  pub(super) fn drop_held_dave(&mut self) {
    self.resume = DaveResume::None;
    self.keys_before_reconnect.clear();
    self.replace_dave(None);
  }

  /// `joined` after a rejoin wasn't followed by `dave_resumed`: the held group is dropped. The
  /// external sender (the SFU starts over) is answered with a fresh session; anything else from
  /// an SFU that took the resume means it doesn't keep the group, so this connection is dropped
  /// and the device joins again without one.
  pub(super) fn give_up_resume(&mut self, event: &CallEvent) {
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
  pub(super) fn on_dave_resumed(&mut self, epoch: DaveEpoch) -> Result<(), CallEngineError> {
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
  pub(super) fn replace_dave(&mut self, maybe_dave: Option<DaveParticipant>) {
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
}
