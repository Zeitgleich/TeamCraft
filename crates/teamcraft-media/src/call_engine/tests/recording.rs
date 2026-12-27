//! Recording notices (e2ee.md §8.3, #216): signed with the DAVE key, verified by the others,
//! said again whenever the key or the connection changes, and confirmed by the SFU. Only the
//! native apps record.

use super::*;
use crate::call_auth::{crypto_call_id, crypto_device_id};
use teamcraft_crypto::call_recording::{ConsentAnswer, RecordingState, SignedRecordingNotice};

#[test]
fn a_secured_peer_sees_a_verified_recording_until_its_signed_stop() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  alice.set_recording(Some(RecordingConsentRule::TellOnly));
  let start = sent_notices(&mut alice).pop().unwrap();
  bob.handle_signal(event(4, notice_from(1, &start)), now).unwrap();
  assert_eq!(recorders_of(&mut bob), Some(vec![(device(1), true, false)]));
  alice.set_recording(None);
  let stop = sent_notices(&mut alice).pop().unwrap();
  assert_eq!(state_of(&stop), RecordingState::Stopped);
  bob.handle_signal(event(5, notice_from(1, &stop)), now).unwrap();
  assert_eq!(recorders_of(&mut bob), Some(Vec::new()));
}

/// A hostile SFU says the recorder left, to Bob alone: the recording stays on Bob's screen,
/// marked, because the recorder is still in the DAVE group.
#[test]
fn the_sfus_word_that_the_recorder_left_doesnt_hide_the_recording() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  alice.set_recording(Some(RecordingConsentRule::TellOnly));
  let start = sent_notices(&mut alice).pop().unwrap();
  bob.handle_signal(event(4, notice_from(1, &start)), now).unwrap();
  drain(&mut bob);
  bob
    .handle_signal(event(5, CallEvent::ParticipantLeft { device_id: device(1) }), now)
    .unwrap();
  assert_eq!(recorders_of(&mut bob), Some(vec![(device(1), true, true)]));
  // Its signed stop still ends it, although the engine dropped its key with the leave.
  alice.set_recording(None);
  let stop = sent_notices(&mut alice).pop().unwrap();
  bob.handle_signal(event(6, notice_from(1, &stop)), now).unwrap();
  assert_eq!(recorders_of(&mut bob), Some(Vec::new()));
}

/// A late joiner gets the notice right after `joined`, before it has the recorder's key: it
/// shows at once, and verifies when the welcome's bindings are checked.
#[test]
fn a_late_joiner_sees_the_recording_at_once_and_verifies_it_with_the_welcome() {
  let now = Instant::now();
  let authenticators = authenticators(&[1, 2]);
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, Some(&authenticators[&1]), now);
  let mut bob = joined_engine(2, &[1], &gateway, Some(&authenticators[&2]), now);
  let (_, alice_binding) = key_package_of(&mut alice);
  let (key_package, bob_binding) = key_package_of(&mut bob);
  alice.set_recording(Some(RecordingConsentRule::TellOnly));
  let start = sent_notices(&mut alice).pop().unwrap();
  bob.handle_signal(event(3, notice_from(1, &start)), now).unwrap();
  assert_eq!(recorders_of(&mut bob), Some(vec![(device(1), false, false)]));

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
  let proposals = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(0),
      &[(DaveParticipantId(2), &key_package)],
      &[],
    )
    .unwrap();
  alice
    .handle_signal(
      event(
        4,
        dave_proposals(0, proposals, &[1, 2], vec![binding(2, bob_binding.unwrap())]),
      ),
      now,
    )
    .unwrap();
  let (_, welcome) = take_commit(&mut alice);
  let welcome = CallEvent::DaveWelcome {
    welcome,
    key_bindings: vec![binding(1, alice_binding.unwrap())],
    maybe_transition_id: None,
  };
  bob.handle_signal(event(4, welcome), now).unwrap();
  assert_eq!(
    recorders_of(&mut bob),
    Some(vec![(device(1), true, false)]),
    "verified once the binding is"
  );
}

