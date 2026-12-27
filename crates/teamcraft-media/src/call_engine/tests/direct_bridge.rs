//! #127: the direct path of a 1:1 call outlives a lost SFU connection. While the device is away,
//! its voice goes on over the direct path alone, in the DAVE group it held; the SFU gets none of
//! it, and nothing the SFU brings is played from the held group before the resume's checks.

use super::*;

const AWAY: Duration = Duration::from_secs(2);

/// The SFU connection drops and comes back while the direct path carries the media: the voice
/// goes on both ways over the direct path the whole time, and after the resume the device tells
/// the SFU again and offers again, without going through the SFU in between.
#[test]
fn the_voice_goes_on_over_the_direct_path_while_the_sfu_reconnects() {
  let now = Instant::now();
  let (mut alice, mut bob) = direct_pair(now);
  alice.connection_lost(now);
  drain(&mut alice);
  let away = now + AWAY;
  assert_eq!(
    alice.direct_pair(away).map(|(_, peer)| peer),
    Some(device(2)),
    "the pair outlives the SFU connection"
  );
  assert!(alice.is_direct_bridge_open(away));

  // Alice's voice: on the direct path alone, and Bob plays it.
  alice.send_audio(&frame(), away);
  let outputs = drain(&mut alice);
  assert!(
    !outputs
      .iter()
      .any(|output| matches!(output, EngineOutput::Datagram(_))),
    "nothing of the held group goes to the SFU"
  );
  let bridged: Vec<Vec<u8>> = outputs
    .into_iter()
    .filter_map(|output| match output {
      EngineOutput::DirectAudio(bytes) => Some(bytes),
      _ => None,
    })
    .collect();
  assert_eq!(bridged.len(), 1);
  bob.handle_direct_datagram(&bridged[0], away);
  assert!(heard_audio(&mut bob));

  // Bob's voice: Alice plays the direct path's copy, not one the SFU would bring.
  bob.send_audio(&frame(), away);
  let sent = sfu_datagram(&mut bob);
  alice.handle_datagram(&sent, away);
  assert!(!heard_audio(&mut alice), "the SFU's copy waits for the resume");
  alice.handle_direct_datagram(&DatagramHeader::unstamped(&sent).unwrap(), away);
  assert!(heard_audio(&mut alice));

  // Back: the held group resumed, the SFU hears of the direct path again, an offer is due.
  let epoch = alice
    .maybe_dave
    .as_ref()
    .and_then(DaveParticipant::maybe_epoch)
    .unwrap();
  alice.rejoin("fresh".into(), away);
  alice.handle_signal(event(1, joined(1, &[2])), away).unwrap();
  let outputs = drain(&mut alice);
  assert!(
    outputs.contains(&EngineOutput::Signal(CallClientMessage::DirectPath {
      is_active: true,
      media: DirectPathMedia::AudioAndVideo,
    }))
  );
  alice
    .handle_signal(event(2, CallEvent::DaveResumed { epoch: epoch.0 }), away)
    .unwrap();
  assert!(alice.is_secured());
  assert!(!alice.is_direct_bridge_open(away));
  assert!(alice.take_direct_offer_due());
  assert!(!alice.take_direct_offer_due(), "taken once");
  assert_eq!(alice.direct_pair(away).map(|(_, peer)| peer), Some(device(2)));
}

/// The other device's reconnect: the SFU forgot both reports with its suspension, so this
/// device tells it again, and offers again in case an offer went out while the other was away.
#[test]
fn the_other_device_back_hears_of_the_direct_path_and_an_offer_again() {
  let now = Instant::now();
  let (_alice, mut bob) = direct_pair(now);
  bob
    .handle_signal(
      event(4, CallEvent::ParticipantReconnecting { device_id: device(1) }),
      now,
    )
    .unwrap();
  assert!(!bob.take_direct_offer_due());
  bob
    .handle_signal(
      event(5, CallEvent::ParticipantReconnected { device_id: device(1) }),
      now,
    )
    .unwrap();
  assert!(
    drain(&mut bob).contains(&EngineOutput::Signal(CallClientMessage::DirectPath {
      is_active: true,
      media: DirectPathMedia::AudioAndVideo,
    }))
  );
  assert!(bob.take_direct_offer_due());
}

