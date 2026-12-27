//! Back to QUIC without a rejoin (#1309): the engine keeps the secret that moves its session, and
//! the move itself changes nothing about the call but the path.

use super::*;

#[test]
fn the_secret_of_the_session_is_there_while_in_the_call() {
  let now = Instant::now();
  let mut engine = engine(1, now);
  engine.join("t".into());
  assert!(engine.maybe_switch_secret().is_none(), "not joined yet");
  engine
    .handle_signal(event(1, joined_with_secret(1, &[9; 32])), now)
    .unwrap();
  assert_eq!(
    engine.maybe_switch_secret().map(Base64Bytes::as_slice),
    Some(&[9; 32][..])
  );

  // Lost: the session the secret moves is gone, and the rejoin's `joined` brings another.
  engine.connection_lost(now);
  assert!(engine.maybe_switch_secret().is_none());
  engine.rejoin("t2".into(), now);
  assert!(engine.maybe_switch_secret().is_none(), "not back yet");
  engine
    .handle_signal(event(1, joined_with_secret(1, &[7; 32])), now)
    .unwrap();
  assert_eq!(
    engine.maybe_switch_secret().map(Base64Bytes::as_slice),
    Some(&[7; 32][..])
  );
}

#[test]
fn an_sfu_from_before_gives_none() {
  let now = Instant::now();
  assert!(engine_joined(1, now).maybe_switch_secret().is_none());
}

#[test]
fn the_move_keeps_the_call_and_uses_the_secret_up() {
  let now = Instant::now();
  let mut engine = engine(1, now);
  engine.join("t".into());
  engine
    .handle_signal(event(1, joined_with_secret(1, &[9; 32])), now)
    .unwrap();
  drain(&mut engine);

  // The SFU's answer comes on the new connection; the driver takes it, the engine ignores it.
  engine.handle_signal(CallServerMessage::Switched, now).unwrap();
  engine.moved_to_another_path(now);

  assert!(engine.is_in_call(), "no rejoin");
  assert!(engine.maybe_switch_secret().is_none());
  assert!(
    !drain(&mut engine).iter().any(|output| matches!(
      output,
      EngineOutput::Event(CallEngineEvent::Reconnecting | CallEngineEvent::Reconnected)
    )),
    "the app sees no reconnect"
  );
  // The events go on with the next number.
  engine
    .handle_signal(
      event(
        2,
        CallEvent::ActiveSpeakers {
          device_ids: Vec::new(),
        },
      ),
      now,
    )
    .unwrap();
}

fn joined_with_secret(id: i64, secret: &[u8]) -> CallEvent {
  let CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    ..
  } = joined(id, &[])
  else {
    unreachable!()
  };
  CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    maybe_switch_secret: Some(Base64Bytes::new(secret.to_vec())),
    maybe_screen_share_taken_over: None,
    maybe_retransmit_window_ms: None,
    maybe_probe_bytes: None,
    maybe_uplink_floor: None,
  }
}
