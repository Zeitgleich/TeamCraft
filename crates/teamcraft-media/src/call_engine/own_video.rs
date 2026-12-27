//! This device's own video: publishing and replacing tracks, the layers that go out, and sending
//! their frames.

use teamcraft_proto::{
  CallClientMessage, MAX_NACK_SEQUENCE_NUMBERS, MediaStreamId, VideoCodec, VideoLayerInfo,
  VideoPublicationId, VideoTrack, VideoTrackKind,
};
use tracing::{debug, warn};
use web_time::Instant;

use super::{
  CallEngine, CallEngineEvent, PendingPublication, ScreenAudioState, VideoSendOutcome, frame_codec,
  own_track_views,
};
use crate::call_video::OutgoingVideo;
use crate::datagram::{SimulcastLayer, StreamId};
use crate::dave::MediaKind;
use crate::share_policy::UplinkTop;
use crate::uplink_layers::{Adaptation, probe_demand_bps};
use crate::video::EncodedVideoFrame;

/// An own frame larger than this share of a second at the estimate is a burst the uplink queues.
const OWN_BURST_SHARE: f64 = 0.25;

impl CallEngine {
  /// Starts publishing a video track under the driver's `publication` id, which must be unused in
  /// this call (a counter does); a reused one is logged and ignored.
  /// [`CallEngineEvent::VideoPublished`] brings the stream id, with `publication` in the track's
  /// `maybe_publication_id` ([`super::OwnPublication`] follows it). Screen shares use one layer (no
  /// simulcast).
  pub fn publish_video(
    &mut self,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) {
    self.publish(publication, kind, codec, layers, Adaptation::Whole);
  }

  /// [`Self::publish_video`] for a track whose encoders are rebuilt at the bitrates of
  /// [`CallEngineEvent::LayerBitrates`] (the desktop's): a camera's top sent layer is then encoded
  /// at less than its bitrate on a limited uplink, before it stops and the picture drops to the
  /// next lower layer (#939). Other kinds are sent as by [`Self::publish_video`].
  pub fn publish_adaptive_video(
    &mut self,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) {
    self.publish(publication, kind, codec, layers, Adaptation::Rebuilt);
  }

  /// [`Self::publish_adaptive_video`] for a track whose encoders change their rate in place (the
  /// browser's WebCodecs, the desktop's share on the share policy, #1781): a screen share's top
  /// layer then also steps through shares of its bitrate, at a lower frame rate, before it stops
  /// (#1733).
  pub fn publish_video_adapting_in_place(
    &mut self,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) {
    self.publish(publication, kind, codec, layers, Adaptation::InPlace);
  }

  fn publish(
    &mut self,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
    adaptation: Adaptation,
  ) {
    let is_in_use = self
      .pending_publications
      .iter()
      .any(|pending| pending.id == publication)
      || self.own_stream_of(publication).is_some();
    if is_in_use {
      warn!(?publication, "video publication id used twice; ignored");
      return;
    }
    self.request_publication(PendingPublication {
      id: publication,
      kind,
      codec,
      layers,
      is_withdrawn: false,
      adaptation,
      maybe_replaces: None,
    });
  }

  /// Publishes `layers` under `publication` as the own track of `replaced` going on (#2417): a
  /// screen share whose layers changed (a size or codec step of the share policy) keeps its
  /// stream, so viewers keep their tile and its picture until the new layers' keyframes, and the
  /// uplink's estimate and allocation go on rather than starting over. Frames go out under
  /// `publication` once [`CallEngineEvent::VideoPublished`] confirms it, with the same stream id.
  /// `replaced` may itself be a replacement still waiting for its answer (two steps in a row): it
  /// is withdrawn, and the stream goes on under `publication`. Where `replaced` is no track of
  /// `kind` in `codec` (a first publication not confirmed yet, or the codec changed), the old
  /// track is withdrawn and a new one published, as before. Encoders change their rate in place
  /// ([`Self::publish_video_adapting_in_place`]).
  pub fn replace_video(
    &mut self,
    replaced: VideoPublicationId,
    publication: VideoPublicationId,
    kind: VideoTrackKind,
    codec: VideoCodec,
    layers: Vec<VideoLayerInfo>,
  ) {
    let maybe_pending_stream = self
      .pending_publications
      .iter()
      .find(|pending| pending.id == replaced && !pending.is_withdrawn)
      .and_then(|pending| pending.maybe_replaces);
    let maybe_stream = self
      .own_stream_of(replaced)
      .or(maybe_pending_stream)
      .filter(|stream| {
        self
          .own_tracks
          .get(stream)
          .is_some_and(|track| track.kind == kind && track.codec == codec)
      });
    let Some(stream) = maybe_stream else {
      self.withdraw_video(replaced);
      self.publish_video_adapting_in_place(publication, kind, codec, layers);
      return;
    };
    // A replacement not answered yet gives way to this one: its answer then changes nothing.
    if maybe_pending_stream.is_some() {
      self.withdraw_video(replaced);
    }
    let is_in_use = self
      .pending_publications
      .iter()
      .any(|pending| pending.id == publication)
      || self.own_stream_of(publication).is_some();
    if is_in_use {
      warn!(?publication, "video publication id used twice; ignored");
      return;
    }
    self.request_publication(PendingPublication {
      id: publication,
      kind,
      codec,
      layers,
      is_withdrawn: false,
      adaptation: Adaptation::InPlace,
      maybe_replaces: Some(stream),
    });
  }

