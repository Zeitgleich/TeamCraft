//! The direct path of a 1:1 call (#127, ARCHITECTURE.md §6.7): whether there is one, its offers, and
//! what goes over it instead of the SFU.

use teamcraft_crypto::direct_path::DirectPathKey;
use teamcraft_proto::{
  Base64Bytes, CallClientMessage, CallId, DeviceId, DirectPathMedia, MAX_NACK_SEQUENCE_NUMBERS,
  MediaStreamId, VideoTrack,
};
use tracing::warn;
use web_time::Instant;

use super::{
  AudioCopy, BRIDGE_TRUST_INTERVAL, CallEngine, DIRECT_REANNOUNCE_INTERVAL, DaveResume, DirectNack,
  EngineOutput, MAX_DATAGRAM_BYTES, MAX_DAVE_RESUME_AFTER, Phase, RelayedDirectOffer,
};
use crate::audio_frame::EncodedAudioFrame;
use crate::datagram::{DatagramHeader, MediaDatagram, SimulcastLayer, StreamId};
use crate::dave::{DaveParticipant, FrameCodec, MediaKind};

impl CallEngine {
  /// The call and the other device while this device is joined to a call of exactly two devices
  /// (#127): the pair a direct path may connect. `None` otherwise. While the SFU connection is
  /// re-established, the pair stays as long as the DAVE group held across the loss may still be
  /// resumed ([`Self::is_direct_bridge_window`]): the direct path between the two outlives the
  /// SFU's connection (ARCHITECTURE.md §6.7, "Across an SFU reconnect").
  pub fn direct_pair(&self, now: Instant) -> Option<(CallId, DeviceId)> {
    let call_id = match self.phase {
      Phase::Joined { call_id, .. } if self.resume == DaveResume::None => call_id,
      // Away, or back but not resumed yet: only the pair the held group had.
      Phase::Joined { call_id, .. } | Phase::Reconnecting { call_id } | Phase::Rejoining { call_id }
        if self.is_direct_bridge_window(now) =>
      {
        call_id
      },
      Phase::Idle
      | Phase::Joining
      | Phase::Joined { .. }
      | Phase::Reconnecting { .. }
      | Phase::Rejoining { .. } => {
        return None;
      },
    };
    let mut others = self.participants.keys();
    match (others.next(), others.next()) {
      (Some(peer), None) => Some((call_id, *peer)),
      _ => None,
    }
  }

  /// The current DAVE epoch while the group's members are authenticated: when it changes, so does
  /// the direct path's key. Cheap, unlike deriving the key.
  pub fn direct_path_epoch(&self) -> Option<u64> {
    self.maybe_authenticator.as_ref()?;
    self.maybe_dave.as_ref()?.maybe_epoch().map(|epoch| epoch.0)
  }

  /// The key that seals direct path offers in the current DAVE epoch (e2ee.md §8.4), while the
  /// group's members are authenticated: an engine without an authenticator (development tools)
  /// lets anybody into the group and gets none.
  pub fn direct_path_key(&self) -> Option<DirectPathKey> {
    self.maybe_authenticator.as_ref()?;
    self.maybe_dave.as_ref()?.maybe_direct_path_key()
  }

  /// The other device's offers that arrived since the last call (#127).
  pub fn take_direct_offers(&mut self) -> Vec<RelayedDirectOffer> {
    std::mem::take(&mut self.direct_offers)
  }

  /// Which DAVE group the call is in (#127): it changes when the group is replaced, not with its
  /// epochs. A new group's epochs may repeat an old one's numbers, so the direct path follows this
  /// as well: a path of an earlier group ends with it.
  pub fn dave_group(&self) -> u64 {
    self.dave_group
  }

  /// Whether the direct path should offer again now (#127): this device's rejoin carried on in its
  /// DAVE group, or the other device came back; offers either sent meanwhile went nowhere. Taken
  /// once.
  pub fn take_direct_offer_due(&mut self) -> bool {
    self.is_back_for_offers() && std::mem::take(&mut self.is_direct_offer_due)
  }

  /// In the call on a connection, and not waiting for a held group's resume: offers reach the SFU.
  fn is_back_for_offers(&self) -> bool {
    matches!(self.phase, Phase::Joined { .. }) && self.resume == DaveResume::None
  }

  /// Whether the DAVE group held across a lost SFU connection still may be resumed (#127): one is
  /// held, it is ready, and the loss is no longer ago than [`MAX_DAVE_RESUME_AFTER`]. Only then may
  /// a direct path of the call outlive the SFU connection.
  fn is_direct_bridge_window(&self, now: Instant) -> bool {
    // Only the other device the held group was shared with, while it is still the only one in
    // the call and the trusted roster (refreshed meanwhile) still has it.
    let Some(peer) = self.maybe_held_peer else {
      return false;
    };
    let mut others = self.participants.keys();
    let is_still_the_pair = matches!((others.next(), others.next()), (Some(other), None) if *other == peer);
    let is_trusted = self
      .maybe_trusted_roster
      .as_ref()
      .is_none_or(|roster| roster.contains(&peer));
    is_still_the_pair
      && is_trusted
      && self.resume != DaveResume::None
      && !self.is_compromised
      && self.maybe_dave.as_ref().is_some_and(DaveParticipant::is_ready)
      && self
        .maybe_lost_at
        .is_some_and(|lost_at| now.saturating_duration_since(lost_at) <= MAX_DAVE_RESUME_AFTER)
  }