#[test]
fn a_rejoin_says_the_recording_again_and_a_stop_from_while_away() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.set_recording(Some(RecordingConsentRule::TellOnly));
  assert_eq!(sent_notices(&mut alice).len(), 1);

  alice.connection_lost(now);
  alice.set_recording(None);
  assert!(sent_notices(&mut alice).is_empty(), "nothing is sent while away");
  alice.rejoin("fresh".into(), now);
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  let sent = sent_notices(&mut alice);
  assert_eq!(sent.len(), 1, "the stop goes out with the rejoin");
  assert_eq!(state_of(&sent[0]), RecordingState::Stopped);
}

#[test]
fn a_rejoin_or_a_new_dave_session_signs_the_recording_again() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.set_recording(Some(RecordingConsentRule::TellOnly));
  let first = sent_notices(&mut alice).pop().unwrap();

  // An SFU that lost the slot (a restart): a fresh join, DAVE starts over.
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  let again = sent_notices(&mut alice).pop().unwrap();
  assert_eq!(state_of(&again), RecordingState::Recording);
  assert!(sequence_of(&again) > sequence_of(&first));

  // The SFU starts the DAVE group over (#1555): a new key, so a newly signed notice.
  let gateway = DaveExternalSender::new().unwrap();
  for seq in 2..=3 {
    let package = Base64Bytes::new(gateway.package().unwrap());
    alice
      .handle_signal(event(seq, CallEvent::DaveExternalSender { package }), now)
      .unwrap();
  }
  let renewed = sent_notices(&mut alice)
    .pop()
    .expect("signed with the new session's key");
  assert_eq!(state_of(&renewed), RecordingState::Recording);
  assert!(sequence_of(&renewed) > sequence_of(&again));
}

#[test]
fn an_unconfirmed_notice_is_sent_again_and_then_warned_about() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.set_recording(Some(RecordingConsentRule::TellOnly));
  let start = sent_notices(&mut alice).pop().unwrap();
  alice.on_timer(now + Duration::from_secs(3));
  assert_eq!(sent_notices(&mut alice), vec![start.clone()], "sent again");
  alice.on_timer(now + Duration::from_secs(7));
  assert!(drain(&mut alice).iter().any(|output| matches!(
    output,
    EngineOutput::Event(CallEngineEvent::OwnRecordingUnconfirmed(true))
  )));
  alice
    .handle_signal(
      event(
        6,
        CallEvent::RecordingNoticeKept {
          notice: Base64Bytes::new(start),
        },
      ),
      now + Duration::from_secs(8),
    )
    .unwrap();
  assert!(drain(&mut alice).iter().any(|output| matches!(
    output,
    EngineOutput::Event(CallEngineEvent::OwnRecordingUnconfirmed(false))
  )));
  alice.on_timer(now + Duration::from_secs(20));
  assert!(sent_notices(&mut alice).is_empty(), "confirmed: no more resends");
}

/// #2115: a recording that asks records nobody until a verified "allow" for its take came,
/// then only who allowed it; a withdrawal or a consent the recorder forged changes that.
#[test]
fn a_recording_that_asks_admits_only_who_allowed_it() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  alice.set_recording(Some(RecordingConsentRule::AskEverybody));
  let (notices, _) = sent_signals(&mut alice);
  let ask = notices.last().unwrap().clone();
  assert_eq!(state_of(&ask), RecordingState::Requesting);
  assert_eq!(
    alice.recording_admission(),
    RecordingAdmission::Nobody,
    "nothing while it asks"
  );

  bob.handle_signal(event(4, notice_from(1, &ask)), now).unwrap();
  let recorder = last_recorders(&mut bob).pop().unwrap();
  assert!(recorder.is_requesting && recorder.asks_consent && recorder.maybe_own_answer.is_none());
  bob.answer_recordings_of(recorder.maybe_user_id.unwrap(), true);
  let (_, consents) = sent_signals(&mut bob);
  let allow = consents.last().unwrap().clone();

  alice
    .handle_signal(event(6, consent_from(2, &allow)), now)
    .unwrap();
  let (notices, _) = sent_signals(&mut alice);
  assert_eq!(
    notices.last().map(|notice| state_of(notice)),
    Some(RecordingState::Recording),
    "everybody answered: it records"
  );
  assert_eq!(
    alice.recording_admission(),
    RecordingAdmission::Only(&[device(2)])
  );

  bob.answer_recordings_of(recorder.maybe_user_id.unwrap(), false);
  let (_, consents) = sent_signals(&mut bob);
  alice
    .handle_signal(event(7, consent_from(2, consents.last().unwrap())), now)
    .unwrap();
  assert_eq!(
    alice.recording_admission(),
    RecordingAdmission::Only(&[]),
    "withdrawn"
  );
  // The old "allow" replayed by the server changes nothing.
  alice
    .handle_signal(event(8, consent_from(2, &allow)), now)
    .unwrap();
  assert_eq!(alice.recording_admission(), RecordingAdmission::Only(&[]));
}