  /// Stops the own track published under `publication`, whether the SFU confirmed it or not
  /// (#929): a confirmed track is unpublished, and the answer to one still on its way is
  /// unpublished as soon as it arrives, without a [`CallEngineEvent::VideoPublished`]. An unknown
  /// id (stopped already) changes nothing.
  pub fn withdraw_video(&mut self, publication: VideoPublicationId) {
    if let Some(pending) = self
      .pending_publications
      .iter_mut()
      .find(|pending| pending.id == publication)
    {
      pending.is_withdrawn = true;
    } else if let Some(stream) = self.own_stream_of(publication) {
      self.unpublish_video(MediaStreamId(stream.0));
    }
  }

  /// Unpublishes a confirmed own track by its stream id ([`Self::withdraw_video`] also stops one
  /// that isn't confirmed yet).
  pub fn unpublish_video(&mut self, stream_id: MediaStreamId) {
    if self.forget_own_track(StreamId(stream_id.0)) {
      self.signal(CallClientMessage::UnpublishVideo { stream_id });
    }
  }

  /// Sends an own track's layers only up to `maybe_top_layer` (`None`: all of them), whatever
  /// the uplink carries: the device's encoders don't keep up with the others (#1762). Receivers
  /// of a layer left out move to the highest one sent, and the SFU is told, as when the uplink
  /// pauses a layer (#921); a layer that comes back starts with a keyframe. An unknown stream
  /// changes nothing.
  pub fn limit_own_layers(&mut self, stream_id: MediaStreamId, maybe_top_layer: Option<u8>) {
    let stream = StreamId(stream_id.0);
    if !self.own_tracks.contains_key(&stream) {
      return;
    }
    let previous = match maybe_top_layer {
      Some(top) => self.encoder_top_layers.insert(stream, top),
      None => self.encoder_top_layers.remove(&stream),
    };
    if previous == maybe_top_layer {
      return;
    }
    self.announce_layers(true);
    self.announce_uplink_layers();
  }

  /// Whether the capture of the own track of `kind` is stalled (#1805): its frames tell the
  /// viewers from now on.
  pub fn set_own_capture_stalled(&mut self, kind: &VideoTrackKind, is_stalled: bool) {
    for track in self.own_video.values_mut().filter(|track| track.kind == *kind) {
      track.set_capture_stalled(is_stalled);
    }
  }