  /// Whether the driver should fetch the call's trusted devices afresh now (#127): every
  /// [`BRIDGE_TRUST_INTERVAL`] while the voice goes over the direct path alone, so a peer removed
  /// from the conversation meanwhile leaves the roster and is cut off. Only with roster refresh
  /// ([`Self::enable_roster_refresh`]); `true` once per interval.
  pub fn take_bridge_trust_request(&mut self, now: Instant) -> bool {
    if !self.refreshes_roster || !self.is_direct_bridge_open(now) {
      return false;
    }
    let is_due = self
      .maybe_bridge_trust_asked_at
      .is_none_or(|asked_at| now.saturating_duration_since(asked_at) >= BRIDGE_TRUST_INTERVAL);
    if is_due {
      self.maybe_bridge_trust_asked_at = Some(now);
    }
    is_due
  }

  /// Whether the voice goes on over the direct path alone while the SFU connection is
  /// re-established (#127, e2ee.md §8.4, "Across an SFU reconnect"): the driver says the direct
  /// path carries the media, and the held group's window is open. Media of the held group goes to
  /// and comes from the direct path only, never the SFU, until the resume passed its checks.
  pub fn is_direct_bridge_open(&self, now: Instant) -> bool {
    self.maybe_direct_media.is_some() && self.is_direct_bridge_window(now)
  }

  /// Sends this device's sealed offer to the other device, through the SFU. While the SFU
  /// connection is re-established (#127) it goes nowhere: the driver offers again once the call is
  /// back ([`Self::take_direct_offer_due`]).
  pub fn send_direct_offer(&mut self, to_device_id: DeviceId, sealed: Base64Bytes) {
    if !self.is_back_for_offers() {
      self.is_direct_offer_due = true;
      return;
    }
    self.signal(CallClientMessage::DirectOffer { to_device_id, sealed });
  }

  /// Tells the SFU whether the direct path carries this device's media now, and whether its video
  /// too (`None`: nothing); it hears it again after every rejoin while it does (ARCHITECTURE.md
  /// §6.7, "Switching paths").
  pub fn report_direct_path(&mut self, maybe_media: Option<DirectPathMedia>) {
    if self.maybe_direct_media == maybe_media {
      return;
    }
    self.maybe_direct_media = maybe_media;
    if matches!(self.phase, Phase::Joined { .. }) {
      self.signal(CallClientMessage::DirectPath {
        is_active: maybe_media.is_some(),
        media: maybe_media.unwrap_or_default(),
      });
    }
  }

  /// The layer of an own track the direct path carries from now on (#127), `None` for none: the
  /// driver encodes it besides the layers the SFU needs, and its first picture is a keyframe.
  pub fn set_direct_video_layer(&mut self, stream_id: MediaStreamId, maybe_layer: Option<u8>) {
    let stream = StreamId(stream_id.0);
    let maybe_layer = maybe_layer.filter(|layer| {
      self
        .own_tracks
        .get(&stream)
        .is_some_and(|track| track.layers.iter().any(|info| info.layer == *layer))
    });
    let previous = match maybe_layer {
      Some(layer) => self.direct_layers.insert(stream, layer),
      None => self.direct_layers.remove(&stream),
    };
    if previous == maybe_layer {
      return;
    }
    self.announce_layers(false);
    if let Some(layer) = maybe_layer {
      self.request_own_keyframes(stream_id, &[layer]);
    }
  }

  /// The direct path's receiver asks for a keyframe of an own track (#127): on the layer it
  /// carries, if it carries one. The caller limits how often.
  pub fn request_direct_keyframe(&mut self, stream_id: MediaStreamId) {
    if let Some(layer) = self.direct_layers.get(&StreamId(stream_id.0)).copied() {
      self.request_own_keyframes(stream_id, &[layer]);
    }
  }

  /// The own video tracks that have layers, for the direct path's choice of layer (#127).
  pub fn own_video_tracks(&self) -> Vec<&VideoTrack> {
    let mut tracks: Vec<&VideoTrack> = self
      .own_tracks
      .values()
      .filter(|track| !track.layers.is_empty())
      .collect();
    tracks.sort_unstable_by_key(|track| track.stream_id.0);
    tracks
  }

  /// The tracks of `sender` this device receives, with the highest layer it takes of each: what
  /// the direct path tells that device (#127).
  pub fn video_wants_of(&self, sender: DeviceId) -> Vec<(MediaStreamId, u8)> {
    let mut wants: Vec<(MediaStreamId, u8)> = self
      .subscriptions
      .iter()
      .filter(|(stream, _)| {
        self
          .remote_video
          .get(stream)
          .is_some_and(|track| track.sender == sender)
      })
      .map(|(stream, max_layer)| (MediaStreamId(stream.0), *max_layer))
      .collect();
    wants.sort_unstable_by_key(|(stream_id, _)| stream_id.0);
    wants
  }

