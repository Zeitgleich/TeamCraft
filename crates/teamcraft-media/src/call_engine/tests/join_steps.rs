//! The steps of a join into the call's encryption, for the drivers' telemetry (#2419): the
//! founder commits the joiner's proposal, the joiner processes the welcome, both are secured.

use super::*;

#[test]
fn a_join_names_each_step_on_its_way_to_secured_media() {
  let now = Instant::now();
  let authenticators = authenticators(&[1, 2]);
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, Some(&authenticators[&1]), now);
  let mut bob = joined_engine(2, &[1], &gateway, Some(&authenticators[&2]), now);
  let alice_outputs = drain(&mut alice);
  assert_eq!(join_steps(&alice_outputs), [JoinStep::KeyPackageSent]);
  let alice_binding = key_package_in(&alice_outputs).1;
  let bob_outputs = drain(&mut bob);
  assert_eq!(join_steps(&bob_outputs), [JoinStep::KeyPackageSent]);
  let (key_package, bob_binding) = key_package_in(&bob_outputs);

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
  let alice_outputs = drain(&mut alice);
  assert_eq!(join_steps(&alice_outputs), [JoinStep::CommitSent]);
  let (commit, welcome) = alice_outputs
    .into_iter()
    .find_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::DaveCommit {
        commit,
        maybe_welcome,
        ..
      }) => Some((commit, maybe_welcome.unwrap())),
      _ => None,
    })
    .unwrap();
  let welcome = CallEvent::DaveWelcome {
    welcome,
    key_bindings: vec![binding(1, alice_binding.unwrap())],
    maybe_transition_id: None,
  };
  bob.handle_signal(event(3, welcome), now).unwrap();
  let bob_outputs = drain(&mut bob);
  assert_eq!(join_steps(&bob_outputs), [JoinStep::WelcomeProcessed]);
  assert!(bob_outputs.iter().any(is_secured_event), "secured by the welcome");
  assert!(bob.is_secured_since_joined);

  alice
    .handle_signal(
      event(
        5,
        CallEvent::DaveAnnounceCommit {
          epoch: 0,
          commit,
          maybe_transition_id: None,
        },
      ),
      now,
    )
    .unwrap();
  let alice_outputs = drain(&mut alice);
  assert!(alice_outputs.iter().any(is_secured_event));
  assert!(join_steps(&alice_outputs).is_empty());
}

fn join_steps(outputs: &[EngineOutput]) -> Vec<JoinStep> {
  outputs
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::JoinStep(step)) => Some(*step),
      _ => None,
    })
    .collect()
}

fn key_package_in(outputs: &[EngineOutput]) -> (Vec<u8>, Option<Vec<u8>>) {
  outputs
    .iter()
    .find_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::DaveKeyPackage {
        key_package,
        maybe_key_binding,
      }) => Some((
        key_package.as_slice().to_vec(),
        maybe_key_binding
          .as_ref()
          .map(|binding| binding.as_slice().to_vec()),
      )),
      _ => None,
    })
    .unwrap()
}

fn is_secured_event(output: &EngineOutput) -> bool {
  matches!(output, EngineOutput::Event(CallEngineEvent::Secured { .. }))
}
