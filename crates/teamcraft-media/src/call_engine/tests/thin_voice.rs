//! Issue #929: every answer of the SFU belongs to exactly the publication that asked for it, and
//! one whose track was stopped before it came is unpublished at once.
//! #1893 step 3: the own voice's thin copy for receivers on thin downlinks.

use super::*;
use crate::voice_steps::VoiceStep;

#[test]
fn a_full_voice_with_room_sends_its_thin_copy_on_its_own_layer() {
  let now = Instant::now();
  let mut alice = with_room(now);
  alice.on_timer(now);
  assert!(drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::ThinVoice(true))));
  let voice_sequence = alice.microphone_rtp.sequence;

  alice.send_thin_audio(&frame(), now);
  alice.send_thin_audio(&frame(), now);
  let copies: Vec<(u8, u16)> = drain(&mut alice)
    .iter()
    .filter_map(|output| match output {
      EngineOutput::Datagram(bytes) => MediaDatagram::parse(bytes).ok(),
      _ => None,
    })
    .map(|datagram| {
      let (rtp, _) = RtpHeader::parse(datagram.rtp).unwrap();
      (datagram.header.layer.value(), rtp.sequence_number.0)
    })
    .collect();
  let first = copies[0].1;
  assert_eq!(
    copies,
    vec![
      (SimulcastLayer::THIN_VOICE.value(), first),
      (SimulcastLayer::THIN_VOICE.value(), first.wrapping_add(1))
    ]
  );
  assert_eq!(
    alice.microphone_rtp.sequence, voice_sequence,
    "the voice counts on its own"
  );
}

#[test]
fn muted_or_thin_there_is_no_copy() {
  let now = Instant::now();
  let mut alice = with_room(now);
  alice.on_timer(now);
  alice.set_muted(true);
  alice.on_timer(now);
  assert!(
    !drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::ThinVoice(false))),
    "the encoder stays for the next turn"
  );
  // Muted means no microphone audio leaves the device, the thin copy included: a packet its
  // encoder still puts out from before the mute goes nowhere.
  alice.send_thin_audio(&frame(), now);
  alice.send_audio(&frame(), now);
  assert!(
    !drain(&mut alice)
      .iter()
      .any(|output| matches!(output, EngineOutput::Datagram(_)))
  );

  // A thin uplink: its own voice steps down, and there is no room for a copy.
  let mut bob = with_room(now);
  bob.apply_uplink_probe(thin_link(), now);
  bob.on_timer(now);
  assert_ne!(bob.voice_steps.step(), VoiceStep::Full);
  assert!(!drain(&mut bob).contains(&EngineOutput::Event(CallEngineEvent::ThinVoice(true))));
}

/// Nobody on a thin downlink: no copy, which would cost the uplink for nothing.
#[test]
fn no_copy_unless_a_thin_receiver_takes_it() {
  let now = Instant::now();
  let mut alice = with_room(now);
  alice
    .handle_signal(event(7, CallEvent::ThinVoiceWanted { is_wanted: false }), now)
    .unwrap();
  alice.on_timer(now);
  assert!(!drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::ThinVoice(true))));
}

#[test]
fn nobody_who_plays_long_packets_gets_no_copy() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.maybe_probe_bytes = Some(15_000);
  alice.apply_uplink_probe(fast_link(), now);
  alice
    .handle_signal(event(6, CallEvent::ThinVoiceWanted { is_wanted: true }), now)
    .unwrap();
  drain(&mut alice);
  alice.on_timer(now);
  assert!(!drain(&mut alice).contains(&EngineOutput::Event(CallEngineEvent::ThinVoice(true))));
}

/// In a call, on a fast uplink, with others who play long packets.
fn with_room(now: Instant) -> CallEngine {
  let (mut alice, _bob) = secured_pair(now);
  alice.maybe_probe_bytes = Some(15_000);
  alice.voice_steps.set_long_frames(true);
  alice.apply_uplink_probe(fast_link(), now);
  assert_eq!(alice.voice_steps.step(), VoiceStep::Full);
  alice
    .handle_signal(event(6, CallEvent::ThinVoiceWanted { is_wanted: true }), now)
    .unwrap();
  drain(&mut alice);
  alice
}

fn fast_link() -> LinkMeasurement {
  LinkMeasurement {
    capacity_bps: 5_000_000,
    after_burst_bps: 5_000_000,
    loss_percent: 0,
  }
}
