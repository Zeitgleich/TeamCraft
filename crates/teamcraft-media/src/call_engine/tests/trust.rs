use super::*;

#[test]
fn proposals_outside_the_trusted_roster_are_rejected() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, None, now);
  alice.set_trusted_roster([device(2)]);
  let mut mallory = joined_engine(3, &[], &gateway, None, now);
  let (key_package, _) = key_package_of(&mut mallory);
  let proposals = propose(&gateway, 3, &key_package);
  let result = alice.handle_signal(event(3, dave_proposals(0, proposals, &[1, 3], Vec::new())), now);
  assert!(matches!(result, Err(CallEngineError::Dave(_))));
}

#[test]
fn a_device_added_during_the_call_waits_for_the_refreshed_roster() {
  let now = Instant::now();
  let authenticators = authenticators(&[1, 2, 3]);
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, Some(&authenticators[&1]), now);
  alice.set_trusted_roster([device(2)]);
  alice.enable_roster_refresh();
  let mut notetaker = joined_engine(3, &[1], &gateway, Some(&authenticators[&3]), now);
  let (key_package, notetaker_binding) = key_package_of(&mut notetaker);
  let proposals = propose(&gateway, 3, &key_package);
  let bindings = vec![binding(3, notetaker_binding.unwrap())];
  alice
    .handle_signal(event(3, dave_proposals(0, proposals, &[1, 3], bindings)), now)
    .unwrap();
  assert!(
    drain(&mut alice)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Signal(CallClientMessage::DaveCommit { .. }))),
    "held until the roster knows device 3"
  );
  assert!(alice.take_roster_request());
  assert!(!alice.take_roster_request(), "asked once per wait");
  alice.set_trusted_roster([device(2), device(3)]);
  alice.resume_after_roster().unwrap();
  take_commit(&mut alice);
  assert!(!alice.take_roster_request());
}

#[test]
fn a_device_still_unknown_after_the_refresh_is_rejected() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, None, now);
  alice.set_trusted_roster([device(2)]);
  alice.enable_roster_refresh();
  let mut mallory = joined_engine(3, &[], &gateway, None, now);
  let (key_package, _) = key_package_of(&mut mallory);
  let proposals = propose(&gateway, 3, &key_package);
  let bindings = vec![binding(3, b"not a binding".to_vec())];
  alice
    .handle_signal(event(3, dave_proposals(0, proposals, &[1, 3], bindings)), now)
    .unwrap();
  assert!(alice.take_roster_request());
  // The core knows no such device: the roster stays, and the change fails as it would have.
  assert!(alice.resume_after_roster().is_err());
}

#[test]
fn without_a_refresh_an_unknown_device_fails_at_once() {
  let now = Instant::now();
  let authenticators = authenticators(&[1, 3]);
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, Some(&authenticators[&1]), now);
  alice.set_trusted_roster([device(2)]);
  let mut notetaker = joined_engine(3, &[], &gateway, Some(&authenticators[&3]), now);
  let (key_package, notetaker_binding) = key_package_of(&mut notetaker);
  let proposals = propose(&gateway, 3, &key_package);
  let bindings = vec![binding(3, notetaker_binding.unwrap())];
  let result = alice.handle_signal(event(3, dave_proposals(0, proposals, &[1, 3], bindings)), now);
  assert!(result.is_err());
  assert!(!alice.take_roster_request());
}

#[test]
fn missing_roster_and_authenticator_are_reported() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, None, now);
  let mut bob = joined_engine(2, &[], &gateway, None, now);
  let (key_package, maybe_binding) = key_package_of(&mut bob);
  assert_eq!(maybe_binding, None);
  let proposals = propose(&gateway, 2, &key_package);
  alice
    .handle_signal(event(3, dave_proposals(0, proposals, &[1, 2], Vec::new())), now)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(outputs.contains(&EngineOutput::Event(CallEngineEvent::UntrustedRoster)));
  let commit = outputs
    .into_iter()
    .find_map(|output| match output {
      EngineOutput::Signal(CallClientMessage::DaveCommit { commit, .. }) => Some(commit),
      _ => None,
    })
    .unwrap();
  alice
    .handle_signal(
      event(
        4,
        CallEvent::DaveAnnounceCommit {
          epoch: 0,
          commit,
          maybe_transition_id: None,
        },
      ),
      now,
    )
    .unwrap();
  assert!(drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::UnauthenticatedKeys)));
}