  /// Encrypts, splits and sends one encoded frame of an own track. Dropped before DAVE is ready,
  /// like audio, and on layers nobody receives or the uplink can't carry.
  pub fn send_video(
    &mut self,
    stream_id: MediaStreamId,
    frame: &EncodedVideoFrame,
    now: Instant,
  ) -> VideoSendOutcome {
    let stream = StreamId(stream_id.0);
    if self.is_compromised {
      return VideoSendOutcome::NotSecured;
    }
    let Some(track) = self.own_video.get(&stream) else {
      return VideoSendOutcome::NotPublished;
    };
    // #1733: DAVE leaves a codec's headers in the clear by parsing the frame as that codec. An
    // AV1 frame parsed as H.264 has no start code, so nothing of it was kept: viewers got empty
    // frames and never drew the share. Each layer has its codec (a share's AV1 layers above an
    // H.264 one).
    let layer_codec = track.layer_codec(frame.layer.value());
    if layer_codec != &frame.codec {
      debug!(stream_id = stream.0, codec = %frame.codec, layer_codec = %layer_codec, "video frame in another codec than its layer, dropped");
      self.count_dropped_video(stream);
      return VideoSendOutcome::WrongCodec;
    }
    let layer = frame.layer.value();
    let is_layer_sent = self
      .sent_layers
      .get(&stream)
      .is_none_or(|layers| layers.contains(&layer));
    if !is_layer_sent {
      return VideoSendOutcome::LayerPaused;
    }
    let is_sfu_bound = self
      .sfu_bound_layers
      .get(&stream)
      .is_none_or(|layers| layers.contains(&layer));
    let is_direct = self.direct_layers.get(&stream) == Some(&layer);
    let Some(dave) = self.media_dave() else {
      self.count_dropped_video(stream);
      return VideoSendOutcome::NotSecured;
    };
    let encrypted = match dave.encrypt_frame(MediaKind::Video, frame_codec(&frame.codec), &frame.data) {
      Ok(encrypted) => encrypted.into_owned(),
      Err(error) => {
        warn!(%error, "video frame not encrypted, dropped");
        self.count_dropped_video(stream);
        return VideoSendOutcome::Failed;
      },
    };
    let Some(track) = self.own_video.get_mut(&stream) else {
      return VideoSendOutcome::NotPublished;
    };
    let packets = match track.packetize(
      stream,
      frame.layer,
      frame.timestamp,
      frame.is_keyframe,
      &encrypted,
    ) {
      Ok(packets) => packets,
      Err(error) => {
        warn!(%error, "video frame dropped");
        track.count_dropped();
        return VideoSendOutcome::Failed;
      },
    };
    track.count_sent(frame.layer, frame.is_keyframe, &packets);
    if let Some(config) = &self.maybe_retransmit {
      track.keep_sent(frame.layer, &packets, now, config);
    }
    // Saturating float-to-int conversion is intended.
    let burst_bytes = (f64::from(self.uplink.estimate_bps()) / 8.0 * OWN_BURST_SHARE) as usize;
    if encrypted.len() > burst_bytes {
      self.maybe_burst_sent_at = Some(now);
    }
    for rtp in packets {
      if is_direct {
        self.send_direct_media(stream, frame.layer, &rtp);
      }
      if is_sfu_bound {
        self.uplink_pacer.push(stream, frame.layer, rtp, now);
      }
    }
    self.send_paced_video(now);
    VideoSendOutcome::Sent
  }

  /// Sends what the uplink's pacer lets out of the own video by `now` (#2465,
  /// [`crate::uplink_pacer`]): call it every frame tick (20 ms); sending a frame does too. Each
  /// packet gets its transport sequence number as it leaves, so the estimator measures from then.
  pub fn send_paced_video(&mut self, now: Instant) {
    let estimate_bps = self.uplink.estimate_bps();
    while let Some(packet) = self.uplink_pacer.pop(estimate_bps, now) {
      self.send_media(packet.stream, packet.layer, &packet.rtp, now);
    }
  }

