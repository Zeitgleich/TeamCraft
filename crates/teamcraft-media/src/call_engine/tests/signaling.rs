use super::*;

/// A track goes out in the best codec the device encodes and every other device decodes; H.264
/// until the SFU says (an older SFU never does), and when it falls out of the list (#565).
#[test]
fn the_codec_follows_what_the_others_decode() {
  let now = Instant::now();
  let mut engine = CallEngine::new(
    CallEngineConfig {
      capabilities: MediaCapabilities {
        video_encoders: vec![VideoCodec::Av1, VideoCodec::H264],
        ..MediaCapabilities::default()
      },
      ..engine(1, now).config
    },
    now,
  );
  engine.join("t".into());
  engine.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  let screen = [VideoCodec::Av1, VideoCodec::H264];
  assert_eq!(engine.video_codec_for(&screen), VideoCodec::H264, "older SFU");

  let all = CallEvent::DecodableVideoCodecs {
    codecs: vec![VideoCodec::Av1, VideoCodec::Vp9, VideoCodec::H264],
    decodable_by_some: Vec::new(),
  };
  engine.handle_signal(event(2, all.clone()), now).unwrap();
  assert_eq!(engine.video_codec_for(&screen), VideoCodec::Av1);
  assert_eq!(engine.video_codec_for(&[VideoCodec::H264]), VideoCodec::H264);
  // VP9 is decoded by all, but this device doesn't encode it.
  assert_eq!(engine.video_codec_for(&[VideoCodec::Vp9]), VideoCodec::H264);
  assert!(drain(&mut engine).iter().any(|output| matches!(
    output,
    EngineOutput::Event(CallEngineEvent::DecodableVideoCodecs(codecs)) if codecs.len() == 3
  )));

  let h264_only = CallEvent::DecodableVideoCodecs {
    codecs: vec![VideoCodec::H264],
    decodable_by_some: Vec::new(),
  };
  engine.handle_signal(event(3, h264_only.clone()), now).unwrap();
  assert_eq!(engine.video_codec_for(&screen), VideoCodec::H264);
  engine.handle_signal(event(4, h264_only), now).unwrap();
  let repeated = drain(&mut engine);
  assert_eq!(
    repeated
      .iter()
      .filter(|output| matches!(
        output,
        EngineOutput::Event(CallEngineEvent::DecodableVideoCodecs(_))
      ))
      .count(),
    1,
    "told once per change: {repeated:?}"
  );
  // An SFU that forwards layers in other codecs names what some decode (#1733): a share's
  // large layers may go out in AV1 although not everyone decodes it.
  assert!(engine.layer_codecs_for(&screen).is_empty(), "not said yet");
  let some_av1 = CallEvent::DecodableVideoCodecs {
    codecs: vec![VideoCodec::H264],
    decodable_by_some: vec![VideoCodec::Av1, VideoCodec::H264],
  };
  engine.handle_signal(event(5, some_av1), now).unwrap();
  assert_eq!(engine.video_codec_for(&screen), VideoCodec::H264);
  assert_eq!(engine.layer_codecs_for(&screen), screen.to_vec());
  assert_eq!(engine.video_codecs_for(&screen), vec![VideoCodec::H264]);
  assert!(engine.layer_codecs_for(&[VideoCodec::Vp9]).is_empty());
  assert!(drain(&mut engine).iter().any(|output| matches!(
    output,
    EngineOutput::Event(CallEngineEvent::DecodableVideoCodecs(_))
  )));
}

/// #1793: a browser whose H.264 encoder refuses to work sends what everyone decodes of what
/// it encodes (AV1, then VP9), with the same candidates; where some device decodes only
/// H.264, the codec some others decode, and the driver is told not everyone decodes it.
#[test]
fn a_device_without_h264_sends_what_the_others_decode() {
  let now = Instant::now();
  let mut engine = CallEngine::new(
    CallEngineConfig {
      capabilities: MediaCapabilities {
        video_encoders: vec![VideoCodec::Av1, VideoCodec::Vp9],
        ..MediaCapabilities::default()
      },
      ..engine(1, now).config
    },
    now,
  );
  engine.join("t".into());
  engine.handle_signal(event(1, joined(1, &[2])), now).unwrap();
  let camera = [VideoCodec::H264, VideoCodec::Av1, VideoCodec::Vp9];
  assert_eq!(engine.video_codec_for(&camera), VideoCodec::Av1, "older SFU");
  assert!(engine.is_decodable_by_all(&VideoCodec::Av1), "not said yet");

  let decodes = |seq, codecs: &[VideoCodec], by_some: &[VideoCodec]| {
    event(
      seq,
      CallEvent::DecodableVideoCodecs {
        codecs: codecs.to_vec(),
        decodable_by_some: by_some.to_vec(),
      },
    )
  };
  engine
    .handle_signal(decodes(2, &[VideoCodec::Vp9, VideoCodec::H264], &[]), now)
    .unwrap();
  assert_eq!(engine.video_codec_for(&camera), VideoCodec::Vp9);
  assert_eq!(engine.video_codecs_for(&camera), vec![VideoCodec::Vp9]);
  assert!(engine.is_decodable_by_all(&VideoCodec::Vp9));

  // A phone that decodes H.264 only joined; a desktop app decodes AV1 as a layer.
  engine
    .handle_signal(
      decodes(3, &[VideoCodec::H264], &[VideoCodec::Av1, VideoCodec::H264]),
      now,
    )
    .unwrap();
  assert_eq!(engine.video_codec_for(&camera), VideoCodec::Av1);
  assert_eq!(engine.video_codecs_for(&camera), vec![VideoCodec::Av1]);
  assert!(!engine.is_decodable_by_all(&VideoCodec::Av1));
  // Nobody else decodes either: the first it encodes.
  engine
    .handle_signal(decodes(4, &[VideoCodec::H264], &[]), now)
    .unwrap();
  assert_eq!(
    engine.video_codec_for(&[VideoCodec::H264, VideoCodec::Vp9, VideoCodec::Av1]),
    VideoCodec::Vp9
  );
  // Nothing it encodes among the candidates: H.264, whose failure says why.
  assert_eq!(engine.video_codec_for(&[VideoCodec::H264]), VideoCodec::H264);
}

