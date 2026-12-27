use super::*;

#[test]
fn lost_connection_pauses_media_and_the_rejoin_keeps_rtp_numbering() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  alice.send_audio(&frame(), now);
  take_datagram(&mut alice);
  let sequence = alice.microphone_rtp.sequence;

  alice.connection_lost(now);
  assert_eq!(
    drain(&mut alice),
    vec![EngineOutput::Event(CallEngineEvent::Reconnecting)]
  );
  assert!(alice.is_reconnecting() && !alice.is_secured());
  alice.send_audio(&frame(), now);
  assert!(drain(&mut alice).is_empty(), "nothing is sent while away");

  alice.rejoin("fresh".into(), now);
  assert!(matches!(
    alice.poll_output(),
    Some(EngineOutput::Signal(CallClientMessage::Join { token, .. })) if token == "fresh"
  ));
  // The new connection numbers its events from 1 again.
  alice.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  assert_eq!(
    drain(&mut alice),
    vec![EngineOutput::Event(CallEngineEvent::Reconnected)]
  );
  assert!(!alice.is_reconnecting());
  assert_eq!(alice.microphone_rtp.sequence, sequence);
  assert_eq!(alice.maybe_reconnect_grace(), Some(Duration::from_secs(30)));
  // DAVE starts over: a new key package once the external sender arrives.
  let gateway = DaveExternalSender::new().unwrap();
  let package = Base64Bytes::new(gateway.package().unwrap());
  alice
    .handle_signal(event(2, CallEvent::DaveExternalSender { package }), now)
    .unwrap();
  let (key_package, maybe_binding) = key_package_of(&mut alice);
  assert!(!key_package.is_empty() && maybe_binding.is_some());
}

#[test]
fn rejoin_reconciles_what_changed_while_away() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[2, 3], &gateway, None, now);
  ask_for(&mut alice, &video_track(50, 1, 3));
  let mut seq = 3;
  for signal in [
    CallEvent::VideoPublished {
      track: video_track(60, 2, 1),
    },
    CallEvent::VideoPublished {
      track: video_track(50, 1, 3),
    },
  ] {
    alice.handle_signal(event(seq, signal), now).unwrap();
    seq += 1;
  }
  alice.subscribe_video(MediaStreamId(60), Some(2));
  alice.publish_screen_audio();
  let own_sound = ScreenAudioTrack {
    device_id: device(1),
    stream_id: MediaStreamId(70),
  };
  alice
    .handle_signal(
      event(seq, CallEvent::ScreenAudioPublished { track: own_sound }),
      now,
    )
    .unwrap();
  drain(&mut alice);

  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  // The SFU lost the slot: 3 left, 4 came, nothing is published any more.
  alice.handle_signal(event(1, joined(1, &[2, 4])), now).unwrap();
  let outputs = drain(&mut alice);
  for expected in [
    EngineOutput::Event(CallEngineEvent::ParticipantLeft(device(3))),
    EngineOutput::Event(CallEngineEvent::ParticipantJoined(participant(4))),
    EngineOutput::Event(CallEngineEvent::VideoUnpublished(MediaStreamId(60))),
    EngineOutput::Event(CallEngineEvent::VideoUnpublished(MediaStreamId(50))),
    EngineOutput::Signal(CallClientMessage::PublishVideo {
      kind: VideoTrackKind::Camera,
      codec: VideoCodec::H264,
      layers: layers(3),
      maybe_publication_id: Some(VideoPublicationId(50)),
      maybe_replaces: None,
    }),
    EngineOutput::Signal(CallClientMessage::PublishScreenAudio),
    EngineOutput::Event(CallEngineEvent::Reconnected),
  ] {
    assert!(outputs.contains(&expected), "missing {expected:?} in {outputs:?}");
  }
  assert!(
    !outputs
      .iter()
      .any(|output| matches!(output, EngineOutput::Signal(CallClientMessage::Subscribe { .. }))),
    "no subscription to a track that is gone"
  );
  assert_eq!(
    outputs.last(),
    Some(&EngineOutput::Event(CallEngineEvent::Reconnected))
  );
}

