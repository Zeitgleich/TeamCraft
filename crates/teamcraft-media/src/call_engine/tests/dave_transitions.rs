use super::*;

const TRANSITION: DaveTransitionId = DaveTransitionId(std::num::NonZeroU16::new(3).unwrap());

/// With a transition id, both say they're ready and switch only on the SFU's execution
/// (#1541); media flows from then on.
#[test]
fn keys_switch_when_the_sfu_executes() {
  let now = Instant::now();
  let (mut alice, mut bob) = paired(now, Some(TRANSITION));
  for engine in [&mut alice, &mut bob] {
    let outputs = drain(engine);
    assert!(
      outputs.contains(&EngineOutput::Signal(CallClientMessage::DaveTransitionReady {
        transition_id: TRANSITION
      }))
    );
    assert!(
      !outputs
        .iter()
        .any(|output| matches!(output, EngineOutput::Event(CallEngineEvent::Secured { .. })))
    );
    assert!(
      !engine.is_secured(),
      "nothing to encrypt with before the execution"
    );
  }

  let execute = CallEvent::DaveExecuteTransition {
    transition_id: TRANSITION,
  };
  alice.handle_signal(event(6, execute.clone()), now).unwrap();
  bob.handle_signal(event(4, execute), now).unwrap();

  for engine in [&mut alice, &mut bob] {
    assert!(engine.is_secured());
    assert!(
      drain(engine)
        .iter()
        .any(|output| matches!(output, EngineOutput::Event(CallEngineEvent::Secured { .. })))
    );
  }
  assert_eq!(alice.privacy_code(), bob.privacy_code());
  assert_audio_flows(&mut alice, &mut bob, now);
  assert_eq!(alice.encryption_stats(), DaveFrameStats::default());
}

/// A transition prepared while another waits doesn't start the timeout afresh: an SFU that
/// withholds executions and keeps forcing commits can't hold the device on the old key.
#[test]
fn a_newer_transition_keeps_the_earlier_deadline() {
  let now = Instant::now();
  let (mut alice, _bob) = paired(now, Some(TRANSITION));
  alice.on_timer(now);
  let newer = DaveTransitionId(std::num::NonZeroU16::new(4).unwrap());
  alice.prepare_transition(Some(newer)).unwrap();
  alice.on_timer(now + DAVE_TRANSITION_TIMEOUT - Duration::from_millis(1));
  assert!(!alice.is_secured());
  alice.on_timer(now + DAVE_TRANSITION_TIMEOUT);
  assert!(alice.is_secured(), "executed on the first transition's deadline");
  assert!(alice.maybe_pending_transition.is_none());
}

/// An execution that never comes (a lost message, a member that never gets ready) doesn't
/// keep the call on the old keys: the engine executes on its own after the timeout.
#[test]
fn an_overdue_transition_is_executed_without_the_sfu() {
  let now = Instant::now();
  let (mut alice, mut bob) = paired(now, Some(TRANSITION));
  for engine in [&mut alice, &mut bob] {
    engine.on_timer(now);
    engine.on_timer(now + DAVE_TRANSITION_TIMEOUT - Duration::from_millis(1));
    assert!(!engine.is_secured());
    engine.on_timer(now + DAVE_TRANSITION_TIMEOUT);
    assert!(engine.is_secured());
  }
  drain(&mut alice);
  drain(&mut bob);
  assert_audio_flows(&mut alice, &mut bob, now);

  // A late execution changes nothing.
  alice
    .handle_signal(
      event(
        6,
        CallEvent::DaveExecuteTransition {
          transition_id: TRANSITION,
        },
      ),
      now,
    )
    .unwrap();
  assert!(drain(&mut alice).is_empty());
}

/// A short loss: the device keeps its group, asks to carry on in it, and the SFU says so.
/// Media flows again with the keys it had; nobody re-keyed (e2ee.md §8, #1762).
#[test]
fn a_rejoin_the_sfu_resumes_keeps_the_group_and_its_keys() {
  let now = Instant::now();
  let (mut alice, mut bob) = secured_pair(now);
  let epoch = alice
    .maybe_dave
    .as_ref()
    .and_then(DaveParticipant::maybe_epoch)
    .unwrap();
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  let asked = drain(&mut alice).into_iter().find_map(|output| match output {
    EngineOutput::Signal(CallClientMessage::Join {
      maybe_dave_resume_epoch,
      ..
    }) => Some(maybe_dave_resume_epoch),
    _ => None,
  });
  assert_eq!(asked, Some(Some(epoch.0)));
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  alice
    .handle_signal(event(2, CallEvent::DaveResumed { epoch: epoch.0 }), now)
    .unwrap();
  assert!(alice.is_secured());
  drain(&mut alice);
  assert_audio_flows(&mut alice, &mut bob, now);
  assert_audio_flows(&mut bob, &mut alice, now);
}

/// The SFU doesn't resume it (the group moved on): the external sender starts it over with a
/// fresh key package, as before resumes.
#[test]
fn a_rejoin_the_sfu_doesnt_resume_starts_over() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  let package = Base64Bytes::new(DaveExternalSender::new().unwrap().package().unwrap());
  alice
    .handle_signal(event(2, CallEvent::DaveExternalSender { package }), now)
    .unwrap();
  let (key_package, maybe_binding) = key_package_of(&mut alice);
  assert!(!key_package.is_empty() && maybe_binding.is_some());
  assert!(!alice.is_secured());
}