  pub(super) fn reconcile_own_video(&mut self, tracks: &[VideoTrack]) {
    let own = self.config.device_id;
    let mut announced: Vec<&VideoTrack> = tracks.iter().filter(|track| track.device_id == own).collect();
    // Stream ids grow with every publication: in this order an SFU that echoes no publication ids
    // answered the requests (`take_answered_publication`).
    announced.sort_by_key(|track| track.stream_id);
    for track in &announced {
      // Kept tracks stay. Others answer a request whose answer got lost with the connection, or
      // have no sender any more (withdrawn or unpublished while away) and are unpublished.
      self.on_own_track_published((*track).clone());
    }
    let mut unanswered = std::mem::take(&mut self.pending_publications);
    // Tracks the SFU dropped with the slot: asked for again under their id; the driver learns
    // the new stream id.
    let mut lost: Vec<(VideoPublicationId, VideoTrack)> = self
      .own_tracks
      .values()
      .filter(|track| !announced.iter().any(|kept| kept.stream_id == track.stream_id))
      // Always set for own tracks (`add_own_track`).
      .filter_map(|track| Some((track.maybe_publication_id?, track.clone())))
      .collect();
    lost.sort_by_key(|(id, _)| *id);
    for (id, track) in lost {
      let stream = StreamId(track.stream_id.0);
      let adaptation = self
        .adaptive_tracks
        .get(&stream)
        .copied()
        .unwrap_or(Adaptation::Whole);
      self.forget_own_track(stream);
      self.event(CallEngineEvent::VideoUnpublished(track.stream_id));
      // A replacement of it that waits for its answer (#2417) is the track's publication now: it
      // goes out as a new track, the old layers don't.
      let mut is_replaced = false;
      for pending in &mut unanswered {
        if pending.maybe_replaces == Some(stream) {
          pending.maybe_replaces = None;
          is_replaced = true;
        }
      }
      if is_replaced {
        continue;
      }
      self.request_publication(PendingPublication {
        id,
        kind: track.kind,
        codec: track.codec,
        layers: track.layers,
        is_withdrawn: false,
        adaptation,
        maybe_replaces: None,
      });
    }
    // Requests the SFU never answered (lost with the connection, or dropped with the slot): asked
    // for again, unless the track was stopped meanwhile.
    for pending in unanswered {
      if !pending.is_withdrawn {
        self.request_publication(pending);
      }
    }
  }

  /// Drops an own track's state; returns whether it was published.
  pub(super) fn forget_own_track(&mut self, stream: StreamId) -> bool {
    let was_published = self.own_video.remove(&stream).is_some();
    self.uplink_pacer.drop_stream(stream);
    self.own_tracks.remove(&stream);
    self.sfu_layers.remove(&stream);
    self.sent_layers.remove(&stream);
    self.sfu_bound_layers.remove(&stream);
    self.direct_layers.remove(&stream);
    self.uplink_announced.remove(&stream);
    self.encoder_top_layers.remove(&stream);
    self.uplink_layers.remove(stream);
    self.adaptive_tracks.remove(&stream);
    self.bitrates_announced.remove(&stream);
    self.update_uplink_demand();
    self.follow_video_floor();
    was_published
  }

  /// How the uplink treats the top layer of the own track on `stream_id` now (#1733): a share's
  /// governor steps its top layer's size down where the uplink can't carry it even at its least
  /// frame rate. `None` for a track this device doesn't publish.
  pub fn uplink_top(&self, stream_id: MediaStreamId) -> Option<UplinkTop> {
    let stream = StreamId(stream_id.0);
    let track = self.own_tracks.get(&stream)?;
    let top = track.layers.iter().max_by_key(|info| info.layer)?;
    Some(if !self.uplink_layers.allows(stream, top.layer) {
      UplinkTop::Held
    } else if self.uplink_layers.bitrate_bps(stream, top) < top.max_bitrate_bps {
      UplinkTop::Reduced
    } else {
      UplinkTop::Whole
    })
  }

  /// Counts the time the uplink holds each own track's top layer back (screen-share quality,
  /// #1733): looked at with every feedback, a few times a second.
  pub(super) fn note_held_back_layers(&mut self, now: Instant) {
    for (stream, video) in &mut self.own_video {
      let maybe_top = self
        .own_tracks
        .get(stream)
        .and_then(|track| track.layers.iter().map(|info| info.layer).max());
      let is_top_held = maybe_top.is_some_and(|top| !self.uplink_layers.allows(*stream, top));
      video.note_uplink(is_top_held, now);
    }
  }

