//! The others' video: which tracks this device receives, putting their frames together, and asking for
//! lost packets and keyframes.

use std::collections::BTreeMap;
use std::time::Duration;

use teamcraft_proto::{CallClientMessage, DeviceId, MediaStreamId, VideoCodec, VideoTrack};
use tracing::{debug, trace};
use web_time::Instant;

use super::{
  CallEngine, CallEngineError, CallEngineEvent, DaveResume, DirectNack, KEYFRAME_REQUEST_INTERVAL,
};
use crate::call_video::{IncomingVideo, ReceivedVideoFrame, ReleasedFrame};
use crate::datagram::{SimulcastLayer, StreamId};
use crate::dave::{DaveParticipantId, MediaKind};
use crate::nack::NackConfig;
use crate::retransmit::RetransmitConfig;
use crate::rtp::RtpPacket;

/// The most NACKs that wait for the direct path between two of its looks: older ones are dropped
/// (the packets they name are late by then anyway).
const MAX_WAITING_DIRECT_NACKS: usize = 16;

impl CallEngine {
  /// Receives another device's track up to `max_layer`; `None` stops receiving it. Stopping a
  /// track not received (it was unpublished meanwhile, which ends its subscription) asks the SFU
  /// nothing (#2442).
  pub fn subscribe_video(&mut self, stream_id: MediaStreamId, maybe_max_layer: Option<u8>) {
    let stream = StreamId(stream_id.0);
    let was_subscribed = match maybe_max_layer {
      Some(max_layer) => self.subscriptions.insert(stream, max_layer).is_some(),
      None => self.subscriptions.remove(&stream).is_some(),
    };
    if maybe_max_layer.is_none() && !was_subscribed {
      debug!(stream_id = stream.0, "not receiving the track; nothing to stop");
      return;
    }
    // A new subscription feeds a new decoder: deltas wait for the keyframe the SFU asks for.
    if maybe_max_layer.is_some()
      && let Some(track) = self.remote_video.get_mut(&stream)
    {
      track.wait_for_keyframe();
      track.restart_gaps();
      track.restart();
    }
    self.signal(CallClientMessage::Subscribe {
      stream_id,
      maybe_max_layer,
    });
  }

  /// Changes how sharp a received track may come (its tile was resized): unlike
  /// [`CallEngine::subscribe_video`] the decoder stays, so deltas keep flowing until the SFU
  /// switches layers on a keyframe. Nothing happens for a track not received or already capped
  /// there.
  pub fn set_video_max_layer(&mut self, stream_id: MediaStreamId, max_layer: u8) {
    let Some(current) = self.subscriptions.get_mut(&StreamId(stream_id.0)) else {
      return;
    };
    if *current == max_layer {
      return;
    }
    *current = max_layer;
    self.signal(CallClientMessage::Subscribe {
      stream_id,
      maybe_max_layer: Some(max_layer),
    });
  }

  /// The app's decoder of a received track failed or was replaced: deltas are dropped until the
  /// next keyframe, which is asked for (rate-limited).
  pub fn request_keyframe(&mut self, stream_id: MediaStreamId, now: Instant) {
    let stream = StreamId(stream_id.0);
    let Some(track) = self.remote_video.get_mut(&stream) else {
      return;
    };
    track.wait_for_keyframe();
    self.ask_for_keyframe(stream, now);
  }

  pub(super) fn reconcile_remote_video(&mut self, tracks: &[VideoTrack]) {
    let own = self.config.device_id;
    let current: BTreeMap<StreamId, &VideoTrack> = tracks
      .iter()
      .filter(|track| track.device_id != own)
      .map(|track| (StreamId(track.stream_id.0), track))
      .collect();
    let gone: Vec<StreamId> = self
      .remote_video
      .keys()
      .filter(|stream| !current.contains_key(stream))
      .copied()
      .collect();
    for stream in gone {
      self.forget_remote_video(stream);
      self.subscriptions.remove(&stream);
      self.event(CallEngineEvent::VideoUnpublished(MediaStreamId(stream.0)));
    }
    for track in current.into_values() {
      // New tracks, and known ones that went on with other layers while away (#2417).
      self.add_video_track(track.clone());
    }
  }

  /// Drops a received track; one whose sender said its capture stalled takes the hint with it
  /// (#1805).
  pub(super) fn forget_remote_video(&mut self, stream: StreamId) {
    let Some(track) = self.remote_video.remove(&stream) else {
      return;
    };
    if track.is_sender_capture_stalled() {
      self.event(CallEngineEvent::RemoteCaptureStalled {
        device: track.sender,
        kind: track.kind,
        is_stalled: false,
      });
    }
  }