#[test]
fn rejoin_into_the_kept_slot_keeps_tracks_and_renews_subscriptions() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[2], &gateway, None, now);
  let remote = video_track(60, 2, 1);
  let own = video_track(50, 1, 3);
  ask_for(&mut alice, &own);
  alice
    .handle_signal(
      event(
        3,
        CallEvent::VideoPublished {
          track: remote.clone(),
        },
      ),
      now,
    )
    .unwrap();
  alice
    .handle_signal(event(4, CallEvent::VideoPublished { track: own.clone() }), now)
    .unwrap();
  alice.subscribe_video(MediaStreamId(60), Some(0));
  drain(&mut alice);

  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  let CallEvent::Joined {
    call_id,
    participant,
    participants,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    ..
  } = joined(1, &[2])
  else {
    unreachable!()
  };
  let kept = CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks: vec![remote, own],
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    maybe_switch_secret: None,
    maybe_screen_share_taken_over: None,
    maybe_retransmit_window_ms: None,
    maybe_probe_bytes: None,
    maybe_uplink_floor: None,
  };
  alice.handle_signal(event(1, kept), now).unwrap();
  assert_eq!(
    drain(&mut alice),
    vec![
      // The kept track starts over with every layer, and the SFU hears they are carried.
      EngineOutput::Event(CallEngineEvent::LayersNeeded {
        stream_id: MediaStreamId(50),
        layers: vec![0, 1, 2],
      }),
      EngineOutput::Signal(CallClientMessage::UplinkLayers {
        stream_id: MediaStreamId(50),
        layers: vec![0, 1, 2],
      }),
      EngineOutput::Signal(CallClientMessage::Subscribe {
        stream_id: MediaStreamId(60),
        maybe_max_layer: Some(0),
      }),
      EngineOutput::Event(CallEngineEvent::Reconnected),
    ]
  );
}

#[test]
fn a_resized_tile_changes_the_layer_once_and_keeps_it_across_a_rejoin() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[2], &gateway, None, now);
  let remote = video_track(60, 2, 3);
  alice
    .handle_signal(
      event(
        3,
        CallEvent::VideoPublished {
          track: remote.clone(),
        },
      ),
      now,
    )
    .unwrap();
  drain(&mut alice);
  // Not received: nothing to change.
  alice.set_video_max_layer(MediaStreamId(60), 2);
  assert!(drain(&mut alice).is_empty());

  alice.subscribe_video(MediaStreamId(60), Some(0));
  drain(&mut alice);
  alice.set_video_max_layer(MediaStreamId(60), 2);
  alice.set_video_max_layer(MediaStreamId(60), 2);
  assert_eq!(
    drain(&mut alice),
    vec![EngineOutput::Signal(CallClientMessage::Subscribe {
      stream_id: MediaStreamId(60),
      maybe_max_layer: Some(2),
    })]
  );

  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  let CallEvent::Joined {
    call_id,
    participant,
    participants,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    ..
  } = joined(1, &[2])
  else {
    unreachable!()
  };
  let kept = CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks: vec![remote],
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    maybe_switch_secret: None,
    maybe_screen_share_taken_over: None,
    maybe_retransmit_window_ms: None,
    maybe_probe_bytes: None,
    maybe_uplink_floor: None,
  };
  alice.handle_signal(event(1, kept), now).unwrap();
  assert!(
    drain(&mut alice).contains(&EngineOutput::Signal(CallClientMessage::Subscribe {
      stream_id: MediaStreamId(60),
      maybe_max_layer: Some(2),
    }))
  );
}