  /// The received tracks whose keyframe was asked for since the last call (#127).
  pub fn take_direct_keyframe_asks(&mut self) -> Vec<MediaStreamId> {
    std::mem::take(&mut self.direct_keyframe_asks)
  }

  /// The missing packets asked for since the last call (#127).
  pub fn take_direct_nacks(&mut self) -> Vec<DirectNack> {
    std::mem::take(&mut self.direct_nacks)
  }

  /// The direct path's receiver misses packets of an own track (#127): those still kept go out
  /// again on the direct path, if `layer` is the one it carries, within a budget of `budget_bps`.
  pub fn resend_direct_video(
    &mut self,
    stream_id: MediaStreamId,
    layer: u8,
    sequence_numbers: &[u16],
    budget_bps: u32,
    now: Instant,
  ) {
    let stream = StreamId(stream_id.0);
    if self.direct_layers.get(&stream) != Some(&layer) {
      return;
    }
    let (Some(config), Some(track), Ok(simulcast_layer)) = (
      self.maybe_retransmit,
      self.own_video.get(&stream),
      SimulcastLayer::new(layer),
    ) else {
      return;
    };
    let mut packets = Vec::new();
    for &sequence_number in sequence_numbers.iter().take(MAX_NACK_SEQUENCE_NUMBERS) {
      let Some(packet) = track.sent_packet(layer, sequence_number, now, config.window) else {
        continue;
      };
      if !self
        .direct_retransmit_budget
        .try_spend(packet.len(), budget_bps, now, &config)
      {
        break;
      }
      packets.push(packet.to_vec());
    }
    for packet in packets {
      self.send_direct_media(stream, simulcast_layer, &packet);
    }
  }

  /// After the other device's return (#127): the direct path is told the SFU again and offered
  /// again, at most once per [`DIRECT_REANNOUNCE_INTERVAL`]; a return sooner waits for it.
  pub(super) fn reannounce_direct_path(&mut self, now: Instant) {
    let is_due = self
      .maybe_reannounced_at
      .is_none_or(|at| now.saturating_duration_since(at) >= DIRECT_REANNOUNCE_INTERVAL);
    if !self.is_reannounce_pending || !is_due {
      return;
    }
    self.is_reannounce_pending = false;
    self.maybe_reannounced_at = Some(now);
    self.announce_direct_path();
    self.is_direct_offer_due = true;
  }

  /// Tells the SFU what the direct path does, if it carries the media (a new slot starts without).
  pub(super) fn announce_direct_path(&mut self) {
    if let Some(media) = self.maybe_direct_media {
      self.signal(CallClientMessage::DirectPath {
        is_active: true,
        media,
      });
    }
  }

  /// The own voice while the SFU connection is re-established (#127): encrypted in the DAVE group
  /// held across the loss, on the slot's audio stream, and sent on the direct path alone. The SFU
  /// gets none of it: the held group's members are checked again only when it is resumed, and the
  /// other device of the pair was verified in this very epoch.
  pub(super) fn send_bridged_audio(&mut self, frame: &EncodedAudioFrame, now: Instant) {
    let Some(stream) = self.maybe_held_audio_stream else {
      return;
    };
    if !self.is_direct_bridge_open(now) {
      return;
    }
    let Some(dave) = self.maybe_dave.as_mut() else {
      return;
    };
    let encrypted = match dave.encrypt_frame(MediaKind::Audio, FrameCodec::Opus, &frame.opus) {
      Ok(encrypted) => encrypted.into_owned(),
      Err(error) => {
        warn!(%error, "audio frame not encrypted, dropped");
        return;
      },
    };
    let Some(rtp) = self.audio_rtp(stream, AudioCopy::Voice, frame, &encrypted) else {
      return;
    };
    let datagram = MediaDatagram {
      header: DatagramHeader {
        stream_id: stream,
        layer: SimulcastLayer::BASE,
        maybe_transport_seq: None,
      },
      rtp: &rtp,
    };
    match datagram.to_bytes(MAX_DATAGRAM_BYTES) {
      Ok(bytes) => self.outputs.push_back(EngineOutput::DirectAudio(bytes)),
      Err(error) => warn!(%error, "direct audio datagram too large"),
    }
  }

  /// Wraps one RTP packet of an own track for the direct path alone (#127): no transport sequence
  /// number, since the SFU never sees it.
  pub(super) fn send_direct_media(&mut self, stream: StreamId, layer: SimulcastLayer, rtp: &[u8]) {
    let datagram = MediaDatagram {
      header: DatagramHeader {
        stream_id: stream,
        layer,
        maybe_transport_seq: None,
      },
      rtp,
    };
    match datagram.to_bytes(MAX_DATAGRAM_BYTES) {
      Ok(bytes) => self.outputs.push_back(EngineOutput::DirectDatagram(bytes)),
      Err(error) => warn!(%error, "direct media datagram too large"),
    }
  }
}