  /// Reassembles and decrypts a received track's frames. Missing packets are asked for again
  /// where the SFU resends them (#1762); after a packet given up on or a frame that didn't
  /// decrypt, its deltas are dropped until the next keyframe, which is asked for.
  pub(super) fn receive_video(
    &mut self,
    stream: StreamId,
    layer: SimulcastLayer,
    rtp: &[u8],
    now: Instant,
  ) -> Result<(), CallEngineError> {
    let packet = RtpPacket::parse(rtp).map_err(|_| CallEngineError::Protocol("bad RTP"))?;
    let Some(track) = self.remote_video.get_mut(&stream) else {
      return Ok(());
    };
    let reception = track
      .push(layer, &packet, now)
      .map_err(|_| CallEngineError::Protocol("bad video fragment"))?;
    if reception.is_late {
      track.count_late_arrival(rtp.len());
    } else {
      track.count_arrival(
        rtp.len(),
        packet.header.timestamp,
        now.saturating_duration_since(self.started_at),
      );
    }
    self.send_nack(stream, now);
    self.deliver_video(stream, reception.frames, now)
  }

  /// Periodic work of the received tracks: missing packets asked for again or given up on, and
  /// the frames that waited for them.
  pub(super) fn on_video_timer(&mut self, now: Instant) {
    if self.is_compromised {
      return;
    }
    let streams: Vec<StreamId> = self.remote_video.keys().copied().collect();
    for stream in streams {
      let Some(track) = self.remote_video.get_mut(&stream) else {
        continue;
      };
      let frames = track.on_timer(now);
      self.send_nack(stream, now);
      if let Err(error) = self.deliver_video(stream, frames, now) {
        debug!(%error, stream_id = stream.0, "dropping video frame");
      }
    }
  }

  /// Asks the SFU for a received track's missing packets that are due.
  fn send_nack(&mut self, stream: StreamId, now: Instant) {
    let Some(request) = self
      .remote_video
      .get_mut(&stream)
      .and_then(|track| track.take_nack(now))
    else {
      return;
    };
    trace!(
      stream_id = stream.0,
      packets = request.sequence_numbers.len(),
      "asking for missing video packets"
    );
    let stream_id = MediaStreamId(stream.0);
    let layer = request.layer.value();
    if self.direct_nacks.len() >= MAX_WAITING_DIRECT_NACKS {
      self.direct_nacks.remove(0);
    }
    self.direct_nacks.push(DirectNack {
      stream_id,
      layer,
      sequence_numbers: request.sequence_numbers.clone(),
    });
    self.signal(CallClientMessage::Nack {
      stream_id,
      layer,
      sequence_numbers: request.sequence_numbers,
    });
  }

  /// Decrypts the frames whose turn came and hands them to the app's decoder; asks for a keyframe
  /// when the picture broke.
  fn deliver_video(
    &mut self,
    stream: StreamId,
    frames: Vec<ReleasedFrame>,
    now: Instant,
  ) -> Result<(), CallEngineError> {
    let Some(track) = self.remote_video.get_mut(&stream) else {
      return Ok(());
    };
    let needs_keyframe = track.take_loss();
    let (sender, maybe_layer) = (track.sender, track.layer());
    // #1733: each layer has its codec (a share's AV1 layers above an H.264 one).
    let codec = maybe_layer.map_or_else(|| track.codec.clone(), |layer| track.layer_codec(layer));
    if needs_keyframe {
      self.ask_for_keyframe(stream, now);
    }
    let Some(layer) = maybe_layer else {
      return Ok(());
    };
    if self.resume != DaveResume::None {
      return Ok(());
    }
    let mut result = Ok(());
    // After a frame that didn't decrypt, the deltas behind it can't be decoded either.
    let mut is_broken = false;
    for released in frames.into_iter().filter(|released| released.is_usable) {
      if is_broken && !released.frame.is_keyframe {
        if let Some(track) = self.remote_video.get_mut(&stream) {
          track.count_frame(false);
        }
        continue;
      }
      match self.decrypt_video(stream, sender, codec.clone(), layer, released, now) {
        Ok(()) => is_broken = false,
        Err(error) => {
          is_broken = true;
          result = Err(error);
        },
      }
    }
    result
  }