#[test]
fn swapped_dave_key_is_not_committed() {
  let now = Instant::now();
  let authenticators = authenticators(&[1, 2]);
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, Some(&authenticators[&1]), now);
  alice.set_trusted_roster([device(2)]);
  let mut bob = joined_engine(2, &[1], &gateway, Some(&authenticators[&2]), now);
  let (_, bob_binding) = key_package_of(&mut bob);
  // The SFU relays Bob's genuine binding but proposes a key package it made itself for
  // device 2 (its own DAVE key).
  let mut impostor = joined_engine(2, &[1], &gateway, None, now);
  let (impostor_key_package, _) = key_package_of(&mut impostor);
  let proposals = propose(&gateway, 2, &impostor_key_package);
  let bindings = vec![binding(2, bob_binding.unwrap())];
  let result = alice.handle_signal(event(3, dave_proposals(0, proposals, &[1, 2], bindings)), now);
  assert!(matches!(result, Err(CallEngineError::UnverifiedMember(member)) if member == device(2)));
  assert!(
    drain(&mut alice)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Signal(CallClientMessage::DaveCommit { .. }))),
    "no commit for an unverified key"
  );
}

#[test]
fn binding_of_another_device_is_rejected() {
  let now = Instant::now();
  let authenticators = authenticators(&[1, 2, 3]);
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, Some(&authenticators[&1]), now);
  let mut mallory = joined_engine(3, &[], &gateway, Some(&authenticators[&3]), now);
  let (_, mallory_binding) = key_package_of(&mut mallory);
  // Mallory's binding relayed as if it were device 2's.
  let bindings = vec![binding(2, mallory_binding.unwrap())];
  alice
    .handle_signal(event(3, dave_proposals(0, Vec::new(), &[1, 2], bindings)), now)
    .unwrap();
  assert_no_commit(&mut alice);
}

#[test]
fn late_joiner_accepts_a_member_binding_from_hours_ago() {
  let now = Instant::now();
  // Alice signed her binding when she joined, three hours before Bob joins.
  let authenticators = authenticators_with_clocks(&[(1, -3 * 3600), (2, 0)]);
  let (alice, bob) = paired_with(&authenticators, now, None);
  assert!(alice.is_secured() && bob.is_secured());
}

#[test]
fn joiner_whose_clock_is_an_hour_ahead_is_accepted() {
  let now = Instant::now();
  // Bob's PC reads its hardware clock as local time: an hour ahead of everybody else.
  let authenticators = authenticators_with_clocks(&[(1, 0), (2, 3600)]);
  let (alice, bob) = paired_with(&authenticators, now, None);
  assert!(alice.is_secured() && bob.is_secured());
}

#[test]
fn joiner_whose_clock_is_hours_behind_is_accepted() {
  let now = Instant::now();
  let authenticators = authenticators_with_clocks(&[(1, 0), (2, -5 * 3600)]);
  let (alice, bob) = paired_with(&authenticators, now, None);
  assert!(alice.is_secured() && bob.is_secured());
}

#[test]
fn welcome_binding_of_a_non_member_does_not_vouch_for_a_later_addition() {
  let now = Instant::now();
  // Carol signed hours ago and left; the SFU still has her binding and key package.
  let authenticators = authenticators_with_clocks(&[(1, 0), (2, 0), (3, -3 * 3600)]);
  let gateway = DaveExternalSender::new().unwrap();
  let mut carol = joined_engine(3, &[1], &gateway, Some(&authenticators[&3]), now);
  let (carol_package, carol_binding) = key_package_of(&mut carol);
  // It slips her binding into Bob's welcome although she is no member ...
  let (_alice, mut bob) = paired_in(
    &gateway,
    &authenticators,
    now,
    None,
    vec![binding(3, carol_binding.unwrap())],
  );
  bob.set_trusted_roster([device(1), device(3)]);
  drain(&mut bob);
  // ... then proposes her old key package without a binding.
  let proposals = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(1),
      &[(DaveParticipantId(3), &carol_package)],
      &[],
    )
    .unwrap();
  let result = bob.handle_signal(
    event(4, dave_proposals(1, proposals, &[1, 2, 3], Vec::new())),
    now,
  );
  assert!(matches!(result, Err(CallEngineError::UnverifiedMember(member)) if member == device(3)));
  assert!(
    drain(&mut bob)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Signal(CallClientMessage::DaveCommit { .. }))),
    "no commit adds a device whose binding came only with the welcome"
  );
}