  /// Tells the driver which layers of each own track to encode: those the SFU needs and the uplink
  /// carries, and the one the direct path carries (#127). Layers the uplink takes back get a
  /// keyframe, so receivers can decode them at once.
  pub(super) fn announce_layers(&mut self, with_keyframes: bool) {
    let mut streams: Vec<StreamId> = self.own_tracks.keys().copied().collect();
    streams.sort_unstable();
    for stream in streams {
      let Some(track) = self
        .own_tracks
        .get(&stream)
        .filter(|track| !track.layers.is_empty())
      else {
        continue;
      };
      let wanted: Vec<u8> = match self.sfu_layers.get(&stream) {
        Some(layers) => layers.clone(),
        None => track.layers.iter().map(|info| info.layer).collect(),
      };
      let mut layers: Vec<u8> = wanted
        .iter()
        .copied()
        .filter(|layer| self.is_layer_sent(stream, *layer))
        .collect();
      // Receivers of a layer the uplink stopped move to the highest one it carries (#921): sent
      // at once, it doesn't wait for the SFU to ask for it while their picture stands still (#939).
      let maybe_carried_top = track
        .layers
        .iter()
        .map(|info| info.layer)
        .filter(|layer| self.is_layer_sent(stream, *layer))
        .max();
      if let Some(top) = maybe_carried_top
        && layers.len() < wanted.len()
        && !layers.contains(&top)
      {
        layers.push(top);
        layers.sort_unstable();
      }
      // The direct path's layer is encoded as well, but goes to the other device alone (#127).
      self.sfu_bound_layers.insert(stream, layers.clone());
      if let Some(direct) = self.direct_layers.get(&stream).copied()
        && !layers.contains(&direct)
      {
        layers.push(direct);
        layers.sort_unstable();
      }
      let previous = self.sent_layers.get(&stream).cloned().unwrap_or_default();
      if layers == previous {
        continue;
      }
      self.sent_layers.insert(stream, layers.clone());
      let stream_id = MediaStreamId(stream.0);
      let resumed: Vec<u8> = layers
        .iter()
        .copied()
        .filter(|layer| !previous.contains(layer))
        .collect();
      self.event(CallEngineEvent::LayersNeeded { stream_id, layers });
      if with_keyframes {
        for layer in resumed {
          self.event(CallEngineEvent::KeyframeRequested { stream_id, layer });
        }
      }
    }
    self.announce_bitrates();
  }

  /// Whether an own track's layer goes out: the uplink carries it and the encoders keep up.
  fn is_layer_sent(&self, stream: StreamId, layer: u8) -> bool {
    self.uplink_layers.allows(stream, layer)
      && self
        .encoder_top_layers
        .get(&stream)
        .is_none_or(|top| layer <= *top)
  }

  /// Tells the driver the bitrate per layer of each adaptive own track, where that changed.
  fn announce_bitrates(&mut self) {
    let mut streams: Vec<StreamId> = self.adaptive_tracks.keys().copied().collect();
    streams.sort_unstable();
    for stream in streams {
      let Some(track) = self.own_tracks.get(&stream) else {
        continue;
      };
      let bitrates: Vec<(u8, u32)> = track
        .layers
        .iter()
        .map(|info| (info.layer, self.uplink_layers.bitrate_bps(stream, info)))
        .collect();
      if self.bitrates_announced.get(&stream) == Some(&bitrates) {
        continue;
      }
      self.bitrates_announced.insert(stream, bitrates.clone());
      self.event(CallEngineEvent::LayerBitrates {
        stream_id: MediaStreamId(stream.0),
        bitrates,
      });
    }
  }

  /// Tells the SFU which layers of each own track the uplink carries, where that changed: it then
  /// keeps receivers off the paused ones, which would freeze their picture (#921). Only while in
  /// the call; a rejoin tells it about every track.
  pub(super) fn announce_uplink_layers(&mut self) {
    if !self.is_in_call() {
      return;
    }
    let mut streams: Vec<StreamId> = self.own_tracks.keys().copied().collect();
    streams.sort_unstable();
    for stream in streams {
      let Some(track) = self
        .own_tracks
        .get(&stream)
        .filter(|track| !track.layers.is_empty())
      else {
        continue;
      };
      let layers: Vec<u8> = track
        .layers
        .iter()
        .map(|info| info.layer)
        .filter(|layer| self.is_layer_sent(stream, *layer))
        .collect();
      if self.uplink_announced.get(&stream) == Some(&layers) {
        continue;
      }
      self.uplink_announced.insert(stream, layers.clone());
      self.signal(CallClientMessage::UplinkLayers {
        stream_id: MediaStreamId(stream.0),
        layers,
      });
    }
  }

  /// Lets the uplink estimate grow to what all own layers need, even while some are held back.
  pub(super) fn update_uplink_demand(&mut self) {
    let is_sending_screen_audio = self.screen_audio != ScreenAudioState::Off;
    let tracks = own_track_views(&self.own_tracks, &self.adaptive_tracks);
    let maybe_video_demand =
      (!tracks.is_empty()).then(|| probe_demand_bps(&tracks, is_sending_screen_audio, &self.uplink_policy));
    // A voice on its thinnest step lets the estimate grow by no demand (#1893): the video's
    // demand let the estimate of a 64 kbit/s uplink grow past the camera's lowest layer, and the
    // camera went on sending next to the voice. The voice's probes show when there is room. Only
    // on a thin uplink: on 500 kbit/s the camera stayed on its lowest layer after a drop.
    let is_proving = (self.is_voice_starved() || self.is_video_proof_wanted) && self.is_uplink_thin();
    let maybe_demand = if is_proving && self.maybe_probe_bytes.is_some() {
      None
    } else {
      maybe_video_demand.max(self.voice_steps.wanted_bps())
    };
    self.uplink.set_demand_bps(maybe_demand);
  }