/// A resume for a group the device doesn't hold is the SFU's mistake, not a key to trust.
#[test]
fn a_resume_of_another_epoch_is_refused() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  let epoch = alice
    .maybe_dave
    .as_ref()
    .and_then(DaveParticipant::maybe_epoch)
    .unwrap();
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  let result = alice.handle_signal(event(2, CallEvent::DaveResumed { epoch: epoch.0 + 1 }), now);
  assert!(matches!(result, Err(CallEngineError::Protocol(_))));
}

/// Between `joined` and the SFU's word on the held group nothing is encrypted with it and the
/// call isn't secured; an SFU that says something else instead didn't resume it.
#[test]
fn a_held_group_carries_no_media_until_resumed() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  drain(&mut alice);
  assert!(!alice.is_secured());
  alice.send_audio(&frame(), now);
  assert!(datagrams_of(&mut alice).is_empty());

  let muted = CallEvent::ParticipantMuted {
    device_id: device(2),
    is_muted: true,
  };
  alice.handle_signal(event(2, muted), now).unwrap();
  assert_eq!(alice.take_join_refusal(), Some(Duration::ZERO));
  assert!(alice.maybe_dave.is_none() && !alice.is_compromised);
  alice.send_audio(&frame(), now);
  assert!(datagrams_of(&mut alice).is_empty());
}

mod hostile_resume {
  use super::*;

  /// The SFU resumes a group with a device the signed roster doesn't have (removed from the
  /// conversation while this device was away): the device joins afresh instead.
  #[test]
  fn a_member_off_the_roster_starts_over() {
    let now = Instant::now();
    let (mut alice, _bob) = secured_pair(now);
    let epoch = held_epoch(&alice);
    alice.set_trusted_roster([device(1)]);
    alice.connection_lost(now);
    alice.rejoin("fresh".into(), now);
    alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
    alice
      .handle_signal(event(2, CallEvent::DaveResumed { epoch: epoch.0 }), now)
      .unwrap();
    assert_starts_over(&mut alice);
  }

  /// The rejoin's participant list says Bob left while Alice was away, yet the SFU resumes a
  /// group with his leaf: his key is retired, and Alice joins afresh.
  #[test]
  fn a_member_that_left_meanwhile_starts_over() {
    assert_left_meanwhile_starts_over(Some([device(1), device(2)]));
  }

  /// The same without a trusted roster (a call before the roster arrived): starting over, not
  /// a compromised call.
  #[test]
  fn a_member_that_left_meanwhile_starts_over_without_a_roster() {
    assert_left_meanwhile_starts_over(None);
  }

  fn assert_left_meanwhile_starts_over(maybe_roster: Option<[DeviceId; 2]>) {
    let now = Instant::now();
    let (mut alice, _bob) = secured_pair(now);
    let epoch = held_epoch(&alice);
    match maybe_roster {
      Some(roster) => alice.set_trusted_roster(roster),
      None => alice.maybe_trusted_roster = None,
    }
    alice.connection_lost(now);
    alice.rejoin("fresh".into(), now);
    alice.handle_signal(event(1, joined(1, &[])), now).unwrap();
    alice
      .handle_signal(event(2, CallEvent::DaveResumed { epoch: epoch.0 }), now)
      .unwrap();
    assert_starts_over(&mut alice);
  }

  /// Away longer than the client allows: the rejoin doesn't ask to carry on in the group,
  /// whatever grace the SFU would give.
  #[test]
  fn a_rejoin_after_the_client_limit_asks_for_no_resume() {
    let now = Instant::now();
    let (mut alice, _bob) = secured_pair(now);
    alice.connection_lost(now);
    // A failed attempt in between doesn't restart the clock.
    alice.rejoin("first".into(), now + Duration::from_secs(5));
    alice.connection_lost(now + Duration::from_secs(6));
    drain(&mut alice);
    alice.rejoin(
      "fresh".into(),
      now + MAX_DAVE_RESUME_AFTER + Duration::from_secs(1),
    );
    let asked = drain(&mut alice).into_iter().find_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::Join {
        maybe_dave_resume_epoch,
        ..
      }) => Some(maybe_dave_resume_epoch),
      _ => None,
    });
    assert_eq!(asked, Some(None));
    assert!(alice.maybe_dave.is_none());
  }

  fn assert_starts_over(alice: &mut CallEngine) {
    assert_eq!(alice.take_join_refusal(), Some(Duration::ZERO));
    assert!(!alice.is_secured() && !alice.is_compromised);
    assert!(alice.maybe_dave.is_none());
    alice.send_audio(&frame(), Instant::now());
    assert!(datagrams_of(alice).is_empty());
  }
}

fn held_epoch(engine: &CallEngine) -> DaveEpoch {
  engine
    .maybe_dave
    .as_ref()
    .and_then(DaveParticipant::maybe_epoch)
    .unwrap()
}

fn datagrams_of(engine: &mut CallEngine) -> Vec<Vec<u8>> {
  drain(engine)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Datagram(bytes) => Some(bytes),
      _ => None,
    })
    .collect()
}

fn assert_audio_flows(sender: &mut CallEngine, receiver: &mut CallEngine, now: Instant) {
  sender.send_audio(&frame(), now);
  let datagrams: Vec<Vec<u8>> = drain(sender)
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::Datagram(bytes) => Some(bytes),
      _ => None,
    })
    .collect();
  assert_eq!(datagrams.len(), 1);
  receiver.handle_datagram(&datagrams[0], now);
  assert!(
    drain(receiver)
      .iter()
      .any(|output| matches!(output, EngineOutput::Event(CallEngineEvent::AudioFrame { .. })))
  );
}