#[test]
fn departed_device_is_not_added_again_with_its_old_key() {
  let now = Instant::now();
  let (mut alice, carol_binding, (gateway, _)) = alice_with_carol_added(now);
  alice
    .handle_signal(event(9, CallEvent::ParticipantLeft { device_id: device(3) }), now)
    .unwrap();
  // The SFU replays her old binding.
  let mut carol = joined_engine(3, &[1, 2], &gateway, None, now);
  let (package, _) = key_package_of(&mut carol);
  let proposals = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(2),
      &[(DaveParticipantId(3), &package)],
      &[],
    )
    .unwrap();
  let replayed = vec![binding(3, carol_binding)];
  // Refused by not committing; Alice stays in the call (#1753), and her UI hears who.
  alice
    .handle_signal(event(10, dave_proposals(2, proposals, &[1, 2, 3], replayed)), now)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(outputs.contains(&EngineOutput::Event(CallEngineEvent::MemberRefused(device(3)))));
  assert!(
    outputs
      .iter()
      .all(|output| !matches!(output, EngineOutput::Signal(CallClientMessage::DaveCommit { .. })))
  );
}

/// #2563: Bob and Carol hang up one after the other. The SFU batches Carol's leave into the
/// next commit, so the commit that removes Bob still has Carol, whose key Alice retired when
/// the SFU said she left. Alice stays in the call, secured, and Carol goes with the next commit.
#[test]
fn overlapping_departures_keep_the_call() {
  let now = Instant::now();
  let (mut alice, _, (gateway, _)) = alice_with_carol_added(now);
  bob_and_carol_leave_and_bob_is_removed(&mut alice, &gateway, now);
  assert!(alice.is_secured() && !alice.is_compromised);
  // The next commit takes Carol out; Alice is alone and still secured.
  let without_carol = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(3),
      &[],
      &[DaveLeafIndex(2)],
    )
    .unwrap();
  alice
    .handle_signal(event(13, dave_proposals(3, without_carol, &[1], Vec::new())), now)
    .unwrap();
  let commit = take_removal_commit(&mut alice);
  alice
    .handle_signal(
      event(
        14,
        CallEvent::DaveAnnounceCommit {
          epoch: 3,
          commit,
          maybe_transition_id: None,
        },
      ),
      now,
    )
    .unwrap();
  assert!(alice.is_secured() && !alice.is_compromised);
  assert_eq!(alice.dave().unwrap().member_leaves().len(), 1);
}

/// The grace is one commit (#2563): an SFU that keeps a departed member in the group and goes
/// on committing (here: adding Dave) would hand it every new epoch. The second commit that
/// still has Carol stops media.
#[test]
fn a_departed_member_is_carried_by_one_commit_only() {
  let now = Instant::now();
  let (mut alice, _, (gateway, authenticators)) = alice_with_carol_added_among(&[1, 2, 3, 4], now);
  alice.set_trusted_roster([device(2), device(3), device(4)]);
  bob_and_carol_leave_and_bob_is_removed(&mut alice, &gateway, now);
  assert!(alice.is_secured() && !alice.is_compromised);
  // The SFU proposes Dave, not Carol's removal.
  let mut dave = joined_engine(4, &[1, 3], &gateway, Some(&authenticators[&4]), now);
  let (package, dave_binding) = key_package_of(&mut dave);
  alice
    .handle_signal(
      event(
        13,
        CallEvent::ParticipantJoined {
          participant: participant(4),
        },
      ),
      now,
    )
    .unwrap();
  let proposals = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(3),
      &[(DaveParticipantId(4), &package)],
      &[],
    )
    .unwrap();
  let bindings = vec![binding(4, dave_binding.unwrap())];
  alice
    .handle_signal(event(14, dave_proposals(3, proposals, &[1, 3, 4], bindings)), now)
    .unwrap();
  let (commit, _) = take_commit(&mut alice);
  let result = alice.handle_signal(
    event(
      15,
      CallEvent::DaveAnnounceCommit {
        epoch: 3,
        commit,
        maybe_transition_id: None,
      },
    ),
    now,
  );
  assert!(matches!(result, Err(CallEngineError::UnverifiedMember(member)) if member == device(3)));
  assert!(alice.is_compromised);
}