  /// Decrypts one complete frame of a received track for [`CallEngineEvent::VideoFrame`].
  fn decrypt_video(
    &mut self,
    stream: StreamId,
    sender: DeviceId,
    codec: VideoCodec,
    layer: SimulcastLayer,
    released: ReleasedFrame,
    now: Instant,
  ) -> Result<(), CallEngineError> {
    let complete = released.frame;
    let decrypted = self.dave()?.decrypt_frame(
      DaveParticipantId::from_device(sender),
      MediaKind::Video,
      &complete.data,
    );
    let is_decrypted = decrypted.is_ok();
    let mut maybe_capture_change = None;
    if let Some(track) = self.remote_video.get_mut(&stream) {
      track.count_frame(is_decrypted);
      if is_decrypted {
        track.note_used(now);
        // #1805: only a frame that decrypted and went in order speaks for the sender's capture;
        // the event goes once per change, so at most at the frame rate.
        if track.note_sender_capture(complete.is_capture_stalled) {
          maybe_capture_change = Some(CallEngineEvent::RemoteCaptureStalled {
            device: track.sender,
            kind: track.kind.clone(),
            is_stalled: complete.is_capture_stalled,
          });
        }
      } else {
        track.wait_for_keyframe();
      }
    }
    if let Some(event) = maybe_capture_change {
      self.event(event);
    }
    let data = match decrypted {
      // DAVE sends AV1 without its temporal delimiters and last OBU sizes (#565).
      Ok(data) if codec == VideoCodec::Av1 => crate::video::av1_temporal_unit(&data),
      Ok(data) => data,
      Err(error) => {
        self.ask_for_keyframe(stream, now);
        return Err(error.into());
      },
    };
    self.event(CallEngineEvent::VideoFrame(ReceivedVideoFrame {
      sender,
      stream_id: MediaStreamId(stream.0),
      codec,
      layer,
      timestamp: released.timestamp,
      is_keyframe: complete.is_keyframe,
      data,
      arrived_at: now,
    }));
    Ok(())
  }

  /// The SFU keeps forwarded video packets for `maybe_window_ms` (`joined`, #1762): missing ones
  /// are asked for and waited for within it, and own ones are kept as long for the SFU to ask for
  /// (#2189). `None` (an older SFU) or zero: a gap is a loss at once, as before.
  pub(super) fn set_retransmit_window(&mut self, maybe_window_ms: Option<u32>) {
    let maybe_window = maybe_window_ms
      .filter(|window_ms| *window_ms > 0)
      .map(|window_ms| Duration::from_millis(u64::from(window_ms)));
    self.maybe_nack = maybe_window.map(NackConfig::for_window);
    self.maybe_retransmit = maybe_window.map(|window| RetransmitConfig {
      window,
      ..RetransmitConfig::default()
    });
    for track in self.remote_video.values_mut() {
      track.set_nack(self.maybe_nack);
    }
  }

  /// Asks the SFU for a keyframe of a received track, at most once per
  /// [`KEYFRAME_REQUEST_INTERVAL`].
  fn ask_for_keyframe(&mut self, stream: StreamId, now: Instant) {
    let Some(track) = self.remote_video.get_mut(&stream) else {
      return;
    };
    if !track.is_keyframe_request_due(now, KEYFRAME_REQUEST_INTERVAL) {
      return;
    }
    debug!(stream_id = stream.0, "asking for a keyframe");
    let stream_id = MediaStreamId(stream.0);
    self.signal(CallClientMessage::RequestKeyframe { stream_id });
    // At most one per track: the asks are rate-limited above, and the driver takes them often.
    if !self.direct_keyframe_asks.contains(&stream_id) {
      self.direct_keyframe_asks.push(stream_id);
    }
  }

  pub(super) fn add_video_track(&mut self, track: VideoTrack) {
    if track.device_id == self.config.device_id {
      self.on_own_track_published(track);
      return;
    }
    let stream = StreamId(track.stream_id.0);
    // The sender's track goes on with other layers (#2417): the subscription and the picture
    // shown stay; reception starts over at the new layers' keyframes.
    if let Some(known) = self
      .remote_video
      .get_mut(&stream)
      .filter(|known| known.sender == track.device_id && known.kind == track.kind)
    {
      if known.layers != track.layers {
        known.replace_layers(&track.layers);
        self.event(CallEngineEvent::VideoTrackChanged(track));
      }
      return;
    }
    self.remote_video.insert(
      StreamId(track.stream_id.0),
      IncomingVideo::new(&track, self.maybe_nack),
    );
    self.event(CallEngineEvent::VideoPublished(track));
  }
}