/// Away longer than the held group may be resumed: the pair is gone, and the voice is neither
/// sent nor played from the held group any more.
#[test]
fn the_bridge_closes_with_the_resume_window() {
  let now = Instant::now();
  let (mut alice, mut bob) = direct_pair(now);
  alice.connection_lost(now);
  drain(&mut alice);
  let late = now + MAX_DAVE_RESUME_AFTER + Duration::from_millis(1);
  assert!(alice.direct_pair(late).is_none());
  assert!(!alice.is_direct_bridge_open(late));
  alice.send_audio(&frame(), late);
  assert!(drain(&mut alice).is_empty());
  bob.send_audio(&frame(), late);
  let sent = sfu_datagram(&mut bob);
  alice.handle_direct_datagram(&DatagramHeader::unstamped(&sent).unwrap(), late);
  assert!(!heard_audio(&mut alice));
}

/// The direct path dies too while the SFU is away (its pings stop): nothing is bridged any
/// more; after the resume the device offers again, so the path is dialed afresh.
#[test]
fn both_paths_dead_wait_for_the_resume_and_offer_again() {
  let now = Instant::now();
  let (mut alice, mut bob) = direct_pair(now);
  alice.connection_lost(now);
  alice.report_direct_path(None);
  drain(&mut alice);
  let away = now + AWAY;
  assert!(!alice.is_direct_bridge_open(away));
  alice.send_audio(&frame(), away);
  assert!(drain(&mut alice).is_empty());
  bob.send_audio(&frame(), away);
  let sent = sfu_datagram(&mut bob);
  alice.handle_direct_datagram(&DatagramHeader::unstamped(&sent).unwrap(), away);
  assert!(!heard_audio(&mut alice));

  let epoch = alice
    .maybe_dave
    .as_ref()
    .and_then(DaveParticipant::maybe_epoch)
    .unwrap();
  alice.rejoin("fresh".into(), away);
  alice.handle_signal(event(1, joined(1, &[2])), away).unwrap();
  alice
    .handle_signal(event(2, CallEvent::DaveResumed { epoch: epoch.0 }), away)
    .unwrap();
  let outputs = drain(&mut alice);
  assert!(
    !outputs
      .iter()
      .any(|output| matches!(output, EngineOutput::Signal(CallClientMessage::DirectPath { .. }))),
    "no report of a path that is down"
  );
  assert!(alice.take_direct_offer_due());
}

/// The SFU doesn't resume the held group (it restarted): the group is dropped, the pair waits
/// for the new group's key, and nothing is bridged meanwhile.
#[test]
fn a_group_not_resumed_ends_the_bridge() {
  let now = Instant::now();
  let (mut alice, _bob) = direct_pair(now);
  let group = alice.dave_group();
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  let package = Base64Bytes::new(DaveExternalSender::new().unwrap().package().unwrap());
  alice
    .handle_signal(event(2, CallEvent::DaveExternalSender { package }), now)
    .unwrap();
  drain(&mut alice);
  assert!(!alice.is_direct_bridge_open(now));
  assert_ne!(
    alice.dave_group(),
    group,
    "the direct path ends with the old group"
  );
  alice.send_audio(&frame(), now);
  assert!(
    !drain(&mut alice)
      .iter()
      .any(|output| matches!(output, EngineOutput::DirectAudio(_) | EngineOutput::Datagram(_)))
  );
}

/// An offer made while away (a network change during the reconnect) isn't sent into the
/// rejoin before the call is back: it is made again once the held group is resumed.
#[test]
fn an_offer_made_while_away_goes_out_once_back() {
  let now = Instant::now();
  let (mut alice, _bob) = direct_pair(now);
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  alice.send_direct_offer(device(2), Base64Bytes::new(vec![1; 64]));
  assert!(!drain(&mut alice).iter().any(|output| matches!(
    output,
    EngineOutput::Signal(CallClientMessage::DirectOffer { .. })
  )));
  assert!(!alice.take_direct_offer_due(), "not before the call is back");
  let epoch = alice
    .maybe_dave
    .as_ref()
    .and_then(DaveParticipant::maybe_epoch)
    .unwrap();
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  assert!(!alice.take_direct_offer_due(), "not before the resume");
  alice
    .handle_signal(event(2, CallEvent::DaveResumed { epoch: epoch.0 }), now)
    .unwrap();
  assert!(alice.take_direct_offer_due());
}

/// A return the SFU reports of a device that isn't the pair's other one changes nothing.
#[test]
fn the_return_of_another_device_changes_nothing() {
  let now = Instant::now();
  let (_alice, mut bob) = direct_pair(now);
  bob
    .handle_signal(
      event(4, CallEvent::ParticipantReconnected { device_id: device(3) }),
      now,
    )
    .unwrap();
  assert!(
    !drain(&mut bob)
      .iter()
      .any(|output| matches!(output, EngineOutput::Signal(CallClientMessage::DirectPath { .. })))
  );
  assert!(!bob.take_direct_offer_due());
}