  /// Counts an own picture that was meant to go out but didn't (stats).
  fn count_dropped_video(&mut self, stream: StreamId) {
    if let Some(track) = self.own_video.get_mut(&stream) {
      track.count_dropped();
    }
  }

  /// Sends the packets of an own track the SFU names once more, as they went out (#2189): those
  /// still kept, as far as the uplink's budget for resent packets goes. Numbers beyond
  /// [`MAX_NACK_SEQUENCE_NUMBERS`] are ignored; a request for a track no longer published is no
  /// error (it crossed the unpublish).
  pub(super) fn resend_own_video(
    &mut self,
    stream: StreamId,
    layer: u8,
    sequence_numbers: &[u16],
    now: Instant,
  ) {
    // While the video waits for the voice, resent video would take the room the voice is short of
    // (#1889): what was lost on a collapsed uplink kept the voice silent for seconds after the
    // camera had stopped. The video comes back with a keyframe anyway.
    if self.is_video_held_for_voice {
      return;
    }
    let (Some(config), Some(track)) = (self.maybe_retransmit, self.own_video.get(&stream)) else {
      return;
    };
    let Ok(simulcast_layer) = SimulcastLayer::new(layer) else {
      return;
    };
    let estimate_bps = self.uplink.estimate_bps();
    let mut packets = Vec::new();
    for &sequence_number in sequence_numbers.iter().take(MAX_NACK_SEQUENCE_NUMBERS) {
      let Some(packet) = track.sent_packet(layer, sequence_number, now, config.window) else {
        continue;
      };
      if !self
        .retransmit_budget
        .try_spend(packet.len(), estimate_bps, now, &config)
      {
        break;
      }
      packets.push(packet.to_vec());
    }
    if !packets.is_empty() {
      debug!(
        stream_id = stream.0,
        layer,
        packets = packets.len(),
        "resending video packets the SFU missed"
      );
    }
    for packet in packets {
      self.uplink_pacer.push(stream, simulcast_layer, packet, now);
    }
    self.send_paced_video(now);
  }

  /// The SFU announced a track of this device. One that answers a publication still wanted is
  /// sent from now on; one that answers a withdrawn publication, or none at all, has no sender and
  /// is unpublished at once, rather than staying a black tile with the camera shown on for the
  /// others (#929). A track known already (kept over a rejoin) stays as it is.
  pub(super) fn on_own_track_published(&mut self, track: VideoTrack) {
    let stream = StreamId(track.stream_id.0);
    if self.own_tracks.contains_key(&stream) {
      // A known track answers only a replacement of itself (#2417); else it was kept over a
      // rejoin.
      if let Some(pending) = self.take_replacement_of(&track) {
        self.on_replaced(pending, track);
      }
      return;
    }
    let maybe_pending = self.take_answered_publication(&track);
    // An SFU that didn't take the new layers in place (the old track ended meanwhile, or an SFU
    // from before #2417) published a new track: the old one ends, and later replacements of it
    // go on from the new one.
    if let Some(replaced) = maybe_pending.as_ref().and_then(|pending| pending.maybe_replaces) {
      for later in &mut self.pending_publications {
        if later.maybe_replaces == Some(replaced) {
          later.maybe_replaces = Some(stream);
        }
      }
      self.unpublish_video(MediaStreamId(replaced.0));
    }
    match maybe_pending {
      Some(pending) if !pending.is_withdrawn => {
        if pending.adaptation != Adaptation::Whole {
          let stream = StreamId(track.stream_id.0);
          self.adaptive_tracks.insert(stream, pending.adaptation);
          // Drivers start with the layers' own bitrates.
          let own: Vec<(u8, u32)> = track
            .layers
            .iter()
            .map(|info| (info.layer, info.max_bitrate_bps))
            .collect();
          self.bitrates_announced.insert(stream, own);
        }
        let asked: Vec<u8> = pending.layers.iter().map(|info| info.layer).collect();
        self.add_own_track(pending.id, track, asked);
      },
      maybe_withdrawn => {
        debug!(
          stream_id = track.stream_id.0,
          kind = ?track.kind,
          is_withdrawn = maybe_withdrawn.is_some(),
          "own video track without a sender; unpublishing it"
        );
        self.signal(CallClientMessage::UnpublishVideo {
          stream_id: track.stream_id,
        });
      },
    }
  }