#[test]
fn a_consent_the_recorder_signs_for_somebody_else_admits_nobody() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.set_recording(Some(RecordingConsentRule::AskEverybody));
  drain(&mut alice);
  alice.start_recording_now();
  assert_eq!(alice.recording_admission(), RecordingAdmission::Only(&[]));
  let take = alice.own_recording.take().unwrap();
  let call_id = alice.call_id().unwrap();
  let forged = alice
    .maybe_dave
    .as_ref()
    .unwrap()
    .notice_signer()
    .sign_consent(
      crypto_call_id(call_id),
      crypto_device_id(device(2)),
      crypto_device_id(device(1)),
      take,
      1,
      ConsentAnswer::Allow,
    )
    .unwrap()
    .to_bytes()
    .unwrap();
  alice
    .handle_signal(event(6, consent_from(2, &forged)), now)
    .unwrap();
  assert_eq!(alice.recording_admission(), RecordingAdmission::Only(&[]));
}

#[test]
fn a_recording_that_only_tells_takes_everybody() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.set_recording(Some(RecordingConsentRule::TellOnly));
  assert_eq!(alice.recording_admission(), RecordingAdmission::Everybody);
  alice.set_recording(None);
  assert_eq!(alice.recording_admission(), RecordingAdmission::Nobody);
}

/// The recording notices and consents the engine sent.
fn sent_signals(engine: &mut CallEngine) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
  let (mut notices, mut consents) = (Vec::new(), Vec::new());
  for output in drain(engine) {
    match output {
      EngineOutput::Signal(CallClientMessage::SetRecording { notice }) => notices.push(notice.into_vec()),
      EngineOutput::Signal(CallClientMessage::SetRecordingConsent { consent }) => {
        consents.push(consent.into_vec())
      },
      _ => {},
    }
  }
  (notices, consents)
}

fn last_recorders(engine: &mut CallEngine) -> Vec<Recorder> {
  drain(engine)
    .into_iter()
    .rev()
    .find_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::RecordersChanged(recorders)) => Some(recorders),
      _ => None,
    })
    .unwrap_or_default()
}

fn consent_from(id: i64, consent: &[u8]) -> CallEvent {
  CallEvent::RecordingConsent {
    device_id: device(id),
    consent: Base64Bytes::new(consent.to_vec()),
  }
}

fn sent_notices(engine: &mut CallEngine) -> Vec<Vec<u8>> {
  drain(engine)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::SetRecording { notice }) => Some(notice.into_vec()),
      _ => None,
    })
    .collect()
}

/// The last recorders the engine reported: (device, verified, left).
fn recorders_of(engine: &mut CallEngine) -> Option<Vec<(DeviceId, bool, bool)>> {
  drain(engine).into_iter().rev().find_map(|output| match output {
    EngineOutput::Event(CallEngineEvent::RecordersChanged(recorders)) => Some(
      recorders
        .iter()
        .map(|recorder| (recorder.device_id, recorder.is_verified, recorder.has_left))
        .collect(),
    ),
    _ => None,
  })
}

fn notice_from(id: i64, notice: &[u8]) -> CallEvent {
  CallEvent::RecordingNotice {
    device_id: device(id),
    notice: Base64Bytes::new(notice.to_vec()),
  }
}

fn state_of(notice: &[u8]) -> RecordingState {
  SignedRecordingNotice::from_bytes(notice)
    .unwrap()
    .unverified()
    .state()
}

fn sequence_of(notice: &[u8]) -> u64 {
  SignedRecordingNotice::from_bytes(notice)
    .unwrap()
    .unverified()
    .sequence()
}