#[test]
fn join_sends_token_and_capabilities() {
  let now = Instant::now();
  let mut engine = engine(1, now);
  engine.join("token".into());
  assert!(matches!(
    engine.poll_output(),
    Some(EngineOutput::Signal(CallClientMessage::Join { token, .. })) if token == "token"
  ));
}

/// #1733: an engine that receives video says it takes layers in other codecs than their
/// track's; one that receives none (audio only) says nothing.
#[test]
fn join_says_layer_codecs_where_video_is_received() {
  let now = Instant::now();
  let mut receiving = CallEngine::new(
    CallEngineConfig {
      capabilities: MediaCapabilities {
        video_decoders: vec![VideoCodec::H264],
        ..MediaCapabilities::default()
      },
      ..engine(1, now).config
    },
    now,
  );
  receiving.join("token".into());
  assert!(matches!(
    receiving.poll_output(),
    Some(EngineOutput::Signal(CallClientMessage::Join { capabilities, .. })) if capabilities.has_layer_codecs()
  ));
  let mut audio_only = engine(2, now);
  audio_only.join("token".into());
  assert!(matches!(
    audio_only.poll_output(),
    Some(EngineOutput::Signal(CallClientMessage::Join { capabilities, .. })) if !capabilities.has_layer_codecs()
  ));
}

#[test]
fn event_sequence_gaps_are_detected() {
  let now = Instant::now();
  let mut engine = engine(1, now);
  engine.join("t".into());
  let result = engine.handle_signal(
    CallServerMessage::Event {
      seq: 2,
      event: CallEvent::ActiveSpeakers {
        device_ids: Vec::new(),
      },
    },
    now,
  );
  assert!(matches!(
    result,
    Err(CallEngineError::SequenceGap { last: 0, received: 2 })
  ));
}

#[test]
fn error_in_answer_to_join_is_a_refusal() {
  let now = Instant::now();
  let mut engine = engine(1, now);
  engine.join("t".into());
  let refusal = CallServerMessage::Error {
    error: ErrorBody::new(teamcraft_proto::ErrorCode::CallLocked, "locked"),
  };
  engine.handle_signal(refusal.clone(), now).unwrap();
  assert!(engine.is_over());
  // Errors for requests during the call are no refusal.
  let mut joined_engine = engine_joined(2, now);
  joined_engine.handle_signal(refusal, now).unwrap();
  assert!(!joined_engine.is_over());
  // Replaced by another connection of this device: over too.
  joined_engine
    .handle_signal(event(2, CallEvent::ConnectionReplaced), now)
    .unwrap();
  assert!(joined_engine.is_over());
}

#[test]
fn a_join_that_came_too_soon_is_retried_not_over() {
  let now = Instant::now();
  let mut rejoining = engine_joined(1, now);
  rejoining.connection_lost(now);
  rejoining.rejoin("t2".into(), now);
  let too_soon = CallServerMessage::Error {
    error: ErrorBody::new(teamcraft_proto::ErrorCode::RateLimited, "too often").with_retry_after_secs(7),
  };
  rejoining.handle_signal(too_soon, now).unwrap();
  assert!(!rejoining.is_over(), "the call goes on");
  assert_eq!(rejoining.take_join_refusal(), Some(Duration::from_secs(7)));
  assert_eq!(rejoining.take_join_refusal(), None);
  // The driver retries on a new connection; the engine takes it as any rejoin.
  rejoining.connection_lost(now);
  assert!(rejoining.is_reconnecting());
  // Also for the first join; without a time, a second.
  let mut joining = engine(2, now);
  joining.join("t".into());
  joining
    .handle_signal(
      CallServerMessage::Error {
        error: ErrorBody::new(teamcraft_proto::ErrorCode::RateLimited, "too often"),
      },
      now,
    )
    .unwrap();
  assert!(!joining.is_over());
  assert_eq!(joining.take_join_refusal(), Some(Duration::from_secs(1)));
}

#[test]
fn joined_as_someone_else_is_rejected() {
  let now = Instant::now();
  let mut engine = engine(1, now);
  engine.join("t".into());
  let result = engine.handle_signal(event(1, joined(2, &[])), now);
  assert!(matches!(result, Err(CallEngineError::Protocol(_))));
}