  /// Takes the pending replacement (#2417) that the known own track `track` answers: the one whose
  /// id the SFU echoed, of the same stream.
  fn take_replacement_of(&mut self, track: &VideoTrack) -> Option<PendingPublication> {
    let stream = StreamId(track.stream_id.0);
    let position = self.pending_publications.iter().position(|pending| {
      pending.maybe_replaces == Some(stream) && track.maybe_publication_id == Some(pending.id)
    })?;
    self.pending_publications.remove(position)
  }

  /// The SFU took the new layers of `pending` in place for the own track `track` (#2417): frames go
  /// out under the new publication on the same stream. The uplink is measured afresh as for a new
  /// track (`add_own_track`): its voice steps and video holds start over too. Keeping them was
  /// measured to hold a share's video for its voice 6 to 11 s after an uplink dip (5 s at most
  /// with the reset, #2417), as the voice's recovery after a collapse is slow. A replacement
  /// stopped before its answer ends the track, unless a later one goes on from it.
  fn on_replaced(&mut self, pending: PendingPublication, mut track: VideoTrack) {
    let stream = StreamId(track.stream_id.0);
    if pending.is_withdrawn {
      let is_replaced_again = self
        .pending_publications
        .iter()
        .any(|later| later.maybe_replaces == Some(stream));
      if !is_replaced_again {
        self.unpublish_video(track.stream_id);
      }
      return;
    }
    track.maybe_publication_id = Some(pending.id);
    if let Some(outgoing) = self.own_video.get_mut(&stream) {
      outgoing.replace_layers(&track.layers);
    }
    let own_layers: Vec<u8> = track.layers.iter().map(|info| info.layer).collect();
    let asked: Vec<u8> = pending.layers.iter().map(|info| info.layer).collect();
    // As for a new track (`add_own_track`): every layer is sent until told otherwise.
    self.sfu_layers.remove(&stream);
    self.sfu_bound_layers.remove(&stream);
    self.encoder_top_layers.remove(&stream);
    self.sent_layers.insert(
      stream,
      if asked.len() > own_layers.len() {
        asked
      } else {
        own_layers.clone()
      },
    );
    self.uplink_announced.insert(stream, own_layers.clone());
    if pending.adaptation == Adaptation::Whole {
      self.adaptive_tracks.remove(&stream);
      self.bitrates_announced.remove(&stream);
    } else {
      self.adaptive_tracks.insert(stream, pending.adaptation);
      let own: Vec<(u8, u32)> = track
        .layers
        .iter()
        .map(|info| (info.layer, info.max_bitrate_bps))
        .collect();
      self.bitrates_announced.insert(stream, own);
    }
    self.own_tracks.insert(stream, track.clone());
    self.update_uplink_demand();
    let stream_id = track.stream_id;
    self.event(CallEngineEvent::VideoPublished(track));
    self.request_own_keyframes(stream_id, &own_layers);
  }

  /// Takes the pending publication an announced own track answers: the one whose id the SFU
  /// echoed (of the same kind), or, from an SFU that echoes none, the oldest one of its kind, as
  /// such an SFU answers requests in the order they came.
  fn take_answered_publication(&mut self, track: &VideoTrack) -> Option<PendingPublication> {
    let position = self.pending_publications.iter().position(|pending| {
      pending.kind == track.kind
        && track
          .maybe_publication_id
          .is_none_or(|publication| publication == pending.id)
    })?;
    self.pending_publications.remove(position)
  }