/// An SFU that keeps saying the other device came back gets the direct path told again and
/// an offer at most once per interval; a return that came too soon is answered when it is up.
#[test]
fn returns_in_a_row_are_answered_at_most_once_per_interval() {
  let now = Instant::now();
  let (_alice, mut bob) = direct_pair(now);
  let returned = |seq| event(seq, CallEvent::ParticipantReconnected { device_id: device(1) });
  bob.handle_signal(returned(4), now).unwrap();
  assert_eq!(announcements(&mut bob), 1);
  assert!(bob.take_direct_offer_due());
  for (seq, after_ms) in [(5, 100), (6, 500), (7, 1_900)] {
    let at = now + Duration::from_millis(after_ms);
    bob.handle_signal(returned(seq), at).unwrap();
    bob.on_timer(at);
    assert_eq!(announcements(&mut bob), 0, "{after_ms} ms after the last");
    assert!(!bob.take_direct_offer_due());
  }
  bob.on_timer(now + DIRECT_REANNOUNCE_INTERVAL);
  assert_eq!(
    announcements(&mut bob),
    1,
    "the waiting return, once the interval is up"
  );
  assert!(bob.take_direct_offer_due());
  bob.on_timer(now + DIRECT_REANNOUNCE_INTERVAL * 3);
  assert_eq!(announcements(&mut bob), 0, "nothing more without another return");
}

/// The rejoin's `joined` names another device than the pair's (the other one left, a new one
/// came): the held pair ends, nothing is bridged, and no new pair forms before a new group.
#[test]
fn a_rejoin_into_another_device_ends_the_pair() {
  let now = Instant::now();
  let (mut alice, _bob) = direct_pair(now);
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  alice.handle_signal(event(1, joined(1, &[3])), now).unwrap();
  drain(&mut alice);
  assert!(alice.direct_pair(now).is_none());
  assert!(!alice.is_direct_bridge_open(now));
  alice.send_audio(&frame(), now);
  assert!(
    !drain(&mut alice)
      .iter()
      .any(|output| matches!(output, EngineOutput::DirectAudio(_) | EngineOutput::Datagram(_)))
  );
}

/// The trusted devices fetched while away no longer have the other device (removed from the
/// conversation meanwhile): the bridge ends at once, long before the resume would check.
#[test]
fn a_peer_off_the_refreshed_roster_is_cut_off() {
  let now = Instant::now();
  let (mut alice, _bob) = direct_pair(now);
  alice.enable_roster_refresh();
  alice.connection_lost(now);
  drain(&mut alice);
  assert!(alice.take_bridge_trust_request(now), "asked at once");
  assert!(!alice.take_bridge_trust_request(now + BRIDGE_TRUST_INTERVAL / 2));
  assert!(alice.take_bridge_trust_request(now + BRIDGE_TRUST_INTERVAL));

  alice.set_trusted_roster([]);
  let later = now + BRIDGE_TRUST_INTERVAL;
  assert!(!alice.is_direct_bridge_open(later));
  assert!(alice.direct_pair(later).is_none());
  alice.send_audio(&frame(), later);
  assert!(drain(&mut alice).is_empty());
  assert!(!alice.take_bridge_trust_request(later + BRIDGE_TRUST_INTERVAL));
}

/// Without a direct path that carries the media, a lost SFU connection bridges nothing.
#[test]
fn without_a_direct_path_nothing_is_bridged() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.connection_lost(now);
  drain(&mut alice);
  assert!(!alice.is_direct_bridge_open(now));
  alice.send_audio(&frame(), now);
  assert!(drain(&mut alice).is_empty());
}

/// A secured pair whose direct path carries the media on both sides.
fn direct_pair(now: Instant) -> (CallEngine, CallEngine) {
  let (mut alice, mut bob) = secured_pair(now);
  for engine in [&mut alice, &mut bob] {
    engine.report_direct_path(Some(DirectPathMedia::AudioAndVideo));
    drain(engine);
  }
  (alice, bob)
}

fn sfu_datagram(engine: &mut CallEngine) -> Vec<u8> {
  drain(engine)
    .into_iter()
    .find_map(|output| match output {
      EngineOutput::Datagram(bytes) => Some(bytes),
      _ => None,
    })
    .unwrap()
}

fn announcements(engine: &mut CallEngine) -> usize {
  drain(engine)
    .iter()
    .filter(|output| matches!(output, EngineOutput::Signal(CallClientMessage::DirectPath { .. })))
    .count()
}

fn heard_audio(engine: &mut CallEngine) -> bool {
  drain(engine)
    .iter()
    .any(|output| matches!(output, EngineOutput::Event(CallEngineEvent::AudioFrame { .. })))
}