/// A departed member a commit carried must be out of the group by the deadline (#2563): an SFU
/// that never removes it leaves it holding the new epoch, so media stops.
#[test]
fn a_carried_departed_member_still_there_at_the_deadline_stops_media() {
  let now = Instant::now();
  let (mut alice, _, (gateway, _)) = alice_with_carol_added(now);
  bob_and_carol_leave_and_bob_is_removed(&mut alice, &gateway, now);
  drain(&mut alice);
  alice.on_timer(now + DEPARTED_MEMBER_REMOVAL_TIMEOUT - Duration::from_millis(1));
  assert!(alice.is_secured() && !alice.is_compromised);
  alice.on_timer(now + DEPARTED_MEMBER_REMOVAL_TIMEOUT);
  assert!(alice.is_compromised && !alice.is_secured());
  assert!(
    drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::EncryptionFailed {
      retry_after: Duration::ZERO
    }))
  );
  alice.send_audio(&frame(), now + DEPARTED_MEMBER_REMOVAL_TIMEOUT);
  assert!(
    drain(&mut alice)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Datagram(_)))
  );
}

/// A departure ends with the leaf it left with: Carol, carried once, comes back with a new
/// leaf (a quick reconnect) in the commit that removes her old one. Her old record must not
/// stop media at its deadline.
#[test]
fn a_departed_member_back_with_a_new_leaf_is_not_held_to_the_deadline() {
  let now = Instant::now();
  let (mut alice, _, (gateway, authenticators)) = alice_with_carol_added(now);
  bob_and_carol_leave_and_bob_is_removed(&mut alice, &gateway, now);
  let mut carol = joined_engine(3, &[1], &gateway, Some(&authenticators[&3]), now);
  let (package, binding_again) = key_package_of(&mut carol);
  alice
    .handle_signal(
      event(
        13,
        CallEvent::ParticipantJoined {
          participant: participant(3),
        },
      ),
      now,
    )
    .unwrap();
  let proposals = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(3),
      &[(DaveParticipantId(3), &package)],
      &[DaveLeafIndex(2)],
    )
    .unwrap();
  let bindings = vec![binding(3, binding_again.unwrap())];
  alice
    .handle_signal(event(14, dave_proposals(3, proposals, &[1, 3], bindings)), now)
    .unwrap();
  let (commit, _) = take_commit(&mut alice);
  alice
    .handle_signal(
      event(
        15,
        CallEvent::DaveAnnounceCommit {
          epoch: 3,
          commit,
          maybe_transition_id: None,
        },
      ),
      now,
    )
    .unwrap();
  assert!(alice.departures.is_empty());
  alice.on_timer(now + DEPARTED_MEMBER_REMOVAL_TIMEOUT);
  alice.on_timer(now + 2 * DEPARTED_MEMBER_REMOVAL_TIMEOUT);
  assert!(alice.is_secured() && !alice.is_compromised);
}

/// No grace after the deadline either: a commit that first carries a departed member after it
/// stops media.
#[test]
fn a_departed_member_carried_after_the_deadline_stops_media() {
  let now = Instant::now();
  let (mut alice, _, (gateway, _)) = alice_with_carol_added(now);
  alice
    .handle_signal(event(9, CallEvent::ParticipantLeft { device_id: device(2) }), now)
    .unwrap();
  alice
    .handle_signal(
      event(10, CallEvent::ParticipantLeft { device_id: device(3) }),
      now,
    )
    .unwrap();
  alice.on_timer(now);
  let late = now + DEPARTED_MEMBER_REMOVAL_TIMEOUT;
  alice.on_timer(late);
  let without_bob = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(2),
      &[],
      &[DaveLeafIndex(1)],
    )
    .unwrap();
  alice
    .handle_signal(
      event(11, dave_proposals(2, without_bob, &[1, 3], Vec::new())),
      late,
    )
    .unwrap();
  let commit = take_removal_commit(&mut alice);
  let result = alice.handle_signal(
    event(
      12,
      CallEvent::DaveAnnounceCommit {
        epoch: 2,
        commit,
        maybe_transition_id: None,
      },
    ),
    late,
  );
  assert!(matches!(result, Err(CallEngineError::UnverifiedMember(member)) if member == device(3)));
}