  /// An own track the SFU confirmed for the driver's `publication`: frames go out on it. `asked`
  /// are the layers the driver encodes; those the SFU didn't take (#978: more than it takes)
  /// are paused at once.
  fn add_own_track(&mut self, publication: VideoPublicationId, mut track: VideoTrack, asked: Vec<u8>) {
    let stream = StreamId(track.stream_id.0);
    // Drivers find their track by it, also with an SFU that doesn't echo it.
    track.maybe_publication_id = Some(publication);
    self.own_video.insert(
      stream,
      OutgoingVideo::new(track.kind.clone(), track.codec.clone()).with_layers(&track.layers),
    );
    // Drivers start with every layer, and the SFU takes every layer as carried. A track without
    // layer list isn't limited.
    let own_layers: Vec<u8> = track.layers.iter().map(|info| info.layer).collect();
    if !own_layers.is_empty() {
      // Layers the driver encodes beyond the track's are announced as paused below.
      let encoded = if asked.len() > own_layers.len() {
        asked
      } else {
        own_layers.clone()
      };
      self.sent_layers.insert(stream, encoded);
      self.uplink_announced.insert(stream, own_layers.clone());
    }
    self.own_tracks.insert(stream, track.clone());
    self.update_uplink_demand();
    self.measure_uplink_afresh();
    let stream_id = track.stream_id;
    self.event(CallEngineEvent::VideoPublished(track));
    // The driver dropped the pictures encoded before this confirmation, the first keyframe
    // among them: receivers would see nothing until the next one (issue #683).
    self.request_own_keyframes(stream_id, &own_layers);
  }

  /// A new own track sends far more than the call did so far: the uplink is measured afresh, as
  /// at the start of the call, and nothing is held back until the estimator cuts the rate with the
  /// track sending. A call that had sent only sound left an estimate behind that one lossy moment
  /// had cut below every camera layer: the camera started with all of them held back, nothing was
  /// sent, the others saw black and the camera was turned off ("none could be encoded"); only a
  /// rejoin, with a fresh estimate, helped (#935).
  pub(super) fn measure_uplink_afresh(&mut self) {
    self.uplink.measure_afresh();
    self.uplink_layers.measure_afresh(self.uplink.estimate_bps());
    self.uplink_voice.forget();
    // The voice starts over as well (#1893): it measures the uplink with the rest. Not on an
    // uplink the join's probe showed thin: the camera published after it took the voice back
    // to its thin step next to the camera, and the first turn was lost.
    if !self.is_uplink_measured_thin
      && let Some(encoding) = self.voice_steps.start_afresh()
    {
      self.event(CallEngineEvent::VoiceEncoding(encoding));
    }
    // Tracks that were held back come back as well, with keyframes.
    self.announce_layers(true);
    self.announce_uplink_layers();
  }

  /// Asks the SFU for a publication and waits for its answer. Only while in the call: a
  /// publication asked for before the SFU's `joined` goes out with it, within the layers the SFU
  /// takes (#978), and one asked for while away goes out on the rejoin. Layers beyond what the
  /// SFU takes are left out, the top ones: their numbers stay those the driver encodes.
  pub(super) fn request_publication(&mut self, pending: PendingPublication) {
    if self.is_in_call() {
      let limit = usize::from(self.simulcast_layer_limit());
      if pending.layers.len() > limit {
        debug!(
          layers = pending.layers.len(),
          limit, "the SFU takes fewer layers than the track has; the top ones are left out"
        );
      }
      self.signal(CallClientMessage::PublishVideo {
        kind: pending.kind.clone(),
        codec: pending.codec.clone(),
        layers: pending.layers.iter().take(limit).cloned().collect(),
        maybe_publication_id: Some(pending.id),
        maybe_replaces: pending.maybe_replaces.map(|stream| MediaStreamId(stream.0)),
      });
    }
    self.pending_publications.push_back(pending);
  }

  /// The stream of the confirmed own track published under `publication`.
  fn own_stream_of(&self, publication: VideoPublicationId) -> Option<StreamId> {
    self
      .own_tracks
      .iter()
      .find(|(_, track)| track.maybe_publication_id == Some(publication))
      .map(|(stream, _)| *stream)
  }

  /// Asks the driver for a keyframe on each of `layers` of the own track `stream_id` (every
  /// layer when the track has no layer list).
  pub(super) fn request_own_keyframes(&mut self, stream_id: MediaStreamId, layers: &[u8]) {
    let layers = if layers.is_empty() { &[0][..] } else { layers };
    for layer in layers {
      self.event(CallEngineEvent::KeyframeRequested {
        stream_id,
        layer: *layer,
      });
    }
  }
}