#[test]
fn layers_paused_before_the_loss_come_back_after_the_rejoin() {
  let now = Instant::now();
  let (mut alice, _bob) = secured_pair(now);
  let own = video_track(50, 1, 3);
  ask_for(&mut alice, &own);
  alice
    .handle_signal(event(6, CallEvent::VideoPublished { track: own.clone() }), now)
    .unwrap();
  // The uplink degrades before the network goes: the top layer is paused.
  let mut seq = 7;
  degrade_uplink(&mut alice, &mut seq, now);
  drain(&mut alice);
  let top = EncodedVideoFrame {
    layer: SimulcastLayer::new(2).unwrap(),
    ..video_frame()
  };
  assert_eq!(
    alice.send_video(MediaStreamId(50), &top, now),
    VideoSendOutcome::LayerPaused
  );

  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  drain(&mut alice);
  let CallEvent::Joined {
    call_id,
    participant,
    participants,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    ..
  } = joined(1, &[2])
  else {
    unreachable!()
  };
  let kept = CallEvent::Joined {
    call_id,
    participant,
    participants,
    video_tracks: vec![own],
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    maybe_switch_secret: None,
    maybe_screen_share_taken_over: None,
    maybe_retransmit_window_ms: None,
    maybe_probe_bytes: None,
    maybe_uplink_floor: None,
  };
  alice.handle_signal(event(1, kept), now).unwrap();
  let outputs = drain(&mut alice);
  // A good network now: every layer goes out again, without waiting for the uplink estimate
  // to change, and the SFU stops holding receivers below them.
  assert!(
    outputs.contains(&EngineOutput::Event(CallEngineEvent::LayersNeeded {
      stream_id: MediaStreamId(50),
      layers: vec![0, 1, 2],
    })),
    "{outputs:?}"
  );
  assert!(
    outputs.contains(&EngineOutput::Signal(CallClientMessage::UplinkLayers {
      stream_id: MediaStreamId(50),
      layers: vec![0, 1, 2],
    })),
    "{outputs:?}"
  );
  // The SFU's resent `layers_needed` narrows it again.
  let needed = CallEvent::LayersNeeded {
    stream_id: MediaStreamId(50),
    layers: vec![0, 2],
  };
  alice.handle_signal(event(2, needed), now).unwrap();
  // This SFU didn't resume the DAVE group held (the crash reports hear of it), and the layers
  // narrow.
  assert_eq!(
    drain(&mut alice),
    vec![
      EngineOutput::Event(CallEngineEvent::DaveResumeFailed(DaveResumeFailure::NotResumed)),
      EngineOutput::Event(CallEngineEvent::LayersNeeded {
        stream_id: MediaStreamId(50),
        layers: vec![0, 2],
      })
    ]
  );
}

#[test]
fn connection_lost_before_the_first_joined_joins_again() {
  let now = Instant::now();
  let mut alice = engine(1, now);
  alice.join("first".into());
  drain(&mut alice);
  alice.connection_lost(now);
  assert!(drain(&mut alice).is_empty());
  alice.rejoin("second".into(), now);
  assert!(matches!(
    alice.poll_output(),
    Some(EngineOutput::Signal(CallClientMessage::Join { token, .. })) if token == "second"
  ));
  alice.handle_signal(event(1, joined(1, &[])), now).unwrap();
  assert!(alice.is_in_call());
}

#[test]
fn rejoining_another_call_is_rejected() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, None, now);
  alice.connection_lost(now);
  alice.rejoin("fresh".into(), now);
  let CallEvent::Joined {
    participant,
    participants,
    video_tracks,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    ..
  } = joined(1, &[])
  else {
    unreachable!()
  };
  let other_call = CallEvent::Joined {
    call_id: CallId::from_snowflake(Snowflake::new(CALL + 1).unwrap()),
    participant,
    participants,
    video_tracks,
    screen_audio_tracks,
    maybe_reconnect_grace_ms,
    maybe_max_simulcast_layers,
    maybe_switch_secret: None,
    maybe_screen_share_taken_over: None,
    maybe_retransmit_window_ms: None,
    maybe_probe_bytes: None,
    maybe_uplink_floor: None,
  };
  assert!(matches!(
    alice.handle_signal(event(1, other_call), now),
    Err(CallEngineError::Protocol(_))
  ));
}

#[test]
fn a_failed_attempt_goes_back_to_reconnecting_quietly() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[], &gateway, None, now);
  alice.connection_lost(now);
  alice.rejoin("first".into(), now);
  drain(&mut alice);
  alice.connection_lost(now);
  assert!(drain(&mut alice).is_empty(), "Reconnecting is reported once");
  alice.rejoin("second".into(), now);
  assert!(matches!(
    alice.poll_output(),
    Some(EngineOutput::Signal(CallClientMessage::Join { token, .. })) if token == "second"
  ));
}

#[test]
fn other_devices_reconnecting_are_reported() {
  let now = Instant::now();
  let gateway = DaveExternalSender::new().unwrap();
  let mut alice = joined_engine(1, &[2], &gateway, None, now);
  drain(&mut alice);
  alice
    .handle_signal(
      event(3, CallEvent::ParticipantReconnecting { device_id: device(2) }),
      now,
    )
    .unwrap();
  alice
    .handle_signal(
      event(4, CallEvent::ParticipantReconnected { device_id: device(2) }),
      now,
    )
    .unwrap();
  assert_eq!(
    drain(&mut alice),
    vec![
      EngineOutput::Event(CallEngineEvent::ParticipantReconnecting(device(2))),
      EngineOutput::Event(CallEngineEvent::ParticipantReconnected(device(2))),
    ]
  );
  assert_eq!(alice.participants().count(), 1);
}