/// The leftover rule (#2563) is for a member a commit left untouched: a member whose verified
/// key was dropped without it leaving the call still stops media.
#[test]
fn member_without_a_verified_key_that_did_not_leave_still_stops_media() {
  let now = Instant::now();
  let (mut alice, _, (gateway, _)) = alice_with_carol_added(now);
  // Carol's verified key is gone, but she never left: nothing retired it.
  alice.verified_keys.remove(&device(3));
  let without_bob = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(2),
      &[],
      &[DaveLeafIndex(1)],
    )
    .unwrap();
  alice
    .handle_signal(event(9, dave_proposals(2, without_bob, &[1, 3], Vec::new())), now)
    .unwrap();
  let commit = take_removal_commit(&mut alice);
  let result = alice.handle_signal(
    event(
      10,
      CallEvent::DaveAnnounceCommit {
        epoch: 2,
        commit,
        maybe_transition_id: None,
      },
    ),
    now,
  );
  assert!(matches!(result, Err(CallEngineError::UnverifiedMember(member)) if member == device(3)));
  assert!(alice.is_compromised);
}

/// Bob leaves; Carol leaves while the commit that removes Bob is on its way, so that commit
/// carries her (events 9 to 12, the clock started at `now`). Group epoch 3: Alice and Carol.
fn bob_and_carol_leave_and_bob_is_removed(
  alice: &mut CallEngine,
  gateway: &DaveExternalSender,
  now: Instant,
) {
  alice
    .handle_signal(event(9, CallEvent::ParticipantLeft { device_id: device(2) }), now)
    .unwrap();
  let without_bob = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(2),
      &[],
      &[DaveLeafIndex(1)],
    )
    .unwrap();
  alice
    .handle_signal(
      event(10, dave_proposals(2, without_bob, &[1, 3], Vec::new())),
      now,
    )
    .unwrap();
  let commit = take_removal_commit(alice);
  alice
    .handle_signal(
      event(11, CallEvent::ParticipantLeft { device_id: device(3) }),
      now,
    )
    .unwrap();
  alice.on_timer(now);
  alice
    .handle_signal(
      event(
        12,
        CallEvent::DaveAnnounceCommit {
          epoch: 2,
          commit,
          maybe_transition_id: None,
        },
      ),
      now,
    )
    .unwrap();
}

/// Alice and Bob paired, Carol added by Alice's commit (events up to 8); Carol's binding, and
/// the gateway and authenticators to bring her back.
#[allow(clippy::type_complexity)]
fn alice_with_carol_added(
  now: Instant,
) -> (
  CallEngine,
  Vec<u8>,
  (DaveExternalSender, HashMap<i64, Arc<dyn CallKeyAuthenticator>>),
) {
  alice_with_carol_added_among(&[1, 2, 3], now)
}

/// [`alice_with_carol_added`] with authenticators for `devices` (1, 2 and 3 among them), so
/// others can join later.
#[allow(clippy::type_complexity)]
fn alice_with_carol_added_among(
  devices: &[i64],
  now: Instant,
) -> (
  CallEngine,
  Vec<u8>,
  (DaveExternalSender, HashMap<i64, Arc<dyn CallKeyAuthenticator>>),
) {
  let authenticators = authenticators(devices);
  let gateway = DaveExternalSender::new().unwrap();
  let (mut alice, _bob) = paired_in(&gateway, &authenticators, now, None, Vec::new());
  alice.set_trusted_roster([device(2), device(3)]);
  let mut carol = joined_engine(3, &[1, 2], &gateway, Some(&authenticators[&3]), now);
  let (package, carol_binding) = key_package_of(&mut carol);
  let carol_binding = carol_binding.unwrap();
  alice
    .handle_signal(
      event(
        6,
        CallEvent::ParticipantJoined {
          participant: participant(3),
        },
      ),
      now,
    )
    .unwrap();
  let proposals = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(1),
      &[(DaveParticipantId(3), &package)],
      &[],
    )
    .unwrap();
  let bindings = vec![binding(3, carol_binding.clone())];
  alice
    .handle_signal(event(7, dave_proposals(1, proposals, &[1, 2, 3], bindings)), now)
    .unwrap();
  let (commit, _) = take_commit(&mut alice);
  alice
    .handle_signal(
      event(
        8,
        CallEvent::DaveAnnounceCommit {
          epoch: 1,
          commit,
          maybe_transition_id: None,
        },
      ),
      now,
    )
    .unwrap();
  (alice, carol_binding, (gateway, authenticators))
}

#[test]
fn device_that_left_during_a_reconnect_is_not_added_again_with_its_old_key() {
  let now = Instant::now();
  let (mut alice, carol_binding, _) = alice_with_carol_added(now);
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  // Carol left while Alice was away: the rejoin's list no longer has her.
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  alice
    .handle_signal(
      event(
        2,
        dave_proposals(0, Vec::new(), &[1, 2, 3], vec![binding(3, carol_binding)]),
      ),
      now,
    )
    .unwrap();
  assert_no_commit(&mut alice);
}

#[test]
fn device_that_comes_back_with_a_fresh_key_is_added() {
  let now = Instant::now();
  let (mut alice, _, carol_back) = alice_with_carol_added(now);
  alice
    .handle_signal(event(9, CallEvent::ParticipantLeft { device_id: device(3) }), now)
    .unwrap();
  let (gateway, authenticators) = carol_back;
  let mut carol = joined_engine(3, &[1, 2], &gateway, Some(&authenticators[&3]), now);
  let (package, binding_again) = key_package_of(&mut carol);
  alice
    .handle_signal(
      event(
        10,
        CallEvent::ParticipantJoined {
          participant: participant(3),
        },
      ),
      now,
    )
    .unwrap();
  // Her old leaf goes and her new key comes in one commit.
  let proposals = gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(2),
      &[(DaveParticipantId(3), &package)],
      &[DaveLeafIndex(2)],
    )
    .unwrap();
  let bindings = vec![binding(3, binding_again.unwrap())];
  alice
    .handle_signal(event(11, dave_proposals(2, proposals, &[1, 2, 3], bindings)), now)
    .unwrap();
  let (_commit, _welcome) = take_commit(&mut alice);
}

#[test]
fn welcome_without_verified_members_stops_media() {
  let now = Instant::now();
  let authenticators = authenticators(&[1, 2]);
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, Some(&authenticators[&1]), now);
  alice.set_trusted_roster([device(2)]);
  let mut bob = joined_engine(2, &[1], &gateway, Some(&authenticators[&2]), now);
  let (key_package, bob_binding) = key_package_of(&mut bob);
  let proposals = propose(&gateway, 2, &key_package);
  let bindings = vec![binding(2, bob_binding.unwrap())];
  alice
    .handle_signal(event(3, dave_proposals(0, proposals, &[1, 2], bindings)), now)
    .unwrap();
  let (_, welcome) = take_commit(&mut alice);
  // The SFU withholds Alice's binding from Bob.
  let welcome = CallEvent::DaveWelcome {
    welcome,
    key_bindings: Vec::new(),
    maybe_transition_id: None,
  };
  let result = bob.handle_signal(event(3, welcome), now);
  assert!(matches!(result, Err(CallEngineError::UnverifiedMember(member)) if member == device(1)));
  assert!(!bob.is_secured());
  bob.send_audio(&frame(), now);
  assert!(
    drain(&mut bob)
      .iter()
      .all(|output| !matches!(output, EngineOutput::Datagram(_)))
  );
}

fn propose(gateway: &DaveExternalSender, id: u64, key_package: &[u8]) -> Vec<u8> {
  gateway
    .propose(
      DaveCallId::from_call(call()),
      DaveEpoch(0),
      &[(DaveParticipantId(id), key_package)],
      &[],
    )
    .unwrap()
}
